//! 上下文感知补全（纯逻辑，可单测）。
//!
//! 规范见 docs/ecosystem/completion.md。本模块只依赖前端（lexer / parser / symbols）：
//! 不读磁盘、不做类型推导，也不需要 LSP 类型。
//!
//! 入口 complete 的 character 是**行内字节列**；UTF-16 与字节的换算由 server 负责
//! （见 docs/ecosystem/lsp.md「位置编码」）。

use crate::lexer::{Token, TokenKind};
use crate::parser::{Node, NodeKind, ParseResult, parse};
use crate::symbols::{Symbol, SymbolTable, collect};
use std::collections::{HashMap, HashSet};

/// 反引号（词法逃逸）。
const BACKTICK: char = '\u{60}';

/// 一条补全候选。sort_key 直接作为 LSP 的 sortText。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// 可读标签：函数带签名（`greet(name: String)`）。
    pub label: String,
    /// LSP CompletionItemKind（数字）。
    pub kind: u8,
    /// 签名 / 类型 / 注释。
    pub detail: String,
    /// 插入文本：函数是带 tabstop 的 snippet，命名实参是 `name: ${1}`。
    pub insert_text: String,
    /// LSP insertTextFormat：1 = 纯文本，2 = snippet。
    pub insert_text_format: u8,
    /// LSP filterText：函数用纯名字，保证按名字过滤仍命中所有重载。
    pub filter_text: Option<String>,
    /// 排序键：来源前缀（00/01/02/10/20/30/40）+ 前缀质量 + 序号。
    pub sort_key: String,
}

/// LSP CompletionItem.insertTextFormat 的两种取值。
pub const INSERT_TEXT_PLAIN: u8 = 1;
pub const INSERT_TEXT_SNIPPET: u8 = 2;

// ---- LSP CompletionItemKind（只列本模块用到的） ----
const KIND_METHOD: u8 = 2;
const KIND_FUNCTION: u8 = 3;
const KIND_FIELD: u8 = 5;
const KIND_VARIABLE: u8 = 6;
const KIND_CLASS: u8 = 7;
const KIND_INTERFACE: u8 = 8;
const KIND_MODULE: u8 = 9;
const KIND_UNIT: u8 = 11;
const KIND_ENUM_MEMBER: u8 = 20;
const KIND_CONSTANT: u8 = 21;
const KIND_STRUCT: u8 = 22;

// ---- 来源前缀（completion.md §4 ①） ----
const L_LOCAL: &str = "00";
const L_PARAM: &str = "01";
const L_OUTER: &str = "02";
const L_MODULE: &str = "10";
const L_IMPORT: &str = "20";
const L_STD: &str = "30";
const L_GUESS: &str = "40";

/// 闭合选项集：表来自 docs/stdlib。
const STRING_CASES: (&str, &[&str]) = ("String.cases", &["upper", "lower", "title"]);
const STRING_UNITS: (&str, &[&str]) = ("String.units", &["inGrapheme", "inByte", "inCodePoint"]);
const INTEGER_TO: (&str, &[&str]) = ("Integer.to", &["hex", "bin", "oct"]);
const ITER_TO: (&str, &[&str]) = ("Iter.to", &["list"]);
const TIME_UNITS: (&str, &[&str]) = (
    "Time.units",
    &["days", "hours", "minutes", "seconds", "milliseconds"],
);
const TIME_FIELDS: (&str, &[&str]) = (
    "Time.fields",
    &[
        "year", "month", "day", "hour", "minute", "second", "weekday",
    ],
);

/// @decorations/numbers 的成员（examples/basic/13-numerics-and-decorators.henosis）。
const DECORATORS: &[&str] = &[
    "positive-only",
    "negative-only",
    "signed",
    "unsigned",
    "not-zero",
    "preferred-binary-format",
];
const WIDTH_DECORATORS: &[&str] = &["32b", "64b"];
const NUMERIC_TYPES: &[&str] = &[
    "int", "Integer", "integer", "Decimal", "Number", "float", "Float", "u8", "u16", "u32", "u64",
    "i8", "i16", "i32", "i64",
];

/// @std 顶层段（completion.md §2 S5 的清单，字典序）。运行时不探测磁盘。
const STD_SEGMENTS: &[&str] = &[
    "cli",
    "collections",
    "core",
    "data",
    "db",
    "log",
    "random",
    "term",
    "text",
    "web",
];

/// 标准库门面（第 6 层）：docs/stdlib 的入口名字。
/// 生成器（crates/henosis/tests/stdlib_members.rs）按 doc 路径用它把模块名映射到门面名。
pub const STD_NAMES: &[(&str, &str, u8)] = &[
    ("Boolean", "core", KIND_CLASS),
    ("DateTime", "core/time", KIND_CLASS),
    ("Decimal", "core/integer", KIND_CLASS),
    ("Duration", "core/time", KIND_CLASS),
    ("Error", "core", KIND_INTERFACE),
    ("File", "std/fs", KIND_CLASS),
    ("Integer", "core/integer", KIND_CLASS),
    ("Iter", "core/iter", KIND_CLASS),
    ("Json", "core/json", KIND_CLASS),
    ("List", "core/list", KIND_CLASS),
    ("Log", "core/log", KIND_INTERFACE),
    ("Map", "core/map", KIND_CLASS),
    ("Math", "core/math", KIND_CLASS),
    ("Net", "std/net", KIND_CLASS),
    ("Process", "std/process", KIND_CLASS),
    ("Regex", "core/regex", KIND_CLASS),
    ("Result", "core", KIND_CLASS),
    ("String", "core/text", KIND_CLASS),
    ("Time", "core/time", KIND_CLASS),
    ("int", "core/integer", KIND_CLASS),
    ("string", "core/text", KIND_CLASS),
];

/// 语言内建函数（第 6 层之外的内建名字）。
///
/// 这些不是标准库门面：它们由解释器直接分派（`crates/henosis/src/eval.rs` 的
/// `call_global` 与 `print`/`write` 分支），没有类型体、也不在 `docs/stdlib` 的函数表里，
/// 所以不会出现在 {@link STD_NAMES} 或生成表里——不显式列出来，用户敲 `pri` 就什么都补不到。
///
/// 新增内建时两处都要改：这里是补全，`eval.rs` 是执行。
pub const BUILTIN_FNS: &[(&str, &str)] = &[
    ("print", "print(...) -> None"),
    ("write", "write(...) -> None"),
];

/// 入口：line 从 0 开始，character 是行内**字节**列（调用方已完成 UTF-16 → 字节换算）。
pub fn complete(text: &str, line: u32, character: u32) -> Vec<Item> {
    complete_at(text, offset_of(text, line as usize, character as usize))
}

/// 行号 + 行内字节列 → 全文字节偏移（列超出行尾时夹到行尾）。
pub fn offset_of(text: &str, line: usize, character: usize) -> usize {
    let mut start = 0usize;
    let mut current = 0usize;
    for (i, ch) in text.char_indices() {
        if current == line {
            break;
        }
        if ch == '\n' {
            current += 1;
            start = i + 1;
        }
    }
    let end = text[start..]
        .find('\n')
        .map(|i| start + i)
        .unwrap_or(text.len());
    let mut offset = (start + character).min(end);
    while offset > start && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// 按全文字节偏移补全。
pub fn complete_at(text: &str, offset: usize) -> Vec<Item> {
    let offset = clamp_boundary(text, offset.min(text.len()));
    // §3 规则 1：注释 / 字符串内部不补全（插值也在 Str token 里）
    if in_literal_or_comment(text, offset) {
        return Vec::new();
    }

    let parsed = parse(text);
    let table = collect(&parsed.root);
    let scopes = collect_scopes(&parsed);
    let types = collect_types(&parsed);
    let (module_fns, signatures, fn_decls) = collect_fns(&parsed);

    let mut tokens: Vec<&Token> = Vec::new();
    let mut orig: Vec<usize> = Vec::new();
    for (i, token) in parsed.tokens.iter().enumerate() {
        if matches!(
            token.kind,
            TokenKind::Whitespace | TokenKind::Comment | TokenKind::Eof
        ) {
            continue;
        }
        tokens.push(token);
        orig.push(i);
    }
    if tokens.is_empty() {
        return Vec::new();
    }

    let (prefix_index, prefix) = prefix_at(&tokens, text, offset);
    let left_end = prefix_index.map(|i| tokens[i].start).unwrap_or(offset);
    let prev = (0..tokens.len()).rev().find(|&i| tokens[i].end <= left_end);

    let ctx = Ctx {
        text,
        offset,
        tokens: &tokens,
        orig: &orig,
        prev,
        prefix,
        parsed: &parsed,
        table: &table,
        scopes: &scopes,
        types: &types,
        module_fns: &module_fns,
        signatures: &signatures,
        fn_decls: &fn_decls,
    };

    // §3 规则 2–8，第一个命中即生效。
    if let Some(items) = ctx.import_path() {
        return items;
    }
    if let Some(items) = ctx.dot_context() {
        return items;
    }
    if let Some(items) = ctx.decorator_context() {
        return items;
    }
    if let Some(items) = ctx.call_args() {
        return items;
    }
    ctx.identifiers()
}

fn clamp_boundary(text: &str, mut offset: usize) -> usize {
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// 光标左侧的标识符片段（反引号按内部文本）。返回 (token 下标, 前缀)。
fn prefix_at(tokens: &[&Token], text: &str, offset: usize) -> (Option<usize>, String) {
    for (i, token) in tokens.iter().enumerate() {
        if token.start < offset && offset <= token.end {
            return match token.kind {
                TokenKind::Ident | TokenKind::Backtick => {
                    let raw = &text[token.start..offset];
                    (Some(i), raw.trim_matches(BACKTICK).to_string())
                }
                _ => (None, String::new()),
            };
        }
    }
    (None, String::new())
}

fn strip_backticks(name: &str) -> &str {
    name.trim_matches(BACKTICK)
}

fn normalize_type_name(name: &str) -> String {
    name.chars()
        .filter(|c| *c != '-' && *c != '_')
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// 注释 / 字符串扫描：只判断「光标是否落在字面量或注释内」。
fn in_literal_or_comment(text: &str, offset: usize) -> bool {
    let bytes = text.as_bytes();
    // 0 code, 1 line comment, 2 block comment, 3 string, 4 triple string, 5 backtick
    let mut state = 0u8;
    let mut i = 0usize;
    while i < bytes.len() {
        if i == offset {
            return state != 0;
        }
        let c = bytes[i];
        match state {
            0 => {
                if c == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    state = 1;
                    i += 2;
                    continue;
                }
                if c == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                    state = 2;
                    i += 2;
                    continue;
                }
                if c == b'"' {
                    if i + 2 < bytes.len() && bytes[i + 1] == b'"' && bytes[i + 2] == b'"' {
                        state = 4;
                        i += 3;
                        continue;
                    }
                    state = 3;
                    i += 1;
                    continue;
                }
                if c == 0x60 {
                    state = 5;
                    i += 1;
                    continue;
                }
            }
            1 => {
                if c == b'\n' {
                    state = 0;
                }
            }
            2 => {
                if c == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    state = 0;
                    i += 2;
                    continue;
                }
            }
            3 => {
                if c == b'\\' {
                    i += 2;
                    continue;
                }
                if c == b'"' {
                    state = 0;
                }
            }
            4 => {
                if c == b'"' && i + 2 < bytes.len() && bytes[i + 1] == b'"' && bytes[i + 2] == b'"'
                {
                    state = 0;
                    i += 3;
                    continue;
                }
            }
            5 => {
                if c == b'\\' {
                    i += 2;
                    continue;
                }
                if c == 0x60 {
                    state = 0;
                }
            }
            _ => {}
        }
        i += 1;
    }
    state != 0
}

// ---------------------------------------------------------------------------
// 前端数据提取
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ScopeInfo {
    id: usize,
    parent: Option<usize>,
    start: usize,
    end: usize,
    /// 类型体作用域时的类型名
    type_body: Option<String>,
}

fn byte_start(node: &Node, tokens: &[Token]) -> usize {
    tokens.get(node.start).map(|t| t.start).unwrap_or(0)
}

fn byte_end(node: &Node, tokens: &[Token]) -> usize {
    if node.end > node.start {
        tokens
            .get(node.end - 1)
            .map(|t| t.end)
            .unwrap_or_else(|| byte_start(node, tokens))
    } else {
        byte_start(node, tokens)
    }
}

/// 作用域切分与 symbols::collect 完全一致：只有 Fn 与类型体新建作用域。
fn collect_scopes(parsed: &ParseResult) -> Vec<ScopeInfo> {
    fn walk(
        node: &Node,
        scope: usize,
        owner: Option<&str>,
        tokens: &[Token],
        scopes: &mut Vec<ScopeInfo>,
    ) {
        let mut child_scope = scope;
        let mut child_owner = owner;
        if node.kind == NodeKind::Fn {
            let id = scopes.len();
            scopes.push(ScopeInfo {
                id,
                parent: Some(scope),
                start: byte_start(node, tokens),
                end: byte_end(node, tokens),
                type_body: None,
            });
            child_scope = id;
        } else if node.kind == NodeKind::Block && node.text.as_deref() == Some("type-body") {
            let id = scopes.len();
            scopes.push(ScopeInfo {
                id,
                parent: Some(scope),
                start: byte_start(node, tokens),
                end: byte_end(node, tokens),
                type_body: owner.map(|s| s.to_string()),
            });
            child_scope = id;
        }
        if matches!(
            node.kind,
            NodeKind::Record | NodeKind::Class | NodeKind::Interface
        ) {
            if let Some(name) = &node.text {
                child_owner = Some(name.as_str());
            }
        }
        for child in &node.children {
            walk(child, child_scope, child_owner, tokens, scopes);
        }
    }

    let mut scopes = vec![ScopeInfo {
        id: 0,
        parent: None,
        start: 0,
        end: parsed.src_len,
        type_body: None,
    }];
    walk(&parsed.root, 0, None, &parsed.tokens, &mut scopes);
    scopes
}

#[derive(Debug, Clone)]
struct Member {
    name: String,
    kind: u8,
    detail: String,
    /// 方法形参（字段为空）；函数补全据此生成 snippet 与带签名的标签。
    params: Vec<ParamInfo>,
    start: usize,
    prv: bool,
}

#[derive(Debug, Clone)]
struct TypeBody {
    members: Vec<Member>,
}

#[derive(Debug, Clone)]
struct ParamInfo {
    name: String,
    type_name: Option<String>,
    has_default: bool,
}

#[derive(Debug, Clone)]
struct FnInfo {
    #[allow(dead_code)]
    signature: String,
    params: Vec<ParamInfo>,
}

fn fn_params(node: &Node) -> Vec<ParamInfo> {
    node.children
        .iter()
        .filter(|c| c.kind == NodeKind::Param)
        .map(|p| ParamInfo {
            name: strip_backticks(p.text.as_deref().unwrap_or("")).to_string(),
            type_name: crate::symbols::type_name_of(p),
            has_default: p.children.iter().any(|c| c.kind == NodeKind::DefaultValue),
        })
        .collect()
}

/// 单个形参在标签里的写法：`name: Type`（有默认值再加 ` = …`）。
fn param_label(param: &ParamInfo) -> String {
    let mut s = param.name.clone();
    if let Some(ty) = &param.type_name {
        s.push_str(": ");
        s.push_str(ty);
    }
    if param.has_default {
        s.push_str(" = …");
    }
    s
}

fn fn_signature(name: &str, params: &[ParamInfo], ret: Option<&str>) -> String {
    let list = params
        .iter()
        .map(param_label)
        .collect::<Vec<_>>()
        .join(", ");
    match ret {
        Some(ret) => format!("fn {name}({list}) -> {ret}"),
        None => format!("fn {name}({list})"),
    }
}

/// 补全标签：`greet(name: String, age: Integer)`（不带 `fn` 与返回类型）。
/// 参数列表不同 → 标签不同，同名重载因此能各自占一项而不被去重吃掉。
fn fn_label(name: &str, params: &[ParamInfo]) -> String {
    let list = params
        .iter()
        .map(param_label)
        .collect::<Vec<_>>()
        .join(", ");
    format!("{name}({list})")
}

/// snippet 里需要转义的字符（参数名一般是标识符，这里只防反引号名字里的怪字符）。
fn snippet_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(ch, '$' | '}' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// 函数补全的插入文本：`greet(${1:name}, ${2:age})`；无参数就是 `greet()`。
fn snippet_call(name: &str, params: &[ParamInfo]) -> String {
    let list = params
        .iter()
        .enumerate()
        .map(|(i, param)| format!("${{{}:{}}}", 1 + i, snippet_escape(&param.name)))
        .collect::<Vec<_>>()
        .join(", ");
    format!("{name}({list})")
}

/// 一条函数声明的补全信息（按 AST 起始 token 下标索引，符号表里每个 fn 各对一条）。
#[derive(Debug, Clone)]
struct FnDecl {
    signature: String,
    params: Vec<ParamInfo>,
}

fn collect_fns(
    parsed: &ParseResult,
) -> (
    HashMap<String, FnInfo>,
    HashMap<String, String>,
    HashMap<usize, FnDecl>,
) {
    let mut module_fns: HashMap<String, FnInfo> = HashMap::new();
    let mut signatures: HashMap<String, String> = HashMap::new();
    let mut decls: HashMap<usize, FnDecl> = HashMap::new();

    for node in &parsed.root.children {
        if node.kind != NodeKind::Fn {
            continue;
        }
        let Some(name) = node.text.clone() else {
            continue;
        };
        let params = fn_params(node);
        let ret = crate::symbols::type_name_of(node);
        let signature = fn_signature(&name, &params, ret.as_deref());
        signatures
            .entry(name.clone())
            .or_insert_with(|| signature.clone());
        module_fns.insert(
            name,
            FnInfo {
                signature,
                params,
            },
        );
    }

    fn walk(
        node: &Node,
        signatures: &mut HashMap<String, String>,
        decls: &mut HashMap<usize, FnDecl>,
    ) {
        if node.kind == NodeKind::Fn {
            if let Some(name) = node.text.clone() {
                let params = fn_params(node);
                let ret = crate::symbols::type_name_of(node);
                let signature = fn_signature(&name, &params, ret.as_deref());
                decls.entry(node.start).or_insert(FnDecl {
                    signature: signature.clone(),
                    params,
                });
                signatures.entry(name).or_insert(signature);
            }
        }
        for child in &node.children {
            walk(child, signatures, decls);
        }
    }
    walk(&parsed.root, &mut signatures, &mut decls);
    (module_fns, signatures, decls)
}

fn collect_types(parsed: &ParseResult) -> HashMap<String, TypeBody> {
    fn walk(node: &Node, types: &mut HashMap<String, TypeBody>) {
        if matches!(
            node.kind,
            NodeKind::Record | NodeKind::Class | NodeKind::Interface
        ) {
            if let Some(name) = &node.text {
                let mut members = Vec::new();
                for child in &node.children {
                    if child.kind != NodeKind::Block || child.text.as_deref() != Some("type-body") {
                        continue;
                    }
                    for item in &child.children {
                        match item.kind {
                            NodeKind::Field => {
                                let field = strip_backticks(item.text.as_deref().unwrap_or(""));
                                if field.is_empty() {
                                    continue;
                                }
                                let ty = crate::symbols::type_name_of(item)
                                    .unwrap_or_else(|| "?".to_string());
                                let has_default = item.children.len() > 1;
                                let detail = if has_default {
                                    format!("{ty} (default)")
                                } else {
                                    ty
                                };
                                members.push(Member {
                                    name: field.to_string(),
                                    kind: KIND_FIELD,
                                    detail,
                                    params: Vec::new(),
                                    start: item.start,
                                    prv: field.starts_with("prv_"),
                                });
                            }
                            NodeKind::Fn => {
                                let Some(method) = item.text.clone() else {
                                    continue;
                                };
                                let method = strip_backticks(&method).to_string();
                                if method.is_empty() {
                                    continue;
                                }
                                let params = fn_params(item);
                                let ret = crate::symbols::type_name_of(item);
                                members.push(Member {
                                    name: method.clone(),
                                    kind: KIND_METHOD,
                                    detail: fn_signature(&method, &params, ret.as_deref()),
                                    params,
                                    start: item.start,
                                    prv: method.starts_with("prv_"),
                                });
                            }
                            _ => {}
                        }
                    }
                }
                types.entry(name.clone()).or_insert(TypeBody { members });
            }
        }
        for child in &node.children {
            walk(child, types);
        }
    }

    let mut types = HashMap::new();
    walk(&parsed.root, &mut types);
    types
}

// ---------------------------------------------------------------------------
// 上下文
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum Layer {
    Local,
    Param,
    Outer,
    Module,
    Import,
    Std,
}

impl Layer {
    fn rank(&self) -> u8 {
        match self {
            Layer::Local => 0,
            Layer::Param => 1,
            Layer::Outer => 2,
            Layer::Module => 3,
            Layer::Import => 4,
            Layer::Std => 5,
        }
    }

    fn prefix(&self) -> &'static str {
        match self {
            Layer::Local => L_LOCAL,
            Layer::Param => L_PARAM,
            Layer::Outer => L_OUTER,
            Layer::Module => L_MODULE,
            Layer::Import => L_IMPORT,
            Layer::Std => L_STD,
        }
    }
}

#[derive(Debug, Clone)]
struct RawItem {
    label: String,
    kind: u8,
    detail: String,
    insert_text: String,
    insert_text_format: u8,
    filter_text: Option<String>,
    quality: u8,
    order: usize,
}

/// 过滤 / 排序时用的「纯名字」：函数取 filterText（重载共用），其它取标签。
fn base_name(raw: &RawItem) -> &str {
    raw.filter_text.as_deref().unwrap_or(&raw.label)
}

#[derive(Debug, Clone)]
enum Recv {
    /// 类型名（可查类型体或标准库静态成员）
    Type(String),
    /// 有名字但查不到类型注解
    Name(String),
    /// 表达式结果等无法判断
    Unknown,
}

struct Ctx<'a> {
    text: &'a str,
    offset: usize,
    tokens: &'a [&'a Token],
    orig: &'a [usize],
    prev: Option<usize>,
    prefix: String,
    parsed: &'a ParseResult,
    table: &'a SymbolTable,
    scopes: &'a [ScopeInfo],
    types: &'a HashMap<String, TypeBody>,
    module_fns: &'a HashMap<String, FnInfo>,
    signatures: &'a HashMap<String, String>,
    fn_decls: &'a HashMap<usize, FnDecl>,
}

impl<'a> Ctx<'a> {
    fn text_of(&self, i: usize) -> &'a str {
        self.tokens[i].text(self.text)
    }

    fn is_punct(&self, i: usize, p: &str) -> bool {
        self.tokens
            .get(i)
            .is_some_and(|token| token.kind == TokenKind::Punct && token.text(self.text) == p)
    }

    fn is_word(&self, i: usize, w: &str) -> bool {
        self.tokens
            .get(i)
            .is_some_and(|token| token.kind == TokenKind::Ident && token.text(self.text) == w)
    }

    // ---- 作用域 ----

    fn depth_of(&self, id: usize) -> usize {
        let mut depth = 0usize;
        let mut current = Some(id);
        while let Some(scope) = current {
            depth += 1;
            current = self.scopes.get(scope).and_then(|s| s.parent);
        }
        depth
    }

    fn cursor_scope(&self) -> usize {
        let mut best = 0usize;
        let mut best_depth = 0usize;
        let mut best_span = usize::MAX;
        for scope in self.scopes {
            if scope.start <= self.offset && self.offset <= scope.end {
                let depth = self.depth_of(scope.id);
                let span = scope.end.saturating_sub(scope.start);
                if depth > best_depth || (depth == best_depth && span < best_span) {
                    best = scope.id;
                    best_depth = depth;
                    best_span = span;
                }
            }
        }
        best
    }

    fn scope_chain(&self) -> Vec<usize> {
        let mut out = Vec::new();
        let mut current = Some(self.cursor_scope());
        while let Some(id) = current {
            out.push(id);
            current = self.scopes.get(id).and_then(|s| s.parent);
        }
        out
    }

    fn lookup(&self, name: &str) -> Option<&Symbol> {
        for scope in self.scope_chain() {
            if let Some(symbol) = self
                .table
                .symbols
                .iter()
                .rev()
                .find(|s| s.scope == scope && strip_backticks(&s.name) == name)
            {
                return Some(symbol);
            }
        }
        None
    }

    fn prv_visible(&self, type_name: &str) -> bool {
        let chain = self.scope_chain();
        self.scopes
            .iter()
            .any(|s| chain.contains(&s.id) && s.type_body.as_deref() == Some(type_name))
    }

    fn type_by_normalized(&self, name: &str) -> Option<String> {
        let target = normalize_type_name(name);
        let mut names: Vec<&String> = self.types.keys().collect();
        names.sort();
        names
            .into_iter()
            .find(|key| normalize_type_name(key) == target)
            .cloned()
    }

    fn receiver(&self, index: usize) -> Recv {
        match self.tokens[index].kind {
            TokenKind::Ident | TokenKind::Backtick => {
                let name = strip_backticks(self.text_of(index)).to_string();
                if let Some(symbol) = self.lookup(&name) {
                    if let Some(ty) = &symbol.type_name {
                        return Recv::Type(ty.trim_end_matches('?').to_string());
                    }
                    if self.types.contains_key(&name) {
                        return Recv::Type(name);
                    }
                    return Recv::Name(name);
                }
                if self.types.contains_key(&name) {
                    Recv::Type(name)
                } else if is_std_type(&name) {
                    Recv::Type(name)
                } else {
                    Recv::Name(name)
                }
            }
            TokenKind::Str => Recv::Type("String".to_string()),
            TokenKind::Number => Recv::Type("Integer".to_string()),
            _ => Recv::Unknown,
        }
    }

    // ---- S5：import 路径 ----

    fn current_line_start(&self, from: usize) -> usize {
        let mut start = from;
        while start > 0 && self.tokens[start].kind != TokenKind::Newline {
            start -= 1;
        }
        if self.tokens[start].kind == TokenKind::Newline {
            start + 1
        } else {
            start
        }
    }

    fn import_path(&self) -> Option<Vec<Item>> {
        let prev = self.prev?;
        if self.tokens[prev].kind == TokenKind::Newline {
            return None;
        }
        let start = self.current_line_start(prev);
        if !self.is_word(start, "import") {
            return None;
        }
        let mut at = None;
        for i in start..=prev {
            if self.is_punct(i, "@") {
                at = Some(i);
                break;
            }
        }
        let at = at?;
        let mut segments: Vec<String> = Vec::new();
        let mut current = String::new();
        for i in (at + 1)..=prev {
            match self.tokens[i].kind {
                TokenKind::Ident => current.push_str(self.text_of(i)),
                TokenKind::Punct if self.text_of(i) == "/" => {
                    segments.push(std::mem::take(&mut current));
                }
                _ => return None,
            }
        }
        let prefix = if current.is_empty() {
            self.prefix.as_str()
        } else {
            current.as_str()
        };
        let candidates: &[&str] = if segments.is_empty() {
            STD_SEGMENTS
        } else if segments[0] != "std" {
            // @app/ 之类需要工程内模块索引，目前没有 → 返回空，不猜
            &[]
        } else if segments.len() == 1 {
            STD_SEGMENTS
        } else if segments.len() == 2 {
            std_children(&segments[1])
        } else {
            &[]
        };
        let mut raw = Vec::new();
        for (i, name) in candidates.iter().enumerate() {
            if !name.starts_with(prefix) {
                continue;
            }
            raw.push(RawItem {
                label: (*name).to_string(),
                kind: KIND_MODULE,
                detail: format!("@{}", segments.join("/")),
                insert_text: (*name).to_string(),
                insert_text_format: INSERT_TEXT_PLAIN,
                filter_text: None,
                quality: 0,
                order: i,
            });
        }
        Some(finish(raw, L_IMPORT))
    }

    // ---- S1 / S2：成员 ----

    fn dot_context(&self) -> Option<Vec<Item>> {
        let prev = self.prev?;
        if !(self.is_punct(prev, ".") || self.is_punct(prev, "?.")) {
            return None;
        }
        if prev == 0 {
            return Some(Vec::new());
        }
        let before = self.tokens[prev - 1];
        if before.kind == TokenKind::Punct {
            let text = self.text_of(prev - 1);
            if matches!(text, "(" | "," | ":") {
                return Some(self.implicit_members(prev));
            }
            if text == "." {
                return Some(Vec::new());
            }
        }
        if before.kind == TokenKind::Number {
            // §3：数字后的点按字面量处理
            return Some(Vec::new());
        }
        Some(self.members(prev))
    }

    fn members(&self, dot: usize) -> Vec<Item> {
        let receiver = self.receiver(dot - 1);
        match receiver {
            Recv::Type(name) => {
                if let Some(body) = self.types.get(&name) {
                    self.member_items(&name, body, false)
                } else {
                    self.std_member_items(&name)
                }
            }
            Recv::Name(name) => match self.type_by_normalized(&name) {
                Some(type_name) => match self.types.get(&type_name) {
                    Some(body) => self.member_items(&type_name, body, false),
                    None => self.all_members_guess(),
                },
                None => self.all_members_guess(),
            },
            Recv::Unknown => self.all_members_guess(),
        }
    }

    /// 标准库门面成员：来自 docs/stdlib 的函数表（构建期生成，运行时零解析）。
    /// 类型名接收者同时给出静态与实例成员——文档只写了 `r.isMatch` 这种调用形态，
    /// 用户敲 `Regex.` 时两种都应可见（见 docs/ecosystem/completion.md §2 S1）。
    fn std_member_items(&self, type_name: &str) -> Vec<Item> {
        let Some(rows) = crate::stdlib_members::members_of(type_name) else {
            return Vec::new();
        };
        let mut raw = Vec::new();
        for (i, (label, detail, is_static)) in rows.iter().enumerate() {
            let callable = detail.contains('(');
            let kind = match (is_static, callable) {
                (true, true) => KIND_FUNCTION,
                (true, false) => KIND_CONSTANT,
                (false, true) => KIND_METHOD,
                (false, false) => KIND_FIELD,
            };
            let Some(quality) = prefix_quality(label, &self.prefix, callable) else {
                continue;
            };
            raw.push(RawItem {
                label: (*label).to_string(),
                kind,
                detail: (*detail).to_string(),
                insert_text: (*label).to_string(),
                insert_text_format: INSERT_TEXT_PLAIN,
                filter_text: None,
                quality,
                order: i,
            });
        }
        finish(raw, L_STD)
    }

    fn member_items(&self, type_name: &str, body: &TypeBody, guess: bool) -> Vec<Item> {
        let visible_prv = self.prv_visible(type_name);
        let mut raw = Vec::new();
        for (i, member) in body.members.iter().enumerate() {
            if member.prv && !visible_prv {
                continue;
            }
            let Some(quality) =
                prefix_quality(&member.name, &self.prefix, member.kind == KIND_METHOD)
            else {
                continue;
            };
            let method = member.kind == KIND_METHOD;
            let (label, insert_text, insert_text_format, filter_text) = if method {
                (
                    fn_label(&member.name, &member.params),
                    snippet_call(&member.name, &member.params),
                    INSERT_TEXT_SNIPPET,
                    Some(member.name.clone()),
                )
            } else {
                (
                    member.name.clone(),
                    member.name.clone(),
                    INSERT_TEXT_PLAIN,
                    None,
                )
            };
            raw.push(RawItem {
                label,
                kind: member.kind,
                detail: if guess {
                    format!("(guess) {}", member.detail)
                } else {
                    member.detail.clone()
                },
                insert_text,
                insert_text_format,
                filter_text,
                quality,
                order: member.start.min(i),
            });
        }
        finish(raw, if guess { L_GUESS } else { L_LOCAL })
    }

    /// 接收者无注解：全模块成员并集，标 guess。
    fn all_members_guess(&self) -> Vec<Item> {
        let mut raw: Vec<RawItem> = Vec::new();
        let mut seen = HashSet::new();
        let mut names: Vec<&String> = self.types.keys().collect();
        names.sort();
        let mut order = 0usize;
        for name in names {
            let Some(body) = self.types.get(name) else {
                continue;
            };
            let visible_prv = self.prv_visible(name);
            for member in &body.members {
                if member.prv && !visible_prv {
                    continue;
                }
                if !seen.insert(member.name.clone()) {
                    continue;
                }
                let Some(quality) =
                    prefix_quality(&member.name, &self.prefix, member.kind == KIND_METHOD)
                else {
                    continue;
                };
                let method = member.kind == KIND_METHOD;
                let (label, insert_text, insert_text_format, filter_text) = if method {
                    (
                        fn_label(&member.name, &member.params),
                        snippet_call(&member.name, &member.params),
                        INSERT_TEXT_SNIPPET,
                        Some(member.name.clone()),
                    )
                } else {
                    (
                        member.name.clone(),
                        member.name.clone(),
                        INSERT_TEXT_PLAIN,
                        None,
                    )
                };
                raw.push(RawItem {
                    label,
                    kind: member.kind,
                    detail: format!("(guess) {}", member.detail),
                    insert_text,
                    insert_text_format,
                    filter_text,
                    quality,
                    order,
                });
                order += 1;
            }
        }
        finish(raw, L_GUESS)
    }

    /// S2：f(. / x.to(, . 这类前导点。
    fn implicit_members(&self, dot: usize) -> Vec<Item> {
        let Some(open) = self.enclosing_paren(dot) else {
            return self.closed_items(None, None, true);
        };
        let Some(callee) = open.checked_sub(1) else {
            return self.closed_items(None, None, true);
        };
        if !matches!(
            self.tokens[callee].kind,
            TokenKind::Ident | TokenKind::Backtick
        ) {
            return self.closed_items(None, None, true);
        }
        let method = strip_backticks(self.text_of(callee)).to_string();
        let mut receiver_type = None;
        if callee >= 2 && (self.is_punct(callee - 1, ".") || self.is_punct(callee - 1, "?.")) {
            if let Recv::Type(name) = self.receiver(callee - 2) {
                receiver_type = Some(name);
            }
        }
        self.closed_items(Some(&method), receiver_type.as_deref(), false)
    }

    fn closed_items(
        &self,
        method: Option<&str>,
        receiver_type: Option<&str>,
        force_guess: bool,
    ) -> Vec<Item> {
        let all = [
            STRING_CASES,
            STRING_UNITS,
            INTEGER_TO,
            ITER_TO,
            TIME_UNITS,
            TIME_FIELDS,
        ];
        let (selected, guess): (Vec<(&str, &[&str])>, bool) = match method {
            Some("to") => match receiver_type {
                Some("String") | Some("string") => (vec![STRING_CASES], false),
                Some("Integer") | Some("int") => (vec![INTEGER_TO], false),
                Some("Iter") => (vec![ITER_TO], false),
                Some("Duration") => (vec![TIME_UNITS], false),
                _ => (vec![STRING_CASES, INTEGER_TO, ITER_TO, TIME_UNITS], true),
            },
            Some("count") => (vec![STRING_UNITS], force_guess),
            Some("part") => (vec![TIME_FIELDS], force_guess),
            Some("truncate") => (vec![TIME_UNITS], force_guess),
            _ => (all.to_vec(), true),
        };
        let mut raw = Vec::new();
        let mut order = 0usize;
        for (set_name, members) in selected {
            for member in members {
                let Some(quality) = prefix_quality(member, &self.prefix, false) else {
                    continue;
                };
                raw.push(RawItem {
                    label: (*member).to_string(),
                    kind: KIND_ENUM_MEMBER,
                    detail: if guess {
                        format!("(guess) {set_name}")
                    } else {
                        (*set_name).to_string()
                    },
                    insert_text: (*member).to_string(),
                    insert_text_format: INSERT_TEXT_PLAIN,
                    filter_text: None,
                    quality,
                    order,
                });
                order += 1;
            }
        }
        finish(raw, if guess { L_GUESS } else { L_LOCAL })
    }

    fn enclosing_paren(&self, from: usize) -> Option<usize> {
        let mut depth = 0i32;
        let mut i = from;
        while i > 0 {
            i -= 1;
            if self.tokens[i].kind == TokenKind::Newline {
                // 跨行实参是合法的，继续向前找
                continue;
            }
            if self.tokens[i].kind != TokenKind::Punct {
                continue;
            }
            match self.text_of(i) {
                ")" | "]" | "}" => depth += 1,
                "(" => {
                    if depth == 0 {
                        return Some(i);
                    }
                    depth -= 1;
                }
                "[" | "{" => {
                    if depth == 0 {
                        return None;
                    }
                    depth -= 1;
                }
                _ => {}
            }
        }
        None
    }

    // ---- S4：修饰器 ----

    fn decorated_type_covers(&self, token_index: usize) -> bool {
        fn walk(node: &Node, index: usize) -> bool {
            if node.kind == NodeKind::DecoratedType && node.start <= index && index < node.end {
                return true;
            }
            node.children.iter().any(|child| walk(child, index))
        }
        let Some(original) = self.orig.get(token_index) else {
            return false;
        };
        walk(&self.parsed.root, *original)
    }

    fn decorator_context(&self) -> Option<Vec<Item>> {
        let prev = self.prev?;
        let mut index = prev;
        let with_index;
        loop {
            let token = self.tokens[index];
            if token.kind == TokenKind::Newline {
                return None;
            }
            if token.kind == TokenKind::Ident && self.text_of(index) == "with" {
                with_index = index;
                break;
            }
            let allowed = matches!(token.kind, TokenKind::Ident | TokenKind::Number)
                || (token.kind == TokenKind::Punct && self.text_of(index) == ",");
            if !allowed || index == 0 {
                return None;
            }
            index -= 1;
        }
        if !self.decorated_type_covers(with_index) {
            return None;
        }
        let base = with_index
            .checked_sub(1)
            .map(|i| strip_backticks(self.text_of(i)).to_string());
        let mut written: HashSet<String> = HashSet::new();
        for i in (with_index + 1)..=prev {
            if matches!(self.tokens[i].kind, TokenKind::Ident | TokenKind::Number) {
                written.insert(self.text_of(i).to_string());
            }
        }
        let width = base
            .as_deref()
            .is_none_or(|name| NUMERIC_TYPES.contains(&name));
        let mut candidates: Vec<(&str, u8, &str)> = DECORATORS
            .iter()
            .map(|name| (*name, KIND_ENUM_MEMBER, "decorator"))
            .collect();
        if width {
            candidates.extend(
                WIDTH_DECORATORS
                    .iter()
                    .map(|name| (*name, KIND_UNIT, "fixed-width")),
            );
        }
        let mut raw = Vec::new();
        for (i, (name, kind, detail)) in candidates.into_iter().enumerate() {
            if written.contains(name) {
                continue;
            }
            let Some(quality) = prefix_quality(name, &self.prefix, false) else {
                continue;
            };
            raw.push(RawItem {
                label: name.to_string(),
                kind,
                detail: detail.to_string(),
                insert_text: name.to_string(),
                insert_text_format: INSERT_TEXT_PLAIN,
                filter_text: None,
                quality,
                order: i,
            });
        }
        Some(finish(raw, L_LOCAL))
    }

    // ---- S3 / S6：实参起点 ----

    fn call_args(&self) -> Option<Vec<Item>> {
        let prev = self.prev?;
        let open = if self.is_punct(prev, "(") {
            prev
        } else if self.is_punct(prev, ",") {
            self.enclosing_paren(prev)?
        } else {
            return None;
        };
        let callee = open.checked_sub(1)?;
        if !matches!(
            self.tokens[callee].kind,
            TokenKind::Ident | TokenKind::Backtick
        ) {
            return None;
        }
        if callee >= 1
            && self.tokens[callee - 1].kind == TokenKind::Ident
            && matches!(
                self.text_of(callee - 1),
                "fn" | "function"
                    | "macro"
                    | "class"
                    | "record"
                    | "interface"
                    | "view"
                    | "test"
                    | "snapshot"
                    | "comptime"
            )
        {
            return None;
        }
        let name = strip_backticks(self.text_of(callee)).to_string();
        let written = self.written_labels(open, prev);

        if let Some(body) = self.types.get(&name) {
            if !body.members.iter().any(|m| m.kind == KIND_FIELD) {
                return None;
            }
            let visible_prv = self.prv_visible(&name);
            let mut raw = Vec::new();
            for (i, member) in body.members.iter().enumerate() {
                if member.kind != KIND_FIELD || (member.prv && !visible_prv) {
                    continue;
                }
                if written.contains(&member.name) {
                    continue;
                }
                let Some(quality) = prefix_quality(&member.name, &self.prefix, false) else {
                    continue;
                };
                raw.push(RawItem {
                    label: member.name.clone(),
                    kind: KIND_FIELD,
                    detail: member.detail.clone(),
                    insert_text: format!("{}: ${{1}}", member.name),
                    insert_text_format: INSERT_TEXT_SNIPPET,
                    filter_text: None,
                    quality,
                    order: i,
                });
            }
            return Some(finish(raw, L_LOCAL));
        }

        if let Some(f) = self.module_fns.get(&name) {
            let mut raw = Vec::new();
            for (i, param) in f.params.iter().enumerate() {
                if written.contains(&param.name) {
                    continue;
                }
                let Some(quality) = prefix_quality(&param.name, &self.prefix, false) else {
                    continue;
                };
                raw.push(RawItem {
                    label: param.name.clone(),
                    kind: KIND_VARIABLE,
                    detail: param_detail(param),
                    insert_text: format!("{}: ${{1}}", param.name),
                    insert_text_format: INSERT_TEXT_SNIPPET,
                    filter_text: None,
                    quality,
                    order: i,
                });
            }
            return Some(finish(raw, L_LOCAL));
        }
        None
    }

    fn written_labels(&self, open: usize, prev: usize) -> HashSet<String> {
        let mut written = HashSet::new();
        let mut depth = 0i32;
        for i in (open + 1)..=prev {
            if self.tokens[i].kind == TokenKind::Punct {
                match self.text_of(i) {
                    "(" | "[" | "{" => {
                        depth += 1;
                        continue;
                    }
                    ")" | "]" | "}" => {
                        depth -= 1;
                        continue;
                    }
                    _ => {}
                }
            }
            if depth == 0
                && self.tokens[i].kind == TokenKind::Ident
                && i + 1 < self.tokens.len()
                && self.is_punct(i + 1, ":")
            {
                written.insert(strip_backticks(self.text_of(i)).to_string());
            }
        }
        written
    }

    // ---- §1 六层标识符 ----

    fn identifiers(&self) -> Vec<Item> {
        let chain = self.scope_chain();
        let current = chain[0];
        let empty_prefix = self.prefix.is_empty();
        let mut candidates: Vec<(Layer, RawItem)> = Vec::new();

        for symbol in &self.table.symbols {
            let name = strip_backticks(&symbol.name).to_string();
            if name.is_empty() {
                continue;
            }
            if name.starts_with("prv_") && !chain.contains(&symbol.scope) {
                continue;
            }
            let layer = if symbol.scope == 0 {
                if symbol.kind == "import" {
                    Layer::Import
                } else {
                    Layer::Module
                }
            } else if symbol.scope == current {
                if symbol.kind == "param" {
                    Layer::Param
                } else {
                    Layer::Local
                }
            } else if chain.contains(&symbol.scope) {
                Layer::Outer
            } else {
                continue;
            };
            if empty_prefix && !matches!(layer, Layer::Local | Layer::Param) {
                continue;
            }
            let (kind, foldable) = item_kind(symbol.kind, &layer);
            let Some(quality) = prefix_quality(&name, &self.prefix, foldable) else {
                continue;
            };
            let decl = if symbol.kind == "fn" {
                self.fn_decls.get(&symbol.start)
            } else {
                None
            };
            let (label, insert_text, insert_text_format, filter_text) = match decl {
                Some(decl) => (
                    fn_label(&name, &decl.params),
                    snippet_call(&name, &decl.params),
                    INSERT_TEXT_SNIPPET,
                    Some(name.clone()),
                ),
                None => (
                    name.clone(),
                    name.clone(),
                    INSERT_TEXT_PLAIN,
                    None,
                ),
            };
            candidates.push((
                layer,
                RawItem {
                    label,
                    kind,
                    detail: self.symbol_detail(symbol, kind),
                    insert_text,
                    insert_text_format,
                    filter_text,
                    quality,
                    order: symbol.start,
                },
            ));
        }

        // 第 6 层：标准库门面（空前缀不倾倒）
        if !empty_prefix {
            let mut std_names: Vec<&(&str, &str, u8)> = STD_NAMES.iter().collect();
            std_names.sort_by(|a, b| a.0.cmp(b.0));
            for (i, (name, module, kind)) in std_names.into_iter().enumerate() {
                let Some(quality) = prefix_quality(name, &self.prefix, false) else {
                    continue;
                };
                candidates.push((
                    Layer::Std,
                    RawItem {
                        label: (*name).to_string(),
                        kind: *kind,
                        detail: format!("stdlib {module}"),
                        insert_text: (*name).to_string(),
                        insert_text_format: INSERT_TEXT_PLAIN,
                        filter_text: None,
                        quality,
                        order: i,
                    },
                ));
            }
        }

        // 第 6 层之内，内建函数与标准库门面同源：都是「语言/标准库提供、用户未声明」的名字。
        // 空前缀时不倾倒（与标准库门面一致），否则每次空白处补全都会被 40+ 项淹没。
        if !empty_prefix {
            for (i, (name, signature)) in BUILTIN_FNS.iter().enumerate() {
                let Some(quality) = prefix_quality(name, &self.prefix, true) else {
                    continue;
                };
                candidates.push((
                    Layer::Std,
                    RawItem {
                        label: (*name).to_string(),
                        kind: KIND_FUNCTION,
                        detail: (*signature).to_string(),
                        insert_text: (*name).to_string(),
                        insert_text_format: INSERT_TEXT_PLAIN,
                        filter_text: None,
                        quality,
                        order: i,
                    },
                ));
            }
        }

        // ① 同名只留最内层（局部声明遮蔽模块声明）；**同层保留不同签名**（重载），
        //    签名完全相同（重复声明）才只留后声明的那一个。
        candidates.sort_by(|a, b| {
            a.0.rank()
                .cmp(&b.0.rank())
                .then(b.1.order.cmp(&a.1.order))
                .then(a.1.label.cmp(&b.1.label))
        });
        let mut min_rank: HashMap<String, u8> = HashMap::new();
        for (layer, raw) in &candidates {
            min_rank
                .entry(base_name(raw).to_string())
                .or_insert_with(|| layer.rank());
        }
        candidates.retain(|(layer, raw)| min_rank.get(base_name(raw)) == Some(&layer.rank()));
        let mut seen = HashSet::new();
        candidates.retain(|(_, raw)| seen.insert(raw.label.clone()));

        // ② 来源 → 前缀质量 → 首次出现位置（同名重载结组）→ 声明顺序
        let mut group_start: HashMap<(u8, u8, String), usize> = HashMap::new();
        for (layer, raw) in &candidates {
            if let Some(name) = raw.filter_text.as_deref() {
                let key = (layer.rank(), raw.quality, name.to_string());
                let slot = group_start.entry(key).or_insert(raw.order);
                *slot = (*slot).min(raw.order);
            }
        }
        let order_key = |layer: &Layer, raw: &RawItem| {
            raw.filter_text
                .as_deref()
                .and_then(|name| {
                    group_start
                        .get(&(layer.rank(), raw.quality, name.to_string()))
                        .copied()
                })
                .unwrap_or(raw.order)
        };
        candidates.sort_by(|a, b| {
            a.0.rank()
                .cmp(&b.0.rank())
                .then(a.1.quality.cmp(&b.1.quality))
                .then(order_key(&a.0, &a.1).cmp(&order_key(&b.0, &b.1)))
                .then(base_name(&a.1).cmp(base_name(&b.1)))
                .then(a.1.order.cmp(&b.1.order))
                .then(a.1.label.cmp(&b.1.label))
        });

        let mut items = Vec::new();
        for (i, (layer, raw)) in candidates.into_iter().enumerate() {
            items.push(Item {
                label: raw.label,
                kind: raw.kind,
                detail: raw.detail,
                insert_text: raw.insert_text,
                insert_text_format: raw.insert_text_format,
                filter_text: raw.filter_text,
                sort_key: format!("{}{}{:03}", layer.prefix(), raw.quality, i),
            });
        }
        items
    }

    fn symbol_detail(&self, symbol: &Symbol, kind: u8) -> String {
        let name = strip_backticks(&symbol.name);
        if symbol.kind == "fn" {
            if let Some(decl) = self.fn_decls.get(&symbol.start) {
                return decl.signature.clone();
            }
            if let Some(signature) = self.signatures.get(name) {
                return signature.clone();
            }
        }
        if symbol.kind == "import" {
            return "import".to_string();
        }
        if let Some(ty) = &symbol.type_name {
            return ty.clone();
        }
        let _ = kind;
        symbol.kind.to_string()
    }
}

fn item_kind(symbol_kind: &str, layer: &Layer) -> (u8, bool) {
    match symbol_kind {
        "fn" => {
            if matches!(layer, Layer::Module) {
                (KIND_FUNCTION, true)
            } else {
                (KIND_METHOD, true)
            }
        }
        "field" => (KIND_FIELD, false),
        "param" => (KIND_VARIABLE, false),
        "binding" => (KIND_VARIABLE, false),
        "class" => (KIND_CLASS, false),
        "record" => (KIND_STRUCT, false),
        "interface" => (KIND_INTERFACE, false),
        "type" => (KIND_CLASS, false),
        "macro" => (KIND_FUNCTION, false),
        "view" => (KIND_FUNCTION, false),
        "variant" => (KIND_ENUM_MEMBER, false),
        "import" => (KIND_MODULE, false),
        _ => (KIND_VARIABLE, false),
    }
}

fn param_detail(param: &ParamInfo) -> String {
    let mut detail = param.type_name.clone().unwrap_or_else(|| "?".to_string());
    if param.has_default {
        detail.push_str(" (default)");
    }
    detail
}

fn prefix_quality(name: &str, prefix: &str, foldable: bool) -> Option<u8> {
    if prefix.is_empty() || name.starts_with(prefix) {
        return Some(0);
    }
    if foldable {
        let folded_name = name.to_lowercase();
        let folded_prefix = prefix.to_lowercase();
        if folded_name.starts_with(&folded_prefix) {
            return Some(1);
        }
    }
    None
}

fn finish(mut raw: Vec<RawItem>, layer_prefix: &str) -> Vec<Item> {
    // 同名函数/方法按「第一次出现的位置」结组，让重载相邻，同时不改变与字段的先后。
    let mut group_start: HashMap<String, usize> = HashMap::new();
    for entry in &raw {
        if let Some(name) = entry.filter_text.as_deref() {
            let slot = group_start.entry(name.to_string()).or_insert(entry.order);
            *slot = (*slot).min(entry.order);
        }
    }
    let order_key = |raw: &RawItem| {
        raw.filter_text
            .as_deref()
            .and_then(|name| group_start.get(name).copied())
            .unwrap_or(raw.order)
    };
    raw.sort_by(|a, b| {
        a.quality
            .cmp(&b.quality)
            .then(order_key(a).cmp(&order_key(b)))
            .then(base_name(a).cmp(base_name(b)))
            .then(a.order.cmp(&b.order))
            .then(a.label.cmp(&b.label))
    });
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for (i, entry) in raw.into_iter().enumerate() {
        // 标签带签名：同名不同签名保留（重载），完全相同才去重。
        if !seen.insert(entry.label.clone()) {
            continue;
        }
        items.push(Item {
            label: entry.label,
            kind: entry.kind,
            detail: entry.detail,
            insert_text: entry.insert_text,
            insert_text_format: entry.insert_text_format,
            filter_text: entry.filter_text,
            sort_key: format!("{}{}{:03}", layer_prefix, entry.quality, i),
        });
    }
    items
}

fn is_std_type(name: &str) -> bool {
    STD_NAMES.iter().any(|(std_name, _, _)| *std_name == name)
        || crate::stdlib_members::members_of(name).is_some()
}

fn std_children(segment: &str) -> &'static [&'static str] {
    match segment {
        "collections" => &["list"],
        "core" => &["io"],
        "data" => &["json"],
        "db" => &["pool", "sqlite"],
        "text" => &["regex"],
        "web" => &["http", "server"],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 在 marker 之后立即补全。
    fn after(src: &str, marker: &str) -> Vec<Item> {
        let at = src.find(marker).expect("marker 不在源码里") + marker.len();
        complete_at(src, at)
    }

    fn labels(items: &[Item]) -> Vec<String> {
        items.iter().map(|item| item.label.clone()).collect()
    }

    fn has(items: &[Item], label: &str) -> bool {
        items.iter().any(|item| item.label == label)
    }

    // ---- S1 成员补全 ----

    #[test]
    fn s1_members_come_from_the_param_annotation() {
        let src = "record Todo {\n    id: Integer\n    title: String\n    done: Boolean\n}\nfn f(todo: Todo) {\n    todo.\n}\n";
        let items = after(src, "todo.");
        assert_eq!(labels(&items), vec!["id", "title", "done"]);
        assert!(items.iter().all(|item| item.kind == KIND_FIELD));
        assert!(items.iter().all(|item| item.sort_key.starts_with("00")));
    }

    #[test]
    fn s1_members_do_not_mix_in_module_names_or_keywords() {
        let src = "record Todo {\n    id: Integer\n}\nfn f(todo: Todo) {\n    todo.\n}\n";
        let items = after(src, "todo.");
        assert!(!has(&items, "f"));
        assert!(!has(&items, "fn"));
        assert_eq!(items.len(), 1);
    }

    #[test]
    fn s1_prv_members_are_hidden_outside_the_type_body() {
        let src = "class Conn {\n    prv_socket: Integer\n    port: Integer\n}\nfn f(conn: Conn) {\n    conn.\n}\n";
        let items = after(src, "conn.");
        assert_eq!(labels(&items), vec!["port"]);
    }

    #[test]
    fn s1_prv_members_are_visible_inside_the_type_body() {
        let src = "class Conn {\n    prv_socket: Integer\n    fn peek() -> Integer {\n        prv_\n    }\n}\n";
        let items = after(src, "        prv_");
        assert!(has(&items, "prv_socket"), "{:?}", labels(&items));
    }

    #[test]
    fn s1_unannotated_receiver_falls_back_to_the_module_union_with_guess() {
        let src = "record A {\n    a1: Integer\n}\nrecord B {\n    b1: Integer\n}\nfn f(x) {\n    x.\n}\n";
        let items = after(src, "x.");
        assert!(has(&items, "a1"));
        assert!(has(&items, "b1"));
        assert!(items.iter().all(|item| item.sort_key.starts_with("40")));
        assert!(items.iter().all(|item| item.detail.starts_with("(guess)")));
    }

    #[test]
    fn s1_receiver_name_matches_same_named_type() {
        let src =
            "record Todo {\n    id: Integer\n    title: String\n}\nfn f(todo) {\n    todo.\n}\n";
        let items = after(src, "todo.");
        assert_eq!(labels(&items), vec!["id", "title"]);
        assert!(items.iter().all(|item| item.sort_key.starts_with("00")));
    }

    #[test]
    fn s1_type_name_receiver_gets_static_members() {
        let src = "fn f() {\n    Integer.\n}\n";
        let items = after(src, "Integer.");
        assert!(has(&items, "parse"));
        assert!(has(&items, "tryParse"));
    }

    #[test]
    fn s1_stdlib_facade_members_come_from_docs() {
        let src = "fn f() {\n    Regex.\n}\n";
        let items = after(src, "Regex.");
        let names = labels(&items);
        for expected in ["compile", "escape", "isMatch", "first", "all", "replace", "split"] {
            assert!(names.contains(&expected.to_string()), "Regex. 缺 {expected}: {names:?}");
        }
        // 同文件里 Match 的成员与别的模块的成员都不能混进来。
        for foreign in ["value", "group", "groups", "span", "tryParse", "map", "isqrt"] {
            assert!(!names.contains(&foreign.to_string()), "Regex. 混入了 {foreign}: {names:?}");
        }
        assert!(items.iter().all(|item| item.sort_key.starts_with("30")));
        let compile = items.iter().find(|item| item.label == "compile").unwrap();
        assert_eq!(compile.kind, KIND_FUNCTION);
        let is_match = items.iter().find(|item| item.label == "isMatch").unwrap();
        assert_eq!(is_match.kind, KIND_METHOD);
        assert!(is_match.detail.starts_with("r.isMatch("), "{}", is_match.detail);
    }

    #[test]
    fn s1_integer_facade_has_documented_members() {
        let src = "fn f() {\n    Integer.\n}\n";
        let names = labels(&after(src, "Integer."));
        for expected in ["parse", "tryParse", "MAX", "MIN", "to", "abs", "clamp", "gcd"] {
            assert!(names.contains(&expected.to_string()), "Integer. 缺 {expected}: {names:?}");
        }
        // `int` 是文档里的别名，查同一张表。
        let alias = labels(&after("fn f() {\n    int.\n}\n", "int."));
        assert!(alias.contains(&"tryParse".to_string()), "{alias:?}");
    }

    #[test]
    fn s1_facade_without_doc_table_stays_empty() {
        let src = "fn f() {\n    Result.\n}\n";
        assert!(after(src, "Result.").is_empty());
    }

    #[test]
    fn s1_prefix_filters_members() {
        let src = "record Todo {\n    id: Integer\n    title: String\n}\nfn f(todo: Todo) {\n    todo.ti\n}\n";
        let items = after(src, "todo.ti");
        assert_eq!(labels(&items), vec!["title"]);
    }

    // ---- S2 前导点隐式成员 ----

    #[test]
    fn s2_string_to_gives_only_cases() {
        let src = "fn f(name: String) {\n    let upper = name.to(.upper)\n}\n";
        let items = after(src, "name.to(.");
        assert_eq!(labels(&items), vec!["upper", "lower", "title"]);
        assert!(!has(&items, "hex"));
        assert!(!has(&items, "list"));
        assert!(!has(&items, "milliseconds"));
        assert!(items.iter().all(|item| item.kind == KIND_ENUM_MEMBER));
    }

    #[test]
    fn s2_integer_to_gives_only_radix_options() {
        let src = "fn f(n: Integer) {\n    let h = n.to(.hex)\n}\n";
        let items = after(src, "n.to(.");
        assert_eq!(labels(&items), vec!["hex", "bin", "oct"]);
    }

    #[test]
    fn s2_count_gives_units() {
        let src = "fn f(s: String) {\n    let c = s.count(.inByte)\n}\n";
        let items = after(src, "s.count(.");
        assert_eq!(labels(&items), vec!["inGrapheme", "inByte", "inCodePoint"]);
    }

    #[test]
    fn s2_unknown_receiver_gives_the_union_and_marks_guess() {
        let src = "fn g() -> Integer => 1\nfn f() {\n    let x = g()\n    let y = x.to(.list)\n}\n";
        let items = after(src, "x.to(.");
        assert!(has(&items, "upper"));
        assert!(has(&items, "hex"));
        assert!(has(&items, "list"));
        assert!(has(&items, "milliseconds"));
        assert!(items.iter().all(|item| item.sort_key.starts_with("40")));
    }

    #[test]
    fn s2_does_not_mix_in_normal_members() {
        let src = "record Todo {\n    id: Integer\n}\nfn f(name: String) {\n    let upper = name.to(.upper)\n}\n";
        let items = after(src, "name.to(.");
        assert!(!has(&items, "id"));
    }

    // ---- S3 命名实参 ----

    #[test]
    fn s3_named_arguments_carry_colon_and_placeholder() {
        let src = "fn greet(name: string, punct: string = \"!\") -> String {\n    \"hi\"\n}\nfn f() {\n    greet(\n}\n";
        let items = after(src, "    greet(");
        assert_eq!(labels(&items), vec!["name", "punct"]);
        assert_eq!(items[0].insert_text, "name: ${1}");
        assert_eq!(items[1].insert_text, "punct: ${1}");
        assert!(items
            .iter()
            .all(|item| item.insert_text_format == INSERT_TEXT_SNIPPET));
        assert!(items[1].detail.contains("default"), "{}", items[1].detail);
    }

    #[test]
    fn s3_already_written_labels_are_not_repeated() {
        let src = "fn greet(name: string, punct: string = \"!\") -> String {\n    \"hi\"\n}\nfn f() {\n    greet(name: \"ada\", )\n}\n";
        let items = after(src, "greet(name: \"ada\", ");
        assert_eq!(labels(&items), vec!["punct"]);
    }

    // ---- 函数补全：snippet 与重载 ----

    #[test]
    fn function_completion_inserts_parameter_placeholders() {
        let src = "fn greet(name: String, age: Integer) -> String {\n    \"hi\"\n}\nfn f() {\n    gre\n}\n";
        let items = after(src, "    gre");
        assert_eq!(items.len(), 1, "{:?}", labels(&items));
        let item = &items[0];
        assert_eq!(item.label, "greet(name: String, age: Integer)");
        assert_eq!(item.insert_text, "greet(${1:name}, ${2:age})");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
        assert_eq!(item.filter_text.as_deref(), Some("greet"));
        assert_eq!(item.kind, KIND_FUNCTION);
        assert!(item.sort_key.starts_with("10"), "{}", item.sort_key);
        assert!(item.detail.starts_with("fn greet("), "{}", item.detail);
    }

    #[test]
    fn function_without_parameters_inserts_an_empty_call() {
        let src = "fn ping() -> Integer => 1\nfn f() {\n    pin\n}\n";
        let items = after(src, "    pin");
        assert_eq!(items.len(), 1, "{:?}", labels(&items));
        assert_eq!(items[0].label, "ping()");
        assert_eq!(items[0].insert_text, "ping()");
        assert_eq!(items[0].insert_text_format, INSERT_TEXT_SNIPPET);
    }

    #[test]
    fn overloaded_functions_are_all_completed_and_adjacent() {
        let src = "fn greet(name: String) -> String {\n    name\n}\nfn greet(age: Integer) -> String {\n    \"hi\"\n}\nfn f() {\n    gre\n}\n";
        let items = after(src, "    gre");
        assert_eq!(items.len(), 2, "{:?}", labels(&items));
        assert_eq!(items[0].filter_text.as_deref(), Some("greet"));
        assert_eq!(items[1].filter_text.as_deref(), Some("greet"));
        assert_eq!(
            labels(&items),
            vec![
                "greet(name: String)".to_string(),
                "greet(age: Integer)".to_string()
            ]
        );
        assert_eq!(items[0].insert_text, "greet(${1:name})");
        assert_eq!(items[1].insert_text, "greet(${1:age})");
        assert!(items
            .iter()
            .all(|item| item.insert_text_format == INSERT_TEXT_SNIPPET));
        // 同一个来源前缀，sortText 序号连续 → 重载相邻。
        assert_eq!(items[0].sort_key[..3], items[1].sort_key[..3]);
        let first: u32 = items[0].sort_key[3..].parse().unwrap();
        let second: u32 = items[1].sort_key[3..].parse().unwrap();
        assert_eq!(second, first + 1, "{} / {}", items[0].sort_key, items[1].sort_key);
    }

    #[test]
    fn duplicate_identical_signature_is_completed_once() {
        let src = "fn dup(a: Integer) -> Integer {\n    a\n}\nfn dup(a: Integer) -> Integer {\n    a\n}\nfn f() {\n    du\n}\n";
        let items = after(src, "    du");
        assert_eq!(items.len(), 1, "{:?}", labels(&items));
        assert_eq!(items[0].label, "dup(a: Integer)");
    }

    #[test]
    fn methods_also_get_signature_labels_and_snippets() {
        let src = "class Counter {\n    fn inc(by: Integer) -> Integer {\n        by\n    }\n}\nfn f(c: Counter) {\n    c.inc\n}\n";
        let items = after(src, "    c.inc");
        assert_eq!(items.len(), 1, "{:?}", labels(&items));
        assert_eq!(items[0].label, "inc(by: Integer)");
        assert_eq!(items[0].insert_text, "inc(${1:by})");
        assert_eq!(items[0].insert_text_format, INSERT_TEXT_SNIPPET);
        assert_eq!(items[0].filter_text.as_deref(), Some("inc"));
    }

    // ---- S4 修饰器 ----

    #[test]
    fn s4_after_with_gives_decorators_and_widths() {
        let src = "fn f() {\n    let a: int with \n}\n";
        let items = after(src, "int with ");
        assert_eq!(items.len(), 8, "{:?}", labels(&items));
        assert!(has(&items, "positive-only"));
        assert!(has(&items, "negative-only"));
        assert!(has(&items, "preferred-binary-format"));
        assert!(has(&items, "32b"));
        assert!(has(&items, "64b"));
    }

    #[test]
    fn s4_written_decorators_are_dropped() {
        let src = "fn f() {\n    let a: int with 32b, \n}\n";
        let items = after(src, "with 32b, ");
        assert_eq!(items.len(), 7, "{:?}", labels(&items));
        assert!(!has(&items, "32b"));
        assert!(has(&items, "positive-only"));
    }

    #[test]
    fn s4_statement_with_is_not_a_decorator_position() {
        let src = "fn f() {\n    with expr\n    \n}\n";
        let items = after(src, "with expr\n    ");
        assert!(!has(&items, "positive-only"));
    }

    // ---- S5 import 路径 ----

    #[test]
    fn s5_std_top_level_segments() {
        let src = "import @std/\n";
        let items = after(src, "import @std/");
        assert_eq!(
            labels(&items),
            vec![
                "cli",
                "collections",
                "core",
                "data",
                "db",
                "log",
                "random",
                "term",
                "text",
                "web"
            ]
        );
        assert!(items.iter().all(|item| item.kind == KIND_MODULE));
        assert!(items.iter().all(|item| item.sort_key.starts_with("20")));
    }

    #[test]
    fn s5_std_second_level() {
        let src = "import @std/core/\n";
        let items = after(src, "import @std/core/");
        assert_eq!(labels(&items), vec!["io"]);
    }

    #[test]
    fn s5_std_prefix_filters_segments() {
        let src = "import @std/co\n";
        let items = after(src, "import @std/co");
        assert_eq!(labels(&items), vec!["collections", "core"]);
    }

    #[test]
    fn s5_project_namespace_without_index_is_empty() {
        let src = "import @app/\n";
        let items = after(src, "import @app/");
        assert!(items.is_empty(), "{:?}", labels(&items));
    }

    // ---- S6 record / class 构造 ----

    #[test]
    fn s6_record_construction_gives_fields() {
        let src = "record Todo {\n    id: Integer\n    title: String\n    createdAt: DateTime = DateTime.now()\n}\nfn todoFrom(row: db.Row) -> Todo {\n    Todo(\n}\n";
        let items = after(src, "Todo(");
        assert_eq!(labels(&items), vec!["id", "title", "createdAt"]);
        assert!(items.iter().all(|item| item.kind == KIND_FIELD));
        assert_eq!(items[0].insert_text, "id: ${1}");
        assert_eq!(items[0].insert_text_format, INSERT_TEXT_SNIPPET);
        assert!(items[2].detail.contains("default"), "{}", items[2].detail);
    }

    // ---- §1 六层 ----

    #[test]
    fn six_layers_empty_prefix_only_local_and_param() {
        let src = "let outer = 1\nfn f(p: Integer) {\n    let inner = 2\n    \n}\n";
        let items = after(src, "let inner = 2\n    ");
        assert_eq!(labels(&items), vec!["inner", "p"]);
        assert!(items[0].sort_key.starts_with("00"));
        assert!(items[1].sort_key.starts_with("01"));
    }

    #[test]
    fn six_layers_outer_function_bindings_come_third() {
        let src = "fn outer() {\n    let captured = 1\n    fn inner() {\n        cap\n    }\n}\n";
        let items = after(src, "        cap");
        assert_eq!(labels(&items), vec!["captured"]);
        assert!(items[0].sort_key.starts_with("02"));
    }

    #[test]
    fn six_layers_module_declarations() {
        let src = "record Shape {\n    w: Integer\n}\nfn f() {\n    Sh\n}\n";
        let items = after(src, "    Sh");
        assert!(has(&items, "Shape"));
        assert_eq!(items[0].kind, KIND_STRUCT);
        assert!(items[0].sort_key.starts_with("10"));
    }

    #[test]
    fn six_layers_import_bindings() {
        let src = "import { read, write } from @std/core/io\nfn f() {\n    rea\n}\n";
        let items = after(src, "    rea");
        assert!(has(&items, "read"));
        assert_ne!(items[0].label, "write");
        assert_eq!(items[0].kind, KIND_MODULE);
        assert!(items[0].sort_key.starts_with("20"));
    }

    #[test]
    fn six_layers_stdlib_facade_last() {
        let src = "fn f() {\n    Str\n}\n";
        let items = after(src, "    Str");
        assert!(has(&items, "String"));
        assert_eq!(items[0].kind, KIND_CLASS);
        assert!(items[0].sort_key.starts_with("30"));
    }

    #[test]
    fn six_layers_inner_scope_wins_over_module() {
        let src = "let x = 1\nfn f() {\n    let x = 2\n    x\n}\n";
        let items = after(src, "    let x = 2\n    x");
        assert_eq!(items.len(), 1, "{:?}", labels(&items));
        assert!(items[0].sort_key.starts_with("00"));
    }

    // ---- 前缀与折叠 ----

    #[test]
    fn prefix_keeps_hyphenated_names_whole() {
        let src = "let user-count = 1\nfn f() {\n    user-c\n}\n";
        let items = after(src, "    user-c");
        assert_eq!(labels(&items), vec!["user-count"]);
    }

    #[test]
    fn backtick_names_match_by_inner_text_and_insert_bare() {
        let src = "let \u{60}x-1\u{60} = 1\nfn f() {\n    x-1\n}\n";
        let items = after(src, "    x-1");
        assert_eq!(labels(&items), vec!["x-1"]);
        assert_eq!(items[0].insert_text, "x-1");
    }

    #[test]
    fn folding_matches_functions_but_yields_one_item() {
        let src = "fn GetName() -> Integer => 1\nfn f() {\n    get\n}\n";
        let items = after(src, "    get");
        assert_eq!(labels(&items), vec!["GetName()"]);
        assert_eq!(items[0].filter_text.as_deref(), Some("GetName"));
        assert_eq!(items[0].kind, KIND_FUNCTION);
        assert_eq!(items[0].sort_key.chars().nth(2), Some('1'));
    }

    #[test]
    fn case_sensitive_prefix_quality_is_zero() {
        let src = "fn getName() -> Integer => 1\nfn f() {\n    getName\n}\n";
        let items = after(src, "    getName");
        assert_eq!(labels(&items), vec!["getName()"]);
        assert_eq!(items[0].filter_text.as_deref(), Some("getName"));
        assert_eq!(items[0].sort_key.chars().nth(2), Some('0'));
    }

    #[test]
    fn fields_do_not_fold() {
        let src = "record Todo {\n    title: String\n}\nfn f(todo: Todo) {\n    todo.TITLE\n}\n";
        let items = after(src, "todo.TITLE");
        assert!(items.is_empty(), "{:?}", labels(&items));
    }

    // ---- 上下文判定 ----

    #[test]
    fn no_completion_inside_line_comment() {
        let src = "fn f() {\n    // 这里 todo.\n}\n";
        let items = after(src, "// 这里 ");
        assert!(items.is_empty(), "{:?}", labels(&items));
    }

    #[test]
    fn no_completion_inside_block_comment_and_string() {
        let block = "fn f() {\n    /* a b */\n}\n";
        assert!(after(block, "/* a b").is_empty());
        let string = "let s = \"abc\"\n";
        assert!(complete_at(string, 9).is_empty());
    }

    #[test]
    fn no_completion_after_a_number_dot() {
        let src = "fn f() {\n    let a = 1.\n}\n";
        let items = after(src, "let a = 1.");
        assert!(items.is_empty(), "{:?}", labels(&items));
    }

    #[test]
    fn complete_accepts_line_and_byte_column_on_import_line() {
        let items = complete("import @std/\n", 0, 13);
        assert_eq!(items.len(), 10, "{:?}", labels(&items));
    }

    #[test]
    fn complete_accepts_line_and_byte_column() {
        let src =
            "// 中文注释\nrecord Todo {\n    id: Integer\n}\nfn f(todo: Todo) {\n    todo.\n}\n";
        let items = complete(src, 5, 9);
        assert_eq!(labels(&items), vec!["id"]);
    }

    /// 回归：`pri` 必须能补到内建 `print`。
    /// 内建函数既不来自用户声明、也不在 docs/stdlib 的函数表里，漏掉就完全补不到。
    #[test]
    fn builtin_functions_are_completed_by_prefix() {
        let items = after("\npri", "pri");
        assert!(has(&items, "print"), "{:?}", labels(&items));
        assert!(!has(&items, "write"), "{:?}", labels(&items));
        let print = items.iter().find(|item| item.label == "print").unwrap();
        assert_eq!(print.kind, KIND_FUNCTION);
        assert!(print.detail.contains("print("), "{}", print.detail);

        let wr = after("\nwri", "wri");
        assert!(has(&wr, "write"), "{:?}", labels(&wr));
    }

    /// 空前缀时内建不倾倒（与标准库门面同一策略）。
    #[test]
    fn builtins_are_not_dumped_on_empty_prefix() {
        let src = "fn f() {\n    let a = 1\n    \n}\n";
        let items = after(src, "let a = 1\n    ");
        assert!(!has(&items, "print"), "{:?}", labels(&items));
    }

    /// 回归：`Regex.` 必须补出标准库门面成员（来自 docs/stdlib 生成表）。
    #[test]
    fn stdlib_facade_members_are_completed() {
        let items = after("\nlet r = Regex.", "let r = Regex.");
        assert!(has(&items, "compile"), "{:?}", labels(&items));
        assert!(has(&items, "isMatch"), "{:?}", labels(&items));
        assert!(has(&items, "replace"), "{:?}", labels(&items));
        assert_eq!(items[0].sort_key.chars().next(), Some('3'), "{:?}", items[0].sort_key);
    }
}
