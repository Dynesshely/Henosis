//! 日志（core 定接口、std 供输出目的地），见 docs/stdlib/core/log.md。
//!
//! 级别：debug < info < warn < error。低于当前阈值的记录被丢弃。
//! 输出统一写标准错误——`print` 是程序输出，`Log` 是诊断流。

use crate::value::Value;
use std::sync::atomic::{AtomicU8, Ordering};

pub const LEVELS: [&str; 4] = ["debug", "info", "warn", "error"];

static LEVEL: AtomicU8 = AtomicU8::new(1); // 默认 info

/// 级别是**进程级全局量**：改级别的单元测试与「读级别再判断」的单元测试必须串行，
/// 否则后者可能在两次调用之间被并发测试抬高阈值（实测偶发 `false` 断言失败）。
#[cfg(test)]
pub(crate) static TEST_LEVEL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn level_index(name: &str) -> Option<u8> {
    LEVELS.iter().position(|l| *l == name).map(|i| i as u8)
}

pub fn set_level(name: &str) -> Result<(), String> {
    let Some(index) = level_index(name) else {
        return Err(format!("未知日志级别 {name}（可用: {}）", LEVELS.join("/")));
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
        let rendered = match value {
            Value::Str(s) => s.clone(),
            other => other.to_string(),
        };
        parts.push(format!("{key}={rendered}"));
    }
    format!(" {}", parts.join(" "))
}

/// 写一条日志。level 为级别名，message 为文本，fields 为可选的 Map。
pub fn log(level: &str, message: &Value, fields: &Value) -> Value {
    let Some(index) = level_index(level) else {
        return Value::Err(Box::new(Value::Str(format!("未知日志级别 {level}"))));
    };
    if index < LEVEL.load(Ordering::Relaxed) {
        return Value::Unit;
    }
    let text = match message {
        Value::Str(s) => s.clone(),
        other => other.to_string(),
    };
    let extra = match fields {
        Value::Map(entries) => format_fields(entries),
        _ => String::new(),
    };
    eprintln!("[{level}] {text}{extra}");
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
        assert_eq!(level_index("debug"), Some(0));
        assert_eq!(level_index("error"), Some(3));
        assert_eq!(level_index("nope"), None);
    }

    #[test]
    fn set_level_validates() {
        let _guard = TEST_LEVEL_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert!(set_level("warn").is_ok());
        assert_eq!(current_level(), "warn");
        assert!(set_level("nope").is_err());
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
}
