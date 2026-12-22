//! 从 `stdlib_members` 的签名文本里取**返回类型**，翻译成与后端无关的 `Ty`。
//!
//! 为什么单独一个模块：`stdlib_members.rs` 是 `docs/stdlib/**/*.md` 的**生成物**
//! （`scripts/gen-stdlib-members.ps1`），往里加代码会被
//! `tests/stdlib_members.rs::generated_table_matches_docs` 判红。
//!
//! 为什么需要它：两个原生后端各自手写着一份「内建成员 → 自己的类型表示」的表
//! （`cbackend.rs` 的 `builtin_return` 40 项、`llvm::expr_type_of` 里另有一份，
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

/// **后端支持、但 `docs/stdlib` 没有记录**的成员（qualified 名）。
///
/// 这不是随便列的清单，而是一次比对的结果：拿两个原生后端手写表里的条目去查
/// 生成的文档表，查不到的就是它们。成因有两类：
///
/// 1. **文档缺口**：后端实现了、文档函数表里没有（`fs.join` 一类纯计算函数最容易漏）；
/// 2. **命名不同**：文档与后端各叫一个名字（`process.env.get` vs `Process.get`、
///    `Json.serialize` vs `Json.stringify`、`process.cwd` vs `Process.currentDirectory`）。
///
/// 这张表的作用是让「偏差」**可见且可清空**：`backend_only_entries_are_still_absent`
/// 会在某项被补进文档之后变红，提醒把它从这里删掉。
///
/// **当前为空**：16 项偏差已全部收口——第 1 类的 5 个 `fs.*` 与 4 个 `Log.<level>`
/// 补进了文档；第 2 类按「文档服从后端真实名字」处理：`Process.get` / `Process.platform` /
/// `Process.architecture` 改成文档侧的名字，`Json.stringify` / `DateTime.format` /
/// `DateTime.unixMillis` / `DateTime.inZone` 则以真实存在的成员补进函数表。
///
/// 新增条目要同上：先用两个后端的手写表比对出偏差，再把成因写在这段注释里。
pub const BACKEND_ONLY: &[&str] = &[];

/// **临时**：`Bytes` 的静态构造入口（ADR 0044 D2）。
///
/// 与 `check::BYTES_MEMBERS` 是同一批工作留下的**同一性质**的临时事实源：
/// `docs/stdlib/core/bytes.md` 还没落地，而下面两件事都必须问「共享事实源」——
///
/// 1. `?` 的传播载荷（`propagated_result_ty`）：问不到就退回占位名
///    `Ty::Named("Result")`，两个后端于是各猜一次（猜出 `hi_result` / `%hi_result`，
///    而 `Bytes` 载荷要的是 `hi_bytes_result` / `%hi_bytes_result`）；
/// 2. `let b = Bytes.fromHex(s)` 这类槽的**初值类型**（`builtin_member_ty`）。
///
/// `bytes.md` 落地、生成表接管之后，把这张表与 `check.rs` 的同名临时表一起删掉。
pub const BYTES_STATIC_SIGNATURES: &[(&str, &str)] = &[
    ("fromHex", "Bytes.fromHex(s: String) -> Result<Bytes, Text>"),
    (
        "fromBase64",
        "Bytes.fromBase64(s: String) -> Result<Bytes, Text>",
    ),
    (
        "fromList",
        "Bytes.fromList(xs: List<Integer>) -> Result<Bytes, Text>",
    ),
];

/// 查临时表（`Bytes` 之外一律返回 `None`）。
fn bytes_static_signature(owner: &str, name: &str) -> Option<&'static str> {
    if owner != "Bytes" {
        return None;
    }
    BYTES_STATIC_SIGNATURES
        .iter()
        .find(|(member, _)| *member == name)
        .map(|(_, signature)| *signature)
}

/// 内建成员的返回类型（查生成的签名表）。
pub fn member_return_ty(owner: &str, name: &str) -> Option<Ty> {
    if let Some(signature) = bytes_static_signature(owner, name) {
        return Some(ty_of_return_text(return_type_text(signature)?));
    }
    let rows = crate::stdlib_members::members_of(owner)?;
    let signature = rows
        .iter()
        .find(|(member, _, _)| *member == name)
        .map(|(_, signature, _)| *signature)?;
    Some(ty_of_return_text(return_type_text(signature)?))
}

/// 返回类型的**原文**（不经 `Ty` 翻译）。
///
/// 后端接共享表时用这个而不是 [`member_return_ty`]：`Ty` 只有 10 个变体，
/// 而两个后端各自需要 15–20 种表示（`hi_result` / `hi_dt_result` / `hi_regex_result`
/// / `%hi_json_str_result` …）。让 `Ty` 去表达这些，等于把后端的表示搬进 IR——
/// 那正是 D4（`Ty` 是抽象类型）要避免的。
///
/// 所以分工是：**「文档说了什么」由这里提供**（一份事实源），
/// **「这个返回类型在我的后端里长什么样」由后端翻译**（各家一份，可验证）。
pub fn member_return_text(owner: &str, name: &str) -> Option<&'static str> {
    if let Some(signature) = bytes_static_signature(owner, name) {
        return return_type_text(signature);
    }
    let rows = crate::stdlib_members::members_of(owner)?;
    let signature = rows
        .iter()
        .find(|(member, _, _)| *member == name)
        .map(|(_, signature, _)| *signature)?;
    return_type_text(signature)
}

/// 返回类型如果是 `Result<Ok, Err>`，取出 (Ok, Err) 两段原文。
///
/// 后端需要靠**载荷**区分聚合表示：文档里 `Result<String, FsError>` 与
/// `Result<String, JsonError>` 都合法，但后端分别是 `hi_str_result` 与
/// `hi_json_str_result`——只看「是 Result」不够。
pub fn result_payloads(text: &str) -> Option<(&str, &str)> {
    let inner = text.trim().strip_prefix("Result<")?.strip_suffix('>')?;
    // 按顶层逗号切（`List<Entry>` 里的逗号不算）。
    let mut depth = 0usize;
    for (index, ch) in inner.char_indices() {
        match ch {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                return Some((inner[..index].trim(), inner[index + 1..].trim()));
            }
            _ => {}
        }
    }
    None
}

/// `Result<Ok, Err>` 的两个载荷原文 → 后端无关的 `Ty::Result`。
///
/// 只给「下降期必须知道**被传播表达式**的结果类型」的地方用（`lower_try`）——
/// `?` 的临时槽以前写成占位的 `Ty::Named("Result")`，载荷信息在那里就丢了，
/// 后端只能各猜一次。这里把文档签名（共享事实源）直接翻成 `Ty`。
///
/// **`Json.parse` 的 Ok 在文档里是裸 `T`**（`Result<T, JsonError>`）：那是
/// 「树」的泛化写法，运行时给的始终是 `Json` 句柄（C 的 `hi_json_result` /
/// LLVM 的 `%hi_json_result`）。全库只有这一条签名用 `T`（见
/// `every_stdlib_member_has_a_return_type` 扫的同一张表），所以在这里按 `Json`
/// 落地；否则 `Ty::Named("T")` 会在后端选出一个不存在的聚合。
pub fn result_ty_of_texts(ok: &str, err: &str) -> Ty {
    Ty::Result(Box::new(payload_ty_of_text(ok.trim())), Box::new(payload_ty_of_text(err.trim())))
}

/// 单个载荷原文 → `Ty`（`T` 是 `Json` 的泛化写法，见 `result_ty_of_texts`）。
fn payload_ty_of_text(text: &str) -> Ty {
    if text == "T" {
        return Ty::Named("Json".to_string());
    }
    ty_of_return_text(text)
}

/// C 后端的类型名 → `docs/stdlib` 里的类型名。
///
/// 两个后端的类型推断都以**自己的表示**为索引（`const char*` / `hi_ilist`），
/// 而文档用语言层的类型名（`String` / `List`）。翻译成文档名之后，
/// 返回值就可以查共享事实源了。
///
/// 只列「文档里有对应类型」的那些；`hi_slist` 归到 `List` 是刻意的——
/// 文档不区分稠密/稀疏列表，两者的实例方法集合相同。
pub fn doc_type_of_c_ctype(ctype: &str) -> Option<&'static str> {
    match ctype {
        "const char*" => Some("String"),
        "hi_ilist" | "hi_slist" => Some("List"),
        "hi_map" => Some("Map"),
        "hi_regex *" => Some("Regex"),
        "hi_datetime" => Some("DateTime"),
        "hi_duration" => Some("Duration"),
        "hi_int" => Some("Integer"),
        "hi_float" => Some("Number"),
        _ => None,
    }
}

/// 某个 `owner.name` 是否是文档记录的成员。
///
/// 与 [`member_return_ty`] 分开：这个只回答「文档里有没有」，
/// 用来区分「文档缺口」与「真的不存在」。
pub fn is_documented(owner: &str, name: &str) -> bool {
    crate::stdlib_members::members_of(owner).is_some_and(|rows| {
        rows.iter().any(|(member, _, _)| *member == name)
    })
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
        "Bytes" => Ty::Bytes,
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

    /// `BACKEND_ONLY` 是「文档缺口」清单，**清空它**才是目标。
    ///
    /// 某项一旦被补进 `docs/stdlib`，这条就会变红，提醒把它从清单里删掉。
    /// 这样清单只会变短、不会悄悄变成永久豁免。
    #[test]
    fn backend_only_entries_are_still_absent_from_docs() {
        let mut fixed = Vec::new();
        for qualified in BACKEND_ONLY {
            let (owner, name) = qualified.split_once('.').expect("清单项必须是 owner.name");
            if is_documented(owner, name) {
                fixed.push(*qualified);
            }
        }
        assert!(
            fixed.is_empty(),
            "{} 项已补进 docs/stdlib，请从 BACKEND_ONLY 删掉: {:?}",
            fixed.len(),
            fixed
        );
    }

    #[test]
    fn result_payloads_splits_at_top_level_comma() {
        assert_eq!(result_payloads("Result<String, FsError>"), Some(("String", "FsError")));
        // `List<Entry>` 里的逗号不是顶层分隔符。
        assert_eq!(
            result_payloads("Result<List<Entry>, FsError>"),
            Some(("List<Entry>", "FsError"))
        );
        // 嵌套括号对齐。
        assert_eq!(
            result_payloads("Result<Map<String, Integer>, FsError>"),
            Some(("Map<String, Integer>", "FsError"))
        );
        assert_eq!(result_payloads("Boolean"), None);
    }

    /// `Result` 一律落 `Unknown`：`Ty` 表达不了「哪一种 Result」。
    #[test]
    fn result_types_stay_unknown() {
        assert!(matches!(ty_of_return_text("Result<Integer, ParseError>"), Ty::Unknown));
    }
}
