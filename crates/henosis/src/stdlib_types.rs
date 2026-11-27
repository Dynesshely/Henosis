//! 从 `stdlib_members` 的签名文本里取**返回类型**，翻译成与后端无关的 `Ty`。
//!
//! 为什么单独一个模块：`stdlib_members.rs` 是 `docs/stdlib/**/*.md` 的**生成物**
//! （`scripts/gen-stdlib-members.ps1`），往里加代码会被
//! `tests/stdlib_members.rs::generated_table_matches_docs` 判红。
//!
//! 为什么需要它：两个原生后端各自手写着一份「内建成员 → 自己的类型表示」的表
//! （`cbackend::builtin_return` 40 项、`llvm::expr_type_of` 里另有一份，
//! 用的是 `hi_result` / `%hi_result` 两种写法）。两份都是从签名推的，
//! 也都会因为手写而漂移。把「读签名」这件事收在这里，两侧只需做
//! 「类型文本 → 自己的表示」这一层翻译。

use crate::ir::Ty;

/// 从成员签名文本里取出**返回类型**原文。
///
/// 签名形如 `Integer.parse(s: String) -> Result<Integer, ParseError>`，
/// 返回 `Some("Result<Integer, ParseError>")`；属性有两种写法——
/// `Integer.Constants.Max: Integer` 与 `xs.length -> Integer`；
/// 没有 `->` 的方法（返回 None）返回 `None`。
pub fn return_type_text(signature: &str) -> Option<&str> {
    // 属性形态（没有括号）：两种写法都要认。
    if !signature.contains('(') {
        if let Some((_, ty)) = signature.rsplit_once("->") {
            return Some(ty.trim());
        }
        let (_, ty) = signature.rsplit_once(": ")?;
        return Some(ty.trim());
    }
    // 方法形态：取最后一个 `->` 之后。
    let (_, ret) = signature.rsplit_once("->")?;
    Some(ret.trim())
}

/// 内建成员的返回类型（查生成的签名表）。
pub fn member_return_ty(owner: &str, name: &str) -> Option<Ty> {
    let rows = crate::stdlib_members::members_of(owner)?;
    let signature = rows
        .iter()
        .find(|(member, _, _)| *member == name)
        .map(|(_, signature, _)| *signature)?;
    Some(ty_of_return_text(return_type_text(signature)?))
}

/// 返回类型文本 → `Ty`。
///
/// 只认**顶层**形态。嵌套载荷（`Result<Integer, ParseError>` 里的 `Integer`）
/// 不进 `Ty`——`Ty` 是给后端选表示用的，载荷类型由后端按自己的表决定。
pub fn ty_of_return_text(text: &str) -> Ty {
    let text = text.trim().trim_end_matches('?');
    if text.starts_with("Result<") {
        // `Ty` 表达不了「哪一种 Result」：`hi_result` / `hi_dt_result` /
        // `hi_regex_result` 在 C 侧是不同聚合，`switch Ok(t)` 的载荷类型要靠它区分。
        // 统一落成 `Named("Result")` 会让 `17-time` 之类的 switch 认错类型。
        return Ty::Unknown;
    }
    if text.starts_with("List<") {
        return Ty::List(Box::new(Ty::Int));
    }
    if text.starts_with("Map<") {
        return Ty::Map(Box::new(Ty::Text), Box::new(Ty::Int));
    }
    match text {
        "Integer" | "int" => Ty::Int,
        "Number" => Ty::Num,
        "String" => Ty::Text,
        "Boolean" => Ty::Bool,
        "None" => Ty::NoneTy,
        other => Ty::Named(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn return_type_text_handles_all_signature_shapes() {
        // 方法形态。
        assert_eq!(
            return_type_text("Integer.parse(s: String) -> Result<Integer, ParseError>"),
            Some("Result<Integer, ParseError>")
        );
        // 属性形态：`名字: 类型`。
        assert_eq!(return_type_text("Integer.Constants.Max: Integer"), Some("Integer"));
        // 属性形态：`接收者.属性 -> 类型`（列表 / 映射的长度走这种）。
        assert_eq!(return_type_text("xs.length -> Integer"), Some("Integer"));
        // 没有 `->` 的方法：返回 None（不是空串）。
        assert_eq!(return_type_text("Log.debug(msg: String)"), None);
    }

    /// 全库遍历：**每一个**成员签名都要能解析出返回类型。
    ///
    /// 这条守的是「共享事实源不完整」——漏一个，那个内建在后端就退化成默认类型。
    #[test]
    fn every_stdlib_member_has_a_return_type() {
        let mut missing = Vec::new();
        for (owner, rows) in crate::stdlib_members::STD_MEMBERS {
            for (name, signature, _) in rows.iter() {
                if return_type_text(signature).is_none() {
                    missing.push(format!("{owner}.{name} = {signature}"));
                }
            }
        }
        assert!(
            missing.is_empty(),
            "{} 个成员签名缺返回类型:\n{}",
            missing.len(),
            missing.join("\n")
        );
    }

    /// `Result` 一律落 `Unknown`：`Ty` 表达不了「哪一种 Result」。
    #[test]
    fn result_types_stay_unknown() {
        assert!(matches!(ty_of_return_text("Result<Integer, ParseError>"), Ty::Unknown));
    }
}
