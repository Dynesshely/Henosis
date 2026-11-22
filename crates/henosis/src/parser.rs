//! 解析器（M2a）：模块与语句结构。
//!
//! 本阶段只做**结构**：识别顶层项与块语句，表达式作为不透明区间保留。
//! 目的是先让 corpus 的骨架全部走通，并把括号不平衡等问题变成诊断。

use crate::lexer::{Token, TokenKind, lex};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diag {
    pub start: usize,
    pub end: usize,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Module,
    Import,
    Decl,
    TypeAlias,
    Fn,
    Class,
    Record,
    Interface,
    Extend,
    Test,
    Macro,
    DecorationSet,
    View,
    Transaction,
    For,
    While,
    If,
    Switch,
    Block,
    ExprStmt,
}

impl NodeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            NodeKind::Module => "Module",
            NodeKind::Import => "Import",
            NodeKind::Decl => "Decl",
            NodeKind::TypeAlias => "TypeAlias",
            NodeKind::Fn => "Fn",
            NodeKind::Class => "Class",
            NodeKind::Record => "Record",
            NodeKind::Interface => "Interface",
            NodeKind::Extend => "Extend",
            NodeKind::Test => "Test",
            NodeKind::Macro => "Macro",
            NodeKind::DecorationSet => "DecorationSet",
            NodeKind::View => "View",
            NodeKind::Transaction => "Transaction",
            NodeKind::For => "For",
            NodeKind::While => "While",
            NodeKind::If => "If",
            NodeKind::Switch => "Switch",
            NodeKind::Block => "Block",
            NodeKind::ExprStmt => "ExprStmt",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Node {
    pub kind: NodeKind,
    /// token 区间（指向剔除空白与注释后的 token 流）
    pub start: usize,
    pub end: usize,
    pub children: Vec<Node>,
}

#[derive(Debug)]
pub struct ParseResult {
    pub root: Node,
    pub diags: Vec<Diag>,
    pub tokens: Vec<Token>,
    pub src_len: usize,
}

pub fn parse(src: &str) -> ParseResult {
    let mut tokens: Vec<Token> = lex(src)
        .unwrap_or_default()
        .into_iter()
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))
        .collect();
    if tokens.last().map(|t| t.kind) != Some(TokenKind::Eof) {
        tokens.push(Token {
            kind: TokenKind::Eof,
            start: src.len(),
            end: src.len(),
        });
    }
    let mut parser = Parser {
        src,
        tokens: &tokens,
        pos: 0,
        diags: Vec::new(),
    };
    let root = parser.parse_module();
    ParseResult {
        root,
        diags: parser.diags,
        tokens,
        src_len: src.len(),
    }
}

const BLOCK_KEYWORDS: &[&str] = &[
    "fn",
    "function",
    "class",
    "record",
    "interface",
    "extend",
    "macro",
    "comptime",
    "test",
    "snapshot",
    "decoration-set",
    "view",
    "transaction",
];

struct Parser<'a> {
    src: &'a str,
    tokens: &'a [Token],
    pos: usize,
    diags: Vec<Diag>,
}

impl<'a> Parser<'a> {
    fn kind(&self) -> TokenKind {
        self.tokens[self.pos].kind
    }

    fn text(&self) -> &'a str {
        self.tokens[self.pos].text(self.src)
    }

    fn text_at(&self, i: usize) -> &'a str {
        match self.tokens.get(i) {
            Some(t) => t.text(self.src),
            None => "",
        }
    }

    fn at_eof(&self) -> bool {
        self.kind() == TokenKind::Eof
    }

    fn skip_newlines(&mut self) {
        while self.kind() == TokenKind::Newline {
            self.pos += 1;
        }
    }

    fn diag(&mut self, message: impl Into<String>) {
        let t = &self.tokens[self.pos.min(self.tokens.len() - 1)];
        self.diags.push(Diag {
            start: t.start,
            end: t.end,
            message: message.into(),
        });
    }

    fn parse_module(&mut self) -> Node {
        let start = self.pos;
        let mut children = Vec::new();
        loop {
            self.skip_newlines();
            if self.at_eof() {
                break;
            }
            if self.kind() == TokenKind::Punct && self.text() == "}" {
                self.diag("多余的 }");
                self.pos += 1;
                continue;
            }
            let before = self.pos;
            match self.parse_stmt() {
                Some(node) => {
                    children.push(node);
                    if self.pos == before {
                        self.diag("解析无法推进");
                        self.pos += 1;
                    }
                }
                None => break,
            }
        }
        Node {
            kind: NodeKind::Module,
            start,
            end: self.pos,
            children,
        }
    }

    fn parse_stmt(&mut self) -> Option<Node> {
        self.skip_newlines();
        if self.at_eof() || self.text() == "}" {
            return None;
        }
        let start = self.pos;
        let first = self.text();

        if first == "import" {
            self.consume_line();
            return Some(self.node(NodeKind::Import, start));
        }
        if first == "type" {
            self.consume_line();
            return Some(self.node(NodeKind::TypeAlias, start));
        }
        if matches!(first, "let" | "var" | "const") {
            self.consume_expression_until_line_end();
            return Some(self.node(NodeKind::Decl, start));
        }
        if BLOCK_KEYWORDS.contains(&first) {
            return Some(self.parse_block_stmt(start, kind_for(first)));
        }
        if matches!(first, "for" | "while" | "if" | "switch") {
            return Some(self.parse_control(start, first));
        }
        if self.call_shape_followed_by_block() {
            return Some(self.parse_block_stmt(start, NodeKind::Fn));
        }
        self.consume_expression_until_line_end();
        Some(self.node(NodeKind::ExprStmt, start))
    }

    fn node(&self, kind: NodeKind, start: usize) -> Node {
        Node {
            kind,
            start,
            end: self.pos,
            children: Vec::new(),
        }
    }

    fn parse_block_stmt(&mut self, start: usize, kind: NodeKind) -> Node {
        let mut children = Vec::new();
        let mut depth = 0i32;
        while !self.at_eof() {
            let kind_here = self.kind();
            if kind_here == TokenKind::Punct {
                match self.text() {
                    "(" | "[" => depth += 1,
                    ")" | "]" => depth -= 1,
                    "{" if depth <= 0 => {
                        children.push(self.parse_block());
                        break;
                    }
                    _ => {}
                }
            } else if kind_here == TokenKind::Newline && depth <= 0 {
                break;
            }
            self.pos += 1;
        }
        Node {
            kind,
            start,
            end: self.pos,
            children,
        }
    }

    fn parse_control(&mut self, start: usize, keyword: &str) -> Node {
        let kind = match keyword {
            "for" => NodeKind::For,
            "while" => NodeKind::While,
            "if" => NodeKind::If,
            _ => NodeKind::Switch,
        };
        let mut children = Vec::new();
        let mut depth = 0i32;
        while !self.at_eof() {
            if self.kind() == TokenKind::Punct {
                match self.text() {
                    "(" | "[" => depth += 1,
                    ")" | "]" => depth -= 1,
                    _ => {}
                }
            }
            if self.kind() == TokenKind::Punct && self.text() == "{" && depth <= 0 {
                children.push(self.parse_block());
                if kind == NodeKind::If {
                    let save = self.pos;
                    self.skip_newlines();
                    if self.text() == "else" {
                        self.pos += 1;
                        self.skip_newlines();
                        if self.text() == "{" {
                            children.push(self.parse_block());
                        } else {
                            self.consume_expression_until_line_end();
                        }
                        continue;
                    }
                    self.pos = save;
                }
                break;
            }
            if self.kind() == TokenKind::Newline {
                break;
            }
            self.pos += 1;
        }
        Node {
            kind,
            start,
            end: self.pos,
            children,
        }
    }

    fn parse_block(&mut self) -> Node {
        let start = self.pos;
        self.pos += 1; // consume '{'
        let mut children = Vec::new();
        loop {
            self.skip_newlines();
            if self.at_eof() {
                self.diag("块未闭合：缺少 }");
                break;
            }
            if self.text() == "}" {
                self.pos += 1;
                break;
            }
            let before = self.pos;
            match self.parse_stmt() {
                Some(node) => {
                    children.push(node);
                    if self.pos == before {
                        self.diag("解析无法推进");
                        self.pos += 1;
                    }
                }
                None => break,
            }
        }
        Node {
            kind: NodeKind::Block,
            start,
            end: self.pos,
            children,
        }
    }

    fn consume_expression_until_line_end(&mut self) {
        let mut depth = 0i32;
        while !self.at_eof() {
            let kind = self.kind();
            if kind == TokenKind::Newline {
                if depth > 0 {
                    self.pos += 1;
                    continue;
                }
                let mut look = self.pos + 1;
                while self.tokens.get(look).map(|t| t.kind) == Some(TokenKind::Newline) {
                    look += 1;
                }
                let next = self.text_at(look);
                if next == "." || next == "|>" {
                    self.pos = look;
                    continue;
                }
                break;
            }
            if kind == TokenKind::Punct {
                match self.text() {
                    "(" | "[" | "{" => depth += 1,
                    ")" | "]" | "}" => {
                        if depth == 0 {
                            break;
                        }
                        depth -= 1;
                    }
                    _ => {}
                }
            }
            self.pos += 1;
        }
        if depth > 0 {
            self.diag("括号未闭合");
        }
    }

    fn consume_line(&mut self) {
        while !self.at_eof() && self.kind() != TokenKind::Newline {
            self.pos += 1;
        }
        self.skip_newlines();
    }

    fn call_shape_followed_by_block(&self) -> bool {
        if self.kind() != TokenKind::Ident {
            return false;
        }
        if self.text_at(self.pos + 1) != "(" {
            return false;
        }
        let mut depth = 0i32;
        let mut i = self.pos + 1;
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
            if self.tokens[i].kind == TokenKind::Eof {
                return false;
            }
            i += 1;
        }
        self.text_at(i) == "{"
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
