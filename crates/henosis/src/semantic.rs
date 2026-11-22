//! 语义高亮：把标识符按语义分类成 LSP semanticTokens。
//!
//! 只处理标识符；字符串、数字、注释交给 TextMate（避免重复上色）。

use crate::lexer::{lex, TokenKind};
use crate::parser::{Node, NodeKind, parse};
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

#[derive(Default)]
struct Decls {
    fns: HashSet<String>,
    types: HashMap<String, &'static str>,
    variants: HashSet<String>,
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

const KEYWORDS: &[&str] = &[
    "let", "var", "const", "fn", "function", "class", "record", "interface", "extend",
    "implements", "extends", "override", "macro", "comptime", "import", "as", "from",
    "for", "in", "while", "if", "then", "else", "switch", "when", "return", "break",
    "continue", "test", "snapshot", "view", "transaction", "on", "fail", "expect",
    "with", "quote", "builtIn", "true", "false", "null", "and", "or", "not", "is",
    "by", "ref", "value",
];

const BUILTIN_TYPES: &[&str] = &[
    "Integer", "int", "Number", "number", "String", "string", "Boolean", "bool",
    "Decimal", "decimal", "List", "Map", "Result", "None", "DateTime", "Duration",
];

/// 生成 semanticTokens 的 data 数组（已按 LSP 的 delta 编码）。
pub fn tokens_data(src: &str) -> Vec<u32> {
    let parsed = parse(src);
    let decls = collect_decls(&parsed.root, &parsed.tokens);
    let all = lex(src).unwrap_or_default();

    let mut data: Vec<u32> = Vec::new();
    let mut prev_line = 0u32;
    let mut prev_start = 0u32;
    let mut line = 0u32;
    let mut character = 0u32;

    let mut prev_text: Option<String> = None;
    let mut prev_prev_text: Option<String> = None;
    let mut index = 0usize;

    while index < all.len() {
        let token = &all[index];
        let text = &src[token.start.min(src.len())..token.end.min(src.len())];

        if matches!(token.kind, TokenKind::Whitespace | TokenKind::Newline) {
            for c in text.chars() {
                if c == '\n' {
                    line += 1;
                    character = 0;
                } else {
                    character += 1;
                }
            }
            index += 1;
            continue;
        }

        if token.kind == TokenKind::Eof {
            break;
        }

        let kind = if token.kind == TokenKind::Ident {
            classify(src, token, text, prev_text.as_deref(), &decls, &all, index)
        } else {
            None
        };

        if let Some((type_name, modifiers)) = kind {
            let length = text.chars().count() as u32;
            let delta_line = line - prev_line;
            let delta_start = if delta_line == 0 {
                character - prev_start
            } else {
                character
            };
            data.push(delta_line);
            data.push(delta_start);
            data.push(length);
            data.push(type_index(type_name));
            data.push(modifier_bits(&modifiers));
            prev_line = line;
            prev_start = character;
        }

        for c in text.chars() {
            character += 1;
            let _ = c;
        }
        prev_prev_text = prev_text.clone();
        prev_text = Some(text.to_string());
        index += 1;
    }

    data
}

fn classify(
    src: &str,
    token: &crate::lexer::Token,
    text: &str,
    prev: Option<&str>,
    decls: &Decls,
    all: &[crate::lexer::Token],
    index: usize,
) -> Option<(&'static str, Vec<&'static str>)> {
    // type 是上下文关键字：只有后接 PascalCase 名字时才当关键字
    if text == "type"
        && next_text(src, all, index).is_some_and(|next| {
            next.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        })
    {
        return Some(("keyword", vec![]));
    }
    if KEYWORDS.contains(&text) {
        return Some(("keyword", vec![]));
    }
    if BUILTIN_TYPES.contains(&text) {
        return Some(("type", vec!["defaultLibrary"]));
    }
    if let Some((kind, mods)) = decls.named.get(&token.start) {
        return Some((kind, mods.clone()));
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
            let is_call = next_text(src, all, index).as_deref() == Some("(");
            return Some((if is_call { "method" } else { "property" }, vec![]));
        }
    }

    if decls.variants.contains(text) {
        return Some(("enumMember", vec![]));
    }
    if let Some(kind) = decls.types.get(text) {
        return Some((kind, vec![]));
    }
    if decls.fns.contains(text) {
        return Some(("function", vec![]));
    }
    if BUILTINS.contains(&text) {
        return Some(("function", vec!["defaultLibrary"]));
    }
    if next_text(src, all, index).as_deref() == Some("(") {
        return Some(("function", vec![]));
    }
    Some(("variable", vec![]))
}

fn next_text(src: &str, all: &[crate::lexer::Token], index: usize) -> Option<String> {
    let mut i = index + 1;
    while i < all.len() {
        if !matches!(
            all[i].kind,
            TokenKind::Whitespace | TokenKind::Newline | TokenKind::Comment
        ) {
            let token = &all[i];
            return Some(src[token.start.min(src.len())..token.end.min(src.len())].to_string());
        }
        i += 1;
    }
    None
}

pub fn tokens_len(src: &str) -> usize {
    tokens_data(src).len() / 5
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(src: &str) -> Vec<(u32, u32, u32, String)> {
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
            out.push((line, start, chunk[2], TOKEN_TYPES[chunk[3] as usize].to_string()));
        }
        out
    }

    #[test]
    fn classifies_declarations() {
        let src = "record Point {\n    x: Integer\n}\nfn area() -> Integer => 1\n";
        let tokens = decode(src);
        let kinds: Vec<String> = tokens.iter().map(|t| t.3.clone()).collect();
        assert!(kinds.contains(&"struct".to_string()), "{kinds:?}");
        assert!(kinds.contains(&"function".to_string()), "{kinds:?}");
    }

    #[test]
    fn classifies_variants_and_properties() {
        let src = "type Action = Attack | Defend\nlet a = Attack\nprint(a)\n";
        let kinds: Vec<String> = decode(src).iter().map(|t| t.3.clone()).collect();
        assert!(kinds.contains(&"enumMember".to_string()), "{kinds:?}");
    }

    #[test]
    fn token_positions_are_delta_encoded() {
        let src = "let alpha = 1\nlet beta = 2\n";
        let tokens = decode(src);
        assert!(tokens.iter().any(|t| t.0 == 1), "{tokens:?}");
    }
}
