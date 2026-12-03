//! 运行时值（本轮近似，见 docs/decisions/0006-interpreter-plan.md）。

use std::cell::{Ref, RefCell, RefMut};
use std::fmt;
use std::rc::Rc;

/// 列表是共享引用：let t = r 让两者指向同一个列表（见 0003「不隐式复制」）。
/// 要独立副本必须显式 clone（深度克隆）。
pub type SharedList = Rc<RefCell<Vec<Value>>>;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i128),
    Float(f64),
    Str(String),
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
    Cell(Rc<RefCell<Value>>),
    /// JSON 树：封闭 union，用 switch 穷尽解构（见 docs/stdlib/core/json.md）
    Json(Rc<crate::json::Json>),
    /// JSON 错误：ParseError / ShapeError 的统一载体（`e.message()` / `e.path` / `e.position`）
    JsonError(Rc<crate::json::JsonErrorInfo>),
    /// 元组：固定长度、**不可变**、可异构。与 List 的区别：
    /// 元组按位置有意义（`t[0]` 是第一个），长度在类型里；List 按元素同类型有意义。
    /// 因此元组没有可写句柄（不像 List 是 `Rc<RefCell<Vec<_>>>`），
    /// `t[0] = 9` 必须是明确错误（见 docs/decisions/0004-syntax-baseline.md「元组」）。
    Tuple(Vec<Value>),
}

impl Value {
    /// 用 Vec 构造共享列表。
    pub fn list(items: Vec<Value>) -> Value {
        Value::List(Rc::new(RefCell::new(items)))
    }

    /// 借用列表内容（只读）。
    pub fn as_list(&self) -> Option<Ref<'_, Vec<Value>>> {
        match self {
            Value::List(shared) => Some(shared.borrow()),
            _ => None,
        }
    }

    /// 借用列表内容（可写）。
    pub fn as_list_mut(&self) -> Option<RefMut<'_, Vec<Value>>> {
        match self {
            Value::List(shared) => Some(shared.borrow_mut()),
            _ => None,
        }
    }

    /// 列表长度；非列表返回 None。
    pub fn list_len(&self) -> Option<usize> {
        self.as_list().map(|items| items.len())
    }

    /// 深拷贝（显式 clone 用）。
    pub fn deep_clone(&self) -> Value {
        match self {
            Value::List(shared) => {
                let items = shared.borrow();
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
        Value::Json(Rc::new(tree))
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
            Value::List(shared) => {
                let items = shared.borrow();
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
            Value::Cell(inner) => write!(f, "<cell {}>", inner.borrow()),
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
