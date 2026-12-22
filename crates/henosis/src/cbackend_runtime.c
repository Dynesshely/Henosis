#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
#include <errno.h>
#include <limits.h>
/* Bytes 编解码的错误文案要用可变参数拼（ADR 0044 D2 的「说明第一个非法位置」）。 */
#include <stdarg.h>

#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#include <windows.h>
#else
#include <dirent.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <unistd.h>
#endif

/* ---- HENOSIS_MEM_PROBE：opt-in 的原生泄漏计数探针（ADR 0040 / issue #23 P2 首步）----
 *
 * 只在**探针构建**（编译时定义 `HENOSIS_MEM_PROBE`）生效；普通构建（含 WASM 的输入）
 * **预处理后**与改动前完全一致——非探针构建下整块被丢掉，`hi_mem_probe_report()`
 * 也不会出现，编译产物与运行行为无变化（整份 C 文本长度会变，那只是被丢掉的一段）。
 *
 * 语义（v0，测试按这些数字钉基线）：
 * - `allocs` / `callocs` / `reallocs` / `frees` 是**调用次数（尝试次数）**：每调一次包装器
 *   就 +1，**不看 libc 成功与否**——别把它们读成「成功分配数」。只有 `live` 按成败判定；
 * - `live` = `malloc`/`calloc` **成功**次数 + `realloc(NULL, n)` 成功次数
 *            − `free(非 NULL)` 次数，即**净未归还块数**；
 * - `realloc(p != NULL, n > 0)` 成功只是同一块改尺寸，不加减；失败时原块仍在，也不加减；
 * - **不数字节**：要跟踪旧尺寸就得再建一张以指针为键的内部表，而那张表自己也要分配，
 *   复杂度和风险上一个台阶，留待后续；
 * - **不区分块身份**：不做 double-free / use-after-free / 越界检测（不是 ASan 的替代品）；
 * - 计数器无锁：两个原生后端目前都只跑单线程。
 *
 * 覆盖边界：宏重定向只作用于**本翻译单元**——运行时全部 malloc/calloc/realloc/free、
 * C 生成器直接发出的分配（与运行时同一个 TU，自动覆盖），以及同 TU 内嵌的
 * `cbackend_native.c`。**不覆盖** libc/stdio 内部、henosis-rt（Rust）内部，也不覆盖
 * 独立编译的 native TU。闭包环境与 List / Cell / Map / record box 的载荷自 ADR 0040
 * P2 起改走 `hi_run_alloc`（运行边界 arena，见下面那一块）；LLVM 路线那几处直接分配
 * 也改调 `@hi_run_alloc`——它内部仍用本 TU 的 malloc，所以两条路线都会计入。
 *
 * 报告点由生成代码在 `main` 体末尾、`return` 之前发一次（`hi_mem_probe_report()`）。
 * **不能挂在 atexit 上**：`atexit` 里还有 `hi_native_release_all` 与 arena 的兜底
 * 释放，`live` 会被洗成 0，"退出前未归还"的事实就看不见了。报告点排在生成代码
 * 发出的 `hi_run_arena_release()` / `hi_native_release_all()` **之后**：读到的
 * 才是「归还点都跑完、还没进 atexit」的真实快照。
 */
#ifdef HENOSIS_MEM_PROBE
static unsigned long long hi_mem_probe_allocs;
static unsigned long long hi_mem_probe_callocs;
static unsigned long long hi_mem_probe_reallocs;
static unsigned long long hi_mem_probe_frees;
static unsigned long long hi_mem_probe_live;

/* 包装器内部调到的必须是**真 libc**：宏重定向在本段之后才生效，所以这里的
 * `malloc` / `calloc` / `realloc` / `free` 仍是系统符号。**顺序不能调换**。 */
void *hi_mem_probe_malloc(size_t n) {
    hi_mem_probe_allocs++;
    void *block = malloc(n);
    if (block) {
        hi_mem_probe_live++;
    }
    return block;
}

void *hi_mem_probe_calloc(size_t count, size_t size) {
    hi_mem_probe_callocs++;
    void *block = calloc(count, size);
    if (block) {
        hi_mem_probe_live++;
    }
    return block;
}

void *hi_mem_probe_realloc(void *block, size_t n) {
    hi_mem_probe_reallocs++;
    void *grown = realloc(block, n);
    /* 只有"从无到有"才新增一块：`p != NULL` 成功时是同一块改尺寸。
     * （`realloc(p, 0)` 是实现定义行为，v0 的 workload 不触发，计数不作保证。） */
    if (grown && !block) {
        hi_mem_probe_live++;
    }
    return grown;
}

void hi_mem_probe_free(void *block) {
    hi_mem_probe_frees++;
    if (block) {
        hi_mem_probe_live--;
    }
    free(block);
}

void hi_mem_probe_report(void) {
    fprintf(stderr,
            "HENOSIS-MEM-PROBE live=%llu allocs=%llu callocs=%llu reallocs=%llu frees=%llu\n",
            hi_mem_probe_live, hi_mem_probe_allocs, hi_mem_probe_callocs,
            hi_mem_probe_reallocs, hi_mem_probe_frees);
    fflush(stderr);
}

/* 宏重定向：本 TU 之后的每一处分配（生成代码与内嵌 native 都算）都会进计数器。
 * **不要**在命令行给整个工程传 `-Dmalloc=...`：那会把 stdlib 头与其它 TU 的分配
 * 一起改名，噪声远大于收益。 */
#define malloc hi_mem_probe_malloc
#define calloc hi_mem_probe_calloc
#define realloc hi_mem_probe_realloc
#define free hi_mem_probe_free
#endif /* HENOSIS_MEM_PROBE */

/* Windows 上 stdout 默认是文本模式，会把 \n 写成 \r\n，与解释器输出不一致。 */
void hi_init(void) {
#ifdef _WIN32
    _setmode(_fileno(stdout), _O_BINARY);
    _setmode(_fileno(stderr), _O_BINARY);
#endif
}

typedef long long hi_int;
typedef double hi_float;

/* ---- 运行边界 arena：闭包环境 + List / Cell / Map / record box 的载荷 ----
 * （ADR 0040 P2 / issue #23）
 *
 * 两类原本"构造一次 malloc、永不释放"的对象改由 `hi_run_alloc` 从**同一个**
 * 运行边界 arena 分配，**按程序运行边界统一释放**：
 *
 * | 对象 | 分配入口 | 生命周期 |
 * |---|---|---|
 * | 闭包捕获环境（每构造一次一块） | 生成代码 `hi_run_alloc(sizeof(hi_env_N))` | 到程序结束 |
 * | 列表 / 切片 / 迭代算子的元素数组 | `hi_slots_alloc` / `hi_list_*` | 到程序结束 |
 * | 记录 / Map 元素的装箱块 | `hi_record_box` | 到程序结束 |
 * | `Cell` | `hi_cell_new` | 到程序结束 |
 * | Map 的键数组 / 值槽 / entries | `hi_map_*` / `hi_vals` | 到程序结束 |
 * | 原生解析错误文本（`Integer.parse` / `Number.parse` 的 Err 载荷） | `hi_parse_error_text` | 到程序结束 |
 *
 * 释放点：生成代码在 `main` 体末尾、`return` 之前发一次 `hi_run_arena_release()`；
 * 运行时另在第一次分配时登记 `atexit` 兜底，覆盖入口里的显式 `return` 与 C 侧
 * `exit(1)` 这类提前退出路径（释放可重入：清空链表后再次调用是空转）。
 *
 * **为什么不在调用点 free**：语言级 `List` / `Cell` 句柄是**可自由复制的值**
 * （赋值、返回、放进别的容器、跨函数传参都不经过任何计数点），闭包环境在构造点
 * 逐字段复制，运行时不掌握别名数量。在任一点 free 都会让另一个别名读到已释放的块。
 * ADR 0040 契约表里"最后一个句柄释放时"那一格需要先给句柄加引用计数并改所有复制点
 * （0035 D6），是 P2 的后续步骤；本步只兑现契约表的"arena 分配：不单独释放；arena
 * 边界统一释放"。**生命周期与本步之前完全一致**：所有列表 / Cell / 环境在程序结束前
 * 始终有效，变的只是"退出前归还"。
 *
 * **哪些分配不能进来**（会 realloc / free 的块不属于 arena）：
 * - `hi_str_split_fields` 的数组在构造过程中 `realloc`（增长中的输入数组）；
 * - Fs / Process 一族自己管理的宽字符缓冲与路径字符串；
 * - `hi_parse_f64` 的临时 `buffer`（用完即 `free`）。
 * 这些仍用 libc 分配，生命周期由各自函数负责；把 arena 块交给 realloc/free 是
 * 堆损坏（块头会被当成用户数据），不是"多释放一次"。
 *
 * 反过来，**不 realloc、也不 free** 的临时文本可以进来：S3 的正则 / Json 文本、
 * S4 的 Header 条目物化，以及 S6 的**解析错误文本**（`hi_parse_error_text`——它是
 * `Result` 的 `error` 载荷，可能被打印、插值或存进容器，运行时不掌握别名数量）。
 * 判据是「这块有没有第二个所有者会自己释放它」，不是「它是不是临时文本」。
 *
 * 每个块自带一个 `next` 头链成单向链表：分配 1 块、释放 1 块，探针的 `live`
 * 因此就是"未归还块数"，不额外引入登记表分配。头里垫一个 `double` 让载荷落在
 * 8 字节对齐上（块里最宽的对齐需求就是指针 / 整数 / 双精度；x64 的 malloc 给
 * 16 字节对齐，载荷因此 16 字节对齐，32 位下是 8 字节对齐）。
 */
typedef struct hi_run_block {
    struct hi_run_block *next;
    /* 只用于对齐：载荷从这之后开始（偏移 16，8 字节对齐）。 */
    double payload_align;
} hi_run_block;

static hi_run_block *hi_run_arena_head = NULL;
static int hi_run_arena_registered = 0;

void hi_run_arena_release(void) {
    hi_run_block *block = hi_run_arena_head;
    while (block != NULL) {
        hi_run_block *next = block->next;
        free(block);
        block = next;
    }
    hi_run_arena_head = NULL;
}

void *hi_run_alloc(hi_int size) {
    if (!hi_run_arena_registered) {
        hi_run_arena_registered = 1;
        atexit(hi_run_arena_release);
    }
    hi_run_block *block = (hi_run_block *)malloc(sizeof(hi_run_block) + (size_t)size);
    if (block == NULL) {
        fprintf(stderr, "henosis: 运行边界 arena 分配失败（%lld 字节）\n", size);
        exit(1);
    }
    block->next = hi_run_arena_head;
    hi_run_arena_head = block;
    return (void *)(block + 1);
}

/* 零初始化变体：定长全零列表与 Map 的值槽都以"全零"为初值。
 * `count * size` 必须先查溢出：溢出成小值时 `hi_run_alloc` 会「成功」分一小块，
 * 随后的 `memset` 再按未截断的长度写——那是越界写，不是分配失败。 */
void *hi_run_calloc(hi_int count, hi_int size) {
    if (count < 0) count = 0;
    if (size < 0) size = 0;
    hi_int bytes = 0;
    if (count > 0 && size > 0) {
        /* 上限按 `hi_run_alloc` 的形参类型（hi_int = long long）取；32 位上若乘积超过
         * size_t 能表达的范围，`malloc` 会直接失败、`hi_run_alloc` 报错退出。 */
        if ((unsigned long long)count > (unsigned long long)LLONG_MAX / (unsigned long long)size) {
            fprintf(stderr, "henosis: 运行边界 arena 零初始化大小溢出（%lld × %lld）\n",
                    count, size);
            exit(1);
        }
        bytes = count * size;
    }
    void *payload = hi_run_alloc(bytes);
    if (bytes > 0) {
        memset(payload, 0, (size_t)bytes);
    }
    return payload;
}

/* 标记运行时类型已定义：cbackend_native.c 内嵌进同一翻译单元时跳过重复 typedef。 */
#define HI_RUNTIME_TYPES 1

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

void hi_fmt_int(char *slot, hi_int value);

/* 布尔：与 hi_print_bool 同一套文本（true / false）。
 * Boolean 的 C 类型是 int，而整数的 C 类型是 hi_int——两者在插值里走的是不同的
 * 追加函数（hi_fmt_bool / hi_fmt_int），否则同一个布尔在一个程序里会时而 true
 * 时而 1（见 docs/decisions/0034-result-representation.md §6.1 第五例）。 */
void hi_fmt_bool(char *slot, int value) {
    hi_fmt_str(slot, value ? "true" : "false");
}

/* 可选整数：与 hi_print_opt_int 一致——缺失写 "null"（见 JsonError.position）。 */
void hi_fmt_opt_int(char *slot, int has, hi_int value) {
    if (has) {
        hi_fmt_int(slot, value);
    } else {
        hi_fmt_str(slot, "null");
    }
}

/* 可选文本：与 hi_print_opt_str 一致——缺失写 "null"（见 Process.get、
 * Map<Text, Text>.get）。存在才追加载荷，缺失时绝不读它。 */
void hi_fmt_opt_str(char *slot, int has, const char *value) {
    if (has) {
        hi_fmt_str(slot, value);
    } else {
        hi_fmt_str(slot, "null");
    }
}

/* 可选浮点 / 可选布尔：与 hi_print_opt_float / hi_print_opt_bool 同一口径——
 * 缺失写 "null"，存在才追加载荷（语言层 Number? / Boolean? 的插值）。 */
void hi_fmt_opt_float(char *slot, int has, hi_float value) {
    if (has) {
        hi_fmt_float(slot, value);
    } else {
        hi_fmt_str(slot, "null");
    }
}

void hi_fmt_opt_bool(char *slot, int has, int value) {
    if (has) {
        hi_fmt_bool(slot, value);
    } else {
        hi_fmt_str(slot, "null");
    }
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

void hi_print_str(const char *s) {
    /* 内建 net 记录的缺省字段用 NULL 表示 `null`（与解释器 Value::Null 的 Display 一致）；
     * 此前 fputs(NULL, stdout) 是未定义行为，三路在这里会分叉。 */
    if (!s) {
        fputs("null", stdout);
        return;
    }
    fputs(s, stdout);
}

/* 文本的**值相等**（`record P { s: Text }` 的 `a == b` 要按内容比，不是比指针）。
 *
 * 与 `strcmp` 的关系：C 侧的 `==` 已经用 `strcmp(a, b) == 0`，但**记录比较器**
 * 是生成出来的逐字段表达式，用一个具名入口读起来更清楚，也避免生成侧再拼一次 `strcmp`。
 * NULL 与 NULL 相等、NULL 与空串不相等；打印由 `hi_print_str` 统一印 `null`。 */
int hi_text_equal(const char *a, const char *b) {
    if (a == b) {
        return 1;
    }
    if (!a || !b) {
        return 0;
    }
    return strcmp(a, b) == 0;
}
void hi_print_bool(int v) { fputs(v ? "true" : "false", stdout); }
void hi_nl(void) { fputc('\n', stdout); }

void hi_check_div(hi_int b) {
    if (b == 0) {
        fputs("运行时错误: 除零\n", stderr);
        exit(1);
    }
}

/* ---- 列表搬运的共用骨架（ilist / slist / vlist 三种表示）----
 *
 * 判据是「元素语义」而不是「遍历形状」：**搬运型**操作（clone 的浅拷贝、
 * slice、concat、distinct、sorted）只依赖「元素宽度」与「相等 / 比较器」，
 * 三种表示完全同形，所以收成这一份；**归约型**（sum / product / mean /
 * min / max / get）不在此列——那边的元素取值语义不同（bare hi_int /
 * const char* / 带 kind 标签的 hi_val），返回类型也分叉，强行参数化只会
 * 变成一堆函数指针 + 返回类型分叉。
 *
 * 这里只接受 void* 与元素宽度，不认具体列表类型：判据与表示解耦。
 * 分配走运行边界 arena（ADR 0040 P2）：列表数组活到程序结束，与句柄语义一致。 */
static void *hi_slots_alloc(hi_int elem_size, hi_int count) {
    void *copy = hi_run_alloc(elem_size * (count > 0 ? count : 1));
    if (!copy) { fputs("内存分配失败\n", stderr); exit(1); }
    return copy;
}

/* 切片：边界由调用方先用 hi_slice_bounds 钳制（那是唯一一份钳制规则）。 */
static void *hi_slots_slice(hi_int elem_size, const void *items, hi_int from, hi_int count) {
    void *copy = hi_slots_alloc(elem_size, count);
    if (count > 0) {
        memcpy(copy, (const char *)items + (size_t)from * (size_t)elem_size,
               (size_t)elem_size * (size_t)count);
    }
    return copy;
}

static void *hi_slots_concat(hi_int elem_size, const void *items, hi_int len,
                             const void *other, hi_int other_len) {
    hi_int total = len + other_len;
    void *copy = hi_slots_alloc(elem_size, total);
    if (len > 0) memcpy(copy, items, (size_t)elem_size * (size_t)len);
    if (other_len > 0) {
        memcpy((char *)copy + (size_t)elem_size * (size_t)len, other,
               (size_t)elem_size * (size_t)other_len);
    }
    return copy;
}

/* 相等器：元素宽度已知，取值方式由各表示给出。 */
typedef int (*hi_slot_eq)(const void *a, const void *b);

static void *hi_slots_distinct(hi_int elem_size, const void *items, hi_int len,
                               hi_slot_eq eq, hi_int *out_len) {
    void *copy = hi_slots_alloc(elem_size, len);
    hi_int count = 0;
    for (hi_int i = 0; i < len; i++) {
        const void *candidate = (const char *)items + (size_t)i * (size_t)elem_size;
        int seen = 0;
        for (hi_int j = 0; j < count && !seen; j++) {
            if (eq((const char *)copy + (size_t)j * (size_t)elem_size, candidate)) seen = 1;
        }
        if (!seen) {
            memcpy((char *)copy + (size_t)count * (size_t)elem_size, candidate,
                   (size_t)elem_size);
            count += 1;
        }
    }
    *out_len = count;
    return copy;
}

static void *hi_slots_sorted(hi_int elem_size, const void *items, hi_int len,
                             int (*cmp)(const void *, const void *)) {
    void *copy = hi_slots_alloc(elem_size, len);
    if (len > 0) memcpy(copy, items, (size_t)elem_size * (size_t)len);
    qsort(copy, (size_t)len, (size_t)elem_size, cmp);
    return copy;
}

/* ---- 字符串列表 ----
 * 与 hi_ilist 并列的独立类型：元素是 const char*，不做任何强转（见 0023）。
 * 两套列表是刻意接受的技术债：整数列表已在 15 个用例上稳定，迁移风险高于收益。 */
typedef struct {
    hi_int len;
    const char **items;
} hi_slist;

void hi_print_slist(hi_slist list) {
    hi_print_str("[");
    for (hi_int i = 0; i < list.len; i++) {
        if (i > 0) hi_print_str(", ");
        hi_print_str(list.items[i]);
    }
    hi_print_str("]");
}

/* 标量参数版本：Windows x64 上结构体按值传参会变成传指针（见 0019 的 ABI 坑） */
void hi_print_slist_fields(hi_int len, const char **items) {
    hi_slist list;
    list.len = len;
    list.items = items;
    hi_print_slist(list);
}

/* ---- n01：可空标量列表（List<Text>? / List<Integer>?）----
 * 与 hi_opt_int 同形：{ int has; <列表聚合> value; }。只收标量元素的
 * 两种列表（hi_slist / hi_ilist）；Map 与其余元素类型的可空版本不在这一批。
 * has 为 0 时载荷是零值，打印器绝不读它。 */
typedef struct {
    int has;
    hi_slist value;
} hi_opt_slist;

int hi_opt_slist_has(hi_opt_slist option) { return option.has; }

void hi_print_opt_slist(hi_opt_slist option) {
    if (option.has) {
        hi_print_slist(option.value);
    } else {
        hi_print_str("null");
    }
}

/* LLVM 后端不能按值传聚合（0019），所以另给拆字段入口。 */
void hi_print_opt_slist_fields(int has, hi_int len, const char **items) {
    if (has) {
        hi_print_slist_fields(len, items);
    } else {
        hi_print_str("null");
    }
}

void hi_fmt_slist(char *slot, hi_int len, const char **items) {
    hi_fmt_str(slot, "[");
    for (hi_int i = 0; i < len; i++) {
        if (i > 0) hi_fmt_str(slot, ", ");
        hi_fmt_str(slot, items[i]);
    }
    hi_fmt_str(slot, "]");
}

void hi_fmt_opt_slist(char *slot, int has, hi_int len, const char **items) {
    if (has) {
        hi_fmt_slist(slot, len, items);
    } else {
        hi_fmt_str(slot, "null");
    }
}

hi_slist hi_slist_from(hi_int len, const char **items) {
    hi_slist out;
    out.len = len;
    out.items = items;
    return out;
}

/* split：按分隔符切分，返回字符串列表。空分隔符按字符切。 */
hi_slist hi_str_split_fields(const char *text, const char *sep) {
    hi_int capacity = 8;
    hi_int count = 0;
    const char **items = (const char **)malloc(sizeof(const char *) * (size_t)capacity);
    if (!items) { fputs("内存分配失败\n", stderr); exit(1); }
    size_t sep_len = strlen(sep);
    if (sep_len == 0) {
        size_t len = strlen(text);
        for (size_t i = 0; i < len; i++) {
            if (count == capacity) {
                capacity *= 2;
                items = (const char **)realloc(items, sizeof(const char *) * (size_t)capacity);
            }
            char *piece = (char *)malloc(2);
            piece[0] = text[i];
            piece[1] = '\0';
            items[count++] = piece;
        }
        hi_slist out;
        out.len = count;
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
            items = (const char **)realloc(items, sizeof(const char *) * (size_t)capacity);
        }
        items[count++] = piece;
        cursor = next + sep_len;
    }
    size_t tail = strlen(cursor);
    char *piece = (char *)malloc(tail + 1);
    memcpy(piece, cursor, tail);
    piece[tail] = '\0';
    if (count == capacity) {
        capacity += 1;
        items = (const char **)realloc(items, sizeof(const char *) * (size_t)capacity);
    }
    items[count++] = piece;
    hi_slist out;
    out.len = count;
    out.items = items;
    return out;
}

static int hi_cmp_str(const void *a, const void *b) {
    const char *left = *(const char *const *)a;
    const char *right = *(const char *const *)b;
    return strcmp(left, right);
}

hi_slist hi_slist_sorted_fields(hi_int len, const char **items) {
    /* 排序骨架与 ilist / vlist 共用（见 hi_slots_sorted）。 */
    const char **copy =
        (const char **)hi_slots_sorted(sizeof(const char *), items, len, hi_cmp_str);
    hi_slist out;
    out.len = len;
    out.items = copy;
    return out;
}

/* join：字符串列表的归并，返回拼接结果。 */
char *hi_slist_join_fields(hi_int len, const char **items, const char *sep) {
    char *slot = hi_fmt_begin();
    for (hi_int i = 0; i < len; i++) {
        if (i > 0) hi_fmt_str(slot, sep);
        hi_fmt_str(slot, items[i]);
    }
    return slot;
}

hi_slist hi_slist_clone_fields(hi_int len, const char **items) {
    const char **copy =
        (const char **)hi_run_alloc(sizeof(const char *) * (len > 0 ? len : 1));
    if (!copy) { fputs("内存分配失败\n", stderr); exit(1); }
    for (hi_int i = 0; i < len; i++) {
        size_t n = strlen(items[i]);
        char *dup = (char *)hi_run_alloc((hi_int)(n + 1));
        memcpy(dup, items[i], n + 1);
        copy[i] = dup;
    }
    hi_slist out;
    out.len = len;
    out.items = copy;
    return out;
}

/* 字符串列表的元素读取（越界时返回空串，由解释器侧保证不越界） */
const char *hi_slist_get(hi_slist list, hi_int index) {
    if (index < 0 || index >= list.len) return "";
    return list.items[index];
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

/* ---- n01：可空整数列表（List<Integer>?）---- */
typedef struct {
    int has;
    hi_ilist value;
} hi_opt_ilist;

int hi_opt_ilist_has(hi_opt_ilist option) { return option.has; }

void hi_print_opt_ilist(hi_opt_ilist option) {
    if (option.has) {
        hi_print_ilist(option.value);
    } else {
        hi_print_str("null");
    }
}

void hi_print_opt_ilist_fields(int has, hi_int len, hi_int *items) {
    if (has) {
        hi_ilist list;
        list.len = len;
        list.items = items;
        hi_print_ilist(list);
    } else {
        hi_print_str("null");
    }
}

void hi_fmt_opt_ilist(char *slot, int has, hi_int len, hi_int *items) {
    if (has) {
        hi_fmt_ilist(slot, len, items);
    } else {
        hi_fmt_str(slot, "null");
    }
}

/* `.length`：解释器对非空列表给整数、对 null 直接报错；这里同样在
 * has==0 时运行时失败，绝不把缺失的载荷读成 0（那会静默印成 0）。 */
hi_int hi_opt_list_length_fields(int has, hi_int len) {
    if (!has) {
        fputs("运行时错误: 对 null 的列表取 .length\n", stderr);
        exit(1);
    }
    return len;
}

/* ---- 列表（元素是整数列表）----
 * `Iter.chunk(n) -> Iter<List<T>>`（`iter.md:24`）物化后的表示：每块是一个
 * **独立的** hi_ilist（复制，不是指向源数组的切片——与 `for` 循环那条
 * `emit_chunk_loop` 同口径）。以前 C 侧没有嵌套列表的表示，chunk 只在
 * `for` 里被消费；这个类型把块列表也补上。 */
typedef struct {
    hi_int len;
    hi_ilist *items;
} hi_illist;

void hi_print_illist(hi_illist list) {
    hi_print_str("[");
    for (hi_int i = 0; i < list.len; i++) {
        if (i > 0) hi_print_str(", ");
        hi_print_ilist(list.items[i]);
    }
    hi_print_str("]");
}

/* 字段版，供 LLVM 后端使用（结构体按值跨运行时边界会踩 Windows x64 ABI，
 * 与 hi_print_ilist_fields 同一条理由）。 */
void hi_print_illist_fields(hi_int len, hi_ilist *items) {
    hi_print_str("[");
    for (hi_int i = 0; i < len; i++) {
        if (i > 0) hi_print_str(", ");
        hi_print_ilist(items[i]);
    }
    hi_print_str("]");
}

hi_int hi_ilist_sum(hi_ilist list) {
    hi_int total = 0;
    for (hi_int i = 0; i < list.len; i++) total += list.items[i];
    return total;
}

/* ---- 列表（记录元素）----
 * 元素在列表里存的是指向记录的指针：记录大小由生成代码用 sizeof(记录) 传入，
 * 这样运行时不依赖任何具体记录类型（见 List<Record>）。 */
typedef struct {
    hi_int len;
    void **items;
} hi_rlist;

/* 把一个记录值复制到堆上，返回指针。 */
void *hi_record_box(hi_int size, const void *value) {
    void *copy = hi_run_alloc(size > 0 ? size : 1);
    if (copy == NULL) {
        fprintf(stderr, "运行时错误: 内存不足\n");
        exit(1);
    }
    if (value != NULL && size > 0) memcpy(copy, value, (size_t)size);
    return copy;
}

hi_rlist hi_rlist_from(hi_int len, void **items) {
    hi_rlist out;
    out.len = len;
    out.items = (void **)hi_run_alloc(sizeof(void *) * (len > 0 ? len : 1));
    if (out.items == NULL) {
        fprintf(stderr, "运行时错误: 内存不足\n");
        exit(1);
    }
    for (hi_int i = 0; i < len; i++) out.items[i] = items[i];
    return out;
}

/* 元素读取（越界返回 NULL，由解释器侧保证不越界） */
void *hi_rlist_get(hi_rlist list, hi_int index) {
    if (index < 0 || index >= list.len) return NULL;
    return list.items[index];
}

hi_int hi_rlist_length(hi_rlist list) { return list.len; }

/* 记录 / Map 句柄列表的打印：元素是**指向堆上副本的指针**，解引用之后
 * 怎么印只有生成代码知道（记录有自己的字段布局、Map 还要带值槽打印器），
 * 所以与 hi_print_vlist_fields 同一条分工：运行时只管 "[", ", ", "]"，
 * 元素交给回调。
 *
 * 为什么单独一个回调类型而不是复用 hi_val_printer：那边的入参是
 * const hi_val *（带标签的值槽），这边是「裸的堆副本指针」，两者的 C 类型
 * 不同，混用会让生成的打印器函数指针类型不匹配（clang 直接拒绝）。 */
typedef void (*hi_obj_printer)(const void *value);

void hi_print_rlist_fields(hi_int len, void **items, hi_obj_printer print_one) {
    hi_print_str("[");
    for (hi_int i = 0; i < len; i++) {
        if (i > 0) hi_print_str(", ");
        if (items != NULL && items[i] != NULL && print_one != NULL) {
            print_one(items[i]);
        } else {
            hi_print_str("null");
        }
    }
    hi_print_str("]");
}

/* ---- Result<T, E> ----
 * 标量载荷走 value（i64）与 error（文本）；记录载荷走 obj：
 * Ok(记录) 时 obj 指向堆上的记录实例（登记在原生句柄表里，按块回收），
 * Err(JsonError) 时 obj 指向堆上的 hi_json_error（同一张表，同样按块回收）。
 * 两种用途由静态类型区分，运行时不需要额外标签。 */
typedef struct {
    int is_err;
    hi_int value;
    const char *error;
    void *obj;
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

/* Result<Boolean, ...> 的 Ok 载荷：语言层是 Boolean，而 hi_result.value 是
 * hi_int ——**同一个槽、两种语义**。打印必须与 hi_print_bool 同一套文本，
 * 否则 Ok(true) 会被 hi_print_int 印成 Ok(1)（解释器印 Ok(true)）。
 *
 * 判据来自**声明类型**（生成期就知道），不在运行时加标签：C 聚合不随载荷
 * 类型变化（Boolean 与 Integer 都落 hi_int），所以标签只会在生成侧多一份
 * 需要同步的事实，运行时反而不需要。 */
void hi_print_bool_result_fields(int is_err, hi_int value, const char *error) {
    if (is_err) {
        hi_print_str("Err(");
        hi_print_str(error ? error : "null");
        hi_print_str(")");
    } else {
        hi_print_str("Ok(");
        hi_print_bool((int)value);
        hi_print_str(")");
    }
}

/* ---- 秒 → 毫秒（DateTime.fromUnix / Duration.seconds 共用）----
 * 与解释器同一口径：越界即失败，绝不静默回绕。 */
hi_int hi_time_unix_millis(hi_int seconds) {
    if (seconds > 9223372036854775LL || seconds < -9223372036854775LL) {
        fputs("运行时错误: 秒数超出范围\n", stderr);
        exit(1);
    }
    return seconds * 1000;
}

/* ---- LLVM 侧的字符串长度桥 ----
 * `rt_time_zone_offset_or_fail` / `rt_time_zone_text` 这族入口要 (指针, 长度)，
 * 而 LLVM 后端拿到的是裸 `i8*`（没有长度字段）。C 侧有 `strlen` 可用，
 * LLVM 侧就经这一个函数把长度算出来——**不**在生成侧另写一份字符串遍历。 */
hi_int hi_str_len(const char *text) {
    return (hi_int)strlen(text ? text : "");
}

/* ---- DateTime / Duration 的打印 ----
 * 与解释器 Value::Display 逐字节一致：
 *   DateTime { unixMillis: 1, offsetMinutes: 2 }
 *   Duration { millis: 3 }
 *   Ok(DateTime { ... }) / Err(message)
 * 两个后端都传拆开的字段，避免结构体按值传参的 ABI 差异。 */
void hi_print_datetime_fields(hi_int unix_millis, hi_int offset_minutes) {
    hi_print_str("DateTime { unixMillis: ");
    hi_print_int(unix_millis);
    hi_print_str(", offsetMinutes: ");
    hi_print_int(offset_minutes);
    hi_print_str(" }");
}

void hi_print_duration_fields(hi_int millis) {
    hi_print_str("Duration { millis: ");
    hi_print_int(millis);
    hi_print_str(" }");
}

/* 可空 Duration（Request.timeout 的字段表示）：{ int has; hi_duration value; }。
 * 缺失印 null——与 Prompt 字段的缺省 null 一致。 */
typedef struct {
    int has;
    /* hi_duration 的 typedef 在按需的 time_prelude 里；这里用同底层类型 hi_int，
     * 不强迫每个用到 Request/Response/Tls 的程序都嵌入时间库。 */
    hi_int value;
} hi_opt_duration;

int hi_opt_duration_has(hi_opt_duration value) { return value.has; }

void hi_print_opt_duration_fields(int has, hi_int value) {
    if (has) {
        hi_print_duration_fields(value);
    } else {
        hi_print_str("null");
    }
}

void hi_print_opt_duration(hi_opt_duration value) {
    hi_print_opt_duration_fields(value.has, value.value);
}

void hi_print_dt_result_fields(int is_err, hi_int unix_millis, hi_int offset_minutes, const char *error) {
    if (is_err) {
        hi_print_str("Err(");
        hi_print_str(error ? error : "null");
        hi_print_str(")");
    } else {
        hi_print_str("Ok(");
        hi_print_datetime_fields(unix_millis, offset_minutes);
        hi_print_str(")");
    }
}

/* Result<Duration, ...> 的 Ok 载荷：语言层是 Duration，运行时聚合是 hi_result
 * （载荷与 hi_int 同形，装的是毫秒）。与 hi_print_dt_result_fields 同一条理由：
 * 字段拆开传，不按结构体按值过 ABI；文本与解释器的 Duration Display 逐字节一致。 */
void hi_print_duration_result_fields(int is_err, hi_int millis, const char *error) {
    if (is_err) {
        hi_print_str("Err(");
        hi_print_str(error ? error : "null");
        hi_print_str(")");
    } else {
        hi_print_str("Ok(");
        hi_print_duration_fields(millis);
        hi_print_str(")");
    }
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
    /* 与 slist / vlist 同一份排序骨架（见 hi_slots_sorted）。 */
    hi_int *copy = (hi_int *)hi_slots_sorted(sizeof(hi_int), items, len, hi_cmp_int);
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

/* 一个 UTF-8 序列按首字节看有多宽（1..4）。非法首字节按 1 处理——
 * 宁可数错一个也不吞掉后面的字符。 */
static size_t hi_utf8_width(unsigned char lead) {
    if ((lead & 0x80) == 0) return 1;
    if ((lead & 0xE0) == 0xC0) return 2;
    if ((lead & 0xF0) == 0xE0) return 3;
    if ((lead & 0xF8) == 0xF0) return 4;
    return 1;
}

/* 解码一个 UTF-8 码点：返回字节宽度，码点写进 *out（非法 / 截断按单字节）。 */
static size_t hi_utf8_decode(const char *text, unsigned int *out) {
    unsigned char lead = (unsigned char)text[0];
    size_t width = hi_utf8_width(lead);
    if (width <= 1) {
        *out = lead;
        return 1;
    }
    unsigned int code;
    if ((lead & 0xE0) == 0xC0) code = lead & 0x1Fu;
    else if ((lead & 0xF0) == 0xE0) code = lead & 0x0Fu;
    else code = lead & 0x07u;
    for (size_t i = 1; i < width; i++) {
        unsigned char next = (unsigned char)text[i];
        if ((next & 0xC0) != 0x80) {
            /* 截断的多字节序列：按单字节处理，不吞掉后面的字符 */
            *out = lead;
            return 1;
        }
        code = (code << 6) | (next & 0x3Fu);
    }
    *out = code;
    return width;
}

/* Rust char::is_whitespace 的码点集合（Unicode White_Space）。 */
static int hi_code_is_space(unsigned int code) {
    return code == 0x09 || code == 0x0A || code == 0x0B || code == 0x0C || code == 0x0D
        || code == 0x20 || code == 0x85 || code == 0xA0 || code == 0x1680
        || (code >= 0x2000 && code <= 0x200A)
        || code == 0x2028 || code == 0x2029 || code == 0x202F || code == 0x205F
        || code == 0x3000;
}

/* `.trim()`：去首尾空白，与解释器的 `str::trim()` 同一码点集合。
 * 全空白给空串；结果放 fmt 池（与 upper / lower 同一套截断口径）。 */
char *hi_str_trim(const char *text) {
    char *slot = hi_fmt_begin();
    if (!text) return slot;
    size_t len = strlen(text);
    size_t begin = 0;
    size_t end = 0;
    int seen = 0;
    size_t at = 0;
    while (at < len) {
        unsigned int code = 0;
        size_t width = hi_utf8_decode(text + at, &code);
        at += width;
        if (hi_code_is_space(code)) continue;
        if (!seen) {
            begin = at - width;
            seen = 1;
        }
        end = at;
    }
    if (!seen) return slot;
    size_t n = end - begin;
    if (n >= HI_FMT_CAP) n = HI_FMT_CAP - 1;
    memcpy(slot, text + begin, n);
    slot[n] = '\0';
    return slot;
}

/* `.replace(old, new)`：字面替换**全部**非重叠出现（Rust `str::replace` 同形）。
 * `old` 为空串时在每个码点边界插入 `new`（含首尾）——解释器就是这条语义。 */
char *hi_str_replace(const char *text, const char *pattern, const char *replacement) {
    char *slot = hi_fmt_begin();
    if (!text) text = "";
    if (!pattern) pattern = "";
    if (!replacement) replacement = "";
    size_t pattern_len = strlen(pattern);
    size_t replacement_len = strlen(replacement);
    size_t used = 0;
    if (pattern_len == 0) {
        size_t at = 0;
        for (;;) {
            if (used + replacement_len + 1 > HI_FMT_CAP) break;
            memcpy(slot + used, replacement, replacement_len);
            used += replacement_len;
            if (!text[at]) break;
            unsigned int code = 0;
            size_t width = hi_utf8_decode(text + at, &code);
            if (used + width + 1 > HI_FMT_CAP) break;
            memcpy(slot + used, text + at, width);
            used += width;
            at += width;
        }
        slot[used] = '\0';
        return slot;
    }
    const char *cursor = text;
    for (;;) {
        const char *hit = strstr(cursor, pattern);
        size_t chunk = hit ? (size_t)(hit - cursor) : strlen(cursor);
        if (used + chunk + 1 > HI_FMT_CAP) chunk = HI_FMT_CAP - 1 - used;
        memcpy(slot + used, cursor, chunk);
        used += chunk;
        if (!hit) break;
        size_t copy = replacement_len;
        if (used + copy + 1 > HI_FMT_CAP) copy = HI_FMT_CAP - 1 - used;
        memcpy(slot + used, replacement, copy);
        used += copy;
        cursor = hit + pattern_len;
    }
    slot[used] = '\0';
    return slot;
}

/* `.count(.inByte)`：字节数 */
hi_int hi_str_count_byte(const char *text) {
    return (hi_int)strlen(text);
}

/* `.count(.inGrapheme)`：**按码点计**，与解释器同一口径。
 * 解释器那边写的是「近似：grapheme 统一按 char 计（无 unicode 依赖，已记录偏离）」，
 * 所以这里数首字节（延续字节恒为 0x80..0xBF），不做真正的字素簇切分。 */
hi_int hi_str_count_grapheme(const char *text) {
    hi_int count = 0;
    size_t i = 0;
    for (; text[i]; i++) {
        if (((unsigned char)text[i] & 0xC0) != 0x80) count++;
    }
    return count;
}

/* `.grapheme(n)`：第 n 个码点的原文，越界给空串（解释器 `chars().nth(n)` 同形）。 */
char *hi_str_grapheme(const char *text, hi_int index) {
    char *slot = hi_fmt_begin();
    slot[0] = '\0';
    if (index < 0) return slot;
    hi_int at = 0;
    size_t i = 0;
    while (text[i]) {
        size_t width = hi_utf8_width((unsigned char)text[i]);
        // 末尾被截断的多字节序列：只取现存的那几字节
        for (size_t k = 1; k < width; k++) {
            if (text[i + k] == '\0') {
                width = k;
                break;
            }
        }
        if (at == index) {
            if (width + 1 > HI_FMT_CAP) return slot;
            for (size_t k = 0; k < width; k++) slot[k] = text[i + k];
            slot[width] = '\0';
            return slot;
        }
        at++;
        i += width;
    }
    return slot;
}

/* 一个码点占多少字节：末尾被截断的多字节序列只算现存的那几字节
 * （与 `hi_str_grapheme` 同一套防护，避免步进越过 NUL）。 */
static size_t hi_str_step(const char *text, size_t at) {
    size_t width = hi_utf8_width((unsigned char)text[at]);
    for (size_t k = 1; k < width; k++) {
        if (text[at + k] == '\0') return k;
    }
    return width;
}

/* `.slice(from, to)`（`text.md:17`）：**grapheme（码点）下标、左闭右开**。
 *
 * 绝不按字节切：`.inByte` / `.inGrapheme` 的分工是 `count` 的语义，
 * `slice` 的下标与 `grapheme(i)` 同一个口径（解释器 `chars[from..to]`，
 * grapheme 按码点近似，见 `hi_str_count_grapheme` 的同一段说明）。
 *
 * 边界照解释器：两侧钳制到 [0, 码点数]，反向区间给空串（`from = min(from, to)`）。
 * 省略 `to` 表示切到末尾——用 `has_to` 标志区分，**不拿 -1 当哨兵**：
 * 显式传 -1 在解释器里是钳制到 0、给空串，和省略不是一回事。
 * 结果放 fmt 池（与 trim / replace 同一套截断口径）。 */
char *hi_str_slice(const char *text, hi_int from, hi_int to, int has_to) {
    char *slot = hi_fmt_begin();
    if (!text) return slot;
    size_t len = strlen(text);
    hi_int count = 0;
    for (size_t i = 0; text[i];) {
        i += hi_str_step(text, i);
        count++;
    }
    if (!has_to) to = count;
    if (from < 0) from = 0;
    if (to < 0) to = 0;
    if (to > count) to = count;
    if (from > to) from = to;
    size_t at = 0;
    hi_int index = 0;
    while (index < from && text[at]) {
        at += hi_str_step(text, at);
        index++;
    }
    size_t begin = at;
    while (index < to && text[at]) {
        at += hi_str_step(text, at);
        index++;
    }
    size_t n = at - begin;
    if (n >= HI_FMT_CAP) n = HI_FMT_CAP - 1;
    memcpy(slot, text + begin, n);
    slot[n] = '\0';
    return slot;
}

/* `.padStart(n, fill)` / `.padEnd(n, fill)`（`text.md:27-28`）：按 **grapheme（码点）**
 * 数长度；`fill` 取**首个码点**并重复（解释器 `fill.chars().next()`），
 * 空 `fill` 退化成空格。缺省实参 `" "` 由**代码生成侧**补——运行时没有「缺省」的概念。
 * 目标长度已经够时**原样返回、不截断**（解释器 `current >= width` 同一分支）。 */
static char *hi_str_pad(const char *text, hi_int width, const char *fill, int at_start) {
    char *slot = hi_fmt_begin();
    if (!text) text = "";
    if (!fill || !fill[0]) fill = " ";
    size_t text_len = strlen(text);
    hi_int current = 0;
    for (size_t i = 0; text[i];) {
        i += hi_str_step(text, i);
        current++;
    }
    if (width <= 0 || current >= width) {
        size_t n = text_len;
        if (n >= HI_FMT_CAP) n = HI_FMT_CAP - 1;
        memcpy(slot, text, n);
        slot[n] = '\0';
        return slot;
    }
    hi_int pads = width - current;
    /* 防止 pads * fill_len 在 size_t 上溢出：池子只有 HI_FMT_CAP，多了也是截断。 */
    if (pads > (hi_int)HI_FMT_CAP) pads = HI_FMT_CAP;
    size_t fill_len = hi_str_step(fill, 0);
    size_t pad_len = (size_t)pads * fill_len;
    size_t total = pad_len + text_len;
    if (total > HI_FMT_CAP - 1) total = HI_FMT_CAP - 1;
    size_t at = 0;
    if (at_start) {
        while (at < total && at < pad_len) {
            size_t copy = fill_len;
            if (at + copy > total) copy = total - at;
            memcpy(slot + at, fill, copy);
            at += copy;
        }
        size_t remain = total - at;
        if (remain > text_len) remain = text_len;
        memcpy(slot + at, text, remain);
        at += remain;
    } else {
        size_t copy = text_len < total ? text_len : total;
        memcpy(slot + at, text, copy);
        at += copy;
        while (at < total) {
            size_t step = fill_len;
            if (at + step > total) step = total - at;
            memcpy(slot + at, fill, step);
            at += step;
        }
    }
    slot[at] = '\0';
    return slot;
}

char *hi_str_pad_start(const char *text, hi_int width, const char *fill) {
    return hi_str_pad(text, width, fill, 1);
}

char *hi_str_pad_end(const char *text, hi_int width, const char *fill) {
    return hi_str_pad(text, width, fill, 0);
}

/* `.startsWith(p)` / `.endsWith(p)` / `.contains(p)`：**字面**前缀 / 后缀 / 子串
 * （`text.md:23-25`），与解释器的 `str::starts_with` / `ends_with` / `contains`
 * 同一语义（空串恒真）。返回语言层 Boolean——C 的 `int`，不是 `hi_int`
 * （打印器按类型分开：`hi_print_bool` 印 true/false）。 */
int hi_str_starts_with(const char *text, const char *prefix) {
    if (!text) text = "";
    if (!prefix) prefix = "";
    return strncmp(text, prefix, strlen(prefix)) == 0;
}

int hi_str_ends_with(const char *text, const char *suffix) {
    if (!text) text = "";
    if (!suffix) suffix = "";
    size_t len = strlen(text);
    size_t n = strlen(suffix);
    if (n > len) return 0;
    return memcmp(text + len - n, suffix, n) == 0;
}

int hi_str_contains(const char *text, const char *needle) {
    if (!text) text = "";
    if (!needle) needle = "";
    return strstr(text, needle) != NULL;
}


/* ---- 定长空列表 [ ... n ] ----
 * 长度在运行时才确定，因此不能用静态数组，只能分配一段零初始化内存。 */
hi_int *hi_list_zeroed(hi_int len) {
    if (len < 0) len = 0;
    hi_int *items = (hi_int *)hi_run_calloc(len > 0 ? len : 1, (hi_int)sizeof(hi_int));
    if (!items) {
        fputs("内存分配失败\n", stderr);
        exit(1);
    }
    return items;
}

/* 指针版深拷贝，供 LLVM 后端使用（返回新的 items 数组）。 */
hi_int *hi_list_clone(hi_int len, hi_int *items) {
    hi_int *copy = (hi_int *)hi_run_alloc(sizeof(hi_int) * (len > 0 ? len : 1));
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
    hi_int *out = (hi_int *)hi_run_alloc(sizeof(hi_int) * (len > 0 ? len : 1));
    if (!out) { fputs("内存分配失败\n", stderr); exit(1); }
    for (hi_int i = 0; i < len; i++) out[i] = f(items[i]);
    hi_ilist result;
    result.len = len;
    result.items = out;
    return result;
}

hi_ilist hi_list_filter_fields(hi_int len, hi_int *items, hi_int (*f)(hi_int)) {
    hi_int *out = (hi_int *)hi_run_alloc(sizeof(hi_int) * (len > 0 ? len : 1));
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

/* takeWhile：首个不满足处停止（`iter.md` 的 `it.takeWhile(p)`）。
 * 后端把迭代管道按急切求值实现，所以它就是对前缀的一次拷贝。 */
hi_ilist hi_list_takewhile_fields(hi_int len, hi_int *items, hi_int (*f)(hi_int)) {
    hi_int *out = (hi_int *)hi_run_alloc(sizeof(hi_int) * (len > 0 ? len : 1));
    if (!out) { fputs("内存分配失败\n", stderr); exit(1); }
    hi_int count = 0;
    for (hi_int i = 0; i < len; i++) {
        if (!f(items[i])) break;
        out[count++] = items[i];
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
    hi_int *out = (hi_int *)hi_run_alloc(sizeof(hi_int) * (len > 0 ? len : 1));
    if (!out) { fputs("内存分配失败\n", stderr); exit(1); }
    for (hi_int i = 0; i < len; i++) out[i] = f(items[i]);
    *out_len = len;
    return out;
}

hi_int *hi_list_filter(hi_int len, hi_int *items, hi_int (*f)(hi_int), hi_int *out_len) {
    hi_int *out = (hi_int *)hi_run_alloc(sizeof(hi_int) * (len > 0 ? len : 1));
    if (!out) { fputs("内存分配失败\n", stderr); exit(1); }
    hi_int count = 0;
    for (hi_int i = 0; i < len; i++) if (f(items[i])) out[count++] = items[i];
    *out_len = count;
    return out;
}

hi_int *hi_list_takewhile(hi_int len, hi_int *items, hi_int (*f)(hi_int), hi_int *out_len) {
    hi_int *out = (hi_int *)hi_run_alloc(sizeof(hi_int) * (len > 0 ? len : 1));
    if (!out) { fputs("内存分配失败\n", stderr); exit(1); }
    hi_int count = 0;
    for (hi_int i = 0; i < len; i++) {
        if (!f(items[i])) break;
        out[count++] = items[i];
    }
    *out_len = count;
    return out;
}

hi_int hi_list_fold(hi_int len, hi_int *items, hi_int init, hi_int (*f)(hi_int, hi_int)) {
    hi_int acc = init;
    for (hi_int i = 0; i < len; i++) acc = f(acc, items[i]);
    return acc;
}

/* 指针版字符串列表操作，供 LLVM 后端使用（见 0023）。 */

const char **hi_str_split_ptr(hi_int len_unused, const char *text, const char *sep, hi_int *out_len) {
    (void)len_unused;
    hi_slist list = hi_str_split_fields(text, sep);
    *out_len = list.len;
    return list.items;
}

const char **hi_slist_sorted(hi_int len, const char **items) {
    hi_slist list = hi_slist_sorted_fields(len, items);
    return list.items;
}

const char *hi_slist_join(hi_int len, const char **items, const char *sep) {
    return hi_slist_join_fields(len, items, sep);
}

const char **hi_slist_clone(hi_int len, const char **items) {
    hi_slist list = hi_slist_clone_fields(len, items);
    return list.items;
}

/* 指针版整数列表方法，供 LLVM 后端使用。 */

hi_int *hi_list_sorted(hi_int len, hi_int *items) {
    hi_int *copy = (hi_int *)hi_run_alloc(sizeof(hi_int) * (len > 0 ? len : 1));
    if (!copy) { fputs("内存分配失败\n", stderr); exit(1); }
    for (hi_int i = 0; i < len; i++) copy[i] = items[i];
    qsort(copy, (size_t)len, sizeof(hi_int), hi_cmp_int);
    return copy;
}

hi_int hi_list_sum(hi_int len, hi_int *items) {
    hi_int total = 0;
    for (hi_int i = 0; i < len; i++) total += items[i];
    return total;
}

const char *hi_list_join(hi_int len, hi_int *items, const char *sep) {
    char *slot = hi_fmt_begin();
    for (hi_int i = 0; i < len; i++) {
        if (i > 0) hi_fmt_str(slot, sep);
        char buffer[32];
        snprintf(buffer, sizeof buffer, "%lld", (long long)items[i]);
        hi_fmt_str(slot, buffer);
    }
    return slot;
}

/* ---- 映射（见 0023 / docs/stdlib/core/map.md）----
 * 线性查找：语料里的 Map 都是小表，哈希表要附带键的哈希实现与冲突策略，
 * 收益在这个规模上不存在。换成哈希的那天由基准数据说话。
 *
 * 键固定是 Text（见 map.md「当前实现的键限 Text」）；值可以是任意标量或
 * 记录指针，用一个带标签的槽 hi_val 统一表示。标签由**生成代码按 V 的静态
 * 类型**写入与读回：运行时只负责搬运，不猜类型。 */

/* 值槽的种类标签。生成代码写死这些常量（C 侧是字面量，IR 侧是 i64 常量）。 */
enum {
    HI_VAL_NONE = 0,
    HI_VAL_INT = 1,
    HI_VAL_FLOAT = 2,
    HI_VAL_BOOL = 3,
    HI_VAL_TEXT = 4,
    HI_VAL_RECORD = 5,
    HI_VAL_JSON = 6
};

typedef struct {
    hi_int kind;
    hi_int i;      /* Integer / Boolean */
    double f;      /* Number */
    void *p;       /* Text（const char*）/ 记录指针 / Json 句柄 */
} hi_val;

typedef void (*hi_val_printer)(const hi_val *value);

/* 拆箱：缺失槽返回该类型的零值。Text 的「缺失」取 "null"，
 * 与解释器打印空值（Value::Null）的文本一致。 */
hi_int hi_val_int_of(const hi_val *v) { return v ? v->i : 0; }
double hi_val_float_of(const hi_val *v) { return v ? v->f : 0.0; }
hi_int hi_val_bool_of(const hi_val *v) { return v ? v->i : 0; }
const char *hi_val_text_of(const hi_val *v) {
    if (v == NULL || v->kind == HI_VAL_NONE) return "null";
    return v->p ? (const char *)v->p : "null";
}
void *hi_val_obj_of(const hi_val *v) {
    return (v != NULL && v->kind != HI_VAL_NONE) ? v->p : NULL;
}

/* 按**动态标签**打印一个值槽——解释器的 Value::Display 就是按运行时值本身印：
 * Value::Int(1) 印 1、Value::Float(1.5) 印 1.5。
 *
 * 为什么需要它：hi_vlist 的元素 V 是**静态声明**的（List<Number> 的 V 是 Number），
 * 而拓宽转换会把 Integer 标签的元素放进来。按 V 硬选打印器（hi_print_float）会把
 * 1 印成 1.0，与解释器差一层——「能编过、答案错」。所以打印这条路必须看标签，
 * 不看声明。
 *
 * 与 hi_print_val_any 的区别：那边是「不知道静态类型」的兜底（记录印 <record>），
 * 这里是「静态类型已知、但要按动态标签印」——记录仍然交给生成的记录打印器
 * （调用方按 V 选，本函数不处理记录：hi_vlist 的记录元素是 hi_rlist 的职责）。 */
void hi_print_val_display(const hi_val *v) {
    if (v == NULL || v->kind == HI_VAL_NONE) { hi_print_str("null"); return; }
    switch (v->kind) {
        case HI_VAL_INT: hi_print_int(v->i); break;
        case HI_VAL_BOOL: hi_print_bool((int)v->i); break;
        case HI_VAL_FLOAT: hi_print_float(v->f); break;
        case HI_VAL_TEXT: hi_print_str(v->p ? (const char *)v->p : "null"); break;
        // 记录 / Json：与 hi_print_val_any 同一条兜底（该函数定义在本文件更靠后，
        // 这里不引前向声明——两个分支各两行，比多一条声明更不容易漏）。
        case HI_VAL_RECORD: hi_print_str("<record>"); break;
        case HI_VAL_JSON: hi_print_str("<json>"); break;
        default: hi_print_str("null"); break;
    }
}

/* hi_print_val_display 的 format 池版本（文本插值 / `+` 拼接用）。
 * 判据与上面逐条一致：这是**同一个决定的两个出口**，不许各写一套。 */
void hi_fmt_val_display(char *slot, const hi_val *v) {
    if (v == NULL || v->kind == HI_VAL_NONE) { hi_fmt_str(slot, "null"); return; }
    switch (v->kind) {
        case HI_VAL_INT: hi_fmt_int(slot, v->i); break;
        case HI_VAL_BOOL: hi_fmt_bool(slot, (int)v->i); break;
        case HI_VAL_FLOAT: hi_fmt_float(slot, v->f); break;
        case HI_VAL_TEXT: hi_fmt_str(slot, v->p ? (const char *)v->p : "null"); break;
        default: hi_fmt_str(slot, "null"); break;
    }
}

/* 按 Number 的**联合语义**读一个值槽：Integer 与 Float 都是 Number。
 *
 * 为什么不能直接用 hi_val_float_of：语言层的 Number 是「Integer 或 Float」的联合
 * （解释器里就是 Value::Int / Value::Float 两种），而 List<Integer> 可以当
 * List<Number> 用（check.rs 的 is_sub_vty）。拓宽后的容器里元素**仍然带着**
 * Integer 标签——若按 Float 读只取 f 字段，1 就变成 0.0，这是「能编过、答案错」。
 *
 * 反过来把元素改包成 Float 也不行：打印会从 1 变成 1.0，与解释器又差一层。
 * 所以标签保持元素真实的动态类型，读 Number 的地方用这个函数宽容两者。
 * Map 值槽不走这里（那边的标签与静态 V 恒一致，照旧用 hi_val_float_of）。 */
double hi_val_number_of(const hi_val *v) {
    if (v == NULL || v->kind == HI_VAL_NONE) return 0.0;
    if (v->kind == HI_VAL_FLOAT) return v->f;
    return (double)v->i;
}

typedef struct {
    hi_int len;
    const char **keys;
    hi_val *values;
} hi_map;

/* ---- n08：可空 Map（Map<Text, V>?，V 为 Integer / Text / Boolean） ----
 * 与 hi_opt_int 同形：{ int has; hi_map value; }。Map 的 V 不进 C 布局
 * （值槽 hi_val 按生成期静态类型打标签）；按 V 选打印器 / 比较的判决在生成期做。
 * has 为 0 时载荷是零值，打印器只印 null，不读它。 */
typedef struct {
    int has;
    hi_map value;
} hi_opt_map;

int hi_opt_map_has(hi_opt_map option) { return option.has; }

hi_int hi_opt_map_length_fields(int has, hi_int len) {
    if (!has) {
        fputs("运行时错误: 对 null 的 Map 取 .length\n", stderr);
        exit(1);
    }
    return len;
}

/* 值槽数组：堆上分配并清零（缺失即 HI_VAL_NONE），生成代码逐个写入。 */
hi_val *hi_vals(hi_int len) {
    hi_int count = len > 0 ? len : 1;
    hi_val *out = (hi_val *)hi_run_calloc(count, (hi_int)sizeof(hi_val));
    if (out == NULL) {
        fputs("运行时错误: 内存不足\n", stderr);
        exit(1);
    }
    return out;
}

static hi_val hi_val_none(void) {
    hi_val out;
    out.kind = HI_VAL_NONE;
    out.i = 0;
    out.f = 0.0;
    out.p = NULL;
    return out;
}

/* Map 与 entries 的打印都靠调用方给的值打印器：V 的类型在生成期已知，
 * 记录值的打印函数只有后端能生成，运行时不该猜。print_one 为 NULL 时
 * 说明该槽没有值（正常不会发生），按 "null" 落地。 */
/* 值槽的「不知道静态类型」打印：只给 MapEntry 记录自身的打印器用。
 * 记录值在切到这里时已经丢了具体类型，所以打印成 <record>；
 * 想要正确结果就打印 entry.value（那时 V 是已知的，走专用的值打印器）。 */
void hi_print_val_any(const hi_val *v) {
    if (v == NULL || v->kind == HI_VAL_NONE) {
        hi_print_str("null");
        return;
    }
    switch (v->kind) {
        case HI_VAL_INT: hi_print_int(v->i); break;
        case HI_VAL_BOOL: hi_print_bool((int)v->i); break;
        case HI_VAL_FLOAT: hi_print_float(v->f); break;
        case HI_VAL_TEXT: hi_print_str(v->p ? (const char *)v->p : "null"); break;
        case HI_VAL_RECORD: hi_print_str("<record>"); break;
        case HI_VAL_JSON: hi_print_str("<json>"); break;
        default: hi_print_str("null"); break;
    }
}

void hi_print_map_fields(hi_int len, const char **keys, const hi_val *values,
                         hi_val_printer print_one) {
    hi_print_str("{");
    for (hi_int i = 0; i < len; i++) {
        if (i > 0) hi_print_str(", ");
        hi_print_str(keys[i]);
        hi_print_str(": ");
        if (print_one != NULL) {
            print_one(&values[i]);
        } else {
            hi_print_str("null");
        }
    }
    hi_print_str("}");
}

/* n08：可空 Map 的打印 / 插值入口（值槽打印器由生成期按 V 选择，0019 不按值传聚合，
 * 所以两个入口都拆成标量字段；null 印 "null"，不读缺失载荷）。 */
void hi_print_opt_map_fields(int has, hi_int len, const char **keys, const hi_val *values,
                             hi_val_printer print_one) {
    if (has) {
        hi_print_map_fields(len, keys, values, print_one);
    } else {
        hi_print_str("null");
    }
}

/* 插值 / 拼接：V 被闸门限为 Integer / Text / Boolean，它们的值槽标签与静态 V 恒一致，
 * 所以按动态标签写池与 val_printer 的静态打印逐字节相同（复用同一份
 * hi_fmt_val_display，不另写一套格式化）。 */
void hi_fmt_opt_map_display(char *slot, int has, hi_int len, const char **keys,
                            const hi_val *values) {
    if (!has) {
        hi_fmt_str(slot, "null");
        return;
    }
    hi_fmt_str(slot, "{");
    for (hi_int i = 0; i < len; i++) {
        if (i > 0) hi_fmt_str(slot, ", ");
        hi_fmt_str(slot, keys[i]);
        hi_fmt_str(slot, ": ");
        hi_fmt_val_display(slot, &values[i]);
    }
    hi_fmt_str(slot, "}");
}

/* 键的位置；-1 表示缺失。 */
hi_int hi_map_find(hi_int len, const char **keys, const char *key) {
    for (hi_int i = 0; i < len; i++) {
        if (strcmp(keys[i], key) == 0) return i;
    }
    return -1;
}

hi_int hi_map_has(hi_int len, const char **keys, const char *key) {
    return hi_map_find(len, keys, key) >= 0 ? 1 : 0;
}

/* 返回 1 表示命中，0 表示缺失——用出参传递，避免与合法值混淆。 */
hi_int hi_map_try_get_ptr(hi_int len, const char **keys, const hi_val *values,
                          const char *key, hi_val *out) {
    hi_int at = hi_map_find(len, keys, key);
    if (at < 0) {
        if (out != NULL) *out = hi_val_none();
        return 0;
    }
    if (out != NULL) *out = values[at];
    return 1;
}

/* keys() 的结果是字符串列表，直接复用 hi_slist 的排序/join（见 0023） */
const char **hi_map_keys(hi_int len, const char **keys) {
    const char **out = (const char **)hi_run_alloc(sizeof(const char *) * (len > 0 ? len : 1));
    if (!out) { fputs("内存分配失败\n", stderr); exit(1); }
    for (hi_int i = 0; i < len; i++) out[i] = keys[i];
    return out;
}

/* 标量版 map 入口，供 LLVM 后端使用（结构体按值传参会踩 ABI，见 0019）。 */
const char **hi_map_keys_ptr(hi_int len, const char **keys) {
    return hi_map_keys(len, keys);
}

/* set / remove 一律产出**新数组**，入参的键值数组永不改写，
 * 因此调用方手里的旧 Map 仍然可用（见 map.md「更新一律返回新 Map」）。 */
void hi_map_set_ptr(hi_int len, const char **keys, const hi_val *values,
                    const char *key, const hi_val *value,
                    hi_int *out_len, const char ***out_keys, hi_val **out_values) {
    hi_int at = hi_map_find(len, keys, key);
    hi_int n = at >= 0 ? len : len + 1;
    const char **out_k = (const char **)hi_run_alloc(sizeof(const char *) * (n > 0 ? n : 1));
    hi_val *out_v = (hi_val *)hi_run_alloc(sizeof(hi_val) * (n > 0 ? n : 1));
    if (out_k == NULL || out_v == NULL) {
        fputs("运行时错误: 内存不足\n", stderr);
        exit(1);
    }
    for (hi_int i = 0; i < len; i++) {
        out_k[i] = keys[i];
        out_v[i] = values[i];
    }
    if (at >= 0) {
        out_v[at] = *value;
    } else {
        out_k[len] = key;
        out_v[len] = *value;
    }
    *out_len = n;
    *out_keys = out_k;
    *out_values = out_v;
}

void hi_map_remove_ptr(hi_int len, const char **keys, const hi_val *values,
                       const char *key,
                       hi_int *out_len, const char ***out_keys, hi_val **out_values) {
    hi_int at = hi_map_find(len, keys, key);
    hi_int n = at < 0 ? len : len - 1;
    const char **out_k = (const char **)hi_run_alloc(sizeof(const char *) * (n > 0 ? n : 1));
    hi_val *out_v = (hi_val *)hi_run_alloc(sizeof(hi_val) * (n > 0 ? n : 1));
    if (out_k == NULL || out_v == NULL) {
        fputs("运行时错误: 内存不足\n", stderr);
        exit(1);
    }
    hi_int w = 0;
    for (hi_int i = 0; i < len; i++) {
        if (i == at) continue;
        out_k[w] = keys[i];
        out_v[w] = values[i];
        w += 1;
    }
    *out_len = n;
    *out_keys = out_k;
    *out_values = out_v;
}

/* mapValues(f)：键不动、值逐个变换。f 是生成代码给的桥接函数
 * （把值槽拆成 V、调用用户 lambda、再把结果装成 V2 的槽），
 * 运行时因此不需要知道 V / V2 是什么。
 *
 * 回调刻意用「出参 + 入参指针」而不是 hi_val 按值：结构体按值传参在
 * Windows x64 上 C 与手写 IR 的约定不一致（见 0019 的同类教训）。 */
typedef void (*hi_val_map_fn)(hi_val *out, const hi_val *in);

hi_val *hi_map_map_values(hi_int len, const hi_val *values, hi_val_map_fn f) {
    hi_val *out = hi_vals(len);
    for (hi_int i = 0; i < len; i++) {
        f(&out[i], &values[i]);
    }
    return out;
}

/* values()：按 V 的静态类型取出一份快照。只有有对应列表类型的 V 才提供
 * （Integer → hi_ilist、Text → hi_slist、记录 → hi_rlist；见 map.md）。 */
void hi_map_values_ints(hi_int len, const hi_val *values, hi_int **out) {
    hi_int *items = (hi_int *)hi_run_alloc(sizeof(hi_int) * (len > 0 ? len : 1));
    if (items == NULL) { fputs("运行时错误: 内存不足\n", stderr); exit(1); }
    for (hi_int i = 0; i < len; i++) items[i] = values[i].i;
    *out = items;
}

void hi_map_values_texts(hi_int len, const hi_val *values, const char ***out) {
    const char **items = (const char **)hi_run_alloc(sizeof(const char *) * (len > 0 ? len : 1));
    if (items == NULL) { fputs("运行时错误: 内存不足\n", stderr); exit(1); }
    for (hi_int i = 0; i < len; i++) items[i] = values[i].p ? (const char *)values[i].p : "";
    *out = items;
}

void hi_map_values_objs(hi_int len, const hi_val *values, void ***out) {
    void **items = (void **)hi_run_alloc(sizeof(void *) * (len > 0 ? len : 1));
    if (items == NULL) { fputs("运行时错误: 内存不足\n", stderr); exit(1); }
    for (hi_int i = 0; i < len; i++) items[i] = values[i].p;
    *out = items;
}

/* ---- 通用值槽列表（List<Number> / List<Boolean>）----
 * hi_ilist / hi_slist 都是"强类型"列表：元素类型决定存储。Number / Boolean
 * 没有这样的存储（Boolean 在 C 侧是 int，混进 hi_ilist 会打印成 1/0），
 * 因此给它们一份**带标签的值槽列表**：元素就是 hi_val，标签仍由生成代码
 * 按 V 的静态类型读写（与 Map 的值槽同一套规则，见 map.md）。 */
typedef struct {
    hi_int len;
    hi_val *items;
} hi_vlist;

/* values() 的槽快照：元素就是 Map 里那份 hi_val，逐个拷贝。 */
void hi_map_values_slots(hi_int len, const hi_val *values, hi_val **out) {
    hi_val *items = (hi_val *)hi_run_alloc(sizeof(hi_val) * (len > 0 ? len : 1));
    if (items == NULL) { fputs("运行时错误: 内存不足\n", stderr); exit(1); }
    for (hi_int i = 0; i < len; i++) items[i] = values[i];
    *out = items;
}

/* 打印：与解释器的 Value::Display 一致（"[3.5, 4]"），元素打印器由生成代码给。 */
void hi_print_vlist_fields(hi_int len, const hi_val *items, hi_val_printer print_one) {
    hi_print_str("[");
    for (hi_int i = 0; i < len; i++) {
        if (i > 0) hi_print_str(", ");
        if (print_one != NULL) {
            print_one(&items[i]);
        } else {
            hi_print_val_any(&items[i]);
        }
    }
    hi_print_str("]");
}
/* ---- hi_ilist → hi_vlist 的元素包装（数值加宽在列表上）----
 *
 * 语言层 List<Integer> 可以当 List<Number> 用（check.rs 的 is_sub_vty 明确承诺），
 * 解释器也真的能跑；但两个 C 表示不同：整数列表是 hi_ilist（元素裸 hi_int），
 * 数值列表是 hi_vlist（元素是带标签的 hi_val）。所以调用点的形参落位必须
 * **逐元素包装**——直接把 hi_ilist 塞过去，clang 只会说
 * "passing 'hi_ilist' to parameter of incompatible type 'hi_vlist'"，离根因两跳。
 *
 * 标签与 Map 值槽**同一套规则**（生成代码 ir_to_c::box_value 发的就是这一条）：
 * Integer 落 HI_VAL_INT，载荷在字段 i。**不要另发明标签值。**
 *
 * 出参形式是给 LLVM 后端用的：16 字节聚合按值跨越运行时边界在 Windows x64 上
 * 与 C 的 ABI 不一致（见 0019），那边只拿到 %hi_val* 自己拼结构。 */
void hi_vlist_of_ilist_slots(hi_int len, const hi_int *items, hi_val **out) {
    hi_int count = len > 0 ? len : 1;
    hi_val *values = (hi_val *)hi_run_calloc(count, (hi_int)sizeof(hi_val));
    if (values == NULL) { fputs("运行时错误: 内存不足\n", stderr); exit(1); }
    for (hi_int i = 0; i < len; i++) {
        values[i].kind = HI_VAL_INT;
        values[i].i = items[i];
        values[i].f = 0.0;
        values[i].p = NULL;
    }
    *out = values;
}

hi_vlist hi_vlist_of_ilist(hi_int len, const hi_int *items) {
    hi_vlist list;
    list.len = len;
    list.items = NULL;
    hi_vlist_of_ilist_slots(len, items, &list.items);
    return list;
}

/* ---- MapEntry 列表：`Map.entries()` 的产物 / `Map.from` 的入参 ----
 * 见 docs/stdlib/core/map.md：`List<MapEntry<K, V>>` 与 `Map<K, V>` 是同一个
 * 「键数组 + 值数组」形状，只是成员语义不同（前者是 list，后者是 map）。
 * 元素按 (key, value) 逐对存放，与 hi_map 保持一致：字符串键、hi_val 值。 */
typedef struct {
    hi_int len;
    const char **keys;
    hi_val *values;
} hi_entries;

/* 与解释器的 Value::Display 逐字节一致：
 *   [MapEntry { key: a, value: 1 }, MapEntry { key: b, value: 2 }] */
void hi_print_entries_fields(hi_int len, const char **keys, const hi_val *values,
                             hi_val_printer print_one) {
    hi_print_str("[");
    for (hi_int i = 0; i < len; i++) {
        if (i > 0) hi_print_str(", ");
        hi_print_str("MapEntry { key: ");
        hi_print_str(keys[i]);
        hi_print_str(", value: ");
        if (print_one != NULL) {
            print_one(&values[i]);
        } else {
            hi_print_str("null");
        }
        hi_print_str(" }");
    }
    hi_print_str("]");
}

/* Map.from(entries)：重复键后者胜（见 map.md 函数表）。
 * 与解释器同一策略：先删掉同键的旧条目，再把新条目追加到末尾——
 * 因此重复键的位置是它**最后一次**出现的位置。 */
void hi_map_from_entries_ptr(hi_int len, const char **keys, const hi_val *values,
                             hi_int *out_len, const char ***out_keys, hi_val **out_values) {
    const char **out_k = (const char **)hi_run_alloc(sizeof(const char *) * (len > 0 ? len : 1));
    hi_val *out_v = (hi_val *)hi_run_alloc(sizeof(hi_val) * (len > 0 ? len : 1));
    if (out_k == NULL || out_v == NULL) {
        fputs("运行时错误: 内存不足\n", stderr);
        exit(1);
    }
    hi_int n = 0;
    for (hi_int i = 0; i < len; i++) {
        const char *key = keys[i];
        hi_val value = values[i];
        hi_int found = -1;
        for (hi_int j = 0; j < n; j++) {
            if (strcmp(out_k[j], key) == 0) {
                found = j;
                break;
            }
        }
        if (found >= 0) {
            for (hi_int j = found; j + 1 < n; j++) {
                out_k[j] = out_k[j + 1];
                out_v[j] = out_v[j + 1];
            }
            n -= 1;
        }
        out_k[n] = key;
        out_v[n] = value;
        n += 1;
    }
    *out_len = n;
    *out_keys = out_k;
    *out_values = out_v;
}
/* ---- 迭代管道（见 0023）----
 * 后端把 .iter() 链按「急切求值」实现：每个算子立刻产出新列表。
 * 这与解释器的惰性语义在**无副作用**的程序上等价；有副作用的 lambda
 * 配上 take 时会有差异，已在 0023 记为已知限制。 */

hi_ilist hi_list_take_fields(hi_int len, hi_int *items, hi_int count) {
    if (count < 0) count = 0;
    if (count > len) count = len;
    hi_int *out = (hi_int *)hi_run_alloc(sizeof(hi_int) * (count > 0 ? count : 1));
    if (!out) { fputs("内存分配失败\n", stderr); exit(1); }
    for (hi_int i = 0; i < count; i++) out[i] = items[i];
    hi_ilist result;
    result.len = count;
    result.items = out;
    return result;
}

hi_ilist hi_list_drop_fields(hi_int len, hi_int *items, hi_int count) {
    if (count < 0) count = 0;
    if (count > len) count = len;
    hi_int rest = len - count;
    hi_int *out = (hi_int *)hi_run_alloc(sizeof(hi_int) * (rest > 0 ? rest : 1));
    if (!out) { fputs("内存分配失败\n", stderr); exit(1); }
    for (hi_int i = 0; i < rest; i++) out[i] = items[count + i];
    hi_ilist result;
    result.len = rest;
    result.items = out;
    return result;
}

/* chunk(n) -> List<List<Integer>>：每块复制一份，末块可短。
 * n <= 0 夹到 1（与解释器 `Step::Chunk((*n).max(1))` 同一条口径）。 */
hi_illist hi_list_chunk_fields(hi_int len, hi_int *items, hi_int size) {
    if (size <= 0) size = 1;
    hi_int chunks = len > 0 ? (len + size - 1) / size : 0;
    hi_illist out;
    out.len = chunks;
    out.items = (hi_ilist *)hi_run_alloc(sizeof(hi_ilist) * (chunks > 0 ? chunks : 1));
    if (!out.items) { fputs("内存分配失败\n", stderr); exit(1); }
    for (hi_int c = 0; c < chunks; c++) {
        hi_int from = c * size;
        hi_int to = from + size;
        if (to > len) to = len;
        hi_int count = to - from;
        hi_int *block = (hi_int *)hi_run_alloc(sizeof(hi_int) * (count > 0 ? count : 1));
        if (!block) { fputs("内存分配失败\n", stderr); exit(1); }
        for (hi_int i = 0; i < count; i++) block[i] = items[from + i];
        out.items[c].len = count;
        out.items[c].items = block;
    }
    return out;
}

/* 指针版，供 LLVM 后端使用（元素数组 + 长度）。 */
hi_ilist *hi_list_chunk_ptr(hi_int len, hi_int *items, hi_int size, hi_int *out_len) {
    hi_illist chunks = hi_list_chunk_fields(len, items, size);
    *out_len = chunks.len;
    return chunks.items;
}

hi_ilist hi_list_repeat(hi_int value, hi_int count) {
    if (count < 0) count = 0;
    hi_int *out = (hi_int *)hi_run_alloc(sizeof(hi_int) * (count > 0 ? count : 1));
    if (!out) { fputs("内存分配失败\n", stderr); exit(1); }
    for (hi_int i = 0; i < count; i++) out[i] = value;
    hi_ilist result;
    result.len = count;
    result.items = out;
    return result;
}

/* chunk：把列表按大小切块，结果写成「扁平数组 + 每块长度」。
 * 嵌套列表在 C 侧没有表示，这里用两个平行数组承载，由调用方负责成对读取。 */
hi_int *hi_list_chunk_flat(hi_int len, hi_int *items, hi_int size, hi_int *out_len, hi_int *out_chunks) {
    if (size <= 0) size = 1;
    hi_int chunks = (len + size - 1) / size;
    *out_chunks = chunks;
    hi_int *out = (hi_int *)hi_run_alloc(sizeof(hi_int) * (len > 0 ? len : 1));
    if (!out) { fputs("内存分配失败\n", stderr); exit(1); }
    for (hi_int i = 0; i < len; i++) out[i] = items[i];
    *out_len = len;
    return out;
}

/* 指针版迭代算子，供 LLVM 后端使用。 */
hi_int *hi_list_take_ptr(hi_int len, hi_int *items, hi_int count, hi_int *out_len) {
    if (count < 0) count = 0;
    if (count > len) count = len;
    hi_int *out = (hi_int *)hi_run_alloc(sizeof(hi_int) * (count > 0 ? count : 1));
    if (!out) { fputs("内存分配失败\n", stderr); exit(1); }
    for (hi_int i = 0; i < count; i++) out[i] = items[i];
    *out_len = count;
    return out;
}

hi_int *hi_list_drop_ptr(hi_int len, hi_int *items, hi_int count, hi_int *out_len) {
    if (count < 0) count = 0;
    if (count > len) count = len;
    hi_int rest = len - count;
    hi_int *out = (hi_int *)hi_run_alloc(sizeof(hi_int) * (rest > 0 ? rest : 1));
    if (!out) { fputs("内存分配失败\n", stderr); exit(1); }
    for (hi_int i = 0; i < rest; i++) out[i] = items[count + i];
    *out_len = rest;
    return out;
}

hi_int *hi_list_repeat_ptr(hi_int value, hi_int count, hi_int *out_len) {
    if (count < 0) count = 0;
    hi_int *out = (hi_int *)hi_run_alloc(sizeof(hi_int) * (count > 0 ? count : 1));
    if (!out) { fputs("内存分配失败\n", stderr); exit(1); }
    for (hi_int i = 0; i < count; i++) out[i] = value;
    *out_len = count;
    return out;
}

/* 带初值的定长列表（见 0028）：初值只求值一次，再复制到每个槽。 */
hi_int *hi_list_filled(hi_int len, hi_int value) {
    hi_int *items = (hi_int *)hi_run_alloc(sizeof(hi_int) * (len > 0 ? len : 1));
    if (!items) { fputs("内存分配失败\n", stderr); exit(1); }
    for (hi_int i = 0; i < len; i++) items[i] = value;
    return items;
}

/* 共享单元（见 0028）：advance 取旧值再推进 / 先推进再取值，jump 直接设定。 */
typedef struct { hi_int value; } hi_cell;

hi_cell *hi_cell_new(hi_int v) {
    hi_cell *cell = (hi_cell *)hi_run_alloc((hi_int)sizeof(hi_cell));
    if (!cell) { fputs("内存分配失败\n", stderr); exit(1); }
    cell->value = v;
    return cell;
}

hi_int hi_cell_after(hi_cell *cell, hi_int step) {
    hi_int old = cell->value;
    cell->value += step;
    return old;
}

hi_int hi_cell_before(hi_cell *cell, hi_int step) {
    cell->value += step;
    return cell->value;
}

hi_int hi_cell_jump(hi_cell *cell, hi_int value) {
    cell->value = value;
    return value;
}

/* ---- 纯函数类静态方法（Integer / Math，见 0030）---- */

/* Integer.tryParse 的返回形态：失败对应解释器的 null。 */
typedef struct {
    int has;
    hi_int value;
} hi_opt_int;

/* 判空入口：`x == null` 判的是「有没有值」，不拿载荷与 0 比。
 * 走函数而不是 `({ … })` 语句表达式——后者是 GNU 扩展，放进实参位置时 clang 会拒。 */
int hi_opt_int_has(hi_opt_int value) {
    return value.has;
}

void hi_print_opt_int(hi_opt_int value) {
    if (value.has) {
        hi_print_int(value.value);
    } else {
        hi_print_str("null");
    }
}

void hi_print_opt_int_fields(int has, hi_int value) {
    hi_opt_int option;
    option.has = has;
    option.value = value;
    hi_print_opt_int(option);
}

/* `.indexOf(p)`（`text.md:26`）：**grapheme（码点）下标**，找不到给「无值」。
 *
 * 与解释器同一口径：先 `strstr` 找字节位置，再数它前面有多少个码点
 * （`text[..byte].chars().count()`）。**不是字节下标** —— 那会与
 * `count(.inByte)` / `count(.inGrapheme)` 的分工冲突。
 *
 * 可空整数的落法：C 侧直接返回聚合 `hi_opt_int`（C 内部结构体返回值没问题）；
 * LLVM 侧走 `_ptr` 出参（0019：跨语言的聚合返回值不可靠）。 */
hi_opt_int hi_str_index_of(const char *text, const char *needle) {
    hi_opt_int out;
    out.has = 0;
    out.value = 0;
    if (!text || !needle) return out;
    const char *hit = strstr(text, needle);
    if (!hit) return out;
    hi_int index = 0;
    size_t at = 0;
    while (text + at < hit) {
        at += hi_str_step(text, at);
        index++;
    }
    out.has = 1;
    out.value = index;
    return out;
}

/* LLVM 侧的同一语义：聚合拆成两个出参。 */
void hi_str_index_of_ptr(const char *text, const char *needle, int *has, hi_int *value) {
    hi_opt_int option = hi_str_index_of(text, needle);
    *has = option.has;
    *value = option.value;
}

/* 语言层 Number? / Boolean? 的聚合表示：与 hi_opt_int 逐字段同构
 * （{ 标志, 载荷 }），也与 ir_to_llvm 的 %hi_opt_float / %hi_opt_bool 同构。
 * 缺失时打印器写 "null"——这正是解释器对缺失可空的输出，退回载荷会静默印 0。 */
typedef struct {
    int has;
    hi_float value;
} hi_opt_float;

typedef struct {
    int has;
    int value;
} hi_opt_bool;

void hi_print_opt_float(hi_opt_float value) {
    if (value.has) {
        hi_print_float(value.value);
    } else {
        hi_print_str("null");
    }
}

void hi_print_opt_bool(hi_opt_bool value) {
    if (value.has) {
        hi_print_bool(value.value);
    } else {
        hi_print_str("null");
    }
}

int hi_opt_float_has(hi_opt_float value) {
    return value.has;
}

int hi_opt_bool_has(hi_opt_bool value) {
    return value.has;
}

static int hi_is_ascii_space(char c) {
    return c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\f' || c == '\v';
}

/* 十进制解析：先按 Rust 的 trim() 去掉两端空白，再允许前导 + / -。
 * 失败返回 0；成功写入 out 并返回 1。 */
static int hi_parse_int64(const char *text, hi_int *out) {
    const char *begin = text;
    const char *end = text + strlen(text);
    while (begin < end && hi_is_ascii_space(*begin)) begin++;
    while (end > begin && hi_is_ascii_space(end[-1])) end--;
    int negative = 0;
    if (begin < end && (*begin == '+' || *begin == '-')) {
        negative = (*begin == '-');
        begin++;
    }
    if (begin == end) return 0;
    const unsigned long long limit =
        negative ? 9223372036854775808ULL : 9223372036854775807ULL;
    unsigned long long acc = 0;
    for (const char *p = begin; p < end; p++) {
        unsigned char c = (unsigned char)*p;
        if (c < '0' || c > '9') return 0;
        unsigned digit = (unsigned)(c - '0');
        if (acc > (limit - digit) / 10ULL) return 0;
        acc = acc * 10ULL + digit;
    }
    if (!negative) {
        *out = (hi_int)acc;
    } else if (acc == 9223372036854775808ULL) {
        *out = (-9223372036854775807LL - 1);
    } else {
        *out = -(hi_int)acc;
    }
    return 1;
}

/* 错误信息与解释器一致：无法解析整数: <trim 后的原文>。
 *
 * **运行边界 arena**（ADR 0040 P2 / issue #23，memory-s6）。这条文本是
 * `Integer.parse` / `Number.parse` 失败载荷（`hi_result.error` / `hi_fresult.error`）
 * 的**唯一**来源，形状与 S3 的正则 / Json 临时文本完全一样：**不 realloc、也不 free**，
 * 运行时不掌握别名数量（打印、插值、存进记录 / 列表都可以）。所以它从
 * `hi_run_alloc` 分配、由 `main` 末尾的 `hi_run_arena_release()` / `atexit` 兜底
 * 统一归还。
 *
 * **不要**与同文件的 `hi_parse_f64` 那份临时 `buffer` 混为一谈：那份在 `strtod`
 * 之后立刻 `free`，是自己管理生命周期的 libc 块；把 arena 块交给 libc `free` 是
 * 堆损坏（块头被当成用户数据），不是「多释放一次」。 */
static char *hi_parse_error_text(const char *prefix, const char *text) {
    const char *begin = text;
    const char *end = text + strlen(text);
    while (begin < end && hi_is_ascii_space(*begin)) begin++;
    while (end > begin && hi_is_ascii_space(end[-1])) end--;
    size_t prefix_len = strlen(prefix);
    size_t body_len = (size_t)(end - begin);
    char *out = (char *)hi_run_alloc((hi_int)(prefix_len + body_len + 1));
    /* `hi_run_alloc` 失败时已打印错误并 `exit(1)`；这个判断与其余 arena 调用点同形，
     * 只是防御「入口以后改成返回 NULL」的改动。 */
    if (!out) {
        fputs("内存分配失败\n", stderr);
        exit(1);
    }
    memcpy(out, prefix, prefix_len);
    memcpy(out + prefix_len, begin, body_len);
    out[prefix_len + body_len] = '\0';
    return out;
}

hi_result hi_parse_int_result(const char *text) {
    hi_result result;
    hi_int value = 0;
    if (hi_parse_int64(text, &value)) {
        result.is_err = 0;
        result.value = value;
        result.error = NULL;
    } else {
        result.is_err = 1;
        result.value = 0;
        result.error = hi_parse_error_text("无法解析整数: ", text);
    }
    return result;
}

hi_opt_int hi_parse_int_opt(const char *text) {
    hi_opt_int option;
    option.value = 0;
    option.has = hi_parse_int64(text, &option.value);
    return option;
}

/* 标量出参版本，供 LLVM 后端使用（避免结构体按值返回踩 ABI，见 0019）。 */
void hi_parse_int_result_ptr(const char *text, int *is_err, hi_int *value, const char **error) {
    hi_result result = hi_parse_int_result(text);
    *is_err = result.is_err;
    *value = result.value;
    *error = result.error;
}

void hi_parse_int_opt_ptr(const char *text, int *has, hi_int *value) {
    hi_opt_int option = hi_parse_int_opt(text);
    *has = option.has;
    *value = option.value;
}

hi_int hi_math_abs_int(hi_int value) {
    return value < 0 ? -value : value;
}

double hi_math_abs_float(double value) {
    return fabs(value);
}

/* Rust 的 f64::round 是「远离零」取整，C 的 round 同义。 */
hi_int hi_math_round_float(double value) {
    return (hi_int)round(value);
}

/* ---- Math：标量函数与整数数论（见 docs/stdlib/core/math.md）----
 * 错误文案与解释器逐字一致；整数结果上限对齐 hi_int（i64），
 * 超出时与解释器一样返回错误 / 运行时错误，而不是静默回绕。 */

#define HI_INT_MAX 9223372036854775807LL

/* 运行时错误：带行号，与解释器 stderr 的 `行号: 消息` 完全一致。 */
void hi_runtime_error(hi_int line, const char *message) {
    fprintf(stderr, "%lld: %s\n", (long long)line, message);
    exit(1);
}

hi_int hi_math_clamp_int(hi_int x, hi_int lo, hi_int hi, hi_int line) {
    if (lo > hi) hi_runtime_error(line, "clamp 的下界不能大于上界");
    return x < lo ? lo : (x > hi ? hi : x);
}

double hi_math_clamp_float(double x, double lo, double hi, hi_int line) {
    if (lo > hi) hi_runtime_error(line, "clamp 的下界不能大于上界");
    return x < lo ? lo : (x > hi ? hi : x);
}

hi_int hi_math_sign_int(hi_int value) {
    return value > 0 ? 1 : (value < 0 ? -1 : 0);
}

hi_int hi_math_sign_float(double value) {
    return value > 0.0 ? 1 : (value < 0.0 ? -1 : 0);
}

hi_int hi_math_floor_float(double value) { return (hi_int)floor(value); }
hi_int hi_math_ceil_float(double value) { return (hi_int)ceil(value); }
hi_int hi_math_trunc_float(double value) { return (hi_int)trunc(value); }

/* Result<Number, MathError> 的返回形态。 */
typedef struct {
    int is_err;
    double value;
    const char *error;
} hi_fresult;

void hi_print_fresult(hi_fresult result) {
    if (result.is_err) {
        hi_print_str("Err(");
        hi_print_str(result.error ? result.error : "null");
        hi_print_str(")");
    } else {
        hi_print_str("Ok(");
        hi_print_float(result.value);
        hi_print_str(")");
    }
}

void hi_print_fresult_fields(int is_err, double value, const char *error) {
    hi_fresult result;
    result.is_err = is_err;
    result.value = value;
    result.error = error;
    hi_print_fresult(result);
}

/* ---- Number.parse / Number.tryParse（十进制浮点）----
 *
 * 语义对齐解释器：`text_arg` 先 trim，再走 Rust 的 `str::parse::<f64>()`。
 * 与整数那份（hi_parse_int64）同一套形状，差别只有两点：
 *   - 这里是浮点（strtod），并**显式拒绝** Rust 不接受的写法（0x 前缀的十六进制、
 *     nan(...) 带括号形式）——strtod 接受它们，放过就是「能跑但语义比解释器宽」；
 *   - `parse` 的失败载荷是 `Result<Number, ParseError>`（hi_fresult），
 *     `tryParse` 的失败是 `Number?` 的缺失（hi_opt_float）。 */
static int hi_parse_f64(const char *text, hi_float *out) {
    const char *begin = text;
    const char *end = text + strlen(text);
    while (begin < end && hi_is_ascii_space(*begin)) begin++;
    while (end > begin && hi_is_ascii_space(end[-1])) end--;
    if (begin == end) return 0;
    const char *digits = begin;
    if (*digits == '+' || *digits == '-') digits++;
    if (digits == end) return 0;
    /* Rust 不收十六进制浮点，strtod 收（"0x1p3" → 8.0）。 */
    if (digits[0] == '0' && (digits + 1) < end && (digits[1] == 'x' || digits[1] == 'X')) {
        return 0;
    }
    /* Rust 的 "nan" 后面不许带括号（strtod 的 "nan(...)" 会整段吃掉）。 */
    if ((end - digits) > 3 && (digits[0] == 'n' || digits[0] == 'N') &&
        (digits[1] == 'a' || digits[1] == 'A') && (digits[2] == 'n' || digits[2] == 'N') &&
        digits[3] == '(') {
        return 0;
    }
    size_t len = (size_t)(end - begin);
    char *buffer = (char *)malloc(len + 1);
    if (!buffer) {
        fputs("内存分配失败\n", stderr);
        exit(1);
    }
    memcpy(buffer, begin, len);
    buffer[len] = '\0';
    char *stop = NULL;
    double value = strtod(buffer, &stop);
    /* 必须把**整段**都吃掉：strtod 遇到第一个非法字符就停，剩下的部分不能不算错。 */
    int ok = (stop == buffer + len);
    free(buffer);
    if (!ok) return 0;
    *out = (hi_float)value;
    return 1;
}

hi_fresult hi_parse_float_result(const char *text) {
    hi_fresult result;
    hi_float value = 0.0;
    if (hi_parse_f64(text, &value)) {
        result.is_err = 0;
        result.value = value;
        result.error = NULL;
    } else {
        result.is_err = 1;
        result.value = 0.0;
        result.error = hi_parse_error_text("无法解析数值: ", text);
    }
    return result;
}

hi_opt_float hi_parse_float_opt(const char *text) {
    hi_opt_float option;
    option.value = 0.0;
    option.has = hi_parse_f64(text, &option.value);
    return option;
}

/* 标量出参版本，供 LLVM 后端使用（0019：聚合返回值跨语言 ABI 不可靠）。 */
void hi_parse_float_result_ptr(const char *text, int *is_err, double *value, const char **error) {
    hi_fresult result = hi_parse_float_result(text);
    *is_err = result.is_err;
    *value = result.value;
    *error = result.error;
}

void hi_parse_float_opt_ptr(const char *text, int *has, double *value) {
    hi_opt_float option = hi_parse_float_opt(text);
    *has = option.has;
    *value = option.value;
}

hi_fresult hi_math_sqrt(double value) {
    hi_fresult result;
    if (value < 0.0) {
        result.is_err = 1;
        result.value = 0.0;
        result.error = "Math.sqrt 的参数不能为负";
    } else {
        result.is_err = 0;
        result.value = sqrt(value);
        result.error = NULL;
    }
    return result;
}

/* 标量出参版本，供 LLVM 后端使用（避免结构体按值返回踩 ABI）。 */
void hi_math_sqrt_ptr(double value, int *is_err, double *out, const char **error) {
    hi_fresult result = hi_math_sqrt(value);
    *is_err = result.is_err;
    *out = result.value;
    *error = result.error;
}

static hi_int hi_math_isqrt_value(hi_int n) {
    if (n < 2) return n;
    hi_int x = (hi_int)sqrt((double)n);
    if (x < 1) x = 1;
    while (x > n / x) x--;
    while ((x + 1) <= n / (x + 1)) x++;
    return x;
}

hi_result hi_math_isqrt(hi_int n) {
    hi_result result;
    if (n < 0) {
        result.is_err = 1;
        result.value = 0;
        result.error = "Math.isqrt 的参数不能为负";
    } else {
        result.is_err = 0;
        result.value = hi_math_isqrt_value(n);
        result.error = NULL;
    }
    return result;
}

void hi_math_isqrt_ptr(hi_int n, int *is_err, hi_int *out, const char **error) {
    hi_result result = hi_math_isqrt(n);
    *is_err = result.is_err;
    *out = result.value;
    *error = result.error;
}

static unsigned long long hi_math_abs_u(hi_int value) {
    return value < 0 ? (unsigned long long)(-(value + 1)) + 1ULL : (unsigned long long)value;
}

static unsigned long long hi_math_gcd_u(unsigned long long a, unsigned long long b) {
    while (b != 0) {
        unsigned long long rest = a % b;
        a = b;
        b = rest;
    }
    return a;
}

hi_int hi_math_gcd(hi_int a, hi_int b) {
    return (hi_int)hi_math_gcd_u(hi_math_abs_u(a), hi_math_abs_u(b));
}

hi_int hi_math_lcm(hi_int a, hi_int b, hi_int line) {
    if (a == 0 || b == 0) return 0;
    unsigned long long ua = hi_math_abs_u(a);
    unsigned long long ub = hi_math_abs_u(b);
    unsigned long long gcd = hi_math_gcd_u(ua, ub);
    unsigned __int128 product = (unsigned __int128)(ua / gcd) * ub;
    if (product > (unsigned __int128)HI_INT_MAX) {
        hi_runtime_error(line, "Math.lcm 结果超出整数范围");
    }
    return (hi_int)product;
}

hi_result hi_math_factorial(hi_int n) {
    hi_result result;
    if (n < 0) {
        result.is_err = 1;
        result.value = 0;
        result.error = "Math.factorial 的参数不能为负";
        return result;
    }
    hi_int acc = 1;
    for (hi_int i = 2; i <= n; i++) {
        if (acc > HI_INT_MAX / i) {
            result.is_err = 1;
            result.value = 0;
            result.error = "Math.factorial 结果超出整数范围";
            return result;
        }
        acc *= i;
    }
    result.is_err = 0;
    result.value = acc;
    result.error = NULL;
    return result;
}

void hi_math_factorial_ptr(hi_int n, int *is_err, hi_int *out, const char **error) {
    hi_result result = hi_math_factorial(n);
    *is_err = result.is_err;
    *out = result.value;
    *error = result.error;
}

hi_result hi_math_binomial(hi_int n, hi_int k) {
    hi_result result;
    if (n < 0) {
        result.is_err = 1;
        result.value = 0;
        result.error = "Math.binomial 的参数不能为负";
        return result;
    }
    if (k < 0 || k > n) {
        result.is_err = 0;
        result.value = 0;
        result.error = NULL;
        return result;
    }
    hi_int kk = (n - k < k) ? (n - k) : k;
    unsigned __int128 value = 1;
    for (hi_int i = 1; i <= kk; i++) {
        value = value * (unsigned __int128)(n - kk + i) / (unsigned __int128)i;
        if (value > (unsigned __int128)HI_INT_MAX) {
            result.is_err = 1;
            result.value = 0;
            result.error = "Math.binomial 结果超出整数范围";
            return result;
        }
    }
    result.is_err = 0;
    result.value = (hi_int)value;
    result.error = NULL;
    return result;
}

void hi_math_binomial_ptr(hi_int n, hi_int k, int *is_err, hi_int *out, const char **error) {
    hi_result result = hi_math_binomial(n, k);
    *is_err = result.is_err;
    *out = result.value;
    *error = result.error;
}

hi_result hi_math_pow_mod(hi_int base, hi_int exp, hi_int modulus) {
    hi_result result;
    if (modulus == 0) {
        result.is_err = 1;
        result.value = 0;
        result.error = "Math.powMod 的模数不能为 0";
        return result;
    }
    if (exp < 0) {
        result.is_err = 1;
        result.value = 0;
        result.error = "Math.powMod 的指数不能为负";
        return result;
    }
    unsigned long long m = hi_math_abs_u(modulus);
    unsigned long long acc = 1 % m;
    unsigned long long factor = hi_math_abs_u(base) % m;
    if (base < 0 && factor != 0) factor = m - factor;
    unsigned long long power = (unsigned long long)exp;
    while (power > 0) {
        if (power & 1ULL) {
            acc = (unsigned long long)((unsigned __int128)acc * factor % m);
        }
        factor = (unsigned long long)((unsigned __int128)factor * factor % m);
        power >>= 1;
    }
    result.is_err = 0;
    result.value = (hi_int)acc;
    result.error = NULL;
    return result;
}

void hi_math_pow_mod_ptr(
    hi_int base, hi_int exp, hi_int modulus, int *is_err, hi_int *out, const char **error
) {
    hi_result result = hi_math_pow_mod(base, exp, modulus);
    *is_err = result.is_err;
    *out = result.value;
    *error = result.error;
}

hi_int hi_math_is_prime(hi_int n) {
    if (n < 2) return 0;
    if (n % 2 == 0) return n == 2;
    if (n % 3 == 0) return n == 3;
    for (hi_int i = 5; i <= n / i; i += 6) {
        if (n % i == 0 || n % (i + 2) == 0) return 0;
    }
    return 1;
}

hi_int *hi_math_primes_ptr(hi_int limit, hi_int *out_len) {
    hi_int count = 0;
    for (hi_int n = 2; n < limit; n++) {
        if (hi_math_is_prime(n)) count++;
    }
    hi_int *items = (hi_int *)hi_run_alloc(sizeof(hi_int) * (count > 0 ? count : 1));
    if (!items) {
        fputs("内存分配失败\n", stderr);
        exit(1);
    }
    hi_int at = 0;
    for (hi_int n = 2; n < limit; n++) {
        if (hi_math_is_prime(n)) items[at++] = n;
    }
    *out_len = count;
    return items;
}

hi_ilist hi_math_primes(hi_int limit) {
    hi_ilist list;
    list.items = hi_math_primes_ptr(limit, &list.len);
    return list;
}

/* 有符号乘法溢出检查：与解释器的 checked_mul 结论一致。 */
static int hi_math_mul_overflow(hi_int a, hi_int b, hi_int *out) {
    if (a == 0 || b == 0) {
        *out = 0;
        return 0;
    }
    if (a == -1 && b == HI_INT_MAX) return 1;
    if (b == -1 && a == HI_INT_MAX) return 1;
    if (a > 0) {
        if (b > 0) {
            if (a > HI_INT_MAX / b) return 1;
        } else if (b < -HI_INT_MAX / a) {
            return 1;
        }
    } else if (b > 0) {
        if (a < -HI_INT_MAX / b) return 1;
    } else if (b < HI_INT_MAX / a) {
        return 1;
    }
    *out = a * b;
    return 0;
}

hi_int hi_math_pow_int(hi_int base, hi_int exp, hi_int line) {
    if (exp < 0) hi_runtime_error(line, "pow 的指数不能为负");
    hi_int acc = 1;
    hi_int factor = base;
    hi_int power = exp;
    while (power > 0) {
        if (power & 1) {
            if (hi_math_mul_overflow(acc, factor, &acc)) {
                hi_runtime_error(line, "pow 的结果超出整数范围");
            }
        }
        power >>= 1;
        if (power > 0 && hi_math_mul_overflow(factor, factor, &factor)) {
            hi_runtime_error(line, "pow 的结果超出整数范围");
        }
    }
    return acc;
}

/* ---- Fs / Process / Log 运行时（std 层）----
 * 语义对齐 crates/henosis/src/{fs,process,log}.rs：错误文案、返回形状、级别阈值全部照抄。
 * 文件系统在 Windows 上用宽字符 API（路径按 UTF-8 传入），错误码因此与 Rust 的
 * io::Error（GetLastError）一致；POSIX 上用 fopen/opendir 与 errno。 */

typedef struct {
    int has;
    const char *value;
} hi_opt_str;

int hi_opt_str_has(hi_opt_str value) {
    return value.has;
}

void hi_print_opt_str(hi_opt_str value) {
    if (value.has) {
        hi_print_str(value.value);
    } else {
        hi_print_str("null");
    }
}

void hi_print_opt_str_fields(int has, const char *value) {
    hi_opt_str option;
    option.has = has;
    option.value = value;
    hi_print_opt_str(option);
}

/* ---- 列表成员：取值 / 切片 / 拼接 / 去重 / 聚合终结子 ----
 * 事实源是 docs/stdlib/core/list.md；语义逐条对齐解释器（eval.rs 的 List 分支）：
 * 越界与空表给「无值」（可空聚合的 null），不是崩溃、也不是零值。
 *
 * 返回可空值的入口有**两版**，两个后端各取一份：
 *   - `_fields`：C 后端用，直接返回 hi_opt_* 结构体；
 *   - `_ptr`   ：LLVM 后端用，拆成标量出参——跨语言的聚合返回值在 Windows x64
 *                上不可靠（0019，链接通过、运行访问违例），见 ir_to_llvm.rs 顶部。
 * 纯标量返回（contains / product）只有一份，两版共用。 */

int hi_list_contains_fields(hi_int len, hi_int *items, hi_int needle) {
    for (hi_int i = 0; i < len; i++) {
        if (items[i] == needle) return 1;
    }
    return 0;
}

int hi_slist_contains_fields(hi_int len, const char **items, const char *needle) {
    if (!needle) return 0;
    for (hi_int i = 0; i < len; i++) {
        if (items[i] && strcmp(items[i], needle) == 0) return 1;
    }
    return 0;
}

/* product 的幺元是 1（list.md：空表为 1），与 sum 的 0 对称。 */
hi_int hi_list_product_fields(hi_int len, hi_int *items) {
    hi_int total = 1;
    for (hi_int i = 0; i < len; i++) total *= items[i];
    return total;
}

/* min / max：空表给「无值」——退回载荷就会静默印 0 / 空串。 */
void hi_list_min_ptr(hi_int len, hi_int *items, int *has, hi_int *value) {
    *has = 0;
    *value = 0;
    if (len <= 0) return;
    hi_int best = items[0];
    for (hi_int i = 1; i < len; i++) {
        if (items[i] < best) best = items[i];
    }
    *has = 1;
    *value = best;
}

void hi_list_max_ptr(hi_int len, hi_int *items, int *has, hi_int *value) {
    *has = 0;
    *value = 0;
    if (len <= 0) return;
    hi_int best = items[0];
    for (hi_int i = 1; i < len; i++) {
        if (items[i] > best) best = items[i];
    }
    *has = 1;
    *value = best;
}

hi_opt_int hi_list_min_fields(hi_int len, hi_int *items) {
    hi_opt_int out;
    hi_list_min_ptr(len, items, &out.has, &out.value);
    return out;
}

hi_opt_int hi_list_max_fields(hi_int len, hi_int *items) {
    hi_opt_int out;
    hi_list_max_ptr(len, items, &out.has, &out.value);
    return out;
}

/* 字符串列表的 min / max：与解释器的 Rust String 序一致（UTF-8 字节序 = strcmp）。 */
void hi_slist_min_ptr(hi_int len, const char **items, int *has, const char **value) {
    *has = 0;
    *value = "";
    if (len <= 0) return;
    const char *best = items[0];
    for (hi_int i = 1; i < len; i++) {
        if (strcmp(items[i], best) < 0) best = items[i];
    }
    *has = 1;
    *value = best;
}

void hi_slist_max_ptr(hi_int len, const char **items, int *has, const char **value) {
    *has = 0;
    *value = "";
    if (len <= 0) return;
    const char *best = items[0];
    for (hi_int i = 1; i < len; i++) {
        if (strcmp(items[i], best) > 0) best = items[i];
    }
    *has = 1;
    *value = best;
}

hi_opt_str hi_slist_min_fields(hi_int len, const char **items) {
    hi_opt_str out;
    hi_slist_min_ptr(len, items, &out.has, &out.value);
    return out;
}

hi_opt_str hi_slist_max_fields(hi_int len, const char **items) {
    hi_opt_str out;
    hi_slist_max_ptr(len, items, &out.has, &out.value);
    return out;
}

/* ---- 取值 / 切片 / 拼接 / 去重（第 2 批）----
 * 语义逐条对齐解释器：
 *   get     越界（含负数）给「无值」，不是崩溃、也不是零值；
 *   slice   左闭右开、两侧越界**钳制**（from < 0 → 0，to > len → len，
 *           to < from → 空表）；
 *   concat  两侧都不修改，返回新表；
 *   distinct 按**首次出现**保序去重。
 * 同样两版：C 后端用 _fields（返回结构体），LLVM 用 _ptr（标量出参），
 * 理由见上面第 1 批的注释。 */

void hi_list_get_ptr(hi_int len, hi_int *items, hi_int index, int *has, hi_int *value) {
    *has = 0;
    *value = 0;
    if (index < 0 || index >= len) return;
    *has = 1;
    *value = items[index];
}

hi_opt_int hi_list_get_fields(hi_int len, hi_int *items, hi_int index) {
    hi_opt_int out;
    hi_list_get_ptr(len, items, index, &out.has, &out.value);
    return out;
}

void hi_slist_get_ptr(hi_int len, const char **items, hi_int index, int *has,
                      const char **value) {
    *has = 0;
    *value = "";
    if (index < 0 || index >= len) return;
    *has = 1;
    *value = items[index];
}

hi_opt_str hi_slist_get_fields(hi_int len, const char **items, hi_int index) {
    hi_opt_str out;
    hi_slist_get_ptr(len, items, index, &out.has, &out.value);
    return out;
}

/* 切片边界的**唯一一份**钳制规则（两种列表共用）。 */
static void hi_slice_bounds(hi_int len, hi_int *from, hi_int *to) {
    if (*from < 0) *from = 0;
    if (*to < 0) *to = 0;
    if (*to > len) *to = len;
    if (*from > *to) *from = *to;
}

hi_int *hi_list_slice_ptr(hi_int len, hi_int *items, hi_int from, hi_int to,
                          hi_int *out_len) {
    hi_slice_bounds(len, &from, &to);
    hi_int count = to - from;
    *out_len = count;
    /* 搬运骨架与 slist / vlist 共用（见 hi_slots_slice）。 */
    return (hi_int *)hi_slots_slice(sizeof(hi_int), items, from, count);
}

hi_ilist hi_list_slice_fields(hi_int len, hi_int *items, hi_int from, hi_int to) {
    hi_ilist out;
    out.items = hi_list_slice_ptr(len, items, from, to, &out.len);
    return out;
}

const char **hi_slist_slice_ptr(hi_int len, const char **items, hi_int from, hi_int to,
                                hi_int *out_len) {
    hi_slice_bounds(len, &from, &to);
    hi_int count = to - from;
    *out_len = count;
    return (const char **)hi_slots_slice(sizeof(const char *), items, from, count);
}

hi_slist hi_slist_slice_fields(hi_int len, const char **items, hi_int from, hi_int to) {
    hi_slist out;
    out.items = hi_slist_slice_ptr(len, items, from, to, &out.len);
    return out;
}

hi_int *hi_list_concat_ptr(hi_int len, hi_int *items, hi_int other_len, hi_int *other_items) {
    /* 拼接骨架与 slist / vlist 共用（见 hi_slots_concat）。 */
    return (hi_int *)hi_slots_concat(sizeof(hi_int), items, len, other_items, other_len);
}

hi_ilist hi_list_concat_fields(hi_int len, hi_int *items, hi_int other_len,
                               hi_int *other_items) {
    hi_ilist out;
    out.len = len + other_len;
    out.items = hi_list_concat_ptr(len, items, other_len, other_items);
    return out;
}

const char **hi_slist_concat_ptr(hi_int len, const char **items, hi_int other_len,
                                 const char **other_items) {
    return (const char **)hi_slots_concat(sizeof(const char *), items, len, other_items,
                                          other_len);
}

hi_slist hi_slist_concat_fields(hi_int len, const char **items, hi_int other_len,
                                const char **other_items) {
    hi_slist out;
    out.len = len + other_len;
    out.items = hi_slist_concat_ptr(len, items, other_len, other_items);
    return out;
}

/* 整数元素的相等器（给共用去重骨架 hi_slots_distinct 用）。 */
static int hi_slot_eq_int(const void *a, const void *b) {
    return *(const hi_int *)a == *(const hi_int *)b;
}

hi_int *hi_list_distinct_ptr(hi_int len, hi_int *items, hi_int *out_len) {
    /* 去重骨架（保首次出现）与 slist / vlist 共用，只有相等器不同。 */
    return (hi_int *)hi_slots_distinct(sizeof(hi_int), items, len, hi_slot_eq_int, out_len);
}

hi_ilist hi_list_distinct_fields(hi_int len, hi_int *items) {
    hi_ilist out;
    out.items = hi_list_distinct_ptr(len, items, &out.len);
    return out;
}

/* 文本元素的相等器：与 hi_slist_contains_fields 同一条判据（NULL 不命中）。 */
static int hi_slot_eq_str(const void *a, const void *b) {
    const char *left = *(const char *const *)a;
    const char *right = *(const char *const *)b;
    if (left == NULL || right == NULL) return left == right;
    return strcmp(left, right) == 0;
}

const char **hi_slist_distinct_ptr(hi_int len, const char **items, hi_int *out_len) {
    return (const char **)hi_slots_distinct(sizeof(const char *), items, len, hi_slot_eq_str,
                                            out_len);
}

hi_slist hi_slist_distinct_fields(hi_int len, const char **items) {
    hi_slist out;
    out.items = hi_slist_distinct_ptr(len, items, &out.len);
    return out;
}

/* ---- mean：可空浮点（第 3 批）----
 * list.md:31 的签名是 xs.mean() -> Number?：空表给 null，非空给**浮点**平均
 * （即使是整数列表，结果也带 .0——与解释器的 Value::Float 一致）。
 * 返回的是 hi_opt_float（{ int has; hi_float value; }），打印走
 * hi_print_opt_float / hi_fmt_opt_float（9d4aaf7），不绕开那两个入口。 */
void hi_list_mean_ptr(hi_int len, hi_int *items, int *has, hi_float *value) {
    *has = 0;
    *value = 0.0;
    if (len <= 0) return;
    hi_float total = 0.0;
    for (hi_int i = 0; i < len; i++) total += (hi_float)items[i];
    *has = 1;
    *value = total / (hi_float)len;
}

hi_opt_float hi_list_mean_fields(hi_int len, hi_int *items) {
    hi_opt_float out;
    hi_list_mean_ptr(len, items, &out.has, &out.value);
    return out;
}

/* ---- hi_vlist（List<Number> / List<Boolean>）的成员入口 ----
 *
 * 元素是**带 kind 标签**的 hi_val：取值按声明 V 宽读，结果按 kind 载回。
 * Number 在语言层是 Integer / Float 的联合（List<Integer> 可以拓宽成
 * List<Number>，元素仍带 Integer 标签），所以：
 *
 *   - sum / product / min / max / get：**结果用 hi_val 承载**。统一按 Float
 *     返回会把整数和印成 3.0（解释器是 3）——那是静默错值，不是表示差异。
 *   - mean：恒为浮点（解释器的 Value::Float），走 hi_opt_float。
 *
 * 归约型入口与 ilist / slist 同一套两版约定：_fields 给 C 后端（返回聚合），
 * _ptr 给 LLVM 后端（标量出参，0019 的 ABI 约束）。纯标量（contains）一份。 */

/* 语言层 Number? / Boolean? 的值槽聚合：{ 标志, 带标签的值槽 }。 */
typedef struct {
    int has;
    hi_val value;
} hi_opt_val;

void hi_print_opt_val(hi_opt_val option) {
    if (option.has) {
        hi_print_val_display(&option.value);
    } else {
        hi_print_str("null");
    }
}

/* 拆字段版：LLVM 后端不能按值传 24 字节聚合（0019），所以传指针。 */
void hi_print_opt_val_ptr(int has, const hi_val *value) {
    if (has && value != NULL) {
        hi_print_val_display(value);
    } else {
        hi_print_str("null");
    }
}

void hi_fmt_opt_val(char *slot, int has, const hi_val *value) {
    if (has && value != NULL) {
        hi_fmt_val_display(slot, value);
    } else {
        hi_fmt_str(slot, "null");
    }
}

int hi_opt_val_has(hi_opt_val option) { return option.has; }

/* 值槽相等：解释器的 Value 相等是「同变体 + 同值」——Int(1) 不等于 Float(1.0)。
 * 记录 / Json 在 hi_vlist 里放不进来（记录走 hi_rlist），这里按指针兜底。 */
/* 非 static：生成的 C 代码也要直接按值槽比较（hi_val 的 == / !=）。 */
int hi_val_slot_equal(const hi_val *a, const hi_val *b) {
    if (a->kind != b->kind) return 0;
    switch (a->kind) {
        case HI_VAL_NONE: return 1;
        case HI_VAL_INT:
        case HI_VAL_BOOL: return a->i == b->i;
        case HI_VAL_FLOAT: return a->f == b->f;
        case HI_VAL_TEXT: {
            const char *left = a->p ? (const char *)a->p : NULL;
            const char *right = b->p ? (const char *)b->p : NULL;
            if (left == NULL || right == NULL) return left == right;
            return strcmp(left, right) == 0;
        }
        default: return a->p == b->p;
    }
}

static int hi_slot_eq_val(const void *a, const void *b) {
    return hi_val_slot_equal((const hi_val *)a, (const hi_val *)b);
}

int hi_vlist_contains_fields(hi_int len, const hi_val *items, const hi_val *needle) {
    if (needle == NULL) return 0;
    for (hi_int i = 0; i < len; i++) {
        if (hi_val_slot_equal(&items[i], needle)) return 1;
    }
    return 0;
}

void hi_vlist_get_ptr(hi_int len, const hi_val *items, hi_int index, int *has,
                      hi_val *value) {
    *has = 0;
    *value = (hi_val){ HI_VAL_NONE, 0, 0.0, 0 };
    if (index < 0 || index >= len) return;
    *has = 1;
    *value = items[index];
}

hi_opt_val hi_vlist_get_fields(hi_int len, const hi_val *items, hi_int index) {
    hi_opt_val out;
    hi_vlist_get_ptr(len, items, index, &out.has, &out.value);
    return out;
}

/* sum：全整数给 Integer 标签的和，出现过 Float 就给 Float 标签的和。
 * 非数值标签是**运行期**拒绝（解释器同一句），不是静默算 0。 */
void hi_vlist_sum_ptr(hi_int len, const hi_val *items, hi_int line, hi_val *out) {
    hi_int int_total = 0;
    hi_float float_total = 0.0;
    int any_float = 0;
    for (hi_int i = 0; i < len; i++) {
        switch (items[i].kind) {
            case HI_VAL_INT:
                int_total += items[i].i;
                float_total += (hi_float)items[i].i;
                break;
            case HI_VAL_FLOAT:
                any_float = 1;
                float_total += items[i].f;
                break;
            default:
                hi_runtime_error(line, "sum 需要数值列表");
        }
    }
    if (any_float) {
        *out = (hi_val){ HI_VAL_FLOAT, 0, float_total, 0 };
    } else {
        *out = (hi_val){ HI_VAL_INT, int_total, 0.0, 0 };
    }
}

hi_val hi_vlist_sum_fields(hi_int len, const hi_val *items, hi_int line) {
    hi_val out;
    hi_vlist_sum_ptr(len, items, line, &out);
    return out;
}

/* product 的幺元是 1（list.md）。解释器只接整数元素——浮点回退会静默变成
 * 浮点乘积，所以这里同样运行期拒绝。 */
void hi_vlist_product_ptr(hi_int len, const hi_val *items, hi_int line, hi_val *out) {
    hi_int total = 1;
    for (hi_int i = 0; i < len; i++) {
        if (items[i].kind != HI_VAL_INT) hi_runtime_error(line, "product 需要整数列表");
        total *= items[i].i;
    }
    *out = (hi_val){ HI_VAL_INT, total, 0.0, 0 };
}

hi_val hi_vlist_product_fields(hi_int len, const hi_val *items, hi_int line) {
    hi_val out;
    hi_vlist_product_ptr(len, items, line, &out);
    return out;
}

/* min / max 的元素序：解释器只比较 Int/Int、Float/Float、Text/Text，
 * 其余（含 Boolean 与整数混浮点）是运行期错误。空表 / 单元素不比较、不报错。 */
static int hi_val_slot_order(const hi_val *a, const hi_val *b, hi_int line,
                             const char *message) {
    if (a->kind != b->kind) hi_runtime_error(line, message);
    switch (a->kind) {
        case HI_VAL_INT:
            if (a->i < b->i) return -1;
            if (a->i > b->i) return 1;
            return 0;
        case HI_VAL_FLOAT:
            if (a->f < b->f) return -1;
            if (a->f > b->f) return 1;
            return 0;
        case HI_VAL_TEXT: {
            const char *left = a->p ? (const char *)a->p : "";
            const char *right = b->p ? (const char *)b->p : "";
            int cmp = strcmp(left, right);
            return cmp < 0 ? -1 : (cmp > 0 ? 1 : 0);
        }
        default:
            hi_runtime_error(line, message);
    }
    return 0;
}

void hi_vlist_min_ptr(hi_int len, const hi_val *items, hi_int line, int *has,
                      hi_val *value) {
    *has = 0;
    *value = (hi_val){ HI_VAL_NONE, 0, 0.0, 0 };
    if (len <= 0) return;
    hi_val best = items[0];
    for (hi_int i = 1; i < len; i++) {
        if (hi_val_slot_order(&items[i], &best, line, "min/max 需要同类型列表") < 0) {
            best = items[i];
        }
    }
    *has = 1;
    *value = best;
}

void hi_vlist_max_ptr(hi_int len, const hi_val *items, hi_int line, int *has,
                      hi_val *value) {
    *has = 0;
    *value = (hi_val){ HI_VAL_NONE, 0, 0.0, 0 };
    if (len <= 0) return;
    hi_val best = items[0];
    for (hi_int i = 1; i < len; i++) {
        if (hi_val_slot_order(&items[i], &best, line, "min/max 需要同类型列表") > 0) {
            best = items[i];
        }
    }
    *has = 1;
    *value = best;
}

hi_opt_val hi_vlist_min_fields(hi_int len, const hi_val *items, hi_int line) {
    hi_opt_val out;
    hi_vlist_min_ptr(len, items, line, &out.has, &out.value);
    return out;
}

hi_opt_val hi_vlist_max_fields(hi_int len, const hi_val *items, hi_int line) {
    hi_opt_val out;
    hi_vlist_max_ptr(len, items, line, &out.has, &out.value);
    return out;
}

/* 排序：三种可比较族（Int / Float / Text）各一个比较器。长度 <= 1 时
 * 解释器一次比较都不做（[true].sorted() 是合法的 [true]），所以判据
 * 必须放在 len > 1 里面，不能按声明 V 一刀切拒绝。 */
static int hi_slot_cmp_val_int(const void *a, const void *b) {
    const hi_val *left = (const hi_val *)a;
    const hi_val *right = (const hi_val *)b;
    if (left->i < right->i) return -1;
    if (left->i > right->i) return 1;
    return 0;
}

static int hi_slot_cmp_val_float(const void *a, const void *b) {
    const hi_val *left = (const hi_val *)a;
    const hi_val *right = (const hi_val *)b;
    /* 解释器用 partial_cmp().unwrap_or(Equal)：NaN 与任何数相等对待。 */
    if (left->f < right->f) return -1;
    if (left->f > right->f) return 1;
    return 0;
}

static int hi_slot_cmp_val_text(const void *a, const void *b) {
    const hi_val *left = (const hi_val *)a;
    const hi_val *right = (const hi_val *)b;
    const char *x = left->p ? (const char *)left->p : "";
    const char *y = right->p ? (const char *)right->p : "";
    return strcmp(x, y);
}

void hi_vlist_sorted_ptr(hi_int len, const hi_val *items, hi_int line, hi_val **out) {
    hi_val *copy = (hi_val *)hi_slots_alloc(sizeof(hi_val), len);
    if (len > 0) memcpy(copy, items, sizeof(hi_val) * (size_t)len);
    if (len > 1) {
        hi_int kind = copy[0].kind;
        if (kind != HI_VAL_INT && kind != HI_VAL_FLOAT && kind != HI_VAL_TEXT) {
            hi_runtime_error(line, "sorted 需要同类型元素");
        }
        for (hi_int i = 1; i < len; i++) {
            if (copy[i].kind != kind) hi_runtime_error(line, "sorted 需要同类型元素");
        }
        int (*cmp)(const void *, const void *) = hi_slot_cmp_val_int;
        if (kind == HI_VAL_FLOAT) cmp = hi_slot_cmp_val_float;
        else if (kind == HI_VAL_TEXT) cmp = hi_slot_cmp_val_text;
        qsort(copy, (size_t)len, sizeof(hi_val), cmp);
    }
    *out = copy;
}

hi_vlist hi_vlist_sorted_fields(hi_int len, const hi_val *items, hi_int line) {
    hi_vlist out;
    out.len = len;
    out.items = NULL;
    hi_vlist_sorted_ptr(len, items, line, &out.items);
    return out;
}

void hi_vlist_clone_ptr(hi_int len, const hi_val *items, hi_val **out) {
    hi_val *copy = (hi_val *)hi_slots_alloc(sizeof(hi_val), len);
    if (len > 0) memcpy(copy, items, sizeof(hi_val) * (size_t)len);
    *out = copy;
}

hi_vlist hi_vlist_clone_fields(hi_int len, const hi_val *items) {
    hi_vlist out;
    out.len = len;
    out.items = NULL;
    hi_vlist_clone_ptr(len, items, &out.items);
    return out;
}

void hi_vlist_slice_ptr(hi_int len, const hi_val *items, hi_int from, hi_int to,
                        hi_int *out_len, hi_val **out) {
    hi_slice_bounds(len, &from, &to);
    hi_int count = to - from;
    *out_len = count;
    *out = (hi_val *)hi_slots_slice(sizeof(hi_val), items, from, count);
}

hi_vlist hi_vlist_slice_fields(hi_int len, const hi_val *items, hi_int from, hi_int to) {
    hi_vlist out;
    out.items = NULL;
    hi_vlist_slice_ptr(len, items, from, to, &out.len, &out.items);
    return out;
}

void hi_vlist_concat_ptr(hi_int len, const hi_val *items, hi_int other_len,
                         const hi_val *other_items, hi_val **out) {
    *out = (hi_val *)hi_slots_concat(sizeof(hi_val), items, len, other_items, other_len);
}

hi_vlist hi_vlist_concat_fields(hi_int len, const hi_val *items, hi_int other_len,
                                const hi_val *other_items) {
    hi_vlist out;
    out.len = len + other_len;
    out.items = NULL;
    hi_vlist_concat_ptr(len, items, other_len, other_items, &out.items);
    return out;
}

void hi_vlist_distinct_ptr(hi_int len, const hi_val *items, hi_int *out_len, hi_val **out) {
    *out = (hi_val *)hi_slots_distinct(sizeof(hi_val), items, len, hi_slot_eq_val, out_len);
}

hi_vlist hi_vlist_distinct_fields(hi_int len, const hi_val *items) {
    hi_vlist out;
    out.items = NULL;
    hi_vlist_distinct_ptr(len, items, &out.len, &out.items);
    return out;
}

/* join：元素按**动态标签**印（解释器是 Value::Display），与列表打印同一判据。 */
char *hi_vlist_join_fields(hi_int len, const hi_val *items, const char *sep) {
    char *slot = hi_fmt_begin();
    for (hi_int i = 0; i < len; i++) {
        if (i > 0) hi_fmt_str(slot, sep);
        hi_fmt_val_display(slot, &items[i]);
    }
    return slot;
}

/* mean：恒为浮点（解释器返回 Value::Float），Number 的整数标签按宽读取。 */
void hi_vlist_mean_ptr(hi_int len, const hi_val *items, hi_int line, int *has,
                       hi_float *value) {
    *has = 0;
    *value = 0.0;
    if (len <= 0) return;
    hi_float total = 0.0;
    for (hi_int i = 0; i < len; i++) {
        if (items[i].kind == HI_VAL_INT || items[i].kind == HI_VAL_FLOAT) {
            total += hi_val_number_of(&items[i]);
        } else {
            hi_runtime_error(line, "mean 需要数值列表");
        }
    }
    *has = 1;
    *value = total / (hi_float)len;
}

hi_opt_float hi_vlist_mean_fields(hi_int len, const hi_val *items, hi_int line) {
    hi_opt_float out;
    hi_vlist_mean_ptr(len, items, line, &out.has, &out.value);
    return out;
}

/* ---- 值槽的算术（Number 的 Integer / Float 联合）----
 * sum / product 的结果是带标签的 hi_val：直接换成 double 会丢掉整数标签
 * （解释器 xs.sum() + 1 给 4，不是 4.0）。所以算术也在值槽上做：
 * 两个 Integer 给 Integer，任一 Float 给 Float——与解释器 add / arith 同一条规则。 */

hi_val hi_val_add_slots(const hi_val *a, const hi_val *b) {
    if (a->kind == HI_VAL_INT && b->kind == HI_VAL_INT) {
        return (hi_val){ HI_VAL_INT, a->i + b->i, 0.0, 0 };
    }
    return (hi_val){ HI_VAL_FLOAT, 0, hi_val_number_of(a) + hi_val_number_of(b), 0 };
}

hi_val hi_val_sub_slots(const hi_val *a, const hi_val *b) {
    if (a->kind == HI_VAL_INT && b->kind == HI_VAL_INT) {
        return (hi_val){ HI_VAL_INT, a->i - b->i, 0.0, 0 };
    }
    return (hi_val){ HI_VAL_FLOAT, 0, hi_val_number_of(a) - hi_val_number_of(b), 0 };
}

hi_val hi_val_mul_slots(const hi_val *a, const hi_val *b) {
    if (a->kind == HI_VAL_INT && b->kind == HI_VAL_INT) {
        return (hi_val){ HI_VAL_INT, a->i * b->i, 0.0, 0 };
    }
    return (hi_val){ HI_VAL_FLOAT, 0, hi_val_number_of(a) * hi_val_number_of(b), 0 };
}

/* 整数除零 / 取模零：解释器在运行期报错（"除零" / "取模零"），这里同一句。 */
hi_val hi_val_div_slots(const hi_val *a, const hi_val *b, hi_int line) {
    if (a->kind == HI_VAL_INT && b->kind == HI_VAL_INT) {
        if (b->i == 0) hi_runtime_error(line, "除零");
        return (hi_val){ HI_VAL_INT, a->i / b->i, 0.0, 0 };
    }
    return (hi_val){ HI_VAL_FLOAT, 0, hi_val_number_of(a) / hi_val_number_of(b), 0 };
}

hi_val hi_val_mod_slots(const hi_val *a, const hi_val *b, hi_int line) {
    if (a->kind == HI_VAL_INT && b->kind == HI_VAL_INT) {
        if (b->i == 0) hi_runtime_error(line, "取模零");
        return (hi_val){ HI_VAL_INT, a->i % b->i, 0.0, 0 };
    }
    hi_runtime_error(line, "取模需要整数");
    return (hi_val){ HI_VAL_NONE, 0, 0.0, 0 };
}

/* LLVM 后端用的出参版本：聚合按值跨运行时边界不可靠（0019）。 */
void hi_val_add_ptr(const hi_val *a, const hi_val *b, hi_val *out) {
    *out = hi_val_add_slots(a, b);
}

void hi_val_sub_ptr(const hi_val *a, const hi_val *b, hi_val *out) {
    *out = hi_val_sub_slots(a, b);
}

void hi_val_mul_ptr(const hi_val *a, const hi_val *b, hi_val *out) {
    *out = hi_val_mul_slots(a, b);
}

void hi_val_div_ptr(const hi_val *a, const hi_val *b, hi_int line, hi_val *out) {
    *out = hi_val_div_slots(a, b, line);
}

void hi_val_mod_ptr(const hi_val *a, const hi_val *b, hi_int line, hi_val *out) {
    *out = hi_val_mod_slots(a, b, line);
}

typedef struct {
    int is_err;
    const char *value;
    const char *error;
} hi_str_result;

typedef struct {
    int is_err;
    hi_slist value;
    const char *error;
} hi_slist_result;

/* `Result<List<Integer>, …>`：`value` 是 `hi_ilist`（12 字节聚合）。
 *
 * 0034 的表里 `hi_slist_result` 标的是「`Result<List<…>, …>`」，但它只装得下
 * `hi_slist`（`List<Text>`）。`Result<List<Integer>, Text>` 原先落到 `hi_result`，
 * 而那个的 `value` 是 `hi_int`——装不下 `hi_ilist`，
 * clang 报 `initializing 'hi_int' with an expression of incompatible type 'hi_ilist'`。
 *
 * 元素只做 `hi_int`：`List<Number>` / `List<Boolean>` 的 Result 仍未覆盖
 * （它们要 `hi_vlist` 版本），属下一批。 */
typedef struct {
    int is_err;
    hi_ilist value;
    const char *error;
} hi_ilist_result;

/* `Result<List<Number|Boolean>, …>`：载荷是 `hi_vlist`（值槽列表，元素带动态标签）。
 *
 * 与 `hi_ilist_result` 同形，只把载荷字段换成 `hi_vlist`。
 * 打印按**动态标签**（`hi_print_val_display`）：Number 的列表元素可以是 Integer
 * 标签的 1 也可以是 Float 标签的 1.5，按静态 Number 印会得到 1.0。 */
typedef struct {
    int is_err;
    hi_vlist value;
    const char *error;
} hi_vlist_result;

/* `Result<List<记录>, …>`：载荷是 `hi_rlist`（元素是**装箱的裸指针**）。
 *
 * 打印 / 相等都要元素比较或打印**回调**：运行时不知道元素是哪个记录，
 * 与 `hi_print_rlist_fields` 收 `hi_obj_printer` 是同一套协议。 */
typedef struct {
    int is_err;
    hi_rlist value;
    const char *error;
} hi_rlist_result;

void hi_print_str_result(hi_str_result result) {
    if (result.is_err) {
        hi_print_str("Err(");
        hi_print_str(result.error ? result.error : "null");
        hi_print_str(")");
    } else {
        hi_print_str("Ok(");
        hi_print_str(result.value);
        hi_print_str(")");
    }
}

void hi_print_str_result_fields(int is_err, const char *value, const char *error) {
    hi_str_result result;
    result.is_err = is_err;
    result.value = value;
    result.error = error;
    hi_print_str_result(result);
}

void hi_print_slist_result(hi_slist_result result) {
    if (result.is_err) {
        hi_print_str("Err(");
        hi_print_str(result.error ? result.error : "null");
        hi_print_str(")");
    } else {
        hi_print_str("Ok(");
        hi_print_slist(result.value);
        hi_print_str(")");
    }
}

void hi_print_ilist_result(hi_ilist_result result) {
    if (result.is_err) {
        hi_print_str("Err(");
        hi_print_str(result.error ? result.error : "null");
        hi_print_str(")");
    } else {
        hi_print_str("Ok(");
        hi_print_ilist(result.value);
        hi_print_str(")");
    }
}

void hi_print_ilist_result_fields(int is_err, hi_int len, hi_int *items, const char *error) {
    hi_ilist_result result;
    result.is_err = is_err;
    result.value.len = len;
    result.value.items = items;
    result.error = error;
    hi_print_ilist_result(result);
}

void hi_print_vlist_result(hi_vlist_result result) {
    if (result.is_err) {
        hi_print_str("Err(");
        hi_print_str(result.error ? result.error : "null");
        hi_print_str(")");
    } else {
        hi_print_str("Ok(");
        /* 按标签印（不是按静态 V）：与顶层 `print(vlist)` 的生成打印器走同一个
         * `hi_print_val_display`。 */
        hi_print_vlist_fields(result.value.len, result.value.items, hi_print_val_display);
        hi_print_str(")");
    }
}

void hi_print_vlist_result_fields(int is_err, hi_int len, const hi_val *items, const char *error) {
    hi_vlist_result result;
    result.is_err = is_err;
    result.value.len = len;
    result.value.items = (hi_val *)items;
    result.error = error;
    hi_print_vlist_result(result);
}

void hi_print_rlist_result_fields(int is_err, hi_int len, void **items, const char *error,
                                  hi_obj_printer print_one) {
    if (is_err) {
        hi_print_str("Err(");
        hi_print_str(error ? error : "null");
        hi_print_str(")");
        return;
    }
    hi_print_str("Ok(");
    hi_print_rlist_fields(len, items, print_one);
    hi_print_str(")");
}

void hi_print_slist_result_fields(int is_err, hi_int len, const char **items, const char *error) {
    hi_slist_result result;
    result.is_err = is_err;
    result.value.len = len;
    result.value.items = items;
    result.error = error;
    hi_print_slist_result(result);
}

/* 把整数/浮点渲染成文本（日志字段用），复用插值缓冲池。 */
const char *hi_text_int(hi_int value) {
    char *slot = hi_fmt_begin();
    snprintf(slot, HI_FMT_CAP, "%lld", (long long)value);
    return slot;
}

const char *hi_text_float(hi_float value) {
    char *slot = hi_fmt_begin();
    hi_float_text(slot, HI_FMT_CAP, value);
    return slot;
}

const char *hi_platform(void) {
#if defined(_WIN32)
    return "windows";
#elif defined(__APPLE__)
    return "macos";
#else
    return "linux";
#endif
}

/* ---- 路径工具（逐字节对齐 Rust 的 Path/PathBuf）---- */

static int hi_is_sep(char c) {
#if defined(_WIN32)
    return c == '/' || c == '\\';
#else
    return c == '/';
#endif
}

static int hi_path_is_absolute(const char *path) {
    if (!path || !path[0]) return 0;
#if defined(_WIN32)
    if (path[0] == '/' || path[0] == '\\') return 1;
    if (((path[0] >= 'a' && path[0] <= 'z') || (path[0] >= 'A' && path[0] <= 'Z')) && path[1] == ':') {
        return 1;
    }
    return 0;
#else
    return path[0] == '/';
#endif
}

const char *hi_fs_join(const char *a, const char *b) {
    char *slot = hi_fmt_begin();
    if (!b) b = "";
    if (!a) a = "";
    if (hi_path_is_absolute(b) || a[0] == '\0') {
        snprintf(slot, HI_FMT_CAP, "%s", b);
        return slot;
    }
    size_t len = strlen(a);
    int ends_sep = len > 0 && hi_is_sep(a[len - 1]);
#if defined(_WIN32)
    const char *sep = "\\";
#else
    const char *sep = "/";
#endif
    snprintf(slot, HI_FMT_CAP, "%s%s%s", a, ends_sep ? "" : sep, b);
    return slot;
}

/* 返回 basename 在 path 中的起止下标；越界或空表示没有名字。 */
static void hi_base_bounds(const char *path, size_t *start, size_t *end) {
    size_t len = path ? strlen(path) : 0;
    /* 尾部连续的分隔符先去掉 */
    while (len > 0 && hi_is_sep(path[len - 1])) len--;
    /* Rust 的 Path 会忽略尾部的 "." 组件（"a/." 的 file_name 是 "a"） */
    while (len > 0) {
        size_t comp = len;
        while (comp > 0 && !hi_is_sep(path[comp - 1])) comp--;
        size_t n = len - comp;
        if (n == 1 && path[comp] == '.') {
            len = comp;
            while (len > 0 && hi_is_sep(path[len - 1])) len--;
            continue;
        }
        if (n == 2 && path[comp] == '.' && path[comp + 1] == '.') {
            len = 0;
        }
        break;
    }
    size_t begin = len;
    while (begin > 0 && !hi_is_sep(path[begin - 1])) begin--;
    *start = begin;
    *end = len;
}

const char *hi_fs_basename(const char *path) {
    char *slot = hi_fmt_begin();
    const char *text = path ? path : "";
    size_t start = 0, end = 0;
    hi_base_bounds(text, &start, &end);
    size_t n = end > start ? end - start : 0;
    if (n >= HI_FMT_CAP) n = HI_FMT_CAP - 1;
    memcpy(slot, text + start, n);
    slot[n] = '\0';
    return slot;
}

const char *hi_fs_extension(const char *path) {
    char *slot = hi_fmt_begin();
    const char *text = path ? path : "";
    size_t start = 0, end = 0;
    hi_base_bounds(text, &start, &end);
    size_t dot = end;
    while (dot > start && text[dot - 1] != '.') dot--;
    if (dot == start || dot == 0 || text[dot - 1] != '.') {
        slot[0] = '\0';
        return slot;
    }
    /* dot 指向 "." 之后的位置；"." 在 basename 首位时 Rust 认为没有扩展名 */
    if (dot - 1 == start) {
        slot[0] = '\0';
        return slot;
    }
    size_t n = end - dot;
    if (n >= HI_FMT_CAP) n = HI_FMT_CAP - 1;
    memcpy(slot, text + dot, n);
    slot[n] = '\0';
    return slot;
}

const char *hi_fs_dirname(const char *path) {
    char *slot = hi_fmt_begin();
    if (!path) path = "";
    size_t len = strlen(path);
    while (len > 0 && hi_is_sep(path[len - 1])) len--;
    /* 去掉尾部的 "." 组件 */
    while (len > 0) {
        size_t comp = len;
        while (comp > 0 && !hi_is_sep(path[comp - 1])) comp--;
        if (len - comp == 1 && path[comp] == '.') {
            len = comp;
            while (len > 0 && hi_is_sep(path[len - 1])) len--;
            continue;
        }
        break;
    }
    size_t cut = len;
    while (cut > 0 && !hi_is_sep(path[cut - 1])) cut--;
    if (cut == 0) {
        slot[0] = '\0';
        return slot;
    }
    /* 去掉父路径尾部的分隔符，但保留根（"/"、"C:\"） */
    size_t end = cut;
    while (end > 1 && hi_is_sep(path[end - 1])) end--;
#if defined(_WIN32)
    if (end == 2 && path[1] == ':') end = cut; /* "C:" → "C:\\" */
#endif
    size_t n = end >= HI_FMT_CAP ? HI_FMT_CAP - 1 : end;
    memcpy(slot, path, n);
    slot[n] = '\0';
    return slot;
}

#if defined(_WIN32)

static wchar_t *hi_to_wide(const char *text) {
    if (!text) text = "";
    int len = MultiByteToWideChar(CP_UTF8, 0, text, -1, NULL, 0);
    if (len <= 0) len = 1;
    wchar_t *out = (wchar_t *)malloc(sizeof(wchar_t) * (size_t)len);
    if (!out) {
        fputs("内存分配失败\n", stderr);
        exit(1);
    }
    if (MultiByteToWideChar(CP_UTF8, 0, text, -1, out, len) <= 0) out[0] = L'\0';
    return out;
}

static char *hi_from_wide(const wchar_t *text) {
    if (!text) text = L"";
    int len = WideCharToMultiByte(CP_UTF8, 0, text, -1, NULL, 0, NULL, NULL);
    if (len <= 0) len = 1;
    char *out = (char *)malloc((size_t)len);
    if (!out) {
        fputs("内存分配失败\n", stderr);
        exit(1);
    }
    if (WideCharToMultiByte(CP_UTF8, 0, text, -1, out, len, NULL, NULL) <= 0) out[0] = '\0';
    return out;
}

/* 与 Rust io::Error 在本机的 Display 完全一致：系统消息（去尾部换行）+ " (os error N)"。 */
static const char *hi_os_error_win(DWORD code) {
    wchar_t *message = NULL;
    DWORD len = FormatMessageW(
        FORMAT_MESSAGE_ALLOCATE_BUFFER | FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
        NULL, code, 0, (LPWSTR)&message, 0, NULL);
    char *text;
    if (len > 0 && message) {
        while (len > 0) {
            wchar_t c = message[len - 1];
            if (c == L'\r' || c == L'\n') {
                message[--len] = L'\0';
            } else {
                break;
            }
        }
        text = hi_from_wide(message);
        LocalFree(message);
    } else {
        text = (char *)malloc(14);
        memcpy(text, "Unknown error", 14);
    }
    char *slot = hi_fmt_begin();
    snprintf(slot, HI_FMT_CAP, "%s (os error %lu)", text, (unsigned long)code);
    free(text);
    return slot;
}

static const char *hi_os_error_text(long code) {
    return hi_os_error_win((DWORD)code);
}

#else

static const char *hi_os_error_text(long code) {
    char *slot = hi_fmt_begin();
    snprintf(slot, HI_FMT_CAP, "%s (os error %ld)", strerror((int)code), code);
    return slot;
}

#endif

/* ---- 严格 UTF-8 校验（**唯一实现**）----
 *
 * 合法返回 -1，非法返回**第一个非法字节的下标**。拒绝过长编码、代理区
 * （U+D800–U+DFFF）与 > U+10FFFF——与 Rust 的 `str::from_utf8` 同口径。
 * 下标口径也与 Rust 的 `Utf8Error::valid_up_to()` 一致：报的是这段非法序列的
 * **起始**（非法首字节 / 断掉的续字节 / 被截断的序列都报它的 lead 字节位置），
 * 不是出错的续字节。
 *
 * 两个调用方：`Fs.read`（文本语义，非法即 Err）与 `Bytes.text()`（严格解码）。
 * **必须只有这一份**：两处各写一遍，同一个文件在 `Fs.read` 与 `b.text()`
 * 上迟早会得到不同结论（ADR 0044 D1 的严格方向）。 */
static hi_int hi_utf8_error_at(hi_int len, const unsigned char *data) {
    hi_int i = 0;
    while (i < len) {
        unsigned char lead = data[i];
        hi_int need;
        unsigned int code;
        if (lead < 0x80) {
            i += 1;
            continue;
        } else if ((lead & 0xe0) == 0xc0) {
            need = 1;
            code = lead & 0x1f;
        } else if ((lead & 0xf0) == 0xe0) {
            need = 2;
            code = lead & 0x0f;
        } else if ((lead & 0xf8) == 0xf0) {
            need = 3;
            code = lead & 0x07;
        } else {
            return i;
        }
        if (i + need >= len) {
            return i;
        }
        for (hi_int k = 1; k <= need; k++) {
            unsigned char next = data[i + k];
            if ((next & 0xc0) != 0x80) return i;
            code = (code << 6) | (next & 0x3f);
        }
        if (need == 1 && code < 0x80) return i;
        if (need == 2 && code < 0x800) return i;
        if (need == 3 && code < 0x10000) return i;
        if (code > 0x10ffff) return i;
        if (code >= 0xd800 && code <= 0xdfff) return i;
        i += need + 1;
    }
    return -1;
}

/* `Fs.read` 遇到非法 UTF-8 的载荷：与解释器**逐字同一条文案**。
 *
 * 解释器走 `std::fs::read_to_string`，失败时 `fs.rs::read` 拼的是
 * `读取失败 <path>: {e}`，而 Rust 的 `{e}` 正是
 * `stream did not contain valid UTF-8`。原生侧照抄这一句：
 * 换一句更"友好"的话就不再是「与解释器一致」（ADR 0044 D1 / D7）。
 * 载荷从 arena 取：错误字符串的生命周期与运行边界一致，不会像 fmt 槽那样被下一次
 * 插值覆盖。 */
static const char *hi_fs_invalid_utf8(const char *path) {
    static const char prefix[] = "读取失败 ";
    static const char detail[] = ": stream did not contain valid UTF-8";
    if (path == NULL) path = "";
    size_t need = sizeof prefix - 1 + strlen(path) + sizeof detail;
    char *message = (char *)hi_run_alloc((hi_int)need);
    snprintf(message, need, "%s%s%s", prefix, path, detail);
    return message;
}

static const char *hi_fs_fail(const char *prefix, const char *path, long code) {
    const char *detail = hi_os_error_text(code);
    char *slot = hi_fmt_begin();
    snprintf(slot, HI_FMT_CAP, "%s%s: %s", prefix, path, detail);
    return slot;
}

/* 读取全部字节并补 NUL；错误文案与 fs.rs 一致。 */
void hi_fs_read_ptr(const char *path, int *is_err, const char **value, const char **error) {
    *is_err = 0;
    *value = "";
    *error = NULL;
#if defined(_WIN32)
    wchar_t *wpath = hi_to_wide(path);
    HANDLE handle = CreateFileW(wpath, GENERIC_READ,
                                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                                NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (handle == INVALID_HANDLE_VALUE) {
        DWORD code = GetLastError();
        free(wpath);
        *is_err = 1;
        *error = hi_fs_fail("读取失败 ", path, (long)code);
        return;
    }
    free(wpath);
    LARGE_INTEGER size;
    size.QuadPart = 0;
    GetFileSizeEx(handle, &size);
    size_t capacity = (size_t)size.QuadPart;
    char *buffer = (char *)malloc(capacity + 1);
    if (!buffer) {
        fputs("内存分配失败\n", stderr);
        exit(1);
    }
    size_t used = 0;
    while (used < capacity) {
        DWORD got = 0;
        DWORD want = (DWORD)(capacity - used);
        if (!ReadFile(handle, buffer + used, want, &got, NULL) || got == 0) break;
        used += (size_t)got;
    }
    CloseHandle(handle);
    buffer[used] = '\0';
    /* 文本语义：非法 UTF-8 是 Err，**不做有损替换**（与解释器 `std::fs::read_to_string` 同口径）。 */
    if (hi_utf8_error_at((hi_int)used, (const unsigned char *)buffer) >= 0) {
        free(buffer);
        *is_err = 1;
        *error = hi_fs_invalid_utf8(path);
        return;
    }
    *value = buffer;
#else
    FILE *file = fopen(path, "rb");
    if (!file) {
        *is_err = 1;
        *error = hi_fs_fail("读取失败 ", path, (long)errno);
        return;
    }
    size_t capacity = 4096;
    size_t used = 0;
    char *buffer = (char *)malloc(capacity);
    if (!buffer) {
        fputs("内存分配失败\n", stderr);
        exit(1);
    }
    for (;;) {
        if (used + 4096 + 1 > capacity) {
            capacity *= 2;
            buffer = (char *)realloc(buffer, capacity);
        }
        size_t got = fread(buffer + used, 1, 4096, file);
        used += got;
        if (got < 4096) break;
    }
    fclose(file);
    buffer[used] = '\0';
    /* 同 Windows 分支：非法 UTF-8 返回与解释器同一句 Err。 */
    if (hi_utf8_error_at((hi_int)used, (const unsigned char *)buffer) >= 0) {
        free(buffer);
        *is_err = 1;
        *error = hi_fs_invalid_utf8(path);
        return;
    }
    *value = buffer;
#endif
}

static int hi_fs_write_common(const char *path, const char *text, int append, const char **error) {
#if defined(_WIN32)
    wchar_t *wpath = hi_to_wide(path);
    HANDLE handle = CreateFileW(wpath, append ? FILE_APPEND_DATA : GENERIC_WRITE, 0, NULL,
                                append ? OPEN_ALWAYS : CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (handle == INVALID_HANDLE_VALUE) {
        DWORD code = GetLastError();
        free(wpath);
        *error = hi_fs_fail(append ? "追加失败 " : "写入失败 ", path, (long)code);
        return 1;
    }
    free(wpath);
    const char *cursor = text ? text : "";
    size_t left = strlen(cursor);
    while (left > 0) {
        DWORD written = 0;
        DWORD want = left > 0x7fffffff ? 0x7fffffff : (DWORD)left;
        if (!WriteFile(handle, cursor, want, &written, NULL) || written == 0) {
            DWORD code = GetLastError();
            CloseHandle(handle);
            *error = hi_fs_fail(append ? "追加失败 " : "写入失败 ", path, (long)code);
            return 1;
        }
        cursor += written;
        left -= written;
    }
    CloseHandle(handle);
    return 0;
#else
    FILE *file = fopen(path, append ? "ab" : "wb");
    if (!file) {
        *error = hi_fs_fail(append ? "追加失败 " : "写入失败 ", path, (long)errno);
        return 1;
    }
    const char *cursor = text ? text : "";
    size_t left = strlen(cursor);
    if (left > 0 && fwrite(cursor, 1, left, file) != left) {
        int code = errno;
        fclose(file);
        *error = hi_fs_fail(append ? "追加失败 " : "写入失败 ", path, (long)code);
        return 1;
    }
    fclose(file);
    return 0;
#endif
}

void hi_fs_write_ptr(const char *path, const char *text, int *is_err, const char **error) {
    *error = NULL;
    *is_err = hi_fs_write_common(path, text, 0, error);
}

void hi_fs_append_ptr(const char *path, const char *text, int *is_err, const char **error) {
    *error = NULL;
    *is_err = hi_fs_write_common(path, text, 1, error);
}

#if defined(_WIN32)
static DWORD hi_mkdir_all_win(const wchar_t *path) {
    size_t len = wcslen(path);
    if (len == 0) return 0;
    wchar_t *buffer = (wchar_t *)malloc(sizeof(wchar_t) * (len + 1));
    if (!buffer) {
        fputs("内存分配失败\n", stderr);
        exit(1);
    }
    wcscpy(buffer, path);
    for (size_t i = 1; i <= len; i++) {
        if (buffer[i] != L'\\' && buffer[i] != L'/' && buffer[i] != L'\0') continue;
        wchar_t saved = buffer[i];
        buffer[i] = L'\0';
        size_t part = wcslen(buffer);
        int is_drive = part == 2 && buffer[1] == L':';
        if (part > 0 && !is_drive) {
            if (!CreateDirectoryW(buffer, NULL)) {
                DWORD code = GetLastError();
                if (code != ERROR_ALREADY_EXISTS) {
                    free(buffer);
                    return code;
                }
                /* create_dir_all 只在「已存在且是目录」时视为成功 */
                DWORD attrs = GetFileAttributesW(buffer);
                if (attrs == INVALID_FILE_ATTRIBUTES || (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0) {
                    free(buffer);
                    return code;
                }
            }
        }
        buffer[i] = saved;
    }
    free(buffer);
    return 0;
}
#endif

void hi_fs_mkdir_ptr(const char *path, int *is_err, const char **error) {
    *is_err = 0;
    *error = NULL;
    if (!path || path[0] == '\0') return; /* Rust create_dir_all("") 是 Ok */
#if defined(_WIN32)
    wchar_t *wpath = hi_to_wide(path);
    DWORD code = hi_mkdir_all_win(wpath);
    free(wpath);
    if (code != 0) {
        *is_err = 1;
        *error = hi_fs_fail("创建目录失败 ", path, (long)code);
    }
#else
    char *copy = (char *)malloc(strlen(path) + 1);
    if (!copy) {
        fputs("内存分配失败\n", stderr);
        exit(1);
    }
    strcpy(copy, path);
    for (char *p = copy + 1; ; p++) {
        if (*p == '/' || *p == '\0') {
            char saved = *p;
            *p = '\0';
            if (mkdir(copy, 0777) != 0 && errno != EEXIST) {
                int code = errno;
                *p = saved;
                free(copy);
                *is_err = 1;
                *error = hi_fs_fail("创建目录失败 ", path, (long)code);
                return;
            }
            *p = saved;
            if (saved == '\0') break;
        }
    }
    free(copy);
#endif
}

void hi_fs_remove_ptr(const char *path, int *is_err, const char **error) {
    *is_err = 0;
    *error = NULL;
#if defined(_WIN32)
    wchar_t *wpath = hi_to_wide(path);
    DWORD attrs = GetFileAttributesW(wpath);
    BOOL ok;
    if (attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY)) {
        ok = RemoveDirectoryW(wpath);
    } else {
        ok = DeleteFileW(wpath);
    }
    if (!ok) {
        DWORD code = GetLastError();
        free(wpath);
        *is_err = 1;
        *error = hi_fs_fail("删除失败 ", path, (long)code);
        return;
    }
    free(wpath);
#else
    struct stat info;
    int ok;
    if (stat(path, &info) == 0 && S_ISDIR(info.st_mode)) {
        ok = rmdir(path) == 0;
    } else {
        ok = remove(path) == 0;
    }
    if (!ok) {
        *is_err = 1;
        *error = hi_fs_fail("删除失败 ", path, (long)errno);
    }
#endif
}

void hi_fs_list_ptr(const char *path, int *is_err, hi_int *len, const char ***items, const char **error) {
    *is_err = 0;
    *len = 0;
    *items = NULL;
    *error = NULL;
    if (!path) path = "";
#if defined(_WIN32)
    size_t path_len = strlen(path);
    int ends_sep = path_len > 0 && hi_is_sep(path[path_len - 1]);
    char *pattern = (char *)malloc(path_len + 3);
    if (!pattern) {
        fputs("内存分配失败\n", stderr);
        exit(1);
    }
    memcpy(pattern, path, path_len);
    if (!ends_sep) pattern[path_len++] = '\\';
    pattern[path_len++] = '*';
    pattern[path_len] = '\0';
    wchar_t *wpattern = hi_to_wide(pattern);
    free(pattern);
    WIN32_FIND_DATAW data;
    HANDLE find = FindFirstFileW(wpattern, &data);
    free(wpattern);
    if (find == INVALID_HANDLE_VALUE) {
        DWORD code = GetLastError();
        *is_err = 1;
        *error = hi_fs_fail("列目录失败 ", path, (long)code);
        return;
    }
    hi_int capacity = 16;
    hi_int count = 0;
    const char **names = (const char **)malloc(sizeof(const char *) * (size_t)capacity);
    if (!names) {
        fputs("内存分配失败\n", stderr);
        exit(1);
    }
    do {
        if (wcscmp(data.cFileName, L".") == 0 || wcscmp(data.cFileName, L"..") == 0) continue;
        if (count == capacity) {
            capacity *= 2;
            names = (const char **)realloc(names, sizeof(const char *) * (size_t)capacity);
        }
        names[count++] = hi_from_wide(data.cFileName);
    } while (FindNextFileW(find, &data));
    FindClose(find);
#else
    DIR *dir = opendir(path);
    if (!dir) {
        *is_err = 1;
        *error = hi_fs_fail("列目录失败 ", path, (long)errno);
        return;
    }
    hi_int capacity = 16;
    hi_int count = 0;
    const char **names = (const char **)malloc(sizeof(const char *) * (size_t)capacity);
    if (!names) {
        fputs("内存分配失败\n", stderr);
        exit(1);
    }
    struct dirent *entry;
    while ((entry = readdir(dir)) != NULL) {
        if (strcmp(entry->d_name, ".") == 0 || strcmp(entry->d_name, "..") == 0) continue;
        if (count == capacity) {
            capacity *= 2;
            names = (const char **)realloc(names, sizeof(const char *) * (size_t)capacity);
        }
        size_t n = strlen(entry->d_name);
        char *copy = (char *)malloc(n + 1);
        memcpy(copy, entry->d_name, n + 1);
        names[count++] = copy;
    }
    closedir(dir);
#endif
    /* fs.rs 对 read_dir 的结果调用 sort()：按字节序升序 */
    qsort(names, (size_t)count, sizeof(const char *), hi_cmp_str);
    *len = count;
    *items = names;
}

int hi_fs_exists(const char *path) {
#if defined(_WIN32)
    wchar_t *wpath = hi_to_wide(path);
    DWORD attrs = GetFileAttributesW(wpath);
    free(wpath);
    return attrs != INVALID_FILE_ATTRIBUTES;
#else
    struct stat info;
    return stat(path, &info) == 0;
#endif
}

int hi_fs_is_file(const char *path) {
#if defined(_WIN32)
    wchar_t *wpath = hi_to_wide(path);
    DWORD attrs = GetFileAttributesW(wpath);
    free(wpath);
    return attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0;
#else
    struct stat info;
    return stat(path, &info) == 0 && S_ISREG(info.st_mode);
#endif
}

int hi_fs_is_directory(const char *path) {
#if defined(_WIN32)
    wchar_t *wpath = hi_to_wide(path);
    DWORD attrs = GetFileAttributesW(wpath);
    free(wpath);
    return attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
#else
    struct stat info;
    return stat(path, &info) == 0 && S_ISDIR(info.st_mode);
#endif
}

const char *hi_fs_current_directory(void) {
#if defined(_WIN32)
    DWORD capacity = GetCurrentDirectoryW(0, NULL);
    if (capacity == 0) {
        char *slot = hi_fmt_begin();
        snprintf(slot, HI_FMT_CAP, "<无法读取工作目录: os error %lu>", (unsigned long)GetLastError());
        return slot;
    }
    wchar_t *buffer = (wchar_t *)malloc(sizeof(wchar_t) * (size_t)capacity);
    if (!buffer) {
        fputs("内存分配失败\n", stderr);
        exit(1);
    }
    if (GetCurrentDirectoryW(capacity, buffer) == 0) {
        DWORD code = GetLastError();
        free(buffer);
        char *slot = hi_fmt_begin();
        snprintf(slot, HI_FMT_CAP, "<无法读取工作目录: %s>", hi_os_error_text((long)code));
        return slot;
    }
    char *text = hi_from_wide(buffer);
    free(buffer);
    char *slot = hi_fmt_begin();
    snprintf(slot, HI_FMT_CAP, "%s", text);
    free(text);
    return slot;
#else
    char buffer[4096];
    if (!getcwd(buffer, sizeof buffer)) {
        char *slot = hi_fmt_begin();
        snprintf(slot, HI_FMT_CAP, "<无法读取工作目录: %s>", hi_os_error_text((long)errno));
        return slot;
    }
    char *slot = hi_fmt_begin();
    snprintf(slot, HI_FMT_CAP, "%s", buffer);
    return slot;
#endif
}

void hi_env_get_ptr(const char *name, int *has, const char **value) {
    *has = 0;
    *value = "";
#if defined(_WIN32)
    wchar_t *wname = hi_to_wide(name);
    DWORD capacity = GetEnvironmentVariableW(wname, NULL, 0);
    if (capacity == 0) {
        free(wname);
        return;
    }
    wchar_t *buffer = (wchar_t *)malloc(sizeof(wchar_t) * (size_t)capacity);
    if (!buffer) {
        fputs("内存分配失败\n", stderr);
        exit(1);
    }
    DWORD got = GetEnvironmentVariableW(wname, buffer, capacity);
    free(wname);
    if (got == 0) {
        free(buffer);
        return;
    }
    *value = hi_from_wide(buffer);
    free(buffer);
    *has = 1;
#else
    const char *found = getenv(name);
    if (found) {
        *has = 1;
        *value = found;
    }
#endif
}

/* ---- C 后端使用的结构体返回包装（LLVM 走上面的 *_ptr 版本）---- */

hi_str_result hi_fs_read(const char *path) {
    hi_str_result result;
    hi_fs_read_ptr(path, &result.is_err, &result.value, &result.error);
    return result;
}

hi_result hi_fs_write(const char *path, const char *text) {
    hi_result result;
    hi_fs_write_ptr(path, text, &result.is_err, &result.error);
    result.value = 0;
    return result;
}

hi_result hi_fs_append(const char *path, const char *text) {
    hi_result result;
    hi_fs_append_ptr(path, text, &result.is_err, &result.error);
    result.value = 0;
    return result;
}

hi_result hi_fs_mkdir(const char *path) {
    hi_result result;
    hi_fs_mkdir_ptr(path, &result.is_err, &result.error);
    result.value = 0;
    return result;
}

hi_result hi_fs_remove(const char *path) {
    hi_result result;
    hi_fs_remove_ptr(path, &result.is_err, &result.error);
    result.value = 0;
    return result;
}

hi_slist_result hi_fs_list(const char *path) {
    hi_slist_result result;
    const char **items = NULL;
    hi_int len = 0;
    hi_fs_list_ptr(path, &result.is_err, &len, &items, &result.error);
    result.value.len = len;
    result.value.items = items;
    return result;
}

hi_opt_str hi_env_get(const char *name) {
    hi_opt_str option;
    hi_env_get_ptr(name, &option.has, &option.value);
    return option;
}

/* ---- Log（阈值、级别名与 stderr 输出对齐 log.rs）---- */

#define HI_LOG_LEVELS 5

static int hi_log_current = 2; /* 默认 info（trace < debug < info < warn < error） */
static const char *hi_log_names[HI_LOG_LEVELS] = {"trace", "debug", "info", "warn", "error"};

/* 级别实参可能是带前导点的 DotName（.trace）：解释器在求值后已去掉点，
 * C / LLVM 侧传过来的是字符串字面量，这里兜底去一次点。 */
static int hi_log_index(const char *name) {
    if (name == NULL) return -1;
    if (name[0] == '.') name++;
    for (int i = 0; i < HI_LOG_LEVELS; i++) {
        if (strcmp(hi_log_names[i], name) == 0) return i;
    }
    return -1;
}

const char *hi_log_level(void) {
    return hi_log_names[hi_log_current];
}

/* Log.enabled(level)：未知级别一律 false（签名返回 Boolean，没有第三态）。 */
int hi_log_enabled(const char *name) {
    int index = hi_log_index(name ? name : "");
    if (index < 0) return 0;
    return index >= hi_log_current;
}

void hi_log_set_level_ptr(const char *name, int *is_err, const char **error) {
    int index = hi_log_index(name ? name : "");
    if (index < 0) {
        *is_err = 1;
        *error = hi_fmt_begin();
        snprintf((char *)*error, HI_FMT_CAP,
                 "未知日志级别 %s（可用: trace/debug/info/warn/error）", name ? name : "");
        return;
    }
    *is_err = 0;
    *error = NULL;
    hi_log_current = index;
}

hi_result hi_log_set_level(const char *name) {
    hi_result result;
    hi_log_set_level_ptr(name, &result.is_err, &result.error);
    result.value = 0;
    return result;
}

/* Log.setLevel(min) -> None：签名里没有可承载失败的返回值，未知级别是**调用错误**。
 * 与解释器同一条规则：在语句位置抛出运行时错误（带行号），而不是返回一个
 * 会被静默丢弃的 Err（见 0015「未知级别」）。 */
void hi_log_set_level_at(const char *name, hi_int line) {
    int is_err = 0;
    const char *error = NULL;
    hi_log_set_level_ptr(name, &is_err, &error);
    if (is_err) {
        hi_runtime_error(line, error ? error : "未知日志级别");
    }
}

/* 日志写标准错误；格式与 log.rs 的 eprintln! 一致。 */
int hi_log_write(const char *level, const char *message, hi_int count, const char **keys, const char **values) {
    int index = hi_log_index(level);
    if (index < 0) return 0;
    if (index < hi_log_current) return 0;
    fprintf(stderr, "[%s] %s", level, message ? message : "");
    for (hi_int i = 0; i < count; i++) {
        fprintf(stderr, " %s=%s", keys[i], values[i]);
    }
     fputc('\n', stderr);
    return 0;
}

/* ---- 列表的结构相等（`[1, 2] == [1, 2]`）----
 *
 * 与解释器 `value.rs:183` 的 `impl PartialEq for Value` 同一条语义：**长度 + 逐元素**。
 * 放在文件末尾是因为用到三个列表 typedef（`hi_slist` / `hi_ilist` / `hi_vlist`），
 * 它们都定义在这之前。
 *
 * `hi_rlist`（记录 / Map / Json 元素）**不在这里**：它的元素要各自的比较器，
 * 属同一族的下一批，目前仍由生成侧明确报错。 */

/* **参数是拆开的标量，不是聚合。**
 *
 * 0019 那条边界对两个后端都成立：跨 ABI 的结构体传参不可靠，所以这里收
 * `(len, items, len, items)` 而不是两个 `hi_ilist`。C 侧的生成代码拆开传
 * （它本来就在同一个翻译单元，但**两后端共用一份入口**比各写一套更安全），
 * LLVM 侧同样拆。
 *
 * 返回 `int`（0 / 1），与 C 的布尔同形。 */
int hi_ilist_equal(hi_int a_len, hi_int *a_items, hi_int b_len, hi_int *b_items) {
    if (a_len != b_len) {
        return 0;
    }
    for (hi_int i = 0; i < a_len; i++) {
        if (a_items[i] != b_items[i]) {
            return 0;
        }
    }
    return 1;
}

int hi_slist_equal(hi_int a_len, const char **a_items, hi_int b_len, const char **b_items) {
    if (a_len != b_len) {
        return 0;
    }
    for (hi_int i = 0; i < a_len; i++) {
        if (!hi_text_equal(a_items[i], b_items[i])) {
            return 0;
        }
    }
    return 1;
}

/* n01：可空列表的结构相等。null 只等于 null；有值按载荷逐元素比。
 * 形参拆成标量（0019），两个后端共用这一份入口。 */
int hi_opt_ilist_equal_fields(int a_has, hi_int a_len, hi_int *a_items,
                              int b_has, hi_int b_len, hi_int *b_items) {
    if (a_has != b_has) return 0;
    if (!a_has) return 1;
    return hi_ilist_equal(a_len, a_items, b_len, b_items);
}

int hi_opt_slist_equal_fields(int a_has, hi_int a_len, const char **a_items,
                              int b_has, hi_int b_len, const char **b_items) {
    if (a_has != b_has) return 0;
    if (!a_has) return 1;
    return hi_slist_equal(a_len, a_items, b_len, b_items);
}

/* 记录 / Map / Json 元素的列表（`hi_rlist`）：元素是**装箱的裸指针**，
 * 比较方式由调用方给的回调决定（与 `hi_print_rlist_fields` 同一条协议）。
 *
 * 回调签名是 `int (*)(const void *, const void *)`——返回 0 表示不相等。 */
/* Result 的结构相等（`Ok(1) == Ok(1)`）。
 *
 * 语义基准是解释器的 `Value::Ok(a) == Value::Ok(b)`——**先比变体、再比载荷**。
 *
 * 覆盖：
 *   - `hi_result`（标量载荷，`value` 是 `hi_int`）；
 *   - `hi_ilist_result`（`List<Integer>` 载荷）。
 *
 * **不覆盖**记录载荷的 `hi_result`：那种的 `obj` 是装箱指针，比指针是错值——
 * 生成侧会明确拒绝。其余聚合（`hi_fresult` / `hi_str_result` / `hi_slist_result` …）
 * 同属下一批，落下去也是明确报错。 */
int hi_vlist_equal(hi_int a_len, const hi_val *a_items, hi_int b_len, const hi_val *b_items);
int hi_rlist_equal(hi_int a_len, void **a_items, hi_int b_len, void **b_items,
                   int (*equal)(const void *, const void *));

int hi_result_equal(hi_result a, hi_result b) {
    if (a.is_err != b.is_err) {
        return 0;
    }
    if (a.is_err) {
        return hi_text_equal(a.error, b.error);
    }
    return a.value == b.value;
}

int hi_ilist_result_equal(hi_ilist_result a, hi_ilist_result b) {
    if (a.is_err != b.is_err) {
        return 0;
    }
    if (a.is_err) {
        return hi_text_equal(a.error, b.error);
    }
    return hi_ilist_equal(a.value.len, a.value.items, b.value.len, b.value.items);
}

int hi_vlist_result_equal(hi_vlist_result a, hi_vlist_result b) {
    if (a.is_err != b.is_err) {
        return 0;
    }
    if (a.is_err) {
        return hi_text_equal(a.error, b.error);
    }
    return hi_vlist_equal(a.value.len, a.value.items, b.value.len, b.value.items);
}

int hi_rlist_result_equal(hi_rlist_result a, hi_rlist_result b,
                          int (*equal)(const void *, const void *)) {
    if (a.is_err != b.is_err) {
        return 0;
    }
    if (a.is_err) {
        return hi_text_equal(a.error, b.error);
    }
    return hi_rlist_equal(a.value.len, a.value.items, b.value.len, b.value.items, equal);
}

/* Map 的结构相等（`{ "a": 1 } == { "a": 1 }`）。
 *
 * 语义基准是解释器的 `Value::Map(Vec<(Value, Value)>)`——它是**有序对列表**，
 * 所以 `a == b` 就是**逐位置的键值比较**，不是「查表找同一个键」。顺序有意义：
 * `{ "a": 1, "b": 2 }` 与 `{ "b": 2, "a": 1 }` 在解释器里**不相等**。
 *
 * 键按文本比（`hi_text_equal`），值按 `hi_val_slot_equal`（先比 kind 再比载荷）。
 * **值槽里放记录的 Map 不在这里**：记录的 `p` 是装箱指针，直接比指针是错值——
 * 那种 Map 目前由生成侧明确报错，属下一批（要按 V 生成值比较器）。 */
int hi_map_equal(hi_int a_len, const char **a_keys, const hi_val *a_values,
                 hi_int b_len, const char **b_keys, const hi_val *b_values) {
    if (a_len != b_len) {
        return 0;
    }
    for (hi_int i = 0; i < a_len; i++) {
        if (!hi_text_equal(a_keys[i], b_keys[i])) {
            return 0;
        }
        if (!hi_val_slot_equal(&a_values[i], &b_values[i])) {
            return 0;
        }
    }
    return 1;
}

/* n08：可空 Map 的结构相等（null 只等于 null；有值按 hi_map_equal 逐位置比）。
 * 闸门只放行 V ∈ {Integer, Text, Boolean}，这些 V 的值槽标签与静态类型一致，
 * hi_map_equal 的逐槽比较就是答案；记录 / Json 值不会走到这里。
 * Number 在放行前必须先修字面量宽度（Map<Text, Number> = {"q": 1} 目前按 Int
 * 标签装箱、按 f 字段读出 0.0），否则 hi_val_slot_equal 的逐槽比较会给出错值。 */
int hi_opt_map_equal_fields(int a_has, hi_int a_len, const char **a_keys, const hi_val *a_values,
                            int b_has, hi_int b_len, const char **b_keys, const hi_val *b_values) {
    if (a_has != b_has) return 0;
    if (!a_has) return 1;
    return hi_map_equal(a_len, a_keys, a_values, b_len, b_keys, b_values);
}

int hi_rlist_equal(hi_int a_len, void **a_items, hi_int b_len, void **b_items,
                   int (*equal)(const void *, const void *)) {
    if (a_len != b_len) {
        return 0;
    }
    for (hi_int i = 0; i < a_len; i++) {
        if (!equal(a_items[i], b_items[i])) {
            return 0;
        }
    }
    return 1;
}

int hi_vlist_equal(hi_int a_len, const hi_val *a_items, hi_int b_len, const hi_val *b_items) {
    if (a_len != b_len) {
        return 0;
    }
    for (hi_int i = 0; i < a_len; i++) {
        /* 值槽元素带标签（Integer 与 Number 同形但标签不同），
         * 所以用 `hi_val_slot_equal`——它先比 `kind` 再比载荷，
         * 与 `List.contains` / `indexOf` 同一份判据。 */
        if (!hi_val_slot_equal(&a_items[i], &b_items[i])) {
            return 0;
        }
    }
    return 1;
}

/* ---- 链接期 C ABI v1（ADR 0043 D4）：边界 arena 与文本编组 ----
 *
 * 只有产物顶部 "#define HENOSIS_FFI 1" 并包含 henosis/ffi.h 时这块才参与编译；
 * 不定义宏时整块被预处理掉，非 FFI 产物的编译单元与改动前语义一致。
 *
 * hn_ctx 就是一次导出调用的边界 arena：hi_ffi_enter 把进程级
 * hi_run_arena_head 暂时换成 ctx 自己的链，调用期间所有 hi_run_alloc 因此落进
 * ctx；hi_ffi_leave 把链尾收回、恢复原 head。这样不必改 hi_run_alloc 本体，
 * exe 自己跑 main 的路径（以及 --lib 之外的构建）完全不变。
 */
#ifdef HENOSIS_FFI

/* 自包含：生成物的顶部已经 include 过它（有头文件守卫，第二次是空操作），
 * 但让本文件单独带 -DHENOSIS_FFI 也能编过（语法检查 / 未来的独立 TU）。 */
#include "henosis/ffi.h"

#define HI_FFI_MESSAGE_CAP 512

struct hn_ctx {
    hi_run_block *head;
    char message[HI_FFI_MESSAGE_CAP];
};

/* 导出调用期间非 NULL；NULL 表示进程级 arena（exe 自己的 main）。 */
static hn_ctx *hi_ffi_active = NULL;
/* extern 方向从 main 调用时的默认 ctx：首次使用时创建。 */
static hn_ctx *hi_ffi_default = NULL;

static void hi_ffi_blocks_free(hi_run_block *head) {
    while (head != NULL) {
        hi_run_block *next = head->next;
        free(head);
        head = next;
    }
}

hn_ctx *hn_ctx_new(void) {
    hn_ctx *cx = (hn_ctx *)malloc(sizeof(hn_ctx));
    if (cx == NULL) {
        fprintf(stderr, "henosis: hn_ctx_new 分配失败\n");
        exit(1);
    }
    cx->head = NULL;
    cx->message[0] = '\0';
    return cx;
}

void hn_ctx_free(hn_ctx *cx) {
    if (cx == NULL) return;
    if (hi_ffi_active == cx) hi_ffi_active = NULL;
    hi_ffi_blocks_free(cx->head);
    cx->head = NULL;
    free(cx);
}

void *hn_ctx_alloc(hn_ctx *cx, size_t n) {
    hi_run_block *block;
    if (cx == NULL) return NULL;
    block = (hi_run_block *)malloc(sizeof(hi_run_block) + n);
    if (block == NULL) {
        fprintf(stderr, "henosis: hn_ctx_alloc 分配失败（%zu 字节）\n", n);
        exit(1);
    }
    /* 导出调用进行中（hi_ffi_active == cx）时，链头就是 hi_run_arena_head：生成代码的
     * hi_run_alloc 只推那个头。这里必须推同一个头，否则两边各推一半——后推的那块会
     * 从另一条链上被摘掉，hi_ffi_leave 交接时它既不在 cx 里也没人释放（每次调用漏一块）。
     * 典型触发：导出的函数体里又调了一个 extern fn（shim 用 hn_ctx_alloc 复制文本入参）。 */
    if (hi_ffi_active == cx) {
        block->next = hi_run_arena_head;
        hi_run_arena_head = block;
        cx->head = block;
    } else {
        block->next = cx->head;
        cx->head = block;
    }
    if (n > 0) memset((void *)(block + 1), 0, n);
    return (void *)(block + 1);
}

hn_text hn_ctx_message(hn_ctx *cx) {
    hn_text text;
    if (cx == NULL) {
        text.ptr = NULL;
        text.len = 0;
        return text;
    }
    text.ptr = (const uint8_t *)cx->message;
    text.len = strlen(cx->message);
    return text;
}

uint32_t hn_abi_version(void) {
    return HN_ABI_VERSION;
}

void hi_ffi_fail(hn_ctx *cx, const char *message) {
    if (cx == NULL) return;
    if (message == NULL) message = "";
    strncpy(cx->message, message, HI_FFI_MESSAGE_CAP - 1);
    cx->message[HI_FFI_MESSAGE_CAP - 1] = '\0';
}

/* 宿主实现违反契约（extern 返回非 HN_OK / 实参无法编组）：按 ADR 0043 D5 当
 * 运行期错误终止宿主进程，不伪装成业务错误。 */
void hi_ffi_contract_fail(const char *message) {
    fprintf(stderr, "运行时错误: %s\n", message ? message : "边界契约违例");
    exit(1);
}

hn_ctx *hi_ffi_ctx(void) {
    if (hi_ffi_active != NULL) return hi_ffi_active;
    if (hi_ffi_default == NULL) hi_ffi_default = hn_ctx_new();
    return hi_ffi_default;
}

hi_run_block *hi_ffi_enter(hn_ctx *cx) {
    hi_run_block *saved = hi_run_arena_head;
    if (cx == NULL) return saved;
    hi_run_arena_head = cx->head;
    hi_ffi_active = cx;
    return saved;
}

void hi_ffi_leave(hn_ctx *cx, hi_run_block *saved) {
    if (cx == NULL) return;
    cx->head = hi_run_arena_head;
    hi_run_arena_head = saved;
    hi_ffi_active = NULL;
}

/* `--lib` 的模块顶层初始化（ADR 0043 D4）：在进程级（默认 ctx）arena 里运行。
 * 不能借用某一次导出调用的 cx——hn_ctx_free 一次释放后，模块级全局绑定的
 * List / 闭包环境 / record box 还必须跨调用存活。
 *
 * 初始化期间把 hi_ffi_active 指向默认 ctx：hn_ctx_alloc 的 active 分支会同时
 * 推进 hi_run_arena_head 与 ctx->head（与导出调用里的链修复同一条约束），
 * 否则两条链会各推一半。顶层初始化只跑一次，leave 配平后恢复原 active。 */
static hn_ctx *hi_ffi_module_init_prev_active = NULL;

hi_run_block *hi_ffi_module_init_enter(void) {
    hi_run_block *saved = hi_run_arena_head;
    hi_ffi_module_init_prev_active = hi_ffi_active;
    if (hi_ffi_default == NULL) hi_ffi_default = hn_ctx_new();
    hi_run_arena_head = hi_ffi_default->head;
    hi_ffi_active = hi_ffi_default;
    return saved;
}

void hi_ffi_module_init_leave(hi_run_block *saved) {
    if (hi_ffi_default != NULL) hi_ffi_default->head = hi_run_arena_head;
    hi_run_arena_head = saved;
    hi_ffi_active = hi_ffi_module_init_prev_active;
    hi_ffi_module_init_prev_active = NULL;
}

/* 出参文本：复制进 ctx（ADR 0043 D4：出参由 ctx 持有）。 */
hn_text hi_ffi_text_out(hn_ctx *cx, const char *text) {
    hn_text out;
    size_t n = (text != NULL) ? strlen(text) : 0;
    char *copy = (char *)hn_ctx_alloc(cx, n + 1);
    if (copy == NULL) {
        out.ptr = NULL;
        out.len = 0;
        return out;
    }
    if (n > 0) memcpy(copy, text, n);
    copy[n] = '\0';
    out.ptr = (const uint8_t *)copy;
    out.len = n;
    return out;
}

/* 入参文本：校验（v1 拒绝含 NUL 的 Text）并复制成内部 C 串；无效返回 NULL。 */
const char *hi_ffi_text_cstr(hn_ctx *cx, hn_text text) {
    char *copy;
    size_t i;
    if (text.len == 0) {
        copy = (char *)hn_ctx_alloc(cx, 1);
        if (copy == NULL) return NULL;
        copy[0] = '\0';
        return copy;
    }
    if (text.ptr == NULL) return NULL;
    for (i = 0; i < text.len; i++) {
        if (text.ptr[i] == 0) return NULL;
    }
    copy = (char *)hn_ctx_alloc(cx, text.len + 1);
    if (copy == NULL) return NULL;
    memcpy(copy, text.ptr, text.len);
    copy[text.len] = '\0';
    return copy;
}

hn_val hi_ffi_text_val(hn_ctx *cx, const char *text) {
    hn_val value;
    value.kind = HN_TEXT;
    value.reserved = 0;
    value.as.text = hi_ffi_text_out(cx, text);
    return value;
}

#endif /* HENOSIS_FFI */
/* ---- Bytes：不可变的原始字节序列（ADR 0044 D1 / D2）----
 *
 * 表示与 ADR 逐字段一致：`typedef struct { hi_int len; const unsigned char *data; }`。
 * `data` 要么指向**静态字面量数据**（程序里的 `b"…"`），要么指向运行边界 arena
 * （`hi_run_alloc`，ADR 0040）里的一块；**不逐值 free**——不可变 + 共享句柄，
 * 生命周期到 `main` 末尾 / `hi_run_arena_release()` / `hn_ctx_free()`。
 *
 * 打印的规范形式与 Rust 侧 `lexer::format_bytes_literal` **逐字节一致**：
 * `b"…"`，可打印 ASCII 原样，\\ / " / 换行 / 回车 / 制表 / NUL 用字面量转义，
 * 其余字节 `\\xNN`（小写两位十六进制）。三路对拍以它为准。
 */
typedef struct {
    hi_int len;
    const unsigned char *data;
} hi_bytes;

/* 静态字面量数据：不回填、不复制（ADR 0044 D3「字面量静态数据」）。 */
hi_bytes hi_bytes_from_static(hi_int len, const unsigned char *data) {
    hi_bytes value;
    value.len = len;
    value.data = data;
    return value;
}

/* arena 里要一块 len 字节的新 buffer（len 为 0 也拿 1 字节，避免空指针参与 memcmp）。 */
hi_bytes hi_bytes_alloc(hi_int len) {
    hi_bytes value;
    if (len < 0) {
        hi_runtime_error(0, "Bytes 长度不能为负");
    }
    value.len = len;
    value.data = (const unsigned char *)hi_run_alloc(len > 0 ? len : 1);
    return value;
}

/* `s.bytes()`：文本按 UTF-8 编码（源文本本来就是 UTF-8，这里取它的字节）。 */
hi_bytes hi_bytes_from_text(const char *text) {
    size_t size = text == NULL ? 0 : strlen(text);
    hi_bytes value = hi_bytes_alloc((hi_int)size);
    if (size > 0) {
        memcpy((void *)value.data, text, size);
    }
    return value;
}

/* `b.slice(from, to)`：左闭右开、越界钳制、from > to 得空；**复制**一份（ADR 0044 D1）。 */
hi_bytes hi_bytes_slice(hi_bytes value, hi_int from, hi_int to, int has_to) {
    if (!has_to) to = value.len;
    if (from < 0) from = 0;
    if (to > value.len) to = value.len;
    if (from > to) from = to;
    hi_bytes out = hi_bytes_alloc(to - from);
    if (to > from) {
        memcpy((void *)out.data, value.data + from, (size_t)(to - from));
    }
    return out;
}

/* `b.concat(other)`：新 buffer，O(n)（ADR 0044 D2）。 */
hi_bytes hi_bytes_concat(hi_bytes left, hi_bytes right) {
    hi_bytes out = hi_bytes_alloc(left.len + right.len);
    if (left.len > 0) {
        memcpy((void *)out.data, left.data, (size_t)left.len);
    }
    if (right.len > 0) {
        memcpy((void *)(out.data + left.len), right.data, (size_t)right.len);
    }
    return out;
}

/* `b[i]`：越界 / 负下标是**运行期错误**（带行号），绝不返回 0（ADR 0044 D1 / D7）。
 *
 * 文案与解释器 `eval.rs`（`format!("字节下标越界: {i}（长度 {}）", bytes.len())`）
 * **逐字一致**：索引与长度是这条错误的判据本身，必须带上。
 *
 * 行号目前只能是 0：MIR 的 `Place::Index` 不带 `Origin`（索引的来源位置没有在 IR 里
 * 保留），生成侧给不出源码行号。解释器报的是真实行号，这个差异是 IR 的缺口，
 * 不是文案的取舍——IR 补上 Origin 之后把调用点的 0 换成行号即可。 */
hi_int hi_bytes_get(hi_bytes value, hi_int index, hi_int line) {
    if (index < 0 || index >= value.len) {
        char message[128];
        snprintf(message, sizeof message, "字节下标越界: %lld（长度 %lld）",
                 (long long)index, (long long)value.len);
        hi_runtime_error(line, message);
    }
    return (hi_int)value.data[index];
}

/* `b.get(i)`：越界为 null（`hi_opt_int` 的 has = 0）。 */
hi_opt_int hi_bytes_get_opt(hi_bytes value, hi_int index) {
    hi_opt_int out;
    if (index < 0 || index >= value.len) {
        out.has = 0;
        out.value = 0;
    } else {
        out.has = 1;
        out.value = (hi_int)value.data[index];
    }
    return out;
}

/* `==` 按内容逐字节比较（不是指针比较，ADR 0044 D1）。 */
int hi_bytes_equal(hi_bytes left, hi_bytes right) {
    if (left.len != right.len) return 0;
    if (left.len == 0) return 1;
    return memcmp(left.data, right.data, (size_t)left.len) == 0;
}

/* 一个字节的规范转义（ADR 0044 D2）：写进 out 的字节数（1 到 4）。
 *
 * `hi_print_bytes`（写 stdout）与 `hi_fmt_bytes`（写插值池）**共用这一处**：
 * 规范文本只能有一份转义表，两份必然漂。
 * 可打印 ASCII 原样，反斜杠 / 双引号 / 换行 / 回车 / 制表 / NUL 用字面量转义，
 * 其余字节写反斜杠 x 加两位小写十六进制。
 *
 * 用数字字符码写转义、不写反斜杠字面量：这个函数本身就在生成「转义文本」，
 * 源码里的反斜杠与输出里的反斜杠容易数错层，写成数字码就没有这一层歧义。 */
static const char hi_bytes_hex[] = "0123456789abcdef";

static hi_int hi_bytes_escape(unsigned char byte, char *out) {
    switch (byte) {
    case 0x5c: /* 反斜杠：输出两个 */
        out[0] = 0x5c;
        out[1] = 0x5c;
        return 2;
    case 0x22: /* 双引号：反斜杠 + 引号 */
        out[0] = 0x5c;
        out[1] = 0x22;
        return 2;
    case 0x0a:
        out[0] = 0x5c;
        out[1] = 'n';
        return 2;
    case 0x0d:
        out[0] = 0x5c;
        out[1] = 'r';
        return 2;
    case 0x09:
        out[0] = 0x5c;
        out[1] = 't';
        return 2;
    case 0x00:
        out[0] = 0x5c;
        out[1] = '0';
        return 2;
    default:
        break;
    }
    if (byte >= 0x20 && byte <= 0x7e) {
        out[0] = (char)byte;
        return 1;
    }
    out[0] = 0x5c;
    out[1] = 'x';
    out[2] = hi_bytes_hex[(byte >> 4) & 0x0f];
    out[3] = hi_bytes_hex[byte & 0x0f];
    return 4;
}

/* 规范打印形式（必须与 lexer::format_bytes_literal 逐字节一致）。 */
void hi_print_bytes(hi_bytes value) {
    char escape[4];
    hi_int i;
    fputs("b", stdout);
    fputc(0x22, stdout);
    for (i = 0; i < value.len; i++) {
        hi_int written = hi_bytes_escape(value.data[i], escape);
        fwrite(escape, 1, (size_t)written, stdout);
    }
    fputc(0x22, stdout);
}

/* 把规范字面量追加进**插值池**：值位置插值（let s = ... {b} ...）与文本拼接走这里。
 *
 * 与 `hi_print_bytes` 共用 `hi_bytes_escape`，所以 `print(b)` 与 `print("b={b}")`
 * 印出的是同一串文本。转义后的上限长度：1 个 b + 1 个引号 + 4*len + 1 个引号 + 1 个 NUL。 */
void hi_fmt_bytes(char *slot, hi_int len, const unsigned char *data) {
    hi_int i;
    hi_int used = 0;
    char *text = (char *)hi_run_alloc(len * 4 + 4);
    text[used++] = 'b';
    text[used++] = 0x22;
    for (i = 0; i < len; i++) {
        used += hi_bytes_escape(data[i], text + used);
    }
    text[used++] = 0x22;
    text[used] = '\0';
    hi_fmt_append(slot, text);
}
/* `b.text()`：严格 UTF-8 解码。非法序列返回 Err(Text)，不做替换字符解码（ADR 0044 D1 / D7）。
 * 载荷是 `hi_str_result`（is_err / value / error），与 `Json.stringify` 同一形状。
 *
 * 校验器 `hi_utf8_error_at` 定义在本文件前半（`hi_fs_read_ptr` 之前）：
 * `Fs.read` 的文本语义与 `b.text()` 必须用**同一份**判据，
 * 否则「非法 UTF-8」会在两条路径上得到不同结论。 */
hi_str_result hi_bytes_to_text(hi_bytes value) {
    hi_str_result result;
    hi_int invalid_at = hi_utf8_error_at(value.len, value.data);
    if (invalid_at >= 0) {
        result.is_err = 1;
        result.value = NULL;
        /* 与解释器 `eval.rs` 的 `Bytes.text()` 同一条文案：带上起始字节下标，
         * 三路对拍才不会被「C 少一句括号」这种差异带偏（ADR 0044 D1 的严格解码）。 */
        char *message = (char *)hi_run_alloc(128);
        snprintf(message, 128, "Bytes.text()：不是合法的 UTF-8（第 %lld 个字节起）", (long long)invalid_at);
        result.error = message;
        return result;
    }
    char *copy = (char *)hi_run_alloc(value.len + 1);
    if (value.len > 0) {
        memcpy(copy, value.data, (size_t)value.len);
    }
    copy[value.len] = '\0';
    result.is_err = 0;
    result.value = copy;
    result.error = NULL;
    return result;
}


/* ---- Bytes I/O：Bytes? / Result<Bytes, E> 与 Fs 二进制入口（ADR 0044 D3 / D5）----
 *
 * 布局与其它可选 / 结果聚合同一条口径：
 *   hi_opt_bytes    { int has; hi_bytes value; }
 *   hi_bytes_result { int is_err; hi_bytes value; const char *error; }
 * 与 LLVM 侧的 %hi_opt_bytes / %hi_bytes_result 逐字段一致。
 */
typedef struct {
    int has;
    hi_bytes value;
} hi_opt_bytes;

int hi_opt_bytes_has(hi_opt_bytes option) { return option.has; }

void hi_print_opt_bytes(hi_opt_bytes option) {
    if (option.has) {
        hi_print_bytes(option.value);
    } else {
        hi_print_str("null");
    }
}

void hi_print_opt_bytes_fields(int has, hi_int len, const unsigned char *data) {
    if (has) {
        hi_bytes value;
        value.len = len;
        value.data = data;
        hi_print_bytes(value);
    } else {
        hi_print_str("null");
    }
}

void hi_fmt_opt_bytes(char *slot, int has, hi_int len, const unsigned char *data) {
    if (has) {
        hi_fmt_bytes(slot, len, data);
    } else {
        hi_fmt_str(slot, "null");
    }
}

typedef struct {
    int is_err;
    hi_bytes value;
    const char *error;
} hi_bytes_result;

void hi_print_bytes_result(hi_bytes_result result) {
    if (result.is_err) {
        hi_print_str("Err(");
        hi_print_str(result.error ? result.error : "null");
        hi_print_str(")");
    } else {
        hi_print_str("Ok(");
        hi_print_bytes(result.value);
        hi_print_str(")");
    }
}

void hi_print_bytes_result_fields(int is_err, hi_int len, const unsigned char *data, const char *error) {
    hi_bytes_result result;
    result.is_err = is_err;
    result.value.len = len;
    result.value.data = data;
    result.error = error;
    hi_print_bytes_result(result);
}

int hi_bytes_result_equal(hi_bytes_result a, hi_bytes_result b) {
    if (a.is_err != b.is_err) return 0;
    if (a.is_err) return hi_text_equal(a.error, b.error);
    return hi_bytes_equal(a.value, b.value);
}

/* ---- Bytes 的文本编码：hex / base64 / List<Integer>（ADR 0044 D2）----
 *
 * 语义的**权威实现**在解释器（`eval.rs` 的 `bytes_from_hex` /
 * `bytes_from_base64` / `bytes_with_list` / `bytes_to_hex` / `bytes_to_base64`），
 * 这里逐字复刻：连错误文案都是同一句，三路对拍才不会被「C 少了半句括号」带偏。
 *
 * 传参形状（0019：聚合不按值跨 ABI）：
 *   - `_ptr` / `_fields` 入口只收发标量，供 LLVM 侧按字段 / 出参调用；
 *   - 不带后缀的入口按值收发聚合，供 C 后端直接内联（同一份 TU，不存在 ABI 问题）。
 *
 * 约束（ADR 0044 D2 / D7）：非法输入一律 `Err(Text)`，
 * **绝不**返回截断 / 替换过的字节；`to(.hex)` 小写无前缀，`to(.base64)` 带补位。
 */
static const char *hi_bytes_message(const char *format, ...) {
    char *message = (char *)hi_run_alloc(192);
    va_list arguments;
    va_start(arguments, format);
    vsnprintf(message, 192, format, arguments);
    va_end(arguments);
    return message;
}

static int hi_hex_digit(unsigned char byte) {
    if (byte >= '0' && byte <= '9') return byte - '0';
    if (byte >= 'a' && byte <= 'f') return byte - 'a' + 10;
    if (byte >= 'A' && byte <= 'F') return byte - 'A' + 10;
    return -1;
}

void hi_bytes_from_hex_ptr(const char *text, int *is_err, hi_int *len,
                           const unsigned char **data, const char **error) {
    *is_err = 0;
    *len = 0;
    *data = NULL;
    *error = NULL;
    if (text == NULL) text = "";
    size_t size = strlen(text);
    if (size % 2 != 0) {
        *is_err = 1;
        *error = hi_bytes_message(
            "Bytes.fromHex：十六进制数字的个数必须是偶数（实际 %lld）", (long long)size);
        return;
    }
    hi_bytes out = hi_bytes_alloc((hi_int)(size / 2));
    for (size_t i = 0; i < size; i += 2) {
        int high = hi_hex_digit((unsigned char)text[i]);
        if (high < 0) {
            *is_err = 1;
            *error = hi_bytes_message("Bytes.fromHex：第 %lld 个字节不是十六进制数字",
                                      (long long)i);
            return;
        }
        int low = hi_hex_digit((unsigned char)text[i + 1]);
        if (low < 0) {
            *is_err = 1;
            *error = hi_bytes_message("Bytes.fromHex：第 %lld 个字节不是十六进制数字",
                                      (long long)(i + 1));
            return;
        }
        ((unsigned char *)out.data)[i / 2] = (unsigned char)((high << 4) | low);
    }
    *len = out.len;
    *data = out.data;
}

static const char hi_base64_table[] =
    "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

static int hi_base64_value(unsigned char byte) {
    if (byte >= 'A' && byte <= 'Z') return byte - 'A';
    if (byte >= 'a' && byte <= 'z') return byte - 'a' + 26;
    if (byte >= '0' && byte <= '9') return byte - '0' + 52;
    if (byte == '+') return 62;
    if (byte == '/') return 63;
    return -1;
}

/* RFC 4648 标准字母表、**要求补位**、拒绝非规范的多余位（与解释器同一套判据）。 */
void hi_bytes_from_base64_ptr(const char *text, int *is_err, hi_int *len,
                              const unsigned char **data, const char **error) {
    *is_err = 0;
    *len = 0;
    *data = NULL;
    *error = NULL;
    if (text == NULL) text = "";
    size_t size = strlen(text);
    if (size % 4 != 0) {
        *is_err = 1;
        *error = hi_bytes_message(
            "Bytes.fromBase64：Base64 文本长度必须是 4 的倍数（实际 %lld）", (long long)size);
        return;
    }
    if (size == 0) {
        hi_bytes empty = hi_bytes_alloc(0);
        *len = empty.len;
        *data = empty.data;
        return;
    }
    /* 补位只能是**末尾连续**的一段、且最多两个：先数出长度再逐字节校验。
     * 不先定形状的话，`"ab=c"` 这种「'=' 在倒数第二位、末位却是数据」会被当成
     * pad=1 去查多余位，报出一句与事实无关的文案（同一条判据在 `eval.rs` 里）。 */
    size_t pad = 0;
    while (pad < size && text[size - 1 - pad] == '=') pad++;
    if (pad > 2) {
        *is_err = 1;
        *error = hi_bytes_message("Bytes.fromBase64：第 %lld 个字节的 '=' 不在补位位置",
                                  (long long)(size - pad));
        return;
    }
    for (size_t i = 0; i < size; i++) {
        unsigned char byte = (unsigned char)text[i];
        if (byte == '=') {
            if (i < size - pad) {
                *is_err = 1;
                *error = hi_bytes_message("Bytes.fromBase64：第 %lld 个字节的 '=' 不在补位位置",
                                          (long long)i);
                return;
            }
            continue;
        }
        if (hi_base64_value(byte) < 0) {
            *is_err = 1;
            *error = hi_bytes_message("Bytes.fromBase64：第 %lld 个字节不是 Base64 字符",
                                      (long long)i);
            return;
        }
    }
    if (pad == 2) {
        int value = hi_base64_value((unsigned char)text[size - 3]);
        if (value < 0 || (value & 0x0f) != 0) {
            *is_err = 1;
            *error = hi_bytes_message("Bytes.fromBase64：末尾补位的多余位不为 0");
            return;
        }
    } else if (pad == 1) {
        int value = hi_base64_value((unsigned char)text[size - 2]);
        if (value < 0 || (value & 0x03) != 0) {
            *is_err = 1;
            *error = hi_bytes_message("Bytes.fromBase64：末尾补位的多余位不为 0");
            return;
        }
    }
    size_t out_size = size / 4 * 3 - pad;
    hi_bytes out = hi_bytes_alloc((hi_int)out_size);
    size_t write = 0;
    for (size_t group = 0; group < size; group += 4) {
        int v0 = hi_base64_value((unsigned char)text[group]);
        int v1 = hi_base64_value((unsigned char)text[group + 1]);
        int v2 = hi_base64_value((unsigned char)text[group + 2]);
        int v3 = hi_base64_value((unsigned char)text[group + 3]);
        if (v0 < 0) v0 = 0;
        if (v1 < 0) v1 = 0;
        if (v2 < 0) v2 = 0;
        if (v3 < 0) v3 = 0;
        if (write < out_size) ((unsigned char *)out.data)[write++] =
            (unsigned char)((v0 << 2) | (v1 >> 4));
        if (write < out_size) ((unsigned char *)out.data)[write++] =
            (unsigned char)(((v1 & 0x0f) << 4) | (v2 >> 2));
        if (write < out_size) ((unsigned char *)out.data)[write++] =
            (unsigned char)(((v2 & 0x03) << 6) | v3);
    }
    *len = out.len;
    *data = out.data;
}

/* 迁移口：`Bytes.fromList(List<Integer>)`，逐个校验 0..255（ADR 0044 D2 / D8）。 */
void hi_bytes_from_ilist_ptr(hi_int count, const hi_int *items, int *is_err, hi_int *len,
                             const unsigned char **data, const char **error) {
    *is_err = 0;
    *len = 0;
    *data = NULL;
    *error = NULL;
    if (count < 0) count = 0;
    for (hi_int i = 0; i < count; i++) {
        if (items[i] < 0 || items[i] > 255) {
            *is_err = 1;
            *error = hi_bytes_message(
                "Bytes.fromList：第 %lld 个元素 %lld 不在 0-255 范围内",
                (long long)i, (long long)items[i]);
            return;
        }
    }
    hi_bytes out = hi_bytes_alloc(count);
    for (hi_int i = 0; i < count; i++) {
        ((unsigned char *)out.data)[i] = (unsigned char)items[i];
    }
    *len = out.len;
    *data = out.data;
}

/* `b.to(.hex)`：小写、无分隔、无前缀。 */
const char *hi_bytes_to_hex_fields(hi_int len, const unsigned char *data) {
    static const char digits[] = "0123456789abcdef";
    hi_int size = len > 0 ? len : 0;
    char *text = (char *)hi_run_alloc(size * 2 + 1);
    for (hi_int i = 0; i < size; i++) {
        text[i * 2] = digits[data[i] >> 4];
        text[i * 2 + 1] = digits[data[i] & 0x0f];
    }
    text[size * 2] = '\0';
    return text;
}

/* `b.to(.base64)`：标准字母表、带补位。 */
const char *hi_bytes_to_base64_fields(hi_int len, const unsigned char *data) {
    hi_int size = len > 0 ? len : 0;
    hi_int out_len = (size + 2) / 3 * 4;
    char *text = (char *)hi_run_alloc(out_len + 1);
    hi_int write = 0;
    hi_int index = 0;
    while (index + 3 <= size) {
        unsigned int block = ((unsigned int)data[index] << 16) |
                             ((unsigned int)data[index + 1] << 8) |
                             (unsigned int)data[index + 2];
        text[write++] = hi_base64_table[(block >> 18) & 0x3f];
        text[write++] = hi_base64_table[(block >> 12) & 0x3f];
        text[write++] = hi_base64_table[(block >> 6) & 0x3f];
        text[write++] = hi_base64_table[block & 0x3f];
        index += 3;
    }
    if (size - index == 1) {
        unsigned int block = (unsigned int)data[index] << 16;
        text[write++] = hi_base64_table[(block >> 18) & 0x3f];
        text[write++] = hi_base64_table[(block >> 12) & 0x3f];
        text[write++] = '=';
        text[write++] = '=';
    } else if (size - index == 2) {
        unsigned int block = ((unsigned int)data[index] << 16) |
                             ((unsigned int)data[index + 1] << 8);
        text[write++] = hi_base64_table[(block >> 18) & 0x3f];
        text[write++] = hi_base64_table[(block >> 12) & 0x3f];
        text[write++] = hi_base64_table[(block >> 6) & 0x3f];
        text[write++] = '=';
    }
    text[write] = '\0';
    return text;
}

/* `b.toList() -> List<Integer>`：每个元素 0..255，显式 O(n)。 */
void hi_bytes_to_ilist_fields(hi_int len, const unsigned char *data, hi_int *out_len,
                              const hi_int **out_items) {
    hi_int size = len > 0 ? len : 0;
    hi_int *items = (hi_int *)hi_run_alloc(sizeof(hi_int) * (size > 0 ? size : 1));
    for (hi_int i = 0; i < size; i++) {
        items[i] = (hi_int)data[i];
    }
    *out_len = size;
    *out_items = items;
}

/* ---- 按值的便捷入口（C 后端内联用；只求值一次接收者） ---- */

hi_bytes_result hi_bytes_from_hex(const char *text) {
    hi_bytes_result result;
    hi_int len = 0;
    const unsigned char *data = NULL;
    hi_bytes_from_hex_ptr(text, &result.is_err, &len, &data, &result.error);
    result.value.len = len;
    result.value.data = data;
    return result;
}

hi_bytes_result hi_bytes_from_base64(const char *text) {
    hi_bytes_result result;
    hi_int len = 0;
    const unsigned char *data = NULL;
    hi_bytes_from_base64_ptr(text, &result.is_err, &len, &data, &result.error);
    result.value.len = len;
    result.value.data = data;
    return result;
}

hi_bytes_result hi_bytes_from_ilist(hi_ilist items) {
    hi_bytes_result result;
    hi_int len = 0;
    const unsigned char *data = NULL;
    hi_bytes_from_ilist_ptr(items.len, items.items, &result.is_err, &len, &data, &result.error);
    result.value.len = len;
    result.value.data = data;
    return result;
}

const char *hi_bytes_to_hex(hi_bytes value) {
    return hi_bytes_to_hex_fields(value.len, value.data);
}

const char *hi_bytes_to_base64(hi_bytes value) {
    return hi_bytes_to_base64_fields(value.len, value.data);
}

hi_ilist hi_bytes_to_ilist(hi_bytes value) {
    hi_ilist list;
    hi_int len = 0;
    const hi_int *items = NULL;
    hi_bytes_to_ilist_fields(value.len, value.data, &len, &items);
    list.len = len;
    list.items = (hi_int *)items;
    return list;
}

/* 原始字节读取：与 hi_fs_read 同一组错误文案（读取失败 <path>: <os error>），只是不补 NUL、
 * 也不做 UTF-8 解码。读到的字节复制进运行边界 arena（ADR 0044 D4）。 */
void hi_fs_read_bytes_ptr(const char *path, int *is_err, hi_int *len, const unsigned char **data, const char **error) {
    *is_err = 0;
    *len = 0;
    *data = NULL;
    *error = NULL;
    if (!path) path = "";
#if defined(_WIN32)
    wchar_t *wpath = hi_to_wide(path);
    HANDLE handle = CreateFileW(wpath, GENERIC_READ,
                                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                                NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (handle == INVALID_HANDLE_VALUE) {
        DWORD code = GetLastError();
        free(wpath);
        *is_err = 1;
        *error = hi_fs_fail("读取失败 ", path, (long)code);
        return;
    }
    free(wpath);
    LARGE_INTEGER size;
    size.QuadPart = 0;
    GetFileSizeEx(handle, &size);
    size_t capacity = (size_t)size.QuadPart;
    unsigned char *buffer = (unsigned char *)hi_run_alloc((hi_int)(capacity > 0 ? capacity : 1));
    size_t used = 0;
    while (used < capacity) {
        DWORD got = 0;
        DWORD want = (DWORD)(capacity - used);
        if (!ReadFile(handle, buffer + used, want, &got, NULL)) {
            DWORD code = GetLastError();
            CloseHandle(handle);
            *is_err = 1;
            *error = hi_fs_fail("读取失败 ", path, (long)code);
            return;
        }
        if (got == 0) break;
        used += (size_t)got;
    }
    CloseHandle(handle);
    *len = (hi_int)used;
    *data = buffer;
#else
    FILE *file = fopen(path, "rb");
    if (!file) {
        *is_err = 1;
        *error = hi_fs_fail("读取失败 ", path, (long)errno);
        return;
    }
    size_t capacity = 4096;
    size_t used = 0;
    unsigned char *scratch = (unsigned char *)malloc(capacity);
    if (!scratch) {
        fclose(file);
        fputs("内存分配失败\n", stderr);
        exit(1);
    }
    for (;;) {
        if (used + 4096 > capacity) {
            capacity *= 2;
            scratch = (unsigned char *)realloc(scratch, capacity);
            if (!scratch) { fclose(file); fputs("内存分配失败\n", stderr); exit(1); }
        }
        size_t got = fread(scratch + used, 1, 4096, file);
        used += got;
        if (got < 4096) {
            if (ferror(file)) {
                int code = errno;
                fclose(file);
                free(scratch);
                *is_err = 1;
                *error = hi_fs_fail("读取失败 ", path, (long)code);
                return;
            }
            break;
        }
    }
    fclose(file);
    unsigned char *buffer = (unsigned char *)hi_run_alloc((hi_int)(used > 0 ? used : 1));
    if (used > 0) memcpy(buffer, scratch, used);
    free(scratch);
    *len = (hi_int)used;
    *data = buffer;
#endif
}

/* 原始字节写入：与 hi_fs_write_common 同一组错误文案；按显式长度写，不经 strlen。 */
static int hi_fs_write_bytes_common(const char *path, hi_int len, const unsigned char *data, const char **error) {
#if defined(_WIN32)
    wchar_t *wpath = hi_to_wide(path);
    HANDLE handle = CreateFileW(wpath, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (handle == INVALID_HANDLE_VALUE) {
        DWORD code = GetLastError();
        free(wpath);
        *error = hi_fs_fail("写入失败 ", path, (long)code);
        return 1;
    }
    free(wpath);
    const unsigned char *cursor = data ? data : (const unsigned char *)"";
    size_t left = len > 0 ? (size_t)len : 0;
    while (left > 0) {
        DWORD written = 0;
        DWORD want = left > 0x7fffffff ? 0x7fffffff : (DWORD)left;
        if (!WriteFile(handle, cursor, want, &written, NULL) || written == 0) {
            DWORD code = GetLastError();
            CloseHandle(handle);
            *error = hi_fs_fail("写入失败 ", path, (long)code);
            return 1;
        }
        cursor += written;
        left -= written;
    }
    CloseHandle(handle);
    return 0;
#else
    FILE *file = fopen(path, "wb");
    if (!file) {
        *error = hi_fs_fail("写入失败 ", path, (long)errno);
        return 1;
    }
    if (len > 0 && fwrite(data, 1, (size_t)len, file) != (size_t)len) {
        int code = errno;
        fclose(file);
        *error = hi_fs_fail("写入失败 ", path, (long)code);
        return 1;
    }
    fclose(file);
    return 0;
#endif
}

void hi_fs_write_bytes_ptr(const char *path, hi_int len, const unsigned char *data, int *is_err, const char **error) {
    *error = NULL;
    *is_err = hi_fs_write_bytes_common(path, len, data, error);
}

hi_bytes_result hi_fs_read_bytes(const char *path) {
    hi_bytes_result result;
    hi_int len = 0;
    const unsigned char *data = NULL;
    hi_fs_read_bytes_ptr(path, &result.is_err, &len, &data, &result.error);
    result.value.len = len;
    result.value.data = data;
    return result;
}

hi_result hi_fs_write_bytes(const char *path, hi_bytes content) {
    hi_result result;
    hi_fs_write_bytes_ptr(path, content.len, content.data, &result.is_err, &result.error);
    result.value = 0;
    result.obj = NULL;
    return result;
}
