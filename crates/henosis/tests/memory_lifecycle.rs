//! 内存生命周期基线测试（见 docs/decisions/0040-memory-lifetime.md）。
//!
//! 这里只守住解释器 `Value` 的引用计数句柄释放，以及 ADR 0040 明确记录的
//! 环例外；原生运行时与跨语言边界的泄漏验收仍是 ADR 0040 的 P1/P2 工作。
//! 通过本测试不等于整个运行时 leak-free。

use henosis::value::lock_cell;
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

/// Cell 只引用计数自己的句柄；最后一个 Cell 别名释放时，放在其中的 List
/// 必须随之释放。这里用 Weak 观察「最后一个强引用消失」，不依赖 RSS。
#[test]
fn cell_owns_contained_list_until_last_alias_drops() {
    let inner = Value::list(vec![Value::Int(1)]);
    let weak = match &inner {
        Value::List(shared) => Arc::downgrade(shared),
        _ => panic!("expected a List value"),
    };
    let cell = Value::Cell(Arc::new(Mutex::new(inner)));
    assert_eq!(
        weak.strong_count(),
        1,
        "the Cell now owns the only list handle"
    );
    let alias = cell.clone();
    assert_eq!(cell_refs(&cell), 2);
    assert_eq!(
        weak.strong_count(),
        1,
        "aliasing a Cell must not clone its contents"
    );
    drop(alias);
    assert_eq!(cell_refs(&cell), 1);
    assert_eq!(
        weak.strong_count(),
        1,
        "the remaining Cell alias still owns the list"
    );
    drop(cell);
    assert_eq!(
        weak.strong_count(),
        0,
        "dropping the last Cell alias must release the nested list"
    );
}

fn assert_owner_releases_child(make_owner: impl FnOnce(Value) -> Value) {
    let child = Value::list(vec![Value::Int(1)]);
    let weak = match &child {
        Value::List(shared) => Arc::downgrade(shared),
        _ => panic!("expected a List value"),
    };
    let owner = make_owner(child.clone());
    assert_eq!(weak.strong_count(), 2, "the owner must take one handle");
    drop(child);
    assert_eq!(weak.strong_count(), 1, "the owner is the last handle");
    drop(owner);
    assert_eq!(
        weak.strong_count(),
        0,
        "dropping the owner must release the child handle"
    );
}

/// 按值聚合（List / Map / Record / Tuple / Ok / Err）各自持有子列表的一个
/// 强引用；聚合本身释放时必须归还这唯一一份引用。
#[test]
fn aggregate_values_release_child_list_on_drop() {
    assert_owner_releases_child(|child| Value::list(vec![child]));
    assert_owner_releases_child(|child| Value::Map(vec![(Value::Str("k".into()), child)]));
    assert_owner_releases_child(|child| Value::Record {
        name: "Box".into(),
        fields: vec![("items".into(), child)],
    });
    assert_owner_releases_child(|child| Value::Tuple(vec![child]));
    assert_owner_releases_child(|child| Value::Ok(Box::new(child)));
    assert_owner_releases_child(|child| Value::Err(Box::new(child)));
}

/// ADR 0040 明确记录的例外：引用计数不收集环。这里用与语言层 `c.jump(c)`
/// 等价的形态，把同一个 Cell 句柄（的克隆）存回自己；本测试直接构造 `Value`，
/// 不经过解释器，且显式破环后验证回收：既不能把环当 leak-free，也不承诺自动收集。
#[test]
fn cell_self_cycle_is_not_reclaimed_until_explicitly_broken() {
    let cell = Value::Cell(Arc::new(Mutex::new(Value::Unit)));
    let weak = match &cell {
        Value::Cell(shared) => Arc::downgrade(shared),
        _ => panic!("expected a Cell value"),
    };
    if let Value::Cell(shared) = &cell {
        *lock_cell(shared) = cell.clone();
    }
    assert_eq!(
        weak.strong_count(),
        2,
        "the Cell stores a clone of its own handle"
    );
    drop(cell);
    assert_eq!(
        weak.strong_count(),
        1,
        "the cycle keeps the Cell allocation alive after the external handle is gone"
    );
    let held = weak.upgrade().expect("the cycle keeps one strong handle");
    *lock_cell(&held) = Value::Unit;
    drop(held);
    assert_eq!(
        weak.strong_count(),
        0,
        "an explicit break must let the last handle free the Cell"
    );
}
