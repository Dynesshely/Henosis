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
#include <math.h>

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
    /* 0 = 正则句柄（rt_regex_free），1 = JSON 树（rt_json_free），
     * 2 = 裸 malloc（记录实例 / hi_json_error / 字段字符串，直接 free）。 */
    int kind;
} hi_native_handle;

static hi_native_handle *hi_native_handles = NULL;
static size_t hi_native_len = 0;
static size_t hi_native_capacity = 0;
static int hi_native_atexit_registered = 0;

static void hi_native_free_entry(hi_native_handle *entry) {
    if (entry->kind == 1) {
        rt_json_free(entry->pointer);
    } else if (entry->kind == 2) {
        free(entry->pointer);
    } else {
        rt_regex_free(entry->pointer);
    }
}

static void hi_native_release_all(void) {
    while (hi_native_len > 0) {
        hi_native_len--;
        hi_native_free_entry(&hi_native_handles[hi_native_len]);
    }
}

static void hi_native_track(void *pointer, int kind) {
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
    hi_native_handles[hi_native_len].kind = kind;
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
        hi_native_free_entry(&hi_native_handles[hi_native_len]);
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

/* print(Json 值) / 字符串插值里的 Json 段：与解释器 Value::Display 一致。
 *
 * 空指针 = `Json?` 的缺席（at 没命中，见 hi_json_at_text）。
 * Json.Constants.Null 是**真实节点**（非空指针），打印同样得到 null——
 * 两种值在解释器里都印 null（Value::Null 与 Value::Json(Json::Null)），
 * 这里也保持同一个文本，只是判空 / ?? 的结论不同。 */
void hi_print_json_value(hi_json *value) {
    if (value == NULL) {
        fputs("null", stdout);
        return;
    }
    char *text = hi_json_to_text(value, 1);
    if (text) {
        fputs(text, stdout);
        free(text);
    }
}

/* 插值需要一个 const char*：与解释器的按调用分配同一策略（见遗留风险）。
 * 缺席（空指针）在解释器里印 null，这里给同一段文本。 */
const char *hi_json_display_text(hi_json *value) {
    if (value == NULL) {
        return "null";
    }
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

/* ---- 带目标记录的 Json.parse ----
 *
 * 语义（与解释器 eval.rs 的 json_to_expected 逐字节一致）：树必须是对象，
 * 按记录的声明顺序逐字段取值；缺字段 / 类型不符 / null 不许可是 Err，
 * path 指向出错字段的 JSON Pointer，position 为 null。
 *
 * 两个后端都只负责"逐字段把值存进记录"，取值规则与错误文案全部在这里，
 * 避免 C 与 LLVM 各写一套。 */
typedef struct {
    const char *message;
    const char *path;
    hi_int position;
    int has_position;
} hi_json_error;

/* 原生句柄表登记一块裸 malloc 存储（记录实例 / 错误对象 / 字段字符串）。
 * 与 cbackend_runtime.c 的 hi_record_box（记录列表元素，不登记）分开命名。 */
void *hi_result_record_box(const void *source, size_t size) {
    void *block = calloc(1, size > 0 ? size : 1);
    if (!block) {
        hi_native_fail("内存分配失败");
    }
    if (source != NULL) {
        memcpy(block, source, size);
    }
    hi_native_track(block, 2);
    return block;
}

/* 造一个 hi_json_error：结构体与两段文本在同一次分配里，按块统一释放。 */
void *hi_json_error_new(const char *message, const char *path, hi_int position, int has_position) {
    const char *safe_message = message ? message : "";
    const char *safe_path = path ? path : "";
    size_t message_len = strlen(safe_message);
    size_t path_len = strlen(safe_path);
    size_t total = sizeof(hi_json_error) + message_len + 1 + path_len + 1;
    char *block = (char *)malloc(total);
    if (!block) {
        hi_native_fail("内存分配失败");
    }
    hi_json_error *error = (hi_json_error *)block;
    char *message_copy = block + sizeof(hi_json_error);
    char *path_copy = message_copy + message_len + 1;
    memcpy(message_copy, safe_message, message_len + 1);
    memcpy(path_copy, safe_path, path_len + 1);
    error->message = message_copy;
    error->path = path_copy;
    error->position = position;
    error->has_position = has_position;
    hi_native_track(block, 2);
    return block;
}

static const char *hi_json_kind_name(int kind) {
    switch (kind) {
        case 1: return "null";
        case 2: return "布尔值";
        case 3: return "数字";
        case 4: return "字符串";
        case 5: return "数组";
        case 6: return "对象";
        default: return "未知";
    }
}

/* JSON Pointer 的一段（字段名是标识符，转义规则仍按 RFC 6901 保守实现）。 */
static const char *hi_json_field_path(const char *name) {
    char *slot = hi_native_err_slot();
    size_t pos = 1;
    slot[0] = '/';
    for (const char *cursor = name; *cursor && pos < 250; cursor++) {
        if (*cursor == '~') {
            slot[pos++] = '~';
            slot[pos++] = '0';
        } else if (*cursor == '/') {
            slot[pos++] = '~';
            slot[pos++] = '1';
        } else {
            slot[pos++] = *cursor;
        }
    }
    slot[pos] = '\0';
    return slot;
}

static const char *hi_json_missing_message(const char *name) {
    char *slot = hi_native_err_slot();
    snprintf(slot, 256, "缺少字段 %s", name);
    return slot;
}

static const char *hi_json_mismatch_message(const char *want, int kind) {
    char *slot = hi_native_err_slot();
    snprintf(slot, 256, "期望%s，实际是%s", want, hi_json_kind_name(kind));
    return slot;
}

/* 定位字段：1 = 成功（*child 可能为 NULL，表示字段缺失）；
 * 0 = 出错（*message / *path 已写入）。child 是 rt_json_at 的新句柄，用完要 rt_json_free。 */
static int hi_json_field_lookup(hi_json *tree, const char *name, void **child,
                                const char **message, const char **path) {
    int kind = (int)rt_json_kind((void *)tree);
    if (kind != 6) {
        *message = hi_json_mismatch_message("对象", kind);
        *path = hi_native_err_slot();
        return 0;
    }
    size_t name_len = strlen(name);
    char pointer[512];
    if (name_len + 2 > sizeof(pointer)) {
        hi_native_fail("字段名过长");
    }
    pointer[0] = '/';
    memcpy(pointer + 1, name, name_len + 1);
    *child = rt_json_at((void *)tree, (const uint8_t *)pointer, name_len + 1);
    return 1;
}

/* 缺字段 / null 的公共处理：可空字段写零值并成功，否则报错。 */
static int hi_json_field_missing(const char *name, int nullable, const char **message,
                                 const char **path) {
    if (nullable) {
        return 1;
    }
    *message = hi_json_missing_message(name);
    *path = hi_json_field_path(name);
    return 0;
}

int hi_json_field_int(hi_json *tree, const char *name, int nullable, hi_int *out,
                      const char **message, const char **path) {
    void *child = NULL;
    if (!hi_json_field_lookup(tree, name, &child, message, path)) {
        return 0;
    }
    if (child == NULL) {
        *out = 0;
        return hi_json_field_missing(name, nullable, message, path);
    }
    int kind = (int)rt_json_kind(child);
    if (kind == 1 && nullable) {
        rt_json_free(child);
        *out = 0;
        return 1;
    }
    if (kind != 3) {
        *message = hi_json_mismatch_message("整数", kind);
        *path = hi_json_field_path(name);
        rt_json_free(child);
        return 0;
    }
    double number = rt_json_float_value(child);
    rt_json_free(child);
    if (!(number == number) || number != floor(number) || fabs(number) >= 9e15) {
        *message = hi_json_mismatch_message("整数", 3);
        *path = hi_json_field_path(name);
        return 0;
    }
    *out = (hi_int)number;
    return 1;
}

int hi_json_field_float(hi_json *tree, const char *name, int nullable, double *out,
                        const char **message, const char **path) {
    void *child = NULL;
    if (!hi_json_field_lookup(tree, name, &child, message, path)) {
        return 0;
    }
    if (child == NULL) {
        *out = 0.0;
        return hi_json_field_missing(name, nullable, message, path);
    }
    int kind = (int)rt_json_kind(child);
    if (kind == 1 && nullable) {
        rt_json_free(child);
        *out = 0.0;
        return 1;
    }
    if (kind != 3) {
        *message = hi_json_mismatch_message("数字", kind);
        *path = hi_json_field_path(name);
        rt_json_free(child);
        return 0;
    }
    *out = rt_json_float_value(child);
    rt_json_free(child);
    return 1;
}

int hi_json_field_bool(hi_json *tree, const char *name, int nullable, int *out,
                       const char **message, const char **path) {
    void *child = NULL;
    if (!hi_json_field_lookup(tree, name, &child, message, path)) {
        return 0;
    }
    if (child == NULL) {
        *out = 0;
        return hi_json_field_missing(name, nullable, message, path);
    }
    int kind = (int)rt_json_kind(child);
    if (kind == 1 && nullable) {
        rt_json_free(child);
        *out = 0;
        return 1;
    }
    if (kind != 2) {
        *message = hi_json_mismatch_message("布尔值", kind);
        *path = hi_json_field_path(name);
        rt_json_free(child);
        return 0;
    }
    *out = rt_json_bool_value(child) != 0;
    rt_json_free(child);
    return 1;
}

int hi_json_field_string(hi_json *tree, const char *name, int nullable, const char **out,
                         const char **message, const char **path) {
    void *child = NULL;
    if (!hi_json_field_lookup(tree, name, &child, message, path)) {
        return 0;
    }
    if (child == NULL) {
        *out = NULL;
        return hi_json_field_missing(name, nullable, message, path);
    }
    int kind = (int)rt_json_kind(child);
    if (kind == 1 && nullable) {
        rt_json_free(child);
        *out = NULL;
        return 1;
    }
    if (kind != 4) {
        *message = hi_json_mismatch_message("字符串", kind);
        *path = hi_json_field_path(name);
        rt_json_free(child);
        return 0;
    }
    int64_t needed = rt_json_str_value(child, NULL, 0);
    if (needed < 0) {
        rt_json_free(child);
        *message = hi_json_mismatch_message("字符串", 4);
        *path = hi_json_field_path(name);
        return 0;
    }
    char *buffer = (char *)malloc((size_t)needed + 1);
    if (!buffer) {
        hi_native_fail("内存分配失败");
    }
    if (rt_json_str_value(child, (uint8_t *)buffer, (size_t)needed + 1) < 0) {
        free(buffer);
        rt_json_free(child);
        *message = hi_json_mismatch_message("字符串", 4);
        *path = hi_json_field_path(name);
        return 0;
    }
    rt_json_free(child);
    hi_native_track(buffer, 2);
    *out = buffer;
    return 1;
}

/* ---- C 后端用的薄包装（结构体返回值只在 C 侧使用） ---- */

typedef struct {
    int is_err;
    hi_regex *value;
    const char *error;
} hi_regex_result;

/* print(Result<Regex, RegexError>)：Ok(<regex>) / Err(文案)。
 *
 * 载荷是**不透明指针**（`typedef struct hi_regex hi_regex;`），打印器不解引用它：
 * 语言层的 `Value::Regex` Display 是常量 `<regex>`（`value.rs:160`，分配序号
 * 已按 c962899 去掉），所以这里同样写死。Ok 侧仍判一次 value 是否为空——
 * NULL 只在构造失败时出现，而那时 is_err 已经是 1，判它只是为了不把
 * 「载荷凭空丢了」印成正常的 `Ok(<regex>)`。
 *
 * 字段拆开传参（0019）：结构体按值过 Windows x64 会换 ABI。 */
void hi_print_regex_result_fields(int is_err, hi_regex *value, const char *error) {
    if (is_err) {
        fputs("Err(", stdout);
        fputs(error ? error : "null", stdout);
        fputs(")", stdout);
        return;
    }
    if (!value) {
        fputs("null", stdout);
        return;
    }
    fputs("Ok(<regex>)", stdout);
}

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

/* hi_json_error 的定义在文件前部的「带目标记录的 Json.parse」一节：
 * 记录载荷的 Err 侧与 Json 树共用同一结构，不引入第二套错误表示。 */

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
