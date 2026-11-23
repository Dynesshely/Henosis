//! 深嵌套输入的栈安全验收（缺陷 2）。
//!
//! 栈溢出（Windows 上是 0xC00000FD）无法被 `catch_unwind` 捕获，一旦发生就是进程级
//! 死亡；因此深度上限必须真的拦住递归，而不是"碰运气没炸"。
//!
//! 这里把每个用例放在 **1 MiB 栈**的线程里跑：比 Windows 默认主线程栈（1 MiB）一样小，
//! 比 test harness 线程（通常 8 MiB）更苛刻。能过说明闸门生效。

use henosis::parser::{MAX_DEPTH, NodeKind, ParseResult, parse};

/// 三种括号：`((((1))))` / `[[[[1]]]]` / `{{{{1}}}}`。
fn bracketed(open: &str, close: &str, depth: usize) -> String {
    let mut src = String::from("let a = ");
    src.push_str(&open.repeat(depth));
    src.push('1');
    src.push_str(&close.repeat(depth));
    src.push('\n');
    src
}

/// 嵌套 if 块，每层一行，模拟真实缩进代码。
fn nested_if(depth: usize) -> String {
    let mut src = String::new();
    for _ in 0..depth {
        src.push_str("if cond {\n");
    }
    src.push_str("print(1)\n");
    for _ in 0..depth {
        src.push_str("}\n");
    }
    src
}

/// 在 1 MiB 栈的线程里解析：栈溢出会让整个测试进程挂掉，panic 会让 join 返回 Err。
fn parse_with_small_stack(src: String) -> ParseResult {
    let handle = std::thread::Builder::new()
        .name("deep-nesting-parse".into())
        .stack_size(1024 * 1024)
        .spawn(move || parse(&src))
        .expect("创建解析线程失败");
    handle.join().expect("解析线程 panic（深度闸门没兜住）")
}

fn assert_deep_input_is_safe(label: &str, src: String) {
    let parsed = parse_with_small_stack(src);
    assert_eq!(parsed.root.kind, NodeKind::Module, "{label}: 根节点不是 Module");
    assert!(!parsed.diags.is_empty(), "{label}: 超限必须产出诊断，实际为空");
    assert!(
        parsed
            .diags
            .iter()
            .any(|d| d.message.contains("嵌套过深")),
        "{label}: 诊断里没有深度上限说明：{:?}",
        parsed.diags
    );
}

#[test]
fn deep_parens_do_not_overflow_the_stack() {
    for depth in [500usize, 5_000, 20_000] {
        assert_deep_input_is_safe(&format!("( x {depth}"), bracketed("(", ")", depth));
    }
}

#[test]
fn deep_brackets_do_not_overflow_the_stack() {
    for depth in [500usize, 5_000, 20_000] {
        assert_deep_input_is_safe(&format!("[ x {depth}"), bracketed("[", "]", depth));
    }
}

#[test]
fn deep_braces_do_not_overflow_the_stack() {
    for depth in [500usize, 5_000, 20_000] {
        assert_deep_input_is_safe(&format!("{{ x {depth}"), bracketed("{", "}", depth));
    }
}

#[test]
fn deep_nested_if_blocks_do_not_overflow_the_stack() {
    for depth in [500usize, 5_000, 20_000] {
        assert_deep_input_is_safe(&format!("if x {depth}"), nested_if(depth));
    }
}

#[test]
fn normal_nesting_is_not_affected_by_the_limit() {
    // 略低于上限的嵌套仍要按正常表达式解析，不产生深度诊断。
    let depth = MAX_DEPTH / 2;
    let parsed = parse_with_small_stack(bracketed("(", ")", depth));
    assert_eq!(parsed.root.kind, NodeKind::Module);
    assert!(
        !parsed.diags.iter().any(|d| d.message.contains("嵌套过深")),
        "{} 层嵌套不应触发深度上限：{:?}",
        depth,
        parsed.diags
    );
    // 浅层代码必须完全不受影响。
    let shallow = parse("let a = ((((1))))\nfn f() -> Integer => 1\n");
    assert!(shallow.diags.is_empty(), "{:?}", shallow.diags);
}
