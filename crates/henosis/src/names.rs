//! 原生后端（C / LLVM）共用的标识符编码。
//!
//! Henosis 允许连字符标识符（get-primes、is-composite），而 C 与 LLVM IR 的标识符
//! 只接受 [A-Za-z0-9_]（还不许以数字开头）。所有生成后端都必须先把名字映射到合法
//! 字符集，而且**必须用同一套映射**，否则同一份程序在 C 与 .ll 产物里的函数名对不上，
//! 没法对照调试。
//!
//! 规则（只在这里定义一处，调用点不许各自转义）：
//!
//! - 字母 / 数字：原样；
//! - 下划线：翻倍成两个下划线；
//! - 连字符：一个下划线。
//!
//! 于是 get-primes 编码成 get_primes，而 get_primes 编码成 get__primes：两个不同的
//! 名字不会撞到同一个产物符号。
//!
//! 单射性：下划线段在产物里长度翻倍（2k），连字符段是原长（k），因此只要名字里没有
//! 连字符与下划线相邻的混排（以及 --），产物就是唯一可解的。词法器本身不允许 --，
//! 剩下的相邻混排由 encode_tree 直接报错 —— 宁可明确拒绝，也不要静默生成两个撞名的
//! 符号。
//!
//! 覆盖范围：函数名、变量名、形参名、记录字段名、成员名、extend / 类方法名、类型名。
//! 生成器自己的临时符号（%t12、hi_t3、块标签 %then.7）本来就是合法且唯一的，不参与
//! 这套编码。

use crate::parser::{Node, NodeKind};

/// 把一个 Henosis 标识符映射成 C / LLVM 都能用的标识符。
///
/// 不含连字符与下划线的名字原样返回。
pub fn encode_ident(name: &str) -> String {
    // 绝大多数名字是纯字母数字：直接原样返回，避免多余分配。
    if !name.contains(['-', '_']) {
        return name.to_string();
    }
    let mut out = String::with_capacity(name.len() + 4);
    for ch in name.chars() {
        match ch {
            '_' => out.push_str("__"),
            '-' => out.push('_'),
            other => out.push(other),
        }
    }
    out
}

/// 名字里是否存在会被编码抹平（进而撞名）的相邻混排。
///
/// 连字符必须夹在下划线之外，产物才唯一可解：
/// 一个混排段的产物长度是「段长 + 下划线个数」，与纯下划线段会撞车
/// （例：a-_-b 与 a__b 都编码成 a____b）。-- 词法器不会产出，这里一并拦下是
/// 为了防御手写的 AST / 未来的词法放宽。
pub fn is_ambiguous(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes
        .windows(2)
        .any(|pair| matches!(pair, b"-_" | b"_-" | b"--"))
}

/// 报错文案：C / LLVM 两个后端共用，避免口径不一致。
pub fn ambiguity_message(name: &str) -> String {
    format!(
        "标识符 {name} 里连字符与下划线相邻，编码后可能与另一个名字撞车；\
         原生后端要求这类名字改成不混排的写法（例：a-b_c 改成 a_b-c）"
    )
}

/// 需要参与编码的节点类型：这些节点的 text 是标识符，而不是源码片段 / 字面量。
fn rewrites(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Fn
            | NodeKind::Decl
            | NodeKind::Param
            | NodeKind::Name
            | NodeKind::Member
            | NodeKind::Field
            | NodeKind::Pattern
            | NodeKind::Class
            | NodeKind::Record
            | NodeKind::Interface
            | NodeKind::Extend
            | NodeKind::Type
            | NodeKind::Implements
            | NodeKind::Extends
            | NodeKind::ForClause
            | NodeKind::DefaultValue
    )
}

/// 就地编码整棵树里的标识符。语法树各处的名字从此都是产物符号名，
/// 生成后端不必（也不许）再在每个调用点转义。
pub fn encode_tree(root: &mut Node) -> Result<(), String> {
    encode_node(root)
}

fn encode_node(node: &mut Node) -> Result<(), String> {
    if rewrites(node.kind) {
        if let Some(text) = node.text.as_mut() {
            if is_ambiguous(text) {
                return Err(ambiguity_message(text));
            }
            *text = encode_ident(text);
        }
    }
    for child in &mut node.children {
        encode_node(child)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hyphen_and_underscore_do_not_collide() {
        // 用户点名的用例：连字符名字与下划线名字必须落成两个不同符号。
        assert_eq!(encode_ident("get-primes"), "get_primes");
        assert_eq!(encode_ident("get_primes"), "get__primes");
        assert_eq!(encode_ident("a-b-c"), "a_b_c");
        assert_eq!(encode_ident("a_b_c"), "a__b__c");
        assert_eq!(encode_ident("is-composite"), "is_composite");
        assert_eq!(encode_ident("x-1"), "x_1");
        assert_eq!(encode_ident("x_1"), "x__1");
    }

    #[test]
    fn encoding_is_injective_on_supported_names() {
        let names = [
            "get-primes",
            "get_primes",
            "a-b-c",
            "a_b_c",
            "a-b_c",
            "a_b-c",
            "_x",
            "x_",
            "-x",
            "x-",
            "a_b",
            "a-b",
            "list",
            "A-B",
            "aB",
            "x-1",
            "x_1",
            "x-1-y",
            "x_1_y",
        ];
        let mut seen: Vec<(String, String)> = Vec::new();
        for name in names {
            let encoded = encode_ident(name);
            assert!(
                encoded.chars().all(|c| c.is_alphanumeric() || c == '_'),
                "{name} 编码后出现非法字符：{encoded}"
            );
            assert!(
                !encoded.starts_with(|c: char| c.is_ascii_digit()),
                "{name} 编码后以数字开头：{encoded}"
            );
            if let Some((other_encoded, other)) =
                seen.iter().find(|(previous, _)| *previous == encoded)
            {
                panic!("{name} 与 {other} 撞名：{other_encoded}");
            }
            seen.push((encoded, name.to_string()));
        }
    }

    #[test]
    fn adjacent_mixed_separators_are_rejected() {
        // a-_b 与 a_-b 都会编码成 a__b，与 a_b（编码成 a__b）撞车：直接报错，不静默。
        assert!(is_ambiguous("a-_b"));
        assert!(is_ambiguous("a_-b"));
        assert!(is_ambiguous("a--b"));
        assert!(!is_ambiguous("a-b_c"));
        assert!(!is_ambiguous("get-primes"));
        assert!(!is_ambiguous("get_primes"));
    }

    #[test]
    fn tree_encoding_covers_functions_fields_and_members() {
        let src = "record R { get-x: Integer }
fn get-primes(n: Integer) -> Integer {
    n
}
";
        let mut parsed = crate::parser::parse(src);
        encode_tree(&mut parsed.root).expect("不含混排的名字应当编码成功");
        let flat = flatten(&parsed.root);
        assert!(
            flat.contains(&"get_primes".to_string()),
            "函数名没有编码：{flat:?}"
        );
        assert!(
            flat.contains(&"get_x".to_string()),
            "字段名没有编码：{flat:?}"
        );
        assert!(
            !flat.iter().any(|text| text == "get-primes"),
            "仍有连字符名字：{flat:?}"
        );
    }

    fn flatten(node: &Node) -> Vec<String> {
        let mut out: Vec<String> = node.text.iter().cloned().collect();
        for child in &node.children {
            out.extend(flatten(child));
        }
        out
    }
}
