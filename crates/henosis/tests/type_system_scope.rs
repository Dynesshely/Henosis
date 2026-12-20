//! 0.2 类型系统范围（Option A 增量）的验收基线。
//!
//! 见 docs/decisions/0024-type-system.md 的「2026-12-19 决定」一节：
//! 保留当前 checker，不引入完整统一；已知错误必须继续报错，Unknown 必须继续放行。

use henosis::check::{CheckCode, check};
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

/// F3 正例：null guard 的 then 分支提前 return 后，同一块的后续语句里
/// 被检查的变量已经确定非空（`== null` 与 `is null` 两种写法同口径）。
#[test]
fn null_guard_early_return_narrows_following_statements() {
    let cases = [
        "fn f(a: Integer?) -> Integer {\n    if a == null { return 0 }\n    return a\n}\n",
        "fn f(a: Integer?) -> Integer {\n    if a == null { return 0 }\n    a\n}\n",
        "fn f(a: Integer?) -> Integer {\n    if a is null { return 0 }\n    return a\n}\n",
        "fn f(a: Integer?) -> Integer {\n    if a is null { return 0 }\n    a\n}\n",
        "fn f() -> Integer {\n    let a: Integer? = null\n    if a == null { return 0 }\n    return a\n}\n",
        "fn f(a: Integer?) -> Integer {\n    if a == null then return 0\n    return a\n}\n",
        "fn f(a: Integer?) -> Integer {\n    if a == null {\n        print(0)\n        return 0\n    }\n    let x: Integer = a\n    return x\n}\n",
        "fn f(a: Integer?) -> Integer {\n    if a == null { return 0 }\n    if true {\n        let x: Integer = a\n        return x\n    }\n    0\n}\n",
        "fn f(a: Integer?) -> Integer {\n    let g = () -> Integer {\n        if a == null { return 0 }\n        return a\n    }\n    return g()\n}\n",
    ];
    for src in cases {
        let found = errors(src);
        assert!(
            found.is_empty(),
            "null guard 早返回后的同一块内应把 a 视为非空 in {src:?}: {found:?}"
        );
    }
}

/// F3 反例：fall-through 窄化只适用于「条件为 null 且 then 分支确定提前返回」的 guard。
/// 非 null 的早返回、不是确定返回的分支、`and`/`or` 组合与循环都不在这条规则内。
#[test]
fn fallthrough_narrowing_stays_within_simple_null_guards() {
    let cases = [
        "fn f(a: Integer?) -> Integer {\n    if a == null { print(0) }\n    return a\n}\n",
        "fn f(a: Integer?) -> Integer {\n    if a == null { if true { return 0 } }\n    return a\n}\n",
        "fn f(a: Integer?) -> Integer {\n    if a != null { return a }\n    return a\n}\n",
        "fn f(a: Integer?) -> Integer {\n    if a is not null { return a }\n    return a\n}\n",
        "fn f(a: Integer?, flag: Boolean) -> Integer {\n    if a == null and flag { return 0 }\n    return a\n}\n",
        "fn f(a: Integer?, flag: Boolean) -> Integer {\n    if a == null or flag { return 0 }\n    return a\n}\n",
        "fn f(a: Integer?) -> Integer {\n    while a == null { return 0 }\n    return a\n}\n",
    ];
    for src in cases {
        let found = errors(src);
        assert!(
            found.iter().any(|e| e.code == CheckCode::ReturnMismatch),
            "不满足简单早返回 guard 时，return a 仍须报可空值误用 in {src:?}: {found:?}"
        );
    }
}

/// F3 反例：只窄化被 guard 的那个变量；同一块里对它重新赋值后，旧窄化失效。
/// 也不能越出 guard 所在的块去窄化外层。
#[test]
fn fallthrough_narrowing_does_not_allow_unrelated_or_reassigned_variables() {
    let cases = [
        // 被 guard 的是 a，不是 b。
        "fn f(a: Integer?, b: Integer?) -> Integer {\n    if a == null { return 0 }\n    return b\n}\n",
        // 被 guard 的是 a，与 b 无关。
        "fn f(a: Integer?) -> Integer {\n    var b: Integer? = null\n    if a == null { return 0 }\n    return b\n}\n",
        // 先窄化了 b，但随后把 b 重新赋成 null，旧窄化不能继续生效。
        "fn f() -> Integer {\n    var b: Integer? = null\n    if b == null { return 0 }\n    b = null\n    return b\n}\n",
        // 尾表达式位置同样要在重赋值后失效。
        "fn f() -> Integer {\n    var b: Integer? = null\n    if b == null { return 0 }\n    b = null\n    b\n}\n",
        // 嵌套分支里可能重赋 b，同样须让后续的窄化失效。
        "fn f(flag: Boolean) -> Integer {\n    var b: Integer? = null\n    if b == null { return 0 }\n    if flag { b = null }\n    return b\n}\n",
        // guard 只影响它所在的块；内层块的 fall-through 不能窄化外层。
        "fn f(a: Integer?) -> Integer {\n    if true {\n        if a == null { return 0 }\n        let x: Integer = a\n        print(x)\n    }\n    return a\n}\n",
    ];
    for src in cases {
        let found = errors(src);
        assert!(
            found.iter().any(|e| e.code == CheckCode::ReturnMismatch),
            "不相关变量或重赋后的变量仍须报 ReturnMismatch in {src:?}: {found:?}"
        );
    }
}

/// 评审反例 1：`by ref` 会把实参地址交给被调函数，调用后入参可能变成 null。
/// 旧窄化必须失效；只传另一个局部变量时，不应把无关的已窄化变量一起丢掉。
#[test]
fn by_ref_call_invalidates_fallthrough_narrowing() {
    let cases = [
        "fn clear(x: Integer?) { x = null }\nfn f() -> Integer {\n    var b: Integer? = 1\n    if b == null { return 0 }\n    clear(b) by ref\n    return b\n}\n",
        "fn clear(x: Integer?) { x = null }\nfn f(flag: Boolean) -> Integer {\n    var b: Integer? = 1\n    if b == null { return 0 }\n    if flag { clear(b) by ref }\n    return b\n}\n",
    ];
    for src in cases {
        let found = errors(src);
        assert!(
            found.iter().any(|e| e.code == CheckCode::ReturnMismatch),
            "by ref 调用后，被传入的局部变量不能再按旧窄化视为非空 in {src:?}: {found:?}"
        );
    }

    let unrelated = "fn clear(x: Integer?) { x = null }\nfn f(a: Integer?) -> Integer {\n    var other: Integer? = 1\n    if a == null { return 0 }\n    clear(other) by ref\n    return a\n}\n";
    let found = errors(unrelated);
    assert!(
        found.is_empty(),
        "by ref 只改写传入的变量，不应丢掉无关变量 a 的窄化：{found:?}"
    );
}

/// 评审反例 2：`comptime` 块在当前作用域执行，可以给外层局部变量赋值，
/// 也可以通过 by-ref 调用改写它。其体内的写入必须让旧窄化失效。
#[test]
fn comptime_mutation_invalidates_fallthrough_narrowing() {
    let cases = [
        "fn f() -> Integer {\n    var b: Integer? = null\n    if b == null { return 0 }\n    comptime { b = null }\n    return b\n}\n",
        "fn f() -> Integer {\n    var b: Integer? = null\n    if b == null { return 0 }\n    comptime { if true { b = null } }\n    return b\n}\n",
        "fn clear(x: Integer?) { x = null }\nfn f() -> Integer {\n    var b: Integer? = 1\n    if b == null { return 0 }\n    comptime { clear(b) by ref }\n    return b\n}\n",
    ];
    for src in cases {
        let found = errors(src);
        assert!(
            found.iter().any(|e| e.code == CheckCode::ReturnMismatch),
            "comptime 块改写局部变量后，旧窄化不能继续生效 in {src:?}: {found:?}"
        );
    }
}

/// 评审反例 3：嵌套块里的同名局部声明只属于那个子块。
/// 它不能让外层对全局 `var g` 的 guard 通过「局部绑定」的 allowlist，
/// 尤其 `touch()` 可能把全局改回 null。
#[test]
fn inner_block_shadow_decl_does_not_make_a_global_local() {
    let cases = [
        "var g: Integer? = null\nfn touch() { g = null }\nfn f() -> Integer {\n    if g == null { return 0 }\n    if false {\n        let g = 1\n        print(g)\n    }\n    touch()\n    return g\n}\n",
        "var g: Integer? = null\nfn touch() { g = null }\nfn f() -> Integer {\n    if false {\n        let g = 1\n        print(g)\n    }\n    if g == null { return 0 }\n    touch()\n    return g\n}\n",
    ];
    for src in cases {
        let found = errors(src);
        assert!(
            found.iter().any(|e| e.code == CheckCode::ReturnMismatch),
            "子块同名局部不能把全局 g 变成可窄化的局部绑定 in {src:?}: {found:?}"
        );
    }
}

/// 评审 F4：同一块里重声明会建立新绑定，旧绑定上的 fall-through 窄化不能沿用。
/// 覆盖 let / var / 形参同块重声明、尾表达式位置与元组解构重声明；
/// 另留正例：只重声明无关变量 b 时，a 的已有窄化必须保留。
#[test]
fn same_block_redeclaration_resets_fallthrough_narrowing() {
    let cases = [
        "fn f() -> Integer {\n    var a: Integer? = 1\n    if a == null { return 0 }\n    let a: Integer? = null\n    return a\n}\n",
        "fn f() -> Integer {\n    var a: Integer? = 1\n    if a == null { return 0 }\n    var a: Integer? = null\n    return a\n}\n",
        "fn f(a: Integer?) -> Integer {\n    if a == null { return 0 }\n    let a: Integer? = null\n    return a\n}\n",
        "fn f() -> Integer {\n    var a: Integer? = 1\n    if a == null { return 0 }\n    let a: Integer? = null\n    a\n}\n",
        "fn f() -> Integer {\n    var a: Integer? = 1\n    if a == null { return 0 }\n    let (a, b) = (null, 1)\n    return a\n}\n",
    ];
    for src in cases {
        let found = errors(src);
        assert!(
            found.iter().any(|e| e.code == CheckCode::ReturnMismatch),
            "同块重声明 / 解构重声明后，对同名新绑定的返回仍须报 ReturnMismatch in {src:?}: {found:?}"
        );
    }

    let unrelated = "fn f(a: Integer?) -> Integer {\n    var b: Integer = 0\n    if a == null { return 0 }\n    let b: Integer? = null\n    return a\n}\n";
    let found = errors(unrelated);
    assert!(
        found.is_empty(),
        "只重声明无关变量 b 时，不应丢掉 a 的窄化：{found:?}"
    );

    // 重声明的标注本身非空：不需要旧窄化，新绑定也确定非空，仍必须放行。
    let valid = "fn f() -> Integer {\n    var a: Integer? = 1\n    if a == null { return 0 }\n    let a: Integer = 2\n    return a\n}\n";
    let found = errors(valid);
    assert!(
        found.is_empty(),
        "同一块重声明为非空类型后，新绑定应直接满足返回标注：{found:?}"
    );
}
