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
