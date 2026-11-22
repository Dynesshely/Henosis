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

void hi_fmt_ilist(char *slot, hi_int len, hi_int *items) {
    hi_fmt_str(slot, "[");
    for (hi_int i = 0; i < len; i++) {
        if (i > 0) hi_fmt_str(slot, ", ");
        hi_fmt_int(slot, items[i]);
    }
    hi_fmt_str(slot, "]");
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

/* ---- 列表与字符串的内建方法（供两个后端共用） ----
 * 结构体按值传参会踩平台 ABI，这里统一用 (len, items) 标量形式。 */

static int hi_cmp_int(const void *a, const void *b) {
    hi_int left = *(const hi_int *)a;
    hi_int right = *(const hi_int *)b;
    if (left < right) return -1;
    if (left > right) return 1;
    return 0;
}

hi_ilist hi_list_sorted_fields(hi_int len, hi_int *items) {
    hi_int *copy = (hi_int *)malloc(sizeof(hi_int) * (size_t)(len > 0 ? len : 1));
    for (hi_int i = 0; i < len; i++) copy[i] = items[i];
    qsort(copy, (size_t)len, sizeof(hi_int), hi_cmp_int);
    hi_ilist out;
    out.len = len;
    out.items = copy;
    return out;
}

hi_int hi_list_sum_fields(hi_int len, hi_int *items) {
    hi_int total = 0;
    for (hi_int i = 0; i < len; i++) total += items[i];
    return total;
}

char *hi_list_join_fields(hi_int len, hi_int *items, const char *sep) {
    char *slot = hi_fmt_begin();
    for (hi_int i = 0; i < len; i++) {
        if (i > 0) hi_fmt_str(slot, sep);
        char buffer[32];
        snprintf(buffer, sizeof buffer, "%lld", (long long)items[i]);
        hi_fmt_str(slot, buffer);
    }
    return slot;
}

char *hi_str_upper(const char *text) {
    char *slot = hi_fmt_begin();
    size_t index = 0;
    for (; text[index] && index + 1 < HI_FMT_CAP; index++) {
        char c = text[index];
        slot[index] = (c >= 'a' && c <= 'z') ? (char)(c - 'a' + 'A') : c;
    }
    slot[index] = '\0';
    return slot;
}

char *hi_str_lower(const char *text) {
    char *slot = hi_fmt_begin();
    size_t index = 0;
    for (; text[index] && index + 1 < HI_FMT_CAP; index++) {
        char c = text[index];
        slot[index] = (c >= 'A' && c <= 'Z') ? (char)(c - 'A' + 'a') : c;
    }
    slot[index] = '\0';
    return slot;
}

hi_ilist hi_str_split(const char *text, const char *sep) {
    hi_int capacity = 8;
    hi_int count = 0;
    hi_int *items = (hi_int *)malloc(sizeof(hi_int) * (size_t)capacity);
    size_t sep_len = strlen(sep);
    if (sep_len == 0) {
        hi_ilist out;
        out.len = 0;
        out.items = items;
        return out;
    }
    const char *cursor = text;
    const char *next;
    while ((next = strstr(cursor, sep)) != NULL) {
        size_t len = (size_t)(next - cursor);
        char *piece = (char *)malloc(len + 1);
        memcpy(piece, cursor, len);
        piece[len] = '\0';
        if (count == capacity) {
            capacity *= 2;
            items = (hi_int *)realloc(items, sizeof(hi_int) * (size_t)capacity);
        }
        items[count++] = (hi_int)(size_t)piece;
        cursor = next + sep_len;
    }
    size_t len = strlen(cursor);
    char *piece = (char *)malloc(len + 1);
    memcpy(piece, cursor, len);
    piece[len] = '\0';
    if (count == capacity) {
        capacity += 1;
        items = (hi_int *)realloc(items, sizeof(hi_int) * (size_t)capacity);
    }
    items[count++] = (hi_int)(size_t)piece;
    hi_ilist out;
    out.len = count;
    out.items = items;
    return out;
}

/* ---- 定长空列表 [ ... n ] ----
 * 长度在运行时才确定，因此不能用静态数组，只能分配一段零初始化内存。 */
hi_int *hi_list_zeroed(hi_int len) {
    if (len < 0) len = 0;
    size_t bytes = sizeof(hi_int) * (size_t)(len > 0 ? len : 1);
    hi_int *items = (hi_int *)calloc((size_t)(len > 0 ? len : 1), sizeof(hi_int));
    if (!items) {
        fputs("内存分配失败\n", stderr);
        exit(1);
    }
    (void)bytes;
    return items;
}

/* 指针版深拷贝，供 LLVM 后端使用（返回新的 items 数组）。 */
hi_int *hi_list_clone(hi_int len, hi_int *items) {
    hi_int *copy = (hi_int *)malloc(sizeof(hi_int) * (size_t)(len > 0 ? len : 1));
    if (!copy) {
        fputs("内存分配失败\n", stderr);
        exit(1);
    }
    for (hi_int i = 0; i < len; i++) copy[i] = items[i];
    return copy;
}

hi_ilist hi_list_clone_fields(hi_int len, hi_int *items) {
    hi_ilist out;
    out.len = len;
    out.items = hi_list_clone(len, items);
    return out;
}

/* ---- 高阶方法（lambda 是 C 函数指针，见 0023）---- */

hi_ilist hi_list_map_fields(hi_int len, hi_int *items, hi_int (*f)(hi_int)) {
    hi_int *out = (hi_int *)malloc(sizeof(hi_int) * (size_t)(len > 0 ? len : 1));
    if (!out) { fputs("内存分配失败\n", stderr); exit(1); }
    for (hi_int i = 0; i < len; i++) out[i] = f(items[i]);
    hi_ilist result;
    result.len = len;
    result.items = out;
    return result;
}

hi_ilist hi_list_filter_fields(hi_int len, hi_int *items, hi_int (*f)(hi_int)) {
    hi_int *out = (hi_int *)malloc(sizeof(hi_int) * (size_t)(len > 0 ? len : 1));
    if (!out) { fputs("内存分配失败\n", stderr); exit(1); }
    hi_int count = 0;
    for (hi_int i = 0; i < len; i++) {
        if (f(items[i])) out[count++] = items[i];
    }
    hi_ilist result;
    result.len = count;
    result.items = out;
    return result;
}

hi_int hi_list_fold_fields(hi_int len, hi_int *items, hi_int init, hi_int (*f)(hi_int, hi_int)) {
    hi_int acc = init;
    for (hi_int i = 0; i < len; i++) acc = f(acc, items[i]);
    return acc;
}

/* 指针版高阶方法，供 LLVM 后端使用。 */
hi_int *hi_list_map(hi_int len, hi_int *items, hi_int (*f)(hi_int), hi_int *out_len) {
    hi_int *out = (hi_int *)malloc(sizeof(hi_int) * (size_t)(len > 0 ? len : 1));
    if (!out) { fputs("内存分配失败\n", stderr); exit(1); }
    for (hi_int i = 0; i < len; i++) out[i] = f(items[i]);
    *out_len = len;
    return out;
}

hi_int *hi_list_filter(hi_int len, hi_int *items, hi_int (*f)(hi_int), hi_int *out_len) {
    hi_int *out = (hi_int *)malloc(sizeof(hi_int) * (size_t)(len > 0 ? len : 1));
    if (!out) { fputs("内存分配失败\n", stderr); exit(1); }
    hi_int count = 0;
    for (hi_int i = 0; i < len; i++) if (f(items[i])) out[count++] = items[i];
    *out_len = count;
    return out;
}

hi_int hi_list_fold(hi_int len, hi_int *items, hi_int init, hi_int (*f)(hi_int, hi_int)) {
    hi_int acc = init;
    for (hi_int i = 0; i < len; i++) acc = f(acc, items[i]);
    return acc;
}
