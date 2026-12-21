//! 运行时值（本轮近似，见 docs/decisions/0006-interpreter-plan.md）。

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

/// 列表是共享引用：let t = r 让两者指向同一个列表（见 0003「不隐式复制」）。
/// 要独立副本必须显式 clone（深度克隆）。
///
/// 句柄是 `Arc<Mutex<..>>` 而不是 `Rc<RefCell<..>>`：值模型要能跨线程
/// （0031 P2 第 3 步，线程池的前置）。**语言语义不变**——共享可变单元还是共享可变单元，
/// 只是内部那把锁换成了线程安全的那一种。
pub type SharedList = Arc<Mutex<Vec<Value>>>;

/// 共享可变单元（`Value::Cell`）的句柄。
pub type SharedCell = Arc<Mutex<Value>>;

/// 取列表的锁。**毒化不进入语言语义**。
///
/// `Mutex` 的毒化是 Rust 侧的机制：持锁时 panic 会把这把锁标记为毒化，之后的 lock
/// 一律返回 Err。解释器里这些临界区只有「拷一份快照」「写一格」这类不会 panic 的短操作，
/// 语言层也没有线程，所以毒化只可能来自宿主自身崩溃。统一 `into_inner()` 取回内容，
/// 行为等价于 `RefCell`（从不毒化）。
pub fn lock_list(shared: &SharedList) -> MutexGuard<'_, Vec<Value>> {
    shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 取共享单元的锁（毒化语义同 [`lock_list`]）。
pub fn lock_cell(shared: &SharedCell) -> MutexGuard<'_, Value> {
    shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

// 编译期证明：`Token` 是 `Send + Sync`。
//
// 0031 P2 第 4 步的并行分区把 `&'a [Token]` 借给段线程（`Interp` 持有它），
// scoped thread 的闭包因此要求它 `Sync`。`Token` 是 `Copy` 的纯数据
// （`TokenKind` + 两个 `usize`），**但 `Copy` 不等于 `Sync`**——
// 这个断言机检这一点，任何一个字段将来变成 `Cell` / 裸指针都会在这里失败。
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<crate::lexer::Token>();
};

#[derive(Clone)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i128),
    Float(f64),
    Str(String),
    /// 不可变的原始字节序列（ADR 0044 D1）。
    ///
    /// `Arc<[u8]>` 是**共享句柄**：绑定 / 传参 / 返回 / 放进容器都只复制这两个机器字，
    /// 不复制字节；不可变保证别名安全。`deep_clone` 因此等同身份复制（值不可变，无需深拷贝）。
    ///
    /// 为什么不复用 `Str`：`Text` 是 UTF-8 + grapheme 语义，`Bytes` 没有编码与字符边界；
    /// 也不复用 `List(Int)`：那是每个元素一个 48 字节 Value 的退化表示（ADR 0044 §一）。
    Bytes(Arc<[u8]>),
    List(SharedList),
    Map(Vec<(Value, Value)>),
    Record { name: String, fields: Vec<(String, Value)> },
    Variant(String),
    Closure(usize),
    Regex(usize),
    Iter(usize),
    Ok(Box<Value>),
    Err(Box<Value>),
    Unit,
    Fn(String),
    /// `quote { ... }` 的产物：语法片段的源码文本（见 0026）
    Ast(String),
    /// 共享可变单元：闭包按值捕获句柄即可共享状态（见 0028）
    Cell(SharedCell),
    /// JSON 树：封闭 union，用 switch 穷尽解构（见 docs/stdlib/core/json.md）
    Json(Arc<crate::json::Json>),
    /// JSON 错误：ParseError / ShapeError 的统一载体（`e.message()` / `e.path` / `e.position`）
    JsonError(Arc<crate::json::JsonErrorInfo>),
    /// 元组：固定长度、**不可变**、可异构。与 List 的区别：
    /// 元组按位置有意义（`t[0]` 是第一个），长度在类型里；List 按元素同类型有意义。
    /// 因此元组没有可写句柄（不像 List 是 `Arc<Mutex<Vec<_>>>`），
    /// `t[0] = 9` 必须是明确错误（见 docs/decisions/0004-syntax-baseline.md「元组」）。
    Tuple(Vec<Value>),
}

/// 编译期证明：`Value` 是 `Send + Sync`。
///
/// 0031 P2 第 3 步（线程池前置）要求的硬约束。用 `const` 而不是 `#[test]`：
/// 它在**任何代码被执行之前**就由类型检查器验证，线程池还没写出来也一样生效。
/// 任何一个字段退回 `Rc` / `RefCell` / `&'a` 引用，这里都会编译失败。
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Value>();
};

impl Value {
    /// 用 Vec 构造共享列表。
    pub fn list(items: Vec<Value>) -> Value {
        Value::List(Arc::new(Mutex::new(items)))
    }

    /// 取列表内容的**快照**（owned 副本，元素是 `Arc` 句柄，只复制一层 `Vec`）。
    ///
    /// 早先返回借用（`Ref<Vec<Value>>`）。改成 `Mutex` 之后，借用会变成一个
    /// **活得比语句长的锁守卫**：调用方一旦在遍历里触发对同一列表的再入
    /// （打印元素、深拷贝、JSON 序列化），`RefCell` 是 panic、`Mutex` 是死锁。
    /// 统一返回快照后不再存在这种形态。
    pub fn as_list(&self) -> Option<Vec<Value>> {
        match self {
            Value::List(shared) => Some(lock_list(shared).clone()),
            _ => None,
        }
    }

    /// 借用列表内容（可写）——**持锁期间不得再入同一列表**。
    ///
    /// 全仓库唯一调用点（`eval.rs` 的下标赋值）在拿到守卫之前就把右侧求值完了，
    /// 守卫只活一条语句。新调用点必须保持这个形状：锁内只做单次写入，
    /// 不打印、不深拷贝、不调闭包。
    pub fn as_list_mut(&self) -> Option<MutexGuard<'_, Vec<Value>>> {
        match self {
            Value::List(shared) => Some(lock_list(shared)),
            _ => None,
        }
    }

    /// 列表长度；非列表返回 None。
    pub fn list_len(&self) -> Option<usize> {
        match self {
            Value::List(shared) => Some(lock_list(shared).len()),
            _ => None,
        }
    }

    /// 深拷贝（显式 clone 用）。
    pub fn deep_clone(&self) -> Value {
        match self {
            Value::List(shared) => {
                // 快照先落地，锁不跨语句（元素深拷贝是递归的，见 as_list 的注释）。
                let items: Vec<Value> = lock_list(shared).clone();
                Value::list(items.iter().map(|v| v.deep_clone()).collect())
            }
            Value::Map(entries) => Value::Map(
                entries
                    .iter()
                    .map(|(k, v)| (k.deep_clone(), v.deep_clone()))
                    .collect(),
            ),
            Value::Record { name, fields } => Value::Record {
                name: name.clone(),
                fields: fields
                    .iter()
                    .map(|(f, v)| (f.clone(), v.deep_clone()))
                    .collect(),
            },
            Value::Ok(inner) => Value::Ok(Box::new(inner.deep_clone())),
            Value::Err(inner) => Value::Err(Box::new(inner.deep_clone())),
            Value::Tuple(items) => Value::Tuple(items.iter().map(|v| v.deep_clone()).collect()),
            other => other.clone(),
        }
    }

    /// JSON 树（`Json.of` / `Json.parse` 的产物）。
    pub fn json(tree: crate::json::Json) -> Value {
        Value::Json(Arc::new(tree))
    }

    /// 取 JSON 树；不是 JSON 值时返回 None。
    pub fn as_json(&self) -> Option<&crate::json::Json> {
        match self {
            Value::Json(tree) => Some(tree),
            _ => None,
        }
    }

    pub fn truthy(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            Value::Null => Some(false),
            _ => None,
        }
    }
}

/// `==` 的语言语义：`List` / `Cell` 按**指向的内容**比较（`Rc<RefCell<..>>` 时代
/// 由 derive 得到的 `PartialEq` 就是这样：`Rc<T>` 比 `T`，`RefCell<T>` 比 `T`）。
///
/// 不能继续 `derive(PartialEq)`。派生出来的 `Arc<Mutex<Vec<Value>>>` 比较会
/// **先后两次加锁**（`Mutex<T>: PartialEq` 逐侧 `lock()`），于是同一个句柄自比
/// （`let t = [1]; print(t == t)`、`t.contains(t)` 这类）会在同一线程上二次加锁 → 死锁，
/// 而 `RefCell` 时代那是两次共享借用，完全合法。所以这里先做 `Arc::ptr_eq` 短路：
/// 同一个句柄一律相等，绝不为它加锁。
impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::Null, Value::Null) | (Value::Unit, Value::Unit) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::Float(a), Value::Float(b)) => a == b,
            (Value::Str(a), Value::Str(b)) => a == b,
            // 内容逐字节比较（不是指针比较，见 ADR 0044 D1）；`Arc<[u8]>` 的 `==` 本来就是逐字节。
            (Value::Bytes(a), Value::Bytes(b)) => a == b,
            (Value::List(a), Value::List(b)) => {
                // 同一句柄：内容必然相等，直接短路——**绝不为它加锁**，
                // 否则 `t == t` 会在同一线程上二次加锁。
                if Arc::ptr_eq(a, b) {
                    return true;
                }
                // 两侧先各取一份快照，锁在各自那一条语句里就释放；
                // 元素的递归比较（可能是嵌套列表）因此永远不在持锁状态下进行。
                let left: Vec<Value> = lock_list(a).clone();
                let right: Vec<Value> = lock_list(b).clone();
                left == right
            }
            (Value::Cell(a), Value::Cell(b)) => {
                if Arc::ptr_eq(a, b) {
                    return true;
                }
                let left: Value = lock_cell(a).clone();
                let right: Value = lock_cell(b).clone();
                left == right
            }
            (Value::Map(a), Value::Map(b)) => a == b,
            (Value::Record { name: an, fields: af }, Value::Record { name: bn, fields: bf }) => {
                an == bn && af == bf
            }
            (Value::Variant(a), Value::Variant(b)) => a == b,
            (Value::Closure(a), Value::Closure(b)) => a == b,
            (Value::Regex(a), Value::Regex(b)) => a == b,
            (Value::Iter(a), Value::Iter(b)) => a == b,
            (Value::Ok(a), Value::Ok(b)) => a == b,
            (Value::Err(a), Value::Err(b)) => a == b,
            (Value::Fn(a), Value::Fn(b)) => a == b,
            (Value::Ast(a), Value::Ast(b)) => a == b,
            (Value::Json(a), Value::Json(b)) => a == b,
            (Value::JsonError(a), Value::JsonError(b)) => a == b,
            (Value::Tuple(a), Value::Tuple(b)) => a == b,
            _ => false,
        }
    }
}

/// `{:?}` 也**不能** derive：`Arc<Mutex<Vec<Value>>>` 的派生 Debug 会加锁取内容，
/// 与 [`PartialEq`] 的自锁问题同形（嵌套列表打印时会再进一次 Debug）。
/// 这里同样是「先快照、再递归」，锁不跨语句。
///
/// 输出与派生版**逐字节一致**（`List([Int(1)])` 这种形状）：它是诊断与
/// `assert_eq!` 失败信息的一部分，改动会污染测试输出。
impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::List(shared) => {
                let items: Vec<Value> = lock_list(shared).clone();
                f.debug_tuple("List").field(&items).finish()
            }
            Value::Cell(shared) => {
                let deref: Value = lock_cell(shared).clone();
                f.debug_tuple("Cell").field(&deref).finish()
            }
            Value::Map(entries) => f.debug_tuple("Map").field(entries).finish(),
            Value::Record { name, fields } => f
                .debug_struct("Record")
                .field("name", name)
                .field("fields", fields)
                .finish(),
            Value::Tuple(items) => f.debug_tuple("Tuple").field(items).finish(),
            Value::Ok(inner) => f.debug_tuple("Ok").field(inner).finish(),
            Value::Err(inner) => f.debug_tuple("Err").field(inner).finish(),
            Value::Json(tree) => f.debug_tuple("Json").field(tree).finish(),
            Value::JsonError(info) => f.debug_tuple("JsonError").field(info).finish(),
            Value::Null => f.write_str("Null"),
            Value::Unit => f.write_str("Unit"),
            Value::Bool(v) => f.debug_tuple("Bool").field(v).finish(),
            Value::Int(v) => f.debug_tuple("Int").field(v).finish(),
            Value::Float(v) => f.debug_tuple("Float").field(v).finish(),
            Value::Str(v) => f.debug_tuple("Str").field(v).finish(),
            Value::Bytes(v) => f.debug_tuple("Bytes").field(v).finish(),
            Value::Variant(v) => f.debug_tuple("Variant").field(v).finish(),
            Value::Closure(v) => f.debug_tuple("Closure").field(v).finish(),
            Value::Regex(v) => f.debug_tuple("Regex").field(v).finish(),
            Value::Iter(v) => f.debug_tuple("Iter").field(v).finish(),
            Value::Fn(v) => f.debug_tuple("Fn").field(v).finish(),
            Value::Ast(v) => f.debug_tuple("Ast").field(v).finish(),
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Null => write!(f, "null"),
            Value::Bool(b) => write!(f, "{b}"),
            Value::Int(i) => write!(f, "{i}"),
            Value::Float(x) => {
                if x.fract() == 0.0 && x.is_finite() {
                    write!(f, "{x:.1}")
                } else {
                    write!(f, "{x}")
                }
            }
            Value::Str(s) => write!(f, "{s}"),
            // 规范文本形式：可回读的 `b"…"` 字面量（ADR 0044 D2）。
            // 这是**唯一规范文本**，C / LLVM 的 `hi_print_bytes` 必须逐字节一致。
            Value::Bytes(bytes) => write!(f, "{}", crate::lexer::format_bytes_literal(bytes)),
            Value::List(shared) => {
                // 快照：元素的 Display 是递归的。外层若还持着这把锁，`Mutex` 会死锁
                // （`RefCell` 时代那是确定性 panic）。所以先 clone 到 owned 值，
                // 锁在**这一条语句**结束时就释放，后面遍历不再持锁。
                let items: Vec<Value> = lock_list(shared).clone();
                write!(f, "[")?;
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{item}")?;
                }
                write!(f, "]")
            }
            Value::Record { name, fields } => {
                write!(f, "{name} {{")?;
                for (i, (field, value)) in fields.iter().enumerate() {
                    if i > 0 {
                        write!(f, ",")?;
                    }
                    write!(f, " {field}: {value}")?;
                }
                write!(f, " }}")
            }
            Value::Variant(name) => write!(f, "{name}"),
            Value::Closure(_) => write!(f, "<lambda>"),
            // 正则只有「是不是正则」是语言语义：分配序号是运行时内部状态，
            // 同一份源码跨运行会变（<regex #0> / <regex #1>），拿它当基准不可复现；
            // 模式文本可能很长、带换行，也不该进打印。
            Value::Regex(_) => write!(f, "<regex>"),
            // 同一个形状：迭代器的分配序号也是运行时内部状态，会跨运行变
            // （<iter #0> / <iter #1>）。`print(Iter.repeat(7))` 与
            // `print([1, 2, 3].iter())` 都会走到这里，所以同样不能印序号。
            Value::Iter(_) => write!(f, "<iter>"),
            Value::Ok(inner) => write!(f, "Ok({inner})"),
            Value::Err(inner) => write!(f, "Err({inner})"),
            Value::Map(entries) => {
                write!(f, "{{")?;
                for (i, (key, value)) in entries.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{key}: {value}")?;
                }
                write!(f, "}}")
            }
            Value::Unit => Ok(()),
            Value::Fn(name) => write!(f, "<fn {name}>"),
            Value::Ast(text) => write!(f, "{text}"),
            Value::Cell(inner) => {
                // 同 List：快照先落地，锁不跨语句（内部值的 Display 可能再入）。
                let deref: Value = lock_cell(inner).clone();
                write!(f, "<cell {deref}>")
            }
            Value::Json(tree) => write!(f, "{}", crate::json::display(tree)),
            Value::JsonError(info) => write!(f, "{}", info.message),
            // 元组打印成 `(1, 2)`：与 List 的 `[1, 2]` 区分开（见 0004「元组」）
            Value::Tuple(items) => {
                write!(f, "(")?;
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{item}")?;
                }
                write!(f, ")")
            }
        }
    }
}
#[cfg(test)]
mod size_tests {
    use super::*;

    #[test]
    fn value_size_report() {
        println!("size_of::<Value>() = {}", std::mem::size_of::<Value>());
        println!("size_of::<BindingLike>() = {}", std::mem::size_of::<(String, Value)>());
        assert!(std::mem::size_of::<Value>() <= 64);
    }

    /// 元组变体是 `Vec<Value>`（三个机器字）。Value 现在是 48 字节槽
    /// （`hi_val` 的 i64/f64/pointer 三元组的宿主侧镜像），加变体不能把它撑大——
    /// 撑大就会连带改 `hi_val` 的布局与所有按值传递的点。
    ///
    /// 句柄从 `Rc<RefCell<..>>` 换成 `Arc<Mutex<..>>` 之后这条**必须仍然成立**：
    /// 两者都是单个机器字的胖指针/瘦指针之外的普通指针，槽宽不变。
    #[test]
    fn value_size_unchanged_by_tuple() {
        assert_eq!(std::mem::size_of::<Value>(), 48);
        assert_eq!(std::mem::size_of::<Option<Value>>(), 48);
    }

    /// 元组手写的构造 + 打印：`(1, 2)` 而不是 `[1, 2]`，嵌套也逐层带括号。
    #[test]
    fn tuple_displays_with_parentheses() {
        let tuple = Value::Tuple(vec![Value::Int(1), Value::Int(2)]);
        assert_eq!(tuple.to_string(), "(1, 2)");
        let nested = Value::Tuple(vec![
            Value::Tuple(vec![Value::Int(1), Value::Int(2)]),
            Value::Int(3),
        ]);
        assert_eq!(nested.to_string(), "((1, 2), 3)");
        assert_eq!(Value::Tuple(Vec::new()).to_string(), "()");
    }
}

/// `Regex` / `Iter` 的 Display **不带分配序号**。
///
/// 序号是运行时内部状态（`Value::Regex(usize)` 存的是 `self.regexes` 的下标），
/// 同一份源码在不同建对象顺序下会印出 `<regex #0>` / `<regex #1>`——
/// 那样的输出跨运行不可复现，三路逐字节一致就无从谈起。
/// 这里按**不同序号**构造：序号若重新进 Display，两条断言会直接不等。
#[cfg(test)]
mod display_without_allocation_index {
    use super::*;

    #[test]
    fn regex_display_does_not_show_the_allocation_index() {
        assert_eq!(Value::Regex(0).to_string(), "<regex>");
        assert_eq!(Value::Regex(1).to_string(), "<regex>");
        assert_eq!(Value::Ok(Box::new(Value::Regex(7))).to_string(), "Ok(<regex>)");
    }

    #[test]
    fn iter_display_does_not_show_the_allocation_index() {
        assert_eq!(Value::Iter(0).to_string(), "<iter>");
        assert_eq!(Value::Iter(2).to_string(), "<iter>");
    }
}

/// 锁与再入：`Rc<RefCell>` 时代这两个形状是**确定性 panic**，
/// 换成 `Mutex` 之后必须既不 panic 也不死锁（否则就是死锁风险清单里的头两条）。
#[cfg(test)]
mod lock_reentry {
    use super::*;

    /// `Display` 打印 List 的元素时会对元素再调 `Display`——
    /// 若外层还持着这把锁，就会在同一个线程上二次加锁。
    #[test]
    fn nested_list_display_does_not_deadlock() {
        let inner = Value::list(vec![Value::Int(1), Value::Int(2)]);
        let outer = Value::list(vec![inner.clone(), Value::Int(3)]);
        assert_eq!(outer.to_string(), "[[1, 2], 3]");
        // 打印之后句柄仍然可用（没有把锁留在持锁状态）
        assert_eq!(outer.as_list().map(|items| items.len()), Some(2));
        let _ = inner;
    }

    /// `Cell` 打印同理：内部值可以是另一层聚合，Display 会递归。
    #[test]
    fn cell_display_of_aggregate_does_not_deadlock() {
        let inner = Value::list(vec![Value::Int(7)]);
        let cell = Value::Cell(Arc::new(Mutex::new(inner)));
        assert_eq!(cell.to_string(), "<cell [7]>");
    }

    /// 显式深拷贝期间的再入：deep_clone 递归处理元素。
    #[test]
    fn deep_clone_of_shared_nested_lists() {
        let inner = Value::list(vec![Value::Int(1)]);
        let outer = Value::list(vec![inner.clone(), inner]);
        let copy = outer.deep_clone();
        // 深拷贝是独立副本：改副本不影响原件
        if let Some(mut items) = copy.as_list_mut() {
            items.push(Value::Int(9));
        }
        assert_eq!(outer.as_list().map(|items| items.len()), Some(2));
        assert_eq!(copy.as_list().map(|items| items.len()), Some(3));
    }
}

/// `==` 与锁：`RefCell` 时代「同一个列表句柄自比」是两次共享借用，合法；
/// `Mutex<T>: PartialEq` 的派生实现会给两侧各加一次锁，于是自比直接死锁。
/// 这里把这几条真实语义路径钉死。
#[cfg(test)]
mod equality_and_locks {
    use super::*;

    /// 同一个句柄自比：`Arc::ptr_eq` 短路，**一次锁都不加**。
    #[test]
    fn same_list_handle_compares_equal_without_locking() {
        let list = Value::list(vec![Value::Int(1), Value::Int(2)]);
        assert!(list == list);
        assert!(list == list.clone());
        // contains 内部就是 `*v == needle`，必然走到自比
        let outer = Value::list(vec![list.clone()]);
        assert!(outer.as_list().unwrap()[0] == list);
    }

    /// 不同句柄、内容相同：按内容相等（与 `Rc<RefCell<..>>` 时代一致）。
    #[test]
    fn distinct_lists_compare_by_content() {
        let a = Value::list(vec![Value::Int(1)]);
        let b = Value::list(vec![Value::Int(1)]);
        let c = Value::list(vec![Value::Int(2)]);
        assert!(a == b);
        assert!(a != c);
    }

    /// 嵌套：外层与内层都参与比较，锁不能串联持有。
    #[test]
    fn nested_lists_compare_structurally() {
        let inner = Value::list(vec![Value::Int(1)]);
        let left = Value::list(vec![inner.clone(), Value::Int(2)]);
        let right = Value::list(vec![inner, Value::Int(2)]);
        assert!(left == right);
        // 自比一个含嵌套列表的结构
        assert!(left == left);
    }

    /// Cell 同形：自比短路，不同句柄按内容比。
    #[test]
    fn cell_equality_matches_content_semantics() {
        let a = Value::Cell(Arc::new(Mutex::new(Value::Int(1))));
        let b = Value::Cell(Arc::new(Mutex::new(Value::Int(1))));
        let c = Value::Cell(Arc::new(Mutex::new(Value::Int(2))));
        assert!(a == a);
        assert!(a == b);
        assert!(a != c);
    }

    /// 跨变体一律不等（`==` 是严格相等，见 49-equality-strictness）。
    #[test]
    fn cross_variant_is_never_equal() {
        assert!(Value::Int(1) != Value::Float(1.0));
        assert!(Value::Bool(true) != Value::Int(1));
        assert!(Value::Str("2".into()) != Value::Int(2));
        assert!(Value::Null != Value::Unit);
    }
}
