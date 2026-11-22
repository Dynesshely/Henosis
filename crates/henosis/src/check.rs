//! 类型检查骨架（第一阶段：调用实参数目）。

use crate::parser::{Node, NodeKind};
use crate::symbols::{Resolution, SymbolTable, resolve};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckError {
    pub start: usize,
    pub message: String,
}

pub fn check(root: &Node, table: &SymbolTable) -> Vec<CheckError> {
    let resolution = resolve(root, table);
    let mut errors = Vec::new();
    walk(root, root, table, &resolution, &mut errors);
    errors
}

#[derive(Debug, Default)]
struct Signature {
    required: usize,
    total: usize,
    names: Vec<String>,
}

fn signature_of(fn_node: &Node) -> Signature {
    let params: Vec<&Node> = fn_node
        .children
        .iter()
        .filter(|c| c.kind == NodeKind::Param)
        .collect();
    let required = params
        .iter()
        .filter(|p| !p.children.iter().any(|c| c.kind == NodeKind::DefaultValue))
        .count();
    Signature {
        required,
        total: params.len(),
        names: params
            .iter()
            .map(|p| p.text.clone().unwrap_or_default())
            .collect(),
    }
}

fn walk(
    node: &Node,
    root: &Node,
    table: &SymbolTable,
    resolution: &Resolution,
    errors: &mut Vec<CheckError>,
) {
    if node.kind == NodeKind::Call {
        check_call(node, root, table, resolution, errors);
    }
    for child in &node.children {
        walk(child, root, table, resolution, errors);
    }
}

fn find_fn<'a>(root: &'a Node, table: &SymbolTable, target: usize) -> Option<&'a Node> {
    let start = table.symbols.get(target)?.start;
    fn search<'a>(node: &'a Node, start: usize) -> Option<&'a Node> {
        if node.kind == NodeKind::Fn && node.start == start {
            return Some(node);
        }
        for child in &node.children {
            if let Some(found) = search(child, start) {
                return Some(found);
            }
        }
        None
    }
    search(root, start)
}

fn check_call(
    call: &Node,
    root: &Node,
    table: &SymbolTable,
    resolution: &Resolution,
    errors: &mut Vec<CheckError>,
) {
    let Some(callee) = call.children.first() else { return };
    if callee.kind != NodeKind::Name {
        return;
    }
    let Some(name) = callee.text.as_deref() else { return };
    let Some(target) = resolution
        .resolved
        .iter()
        .find(|r| r.name == name)
        .map(|r| r.target)
    else {
        return;
    };
    if table.symbols[target].kind != "fn" {
        return;
    }
    let Some(fn_node) = find_fn(root, table, target) else { return };
    let signature = signature_of(fn_node);

    let args: Vec<&Node> = call
        .children
        .iter()
        .skip(1)
        .filter(|c| c.kind == NodeKind::Param)
        .collect();
    let positional = args.iter().filter(|a| a.text.is_none()).count();
    let mut named: Vec<&str> = args.iter().filter_map(|a| a.text.as_deref()).collect();
    named.sort_unstable();
    named.dedup();

    for arg_name in &named {
        if !signature.names.iter().any(|n| n == arg_name) {
            errors.push(CheckError {
                start: call.start,
                message: format!("{name} 没有名为 {arg_name} 的形参"),
            });
        }
    }
    let provided = positional + named.len();
    if provided < signature.required {
        errors.push(CheckError {
            start: call.start,
            message: format!(
                "{name} 实参过少：至少需要 {} 个，实际 {} 个",
                signature.required, provided
            ),
        });
    }
    if provided > signature.total {
        errors.push(CheckError {
            start: call.start,
            message: format!(
                "{name} 实参过多：最多 {} 个，实际 {} 个",
                signature.total, provided
            ),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;
    use crate::symbols::collect;

    fn errors_of(src: &str) -> Vec<CheckError> {
        let root = parse(src).root;
        let table = collect(&root);
        check(&root, &table)
    }

    #[test]
    fn too_few_arguments() {
        let errors = errors_of("fn f(a: Integer, b: Integer) -> Integer => a\nf(1)\n");
        assert_eq!(errors.len(), 1);
        assert!(errors[0].message.contains("实参过少"), "{:?}", errors);
    }

    #[test]
    fn too_many_arguments() {
        let errors = errors_of("fn f(a: Integer) -> Integer => a\nf(1, 2)\n");
        assert_eq!(errors.len(), 1);
        assert!(errors[0].message.contains("实参过多"), "{:?}", errors);
    }

    #[test]
    fn default_argument_is_optional() {
        let errors = errors_of("fn f(a: Integer, b: Integer = 1) -> Integer => a\nf(1)\n");
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn named_argument_must_exist() {
        let errors = errors_of("fn f(a: Integer) -> Integer => a\nf(b: 1)\n");
        assert_eq!(errors.len(), 1);
        assert!(errors[0].message.contains("没有名为"), "{errors:?}");
    }

    #[test]
    fn unknown_callee_is_ignored() {
        let errors = errors_of("print(1)\n");
        assert!(errors.is_empty());
    }
}
