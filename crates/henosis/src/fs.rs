//! 文件系统（std 层）。所有失败都以 Result 返回，不 panic。

use crate::value::Value;
use std::path::{Path, PathBuf};

fn err(message: impl Into<String>) -> Value {
    Value::Err(Box::new(Value::Str(message.into())))
}

fn ok(value: Value) -> Value {
    Value::Ok(Box::new(value))
}

pub fn text_of(value: &Value) -> Option<String> {
    match value {
        Value::Str(s) => Some(s.clone()),
        _ => None,
    }
}

/// Fs.read(path) -> Result<String, String>
pub fn read(path: &Value) -> Value {
    let Some(path) = text_of(path) else {
        return err("Fs.read 需要路径字符串");
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => ok(Value::Str(text)),
        Err(e) => err(format!("读取失败 {path}: {e}")),
    }
}

/// Fs.write(path, text) -> Result<None, String>
pub fn write(path: &Value, text: &Value) -> Value {
    let (Some(path), Some(text)) = (text_of(path), text_of(text)) else {
        return err("Fs.write 需要路径与文本");
    };
    match std::fs::write(&path, text) {
        Ok(()) => ok(Value::Unit),
        Err(e) => err(format!("写入失败 {path}: {e}")),
    }
}

/// Fs.append(path, text) -> Result<None, String>
pub fn append(path: &Value, text: &Value) -> Value {
    use std::io::Write;
    let (Some(path), Some(text)) = (text_of(path), text_of(text)) else {
        return err("Fs.append 需要路径与文本");
    };
    let result = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut file| file.write_all(text.as_bytes()));
    match result {
        Ok(()) => ok(Value::Unit),
        Err(e) => err(format!("追加失败 {path}: {e}")),
    }
}

/// Fs.exists(path) -> Boolean
pub fn exists(path: &Value) -> Value {
    match text_of(path) {
        Some(path) => Value::Bool(Path::new(&path).exists()),
        None => Value::Bool(false),
    }
}

/// Fs.isFile / Fs.isDirectory
pub fn is_file(path: &Value) -> Value {
    match text_of(path) {
        Some(path) => Value::Bool(Path::new(&path).is_file()),
        None => Value::Bool(false),
    }
}

pub fn is_directory(path: &Value) -> Value {
    match text_of(path) {
        Some(path) => Value::Bool(Path::new(&path).is_dir()),
        None => Value::Bool(false),
    }
}

/// Fs.remove(path) -> Result<None, String>（文件或空目录）
pub fn remove(path: &Value) -> Value {
    let Some(path) = text_of(path) else {
        return err("Fs.remove 需要路径");
    };
    let target = Path::new(&path);
    let result = if target.is_dir() {
        std::fs::remove_dir(target)
    } else {
        std::fs::remove_file(target)
    };
    match result {
        Ok(()) => ok(Value::Unit),
        Err(e) => err(format!("删除失败 {path}: {e}")),
    }
}

/// Fs.list(path) -> Result<List<String>, String>（只列直接子项名）
pub fn list(path: &Value) -> Value {
    let Some(path) = text_of(path) else {
        return err("Fs.list 需要路径");
    };
    match std::fs::read_dir(&path) {
        Ok(entries) => {
            let mut names: Vec<String> = entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect();
            names.sort();
            ok(Value::List(names.into_iter().map(Value::Str).collect()))
        }
        Err(e) => err(format!("列目录失败 {path}: {e}")),
    }
}

/// Fs.mkdir(path) -> Result<None, String>（递归创建）
pub fn mkdir(path: &Value) -> Value {
    let Some(path) = text_of(path) else {
        return err("Fs.mkdir 需要路径");
    };
    match std::fs::create_dir_all(&path) {
        Ok(()) => ok(Value::Unit),
        Err(e) => err(format!("创建目录失败 {path}: {e}")),
    }
}

/// 路径拼接：Fs.join(a, b)
pub fn join(a: &Value, b: &Value) -> Value {
    let (Some(a), Some(b)) = (text_of(a), text_of(b)) else {
        return err("Fs.join 需要两个字符串");
    };
    Value::Str(PathBuf::from(a).join(b).to_string_lossy().to_string())
}

/// Fs.basename / Fs.dirname / Fs.extension
pub fn basename(path: &Value) -> Value {
    match text_of(path) {
        Some(path) => Value::Str(
            Path::new(&path)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default(),
        ),
        None => Value::Str(String::new()),
    }
}

pub fn dirname(path: &Value) -> Value {
    match text_of(path) {
        Some(path) => Value::Str(
            Path::new(&path)
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default(),
        ),
        None => Value::Str(String::new()),
    }
}

pub fn extension(path: &Value) -> Value {
    match text_of(path) {
        Some(path) => Value::Str(
            Path::new(&path)
                .extension()
                .map(|e| e.to_string_lossy().to_string())
                .unwrap_or_default(),
        ),
        None => Value::Str(String::new()),
    }
}

/// Fs.currentDirectory() -> String
pub fn current_directory() -> Value {
    match std::env::current_dir() {
        Ok(path) => Value::Str(path.to_string_lossy().to_string()),
        Err(e) => Value::Str(format!("<无法读取工作目录: {e}>")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("henosis-fs-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn write_then_read_roundtrip() {
        let dir = temp_dir("roundtrip");
        let file = dir.join("a.txt").to_string_lossy().to_string();
        let written = write(&Value::Str(file.clone()), &Value::Str("hello".into()));
        assert!(matches!(written, Value::Ok(_)));
        let read_back = read(&Value::Str(file));
        match read_back {
            Value::Ok(inner) => assert_eq!(*inner, Value::Str("hello".into())),
            other => panic!("读取失败: {other:?}"),
        }
    }

    #[test]
    fn missing_file_is_err() {
        let result = read(&Value::Str("definitely/not/here.txt".into()));
        assert!(matches!(result, Value::Err(_)));
    }

    #[test]
    fn list_and_paths() {
        let dir = temp_dir("paths");
        let base = dir.to_string_lossy().to_string();
        assert!(matches!(mkdir(&Value::Str(base.clone())), Value::Ok(_)));
        assert_eq!(basename(&Value::Str(format!("{base}/x.txt"))), Value::Str("x.txt".into()));
        assert_eq!(extension(&Value::Str("a/b.md".into())), Value::Str("md".into()));
        assert_eq!(exists(&Value::Str(base)), Value::Bool(true));
    }
}
