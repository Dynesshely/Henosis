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
/// 0.2 增量：可空算术操作数。0004「可空值（不提供 unwrap）」明确规定
/// 「未判空直接参与运算 → 编译错误」；以前 `a + 1`（a: Integer?）推成 Unknown 被放行，
/// `m.get(k) + 1` 也一样。二元算术、一元 `-`、复合赋值都按同一规则：
/// 操作数是 Nullable 或 null 字面量时必须报错。
#[test]
fn nullable_arithmetic_operands_are_rejected() {
    let cases = [
        "let a: Integer? = null\nlet b: Integer = a + 1\nprint(b)\n",
        "let a: Integer? = null\nprint(a - 1)\n",
        "let a: Integer? = null\nprint(a * 2)\n",
        "let a: Integer? = null\nprint(a / 2)\n",
        "let a: Integer? = null\nprint(a % 2)\n",
        "let a: Integer? = null\nprint(a mod 2)\n",
        "let a: Integer? = null\nprint(a ** 2)\n",
        "let a: Integer? = null\nprint(1 + a)\n",
        "let a: Integer? = 1\nprint(a + a)\n",
        "let m: Map<Text, Integer> = { \"a\": 1 }\nprint(m.get(\"a\") + 1)\n",
        "let a: Integer? = null\nprint(-a)\n",
        "let a: Integer? = null\nprint(a + 2.5)\n",
        "var a: Integer? = null\na += 1\nprint(a)\n",
        "var a: Integer? = null\na *= 2\nprint(a)\n",
        "var a: Integer? = null\na %= 2\nprint(a)\n",
        "var n: Integer? = null\nn += \"x\"\nprint(n)\n",
        "let a = null\nprint(a + 1)\n",
        "let a: Text? = null\nlet b: Text? = null\nprint(a + b)\n",
    ];
    for src in cases {
        let found = errors(src);
        assert!(
            found.iter().any(|e| e.code == CheckCode::NullableOperand),
            "可空操作数直接参与算术必须报 NullableOperand in {src:?}: {found:?}"
        );
    }
}

/// 正例：判空后的窄化（then / else / guard 早返回）、用 `??` 兜底、
/// 确定非 null 的值、以及推不出来的 Unknown 都必须继续放行。
/// 另外钉住三条流敏感正例：guard 之后写回同一个局部变量时，右值仍按写入前的非空窄化检查
///（语句走完旧窄化照样失效，不改变 F3 的安全边界）。
#[test]
fn nullable_arithmetic_accepts_narrowed_coalesced_and_unknown() {
    let cases = [
        "let a: Integer? = 1\nif a != null {\n    print(a + 1)\n}\n",
        "let a: Integer? = 1\nif a == null { print(0) } else { print(a * 2) }\n",
        "fn f(a: Integer?) -> Integer {\n    if a == null { return 0 }\n    return a + 1\n}\n",
        "let a: Integer? = null\nprint((a ?? 0) + 1)\n",
        "let m: Map<Text, Integer> = { \"a\": 1 }\nprint((m.get(\"a\") ?? 0) + 1)\n",
        "let n: Number = 1\nprint(n * 2.5)\n",
        "let a: Integer? = null\nlet b: Integer = a ?? 0\nprint(b + 1)\n",
        "let m: Map<Text, Integer> = { \"a\": 1 }\nprint(\"a=\" + m.get(\"a\"))\n",
        "let a: Text? = null\nprint(a + \"x\")\n",
        "var s: Text = \"a\"\nvar n: Integer? = null\ns += n\nprint(s)\n",
        "let f = () => 1\nprint(f() + 1)\n",
        "fn f() -> Integer {\n    var a: Integer? = 1\n    if a == null { return 0 }\n    a = a + 1\n    print(a)\n    0\n}\n",
        "fn f() -> Integer {\n    var a: Integer? = 1\n    if a == null { return 0 }\n    a += 1\n    print(a)\n    0\n}\n",
        "fn f() -> Integer {\n    var a: Integer? = 10\n    if a == null { return 0 }\n    a %= 3\n    print(a)\n    0\n}\n",
    ];
    for src in cases {
        let found = errors(src);
        assert!(
            found.is_empty(),
            "判空后 / Unknown 的算术不能被新规则误报 in {src:?}: {found:?}"
        );
    }
}
/// 复核 R1：只有 RHS 内没有任何写回时，名字赋值才可以把失效推迟到语句之后。
/// RHS 里的赋值 / by-ref / comptime 会在检查过程中改回 null，必须退回 F3 的整句先失效。
/// r11 是同一时序问题在既有实参检查上的表现：`take(b)` 的 b 已被 RHS 改回可空。
#[test]
fn assignment_rhs_side_effects_keep_pre_statement_invalidation() {
    let cases = [
        "fn f() -> Integer {\n    var a: Integer? = 1\n    if a == null { return 0 }\n    a = ((a = null) then (a + 1))\n    return 0\n}\n",
        "fn f() -> Integer {\n    var a: Integer? = 1\n    var b: Integer? = 1\n    if b == null { return 0 }\n    a = ((b = null) then (b + 1))\n    return 0\n}\n",
        "fn f() -> Integer {\n    var a: Integer? = 1\n    if a == null { return 0 }\n    a += ((a = null) then 1)\n    return 0\n}\n",
        "fn f() -> Integer {\n    var a: Integer? = 1\n    var b: Integer? = 1\n    if b == null { return 0 }\n    a = ((comptime { b = null }) then (b + 1))\n    return 0\n}\n",
        "fn clear(x: Integer?) { x = null }\nfn f() -> Integer {\n    var a: Integer? = 1\n    var b: Integer? = 1\n    if b == null { return 0 }\n    a = ((clear(b) by ref) then (b + 1))\n    return 0\n}\n",
    ];
    for src in cases {
        let found = errors(src);
        assert!(
            found.iter().any(|e| e.code == CheckCode::NullableOperand),
            "RHS 内写回后仍须按写入前的保守口径检查，报 NullableOperand in {src:?}: {found:?}"
        );
    }

    let call_arg = "fn take(x: Integer) -> Integer => x\nfn f() -> Integer {\n    var a: Integer? = 1\n    var b: Integer? = 1\n    if b == null { return 0 }\n    a = ((b = null) then take(b))\n    return 0\n}\n";
    let found = errors(call_arg);
    assert!(
        found.iter().any(|e| e.code == CheckCode::ArgTypeMismatch),
        "RHS 把 b 改回可空后，take(b) 必须继续报实参类型不符 in {call_arg:?}: {found:?}"
    );
}
/// 复核 R5：RHS 里写的是**别的**变量时，不能把外层目标变量也一并恢复成可空。
/// 外层 LHS 的写入发生在右值求值之后，因此 RHS 期间读外层变量仍是 guard 后的非空值；
/// `take(a)` 的既有实参检查同理不能被误伤。
#[test]
fn rhs_writes_other_variables_keep_outer_target_narrowing() {
    let cases = [
        "fn f() -> Integer {\n    var a: Integer? = 1\n    var b: Integer? = 1\n    if a == null { return 0 }\n    a = ((b = null) then (a + 1))\n    return 0\n}\n",
        "fn take(x: Integer) -> Integer => x\nfn f() -> Integer {\n    var a: Integer? = 1\n    var b: Integer? = 1\n    if a == null { return 0 }\n    a = ((b = null) then take(a))\n    return 0\n}\n",
        "fn f() -> Integer {\n    var a: Integer? = 1\n    var b: Integer? = 1\n    if a == null { return 0 }\n    a = ((b = null) then 1)\n    return 0\n}\n",
        "fn f() -> Integer {\n    var a: Integer? = 1\n    var b: Integer? = 1\n    if a == null { return 0 }\n    a = ((b = 1) then (a + 1))\n    return 0\n}\n",
    ];
    for src in cases {
        let found = errors(src);
        assert!(
            found.is_empty(),
            "RHS 只写无关变量时，外层目标的非空窄化必须保留 in {src:?}: {found:?}"
        );
    }
}

/// 0.2 增量：`??` **只在兜底值本身非空时**才剥掉可空。
///
/// 左值可空的 `a ?? b` 在 `a` 为 null 时交出的是**兜底值本身**；`a ?? null`
/// 交出的就是 null。以前这里无条件取左值载荷，等于替代码保证了一个它没有保证
/// 的性质——`let c: Integer = a ?? b` 能编过，运行期 `c` 是 null（`check` 放过、
/// `run` 打出 null，或随后在 `+` 上炸掉）。现在兜底值可空 / 为 null 时结果保持
/// 可空，let 标注、返回标注、实参、算术四个消费点都按既有规则报出来。
#[test]
fn coalesce_with_nullable_or_null_fallback_stays_nullable() {
    let cases = [
        // 兜底值也是 `Integer?`：a 为 null 时 c 就是 b，可能为 null
        (
            "let a: Integer? = 1\nlet b: Integer? = 2\nlet c: Integer = a ?? b\nprint(c)\n",
            CheckCode::AnnotationMismatch,
        ),
        // 兜底值直接写 null
        (
            "let a: Integer? = 1\nlet c: Integer = a ?? null\nprint(c)\n",
            CheckCode::AnnotationMismatch,
        ),
        // 文本载荷同样要保持可空
        (
            "let a: Text? = \"x\"\nlet b: Text? = \"y\"\nlet c: Text = a ?? b\nprint(c)\n",
            CheckCode::AnnotationMismatch,
        ),
        // 容器载荷：List<T>? 与 Map<K, V>? 同一条规则
        (
            "let a: List<Integer>? = null\nlet b: List<Integer>? = []\nlet c: List<Integer> = a ?? b\nprint(c)\n",
            CheckCode::AnnotationMismatch,
        ),
        (
            "let m: Map<Text, Integer>? = null\nlet n: Map<Text, Integer>? = {}\nlet o: Map<Text, Integer> = m ?? n\nprint(o)\n",
            CheckCode::AnnotationMismatch,
        ),
        // 记录字段也可空：`r.n ?? b` 同样不能替调用方保证非空
        (
            "record R { n: Integer? }\nlet r = R(n: null)\nlet b: Integer? = 2\nlet c: Integer = r.n ?? b\nprint(c)\n",
            CheckCode::AnnotationMismatch,
        ),
        // 链式：前一段剥掉了可空，末段兜底又是 null，整体仍可空
        (
            "let a: Integer? = 1\nlet b: Integer? = 2\nlet c: Integer = a ?? b ?? null\nprint(c)\n",
            CheckCode::AnnotationMismatch,
        ),
        // 返回位置：尾表达式
        (
            "fn pick(a: Integer?, b: Integer?) -> Integer {\n    a ?? b\n}\nprint(pick(1, 2))\n",
            CheckCode::ReturnMismatch,
        ),
        // 返回位置：显式 return
        (
            "fn wrap(a: Integer?) -> Integer {\n    return a ?? null\n}\nprint(wrap(1))\n",
            CheckCode::ReturnMismatch,
        ),
        // 实参位置
        (
            "fn take(x: Integer) -> Integer => x\nfn f(a: Integer?, b: Integer?) -> Integer {\n    take(a ?? b)\n}\nprint(f(1, 2))\n",
            CheckCode::ArgTypeMismatch,
        ),
        // 算术位置：结果仍可空，既有可空操作数规则继续生效
        (
            "let a: Integer? = 1\nlet b: Integer? = 2\nprint((a ?? b) + 1)\n",
            CheckCode::NullableOperand,
        ),
        (
            "let a: Integer? = 1\nvar total: Integer = 0\ntotal += a ?? null\nprint(total)\n",
            CheckCode::NullableOperand,
        ),
    ];
    for (src, code) in cases {
        let found = errors(src);
        assert!(
            found.iter().any(|e| e.code == code),
            "?? 的兜底值可空时结果仍须可空，这里应报 {code:?} in {src:?}: {found:?}"
        );
    }
}

/// 正例：兜底值确定非空时 `??` 仍然剥掉可空——这是 0024 第二阶段承诺的用法。
/// 判空窄化后的兜底、嵌套 `??`、以非空值结尾的链、非空调用结果、`null` 字面量
/// 作左值都放行；`print` / 插值位置的 `a ?? b` 不落在任何标注位置，也不能误报。
/// 左值确定非空时 `??` 短路取左（右值不求值），因此结果按左值判、右值是否可空无关。
#[test]
fn coalesce_with_nonnullable_fallback_stays_nonnull() {
    let cases = [
        "let a: Integer? = null\nlet b: Integer = 1\nlet c: Integer = a ?? b\nprint(c)\n",
        "let a: Integer? = null\nlet c: Integer = a ?? 0\nprint(c)\n",
        "let a: Integer? = null\nlet b: Integer? = 1\nif b != null {\n    let c: Integer = a ?? b\n    print(c)\n}\n",
        "let a: Integer? = null\nlet b: Integer? = 1\nlet c: Integer? = a ?? b\nprint(c)\n",
        "let a: Integer? = null\nlet b: Integer? = 1\nlet c: Integer = a ?? (b ?? 0)\nprint(c)\n",
        "let a: Integer? = null\nlet b: Integer? = 1\nlet c: Integer = a ?? b ?? 0\nprint(c)\n",
        "let m: Map<Text, Integer> = { \"a\": 1 }\nlet v: Integer = m.get(\"a\") ?? 0\nprint(v)\n",
        "let e: List<Text>? = null\nprint(e ?? [])\nlet xs: List<Text> = e ?? [\"z\"]\nprint(xs)\n",
        "let x = null\nlet y: Integer = x ?? 7\nprint(y)\n",
        "fn f(a: Integer?) -> Integer? => a ?? null\nprint(f(1) ?? 0)\n",
        "fn f(a: Integer?, b: Integer?) -> Integer {\n    if b != null {\n        return a ?? b\n    }\n    0\n}\nprint(f(1, 2))\n",
        "let a: Integer? = null\nlet b: Integer? = 1\nprint(a ?? b)\n",
        "let a: Integer? = null\nlet b: Integer? = 1\nprint(\"v={a ?? b}\")\n",
        // 左值确定非空：右值从不求值，`5 ?? a`（a 可空）的结果就是 5
        "let a: Integer? = 1\nlet c: Integer = 5 ?? a\nprint(c)\n",
        "let a: Text? = \"x\"\nlet c: Text = \"v\" ?? a\nprint(c)\n",
        // 左值是 `null` 字面量：结果就是兜底值，兜底非空即非空
        "let s: Text = null ?? \"x\"\nprint(s)\n",
    ];
    for src in cases {
        let found = errors(src);
        assert!(
            found.is_empty(),
            "兜底值非空 / 已判空窄化 / 不落在标注位置时不得报错 in {src:?}: {found:?}"
        );
    }
}

/// `??` 的结果类型跟着**它实际交出的那个值**走：
/// - 左值是 `null` 字面量 → 结果就是兜底值（兜底可空时结果仍可空）；
/// - 左值确定非空 → 运行期短路取左、右值根本不求值，结果按左值判；
///   以前这里一律返回右值类型，`5 ?? a`（a 可空）会被推导成可空、在标注上误报。
#[test]
fn coalesce_type_follows_the_value_it_actually_yields() {
    let cases = [
        (
            "let a: Integer? = 1\nlet c: Integer = null ?? a\nprint(c)\n",
            CheckCode::AnnotationMismatch,
        ),
        (
            "let n: Integer = \"a\" ?? 1\nprint(n)\n",
            CheckCode::AnnotationMismatch,
        ),
        (
            "let a: Text? = \"x\"\nlet n: Integer = \"v\" ?? a\nprint(n)\n",
            CheckCode::AnnotationMismatch,
        ),
    ];
    for (src, code) in cases {
        let found = errors(src);
        assert!(
            found.iter().any(|e| e.code == code),
            "?? 的结果按它实际交出的值判，这里应报 {code:?} in {src:?}: {found:?}"
        );
    }
}

/// 复核 R1：可空**只影响空值**，里面那层仍按普通子类型放宽。
///
/// `Integer?` 当 `Number?` 用、`C?` 当 `I?` 用都是合法的（与 `Integer` 当 `Number` 用同一条规则）；
/// `a ?? b`（两侧都 `Integer?`）落在 `Number?` 的 let / 实参 / 返回位置时不该被误报。
/// 以前 `(Nullable(_), _) => false` 排在「expected 可空」那条之前，整类放宽都被挡掉，
/// 于是 `let n: Number? = a ?? b` 报「初值是 Integer?」。
#[test]
fn nullable_widening_matches_the_payload_widening() {
    let positives = [
        // 本项的三个消费点：let 标注、实参、返回
        "let a: Integer? = 1\nlet b: Integer? = 2\nlet n: Number? = a ?? b\nprint(n)\n",
        "fn take(x: Number?) -> Number? => x\nfn f(a: Integer?, b: Integer?) -> Number? {\n    take(a ?? b)\n}\nprint(f(1, 2))\n",
        "fn f(a: Integer?, b: Integer?) -> Number? {\n    a ?? b\n}\nprint(f(1, 2))\n",
        // 同一类放宽不只发生在 `??` 上：可空值本身也要能放宽
        "let a: Integer? = 1\nlet n: Number? = a\nprint(n)\n",
        "let a: List<Integer>? = null\nlet xs: List<Number>? = a\nprint(xs)\n",
        // 具名类型沿 implements 放宽（可空不改变这条规则）
        "interface I { }\nclass C implements I { }\nlet c: C? = C()\nlet i: I? = c\nprint(i)\n",
    ];
    for src in positives {
        let found = errors(src);
        assert!(
            found.is_empty(),
            "可空载荷的放宽（Integer? → Number?、C? → I?）不得被误报 in {src:?}: {found:?}"
        );
    }

    let negatives = [
        // expected 非可空：可空值仍然不能当非空用（这条判据不能被上一条吃掉）
        (
            "let a: Integer? = 1\nlet b: Integer? = 2\nlet n: Number = a ?? b\nprint(n)\n",
            CheckCode::AnnotationMismatch,
        ),
        // 放宽是单向的：Number? 不能当 Integer? 用
        (
            "let d: Number? = 1.5\nlet n: Integer? = d\nprint(n)\n",
            CheckCode::AnnotationMismatch,
        ),
        // 载荷类型不同：Integer? 不能当 Text? 用
        (
            "let a: Integer? = 1\nlet b: Integer? = 2\nlet n: Text? = a ?? b\nprint(n)\n",
            CheckCode::AnnotationMismatch,
        ),
    ];
    for (src, code) in negatives {
        let found = errors(src);
        assert!(
            found.iter().any(|e| e.code == code),
            "可空放宽之后，非空位置 / 反向 / 不同载荷仍须报 {code:?} in {src:?}: {found:?}"
        );
    }
}

/// ADR 0042 推荐 B（保守的 fresh-value 子集）：只有**刚写出来的值**才按类型报
/// OperandType。名字 / 下标 / 字段 / 用户调用 / 形参一律 Unknown，不拿声明类型去判。
///
/// 覆盖 #26 的三个目标样例（`true + 1` / `[1] * 2` / `Ok(1) + 1`），以及白名单里的
/// 每一种来源：字面量、容器 / 元组 / 闭包、构造器、比较 / 逻辑结果、静态 stdlib 调用、
/// 函数名。Text 只在 `+` 拼接上合法。
#[test]
fn fresh_non_arithmetic_operands_are_rejected() {
    let cases = [
        // #26 的三个目标样例
        "print(true + 1)\n",
        "print([1] * 2)\n",
        "print(Ok(1) + 1)\n",
        // 字面量 / 容器 / 元组 / 闭包
        "print(false - 1)\n",
        "print(-true)\n",
        "print(true mod 2)\n",
        "print(1 - [2])\n",
        "print({ \"a\": 1 } - 1)\n",
        "print((1, 2) * 2)\n",
        "print((x => x) + 1)\n",
        // 比较 / 逻辑的结果一定是 Boolean
        "print((1 < 2) + 1)\n",
        "print((true and false) + 1)\n",
        "print((not false) * 2)\n",
        // 用户构造器（具名类型）
        "record R { id: Integer }\nprint(R(id: 1) + 1)\n",
        // 内建构造器的确定形状
        "print(MapEntry(key: \"a\", value: 1) + 1)\n",
        "print(Err(\"bad\") - 1)\n",
        // Text 只在 `+` 拼接上合法，其它算术仍只认数值
        "print(\"a\" - 1)\n",
        "print(\"a\" * 2)\n",
        "print(-\"abc\")\n",
        "print(1 - \"a\")\n",
        // 静态 stdlib 调用：返回值由签名确定（Duration 没有 +）
        "print(Duration.seconds(1) + 1)\n",
        // 函数名：唯一声明、未被绑定遮蔽
        "fn inc(x: Integer) -> Integer => x + 1\nprint(inc + 1)\n",
    ];
    for src in cases {
        let found = errors(src);
        assert!(
            found.iter().any(|e| e.code == CheckCode::OperandType),
            "fresh 的确定非算术操作数必须报 OperandType in {src:?}: {found:?}"
        );
    }

    // 文案要同时说清是哪个运算符、操作数是什么类型
    let found = errors("print(true + 1)\n");
    let message = &found
        .iter()
        .find(|e| e.code == CheckCode::OperandType)
        .expect("必须报 OperandType")
        .message;
    assert!(message.contains("不能作用于"), "{message}");
    assert!(message.contains("Boolean"), "{message}");
    assert!(message.contains("运算符 +"), "{message}");
}

/// ADR 0042 B 的边界：名字（含 `let` / `var`、形参、别名）、下标、成员、用户函数 /
/// 闭包 / 实例方法调用、`??` 结果都不是 fresh 值——即使声明类型是 Boolean / List /
/// Result / Function，也不得报 OperandType（其中 r6 / r13 是 B0 已披露的漏报）。
/// 这些样本（或同形的旧复核样本）在改前 `check` 0；`r1`–`r5` / `r11` / `s1`–`s6`
/// 在解释器里也能 run 0。
#[test]
fn non_fresh_operand_sources_are_not_judged() {
    let cases = [
        // 数值与 Text 拼接（两侧都是 fresh）
        "print(1 + 2)\n",
        "print(1.5 * 2)\n",
        "print(\"n=\" + 1)\n",
        "print(1 + \"n=\")\n",
        "print(\"x\" + [1])\n",
        "print([1] + \"x\")\n",
        "print(\"a\" + true)\n",
        "print(true + \"a\")\n",
        "var n: Integer = 1\nn += 2\nprint(n)\n",
        // 名字一律 Unknown：r6 / r13 在 B0 下是已披露漏报，必须钉住「不报」
        "let b: Boolean = true\nprint(b + 1)\n",
        "var b: Boolean = true\nprint(b + 1)\n",
        "let xs: List<Integer> = [1]\nprint(xs * 2)\n",
        "let xs: List<Integer> = [1]\nprint(xs + 1)\n",
        "let r: Result<Integer, Text> = Ok(1)\nprint(r + 1)\n",
        "let m: Map<Text, Integer> = { \"a\": 1 }\nprint(m - 1)\n",
        "let t = (1, 2)\nprint(t * 2)\n",
        "let d = Duration.seconds(1)\nprint(d + d)\n",
        "fn inc(x: Integer) -> Integer => x + 1\nlet f = inc\nprint(f + 1)\n",
        "fn inc(x: Integer) -> Integer => x + 1\nlet f: Function = inc\nprint(f + 1)\n",
        // 复核 R1：赋值 / 元素写入后解释器仍能算出值（r1–r5 / r11 的同形样本）
        "var b: Boolean = true\nb = 1\nprint(b + 1)\n",
        "var xs = [1]\nxs = 5\nprint(xs + 1)\n",
        "var t: Text = \"a\"\nt = 5\nprint(t - 1)\n",
        "var xs: List<Integer> = [1]\nxs[0] = \"a\"\nprint(xs[0] + true)\n",
        // 下标 / 字段 / 成员读取不是 fresh 值
        "let xs: List<Integer> = [1]\nprint(xs[0] + 1)\n",
        "record R { flag: Boolean }\nlet r = R(flag: true)\nprint(r.flag + 1)\n",
        "let m: Map<Text, Integer> = { \"a\": 1 }\nprint(m.length + 1)\n",
        // 用户调用 / 实例方法 / 闭包调用不是 fresh 值
        "fn toBool(x) -> Boolean {\n    return x\n}\nprint(toBool(1) + 1)\n",
        "let f = () => 1\nprint(f() + 1)\n",
        "let m: Map<Text, Integer> = { \"a\": 1 }\nprint((m.get(\"a\") ?? 0) + 1)\n",
        // `+` 只在**两侧**都是 fresh 值时判：一侧是可能过期的名字时，另一侧的
        // Boolean 字面量也不归新规则管（ADR 0042 B3 的 pair gate）。
        "let b: Boolean = true\nprint(true + b)\n",
        "let b: Boolean = true\nprint(b + true)\n",
    ];
    for src in cases {
        let found = errors(src);
        assert!(
            found.is_empty(),
            "fresh 边界之外（名字 / 下标 / 成员 / 用户调用 / Unknown）不得被新规则误报 in {src:?}: {found:?}"
        );
    }

    // 复核 R1（r12）：`xs.get(0)` 的既有 NullableOperand 保留，但不得再叠 OperandType。
    let found = errors("var xs: List<Integer> = [1]\nxs[0] = \"a\"\nprint(xs.get(0) + true)\n");
    assert!(
        !found.iter().any(|e| e.code == CheckCode::OperandType),
        "实例方法读到的元素类型同样不是 fresh 值：{found:?}"
    );

    // `by ref` 实参写入过的名字不是 fresh 值（s7 的 run 失败，这里只钉住不误报新码）。
    let found = errors(
        "fn setNum(x: Boolean) { x = 1 }\nvar b: Boolean = true\nsetNum(b) by ref\nprint(b + 1)\n",
    );
    assert!(
        !found.iter().any(|e| e.code == CheckCode::OperandType),
        "`by ref` 写入过的实参不得被新规则拒绝：{found:?}"
    );
}

/// 三轮复核里被判为「合法程序被误报」的全部样本（s1–s6、t1、t3、t6–t10）：
/// B 不做名字级 facts / 作用域解析，这些程序的算术操作数都是名字或用户调用结果，
/// 一律 Unknown；`check` 必须保持 0（它们在解释器里也是 run 0，输出 2）。
#[test]
fn review_probe_names_and_user_calls_stay_unknown() {
    let cases = [
        // s1：record 字段由未标注形参构造
        "record R { flag: Boolean }\nfn make(x) -> R {\n    return R(flag: x)\n}\nlet r = make(1)\nprint(r.flag + 1)\n",
        // s2：Boolean 形参 → `let` 别名
        "fn takes(b: Boolean) -> Integer {\n    let c = b\n    return c + 1\n}\nfn relay(x) -> Integer => takes(x)\nprint(relay(1))\n",
        // s3：返回标注 Boolean，实际返回未标注形参
        "fn toBool(x) -> Boolean {\n    return x\n}\nprint(toBool(1) + 1)\n",
        // s4：`make(1).flag` —— 字段读取接在用户函数调用上
        "record R { flag: Boolean }\nfn make(x: Integer) -> R { return R(flag: x) }\nprint(make(1).flag + 1)\n",
        // s5：Function 经 record 字段传递
        "record R { cb: Function }\nfn make(x) -> R {\n    return R(cb: x)\n}\nlet r = make(1)\nprint(r.cb + 1)\n",
        // s6：Function 经形参 → `let` 别名传递
        "fn relay(g: Function) -> Integer {\n    let h = g\n    return h + 1\n}\nfn outer(x) -> Integer => relay(x)\nprint(outer(1))\n",
        // t1 / t3：未标注别名链（B0 下没有 names 事实）
        "let b = true\nlet c = b\nprint(c + 1)\n",
        "let xs = [1]\nlet ys = xs\nprint(ys * 2)\n",
        // t6 / t9：同名遮蔽 / 重声明（B 不按名字取类型）
        "let b: Boolean = true\nfn f() -> Integer {\n    let b = 1\n    return b + 1\n}\nprint(f())\n",
        "let b: Boolean = true\nfn f() -> Integer {\n    let b = 5\n    return b - 1\n}\nprint(f())\n",
        // t7：局部 `let add = if ...` 遮蔽顶层函数名（`add` 仍是 Decl 绑定的名字）
        "fn add(a: Integer, b: Integer) -> Integer => a + b\nfn probe() -> Integer {\n    let add = if true then 1 else 2\n    return add + 1\n}\nprint(probe())\n",
        // t8：同作用域重声明
        "let b: Boolean = true\nlet b = 1\nprint(b + 1)\n",
        // t10：20 跳 Boolean 形参链（B0 没有 facts 上限问题）
        "fn chain(b: Boolean) -> Integer {\n    let c01: Boolean = b\n    let c02: Boolean = c01\n    let c03: Boolean = c02\n    let c04: Boolean = c03\n    let c05: Boolean = c04\n    let c06: Boolean = c05\n    let c07: Boolean = c06\n    let c08: Boolean = c07\n    let c09: Boolean = c08\n    let c10: Boolean = c09\n    let c11: Boolean = c10\n    let c12: Boolean = c11\n    let c13: Boolean = c12\n    let c14: Boolean = c13\n    let c15: Boolean = c14\n    let c16: Boolean = c15\n    let c17: Boolean = c16\n    let c18: Boolean = c17\n    let c19: Boolean = c18\n    let c20: Boolean = c19\n    return c20 + 1\n}\nfn relay(x) -> Integer => chain(x)\nprint(relay(1))\n",
    ];
    for src in cases {
        let found = errors(src);
        assert!(
            found.is_empty(),
            "三轮复核的合法程序必须 check=0（不出现 OperandType） in {src:?}: {found:?}"
        );
    }
}
