//! 符号收集（语义层第一步）。
//!
//! 只做"把声明找出来并分作用域"，不做名字解析、不做类型检查。
//! 变量允许重复声明（语言规定后声明取代前值），函数/类型不允许；函数允许重载——
//! 只有参数类型列表完全相同的两条声明才算重复定义（见 docs 与 overload 模块）。

use crate::overload::Signature;
use crate::parser::{Node, NodeKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub kind: &'static str,
    pub scope: usize,
    pub start: usize,
    /// 声明的类型名（变量/字段/形参的注解，或函数返回类型）。
    /// **只有外层名**（`List` 而不是 `List<Integer>`）——check / completion / overload
    /// 依赖这个形态；hover 要完整渲染，请用 `type_display` 或 `type_display_of`。
    pub type_name: Option<String>,
    /// 函数声明的参数类型列表；其他符号为 None。
    /// 重载的重复判定要用它比较两条声明是否「签名完全相同」。
    pub signature: Option<Signature>,
    /// hover 用的类型渲染：带泛型参数、`?` 与装饰。与 `type_name` 并存但**语义不同**，
    /// 搬动任何既有调用方之前先确认它是想要外层名还是完整类型。
    pub type_display: Option<String>,
    /// 函数的形参 `(名字, 类型渲染)`；非函数为空。
    pub params: Vec<(String, String)>,
    /// 函数的返回类型渲染；没写返回类型时为 None。
    pub ret: Option<String>,
    /// `record` 的字段 `(名字, 类型渲染)`；其他符号为空。
    pub fields: Vec<(String, String)>,
}

#[derive(Debug, Default)]
pub struct SymbolTable {
    pub symbols: Vec<Symbol>,
    /// 同一作用域内重复定义的函数 / 类型
    pub duplicates: Vec<Symbol>,
    /// 作用域父链：scopes[i] 是第 i 个作用域的父作用域
    pub scopes: Vec<Option<usize>>,
}

#[derive(Debug, Clone)]
pub struct Resolved {
    pub name: String,
    /// 指向 symbols 下标
    pub target: usize,
}

#[derive(Debug, Clone)]
pub struct Unresolved {
    pub name: String,
    pub start: usize,
}

#[derive(Debug, Default)]
pub struct Resolution {
    pub resolved: Vec<Resolved>,
    pub unresolved: Vec<Unresolved>,
}

/// 把 Name 节点绑到最近作用域内的声明。
/// 只解析 `Name`；`Member` 的成员名、`Param` 的标签、`Type` 都不参与。
pub fn resolve(root: &Node, table: &SymbolTable) -> Resolution {
    let mut resolution = Resolution::default();
    let mut next_scope = 1usize;
    walk_resolve(root, None, 0, table, &mut resolution, &mut next_scope);
    resolution
}

fn lookup(table: &SymbolTable, scope: usize, name: &str) -> Option<usize> {
    let mut current = Some(scope);
    let folded = crate::overload::fold_first_case(name);
    while let Some(scope_id) = current {
        // 先按原样找：变量 / 字段 / 类型名不折叠，局部同名绑定仍应正确遮蔽。
        if let Some((index, _)) = table
            .symbols
            .iter()
            .enumerate()
            .rev()
            .find(|(_, symbol)| symbol.scope == scope_id && symbol.name == name)
        {
            return Some(index);
        }
        // 只有函数参与首字母折叠：`getName` 可以绑定到声明 `GetName`。
        if let Some(folded) = &folded {
            if let Some((index, _)) = table.symbols.iter().enumerate().rev().find(|(_, symbol)| {
                symbol.scope == scope_id && symbol.kind == "fn" && symbol.name == *folded
            }) {
                return Some(index);
            }
        }
        current = table.scopes.get(scope_id).copied().flatten();
    }
    None
}

fn walk_resolve(
    node: &Node,
    parent: Option<NodeKind>,
    scope: usize,
    table: &SymbolTable,
    resolution: &mut Resolution,
    next_scope: &mut usize,
) {
    // for / 解构声明里的模式名字是声明，不是引用
    if node.kind == NodeKind::Pattern
        && matches!(parent, Some(NodeKind::ForClause) | Some(NodeKind::Decl))
    {
        return;
    }
    if node.kind == NodeKind::Name {
        if let Some(name) = &node.text {
            match lookup(table, scope, name) {
                Some(target) => resolution.resolved.push(Resolved {
                    name: name.clone(),
                    target,
                }),
                None => resolution.unresolved.push(Unresolved {
                    name: name.clone(),
                    start: node.start,
                }),
            }
        }
    }

    let child_scope = if matches!(node.kind, NodeKind::Fn)
        || (node.kind == NodeKind::Block && node.text.as_deref() == Some("type-body"))
    {
        let id = *next_scope;
        *next_scope += 1;
        id
    } else {
        scope
    };

    for child in &node.children {
        walk_resolve(child, Some(node.kind), child_scope, table, resolution, next_scope);
    }
}

const UNIQUE_KINDS: &[&str] = &["fn", "class", "record", "interface", "type", "view", "macro"];

/// 两条同名声明是否算「同一个定义」。
///
/// 函数按**参数类型列表**区分：列表不同就是合法的重载，列表相同才是重复定义；
/// 其他唯一符号（类 / 记录 / 接口 / 类型别名 / view / macro）没有签名，同名即重复。
fn same_declaration(previous: &Symbol, current: &Symbol) -> bool {
    // 函数名先按 0004 做首字母折叠：`GetName` 与 `getName` 是同一个符号，
    // 再比较参数类型列表区分「重复定义」与「合法重载」。
    let same_name = if previous.kind == "fn" && current.kind == "fn" {
        crate::overload::same_fn_name(&previous.name, &current.name)
    } else {
        previous.name == current.name
    };
    if !same_name {
        return false;
    }
    match (&previous.signature, &current.signature) {
        (Some(a), Some(b)) => a.params == b.params,
        _ => true,
    }
}

pub fn collect(root: &Node) -> SymbolTable {
    let mut table = SymbolTable {
        scopes: vec![None],
        ..SymbolTable::default()
    };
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
        NodeKind::ImportBinding => "import",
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
            let signature = if kind == "fn" {
                Some(crate::overload::signature_of(node))
            } else {
                None
            };
            let symbol = Symbol {
                name,
                kind,
                scope,
                start: node.start,
                type_name: crate::symbols::type_name_of(node),
                signature,
                type_display: crate::symbols::type_display_of(node),
                params: if kind == "fn" { fn_params_of(node) } else { Vec::new() },
                ret: if kind == "fn" { fn_return_type_of(node) } else { None },
                fields: if kind == "record" { record_fields_of(node) } else { Vec::new() },
            };
            if UNIQUE_KINDS.contains(&kind)
                && table.symbols.iter().any(|s| {
                    s.scope == scope
                        && UNIQUE_KINDS.contains(&s.kind)
                        && same_declaration(s, &symbol)
                })
            {
                table.duplicates.push(symbol.clone());
            }
            table.symbols.push(symbol);
        }
    }

    // 元组解构声明的每个名字都是**绑定**（见 0004「元组」）：
    // Decl.text 是 None，名字在 Pattern → Tuple → Name 里，逐层收全。
    if node.kind == NodeKind::Decl && node.text.is_none() {
        if let Some(pattern) = node.children.iter().find(|c| c.kind == NodeKind::Pattern) {
            let mut names = Vec::new();
            crate::check::pattern_names(pattern, &mut names);
            for (name, start) in names {
                table.symbols.push(Symbol {
                    name,
                    kind: "binding",
                    scope,
                    start,
                    type_name: None,
                    signature: None,
                    type_display: None,
                    params: Vec::new(),
                    ret: None,
                    fields: Vec::new(),
                });
            }
        }
    }

    // for 的绑定模式是声明，不是引用
    if node.kind == NodeKind::ForClause {
        for child in &node.children {
            if child.kind == NodeKind::Pattern {
                for binding in &child.children {
                    if let Some(name) = binding.text.clone() {
                        table.symbols.push(Symbol {
                            name,
                            kind: "binding",
                            scope,
                            start: binding.start,
                            type_name: None,
                            signature: None,
                            type_display: None,
                            params: Vec::new(),
                            ret: None,
                            fields: Vec::new(),
                        });
                    }
                }
            }
        }
    }

    // union 变体：type X = A | B | C 的成员在当作用域可见
    if node.kind == NodeKind::TypeAlias {
        if let Some(union) = node
            .children
            .iter()
            .find(|c| c.kind == NodeKind::UnionType)
        {
            for member in &union.children {
                if let Some(name) = member.text.clone() {
                    table.symbols.push(Symbol {
                        name,
                        kind: "variant",
                        scope,
                        start: member.start,
                        type_name: None,
                        signature: None,
                        type_display: None,
                        params: Vec::new(),
                        ret: None,
                        fields: Vec::new(),
                    });
                }
            }
        }
    }

    // 进入新作用域
    let child_scope = if matches!(node.kind, NodeKind::Fn)
        || (node.kind == NodeKind::Block
            && node.text.as_deref() == Some("type-body"))
    {
        let id = *next_scope;
        *next_scope += 1;
        table.scopes.push(Some(scope));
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

    /// 补全要靠符号表看到「同名不同签名」的每一条声明；这里钉住符号表不会只留最后一条。
    /// 参数类型列表不同是合法重载，所以这些声明不进 duplicates（见 overloads_are_not_duplicates）。
    #[test]
    fn same_name_functions_keep_every_declaration() {
        let table = collect(&parse("fn f(a: Integer) {}\nfn f(b: String) {}\n").root);
        let declarations: Vec<&Symbol> = table
            .symbols
            .iter()
            .filter(|symbol| symbol.kind == "fn" && symbol.name == "f")
            .collect();
        assert_eq!(declarations.len(), 2);
        assert_ne!(declarations[0].start, declarations[1].start);
    }

    #[test]
    fn overloads_are_not_duplicates() {
        let table = collect(
            &parse("fn f(a: Integer) -> Integer => a\nfn f(b: Text) -> Text => b\n").root,
        );
        assert_eq!(table.duplicates.len(), 0);
        assert_eq!(table.symbols.iter().filter(|s| s.kind == "fn").count(), 2);
    }

    #[test]
    fn same_signature_with_other_param_names_is_still_duplicate() {
        let table = collect(
            &parse("fn f(a: Integer) -> Integer => a\nfn f(b: Integer) -> Integer => b\n").root,
        );
        assert_eq!(table.duplicates.len(), 1);
    }

    #[test]
    fn folded_same_signature_is_a_duplicate() {
        let table = collect(&parse("fn GetName() {}\nfn getName() {}\n").root);
        assert_eq!(table.duplicates.len(), 1);
        assert!(crate::overload::same_fn_name(
            &table.duplicates[0].name,
            "GetName"
        ));
    }

    #[test]
    fn folded_different_signature_is_an_overload() {
        let table = collect(
            &parse("fn getValue(a: Integer) -> Integer => a\nfn GetValue(b: Text) -> Text => b\n")
                .root,
        );
        assert!(table.duplicates.is_empty());
        assert_eq!(table.symbols.iter().filter(|s| s.kind == "fn").count(), 2);
    }

    #[test]
    fn folded_call_resolves_to_the_declaration() {
        let root = parse("fn GetName() -> Integer => 1\nprint(getName())\n").root;
        let table = collect(&root);
        let resolution = resolve(&root, &table);
        let hit = resolution
            .resolved
            .iter()
            .find(|r| r.name == "getName")
            .expect("折叠名应绑定到声明");
        assert_eq!(table.symbols[hit.target].name, "GetName");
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

    /// 解构声明的每个名字都是独立绑定，且都在当前作用域（见 0004「元组」）。
    #[test]
    fn destructured_names_are_bindings_in_the_current_scope() {
        let table = collect(&parse("var (a, b) = (1, 2)\nprint(a)\n").root);
        let bindings: Vec<&Symbol> = table
            .symbols
            .iter()
            .filter(|s| s.kind == "binding")
            .collect();
        assert_eq!(bindings.len(), 2, "{:?}", table.symbols);
        assert_eq!(bindings[0].name, "a");
        assert_eq!(bindings[1].name, "b");
        assert_eq!(bindings[0].scope, 0);
        // 嵌套解构的每一层名字都收进来了
        let table = collect(&parse("var (a, (b, c)) = (1, (2, 3))\n").root);
        let names: Vec<&str> = table
            .symbols
            .iter()
            .filter(|s| s.kind == "binding")
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(names, vec!["a", "b", "c"], "{:?}", table.symbols);
    }

    /// 引用要解析到解构声明处的绑定（不是 unresolved）。
    #[test]
    fn destructured_names_resolve_at_use_site() {
        let root = parse("var (a, b) = (1, 2)\nprint(a + b)\n").root;
        let table = collect(&root);
        let resolution = resolve(&root, &table);
        for name in ["a", "b"] {
            assert!(
                resolution.resolved.iter().any(|r| r.name == name),
                "{name} 没有解析到: {:?}",
                resolution.unresolved
            );
        }
        assert!(!resolution.unresolved.iter().any(|u| u.name == "a" || u.name == "b"));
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

#[cfg(test)]
mod resolve_tests {
    #[test]
    fn union_variant_resolves_as_value() {
        let root = parse("type Action = Attack | Flee\nlet a = Attack\n").root;
        let table = collect(&root);
        let resolution = resolve(&root, &table);
        let hit = resolution.resolved.iter().find(|r| r.name == "Attack").unwrap();
        assert_eq!(table.symbols[hit.target].kind, "variant");
    }

    use super::*;
    use crate::parser::parse;

    #[test]
    fn local_name_resolves() {
        let root = parse("fn f() {\n    let x = 1\n    print(x)\n}\n").root;
        let table = collect(&root);
        let resolution = resolve(&root, &table);
        assert!(resolution.resolved.iter().any(|r| r.name == "x"));
    }

    #[test]
    fn shadowing_prefers_inner_scope() {
        let root = parse("let x = 1\nfn f() {\n    let x = 2\n    print(x)\n}\n").root;
        let table = collect(&root);
        let resolution = resolve(&root, &table);
        let hit = resolution.resolved.iter().find(|r| r.name == "x").unwrap();
        assert_ne!(table.symbols[hit.target].scope, 0);
    }

    #[test]
    fn unknown_name_is_unresolved() {
        let root = parse("fn f() {\n    missing()\n}\n").root;
        let table = collect(&root);
        let resolution = resolve(&root, &table);
        assert!(resolution.unresolved.iter().any(|u| u.name == "missing"));
    }
}

/// 取出节点上直接挂着的类型名（Type / TypeNullable / DecoratedType 的第一个基础类型）。
pub fn type_name_of(node: &Node) -> Option<String> {
    fn base(node: &Node) -> Option<String> {
        match node.kind {
            NodeKind::Type => node.text.clone(),
            NodeKind::TypeNullable | NodeKind::DecoratedType => {
                node.children.first().and_then(base)
            }
            _ => None,
        }
    }
    node.children
        .iter()
        .find(|c| matches!(c.kind, NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType))
        .and_then(base)
}

/// 把类型节点渲染成**人读的完整写法**：泛型参数、`?`、`with` 装饰都保留。
///
/// 与 `type_name_of` 的分工：后者只给外层名（`List`、`Text`），是 check / completion /
/// overload 依赖的既有形态；本函数专门给 hover 用，两者**互不替代**。
///
/// 渲染规则（与 AST 形状一一对应）：
/// - `Type` → `text` + 子节点 `<A, B>`（`List<Integer>`、`Map<Text, Integer>`）；
/// - `TypeNullable` → 子节点 + `?`（`Text?`）；
/// - `DecoratedType` → 基础类型 + ` with 装饰`；
/// - 兜底（解析退化：换成原文区间的 Type）→ 原样 `text`。
pub fn type_display_of(node: &Node) -> Option<String> {
    fn render(node: &Node) -> Option<String> {
        match node.kind {
            NodeKind::Type => {
                let base = node.text.clone().unwrap_or_default();
                let args: Vec<String> = node
                    .children
                    .iter()
                    .filter(|child| {
                        matches!(
                            child.kind,
                            NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
                        )
                    })
                    .filter_map(render)
                    .collect();
                if args.is_empty() {
                    return Some(base);
                }
                Some(format!("{base}<{}>", args.join(", ")))
            }
            NodeKind::TypeNullable => Some(format!("{}?", render(node.children.first()?)?)),
            NodeKind::DecoratedType => {
                let base = render(node.children.first()?)?;
                let decorators: Vec<String> = node
                    .children
                    .iter()
                    .skip(1)
                    .filter(|child| child.kind == NodeKind::Decorator)
                    .filter_map(|child| child.text.clone())
                    .collect();
                if decorators.is_empty() {
                    return Some(base);
                }
                Some(format!("{base} with {}", decorators.join(", ")))
            }
            _ => node.text.clone(),
        }
    }
    // 传进来的既可能是「挂着类型注解的声明」（Field / Param / Decl / Fn），
    // 也可能直接是类型节点本身（取返回类型时就是后者）——两种都要能渲染。
    if matches!(
        node.kind,
        NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
    ) {
        return render(node);
    }
    node.children
        .iter()
        .find(|c| matches!(c.kind, NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType))
        .and_then(render)
}

/// hover 显示用的类型：优先完整渲染 `type_display`，没有就退回外层名 `type_name`。
pub fn type_display_or_name(symbol: &Symbol) -> Option<String> {
    symbol
        .type_display
        .clone()
        .or_else(|| symbol.type_name.clone())
}

/// 声明名去掉反引号引用写法（`\`type\`` → `type`），只用于显示。
fn bare_name(name: &str) -> String {
    name.trim_matches('`').to_string()
}

/// 函数声明的形参 `(名字, 类型渲染)`；没有类型注解的形参渲染成空串。
fn fn_params_of(fn_node: &Node) -> Vec<(String, String)> {
    fn_node
        .children
        .iter()
        .filter(|child| child.kind == NodeKind::Param)
        .map(|param| {
            (
                bare_name(param.text.as_deref().unwrap_or("")),
                type_display_of(param).unwrap_or_default(),
            )
        })
        .collect()
}

/// 函数的返回类型：`Param` 之后、函数体之前的那个 `Type` 节点（见 parser 的类型解析）。
fn fn_return_type_of(fn_node: &Node) -> Option<String> {
    fn_node
        .children
        .iter()
        .find(|c| matches!(c.kind, NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType))
        .and_then(type_display_of)
}

/// `record` 的字段表：`Block(type-body)` 下的每个 `Field`。
///
/// 字段本身也在符号表里（`kind == "field"`），这里只是按声明顺序留下
/// `(名字, 类型渲染)`，供 hover 拼字段表。
fn record_fields_of(record_node: &Node) -> Vec<(String, String)> {
    let Some(body) = record_node
        .children
        .iter()
        .find(|c| c.kind == NodeKind::Block && c.text.as_deref() == Some("type-body"))
    else {
        return Vec::new();
    };
    body.children
        .iter()
        .filter(|c| c.kind == NodeKind::Field)
        .map(|field| {
            (
                bare_name(field.text.as_deref().unwrap_or("")),
                type_display_of(field).unwrap_or_default(),
            )
        })
        .collect()
}
