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

/// `value.format(pattern)`：CLDR / .NET 记号的格式化，语义就是 `henosis::strfmt::format_pattern`。
///
/// 返回写入的字节数（不含 NUL）；缓冲区不足或格式化失败时返回 -1。
#[unsafe(no_mangle)]
pub extern "C" fn rt_time_format_pattern(
    unix_millis: i64,
    offset_minutes: i64,
    pattern: *const u8,
    pattern_len: usize,
    buf: *mut u8,
    cap: usize,
) -> i64 {
    let Some(pattern) = (unsafe { text_of(pattern, pattern_len) }) else {
        write_error(
            std::ptr::null_mut(),
            0,
            "rt_time_format_pattern: pattern 不是合法的 UTF-8",
        );
        return -1;
    };
    let Ok(text) = henosis::strfmt::format_pattern(unix_millis, offset_minutes, pattern) else {
        return -1;
    };
    if buf.is_null() || cap == 0 || text.len() + 1 > cap {
        return -1;
    }
    write_text(buf, cap, &text);
    text.len() as i64
}

/// `DateTime.at(zone)` 的**固定偏移**形式：`+08:00` / `+0800` / `+08` / `UTC` / `Z`。
///
/// 原生后端只支持固定偏移（见 time.md「原生后端边界」）：IANA 名返回 0 并写下明确错误，
/// 调用方据此报错——**不会**静默当成 UTC。错误文案由 `henosis::time` 给，
/// 认不出的名字与解释器逐字节一致。
#[unsafe(no_mangle)]
pub extern "C" fn rt_time_zone_offset(s: *const u8, n: usize, out_minutes: *mut i64, err: *mut c_char, err_cap: usize) -> i32 {
    if out_minutes.is_null() {
        write_error(err, err_cap, "rt_time_zone_offset: 输出指针为空");
        return 0;
    }
    let Some(text) = (unsafe { text_of(s, n) }) else {
        write_error(err, err_cap, "rt_time_zone_offset: 输入不是合法的 UTF-8");
        return 0;
    };
    match henosis::time::parse_offset_zone(text) {
        Some(offset) => {
            unsafe { *out_minutes = offset };
            1
        }
        None => {
            write_error(err, err_cap, &henosis::time::native_zone_error_message(text));
            0
        }
    }
}

/// 同上，但**失败即终止**（LLVM 后端用）：打印与 C 侧 `hi_time_fail` 相同的
/// "运行时错误: …" 后 exit(1)，绝不把失败退回成 0 分钟（那等于静默当成 UTC）。
#[unsafe(no_mangle)]
pub extern "C" fn rt_time_zone_offset_or_fail(s: *const u8, n: usize) -> i64 {
    let message = match unsafe { text_of(s, n) } {
        Some(text) => match henosis::time::parse_offset_zone(text) {
            Some(offset) => return offset,
            None => henosis::time::native_zone_error_message(text),
        },
        None => "rt_time_zone_offset_or_fail: 输入不是合法的 UTF-8".to_string(),
    };
    eprintln!("运行时错误: {message}");
    std::process::exit(1);
}

/// `t.zone` 的偏移文本：`"UTC"` / `"±HH:MM"`（固定偏移构造的 DateTime 没有名字）。
///
/// 与 `rt_time_format` 同一套"两次调用"协议：返回所需字节数，容量不足时不写入。
#[unsafe(no_mangle)]
pub extern "C" fn rt_time_zone_text(offset_minutes: i64, buf: *mut u8, cap: usize) -> i64 {
    let text = henosis::time::zone_text(offset_minutes);
    if buf.is_null() || cap == 0 || text.len() + 1 > cap {
        return text.len() as i64;
    }
    write_text(buf, cap, &text);
    text.len() as i64
}

/// `t.unix`：自 epoch 的整秒（负值向负无穷取整，与解释器 `time::unix_seconds` 同一实现）。
///
/// C 侧的 `hi_time_unix_seconds` 是内联在 `runtime.rs` 的时间前导里的；
/// LLVM 侧没有那段前导，所以走一个 `extern "C"` 入口——**两边回到同一个函数**，
/// 语义不会分叉。
#[unsafe(no_mangle)]
pub extern "C" fn rt_time_unix_seconds(unix_millis: i64) -> i64 {
    henosis::time::unix_seconds(unix_millis)
}

/// `DateTime.truncate(.unit)`：unit 见 `henosis::time::TRUNCATE_*`，返回毫秒。
///
/// 非法单位返回 -1（调用方不产生这种编号，但保持失败可观测，不静默回绕）。
#[unsafe(no_mangle)]
pub extern "C" fn rt_time_truncate(
    unix_millis: i64,
    offset_minutes: i64,
    unit: i32,
    out_millis: *mut i64,
) -> i32 {
    if out_millis.is_null() {
        return 0;
    }
    match henosis::time::truncate_millis(unix_millis, offset_minutes, unit) {
        Some(value) => {
            unsafe { *out_millis = value };
            1
        }
        None => 0,
    }
}

/// `Duration.of(days:hours:minutes:seconds:)`：溢出返回 0（与 `now` / `add` 同一口径）。
#[unsafe(no_mangle)]
pub extern "C" fn rt_time_duration_of(
    days: i64,
    hours: i64,
    minutes: i64,
    seconds: i64,
    out_millis: *mut i64,
) -> i32 {
    if out_millis.is_null() {
        return 0;
    }
    match henosis::time::duration_of(days, hours, minutes, seconds) {
        Some(value) => {
            unsafe { *out_millis = value };
            1
        }
        None => 0,
    }
}

/// `Duration.parse`：失败时把 `henosis::time::parse_iso_duration` 的错误文案写进 `err`
/// （与 `rt_time_parse` 同一种报错形状，Err 载荷因此与解释器逐字节一致）。
#[unsafe(no_mangle)]
pub extern "C" fn rt_time_parse_duration(
    s: *const u8,
    n: usize,
    out_millis: *mut i64,
    err: *mut c_char,
    err_cap: usize,
) -> i32 {
    if out_millis.is_null() {
        write_error(err, err_cap, "rt_time_parse_duration: 输出指针为空");
        return 0;
    }
    let Some(text) = (unsafe { text_of(s, n) }) else {
        write_error(err, err_cap, "rt_time_parse_duration: 输入不是合法的 UTF-8");
        return 0;
    };
    match henosis::time::parse_iso_duration(text) {
        Ok(value) => {
            unsafe { *out_millis = value };
            1
        }
        Err(message) => {
            write_error(err, err_cap, &message);
            0
        }
    }
}

/// `d.to(.unit)`：向零截断到整数单位；非法单位返回 0。
#[unsafe(no_mangle)]
pub extern "C" fn rt_time_duration_to(millis: i64, unit: i32, out: *mut i64) -> i32 {
    if out.is_null() {
        return 0;
    }
    match henosis::time::duration_to_unit(millis, unit) {
        Some(value) => {
            unsafe { *out = value };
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

/* ---- JSON ----
 *
 * 句柄内部是 `Box<henosis::json::Json>`：后端只持有不透明指针，语义全部来自
 * `henosis::json`（解释器与原生后端共用的唯一事实源）。
 *
 * 构建 API（`rt_json_new_*` / `rt_json_*_set`）服务于 `Json.of` / `Json.serialize`：
 * 每次 set 都会把子节点**深拷贝**进父节点，因此各句柄互相独立、可以各自释放。
 */

unsafe fn json_ref<'a>(value: *mut std::ffi::c_void) -> Option<&'a henosis::json::Json> {
    unsafe { handle_of::<henosis::json::Json>(value) }
}

unsafe fn json_mut<'a>(value: *mut std::ffi::c_void) -> Option<&'a mut henosis::json::Json> {
    if value.is_null() {
        None
    } else {
        Some(unsafe { &mut *(value as *mut henosis::json::Json) })
    }
}

/// `Json.parse`：成功时把 `Json` 树写进 `out`（须用 `rt_json_free` 释放）。
///
/// 失败时同时写回错误说明、路径（"" 表示根）与字符位置，供 `e.path` / `e.position`。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_parse(
    text: *const u8,
    n: usize,
    out: *mut *mut std::ffi::c_void,
    err: *mut c_char,
    err_cap: usize,
    path: *mut u8,
    path_cap: usize,
    position: *mut i64,
    has_position: *mut i32,
) -> i32 {
    if out.is_null() {
        write_error(err, err_cap, "rt_json_parse: 输出指针为空");
        return 0;
    }
    let Some(text) = (unsafe { text_of(text, n) }) else {
        write_error(err, err_cap, "rt_json_parse: 输入不是合法的 UTF-8");
        return 0;
    };
    match henosis::json::parse_strict(text) {
        Ok(json) => {
            unsafe {
                *out = Box::into_raw(Box::new(json)) as *mut std::ffi::c_void;
            }
            1
        }
        Err(error) => {
            let info = henosis::json::JsonErrorInfo::parse(error.position, error.message);
            write_error(err, err_cap, &info.message);
            if !path.is_null() && path_cap > 0 {
                write_text(path, path_cap, &info.path);
            }
            if !position.is_null() {
                unsafe {
                    *position = info.position.unwrap_or(0) as i64;
                }
            }
            if !has_position.is_null() {
                unsafe {
                    *has_position = i32::from(info.position.is_some());
                }
            }
            0
        }
    }
}

/// 释放 JSON 句柄。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_free(value: *mut std::ffi::c_void) {
    if value.is_null() {
        return;
    }
    unsafe {
        drop(Box::from_raw(value as *mut henosis::json::Json));
    }
}

/// `Json.stringify` / `Json.serialize(v, indent: 0)`：紧凑 JSON 文本。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_stringify(
    value: *mut std::ffi::c_void,
    buf: *mut u8,
    cap: usize,
) -> i64 {
    let Some(value) = (unsafe { json_ref(value) }) else {
        return -1;
    };
    let text = henosis::json::render(value);
    unsafe { write_result_text(buf, cap, &text) }
}

/// `Json.serialize(v, indent: n)`：n 为每层空格数（0 与紧凑一致）。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_stringify_indent(
    value: *mut std::ffi::c_void,
    indent: i64,
    buf: *mut u8,
    cap: usize,
) -> i64 {
    let Some(value) = (unsafe { json_ref(value) }) else {
        return -1;
    };
    let indent = usize::try_from(indent).unwrap_or(0);
    let text = henosis::json::render_indented(value, indent);
    unsafe { write_result_text(buf, cap, &text) }
}

/// 句柄的人读文本：`print(Json 值)` 与解释器 `Value::Display` 逐字节一致。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_display(
    value: *mut std::ffi::c_void,
    buf: *mut u8,
    cap: usize,
) -> i64 {
    let Some(value) = (unsafe { json_ref(value) }) else {
        return -1;
    };
    let text = henosis::json::display(value);
    unsafe { write_result_text(buf, cap, &text) }
}

/// `switch` 解构用的种类编号（见 `henosis::json::KIND_*`）。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_kind(value: *mut std::ffi::c_void) -> i64 {
    match unsafe { json_ref(value) } {
        Some(value) => henosis::json::kind(value),
        None => 0,
    }
}

/// `j.length`：数组 / 对象的元素数，其余为 0。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_length(value: *mut std::ffi::c_void) -> i64 {
    match unsafe { json_ref(value) } {
        Some(value) => henosis::json::length(value) as i64,
        None => 0,
    }
}

/// `Json.equal(a, b)`：深比较，对象键顺序不参与。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_equal(a: *mut std::ffi::c_void, b: *mut std::ffi::c_void) -> i32 {
    match (unsafe { json_ref(a) }, unsafe { json_ref(b) }) {
        (Some(a), Some(b)) => i32::from(henosis::json::equal(a, b)),
        _ => 0,
    }
}

/// `j.at(path)`：命中时返回**新句柄**（调用方登记并释放），否则返回空指针。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_at(
    value: *mut std::ffi::c_void,
    path: *const u8,
    n: usize,
) -> *mut std::ffi::c_void {
    let Some(value) = (unsafe { json_ref(value) }) else {
        return std::ptr::null_mut();
    };
    let Some(path) = (unsafe { text_of(path, n) }) else {
        return std::ptr::null_mut();
    };
    match henosis::json::pointer(value, path) {
        Some(found) => Box::into_raw(Box::new(found.clone())) as *mut std::ffi::c_void,
        None => std::ptr::null_mut(),
    }
}

/// 深拷贝一个 JSON 句柄（把 `Json` 值嵌进正在构建的树时用）。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_clone(value: *mut std::ffi::c_void) -> *mut std::ffi::c_void {
    match unsafe { json_ref(value) } {
        Some(value) => Box::into_raw(Box::new(value.clone())) as *mut std::ffi::c_void,
        None => Box::into_raw(Box::new(henosis::json::Json::Null)) as *mut std::ffi::c_void,
    }
}

/// 构建一个 JSON null 节点。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_new_null() -> *mut std::ffi::c_void {
    Box::into_raw(Box::new(henosis::json::Json::Null)) as *mut std::ffi::c_void
}

/// 构建一个 JSON 布尔节点。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_new_bool(value: i32) -> *mut std::ffi::c_void {
    Box::into_raw(Box::new(henosis::json::Json::Bool(value != 0))) as *mut std::ffi::c_void
}

/// 构建一个 JSON 数字节点（整数形态）。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_new_int(value: i64) -> *mut std::ffi::c_void {
    Box::into_raw(Box::new(henosis::json::Json::Num(value as f64))) as *mut std::ffi::c_void
}

/// 构建一个 JSON 数字节点（浮点形态）。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_new_float(value: f64) -> *mut std::ffi::c_void {
    Box::into_raw(Box::new(henosis::json::Json::Num(value))) as *mut std::ffi::c_void
}

/// 构建一个 JSON 字符串节点。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_new_str(
    text: *const u8,
    n: usize,
) -> *mut std::ffi::c_void {
    let text = unsafe { text_of(text, n) }.unwrap_or_default().to_string();
    Box::into_raw(Box::new(henosis::json::Json::Str(text))) as *mut std::ffi::c_void
}

/// 构建一个长度已知的 JSON 数组（元素先按 null 占位）。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_new_array(len: i64) -> *mut std::ffi::c_void {
    let len = usize::try_from(len).unwrap_or(0);
    Box::into_raw(Box::new(henosis::json::Json::Arr(vec![
        henosis::json::Json::Null;
        len
    ]))) as *mut std::ffi::c_void
}

/// 构建一个长度已知的 JSON 对象（键先占位为空串）。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_new_object(len: i64) -> *mut std::ffi::c_void {
    let len = usize::try_from(len).unwrap_or(0);
    Box::into_raw(Box::new(henosis::json::Json::Obj(vec![
        (String::new(), henosis::json::Json::Null);
        len
    ]))) as *mut std::ffi::c_void
}

/// 设置数组的第 `index` 个元素（深拷贝子节点）。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_array_set(
    target: *mut std::ffi::c_void,
    index: i64,
    child: *mut std::ffi::c_void,
) {
    let Some(henosis::json::Json::Arr(items)) = (unsafe { json_mut(target) }) else {
        return;
    };
    let index = usize::try_from(index).unwrap_or(usize::MAX);
    if index >= items.len() {
        return;
    }
    let child = unsafe { json_ref(child) }.cloned().unwrap_or(henosis::json::Json::Null);
    items[index] = child;
}

/// 设置对象的第 `index` 个键值（深拷贝子节点）。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_object_set(
    target: *mut std::ffi::c_void,
    index: i64,
    key: *const u8,
    key_n: usize,
    child: *mut std::ffi::c_void,
) {
    let Some(henosis::json::Json::Obj(items)) = (unsafe { json_mut(target) }) else {
        return;
    };
    let index = usize::try_from(index).unwrap_or(usize::MAX);
    if index >= items.len() {
        return;
    }
    let key = unsafe { text_of(key, key_n) }.unwrap_or_default().to_string();
    let child = unsafe { json_ref(child) }.cloned().unwrap_or(henosis::json::Json::Null);
    items[index] = (key, child);
}

/// `JsonBool(b)` 的载荷。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_bool_value(value: *mut std::ffi::c_void) -> i32 {
    match unsafe { json_ref(value) } {
        Some(henosis::json::Json::Bool(b)) => i32::from(*b),
        _ => 0,
    }
}

/// `JsonNumber(n)` 的载荷（整数形态）。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_int_value(value: *mut std::ffi::c_void) -> i64 {
    match unsafe { json_ref(value) } {
        Some(henosis::json::Json::Num(n)) => *n as i64,
        _ => 0,
    }
}

/// `JsonNumber(n)` 的载荷（Decimal 形态）。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_float_value(value: *mut std::ffi::c_void) -> f64 {
    match unsafe { json_ref(value) } {
        Some(henosis::json::Json::Num(n)) => *n,
        _ => 0.0,
    }
}

/// `JsonString(s)` 的载荷（走两次调用协议）。
#[unsafe(no_mangle)]
pub extern "C" fn rt_json_str_value(
    value: *mut std::ffi::c_void,
    buf: *mut u8,
    cap: usize,
) -> i64 {
    match unsafe { json_ref(value) } {
        Some(henosis::json::Json::Str(text)) => unsafe { write_result_text(buf, cap, text) },
        _ => -1,
    }
}
