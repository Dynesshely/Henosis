//! `Json.parse` 深嵌套输入的栈安全验收。
//!
//! 与 `tests/stack_safety.rs` 同一个思路：栈溢出（Windows 上 0xC00000FD）无法被
//! `catch_unwind` 捕获，一旦发生就是进程级死亡；因此深度闸门必须真的拦住递归。
//!
//! 用例跑在 **1 MiB 栈**的线程里（Windows 默认主线程栈大小），10 万层嵌套必须
//! 返回 `None` 而不是崩溃，恰好 `MAX_DEPTH` 层则必须正常解析。

use henosis::json::{self, MAX_DEPTH};

fn parse_with_small_stack(text: String) -> Option<json::Json> {
    std::thread::Builder::new()
        .name("deep-json-parse".into())
        .stack_size(1024 * 1024)
        .spawn(move || json::parse(&text))
        .expect("创建解析线程失败")
        .join()
        .expect("解析线程 panic（深度闸门没兜住）")
}

#[test]
fn hundred_thousand_nested_arrays_do_not_overflow() {
    let depth = 100_000;
    let text = format!("{}0{}", "[".repeat(depth), "]".repeat(depth));
    assert!(parse_with_small_stack(text).is_none(), "超深数组必须返回 None");
}

#[test]
fn hundred_thousand_nested_objects_do_not_overflow() {
    let depth = 100_000;
    let text = format!(
        "{}0{}",
        "{\"a\":".repeat(depth),
        "}".repeat(depth)
    );
    assert!(parse_with_small_stack(text).is_none(), "超深对象必须返回 None");
}

#[test]
fn hundred_thousand_unclosed_brackets_do_not_overflow() {
    let text = "[".repeat(100_000);
    assert!(parse_with_small_stack(text).is_none(), "超深未闭合数组必须返回 None");
}

#[test]
fn input_at_the_limit_still_parses() {
    let text = format!("{}0{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
    assert!(
        parse_with_small_stack(text).is_some(),
        "{MAX_DEPTH} 层嵌套应当正常解析"
    );
}
