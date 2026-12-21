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
const KIND_KEYWORD: u8 = 14;

// ---- 来源前缀（completion.md §4 ①） ----
const L_LOCAL: &str = "00";
const L_PARAM: &str = "01";
const L_OUTER: &str = "02";
const L_MODULE: &str = "10";
const L_IMPORT: &str = "20";
const L_STD: &str = "30";
const L_GUESS: &str = "40";
/// 上下文语法（关键字固定结构）：排在形参之后、模块级声明之前。
/// 与 L_STD 等既有前缀并存，不改动它们的含义。
const L_CTX: &str = "05";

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

/// 标准库门面（第 6 层）：docs/stdlib 的入口名字。
/// 生成器（crates/henosis/tests/stdlib_members.rs）按 doc 路径用它把模块名映射到门面名。
pub const STD_NAMES: &[(&str, &str, u8)] = &[
    ("Boolean", "core", KIND_CLASS),
    ("DateTime", "core/time", KIND_CLASS),
    ("Decimal", "core/integer", KIND_CLASS),
    ("Duration", "core/time", KIND_CLASS),
    ("Error", "core", KIND_INTERFACE),
    ("File", "std/fs", KIND_CLASS),
    // `Fs` 是 fs.md 的门面（模块级函数 `read` / `write` / `list` …）。
    // 少了这一行，`facades_for("std/fs")` 返回空 → `fs.read` 这类模块级函数
    // 的 owner 解析不出来 → **整个 fs.md 的 14 个成员都没进生成表**。
    // 文档有、表里没有，是静默丢失：补全敲 `Fs.` 什么都补不到。
    ("Fs", "std/fs", KIND_CLASS),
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
pub const BUILTIN_FNS: &[(&str, &str, &[&str])] = &[
    ("print", "print(...) -> None", &["value"]),
    ("write", "write(...) -> None", &["value"]),
    // 测试断言（docs/stdlib/std/test.md 函数表）：一样由 eval 的 call_global 直接分派。
    (
        "assertNear",
        "assertNear(actual: Number, expected: Number, tolerance: Number = 1e-9) -> None",
        &["actual", "expected", "tolerance"],
    ),
];

/// 上下文语法：语句起始处（关键字前缀）可补的固定结构。
///
/// 事实源：docs/decisions/0004（语法基线）、0026（quote / comptime）、0027（macro）、
/// 0028（when / then / filled with / 算符族），触发条件与 parser.rs 的语句分派一致。
/// 每条都是 snippet：占位默认文本取语法里的占位符（condition / pattern / expression …）。
struct KeywordSnippet {
    /// 前缀触发词（也是前缀匹配的基准）。
    keyword: &'static str,
    /// 下拉列表里显示的可读形态。
    label: &'static str,
    /// 语法形态（detail）。
    detail: &'static str,
    /// 插入文本（snippet，insertTextFormat = 2）。
    insert: &'static str,
}

const KEYWORD_SNIPPETS: &[KeywordSnippet] = &[
    KeywordSnippet {
        keyword: "if",
        label: "if then else",
        detail: "if <condition> then <a> else <b>（0004：表达式形态必须带 then）",
        insert: "if ${1:condition} then ${2:a} else ${3:b}",
    },
    // 块形态的 if：`if c { … } else if c2 { … } else { … }`。
    //
    // 与上一条的 then 形态并存：`else if` 是多路分支的惯用写法（parser 把第三子放成
    // 内层 If 节点），光有 then 形态的话，用户在 `else` 后面补到的是
    // `else if c then a else b`——合法但不是块形态的那种写法。
    KeywordSnippet {
        keyword: "if",
        label: "if { } else if …",
        detail: "if <condition> { … } else if <condition> { … } else { … }（多路分支）",
        insert: "if ${1:condition} {\n\t${2}\n} else if ${3:condition} {\n\t${4}\n} else {\n\t${5}\n}",
    },
    KeywordSnippet {
        keyword: "for",
        label: "for in",
        detail: "for <item> in <iterable> { … }（0028 的 for / with N parts 见 for 头）",
        insert: "for ${1:item} in ${2:iterable} {\n\t${3}\n}",
    },
    KeywordSnippet {
        keyword: "switch",
        label: "switch",
        detail: "switch <value> { <pattern> => <body> }（穷尽性检查见 0004）",
        insert: "switch ${1:value} {\n\t${2:pattern} => ${3:body}\n}",
    },
    KeywordSnippet {
        keyword: "on",
        label: "on fail",
        detail: "transaction { … } on fail (e) => { … }（0004 的补偿机制）",
        insert: "on fail (${1:error}) => {\n\t${2}\n}",
    },
    KeywordSnippet {
        keyword: "expect",
        label: "expect error",
        detail: "expect error { <expression> }（docs/std/test.md）",
        insert: "expect error { ${1:expression} }",
    },
    KeywordSnippet {
        keyword: "return",
        label: "return",
        detail: "return <expression>（裸 return 用于无返回值；两者语义层都是 keyword）",
        insert: "return ${1:expression}",
    },
    KeywordSnippet {
        keyword: "break",
        label: "break",
        detail: "break when <condition>（语句后缀）；无后缀即无条件跳出",
        insert: "break when ${1:condition}",
    },
    KeywordSnippet {
        keyword: "continue",
        label: "continue",
        detail: "continue（跳过本轮剩余语句，进入下一轮）",
        insert: "continue",
    },
    KeywordSnippet {
        keyword: "decoration-set",
        label: "decoration-set",
        detail: "decoration-set @<path> { … }（0004 / 13-numerics-and-decorators）",
        insert: "decoration-set @${1:path} {\n\t${2}\n}",
    },
    KeywordSnippet {
        keyword: "comptime",
        label: "comptime",
        detail: "comptime { … }（0026：启动时求值一次）",
        insert: "comptime {\n\t${1}\n}",
    },
    KeywordSnippet {
        keyword: "quote",
        label: "quote",
        detail: "quote { … }（0026：把一段语法变成值）",
        insert: "quote {\n\t${1}\n}",
    },
    KeywordSnippet {
        keyword: "macro",
        label: "macro",
        detail: "macro <name>(<params>) { … }（0027）",
        insert: "macro ${1:name}(${2:params}) {\n\t${3}\n}",
    },
    KeywordSnippet {
        keyword: "extend",
        label: "extend",
        detail: "extend <Type> { … }（0004：给已有类型加方法）",
        insert: "extend ${1:Type} {\n\t${2}\n}",
    },
    KeywordSnippet {
        keyword: "transaction",
        label: "transaction on fail",
        detail: "transaction { … } on fail (e) => { … }（0004）",
        insert: "transaction {\n\t${1}\n} on fail (${2:error}) => {\n\t${3}\n}",
    },
    KeywordSnippet {
        keyword: "with",
        label: "with",
        detail: "with <expression> { … }（0004：语句形态，不是修饰器）",
        insert: "with ${1:expression} {\n\t${2}\n}",
    },
    KeywordSnippet {
        keyword: "import",
        label: "import from",
        // 占位用真实存在的内建模块（@<层>/<模块>，0032 D4/D5）：旧文案里的 @std/core 不存在。
        detail: "import { <names> } from @<layer>/<module>（0004 / 0015）",
        insert: "import { ${1:names} } from @${2:core/text}",
    },
    KeywordSnippet {
        keyword: "test",
        label: "test",
        detail: "test \"<name>\" { … }（docs/std/test.md）",
        insert: "test \"${1:name}\" {\n\t${2}\n}",
    },
    // 参数化用例（docs/std/test.md 函数表）：每条记录的字段成为同名绑定。
    KeywordSnippet {
        keyword: "test",
        label: "test for",
        detail: "test \"<name>\" for [ (field: value), … ] { … }（docs/std/test.md）",
        insert: "test \"${1:name}\" for [\n\t(${2:field}: ${3:value}),\n] {\n\t${4}\n}",
    },
    KeywordSnippet {
        keyword: "snapshot",
        label: "snapshot",
        detail: "snapshot \"<name>\" { … }（docs/std/test.md）",
        insert: "snapshot \"${1:name}\" {\n\t${2}\n}",
    },
    KeywordSnippet {
        keyword: "while",
        label: "while",
        detail: "while <condition> { … }（0004：普通循环语句）",
        insert: "while ${1:condition} {\n\t${2}\n}",
    },
    KeywordSnippet {
        keyword: "fn",
        label: "fn",
        detail: "fn <name>(<params>) -> <Return> { … }（0004）",
        insert: "fn ${1:name}(${2:params}) -> ${3:Return} {\n\t${4}\n}",
    },
    KeywordSnippet {
        keyword: "function",
        label: "function",
        detail: "function <name>(<params>) -> <Return> { … }（0004：与 fn 等价）",
        insert: "function ${1:name}(${2:params}) -> ${3:Return} {\n\t${4}\n}",
    },
    // 边界声明（ADR 0043 D1）：extern / export 只在**语句起始**给出，不出现在
    // 表达式位置——is_expression_keyword 不含它们，所以 `let f = extern` 不会弹这两个，
    // 普通表达式不被污染。
    KeywordSnippet {
        keyword: "extern",
        label: "extern fn",
        detail: "extern fn <name>(<params>) -> <Return>（ADR 0043：宿主提供实现，不能写函数体）",
        insert: "extern fn ${1:name}(${2:params}) -> ${3:Return}",
    },
    KeywordSnippet {
        keyword: "export",
        label: "export fn",
        detail: "export fn <name>(<params>) -> <Return> { … }（ADR 0043：额外导出 hn_v1_<name>）",
        insert: "export fn ${1:name}(${2:params}) -> ${3:Return} {\n\t${4}\n}",
    },
    KeywordSnippet {
        keyword: "record",
        label: "record",
        detail: "record <Name> { <field>: <Type> }（0004）",
        insert: "record ${1:Name} {\n\t${2:field}: ${3:Integer}\n}",
    },
    KeywordSnippet {
        keyword: "class",
        label: "class",
        detail: "class <Name> { … }（0004）",
        insert: "class ${1:Name} {\n\t${2}\n}",
    },
    KeywordSnippet {
        keyword: "interface",
        label: "interface",
        detail: "interface <Name> { … }（0004）",
        insert: "interface ${1:Name} {\n\t${2}\n}",
    },
    KeywordSnippet {
        keyword: "view",
        label: "view",
        detail: "view <Name> { … }（0004：声明式块）",
        insert: "view ${1:Name} {\n\t${2}\n}",
    },
    KeywordSnippet {
        keyword: "namespace",
        label: "namespace",
        detail: "namespace <a.b.c>（0004：点分名字，无块）",
        insert: "namespace ${1:app.models}",
    },
    KeywordSnippet {
        keyword: "let",
        label: "let",
        detail: "let <name> = <value>（0004）",
        insert: "let ${1:name} = ${2:value}",
    },
    KeywordSnippet {
        keyword: "var",
        label: "var",
        detail: "var <name> = <value>（0004）",
        insert: "var ${1:name} = ${2:value}",
    },
    KeywordSnippet {
        keyword: "const",
        label: "const",
        detail: "const <name> = <value>（0004）",
        insert: "const ${1:name} = ${2:value}",
    },
];

/// main 是标识符而不是关键字（0004：省略 fn 只允许用于 main），不参与 describe 关键字校验。
const STRUCT_SNIPPETS: &[KeywordSnippet] = &[KeywordSnippet {
    keyword: "main",
    label: "main",
    detail: "main() { … }（0004：省略 fn 只允许用于 main）",
    insert: "main() {\n\t${1}\n}",
}];

/// let / var / const 只在行首触发：避免和标识符补全抢前缀。
fn is_line_only_keyword(keyword: &str) -> bool {
    matches!(keyword, "let" | "var" | "const")
}

/// 既可以当语句、也可以当表达式（`let q = quote { … }` / `let t = comptime { … }`）。
/// 其余关键字结构只在语句起始处出现，表达式位置不倾倒。
fn is_expression_keyword(keyword: &str) -> bool {
    matches!(keyword, "quote" | "comptime")
}

/// 语句起始处没有前缀时不倾倒（与标准库门面同一策略）；单字符前缀先让给标识符。
const MIN_KEYWORD_PREFIX: usize = 2;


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
    // ADR 0041 §9：`|>` 右侧只列可调用的调用目标（不倾倒关键字 / 任意值变量）。
    if ctx.after_pipe() {
        return ctx.identifiers();
    }
    if let Some(items) = ctx.decorator_context() {
        return items;
    }
    if let Some(items) = ctx.call_args() {
        return items;
    }
    // 上下文语法（互斥位置）：定长列表的 filled with、for 头的 with N parts、语句后缀。
    if let Some(items) = ctx.list_fill_context() {
        return items;
    }
    if let Some(items) = ctx.for_parts_context() {
        return items;
    }
    if let Some(items) = ctx.statement_suffix() {
        return items;
    }
    // 关键字结构与 is 判定汇入标识符层，按 sortText 统一排序。
    let mut items = ctx.identifiers();
    items.extend(ctx.keyword_snippets());
    items.extend(ctx.is_operand_snippets());
    items.sort_by(|a, b| a.sort_key.cmp(&b.sort_key));
    items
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

/// 形参 / 返回类型的标签文本：元组类型走 check 的口径渲染成 (Integer, Text)，
/// 其余保持 symbols 的「外层名」既有形态（List 而不是 List<Integer>）——
/// 补全标签一直是后者，不借这次改掉既有展示。
fn param_type_label(param: &Node) -> Option<String> {
    match crate::check::annotation_node_of(param) {
        Some(ann) if crate::check::annotation_has_tuple(ann) => crate::check::annotation_display(ann),
        _ => crate::symbols::type_name_of(param),
    }
}

fn return_type_label(node: &Node) -> Option<String> {
    match crate::check::annotation_node_of(node) {
        Some(ann) if crate::check::annotation_has_tuple(ann) => crate::check::annotation_display(ann),
        _ => crate::symbols::type_name_of(node),
    }
}

fn fn_params(node: &Node) -> Vec<ParamInfo> {
    node.children
        .iter()
        .filter(|c| c.kind == NodeKind::Param)
        .map(|p| ParamInfo {
            name: strip_backticks(p.text.as_deref().unwrap_or("")).to_string(),
            type_name: param_type_label(p),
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

/// 上下文语法候选：固定结构一律走 snippet，占位默认文本取语法里的占位符。
fn keyword_item(label: &str, detail: &str, insert: &str, quality: u8, order: usize) -> RawItem {
    RawItem {
        label: label.to_string(),
        kind: KIND_KEYWORD,
        detail: detail.to_string(),
        insert_text: insert.to_string(),
        insert_text_format: INSERT_TEXT_SNIPPET,
        filter_text: None,
        quality,
        order,
    }
}


/// 签名里的一个参数（只用于补全；不参与类型检查）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct SignatureParam {
    /// 占位默认文本：参数名，或隐式成员实参（.year）、可变参（...）。
    placeholder: String,
    /// 能否作为命名实参（隐式成员与可变参不作为命名实参）。
    named: bool,
    /// 签名里的原文，作为 detail。
    raw: String,
}

/// 从签名原文的 (...) 里取参数表：按顶层逗号切分，参数名取 ':' 之前。
///
/// 例：`Regex.compile(pattern: String, flags: List<Regex.flags> = [])` →
/// `[pattern, flags]`。解析失败返回 None，调用方退回纯名字——
/// 不允许输出残缺的 `(${1:`。
fn parse_signature_params(detail: &str) -> Option<Vec<SignatureParam>> {
    let chars: Vec<char> = detail.chars().collect();
    let open = chars.iter().position(|c| *c == '(')?;
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escape = false;
    let mut close = None;
    for (index, ch) in chars.iter().enumerate().skip(open) {
        let ch = *ch;
        if let Some(q) = quote {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(index);
                    break;
                }
            }
            _ => {}
        }
    }
    let close = close?;
    let inner: String = chars[open + 1..close].iter().collect();
    if inner.trim().is_empty() {
        return Some(Vec::new());
    }
    let mut params = Vec::new();
    for piece in split_top_level(&inner, ',')? {
        let text = piece.trim();
        if text.is_empty() {
            // 尾随逗号；中间的空段视为解析失败。
            continue;
        }
        params.push(parse_signature_param(text)?);
    }
    Some(params)
}

fn parse_signature_param(text: &str) -> Option<SignatureParam> {
    if text.starts_with("...") {
        return Some(SignatureParam {
            placeholder: "...".to_string(),
            named: false,
            raw: text.to_string(),
        });
    }
    // 隐式成员实参（.upper / .year）：保留原样作占位，但不是命名实参。
    if text.starts_with('.') {
        return Some(SignatureParam {
            placeholder: text.to_string(),
            named: false,
            raw: text.to_string(),
        });
    }
    let colon = find_top_level(text, ':');
    let end = colon.unwrap_or(text.len());
    let name = text[..end].trim();
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
    {
        return None;
    }
    Some(SignatureParam {
        placeholder: name.to_string(),
        named: true,
        raw: text.to_string(),
    })
}

/// 按顶层分隔符切分（忽略 () [] {} <> 内的分隔符与引号内文本）。
fn split_top_level(text: &str, separator: char) -> Option<Vec<String>> {
    let chars: Vec<char> = text.chars().collect();
    let mut pieces = Vec::new();
    let mut current = String::new();
    let mut round = 0i32;
    let mut square = 0i32;
    let mut curly = 0i32;
    let mut angle = 0i32;
    let mut quote: Option<char> = None;
    let mut escape = false;
    let mut previous = '\0';
    for ch in chars {
        if let Some(q) = quote {
            current.push(ch);
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == q {
                quote = None;
            }
            previous = ch;
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                current.push(ch);
            }
            '(' => {
                round += 1;
                current.push(ch);
            }
            ')' => {
                round -= 1;
                current.push(ch);
            }
            '[' => {
                square += 1;
                current.push(ch);
            }
            ']' => {
                square -= 1;
                current.push(ch);
            }
            '{' => {
                curly += 1;
                current.push(ch);
            }
            '}' => {
                curly -= 1;
                current.push(ch);
            }
            '<' => {
                angle += 1;
                current.push(ch);
            }
            '>' => {
                // -> 与 => 里的 > 不是泛型收尾。
                if previous != '-' && previous != '=' {
                    angle -= 1;
                }
                current.push(ch);
            }
            c if c == separator && round == 0 && square == 0 && curly == 0 && angle == 0 => {
                pieces.push(current.clone());
                current.clear();
            }
            c => current.push(c),
        }
        previous = ch;
    }
    if round != 0 || square != 0 || curly != 0 || angle != 0 || quote.is_some() {
        return None;
    }
    pieces.push(current);
    Some(pieces)
}

/// 顶层查找字符（忽略括号与引号内的）。
fn find_top_level(text: &str, target: char) -> Option<usize> {
    let chars: Vec<char> = text.chars().collect();
    let mut round = 0i32;
    let mut square = 0i32;
    let mut curly = 0i32;
    let mut angle = 0i32;
    let mut quote: Option<char> = None;
    let mut escape = false;
    let mut previous = '\0';
    for (index, ch) in chars.iter().enumerate() {
        let ch = *ch;
        if let Some(q) = quote {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == q {
                quote = None;
            }
            previous = ch;
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' => round += 1,
            ')' => round -= 1,
            '[' => square += 1,
            ']' => square -= 1,
            '{' => curly += 1,
            '}' => curly -= 1,
            '<' => angle += 1,
            '>' => {
                if previous != '-' && previous != '=' {
                    angle -= 1;
                }
            }
            c if c == target && round == 0 && square == 0 && curly == 0 && angle == 0 => {
                return Some(text.char_indices().nth(index).map(|(byte, _)| byte).unwrap_or(0));
            }
            _ => {}
        }
        previous = ch;
    }
    None
}

/// 由参数名列表生成调用 snippet：`print(${1:value})`。
fn call_insert_parts(name: &str, params: &[&str]) -> (String, u8) {
    let list = params
        .iter()
        .enumerate()
        .map(|(index, param)| format!("${{{}:{}}}", index + 1, snippet_escape(param)))
        .collect::<Vec<_>>()
        .join(", ");
    (format!("{name}({list})"), INSERT_TEXT_SNIPPET)
}

/// 由签名原文生成调用 snippet；解析失败退回纯名字（insertTextFormat = 1）。
fn call_insert(name: &str, detail: &str) -> (String, u8) {
    match parse_signature_params(detail) {
        Some(params) => {
            let list = params
                .iter()
                .enumerate()
                .map(|(index, param)| {
                    format!("${{{}:{}}}", index + 1, snippet_escape(&param.placeholder))
                })
                .collect::<Vec<_>>()
                .join(", ");
            (format!("{name}({list})"), INSERT_TEXT_SNIPPET)
        }
        None => (name.to_string(), INSERT_TEXT_PLAIN),
    }
}

/// 门面成员表：只来自 docs/stdlib 的生成表，不再有手工兜底。
fn std_rows(type_name: &str) -> Option<Vec<(&'static str, &'static str, bool)>> {
    Some(crate::stdlib_members::members_of(type_name)?.to_vec())
}

/// 把点分成员（`Constants.Pi`）折叠成命名空间（`Constants`）。
///
/// 返回 (名字, 是否命名空间)。
fn split_namespace(name: &str) -> (&str, bool) {
    match name.split_once('.') {
        Some((head, _)) => (head, true),
        None => (name, false),
    }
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
        let ret = return_type_label(node);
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
                let ret = return_type_label(node);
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
            // `b"…"` 的接收者类型是 `Bytes`（ADR 0044 D2），补全据此给 Bytes 的成员
            TokenKind::BytesStr => Recv::Type("Bytes".to_string()),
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
        // 候选**全部**派生自内建模块表 {@link STD_MODULES}（0032 D5：@std 是编译期模块表，
        // 对应 docs/stdlib/**/*.md），这里不留任何手抄的段名清单。
        let path = segments.join("/");
        // 表里没有的路径（@app/ 之类需要工程内模块索引，目前没有）返回空，不猜。
        let candidates = module_segments(&path);
        let mut raw = Vec::new();
        for (i, name) in candidates.iter().enumerate() {
            if !name.starts_with(prefix) {
                continue;
            }
            raw.push(RawItem {
                label: (*name).to_string(),
                kind: KIND_MODULE,
                detail: format!("@{path}"),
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

    /// 光标前的点分标准库路径：`Math.Constants.` → ("Math", "Constants")。
    ///
    /// 只认「以标准库门面类型开头的成员链」，别的接收者仍走原来的解析。
    fn std_namespace_before(&self, dot: usize) -> Option<(String, String)> {
        let mut index = dot.checked_sub(1)?;
        if !matches!(
            self.tokens[index].kind,
            TokenKind::Ident | TokenKind::Backtick
        ) {
            return None;
        }
        let mut segments = vec![strip_backticks(self.text_of(index)).to_string()];
        while index >= 2
            && self.is_punct(index - 1, ".")
            && matches!(
                self.tokens[index - 2].kind,
                TokenKind::Ident | TokenKind::Backtick
            )
        {
            index -= 2;
            segments.push(strip_backticks(self.text_of(index)).to_string());
        }
        if segments.len() < 2 {
            return None;
        }
        segments.reverse();
        let owner = segments.remove(0);
        if !is_std_type(&owner) {
            return None;
        }
        Some((owner, segments.join(".")))
    }

    fn members(&self, dot: usize) -> Vec<Item> {
        let mut items = if let Some((owner, namespace)) = self.std_namespace_before(dot) {
            self.std_namespace_items(&owner, &namespace)
        } else {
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
        };
        // ADR 0041 §9：`x |> List.` 之后只列可调用的成员（排除属性 / 常量）。
        if self.pipe_qualified_root(dot) {
            items.retain(|item| is_callable_kind(item.kind));
        }
        items
    }

    /// 这个点号前的限定名链的根是不是紧接在 `|>` 之后（管道步骤的限定目标）。
    fn pipe_qualified_root(&self, dot: usize) -> bool {
        let Some(mut index) = dot.checked_sub(1) else {
            return false;
        };
        if !matches!(self.tokens[index].kind, TokenKind::Ident | TokenKind::Backtick) {
            return false;
        }
        while index >= 2
            && self.is_punct(index - 1, ".")
            && matches!(self.tokens[index - 2].kind, TokenKind::Ident | TokenKind::Backtick)
        {
            index -= 2;
        }
        index >= 1 && self.is_punct(index - 1, "|>")
    }

    /// 光标是否正处在 `|>` 右侧调用目标的起始处（直接跟在 `|>` 后）。
    fn after_pipe(&self) -> bool {
        let mut index = self.prev;
        while let Some(i) = index {
            if self.tokens[i].kind == TokenKind::Newline {
                index = i.checked_sub(1);
                continue;
            }
            return self.is_punct(i, "|>");
        }
        false
    }

    /// 可作为管道步骤的局部闭包绑定（`let g = add` / `let g = x => ...`）。
    fn callable_binding_names(&self) -> HashSet<String> {
        fn walk(node: &Node, fns: &HashSet<String>, out: &mut HashSet<String>) {
            if node.kind == NodeKind::Decl {
                if let (Some(name), Some(value)) = (&node.text, node.children.last()) {
                    if value.kind == NodeKind::Lambda
                        || (value.kind == NodeKind::Name
                            && value.text.as_deref().is_some_and(|n| fns.contains(n)))
                    {
                        out.insert(name.clone());
                    }
                }
            }
            for child in &node.children {
                walk(child, fns, out);
            }
        }
        let fns: HashSet<String> = self
            .table
            .symbols
            .iter()
            .filter(|s| s.kind == "fn")
            .map(|s| crate::overload::canonical_fn_name(&s.name))
            .collect();
        let mut out = HashSet::new();
        walk(&self.parsed.root, &fns, &mut out);
        out
    }

    /// 标准库门面成员：来自 docs/stdlib 的函数表（构建期生成，运行时零解析）。
    /// 类型名接收者同时给出静态与实例成员——文档只写了 `r.isMatch` 这种调用形态，
    /// 用户敲 `Regex.` 时两种都应可见（见 docs/ecosystem/completion.md §2 S1）。
    fn std_member_items(&self, type_name: &str) -> Vec<Item> {
        let Some(rows) = std_rows(type_name) else {
            return Vec::new();
        };
        let mut raw = Vec::new();
        let mut namespaces: HashSet<&str> = HashSet::new();
        for (i, (label, detail, is_static)) in rows.iter().enumerate() {
            // 两级成员（`Math.Constants.Pi`）在 `Math.` 上折叠成一个命名空间候选。
            let (label, namespace) = split_namespace(label);
            if namespace {
                if !namespaces.insert(label) {
                    continue;
                }
                let Some(quality) = prefix_quality(label, &self.prefix, false) else {
                    continue;
                };
                raw.push(RawItem {
                    label: label.to_string(),
                    kind: KIND_MODULE,
                    detail: format!("{type_name}.{label}（只读命名空间）"),
                    insert_text: label.to_string(),
                    insert_text_format: INSERT_TEXT_PLAIN,
                    filter_text: None,
                    quality,
                    order: i,
                });
                continue;
            }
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
            // 可调用项一律带括号与参数占位（签名解析失败才退回纯名字）。
            let (insert_text, insert_text_format) = if callable {
                call_insert(label, detail)
            } else {
                (label.to_string(), INSERT_TEXT_PLAIN)
            };
            raw.push(RawItem {
                label: label.to_string(),
                kind,
                detail: (*detail).to_string(),
                insert_text,
                insert_text_format,
                filter_text: None,
                quality,
                order: i,
            });
        }
        finish(raw, L_STD)
    }

    /// 命名空间下的成员：`Math.Constants.` → Pi / E。
    fn std_namespace_items(&self, type_name: &str, namespace: &str) -> Vec<Item> {
        let Some(rows) = std_rows(type_name) else {
            return Vec::new();
        };
        let prefix = format!("{namespace}.");
        let mut raw = Vec::new();
        for (i, (name, detail, _)) in rows.iter().enumerate() {
            let Some(rest) = name.strip_prefix(&prefix) else {
                continue;
            };
            if rest.contains('.') {
                // 只展示直接成员，嵌套命名空间留给下一级
                continue;
            }
            let Some(quality) = prefix_quality(rest, &self.prefix, false) else {
                continue;
            };
            raw.push(RawItem {
                label: rest.to_string(),
                kind: KIND_CONSTANT,
                detail: (*detail).to_string(),
                insert_text: rest.to_string(),
                insert_text_format: INSERT_TEXT_PLAIN,
                filter_text: None,
                quality,
                order: i,
            });
        }
        finish(raw, L_STD)
    }

    /// 标准库调用的实参位置：按签名给出命名实参占位（`Math.abs( → value: ${1}`）。
    fn stdlib_call_args(&self, open: usize, prev: usize) -> Option<Vec<Item>> {
        let callee = open.checked_sub(1)?;
        if !matches!(
            self.tokens[callee].kind,
            TokenKind::Ident | TokenKind::Backtick
        ) {
            return None;
        }
        if callee < 2 || !(self.is_punct(callee - 1, ".") || self.is_punct(callee - 1, "?.")) {
            return None;
        }
        let method = strip_backticks(self.text_of(callee)).to_string();
        let Recv::Type(type_name) = self.receiver(callee - 2) else {
            return None;
        };
        let rows = std_rows(&type_name)?;
        let detail = rows
            .iter()
            .find(|(label, _, _)| *label == method)
            .map(|(_, detail, _)| *detail)?;
        let params = parse_signature_params(detail)?;
        let written = self.written_labels(open, prev);
        let mut raw = Vec::new();
        for (i, param) in params.iter().enumerate() {
            if !param.named || written.contains(&param.placeholder) {
                continue;
            }
            let Some(quality) = prefix_quality(&param.placeholder, &self.prefix, false) else {
                continue;
            };
            raw.push(RawItem {
                label: param.placeholder.clone(),
                kind: KIND_VARIABLE,
                detail: param.raw.clone(),
                insert_text: format!("{}: ${{1}}", param.placeholder),
                insert_text_format: INSERT_TEXT_SNIPPET,
                filter_text: None,
                quality,
                order: i,
            });
        }
        if raw.is_empty() {
            return None;
        }
        Some(finish(raw, L_LOCAL))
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

    // ---- 上下文语法：关键字固定结构 ----

    /// 光标是否在行首（let / var / const 只在这里补）。
    fn at_line_start(&self) -> bool {
        match self.prev {
            None => true,
            Some(prev) => self.tokens[prev].kind == TokenKind::Newline,
        }
    }

    /// 光标是否在语句起始处：行首、「{」「}」「;」「=>」之后，或 else / then 之后。
    fn at_statement_start(&self) -> bool {
        let Some(prev) = self.prev else {
            return true;
        };
        match self.tokens[prev].kind {
            TokenKind::Newline => true,
            TokenKind::Punct => matches!(self.text_of(prev), "{" | "}" | ";" | "=>"),
            TokenKind::Ident => matches!(self.text_of(prev), "else" | "then"),
            _ => false,
        }
    }

    /// 表达式起始处：`=`、「(」「[」「,」、二元运算符，或 return / then / else 等之后。
    ///
    /// 只用于 `quote` / `comptime` 这类同时是表达式的关键字结构；语句专用结构
    /// （if / for / fn …）仍然只在 [`Self::at_statement_start`] 出现。
    fn at_expression_start(&self) -> bool {
        const EXPRESSION_PUNCT: &[&str] = &[
            "=", "(", "[", ",", "=>", "|>", "??", "+", "-", "*", "/", "%", "**", "..", "...", "==",
            "!=", "<", ">", "<=", ">=", "&", "|", "^",
        ];
        const EXPRESSION_WORDS: &[&str] = &[
            "then", "else", "in", "and", "or", "xor", "mod", "is", "not", "return", "when", "by",
            "ref",
        ];
        let Some(prev) = self.prev else {
            return false;
        };
        match self.tokens[prev].kind {
            TokenKind::Punct => EXPRESSION_PUNCT.contains(&self.text_of(prev)),
            TokenKind::Ident => EXPRESSION_WORDS.contains(&self.text_of(prev)),
            _ => false,
        }
    }

    /// 该 token 能否作为一条表达式的结尾（后置 when / by ref 的原料）。
    fn can_end_expression(&self, index: usize) -> bool {
        match self.tokens[index].kind {
            TokenKind::Ident
            | TokenKind::Number
            | TokenKind::Str
            | TokenKind::BytesStr
            | TokenKind::RawStr
            | TokenKind::Backtick => true,
            TokenKind::Punct => matches!(self.text_of(index), ")" | "]" | "?"),
            _ => false,
        }
    }

    /// 右括号是否闭了一次函数调用（swap(a, b) by ref 的左半边）。
    fn call_ends_at(&self, close: usize) -> bool {
        if !self.is_punct(close, ")") {
            return false;
        }
        let mut depth = 0i32;
        let mut index = close;
        while index > 0 {
            index -= 1;
            if self.tokens[index].kind != TokenKind::Punct {
                continue;
            }
            match self.text_of(index) {
                ")" => depth += 1,
                "(" => {
                    if depth == 0 {
                        let Some(callee) = index.checked_sub(1) else {
                            return false;
                        };
                        if !matches!(
                            self.tokens[callee].kind,
                            TokenKind::Ident | TokenKind::Backtick
                        ) {
                            return false;
                        }
                        // 控制流关键字后面跟的括号不是调用。
                        return !matches!(
                            self.text_of(callee),
                            "if"
                                | "for"
                                | "while"
                                | "switch"
                                | "fn"
                                | "function"
                                | "macro"
                                | "class"
                                | "record"
                                | "interface"
                                | "test"
                                | "snapshot"
                                | "comptime"
                                | "view"
                                | "decoration-set"
                        );
                    }
                    depth -= 1;
                }
                "]" | "}" => depth += 1,
                "[" | "{" => {
                    if depth == 0 {
                        return false;
                    }
                    depth -= 1;
                }
                _ => {}
            }
        }
        false
    }

    /// 与 close 配对的方括号 / 圆括号（跨行不打断，栈式匹配）。
    fn matching_open(&self, close: usize, open_ch: &str, close_ch: &str) -> Option<usize> {
        let mut depth = 0i32;
        let mut index = close;
        loop {
            if index == 0 {
                return None;
            }
            index -= 1;
            if self.tokens[index].kind != TokenKind::Punct {
                continue;
            }
            let text = self.text_of(index);
            if text == close_ch {
                depth += 1;
            } else if text == open_ch {
                if depth == 0 {
                    return Some(index);
                }
                depth -= 1;
            }
        }
    }

    /// 语句 / 表达式起始处的关键字结构补全（前缀至少 2 个字符，避免与标识符抢单字符前缀）。
    fn keyword_snippets(&self) -> Vec<Item> {
        if self.prefix.chars().count() < MIN_KEYWORD_PREFIX {
            return Vec::new();
        }
        let statement = self.at_statement_start();
        if !statement && !self.at_expression_start() {
            return Vec::new();
        }
        let mut raw = Vec::new();
        for (order, snippet) in KEYWORD_SNIPPETS
            .iter()
            .chain(STRUCT_SNIPPETS.iter())
            .enumerate()
        {
            // 表达式位置只放行 quote / comptime：其它结构（if / for / fn …）只在语句起始。
            if !statement && !is_expression_keyword(snippet.keyword) {
                continue;
            }
            if is_line_only_keyword(snippet.keyword) && !self.at_line_start() {
                continue;
            }
            let Some(quality) = prefix_quality(snippet.keyword, &self.prefix, false) else {
                continue;
            };
            raw.push(keyword_item(
                snippet.label,
                snippet.detail,
                snippet.insert,
                quality,
                order,
            ));
        }
        finish(raw, L_CTX)
    }

    /// x is ▮：可空判定只有 is null / is not null 两种（0004）。
    fn is_operand_snippets(&self) -> Vec<Item> {
        let Some(prev) = self.prev else {
            return Vec::new();
        };
        let after_is = self.is_word(prev, "is");
        let after_not = self.is_word(prev, "not") && prev > 0 && self.is_word(prev - 1, "is");
        if !after_is && !after_not {
            return Vec::new();
        }
        let mut raw = Vec::new();
        if after_is {
            if let Some(quality) = prefix_quality("not null", &self.prefix, false) {
                raw.push(keyword_item(
                    "not null",
                    "x is not null（可空判定，0004）",
                    "not null",
                    quality,
                    0,
                ));
            }
            if let Some(quality) = prefix_quality("null", &self.prefix, false) {
                raw.push(keyword_item("null", "x is null（0004）", "null", quality, 1));
            }
        } else if let Some(quality) = prefix_quality("null", &self.prefix, false) {
            raw.push(keyword_item("null", "x is not null（0004）", "null", quality, 0));
        }
        finish(raw, L_CTX)
    }

    /// 语句结尾：后置 when cond（0028）与引用传参 by ref / by value（0004）。
    fn statement_suffix(&self) -> Option<Vec<Item>> {
        let prev = self.prev?;
        if self.tokens[prev].kind == TokenKind::Newline || !self.can_end_expression(prev) {
            return None;
        }
        // `else ▮` 是**语句起始**（下面要写分支体），不是上一条语句的结尾。
        // 必须让位给关键字结构补全，否则 `else if …` / `else { … }` 的位置弹出的却是
        // 「when condition」「then ...」——一个都用不上。
        if self.is_word(prev, "else") {
            return None;
        }
        // is / is not 之后是 is 判定（null / not null），交给 is_operand_snippets。
        if self.is_word(prev, "is")
            || (self.is_word(prev, "not") && prev > 0 && self.is_word(prev - 1, "is"))
        {
            return None;
        }
        let start = self.current_line_start(prev);
        // 已经写过 when / then 的语句不再补 when（0028：不能连续 when）。
        // 但 then 本身可以链式重复（`a then b then c`），所以要分开判断。
        let mut sequenced = false;
        for index in start..=prev {
            if self.is_word(index, "when") || self.is_word(index, "then") {
                sequenced = true;
            }
        }
        let decl_line = matches!(self.text_of(start), "let" | "var" | "const");
        let mut raw = Vec::new();
        // 声明右侧也允许表达式层 then（0028「二·补」：声明右侧不禁用），
        // 所以这条候选不受 decl_line 限制。
        if let Some(quality) = prefix_quality("then", &self.prefix, false) {
            raw.push(keyword_item(
                "then ...",
                "A then B：先求 A（丢弃）、值取 B（0028「二·补」）",
                "then ${1:}",
                quality,
                3,
            ));
        }
        if !decl_line && !sequenced {
            if let Some(quality) = prefix_quality("when", &self.prefix, false) {
                raw.push(keyword_item(
                    "when condition",
                    "stmt when cond ≡ if cond then stmt（0028）",
                    "when ${1:condition}",
                    quality,
                    0,
                ));
            }
        }
        if self.call_ends_at(prev) {
            if let Some(quality) = prefix_quality("by ref", &self.prefix, false) {
                raw.push(keyword_item(
                    "by ref",
                    "f(a, b) by ref（就地交换，0004）",
                    "by ref",
                    quality,
                    1,
                ));
            }
            if let Some(quality) = prefix_quality("by value", &self.prefix, false) {
                raw.push(keyword_item(
                    "by value",
                    "f(a, b) by value（返回交换后的值对，0004）",
                    "by value",
                    quality,
                    2,
                ));
            }
        }
        Some(finish(raw, L_CTX))
    }

    /// for ... in <iterable> ▮：分区语法 with <n> parts（0004 / 0028）。
    fn for_parts_context(&self) -> Option<Vec<Item>> {
        if self.prefix.is_empty() {
            return None;
        }
        let prev = self.prev?;
        if self.tokens[prev].kind == TokenKind::Newline || !self.can_end_expression(prev) {
            return None;
        }
        let start = self.current_line_start(prev);
        let mut for_index = None;
        let mut in_index = None;
        let mut with_index = None;
        for index in start..=prev {
            if self.is_punct(index, "{") || self.is_punct(index, "}") || self.is_punct(index, ";") {
                return None;
            }
            if self.is_word(index, "with") {
                // 已写过 with：不再补 with N parts，改看是不是 `parts` 之后要补 timeout:
                // （0031 D6）。两个 with 说明这不是分区头，直接放弃。
                if with_index.is_some() {
                    return None;
                }
                with_index = Some(index);
            }
            if self.is_word(index, "for") {
                for_index = Some(index);
            }
            if self.is_word(index, "in") && for_index.is_some() {
                in_index = Some(index);
            }
        }
        let (for_index, in_index) = (for_index?, in_index?);
        if let Some(with_index) = with_index {
            // 0031 D6：`for … with N parts ▮` 之后补 `timeout: <Duration>`。
            //
            // 判据是「本行里 `parts` 已经写完、且还没写过 `timeout`」——
            // 不能只看 `prev == parts`：用户在 `parts` 之后接着敲 `to` 时 prev 是 `to`，
            // 而那时正是最该提示的一刻（前缀过滤交给 `prefix_quality`）。
            if !self.is_word(prev, "parts") && !self.is_word(prev, "timeout") {
                let has_parts = (with_index + 1..=prev).any(|i| self.is_word(i, "parts"));
                if !has_parts {
                    return None;
                }
            }
            // 已经写过 `timeout` 就不再重复提示。
            if (with_index..=prev).any(|i| self.is_word(i, "timeout")) {
                return None;
            }
            // `with` 必须在 `in` 之后（分区头），否则是别的 with 三义里的用法。
            if with_index <= in_index {
                return None;
            }
            let quality = prefix_quality("timeout", &self.prefix, false)?;
            return Some(finish(
                vec![keyword_item(
                    "timeout: Duration",
                    "分区循环的总时间预算（0031 D6）：超时即取消并报运行时致命错误；当前只有解释器实现，C / LLVM 后端会明确拒绝",
                    "timeout: ${1:Duration.seconds(5)}",
                    quality,
                    1,
                )],
                L_CTX,
            ));
        }
        if in_index <= for_index || prev <= in_index {
            return None;
        }
        let quality = prefix_quality("with", &self.prefix, false)?;
        Some(finish(
            vec![keyword_item(
                "with count parts",
                "for i, x in <iterable> with <n> parts（0004：连续切分、余数归前段）",
                "with ${1:count} parts",
                quality,
                0,
            )],
            L_CTX,
        ))
    }

    /// `[ ... n ]` 之后（以及每写完一个段修饰符之后）提示**全部三个**段修饰符
    /// （0028 / 0038）。
    ///
    /// 为什么不排除刚写完的那个：顺序执行模型下修饰符**可以重复**、可以任意排序
    /// （后写覆盖先写），`started with [1] started with [2]` 是合法写法。
    /// 「只提示剩下的」是归一化模型（每种只能写一次）的产物，那个模型已被 0038 的
    /// 修订取代——补全若继续隐藏已写过的修饰符，会把合法写法误导成写不出来。
    ///
    /// 只有「光标正好停在某个修饰符段的末尾、且整条尾巴都能解析成已知修饰符」才提示；
    /// 普通列表 / 换行后的下一行 / 修饰符中间（例如 `filled with ` 还没写值）都返回
    /// `None`，避免在错误位置倒出一堆候选。
    fn list_fill_context(&self) -> Option<Vec<Item>> {
        let prev = self.prev?;
        // 整条修饰符尾巴必须在同一行（与 parser 的「不跨行」口径一致）。
        if self.is_newline(prev) {
            return None;
        }
        let line_start = (0..=prev)
            .rev()
            .find(|&i| self.is_newline(i))
            .map(|i| i + 1)
            .unwrap_or(0);
        // 同一行里最后一个 `[ ...` 才是定长列表的开头（started/ended 的列表不是）。
        let open = (line_start..=prev)
            .rev()
            .find(|&i| self.is_punct(i, "[") && self.is_punct(i + 1, "..."))?;
        let close = self.match_close(open, prev)?;
        let mut index = close + 1;
        while index <= prev {
            let tag = if self.is_word(index, "filled") {
                "filled"
            } else if self.is_word(index, "started") {
                "started"
            } else if self.is_word(index, "ended") {
                "ended"
            } else {
                return None;
            };
            if !self.is_word(index + 1, "with") {
                return None;
            }
            index += 2;
            if tag == "filled" {
                // filled 的值是任意表达式：吃到下一个修饰词或尾巴末尾。
                if index > prev {
                    return None; // 值还没写
                }
                while index <= prev
                    && !self.is_word(index, "filled")
                    && !self.is_word(index, "started")
                    && !self.is_word(index, "ended")
                {
                    index += 1;
                }
            } else {
                // started / ended 的列表字面量（0038 第一期只接受 `[...]`）。
                if !self.is_punct(index, "[") {
                    return None;
                }
                let end = self.match_close(index, prev)?;
                index = end + 1;
            }
        }
        if index != prev + 1 {
            return None;
        }
        let candidates: [(&str, &str, &str, &str); 3] = [
            (
                "filled",
                "filled with expression",
                "[ ... n ] filled with <expression>（0028：全填；后写覆盖先写）",
                "filled with ${1:expression}",
            ),
            (
                "started",
                "started with list",
                "[ ... n ] started with [..]（0038：从索引 0 放起；可重复）",
                "started with [${1:expression}]",
            ),
            (
                "ended",
                "ended with list",
                "[ ... n ] ended with [..]（0038：从末位向前放；可重复）",
                "ended with [${1:expression}]",
            ),
        ];
        let mut raw = Vec::new();
        for (order, (tag, label, detail, insert)) in candidates.iter().enumerate() {
            let phrase = format!("{tag} with");
            let Some(quality) = prefix_quality(&phrase, &self.prefix, false) else {
                continue;
            };
            raw.push(keyword_item(label, detail, insert, quality, order));
        }
        if raw.is_empty() {
            return None;
        }
        Some(finish(raw, L_CTX))
    }

    /// 从 `open` 处的左括号找到与它配对的右括号（只在 `limit` 之内找）。
    fn match_close(&self, open: usize, limit: usize) -> Option<usize> {
        let mut depth = 0i32;
        for index in open..=limit {
            if self.is_punct(index, "[") {
                depth += 1;
            } else if self.is_punct(index, "]") {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
        }
        None
    }

    fn is_newline(&self, index: usize) -> bool {
        self.tokens
            .get(index)
            .is_some_and(|token| token.kind == TokenKind::Newline)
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
        // 标准库成员/静态函数的实参位置（Math.abs( / xs.map(）。
        self.stdlib_call_args(open, prev)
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

        let pipe = self.after_pipe();
        let callable_bindings = if pipe { self.callable_binding_names() } else { HashSet::new() };
        for symbol in &self.table.symbols {
            let name = strip_backticks(&symbol.name).to_string();
            if name.is_empty() {
                continue;
            }
            if pipe {
                let callable_symbol = matches!(symbol.kind, "fn" | "import" | "class" | "record" | "interface" | "type")
                    || (symbol.kind == "binding" && callable_bindings.contains(&name));
                if !callable_symbol {
                    continue;
                }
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
            if empty_prefix && !pipe && !matches!(layer, Layer::Local | Layer::Param) {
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
                if pipe && !matches!(*kind, KIND_CLASS | KIND_INTERFACE) {
                    continue;
                }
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
            for (i, (name, signature, params)) in BUILTIN_FNS.iter().enumerate() {
                let Some(quality) = prefix_quality(name, &self.prefix, true) else {
                    continue;
                };
                // 内建也是可调用项：一律带括号与参数占位（print → print(${1:value})）。
                let (insert_text, insert_text_format) = call_insert_parts(name, params);
                candidates.push((
                    Layer::Std,
                    RawItem {
                        label: (*name).to_string(),
                        kind: KIND_FUNCTION,
                        detail: (*signature).to_string(),
                        insert_text,
                        insert_text_format,
                        filter_text: Some((*name).to_string()),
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

/// 可调用的补全种类：管道右侧只接受这些（属性 / 常量 / 命名空间不算）。
fn is_callable_kind(kind: u8) -> bool {
    matches!(kind, KIND_FUNCTION | KIND_METHOD)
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

/// {@link module_segments} 的缓存：模块表是编译期常量，段集合不会变。
/// 表里的 &'static str 都指向 {@link STD_MODULES} 的切片，没有新增名字。
static MODULE_SEGMENT_CACHE: std::sync::OnceLock<
    std::collections::HashMap<&'static str, Vec<&'static str>>,
> = std::sync::OnceLock::new();

/// 内建模块表里 @<path>/ 之下的**下一段名字**（去重、字典序）。
///
/// 这是 S5 import 路径补全的唯一来源（0032 D5）：path 为空时给层名（core / std），
/// path = "std" 时给 fs / net / process / test ……，全部由
/// crate::stdlib_members::STD_MODULES 的机械投影派生——**不手抄任何段名**。
///
/// 前缀没命中任何模块（或已经是完整模块名、下面再没有段）时返回空。
fn module_segments(path: &str) -> Vec<&'static str> {
    let table = MODULE_SEGMENT_CACHE.get_or_init(|| {
        let mut table: std::collections::HashMap<&'static str, Vec<&'static str>> =
            std::collections::HashMap::new();
        for module in crate::stdlib_members::STD_MODULES {
            let Some(rest) = module.strip_prefix('@') else {
                continue;
            };
            // 逐段登记：键是「当前段之前的前缀」（不含分隔斜杠），值是其下一段。
            let mut start = 0;
            let mut key_len = 0;
            for segment in rest.split('/') {
                table.entry(&rest[..key_len]).or_default().push(segment);
                key_len = start + segment.len();
                start = key_len + 1;
            }
        }
        for children in table.values_mut() {
            children.sort_unstable();
            children.dedup();
        }
        table
    });
    table.get(path).cloned().unwrap_or_default()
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
        // `find` / `findAll` 是实际实现名（见 `docs/decisions/0010` 与 `regexrt.rs`）。
        for expected in ["compile", "escape", "isMatch", "find", "findAll", "replace", "split"] {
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
        let items = after(src, "Integer.");
        let names = labels(&items);
        for expected in ["parse", "tryParse", "Constants", "to", "abs", "clamp", "gcd"] {
            assert!(names.contains(&expected.to_string()), "Integer. 缺 {expected}: {names:?}");
        }
        // 两级常量折叠成一个命名空间，不再作为一级候选出现。
        assert!(!names.iter().any(|name| name.contains('.')), "{names:?}");
        let namespace = find(&items, "Constants");
        assert_eq!(namespace.kind, KIND_MODULE);
        assert_eq!(namespace.insert_text_format, INSERT_TEXT_PLAIN);
        // `int` 是文档里的别名，查同一张表。
        let alias = labels(&after("fn f() {\n    int.\n}\n", "int."));
        assert!(alias.contains(&"tryParse".to_string()), "{alias:?}");
        assert!(alias.contains(&"Constants".to_string()), "{alias:?}");
    }

    /// 批次 1 新增/对齐的四个门面：补全来自 docs/stdlib 的生成表，必须都能列出。
    #[test]
    fn s1_time_log_map_duration_members_are_completed() {
        let datetime = labels(&after("fn f() {\n    DateTime.\n}\n", "DateTime."));
        for expected in ["now", "parse", "fromUnix"] {
            assert!(
                datetime.contains(&expected.to_string()),
                "DateTime. 缺 {expected}: {datetime:?}"
            );
        }
        // Time 门面保留同义别名，别名字段带说明
        let time = after("fn f() {\n    Time.\n}\n", "Time.");
        let time_labels = labels(&time);
        for expected in ["now", "parse", "fromUnix", "fromMillis", "duration"] {
            assert!(
                time_labels.contains(&expected.to_string()),
                "Time. 缺 {expected}: {time_labels:?}"
            );
        }
        let now = time.iter().find(|item| item.label == "now").unwrap();
        assert!(now.detail.contains("DateTime") || now.detail.contains("别名"), "{}", now.detail);
        let duration = labels(&after("fn f() {\n    Duration.\n}\n", "Duration."));
        assert!(
            duration.contains(&"seconds".to_string()),
            "Duration. 缺 seconds: {duration:?}"
        );
        let map = labels(&after("fn f() {\n    Map.\n}\n", "Map."));
        assert!(map.contains(&"from".to_string()), "Map. 缺 from: {map:?}");
        let log = labels(&after("fn f() {\n    Log.\n}\n", "Log."));
        assert!(
            log.contains(&"enabled".to_string()),
            "Log. 缺 enabled: {log:?}"
        );
        // 新增的三条入口同样来自生成表（docs/stdlib/core/log.md 的函数表）
        for expected in ["bind", "attach", "setLevel"] {
            assert!(
                log.contains(&expected.to_string()),
                "Log. 缺 {expected}: {log:?}"
            );
        }
        // Logger 的成员（含 fields）
        let logger = labels(&after("fn f(l: Logger) {\n    l.\n}\n", "l."));
        for expected in ["log", "fields"] {
            assert!(
                logger.contains(&expected.to_string()),
                "Logger. 缺 {expected}: {logger:?}"
            );
        }
        // 实例方法同样来自生成表
        let entries = labels(&after(
            "fn f(m: Map<Text, Integer>) {\n    m.\n}\n",
            "m.",
        ));
        assert!(
            entries.contains(&"entries".to_string()),
            "m. 缺 entries: {entries:?}"
        );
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

    /// 期望值**从模块表推导**：`@<path>/` 之下的下一段，去重 + 字典序。
    fn table_segments(path: &str) -> Vec<String> {
        module_segments(path).into_iter().map(str::to_string).collect()
    }

    #[test]
    fn s5_top_level_segments_come_from_the_module_table() {
        // 层名即模块路径第一段（0032 D4）：`@core/…` 与 `@std/…`。
        let items = after("import @\n", "import @");
        let expected = table_segments("");
        assert!(!expected.is_empty(), "模块表推不出任何层名");
        assert!(expected.contains(&"core".to_string()), "{expected:?}");
        assert!(expected.contains(&"std".to_string()), "{expected:?}");
        assert_eq!(labels(&items), expected);
        assert!(items.iter().all(|item| item.kind == KIND_MODULE));
        assert!(items.iter().all(|item| item.sort_key.starts_with("20")));
    }

    #[test]
    fn s5_std_children_come_from_the_module_table() {
        // `@std/` 之后是 docs/stdlib 里 std 层真实的模块名，不是手抄清单。
        let items = after("import @std/\n", "import @std/");
        let expected = table_segments("std");
        assert!(!expected.is_empty(), "模块表推不出 @std/ 的子段");
        assert!(expected.contains(&"fs".to_string()), "{expected:?}");
        assert!(expected.contains(&"net".to_string()), "{expected:?}");
        assert_eq!(labels(&items), expected);
    }

    #[test]
    fn s5_core_children_come_from_the_module_table() {
        let items = after("import @core/\n", "import @core/");
        let expected = table_segments("core");
        assert!(!expected.is_empty(), "模块表推不出 @core/ 的子段");
        assert_eq!(labels(&items), expected);
    }

    #[test]
    fn s5_prefix_filters_segments_from_the_table() {
        let items = after("import @co\n", "import @co");
        assert_eq!(labels(&items), vec!["core"]);
        let std_items = after("import @std/ne\n", "import @std/ne");
        assert_eq!(labels(&std_items), vec!["net"]);
    }

    /// `@std/<layer>/` 是旧写法：层名即第一段，`@style` 不成立 → 不猜，返回空。
    #[test]
    fn s5_std_then_layer_is_not_a_module_path() {
        let items = after("import @std/core/\n", "import @std/core/");
        assert!(items.is_empty(), "{:?}", labels(&items));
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

    // ---- 元组类型标注 ----

    /// 元组形参在补全签名里显示 (Integer, Text)：既不能空着，也不能是 symbols 的
    /// 泛型渲染 <Integer, Text>（用户写不出来）。
    #[test]
    fn tuple_annotated_signature_is_readable() {
        let src = "fn pair(p: (Integer, Text)) -> Integer => 0\npai\n";
        // marker 带上换行："pai" 在 "pair" 里也有，按裸子串会补在函数名中间。
        let items = after(src, "0\npai");
        let item = items
            .iter()
            .find(|item| item.label.starts_with("pair"))
            .unwrap_or_else(|| panic!("应补到 pair：{:?}", labels(&items)));
        assert_eq!(item.label, "pair(p: (Integer, Text))");
        assert!(item.detail.contains("(Integer, Text)"), "{}", item.detail);
    }

    /// 类型位置在元组标注内部也是类型位置：照常补出模块里的类型名。
    #[test]
    fn tuple_type_position_still_completes_types() {
        let src = "record Pair {\n    a: Integer\n}\nlet t: (Pa\n";
        let items = after(src, "(Pa");
        assert!(has(&items, "Pair"), "{:?}", labels(&items));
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
        // 数量随 docs/stdlib 的 std 层模块走，别在这里写死。
        assert_eq!(items.len(), module_segments("std").len(), "{:?}", labels(&items));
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

    // ---- 上下文语法：关键字固定结构（每条一个断言） ----

    /// 补全用的关键字必须都在 describe --json 里，避免编辑器侧对不上。
    ///
    /// 例外是**边界声明修饰符**（ADR 0043 D1）：`extern` / `export` 不是保留字
    /// （`let extern = 1` 合法），所以它们不该进 describe 的 keywords——那条清单同时
    /// 是语义高亮的 keyword 单一事实源，收进去会让同名变量被涂成关键字。这里反向锁住。
    #[test]
    fn ctx_keywords_stay_in_sync_with_describe_json() {
        let described = crate::parser::describe_json();
        const NOT_KEYWORDS: &[&str] = &["extern", "export"];
        for snippet in KEYWORD_SNIPPETS.iter().filter(|s| !NOT_KEYWORDS.contains(&s.keyword)) {
            let needle = format!("\"{}\"", snippet.keyword);
            assert!(described.contains(&needle), "describe 缺 {}", snippet.keyword);
        }
        for keyword in NOT_KEYWORDS {
            assert!(
                !described.contains(&format!("\"{keyword}\"")),
                "{keyword} 是边界声明修饰符、不是保留字（ADR 0043 D1），不应进 describe 的 keywords"
            );
        }
        for keyword in ["filled", "started", "ended", "when", "by", "ref"] {
            let needle = format!("\"{}\"", keyword);
            assert!(described.contains(&needle), "describe 缺 {keyword}");
        }
    }

    /// [ ... n ] ▮：三个段修饰符一起提示（0038）。
    #[test]
    fn ctx_three_segment_modifiers_after_fixed_length_list() {
        let src = "fn f(n: Integer) {\n    let arr = [ ... n ] \n}\n";
        let items = after(src, "[ ... n ] ");
        assert!(has(&items, "filled with expression"), "{:?}", labels(&items));
        assert!(has(&items, "started with list"), "{:?}", labels(&items));
        assert!(has(&items, "ended with list"), "{:?}", labels(&items));
        let started = find(&items, "started with list");
        assert_eq!(started.insert_text, "started with [${1:expression}]");
    }

    /// 写完 filled 之后**仍然提示全部三个**：修饰符可以重复（后者覆盖前者）。
    #[test]
    fn ctx_still_offers_all_modifiers_after_filled() {
        let src = "fn f(n: Integer) {\n    let arr = [ ... n ] filled with 0 \n}\n";
        let items = after(src, "filled with 0 ");
        assert!(has(&items, "filled with expression"), "{:?}", labels(&items));
        assert!(has(&items, "started with list"), "{:?}", labels(&items));
        assert!(has(&items, "ended with list"), "{:?}", labels(&items));
    }

    /// 写完 started 之后**仍然提示 started**（0038 修订：重复修饰符合法）。
    #[test]
    fn ctx_still_offers_started_after_started() {
        let src = "fn f(n: Integer) {\n    let arr = [ ... n ] started with [1] \n}\n";
        let items = after(src, "started with [1] ");
        assert!(has(&items, "started with list"), "{:?}", labels(&items));
        assert!(has(&items, "filled with expression"), "{:?}", labels(&items));
        assert!(has(&items, "ended with list"), "{:?}", labels(&items));
    }

    /// 写完 ended 之后同样全部三个在（任意顺序 + 重复都合法）。
    #[test]
    fn ctx_still_offers_all_modifiers_after_ended() {
        let src = "fn f(n: Integer) {\n    let arr = [ ... n ] ended with [1] \n}\n";
        let items = after(src, "ended with [1] ");
        assert!(has(&items, "ended with list"), "{:?}", labels(&items));
        assert!(has(&items, "started with list"), "{:?}", labels(&items));
        assert!(has(&items, "filled with expression"), "{:?}", labels(&items));
    }

    fn find(items: &[Item], label: &str) -> Item {
        items
            .iter()
            .find(|item| item.label == label)
            .cloned()
            .unwrap_or_else(|| panic!("缺少 {label}：{:?}", labels(items)))
    }

    /// [ ... n ] fi → filled with ${1:expression}（用户实测的第一个缺口）。
    #[test]
    fn ctx_filled_with_after_fixed_length_list() {
        let src = "fn f(n: Integer) {\n    let arr = [ ... n ] fi\n}\n";
        let items = after(src, "] fi");
        assert_eq!(items.len(), 1, "{:?}", labels(&items));
        let item = find(&items, "filled with expression");
        assert_eq!(item.insert_text, "filled with ${1:expression}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
        assert!(item.sort_key.starts_with("05"), "{}", item.sort_key);
    }

    /// 单字符前缀 f 也要能补出 filled with。
    #[test]
    fn ctx_filled_with_triggers_on_single_letter_prefix() {
        let src = "fn f(n: Integer) {\n    let arr = [ ... n ] f\n}\n";
        let items = after(src, "] f");
        assert!(has(&items, "filled with expression"), "{:?}", labels(&items));
    }

    /// 光标停在 `filled with ` 之后（值还没写）不提示任何修饰符——不是合法落点。
    #[test]
    fn ctx_filled_with_is_not_offered_before_its_value() {
        let src = "fn f(n: Integer) {\n    let arr = [ ... n ] filled with 0\n}\n";
        let items = after(src, "filled with ");
        assert!(!has(&items, "filled with expression"), "{:?}", labels(&items));
    }

    /// 普通列表 [1, 2] 后面没有 filled with。
    #[test]
    fn ctx_filled_with_is_not_offered_after_plain_list() {
        let src = "fn f() {\n    let a = [1, 2] fi\n}\n";
        let items = after(src, "] fi");
        assert!(!has(&items, "filled with expression"), "{:?}", labels(&items));
    }

    /// 字符串里不产生 filled with。
    #[test]
    fn ctx_filled_with_is_not_offered_inside_string() {
        let src = "let s = \"[ ... n ] fi\"\n";
        let at = src.find("fi").unwrap() + 2;
        assert!(complete_at(src, at).is_empty());
    }

    /// 注释里不产生 filled with。
    #[test]
    fn ctx_filled_with_is_not_offered_inside_comment() {
        let src = "// [ ... n ] fi\n";
        let items = after(src, "] fi");
        assert!(items.is_empty(), "{:?}", labels(&items));
    }

    /// stmt when cond → when ${1:condition}。
    #[test]
    fn ctx_when_after_expression_statement() {
        let src = "fn f() {\n    print(1) wh\n}\n";
        let item = find(&after(src, "print(1) wh"), "when condition");
        assert_eq!(item.insert_text, "when ${1:condition}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// 表达式层 / 语句层 then（0028「二·补」）：语句结尾与声明右侧都补。
    #[test]
    fn ctx_then_after_expression_and_on_declaration_right_side() {
        let src = "fn f() {
    print(1) th
}
";
        let item = find(&after(src, "print(1) th"), "then ...");
        assert!(item.insert_text.starts_with("then "), "{}", item.insert_text);

        // 声明右侧允许表达式层 then，所以这里也要补
        let src = "fn f() {
    var n = 1 th
}
";
        assert!(has(&after(src, "var n = 1 th"), "then ..."), "{:?}", labels(&after(src, "var n = 1 th")));
    }

    /// 声明上不能写 when（0028），因此不补。
    #[test]
    fn ctx_when_is_not_offered_on_declarations() {
        let src = "fn f() {\n    let x = 1 wh\n}\n";
        let items = after(src, "let x = 1 wh");
        assert!(!has(&items, "when condition"), "{:?}", labels(&items));
    }

    /// 连续 when 被拒绝，写完 when 后不再补。
    #[test]
    fn ctx_when_is_not_repeated() {
        let src = "fn f() {\n    print(1) when true wh\n}\n";
        let items = after(src, "when true wh");
        assert!(!has(&items, "when condition"), "{:?}", labels(&items));
    }

    /// swap(a, b) by ref → by ref。
    #[test]
    fn ctx_by_ref_after_call() {
        let src = "fn f(a: Integer, b: Integer) {\n    swap(a, b) by\n}\n";
        let items = after(src, "swap(a, b) by");
        let item = find(&items, "by ref");
        assert_eq!(item.insert_text, "by ref");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
        assert!(has(&items, "by value"), "{:?}", labels(&items));
    }

    /// `with 3 parts ▮` 之后补 `timeout: <Duration>`（0031 D6）。
    #[test]
    fn ctx_timeout_after_parts_in_partition_header() {
        let src = "fn f(arr: List<Integer>) {\n    for i, x in arr with 3 parts ti\n}\n";
        let items = after(src, "with 3 parts ti");
        let item = find(&items, "timeout: Duration");
        assert_eq!(item.insert_text, "timeout: ${1:Duration.seconds(5)}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
        // 已经写过 timeout 就不再重复提示。
        let done = "fn f(arr: List<Integer>) {\n    for i, x in arr with 3 parts timeout: Duration.seconds(1) \n}\n";
        let items = after(done, "timeout: Duration.seconds(1) ");
        assert!(!has(&items, "timeout: Duration"), "{:?}", labels(&items));
    }

    /// 非分区头（`for x in arr ▮`）不补 timeout：`timeout:` 只属于分区循环头。
    #[test]
    fn ctx_timeout_is_not_offered_without_parts() {
        let src = "fn f(arr: List<Integer>) {\n    for x in arr to\n}\n";
        let items = after(src, "for x in arr to");
        assert!(!has(&items, "timeout: Duration"), "{:?}", labels(&items));
    }

    /// for i, x in arr with 3 parts → with ${1:count} parts。
    #[test]
    fn ctx_with_parts_in_for_header() {
        let src = "fn f(arr: List<Integer>) {\n    for i, x in arr wi\n}\n";
        let item = find(&after(src, "in arr wi"), "with count parts");
        assert_eq!(item.insert_text, "with ${1:count} parts");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// 非 for 头不补 with N parts（with 的三义靠节点区分）。
    #[test]
    fn ctx_with_parts_is_not_offered_outside_a_for_header() {
        let src = "fn f() {\n    let x = 1 wi\n}\n";
        let items = after(src, "let x = 1 wi");
        assert!(!has(&items, "with count parts"), "{:?}", labels(&items));
    }

    /// } on → on fail (e) => { … }。
    #[test]
    fn ctx_on_fail_at_statement_start() {
        let src = "transaction {\n    step(1)\n}\non\n";
        let item = find(&after(src, "}\non"), "on fail");
        assert_eq!(item.insert_text, "on fail (${1:error}) => {\n\t${2}\n}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// expect error { … }。
    #[test]
    fn ctx_expect_error() {
        let src = "fn f() {\n    exp\n}\n";
        let item = find(&after(src, "\n    exp"), "expect error");
        assert_eq!(item.insert_text, "expect error { ${1:expression} }");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// decoration-set @path { … }。
    #[test]
    fn ctx_decoration_set() {
        let item = find(&after("dec\n", "dec"), "decoration-set");
        assert_eq!(item.insert_text, "decoration-set @${1:path} {\n\t${2}\n}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// comptime { … }。
    #[test]
    fn ctx_comptime_block() {
        let item = find(&after("com\n", "com"), "comptime");
        assert_eq!(item.insert_text, "comptime {\n\t${1}\n}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// quote { … }。
    #[test]
    fn ctx_quote_block() {
        let item = find(&after("quo\n", "quo"), "quote");
        assert_eq!(item.insert_text, "quote {\n\t${1}\n}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// return / break / continue：之前不在 KEYWORD_SNIPPETS 里，`ret` / `bre` 没有候选。
    #[test]
    fn ctx_return_break_continue() {
        let item = find(&after("fn f() {\n    ret\n}\n", "ret"), "return");
        assert_eq!(item.insert_text, "return ${1:expression}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
        let item = find(&after("fn f() {\n    bre\n}\n", "bre"), "break");
        assert_eq!(item.insert_text, "break when ${1:condition}");
        let item = find(&after("fn f() {\n    con\n}\n", "con"), "continue");
        assert_eq!(item.insert_text, "continue");
    }

    /// quote / comptime 也是表达式：`let q = quo` 必须给候选，且不倾倒语句结构。
    #[test]
    fn ctx_quote_and_comptime_at_expression_position() {
        let items = after("fn f() {\n    let q = quo\n}\n", "let q = quo");
        assert!(has(&items, "quote"), "{:?}", labels(&items));
        assert!(
            !has(&items, "if then else"),
            "表达式位置不应倾倒语句结构：{:?}",
            labels(&items)
        );
        let items = after("fn f() {\n    let c = com\n}\n", "let c = com");
        assert!(has(&items, "comptime"), "{:?}", labels(&items));
    }

    /// macro name(params) { … }。
    #[test]
    fn ctx_macro_declaration() {
        let item = find(&after("mac\n", "mac"), "macro");
        assert_eq!(item.insert_text, "macro ${1:name}(${2:params}) {\n\t${3}\n}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// extend Type { … }。
    #[test]
    fn ctx_extend_block() {
        let item = find(&after("ext\n", "ext"), "extend");
        assert_eq!(item.insert_text, "extend ${1:Type} {\n\t${2}\n}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// if <c> then <a> else <b>。
    #[test]
    fn ctx_if_then_else() {
        let src = "fn f() {\n    if\n}\n";
        let item = find(&after(src, "\n    if"), "if then else");
        assert_eq!(item.insert_text, "if ${1:condition} then ${2:a} else ${3:b}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// `else if`：`else` 之后仍是**语句起始**，语句结构（含 `if`）必须有候选。
    ///
    /// 解析层把 `else if` 的 `if` 当语句（第三子是 If 节点），补全侧的判据
    /// （`at_statement_start` 认 `else` / `then`）本来就不区分这两种写法——
    /// 这条用例把它钉住，避免以后有人把 `else` 当表达式前缀。
    #[test]
    fn ctx_after_else_offers_statement_snippets() {
        // `} else if▮`：`else` 之后是语句起始，两条 if 结构都要在。
        let items = after("fn f() {\n    if a { 1 } else if\n}\n", "} else if");
        assert!(has(&items, "if then else"), "{:?}", labels(&items));
        assert!(has(&items, "if { } else if …"), "{:?}", labels(&items));
        // 语句后缀（when / then）不许在这个位置抢单。
        assert!(!has(&items, "when condition"), "{:?}", labels(&items));
        assert!(!has(&items, "then ..."), "{:?}", labels(&items));
    }

    /// for <x> in <iter> { … }。
    #[test]
    fn ctx_for_in_loop() {
        let item = find(&after("fo\n", "fo"), "for in");
        assert_eq!(item.insert_text, "for ${1:item} in ${2:iterable} {\n\t${3}\n}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// switch <x> { <pattern> => <body> }。
    #[test]
    fn ctx_switch_expression() {
        let item = find(&after("swi\n", "swi"), "switch");
        assert_eq!(
            item.insert_text,
            "switch ${1:value} {\n\t${2:pattern} => ${3:body}\n}"
        );
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// transaction { … } on fail …。
    #[test]
    fn ctx_transaction_block() {
        let item = find(&after("tra\n", "tra"), "transaction on fail");
        assert_eq!(
            item.insert_text,
            "transaction {\n\t${1}\n} on fail (${2:error}) => {\n\t${3}\n}"
        );
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// with <expr> { … } 语句（不是修饰器）。
    #[test]
    fn ctx_with_statement() {
        let src = "fn f() {\n    wi\n}\n";
        let item = find(&after(src, "\n    wi"), "with");
        assert_eq!(item.insert_text, "with ${1:expression} {\n\t${2}\n}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// import { names } from @<layer>/<module>：占位是表里真实存在的模块。
    #[test]
    fn ctx_import_from_std() {
        let item = find(&after("impo\n", "impo"), "import from");
        assert_eq!(item.insert_text, "import { ${1:names} } from @${2:core/text}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
        // 占位模块必须在生成表里：抄一个不存在的路径就是在教用户写错的 import。
        let placeholder = "core/text";
        assert!(item.insert_text.contains(placeholder), "{}", item.insert_text);
        assert!(
            crate::stdlib_members::module_name(&format!("@{placeholder}")).is_some(),
            "{placeholder} 不在内建模块表里"
        );
    }

    /// test "name" { … }。
    #[test]
    fn ctx_test_block() {
        let item = find(&after("tes\n", "tes"), "test");
        assert_eq!(item.insert_text, "test \"${1:name}\" {\n\t${2}\n}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// snapshot "name" { … }。
    #[test]
    fn ctx_snapshot_block() {
        let item = find(&after("sna\n", "sna"), "snapshot");
        assert_eq!(item.insert_text, "snapshot \"${1:name}\" {\n\t${2}\n}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// x is n → not null / null。
    #[test]
    fn ctx_is_not_null_after_is() {
        let src = "fn f(port: Integer) {\n    let ok = port is n\n}\n";
        let items = after(src, "port is n");
        let item = find(&items, "not null");
        assert_eq!(item.insert_text, "not null");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
        assert!(has(&items, "null"), "{:?}", labels(&items));
    }

    /// x is nu → 只补 null。
    #[test]
    fn ctx_is_null_after_is() {
        let src = "fn f(port: Integer) {\n    let ok = port is nu\n}\n";
        let items = after(src, "port is nu");
        assert!(has(&items, "null"), "{:?}", labels(&items));
        assert!(!has(&items, "not null"), "{:?}", labels(&items));
    }

    /// x is not n → 补 null。
    #[test]
    fn ctx_is_null_after_is_not() {
        let src = "fn f(port: Integer) {\n    let ok = port is not n\n}\n";
        let items = after(src, "port is not n");
        assert!(has(&items, "null"), "{:?}", labels(&items));
        assert!(!has(&items, "not null"), "{:?}", labels(&items));
    }

    // ---- 可调用项：括号 + 参数占位 ----

    /// 内建 print 必须是可调用 snippet。
    #[test]
    fn builtin_print_is_completed_as_a_call_snippet() {
        let item = find(&after("\npri", "pri"), "print");
        assert_eq!(item.insert_text, "print(${1:value})");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// 内建 write 同样带括号与参数占位。
    #[test]
    fn builtin_write_is_completed_as_a_call_snippet() {
        let item = find(&after("\nwri", "wri"), "write");
        assert_eq!(item.insert_text, "write(${1:value})");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// 标准库静态成员：Json.serialize 逐个参数给占位。
    ///
    /// 这里原本用 `Regex.compile(pattern, flags)`——但 `flags` 从来就没实现过
    /// （`regexrt::compile` 只接一个 pattern），文档 2026-12-02 已把它去掉。
    /// `Json.serialize` 的 `indent` 是**真正有默认值且生效**的那个，用它当样本更实。
    #[test]
    fn stdlib_static_member_carries_parameter_placeholders() {
        let item = find(&after("let s = Json.serial", "Json.serial"), "serialize");
        assert_eq!(item.insert_text, "serialize(${1:v}, ${2:indent})");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// 带默认值的参数仍占一个位，但默认值本身不进插入文本。
    #[test]
    fn stdlib_default_value_parameter_is_still_a_placeholder() {
        let items = after("let s = Json.serial", "Json.serial");
        let serialize = items.iter().find(|item| item.label == "serialize").unwrap();
        assert!(serialize.insert_text.contains("${2:indent}"), "{}", serialize.insert_text);
        assert!(!serialize.insert_text.contains('='), "{}", serialize.insert_text);
    }

    /// 无参成员：abs() 而不是 abs。
    #[test]
    fn stdlib_member_with_no_parameters_inserts_empty_parens() {
        let item = find(&after("fn f(n: Integer) {\n    n.abs\n}\n", "n.abs"), "abs");
        assert_eq!(item.insert_text, "abs()");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// 实例成员带参：xs.map → map(${1:f})。
    #[test]
    fn stdlib_instance_member_carries_parameter_placeholders() {
        let src = "fn pick(xs: List<Integer>) {\n    xs.map\n}\n";
        let item = find(&after(src, "xs.map"), "map");
        assert_eq!(item.insert_text, "map(${1:f})");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// 隐式成员实参（.year）保留为占位。
    #[test]
    fn stdlib_implicit_member_parameter_is_kept_as_placeholder() {
        let src = "fn f(t: DateTime) {\n    t.part\n}\n";
        let item = find(&after(src, "t.part"), "part");
        assert_eq!(item.insert_text, "part(${1:.year})");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// Math.abs 现在来自 docs 生成表（不再有手工兜底），仍带参数占位。
    #[test]
    fn documented_math_abs_is_completed_as_a_call() {
        let item = find(&after("let x = Math.", "Math."), "abs");
        assert_eq!(item.insert_text, "abs(${1:x})");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// Math. 的候选覆盖完整 API，并把常量命名空间折叠成一项。
    #[test]
    fn math_facade_lists_full_api_and_constants_namespace() {
        let items = after("let x = Math.", "Math.");
        let names = labels(&items);
        for expected in [
            "abs", "sign", "min", "max", "clamp", "floor", "ceil", "round", "trunc", "sqrt",
            "pow", "isqrt", "gcd", "lcm", "factorial", "binomial", "powMod", "isPrime", "primes",
            "Constants",
        ] {
            assert!(names.contains(&expected.to_string()), "Math. 缺 {expected}: {names:?}");
        }
        // 点分成员不能再作为一级候选出现
        assert!(!names.iter().any(|name| name.contains('.')), "{names:?}");
        let namespace = find(&items, "Constants");
        assert_eq!(namespace.kind, KIND_MODULE);
        assert_eq!(namespace.insert_text_format, INSERT_TEXT_PLAIN);
        // 命名空间成员本身也带参数占位
        let sqrt = find(&items, "sqrt");
        assert_eq!(sqrt.insert_text, "sqrt(${1:x})");
        assert_eq!(sqrt.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// Math.Constants. 只给出只读常量 Pi / E。
    #[test]
    fn math_constants_namespace_lists_constants() {
        let items = after("let x = Math.Constants.", "Math.Constants.");
        assert_eq!(labels(&items), vec!["Pi", "E"]);
        assert!(items.iter().all(|item| item.kind == KIND_CONSTANT));
        let pi = find(&items, "Pi");
        assert_eq!(pi.insert_text, "Pi");
        assert_eq!(pi.detail, "Math.Constants.Pi: Number");
    }

    /// Integer.Constants. 只给出只读常量 Max / Min（宽度与原生 i64 对齐）。
    #[test]
    fn integer_constants_namespace_lists_max_min() {
        let items = after("let x = Integer.Constants.", "Integer.Constants.");
        assert_eq!(labels(&items), vec!["Max", "Min"]);
        assert!(items.iter().all(|item| item.kind == KIND_CONSTANT));
        let max = find(&items, "Max");
        assert_eq!(max.insert_text, "Max");
        assert_eq!(max.insert_text_format, INSERT_TEXT_PLAIN);
        assert_eq!(max.detail, "Integer.Constants.Max: Integer");
    }

    /// 标准库调用的实参位置：按签名给命名实参占位。
    #[test]
    fn stdlib_call_argument_position_offers_named_arguments() {
        let items = after("let x = Math.abs(", "Math.abs(");
        let item = find(&items, "x");
        assert_eq!(item.insert_text, "x: ${1}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// 实参位置：已经写过的标签不重复补。
    #[test]
    fn stdlib_call_argument_position_skips_written_labels() {
        // 用 `Json.serialize(v, indent)`：两个参数都真实存在。
        // 这里原先是 `Regex.compile(pattern, flags)`，但 `flags` 从未实现、已从文档去掉。
        let src = "let s = Json.serialize(v: 1, ";
        let items = after(src, "v: 1, ");
        assert_eq!(labels(&items), vec!["indent"]);
        assert_eq!(items[0].insert_text, "indent: ${1}");
    }

    /// 签名解析：只按顶层逗号切分，泛型/默认值/函数类型都算同一个参数。
    #[test]
    fn signature_parser_splits_only_top_level_commas() {
        let params =
            parse_signature_params("f(a: Map<String, Integer> = {}, b: (T, T) => U = natural) -> X")
                .expect("签名应可解析");
        let names: Vec<&str> = params.iter().map(|p| p.placeholder.as_str()).collect();
        assert_eq!(names, vec!["a", "b"]);
        assert_eq!(params[0].raw, "a: Map<String, Integer> = {}");
        assert!(params[0].named);
    }

    /// 解析失败退回纯名字，绝不输出残缺的 `(${1:`。
    #[test]
    fn broken_signature_falls_back_to_a_plain_name() {
        assert!(parse_signature_params("Broken(x: Integer").is_none());
        assert_eq!(
            call_insert("Broken", "Broken(x: Integer"),
            ("Broken".to_string(), INSERT_TEXT_PLAIN)
        );
        assert!(parse_signature_params("Broken(: Integer)").is_none());
    }

    /// 可变参保留 `...` 占位。
    #[test]
    fn variadic_parameter_keeps_the_ellipsis() {
        assert_eq!(
            call_insert("spread", "spread(...) -> None"),
            ("spread(${1:...})".to_string(), INSERT_TEXT_SNIPPET)
        );
    }

    // ---- 声明与控制结构 ----

    #[test]
    fn ctx_while_block() {
        let item = find(&after("fn f() {\n    while\n}\n", "\n    while"), "while");
        assert_eq!(item.insert_text, "while ${1:condition} {\n\t${2}\n}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    #[test]
    fn ctx_fn_declaration() {
        let item = find(&after("fn", "fn"), "fn");
        assert_eq!(
            item.insert_text,
            "fn ${1:name}(${2:params}) -> ${3:Return} {\n\t${4}\n}"
        );
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    #[test]
    fn ctx_function_declaration() {
        let item = find(&after("function", "function"), "function");
        assert_eq!(
            item.insert_text,
            "function ${1:name}(${2:params}) -> ${3:Return} {\n\t${4}\n}"
        );
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    #[test]
    fn ctx_main_without_fn() {
        let item = find(&after("mai", "mai"), "main");
        assert_eq!(item.insert_text, "main() {\n\t${1}\n}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    #[test]
    fn ctx_record_declaration() {
        let item = find(&after("rec", "rec"), "record");
        assert_eq!(
            item.insert_text,
            "record ${1:Name} {\n\t${2:field}: ${3:Integer}\n}"
        );
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    #[test]
    fn ctx_class_declaration() {
        let item = find(&after("clas", "clas"), "class");
        assert_eq!(item.insert_text, "class ${1:Name} {\n\t${2}\n}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    #[test]
    fn ctx_interface_declaration() {
        let item = find(&after("interf", "interf"), "interface");
        assert_eq!(item.insert_text, "interface ${1:Name} {\n\t${2}\n}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    #[test]
    fn ctx_view_declaration() {
        let item = find(&after("vie", "vie"), "view");
        assert_eq!(item.insert_text, "view ${1:Name} {\n\t${2}\n}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    #[test]
    fn ctx_namespace_declaration() {
        let item = find(&after("namesp", "namesp"), "namespace");
        assert_eq!(item.insert_text, "namespace ${1:app.models}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    #[test]
    fn ctx_let_binding_at_line_start() {
        let item = find(&after("\nlet", "let"), "let");
        assert_eq!(item.insert_text, "let ${1:name} = ${2:value}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// let 只在行首触发：语句中间不抢标识符前缀。
    #[test]
    fn ctx_let_is_not_offered_mid_statement() {
        let items = after("fn f() {\n    x = 1; le\n}\n", "x = 1; le");
        assert!(!has(&items, "let"), "{:?}", labels(&items));
    }

    #[test]
    fn ctx_var_binding_at_line_start() {
        let item = find(&after("\nvar", "var"), "var");
        assert_eq!(item.insert_text, "var ${1:name} = ${2:value}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    #[test]
    fn ctx_const_binding_at_line_start() {
        let item = find(&after("\nconst", "const"), "const");
        assert_eq!(item.insert_text, "const ${1:name} = ${2:value}");
        assert_eq!(item.insert_text_format, INSERT_TEXT_SNIPPET);
    }

    /// 结构补全同样不进字符串与注释。
    #[test]
    fn structure_snippets_are_not_offered_inside_literals_or_comments() {
        let comment = "// rec\n";
        assert!(complete_at(comment, 6).is_empty());
        let string = "let s = \"whil\"\n";
        assert!(complete_at(string, 13).is_empty());
    }

    // ---- `|>` 管道右侧的调用目标补全（ADR 0041 §9）----

    #[test]
    fn pipe_rhs_lists_only_callable_targets() {
        let src = "fn twice(x: Integer) -> Integer => x * 2\nlet only_value = 1\nlet g = twice\nprint(5 |> ";
        let items = after(src, "5 |> ");
        let found = labels(&items);
        assert!(found.iter().any(|l| l.starts_with("twice")), "自由函数应出现：{found:?}");
        assert!(found.iter().any(|l| l == "g"), "可调用闭包绑定应出现：{found:?}");
        assert!(!found.iter().any(|l| l == "only_value"), "普通值变量不该出现：{found:?}");
        assert!(!found.iter().any(|l| l == "if" || l == "let"), "关键字不该出现：{found:?}");
    }

    #[test]
    fn pipe_rhs_dot_filters_out_properties() {
        let src = "print([1, 2] |> List.";
        let items = after(src, "List.");
        let found = labels(&items);
        assert!(found.iter().any(|l| l == "distinct"), "实例方法应出现：{found:?}");
        assert!(!found.iter().any(|l| l == "length"), "属性 length 不该出现：{found:?}");
        let src = "print(5 |> Math.";
        let items = after(src, "Math.");
        let found = labels(&items);
        assert!(found.iter().any(|l| l == "abs"), "静态函数应出现：{found:?}");
        assert!(!found.iter().any(|l| l == "Constants"), "命名空间/常量不该出现：{found:?}");
    }
}


