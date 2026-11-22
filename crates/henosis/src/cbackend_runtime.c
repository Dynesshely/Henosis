#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>

#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#endif

/* Windows 上 stdout 默认是文本模式，会把 \n 写成 \r\n，与解释器输出不一致。 */
void hi_init(void) {
#ifdef _WIN32
    _setmode(_fileno(stdout), _O_BINARY);
    _setmode(_fileno(stderr), _O_BINARY);
#endif
}

typedef long long hi_int;
typedef double hi_float;

void hi_print_int(hi_int v) { printf("%lld", v); }

/* 与解释器（Rust 的 {} 对 f64）保持一致：最短可往返表示。
 * 做法：从 1 位有效数字起，逐位加长，直到 strtod 能还原原值。 */
void hi_float_text(char *out, size_t cap, hi_float v) {
    if (v != v) { snprintf(out, cap, "NaN"); return; }
    if (v > 1e308 * 10) { snprintf(out, cap, "inf"); return; }
    if (v < -1e308 * 10) { snprintf(out, cap, "-inf"); return; }
    if (fabs(v) < 1e15 && v == (hi_float)(hi_int)v) {
        snprintf(out, cap, "%.1f", v);
        return;
    }
    char buffer[64];
    for (int precision = 1; precision <= 17; precision++) {
        snprintf(buffer, sizeof buffer, "%.*g", precision, v);
        if (strtod(buffer, NULL) == v) {
            snprintf(out, cap, "%s", buffer);
            return;
        }
    }
    snprintf(out, cap, "%.17g", v);
}

/* ---- 字符串插值的拼接缓冲 ----
 * 不支持字符串拼接的语言需要一个"边算边拼"的设施。这里用固定容量池：
 * 每个 hi_fmt_begin() 取一块，够用且不引入分配器。 */
#define HI_FMT_SLOTS 128
#define HI_FMT_CAP 4096
static char hi_fmt_pool[HI_FMT_SLOTS][HI_FMT_CAP];
static int hi_fmt_next = 0;

char *hi_fmt_begin(void) {
    char *slot = hi_fmt_pool[hi_fmt_next % HI_FMT_SLOTS];
    hi_fmt_next = (hi_fmt_next + 1) % HI_FMT_SLOTS;
    slot[0] = '\0';
    return slot;
}

static void hi_fmt_append(char *slot, const char *text) {
    size_t used = strlen(slot);
    snprintf(slot + used, HI_FMT_CAP - used, "%s", text);
}

void hi_fmt_str(char *slot, const char *text) {
    if (text) hi_fmt_append(slot, text);
}

void hi_fmt_int(char *slot, hi_int value) {
    char buffer[32];
    snprintf(buffer, sizeof buffer, "%lld", (long long)value);
    hi_fmt_append(slot, buffer);
}

void hi_fmt_float(char *slot, hi_float value) {
    char buffer[64];
    hi_float_text(buffer, sizeof buffer, value);
    hi_fmt_append(slot, buffer);
}

void hi_print_float(hi_float v) {
    char buffer[64];
    hi_float_text(buffer, sizeof buffer, v);
    fputs(buffer, stdout);
}

void hi_print_str(const char *s) { fputs(s, stdout); }
void hi_print_bool(int v) { fputs(v ? "true" : "false", stdout); }
void hi_nl(void) { fputc('\n', stdout); }

void hi_check_div(hi_int b) {
    if (b == 0) {
        fputs("运行时错误: 除零\n", stderr);
        exit(1);
    }
}

/* ---- 列表（整数元素） ---- */
typedef struct {
    hi_int len;
    hi_int *items;
} hi_ilist;

void hi_print_ilist(hi_ilist list) {
    hi_print_str("[");
    for (hi_int i = 0; i < list.len; i++) {
        if (i > 0) hi_print_str(", ");
        hi_print_int(list.items[i]);
    }
    hi_print_str("]");
}

hi_int hi_ilist_sum(hi_ilist list) {
    hi_int total = 0;
    for (hi_int i = 0; i < list.len; i++) total += list.items[i];
    return total;
}

/* ---- Result<Integer, String> ---- */
typedef struct {
    int is_err;
    hi_int value;
    const char *error;
} hi_result;

void hi_print_result(hi_result r) {
    if (r.is_err) {
        hi_print_str("Err(");
        hi_print_str(r.error ? r.error : "null");
        hi_print_str(")");
    } else {
        hi_print_str("Ok(");
        hi_print_int(r.value);
        hi_print_str(")");
    }
}

/* ---- 供 LLVM 后端使用的标量参数版本 ----
 * Windows x64 上超过 8 字节的结构体按值传递会改成传指针，
 * 与 LLVM 直接按字段传参的 ABI 不一致，因此提供拆开参数的入口。 */
void hi_print_ilist_fields(hi_int len, hi_int *items) {
    hi_ilist list;
    list.len = len;
    list.items = items;
    hi_print_ilist(list);
}

void hi_print_result_fields(int is_err, hi_int value, const char *error) {
    hi_result result;
    result.is_err = is_err;
    result.value = value;
    result.error = error;
    hi_print_result(result);
}
