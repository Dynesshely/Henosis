//! 内存生命周期基线测试（见 docs/decisions/0040-memory-lifetime.md）。
//!
//! 这里只守住解释器 `Value` 的引用计数句柄释放；原生运行时与跨语言边界的
//! 泄漏验收仍是 ADR 0040 的 P1/P2 工作。通过本测试不等于整个运行时 leak-free。

use henosis::value::Value;
use std::sync::{Arc, Mutex};

fn list_refs(value: &Value) -> usize {
    match value {
        Value::List(shared) => Arc::strong_count(shared),
        _ => panic!("expected a List value"),
    }
}

fn cell_refs(value: &Value) -> usize {
    match value {
        Value::Cell(shared) => Arc::strong_count(shared),
        _ => panic!("expected a Cell value"),
    }
}

#[test]
fn list_alias_release_returns_to_one() {
    let original = Value::list(vec![Value::Int(1)]);
    let alias = original.clone();
    assert_eq!(list_refs(&original), 2);
    drop(alias);
    assert_eq!(list_refs(&original), 1);
}

#[test]
fn nested_container_drop_releases_child_handle() {
    let inner = Value::list(vec![Value::Int(42)]);
    let outer = Value::list(vec![inner.clone()]);
    assert_eq!(
        list_refs(&inner),
        2,
        "outer must own one reference to inner"
    );
    drop(outer);
    assert_eq!(list_refs(&inner), 1, "dropping outer must release inner");
}

#[test]
fn cell_alias_release_returns_to_one() {
    let original = Value::Cell(Arc::new(Mutex::new(Value::Int(7))));
    let alias = original.clone();
    assert_eq!(cell_refs(&original), 2);
    drop(alias);
    assert_eq!(cell_refs(&original), 1);
}

#[test]
fn deep_clone_does_not_add_an_alias_to_the_source_list() {
    let original = Value::list(vec![Value::Int(1), Value::Int(2)]);
    let copy = original.deep_clone();
    assert_eq!(list_refs(&original), 1);
    assert_eq!(
        list_refs(&copy),
        1,
        "deep_clone creates its own list handle"
    );
}
