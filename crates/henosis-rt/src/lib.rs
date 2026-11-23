//! henosis 的原生运行时库：把 `henosis` crate 里的标准库实现暴露成 C ABI。
//!
//! 这个 crate 只为「编译器后端把 Rust 标准库内嵌进产物」而存在：
//! 所有语义都直接调用 `henosis` 的对应模块（单一事实源），这里只做指针与 ABI 的适配。
//!
//! 约定：
//! - 时间 / 正则 / JSON 的"构造"返回 `1` 成功、`0` 失败；
//! - 失败时把以 NUL 结尾的错误文本写进调用方的 `err` 缓冲区（容量不足时按字符边界截断）；
//! - 文本输出统一走"两次调用"协议：`buf` 为空或容量不足时不写入，只返回**所需字节数**
//!   （不含结尾 NUL），调用方据此分配后再次调用；返回负数表示失败；
//! - 不跨 FFI 抛 panic；正则 / JSON 句柄由本库分配，调用方必须用对应的 `rt_*_free` 归还。

use std::os::raw::c_char;

/// 把 `text` 按 UTF-8 写入以 NUL 结尾的缓冲区；超长时按字符边界截断。
fn write_text(buf: *mut u8, cap: usize, text: &str) {
    if buf.is_null() || cap == 0 {
        return;
    }
    let bytes = text.as_bytes();
    let mut len = bytes.len().min(cap - 1);
    while len > 0 && !text.is_char_boundary(len) {
        len -= 1;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, len);
        *buf.add(len) = 0;
    }
}

fn write_error(err: *mut c_char, cap: usize, message: &str) {
    write_text(err as *mut u8, cap, message);
}

/// 从 (ptr, len) 读出 UTF-8 文本；指针为空或不是合法 UTF-8 时返回 None。
unsafe fn text_of<'a>(ptr: *const u8, len: usize) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    std::str::from_utf8(bytes).ok()
}

/// `Time.parse`：解析 ISO-8601，成功时写回毫秒与偏移（分钟）。
#[unsafe(no_mangle)]
pub extern "C" fn rt_time_parse(
    s: *const u8,
    n: usize,
    out_millis: *mut i64,
    out_offset: *mut i64,
    err: *mut c_char,
    err_cap: usize,
) -> i32 {
    if out_millis.is_null() || out_offset.is_null() {
        write_error(err, err_cap, "rt_time_parse: 输出指针为空");
        return 0;
    }
    let Some(text) = (unsafe { text_of(s, n) }) else {
        write_error(err, err_cap, "rt_time_parse: 输入不是合法的 UTF-8");
        return 0;
    };
    match henosis::time::parse_iso(text) {
        Some((millis, offset)) => {
            unsafe {
                *out_millis = millis;
                *out_offset = offset;
            }
            1
        }
        None => {
            write_error(err, err_cap, &format!("无法解析时间: {text}"));
            0
        }
    }
}

/// `Time.now(offset)`：当前时刻（毫秒）与给定偏移。
#[unsafe(no_mangle)]
pub extern "C" fn rt_time_now(offset: i64, out_millis: *mut i64, out_offset: *mut i64) -> i32 {
    if out_millis.is_null() || out_offset.is_null() {
        return 0;
    }
    unsafe {
        *out_millis = henosis::time::now_millis();
        *out_offset = offset;
    }
    1
}

/// `DateTime.toIso / toDate / toTime`：kind 见 `henosis::time::FORMAT_*`。
///
/// 返回写入的字节数（不含 NUL）；缓冲区不足或 kind 非法时返回 -1 且不写入。
#[unsafe(no_mangle)]
pub extern "C" fn rt_time_format(
    unix_millis: i64,
    offset_minutes: i64,
    kind: i32,
    buf: *mut u8,
    cap: usize,
) -> i64 {
    let Some(text) = henosis::time::format_by_code(unix_millis, offset_minutes, kind) else {
        return -1;
    };
    if buf.is_null() || cap == 0 || text.len() + 1 > cap {
        return -1;
    }
    write_text(buf, cap, &text);
    text.len() as i64
}

/// 字段提取：part 见 `henosis::time::PART_*`；非法 part 返回 0（调用方不产生这种编号）。
#[unsafe(no_mangle)]
pub extern "C" fn rt_time_part(unix_millis: i64, offset_minutes: i64, part: i32) -> i64 {
    henosis::time::part_by_code(unix_millis, offset_minutes, part).unwrap_or(0)
}

/// `DateTime.add(Duration)`：毫秒相加，溢出返回 0。
#[unsafe(no_mangle)]
pub extern "C" fn rt_time_add(unix_millis: i64, delta_millis: i64, out_millis: *mut i64) -> i32 {
    if out_millis.is_null() {
        return 0;
    }
    match unix_millis.checked_add(delta_millis) {
        Some(value) => {
            unsafe { *out_millis = value };
            1
        }
        None => 0,
    }
}

/// `DateTime.until(other)`：other - self 的毫秒差。
#[unsafe(no_mangle)]
pub extern "C" fn rt_time_until(self_millis: i64, other_millis: i64, out_millis: *mut i64) -> i32 {
    if out_millis.is_null() {
        return 0;
    }
    match other_millis.checked_sub(self_millis) {
        Some(value) => {
            unsafe { *out_millis = value };
            1
        }
        None => 0,
    }
}

/// `Time.duration(unit, amount)`：unit 见 `henosis::time::DURATION_UNIT_*`。
#[unsafe(no_mangle)]
pub extern "C" fn rt_time_duration(unit: i32, amount: i64, out_millis: *mut i64) -> i32 {
    if out_millis.is_null() {
        return 0;
    }
    match henosis::time::duration_millis_by_code(unit, amount) {
        Some(value) => {
            unsafe { *out_millis = value };
            1
        }
        None => 0,
    }
}

/// 两次调用协议：把 `text` 写进 `buf`；容量不足时只回报所需字节数（不含 NUL）。
unsafe fn write_result_text(buf: *mut u8, cap: usize, text: &str) -> i64 {
    let bytes = text.as_bytes();
    if buf.is_null() || cap < bytes.len() + 1 {
        return bytes.len() as i64;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
        *buf.add(bytes.len()) = 0;
    }
    bytes.len() as i64
}

/// 把不透明句柄还原成 `&T`；空指针返回 None（调用方已保证同类型）。
unsafe fn handle_of<'a, T>(ptr: *mut std::ffi::c_void) -> Option<&'a T> {
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { &*(ptr as *const T) })
    }
}

/* ---- Regex ---- */

/// `Regex.compile`：成功时把编译好的正则写进 `out`（须用 `rt_regex_free` 释放）。
#[unsafe(no_mangle)]
pub extern "C" fn rt_regex_compile(
    pattern: *const u8,
    n: usize,
    out: *mut *mut std::ffi::c_void,
    err: *mut c_char,
    err_cap: usize,
) -> i32 {
    if out.is_null() {
        write_error(err, err_cap, "rt_regex_compile: 输出指针为空");
        return 0;
    }
    let Some(text) = (unsafe { text_of(pattern, n) }) else {
        write_error(err, err_cap, "rt_regex_compile: 模式不是合法的 UTF-8");
        return 0;
    };
    match henosis::regexrt::compile(text) {
        Ok(regex) => {
            unsafe {
                *out = Box::into_raw(Box::new(regex)) as *mut std::ffi::c_void;
            }
            1
        }
        Err(message) => {
            write_error(err, err_cap, &message);
            0
        }
    }
}

/// 释放 `rt_regex_compile` 返回的句柄。
#[unsafe(no_mangle)]
pub extern "C" fn rt_regex_free(regex: *mut std::ffi::c_void) {
    if regex.is_null() {
        return;
    }
    unsafe {
        drop(Box::from_raw(regex as *mut henosis::regexrt::Regex));
    }
}

/// `re.isMatch(text)`：1 命中、0 未命中、-1 失败（空句柄或非法 UTF-8）。
#[unsafe(no_mangle)]
pub extern "C" fn rt_regex_is_match(
    regex: *mut std::ffi::c_void,
    text: *const u8,
    n: usize,
) -> i32 {
    let Some(regex) = (unsafe { handle_of::<henosis::regexrt::Regex>(regex) }) else {
        return -1;
    };
    let Some(text) = (unsafe { text_of(text, n) }) else {
        return -1;
    };
    i32::from(regex.is_match(text))
}

/// `re.findAll(text)` 的匹配个数；-1 表示失败。
#[unsafe(no_mangle)]
pub extern "C" fn rt_regex_find_count(
    regex: *mut std::ffi::c_void,
    text: *const u8,
    n: usize,
) -> i64 {
    let Some(regex) = (unsafe { handle_of::<henosis::regexrt::Regex>(regex) }) else {
        return -1;
    };
    let Some(text) = (unsafe { text_of(text, n) }) else {
        return -1;
    };
    regex.find_all(text).len() as i64
}

/// 第 `index` 个匹配的文本（按出现顺序）；越界或失败返回 -1。
///
/// 每个下标单独重跑一次 `find_iter`，语义与解释器完全一致，代价是 O(index × 文本长度)。
#[unsafe(no_mangle)]
pub extern "C" fn rt_regex_find_at(
    regex: *mut std::ffi::c_void,
    text: *const u8,
    n: usize,
    index: u64,
    buf: *mut u8,
    cap: usize,
) -> i64 {
    let Some(regex) = (unsafe { handle_of::<henosis::regexrt::Regex>(regex) }) else {
        return -1;
    };
    let Some(text) = (unsafe { text_of(text, n) }) else {
        return -1;
    };
    match regex.find_all(text).get(index as usize) {
        Some(found) => unsafe { write_result_text(buf, cap, found) },
        None => -1,
    }
}

/// `re.split(text)` 的片段个数；-1 表示失败。
#[unsafe(no_mangle)]
pub extern "C" fn rt_regex_split_count(
    regex: *mut std::ffi::c_void,
    text: *const u8,
    n: usize,
) -> i64 {
    let Some(regex) = (unsafe { handle_of::<henosis::regexrt::Regex>(regex) }) else {
        return -1;
    };
    let Some(text) = (unsafe { text_of(text, n) }) else {
        return -1;
    };
    regex.split(text).len() as i64
}

/// 第 `index` 个切分片段；越界或失败返回 -1。
#[unsafe(no_mangle)]
pub extern "C" fn rt_regex_split_at(
    regex: *mut std::ffi::c_void,
    text: *const u8,
    n: usize,
    index: u64,
    buf: *mut u8,
    cap: usize,
) -> i64 {
    let Some(regex) = (unsafe { handle_of::<henosis::regexrt::Regex>(regex) }) else {
        return -1;
    };
    let Some(text) = (unsafe { text_of(text, n) }) else {
        return -1;
    };
    match regex.split(text).get(index as usize) {
        Some(piece) => unsafe { write_result_text(buf, cap, piece) },
        None => -1,
    }
}

/// `re.replace(text, with)`：`with` 支持 `$1` / `${name}` 反向引用。
#[unsafe(no_mangle)]
pub extern "C" fn rt_regex_replace(
    regex: *mut std::ffi::c_void,
    text: *const u8,
    n: usize,
    with: *const u8,
    with_n: usize,
    buf: *mut u8,
    cap: usize,
) -> i64 {
    let Some(regex) = (unsafe { handle_of::<henosis::regexrt::Regex>(regex) }) else {
        return -1;
    };
    let Some(text) = (unsafe { text_of(text, n) }) else {
        return -1;
    };
    let Some(with) = (unsafe { text_of(with, with_n) }) else {
        return -1;
    };
    let replaced = regex.replace_all(text, with);
    unsafe { write_result_text(buf, cap, &replaced) }
}

/* ---- JSON ---- */

/// `Json.parse`：成功时把 `Value` 写进 `out`（须用 `rt_json_free` 释放）。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_parse(
    text: *const u8,
    n: usize,
    out: *mut *mut std::ffi::c_void,
    err: *mut c_char,
    err_cap: usize,
) -> i32 {
    if out.is_null() {
        write_error(err, err_cap, "rt_json_parse: 输出指针为空");
        return 0;
    }
    let Some(text) = (unsafe { text_of(text, n) }) else {
        write_error(err, err_cap, "rt_json_parse: 输入不是合法的 UTF-8");
        return 0;
    };
    match henosis::json::value_from_text(text) {
        Ok(value) => {
            unsafe {
                *out = Box::into_raw(Box::new(value)) as *mut std::ffi::c_void;
            }
            1
        }
        Err(message) => {
            write_error(err, err_cap, &message);
            0
        }
    }
}

/// 释放 `rt_json_parse` 返回的句柄。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_free(value: *mut std::ffi::c_void) {
    if value.is_null() {
        return;
    }
    unsafe {
        drop(Box::from_raw(value as *mut henosis::value::Value));
    }
}

/// `Json.stringify`：把句柄序列化成 JSON 文本（走两次调用协议）。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_stringify(
    value: *mut std::ffi::c_void,
    buf: *mut u8,
    cap: usize,
) -> i64 {
    let Some(value) = (unsafe { handle_of::<henosis::value::Value>(value) }) else {
        return -1;
    };
    match henosis::json::value_to_text(value) {
        Ok(text) => unsafe { write_result_text(buf, cap, &text) },
        Err(_) => -1,
    }
}

/// 句柄的 `Value::Display` 文本：`print(Json.parse(...))` 与解释器逐字节一致（走两次调用协议）。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_display(
    value: *mut std::ffi::c_void,
    buf: *mut u8,
    cap: usize,
) -> i64 {
    let Some(value) = (unsafe { handle_of::<henosis::value::Value>(value) }) else {
        return -1;
    };
    let text = value.to_string();
    unsafe { write_result_text(buf, cap, &text) }
}
