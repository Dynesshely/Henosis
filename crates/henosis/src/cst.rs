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

/// 每一行开头应处的嵌套深度（用于缩进重排）。
pub fn line_depths(src: &str, full: &[Token]) -> Vec<usize> {
    let mut depths = vec![0usize; src.lines().count().max(1)];
    let mut depth = 0usize;
    let mut line = 0usize;
    let mut at_line_start = true;

    for token in full {
        if token.kind == TokenKind::Eof {
            break;
        }
        let text = &src[token.start.min(src.len())..token.end.min(src.len())];
        if at_line_start && !text.trim().is_empty() {
            let d = if text.starts_with('}') || text.starts_with(')') || text.starts_with(']') {
                depth.saturating_sub(1)
            } else {
                depth
            };
            if let Some(slot) = depths.get_mut(line) {
                *slot = d;
            }
            at_line_start = false;
        }
        for c in text.chars() {
            match c {
                '{' | '(' | '[' => depth += 1,
                '}' | ')' | ']' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        let newlines = text.matches('\n').count();
        if newlines > 0 {
            line += newlines;
            at_line_start = true;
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
}
