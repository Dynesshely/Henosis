//! henosis 的原生时间库：把 `henosis` crate 里的时间实现暴露成 C ABI。
//!
//! 这个 crate 只为「编译器后端把 Rust 标准库内嵌进产物」而存在：
//! 所有语义都直接调用 `henosis::time`（单一事实源），这里只做指针与 ABI 的适配，
//! 导出的函数只使用 POD 类型：64 位整数、调用方提供的缓冲区、状态码。
//!
//! 约定：
//! - 返回 `1` 表示成功、`0` 表示失败；
//! - 失败时把以 NUL 结尾的错误文本写进调用方的 `err` 缓冲区（容量不足时按字符边界截断）；
//! - 不分配、不释放内存，也不跨 FFI 抛 panic。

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
