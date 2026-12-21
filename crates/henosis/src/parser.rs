//! 解析器（M2b）：语句结构 + 表达式 Pratt 解析。
//! 表达式优先级见 docs/decisions/0004-syntax-baseline.md。

use crate::lexer::{Token, TokenKind, lex};

/// 解析诊断的**默认**错误码：语法本身不成立。
///
/// 与 `check::CheckCode::as_str` 是同一套 `E-` 命名（对外契约见
/// `docs/ecosystem/lsp.md`）。`check` / `run` / `build` 的行前缀、`lint` 的 `[code]`
/// 与 LSP 的 `Diagnostic.code` 都直接印这一个字符串，不再各自拼一份文案。
pub const CODE_SYNTAX: &str = "E-SYNTAX";

/// 语句开头那个词既不是关键字、也不是类型名（多半是拼错的关键字，`fnn` / `clas`）。
pub const CODE_UNKNOWN_KEYWORD: &str = "E-UNKNOWN-KEYWORD";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diag {
    pub start: usize,
    pub end: usize,
    /// 稳定错误码（`E-` 前缀）。**构造点必须显式给**：新增诊断忘了给码就编不过。
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Module, Namespace, Using, Import, Decl, TypeAlias, Fn, Class, Record, Interface, Extend, Test, Macro,
    DecorationSet, View, Transaction, For, While, If, Switch, Block, ExprStmt,
    Literal, BytesLiteral, Name, DotName, Member, Call, MacroCall, Index, Binary, Then, Unary, Postfix, List, Map, Tuple,
    Lambda, IfExpr, SwitchExpr, Pattern, Param, Field, Type, ForClause, ForMarker, With, Expect, OnFail, ViewItem, ModulePath, Quote, TypeNullable, DecoratedType, Decorator, UnionType, ImportBinding, Wildcard, DefaultValue, Implements, Extends, Partition, Hole, ListFill,
}

impl NodeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            NodeKind::Module => "Module", NodeKind::Namespace => "Namespace", NodeKind::Using => "Using", NodeKind::Import => "Import", NodeKind::Decl => "Decl",
            NodeKind::TypeAlias => "TypeAlias", NodeKind::Fn => "Fn", NodeKind::Class => "Class",
            NodeKind::Record => "Record", NodeKind::Interface => "Interface",
            NodeKind::Extend => "Extend", NodeKind::Test => "Test", NodeKind::Macro => "Macro",
            NodeKind::DecorationSet => "DecorationSet", NodeKind::View => "View",
            NodeKind::Transaction => "Transaction", NodeKind::For => "For",
            NodeKind::While => "While", NodeKind::If => "If", NodeKind::Switch => "Switch",
            NodeKind::Block => "Block", NodeKind::ExprStmt => "ExprStmt",
            NodeKind::Literal => "Literal", NodeKind::BytesLiteral => "BytesLiteral",
            NodeKind::Name => "Name", NodeKind::DotName => "DotName",
            NodeKind::Member => "Member", NodeKind::Call => "Call", NodeKind::MacroCall => "MacroCall", NodeKind::Index => "Index",
            NodeKind::Binary => "Binary", NodeKind::Then => "Then", NodeKind::Unary => "Unary", NodeKind::Postfix => "Postfix",
            NodeKind::List => "List", NodeKind::Map => "Map", NodeKind::Tuple => "Tuple",
            NodeKind::Lambda => "Lambda", NodeKind::IfExpr => "IfExpr",
            NodeKind::SwitchExpr => "SwitchExpr", NodeKind::Pattern => "Pattern",
            NodeKind::Param => "Param", NodeKind::Field => "Field", NodeKind::Type => "Type", NodeKind::ForClause => "ForClause", NodeKind::ForMarker => "ForMarker",
            NodeKind::With => "With", NodeKind::Expect => "Expect", NodeKind::OnFail => "OnFail",
            NodeKind::ViewItem => "ViewItem", NodeKind::ModulePath => "ModulePath",
            NodeKind::Quote => "Quote", NodeKind::TypeNullable => "TypeNullable",
            NodeKind::DecoratedType => "DecoratedType", NodeKind::Decorator => "Decorator",
            NodeKind::UnionType => "UnionType", NodeKind::ImportBinding => "ImportBinding", NodeKind::Wildcard => "Wildcard", NodeKind::DefaultValue => "DefaultValue", NodeKind::Implements => "Implements", NodeKind::Extends => "Extends", NodeKind::Partition => "Partition", NodeKind::Hole => "Hole", NodeKind::ListFill => "ListFill",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Node {
    pub kind: NodeKind,
    pub start: usize,
    pub end: usize,
    pub text: Option<String>,
    pub children: Vec<Node>,
}

/// 这个节点是不是**元组类型** `(A, B)`（见 0004「元组」）。
///
/// 判据只有一条：`NodeKind::Type` 且 `text` 为 `None`。parser 里只有
/// [`Parser::parse_tuple_type`] 会造出这种节点（别的 Type 节点一律带名字），
/// 所以这是全仓库唯一的事实源——check / lower / overload / lsp / lint / fmt
/// 都调它，不要再各写一份 `node.text.is_none()` 的推断。
pub fn is_tuple_type(node: &Node) -> bool {
    node.kind == NodeKind::Type && node.text.is_none()
}

// ---- 链接期 C ABI 的边界声明（ADR 0043 D1）----

/// 边界声明的前缀修饰符：宿主提供的函数。
///
/// **不是保留字**：只在声明首、且紧跟 `fn` / `function` 时才是修饰符，其余位置
/// 仍是普通标识符。判据只有 [`ffi_modifier`] 一处。
pub const MODIFIER_EXTERN: &str = "extern";

/// 边界声明的前缀修饰符：导出给宿主调用的函数。同样不是保留字。
pub const MODIFIER_EXPORT: &str = "export";

/// `extern fn` 带体 / `export fn` 缺体（ADR 0043 第一节的稳定码）。
pub const CODE_FFI_BODY: &str = "E-FFI-BODY";

/// 边界声明写错位置 / 修饰符用在非 `fn` 上（ADR 0043 第一节的稳定码）。
pub const CODE_FFI_SIGNATURE: &str = "E-FFI-SIGNATURE";

/// 一条边界声明的方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiModifier {
    /// `extern fn name(…) -> R`：宿主提供实现，**没有函数体**。
    Extern,
    /// `export fn name(…) -> R { … }`：本模块实现，额外导出 `hn_v1_<name>`。
    Export,
}

impl FfiModifier {
    /// 源码里的写法（诊断文案用）。
    pub fn as_str(self) -> &'static str {
        match self {
            FfiModifier::Extern => MODIFIER_EXTERN,
            FfiModifier::Export => MODIFIER_EXPORT,
        }
    }
}

/// 一条 `Fn` 声明上的边界修饰符；普通函数是 `None`。
///
/// 修饰符落成 `Fn` 的**第一个子节点**：`NodeKind::Decorator` + `text` 为
/// `extern` / `export`。为什么复用 `Decorator` 而不新增 `NodeKind`：修饰符本来
/// 就属于「挂在声明 / 类型上的标注」这一类，语义高亮（`semantic.rs` 的
/// decorator 色）与修饰器同色也说得通；而新增一个 `NodeKind` 会把仓库里那批
/// 「哪些节点算类型注解 / 算表达式 / 算声明」的清单全部要复核一遍。
///
/// 形状约定（下游只认这一处）：
/// - 位置：`children[0]`（形参之前），于是 `Param` / `Type` / `Block` 的既有取法
///   （按 kind 过滤）一字不改仍然成立；
/// - `start` / `end` 只覆盖修饰符那一个 token，`Fn` 自己的 `start` 也指向它。
pub fn ffi_modifier(node: &Node) -> Option<FfiModifier> {
    if node.kind != NodeKind::Fn {
        return None;
    }
    for child in &node.children {
        if child.kind != NodeKind::Decorator {
            continue;
        }
        match child.text.as_deref() {
            Some(MODIFIER_EXTERN) => return Some(FfiModifier::Extern),
            Some(MODIFIER_EXPORT) => return Some(FfiModifier::Export),
            _ => {}
        }
    }
    None
}

/// 函数有没有函数体（`{ … }` 或 `=> expr`）。
///
/// 判据与 `lower.rs` 里接口方法的 `has_body` 同一份（除形参 / 类型注解 / 修饰符
/// 之外还有别的子节点就是有体）。`extern fn` 因此恒为 `false`。
pub fn fn_has_body(node: &Node) -> bool {
    node.children.iter().any(|child| {
        !matches!(
            child.kind,
            NodeKind::Param
                | NodeKind::Type
                | NodeKind::TypeNullable
                | NodeKind::DecoratedType
                | NodeKind::Decorator
        )
    })
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    /// let/var/const 的右值未能按表达式解析的次数
    pub decl_fallback: usize,
    /// 表达式语句未能按表达式解析的次数
    pub exprstmt_fallback: usize,
    /// for 头未能按结构解析的次数
    pub for_opaque: usize,
    /// 类型注解未能按结构解析、退回原文区间的次数
    pub type_fallback: usize,
    /// 第一处 `decl_fallback` 的**记号下标**（指向 `ParseResult::tokens`）。
    ///
    /// 位置必须跟计数一起记，因为 `first_opaque` 是**按树形**找兜底的：它只认
    /// 「空 ExprStmt / 空 Decl」（`text` 与 `children` 都为空）。而
    /// `let x: Integer =` 的兜底在树上长得完全正常——`Decl x` 有名字，还有一个
    /// `Type Integer` 子节点，只是没有初值——树形上**看不出**这一行解析失败过。
    /// 于是 `check` / `run` / `build` 三个消费者全部静默放行（task-104）。
    pub decl_fallback_at: Option<usize>,
    /// 第一处 `exprstmt_fallback` 的记号下标（这一类与 `first_opaque` 的判据重叠）。
    pub exprstmt_fallback_at: Option<usize>,
    /// 第一处 `for_opaque` 的记号下标（5 处里只有 1 处没有配套 diag）。
    pub for_opaque_at: Option<usize>,
}


/// 树形兜底的位置：空 ExprStmt / 空 Decl（`first_opaque` 的判据）。
///
/// 只有这两类**整条语句**没解析出来的形态能在树上认出来；「结构还在、只缺一块」
/// 的兜底（`let x: Integer =` 缺初值）树形上与正常声明一模一样，判据看不见——
/// 那一类只能靠 `Stats` 里跟着计数记下来的位置。
fn opaque_token(node: &Node) -> Option<usize> {
    // 表达式语句：没有子节点、也没有关键字文本，说明是兜底产物
    if node.kind == NodeKind::ExprStmt && node.children.is_empty() && node.text.is_none() {
        return Some(node.start);
    }
    // 声明：连名字都没有，说明整行没解析出来
    if node.kind == NodeKind::Decl && node.children.is_empty() && node.text.is_none() {
        return Some(node.start);
    }
    for child in &node.children {
        if let Some(found) = opaque_token(child) {
            return Some(found);
        }
    }
    None
}

fn line_of_byte(src: &str, byte: usize) -> usize {
    src[..byte.min(src.len())].matches('\n').count() + 1
}

fn line_text_at(src: &str, byte: usize) -> String {
    let byte = byte.min(src.len());
    let line_start = src[..byte].rfind('\n').map(|index| index + 1).unwrap_or(0);
    src[line_start..]
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .chars()
        .take(60)
        .collect()
}

/// 找出第一个「解析不出来、退化成不透明区间」的语句位置。
///
/// 这类节点在运行期**什么都不做**，静默跳过——所以 `run` / `build` 要拒绝执行，
/// 而不是让用户以为程序跑过了。
///
/// **它只认树形**：见 `opaque_token`。需要「这一行解析失败过」（含 `let x: Integer =`）
/// 这种口径时用 `first_parse_gap`。
pub fn first_opaque(src: &str, result: &ParseResult) -> Option<(usize, String)> {
    let token = opaque_token(&result.root)?;
    let byte = result.tokens.get(token).map(|t| t.start).unwrap_or(0);
    let line = line_of_byte(src, byte);
    let text = result
        .tokens
        .get(token)
        .map(|t| &src[t.start.min(src.len())..t.end.min(src.len())])
        .unwrap_or("");
    Some((line, text.to_string()))
}

/// 一处「解析不出来、只能兜底」的位置。
///
/// `check` / `run` / `build` 的语法门用它拒绝，`parse --fallbacks` 用它定位——
/// 同一份判据（`parse_gaps`）只写一遍。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseGap {
    /// 0-based 记号下标（指向 `ParseResult::tokens`）
    pub token: usize,
    /// 1-based 行号
    pub line: usize,
    /// 该行源码（去首尾空白，最多 60 字）
    pub text: String,
    /// 稳定错误码（`E-` 前缀），与 `check::CheckCode` 同一套命名。
    pub code: &'static str,
    /// 给用户看的拒绝理由
    pub message: &'static str,
}

/// `decl_fallback` 的拒绝理由：声明**看起来**完整，只少了初值。
pub const GAP_DECL: &str =
    "声明的初值表达式解析不出来（`=` 后面没有表达式），这条声明会被当成「有类型、没有初值」静默放过";

/// `exprstmt_fallback` / 树形不透明区间的拒绝理由（沿用 `first_opaque` 的旧文案）。
pub const GAP_EXPRSTMT: &str = "这里还不支持的语法，整条语句会被静默跳过";

/// `for_opaque` 的拒绝理由。
pub const GAP_FOR: &str = "for 头解析不出来，循环结构会被静默跳过";

/// `GAP_DECL` 的错误码：声明缺初值。
pub const CODE_DECL_INITIALIZER: &str = "E-DECL-INITIALIZER";

/// `GAP_EXPRSTMT` 的错误码：整条语句解析不出来（不支持的语法）。
pub const CODE_STMT_UNSUPPORTED: &str = "E-STMT-UNSUPPORTED";

/// `GAP_FOR` 的错误码：`for` 头解析不出来。
pub const CODE_FOR_HEADER: &str = "E-FOR-HEADER";

/// 每类兜底的**第一处**位置，按源码先后排序。
///
/// 两类来源合在一起：
/// 1. `Stats` 里跟着计数记下的位置（`decl_fallback_at` 这类）——这类兜底**有结构**，
///    树形判据看不见；
/// 2. `opaque_token` 的树形兜底（空 ExprStmt / 空 Decl）——这类连节点都没有。
///
/// 为什么必须两路都收：`exprstmt_fallback` 两头都命中（去重后只留一条），而
/// `decl_fallback` 只有第 1 路能看见；反过来，某些空节点也可能没进计数。
pub fn parse_gaps(src: &str, result: &ParseResult) -> Vec<ParseGap> {
    // (记号下标, 错误码, 拒绝理由)。同一处兜底可能被两条路命中，去重时留先入的那条
    // （push 顺序 = 更具体的判据在前，见下），所以码也一起收进来。
    let mut found: Vec<(usize, &'static str, &'static str)> = Vec::new();
    if let Some(token) = result.stats.decl_fallback_at {
        found.push((token, CODE_DECL_INITIALIZER, GAP_DECL));
    }
    if let Some(token) = result.stats.exprstmt_fallback_at {
        found.push((token, CODE_STMT_UNSUPPORTED, GAP_EXPRSTMT));
    }
    if let Some(token) = result.stats.for_opaque_at {
        found.push((token, CODE_FOR_HEADER, GAP_FOR));
    }
    if let Some(token) = opaque_token(&result.root) {
        found.push((token, CODE_STMT_UNSUPPORTED, GAP_EXPRSTMT));
    }
    // 记号下标就是源码顺序：词法器输出的记号本来就单调递增。
    found.sort_by_key(|(token, _, _)| *token);
    found.dedup_by_key(|(token, _, _)| *token);
    found
        .into_iter()
        .map(|(token, code, message)| {
            let byte = result.tokens.get(token).map(|t| t.start).unwrap_or(0);
            ParseGap {
                token,
                line: line_of_byte(src, byte),
                text: line_text_at(src, byte),
                code,
                message,
            }
        })
        .collect()
}

/// 源码里第一处解析兜底。语法门（`check` / `run` / `build`）只问这一句。
pub fn first_parse_gap(src: &str, result: &ParseResult) -> Option<ParseGap> {
    parse_gaps(src, result).into_iter().next()
}
#[derive(Debug)]
pub struct ParseResult {
    pub root: Node,
    pub diags: Vec<Diag>,
    pub tokens: Vec<Token>,
    pub src_len: usize,
    pub stats: Stats,
}

/// `ListFill` 的 `node.text` 里，标签与结构错误之间的分隔符。
///
/// 为什么把错误塞进 `text`：`henosis build` 与 `henosis run` 都不检查解析器的
/// diagnostics（检查发生在 `lint` / `parse` 命令里），而 `started with` 后面不是
/// 列表这类形态必须在**编译 / 运行**时也拒绝。用一个不可能出现在源码里的
/// 控制字符做分隔，下降与解释器读到就先报错（0038 第三节）。
///
/// 修饰符**重复**在顺序执行模型下是合法的（后者覆盖前者），不再进这个标记。
pub const LIST_FILL_ERROR_SEP: char = '\u{1}';

fn list_fill_text(node: &Node) -> (&str, Option<&str>) {
    let Some(text) = node.text.as_deref() else {
        return ("", None);
    };
    match text.split_once(LIST_FILL_ERROR_SEP) {
        Some((tags, error)) => (tags, Some(error)),
        None => (text, None),
    }
}

/// `ListFill` 节点的段修饰符标签（`filled` / `started` / `ended`）。
///
/// 与 `node.children[1..]` 一一对应；空表示没有修饰符（等价于 `[ ... n ]`）。
/// 下降与解释器都从这里取，避免两处各写一份 `node.text` 的解析口径（0038）。
pub fn list_fill_tags(node: &Node) -> Vec<&str> {
    let (tags, _) = list_fill_text(node);
    tags.split(',').filter(|tag| !tag.is_empty()).collect()
}

/// `ListFill` 的结构错误（`started with` 非列表字面量 / 缺初值 / 空槽等）。
///
/// 下降与解释器都必须在做任何求值之前先报这条——它是**编译期**错误，
/// 不是运行期边界（0038 第七节）。
pub fn list_fill_error(node: &Node) -> Option<&str> {
    list_fill_text(node).1
}

pub fn parse(src: &str) -> ParseResult {
    let mut tokens: Vec<Token> = lex(src)
        .unwrap_or_default()
        .into_iter()
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))
        .collect();
    if tokens.last().map(|t| t.kind) != Some(TokenKind::Eof) {
        tokens.push(Token { kind: TokenKind::Eof, start: src.len(), end: src.len() });
    }
    let mut parser = Parser {
        src,
        tokens: &tokens,
        pos: 0,
        diags: Vec::new(),
        stats: Stats::default(),
        in_pattern: false,
        depth: 0,
        depth_diag: None,
        depth_exceeded: false,
        bang_diag: None,
        defer_when: false,
        allow_then: false,
        no_newline_chain: false,
        type_gt_split: None,
    };
    let root = parser.parse_module();
    let mut diags = std::mem::take(&mut parser.diags);
    if let Some(diag) = parser.depth_diag.take() {
        diags.push(diag);
    }
    // 粘性诊断：这些是在**表达式尝试**里记下的，而 `try_parse_expr` 失败时会
    // truncate 掉普通 diags（那是语法探索的正常机制）。`!` 这类「语法本身不成立」
    // 的诊断不能跟着被回滚掉，所以单独存放，最后并回来。
    if let Some(diag) = parser.bang_diag.take() {
        diags.push(diag);
    }
    let stats = parser.stats;
    drop(parser);
    ParseResult { root, diags, tokens, src_len: src.len(), stats }
}

pub const BLOCK_KEYWORDS: &[&str] = &[
    "fn", "function", "class", "record", "interface", "extend", "macro", "comptime",
    "test", "snapshot", "decoration-set", "view", "transaction",
];

/// `then` 右侧以这些词开头时，**整条链归语句层**（隐式块），表达式层不得吞掉它。
///
/// 典型用途：`var n = 1 then while n < 3 { ... }` —— init 归循环，`n` 的作用域就是这一对。
/// 少了这条判定，`while` 会被当成一个变量名解析成表达式，后面的语句就成了不透明区间。
fn then_rhs_is_statement(word: &str) -> bool {
    BLOCK_KEYWORDS.contains(&word)
        || matches!(
            word,
            "while" | "if" | "for" | "switch" | "let" | "var" | "const" | "break"
                | "continue" | "return" | "expect" | "on" | "with" | "override" | "import"
                | "namespace" | "using" | "type"
        )
}

/// 这个词是不是语言关键字（含表达式层的 `return`）。
///
/// 与 `scan_type_at` / `looks_like_type_first_fn` 里那两处 `BLOCK_KEYWORDS … ||
/// OTHER_KEYWORDS …` 的判据**故意分开**：`return` 不在 `OTHER_KEYWORDS` 里（它是
/// 表达式层的一元词），改写那两处会改变类型扫描的口径。这里只服务于拼写提示。
fn is_keyword(word: &str) -> bool {
    word == "return"
        || BLOCK_KEYWORDS.contains(&word)
        || OTHER_KEYWORDS.contains(&word)
}

/// 语言里合法的小写类型名（`overload::type_of_name` 认得的那一批）。
///
/// 它们出现在类型位置是**正确**的（`string greet() => "x"` 实测能跑），
/// 拼写提示必须放过：`none` 与 `on` 的编辑距离就是 2，不做这层豁免会把合法代码报成笔误。
fn is_lowercase_type_alias(word: &str) -> bool {
    matches!(
        word,
        "int"
            | "integer"
            | "bool"
            | "boolean"
            | "string"
            | "text"
            | "float"
            | "number"
            | "decimal"
            | "none"
            | "list"
            | "map"
            | "result"
    )
}

/// 两个词的 Levenshtein 距离（拼写提示用；输入都很短，不做剪枝）。
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for i in 1..=a.len() {
        cur[0] = i;
        for j in 1..=b.len() {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

/// 与 `word` 编辑距离最近的关键字（距离 ≤ `max`）。同样近时取更短的那个：
/// `fnn` 既是 `fn` 的笔误也是 `function` 的笔误，用户想写的显然是短的。
fn nearest_keyword(word: &str, max: usize) -> Option<&'static str> {
    let mut best: Option<(&'static str, usize)> = None;
    for candidate in BLOCK_KEYWORDS
        .iter()
        .copied()
        .chain(OTHER_KEYWORDS.iter().copied())
        .chain(std::iter::once("return"))
    {
        if candidate == word {
            continue;
        }
        let distance = edit_distance(word, candidate);
        if distance > max {
            continue;
        }
        let better = match best {
            None => true,
            Some((existing, existing_distance)) => {
                distance < existing_distance
                    || (distance == existing_distance && candidate.len() < existing.len())
            }
        };
        if better {
            best = Some((candidate, distance));
        }
    }
    best.map(|(candidate, _)| candidate)
}

/// 递归下降的嵌套上限。
///
/// 深嵌套输入（`((((1))))`、几千层 `if` 块）在递归下降里会线性吃栈：
/// 500 层就能打爆 Windows 默认 1 MiB 主线程栈，而栈溢出（0xC00000FD）
/// 是 `catch_unwind` 兜不住的，整个语言服务器会直接死。
/// 取 64：debug 构建下一层嵌套约吃掉 8 KiB 栈（expr→unary→postfix→primary→
/// try_parse_expr 一串帧），实测 128 层贴着 Windows 默认 1 MiB 主线程栈的边界
/// （ASLR 会让它时崩时不崩），64 层留出 2 倍余量。正常代码（corpus 里最大约 30 层）
/// 距这个上限还远；校验见 tests/stack_safety.rs。
pub const MAX_DEPTH: usize = 64;

struct Parser<'a> {
    src: &'a str,
    tokens: &'a [Token],
    pos: usize,
    diags: Vec<Diag>,
    stats: Stats,
    /// 处于模式位置时为真：禁止把 `标识符 =>` 解析成裸 lambda
    in_pattern: bool,
    /// 当前递归深度（由 enter_depth / leave_depth 维护）。
    depth: usize,
    /// 深度超限的诊断。单独存放：try_parse_expr 失败时会 truncate diags，
    /// 挂在 diags 里的诊断会被回滚掉，超限就永远报不出来。
    depth_diag: Option<Diag>,
    /// `!` 的「语法不成立」诊断。与 `depth_diag` 同理单独存放：`try_parse_expr`
    /// 失败时会 truncate 普通 diags，否则这条最需要被看到的诊断会被回滚掉，
    /// 用户只会看到「不透明区间」的兜底报错。
    bang_diag: Option<Diag>,
    /// 本次语句里已经撞到深度上限：后置链（`a[..][..]`、`f(..)(..)`）与二元链
    /// 必须停止继续包节点，否则回退路径会**迭代地**把 AST 叠成 n 层深，
    /// 后续递归 walk（打印 / 语义高亮 / drop）照样爆栈。
    depth_exceeded: bool,
    /// 正在解析 `then` 链的片段：此时不就地消费 `when`，留给整条链一起包。
    ///
    /// `A then B when C` 的语义是「守整个左侧表达式」（见 0028 的修订），
    /// 而不是只守最后一段 B——后者会让 A 无条件生效（真踩过的坑）。
    defer_when: bool,
    /// 当前位置允许表达式层 `then`（顺序求值）。
    ///
    /// 语句顶层为 false：那里 `A then B` 是**语句序列器**（隐式块），不能被表达式解析器吞掉，
    /// 否则 `primes[count] = i then count += 1` 会变成 `primes[count] = (i then count += 1)`。
    /// 括号内、下标内、调用实参、声明右侧为 true（见 0028「二·补」）。
    allow_then: bool,
    /// 类型语法里「已经借走第一个 `>` 的 `>>` 记号」的 token 下标。
    ///
    /// 词法器把 `>>` 当成**一个**记号（它也是右移运算符），而嵌套泛型
    /// `List<List<Integer>>` 需要两个闭合 `>`。`parse_type_primary` 在类型上下文里
    /// 遇到 `>>` 时只认第一个 `>`：剩下的那一个记在这里，等外层泛型收尾时再吃掉，
    /// 此时 `pos` 才前进。
    ///
    /// 只在类型上下文里读写。表达式层（`a >> 2`）不认识这个状态，`>>` 照旧是右移；
    /// 也不改 token 本身——`ParseResult.tokens` 还要给 formatter / LSP 用，
    /// 改 `>>` 的区间会让源码位置对不上。
    type_gt_split: Option<usize>,
    /// switch 分支的**模式**与单表达式体：后缀链不得跨换行续接。
    ///
    /// 没有这道闸门，`.get => "get"` 下一行的 `.post => …` 会被当成上一行末尾的
    /// 成员链：分支 1 的模式变成 `.get.post`、体变成 `"get".post`，
    /// 分支 2 的模式退化成**空模式**（= 万能匹配），后面的分支全部静默错配。
    no_newline_chain: bool,
}

impl<'a> Parser<'a> {
    /// 越界读取一律降级为 EOF：解析器在错误恢复时可能把 `pos` 推过 Eof token，
    /// 直接索引会 panic（例如不完整输入 `name.to(.`）。
    fn kind(&self) -> TokenKind {
        self.tokens.get(self.pos).map(|t| t.kind).unwrap_or(TokenKind::Eof)
    }
    fn text(&self) -> &'a str {
        self.tokens.get(self.pos).map(|t| t.text(self.src)).unwrap_or("")
    }
    fn text_at(&self, i: usize) -> &'a str {
        self.tokens.get(i).map(|t| t.text(self.src)).unwrap_or("")
    }
    fn kind_at(&self, i: usize) -> TokenKind {
        self.tokens.get(i).map(|t| t.kind).unwrap_or(TokenKind::Eof)
    }
    fn at_eof(&self) -> bool { self.kind() == TokenKind::Eof }
    fn skip_newlines(&mut self) { while self.kind() == TokenKind::Newline { self.pos += 1; } }
    fn at_punct(&self, p: &str) -> bool { self.kind() == TokenKind::Punct && self.text() == p }
    fn at_word(&self, w: &str) -> bool { self.kind() == TokenKind::Ident && self.text() == w }

    /// 类型语法里吃掉一个闭合尖括号；返回 false 表示当前位置不是闭合。
    ///
    /// `>` 直接吃掉。`>>` 是词法器的**一个**记号（右移运算符），但嵌套泛型
    /// `List<List<Integer>>` 需要两个闭合 `>`：这里在**类型上下文**里把它拆开——
    /// 本层只吞第一个 `>`，剩下的那个记进 `type_gt_split`，等外层泛型收尾时吞掉。
    /// 这样 `Map<Text, Map<Text, Integer>>`（`>>` 在 `,` 之后）与
    /// `List<Result<Integer, Text>>`（`>>` 在类型名之后）走的是同一条收尾逻辑。
    ///
    /// 拆开只发生在 `parse_type_primary` 里：表达式 `a >> 2` 走 Pratt 解析，
    /// 根本不进类型语法，那里的 `>>` 仍是一个右移记号。
    fn eat_type_gt(&mut self) -> bool {
        if self.at_punct(">") {
            self.pos += 1;
            return true;
        }
        if !self.at_punct(">>") {
            // `>=` / `->` 之类不是闭合尖括号，类型语法里也不猜
            return false;
        }
        if self.type_gt_split == Some(self.pos) {
            // 外层收走剩下的那一个 `>`：这个 `>>` 用完了，pos 前进
            self.pos += 1;
            self.type_gt_split = None;
        } else {
            // 本层借走第一个 `>`，剩下的留给外层泛型
            self.type_gt_split = Some(self.pos);
        }
        true
    }

    fn diag(&mut self, message: impl Into<String>) {
        let t = &self.tokens[self.pos.min(self.tokens.len() - 1)];
        self.diags.push(Diag {
            start: t.start,
            end: t.end,
            code: CODE_SYNTAX,
            message: message.into(),
        });
    }

    /// 诊断挂在**指定 token** 上，而不是「当前位置」。
    ///
    /// 与 [`Self::diag`] 的分工：`diag` 用 `self.pos`，那是「解析停在哪」；
    /// 而有些诊断要指向**已经吃过去的那一个** token。典型是 `for 子句缺少绑定模式`：
    /// 报出时解析已经吃到行尾，`self.pos` 落在 EOF 上——单独一行 `for` 后接换行时
    /// 行号因此多算一行（源码 `for\n` 的第 1 行报成第 2 行）。
    fn diag_at(&mut self, index: usize, message: impl Into<String>) {
        let t = &self.tokens[index.min(self.tokens.len().saturating_sub(1))];
        self.diags.push(Diag {
            start: t.start,
            end: t.end,
            code: CODE_SYNTAX,
            message: message.into(),
        });
    }

    /// 带**指定错误码**的诊断，位置与 [`Self::diag_at`] 相同（已吃过去的那个 token）。
    ///
    /// 边界声明的诊断码是 ADR 0043 定死的稳定码（E-FFI-BODY / E-FFI-SIGNATURE），
    /// 不能跟着 [`Self::diag`] / [`Self::diag_at`] 落成通用的 E-SYNTAX——脚本与
    /// 编辑器是按码分诊的。
    fn diag_code_at(&mut self, index: usize, code: &'static str, message: impl Into<String>) {
        let t = &self.tokens[index.min(self.tokens.len().saturating_sub(1))];
        self.diags.push(Diag {
            start: t.start,
            end: t.end,
            code,
            message: message.into(),
        });
    }

    /// 递归下降的深度闸门。返回 false 表示已到上限：调用方必须走回退路径
    /// （返回 None 或跳过剩余输入），不能再往下递归。
    fn enter_depth(&mut self) -> bool {
        if self.depth >= MAX_DEPTH {
            self.depth_exceeded = true;
            if self.depth_diag.is_none() {
                let token = &self.tokens[self.pos.min(self.tokens.len() - 1)];
                self.depth_diag = Some(Diag {
                    start: token.start,
                    end: token.end,
                    code: CODE_SYNTAX,
                    message: format!("嵌套过深：超过 {MAX_DEPTH} 层，已从该处起按不透明区间收尾"),
                });
            }
            return false;
        }
        self.depth += 1;
        true
    }

    fn leave_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn node(&self, kind: NodeKind, start: usize) -> Node {
        Node { kind, start, end: self.pos, text: None, children: Vec::new() }
    }

    fn parse_module(&mut self) -> Node {
        let start = self.pos;
        let mut children = Vec::new();
        loop {
            self.skip_newlines();
            if self.at_eof() { break; }
            if self.at_punct("}") { self.diag("多余的 }"); self.pos += 1; continue; }
            let before = self.pos;
            match self.parse_stmt() {
                Some(node) => {
                    children.push(node);
                    if self.pos == before { self.diag("解析无法推进"); self.pos += 1; }
                }
                None => break,
            }
        }
        Node { kind: NodeKind::Module, start, end: self.pos, text: None, children }
    }

    fn parse_stmt(&mut self) -> Option<Node> {
        // 新语句：上一条撞深度上限的语句已经用不透明区间跳过，这里恢复正常的解析。
        self.depth_exceeded = false;
        if !self.enter_depth() {
            return None;
        }
        // 语句内部先不消费 `when`：它守的是**整个左侧表达式**，
        // `A then B when C` 要包住整条链，而不是只包最后一段。
        let saved = self.defer_when;
        self.defer_when = true;
        let out = self.parse_stmt_inner();
        self.defer_when = saved;
        self.leave_depth();
        let first = out?;
        // `A then B`：语句序列器，整条链构成一个隐式块（见 0028）
        if !self.at_word("then") {
            // 自己是链的所有者：强制关掉 defer，否则嵌套语句会继承外层的 true，
            // 内层 `when` 就永远没人消费（块里的语句全变成不透明区间）。
            let outer = self.defer_when;
            self.defer_when = false;
            let wrapped = self.wrap_when(first);
            self.defer_when = outer;
            return Some(wrapped.expect("wrap_when 只会在解析条件失败时返回 None"));
        }
        let start = first.start;
        let mut children = vec![first];
        let saved = self.defer_when;
        self.defer_when = true;
        while self.at_word("then") {
            self.pos += 1;
            self.skip_newlines();
            let Some(next) = self.parse_stmt_inner() else {
                break;
            };
            children.push(next);
        }
        self.defer_when = saved;
        let mut node = self.node(NodeKind::Block, start);
        node.children = children;
        // 链已完整：`when` 现在包住整条链（守整个左侧表达式）。
        // 同上，作为链的所有者必须强制关掉 defer 才能消费到它。
        let outer = self.defer_when;
        self.defer_when = false;
        let wrapped = self.wrap_when(node.clone());
        self.defer_when = outer;
        Some(wrapped.unwrap_or(node))
    }

    fn parse_stmt_inner(&mut self) -> Option<Node> {
        self.skip_newlines();
        if self.at_eof() || self.at_punct("}") { return None; }
        // 单独的 `;` 是空语句：at_stmt_end 已经把 `;` 当语句结尾，
        // 入口这里也要能跳过，否则 `let x = 1;` 后面会多出一个兜底节点。
        while self.at_punct(";") {
            self.pos += 1;
            self.skip_newlines();
            if self.at_eof() || self.at_punct("}") { return None; }
        }
        let start = self.pos;
        let first = self.text();
        // `(stmt)` 语句分组：用于把 `when` 的守卫范围缩到括号内（见 0028）。
        // 括号里的 `when` 就地消费，不受外层 `then` 链的 defer 影响。
        if first == "(" {
            let save = self.pos;
            let save_diags = self.diags.len();
            // 分组失败会走「整行吞掉」的兜底（stats.exprstmt_fallback +1），
            // 那种情况绝不能当成 `(stmt)`：`(1, 2)` 是元组表达式语句，
            // 吞掉后 tree 里只剩一个空 ExprStmt，run 直接拒执行。
            let save_fallbacks = self.stats.exprstmt_fallback;
            let save_fallback_at = self.stats.exprstmt_fallback_at;
            self.pos += 1;
            // 这里对 `(` 逐层递归，**必须**走 enter_depth：否则 `((((...))))` 会按括号层数
            // 真递归下去，MAX_DEPTH 闸门永不触发（实测 20000 层括号直接爆栈，主线程也崩）。
            if !self.enter_depth() {
                self.pos = save;
                self.diags.truncate(save_diags);
            } else {
                let saved_defer = self.defer_when;
                self.defer_when = false;
                let inner = self.parse_stmt_inner();
                self.defer_when = saved_defer;
                self.leave_depth();
                self.skip_newlines();
                if self.stats.exprstmt_fallback == save_fallbacks {
                    if let Some(node) = inner {
                        if self.at_punct(")") {
                            self.pos += 1;
                            return Some(node);
                        }
                    }
                } else {
                    // 内层是兜底产物：这不是 `(stmt)`，回退后按表达式重新解析。
                    // 位置也要跟着回滚：否则外层会报一个「被丢弃的内层兜底」的行号。
                    self.stats.exprstmt_fallback = save_fallbacks;
                    self.stats.exprstmt_fallback_at = save_fallback_at;
                }
                self.pos = save;
                self.diags.truncate(save_diags);
            }
        }
        if first == "import" { return Some(self.parse_import(start)); }
        if first == "namespace" { return Some(self.parse_dotted_clause(start, NodeKind::Namespace)); }
        if first == "using" { return Some(self.parse_dotted_clause(start, NodeKind::Using)); }
        if first == "type" { return Some(self.parse_type_alias(start)); }
        if matches!(first, "let" | "var" | "const") { return Some(self.parse_decl(start)); }
        if first == "break" || first == "continue" {
            self.pos += 1;
            let mut node = self.node(NodeKind::ExprStmt, start);
            node.text = Some(first.to_string());
            // 后面可能跟 `when cond`，所以不能直接跳到行尾
            return self.wrap_when(node);
        }
        if first == "with" { return Some(self.parse_with(start)); }
        if first == "expect" { return Some(self.parse_expect(start)); }
        if first == "override" { return Some(self.parse_override(start)); }
        if first == "on" && self.text_at(self.pos + 1) == "fail" { return Some(self.parse_on_fail(start)); }
        // ADR 0043 D1：extern / export 只在声明首作修饰符，其余位置仍是普通标识符
        // （不新增保留字）。所以只有「修饰符 + fn」才走边界声明这条路；不满足时
        // 返回 None，原样落回下面既有的分支。
        if matches!(first, MODIFIER_EXTERN | MODIFIER_EXPORT) {
            if let Some(node) = self.parse_ffi_decl(start, first) {
                return Some(node);
            }
        }
        if BLOCK_KEYWORDS.contains(&first) { return Some(self.parse_block_stmt(start, kind_for(first))); }
        if matches!(first, "for" | "while" | "if" | "switch") { return Some(self.parse_control(start, first)); }
        // 拼错的关键字（`fnn main() { … }` / `clas Foo { … }`）。
        //
        // **必须在 `looks_like_type_first_fn` 之前判**：`fnn` 既不是关键字、又能按类型
        // 语法读成「返回类型 fnn」，于是类型前置函数那条判据会把它收下——树完全正常、
        // lint 零诊断，`run` 还会真的把 `main` 跑起来（实测 `fnn main(){print(1)}` 打出 1）。
        // `clas Foo {` 走的是表达式语句兜底：`check` / `run` 拒绝，但 lint 一条诊断都没有。
        if let Some(diag) = self.misspelled_keyword() {
            self.diags.push(diag);
        }
        if self.looks_like_type_first_fn() {
            return Some(self.parse_block_stmt(start, NodeKind::Fn));
        }
        if self.call_shape_followed_by_block() { return Some(self.parse_block_stmt(start, NodeKind::Fn)); }

        // 先按表达式解析；必须正好吃到语句结尾，否则回退为不透明区间
        let save_pos = self.pos;
        let save_diags = self.diags.len();
        if let Some(expr) = self.try_parse_expr() {
            if self.at_stmt_end() || self.at_word("when") || self.at_word("then") {
                let mut node = self.node(NodeKind::ExprStmt, start);
                node.children = vec![expr];
                return self.wrap_when(node);
            }
        }
        self.pos = save_pos;
        self.diags.truncate(save_diags);
        self.stats.exprstmt_fallback += 1;
        self.stats.exprstmt_fallback_at.get_or_insert(start);
        self.consume_expression_until_line_end();
        Some(self.node(NodeKind::ExprStmt, start))
    }

    /// `stmt when cond` 是单句 `if` 的语法糖（见 0028）：
    /// 一律翻译成 `if cond then stmt`，不再允许 `when` 出现在表达式里。
    fn wrap_when(&mut self, stmt: Node) -> Option<Node> {
        // `then` 链的片段先攒着：整条链解析完再统一包，
        // 这样 `A then B when C` 守的是整条链（含 A 的副作用）。
        if self.defer_when {
            return Some(stmt);
        }
        if !self.at_word("when") {
            return Some(stmt);
        }
        let start = stmt.start;
        if stmt.kind == NodeKind::Decl {
            let at = self.tokens.get(start).map(|t| t.start).unwrap_or(0);
            self.diags.push(Diag {
                start: at,
                end: at,
                code: CODE_SYNTAX,
                message: "when 不能用在声明上（名字的作用域会跟着 if 跑），请改写为 if".into(),
            });
            return Some(stmt);
        }
        self.pos += 1;
        // 守卫条件里禁用表达式层 then，避免 `x when a then b` 被拆错。
        let cond = self.try_parse_expr_no_then()?;
        if self.at_word("when") {
            let at = self.tokens.get(self.pos).map(|t| t.start).unwrap_or(0);
            self.diags.push(Diag {
                start: at,
                end: at,
                code: CODE_SYNTAX,
                message: "when 不能连续使用，嵌套条件请写成嵌套 if".into(),
            });
        }
        let mut node = self.node(NodeKind::If, start);
        node.children = vec![cond, stmt];
        Some(node)
    }
    fn parse_decl(&mut self, start: usize) -> Node {
        self.pos += 1;
        let mut children = Vec::new();
        let mut name: Option<String> = None;
        // 解构声明 `var (a, b) = (1, 2)`（见 0004「元组」）：声明位置接受元组模式。
        // 名字留在 Pattern 子节点里（Decl.text 保持 None），避免把「一个名字」的
        // 既有契约（symbols / eval / 后端都按单个 text 用）改成字符串拼接。
        let mut destructuring = false;
        if self.at_punct("(") {
            let mut pattern = self.node(NodeKind::Pattern, self.pos);
            match self.parse_pattern() {
                Some(tuple) => {
                    pattern.end = self.pos;
                    pattern.children = vec![tuple];
                    children.push(pattern);
                    destructuring = true;
                }
                None => self.diag("解构声明缺少模式"),
            }
        } else if matches!(self.kind(), TokenKind::Ident | TokenKind::Backtick) {
            name = Some(self.text().to_string());
            self.pos += 1;
        }
        if self.at_punct(":") {
            if destructuring {
                // 第一阶段不做元组解构的类型标注（`let (a, b): (Integer, Integer)`）：
                // 明确报错，而不是把 `: (Integer, Integer)` 静默丢成不透明区间。
                let at = self.tokens.get(self.pos).map(|t| t.start).unwrap_or(0);
                self.diags.push(Diag {
                    start: at,
                    end: at,
                    code: CODE_SYNTAX,
                    message: "元组解构的显式类型标注尚未支持（见 0004「元组」）：\
写 let (a, b) = …，类型由右侧元组逐元素决定"
                        .into(),
                });
                self.stats.type_fallback += 1;
                // 跳到 `=`（跳过整段标注），声明结构仍然是「模式 + 初值」
                self.pos += 1;
                let mut depth = 0i32;
                while !self.at_eof() {
                    if self.kind() == TokenKind::Newline && depth == 0 {
                        break;
                    }
                    match self.text() {
                        "(" | "[" | "<" => depth += 1,
                        ")" | "]" | ">" => depth -= 1,
                        "=" if depth <= 0 => break,
                        _ => {}
                    }
                    self.pos += 1;
                }
            } else {
                self.pos += 1;
                match self.parse_type() {
                    Some(t) => children.push(t),
                    None => self.stats.type_fallback += 1,
                }
            }
        }
        if self.at_punct("=") {
            self.pos += 1;
            // 声明右侧的 `then` **归语句层**：`let v = a then b` 读作 `{ let v = a; b }`，
            // 即先把 v 定为 a，再把 b 当后续语句执行（v 的作用域就是这一对，见 0028 二）。
            // 要在声明里写表达式序列，用括号：`let v = (a then b)`。
            // 空初值：`let x =` / `var x: Integer =` 后面直接是换行、文件结尾或 `}`。
            //
            // 必须先看一眼再解析：`try_parse_expr` 会**跨过换行**去抓下一行的表达式，
            // 于是 `let x =` 把下面那条语句整个吞成初值——实测
            // `let x =` + 换行 + `print(1)` 在 `run` 下静默打出 1，lint 也只报一条 unused。
            // 合法写法不会踩这条闸门：多行初值总是从 `[` / `(` / 表达式首词开始，
            // 不以一个裸换行开头（formatter 的产物同理）。
            if matches!(self.kind(), TokenKind::Newline | TokenKind::Eof) || self.at_punct("}") {
                // 结构与 `try_parse_expr` 失败那条路完全一致：只记计数与位置，
                // 语法门（`check` / `run` / `build` / `lint`）据此拒绝。
                self.stats.decl_fallback += 1;
                self.stats.decl_fallback_at.get_or_insert(start);
            } else {
                match self.try_parse_expr() {
                    Some(expr) => children.push(expr),
                    None => {
                        // 结构还在（名字、类型都可能已经收下），只有初值缺了一块：
                        // 树形判据看不见，位置必须跟计数一起记，否则消费者无从定位。
                        self.stats.decl_fallback += 1;
                        self.stats.decl_fallback_at.get_or_insert(start);
                        self.consume_expression_until_line_end();
                    }
                }
            }
        }
        let mut node = self.node(NodeKind::Decl, start);
        node.children = children;
        node.text = name;
        node
    }

    fn parse_block_stmt(&mut self, start: usize, kind: NodeKind) -> Node {
        let mut children = Vec::new();
        // 返回类型前置的形态（`Integer add2(...) => ...`，见 looks_like_type_first_fn）：
        // 首 token 是**类型**而不是声明关键字。这里先把它按类型解析下来，等形参收完
        // 再落成一个 `Type` 子节点——与 `-> Integer` 同节点同位置。
        // 不这么做的话，下面的 `self.pos += 1`（「跳过关键字」）会把这个类型 token
        // 当关键字吃掉：树里既没有 text 也没有子节点，整段返回类型凭空消失，
        // 下游一律按「没有返回标注」处理（见 lower::settle_unannotated_returns）。
        let prefix_return = if matches!(kind, NodeKind::Fn | NodeKind::Macro)
            && self.looks_like_type_first_fn()
        {
            let ty = self.parse_type();
            if ty.is_none() {
                self.stats.type_fallback += 1;
            }
            ty
        } else {
            None
        };
        // 省略关键字的形态（只允许 main）：首个 token 就是名字，不能跳过
        let keywordless = matches!(
            self.kind(),
            TokenKind::Ident | TokenKind::Backtick
        ) && self.text_at(self.pos + 1) == "("
            && !BLOCK_KEYWORDS.contains(&self.text());
        if !keywordless {
            self.pos += 1; // 关键字
        }

        let mut name: Option<String> = None;
        if matches!(self.kind(), TokenKind::Ident | TokenKind::Backtick) {
            name = Some(self.text().to_string());
            self.pos += 1;
        } else if matches!(self.kind(), TokenKind::Str | TokenKind::Backtick) {
            name = Some(self.src[self.tokens[self.pos].start..self.tokens[self.pos].end].to_string());
            self.pos += 1;
        }

        // macro 与 fn 同形：都要收集形参与返回类型（见 0027）
        if matches!(kind, NodeKind::Fn | NodeKind::Macro) && name.is_some() {
            if self.at_punct("(") {
                children.extend(self.parse_params_until_rparen());
            }
            // 前置返回类型与 `-> T` 落成同一种 `Type` 子节点、同一个位置
            // （形参之后、函数体之前）：下游只按「`Fn` 的 `Type` 子节点」取返回类型，
            // 不必知道它写在头的哪一侧。
            if let Some(ty) = prefix_return {
                children.push(ty);
            }
            if self.at_punct("->") {
                self.pos += 1;
                match self.parse_type() {
                    Some(t) => children.push(t),
                    None => self.stats.type_fallback += 1,
                }
            }
        }

        // `test "name" for [ (field: value), … ] { … }`：参数化用例（docs/stdlib/std/test.md）。
        //
        // 行列表**只在这里**有语法地位：`(a: 1)` 本身仍不是合法表达式（记录只有具名
        // 实参 / Map 字面量两种写法），所以不去扩通用表达式语法，只把 test 头这一处收下。
        // 落成 `List`（每条 `(…)` 是一个 `Map`，字段名用 `DotName` 承载）——节点种类
        // 全部复用既有的，63 项下降计划表因此不需要新变体。
        if kind == NodeKind::Test && self.text_at(start) == "test" && self.at_word("for") {
            let for_at = self.pos;
            self.pos += 1;
            self.skip_newlines();
            if self.at_punct("[") {
                children.push(self.parse_test_rows(for_at));
            }
            // 不是列表（`for rows { … }`）时不认这条语法：`for` 一词已经吃掉，
            // 下面照旧按头顶令牌跳过——与改动前的行为一致。
        }

        let mut depth = 0i32;
        while !self.at_eof() {
            let here = self.kind();
            if depth <= 0 && (self.at_word("implements") || self.at_word("extends")) {
                let relation = if self.text() == "implements" {
                    NodeKind::Implements
                } else {
                    NodeKind::Extends
                };
                let rel_start = self.pos;
                self.pos += 1;
                let mut members = Vec::new();
                loop {
                    self.skip_newlines();
                    match self.parse_type() {
                        Some(t) => members.push(t),
                        None => break,
                    }
                    if self.at_punct(",") {
                        self.pos += 1;
                        continue;
                    }
                    break;
                }
                let mut rel = self.node(relation, rel_start);
                rel.children = members;
                children.push(rel);
                continue;
            }
            if here == TokenKind::Punct {
                match self.text() {
                    "(" | "[" => depth += 1,
                    ")" | "]" => depth -= 1,
                    "=>" if depth <= 0 => {
                        self.pos += 1;
                        if let Some(e) = self.try_parse_expr() {
                            children.push(e);
                        }
                        break;
                    }
                    "{" if depth <= 0 => {
                        let body = if kind == NodeKind::View {
                            self.parse_view_body()
                        } else if matches!(
                            kind,
                            NodeKind::Record | NodeKind::Class | NodeKind::Interface
                        ) {
                            self.parse_type_body()
                        } else {
                            self.parse_block()
                        };
                        children.push(body);
                        break;
                    }
                    _ => {}
                }
            } else if here == TokenKind::Newline && depth <= 0 {
                break;
            }
            self.pos += 1;
        }
        let mut node = self.node(kind, start);
        node.children = children;
        node.text = name;
        node
    }

    /// extern fn … / export fn …（ADR 0043 D1）。
    ///
    /// 返回 None 表示「这个位置不是边界声明」——调用方必须原样退回既有路径
    /// （extern / export 作为普通标识符参与表达式）。
    ///
    /// 这里只做**语法结构**上的事：吃掉修饰符、把声明按普通 fn 解析、补上修饰符
    /// 节点，再检查「该有体 / 不该有体」。签名与类型的闭集校验在 check::ffi_errors
    /// （E-FFI-SIGNATURE / E-FFI-TYPE / E-FFI-NAME / E-FFI-DUP），那要用到类型名与
    /// 声明表，不是解析器能判的。
    fn parse_ffi_decl(&mut self, start: usize, modifier: &str) -> Option<Node> {
        let keyword_at = self.pos + 1;
        if !matches!(self.text_at(keyword_at), "fn" | "function") {
            // extern class Foo / export record R 这类：修饰符用在了别的声明上。
            // 只在「下一个词是一个声明关键字」时报这条；否则保持「它是普通标识符」，
            // 交给既有的表达式路径 / 兜底去判。
            if BLOCK_KEYWORDS.contains(&self.text_at(keyword_at)) {
                let next = self.text_at(keyword_at).to_string();
                let message = format!(
                    "{modifier} 只能修饰 fn：边界声明写成 {modifier} fn 名字(…参数…) -> 类型（ADR 0043 D1），不能修饰 {next}"
                );
                self.diag_code_at(self.pos, CODE_FFI_SIGNATURE, message);
            }
            return None;
        }
        // 吃掉修饰符：parse_block_stmt 从 fn 开始，走的仍是普通函数那条路。
        self.pos += 1;
        let mut node = self.parse_block_stmt(start, NodeKind::Fn);
        let marker = Node {
            kind: NodeKind::Decorator,
            start,
            end: (start + 1).min(self.tokens.len()),
            text: Some(modifier.to_string()),
            children: Vec::new(),
        };
        node.children.insert(0, marker);
        let has_body = fn_has_body(&node);
        match modifier == MODIFIER_EXPORT {
            // extern 声明的是宿主提供的函数：函数体只能写在宿主侧。
            false if has_body => {
                let message = "extern fn 不能写函数体：它声明的是宿主提供的函数，实现写在宿主侧（ADR 0043 D1）";
                self.diag_code_at(start, CODE_FFI_BODY, message);
            }
            // export 导出的是这个函数自己的实现，没有体就没有可导出的东西。
            true if !has_body => {
                let message = "export fn 必须写函数体：导出的是这个函数自己的实现（ADR 0043 D1）";
                self.diag_code_at(start, CODE_FFI_BODY, message);
            }
            _ => {}
        }
        Some(node)
    }

    /// 形参列表：解析到匹配的 ) 为止，返回 Param 节点。
    fn parse_params_until_rparen(&mut self) -> Vec<Node> {
        let mut params = Vec::new();
        self.pos += 1; // '('
        loop {
            self.skip_newlines();
            if self.at_eof() {
                self.diag("形参列表未闭合");
                break;
            }
            if self.at_punct(")") {
                self.pos += 1;
                break;
            }
            let param_start = self.pos;
            let name = if self.kind() == TokenKind::Ident || self.kind() == TokenKind::Backtick {
                let n = self.text().to_string();
                self.pos += 1;
                n
            } else {
                String::new()
            };
            let mut children = Vec::new();
            if self.at_punct(":") {
                self.pos += 1; // ':'
                let ty_start = self.pos;
                let parsed_ty = self.parse_type();
                if parsed_ty.is_none() {
                    self.stats.type_fallback += 1;
                    self.pos = ty_start;
                    // 回退重同步：走到**形参列表这一层**的 "," / ")" 才停。
                    //
                    // 这里以前是「先调整深度、再判断是否 , / )」，于是嵌套括号
                    // （元组标注 (Integer, Text)、List<(A, B)> 这类形态）的
                    // **内层 )** 就已经把深度降回 0，循环停在内层 ) 上：
                    // 形参循环随即把这个 ) 当成列表结束吃掉并 break，紧跟着的
                    // -> Integer 再也没人认领（tupleann 报的连带缺陷——
                    // 形参元组标注让返回类型凭空消失）。
                    // 现在先判「深度 0 处的 , / )」，再调整深度，这才对应
                    // 「停在外层列表的分隔符上」。
                    let mut depth = 0i32;
                    while !self.at_eof() && self.kind() != TokenKind::Newline {
                        if depth <= 0 && (self.at_punct(",") || self.at_punct(")")) {
                            break;
                        }
                        if self.at_punct("(") || self.at_punct("[") || self.at_punct("<") {
                            depth += 1;
                        } else if self.at_punct(")") || self.at_punct("]") || self.at_punct(">") {
                            depth = (depth - 1).max(0);
                        }
                        self.pos += 1;
                    }
                }
                match parsed_ty {
                    Some(t) => children.push(t),
                    None => {
                        let text = self.src
                            [self.tokens[ty_start].start..self.tokens[self.pos.saturating_sub(1)].end]
                            .to_string();
                        children.push(Node {
                            kind: NodeKind::Type,
                            start: ty_start,
                            end: self.pos,
                            text: Some(text),
                            children: Vec::new(),
                        });
                    }
                }
            }
            if self.at_punct("=") {
                self.pos += 1;
                if let Some(expr) = self.try_parse_expr() {
                    let end = expr.end;
                    children.push(Node {
                        kind: NodeKind::DefaultValue,
                        start: param_start,
                        end,
                        text: None,
                        children: vec![expr],
                    });
                }
            }
            params.push(Node {
                kind: NodeKind::Param,
                start: param_start,
                end: self.pos,
                text: Some(name),
                children,
            });
            self.skip_newlines();
            if self.at_punct(",") {
                self.pos += 1;
                continue;
            }
            if self.at_punct(")") {
                self.pos += 1;
                break;
            }
            break;
        }
        params
    }

    /// record / class / interface 的体：字段与方法混排。
    fn parse_type_body(&mut self) -> Node {
        let start = self.pos;
        self.pos += 1; // '{'
        let mut children = Vec::new();
        loop {
            self.skip_newlines();
            if self.at_eof() {
                self.diag("类型体未闭合");
                break;
            }
            if self.at_punct("}") {
                self.pos += 1;
                break;
            }
            let before = self.pos;
            let first = self.text();
            let node = if BLOCK_KEYWORDS.contains(&first)
                || matches!(first, "for" | "while" | "if" | "switch")
                || self.call_shape_followed_by_block()
            {
                self.parse_stmt()
            } else {
                self.parse_field().or_else(|| self.parse_stmt())
            };
            if let Some(n) = node {
                children.push(n);
            }
            if self.pos == before {
                self.diag("类型体解析无法推进");
                self.pos += 1;
            }
        }
        Node {
            kind: NodeKind::Block,
            start,
            end: self.pos,
            text: Some("type-body".into()),
            children,
        }
    }

    /// 字段声明：可选 @decorator、name、可选 : Type、可选 = default。
    fn parse_field(&mut self) -> Option<Node> {
        let start = self.pos;
        while self.at_punct("@") {
            self.pos += 1;
            if self.kind() == TokenKind::Ident {
                self.pos += 1;
            }
        }
        if self.kind() != TokenKind::Ident && self.kind() != TokenKind::Backtick {
            self.pos = start;
            return None;
        }
        let name = self.text().to_string();
        self.pos += 1;
        if !self.at_punct(":") {
            self.pos = start;
            return None;
        }
        self.pos += 1; // ':'
        let ty_start = self.pos;
        let parsed = self.parse_type();
        if parsed.is_none() {
            self.stats.type_fallback += 1;
            self.pos = ty_start;
            let mut depth = 0i32;
            while !self.at_eof() && self.kind() != TokenKind::Newline {
                if self.at_punct("(") || self.at_punct("[") || self.at_punct("<") {
                    depth += 1;
                } else if self.at_punct(")") || self.at_punct("]") || self.at_punct(">") {
                    depth -= 1;
                }
                if depth <= 0 && self.at_punct("=") {
                    break;
                }
                self.pos += 1;
            }
        }
        let mut children = Vec::new();
        match parsed {
            Some(t) => children.push(t),
            None => {
                if self.pos > ty_start {
                    let text = self.src
                        [self.tokens[ty_start].start..self.tokens[self.pos.saturating_sub(1)].end]
                        .to_string();
                    children.push(Node {
                        kind: NodeKind::Type,
                        start: ty_start,
                        end: self.pos,
                        text: Some(text),
                        children: Vec::new(),
                    });
                }
            }
        }
        if self.at_punct("=") {
            self.pos += 1;
            if let Some(expr) = self.try_parse_expr_allow_then() {
                children.push(expr);
            }
        }
        Some(Node {
            kind: NodeKind::Field,
            start,
            end: self.pos,
            text: Some(name),
            children,
        })
    }

    fn parse_control(&mut self, start: usize, keyword: &str) -> Node {
        if keyword == "for" {
            return self.parse_for(start);
        }
        let kind = match keyword {
            "for" => NodeKind::For, "while" => NodeKind::While,
            "if" => NodeKind::If, _ => NodeKind::Switch,
        };
        self.pos += 1;
        let mut children = Vec::new();

        if kind == NodeKind::Switch {
            if let Some(s) = self.try_parse_expr() { children.push(s); }
            self.skip_newlines();
            if self.at_punct("{") { children.push(self.parse_switch_body()); }
            else { self.consume_expression_until_line_end(); }
            let mut node = self.node(kind, start);
            node.children = children;
            return node;
        }

        if matches!(kind, NodeKind::If | NodeKind::While) {
            // 条件里禁用表达式层 then（见 0028「二·补」的禁用上下文）。
            if let Some(c) = self.try_parse_expr_no_then() { children.push(c); }
            self.skip_newlines();
            if kind == NodeKind::If && self.at_word("then") {
                self.pos += 1;
                if let Some(t) = self.try_parse_expr() { children.push(t); }
                self.skip_newlines();
                if self.at_word("else") {
                    self.pos += 1;
                    if let Some(e) = self.try_parse_expr() { children.push(e); }
                }
                let mut node = self.node(kind, start);
                node.children = children;
                return node;
            }
            if self.at_punct("{") {
                children.push(self.parse_block());
            } else if kind == NodeKind::While && !self.at_stmt_end() {
                if let Some(stmt) = self.parse_stmt() {
                    children.push(stmt);
                }
            }
            if kind == NodeKind::If {
                let save = self.pos;
                self.skip_newlines();
                if self.at_word("else") {
                    self.pos += 1;
                    self.skip_newlines();
                    if self.at_punct("{") {
                        children.push(self.parse_block());
                    } else if self.at_word("if") {
                        // `else if …`：`if` 是**语句**（`NodeKind::If`）不是表达式，
                        // 落到下面的 `try_parse_expr` 会被吃掉半截、剩下的 `} else {` 变成
                        // 「不支持的语法」。这里回到语句层递归，AST 里第三子就是内层 If
                        // （**不展开成 `else { if … }`**：那会让 `format --write` 改写用户代码形状）。
                        // dangling-else 由内层自己处理：它的 `else` 分支已经吃进去了。
                        if let Some(inner) = self.parse_stmt() {
                            // 只有条件、没有分支体（`else if a` / `else if a\n}`）：
                            // 这种 If 在求值时直接落空，等于**静默跳过**分支，必须报出来。
                            if inner.children.len() < 2 {
                                // 定位到这个残缺 if 的 `if` 关键字（`inner.start` 是 token 下标）。
                                // 不指向 `inner.end`：那里常常已经越过换行，落到下一行的 `}` 上。
                                let t = &self.tokens[inner.start.min(self.tokens.len() - 1)];
                                self.diags.push(Diag {
                                    start: t.start,
                                    end: t.end,
                                    code: CODE_SYNTAX,
                                    message: "else if 缺少分支体（需要 { … } 或 then 后的语句）".into(),
                                });
                            }
                            children.push(inner);
                        }
                    } else if let Some(e) = self.try_parse_expr() {
                        children.push(e);
                    }
                } else { self.pos = save; }
            }
            let mut node = self.node(kind, start);
            node.children = children;
            return node;
        }

        self.consume_expression_until_line_end();
        let mut node = self.node(kind, start);
        node.children = children;
        node
    }

    fn parse_for(&mut self, start: usize) -> Node {
        // 标记形式：for(i) => stmt
        if self.text_at(self.pos + 1) == "(" {
            let mut depth = 0i32;
            let mut i = self.pos + 1;
            while i < self.tokens.len() {
                match self.text_at(i) {
                    "(" => depth += 1,
                    ")" => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            if self.text_at(i + 1) == "=>" {
                let target = self.src[self.tokens[self.pos + 2].start
                    ..self.tokens[i.saturating_sub(1)].end]
                    .to_string();
                self.pos = i + 2;
                self.skip_newlines();
                let body = match self.parse_stmt() {
                    Some(n) => n,
                    None => {
                        self.stats.for_opaque += 1;
                        self.stats.for_opaque_at.get_or_insert(start);
                        self.consume_expression_until_line_end();
                        self.node(NodeKind::ExprStmt, self.pos)
                    }
                };
                let end = body.end;
                return Node {
                    kind: NodeKind::ForMarker,
                    start,
                    end,
                    text: Some(target),
                    children: vec![body],
                };
            }
        }

        let mut children = Vec::new();
        loop {
            if !self.at_word("for") {
                break;
            }
            let clause_start = self.pos;
            self.pos += 1;

            let pat_start = self.pos;
            let mut bindings = Vec::new();
            let parenthesized = self.at_punct("(");
            if parenthesized {
                self.pos += 1;
            }
            loop {
                self.skip_newlines();
                if parenthesized && self.at_punct(")") {
                    self.pos += 1;
                    break;
                }
                if self.kind() == TokenKind::Ident || self.kind() == TokenKind::Backtick {
                    let b_start = self.pos;
                    let name = self.text().to_string();
                    self.pos += 1;
                    bindings.push(Node {
                        kind: NodeKind::Name,
                        start: b_start,
                        end: self.pos,
                        text: Some(name),
                        children: Vec::new(),
                    });
                } else {
                    break;
                }
                if self.at_punct(",") {
                    self.pos += 1;
                    continue;
                }
                if parenthesized && self.at_punct(")") {
                    self.pos += 1;
                }
                break;
            }
            if bindings.is_empty() {
                // 挂在 `for` 关键字上：此刻解析已吃到行尾，`self.pos` 指向 EOF。
                self.diag_at(start, "for 子句缺少绑定模式");
                self.stats.for_opaque += 1;
                self.stats.for_opaque_at.get_or_insert(start);
                break;
            }
            let pattern = Node {
                kind: NodeKind::Pattern,
                start: pat_start,
                end: self.pos,
                text: None,
                children: bindings,
            };

            if self.at_word("in") {
                self.pos += 1;
            } else {
                self.diag("for 子句缺少 in");
                self.stats.for_opaque += 1;
                self.stats.for_opaque_at.get_or_insert(start);
                break;
            }
            self.skip_newlines();
            let iterable = match self.try_parse_expr() {
                Some(e) => e,
                None => {
                    self.diag("for 的迭代表达式无法解析");
                    self.stats.for_opaque += 1;
                    self.stats.for_opaque_at.get_or_insert(start);
                    self.consume_expression_until_line_end();
                    break;
                }
            };
            let mut clause_end = iterable.end;
            let mut clause_children = vec![pattern, iterable];
            if self.at_word("with") {
                let part_start = self.pos;
                self.pos += 1;
                match self.try_parse_expr() {
                    Some(count) => {
                        // `parts` 是 `timeout:` 的**前置条件**：D6 的形态是
                        // `with N parts timeout: …`，缺一个都不算分区头。
                        let saw_parts = self.at_word("parts");
                        if saw_parts {
                            self.pos += 1;
                        }
                        clause_end = count.end;
                        let mut partition_children = vec![count];
                        // 0031 D6：`parts` 之后可选的 `timeout: <Duration 表达式>`。
                        //
                        // `timeout` 保持**上下文词**地位（与 `parts` 一样），**不进关键字表**：
                        // 它今天已经是 `Request.timeout` 的字段名，0003:32 不允许升成关键字。
                        // 所以只在「紧跟 `parts`、且下一个记号恰好是 `:`」这一处按文本识别，
                        // 字段名 `x.timeout` / 命名实参 `timeout:` 完全不受影响。
                        if saw_parts
                            && self.at_word("timeout")
                            && self.kind_at(self.pos + 1) == TokenKind::Punct
                            && self.text_at(self.pos + 1) == ":"
                        {
                            let timeout_start = self.pos;
                            // 吃掉 `timeout` 与它后面的冒号
                            self.pos += 2;
                            // 紧随其后的这些记号不可能是 Duration 表达式的开头：
                            // `{` 若交给 `try_parse_expr` 会被当成 Map 字面量，最终只报出
                            // 「多余的 }」——那种诊断指不回 `timeout:`，等于没说清楚。
                            // （换行**不在**这份名单里：`timeout:` 的值可以写在下一行，
                            //  try_parse_expr 自己会跳过换行。）
                            let nowhere_to_go = self.at_eof()
                                || matches!(self.text(), "{" | "}" | ")" | "]" | "," | ";");
                            let parsed = if nowhere_to_go {
                                None
                            } else {
                                self.try_parse_expr()
                            };
                            match parsed {
                                Some(timeout) => {
                                    clause_end = timeout.end;
                                    partition_children.push(timeout);
                                }
                                None => {
                                    // 缺表达式必须明确报，不能退化成「/N 个分区、无预算」
                                    self.diag_at(
                                        timeout_start,
                                        "timeout: 之后缺少 Duration 表达式（见 0031 D6）",
                                    );
                                    self.stats.for_opaque += 1;
                                    self.stats.for_opaque_at.get_or_insert(start);
                                }
                            }
                        }
                        clause_children.push(Node {
                            kind: NodeKind::Partition,
                            start: part_start,
                            end: self.pos,
                            text: None,
                            children: partition_children,
                        });
                    }
                    None => {
                        self.diag("with 之后缺少分区数");
                        self.stats.for_opaque += 1;
                        self.stats.for_opaque_at.get_or_insert(start);
                    }
                }
            }
            children.push(Node {
                kind: NodeKind::ForClause,
                start: clause_start,
                end: clause_end,
                text: None,
                children: clause_children,
            });
            self.skip_newlines();
            if self.at_word("for") {
                continue;
            }
            break;
        }

        self.skip_newlines();
        if self.at_punct("{") {
            children.push(self.parse_block());
        } else if !self.at_stmt_end() {
            // 单语句循环体（无花括号）
            if let Some(stmt) = self.parse_stmt() {
                children.push(stmt);
            }
        }

        Node {
            kind: NodeKind::For,
            start,
            end: self.pos,
            text: None,
            children,
        }
    }

    /// namespace / using：关键字后跟点分名字，如 app.models.user。
    fn parse_dotted_clause(&mut self, start: usize, kind: NodeKind) -> Node {
        self.pos += 1; // 关键字
        let mut node = self.node(kind, start);
        self.skip_newlines();
        let mut segments: Vec<String> = Vec::new();
        if self.kind() == TokenKind::Ident || self.kind() == TokenKind::Backtick {
            segments.push(self.text().to_string());
            self.pos += 1;
            while self.at_punct(".") {
                self.pos += 1;
                if self.kind() == TokenKind::Ident || self.kind() == TokenKind::Backtick {
                    segments.push(self.text().to_string());
                    self.pos += 1;
                } else {
                    self.diag("点分名字的段不能为空");
                    break;
                }
            }
        } else {
            self.diag("namespace / using 缺少名字");
        }
        if !segments.is_empty() {
            node.text = Some(segments.join("."));
        }
        node.end = self.pos;
        node
    }

    fn parse_import(&mut self, start: usize) -> Node {
        self.pos += 1; // import
        let mut children = Vec::new();
        if self.at_punct("{") {
            self.pos += 1;
            loop {
                self.skip_newlines();
                if self.at_eof() || self.at_punct("}") {
                    if self.at_punct("}") {
                        self.pos += 1;
                    }
                    break;
                }
                if self.kind() == TokenKind::Ident {
                    let b_start = self.pos;
                    let mut bound = self.text().to_string();
                    self.pos += 1;
                    if self.at_word("as") && self.kind_at(self.pos + 1) == TokenKind::Ident {
                        bound = self.text_at(self.pos + 1).to_string();
                        self.pos += 2;
                    }
                    children.push(Node {
                        kind: NodeKind::ImportBinding,
                        start: b_start,
                        end: self.pos,
                        text: Some(bound),
                        children: Vec::new(),
                    });
                } else {
                    self.pos += 1;
                }
                if self.at_punct(",") {
                    self.pos += 1;
                    continue;
                }
            }
            self.consume_line();
        } else {
            let mut last_segment: Option<String> = None;
            while !self.at_eof() && self.kind() != TokenKind::Newline {
                if self.at_word("show") || self.at_word("hide") {
                    let mode = self.text().to_string();
                    self.pos += 1;
                    let mut picked: Vec<String> = Vec::new();
                    loop {
                        if self.kind() == TokenKind::Ident {
                            picked.push(self.text().to_string());
                            self.pos += 1;
                            if self.at_punct(",") {
                                self.pos += 1;
                                continue;
                            }
                        }
                        break;
                    }
                    children.push(Node {
                        kind: NodeKind::ImportBinding,
                        start,
                        end: self.pos,
                        text: Some(format!("{mode} {}", picked.join(","))),
                        children: Vec::new(),
                    });
                    last_segment = None;
                    continue;
                }
                if self.kind() == TokenKind::Ident {
                    last_segment = Some(self.text().to_string());
                }
                if self.at_word("as") && self.kind_at(self.pos + 1) == TokenKind::Ident {
                    let b_start = self.pos + 1;
                    let bound = self.text_at(b_start).to_string();
                    self.pos += 2;
                    children.push(Node {
                        kind: NodeKind::ImportBinding,
                        start: b_start,
                        end: self.pos,
                        text: Some(bound),
                        children: Vec::new(),
                    });
                    last_segment = None;
                    continue;
                }
                self.pos += 1;
            }
            if let Some(bound) = last_segment {
                children.push(Node {
                    kind: NodeKind::ImportBinding,
                    start,
                    end: self.pos,
                    text: Some(bound),
                    children: Vec::new(),
                });
            }
        }
        let mut node = self.node(NodeKind::Import, start);
        node.children = children;
        // 记录模块路径，供模块解析与诊断使用
        let begin = self.tokens.get(start).map(|t| t.start).unwrap_or(0);
        let finish = self
            .tokens
            .get(self.pos.saturating_sub(1))
            .map(|t| t.end)
            .unwrap_or(begin)
            .min(self.src.len());
        let raw = self.src[begin..finish].to_string();
        let rest = raw.strip_prefix("import").unwrap_or(&raw).trim();
        let path = match rest.find(" from ") {
            Some(index) => rest[index + 6..].trim().to_string(),
            None => rest.split(" as ").next().unwrap_or(rest).trim().to_string(),
        };
        if !path.is_empty() {
            node.text = Some(path);
        }
        node
    }

    /// 类型表达式：Name[.Name]* [<Args>] ['?' ] ['with' Decorator, ...]
    fn parse_type(&mut self) -> Option<Node> {
        if !self.enter_depth() {
            return None;
        }
        let out = self.parse_type_inner();
        self.leave_depth();
        out
    }

    fn parse_type_inner(&mut self) -> Option<Node> {
        self.skip_newlines();
        let start = self.pos;
        // 类型位置的元组 `(A, B)`（见 0004「元组」）：**能解析、能检查**，但 build 侧
        // 仍然不支持元组值（`ir_to_c 尚未支持值：Tuple`），那一块是独立的一步。
        //
        // 落成 `NodeKind::Type` + `text: None` + 元素类型子节点：与 `List<T>` / `Map<K, V>`
        // 同形（同一个节点种类、同样「children 是实参」），但**没有名字**。
        // 「Type 节点没有 text」在整个仓库里只有一个含义：这是元组类型——
        // 所有消费者都必须走 [`is_tuple_type`] 这一个判据，不要各自 `text.is_none()`。
        // 这样 `symbols` / `eval` / `lower` 里「哪些节点算类型注解」的既有清单
        // 不必新增一档：元组类型天然被它们当成类型节点（不会当成值去求值）。
        let mut node = if self.at_punct("(") {
            self.parse_tuple_type()?
        } else {
            self.parse_type_primary()?
        };
        while self.at_punct("?") {
            self.pos += 1;
            node = Node {
                kind: NodeKind::TypeNullable,
                start,
                end: self.pos,
                text: None,
                children: vec![node],
            };
        }
        if self.at_word("with") {
            self.pos += 1;
            let mut children = vec![node];
            loop {
                self.skip_newlines();
                let d_start = self.pos;
                let text = match self.kind() {
                    TokenKind::Ident | TokenKind::Number => {
                        let t = self.text().to_string();
                        self.pos += 1;
                        t
                    }
                    _ => break,
                };
                children.push(Node {
                    kind: NodeKind::Decorator,
                    start: d_start,
                    end: self.pos,
                    text: Some(text),
                    children: Vec::new(),
                });
                if self.at_punct(",") {
                    self.pos += 1;
                    continue;
                }
                break;
            }
            node = Node {
                kind: NodeKind::DecoratedType,
                start,
                end: self.pos,
                text: None,
                children,
            };
        }
        Some(node)
    }

    /// 类型位置的元组 `(A, B[, C])`（见 0004「元组」）。
    ///
    /// 形状与元组值保持一致：
    /// - 两个及以上元素 → 元组类型节点（`Type`，`text: None`，children 是元素类型）；
    /// - **单元素 `(A,)` 是分组**，不是单元素元组——值侧的 `(1,)` 同样被解析成
    ///   内层表达式（见 `(` 表达式分支里 `items.len() == 1` 的返回）。两侧一致
    ///   比「更完整」重要：语言里没有单元素元组这个东西；
    /// - 空元组 `()` 保留（值侧的 `()` 是零元素元组），children 为空。
    ///
    /// 元素不是类型时（`(1)`）：吃掉整段 `( ... )` 后返回 `None`，交给调用方
    /// 按「类型标注退回原文区间」的既有口径记 `type_fallback`，外层结构不碎。
    fn parse_tuple_type(&mut self) -> Option<Node> {
        let start = self.pos;
        self.pos += 1; // '('
        let mut items = Vec::new();
        loop {
            self.skip_newlines();
            if self.at_eof() {
                self.diag("元组类型未闭合：缺少 `)`");
                return None;
            }
            if self.at_punct(")") {
                self.pos += 1;
                break;
            }
            match self.parse_type() {
                Some(ty) => items.push(ty),
                None => {
                    self.skip_unclosed_type_group();
                    return None;
                }
            }
            self.skip_newlines();
            if self.at_punct(",") {
                self.pos += 1;
                continue;
            }
            if self.at_punct(")") {
                self.pos += 1;
            }
            break;
        }
        let end = self.pos;
        if items.len() == 1 {
            // `(A,)` / `(A)` 是分组：不扩宽内层类型的 start/end——
            // 类型节点的 start 是「类型名所在 token」，各消费者（符号表、跳转、重命名）
            // 都按它取名字，指向 `(` 会把括号当成类型名。
            return items.pop();
        }
        Some(Node {
            kind: NodeKind::Type,
            start,
            end,
            text: None,
            children: items,
        })
    }

    /// 从当前位置吃到配对的 `)`（含），用于「括号组里的内容不是类型」的退路。
    fn skip_unclosed_type_group(&mut self) {
        let mut depth = 1i32;
        while !self.at_eof() && self.kind() != TokenKind::Newline {
            match self.text() {
                "(" => depth += 1,
                ")" => {
                    depth -= 1;
                    self.pos += 1;
                    if depth <= 0 {
                        break;
                    }
                    continue;
                }
                _ => {}
            }
            self.pos += 1;
        }
    }

    fn parse_type_primary(&mut self) -> Option<Node> {
        let start = self.pos;
        if self.kind() != TokenKind::Ident {
            return None;
        }
        let mut name = self.text().to_string();
        self.pos += 1;
        while self.at_punct(".") && self.kind_at(self.pos + 1) == TokenKind::Ident {
            name.push('.');
            name.push_str(self.text_at(self.pos + 1));
            self.pos += 2;
        }
        let mut children = Vec::new();
        if self.at_punct("<") {
            self.pos += 1;
            loop {
                self.skip_newlines();
                // 收尾：`>`，或者是 `>>` 里借出来的那一个（见 eat_type_gt）
                if self.eat_type_gt() {
                    break;
                }
                match self.parse_type() {
                    Some(t) => children.push(t),
                    None => break,
                }
                self.skip_newlines();
                if self.at_punct(",") {
                    self.pos += 1;
                    continue;
                }
                // 不是 `,`：只有闭合尖括号才继续，否则保持原来的「就地收尾」
                self.eat_type_gt();
                break;
            }
        }
        Some(Node {
            kind: NodeKind::Type,
            start,
            end: self.pos,
            text: Some(name),
            children,
        })
    }

    fn parse_type_alias(&mut self, start: usize) -> Node {
        self.pos += 1; // type
        // 别名本身要**记下来**：`type Action = Attack | Defend` 的 `Action` 是一个
        // 真正的类型名，下游要用它。`lsp.rs` 的 `type_alias_name` 早就在读
        // `UnionType.text`，而这里一直没填——大纲里的 union 别名因此没有名字；
        // `lower` 也要靠它把 `Attack` 认成「哪一个 union 的变体」。
        let mut alias = None;
        if self.kind() == TokenKind::Ident {
            alias = Some(self.text().to_string());
            self.pos += 1; // 别名
        }
        let mut children = Vec::new();
        if self.at_punct("=") {
            self.pos += 1;
            let mut members = Vec::new();
            loop {
                self.skip_newlines();
                match self.parse_type() {
                    Some(t) => members.push(t),
                    None => break,
                }
                if self.at_punct("|") {
                    self.pos += 1;
                    continue;
                }
                break;
            }
            if members.len() == 1 {
                children.push(members.remove(0));
            } else if !members.is_empty() {
                children.push(Node {
                    kind: NodeKind::UnionType,
                    start,
                    end: self.pos,
                    // 别名挂在这里（而不是 TypeAlias 上）：`lsp::type_alias_name`
                    // 已经从 `UnionType` 读它，语义上「这个并集类型叫什么」。
                    text: alias,
                    children: members,
                });
            }
        }
        self.consume_expression_until_line_end();
        let mut node = self.node(NodeKind::TypeAlias, start);
        node.children = children;
        node
    }

    fn parse_with(&mut self, start: usize) -> Node {
        self.pos += 1;
        let mut children = Vec::new();
        if let Some(e) = self.try_parse_expr() {
            children.push(e);
        }
        self.skip_newlines();
        if self.at_punct("{") {
            children.push(self.parse_block());
        } else {
            self.consume_expression_until_line_end();
        }
        let mut node = self.node(NodeKind::With, start);
        node.children = children;
        node
    }

    fn parse_expect(&mut self, start: usize) -> Node {
        self.pos += 1;
        if self.kind() == TokenKind::Ident {
            self.pos += 1;
        }
        self.skip_newlines();
        let mut children = Vec::new();
        if self.at_punct("{") {
            children.push(self.parse_block());
        } else {
            self.consume_expression_until_line_end();
        }
        let mut node = self.node(NodeKind::Expect, start);
        node.children = children;
        node
    }

    fn parse_override(&mut self, start: usize) -> Node {
        self.pos += 1;
        self.parse_block_stmt(start, NodeKind::Fn)
    }

    fn parse_on_fail(&mut self, start: usize) -> Node {
        self.pos += 2;
        if self.at_punct("(") {
            let mut depth = 0i32;
            while !self.at_eof() {
                match self.text() {
                    "(" => depth += 1,
                    ")" => {
                        depth -= 1;
                        if depth == 0 {
                            self.pos += 1;
                            break;
                        }
                    }
                    _ => {}
                }
                self.pos += 1;
            }
        }
        if self.at_punct("=>") {
            self.pos += 1;
        }
        self.skip_newlines();
        let mut children = Vec::new();
        if self.at_punct("{") {
            children.push(self.parse_block());
        } else {
            self.consume_expression_until_line_end();
        }
        let mut node = self.node(NodeKind::OnFail, start);
        node.children = children;
        node
    }

    /// view 体：每条是"关键字 + 参数"的声明式行，可带一个子块。
    fn parse_view_body(&mut self) -> Node {
        let start = self.pos;
        self.pos += 1;
        let mut children = Vec::new();
        loop {
            self.skip_newlines();
            if self.at_eof() {
                self.diag("view 体未闭合");
                break;
            }
            if self.at_punct("}") {
                self.pos += 1;
                break;
            }
            let item_start = self.pos;
            let mut depth = 0i32;
            let mut nested = None;
            while !self.at_eof() {
                let here = self.kind();
                if here == TokenKind::Punct {
                    match self.text() {
                        "(" | "[" => depth += 1,
                        ")" | "]" => depth -= 1,
                        "{" if depth <= 0 => {
                            nested = Some(self.parse_view_body());
                            break;
                        }
                        _ => {}
                    }
                }
                if here == TokenKind::Newline && depth <= 0 {
                    break;
                }
                self.pos += 1;
            }
            let end = nested.as_ref().map(|n| n.end).unwrap_or(self.pos);
            if self.pos == item_start {
                self.diag("view 体解析无法推进");
                self.pos += 1;
                continue;
            }
            let mut node = Node {
                kind: NodeKind::ViewItem,
                start: item_start,
                end,
                text: None,
                children: Vec::new(),
            };
            if let Some(n) = nested {
                node.children.push(n);
            }
            children.push(node);
        }
        Node {
            kind: NodeKind::Block,
            start,
            end: self.pos,
            text: Some("view-body".into()),
            children,
        }
    }

    /// 模式：`_` / 字面量 / 名字 / 元组 / 变体调用。
    fn parse_pattern(&mut self) -> Option<Node> {
        if !self.enter_depth() {
            return None;
        }
        let was_in_pattern = self.in_pattern;
        self.in_pattern = true;
        let result = self.parse_pattern_inner();
        self.in_pattern = was_in_pattern;
        self.leave_depth();
        result
    }

    fn parse_pattern_inner(&mut self) -> Option<Node> {
        let save = self.pos;
        self.skip_newlines();
        if self.at_word("_") {
            let start = self.pos;
            self.pos += 1;
            return Some(Node { kind: NodeKind::Wildcard, start, end: self.pos, text: None, children: Vec::new() });
        }
        if self.at_punct("(") {
            let start = self.pos;
            self.pos += 1;
            let mut items = Vec::new();
            loop {
                self.skip_newlines();
                if self.at_eof() || self.at_punct(")") {
                    if self.at_punct(")") {
                        self.pos += 1;
                    }
                    break;
                }
                match self.parse_pattern() {
                    Some(node) => items.push(node),
                    None => break,
                }
                self.skip_newlines();
                if self.at_punct(",") {
                    self.pos += 1;
                    continue;
                }
                if self.at_punct(")") {
                    self.pos += 1;
                }
                break;
            }
            return Some(Node { kind: NodeKind::Tuple, start, end: self.pos, text: None, children: items });
        }
        match self.try_parse_expr() {
            Some(node) => Some(node),
            None => {
                self.pos = save;
                None
            }
        }
    }

    fn parse_switch_body(&mut self) -> Node {
        let start = self.pos;
        self.pos += 1;
        let mut children = Vec::new();
        loop {
            self.skip_newlines();
            while self.at_punct(",") {
                self.pos += 1;
                self.skip_newlines();
            }
            if self.at_eof() {
                self.diag("switch 分支未闭合");
                break;
            }
            if self.at_punct("}") {
                self.pos += 1;
                break;
            }

            // 一个分支可以有多个逗号分隔的模式。
            // 模式是单行语法：期间禁止后缀链跨换行续接（否则下一行 `.post => …`
            // 会被吞进上一行，见 no_newline_chain 的说明）。
            let pat_start = self.pos;
            let mut patterns = Vec::new();
            let saved_no_chain = self.no_newline_chain;
            self.no_newline_chain = true;
            loop {
                match self.parse_pattern() {
                    Some(p) => patterns.push(p),
                    None => break,
                }
                let save = self.pos;
                self.skip_newlines();
                if self.at_punct(",") {
                    self.pos += 1;
                    continue;
                }
                self.pos = save;
                break;
            }
            self.no_newline_chain = saved_no_chain;
            if patterns.is_empty() {
                // 回退：直接扫到 =>
                while !self.at_eof() && !self.at_punct("=>") && self.kind() != TokenKind::Newline {
                    self.pos += 1;
                }
            } else {
                // 多模式可以分行写：箭头允许落在下一行（后缀链不跨行，箭头本身可以）。
                self.skip_newlines();
            }
            if !self.at_punct("=>") {
                self.diag("switch 分支缺少 =>");
                self.consume_expression_until_line_end();
                continue;
            }
            let pat_end = self.pos;
            self.pos += 1; // =>
            self.skip_newlines();
            let body_node = if self.at_punct("{") {
                self.parse_block()
            } else {
                // 表达式体同样是单行语法：不能把下一行的 `.name` 续成成员链。
                let saved_no_chain = self.no_newline_chain;
                self.no_newline_chain = true;
                let parsed = self.try_parse_expr();
                self.no_newline_chain = saved_no_chain;
                match parsed {
                    Some(e) => e,
                    None => {
                        self.consume_expression_until_line_end();
                        continue;
                    }
                }
            };
            let end = body_node.end;
            children.push(Node {
                kind: NodeKind::Binary,
                start: pat_start,
                end,
                text: Some("=>".into()),
                children: vec![
                    Node {
                        kind: NodeKind::Pattern,
                        start: pat_start,
                        end: pat_end,
                        text: None,
                        children: patterns,
                    },
                    body_node,
                ],
            });
        }
        Node {
            kind: NodeKind::Block,
            start,
            end: self.pos,
            text: Some("switch".into()),
            children,
        }
    }

    fn parse_block(&mut self) -> Node {
        let start = self.pos;
        self.pos += 1;
        let mut children = Vec::new();
        loop {
            self.skip_newlines();
            if self.at_eof() { self.diag("块未闭合：缺少 }"); break; }
            if self.at_punct("}") { self.pos += 1; break; }
            let before = self.pos;
            match self.parse_stmt() {
                Some(node) => {
                    children.push(node);
                    if self.pos == before { self.diag("解析无法推进"); self.pos += 1; }
                }
                None => break,
            }
        }
        Node { kind: NodeKind::Block, start, end: self.pos, text: None, children }
    }

    fn consume_expression_until_line_end(&mut self) {
        let mut depth = 0i32;
        while !self.at_eof() {
            let here = self.kind();
            if here == TokenKind::Newline {
                if depth > 0 { self.pos += 1; continue; }
                let mut look = self.pos + 1;
                while self.kind_at(look) == TokenKind::Newline { look += 1; }
                let next = self.text_at(look);
                if next == "." || next == "|>" { self.pos = look; continue; }
                break;
            }
            if here == TokenKind::Punct {
                match self.text() {
                    "(" | "[" | "{" => depth += 1,
                    ")" | "]" | "}" => { if depth == 0 { break; } depth -= 1; }
                    _ => {}
                }
            }
            self.pos += 1;
        }
        if depth > 0 { self.diag("括号未闭合"); }
    }

    fn at_stmt_end(&self) -> bool {
        match self.kind() {
            TokenKind::Newline | TokenKind::Eof => true,
            TokenKind::Punct => self.text() == "}" || self.text() == ";",
            _ => false,
        }
    }

    fn consume_line(&mut self) {
        while !self.at_eof() && self.kind() != TokenKind::Newline { self.pos += 1; }
        self.skip_newlines();
    }

    /// 语句开头「像声明、其实拼错的关键字」的诊断（`fnn main() { … }` / `clas Foo { … }`）。
    ///
    /// 判据要**同时**满足三条，缺一不可：
    ///
    /// 1. 首词是小写开头的标识符，既不是关键字、也不是合法的小写类型别名
    ///    （`int` / `string` / `list` 之类出现在类型位置是**正确**的，见
    ///    `overload::type_of_name`）；
    /// 2. 后面紧跟「一个标识符 +（可选的实参表）+ `{` / `=>`」——声明头的基本形状；
    /// 3. 首词与某个关键字的编辑距离 ≤ 2（拼写提示的门槛）。
    ///
    /// 三条合起来把普通表达式语句挡在外面：`foo()`、`x + 1`、`xs.map(f)` 在第 1 或
    /// 第 2 条就不成立；`form(x)` 这种「用户自己的名字 + 调用」也过不了形状要求
    /// （`form` 后面是 `(` 而不是标识符）。
    ///
    /// 为什么要**单独**报，而不是等它自然失败：
    ///
    /// - `fnn main() { … }` 会被 [`Self::looks_like_type_first_fn`] 当成「返回类型 fnn 的
    ///   函数」收下，树完全正常、lint 零诊断，`run` 还会真的把 `main` 跑起来；
    /// - `clas Foo { … }` 退化成表达式语句兜底（`E-STMT-UNSUPPORTED`）：`check` / `run`
    ///   会拒绝，但文案是「这里还不支持的语法」，用户看不出自己少打了一个 `s`。
    fn misspelled_keyword(&self) -> Option<Diag> {
        if self.kind() != TokenKind::Ident {
            return None;
        }
        let word = self.text();
        if is_keyword(word) || is_lowercase_type_alias(word) {
            return None;
        }
        if !word.chars().next().is_some_and(|c| c.is_ascii_lowercase()) {
            return None;
        }
        // 第 2 条：`Word Name …`
        if self.kind_at(self.pos + 1) != TokenKind::Ident {
            return None;
        }
        let after_name = self.pos + 2;
        let body = if self.text_at(after_name) == "(" {
            self.matching_rparen(after_name)?
        } else {
            after_name
        };
        if !matches!(self.text_at(body), "{" | "=>") {
            return None;
        }
        // 第 3 条：离某个关键字足够近。
        let suggestion = nearest_keyword(word, 2)?;
        let token = self.tokens.get(self.pos)?;
        Some(Diag {
            start: token.start,
            end: token.end,
            code: CODE_UNKNOWN_KEYWORD,
            message: format!("`{word}` 不是关键字：这里看起来是要写声明。是不是想写 `{suggestion}`？"),
        })
    }

    /// 与 `open`（指向 `(`）配对的 `)` **之后**那个下标。越界或撞到 EOF 返回 None。
    fn matching_rparen(&self, open: usize) -> Option<usize> {
        let mut depth = 0i32;
        let mut i = open;
        while i < self.tokens.len() {
            match self.text_at(i) {
                "(" => depth += 1,
                ")" => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i + 1);
                    }
                }
                _ => {}
            }
            if self.kind_at(i) == TokenKind::Eof {
                return None;
            }
            i += 1;
        }
        None
    }

    /// 类型前置函数声明：Type FnName(params) 后接 { 或 =>（ADR 0039 的姊妹条目见 0028）。
    ///
    /// 判据分三段，**每一段都必须成立**：
    ///
    /// 1. 当前位置能按**类型语法**吃掉一整段类型——语法与 `parse_type` 同一份
    ///    （`Name[.Name]*[<Args>][?][with …]`）。所以 `List<Integer>` /
    ///    `Map<Text, Integer>` / `Text?` / `a.b.C` 都算，而 `Map` 泛型里的 `,`
    ///    只可能是**类型实参的分隔符**，不是声明的分隔符；
    /// 2. 类型之后紧跟**一个标识符**（函数名）与 `(`；
    /// 3. 与那个 `(` 匹配的 `)` 之后是 `{` 或 `=>`——一眼就是声明体，不是表达式语句。
    ///
    /// 为什么不再用「首字母大写」：那只认 `Ident Ident (`，`List<Integer>` 与 `Text?`
    /// 全漏（解释器拒执行、新 C 静默输出 0）。也不能反过来放宽成「任何 PascalCase 开头」：
    /// 那会把 `record R {` 一起当成函数。第 3 条天然把 `record R {` / `class C …`
    /// 这类**声明**挡在外面（它们后面是 `{` 而不是「名字 + `(`」），
    /// 再加上「首 token 不能是关键字」，判据不靠猜命名风格。
    fn looks_like_type_first_fn(&self) -> bool {
        if self.kind() != TokenKind::Ident {
            return false;
        }
        // 声明 / 语句关键字一律不是类型名（`record R { … }` 即使在更早的分支漏掉，
        // 也会在这里被挡住，而不是被当成「类型 record + 名字 R」）。
        if BLOCK_KEYWORDS.contains(&self.text()) || OTHER_KEYWORDS.contains(&self.text()) {
            return false;
        }
        let Some(after_type) = self.scan_type_at(self.pos, 0) else {
            return false;
        };
        if self.kind_at(after_type) != TokenKind::Ident || self.text_at(after_type + 1) != "(" {
            return false;
        }
        let mut depth = 0i32;
        let mut i = after_type + 1;
        while i < self.tokens.len() {
            match self.text_at(i) {
                "(" => depth += 1,
                ")" => {
                    depth -= 1;
                    if depth == 0 {
                        i += 1;
                        break;
                    }
                }
                _ => {}
            }
            if self.kind_at(i) == TokenKind::Eof {
                return false;
            }
            i += 1;
        }
        matches!(self.text_at(i), "{" | "=>")
    }

    /// 从 `i` 起按 `parse_type` 的语法**只看不走**地扫一段类型，返回类型结束后的下标。
    ///
    /// 这里是 `parse_type_inner` / `parse_type_primary` 的只读镜像：现实中它们必须
    /// 覆盖同一批写法，所以两边都有测试盯着（`scan_type_at_matches_parse_type`）。
    /// 不改 `self.pos`：调用方（`parse_stmt_inner`）要在「是函数」与「是表达式」之间选，
    /// 试探失败必须一点痕迹都不留。
    ///
    /// 不跨行：前置返回类型按约定写在同一行；跨行会让 `Foo` 单独一行、下一行
    /// `bar(…)` 被误连成声明，而被拒的写法只会落回「表达式解析失败 → 明确报错」。
    fn scan_type_at(&self, i: usize, depth: usize) -> Option<usize> {
        // `pending` 在顶层是 0：内层从 `>>` / `>>>` 里「借」走的闭合数记在这里，
        // 扫完之后还有剩余就是多写了闭合尖括号（`List<Integer>>`），判据拒绝。
        let mut pending = 0u32;
        let end = self.scan_type_body(i, depth, &mut pending)?;
        (pending == 0).then_some(end)
    }

    fn scan_type_body(&self, i: usize, depth: usize, pending: &mut u32) -> Option<usize> {
        if depth > 32 || self.kind_at(i) != TokenKind::Ident {
            return None;
        }
        // 声明 / 语句关键字不能当类型名（与 looks_like_type_first_fn 同一道闸）。
        if BLOCK_KEYWORDS.contains(&self.text_at(i)) || OTHER_KEYWORDS.contains(&self.text_at(i)) {
            return None;
        }
        let mut i = i + 1;
        // 限定名：a.b.C（与 parse_type_primary 的点分循环一致）
        while self.text_at(i) == "." && self.kind_at(i + 1) == TokenKind::Ident {
            i += 2;
        }
        // 泛型实参：<T, U>
        if self.text_at(i) == "<" {
            i += 1;
            loop {
                // 闭合：优先用内层从 `>>` 里借走的那一个，其次才吃一个 `>` 记号。
                if *pending > 0 {
                    *pending -= 1;
                    break;
                }
                let here = self.text_at(i);
                if here == ">" {
                    i += 1;
                    break;
                }
                // `>>` / `>>>` 是**一个**记号（词法器把位运算符整体切出来）：
                // 本层用掉一个，其余留给外层。parse_type 那边是静默跳过，这里必须
                // 记账——否则 `List<Map<Text, Integer?>>` 的下一 token 是 `>>`，
                // 前置判据会误判成「不是类型」。
                if !here.is_empty() && here.chars().all(|c| c == '>') {
                    *pending += here.chars().count() as u32 - 1;
                    i += 1;
                    break;
                }
                i = self.scan_type_body(i, depth + 1, pending)?;
                if self.text_at(i) == "," {
                    i += 1;
                    continue;
                }
            }
        }
        // 可空：T?（允许叠加，与 parse_type_inner 的 while 一致）
        while self.text_at(i) == "?" {
            i += 1;
        }
        // with 修饰器：with Name, Name
        if self.text_at(i) == "with" && self.kind_at(i) == TokenKind::Ident {
            i += 1;
            loop {
                match self.kind_at(i) {
                    TokenKind::Ident | TokenKind::Number => i += 1,
                    _ => break,
                }
                if self.text_at(i) == "," {
                    i += 1;
                    continue;
                }
                break;
            }
        }
        Some(i)
    }

    fn call_shape_followed_by_block(&self) -> bool {
        if self.kind() != TokenKind::Ident || self.text_at(self.pos + 1) != "(" { return false; }
        let mut depth = 0i32;
        let mut i = self.pos + 1;
        while i < self.tokens.len() {
            match self.text_at(i) {
                "(" => depth += 1,
                ")" => { depth -= 1; if depth == 0 { i += 1; break; } }
                _ => {}
            }
            if self.kind_at(i) == TokenKind::Eof { return false; }
            i += 1;
        }
        self.text_at(i) == "{"
    }

    fn try_parse_expr(&mut self) -> Option<Node> {
        let save_pos = self.pos;
        let save_diags = self.diags.len();
        match self.expr_with_then() {
            Some(node) if self.pos > save_pos && self.diags.len() == save_diags => Some(node),
            _ => { self.pos = save_pos; self.diags.truncate(save_diags); None }
        }
    }

    /// 在「允许表达式层 then」的上下文里解析一条表达式。
    ///
    /// 括号内、下标内、调用实参、声明右侧都走这里；用完立刻恢复标志，不会泄漏给外层。
    fn try_parse_expr_allow_then(&mut self) -> Option<Node> {
        let saved = self.allow_then;
        self.allow_then = true;
        let out = self.try_parse_expr();
        self.allow_then = saved;
        out
    }

    /// 在「禁用表达式层 then」的上下文里解析一条表达式。
    ///
    /// 用于 `if` / `while` / `when` 的**条件**：那里的 `then` 属于条件语法本身，
    /// 不能被顺序求值的 `then` 吞掉（`if a then b` 的 `then` 恒属 `if`）。
    fn try_parse_expr_no_then(&mut self) -> Option<Node> {
        let saved = self.allow_then;
        self.allow_then = false;
        let out = self.try_parse_expr();
        self.allow_then = saved;
        out
    }

    /// 表达式 + 可选的 `then` 链（见 0028「二·补」）。
    ///
    /// `then` 的优先级**低于赋值**：先按常规优先级解析出一整条表达式，再在外层循环接 `then`。
    /// 这样 `a = b then c` 是 `a = b` 再 `then c`，而不是 `a = (b then c)`；
    /// 与语句层 `A then B` 的读法一致，避免同名 token 出现两种优先级。
    fn expr_with_then(&mut self) -> Option<Node> {
        let mut lhs = self.expr(0)?;
        loop {
            if !self.allow_then {
                break;
            }
            let save = self.pos;
            self.skip_newlines();
            if !self.at_word("then") {
                self.pos = save;
                break;
            }
            self.pos += 1;
            self.skip_newlines();
            // 右侧是语句关键字 ⇒ 这是语句层的 `then` 链，交给 parse_stmt 处理。
            if then_rhs_is_statement(self.text()) {
                self.pos = save;
                break;
            }
            let Some(rhs) = self.expr(0) else {
                self.pos = save;
                break;
            };
            let start = lhs.start;
            let end = rhs.end;
            lhs = Node { kind: NodeKind::Then, start, end, text: None, children: vec![lhs, rhs] };
        }
        Some(lhs)
    }

    fn expr(&mut self, min_prec: u8) -> Option<Node> {
        if !self.enter_depth() {
            return None;
        }
        let out = self.expr_inner(min_prec);
        self.leave_depth();
        out
    }

    fn expr_inner(&mut self, min_prec: u8) -> Option<Node> {
        self.skip_newlines();
        let mut lhs = self.unary()?;
        loop {
            if self.depth_exceeded {
                break;
            }
            let save = self.pos;
            self.skip_newlines();
            let Some((op, lprec, rprec, right, used)) = self.peek_binary() else {
                self.pos = save;
                break;
            };
            if lprec < min_prec {
                self.pos = save;
                break;
            }
            let start = lhs.start;
            self.pos += used;
            self.skip_newlines();
            let rhs = self.expr(if right { rprec } else { rprec + 1 })?;
            let end = rhs.end;
            lhs = Node { kind: NodeKind::Binary, start, end, text: Some(op), children: vec![lhs, rhs] };
        }
        Some(lhs)
    }

    fn peek_binary(&self) -> Option<(String, u8, u8, bool, usize)> {
        let k = self.kind();
        let t = self.text();
        let hit = |p: u8, q: u8, r: bool, n: usize| Some((t.to_string(), p, q, r, n));
        match (k, t) {
            (TokenKind::Punct, "=")
            | (TokenKind::Punct, "+=")
            | (TokenKind::Punct, "-=")
            | (TokenKind::Punct, "*=")
            | (TokenKind::Punct, "/=")
            | (TokenKind::Punct, "%=") => hit(0, 0, true, 1),
            (TokenKind::Punct, "|>") => hit(1, 1, false, 1),
            (TokenKind::Ident, "or") => hit(2, 2, false, 1),
            (TokenKind::Ident, "xor") => hit(3, 3, false, 1),
            (TokenKind::Ident, "and") => hit(4, 4, false, 1),
            (TokenKind::Punct, "??") => hit(5, 5, true, 1),
            (TokenKind::Punct, "==") | (TokenKind::Punct, "!=") | (TokenKind::Punct, "<")
            | (TokenKind::Punct, "<=") | (TokenKind::Punct, ">") | (TokenKind::Punct, ">=") => hit(6, 6, false, 1),
            (TokenKind::Punct, "..") | (TokenKind::Punct, "...") => hit(7, 7, false, 1),
            // 位运算比比较更紧：a & b == c 读作 (a & b) == c，避开 C 的那个坑
            (TokenKind::Punct, "|") | (TokenKind::Ident, "bitor") => hit(8, 8, false, 1),
            (TokenKind::Punct, "^") | (TokenKind::Ident, "bitxor") => hit(9, 9, false, 1),
            (TokenKind::Punct, "&") | (TokenKind::Ident, "bitand") => hit(10, 10, false, 1),
            (TokenKind::Punct, "<<") | (TokenKind::Ident, "bitshl") => hit(11, 11, false, 1),
            (TokenKind::Punct, ">>") | (TokenKind::Ident, "bitshr") => hit(11, 11, false, 1),
            (TokenKind::Punct, "+") | (TokenKind::Punct, "-") => hit(12, 12, false, 1),
            (TokenKind::Punct, "*") | (TokenKind::Punct, "/") | (TokenKind::Punct, "%")
            | (TokenKind::Ident, "mod") => hit(13, 13, false, 1),
            (TokenKind::Punct, "**") => hit(14, 14, true, 1),
            (TokenKind::Ident, "is") => {
                if self.text_at(self.pos + 1) == "not" {
                    Some(("is not".into(), 5, 5, false, 2))
                } else {
                    hit(5, 5, false, 1)
                }
            }
            _ => None,
        }
    }

    fn unary(&mut self) -> Option<Node> {
        self.skip_newlines();
        let start = self.pos;
        if self.at_word("assert") || self.at_word("return") {
            let op = self.text().to_string();
            self.pos += 1;
            // return 允许没有操作数（void 函数里的裸 return，见 0016 / 0019）；
            // assert 必须有操作数。
            if op == "return" && self.at_stmt_end() {
                let end = self.pos;
                return Some(Node {
                    kind: NodeKind::Unary,
                    start,
                    end,
                    text: Some(op),
                    children: Vec::new(),
                });
            }
            // assert / return 的作用对象是**整个表达式**，不是紧邻的一元操作数
            let operand = self.expr(0)?;
            let end = operand.end;
            return Some(Node { kind: NodeKind::Unary, start, end, text: Some(op), children: vec![operand] });
        }
        // 0028 §三「算符族 / 完整表」：逻辑族的**符号列是空的**，只有词形
        // `and` / `or` / `xor` / `not`；「符号是别名」只对位运算成立（`~` = `bitnot`）。
        // `!` 因此从来不是语言的一部分。以前这里把它当一元运算符收下，结果是
        // `run` 能跑（eval 里也有一臂 `!`）、下降到 MIR 才报「未知一元运算符 !」——
        // 「解析过了、后端说不知道」是最差的一种：用户以为语法成立。
        // 现在在**解析**这一步就明确拒绝，并顺手指名正确写法。
        if self.at_punct("!") {
            if self.bang_diag.is_none() {
                let t = &self.tokens[self.pos.min(self.tokens.len() - 1)];
                self.bang_diag = Some(Diag {
                    start: t.start,
                    end: t.end,
                    code: CODE_SYNTAX,
                    message: "这个语言用 `not` 表示逻辑取反，没有 `!`".into(),
                });
            }
            self.pos += 1;
            if !self.enter_depth() {
                return None;
            }
            let operand = self.unary();
            self.leave_depth();
            // 仍把操作数交出去：诊断已经记下（run / build / check 据此拒绝），
            // 但语法树保持完整，避免「吞掉表达式」引出一串连锁报错。
            return operand;
        }
        if self.at_punct("-") || self.at_punct("~") || self.at_word("not")
            || self.at_word("bitnot")
        {
            let op = self.text().to_string();
            self.pos += 1;
            // `!!!!…x` 也是一条无界递归：这里才计一层。
            if !self.enter_depth() {
                return None;
            }
            let operand = self.unary();
            self.leave_depth();
            let operand = operand?;
            let end = operand.end;
            return Some(Node { kind: NodeKind::Unary, start, end, text: Some(op), children: vec![operand] });
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Option<Node> {
        let mut node = self.primary()?;
        loop {
            if self.depth_exceeded {
                break;
            }
            let save = self.pos;
            self.skip_newlines();
            if self.no_newline_chain && self.pos != save {
                // switch 分支的模式 / 表达式体是单行语法：换行就是分支边界。
                self.pos = save;
                break;
            }
            // 下标 `[` 必须与接收者在**同一行**：换行之后行首的 `[` 是
            // 一条新的**列表字面量语句**，不是对上一行结果的取下标。
            //
            // 这是「换行与语句边界」的消歧，与 `no_newline_chain` 挡的
            // 「下一行 `.post` 被续成成员链」（0030）是同一类缺陷的另一次发作：
            // `postfix` 无条件 `skip_newlines()` 之后逐个试后缀，而 `[ ` 那一段
            // **没有「本行内」判据**，于是
            //
            //     let xs = [1]
            //     [9]
            //
            // 被读成「对 `[1]` 取下标 9」——`[9]` 这条语句**整个消失**，
            // 程序照常退出 0（两路后端同样静默错值）；空列表那条更糟：
            // `print("hi")\n[]` 造出只有一个子节点的 `Index`，
            // 解释器取 `children[1]` 直接越界 panic。
            //
            // 只拦 `[`、不动 `.`：成员链跨行续接是 0004 明示允许的
            // （`examples/scenarios/*.henosis` 大量依赖），不能一刀切禁止跨行后缀。
            // 同理也不拦 `(`：行首 `(` 在语句位置目前会明确报错（不是静默消失）。
            if self.pos != save && self.at_punct("[") {
                self.pos = save;
                break;
            }
            if self.at_punct("?") {
                let start = node.start;
                self.pos += 1;
                node = Node { kind: NodeKind::Postfix, start, end: self.pos,
                    text: Some("?".into()), children: vec![node] };
                continue;
            }
            if self.at_punct(".") || self.at_punct("?.") {
                if self.kind_at(self.pos + 1) != TokenKind::Ident {
                    self.pos = save;
                    break;
                }
                let op = self.text().to_string();
                let name = self.text_at(self.pos + 1).to_string();
                let start = node.start;
                self.pos += 2;
                let label = if op == "?." { format!("?.{name}") } else { format!(".{name}") };
                node = Node { kind: NodeKind::Member, start, end: self.pos,
                    text: Some(label), children: vec![node] };
                continue;
            }
            if self.at_word("by") && self.text_at(self.pos + 1) == "ref" {
                let start = node.start;
                self.pos += 2;
                node = Node { kind: NodeKind::Postfix, start, end: self.pos,
                    text: Some("by ref".into()), children: vec![node] };
                continue;
            }
            if self.at_punct("(") {
                let start = node.start;
                self.pos += 1;
                let mut args = Vec::new();
                loop {
                    self.skip_newlines();
                    if self.at_eof() {
                        self.pos = save;
                        return Some(node);
                    }
                    if self.at_punct(")") {
                        self.pos += 1;
                        break;
                    }
                    let arg_start = self.pos;
                    let arg_name = if self.kind() == TokenKind::Ident && self.text_at(self.pos + 1) == ":" {
                        let n = self.text().to_string();
                        self.pos += 2;
                        Some(n)
                    } else {
                        None
                    };
                    match self.try_parse_expr_allow_then() {
                        Some(value) => args.push(Node {
                            kind: NodeKind::Param, start: arg_start, end: value.end,
                            text: arg_name, children: vec![value],
                        }),
                        None => {
                            self.pos = save;
                            return Some(node);
                        }
                    }
                    self.skip_newlines();
                    if self.at_punct(",") {
                        self.pos += 1;
                        continue;
                    }
                    if self.at_punct(")") {
                        self.pos += 1;
                    }
                    break;
                }
                let mut children = vec![node];
                children.extend(args);
                node = Node { kind: NodeKind::Call, start, end: self.pos, text: None, children };
                continue;
            }
            if self.at_punct("[") {
                let start = node.start;
                self.pos += 1;
                let index = self.try_parse_expr_allow_then();
                self.skip_newlines();
                if self.at_punct("]") {
                    self.pos += 1;
                }
                let mut children = vec![node];
                if let Some(i) = index {
                    children.push(i);
                }
                node = Node { kind: NodeKind::Index, start, end: self.pos, text: None, children };
                continue;
            }
            self.pos = save;
            break;
        }
        Some(node)
    }

    fn primary(&mut self) -> Option<Node> {
        self.skip_newlines();
        let start = self.pos;
        match self.kind() {
            // 字节串字面量 `b"…"`（ADR 0044 D2）：**原文**存进 text，解码只有一份
            // （`lexer::decode_bytes_literal`）。单独一个 NodeKind 而不是复用 Literal：
            // 两个后端的字面量分类、打印与常量池形状完全不同，混在一起就得靠文本前缀反推。
            TokenKind::BytesStr => {
                self.pos += 1;
                Some(Node {
                    kind: NodeKind::BytesLiteral,
                    start,
                    end: self.pos,
                    text: Some(self.text_at(start).to_string()),
                    children: Vec::new(),
                })
            }
            TokenKind::Number | TokenKind::Str | TokenKind::RawStr | TokenKind::Backtick => {
                let raw = self.kind() == TokenKind::RawStr;
                self.pos += 1;
                let mut text = self.text_at(start).to_string();
                if raw {
                    // 去掉 r###" 与 "###，内部内容原样保留（用 \u{1} 标记避免与普通字符串混淆）
                    let open = text.find('"').unwrap_or(0);
                    let body = text[open + 1..].to_string();
                    let close = body.rfind('"').unwrap_or(body.len());
                    text = format!("\u{1}{}", &body[..close]);
                }
                Some(Node { kind: NodeKind::Literal, start, end: self.pos,
                    text: Some(text), children: Vec::new() })
            }
            TokenKind::Ident => {
                let t = self.text();
                if matches!(t, "true" | "false" | "null") {
                    self.pos += 1;
                    return Some(Node { kind: NodeKind::Literal, start, end: self.pos,
                        text: Some(t.to_string()), children: Vec::new() });
                }
                if t == "quote" && self.text_at(self.pos + 1) == "{" {
                    self.pos += 1;
                    let block = self.parse_block();
                    let end = block.end;
                    return Some(Node { kind: NodeKind::Quote, start, end, text: None, children: vec![block] });
                }
                // comptime { ... } 在表达式位置也成立（见 0026）
                if t == "comptime" && self.text_at(self.pos + 1) == "{" {
                    self.pos += 1;
                    let block = self.parse_block();
                    let end = block.end;
                    return Some(Node { kind: NodeKind::Macro, start, end, text: None, children: vec![block] });
                }
                if t == "if" { return self.parse_if_expr(start); }
                if t == "switch" { return self.parse_switch_expr(start); }
                if self.text_at(self.pos + 1) == "=>" && !self.in_pattern {
                    self.pos += 1;
                    let param = Node { kind: NodeKind::Param, start, end: self.pos,
                        text: Some(t.to_string()), children: Vec::new() };
                    self.pos += 1;
                    let body = self.parse_lambda_body()?;
                    let end = body.end;
                    return Some(Node { kind: NodeKind::Lambda, start, end, text: None,
                        children: vec![param, body] });
                }
                self.pos += 1;
                Some(Node { kind: NodeKind::Name, start, end: self.pos,
                    text: Some(t.to_string()), children: Vec::new() })
            }
            TokenKind::Punct => match self.text() {
                // $name(args)$：宏调用（见 0027）
                "$$" => {
                    self.pos += 1;
                    let inner = self.try_parse_expr()?;
                    if self.text() == "$$" {
                        self.pos += 1;
                    }
                    let end = self.pos;
                    Some(Node {
                        kind: NodeKind::MacroCall,
                        start,
                        end,
                        text: None,
                        children: vec![inner],
                    })
                }
                "@" => {
                    self.pos += 1;
                    while !self.at_eof() {
                        if self.kind() == TokenKind::Ident {
                            self.pos += 1;
                        } else if self.at_punct("/") {
                            self.pos += 1;
                        } else {
                            break;
                        }
                    }
                    Some(Node { kind: NodeKind::ModulePath, start, end: self.pos,
                        text: Some(self.src[self.tokens[start].start..self.tokens[self.pos - 1].end].to_string()),
                        children: Vec::new() })
                }
                "(" => self.parse_paren_or_lambda(start),
                "[" => self.parse_list(start),
                "{" => self.parse_map(start),
                "." => {
                    let name = self.text_at(self.pos + 1).to_string();
                    self.pos += 2;
                    Some(Node { kind: NodeKind::DotName, start, end: self.pos,
                        text: Some(name), children: Vec::new() })
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn parse_paren_or_lambda(&mut self, start: usize) -> Option<Node> {
        let mut depth = 0i32;
        let mut i = self.pos;
        while i < self.tokens.len() {
            match self.text_at(i) {
                "(" => depth += 1,
                ")" => { depth -= 1; if depth == 0 { break; } }
                _ => {}
            }
            i += 1;
        }
        let after = self.text_at(i + 1);
        if after == "=>" || after == "->" {
            // 形参走**函数形参那一份**解析器（见 `parse_lambda_params` 的注释：
            // 类型注解丢失与「靠逗号猜边界」两个缺陷都出在这里）。
            // `parse_params_until_rparen` 自己会吃掉 `(`，所以这里**不要**先推进；
            // 扫描阶段已确认配对 `)` 存在，它不会跑飞。
            let params = self.parse_lambda_params();
            self.pos = i + 1;
            // 返回类型 `-> T` 走**函数返回类型那一份**解析：就是下面这一个
            // `parse_type`（`fn f(...) -> T` 用的是同一个），落节点位置也一致——
            // 形参之后、体之前。
            //
            // 这里原先只是「把 `->` 后面的 token 逐个跳过」，类型注解从不建节点，
            // 于是 `Lambda` 的 AST 里根本没有它：`Closure.ret` 永远是 `Unknown`，
            // 两个后端只能退回「按体尾值推断」那条路（有标注也用不上）。
            // `b8e8a7e` 修的是形参那一半，返回类型这一半当时仍是跳过的。
            let mut annotated_ret = None;
            if self.at_punct("->") {
                self.pos += 1;
                match self.parse_type() {
                    Some(ty) => annotated_ret = Some(ty),
                    None => self.stats.type_fallback += 1,
                }
            }
            if self.at_punct("=>") {
                self.pos += 1;
            }
            let body = self.parse_lambda_body()?;
            let end = body.end;
            let mut children = params;
            // 与 `Fn` 同形：形参、返回类型、体——下游只按「`Param` 之外的 `Type`
            // 子节点」取返回类型，不必区分 `fn` 与 lambda。
            children.extend(annotated_ret);
            children.push(body);
            return Some(Node { kind: NodeKind::Lambda, start, end, text: None, children });
        }
        self.pos += 1;
        let mut items = Vec::new();
        loop {
            self.skip_newlines();
            if self.at_eof() { break; }
            if self.at_punct(")") { self.pos += 1; break; }
            // 括号内允许表达式层 `then`：`(a then b)` 是最常用的显式分组写法。
            match self.try_parse_expr_allow_then() {
                Some(e) => items.push(e),
                None => break,
            }
            self.skip_newlines();
            if self.at_punct(",") { self.pos += 1; continue; }
            if self.at_punct(")") { self.pos += 1; }
            break;
        }
        let end = self.pos;
        if items.len() == 1 {
            let mut inner = items.pop().unwrap();
            inner.start = start;
            inner.end = end;
            return Some(inner);
        }
        Some(Node { kind: NodeKind::Tuple, start, end, text: None, children: items })
    }

    /// lambda 的形参列表：**复用函数形参那一份**（`parse_params_until_rparen`）。
    ///
    /// 这里原先是一个**独立的简化解析器**：只按「`Ident` 且前一个 token 是 `,`」
    /// 判断形参，`: 类型` 部分完全不认。两个后果都是真实的：
    ///
    /// 1. **类型注解丢失**：`let f = (v: Integer?) => v ?? 9` 的 AST 里那个
    ///    `Param v v` **一个子节点都没有**（函数形参同样写法却有 `TypeNullable`）。
    ///    于是 `Lower::type_of_node` 拿到 `Ty::Unknown`，两个后端都落 `hi_int`，
    ///    `f(null)` 静默印 0（解释器 9）。
    /// 2. **边界靠逗号猜**：`(xs: List<A, B>) => xs` 里的 `B` 前面是 `,`，
    ///    被当成第二个形参——泛型参数名跑进形参表。
    ///
    /// 第 2 条正是「判据太松」在解析器层的形态：形参边界是**语法**事实
    /// （顶层逗号分隔），不是「前一个 token 是不是逗号」。
    ///
    /// 为什么是复用而不是给简化版补类型解析：补一份就变成「两份都能解析类型」，
    /// 那正是漂移的温床。`parse_params` 之所以是 `&self`（不需要真解析），
    /// 恰恰说明它不该承担这件事——一旦要解析类型，它就得变成函数形参那一个。
    ///
    /// `self.pos` 在这里指向 `(`，与 `parse_params_until_rparen` 的约定一致。
    fn parse_lambda_params(&mut self) -> Vec<Node> {
        self.parse_params_until_rparen()
    }

    fn parse_lambda_body(&mut self) -> Option<Node> {
        self.skip_newlines();
        if self.at_punct("{") { return Some(self.parse_block()); }
        self.try_parse_expr()
    }

    fn parse_if_expr(&mut self, start: usize) -> Option<Node> {
        self.pos += 1;
        // 条件里禁用表达式层 then：`if a then b else c` 的 then 属于 if。
        let mut children = vec![self.try_parse_expr_no_then()?];
        self.skip_newlines();
        if self.at_word("then") {
            self.pos += 1;
            children.push(self.try_parse_expr()?);
            self.skip_newlines();
            if self.at_word("else") {
                self.pos += 1;
                children.push(self.try_parse_expr()?);
            }
        } else if self.at_punct("{") {
            children.push(self.parse_block());
        } else {
            return None;
        }
        let end = children.last().map(|n| n.end).unwrap_or(self.pos);
        Some(Node { kind: NodeKind::IfExpr, start, end, text: None, children })
    }

    fn parse_switch_expr(&mut self, start: usize) -> Option<Node> {
        self.pos += 1;
        let scrutinee = self.try_parse_expr_no_then()?;
        self.skip_newlines();
        if !self.at_punct("{") { return None; }
        let body = self.parse_switch_body();
        let end = body.end;
        Some(Node { kind: NodeKind::SwitchExpr, start, end, text: None, children: vec![scrutinee, body] })
    }

    fn parse_list(&mut self, start: usize) -> Option<Node> {
        self.pos += 1;
        // 定长空列表：[ ... 长度表达式 ]，等价于 C++ 的 int parent[n] 零初始化
        if self.at_punct("...") {
            self.pos += 1;
            let length = self.try_parse_expr();
            self.skip_newlines();
            if self.at_punct("]") {
                self.pos += 1;
            } else {
                self.diag("定长列表缺少 ]");
            }
            let mut children = Vec::new();
            if let Some(length) = length {
                children.push(length);
            } else {
                self.diag("定长列表缺少长度表达式");
            }
            // 段修饰符（0038）：`filled with v` / `started with [..]` / `ended with [..]`。
            //
            // 三个修饰符**可以任意顺序、可以重复**：它们是一串按书写顺序执行的写入
            // 操作，后写覆盖先写（ADR 0038 第二节）。所以这里只负责按顺序收集
            // 「标签 + 值节点」，由 `lower.rs` / `eval.rs` 按**同一个顺序**取用。
            //
            // 标签存在 `node.text` 里（逗号分隔，与 `children[1..]` 一一对应）：
            // 不新增 NodeKind 变体，避免 check/symbols 那两处不在本次改动范围内的
            // 遍历器被迫同步。children[0] 恒为长度表达式。
            let mut tags: Vec<&'static str> = Vec::new();
            // 结构错误（重复 / 不是列表字面量 / 缺初值）既要报解析诊断，又要让
            // **下降与解释器**拒绝这份 AST：`henosis build` 目前不检查 parse 的
            // diags（那是 main.rs 的事，不在本次改动范围），只检查下降结果。
            let mut structure_error: Option<String> = None;
            loop {
                let tag = match self.text() {
                    "filled" if self.text_at(self.pos + 1) == "with" => "filled",
                    "started" if self.text_at(self.pos + 1) == "with" => "started",
                    "ended" if self.text_at(self.pos + 1) == "with" => "ended",
                    _ => break,
                };
                // 重复修饰符**合法**：每次都是一次独立写入，后者覆盖前者（0038 第二节）。
                self.pos += 2;
                self.skip_newlines();
                if tag == "filled" {
                    // 初值可以是任意表达式（与 0028 一致）。
                    match self.try_parse_expr() {
                        Some(value) => {
                            children.push(value);
                            tags.push("filled");
                        }
                        None => {
                            structure_error.get_or_insert_with(|| {
                                "filled with 缺少初值表达式".to_string()
                            });
                            break;
                        }
                    }
                    continue;
                }
                // started / ended 第一期只接受列表字面量（0038 第三节）：
                // 元素可以是表达式，但整个必须是 `[...]`，这样元素个数编译期已知。
                if !self.at_punct("[") {
                    structure_error.get_or_insert_with(|| {
                        format!("{tag} with 后面必须是列表字面量，例如 {tag} with [1, 2, 3]")
                    });
                    if let Some(value) = self.try_parse_expr() {
                        children.push(value);
                        tags.push(tag);
                    }
                    break;
                }
                let Some(list) = self.parse_list(self.pos) else {
                    structure_error.get_or_insert_with(|| {
                        format!("{tag} with 的列表字面量不完整")
                    });
                    break;
                };
                let list_error = if list.kind != NodeKind::List {
                    Some(format!(
                        "{tag} with 后面必须是列表字面量，不能是 [ ... n ] 这种定长列表"
                    ))
                } else if list.children.iter().any(|child| child.kind == NodeKind::Hole) {
                    Some(format!("{tag} with 的列表里不允许空槽"))
                } else {
                    None
                };
                if let Some(message) = &list_error {
                    structure_error.get_or_insert_with(|| message.clone());
                    children.push(list);
                    tags.push(tag);
                    break;
                }
                children.push(list);
                tags.push(tag);
            }
            let text = if tags.is_empty() && structure_error.is_none() {
                None
            } else {
                let mut text = tags.join(",");
                if let Some(error) = structure_error {
                    // 分隔符之后是结构错误原文：下降 / 解释器读到就先报错。
                    text.push(LIST_FILL_ERROR_SEP);
                    text.push_str(&error);
                }
                Some(text)
            };
            return Some(Node {
                kind: NodeKind::ListFill,
                start,
                end: self.pos,
                text,
                children,
            });
        }
        let mut items = Vec::new();
        let mut just_comma = false;
        loop {
            self.skip_newlines();
            if self.at_eof() { break; }
            if self.at_punct("]") {
                if just_comma {
                    items.push(Node { kind: NodeKind::Hole, start: self.pos, end: self.pos,
                        text: None, children: Vec::new() });
                }
                self.pos += 1;
                break;
            }
            if self.at_punct(",") {
                // 空槽：[ , , ] 表示未初始化位置
                just_comma = true;
                items.push(Node { kind: NodeKind::Hole, start: self.pos, end: self.pos + 1,
                    text: None, children: Vec::new() });
                self.pos += 1;
                continue;
            }
            match self.try_parse_expr() {
                Some(e) => items.push(e),
                None => break,
            }
            self.skip_newlines();
            if self.at_punct(",") { just_comma = true; self.pos += 1; continue; }
            if self.at_punct("]") { self.pos += 1; }
            break;
        }
        Some(Node { kind: NodeKind::List, start, end: self.pos, text: None, children: items })
    }

    fn parse_map(&mut self, start: usize) -> Option<Node> {
        self.pos += 1;
        let mut pairs = Vec::new();
        loop {
            self.skip_newlines();
            if self.at_eof() { break; }
            if self.at_punct("}") { self.pos += 1; break; }
            let before = self.pos;
            let key = self.try_parse_expr();
            self.skip_newlines();
            if !self.at_punct(":") { break; }
            self.pos += 1;
            let value = self.try_parse_expr();
            match (key, value) {
                (Some(k), Some(v)) => {
                    let end = v.end;
                    pairs.push(Node { kind: NodeKind::Binary, start: k.start, end,
                        text: Some(":".into()), children: vec![k, v] });
                }
                _ => break,
            }
            self.skip_newlines();
            if self.at_punct(",") { self.pos += 1; continue; }
            if self.at_punct("}") { self.pos += 1; break; }
            // 换行也能分隔条目；若本轮没有任何进展则强制前进，避免死循环
            if self.pos == before {
                self.pos += 1;
            }
        }
        Some(Node { kind: NodeKind::Map, start, end: self.pos, text: None, children: pairs })
    }

    /// `test "name" for [ (field: value), … ]` 的用例列表（docs/stdlib/std/test.md）。
    ///
    /// 语法只存在于 test 头里：每条是圆括号包着的「字段名: 表达式」列表。落成
    /// `List`（每条一个 `Map`，字段名节点用 `DotName` 承载名字文本）：`eval` 对
    /// `DotName` 求值就是字符串，因此不用为此新增节点种类或改 `Value::Map` 的键规则。
    fn parse_test_rows(&mut self, start: usize) -> Node {
        self.pos += 1; // '['
        let mut rows = Vec::new();
        loop {
            self.skip_newlines();
            if self.at_eof() {
                self.diag("test for 的用例列表未闭合");
                break;
            }
            if self.at_punct("]") {
                self.pos += 1;
                break;
            }
            let before = self.pos;
            if self.at_punct("(") {
                rows.push(self.parse_test_row());
            } else {
                self.diag_at(self.pos, "test for 的每一条必须是 (field: value, …)");
                while !self.at_eof()
                    && self.kind() != TokenKind::Newline
                    && !self.at_punct(",")
                    && !self.at_punct("]")
                {
                    self.pos += 1;
                }
            }
            self.skip_newlines();
            if self.at_punct(",") {
                self.pos += 1;
                continue;
            }
            if self.at_punct("]") {
                self.pos += 1;
                break;
            }
            if self.pos == before {
                self.diag("test for 的用例列表无法推进");
                self.pos += 1;
            }
        }
        Node { kind: NodeKind::List, start, end: self.pos, text: None, children: rows }
    }

    /// `test … for` 列表里的一条记录：`(field: value, …)` → `Map`（子节点是 `:` 的
    /// `Binary`，与 `parse_map` 同形；键是 `DotName`，求值即字段名的字符串）。
    fn parse_test_row(&mut self) -> Node {
        let row_start = self.pos;
        self.pos += 1; // '('
        let mut fields = Vec::new();
        loop {
            self.skip_newlines();
            if self.at_eof() {
                self.diag("test for 的记录未闭合");
                break;
            }
            if self.at_punct(")") {
                self.pos += 1;
                break;
            }
            let field_at = self.pos;
            if !matches!(self.kind(), TokenKind::Ident | TokenKind::Backtick) {
                self.diag_at(field_at, "test for 的记录字段名必须是标识符");
                break;
            }
            let field = self.text().to_string();
            self.pos += 1;
            if !self.at_punct(":") {
                self.diag_at(field_at, "test for 的记录字段缺少 ':'");
                break;
            }
            self.pos += 1; // ':'
            let Some(value) = self.try_parse_expr() else {
                self.diag_at(field_at, "test for 的记录字段缺少值表达式");
                break;
            };
            // 键用 DotName：求值就是字段名的字符串，且不进入 `symbols::resolve` 的
            // Name 统计（`tests/snapshots/resolution.txt` 因此不因这条语法变化）。
            let key = Node {
                kind: NodeKind::DotName,
                start: field_at,
                end: field_at + 1,
                text: Some(field),
                children: Vec::new(),
            };
            let end = value.end;
            fields.push(Node {
                kind: NodeKind::Binary,
                start: field_at,
                end,
                text: Some(":".into()),
                children: vec![key, value],
            });
            self.skip_newlines();
            if self.at_punct(",") {
                self.pos += 1;
                continue;
            }
            if self.at_punct(")") {
                self.pos += 1;
                break;
            }
            self.diag_at(field_at, "test for 的记录字段之间缺少 ','");
            break;
        }
        Node {
            kind: NodeKind::Map,
            start: row_start,
            end: self.pos,
            text: None,
            children: fields,
        }
    }
}

fn kind_for(keyword: &str) -> NodeKind {
    match keyword {
        "fn" | "function" => NodeKind::Fn,
        "class" => NodeKind::Class,
        "record" => NodeKind::Record,
        "interface" => NodeKind::Interface,
        "extend" => NodeKind::Extend,
        "test" | "snapshot" => NodeKind::Test,
        "macro" | "comptime" => NodeKind::Macro,
        "decoration-set" => NodeKind::DecorationSet,
        "view" => NodeKind::View,
        "transaction" => NodeKind::Transaction,
        _ => NodeKind::ExprStmt,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expr_of(source: &str) -> Node {
        let src = format!("let x = {source}\n");
        let r = parse(&src);
        assert!(r.diags.is_empty(), "diags: {:?}", r.diags);
        r.root.children[0].children[0].clone()
    }

    fn render(node: &Node) -> String {
        match (&node.text, node.children.len()) {
            (Some(t), 2) => format!("({} {} {})", t, render(&node.children[0]), render(&node.children[1])),
            (Some(t), 1) => format!("({} {})", t, render(&node.children[0])),
            (Some(t), 0) => t.clone(),
            (None, _) => format!(
                "{}({})",
                node.kind.as_str(),
                node.children.iter().map(render).collect::<Vec<_>>().join(" ")
            ),
            (Some(t), _) => format!(
                "{}({})",
                t,
                node.children.iter().map(render).collect::<Vec<_>>().join(" ")
            ),
        }
    }

    #[test]
    fn mul_binds_tighter_than_add() {
        assert_eq!(render(&expr_of("2 * 3 + 4")), "(+ (* 2 3) 4)");
    }

    #[test]
    fn power_is_right_associative() {
        assert_eq!(render(&expr_of("2 ** 3 ** 2")), "(** 2 (** 3 2))");
    }

    #[test]
    fn pipe_is_lowest() {
        assert_eq!(render(&expr_of("a |> b or c")), "(|> a (or b c))");
        assert_eq!(render(&expr_of("a |> f + 1")), "(|> a (+ f 1))");
    }

    #[test]
    fn pipe_is_left_associative() {
        assert_eq!(render(&expr_of("a |> f |> g")), "(|> (|> a f) g)");
        assert_eq!(render(&expr_of("a |> f |> g |> h")), "(|> (|> (|> a f) g) h)");
    }

    #[test]
    fn coalesce_binds_tighter_than_or() {
        assert_eq!(render(&expr_of("x ?? y or z")), "(or (?? x y) z)");
    }

    #[test]
    fn unary_binds_tighter_than_binary() {
        assert_eq!(render(&expr_of("-a * b")), "(* (- a) b)");
    }

    #[test]
    fn range_and_comparison() {
        assert_eq!(render(&expr_of("1...9")), "(... 1 9)");
        assert_eq!(render(&expr_of("a is not null")), "(is not a null)");
    }

    #[test]
    fn postfix_chain() {
        assert_eq!(render(&expr_of("a.b?.c")), "(?.c (.b a))");
    }

    #[test]
    fn call_with_named_args() {
        assert_eq!(render(&expr_of("add(a: 1, b: 2)")), "Call(add (a 1) (b 2))");
    }

    #[test]
    fn lambda_parses() {
        let node = expr_of("(a, b) => a + b");
        assert_eq!(node.kind, NodeKind::Lambda);
        assert_eq!(node.children.len(), 3);
    }

    /// `-> T` 必须建节点，且与 `Fn` 同形（形参 → 返回类型 → 体）。
    ///
    /// 缺陷背景：这里原先只是「把 `->` 后面的 token 逐个跳过」，返回类型从不建
    /// 节点——`henosis parse` 的 AST 里 `Lambda` 一个 `Type` 子节点都没有，
    /// 于是 `Closure.ret` 永远是 `Unknown`，两个后端只能退回「按体尾值推断」。
    /// `b8e8a7e` 修的是形参那一半，返回类型这一半当时仍是跳过的。
    #[test]
    fn lambda_return_type_is_parsed() {
        let node = expr_of("(x: Integer) -> Integer { x * 2 }");
        assert_eq!(node.kind, NodeKind::Lambda);
        // 形参的类型挂在 `Param` 下，所以 `Lambda` 的直接 `Type` 子节点只该有一个。
        let types: Vec<&Node> = node
            .children
            .iter()
            .filter(|c| matches!(c.kind, NodeKind::Type | NodeKind::TypeNullable))
            .collect();
        assert_eq!(types.len(), 1, "返回类型应当正好一个 Type 子节点");
        assert_eq!(types[0].text.as_deref(), Some("Integer"));
        // 位置与 `fn f(...) -> T { ... }` 一致：体之前的最后一个 children。
        assert_eq!(node.children.last().map(|c| c.kind), Some(NodeKind::Block));
        assert_eq!(
            node.children[node.children.len() - 2].kind,
            NodeKind::Type,
            "返回类型必须落在体之前"
        );
    }

    /// 可空返回类型 `-> Text?` 与函数那边是同一条 `parse_type`（`TypeNullable` 包一层）。
    #[test]
    fn lambda_nullable_return_type_is_parsed() {
        let node = expr_of("(x: Integer) -> Text? { x }");
        let ty = node
            .children
            .iter()
            .find(|c| c.kind == NodeKind::TypeNullable)
            .expect("`-> Text?` 应当落成 TypeNullable");
        assert_eq!(ty.children[0].kind, NodeKind::Type);
        assert_eq!(ty.children[0].text.as_deref(), Some("Text"));
    }

    /// 无返回标注时**不多长出一个** Type 子节点：`(a, b) => a + b` 仍是 形参 + 体。
    #[test]
    fn lambda_without_return_type_keeps_ast_shape() {
        let node = expr_of("(a, b) => a + b");
        assert_eq!(node.children.len(), 3);
        assert!(!node
            .children
            .iter()
            .any(|c| matches!(c.kind, NodeKind::Type | NodeKind::TypeNullable)));
    }

    // ---- 元组（0004「元组」）----

    #[test]
    fn tuple_expression_becomes_a_tuple_node() {
        let node = expr_of("(1, 2)");
        assert_eq!(node.kind, NodeKind::Tuple);
        assert_eq!(node.children.len(), 2);
        assert_eq!(render(&node), "Tuple(1 2)");
        // 嵌套元组逐层都是 Tuple
        let node = expr_of("(1, (2, 3))");
        assert_eq!(node.kind, NodeKind::Tuple);
        assert_eq!(node.children[1].kind, NodeKind::Tuple);
    }

    /// 语句级的 `(1, 2)` 是元组表达式语句，不能落进「整行吞掉」的兜底：
    /// 兜底产物会被 run 拒执行（tree 里也只剩一个空 ExprStmt）。
    #[test]
    fn statement_level_tuple_is_not_fallback() {
        let r = parse("(1, 2)
");
        assert_eq!(r.stats.exprstmt_fallback, 0);
        let stmt = &r.root.children[0];
        assert_eq!(stmt.kind, NodeKind::ExprStmt);
        assert_eq!(stmt.children[0].kind, NodeKind::Tuple);
    }

    /// 解构声明：名字收在 Pattern → Tuple 里，Decl.text 保持 None。
    #[test]
    fn destructuring_declaration_keeps_names_in_a_pattern() {
        let r = parse("var (a, b) = (1, 2)
");
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        let decl = &r.root.children[0];
        assert_eq!(decl.kind, NodeKind::Decl);
        assert!(decl.text.is_none(), "{:?}", decl.text);
        let pattern = &decl.children[0];
        assert_eq!(pattern.kind, NodeKind::Pattern);
        assert_eq!(pattern.children[0].kind, NodeKind::Tuple);
        assert_eq!(pattern.children[0].children.len(), 2);
        assert_eq!(decl.children[1].kind, NodeKind::Tuple);
    }

    /// 定长列表 / 解构的类型标注：解构那一半仍然明确拒绝（元组类型这一半已支持）。
    #[test]
    fn destructuring_type_annotation_is_still_rejected_with_a_diag() {
        let r = parse("let (a, b): (Integer, Integer) = (1, 2)
");
        assert!(
            r.diags
                .iter()
                .any(|d| d.message.contains("元组解构的显式类型标注尚未支持")),
            "{:?}",
            r.diags
        );
    }

    /// `!` 从来不是语言的一部分（0028 §三：逻辑族只有词形 `and` / `or` / `xor` / `not`，
    /// 符号别名只给位运算）。必须在**解析**阶段明确拒绝，而不是「解析过了、下降到 MIR
    /// 才报未知一元运算符」——后者会让用户以为语法成立。
    #[test]
    fn bang_is_rejected_at_parse_time_and_points_to_not() {
        let r = parse("print(!true)
");
        let diag = r
            .diags
            .iter()
            .find(|d| d.message.contains("not"))
            .unwrap_or_else(|| panic!("应为 ! 报一条指向 not 的诊断：{:?}", r.diags));
        assert!(diag.message.contains("没有"), "{}", diag.message);
        // `!=` 是独立的两字符记号，不受影响。
        let r = parse("print(1 != 2)
");
        assert!(r.diags.is_empty(), "{:?}", r.diags);
    }

    /// 类型位置认元组 `(A, B)`：与 `List<T>` / `Map<K, V>` 同形（Type + 元素子节点），
    /// 但 `text` 为 None —— 这就是「元组类型」的唯一判据。
    #[test]
    fn tuple_type_annotation_becomes_a_type_node() {
        let r = parse("fn pair() -> (Integer, Text) => (1, \"a\")
");
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        assert_eq!(r.stats.type_fallback, 0);
        let ret = r.root.children[0]
            .children
            .iter()
            .find(|c| is_tuple_type(c))
            .expect("返回类型应落成元组类型节点");
        assert_eq!(ret.kind, NodeKind::Type);
        assert_eq!(ret.children.len(), 2);
        assert_eq!(ret.children[0].text.as_deref(), Some("Integer"));
        assert_eq!(ret.children[1].text.as_deref(), Some("Text"));
        // 嵌套：`((A, B), C)` 逐层都是元组类型
        let r = parse("let t: ((Integer, Text), Boolean) = ((1, \"a\"), true)
");
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        let ty = &r.root.children[0].children[0];
        assert!(is_tuple_type(ty));
        assert!(is_tuple_type(&ty.children[0]));
        assert_eq!(ty.children[1].text.as_deref(), Some("Boolean"));
    }

    /// 单元素 / 空元组：与**元组值**的现状一致。
    ///
    /// 值侧 `(1,)` 是分组（`items.len() == 1` 时返回内层表达式），类型侧
    /// `(A,)` 因此也只是分组；`()` 两侧都保留（零元素）。
    #[test]
    fn single_element_tuple_type_is_a_group_and_empty_stays() {
        let r = parse("let t: (Integer,) = 1
");
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        assert_eq!(r.stats.type_fallback, 0);
        let ty = &r.root.children[0].children[0];
        assert_eq!(ty.kind, NodeKind::Type);
        assert_eq!(ty.text.as_deref(), Some("Integer"));
        assert!(!is_tuple_type(ty), "单元素是分组，不是单元素元组");

        let r = parse("let u: () = ()
");
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        assert_eq!(r.stats.type_fallback, 0);
        let ty = &r.root.children[0].children[0];
        assert!(is_tuple_type(ty));
        assert!(ty.children.is_empty());
    }

    /// 形参元组标注**不再**触发回退重同步：紧跟的 `-> Integer` 仍落在 Fn 上。
    ///
    /// 这是 tupleann 报的那条连带缺陷：回退重同步曾停在元组自己的 `)` 上，
    /// 外层把这个 `)` 当成形参列表结束，丢掉 `-> Integer`。
    #[test]
    fn tuple_parameter_annotation_keeps_the_return_annotation() {
        let r = parse("fn f(p: (Integer, Text)) -> Integer => 0
");
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        assert_eq!(r.stats.type_fallback, 0);
        let f = &r.root.children[0];
        let ret = f
            .children
            .iter()
            .rev()
            .find(|c| matches!(c.kind, NodeKind::Type | NodeKind::TypeNullable))
            .expect("返回类型标注必须还在");
        assert_eq!(ret.text.as_deref(), Some("Integer"));
        let param = f.children.iter().find(|c| c.kind == NodeKind::Param).unwrap();
        assert!(is_tuple_type(&param.children[0]));
    }

    /// 回退重同步（类型真的解析不出来时）也要停在外层 `)` 上，而不是内层。
    #[test]
    fn unparsable_parameter_type_with_parens_keeps_the_return_annotation() {
        let r = parse("fn f(p: (1)) -> Integer => 0
");
        let f = &r.root.children[0];
        let ret = f
            .children
            .iter()
            .rev()
            .find(|c| c.kind == NodeKind::Type)
            .expect("回退重同步不能把返回类型一起吃掉");
        assert_eq!(ret.text.as_deref(), Some("Integer"));
    }

    // ---- 解析兜底的位置（task-104）----

    /// `let x: Integer =` 是**不完整语法**：`decl_fallback` 记了数，但树形上完全正常。
    ///
    /// 这条钉住 `first_opaque` 与 `Stats` 的关系：树形判据看不见它（名字、类型子节点都在），
    /// 所以消费者的语法门只能读 `first_parse_gap`（计数 + 位置）。
    #[test]
    fn incomplete_decl_keeps_its_structure_but_is_recorded_as_a_gap() {
        let src = "let x: Integer =\n";
        let r = parse(src);
        assert!(r.diags.is_empty(), "它不是 diag：{:?}", r.diags);
        assert_eq!(r.stats.decl_fallback, 1);
        assert_eq!(r.stats.decl_fallback_at, Some(0));
        // 树形判据看不见：名字与类型子节点都在，只有初值缺了
        assert_eq!(r.root.children[0].kind, NodeKind::Decl);
        assert_eq!(r.root.children[0].text.as_deref(), Some("x"));
        assert_eq!(r.root.children[0].children.len(), 1);
        assert!(
            first_opaque(src, &r).is_none(),
            "first_opaque 的判据覆盖不到这一类"
        );
        let gap = first_parse_gap(src, &r).expect("兜底位置必须能定位");
        assert_eq!(gap.token, 0);
        assert_eq!(gap.line, 1);
        assert_eq!(gap.message, GAP_DECL);
        assert_eq!(gap.text, "let x: Integer =");
    }

    /// 定位必须落在**声明所在的行**，不是文首、也不是「下一个记号」。
    #[test]
    fn incomplete_decl_gap_points_at_the_right_line() {
        let src = "\n\nlet x: Integer =\n";
        let r = parse(src);
        let gap = first_parse_gap(src, &r).unwrap();
        assert_eq!(gap.line, 3);
    }

    /// 合法写法不许被误报：`let x: Integer`（有类型、没初值）与
    /// 「有 `=` 但右边是空的」不是一回事。
    #[test]
    fn decl_without_initializer_is_not_a_gap() {
        for src in [
            "let x: Integer\n",
            "let x: Integer = 1\n",
            "var y: Integer\ny = 2\n",
        ] {
            let r = parse(src);
            assert_eq!(r.stats.decl_fallback, 0, "{src:?}");
            assert!(first_parse_gap(src, &r).is_none(), "{src:?} 被误判成兜底");
        }
    }

    /// 表达式语句兜底：树形与计数两条路都命中，`parse_gaps` 去重后只剩一条。
    #[test]
    fn exprstmt_fallback_is_one_gap() {
        let src = "1 +\n";
        let r = parse(src);
        assert_eq!(r.stats.exprstmt_fallback, 1);
        assert!(first_opaque(src, &r).is_some(), "这一类树形判据本来就看得见");
        let gaps = parse_gaps(src, &r);
        assert_eq!(gaps.len(), 1, "{gaps:?}");
        assert_eq!(gaps[0].line, 1);
        assert_eq!(gaps[0].message, GAP_EXPRSTMT);
    }

    /// `for` 头兜底：`for` 一行本身就有 diag，位置照样要能定位
    /// （语法门只在没有 diag 时才报兜底，这里单测定位这一半）。
    #[test]
    fn for_header_fallback_is_a_gap() {
        let src = "for\n";
        let r = parse(src);
        assert_eq!(r.stats.for_opaque, 1);
        assert!(!r.diags.is_empty(), "for 子句缺模式本来就有 diag");
        let gap = first_parse_gap(src, &r).expect("兜底位置必须能定位");
        assert_eq!(gap.line, 1);
        assert_eq!(gap.message, GAP_FOR);
    }

    /// 多个兜底时取**最靠前**的一处：声明在第 2 行、表达式语句在第 4 行，
    /// 报的必须是第 2 行那处（两条都在 `parse_gaps` 里）。
    #[test]
    fn first_gap_is_the_earliest_in_source_order() {
        let src = "fn f() -> Integer {\n    let a: Integer =\n}\n1 +\n";
        let r = parse(src);
        let gaps = parse_gaps(src, &r);
        assert_eq!(gaps.len(), 2, "{gaps:?}");
        assert_eq!((gaps[0].line, gaps[0].message), (2, GAP_DECL), "{gaps:?}");
        assert_eq!((gaps[1].line, gaps[1].message), (4, GAP_EXPRSTMT), "{gaps:?}");
        let gap = first_parse_gap(src, &r).unwrap();
        assert_eq!((gap.line, gap.message), (2, GAP_DECL));
    }

    /// 合法程序（含 for 循环）不许有兜底位置。
    #[test]
    fn valid_program_has_no_gap() {
        let src = "let xs: List<Integer> = [1, 2]\nfor x in xs {\n    print(x)\n}\n";
        let r = parse(src);
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        assert!(parse_gaps(src, &r).is_empty(), "{:?}", parse_gaps(src, &r));
    }

    fn first_decl_type(src: &str) -> Node {
        let r = parse(src);
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        let decl = &r.root.children[0];
        decl.children[0].clone()
    }

    #[test]
    fn generic_type_nests() {
        let t = first_decl_type("let x: List<Map<String, Integer>> = a\n");
        assert_eq!(t.kind, NodeKind::Type);
        assert_eq!(t.text.as_deref(), Some("List"));
        assert_eq!(t.children[0].text.as_deref(), Some("Map"));
        assert_eq!(t.children[0].children.len(), 2);
    }

    /// 嵌套泛型的收尾：`>>` 是词法器的**一个**记号，类型语法里必须拆成两个 `>`。
    ///
    /// 回归背景：`let xs: List<List<Integer>> = 5` 曾经被 check 放行——标注在解析阶段
    /// 就断了（内层收不走 `>>`），整段退化成 Unknown，check 一律放行。
    #[test]
    fn nested_generic_annotation_closes_through_a_shift_token() {
        let r = parse("let xs: List<List<Integer>> = 5\n");
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        assert_eq!(r.stats.type_fallback, 0, "嵌套泛型标注没解析出来");
        let decl = &r.root.children[0];
        // 标注与初值都在树里：`>>` 没有把初值卡在标注后面
        assert_eq!(decl.children.len(), 2, "{:?}", decl);
        let ty = &decl.children[0];
        assert_eq!(ty.kind, NodeKind::Type);
        assert_eq!(ty.text.as_deref(), Some("List"));
        let inner = &ty.children[0];
        assert_eq!(inner.kind, NodeKind::Type);
        assert_eq!(inner.text.as_deref(), Some("List"));
        assert_eq!(inner.children[0].text.as_deref(), Some("Integer"));
        assert_eq!(decl.children[1].kind, NodeKind::Literal);
    }

    /// `>>` 落在两种位置都要收得住：`Map<Text, List<Integer>>`（在 `,` 之后）、
    /// `List<Result<Integer, Text>>`（在类型名之后），以及更深的三层嵌套。
    #[test]
    fn nested_generic_shapes_all_close() {
        for src in [
            "let x: Map<Text, List<Integer>> = m\n",
            "let x: Map<Text, Map<Text, Integer>> = m\n",
            "let x: List<Result<Integer, Text>> = xs\n",
            "let x: List<List<List<Integer>>> = xs\n",
            // 没有空格的 `>>=`：词法器切 `>>` + `=`，同样要收得住
            "let x: List<List<Integer>>= 5\n",
        ] {
            let r = parse(src);
            assert!(r.diags.is_empty(), "{src:?} diags: {:?}", r.diags);
            assert_eq!(r.stats.type_fallback, 0, "{src:?} 标注退化成不透明区间了");
            assert_eq!(
                r.root.children[0].children.len(),
                2,
                "{src:?} 初值没解析出来（标注吃掉了 `>>` 之后的东西）"
            );
        }
    }

    /// 可空标记挂在**外层**：`List<List<Integer>>?` 的 `?` 属于外层的 List，
    /// 不能因为 `>>` 还剩半个没被外层收走就贴到内层类型上。
    #[test]
    fn nested_generic_nullable_binds_to_the_outer_type() {
        let t = first_decl_type("let x: List<List<Integer>>? = null\n");
        assert_eq!(t.kind, NodeKind::TypeNullable);
        let outer = &t.children[0];
        assert_eq!(outer.text.as_deref(), Some("List"));
        let inner = &outer.children[0];
        assert_eq!(inner.text.as_deref(), Some("List"));
        assert_eq!(inner.children[0].text.as_deref(), Some("Integer"));
    }

    /// 拆 `>>` 只发生在**类型上下文**：表达式里的 `>>` 仍然是右移运算符。
    ///
    /// 这条是那个修复的红线：词法层把 `>>` 当成一个记号，若在词法层无条件拆开，
    /// 右移就会变成两个 `>`。
    #[test]
    fn shift_right_expression_stays_an_operator() {
        assert_eq!(render(&expr_of("a >> 2")), "(>> a 2)");
        // 左结合，且优先级在 `+` 之下（与 describe_json 的 11 < 12 一致）
        assert_eq!(render(&expr_of("a >> 2 >> 3")), "(>> (>> a 2) 3)");
        assert_eq!(render(&expr_of("a + b >> 2")), "(>> (+ a b) 2)");
        // 语句级（不是表达式位置）也还是右移
        let r = parse("var a = 8 >> 2\nprint(a)\n");
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        // 没有类型标注的声明：children[0] 就是初值
        let init = &r.root.children[0].children[0];
        assert_eq!(init.kind, NodeKind::Binary);
        assert_eq!(init.text.as_deref(), Some(">>"));
    }

    /// 端到端：标注被解析出来之后，check 才拿得到 `List<List<Integer>>`，
    /// 才能对 `= 5` 报类型不符（修复前它退化成 Unknown，一律放行）。
    #[test]
    fn nested_generic_annotation_reaches_the_checker() {
        let messages = |src: &str| -> Vec<String> {
            let parsed = parse(src);
            let table = crate::symbols::collect(&parsed.root);
            crate::check::check(&parsed.root, &table)
                .into_iter()
                .map(|error| error.message)
                .collect()
        };
        let found = messages("let xs: List<List<Integer>> = 5\n");
        assert!(
            found.iter().any(|m| m.contains("标注为")),
            "嵌套泛型标注必须抵达 check 并报类型不符：{found:?}"
        );
        // 单层泛型不回归
        let found = messages("let xs: List<Integer> = 5\n");
        assert!(
            found.iter().any(|m| m.contains("标注为")),
            "List<Integer> 的判据不该受影响：{found:?}"
        );
    }

    #[test]
    fn nullable_type_wraps() {
        let t = first_decl_type("let x: Integer? = null\n");
        assert_eq!(t.kind, NodeKind::TypeNullable);
        assert_eq!(t.children[0].text.as_deref(), Some("Integer"));
    }

    #[test]
    fn decorated_type_collects_decorators() {
        let t = first_decl_type("let x: int with 32b, unsigned = 1\n");
        assert_eq!(t.kind, NodeKind::DecoratedType);
        let names: Vec<&str> = t.children[1..]
            .iter()
            .filter_map(|c| c.text.as_deref())
            .collect();
        assert_eq!(names, vec!["32b", "unsigned"]);
    }

    #[test]
    fn union_type_alias() {
        let src = "type Action = Attack | Defend | Flee\n";
        let r = parse(src);
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        let alias = &r.root.children[0];
        assert_eq!(alias.kind, NodeKind::TypeAlias);
        let union = &alias.children[0];
        assert_eq!(union.kind, NodeKind::UnionType);
        assert_eq!(union.children.len(), 3);
    }

    #[test]
    fn switch_arm_supports_multiple_patterns() {
        let src = "fn f() {\n    switch x {\n        \"a\", \"b\" => 1\n        _ => 2\n    }\n}\n";
        let r = parse(src);
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        fn first_arm(node: &Node) -> Option<&Node> {
            if node.kind == NodeKind::Pattern && node.children.len() == 2 {
                return Some(node);
            }
            node.children.iter().find_map(first_arm)
        }
        assert!(first_arm(&r.root).is_some());
    }

    /// 回归：switch 分支是单行语法，行尾的 `.name` 不能被上一行吞成成员链。
    /// 被吞掉时后一个分支的模式退化成空模式（万能匹配），整组分支静默错配。
    #[test]
    fn switch_arm_does_not_continue_member_chain_across_lines() {
        let src = r#"fn f(m) {
    switch m {
        .get => "get"
        .post => "post"
        _ => "other"
    }
}
"#;
        let r = parse(src);
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        fn find_switch(node: &Node) -> Option<&Node> {
            if node.kind == NodeKind::Switch {
                return Some(node);
            }
            node.children.iter().find_map(find_switch)
        }
        let switch = find_switch(&r.root).expect("未找到 switch");
        let body = switch
            .children
            .iter()
            .find(|c| c.kind == NodeKind::Block)
            .expect("switch 缺少分支块");
        assert_eq!(body.children.len(), 3, "分支被续行吞掉了");
        assert_eq!(body.children[0].children[0].children.len(), 1);
        assert_eq!(body.children[0].children[0].children[0].kind, NodeKind::DotName);
        assert_eq!(body.children[0].children[1].kind, NodeKind::Literal);
        assert_eq!(
            body.children[1].children[0].children[0].text.as_deref(),
            Some("post")
        );
    }

    /// 回归：**行首的 `[` 是新的列表字面量语句**，不是对上一条语句的取下标。
    ///
    /// 缺陷背景（task-140）：`postfix()` 无条件 `skip_newlines()` 后逐个试后缀，
    /// `[` 那一臂没有「本行内」判据，于是
    ///
    /// ```text
    /// let xs = [1]
    /// [9]
    /// ```
    ///
    /// 被读成「对 `[1]` 取下标 9」——`[9]` 这条语句**整个消失**，
    /// 程序照常退出 0，两路后端按同一棵树生成同样错的代码。
    /// 空列表那条更糟：`print("hi")\n[]` 造出只有一个子节点的 `Index`，
    /// 解释器取 `children[1]` 直接越界 panic。
    ///
    /// 修法只拦 `[`、不动 `.`：成员链跨行续接是 0004 明示允许的
    /// （`examples/scenarios/*.henosis` 大量依赖），
    /// 与 switch 那条 `no_newline_chain` 闸门是同一类消歧。
    #[test]
    fn newline_before_bracket_starts_a_new_statement() {
        // 顶层：`[9]` 必须是独立的第三条语句。
        let r = parse("let xs = [1]\n[9]\nprint(xs)\n");
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        assert_eq!(r.stats.exprstmt_fallback, 0, "有语句退化成不透明区间了");
        assert_eq!(r.root.children.len(), 3, "行首 [9] 被并进了上一条语句");
        assert_eq!(r.root.children[0].kind, NodeKind::Decl);
        assert_eq!(r.root.children[0].children[0].kind, NodeKind::List);
        let second = &r.root.children[1];
        assert_eq!(second.kind, NodeKind::ExprStmt);
        assert_eq!(second.children.len(), 1);
        assert_eq!(second.children[0].kind, NodeKind::List, "行首 [9] 不是列表字面量");
    }

    /// 回归（同一条缺陷的块内形态）：函数体两条语句 + 列表字面量。
    ///
    /// 修之前 `print("a")\n [9]` 被并成 `Index(Call(print, "a"), 9)`——
    /// 这块的函数根本写不出来（`只支持列表下标`）。
    #[test]
    fn newline_before_bracket_inside_block_keeps_both_statements() {
        let r = parse("fn f() -> List<Integer> {\n    print(\"a\")\n    [9]\n}\n");
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        let body = r.root.children[0]
            .children
            .iter()
            .find(|c| c.kind == NodeKind::Block)
            .expect("函数体缺失");
        assert_eq!(body.children.len(), 2, "块里的 [9] 被并进了上一条语句");
        assert_eq!(body.children[0].kind, NodeKind::ExprStmt);
        assert_eq!(body.children[0].children[0].kind, NodeKind::Call);
        assert_eq!(body.children[1].kind, NodeKind::ExprStmt);
        assert_eq!(body.children[1].children[0].kind, NodeKind::List);
    }

    /// 回归：switch 分支块里的「副作用语句 + 列表字面量」同样是两条语句。
    ///
    /// 这是 task-140 报出的真 panic 形态：`[9]` 若被并成下标，空列表就造出
    /// 只有一个子节点的 `Index`，解释器 `children[1]` 越界。
    #[test]
    fn newline_before_bracket_inside_switch_arm_keeps_both_statements() {
        let src = r#"let v = switch 1 {
    1 => {
        print("hi")
        []
    }
    _ => [2]
}
"#;
        let r = parse(src);
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        // switch 的分支块：`Block`（text = "switch"）下面是一串 `Binary =>` 分支，
        // 每个分支的第二个子节点就是体；第一个分支的体才是 `{ ... }`。
        fn find_arm_block(node: &Node) -> Option<&Node> {
            if node.kind == NodeKind::Block && node.text.as_deref() == Some("switch") {
                let arm = node.children.first()?;
                let body = arm.children.get(1)?;
                if body.kind == NodeKind::Block {
                    return Some(body);
                }
            }
            node.children.iter().find_map(find_arm_block)
        }
        let body = find_arm_block(&r.root).expect("switch 分支块缺失");
        assert_eq!(body.children.len(), 2, "分支体里的 [] 被并进了上一条语句");
        assert_eq!(body.children[0].children[0].kind, NodeKind::Call);
        assert_eq!(body.children[1].kind, NodeKind::ExprStmt);
        assert_eq!(body.children[1].children[0].kind, NodeKind::List);
    }

    /// 不能修坏：真正的下标、跨行成员链、跨行调用链都照旧成立。
    #[test]
    fn index_member_and_call_chains_still_work() {
        // 同一行的下标（含链式下标、字面量直接取下标）
        assert_eq!(render(&expr_of("xs[0]")), "Index(xs 0)");
        assert_eq!(render(&expr_of("m[k][0]")), "Index(Index(m k) 0)");
        assert_eq!(render(&expr_of("[1, 2][0]")), "Index(List(1 2) 0)");
        // 成员链跨行续接（0004 允许，examples 大量依赖）——闸门只拦 `[`
        let r = parse("p\n    .x\n    .y()\n");
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        assert_eq!(r.root.children.len(), 1, "跨行成员链被拆成了多条语句");
        // 调用参数跨行照旧（`(` 后面的换行属于括号内，不是语句边界）
        assert_eq!(render(&expr_of("f(1\n+ 2)")), "Call(f Param((+ 1 2)))");
    }

    /// 换行后的 `[` 一律按**新语句**处理：跨行下标不再被静默吞掉。
    ///
    /// 这是修法的另一面，必须钉住：修之前 `print(xs\n[0])` 会被读成
    /// `print(xs[0])`（看起来「能跑」，实则是把两条语句揉成一条）。
    /// 现在它在语句层明确报「语法错误」，而不是静默错配——
    /// 「明确报错」与「静默按另一个意思执行」之间，只能选前者。
    #[test]
    fn cross_line_index_is_a_syntax_error_not_a_silent_index() {
        let r = parse("let xs = [1, 2]\nprint(xs\n[0])\n");
        assert_eq!(r.root.children.len(), 2, "第二条语句不该被吞");
        // 第二条语句退化成不透明区间：语法门据此明确拒绝执行。
        assert_eq!(r.stats.exprstmt_fallback, 1);
        assert!(crate::parser::first_opaque("let xs = [1, 2]\nprint(xs\n[0])\n", &r).is_some());
    }

    #[test]
    fn bare_lambda_still_works_outside_patterns() {
        let r = parse("let f = x => x + 1\n");
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        assert_eq!(r.root.children[0].children[0].kind, NodeKind::Lambda);
    }

    #[test]
    fn for_chain_produces_clauses() {
        let src = "fn f() {\n    for x in 1...9 for y in 1...x {\n        print(y)\n    }\n}\n";
        let r = parse(src);
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        assert_eq!(r.stats.for_opaque, 0);
        let mut found = 0;
        fn walk(node: &Node, found: &mut usize) {
            if node.kind == NodeKind::ForClause {
                *found += 1;
            }
            for c in &node.children {
                walk(c, found);
            }
        }
        walk(&r.root, &mut found);
        assert_eq!(found, 2);
    }

    #[test]
    fn for_supports_two_bindings() {
        let src = "fn f() {\n    for i, x in xs {\n        print(i)\n    }\n}\n";
        let r = parse(src);
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        fn find_pattern(node: &Node) -> Option<&Node> {
            if node.kind == NodeKind::Pattern {
                return Some(node);
            }
            node.children.iter().find_map(find_pattern)
        }
        let pattern = find_pattern(&r.root).expect("未找到 for 绑定模式");
        assert_eq!(pattern.children.len(), 2);
    }

    #[test]
    fn for_marker_captures_target() {
        let src = "fn f() {\n    for(i) => var m = i\n}\n";
        let r = parse(src);
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        fn find<'a>(node: &'a Node, out: &mut Option<&'a Node>) {
            if node.kind == NodeKind::ForMarker {
                *out = Some(node);
            }
            for c in &node.children {
                find(c, out);
            }
        }
        let mut marker = None;
        find(&r.root, &mut marker);
        let marker = marker.expect("未找到 ForMarker");
        assert_eq!(marker.text.as_deref(), Some("i"));
    }

    #[test]
    fn if_expression() {
        let node = expr_of("if a then b else c");
        assert_eq!(node.kind, NodeKind::IfExpr);
        assert_eq!(node.children.len(), 3);
    }

    /// `else if` 的 AST 形状：**第三子是 If 节点**，不是 `else { if … }` 那样的块。
    ///
    /// 这条形状是**契约**，不是实现细节：展开成嵌套会让 `format --write` 把用户写的
    /// `else if` 改写成深层缩进（格式化不得改变代码形状，见 0004「格式化器」）。
    #[test]
    fn else_if_becomes_an_if_child_not_a_wrapping_block() {
        let r = parse("if a { 1 } else if b { 2 } else if c { 3 } else { 4 }\n");
        assert!(r.diags.is_empty(), "{:?}", r.diags);
        let outer = &r.root.children[0];
        assert_eq!(outer.kind, NodeKind::If);
        assert_eq!(outer.children.len(), 3, "条件 + then + else-if");
        assert_eq!(outer.children[0].kind, NodeKind::Name);
        assert_eq!(outer.children[1].kind, NodeKind::Block);
        let second = &outer.children[2];
        assert_eq!(second.kind, NodeKind::If, "第三子必须是 If 节点");
        assert_eq!(second.children.len(), 3);
        let third = &second.children[2];
        assert_eq!(third.kind, NodeKind::If, "四层链的第三层仍是 If");
        assert_eq!(third.children[2].kind, NodeKind::Block, "最末的 else 才是块");
    }

    /// 负向：`else if` 后面只有条件、没有分支体时必须报错。
    ///
    /// 以前这种节点会被静默接受：求值时 `branches` 为空直接返回 Unit，等于把整条分支
    /// 吞掉。语法错误一律不许静默跳过（见 0028 与 `reject_syntax_errors`）。
    #[test]
    fn else_if_without_body_is_reported() {
        let r = parse("if a { 1 } else if b\n");
        assert!(
            r.diags.iter().any(|d| d.message.contains("else if 缺少分支体")),
            "{:?}",
            r.diags
        );
    }

    /// 回归：不完整输入不能让解析器越界 panic。
    /// 编辑器里每天都在输入半截代码，这里挂掉会连带 LSP 进程一起退出。
    #[test]
    fn incomplete_input_does_not_panic() {
        let cases = [
            "name.to(.",
            "let a = name.to(.",
            "for i in 1..9 {",
            "switch x {",
            "fn f( {",
            "let a = [",
            "let a = {",
            "(",
            ".",
            "a.",
            "..",
            "f(",
        ];
        for src in cases {
            // 只要不 panic 就算通过：这些输入的诊断内容不是本用例的断言对象。
            let result = parse(src);
            assert_eq!(result.root.kind, NodeKind::Module, "{src}");
        }
    }

    #[test]
    fn macro_keeps_its_parameters() {
        let src = "macro unless(condition: Expression, body: Block) -> Expression { condition }\n";
        let r = parse(src);
        assert!(r.diags.is_empty(), "diags: {:?}", r.diags);
        let node = &r.root.children[0];
        assert_eq!(node.kind, NodeKind::Macro);
        assert_eq!(node.text.as_deref(), Some("unless"));
        let params: Vec<&str> = node
            .children
            .iter()
            .filter(|c| c.kind == NodeKind::Param)
            .filter_map(|c| c.text.as_deref())
            .collect();
        assert_eq!(params, vec!["condition", "body"]);
        assert!(node.children.iter().any(|c| c.kind == NodeKind::Type));
    }

    /// 返回类型前置的声明（`Integer add2(...) => ...`）必须把那个类型**落进 AST**。
    ///
    /// 这条曾经是「只看树才看得见」的缺陷：`parse_block_stmt` 把前置类型 token
    /// 当成声明关键字 `pos += 1` 吃掉了，`Fn` 节点里既没有 `text` 也没有子节点。
    /// 解释器不读返回类型所以照旧能跑；`lower` 却只能按「没有返回标注」结算成
    /// `Text`（C 侧 `const char*`），函数体返回整数时产物编译失败。
    /// 只断言「不 panic / 能跑」是发现不了它的——必须断言树里有 `Type` 子节点。
    #[test]
    fn type_first_return_type_lands_as_a_type_child() {
        for src in [
            "Integer add2(a: Integer, b: Integer) => a + b
",
            "Integer add2(a: Integer, b: Integer) { a + b }
",
        ] {
            let r = parse(src);
            assert!(r.diags.is_empty(), "{src:?} diags: {:?}", r.diags);
            assert_eq!(r.stats.type_fallback, 0, "{src:?}");
            let f = &r.root.children[0];
            assert_eq!(f.kind, NodeKind::Fn, "{src:?}");
            assert_eq!(f.text.as_deref(), Some("add2"), "{src:?}");
            let ret = f
                .children
                .iter()
                .find(|c| {
                    matches!(
                        c.kind,
                        NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
                    )
                })
                .unwrap_or_else(|| panic!("前置返回类型没有落进 AST：{src:?}"));
            assert_eq!(ret.kind, NodeKind::Type, "{src:?}");
            assert_eq!(ret.text.as_deref(), Some("Integer"), "{src:?}");
            // 形参 2 个 + 返回类型 + 函数体，且返回类型排在函数体之前
            assert_eq!(f.children.len(), 4, "{src:?}");
            assert_eq!(f.children[2].kind, NodeKind::Type, "{src:?}");
        }
    }

    /// 前置类型必须是**真的类型语法**，不是「PascalCase 开头」：泛型实参、可空、限定名都要认。
    ///
    /// 回归背景：判据原来只看 `Ident Ident (`，于是 `List<Integer> mk() …` 与
    /// `Text? f() …` 都落不进声明分支——解释器拒执行（静默跳过整条语句），
    /// 新 C 后端把返回类型兜底成 Text，`print(mk())` 输出 `0`（静默错值）。
    #[test]
    fn type_first_fn_accepts_generics_nullable_and_qualified_names() {
        // (前置写法, 期望的函数名, 期望的返回类型文本)
        let cases = [
            ("List<Integer> mk() => [1]", "mk", "List"),
            ("Map<Text, Integer> tally(m: Map<Text, Integer>) => m", "tally", "Map"),
            ("Text? maybe() => null", "maybe", "Text"),
            ("Result<Integer, Text> pick() => Ok(1)", "pick", "Result"),
            ("List<Map<Text, Integer?>> nested() => []", "nested", "List"),
            ("a.b.C qualified() => null", "qualified", "a.b.C"),
        ];
        for (src, name, ty) in cases {
            let full = format!("{src}\n");
            let r = parse(&full);
            assert!(r.diags.is_empty(), "{src:?} diags: {:?}", r.diags);
            assert_eq!(r.stats.exprstmt_fallback, 0, "{src:?} 退化成不透明区间了");
            let f = &r.root.children[0];
            assert_eq!(f.kind, NodeKind::Fn, "{src:?}");
            assert_eq!(f.text.as_deref(), Some(name), "{src:?}");
            let ret = f
                .children
                .iter()
                .find(|c| {
                    matches!(
                        c.kind,
                        NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
                    )
                })
                .unwrap_or_else(|| panic!("{src:?} 的返回类型没落进 AST"));
            // 顶层节点是 Type（泛型 / 限定名）或 TypeNullable（可空）。
            let base = match ret.kind {
                NodeKind::TypeNullable => ret.children.first().expect("可空包装是空的"),
                _ => ret,
            };
            assert_eq!(base.text.as_deref(), Some(ty), "{src:?}");
        }
    }

    /// 前置与后置写法在树上同形——泛型 / 可空也不例外（下游只认类型子节点）。
    #[test]
    fn type_first_generics_produce_the_same_tree_as_arrow_form() {
        for ty in [
            "List<Integer>",
            "Map<Text, Integer>",
            "Text?",
            "a.b.C",
            "List<Map<Text, Integer?>>",
        ] {
            let prefix = parse(&format!("{ty} f(a: Integer) => a\n"));
            let suffix = parse(&format!("fn f(a: Integer) -> {ty} => a\n"));
            assert!(prefix.diags.is_empty(), "{ty} 前置写法 diags: {:?}", prefix.diags);
            assert!(suffix.diags.is_empty(), "{ty} 后置写法 diags: {:?}", suffix.diags);
            assert_eq!(
                render(&prefix.root.children[0]),
                render(&suffix.root.children[0]),
                "{ty} 前置与后置没有落成同一棵树"
            );
        }
    }

    /// `record R { … }` 是**声明**，不是「类型 record + 名字 R」的函数。
    /// 放宽判据时最容易踩的就是这一脚，所以钉死它。
    #[test]
    fn record_declaration_is_not_mistaken_for_a_type_first_fn() {
        for src in [
            "record R {\n    name: Text\n}\n",
            "class C {\n    fn get() -> Integer => 1\n}\n",
            "interface I {\n    fn get() -> Integer\n}\n",
        ] {
            let r = parse(src);
            assert!(r.diags.is_empty(), "{src:?} diags: {:?}", r.diags);
            let head = &r.root.children[0];
            assert_ne!(head.kind, NodeKind::Fn, "{src:?} 被当成函数了");
            assert!(
                matches!(
                    head.kind,
                    NodeKind::Record | NodeKind::Class | NodeKind::Interface
                ),
                "{src:?} 应当是类型声明，得到 {:?}",
                head.kind
            );
        }
    }

    /// 前置与后置两种写法在树上**同形**（节点种类与顺序都一样）：
    /// 下游（lower / check / symbols / eval）只认「`Fn` 的 `Type` 子节点」，
    /// 不该再知道它写在头的哪一侧。
    #[test]
    fn return_type_before_and_after_the_name_are_the_same_tree() {
        let prefix = parse("Integer add2(a: Integer, b: Integer) => a + b
");
        let suffix = parse("function add2(a: Integer, b: Integer) -> Integer => a + b
");
        assert!(prefix.diags.is_empty(), "{:?}", prefix.diags);
        assert!(suffix.diags.is_empty(), "{:?}", suffix.diags);
        let kinds = |r: &ParseResult| {
            r.root.children[0]
                .children
                .iter()
                .map(|c| c.kind)
                .collect::<Vec<_>>()
        };
        assert_eq!(kinds(&prefix), kinds(&suffix));
        assert_eq!(render(&prefix.root.children[0]), render(&suffix.root.children[0]));
    }

}

/// 把 `A.B.C` 形态的成员链还原成点分路径；不是「名字开头的成员链」时返回 None。
///
/// `Math.Constants.Pi` 的 AST 是 Member(Member(Name("Math"), ".Constants"), ".Pi")，
/// 解释器、两个后端与类型检查都需要这条路径来识别只读常量命名空间。
pub fn member_path(node: &Node) -> Option<String> {
    match node.kind {
        NodeKind::Name => node.text.clone(),
        NodeKind::Member => {
            let base = node.children.first()?;
            let head = member_path(base)?;
            let label = node
                .text
                .as_deref()?
                .trim_start_matches("?.")
                .trim_start_matches('.');
            if label.is_empty() {
                None
            } else {
                Some(format!("{head}.{label}"))
            }
        }
        _ => None,
    }
}

/// 机器可读清单：关键字、内建类型、运算符与 API 版本。
///
/// 编辑器的高亮表、补全候选、lint 规则都应当从这里取，而不是各自抄一份。
/// 全部关键字（不含词形运算符之外的分类），**单一事实源**。
///
/// `describe_json`、语义高亮的 keyword 分类、补全的关键字同步测试都从这里取；
/// 以前 semantic.rs 手抄过一份，结果漏了 `namespace` / `using` / `filled` / `xor`，
/// 导致 `filled` 被当成 variable、盖掉了 TextMate 的关键字着色。
pub fn keyword_list() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = BLOCK_KEYWORDS.to_vec();
    out.extend_from_slice(OTHER_KEYWORDS);
    out
}

const OTHER_KEYWORDS: &[&str] = &[
    "let", "var", "const", "import", "namespace", "using", "type", "break",
    "continue", "with", "expect", "override", "on", "fail", "for", "while",
    "if", "switch", "then", "when", "quote", "not", "and", "or", "xor", "mod",
    "is", "true", "false", "null", "by", "ref", "filled", "started", "ended",
];

pub fn describe_json() -> String {
    let mut out = String::from("{\"api\":1,\"keywords\":[");
    let mut first = true;
    for word in BLOCK_KEYWORDS.iter().chain(OTHER_KEYWORDS.iter()) {
        if !first { out.push(','); }
        first = false;
        out.push_str(&format!("\"{word}\""));
    }
    out.push(']');
    // `Bytes` 是 ADR 0044 D2 的类型（`henosis describe --json` 的 Workflow 评估依赖这张表）。
    out.push_str(",\"builtin_types\":[\"Integer\",\"Number\",\"Text\",\"Boolean\",\"None\",\"List\",\"Map\",\"Result\",\"Bytes\"]");
    out.push_str(",\"type_aliases\":{\"int\":\"Integer\",\"bool\":\"Boolean\",\"string\":\"Text\",\"float\":\"Number\"}");
    // `!` 不在表里：0028 §三 的逻辑族没有符号别名，只有词形 `not`。
    out.push_str(",\"unary_operators\":[\"not\",\"-\",\"~\",\"bitnot\",\"assert\",\"return\"]");
    out.push_str(",\"operators\":[");
    let ops: &[(&str, u8)] = &[
        ("=", 0), ("|>", 1), ("or", 2), ("xor", 3), ("and", 4), ("??", 5),
        ("==", 6), ("!=", 6), ("<", 6), ("<=", 6), (">", 6), (">=", 6), ("is", 6),
        ("..", 7), ("...", 7),
        ("|", 8), ("bitor", 8), ("^", 9), ("bitxor", 9), ("&", 10), ("bitand", 10),
        ("<<", 11), ("bitshl", 11), (">>", 11), ("bitshr", 11),
        ("+", 12), ("-", 12), ("*", 13), ("/", 13), ("%", 13), ("mod", 13), ("**", 14),
    ];
    for (index, (text, prec)) in ops.iter().enumerate() {
        if index > 0 { out.push(','); }
        out.push_str(&format!("{{\"text\":\"{text}\",\"precedence\":{prec}}}"));
    }
    out.push(']');
    out.push_str(",\"pairs\":[{\"open\":\"(\",\"close\":\")\"},{\"open\":\"[\",\"close\":\"]\"},{\"open\":\"{\",\"close\":\"}\"},{\"open\":\"$$\",\"close\":\"$$\"}]");
    out.push_str(",\"decorators\":[]");
    out.push_str(",\"file_header_markers\":[]");
    out.push_str(",\"numeric_suffixes\":[]");
    out.push('}');
    out
}
