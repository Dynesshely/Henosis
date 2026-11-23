//! 无损具体语法树（CST）。
//!
//! 不变量：按顺序拼接所有叶子（含空白与注释）恰好等于源码。
//! AST 负责结构，CST 负责"一个字节都不丢"。

use crate::lexer::{Token, TokenKind};
use crate::parser::{Node, NodeKind};

#[derive(Debug, Clone)]
pub enum CstChild {
    Node(CstNode),
    Token { start: usize, trivia: bool },
}

#[derive(Debug, Clone)]
pub struct CstNode {
    pub kind: NodeKind,
    pub start: usize,
    pub end: usize,
    pub text: Option<String>,
    pub children: Vec<CstChild>,
}

impl CstNode {
    pub fn reconstruct(&self, src: &str, full: &[Token]) -> String {
        let mut out = String::new();
        self.collect(src, full, &mut out);
        out
    }

    fn collect(&self, src: &str, full: &[Token], out: &mut String) {
        for child in &self.children {
            match child {
                CstChild::Node(node) => node.collect(src, full, out),
                CstChild::Token { start, .. } => {
                    if let Some(token) = full.get(*start) {
                        out.push_str(&src[token.start.min(src.len())..token.end.min(src.len())]);
                    }
                }
            }
        }
    }

    pub fn trivia_count(&self) -> usize {
        let mut count = 0;
        for child in &self.children {
            match child {
                CstChild::Node(node) => count += node.trivia_count(),
                CstChild::Token { trivia, .. } => {
                    if *trivia {
                        count += 1;
                    }
                }
            }
        }
        count
    }
}

struct Builder<'a> {
    src: &'a str,
    full: &'a [Token],
    ast: &'a [Token],
    pos: usize,
}

pub fn build(src: &str, full: &[Token], ast: &[Token], root: &Node) -> CstNode {
    let mut builder = Builder {
        src,
        full,
        ast,
        pos: 0,
    };
    builder.node(root)
}

impl<'a> Builder<'a> {
    fn byte_start(&self, token_index: usize) -> usize {
        self.ast
            .get(token_index)
            .map(|t| t.start)
            .unwrap_or(self.src.len())
    }

    fn byte_end(&self, node: &Node) -> usize {
        if node.end > node.start {
            self.ast
                .get(node.end - 1)
                .map(|t| t.end)
                .unwrap_or(self.src.len())
        } else {
            self.byte_start(node.start)
        }
    }

    fn node(&mut self, node: &Node) -> CstNode {
        let end_byte = self.byte_end(node);
        let mut children: Vec<CstChild> = Vec::new();
        let mut ordered: Vec<&Node> = node.children.iter().collect();
        ordered.sort_by_key(|c| c.start);

        for child in ordered {
            let child_start = self.byte_start(child.start);
            while self.pos < self.full.len() && self.full[self.pos].start < child_start {
                let trivia = is_trivia(&self.full[self.pos]);
                children.push(CstChild::Token { start: self.pos, trivia });
                self.pos += 1;
            }
            let child_end = self.byte_end(child);
            let built = self.node(child);
            children.push(CstChild::Node(built));
            // 子节点已经吃掉它覆盖的 token
            while self.pos < self.full.len() && self.full[self.pos].start < child_end {
                self.pos += 1;
            }
        }

        while self.pos < self.full.len() && self.full[self.pos].start < end_byte {
            let trivia = is_trivia(&self.full[self.pos]);
            children.push(CstChild::Token { start: self.pos, trivia });
            self.pos += 1;
        }

        CstNode {
            kind: node.kind,
            start: node.start,
            end: node.end,
            text: node.text.clone(),
            children,
        }
    }
}

fn is_trivia(token: &Token) -> bool {
    matches!(
        token.kind,
        TokenKind::Whitespace | TokenKind::Comment | TokenKind::Newline
    )
}

pub fn roundtrip_matches(src: &str, full: &[Token], cst: &CstNode) -> bool {
    cst.reconstruct(src, full) == src
}

/// 该行是否开启一个「无花括号的单语句循环体」头部。
///
/// 0004：`for` / `while` 后只有一条语句时可省略大括号。`for(i) => stmt` 是标记
/// 语句而不是循环体头部，必须排除。保守起见，头部行里出现 `{` 就不当无花括号体。
fn is_braceless_loop_header(trimmed: &str) -> bool {
    let head = if let Some(rest) = trimmed.strip_prefix("for") {
        // for(i) / for(i) => stmt 是标记形式
        if rest.starts_with('(') {
            return false;
        }
        rest
    } else if let Some(rest) = trimmed.strip_prefix("while") {
        rest
    } else {
        return false;
    };
    if !head.starts_with(char::is_whitespace) {
        return false;
    }
    !trimmed.contains('{')
}

/// 每一行开头应处的嵌套深度（用于缩进重排）。
///
/// 括号深度之外，无花括号的单语句循环体（`for` / `while` 头部不带 `{`）也要
/// 多缩进一级；单语句体只影响紧接的一行，块状体则跟随到配对花括号结束。
pub fn line_depths(src: &str, _full: &[Token]) -> Vec<usize> {
    let lines: Vec<&str> = src.lines().collect();
    let mut depths = vec![0usize; lines.len().max(1)];
    let mut depth = 0usize;
    // 尚未结束的无花括号循环体：记各自头部所在行的花括号深度。
    let mut bodies: Vec<usize> = Vec::new();

    for (index, raw) in lines.iter().enumerate() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        let dedent =
            trimmed.starts_with('}') || trimmed.starts_with(')') || trimmed.starts_with(']');
        let base = if dedent { depth.saturating_sub(1) } else { depth };
        if let Some(slot) = depths.get_mut(index) {
            *slot = base + bodies.len();
        }

        for c in line.chars() {
            match c {
                '{' | '(' | '[' => depth += 1,
                '}' | ')' | ']' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }

        // 收掉已经结束的循环体：单语句体在本行之后结束；开了块的体要等深度回到头部
        // 那一层才算结束（`if` 体内仍算循环体内容）。
        bodies.retain(|base| depth > *base);

        if is_braceless_loop_header(trimmed) {
            bodies.push(depth);
        }
    }
    depths
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;

    fn parts_of(src: &str) -> (Vec<Token>, Vec<Token>, CstNode) {
        let parsed = parse(src);
        let full = crate::lexer::lex(src).unwrap_or_default();
        let ast = parsed.tokens.clone();
        let cst = build(src, &full, &ast, &parsed.root);
        (full, ast, cst)
    }

    #[test]
    fn roundtrip_is_lossless() {
        let src = "fn f(a: Integer) -> Integer {\n    // 注释也算叶子\n    let x = a + 1\n    x\n}\n";
        let (full, _, cst) = parts_of(src);
        assert_eq!(cst.reconstruct(src, &full), src);
    }

    #[test]
    fn keeps_trivia() {
        let src = "let a = 1 // 尾注释\n\nlet b = 2\n";
        let (full, _, cst) = parts_of(src);
        assert_eq!(cst.reconstruct(src, &full), src);
        assert!(cst.trivia_count() > 0);
    }

    #[test]
    fn line_depths_track_braces() {
        let src = "fn f() {\n    let a = 1\n    if a == 1 {\n        print(a)\n    }\n}\n";
        let full = crate::lexer::lex(src).unwrap_or_default();
        let depths = line_depths(src, &full);
        assert_eq!(depths[0], 0);
        assert_eq!(depths[1], 1);
        assert_eq!(depths[3], 2);
        assert_eq!(depths[4], 1);
        assert_eq!(depths[5], 0);
    }

    /// 0004：无花括号的单语句循环体要计入缩进层级。
    #[test]
    fn braceless_loop_body_gets_one_more_level() {
        let src = "for i in 1...n\nparent[i] = i\n";
        let full = crate::lexer::lex(src).unwrap_or_default();
        let depths = line_depths(src, &full);
        assert_eq!(depths[0], 0);
        assert_eq!(depths[1], 1);
    }

    /// 循环体只有一行时，不能把缩进泄漏到后续行。
    #[test]
    fn braceless_loop_body_does_not_leak_to_next_line() {
        let src = "for i in 1...n\nparent[i] = i\nprint(1)\n";
        let full = crate::lexer::lex(src).unwrap_or_default();
        let depths = line_depths(src, &full);
        assert_eq!(depths[1], 1);
        assert_eq!(depths[2], 0);
    }

    /// 体是块时，缩进跟随到配对花括号结束。
    #[test]
    fn braceless_loop_with_block_body_tracks_block() {
        let src = "for i in xs\nif i > 0 {\nprint(i)\n}\nprint(0)\n";
        let full = crate::lexer::lex(src).unwrap_or_default();
        let depths = line_depths(src, &full);
        assert_eq!(depths[0], 0);
        assert_eq!(depths[1], 1);
        assert_eq!(depths[2], 2);
        assert_eq!(depths[3], 1);
        assert_eq!(depths[4], 0);
    }

    /// `for(i) => stmt` 是标记语句，不是无花括号循环体头部。
    #[test]
    fn for_marker_is_not_a_loop_header() {
        let src = "for(i) => var m = i\nprint(m)\n";
        let full = crate::lexer::lex(src).unwrap_or_default();
        let depths = line_depths(src, &full);
        assert_eq!(depths[1], 0);
    }
}
