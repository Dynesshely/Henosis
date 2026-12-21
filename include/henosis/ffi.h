/* henosis 链接期 C ABI v1 —— 公共头（入库手写，不是编译器生成物；ADR 0043 D2 / D3）。
 *
 * 两边的契约都在这一份头里：Henosis 编译产物导出的 hn_v1_* 包装，与宿主自己写的
 * extern fn 实现，用的是同一套 hn_ctx / hn_status / hn_val。值布局以本文件为准。
 *
 * 每个边界函数的 C 形状统一为：
 *
 *     hn_status hn_v1_<name>(hn_ctx *cx, <T1> p1, ..., <Tn> pn, <R> *out);
 *
 * 返回 None 的导出函数没有 out 参数，只有 hn_status。
 * hn_status 只表示运送层（入参是不是合法的 ABI 值），不是业务错误通道：
 * Result<T, E> 作为 hn_val（HN_RESULT）原样返回，宿主自己解包。
 *
 * 具体某个导出名字的声明由宿主自己写（没有 per-project 生成的头）：
 *
 *     extern hn_status hn_v1_shifted(hn_ctx *cx, const hn_val *p, hn_val *out);
 *
 * 所有权（ADR 0043 D4）：入参的字节与 hn_val 图只在本次调用期间借用；出参由 hn_ctx
 * 持有，只有 hn_ctx_free 归还，不许 free()、不许逐值释放。
 *
 * 线程：同一进程内的调用必须串行（v1 不承诺线程安全，也不支持重入 / 回调）。
 */
#ifndef HENOSIS_FFI_H
#define HENOSIS_FFI_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ABI 主版本 / 次版本各 16 位。同 major 内只增不改；破坏性变更升到 hn_v2_。 */
#define HN_ABI_VERSION 0x00010000u

/* 运送层状态。HN_OK = 0；HN_EINVAL 表示入参不是声明类型的合法 ABI 值。 */
typedef int32_t hn_status;

#define HN_OK 0
#define HN_EINVAL 1

/* hn_val 的标签。0..7 是 ABI 固定值，不得重排。 */
typedef enum hn_kind {
    HN_NULL = 0,
    HN_BOOL = 1,
    HN_INT = 2,
    HN_NUM = 3,
    HN_TEXT = 4,
    HN_RECORD = 5,
    HN_LIST = 6,
    HN_RESULT = 7
} hn_kind;

/* UTF-8 字节视图，不要求 NUL 结尾；v1 拒绝含 NUL 的文本（内部仍是 C 串）。
 * 空文本允许 ptr == NULL && len == 0。 */
typedef struct hn_text {
    const uint8_t *ptr;
    size_t len;
} hn_text;

typedef struct hn_val hn_val;

/* record 的字段按**声明顺序**排列；比较按结构相等，不看名义类型。 */
typedef struct hn_record {
    uint32_t field_count;
    const hn_val *fields;
} hn_record;

typedef struct hn_list {
    size_t len;
    const hn_val *items;
} hn_list;

/* is_err != 0 时 payload 指向 Err(E)，否则指向 Ok(T)。 */
typedef struct hn_result {
    uint8_t is_err;
    const hn_val *payload;
} hn_result;

/* 按值读、按指针传的固定标签结构（普通 C struct，不是 opaque handle）。 */
struct hn_val {
    uint32_t kind;     /* hn_kind */
    uint32_t reserved; /* 写 0；v1 不读 */
    union {
        uint8_t boolean;   /* 只许 0 / 1；其他值 = HN_EINVAL */
        int64_t integer;
        double number;
        hn_text text;
        hn_record record;
        hn_list list;
        hn_result result;
    } as;
};

/* 边界 arena：一次导出调用（或一批调用）的分配域。
 *
 * hn_ctx_alloc(cx, n) 返回零初始化、8 字节对齐的块；跨界结果都由它分配。
 * hn_ctx_free 是**唯一**释放方式；free 之后这个 ctx 的所有出参立即悬空。 */
typedef struct hn_ctx hn_ctx;

hn_ctx *hn_ctx_new(void);
void hn_ctx_free(hn_ctx *cx);
void *hn_ctx_alloc(hn_ctx *cx, size_t n);

/* 最近一次非 HN_OK 的 UTF-8 消息；HN_OK 时 len == 0。有效到下一次调用 / free。 */
hn_text hn_ctx_message(hn_ctx *cx);

/* 产物导出的 ABI 版本（HN_ABI_VERSION）。库内部只此一个版本探针。 */
uint32_t hn_abi_version(void);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* HENOSIS_FFI_H */
