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
            ok(Value::list(names.into_iter().map(Value::Str).collect()))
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

// ---------------------------------------------------------------- 7 个缺口成员
//
// 文档 `docs/stdlib/std/fs.md` 承诺了 `stat` / `walk` / `removeAll` / `move` /
// `readBytes` / `writeBytes` / `open` 七个成员，三路（解释器 + 两个原生后端）
// 此前都没有分派。本批只补**解释器**（两个原生后端按批次边界不动），其中
// `open` 因为语言里还没有 `File` 句柄的 `Value` 变体，明确保留报错。
//
// 三个与文档的**已知偏离**（另见交付报告）：
// 1. `stat` 返回的是**运行时记录** `Value::Record { name: "Entry", ... }`，字段与
//    fs.md:10 的 `Entry` 逐项一致（`path` / `kind` / `size` / `modifiedAt`，另加
//    `isFile` / `isDirectory` / `isLink` / `modifiedAtMillis`）；但 `Entry` 这个
//    **类型声明**尚未落地（fs.md:10「设计承诺，尚未实现」）。不新增 `Value` 变体。
//    没选 `Map<Text, V>`：解释器的下标`[...]`只支持 List / Tuple，Map 只能
//    `m.get(...)`，而文档承诺的是**属性**访问（`e.size`），记录才对得上。
// 2. `walk` 返回 `List<Text>`（路径字符串），不是 `Iter<Entry>`；缺省**深度不限**，
//    不是文档写的 `depth = 1`——不带参数的 `Fs.walk(dir)` 必须能递归列出后代。
//    选 `List<Text>` 是与既有 `Fs.list`（`List<Text>` 名字列表）同一口径。
// 3. `readBytes` / `writeBytes` 的字节用 `List<Integer>`（每个 0-255）表示，与
//    `@std/net` 的 `bodyBytes` / `r.bytes()` 同一个表示；语言里没有 Byte 类型。

/// 递归删除（不跟随符号链接）。不存在视为成功（fs.md:31 的承诺）。
fn remove_all_impl(target: &Path) -> std::io::Result<()> {
    let meta = match std::fs::symlink_metadata(target) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    // 符号链接只删链接本身，不跟进去删目标（`remove_dir_all` 对链接会报错）。
    if meta.file_type().is_symlink() {
        return std::fs::remove_file(target);
    }
    if meta.is_dir() {
        std::fs::remove_dir_all(target)
    } else {
        std::fs::remove_file(target)
    }
}

/// 递归复制（`move` 跨卷回退用）；只复制普通文件与目录，不跟随符号链接。
fn copy_recursive(source: &Path, target: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(source)?;
    if meta.is_dir() && !meta.file_type().is_symlink() {
        std::fs::create_dir_all(target)?;
        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            copy_recursive(&entry.path(), &target.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(source, target).map(|_| ())
    }
}

/// `Fs.removeAll(path) -> Result<None, String>`（递归删除目录或文件）
pub fn remove_all(path: &Value) -> Value {
    let Some(path) = text_of(path) else {
        return err("Fs.removeAll 需要路径");
    };
    match remove_all_impl(Path::new(&path)) {
        Ok(()) => ok(Value::Unit),
        Err(e) => err(format!("递归删除失败 {path}: {e}")),
    }
}

/// `Fs.move(from, to) -> Result<None, String>`
///
/// 先试 `std::fs::rename`（同卷即原子改名）；跨卷时 rename 会报 OS 错误，回退成
/// 「递归复制 + 删源」。复制失败则**不动源**；复制成功但删源失败时明确报「移动不完整」。
pub fn move_path(from: &Value, to: &Value) -> Value {
    let (Some(from), Some(to)) = (text_of(from), text_of(to)) else {
        return err("Fs.move 需要源与目标两个路径");
    };
    let source = Path::new(&from);
    if !source.exists() {
        return err(format!("移动失败 {from}: 源不存在"));
    }
    match std::fs::rename(source, Path::new(&to)) {
        Ok(()) => ok(Value::Unit),
        Err(rename_error) => {
            if let Err(copy_error) = copy_recursive(source, Path::new(&to)) {
                return err(format!(
                    "移动失败 {from} -> {to}: 改名失败（{rename_error}），回退复制也失败（{copy_error}）；源未删除"
                ));
            }
            match remove_all_impl(source) {
                Ok(()) => ok(Value::Unit),
                Err(e) => err(format!(
                    "移动不完整 {from} -> {to}: 已复制到目标，但删除源失败（{e}）"
                )),
            }
        }
    }
}

/// `Fs.stat(path) -> Result<Entry, String>`（`Entry` 目前是运行时记录，无类型声明）
///
/// 字段：`path`(Text) / `kind`(Text，`"file"` / `"dir"` / `"link"` / `"other"`) /
/// `size`(Integer) / `isFile` / `isDirectory` / `isLink`(Boolean) /
/// `modifiedAt`(DateTime，UTC) / `modifiedAtMillis`(Integer)。
/// 文件系统给不出修改时间时后两个都是 `null`，**不编造 0**。
/// 不跟随符号链接（与 fs.md:25 一致）。
pub fn stat(path: &Value) -> Value {
    let Some(path) = text_of(path) else {
        return err("Fs.stat 需要路径");
    };
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(e) => return err(format!("读取元数据失败 {path}: {e}")),
    };
    let file_type = meta.file_type();
    let kind = if file_type.is_symlink() {
        "link"
    } else if file_type.is_dir() {
        "dir"
    } else if file_type.is_file() {
        "file"
    } else {
        "other"
    };
    let mut fields: Vec<(String, Value)> = vec![
        ("path".to_string(), Value::Str(path.clone())),
        ("kind".to_string(), Value::Str(kind.into())),
        ("size".to_string(), Value::Int(meta.len() as i128)),
        ("isFile".to_string(), Value::Bool(file_type.is_file())),
        ("isDirectory".to_string(), Value::Bool(file_type.is_dir())),
        ("isLink".to_string(), Value::Bool(file_type.is_symlink())),
    ];
    // 修改时间：取不到就是 null。偏移恒为 0（UTC）——本机时区不是语言语义，
    // 要本地时间由调用方用 t.inZone / t.at 换算（见 time.md）。
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|delta| i64::try_from(delta.as_millis()).ok());
    match modified {
        Some(millis) => {
            fields.push(("modifiedAtMillis".to_string(), Value::Int(millis as i128)));
            fields.push((
                "modifiedAt".to_string(),
                crate::time::datetime_value(millis, 0),
            ));
        }
        None => {
            fields.push(("modifiedAtMillis".to_string(), Value::Null));
            fields.push(("modifiedAt".to_string(), Value::Null));
        }
    }
    ok(Value::Record {
        name: "Entry".to_string(),
        fields,
    })
}

/// `walk` 的递归体：只列**后代**，不列 `dir` 自己。
///
/// `remaining` 是「还能再往下几层」：`None` 不限；`Some(0)` 只列这一层。
/// 符号链接只记录、不进去（fs.md:116「不跟随」）；单个子目录不可读时跳过它，
/// 不毁掉整次遍历。
fn walk_into(dir: &Path, display: &Path, remaining: Option<u64>, out: &mut Vec<String>) {
    // 「还能列几层」用完了：这一层什么都不该列。
    if remaining == Some(0) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    children.sort();
    for child in children {
        let Some(name) = child.file_name() else {
            continue;
        };
        let child_display = display.join(name);
        out.push(child_display.to_string_lossy().to_string());
        // 下一层还剩几层：Some(1) 减到 Some(0)，就不再往里走。
        let next = remaining.map(|n| n.saturating_sub(1));
        if next == Some(0) {
            continue;
        }
        let is_symlink = std::fs::symlink_metadata(&child)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(true);
        if is_symlink || !child.is_dir() {
            continue;
        }
        walk_into(&child, &child_display, next, out);
    }
}

/// `Fs.walk(dir, depth?) -> Result<List<Text>, String>`
///
/// 返回**路径字符串**（`dir` 与相对段用 `PathBuf::join` 拼，分隔符跟平台），
/// 深度优先、每层按名字排序。缺省深度不限；给 `depth` 时 `1` = 只列直接子项、
/// `2` = 再下一层……；`0` 或负数按「不限」处理（文档的 `depth = 1` 是默认值，
/// 但那样 `Fs.walk(dir)` 就退化成 `Fs.list`，与「递归列出后代」的验收判据冲突）。
pub fn walk(path: &Value, depth: &Value) -> Value {
    let Some(root) = text_of(path) else {
        return err("Fs.walk 需要目录路径");
    };
    let root_path = Path::new(&root);
    if !root_path.is_dir() {
        return err(format!("Fs.walk 需要目录（不存在或不是目录）: {root}"));
    }
    let limit = match depth {
        Value::Int(n) if *n > 0 => Some(*n as u64),
        _ => None,
    };
    let mut out: Vec<String> = Vec::new();
    walk_into(root_path, root_path, limit, &mut out);
    ok(Value::list(out.into_iter().map(Value::Str).collect()))
}

/// `Fs.readBytes(path) -> Result<List<Integer>, String>`
///
/// 原始字节不做解码；表示与 `@std/net` 的 `bodyBytes` / `r.bytes()` 一致：
/// `List<Integer>`，每个元素 0-255。语言里没有 `Byte` 类型。
pub fn read_bytes(path: &Value) -> Value {
    let Some(path) = text_of(path) else {
        return err("Fs.readBytes 需要路径");
    };
    match std::fs::read(&path) {
        Ok(bytes) => ok(Value::list(
            bytes.into_iter().map(|b| Value::Int(b as i128)).collect(),
        )),
        Err(e) => err(format!("读取失败 {path}: {e}")),
    }
}

/// 把 `List<Integer>` 收成 `Vec<u8>`；逐个校验 0-255，越界明确报错。
fn byte_list_of(value: &Value) -> Result<Vec<u8>, &'static str> {
    let Value::List(shared) = value else {
        return Err("必须是字节列表 List<Integer>");
    };
    // 快照先落地：锁不跨语句（下面逐元素校验并可能多次早退）。
    let items: Vec<Value> = crate::value::lock_list(&shared).clone();
    let mut out: Vec<u8> = Vec::with_capacity(items.len());
    for item in items.iter() {
        let Value::Int(n) = item else {
            return Err("里的元素必须都是 Integer");
        };
        if !(0i128..=255).contains(n) {
            return Err("里的字节必须在 0-255 之间");
        }
        out.push(*n as u8);
    }
    Ok(out)
}

/// `Fs.writeBytes(path, content: List<Integer>) -> Result<None, String>`
pub fn write_bytes(path: &Value, content: &Value) -> Value {
    let Some(path) = text_of(path) else {
        return err("Fs.writeBytes 需要路径");
    };
    let bytes = match byte_list_of(content) {
        Ok(bytes) => bytes,
        Err(why) => return err(format!("Fs.writeBytes 的内容{why}")),
    };
    match std::fs::write(&path, bytes) {
        Ok(()) => ok(Value::Unit),
        Err(e) => err(format!("写入失败 {path}: {e}")),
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

    /// 取记录里某个字段的值（stat 的断言用）。
    fn field_of(value: &Value, key: &str) -> Value {
        match value {
            Value::Record { fields, .. } => fields
                .iter()
                .find(|(f, _)| f == key)
                .map(|(_, v)| v.clone())
                .unwrap_or(Value::Null),
            _ => Value::Null,
        }
    }

    #[test]
    fn remove_all_is_recursive_and_tolerates_missing() {
        let dir = temp_dir("remove-all");
        let base = dir.to_string_lossy().to_string();
        let nested = dir.join("a").join("b");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("x.txt"), "x").unwrap();
        assert!(matches!(
            remove_all(&Value::Str(base.clone())),
            Value::Ok(_)
        ));
        assert!(!std::path::Path::new(&base).exists(), "目录应当被整个删掉");
        // 不存在视为成功（fs.md:31）
        assert!(matches!(remove_all(&Value::Str(base)), Value::Ok(_)));
    }

    #[test]
    fn move_renames_and_keep_content() {
        let dir = temp_dir("move");
        let from = dir.join("from.txt");
        let to = dir.join("to.txt");
        std::fs::write(&from, "moved").unwrap();
        let result = move_path(
            &Value::Str(from.to_string_lossy().to_string()),
            &Value::Str(to.to_string_lossy().to_string()),
        );
        assert!(matches!(result, Value::Ok(_)), "{result:?}");
        assert!(!from.exists(), "源应当消失");
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "moved");
        // 源不存在是 Err
        let missing = move_path(
            &Value::Str(dir.join("nope").to_string_lossy().to_string()),
            &Value::Str(dir.join("nope2").to_string_lossy().to_string()),
        );
        assert!(matches!(missing, Value::Err(_)));
    }

    #[test]
    fn stat_reports_size_and_kind() {
        let dir = temp_dir("stat");
        let file = dir.join("a.bin");
        std::fs::write(&file, b"hello").unwrap();
        let Value::Ok(inner) = stat(&Value::Str(file.to_string_lossy().to_string())) else {
            panic!("stat 应当成功");
        };
        assert_eq!(field_of(&inner, "size"), Value::Int(5));
        assert_eq!(field_of(&inner, "kind"), Value::Str("file".into()));
        assert_eq!(field_of(&inner, "isDirectory"), Value::Bool(false));
        let Value::Ok(dir_entry) = stat(&Value::Str(dir.to_string_lossy().to_string())) else {
            panic!("目录的 stat 应当成功");
        };
        assert_eq!(field_of(&dir_entry, "isDirectory"), Value::Bool(true));
        assert!(matches!(
            field_of(&dir_entry, "modifiedAt"),
            Value::Record { .. }
        ));
        // 不存在是 Err
        let missing = stat(&Value::Str(dir.join("nope").to_string_lossy().to_string()));
        assert!(matches!(missing, Value::Err(_)));
    }

    #[test]
    fn walk_lists_descendants() {
        let dir = temp_dir("walk");
        std::fs::create_dir_all(dir.join("a").join("b")).unwrap();
        std::fs::write(dir.join("top.txt"), "t").unwrap();
        std::fs::write(dir.join("a").join("deep.txt"), "d").unwrap();
        let base = dir.to_string_lossy().to_string();
        let Value::Ok(listed) = walk(&Value::Str(base.clone()), &Value::Null) else {
            panic!("walk 应当成功");
        };
        let items: Vec<String> = listed
            .as_list()
            .map(|items| items.iter().map(|v| v.to_string()).collect())
            .unwrap_or_default();
        assert_eq!(
            items.len(),
            4,
            "后代应当有 top.txt / a / a/b / a/deep.txt: {items:?}"
        );
        assert!(items.iter().any(|p| p.ends_with("deep.txt")), "{items:?}");
        // 深度 1 = 只列直接子项
        let Value::Ok(shallow) = walk(&Value::Str(base), &Value::Int(1)) else {
            panic!("带深度的 walk 应当成功");
        };
        let shallow: Vec<String> = shallow
            .as_list()
            .map(|items| items.iter().map(|v| v.to_string()).collect())
            .unwrap_or_default();
        assert_eq!(shallow.len(), 2, "{shallow:?}");
    }

    #[test]
    fn bytes_roundtrip_and_range_check() {
        let dir = temp_dir("bytes");
        let file = dir.join("b.bin").to_string_lossy().to_string();
        let content = Value::list(vec![Value::Int(104), Value::Int(105)]);
        assert!(matches!(
            write_bytes(&Value::Str(file.clone()), &content),
            Value::Ok(_)
        ));
        let Value::Ok(read_back) = read_bytes(&Value::Str(file.clone())) else {
            panic!("readBytes 应当成功");
        };
        let items: Vec<i128> = read_back
            .as_list()
            .map(|items| {
                items
                    .iter()
                    .map(|v| match v {
                        Value::Int(n) => *n,
                        other => panic!("字节应当是整数: {other:?}"),
                    })
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(items, vec![104, 105]);
        // 越界 / 非整数都必须是 Err
        let bad = Value::list(vec![Value::Int(256)]);
        assert!(matches!(
            write_bytes(&Value::Str(file.clone()), &bad),
            Value::Err(_)
        ));
        let not_int = Value::list(vec![Value::Str("x".into())]);
        assert!(matches!(
            write_bytes(&Value::Str(file), &not_int),
            Value::Err(_)
        ));
    }
}
