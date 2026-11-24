/* henosis 原生模块（Regex / JSON）的 C 适配层。
 *
 * 语义全部在 Rust 侧的 henosis-rt 里（唯一事实源：henosis::regexrt / henosis::json），
 * 这里只做三件编译器产物需要的事：
 *   1. 把 rt_* 的"两次调用"缓冲区协议包装成可直接打印 / 返回的结构；
 *   2. 把动态 JSON 值包成不透明句柄（hi_json*），C / LLVM 后端都只持有指针；
 *   3. 维护句柄登记表，供作用域结束与进程退出时释放。
 *
 * 跨 ABI 的入口一律走"出参"形式（`*_ptr`）：Windows x64 上传/返 8 字节以上的
 * 结构体有额外约定（见 0019），出参最稳。`*_text` 是给 C 后端直接用的薄包装。
 *
 * 这份文件有两种用法：
 *   - C 后端：作为 prelude 内嵌进生成的 .c（此时 hi_* 运行时类型已存在）；
 *   - LLVM 后端：单独编译成目标文件，与 cbackend_runtime.c 一起链接。
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifndef HI_RUNTIME_TYPES
typedef long long hi_int;
typedef struct {
    hi_int len;
    const char **items;
} hi_slist;
typedef struct {
    int is_err;
    const char *value;
    const char *error;
} hi_str_result;
#endif

/* 不透明类型：C 侧只允许出现 hi_regex* / hi_json*，内存布局由 Rust 决定。 */
typedef struct hi_regex hi_regex;
typedef struct hi_json hi_json;

extern int32_t rt_regex_compile(const uint8_t *pattern, size_t n, void **out, char *err, size_t err_cap);
extern void rt_regex_free(void *regex);
extern int32_t rt_regex_is_match(void *regex, const uint8_t *text, size_t n);
extern int64_t rt_regex_find_count(void *regex, const uint8_t *text, size_t n);
extern int64_t rt_regex_find_at(void *regex, const uint8_t *text, size_t n, uint64_t index, uint8_t *buf, size_t cap);
extern int64_t rt_regex_replace(void *regex, const uint8_t *text, size_t n, const uint8_t *with, size_t with_n, uint8_t *buf, size_t cap);
extern int32_t rt_json_parse(const uint8_t *text, size_t n, void **out, char *err, size_t err_cap,
                              uint8_t *path, size_t path_cap, int64_t *position, int32_t *has_position);
extern int64_t rt_json_stringify(void *value, uint8_t *buf, size_t cap);
extern int64_t rt_json_stringify_indent(void *value, int64_t indent, uint8_t *buf, size_t cap);
extern int64_t rt_json_display(void *value, uint8_t *buf, size_t cap);
extern void rt_json_free(void *value);
extern int64_t rt_json_kind(void *value);
extern int64_t rt_json_length(void *value);
extern int32_t rt_json_equal(void *a, void *b);
extern void *rt_json_at(void *value, const uint8_t *path, size_t n);
extern void *rt_json_clone(void *value);
extern void *rt_json_new_null(void);
extern void *rt_json_new_bool(int32_t value);
extern void *rt_json_new_int(int64_t value);
extern void *rt_json_new_float(double value);
extern void *rt_json_new_str(const uint8_t *text, size_t n);
extern void *rt_json_new_array(int64_t len);
extern void *rt_json_new_object(int64_t len);
extern void rt_json_array_set(void *target, int64_t index, void *child);
extern void rt_json_object_set(void *target, int64_t index, const uint8_t *key, size_t key_n, void *child);
extern int32_t rt_json_bool_value(void *value);
extern int64_t rt_json_int_value(void *value);
extern double rt_json_float_value(void *value);
extern int64_t rt_json_str_value(void *value, uint8_t *buf, size_t cap);

static void hi_native_fail(const char *message) {
    fprintf(stderr, "运行时错误: %s\n", message ? message : "未知错误");
    exit(1);
}

/* 错误文本池：结果里的 error 指针要活到打印时，不能用局部缓冲区。 */
static char hi_native_err_pool[8][256];
static unsigned hi_native_err_next = 0;
static char *hi_native_err_slot(void) {
    char *slot = hi_native_err_pool[hi_native_err_next % 8];
    hi_native_err_next++;
    slot[0] = '\0';
    return slot;
}

/* ---- 句柄登记表 ----
 * JSON 解析结果是动态值，C 里没有对应类型，只能拿不透明指针。
 * 登记表让作用域结束（hi_native_release）与进程退出（atexit）都能归还，
 * 循环里解析 JSON 不会每轮都涨。 */
typedef struct {
    void *pointer;
    int is_json;
} hi_native_handle;

static hi_native_handle *hi_native_handles = NULL;
static size_t hi_native_len = 0;
static size_t hi_native_capacity = 0;
static int hi_native_atexit_registered = 0;

static void hi_native_release_all(void) {
    while (hi_native_len > 0) {
        hi_native_len--;
        if (hi_native_handles[hi_native_len].is_json) {
            rt_json_free(hi_native_handles[hi_native_len].pointer);
        } else {
            rt_regex_free(hi_native_handles[hi_native_len].pointer);
        }
    }
}

static void hi_native_track(void *pointer, int is_json) {
    if (hi_native_len == hi_native_capacity) {
        size_t capacity = hi_native_capacity == 0 ? 8 : hi_native_capacity * 2;
        hi_native_handle *grown = (hi_native_handle *)realloc(hi_native_handles, sizeof(hi_native_handle) * capacity);
        if (!grown) {
            hi_native_fail("内存分配失败");
        }
        hi_native_handles = grown;
        hi_native_capacity = capacity;
    }
    hi_native_handles[hi_native_len].pointer = pointer;
    hi_native_handles[hi_native_len].is_json = is_json;
    hi_native_len++;
    if (!hi_native_atexit_registered) {
        atexit(hi_native_release_all);
        hi_native_atexit_registered = 1;
    }
}

/* 作用域标记：块入口取标记、出口归还该块内创建的句柄。 */
int64_t hi_native_mark(void) {
    return (int64_t)hi_native_len;
}

void hi_native_release(int64_t mark) {
    size_t target = (size_t)mark;
    while (hi_native_len > target) {
        hi_native_len--;
        if (hi_native_handles[hi_native_len].is_json) {
            rt_json_free(hi_native_handles[hi_native_len].pointer);
        } else {
            rt_regex_free(hi_native_handles[hi_native_len].pointer);
        }
    }
}

/* ---- Regex ---- */

void hi_regex_compile_ptr(const char *pattern, int *is_err, hi_regex **value, const char **error) {
    char *slot = hi_native_err_slot();
    void *out = NULL;
    if (!rt_regex_compile((const uint8_t *)pattern, strlen(pattern), &out, slot, 256)) {
        *is_err = 1;
        *value = NULL;
        *error = slot;
        return;
    }
    *is_err = 0;
    *value = (hi_regex *)out;
    *error = NULL;
    hi_native_track(out, 0);
}

int hi_regex_is_match_text(hi_regex *regex, const char *text) {
    int matched = rt_regex_is_match((void *)regex, (const uint8_t *)text, strlen(text));
    if (matched < 0) {
        hi_native_fail("正则表达式无效");
    }
    return matched;
}

/* findAll：逐个匹配分配独立字符串；与 Text.split 一样按调用分配（见遗留风险）。 */
void hi_regex_find_all_ptr(hi_regex *regex, const char *text, hi_int *len, const char ***items) {
    size_t length = strlen(text);
    int64_t count = rt_regex_find_count((void *)regex, (const uint8_t *)text, length);
    if (count < 0) {
        hi_native_fail("正则表达式无效");
    }
    const char **out = (const char **)malloc(sizeof(const char *) * (size_t)(count > 0 ? count : 1));
    if (!out) {
        hi_native_fail("内存分配失败");
    }
    for (int64_t index = 0; index < count; index++) {
        int64_t needed = rt_regex_find_at((void *)regex, (const uint8_t *)text, length, (uint64_t)index, NULL, 0);
        if (needed < 0) {
            hi_native_fail("正则匹配失败");
        }
        char *buffer = (char *)malloc((size_t)needed + 1);
        if (!buffer) {
            hi_native_fail("内存分配失败");
        }
        rt_regex_find_at((void *)regex, (const uint8_t *)text, length, (uint64_t)index, (uint8_t *)buffer, (size_t)needed + 1);
        out[index] = buffer;
    }
    *len = (hi_int)count;
    *items = out;
}

const char *hi_regex_replace_text(hi_regex *regex, const char *text, const char *with) {
    size_t length = strlen(text);
    size_t with_length = strlen(with);
    int64_t needed = rt_regex_replace((void *)regex, (const uint8_t *)text, length,
                                      (const uint8_t *)with, with_length, NULL, 0);
    if (needed < 0) {
        hi_native_fail("正则替换失败");
    }
    char *buffer = (char *)malloc((size_t)needed + 1);
    if (!buffer) {
        hi_native_fail("内存分配失败");
    }
    if (rt_regex_replace((void *)regex, (const uint8_t *)text, length,
                         (const uint8_t *)with, with_length, (uint8_t *)buffer, (size_t)needed + 1) < 0) {
        free(buffer);
        hi_native_fail("正则替换失败");
    }
    return buffer;
}

/* ---- JSON ---- */

/* 两次调用协议：先问长度再分配写入；调用方负责 free。 */
static char *hi_json_to_text(hi_json *value, int display) {
    int64_t needed = display ? rt_json_display((void *)value, NULL, 0)
                             : rt_json_stringify((void *)value, NULL, 0);
    if (needed < 0) {
        return NULL;
    }
    char *buffer = (char *)malloc((size_t)needed + 1);
    if (!buffer) {
        hi_native_fail("内存分配失败");
    }
    int64_t written = display ? rt_json_display((void *)value, (uint8_t *)buffer, (size_t)needed + 1)
                              : rt_json_stringify((void *)value, (uint8_t *)buffer, (size_t)needed + 1);
    if (written < 0) {
        free(buffer);
        return NULL;
    }
    return buffer;
}

static char *hi_json_to_text_indent(hi_json *value, hi_int indent) {
    int64_t needed = rt_json_stringify_indent((void *)value, (int64_t)indent, NULL, 0);
    if (needed < 0) {
        return NULL;
    }
    char *buffer = (char *)malloc((size_t)needed + 1);
    if (!buffer) {
        hi_native_fail("内存分配失败");
    }
    if (rt_json_stringify_indent((void *)value, (int64_t)indent, (uint8_t *)buffer, (size_t)needed + 1) < 0) {
        free(buffer);
        return NULL;
    }
    return buffer;
}

/* 新句柄一律登记：作用域结束与进程退出时统一 rt_json_free。 */
static hi_json *hi_json_take(void *raw) {
    if (raw == NULL) {
        return NULL;
    }
    hi_native_track(raw, 1);
    return (hi_json *)raw;
}

void hi_json_parse_ptr(const char *text, int *is_err, hi_json **value, const char **error,
                       const char **path, hi_int *position, int *has_position) {
    char *slot = hi_native_err_slot();
    char *path_slot = hi_native_err_slot();
    void *out = NULL;
    int64_t pos = 0;
    int32_t has = 0;
    path_slot[0] = '\0';
    if (!rt_json_parse((const uint8_t *)text, strlen(text), &out, slot, 256,
                       (uint8_t *)path_slot, 256, &pos, &has)) {
        *is_err = 1;
        *value = NULL;
        *error = slot;
        *path = path_slot;
        *position = (hi_int)pos;
        *has_position = has != 0;
        return;
    }
    *is_err = 0;
    *value = hi_json_take(out);
    *error = NULL;
    *path = "";
    *position = 0;
    *has_position = 0;
}

/* 兼容旧接口：Json.stringify（紧凑文本）走同一套 serialize 实现。 */
void hi_json_serialize_ptr(hi_json *value, hi_int indent, int *is_err, const char **text,
                           const char **error, const char **path, hi_int *position,
                           int *has_position);
void hi_json_stringify_ptr(hi_json *value, int *is_err, const char **text, const char **error) {
    const char *path = "";
    hi_int position = 0;
    int has_position = 0;
    hi_json_serialize_ptr(value, 0, is_err, text, error, &path, &position, &has_position);
}

void hi_json_serialize_ptr(hi_json *value, hi_int indent, int *is_err, const char **text,
                           const char **error, const char **path, hi_int *position,
                           int *has_position) {
    char *rendered = hi_json_to_text_indent(value, indent);
    *path = "";
    *position = 0;
    *has_position = 0;
    if (!rendered) {
        *is_err = 1;
        *text = NULL;
        *error = "JSON 序列化失败";
        return;
    }
    *is_err = 0;
    *text = rendered;
    *error = NULL;
}

void hi_print_json_result_fields(int is_err, hi_json *value, const char *error) {
    if (is_err) {
        fputs("Err(", stdout);
        fputs(error ? error : "null", stdout);
        fputs(")", stdout);
        return;
    }
    fputs("Ok(", stdout);
    char *text = hi_json_to_text(value, 1);
    if (text) {
        fputs(text, stdout);
        free(text);
    }
    fputs(")", stdout);
}

void hi_print_json_str_result_fields(int is_err, const char *text, const char *error) {
    if (is_err) {
        fputs("Err(", stdout);
        fputs(error ? error : "null", stdout);
        fputs(")", stdout);
        return;
    }
    fputs("Ok(", stdout);
    fputs(text ? text : "", stdout);
    fputs(")", stdout);
}

/* print(Json 值) / 字符串插值里的 Json 段：与解释器 Value::Display 一致。 */
void hi_print_json_value(hi_json *value) {
    char *text = hi_json_to_text(value, 1);
    if (text) {
        fputs(text, stdout);
        free(text);
    }
}

/* 插值需要一个 const char*：与解释器的按调用分配同一策略（见遗留风险）。 */
const char *hi_json_display_text(hi_json *value) {
    char *text = hi_json_to_text(value, 1);
    return text ? text : "";
}

hi_json *hi_json_at_text(hi_json *value, const char *path) {
    return hi_json_take(rt_json_at((void *)value, (const uint8_t *)path, strlen(path)));
}

hi_int hi_json_length_value(hi_json *value) {
    return (hi_int)rt_json_length((void *)value);
}

hi_int hi_json_kind_value(hi_json *value) {
    return (hi_int)rt_json_kind((void *)value);
}

int hi_json_equal_value(hi_json *a, hi_json *b) {
    return rt_json_equal((void *)a, (void *)b) != 0;
}

hi_json *hi_json_null_value(void) {
    return hi_json_take(rt_json_new_null());
}

hi_json *hi_json_new_null(void) { return hi_json_take(rt_json_new_null()); }
hi_json *hi_json_new_bool(int value) { return hi_json_take(rt_json_new_bool(value != 0)); }
hi_json *hi_json_new_int(hi_int value) { return hi_json_take(rt_json_new_int((int64_t)value)); }
hi_json *hi_json_new_float(double value) { return hi_json_take(rt_json_new_float(value)); }
hi_json *hi_json_new_str(const char *text) {
    return hi_json_take(rt_json_new_str((const uint8_t *)text, strlen(text)));
}
hi_json *hi_json_new_array(hi_int len) { return hi_json_take(rt_json_new_array((int64_t)len)); }
hi_json *hi_json_new_object(hi_int len) { return hi_json_take(rt_json_new_object((int64_t)len)); }
hi_json *hi_json_clone_value(hi_json *value) { return hi_json_take(rt_json_clone((void *)value)); }

void hi_json_array_set(hi_json *target, hi_int index, hi_json *child) {
    rt_json_array_set((void *)target, (int64_t)index, (void *)child);
}

void hi_json_object_set(hi_json *target, hi_int index, const char *key, hi_json *child) {
    rt_json_object_set((void *)target, (int64_t)index, (const uint8_t *)key, strlen(key), (void *)child);
}

int hi_json_bool_value(hi_json *value) { return rt_json_bool_value((void *)value) != 0; }

hi_int hi_json_int_value(hi_json *value) { return (hi_int)rt_json_int_value((void *)value); }

double hi_json_float_value(hi_json *value) { return rt_json_float_value((void *)value); }

/* JsonString(s) 的载荷：两次调用协议。 */
const char *hi_json_str_text(hi_json *value) {
    int64_t needed = rt_json_str_value((void *)value, NULL, 0);
    if (needed < 0) {
        return "";
    }
    char *buffer = (char *)malloc((size_t)needed + 1);
    if (!buffer) {
        hi_native_fail("内存分配失败");
    }
    if (rt_json_str_value((void *)value, (uint8_t *)buffer, (size_t)needed + 1) < 0) {
        free(buffer);
        return "";
    }
    return buffer;
}

/* ---- C 后端用的薄包装（结构体返回值只在 C 侧使用） ---- */

typedef struct {
    int is_err;
    hi_regex *value;
    const char *error;
} hi_regex_result;

/* Json 的两种 Result：树（parse）与文本（serialize）。
 * 两个结构体布局刻意不同，但都带 path / position 供 e.path / e.position 读取。 */
typedef struct {
    int is_err;
    hi_json *value;
    const char *error;
    const char *path;
    hi_int position;
    int has_position;
} hi_json_result;

typedef struct {
    int is_err;
    const char *text;
    const char *error;
    const char *path;
    hi_int position;
    int has_position;
} hi_json_str_result;

/* switch 的 Err(e) 绑定：JsonError 的可见字段（e.message() / e.path / e.position）。 */
typedef struct {
    const char *message;
    const char *path;
    hi_int position;
    int has_position;
} hi_json_error;

hi_regex_result hi_regex_compile_text(const char *pattern) {
    hi_regex_result result;
    hi_regex_compile_ptr(pattern, &result.is_err, &result.value, &result.error);
    return result;
}

hi_json_result hi_json_parse_text(const char *text) {
    hi_json_result result;
    hi_json_parse_ptr(text, &result.is_err, &result.value, &result.error,
                      &result.path, &result.position, &result.has_position);
    return result;
}

hi_json_str_result hi_json_serialize_text(hi_json *value, hi_int indent) {
    hi_json_str_result result;
    hi_json_serialize_ptr(value, indent, &result.is_err, &result.text, &result.error,
                          &result.path, &result.position, &result.has_position);
    return result;
}

/* 静态类型不可序列化（闭包 / 函数 / 正则 / 迭代器）：后端直接造一个 Err，
 * 错误文案与解释器 json::from_value 的拒绝文案逐字节一致。 */
void hi_json_serialize_unsupported_ptr(int *is_err, const char **text, const char **error,
                                       const char **path, hi_int *position, int *has_position,
                                       const char *message) {
    *is_err = 1;
    *text = NULL;
    *error = message;
    *path = "";
    *position = 0;
    *has_position = 0;
}

hi_json_str_result hi_json_serialize_unsupported(const char *message) {
    hi_json_str_result result;
    hi_json_serialize_unsupported_ptr(&result.is_err, &result.text, &result.error,
                                      &result.path, &result.position, &result.has_position,
                                      message);
    return result;
}

/* 兼容旧接口：Json.stringify → 紧凑文本的 hi_str_result。 */
hi_str_result hi_json_stringify_text(hi_json *value) {
    hi_str_result result;
    const char *path = "";
    hi_int position = 0;
    int has_position = 0;
    hi_json_serialize_ptr(value, 0, &result.is_err, &result.value, &result.error,
                          &path, &position, &has_position);
    return result;
}

hi_slist hi_regex_find_all_text(hi_regex *regex, const char *text) {
    hi_slist list;
    hi_regex_find_all_ptr(regex, text, &list.len, &list.items);
    return list;
}
