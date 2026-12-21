//! `|>` 管道的共享前端糖化（ADR 0041）。
//!
//! 输入是原始解析树（`Binary("|>")`），输出是一棵只含普通 `Call` / `Member` 的树。
//! check / eval / lower 三路都只消费这一份改写结果；后端不认识 `|>`。
//! 解析器不新增 token / NodeKind，`fmt` 也仍然基于原始树输出 `|>`。

use crate::overload::same_fn_name;
use crate::parser::{Node, NodeKind};
use crate::symbols::SymbolTable;

/// 依诊断种类映射到 CheckCode：RHS 形态不合法是 `E-PIPE-TARGET`，注入后的实参数量
/// 错误复用既有 `E-ARITY`（ADR 0041 §7）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeErrorKind {
    Target,
    Arity,
}

/// 一条管道糖化阶段的诊断。span 用原始解析树的 token 下标（与 CheckError 同坐标系）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipeError {
    pub start: usize,
    pub end: usize,
    pub message: String,
    pub kind: PipeErrorKind,
}

impl PipeError {
    fn new(node: &Node, message: impl Into<String>) -> Self {
        let end = if node.end > node.start { node.end } else { node.start + 1 };
        PipeError { start: node.start, end, message: message.into(), kind: PipeErrorKind::Target }
    }

    fn arity(node: &Node, message: impl Into<String>) -> Self {
        let mut error = Self::new(node, message);
        error.kind = PipeErrorKind::Arity;
        error
    }
}

/// 解析结果 → 糖化后的解析结果。tokens / diags / stats 原样保留。
///
/// 三路入口（check 的调用方、eval、lower）共用；只在这里收集一次符号表。
pub fn sugar_parse(
    parsed: crate::parser::ParseResult,
) -> (crate::parser::ParseResult, Vec<PipeError>) {
    let table = crate::symbols::collect(&parsed.root);
    let (root, errors) = sugar(&parsed.root, &table);
    (crate::parser::ParseResult { root, ..parsed }, errors)
}

/// 对整棵 AST 做糖化。返回（新树，诊断）。
pub fn sugar(root: &Node, table: &SymbolTable) -> (Node, Vec<PipeError>) {
    sugar_with_program(root, root, table)
}

/// 用**整个程序**的类型 / 导入别名上下文处理一个子树（宏展开片段走这条）。
///
/// `root` 是要改写的节点，`program_root` 提供 `build_types` 与 `module_aliases`。
pub fn sugar_with_program(
    root: &Node,
    program_root: &Node,
    table: &SymbolTable,
) -> (Node, Vec<PipeError>) {
    let _ = table;
    let ctx = Ctx {
        types: crate::check::build_types(program_root),
        aliases: module_aliases(program_root),
    };
    let mut errors = Vec::new();
    let out = ctx.rewrite(root, &mut errors);
    (out, errors)
}

struct Ctx {
    types: std::collections::HashMap<String, crate::check::TypeInfo>,
    aliases: std::collections::HashSet<String>,
}

/// `import ... as alias`（以及 `{ x }` 形式绑定的名字）收成可用作限定根的别名。
/// show/hide 清单的 `ImportBinding::text` 形如 `show a,b`，含空格，不收。
fn module_aliases(root: &Node) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    fn walk(node: &Node, out: &mut std::collections::HashSet<String>) {
        if node.kind == NodeKind::Import {
            for child in &node.children {
                if child.kind == NodeKind::ImportBinding {
                    if let Some(text) = &child.text {
                        if !text.contains(' ') {
                            out.insert(text.clone());
                        }
                    }
                }
            }
        }
        for child in &node.children {
            walk(child, out);
        }
    }
    walk(root, &mut out);
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// 自由函数 / 无可调用上下文的裸名：注入为第一个位置实参。
    Function,
    /// 类型限定的实例成员：注入为接收者。
    Instance,
    /// 导入模块别名限定的模块函数：注入为第一个位置实参。
    Alias,
}

impl Ctx {
    fn rewrite(&self, node: &Node, errors: &mut Vec<PipeError>) -> Node {
        // 命名宏的定义体是模板，不是当前程序里的表达式：宏形参（`e`）在检查阶段
        // 没有绑定。这里保持 `|>` 原样，等 `meta::expand` 用实参替换后再用
        // `sugar_with_program` + 整个程序上下文糖化一次（ADR 0041 §8.6）。
        if node.kind == NodeKind::Macro && node.text.as_deref().is_some_and(|text| !text.is_empty()) {
            return node.clone();
        }
        let mut out = node.clone();
        out.children = node.children.iter().map(|c| self.rewrite(c, errors)).collect();
        if out.kind == NodeKind::Binary && out.text.as_deref() == Some("|>") {
            return self.pipe(&out, errors);
        }
        out
    }

    fn pipe(&self, node: &Node, errors: &mut Vec<PipeError>) -> Node {
        let (Some(lhs), Some(rhs)) = (node.children.first(), node.children.get(1)) else {
            errors.push(PipeError::new(node, "`|>` 缺少左操作数或右操作数"));
            return node.children.first().cloned().unwrap_or_else(|| node.clone());
        };
        let (lhs, rhs) = (lhs.clone(), rhs.clone());
        // 左侧直接写 `x?`：两个原生后端目前只支持语句级 `?`，实参位/表达式位 `?`
        // 会在 codegen 才失败。前端直接拒绝，三路行为一致（ADR 0041 §5.2 已修订）。
        if lhs.kind == NodeKind::Postfix && lhs.text.as_deref() == Some("?") {
            errors.push(PipeError::new(
                &lhs,
                "`|>` 左侧的 `?` 无法在 C / LLVM 后端传播：请先写 `let v = x?` 再 `v |> f`，或把 `?` 放在整条管道之后 `(x |> f)?`",
            ));
            return lhs;
        }
        // RHS 允许两种写法：调用目标本身（`f` / `List.distinct`），或带空括号/实参的调用（`f()` / `f(a)`）。
        let (target, args) = if rhs.kind == NodeKind::Call {
            match rhs.children.split_first() {
                Some((callee, rest)) => (callee.clone(), rest.to_vec()),
                None => {
                    errors.push(PipeError::new(&rhs, "`|>` 右侧的调用缺少调用目标"));
                    return lhs;
                }
            }
        } else {
            (rhs.clone(), Vec::new())
        };
        let member_text = |member: &str| format!(".{member}");
        // 名字类目标：自由函数 / 闭包绑定 / 静态标准库函数 / 实例方法 / 模块函数别名。
        let qualified = match target.kind {
            NodeKind::Name => Some((Shape::Function, None, None)),
            NodeKind::Member => {
                let Some(root) = target.children.first() else {
                    errors.push(PipeError::new(&rhs, "`|>` 右侧的成员访问缺少限定名"));
                    return lhs;
                };
                if root.kind != NodeKind::Name {
                    errors.push(PipeError::new(
                        &rhs,
                        "`|>` 右侧只接受：函数名、类型限定（如 List.distinct / Math.abs）或导入模块别名限定的函数；属性、普通值的成员与任意表达式都不是合法的管道步骤",
                    ));
                    return lhs;
                }
                let owner = root.text.clone().unwrap_or_default();
                let label = target.text.clone().unwrap_or_default();
                // `?.` 是可选成员访问，不是 ADR §3.1 的限定名（只允许由 `.` 组成）。
                // 不能静默把它当普通成员：用户写的可选标记会消失，而且语义没有保留。
                if label.starts_with("?.") {
                    errors.push(PipeError::new(
                        &rhs,
                        "`|>` 右侧的调用目标不能使用可选成员访问 `?.`：管道步骤只接受由 `.` 组成的限定名",
                    ));
                    return lhs;
                }
                let member = label.trim_start_matches('.').to_string();
                // 1) 标准库成员表：is_static 决定注入槽；签名没有参数列表的是属性 → 拒绝。
                let static_flags = stdlib_member_candidates(&owner, &member);
                let signature = static_flags.first().map(|(sig, _)| *sig);
                if !static_flags.is_empty() {
                    let any_static = static_flags.iter().any(|(_, s)| *s);
                    let any_instance = static_flags.iter().any(|(_, s)| !*s);
                    if any_static && any_instance {
                        errors.push(PipeError::new(
                            &rhs,
                            format!("{owner}.{member} 同时存在静态与实例候选，`|>` 无法确定注入位置（歧义）"),
                        ));
                        return lhs;
                    }
                    let sig = signature.unwrap_or("");
                    let Some(parsed) = parse_stdlib_signature(sig) else {
                        errors.push(PipeError::new(
                            &rhs,
                            format!("{owner}.{member} 是属性，不是可调用的管道目标；请直接写 `x.{member}`"),
                        ));
                        return lhs;
                    };
                    let shape = if any_static { Shape::Function } else { Shape::Instance };
                    let provided = args.len() + if any_static { 1 } else { 0 };
                    use crate::check::{align_message, AlignError};
                    let name = format!("{owner}.{member}");
                    let failure = if provided > parsed.total {
                        Some(AlignError::TooMany { total: parsed.total, provided })
                    } else if provided < parsed.required {
                        Some(AlignError::TooFew { required: parsed.required, provided })
                    } else {
                        None
                    };
                    if let Some(failure) = failure {
                        errors.push(PipeError::arity(&rhs, align_message(&name, &failure)));
                    }
                    Some((shape, Some(member.clone()), Some(String::new())))
                } else if let Some(info) = self.types.get(&owner) {
                    // 2) 用户定义类型：实例方法走接收者；字段是属性 → 拒绝。
                    if info.methods.iter().any(|m| same_fn_name(m, &member)) {
                        Some((Shape::Instance, Some(member.clone()), None))
                    } else if info.fields.iter().any(|f| *f == member) {
                        errors.push(PipeError::new(
                            &rhs,
                            format!("{owner}.{member} 是属性（字段），不是可调用的管道目标；请直接写 `x.{member}`"),
                        ));
                        return lhs;
                    } else {
                        errors.push(PipeError::new(
                            &rhs,
                            format!("类型 {owner} 没有可调用的成员 {member}"),
                        ));
                        return lhs;
                    }
                } else if self.aliases.contains(&owner) {
                    // 3) 导入模块别名：`alias.fn(x, …)`。
                    Some((Shape::Alias, None, None))
                } else {
                    errors.push(PipeError::new(
                        &rhs,
                        format!("`|>` 右侧的 `{owner}.{member}` 不是合法的调用目标：`{owner}` 不是已知类型名或导入模块别名（属性、普通值的成员不能作为管道步骤）"),
                    ));
                    return lhs;
                }
            }
            _ => None,
        };
        let Some((shape, member, _)) = qualified else {
            errors.push(PipeError::new(
                &rhs,
                "`|>` 右侧必须是调用目标（函数名、类型限定的实例/静态成员或导入模块别名限定的函数）；字面量、lambda、任意表达式、属性与 `?` 后缀都不是合法步骤",
            ));
            return lhs;
        };
        match shape {
            Shape::Function | Shape::Alias => {
                let injected = Node {
                    kind: NodeKind::Param,
                    start: lhs.start,
                    end: lhs.end,
                    text: None,
                    children: vec![lhs],
                };
                let mut children = Vec::with_capacity(args.len() + 2);
                children.push(target);
                children.push(injected);
                children.extend(args);
                Node { kind: NodeKind::Call, start: node.start, end: node.end, text: None, children }
            }
            Shape::Instance => {
                let member = member.expect("实例成员带成员名");
                let receiver = Node {
                    kind: NodeKind::Member,
                    start: lhs.start,
                    end: target.end,
                    text: Some(member_text(&member)),
                    children: vec![lhs],
                };
                let mut children = Vec::with_capacity(args.len() + 1);
                children.push(receiver);
                children.extend(args.iter().cloned());
                Node { kind: NodeKind::Call, start: node.start, end: node.end, text: None, children }
            }
        }
    }
}

/// 标准库成员的候选（签名原文, 是否静态）。同名多候选时全部返回，由调用方判歧义。
pub(crate) fn stdlib_member_candidates(owner: &str, member: &str) -> Vec<(&'static str, bool)> {
    let mut out = Vec::new();
    for (table_owner, members) in crate::stdlib_members::STD_MEMBERS {
        if *table_owner != owner {
            continue;
        }
        for (name, signature, is_static) in *members {
            if same_fn_name(name, member) {
                out.push((*signature, *is_static));
            }
        }
    }
    out
}

/// 从标准库签名原文解析出的形参表：必填 / 总数 / 名字 / 每段原文（LSP 签名帮助用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StdlibSignature {
    pub required: usize,
    pub total: usize,
    pub names: Vec<String>,
    pub labels: Vec<String>,
}

/// 解析标准库签名原文。返回 None 表示它是属性（没有参数列表）。
///
/// `=>` 是函数类型箭头，不是默认值：`List.map(f: (T) => U)` 的 `f` 仍必填。
pub(crate) fn parse_stdlib_signature(signature: &str) -> Option<StdlibSignature> {
    let open = signature.find('(')?;
    let mut depth = 0i32;
    let mut close = None;
    for (offset, ch) in signature[open..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(open + offset);
                    break;
                }
            }
            _ => {}
        }
    }
    let close = close?;
    let inner = &signature[open + 1..close];
    let mut params: Vec<&str> = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut in_string = false;
    for (i, ch) in inner.char_indices() {
        if ch == '"' {
            in_string = !in_string;
            continue;
        }
        if in_string {
            continue;
        }
        match ch {
            '(' | '<' | '[' | '{' => depth += 1,
            ')' | '>' | ']' | '}' => {
                if depth > 0 {
                    depth -= 1;
                }
            }
            ',' if depth == 0 => {
                params.push(&inner[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if !inner[start..].trim().is_empty() {
        params.push(&inner[start..]);
    }
    let params: Vec<&str> = params.into_iter().filter(|p| !p.trim().is_empty()).collect();
    let has_default = |param: &str| -> bool {
        let mut depth = 0i32;
        let mut chars = param.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '(' | '<' | '[' | '{' => depth += 1,
                ')' | '>' | ']' | '}' => {
                    if depth > 0 {
                        depth -= 1;
                    }
                }
                // `=>`（函数类型箭头）不是默认值：吃掉 `>`，不把 `=` 当默认值。
                '=' if depth == 0 => {
                    if chars.peek() == Some(&'>') {
                        chars.next();
                        continue;
                    }
                    return true;
                }
                _ => {}
            }
        }
        false
    };
    let mut names = Vec::new();
    let mut labels = Vec::new();
    let mut required = 0usize;
    for param in &params {
        let trimmed = param.trim();
        labels.push(trimmed.to_string());
        let mut depth = 0i32;
        let mut name = String::new();
        for ch in trimmed.chars() {
            match ch {
                '(' | '<' | '[' | '{' => depth += 1,
                ')' | '>' | ']' | '}' => {
                    if depth > 0 {
                        depth -= 1;
                    }
                }
                ':' if depth == 0 => break,
                _ => name.push(ch),
            }
        }
        names.push(name.trim().to_string());
        if !has_default(trimmed) {
            required += 1;
        }
    }
    Some(StdlibSignature {
        required,
        total: params.len(),
        names,
        labels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;

    fn forms(src: &str) -> Vec<String> {
        let parsed = parse(src);
        assert!(parsed.diags.is_empty(), "parse diags: {:?}", parsed.diags);
        let table = crate::symbols::collect(&parsed.root);
        let (root, errors) = sugar(&parsed.root, &table);
        assert!(errors.is_empty(), "sugar errors: {:?}", errors);
        fn render(node: &Node) -> String {
            match node.kind {
                NodeKind::Name => node.text.clone().unwrap_or_default(),
                NodeKind::Literal | NodeKind::BytesLiteral => node.text.clone().unwrap_or_default(),
                NodeKind::Param => format!("({})", node.children.iter().map(render).collect::<Vec<_>>().join(" ")),
                NodeKind::Member => {
                    let base = node.children.iter().map(render).collect::<Vec<_>>().join(" ");
                    format!("(. {} {})", node.text.clone().unwrap_or_default(), base)
                }
                NodeKind::Call => format!("(call {})", node.children.iter().map(render).collect::<Vec<_>>().join(" ")),
                NodeKind::Binary => format!("({} {})", node.text.clone().unwrap_or_default(), node.children.iter().map(render).collect::<Vec<_>>().join(" ")),
                NodeKind::Block | NodeKind::Module | NodeKind::ExprStmt | NodeKind::Decl => {
                    format!("({} {})", node.kind.as_str(), node.children.iter().map(render).collect::<Vec<_>>().join(" "))
                }
                other => format!("<{}>", other.as_str()),
            }
        }
        root.children.iter().map(render).collect()
    }

    #[test]
    fn pipe_function_injects_first_argument() {
        let out = forms("print(5 |> add(2))\n");
        assert!(out[0].contains("(call add (5) (2))"), "{}", out[0]);
    }

    #[test]
    fn pipe_chains_are_left_associative() {
        let out = forms("print(5 |> twice |> add(1))\n");
        assert!(out[0].contains("(call twice (5))") && out[0].contains("(call add"), "{}", out[0]);
    }

    #[test]
    fn pipe_namespace_instance_is_receiver_call() {
        let out = forms("print([3, 1, 2] |> List.distinct)\n");
        assert!(out[0].contains("(. .distinct") && out[0].contains("<List>"), "{}", out[0]);
    }

    #[test]
    fn pipe_namespace_static_is_first_argument() {
        let out = forms("print(-5 |> Math.abs)\n");
        assert!(out[0].contains("(. .abs Math)") && out[0].contains("<Unary>"), "{}", out[0]);
    }

    #[test]
    fn stdlib_signature_parser_treats_arrow_as_required() {
        let map = parse_stdlib_signature("xs.map(f: (T) => U) -> List<U>").expect("map 有参数表");
        assert_eq!(map.required, 1, "回调 f 必填");
        assert_eq!(map.total, 1);
        assert_eq!(map.names, vec!["f".to_string()]);
        assert_eq!(map.labels, vec!["f: (T) => U".to_string()]);
        let fold = parse_stdlib_signature("xs.fold(init: U, f: (U, T) => U) -> U").expect("fold 有参数表");
        assert_eq!(fold.required, 2);
        assert_eq!(fold.total, 2);
        assert_eq!(fold.names, vec!["init".to_string(), "f".to_string()]);
        let optional = parse_stdlib_signature("s.split(separator: String = \",\") -> List<String>").expect("split 有参数表");
        assert_eq!(optional.required, 0);
        assert_eq!(optional.total, 1);
        assert!(parse_stdlib_signature("xs.length -> Integer").is_none(), "属性没有参数表");
    }

    #[test]
    fn pipe_rejects_optional_member_and_lhs_question() {
        for src in ["print(5 |> Math?.abs)\n", "print([1] |> List?.distinct)\n"] {
            let parsed = parse(src);
            let table = crate::symbols::collect(&parsed.root);
            let (_, errors) = sugar(&parsed.root, &table);
            assert!(
                errors.iter().any(|error| error.kind == PipeErrorKind::Target && error.message.contains("可选成员")),
                "{src:?}: {errors:?}"
            );
        }
        let src = "fn f(x: Integer) -> Integer => x\nfn g() -> Integer? => 7\nprint(g()? |> f)\n";
        let parsed = parse(src);
        let table = crate::symbols::collect(&parsed.root);
        let (_, errors) = sugar(&parsed.root, &table);
        assert!(
            errors.iter().any(|error| error.kind == PipeErrorKind::Target && error.message.contains("左侧")),
            "{errors:?}"
        );
    }
}
