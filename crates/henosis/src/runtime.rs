//! 四个原生后端产物共用的 C 运行时前缀。
//!
//! 这些常量原本长在 `cbackend.rs` 里（旧 C 直译的实现文件）。退役旧直译的第一步
//! 就是把它们搬出来：`ir_to_c` / `ir_to_llvm` 都要用同一份前缀，前缀不该跟着
//! 一个即将删除的模块一起消失。
//!
//! 搬运是**逐字节照抄**，没有任何语义改动；`cbackend.rs` 保留同名转发函数，
//! 调用点（`ir_to_c.rs` 的 `finish`、`cbackend.rs` 自己）暂时都不用改。
//!
//! 三个函数的取用时机（与旧路径同口径，决定产物大小与是否被迫链接 `henosis-rt`）：
//!
//! | 函数 | 何时内嵌 |
//! |---|---|
//! | [`runtime_prelude`] | 永远（生成物的公共头部） |
//! | [`time_prelude`] | 只有程序用到 `Time` / `DateTime` / `Duration` |
//! | [`native_runtime`] | 只有程序用到 `Regex` / `Json` / `Fs` 等原生模块 |

const RUNTIME: &str = include_str!("cbackend_runtime.c");

/// 生成的 C 文件共用的运行时前缀（`ir_to_c` 也要用它，保证两条路径产物同形）。
pub fn runtime_prelude() -> &'static str {
    RUNTIME
}

/// 时间库前缀：只有用到 `Time` / `DateTime` / `Duration` 时才内嵌（旧路径同口径）。
pub fn time_prelude() -> &'static str {
    TIME_PRELUDE
}

/// 原生后端运行时（Regex / Json / Fs 等），按需内嵌。
pub fn native_runtime() -> &'static str {
    NATIVE_RUNTIME
}

/// Regex / JSON 的 C 适配层：只在程序用到它们时内嵌（其中的 helper 引用了
/// `rt_regex_*` / `rt_json_*`，常驻会让所有程序都被迫链接 henosis-rt）。
const NATIVE_RUNTIME: &str = include_str!("cbackend_native.c");

/// 只有在程序用到 `Time` 时才拼进产物：里面的 helper 引用了 `rt_time_*`，
/// 若常驻 `cbackend_runtime.c`，任何不用 Time 的程序也会被迫链接 henosis-rt。
const TIME_PRELUDE: &str = r#"
/* ---- 原生时间库（henosis-rt）---- */
typedef long long hi_duration;
typedef struct { hi_int unix_millis; hi_int offset_minutes; } hi_datetime;
typedef struct { int is_err; hi_datetime value; const char *error; } hi_dt_result;

extern int rt_time_parse(const unsigned char *s, size_t n, long long *out_millis, long long *out_offset, char *err, size_t err_cap);
extern int rt_time_now(long long offset, long long *out_millis, long long *out_offset);
extern long long rt_time_format(long long millis, long long offset, int kind, unsigned char *buf, size_t cap);
extern long long rt_time_part(long long millis, long long offset, int part);
extern int rt_time_add(long long millis, long long delta, long long *out);
extern int rt_time_until(long long millis, long long other, long long *out);
extern int rt_time_duration(int unit, long long amount, long long *out);
extern long long rt_time_format_pattern(long long millis, long long offset, const unsigned char *pattern, size_t pattern_len, unsigned char *buf, size_t cap);
extern int rt_time_truncate(long long millis, long long offset, int unit, long long *out);
extern int rt_time_zone_offset(const unsigned char *s, size_t n, long long *out_minutes, char *err, size_t err_cap);
extern long long rt_time_zone_text(long long offset_minutes, unsigned char *buf, size_t cap);
extern int rt_time_duration_of(long long days, long long hours, long long minutes, long long seconds, long long *out);
extern int rt_time_parse_duration(const unsigned char *s, size_t n, long long *out_millis, char *err, size_t err_cap);
extern int rt_time_duration_to(long long millis, int unit, long long *out);

static void hi_time_fail(const char *message) {
    fprintf(stderr, "运行时错误: %s\n", message ? message : "未知错误");
    exit(1);
}

/* 错误文本池：Err 载荷的生命周期跨语句（switch 分支里取出来的文本可能被存进变量、
 * 与后一次 parse 的错误文本并存），所以每个 parse 必须拿一块独立缓冲。
 *
 * 早前只有 4 槽且按 % 4 轮转：一个函数里出现第 5、6 次 parse 时，后来的错误文本会
 * 覆盖前面的——用户拿到的是**别人那条错误信息**，而且不报错、看起来正常。
 * 现在改成 128 槽（与 hi_fmt_pool 同量级）；仍然有限，因此**耗尽时必须显式报错**，
 * 绝不静默返回别人的文本。 */
#define HI_TIME_ERR_SLOTS 128
static char hi_time_err_pool[HI_TIME_ERR_SLOTS][256];
static int hi_time_err_next = 0;
static char *hi_time_err_slot(void) {
    char *slot = hi_time_err_pool[hi_time_err_next % HI_TIME_ERR_SLOTS];
    hi_time_err_next = (hi_time_err_next + 1) % HI_TIME_ERR_SLOTS;
    slot[0] = '\0';
    return slot;
}

static hi_dt_result hi_time_parse(const char *text) {
    hi_dt_result result;
    char *error = hi_time_err_slot();
    result.is_err = !rt_time_parse((const unsigned char *)text, strlen(text),
                                   &result.value.unix_millis, &result.value.offset_minutes,
                                   error, 256);
    if (result.is_err) {
        result.value.unix_millis = 0;
        result.value.offset_minutes = 0;
    }
    result.error = error;
    return result;
}

static hi_datetime hi_time_from_unix(hi_int seconds) {
    hi_datetime value;
    value.unix_millis = hi_time_unix_millis(seconds);
    value.offset_minutes = 0;
    return value;
}

static hi_datetime hi_time_now(hi_int offset_minutes) {
    hi_datetime value;
    value.unix_millis = 0;
    value.offset_minutes = offset_minutes;
    if (!rt_time_now(offset_minutes, &value.unix_millis, &value.offset_minutes)) {
        hi_time_fail("Time.now 失败");
    }
    return value;
}

static hi_duration hi_time_duration(int unit, hi_int amount) {
    hi_int millis = 0;
    if (!rt_time_duration(unit, amount, &millis)) {
        hi_time_fail("Time.duration 只接受 ms/s/m/h/d");
    }
    return millis;
}

static hi_datetime hi_time_add(hi_datetime value, hi_duration delta) {
    hi_int millis = 0;
    if (!rt_time_add(value.unix_millis, delta, &millis)) {
        hi_time_fail("DateTime.add 溢出");
    }
    value.unix_millis = millis;
    return value;
}

static hi_duration hi_time_until(hi_datetime a, hi_datetime b) {
    hi_int delta = 0;
    if (!rt_time_until(a.unix_millis, b.unix_millis, &delta)) {
        hi_time_fail("DateTime.until 溢出");
    }
    return delta;
}

static hi_datetime hi_time_in_zone(hi_datetime value, hi_int offset_minutes) {
    value.offset_minutes = offset_minutes;
    return value;
}

static hi_int hi_time_part(hi_datetime value, int part) {
    return (hi_int)rt_time_part(value.unix_millis, value.offset_minutes, part);
}

static const char *hi_time_format(hi_datetime value, int kind) {
    static char pool[8][64];
    static int next = 0;
    char *slot = pool[next % 8];
    next++;
    if (rt_time_format(value.unix_millis, value.offset_minutes, kind, (unsigned char *)slot, sizeof(pool[0])) < 0) {
        hi_time_fail("时间格式化失败");
    }
    return slot;
}

/* value.format(pattern)：程序里给出的 pattern 文本，经 rt_time_format_pattern
 * 回到 henosis::strfmt（记号映射的唯一实现）。缓冲区按 256 字节取，
 * 短于 pattern 的可能性极低，超出时 runtime 侧返回 -1 并明确失败。 */
static const char *hi_time_format_pattern(hi_datetime value, const char *pattern) {
    static char pool[8][256];
    static int next = 0;
    char *slot = pool[next % 8];
    next++;
    if (rt_time_format_pattern(value.unix_millis, value.offset_minutes,
                               (const unsigned char *)pattern, strlen(pattern),
                               (unsigned char *)slot, sizeof(pool[0])) < 0) {
        hi_time_fail("时间格式化失败");
    }
    return slot;
}

/* t.truncate(.unit)：保留偏移，只把本地时间落到单位边界 */
static hi_datetime hi_time_truncate(hi_datetime value, int unit) {
    hi_int millis = 0;
    if (!rt_time_truncate(value.unix_millis, value.offset_minutes, unit, &millis)) {
        hi_time_fail("DateTime.truncate 失败");
    }
    value.unix_millis = millis;
    return value;
}

/* t.at(zone)：换呈现偏移，瞬时不变。
 * 原生后端只支持固定偏移（"+08:00" / "UTC"）：IANA 名在这里**明确失败**，
 * 文案由 henosis::time 给（见 time.md「原生后端边界」），不会静默当成 UTC。 */
static hi_datetime hi_time_at(hi_datetime value, const char *zone) {
    hi_int minutes = 0;
    char error[256];
    error[0] = '\0';
    if (!rt_time_zone_offset((const unsigned char *)zone, strlen(zone), &minutes, error, sizeof error)) {
        hi_time_fail(error);
    }
    value.offset_minutes = minutes;
    return value;
}

/* t.zone：固定偏移构造的 DateTime 没有名字，返回偏移文本（"UTC" / "+08:00"） */
static const char *hi_time_zone_name(hi_datetime value) {
    static char pool[8][16];
    static int next = 0;
    char *slot = pool[next % 8];
    next++;
    if (rt_time_zone_text(value.offset_minutes, (unsigned char *)slot, sizeof(pool[0])) < 0) {
        hi_time_fail("DateTime.zone 失败");
    }
    return slot;
}

/* t.unix：整秒（属性，不带括号） */
static hi_int hi_time_unix_seconds(hi_datetime value) {
    return value.unix_millis >= 0
        ? value.unix_millis / 1000
        : -(((-value.unix_millis) + 999) / 1000);
}

static hi_duration hi_duration_of(hi_int days, hi_int hours, hi_int minutes, hi_int seconds) {
    hi_int millis = 0;
    if (!rt_time_duration_of(days, hours, minutes, seconds, &millis)) {
        hi_time_fail("Duration.of 溢出");
    }
    return millis;
}

/* Duration.parse：Ok 走 ms 载荷、Err 走错误文本，形状与 hi_result 完全一致
 * （is_err / 载荷 / 错误文本 / 记录槽），因此 switch 与打印都复用既有规则。 */
static hi_result hi_duration_parse(const char *text) {
    hi_result result;
    result.value = 0;
    result.obj = 0;
    char *error = hi_time_err_slot();
    result.is_err = !rt_time_parse_duration((const unsigned char *)text, strlen(text),
                                            &result.value, error, 256);
    if (result.is_err) {
        result.value = 0;
    }
    result.error = error;
    return result;
}

/* d.to(.unit)：向零截断到整数单位 */
static hi_int hi_duration_to(hi_duration value, int unit) {
    hi_int out = 0;
    if (!rt_time_duration_to(value, unit, &out)) {
        hi_time_fail("Duration.to 失败");
    }
    return out;
}

static const char *hi_time_iso(hi_datetime value) { return hi_time_format(value, 0); }
/* toIso(zulu: true)：UTC 写 Z（FORMAT_ISO_Z = 3） */
static const char *hi_time_iso_mode(hi_datetime value, int zulu) {
    return hi_time_format(value, zulu ? 3 : 0);
}
static const char *hi_time_date(hi_datetime value) { return hi_time_format(value, 1); }
static const char *hi_time_time(hi_datetime value) { return hi_time_format(value, 2); }
"#;
