//! C 后端：把语法树翻译成自包含的 C 源码（见 docs/decisions/0016-c-backend.md）。
//!
//! 原则：不支持的构造**直接报错**，绝不生成错误的 C。

use crate::check::CallTyper;
use crate::overload::Overloads;
use crate::parser::{Node, NodeKind};
use std::collections::HashSet;

/// Result<T, E> 在 C 侧的载荷形状：T 是记录名，E 是不是 JsonError。
///
/// 记录载荷走 hi_result.obj（Ok 指向记录实例，Err 指向 hi_json_error），
/// 与标量 Result 共用同一个结构体，靠静态类型区分。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ResultShape {
    pub ok: String,
    pub err_json: bool,
}

pub struct Backend<'a> {
    src: &'a str,
    tokens: &'a [crate::lexer::Token],
    /// 顶层函数的声明表：重载时定义与调用点都用 mangling 后的名字
    overloads: Overloads,
    /// 实参静态类型推导（与 check 同一套规则）
    typer: CallTyper,
    indent: usize,
    temp: usize,
    ints: HashSet<String>,
    /// 布尔变量名集合。
    ///
    /// Boolean 的 C 类型是 `int`，整数是 `hi_int`——两者在产物里**不能共用一个集合**：
    /// 共用的后果是「表达式位置输出 true、变量位置输出 1」（见 0034 §6.1 第五例）。
    /// 这里与 `llvm.rs` 的 `bool_vars` 同构：写侧（声明 / 形参 / 字段 / switch 绑定）
    /// 与读侧（expr_ctype 的 Name 分支 → printer_for）查同一份登记。
    bools: HashSet<String>,
    floats: HashSet<String>,
    strings: HashSet<String>,
    fns: HashSet<String>,
    variants: Vec<String>,
    union_types: HashSet<String>,
    fn_returns: std::collections::HashMap<String, String>,
    /// 记录名 → [(字段名, C 类型)]
    records: std::collections::HashMap<String, Vec<(String, String)>>,
    /// 变量名 → 记录名
    record_vars: std::collections::HashMap<String, String>,
    /// 类名 → [(字段名, C 类型)]
    classes: std::collections::HashMap<String, Vec<(String, String)>>,
    /// (类名, 方法名) → C 返回类型
    method_returns: std::collections::HashMap<(String, String), String>,
    /// 记录名 → extend 加上的方法
    extend_methods: std::collections::HashMap<String, Vec<(String, Node)>>,
    /// 还没分派到具体类型的 extend：(目标类型名, [(方法名, 节点)])，按源码顺序。
    ///
    /// extend 与类型声明的先后次序不固定（可以写在类型之后），所以收集阶段只攒着，
    /// 等所有类型都登记完再分派：目标是类就并进 `class_methods`（实例方法），
    /// 目标是记录才进 `extend_methods`（`hi_ext_` 系列）。
    pending_extends: Vec<(String, Vec<(String, Node)>)>,
    /// 接口名 → [(方法名, 节点)]
    interfaces: std::collections::HashMap<String, Vec<(String, Node)>>,
    /// 类名 → 实现的接口名
    class_implements: std::collections::HashMap<String, Vec<String>>,
    /// 类名 → [(方法名, 节点)]
    class_methods: std::collections::HashMap<String, Vec<(String, Node)>>,
    /// 变量名 → 类名
    class_vars: std::collections::HashMap<String, String>,
    /// 变量名 → 是整数列表
    lists: HashSet<String>,
    /// 变量名 → 是字符串列表
    str_lists: HashSet<String>,
    /// 变量名 → 是字符串键的映射
    maps: HashSet<String>,
    /// 变量名 → Map 的值类型（C 表示）；键固定 const char*（见 map.md 的键限制）
    map_values: std::collections::HashMap<String, String>,
    /// 变量名 → MapEntry 列表（hi_entries）的值类型
    entry_values: std::collections::HashMap<String, String>,
    /// 函数名 → 返回的 Map 的值类型
    fn_map_values: std::collections::HashMap<String, String>,
    /// 值打印器：V 的 C 类型 → 已生成的函数名（每个 V 只生成一份）
    val_printers: std::collections::HashMap<String, String>,
    /// 已生成的值打印器定义（拼在 main 之前）
    val_printer_defs: Vec<String>,
    /// 值打印器（`hi_valprint_N`）的 C 原型。
    ///
    /// 与闭包原型是**同一条缺陷的第三例**：定义排在所有函数之后，而调用点可以
    /// 出现在函数体 / 方法体里：
    ///
    /// ```henosis
    /// fn show() -> None {
    ///     let m: Map<Text, Integer> = {"a": 1}
    ///     print(m)                      // 先发射的 show 里就要 hi_valprint_0
    /// }
    /// ```
    ///
    /// 只发定义就是 `use of undeclared identifier 'hi_valprint_0'`。签名与定义
    /// 固定同形（`const hi_val *`），不存在推导分歧。
    val_printer_prototypes: Vec<String>,
    /// 变量名 → 元素记录名（List<Record>，C 侧是 hi_rlist）
    record_lists: std::collections::HashMap<String, String>,
    /// 函数名 → 返回的记录列表的元素记录名
    fn_rlist_returns: std::collections::HashMap<String, String>,
    /// 变量名 → 是 MapEntry 列表（hi_entries，见 map.md 的 entries() / Map.from）
    entry_lists: HashSet<String>,
    /// 变量名 → 是通用值槽列表（hi_vlist）时的元素类型（Number→hi_float、Boolean→int）
    vlists: std::collections::HashMap<String, String>,
    /// 变量名 → 是共享单元（hi_cell*）
    cells: HashSet<String>,
    /// 变量名 → 是 DateTime 值
    datetimes: HashSet<String>,
    /// 变量名 → 是 Duration 值
    durations: HashSet<String>,
    /// 变量名 → 是 Result<DateTime, TimeError>
    dt_results: HashSet<String>,
    /// 是否用到原生时间库（决定是否生成 time prelude）
    used_time: bool,
    /// 是否用到原生正则 / JSON 模块（决定是否内嵌 native prelude）
    used_native: bool,
    /// 变量名 → 是已编译的正则句柄
    regexes: HashSet<String>,
    /// 变量名 → 是 JSON 值句柄
    jsons: HashSet<String>,
    /// 变量名 → 是 Result<regex, String>
    regex_results: HashSet<String>,
    /// 变量名 → 是 Result<JSON 值, String>
    json_results: HashSet<String>,
    /// 变量名 → 是 Result<String, JsonError>（Json.serialize 的产物）
    json_text_results: HashSet<String>,
    /// 变量名 → 是 JSON 错误对象（switch 的 Err(e) 绑定）
    json_errors: HashSet<String>,
    /// 变量名 → Result 的载荷形状（记录载荷 / JsonError 错误载荷）
    result_vars: std::collections::HashMap<String, ResultShape>,
    /// 记录名 → 每个字段是否可空（Json.parse 的目标记录用）
    record_nullable: std::collections::HashMap<String, Vec<bool>>,
    /// 记录名 → 每个字段的声明类型文本（Json.parse 只接受标量字段）
    record_field_types: std::collections::HashMap<String, Vec<String>>,
    /// lambda：名字 → (函数名, 形参数)
    lambdas: std::collections::HashMap<String, (String, usize)>,
    /// 已生成的 lambda 函数定义
    lambda_defs: Vec<String>,
    /// 闭包函数的 C 原型（`static 返回 hi_lam_N(形参...);`）。
    ///
    /// 闭包定义统一排在**用户函数体之后**（见 `emit_program` 末尾），而调用点可以
    /// 出现在函数体 / 方法体里：
    ///
    /// ```henosis
    /// let f = (x) => x + 1
    /// fn g() -> Integer { f(1) }      // g 先发射，hi_lam_0 后发射
    /// ```
    ///
    /// 只发定义就会 `call to undeclared function 'hi_lam_0'`——与 0034 修的用户函数
    /// 原型同一条缺陷，只是漏了闭包。签名必须与定义用**同一份推导**（见
    /// `emit_lambda_with`），否则原型与定义不一致时 C 侧报 `conflicting types`。
    lambda_prototypes: Vec<String>,
    /// 方法（`hi_cls_*` / `hi_ext_*`）的 C 原型。
    ///
    /// 方法定义排在用户函数原型之后、用户函数体之前，**方法之间**却是按
    /// 声明顺序发射的：`fn a() { self.b() }` 里的 b 若声明在后，就是
    /// `call to undeclared function 'hi_cls_A_b'`（同一条缺陷的第四例）。
    /// 接口默认方法调实现类方法（`self.area()`）同理。
    ///
    /// 原型在生成各方法时按**同一份**签名登记（`ret` + `params` 就是定义用的
    /// 那两份），再与闭包 / 值打印器原型一起回填到用户函数原型之后——位置
    /// 与 `ir_to_c` 同口径，否则两条 C 路径的产物对不上。
    method_prototypes: Vec<String>,
    /// 静态数组：名字 → 元素
    arrays: Vec<(String, Vec<String>)>,
    /// comptime 块的序号：每个块拿到一组唯一的静态缓存变量名
    comptime_seq: usize,
    /// 具名宏定义：名字 → 宏节点（生成期展开，见 0027）
    macro_defs: std::collections::HashMap<String, Node>,
    /// 宏展开序号：每次展开给宏体局部名一个唯一后缀
    macro_seq: usize,
    /// 宏展开层数（自递归宏的上限，与解释器一致）
    expand_depth: u32,
    /// 正在生成 comptime 块：此时展开出的 IO 调用也要拒绝
    in_comptime: bool,
    /// 当前正在生成的函数的 C 返回类型（return 语句按它生成；空串 = 不在函数里）
    current_ret: String,
    /// 正在把用户 main 内联进入口：入口是 int main(void)，void 语义的 return 要落成 return 0;
    entry_main_void: bool,
    lines: Vec<String>,
    /// 顶层 let/var 提升出的文件作用域变量声明（源序）。
    ///
    /// 顶层语句仍在生成的 int main(void) 里按原顺序执行，但**变量本身是全局的**：
    /// 这样函数体里也能读到 primes / is-composite 这些写在外面的变量（与解释器一致）。
    global_decls: Vec<String>,
    /// 全局变量的类型登记：进入函数体清空变量表之后要按它重建（否则函数里查不到类型）。
    global_regs: Vec<GlobalReg>,
    /// 当前是否处于顶层语句区（此处的 let/var 可能要提升成全局变量）。
    at_global_scope: bool,
    /// 被函数体引用到的名字：只有这些顶层变量需要提升成全局变量。
    ///
    /// 其余顶层 let/var 仍然落在入口函数里当局部变量，产物与既有案例保持一致。
    exported: HashSet<String>,
}

/// 顶层变量在变量类型表里的登记种类。
///
/// 生成变量引用（xs.length / m.entries() / switch 解包……）时要靠这些登记判断类型，
/// 而函数体开头会清空整张表，所以全局变量必须能原样装回去。
pub(crate) struct GlobalReg {
    name: String,
    tag: &'static str,
    /// Map / MapEntry 列表的值类型、记录 / 类名（其余登记为空）
    value: Option<String>,
    /// Result 变量的载荷形状（tag = "result" 时有效）
    shape: Option<ResultShape>,
}

pub fn compile(src: &str) -> Result<String, String> {
    let mut parsed = crate::parser::parse(src);
    if let Some(diag) = parsed.diags.first() {
        return Err(format!("语法错误: {}", diag.message));
    }
    // 连字符标识符（get-primes）在 C / IR 里非法：进生成阶段前统一编码一次，
    // 之后所有名字查找、产物符号都用编码后的名字（见 names.rs）。
    crate::names::encode_tree(&mut parsed.root)?;
    // 不透明区间在生成时会被静默丢掉——拒绝生成，而不是产出少了一段的程序
    if let Some((line, text)) = crate::parser::first_opaque(src, &parsed) {
        return Err(format!(
            "第 {line} 行是不支持的语法（{}），生成的产物会少一段，因此拒绝生成",
            text.trim()
        ));
    }
    if let Some(error) = crate::check::partition_errors(&parsed.root).first() {
        let byte = parsed.tokens.get(error.start).map(|t| t.start).unwrap_or(0);
        let line = src[..byte.min(src.len())].matches('\n').count() + 1;
        return Err(format!("第 {line} 行：{}", error.message));
    }
    // 元组解构的编译期规则（0004「元组」）：元组本身在两后端都没有实现，
    // 但「个数不匹配」是更靠前的错误，先报它，用户才能一次改到位。
    if let Some(error) = crate::check::tuple_errors(&parsed.root).first() {
        let byte = parsed.tokens.get(error.start).map(|t| t.start).unwrap_or(0);
        let line = src[..byte.min(src.len())].matches('\n').count() + 1;
        return Err(format!("第 {line} 行：{}", error.message));
    }
    let mut backend = Backend {
        src,
        tokens: &parsed.tokens,
        overloads: Overloads::from_root(&parsed.root),
        typer: CallTyper::new(&parsed.root),
        indent: 1,
        temp: 0,
        ints: HashSet::new(),
        bools: HashSet::new(),
        floats: HashSet::new(),
        strings: HashSet::new(),
        fns: HashSet::new(),
        variants: Vec::new(),
        union_types: HashSet::new(),
        fn_returns: std::collections::HashMap::new(),
        records: std::collections::HashMap::new(),
        record_vars: std::collections::HashMap::new(),
        method_returns: std::collections::HashMap::new(),
        extend_methods: std::collections::HashMap::new(),
        pending_extends: Vec::new(),
        interfaces: std::collections::HashMap::new(),
        class_implements: std::collections::HashMap::new(),
        classes: std::collections::HashMap::new(),
        class_methods: std::collections::HashMap::new(),
        class_vars: std::collections::HashMap::new(),
        lists: HashSet::new(),
        str_lists: HashSet::new(),
        maps: HashSet::new(),
        map_values: std::collections::HashMap::new(),
        entry_values: std::collections::HashMap::new(),
        fn_map_values: std::collections::HashMap::new(),
        val_printers: std::collections::HashMap::new(),
        val_printer_defs: Vec::new(),
        val_printer_prototypes: Vec::new(),
        record_lists: std::collections::HashMap::new(),
        fn_rlist_returns: std::collections::HashMap::new(),
        entry_lists: HashSet::new(),
        vlists: std::collections::HashMap::new(),
        cells: HashSet::new(),
        datetimes: HashSet::new(),
        durations: HashSet::new(),
        dt_results: HashSet::new(),
        used_time: false,
        used_native: false,
        regexes: HashSet::new(),
        jsons: HashSet::new(),
        regex_results: HashSet::new(),
        json_results: HashSet::new(),
        json_text_results: HashSet::new(),
        json_errors: HashSet::new(),
        result_vars: std::collections::HashMap::new(),
        record_nullable: std::collections::HashMap::new(),
        record_field_types: std::collections::HashMap::new(),
        lambdas: std::collections::HashMap::new(),
        lambda_defs: Vec::new(),
        lambda_prototypes: Vec::new(),
        method_prototypes: Vec::new(),
        arrays: Vec::new(),
        comptime_seq: 0,
        macro_defs: std::collections::HashMap::new(),
        macro_seq: 0,
        expand_depth: 0,
        in_comptime: false,
        current_ret: String::new(),
        entry_main_void: false,
        lines: Vec::new(),
        global_decls: Vec::new(),
        global_regs: Vec::new(),
        at_global_scope: false,
        exported: HashSet::new(),
    };
    backend.collect(&parsed.root);
    backend.emit_program(&parsed.root)?;
    Ok(backend.finish())
}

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

/// 分区循环的元素来源（C 后端 P1：整数列表与区间，见 0031 D7.1）。
enum PartitionElement {
    Range { from: String },
    IntList { holder: String },
}

impl<'a> Backend<'a> {
    fn text(&self, index: usize) -> &'a str {
        match self.tokens.get(index) {
            Some(token) => &self.src[token.start.min(self.src.len())..token.end.min(self.src.len())],
            None => "",
        }
    }

    fn line(&mut self, text: String) {
        let pad = "    ".repeat(self.indent);
        self.lines.push(format!("{pad}{text}"));
    }

    fn fresh(&mut self) -> String {
        self.temp += 1;
        format!("hi_t{}", self.temp)
    }

    /// token 下标 → 源码行号（运行时错误要带行号，才能与解释器 stderr 逐字节一致）。
    fn token_line(&self, start: usize) -> usize {
        let byte = self
            .tokens
            .get(start)
            .map(|token| token.start)
            .unwrap_or(0)
            .min(self.src.len());
        self.src[..byte].bytes().filter(|b| *b == b'\n').count() + 1
    }

    fn declare_int(&mut self, name: &str) {
        self.forget_name(name);
        self.ints.insert(name.to_string());
    }

    fn declare_float(&mut self, name: &str) {
        self.forget_name(name);
        self.floats.insert(name.to_string());
    }

    /// 登记一个布尔变量（C 类型是 `int`，与整数的 `hi_int` 分开记账）。
    ///
    /// 不单独记账的话，`let a = 1 > 2; print(a)` 会走 `hi_print_int` 输出 `0`，
    /// 而同一表达式直接打印（`print(1 > 2)`）走 `hi_print_bool` 输出 `false`——
    /// 同一份语义在一个程序里给出两种结果。
    fn declare_bool(&mut self, name: &str) {
        self.forget_name(name);
        self.bools.insert(name.to_string());
    }

    /// 同名绑定换了类型时，先把旧类型的登记清干净。
    ///
    /// 变量类型是按名字全局记账的（没有作用域栈）：同一个 `e` 可能先在
    /// `Err(JsonError)` 上绑定成 `hi_json_error`，后面的分支又绑成纯文本。
    /// 不清旧账的话，后者会被前者"串味"——例如 `e.message()` 被生成成
    /// `e.message` 字段访问（见 result_record 的普通 Result 回归）。
    fn forget_name(&mut self, name: &str) {
        self.ints.remove(name);
        self.bools.remove(name);
        self.floats.remove(name);
        self.strings.remove(name);
        self.record_vars.remove(name);
        self.class_vars.remove(name);
        self.lists.remove(name);
        self.str_lists.remove(name);
        self.maps.remove(name);
        self.map_values.remove(name);
        self.entry_values.remove(name);
        self.vlists.remove(name);
        self.record_lists.remove(name);
        self.entry_lists.remove(name);
        self.cells.remove(name);
        self.datetimes.remove(name);
        self.durations.remove(name);
        self.dt_results.remove(name);
        self.regexes.remove(name);
        self.jsons.remove(name);
        self.regex_results.remove(name);
        self.json_results.remove(name);
        self.json_text_results.remove(name);
        self.json_errors.remove(name);
        self.result_vars.remove(name);
    }

    fn record_of_ctype(&self, ty: &str) -> Option<String> {
        if self.records.contains_key(ty) {
            return Some(ty.to_string());
        }
        None
    }

    /// `Map<K, V>` 注解里的值类型。
    fn map_value_of_annotation(&self, annotation: &Node) -> Option<String> {
        if annotation.kind == NodeKind::TypeNullable {
            return annotation
                .children
                .first()
                .and_then(|inner| self.map_value_of_annotation(inner));
        }
        if annotation.text.as_deref() != Some("Map") {
            return None;
        }
        let value = annotation.children.get(1)?;
        // Json 不是 C 标量：句柄类型是 hi_json*（c_type_of 会把未知名字退化成 const char*）
        if value.text.as_deref() == Some("Json") {
            return Some("hi_json*".to_string());
        }
        Some(self.ctype_of_type_node(value))
    }

    /// `List<MapEntry<K, V>>` 注解里的值类型。
    fn entry_value_of_annotation(&self, annotation: &Node) -> Option<String> {
        if annotation.kind == NodeKind::TypeNullable {
            return annotation
                .children
                .first()
                .and_then(|inner| self.entry_value_of_annotation(inner));
        }
        if annotation.text.as_deref() != Some("List") {
            return None;
        }
        let element = annotation.children.first()?;
        if element.text.as_deref() != Some("MapEntry") {
            return None;
        }
        let value = element.children.get(1)?;
        Some(self.ctype_of_type_node(value))
    }

    /// 取 Map 的值类型，拿不到就报出「需要哪个方法」的错误。
    fn require_map_value(&self, value: Option<&str>, method: &str) -> Result<String, String> {
        value.map(|value| value.to_string()).ok_or_else(|| {
            format!(
                "C 后端无法确定映射的值类型（.{method} 需要 Map<Text, V> 的 V）：\
                 请给变量写上 Map<Text, V> 标注"
            )
        })
    }

    /// 登记形参的 Map / MapEntry 值类型（形参注解里带着 K / V）。
    fn declare_param_map_values(&mut self, param: &Node, name: &str, ty: &str) {
        if ty == "hi_map" {
            if let Some(value) =
                Self::annotation_of(param).and_then(|annotation| self.map_value_of_annotation(annotation))
            {
                self.map_values.insert(name.to_string(), value);
            }
        }
        if ty == "hi_entries" {
            if let Some(value) = Self::annotation_of(param)
                .and_then(|annotation| self.entry_value_of_annotation(annotation))
            {
                self.entry_values.insert(name.to_string(), value);
            }
        }
    }

    /// 方法名（`m.get` 里的 `get`），去掉 `.?` 前缀。
    fn member_method_name(callee: &Node) -> String {
        callee
            .text
            .clone()
            .unwrap_or_default()
            .trim_start_matches("?.")
            .trim_start_matches('.')
            .to_string()
    }

    /// 表达式是 Map 时它的值类型（C 表示）。拿不到确定答案就 None。
    ///
    /// 值槽 hi_val 的标签由**静态类型**决定，所以每个用到 V 的地方都要先拿到它；
    /// 拿不到时调用点报错，而不是猜一个类型生成错误的 C。
    fn map_value_ctype(&self, node: &Node) -> Option<String> {
        match node.kind {
            NodeKind::Name => {
                let name = node.text.clone()?;
                self.map_values.get(&name).cloned()
            }
            NodeKind::Map => {
                let first = node.children.first()?;
                let ty = self.expr_ctype(first.children.get(1)?);
                for entry in &node.children {
                    let value = entry.children.get(1)?;
                    // 字面量里的值必须同类型：槽只有一个，混合类型会让标签失真
                    if self.expr_ctype(value) != ty {
                        return None;
                    }
                }
                Some(ty)
            }
            NodeKind::Call => {
                let callee = node.children.first()?;
                let method = Self::member_method_name(callee);
                if method == "Map.from"
                    || method == "from"
                    || call_qualified(node).as_deref() == Some("Map.from")
                {
                    let entries = node
                        .children
                        .iter()
                        .skip(1)
                        .find(|c| c.kind == NodeKind::Param)
                        .and_then(|p| p.children.first())?;
                    return self.entry_value_ctype(entries);
                }
                // 用户函数返回 Map：V 来自它的返回标注（登记签名时已填进 fn_map_values）。
                //
                // 少了这一格，`print(make())` 拿不到 V——打印回调只能传 NULL，
                // 运行时按 "null" 落地。这**不是**返回值丢了载荷：同一份 hi_map
                // 的 len / keys 都还在（`make().length` 能打出 2）。
                if callee.kind == NodeKind::Name {
                    let name = callee.text.clone()?;
                    let target = self.call_target(&name, node).unwrap_or(name);
                    return self.fn_map_values.get(&target).cloned();
                }
                if callee.kind != NodeKind::Member {
                    return None;
                }
                let receiver = callee.children.first()?;
                match method.as_str() {
                    "set" | "remove" => self.map_value_ctype(receiver),
                    // mapValues 的 V2 要从 lambda 体推断，而 lambda 的形参类型
                    // 只有调用点知道——这一份留给 map_value_ctype_typed。
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// 同 map_value_ctype，但能处理 mapValues：把接收者的 V 当成 lambda 的形参类型。
    fn map_value_ctype_typed(&mut self, node: &Node) -> Option<String> {
        if node.kind == NodeKind::Call {
            let callee = node.children.first()?;
            if Self::member_method_name(callee) == "mapValues" {
                let receiver = callee.children.first()?;
                let value_ty = self.map_value_ctype(receiver)?;
                let lambda = node
                    .children
                    .iter()
                    .skip(1)
                    .filter(|c| c.kind == NodeKind::Param)
                    .filter_map(|p| p.children.first())
                    .next()?;
                return Some(self.lambda_return_ctype_typed(lambda, &[value_ty]));
            }
        }
        self.map_value_ctype(node)
    }

    /// 形参类型已知时推断 lambda 的返回类型（mapValues 用）。
    fn lambda_return_ctype_typed(&mut self, node: &Node, param_types: &[String]) -> String {
        let saved_ints = std::mem::take(&mut self.ints);
        let saved_bools = std::mem::take(&mut self.bools);
        let saved_floats = std::mem::take(&mut self.floats);
        let saved_strings = std::mem::take(&mut self.strings);
        let saved_records = std::mem::take(&mut self.record_vars);
        let params: Vec<String> = node
            .children
            .iter()
            .filter(|c| c.kind == NodeKind::Param)
            .filter_map(|p| p.text.clone())
            .collect();
        for (index, name) in params.iter().enumerate() {
            match param_types.get(index).map(|ty| ty.as_str()) {
                Some(ty) if self.records.contains_key(ty) => {
                    self.record_vars.insert(name.clone(), ty.to_string());
                }
                Some("const char*") => {
                    self.strings.insert(name.clone());
                }
                Some("hi_float") => {
                    self.floats.insert(name.clone());
                }
                Some("int") => {
                    self.bools.insert(name.clone());
                }
                _ => {
                    self.ints.insert(name.clone());
                }
            }
        }
        // 恒等 lambda（v => v）：返回类型就是形参类型，否则 Boolean 会被
        // 降级成 hi_int，打印成 1/0 而不是 true/false
        let tail_name = crate::eval::body_for(node).and_then(|body| {
            let tail = match body.kind {
                NodeKind::Block => body
                    .children
                    .last()
                    .and_then(|stmt| stmt.children.first())
                    .unwrap_or(body),
                _ => body,
            };
            tail.text.clone()
        });
        let ret = tail_name
            .and_then(|name| {
                params
                    .iter()
                    .position(|param| param == &name)
                    .and_then(|index| param_types.get(index).cloned())
            })
            .unwrap_or_else(|| self.lambda_return_ctype(node));
        self.ints = saved_ints;
        self.bools = saved_bools;
        self.floats = saved_floats;
        self.strings = saved_strings;
        self.record_vars = saved_records;
        ret
    }

    /// 表达式是 MapEntry 列表时它的值类型（C 表示）。
    fn entry_value_ctype(&self, node: &Node) -> Option<String> {
        match node.kind {
            NodeKind::Name => {
                let name = node.text.clone()?;
                self.entry_values.get(&name).cloned()
            }
            NodeKind::Call => {
                let callee = node.children.first()?;
                if Self::member_method_name(callee) != "entries" {
                    return None;
                }
                self.map_value_ctype(callee.children.first()?)
            }
            NodeKind::List if Self::is_mapentry_list(node) => {
                let first = node.children.first()?;
                let params: Vec<&Node> = first
                    .children
                    .iter()
                    .skip(1)
                    .filter(|c| c.kind == NodeKind::Param)
                    .collect();
                let value = params
                    .iter()
                    .find(|p| p.text.as_deref() == Some("value"))
                    .or_else(|| params.get(1))?;
                Some(self.expr_ctype(value.children.first()?))
            }
            _ => None,
        }
    }

    /// lambda 的返回类型（C 表示）：有标注用标注，没有就按尾表达式推断。
    ///
    /// 与 emit_lambda 的区别是**允许记录**——mapValues 的值可以是记录。
    fn lambda_return_ctype(&self, node: &Node) -> String {
        let annotated = node
            .children
            .iter()
            .rev()
            .any(|c| matches!(c.kind, NodeKind::Type | NodeKind::TypeNullable));
        if annotated {
            return self.return_ctype(node);
        }
        let Some(body) = crate::eval::body_for(node) else {
            return "hi_int".to_string();
        };
        let tail = match body.kind {
            NodeKind::Block => body
                .children
                .last()
                .and_then(|stmt| stmt.children.first())
                .unwrap_or(body),
            _ => body,
        };
        let ty = self.expr_ctype(tail);
        if ty == "hi_int" || ty == "hi_float" || ty == "const char*" || ty == "int"
            || self.records.contains_key(&ty)
        {
            ty
        } else {
            "hi_int".to_string()
        }
    }

    /// 把值按 V 的静态类型装进 hi_val 值槽。
    fn box_value(&mut self, ctype: &str, expr: &str) -> Result<String, String> {
        match ctype {
            "hi_int" => Ok(format!("(hi_val){{ 1, (hi_int)({expr}), 0.0, 0 }}")),
            "hi_float" => Ok(format!("(hi_val){{ 2, 0, (double)({expr}), 0 }}")),
            "int" => Ok(format!("(hi_val){{ 3, (hi_int)({expr}), 0.0, 0 }}")),
            "const char*" => Ok(format!("(hi_val){{ 4, 0, 0.0, (void *)({expr}) }}")),
            "hi_json*" => {
                self.used_native = true;
                Ok(format!("(hi_val){{ 6, 0, 0.0, (void *)({expr}) }}"))
            }
            other if self.records.contains_key(other) => {
                let holder = self.fresh();
                Ok(format!(
                    "({{ {other} {holder} = {expr}; (hi_val){{ 5, 0, 0.0, hi_record_box(sizeof({other}), &{holder}) }}; }})"
                ))
            }
            other => Err(format!(
                "C 后端暂不支持作为 Map 值的类型 {other}（只支持 Integer / Number / Boolean / Text / 记录 / Json）"
            )),
        }
    }

    /// 把 hi_val 值槽按 V 的静态类型拆箱。holder 是能取地址的左值表达式。
    fn unbox_value(&mut self, ctype: &str, holder: &str) -> Result<String, String> {
        match ctype {
            "hi_int" => Ok(format!("hi_val_int_of(&({holder}))")),
            "hi_float" => Ok(format!("hi_val_float_of(&({holder}))")),
            "int" => Ok(format!("((int)hi_val_bool_of(&({holder})))")),
            "const char*" => Ok(format!("hi_val_text_of(&({holder}))")),
            "hi_json*" => {
                self.used_native = true;
                Ok(format!("((hi_json *)hi_val_obj_of(&({holder})))"))
            }
            other if self.records.contains_key(other) => {
                // 缺失的槽不能解引用：给出该记录的零值
                let obj = self.fresh();
                let slot = self.fresh();
                Ok(format!(
                    "({{ void *{obj} = hi_val_obj_of(&({holder})); {other} {slot} = {obj} ? *(const {other} *){obj} : ({other}){{0}}; {slot}; }})"
                ))
            }
            other => Err(format!(
                "C 后端暂不支持作为 Map 值的类型 {other}（只支持 Integer / Number / Boolean / Text / 记录 / Json）"
            )),
        }
    }

    /// 值打印器：V 的 C 类型 → 生成的 `static void f(const hi_val *)` 函数名。
    ///
    /// 记录值的打印函数只有生成代码能给出（运行时不知道记录长什么样），
    /// 因此 Map 的打印一律通过这个回调，而不是在运行时里 switch 标签。
    fn val_printer(&mut self, ctype: &str) -> Result<String, String> {
        if let Some(name) = self.val_printers.get(ctype) {
            return Ok(name.clone());
        }
        let name = format!("hi_valprint_{}", self.val_printers.len());
        let body = match ctype {
            "hi_int" => "    hi_print_int(v->i);".to_string(),
            "hi_float" => "    hi_print_float(v->f);".to_string(),
            "int" => "    hi_print_bool((int)v->i);".to_string(),
            "const char*" => "    hi_print_str(hi_val_text_of(v));".to_string(),
            "hi_json*" => {
                self.used_native = true;
                "    hi_print_json_value((hi_json *)v->p);".to_string()
            }
            other if self.records.contains_key(other) => {
                format!("    hi_print_{other}(*(const {other} *)v->p);")
            }
            other => {
                return Err(format!(
                    "C 后端暂不支持打印值为 {other} 的 Map（只支持 Integer / Number / Boolean / Text / 记录 / Json）"
                ))
            }
        };
        // 原型与定义同一处回填（见 `emit_program` 末尾）：打印 Map 的调用点
        // 可能出现在**任何**先发射的函数 / 方法体里，定义却排在它们之后。
        self.val_printer_prototypes
            .push(format!("static void {name}(const hi_val *v);"));
        self.val_printer_defs.push(format!(
            "static void {name}(const hi_val *v) {{
{body}
}}
"
        ));
        self.val_printers.insert(ctype.to_string(), name.clone());
        Ok(name)
    }

    /// 形参 / 返回类型位置上的类型注解节点（找第一个 / 最后一个）。
    fn annotation_of(node: &Node) -> Option<&Node> {
        node.children
            .iter()
            .find(|c| matches!(c.kind, NodeKind::Type | NodeKind::TypeNullable))
    }

    fn return_annotation_of(node: &Node) -> Option<&Node> {
        node.children
            .iter()
            .rev()
            .find(|c| matches!(c.kind, NodeKind::Type | NodeKind::TypeNullable))
    }

    /// 类型注解 → C 类型。record / class 用各自的 C 名字，
    /// `List<T>` 按元素类型映射成 hi_slist / hi_ilist / hi_rlist。
    fn ctype_of_type_node(&self, annotation: &Node) -> String {
        // T? 在原生后端就按 T 表示（null 本身两边都还不支持）
        if annotation.kind == NodeKind::TypeNullable {
            if let Some(inner) = annotation.children.iter().find(|c| c.kind == NodeKind::Type) {
                return self.ctype_of_type_node(inner);
            }
        }
        let name = annotation
            .text
            .clone()
            .unwrap_or_default()
            .trim_end_matches('?')
            .to_string();
        match name.as_str() {
            "List" => {
                let element = annotation.children.first();
                let element_ty = element
                    .map(|element| self.ctype_of_type_node(element))
                    .unwrap_or_else(|| "hi_int".to_string());
                if element_ty == "const char*" {
                    "hi_slist".to_string()
                } else if self.records.contains_key(&element_ty) {
                    "hi_rlist".to_string()
                } else if element_ty == "hi_float" || element_ty == "int" {
                    // Number / Boolean 没有强类型列表（见 map.md「原生后端边界」）：
                    // 走带标签的值槽列表 hi_vlist。
                    "hi_vlist".to_string()
                } else {
                    "hi_ilist".to_string()
                }
            }
            "Map" => "hi_map".to_string(),
            _ => {
                if self.records.contains_key(&name) {
                    name
                } else if self.classes.contains_key(&name) {
                    format!("hi_cls_{name}")
                } else {
                    c_type_of(&name).to_string()
                }
            }
        }
    }

    /// 值槽列表的元素类型（只读版）：变量登记，或 `m.values()` 的 V。
    fn vlist_element_ctype(&self, node: &Node) -> Option<String> {
        if node.kind == NodeKind::Name {
            let name = node.text.clone()?;
            return self.vlists.get(&name).cloned().filter(|v| !v.is_empty());
        }
        if node.kind != NodeKind::Call {
            return None;
        }
        let callee = node.children.first()?;
        if Self::member_method_name(callee) != "values" {
            return None;
        }
        self.map_value_ctype(callee.children.first()?)
            .filter(|element| element == "hi_float" || element == "int")
    }

    /// 值槽列表的元素类型：变量登记，或 `m.values()` 的 V（Number→hi_float、Boolean→int）。
    fn vlist_element_of(&mut self, node: &Node) -> Option<String> {
        if node.kind == NodeKind::Name {
            let name = node.text.clone()?;
            return self.vlists.get(&name).cloned().filter(|v| !v.is_empty());
        }
        if node.kind != NodeKind::Call {
            return None;
        }
        let callee = node.children.first()?;
        if Self::member_method_name(callee) != "values" {
            return None;
        }
        self.map_value_ctype_typed(callee.children.first()?)
            .filter(|element| element == "hi_float" || element == "int")
    }

    /// `List<T>` 注解的元素 C 类型（`hi_vlist` 用它判断 Number / Boolean）。
    fn list_element_of_annotation(&self, annotation: &Node) -> Option<String> {
        if annotation.kind == NodeKind::TypeNullable {
            return annotation
                .children
                .first()
                .and_then(|inner| self.list_element_of_annotation(inner));
        }
        if annotation.text.as_deref() != Some("List") {
            return None;
        }
        let element = annotation.children.first()?;
        Some(self.ctype_of_type_node(element))
    }

    /// `List<Record>` 注解的元素记录名。
    fn record_element_of_annotation(&self, annotation: &Node) -> Option<String> {
        if annotation.kind == NodeKind::TypeNullable {
            return annotation
                .children
                .first()
                .and_then(|inner| self.record_element_of_annotation(inner));
        }
        if annotation.text.as_deref() != Some("List") {
            return None;
        }
        let element = annotation.children.first()?;
        let name = element.text.clone()?;
        if self.records.contains_key(&name) {
            Some(name)
        } else {
            None
        }
    }

    /// `[MapEntry(...), ...]` 这种列表字面量：元素全是 MapEntry 构造调用。
    ///
    /// 它对应 `List<MapEntry<K, V>>`，但 C 侧用「键数组 + 值数组」（hi_entries）
    /// 表示，与 hi_rlist 不是同一套存储，必须在 record_element_of_expr 之前判掉。
    fn is_mapentry_list(node: &Node) -> bool {
        node.kind == NodeKind::List
            && !node.children.is_empty()
            && node.children.iter().all(|child| {
                child.kind == NodeKind::Call
                    && child
                        .children
                        .first()
                        .and_then(|c| c.text.as_deref())
                        .is_some_and(|name| name == "MapEntry")
            })
    }

    /// 表达式本身是记录列表时，返回元素记录名。
    fn record_element_of_expr(&self, node: &Node) -> Option<String> {
        if node.kind != NodeKind::List || node.children.is_empty() {
            return None;
        }
        let first = self.expr_ctype(&node.children[0]);
        if self.records.contains_key(&first) {
            let same = node
                .children
                .iter()
                .all(|child| self.expr_ctype(child) == first);
            if same {
                return Some(first);
            }
        }
        None
    }

    /// 把一个带 C 类型的绑定登记进对应的变量集合。
    fn declare_typed(&mut self, name: &str, ty: &str) {
        self.forget_name(name);
        if self.records.contains_key(ty) {
            self.record_vars.insert(name.to_string(), ty.to_string());
            return;
        }
        if let Some(class) = ty.strip_prefix("hi_cls_") {
            self.class_vars.insert(name.to_string(), class.to_string());
            return;
        }
        match ty {
            "hi_int" => self.declare_int(name),
            // Boolean 的 C 类型是 `int`，整数的 C 类型是 `hi_int`：二者必须分开登记。
            // 并进 `ints` 的话，`let a = 1 > 2; print(a)` 就会按整数打印成 0。
            "int" => self.declare_bool(name),
            "hi_float" => self.declare_float(name),
            "hi_ilist" => {
                self.lists.insert(name.to_string());
            }
            "hi_slist" => {
                self.str_lists.insert(name.to_string());
            }
            "hi_map" => {
                self.maps.insert(name.to_string());
            }
            "hi_cell*" => {
                self.cells.insert(name.to_string());
            }
            "hi_datetime" => {
                self.datetimes.insert(name.to_string());
            }
            "hi_duration" => {
                self.durations.insert(name.to_string());
            }
            // 元素类型未知的临时值槽列表：打印按值槽标签兜底
            "hi_vlist" => {
                self.vlists.entry(name.to_string()).or_default();
            }
            "hi_dt_result" => {
                self.dt_results.insert(name.to_string());
            }
            "hi_regex_result" => {
                self.regex_results.insert(name.to_string());
            }
            "hi_json_result" => {
                self.json_results.insert(name.to_string());
            }
            "hi_json_str_result" => {
                self.json_text_results.insert(name.to_string());
            }
            "hi_json_error" => {
                self.json_errors.insert(name.to_string());
            }
            "hi_regex*" => {
                self.regexes.insert(name.to_string());
            }
            "hi_json*" => {
                self.jsons.insert(name.to_string());
            }
            _ => {
                if ty == "const char*" {
                    self.declare_string(name);
                }
            }
        }
    }

    /// 进入新的函数 / 方法体前清空上一轮的变量类型记录。
    ///
    /// 顶层 let/var 是全局变量，函数体里同样要能查到它们的类型：清空之后按
    /// global_regs 装回去（见 GlobalReg）。
    fn reset_var_types(&mut self) {
        self.ints.clear();
        self.bools.clear();
        self.floats.clear();
        self.strings.clear();
        self.record_vars.clear();
        self.class_vars.clear();
        self.lists.clear();
        self.str_lists.clear();
        self.maps.clear();
        self.vlists.clear();
        self.record_lists.clear();
        self.cells.clear();
        self.datetimes.clear();
        self.durations.clear();
        self.dt_results.clear();
        self.regexes.clear();
        self.jsons.clear();
        self.regex_results.clear();
        self.json_results.clear();
        self.result_vars.clear();
        self.json_text_results.clear();
        self.json_errors.clear();
        self.restore_global_regs();
    }

    /// 把全局变量的类型登记装回（清空变量表之后调用）。
    fn restore_global_regs(&mut self) {
        for reg in std::mem::take(&mut self.global_regs) {
            let name = reg.name.clone();
            match reg.tag {
                "int" => {
                    self.ints.insert(name);
                }
                "bool" => {
                    self.bools.insert(name);
                }
                "float" => {
                    self.floats.insert(name);
                }
                "str" => {
                    self.strings.insert(name);
                }
                "list" => {
                    self.lists.insert(name);
                }
                "slist" => {
                    self.str_lists.insert(name);
                }
                "rlist" => {
                    self.record_lists
                        .insert(name, reg.value.clone().unwrap_or_default());
                }
                "record" => {
                    self.record_vars
                        .insert(name, reg.value.clone().unwrap_or_default());
                }
                "class" => {
                    self.class_vars
                        .insert(name, reg.value.clone().unwrap_or_default());
                }
                "map" => {
                    self.maps.insert(name.clone());
                    self.map_values
                        .insert(name, reg.value.clone().unwrap_or_default());
                }
                "entry" => {
                    self.entry_lists.insert(name.clone());
                    self.entry_values
                        .insert(name, reg.value.clone().unwrap_or_default());
                }
                "vlist" => {
                    self.vlists
                        .insert(name, reg.value.clone().unwrap_or_default());
                }
                "cell" => {
                    self.cells.insert(name);
                }
                "dt" => {
                    self.datetimes.insert(name);
                }
                "dur" => {
                    self.durations.insert(name);
                }
                "dt_result" => {
                    self.dt_results.insert(name);
                }
                "regex" => {
                    self.regexes.insert(name);
                }
                "json" => {
                    self.jsons.insert(name);
                }
                "regex_result" => {
                    self.regex_results.insert(name);
                }
                "json_result" => {
                    self.json_results.insert(name);
                }
                "json_text_result" => {
                    self.json_text_results.insert(name);
                }
                "json_error" => {
                    self.json_errors.insert(name);
                }
                "result" => {
                    if let Some(shape) = reg.shape.clone() {
                        self.result_vars.insert(name, shape);
                    }
                }
                _ => {}
            }
            self.global_regs.push(reg);
        }
    }

    /// 顶层声明提升成全局变量之后，按它落地的登记反查种类，记进 global_regs。
    fn capture_global_reg(&mut self, name: &str) {
        let mut reg = GlobalReg {
            name: name.to_string(),
            tag: "",
            value: None,
            shape: None,
        };
        if self.lists.contains(name) {
            reg.tag = "list";
        } else if self.str_lists.contains(name) {
            reg.tag = "slist";
        } else if self.record_lists.contains_key(name) {
            reg.tag = "rlist";
            reg.value = self.record_lists.get(name).cloned();
        } else if self.record_vars.contains_key(name) {
            reg.tag = "record";
            reg.value = self.record_vars.get(name).cloned();
        } else if self.class_vars.contains_key(name) {
            reg.tag = "class";
            reg.value = self.class_vars.get(name).cloned();
        } else if self.maps.contains(name) {
            reg.tag = "map";
            reg.value = self.map_values.get(name).cloned();
        } else if self.entry_lists.contains(name) {
            reg.tag = "entry";
            reg.value = self.entry_values.get(name).cloned();
        } else if self.vlists.contains_key(name) {
            reg.tag = "vlist";
            reg.value = self.vlists.get(name).cloned();
        } else if self.cells.contains(name) {
            reg.tag = "cell";
        } else if self.datetimes.contains(name) {
            reg.tag = "dt";
        } else if self.durations.contains(name) {
            reg.tag = "dur";
        } else if self.dt_results.contains(name) {
            reg.tag = "dt_result";
        } else if self.regexes.contains(name) {
            reg.tag = "regex";
        } else if self.jsons.contains(name) {
            reg.tag = "json";
        } else if self.regex_results.contains(name) {
            reg.tag = "regex_result";
        } else if self.json_results.contains(name) {
            reg.tag = "json_result";
        } else if self.json_text_results.contains(name) {
            reg.tag = "json_text_result";
        } else if self.json_errors.contains(name) {
            reg.tag = "json_error";
        } else if let Some(shape) = self.result_vars.get(name).cloned() {
            reg.tag = "result";
            reg.shape = Some(shape);
        } else if self.bools.contains(name) {
            reg.tag = "bool";
        } else if self.ints.contains(name) {
            reg.tag = "int";
        } else if self.floats.contains(name) {
            reg.tag = "float";
        } else if self.strings.contains(name) {
            reg.tag = "str";
        } else {
            return;
        }
        self.global_regs.push(reg);
    }

    fn declare_string(&mut self, name: &str) {
        self.forget_name(name);
        self.strings.insert(name.to_string());
    }

    fn collect(&mut self, node: &Node) {
        // 具名宏：comptime 块没有名字，不是宏（与解释器 prepare 同口径）
        if node.kind == NodeKind::Macro {
            if let Some(name) = &node.text {
                if !name.is_empty() {
                    self.macro_defs
                        .entry(name.clone())
                        .or_insert_with(|| node.clone());
                }
            }
        }
        // MapEntry 是内建记录（见 map.md）：只有程序真的用到 entries / Map.from /
        // MapEntry 时才登记，避免给每个程序都塞一个用不到的 typedef 与打印器。
        if !self.records.contains_key("MapEntry")
            && (self.src.contains("MapEntry")
                || self.src.contains("entries(")
                || self.src.contains("Map.from"))
        {
            self.records.insert(
                "MapEntry".to_string(),
                vec![
                    ("key".to_string(), "const char*".to_string()),
                    ("value".to_string(), "hi_val".to_string()),
                ],
            );
        }
        if node.kind == NodeKind::Fn {
            if let Some(name) = &node.text {
                self.fns.insert(name.clone());
            }
        }
        if node.kind == NodeKind::TypeAlias {
            // TypeAlias 的 text 为空，别名在关键字后的第一个 token
            let name = self.text(node.start + 1).to_string();
            if !name.is_empty() && node.children.iter().any(|c| c.kind == NodeKind::UnionType) {
                self.union_types.insert(name);
            }
        }
        if node.kind == NodeKind::Extend {
            // extend 的目标可以是**记录**也可以是**类**，而且类型声明可能写在 extend
            // 之后：这里只按源码顺序攒着，分派留给 resolve_extends（收集阶段末尾）。
            // 旧实现在这里就查 `self.records`，两个后果都是错的：
            // 目标是类时整块 extend 静默丢失（方法根本不存在，接口默认方法顶上，
            // 于是印出一个看起来合理的 0）；目标是记录但声明在 extend 之后时同样丢。
            if let Some(name) = &node.text {
                let mut methods: Vec<(String, Node)> = Vec::new();
                for child in &node.children {
                    if child.kind == NodeKind::Block {
                        for member in &child.children {
                            if member.kind == NodeKind::Fn {
                                if let Some(method) = &member.text {
                                    methods.push((method.clone(), member.clone()));
                                }
                            }
                        }
                    }
                }
                self.pending_extends.push((name.clone(), methods));
            }
        }
        if node.kind == NodeKind::Interface {
            if let Some(name) = &node.text {
                let mut methods: Vec<(String, Node)> = Vec::new();
                for child in &node.children {
                    if child.kind == NodeKind::Block {
                        for member in &child.children {
                            if member.kind == NodeKind::Fn {
                                if let Some(method) = &member.text {
                                    methods.push((method.clone(), member.clone()));
                                }
                            }
                        }
                    }
                }
                self.interfaces.insert(name.clone(), methods);
            }
        }
        if node.kind == NodeKind::Class {
            if let Some(name) = &node.text {
                let implemented: Vec<String> = node
                    .children
                    .iter()
                    .filter(|c| c.kind == NodeKind::Implements)
                    .flat_map(|c| c.children.iter())
                    .filter_map(|t| t.text.clone())
                    .collect();
                if !implemented.is_empty() {
                    self.class_implements.insert(name.clone(), implemented);
                }
                let fields = crate::eval::class_fields(self.src, self.tokens, node)
                    .into_iter()
                    .map(|(field, ty)| (field, c_type_of(&ty).to_string()))
                    .collect::<Vec<_>>();
                let mut methods: Vec<(String, Node)> = Vec::new();
                for child in &node.children {
                    if child.kind == NodeKind::Block {
                        for member in &child.children {
                            if member.kind == NodeKind::Fn {
                                if let Some(method) = &member.text {
                                    methods.push((method.clone(), member.clone()));
                                }
                            }
                        }
                    }
                }
                self.classes.insert(name.clone(), fields);
                self.class_methods.insert(name.clone(), methods);
            }
        }
        if node.kind == NodeKind::Record {
            if let Some(name) = &node.text {
                let mut fields = Vec::new();
                let mut nullable = Vec::new();
                let mut field_types = Vec::new();
                fn gather_fields(
                    node: &Node,
                    fields: &mut Vec<(String, String)>,
                    nullable: &mut Vec<bool>,
                    field_types: &mut Vec<String>,
                ) {
                    for child in &node.children {
                        if child.kind == NodeKind::Field {
                            let field_name = child.text.clone().unwrap_or_default();
                            let annotation = child.children.iter().find(|c| {
                                matches!(c.kind, NodeKind::Type | NodeKind::TypeNullable)
                            });
                            // T? 的类型名在 TypeNullable 内层的 Type 上（标签本身没有文本）。
                            // C 字段类型仍按既有口径（标注文本），保持产物布局不变；
                            // 声明类型只为 Json.parse 的目标校验与报错文案服务。
                            let ty = annotation
                                .and_then(|c| c.text.clone())
                                .unwrap_or_else(|| "Integer".to_string());
                            let declared = annotation
                                .and_then(|c| {
                                    if c.kind == NodeKind::TypeNullable {
                                        c.children
                                            .iter()
                                            .find(|inner| inner.kind == NodeKind::Type)
                                            .and_then(|inner| inner.text.clone())
                                    } else {
                                        c.text.clone()
                                    }
                                })
                                .unwrap_or_else(|| "Integer".to_string());
                            let ctype = match ty.as_str() {
                                "Integer" | "int" => "hi_int",
                                "Number" | "number" | "Decimal" | "decimal" => "hi_float",
                                "Boolean" | "bool" => "int",
                                _ => "const char*",
                            };
                            let is_nullable = annotation
                                .map(|c| c.kind == NodeKind::TypeNullable)
                                .unwrap_or(false);
                            fields.push((field_name, ctype.to_string()));
                            nullable.push(is_nullable);
                            field_types.push(declared);
                        }
                        gather_fields(child, fields, nullable, field_types);
                    }
                }
                gather_fields(node, &mut fields, &mut nullable, &mut field_types);
                if !fields.is_empty() {
                    self.records.insert(name.clone(), fields);
                    self.record_nullable.insert(name.clone(), nullable);
                    self.record_field_types.insert(name.clone(), field_types);
                }
            }
        }
        if node.kind == NodeKind::UnionType {
            for child in &node.children {
                if let Some(name) = &child.text {
                    if name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                        && !self.variants.contains(name)
                    {
                        self.variants.push(name.clone());
                    }
                }
            }
        }
        for child in &node.children {
            self.collect(child);
        }
    }

    /// 把攒下来的 extend 方法分派到目标类型的方法表。
    ///
    /// - 目标是**类** → 并进 `class_methods`：extend 方法就是实例方法，产物是
    ///   `hi_cls_C_m(self, …)`，接口分派也据此判断「类自己已实现」，不会再拿
    ///   接口的默认实现（返回零值）顶包；
    /// - 目标是**记录** → 并进 `extend_methods`（`hi_ext_Record_m`）。
    ///
    /// 同名方法以类型自己声明的那份为准（与解释器的「类内定义优先于 extend」一致）。
    fn resolve_extends(&mut self) {
        for (target, methods) in std::mem::take(&mut self.pending_extends) {
            if self.classes.contains_key(&target) {
                let table = self.class_methods.entry(target).or_default();
                for (method, node) in methods {
                    let exists = table.iter().any(|(declared, _)| {
                        crate::overload::same_fn_name(declared, &method)
                    });
                    if !exists {
                        table.push((method, node));
                    }
                }
            } else if self.records.contains_key(&target) {
                let table = self.extend_methods.entry(target).or_default();
                for (method, node) in methods {
                    let exists = table.iter().any(|(declared, _)| {
                        crate::overload::same_fn_name(declared, &method)
                    });
                    if !exists {
                        table.push((method, node));
                    }
                }
            }
        }
    }

    fn emit_program(&mut self, root: &Node) -> Result<(), String> {
        // 所有类型已登记：先决定每条 extend 落到类方法表还是记录扩展表。
        self.resolve_extends();
        if !self.variants.is_empty() {
            let entries: Vec<String> = self
                .variants
                .iter()
                .enumerate()
                .map(|(index, name)| format!("{name} = {index}"))
                .collect();
            self.lines
                .push(format!("enum {{ {} }};", entries.join(", ")));
            self.lines.push(String::new());
        }
        let records: Vec<(String, Vec<(String, String)>)> = self
            .records
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (name, fields) in &records {
            self.lines.push(format!("typedef struct {{"));
            for (field, ty) in fields {
                self.lines.push(format!("    {ty} {field};"));
            }
            self.lines.push(format!("}} {name};"));
        }
        // 接口：默认方法生成 hi_iface_Interface_method(hi_cls_Class self, ...)
        let interface_names: Vec<String> = self.interfaces.keys().cloned().collect();

        // 类：typedef struct + 方法函数（静态分派）
        let mut class_names: Vec<String> = self.classes.keys().cloned().collect();
        class_names.sort();
        for name in &class_names {
            let fields = &self.classes[name];
            let cname = format!("hi_cls_{name}");
            if fields.is_empty() {
                self.lines.push(format!("typedef struct {{ char _empty; }} {cname};"));
            } else {
                self.lines.push("typedef struct {".to_string());
                for (field, ty) in fields {
                    self.lines
                        .push(format!("    {ty} {field};"));
                }
                self.lines.push(format!("}} {cname};"));
            }
        }
        self.lines.push(String::new());

        if !records.is_empty() {
            self.lines.push(String::new());
        }
        for (name, fields) in &records {
            self.emit_record_printer(name, fields);
        }
        // 方法体（extend / 接口默认 / 类方法）可能引用顶层变量，而顶层变量的
        // `static` 声明要等入口语句生成完才知道类型与种类。所以方法定义先攒在
        // 一段连续区间里，等全局声明落地后再拼回同一位置——否则方法体里的
        // `return g;` 排在 `static hi_int g;` 之前，C 侧直接 `use of undeclared
        // identifier`（LLVM 侧见 llvm.rs 的同一处调整）。
        let methods_start = self.lines.len();
        // extend 方法：hi_ext_Record_method(Record self, ...)
        let mut extend_names: Vec<String> = self.extend_methods.keys().cloned().collect();
        extend_names.sort();
        for record in &extend_names {
            let methods = self.extend_methods[record].clone();
            for (method, node) in &methods {
                self.emit_extend_method(record, method, node)?;
            }
        }

        // 接口默认方法：为每个实现了该接口的类各生成一份
        for interface in &interface_names {
            let methods = self.interfaces[interface].clone();
            let mut implementors: Vec<String> = self
                .class_implements
                .iter()
                .filter(|(_, list)| list.contains(interface))
                .map(|(name, _)| name.clone())
                .collect();
            implementors.sort();
            for class in &implementors {
                let implemented = self
                    .class_methods
                    .get(class)
                    .map(|list| list.iter().map(|(m, _)| m.clone()).collect::<Vec<_>>())
                    .unwrap_or_default();
                for (method, node) in &methods {
                    if implemented
                        .iter()
                        .any(|m| crate::overload::same_fn_name(m, method))
                    {
                        continue; // 类自己实现了，优先用自己的
                    }
                    self.emit_iface_method(class, interface, method, node)?;
                }
            }
        }

        // 类方法：静态分派，第一个参数是 self
        for name in &class_names {
            let fields = self.classes[name].clone();
            let methods = self.class_methods.get(name).cloned().unwrap_or_default();
            for (method, node) in &methods {
                self.emit_class_method(name, &fields, method, node)?;
            }
        }

        // 方法定义整段挪出来，等全局声明排好序再插回去（见上面的注释）。
        let method_defs: Vec<String> = self.lines.split_off(methods_start);

        // 顶层变量只有被函数体引用时才提升成全局：其余保持入口函数里的局部变量。
        self.exported = crate::lower::names_used_in_functions(root);
        // 先登记所有函数的返回类型：顶层初始化表达式可能调用用户函数，
        // 而 fn_returns 原本是在 emit_fn 里才填的（函数体要晚于入口语句生成）。
        for item in &root.children {
            if item.kind == NodeKind::Fn {
                self.pre_register_fn_returns(item);
            }
        }
        // 顶层语句（入口函数体）先于函数体生成：这里的 let/var 要提升成全局变量，
        // 函数体里才查得到它们的类型登记（见 reset_var_types）。
        let body_start = self.lines.len();
        self.indent = 1;
        self.line("hi_init();".to_string());
        for item in &root.children {
            if matches!(
                item.kind,
                NodeKind::Fn
                | NodeKind::TypeAlias
                | NodeKind::Import
                | NodeKind::Record
                | NodeKind::Class
                | NodeKind::Interface
                | NodeKind::Extend
                | NodeKind::Namespace
                | NodeKind::Using
                | NodeKind::Test
            ) {
                continue;
            }
            // 只有**直接的**顶层声明才提升成全局；顶层 if / while 体里的声明留在块内
            // （块自己会把 at_global_scope 关掉，这里再兜一层）。
            self.at_global_scope = item.kind == NodeKind::Decl;
            self.emit_stmt(item)?;
        }
        self.at_global_scope = false;
        // 用户写的 main：解释器在顶层语句之后调用它，C 侧把它的函数体内联进入口，
        // 于是产物里只有一个 int main(void)（入口签名见 0016 / 本条注释）。
        if let Some(main) = self.user_main(root) {
            self.emit_user_main_body(&main)?;
        }
        self.line("return 0;".to_string());
        let main_body: Vec<String> = self.lines.split_off(body_start);

        // 用户函数的原型要**统一发在所有函数定义之前**。
        //
        // 定义按源码顺序生成，而调用可以写在被调用函数之前：
        //   fn relay() { show() }
        //   fn show()  { print(1) }
        // 只把原型紧贴各自的定义发（旧做法）时，relay 里的 show() 仍然
        // 「call to undeclared function」（0034 同类缺陷）。函数互相调用必踩。
        //
        // 位置与 ir_to_c 同口径：全局声明之前、方法定义之前——方法体也可能
        // 调用定义在后面的顶层函数。
        let user_main_start = self.user_main(root).map(|node| node.start);
        let mut prototypes: Vec<String> = Vec::new();
        for item in &root.children {
            if item.kind != NodeKind::Fn || Some(item.start) == user_main_start {
                continue;
            }
            // 返回类型必须**按定义顺序结算并把结果写回 `fn_returns`**：
            // 无标注函数的 void 判定会互相参照（`fn a() { b() }` 的签名取决于
            // b 是不是 None），不结算就会「原型算一次、定义再算一次算出不同的
            // 返回类型」，C 侧报 `conflicting types for 'a'`。
            let ret = self.return_ctype(item);
            self.fn_returns.insert(self.definition_name(item), ret.clone());
            prototypes.push(self.fn_prototype(item, &ret));
        }
        // 闭包原型（`hi_lam_N` / `hi_lamv_N`）和用户函数原型是**同一轮**、同一个位置：
        // 闭包体要等函数体全部生成完才齐（顶层 `let f = (x) => x + 1`，而
        // `fn g` 的函数体里调用 `f(1)`），所以这里只记下插入点，稍后回填。
        // 值打印器（`hi_valprint_N`）同理，见下面回填那一段。
        // 位置：紧贴函数原型之后、空行之前——两条 C 路径的产物才对得上。
        let function_prototypes = !prototypes.is_empty();
        self.lines.extend(prototypes);
        let proto_insert_at = self.lines.len();
        if function_prototypes {
            self.lines.push(String::new());
        }
        // 全局变量声明必须排在所有函数定义之前（函数体里要引用它们）
        let global_decls = std::mem::take(&mut self.global_decls);
        for decl in &global_decls {
            self.lines.push(decl.clone());
        }
        if !global_decls.is_empty() {
            self.lines.push(String::new());
        }
        // 方法定义（在全局声明之后：方法体可以读这些全局）
        self.lines.extend(method_defs);
        // 函数体（用户 main 已内联，不再单独生成）
        for item in &root.children {
            if item.kind == NodeKind::Fn && Some(item.start) != user_main_start {
                self.emit_fn(item)?;
            }
        }
        // 闭包原型的回填：此时所有函数体 / 方法体都已生成，闭包表齐了。
        // 只发定义（下面那段）而不发原型时，定义之前的调用点就是
        // `call to undeclared function 'hi_lam_0'`——0034 修用户函数原型时漏掉的闭包版。
        //
        // **值打印器原型（`hi_valprint_N`）走同一处**：同一条缺陷的第三例。凡是
        // 「定义排在所有函数之后、调用点可能在函数体里」的辅助函数，都必须在
        // 这一轮拿原型；新增同类定义时忘了这一步，就是下一次「use of undeclared
        // identifier」。与它们同批的辅助定义还有：`hi_lam_N` / `hi_lamv_N`
        // （已有原型）、`hi_valprint_N`（本条），以及 `hi_cls_*` / `hi_ext_*`
        // 方法（互相调用同样缺原型，见提交说明里的清单）。
        // 顺序必须与 `ir_to_c` 完全一致：闭包 → 方法 → 值打印器。三者各自
        // 受「定义在函数之后」影响的方式不同，但都靠这一轮拿到原型。
        let mut extra_prototypes = std::mem::take(&mut self.lambda_prototypes);
        extra_prototypes.extend(std::mem::take(&mut self.method_prototypes));
        extra_prototypes.extend(std::mem::take(&mut self.val_printer_prototypes));
        if !extra_prototypes.is_empty() {
            // 没有用户函数原型时，空行得由这一段自己补，否则和 ir_to_c 的产物差一行。
            if !function_prototypes {
                extra_prototypes.push(String::new());
            }
            self.lines
                .splice(proto_insert_at..proto_insert_at, extra_prototypes);
        }
        // lambda 的静态函数定义（必须在 main 之前）
        for def in std::mem::take(&mut self.lambda_defs) {
            self.lines.push(def);
            self.lines.push(String::new());
        }
        // 值槽打印器（Map / MapEntry 的打印回调）同样必须在 main 之前
        for def in std::mem::take(&mut self.val_printer_defs) {
            for line in def.lines() {
                self.lines.push(line.to_string());
            }
        }
        self.lines.push("int main(void) {".to_string());
        self.lines.extend(main_body);
        self.lines.push("}".to_string());
        Ok(())
    }

    /// 程序里用户写的 main（无参）。重载表取第一条声明，与解释器的 run_entry_main 一致。
    fn user_main(&self, root: &Node) -> Option<Node> {
        root.children
            .iter()
            .find(|item| {
                item.kind == NodeKind::Fn
                    && item.text.as_deref() == Some("main")
                    && !item.children.iter().any(|c| c.kind == NodeKind::Param)
            })
            .cloned()
    }

    /// 把用户 main 的函数体内联进入口函数。
    ///
    /// - main()             → 执行完函数体后落到入口末尾的 return 0;
    /// - main() -> Integer  → 函数体的值作进程退出码（与 LLVM 后端同一口径；
    ///   解释器目前忽略这个返回值，见 docs/decisions/0016-c-backend.md）。
    fn emit_user_main_body(&mut self, node: &Node) -> Result<(), String> {
        let body = crate::eval::body_for(node)
            .ok_or_else(|| "main 缺少函数体".to_string())?
            .clone();
        let ret = self.return_ctype(node);
        if ret == "hi_int" || ret == "int" {
            // 函数体末项的值就是退出码（落到入口末尾的 return 0 之前一定已经返回）
            self.emit_body(&body, "int")?;
        } else {
            // 入口是 int main(void)：main 内裸 return 要落成 return 0;（不是非法的 return;）
            self.entry_main_void = true;
            self.emit_body(&body, "void")?;
            self.entry_main_void = false;
            // emit_body 在末尾补的 return; 会让 int main(void) 报 -Wreturn-type，
            // 换成入口自己最后那句 return 0; —— 这里直接丢掉这一行。
            if self.lines.last().is_some_and(|line| line.trim() == "return;") {
                self.lines.pop();
            }
        }
        Ok(())
    }

    /// 只登记返回类型（不动变量表），供入口语句调用用户函数时查表。
    fn pre_register_fn_returns(&mut self, node: &Node) {
        let name = self.definition_name(node);
        let ret = self.return_ctype(node);
        self.fn_returns.insert(name.clone(), ret.clone());
        if ret == "hi_map" {
            if let Some(value) = Self::return_annotation_of(node)
                .and_then(|annotation| self.map_value_of_annotation(annotation))
            {
                self.fn_map_values.insert(name.clone(), value);
            }
        }
        if ret == "hi_rlist" {
            if let Some(record) = Self::return_annotation_of(node)
                .and_then(|annotation| self.record_element_of_annotation(annotation))
            {
                self.fn_rlist_returns.insert(name, record);
            }
        }
    }

    /// 生成 hi_print_<记录>(值) —— 与解释器的 Display 完全一致。
    fn emit_record_printer(&mut self, name: &str, fields: &[(String, String)]) {
        self.lines
            .push(format!("static void hi_print_{name}({name} v) {{"));
        self.lines
            .push(format!("    hi_print_str(\"{name} {{\");"));
        for (index, (field, ty)) in fields.iter().enumerate() {
            let prefix = if index == 0 {
                " ".to_string()
            } else {
                ", ".to_string()
            };
            self.lines.push(format!(
                "    hi_print_str(\"{prefix}{field}: \");"
            ));
            if ty == "hi_val" {
                // MapEntry.value 是值槽：记录自己的打印器不知道 V，交给运行时按标签打印
                self.lines
                    .push(format!("    hi_print_val_any(&v.{field});"));
                continue;
            }
            let printer = match ty.as_str() {
                "hi_float" => "hi_print_float",
                "const char*" => "hi_print_str",
                "int" => "hi_print_bool",
                _ => "hi_print_int",
            };
            self.lines.push(format!("    {printer}(v.{field});"));
        }
        self.lines.push("    hi_print_str(\" }\");".to_string());
        self.lines.push("}".to_string());
        self.lines.push(String::new());
    }

    /// 接口默认方法：hi_cls_Class_method(hi_cls_Class self, ...)。
    fn emit_iface_method(
        &mut self,
        class: &str,
        _interface: &str,
        method: &str,
        node: &Node,
    ) -> Result<(), String> {
        let ctype = format!("hi_cls_{class}");
        let fields = self.classes.get(class).cloned().unwrap_or_default();
        self.reset_var_types();
        let mut params = vec![format!("{ctype} self")];
        self.class_vars.insert("self".to_string(), class.to_string());
        for (field, ty) in &fields {
            self.declare_typed(field, ty);
        }
        for param in node.children.iter().filter(|c| c.kind == NodeKind::Param) {
            let name = param.text.clone().unwrap_or_default();
            let ty = self.ctype_of(param);
            self.declare_typed(&name, &ty);
            self.declare_param_map_values(param, &name, &ty);
            if ty == "hi_rlist" {
                if let Some(record) = Self::annotation_of(param)
                    .and_then(|annotation| self.record_element_of_annotation(annotation))
                {
                    self.record_lists.insert(name.clone(), record);
                }
            }
            params.push(format!("{ty} {name}"));
        }
        let ret = self.return_ctype(node);
        self.method_returns
            .insert((class.to_string(), method.to_string()), ret.clone());
        // 方法之间可以互相调用（`self.other()`），而定义按声明顺序发射：
        // 先声明、后定义的那个就是 `call to undeclared function`。原型用**与定义
        // 同一份** `ret` + `params`，与闭包原型一起回填到用户函数原型之后。
        self.method_prototypes
            .push(format!("{ret} {ctype}_{method}({});", params.join(", ")));
        self.lines.push(format!(
            "{ret} {ctype}_{method}({}) {{",
            params.join(", ")
        ));
        self.indent += 1;
        for (field, ty) in &fields {
            self.lines
                .push(format!("    {ty} {field} = self.{field};"));
        }
        let _ = &fields;
        if let Some(body) = crate::eval::body_for(node) {
            self.emit_body(body, &ret)?;
        } else {
            self.line(format!("return {};", zero_of_ctype(&ret)));
        }
        self.indent -= 1;
        self.lines.push("}".to_string());
        self.lines.push(String::new());
        Ok(())
    }

    /// extend 方法：hi_ext_Record_method(Record self, ...)，字段在方法体内可见。
    fn emit_extend_method(
        &mut self,
        record: &str,
        method: &str,
        node: &Node,
    ) -> Result<(), String> {
        let fields = self.records.get(record).cloned().unwrap_or_default();
        self.reset_var_types();
        let mut params = vec![format!("{record} self")];
        self.record_vars.insert("self".to_string(), record.to_string());
        for (field, ty) in &fields {
            self.declare_typed(field, ty);
        }
        for param in node.children.iter().filter(|c| c.kind == NodeKind::Param) {
            let name = param.text.clone().unwrap_or_default();
            let ty = self.ctype_of(param);
            self.declare_typed(&name, &ty);
            self.declare_param_map_values(param, &name, &ty);
            if ty == "hi_rlist" {
                if let Some(element) = Self::annotation_of(param)
                    .and_then(|annotation| self.record_element_of_annotation(annotation))
                {
                    self.record_lists.insert(name.clone(), element);
                }
            }
            params.push(format!("{ty} {name}"));
        }
        let ret = self.return_ctype(node);
        self.method_returns
            .insert((record.to_string(), method.to_string()), ret.clone());
        // extend 方法之间同样可以互相调用（`self.b()`），见 `method_prototypes`。
        self.method_prototypes
            .push(format!("{ret} hi_ext_{record}_{method}({});", params.join(", ")));
        self.lines.push(format!(
            "{ret} hi_ext_{record}_{method}({}) {{",
            params.join(", ")
        ));
        self.indent += 1;
        for (field, ty) in &fields {
            self.lines
                .push(format!("    {ty} {field} = self.{field};"));
        }
        if let Some(body) = crate::eval::body_for(node) {
            self.emit_body(body, &ret)?;
        } else {
            self.line(format!("return {};", zero_of_ctype(&ret)));
        }
        self.indent -= 1;
        self.lines.push("}".to_string());
        self.lines.push(String::new());
        Ok(())
    }

    /// 类方法：hi_cls_X_method(hi_cls_X self, ...)，方法体内字段直接可见。
    fn emit_class_method(
        &mut self,
        class: &str,
        fields: &[(String, String)],
        method: &str,
        node: &Node,
    ) -> Result<(), String> {
        let ctype = format!("hi_cls_{class}");
        self.reset_var_types();
        let mut params = vec![format!("{ctype} self")];
        self.class_vars.insert("self".to_string(), class.to_string());
        for (field, ty) in fields {
            self.declare_typed(field, ty);
        }
        for param in node.children.iter().filter(|c| c.kind == NodeKind::Param) {
            let name = param.text.clone().unwrap_or_default();
            let ty = self.ctype_of(param);
            self.declare_typed(&name, &ty);
            self.declare_param_map_values(param, &name, &ty);
            if ty == "hi_rlist" {
                if let Some(element) = Self::annotation_of(param)
                    .and_then(|annotation| self.record_element_of_annotation(annotation))
                {
                    self.record_lists.insert(name.clone(), element);
                }
            }
            params.push(format!("{ty} {name}"));
        }
        let ret = self.return_ctype(node);
        self.method_returns.insert(
            (
                class.to_string(),
                crate::overload::canonical_fn_name(method),
            ),
            ret.clone(),
        );
        // 与方法 / extend 同一处理：类方法之间可以互相调用（`self.other()`），
        // 接口默认方法也会调实现类方法，定义在后就是「undeclared function」。
        self.method_prototypes
            .push(format!("{ret} {ctype}_{method}({});", params.join(", ")));
        self.lines.push(format!(
            "{ret} {ctype}_{method}({}) {{",
            params.join(", ")
        ));
        self.indent += 1;
        // 字段绑定为局部变量，方法体里直接可见
        for (field, ty) in fields {
            self.lines
                .push(format!("    {ty} {field} = self.{field};"));
        }
        if let Some(body) = crate::eval::body_for(node) {
            self.emit_body(body, &ret)?;
        } else {
            self.line(format!("return {};", zero_of_ctype(&ret)));
        }
        self.indent -= 1;
        self.lines.push("}".to_string());
        self.lines.push(String::new());
        Ok(())
    }

    /// 某条函数声明在产物里的名字：重载时是 mangling 后的唯一名字，单条声明就是原名。
    fn definition_name(&self, node: &Node) -> String {
        self.overloads
            .declaration_name(node.start)
            .map(|name| name.to_string())
            .or_else(|| node.text.clone())
            .unwrap_or_default()
    }

    /// 调用点决议出的 C 函数名。非重载直接原名；重载决议失败就是编译错误，
    /// 错误文案与 check / 解释器用的是同一份（overload::ResolveError）。
    fn call_target(&self, name: &str, call: &Node) -> Result<String, String> {
        // 非重载也可能被折叠名调用：resolve_call 会翻回声明名；只有真正的重载
        // 才消费实参类型（非重载不会因为实参未知而报错）。
        let arg_types = self.typer.arg_types(call);
        self.overloads
            .resolve_call(name, &arg_types)
            .map_err(|error| error.to_string())
    }

    /// 只用于类型推导：决议失败时返回 None（诊断由 emit_call 统一报）。
    fn call_target_or_none(&self, name: &str, call: &Node) -> Option<String> {
        self.call_target(name, call).ok()
    }

    /// 方法调用点可以写折叠后的名字，但产物里的符号必须用声明处的名字。
    fn declared_method_name(&self, class: &str, method: &str) -> String {
        if let Some(methods) = self.class_methods.get(class) {
            if let Some(name) = crate::overload::declared_fn_name(
                methods.iter().map(|(name, _)| name.as_str()),
                method,
            ) {
                return name.to_string();
            }
        }
        if let Some(interfaces) = self.class_implements.get(class) {
            for interface in interfaces {
                if let Some(methods) = self.interfaces.get(interface) {
                    if let Some(name) = crate::overload::declared_fn_name(
                        methods.iter().map(|(name, _)| name.as_str()),
                        method,
                    ) {
                        return name.to_string();
                    }
                }
            }
        }
        method.to_string()
    }

    /// 函数集合只登记声明名；调用点可能写折叠后的另一种写法。
    fn has_fn(&self, name: &str) -> bool {
        self.fns.contains(name)
            || crate::overload::fold_first_case(name)
                .is_some_and(|folded| self.fns.contains(&folded))
    }

    fn declared_extend_name(&self, record: &str, method: &str) -> String {
        self.extend_methods
            .get(record)
            .and_then(|methods| {
                crate::overload::declared_fn_name(
                    methods.iter().map(|(name, _)| name.as_str()),
                    method,
                )
            })
            .map(|name| name.to_string())
            .unwrap_or_else(|| method.to_string())
    }

    fn emit_fn(&mut self, node: &Node) -> Result<(), String> {
        let name = self.definition_name(node);
        self.reset_var_types();
        let mut params: Vec<(String, String)> = Vec::new();
        for param in node.children.iter().filter(|c| c.kind == NodeKind::Param) {
            let param_name = param.text.clone().unwrap_or_default();
            let ty = self.ctype_of(param);
            self.declare_typed(&param_name, &ty);
            self.declare_param_map_values(param, &param_name, &ty);
            if ty == "hi_rlist" {
                if let Some(record) = Self::annotation_of(param)
                    .and_then(|annotation| self.record_element_of_annotation(annotation))
                {
                    self.record_lists.insert(param_name.clone(), record);
                }
            }
            params.push((param_name, ty));
        }
        // 记录载荷只在 let 标注处解析：返回 Result<记录, ...> 的函数暂不支持
        if let Some(annotation) = Self::return_annotation_of(node) {
            if annotation.text.as_deref() == Some("Result") {
                let ok = annotation
                    .children
                    .first()
                    .and_then(|ty| ty.text.clone())
                    .unwrap_or_default();
                if self.records.contains_key(&ok) {
                    return Err(format!(
                        "C 后端暂不支持返回 Result<{ok}, ...>：记录载荷只在 let 标注处落地（见 docs/stdlib/core/json.md「原生后端边界」）"
                    ));
                }
            }
        }
        let ret = self.return_ctype(node);
        self.fn_returns.insert(name.clone(), ret.clone());
        if ret == "hi_map" {
            if let Some(value) = Self::return_annotation_of(node)
                .and_then(|annotation| self.map_value_of_annotation(annotation))
            {
                self.fn_map_values.insert(name.clone(), value);
            }
        }
        if ret == "hi_rlist" {
            if let Some(record) = Self::return_annotation_of(node)
                .and_then(|annotation| self.record_element_of_annotation(annotation))
            {
                self.fn_rlist_returns.insert(name.clone(), record);
            }
        }
        let signature: Vec<String> = params
            .iter()
            .map(|(n, t)| format!("{t} {n}"))
            .collect();

        // 原型已经在**所有函数定义之前**统一发过一轮（见 emit_program 里的 prototypes 段）：
        // 原地再发一份只是重复，真正的声明要靠那一轮。
        // 定义
        self.lines
            .push(format!("{ret} {name}({}) {{", signature.join(", ")));
        self.indent = 1;
        let body = crate::eval::body_for(&node)
            .ok_or_else(|| format!("函数 {name} 缺少函数体"))?
            .clone();
        self.emit_body(&body, &ret)?;
        self.indent = 0;
        self.lines.push("}".to_string());
        self.lines.push(String::new());
        Ok(())
    }

    /// 用户函数的 C 原型（`返回 名字(形参类型 形参名, ...);`）。
    ///
    /// `ret` 由调用方结算好后传入（见 `emit_program` 的原型段），形参类型与
    /// `emit_fn` 用**同一套推导**（`ctype_of` + 同一个 `definition_name`），
    /// 否则原型与定义不一致时 C 侧报 `conflicting types for 'f'`。
    fn fn_prototype(&self, node: &Node, ret: &str) -> String {
        let name = self.definition_name(node);
        let params: Vec<String> = node
            .children
            .iter()
            .filter(|child| child.kind == NodeKind::Param)
            .map(|param| {
                format!(
                    "{} {}",
                    self.ctype_of(param),
                    param.text.clone().unwrap_or_default()
                )
            })
            .collect();
        format!("{ret} {name}({});", params.join(", "))
    }

    fn emit_body(&mut self, body: &Node, ret: &str) -> Result<(), String> {
        // 嵌套生成（lambda 体、main 内联）不能把上层函数的返回类型带走：
        // return 语句按当前函数声明的返回类型生成，方法 / lambda / 入口全部经过这里。
        let saved = std::mem::replace(&mut self.current_ret, ret.to_string());
        let result = self.emit_body_inner(body, ret);
        self.current_ret = saved;
        result
    }

    fn emit_body_inner(&mut self, body: &Node, ret: &str) -> Result<(), String> {
        if body.kind == NodeKind::Block {
            let count = body.children.len();
            // 同一层里的显式 return 之后，后续语句不可达：它们按普通语句生成，
            // 不再当作函数尾表达式（否则 return 后紧跟的 print 会被生成
            // 「return <void 表达式>」，C / IR 都过不了）。
            let mut dead = false;
            for (index, stmt) in body.children.iter().enumerate() {
                let is_last = index + 1 == count;
                // 末位表达式即返回值
                if !dead && is_last && ret != "void" {
                    if stmt.kind == NodeKind::ExprStmt {
                        if let Some(inner) = stmt.children.first() {
                            // return 是语句（交给 emit_stmt）；其余一元运算（-x / not / ~x）
                            // 都是值，作为尾表达式返回（`-1` 曾经被误判成语句而丢成 0）
                            let is_return = inner.kind == NodeKind::Unary
                                && inner.text.as_deref() == Some("return");
                            if !is_return {
                                self.emit_tail(inner)?;
                                continue;
                            }
                        }
                    }
                    if matches!(stmt.kind, NodeKind::If | NodeKind::While | NodeKind::Switch) {
                        self.emit_tail(stmt)?;
                        continue;
                    }
                }
                self.emit_stmt(stmt)?;
                if stmt_is_return(stmt) {
                    dead = true;
                }
            }
            if ret == "void" {
                self.line("return;".to_string());
            } else {
                // 保证所有控制路径都有返回值（switch 完整覆盖时不可达）
                let fallback = self.default_return(ret);
                self.line(format!("return {fallback};"));
            }
        } else if ret != "void" {
            self.emit_tail(body)?;
        } else {
            self.emit_stmt(body)?;
        }
        Ok(())
    }

    /// 以"值"的身份发射一个表达式或 if 表达式：生成 return。
    fn emit_tail(&mut self, node: &Node) -> Result<(), String> {
        // 显式 return 出现在尾位置（if 分支、块末位）时按 return 语句生成
        if node.kind == NodeKind::Unary && node.text.as_deref() == Some("return") {
            return self.emit_return(node);
        }
        if node.kind == NodeKind::If {
            return self.emit_if_with(node, |backend, branch| backend.emit_tail(branch));
        }
        if node.kind == NodeKind::Switch {
            return self.emit_switch_with(node, |backend, arm| backend.emit_tail(arm));
        }
        if node.kind == NodeKind::Block {
            // 块作尾表达式：值取最后一条表达式语句
            let count = node.children.len();
            self.line("{".to_string());
            self.indent += 1;
            let mut dead = false;
            for (index, stmt) in node.children.iter().enumerate() {
                let is_last = index + 1 == count;
                if !dead && is_last {
                    if stmt.kind == NodeKind::ExprStmt {
                        if let Some(inner) = stmt.children.first() {
                            self.emit_tail(inner)?;
                            continue;
                        }
                    }
                    self.emit_tail(stmt)?;
                    continue;
                }
                self.emit_stmt(stmt)?;
                if stmt_is_return(stmt) {
                    dead = true;
                }
            }
            self.indent -= 1;
            self.line("}".to_string());
            return Ok(());
        }
        let value = self.emit_expr(node)?;
        if !value.is_empty() {
            self.line(format!("return {value};"));
        } else {
            self.line("return;".to_string());
        }
        Ok(())
    }

    /// 形参的类型：按声明里的类型注解映射，record / class / List 都能落地。
    fn ctype_of(&self, node: &Node) -> String {
        let annotation = Self::annotation_of(node);
        let Some(annotation) = annotation else {
            return "const char*".to_string();
        };
        let name = annotation.text.clone().unwrap_or_default();
        if self.union_types.contains(&name) {
            return "hi_int".to_string();
        }
        self.ctype_of_type_node(annotation)
    }

    /// 无返回标注时，函数体的**块尾**是不是「只做副作用」的调用。
    ///
    /// 解释器对 `fn show() { print(1) }` 返回 None；两个直译后端此前一律默认
    /// `const char*`，于是块尾调用被生成成 `return hi_print_int(1); hi_nl();;`
    /// ——C 侧报「returning 'void'」，LLVM 侧报「无法把 void 提升到 i8*」。
    /// 这里只在「无标注 + 块尾是 unit 调用」这一种组合上把返回值定为 None，
    /// 其余无标注函数（`fn f() { "hi" }`）仍按 Text，既有行为不变。
    ///
    /// 判断是**纯语法**的保守近似：只认 print / write / Log.setLevel 与已登记为
    /// void 的用户函数 / 方法。块尾是 if / switch 时不展开——那需要逐分支判断，
    /// 而解释器对它的返回值本来就不可依赖。
    fn tail_is_unit_expr(&self, node: &Node) -> bool {
        let Some(body) = crate::eval::body_for(node) else {
            return false;
        };
        let mut tail = body;
        loop {
            match tail.kind {
                NodeKind::Block => match tail.children.last() {
                    Some(last) => tail = last,
                    None => return false,
                },
                NodeKind::ExprStmt => match tail.children.first() {
                    Some(inner) => tail = inner,
                    None => return false,
                },
                _ => break,
            }
        }
        self.expr_is_unit_call(tail)
    }

    /// 这个表达式求值后是不是 Unit（没有值可返回）。
    fn expr_is_unit_call(&self, expr: &Node) -> bool {
        if expr.kind != NodeKind::Call {
            return false;
        }
        let Some(callee) = expr.children.first() else {
            return false;
        };
        if callee.kind == NodeKind::Name {
            let name = callee.text.clone().unwrap_or_default();
            if name == "print" || name == "write" {
                return true;
            }
            // 用户函数：`-> None`，或者同样无标注、块尾也是副作用的（已登记为 void）
            return self.fn_returns.get(&name).is_some_and(|ty| ty == "void");
        }
        if callee.kind == NodeKind::Member {
            let base = callee
                .children
                .first()
                .and_then(|receiver| receiver.text.clone())
                .unwrap_or_default();
            let method = crate::overload::canonical_fn_name(
                callee
                    .text
                    .clone()
                    .unwrap_or_default()
                    .trim_start_matches("?.")
                    .trim_start_matches('.'),
            );
            if base == "Log" && method == "setLevel" {
                return true;
            }
            // 类 / 记录上的方法：返回类型已在 emit_*_method 里登记
            for owner in [self.class_vars.get(&base), self.record_vars.get(&base)]
                .into_iter()
                .flatten()
            {
                if self
                    .method_returns
                    .get(&(owner.clone(), method.clone()))
                    .is_some_and(|ty| ty == "void")
                {
                    return true;
                }
            }
        }
        false
    }

    fn return_ctype(&self, node: &Node) -> String {
        let annotation = Self::return_annotation_of(node);
        let Some(annotation) = annotation else {
            // 无返回标注：块尾只做副作用时按 None（见 tail_is_unit_expr）
            if self.tail_is_unit_expr(node) {
                return "void".to_string();
            }
            return "const char*".to_string();
        };
        let name = annotation.text.clone().unwrap_or_default();
        if name == "Result" || name.starts_with("Result<") {
            return "hi_result".to_string();
        }
        if name == "None" {
            return "void".to_string();
        }
        if self.union_types.contains(&name) {
            return "hi_int".to_string();
        }
        self.ctype_of_type_node(annotation)
    }

    /// 返回值类型的零值（保证所有控制路径都有 return）。
    fn default_return(&self, ty: &str) -> String {
        if self.records.contains_key(ty) {
            return format!("({ty}){{0}}");
        }
        if let Some(class) = ty.strip_prefix("hi_cls_") {
            if self.classes.contains_key(class) {
                return format!("({ty}){{0}}");
            }
        }
        match ty {
            "hi_ilist" => "(hi_ilist){ 0, 0 }".to_string(),
            "hi_slist" => "(hi_slist){ 0, 0 }".to_string(),
            "hi_rlist" => "(hi_rlist){ 0, 0 }".to_string(),
            "hi_map" => "(hi_map){ 0, 0, 0 }".to_string(),
            "hi_datetime" => "(hi_datetime){ 0, 0 }".to_string(),
            "hi_duration" => "(hi_duration){ 0 }".to_string(),
            "hi_vlist" => "(hi_vlist){ 0, 0 }".to_string(),
            "hi_dt_result" => "(hi_dt_result){ 0, { 0, 0 }, 0 }".to_string(),
            "hi_str_result" => "(hi_str_result){ 0, 0, 0 }".to_string(),
            "hi_slist_result" => "(hi_slist_result){ 0, { 0, 0 }, 0 }".to_string(),
            "hi_opt_int" => "(hi_opt_int){ 0, 0 }".to_string(),
            "hi_opt_str" => "(hi_opt_str){ 0, 0 }".to_string(),
            "hi_result" => "(hi_result){ 0, 0, 0, 0 }".to_string(),
            "hi_regex_result" => "(hi_regex_result){ 0, 0, 0 }".to_string(),
            "hi_json_result" => "(hi_json_result){ 0, 0, 0, 0, 0, 0 }".to_string(),
            "hi_json_str_result" => "(hi_json_str_result){ 0, 0, 0, 0, 0, 0 }".to_string(),
            "hi_json_error" => "(hi_json_error){ 0, 0, 0, 0 }".to_string(),
            other => zero_of_ctype(other).to_string(),
        }
    }

    /// `return <expr>` / 裸 `return`：按当前函数的返回类型生成。
    ///
    /// - 非 void：`return <expr>;`，无值时给零值（保持所有控制路径都有 return）；
    /// - void：`return;`，带了表达式也只求值不返回（与解释器丢弃值的口径一致）。
    fn emit_return(&mut self, node: &Node) -> Result<(), String> {
        if self.current_ret.is_empty() {
            return Err("return 出现在函数之外".to_string());
        }
        if self.in_comptime {
            return Err(
                "comptime 块内的 return 只能作为块的最后一条语句（解释器把它当作块值）".to_string(),
            );
        }
        let ret = self.current_ret.clone();
        if ret == "void" {
            if let Some(value) = node.children.first() {
                // 与 emit_stmt 同一落法：print 这类调用返回的 C 文本自带分号，
                // 不能当普通表达式再包一层 (void)(…)；
                let code = self.emit_expr(value)?;
                if !code.is_empty() {
                    self.line(format!("{code};"));
                }
            }
            if self.entry_main_void {
                // 用户 main 被内联进 int main(void)：void 语义的 return 必须给值
                self.line("return 0;".to_string());
            } else {
                self.line("return;".to_string());
            }
            return Ok(());
        }
        match node.children.first() {
            Some(value) => {
                let code = self.emit_expr(value)?;
                self.line(format!("return {code};"));
            }
            None => {
                let fallback = self.default_return(&ret);
                self.line(format!("return {fallback};"));
            }
        }
        Ok(())
    }

    fn finish(&self) -> String {
        let mut out = String::new();
        out.push_str(RUNTIME);
        out.push('\n');
        if self.used_time {
            out.push_str(TIME_PRELUDE);
            out.push('\n');
        }
        if self.used_native {
            out.push_str(NATIVE_RUNTIME);
            out.push('\n');
        }
        for (name, items) in &self.arrays {
            // 元素是字符串字面量时用 const char*，否则是整数
            let is_str = items.iter().any(|v| v.trim_start().starts_with('"'));
            let elem = if is_str { "const char*" } else { "hi_int" };
            out.push_str(&format!(
                "static {elem} {name}[] = {{ {} }};\n",
                items.join(", ")
            ));
        }
        if !self.arrays.is_empty() {
            out.push('\n');
        }
        for line in &self.lines {
            out.push_str(line);
            out.push('\n');
        }
        out
    }

    fn emit_stmt(&mut self, node: &Node) -> Result<(), String> {
        match node.kind {
            NodeKind::Decl => self.emit_decl(node),
            // 语句位置的后置 when：条件成立才执行
            NodeKind::ExprStmt if is_postfix_when(node) => {
                let binary = node
                    .children
                    .first()
                    .ok_or_else(|| "when 缺少内容".to_string())?;
                let cond = self.emit_expr(&binary.children[1])?;
                self.line(format!("if ({cond}) {{"));
                self.indent += 1;
                // 分支体是一条语句：表达式求值后作为语句落地
                let code = self.emit_expr(&binary.children[0])?;
                if !code.is_empty() {
                    self.line(format!("{code};"));
                }
                self.indent -= 1;
                self.line("}".to_string());
                Ok(())
            }
            NodeKind::ExprStmt => {
                // break / continue 是带关键字文本、没有子节点的 ExprStmt（见 parser）。
                if let Some(keyword) = node.text.as_deref() {
                    if keyword == "break" || keyword == "continue" {
                        self.line(format!("{keyword};"));
                        return Ok(());
                    }
                }
                if let Some(inner) = node.children.first() {
                    if inner.kind == NodeKind::Unary && inner.text.as_deref() == Some("return") {
                        return self.emit_return(inner);
                    }
                    let value = self.emit_expr(inner)?;
                    if !value.is_empty() {
                        self.line(format!("{value};"));
                    }
                }
                Ok(())
            }
            NodeKind::If => self.emit_if(node),
            NodeKind::While => self.emit_while(node),
            NodeKind::For => self.emit_for(node),
            NodeKind::Switch => self.emit_switch(node),
            NodeKind::Block => {
                // 块里的 let/var 是局部变量：顶层语句区里的块（top-level if / while 体）
                // 不能把它们提升成全局，否则同名块变量会在文件作用域撞车。
                let outer_global = self.at_global_scope;
                self.at_global_scope = false;
                self.line("{".to_string());
                self.indent += 1;
                // 块内若解析了 JSON / 编译了正则，就在块入口记标记、出口归还句柄，
                // 这样循环体每轮都会释放，不会越跑越涨（见 cbackend_native.c）。
                let mark = if contains_native_alloc(node) {
                    let name = self.fresh();
                    self.line(format!("hi_int {name} = hi_native_mark();"));
                    Some(name)
                } else {
                    None
                };
                for stmt in &node.children {
                    self.emit_stmt(stmt)?;
                }
                if let Some(mark) = mark {
                    self.line(format!("hi_native_release({mark});"));
                }
                self.indent -= 1;
                self.line("}".to_string());
                self.at_global_scope = outer_global;
                Ok(())
            }
            NodeKind::TypeAlias
            | NodeKind::Import
            | NodeKind::Fn
            | NodeKind::Record
            | NodeKind::Class
            | NodeKind::Interface
            | NodeKind::Extend
            | NodeKind::Namespace
            | NodeKind::Using => Ok(()),
            // 语句位置的 comptime { ... }：求值一次后丢掉值（副作用仍只发生一次）
            NodeKind::Macro if node.text.is_none() => {
                let value = self.emit_expr(node)?;
                if !value.is_empty() {
                    self.line(format!("{value};"));
                }
                Ok(())
            }
            // 具名宏定义：生成期就展开掉了，没有运行期代码（与解释器同口径）
            NodeKind::Macro => Ok(()),
            // 裸表达式（switch 分支体、函数体末项等）
            NodeKind::Call | NodeKind::Binary | NodeKind::Unary | NodeKind::Literal
            | NodeKind::Name | NodeKind::Member | NodeKind::List | NodeKind::Quote
            | NodeKind::MacroCall => {
                let value = self.emit_expr(node)?;
                if !value.is_empty() {
                    self.line(format!("{value};"));
                }
                Ok(())
            }
            other => Err(format!(
                "C 后端暂不支持 {}（{:?}）",
                other.as_str(),
                other
            )),
        }
    }

    /// 声明：顶层（at_global_scope）时把变量提升成文件作用域全局，函数体里也能引用。
    ///
    /// 做法是先生成原有的一行 "T name = 值;"，再拆成
    ///   - 文件作用域声明 "static T name;"（进 global_decls，排在函数定义之前）
    ///   - 入口函数里的赋值 "name = 值;"（留在 int main(void) 里，保持源序）
    fn emit_decl(&mut self, node: &Node) -> Result<(), String> {
        // 解构声明 `var (a, b) = …`：元组只在解释器实现（第一阶段），明确报错。
        if node.text.is_none() {
            return Err({
                "元组解构（var (a, b) = …）目前只在解释器实现，C 后端尚未支持（见 \
                 docs/decisions/0004-syntax-baseline.md 「元组」）。请用 henosis run 运行"
                    .to_string()
            });
        }
        let name = node.text.clone().unwrap_or_default();
        if !self.at_global_scope || !self.exported.contains(&name) {
            return self.emit_decl_inner(node);
        }
        let start = self.lines.len();
        let result = self.emit_decl_inner(node);
        let produced: Vec<String> = self.lines.split_off(start);
        result?;
        self.hoist_global_decl(node, produced)
    }

    /// 把顶层声明的生成结果一分为二：声明进 global_decls，赋值留在入口函数里。
    fn hoist_global_decl(&mut self, node: &Node, produced: Vec<String>) -> Result<(), String> {
        let name = node.text.clone().unwrap_or_default();
        // 从后往前找第一条能拆的 "T name = 值;"：
        // let x = expr? 会先吐若干行临时变量，可拆的是最后一行。
        let mut split: Option<(usize, String, String)> = None;
        for (index, line) in produced.iter().enumerate().rev() {
            let trimmed = line.trim_end();
            let Some(body) = trimmed.strip_suffix(';') else {
                continue;
            };
            let Some(at) = body.find(" = ") else {
                continue;
            };
            let declarator = body[..at].trim();
            if declarator.is_empty() || !declarator.contains(' ') {
                continue;
            }
            split = Some((index, declarator.to_string(), body[at + 3..].to_string()));
            break;
        }
        let Some((index, declarator, value)) = split else {
            // 没有可拆的声明（例如命名 lambda：它落地成静态函数而不是变量）：
            // 原样留在入口函数里。
            self.lines.extend(produced);
            return Ok(());
        };
        self.global_decls.push(format!("static {declarator};"));
        let indent = produced[index]
            .len()
            .saturating_sub(produced[index].trim_start().len());
        let pad = " ".repeat(indent);
        for (position, line) in produced.into_iter().enumerate() {
            if position == index {
                self.lines.push(format!("{pad}{name} = {value};"));
            } else {
                self.lines.push(line);
            }
        }
        self.capture_global_reg(&name);
        Ok(())
    }

    fn emit_decl_inner(&mut self, node: &Node) -> Result<(), String> {
        let name = node.text.clone().unwrap_or_default();
        // let x = expr? —— 失败时原样向上返回
        let value_node = node.children.iter().rev().find(|c| {
            !matches!(
                c.kind,
                NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
            )
        });
        if let Some(value_node) = value_node {
            if value_node.kind == NodeKind::Postfix
                && value_node.text.as_deref() == Some("?")
            {
                let Some(inner) = value_node.children.first() else {
                    return Err("? 缺少操作数".into());
                };
                let rendered = self.emit_expr(inner)?;
                let holder = self.fresh();
                self.lines.push(format!(
                    "    hi_result {holder} = {rendered};"
                ));
                self.lines.push(format!(
                    "    if ({holder}.is_err) return {holder};"
                ));
                self.declare_int(&name);
                self.lines.push(format!(
                    "    hi_int {name} = {holder}.value;"
                ));
                return Ok(());
            }
        }
        let value_node = node.children.iter().rev().find(|c| {
            !matches!(
                c.kind,
                NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
            )
        });
        let Some(value_node) = value_node else {
            return Err(format!("声明 {name} 缺少初始值（C 后端要求显式初值）"));
        };
        // Result<记录, ...>：注解的 Ok 侧是记录名时走记录载荷（hi_result.obj）。
        let result_shape = self.result_shape_of_annotation(node);
        // Json.parse 的目标类型：记录载荷已落地；List / Map 仍然拒绝。
        if call_qualified(value_node).as_deref() == Some("Json.parse") {
            if let Some(annotation) = Self::annotation_of(node) {
                if annotation.text.as_deref() == Some("Result") {
                    let inner_name = annotation
                        .children
                        .first()
                        .and_then(|t| t.text.clone())
                        .unwrap_or_default();
                    if !inner_name.is_empty()
                        && inner_name != "Json"
                        && !self.records.contains_key(&inner_name)
                    {
                        return Err(format!(
                            "C 后端暂不支持带目标类型的 Json.parse（Result<{inner_name}>）：\
                             记录载荷只覆盖 Result<记录, JsonError>，List / Map 目标尚未落地；\
                             请改用 Json 目标类型 + at(...) 取字段，见 docs/stdlib/core/json.md「原生后端边界」"
                        ));
                    }
                }
            }
        }
        if let Some(shape) = result_shape {
            self.result_vars.insert(name.clone(), shape.clone());
            if call_qualified(value_node).as_deref() == Some("Json.parse") {
                let text = value_node
                    .children
                    .iter()
                    .skip(1)
                    .find(|c| c.kind == NodeKind::Param)
                    .and_then(|p| p.children.first())
                    .ok_or_else(|| "Json.parse 需要字符串实参".to_string())?;
                return self.emit_typed_json_parse(&name, &shape, text);
            }
            let value = self.emit_expr(value_node)?;
            self.line(format!("hi_result {name} = {value};"));
            return Ok(());
        }
        // 命名 lambda：把绑定名登记为静态函数的别名（见 0023）
        if value_node.kind == NodeKind::Lambda {
            let fn_name = self.emit_lambda(value_node)?;
            self.lambdas.insert(name.clone(), (fn_name, 0));
            return Ok(());
        }
        let value = self.emit_expr(value_node)?;
        let ty = self.expr_ctype(value_node);
        if self.classes.contains_key(&ty) {
            let ctype = format!("hi_cls_{ty}");
            self.line(format!("{ctype} {name} = {value};"));
            self.class_vars.insert(name.clone(), ty.clone());
            return Ok(());
        }
        // 函数返回 / 变量拷贝得到的类实例：expr_ctype 给的是 hi_cls_X
        if let Some(class) = ty.strip_prefix("hi_cls_") {
            if self.classes.contains_key(class) {
                let class = class.to_string();
                let ctype = format!("hi_cls_{class}");
                self.line(format!("{ctype} {name} = {value};"));
                self.class_vars.insert(name.clone(), class);
                return Ok(());
            }
        }
        if self.records.contains_key(&ty) {
            self.record_vars.insert(name.clone(), ty.clone());
            self.line(format!("{ty} {name} = {value};"));
            return Ok(());
        }
        if ty == "hi_datetime" {
            self.datetimes.insert(name.clone());
            self.line(format!("hi_datetime {name} = {value};"));
            return Ok(());
        }
        if ty == "hi_duration" {
            self.durations.insert(name.clone());
            self.line(format!("hi_duration {name} = {value};"));
            return Ok(());
        }
        if ty == "hi_dt_result" {
            self.dt_results.insert(name.clone());
            self.line(format!("hi_dt_result {name} = {value};"));
            return Ok(());
        }
        if ty == "hi_regex_result" {
            self.regex_results.insert(name.clone());
            self.line(format!("hi_regex_result {name} = {value};"));
            return Ok(());
        }
        if ty == "hi_json_result" {
            self.json_results.insert(name.clone());
            self.line(format!("hi_json_result {name} = {value};"));
            return Ok(());
        }
        if ty == "hi_json_str_result" {
            self.json_text_results.insert(name.clone());
            self.line(format!("hi_json_str_result {name} = {value};"));
            return Ok(());
        }
        if ty == "hi_json_error" {
            self.json_errors.insert(name.clone());
            self.line(format!("hi_json_error {name} = {value};"));
            return Ok(());
        }
        if ty == "hi_regex*" {
            self.regexes.insert(name.clone());
            self.line(format!("hi_regex *{name} = {value};"));
            return Ok(());
        }
        if ty == "hi_json*" {
            self.jsons.insert(name.clone());
            self.line(format!("hi_json *{name} = {value};"));
            return Ok(());
        }
        if ty == "hi_result" {
            // 标量载荷的 Result：不登记具体形状，switch 按 i64 取值（既有行为）
            self.result_vars.insert(
                name.clone(),
                ResultShape {
                    ok: "hi_int".to_string(),
                    err_json: false,
                },
            );
            self.line(format!("hi_result {name} = {value};"));
            return Ok(());
        }
        if ty == "hi_rlist" {
            let record = self
                .record_element_of_expr(value_node)
                .or_else(|| {
                    let source = value_node.text.clone().unwrap_or_default();
                    self.record_lists.get(&source).cloned()
                })
                .or_else(|| {
                    // 由返回 List<Record> 的函数初始化时，元素记录来自函数签名
                    if value_node.kind != NodeKind::Call {
                        return None;
                    }
                    let callee = value_node.children.first()?.text.clone()?;
                    let target = self
                        .call_target_or_none(&callee, value_node)
                        .unwrap_or(callee);
                    self.fn_rlist_returns.get(&target).cloned()
                })
                .ok_or_else(|| {
                    format!("C 后端无法确定 {name} 的元素记录类型（记录列表需要列表字面量初始化）")
                })?;
            self.record_lists.insert(name.clone(), record);
            self.line(format!("hi_rlist {name} = {value};"));
            return Ok(());
        }
        if ty == "hi_map" {
            let value_ty = Self::annotation_of(node)
                .and_then(|annotation| self.map_value_of_annotation(annotation))
                .or_else(|| self.map_value_ctype_typed(value_node))
                .ok_or_else(|| {
                    format!(
                        "C 后端无法确定 {name} 的值类型：请写成 Map<Text, V> 标注，                         或用类型可推断的字面量 / m.entries() 初始化"
                    )
                })?;
            self.maps.insert(name.clone());
            self.map_values.insert(name.clone(), value_ty);
            self.line(format!("hi_map {name} = {value};"));
            return Ok(());
        }
        if ty == "hi_entries" {
            let value_ty = Self::annotation_of(node)
                .and_then(|annotation| self.entry_value_of_annotation(annotation))
                .or_else(|| self.entry_value_ctype(value_node))
                .ok_or_else(|| {
                    format!("C 后端无法确定 {name} 的 MapEntry 值类型（List<MapEntry<K, V>>）")
                })?;
            self.entry_lists.insert(name.clone());
            self.entry_values.insert(name.clone(), value_ty);
            self.line(format!("hi_entries {name} = {value};"));
            return Ok(());
        }
        if ty == "hi_vlist" {
            // 元素类型：标注优先，其次从初值反推（m.values() 的 V）
            let element = Self::annotation_of(node)
                .and_then(|annotation| self.list_element_of_annotation(annotation))
                .filter(|element| element == "hi_float" || element == "int")
                .or_else(|| self.vlist_element_of(value_node))
                .ok_or_else(|| {
                    format!(
                        "C 后端无法确定 {name} 的元素类型（hi_vlist 只承载 Number / Boolean，需要 List<Number> / List<Boolean> 标注）"
                    )
                })?;
            self.vlists.insert(name.clone(), element);
            self.line(format!("hi_vlist {name} = {value};"));
            return Ok(());
        }
        if ty == "hi_mapentry" {
            self.line(format!("MapEntry {name} = {value};"));
            return Ok(());
        }
        if ty == "hi_cell*" {
            self.cells.insert(name.clone());
            self.line(format!("hi_cell *{name} = {value};"));
            return Ok(());
        }
        if ty == "hi_slist" {
            self.str_lists.insert(name.clone());
            self.line(format!("hi_slist {name} = {value};"));
            return Ok(());
        }
        if ty == "hi_ilist" {
            self.lists.insert(name.clone());
            self.line(format!("hi_ilist {name} = {value};"));
            return Ok(());
        }
        match ty.as_str() {
            "hi_int" => self.declare_int(&name),
            "hi_float" => self.declare_float(&name),
            "int" => self.declare_bool(&name),
            _ => self.declare_string(&name),
        }
        self.line(format!("{ty} {name} = {value};"));
        Ok(())
    }

    /// 表达式是 Result 变量时它的载荷形状（只有声明过的变量有形状信息）。
    fn result_var_shape(&self, node: &Node) -> Option<ResultShape> {
        if node.kind != NodeKind::Name {
            return None;
        }
        let name = node.text.clone().unwrap_or_default();
        self.result_vars.get(&name).cloned()
    }

    /// 声明注解里的 Result 载荷形状：Ok 侧必须是已声明的记录，Err 侧看是不是 JsonError。
    fn result_shape_of_annotation(&self, node: &Node) -> Option<ResultShape> {
        let annotation = Self::annotation_of(node)?;
        if annotation.text.as_deref() != Some("Result") {
            return None;
        }
        let ok = annotation.children.first()?.text.clone().unwrap_or_default();
        if !self.records.contains_key(&ok) {
            return None;
        }
        let err_json = annotation
            .children
            .get(1)
            .and_then(|c| c.text.clone())
            .as_deref()
            == Some("JsonError");
        Some(ResultShape { ok, err_json })
    }

    /// 带目标记录的 Json.parse：解析成树后逐字段填进堆上的记录实例。
    ///
    /// 逐字段的取值规则与错误文案在 cbackend_native.c 里（两个后端共用），
    /// 这里只生成"取出一个字段并赋值"的语句。
    fn emit_typed_json_parse(
        &mut self,
        name: &str,
        shape: &ResultShape,
        text: &Node,
    ) -> Result<(), String> {
        let record = shape.ok.clone();
        let fields = self
            .records
            .get(&record)
            .cloned()
            .ok_or_else(|| format!("C 后端未知记录 {record}"))?;
        let nullable = self
            .record_nullable
            .get(&record)
            .cloned()
            .unwrap_or_default();
        let declared_types = self
            .record_field_types
            .get(&record)
            .cloned()
            .unwrap_or_default();
        for (index, (field, _)) in fields.iter().enumerate() {
            let declared = declared_types
                .get(index)
                .cloned()
                .unwrap_or_else(|| "Integer".to_string());
            let is_nullable = nullable.get(index).copied().unwrap_or(false);
            let scalar = matches!(
                declared.as_str(),
                "Integer"
                    | "int"
                    | "Number"
                    | "number"
                    | "Decimal"
                    | "decimal"
                    | "Boolean"
                    | "bool"
                    | "String"
                    | "Text"
            );
            if !scalar || is_nullable {
                return Err(format!(
                    "C 后端暂不支持把 Json.parse 落到 {record}.{field}：字段类型是 {declared}{}，记录载荷只覆盖非空标量字段（见 docs/stdlib/core/json.md「原生后端边界」）",
                    if is_nullable { "?" } else { "" }
                ));
            }
        }
        self.used_native = true;
        let text = self.emit_expr(text)?;
        let flag = self.fresh();
        let tree = self.fresh();
        let message = self.fresh();
        let path = self.fresh();
        let position = self.fresh();
        let has_position = self.fresh();
        let failed = self.fresh();
        let instance = self.fresh();
        self.line(format!("int {flag} = 0;"));
        self.line(format!("hi_json *{tree} = 0;"));
        self.line(format!("const char *{message} = \"\";"));
        self.line(format!("const char *{path} = \"\";"));
        self.line(format!("hi_int {position} = 0;"));
        self.line(format!("int {has_position} = 0;"));
        self.line(format!(
            "hi_json_parse_ptr({text}, &{flag}, &{tree}, &{message}, &{path}, &{position}, &{has_position});"
        ));
        self.line(format!("hi_result {name};"));
        self.line(format!("if ({flag}) {{"));
        self.indent += 1;
        self.line(format!(
            "{name} = (hi_result){{ 1, 0, {message}, hi_json_error_new({message}, {path}, {position}, {has_position}) }};"
        ));
        self.indent -= 1;
        self.line("} else {".to_string());
        self.indent += 1;
        self.line(format!(
            "{record} *{instance} = ({record} *)hi_result_record_box(0, sizeof({record}));"
        ));
        self.line(format!("int {failed} = 0;"));
        for (index, (field, ctype)) in fields.iter().enumerate() {
            let extractor = match ctype.as_str() {
                "hi_int" => "hi_json_field_int",
                "hi_float" => "hi_json_field_float",
                "int" => "hi_json_field_bool",
                _ => "hi_json_field_string",
            };
            let is_nullable = nullable.get(index).copied().unwrap_or(false) as i32;
            self.line(format!(
                "if (!{failed} && !{extractor}({tree}, {}, {is_nullable}, &{instance}->{field}, &{message}, &{path})) {failed} = 1;",
                c_string(field)
            ));
        }
        self.line(format!("if ({failed}) {{"));
        self.indent += 1;
        self.line(format!(
            "{name} = (hi_result){{ 1, 0, {message}, hi_json_error_new({message}, {path}, 0, 0) }};"
        ));
        self.indent -= 1;
        self.line("} else {".to_string());
        self.indent += 1;
        self.line(format!("{name} = (hi_result){{ 0, 0, 0, {instance} }};"));
        self.indent -= 1;
        self.line("}".to_string());
        self.indent -= 1;
        self.line("}".to_string());
        Ok(())
    }

    fn expr_ctype(&self, node: &Node) -> String {
        match node.kind {
            NodeKind::Literal => {
                let text = node.text.clone().unwrap_or_default();
                if text.starts_with('\u{1}') || text.starts_with('"') {
                    "const char*".to_string()
                } else if text == "true" || text == "false" {
                    // 布尔字面量必须先于浮点判断：false 含 'e'，否则会被当成浮点
                    "int".to_string()
                } else if text.contains('.') || text.contains('e') || text.contains('E') {
                    "hi_float".to_string()
                } else {
                    "hi_int".to_string()
                }
            }
            NodeKind::Name => {
                let name = node.text.clone().unwrap_or_default();
                if self.variants.contains(&name) {
                    return "hi_int".to_string();
                }
                if self.datetimes.contains(&name) {
                    return "hi_datetime".to_string();
                }
                if self.durations.contains(&name) {
                    return "hi_duration".to_string();
                }
                if self.dt_results.contains(&name) {
                    return "hi_dt_result".to_string();
                }
                if self.regex_results.contains(&name) {
                    return "hi_regex_result".to_string();
                }
                if self.json_results.contains(&name) {
                    return "hi_json_result".to_string();
                }
                if self.json_text_results.contains(&name) {
                    return "hi_json_str_result".to_string();
                }
                if self.json_errors.contains(&name) {
                    return "hi_json_error".to_string();
                }
                if self.result_vars.contains_key(&name) {
                    return "hi_result".to_string();
                }
                if self.regexes.contains(&name) {
                    return "hi_regex*".to_string();
                }
                if self.jsons.contains(&name) {
                    return "hi_json*".to_string();
                }
                if let Some(record) = self.record_vars.get(&name) {
                    return record.clone();
                }
                if let Some(class) = self.class_vars.get(&name) {
                    return format!("hi_cls_{class}");
                }
                if self.record_lists.contains_key(&name) {
                    return "hi_rlist".to_string();
                }
                if self.lists.contains(&name) {
                    return "hi_ilist".to_string();
                }
                if self.str_lists.contains(&name) {
                    return "hi_slist".to_string();
                }
                if self.maps.contains(&name) {
                    return "hi_map".to_string();
                }
                if self.entry_lists.contains(&name) {
                    return "hi_entries".to_string();
                }
                if self.vlists.contains_key(&name) {
                    return "hi_vlist".to_string();
                }
                if self.cells.contains(&name) {
                    return "hi_cell*".to_string();
                }
                if self.floats.contains(&name) {
                    "hi_float".to_string()
                } else if self.strings.contains(&name) {
                    "const char*".to_string()
                } else if self.bools.contains(&name) {
                    // Boolean 的 C 类型是 `int`：不认这一格就会退化成 `hi_int`，
                    // 打印时选到 hi_print_int（见 0034 §6.1 第五例）。
                    "int".to_string()
                } else {
                    "hi_int".to_string()
                }
            }
            NodeKind::Binary => {
                let text = node.text.clone().unwrap_or_default();
                // 赋值表达式的值就是右值，类型取右值
                if matches!(text.as_str(), "=" | "+=" | "-=" | "*=" | "/=" | "%=") {
                    return node
                        .children
                        .get(1)
                        .map(|c| self.expr_ctype(c))
                        .unwrap_or_else(|| "hi_int".to_string());
                }
                if matches!(
                    text.as_str(),
                    "==" | "!=" | "<" | "<=" | ">" | ">=" | "and" | "or" | "xor" | "is" | "is not"
                ) {
                    return "int".to_string();
                }
                // 位运算与取模是整数，不是布尔（Boolean 在 C 侧用 int 表示）
                if matches!(
                    text.as_str(),
                    "|" | "bitor" | "^" | "bitxor" | "&" | "bitand" | "<<" | "bitshl" | ">>"
                        | "bitshr" | "mod"
                ) {
                    return "hi_int".to_string();
                }
                if text == "??" {
                    let left = node
                        .children
                        .first()
                        .map(|c| self.expr_ctype(c))
                        .unwrap_or_else(|| "hi_int".to_string());
                    if left == "hi_opt_int" {
                        let right = node
                            .children
                            .get(1)
                            .map(|c| self.expr_ctype(c))
                            .unwrap_or_else(|| "hi_int".to_string());
                        return if right == "hi_float" {
                            "hi_float".to_string()
                        } else {
                            "hi_int".to_string()
                        };
                    }
                    if left == "hi_opt_str" {
                        return "const char*".to_string();
                    }
                    return left;
                }
                if text == "+" {
                    let left = self.expr_ctype(&node.children[0]);
                    let right = self.expr_ctype(&node.children[1]);
                    if left == "const char*" || right == "const char*" {
                        return "const char*".to_string();
                    }
                }
                let left = self.expr_ctype(&node.children[0]);
                let right = self.expr_ctype(&node.children[1]);
                if left == "hi_float" || right == "hi_float" {
                    "hi_float".to_string()
                } else {
                    "hi_int".to_string()
                }
            }
            NodeKind::Unary => {
                let op = node.text.clone().unwrap_or_default();
                if matches!(op.as_str(), "not" | "!") {
                    "int".to_string()
                } else {
                    node.children
                        .first()
                        .map(|c| self.expr_ctype(c))
                        .unwrap_or_else(|| "hi_int".to_string())
                }
            }
            // 前导点隐式成员（.debug / .upper）：解释器求值成不带点的字符串
            NodeKind::DotName => "const char*".to_string(),
            // 前导点隐式成员（.debug / .upper）：解释器求值成不带点的字符串
            NodeKind::DotName => "const char*".to_string(),
            // 表达式 if：结果类型取 then / else 分支的静态类型
            NodeKind::IfExpr => node
                .children
                .get(2)
                .or_else(|| node.children.get(1))
                .map(|branch| self.expr_ctype(branch))
                .unwrap_or_else(|| "hi_int".to_string()),
            // switch 表达式：结果类型取第一个分支的尾表达式。
            // 尾表达式就是 Ok(v)/Err(e) 的绑定时，类型由被匹配的 Result 决定。
            NodeKind::SwitchExpr => {
                let subject = node.children.first();
                let subject_ty = subject
                    .map(|subject| self.expr_ctype(subject))
                    .unwrap_or_default();
                let arm = node
                    .children
                    .iter()
                    .find(|c| c.kind == NodeKind::Block)
                    .and_then(|body| {
                        body.children
                            .iter()
                            .find(|arm| arm.kind == NodeKind::Binary && arm.children.len() >= 2)
                    });
                if let Some(arm) = arm {
                    if let Some(tail) = switch_arm_value(&arm.children[1]) {
                        if tail.kind == NodeKind::Name {
                            if let Some(binding) = switch_binding_name(&arm.children[0]) {
                                if tail.text.as_deref() == Some(binding.as_str()) {
                                    if let Some(ty) = result_payload_ctype_str(&subject_ty) {
                                        return ty.to_string();
                                    }
                                    // 记录载荷：结果类型就是注解里的记录
                                    if let Some(shape) =
                                        subject.and_then(|s| self.result_var_shape(s))
                                    {
                                        return shape.ok;
                                    }
                                }
                            }
                        }
                        return self.expr_ctype(tail);
                    }
                }
                "const char*".to_string()
            }
            // 表达式层 `then`：结果类型取**左侧**（值取左，见 0028「二·补」）
            NodeKind::Then => node
                .children
                .first()
                .map(|left| self.expr_ctype(left))
                .unwrap_or_else(|| "hi_int".to_string()),
            NodeKind::Map => "hi_map".to_string(),
            NodeKind::List | NodeKind::ListFill => {
                // [MapEntry(...), ...] 是 List<MapEntry<K, V>>；C 侧用 hi_entries
                if Self::is_mapentry_list(node) {
                    return "hi_entries".to_string();
                }
                if self.record_element_of_expr(node).is_some() {
                    return "hi_rlist".to_string();
                }
                let all_strings = !node.children.is_empty()
                    && node
                        .children
                        .iter()
                        .all(|child| self.expr_ctype(child) == "const char*");
                if all_strings {
                    "hi_slist".to_string()
                } else {
                    "hi_ilist".to_string()
                }
            }
            NodeKind::Index => {
                let base = node.children.first().map(|c| self.expr_ctype(c));
                match base.as_deref() {
                    Some("hi_slist") => "const char*".to_string(),
                    Some("hi_ilist") => "hi_int".to_string(),
                    Some("hi_rlist") => {
                        let name = node
                            .children
                            .first()
                            .and_then(|c| c.text.clone())
                            .unwrap_or_default();
                        self.record_lists
                            .get(&name)
                            .cloned()
                            .unwrap_or_else(|| "hi_int".to_string())
                    }
                    // 值槽列表：元素类型来自变量登记或 values() 的 V
                    Some("hi_vlist") => node
                        .children
                        .first()
                        .and_then(|base| self.vlist_element_ctype(base))
                        .unwrap_or_else(|| "hi_int".to_string()),
                    _ => "hi_int".to_string(),
                }
            }
            NodeKind::Member => {
                // 两级常量命名空间：Math.Constants.Pi / Math.Constants.E /
                // Integer.Constants.Max / Integer.Constants.Min
                if let Some(path) = crate::parser::member_path(node) {
                    if path == "Math.Constants" || crate::eval::math_constant(&path).is_some() {
                        return "hi_float".to_string();
                    }
                    if path == "Integer.Constants" || crate::eval::integer_constant(&path).is_some()
                    {
                        return "hi_int".to_string();
                    }
                    if path == "Time.Constants" || crate::time::time_constant(&path).is_some() {
                        return "const char*".to_string();
                    }
                    if path == "Json.Constants.Null" {
                        return "hi_json*".to_string();
                    }
                }
                let label = node.text.clone().unwrap_or_default();
                let field = label.trim_start_matches("?.").trim_start_matches('.');
                if field == "length" {
                    return "hi_int".to_string();
                }
                if let Some(inner) = node.children.first() {
                    let base_ty = self.expr_ctype(inner);
                    if base_ty == "hi_json_error" {
                        return match field {
                            "path" | "message" => "const char*".to_string(),
                            "position" => "hi_opt_int".to_string(),
                            _ => "hi_int".to_string(),
                        };
                    }
                    // 字符串错误载荷上的 message：恒等取值，仍是 const char*
                    if base_ty == "const char*" && field == "message" {
                        return "const char*".to_string();
                    }
                    // t.zone：固定偏移构造的没有名字，返回偏移文本（const char*）
                    if base_ty == "hi_datetime" && field == "zone" {
                        return "const char*".to_string();
                    }
                    // MapEntry.value 的真实类型由 V 决定（记录里存的是 hi_val 值槽）
                    if base_ty == "MapEntry" && field == "value" {
                        if let Some(value_ty) = inner
                            .text
                            .clone()
                            .and_then(|name| self.entry_values.get(&name).cloned())
                        {
                            return value_ty;
                        }
                    }
                    if let Some(fields) = self.records.get(&base_ty) {
                        if let Some((_, ty)) = fields.iter().find(|(f, _)| f == field) {
                            return ty.clone();
                        }
                    }
                    if let Some(fields) = self.classes.get(&base_ty) {
                        if let Some((_, ty)) = fields.iter().find(|(f, _)| f == field) {
                            return ty.clone();
                        }
                    }
                }
                "hi_int".to_string()
            }
            NodeKind::Call
                if node.children.first().and_then(|c| c.text.as_deref()) == Some("Cell") =>
            {
                "hi_cell*".to_string()
            }
            NodeKind::Member
                if node.text.as_deref().map(|t| t.ends_with(".value")).unwrap_or(false)
                    && node
                        .children
                        .first()
                        .and_then(|c| c.text.as_deref())
                        .map(|b| self.cells.contains(b))
                        .unwrap_or(false) =>
            {
                "hi_int".to_string()
            }
            NodeKind::Call => {
                // Ok(x) / Err(e) 构造：载荷形状由实参决定（记录载荷见 emit_call）
                if let Some(callee) = node.children.first() {
                    if callee.kind == NodeKind::Name {
                        if let Some(name) = callee.text.as_deref() {
                            if name == "Ok" || name == "Err" {
                                return "hi_result".to_string();
                            }
                        }
                    }
                }
                if let Some(qualified) = call_qualified(node) {
                    match qualified.as_str() {
                        "Integer.parse" => return "hi_result".to_string(),
                        "Integer.tryParse" => return "hi_opt_int".to_string(),
                        "Fs.read" => return "hi_str_result".to_string(),
                        "Fs.list" => return "hi_slist_result".to_string(),
                        "Fs.exists" | "Fs.isFile" | "Fs.isDirectory" => {
                            return "int".to_string()
                        }
                        "Fs.mkdir" | "Fs.write" | "Fs.append" | "Fs.remove" => {
                            return "hi_result".to_string()
                        }
                        "Fs.join" | "Fs.basename" | "Fs.dirname" | "Fs.extension"
                        | "Fs.currentDirectory" => return "const char*".to_string(),
                        "Process.platform" | "Process.architecture" => {
                            return "const char*".to_string()
                        }
                        "Process.get" => return "hi_opt_str".to_string(),
                        "Log.setLevel" => return "void".to_string(),
                        "Log.level" => return "const char*".to_string(),
                        "Log.enabled" => return "int".to_string(),
                        "Time.parse" | "DateTime.parse" => return "hi_dt_result".to_string(),
                        "Map.from" => return "hi_map".to_string(),
                        "Duration.seconds" => return "hi_duration".to_string(),
                        "Duration.of" => return "hi_duration".to_string(),
                        "Duration.parse" => return "hi_result".to_string(),
                        "Time.fromMillis" | "DateTime.fromUnix" | "Time.fromUnix" => {
                            return "hi_datetime".to_string()
                        }
                        "Regex.compile" => return "hi_regex_result".to_string(),
                        "Json.parse" => return "hi_json_result".to_string(),
                        "Json.of" => return "hi_json*".to_string(),
                        "Json.serialize" => return "hi_json_str_result".to_string(),
                        "Json.equal" => return "int".to_string(),
                        "Json.stringify" => return "hi_str_result".to_string(),
                        "Time.now" | "DateTime.now" => return "hi_datetime".to_string(),
                        "Time.duration" => return "hi_duration".to_string(),
                        "Log.debug" | "Log.info" | "Log.warn" | "Log.error" => {
                            return "hi_int".to_string()
                        }
                        "Math.abs" => {
                            let arg = node
                                .children
                                .iter()
                                .skip(1)
                                .filter(|c| c.kind == NodeKind::Param)
                                .filter_map(|p| p.children.first())
                                .next();
                            if let Some(arg) = arg {
                                return self.expr_ctype(arg);
                            }
                            return "hi_int".to_string();
                        }
                        "Math.sign" | "Math.floor" | "Math.ceil" | "Math.round" | "Math.trunc"
                        | "Math.gcd" | "Math.lcm" => return "hi_int".to_string(),
                        "Math.min" | "Math.max" | "Math.clamp" => {
                            let float = node
                                .children
                                .iter()
                                .skip(1)
                                .filter(|c| c.kind == NodeKind::Param)
                                .filter_map(|p| p.children.first())
                                .any(|e| self.expr_ctype(e) == "hi_float");
                            return if float { "hi_float" } else { "hi_int" }.to_string();
                        }
                        "Math.pow" => return "hi_float".to_string(),
                        "Math.sqrt" => return "hi_fresult".to_string(),
                        "Math.isqrt" | "Math.factorial" | "Math.binomial" | "Math.powMod" => {
                            return "hi_result".to_string()
                        }
                        "Math.isPrime" => return "int".to_string(),
                        "Math.primes" => return "hi_ilist".to_string(),
                        _ => {}
                    }
                }
                // 方法调用：按 (类名, 方法名) 查返回类型
                if let Some(callee) = node.children.first() {
                    if callee.kind == NodeKind::Member {
                        let builtin = crate::overload::canonical_fn_name(
                            callee
                                .text
                                .clone()
                                .unwrap_or_default()
                                .trim_start_matches("?.")
                                .trim_start_matches('.'),
                        );
                        if let Some(receiver) = callee.children.first() {
                            match self.expr_ctype(receiver).as_str() {
                                "hi_datetime" => {
                                    return match builtin.as_str() {
                                        "toIso" | "toDate" | "toTime" | "format" => "const char*",
                                        "add" | "inZone" | "truncate" | "at" => "hi_datetime",
                                        "until" => "hi_duration",
                                        _ => "hi_int",
                                    }
                                    .to_string();
                                }
                                "hi_duration" => {
                                    return match builtin.as_str() {
                                        "toSeconds" | "toMinutes" | "toHours" | "toDays" => {
                                            "hi_float"
                                        }
                                        "to" => "hi_int",
                                        _ => "hi_int",
                                    }
                                    .to_string();
                                }
                                "hi_regex*" => {
                                    return match builtin.as_str() {
                                        "isMatch" => "int",
                                        "findAll" | "split" => "hi_slist",
                                        "replace" | "find" => "const char*",
                                        _ => "hi_int",
                                    }
                                    .to_string();
                                }
                                "hi_json*" => {
                                    return match builtin.as_str() {
                                        "at" => "hi_json*",
                                        "length" => "hi_int",
                                        "isEmpty" => "int",
                                        _ => "hi_int",
                                    }
                                    .to_string();
                                }
                                "hi_json_error" if builtin == "message" => {
                                    return "const char*".to_string();
                                }
                                "hi_float"
                                    if matches!(
                                        builtin.as_str(),
                                        "abs" | "floor" | "ceil" | "round" | "trunc" | "sqrt"
                                    ) =>
                                {
                                    return match builtin.as_str() {
                                        "abs" => "hi_float",
                                        "sqrt" => "hi_fresult",
                                        _ => "hi_int",
                                    }
                                    .to_string();
                                }
                                "hi_int"
                                    if matches!(
                                        builtin.as_str(),
                                        "abs" | "sign" | "gcd" | "lcm" | "pow" | "clamp"
                                            | "isEven" | "isOdd"
                                    ) =>
                                {
                                    return match builtin.as_str() {
                                        "isEven" | "isOdd" => "int",
                                        _ => "hi_int",
                                    }
                                    .to_string();
                                }
                                // 错误载荷取值：`e` 在 C 里就是 const char*
                                "const char*" if builtin == "message" => {
                                    return "const char*".to_string();
                                }
                                _ => {}
                            }
                        }
                        // Map 的成员：返回值一半由 V 的静态类型决定（见 map.md）
                        if let Some(receiver) = callee.children.first() {
                            if self.expr_ctype(receiver) == "hi_map" {
                                let value_ty = self.map_value_ctype(receiver);
                                match builtin.as_str() {
                                    "get" => {
                                        if let Some(value_ty) = value_ty {
                                            return value_ty;
                                        }
                                    }
                                    "has" | "contains" | "isEmpty" => return "int".to_string(),
                                    "set" | "remove" | "mapValues" => return "hi_map".to_string(),
                                    // Map.entries()：hi_map → hi_entries（见 map.md）
                                    "entries" => return "hi_entries".to_string(),
                                    "keys" => return "hi_slist".to_string(),
                                    "values" => match value_ty.as_deref() {
                                        Some("const char*") => return "hi_slist".to_string(),
                                        Some(value) if self.records.contains_key(value) => {
                                            return "hi_rlist".to_string()
                                        }
                                        Some("hi_float") | Some("int") => {
                                            return "hi_vlist".to_string()
                                        }
                                        Some(_) => return "hi_ilist".to_string(),
                                        None => {}
                                    },
                                    _ => {}
                                }
                            }
                        }
                        match builtin.as_str() {
                            "split" => return "hi_slist".to_string(),
                            "keys" => return "hi_slist".to_string(),
                            "iter" | "take" | "drop" | "repeat" => {
                                return "hi_ilist".to_string()
                            }
                            "to" => {
                                // to(.list) 是迭代链的终点；to(.upper/.lower) 返回字符串
                                let label = node
                                    .children
                                    .iter()
                                    .skip(1)
                                    .filter(|c| c.kind == NodeKind::Param)
                                    .filter_map(|p| p.children.first())
                                    .filter_map(|e| e.text.clone())
                                    .next()
                                    .unwrap_or_default();
                                let label = label.trim_start_matches('.').to_string();
                                return if label == "list" {
                                    "hi_ilist".to_string()
                                } else {
                                    "const char*".to_string()
                                };
                            }
                            "get" => return "hi_int".to_string(),
                            "sorted" | "clone" | "map" | "filter" => {
                                // sorted / clone 保持元素类型
                                if let Some(receiver) = callee.children.first() {
                                    if self.expr_ctype(receiver) == "hi_slist" {
                                        return "hi_slist".to_string();
                                    }
                                }
                                return "hi_ilist".to_string()
                            }
                            "join" | "to" => return "const char*".to_string(),
                            "sum" => return "hi_int".to_string(),
                            _ => {}
                        }
                        let method = crate::overload::canonical_fn_name(
                            callee
                                .text
                                .clone()
                                .unwrap_or_default()
                                .trim_start_matches("?.")
                                .trim_start_matches('.'),
                        );
                        // Map.entries()：hi_map → hi_entries（见 map.md）
                        if method == "entries" {
                            if let Some(receiver) = callee.children.first() {
                                if self.expr_ctype(receiver) == "hi_map" {
                                    return "hi_entries".to_string();
                                }
                            }
                        }
                        if let Some(receiver) = callee.children.first() {
                            let base = receiver.text.clone().unwrap_or_default();
                            let owner = self
                                .class_vars
                                .get(&base)
                                .cloned()
                                .or_else(|| self.record_vars.get(&base).cloned());
                            if let Some(owner) = owner {
                                if let Some(ret) = self
                                    .method_returns
                                    .get(&(owner, method))
                                {
                                    return ret.clone();
                                }
                            }
                        }
                    }
                }
                let name = node
                    .children
                    .first()
                    .and_then(|c| c.text.clone())
                    .unwrap_or_default();
                if name == "Integer.parse" || name == "Integer.tryParse" {
                    return "hi_int".to_string();
                }
                if self.records.contains_key(&name) {
                    return name.clone();
                }
                if self.classes.contains_key(&name) {
                    return name.clone();
                }
                if let Some(target) = self.call_target_or_none(&name, node) {
                    if let Some(ret) = self.fn_returns.get(&target) {
                        return ret.clone();
                    }
                }
                "hi_int".to_string()
            }
            // quote { ... } 的产物是源码文本
            NodeKind::Quote => "const char*".to_string(),
            // 宏调用：按展开后的块尾表达式定型
            NodeKind::MacroCall => self
                .macro_call_ctype(node)
                .unwrap_or_else(|| "hi_int".to_string()),
            // comptime { ... } 的类型就是块尾表达式的类型（与解释器取块值一致）
            NodeKind::Macro if node.text.is_none() => node
                .children
                .first()
                .and_then(crate::meta::block_value_node)
                .map(|tail| self.expr_ctype(tail))
                .unwrap_or_else(|| "hi_int".to_string()),
            _ => "hi_int".to_string(),
        }
    }

    fn emit_if(&mut self, node: &Node) -> Result<(), String> {
        self.emit_if_with(node, |backend, branch| backend.emit_stmt(branch))
    }

    fn emit_if_with(
        &mut self,
        node: &Node,
        mut branch: impl FnMut(&mut Self, &Node) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut children = node.children.iter();
        let Some(cond) = children.next() else {
            return Ok(());
        };
        let cond_code = self.emit_expr(cond)?;
        self.line(format!("if ({cond_code}) {{"));
        self.indent += 1;
        if let Some(then_branch) = children.next() {
            branch(self, then_branch)?;
        }
        self.indent -= 1;
        if let Some(else_branch) = children.next() {
            self.line("} else {".to_string());
            self.indent += 1;
            branch(self, else_branch)?;
            self.indent -= 1;
        }
        self.line("}".to_string());
        Ok(())
    }

    fn emit_while(&mut self, node: &Node) -> Result<(), String> {
        let Some(cond) = node.children.first() else {
            return Ok(());
        };
        let cond_code = self.emit_expr(cond)?;
        self.line(format!("while ({cond_code}) {{"));
        self.indent += 1;
        if let Some(body) = node.children.last() {
            self.emit_stmt(body)?;
        }
        self.indent -= 1;
        self.line("}".to_string());
        Ok(())
    }

    fn emit_switch(&mut self, node: &Node) -> Result<(), String> {
        self.emit_switch_with(node, |backend, arm| backend.emit_stmt(arm))
    }

    fn emit_switch_with(
        &mut self,
        node: &Node,
        mut branch: impl FnMut(&mut Self, &Node) -> Result<(), String>,
    ) -> Result<(), String> {
        let subject = node
            .children
            .first()
            .ok_or_else(|| "switch 缺少被匹配值".to_string())?;
        let value = self.emit_expr(subject)?;
        let holder = self.fresh();
        let subject_ty = self.expr_ctype(subject);
        let subject_shape = self.result_var_shape(subject);
        let ok_payload = if subject_ty == "hi_dt_result" {
            "hi_datetime".to_string()
        } else if subject_ty == "hi_regex_result" {
            "hi_regex*".to_string()
        } else if subject_ty == "hi_json_result" {
            "hi_json*".to_string()
        } else if subject_ty == "hi_json_str_result" {
            "const char*".to_string()
        } else if subject_ty == "hi_fresult" {
            "hi_float".to_string()
        } else if subject_ty == "hi_result" {
            match &subject_shape {
                Some(shape) => shape.ok.clone(),
                None => result_payload_ctype(&self.fn_returns, subject),
            }
        } else {
            result_payload_ctype(&self.fn_returns, subject)
        };
        let err_json = subject_shape
            .as_ref()
            .map(|shape| shape.err_json)
            .unwrap_or(false);
        if subject_ty == "hi_result" {
            self.line(format!("hi_result {holder} = {value};"));
        } else if subject_ty == "hi_json*" {
            self.jsons.insert(holder.clone());
            self.line(format!("hi_json *{holder} = {value};"));
        } else if subject_ty == "hi_json_str_result" {
            self.json_text_results.insert(holder.clone());
            self.line(format!("hi_json_str_result {holder} = {value};"));
        } else if subject_ty == "hi_str_result" {
            self.line(format!("hi_str_result {holder} = {value};"));
        } else if subject_ty == "hi_slist_result" {
            self.line(format!("hi_slist_result {holder} = {value};"));
        } else if subject_ty == "hi_dt_result" {
            self.line(format!("hi_dt_result {holder} = {value};"));
        } else if subject_ty == "hi_regex_result" {
            self.line(format!("hi_regex_result {holder} = {value};"));
        } else if subject_ty == "hi_json_result" {
            self.line(format!("hi_json_result {holder} = {value};"));
        } else if subject_ty == "hi_fresult" {
            self.line(format!("hi_fresult {holder} = {value};"));
        } else if subject_ty == "const char*" {
            self.declare_string(&holder);
            self.line(format!("const char* {holder} = {value};"));
        } else if subject_ty == "hi_float" {
            self.declare_float(&holder);
            self.line(format!("hi_float {holder} = {value};"));
        } else {
            self.declare_int(&holder);
            self.line(format!("hi_int {holder} = {value};"));
        }
        let body = node
            .children
            .iter()
            .find(|c| c.kind == NodeKind::Block)
            .ok_or_else(|| "switch 缺少分支".to_string())?;
        let mut first = true;
        for arm in &body.children {
            if arm.kind != NodeKind::Binary || arm.children.len() < 2 {
                continue;
            }
            let pattern = &arm.children[0];
            let test = self.pattern_test(pattern, &holder, &ok_payload, &subject_ty, err_json)?;
            let mut binding_decl = None;
            match test {
                Some((condition, declaration)) => {
                    binding_decl = declaration;
                    if first {
                        self.line(format!("if ({condition}) {{"));
                        first = false;
                    } else {
                        self.line(format!("}} else if ({condition}) {{"));
                    }
                }
                None => {
                    if first {
                        self.line("{".to_string());
                        first = false;
                    } else {
                        self.line("} else {".to_string());
                    }
                }
            }
            self.indent += 1;
            if let Some(declaration) = binding_decl {
                self.line(declaration);
            }
            branch(self, &arm.children[1])?;
            self.indent -= 1;
        }
        if !first {
            self.line("}".to_string());
        }
        Ok(())
    }

    /// switch 作为表达式：用 GNU 语句表达式 + 结果临时变量落地。
    fn emit_switch_expr(&mut self, node: &Node) -> Result<String, String> {
        let subject = node
            .children
            .first()
            .ok_or_else(|| "switch 缺少被匹配值".to_string())?;
        let body = node
            .children
            .iter()
            .find(|c| c.kind == NodeKind::Block)
            .ok_or_else(|| "switch 缺少分支".to_string())?;
        let subject_ty = self.expr_ctype(subject);
        let subject_shape = self.result_var_shape(subject);
        let value = self.emit_expr(subject)?;
        let holder = self.fresh();
        let out = self.fresh();
        let result_ty = self.expr_ctype(node);
        let ok_payload = if subject_ty == "hi_json_result" {
            "hi_json*".to_string()
        } else if subject_ty == "hi_json_str_result" {
            "const char*".to_string()
        } else if subject_ty == "hi_dt_result" {
            "hi_datetime".to_string()
        } else if subject_ty == "hi_regex_result" {
            "hi_regex*".to_string()
        } else if subject_ty == "hi_fresult" {
            "hi_float".to_string()
        } else if subject_ty == "hi_result" {
            match &subject_shape {
                Some(shape) => shape.ok.clone(),
                None => result_payload_ctype(&self.fn_returns, subject),
            }
        } else {
            result_payload_ctype(&self.fn_returns, subject)
        };
        let err_json = subject_shape
            .as_ref()
            .map(|shape| shape.err_json)
            .unwrap_or(false);
        let start = self.lines.len();
        self.line(format!("{result_ty} {out};"));
        let subject_decl = match subject_ty.as_str() {
            "hi_result" => format!("hi_result {holder} = {value};"),
            "hi_str_result" => format!("hi_str_result {holder} = {value};"),
            "hi_slist_result" => format!("hi_slist_result {holder} = {value};"),
            "hi_dt_result" => format!("hi_dt_result {holder} = {value};"),
            "hi_regex_result" => format!("hi_regex_result {holder} = {value};"),
            "hi_json_result" => format!("hi_json_result {holder} = {value};"),
            "hi_json_str_result" => format!("hi_json_str_result {holder} = {value};"),
            "hi_json*" => {
                self.jsons.insert(holder.clone());
                format!("hi_json *{holder} = {value};")
            }
            "hi_fresult" => format!("hi_fresult {holder} = {value};"),
            "const char*" => {
                self.declare_string(&holder);
                format!("const char* {holder} = {value};")
            }
            "hi_float" => {
                self.declare_float(&holder);
                format!("hi_float {holder} = {value};")
            }
            _ => {
                self.declare_int(&holder);
                format!("hi_int {holder} = {value};")
            }
        };
        let mut first = true;
        for arm in &body.children {
            if arm.kind != NodeKind::Binary || arm.children.len() < 2 {
                continue;
            }
            let test = self.pattern_test(&arm.children[0], &holder, &ok_payload, &subject_ty, err_json)?;
            let mut binding_decl = None;
            match test {
                Some((condition, declaration)) => {
                    binding_decl = declaration;
                    if first {
                        self.line(format!("if ({condition}) {{"));
                        first = false;
                    } else {
                        self.line(format!("}} else if ({condition}) {{"));
                    }
                }
                None => {
                    if first {
                        self.line("{".to_string());
                        first = false;
                    } else {
                        self.line("} else {".to_string());
                    }
                }
            }
            self.indent += 1;
            if let Some(declaration) = binding_decl {
                self.line(declaration);
            }
            self.emit_switch_value(&arm.children[1], &out)?;
            self.indent -= 1;
        }
        if !first {
            self.line("}".to_string());
        }
        self.line(format!("{out};"));
        let mut captured: Vec<String> = self.lines.drain(start..).collect();
        let body_text = captured.drain(..).collect::<Vec<_>>().join("\n");
        let _ = start;
        Ok(format!(
            "({{ {subject_decl}\n{body_text}\n}})"
        ))
    }

    /// switch 表达式的分支体 → 给结果临时变量赋值。
    fn emit_switch_value(&mut self, body: &Node, out: &str) -> Result<(), String> {
        match body.kind {
            NodeKind::Block => {
                let count = body.children.len();
                for (index, stmt) in body.children.iter().enumerate() {
                    let is_last = index + 1 == count;
                    if !is_last {
                        self.emit_stmt(stmt)?;
                        continue;
                    }
                    match stmt.kind {
                        NodeKind::ExprStmt => {
                            if let Some(inner) = stmt.children.first() {
                                let value = self.emit_expr(inner)?;
                                self.line(format!("{out} = {value};"));
                            }
                        }
                        NodeKind::Decl => self.emit_stmt(stmt)?,
                        _ => {
                            return Err(
                                "C 后端的 switch 表达式分支末尾不能是 if / switch 语句".into()
                            )
                        }
                    }
                }
            }
            NodeKind::ExprStmt => {
                if let Some(inner) = body.children.first() {
                    let value = self.emit_expr(inner)?;
                    self.line(format!("{out} = {value};"));
                }
            }
            _ => {
                let value = self.emit_expr(body)?;
                self.line(format!("{out} = {value};"));
            }
        }
        Ok(())
    }

    /// 分支模式 → C 条件；返回 None 表示通配符。
    fn pattern_test(
        &mut self,
        pattern: &Node,
        holder: &str,
        ok_payload: &str,
        subject_ty: &str,
        err_json: bool,
    ) -> Result<Option<(String, Option<String>)>, String> {
        match pattern.kind {
            NodeKind::Wildcard => Ok(None),
            NodeKind::Call => {
                let callee = pattern
                    .children
                    .first()
                    .and_then(|c| c.text.clone())
                    .unwrap_or_default();
                let payload = pattern
                    .children
                    .iter()
                    .skip(1)
                    .find(|c| c.kind == NodeKind::Param)
                    .and_then(|p| p.children.first());
                let Some(payload) = payload else {
                    return Err("结果模式缺少绑定".into());
                };
                let binding = payload.text.clone().unwrap_or_default();
                // 同一个名字可能在别的分支里绑过另一种载荷（例如先绑 JsonError、
                // 再绑纯文本错误），绑定前先清掉旧类型的登记。
                self.forget_name(&binding);
                // JSON 的封闭 union：按运行时种类编号分派（见 json.rs KIND_*）。
                let json_kind = match callee.as_str() {
                    "JsonBool" => Some(2),
                    "JsonNumber" => Some(3),
                    "JsonString" => Some(4),
                    "JsonArray" => Some(5),
                    "JsonObject" => Some(6),
                    _ => None,
                };
                if let Some(kind) = json_kind {
                    self.used_native = true;
                    let test = format!("hi_json_kind_value({holder}) == {kind}");
                    let declaration = match callee.as_str() {
                        // 容器解构：绑定容器本身（可 .length），不是独立 Map / List
                        "JsonArray" | "JsonObject" => {
                            self.jsons.insert(binding.clone());
                            Some(format!("hi_json *{binding} = {holder};"))
                        }
                        "JsonBool" => {
                            self.declare_bool(&binding);
                            Some(format!("int {binding} = hi_json_bool_value({holder});"))
                        }
                        // JSON 数字在无类型树里按 Decimal 绑定
                        "JsonNumber" => {
                            self.declare_float(&binding);
                            Some(format!("hi_float {binding} = hi_json_float_value({holder});"))
                        }
                        _ => {
                            self.declare_string(&binding);
                            Some(format!("const char *{binding} = hi_json_str_text({holder});"))
                        }
                    };
                    return Ok(Some((test, declaration)));
                }
                // 载荷类型：Ok 取 value，Err 取 error
                match callee.as_str() {
                    "Ok" => match ok_payload {
                        "const char*" => {
                            self.declare_string(&binding);
                            // Json.serialize 的 Ok 载荷在 .text 字段；其余结果的文本在 .value
                            let field = if subject_ty == "hi_json_str_result" {
                                "text"
                            } else {
                                "value"
                            };
                            Ok(Some((
                                format!("!{holder}.is_err"),
                                Some(format!("const char* {binding} = {holder}.{field};")),
                            )))
                        }
                        "hi_slist" => {
                            self.str_lists.insert(binding.clone());
                            Ok(Some((
                                format!("!{holder}.is_err"),
                                Some(format!("hi_slist {binding} = {holder}.value;")),
                            )))
                        }
                        "hi_datetime" => {
                            self.datetimes.insert(binding.clone());
                            Ok(Some((
                                format!("!{holder}.is_err"),
                                Some(format!("hi_datetime {binding} = {holder}.value;")),
                            )))
                        }
                        "hi_duration" => {
                            self.durations.insert(binding.clone());
                            Ok(Some((
                                format!("!{holder}.is_err"),
                                Some(format!("hi_duration {binding} = {holder}.value;")),
                            )))
                        }
                        "hi_regex*" => {
                            self.regexes.insert(binding.clone());
                            Ok(Some((
                                format!("!{holder}.is_err"),
                                Some(format!("hi_regex *{binding} = {holder}.value;")),
                            )))
                        }
                        "hi_json*" => {
                            self.jsons.insert(binding.clone());
                            Ok(Some((
                                format!("!{holder}.is_err"),
                                Some(format!("hi_json *{binding} = {holder}.value;")),
                            )))
                        }

                        "hi_float" => {
                            self.declare_float(&binding);
                            Ok(Some((
                                format!("!{holder}.is_err"),
                                Some(format!("hi_float {binding} = {holder}.value;")),
                            )))
                        }
                        // 记录载荷：Ok 的实例在 obj 槽里，绑定时按值取出来
                        other if self.records.contains_key(other) => {
                            let record = other.to_string();
                            self.record_vars.insert(binding.clone(), record.clone());
                            Ok(Some((
                                format!("!{holder}.is_err"),
                                Some(format!(
                                    "{record} {binding} = *({record}*){holder}.obj;"
                                )),
                            )))
                        }
                        _ => {
                            self.declare_int(&binding);
                            Ok(Some((
                                format!("!{holder}.is_err"),
                                Some(format!("hi_int {binding} = {holder}.value;")),
                            )))
                        }
                    },
                    "Err" => {
                        // Json 的错误对象带 path / position；其余 Result 的错误就是文本。
                        // 记录载荷的 Err 侧同样由静态类型决定：JsonError 走 obj 槽。
                        if err_json {
                            self.json_errors.insert(binding.clone());
                            return Ok(Some((
                                format!("{holder}.is_err"),
                                Some(format!(
                                    "hi_json_error {binding} = *(hi_json_error*){holder}.obj;"
                                )),
                            )));
                        }
                        if subject_ty == "hi_json_result" || subject_ty == "hi_json_str_result" {
                            self.json_errors.insert(binding.clone());
                            return Ok(Some((
                                format!("{holder}.is_err"),
                                Some(format!(
                                    "hi_json_error {binding} = {{ {holder}.error, {holder}.path, {holder}.position, {holder}.has_position }};"
                                )),
                            )));
                        }
                        self.declare_string(&binding);
                        Ok(Some((
                            format!("{holder}.is_err"),
                            Some(format!("const char* {binding} = {holder}.error;")),
                        )))
                    }
                    other => Err(format!("C 后端不支持该模式 {other}")),
                }
            }
            NodeKind::Pattern => match pattern.children.first() {
                Some(inner) => self.pattern_test(inner, holder, ok_payload, subject_ty, err_json),
                None => Ok(None),
            },
            NodeKind::DotName => {
                // 模式位置的 `.name` 是**常量模式**：值是去掉前导点的文本，与
                // DotName 表达式一致，不登记成变体、也不绑定变量（见 0004）。
                let name = pattern.text.clone().unwrap_or_default();
                if subject_ty != "const char*" {
                    return Err(format!(
                        "模式 .{name} 是文本常量，只能匹配 Text，被匹配值的类型是 {subject_ty}"
                    ));
                }
                let expected = c_string(&name);
                Ok(Some((format!("strcmp({holder}, {expected}) == 0"), None)))
            }
            NodeKind::Name => {
                let name = pattern.text.clone().unwrap_or_default();
                // Json 的六个变体名都是保留字：裸模式按种类编号判断
                let json_kind = match name.as_str() {
                    "JsonNull" => Some(1),
                    "JsonBool" => Some(2),
                    "JsonNumber" => Some(3),
                    "JsonString" => Some(4),
                    "JsonArray" => Some(5),
                    "JsonObject" => Some(6),
                    _ => None,
                };
                if let Some(kind) = json_kind {
                    self.used_native = true;
                    return Ok(Some((format!("hi_json_kind_value({holder}) == {kind}"), None)));
                }
                if self.variants.contains(&name) {
                    Ok(Some((format!("{holder} == {name}"), None)))
                } else {
                    Err(format!("C 后端暂不支持 switch 绑定模式（{name}）"))
                }
            }
            NodeKind::Literal => {
                let value = self.emit_literal(pattern)?;
                Ok(Some((format!("{holder} == {value}"), None)))
            }
            other => Err(format!("C 后端暂不支持该模式 {}", other.as_str())),
        }
    }

    fn emit_for(&mut self, node: &Node) -> Result<(), String> {
        let clause = node
            .children
            .iter()
            .find(|c| c.kind == NodeKind::ForClause)
            .ok_or_else(|| "for 缺少子句".to_string())?;
        let pattern = clause
            .children
            .first()
            .ok_or_else(|| "for 缺少绑定".to_string())?;
        let name = pattern
            .children
            .first()
            .and_then(|c| c.text.clone())
            .or_else(|| pattern.text.clone())
            .ok_or_else(|| "for 绑定缺少名字".to_string())?;
        let iterable = clause
            .children
            .get(1)
            .ok_or_else(|| "for 缺少迭代表达式".to_string())?;
        let body = node
            .children
            .iter()
            .find(|c| c.kind == NodeKind::Block || c.kind == NodeKind::ExprStmt)
            .ok_or_else(|| "for 缺少循环体".to_string())?;

        // ---- 分区循环：for i, x in E with N parts（0004:38-42 / 0031 D7.1）----
        //
        // 连续切分、余数归靠前的段；段号是 i，x 仍是元素；N ≥ 1（运行期兜底），
        // len(E) < N 时后面的段是空段（不执行循环体）。P1 只做顺序执行（0031 D2）：
        // 段按段号升序跑，段内保持原顺序。
        if let Some(partition) = clause.children.iter().find(|c| c.kind == NodeKind::Partition) {
            let bindings: Vec<String> = pattern
                .children
                .iter()
                .filter_map(|c| c.text.clone())
                .collect();
            if bindings.is_empty() {
                return Err("for 绑定为空".into());
            }
            let count_node = partition
                .children
                .first()
                .ok_or_else(|| "with 之后缺少分区数".to_string())?;
            // 求值顺序（0028）：迭代表达式在 `with` 之前，所以先求 E、再求分区数。
            // 区间：切成 N 段后逐段推进
            if iterable.kind == NodeKind::Binary {
                let op = iterable.text.clone().unwrap_or_default();
                if op == ".." || op == "..." {
                    let from_code = self.emit_expr(&iterable.children[0])?;
                    let to_code = self.emit_expr(&iterable.children[1])?;
                    let from = self.fresh();
                    self.line(format!("hi_int {from} = {from_code};"));
                    let to = self.fresh();
                    self.line(format!("hi_int {to} = {to_code};"));
                    let length = self.fresh();
                    let close = if op == "..." { " + 1" } else { "" };
                    self.line(format!("hi_int {length} = {to} - {from}{close};"));
                    self.line(format!("if ({length} < 0) {length} = 0;"));
                    let count_code = self.emit_expr(count_node)?;
                    return self.emit_partition_loops(
                        partition,
                        &count_code,
                        &length,
                        &bindings,
                        PartitionElement::Range { from: from.clone() },
                        body,
                    );
                }
            }
            if iterable.kind == NodeKind::Name {
                let list_name = iterable.text.clone().unwrap_or_default();
                if self.lists.contains(&list_name) {
                    let source = self.emit_expr(iterable)?;
                    let holder = self.fresh();
                    self.line(format!("hi_ilist {holder} = {source};"));
                    let length = self.fresh();
                    self.line(format!("hi_int {length} = {holder}.len;"));
                    let count_code = self.emit_expr(count_node)?;
                    return self.emit_partition_loops(
                        partition,
                        &count_code,
                        &length,
                        &bindings,
                        PartitionElement::IntList { holder },
                        body,
                    );
                }
                return Err(format!(
                    "C 后端暂不支持在分区循环里迭代 {list_name}（见 0031 P1：目前只支持整数列表与区间）"
                ));
            }
            return Err(
                "C 后端暂不支持在分区循环里迭代该表达式（见 0031 P1：目前只支持整数列表与区间）"
                    .to_string(),
            );
        }
        // 区间：a..b 或 a...b
        if iterable.kind == NodeKind::Binary {
            let op = iterable.text.clone().unwrap_or_default();
            if op == ".." || op == "..." {
                let from = self.emit_expr(&iterable.children[0])?;
                let to = self.emit_expr(&iterable.children[1])?;
                let compare = if op == "..." { "<=" } else { "<" };
                let counter = self.fresh();
                self.declare_int(&counter);
                self.declare_int(&name);
                self.line(format!("for (hi_int {counter} = {from}; {counter} {compare} {to}; {counter}++) {{"));
                self.indent += 1;
                self.line(format!("hi_int {name} = {counter};"));
                self.emit_stmt(body)?;
                self.indent -= 1;
                self.line("}".to_string());
                return Ok(());
            }
        }
        // chunk 迭代：for block in xs.iter().chunk(n) —— 展开成按块取子列表
        if let Some((source, size_node)) = iter_as_chunk(iterable) {
            let source_code = self.emit_expr(&source)?;
            let size = self.emit_expr(&size_node)?;
            let holder = self.fresh();
            self.line(format!("hi_ilist {holder} = {source_code};"));
            let counter = self.fresh();
            self.declare_int(&counter);
            self.declare_int(&name);
            self.line(format!(
                "for (hi_int {counter} = 0; {counter} < {holder}.len; {counter} += {size}) {{"
            ));
            self.indent += 1;
            let take = self.fresh();
            self.line(format!(
                "hi_int {take} = ({holder}.len - {counter} < {size}) ? ({holder}.len - {counter}) : {size};"
            ));
            let slice_items = self.fresh();
            self.line(format!(
                "hi_int *{slice_items} = malloc(sizeof(hi_int) * (size_t){take});"
            ));
            self.line(format!(
                "for (hi_int j = 0; j < {take}; j++) {slice_items}[j] = {holder}.items[{counter} + j];"
            ));
            self.line(format!("hi_ilist {name} = {{ {take}, {slice_items} }};"));
            self.lists.insert(name.clone());
            self.emit_stmt(body)?;
            self.indent -= 1;
            self.line("}".to_string());
            return Ok(());
        }
        // 列表迭代：for x in xs / for i, x in xs
        let bindings: Vec<String> = pattern
            .children
            .iter()
            .filter_map(|c| c.text.clone())
            .collect();
        // MapEntry 列表：for entry in m.entries() / for entry in es（见 map.md 示例）
        let entries_source = match iterable.kind {
            NodeKind::Name => {
                let name = iterable.text.clone().unwrap_or_default();
                if self.entry_lists.contains(&name) {
                    Some(self.emit_expr(iterable)?)
                } else {
                    None
                }
            }
            NodeKind::Call => {
                if self.expr_ctype(iterable) == "hi_entries" {
                    Some(self.emit_expr(iterable)?)
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(source) = entries_source {
            if bindings.is_empty() {
                return Err("for 绑定为空".into());
            }
            let holder = self.fresh();
            self.line(format!("hi_entries {holder} = {source};"));
            let index_name = self.fresh();
            self.declare_int(&index_name);
            self.line(format!(
                "for (hi_int {index_name} = 0; {index_name} < {holder}.len; {index_name}++) {{"
            ));
            self.indent += 1;
            let entry = bindings.last().cloned().unwrap_or_default();
            if bindings.len() >= 2 {
                self.declare_int(&bindings[0]);
                self.line(format!("hi_int {} = {index_name};", bindings[0]));
            }
            self.line(format!(
                "MapEntry {entry} = (MapEntry){{ {holder}.keys[{index_name}], {holder}.values[{index_name}] }};"
            ));
            self.record_vars.insert(entry.clone(), "MapEntry".to_string());
            // 循环变量的 V 决定 entry.value 的拆箱方式
            if let Some(value_ty) = self.entry_value_ctype(iterable) {
                self.entry_values.insert(entry, value_ty);
            }
            self.emit_stmt(body)?;
            self.indent -= 1;
            self.line("}".to_string());
            return Ok(());
        }
        if iterable.kind == NodeKind::Name {
            let list_name = iterable.text.clone().unwrap_or_default();
            if let Some(record) = self.record_lists.get(&list_name).cloned() {
                if bindings.is_empty() {
                    return Err("for 绑定为空".into());
                }
                let index_name = self.fresh();
                self.declare_int(&index_name);
                self.line(format!(
                    "for (hi_int {index_name} = 0; {index_name} < {list_name}.len; {index_name}++) {{"
                ));
                self.indent += 1;
                let element = format!(
                    "(*( {record} *){list_name}.items[{index_name}])"
                );
                if bindings.len() >= 2 {
                    self.declare_int(&bindings[0]);
                    self.line(format!("hi_int {} = {index_name};", bindings[0]));
                    self.record_vars
                        .insert(bindings[1].clone(), record.clone());
                    self.line(format!("{record} {} = {element};", bindings[1]));
                } else {
                    self.record_vars
                        .insert(bindings[0].clone(), record.clone());
                    self.line(format!("{record} {} = {element};", bindings[0]));
                }
                self.emit_stmt(body)?;
                self.indent -= 1;
                self.line("}".to_string());
                return Ok(());
            }
            // 值槽列表：for v in m.values() —— 元素按元素静态类型拆箱
            if self.vlists.contains_key(&list_name) {
                if bindings.is_empty() {
                    return Err("for 绑定为空".into());
                }
                let element = self
                    .vlists
                    .get(&list_name)
                    .cloned()
                    .unwrap_or_default();
                if element.is_empty() {
                    return Err(format!(
                        "C 后端无法确定 {list_name} 的元素类型（List<Number> / List<Boolean> 需要标注）"
                    ));
                }
                let index_name = self.fresh();
                self.declare_int(&index_name);
                self.line(format!(
                    "for (hi_int {index_name} = 0; {index_name} < {list_name}.len; {index_name}++) {{"
                ));
                self.indent += 1;
                if bindings.len() >= 2 {
                    self.declare_int(&bindings[0]);
                    self.line(format!("hi_int {} = {index_name};", bindings[0]));
                }
                let element_name = bindings.last().cloned().unwrap_or_default();
                let value = self.unbox_value(&element, &format!("{list_name}.items[{index_name}]"))?;
                match element.as_str() {
                    "hi_float" => self.declare_float(&element_name),
                    // List<Boolean> 的元素是 int：与整数元素分开登记，打印才会是 true/false
                    "int" => self.declare_bool(&element_name),
                    _ => self.declare_int(&element_name),
                }
                self.line(format!("{element} {element_name} = {value};"));
                self.emit_stmt(body)?;
                self.indent -= 1;
                self.line("}".to_string());
                return Ok(());
            }
            if !self.lists.contains(&list_name) {
                return Err(format!("C 后端无法确定 {list_name} 是整数列表"));
            }
            if bindings.is_empty() {
                return Err("for 绑定为空".into());
            }
            let index_name = self.fresh();
            self.declare_int(&index_name);
            self.line(format!(
                "for (hi_int {index_name} = 0; {index_name} < {list_name}.len; {index_name}++) {{"
            ));
            self.indent += 1;
            self.declare_int(&bindings[0]);
            if bindings.len() >= 2 {
                self.line(format!("hi_int {} = {index_name};", bindings[0]));
                self.declare_int(&bindings[1]);
                self.line(format!("hi_int {} = {list_name}.items[{index_name}];", bindings[1]));
            } else {
                self.line(format!("hi_int {} = {list_name}.items[{index_name}];", bindings[0]));
            }
            self.emit_stmt(body)?;
            self.indent -= 1;
            self.line("}".to_string());
            return Ok(());
        }
        Err("C 后端只支持区间或列表 for".to_string())
    }

    /// 分区循环的切分与两重循环落地（0004:41-42 / 0031 D7.1）。
    ///
    /// 连续切分、余数归靠前的段：段 p 的长度 = len/N + (p < len%N ? 1 : 0)。
    /// 外层跑段号（0..N-1），内层跑段内元素（保持原顺序）；空段的内层一次都不执行。
    /// P1 没有并行（0031 D2）：段按段号升序顺序执行，段内也保持原顺序。
    fn emit_partition_loops(
        &mut self,
        partition: &Node,
        count_code: &str,
        length_code: &str,
        bindings: &[String],
        element: PartitionElement,
        body: &Node,
    ) -> Result<(), String> {
        let line = self.token_line(partition.start);
        let parts = self.fresh();
        self.declare_int(&parts);
        self.line(format!("hi_int {parts} = {count_code};"));
        // 文案与 LLVM 后端逐字节相同（两路 stderr 必须一致）
        self.line(format!(
            "if ({parts} < 1) hi_runtime_error({line}, \"分区数必须 ≥ 1（见 0031）\");"
        ));
        let len = self.fresh();
        self.declare_int(&len);
        self.line(format!("hi_int {len} = {length_code};"));
        let base = self.fresh();
        self.declare_int(&base);
        self.line(format!("hi_int {base} = {len} / {parts};"));
        let extra = self.fresh();
        self.declare_int(&extra);
        self.line(format!("hi_int {extra} = {len} % {parts};"));
        let cursor = self.fresh();
        self.declare_int(&cursor);
        self.line(format!("hi_int {cursor} = 0;"));
        let part = self.fresh();
        self.declare_int(&part);
        self.line(format!("for (hi_int {part} = 0; {part} < {parts}; {part}++) {{"));
        self.indent += 1;
        let size = self.fresh();
        self.declare_int(&size);
        self.line(format!(
            "hi_int {size} = {base} + ({part} < {extra} ? 1 : 0);"
        ));
        let offset = self.fresh();
        self.declare_int(&offset);
        self.line(format!(
            "for (hi_int {offset} = {cursor}; {offset} < {cursor} + {size}; {offset}++) {{"
        ));
        self.indent += 1;
        // 循环头绑定：`for i, x` 的第一个是**段号**，第二个是元素；单绑定是元素
        if bindings.len() >= 2 {
            self.declare_int(&bindings[0]);
            self.line(format!("hi_int {} = {part};", bindings[0]));
        }
        let element_name = bindings.last().cloned().unwrap_or_default();
        let element_code = match &element {
            PartitionElement::Range { from } => format!("({from} + {offset})"),
            PartitionElement::IntList { holder } => format!("{holder}.items[{offset}]"),
        };
        self.declare_int(&element_name);
        self.line(format!("hi_int {element_name} = {element_code};"));
        self.emit_stmt(body)?;
        self.indent -= 1;
        self.line("}".to_string());
        self.line(format!("{cursor} += {size};"));
        self.indent -= 1;
        self.line("}".to_string());
        Ok(())
    }

    fn emit_expr(&mut self, node: &Node) -> Result<String, String> {
        match node.kind {
            NodeKind::Literal => self.emit_literal(node),
            NodeKind::Name => {
                let name = node.text.clone().unwrap_or_default();
                if self.variants.contains(&name) {
                    return Ok(name);
                }
                if name == "true" {
                    return Ok("1".into());
                }
                if name == "false" {
                    return Ok("0".into());
                }
                if name == "null" {
                    return Err("C 后端不支持 null".into());
                }
                if self.variants.contains(&name) {
                    return Ok(name);
                }
                Ok(name)
            }
            NodeKind::Unary => self.emit_unary(node),
            NodeKind::Binary => self.emit_binary(node),
            // 表达式层 `then`（见 0028「二·补」）：
            //   A then B  ≡  { let __t = A; B; __t }
            // 值取**左侧**、右侧只作副作用，所以左侧必须留住：GNU 语句表达式里
            // 用左侧自己的 ctype 声明临时变量接住它，再执行右侧，最后返回临时变量。
            // 语句的自然先后顺序保证左先于右；子表达式自己写的临时代码先 drain 再包。
            NodeKind::Then => {
                let left = node
                    .children
                    .first()
                    .ok_or_else(|| "then 缺少左操作数".to_string())?;
                let right = node
                    .children
                    .get(1)
                    .ok_or_else(|| "then 缺少右操作数".to_string())?;
                let left_ty = self.expr_ctype(left);
                let start = self.lines.len();
                let left_value = self.emit_expr(left)?;
                // 左侧是 Unit（`print` 之类，展开成 "hi_print_str(...); hi_nl();"）
                // 时没有可留住的值：整条表达式退化成语句序列。
                if left_ty == "void" || left_value.is_empty() {
                    if !left_value.is_empty() {
                        self.line(format!("{left_value};"));
                    }
                    let right_value = self.emit_expr(right)?;
                    if !right_value.is_empty() {
                        self.line(format!("{right_value};"));
                    }
                } else {
                    let hole = self.fresh();
                    self.line(format!("{left_ty} {hole} = {left_value};"));
                    let right_value = self.emit_expr(right)?;
                    if !right_value.is_empty() {
                        self.line(format!("{right_value};"));
                    }
                    self.line(format!("{hole};"));
                }
                let body: Vec<String> = self.lines.drain(start..).collect();
                Ok(format!("({{ {} }})", body.join("\n")))
            }
            // 表达式位置的 if：let v = if c then a else b
            // 用 GNU 语句表达式落地：({ T out; if (c) { ...; out = a; } else { ...; out = b; } out; })
            NodeKind::IfExpr => {
                let cond = node
                    .children
                    .first()
                    .ok_or_else(|| "if 表达式缺少条件".to_string())?;
                let then_node = node.children.get(1);
                let else_node = node.children.get(2);
                let out_ty = else_node
                    .or(then_node)
                    .map(|branch| self.expr_ctype(branch))
                    .unwrap_or_else(|| "hi_int".to_string());
                // 分支里的临时语句要挪进各自的块，不能无条件执行。
                let start = self.lines.len();
                let cond_code = self.emit_expr(cond)?;
                let cond_lines: Vec<String> = self.lines.drain(start..).collect();
                let start = self.lines.len();
                let then_code = match then_node {
                    Some(branch) => Some(self.emit_expr(branch)?),
                    None => None,
                };
                let then_lines: Vec<String> = self.lines.drain(start..).collect();
                let start = self.lines.len();
                let else_code = match else_node {
                    Some(branch) => Some(self.emit_expr(branch)?),
                    None => None,
                };
                let else_lines: Vec<String> = self.lines.drain(start..).collect();

                let out = self.fresh();
                let zero = self.default_return(&out_ty);
                let mut parts: Vec<String> = cond_lines;
                parts.push(format!("{out_ty} {out} = {zero};"));
                parts.push(format!("if ({cond_code}) {{"));
                parts.extend(then_lines);
                if let Some(code) = then_code {
                    parts.push(format!("{out} = {code};"));
                }
                parts.push("}".to_string());
                if let Some(code) = else_code {
                    parts.push("else {".to_string());
                    parts.extend(else_lines);
                    parts.push(format!("{out} = {code};"));
                    parts.push("}".to_string());
                }
                parts.push(format!("{out};"));
                Ok(format!("({{ {} }})", parts.join("\n")))
            }
            NodeKind::SwitchExpr => self.emit_switch_expr(node),
            NodeKind::Call => self.emit_call(node),
            // quote { ... }：编译期就把源码文本变成字符串常量，块内**不求值**（见 0026）
            NodeKind::Quote => {
                let block = node
                    .children
                    .first()
                    .ok_or_else(|| "quote 缺少内容".to_string())?;
                let text = crate::meta::quote_text(self.src, self.tokens, block);
                Ok(c_string(text))
            }
            // comptime { ... }：静态缓存，首次执行时求值一次，之后直接读（见下方 emit_comptime）
            NodeKind::Macro if node.text.is_none() => self.emit_comptime(node),
            // $$name(args)$$：展开成块后按普通表达式编译（见 0027）
            NodeKind::MacroCall => {
                let expanded = self.expand_macro(node)?;
                self.expand_depth += 1;
                let result = self.emit_block_value(&expanded, "宏体");
                self.expand_depth -= 1;
                result.map(|(value, _ty)| value)
            }
            // 前导点隐式成员：.debug 在解释器里就是字符串 "debug"（去掉点）
            NodeKind::DotName => Ok(c_string(&node.text.clone().unwrap_or_default())),
            NodeKind::Member => {
                if let Some(path) = crate::parser::member_path(node) {
                    if path == "Math.Constants"
                        || path == "Integer.Constants"
                        || path == "Time.Constants"
                        || path == "Json.Constants"
                    {
                        return Err(format!("{path} 是只读命名空间，不能单独取值"));
                    }
                    if path == "Json.Constants.Null" {
                        self.used_native = true;
                        return Ok("hi_json_null_value()".to_string());
                    }
                    if let Some(value) = crate::time::time_constant(&path) {
                        return Ok(c_string(value));
                    }
                    if let Some(value) = crate::eval::math_constant(&path) {
                        return Ok(format!("{value:?}"));
                    }
                    if let Some(value) = crate::eval::integer_constant(&path) {
                        // 带 LL 后缀：hi_int 是 long long；i64::MIN 写成「-max-1」，
                        // 否则 9223372036854775808 超出 long long 字面量范围。
                        return Ok(if value == i64::MIN as i128 {
                            "(-9223372036854775807LL - 1)".to_string()
                        } else {
                            format!("{value}LL")
                        });
                    }
                }
                let label = node.text.clone().unwrap_or_default();
                let field = label.trim_start_matches("?.").trim_start_matches('.');
                let inner = node
                    .children
                    .first()
                    .ok_or_else(|| "成员访问缺少接收者".to_string())?;
                let base = self.emit_expr(inner)?;
                if field == "value" && self.cells.contains(&base) {
                    return Ok(format!("(*{base}).value"));
                }
                // t.unix：**派生属性**（DateTime 里没有这个存储字段），自 epoch 的整秒
                if field == "unix" && self.expr_ctype(inner) == "hi_datetime" {
                    self.used_time = true;
                    return Ok(format!("hi_time_unix_seconds({base})"));
                }
                // t.zone：同样不是存储字段（原生后端没有区域名，只有偏移）
                if field == "zone" && self.expr_ctype(inner) == "hi_datetime" {
                    self.used_time = true;
                    return Ok(format!("hi_time_zone_name({base})"));
                }
                if field == "length" && self.expr_ctype(inner) == "hi_vlist" {
                    // 接收者可以是变量，也可以是 values() 这类表达式：先落地一次
                    let holder = self.fresh();
                    return Ok(format!(
                        "({{ hi_vlist {holder} = {base}; {holder}.len; }})"
                    ));
                }
                if field == "length"
                    && matches!(
                        self.expr_ctype(inner).as_str(),
                        "hi_ilist" | "hi_slist" | "hi_map" | "hi_entries"
                    )
                {
                    return Ok(format!("{base}.len"));
                }
                if field == "length" && self.expr_ctype(inner) == "hi_rlist" {
                    return Ok(format!("hi_rlist_length({base})"));
                }
                // Json.length：非容器为 0
                if field == "length" && self.expr_ctype(inner) == "hi_json*" {
                    self.used_native = true;
                    return Ok(format!("hi_json_length_value({base})"));
                }
                // 字符串错误载荷：Err(e) 的 e 在 C 里就是 const char*。
                // message 是恒等取值（与 Error.message() 的语义一致）；
                // path / position 是 JsonError 专有字段，字符串上没有——明确报错，
                // 而不是生成 e.path 这种编译不过的成员访问。
                if self.expr_ctype(inner) == "const char*"
                    && matches!(field, "message" | "path" | "position")
                {
                    return if field == "message" {
                        Ok(base)
                    } else {
                        Err(format!(
                            "字符串错误没有 {field}（path / position 只在 JsonError 上）；请用 e.message()"
                        ))
                    };
                }
                // JsonError 的字段（Err(e) 绑定的对象）
                if self.expr_ctype(inner) == "hi_json_error" {
                    return Ok(match field {
                        "path" | "message" => format!("{base}.{field}"),
                        "position" => format!("(hi_opt_int){{ {base}.has_position, {base}.position }}"),
                        _ => format!("{base}.{field}"),
                    });
                }
                // MapEntry 的 value 是 hi_val 值槽：按 V 的静态类型拆箱
                if self.expr_ctype(inner) == "MapEntry" && field == "value" {
                    if let Some(value_ty) = inner
                        .text
                        .clone()
                        .and_then(|name| self.entry_values.get(&name).cloned())
                    {
                        return self.unbox_value(&value_ty, &format!("{base}.value"));
                    }
                }
                // 记录列表的元素是记录指针，取值时解引用成记录本身
                Ok(format!("{base}.{field}"))
            }
            NodeKind::Index => {
                let base = node
                    .children
                    .first()
                    .ok_or_else(|| "下标缺少目标".to_string())?;
                let base_code = self.emit_expr(base)?;
                let index = match node.children.get(1) {
                    Some(node) => self.emit_expr(node)?,
                    None => return Err("下标缺少索引".to_string()),
                };
                if self.expr_ctype(base) == "hi_rlist" {
                    let name = base.text.clone().unwrap_or_default();
                    let Some(record) = self.record_lists.get(&name).cloned() else {
                        return Err(format!("C 后端无法确定 {name} 的元素记录类型"));
                    };
                    return Ok(format!(
                        "(*( {record} *)hi_rlist_get({base_code}, {index}))"
                    ));
                }
                // 值槽列表：元素是 hi_val，按元素静态类型拆箱（Number / Boolean）
                if self.expr_ctype(base) == "hi_vlist" {
                    let element = self.vlist_element_ctype(base).unwrap_or_default();
                    if element.is_empty() {
                        return Err(
                            "C 后端无法确定值槽列表的元素类型（List<Number> / List<Boolean> 需要标注）"
                                .to_string(),
                        );
                    }
                    return self.unbox_value(&element, &format!("{base_code}.items[{index}]"));
                }
                return Ok(format!("({base_code}.items[{index}])"));
            }
            NodeKind::Lambda => Ok(self.emit_lambda(node)?),
            // 空槽 = 元素类型的零值（0004:46 / SYN-19）；类型推不出来按 Integer 的零值，
            // 与 `[ ... n ]` 同一条兜底规则，也与解释器一致。
            NodeKind::Hole => Ok("0".to_string()),
            NodeKind::ListFill => {
                let length = match node.children.first() {
                    Some(child) => self.emit_expr(child)?,
                    None => return Err("定长列表缺少长度表达式".to_string()),
                };
                if let Some(seed) = node.children.get(1) {
                    let value = self.emit_expr(seed)?;
                    return Ok(format!(
                        "(hi_ilist){{ {length}, hi_list_filled({length}, {value}) }}"
                    ));
                }
                return Ok(format!("(hi_ilist){{ {length}, hi_list_zeroed({length}) }}"));
            }
            NodeKind::Map => {
                // 值槽是 hi_val：字面量里的值按 V 的静态类型装箱（见 map.md）
                let value_ty = self.map_value_ctype(node).ok_or_else(|| {
                    "C 后端无法确定映射字面量的值类型：值必须同为 Integer / Number / Boolean / Text / 记录 / Json"
                        .to_string()
                })?;
                let mut keys = Vec::new();
                let mut values = Vec::new();
                for entry in &node.children {
                    if entry.kind != NodeKind::Binary || entry.children.len() < 2 {
                        continue;
                    }
                    keys.push(self.emit_expr(&entry.children[0])?);
                    let rendered = self.emit_expr(&entry.children[1])?;
                    values.push(self.box_value(&value_ty, &rendered)?);
                }
                let count = keys.len();
                let key_arr = format!("hi_mk_{}", self.arrays.len());
                self.arrays.push((key_arr.clone(), keys.clone()));
                // 值槽数组放堆上：栈上的临时数组会让 Map 变量在循环里互相踩
                let val_arr = self.fresh();
                let mut setup = format!("hi_val *{val_arr} = hi_vals({count}); ");
                for (index, value) in values.iter().enumerate() {
                    setup.push_str(&format!("{val_arr}[{index}] = {value}; "));
                }
                return Ok(format!(
                    "({{ {setup}(hi_map){{ {count}, {key_arr}, {val_arr} }}; }})"
                ));
            }
            NodeKind::List => {
                // [MapEntry(key: ..., value: ...), ...] → hi_entries（并行数组）
                if Self::is_mapentry_list(node) {
                    let value_ty = self.entry_value_ctype(node).ok_or_else(|| {
                        "C 后端无法确定 MapEntry 的值类型（List<MapEntry<K, V>>）".to_string()
                    })?;
                    let mut keys = Vec::new();
                    let mut values = Vec::new();
                    for child in &node.children {
                        let mut key = "\"\"".to_string();
                        let mut value = String::new();
                        for param in child
                            .children
                            .iter()
                            .skip(1)
                            .filter(|c| c.kind == NodeKind::Param)
                        {
                            let Some(expr) = param.children.first() else {
                                continue;
                            };
                            let rendered = self.emit_expr(expr)?;
                            match param.text.as_deref() {
                                Some("key") => key = rendered,
                                Some("value") => value = self.box_value(&value_ty, &rendered)?,
                                _ => {}
                            }
                        }
                        keys.push(key);
                        values.push(value);
                    }
                    let count = keys.len();
                    let key_arr = format!("hi_ek_{}", self.arrays.len());
                    self.arrays.push((key_arr.clone(), keys));
                    let val_arr = self.fresh();
                    let mut setup = format!("hi_val *{val_arr} = hi_vals({count}); ");
                    for (index, value) in values.iter().enumerate() {
                        setup.push_str(&format!("{val_arr}[{index}] = {value}; "));
                    }
                    return Ok(format!(
                        "({{ {setup}(hi_entries){{ {count}, {key_arr}, {val_arr} }}; }})"
                    ));
                }
                // 记录列表：元素是指向记录的指针，元素本身由 hi_record_box 复制
                if let Some(record) = self.record_element_of_expr(node) {
                    let mut items = Vec::new();
                    for child in &node.children {
                        let value = self.emit_expr(child)?;
                        items.push(format!(
                            "hi_record_box((hi_int)sizeof({record}), ({record}[]){{ {value} }})"
                        ));
                    }
                    return Ok(format!(
                        "hi_rlist_from({}, (void*[]){{ {} }})",
                        items.len(),
                        items.join(", ")
                    ));
                }
                let all_strings = !node.children.is_empty()
                    && node
                        .children
                        .iter()
                        .all(|child| self.expr_ctype(child) == "const char*");
                if all_strings {
                    let mut items = Vec::new();
                    for child in &node.children {
                        items.push(self.emit_expr(child)?);
                    }
                    let name = format!("hi_sarr_{}", self.arrays.len());
                    let rendered: Vec<String> =
                        items.iter().map(|v| format!("{v}")).collect();
                    self.arrays.push((name.clone(), rendered));
                    return Ok(format!(
                        "hi_slist_from({}, {name})",
                        items.len()
                    ));
                }
                let mut items = Vec::new();
                for child in &node.children {
                    items.push(self.emit_expr(child)?);
                }
                let name = format!("hi_arr_{}", self.arrays.len());
                self.arrays.push((name.clone(), items.clone()));
                Ok(format!("(hi_ilist){{ {}, {name} }}", items.len()))
            }
            // 元组只在解释器实现（第一阶段）：给明确报错并指向文档，不静默降级成
            // List（那会改变长度语义），也不让用户以为「编译过了但跑出来不对」。
            NodeKind::Tuple => Err({
                "元组目前只在解释器实现，C 后端尚未支持（见 docs/decisions/0004-syntax-baseline.md \
                 「元组」）。请用 henosis run 运行，或把元组改写成同类型的 List"
                    .to_string()
            }),
            other => Err(format!("C 后端暂不支持表达式 {}", other.as_str())),
        }
    }

    /// `comptime { ... }`：**一次运行内只求值一次**，但保留块内副作用（见 0026）。
    ///
    /// 落地成 GNU 语句表达式 + 函数内静态缓存：
    ///
    /// ```c
    /// ({ static int hi_ctdone_1 = 0; static hi_int hi_ctval_1;
    ///    if (!hi_ctdone_1) { ...块内语句...; hi_ctval_1 = (块的值); hi_ctdone_1 = 1; }
    ///    hi_ctval_1; })
    /// ```
    ///
    /// 用**函数内**静态变量而不是文件作用域全局，是为了让块能引用外层局部变量
    /// （缓存键就是编译到这个节点一次，与解释器按节点缓存等价）。
    fn emit_comptime(&mut self, node: &Node) -> Result<String, String> {
        let block = node
            .children
            .first()
            .ok_or_else(|| "comptime 缺少块".to_string())?;
        if let Some(what) = crate::meta::comptime_io_call(block) {
            return Err(crate::meta::comptime_io_message(&what));
        }
        self.comptime_seq += 1;
        let seq = self.comptime_seq;
        let done = format!("hi_ctdone_{seq}");
        let value = format!("hi_ctval_{seq}");
        // 块内语句（含临时变量声明）先落进 lines，再整体搬进 if 的花括号里
        let start = self.lines.len();
        let saved = self.in_comptime;
        self.in_comptime = true;
        let body = self.emit_block_value(block, "comptime 块");
        self.in_comptime = saved;
        let (tail, ty) = body?;
        let body = self.lines.drain(start..).collect::<Vec<String>>().join("\n");
        Ok(format!(
            "({{ static int {done} = 0; static {ty} {value}; if (!{done}) {{ {body} {value} = ({tail}); {done} = 1; }} {value}; }})"
        ))
    }

    /// 一个**表达式块**的值：返回 (值的 C 表达式, 值的 C 类型)。
    ///
    /// comptime 块与宏体共用（两者都是一个 Block，值取末位表达式）。
    /// 与解释器 exec_block 同口径：块的值取最后一条语句；只有表达式语句会产生值，
    /// 末位是 let / for / if 时明确报错（不猜零值）。
    fn emit_block_value(&mut self, block: &Node, what: &str) -> Result<(String, String), String> {
        if block.kind != NodeKind::Block {
            let value = self.emit_expr(block)?;
            let ty = self.expr_ctype(block);
            return Ok((value, ty));
        }
        let Some((tail, head)) = block.children.split_last() else {
            return Err(format!("{what}是空的：需要一个产生值的表达式"));
        };
        for stmt in head {
            // 解释器里块内的 return 会提前结束块、把值当块值（见 eval_comptime）；
            // 原生后端目前只支持「return 作为块的最后一条语句」。
            if contains_return(stmt) {
                return Err(format!(
                    "{what}内的 return 只能作为块的最后一条语句（解释器允许提前返回块值；原生后端暂不支持）"
                ));
            }
            self.emit_stmt(stmt)?;
        }
        let inner = match tail.kind {
            NodeKind::ExprStmt => tail.children.first(),
            _ => None,
        }
        .ok_or_else(|| {
            format!("{what}必须以产生值的表达式结尾（C 后端限制；let / for / if 结尾暂不支持）")
        })?;
        if inner.kind == NodeKind::Unary && inner.text.as_deref() == Some("return") {
            // 块值 = return 的操作数（解释器把 Flow::Return(v) 当块值 v）
            let Some(payload) = inner.children.first() else {
                return Err(format!("{what}内裸 return 不能产生值"));
            };
            let code = self.emit_expr(payload)?;
            let ty = self.expr_ctype(payload);
            return Ok((code, ty));
        }
        if inner.kind == NodeKind::Unary {
            return Err(format!("{what}内不支持该一元运算"));
        }
        let value = self.emit_expr(inner)?;
        let ty = self.expr_ctype(inner);
        Ok((value, ty))
    }

    /// `$$name(args)$$`：编译期做纯语法展开，再把展开出来的块当普通表达式编译（见 0027）。
    ///
    /// 卫生性：宏体自己声明的名字统一加 `___macro序号` 后缀。三连下划线不会出现在任何
    /// **用户**标识符的编码结果里（names.rs 把 `_` 翻倍、`-` 变 `_`，交界处的
    /// 混排直接拒绝），所以不会与调用点的同名变量撞车。
    fn expand_macro(&mut self, node: &Node) -> Result<Node, String> {
        if self.expand_depth >= crate::meta::MACRO_MAX_DEPTH {
            return Err(crate::meta::macro_depth_message());
        }
        let (name, actual) = crate::meta::macro_call_parts(node)?;
        let def = self
            .macro_defs
            .get(&name)
            .cloned()
            .ok_or_else(|| format!("未定义的宏 {name}"))?;
        self.macro_seq += 1;
        let expanded =
            crate::meta::expand(&def, &actual, &format!("___macro{}", self.macro_seq))?;
        // comptime 里展开出来的 IO 调用同样要拒绝（解释器在运行期拦，原生后端在生成期拦）
        if self.in_comptime {
            if let Some(what) = crate::meta::comptime_io_call(&expanded) {
                return Err(crate::meta::comptime_io_message(&what));
            }
        }
        Ok(expanded)
    }

    /// 宏调用的静态类型：把实参代进去，取展开块尾表达式的类型（纯推导，不发射代码）。
    fn macro_call_ctype(&self, node: &Node) -> Option<String> {
        let (name, actual) = crate::meta::macro_call_parts(node).ok()?;
        let def = self.macro_defs.get(&name)?;
        let expanded = crate::meta::expand(def, &actual, "___type").ok()?;
        let tail = crate::meta::block_value_node(&expanded)?;
        Some(self.expr_ctype(tail))
    }

    /// 把 lambda 字面量编译成静态 C 函数，返回函数名。
    ///
    /// 只支持**非捕获** lambda：引用外部变量会报错（见 0023）。
    fn emit_lambda(&mut self, node: &Node) -> Result<String, String> {
        self.emit_lambda_with(node, None).map(|(name, _)| name)
    }

    /// lambda 的实参类型与返回类型都可以由调用点指定（mapValues 需要）。
    ///
    /// `expected_params` 非空时覆盖形参的静态类型，并放开记录返回类型——
    /// 列表的 map / filter 仍然走默认的整数推断（既有行为）。
    fn emit_lambda_with(
        &mut self,
        node: &Node,
        expected_params: Option<&[String]>,
    ) -> Result<(String, String), String> {
        let params: Vec<&Node> = node
            .children
            .iter()
            .filter(|c| c.kind == NodeKind::Param)
            .collect();
        let body = crate::eval::body_for(node)
            .ok_or_else(|| "lambda 缺少函数体".to_string())?;

        // 捕获检查：形参之外、函数里用到的名字一律视为捕获
        let mut allowed: std::collections::HashSet<String> =
            params.iter().filter_map(|p| p.text.clone()).collect();
        let mut referenced: Vec<String> = Vec::new();
        crate::lower::collect_referenced_names(&body, &mut referenced);
        for name in referenced {
            if allowed.contains(&name) {
                continue;
            }
            if self.has_fn(&name) || name == "print" {
                continue;
            }
            // 全局函数、内建名之外的名字都算捕获
            if self.classes.contains_key(&name) || self.records.contains_key(&name) {
                continue;
            }
            return Err(format!(
                "C 后端暂不支持捕获环境的 lambda（引用了 {name}；需要先有类型系统，见 0023）"
            ));
        }
        let _ = &mut allowed;

        let name = format!("hi_lam_{}", self.lambda_defs.len());
        // 无标注的形参按 hi_int——列表元素是整数，lambda 的实参来自那里（见 0023）
        let param_types: Vec<String> = match expected_params {
            Some(expected) => expected.to_vec(),
            None => params
                .iter()
                .map(|p| {
                    let annotated = p
                        .children
                        .iter()
                        .any(|c| matches!(c.kind, NodeKind::Type | NodeKind::TypeNullable));
                    if annotated {
                        self.ctype_of(p)
                    } else {
                        "hi_int".to_string()
                    }
                })
                .collect(),
        };
        let annotated_ret = node
            .children
            .iter()
            .rev()
            .any(|c| matches!(c.kind, NodeKind::Type | NodeKind::TypeNullable));
        let mut ret = if annotated_ret {
            self.return_ctype(node)
        } else if expected_params.is_some() {
            // mapValues 的值可以换成记录，因此用允许记录的推断
            self.lambda_return_ctype(node)
        } else {
            // 无标注：按函数体尾表达式的类型推断（见 0023）
            match crate::eval::body_for(node) {
                Some(body) => {
                    let tail = match body.kind {
                        NodeKind::Block => body
                            .children
                            .last()
                            .and_then(|stmt| stmt.children.first())
                            .unwrap_or(body),
                        _ => body,
                    };
                    let ty = self.expr_ctype(tail);
                    if ty == "const char*" && !self.strings.is_empty() {
                        ty
                    } else if ty == "hi_float" {
                        ty
                    } else {
                        "hi_int".to_string()
                    }
                }
                None => "hi_int".to_string(),
            }
        };
        let signature: Vec<String> = params
            .iter()
            .zip(param_types.iter())
            .map(|(p, ty)| format!("{ty} {}", p.text.clone().unwrap_or_default()))
            .collect();

        // 保存上下文
        let saved_lines = std::mem::take(&mut self.lines);
        let saved_indent = self.indent;
        let saved_vars = std::mem::take(&mut self.fn_returns);
        let saved_ints = std::mem::take(&mut self.ints);
        let saved_bools = std::mem::take(&mut self.bools);
        let saved_floats = std::mem::take(&mut self.floats);
        let saved_strings = std::mem::take(&mut self.strings);
        let saved_records = std::mem::take(&mut self.record_vars);
        for (p, ty) in params.iter().zip(param_types.iter()) {
            let param = p.text.clone().unwrap_or_default();
            if self.records.contains_key(ty) {
                // mapValues 的形参可以是记录：不登记就没有 x.field 的字段类型
                self.record_vars.insert(param, ty.clone());
                continue;
            }
            match ty.as_str() {
                "hi_float" => {
                    self.floats.insert(param);
                }
                "const char*" => {
                    self.strings.insert(param);
                }
                "int" => {
                    self.bools.insert(param);
                }
                _ => {
                    self.ints.insert(param);
                }
            }
        }
        // 形参类型登记之后再推断返回类型：lambda 体里的 x.name 依赖 x 的记录类型
        if expected_params.is_some() && !annotated_ret {
            ret = self.lambda_return_ctype(node);
        }
        // 原型用**与定义同一份**签名推导（`ret` 在上面的两段推断里已结算完毕，
        // 形参类型就是 `signature`）：先算一次、定义再算一次会算出不同的类型，
        // C 侧报 `conflicting types for 'hi_lam_0'`。
        self.lambda_prototypes
            .push(format!("static {ret} {name}({});", signature.join(", ")));
        self.indent = 1;
        self.line(format!("static {ret} {name}({}) {{", signature.join(", ")));
        self.indent = 1;
        // lambda 不是入口 main：void 语义的 return 要落成 return;
        let saved_entry = std::mem::replace(&mut self.entry_main_void, false);
        let result = self.emit_body(body, &ret);
        self.entry_main_void = saved_entry;
        result?;
        self.lines.push("}".to_string());
        let def = self.lines.join("\n");
        self.lines = saved_lines;
        self.indent = saved_indent;
        self.fn_returns = saved_vars;
        self.ints = saved_ints;
        self.bools = saved_bools;
        self.floats = saved_floats;
        self.strings = saved_strings;
        self.record_vars = saved_records;
        self.lambda_defs.push(def);
        Ok((name, ret))
    }

    /// lambda 是不是「把形参原样返回」（v => v）。
    fn lambda_is_identity(node: &Node) -> bool {
        let params: Vec<String> = node
            .children
            .iter()
            .filter(|c| c.kind == NodeKind::Param)
            .filter_map(|p| p.text.clone())
            .collect();
        let Some(body) = crate::eval::body_for(node) else {
            return false;
        };
        let tail = match body.kind {
            NodeKind::Block => body
                .children
                .last()
                .and_then(|stmt| stmt.children.first())
                .unwrap_or(body),
            _ => body,
        };
        matches!(tail.kind, NodeKind::Name)
            && tail.text.as_ref().is_some_and(|name| params.first() == Some(name))
    }

    /// mapValues 的桥接函数：把值槽拆成 V、交给 lambda、再把结果装成 V2 的槽。
    ///
    /// 运行时只管搬运 `hi_val`，不必知道 V / V2 是什么（见 map.md）。
    fn emit_map_values_lambda(
        &mut self,
        node: &Node,
        value_ty: &str,
    ) -> Result<(String, String), String> {
        let name = format!("hi_lamv_{}", self.lambda_defs.len());
        // 桥接函数与 `hi_lam_N` 同一处回填原型：它常作为函数指针出现在
        // 定义之前的调用点（`hi_map_mapValues(m, hi_lamv_0)`），不声明就是
        // `use of undeclared identifier`。
        self.lambda_prototypes
            .push(format!("static void {name}(hi_val *out, const hi_val *in);"));
        // 恒等（v => v）：直接搬运值槽，省一次拆箱/装箱，也避免 Boolean 的
        // 「C 侧 int / 解释器 Boolean」在往返中丢类型
        if Self::lambda_is_identity(node) {
            self.lambda_defs.push(format!(
                "static void {name}(hi_val *out, const hi_val *in) {{ *out = *in; }}\n"
            ));
            return Ok((name, value_ty.to_string()));
        }
        let (inner, inner_ret) = self.emit_lambda_with(node, Some(&[value_ty.to_string()]))?;
        // 出参 + 入参指针：不跨边界按值传 hi_val（见 0019）
        let unboxed = self.unbox_value(value_ty, "(*in)")?;
        let boxed = self.box_value(&inner_ret, &format!("{inner}({unboxed})"))?;
        self.lambda_defs.push(format!(
            "static void {name}(hi_val *out, const hi_val *in) {{ *out = {boxed}; }}\n"
        ));
        Ok((name, inner_ret))
    }

    fn emit_literal(&mut self, node: &Node) -> Result<String, String> {
        let mut text = node.text.clone().unwrap_or_default();
        if let Some(rest) = text.strip_prefix('\u{1}') {
            return Ok(c_string(rest));
        }
        if text.starts_with('"') {
            let inner = text.trim_start_matches('"').trim_end_matches('"');
            if inner.contains('{') {
                // 字符串插值：拼成 hi_fmt_begin() + 逐段追加
                let segments = split_interpolation(&inner);
                let slot = self.fresh();
                let mut code = format!("({{ char *{slot} = hi_fmt_begin();");
                for segment in segments {
                    match segment {
                        Segment::Text(text) => {
                            let unescaped = unescape_interpolation(&text);
                            if !unescaped.is_empty() {
                                code.push_str(&format!(
                                    "hi_fmt_str({slot}, {});",
                                    c_string(&unescaped)
                                ));
                            }
                        }
                        Segment::Expr(expr) => {
                            let inner_node = parse_expression(&expr)?;
                            let rendered = self.emit_expr(&inner_node)?;
                            if self.expr_ctype(&inner_node) == "hi_ilist" {
                                code.push_str(&format!(
                                    "hi_fmt_ilist({slot}, {rendered}.len, {rendered}.items);"
                                ));
                                continue;
                            }
                            let inner_ty = self.expr_ctype(&inner_node);
                            if inner_ty == "hi_opt_int" {
                                code.push_str(&format!(
                                    "hi_fmt_opt_int({slot}, {rendered}.has, {rendered}.value);"
                                ));
                                continue;
                            }
                            if inner_ty == "hi_json*" {
                                self.used_native = true;
                                code.push_str(&format!(
                                    "hi_fmt_str({slot}, hi_json_display_text({rendered}));"
                                ));
                                continue;
                            }
                            let appender = match inner_ty.as_str() {
                                "hi_float" => "hi_fmt_float",
                                "const char*" => "hi_fmt_str",
                                // Boolean 在 C 侧是 int：走 hi_fmt_bool，否则插值里印成 1/0
                                "int" => "hi_fmt_bool",
                                _ => "hi_fmt_int",
                            };
                            code.push_str(&format!("{appender}({slot}, {rendered});"));
                        }
                    }
                }
                code.push_str(&format!("{slot}; }})"));
                return Ok(code);
            }
            return Ok(c_string(&unescape_interpolation(inner)));
        }
        if text == "true" || text == "false" {
            return Ok(if text == "true" { "1".into() } else { "0".into() });
        }
        text = crate::lexer::clean_number_literal(&text);
        if let Some(num) = text.strip_suffix('b') {
            if let Ok(v) = num.parse::<i64>() {
                return Ok(v.to_string());
            }
        }
        if let Some(hex) = text.strip_prefix("0x") {
            if let Ok(v) = i64::from_str_radix(hex, 16) {
                return Ok(v.to_string());
            }
        }
        Ok(text)
    }

    fn emit_unary(&mut self, node: &Node) -> Result<String, String> {
        let op = node.text.clone().unwrap_or_default();
        let inner = node
            .children
            .first()
            .ok_or_else(|| "一元运算缺少操作数".to_string())?;
        let value = self.emit_expr(inner)?;
        match op.as_str() {
            "-" => Ok(format!("(-{value})")),
            "not" | "!" => Ok(format!("(!({value}))")),
            // 表达式位置的 return 在解释器里就是恒等（只有语句位置才返回，见 eval_unary）
            "return" => Ok(value),
            other => Err(format!("C 后端不支持一元运算符 {other}")),
        }
    }

    fn emit_binary(&mut self, node: &Node) -> Result<String, String> {
        let op = node.text.clone().unwrap_or_default();
        if matches!(op.as_str(), "=" | "+=" | "-=" | "*=" | "/=" | "%=") {
            return self.emit_assign(node, &op);
        }
        if node.children.len() < 2 {
            return Err(format!("二元运算符 {op} 缺少操作数"));
        }
        let left_node = &node.children[0];
        let right_node = &node.children[1];

        if op == "??" {
            // Map.get(k) ?? d：用 try_get 区分「缺失」与「值为 0」
            if let NodeKind::Call = left_node.kind {
                if let Some(callee) = left_node.children.first() {
                    if callee.kind == NodeKind::Member {
                        let method = callee
                            .text
                            .clone()
                            .unwrap_or_default()
                            .trim_start_matches("?.")
                            .trim_start_matches('.')
                            .to_string();
                        if method == "get" {
                            if let Some(receiver) = callee.children.first() {
                                if self.expr_ctype(receiver) == "hi_map" {
                                    let receiver_code = self.emit_expr(receiver)?;
                                    let value_ty = self.require_map_value(
                                        self.map_value_ctype(receiver).as_deref(),
                                        "get",
                                    )?;
                                    let key = left_node
                                        .children
                                        .iter()
                                        .skip(1)
                                        .filter(|c| c.kind == NodeKind::Param)
                                        .filter_map(|p| p.children.first())
                                        .next();
                                    let key_code = match key {
                                        Some(expr) => self.emit_expr(expr)?,
                                        None => "\"\"".to_string(),
                                    };
                                    let fallback = self.emit_expr(right_node)?;
                                    let map_holder = self.fresh();
                                    let slot = self.fresh();
                                    let found = self.fresh();
                                    let unboxed = self.unbox_value(&value_ty, &slot)?;
                                    return Ok(format!(
                                        "({{ hi_map {map_holder} = {receiver_code}; hi_val {slot} = {{ 0, 0, 0.0, 0 }}; hi_int {found} = hi_map_try_get_ptr({map_holder}.len, {map_holder}.keys, {map_holder}.values, {key_code}, &{slot}); {found} ? ({unboxed}) : ({fallback}); }})"
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            // Process.get(...) ?? d：变量不存在（null）时取右值
            if self.expr_ctype(left_node) == "hi_opt_str" {
                let option = self.emit_expr(left_node)?;
                let fallback = self.emit_expr(right_node)?;
                let holder = self.fresh();
                return Ok(format!(
                    "({{ hi_opt_str {holder} = {option}; {holder}.has ? {holder}.value : (const char*)({fallback}); }})"
                ));
            }
            // Integer.tryParse(...) ?? d：失败（null）时取右值
            if self.expr_ctype(left_node) == "hi_opt_int" {
                let option = self.emit_expr(left_node)?;
                let fallback = self.emit_expr(right_node)?;
                let holder = self.fresh();
                if self.expr_ctype(right_node) == "hi_float" {
                    return Ok(format!(
                        "({{ hi_opt_int {holder} = {option}; {holder}.has ? (hi_float){holder}.value : (hi_float)({fallback}); }})"
                    ));
                }
                return Ok(format!(
                    "({{ hi_opt_int {holder} = {option}; {holder}.has ? {holder}.value : (hi_int)({fallback}); }})"
                ));
            }
            // Json.at(path) ?? 默认值：缺失在 C 侧是空指针
            if self.expr_ctype(left_node) == "hi_json*" {
                let option = self.emit_expr(left_node)?;
                let fallback = self.emit_expr(right_node)?;
                let holder = self.fresh();
                return Ok(format!(
                    "({{ hi_json *{holder} = {option}; {holder} ? {holder} : (hi_json*)({fallback}); }})"
                ));
            }
            // 其余情况：非空值直接取左
            return self.emit_expr(left_node);
        }
        let left = self.emit_expr(left_node)?;
        let right = self.emit_expr(right_node)?;

        let left_ty = self.expr_ctype(left_node);
        let right_ty = self.expr_ctype(right_node);
        if matches!(op.as_str(), "==" | "!=")
            && (left_ty == "const char*" || right_ty == "const char*")
        {
            let call = format!("strcmp({left}, {right}) == 0");
            return Ok(if op == "==" {
                format!("({call})")
            } else {
                format!("(!{call})")
            });
        }
        if op == "+" && (left_ty == "const char*" || right_ty == "const char*") {
            return Err("C 后端暂不支持字符串拼接".into());
        }
        if matches!(op.as_str(), "/" | "%") {
            return Ok(format!("(hi_check_div({right}), {left} {op} {right})"));
        }
        let code = match op.as_str() {
            "and" => format!("({left} && {right})"),
            "xor" => format!("({left} != {right})"),
            "|" | "bitor" => format!("({left} | {right})"),
            "^" | "bitxor" => format!("({left} ^ {right})"),
            "&" | "bitand" => format!("({left} & {right})"),
            "<<" | "bitshl" => format!("({left} << {right})"),
            ">>" | "bitshr" => format!("({left} >> {right})"),
            "mod" => format!("(hi_check_div({right}), {left} % {right})"),
            "or" => format!("({left} || {right})"),
            "is" => format!("({left} == {right})"),
            "is not" => format!("({left} != {right})"),
            // 后置 when：stmt when cond —— 条件成立才求值 stmt
            "**" => format!("((hi_int)pow((double){left}, (double){right}))"),
            _ => format!("({left} {op} {right})"),
        };
        Ok(code)
    }

    fn emit_assign(&mut self, node: &Node, op: &str) -> Result<String, String> {
        let target = &node.children[0];
        // 索引赋值：xs[i] = v
        if target.kind == NodeKind::Index {
            let base = target
                .children
                .first()
                .filter(|c| c.kind == NodeKind::Name)
                .map(|c| self.emit_expr(c))
                .transpose()?
                .ok_or_else(|| "C 后端的下标赋值只支持「变量[下标]」".to_string())?;
            // 顺序铁律（0028「二·补·二」）：接收者、下标先于右值。C 的
            // `a[i] = v` 对这一对没有顺序保证（实测 clang 先求 v），
            // 所以把下标先落进临时变量，再用语句表达式固定顺序。
            let start = self.lines.len();
            let index = match target.children.get(1) {
                Some(node) => self.emit_expr(node)?,
                None => return Err("下标赋值缺少下标".to_string()),
            };
            let value = self.emit_expr(&node.children[1])?;
            let leading: Vec<String> = self.lines.drain(start..).collect();
            let hole = self.fresh();
            let current = format!("{base}.items[{hole}]");
            let bin = op.trim_end_matches('=');
            let assign = if op == "=" {
                format!("{current} = {value};")
            } else {
                format!("{current} {bin}= {value};")
            };
            let mut body = leading.join("\n");
            if !body.is_empty() {
                body.push('\n');
            }
            return Ok(format!(
                "({{ {body}hi_int {hole} = {index}; {assign} }})"
            ));
        }
        if target.kind != NodeKind::Name {
            return Err("C 后端只支持给变量或列表元素赋值".into());
        }
        let name = target.text.clone().unwrap_or_default();
        let right = &node.children[1];
        let value = self.emit_expr(right)?;
        // 变量类型是按名字全局记账的，赋值换了「整数族」里的另一侧（Boolean int ↔
        // Integer hi_int）时必须同步改登记，否则会拿赋值前的类型去打印：
        //   var c = false        → 登记 bool
        //   c = 5                → 之后 print(c) 仍旧走 hi_print_bool，印出 true
        //   var n = 0            → 登记 hi_int
        //   n = 1 < 2            → 之后 print(n) 仍旧走 hi_print_int，印出 1
        // 两种都是真实的语义漂移。只在 hi_int / int 之间重登记：这两者在 C 侧都是
        // 整数表示，互换不会产生类型不匹配的 C；其它跨大类赋值本来就不安全，不在这里猜。
        if op == "=" {
            let right_ty = self.expr_ctype(right);
            if right_ty == "int" && self.ints.contains(&name) {
                self.ints.remove(&name);
                self.bools.insert(name.clone());
            } else if right_ty == "hi_int" && self.bools.contains(&name) {
                self.bools.remove(&name);
                self.ints.insert(name.clone());
            }
        }
        Ok(format!("({name} {op} {value})"))
    }

    /// 方法调用的接收者若带副作用（调用表达式），返回它以便先落到临时变量。
    fn receiver_to_hoist(node: &Node) -> Option<Node> {
        let callee = node.children.first()?;
        if callee.kind != NodeKind::Member {
            return None;
        }
        let receiver = callee.children.first()?;
        // Iter.repeat(v) 不是真正的值表达式（无限源），只能由 take 的特例直接消费，
        // 落地成临时变量反而会丢掉这个形状。
        if receiver_as_iter_repeat(receiver).is_some() {
            return None;
        }
        match receiver.kind {
            // 纯读取的接收者（Name / Member / Index / Literal）重复求值没有代价
            NodeKind::Name | NodeKind::Member | NodeKind::Literal => None,
            _ => Some(receiver.clone()),
        }
    }

    /// 把调用点的接收者换成一个已经落地到临时变量的名字节点。
    fn replace_receiver(node: &Node, temp: &str) -> Node {
        let mut cloned = node.clone();
        let Some(callee) = cloned.children.first_mut() else {
            return cloned;
        };
        let Some(receiver) = callee.children.first_mut() else {
            return cloned;
        };
        let start = receiver.start;
        receiver.kind = NodeKind::Name;
        receiver.text = Some(temp.to_string());
        receiver.children.clear();
        receiver.start = start;
        cloned
    }

    fn emit_call(&mut self, node: &Node) -> Result<String, String> {
        // 方法调用的接收者若是调用表达式，先求值到临时变量再分派：
        // 内建方法会**多次**展开接收者（take 要 .len 与 .items），
        // 直接重复求值等于把接收者的副作用执行两遍（见 02-primes 的 get-primes(...).take）。
        let rewritten;
        let node = match Self::receiver_to_hoist(node) {
            Some(receiver) => {
                let ty = self.expr_ctype(&receiver);
                let value = self.emit_expr(&receiver)?;
                let temp = self.fresh();
                self.line(format!("{ty} {temp} = {value};"));
                self.declare_typed(&temp, &ty);
                if ty == "hi_rlist" {
                    if let Some(record) = self.record_element_of_expr(&receiver) {
                        self.record_lists.insert(temp.clone(), record);
                    }
                } else if ty == "hi_entries" {
                    if let Some(value_ty) = self.entry_value_ctype(&receiver) {
                        self.entry_lists.insert(temp.clone());
                        self.entry_values.insert(temp.clone(), value_ty);
                    }
                }
                rewritten = Self::replace_receiver(node, &temp);
                &rewritten
            }
            None => node,
        };
        let callee = node
            .children
            .first()
            .ok_or_else(|| "调用缺少被调者".to_string())?;
        // net 的 API 只在解释器实现（0030 D8 的 C 级）：在实参求值**之前**给出边界说明，
        // 否则 fetch(Request(...)) 会先撞上实参里的别的缺口，看起来像另一回事。
        let net_api = match callee.kind {
            NodeKind::Member => {
                let method = crate::overload::canonical_fn_name(
                    callee
                        .text
                        .clone()
                        .unwrap_or_default()
                        .trim_start_matches("?.")
                        .trim_start_matches('.'),
                );
                callee
                    .children
                    .first()
                    .filter(|receiver| receiver.kind == NodeKind::Name)
                    .map(|receiver| receiver.text.clone().unwrap_or_default())
                    .map(|base| (base.clone(), format!("{base}.{method}")))
                    .filter(|(base, qualified)| {
                        crate::net::is_native_unsupported_api(qualified)
                            && !self.class_vars.contains_key(base)
                    })
                    .map(|(_, qualified)| qualified)
            }
            NodeKind::Name => {
                let name = callee.text.clone().unwrap_or_default();
                if name == "fetch" && !self.has_fn("fetch") {
                    Some(name)
                } else if crate::net::constructor_fields(&name).is_some()
                    && !self.records.contains_key(&name)
                    && !self.has_fn(&name)
                {
                    Some(format!("{name}(...)"))
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(api) = net_api {
            return Err(crate::net::native_unsupported("C 后端", &api));
        }
        // 方法调用：c.area() —— 静态分派到 hi_cls_Circle_area(c, ...)
        if callee.kind == NodeKind::Member {
            let label = callee.text.clone().unwrap_or_default();
            // 调用点的成员名参与首字母折叠；生成符号时再翻回声明名。
            let folded_method = crate::overload::canonical_fn_name(
                label.trim_start_matches("?.").trim_start_matches('.'),
            );
            let method = folded_method.as_str();
            let Some(receiver) = callee.children.first() else {
                return Err("成员调用缺少接收者".into());
            };
            let base = if receiver.kind == NodeKind::Name {
                receiver.text.clone().unwrap_or_default()
            } else {
                String::new()
            };
            // record 上的 extend 方法
            if let Some(record) = self.record_vars.get(&base).cloned() {
                if let Some(methods) = self.extend_methods.get(&record) {
                    if methods.iter().any(|(m, _)| {
                        crate::overload::same_fn_name(m, method)
                    }) {
                        let declared = self.declared_extend_name(&record, method);
                        let mut args = vec![base];
                        for param in node
                            .children
                            .iter()
                            .skip(1)
                            .filter(|c| c.kind == NodeKind::Param)
                        {
                            match param.children.first() {
                                Some(expr) => args.push(self.emit_expr(expr)?),
                                None => args.push("0".to_string()),
                            }
                        }
                        return Ok(format!(
                            "hi_ext_{record}_{declared}({})",
                            args.join(", ")
                        ));
                    }
                }
            }
            // 按接收者类型分派内建方法
            // 字符串的 to(.upper / .lower)：参数是枚举文字，不能当表达式求值。
            // Duration 的 d.to(.milliseconds) 也叫 to，但选项是单位名——
            // 只有字符串 / 迭代链的接收者才走这里。
            if method == "to"
                && matches!(
                    self.expr_ctype(receiver).as_str(),
                    "const char*" | "hi_ilist"
                )
            {
                let value = self.emit_expr(receiver)?;
                let label = node
                    .children
                    .iter()
                    .skip(1)
                    .filter(|c| c.kind == NodeKind::Param)
                    .filter_map(|p| p.children.first())
                    .filter_map(|e| e.text.clone())
                    .next()
                    .unwrap_or_default();
                let label = label.trim_start_matches('.').trim_start_matches('?').to_string();
                return match label.as_str() {
                    "upper" => Ok(format!("hi_str_upper({value})")),
                    "lower" => Ok(format!("hi_str_lower({value})")),
                    // .to(.list)：迭代管道的结果本来就是列表，恒等
                    "list" => Ok(value),
                    other => Err(format!("C 后端不支持的 to(.{other})")),
                };
            }
            let receiver_ty = self.expr_ctype(receiver);
            // 共享单元（Cell）：advance(.after/.before[, step]) / jump(v)。
            // 在通用实参求值之前分派：.after 是 DotName，不能当普通表达式生成。
            if receiver_ty == "hi_cell*" {
                let value = self.emit_expr(receiver)?;
                let params: Vec<&Node> = node
                    .children
                    .iter()
                    .skip(1)
                    .filter(|c| c.kind == NodeKind::Param)
                    .collect();
                return match method {
                    "advance" => {
                        let mode = params
                            .first()
                            .and_then(|p| p.children.first())
                            .and_then(|e| e.text.clone())
                            .unwrap_or_default();
                        let mode = mode
                            .trim_start_matches('.')
                            .trim_start_matches('?')
                            .to_string();
                        let runtime = match mode.as_str() {
                            "after" => "hi_cell_after",
                            "before" => "hi_cell_before",
                            other => {
                                return Err(format!("C 后端 advance 不认识 .{other}"))
                            }
                        };
                        let step = match params.get(1).and_then(|p| p.children.first()) {
                            Some(expr) => self.emit_expr(expr)?,
                            None => "1".to_string(),
                        };
                        Ok(format!("{runtime}({value}, {step})"))
                    }
                    "jump" => {
                        let target = match params.first().and_then(|p| p.children.first()) {
                            Some(expr) => self.emit_expr(expr)?,
                            None => "0".to_string(),
                        };
                        Ok(format!("hi_cell_jump({value}, {target})"))
                    }
                    other => Err(format!("C 后端不支持的 Cell 方法 {other}")),
                };
            }
            // Logger / LogSink 只在解释器实现：在实参求值之前给出边界说明，
            // 否则 Log.bind({"a": Text, "b": Json}) 会先撞上映射值类型的编译错误，
            // 看起来像「Map 不支持」而不是「这个 API 没有原生实现」。
            if base == "Log" && matches!(method, "bind" | "attach") {
                return Err(unsupported_log_api("C 后端", method));
            }
            let mut args: Vec<String> = Vec::new();
            let mut arg_texts: Vec<String> = Vec::new();
            for param in node.children.iter().skip(1).filter(|c| c.kind == NodeKind::Param) {
                match param.children.first() {
                    // lambda 实参必须由用到它的方法按自己的形参类型编译
                    // （mapValues 的 f: (V) => V2）；这里提前编译会得到默认的整数签名。
                    Some(expr) if expr.kind == NodeKind::Lambda => {
                        args.push(String::new());
                        arg_texts.push(String::new());
                    }
                    Some(expr) => {
                        let label = expr.text.clone().unwrap_or_default();
                        arg_texts.push(
                            label.trim_start_matches('.').trim_start_matches('?').to_string(),
                        );
                        args.push(self.emit_expr(expr)?);
                    }
                    None => {
                        args.push("0".to_string());
                        arg_texts.push(String::new());
                    }
                }
            }
            // 标量实例方法：与 Math.* 静态形式共用同一批运行时函数，语义不分叉。
            // 门面类型名（Math / Integer / Number ...）上的调用是静态形式，交给 emit_static_method。
            let receiver_base = receiver.text.clone().unwrap_or_default();
            let is_static_facade = receiver.kind == NodeKind::Name
                && crate::stdlib_members::members_of(&receiver_base).is_some();
            let scalar_method = (receiver_ty == "hi_int"
                && matches!(
                    method,
                    "abs" | "sign" | "gcd" | "lcm" | "pow" | "clamp" | "isEven" | "isOdd"
                ))
                || (receiver_ty == "hi_float"
                    && matches!(method, "abs" | "floor" | "ceil" | "round" | "trunc" | "sqrt"));
            if !is_static_facade && scalar_method {
                let value = self.emit_expr(receiver)?;
                let line = self.token_line(node.start);
                let arg = |index: usize| -> String {
                    args.get(index).cloned().unwrap_or_else(|| "0".to_string())
                };
                if receiver_ty == "hi_int" {
                    let rendered = match method {
                        "abs" => Some(format!("hi_math_abs_int({value})")),
                        "sign" => Some(format!("hi_math_sign_int({value})")),
                        "gcd" => Some(format!("hi_math_gcd({value}, {})", arg(0))),
                        "lcm" => Some(format!("hi_math_lcm({value}, {}, {line})", arg(0))),
                        "pow" => Some(format!("hi_math_pow_int({value}, {}, {line})", arg(0))),
                        "clamp" => Some(format!(
                            "hi_math_clamp_int({value}, {}, {}, {line})",
                            arg(0),
                            arg(1)
                        )),
                        "isEven" => Some(format!("((({value}) % 2) == 0)")),
                        "isOdd" => Some(format!("((({value}) % 2) != 0)")),
                        _ => None,
                    };
                    if let Some(rendered) = rendered {
                        return Ok(rendered);
                    }
                } else {
                    let rendered = match method {
                        "abs" => Some(format!("hi_math_abs_float({value})")),
                        "floor" => Some(format!("hi_math_floor_float({value})")),
                        "ceil" => Some(format!("hi_math_ceil_float({value})")),
                        "round" => Some(format!("hi_math_round_float({value})")),
                        "trunc" => Some(format!("hi_math_trunc_float({value})")),
                        "sqrt" => Some(format!("hi_math_sqrt({value})")),
                        _ => None,
                    };
                    if let Some(rendered) = rendered {
                        return Ok(rendered);
                    }
                }
            }
            if receiver_ty == "hi_regex*" {
                let value = self.emit_expr(receiver)?;
                let text = args
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "\"\"".to_string());
                self.used_native = true;
                let rendered = match method {
                    "isMatch" => format!("hi_regex_is_match_text({value}, {text})"),
                    "findAll" => format!("hi_regex_find_all_text({value}, {text})"),
                    "replace" => format!(
                        "hi_regex_replace_text({value}, {text}, {})",
                        args.get(1).cloned().unwrap_or_else(|| "\"\"".to_string())
                    ),
                    other => {
                        return Err(format!("C 后端暂不支持正则方法 {other}"))
                    }
                };
                return Ok(rendered);
            }
            if receiver_ty == "hi_datetime" {
                return self.emit_datetime_method(&base, method, node);
            }
            if receiver_ty == "hi_duration" {
                return self.emit_duration_method(&base, method, node);
            }
            if receiver_ty == "hi_ilist" {
                // Iter.repeat(v).take(n)：无限源唯一的用法，直接生成定长列表
                if method == "take" {
                    if let Some(inner) = receiver_as_iter_repeat(receiver) {
                        let value_code = self.emit_expr(&inner)?;
                        let count = match node
                            .children
                            .iter()
                            .skip(1)
                            .filter(|c| c.kind == NodeKind::Param)
                            .filter_map(|p| p.children.first())
                            .next()
                        {
                            Some(expr) => self.emit_expr(expr)?,
                            None => "0".to_string(),
                        };
                        return Ok(format!("hi_list_repeat({value_code}, {count})"));
                    }
                }
                let value = self.emit_expr(receiver)?;
                let rendered = match method {
                    "iter" => value.clone(),
                    "take" | "drop" => {
                        let count = match node
                            .children
                            .iter()
                            .skip(1)
                            .filter(|c| c.kind == NodeKind::Param)
                            .filter_map(|p| p.children.first())
                            .next()
                        {
                            Some(expr) => self.emit_expr(expr)?,
                            None => "0".to_string(),
                        };
                        let runtime = if method == "take" {
                            "hi_list_take_fields"
                        } else {
                            "hi_list_drop_fields"
                        };
                        format!("{runtime}({value}.len, {value}.items, {count})")
                    }
                    "map" | "filter" => {
                        let Some(param) = node
                            .children
                            .iter()
                            .skip(1)
                            .find(|c| c.kind == NodeKind::Param)
                        else {
                            return Err(format!("{method} 需要一个 lambda"));
                        };
                        let Some(lambda) = param.children.first() else {
                            return Err(format!("{method} 需要一个 lambda"));
                        };
                        if lambda.kind != NodeKind::Lambda {
                            return Err(format!(
                                "C 后端的 {method} 只支持 lambda 实参（见 0023）"
                            ));
                        }
                        let fn_name = self.emit_lambda(lambda)?;
                        let runtime = if method == "map" {
                            "hi_list_map_fields"
                        } else {
                            "hi_list_filter_fields"
                        };
                        format!("{runtime}({value}.len, {value}.items, {fn_name})")
                    }
                    "fold" => {
                        let mut it = node
                            .children
                            .iter()
                            .skip(1)
                            .filter(|c| c.kind == NodeKind::Param);
                        let init_param = it.next().ok_or_else(|| "fold 需要初始值".to_string())?;
                        let init = match init_param.children.first() {
                            Some(expr) => self.emit_expr(expr)?,
                            None => "0".to_string(),
                        };
                        let lambda_param = it.next().ok_or_else(|| "fold 需要 lambda".to_string())?;
                        let lambda = lambda_param
                            .children
                            .first()
                            .ok_or_else(|| "fold 需要 lambda".to_string())?;
                        if lambda.kind != NodeKind::Lambda {
                            return Err("C 后端的 fold 只支持 lambda 实参（见 0023）".into());
                        }
                        let fn_name = self.emit_lambda(lambda)?;
                        format!(
                            "hi_list_fold_fields({value}.len, {value}.items, {init}, {fn_name})"
                        )
                    }
                    "sum" => format!("hi_list_sum_fields({value}.len, {value}.items)"),
                    "sorted" => format!("hi_list_sorted_fields({value}.len, {value}.items)"),
                    "clone" => format!("hi_list_clone_fields({value}.len, {value}.items)"),
                    "join" => format!(
                        "hi_list_join_fields({value}.len, {value}.items, {})",
                        args.first().cloned().unwrap_or_else(|| "\", \"".to_string())
                    ),
                    other => return Err(format!("C 后端不支持的列表方法 {other}")),
                };
                return Ok(rendered);
            }
            if receiver_ty == "hi_map" {
                let value = self.emit_expr(receiver)?;
                let value_ty = self.map_value_ctype_typed(receiver);
                let key = args.first().cloned().unwrap_or_else(|| "\"\"".to_string());
                let holder = self.fresh();
                let body = match method {
                    "keys" => format!(
                        "hi_slist_from({holder}.len, hi_map_keys({holder}.len, {holder}.keys))"
                    ),
                    "isEmpty" => format!("({holder}.len == 0)"),
                    "values" => match self.require_map_value(value_ty.as_deref(), method)?.as_str() {
                        "hi_int" => {
                            let items = self.fresh();
                            format!("({{ hi_int *{items} = 0; hi_map_values_ints({holder}.len, {holder}.values, &{items}); (hi_ilist){{ {holder}.len, {items} }}; }})")
                        }
                        "const char*" => {
                            let items = self.fresh();
                            format!("({{ const char **{items} = 0; hi_map_values_texts({holder}.len, {holder}.values, &{items}); (hi_slist){{ {holder}.len, {items} }}; }})")
                        }
                        "hi_float" => {
                            let items = self.fresh();
                            format!("({{ hi_val *{items} = 0; hi_map_values_slots({holder}.len, {holder}.values, &{items}); (hi_vlist){{ {holder}.len, {items} }}; }})")
                        }
                        "int" => {
                            let items = self.fresh();
                            format!("({{ hi_val *{items} = 0; hi_map_values_slots({holder}.len, {holder}.values, &{items}); (hi_vlist){{ {holder}.len, {items} }}; }})")
                        }
                        other if self.records.contains_key(other) => {
                            let items = self.fresh();
                            format!("({{ void **{items} = 0; hi_map_values_objs({holder}.len, {holder}.values, &{items}); (hi_rlist){{ {holder}.len, {items} }}; }})")
                        }
                        other => {
                            return Err(format!(
                                "C 后端暂不支持 Map<Text, {other}>.values()：\
                                 Json 没有对应的列表类型（见 map.md「原生后端边界」）"
                            ))
                        }
                    },
                    "has" | "contains" => format!(
                        "(hi_map_has({holder}.len, {holder}.keys, {key}) != 0)"
                    ),
                    "get" => {
                        let value_ty = self.require_map_value(value_ty.as_deref(), method)?;
                        let slot = self.fresh();
                        let unboxed = self.unbox_value(&value_ty, &slot)?;
                        format!(
                            "({{ hi_val {slot} = {{ 0, 0, 0.0, 0 }}; hi_map_try_get_ptr({holder}.len, {holder}.keys, {holder}.values, {key}, &{slot}); {unboxed}; }})"
                        )
                    }
                    // 唯一出口：Map → List<MapEntry>（见 map.md）
                    "entries" => format!(
                        "(hi_entries){{ {holder}.len, {holder}.keys, {holder}.values }}"
                    ),
                    "set" => {
                        let new_value = args.get(1).cloned().ok_or_else(|| {
                            "set 需要键与值（m.set(key:, value:)）".to_string()
                        })?;
                        let value_ty = self.require_map_value(value_ty.as_deref(), method)?;
                        let boxed = self.box_value(&value_ty, &new_value)?;
                        let out_len = self.fresh();
                        let out_keys = self.fresh();
                        let out_values = self.fresh();
                        format!(
                            "({{ hi_int {out_len} = 0; const char **{out_keys} = 0; hi_val *{out_values} = 0; \
                             hi_val {boxed_holder} = {boxed}; \
                             hi_map_set_ptr({holder}.len, {holder}.keys, {holder}.values, {key}, &{boxed_holder}, &{out_len}, &{out_keys}, &{out_values}); \
                             (hi_map){{ {out_len}, {out_keys}, {out_values} }}; }})",
                            boxed_holder = format!("{holder}_v")
                        )
                    }
                    "remove" => {
                        let out_len = self.fresh();
                        let out_keys = self.fresh();
                        let out_values = self.fresh();
                        format!(
                            "({{ hi_int {out_len} = 0; const char **{out_keys} = 0; hi_val *{out_values} = 0; \
                             hi_map_remove_ptr({holder}.len, {holder}.keys, {holder}.values, {key}, &{out_len}, &{out_keys}, &{out_values}); \
                             (hi_map){{ {out_len}, {out_keys}, {out_values} }}; }})"
                        )
                    }
                    "mapValues" => {
                        let lambda = node
                            .children
                            .iter()
                            .skip(1)
                            .filter(|c| c.kind == NodeKind::Param)
                            .filter_map(|p| p.children.first())
                            .next()
                            .ok_or_else(|| "mapValues 需要一个函数实参".to_string())?;
                        let value_ty = self.require_map_value(value_ty.as_deref(), method)?;
                        let (fn_name, _new_ty) = self.emit_map_values_lambda(lambda, &value_ty)?;
                        let out_values = self.fresh();
                        format!(
                            "({{ hi_val *{out_values} = hi_map_map_values({holder}.len, {holder}.values, {fn_name}); \
                             (hi_map){{ {holder}.len, {holder}.keys, {out_values} }}; }})"
                        )
                    }
                    other => return Err(format!("C 后端不支持的映射方法 {other}")),
                };
                return Ok(format!("({{ hi_map {holder} = {value}; {body}; }})"));
            }
            if receiver_ty == "hi_slist" {
                let value = self.emit_expr(receiver)?;
                let rendered = match method {
                    "sorted" => format!("hi_slist_sorted_fields({value}.len, {value}.items)"),
                    "clone" => format!("hi_slist_clone_fields({value}.len, {value}.items)"),
                    "join" => format!(
                        "hi_slist_join_fields({value}.len, {value}.items, {})",
                        args.first().cloned().unwrap_or_else(|| "\", \"".to_string())
                    ),
                    other => return Err(format!("C 后端不支持的字符串列表方法 {other}")),
                };
                return Ok(rendered);
            }
            if receiver_ty == "const char*" {
                let value = self.emit_expr(receiver)?;
                let rendered = match method {
                    "split" => format!(
                        "hi_str_split_fields({value}, {})",
                        args.first().cloned().unwrap_or_else(|| "\"\"".to_string())
                    ),
                    // 错误载荷取值：Err(e) 绑定的 e 在 C 里就是 const char*，
                    // message() 是恒等取值。
                    "message" => value.clone(),
                    other => {
                        return Err(format!("C 后端暂不支持字符串方法 {other}"))
                    }
                };
                return Ok(rendered);
            }
            // Json 实例方法：at / length / isEmpty
            if receiver_ty == "hi_json*" {
                let value = self.emit_expr(receiver)?;
                self.used_native = true;
                return match method {
                    "at" => {
                        let Some(path) = args.first() else {
                            return Err("Json.at 需要字符串路径".into());
                        };
                        Ok(format!("hi_json_at_text({value}, {path})"))
                    }
                    "length" => Ok(format!("hi_json_length_value({value})")),
                    "isEmpty" => Ok(format!("(hi_json_length_value({value}) == 0)")),
                    other => Err(format!("C 后端不支持的 Json 方法 {other}")),
                };
            }
            // JsonError 的 message()：错误对象里的说明字段
            if receiver_ty == "hi_json_error" && method == "message" {
                let value = self.emit_expr(receiver)?;
                return Ok(format!("{value}.message"));
            }
            let Some(class) = self.class_vars.get(&base).cloned() else {
                // 不是类实例：按 Type.member 交给内建静态方法处理
                let qualified = format!("{base}.{method}");
                // net 的 API 只在解释器实现（0030 D8 的 C 级）：显式报错并指向 0030
                if crate::net::is_native_unsupported_api(&qualified) {
                    return Err(crate::net::native_unsupported("C 后端", &qualified));
                }
                if let Some(rendered) = self.emit_static_method(&qualified, node)? {
                    return Ok(rendered);
                }
                let mut args = Vec::new();
                for param in node.children.iter().skip(1).filter(|c| c.kind == NodeKind::Param) {
                    match param.children.first() {
                        Some(expr) => args.push(self.emit_expr(expr)?),
                        None => args.push("0".to_string()),
                    }
                }
                if self.has_fn(&qualified) {
                    return Ok(format!("{qualified}({})", args.join(", ")));
                }
                // 链式调用的内层（如 a.b().c()）走不到类型分派，给出可操作的提示
                if receiver.kind != NodeKind::Name {
                    return Err(format!(
                        "C 后端暂不支持链式调用的内层方法 .{method}（接收者是表达式而非变量）"
                    ));
                }
                return Err(format!("C 后端未知的静态方法 {qualified}"));
            };
            let ctype = format!("hi_cls_{class}");
            let mut args = vec![base];
            for param in node.children.iter().skip(1).filter(|c| c.kind == NodeKind::Param) {
                match param.children.first() {
                    Some(expr) => args.push(self.emit_expr(expr)?),
                    None => args.push("0".to_string()),
                }
            }
            let declared = self.declared_method_name(&class, method);
            return Ok(format!("{ctype}_{declared}({})", args.join(", ")));
        }
        if callee.kind != NodeKind::Name {
            return Err("C 后端只支持按名调用".into());
        }
        let name = callee.text.clone().unwrap_or_default();
        let params: Vec<&Node> = node
            .children
            .iter()
            .skip(1)
            .filter(|c| c.kind == NodeKind::Param)
            .collect();

        if name == "print" || name == "write" {
            let mut code = String::new();
            for param in &params {
                let Some(value) = param.children.first() else {
                    continue;
                };
                if self.expr_ctype(value) == "hi_rlist" {
                    return Err(
                        "C 后端暂不支持直接打印记录列表（请索引后取字段）".to_string()
                    );
                }
                if let Some(shape) = self.result_var_shape(value) {
                    if self.records.contains_key(&shape.ok) {
                        return Err(
                            "C 后端暂不支持打印 Result<记录>（请 switch 后打印载荷）".to_string()
                        );
                    }
                }
                if let Some(body) = interpolated_body(value) {
                    for segment in split_interpolation(&body) {
                        match segment {
                            Segment::Text(text) => {
                                let unescaped = unescape_interpolation(&text);
                                if !unescaped.is_empty() {
                                    code.push_str(&format!(
                                        "hi_print_str({}); ",
                                        c_string(&unescaped)
                                    ));
                                }
                            }
                            Segment::Expr(expr) => {
                                let inner = parse_expression(&expr)?;
                                if let Some(shape) = self.result_var_shape(&inner) {
                                    if self.records.contains_key(&shape.ok) {
                                        return Err(
                                            "C 后端暂不支持打印 Result<记录>（请 switch 后打印载荷）"
                                                .to_string(),
                                        );
                                    }
                                }
                                let rendered = self.emit_expr(&inner)?;
                                let call = self.print_call(&inner, &rendered);
                                code.push_str(&format!("{call}; "));
                            }
                        }
                    }
                    continue;
                }
                let rendered = self.emit_expr(value)?;
                let call = self.print_call(value, &rendered);
                code.push_str(&format!("{call}; "));
            }
            if name == "print" {
                code.push_str("hi_nl(); ");
            }
            return Ok(code.trim_end().to_string());
        }

        if let Some(fields) = self.classes.get(&name).cloned() {
            let ctype = format!("hi_cls_{name}");
            let mut inits = Vec::new();
            for param in &params {
                let field = param.text.clone().unwrap_or_default();
                let value = match param.children.first() {
                    Some(expr) => self.emit_expr(expr)?,
                    None => "0".to_string(),
                };
                if !fields.iter().any(|(f, _)| *f == field) {
                    return Err(format!("{name} 没有字段 {field}"));
                }
                inits.push(format!(".{field} = {value}"));
            }
            return Ok(format!("({ctype}){{ {} }}", inits.join(", ")));
        }
        if let Some(fields) = self.records.get(&name).cloned() {
            let mut inits = Vec::new();
            for param in &params {
                let field = param.text.clone().unwrap_or_default();
                let value = match param.children.first() {
                    Some(expr) => self.emit_expr(expr)?,
                    None => "0".to_string(),
                };
                inits.push(format!(".{field} = {value}"));
            }
            if inits.len() != fields.len() {
                return Err(format!("{name} 构造缺少字段（C 后端要求全部字段）"));
            }
            return Ok(format!("({name}){{ {} }}", inits.join(", ")));
        }

        if name == "Cell" {
            let inner = match params.first().and_then(|p| p.children.first()) {
                Some(expr) => self.emit_expr(expr)?,
                None => "0".to_string(),
            };
            return Ok(format!("hi_cell_new({inner})"));
        }

        // 自由函数 `log(message, level = .info, fields = {})`：与 Log.<level> 同一条落地，
        // 级别取自第 2 个实参（见 docs/stdlib/core/log.md）。
        // 用户自己声明了 log(...) 时让位：内建不能遮蔽同名用户函数。
        if name == "log" && !self.has_fn(&name) {
            return self.emit_log_free(node);
        }

        let mut args = Vec::new();
        for param in &params {
            if let Some(value) = param.children.first() {
                args.push(self.emit_expr(value)?);
            }
        }

        if name == "Ok" || name == "Err" {
            let Some(inner) = params.first().and_then(|p| p.children.first()) else {
                return Err(format!("{name} 需要一个实参"));
            };
            let inner_ty = self.expr_ctype(inner);
            let value = self.emit_expr(inner)?;
            // 记录载荷：拷进句柄表管理的一块存储，obj 槽指向它
            if name == "Ok" && self.records.contains_key(&inner_ty) {
                self.used_native = true;
                let holder = self.fresh();
                return Ok(format!(
                    "({{ {inner_ty} {holder} = {value}; (hi_result){{ 0, 0, 0, hi_result_record_box(&{holder}, sizeof({inner_ty})) }}; }})"
                ));
            }
            return if name == "Ok" {
                Ok(format!("(hi_result){{ 0, {value}, 0 }}"))
            } else {
                Ok(format!("(hi_result){{ 1, 0, {value} }}"))
            };
        }
        if name == "Integer.parse" || name == "Integer.tryParse" {
            let Some(text) = args.first() else {
                return Err("Integer.parse 需要实参".into());
            };
            return Ok(format!("(hi_int)atoll({text})"));
        }
        if let Some((fn_name, _)) = self.lambdas.get(&name).cloned() {
            let mut rendered = Vec::new();
            for param in node.children.iter().skip(1).filter(|c| c.kind == NodeKind::Param) {
                if let Some(expr) = param.children.first() {
                    rendered.push(self.emit_expr(expr)?);
                }
            }
            return Ok(format!("{fn_name}({})", rendered.join(", ")));
        }
        // net 的 API 只在解释器实现（0030 D8 的 C 级）：显式报错并指向 0030
        if name == "fetch" && !self.has_fn(&name) {
            return Err(crate::net::native_unsupported("C 后端", "fetch"));
        }
        if crate::net::constructor_fields(&name).is_some()
            && !self.records.contains_key(&name)
            && !self.has_fn(&name)
        {
            return Err(crate::net::native_unsupported(
                "C 后端",
                &format!("{name}(...)"),
            ));
        }
        if !self.has_fn(&name) {
            return Err(format!("C 后端未知函数 {name}"));
        }
        let target = self.call_target(&name, node)?;
        Ok(format!("{target}({})", args.join(", ")))
    }


    /// 生成"打印这个值"的完整 C 调用。
    ///
    /// DateTime / Duration / Result<DateTime> 是结构体，必须拆字段传给运行时打印函数；
    /// 其余类型沿用 `hi_print_<type>` 的单实参形式。
    fn print_call(&mut self, node: &Node, rendered: &str) -> String {
        match self.expr_ctype(node).as_str() {
            "hi_datetime" => format!(
                "hi_print_datetime_fields({rendered}.unix_millis, {rendered}.offset_minutes)"
            ),
            "hi_duration" => format!("hi_print_duration_fields({rendered})"),
            // 单次求值：rendered 可能是带分配的语句表达式，取三份字段不能重复求值
            "hi_entries" => {
                let holder = self.fresh();
                let value_ty = self
                    .entry_value_ctype(node)
                    .or_else(|| node.text.clone().and_then(|name| self.entry_values.get(&name).cloned()));
                let printer = match value_ty.as_deref().map(|ty| self.val_printer(ty)) {
                    Some(Ok(printer)) => printer,
                    Some(Err(error)) => return error,
                    None => "0".to_string(),
                };
                format!(
                    "({{ hi_entries {holder} = {rendered}; hi_print_entries_fields({holder}.len, {holder}.keys, {holder}.values, {printer}); 0; }})"
                )
            }
            "hi_map" => {
                let holder = self.fresh();
                let printer = match self
                    .map_value_ctype_typed(node)
                    .as_deref()
                    .map(|ty| self.val_printer(ty))
                {
                    Some(Ok(printer)) => printer,
                    Some(Err(error)) => return error,
                    None => "0".to_string(),
                };
                format!(
                    "({{ hi_map {holder} = {rendered}; hi_print_map_fields({holder}.len, {holder}.keys, {holder}.values, {printer}); 0; }})"
                )
            }
            // MapEntry 记录自身的打印：值是 hi_val 值槽，按 V 的打印器落地
            "MapEntry" => {
                let holder = self.fresh();
                let value_ty = node
                    .text
                    .clone()
                    .and_then(|name| self.entry_values.get(&name).cloned());
                let value_code = match value_ty.as_deref().map(|ty| self.val_printer(ty)) {
                    Some(Ok(printer)) => format!("{printer}(&{holder}.value)"),
                    Some(Err(error)) => return error,
                    None => format!("hi_print_val_any(&{holder}.value)"),
                };
                format!(
                    "({{ MapEntry {holder} = {rendered}; hi_print_str(\"MapEntry {{ key: \"); hi_print_str({holder}.key); hi_print_str(\", value: \"); {value_code}; hi_print_str(\" }}\"); 0; }})"
                )
            }
            // 值槽列表（List<Number> / List<Boolean>）：元素打印器按元素静态类型生成
            "hi_vlist" => {
                let element = node
                    .text
                    .clone()
                    .and_then(|name| self.vlists.get(&name).cloned())
                    .or_else(|| {
                        // values() 的结果：元素类型就是 Map 的 V
                        if node.kind != NodeKind::Call {
                            return None;
                        }
                        let callee = node.children.first()?;
                        if Self::member_method_name(callee) != "values" {
                            return None;
                        }
                        self.map_value_ctype(callee.children.first()?)
                    })
                    .unwrap_or_else(|| "hi_float".to_string());
                // 元素类型未知（例如 values() 的接收者没写注解）时不传打印器，
                // 运行时按值槽自己的标签打印——与 Map 的 print 回调同一套兜底。
                let printer = if element.is_empty() {
                    "0".to_string()
                } else {
                    match self.val_printer(&element) {
                        Ok(printer) => printer,
                        Err(error) => return error,
                    }
                };
                let holder = self.fresh();
                format!(
                    "({{ hi_vlist {holder} = {rendered}; hi_print_vlist_fields({holder}.len, {holder}.items, {printer}); 0; }})"
                )
            }
            "hi_dt_result" => format!(
                "hi_print_dt_result_fields({rendered}.is_err, {rendered}.value.unix_millis, {rendered}.value.offset_minutes, {rendered}.error)"
            ),
            "hi_json_result" => format!(
                "hi_print_json_result_fields({rendered}.is_err, {rendered}.value, {rendered}.error)"
            ),
            "hi_json_str_result" => format!(
                "hi_print_json_str_result_fields({rendered}.is_err, {rendered}.text, {rendered}.error)"
            ),
            // Json 值：走 rt_json_display（与解释器 Value::Display 逐字节一致）
            "hi_json*" => format!("hi_print_json_value({rendered})"),
            "hi_json_error" => format!("hi_print_str({rendered}.message)"),
            "hi_fresult" => format!(
                "hi_print_fresult_fields({rendered}.is_err, {rendered}.value, {rendered}.error)"
            ),
            _ => format!("{}({rendered})", self.printer_for(node)),
        }
    }

    /// DateTime 的实例方法：接收者必须是已绑定的变量（结果结构体不便在 C 表达式里传递）。
    fn emit_datetime_method(
        &mut self,
        base: &str,
        method: &str,
        node: &Node,
    ) -> Result<String, String> {
        if base.is_empty() {
            return Err(format!(
                "C 后端暂不支持链式调用的内层方法 .{method}（DateTime 需要先绑定到变量）"
            ));
        }
        self.used_time = true;
        let args = self.method_args(node)?;
        let first = || {
            args.first().cloned().ok_or_else(|| {
                format!("DateTime.{method} 需要实参")
            })
        };
        match method {
            // toIso(zulu: Boolean = false)：缺省不接受第二个实参，保持既有形状
            "toIso" => match args.first() {
                None => Ok(format!("hi_time_iso({base})")),
                Some(zulu) => Ok(format!("hi_time_iso_mode({base}, {zulu})")),
            },
            "toDate" => Ok(format!("hi_time_date({base})")),
            "toTime" => Ok(format!("hi_time_time({base})")),
            "year" => Ok(format!("hi_time_part({base}, {})", crate::time::PART_YEAR)),
            "month" => Ok(format!("hi_time_part({base}, {})", crate::time::PART_MONTH)),
            "day" => Ok(format!("hi_time_part({base}, {})", crate::time::PART_DAY)),
            "hour" => Ok(format!("hi_time_part({base}, {})", crate::time::PART_HOUR)),
            "minute" => Ok(format!("hi_time_part({base}, {})", crate::time::PART_MINUTE)),
            "second" => Ok(format!("hi_time_part({base}, {})", crate::time::PART_SECOND)),
            "weekday" => Ok(format!(
                "hi_time_part({base}, {})",
                crate::time::PART_WEEKDAY
            )),
            "unixMillis" => Ok(format!("{base}.unix_millis")),
            // t.unix：整秒属性（不带括号）
            "unix" => Ok(format!("hi_time_unix_seconds({base})")),
            // t.part(.year)：选项名 → ABI 编号（Part 的闭合选项集与 time.md 一致）
            "part" => {
                let option = self.option_name(node, method)?;
                let code = match option.as_str() {
                    "year" => crate::time::PART_YEAR,
                    "month" => crate::time::PART_MONTH,
                    "day" => crate::time::PART_DAY,
                    "hour" => crate::time::PART_HOUR,
                    "minute" => crate::time::PART_MINUTE,
                    "second" => crate::time::PART_SECOND,
                    "weekday" => crate::time::PART_WEEKDAY,
                    other => {
                        return Err(format!(
                            "part 不认识 .{other}（只支持 .year / .month / .day / .hour / .minute / .second / .weekday）"
                        ))
                    }
                };
                Ok(format!("hi_time_part({base}, {code})"))
            }
            // t.truncate(.day)：截断到单位边界，偏移不变
            "truncate" => {
                let option = self.option_name(node, method)?;
                let Some(code) = crate::time::truncate_unit_code(&option) else {
                    return Err(format!(
                        "truncate 不认识 .{option}（只支持 .day / .hour / .minute / .second）"
                    ));
                };
                Ok(format!("hi_time_truncate({base}, {code})"))
            }
            // value.format(pattern)：pattern 是运行时字符串，交给同一份记号实现
            "format" => {
                let pattern = first()?;
                Ok(format!("hi_time_format_pattern({base}, {pattern})"))
            }
            "add" => Ok(format!("hi_time_add({base}, {})", first()?)),
            "until" => Ok(format!("hi_time_until({base}, {})", first()?)),
            "inZone" => Ok(format!("hi_time_in_zone({base}, {})", first()?)),
            // t.at(zone)：固定偏移字符串（"+08:00" / "UTC"），瞬时不变
            "at" => Ok(format!("hi_time_at({base}, {})", first()?)),
            other => Err(format!("C 后端不支持的 DateTime 方法 {other}")),
        }
    }

    /// Duration 的实例方法：Duration 在 C 侧就是毫秒整数。
    fn emit_duration_method(
        &mut self,
        base: &str,
        method: &str,
        node: &Node,
    ) -> Result<String, String> {
        if base.is_empty() {
            return Err(format!(
                "C 后端暂不支持链式调用的内层方法 .{method}（Duration 需要先绑定到变量）"
            ));
        }
        match method {
            "toMillis" => Ok(base.to_string()),
            "toSeconds" => Ok(format!("((hi_float)({base}) / 1000.0)")),
            "toMinutes" => Ok(format!("((hi_float)({base}) / 60000.0)")),
            "toHours" => Ok(format!("((hi_float)({base}) / 3600000.0)")),
            "toDays" => Ok(format!("((hi_float)({base}) / 86400000.0)")),
            // d.to(.milliseconds)：选项名 → 单位编号，向零截断
            "to" => {
                let option = self.option_name(node, method)?;
                let Some(code) = crate::time::duration_option_code(&option) else {
                    return Err(format!(
                        "to 不认识 .{option}（只支持 .milliseconds / .seconds / .minutes / .hours / .days）"
                    ));
                };
                Ok(format!("hi_duration_to({base}, {code})"))
            }
            other => Err(format!("C 后端不支持的 Duration 方法 {other}")),
        }
    }

    /// 取方法的**选项名实参**（`.year` 这类 DotName）：选项是闭合集合的名字，
    /// 不能当普通表达式求值，因此单独从节点文本里读。
    fn option_name(&self, node: &Node, method: &str) -> Result<String, String> {
        let option = node
            .children
            .iter()
            .skip(1)
            .filter(|c| c.kind == NodeKind::Param)
            .filter_map(|p| p.children.first())
            .filter_map(|expr| expr.text.clone())
            .next()
            .ok_or_else(|| format!("{method} 需要一个选项实参（如 .year）"))?;
        Ok(option
            .trim_start_matches('.')
            .trim_start_matches('?')
            .to_string())
    }

    fn method_args(&mut self, node: &Node) -> Result<Vec<String>, String> {
        let mut args = Vec::new();
        for param in node
            .children
            .iter()
            .skip(1)
            .filter(|c| c.kind == NodeKind::Param)
        {
            match param.children.first() {
                Some(expr) => args.push(self.emit_expr(expr)?),
                None => args.push("0".to_string()),
            }
        }
        Ok(args)
    }

    /// 返回打印表达式所需的 C 函数名。
    fn printer_for(&self, node: &Node) -> String {
        let ty = self.expr_ctype(node);
        if self.records.contains_key(&ty) {
            return format!("hi_print_{ty}");
        }
        if self.classes.contains_key(&ty) {
            return "hi_print_int".to_string();
        }
        match ty.as_str() {
            "hi_float" => "hi_print_float",
            "const char*" => "hi_print_str",
            "int" => "hi_print_bool",
            "hi_ilist" => "hi_print_ilist",
            "hi_slist" => "hi_print_slist",
            "hi_result" => "hi_print_result",
            "hi_opt_int" => "hi_print_opt_int",
            "hi_opt_str" => "hi_print_opt_str",
            "hi_str_result" => "hi_print_str_result",
            "hi_slist_result" => "hi_print_slist_result",
            "hi_json*" => "hi_print_json_value",
            _ => "hi_print_int",
        }
        .to_string()
    }

    /// 把一个 C 值编译成 JSON 树的构建代码（`Json.of` / `Json.serialize` 共用）。
    ///
    /// 每次 set 都由运行时深拷贝子节点，因此临时句柄互不依赖；
    /// 所有句柄都登记在原生句柄表里，作用域结束统一释放。
    fn json_build_value(&mut self, code: &str, ty: &str) -> Result<String, String> {
        self.json_build_value_of(None, code, ty)
    }

    /// 同 json_build_value，但带上表达式节点：Map 的值类型必须从节点上下文推断。
    fn json_build_value_of(
        &mut self,
        node: Option<&Node>,
        code: &str,
        ty: &str,
    ) -> Result<String, String> {
        self.used_native = true;
        match ty {
            "hi_json*" => Ok(format!("hi_json_clone_value({code})")),
            "const char*" => Ok(format!("hi_json_new_str({code})")),
            // C 侧 Boolean 用 int 表示；整数是 hi_int。二者不能混。
            "int" => Ok(format!("hi_json_new_bool({code})")),
            "hi_int" => Ok(format!("hi_json_new_int((hi_int)({code}))")),
            "hi_float" => Ok(format!("hi_json_new_float({code})")),
            "hi_ilist" => {
                let list = self.fresh();
                let index = self.fresh();
                let tree = self.fresh();
                Ok(format!(
                    "({{ hi_ilist {list} = {code}; hi_json *{tree} = hi_json_new_array({list}.len); \
                     for (hi_int {index} = 0; {index} < {list}.len; {index}++) \
                     hi_json_array_set({tree}, {index}, hi_json_new_int({list}.items[{index}])); {tree}; }})"
                ))
            }
            "hi_slist" => {
                let list = self.fresh();
                let index = self.fresh();
                let tree = self.fresh();
                Ok(format!(
                    "({{ hi_slist {list} = {code}; hi_json *{tree} = hi_json_new_array({list}.len); \
                     for (hi_int {index} = 0; {index} < {list}.len; {index}++) \
                     hi_json_array_set({tree}, {index}, hi_json_new_str({list}.items[{index}])); {tree}; }})"
                ))
            }
            "hi_map" => {
                let map = self.fresh();
                let index = self.fresh();
                let tree = self.fresh();
                // 值槽要先按 V 拆箱，再按拆出来的类型构建子节点
                let value_ty = node
                    .and_then(|node| self.map_value_ctype_typed(node))
                    .ok_or_else(|| {
                        "C 后端无法确定 Map 的值类型（Json.of / Json.serialize 需要 Map<Text, V> 的 V）"
                            .to_string()
                    })?;
                let slot_expr = format!("{map}.values[{index}]");
                let unboxed = self.unbox_value(&value_ty, &slot_expr)?;
                let child = self.json_build_value(&unboxed, &value_ty)?;
                Ok(format!(
                    "({{ hi_map {map} = {code}; hi_json *{tree} = hi_json_new_object({map}.len); \
                     for (hi_int {index} = 0; {index} < {map}.len; {index}++) \
                     hi_json_object_set({tree}, {index}, {map}.keys[{index}], {child}); {tree}; }})"
                ))
            }
            other if self.records.contains_key(other) => {
                let fields = self.records.get(other).cloned().unwrap_or_default();
                let value = self.fresh();
                let tree = self.fresh();
                let mut out = format!(
                    "({{ {other} {value} = {code}; hi_json *{tree} = hi_json_new_object({}); ",
                    fields.len()
                );
                for (index, (field, field_ty)) in fields.iter().enumerate() {
                    let child = self.json_build_value(&format!("{value}.{field}"), field_ty)?;
                    out.push_str(&format!(
                        "hi_json_object_set({tree}, {index}, {}, {child}); ",
                        c_string(field)
                    ));
                }
                out.push_str(&format!("{tree}; }})"));
                Ok(out)
            }
            other => Err(format!(
                "C 后端暂不支持把 {other} 转成 Json（见 docs/stdlib/core/json.md「边界」）"
            )),
        }
    }

    /// 内建静态方法（Integer / Math 的纯函数）。None 表示不是内建。
    fn emit_static_method(
        &mut self,
        qualified: &str,
        node: &Node,
    ) -> Result<Option<String>, String> {
        if !matches!(
            qualified,
            "Integer.parse"
                | "Integer.tryParse"
                | "Math.abs"
                | "Math.sign"
                | "Math.round"
                | "Math.floor"
                | "Math.ceil"
                | "Math.trunc"
                | "Math.max"
                | "Math.min"
                | "Math.clamp"
                | "Math.sqrt"
                | "Math.pow"
                | "Math.isqrt"
                | "Math.gcd"
                | "Math.lcm"
                | "Math.factorial"
                | "Math.binomial"
                | "Math.powMod"
                | "Math.isPrime"
                | "Math.primes"
                | "Fs.read"
                | "Fs.write"
                | "Fs.append"
                | "Fs.exists"
                | "Fs.isFile"
                | "Fs.isDirectory"
                | "Fs.remove"
                | "Fs.list"
                | "Fs.mkdir"
                | "Fs.join"
                | "Fs.basename"
                | "Fs.dirname"
                | "Fs.extension"
                | "Fs.currentDirectory"
                | "Process.get"
                | "Process.platform"
                | "Process.architecture"
                | "Log.setLevel"
                | "Log.level"
                | "Log.enabled"
                | "Log.debug"
                | "Log.info"
                | "Log.warn"
                | "Log.error"
                | "Log.bind"
                | "Log.attach"
                | "Time.parse"
                | "Time.now"
                | "Time.duration"
                | "Time.fromMillis"
                | "Time.fromUnix"
                | "DateTime.now"
                | "DateTime.parse"
                | "DateTime.fromUnix"
                | "Duration.seconds"
                | "Duration.of"
                | "Duration.parse"
                | "Map.from"
                | "Regex.compile"
                | "Json.parse"
                | "Json.of"
                | "Json.serialize"
                | "Json.equal"
                | "Json.stringify"
        ) {
            return Ok(None);
        }
        let params: Vec<&Node> = node
            .children
            .iter()
            .skip(1)
            .filter(|c| c.kind == NodeKind::Param)
            .collect();
        let first_expr = params.first().and_then(|p| p.children.first());
        match qualified {
            "Integer.parse" | "Integer.tryParse" => {
                let Some(expr) = first_expr else {
                    return Err(format!("{qualified} 需要实参"));
                };
                let arg = self.emit_expr(expr)?;
                let call = if qualified == "Integer.parse" {
                    format!("hi_parse_int_result({arg})")
                } else {
                    format!("hi_parse_int_opt({arg})")
                };
                Ok(Some(call))
            }
            "Math.abs" => {
                let Some(expr) = first_expr else {
                    return Err("Math.abs 需要数值".into());
                };
                let ty = self.expr_ctype(expr);
                let arg = self.emit_expr(expr)?;
                match ty.as_str() {
                    "hi_int" => Ok(Some(format!("hi_math_abs_int({arg})"))),
                    "hi_float" => Ok(Some(format!("hi_math_abs_float({arg})"))),
                    _ => Err("C 后端 Math.abs 需要数值".into()),
                }
            }
            "Math.round" => {
                let Some(expr) = first_expr else {
                    return Err("Math.round 需要数值".into());
                };
                let ty = self.expr_ctype(expr);
                let arg = self.emit_expr(expr)?;
                match ty.as_str() {
                    "hi_int" => Ok(Some(format!("(hi_int)({arg})"))),
                    "hi_float" => Ok(Some(format!("hi_math_round_float({arg})"))),
                    _ => Err("C 后端 Math.round 需要数值".into()),
                }
            }
            "Math.max" | "Math.min" => {
                // 两个标量；混合类型提升成 hi_float（聚合在 list / iter）
                let nodes: Vec<&Node> = params
                    .iter()
                    .filter_map(|p| p.children.first())
                    .collect();
                if nodes.len() != 2 {
                    return Err("Math.max/min 需要两个数值".into());
                }
                let mut float = false;
                for expr in &nodes {
                    match self.expr_ctype(expr).as_str() {
                        "hi_int" => {}
                        "hi_float" => float = true,
                        _ => return Err("C 后端 Math.max/min 需要数值".into()),
                    }
                }
                let mut values = Vec::new();
                for expr in &nodes {
                    values.push(self.emit_expr(expr)?);
                }
                let common = if float { "hi_float" } else { "hi_int" };
                let compare = if qualified == "Math.max" { ">=" } else { "<=" };
                Ok(Some(format!(
                    "((({common})({a}) {compare} ({common})({b})) ? ({common})({a}) : ({common})({b}))",
                    a = values[0],
                    b = values[1]
                )))
            }
            "Math.sign" => {
                let Some(expr) = first_expr else {
                    return Err("Math.sign 需要数值".into());
                };
                let ty = self.expr_ctype(expr);
                let arg = self.emit_expr(expr)?;
                match ty.as_str() {
                    "hi_int" => Ok(Some(format!("hi_math_sign_int({arg})"))),
                    "hi_float" => Ok(Some(format!("hi_math_sign_float({arg})"))),
                    _ => Err("C 后端 Math.sign 需要数值".into()),
                }
            }
            "Math.floor" | "Math.ceil" | "Math.trunc" => {
                let Some(expr) = first_expr else {
                    return Err(format!("{qualified} 需要数值"));
                };
                let ty = self.expr_ctype(expr);
                let arg = self.emit_expr(expr)?;
                match ty.as_str() {
                    "hi_int" => Ok(Some(format!("(hi_int)({arg})"))),
                    "hi_float" => {
                        let runtime = match qualified {
                            "Math.floor" => "hi_math_floor_float",
                            "Math.ceil" => "hi_math_ceil_float",
                            _ => "hi_math_trunc_float",
                        };
                        Ok(Some(format!("{runtime}({arg})")))
                    }
                    _ => Err(format!("C 后端 {qualified} 需要数值")),
                }
            }
            "Math.clamp" => {
                let (Some(x), Some(lo), Some(hi)) = (
                    first_expr,
                    params.get(1).and_then(|p| p.children.first()),
                    params.get(2).and_then(|p| p.children.first()),
                ) else {
                    return Err("Math.clamp 需要三个数值".into());
                };
                let float = [x, lo, hi]
                    .iter()
                    .any(|expr| self.expr_ctype(expr) == "hi_float");
                let x = self.emit_expr(x)?;
                let lo = self.emit_expr(lo)?;
                let hi = self.emit_expr(hi)?;
                let line = self.token_line(node.start);
                let call = if float {
                    format!(
                        "hi_math_clamp_float((double)({x}), (double)({lo}), (double)({hi}), {line})"
                    )
                } else {
                    format!("hi_math_clamp_int((hi_int)({x}), (hi_int)({lo}), (hi_int)({hi}), {line})")
                };
                Ok(Some(call))
            }
            "Math.sqrt" => {
                let Some(expr) = first_expr else {
                    return Err("Math.sqrt 需要数值".into());
                };
                let arg = self.emit_expr(expr)?;
                Ok(Some(format!("hi_math_sqrt((double)({arg}))")))
            }
            "Math.pow" => {
                let (Some(base), Some(exp)) = (
                    first_expr,
                    params.get(1).and_then(|p| p.children.first()),
                ) else {
                    return Err("Math.pow 需要两个数值".into());
                };
                let base = self.emit_expr(base)?;
                let exp = self.emit_expr(exp)?;
                Ok(Some(format!("pow((double)({base}), (double)({exp}))")))
            }
            "Math.isqrt" => {
                let Some(expr) = first_expr else {
                    return Err("Math.isqrt 需要整数".into());
                };
                let arg = self.emit_expr(expr)?;
                Ok(Some(format!("hi_math_isqrt({arg})")))
            }
            "Math.gcd" | "Math.lcm" => {
                let (Some(a), Some(b)) = (
                    first_expr,
                    params.get(1).and_then(|p| p.children.first()),
                ) else {
                    return Err("Math.gcd/lcm 需要两个整数".into());
                };
                let a = self.emit_expr(a)?;
                let b = self.emit_expr(b)?;
                if qualified == "Math.gcd" {
                    Ok(Some(format!("hi_math_gcd({a}, {b})")))
                } else {
                    let line = self.token_line(node.start);
                    Ok(Some(format!("hi_math_lcm({a}, {b}, {line})")))
                }
            }
            "Math.factorial" => {
                let Some(expr) = first_expr else {
                    return Err("Math.factorial 需要整数".into());
                };
                let arg = self.emit_expr(expr)?;
                Ok(Some(format!("hi_math_factorial({arg})")))
            }
            "Math.binomial" => {
                let (Some(n), Some(k)) = (
                    first_expr,
                    params.get(1).and_then(|p| p.children.first()),
                ) else {
                    return Err("Math.binomial 需要整数".into());
                };
                let n = self.emit_expr(n)?;
                let k = self.emit_expr(k)?;
                Ok(Some(format!("hi_math_binomial({n}, {k})")))
            }
            "Math.powMod" => {
                let (Some(base), Some(exp), Some(modulus)) = (
                    first_expr,
                    params.get(1).and_then(|p| p.children.first()),
                    params.get(2).and_then(|p| p.children.first()),
                ) else {
                    return Err("Math.powMod 需要三个整数".into());
                };
                let base = self.emit_expr(base)?;
                let exp = self.emit_expr(exp)?;
                let modulus = self.emit_expr(modulus)?;
                Ok(Some(format!("hi_math_pow_mod({base}, {exp}, {modulus})")))
            }
            "Math.isPrime" => {
                let Some(expr) = first_expr else {
                    return Err("Math.isPrime 需要整数".into());
                };
                let arg = self.emit_expr(expr)?;
                Ok(Some(format!("hi_math_is_prime({arg})")))
            }
            "Math.primes" => {
                let Some(expr) = first_expr else {
                    return Err("Math.primes 需要整数".into());
                };
                let arg = self.emit_expr(expr)?;
                Ok(Some(format!("hi_math_primes({arg})")))
            }
            "Fs.read" => {
                let Some(expr) = first_expr else {
                    return Err("Fs.read 需要路径字符串".into());
                };
                let arg = self.emit_expr(expr)?;
                Ok(Some(format!("hi_fs_read({arg})")))
            }
            "Fs.write" | "Fs.append" => {
                let (Some(path), Some(text)) = (first_expr, params.get(1).and_then(|p| p.children.first())) else {
                    return Err(format!("{qualified} 需要路径与文本"));
                };
                let path = self.emit_expr(path)?;
                let text = self.emit_expr(text)?;
                let call = if qualified == "Fs.write" {
                    "hi_fs_write"
                } else {
                    "hi_fs_append"
                };
                Ok(Some(format!("{call}({path}, {text})")))
            }
            "Fs.exists" | "Fs.isFile" | "Fs.isDirectory" | "Fs.remove" | "Fs.mkdir"
            | "Fs.basename" | "Fs.dirname" | "Fs.extension" => {
                let Some(expr) = first_expr else {
                    return Err(format!("{qualified} 需要路径"));
                };
                let arg = self.emit_expr(expr)?;
                let call = match qualified {
                    "Fs.exists" => "hi_fs_exists",
                    "Fs.isFile" => "hi_fs_is_file",
                    "Fs.isDirectory" => "hi_fs_is_directory",
                    "Fs.remove" => "hi_fs_remove",
                    "Fs.mkdir" => "hi_fs_mkdir",
                    "Fs.basename" => "hi_fs_basename",
                    "Fs.dirname" => "hi_fs_dirname",
                    _ => "hi_fs_extension",
                };
                Ok(Some(format!("{call}({arg})")))
            }
            "Fs.list" => {
                let Some(expr) = first_expr else {
                    return Err("Fs.list 需要路径".into());
                };
                let arg = self.emit_expr(expr)?;
                Ok(Some(format!("hi_fs_list({arg})")))
            }
            "Fs.join" => {
                let (Some(a), Some(b)) = (first_expr, params.get(1).and_then(|p| p.children.first())) else {
                    return Err("Fs.join 需要两个字符串".into());
                };
                let a = self.emit_expr(a)?;
                let b = self.emit_expr(b)?;
                Ok(Some(format!("hi_fs_join({a}, {b})")))
            }
            "Fs.currentDirectory" => Ok(Some("hi_fs_current_directory()".to_string())),
            "Process.get" => {
                let Some(expr) = first_expr else {
                    return Err("Process.get 需要变量名".into());
                };
                let arg = self.emit_expr(expr)?;
                Ok(Some(format!("hi_env_get({arg})")))
            }
            "Process.platform" => Ok(Some("hi_platform()".to_string())),
            "Process.architecture" => Ok(Some(format!("\"{}\"", std::env::consts::ARCH))),
            "Log.level" => Ok(Some("hi_log_level()".to_string())),
            // .debug / .info 是 DotName：直接取节点文本，不能当普通表达式生成
            "Log.enabled" => {
                let Some(expr) = first_expr else {
                    return Err("Log.enabled 需要级别名".into());
                };
                let level = match expr.kind {
                    NodeKind::DotName => expr.text.clone().unwrap_or_default(),
                    NodeKind::Literal => expr
                        .text
                        .clone()
                        .unwrap_or_default()
                        .trim_matches('"')
                        .to_string(),
                    _ => {
                        return Err(
                            "C 后端的 Log.enabled 只接受 .level 或字符串字面量".into()
                        )
                    }
                };
                Ok(Some(format!("hi_log_enabled({})", c_string(&level))))
            }
            // 签名是 -> None：未知级别只能在语句位置抛运行时错误，
            // 返回 Err 会被丢掉、让 setLevel(.nope) 悄悄无效（见 0015「未知级别」）。
            "Log.setLevel" => {
                let Some(expr) = first_expr else {
                    return Err("Log.setLevel 需要级别名".into());
                };
                let arg = self.emit_expr(expr)?;
                let line = self.token_line(node.start);
                Ok(Some(format!("hi_log_set_level_at({arg}, {line})")))
            }
            "Log.debug" | "Log.info" | "Log.warn" | "Log.error" => {
                let level = qualified.trim_start_matches("Log.");
                let rendered = self.emit_log_write(level, node)?;
                Ok(Some(rendered))
            }
            // Logger 是「固定字段 + log 方法」的派生值，LogSink 是动态派发对象：
            // 两者都依赖解释器的记录/接口表示，原生后端没有对应物。明确报错，
            // 不要落到「未知的静态方法」那种含糊文案（见 log.md「原生后端边界」）。
            "Log.bind" | "Log.attach" => {
                Err(unsupported_log_api("C 后端", qualified.trim_start_matches("Log.")))
            }
            "Time.parse" | "DateTime.parse" => {
                let Some(expr) = first_expr else {
                    return Err(format!("{qualified} 需要字符串实参"));
                };
                if self.expr_ctype(expr) != "const char*" {
                    return Err(format!("{qualified} 需要字符串实参"));
                }
                let arg = self.emit_expr(expr)?;
                self.used_time = true;
                Ok(Some(format!("hi_time_parse({arg})")))
            }
            "Time.now" | "DateTime.now" => {
                let offset = match first_expr {
                    Some(expr) => self.emit_expr(expr)?,
                    None => "0".to_string(),
                };
                self.used_time = true;
                Ok(Some(format!("hi_time_now({offset})")))
            }
            "Time.fromMillis" => {
                let millis = match first_expr {
                    Some(expr) => self.emit_expr(expr)?,
                    None => "0".to_string(),
                };
                let offset = match params.get(1).and_then(|p| p.children.first()) {
                    Some(expr) => self.emit_expr(expr)?,
                    None => "0".to_string(),
                };
                self.used_time = true;
                Ok(Some(format!(
                    "((hi_datetime){{ {millis}, {offset} }})"
                )))
            }
            "Time.fromUnix" | "DateTime.fromUnix" => {
                let Some(expr) = first_expr else {
                    return Err(format!("{qualified} 需要秒数"));
                };
                let ty = self.expr_ctype(expr);
                let value = self.emit_expr(expr)?;
                let value = if ty == "hi_float" {
                    format!("(hi_int)({value})")
                } else {
                    value
                };
                self.used_time = true;
                Ok(Some(format!("hi_time_from_unix({value})")))
            }
            // Duration 在 C 侧就是毫秒整数；seconds 走同一个「秒 → 毫秒」入口
            "Duration.seconds" => {
                let Some(expr) = first_expr else {
                    return Err("Duration.seconds 需要秒数".into());
                };
                let ty = self.expr_ctype(expr);
                let value = self.emit_expr(expr)?;
                let value = if ty == "hi_float" {
                    format!("(hi_int)({value})")
                } else {
                    value
                };
                self.used_time = true;
                Ok(Some(format!("((hi_duration)hi_time_unix_millis({value}))")))
            }
            // Duration.of(days:hours:minutes:seconds:)：命名实参，缺省为 0
            "Duration.of" => {
                let mut days = "0".to_string();
                let mut hours = "0".to_string();
                let mut minutes = "0".to_string();
                let mut seconds = "0".to_string();
                for param in node
                    .children
                    .iter()
                    .skip(1)
                    .filter(|c| c.kind == NodeKind::Param)
                {
                    let Some(expr) = param.children.first() else {
                        continue;
                    };
                    let rendered = self.emit_expr(expr)?;
                    let rendered = if self.expr_ctype(expr) == "hi_float" {
                        format!("(hi_int)({rendered})")
                    } else {
                        rendered
                    };
                    match param.text.as_deref() {
                        Some("days") => days = rendered,
                        Some("hours") => hours = rendered,
                        Some("minutes") => minutes = rendered,
                        Some("seconds") => seconds = rendered,
                        other => {
                            return Err(format!(
                                "Duration.of 没有参数 {}（只有 days / hours / minutes / seconds）",
                                other.unwrap_or("")
                            ))
                        }
                    }
                }
                self.used_time = true;
                Ok(Some(format!(
                    "hi_duration_of({days}, {hours}, {minutes}, {seconds})"
                )))
            }
            // Duration.parse：Result<Duration, TimeError> 在 C 侧复用 hi_result 形状
            "Duration.parse" => {
                let Some(expr) = first_expr else {
                    return Err("Duration.parse 需要字符串实参".into());
                };
                if self.expr_ctype(expr) != "const char*" {
                    return Err("Duration.parse 需要字符串实参".into());
                }
                let text = self.emit_expr(expr)?;
                self.used_time = true;
                Ok(Some(format!("hi_duration_parse({text})")))
            }
            // 重复键后者胜由运行时统一处理（与解释器同一策略）
            "Map.from" => {
                let Some(expr) = first_expr else {
                    return Err("Map.from 需要 MapEntry 列表".into());
                };
                if self.expr_ctype(expr) != "hi_entries" {
                    return Err(
                        "C 后端的 Map.from 只接受 m.entries() 或 [MapEntry(...)] 字面量"
                            .into(),
                    );
                }
                let value = self.emit_expr(expr)?;
                let entries = self.fresh();
                let out_len = self.fresh();
                let out_keys = self.fresh();
                let out_values = self.fresh();
                Ok(Some(format!(
                    "({{ hi_entries {entries} = {value}; hi_int {out_len} = 0; const char **{out_keys} = 0; hi_val *{out_values} = 0; hi_map_from_entries_ptr({entries}.len, {entries}.keys, {entries}.values, &{out_len}, &{out_keys}, &{out_values}); (hi_map){{ {out_len}, {out_keys}, {out_values} }}; }})"
                )))
            }
            "Regex.compile" => {
                let Some(expr) = first_expr else {
                    return Err("Regex.compile 需要字符串实参".into());
                };
                if self.expr_ctype(expr) != "const char*" {
                    return Err("Regex.compile 需要字符串实参".into());
                }
                let arg = self.emit_expr(expr)?;
                self.used_native = true;
                Ok(Some(format!("hi_regex_compile_text({arg})")))
            }
            "Json.parse" => {
                let Some(expr) = first_expr else {
                    return Err("Json.parse 需要字符串实参".into());
                };
                if self.expr_ctype(expr) != "const char*" {
                    return Err("Json.parse 需要字符串实参".into());
                }
                let arg = self.emit_expr(expr)?;
                self.used_native = true;
                Ok(Some(format!("hi_json_parse_text({arg})")))
            }
            "Json.of" => {
                let Some(expr) = first_expr else {
                    return Err("Json.of 需要一个值".into());
                };
                let ty = self.expr_ctype(expr);
                let code = self.emit_expr(expr)?;
                let holder = self.fresh();
                let tree = self.json_build_value_of(Some(expr), &holder, &ty)?;
                Ok(Some(format!("({{ {ty} {holder} = {code}; {tree}; }})")))
            }
            "Json.serialize" => {
                let Some(expr) = first_expr else {
                    return Err("Json.serialize 需要一个值".into());
                };
                let indent = match params.get(1).and_then(|p| p.children.first()) {
                    Some(expr) => {
                        let code = self.emit_expr(expr)?;
                        if self.expr_ctype(expr) == "hi_float" {
                            format!("(hi_int)({code})")
                        } else {
                            code
                        }
                    }
                    None => "0".to_string(),
                };
                let ty = self.expr_ctype(expr);
                let code = self.emit_expr(expr)?;
                self.used_native = true;
                // 不可序列化的静态类型：与解释器同文案的运行时 Err（不是编译错误）
                let message = match ty.as_str() {
                    "hi_regex*" => Some("正则对象不能序列化为 JSON"),
                    "hi_cell*" => Some("闭包不能序列化为 JSON"),
                    _ => None,
                };
                if let Some(message) = message {
                    return Ok(Some(format!(
                        "hi_json_serialize_unsupported({})",
                        c_string(message)
                    )));
                }
                if ty == "hi_json*" {
                    return Ok(Some(format!("hi_json_serialize_text({code}, {indent})")));
                }
                let holder = self.fresh();
                let tree = self.json_build_value_of(Some(expr), &holder, &ty)?;
                Ok(Some(format!(
                    "({{ {ty} {holder} = {code}; hi_json_serialize_text({tree}, {indent}); }})"
                )))
            }
            "Json.equal" => {
                let Some(left) = first_expr else {
                    return Err("Json.equal 需要两个 Json".into());
                };
                let Some(right) = params.get(1).and_then(|p| p.children.first()) else {
                    return Err("Json.equal 需要两个 Json".into());
                };
                if self.expr_ctype(left) != "hi_json*" || self.expr_ctype(right) != "hi_json*" {
                    return Err("Json.equal 的两个实参都必须是 Json".into());
                }
                let left = self.emit_expr(left)?;
                let right = self.emit_expr(right)?;
                self.used_native = true;
                Ok(Some(format!("hi_json_equal_value({left}, {right})")))
            }
            "Json.stringify" => {
                let Some(expr) = first_expr else {
                    return Err("Json.stringify 需要一个值".into());
                };
                // JSON 解析结果是动态值，C 里只有不透明句柄这一种表示
                if self.expr_ctype(expr) != "hi_json*" {
                    return Err(
                        "C 后端的 Json.stringify 只支持 Json 树（动态值没有静态类型）".into()
                    );
                }
                let arg = self.emit_expr(expr)?;
                self.used_native = true;
                Ok(Some(format!("hi_json_stringify_text({arg})")))
            }
            "Time.duration" => {
                let Some(unit_expr) = first_expr else {
                    return Err("Time.duration 需要单位".into());
                };
                if unit_expr.kind != NodeKind::Literal {
                    return Err("C 后端的 Time.duration 单位必须是字符串字面量".into());
                }
                let unit_text = unit_expr.text.clone().unwrap_or_default();
                let unit = unit_text.trim_start_matches('"').trim_end_matches('"');
                let Some(code) = crate::time::duration_unit_code(unit) else {
                    return Err("Time.duration 的单位只能是 ms/s/m/h/d".into());
                };
                let amount = match params.get(1).and_then(|p| p.children.first()) {
                    Some(expr) => {
                        let ty = self.expr_ctype(expr);
                        let value = self.emit_expr(expr)?;
                        if ty == "hi_float" {
                            format!("(hi_int)({value})")
                        } else {
                            value
                        }
                    }
                    None => "0".to_string(),
                };
                self.used_time = true;
                Ok(Some(format!("hi_time_duration({code}, {amount})")))
            }
            _ => Ok(None),
        }
    }

    /// Log.<level>(message[, fields])：字段表按 " key=value" 渲染到标准错误。
    fn emit_log_write(&mut self, level: &str, node: &Node) -> Result<String, String> {
        let params: Vec<&Node> = node
            .children
            .iter()
            .skip(1)
            .filter(|c| c.kind == NodeKind::Param)
            .collect();
        let message = params.first().and_then(|p| p.children.first());
        let fields = params.get(1).and_then(|p| p.children.first());
        self.emit_log_write_parts(level, message, fields)
    }

    /// 自由函数 `log(message, level, fields)`：级别是第 2 个实参。
    ///
    /// 级别必须是字面量（`.info` 或 `"info"`）：原生后端在生成期就把级别名写进
    /// 产物，运行期才知道的级别名做不到（解释器可以）。
    fn emit_log_free(&mut self, node: &Node) -> Result<String, String> {
        let params: Vec<&Node> = node
            .children
            .iter()
            .skip(1)
            .filter(|c| c.kind == NodeKind::Param)
            .collect();
        let level = match params.get(1).and_then(|p| p.children.first()) {
            Some(expr) => Self::log_level_literal(expr).ok_or_else(|| {
                format!("C 后端的自由函数 log 只接受字面量级别（.info 或 \"info\"）").to_string()
            })?,
            None => "info".to_string(),
        };
        let message = params.first().and_then(|p| p.children.first());
        let fields = params.get(2).and_then(|p| p.children.first());
        self.emit_log_write_parts(&level, message, fields)
    }

    /// 级别实参的字面形态：`.info`（DotName）或 `"info"`（字符串字面量）。
    fn log_level_literal(expr: &Node) -> Option<String> {
        match expr.kind {
            NodeKind::DotName => expr.text.clone(),
            NodeKind::Literal => expr
                .text
                .clone()
                .map(|text| text.trim_matches('"').to_string()),
            _ => None,
        }
    }

    fn emit_log_write_parts(
        &mut self,
        level: &str,
        message: Option<&Node>,
        fields: Option<&Node>,
    ) -> Result<String, String> {
        let message = match message {
            Some(expr) => self.emit_expr(expr)?,
            None => "\"\"".to_string(),
        };
        if let Some(fields) = fields {
            if fields.kind == NodeKind::Map {
                let mut keys = Vec::new();
                let mut values = Vec::new();
                for entry in &fields.children {
                    if entry.kind != NodeKind::Binary || entry.children.len() < 2 {
                        continue;
                    }
                    keys.push(self.emit_expr(&entry.children[0])?);
                    let value_node = &entry.children[1];
                    let ty = self.expr_ctype(value_node);
                    let value = self.emit_expr(value_node)?;
                    values.push(match ty.as_str() {
                        "const char*" => value,
                        "hi_float" => format!("hi_text_float({value})"),
                        // Json 字段值按人读文本渲染（与解释器的 Value::Json Display 一致）
                        "hi_json*" => {
                            self.used_native = true;
                            format!("hi_json_display_text({value})")
                        }
                        _ => format!("hi_text_int({value})"),
                    });
                }
                if !keys.is_empty() {
                    // 字段值是**任意表达式**（如 `Json.of(...)` 生成的是语句表达式），
                    // 不能放进文件作用域的 static 数组初始化器里。改成在调用点用
                    // 语句表达式构造局部数组：仍在函数体内，求值顺序也保持。
                    let count = keys.len();
                    let key_arr = self.fresh();
                    let val_arr = self.fresh();
                    return Ok(format!(
                        "({{ const char *{key_arr}[] = {{ {} }}; const char *{val_arr}[] = {{ {} }}; \
                         hi_log_write(\"{level}\", {message}, {count}, {key_arr}, {val_arr}); }})",
                        keys.join(", "),
                        values.join(", ")
                    ));
                }
            }
        }
        Ok(format!("hi_log_write(\"{level}\", {message}, 0, 0, 0)"))
    }
}

/// 只解释器实现的标准库 API 的**统一边界文案**。
///
/// C / LLVM 两个后端共用一份措辞，避免「解释器能跑、后端报错但没说明」的静默差
/// （见 docs/stdlib/core/log.md「原生后端边界」）。
pub(crate) fn unsupported_log_api(backend: &str, member: &str) -> String {
    let capabilities = match member {
        "bind" => "Logger 是解释器里的派生记录（固定字段 + log 方法），原生后端没有对应的记录表示",
        "attach" => "LogSink 是运行期动态派发（接口实现的回调），原生后端没有动态派发",
        _ => "该 API 只在解释器实现",
    };
    format!(
        "{backend}不支持 Log.{member}：{capabilities}。请用解释器运行，或改用 Log.debug/info/warn/error 与自由函数 log（见 docs/stdlib/core/log.md「原生后端边界」）"
    )
}

/// 若是含 { } 的普通字符串字面量，返回其内部文本。
fn interpolated_body(node: &Node) -> Option<String> {
    if node.kind != NodeKind::Literal {
        return None;
    }
    let text = node.text.clone()?;
    if text.starts_with('\u{1}') || !text.starts_with('"') || !text.contains('{') {
        return None;
    }
    Some(
        text.trim_start_matches('"')
            .trim_end_matches('"')
            .to_string(),
    )
}

/// 还原 Henosis 字符串字面量里的反斜杠转义。
///
/// 与解释器 `Interp::interpolate` **逐字符一致**：`\n` 是换行、`\t` 是制表符，
/// 其余 `\X` 一律还原成 `X`（包括插值转义 `\{` / `\}` 与 `\r`）。
/// 之前的 replace 链把 `\r` 当成回车、却没处理 `\{`，与解释器漂移，
/// 直接导致 16-regex-json 里的 JSON 文本带上了多余反斜杠。
pub(crate) fn unescape_interpolation(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '\\' && index + 1 < chars.len() {
            out.push(match chars[index + 1] {
                'n' => '\n',
                't' => '\t',
                other => other,
            });
            index += 2;
        } else {
            out.push(chars[index]);
            index += 1;
        }
    }
    out
}

/// 把一段 Henosis 表达式文本解析成节点。
fn parse_expression(text: &str) -> Result<Node, String> {
    let mut parsed = crate::parser::parse(&format!("{text}\n"));
    if let Some(diag) = parsed.diags.first() {
        return Err(format!("插值里的表达式无法解析: {}", diag.message));
    }
    // 插值片段是临时解析的：同样要过标识符编码，否则引用连字符名字会漏掉。
    crate::names::encode_tree(&mut parsed.root)?;
    parsed
        .root
        .children
        .first()
        .and_then(|stmt| stmt.children.first().cloned())
        .ok_or_else(|| format!("插值里的表达式为空: {text}"))
}

enum Segment {
    Text(String),
    Expr(String),
}

/// 把插值字符串切成字面段与表达式段。
fn split_interpolation(body: &str) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = body.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            '\\' if index + 1 < chars.len() => {
                current.push(chars[index]);
                current.push(chars[index + 1]);
                index += 2;
            }
            '{' => {
                if !current.is_empty() {
                    out.push(Segment::Text(std::mem::take(&mut current)));
                }
                let mut inner = String::new();
                index += 1;
                while index < chars.len() && chars[index] != '}' {
                    inner.push(chars[index]);
                    index += 1;
                }
                index += 1;
                out.push(Segment::Expr(inner));
            }
            c => {
                current.push(c);
                index += 1;
            }
        }
    }
    if !current.is_empty() {
        out.push(Segment::Text(current));
    }
    out
}

/// switch 的 Ok 载荷类型：Result 在 C 侧分为整数/字符串/字符串列表三种结构体。
fn result_payload_ctype(
    _fn_returns: &std::collections::HashMap<String, String>,
    subject: &Node,
) -> String {
    if let Some(qualified) = call_qualified(subject) {
        return match qualified.as_str() {
            "Fs.read" => "const char*".to_string(),
            "Fs.list" => "hi_slist".to_string(),
            // Duration 在 C 侧是毫秒整数，但绑定成 Duration 才能继续调 .to / .toMillis
            "Duration.parse" => "hi_duration".to_string(),
            _ => "hi_int".to_string(),
        };
    }
    "hi_int".to_string()
}

/// 若 node 是 `Type.member(...)` 调用，返回 "Type.member"。
fn call_qualified(node: &Node) -> Option<String> {
    let callee = node.children.first()?;
    if callee.kind != NodeKind::Member {
        return None;
    }
    let receiver = callee.children.first()?;
    if receiver.kind != NodeKind::Name {
        return None;
    }
    let base = receiver.text.clone()?;
    // 函数成员参与首字母折叠；命名空间段（base）不折叠。
    let method = crate::overload::canonical_fn_name(
        callee
            .text
            .clone()?
            .trim_start_matches("?.")
            .trim_start_matches('.'),
    );
    Some(format!("{base}.{method}"))
}

/// switch 分支模式里 Ok/Err 的绑定名（没有绑定时为 None）。
pub(crate) fn switch_binding_name(pattern: &Node) -> Option<String> {
    let inner = if pattern.kind == NodeKind::Pattern {
        pattern.children.first()?
    } else {
        pattern
    };
    if inner.kind != NodeKind::Call {
        return None;
    }
    inner
        .children
        .iter()
        .skip(1)
        .find(|c| c.kind == NodeKind::Param)
        .and_then(|param| param.children.first())
        .and_then(|binding| binding.text.clone())
}

/// 各种 Result 的 Ok 载荷在 C 里的类型（用于 switch 表达式的类型推导）。
pub(crate) fn result_payload_ctype_str(ty: &str) -> Option<&'static str> {
    match ty {
        "hi_json_result" => Some("hi_json*"),
        "hi_json_str_result" | "hi_str_result" => Some("const char*"),
        "hi_slist_result" => Some("hi_slist"),
        "hi_dt_result" => Some("hi_datetime"),
        "hi_regex_result" => Some("hi_regex*"),
        "hi_fresult" => Some("hi_float"),
        _ => None,
    }
}

/// switch 表达式的分支体 → 作为值的尾表达式（用于静态类型推导）。
pub(crate) fn switch_arm_value(arm: &Node) -> Option<&Node> {
    match arm.kind {
        NodeKind::Block => arm.children.last().and_then(|stmt| match stmt.kind {
            NodeKind::ExprStmt => stmt.children.first(),
            _ => Some(stmt),
        }),
        NodeKind::ExprStmt => arm.children.first(),
        _ => Some(arm),
    }
}

/// 语句是否是后置 `when`：`stmt when cond`。
/// 递归判断子树里是否有会产生原生句柄的调用（Regex.compile / Json.parse）。
fn contains_native_alloc(node: &Node) -> bool {
    if node.kind == NodeKind::Call {
        if let Some(qualified) = call_qualified(node) {
            if matches!(
                qualified.as_str(),
                "Regex.compile" | "Json.parse" | "Json.of" | "Json.serialize"
            ) {
                return true;
            }
        }
        // j.at(...) 每次返回一个新句柄（DateTime.at 不分配，误判只多一次空标记）
        if let Some(callee) = node.children.first() {
            if callee.kind == NodeKind::Member
                && callee
                    .text
                    .as_deref()
                    .map(|t| t.trim_start_matches("?.").trim_start_matches('.') == "at")
                    .unwrap_or(false)
            {
                return true;
            }
        }
    }
    if crate::parser::member_path(node).as_deref() == Some("Json.Constants.Null") {
        return true;
    }
    node.children.iter().any(contains_native_alloc)
}

/// 语句是不是一个 `return ...`（解析器把它落成 Unary 节点）。
fn stmt_is_return(node: &Node) -> bool {
    match node.kind {
        NodeKind::ExprStmt => node
            .children
            .first()
            .is_some_and(|inner| inner.kind == NodeKind::Unary
                && inner.text.as_deref() == Some("return")),
        NodeKind::Unary => node.text.as_deref() == Some("return"),
        _ => false,
    }
}

/// 子树里有没有 `return`（lambda / 函数声明有自己的返回目标，不算）。
///
/// 块值（comptime / 宏体）里只有**最后一条** return 能当块值；
/// 提前 return 在原生后端明确报错，而不是生成「返回整个函数」的错误语义。
fn contains_return(node: &Node) -> bool {
    if node.kind == NodeKind::Unary && node.text.as_deref() == Some("return") {
        return true;
    }
    if matches!(node.kind, NodeKind::Lambda | NodeKind::Fn) {
        return false;
    }
    node.children.iter().any(contains_return)
}

fn is_postfix_when(node: &Node) -> bool {
    let Some(inner) = node.children.first() else {
        return false;
    };
    inner.kind == NodeKind::Binary && inner.text.as_deref() == Some("when")
}

fn zero_of_ctype(ty: &str) -> &'static str {
    match ty {
        "hi_float" => "0.0",
        "const char*" => "\"\"",
        "hi_json*" => "0",
        "void" => "",
        _ => "0",
    }
}

/// 识别 `xs.iter().chunk(n)`，返回 (源表达式, 块大小表达式)。
fn iter_as_chunk(node: &Node) -> Option<(Node, Node)> {
    if node.kind != NodeKind::Call {
        return None;
    }
    let callee = node.children.first()?;
    if callee.kind != NodeKind::Member {
        return None;
    }
    let method = callee
        .text
        .clone()
        .unwrap_or_default()
        .trim_start_matches("?.")
        .trim_start_matches('.')
        .to_string();
    if method != "chunk" {
        return None;
    }
    let receiver = callee.children.first()?;
    // 接收者是 xs.iter() 时，真正的源是 xs
    let source = if receiver.kind == NodeKind::Call {
        let inner_callee = receiver.children.first()?;
        if inner_callee.kind == NodeKind::Member {
            let inner_method = inner_callee
                .text
                .clone()
                .unwrap_or_default()
                .trim_start_matches("?.")
                .trim_start_matches('.')
                .to_string();
            if inner_method == "iter" {
                inner_callee.children.first()?.clone()
            } else {
                receiver.clone()
            }
        } else {
            receiver.clone()
        }
    } else {
        receiver.clone()
    };
    let size = node
        .children
        .iter()
        .skip(1)
        .filter(|c| c.kind == NodeKind::Param)
        .filter_map(|p| p.children.first())
        .next()?
        .clone();
    Some((source, size))
}

/// 识别 `Iter.repeat(v)` 这个调用，返回它的实参。
fn receiver_as_iter_repeat(node: &Node) -> Option<Node> {
    if node.kind != NodeKind::Call {
        return None;
    }
    let callee = node.children.first()?;
    if callee.kind != NodeKind::Member {
        return None;
    }
    let method = callee
        .text
        .clone()
        .unwrap_or_default()
        .trim_start_matches("?.")
        .trim_start_matches('.')
        .to_string();
    if method != "repeat" {
        return None;
    }
    let base = callee.children.first()?;
    if base.text.as_deref() != Some("Iter") {
        return None;
    }
    node.children
        .iter()
        .skip(1)
        .filter(|c| c.kind == NodeKind::Param)
        .filter_map(|p| p.children.first())
        .next()
        .cloned()
}

fn c_type_of(ty: &str) -> &'static str {
    match ty {
        "Integer" | "int" => "hi_int",
        "Number" | "number" | "Decimal" | "decimal" => "hi_float",
        "Boolean" | "bool" => "int",
        _ => "const char*",
    }
}

fn c_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}


#[cfg(test)]
mod overload_tests {
    use super::*;

    const MISMATCH_SOURCE: &str =
        "fn f(x: Integer) -> Integer => x\nfn f(x: Text) -> Text => x\nprint(f(true))\n";

    fn check_message(src: &str, needle: &str) -> String {
        let root = crate::parser::parse(src).root;
        let table = crate::symbols::collect(&root);
        crate::check::check(&root, &table)
            .into_iter()
            .find(|error| error.message.contains(needle))
            .unwrap_or_else(|| panic!("check 没有给出包含 {needle} 的诊断"))
            .message
    }

    #[test]
    fn overload_definition_names_are_mangled() {
        let code = compile(
            "fn f(x: Integer) -> Integer => x\nfn f(x: Text) -> Text => x\nprint(f(1))\nprint(f(\"a\"))\n",
        )
        .unwrap();
        assert!(code.contains("f__1_Integer("), "{code}");
        assert!(code.contains("f__1_Text("), "{code}");
    }

    #[test]
    fn overload_resolution_error_matches_check() {
        let error = compile(MISMATCH_SOURCE).unwrap_err();
        assert_eq!(error, check_message(MISMATCH_SOURCE, "找不到匹配的重载"));
    }

    #[test]
    fn overload_unknown_argument_error_matches_check() {
        // 真正推不出来的表达式（Cell 在运行期也是 Unknown）：check / 后端 / 解释器报同一条错误
        let src = "fn f(x: Integer) -> Integer => x\nfn f(x: Text) -> Text => x\nlet v = Cell(0)\nprint(f(v))\n";
        let error = compile(src).unwrap_err();
        assert_eq!(error, check_message(src, "无法确定"));
    }

    #[test]
    fn single_declaration_keeps_its_plain_name() {
        let code = compile("fn f(x: Integer) -> Integer => x\nprint(f(1))\n").unwrap();
        assert!(code.contains("hi_int f(hi_int x)"), "{code}");
        assert!(!code.contains("f__1_Integer"), "{code}");
    }
}

#[cfg(test)]
mod record_param_tests {
    use super::*;

    /// 用户给的复现程序：record 作参数，函数体读字段。
    const RECORD_PARAM: &str = "record User {\n    name: Text\n    age: Integer\n}\nfn hi(u: User) -> Text => u.name\nlet u = User(name: \"ada\", age: 36)\nprint(hi(u))\n";

    const RECORD_RETURN: &str = "record User {\n    name: Text\n    age: Integer\n}\nfn make(n: Text) -> User => User(name: n, age: 7)\nlet u = make(\"bob\")\nprint(u.name)\nprint(u.age)\n";

    const CLASS_PARAM: &str = "class Box(let n: Integer) {\n    fn get() -> Integer => n\n}\nfn bump(b: Box) -> Integer => b.get() + 1\nlet b = Box(n: 4)\nprint(bump(b))\n";

    const LIST_USER: &str = "record User {\n    name: Text\n}\nlet users = [User(name: \"a\"), User(name: \"b\")]\nprint(users[0].name)\n";

    const FIELD_LET: &str = "record User {\n    name: Text\n    age: Integer\n}\nlet u = User(name: \"ada\", age: 36)\nlet f = u.name\nprint(f)\n";

    #[test]
    fn record_parameter_maps_to_struct_type() {
        let code = compile(RECORD_PARAM).unwrap();
        assert!(code.contains("const char* hi(User u);"), "{code}");
        assert!(code.contains("const char* hi(User u) {"), "{code}");
        assert!(code.contains("return u.name;"), "{code}");
        assert!(!code.contains("hi(const char* u)"), "{code}");
    }

    #[test]
    fn record_return_maps_to_struct_type() {
        let code = compile(RECORD_RETURN).unwrap();
        assert!(code.contains("User make(const char* n);"), "{code}");
        assert!(code.contains("User u = make(\"bob\");"), "{code}");
        assert!(code.contains("hi_print_int(u.age);"), "{code}");
    }

    #[test]
    fn class_parameter_maps_to_class_struct() {
        let code = compile(CLASS_PARAM).unwrap();
        assert!(code.contains("hi_int bump(hi_cls_Box b);"), "{code}");
        assert!(code.contains("hi_cls_Box_get(b)"), "{code}");
        assert!(!code.contains("bump(const char* b)"), "{code}");
    }

    #[test]
    fn record_list_index_reads_field() {
        let code = compile(LIST_USER).unwrap();
        assert!(code.contains("hi_rlist users = hi_rlist_from(2"), "{code}");
        assert!(code.contains("hi_rlist_get(users, 0)"), "{code}");
        assert!(code.contains(").name"), "{code}");
    }

    #[test]
    fn record_field_binding_uses_field_type() {
        let code = compile(FIELD_LET).unwrap();
        assert!(code.contains("const char* f = u.name;"), "{code}");
        assert!(!code.contains("hi_int f = u.name;"), "{code}");
    }
}


#[cfg(test)]
mod stdlib_constant_and_error_tests {
    use super::*;

    #[test]
    fn integer_constants_are_i64_literals() {
        let code = compile("print(Integer.Constants.Max)\nprint(Integer.Constants.Min)\n").unwrap();
        assert!(code.contains("9223372036854775807LL"), "{code}");
        assert!(code.contains("(-9223372036854775807LL - 1)"), "{code}");
    }

    #[test]
    fn integer_constants_namespace_cannot_be_read() {
        let error = compile("print(Integer.Constants)\n").unwrap_err();
        assert_eq!(error, "Integer.Constants 是只读命名空间，不能单独取值");
    }

    #[test]
    fn batch1_stdlib_apis_are_lowered() {
        let code = compile(
            "print(DateTime.fromUnix(0))
print(Duration.seconds(90))
Log.setLevel(.info)
print(Log.enabled(.debug))
print(Time.Constants.Iso8601)
",
        )
        .unwrap();
        assert!(code.contains("hi_time_from_unix("), "{code}");
        assert!(code.contains("hi_time_unix_millis("), "{code}");
        assert!(code.contains("hi_log_enabled("), "{code}");
        assert!(code.contains("yyyy-MM-dd"), "{code}");
    }

    #[test]
    fn log_trace_level_and_free_function_are_lowered() {
        let code = compile(
            "Log.setLevel(.trace)
print(Log.level())
log(\"hello\", .info, { \"module\": \"checkout\" })
",
        )
        .unwrap();
        // trace 是合法级别：级别名按字面量写进产物
        assert!(code.contains("\"trace\""), "{code}");
        // setLevel 未知级别要在语句位置抛运行时错误（带行号），不返回可丢弃的 Err
        assert!(code.contains("hi_log_set_level_at("), "{code}");
        // 自由函数 log 与 Log.<level> 共用 hi_log_write
        assert!(code.contains("hi_log_write(\"info\""), "{code}");
    }

    #[test]
    fn log_bind_and_attach_are_explicit_backend_errors() {
        // 解释器能做到、原生后端做不到：必须是**明确**的编译错误，
        // 不能落到「未知的静态方法」或映射值类型那种看起来像别的缺口的文案。
        let error = compile("let l = Log.bind({ \"module\": \"x\" })\n").unwrap_err();
        assert!(error.contains("不支持 Log.bind"), "{error}");
        assert!(error.contains("原生后端边界"), "{error}");
        let src = "interface S {\n    fn emit(e: LogEntry) -> None\n}\nLog.attach(1)\n";
        let error = compile(src).unwrap_err();
        assert!(error.contains("不支持 Log.attach"), "{error}");
    }

    #[test]
    fn map_entries_and_from_are_lowered() {
        let code = compile(
            "let m = { \"a\": 1 }\nlet es = m.entries()\nprint(es)\nlet back = Map.from(es)\nprint(back)\n",
        )
        .unwrap();
        assert!(code.contains("hi_entries es = "), "{code}");
        assert!(code.contains("hi_print_entries_fields("), "{code}");
        assert!(code.contains("hi_map_from_entries_ptr("), "{code}");
        assert!(code.contains("hi_print_map_fields("), "{code}");
    }

    #[test]
    fn time_constants_namespace_cannot_be_read() {
        let error = compile("print(Time.Constants)
").unwrap_err();
        assert_eq!(error, "Time.Constants 是只读命名空间，不能单独取值");
    }

    #[test]
    fn error_payload_message_is_the_string_itself() {
        let code = compile(
            "switch Math.factorial(-1) {\n    Ok(v) => print(v)\n    Err(e) => print(e.message())\n}\n",
        )
        .unwrap();
        // Err(e) 在 C 里就是 const char*，message() 不再包一层调用
        assert!(code.contains("const char* e = "), "{code}");
        assert!(code.contains("hi_print_str(e)"), "{code}");
    }
}

/// Map 的值槽：值可以是任意标量 / 记录（见 docs/stdlib/core/map.md）。
#[cfg(test)]
mod map_value_tests {
    use super::*;

    #[test]
    fn integer_values_use_the_tagged_slot() {
        let code = compile(r#"let m: Map<Text, Integer> = { "a": 1 }
print(m)
"#)
        .unwrap();
        assert!(code.contains("hi_val *"), "{code}");
        assert!(code.contains("hi_print_map_fields("), "{code}");
        // 整数装箱：kind = 1
        assert!(code.contains("(hi_val){ 1, (hi_int)("), "{code}");
    }

    #[test]
    fn text_float_and_boolean_values_are_tagged_differently() {
        let text = compile(r#"let m: Map<Text, Text> = { "a": "x" }
print(m)
"#)
        .unwrap();
        assert!(text.contains("(hi_val){ 4, 0, 0.0, (void *)("), "{text}");
        let number = compile(r#"let m: Map<Text, Number> = { "a": 1.5 }
print(m)
"#)
        .unwrap();
        assert!(number.contains("(hi_val){ 2, 0, (double)("), "{number}");
        let boolean = compile(r#"let m: Map<Text, Boolean> = { "a": true }
print(m)
"#)
        .unwrap();
        assert!(boolean.contains("(hi_val){ 3, (hi_int)("), "{boolean}");
    }

    #[test]
    fn record_values_are_boxed_and_printed_through_a_printer() {
        let code = compile(r#"record User {
  name: Text
}
let m: Map<Text, User> = { "u": User(name: "ada") }
print(m)
"#)
        .unwrap();
        assert!(code.contains("hi_record_box(sizeof(User), "), "{code}");
        assert!(code.contains("hi_print_User(*(const User *)v->p)"), "{code}");
    }

    #[test]
    fn documented_methods_are_lowered() {
        let code = compile(r#"let m: Map<Text, Integer> = { "a": 1 }
print(m.has(key: "a"))
print(m.set(key: "b", value: 2))
print(m.remove(key: "a"))
print(m.values())
print(m.mapValues(v => v + 1))
"#)
        .unwrap();
        assert!(code.contains("hi_map_has("), "{code}");
        assert!(code.contains("hi_map_set_ptr("), "{code}");
        assert!(code.contains("hi_map_remove_ptr("), "{code}");
        assert!(code.contains("hi_map_values_ints("), "{code}");
        assert!(code.contains("hi_map_map_values("), "{code}");
    }

    #[test]
    fn entries_roundtrip_keeps_the_value_slot() {
        let code = compile(r#"let m: Map<Text, Integer> = { "a": 1 }
let back = Map.from(m.entries())
print(back)
"#)
        .unwrap();
        assert!(code.contains("hi_val *hi_t"), "{code}");
        assert!(code.contains("hi_map_from_entries_ptr("), "{code}");
    }

    /// 元组只在解释器实现：两个后端都必须**明确报错并指向文档**，
    /// 不能静默降级成 List（长度语义会变），也不能报「暂不支持表达式 Tuple」了事。
    #[test]
    fn tuple_is_refused_with_a_pointer_to_the_interpreter() {
        let error = compile("let t = (1, 2)\nprint(t)\n").unwrap_err();
        assert!(
            error.contains("元组目前只在解释器实现，C 后端尚未支持"),
            "{error}"
        );
        assert!(error.contains("0004-syntax-baseline.md"), "{error}");
        // 解构声明同样明确拒绝
        let error = compile("var (a, b) = (1, 2)\nprint(a)\n").unwrap_err();
        assert!(error.contains("元组解构（var (a, b) = …）"), "{error}");
        // 个数不匹配更靠前：先报编译期错误，用户才能一次改到位
        let error = compile("var (a, b) = (1, 2, 3)\n").unwrap_err();
        assert!(error.contains("元素个数不匹配"), "{error}");
    }

    #[test]
    fn unsupported_value_types_are_refused_instead_of_guessed() {
        // 没有对应值槽的种类（Duration / DateTime …）必须明确拒绝，而不是生成错误的 C
        let error = compile(
            "let d: Duration = Duration.seconds(1)\nlet m: Map<Text, Duration> = { \"d\": d }\nprint(m)\n",
        )
        .unwrap_err();
        assert!(error.contains("暂不支持作为 Map 值的类型"), "{error}");
    }

    #[test]
    fn number_and_boolean_values_use_the_tagged_slot_list() {
        // Number / Boolean 没有强类型列表：values() 走 %hi_vlist（元素是 hi_val 值槽）
        let number = compile(r#"let m: Map<Text, Number> = { "a": 1.5 }
print(m.values())
"#)
        .unwrap();
        assert!(number.contains("hi_map_values_slots("), "{number}");
        assert!(number.contains("hi_vlist"), "{number}");
        let boolean = compile(r#"let m: Map<Text, Boolean> = { "a": true }
print(m.values())
"#)
        .unwrap();
        assert!(boolean.contains("hi_map_values_slots("), "{boolean}");
    }

    #[test]
    fn values_reject_types_without_a_list_representation() {
        // Json 仍然没有对应的列表类型（value 槽是句柄，不是值）——明确拒绝
        let error = compile(
            "let j: Json = Json.of(1)\nlet m: Map<Text, Json> = { \"a\": j }\nprint(m.values())\n",
        )
        .unwrap_err();
        assert!(error.contains("values()"), "{error}");
    }
}

/// 「辅助定义排在函数之后」这一类缺陷的回归锚点。
///
/// 三次事故（8883c97 用户函数原型、86aeb43 闭包原型、本次 hi_valprint_N）都出在
/// 同一个位置：定义统一排在函数体之后，而函数体里的调用点在先。这里直接钉住
/// 「原型出现在第一次调用之前」，避免以后再靠编译失败才发现。
#[cfg(test)]
mod declaration_order_tests {
    use super::*;

    /// 一段文本里 `needle` 第一次出现的位置。
    fn first_at(code: &str, needle: &str) -> usize {
        code.find(needle)
            .unwrap_or_else(|| panic!("产物里没有 {needle}:\n{code}"))
    }

    #[test]
    fn value_printer_prototype_precedes_its_first_use() {
        // 函数体内打印 Map：hi_valprint_0 的定义排在函数之后，调用点在函数体里
        let code = compile(
            "fn show() -> None {\n    let m: Map<Text, Integer> = {\"a\": 1}\n    print(m)\n}\nshow()\n",
        )
        .unwrap();
        let prototype = first_at(&code, "static void hi_valprint_0(const hi_val *v);");
        // 注意不能拿 `hi_print_map_fields(` 当基准：运行时前缀里就是它的定义。
        let definition = first_at(&code, "static void hi_valprint_0(const hi_val *v) {");
        assert!(
            prototype < definition,
            "值打印器没有前置声明：\n{code}"
        );
        assert!(
            prototype < first_at(&code, "void show() {"),
            "值打印器原型必须排在函数定义之前：\n{code}"
        );
    }

    #[test]
    fn method_prototypes_precede_their_first_use() {
        // 同类方法互调：m2 声明在后，m1 的方法体先发射
        let code = compile(
            "class A {\n    fn m1() -> Integer { self.m2() + 1 }\n    fn m2() -> Integer { 41 }\n}\nlet a = A()\nprint(a.m1())\n",
        )
        .unwrap();
        let prototype = first_at(&code, "hi_int hi_cls_A_m2(hi_cls_A self);");
        assert!(
            prototype < first_at(&code, "hi_int hi_cls_A_m1(hi_cls_A self) {"),
            "方法原型必须排在方法定义之前：\n{code}"
        );
    }

    #[test]
    fn interface_default_method_sees_implementor_methods() {
        // 接口默认方法先发，实现类的方法定义在后
        let code = compile(
            "interface Shape {\n    fn area() -> Integer\n    fn describe() -> Integer { self.area() + 100 }\n}\nclass Sq implements Shape {\n    fn area() -> Integer { 4 }\n}\nlet s = Sq()\nprint(s.describe())\n",
        )
        .unwrap();
        let prototype = first_at(&code, "hi_int hi_cls_Sq_area(hi_cls_Sq self);");
        assert!(
            prototype < first_at(&code, "hi_int hi_cls_Sq_describe(hi_cls_Sq self) {"),
            "实现类的方法原型必须排在接口默认方法之前：\n{code}"
        );
    }
}

/// Map 的方法在 C 后端生成后必须与解释器同语义（编译产物由集成测试比对输出）。
#[cfg(test)]
mod map_key_restriction_tests {
    use super::*;

    #[test]
    fn keys_are_text_only_in_native_backends() {
        // 键限定 Text：MapEntry 的 key 进全局数组，非字符串字面量必须明确拒绝
        let error = compile(
            "let n = 1\nlet m: Map<Text, Integer> = { n: 1 }\nprint(m)\n",
        );
        assert!(
            error.as_ref().is_err() || error.as_ref().unwrap().contains("hi_mk_"),
            "{error:?}"
        );
    }
}

/// 元编程（quote / comptime / 宏展开）在 C 后端的落地口径（见 0026 / 0027）。
#[cfg(test)]
mod metaprogramming_tests {
    use super::*;

    #[test]
    fn quote_becomes_a_string_constant() {
        let code = compile("let s = quote { a + b }\nprint(s)\n").unwrap();
        // 块内源码文本变成字符串常量；a、b 未定义也不参与编译
        assert!(code.contains("const char* s = \"a + b\";"), "{code}");
        assert!(code.contains("hi_print_str(s)"), "{code}");
    }

    #[test]
    fn comptime_caches_in_a_static_slot() {
        let code =
            compile("var n = 0\nlet v = comptime { n = n + 1 }\nprint(v)\nprint(n)\n").unwrap();
        assert!(code.contains("static int hi_ctdone_1 = 0;"), "{code}");
        assert!(code.contains("if (!hi_ctdone_1)"), "{code}");
        // 副作用只在 if 里发生一次
        assert!(code.contains("hi_ctval_1 = ((n = (n + 1)));"), "{code}");
    }

    #[test]
    fn comptime_rejects_io_at_generation_time() {
        let error = compile("comptime { print(1) }\n").unwrap_err();
        assert_eq!(error, "comptime 块内不能执行 IO：print（见 0026）");
    }

    #[test]
    fn macro_call_expands_at_generation_time() {
        let code = compile("macro twice(expr) {\n    expr + expr\n}\nprint($$twice(3)$$)\n").unwrap();
        assert!(code.contains("hi_print_int((3 + 3))"), "{code}");
    }

    #[test]
    fn macro_body_locals_are_renamed() {
        let code = compile(
            "macro withLocal(expr) {\n    let tmp = 1\n    expr + expr + tmp\n}\nlet tmp = 100\nprint($$withLocal(tmp)$$)\n",
        )
        .unwrap();
        // 宏体的 tmp 改名，调用点的 tmp 不被捕获
        assert!(code.contains("tmp___macro"), "{code}");
        assert!(code.contains("hi_int tmp = 100;"), "{code}");
    }
}



