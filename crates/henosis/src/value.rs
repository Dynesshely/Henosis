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
            Value::Regex(pattern) => write!(f, "<regex #{pattern}>"),
            Value::Iter(index) => write!(f, "<iter #{index}>"),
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
}
