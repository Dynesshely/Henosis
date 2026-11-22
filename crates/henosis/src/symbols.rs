//! 符号收集（语义层第一步）。
//!
//! 只做"把声明找出来并分作用域"，不做名字解析、不做类型检查。
//! 变量允许重复声明（语言规定后声明取代前值），函数/类型不允许。

use crate::parser::{Node, NodeKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub kind: &'static str,
    pub scope: usize,
    pub start: usize,
}

#[derive(Debug, Default)]
pub struct SymbolTable {
    pub symbols: Vec<Symbol>,
    /// 同一作用域内重复定义的函数 / 类型
    pub duplicates: Vec<Symbol>,
}

const UNIQUE_KINDS: &[&str] = &["fn", "class", "record", "interface", "type", "view", "macro"];

pub fn collect(root: &Node) -> SymbolTable {
    let mut table = SymbolTable::default();
    let mut next_scope = 1usize;
    walk(root, None, 0, &mut table, &mut next_scope);
    table
}

fn kind_name(node: &Node, parent: Option<NodeKind>) -> Option<&'static str> {
    Some(match node.kind {
        NodeKind::Fn => "fn",
        NodeKind::Class => "class",
        NodeKind::Record => "record",
        NodeKind::Interface => "interface",
        NodeKind::TypeAlias => "type",
        NodeKind::View => "view",
        NodeKind::Macro => "macro",
        NodeKind::Decl => "binding",
        NodeKind::Field if parent == Some(NodeKind::Block) => "field",
        NodeKind::Param if parent == Some(NodeKind::Fn) => "param",
        _ => return None,
    })
}

fn walk(
    node: &Node,
    parent: Option<NodeKind>,
    scope: usize,
    table: &mut SymbolTable,
    next_scope: &mut usize,
) {
    if let Some(name) = node.text.clone() {
        if let Some(kind) = kind_name(node, parent) {
            let symbol = Symbol {
                name,
                kind,
                scope,
                start: node.start,
            };
            if UNIQUE_KINDS.contains(&kind)
                && table
                    .symbols
                    .iter()
                    .any(|s| s.scope == scope && s.name == symbol.name && UNIQUE_KINDS.contains(&s.kind))
            {
                table.duplicates.push(symbol.clone());
            }
            table.symbols.push(symbol);
        }
    }

    // 进入新作用域
    let child_scope = if matches!(node.kind, NodeKind::Fn)
        || (node.kind == NodeKind::Block
            && node.text.as_deref() == Some("type-body"))
    {
        let id = *next_scope;
        *next_scope += 1;
        id
    } else {
        scope
    };

    for child in &node.children {
        walk(child, Some(node.kind), child_scope, table, next_scope);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;

    #[test]
    fn duplicate_fn_detected() {
        let table = collect(&parse("fn f() {}\nfn f() {}\n").root);
        assert_eq!(table.duplicates.len(), 1);
        assert_eq!(table.duplicates[0].name, "f");
    }

    #[test]
    fn variable_redeclaration_is_allowed() {
        let table = collect(&parse("let a = 1\nlet a = 2\n").root);
        assert!(table.duplicates.is_empty());
        assert_eq!(table.symbols.len(), 2);
    }

    #[test]
    fn fields_live_in_type_scope() {
        let table = collect(&parse("record R {\n    a: Integer\n}\n").root);
        let record = table.symbols.iter().find(|s| s.name == "R").unwrap();
        let field = table.symbols.iter().find(|s| s.name == "a").unwrap();
        assert_ne!(record.scope, field.scope);
        assert_eq!(record.kind, "record");
        assert_eq!(field.kind, "field");
    }

    #[test]
    fn params_live_in_fn_scope() {
        let table = collect(&parse("fn f(x: Integer) {\n    let y = x\n}\n").root);
        let param = table.symbols.iter().find(|s| s.name == "x").unwrap();
        let local = table.symbols.iter().find(|s| s.name == "y").unwrap();
        assert_eq!(param.kind, "param");
        assert_eq!(param.scope, local.scope);
    }
}
