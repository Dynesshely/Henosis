/* WASM 目标（wasm32-unknown-unknown, freestanding）的最小运行时。
 *
 * 为什么不是 cbackend_runtime.c：那是原生目标的运行时，2160 行、include 了
 * stdio/stdlib/string/math/errno/fcntl/io/windows/dirent/sys/stat/sys/types/unistd
 * 共 12 个头，这些在 wasm32 freestanding 下**一个都没有**（本机没有 wasi-sdk）。
 * 它的 hi_print_str 落 fputs(s, stdout)，而 WASM 里没有 stdout。
 *
 * 所以 WASM 的运行时是**独立的一份**：只用语言核心，全部输出走 env 模块的 import，
 * 内存只用静态缓冲（第一期不需要分配器）。方案见 docs/l4-wasm-plan.md 第四节。
 *
 * 第一期覆盖范围**刻意只有 01-hello 这一刀**：
 *   - hi_init / hi_print_str / hi_print_int / hi_print_float / hi_print_bool / hi_nl；
 *   - 算术要用的 hi_check_div / hi_runtime_error；
 * 列表 / Map / Json / Regex / 时间 / 文件系统都不在这里（第二期）。
 * 生成物用到缺失的符号时 wasm-ld 会报 undefined symbol，main.rs 把它翻译成中文提示。
 *
 * import ABI（与 loader.mjs 一一对应）：
 *   env.print_str(ptr)  从线性内存读 NUL 结尾的 UTF-8 串写到 stdout
 *   env.print_nl()      写一个换行
 *   env.print_err(ptr)  同上但写 stderr（运行时错误用）
 */

typedef long long hi_int;
typedef double hi_float;

/* 标记运行时类型已定义：与原生运行时的同名宏一致（cbackend_native.c 内嵌时用）。 */
#define HI_RUNTIME_TYPES 1

__attribute__((import_module("env"), import_name("print_str")))
extern void hi_wasm_print_str(const char *s);
__attribute__((import_module("env"), import_name("print_nl")))
extern void hi_wasm_print_nl(void);
__attribute__((import_module("env"), import_name("print_err")))
extern void hi_wasm_print_err(const char *s);

/* 数字落盘的公共缓冲：打印是同步的，一次调用用完即弃，所以一个槽就够。
 * 与原生运行时的 hi_fmt_pool 不同，这里没有跨语句生命周期的文本。 */
static char hi_wasm_buf[64];

void hi_init(void) {
    /* 原生实现要 _setmode 把 stdout 切二进制；WASM 没有 stdout，是空实现。
     * 保留这个符号是因为生成的 C 里 main 第一行就调它（两条路径产物同形）。 */
}

/* 运行边界 arena 的释放调用：空实现，只为让「生成代码发出了释放」的程序仍能链接。
 *
 * 原生目标里这个函数由 cbackend_runtime.c 提供（P2 起闭包环境 / List / Cell / Map
 * 的载荷都从 arena 分配、在 main 末尾归还）。WASM 第一期没有分配器，也**没有**这些
 * 容器能力——真正用到容器的程序在 main.rs 的 wasm_unsupported 里就被明确拒绝，
 * 走不到链接。但「用户字符串字面量里恰好出现 arena 标记」的**纯标量**程序不会被拒，
 * 生成的 main 会照常发这条释放调用；没有这个空实现，clang 会报
 * `call to undeclared function 'hi_run_arena_release'`——那会把原本可编的程序从成功
 * 变成失败（memory-s2 复核 R2 的回归）。空实现下它是一次无害的死调用。 */
void hi_run_arena_release(void) {
    /* freestanding：没有堆，也没有需要归还的块。 */
}

static void hi_wasm_copy(char *out, const char *text) {
    while (*text) *out++ = *text++;
    *out = '\0';
}

/* 64 位无符号十进制：从 end 往前写，返回起点（不写 '\0'，调用方保证 end 位置可写空）。 */
static char *hi_wasm_uint_to(char *end, unsigned long long value) {
    do {
        *--end = (char)('0' + (int)(value % 10ULL));
        value /= 10ULL;
    } while (value != 0ULL);
    return end;
}

/* 10 的正整数次幂：|p| <= 22 时结果精确，用来做十进制往返换算。 */
static double hi_wasm_pow10(int p) {
    double result = 1.0;
    for (; p > 0; p--) result *= 10.0;
    for (; p < 0; p++) result /= 10.0;
    return result;
}

/* 把有限的负号已剥离的值归一化成 [1, 10) 的尾数 + 十进制指数。
 * 不用 10^k 缩放，任何量级都不会溢出或下溢成 0。 */
static void hi_wasm_normalize(double value, double *mantissa, int *exponent) {
    int e = 0;
    while (value >= 10.0) { value /= 10.0; e++; }
    while (value < 1.0) { value *= 10.0; e--; }
    *mantissa = value;
    *exponent = e;
}

/* 十进制文本回读：整数尾数 + 10 的幂，尽量一次乘除（|k| <= 22 时与 strtod 同值）。 */
static double hi_wasm_parse_decimal(const char *text) {
    double sign = 1.0;
    int i = 0;
    if (text[i] == '-') { sign = -1.0; i++; }
    unsigned long long mantissa = 0ULL;
    int scale = 0;
    while (text[i] >= '0' && text[i] <= '9') { mantissa = mantissa * 10ULL + (unsigned)(text[i] - '0'); i++; }
    if (text[i] == '.') {
        i++;
        while (text[i] >= '0' && text[i] <= '9') {
            mantissa = mantissa * 10ULL + (unsigned)(text[i] - '0');
            scale++;
            i++;
        }
    }
    if (text[i] == 'e' || text[i] == 'E') {
        i++;
        int esign = 1;
        if (text[i] == '+') i++;
        else if (text[i] == '-') { esign = -1; i++; }
        int e = 0;
        while (text[i] >= '0' && text[i] <= '9') { e = e * 10 + (text[i] - '0'); i++; }
        scale -= esign * e;
    }
    double value = (double)mantissa;
    if (scale >= -22 && scale <= 22) {
        value = scale >= 0 ? value / hi_wasm_pow10(scale) : value * hi_wasm_pow10(-scale);
    } else {
        int steps = scale > 0 ? scale : -scale;
        if (steps > 400) steps = 400;
        for (int k = 0; k < steps; k++) value = scale > 0 ? value / 10.0 : value * 10.0;
    }
    return sign * value;
}

/* 把 p 位十进制整数尾数 m 与指数 e 写成人类可读文本。
 * 指数形式的判据跟着 C 的 %g（原生运行时用 snprintf("%.*g")）。 */
static void hi_wasm_format_mantissa(char *out, unsigned long long m, int p, int e, int neg) {
    char *o = out;
    char digits[24];
    if (neg) *o++ = '-';
    while (p > 1 && m % 10ULL == 0ULL) { m /= 10ULL; p--; }
    for (int i = p - 1; i >= 0; i--) {
        digits[i] = (char)('0' + (int)(m % 10ULL));
        m /= 10ULL;
    }
    /* 与 C 的 %g 同一判据：指数小于 -4 或**不小于有效位数**时用指数形式。
     * 原生走 snprintf("%.*g")，不跟这条走会得到 "1000000000000000" 而不是 "1e+15"。 */
    if (e < -4 || e >= p) {
        *o++ = digits[0];
        if (p > 1) {
            *o++ = '.';
            for (int i = 1; i < p; i++) *o++ = digits[i];
        }
        *o++ = 'e';
        int exp = e;
        if (exp < 0) { *o++ = '-'; exp = -exp; } else { *o++ = '+'; }
        char tmp[8];
        int n = 0;
        do { tmp[n++] = (char)('0' + exp % 10); exp /= 10; } while (exp > 0);
        /* C 的 %g 指数至少两位（1e-07 而不是 1e-7），跟着它才与原生逐字节一致。 */
        if (n < 2) *o++ = '0';
        while (n > 0) *o++ = tmp[--n];
        *o = '\0';
        return;
    }
    if (e >= 0) {
        for (int i = 0; i <= e; i++) *o++ = i < p ? digits[i] : '0';
        if (p > e + 1) {
            *o++ = '.';
            for (int i = e + 1; i < p; i++) *o++ = digits[i];
        }
    } else {
        *o++ = '0';
        *o++ = '.';
        for (int i = 0; i < -e - 1; i++) *o++ = '0';
        for (int i = 0; i < p; i++) *o++ = digits[i];
    }
    *o = '\0';
}

/* 与原生 hi_float_text 同策略：从 1 位有效数字起逐位加长，直到十进制往返能还原。
 * 原生靠 strtod；freestanding 没有 libc，这里用手写的 hi_wasm_parse_decimal 验证，
 * 差别只在极端值：原生一定能取到最短表示，这里最坏退化到 17 位（数值不丢，
 * 只是可能不是最短写法）。精确对齐留给第二期（计划里第一期不含浮点输出）。 */
static void hi_wasm_float_text(char *out, double v) {
    if (v != v) { hi_wasm_copy(out, "NaN"); return; }
    if (v > 1e308 * 10.0) { hi_wasm_copy(out, "inf"); return; }
    if (v < -1e308 * 10.0) { hi_wasm_copy(out, "-inf"); return; }
    /* 整数值：与原生一致落 "%.1f"（3.0 而不是 3）。 */
    if (v < 1e15 && v > -1e15 && v == (double)(hi_int)v) {
        unsigned long long magnitude = v < 0
            ? 0ULL - (unsigned long long)(hi_int)v
            : (unsigned long long)(hi_int)v;
        char digits[24];
        char *end = digits + sizeof digits - 1;
        *end = '\0';
        char *start = hi_wasm_uint_to(end, magnitude);
        char *o = out;
        if (v < 0) *o++ = '-';
        while (start < end) *o++ = *start++;
        *o++ = '.';
        *o++ = '0';
        *o = '\0';
        return;
    }
    int neg = v < 0;
    double value = neg ? -v : v;
    double mantissa;
    int exponent;
    hi_wasm_normalize(value, &mantissa, &exponent);
    for (int p = 1; p <= 17; p++) {
        double scaled = mantissa * hi_wasm_pow10(p - 1);
        unsigned long long m = (unsigned long long)(scaled + 0.5);
        unsigned long long limit = 1ULL;
        int exp = exponent;
        for (int i = 0; i < p; i++) limit *= 10ULL;
        if (m >= limit) { m /= 10ULL; exp++; }
        hi_wasm_format_mantissa(out, m, p, exp, neg);
        if (hi_wasm_parse_decimal(out) == v) return;
    }
}

void hi_print_str(const char *s) {
    /* 原生是 fputs(s, stdout)：传 NULL 属未定义行为，这里按空串处理。 */
    hi_wasm_print_str(s ? s : "");
}

void hi_print_int(hi_int v) {
    char *end = hi_wasm_buf + sizeof hi_wasm_buf - 1;
    *end = '\0';
    unsigned long long magnitude = v < 0
        ? 0ULL - (unsigned long long)v
        : (unsigned long long)v;
    char *start = hi_wasm_uint_to(end, magnitude);
    if (v < 0) *--start = '-';
    hi_wasm_print_str(start);
}

void hi_print_float(hi_float v) {
    char buffer[64];
    hi_wasm_float_text(buffer, v);
    hi_wasm_print_str(buffer);
}

void hi_print_bool(int v) {
    hi_wasm_print_str(v ? "true" : "false");
}

void hi_nl(void) {
    hi_wasm_print_nl();
}

/* 除零：原生写 stderr 后 exit(1)；WASM 没有 exit，写 stderr 后 __builtin_trap()
 * 落成 unreachable 指令，宿主侧看到的是 RuntimeError（明确失败，不静默继续）。 */
void hi_check_div(hi_int b) {
    if (b == 0) {
        hi_wasm_print_err("运行时错误: 除零\n");
        __builtin_trap();
    }
}

void hi_runtime_error(hi_int line, const char *message) {
    char *end = hi_wasm_buf + sizeof hi_wasm_buf - 1;
    *end = '\0';
    char *start = hi_wasm_uint_to(end, line < 0 ? 0ULL : (unsigned long long)line);
    hi_wasm_print_err(start);
    hi_wasm_print_err(": ");
    hi_wasm_print_err(message ? message : "运行时错误");
    hi_wasm_print_err("\n");
    __builtin_trap();
}
