//! 元编程（`quote` / `comptime` / 宏展开）的共享规则。
//!
//! 解释器、C 后端、LLVM 后端**必须**用同一份规则：`quote` 产出的文本要逐字节相同，
//! `comptime` 的取值口径（块的哪一条语句产生值）、宏的形参替换与卫生性改名也要相同。
//! 规则写在这里，三处调用，不许各自再写一份（见 docs/decisions/0026 / 0027）。

use crate::lexer::Token;
use crate::parser::{Node, NodeKind};
use std::collections::HashMap;

/// `quote { ... }` 的文本渲染：取块内源码区间，去掉最外层花括号。
///
/// 规则（与解释器 `eval.rs` 的 `NodeKind::Quote` 分支一致）：
///
/// 1. 区间是块的 token 跨度 `[block.start, block.end)` 对应的**源码字节**；
/// 2. 整体 `trim()`；
/// 3. 若首尾是 `{` / `}` 就去掉，再 `trim()` 一次。
///
/// 块里的名字**不求值、不检查**：`quote { a + b }` 里 a、b 未定义也照常产出 `"a + b"`。
pub fn quote_text<'a>(src: &'a str, tokens: &[Token], block: &Node) -> &'a str {
    let start = tokens.get(block.start).map(|t| t.start).unwrap_or(0);
    let end = tokens
        .get(block.end.saturating_sub(1))
        .map(|t| t.end)
        .unwrap_or(start);
    let text = src[start.min(src.len())..end.min(src.len())].trim();
    // 去掉最外层花括号，只留里面的片段
    text.strip_prefix('{')
        .and_then(|t| t.strip_suffix('}'))
        .unwrap_or(text)
        .trim()
}

/// `comptime` 块的值节点：块末位那条表达式语句里的表达式。
///
/// 与解释器 `exec_block` 的口径一致：块的值取**最后一条语句**的值，
/// 而只有表达式语句 / 表达式节点自身会产生值。取不到（末位是 let / for / if）
/// 时返回 `None`：原生后端对这种块直接报错，而不是猜一个值。
pub fn block_value_node(block: &Node) -> Option<&Node> {
    if block.kind != NodeKind::Block {
        return Some(block);
    }
    let last = block.children.last()?;
    match last.kind {
        NodeKind::ExprStmt => last.children.first(),
        _ => None,
    }
}

/// comptime 块内被禁止的 IO 调用：静态扫出第一个 `print` / `write`。
///
/// 解释器是在**运行期**拒绝（`forbid_io_in_comptime`）；原生后端在生成期就拒绝，
/// 这样不会为了一个注定失败的块生成代码。口径（哪些名字算 IO）与解释器对齐：
/// 只有内建的 `print` / `write`，成员方法调用不算。
pub fn comptime_io_call(node: &Node) -> Option<String> {
    if node.kind == NodeKind::Call {
        if let Some(callee) = node.children.first() {
            if callee.kind == NodeKind::Name {
                if let Some(name) = &callee.text {
                    if matches!(name.as_str(), "print" | "write") {
                        return Some(name.clone());
                    }
                }
            }
        }
    }
    for child in &node.children {
        if let Some(name) = comptime_io_call(child) {
            return Some(name);
        }
    }
    None
}

/// comptime 块内出现 IO 时的报错文案（三处共用同一句）。
pub fn comptime_io_message(what: &str) -> String {
    format!("comptime 块内不能执行 IO：{what}（见 0026）")
}

/// 宏的形参名（按出现顺序）。
pub fn macro_params(def: &Node) -> Vec<String> {
    def.children
        .iter()
        .filter(|c| c.kind == NodeKind::Param)
        .filter_map(|c| c.text.clone())
        .collect()
}

/// `$$name(args)$$` 调用点的拆解：返回 (宏名, 实参语法)。
///
/// 报错文案与解释器完全一致，三处共用。
pub fn macro_call_parts(call: &Node) -> Result<(String, Vec<Node>), String> {
    let Some(inner) = call.children.first() else {
        return Err("宏调用缺少内容".to_string());
    };
    if inner.kind != NodeKind::Call {
        return Err("$ ... $ 里必须是一次宏调用".to_string());
    }
    let Some(name) = inner.children.first().and_then(|callee| callee.text.clone()) else {
        return Err("宏调用缺少名字".to_string());
    };
    let actual: Vec<Node> = inner
        .children
        .iter()
        .skip(1)
        .filter(|c| c.kind == NodeKind::Param)
        .filter_map(|p| p.children.first().cloned())
        .collect();
    Ok((name, actual))
}

/// 一次宏展开：形参按位置换成实参语法，宏体自己声明的名字加 `tag` 后缀。
///
/// `tag` 由调用方决定：解释器用 `$序号`（解释器的名字允许 `$`），
/// C / LLVM 用 `___macro序号`（三连下划线在产物里不会与任何用户标识符撞名，
/// 见 names.rs 的单射性论证）。
pub fn expand(def: &Node, actual: &[Node], tag: &str) -> Result<Node, String> {
    let name = def.text.clone().unwrap_or_default();
    let formal = macro_params(def);
    if formal.len() != actual.len() {
        return Err(format!(
            "宏 {name} 需要 {} 个参数，这里给了 {}",
            formal.len(),
            actual.len()
        ));
    }
    let params: HashMap<String, Node> = formal.into_iter().zip(actual.iter().cloned()).collect();
    let body = crate::eval::body_for(def).ok_or_else(|| format!("宏 {name} 缺少宏体"))?;
    // 宏体自己声明的名字统一改名，防止捕获实参里的同名变量（见 0027 的卫生性）
    let mut declared = Vec::new();
    declared_names(body, &mut declared);
    let mut rename = HashMap::new();
    for original in declared {
        rename
            .entry(original.clone())
            .or_insert_with(|| format!("{original}{tag}"));
    }
    Ok(rewrite_macro_body(body, &rename, &params))
}

/// 宏展开时的语法重写：先替换形参，再把宏体自己声明的名字改名。
///
/// 改名是**纯语法替换**——子树上同名的声明与引用一起改，与词法作用域一致，
/// 不需要名字解析（见 0027）。
pub fn rewrite_macro_body(
    node: &Node,
    rename: &HashMap<String, String>,
    params: &HashMap<String, Node>,
) -> Node {
    // 形参：整个节点换成实参的语法
    if node.kind == NodeKind::Name {
        if let Some(text) = &node.text {
            if let Some(argument) = params.get(text) {
                return argument.clone();
            }
        }
    }
    let mut out = node.clone();
    // 只改「承载声明或引用」的节点，避免把字段名、成员名、类型名一起改掉
    if matches!(
        node.kind,
        NodeKind::Decl | NodeKind::Name | NodeKind::Param | NodeKind::Pattern
    ) {
        if let Some(text) = &node.text {
            if let Some(fresh) = rename.get(text) {
                out.text = Some(fresh.clone());
            }
        }
    }
    out.children = node
        .children
        .iter()
        .map(|child| rewrite_macro_body(child, rename, params))
        .collect();
    out
}

/// 收集一个子树里自己声明的名字（`let` / `var` 与 `for` 绑定）。
pub fn declared_names(node: &Node, out: &mut Vec<String>) {
    match node.kind {
        NodeKind::Decl => {
            // 解构声明 `var (a, b) = …` 的名字在 Pattern 里（Decl.text 为 None）：
            // 宏展开的卫生性改名必须把它们也算进来，否则宏体里的解构会与实参撞名。
            if node.text.is_none() {
                for child in &node.children {
                    if child.kind == NodeKind::Pattern {
                        let mut names = Vec::new();
                        crate::check::pattern_names(child, &mut names);
                        out.extend(names.into_iter().map(|(name, _)| name));
                    }
                }
                return;
            }
            if let Some(name) = &node.text {
                out.push(name.clone());
            }
        }
        NodeKind::Pattern => {
            let mut names = Vec::new();
            crate::check::pattern_names(node, &mut names);
            out.extend(names.into_iter().map(|(name, _)| name));
            return;
        }
        _ => {}
    }
    for child in &node.children {
        declared_names(child, out);
    }
}

/// 宏展开的层数上限（与解释器一致，见 0027）。
pub const MACRO_MAX_DEPTH: u32 = 64;

/// 超过层数上限时的报错文案。
pub fn macro_depth_message() -> String {
    format!("宏展开超过 {MACRO_MAX_DEPTH} 层，疑似无限递归")
}
