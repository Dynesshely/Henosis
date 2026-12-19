//! 0.2 类型系统范围（Option A 增量）的验收基线。
//!
//! 见 docs/decisions/0024-type-system.md 的「2026-12-19 决定」一节：
//! 保留当前 checker，不引入完整统一；已知错误必须继续报错，Unknown 必须继续放行。

use henosis::check::{check, CheckCode};
use henosis::parser::parse;
use henosis::symbols::collect;

fn errors(src: &str) -> Vec<henosis::check::CheckError> {
    let root = parse(src).root;
    let table = collect(&root);
    check(&root, &table)
}

#[test]
fn known_static_errors_stay_errors() {
    let cases = [
        ("let n: Integer = \"abc\"\n", CheckCode::AnnotationMismatch),
        (
            "let a: Integer? = null\nlet b: Integer = a\n",
            CheckCode::AnnotationMismatch,
        ),
        (
            "let xs: List<Integer> = [1, \"a\"]\n",
            CheckCode::MixedListElement,
        ),
    ];
    for (src, code) in cases {
        let found = errors(src);
        assert!(
            found.iter().any(|e| e.code == code),
            "0.2 增量基线必须继续抓住已知错误 {code:?} in {src:?}: {found:?}"
        );
    }
}

#[test]
fn unknown_inference_stays_deferred() {
    let src = "let x: Integer = mystery()\nfn mystery() -> Integer => 1\n";
    let found = errors(src);
    assert!(
        found.is_empty(),
        "Unknown 必须继续放行，不能制造误报：{found:?}"
    );
}

/// 0.2 增量：显式 `return` 与返回标注的一致性，和函数尾表达式走同一条规则。
/// 以前只看尾表达式，`fn f() -> Integer { return "abc" }` 整个漏报。
#[test]
fn explicit_return_must_match_declared_return_type() {
    let cases = [
        "fn f() -> Integer {\n    return \"abc\"\n}\n",
        "fn f(flag: Boolean) -> Integer {\n    if flag { return \"abc\" }\n    0\n}\n",
    ];
    for src in cases {
        let found = errors(src);
        assert!(
            found.iter().any(|e| e.code == CheckCode::ReturnMismatch),
            "显式 return 与返回标注不符必须报错（ReturnMismatch） in {src:?}: {found:?}"
        );
    }
}

/// 正例：相符、子类型、经窄化后的可空值、以及推不出来的类型都必须放行。
#[test]
fn explicit_return_that_matches_or_is_unknown_stays_ok() {
    let cases = [
        "fn f() -> Integer {\n    return 1\n}\n",
        "fn f(n: Integer) -> Number {\n    return n\n}\n",
        "fn f(a: Integer?) -> Integer {\n    if a != null {\n        return a\n    }\n    0\n}\n",
        "fn f() -> Integer {\n    return (x) => x\n}\n",
    ];
    for src in cases {
        let found = errors(src);
        assert!(
            found.is_empty(),
            "return 的值与标注相容、或推不出来（Unknown）时必须放行 in {src:?}: {found:?}"
        );
    }
}

/// F1：`comptime`（Macro）块里的 `return` 是块自己的值，不冒出块外，
/// 不能拿外层函数的返回标注去比较；与 Quote 同一处置。
#[test]
fn comptime_return_is_not_checked_against_enclosing_function() {
    let cases = [
        "fn f() -> Integer {\n    comptime { return \"abc\" }\n    0\n}\n",
        "fn f() -> Integer {\n    let value: Text = comptime { return \"abc\" }\n    0\n}\n",
    ];
    for src in cases {
        let found = errors(src);
        assert!(
            found.is_empty(),
            "comptime 块内 return 归属块本身，不应按外层 -> Integer 误报任何诊断 in {src:?}: {found:?}"
        );
    }
}

/// F2 正例：`is` / `is not` 配 null 是 0004 的可空判定写法，
/// 窄化必须与 `==` / `!=` 同口径（then / else 两个方向都要对）。
#[test]
fn is_null_and_is_not_null_narrow_like_equality() {
    let cases = [
        "fn f(a: Integer?) -> Integer {\n    if a is not null {\n        return a\n    }\n    0\n}\n",
        "fn f(a: Integer?) -> Integer {\n    if a is null {\n        return 0\n    } else {\n        return a\n    }\n}\n",
        "fn f(a: Integer?) -> Integer {\n    if a is not null {\n        let x: Integer = a\n        return x\n    }\n    0\n}\n",
    ];
    for src in cases {
        let found = errors(src);
        assert!(
            found.is_empty(),
            "is / is not null 的窄化正例必须放行 in {src:?}: {found:?}"
        );
    }
}

/// F2 反例：窄化只改可空性，分支内的返回类型仍要按标注检查；
/// `is null` 的 then 分支仍然是可空值（不能把 truthy 方向弄反）。
#[test]
fn is_null_narrowing_keeps_return_checks_sound() {
    let cases = [
        "fn f(a: Integer?) -> Integer {\n    if a is not null {\n        return \"abc\"\n    }\n    0\n}\n",
        "fn f(a: Integer?) -> Integer {\n    if a is null {\n        return 0\n    } else {\n        return \"abc\"\n    }\n}\n",
        "fn f(a: Integer?) -> Integer {\n    if a is null {\n        return a\n    }\n    0\n}\n",
        // `is not null` 的 else 方向不窄化：这里仍是可空值，必须继续报错。
        "fn f(a: Integer?) -> Integer {\n    if a is not null {\n        return 0\n    } else {\n        return a\n    }\n}\n",
    ];
    for src in cases {
        let found = errors(src);
        assert!(
            found.iter().any(|e| e.code == CheckCode::ReturnMismatch),
            "is / is not null 分支里返回错型仍须报 ReturnMismatch in {src:?}: {found:?}"
        );
    }
}
