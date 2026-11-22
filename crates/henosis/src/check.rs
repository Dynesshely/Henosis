//! 类型检查骨架（第一阶段：调用实参数目）。

use crate::parser::{Node, NodeKind};
use crate::symbols::{Resolution, SymbolTable, resolve};
use std::collections::{HashMap, HashSet};

/// 任何类型上都不会报错的成员：语言内建或标准库约定。
const UNIVERSAL_MEMBERS: &[&str] = &[
    "clone", "to", "format", "length", "isEmpty", "toString", "equals", "hash", "okOr", "map",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckError {
    pub start: usize,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
enum Ty {
    Named(String),
    Generic(String, Vec<Ty>),
    Nullable(Box<Ty>),
    Unknown,
}

fn ty_from_node(node: &Node) -> Ty {
    match node.kind {
        NodeKind::Type => {
            let base = node.text.clone().unwrap_or_default();
            if node.children.is_empty() {
                Ty::Named(base)
            } else {
                Ty::Generic(base, node.children.iter().map(ty_from_node).collect())
            }
        }
        NodeKind::TypeNullable => node
            .children
            .first()
            .map(|c| Ty::Nullable(Box::new(ty_from_node(c))))
            .unwrap_or(Ty::Unknown),
        NodeKind::DecoratedType => node
            .children
            .first()
            .map(ty_from_node)
            .unwrap_or(Ty::Unknown),
        _ => Ty::Unknown,
    }
}

fn annotation_of(node: &Node) -> Option<Ty> {
    node.children
        .iter()
        .find(|c| {
            matches!(
                c.kind,
                NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
            )
        })
        .map(ty_from_node)
}

fn build_env(root: &Node) -> (HashMap<String, Ty>, HashMap<String, Ty>, HashMap<String, Vec<String>>) {
    let mut vars: HashMap<String, Ty> = HashMap::new();
    let mut fns: HashMap<String, Ty> = HashMap::new();
    let mut is_a: HashMap<String, Vec<String>> = HashMap::new();

    fn walk(
        node: &Node,
        vars: &mut HashMap<String, Ty>,
        fns: &mut HashMap<String, Ty>,
        is_a: &mut HashMap<String, Vec<String>>,
    ) {
        match node.kind {
            NodeKind::Fn => {
                if let (Some(name), Some(ret)) = (&node.text, annotation_of(node)) {
                    fns.insert(name.clone(), ret);
                }
            }
            NodeKind::Decl => {
                if let Some(name) = &node.text {
                    if let Some(ty) = annotation_of(node) {
                        vars.insert(name.clone(), ty);
                    } else if let Some(value) = node.children.last() {
                        if value.kind == NodeKind::Call {
                            if let Some(callee) = value.children.first() {
                                if let Some(ty_name) = &callee.text {
                                    vars.insert(name.clone(), Ty::Named(ty_name.clone()));
                                }
                            }
                        }
                    }
                }
            }
            NodeKind::Param => {
                if let (Some(name), Some(ty)) = (&node.text, annotation_of(node)) {
                    vars.insert(name.clone(), ty);
                }
            }
            _ => {}
        }
        if matches!(node.kind, NodeKind::Class | NodeKind::Record) {
            if let Some(name) = &node.text {
                for child in &node.children {
                    if matches!(child.kind, NodeKind::Implements | NodeKind::Extends) {
                        for ty in &child.children {
                            if let Some(base) = &ty.text {
                                is_a.entry(name.clone()).or_default().push(base.clone());
                            }
                        }
                    }
                }
            }
        }
        for child in &node.children {
            walk(child, vars, fns, is_a);
        }
    }
    walk(root, &mut vars, &mut fns, &mut is_a);
    (vars, fns, is_a)
}

fn is_sub(a: &Ty, b: &Ty, is_a: &HashMap<String, Vec<String>>) -> bool {
    if a == b {
        return true;
    }
    match (a, b) {
        (Ty::Named(x), Ty::Named(y)) => {
            if y == "Error" {
                return true;
            }
            let mut stack = vec![x.clone()];
            let mut seen = HashSet::new();
            while let Some(current) = stack.pop() {
                if !seen.insert(current.clone()) {
                    continue;
                }
                if let Some(bases) = is_a.get(&current) {
                    for base in bases {
                        if base == y {
                            return true;
                        }
                        stack.push(base.clone());
                    }
                }
            }
            false
        }
        _ => false,
    }
}

fn ty_of_expr(
    expr: &Node,
    vars: &HashMap<String, Ty>,
    fns: &HashMap<String, Ty>,
) -> Ty {
    match expr.kind {
        NodeKind::Name => expr
            .text
            .as_ref()
            .and_then(|n| vars.get(n).cloned())
            .unwrap_or(Ty::Unknown),
        NodeKind::Call => expr
            .children
            .first()
            .filter(|c| c.kind == NodeKind::Name)
            .and_then(|c| c.text.as_ref())
            .and_then(|n| fns.get(n).cloned())
            .unwrap_or(Ty::Unknown),
        NodeKind::Postfix if expr.text.as_deref() == Some("?") => {
            match expr.children.first().map(|c| ty_of_expr(c, vars, fns)) {
                Some(Ty::Generic(base, args)) if base == "Result" && args.len() == 2 => {
                    args[0].clone()
                }
                Some(Ty::Nullable(inner)) => *inner,
                _ => Ty::Unknown,
            }
        }
        _ => Ty::Unknown,
    }
}

pub fn check(root: &Node, table: &SymbolTable) -> Vec<CheckError> {
    let resolution = resolve(root, table);
    let (vars, fns, is_a) = build_env(root);
    let mut question_errors = Vec::new();
    walk_question(root, &vars, &fns, &is_a, &Ty::Unknown, &mut question_errors);
    let types = build_types(root);
    let vars = infer_bindings(root, &types);
    let pattern_bindings = collect_pattern_bindings(root);
    let mut errors = Vec::new();
    walk(
        root,
        root,
        table,
        &resolution,
        &types,
        &vars,
        &pattern_bindings,
        &mut errors,
    );
    errors.extend(question_errors);
    errors
}

#[derive(Debug, Default)]
struct TypeInfo {
    fields: Vec<String>,
    methods: Vec<String>,
}

fn build_types(root: &Node) -> HashMap<String, TypeInfo> {
    let mut types = HashMap::new();
    fn walk(node: &Node, types: &mut HashMap<String, TypeInfo>) {
        if matches!(
            node.kind,
            NodeKind::Record | NodeKind::Class | NodeKind::Interface
        ) {
            if let Some(name) = &node.text {
                let mut info = TypeInfo::default();
                for child in &node.children {
                    if child.kind == NodeKind::Block {
                        for item in &child.children {
                            match item.kind {
                                NodeKind::Field => {
                                    if let Some(f) = &item.text {
                                        info.fields.push(f.clone());
                                    }
                                }
                                NodeKind::Fn => {
                                    if let Some(m) = &item.text {
                                        info.methods.push(m.clone());
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                types.insert(name.clone(), info);
            }
        }
        for child in &node.children {
            walk(child, types);
        }
    }
    walk(root, &mut types);

    // 接口默认方法与 extend 追加的方法也算"存在的成员"
    let mut implements: HashMap<String, Vec<String>> = HashMap::new();
    let mut extensions: HashMap<String, Vec<String>> = HashMap::new();
    fn collect_relations(
        node: &Node,
        implements: &mut HashMap<String, Vec<String>>,
        extensions: &mut HashMap<String, Vec<String>>,
    ) {
        if node.kind == NodeKind::Class {
            if let Some(name) = &node.text {
                let list: Vec<String> = node
                    .children
                    .iter()
                    .filter(|c| c.kind == NodeKind::Implements)
                    .flat_map(|c| c.children.iter())
                    .filter_map(|t| t.text.clone())
                    .collect();
                if !list.is_empty() {
                    implements.insert(name.clone(), list);
                }
            }
        }
        if node.kind == NodeKind::Extend {
            if let Some(name) = &node.text {
                let entry = extensions.entry(name.clone()).or_default();
                for child in &node.children {
                    if child.kind == NodeKind::Block {
                        for member in &child.children {
                            if member.kind == NodeKind::Fn {
                                if let Some(method) = &member.text {
                                    entry.push(method.clone());
                                }
                            }
                        }
                    }
                }
            }
        }
        for child in &node.children {
            collect_relations(child, implements, extensions);
        }
    }
    collect_relations(root, &mut implements, &mut extensions);

    let inherited: Vec<(String, Vec<String>)> = implements
        .iter()
        .map(|(class, list)| {
            let mut methods = Vec::new();
            for interface in list {
                if let Some(info) = types.get(interface) {
                    methods.extend(info.methods.iter().cloned());
                }
            }
            (class.clone(), methods)
        })
        .collect();
    for (class, methods) in inherited {
        if let Some(info) = types.get_mut(&class) {
            info.methods.extend(methods);
        }
    }
    for (target, methods) in extensions {
        if let Some(info) = types.get_mut(&target) {
            info.methods.extend(methods);
        }
    }

    types
}

/// 变量名 → 类型名。只有两类来源：显式注解，或 `let x = TypeName(...)`。
fn infer_bindings(root: &Node, types: &HashMap<String, TypeInfo>) -> HashMap<String, String> {
    let mut vars = HashMap::new();
    fn walk(node: &Node, types: &HashMap<String, TypeInfo>, vars: &mut HashMap<String, String>) {
        if node.kind == NodeKind::Decl {
            let annotated = node.children.iter().any(|c| {
                matches!(
                    c.kind,
                    NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
                )
            });
            if annotated {
                for child in &node.children {
                    walk(child, types, vars);
                }
                return;
            }
            if let (Some(name), Some(value)) = (&node.text, node.children.last()) {
                if value.kind == NodeKind::Call {
                    if let Some(callee) = value.children.first() {
                        if callee.kind == NodeKind::Name {
                            if let Some(ty) = &callee.text {
                                if types.contains_key(ty) {
                                    vars.insert(name.clone(), ty.clone());
                                }
                            }
                        }
                    }
                }
            }
        }
        for child in &node.children {
            walk(child, types, vars);
        }
    }
    walk(root, types, &mut vars);
    vars
}

fn collect_pattern_bindings(root: &Node) -> HashSet<String> {
    let mut names = HashSet::new();
    fn walk(node: &Node, names: &mut HashSet<String>) {
        if node.kind == NodeKind::Pattern {
            fn gather(node: &Node, names: &mut HashSet<String>) {
                if node.kind == NodeKind::Name {
                    if let Some(name) = &node.text {
                        names.insert(name.clone());
                    }
                }
                for child in &node.children {
                    gather(child, names);
                }
            }
            gather(node, names);
        }
        for child in &node.children {
            walk(child, names);
        }
    }
    walk(root, &mut names);
    names
}

fn type_of(
    expr: &Node,
    table: &SymbolTable,
    vars: &HashMap<String, String>,
    pattern_bindings: &HashSet<String>,
) -> Option<String> {
    match expr.kind {
        NodeKind::Name => {
            let name = expr.text.as_deref()?;
            if pattern_bindings.contains(name) {
                return None;
            }
            if let Some(ty) = vars.get(name) {
                return Some(ty.clone());
            }
            table
                .symbols
                .iter()
                .rev()
                .find(|s| s.name == name && s.type_name.is_some())
                .and_then(|s| s.type_name.clone())
        }
        NodeKind::Call => {
            let callee = expr.children.first()?;
            if callee.kind == NodeKind::Name {
                let name = callee.text.as_deref()?;
                table
                    .symbols
                    .iter()
                    .rev()
                    .find(|s| s.name == name && s.kind == "fn")
                    .and_then(|s| s.type_name.clone())
            } else {
                None
            }
        }
        _ => None,
    }
}

fn check_member(
    node: &Node,
    table: &SymbolTable,
    types: &HashMap<String, TypeInfo>,
    vars: &HashMap<String, String>,
    pattern_bindings: &HashSet<String>,
    errors: &mut Vec<CheckError>,
) {
    let Some(receiver) = node.children.first() else { return };
    let Some(label) = node.text.as_deref() else { return };
    let member = label.trim_start_matches("?.").trim_start_matches('.');
    if UNIVERSAL_MEMBERS.contains(&member) {
        return;
    }
    let Some(ty) = type_of(receiver, table, vars, pattern_bindings) else { return };
    let Some(info) = types.get(&ty) else { return };
    if info.fields.iter().any(|f| f == member) || info.methods.iter().any(|m| m == member) {
        return;
    }
    errors.push(CheckError {
        start: node.start,
        message: format!("类型 {ty} 没有成员 {member}"),
    });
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

fn walk_question(
    node: &Node,
    vars: &HashMap<String, Ty>,
    fns: &HashMap<String, Ty>,
    is_a: &HashMap<String, Vec<String>>,
    current_ret: &Ty,
    errors: &mut Vec<CheckError>,
) {
    let mut ret = current_ret.clone();
    if node.kind == NodeKind::Fn {
        if let Some(annotation) = annotation_of(node) {
            ret = annotation;
        }
    }
    if node.kind == NodeKind::Postfix && node.text.as_deref() == Some("?") {
        if let Some(inner) = node.children.first() {
            let ty = ty_of_expr(inner, vars, fns);
            match &ty {
                Ty::Generic(base, args) if base == "Result" && args.len() == 2 => match &ret {
                    Ty::Generic(rbase, rargs) if rbase == "Result" && rargs.len() == 2 => {
                        if !is_sub(&args[1], &rargs[1], is_a) {
                            errors.push(CheckError {
                                start: node.start,
                                message: "? 传播的错误类型与函数返回的错误类型不兼容".into(),
                            });
                        }
                    }
                    Ty::Unknown => {}
                    _ => errors.push(CheckError {
                        start: node.start,
                        message: "? 传播 Result，但所在函数不返回 Result".into(),
                    }),
                },
                Ty::Nullable(_) => {
                    if !matches!(ret, Ty::Nullable(_) | Ty::Unknown) {
                        errors.push(CheckError {
                            start: node.start,
                            message: "? 传播可空值，但所在函数不返回可空类型".into(),
                        });
                    }
                }
                _ => {}
            }
        }
    }
    for child in &node.children {
        walk_question(child, vars, fns, is_a, &ret, errors);
    }
}

fn walk(
    node: &Node,
    root: &Node,
    table: &SymbolTable,
    resolution: &Resolution,
    types: &HashMap<String, TypeInfo>,
    vars: &HashMap<String, String>,
    pattern_bindings: &HashSet<String>,
    errors: &mut Vec<CheckError>,
) {
    if node.kind == NodeKind::Call {
        check_call(node, root, table, resolution, errors);
    }
    if node.kind == NodeKind::Member {
        check_member(node, table, types, vars, pattern_bindings, errors);
    }
    for child in &node.children {
        walk(child, root, table, resolution, types, vars, pattern_bindings, errors);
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
    fn result_propagation_is_ok() {
        let errors = errors_of(
            "fn a() -> Result<Integer, Error> { Ok(1) }\nfn b() -> Result<Integer, Error> {\n    let x = a()?\n    Ok(x)\n}\n",
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn result_propagation_in_plain_fn_is_error() {
        let errors = errors_of(
            "fn a() -> Result<Integer, Error> { Ok(1) }\nfn b() -> Integer {\n    let x = a()?\n    x\n}\n",
        );
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].message.contains("不返回 Result"), "{errors:?}");
    }

    #[test]
    fn nullable_propagation_in_plain_fn_is_error() {
        let errors = errors_of(
            "fn o() -> Integer? { null }\nfn b() -> Result<Integer, Error> {\n    let x = o()?\n    Ok(x)\n}\n",
        );
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].message.contains("可空"), "{errors:?}");
    }

    #[test]
    fn existing_field_is_ok() {
        let errors = errors_of(
            "record Point {\n    x: Integer\n    y: Integer\n}\nlet p = Point(x: 1, y: 2)\nlet a = p.x\n",
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn missing_field_is_reported() {
        let errors = errors_of(
            "record Point {\n    x: Integer\n}\nlet p = Point(x: 1)\nlet a = p.z\n",
        );
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].message.contains("没有成员 z"), "{errors:?}");
    }

    #[test]
    fn method_call_is_ok() {
        let errors = errors_of(
            "class Counter {\n    prv_n: Integer\n    fn bump() -> Integer => prv_n\n}\nlet c = Counter(prv_n: 0)\nlet v = c.bump()\n",
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn unknown_receiver_type_is_skipped() {
        let errors = errors_of("let s = \"x\"\nlet n = s.length\n");
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn unknown_callee_is_ignored() {
        let errors = errors_of("print(1)\n");
        assert!(errors.is_empty());
    }
}
