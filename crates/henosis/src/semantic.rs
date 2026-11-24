//! 语义高亮：把标识符与运算符按语义分类成 LSP semanticTokens。
//!
//! 只处理标识符与运算符；字符串、数字、注释交给 TextMate（避免重复上色）。
//! 所有 length / character 一律按 UTF-16 code unit 计算（LSP 默认 positionEncoding）。

use crate::lexer::{lex, Token, TokenKind};
use crate::parser::{parse, Node, NodeKind};
use std::collections::{HashMap, HashSet};

pub const TOKEN_TYPES: &[&str] = &[
    "namespace",
    "type",
    "class",
    "interface",
    "struct",
    "enumMember",
    "parameter",
    "variable",
    "property",
    "function",
    "method",
    "keyword",
    "string",
    "number",
    "comment",
    "operator",
    "decorator",
];

pub const TOKEN_MODIFIERS: &[&str] = &[
    "declaration",
    "definition",
    "readonly",
    "static",
    "defaultLibrary",
];

fn type_index(name: &str) -> u32 {
    TOKEN_TYPES.iter().position(|t| *t == name).unwrap_or(7) as u32
}

fn modifier_bits(names: &[&str]) -> u32 {
    let mut bits = 0u32;
    for name in names {
        if let Some(i) = TOKEN_MODIFIERS.iter().position(|m| m == name) {
            bits |= 1 << i;
        }
    }
    bits
}

/// 一个待发送的语义 token（字节偏移区间 + 类型 + 修饰符）。
struct Span {
    start: usize,
    end: usize,
    ty: &'static str,
    mods: Vec<&'static str>,
}

impl Span {
    fn new(start: usize, end: usize, ty: &'static str, mods: &[&'static str]) -> Self {
        Self { start, end, ty, mods: mods.to_vec() }
    }
}

/// 字节偏移 → (行, UTF-16 列) 的索引。
///
/// 只记录 char 边界，足以覆盖词法器给出的所有 token 起止点。
struct PosIndex<'a> {
    src: &'a str,
    line_starts: Vec<usize>,
    /// 每个 char 边界：(字节偏移, 行, UTF-16 列)，按偏移升序
    marks: Vec<(usize, u32, u32)>,
}

impl<'a> PosIndex<'a> {
    fn new(src: &'a str) -> Self {
        let mut line_starts = vec![0usize];
        let mut marks = Vec::with_capacity(src.len() + 1);
        let (mut line, mut col) = (0u32, 0u32);
        for (offset, ch) in src.char_indices() {
            marks.push((offset, line, col));
            if ch == '\n' {
                line += 1;
                col = 0;
                line_starts.push(offset + 1);
            } else {
                col += ch.len_utf16() as u32;
            }
        }
        marks.push((src.len(), line, col));
        Self { src, line_starts, marks }
    }

    fn line_of_byte(&self, offset: usize) -> u32 {
        (self.line_starts.partition_point(|&s| s <= offset) - 1) as u32
    }

    fn pos(&self, offset: usize) -> (u32, u32) {
        let index = self.marks.partition_point(|m| m.0 < offset);
        if self.marks.get(index).is_some_and(|m| m.0 == offset) {
            (self.marks[index].1, self.marks[index].2)
        } else if index > 0 {
            (self.marks[index - 1].1, self.marks[index - 1].2)
        } else {
            (0, 0)
        }
    }

    /// 该偏移所在行的行尾（不含换行符）字节偏移。
    fn line_end(&self, offset: usize) -> usize {
        let line = self.line_of_byte(offset) as usize;
        match self.line_starts.get(line + 1) {
            Some(&next) => (next - 1).min(self.src.len()),
            None => self.src.len(),
        }
    }
}

#[derive(Default)]
struct Decls {
    fns: HashSet<String>,
    types: HashMap<String, &'static str>,
    variants: HashSet<String>,
    /// import ... as X 的模块别名：声明与引用用同一 type（namespace）
    import_aliases: HashSet<String>,
    /// 按 token 起始字节定位的具名声明（形参、字段等）
    named: HashMap<usize, (&'static str, Vec<&'static str>)>,
}

fn collect_decls(root: &Node, ast: &[crate::lexer::Token]) -> Decls {
    let mut decls = Decls::default();
    fn walk(node: &Node, ast: &[crate::lexer::Token], decls: &mut Decls) {
        let byte = |index: usize| ast.get(index).map(|t| t.start).unwrap_or(0);
        match node.kind {
            NodeKind::Fn => {
                if let Some(name) = &node.text {
                    decls.fns.insert(name.clone());
                }
            }
            NodeKind::Record => {
                if let Some(name) = &node.text {
                    decls.types.insert(name.clone(), "struct");
                }
            }
            NodeKind::Class => {
                if let Some(name) = &node.text {
                    decls.types.insert(name.clone(), "class");
                }
            }
            NodeKind::Interface => {
                if let Some(name) = &node.text {
                    decls.types.insert(name.clone(), "interface");
                }
            }
            NodeKind::TypeAlias => {
                if let Some(name) = &node.text {
                    decls.types.insert(name.clone(), "type");
                }
            }
            NodeKind::Param => {
                if node.text.is_some() {
                    decls.named.insert(
                        byte(node.start),
                        ("parameter", vec!["declaration", "definition"]),
                    );
                }
            }
            NodeKind::Field => {
                if node.text.is_some() {
                    decls.named.insert(
                        byte(node.start),
                        ("property", vec!["declaration", "definition"]),
                    );
                }
            }
            NodeKind::UnionType => {
                for child in &node.children {
                    if let Some(name) = &child.text {
                        decls.variants.insert(name.clone());
                    }
                }
            }
            _ => {}
        }
        for child in &node.children {
            walk(child, ast, decls);
        }
    }
    walk(root, ast, &mut decls);
    decls
}

const BUILTINS: &[&str] = &[
    "print", "write", "Ok", "Err", "assert", "main",
];

const DECL_KEYWORDS: &[&str] = &["fn", "function", "record", "class", "interface", "type"];

/// 词形运算符：语义上是 operator，不是 keyword。
const OPERATOR_WORDS: &[&str] = &["and", "or", "not", "is", "mod", "xor", "bitand", "bitor", "bitxor", "bitshl", "bitshr", "bitnot"];

/// 符号运算符。结构标点（. ?. : ; , ( ) [ ] { } @ ? # $）不在此列。
const OPERATOR_SYMBOLS: &[&str] = &[
    "+", "-", "*", "/", "%", "**", "=", "==", "!=", "<", ">", "<=", ">=", "..", "...", "->",
    "=>", "|>", "??", "+=", "-=", "*=", "/=", "%=", "&&", "||", "!", "&", "|", "^", "~", "<-",
    "::",
];

/// 语义分类用的关键字集合。
///
/// **不要手抄**：直接从 [`crate::parser::keyword_list`] 取（那是 `describe --json` 的同源清单）。
/// 历史上这里抄过一份，漏了 `namespace` / `using` / `filled` / `xor`，导致 `filled` 被判成
/// variable、在编辑器里盖掉了 TextMate 的关键字着色（用户实测「with 有高亮，filled 没有」）。
fn keywords() -> &'static std::collections::HashSet<&'static str> {
    static ONCE: std::sync::OnceLock<std::collections::HashSet<&'static str>> =
        std::sync::OnceLock::new();
    ONCE.get_or_init(|| crate::parser::keyword_list().into_iter().collect())
}

const BUILTIN_TYPES: &[&str] = &[
    "Integer", "int", "integer", "Number", "number", "String", "string", "Boolean", "bool",
    "Decimal", "decimal", "List", "Map", "Result", "None", "DateTime", "Duration",
];

/// 生成 semanticTokens 的 data 数组（已按 LSP 的 delta 编码）。
pub fn tokens_data(src: &str) -> Vec<u32> {
    let parsed = parse(src);
    let mut decls = collect_decls(&parsed.root, &parsed.tokens);
    let all = lex(src).unwrap_or_default();

    let mut spans: Vec<Span> = Vec::new();

    // 具名 token 序列（去掉空白、换行、注释），供上下文判断使用。
    let sig: Vec<usize> = all
        .iter()
        .enumerate()
        .filter(|(_, t)| {
            !matches!(
                t.kind,
                TokenKind::Whitespace | TokenKind::Newline | TokenKind::Comment | TokenKind::Eof
            )
        })
        .map(|(i, _)| i)
        .collect();

    // 每个具名 token 的起始行号（sig 不含换行，需要另行记录）
    let mut sig_lines: Vec<u32> = Vec::with_capacity(sig.len());
    {
        let mut line = 0u32;
        let mut next = 0usize;
        for (i, t) in all.iter().enumerate() {
            if next < sig.len() && sig[next] == i {
                sig_lines.push(line);
                next += 1;
            }
            line += t.text(src).bytes().filter(|b| *b == b'\n').count() as u32;
        }
    }

    decls.import_aliases = collect_import_namespaces(src, &all, &sig, &sig_lines, &mut spans);
    collect_module_paths(src, &all, &sig, &mut spans);
    collect_decorators(src, &parsed, &mut spans);

    for k in 0..sig.len() {
        let token = &all[sig[k]];
        let text = token.text(src);
        let prev = if k > 0 { Some(all[sig[k - 1]].text(src)) } else { None };
        let prev_prev = if k > 1 { Some(all[sig[k - 2]].text(src)) } else { None };
        let next = sig.get(k + 1).map(|&j| all[j].text(src));

        if token.kind == TokenKind::Punct && OPERATOR_SYMBOLS.contains(&text) {
            spans.push(Span::new(token.start, token.end, "operator", &[]));
            continue;
        }
        if token.kind != TokenKind::Ident {
            continue;
        }
        if let Some((ty, mods)) = classify(token, text, prev, prev_prev, next, &decls) {
            spans.push(Span::new(token.start, token.end, ty, &mods));
        }
    }

    encode(src, spans)
}

/// import 语句：模块路径 → namespace+declaration；as 别名 → namespace+declaration+defaultLibrary；
/// 花括号里每个绑定 → variable+declaration。
fn collect_import_namespaces(
    src: &str,
    all: &[Token],
    sig: &[usize],
    sig_lines: &[u32],
    spans: &mut Vec<Span>,
) -> HashSet<String> {
    let mut aliases: HashSet<String> = HashSet::new();
    let mut k = 0usize;
    while k < sig.len() {
        let token = &all[sig[k]];
        let text = token.text(src);
        let at_line_start = k == 0 || sig_lines[k] != sig_lines[k - 1];
        if text != "import" || !at_line_start {
            k += 1;
            continue;
        }

        let stmt_line = sig_lines[k];
        let mut inside_braces = false;
        let mut alias: Option<usize> = None;
        let mut path: Option<(usize, usize)> = None;
        let mut j = k + 1;
        while j < sig.len() {
            if sig_lines[j] != stmt_line {
                break;
            }
            let t = &all[sig[j]];
            let t_text = t.text(src);
            match t_text {
                "{" => inside_braces = true,
                "}" => inside_braces = false,
                "as" => {
                    if let Some(&next) = sig.get(j + 1) {
                        if all[next].kind == TokenKind::Ident {
                            alias = Some(next);
                            j += 1;
                        }
                    }
                }
                "@" if !inside_braces => {
                    if path.is_none() {
                        path = contiguous_path(src, all, sig, j).map(|end| (t.start, end));
                    }
                }
                _ => {
                    if inside_braces && t.kind == TokenKind::Ident {
                        spans.push(Span::new(t.start, t.end, "variable", &["declaration"]));
                    }
                }
            }
            j += 1;
        }

        if let Some((start, end)) = path {
            spans.push(Span::new(start, end, "namespace", &["declaration"]));
        }
        if let Some(a) = alias {
            let t = &all[a];
            aliases.insert(t.text(src).to_string());
            spans.push(Span::new(
                t.start,
                t.end,
                "namespace",
                &["declaration", "defaultLibrary"],
            ));
        }
        k += 1;
    }
    aliases
}

/// 所有 @a/b/c 形式的模块路径（import 之外的引用，如 implements @decorations/numbers）。
fn collect_module_paths(src: &str, all: &[Token], sig: &[usize], spans: &mut Vec<Span>) {
    for (k, &index) in sig.iter().enumerate() {
        let token = &all[index];
        if token.kind != TokenKind::Punct || token.text(src) != "@" {
            continue;
        }
        if let Some(end) = contiguous_path(src, all, sig, k) {
            spans.push(Span::new(token.start, end, "namespace", &[]));
        }
    }
}

/// 从 sig 的 @ 位置起，取字节相邻的 ident (/ ident)*，返回结束字节偏移。
fn contiguous_path(src: &str, all: &[Token], sig: &[usize], at: usize) -> Option<usize> {
    let mut end = all[sig[at]].end;
    let mut saw_ident = false;
    let mut j = at + 1;
    while j < sig.len() {
        let t = &all[sig[j]];
        if t.start != end || t.kind == TokenKind::Newline {
            break;
        }
        let text = t.text(src);
        if t.kind == TokenKind::Ident || text == "/" {
            saw_ident |= t.kind == TokenKind::Ident;
            end = t.end;
            j += 1;
        } else {
            break;
        }
    }
    saw_ident.then_some(end)
}

/// with 后的修饰器名（数字单位后缀如 32b 不发）与 decoration-set 体里的成员名。
fn collect_decorators(src: &str, parsed: &crate::parser::ParseResult, spans: &mut Vec<Span>) {
    fn walk(node: &Node, src: &str, tokens: &[Token], spans: &mut Vec<Span>) {
        match node.kind {
            NodeKind::Decorator => {
                // 数字后缀（32b / 64b）不是修饰器名
                if tokens
                    .get(node.start)
                    .is_some_and(|t| t.kind == TokenKind::Ident)
                {
                    if let (Some(first), Some(last)) = (
                        tokens.get(node.start),
                        tokens.get(node.end.saturating_sub(1)),
                    ) {
                        spans.push(Span::new(first.start, last.end, "decorator", &[]));
                    }
                }
            }
            NodeKind::DecorationSet => {
                let end = node.end.min(tokens.len());
                let start = (node.start + 1).min(end);
                let mut depth = 0i32;
                for t in &tokens[start..end] {
                    let text = t.text(src);
                    match text {
                        "{" => {
                            depth += 1;
                            continue;
                        }
                        "}" => {
                            depth -= 1;
                            continue;
                        }
                        _ => {}
                    }
                    if depth == 1 && t.kind == TokenKind::Ident && !keywords().contains(text) {
                        spans.push(Span::new(t.start, t.end, "decorator", &["declaration"]));
                    }
                }
            }
            _ => {}
        }
        for child in &node.children {
            walk(child, src, tokens, spans);
        }
    }
    walk(&parsed.root, src, &parsed.tokens, spans);
}

fn encode(src: &str, mut spans: Vec<Span>) -> Vec<u32> {
    // (line, start) 升序；同起点时长的优先（模块路径 / decoration-set 成员覆盖内部标识符）
    spans.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| b.end.cmp(&a.end)));

    let mut kept: Vec<Span> = Vec::with_capacity(spans.len());
    let mut last_end = 0usize;
    for span in spans {
        if span.start < last_end || span.end <= span.start {
            continue;
        }
        last_end = span.end;
        kept.push(span);
    }

    let index = PosIndex::new(src);
    let mut data: Vec<u32> = Vec::with_capacity(kept.len() * 5);
    let mut prev_line = 0u32;
    let mut prev_start = 0u32;

    for span in kept {
        let mut offset = span.start;
        while offset < span.end {
            let (line, col) = index.pos(offset);
            let seg_end = span.end.min(index.line_end(offset));
            if seg_end <= offset {
                break;
            }
            let (_, end_col) = index.pos(seg_end);
            let length = end_col.saturating_sub(col);
            if length > 0 {
                let delta_line = line.saturating_sub(prev_line);
                let delta_start = if delta_line == 0 {
                    col.saturating_sub(prev_start)
                } else {
                    col
                };
                data.push(delta_line);
                data.push(delta_start);
                data.push(length);
                data.push(type_index(span.ty));
                data.push(modifier_bits(&span.mods));
                prev_line = line;
                prev_start = col;
            }
            offset = seg_end;
            if offset < span.end {
                // 跨行 token 按行拆分
                offset += 1;
            }
        }
    }
    data
}

fn classify(
    token: &Token,
    text: &str,
    prev: Option<&str>,
    prev_prev: Option<&str>,
    next: Option<&str>,
    decls: &Decls,
) -> Option<(&'static str, Vec<&'static str>)> {
    // 词形运算符
    if OPERATOR_WORDS.contains(&text) {
        return Some(("operator", vec![]));
    }
    // type 是上下文关键字：只有后接 PascalCase 名字时才当关键字
    if text == "type"
        && next.is_some_and(|next| next.chars().next().is_some_and(|c| c.is_ascii_uppercase()))
    {
        return Some(("keyword", vec![]));
    }
    if keywords().contains(text) {
        return Some(("keyword", vec![]));
    }
    // 内建命名空间对象：与 TextMate 的 support.variable 对齐
    if text == "builtIn" {
        return Some(("variable", vec!["defaultLibrary"]));
    }
    if BUILTIN_TYPES.contains(&text) {
        return Some(("type", vec!["defaultLibrary"]));
    }
    // 模块别名的引用与声明同一 type
    if decls.import_aliases.contains(text) {
        return Some(("namespace", vec![]));
    }
    if let Some((kind, mods)) = decls.named.get(&token.start) {
        return Some((*kind, mods.clone()));
    }
    if let Some(keyword) = prev {
        if DECL_KEYWORDS.contains(&keyword) {
            let kind = match keyword {
                "record" => "struct",
                "class" => "class",
                "interface" => "interface",
                "type" => "type",
                _ => "function",
            };
            return Some((kind, vec!["declaration", "definition"]));
        }
        if matches!(keyword, "let" | "var" | "const") {
            let mut mods = vec!["declaration", "definition"];
            if keyword != "var" {
                mods.push("readonly");
            }
            return Some(("variable", mods));
        }
        if matches!(keyword, "." | "?.") {
            return Some(member(prev_prev, next, decls));
        }
    }

    if decls.variants.contains(text) {
        return Some(("enumMember", vec![]));
    }
    if let Some(kind) = decls.types.get(text) {
        return Some((*kind, vec![]));
    }
    if decls.fns.contains(text) {
        return Some(("function", vec![]));
    }
    if BUILTINS.contains(&text) {
        return Some(("function", vec!["defaultLibrary"]));
    }
    if next == Some("(") {
        return Some(("function", vec![]));
    }
    Some(("variable", vec![]))
}

/// 成员访问（.x / ?.x）。
///
/// 接收者是模块级类型名时加 static（不做类型推导）；标准库名字加 defaultLibrary。
fn member(
    receiver: Option<&str>,
    next: Option<&str>,
    decls: &Decls,
) -> (&'static str, Vec<&'static str>) {
    let is_call = next == Some("(");
    let type_receiver =
        receiver.is_some_and(|r| BUILTIN_TYPES.contains(&r) || decls.types.contains_key(r));
    let mut mods: Vec<&'static str> = Vec::new();
    if type_receiver {
        mods.push("static");
        if !is_call {
            mods.push("readonly");
        }
    }
    if type_receiver && receiver.is_some_and(|r| BUILTIN_TYPES.contains(&r)) {
        mods.push("defaultLibrary");
    } else if receiver == Some("builtIn") {
        mods.push("defaultLibrary");
    }
    (if is_call { "method" } else { "property" }, mods)
}

pub fn tokens_len(src: &str) -> usize {
    tokens_data(src).len() / 5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone)]
    struct Tok {
        line: u32,
        start: u32,
        len: u32,
        ty: String,
        mods: u32,
    }

    impl Tok {
        fn has(&self, name: &str) -> bool {
            match TOKEN_MODIFIERS.iter().position(|m| *m == name) {
                Some(i) => self.mods & (1 << i) != 0,
                None => false,
            }
        }
    }

    fn tokens(src: &str) -> Vec<Tok> {
        let data = tokens_data(src);
        let mut out = Vec::new();
        let (mut line, mut start) = (0u32, 0u32);
        for chunk in data.chunks(5) {
            line += chunk[0];
            if chunk[0] == 0 {
                start += chunk[1];
            } else {
                start = chunk[1];
            }
            out.push(Tok {
                line,
                start,
                len: chunk[2],
                ty: TOKEN_TYPES[chunk[3] as usize].to_string(),
                mods: chunk[4],
            });
        }
        out
    }

    /// 通用不变式：按 (line, start) 升序、互不重叠、长度非零。
    fn assert_well_formed(src: &str) -> Vec<Tok> {
        let tokens = tokens(src);
        let mut prev: Option<&Tok> = None;
        for token in &tokens {
            assert!(token.len > 0, "零长度 token: {token:?} in {src:?}");
            if let Some(p) = prev {
                if p.line == token.line {
                    assert!(
                        token.start >= p.start + p.len,
                        "同一行 token 重叠或乱序: {p:?} -> {token:?} in {src:?}"
                    );
                } else {
                    assert!(token.line > p.line, "行号倒退: {p:?} -> {token:?} in {src:?}");
                }
            }
            prev = Some(token);
        }
        tokens
    }

    #[test]
    fn classifies_declarations() {
        let src = "record Point {\n    x: Integer\n}\nfn area() -> Integer => 1\n";
        let tokens = assert_well_formed(src);
        let kinds: Vec<String> = tokens.iter().map(|t| t.ty.clone()).collect();
        assert!(kinds.contains(&"struct".to_string()), "{kinds:?}");
        assert!(kinds.contains(&"function".to_string()), "{kinds:?}");
    }

    #[test]
    fn classifies_variants_and_properties() {
        let src = "type Action = Attack | Defend\nlet a = Attack\nprint(a)\n";
        let kinds: Vec<String> = assert_well_formed(src).iter().map(|t| t.ty.clone()).collect();
        assert!(kinds.contains(&"enumMember".to_string()), "{kinds:?}");
    }

    /// 表达式层 `then`（0028「二·补」）：then 本身是 keyword，
    /// 且它之后的行仍然照常分类（高亮/大纲不能在这里断掉）。
    #[test]
    fn then_is_keyword_and_later_declarations_still_classify() {
        let src = "let v = (1 then 2)\nfn g() -> Integer => 3\nrecord Point {\n    x: Integer\n}\nprint(v)\nprint(g())\n";
        let tokens = assert_well_formed(src);
        assert!(
            tokens.iter().any(|t| t.len == 4 && t.ty == "keyword"),
            "then 应为 keyword: {:?}",
            tokens.iter().map(|t| (&t.ty, t.len)).collect::<Vec<_>>()
        );
        let kinds: Vec<&str> = tokens.iter().map(|t| t.ty.as_str()).collect();
        assert!(kinds.contains(&"function"), "{kinds:?}");
        assert!(kinds.contains(&"struct"), "{kinds:?}");
    }

    #[test]
    fn token_positions_are_delta_encoded() {
        let src = "let alpha = 1\nlet beta = 2\n";
        let tokens = assert_well_formed(src);
        assert!(tokens.iter().any(|t| t.line == 1), "{tokens:?}");
    }

    #[test]
    fn arithmetic_operators_are_sent() {
        let src = "let a = 1 + 2 * 3\n";
        let tokens = assert_well_formed(src);
        //             0123456789...
        assert!(
            tokens.iter().any(|t| t.ty == "operator" && t.start == 10 && t.len == 1),
            "{tokens:?}"
        );
        assert!(
            tokens.iter().any(|t| t.ty == "operator" && t.start == 14 && t.len == 1),
            "{tokens:?}"
        );
    }

    /// 关键字分类必须与 `describe --json` 同源：曾经手抄漏了 filled / namespace / using / xor，
    /// 导致 `filled` 被判成 variable、盖掉 TextMate 的关键字着色（用户实测「with 有高亮、filled 没有」）。
    #[test]
    fn keywords_cover_every_described_keyword() {
        let described: Vec<&str> = crate::parser::keyword_list();
        let set = super::keywords();
        let missing: Vec<&&str> = described.iter().filter(|w| !set.contains(**w)).collect();
        assert!(missing.is_empty(), "语义高亮缺关键字：{missing:?}");
    }

    #[test]
    fn filled_with_is_two_keywords() {
        let src = "let a = [ ... 3 ] filled with false\n";
        let tokens = assert_well_formed(src);
        for word in ["filled", "with"] {
            let at = src.find(word).expect("源里应有该词");
            assert!(
                tokens.iter().any(|t| t.ty == "keyword" && t.start as usize == at && t.len as usize == word.len()),
                "{word} 应是 keyword：{tokens:?}"
            );
        }
    }

    #[test]
    fn word_operators_are_not_keywords() {
        let src = "let cmp: Boolean = 1 < 2 and 2 <= 2\n";
        let tokens = assert_well_formed(src);
        // and 位于第 25 列
        assert!(
            tokens
                .iter()
                .any(|t| t.ty == "operator" && t.start == 25 && t.len == 3),
            "{tokens:?}"
        );
        assert!(
            !tokens.iter().any(|t| t.ty == "keyword" && t.start == 25),
            "{tokens:?}"
        );
    }

    #[test]
    fn mod_is_operator() {
        let src = "let k = 10 mod 3\n";
        let tokens = assert_well_formed(src);
        assert!(
            tokens
                .iter()
                .any(|t| t.ty == "operator" && t.start == 11 && t.len == 3),
            "{tokens:?}"
        );
    }

    #[test]
    fn import_path_is_namespace() {
        let src = "import @std/core/io\n";
        let tokens = assert_well_formed(src);
        let ns: Vec<&Tok> = tokens.iter().filter(|t| t.ty == "namespace").collect();
        assert_eq!(ns.len(), 1, "{tokens:?}");
        assert_eq!((ns[0].start, ns[0].len), (7, 12), "{tokens:?}");
        assert!(ns[0].has("declaration"), "{tokens:?}");
    }

    #[test]
    fn import_alias_is_namespace_with_default_library() {
        let src = "import @std/web/http as http\n";
        let tokens = assert_well_formed(src);
        let alias = tokens
            .iter()
            .find(|t| t.ty == "namespace" && t.start == 24)
            .unwrap_or_else(|| panic!("{tokens:?}"));
        assert_eq!(alias.len, 4, "{tokens:?}");
        assert!(
            alias.has("declaration") && alias.has("defaultLibrary"),
            "{tokens:?}"
        );
        assert!(
            tokens.iter().any(|t| t.ty == "namespace" && t.start == 7 && t.len == 13),
            "{tokens:?}"
        );
    }

    #[test]
    fn import_alias_reference_is_namespace() {
        let src = "import @std/web/http as http\nlet body = http.get(\"x\")\n";
        let tokens = assert_well_formed(src);
        let usage = tokens
            .iter()
            .find(|t| t.line == 1 && t.ty == "namespace")
            .unwrap_or_else(|| panic!("{tokens:?}"));
        assert_eq!((usage.start, usage.len), (11, 4), "{tokens:?}");
        assert!(!usage.has("declaration"), "{tokens:?}");
        assert!(tokens.iter().any(|t| t.ty == "method" && t.start == 16), "{tokens:?}");
    }

    #[test]
    fn named_import_bindings_are_variables() {
        let src = "import { read, write, exists } from @std/core/io\n";
        let tokens = assert_well_formed(src);
        for name_start in [9u32, 15, 22] {
            let t = tokens
                .iter()
                .find(|t| t.start == name_start)
                .unwrap_or_else(|| panic!("缺少列 {name_start}: {tokens:?}"));
            assert_eq!(t.ty, "variable", "{tokens:?}");
            assert!(t.has("declaration"), "{tokens:?}");
        }
        assert!(
            tokens
                .iter()
                .any(|t| t.ty == "namespace" && t.start == 36 && t.len == 12),
            "{tokens:?}"
        );
    }

    #[test]
    fn with_decorators_skip_numeric_suffix() {
        let src = "let x: integer with 32b, unsigned\n";
        let tokens = assert_well_formed(src);
        assert!(
            tokens
                .iter()
                .any(|t| t.ty == "type" && t.start == 7 && t.len == 7),
            "{tokens:?}"
        );
        assert!(
            tokens.iter().any(|t| t.ty == "keyword" && t.start == 15 && t.len == 4),
            "{tokens:?}"
        );
        let decorators: Vec<&Tok> = tokens.iter().filter(|t| t.ty == "decorator").collect();
        assert_eq!(decorators.len(), 1, "{tokens:?}");
        assert_eq!((decorators[0].start, decorators[0].len), (25, 8), "{tokens:?}");
    }

    #[test]
    fn decoration_set_members_are_decorators() {
        let src = "decoration-set @decorations/numbers { positive-only }\n";
        let tokens = assert_well_formed(src);
        let member = tokens
            .iter()
            .find(|t| t.ty == "decorator")
            .unwrap_or_else(|| panic!("{tokens:?}"));
        assert_eq!((member.start, member.len), (38, 13), "{tokens:?}");
        assert!(member.has("declaration"), "{tokens:?}");
        assert!(
            tokens.iter().any(|t| t.ty == "namespace" && t.start == 15 && t.len == 20),
            "{tokens:?}"
        );
    }

    #[test]
    fn built_in_object_is_default_library_variable() {
        let src = "builtIn.modules\n";
        let tokens = assert_well_formed(src);
        let built_in = tokens
            .iter()
            .find(|t| t.start == 0)
            .unwrap_or_else(|| panic!("{tokens:?}"));
        assert_eq!(built_in.ty, "variable", "{tokens:?}");
        assert!(built_in.has("defaultLibrary"), "{tokens:?}");
        let modules = tokens
            .iter()
            .find(|t| t.start == 8)
            .unwrap_or_else(|| panic!("{tokens:?}"));
        assert_eq!(modules.ty, "property", "{tokens:?}");
    }

    #[test]
    fn type_receiver_member_is_static() {
        let src = "Integer.parse(\"1\")\n";
        let tokens = assert_well_formed(src);
        let parse = tokens
            .iter()
            .find(|t| t.ty == "method")
            .unwrap_or_else(|| panic!("{tokens:?}"));
        assert_eq!((parse.start, parse.len), (8, 5), "{tokens:?}");
        assert!(parse.has("static") && parse.has("defaultLibrary"), "{tokens:?}");

        // 值接收者不带 static
        let tokens = assert_well_formed("scores.get(key: \"ada\")\n");
        let get = tokens
            .iter()
            .find(|t| t.start == 7)
            .unwrap_or_else(|| panic!("{tokens:?}"));
        assert_eq!(get.ty, "method", "{tokens:?}");
        assert!(!get.has("static") && !get.has("defaultLibrary"), "{tokens:?}");
    }

    #[test]
    fn utf16_positions_after_emoji() {
        // 字符串里含代理对：+ 在第 13 列、b 在第 15 列（UTF-16 code unit）
        let src = "let a = \"\u{1F600}\" + b\n";
        let tokens = assert_well_formed(src);
        assert!(
            tokens
                .iter()
                .any(|t| t.ty == "operator" && t.line == 0 && t.start == 13 && t.len == 1),
            "{tokens:?}"
        );
        assert!(
            tokens.iter().any(|t| t.line == 0 && t.start == 15 && t.len == 1),
            "{tokens:?}"
        );
    }

    #[test]
    fn examples_are_well_formed() {
        for src in [
            include_str!("../../../examples/basic/02-arithmetic.henosis"),
            include_str!("../../../examples/basic/13-numerics-and-decorators.henosis"),
            include_str!("../../../examples/basic/15-modules.henosis"),
        ] {
            assert_well_formed(src);
        }
    }
}
