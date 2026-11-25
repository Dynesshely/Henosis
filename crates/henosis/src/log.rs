//! 日志（core 定接口、std 供输出目的地），见 docs/stdlib/core/log.md 与 0015-log.md。
//!
//! 级别：trace < debug < info < warn < error，默认 info。低于当前阈值的记录
//! **在格式化之前**就被丢弃。
//! 输出统一写标准错误——`print` 是程序输出，`Log` 是诊断流。

use crate::value::Value;
use std::sync::atomic::{AtomicU8, Ordering};

pub const LEVELS: [&str; 5] = ["trace", "debug", "info", "warn", "error"];

/// 默认阈值 info 在 LEVELS 里的下标。
const DEFAULT_LEVEL: u8 = 2;

static LEVEL: AtomicU8 = AtomicU8::new(DEFAULT_LEVEL);

/// 级别是**进程级全局量**：改级别的单元测试与「读级别再判断」的单元测试必须串行，
/// 否则后者可能在两次调用之间被并发测试抬高阈值（实测偶发 `false` 断言失败）。
#[cfg(test)]
pub(crate) static TEST_LEVEL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn level_index(name: &str) -> Option<u8> {
    LEVELS.iter().position(|l| *l == name).map(|i| i as u8)
}

/// 级别名的可用清单（错误文案用）。
pub fn level_list() -> String {
    LEVELS.join("/")
}

pub fn set_level(name: &str) -> Result<(), String> {
    let Some(index) = level_index(name) else {
        return Err(format!("未知日志级别 {name}（可用: {}）", level_list()));
    };
    LEVEL.store(index, Ordering::Relaxed);
    Ok(())
}

pub fn current_level() -> &'static str {
    LEVELS[LEVEL.load(Ordering::Relaxed) as usize]
}

/// `Log.enabled(level)`：该级别是否会真的被写出。
///
/// 未知级别一律返回 `false`（签名返回 `Boolean`，没有第三个值可表达"级别名错了"）；
/// 判定规则与 `log` 的过滤条件完全一致：`index >= 当前阈值`。
pub fn enabled(level: &str) -> bool {
    let Some(index) = level_index(level.trim_start_matches('.')) else {
        return false;
    };
    index >= LEVEL.load(Ordering::Relaxed)
}

/// 级别实参归一：`.error` 这类 DotName 求值后已经是 `"error"`，这里只兜底去点。
pub fn level_text(value: &Value) -> String {
    match value {
        Value::Str(s) => s.trim_start_matches('.').to_string(),
        other => other.to_string().trim_start_matches('.').to_string(),
    }
}

fn format_fields(entries: &[(Value, Value)]) -> String {
    if entries.is_empty() {
        return String::new();
    }
    let mut parts = Vec::new();
    for (key, value) in entries {
        let key = match key {
            Value::Str(s) => s.clone(),
            other => other.to_string(),
        };
        parts.push(format!("{key}={}", render_value(value)));
    }
    format!(" {}", parts.join(" "))
}

/// 字段值的文本形态：JSON 值按 JSON 渲染（不再套一层 debug 形状）。
fn render_value(value: &Value) -> String {
    match value {
        Value::Str(s) => s.clone(),
        other => other.to_string(),
    }
}

/// 固定字段先写、调用字段可覆盖（见 log.md「函数表」的 Logger.log）。
///
/// 键按文本比较：重复键替换原位、保持首次出现的顺序。
pub fn merge_fields(bound: &Value, call: &Value) -> Value {
    let mut merged: Vec<(Value, Value)> = match bound {
        Value::Map(entries) => entries.clone(),
        _ => Vec::new(),
    };
    if let Value::Map(entries) = call {
        for (key, value) in entries {
            match merged
                .iter_mut()
                .find(|(existing, _)| existing.to_string() == key.to_string())
            {
                Some(slot) => slot.1 = value.clone(),
                None => merged.push((key.clone(), value.clone())),
            }
        }
    }
    Value::Map(merged)
}

/// 一条日志记录（`LogEntry`）：at / level / message / fields / source。
///
/// `source` 恒为 null（编译器尚未注入文件与行号，见 log.md「待定」）。
pub fn entry_value(level: &str, message: &Value, fields: &Value) -> Value {
    let message = match message {
        Value::Str(s) => s.clone(),
        other => other.to_string(),
    };
    let fields = match fields {
        Value::Map(entries) => Value::Map(entries.clone()),
        _ => Value::Map(Vec::new()),
    };
    Value::Record {
        name: "LogEntry".to_string(),
        fields: vec![
            ("at".to_string(), crate::time::now_value(0)),
            ("level".to_string(), Value::Str(level.to_string())),
            ("message".to_string(), Value::Str(message)),
            ("fields".to_string(), fields),
            ("source".to_string(), Value::Null),
        ],
    }
}

/// `e.format()`：人读单行 `level=info msg=... k=v`。
pub fn format_entry(entry: &Value) -> String {
    let field = |name: &str| -> Value {
        match entry {
            Value::Record { fields, .. } => fields
                .iter()
                .find(|(f, _)| f == name)
                .map(|(_, v)| v.clone())
                .unwrap_or(Value::Null),
            _ => Value::Null,
        }
    };
    let level = render_value(&field("level"));
    let message = render_value(&field("message"));
    let extra = match field("fields") {
        Value::Map(entries) => format_fields(&entries),
        _ => String::new(),
    };
    format!("level={level} msg={message}{extra}")
}

/// 控制台 sink：写标准错误。格式与 C 运行时的 `hi_log_write` 一致。
pub fn write_console(level: &str, message: &Value, fields: &Value) {
    let text = render_value(message);
    let extra = match fields {
        Value::Map(entries) => format_fields(entries),
        _ => String::new(),
    };
    eprintln!("[{level}] {text}{extra}");
}

/// 写一条日志。level 为级别名，message 为文本，fields 为可选的 Map。
pub fn log(level: &str, message: &Value, fields: &Value) -> Value {
    let Some(index) = level_index(level) else {
        return Value::Err(Box::new(Value::Str(format!(
            "未知日志级别 {level}（可用: {}）",
            level_list()
        ))));
    };
    if index < LEVEL.load(Ordering::Relaxed) {
        return Value::Unit;
    }
    write_console(level, message, fields);
    Value::Unit
}

/// Log.debug / info / warn / error 的统一入口。
pub fn log_at(level: &str, message: &Value, fields: &Value) -> Value {
    log(level, message, fields)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_are_ordered() {
        assert_eq!(level_index("trace"), Some(0));
        assert_eq!(level_index("debug"), Some(1));
        assert_eq!(level_index("info"), Some(2));
        assert_eq!(level_index("error"), Some(4));
        assert_eq!(level_index("nope"), None);
        assert_eq!(LEVELS.len(), DEFAULT_LEVEL as usize + 3);
    }

    #[test]
    fn set_level_validates() {
        let _guard = TEST_LEVEL_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert!(set_level("trace").is_ok());
        assert_eq!(current_level(), "trace");
        assert!(set_level("warn").is_ok());
        assert_eq!(current_level(), "warn");
        let error = set_level("nope").unwrap_err();
        assert!(error.contains("可用: trace/debug/info/warn/error"), "{error}");
        set_level("info").unwrap();
    }

    #[test]
    fn fields_are_rendered() {
        let entries = vec![
            (Value::Str("user".into()), Value::Str("ada".into())),
            (Value::Str("id".into()), Value::Int(7)),
        ];
        assert_eq!(format_fields(&entries), " user=ada id=7");
    }

    #[test]
    fn fields_merge_prefers_call_site() {
        let bound = Value::Map(vec![
            (Value::Str("module".into()), Value::Str("checkout".into())),
            (Value::Str("order".into()), Value::Str("A-1".into())),
        ]);
        let call = Value::Map(vec![(Value::Str("order".into()), Value::Str("A-2".into()))]);
        let merged = merge_fields(&bound, &call);
        assert_eq!(merged.to_string(), "{module: checkout, order: A-2}");
    }

    #[test]
    fn entry_format_is_single_line() {
        let entry = entry_value("info", &Value::Str("paid".into()), &Value::Map(vec![(
            Value::Str("amount".into()),
            Value::Int(42),
        )]));
        assert!(format_entry(&entry).starts_with("level=info msg=paid amount=42"));
    }
}
