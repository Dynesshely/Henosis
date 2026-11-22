//! 运行时值（本轮近似，见 docs/decisions/0006-interpreter-plan.md）。

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i128),
    Float(f64),
    Str(String),
    List(Vec<Value>),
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
}

impl Value {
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
            Value::List(items) => {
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
        }
    }
}
