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
 *
 * **临时文本缓冲与 Header 的条目物化走运行边界 arena**（ADR 0040 P2 / issue #23）。
 * 正则的 findAll 结果数组与每个匹配串、replace 的结果串、Json 的 display /
 * serialize / indent / 字符串载荷文本，以及 Header 的 entries 指针数组（`with` /
 * `set` 的复制与 `getAll` 的结果）、堆上的条目记录与小写头名，都从
 * `hi_run_alloc` / `hi_run_calloc` 分配，由 `main` 末尾的 `hi_run_arena_release()`
 * （或 `atexit` 兜底）统一归还。这些指针是可自由复制的 `const char *` / 数组，
 * 运行时不掌握别名数量，**因此没有对应的 free**：arena 块交给 libc free 是堆损坏
 * （块头会被当成用户数据），不是「多释放一次」。
 * 句柄（Regex / Json / Url 的登记项、`hi_json_error`、记录实例）**不**走 arena，
 * 仍由 `hi_native_track` 登记。它们的归还点有两个：生成代码在 `main` 末尾、
 * `return` 之前发一次 `hi_native_release_all()`（与 arena 释放同一套占位 / 收尾
 * 判据），运行时的 `atexit` 兜底覆盖裸 `return` 与 `exit(1)` 这类提前退出。
 * **登记表自身也在这两处一起归还**，所以 opt-in 探针的 `live` 不再把句柄表算作
 * 「退出前未归还」。Header 没有句柄登记项，它只有上面那批条目物化缓冲。
 */
/* `offsetof`（`Header` 的条目字段偏移由生成侧传进来）需要它。 */
#include <stddef.h>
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
/* 记录 / Map / Json 元素的列表（`Header.entries` 是它）：元素是堆上的裸指针。
 *
 * **单独编译时必须自己定义**：C 后端把两份运行时拼成一个翻译单元，
 * `hi_rlist` 由 `cbackend_runtime.c` 给出；而 LLVM 路线是**分别编译再链接**，
 * 这里缺了就报 `unknown type name 'hi_rlist'`——实测 `class_construct_args`
 * 那批测试全挂在 `hi_header_get` 的形参上。 */
typedef struct {
    hi_int len;
    void **items;
} hi_rlist;
typedef struct {
    int is_err;
    const char *value;
    const char *error;
} hi_str_result;
#endif

/* `hi_print_*`：定义在 `cbackend_runtime.c`。C 后端把两份运行时拼成**一个**翻译单元，
 * 所以那边不需要声明；**LLVM 路线是分别编译再链接**（见 main.rs），这里必须给出原型，
 * 否则 `hi_print_url_value` 这类打印器在 LLVM 产物里过不了编译（ISO C99 禁隐式声明）。 */
void hi_print_str(const char *text);
void hi_print_int(hi_int value);
void hi_print_bool(int value);
/* Tls 的可空 roots 字段（hi_opt_tls 的运行时打印）要用它。 */
void hi_print_slist_fields(hi_int len, const char **items);
/* hi_url_equal 里的文本比较（定义在 cbackend_runtime.c）。 */
int hi_text_equal(const char *a, const char *b);
/* 运行边界 arena 的分配入口（定义在 `cbackend_runtime.c`，见那里的「运行边界
 * arena」一节）。本文件的**临时文本缓冲**走它（见文件头），语义是「不单独释放、
 * 到程序结束统一归还」。与上面 `hi_print_*` 同一条理由必须在这里给原型：
 * LLVM 路线把两份运行时**分别编译**再链接，缺原型就是隐式声明（ISO C99 报错）。 */
void *hi_run_alloc(hi_int size);
/* 零初始化变体：Header 的条目记录（`hi_header_make_entry`）用。同一 arena、
 * 同一条「失败即退出」的契约；单独编译时同样需要原型。 */
void *hi_run_calloc(hi_int count, hi_int size);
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

/* ---- Url 的 ABI 入口（henosis-rt 的 rt_url_*，见 crates/henosis-rt/src/lib.rs）----
 * 句柄的全部语义（RFC 3986）在 Rust 侧；这里只做指针适配。 */
extern int32_t rt_url_parse(const uint8_t *text, size_t n, void **out, char *err, size_t err_cap);
extern int32_t rt_url_join(void *base, const uint8_t *reference, size_t n, void **out, char *err, size_t err_cap);
extern void rt_url_free(void *value);
extern int64_t rt_url_str_field(void *value, int32_t field, uint8_t *buf, size_t cap);
extern int32_t rt_url_int_field(void *value, int32_t field, int64_t *out);
extern int64_t rt_url_to_text(void *value, uint8_t *buf, size_t cap);
/* 字段名 → 字段编号；表的唯一来源是 Rust 的 `henosis::net::URL_FIELDS`。 */
extern int32_t rt_url_field_index(const uint8_t *name, size_t n);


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
 * 登记表让作用域结束（hi_native_release）与运行边界（main 末尾 / atexit）都能归还，
 * 循环里解析 JSON 不会每轮都涨。
 *
 * 运行边界的两个调用点（`main` 末尾发射的 `hi_native_release_all()` 与 `atexit`
 * 兜底）走同一个函数：它先逐个释放已登记句柄，再把登记表自身归还，最后把
 * 指针 / 长度 / 容量全部清零。因此第二次调用是空转，不会 double free。
 */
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

/* **不能是 `static`**：LLVM 路线把本文件单独编译，生成的 IR 用
 * `call void @hi_native_release_all()` 调它——静态函数没有外部链接，
 * 链接期就是 undefined symbol。C 路线把本文件内嵌进同一个 TU，不受影响。 */
void hi_native_release_all(void) {
    while (hi_native_len > 0) {
        hi_native_len--;
        hi_native_free_entry(&hi_native_handles[hi_native_len]);
    }
    /* 登记表自身也是「退出前未归还」的一块：句柄清空后没有任何东西再引用它，
     * 整块归还。指针与容量一起归零——下一次 `hi_native_track` 会按首次登记
     * 重新 `realloc(NULL, …)`，语义与初建完全相同；重复调用（`main` 末尾
     * 一次 + `atexit` 一次）因此是空转，不是 double free。 */
    if (hi_native_handles != NULL) {
        free(hi_native_handles);
        hi_native_handles = NULL;
    }
    hi_native_capacity = 0;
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

/* findAll：结果数组与每个匹配串都从运行边界 arena 分配（见文件头）。
 *
 * 为什么不能改成"用完就 free"：返回值是**可自由复制的** `const char **` / `const char *`
 * （打印、插值、装进列表都不经过任何计数点），运行时不掌握别名数量；在任一调用点
 * free 都会让另一个别名读到已释放的块。它们的有效范围本来就是"到程序结束"，所以
 * 归还点只能是运行边界。**这里没有也不再需要对应的 free。** */
void hi_regex_find_all_ptr(hi_regex *regex, const char *text, hi_int *len, const char ***items) {
    size_t length = strlen(text);
    int64_t count = rt_regex_find_count((void *)regex, (const uint8_t *)text, length);
    if (count < 0) {
        hi_native_fail("正则表达式无效");
    }
    const char **out = (const char **)hi_run_alloc(
        (hi_int)(sizeof(const char *) * (size_t)(count > 0 ? count : 1)));
    if (!out) {
        hi_native_fail("内存分配失败");
    }
    for (int64_t index = 0; index < count; index++) {
        int64_t needed = rt_regex_find_at((void *)regex, (const uint8_t *)text, length, (uint64_t)index, NULL, 0);
        if (needed < 0) {
            hi_native_fail("正则匹配失败");
        }
        char *buffer = (char *)hi_run_alloc((hi_int)((size_t)needed + 1));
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
    /* 结果串同样是**可逃逸**的返回值（可以赋值、返回、再传给别的调用）：走运行边界
     * arena，由 `main` 末尾 / `atexit` 归还，不掉在任何一个调用点上 free。 */
    char *buffer = (char *)hi_run_alloc((hi_int)((size_t)needed + 1));
    if (!buffer) {
        hi_native_fail("内存分配失败");
    }
    if (rt_regex_replace((void *)regex, (const uint8_t *)text, length,
                         (const uint8_t *)with, with_length, (uint8_t *)buffer, (size_t)needed + 1) < 0) {
        /* arena 块不能单独 free（块头会被当成用户数据）：直接失败退出，
         * `atexit` 的 arena 兜底会把这一块一并归还。 */
        hi_native_fail("正则替换失败");
    }
    return buffer;
}

/* ---- JSON ---- */

/* 两次调用协议：先问长度再从运行边界 arena 分配写入（见文件头的「临时文本缓冲」）。
 *
 * **调用方不再 free**：这些文本是渲染结果，会交给打印器 / 插值 / `Result` 载荷，
 * 生命周期到程序结束。失败时返回 NULL（块留在 arena 里，随边界一起归还）。 */
static char *hi_json_to_text(hi_json *value, int display) {
    int64_t needed = display ? rt_json_display((void *)value, NULL, 0)
                             : rt_json_stringify((void *)value, NULL, 0);
    if (needed < 0) {
        return NULL;
    }
    char *buffer = (char *)hi_run_alloc((hi_int)((size_t)needed + 1));
    if (!buffer) {
        hi_native_fail("内存分配失败");
    }
    int64_t written = display ? rt_json_display((void *)value, (uint8_t *)buffer, (size_t)needed + 1)
                              : rt_json_stringify((void *)value, (uint8_t *)buffer, (size_t)needed + 1);
    if (written < 0) {
        return NULL;
    }
    return buffer;
}

static char *hi_json_to_text_indent(hi_json *value, hi_int indent) {
    int64_t needed = rt_json_stringify_indent((void *)value, (int64_t)indent, NULL, 0);
    if (needed < 0) {
        return NULL;
    }
    char *buffer = (char *)hi_run_alloc((hi_int)((size_t)needed + 1));
    if (!buffer) {
        hi_native_fail("内存分配失败");
    }
    if (rt_json_stringify_indent((void *)value, (int64_t)indent, (uint8_t *)buffer, (size_t)needed + 1) < 0) {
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
    }
}

/* 插值需要一个 const char*：与解释器的按调用分配同一策略，只是分配器换成运行边界
 * arena（见文件头）——返回的文本在程序结束前一直有效，不需要调用方释放。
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

/* JsonString(s) 的载荷：两次调用协议。文本来自运行边界 arena（见文件头），
 * 绑定值的生命周期本来就是到程序结束，不需要调用方释放。 */
const char *hi_json_str_text(hi_json *value) {
    int64_t needed = rt_json_str_value((void *)value, NULL, 0);
    if (needed < 0) {
        return "";
    }
    char *buffer = (char *)hi_run_alloc((hi_int)((size_t)needed + 1));
    if (!buffer) {
        hi_native_fail("内存分配失败");
    }
    if (rt_json_str_value((void *)value, (uint8_t *)buffer, (size_t)needed + 1) < 0) {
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

/* ---- Url ----
 *
 * `Url` 在语言层是**内建记录**（0030 D3.1），不是用户写的 `record`，所以它没有
 * MIR 布局。这里按 `hi_json` 那一族的做法给它一个**不透明句柄**：两个后端都只
 * 持有 `hi_url *`，内存布局只由本文件决定。
 *
 * 句柄里是**已经物化好的 C 字符串**，不是 `rt_url_*` 的裸句柄，理由是可读性：
 * `rt_url_str_field` 是「两次调用 + 调用方缓冲区」协议，一次表达式拿不到值；
 * 而 `.path` / `.host` 在语言层就是**普通字段读**，必须一次求值。
 * 物化手法与 `hi_json_error_new` 相同：结构体 + 全部文本一次 malloc，
 * 整块登记进 `hi_native_track`（kind 2），整块释放。
 *
 * **`Option` 字段的编码**（底层硬要求：无歧义、不与空串混淆）：
 *
 * - 文本字段存 `const char *`：**`NULL` 表示缺席**，非 NULL 表示有值；
 * - 整数字段存 `int has_port` + `hi_int port` 一对（与 `hi_opt_int` 逐字段同构）。
 *
 * 空串是**合法的有值**——`http://a.com/x?` 的 query 是 `Some("")`，它的指针非
 * NULL，二进制上与 `NULL`（缺席）不同。这正是 `rt_url_str_field` 用 `-1` / `0`
 * 区分的那种差别，物化之后仍然保持。**绝不把 None 编码成空串**：那会让
 * `u.query == null` 与 `u.query == ""` 撞成同一个值。
 */
typedef struct hi_url hi_url;

struct hi_url {
    const char *scheme;
    const char *userinfo;
    const char *host;
    int has_port;
    hi_int port;
    const char *path;
    const char *query;
    const char *fragment;
    /* `to_text()` 的物化结果（`Url` 的文本形式）；只在真要打印整条 URL 时用。 */
    const char *text;
};

typedef struct {
    const char *kind;
    const char *url;
    int has_status;
    hi_int status;
    const char *detail;
} hi_net_error;

typedef struct {
    int is_err;
    hi_url *value;
    hi_net_error *error;
} hi_url_result;


/* 字段名 → 字段编号：包一层 `rt_url_field_index`（唯一的表在 Rust 侧）。 */
static int32_t hi_url_field_by_name(const char *name) {
    return rt_url_field_index((const uint8_t *)name, strlen(name));
}

/* `Url` 的字段表一共有七项（见 `henosis::net::URL_FIELDS`）。 */
#define HI_URL_FIELD_COUNT 7

static char *hi_url_copy_field(void *raw, int32_t field) {
    int64_t needed = rt_url_str_field(raw, field, NULL, 0);
    if (needed < 0) {
        /* -1 = 这个字段缺席（None）。与「空串」是两种值，所以这里必须回 NULL，
         * 不能 malloc 一个空串——那就是本任务要消灭的歧义编码。 */
        return NULL;
    }
    char *buffer = (char *)malloc((size_t)needed + 1);
    if (!buffer) {
        hi_native_fail("内存分配失败");
    }
    if (rt_url_str_field(raw, field, (uint8_t *)buffer, (size_t)needed + 1) < 0) {
        free(buffer);
        return NULL;
    }
    return buffer;
}

/* 把 `rt_url_*` 的裸句柄物化成 `hi_url`（登记进句柄表并接管所有权）。 */
static hi_url *hi_url_take(void *raw) {
    if (raw == NULL) {
        return NULL;
    }
    int32_t port_field = hi_url_field_by_name("port");
    int32_t fields[HI_URL_FIELD_COUNT];
    fields[0] = hi_url_field_by_name("scheme");
    fields[1] = hi_url_field_by_name("userinfo");
    fields[2] = hi_url_field_by_name("host");
    fields[3] = port_field;
    fields[4] = hi_url_field_by_name("path");
    fields[5] = hi_url_field_by_name("query");
    fields[6] = hi_url_field_by_name("fragment");
    char *texts[HI_URL_FIELD_COUNT] = {NULL, NULL, NULL, NULL, NULL, NULL, NULL};
    for (int index = 0; index < HI_URL_FIELD_COUNT; index++) {
        if (index == 3) {
            continue; /* port 是整数字段，下面单独取 */
        }
        texts[index] = hi_url_copy_field(raw, fields[index]);
    }
    hi_int port = 0;
    int has_port = rt_url_int_field(raw, port_field, (int64_t *)&port) != 0;
    int64_t text_needed = rt_url_to_text(raw, NULL, 0);
    char *whole = NULL;
    if (text_needed >= 0) {
        whole = (char *)malloc((size_t)text_needed + 1);
        if (!whole) {
            hi_native_fail("内存分配失败");
        }
        if (rt_url_to_text(raw, (uint8_t *)whole, (size_t)text_needed + 1) < 0) {
            free(whole);
            whole = NULL;
        }
    }
    /* 裸句柄用完即还：物化之后它没有任何用处，留着就是泄漏。 */
    rt_url_free(raw);
    size_t lengths[HI_URL_FIELD_COUNT] = {0, 0, 0, 0, 0, 0, 0};
    size_t total = 0;
    for (int index = 0; index < HI_URL_FIELD_COUNT; index++) {
        lengths[index] = texts[index] ? strlen(texts[index]) + 1 : 0;
        total += lengths[index];
    }
    size_t whole_len = whole ? strlen(whole) + 1 : 0;
    /* 一次分配：结构体 + 六段文本 + 整条 URL 文本。释放时整块归还（kind 2）。 */
    char *block = (char *)malloc(sizeof(struct hi_url) + total + whole_len);
    if (!block) {
        hi_native_fail("内存分配失败");
    }
    struct hi_url *url = (struct hi_url *)block;
    char *cursor = block + sizeof(struct hi_url);
    const char *sources[HI_URL_FIELD_COUNT] = {
        texts[0], texts[1], texts[2], NULL, texts[4], texts[5], texts[6]
    };
    const char **slots[HI_URL_FIELD_COUNT] = {
        &url->scheme, &url->userinfo, &url->host, NULL, &url->path,
        &url->query, &url->fragment
    };
    for (int index = 0; index < HI_URL_FIELD_COUNT; index++) {
        if (slots[index] == NULL) {
            continue;
        }
        if (sources[index] == NULL) {
            *slots[index] = NULL;
            continue;
        }
        memcpy(cursor, sources[index], lengths[index]);
        *slots[index] = cursor;
        cursor += lengths[index];
        free((void *)sources[index]);
    }
    url->has_port = has_port;
    url->port = port;
    if (whole == NULL) {
        url->text = NULL;
    } else {
        memcpy(cursor, whole, whole_len);
        url->text = cursor;
        free(whole);
    }
    hi_native_track(block, 2);
    return url;
}

const char *hi_url_str_field(hi_url *value, int32_t field) {
    if (value == NULL) {
        return NULL;
    }
    if (field == hi_url_field_by_name("scheme")) return value->scheme;
    if (field == hi_url_field_by_name("userinfo")) return value->userinfo;
    if (field == hi_url_field_by_name("host")) return value->host;
    if (field == hi_url_field_by_name("path")) return value->path;
    if (field == hi_url_field_by_name("query")) return value->query;
    if (field == hi_url_field_by_name("fragment")) return value->fragment;
    return NULL;
}

int32_t hi_url_int_field_value(hi_url *value, int32_t field, hi_int *out) {
    if (value == NULL || out == NULL) {
        return 0;
    }
    if (field != hi_url_field_by_name("port")) {
        return 0;
    }
    if (!value->has_port) {
        return 0;
    }
    *out = value->port;
    return 1;
}

const char *hi_url_text(hi_url *value) {
    if (value == NULL || value->text == NULL) {
        return "";
    }
    return value->text;
}

/* `Url.parse` / `Url.join` 的失败壳：与解释器 `net_error(...)` 逐字段同构
 * （kind / url / status / detail），整块登记、整块释放。 */
static hi_net_error *hi_net_error_new(const char *kind, const char *url, int has_status,
                                      hi_int status, const char *detail) {
    const char *safe_kind = kind ? kind : "";
    const char *safe_url = url ? url : "";
    const char *safe_detail = detail ? detail : "";
    size_t kind_len = strlen(safe_kind) + 1;
    size_t url_len = strlen(safe_url) + 1;
    size_t detail_len = strlen(safe_detail) + 1;
    char *block = (char *)malloc(sizeof(hi_net_error) + kind_len + url_len + detail_len);
    if (!block) {
        hi_native_fail("内存分配失败");
    }
    hi_net_error *error = (hi_net_error *)block;
    char *cursor = block + sizeof(hi_net_error);
    memcpy(cursor, safe_kind, kind_len);
    error->kind = cursor;
    cursor += kind_len;
    memcpy(cursor, safe_url, url_len);
    error->url = cursor;
    cursor += url_len;
    memcpy(cursor, safe_detail, detail_len);
    error->detail = cursor;
    error->has_status = has_status;
    error->status = status;
    hi_native_track(block, 2);
    return error;
}

hi_url_result hi_url_parse_text(const char *text) {
    hi_url_result result;
    char *slot = hi_native_err_slot();
    void *raw = NULL;
    if (!rt_url_parse((const uint8_t *)text, strlen(text), &raw, slot, 256)) {
        result.is_err = 1;
        result.value = NULL;
        result.error = hi_net_error_new("protocol", text, 0, 0, slot);
        return result;
    }
    result.is_err = 0;
    result.value = hi_url_take(raw);
    result.error = NULL;
    return result;
}

hi_url_result hi_url_join_text(hi_url *base, const char *reference) {
    hi_url_result result;
    char *slot = hi_native_err_slot();
    void *raw = NULL;
    if (!rt_url_join((void *)base, (const uint8_t *)reference, strlen(reference), &raw, slot, 256)) {
        result.is_err = 1;
        result.value = NULL;
        /* 与解释器同一口径：`url` 是 base 的文本形式。 */
        result.error = hi_net_error_new("protocol", hi_url_text(base), 0, 0, slot);
        return result;
    }
    result.is_err = 0;
    result.value = hi_url_take(raw);
    result.error = NULL;
    return result;
}

/* `print(Result<Url, NetError>)`：与解释器 `Value::Display` 逐字节一致——
 * `Ok(Url { scheme: …, … })` / `Err(NetError { kind: …, … })`。 */
void hi_print_url_result_fields(int is_err, hi_url *value, const hi_net_error *error) {
    if (is_err) {
        hi_print_str("Err(NetError { kind: ");
        hi_print_str(error ? error->kind : "null");
        hi_print_str(", url: ");
        hi_print_str(error ? error->url : "null");
        hi_print_str(", status: ");
        if (error && error->has_status) {
            hi_print_int(error->status);
        } else {
            hi_print_str("null");
        }
        hi_print_str(", detail: ");
        hi_print_str(error ? error->detail : "null");
        hi_print_str(" })");
        return;
    }
    hi_print_str("Ok(Url { scheme: ");
    hi_print_str(value ? value->scheme : "null");
    hi_print_str(", userinfo: ");
    hi_print_str(value && value->userinfo ? value->userinfo : "null");
    hi_print_str(", host: ");
    hi_print_str(value ? value->host : "null");
    hi_print_str(", port: ");
    if (value && value->has_port) {
        hi_print_int(value->port);
    } else {
        hi_print_str("null");
    }
    hi_print_str(", path: ");
    hi_print_str(value ? value->path : "null");
    hi_print_str(", query: ");
    hi_print_str(value && value->query ? value->query : "null");
    hi_print_str(", fragment: ");
    hi_print_str(value && value->fragment ? value->fragment : "null");
    hi_print_str(" })");
}

/* `Text` 位置上取一个 `Url` 字段：**缺席印 `null`**（与解释器 `Value::Display`
 * 对 `Value::Null` 的写法一致），有值才印载荷——与 `hi_print_opt_str` 同一条口径。 */
void hi_print_url_str_field(hi_url *value, int32_t field) {
    const char *text = hi_url_str_field(value, field);
    if (text == NULL) {
        hi_print_str("null");
        return;
    }
    hi_print_str(text);
}

/* `Integer?` 位置上的 `port`：缺席印 `null`。 */
void hi_print_url_port_field(hi_url *value) {
    hi_int number = 0;
    if (value == NULL || !hi_url_int_field_value(value, hi_url_field_by_name("port"), &number)) {
        hi_print_str("null");
        return;
    }
    hi_print_int(number);
}

/* `Option<Text>` 字段的**出参**形态（`_ptr` 版）：跨 ABI 一律拆成标量出参，
 * 与 `hi_parse_int_opt_ptr` / `hi_list_get_ptr` 一族同一条理由（0019：结构体返回值在
 * Windows x64 上不可靠）。`has` 的判据是**指针是否为 NULL**，不是字符串是否为空。 */
void hi_url_str_field_optional_ptr(hi_url *value, int32_t field, int32_t *has, const char **out) {
    const char *text = hi_url_str_field(value, field);
    *out = text;
    *has = text != NULL;
}

/* `Option<Integer>`（port）的出参形态。 */
void hi_url_port_field_optional_ptr(hi_url *value, int32_t *has, hi_int *out) {
    hi_int number = 0;
    int32_t found = 0;
    if (value != NULL) {
        found = hi_url_int_field_value(value, hi_url_field_by_name("port"), &number);
    }
    *out = found ? number : 0;
    *has = found;
}

/* `Err(e)` 位置上把错误当成值打印：与解释器 `Value::Display` 逐字节一致
 * （`NetError { kind: …, url: …, status: …, detail: … }`）。 */
/* `NetError(...)` 字面构造（0030 D2 / #27 q1）。走既有 `hi_net_error *` 句柄：
 * 字符串字段**借用**调用方指针（字面量 / 池化文本不会在打印前失效），
 * NULL 就是解释器的 null。整块登记（kind 2）在作用域结束 / 退出时 free。 */
hi_net_error *hi_net_error_construct(const char *kind, const char *url, int has_status,
                                     hi_int status, const char *detail) {
    hi_net_error *error = (hi_net_error *)malloc(sizeof(hi_net_error));
    if (!error) {
        hi_native_fail("内存分配失败");
    }
    error->kind = kind;
    error->url = url;
    error->has_status = has_status != 0;
    error->status = status;
    error->detail = detail;
    hi_native_track(error, 2);
    return error;
}

void hi_print_net_error(const hi_net_error *error) {
    hi_print_str("NetError { kind: ");
    hi_print_str(error ? error->kind : "null");
    hi_print_str(", url: ");
    hi_print_str(error ? error->url : "null");
    hi_print_str(", status: ");
    if (error && error->has_status) {
        hi_print_int(error->status);
    } else {
        hi_print_str("null");
    }
    hi_print_str(", detail: ");
    hi_print_str(error ? error->detail : "null");
    hi_print_str(" }");
}

/* `e.message()`：解释器 `NetError.message` 返回 `detail`（0030 D2）。 */
const char *hi_net_error_message(const hi_net_error *error) {
    return error ? error->detail : "";
}

/* `NetError == NetError`：解释器的记录结构相等（逐 kind / url / status / detail）。
 * 直接比 `hi_net_error*` 指针会把两个内容相同的构造结果静默判成 false。 */
int hi_net_error_equal(const hi_net_error *a, const hi_net_error *b) {
    if (a == b) {
        return 1;
    }
    if (!a || !b) {
        return 0;
    }
    if (!hi_text_equal(a->kind, b->kind)) {
        return 0;
    }
    if (!hi_text_equal(a->url, b->url)) {
        return 0;
    }
    if (a->has_status != b->has_status) {
        return 0;
    }
    if (a->has_status && a->status != b->status) {
        return 0;
    }
    if (!hi_text_equal(a->detail, b->detail)) {
        return 0;
    }
    return 1;
}

/* `e.kind` / `e.url` / `e.detail`（`NetError` 的三个 `Text` 字段）。
 *
 * **LLVM 侧此前只 declare、没有实现**：`ir_to_llvm.rs` 发了
 * `declare i8* @hi_net_error_str_field(%hi_net_error*, i8*)`，链接时
 * `undefined reference`——而 C 侧走的是另一条路（`hi_print_net_error` / 直接读字段），
 * 所以这个问题只在「`Err(e)` 分支里读 `e.kind`」时暴露。
 *
 * 形状与 `hi_url_str_field` 一致：字段名进来、字符串出去，未知字段返回 NULL
 * （调用方按「缺失」处理，不静默给 `kind` 冒充）。 */
const char *hi_net_error_str_field(const hi_net_error *error, const char *field) {
    if (!error || !field) {
        return NULL;
    }
    if (strcmp(field, "kind") == 0) {
        return error->kind;
    }
    if (strcmp(field, "url") == 0) {
        return error->url;
    }
    if (strcmp(field, "detail") == 0) {
        return error->detail;
    }
    return NULL;
}

/* `e.status`（`Integer?`）：与 `hi_url_str_field_optional_ptr` 同一形状——
 * 有值写 1 + 载荷，缺失写 0 且**不写** `out`（缺失绝不与 0 混淆）。 */
void hi_net_error_status_optional_ptr(const hi_net_error *error, int32_t *has, hi_int *out) {
    if (error && error->has_status) {
        *has = 1;
        *out = error->status;
    } else {
        *has = 0;
    }
}

/* LLVM 侧要的是「`has` 用返回值表达」的形态：跨 ABI 的 out 参数越多越容易出错，
 * 而「有没有值」本来就适合用返回值表达（与 `rt_url_int_field` 同一条）。
 *
 * 两个入口**不能合并**：C 后端已经按 `*_optional_ptr` 那组出参形状生成了代码，
 * 改它要动 C 侧的 `hi_opt_int` 构造语句。所以两套都留着，
 * 各自与自己的后端对应——底层的风格统一是次要的，正确性与明确性优先。 */
int32_t hi_net_error_status_field(const hi_net_error *error, hi_int *out) {
    if (!error || !error->has_status) {
        return 0;
    }
    if (out) {
        *out = error->status;
    }
    return 1;
}

/* 条目字段的取值函数定义在下面的「Header 的条目操作」一节（`static`）；
 * 打印器在它之前，先给原型。 */
static const char *hi_header_entry_name(const void *entry, hi_int name_off);
static const char *hi_header_entry_value(const void *entry, hi_int value_off);

/* ---- Header / HeaderEntry 的打印器 ----
 *
 * 与解释器 `Value::Display` 逐字节一致（`net.rs` 的 `to_value` 形状）：
 *   `Header { entries: [] }`
 *   `HeaderEntry { name: x, value: 1 }`
 *
 * 字段偏移同样由生成侧传（运行时看不到产物里的 typedef）。 */
/* `hi_print_rlist_fields` 定义在 `cbackend_runtime.c`：C 后端同一个翻译单元，
 * LLVM 路线分别编译 —— 这里必须给原型（与 `hi_print_str` 那批同一处理由）。 */
void hi_print_rlist_fields(hi_int len, void **items, void (*print_one)(const void *));

/* **非 static**：LLVM 路线分别编译、按符号链接，`static` 在那边是 undefined reference。
 * C 后端同一个翻译单元里没有区别。 */
void hi_print_header_entry_fields(const void *entry, hi_int name_off, hi_int value_off) {
    hi_print_str("HeaderEntry { name: ");
    hi_print_str(hi_header_entry_name(entry, name_off));
    hi_print_str(", value: ");
    hi_print_str(hi_header_entry_value(entry, value_off));
    hi_print_str(" }");
}

/* `%hi_rlist` 的元素打印器要求 `void (i8*)*`，所以偏移要带进来——这用一个
 * 文件作用域的小结构承载当前这一次打印的偏移（打印是同步的，不存在重入）。
 * **不走全局可变状态之外的东西**：偏移只在 `hi_print_header` 调用期间有效。 */
static hi_int hi_header_print_name_off;
static hi_int hi_header_print_value_off;

static void hi_print_header_entry_cb(const void *entry) {
    hi_print_header_entry_fields(entry, hi_header_print_name_off, hi_header_print_value_off);
}

/* **参数是拆开的标量与指针，不是 `hi_rlist` 结构体**。
 *
 * LLVM 侧不能按值传结构体（0019：Windows x64 的跨 ABI 结构体传参不可靠），
 * 所以它发的是 `i64 len, i8** items` 两个标量。C 侧曾经按 `hi_rlist` 收，
 * 与 LLVM 的 `declare` 一对照就是**调用约定不匹配**——实测 `exit=0xC0000005`
 * （访问违例），stdout 一个字都没有。
 *
 * 底层的签名以**调用方最安全的形态**为准，风格统一是次要的。 */
void hi_print_header(hi_int len, void **items, hi_int name_off, hi_int value_off) {
    hi_print_str("Header { entries: ");
    hi_header_print_name_off = name_off;
    hi_header_print_value_off = value_off;
    hi_print_rlist_fields(len, items, hi_print_header_entry_cb);
    hi_print_str(" }");
}

/* 可空 Header / Tls 字段的打印（LLVM 侧把字段拆成标量后调这两个入口）。
 * 缺失印 `null`；命中时与 hi_print_Header / Tls 记录打印逐字节一致。 */
void hi_print_opt_header_fields(int has, hi_int len, void **items) {
    if (!has) {
        hi_print_str("null");
        return;
    }
    hi_print_header(len, items, 0, 8);
}

void hi_print_opt_tls_fields(int has, int verify_has, const char *verify,
                             int roots_has, hi_int roots_len, const char **roots_items,
                             int name_has, const char *server_name) {
    if (!has) {
        hi_print_str("null");
        return;
    }
    hi_print_str("Tls { verify: ");
    if (verify_has) {
        // hi_print_str 对 NULL 印 null（与解释器的 null 文本一致）。
        hi_print_str(verify);
    } else {
        hi_print_str("null");
    }
    hi_print_str(", roots: ");
    if (roots_has) {
        hi_print_slist_fields(roots_len, roots_items);
    } else {
        hi_print_str("null");
    }
    hi_print_str(", serverName: ");
    if (name_has) {
        hi_print_str(server_name);
    } else {
        hi_print_str("null");
    }
    hi_print_str(" }");
}

/* ---- Header 的条目操作（`get` / `getAll` / `with` / `set`）----
 *
 * `Header` 在 C 里是**生成的普通记录** `{ hi_rlist entries; }`，元素是
 * `HeaderEntry`（`{ const char *name; const char *value; }`）。运行时看不到那些
 * typedef（它们在产物里、本文件之后），所以这里**只吃裸的内存形状**：
 * 元素大小与两个字段的偏移由生成侧用 `sizeof` / `offsetof` 传进来。
 *
 * 为什么不把 `Header` 做成 opaque handle（像 `hi_url`）：那样每个字段读取都要
 * 走取值函数，而 `entries` 本身是个记录列表、已经能走既有的 `hi_rlist` 打印与
 * `hi_rlist_from` 构造。**底层的表示选最直接的，开发者侧的读法才不用变形。**
 *
 * 条目按 0030 D4.2 的语义：保序、保重复，名字存小写、查值大小写不敏感。 */

/* **条目物化走运行边界 arena**：entries 指针数组（`with` / `set` 的复制、
 * `getAll` 的结果）、堆上的 `HeaderEntry` 记录与小写头名，全部从 `hi_run_alloc` /
 * `hi_run_calloc` 分配。`Header` 是不可变值，这些指针会被复制 / 共享到任意作用域，
 * 运行时不掌握别名数量——按 ADR 0040 P2 的口径活到程序结束、由边界统一归还。
 * 它们**不**登记进 `hi_native_track`，所以也没有任何 `free` 路径（arena 块交给
 * libc free 是堆损坏）。 */

/* HTTP 头名的比较：**大小写不敏感**（`Content-Type` 与 `content-type` 是同一个头）。
 * 只做 ASCII 折叠——头名按 RFC 7230 是 ASCII token，非 ASCII 字节原样比。 */
static int hi_header_name_eq(const char *a, const char *b) {
    if (!a || !b) {
        return 0;
    }
    while (*a && *b) {
        unsigned char ca = (unsigned char)*a;
        unsigned char cb = (unsigned char)*b;
        if (ca >= 'A' && ca <= 'Z') {
            ca = (unsigned char)(ca - 'A' + 'a');
        }
        if (cb >= 'A' && cb <= 'Z') {
            cb = (unsigned char)(cb - 'A' + 'a');
        }
        if (ca != cb) {
            return 0;
        }
        a++;
        b++;
    }
    return *a == 0 && *b == 0;
}

/* 一条条目的名字 / 值指针（字段偏移由生成侧给）。 */
static const char *hi_header_entry_name(const void *entry, hi_int name_off) {
    return *(const char *const *)((const char *)entry + name_off);
}
static const char *hi_header_entry_value(const void *entry, hi_int value_off) {
    return *(const char *const *)((const char *)entry + value_off);
}

/* `h.get(name)`：第一条同名条目的值；没有则 NULL（语言层是 `Text?`）。 */
const char *hi_header_get(hi_rlist entries, hi_int name_off, hi_int value_off, const char *name) {
    for (hi_int i = 0; i < entries.len; i++) {
        const void *entry = entries.items[i];
        if (hi_header_name_eq(hi_header_entry_name(entry, name_off), name)) {
            return hi_header_entry_value(entry, value_off);
        }
    }
    return NULL;
}

/* `h.getAll(name)`：全部同名条目的值，**保序保重复**（重复头必须用它）。 */
hi_slist hi_header_get_all(hi_rlist entries, hi_int name_off, hi_int value_off, const char *name) {
    hi_slist out;
    out.len = 0;
    out.items = NULL;
    for (hi_int i = 0; i < entries.len; i++) {
        const void *entry = entries.items[i];
        if (hi_header_name_eq(hi_header_entry_name(entry, name_off), name)) {
            out.len++;
        }
    }
    if (out.len == 0) {
        return out;
    }
    out.items = (const char **)hi_run_alloc((hi_int)(sizeof(const char *) * (size_t)out.len));
    hi_int at = 0;
    for (hi_int i = 0; i < entries.len; i++) {
        const void *entry = entries.items[i];
        if (hi_header_name_eq(hi_header_entry_name(entry, name_off), name)) {
            out.items[at++] = hi_header_entry_value(entry, value_off);
        }
    }
    return out;
}

/* 复制一份条目指针数组（`Header` 是不可变的，旧条目指针可以直接共享）。 */
static void **hi_header_copy_items(hi_rlist entries, hi_int extra) {
    hi_int total = entries.len + extra;
    if (total == 0) {
        return NULL;
    }
    void **items = (void **)hi_run_alloc((hi_int)(sizeof(void *) * (size_t)total));
    for (hi_int i = 0; i < entries.len; i++) {
        items[i] = entries.items[i];
    }
    return items;
}

/* 头名归一：只折 ASCII A-Z，其余字节原样（与解释器 `to_ascii_lowercase` 一致）。
 * `with` / `set` 传进来的名字存成小写；直接构造 `HeaderEntry(...)` 不经过这里，
 * 保留调用者原样——那两条路的解释器语义本来就不同（0030 D4.2：只有 `with`/`set` 归一）。 */
static const char *hi_header_lower_name(const char *name) {
    if (!name) {
        return NULL;
    }
    size_t len = strlen(name);
    /* arena 分配失败会直接报错退出，所以这里没有 `malloc` 那种「退回原名」的分支
     * （那条分支从来不是语义的一部分：它只把 OOM 变成大小写不敏感的比较失效）。 */
    char *lower = (char *)hi_run_alloc((hi_int)(len + 1));
    for (size_t i = 0; i <= len; i++) {
        unsigned char c = (unsigned char)name[i];
        lower[i] = (char)((c >= 'A' && c <= 'Z') ? (c - 'A' + 'a') : c);
    }
    return lower;
}

/* 堆上的一条 `HeaderEntry`（`{ name, value }` 两次指针，偏移由生成侧给）。 */
static void *hi_header_make_entry(hi_int entry_size, hi_int name_off, hi_int value_off,
                                   const char *name, const char *value) {
    char *entry = (char *)hi_run_calloc(1, entry_size);
    *(const char **)(entry + name_off) = hi_header_lower_name(name);
    *(const char **)(entry + value_off) = value;
    return entry;
}

/* `h.with(name, value)`：**追加**一条（保留同名重复），返回新的 entries。 */
hi_rlist hi_header_with(hi_rlist entries, hi_int entry_size, hi_int name_off, hi_int value_off,
                        const char *name, const char *value) {
    hi_rlist out;
    out.items = hi_header_copy_items(entries, 1);
    out.items[entries.len] = hi_header_make_entry(entry_size, name_off, value_off, name, value);
    out.len = entries.len + 1;
    return out;
}

/* `h.set(name, value)`：**替换**全部同名条目（第一条给新值，其余同名丢掉）。 */
hi_rlist hi_header_set(hi_rlist entries, hi_int entry_size, hi_int name_off, hi_int value_off,
                       const char *name, const char *value) {
    hi_rlist out;
    out.items = hi_header_copy_items(entries, 1);
    out.len = 0;
    int replaced = 0;
    void *fresh = hi_header_make_entry(entry_size, name_off, value_off, name, value);
    for (hi_int i = 0; i < entries.len; i++) {
        void *entry = entries.items[i];
        if (hi_header_name_eq(hi_header_entry_name(entry, name_off), name)) {
            if (!replaced) {
                out.items[out.len++] = fresh;
                replaced = 1;
            }
            continue;
        }
        out.items[out.len++] = entry;
    }
    if (!replaced) {
        out.items[out.len++] = fresh;
    }
    return out;
}

/* ---- Header 的 `_ptr` 入口（LLVM 后端用）----
 *
 * 与 Url 那一节同一条理由（0019）：LLVM 侧不能按值传 / 返 `hi_rlist` 结构体，
 * 所以拆成标量 + 出参。**这些入口只喂 LLVM**；C 后端直接用上一节按值的那组。
 * 两套并存是**有意的**：底层的形状跟着各自调用方的 ABI 安全边界走，
 * 风格统一是次要的，正确性优先。 */

/* `h.get(name)` → `{ has, value }`（`%hi_opt_str` 的两个字段）。 */
void hi_header_get_ptr(hi_int len, void **items, hi_int name_off, hi_int value_off,
                       const char *name, int32_t *has, const char **out) {
    hi_rlist entries;
    entries.len = len;
    entries.items = items;
    const char *value = hi_header_get(entries, name_off, value_off, name);
    *has = value != NULL;
    *out = value;
}

/* `h.getAll(name)` → `hi_slist` 拆成两个出参。 */
void hi_header_get_all_ptr(hi_int len, void **items, hi_int name_off, hi_int value_off,
                           const char *name, hi_int *out_len, const char ***out_items) {
    hi_rlist entries;
    entries.len = len;
    entries.items = items;
    hi_slist values = hi_header_get_all(entries, name_off, value_off, name);
    *out_len = values.len;
    *out_items = values.items;
}

/* `h.with(name, value)` → 新的 `hi_rlist` 拆成两个出参。 */
void hi_header_with_ptr(hi_int len, void **items, hi_int entry_size, hi_int name_off,
                        hi_int value_off, const char *name, const char *value,
                        hi_int *out_len, void ***out_items) {
    hi_rlist entries;
    entries.len = len;
    entries.items = items;
    hi_rlist next = hi_header_with(entries, entry_size, name_off, value_off, name, value);
    *out_len = next.len;
    *out_items = next.items;
}

/* `h.set(name, value)`：同上。 */
void hi_header_set_ptr(hi_int len, void **items, hi_int entry_size, hi_int name_off,
                       hi_int value_off, const char *name, const char *value,
                       hi_int *out_len, void ***out_items) {
    hi_rlist entries;
    entries.len = len;
    entries.items = items;
    hi_rlist next = hi_header_set(entries, entry_size, name_off, value_off, name, value);
    *out_len = next.len;
    *out_items = next.items;
}

/* ---- Url 的 `_ptr` 入口（LLVM 后端用）----
 *
 * C 后端可以直接吃结构体返回值，LLVM 侧不行：跨 ABI 的结构体返回值在 Windows
 * x64 上不可靠（0019）。所以与 `hi_json_parse_ptr` / `hi_parse_int_opt_ptr` 一族同一形状，
 * 把 `hi_url_result` 拆成三个标量出参：is_err / 载荷 / 错误对象。 */
void hi_url_parse_ptr(const char *text, int32_t *is_err, hi_url **value, hi_net_error **error) {
    hi_url_result result = hi_url_parse_text(text);
    *is_err = result.is_err;
    *value = result.value;
    *error = result.error;
}

void hi_url_join_ptr(hi_url *base, const char *reference, int32_t *is_err, hi_url **value,
                     hi_net_error **error) {
    hi_url_result result = hi_url_join_text(base, reference);
    *is_err = result.is_err;
    *value = result.value;
    *error = result.error;
}

/* `let u = Url.parse(s)?` 之后取值：文本字段读 `hi_url_str_field`（NULL = 缺席），
 * `Option` 字段走 `_optional_ptr`。这两条是 LLVM 侧的全部字段入口。 */


/* `print(Url 值)`：与解释器 `Value::Display` 的 `Url {{ scheme: …, … }}` 逐字节一致。
 *
 * 字段顺序就是 `to_value` 的顺序（scheme / userinfo / host / port / path /
 * query / fragment），`Option` 字段缺席印 `null`——与 `Value::Null` 的 Display 一致。 */
/* 可空 Url（Request.url / Response.url 的字段表示）。缺失印裸 \`null\`——
 * hi_print_url_value(NULL) 会印出 Url { scheme: null, ... } 的整记录形状，
 * 与解释器字段缺省（Value::Null → \`null\`）不同，所以另走这一入口。 */
typedef struct {
    int has;
    hi_url *value;
} hi_opt_url;

void hi_print_url_value(hi_url *value);

int hi_opt_url_has(hi_opt_url value) { return value.has; }

void hi_print_opt_url_fields(int has, hi_url *value) {
    if (has) {
        hi_print_url_value(value);
    } else {
        hi_print_str("null");
    }
}

void hi_print_opt_url(hi_opt_url value) {
    hi_print_opt_url_fields(value.has, value.value);
}

/* Url 的结构相等（两个独立 parse 出来、字段相同的 Url 在解释器里 \`==\` 为真）。 */
int hi_url_equal(hi_url *a, hi_url *b) {
    if (a == b) {
        return 1;
    }
    if (!a || !b) {
        return 0;
    }
    if (!hi_text_equal(a->scheme, b->scheme)) return 0;
    if (!hi_text_equal(a->userinfo, b->userinfo)) return 0;
    if (!hi_text_equal(a->host, b->host)) return 0;
    if (a->has_port != b->has_port) return 0;
    if (a->has_port && a->port != b->port) return 0;
    if (!hi_text_equal(a->path, b->path)) return 0;
    if (!hi_text_equal(a->query, b->query)) return 0;
    if (!hi_text_equal(a->fragment, b->fragment)) return 0;
    return 1;
}

void hi_print_url_value(hi_url *value) {
    hi_print_str("Url { scheme: ");
    hi_print_str(value ? value->scheme : "null");
    hi_print_str(", userinfo: ");
    hi_print_str(value && value->userinfo ? value->userinfo : "null");
    hi_print_str(", host: ");
    hi_print_str(value ? value->host : "null");
    hi_print_str(", port: ");
    if (value && value->has_port) {
        hi_print_int(value->port);
    } else {
        hi_print_str("null");
    }
    hi_print_str(", path: ");
    hi_print_str(value ? value->path : "null");
    hi_print_str(", query: ");
    hi_print_str(value && value->query ? value->query : "null");
    hi_print_str(", fragment: ");
    hi_print_str(value && value->fragment ? value->fragment : "null");
    hi_print_str(" }");
}


