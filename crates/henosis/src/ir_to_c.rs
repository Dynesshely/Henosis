//! MIR → C 的生成（0033 P2）。
//!
//! 当前覆盖：字面量、读槽、二元/一元运算、`print` 调用、声明、赋值、表达式语句、
//! 以及合成入口 `$script`。遇到其它构造返回 `Err` 并附节点名——那是 P2 的进度清单。
//!
//! 刻意与旧直译路径（`cbackend.rs` 的 `compile`）**产物同形**：同一份 RUNTIME 前缀、
//! 同样的四空格缩进、同样的 `int main(void)` 外形，这样 `scripts/c-diff.ps1` 才有意义。
//!
//! ## 捕获闭包（0035 §3.5，与 `ir_to_llvm` 同一个形状）
//!
//! 闭包值有**两种表示**，由 `capturing_closures` 按模块选（不是按单个闭包）：
//!
//! | 模块 | 闭包值 | 调用点 |
//! |---|---|---|
//! | 没有捕获 | 函数名 `hi_lam_<rank>` | `hi_lam_<rank>(args)` |
//! | 有捕获 | `hi_closure { void *fn; void *env; }` | 从槽里取 `fn` / `env` 间接调用 |
//!
//! 捕获版的三层形状：
//!
//! ```c
//! typedef struct { hi_int f0; } hi_env_0;          // 字段 = captured 顺序
//! typedef struct { void *fn; void *env; } hi_closure;
//! static hi_int hi_lam_0(void *hi_envp);           // 环境形参恒为 void*
//! ```
//!
//! **堆对象的生命周期**（ADR 0040 P2 / issue #23）：环境块与 List / Cell / Map /
//! record box 的载荷都从**同一个运行边界 arena** 分配（`hi_run_alloc` /
//! `hi_run_calloc`），由生成代码在 `main` 体末尾统一释放（`hi_run_arena_release`）；
//! 插入点已终止（入口里的裸 `return`、`fn main() -> Integer` 的块尾 `return`）时
//! 不发那条调用——它不可达。这两种形状与提前 `exit(1)` 都靠首次分配时登记的
//! `atexit` 兜底。
//! **不在调用点 free**：`hi_closure` 可自由复制 / 逃逸，环境里存的是捕获值的
//! 副本，闭包值没有引用计数——任何"用完就 free"的点都会让另一个别名读到已释放
//! 的块。所以所有捕获值 / 环境在程序结束前保持有效，与本步之前的语义完全一致，
//! 变的只是"退出前归还"。
//!
//! **最容易写错的一处**：环境必须存「构造点复制的值」。存成「指向外层 slot 的
//! 指针」会让循环里所有闭包读到终值（`0 / 2` 变 `2 / 2`），而 p1 / p5 / p11 / p15
//! 这类非循环用例**照常通过**。回归用例见 `tests/ir_path_parity.rs` 的
//! `closures_created_in_a_loop_snapshot_each_iteration` 与 `examples/runnable/38`。
//!
//! 与 `ir_to_llvm` 的三处差异，都是 C 侧的强制约束，不是自由发挥：
//!
//! 1. **无捕获模块保留旧形**（闭包值 = 函数名）。`ir_path_parity` 拿旧直译的产物
//!    做逐字节比对，而旧直译对捕获直接报错——模块里没有捕获时，产物必须逐字相同。
//! 2. **捕获模块的闭包函数体排在 `main` 之后**发。闭包体要声明「捕获量的本帧
//!    副本」，那需要捕获槽的 C 类型；循环变量 / 块内局部量的类型是发射到那一处
//!    才登记的（原型在最前面，所以定义在后不影响调用）。
//! 3. **环境里的捕获槽落成本帧局部变量**，而不是把 `Place::Slot` 逐处改写成
//!    `env->fN`。改写点只有一处（`emit_closure`），漏一处的后果是「读到外层活变量」
//!    这种静默错值。

use std::collections::HashMap;

use crate::ir::{
    Block, Callee, BinOp, InterpPart, ListInit, ListSegment, Literal, MatchBody, Mir, Place, Stmt, Ty,
    UnOp, Value,
};

/// 生成代码里出现这些名字，就说明程序用过**运行边界 arena**：闭包环境
/// （`hi_run_alloc`）、List / Cell / Map / record box 的载荷（ADR 0040 P2 前两步），
/// 以及原生适配层的**临时文本缓冲**——正则 findAll / replace 的数组与字符串、
/// Json 的 display / serialize / stringify / 字符串载荷（P2 第三步），
/// 以及 Header 的**条目物化**——`with` / `set` 复制的 entries 数组、`getAll` 的
/// 结果数组、条目记录与小写头名（P2 第四步），
/// 以及**解析错误文本**——`Integer.parse` / `Number.parse` 的失败载荷
/// （memory-s6）。
///
/// 判据落在**已发射的文本**上，与 `finish` 里 `ensure_runtime_for_emitted_types` 同一
/// 思路：文本就是产物本身。这样不必维护「哪些 MIR 形状会分配」的清单——那种清单
/// 漏一项，就少一条释放语句（归还点退到 `atexit`，探针会看见 live 不归零）。
/// 两个后端共用这一份判据，C 与 LLVM 因此对「同一个程序有没有 arena 生命周期」同源。
///
/// 误判方向只会是「多发一条空转的释放」（例如只读列表的打印器也命中前缀）——
/// 安全的一侧；不会漏掉真的分配。
pub(crate) const RUN_ARENA_MARKERS: [&str; 25] = [
    "hi_run_alloc(",
    "hi_run_calloc(",
    "hi_list_",
    "hi_cell_",
    "hi_map_",
    "hi_vals(",
    "hi_rlist_",
    "hi_slist_",
    "hi_vlist_",
    "hi_entries",
    "hi_record_box",
    "hi_math_primes",
    // ---- 原生适配层（`cbackend_native.c`）的临时文本缓冲 ----
    //
    // 这些符号名的**函数体**里有 `hi_run_alloc`，所以用户代码只要调到其中之一，
    // 就必须在 `main` 末尾发一次释放。C 与 LLVM 调的是同一批函数的**不同入口**
    // （C 走 `*_text` 薄包装，LLVM 直接调 `*_ptr`），因此这里用前缀而不是逐个全名：
    // 漏一个 `_text` / `_ptr` 变体，那条路线的归还点就退回 `atexit`，探针看得见。
    //
    // 过量命中的方向仍然安全：多一条空转的释放调用。
    "hi_regex_find_all_",
    "hi_regex_replace_text(",
    "hi_json_stringify_",
    "hi_json_serialize_",
    "hi_json_display_text(",
    "hi_json_str_text(",
    "hi_print_json_value(",
    "hi_print_json_result_fields(",
    // ---- Header 的条目物化（`cbackend_native.c`）----
    //
    // `getAll` 的结果数组、`with` / `set` 复制的 entries 数组、条目记录与小写头名
    // 都从 `hi_run_alloc` / `hi_run_calloc` 分配。C 后端调 `hi_header_get_all` /
    // `hi_header_with` / `hi_header_set`，LLVM 调同族的 `_ptr` 变体；前缀同时覆盖
    // 两者。`hi_header_get` / `_get_ptr` 不分配，故意不在表里。
    "hi_header_get_all",
    "hi_header_with",
    "hi_header_set",
    // ---- 解析错误文本（`cbackend_runtime.c`）----
    //
    // `hi_parse_error_text` 是 `Integer.parse` / `Number.parse` **失败载荷**的唯一来源：
    // 前缀 + trim 后的原文拼成一个新串，交给 `hi_result.error` / `hi_fresult.error`。
    // 它不 realloc、不 free，运行时不掌握别名数量，所以从 `hi_run_alloc` 分配、
    // 在运行边界归还（memory-s6）。C 后端发 `hi_parse_int_result(` /
    // `hi_parse_float_result(`，LLVM 发 `@hi_parse_int_result_ptr(` /
    // `@hi_parse_float_result_ptr(`——两条路线的入口名都以这两个全名为前缀，而
    // `RUN_ARENA_MARKERS` 的判据是**已发射文本的全名子串匹配**（C 侧
    // `resolve_run_arena_release`、LLVM 侧同名收尾函数都是 `emitted.contains(marker)`），
    // 所以同一个全名就同时覆盖 C 与 `_ptr` 变体。这里**不**走 `marker_is_called`：那套
    // 「标记 + 标识符 + `(`」的调用形状判据只服务 `NATIVE_HANDLE_MARKERS`（字面量误命中
    // 会误发 `hi_native_release_all`），arena 表一直是纯子串判据。
    //
    // 因此字符串字面量里恰好出现这两个全名时也会多发一条空转释放——与表头其余前缀
    // （`hi_slist_` 等）同一方向，安全侧。
    //
    // **故意不用 `hi_parse_` 前缀**：`tryParse` 走 `hi_parse_int_opt` /
    // `hi_parse_float_opt`，那条路径不分配任何块，宽前缀会把它也拖进 arena 生命周期
    // （多发一条空转的释放调用）。
    "hi_parse_int_result",
    "hi_parse_float_result",
];

/// 生成代码里出现这些名字，就说明程序**创建过原生句柄**（`hi_native_track` 的登记项），
/// `main` 末尾必须补一条 `hi_native_release_all()`（ADR 0040 P2 / issue #23）。
///
/// 登记表本身与它登记的句柄都**不走 arena**：句柄表的 `realloc` 会增长、句柄要交给
/// `rt_regex_free` / `rt_json_free` / `free`，把它们塞进 arena 再统一 `free` 是堆损坏。
/// 所以它们有独立的归还点：生成代码在 `main` 体末尾发一次 `hi_native_release_all()`，
/// 运行时另在首次登记时挂 `atexit` 兜底（裸 `return` / `exit(1)` 形状）。
///
/// **只列"会走到 `hi_native_track`"的入口**，与 arena 表一样用前缀覆盖 C / LLVM 的
/// 不同变体（C 走 `*_text` 薄包装，LLVM 直接调 `*_ptr`）：
///
/// - Regex 句柄（kind 0）：`hi_regex_compile_ptr` / `_text`；
/// - Json 树 / 错误对象（kind 1 / 2）：`hi_json_parse_*`、`hi_json_new_*`、
///   `hi_json_null_value`、`hi_json_clone_value`、`hi_json_at_text`、
///   `hi_json_field_string`（次级入口，但它自己就会 `hi_native_track(buffer, 2)`）、
///   `hi_json_error_new`；
/// - 记录实例装箱（kind 2）：`hi_result_record_box`；
/// - Url / NetError 块（kind 2）：`hi_url_parse_*`、`hi_url_join_*`，以及
///   `hi_net_error_construct`（`NetError(...)` 字面构造；Url 的失败壳也走这一族）；
///
/// **判据是「这些入口被调用」，不是裸文本子串**（见 [`marker_is_called`]）：
/// 字符串字面量里出现标记文本时，那条语句并没有调用入口，不该触发归还、更不该
/// 把 native 运行时内嵌进来。过量命中的方向仍然安全：多一条空转的释放调用。
pub(crate) const NATIVE_HANDLE_MARKERS: [&str; 12] = [
    "hi_regex_compile_",
    "hi_json_parse_",
    "hi_json_new_",
    "hi_json_null_value",
    "hi_json_clone_value",
    "hi_json_at_text",
    "hi_json_field_string",
    "hi_json_error_new",
    "hi_result_record_box",
    "hi_net_error_construct",
    "hi_url_parse_",
    "hi_url_join_",
];

/// `marker` 是否以**一次调用**的形状出现：后面只允许标识符续接字符，再紧跟 `(`。
///
/// 纯子串匹配会被用户字符串字面量骗到——`print("hi_url_parse_")` 里就有一份标记
/// 文本，但那一行没有调用。C 侧真实调用是 `hi_url_parse_text(`，LLVM 是
/// `@hi_url_parse_ptr(`：两者都在标记后面接一段标识符、再接 `(`，而字符串字面量
/// 后面是引号 / 转义序列。因此判据落在「这是不是一次调用」上。
pub(crate) fn marker_is_called(haystack: &str, marker: &str) -> bool {
    let mut from = 0;
    while let Some(offset) = haystack[from..].find(marker) {
        let end = from + offset + marker.len();
        let rest = &haystack[end..];
        let mut ident_len = 0;
        for (index, ch) in rest.char_indices() {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                ident_len = index + ch.len_utf8();
            } else {
                break;
            }
        }
        if rest[ident_len..].starts_with('(') {
            return true;
        }
        from = end;
    }
    false
}

/// 类型名是否作为**独立的 C 类型名**出现（前后都不是标识符字符）。
///
/// 必须按词边界判：`NATIVE_ONLY_TYPES` 里有 `hi_url`，而用户字符串字面量
/// `"hi_url_parse_"` 也包含它。朴素子串会把纯标量程序判成「用到 Url」，把整份
/// native 运行时内嵌进去，连带 WASM 被 `wasm_unsupported` 拒绝（复核 P2）。
/// 类型在生成代码里总是以 `hi_url *` / `hi_url;` / `hi_url)` 这类边界出现，
/// 所以词边界不会漏判真实使用。
fn mentions_c_type(haystack: &str, name: &str) -> bool {
    let is_ident = |ch: char| ch.is_ascii_alphanumeric() || ch == '_';
    let mut from = 0;
    while let Some(offset) = haystack[from..].find(name) {
        let start = from + offset;
        let end = start + name.len();
        let before_ok = haystack[..start]
            .chars()
            .next_back()
            .map_or(true, |ch| !is_ident(ch));
        let after_ok = haystack[end..]
            .chars()
            .next()
            .map_or(true, |ch| !is_ident(ch));
        if before_ok && after_ok {
            return true;
        }
        from = end;
    }
    false
}

/// n08：可空 Map 的已收载荷判决（C / LLVM / lower 共用同一张表）。
///
/// 只放行**已三路验证的值类别**的 `Map<Text, V>?`（V = Integer / Text / Boolean）。
/// **Number 故意不在表里**：`Map<Text, Number> = {"q": 1}` 的字面量宽度在
/// 非可空 Map 上就有既有缺陷（两后端都印 `{q: 0.0}`），n08 不把这条静默错值
/// 通过可空 Map 再放出去；它保持明确的生成期拒绝。记录 / Json / 嵌套 Map /
/// 列表值以及出现在其它类型内部的可空 Map 同样在生成前拒绝。
pub(crate) fn is_supported_nullable_map(ty: &Ty) -> bool {
    match ty {
        Ty::Map(key, value) => {
            matches!(key.as_ref(), Ty::Text)
                && matches!(value.as_ref(), Ty::Int | Ty::Text | Ty::Bool)
        }
        _ => false,
    }
}

/// n10：作为 Map 值 V 的 Map 形状（只开放一层嵌套）。
///
/// 叶子只收 Integer / Text / Boolean：Number 在非可空 Map 上就有既有的字面量
/// 宽度缺陷（`Map<Text, Number> = {"q": 1}` 两后端都印 `{q: 0.0}`），不能借嵌套
/// Map 把这条静默错值再放出去；记录 / Json / 列表 / 可空值同样明确拒绝。
/// 更深一层（`Map<Text, Map<Text, Map<...>>>`）也不在本批。
pub(crate) fn is_supported_nested_map_value(ty: &Ty) -> bool {
    match ty {
        Ty::Int | Ty::Text | Ty::Bool => true,
        Ty::Map(key, value) => {
            matches!(key.as_ref(), Ty::Text)
                && matches!(value.as_ref(), Ty::Int | Ty::Text | Ty::Bool)
        }
        _ => false,
    }
}

/// n10：嵌套 Map 值槽的 **V 键必须逐项一致** 时的共享报错（C / LLVM 同一段理由）。
///
/// 值槽的标签由**实际写入的类型**打，而打印器 / 拆箱按**声明 / 首个 entry 的 V**
/// 读。一个外层 Map 只能有一个 V：后续 entry 用别的叶子类型装箱，就会按错宽度读
/// （实测 `{"a": {"b": 1}, "c": {"d": 2.5}}` 在 C 上印 `{a: 0, c: 0}`，
/// `Map<Text, Map<Text, Text>>` 混进一个整数在 LLVM 上印 `{d: }`）。
///
/// 两个后端的键文本不同（C 是 `hi_map#hi_int`，LLVM 是 `hi_map#i64`），
/// 所以文案里原样带上各自的键，方便定位。
pub(crate) fn map_value_key_mismatch(context: &str, expected: &str, actual: &str) -> String {
    format!(
        "拒绝生成这个{context}：各值槽的 V 必须一致——期望 {expected}，而这里给出的是 {actual}。\
         值槽标签按实际类型打，打印 / 拆箱却按声明的 V 读；不一致会按错宽度读值（静默错值）。\
         请让所有 Map 值使用同一种叶子类型（Integer / Text / Boolean）。"
    )
}

/// n10：嵌套 Map 的 V 不是「一层、Integer / Text / Boolean 叶子」时的共享报错。
pub(crate) fn nested_map_value_unsupported(actual: &str) -> String {
    format!(
        "拒绝生成嵌套 Map 的值：只支持一层 Map<Text, Map<Text, Integer|Text|Boolean>>；收到 {actual}。\
         Number / 记录 / Json / 更深嵌套 / 内层空 Map / 混合值型都不在本批。"
    )
}

/// 声明类型里的 Map 值类型 V —— **可空 Map** 与裸 Map 都拆得出 V。
/// Map 的 V 不进 C 布局；打印 / 比较 / 拆箱都要从声明处取它。
pub(crate) fn map_value_ty_of(ty: &Ty) -> Option<&Ty> {
    match ty {
        Ty::Map(_, value) => Some(value),
        Ty::Nullable(inner) => match &**inner {
            Ty::Map(_, value) => Some(value),
            _ => None,
        },
        _ => None,
    }
}

/// n01 的负例闸门：可空容器目前只收 `List<Integer>?` 与 `List<Text>?`。
///
/// 其余可空容器（`List<Number>?` / `List<Boolean>?` / `List<记录>?` /
/// `List<List<T>>?` / `Map<...>?`，包括嵌套在其它类型里的同形）都在生成前
/// **明确拒绝**——否则可空标签会被静默剥掉，`null` 只能走到别的报错点，
/// 非空路径又看起来可用，是一条半开门的静默边界。两个后端共用这一份判决。
pub(crate) fn reject_unsupported_nullable_containers(mir: &Mir) -> Result<(), String> {
    fn visit(ty: &Ty, top: bool) -> Result<(), String> {
        match ty {
            Ty::Nullable(inner) => match &**inner {
                Ty::List(elem) => {
                    if top && matches!(&**elem, Ty::Int | Ty::Text) {
                        Ok(())
                    } else {
                        Err(format!(
                            "不接受可空容器 `{}`：n01 只支持标量载荷的 `List<Integer>?` 与 `List<Text>?`；\
                             其余可空列表（Number / Boolean / 记录 / 嵌套列表）尚未支持，拒绝生成",
                            ty.describe()
                        ))
                    }
                }
                Ty::Map(..) => {
                    if top && is_supported_nullable_map(inner) {
                        Ok(())
                    } else {
                        Err(format!(
                            "不接受可空容器 `{}`：n08 只支持 `Map<Text, V>?`（V = Integer / Text / Boolean）；\
                             Number / 记录 / Json / 嵌套 Map / 列表值以及非顶层嵌套的可空 Map 尚未支持，拒绝生成",
                            ty.describe()
                        ))
                    }
                }
                other => visit(other, false),
            },
            Ty::List(inner) => visit(inner, false),
            Ty::Map(k, v) | Ty::Result(k, v) => {
                visit(k, false)?;
                visit(v, false)
            }
            _ => Ok(()),
        }
    }
    for ty in mir.slot_types.values() {
        visit(ty, true)?;
    }
    for global in &mir.globals {
        visit(&global.ty, true)?;
    }
    for function in &mir.functions {
        for (_, _, ty) in &function.params {
            visit(ty, true)?;
        }
        visit(&function.ret, true)?;
    }
    for layout in &mir.types {
        for field in &layout.fields {
            visit(&field.ty, true)?;
        }
        for method in &layout.methods {
            for (_, _, ty) in &method.params {
                visit(ty, true)?;
            }
            visit(&method.ret, true)?;
        }
    }
    for closure in &mir.closures {
        for (_, _, ty) in &closure.params {
            visit(ty, true)?;
        }
        visit(&closure.ret, true)?;
    }
    // Reviewer P1：函数 / 方法 / 闭包的**函数体内**局部 `Stmt::Decl.ty` 也要扫。
    // 未收的 Nullable 不会被 lower 登记进 slot_types（第一遍只收接受的两种列表），
    // 所以只看 slot_types 会漏掉真正的局部声明。这里复用 lower 的全量遍历：
    // 含嵌套块 / if / 循环 / switch 臂 / 尾值 / Sequence·Comptime 的 prelude。
    for stmt in crate::lower::Lowerer::all_stmt_refs(mir) {
        if let Stmt::Decl { ty, .. } = stmt {
            visit(ty, true)?;
        }
    }
    Ok(())
}

/// **历史闸门（ADR 0044 P0）**：`0143cf9` 之前，LLVM 后端不发射任何 Bytes。
///
/// 当时先拒绝而不是硬发，是因为 `%hi_bytes` 要新的聚合 ABI、切片 / 相等 / 打印的运行时入口，
/// 以及两个后端逐字段一致的类型定义；半成品留下的不是"少个功能"，而是
/// **静默错值**（把 `b"ab"` 当 `i8*` 会得到以 NUL 结尾的 C 字符串）。
/// 因此与 ADR 第九节对 WASM 的处置同一条口径：给稳定码 `E-BYTES-TARGET`，明确拒绝。
///
/// **现状（`0143cf9` 起）：本函数不再被调用。** 裸 Bytes 在 LLVM 后端已经落地，
/// 只剩没有原生表示的嵌套形状要拒——那由更窄的 `ir_to_llvm::reject_unsupported_bytes_shapes`
/// 负责。这里保留原文案只作历史对照与回退参考，不要新接调用点（接上就等于把已实现的
/// Bytes 又整片拒掉）。**C 后端从来不受此限制**（那里早已落地 `hi_bytes`）。
pub fn reject_bytes_for_llvm(mir: &Mir) -> Result<(), String> {
    const CODE: &str = "E-BYTES-TARGET";
    fn has_bytes(ty: &Ty) -> bool {
        match ty {
            Ty::Bytes => true,
            Ty::List(inner) | Ty::Nullable(inner) => has_bytes(inner.as_ref()),
            Ty::Map(k, v) | Ty::Result(k, v) => has_bytes(k.as_ref()) || has_bytes(v.as_ref()),
            _ => false,
        }
    }
    let reject = |ty: &Ty| -> Result<(), String> {
        if has_bytes(ty) {
            Err(format!(
                "{CODE}：LLVM 后端尚未实现 Bytes（ADR 0044 P0 只落解释器与 C 后端），这里是 `{}`。用 --backend=c 或解释器运行",
                ty.describe()
            ))
        } else {
            Ok(())
        }
    };
    for ty in mir.slot_types.values() {
        reject(ty)?;
    }
    for global in &mir.globals {
        reject(&global.ty)?;
    }
    for function in &mir.functions {
        for (_, _, ty) in &function.params {
            reject(ty)?;
        }
        reject(&function.ret)?;
    }
    for layout in &mir.types {
        for field in &layout.fields {
            reject(&field.ty)?;
        }
        for method in &layout.methods {
            for (_, _, ty) in &method.params {
                reject(ty)?;
            }
            reject(&method.ret)?;
        }
    }
    for closure in &mir.closures {
        for (_, _, ty) in &closure.params {
            reject(ty)?;
        }
        reject(&closure.ret)?;
    }
    for stmt in crate::lower::Lowerer::all_stmt_refs(mir) {
        if let Stmt::Decl { ty, .. } = stmt {
            reject(ty)?;
        }
    }
    Ok(())
}
/// n01 的 `??` 负例文案（C / LLVM 共用）：`List<T>? ?? null` 本轮不做成可空结果。
pub(crate) const OPTIONAL_LIST_COALESCE_NULL_MESSAGE: &str =
    "`??` 右侧为 null 的 `List<T>? ?? null` 尚未支持（本批不扩成可空结果类型）：右侧请给出同载荷的列表，例如 `?? []`";
/// n08 的 `??` 负例文案（C / LLVM 共用）：`Map<Text, V>? ?? null` 同样不做成可空结果。
pub(crate) const OPTIONAL_MAP_COALESCE_NULL_MESSAGE: &str =
    "`??` 右侧为 null 的 `Map<Text, V>? ?? null` 尚未支持（本批不扩成可空结果类型）：右侧请给出同载荷的 Map，例如 `?? {}`";

/// 把一个 MIR 模块生成 C 源码。
pub fn compile(mir: &Mir) -> Result<String, String> {
    compile_inner(mir, false, false)
}

/// 静态库产物（`henosis build --lib`，ADR 0043 D6）：同一份生成器，只是**不发 main**。
///
/// 为什么不复用 `compile` 再删掉 main：删文本是"生成后手术"，与生成器自己的
/// 结构脱节。这里只有一个开关（`suppress_main`），exit 仍走同一个 `finish`。
pub fn compile_library(mir: &Mir) -> Result<String, String> {
    compile_inner(mir, false, true)
}

/// 探针构建：与 [`compile`] 同一份生成器，只在 `main` 体末尾多发一次
/// `hi_mem_probe_report()`（C 运行时在 `-DHENOSIS_MEM_PROBE` 下才定义它；插入点
/// 已终止时同样不发——那条语句不可达，报告缺失会让探针套件直接红）。
///
/// **为什么必须是另一个入口，而不是「永远发一个空调用」**：C 产物同时是 WASM 的
/// 输入（`main.rs` 的 `build_wasm` 把运行时前缀换成 `wasm_runtime.c`），无条件发
/// 报告调用会让 WASM 链接缺符号。默认路径（[`compile`]）因此不发任何探针调用；
/// **不用堆容器**的模块，用户代码段与探针接入前逐字节相同：闭包环境与
/// List / Cell / Map / record box 的载荷都走运行边界 arena，那类模块在两条路径上
/// 都会多出 `hi_run_alloc` / `hi_run_arena_release` 的生命周期调用（ADR 0040 P2，
/// 见文件头），那是修复本身、不是探针。运行时前缀里多出的探针块在缺省构建下被
/// 预处理掉，**预处理后与改动前完全一致**。
pub fn compile_with_mem_probe(mir: &Mir) -> Result<String, String> {
    compile_inner(mir, true, false)
}

fn compile_inner(mir: &Mir, mem_probe: bool, lib: bool) -> Result<String, String> {
    reject_unsupported_nullable_containers(mir)?;
    let mut generator = Generator {
        mem_probe,
        suppress_main: lib,
        ..Generator::default()
    };
    // 行号表：换行符的字节偏移（运行时错误信息要用真实行号）。
    generator.line_of_byte = mir
        .source_lines
        .iter()
        .map(|&offset| offset)
        .collect();
    generator.emit_module(mir)?;
    generator.finish()
}

/// 一个类方法的发射信息（来自 `TypeLayout.methods`）。
#[derive(Clone)]
struct ClassMethod {
    owner: String,
    /// 类方法用 `hi_cls_<Name>`，记录的 extend 方法用 `hi_ext_<Name>`。
    is_class: bool,
   name: String,
   params: Vec<(String, String)>,
   ret: String,
    /// 返回值的**声明类型**（MIR 的 `Ty`）：`ret` 只剩 C 类型，而嵌套列表的容器
    /// 一致性闸门（`check_nested_list_value`）要看语义类型里的内层容器。
    ret_ty: crate::ir::Ty,
   field_refs: Vec<(crate::ir::SymbolId, String)>,
    /// 形参的槽 id（方法体里读形参用 Slot）。
    param_slots: Vec<(crate::ir::SymbolId, String, crate::ir::Ty)>,
    body: crate::ir::Block,
    origin: crate::ir::Origin,
}

/// Map 值类型 `V` 的**后端无关类别**——两个后端唯一共用的那张表。
///
/// 为什么要有它（这一批的核心教训）：`ir_to_c` 与 `ir_to_llvm` 各自维护一份
/// 「V → 类型 / 装箱 / 打印」的映射，历史上两边各自漏项，表现是同一段程序
/// 在两个后端报**不同**的「尚未支持」。这里把**分类**抽成单一事实源：
/// 哪些 V 支持、各属哪一类只判一次，两个后端都查它——于是「给 C 侧加了、
/// 忘了 LLVM 侧」不再可能（两边连 match 的臂都同源）。
///
/// 仍然按后端分开的只有**表示细节**（C 的 `hi_val` 标签 + `hi_*` 类型名，
/// LLVM 的 `%hi_val` 槽 + LLVM 类型名）：它们本就是各自的 ABI，强并会错。
/// 差异记在这里，而不是散在两处注释里：
///
/// | 类别 | C 侧 V | LLVM 侧 V | C 装箱标签 | LLVM 装箱标签 |
/// |---|---|---|---|---|
/// | Int | `hi_int` | `i64` | 1 | 1 |
/// | Num | `hi_float` | `double` | 2 | 2 |
/// | Bool | `int` | `i1`（槽里按 i64） | 3 | 3 |
/// | Text | `const char*` | `i8*` | 4 | 4 |
/// | Record | 记录名（typedef） | `%<Record>*` | 5 | 5 |
/// | Json | `hi_json*` | `%hi_json*` | 6 | 6 |
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MapValueKind {
    Int,
    Num,
    Bool,
    Text,
    Json,
    Record,
    /// n10：V 本身是 `Map<Text, Map<Text, Integer|Text|Boolean>>` 的内层 Map。
    Map,
}

impl MapValueKind {
    /// 报错与注释里给人看的写法（两处共用，避免各写一份中文）。
    pub(crate) fn describe(self) -> &'static str {
        match self {
            MapValueKind::Int => "Integer",
            MapValueKind::Num => "Number",
            MapValueKind::Bool => "Boolean",
            MapValueKind::Text => "Text",
            MapValueKind::Json => "Json",
            MapValueKind::Record => "记录",
            MapValueKind::Map => "Map",
        }
    }
}

/// 生成期**值键**：一个能递归表达「容器里再套容器」的类型键（PR0 的唯一语法）。
///
/// **为什么需要一份键语法**：`hi_rlist` 的布局是 `{ len, void **items }`——运行时
/// 只知道「一串指针」，元素**是什么**只有生成期知道。所以元素类型必须能挂在
/// 「打印器 / 比较器 / 解引用」的选择上。历史上这件事有两个并行答案：
/// `rlist_elements`（解引用用，只存记录名）与 `rlist_printers_keys`（打印用，
/// 键是裸字符串）。裸字符串能表达「记录 / Map / Json」，但**说不出「列表的列表」**：
/// `hi_ilist` 与 `hi_rlist` 都是**容器名**，而容器名不是值类型——
/// `List<List<Integer>>` 的元素是「另一个 `hi_ilist` 值」，不是 `hi_ilist` 这个名字本身。
///
/// 收敛后的语法只有三条（右侧是**键文本**，两个后端共用同一套前缀）：
///
/// ```text
/// ValueKey := <标量 / 记录 / Json 句柄的 ctype>   // hi_int / const char* / User / hi_json* / i8* / %User …
///           | 'hi_map#'  ValueKey                // Map<Text, V>，V 可以再是 Map / List
///           | 'hi_list#' <元素容器的 ctype>        // List<E>：E 由哪个容器承载（hi_ilist / %hi_ilist …）
/// ```
///
/// **只有前缀是共享语法**，前缀后面一律是「后端自己的类型名」：C 侧 `hi_ilist`、
/// LLVM 侧 `%hi_ilist`。两种写法不会冲突（`%` 只在 LLVM 出现），所以解析器
/// 不需要知道自己在哪个后端——这正是两边能共用同一份 `parse` 的原因。
///
/// 为什么必须先收敛：`hi_map#…` 的既有实现是 `strip_prefix` 套 `strip_prefix`
/// 的字符串手术（`map_value_of` / `value_optional_ctype` 都在用）。再叠一层
/// `hi_list#…` 就是「手术套手术」，而递归形态（`hi_map#hi_map#hi_int`）压根
/// 没法用 `strip_prefix` 表达——它需要的是「先拆前缀、再递归」。
///
/// **本类型不改变任何行为**：它只把既有的键字符串解析成分支，判决仍然落在
/// 原来那些 match 上（`map_value_kind_of_ctype` / `val_printer` / …）。
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) enum ValueKey {
    /// 标量 / 记录 / Json 句柄：键就是这个 ctype 本身（**不做任何归一化**）。
    Scalar(String),
    /// `Map<Text, V>`：`hi_map#<V 的键>`。
    Map(Box<ValueKey>),
    /// `List<E>`：`hi_list#<承载 E 的容器 ctype>`。
    List(String),
}

impl ValueKey {
    /// 键文本 → `ValueKey`。**这是键语法的唯一解析点**（两个后端都走它）。
    pub(crate) fn parse(text: &str) -> ValueKey {
        if let Some(rest) = text.strip_prefix("hi_map#") {
            return ValueKey::Map(Box::new(ValueKey::parse(rest)));
        }
        if let Some(rest) = text.strip_prefix("hi_list#") {
            return ValueKey::List(rest.to_string());
        }
        ValueKey::Scalar(text.to_string())
    }

    /// `ValueKey` → 规范键文本（与 `parse` 互为逆运算，用于登记表 / 缓存键）。
    pub(crate) fn text(&self) -> String {
        match self {
            ValueKey::Scalar(text) => text.clone(),
            ValueKey::Map(value) => format!("hi_map#{}", value.text()),
            ValueKey::List(container) => format!("hi_list#{container}"),
        }
    }

    /// 列表元素的容器 ctype；不是列表键就 `None`。
    pub(crate) fn container(&self) -> Option<&str> {
        match self {
            ValueKey::List(container) => Some(container),
            _ => None,
        }
    }
}

/// 一个类型名是不是**列表容器**（C 与 LLVM 两种写法都认）。
///
/// 只覆盖运行时真有布局的那几个。`hi_illist` **不在其中**——它是 `Iter.chunk`
/// 的专用块列表（`{ len, hi_ilist *items }`），不是「任意列表的列表」的通用表示；
/// 把它算进容器会让「chunk 结果再进列表」生成两种互不兼容的嵌套表示。
pub(crate) fn is_list_container(ty: &str) -> bool {
    matches!(
        ty,
        "hi_ilist"
            | "hi_slist"
            | "hi_vlist"
            | "hi_rlist"
            | "hi_entries"
            | "%hi_ilist"
            | "%hi_slist"
            | "%hi_vlist"
            | "%hi_rlist"
            | "%hi_entries"
    )
}

/// 「元素是列表的列表，但内层容器自己也需要元素打印器」的统一报错。
///
/// 两个后端共用同一段文案：同一条程序在 C / LLVM 上必须给出**一模一样**的拒绝
/// 理由（与 `list_higher_order_u_unsupported` 同一条理由），否则用户会以为撞上
/// 两个不同的限制。
pub(crate) fn nested_list_printer_unsupported(container: &str) -> String {
    format!(
        "还不能打印元素是 {container} 列表的嵌套列表：{container} 自身也需要一个元素打印器，\
        属下一批（本批只覆盖元素是 Integer / Text / Number / Boolean 列表的嵌套列表）"
    )
}

/// **嵌套列表的容器一致性闸门**的统一文案（两个后端共用）。
///
/// 为什么必须拒绝而不是「挑一个能用的容器」：外层 `List<List<T>>` 的表示是
/// `hi_rlist`（`void **`），元素是**装箱的容器副本**；打印器 / 比较器 / 元素解引用
/// 都按**键里的容器**（取自声明）解释那份副本。而副本的容器是 `emit_list` 按
/// 每个内层列表**自己的**元素装出来的。两者不一致时，读那份副本就是按错的布局
/// 解释——实测 `List<List<Number>> = [[1], [2]]` 在 C 上印出
/// `[[2], 6.95148441688727e-310]`（**静默错值**）。
///
/// 真正支持 `List<Integer>` → `List<Number>` 的逐元素拓宽（`hi_ilist` → `hi_vlist`）
/// 属 coerce 家族（n01），不在本批；这里明确拒绝，与基线（`1dc2edfa`）的拒绝行为一致。
pub(crate) fn nested_list_container_mismatch(expected: &str, actual: &str) -> String {
    format!(
        "拒绝生成这个嵌套列表：声明类型的内层容器是 {expected}，而这里的内层列表实际是 {actual}。\
         外层 hi_rlist 的元素是**装箱的容器副本**，打印 / 比较 / 解引用都按声明挑的容器\
         解释它；两者不一致会按错的布局读那份副本（静默错值）。\
         请让内层元素与声明一致（例如 List<List<Number>> 写 [[1.5], [2.0]]），\
         或改用元素类型相同的 List<List<Integer>> / List<List<Text>>。"
    )
}

/// 同一个嵌套列表里**内层容器不一致**时的统一文案（两个后端共用）。
///
/// 例：`[[1.5], [2]]` 的首个内层列表是 `hi_vlist`、第二个是 `hi_ilist`。外层
/// `hi_rlist` 只能按**一个**容器解释它的元素（打印器 / 比较器按键选），混合容器
/// 必然按错布局读其中一种——实测 LLVM 上印出 `[[1.5], [0.0]]`（静默错值）。
/// 所以这里明确拒绝，不做隐式统一。
pub(crate) fn nested_list_elements_disagree(first: &str, other: &str) -> String {
    format!(
        "拒绝生成这个嵌套列表：同一个列表里的内层列表容器不一致（{first} 与 {other}）。\
         外层 hi_rlist 只能按一个容器解释元素，混合容器会按错布局读（静默错值）。\
         请让所有内层元素的类型一致（例如 [[1.5], [2.0]] 或 [[1], [2]]）。"
    )
}

/// 闭包返回嵌套列表却**没有标注返回类型**时的统一文案（两个后端共用）。
///
/// 无标注时 MIR 里闭包的 `ret` 是 `Ty::Unknown`：C 会按 `hi_int` 落码（把 `hi_rlist`
/// 塞进 `hi_int` 返回位置 → **非法 C**），而闸门也拿不到内层容器、无法核对。所以
/// 这里统一**明确拒绝**并要求补 `-> List<List<T>>`，而不是猜一个容器。
pub(crate) fn unannotated_closure_nested_list() -> String {
    "闭包返回嵌套列表时必须标注返回类型（例如 `() -> List<List<Integer>>`）：".to_string()
        + "没有标注时原生侧拿不到内层容器——按 `hi_int` 落码会生成编译不过的 C，"
        + "按别的容器落码则会按错布局读元素（静默错值）。请在闭包上补 `-> List<List<T>>`。"
}

/// `Ty` → Map 值类别。`None` = 这个 V 两个后端都还不支持。
///
/// **这是「Map 的 V 支持哪些类型」的唯一判决点**（`ir_to_c` 与 `ir_to_llvm`
/// 都调它）。新增一种 V 时只改这里 + 两个后端各自的「类别 → 表示」match。
pub(crate) fn map_value_kind(ty: &Ty) -> Option<MapValueKind> {
    match ty {
        Ty::Int => Some(MapValueKind::Int),
        Ty::Num => Some(MapValueKind::Num),
        Ty::Bool => Some(MapValueKind::Bool),
        Ty::Text => Some(MapValueKind::Text),
        // `Json` 在 MIR 里是具名类型（`Ty::Named("Json")`），与用户记录同名空间，
        // 但它在 C / LLVM 两侧都是运行时句柄而不是 typedef 出来的聚合。
        Ty::Named(name) if name == "Json" => Some(MapValueKind::Json),
        Ty::Named(_) => Some(MapValueKind::Record),
        // `T?` 按内层类型表示（与 `ctype` 的 `Ty::Nullable` 分支同口径）。
        Ty::Nullable(inner) => map_value_kind(inner),
        // n10：Map 值 = Map（只有一层，叶子 = Integer / Text / Boolean）。
        Ty::Map(key, value)
            if matches!(key.as_ref(), Ty::Text) && is_supported_nested_map_value(value) =>
        {
            Some(MapValueKind::Map)
        }
        _ => None,
    }
}

/// 列表高阶方法（`map` / `fold`）的泛型参数 U 不是 Integer 时的**统一报错文案**。
///
/// 两个后端共用这一段文本：同一条程序在 C / LLVM 上必须给出**一模一样**的
/// 拒绝理由，否则用户会以为撞上了两个不同的限制。
///
/// 为什么必须报错而不是接着生成（这一批缺陷的教训）：
/// `list.md` 写的是 `map(f: (T) => U) -> List<U>`、`fold(init: U, f: (U, T) => U) -> U`
/// —— 结果表示取决于泛型参数 U。而两个后端**只有 U = Integer 的实现**，旧代码把
/// U 硬编码成「接收者表示 / `hi_int`」，于是 `[1, 2].map(x => x * 1.5)` 在 C 与
/// LLVM 上都静默给 `[1, 3]`、`fold(0.0, (a, x) => a + x)` 给 `3`，**退出码 0**。
///
/// **「推得出 U」也不等于「推得对」**：lambda 体依赖外部（调用返回 `Unknown`、
/// `if` 两支类型不同）时推断不可靠，而推断错了就是静默错值——比「不支持」严重
/// 得多。所以这里只放行 U = Integer，其余形态一律明确停下。
pub(crate) fn list_higher_order_u_unsupported(method: &str, u_name: &str) -> String {
    format!(
        "`{method}` 的结果类型 U 是 {u_name}，而当前只支持 U = Integer：\
         List<{u_name}> 的结果表示还没有实现，旧实现会把结果**静默截断成整数**。\
         这里拒绝生成，而不是给你一个错值。\
         请把映射 / 归约改成 Integer，或改用 fold / 手工循环。"
    )
}

/// 列表高阶方法的 U **推不出来**时的统一报错文案（与上面同一条理由）。
pub(crate) fn list_higher_order_u_unknown(method: &str) -> String {
    format!(
        "`{method}` 的结果类型 U 推不出来（lambda 体依赖外部推断 / 实参不是 lambda 字面量），\
         而当前只支持 U = Integer。按推测的类型落码会静默给出**错值**，\
         所以这里拒绝生成。请把 lambda 改成返回 Integer 的自足表达式，或显式改写成循环。"
    )
}

/// LLVM 类型 → 报错里给人看的语言类型名（与 `scalar_language_name` 同一张表，
/// 只是键是 LLVM 类型名）。两个后端报错文案必须一致，所以两边都落在这里。
pub(crate) fn llvm_scalar_language_name(llvm: &str) -> &str {
    match llvm {
        "i64" => "Integer",
        "double" => "Number",
        "i1" | "i32" => "Boolean",
        "i8*" => "Text",
        "%hi_val" => "Number",
        other => other,
    }
}

/// 后端 C 类型 → 报错里给人看的语言类型名。
///
/// 只覆盖列表元素可能出现的标量；其余原样给出（用户看到的是记录名等），
/// 比硬编一个「未知类型」更有用。
pub(crate) fn scalar_language_name(ctype: &str) -> &str {
    match ctype {
        "hi_int" => "Integer",
        "hi_float" => "Number",
        "int" => "Boolean",
        "const char*" => "Text",
        "hi_val" => "Number",
        other => other,
    }
}

/// JSON 无类型树的**种类**（`switch j { JsonObject(fields) => ... }` 的判定依据）。
///
/// 这是「Json 构造器模式名 → 运行时种类编号」的**唯一判决点**：`ir_to_c` 与
/// `ir_to_llvm` 都查它，两边都不许再各写一份编号表。编号本身也不在这里另定——
/// `json::KIND_*` 是解释器（`json::kind()`）与原生运行时（`hi_json_kind_value`
/// → `rt_json_kind` → `json::kind()`）共用的那一份，这里只是把名字接上去。
///
/// 为什么需要它：六个 Json 构造器模式都是**裸名字**，按 `lower_pattern` 的规则
/// 落成 `Pattern::Variant`（`payload` 视写法有无）；判决权放在后端、判据是
/// 「被匹配值是不是 Json」，不存在「Json 变体名白名单」的第二份拷贝，
/// 加第七个变体也只改这里。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum JsonKind {
    Null,
    Bool,
    Number,
    String,
    Array,
    Object,
}

impl JsonKind {
    /// 运行时 `hi_json_kind_value` 的编号，即 `json::KIND_*`。
    pub(crate) fn code(self) -> i64 {
        match self {
            JsonKind::Null => crate::json::KIND_NULL,
            JsonKind::Bool => crate::json::KIND_BOOL,
            JsonKind::Number => crate::json::KIND_NUMBER,
            JsonKind::String => crate::json::KIND_STRING,
            JsonKind::Array => crate::json::KIND_ARRAY,
            JsonKind::Object => crate::json::KIND_OBJECT,
        }
    }

    /// 六个变体名的规范写法（报错时列出来，别让用户去翻文档）。
    pub(crate) const NAMES: [&'static str; 6] = [
        "JsonNull",
        "JsonBool",
        "JsonNumber",
        "JsonString",
        "JsonArray",
        "JsonObject",
    ];
}

/// 列表字面量的 C 表示形态（`hi_ilist` / `hi_slist` / `hi_vlist` / `hi_rlist` / `hi_entries`）。
///
/// **打印分派与生成必须用同一份判据。** 以前两边各推一套：`emit_list` 决定产物是哪种
/// 容器，打印侧却按 AST 形状 / `list_ctype` 另推一次——`value_ctype_opt` 对文本列表
/// 给的是 `hi_ilist`（那个函数自己也注明只用来接住 MIR 缺失的情形），于是
/// `print(["a", "b"])` 会挑到 `hi_print_ilist`，C 里就是类型不匹配。
#[derive(Clone, PartialEq, Eq, Debug)]
enum ListKind {
    /// 整数元素 / 定长 / 段修饰符 / 空槽 / 空列表 → `hi_ilist`。
    Ints,
    /// 元素全是文本 → `hi_slist`。
    Texts,
    /// 元素是 Number / Boolean → `hi_vlist`（带标签值槽）。第二个值是元素的 C 类型。
    Values(String),
    /// 元素是记录 / 类实例 → `hi_rlist`（元素是堆上副本的指针）。
    Records,
    /// 元素是映射字面量 / Map 值 → `hi_rlist`（元素同样是堆上副本的指针）。
    ///
    /// 与 `Records` 共用运行期表示是刻意的：`hi_rlist.items` 本来就是
    /// `void **`，运行时不需要知道元素是什么，**只有打印 / 解引用要看元素类型**。
    /// 而元素类型已经有一张登记表（`rlist_elements`，记录列表用了几轮），
    /// 新造一份 `hi_mlist` 只会让「哪张表说元素类型」变成两个答案。
    Maps,
    /// 元素是 Json 句柄（`hi_json *`）→ `hi_rlist`（元素本身就是指针，**不装箱**）。
    Jsons,
    /// 元素是**另一个列表容器**（`[[1, 2], [3]]`）→ `hi_rlist`（元素是堆上容器副本的指针）。
    ///
    /// 与 `Records` / `Maps` / `Jsons` 共用同一个运行期表示仍然是那个理由：
    /// `hi_rlist.items` 本来就是 `void **`，运行时不需要知道元素是什么，
    /// **只有打印 / 解引用要看元素类型**——而那件事已经有 `rlist_printers_keys`
    /// 一张登记表，键是 `hi_list#<元素容器>`（见 `ValueKey`）。
    ///
    /// 新造一个 `hi_llist` 只会让「哪个容器装什么」多一份判据，而这段判断在
    /// `ListKind::Maps` 已经写过一次。
    Lists,
    /// `MapEntry(…)` 列表 → `hi_entries`（并行键值数组）。
    Entries,
}

/// 模式名 → Json 种类。**唯一判决点**；`None` = 不是 Json 的构造器模式名。
///
/// 用逐项 `match` 而不是「PascalCase 且以 Json 开头」之类的形状猜测：反例
/// （用户 union 的 `Attack`、字面量文本 `"1"`）必须落到 `None`——猜错就静默走错分支。
pub(crate) fn json_kind_of(name: &str) -> Option<JsonKind> {
    match name {
        "JsonNull" => Some(JsonKind::Null),
        "JsonBool" => Some(JsonKind::Bool),
        "JsonNumber" => Some(JsonKind::Number),
        "JsonString" => Some(JsonKind::String),
        "JsonArray" => Some(JsonKind::Array),
        "JsonObject" => Some(JsonKind::Object),
        _ => None,
    }
}

/// **标准库具名类型**（`DateTime` / `Duration` / `Json` / `Regex`）在 C 侧的表示。
///
/// 这张表与本模块的 `param_ctype` 是**两个先后步骤**，不是两套判据：
///
/// 1. `param_ctype` 先查用户布局（`class_layouts` / `record_layouts`）——
///    用户自己定义的同名类型**优先**，与 LLVM 侧 `llvm_type` 的顺序
///    （先 `named_types`、再 `stdlib_named_llvm`）逐条对应；
/// 2. 布局里没有，才落到这里问「这是不是标准库具名类型」；
/// 3. 还不是，才是 union 别名（`hi_int`）。
///
/// 以前第 2 步**不存在**：`Ty::Named(_) => "hi_int"` 让所有被静态标注过的
/// 标准库具名类型塌成整数，形参 / 返回值 / 记录字段三处全中。
/// `fn f(j: Json)` 的形参因此是 `hi_int`，`j.length` 报
/// 「`hi_int` 上的方法」；内建调用返回值因为走的是 `builtin_return`
/// 那张表，一直是正确的——所以 `examples/runnable/17-time.henosis` 全绿，
/// 这个洞藏了很久。
///
/// 返回 `None` = 不是标准库具名类型，由调用方按 union 别名处理。
pub(crate) fn stdlib_named_ctype(name: &str) -> Option<&'static str> {
    match name {
        "DateTime" => Some("hi_datetime"),
        "Duration" => Some("hi_duration"),
        // Json / Regex 在 C 里是**运行时句柄**（不透明指针），与 LLVM 侧的
        // `%hi_json*` / `%hi_regex*` 同构。空白的写法与 `builtin_return` 一致。
        "Json" => Some("hi_json *"),
        "Regex" => Some("hi_regex *"),
        // `Url`：语言层是内建记录，原生侧是**不透明句柄**（布局只属于
        // `cbackend_native.c`，见那里的「Url」一节）。
        "Url" => Some("hi_url *"),
        _ => None,
    }
}

/// 内建 net 记录里**可合成 C 布局**的那几个（与 `synthesize_net_record` 同一张表）。
fn is_builtin_net_record(name: &str) -> bool {
    matches!(name, "HeaderEntry" | "Header" | "Tls" | "Request" | "Response")
}

/// 内建 net 记录在 C 侧的**内部保留类型名**（与 LLVM 的 %hi_net_* 对应）。
/// 用户声明的同名 record 占可见名 `Header` / `Tls` / ...，内建占 `hi_net_*`，两者分开。
fn net_c_type(name: &str) -> Option<&'static str> {
    Some(match name {
        "HeaderEntry" => "hi_net_HeaderEntry",
        "Header" => "hi_net_Header",
        "Tls" => "hi_net_Tls",
        "Request" => "hi_net_Request",
        "Response" => "hi_net_Response",
        _ => return None,
    })
}

/// 保留名 → 逻辑名（打印时显示 Tls / Request 等用户可见记录名）。
fn net_logical_name(c_name: &str) -> Option<&'static str> {
    Some(match c_name {
        "hi_net_HeaderEntry" => "HeaderEntry",
        "hi_net_Header" => "Header",
        "hi_net_Tls" => "Tls",
        "hi_net_Request" => "Request",
        "hi_net_Response" => "Response",
        _ => return None,
    })
}

/// 递归收集一个 `Ty` 里出现的内建 net 记录名（供「仅类型使用」预扫描）。
fn collect_builtin_net_record_names(ty: &Ty, out: &mut std::collections::BTreeSet<String>) {
    match ty {
        Ty::Named(name) if is_builtin_net_record(name) => {
            out.insert(name.clone());
        }
        Ty::List(inner) | Ty::Nullable(inner) => collect_builtin_net_record_names(inner, out),
        Ty::Map(key, value) | Ty::Result(key, value) => {
            collect_builtin_net_record_names(key, out);
            collect_builtin_net_record_names(value, out);
        }
        _ => {}
    }
}

/// 递归扫描 MIR 值里的内建 net 构造调用（`Author(...)` 等），用于生成前预合成布局。
///
/// 仅扫 `Ty` 声明不够：`Header(entries: [HeaderEntry(...)])` 的元素类型只出现在
/// 内联列表字面量里（net-integration k2/p8）。布局若晚于 `list_kind` 合成，
/// 列表会被误判成 `ListKind::Ints`。
fn collect_net_ctor_calls_in_value(value: &Value, out: &mut std::collections::BTreeSet<String>) {
    match value {
        Value::Call { callee, recv, args, .. } => {
            if let Callee::Function { name, .. } = callee {
                if net_c_type(name).is_some() {
                    out.insert(name.clone());
                }
            }
            if let Some(recv) = recv {
                collect_net_ctor_calls_in_value(recv, out);
            }
            for arg in args {
                collect_net_ctor_calls_in_value(&arg.value, out);
            }
        }
        Value::Binary { left, right, .. } => {
            collect_net_ctor_calls_in_value(left, out);
            collect_net_ctor_calls_in_value(right, out);
        }
        Value::Unary { operand, .. } => collect_net_ctor_calls_in_value(operand, out),
        Value::List { items, .. } => collect_net_ctor_calls_in_list(items, out),
        Value::Map { entries, .. } => {
            for (key, value) in entries {
                collect_net_ctor_calls_in_value(key, out);
                collect_net_ctor_calls_in_value(value, out);
            }
        }
        Value::Tuple { items, .. } => {
            for item in items {
                collect_net_ctor_calls_in_value(item, out);
            }
        }
        Value::If { cond, then_value, else_value, .. } => {
            collect_net_ctor_calls_in_value(cond, out);
            collect_net_ctor_calls_in_value(then_value, out);
            collect_net_ctor_calls_in_value(else_value, out);
        }
        Value::Match { scrutinee, arms, .. } => {
            collect_net_ctor_calls_in_value(scrutinee, out);
            for arm in arms {
                match &arm.body {
                    MatchBody::Block(block) => collect_net_ctor_calls_in_block(block, out),
                    MatchBody::Value(value) => collect_net_ctor_calls_in_value(value, out),
                }
            }
        }
        Value::Interpolate { parts, .. } => {
            for part in parts {
                if let InterpPart::Value(value) = part {
                    collect_net_ctor_calls_in_value(value, out);
                }
            }
        }
        Value::Comptime { prelude, value, .. } => {
            for stmt in prelude {
                collect_net_ctor_calls_in_stmt(stmt, out);
            }
            collect_net_ctor_calls_in_value(value, out);
        }
        Value::Sequence { prelude, value, .. } => {
            for stmt in prelude {
                collect_net_ctor_calls_in_stmt(stmt, out);
            }
            collect_net_ctor_calls_in_value(value, out);
        }
        Value::Assign { target, value, .. } => {
            collect_net_ctor_calls_in_place(target, out);
            collect_net_ctor_calls_in_value(value, out);
        }
        Value::Load(place) | Value::Field(place) | Value::Index(place) => {
            collect_net_ctor_calls_in_place(place, out);
        }
        _ => {}
    }
}

fn collect_net_ctor_calls_in_place(place: &Place, out: &mut std::collections::BTreeSet<String>) {
    match place {
        Place::Slot(_) => {}
        Place::Index(base, index) => {
            collect_net_ctor_calls_in_place(base, out);
            collect_net_ctor_calls_in_value(index, out);
        }
        Place::Field(base, _) => collect_net_ctor_calls_in_place(base, out),
        Place::Deref(value) => collect_net_ctor_calls_in_value(value, out),
    }
}

fn collect_net_ctor_calls_in_list(init: &ListInit, out: &mut std::collections::BTreeSet<String>) {
    match init {
        ListInit::Items(items) => {
            for item in items {
                collect_net_ctor_calls_in_value(item, out);
            }
        }
        ListInit::Sized(len) => collect_net_ctor_calls_in_value(len, out),
        ListInit::Filled { len, value } => {
            collect_net_ctor_calls_in_value(len, out);
            collect_net_ctor_calls_in_value(value, out);
        }
        ListInit::Segmented { len, ops } => {
            collect_net_ctor_calls_in_value(len, out);
            for op in ops {
                match op {
                    ListSegment::Fill(value) => collect_net_ctor_calls_in_value(value, out),
                    ListSegment::Started(values) | ListSegment::Ended(values) => {
                        for value in values {
                            collect_net_ctor_calls_in_value(value, out);
                        }
                    }
                }
            }
        }
        ListInit::Holes(slots) => {
            for slot in slots.iter().flatten() {
                collect_net_ctor_calls_in_value(slot, out);
            }
        }
    }
}

fn collect_net_ctor_calls_in_block(block: &Block, out: &mut std::collections::BTreeSet<String>) {
    for stmt in &block.stmts {
        collect_net_ctor_calls_in_stmt(stmt, out);
    }
    if let Some(tail) = &block.tail {
        collect_net_ctor_calls_in_value(tail, out);
    }
}

fn collect_net_ctor_calls_in_stmt(stmt: &Stmt, out: &mut std::collections::BTreeSet<String>) {
    match stmt {
        Stmt::Decl { init: Some(value), .. } => collect_net_ctor_calls_in_value(value, out),
        Stmt::Assign { target, value, .. } => {
            collect_net_ctor_calls_in_place(target, out);
            collect_net_ctor_calls_in_value(value, out);
        }
        Stmt::Expr(value) => collect_net_ctor_calls_in_value(value, out),
        Stmt::If { cond, then_block, else_block, .. } => {
            collect_net_ctor_calls_in_value(cond, out);
            collect_net_ctor_calls_in_block(then_block, out);
            if let Some(block) = else_block {
                collect_net_ctor_calls_in_block(block, out);
            }
        }
        Stmt::While { cond, body, .. } => {
            collect_net_ctor_calls_in_value(cond, out);
            collect_net_ctor_calls_in_block(body, out);
        }
        Stmt::For { iterable, body, .. } => {
            collect_net_ctor_calls_in_value(iterable, out);
            collect_net_ctor_calls_in_block(body, out);
        }
        Stmt::Partition { iterable, parts, timeout, body, .. } => {
            collect_net_ctor_calls_in_value(iterable, out);
            collect_net_ctor_calls_in_value(parts, out);
            if let Some(value) = timeout {
                collect_net_ctor_calls_in_value(value, out);
            }
            collect_net_ctor_calls_in_block(body, out);
        }
        Stmt::Switch { scrutinee, arms, .. } => {
            collect_net_ctor_calls_in_value(scrutinee, out);
            for arm in arms {
                match &arm.body {
                    MatchBody::Block(block) => collect_net_ctor_calls_in_block(block, out),
                    MatchBody::Value(value) => collect_net_ctor_calls_in_value(value, out),
                }
            }
        }
        Stmt::Block(block) => collect_net_ctor_calls_in_block(block, out),
        Stmt::Return { value: Some(value), .. } => collect_net_ctor_calls_in_value(value, out),
        _ => {}
    }
}

/// 一个 C 类型是不是 Json 句柄。
///
/// 指针声明在既有产物里有两种写法（`hi_json*` / `hi_json *`），比对前抹掉空白
/// ——与 `map_value_kind_of_ctype` 同一条口径，不另立一套。
pub(crate) fn is_json_ctype(ctype: &str) -> bool {
    let bare: String = ctype.chars().filter(|c| !c.is_whitespace()).collect();
    bare == "hi_json*"
}

/// 标量被匹配值的语言层种类（`switch` 主语的 `Boolean` / `Integer` / `Number`）。
///
/// `switch` 的模式相等是**按类型的严格相等**：解释器比的是 `Value` 枚举本身
/// （`Value::Int(2) != Value::Float(2.0)`、`Value::Bool(true) != Value::Int(1)`），
/// 而 C 的 `==` 会把整数提升成浮点。所以「整数模式能不能匹配 Number 主语」
/// 不是各后端按目标语言的隐式转换各自决定的事——判决在这里，两个后端只负责
/// 把结论翻成各自的比较指令（见 `scalar_match`）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ScalarSubject {
    Boolean,
    Integer,
    Number,
    /// union 别名的值（`type Action = Attack | Defend` 的 `Attack`）。
    ///
    /// **表示上与 Integer 同形**（C 的 `hi_int` / LLVM 的 `i64`），所以两种后端
    /// 都拿不到它——只能由调用方按 MIR 的 `Ty::Named`（且不是记录 / 类 / Json）
    /// 判出来（见 `ir_to_c::Generator::scalar_subject_of` 与 LLVM 侧的同名判决）。
    ///
    /// 为什么非分开不可：解释器比的是 `Value` 枚举本身，
    /// `Value::Variant("Attack") != Value::Int(0)`；把变体名当枚举编号与整数主语
    /// 相比，`switch 0 { Attack => … }` 就会静默命中（2026-11-29 实测三路里两路错）。
    Union,
}

impl ScalarSubject {
    /// C 侧：`int` 是 Boolean（见 `value_ctype_opt` 的 `Literal::Bool` / 比较运算 /
    /// `not`），`hi_int` 是 Integer（union 变体值也落在这个 C 类型上），
    /// `hi_float` 是 Number。
    ///
    /// **永远给出 Integer 而不是 Union**：单看 C 类型分不出「union 变量」与
    /// 「整数变量」（两者都是 `hi_int`），那是 MIR 的信息。需要 Union 的调用方
    /// 必须在拿到 Integer 之后再用 MIR 的槽类型把它升级（见 `scalar_subject_of`）。
    pub(crate) fn of_ctype(ctype: &str) -> Option<Self> {
        match ctype {
            "int" => Some(ScalarSubject::Boolean),
            "hi_int" => Some(ScalarSubject::Integer),
            "hi_float" => Some(ScalarSubject::Number),
            _ => None,
        }
    }

    /// LLVM 侧：Boolean 的**值语义**宽度是 `i32`（见 `ValueKind`）、Integer 是
    /// `i64`、Number 是 `double`。调用方必须传值语义而不是槽宽——槽宽按声明定死，
    /// `let b = true` 的槽是 i64 但值语义是 Boolean。
    pub(crate) fn of_llvm(ty: &str) -> Option<Self> {
        match ty {
            "i32" => Some(ScalarSubject::Boolean),
            "i64" => Some(ScalarSubject::Integer),
            "double" => Some(ScalarSubject::Number),
            _ => None,
        }
    }

    /// 给人看的写法（两种后端共用，避免各写一份中文）。
    ///
    /// 现在只用在测试的失败信息里：判据本身是总函数，没有「拒绝」这条路要解释。
    #[cfg(test)]
    pub(crate) fn describe(self) -> &'static str {
        match self {
            ScalarSubject::Boolean => "Boolean",
            ScalarSubject::Integer => "Integer",
            ScalarSubject::Number => "Number",
            ScalarSubject::Union => "Union",
        }
    }
}

/// 字面量模式原文的**写法**类别。
///
/// `Pattern::Literal` 只带源码原文（`0` / `1.5` / `"x"` / `true`），
/// 「布尔 / 整数 / 浮点 / 文本」这层分类仍要**唯一一处**判出来——
/// 它只作用于字面量，裸名字已经由 `Pattern::Variant` 单独承载，不再参与猜测。
/// 两个后端各自猜过一次，各自错一点：
///
/// - C 把文本原样拼进表达式，`true` / `false` 是**未声明的标识符**（C 的布尔是
///   `<stdbool.h>` 的宏，生成产物里没有它）；
/// - LLVM 只认整数，其余一律丢给 `variant_index`，`true` / `false` 因此被编成
///   union 变体 0 / 1 —— `let b = true` 的值是 1，于是**静默走了 `false` 分支**。
///
/// 判据收在这里，只此一份。
pub(crate) enum PatternText<'a> {
    Boolean(bool),
    Integer(i64),
    Number(f64),
    /// 文本模式：保留**原文**（含引号与转义），各后端按自己的写法落到常量。
    Text(&'a str),
    /// 其余标识符：万不得已的兜底（正常的裸名字已由 `Pattern::Variant` 承载）。
    Name(&'a str),
}

/// 模式常量文本 → 写法类别。**唯一判决点**（两个后端都调它）。
///
/// 反例比正例重要（见 `docs/loop-checklist.md`「反例测试比正例更重要」）：
/// `inf` / `NaN` 能被 `f64::from_str` 解析，但它们在模式位置只可能是名字，
/// 所以只在「看起来像数字」时才试解析，而不是「解析得动就当数字」。
pub(crate) fn classify_pattern_text(text: &str) -> PatternText<'_> {
    match text {
        "true" => PatternText::Boolean(true),
        "false" => PatternText::Boolean(false),
        _ => {
            if text.starts_with('"') {
                return PatternText::Text(text);
            }
            let trimmed = text.trim();
            let body = trimmed.strip_prefix(['-', '+']).unwrap_or(trimmed);
            if body.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
                // 字面量里的下划线分隔符（`1_000`）在 C 里不是合法记号，解析时去掉。
                let digits: String = trimmed.chars().filter(|c| *c != '_').collect();
                if let Ok(value) = digits.parse::<i64>() {
                    return PatternText::Integer(value);
                }
                if let Ok(value) = digits.parse::<f64>() {
                    if value.is_finite() {
                        return PatternText::Number(value);
                    }
                }
            }
            PatternText::Name(text)
        }
    }
}

/// 一个模式常量与**标量主语**比较后命中什么（两个后端共用）。
pub(crate) enum ScalarMatch<'a> {
    /// 恒不命中：模式常量与主语不同族。语言层的相等是严格相等，没有隐式提升——
    /// 以前 C 生成 `x == 1` 让 C 把整数提升成 double，`switch 2.0 { 2 => … }`
    /// 因此命中，而解释器说不命中。
    Never,
    /// 与整数常量比较（Boolean 的 `true` / `false` 落成 1 / 0）。
    Integer(i64),
    /// 与浮点常量比较。
    Number(f64),
    /// union 变体：编号由各后端的 `variants` 表决定（谁登记谁编号）。
    Variant(&'a str),
}

/// 标量主语的模式判决。**唯一判决点**：两个后端不许各写一份「什么算命中」。
///
/// 这是个**总函数**（不返回 `Result`）：解释器对任意模式常量都能给出「命中 / 不命中」，
/// 后端没有「比基准更严格」的资格。以前这里对「union 变体名落在 Boolean / Number
/// 主语上」返回 `Err`，理由是「说不清就 Err」——但那条规则管的是**实现方的无知**，
/// 不是**语言层的裁定**：解释器（`three-way.ps1` 开头写明的语义基准）对这种程序
/// 就是「不命中」，所以后端必须同样不命中，否则又是「run 能过、build 不过」。
pub(crate) fn scalar_match<'a>(subject: ScalarSubject, text: &'a str) -> ScalarMatch<'a> {
    use PatternText as P;
    use ScalarMatch as M;
    match (subject, classify_pattern_text(text)) {
        // Boolean：`true` / `false` 就是 1 / 0；别族常量与布尔值不相等。
        (ScalarSubject::Boolean, P::Boolean(flag)) => M::Integer(i64::from(flag)),
        (ScalarSubject::Boolean, P::Integer(_) | P::Number(_) | P::Text(_)) => M::Never,
        // Integer：只有整数常量能相等；`1.5` / `true` 都不行。
        (ScalarSubject::Integer, P::Integer(value)) => M::Integer(value),
        (ScalarSubject::Integer, P::Boolean(_) | P::Number(_) | P::Text(_)) => M::Never,
        // Integer 主语上的标识符**不是**变体名：解释器比的是 `Value` 枚举本身，
        // `Value::Int(0) != Value::Variant("Attack")`。以前这里一律落到
        // `M::Variant`（按枚举编号比），于是 `let n = 0` 上的 `Attack` 命中 0——
        // 两个后端都静默给出 `atk`，而解释器说 `other`。
        (ScalarSubject::Integer, P::Name(_)) => M::Never,
        // Number：只有浮点常量能相等（`2.0` 配 `2` 在解释器里也不相等）。
        (ScalarSubject::Number, P::Number(value)) => M::Number(value),
        (ScalarSubject::Number, P::Boolean(_) | P::Integer(_) | P::Text(_)) => M::Never,
        // union 主语：标识符是变体名 → 比枚举编号；别的写法都与它不同族，
        // 解释器的结论一样是**不命中**（`Value::Variant("Attack") != Value::Int(0)`）。
        (ScalarSubject::Union, P::Name(name)) => M::Variant(name),
        (ScalarSubject::Union, P::Boolean(_) | P::Integer(_) | P::Number(_) | P::Text(_)) => {
            M::Never
        }
        // Boolean / Number 主语上没有变体（类型系统里变体只能属于 union）：
        // 解释器比的是 `Value` 枚举本身，`Value::Bool(true) != Value::Variant("Attack")`，
        // 结论是**不命中**。不许在这里报错——那会让 build 比 run 严格。
        (ScalarSubject::Boolean | ScalarSubject::Number, P::Name(_)) => M::Never,
    }
}

/// 二元 `==` / `!=` 的操作数**族别**（语言层的相等是严格相等，跨族恒不相等）。
///
/// 解释器的 `==` 是 `Value` 派生的 `PartialEq`：比的是枚举本身，
/// `Value::Int(2) != Value::Float(2.0)`、`Value::Bool(true) != Value::Int(1)`、
/// `Value::Str("2") != Value::Int(2)`——**没有任何隐式提升**（见 `eval.rs` 的
/// `eval_binary` 的 `"=="` 分支）。两个后端却是直接发原生比较，于是 C 的
/// usual arithmetic conversions 与 LLVM 的 `promote` 各自替语言做了决定：
/// `let a = 2.0; let b = 2; a == b` 在两侧都印 `true`，而基准说 `false`。
///
/// 判据收在这里，只此一份：两个后端把自己那一侧的表示翻成族别，跨族就落常量。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum EqFamily {
    Boolean,
    Integer,
    Number,
    /// union 别名的值：与 Integer 同形（`hi_int` / `i64`），只能由 MIR 的槽类型判出。
    Union,
    Text,
    /// Json 句柄（`hi_json *` / `%hi_json*`）。
    ///
    /// 单独立一族是因为解释器的 `Value::Json(Rc<Json>)` **只与** `Value::Json` 相等：
    /// 与整数 / 浮点 / 布尔 / 文本比恒为 `false`。不归族的话 `Json.of(1) == 1`
    /// 在 C 侧落成「指针与整数比较」（clang 只给一条 warning，照样编出来），
    /// 在 LLVM 侧落成「不支持的类型转换：%hi_json* -> i64」——两条路都与基准分家。
    ///
    /// 同族（Json 对 Json）时本判决返回 `None`，由两个后端各自发**深比较**
    /// （`hi_json_equal_value`），不是指针比较。
    Json,
}

impl EqFamily {
    /// C 侧：`int` 是 Boolean、`hi_int` 是 Integer、`hi_float` 是 Number、
    /// `const char*` 是 Text。其余（记录 / 列表 / 可空 / 结果聚合 / `void`）说不上，
    /// 返回 `None`——调用方退回后端原生比较（本判决只管「跨族恒不等」这一条）。
    ///
    /// union 与 Integer 在 C 类型上同形，需要 Union 的调用方要再用 MIR 升级。
    ///
    /// Json 句柄的声明有两种写法（`hi_json*` / `hi_json *`），比对前抹掉空白
    /// ——与 `is_json_ctype` 同一条口径，不另立一套。
    pub(crate) fn of_ctype(ctype: &str) -> Option<Self> {
        if is_json_ctype(ctype) {
            return Some(EqFamily::Json);
        }
        match ctype {
            "int" => Some(EqFamily::Boolean),
            "hi_int" => Some(EqFamily::Integer),
            "hi_float" => Some(EqFamily::Number),
            "const char*" => Some(EqFamily::Text),
            _ => None,
        }
    }

    /// LLVM 侧：Boolean 的值语义宽度是 `i32`、Integer 是 `i64`、Number 是
    /// `double`、Text 是 `i8*`。其余（聚合 / 指针 / `void`）返回 `None`。
    pub(crate) fn of_llvm(ty: &str) -> Option<Self> {
        match ty {
            "i32" => Some(EqFamily::Boolean),
            "i64" => Some(EqFamily::Integer),
            "double" => Some(EqFamily::Number),
            "i8*" => Some(EqFamily::Text),
            // Json 句柄：LLVM 类型名是规范写法，不需要抹空白。
            "%hi_json*" => Some(EqFamily::Json),
            _ => None,
        }
    }
}

/// `==` 的判决：两族不同 → `false`；同族 → 交回后端原生比较（`None`）。
///
/// 只判「跨族恒不等」这一条。同族里的相等（整数、浮点、文本、布尔）与
/// 各族的表示无关，后端照旧发自己的比较指令；`!=` 由调用方把结果取反即可。
pub(crate) fn strict_equality(left: EqFamily, right: EqFamily) -> Option<bool> {
    if left == right {
        None
    } else {
        Some(false)
    }
}

/// 「用户到底有没有写 `Map<Text, V>` 注解」的证据。
///
/// `note_map_value_from_init` 要用它决定「初值形态给出的细 V」能不能反超
/// 「MIR 按 `literal_init_ty` 补出来的粗 V」。两条声明路径的证据形态**不同**，
/// 不能都塞进一个 `Option<&Ty>`：函数体内没有注解就是 `Ty::Unknown`（确定事实），
/// 而顶层 `GlobalVar.ty` 在无注解时已经被下降阶段补过一次，只剩形状可查。
/// 见 `Generator::map_value_overtakes_fallback`。
#[derive(Clone, Copy)]
enum MapVEvidence<'a> {
    /// 函数体内 `Stmt::Decl.ty`：无注解时是 `Ty::Unknown`，没有被任何东西补过。
    Decl(&'a crate::ir::Ty),
    /// 顶层 `let` 的 `GlobalVar.ty`：无注解时被 `literal_init_ty` 按初值补过。
    Global(&'a crate::ir::Ty),
}

/// 文本拼接的一个操作数：MIR 值，或**已经求值的 C 表达式**。
///
/// 复合赋值（`s += v`）的左值是目标位置（槽名 / `items[i]`），不是 MIR `Value`；
/// 但「怎么把一段文本追加进 fmt 池」只能有一份实现，操作数形态不该分裂出第二份
/// ——见 `Generator::emit_text_concat`。
enum ConcatOperand<'a> {
    Value(&'a Value),
    Code { code: String, ty: String },
}

#[derive(Default)]
struct Generator {
    /// 槽 → MIR 静态类型（`Mir::slot_types` 的快照）。
    ///
    /// 为什么生成器必须有它：`switch` 的模式判决要区分「union 变量」与
    /// 「整数变量」，而两者在 C 侧**同形**（都是 `hi_int`）。唯一的信息来源是
    /// MIR 的 `Ty::Named("Action")`（且不是记录 / 类 / Json）。以前生成器不存
    /// `Mir`，`emit_value` 这条路径根本拿不到槽的静态类型，于是变体名只能按
    /// 枚举编号与整数比——`switch 0 { Attack => … }` 在两个后端都静默命中。
    ///
    /// `Mir` 本身在 `emit_module` 期间只读，逐条搬成表只为避开字段借用
    /// （`&mut self` 的方法里读 `self.mir.slot_type(..)` 会同时要两个 borrow）。
    slot_mir_types: HashMap<u32, crate::ir::Ty>,
    /// 用户函数名 → 返回的 MIR 类型（`fn action() -> Action` 的被调方）。
    ///
    /// `switch action() { Attack => … }` 的主语不是槽，槽类型表查不到它；
    /// 返回类型的 MIR 事实在 `Function::ret` 上。
    fn_ret_mir_types: HashMap<String, crate::ir::Ty>,    lines: Vec<String>,
    indent: usize,
    /// 探针构建（[`compile_with_mem_probe`]）：在 `main` 末尾多发一次
    /// `hi_mem_probe_report()`。默认 `false`——**不用堆容器**的模块用户代码段与探针
    /// 接入前逐字节相同；用到了闭包环境 / List / Cell / Map 时两条路径都带 arena
    /// 生命周期调用（与探针无关）。
    mem_probe: bool,
    /// 产物里有链接期 C ABI 声明（ADR 0043）：为真时文件顶部先 `#define HENOSIS_FFI 1`
    /// 并包含公共头 `henosis/ffi.h`，运行时里那块 FFI arena 才会被编译进来。
    ffi: bool,
    /// `extern fn` 的源码名 → C 侧 shim 名（`hi_ffi_<name>`）。
    ///
    /// 为什么需要 shim：宿主按 ADR 0043 D3 的形状实现 `name(hn_ctx *cx, …, R *out)`，
    /// 而 Henosis 内部的调用点是普通 C 调用 `name(a0, …)`。shim 把内部实参编组成
    /// ABI 形状、再把 `R *out` 读回内部值——调用点因此不必知道边界存在。
    /// 名字归一只有一处（[`Self::function_name`]）。
    extern_shims: HashMap<String, String>,
    /// `--lib`：静态库不生成 `main`（ADR 0043 D6）。
    suppress_main: bool,
    /// 每个槽的 C 类型（声明时登记，打印时要用它选 hi_print_*）。
    slot_types: HashMap<u32, String>,
    /// 槽当前承载的**值语义**，只记 `hi_int` / `int` 这一根轴（Boolean ↔ Integer）。
    ///
    /// `slot_types` 是**声明**的 C 类型，一旦落定就不该再变（C 变量不能中途换类型）。
    /// 但语言层的变量是动态的：`var c = false` 之后 `c = 5`，槽里的东西已经是整数；
    /// `var n = 0` 之后 `n = 1 < 2`，又变成布尔。旧路径（`cbackend`）靠按名字重登记
    /// `bools` / `ints` 做到这一点（见 `cbackend.rs` 的 `emit_assign`），打印查的是**当前**登记。
    /// 这里按槽记同一份信息：打印分派先查这张表，查不到才退回 `slot_types`。
    ///
    /// 不做这张表的表现（0034 §6.1 第五例的残余）：`print(n)` 印 1、`print(flip)` 印 1，
    /// 而解释器说 true——同一份语义两种结果。
    slot_kinds: HashMap<u32, String>,
    /// 需要提升成文件作用域 static 的全局（被函数引用过）。
    hoisted: Vec<(String, String)>,
    /// `comptime` 缓存槽的 `cache_id` → 槽的 C 类型（ADR 0036 D1）。
    ///
    /// 为什么要**文件作用域**：以前槽写成语句表达式里的 `static`
    /// （`({ static int hi_ctdone_N = 0; static T hi_ctval_N; … })`），在 C 里那是
    /// 「每个出现位置一个对象」——宏展开出的两个副本各得一份缓存，副作用跑两次
    /// （`print($$m()$$)` 两行印 1 / 2，解释器是 1 / 1）。
    ///
    /// 与 [`Self::hoisted`] **刻意分开**：那张表承载的是模块全局变量
    /// （`GlobalVar`），它的成员还要参与 `Stmt::Assign` 的「提升全局的首次赋值是
    /// 裸语句」判决（`emit_stmt` 里 `self.hoisted.iter().any(|(_, n)| *n == name)`）。
    /// comptime 槽不是变量，混进那张表会让那些判决误命中。
    ///
    /// 存成 `Vec` 而不是 `HashMap`：声明行按**登记顺序**发，产物与跑测试的机器无关。
    comptime_slots: Vec<(u32, String)>,
    /// 已被声明过的局部槽：第一次出现时生成 `T name = v;`，之后是 `(name = v)`。
    declared: std::collections::HashSet<u32>,
    /// 槽 → 名字（从 Mir::globals 来）。
    names: HashMap<u32, String>,
    /// 已知的用户函数名（区分「用户函数」与「内建」）。
    functions: std::collections::HashSet<String>,
    /// 用户函数的返回 C 类型（打印调用结果时要用）。
    function_returns: HashMap<String, String>,
    /// 用户函数返回值的**声明类型**（`Ty`）：嵌套列表闸门要看语义类型里的内层容器
    /// （`function_returns` 只剩 C 类型，`hi_rlist` 说不出内层是哪个容器）。
    function_return_tys: HashMap<String, crate::ir::Ty>,
    /// 用户函数的形参 C 类型（调用点要把可空实参包成聚合，见 `coerce_to_ctype`）。
    function_params: HashMap<String, Vec<String>>,
    /// 函数形参的**声明类型**（与 `function_params` 同源、按位置对齐）。
    ///
    /// 嵌套列表的容器一致性闸门要在**调用点**核对「实参的内层容器 == 形参声明的内层容器」
    /// （`check_nested_list_value` 需要语义类型，`function_params` 只剩 C 类型）。
    function_param_tys: HashMap<String, Vec<crate::ir::Ty>>,
    /// 槽 → Map 的值类型（C 表示）。打印 Map 时它是值槽打印器 hi_valprint_N 的选择依据。
    map_values: HashMap<u32, String>,
    /// 函数名 → 返回的 Map 的值类型（C 表示）。
    fn_map_values: HashMap<String, String>,
    /// 值打印器：V 的 C 类型 → 已生成的函数名（每个 V 只生成一份）。
    val_printers: HashMap<String, String>,
    /// 已生成的值打印器定义（与旧路径同位置：紧贴 int main 之前）。
    val_printer_defs: Vec<String>,
    /// 记录列表字段预生成的那批打印器定义（`finish` 里补写到 `out`）。
    rlist_pre_generated_defs: Vec<String>,
    /// 用到了 `==` / `!=` 的记录名：决定 `finish` 要不要发它们的结构相等函数。
    ///
    /// 只在**真的比较过**时才发，产物不为「定义了 `==` 却没用到」的记录多发一行。
    record_eq_used: std::collections::BTreeSet<String>,
    /// 记录列表（`hi_rlist`）的元素比较器：键（记录名）→ `hi_requal_N`。
    ///
    /// 与 `rlist_printers` 同一套机制：元素是**装箱的裸指针**，所以运行时
    /// `hi_rlist_equal` 需要一个 `int (*)(const void *, const void *)` 回调。
    rlist_eqeqs: HashMap<String, String>,
    /// 值打印器（`hi_valprint_N`）的 C 原型。
    ///
    /// 与旧路径同一条缺陷：定义排在所有函数之后，而调用点可以出现在函数体 /
    /// 方法体里（`fn show() { let m = {"a": 1}; print(m) }`）。原型在
    /// `emit_module` 里占好插入点、等 `main` 也生成完再回填。
    val_printer_prototypes: Vec<String>,
    /// 记录的 **fmt 池**打印器：记录 C 类型名 → 生成的函数名（`hi_fmtprint_N`）。
    ///
    /// 运行时只有 `hi_print_<Record>`（**直接写 stdout**，见 `finish` 里记录打印器
    /// 的生成），没有「记录 → fmt 池」的入口。而值位置插值（`let s = "p={p}"`）与
    /// 文本 `+` 要的偏偏是把值**追加进池**——于是按需生成一份写池的版本，
    /// 与 `hi_print_<Record>` 逐字段同源（字段文本、分隔符、嵌套递归）。
    ///
    /// 只在实际用到时才生成：不插值记录的模块产量与改动前逐字节相同。
    record_fmt_printers: HashMap<String, String>,
    /// 上面那些函数：(原型, 定义)。都在 `finish` 里发——**必须在记录 typedef 之后**
    /// （形参是`<Record> v` 按值传，typedef 没发就是「未知类型名」），
    /// 且原型要排在 `self.lines` 之前（调用点在函数体里）。
    record_fmt_printer_defs: Vec<(String, String)>,
    /// MapEntry 列表项的**值类型**（C 表示）。`entry.value` 是 hi_val 值槽，
    /// 取值要按 V 拆箱，而 V 只在 `entries()` / `Map.from(...)` 的来源上确定。
    entry_values: HashMap<u32, String>,
    /// `mapValues` 的桥接函数（`hi_lamv_N`）：定义与原型，回填位置与
    /// `hi_valprint_N` 完全相同（调用点可能在任意函数体里，定义排在最后）。
    lambda_defs: Vec<String>,
    lambda_prototypes: Vec<String>,
    /// 桥接函数去重：(V 的 C 类型, 内部 lambda 的 rank) → 桥接函数名。
    value_bridges: Vec<((String, usize), String)>,
    /// `mapValues` 的 lambda：形参 C 类型（MIR 里是 `Unknown`，由 Map 的 V 决定）。
    closure_param_types: HashMap<u32, Vec<String>>,
    /// `mapValues` 的 lambda：返回 C 类型（同上，按闭包体尾值推断）。
    closure_ret_types: HashMap<u32, String>,
    /// 闭包返回值的**声明类型**（只登记有标注的闭包）：嵌套列表的容器一致性闸门
    /// 需要语义类型（`closure_ret_types` 只剩 C 类型，`hi_rlist` 说不出内层容器）。
    closure_ret_tys: HashMap<u32, crate::ir::Ty>,
    /// 闭包 id → 体尾值（`Closure::body.tail` 的快照）。
    ///
    /// 列表高阶方法（`map` / `fold`）的结果表示取决于泛型参数 U，而 U 在 MIR 里
    /// 是 `Unknown`，只能从**闭包体尾值**推断（与 `prepare_map_value_lambdas`
    /// 同一手法）。`emit_value` 这条路拿不到 `&Mir`，所以在这里留一份快照：
    /// 不搬这份表，`emit_call` 就只能猜 U——猜错就是静默错值。
    closure_tails: HashMap<u32, Option<Value>>,
    /// 闭包 id → 形参槽与**声明**类型（同上，推断尾值时要把形参槽登记进
    /// `slot_types`，否则 `x => x` 这种「体就是读形参」的 lambda 推不出类型）。
    closure_param_slots: HashMap<u32, Vec<(u32, crate::ir::Ty)>>,
    /// 闭包 id → **标注过**的返回 C 类型（`Closure.ret` 不是 `Unknown` 时）。
    ///
    /// 有标注时它就是 U 的权威答案，不该再靠体尾值推：
    /// `let f = (x: Integer) -> Integer { x * 2 }` 的体是块、没有尾值，
    /// 只按尾值推会误报「U 推不出来」。
    closure_declared_rets: HashMap<u32, String>,
    /// 是否已经发过 `MapEntry` 的 typedef（用到 entries / Map.from 才发）。
    map_entry_typedef: bool,
    /// `MapEntry` 字面量列表的静态键数组（`hi_ek_N`）：`hi_entries.keys` 是
    /// `const char**`，指向的数组必须活过这个表达式，所以不能是局部数组。
    entry_keys: Vec<(String, Vec<String>)>,
    /// 槽 → `hi_vlist` / `hi_rlist` 的元素 V（C 表示）：打印与取值要用。
    vlist_values: HashMap<u32, String>,
    /// 槽 → **记录列表**（`hi_rlist`）的元素记录 / 类的 C 类型名。
    ///
    /// `hi_rlist.items` 是 `void **`——元素是**堆上记录副本的指针**（见运行时
    /// `hi_record_box` / `hi_rlist_get`），不是记录本身。所以取一个元素要
    /// `*(const User *)hi_rlist_get(list, i)`：解引用谁，只有声明处知道
    /// （`Ty::List(User)` 或 `[User(…), …]` 的首元素形态），这里记下来。
    ///
    /// 与 `vlist_values` 分开存：那张表是**值槽打印器**的 V，语义不同，
    /// 混在一张表里会让「打印用什么类型」和「解引用用什么类型」互相污染。
    rlist_elements: HashMap<u32, String>,
    /// 槽 → `hi_rlist` 的**打印器键**：记录名 / `hi_map#<V 的 C 类型>` / `hi_json*`。
    ///
    /// 与 `rlist_elements` 分开：那张表答的是「解引用成什么类型」
    /// （`*(const <记录> *)hi_rlist_get(…)`），只对记录成立；这张表答的是
    /// 「按什么打印」。Map 元素要连**值类型 V** 一起带上——`hi_print_map_fields`
    /// 的第 4 个实参是值槽打印器，没有 V 就没有它。
    rlist_printers_keys: HashMap<u32, String>,
    /// 元素打印器键 → 已生成的回调名（`hi_rprint_N`），每个键只生成一份。
    rlist_printers: HashMap<String, String>,
    /// 槽 → 该槽是不是 `MapEntry`（`entry.key` / `entry.value` 的分派依据）。
    map_entry_slots: std::collections::HashSet<u32>,
    /// 静态数组（`[10, 20, 30]` 这类整数字面量列表）→ (数组名, 元素文本)。
    arrays: Vec<(String, Vec<String>)>,
    /// 记录的 C 布局：名字 → [(字段名, C 类型)]。
    record_layouts: Vec<(String, Vec<(String, String)>)>,
    /// 由 `synthesize_net_record` 合成的内建 net 记录名（Header / HeaderEntry / Tls /
    /// Request / Response）。决定 `Ty::Nullable(Named("Header" | "Tls"))` 是否映射到
    /// `hi_opt_*`，以及 finish 要不要发 `hi_opt_header` / `hi_opt_tls` typedef。
    net_synth_records: std::collections::BTreeSet<String>,
    /// 记录字段的**声明类型**（MIR 的 `TypeLayout.fields`）：名字 → [(字段名, Ty)]。
    ///
    /// 带目标记录的 `Json.parse` 要按声明类型选 `hi_json_field_*` 提取器，并判断是否可空；
    /// 只看 `record_layouts` 不够——那里只剩 C 类型，`hi_int` 分不清 Integer 与可空。
    record_declared: HashMap<String, Vec<(String, crate::ir::Ty)>>,
    /// 「Ok 载荷是记录」的结果槽 → 记录名。
    ///
    /// `let loaded: Result<Order, JsonError> = …` 里的 `Order` 只在**声明注解**上
    /// （`Stmt::Decl.ty`）；`Callee::Builtin{Json, parse}` 的 MIR 里没有目标类型。
    /// 所以生成侧在 `Decl` 处把这条信息记下来，switch 绑定 Ok/Err 载荷时据此选类型：
    /// Ok 走 `.obj` 里的记录实例，Err 走 `.obj` 里的 `hi_json_error`。
    slot_record_result: HashMap<u32, String>,
    /// 「这个槽承载 `Result<记录, …>`」的**完整声明类型**（`slot_record_result`
    /// 只记 Ok 记录名，记不住 Err 是哪一种）。
    ///
    /// 为什么还要一份全量类型：绑定 `Err(e)` 要区分三种失败载荷——`JsonError`
    /// 在 `.obj`、`Text` 在 `.error`、用户记录又回 `.obj` 但类型不同——而
    /// 「是哪一种」只写在声明类型里。`slot_types` 故意不登记 `Result` 注解
    /// （`fill_slot_types`：`Ty` 表达不了「哪一种 Result」），于是函数体里
    /// `let r: Result<Order, JsonError> = Json.parse(w)` 的槽类型查不到：
    /// 2026-12-21 实测 `e` 被绑成 `const char*`，`e.path` 当场报「无法判断
    /// 该值的 C 类型」。顶层同一个程序是对的（`GlobalVar.ty` 在 `all_slot_types` 里）。
    slot_result_ty: HashMap<u32, crate::ir::Ty>,
    /// 「Ok 载荷是 Duration」的结果槽（`Result<Duration, TimeError>`）。
    ///
    /// 与 `slot_record_result` 是同一类信息的另一个投影：`Duration.parse` 的 MIR
    /// 里同样没有 Ok 类型，而 `fill_slot_types` 对**所有**内建 Result 一律不登记
    /// （`Ty` 表达不了「哪一种 Result」）。所以「这条内建的 Ok 载荷是 Duration」
    /// 这一事实由生成侧在声明点记下来，`switch` 的 `Ok(d)` 绑定据此把
    /// `hi_int` 细化成 `hi_duration`——否则 `d.to(.seconds)` 报
    /// 「`hi_int` 上的方法 `to`」。
    slot_duration_result: std::collections::HashSet<u32>,
    /// 类的 C 布局：`hi_cls_<Name>` → [(字段名, C 类型)]。
    class_layouts: Vec<(String, Vec<(String, String)>)>,
    /// 类方法：按声明顺序发射。
    class_methods: Vec<ClassMethod>,
    /// union 变体：按出现顺序编号（旧路径的 `enum { Attack = 0, ... }`）。
    variants: Vec<String>,
    /// Map 字面量的静态键数组：按内容去重、按顺序编号（`hi_mk_N`）。
    map_keys: Vec<(String, Vec<String>)>,
    /// 是否用到原生运行时（Regex / Json / Fs）：决定末尾是否内嵌 NATIVE_RUNTIME。
    used_native: bool,
    /// 是否用到时间库：决定是否内嵌 TIME_PRELUDE。
    used_time: bool,
    /// 当前正在处理的值所在行号（运行时错误信息用）。
    current_line: usize,
    /// 是否正在生成入口（`int main`）。
    ///
    /// 顶层函数体与 `main` 的赋值写法不同：提升成 static 的全局**在 main 里的首次赋值**
    /// 是裸语句（`calls = 0;`），而函数体里的同类赋值带括号（`(calls = (calls + 1));`）。
    in_entry: bool,
    /// 字节偏移 → 行号（1 基）。生成阶段没有源码，行号表在 `compile` 时一次性建好。
    line_of_byte: Vec<usize>,
    /// 当前正在生成的函数的返回 C 类型（决定块尾值要不要落成 return）。
   current_return: Option<String>,
    /// 当前函数 / 方法 / 闭包的返回类型（MIR 的 `Ty`）。与 `current_return` 成对设置：
    /// 后者是 C 类型（拼签名用），前者给容器一致性闸门看语义类型。
    current_return_ty: Option<crate::ir::Ty>,
    /// 当前正在生成的方法的 **self 的 C 类型**（`hi_cls_<声明类>` / 记录名）。
    ///
    /// 只在 `emit_class_method` 里置位：`Value::SelfValue` 的 C 类型、
    /// 以及 `super.m()` 把 self 当第一个实参传出去时的类型，都从这里取。
    /// 与 self 形参**同一份来源**（同一个 `self_ty` 表达式），所以传出去的
    /// 类型必然与目标方法的形参一致——这正是「父类版本按子类 self 重发」
    /// 能成立的前提。
    current_self_ctype: Option<String>,
    /// 闭包表：id → (C 函数名, 参数名列表)。生成 lambda 函数体时用。
    closures: HashMap<u32, Vec<String>>,
    /// 闭包 id → `hi_lam_N` 的 N。
    ///
    /// **必须按源码顺序编号**：`mir.closures` 的顺序由下降时的求值顺序决定
    /// （`xs.iter().map(f).filter(g)` 里 filter 的 lambda 可能排在 map 前面），
    /// 而旧路径按「谁先出现在源码里」编号。直接用 vec 下标会和旧产物错位。
    ///
    /// **这是闭包符号名的唯一来源**（0035 §1.9 的 F-4）：定义、原型、调用点、
    /// 环境结构体、回调包装函数一律经 `closure_rank` 取名，任何地方都不许
    /// 直接拼 `id.0`——两套口径并存时，产物仍然合法，只是调错了函数。
    closure_names: HashMap<u32, usize>,
    /// 模块里是否至少有一个「捕获环境」的闭包（`Closure.captured` 非空）。
    ///
    /// 它决定的是**整个模块**的闭包值表示，而不是单个闭包：
    ///
    /// | 取值 | 闭包值的 C 表示 | 调用点 |
    /// |---|---|---|
    /// | false | 函数名（`hi_lam_N`） | `hi_lam_N(args)` |
    /// | true | `hi_closure { void *fn; void *env; }` | 从槽里取 `fn` / `env` 后间接调用 |
    ///
    /// 为什么不能按闭包单独选：同一个槽可以先后装「不捕获」与「捕获」两个字面量
    /// （`var f = () => -1` 之后 `f = () => i`），C 变量只能有一个类型。
    ///
    /// 为什么还要保留旧形：`ir_path_parity` 拿旧直译（`cbackend`）的产物做逐字节
    /// 比对，而旧直译对捕获直接报错。只要模块里没有捕获，产物就必须与它逐字相同。
    capturing_closures: bool,
    /// 捕获闭包的环境结构体 `hi_env_<rank>`：内容是 `captured` 顺序的槽，
    /// 字段的 C 类型在 `finish` 里结算（那时所有槽类型都已登记）。
    ///
    /// 按 rank（不是 `ClosureId`）编号，与 `hi_lam_<rank>` 同一个来源（F-4）。
    env_structs: Vec<(usize, Vec<crate::ir::SymbolId>)>,
    /// 存过闭包值的槽（含别名：`let g = f` 的 `g`）。
    ///
    /// 两个用途：
    /// - 槽的 C 类型是 `hi_closure` 而不是 `hi_int`（顶层槽靠它在提升时选类型）；
    /// - 判断模块要不要升级成 `hi_closure { fn, env }`：见 `closure_alias`。
    ///
    /// 调用点**不再**靠「id → 槽」反查：别名让一个闭包 id 对应多个槽，
    /// 反查必然挑错一个。槽由 MIR 的 `Callee::Closure { slot }` 直接带过来。
    closure_value_slots: std::collections::HashSet<u32>,
    /// 模块里出现过闭包**别名**（`let g = f` / `g = f`，右值是读一个闭包槽）。
    ///
    /// 别名要求源与目标都是真变量：无捕获模块里闭包绑定根本不生成 C 变量
    /// （值就是函数名 `hi_lam_N`），`let g = f` 会读到一个不存在的名字。
    /// 所以只要出现别名，整个模块就按捕获形态处理（闭包值升级成 `hi_closure`）。
    closure_alias: bool,
    /// **闭包槽 → 闭包 id**：`let f = (x) => x * 2` 的槽 → 那个 lambda 的定义。
    ///
    /// 这张表是 `closure_value_slots` 的「补完」：那个集合只记「哪些槽存过闭包值」，
    /// 不记**是哪一个** lambda。于是 `[1, 2].map(f)` 里的实参只是
    /// `Load(Slot(f))`，回调位置无法还原成具体的 lambda 定义 ——
    /// 5882701 收紧 `map` / `fold` 的 U 判据以后，这一路就落进
    /// 「实参不是 lambda 字面量 → U 推不出来」的拒绝分支（那是能力丢失，不是修复）。
    ///
    /// 建表与 `closure_value_slots` **同一遍**（`scan_block_for_closures`）：
    /// 两处口径必须一致，否则「算闭包槽但查不到 id」会让槽类型与回调符号分叉。
    /// 别名（`let g = f`）跟着源槽的 id 走；同一槽先后装两个 lambda 时保留**先登记**
    /// 的那一个（静态快照，与 `closure_value_slots` 一样不追动态重绑定）。
    closure_slot_ids: HashMap<u32, u32>,
    /// 闭包 id → 它按值捕获的槽（`Closure.captured` 的快照）。
    ///
    /// 回调位置要判「这个闭包能不能当无环境回调」（`callback_symbol` 的判据），
    /// 而 `emit_value` 那条路拿不到 `&Mir`。经闭包槽解析出来时只剩一个 id，
    /// 捕获列表只能从这张快照取 —— 少了它，闭包槽的回调会静默按「无捕获」处理。
    closure_captured: HashMap<u32, Vec<crate::ir::SymbolId>>,
    /// 闭包 id → (返回 C 类型, 各形参的 C 类型)。
    ///
    /// `emit_value` 拿不到 `Mir`，而间接调用要拼函数指针类型。形状在 `emit_module`
    /// 一次性登记，与 `emit_closure` / 原型用**同一套** `closure_param_ctypes` 口径。
    ///
    /// 形参类型必须逐项登记，不能一律写 `hi_int`：C 侧间接调用会把函数指针强转成
    /// 「返回类型 + 形参类型」拼出来的签名，声明是 `const char*` 而强转里写 `hi_int`
    /// 时，传进去的指针会被当整数读（产物能过编译但语义错）。办法是把
    /// 「闭包形参的 C 类型」收敛成一份表，原型 / 定义 / 间接调用三处都读它。
    closure_shapes: HashMap<u32, (String, Vec<String>)>,
    /// 生成期：当前闭包体里「被捕获的槽 → 局部变量名」。
    ///
    /// 优先于 `names`：捕获来的量在闭包里是**本帧的局部变量**（构造点的快照），
    /// 不是外层那个 C 变量。
    captured_locals: HashMap<u32, String>,
    /// 生成期：当前闭包体捕获了哪些槽（D3：对这些槽的赋值必须报错）。
    captured_now: std::collections::HashSet<u32>,
    /// 迭代回调的包装函数（`hi_lamw_<rank>`）。
    ///
    /// 运行时的回调类型（`hi_int (*)(hi_int)`）没有环境形参，而捕获模块里的闭包
    /// 首参恒为环境指针——直接强转会让第一个实参被当成环境。所以落一个只转发的包装。
    callback_wrappers: Vec<String>,
    /// 已经发过的回调包装（按 rank 去重）。
    callback_done: std::collections::HashSet<usize>,
    /// 生成阶段的临时序号（`hi_tN`），从 `Mir::temp_watermark` 往后数——
    /// 与下降阶段共用同一个编号空间，否则两边各自从 1 开始会撞名。
    temp_seq: u32,
}

impl Generator {
    fn emit_module(&mut self, mir: &Mir) -> Result<(), String> {
        // 槽与函数返回的 MIR 类型先搬成快照：模式判决要用它区分 union 与整数
        // （见字段说明）。这一步只读 `mir`，之后所有生成路径都查 `self`。
        // 必须走 `Mir::all_slot_types`：`slot_types` 只有局部槽，形参（
        // `fn describe(action: Action)`）与模块级变量的类型分别挂在
        // `Function::params` / `GlobalVar.ty` 上——漏掉它们，`switch action`
        // 就会被判成整数主语，变体名模式一律「不命中」（2026-11-29 用 08-switch
        // 实测过这条）。
        self.slot_mir_types = mir
            .all_slot_types()
            .into_iter()
            .map(|(slot, ty)| (slot.0, ty))
            .collect();
        // 链接期 C ABI（ADR 0043）：extern 的调用点要落到 shim 上，先登记名字映射。
        // 真相只有一份（Function::ffi），这里只做"源码名 → C 侧名字"的翻译。
        for function in &mir.functions {
            match function.ffi {
                Some(crate::ir::FfiRole::Extern) => {
                    self.ffi = true;
                    self.extern_shims
                        .insert(function.name.clone(), format!("hi_ffi_{}", function.name));
                }
                Some(crate::ir::FfiRole::Export) => self.ffi = true,
                None => {}
            }
        }
        self.fn_ret_mir_types = mir
            .functions
            .iter()
            .map(|function| (function.name.clone(), function.ret.clone()))
            .collect();        // 临时序号从下降阶段的水位往后数。
        self.temp_seq = mir.temp_watermark;
        // 闭包先分配名字（`hi_lam_N`，**按源码出现顺序**），函数体稍后发射。
        let mut by_span: Vec<(usize, u32)> = mir
            .closures
            .iter()
            .enumerate()
            .map(|(index, closure)| (closure.origin.span.start, index as u32))
            .collect();
        by_span.sort_by_key(|(start, _)| *start);
        for (rank, (_, id)) in by_span.iter().enumerate() {
            self.closure_names.insert(*id, rank);
            let params: Vec<String> = mir.closures[*id as usize]
                .params
                .iter()
                .map(|(_, name, _)| name.clone())
                .collect();
            self.closures.insert(*id, params);
        }
        // 先扫「哪些槽存着闭包值 / 有没有别名」——它在两个决策里都要用：
        //
        // - `capturing_closures`：**模块级**的闭包值表示（见字段上的说明）。只要有
        //   一个闭包捕获了环境、或出现过别名（别名要求源与目标都是真变量），整个模块
        //   就升级成 `hi_closure { fn, env }`；否则保持「闭包 = 函数名」旧形。
        // - 槽的 C 类型：闭包槽是 `hi_closure` 而不是 `hi_int`。
        //
        // 扫描口径与 `ir_to_llvm::prepare_closures` 同一份（初值 / 赋值右值直接是
        // lambda 字面量的槽，外加「读闭包槽」的别名）。
        {
            let mut value_slots: std::collections::HashSet<u32> = std::collections::HashSet::new();
            // 与 `value_slots` 同一遍、同一份判据：槽 → 具体是哪个 lambda。
            let mut slot_ids: HashMap<u32, u32> = HashMap::new();
            let mut alias = false;
            for function in &mir.functions {
                scan_block_for_closures(&function.body, &mut value_slots, &mut slot_ids, &mut alias);
            }
            for method in &mir.types {
                for defined in &method.methods {
                    scan_block_for_closures(&defined.body, &mut value_slots, &mut slot_ids, &mut alias);
                }
            }
            for closure in &mir.closures {
                scan_block_for_closures(&closure.body, &mut value_slots, &mut slot_ids, &mut alias);
            }
            self.closure_value_slots = value_slots;
            self.closure_slot_ids = slot_ids;
            self.closure_alias = alias;
        }

        // 回调位置要判「这个闭包能不能当无环境回调」，判据是 `Closure.captured`，
        // 而 `emit_value` 那条路拿不到 `&Mir`——在这里一次性搬成快照。
        for (index, closure) in mir.closures.iter().enumerate() {
            self.closure_captured
                .insert(index as u32, closure.captured.clone());
        }
        self.capturing_closures = self.closure_alias
            || mir
                .closures
                .iter()
                .any(|closure| !closure.captured.is_empty());
        // 闭包的「形状」（返回 C 类型 + 各形参的 C 类型）：`emit_value` 拿不到
        // `Mir`，而间接调用要拼函数指针类型。与 `emit_closure` 用同一套口径。
        for (index, closure) in mir.closures.iter().enumerate() {
            // **必须与 `emit_closure` / 原型同源**（`closure_param_ctypes` /`closure_ret_ctype`）。
            //
            // 这里原先直接 `Self::ctype(ty)`：对 `mapValues` 的 lambda 会绕过
            // `closure_param_types` 那张预扫描表，对普通闭包又忽略了签名处的同一层
            // 查表。两边各算一次，形参宽度就会分叉——实测
            // `let f = (v: Integer?) => …` 的调用点按 `hi_int` 传，而签名是
            // `hi_opt_int v`，clang 报「passing int to parameter of incompatible type」。
            // 这与 `closure_shapes` 自己的注释承诺的「同一套 closure_param_ctypes 口径」相反。
            let params = self.closure_param_ctypes(index as u32, closure);
            let ret = self.closure_ret_ctype(index as u32, closure);
            self.closure_shapes.insert(index as u32, (ret, params));
        }
        for function in &mir.functions {
            self.functions.insert(function.name.clone());
            // 返回 Map 的函数：值类型 V 在 MIR 里是确定的（Ty::Map 的第二个分量），
            // 打印结果时用它选值槽打印器——不需要像旧路径那样按 AST 反推。
            // n08：函数返回可空 Map（`-> Map<Text, V>?`）时同样登记 V——打印返回值
            // 要按 V 选值槽打印器。
            if let Some(value) = map_value_ty_of(&function.ret) {
                let value_ty = self
                    .map_value_ctype_of_ty(value)
                    .unwrap_or_else(|| self.param_ctype(value.clone()));
                self.fn_map_values.insert(function.name.clone(), value_ty);
            }
        }
        // 记录与类的布局：class 用 `hi_cls_<Name>` 作 C 类型名（旧路径同口径）。
        //
        // **字段类型必须走 `param_ctype`，而且必须先登记名字再填字段**（两遍）：
        // 字段类型可能是另一个记录 / 类（`record Outer { i: Inner }`），而
        // `param_ctype` 判「这个具名类型是记录还是 union 别名」靠的正是这两张布局表。
        // 一遍写完的写法只能退回 `ctype`，它对 `Ty::Named` 一律落 `hi_int`——
        // 于是 `record Outer { i: Inner }` 的字段声明成 `hi_int i`，构造时
        // `(Outer){ .i = (Inner){…} }` 在 C 侧直接编译不过，而 LLVM 腿正常
        // （它按 `%Inner` 落）。先登记名字（字段留空）再回填，两张表自己就成了
        // 名字来源。
        for layout in &mir.types {
            if layout.is_interface {
                // 接口不生成 C 类型：它只是方法集合，旧路径没有为它发 typedef / 打印器。
                continue;
            }
            if layout.is_class {
                self.class_layouts.push((format!("hi_cls_{}", layout.name), Vec::new()));
            } else {
                self.record_layouts.push((layout.name.clone(), Vec::new()));
                // 声明类型另存一份：带目标记录的 Json.parse 要按它选提取器 / 判可空。
                self.record_declared.insert(
                    layout.name.clone(),
                    layout
                        .fields
                        .iter()
                        .map(|field| (field.name.clone(), field.ty.clone()))
                        .collect(),
                );
            }
        }
        // 第二遍：回填字段的 C 类型（现在 `param_ctype` 认得所有记录 / 类名了）。
        //
        // 类的字段走 `Mir::layout_fields`——**父类链的字段在前、自己的在后**
        // （字段平铺）。不做这一步的话，`class Dog extends Animal` 的
        // `hi_cls_Dog` 里没有父类的 `name`，而第一步重发到子类的
        // `hi_cls_Dog_describe` 方法体里读的正是 `self.name`
        // ——C 侧直接报 “no member named name in hi_cls_Dog”。
        //
        // 顺序与 `lower` 预扫描的 `construct_fields` 是**同一份来源**（同样「祖先在前」），
        // 所以「构造实参第 index 个 → 字段第 index 个」在两层都成立。
        //
        // 记录没有继承：`layout.fields` 就是它的全部字段，不走合并。
        for layout in &mir.types {
            if layout.is_interface {
                continue;
            }
            let declared = if layout.is_class {
                mir.layout_fields(&layout.name)
            } else {
                layout.fields.clone()
            };
            let fields: Vec<(String, String)> = declared
                .iter()
                .map(|field| (field.name.clone(), self.param_ctype(field.ty.clone())))
                .collect();
            let target = if layout.is_class {
                &mut self.class_layouts
            } else {
                &mut self.record_layouts
            };
            let key = if layout.is_class {
                format!("hi_cls_{}", layout.name)
            } else {
                layout.name.clone()
            };
            if let Some(entry) = target.iter_mut().find(|(name, _)| *name == key) {
                entry.1 = fields;
            }
        }
        // 类型位置只引用内建 net 记录（不构造）时，布局也要在这里就位，
        // 否则形参 / 字段会静默落成 hi_int（net-review F4）。
        self.prepare_net_record_types(mir)?;
        // 方法表：**一份来源推导**（`Mir::method_sources`）决定一个类要拿到哪些方法。
        //
        // 这里只做「MIR 计划 → C 方法表」的翻译，**不再自己遍历 `implements` /
        // `extends`**。那两遍在同一天里漂移成了真三路不一致：接口默认方法只复制给
        // **直接 implements 的类**，而继承重发只读祖先的 `layout.methods`——
        // 于是 `class S extends Base` 拿不到 `Base implements I` 的默认方法，
        // 解释器印 `t-default`、两个后端同声报「尚未支持 `hi_cls_S` 上的方法」。
        // 判据现在只有 `Mir` 上那一份，LLVM 后端读的是同一个函数（防漂移）。
        //
        // 顺序即解释器 `find_method` 的顺序：链上逐层类自己的方法（近的在前）→
        // 链上逐层 `implements` 的接口默认实现。同名只保留优先级最高的那一条，
        // 所以每个 `(类, 方法)` 在表里唯一，下面按 `find` 查不会歧义。
        for layout in &mir.types {
            // **接口自己不发方法**：它的默认方法会分发给实现类，自己再发一份就成了
            // `hi_ext_Shape_describe(Shape self)` 这种野生函数。
            if layout.is_interface {
                continue;
            }
            // 记录没有继承：`layout.methods` 就是它的全部方法
            // （`extend X { … }` 追加的也在里头），不走链推导。
            let sources: Vec<(&crate::ir::MethodDef, bool, bool)> = if layout.is_class {
                mir.method_sources(&layout.name)
                    .into_iter()
                    .map(|source| (source.method, source.from_interface, source.is_own()))
                    .collect()
            } else {
                layout.methods.iter().map(|m| (m, false, true)).collect()
            };
            for (method, from_interface, is_own) in sources {
                // 补发的（继承来的 / 接口默认实现）必须有体：没有体就没有可发的实现。
                // 类自己的方法照旧全发（与旧产物同形），`is_own` 即那条边界。
                if !is_own && !method.has_body() {
                    continue;
                }
                // 接口默认方法的字段引用要按**实现类**的字段重建：
                // 接口自己没有字段，它那份 `field_refs` 是空。
                let field_refs: Vec<(crate::ir::SymbolId, String)> = if from_interface {
                    layout
                        .fields
                        .iter()
                        .map(|field| (crate::ir::SymbolId(u32::MAX), field.name.clone()))
                        .collect()
                } else {
                    method.field_refs.clone()
                };
                // 形参 / 返回类型与用户函数**同一份判据**（`param_ctype`，见下面
                // 908 行的说明）：`ctype` 拿不到布局表，也不认「`List<T>` 的容器由
                // 元素类型决定」。用 `ctype` 的后果是方法形参 `List<Number>` 声明成
                // `hi_ilist`，而调用点实参是 `hi_vlist`——C 侧直接
                // `passing 'hi_vlist' to parameter of incompatible type 'hi_ilist'`。
                // 必须先算好再 push：`param_ctype` 借 `&self`，不能与 `self.class_methods`
                // 的可变借用同时存在。
                let param_ctypes: Vec<(String, String)> = method
                    .params
                    .iter()
                    .map(|(_, name, ty)| (name.clone(), self.param_ctype(ty.clone())))
                    .collect();
                let ret_ctype = self.param_ctype(method.ret.clone());
                self.class_methods.push(crate::ir_to_c::ClassMethod {
                    owner: layout.name.clone(),
                    is_class: layout.is_class,
                   name: method.name.clone(),
                   params: param_ctypes,
                   ret: ret_ctype,
                    ret_ty: method.ret.clone(),
                   field_refs,
                    param_slots: method.params.clone(),
                    body: method.body.clone(),
                    origin: method.origin.clone(),
                });
            }
        }
        // 用户函数的返回 C 类型：**必须在布局表建好之后**用 `param_ctype` 结算——
        // `ctype` 只有类型变体、拿不到布局表，具名类型（记录 / 类）会一律落成 hi_int。
        // 用了 `ctype` 的后果：`fn mk(...) -> Pair` 的返回值被判成 hi_int，
        // `let p = mk(3)` 就声明成 `hi_int p`（C 侧报 incompatible type）；
        // `-> Boolean` 则印成 1 / 0（0034 §6.1 第五例）。
        for function in &mir.functions {
            self.function_returns.insert(
                function.name.clone(),
                self.param_ctype(function.ret.clone()),
            );
            self.function_return_tys
                .insert(function.name.clone(), function.ret.clone());
            self.function_params.insert(
               function.name.clone(),
               function
                   .params
                   .iter()
                   .map(|(_, _, ty)| self.param_ctype(ty.clone()))
                   .collect(),
           );
            self.function_param_tys.insert(
                function.name.clone(),
                function.params.iter().map(|(_, _, ty)| ty.clone()).collect(),
            );
        }
        // extern 的调用点经 function_name 归一成 shim 名，四张表也各存一份 shim 键：
        // 否则打印 shim 调用结果时查不到返回类型，会回落到 hi_int 打印器。
        let shims: Vec<(String, String)> = self
            .extern_shims
            .iter()
            .map(|(source, shim)| (source.clone(), shim.clone()))
            .collect();
        for (source, shim) in shims {
            if let Some(value) = self.function_returns.get(&source).cloned() {
                self.function_returns.insert(shim.clone(), value);
            }
            if let Some(value) = self.function_return_tys.get(&source).cloned() {
                self.function_return_tys.insert(shim.clone(), value);
            }
            if let Some(value) = self.function_params.get(&source).cloned() {
                self.function_params.insert(shim.clone(), value);
            }
            if let Some(value) = self.function_param_tys.get(&source).cloned() {
                self.function_param_tys.insert(shim.clone(), value);
            }
        }
        // `mapValues` 的 lambda：形参 / 返回类型由 Map 的 V 决定。
        //
        // MIR 里闭包的形参与返回都是 `Unknown`（`lower` 不推断 lambda 签名），
        // 而 `m.mapValues(v => v.to(.upper))` 的 `v` 必须是 `const char*`——
        // 落成默认的 `hi_int` 就会在方法分派处报「`hi_int` 上没有方法 `to`」，
        // 与真正缺的那个方法毫无关系。所以在这里按「实参是 mapValues 的 lambda」
        // 把类型补进 `slot_types`：`emit_closure` 与闭包原型**同一来源**，
        // 不另开第二个推导。
        self.prepare_map_value_lambdas(mir);
        // 闭包的体尾值 / 形参槽快照：列表高阶方法的 U 只能从这里推断，
        // 而 `emit_value` 那条路拿不到 `&Mir`（见字段上的注释）。
        for (index, closure) in mir.closures.iter().enumerate() {
            if !matches!(closure.ret, crate::ir::Ty::Unknown) {
                // 与 `closure_ret_ctype` 同一份转换（`param_ctype`）：嵌套列表的
                // 闭包返回类型必须是 `hi_rlist`，不能用 `ctype`（会给 `hi_ilist`）。
                self.closure_declared_rets
                    .insert(index as u32, self.param_ctype(closure.ret.clone()));
                self.closure_ret_tys
                    .insert(index as u32, closure.ret.clone());
            }
            self.closure_tails.insert(index as u32, block_value_tail(&closure.body).cloned());
            self.closure_param_slots.insert(
                index as u32,
                closure
                    .params
                    .iter()
                    .map(|(slot, _, ty)| (slot.0, ty.clone()))
                    .collect(),
            );
        }
        // 旧的「第二遍：接口默认方法」「第三遍：继承方法沿 `extends` 链重发」
        // 已合并进上面那一份 `Mir::method_sources` 计划——两遍各自只看半边来源
        // 正是本缺陷的根因（接口默认方法只认直接 implements，继承重发只认
        // `layout.methods`），分成两遍时子类永远拿不到父类实现的接口默认方法。
        // 先登记全局类型与名字，再决定谁提升。
        //
        // 闭包绑定的顶层槽（`let add = (a, b) => ...`）**不提升**：它们在产物里根本
        // 没有 C 变量（旧路径把 lambda 绑定直接当函数名用，见 `Stmt::Assign` 里
        // `Value::Closure` 的提前返回）。只提升不赋值会多出一行 `static hi_int add;`，
        // 两条路径的产物就对不上。
        for global in &mir.globals {
            self.names.insert(global.slot.0, global.name.clone());
            // **必须走 `param_ctype`，不能走 `ctype`**：后者对任何 `Ty::List` 都答
            // `hi_ilist`（默认整数列表），不看元素类型；而 `param_ctype` 会按
            // `list_ctype_of_ty` 分出 `hi_slist` / `hi_vlist` / `hi_rlist`。
            //
            // 只错在**被函数引用的顶层列表**（它们才提升成 `static`）：
            // `let s = "hi"` + `let xs = [s]` + 某函数读 `xs` 会生成
            // `static hi_ilist xs;` 再赋 `hi_slist_clone_fields(...)`，clang 报
            // `assigning to 'hi_ilist' from incompatible type 'hi_slist'`。
            // 函数体内的同名写法一直是对的（那条路本来就走 `param_ctype`）。
            let mut ctype = self.param_ctype(global.ty.clone());
            // **列表的兜底类型靠初值纠一次。**
            //
            // `lower::literal_init_ty` 对 `[s]`（首位是**变量**而不是字面量）只能
            // `unwrap_or(Ty::Int)`，于是 `global.ty` 是 `List(Int)`——而实际元素是
            // `Text`，生成出来的 `static hi_ilist xs;` 与赋值侧的
            // `hi_slist_clone_fields(...)` 类型不符：
            // `assigning to 'hi_ilist' from incompatible type 'hi_slist'`。
            //
            // 只修**被函数引用**的那批（它们才提升成 `static`）：函数体内的同名写法
            // 走的是另一条路，一直是对的。判据**不猜**——只认「首位是槽」这一种
            // 形态，槽的静态类型从 MIR 拿（`let s = "hi"` 在 MIR 里就是 `Text`）。
            if let Some(refined) = self.refine_hoisted_list_ctype(mir, global, &ctype) {
                ctype = refined;
            }
            // 闭包槽来自扫描（含别名），不再单独扫一遍：扫描已经覆盖了
            // 「初值是 lambda / 赋值右值是 lambda」的同一批复，并额外带上别名。
            let is_closure_slot = self.closure_value_slots.contains(&global.slot.0);
            if global.referenced_by_function {
                if !is_closure_slot {
                    self.hoisted.push((ctype.clone(), global.name.clone()));
                } else if self.capturing_closures {
                    // 捕获模块里闭包值是**可存放**的 `hi_closure`，所以「被函数引用的
                    // 顶层闭包」必须提升成 static：`let f = (x) => x + n` 之后
                    // `fn g() { f(1) }` 要在函数体里看得见 `f`（与 33 同一条形态，
                    // 那里靠的是 `hi_lam_N` 的前置声明）。
                    //
                    // 无捕获模块**不能**提升：闭包值只是函数名，多一行 `static` 就与
                    // 旧直译的产物不同（`ir_path_parity` 的逐字节判据）。
                    self.hoisted.push(("hi_closure".to_string(), global.name.clone()));
                }
            }
            let stored = if is_closure_slot && self.capturing_closures {
                "hi_closure".to_string()
            } else {
                ctype
            };
            self.slot_types.insert(global.slot.0, stored);
            // 顶层 `let users: List<User> = …`：元素类型只在声明注解上。
            self.note_record_list_element_of_ty(global.slot, &global.ty);
            // 顶层 `let m: Map<Text, Integer> = …`：V 同理只在声明注解上。
            // 这一条以前由发射期的 `Decl` 顺手补上；但没有任何 `Decl` 的全局
            // （被提升成 static 的那种）会在 `main` 之前就被引用。
            self.note_map_value_of_ty(global.slot, &global.ty);
        }
        // 用户函数的原型要**统一发在所有函数定义之前**（也在方法定义之前：
        // 方法体同样可以调用定义在后面的顶层函数）。
        //
        // 定义按源码顺序生成，而调用可以写在被调用函数之前：
        //   fn relay() { show() }
        //   fn show()  { print(1) }
        // 原型若紧贴各自定义发，relay 里的 show() 就是
        // `call to undeclared function`；A 调 B、B 调 A 必踩。
        // 旧路径（cbackend）在同一位置、用同一形状发这一轮，产物才能逐字节相同。
        let mut prototypes: Vec<String> = Vec::new();
        for (index, function) in mir.functions.iter().enumerate() {
            if Some(index) == mir.entry {
                continue;
            }
            // extern 没有内部定义：它拿到的是 ABI 声明 + shim 原型（见
            // emit_ffi_declarations），按内部签名发原型会与宿主符号冲突。
            if function.ffi == Some(crate::ir::FfiRole::Extern) {
                continue;
            }
            let ret = self.param_ctype(function.ret.clone());
            let params = self.signature_params(function);
            prototypes.push(format!("{ret} {}({params});", function.name));
        }
        // 闭包（`hi_lam_N`）同样要原型：闭包定义统一排在用户函数之后，而调用点
        // 可以出现在函数体 / 方法体里：
        //
        // ```henosis
        // let f = (x) => x + 1
        // fn g() -> Integer { f(1) }      // g 先发射，hi_lam_0 后发射
        // ```
        //
        // 只发定义就是 `call to undeclared function 'hi_lam_0'`——与 0034 修的
        // 用户函数原型同一条缺陷，只是漏了闭包。签名与 `emit_closure` **同一份推导**
        // （形参一律 `hi_int`、返回走 `Self::ctype`），否则原型与定义不一致时
        // C 侧报 `conflicting types`。
        //
        // 顺序与闭包定义的发射顺序一致（`closure_order`），两条路径的产物才对得上。
        let mut closure_order: Vec<(usize, usize)> = self
            .closure_names
            .iter()
            .map(|(id, rank)| (*rank, *id as usize))
            .collect();
        closure_order.sort_by_key(|(rank, _)| *rank);
        for (rank, index) in &closure_order {
            let closure = &mir.closures[*index];
            let mut params: Vec<String> = closure
                .params
                .iter()
                .zip(self.closure_param_ctypes(*index as u32, closure))
                .map(|((_, name, _), ctype)| format!("{ctype} {name}"))
                .collect();
            // 捕获模块里**所有**闭包的首参都是环境指针（0035 §3.5-2）：
            // 同一个槽可能先后装捕获 / 不捕获的字面量，签名不能随个体变。
            if self.capturing_closures {
                params.insert(0, "void *hi_envp".to_string());
            }
            let ret = self.closure_ret_ctype(*index as u32, closure);
            prototypes.push(format!(
                "static {ret} hi_lam_{rank}({});",
                params.join(", ")
            ));
        }
        // 方法原型（`hi_cls_*` / `hi_ext_*`）也排进这一轮、这个方法定义之前的位置：
        // 方法按声明顺序发射，而方法体里可以调用**声明在后面的**同类方法
        // （`fn a() { self.b() }`）、接口默认方法会调实现类的方法。与旧路径同序：
        // 先 extend（`is_class == false`），再类方法（含接口默认方法）。
        for method in self.class_methods.iter().filter(|method| !method.is_class) {
            prototypes.push(Self::method_prototype(method));
        }
        for method in self.class_methods.iter().filter(|method| method.is_class) {
            prototypes.push(Self::method_prototype(method));
        }
        // 值打印器原型（`hi_valprint_N`）落在这同一轮、同一个位置：定义统一排在
        // 所有函数之后（`main` 之前），而打印 Map 的调用点可以在函数体 / 方法体里。
        // 只发定义就是 `use of undeclared identifier 'hi_valprint_0'`。
        // 生成到这一步时值打印器表还是空的，所以只记下插入点，末尾再回填。
        let has_prototypes = !prototypes.is_empty();
        if has_prototypes {
            self.lines.extend(prototypes);
        }
        // 边界 ABI 的声明与 shim 原型：必须排在用户函数体之前（调用点在函数体里）。
        self.emit_ffi_declarations(mir)?;
        let prototype_insert_at = self.lines.len();
        if has_prototypes {
            self.lines.push(String::new());
        }
        // static 全局要排在**所有方法定义与函数定义之前**（旧路径顺序：
        // 原型 → static → 方法定义 → 函数 → 闭包 → main）。
        //
        // 位置不是「顺手」决定的：方法体可以**直接读写**这些全局——
        // `extend C { fn show() -> Integer => g + value }`、`fn bump() { bumps += 1 }`
        // ——而 C 的文件作用域 `static` 声明必须出现在使用点之前。
        // 早先这一块排在方法发射**之后**，`methods-globals` 用例直接报：
        //
        //   methods-globals.c:2412:17: error: use of undeclared identifier 'g'
        //   methods-globals.c:2417:10: error: use of undeclared identifier 'bumps'
        //
        // 旧路径（`cbackend`）把 `global_decls` 发在 `method_defs` 之前，产物才能逐字节相同。
        for (ctype, name) in &self.hoisted {
            let line = format!("static {ctype} {name};");
            self.lines.push(line);
        }
        if !self.hoisted.is_empty() {
            self.lines.push(String::new());
        }
        // 方法发射顺序：先所有 extend（`hi_ext_*`），再所有类方法（`hi_cls_*`）
        // ——旧路径就是这样分两批发，不是按类型声明顺序交错。
        let methods = self.class_methods.clone();
        for method in methods.iter().filter(|method| !method.is_class) {
            self.emit_class_method(method, mir)?;
        }
        for method in methods.iter().filter(|method| method.is_class) {
            self.emit_class_method(method, mir)?;
        }
        // 每个非入口函数：只发定义（原型已经在最前面统一发过一轮，见上面）。
        for (index, function) in mir.functions.iter().enumerate() {
            if Some(index) == mir.entry {
                continue;
            }
            self.emit_function(function, mir)?;
        }
        // 闭包函数体：排在**用户函数之后**、`main` 之前，**按源码顺序**（与命名一致）。
        //
        // 早先这里排在用户函数之前——那时闭包没有原型，只能靠「先发定义」让函数里的
        // 调用点看得见它们。原型补齐之后（见上面的 prototypes 段），顺序按旧路径
        // （`cbackend`：函数体 → lambda 定义）走，产物才能逐字节相同。
        // 顺序在发原型时已经算好（`closure_order`），这里直接复用。
        //
        // **捕获模块例外**：闭包体会推迟到 `main` 之后（见下面的第二段）。它们要声明
        // 「捕获量的本帧副本」，那需要捕获槽的 C 类型；而循环变量 / 块内局部量的类型
        // 是发射到那一处才登记的（`for i in 0..3 { let g = () => i }` 里 `i` 连 MIR
        // 类型都没有）。原型已经在最前面发过，定义排在后面不影响任何调用点。
        if !self.capturing_closures {
            for (rank, index) in &closure_order {
                self.emit_closure(*rank, *index as u32, &mir.closures[*index], mir)?;
            }
        }
        // 入口：$script → int main(void)。
        //
        // 入口的返回类型只会是两种情况（见 `lower::lower_module` 的入口合成）：
        // - `Ty::NoneTy`：脚本式入口 / 无返回值的用户 main → 纯粹的 void 语义；
        // - `Ty::Int`：用户写了 `fn main() -> Integer` → 块尾值（或显式 return）
        //   就是进程退出码，与旧直译的 `emit_user_main_body` 同一口径。
        let mut entry_body: Option<&Block> = None;
        let mut entry_ret = Ty::NoneTy;
        for (index, function) in mir.functions.iter().enumerate() {
            if Some(index) == mir.entry {
                entry_body = Some(&function.body);
                entry_ret = function.ret.clone();
            }
        }
        // 没有入口（纯 `test` 块 / 纯声明文件）：仍生成一个空的 `int main`，
        // 与旧路径一致——test 块在正常运行时跳过，产物只有 `hi_init()` + `return 0`。
        let empty_entry = Block::default();
        let body = entry_body.unwrap_or(&empty_entry);
        // 值槽打印器：位置与旧路径同口径——排在所有函数之后、int main 之前。
        // 它们可能在**生成 main 的过程中**才被用到（例子就是 print(make())），
        // 所以先记下插入点，等 main 生成完再回填。
        let val_printer_at = self.lines.len();
        // `--lib`（ADR 0043 D6）：静态库不生成 main。值打印器与 arena 归还点仍然要发——
        // 导出包装的函数体里可能会用到它们。
        if !self.suppress_main {
        self.line("int main(void) {");
        self.indent += 1;
        self.line("hi_init();");
        self.in_entry = true;
        self.declared.clear();
        if matches!(entry_ret, Ty::Int) {
            // 退出码：与函数体的落 return 规则同形（末条表达式 / 块尾值 → return）。
            self.emit_body_with_returns(body, mir, &entry_ret, true, true)?;
        } else {
            // void 语义：块尾表达式求值后丢弃（不加 `return`——入口自己的
            // `return 0;` 紧跟其后）。入口里的裸 `return` 由 `emit_stmt`
            // 落成 `return 0;`（`int main(void)` 里 `return;` 非法）。
            self.emit_block(body, mir)?;
        }
        self.in_entry = false;
        // 插入点是否已经终止（入口里的裸 `return`、`fn main() -> Integer` 的块尾
        // `return` 都会让最后一条语句是 `return …;`）。已终止就不再往下发释放 /
        // 报告：那种语句不可达，堆块交给运行时的 `atexit`。**不能**只认
        // `Ty::Int`——`main() { …; return }` 同样会在终止符之后留下语句。
        let entry_terminated = self.entry_terminated();
        if !entry_terminated {
            // 运行边界 arena 的释放点：闭包环境与 List / Cell / Map / record box 的
            // 载荷都在这里归还（ADR 0040 P2）。**先放占位、收尾时再决定**——
            // `main` 先于函数与闭包体发射，此刻还不知道后面会不会出现分配；
            // 判据见 `resolve_run_arena_release`（按已发射的用户代码判）。
            // 排在探针报告**之前**，报告读到的才是"退出前已经归还"的真实快照。
            // 插入点已终止 / 提前 `exit(1)` 的形状走运行时的 `atexit` 兜底。
            self.line("/*HI_RUN_ARENA_RELEASE*/");
            // 原生句柄表的归还点（native 句柄一组，见 `NATIVE_HANDLE_MARKERS`）。
            // 同一套「先放占位、收尾时按已发射文本判」的机制：`main` 先于函数体发射，
            // 此刻还不知道后面会不会出现句柄创建。排在探针报告之前，报告读到的才是
            // 「归还点都跑完」的快照。
            self.line("/*HI_NATIVE_RELEASE*/");
        }
        if self.mem_probe && !entry_terminated {
            // 报告点：`main` 体末尾、`return 0` **之前**，且排在上面两条归还
            // （arena / 原生句柄表）**之后**。不能挂 atexit——`atexit` 里还有这两条
            // 兜底释放，`live` 会被洗成 0，「退出前未归还」的事实就看不见了。
            //
            // 插入点已终止（裸 `return` / 值返回 main）时不发报告：那条语句不可达，
            // 发了也不会打印。测试要求「恰有一行 `HENOSIS-MEM-PROBE`」，所以这类
            // 形状进探针套件会红，不会静默通过。
            self.line("hi_mem_probe_report();");
        }
        self.line("return 0;");
        self.indent -= 1;
        self.line("}");
        }
        else if self.ffi {
            // --lib（ADR 0043 D6 / D4）：静态库不生成 main。顶层语句（$script）不能丢：
            // 编成 hi_ffi_module_init_body()，由每个 hn_v1_* 导出包装在首次进入时调用
            // hi_ffi_module_init() 一次。初始化放在独立的 body 函数里：body 里的
            // early return 只结束 body，外层仍能配对执行 hi_ffi_module_init_leave。
            // 初始化用进程级（默认 ctx）arena（hi_ffi_module_init_enter/leave），
            // 不能用某一次导出调用的 cx：hn_ctx_free 一次释放后模块级全局不能悬空。
            self.line("/* ---- 模块顶层初始化（ADR 0043 D4）：首次进入任一导出函数时执行一次 ---- */");
            self.line("static int hi_ffi_module_init_done = 0;");
            self.line("static int hi_ffi_module_init_body(void) {");
            self.indent += 1;
            self.in_entry = true;
            self.declared.clear();
            // 与 main 的 void 入口同一口径：顶层语句的裸 return 落成 `return 0;`。
            self.emit_block(body, mir)?;
            self.in_entry = false;
            self.line("return 0;");
            self.indent -= 1;
            self.line("}");
            self.line("static void hi_ffi_module_init(void) {");
            self.indent += 1;
            self.line("hi_run_block *hi_init_saved;");
            self.line("if (hi_ffi_module_init_done) return;");
            self.line("hi_ffi_module_init_done = 1;");
            self.line("hi_init_saved = hi_ffi_module_init_enter();");
            self.line("(void)hi_ffi_module_init_body();");
            self.line("hi_ffi_module_init_leave(hi_init_saved);");
            self.indent -= 1;
            self.line("}");
        }
        // 回填值槽打印器（与旧路径同形：每个 def 按行铺开，不留多余空行）
        let mut defs: Vec<String> = Vec::new();
        for def in std::mem::take(&mut self.val_printer_defs) {
            for line in def.lines() {
                defs.push(line.to_string());
            }
        }
        // `mapValues` 的桥接函数（`hi_lamv_N`）与值打印器同一位置、同一回填方式。
        for def in std::mem::take(&mut self.lambda_defs) {
            for line in def.lines() {
                defs.push(line.to_string());
            }
        }
        if !defs.is_empty() {
            self.lines.splice(val_printer_at..val_printer_at, defs);
        }
        // 值打印器原型的回填：与旧路径同位置（紧贴用户函数 / 闭包原型之后）。
        //
        // 与旧路径的形状必须一致：前面一个原型都没有时，空行由这一段自己补
        // （旧路径的 `function_prototypes` 分支同一处理），否则产物差一行。
        let mut prototype_backfill = std::mem::take(&mut self.val_printer_prototypes);
        // `mapValues` 桥接函数的原型与值打印器同一轮（调用点可以在任意函数体里）。
        prototype_backfill.extend(std::mem::take(&mut self.lambda_prototypes));
        if !prototype_backfill.is_empty() {
            if !has_prototypes {
                prototype_backfill.push(String::new());
            }
            self.lines
                .splice(prototype_insert_at..prototype_insert_at, prototype_backfill);
        }
        // 回调包装函数（`hi_lamw_N`）回填：同样必须排在所有函数定义**之前**
        // （它们被函数体 / 入口里的 `map` / `filter` / `fold` 调用），
        // 而与值打印器不同，它们不含记录类型、不依赖布局表，所以插在原型处即可。
        let wrappers = std::mem::take(&mut self.callback_wrappers);
        if !wrappers.is_empty() {
            let mut block = wrappers;
            if !has_prototypes {
                block.push(String::new());
            }
            self.lines
                .splice(prototype_insert_at..prototype_insert_at, block);
        }
        // 捕获模块的闭包函数体：排在 `main` **之后**（理由见上面第一段：捕获槽的
        // C 类型要到那时才登记齐）。`main` 与所有函数在原型一轮里已经见过 `hi_lam_N`，
        // 所以定义在后不影响调用。
        if self.capturing_closures {
            for (rank, index) in &closure_order {
                self.emit_closure(*rank, *index as u32, &mir.closures[*index], mir)?;
            }
        }
        // 边界 shim 与导出包装：排在所有用户函数定义之后——它们调用那些函数，
        // 定义在后不需要额外原型（原型已在上面统一发过）。
        self.emit_ffi_bodies(mir)?;
        Ok(())
    }


    /// 一个类方法的 C 原型。
    ///
    /// 必须与 `emit_class_method` 用**同一份** `ret` / `params` 推导，否则 C 侧
    /// 报 `conflicting types`。方法体里可以调用声明在后面的同类方法
    /// （`fn a() { self.b() }`），接口默认方法也会调实现类的方法。
    fn method_prototype(method: &ClassMethod) -> String {
        let (self_ty, prefix) = if method.is_class {
            (format!("hi_cls_{}", method.owner), "hi_cls")
        } else {
            (method.owner.clone(), "hi_ext")
        };
        let mut params = vec![format!("{self_ty} self")];
        for (name, ctype) in &method.params {
            params.push(format!("{ctype} {name}"));
        }
        format!(
            "{} {prefix}_{}_{}({});",
            method.ret,
            method.owner,
            method.name,
            params.join(", ")
        )
    }

    /// 发射一个类方法。
    ///
    /// 旧路径的形状：
    ///
    /// ```c
    /// hi_float hi_cls_Circle_area(hi_cls_Circle self) {
    ///     hi_float radius = self.radius;   // 字段本地化
    ///         return ((3.14159 * radius) * radius);   // 注意缩进多一层
    /// }
    /// ```
    ///
    /// 那个「多一层缩进」是旧路径既有的（方法体没有从 0 起算），照搬。
    fn emit_class_method(
        &mut self,
        method: &ClassMethod,
        mir: &Mir,
    ) -> Result<(), String> {
        // 类方法 → `hi_cls_<Name>_<method>(hi_cls_<Name> self, ...)`
        // 记录的 extend → `hi_ext_<Name>_<method>(<Name> self, ...)`
        let (self_ty, prefix) = if method.is_class {
            (format!("hi_cls_{}", method.owner), "hi_cls")
        } else {
            (method.owner.clone(), "hi_ext")
        };
        let mut params = vec![format!("{self_ty} self")];
        for (name, ctype) in &method.params {
            params.push(format!("{ctype} {name}"));
        }
        let fn_name = format!("{prefix}_{}_{}", method.owner, method.name);
        self.lines.push(format!(
            "{} {fn_name}({}) {{",
            method.ret,
            params.join(", ")
        ));
        self.indent = 1;
        self.declared.clear();
        // 字段本地化：`hi_float radius = self.radius;`
        //
        // 方法体里读字段用的是这些槽，所以 (槽 → 名字/类型) 必须登记进来，
        // 否则 `emit_place` 查不到名字。
        // 字段类型从对应布局里查：类查 class_layouts（键 `hi_cls_<Name>`），
        // 记录的 extend 查 record_layouts（键就是记录名）。
        let layouts: Vec<(String, Vec<(String, String)>)> = if method.is_class {
            self.class_layouts.clone()
        } else {
            self.record_layouts.clone()
        };
        let lookup_name = if method.is_class {
            self_ty.as_str()
        } else {
            method.owner.as_str()
        };
        for (slot, field) in &method.field_refs {
            let ctype = layouts
                .iter()
                .find(|(name, _)| name == lookup_name)
                .and_then(|(_, fields)| fields.iter().find(|(n, _)| n == field))
                .map(|(_, ctype)| ctype.clone())
                .unwrap_or_else(|| "hi_int".to_string());
            self.names.insert(slot.0, field.clone());
            self.slot_types.insert(slot.0, ctype.clone());
            self.line(format!("{ctype} {field} = self.{field};"));
        }
        // n08：类 / 记录扩展的字段若是可空 Map，方法内的 `print(m)` 需要 V。
        // field_refs 的槽只是字段副本，V 只在类型声明的字段类型上（同 record_declared 那份）。
        let declared_fields = mir.layout_fields(&method.owner);
        for (slot, field) in &method.field_refs {
            if let Some(decl) = declared_fields.iter().find(|decl| &decl.name == field) {
                self.note_map_value_of_ty(*slot, &decl.ty);
            }
        }
        // 形参槽登记：方法体里读形参用的是 Slot，必须能查到名字。
        for (slot, name, ty) in &method.param_slots {
            self.names.insert(slot.0, name.clone());
            self.slot_types.insert(slot.0, self.ctype(ty.clone()));
            // Map 形参（函数那条的同形）：方法形参同样不在 `Stmt::Decl` 里。
            self.note_map_value_of_ty(*slot, ty);
            // Result<记录, JsonError> 形参：记录名同样只在声明类型上。
            self.note_record_result_of_ty(*slot, ty);
        }
       self.current_return = Some(method.ret.clone());
        self.current_return_ty = Some(method.ret_ty.clone());
        // 方法体多一层缩进（旧路径既有行为）。
        self.indent = 2;
        // `self` 的 C 类型与方法签名里的那一份**同源**（同一个 `self_ty`）。
        // `super.m()` 把它当第一个实参传出去，类型因此必然与目标方法的形参一致。
        self.current_self_ctype = Some(self_ty.clone());
        self.emit_body_with_returns(&method.body, mir, &crate::ir::Ty::Unknown, true, true)?;
       self.current_self_ctype = None;
       self.current_return = None;
        self.current_return_ty = None;
        self.indent = 0;
        self.lines.push("}".to_string());
        self.lines.push(String::new());
        Ok(())
    }

    /// 发射一个闭包的 C 函数体。
    ///
    /// 旧路径的形状（注意**缩进是平的**，lambda 定义处有 4 空格前缀但函数体不嵌套）：
    ///
    /// ```c
    ///     static hi_int hi_lam_0(hi_int x) {
    ///     return (x * 2);
    /// }
    /// ```
    ///
    /// 形参一律 `hi_int`：IR 的闭包参数类型是 `Unknown`（下降阶段不推断），
    /// 而旧路径对 `x => x * 2` 这类也是按 hi_int 落的。
    fn emit_closure(
        &mut self,
        rank: usize,
        id: u32,
        closure: &crate::ir::Closure,
        mir: &Mir,
    ) -> Result<(), String> {
        // 未标注返回、体尾是嵌套列表：返回类型只能按 `Ty::Unknown` 落成 `hi_int`，
        // 而体尾发的是 `hi_rlist` → **非法 C**（P0-S3）。这里明确拒绝并要求补标注；
        // 闸门那边有同一条（`check_nested_list_value`），两处共用一段文案。
        if matches!(closure.ret, crate::ir::Ty::Unknown) && self.closure_tail_is_nested_list(id) {
            return Err(unannotated_closure_nested_list());
        }
        let mut params: Vec<String> = closure
            .params
            .iter()
            .zip(self.closure_param_ctypes(id, closure))
            .map(|((_, name, _), ctype)| format!("{ctype} {name}"))
            .collect();
        if self.capturing_closures {
            params.insert(0, "void *hi_envp".to_string());
        }
        let ret = self.closure_ret_ctype(id, closure);
        // 旧路径在 lambda 前留 4 空格（它复用了函数发射的同一段缩进状态），
        // 而**函数体也缩进一级**（同样是那段状态）。
        self.lines.push(format!("    static {ret} hi_lam_{rank}({}) {{", params.join(", ")));
        self.indent = 1;
        // 函数体：与普通函数同口径（末条表达式落成 return）。
        self.declared.clear();
        self.captured_locals.clear();
        self.captured_now.clear();
        // 捕获来的槽在闭包里落成**本帧的局部变量**，值从环境结构体的字段复制出来
        // （0035 §3.5-5）。这么做而不是把 `Place::Slot` 改写成 `env->fN`：
        // 闭包体里对捕获槽的读只有一种名字，改写点越少越不容易漏（写回另说，见 D3）。
        //
        // 体再包一层块：捕获来的局部量占外层，体自己的同名局部量按 C 的遮蔽规则生效
        // （`let v = ...` 与某个捕获量同名时，C 不允许同块重声明）。
        let mut shadowed = false;
        if self.capturing_closures && !closure.captured.is_empty() {
            let env = format!("hi_env_{rank}");
            self.ensure_env_struct(rank, &closure.captured)?;
            self.line(format!("{env} *hi_e = ({env} *)hi_envp;"));
            let mut used: Vec<String> = closure
                .params
                .iter()
                .map(|(_, name, _)| name.clone())
                .collect();
            for (field, slot) in closure.captured.iter().enumerate() {
                let ctype = self.slot_capture_ctype(*slot).map_err(|error| {
                    format!("ir_to_c 确定不了闭包 hi_lam_{rank} 捕获槽 {} 的类型：{error}", slot.0)
                })?;
                let base = self
                    .names
                    .get(&slot.0)
                    .cloned()
                    .unwrap_or_else(|| format!("hi_cap_{field}"));
                let mut name = base.clone();
                if used.contains(&name) {
                    name = format!("{base}_cap_{field}");
                }
                used.push(name.clone());
                self.line(format!("{ctype} {name} = hi_e->f{field};"));
                self.captured_locals.insert(slot.0, name);
                self.slot_types.entry(slot.0).or_insert(ctype);
                // D3：对捕获槽的赋值必须报错（下面 `Stmt::Assign` 的分支查这张表）。
                self.captured_now.insert(slot.0);
            }
            self.line("{");
            self.indent += 1;
            shadowed = true;
        }
        // 闭包形参的槽 → 名字/类型（函数体里读它们用的是 Slot）。
        //
        // **类型必须来自 `closure_param_ctypes`**——那是原型与定义共用的唯一一份表
        // （签名里发的就是它），也是 `Closure::params` 注解的顺位。
        //
        // 这里原先只查 `closure_param_types`（mapValues 预扫描登记的那张），
        // 查不到就一律回落 `hi_int`：于是 `let f = (v: Integer?) => …` 的
        // 形参槽在闭包体里是 `hi_int`，而签名/调用点却按注解走——
        // **同一个形参两种宽度**。实测后果是 `f(null)` 印 `0`（解释器 `9`）：
        // 有值能过、无值静默落零值，只测一个参数的用例永远抓不到。
       let param_ctypes = self.closure_param_ctypes(id, closure);
        self.current_return_ty = Some(closure.ret.clone());
        for (index, (slot, name, _)) in closure.params.iter().enumerate() {
            self.names.insert(slot.0, name.clone());
            self.slot_types.insert(slot.0, param_ctypes[index].clone());
        }
       self.current_return = Some(ret.clone());
       self.emit_body_with_returns(&closure.body, mir, &closure.ret, true, true)?;
       self.current_return = None;
        self.current_return_ty = None;
        if shadowed {
            self.indent -= 1;
            self.line("}");
        }
        self.captured_locals.clear();
        self.captured_now.clear();
        self.indent = 0;
        // 兜底 return 的判据是 **body.tail 是否为 Some**：
        //   `x => x * 2`      → tail=Some → 不补（旧路径也没补）
        //   `(a, b) -> { a + b }` → tail=None → 补
        // 这是旧路径两条不同的发射路径留下的差异（尾表达式 vs 语句块），不是笔误。
        // `void` 函数不补 return —— 补了 clang 会报
        // `returning 'int' from a function with incompatible result type 'void'`。
        if closure.body.tail.is_none() && ret != "void" {
            self.lines.push(format!("    return {};", self.default_return(&ret)));
        }
        self.lines.push("}".to_string());
        self.lines.push(String::new());
        Ok(())
    }

    /// 闭包的源码顺序 rank —— **闭包符号名的唯一来源**（0035 §1.9 的 F-4）。
    ///
    /// 定义、原型、调用点、环境结构体、回调包装函数都经这里取名。旧代码在调用点
    /// 用 `id.0` 直接拼名字，而定义用 rank：两套口径并存时产物仍然合法，
    /// 只是可能调到另一个函数（静默）。所以这里**不给兜底**——查不到就报错。
    /// 闭包的形参 C 类型表：**原型与定义共用**。
    ///
    /// 默认全是 `hi_int`（MIR 的闭包形参是 `Unknown`，旧路径也按整数落）；
    /// 只有 `mapValues` 的 lambda 例外——它的首参就是 Map 的 V，
    /// 由 `prepare_map_value_lambdas` 预扫描登记。
    fn closure_param_ctypes(&self, id: u32, closure: &crate::ir::Closure) -> Vec<String> {
        self.closure_param_types.get(&id).cloned().unwrap_or_else(|| {
            closure
                .params
                .iter()
                .map(|(_, _, ty)| self.ctype(ty.clone()))
                .collect()
        })
    }

    /// 闭包的返回 C 类型表：与 `closure_param_ctypes` 同一份来源。
    fn closure_ret_ctype(&self, id: u32, closure: &crate::ir::Closure) -> String {
        self.closure_ret_types
            .get(&id)
            .cloned()
            // 标注的返回类型走 `param_ctype`：它经 `list_ctype_of_ty` 把
            // `List<List<T>>` 落成 `hi_rlist`。`Self::ctype` 只认 `Ty::List` 这一层
            // （`Ty::List(Ty::Text)` 之外一律 `hi_ilist`），会把嵌套列表的闭包返回
            // 类型发成 `hi_ilist` → `returning 'hi_rlist' from a function with
            // incompatible result type`（P0-S3）。
            .unwrap_or_else(|| self.param_ctype(closure.ret.clone()))
    }

    /// 闭包形参的 C 类型表（可缺失版）：供调用点落位实参用。
    ///
    /// 与 `emit_closure` / 原型 / 间接调用强转**同一份来源**：`closure_shapes`。
    ///
    /// 不能查 `closure_param_types`——那张表只登记 `mapValues` 的 lambda，
    /// 普通闭包（`let f = (v: Integer?) => …`）在里面根本不存在，
    /// 于是调用点回落成「不落位」，实参按裸 `hi_int` 传，而签名是 `hi_opt_int`。
    fn closure_param_ctypes_opt(&self, id: u32) -> Option<Vec<String>> {
        self.closure_shapes.get(&id).map(|(_, params)| params.clone())
    }

    fn closure_rank(&self, id: u32) -> Result<usize, String> {
        self.closure_names
            .get(&id)
            .copied()
            .ok_or_else(|| format!("ir_to_c 找不到闭包 {id} 的源码顺序编号"))
    }

    /// 读一个槽的 C 名字：**当前闭包体里的捕获量优先**（它们是本帧的局部变量）。
    fn resolve_slot(&self, slot: crate::ir::SymbolId) -> Result<String, String> {
        if let Some(name) = self.captured_locals.get(&slot.0) {
            return Ok(name.clone());
        }
        self.names
            .get(&slot.0)
            .cloned()
            .ok_or_else(|| format!("ir_to_c 找不到槽 {:?} 的名字", slot))
    }

    /// 一个槽在环境结构体里该用哪个 C 类型（与槽本身同一个口径）。
    fn slot_capture_ctype(&self, slot: crate::ir::SymbolId) -> Result<String, String> {
        self.slot_types
            .get(&slot.0)
            .cloned()
            .ok_or_else(|| format!("槽 {} 还没有登记 C 类型", slot.0))
    }

    /// 发一个闭包的环境结构体 `hi_env_<rank>`（按需、只发一次）。
    ///
    /// 字段顺序即 `captured` 顺序（0035 §3.5-1）：构造与读取用同一串下标，
    /// 中间没有名字参与，所以不会出现「字段按 A 排序、读取按 B 排序」的漂移。
    fn ensure_env_struct(
        &mut self,
        rank: usize,
        captured: &[crate::ir::SymbolId],
    ) -> Result<String, String> {
        let name = format!("hi_env_{rank}");
        if self.env_structs.iter().any(|(existing, _)| *existing == rank) {
            return Ok(name);
        }
        // 只登记那些槽；**字段类型推迟到 `finish`** 结算。构造点（`hi_e->fN = 值;`）
        // 不需要类型，而类型要等所有函数体都发完才齐全（循环变量就是发射到那一处
        // 才登记的）。
        self.env_structs.push((rank, captured.to_vec()));
        Ok(name)
    }

    /// `Value::Closure` 在**构造点**生成「函数 + 环境」二元值（0035 D1 / D4 / §3.5-3）。
    ///
    /// **这一段「读外层槽 → 写环境字段」就是 D4 的全部实现**：复制值，不复制地址。
    /// 若把环境做成「指向外层槽的指针」，`for i in 0..3 { fs[i] = () => i }` 里
    /// 所有闭包会读到终值，而 p1 / p5 / p11 / p15 这类非循环用例**照常通过**。
    ///
    /// 环境块由 `hi_run_alloc` 从运行边界 arena 分配（ADR 0040 P2）：释放点只有
    /// `main` 末尾 / `atexit` 两处，**不在调用点 free**——闭包值可以逃逸，
    /// 调用点无法知道还有没有别的别名（见文件头「堆对象的生命周期」）。
    fn emit_closure_value(
        &mut self,
        rank: usize,
        captured: &[crate::ir::SymbolId],
    ) -> Result<String, String> {
        let symbol = format!("hi_lam_{rank}");
        if captured.is_empty() {
            return Ok(format!("(hi_closure){{ (void *){symbol}, 0 }}"));
        }
        let env = self.ensure_env_struct(rank, captured)?;
        self.temp_seq += 1;
        let holder = format!("hi_t{}", self.temp_seq);
        let mut body = format!("{env} *{holder} = hi_run_alloc(sizeof({env}));");
        for (field, slot) in captured.iter().enumerate() {
            let name = self.resolve_slot(*slot)?;
            body.push_str(&format!(" {holder}->f{field} = {name};"));
        }
        body.push_str(&format!(
            " (hi_closure){{ (void *){symbol}, (void *){holder} }};"
        ));
        Ok(format!("({{ {body} }})"))
    }

    /// 迭代回调（`map` / `filter` / `fold` 的 lambda 实参）→ 运行时认的函数指针。
    ///
    /// 捕获模块里的闭包首参恒为环境指针，而运行时的回调类型没有它——直接强转会让
    /// 第一个实参（元素）被当成环境指针。所以落一个只转发的包装函数。
    /// 捕获了环境的闭包在这里**明确报错**：运行时的回调位置没有地方放环境
    /// （与 `ir_to_llvm` 的 `emit_callback` 同一处置，不静默传 `0`）。
    fn callback_symbol(
        &mut self,
        id: u32,
        captured: &[crate::ir::SymbolId],
    ) -> Result<String, String> {
        let rank = self.closure_rank(id)?;
        if !captured.is_empty() {
            return Err(format!(
                "ir_to_c 尚不支持把捕获环境的闭包作为回调（hi_lam_{rank} 捕获了 {} 个槽）",
                captured.len()
            ));
        }
        if !self.callback_done.insert(rank) {
            return Ok(format!("hi_lamw_{rank}"));
        }
        let (ret, param_ctypes) = self
            .closure_shapes
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("ir_to_c 找不到闭包 hi_lam_{rank} 的形状"))?;
        let arity = param_ctypes.len();
        let params: Vec<String> = (0..arity).map(|index| format!("hi_int a{index}")).collect();
        let mut arguments: Vec<String> = vec!["0".to_string()];
        for index in 0..arity {
            arguments.push(format!("a{index}"));
        }
        let call = format!("hi_lam_{rank}({})", arguments.join(", "));
        let body = if ret == "void" {
            format!("{call};")
        } else {
            format!("return {call};")
        };
        self.callback_wrappers.push(format!(
            "static {ret} hi_lamw_{rank}({}) {{ {body} }}",
            params.join(", ")
        ));
        Ok(format!("hi_lamw_{rank}"))
    }

    /// 回调位置的实参：lambda 字面量 **或指向闭包槽的读** → 运行时认的函数指针。
    ///
    /// 为什么需要它：`map(f)` / `filter(g)` / `fold(0, h)` 里的实参在 MIR 里只是
    /// `Load(Slot)`。无捕获模块里闭包槽**没有 C 变量**（闭包值就是函数名
    /// `hi_lam_N`），直接 `emit_value` 会拼出一个不存在的标识符 ——
    /// `let g = (x) => x > 1` 之后的 `[1, 2].filter(g)` 曾生成
    /// `hi_list_filter_fields(…, g)`，clang 报 use of undeclared identifier。
    ///
    /// 所以这里先按 `closure_slot_ids` 把槽还原成闭包 id，再走与 lambda 字面量
    /// **完全同一条**符号生成（`hi_lam_N` / 捕获模块的 `hi_lamw_N`）。
    ///
    /// `None` 表示「不是闭包」（具名函数做实参、普通值），调用方照旧 `emit_value`。
    fn closure_callback_code(&mut self, value: &Value) -> Result<Option<String>, String> {
        let (id, captured) = match value {
            Value::Closure { id, captured, .. } => (id.0, captured.clone()),
            Value::Load(Place::Slot(slot)) => {
                let Some(id) = self.closure_slot_ids.get(&slot.0).copied() else {
                    return Ok(None);
                };
                // 捕获列表只在 `closure_captured` 快照里（见字段说明）。查不到就报错，
                // 不按「无捕获」静默处理——那会把带环境的闭包当成裸函数调用。
                let Some(captured) = self.closure_captured.get(&id).cloned() else {
                    return Err(format!(
                        "ir_to_c 找不到闭包 {id} 的捕获列表（它由槽 {} 的闭包值带出）",
                        slot.0
                    ));
                };
                (id, captured)
            }
            _ => return Ok(None),
        };
        // 无捕获模块：闭包值就是函数名，不落包装（产物与旧直译同形）。
        if !self.capturing_closures {
            let rank = self.closure_rank(id)?;
            return Ok(Some(format!("hi_lam_{rank}")));
        }
        Ok(Some(self.callback_symbol(id, &captured)?))
    }

    /// 形参列表：先只支持按值传递（by ref 留到下一刀）。
    fn signature_params(&self, function: &crate::ir::Function) -> String {
        function
            .params
            .iter()
            .map(|(_, name, ty)| format!("{} {name}", self.param_ctype(ty.clone())))
            .collect::<Vec<_>>()
            .join(", ")
    }

    // ---- 链接期 C ABI v1（ADR 0043 D1-D4）----
    //
    // 最小形状集：Integer / Number / Boolean / Text / None / 非泛型 record（字段递归
    // 落在同一集合上）。List / Result / T? / Map / 类 / 接口一律 E-FFI-TARGET：
    // 明确拒绝，不产出看起来成功的产物。

    /// 边界类型检查 + 记录收集（内层先入表，外层后入）。
    fn ffi_collect_records(
        &self,
        ty: &crate::ir::Ty,
        what: &str,
        out: &mut Vec<String>,
    ) -> Result<(), String> {
        match ty {
            crate::ir::Ty::Int
            | crate::ir::Ty::Num
            | crate::ir::Ty::Bool
            | crate::ir::Ty::Text
            | crate::ir::Ty::NoneTy => Ok(()),
            crate::ir::Ty::Named(name) => {
                if self
                    .class_layouts
                    .iter()
                    .any(|(class, _)| class == &format!("hi_cls_{name}"))
                {
                    return Err(format!(
                        "E-FFI-TARGET: {what} 的类型 {name} 是类（带状态的 hi_cls_*）；v1 的边界闭集只有非泛型 record（ADR 0043 D3）"
                    ));
                }
                let Some(fields) = self.record_declared.get(name) else {
                    return Err(format!(
                        "E-FFI-TARGET: {what} 的类型 {name} 不是可生成的 record（Map / 接口 / union / 未知类型不在 v1 闭集内，ADR 0043 D3）"
                    ));
                };
                for (field, field_ty) in fields {
                    self.ffi_collect_records(field_ty, &format!("记录 {name}.{field}"), out)?;
                }
                if !out.iter().any(|known| known == name) {
                    out.push(name.clone());
                }
                Ok(())
            }
            other => Err(format!(
                "E-FFI-TARGET: {what} 的类型 {other:?} 不在 C 后端的最小边界形状集内（v1 只支持 Integer / Number / Boolean / Text / None / record，ADR 0043 D3）"
            )),
        }
    }

    fn ffi_records(&self, functions: &[&crate::ir::Function]) -> Result<Vec<String>, String> {
        let mut records = Vec::new();
        for function in functions {
            let what = format!("边界函数 {}", function.name);
            self.ffi_collect_records(&function.ret, &what, &mut records)?;
            for (_, _, ty) in &function.params {
                self.ffi_collect_records(ty, &what, &mut records)?;
            }
        }
        Ok(records)
    }

    /// 边界入参的 ABI C 类型（ADR 0043 D3 表的指针形态）。
    /// 边界符号的**源码名**（`Function::ffi_symbol`），缺省回落到内部名。
    ///
    /// ADR 0043 D2 要求宿主侧的符号与用户写的名字一致（`extern` 原名 / `export` 的
    /// `hn_v1_<原名>`），而 `Function::name` 已被 `encode_mir_names` 编成产物内部名
    /// （`host_add` → `host__add`）。**只有边界符号**用这一份，内部函数照旧用 `name`。
    fn ffi_symbol_of<'a>(function: &'a crate::ir::Function) -> &'a str {
        function.ffi_symbol.as_deref().unwrap_or(&function.name)
    }

    fn ffi_param_abi(&self, ty: &crate::ir::Ty, what: &str) -> Result<String, String> {
        use crate::ir::abi::CShape;
        Ok(match crate::ir::abi::shape_of(ty) {
            Some(CShape::Int64) => "int64_t".to_string(),
            Some(CShape::Double) => "double".to_string(),
            Some(CShape::Byte) => "uint8_t".to_string(),
            Some(CShape::Text) => "const hn_text *".to_string(),
            Some(CShape::Value) => "const hn_val *".to_string(),
            Some(CShape::Unit) => {
                return Err(format!(
                    "E-FFI-TARGET: {what} 的 None 只能作返回值，不能作入参（ADR 0043 D3）"
                ))
            }
            None => {
                return Err(format!(
                    "E-FFI-TARGET: {what} 的类型不在 C 后端最小形状集内（ADR 0043 D3）"
                ))
            }
        })
    }

    /// 边界出参的 ABI C 类型；None = 没有 out 参数（Unit）。
    fn ffi_out_abi(&self, ty: &crate::ir::Ty, what: &str) -> Result<Option<String>, String> {
        use crate::ir::abi::CShape;
        Ok(match crate::ir::abi::shape_of(ty) {
            Some(CShape::Unit) => None,
            Some(CShape::Int64) => Some("int64_t *".to_string()),
            Some(CShape::Double) => Some("double *".to_string()),
            Some(CShape::Byte) => Some("uint8_t *".to_string()),
            Some(CShape::Text) => Some("hn_text *".to_string()),
            Some(CShape::Value) => Some("hn_val *".to_string()),
            None => {
                return Err(format!(
                    "E-FFI-TARGET: {what} 的返回类型不在 C 后端最小形状集内（ADR 0043 D3）"
                ))
            }
        })
    }

    fn ffi_internal_params(&self, function: &crate::ir::Function) -> String {
        function
            .params
            .iter()
            .map(|(_, name, ty)| format!("{} {name}", self.param_ctype(ty.clone())))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn ffi_record_fields(
        &self,
        name: &str,
    ) -> Result<Vec<(String, String, crate::ir::Ty)>, String> {
        let ctypes = self
            .record_layouts
            .iter()
            .find(|(known, _)| known == name)
            .map(|(_, fields)| fields.clone())
            .ok_or_else(|| format!("E-FFI-TARGET: 边界记录 {name} 没有 C 布局"))?;
        let tys = self
            .record_declared
            .get(name)
            .cloned()
            .ok_or_else(|| format!("E-FFI-TARGET: 边界记录 {name} 没有声明字段"))?;
        if ctypes.len() != tys.len() {
            return Err(format!(
                "E-FFI-TARGET: 边界记录 {name} 的 C 布局与声明字段数不一致（{} vs {}）",
                ctypes.len(),
                tys.len()
            ));
        }
        Ok(ctypes
            .into_iter()
            .zip(tys)
            .map(|((field, ctype), (_, ty))| (field, ctype, ty))
            .collect())
    }

    /// 每个边界记录的两支转换：rd（hn_val -> 内部）与 wr（内部 -> hn_val）。
    fn ffi_record_converters(&self, name: &str, block: &mut Vec<String>) -> Result<(), String> {
        let fields = self.ffi_record_fields(name)?;
        block.push(format!(
            "/* 边界记录 {name}：hn_val 图 <-> 内部 C 记录（ADR 0043 D3） */"
        ));
        block.push(format!(
            "static int hi_ffi_rd_{name}(hn_ctx *cx, const hn_val *v, {name} *out) {{"
        ));
        block.push("    const hn_val *f;".to_string());
        block.push("    if (v == NULL || v->kind != HN_RECORD) return 0;".to_string());
        block.push(format!(
            "    if (v->as.record.field_count != {}) return 0;",
            fields.len()
        ));
        block.push(
            "    if (v->as.record.field_count > 0 && v->as.record.fields == NULL) return 0;"
                .to_string(),
        );
        block.push("    f = v->as.record.fields;".to_string());
        for (index, (field, ctype, ty)) in fields.iter().enumerate() {
            match ty {
                crate::ir::Ty::Int => block.push(format!(
                    "    if (f[{index}].kind != HN_INT) return 0;\n    out->{field} = ({ctype})f[{index}].as.integer;"
                )),
                crate::ir::Ty::Num => block.push(format!(
                    "    if (f[{index}].kind != HN_NUM) return 0;\n    out->{field} = ({ctype})f[{index}].as.number;"
                )),
                crate::ir::Ty::Bool => block.push(format!(
                    "    if (f[{index}].kind != HN_BOOL || f[{index}].as.boolean > 1) return 0;\n    out->{field} = ({ctype})f[{index}].as.boolean;"
                )),
                crate::ir::Ty::Text => {
                    block.push(format!("    if (f[{index}].kind != HN_TEXT) return 0;"));
                    block.push(format!(
                        "    out->{field} = hi_ffi_text_cstr(cx, f[{index}].as.text);"
                    ));
                    block.push(format!("    if (out->{field} == NULL) return 0;"));
                }
                crate::ir::Ty::Named(inner) => block.push(format!(
                    "    if (!hi_ffi_rd_{inner}(cx, &f[{index}], &out->{field})) return 0;"
                )),
                other => {
                    return Err(format!(
                        "E-FFI-TARGET: 边界记录 {name}.{field} 的类型 {other:?} 不在最小形状集内"
                    ))
                }
            }
        }
        block.push("    return 1;".to_string());
        block.push("}".to_string());
        block.push(format!(
            "static int hi_ffi_wr_{name}(hn_ctx *cx, const {name} *in, hn_val *out) {{"
        ));
        block.push(format!(
            "    hn_val *f = (hn_val *)hn_ctx_alloc(cx, sizeof(hn_val) * {});",
            fields.len().max(1)
        ));
        block.push("    if (f == NULL) return 0;".to_string());
        for (index, (field, ctype, ty)) in fields.iter().enumerate() {
            match ty {
                crate::ir::Ty::Int => block.push(format!(
                    "    f[{index}].kind = HN_INT;\n    f[{index}].reserved = 0;\n    f[{index}].as.integer = (int64_t)in->{field};"
                )),
                crate::ir::Ty::Num => block.push(format!(
                    "    f[{index}].kind = HN_NUM;\n    f[{index}].reserved = 0;\n    f[{index}].as.number = (double)in->{field};"
                )),
                crate::ir::Ty::Bool => block.push(format!(
                    "    f[{index}].kind = HN_BOOL;\n    f[{index}].reserved = 0;\n    f[{index}].as.boolean = (uint8_t)((({ctype})in->{field}) ? 1 : 0);"
                )),
                crate::ir::Ty::Text => {
                    block.push(format!("    f[{index}] = hi_ffi_text_val(cx, in->{field});"));
                }
                crate::ir::Ty::Named(inner) => block.push(format!(
                    "    if (!hi_ffi_wr_{inner}(cx, &in->{field}, &f[{index}])) return 0;"
                )),
                other => {
                    return Err(format!(
                        "E-FFI-TARGET: 边界记录 {name}.{field} 的类型 {other:?} 不在最小形状集内"
                    ))
                }
            }
        }
        block.push("    out->kind = HN_RECORD;".to_string());
        block.push("    out->reserved = 0;".to_string());
        block.push(format!(
            "    out->as.record.field_count = {};",
            fields.len()
        ));
        block.push("    out->as.record.fields = f;".to_string());
        block.push("    return 1;".to_string());
        block.push("}".to_string());
        block.push(String::new());
        Ok(())
    }

    /// extern 方向的 shim：内部调用形状 -> 宿主 ABI 形状 -> 内部返回值。
    fn ffi_extern_shim(
        &self,
        function: &crate::ir::Function,
        block: &mut Vec<String>,
    ) -> Result<(), String> {
        // 诊断文案用**源码名**：`function.name` 已经过编码（`host_double` → `host__double`），
        // 报给用户时应是他自己写的那一个。
        let what = format!("extern fn {}", Self::ffi_symbol_of(function));
        let ret_ctype = self.param_ctype(function.ret.clone());
        let internal = self.ffi_internal_params(function);
        block.push(format!(
            "/* extern fn {}：宿主实现，按 ADR 0043 D2 用原符号名 */",
            function.name
        ));
        block.push(format!(
            "static {ret_ctype} hi_ffi_{}({internal}) {{",
            function.name
        ));
        block.push(
            "    /* 边界 arena：导出调用里沿用同一个 cx；从 main 调用时用进程默认 ctx。 */"
                .to_string(),
        );
        block.push("    hn_ctx *hi_cx = hi_ffi_ctx();".to_string());
        let mut call_args: Vec<String> = vec!["hi_cx".to_string()];
        for (index, (_, name, ty)) in function.params.iter().enumerate() {
            match ty {
                crate::ir::Ty::Int => {
                    block.push(format!("    int64_t hi_a{index} = (int64_t)({name});"));
                }
                crate::ir::Ty::Num => {
                    block.push(format!("    double hi_a{index} = (double)({name});"));
                }
                crate::ir::Ty::Bool => {
                    block.push(format!(
                        "    uint8_t hi_a{index} = (uint8_t)(({name}) ? 1 : 0);"
                    ));
                }
                crate::ir::Ty::Text => {
                    // ADR 0043 D3：Text 入参是 const hn_text *，所以按地址传。
                    block.push(format!(
                        "    hn_text hi_a{index} = hi_ffi_text_out(hi_cx, {name});"
                    ));
                }
                crate::ir::Ty::Named(record) => {
                    block.push(format!("    hn_val hi_a{index};"));
                    block.push(format!(
                        "    if (!hi_ffi_wr_{record}(hi_cx, &{name}, &hi_a{index})) hi_ffi_contract_fail(\"{what} 的实参 {name} 不是合法 ABI 值\");"
                    ));
                }
                other => {
                    return Err(format!(
                        "E-FFI-TARGET: {what} 的形参 {name} 类型 {other:?} 不在最小形状集内（ADR 0043 D3）"
                    ))
                }
            }
            // ADR 0043 D3：**按地址**传的入参是 `Text`（`const hn_text *`）与 record
            // （`const hn_val *`）。漏掉 record 就会把 `hn_val` 按值塞给
            // `const hn_val *` 形参——clang 当场报类型错（生成物编不过），
            // 而不是「能编过但值不对」。两种形态走同一支，才不会再次漏。
            call_args.push(match ty {
                crate::ir::Ty::Text | crate::ir::Ty::Named(_) => format!("&hi_a{index}"),
                _ => format!("hi_a{index}"),
            });
        }
        let out_ty = self.ffi_out_abi(&function.ret, &what)?;
        if let Some(out) = &out_ty {
            if out.starts_with("hn_val") {
                block.push("    hn_val hi_r = {0};".to_string());
            } else if out.starts_with("hn_text") {
                block.push("    hn_text hi_r = {NULL, 0};".to_string());
            } else if out.starts_with("int64_t") {
                block.push("    int64_t hi_r = 0;".to_string());
            } else if out.starts_with("double") {
                block.push("    double hi_r = 0;".to_string());
            } else {
                block.push("    uint8_t hi_r = 0;".to_string());
            }
            call_args.push("&hi_r".to_string());
        }
        block.push(format!(
            "    if ({}({}) != HN_OK) hi_ffi_contract_fail(\"{what} 返回非 HN_OK（ADR 0043 D5）\");",
            Self::ffi_symbol_of(function),
            call_args.join(", ")
        ));
        match &function.ret {
            crate::ir::Ty::NoneTy => block.push("    return;".to_string()),
            crate::ir::Ty::Int => block.push("    return (hi_int)hi_r;".to_string()),
            crate::ir::Ty::Num => block.push("    return (hi_float)hi_r;".to_string()),
            crate::ir::Ty::Bool => block.push("    return (int)(hi_r ? 1 : 0);".to_string()),
            crate::ir::Ty::Text => {
                block.push("    {".to_string());
                block.push(
                    "        const char *hi_t = hi_ffi_text_cstr(hi_cx, hi_r);".to_string(),
                );
                block.push(format!(
                    "        if (hi_t == NULL) hi_ffi_contract_fail(\"{what} 返回的文本含 NUL\");"
                ));
                block.push("        return hi_t;".to_string());
                block.push("    }".to_string());
            }
            crate::ir::Ty::Named(record) => {
                block.push(format!("    {{ {record} hi_rec;"));
                block.push(format!(
                    "      if (!hi_ffi_rd_{record}(hi_cx, &hi_r, &hi_rec)) hi_ffi_contract_fail(\"{what} 返回的 hn_val 不是合法记录\");"
                ));
                block.push("      return hi_rec; }".to_string());
            }
            other => {
                return Err(format!(
                    "E-FFI-TARGET: {what} 的返回类型 {other:?} 不在最小形状集内（ADR 0043 D3）"
                ))
            }
        }
        block.push("}".to_string());
        block.push(String::new());
        Ok(())
    }

    /// export 方向的包装：hn_v1_<name>(cx, 入参, out)。
    fn ffi_export_wrapper(
        &self,
        function: &crate::ir::Function,
        block: &mut Vec<String>,
    ) -> Result<(), String> {
        let what = format!("export fn {}", Self::ffi_symbol_of(function));
        let symbol = crate::ir::abi::export_symbol(Self::ffi_symbol_of(function));
        let ret_ctype = self.param_ctype(function.ret.clone());
        let out_ty = self.ffi_out_abi(&function.ret, &what)?;
        let mut params = vec!["hn_ctx *cx".to_string()];
        for (index, (_, _, ty)) in function.params.iter().enumerate() {
            params.push(format!("{} hi_p{index}", self.ffi_param_abi(ty, &what)?));
        }
        if let Some(out) = &out_ty {
            params.push(format!("{out} out"));
        }
        block.push(format!(
            "/* export fn {} -> {}（ADR 0043 D2） */",
            function.name, symbol
        ));
        block.push(format!("hn_status {symbol}({}) {{", params.join(", ")));
        if function.ret != crate::ir::Ty::NoneTy {
            block.push(format!("    {ret_ctype} hi_ret;"));
        }
        block.push("    hi_run_block *hi_saved = NULL;".to_string());
        block.push("    if (cx == NULL) return HN_EINVAL;".to_string());
        if out_ty.is_some() {
            block.push("    if (out == NULL) return HN_EINVAL;".to_string());
        }
        let mut args: Vec<String> = Vec::new();
        for (index, (_, name, ty)) in function.params.iter().enumerate() {
            let ctype = self.param_ctype(ty.clone());
            let fail = format!("参数 {}（{name}）不是声明类型的合法 ABI 值", index + 1);
            match ty {
                crate::ir::Ty::Int => {
                    // ADR 0043 D3：Integer 入参是 int64_t**按值**传，不是 hn_val*。
                    block.push(format!("    {ctype} hi_a{index} = ({ctype})hi_p{index};"));
                }
                crate::ir::Ty::Num => {
                    // Number 入参是 double 按值传。
                    block.push(format!("    {ctype} hi_a{index} = ({ctype})hi_p{index};"));
                }
                crate::ir::Ty::Bool => {
                    // Boolean 入参是 uint8_t 按值传；只许 0 / 1（ADR 0043 D3）。
                    block.push(format!(
                        "    if (hi_p{index} > 1) {{ hi_ffi_fail(cx, \"{fail}（Boolean 只许 0 / 1）\"); return HN_EINVAL; }}"
                    ));
                    block.push(format!("    {ctype} hi_a{index} = ({ctype})hi_p{index};"));
                }
                crate::ir::Ty::Text => {
                    // ADR 0043 D3：Text 入参的 C 类型是 const hn_text *（不是 hn_val*）。
                    block.push(format!(
                        "    if (hi_p{index} == NULL) {{ hi_ffi_fail(cx, \"{fail}\"); return HN_EINVAL; }}"
                    ));
                    block.push(format!(
                        "    {ctype} hi_a{index} = hi_ffi_text_cstr(cx, *hi_p{index});"
                    ));
                    block.push(format!(
                        "    if (hi_a{index} == NULL) {{ hi_ffi_fail(cx, \"{fail}（文本含 NUL 或分配失败）\"); return HN_EINVAL; }}"
                    ));
                }
                crate::ir::Ty::Named(record) => {
                    block.push(format!("    {ctype} hi_a{index};"));
                    block.push(format!(
                        "    if (!hi_ffi_rd_{record}(cx, hi_p{index}, &hi_a{index})) {{ hi_ffi_fail(cx, \"{fail}\"); return HN_EINVAL; }}"
                    ));
                }
                other => {
                    return Err(format!(
                        "E-FFI-TARGET: {what} 的形参 {name} 类型 {other:?} 不在最小形状集内（ADR 0043 D3）"
                    ))
                }
            }
            args.push(format!("hi_a{index}"));
        }
        if self.suppress_main {
            // --lib（ADR 0043 D4）：校验通过后、进入本次 cx 之前，幂等跑顶层初始化。
            // 坏入参在到达这里之前已返回 HN_EINVAL，因此不会触发初始化 / 函数体。
            block.push("    hi_ffi_module_init();".to_string());
        }
        block.push("    hi_saved = hi_ffi_enter(cx);".to_string());
        if function.ret == crate::ir::Ty::NoneTy {
            block.push(format!("    {}({});", function.name, args.join(", ")));
        } else {
            block.push(format!(
                "    hi_ret = {}({});",
                function.name,
                args.join(", ")
            ));
        }
        block.push("    hi_ffi_leave(cx, hi_saved);".to_string());
        match &function.ret {
            crate::ir::Ty::NoneTy => {}
            crate::ir::Ty::Int => block.push("    *out = (int64_t)hi_ret;".to_string()),
            crate::ir::Ty::Num => block.push("    *out = (double)hi_ret;".to_string()),
            crate::ir::Ty::Bool => {
                block.push("    *out = (uint8_t)(hi_ret ? 1 : 0);".to_string())
            }
            crate::ir::Ty::Text => {
                block.push("    *out = hi_ffi_text_out(cx, hi_ret);".to_string())
            }
            crate::ir::Ty::Named(record) => block.push(format!(
                "    if (!hi_ffi_wr_{record}(cx, &hi_ret, out)) {{ hi_ffi_fail(cx, \"返回值无法编组成 hn_val\"); return HN_EINVAL; }}"
            )),
            other => {
                return Err(format!(
                    "E-FFI-TARGET: {what} 的返回类型 {other:?} 不在最小形状集内（ADR 0043 D3）"
                ))
            }
        }
        block.push("    return HN_OK;".to_string());
        block.push("}".to_string());
        block.push(String::new());
        Ok(())
    }

    /// 边界 ABI 的声明与 shim 原型（排在用户函数体之前）。
    fn emit_ffi_declarations(&mut self, mir: &Mir) -> Result<(), String> {
        let functions: Vec<&crate::ir::Function> = mir
            .functions
            .iter()
            .filter(|function| function.ffi.is_some())
            .collect();
        if functions.is_empty() {
            return Ok(());
        }
        self.ffi_records(&functions)?;
        let mut block: Vec<String> = Vec::new();
        block.push(
            "/* ---- 链接期 C ABI v1（ADR 0043）：宿主符号与边界 shim 原型 ---- */".to_string(),
        );
        for function in &functions {
            if function.ffi != Some(crate::ir::FfiRole::Extern) {
                continue;
            }
            let what = format!("extern fn {}", Self::ffi_symbol_of(function));
            let out_ty = self.ffi_out_abi(&function.ret, &what)?;
            let ret_ctype = self.param_ctype(function.ret.clone());
            let internal = self.ffi_internal_params(function);
            let mut decl_params: Vec<String> = vec!["hn_ctx *cx".to_string()];
            for (index, (_, _, ty)) in function.params.iter().enumerate() {
                decl_params.push(format!("{} p{index}", self.ffi_param_abi(ty, &what)?));
            }
            if let Some(out) = &out_ty {
                decl_params.push(format!("{out} out"));
            }
            block.push(format!(
                "/* extern fn {} */",
                Self::ffi_symbol_of(function)
            ));
            let host_symbol = crate::ir::abi::extern_symbol(Self::ffi_symbol_of(function));
            block.push(format!(
                "extern hn_status {}({});",
                host_symbol,
                decl_params.join(", ")
            ));
            block.push(format!(
                "static {ret_ctype} hi_ffi_{}({internal});",
                function.name
            ));
        }
        block.push(String::new());
        self.lines.extend(block);
        Ok(())
    }

    /// shim 与导出包装的定义（排在所有用户函数之后）。
    fn emit_ffi_bodies(&mut self, mir: &Mir) -> Result<(), String> {
        let functions: Vec<&crate::ir::Function> = mir
            .functions
            .iter()
            .filter(|function| function.ffi.is_some())
            .collect();
        if functions.is_empty() {
            return Ok(());
        }
        let records = self.ffi_records(&functions)?;
        let mut block: Vec<String> = Vec::new();
        for name in &records {
            self.ffi_record_converters(name, &mut block)?;
        }
        for function in &functions {
            if function.ffi == Some(crate::ir::FfiRole::Extern) {
                self.ffi_extern_shim(function, &mut block)?;
            } else {
                self.ffi_export_wrapper(function, &mut block)?;
            }
        }
        self.lines.extend(block);
        Ok(())
    }

    fn emit_function(
        &mut self,
        function: &crate::ir::Function,
        mir: &Mir,
    ) -> Result<(), String> {
        // extern fn 没有内部定义：产物里只有 ABI 声明 + shim（ADR 0043 D3）。
        if function.ffi == Some(crate::ir::FfiRole::Extern) {
            return Ok(());
        }
        if !function.by_ref_params.is_empty() {
            return Err(format!(
                "ir_to_c 尚未支持 by ref 形参（函数 `{}`）",
                function.name
            ));
        }
        // 形参槽也要登记名字与类型（函数体内读它们）。
        for (slot, name, ty) in &function.params {
            self.names.insert(slot.0, name.clone());
            self.slot_types
                .insert(slot.0, self.param_ctype(ty.clone()));
            // 记录列表形参：元素类型只在这里知道（`users: List<User>`）。
            self.note_record_list_element_of_ty(*slot, ty);
            // Map 形参：V 只在这里知道（`m: Map<Text, Integer>`）。
            //
            // **形参不是 `Stmt::Decl`**，所以 `record_map_value`（查
            // `Mir::slot_types`，而 `lower::fill_slot_types` 不收形参）与
            // `note_map_value_from_init`（要一个初值）都不会碰到它。漏了这一步，
            // `fn pick(m: Map<Text, Integer>) => m.get(key: "zzz")` 就在
            // `require_map_value` 处报「请给变量写上标注」——而用户写在了形参上。
            self.note_map_value_of_ty(*slot, ty);
            // Result<记录, JsonError> 形参（与上一条同形，见 `note_record_result_of_ty`）。
            self.note_record_result_of_ty(*slot, ty);
        }
        // 局部槽的「已声明」状态按函数重置。
        self.declared.clear();
        let ret = self.param_ctype(function.ret.clone());
        let params = self.signature_params(function);
        self.lines.push(format!("{ret} {}({params}) {{", function.name));
        self.indent += 1;
       let ret_ty = function.ret.clone();
       self.current_return = Some(ret.clone());
        self.current_return_ty = Some(ret_ty.clone());
       self.emit_body_with_returns(&function.body, mir, &ret_ty, true, true)?;
       self.current_return = None;
        self.current_return_ty = None;
        // 兜底 `return <零值>;` 的判据与 lambda 不同：
        // **函数**只要 body.tail 有值就不补（`=> expr` 形态），语句块形态才补。
        // 这是旧路径两条发射路径的差异，不是笔误——lambda 那边反过来。
        // `void` 函数同样不补（同 closure 那处的理由）。
        if function.body.tail.is_none() && ret != "void" {
            self.line(format!("return {};", self.default_return(&ret)));
        }
        self.indent -= 1;
        self.lines.push("}".to_string());
        // 旧路径在每个函数定义后留一个空行（c-diff 会规范化连续空行，但单个空行保留）。
        self.lines.push(String::new());
        Ok(())
    }

    /// 函数体：块尾表达式与「末条 If/Block 里的表达式」都要落成 `return`——
    /// 这正是旧路径对 `fn f() { if c { a } else { b } }` 的处理方式。
    ///
    /// `terminate_void`：块末尾要不要补一句 `return;`（void 语义）。
    ///
    /// **只有函数 / 方法 / 闭包的体本身该补**。`if` 的分支块**不该补**——
    /// 分支走完要回到分支之后的语句，补 `return;` 等于让分支提前返回。
    ///
    /// 这是「`after` 丢失」的真正根因（2026-12-02 实测）：分支体里挂着 `return;`，
    /// 于是 `if true then print("mid") else print("other")` 之后的 `print("after")` 成了死代码。
    fn emit_body_with_returns(
        &mut self,
        block: &Block,
        mir: &Mir,
        ret: &Ty,
        terminate_void: bool,
        is_value: bool,
    ) -> Result<(), String> {
        // 末条是表达式语句时，它就是块的值 → 落成 `return`（旧路径对
        // `fn f() { if c { a } else { b } }` 就是这样生成的）。
        // `void` 函数的块尾表达式**不是返回值**：它照普通语句发，末尾单独补 `return;`。
        //
        // 这与 `cbackend` 的发射形态一致（它先发语句、再发 `return;`）。不区分的话
        // `fn greet() -> None { print("hi") }` 会生成 `return hi_print_str(...)`——
        // 既是类型错误，也让 `ir_path_parity` 的逐字节比对漂。
        //
        // `is_value` 是**这个块的值是不是使用方的值**（函数体／闭包体／方法体为真，
        // `if` 与 `switch` 的分支为**调用方是否值位置**）。
        //
        // 这是「末条表达式即返回值」这条规则的**唯一开关**：它以前对所有块都成立，
        // 于是 `if c { print("then") } else { … }` 这种分支体被发成
        // `return hi_print_str("then");`——C 直接「returning 'void' from a function
        // with incompatible result type」（2026-12-03 实测，函数体中间位置的 if）。
        // 分支体只有在其所在位置本身是值位置时才是「值」。
        let void = matches!(ret, Ty::NoneTy) || self.current_return.as_deref() == Some("void");
        let last_is_expr = is_value
            && !void
            && matches!(block.stmts.last(), Some(Stmt::Expr(_)))
            && block.tail.is_none();
        for (index, stmt) in block.stmts.iter().enumerate() {
            let is_last = index + 1 == block.stmts.len();
            if is_last && last_is_expr {
                if let Stmt::Expr(value) = stmt {
                    self.emit_return_value(value)?;
                    continue;
                }
            }
            // 末条语句是 `switch` 时，它的分支体就是块的值——这是 `last_is_expr`
            // 在 switch 上的镜像（`switch` 在 MIR 里是语句，不是表达式，
            // 所以 `matches!(…, Stmt::Expr(_))` 认不出它）。
            if is_last && is_value && !void {
                if let Stmt::Switch { scrutinee, arms, .. } = stmt {
                    self.emit_switch_stmt(scrutinee, arms, mir, Some(ret), true)?;
                    continue;
                }
            }
            // 位置**只沿末条语句往下传**：中间的 `if` / `switch` 后面还有语句，
            // 它们的值是丢弃的，不是本块的返回值。
            self.emit_stmt_with_return(stmt, mir, ret, is_value && is_last)?;
        }
        if let Some(value) = &block.tail {
            if void || !is_value {
                // 不是值的块：尾表达式求值后丢弃（`hi_print_str(...)` 这种副作用语句，
                // 或分支体里「值求了但不进返回值」的那一支）。
                let code = self.emit_value(value)?;
                self.line(format!("{code};"));
            } else {
                self.emit_return_value(value)?;
            }
        }
        if void && terminate_void {
            self.line("return;".to_string());
        }
        Ok(())
    }

    fn emit_stmt_with_return(
        &mut self,
        stmt: &Stmt,
        mir: &Mir,
        ret: &Ty,
        is_value: bool,
    ) -> Result<(), String> {
        match stmt {
            // 分支体里的末条表达式就是返回值（旧路径对 `if c { a } else { b }` 的处理）。
            //
            // 但**只有 `is_value` 时它才是值**：`if` 出现在函数体中段
            // （`if c { print("then") }` 后面还有语句）时，分支体的表达式是
            // 副作用语句，发成 `return` 会让后面的代码全成死代码。分支沿用调用方的
            // 位置——它自己不产生新的值位置。
            Stmt::If { cond, then_block, else_block, .. } => {
                let cond = self.emit_value(cond)?;
                self.line(format!("if ({cond}) {{"));
                self.indent += 1;
                self.line("{");
                self.indent += 1;
                // 分支块**不补** `return;`：走完要回到分支之后的语句。
                // 补了就是分支提前返回，分支后面的代码全成死代码（见本函数上方注释）。
                self.emit_body_with_returns(then_block, mir, ret, false, is_value)?;
                self.indent -= 1;
                self.line("}");
                self.indent -= 1;
                if let Some(else_block) = else_block {
                    self.line("} else {");
                    self.indent += 1;
                    self.line("{");
                    self.indent += 1;
                    self.emit_body_with_returns(else_block, mir, ret, false, is_value)?;
                    self.indent -= 1;
                    self.line("}");
                    self.indent -= 1;
                }
                self.line("}");
                Ok(())
            }
            Stmt::Return { value, .. } => {
                match value {
                    Some(value) => self.emit_return_value(value)?,
                    // 入口是 `int main(void)`：裸 return 落成 `return 0;`。
                    None if self.in_entry => self.line("return 0;".to_string()),
                    None => self.line("return;"),
                }
                Ok(())
            }
            // 其余语句：`is_value` 不再往下传——它们自己不产生值位置。
            other => self.emit_stmt(other, mir),
        }
    }

    /// 返回类型的零值（旧路径的 default_return 同口径）。
    ///
    /// **必须与 `cbackend.rs` 的 `default_return` 同一张表**：聚合类型的零值不是 `0`，
    /// 写成 `0` 时 C 侧直接报「invalid initializer」。这张表缺 `hi_map` 的那次，
    /// 兜底 return 就和旧路径的产物差一行（34-map-return 就是这么暴露的）。
    fn default_return(&self, ctype: &str) -> String {
        // 记录 / 类的零值是复合字面量，不是 `0`：写成 `0` 时 C 侧直接报
        // 「returning 'int' from a function with incompatible result type 'Pair'」。
        // 与 `cbackend.rs` 的 `default_return` 同一支（那边同样先查 records / classes）。
        if self.record_layouts.iter().any(|(name, _)| name == ctype) {
            return format!("({ctype}){{0}}");
        }
        if let Some(class) = ctype.strip_prefix("hi_cls_") {
            if self
                .class_layouts
                .iter()
                .any(|(name, _)| name.strip_prefix("hi_cls_") == Some(class))
            {
                return format!("({ctype}){{0}}");
            }
        }
        match ctype {
            "const char*" => "\"\"".to_string(),
            "hi_float" => "0.0".to_string(),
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
            "hi_ilist_result" => "(hi_ilist_result){ 0, { 0, 0 }, 0 }".to_string(),
            "hi_vlist_result" => "(hi_vlist_result){ 0, { 0, 0 }, 0 }".to_string(),
            "hi_rlist_result" => "(hi_rlist_result){ 0, { 0, 0 }, 0 }".to_string(),
            "hi_opt_int" => "(hi_opt_int){ 0, 0 }".to_string(),
            "hi_opt_str" => "(hi_opt_str){ 0, 0 }".to_string(),
            // 语言层 `Number?` / `Boolean?` 的缺失聚合（与 hi_opt_int 同构）。
            "hi_opt_float" => "(hi_opt_float){ 0, 0.0 }".to_string(),
            "hi_opt_bool" => "(hi_opt_bool){ 0, 0 }".to_string(),
            // n01：可空标量列表的缺失聚合（载荷本身是列表聚合）。
            "hi_opt_ilist" => "(hi_opt_ilist){ 0, { 0, 0 } }".to_string(),
            "hi_opt_slist" => "(hi_opt_slist){ 0, { 0, 0 } }".to_string(),
            // n08：可空 Map（载荷 hi_map 是 { len, keys, values } 三个字段）。
            "hi_opt_map" => "(hi_opt_map){ 0, { 0, 0, 0 } }".to_string(),
            // 三个 net 记录字段用的新可空聚合（hi_opt_url 在 native 运行时定义，
            // hi_opt_header / hi_opt_tls 在产物的 typedef 区定义，hi_opt_duration 在 runtime）。
            "hi_opt_url" => "(hi_opt_url){ 0, 0 }".to_string(),
            "hi_opt_header" => "(hi_opt_header){ 0, { 0 } }".to_string(),
            "hi_opt_tls" => "(hi_opt_tls){ 0, { 0 } }".to_string(),
            "hi_opt_duration" => "(hi_opt_duration){ 0, 0 }".to_string(),
            // 值槽结果（Number 的带标签承载，见 hi_vlist 的归约入口）。
            "hi_val" => "(hi_val){ 0, 0, 0.0, 0 }".to_string(),
            "hi_opt_val" => "(hi_opt_val){ 0, { 0, 0, 0.0, 0 } }".to_string(),
            // 旧路径对 hi_result 用 4 个零初始化（`return (hi_result){ 0, 0, 0, 0 };`）。
            "hi_result" => "(hi_result){ 0, 0, 0, 0 }".to_string(),
            "hi_regex_result" => "(hi_regex_result){ 0, 0, 0 }".to_string(),
            "hi_json_result" => "(hi_json_result){ 0, 0, 0, 0, 0, 0 }".to_string(),
            "hi_json_str_result" => "(hi_json_str_result){ 0, 0, 0, 0, 0, 0 }".to_string(),
            "hi_json_error" => "(hi_json_error){ 0, 0, 0, 0 }".to_string(),
            // `Result<Url, NetError>`：载荷是不透明句柄，两侧都可零初始化。
            "hi_url_result" => "(hi_url_result){ 0, 0, 0 }".to_string(),
            // `Result<Number, E>`（`hi_fresult` = `{ int, double, const char* }`）。
            // 这张表原来**整条漏了它**，于是兜底落到 `_ => "0"`，clang 报
            // 「returning 'int' from a function with incompatible result type 'hi_fresult'」。
            // 注意零值不是裸 `0.0`：`hi_fresult` 是聚合，必须给复合字面量。
            "hi_fresult" => "(hi_fresult){ 0, 0.0, 0 }".to_string(),
            // Bytes（ADR 0044 D3）：`{ len, data }` 两个机器字段，零值是空字节串。
            // 缺这一格时兜底落到 `_ => "0"`，而 hi_bytes 是聚合——`let x: Bytes = if …`
            // 的汇合临时量于是生成 `hi_bytes hi_tN = 0;`，clang 报
            // 「initializing 'hi_bytes' with an expression of incompatible type 'int'」。
            "hi_bytes" => "(hi_bytes){ 0, 0 }".to_string(),
            // Bytes? / Result<Bytes, E>（ADR 0044 D3）：载荷是 hi_bytes 聚合。
            "hi_opt_bytes" => "(hi_opt_bytes){ 0, { 0, 0 } }".to_string(),
            "hi_bytes_result" => "(hi_bytes_result){ 0, { 0, 0 }, 0 }".to_string(),
            _ => "0".to_string(),
        }
    }

    fn emit_block(&mut self, block: &Block, mir: &Mir) -> Result<(), String> {
        for stmt in &block.stmts {
            self.emit_stmt(stmt, mir)?;
        }
        if let Some(value) = &block.tail {
            let code = self.emit_value(value)?;
            self.line(format!("(void)({code});"));
        }
        Ok(())
    }

    fn emit_stmt(&mut self, stmt: &Stmt, mir: &Mir) -> Result<(), String> {
        match stmt {
            Stmt::Expr(value) => {
                let code = self.emit_value(value)?;
                self.line(format!("{code};"));
                Ok(())
            }
            // 入口里的顶层变量：被函数引用的已经提升成 static，这里只赋值；
            // 没被引用的留在局部（与旧路径同形）。
            // 显式声明（MIR 的 Decl）：`let v = ...?` 之类。
            Stmt::Decl { slot, name, ty, init, .. } => {
                // **嵌套列表的容器一致性闸门**：声明说内层容器是 X、字面量实际发的是 Y
                // 时，按声明挑的打印器 / 比较器会按错布局读那份装箱副本（静默错值）。
                // 见 `check_nested_list_value` 的说明。
                if let Some(init) = init {
                    self.check_nested_list_value(ty, init)?;
                }
                // 带目标记录的 `Json.parse`：目标类型**只在声明注解上**
                // （`Callee::Builtin{Json, parse}` 的 MIR 里没有 Ok 类型），
                // 所以这里是全管线唯一还看得见 `Result<记录, JsonError>` 的地方。
                //
                // 不分流就会退化成「解析成 JSON 树就当 Ok」，于是
                // `let loaded: Result<Order, JsonError> = Json.parse(r#"{"id": 1}"#")`
                // 在类型不符时**静默走 Ok 分支**——比编译失败危险得多。
                if let Some(record) = self.record_result_target(ty) {
                    let code = match self.typed_json_parse_source(init.as_ref()) {
                        Some(argument) => self.emit_typed_json_parse(&record, argument)?,
                        None => match init {
                            Some(init) => self.emit_value(init)?,
                            None => "0".to_string(),
                        },
                    };
                    self.register_record_result(*slot, name, &record, Some(ty));
                    self.line(format!("hi_result {name} = {code};"));
                    return Ok(());
                }
                let init_code = match init {
                    Some(init) => self.emit_value(init)?,
                    None => "0".to_string(),
                };
                // 类型：**优先查 MIR**（下降阶段已登记的），查不到才退回生成器推断。
                // 每把一条规则搬进 `lower::fill_slot_types`，这里就少一条要维护的副本。
                //
                // **可空注解必须在这里补查**（与 `Stmt::Assign` 查 `mir.globals` 同一口径）：
                // `fill_slot_types` 的第一遍只收 Map / List 容器，`Integer?` 这类可空注解
                // 它一条都不登记，而 `Stmt::Decl.ty` 是**声明事实**、就在手边。
                //
                // 不补查的后果比「丢掉可空」更远：函数体内的 `let x: Integer? = if … else null`
                // 连 `hi_opt_int` 都不会生成，产物里是 `hi_int x = ({ … else 0 … });`
                // —— 可空信息当场丢失，随后 `print(x)` / `x ?? 7` 全按载荷走，
                // 而顶层同一个程序却是对的（顶层 `let` 在 MIR 里是 `Assign`，那里有 globals 补查）。
                //
                // 判据仍然**只认可空注解**：`let bad: Result<Json, JsonError> = Json.parse(…)`
                // 的注解是泛化形态，无条件采用会把具体的 `hi_json_result` 降级（见 `keep_nullable`）。
                let mir_ty = mir
                    .slot_type(*slot)
                    .map(|ty| self.param_ctype(ty.clone()))
                    .or_else(|| match ty {
                        crate::ir::Ty::Nullable(_) => Some(self.param_ctype(ty.clone())),
                        _ => None,
                    });
                // 第三个实参是**声明注解**（`Stmt::Decl.ty`）：只给 `slot_ctype` 里那条
                // 「文本列表反超」用来区分「用户写了 `List<Integer>`」与「没写注解」。
                if let Some(ty) = self.keep_nullable(*slot, self.slot_ctype(mir_ty, init.as_ref(), Some(ty)))
                {
                    self.slot_types.insert(slot.0, ty);
                }
                // `let r = make()`（无注解）：MIR 的槽类型不一定带着结果载荷信息，
                // 按初值（函数返回）的静态类型补一次「Ok 载荷是记录」。
                if self
                    .slot_types
                    .get(&slot.0)
                    .is_some_and(|ty| ty.as_str() == "hi_result")
                {
                    if let Some(init_ty) = init
                        .as_ref()
                        .and_then(|init| self.value_static_ty(init))
                    {
                        self.note_result_of_ty(*slot, &init_ty);
                    }
                }
                self.names.insert(slot.0, name.clone());
                self.record_map_value(*slot, mir);
                self.note_record_list_element(*slot, mir, init.as_ref());
                // **初值是「记录字段里的容器」时，把元素键登记到槽上。**
                //
                // `let y = o.xs` 的 `y` 在 MIR 里没有声明类型（`o.xs` 是字段读取），
                // `note_record_list_element` 只看 `Stmt::Decl.ty` 与初值形态，
                // 两条都拿不到——于是 `print(y)` 报「元素类型没有登记在声明处」，
                // 而 `print(o.xs)` 是通的（那条走 `field_list_printer_key`）。
                //
                // 判据复用 `field_list_printer_key` 与 `map_value_of`：**同一份推导**，
                // 只是把结果从「字段读取」搬到「槽」上。
                // **`init` 是 `Option<&Value>`**——直接 `match init { Value::Field(..) }`
                // 永远匹配不上（第一版就写错成那样，改了却没生效）。
                if let Some(init) = init {
                    if let Value::Field(place) = init {
                        // 用 `insert` 不是 `entry().or_insert()`：上面那几条登记
                        // （`note_record_list_element` 等）对「初值是字段」这条形态
                        // 只会写入缺失，先到者可能是个错的空值。这里的信息更具体。
                        if let Some(key) = self.field_list_printer_key(place) {
                            self.rlist_printers_keys.insert(slot.0, key);
                        }
                        if let Some(value_ty) = self.map_value_of(init) {
                            self.map_values.insert(slot.0, value_ty);
                        }
                    }
                }
                // `let p = Duration.parse(s)`：这条内建的 Ok 载荷是 `Duration`
                // （文档写 `Result<Duration, TimeError>`），而内建 Result 不进
                // `fill_slot_types`——所以只有声明点还看得见它。
                //
                // 登记之后，`switch p { Ok(d) => d.to(.seconds) }` 的 `d` 才会
                // 落成 `hi_duration` 而不是 `hi_int`（两者同形、类型名不同，
                // 方法分派按名字查表）。
                if let Some(init) = init {
                    if Self::is_duration_parse_call(init) {
                        self.slot_duration_result.insert(slot.0);
                        self.used_time = true;
                    }
                    self.note_value_kind(*slot, init);
                    // 证据是 `Stmt::Decl.ty` 本身：无注解就是 `Ty::Unknown`。
                    self.note_map_value_from_init(*slot, init, Some(MapVEvidence::Decl(ty)));
                    self.note_container_value(*slot, init);
                }
                // 初值是闭包的声明**不生成 C 变量**：闭包在 C 里就是一个函数名
                // （`hi_lam_N`），槽本身没有对应变量。`Stmt::Assign` 早就这样提前返回，
                // 但 `Stmt::Decl` 漏了——于是函数体 / 嵌套块里的
                // `let f = (x) => x + 1` 生成 `hi_int f = hi_lam_0;`，
                // C 侧报「initializing 'hi_int' with an expression of type 'hi_int (hi_int)'」。
                // 两条路径必须同一口径，否则顶层 `let f = ...` 能过、块里就炸。
                // 捕获模块里闭包值是可存放的 `hi_closure`，「不生成变量」的旧假设失效
                // （见 `capturing_closures` 字段上的说明）。
                if matches!(init, Some(Value::Closure { .. })) && !self.capturing_closures {
                    return Ok(());
                }
                // 类型：`?` 的载荷是 hi_result.value 字段，类型要根据外层函数返回类型推断；
                // 目前先按 hi_int 落地（整型 Result 覆盖 11-result；其它类型下一批）。
                let ctype = self
                    .slot_types
                    .get(&slot.0)
                    .cloned()
                    .unwrap_or_else(|| "hi_int".to_string());
                // 可空目标：`null` 落 `{ 0, 0 }`、非空值落 `{ 1, 载荷 }`
                // （类型链的最后一环，见 `coerce_to_ctype`）。
                let code = self.coerce_to_ctype(&ctype, init.as_ref(), init_code)?;
                self.declared.insert(slot.0);
                self.line(format!("{ctype} {name} = {code};"));
                Ok(())
            }
            // MIR 里「首次声明」与「后续赋值」都是 Assign(op: None)，区别只在于
            // 这个槽在本函数里是否已经出现过：首现生成 `T name = v;`，之后是 `(name = v)`。
            // 这与旧路径的产物形状一致（旧路径直接看 AST 的 Decl/ExprStmt 区分）。
            Stmt::Assign {
                target: Place::Slot(slot),
                op: None,
                value,
                origin,
            } => {
                let name = self.slot_name(*slot, mir)?;
                // **嵌套列表的容器一致性闸门**（与 `Stmt::Decl` 同一份，见那里）。
                // 顶层 `let` / `var` 在 MIR 里就是这条 `Assign`，所以这条才是
                // `let xs: List<List<Number>> = [[1], [2]]` 真正走到的位置。
                if let Some(declared) = mir.slot_type(*slot) {
                    self.check_nested_list_value(declared, value)?;
                }
                // D3：捕获槽**不能重新绑定**。解释器在运行到这条赋值时报
                // `闭包不能修改外层绑定 n；要共享状态请用 Cell`——这里也落成运行时错误，
                // 文案与行号口径都一致。
                //
                // 不能静默生成对局部副本的写入：那会让「看起来成功了」成为假象，
                // 而闭包外看到的还是旧值（0035 §1.4 的唯一一条硬约束）。
                if self.captured_now.contains(&slot.0) {
                    let line = self.line_of_origin(origin).unwrap_or(0);
                    let shown = self.names.get(&slot.0).cloned().unwrap_or_default();
                    self.line(format!(
                        "hi_runtime_error({line}, \"闭包不能修改外层绑定 {shown}；要共享状态请用 Cell\");"
                    ));
                    return Ok(());
                }
                // 顶层 `let p = Duration.parse(s)` 同样是 **Assign**（不是 Decl）：
                // 顶层 `let` 被提升成 `GlobalVar`，`Lowerer` 只在入口塞一条赋值。
                // 所以 `Stmt::Decl` 那一处的登记在这条形态上看不到——不补这一处，
                // `switch p { Ok(d) => d.to(.seconds) }` 的 `d` 仍是 `hi_int`，
                // 报「`hi_int` 上的方法 `to`」。
                if !self.declared.contains(&slot.0) && Self::is_duration_parse_call(value) {
                    self.slot_duration_result.insert(slot.0);
                    self.used_time = true;
                }
                // **顶层 `let y = o.xs` 同样是 `Assign`**（顶层 `let` 被提升成
                // `GlobalVar`，入口只塞一条赋值）。`Decl` 那一处的登记在这条形态上
                // 看不到——不补这一处，`print(y)` 报
                // 「元素类型没有登记在声明处」，而 `print(o.xs)` 是通的。
                if !self.declared.contains(&slot.0) {
                    if let Value::Field(place) = value {
                        if let Some(key) = self.field_list_printer_key(place) {
                            self.rlist_printers_keys.insert(slot.0, key);
                        }
                        if let Some(value_ty) = self.map_value_of(value) {
                            self.map_values.insert(slot.0, value_ty);
                        }
                    }
                }
                // 顶层 `let 名: Result<记录, JsonError> = …` 在 MIR 里落成 **Assign**
                // （不是 Decl）：`Stmt::Assign` 自己没有 `ty` 字段，注解类型在
                // `mir.globals` 那张表上——那是顶层声明唯一的类型来源。
                // 不看它的话，顶层这条声明永远走树解析，于是「类型不符」静默变成 Ok。
                if !self.declared.contains(&slot.0) {
                    let declared = mir
                        .globals
                        .iter()
                        .find(|global| global.name == name)
                        .map(|global| global.ty.clone());
                    let record = declared
                        .as_ref()
                        .and_then(|ty| self.record_result_target(ty));
                    if let Some(record) = record {
                        let code = match self.typed_json_parse_source(Some(value)) {
                            Some(argument) => self.emit_typed_json_parse(&record, argument)?,
                            None => self.emit_value(value)?,
                        };
                        self.register_record_result(*slot, &name, &record, declared.as_ref());
                        if self.hoisted.iter().any(|(_, n)| *n == name) {
                            self.line(format!("{name} = {code};"));
                        } else {
                            self.line(format!("hi_result {name} = {code};"));
                        }
                        return Ok(());
                    }
                }
                let code = self.emit_value(value)?;
                // 类型：优先查 MIR，查不到才退回生成器推断（与 Decl 同一套优先级）。
                //
                // 顶层 `let` 在 MIR 里是 Assign（不是 Decl），而 `Mir::slot_type` 只认
                // **局部槽**——全局变量的声明类型在 `mir.globals` 上。不查它的话，
                // `let a: Integer? = 5` 会被初值形态反推成 `hi_int`，可空信息当场丢失
                //（`a == null` 于是报「hi_int 不是可空类型」）。
                let mir_ty = mir
                    .slot_type(*slot)
                    .map(|ty| self.param_ctype(ty.clone()))
                    .or_else(|| {
                        // **只有可空注解才需要补查全局声明类型**（`Mir::slot_type` 不认
                        // 全局槽，而 `let a: Integer? = 5` 的可空信息只在 `mir.globals` 上）。
                        //
                        // 不能无条件采用全局声明类型：`let bad: Result<Json, JsonError> =
                        // Json.parse(...)` 的初值反推是具体别名 `hi_json_result`，而声明
                        // 类型是泛化的 `Ty::Result(..)` → `hi_result`；无条件采用就是
                        // 「具体被泛化覆盖」，生成 `hi_result bad = hi_json_parse_text(...)`，
                        // C 侧报 incompatible type（2026-12-01 回归，result_record 抓到）。
                        mir.globals
                            .iter()
                            .find(|global| global.name == name)
                            .filter(|global| matches!(global.ty, crate::ir::Ty::Nullable(_)))
                            .map(|global| self.param_ctype(global.ty.clone()))
                    });
                // 提升成 `static` 的全局（`emit_module_globals` 那条路径）**不在这一格
                // 开放反超**：它的 C 类型是模块层按 `GlobalVar.ty`（`Self::ctype`）
                // 独立定型的，例如无注解的 `let xs = [s]` 是 `static hi_int xs;`。
                // 这里让槽类型反超成 `hi_slist` 并不能修好它，只会把「声明一种类型、
                // 初始化另一种类型」挪个地方——宁可继续报错，也不制造新的静默路径。
                let hoisted = self.hoisted.iter().any(|(_, n)| *n == name);
                // 第三个实参是**声明注解**（与 `Stmt::Decl` 传 `Some(Stmt::Decl.ty)`
                // 是同一件事）：`Stmt::Assign` 自己没有 `ty` 字段，顶层 `let` / `var`
                // 的注解只在 `mir.globals` 的 `GlobalVar.ty` 上。
                //
                // 但 `GlobalVar.ty` 在**无注解**时被下降阶段按初值形状补过
                // （`lower.rs:933-940`），所以不能直接当注解用——先过
                // `top_level_annotation`：声明类型与发射形态矛盾时判定为「补出来的形状」，
                // 返回 `Ty::Unknown` 让 `slot_ctype` 的发射期反超生效。
                //
                // **重新赋值不查注解**（该槽已在 `self.declared` 里）：那条路径的
                // 存储类型在声明点就定死了，由下面的 `keep_storage` 保持。
                let declared_ty = if self.declared.contains(&slot.0) || hoisted {
                    None
                } else {
                    mir.globals
                        .iter()
                        .find(|global| global.slot == *slot)
                        .map(|global| self.top_level_annotation(global.ty.clone(), Some(value)))
                };
                if let Some(ty) = self.keep_nullable(
                    *slot,
                    self.slot_ctype(mir_ty, Some(value), declared_ty.as_ref()),
                ) {
                    // **重新赋值不改写容器槽的存储类型。**
                    //
                    // C 变量的类型在声明点就定死了，后续赋值只能往里写同形值。而
                    // `Assign` 拿到的 MIR 类型会被 `lower::fill_slot_types` 的第二遍
                    // 按**最后一次赋值的初值形态**重写：`var xs = ["a"]` + `xs = [s]`
                    // 里 `[s]` 的首元素是读槽（`literal_init_ty` 给不出元素类型 →
                    // 兜底 `List<Int>`），于是 `hi_ilist` 反超了声明点的 `hi_slist`。
                    // 值本身仍是 `hi_slist`（`emit_list` 按 `list_kind` 发），
                    // 于是打印分派经 `slot_print_type` 挑中 `hi_print_ilist`——
                    // 能编译、值错。
                    //
                    // 判据只用 `container_length_ctype`（列表 / Map 这些**容器槽**；
                    // 与 `.length` 的判据同一份）。标量不走这条：
                    // `var c = false` 之后 `c = 5` 的「当前值语义」由 `slot_kinds`
                    // 管（`note_value_kind` 在下面照旧执行），`slot_types` 不参与那件事。
                    let keep_storage = self.declared.contains(&slot.0)
                        && self
                            .slot_types
                            .get(&slot.0)
                            .map(|existing| Self::container_length_ctype(existing))
                            .unwrap_or(false);
                    if !keep_storage {
                        self.slot_types.insert(slot.0, ty);
                    }
                }
                // 顶层 `let r = make()`（无注解）同样按初值的静态类型补一次
                // 「Ok 载荷是记录」：`GlobalVar.ty` 在无注解时是下降期按初值形状
                // 补出来的，未必写着 `Result<记录, …>`。
                if !self.declared.contains(&slot.0)
                    && self
                        .slot_types
                        .get(&slot.0)
                        .is_some_and(|ty| ty.as_str() == "hi_result")
                {
                    if let Some(init_ty) = self.value_static_ty(value) {
                        self.note_result_of_ty(*slot, &init_ty);
                    }
                }
                self.record_map_value(*slot, mir);
                self.note_record_list_element(*slot, mir, Some(value));
                self.note_value_kind(*slot, value);
                // 证据是上面算出来的 `declared_ty`（顶层 `let` 的注解，或
                // `GlobalVar.ty` 经 `top_level_annotation` 换算的结果）。
                // 重新赋值 / 提升成 static 的全局传 `None`：那两种情形的存储
                // 类型在声明点就定死了，不该在这里改语义。
                self.note_map_value_from_init(
                    *slot,
                    value,
                    declared_ty.as_ref().map(MapVEvidence::Global),
                );
                self.note_container_value(*slot, value);
                // 可空目标：写入值同样要落成聚合（`a = null` → `{ 0, 0 }`）。
                let code = {
                    let target = self
                        .slot_types
                        .get(&slot.0)
                        .cloned()
                        .unwrap_or_else(|| "hi_int".to_string());
                    self.coerce_to_ctype(&target, Some(value), code)?
                };
                // 初值是闭包的变量不生成 C 变量：旧路径把 lambda 变量直接当函数名用
                // （`let add = (a, b) => ...` 之后 `add(2, 3)` 生成 `hi_lam_3(2, 3)`，
                // 中间没有 `add` 这个 C 变量）。生成它反而会让产物多一行、且与旧路径不同形。
                if matches!(value, Value::Closure { .. }) && !self.capturing_closures {
                    return Ok(());
                }
                if !hoisted && self.declared.insert(slot.0) {
                    let ctype = self
                        .slot_types
                        .get(&slot.0)
                        .cloned()
                        .unwrap_or_else(|| "hi_int".to_string());
                    // 指针声明有两种既存写法（见 emit_closure 里同样的注释）：
                    //   `hi_cell *i` / `hi_regex *re` —— 类型以 " *" 结尾时贴名字；
                    //   `const char* s` —— 其余情况留一个空格。
                    if ctype.ends_with(" *") {
                        self.line(format!("{ctype}{name} = {code};"));
                    } else {
                        self.line(format!("{ctype} {name} = {code};"));
                    }
                } else if hoisted && self.in_entry && self.declared.insert(slot.0) {
                    // 提升为 static 的全局，**在 main 里的首次赋值**是裸语句
                    // `calls = 0;`（不加括号）；函数体里的同类赋值带括号。
                    self.line(format!("{name} = {code};"));
                } else {
                    // 普通赋值：`(calls = (calls + 1))` —— `code` 已自带括号，不要再包一层。
                    self.line(format!("({name} = {code});"));
                }
                Ok(())
            }
            // 复合赋值：MIR 保留 op，生成时展开成 `(name = (name op v))`（0033 D6 的口径）。
            Stmt::Assign {
                target: Place::Slot(slot),
                op: Some(op),
                value,
                origin,
            } => {
                // D3 同样适用于复合赋值（`n += 1` 是重新绑定，不是写容器）。
                if self.captured_now.contains(&slot.0) {
                    let line = self.line_of_origin(origin).unwrap_or(0);
                    let shown = self.names.get(&slot.0).cloned().unwrap_or_default();
                    self.line(format!(
                        "hi_runtime_error({line}, \"闭包不能修改外层绑定 {shown}；要共享状态请用 Cell\");"
                    ));
                    return Ok(());
                }
                let name = self.slot_name(*slot, mir)?;
                // 文本目标的 `+=` 必须走与 `+` **同一条**拼接路径：
                // `(s += "b")` 在 C 里是 `const char* + char[2]`（编译不过），
                // 而 `(s += 1)` 更糟——那是**指针前移**，C 认为合法、值是错的。
                if *op == BinOp::Add && self.slot_print_type(*slot) == Some("const char*") {
                    let concat = self.emit_text_concat(
                        ConcatOperand::Value(&Value::Load(Place::Slot(*slot))),
                        ConcatOperand::Value(value),
                    )?;
                    self.line(format!("({name} = {concat});"));
                    return Ok(());
                }
                // 旧路径生成复合赋值（`(n -= 1)`）而不是展开形式，产物形状要对齐。
                let symbol = Self::compound_symbol(*op)?;
                let code = self.emit_value(value)?;
                self.line(format!("({name} {symbol} {code});"));
                Ok(())
            }
            // `for i, x in xs`：旧路径生成 `for (hi_int hi_tN = 0; hi_tN < xs.len; hi_tN++)`，
            // 循环体内先声明绑定，再把 Block 整体包一层（与 while 同口径）。
            Stmt::For {
                index_slot,
                item_slot,
                iterable,
                body,
                ..
            } => {
                // 区间循环：`for n in 1...10` → `for (hi_t1 = 1; hi_t1 <= 10; hi_t1++)`。
                // 两端都要先求值成 C 表达式（旧路径同形，边界不入临时量）。
                if let Value::Binary { op, left, right, .. } = iterable {
                    if matches!(op, BinOp::Range | BinOp::RangeExclusive) {
                        let lo = self.emit_value(left)?;
                        let hi = self.emit_value(right)?;
                        self.temp_seq += 1;
                        let counter = format!("hi_t{}", self.temp_seq);
                        let compare = if *op == BinOp::Range { "<=" } else { "<" };
                        self.line(format!(
                            "for (hi_int {counter} = {lo}; {counter} {compare} {hi}; {counter}++) {{"
                        ));
                        self.indent += 1;
                        if let Some((slot, name)) = index_slot {
                            self.names.insert(slot.0, name.clone());
                            self.slot_types.insert(slot.0, "hi_int".to_string());
                            self.line(format!("hi_int {name} = {counter};"));
                        }
                        let (item_slot_id, item_name) = item_slot;
                        self.names.insert(item_slot_id.0, item_name.clone());
                        self.slot_types.insert(item_slot_id.0, "hi_int".to_string());
                        self.line(format!("hi_int {item_name} = {counter};"));
                        self.line("{");
                        self.indent += 1;
                        self.emit_block(body, mir)?;
                        self.indent -= 1;
                        self.line("}");
                        self.indent -= 1;
                        self.line("}");
                        return Ok(());
                    }
                }
                // `for entry in m.entries()`：条目流不是列表（并行键值数组），
                // 循环变量是一个 `MapEntry`（key 是文本、value 是 hi_val 值槽）。
                if self.value_ctype_opt(iterable).as_deref() == Some("hi_entries") {
                    let value_ty = self.entries_value_ctype(iterable);
                    let source = self.emit_value(iterable)?;
                    let holder = self.fresh_temp();
                    self.line(format!("hi_entries {holder} = {source};"));
                    self.map_entry_typedef = true;
                    let counter = self.fresh_temp();
                    self.line(format!(
                        "for (hi_int {counter} = 0; {counter} < {holder}.len; {counter}++) {{"
                    ));
                    self.indent += 1;
                    if let Some((slot, name)) = index_slot {
                        self.names.insert(slot.0, name.clone());
                        self.slot_types.insert(slot.0, "hi_int".to_string());
                        self.line(format!("hi_int {name} = {counter};"));
                    }
                    let (item_slot_id, item_name) = item_slot;
                    self.names.insert(item_slot_id.0, item_name.clone());
                    self.slot_types
                        .insert(item_slot_id.0, "MapEntry".to_string());
                    self.map_entry_slots.insert(item_slot_id.0);
                    if let Some(value_ty) = value_ty {
                        self.entry_values.insert(item_slot_id.0, value_ty);
                    }
                    self.line(format!(
                        "MapEntry {item_name} = (MapEntry){{ {holder}.keys[{counter}], {holder}.values[{counter}] }};"
                    ));
                    self.line("{");
                    self.indent += 1;
                    self.emit_block(body, mir)?;
                    self.indent -= 1;
                    self.line("}");
                    self.indent -= 1;
                    self.line("}");
                    return Ok(());
                }
                // 容器与元素类型**从 MIR 的容器类型定**，不能一律写 `hi_ilist` / `hi_int`：
                // `for x in ["a", "b"]` 的元素是 `const char*`，以前生成
                // `hi_ilist hi_t = hi_slist_from(...)` 与 `hi_int x = ...items[i]`，
                // clang 报 incompatible type —— 那是「C 侧生成错类型」的来源。
                let (holder_ty, element_ty) =
                    match self.value_ctype_opt(iterable).as_deref() {
                        Some("hi_slist") => ("hi_slist", "const char*".to_string()),
                        // 记录列表（`hi_rlist`）：元素是**指向堆上记录副本的指针**，
                        // 元素类型只在声明处登记；`for x in xs` 取出来要按它解引用。
                        Some("hi_rlist") => {
                            let element = self
                                .rlist_element_ctype_of_value(iterable)
                                .ok_or_else(|| {
                                    "ir_to_c 的 for 无法确定这个记录列表的元素类型（只登记在声明处）：\
                                     请把列表落到带类型标注的变量上（`let xs: List<记录> = …`），\
                                     或直接迭代列表字面量"
                                        .to_string()
                                })?;
                            ("hi_rlist", element)
                        }
                        // 值槽列表（`List<Number>` / `List<Boolean>`）：元素是带标签的
                        // `hi_val`，要按声明处的 V 拆箱成裸载荷。
                        Some("hi_vlist") => {
                            let element = self
                                .vlist_element_ctype_of_value(iterable)
                                .ok_or_else(|| {
                                    "ir_to_c 的 for 无法确定这个值槽列表的元素类型（V 只登记在声明处）：\
                                     请给列表写上元素类型（`List<Number>` / `List<Boolean>`）"
                                        .to_string()
                                })?;
                            ("hi_vlist", element)
                        }
                        _ => ("hi_ilist", "hi_int".to_string()),
                    };
                // 接收者先落到临时量上：后面要用 `<recv>.len` 与 `<recv>.items[i]`，
                // 而且旧路径对表达式 iterable 也是先落临时量（`hi_ilist hi_t8 = xs;`）。
                let receiver = if let Value::Load(Place::Slot(slot)) = iterable {
                    self.slot_name(*slot, mir)?
                } else if let Some(chunk) = self.chunk_source(iterable) {
                    // `for block in xs.iter().chunk(n)` 是**独立形态**：步长循环 + 切片。
                    // 它不能表达成普通的「按元素循环」，所以在落临时量之前分流。
                    return self.emit_chunk_loop(&chunk, item_slot, body, mir);
                } else {
                    let code = self.emit_value(iterable)?;
                    self.temp_seq += 1;
                    let temp = format!("hi_t{}", self.temp_seq);
                    self.line(format!("{holder_ty} {temp} = {code};"));
                    temp
                };
                self.temp_seq += 1;
                let counter = format!("hi_t{}", self.temp_seq);
                self.line(format!(
                    "for (hi_int {counter} = 0; {counter} < {receiver}.len; {counter}++) {{"
                ));
                self.indent += 1;
                if let Some((slot, name)) = index_slot {
                    self.names.insert(slot.0, name.clone());
                    self.slot_types.insert(slot.0, "hi_int".to_string());
                    self.line(format!("hi_int {name} = {counter};"));
                }
                let (item_slot_id, item_name) = item_slot;
                self.names.insert(item_slot_id.0, item_name.clone());
                // 绑定槽的类型跟着**元素类型**走：字符串列表的元素是 `const char*`，
                // 后面 `print(x)` / `x + "!"` 都靠这个登记选对打印器与拼接。
                self.slot_types
                    .insert(item_slot_id.0, element_ty.clone());
                let item_decl = match holder_ty {
                    // 记录 / Map / Json 元素共用 `hi_rlist`（`void **`）：记录与 Map
                    // 是装箱的（要解引用），Json 句柄不装箱（见 `emit_place` 的同一条判据）。
                    "hi_rlist" => {
                        let fetched = format!("hi_rlist_get({receiver}, {counter})");
                        if element_ty == "hi_json*" {
                            format!("hi_json *{item_name} = (hi_json *){fetched};")
                        } else {
                            format!("{element_ty} {item_name} = *({element_ty} *){fetched};")
                        }
                    }
                    // 值槽列表：按声明处的 V 拆箱（`hi_val_number_of` 等，与下标读取同源）。
                    "hi_vlist" => {
                        let unbox = Self::vlist_unbox_of(&element_ty)?;
                        format!(
                            "{element_ty} {item_name} = {unbox}(&{receiver}.items[{counter}]);"
                        )
                    }
                    _ => format!("{element_ty} {item_name} = {receiver}.items[{counter}];"),
                };
                self.line(item_decl);
                self.line("{");
                self.indent += 1;
                self.emit_block(body, mir)?;
                self.indent -= 1;
                self.line("}");
                self.indent -= 1;
                self.line("}");
                Ok(())
            }
            // 下标 / 字段赋值：旧路径用 GNU 语句表达式承载下标求值——
            // `({ hi_int hi_t1 = 0; alias.items[hi_t1] = 9; })`。
            Stmt::Assign {
                target: Place::Index(base, index),
                op: None,
                value,
                ..
            } => {
                // 元素落位走与 `Decl` / `Assign(Slot)` **同一个入口**（`coerce_to_ctype`）。
                //
                // 以前这里直接 `emit_value(value)`，于是 `xs[0] = null` 生成
                // `xs.items[hi_t] = 0`：解释器印 `null`、C 后端印 `0`——退出码 0、
                // 有产物，**静默错值**。`coerce_to_ctype` 的注释早就说了「声明 / 赋值 /
                // return / 实参 / 字段初值都走它」，下标赋值是那时漏掉的一环。
                //
                // 三个判据都在 shadow 之前取：`base` 下面会被换成 C 代码串。
                let element_ty = self.index_element_ctype(base);
                let nullable_element = self.list_declares_nullable_element(base);
                let container = self.place_ctype(base);
                let vlist_element = self.vlist_element_ctype_of(base);
                let base = self.emit_place(base)?;
                let index_code = self.emit_value(index)?;
                let value_code = self.emit_value(value)?;
                let value_code = match &element_ty {
                    Some(ty) => {
                        self.coerce_index_element(ty, nullable_element, Some(value), value_code)?
                    }
                    None => value_code,
                };
                // 值槽列表：元素是 `hi_val`，载荷要先装箱（标签与 `box_value` /
                // `hi_vlist_of_ilist` 同一套规则）。直接写 `xs.items[i] = 10.0` 是
                // `assigning to 'hi_val' from incompatible type 'double'`。
                //
                // **标签按写入值的真实形态打，不按容器的元素 V**：`xs[0] = 10`
                // （xs: List<Number>）进容器的是整数 10，解释器印 `[10, 20]`；
                // 照 V 包成 Float 就印成 `[10.0, 20.0]`——静默错值。
                // 容器 V 只用来确认「这个值放得进去」，不用来改写它的动态类型。
                let value_code = if container.as_deref() == Some("hi_vlist") {
                    vlist_element.ok_or_else(|| {
                        "ir_to_c 无法确定这个值槽列表（hi_vlist）的元素类型：\
                         `List<Number>` / `List<Boolean>` 的 V 只登记在声明处，\
                         请给该容器写上元素类型标注"
                            .to_string()
                    })?;
                    let written = self.value_ctype(value)?;
                    self.box_value(&written, &value_code)?
                } else {
                    value_code
                };
                // 记录 / Map / 嵌套列表容器的元素写：`hi_rlist.items` 是 `void **`，
                // 元素在里面的形态是**指向堆上副本的指针**（与 `emit_list` 的
                // Records / Maps / Lists 三条装箱路径同一形态）。直接写聚合值是非法 C：
                // `assigning to 'void *' from incompatible type 'hi_ilist'`（P0-4）。
                //
                // Json 句柄**不装箱**（与 `ListKind::Jsons` 同一条：句柄本身就是元素）。
                self.temp_seq += 1;
                let temp = format!("hi_t{}", self.temp_seq);
                if container.as_deref() == Some("hi_rlist") {
                    let element = element_ty.as_deref().ok_or_else(|| {
                        "ir_to_c 无法确定这个记录列表的元素类型（只登记在声明处）".to_string()
                    })?;
                    if element == "hi_json*" {
                        self.line(format!(
                            "({{ hi_int {temp} = {index_code}; {base}.items[{temp}] = (void *)({value_code}); }});"
                        ));
                    } else {
                        self.temp_seq += 1;
                        let holder = format!("hi_t{}", self.temp_seq);
                        self.line(format!(
                            "({{ hi_int {temp} = {index_code}; {element} {holder} = {value_code}; {base}.items[{temp}] = hi_record_box(sizeof({element}), &{holder}); }});"
                        ));
                    }
                } else {
                    self.line(format!(
                        "({{ hi_int {temp} = {index_code}; {base}.items[{temp}] = {value_code}; }});"
                    ));
                }
                Ok(())
            }
            // `for i, x in E with N parts`：把列表切成 N 段、每段跑一遍循环体。
            //
            // 语义见 0031 P1：**仍是顺序执行**，分段之间不并行；`i` 是段号不是元素下标。
            // 旧路径的形状是先算每段长度再双重循环，这里逐行对齐。
            Stmt::Partition {
                part_slot,
                item_slot,
                iterable,
                parts,
                timeout,
                body,
                origin,
            } => {
                // 0031:350 的三路分级：循环级 `timeout:` 是**级别 B**（解释器 ✅ / C ❌ /
                // LLVM ❌）。这里必须**明确拒绝**，绝不静默忽略——静默会让用户以为
                // 分区循环有超时保护，实际却一路跑到底。
                if timeout.is_some() {
                    return Err(
                        "分区循环的 timeout: 只在解释器实现（ADR 0031 D6；0031:350 的分级是解释器 ✅ / C ❌ / LLVM ❌）：C 后端不能生成它。请用 `henosis run` 运行，或去掉 timeout:"
                            .to_string(),
                    );
                }
                // 迭代源有两种形态：区间（`0..7` / `0...7`）与列表。
                //
                // 区间**不是列表值**：以前把 `0..7` 当普通值求值，生成
                // `hi_ilist hi_t = (0 < 7)`（`..` 在二元运算里没有符号，拼出来连 C 都不合法）。
                // 区间的元素按「下界 + 偏移」算，与解释器 / LLVM 侧同一套端点语义：
                // `..` 半开、`...` 闭区间（终值 +1），反向或空区间长度按 0。
                let mut range: Option<(String, String)> = None;
                if let Value::Binary { op, left, right, .. } = iterable {
                    if matches!(op, BinOp::Range | BinOp::RangeExclusive) {
                        let from_code = self.emit_value(left)?;
                        self.temp_seq += 1;
                        let from = format!("hi_t{}", self.temp_seq);
                        self.line(format!("hi_int {from} = {from_code};"));
                        let to_code = self.emit_value(right)?;
                        self.temp_seq += 1;
                        let to = format!("hi_t{}", self.temp_seq);
                        self.line(format!("hi_int {to} = {to_code};"));
                        self.temp_seq += 1;
                        let length = format!("hi_t{}", self.temp_seq);
                        let close = if *op == BinOp::Range { " + 1" } else { "" };
                        self.line(format!("hi_int {length} = {to} - {from}{close};"));
                        self.line(format!("if ({length} < 0) {length} = 0;"));
                        range = Some((from, length));
                    }
                }
                let (total, source) = match &range {
                    Some((_, length)) => (length.clone(), None),
                    None => {
                        let source_code = self.emit_value(iterable)?;
                        self.temp_seq += 1;
                        let source = format!("hi_t{}", self.temp_seq);
                        self.line(format!("hi_ilist {source} = {source_code};"));
                        self.temp_seq += 1;
                        let total = format!("hi_t{}", self.temp_seq);
                        self.line(format!("hi_int {total} = {source}.len;"));
                        (total, Some(source))
                    }
                };
                let range_from = range.as_ref().map(|(from, _)| from.clone());
                let parts_code = self.emit_value(parts)?;
                self.temp_seq += 1;
                let count = format!("hi_t{}", self.temp_seq);
                self.line(format!("hi_int {count} = {parts_code};"));
                // 行号取**这条分区语句自己**的：原先这里写死 10，
                // 与旧路径（用真实行号）在 c-diff / ir_path_parity 上对不上。
                let line = self.line_of_origin(origin).unwrap_or(0);
                self.line(format!(
                    "if ({count} < 1) hi_runtime_error({line}, \"分区数必须 ≥ 1（见 0031）\");"
                ));
                self.temp_seq += 1;
                let base = format!("hi_t{}", self.temp_seq);
                self.line(format!("hi_int {base} = {total};"));
                self.temp_seq += 1;
                let quotient = format!("hi_t{}", self.temp_seq);
                self.line(format!("hi_int {quotient} = {base} / {count};"));
                self.temp_seq += 1;
                let remainder = format!("hi_t{}", self.temp_seq);
                self.line(format!("hi_int {remainder} = {base} % {count};"));
                self.temp_seq += 1;
                let cursor = format!("hi_t{}", self.temp_seq);
                self.line(format!("hi_int {cursor} = 0;"));
                self.temp_seq += 1;
                let part_index = format!("hi_t{}", self.temp_seq);
                self.line(format!("for (hi_int {part_index} = 0; {part_index} < {count}; {part_index}++) {{"));
                self.indent += 1;
                self.temp_seq += 1;
                let width = format!("hi_t{}", self.temp_seq);
                self.line(format!(
                    "hi_int {width} = {quotient} + ({part_index} < {remainder} ? 1 : 0);"
                ));
                self.temp_seq += 1;
                let item_index = format!("hi_t{}", self.temp_seq);
                self.line(format!(
                    "for (hi_int {item_index} = {cursor}; {item_index} < {cursor} + {width}; {item_index}++) {{"
                ));
                self.indent += 1;
                let (part_slot_id, part_name) = part_slot;
                self.names.insert(part_slot_id.0, part_name.clone());
                self.slot_types.insert(part_slot_id.0, "hi_int".to_string());
                // 单绑定形式（`for x in xs with N parts`）没有段号名字：`lower` 给的
                // 名字是空串，直接拼就是 `hi_int  = hi_t8;`（clang 报
                // `expected identifier or '('`）。没有名字就不发这一行。
                if !part_name.is_empty() {
                    self.line(format!("hi_int {part_name} = {part_index};"));
                }
                let (item_slot_id, item_name) = item_slot;
                self.names.insert(item_slot_id.0, item_name.clone());
                self.slot_types.insert(item_slot_id.0, "hi_int".to_string());
                let element = match (&range_from, &source) {
                    // 区间元素 = 下界 + 段内偏移（括号与旧路径同形）。
                    (Some(from), _) => format!("({from} + {item_index})"),
                    (None, Some(source)) => format!("{source}.items[{item_index}]"),
                    (None, None) => return Err("分区循环缺少可迭代的数据源".to_string()),
                };
                self.line(format!("hi_int {item_name} = {element};"));
                self.line("{");
                self.indent += 1;
                self.emit_block(body, mir)?;
                self.indent -= 1;
                self.line("}");
                self.indent -= 1;
                self.line("}");
                self.line(format!("{cursor} += {width};"));
                self.indent -= 1;
                self.line("}");
                Ok(())
            }
            // 下标复合赋值：`sum[i] += x` → `({ hi_int t = i; sum.items[t] += x; })`
            // （旧路径同形，与下标普通赋值同一套语句表达式）。
            Stmt::Assign {
                target: Place::Index(base, index),
                op: Some(op),
                value,
                ..
            } => {
                // 元素类型的判决要在 shadow 之前取（`base` 下面会被换成 C 代码串）。
                let element_ty = self.index_element_ctype(base);
                let base = self.emit_place(base)?;
                let index_code = self.emit_value(index)?;
                self.temp_seq += 1;
                let temp = format!("hi_t{}", self.temp_seq);
                // 文本元素同样走拼接：`items[t] += "x"` 在 C 里不是合法运算。
                if *op == BinOp::Add && element_ty.as_deref() == Some("const char*") {
                    let left = format!("{base}.items[{temp}]");
                    let left_ty = element_ty.unwrap_or_else(|| "const char*".to_string());
                    let concat = self.emit_text_concat(
                        ConcatOperand::Code { code: left, ty: left_ty },
                        ConcatOperand::Value(value),
                    )?;
                    self.line(format!(
                        "({{ hi_int {temp} = {index_code}; {base}.items[{temp}] = {concat}; }});"
                    ));
                    return Ok(());
                }
                let symbol = Self::compound_symbol(*op)?;
                let value_code = self.emit_value(value)?;
                self.line(format!(
                    "({{ hi_int {temp} = {index_code}; {base}.items[{temp}] {symbol} {value_code}; }});"
                ));
                Ok(())
            }
            // `expr?` 的传播：旧路径生成 `if (t.is_err) return t;`。
            Stmt::PropagateIfErr { result, .. } => {
                let name = self.emit_place(result)?;
                let line = self.propagate_if_err_line(result, &name)?;
                self.line(line);
                Ok(())
            }
            // `switch` 写在**语句位置**：分支值求值后丢弃，**不是**返回值。
            //
            // 唯一的例外是「块末条语句」——那种情况由 `emit_body_with_returns` /
            // `emit_stmt_with_return` 提前接住并传值位置（见那里的 `last_is_expr`）。
            // 走到这里的 switch 后面还有代码，分支值必须丢弃。
            Stmt::Switch { scrutinee, arms, .. } => {
                self.emit_switch_stmt(scrutinee, arms, mir, None, false)
            }
            // 独立语句块（`then` 展开出的 `{ let t = ...; ... }`、分区循环体等）。
            Stmt::Block(block) => {
                self.line("{");
                self.indent += 1;
                self.emit_block(block, mir)?;
                self.indent -= 1;
                self.line("}");
                Ok(())
            }
            Stmt::While { cond, body, .. } => {
                // 条件里的**前置语句**必须每轮重算。C 的 `while (cond)` 只求值
                // 条件表达式一次，而 `emit_value` 可能把「函数调用落临时槽」或
                // `?` 的临时声明写成前置行——那些行以前直接发在 `while` **之前**，
                // 于是 `while peek(cur.state).kind == "op"` 里的 `peek(...)` 只调用
                // 一次，循环条件永远停在第一次的值上（静默错值；LLVM 侧前置语句
                // 在循环头块里，每轮都会重算）。这里用 GNU 语句表达式把前置语句
                // 包进条件表达式，语义与 LLVM 对齐。
                let start = self.lines.len();
                let cond_code = self.emit_value(cond)?;
                let prelude: Vec<String> = self.lines.drain(start..).collect();
                let cond = if prelude.is_empty() {
                    cond_code
                } else {
                    format!("({{ {} {}; }})", prelude.join("\n"), cond_code)
                };
                self.line(format!("while ({cond}) {{"));
                self.indent += 1;
                // 旧路径把循环体的 Block **整体**再包一层 `{ }`（它把 Block 当语句发射）。
                // 产物形状必须一致，否则 c-diff 会认为结构不同。
                self.line("{");
                self.indent += 1;
                self.emit_block(body, mir)?;
                self.indent -= 1;
                self.line("}");
                self.indent -= 1;
                self.line("}");
                Ok(())
            }
            Stmt::If { cond, then_block, else_block, .. } => {
                let cond = self.emit_value(cond)?;
                self.line(format!("if ({cond}) {{"));
                self.indent += 1;
                // **不额外包一层 `{ }`**：MIR 的 `then_block` 不区分「显式花括号」与
                // 「后置 `when` 的单条语句」（两者都是 Block），而旧路径只在分支体是
                // Block 节点时才包一层。统一包会与 `print(x) when cond` 的产物漂一格
                // （23-fill 实测）；统一不包则与显式花括号的产物漂一格。
                //
                // 这层漂移只在「入口 / void 语义」的 if 上可见，属于**已知缺口**，
                // 不在本次三条 P0 范围内（要修必须在 MIR 里保留这条区别，即改 lower）。
                self.emit_block(then_block, mir)?;
                self.indent -= 1;
                if let Some(else_block) = else_block {
                    self.line("} else {");
                    self.indent += 1;
                    self.emit_block(else_block, mir)?;
                    self.indent -= 1;
                }
                self.line("}");
                Ok(())
            }
            // `break` / `continue`：C 的循环就是真循环，直接落成同名语句。
            //
            // 以前这两个在 MIR 里根本不存在（`lower` 把关键字降成了空语句）：
            // `for i in 0...10 { if i == 3 { break } … }` 在新 C 路径上输出 55 而不是 3，
            // C 也完全合法——静默错值是最坏的一类缺陷，必须让 MIR 承载真实语义。
            Stmt::Break { .. } => {
                self.line("break;".to_string());
                Ok(())
            }
            Stmt::Continue { .. } => {
                self.line("continue;".to_string());
                Ok(())
            }
            // 嵌套块里的 `return`（函数体顶层与 `if` 分支由
            // `emit_body_with_returns` 先处理，这里接住其余位置）。
            //
            // 入口是 `int main(void)`：裸 return 必须落成 `return 0;`
            // （与旧直译的 `entry_main_void` 同一条）。
            Stmt::Return { value, .. } => {
                match value {
                    Some(value) => self.emit_return_value(value)?,
                    None if self.in_entry => self.line("return 0;".to_string()),
                    None => self.line("return;"),
                }
                Ok(())
            }
            other => Err(format!("ir_to_c 尚未支持语句：{other:?}")),
        }
    }

    fn emit_value(&mut self, value: &Value) -> Result<String, String> {
        match value {
            Value::Literal(literal) => Ok(Self::literal_code(literal)),
            // `self`：当前方法体的 self 形参名字恒为 `self`（见 `emit_class_method`），
            // 所以这里就是那个标识符本身。
            //
            // 为什么不是字段本地化那一套：方法体里的裸字段名已经在
            // `emit_class_method` 里落成 `T name = self.name;` 的局部量，
            // 读的是**值**；而 `super.m()` 要交出去的是**整个实例**，
            // 只能引用形参本身。方法之外出现 `self` 时下降阶段就报错了
            // （`lower` 只在方法体里认它），所以这里不必再检查上下文。
            Value::SelfValue => Ok("self".to_string()),
            Value::Binary { op, left, right, origin } => {
                // `x == null` / `x != null` 先分流：判据是可选聚合的 `has`，
                // 不是拿载荷（或 Text 的指针）与 0 比。见 `emit_null_compare`。
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    if let Some(code) = self.emit_null_compare(*op, left, right)? {
                        return Ok(code);
                    }
                }
                // `??` 与取模不走通用符号表，提前分流（它们的生成形态不是 `a op b`）。
                let symbol = if matches!(
                    op,
                    BinOp::Coalesce | BinOp::Mod | BinOp::Range | BinOp::RangeExclusive | BinOp::Pow
                ) {
                    ""
                } else {
                    Self::binop_symbol(*op)?
                };
                // 文本的**六个**比较运算都要落成 strcmp（C 里比两个 `const char*`
                // 比的是指针地址）。旧路径只处理了 == / !=。
                // 注意：要在 shadow 成 C 代码串之前判断类型。
                //
                // `value_is_text` 现在**按类型**判断、说不清就报错：以前它对
                // `Callee::Function` 之类的形态返回 `false`，于是
                // `cat("a","b") == cat("a","b")` 退化成指针比较，静默印 `false`。
                //
                // 大小比较（`<` / `<=` / `>` / `>=`）以前完全不走这里，直接落进
                // `binop_symbol` 发 `(a < b)`，于是 `print("zzz" < "aaa")` 解释器印
                // `false`、C 印 `true`（两个字符串字面量在 `.rodata` 里的地址先后
                // 恰好与字典序一致时才是对的 —— 静默错值）。
                //
                // 语义前提：解释器 `eval.rs::compare` 对 `(Str, Str)` 用
                // `String::partial_cmp`（**UTF-8 字节序**），`strcmp` 按
                // `unsigned char` 逐字节比到 NUL —— 同一条序，所以 strcmp 返回值的
                // **符号**可直接当 `Ordering` 用（`ir_to_llvm` 的文本比较分支早就是
                // 这么做的，见那里的 `predicate` 表）。
                //
                // **Bytes 的内容相等**（ADR 0044 D1）：逐字节比较，不是指针比较。
                // 运行时入口 `hi_bytes_equal` 收整个 `hi_bytes` 值（两个机器字段），
                // 先各落一个临时量，避免表达式里的 prelude 被求值两遍。
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    if let (Some(left_ty), Some(right_ty)) =
                        (self.value_ctype_opt(left), self.value_ctype_opt(right))
                    {
                        if left_ty == "hi_bytes" && right_ty == "hi_bytes" {
                            let left_code = self.emit_value(left)?;
                            let right_code = self.emit_value(right)?;
                            let left_holder = self.fresh_temp();
                            let right_holder = self.fresh_temp();
                            let call = format!(
                                "({{ hi_bytes {left_holder} = {left_code}; hi_bytes {right_holder} = {right_code}; hi_bytes_equal({left_holder}, {right_holder}); }})"
                            );
                            return Ok(match op {
                                BinOp::Eq => format!("({call} != 0)"),
                                _ => format!("({call} == 0)"),
                            });
                        }
                    }
                }
                // 判据对两类运算**故意不同**：
                // - Eq / Ne：沿用 `value_is_text`（判不出类型就报错）。这是既有行为，
                //   产物逐字节不变，不许在这里放松；
                // - 大小比较：用**宽容版**（判不出类型当「不是文本」）。这四个运算
                //   原先根本不判类型，若改成一判不出就报错，会把本来能编译的程序
                //   变成编译错误 —— 那是「后端比基准更严格」，同样不允许。
                // **列表的结构相等**（`[1, 2] == [1, 2]`）：长度 + 逐元素。
                //
                // 与解释器 `value.rs:183` 的 `impl PartialEq for Value` 同一条语义。
                // 三种标量列表各有运行时入口（`hi_ilist_equal` / `hi_slist_equal` /
                // `hi_vlist_equal`，都在 `cbackend_runtime.c` 末尾）。
                //
                // `hi_rlist`（记录 / Map / Json 元素）**不在这里**：元素要各自的比较器，
                // 属同一族的下一批——落下去会走下面的「明确报错」，不是静默 false。
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    if let (Some(left_ty), Some(right_ty)) =
                        (self.value_ctype_opt(left), self.value_ctype_opt(right))
                    {
                        if left_ty == right_ty {
                            let function = match left_ty.as_str() {
                                "hi_ilist" => Some("hi_ilist_equal"),
                                "hi_slist" => Some("hi_slist_equal"),
                                "hi_vlist" => Some("hi_vlist_equal"),
                                _ => None,
                            };
                            if let Some(function) = function {
                                let left_code = self.emit_value(left)?;
                                let right_code = self.emit_value(right)?;
                                // 运行时入口收**拆开的标量**（0019：跨 ABI 的结构体传参
                                // 不可靠，两后端共用一份入口）。所以先各落一个临时量，
                                // 再传它的 `len` / `items`——**不能直接对表达式取值**，
                                // 那是重复求值（列表字面量带 prelude，副作用会跑两遍）。
                                let left_holder = self.fresh_temp();
                                let right_holder = self.fresh_temp();
                                let call = format!(
                                    "({{ {} {left_holder} = {left_code}; {} {right_holder} = {right_code}; {function}({left_holder}.len, {left_holder}.items, {right_holder}.len, {right_holder}.items); }})",
                                    left_ty, left_ty
                                );
                                return Ok(match op {
                                    BinOp::Eq => format!("({call} != 0)"),
                                    _ => format!("({call} == 0)"),
                                });
                            }
                        }
                    }
                }
                // **可空标量列表的结构相等**（`a == b` 两边都是 `List<Integer>?` /
                // `List<Text>?`）：null 只等于 null；两边有值按载荷逐元素比。
                // 运行时入口形参拆成标量（0019），两个后端共用同一份。
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    if let (Some(left_ty), Some(right_ty)) =
                        (self.value_ctype_opt(left), self.value_ctype_opt(right))
                    {
                        if left_ty == right_ty
                            && matches!(left_ty.as_str(), "hi_opt_ilist" | "hi_opt_slist")
                        {
                            let function = if left_ty == "hi_opt_ilist" {
                                "hi_opt_ilist_equal_fields"
                            } else {
                                "hi_opt_slist_equal_fields"
                            };
                            let left_code = self.emit_value(left)?;
                            let right_code = self.emit_value(right)?;
                            let lh = self.fresh_temp();
                            let rh = self.fresh_temp();
                            let call = format!(
                                "({{ {left_ty} {lh} = {left_code}; {left_ty} {rh} = {right_code}; {function}({lh}.has, {lh}.value.len, {lh}.value.items, {rh}.has, {rh}.value.len, {rh}.value.items); }})"
                            );
                            return Ok(match op {
                                BinOp::Eq => format!("({call} != 0)"),
                                _ => format!("({call} == 0)"),
                            });
                        }
                    }
                }
                // 三个 net 记录字段的新可空聚合结构相等：null 只等于 null，
                // Bytes?（ADR 0044 D3）：与被比较的裸 Bytes 一并处理；缺失只等于缺失。
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    if let (Some(left_ty), Some(right_ty)) =
                        (self.value_ctype_opt(left), self.value_ctype_opt(right))
                    {
                        if left_ty == "hi_opt_bytes" || right_ty == "hi_opt_bytes" {
                            if left_ty == right_ty && left_ty == "hi_opt_bytes" {
                                let left_code = self.emit_value(left)?;
                                let right_code = self.emit_value(right)?;
                                let lh = self.fresh_temp();
                                let rh = self.fresh_temp();
                                let call = format!(
                                    "({{ hi_opt_bytes {lh} = {left_code}; hi_opt_bytes {rh} = {right_code}; ({lh}.has == {rh}.has && (!{lh}.has || hi_bytes_equal({lh}.value, {rh}.value))); }})"
                                );
                                return Ok(match op {
                                    BinOp::Eq => format!("({call} != 0)"),
                                    _ => format!("({call} == 0)"),
                                });
                            }
                            let (opt_left, opt_code, plain_code) = if left_ty == "hi_opt_bytes" {
                                (true, self.emit_value(left)?, self.emit_value(right)?)
                            } else if right_ty == "hi_opt_bytes" {
                                (false, self.emit_value(right)?, self.emit_value(left)?)
                            } else {
                                (false, String::new(), String::new())
                            };
                            if left_ty == "hi_opt_bytes" && right_ty == "hi_bytes"
                                || left_ty == "hi_bytes" && right_ty == "hi_opt_bytes"
                            {
                                let oh = self.fresh_temp();
                                let ph = self.fresh_temp();
                                let call = if opt_left {
                                    format!("({{ hi_opt_bytes {oh} = {opt_code}; hi_bytes {ph} = {plain_code}; ({oh}.has && hi_bytes_equal({oh}.value, {ph})); }})")
                                } else {
                                    format!("({{ hi_opt_bytes {oh} = {opt_code}; hi_bytes {ph} = {plain_code}; ({oh}.has && hi_bytes_equal({ph}, {oh}.value)); }})")
                                };
                                return Ok(match op {
                                    BinOp::Eq => format!("({call} != 0)"),
                                    _ => format!("({call} == 0)"),
                                });
                            }
                        }
                    }
                }
                // 三个 net 记录字段的新可空聚合结构相等：null 只等于 null，
                // 两边有值时按载荷比（Url 深比较 / Header、Tls 走记录相等器 / Duration 比毫秒）。
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    if let (Some(left_ty), Some(right_ty)) =
                        (self.value_ctype_opt(left), self.value_ctype_opt(right))
                    {
                        if left_ty == right_ty
                            && matches!(
                                left_ty.as_str(),
                                "hi_opt_url" | "hi_opt_header" | "hi_opt_tls" | "hi_opt_duration"
                            )
                        {
                            let left_code = self.emit_value(left)?;
                            let right_code = self.emit_value(right)?;
                            let lh = self.fresh_temp();
                            let rh = self.fresh_temp();
                            let payload_ok = match left_ty.as_str() {
                                "hi_opt_url" => {
                                    self.used_native = true;
                                    format!("hi_url_equal({lh}.value, {rh}.value)")
                                }
                                "hi_opt_header" => {
                                    self.record_eq_used.insert("hi_net_Header".to_string());
                                    format!("hi_eqeq_hi_net_Header({lh}.value, {rh}.value)")
                                }
                                "hi_opt_tls" => {
                                    self.record_eq_used.insert("hi_net_Tls".to_string());
                                    format!("hi_eqeq_hi_net_Tls({lh}.value, {rh}.value)")
                                }
                                _ => format!("({lh}.value == {rh}.value)"),
                            };
                            let call = format!(
                                "({{ {left_ty} {lh} = {left_code}; {left_ty} {rh} = {right_code}; ({lh}.has == {rh}.has && (!{lh}.has || {payload_ok})); }})"
                            );
                            return Ok(match op {
                                BinOp::Eq => format!("({call} != 0)"),
                                _ => format!("({call} == 0)"),
                            });
                        }
                    }
                }
                // n01：可空列表与**非空同类列表**的比较（`b.xs == [1, 2]`）：
                // 非空一侧包成 has=1 再按可选列表比较；null 与任何非空列表不等。
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    if let (Some(left_ty), Some(right_ty)) =
                        (self.value_ctype_opt(left), self.value_ctype_opt(right))
                    {
                        let mixed = match (left_ty.as_str(), right_ty.as_str()) {
                            ("hi_opt_ilist", "hi_ilist") => Some(("hi_opt_ilist", "hi_ilist", true)),
                            ("hi_ilist", "hi_opt_ilist") => Some(("hi_opt_ilist", "hi_ilist", false)),
                            ("hi_opt_slist", "hi_slist") => Some(("hi_opt_slist", "hi_slist", true)),
                            ("hi_slist", "hi_opt_slist") => Some(("hi_opt_slist", "hi_slist", false)),
                            // `List<Text>? == []`：空列表字面量默认发 `hi_ilist`，按
                            // 另一侧的可空载荷收敛到 `hi_slist` 后再比。
                            ("hi_opt_slist", "hi_ilist")
                                if matches!(right.as_ref(), Value::List { items: crate::ir::ListInit::Items(items), .. } if items.is_empty()) =>
                            {
                                Some(("hi_opt_slist", "hi_slist", true))
                            }
                            ("hi_ilist", "hi_opt_slist")
                                if matches!(left.as_ref(), Value::List { items: crate::ir::ListInit::Items(items), .. } if items.is_empty()) =>
                            {
                                Some(("hi_opt_slist", "hi_slist", false))
                            }
                            _ => None,
                        };
                        if let Some((opt_ty, payload_ty, opt_left)) = mixed {
                            let function = if opt_ty == "hi_opt_ilist" {
                                "hi_opt_ilist_equal_fields"
                            } else {
                                "hi_opt_slist_equal_fields"
                            };
                            let mut l = self.emit_value(left)?;
                            let mut r = self.emit_value(right)?;
                            if opt_left && right_ty != payload_ty {
                                r = self.coerce_to_ctype(payload_ty, Some(right), r)?;
                            } else if !opt_left && left_ty != payload_ty {
                                l = self.coerce_to_ctype(payload_ty, Some(left), l)?;
                            }
                            let oh = self.fresh_temp();
                            let ph = self.fresh_temp();
                            let (opt_code, plain_code) = if opt_left { (l, r) } else { (r, l) };
                            let call = format!(
                                "({{ {opt_ty} {oh} = {opt_code}; {payload_ty} {ph} = {plain_code}; {function}({oh}.has, {oh}.value.len, {oh}.value.items, 1, {ph}.len, {ph}.items); }})"
                            );
                            return Ok(match op {
                                BinOp::Eq => format!("({call} != 0)"),
                                _ => format!("({call} == 0)"),
                            });
                        }
                    }
                }
                // n08：可空 Map 的结构相等（null 只等于 null；有值按 hi_map_equal 逐位置比）。
                // 同一份运行时入口形参拆成标量字段（0019），两个后端共用。
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    // n10：`Map<Text, Map<…>>.get` 的发射形态是裸 hi_map，但语义是
                    // `Map<Text, V>?`（hi_opt_map）。判据用「语义是可选 Map」，求值
                    // 走 `emit_optional_map_operand`（裸载荷形态重新构造 has + 载荷）。
                    let left_opt_map = self.expr_is_optional_map(left);
                    let right_opt_map = self.expr_is_optional_map(right);
                    if left_opt_map && right_opt_map {
                        let left_code = self.emit_optional_map_operand(left)?;
                        let right_code = self.emit_optional_map_operand(right)?;
                        let lh = self.fresh_temp();
                        let rh = self.fresh_temp();
                        let call = format!(
                            "({{ hi_opt_map {lh} = {left_code}; hi_opt_map {rh} = {right_code}; hi_opt_map_equal_fields({lh}.has, {lh}.value.len, {lh}.value.keys, {lh}.value.values, {rh}.has, {rh}.value.len, {rh}.value.keys, {rh}.value.values); }})"
                        );
                        return Ok(match op {
                            BinOp::Eq => format!("({call} != 0)"),
                            _ => format!("({call} == 0)"),
                        });
                    }
                }
                // n08：可空 Map 与非空同类 Map（`r.m == { "a": 1 }` / `{} == r.m`）。
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    let left_opt_map = self.expr_is_optional_map(left);
                    let right_opt_map = self.expr_is_optional_map(right);
                    let left_plain_map = !left_opt_map
                        && self.value_ctype_opt(left).as_deref() == Some("hi_map");
                    let right_plain_map = !right_opt_map
                        && self.value_ctype_opt(right).as_deref() == Some("hi_map");
                    let opt_left = if left_opt_map && right_plain_map {
                        Some(true)
                    } else if right_opt_map && left_plain_map {
                        Some(false)
                    } else {
                        None
                    };
                    if let Some(opt_left) = opt_left {
                        let l = if left_opt_map {
                            self.emit_optional_map_operand(left)?
                        } else {
                            self.emit_value(left)?
                        };
                        let r = if right_opt_map {
                            self.emit_optional_map_operand(right)?
                        } else {
                            self.emit_value(right)?
                        };
                        let oh = self.fresh_temp();
                        let ph = self.fresh_temp();
                        let (opt_code, plain_code) = if opt_left { (l, r) } else { (r, l) };
                        let call = format!(
                            "({{ hi_opt_map {oh} = {opt_code}; hi_map {ph} = {plain_code}; hi_opt_map_equal_fields({oh}.has, {oh}.value.len, {oh}.value.keys, {oh}.value.values, 1, {ph}.len, {ph}.keys, {ph}.values); }})"
                        );
                        return Ok(match op {
                            BinOp::Eq => format!("({call} != 0)"),
                            _ => format!("({call} == 0)"),
                        });
                    }
                }
                // **记录列表的结构相等**（`[Inner(v:1)] == [Inner(v:1)]`）：
                // 元素是装箱的裸指针，元素比较器由 `rlist_val_equal` 按记录名生成。
                // 元素键从**声明处**取（槽表 / 字段声明），与打印那条同一个判据。
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    if let (Some(left_ty), Some(right_ty)) =
                        (self.value_ctype_opt(left), self.value_ctype_opt(right))
                    {
                        if left_ty == "hi_rlist" && right_ty == "hi_rlist" {
                            // 键的三个来源，与打印那条同一条判据：
                            //   1. 槽 → 声明处登记的 `rlist_printers_keys`；
                            //   2. 字段 → 字段声明类型（`field_list_printer_key`）；
                            //   3. 内联列表字面量 → 首位元素的形态。
                            let key = match &**left {
                                Value::Load(Place::Slot(slot)) => {
                                    self.rlist_printers_keys.get(&slot.0).cloned()
                                }
                                Value::Field(place) => self.field_list_printer_key(place),
                                Value::List {
                                    items: crate::ir::ListInit::Items(items),
                                    ..
                                } => self.rlist_print_key_of_literal(items),
                                _ => None,
                            };
                            if let Some(key) = key {
                                let equal = self.rlist_val_equal(&key)?;
                                let left_code = self.emit_value(left)?;
                                let right_code = self.emit_value(right)?;
                                let left_holder = self.fresh_temp();
                                let right_holder = self.fresh_temp();
                                let call = format!(
                                    "({{ hi_rlist {left_holder} = {left_code}; hi_rlist {right_holder} = {right_code}; hi_rlist_equal({left_holder}.len, {left_holder}.items, {right_holder}.len, {right_holder}.items, {equal}); }})"
                                );
                                return Ok(match op {
                                    BinOp::Eq => format!("({call} != 0)"),
                                    _ => format!("({call} == 0)"),
                                });
                            }
                        }
                    }
                }
                // **Map 的结构相等**（`{ "a": 1 } == { "a": 1 }`）。
                //
                // 语义基准是解释器的 `Value::Map(Vec<(Value, Value)>)`——**有序对列表**，
                // 所以是逐位置的键值比较，不是查表。顺序有意义。
                //
                // **值槽里放记录的 Map 明确拒绝**：记录的 `hi_val.p` 是装箱指针，
                // 直接比指针是错值（两个内容相同的记录是不同指针）。那种要按 V
                // 生成值比较器，属下一批。
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    if let (Some(left_ty), Some(right_ty)) =
                        (self.value_ctype_opt(left), self.value_ctype_opt(right))
                    {
                        if left_ty == "hi_map" && right_ty == "hi_map" {
                            let value_ty = self
                                .map_value_of(left)
                                .or_else(|| self.map_value_of(right));
                            if let Some(value_ty) = value_ty {
                                if self
                                    .record_layouts
                                    .iter()
                                    .any(|(name, _)| *name == value_ty)
                                {
                                    return Err(format!(
                                        "ir_to_c 还不能比较值类型为记录（{value_ty}）的 Map：\
                                         值槽里是装箱指针，直接比指针会静默给出错误的相等结果"
                                    ));
                                }
                                // n10：Map 值同样是「装箱指针 + 标签 5」——直接走
                                // hi_map_equal → hi_val_slot_equal 的 default 分支会比指针。
                                // 逐 V 的比较器本批没做，明确拒绝（三路同一类报错，不静默）。
                                if matches!(ValueKey::parse(&value_ty), ValueKey::Map(_)) {
                                    return Err(format!(
                                        "ir_to_c 还不能比较值类型为 Map（{value_ty}）的 Map：值槽里是装箱指针，直接比指针会静默给出错误的相等结果"
                                    ));
                                }
                            }
                            let left_code = self.emit_value(left)?;
                            let right_code = self.emit_value(right)?;
                            let left_holder = self.fresh_temp();
                            let right_holder = self.fresh_temp();
                            let call = format!(
                                "({{ hi_map {left_holder} = {left_code}; hi_map {right_holder} = {right_code}; hi_map_equal({left_holder}.len, {left_holder}.keys, {left_holder}.values, {right_holder}.len, {right_holder}.keys, {right_holder}.values); }})"
                            );
                            return Ok(match op {
                                BinOp::Eq => format!("({call} != 0)"),
                                _ => format!("({call} == 0)"),
                            });
                        }
                    }
                }
                // `Result<List<记录>, _>` 的相等：载荷是装箱指针列表，必须用
                // **元素比较器**（`rlist_val_equal`）逐元素比，不能比指针。
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    if let (Some(left_ty), Some(right_ty)) =
                        (self.value_ctype_opt(left), self.value_ctype_opt(right))
                    {
                        if left_ty == "hi_rlist_result" && right_ty == left_ty {
                            let key = self.result_rlist_key(left).ok_or_else(|| {
                                "ir_to_c 无法比较 Result<List<记录>>：取不到元素记录类型"
                                    .to_string()
                            })?;
                            let equal = self.rlist_val_equal(&key)?;
                            let left_code = self.emit_value(left)?;
                            let right_code = self.emit_value(right)?;
                            let call = format!(
                                "hi_rlist_result_equal({left_code}, {right_code}, {equal})"
                            );
                            return Ok(match op {
                                BinOp::Eq => format!("({call} != 0)"),
                                _ => format!("({call} == 0)"),
                            });
                        }
                    }
                }
                // **Result 的结构相等**（`Ok(1) == Ok(1)`）：先比变体、再比载荷。
                //
                // 覆盖 `hi_result`（标量载荷）与 `hi_ilist_result`（`List<Integer>`）。
                // **记录载荷的 `hi_result` 明确拒绝**：`.obj` 是装箱指针，比指针是错值。
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    if let (Some(left_ty), Some(right_ty)) =
                        (self.value_ctype_opt(left), self.value_ctype_opt(right))
                    {
                        if left_ty == right_ty {
                            let function = match left_ty.as_str() {
                                "hi_result" => Some("hi_result_equal"),
                                "hi_ilist_result" => Some("hi_ilist_result_equal"),
                                "hi_vlist_result" => Some("hi_vlist_result_equal"),
                                "hi_bytes_result" => Some("hi_bytes_result_equal"),
                                _ => None,
                            };
                            if let Some(function) = function {
                                // 记录载荷的 `hi_result`（`.obj` 非空）不能比：
                                // 判据是「这个槽登记为记录载荷」——与打印那条同一张表。
                                if left_ty == "hi_result" {
                                    let record_payload = match &**left {
                                        Value::Load(Place::Slot(slot)) => self
                                            .slot_record_result
                                            .contains_key(&slot.0),
                                        _ => false,
                                    };
                                    if record_payload {
                                        return Err(
                                            "ir_to_c 还不能比较载荷是记录的 Result：\
                                             `.obj` 是装箱指针，直接比指针会静默给出错误的相等结果"
                                                .to_string(),
                                        );
                                    }
                                }
                                let left_code = self.emit_value(left)?;
                                let right_code = self.emit_value(right)?;
                                let call =
                                    format!("{function}({left_code}, {right_code})");
                                return Ok(match op {
                                    BinOp::Eq => format!("({call} != 0)"),
                                    _ => format!("({call} == 0)"),
                                });
                            }
                        }
                    }
                }
                // **记录的结构相等**（`a == b` / `a != b`）。
                //
                // 聚合类型在 C 里没有内建 `==`——不接管的话会生成 `a == b`，
                // clang 报 `invalid operands to binary expression ('P' and 'P')`。
                // 判据与打印器同一张布局表：「两边都是同一个具名记录」。
                //
                // 必须在 `text_compare` 之前：记录**不是**文本，落进去会让
                // `value_is_text` 报「无法判断该值的 C 类型」。
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    if let (Some(left_ty), Some(right_ty)) =
                        (self.value_ctype_opt(left), self.value_ctype_opt(right))
                    {
                        // 内建 net 记录的布局是**按需**合成的：Response(...) == Response(...)
                        // 的判型发生在构造 emit 之前，这里要先把它合出来，否则相等会掉到
                        // 「C 没有聚合 ==」的 clang 错误。
                        if left_ty == right_ty {
                            if let Some(logical) = net_logical_name(&left_ty) {
                                self.synthesize_net_record(logical)?;
                            }
                        }
                        if left_ty == right_ty
                            && self.record_layouts.iter().any(|(name, _)| *name == left_ty)
                        {
                            let left_code = self.emit_value(left)?;
                            let right_code = self.emit_value(right)?;
                            self.record_eq_used.insert(left_ty.clone());
                            let call = format!(
                                "hi_eqeq_{left_ty}({left_code}, {right_code})"
                            );
                            return Ok(match op {
                                BinOp::Eq => format!("({call} != 0)"),
                                _ => format!("({call} == 0)"),
                            });
                        }
                    }
                }
                let text_compare = match op {
                    BinOp::Eq | BinOp::Ne => {
                        self.value_is_text(left)? && self.value_is_text(right)?
                    }
                    BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                        self.value_is_text_lenient(left) && self.value_is_text_lenient(right)
                    }
                    _ => false,
                };
                // 文本 `+` 是字符串拼接（C 里对两个 `const char*` 做加法是编译错误）。
                // 判据与 `ir_to_llvm::emit_binary_codes` 同一条：**任一边是文本**就按拼接走。
                //
                // 混排（`"n=" + n`）按**解释器的口径**拼：解释器的 `add` 一直是
                // 「任一边是 Str 就按 Display 拼」，而这里以前要求两侧都是 Text、否则报错，
                // 于是同一行程序 `run` 印 `n=5`、`build` 编不过——两个后端与语义基准分家。
                // 现在两侧都走与插值同一套追加分派（`fmt_append_parts`）：能插值的类型就能拼。
                let text_concat = if *op == BinOp::Add {
                    self.value_is_text(left)? || self.value_is_text(right)?
                } else {
                    false
                };
                // `??` 分支还要看左值的 IR 结构，所以在 shadow 之前留一份引用。
                let left_ir: &Value = left;
                let right_ir: &Value = right;
                // `Json == Json` / `Json != Json` 是**深比较**：语言层的相等就是
                // JSON 树相等。解释器 `eval.rs` 的 `==` 比的是 `Value::Json(Rc<Json>)`
                // 的 `PartialEq`——`Rc<T>` 比被指向的 `T`，而 `json.rs` 的 `Json`
                // 派生 `PartialEq`，所以基准天然是深比较。C 的 `==` 只比指针，
                // `Json.of(1) == Json.of(1)` 曾静默印 `false`。
                //
                // 调运行时 `hi_json_equal_value`（→ `rt_json_equal` → `json::equal`），
                // 与 `Json.equal(a, b)` 是**同一份**实现，不在这里另写树遍历。
                //
                // 空指针：`Json?` 缺席在 C 侧就是空指针。两侧都空对应解释器的
                // `Value::Null == Value::Null`（true），只有一侧空对应
                // `Value::Null` 对 `Value::Json`（false）。`rt_json_equal` 对空指针
                // 一律返回 0（见 `henosis-rt` 的 `handle_of`），单凭它会把「两侧都
                // 缺席」错成 false，所以先用**指针同一性**短路。
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    let left_json =
                        self.value_ctype_opt(left).as_deref().is_some_and(is_json_ctype);
                    let right_json =
                        self.value_ctype_opt(right).as_deref().is_some_and(is_json_ctype);
                    // 只有一侧是 Json 时**不**在这里比：交给下面的跨族判决
                    // （`EqFamily::Json` 与别的族恒不相等），与解释器的
                    // `Value::Json != Value::Int` 同一条结论。
                    if left_json && right_json {
                        self.used_native = true;
                        let left_code = self.emit_value(left)?;
                        let right_code = self.emit_value(right)?;
                        let lh = self.fresh_temp();
                        let rh = self.fresh_temp();
                        let negate = if *op == BinOp::Eq { "" } else { "!" };
                        return Ok(format!(
                            "({{ hi_json *{lh} = {left_code}; hi_json *{rh} = {right_code}; {negate}({lh} == {rh} ? 1 : ({lh} && {rh} ? hi_json_equal_value({lh}, {rh}) : 0)); }})"
                        ));
                    }
                }
                // `NetError == NetError`：解释器是记录的结构相等，C 的 `==` 只比指针
                // （两个内容相同的构造结果会静默判 false）。走运行时逐字段比较。
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    let left_net = self
                        .value_ctype_opt(left)
                        .as_deref()
                        .is_some_and(|ty| matches!(ty, "hi_net_error *" | "hi_net_error*"));
                    let right_net = self
                        .value_ctype_opt(right)
                        .as_deref()
                        .is_some_and(|ty| matches!(ty, "hi_net_error *" | "hi_net_error*"));
                    if left_net && right_net {
                        self.used_native = true;
                        let left_code = self.emit_value(left)?;
                        let right_code = self.emit_value(right)?;
                        let call = format!("hi_net_error_equal({left_code}, {right_code})");
                        return Ok(match op {
                            BinOp::Eq => format!("({call} != 0)"),
                            _ => format!("({call} == 0)"),
                        });
                    }
                }
                if text_concat {
                    return self.emit_text_concat(
                        ConcatOperand::Value(left_ir),
                        ConcatOperand::Value(right_ir),
                    );
                }
                // `m.get(k) ?? d` 是独立形态（下面有专门分支），不能走「非可选就取左」。
                let map_get = match left_ir {
                    Value::Call {
                        callee: Callee::Method(method),
                        recv: Some(receiver),
                        ..
                    } => method == "get" && self.value_ctype(receiver)?.as_str() == "hi_map",
                    _ => false,
                };
                // `Json?` 的 `??`：左值是 Json 句柄，缺席 = **空指针**。
                //
                // 必须排在上面那条「非可选值直接取左」之前：`hi_json*` 不是
                // `hi_opt_*` 聚合，`option_ctype` 会答 None，右值就会被整个丢掉
                // （`t.at("/zz") ?? Json.of("fallback")` 静默印 `null`）。
                //
                // 判据用**空指针**而不是 `Json.Constants.Null`：后者是真实节点、
                // 非空指针，命中它时必须原样返回（解释器 `Value::Json(Json::Null)`
                // 也不是 `Value::Null`）。`Map<Text, Json>.get` 有独立的命中标志路径，
                // 所以 `map_get` 排除在外。
                if *op == BinOp::Coalesce && !map_get {
                    if let Some(ty) = self.value_ctype_opt(left_ir) {
                        if is_json_ctype(&ty) {
                            self.used_native = true;
                            let left_code = self.emit_value(left_ir)?;
                            let right_code = self.emit_value(right)?;
                            let temp = self.fresh_temp();
                            return Ok(format!(
                                "({{ hi_json *{temp} = {left_code}; {temp} ? {temp} : ({right_code}); }})"
                            ));
                        }
                    }
                }
                // `??` 左侧不是可选值：退化成「非空值直接取左」，**右值不求值**
                // （与 `cbackend`「其余情况：非空值直接取左」同一结论、同一产物）。
                if *op == BinOp::Coalesce && !map_get && self.option_ctype(left_ir).is_none() {
                    return self.emit_value(left_ir);
                }
                let left = self.emit_value(left)?;
                let right = self.emit_value(right)?;
                // 值槽结果（hi_vlist 的 sum / product，hi_val）参与 `==` / `!=`：
                // 语言层的相等是「同变体 + 同值」，而 hi_val 正是带上标签的那一份，
                // 所以按值槽比较（`xs.sum() == 3.0` 在整数和上仍是 false）。
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    let left_is_val = self.value_ctype_opt(left_ir).as_deref() == Some("hi_val");
                    let right_is_val = self.value_ctype_opt(right_ir).as_deref() == Some("hi_val");
                    if left_is_val || right_is_val {
                        let left_boxed = if left_is_val {
                            left.clone()
                        } else {
                            let ty = self.value_ctype(left_ir)?;
                            self.box_value(&ty, &left)?
                        };
                        let right_boxed = if right_is_val {
                            right.clone()
                        } else {
                            let ty = self.value_ctype(right_ir)?;
                            self.box_value(&ty, &right)?
                        };
                        let lh = self.fresh_temp();
                        let rh = self.fresh_temp();
                        let flag = if *op == BinOp::Eq { "1" } else { "0" };
                        return Ok(format!(
                            "({{ hi_val {lh} = {left_boxed}; hi_val {rh} = {right_boxed}; (hi_val_slot_equal(&{lh}, &{rh}) == {flag}); }})"
                        ));
                    }
                }
                // 值槽参与算术：**保留标签**（xs.sum() + 1 解释器是 4，不是 4.0）。
                // 两边都装箱后交给运行时的值槽算术；Integer 与 Float 的规则
                // 与解释器 add / arith 同一条（两个 Integer 给 Integer，否则 Float）。
                let left_is_val = self.value_ctype_opt(left_ir).as_deref() == Some("hi_val");
                let right_is_val = self.value_ctype_opt(right_ir).as_deref() == Some("hi_val");
                if (left_is_val || right_is_val)
                    && matches!(
                        op,
                        BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
                    )
                {
                    let left_boxed = if left_is_val {
                        left.clone()
                    } else {
                        let ty = self.value_ctype(left_ir)?;
                        self.box_value(&ty, &left)?
                    };
                    let right_boxed = if right_is_val {
                        right.clone()
                    } else {
                        let ty = self.value_ctype(right_ir)?;
                        self.box_value(&ty, &right)?
                    };
                    let lh = self.fresh_temp();
                    let rh = self.fresh_temp();
                    let line = self.line_of_origin(origin).unwrap_or(0);
                    let function = match op {
                        BinOp::Add => "hi_val_add_slots",
                        BinOp::Sub => "hi_val_sub_slots",
                        BinOp::Mul => "hi_val_mul_slots",
                        BinOp::Div => "hi_val_div_slots",
                        _ => "hi_val_mod_slots",
                    };
                    // 除法 / 取模要带行号（解释器的「除零」/「取模零」是运行期错误）。
                    let call = if matches!(op, BinOp::Div | BinOp::Mod) {
                        format!("{function}(&{lh}, &{rh}, {line})")
                    } else {
                        format!("{function}(&{lh}, &{rh})")
                    };
                    return Ok(format!(
                        "({{ hi_val {lh} = {left_boxed}; hi_val {rh} = {right_boxed}; {call}; }})"
                    ));
                }
                // `==` / `!=` 的跨族判决：语言层的相等是**严格相等**（解释器比的是
                // `Value` 枚举本身），而 C 的 `==` 会替我们做 usual arithmetic
                // conversions——`2.0 == 2` 因此印 `true`、`true == 1` 也印 `true`，
                // 基准两种都说 `false`。判决在 `EqFamily`（两个后端共用），这里只负责
                // 把结论落成常量。
                //
                // 两个操作数**必须照常求值**：`f() == 2.0` 里的调用有副作用，
                // 直接丢掉会连调用一起丢掉。逗号表达式按左到右求值，与解释器同序。
                if matches!(op, BinOp::Eq | BinOp::Ne) {
                    if self.equality_is_cross_family(left_ir, right_ir) {
                        let constant = if *op == BinOp::Eq { "0" } else { "1" };
                        return Ok(format!(
                            "((void)({left}), (void)({right}), {constant})"
                        ));
                    }
                }
                if text_compare {
                    // `strcmp` 返回值的**符号**就是解释器的 `Ordering`（UTF-8 字节序，
                    // 见上面 `text_compare` 的说明），所以谓词逐一对应：
                    // `==` → `== 0`、`!=` → `!= 0`、`<` → `< 0`、`<=` → `<= 0`、
                    // `>` → `> 0`、`>=` → `>= 0`。
                    //
                    // Eq / Ne 的产物（`(strcmp(a, b) == 0)` / `"!= 0"`）必须与改动前
                    // **逐字节相同**：既有用例依赖它，所以这里只是把二选一换成查表。
                    let compare = match op {
                        BinOp::Eq => "== 0",
                        BinOp::Ne => "!= 0",
                        BinOp::Lt => "< 0",
                        BinOp::Le => "<= 0",
                        BinOp::Gt => "> 0",
                        BinOp::Ge => ">= 0",
                        other => {
                            return Err(format!("ir_to_c 尚未支持文本比较：{other:?}"));
                        }
                    };
                    return Ok(format!("(strcmp({left}, {right}) {compare})"));
                }
                // `m.get(k) ?? d`：旧路径把 get 的查找与 `??` 合成一条语句表达式，
                // 不包 hi_opt_int。这是 Map.get 的特例（其余 Option 走下面的通用形态）。
                if let Value::Call {
                    callee: Callee::Method(method),
                    recv: Some(receiver),
                    args,
                    ..
                } = left_ir
                {
                    if method == "get" && self.value_ctype(receiver)?.as_str() == "hi_map" {
                        let receiver_code = self.emit_value(receiver)?;
                        let key = match args.first() {
                            Some(arg) => self.emit_value(&arg.value)?,
                            None => return Err("Map.get 缺少键".to_string()),
                        };
                        let value_ty = self.require_map_value(receiver, "get")?;
                        let h = self.fresh_temp();
                        let slot = self.fresh_temp();
                        let found = self.fresh_temp();
                        // 拆箱按 V 走：以前这里写死 `hi_val_int_of`，于是
                        // `Map<Text, Text>.get(k) ?? "-"` 解出来是整数 0。
                        let unboxed = self.unbox_value(&value_ty, &slot)?;
                        return Ok(format!(
                            "({{ hi_map {h} = {receiver_code}; hi_val {slot} = {{ 0, 0, 0.0, 0 }}; hi_int {found} = hi_map_try_get_ptr({h}.len, {h}.keys, {h}.values, {key}, &{slot}); {found} ? ({unboxed}) : ({right}); }})"
                        ));
                    }
                }
                // `a ?? b`：Option 的合并，旧路径用具名临时量的语句表达式。
                // 到这里左值一定是可选值——非可选的已在求值前直接取左。
                if *op == BinOp::Coalesce {
                    let opt_ty = self.option_ctype(left_ir).ok_or_else(|| {
                        format!("ir_to_c 无法判断 `??` 左侧可选值的 C 类型：{left_ir:?}")
                    })?;
                    self.temp_seq += 1;
                    let temp = format!("hi_t{}", self.temp_seq);
                    // 值槽载荷（hi_opt_val）：回退值要按**它自己的真实类型**装箱，
                    // 不能强转成 hi_val（那是结构体）。`xs.get(9) ?? 0` 的回退值
                    // 因此带 Integer 标签，打印仍是 0。
                    if opt_ty == "hi_opt_val" {
                        let fallback_ty = self.value_ctype(right_ir)?;
                        let boxed = self.box_value(&fallback_ty, &right)?;
                        return Ok(format!(
                            "({{ hi_opt_val {temp} = {left}; {temp}.has ? {temp}.value : ({boxed}); }})"
                        ));
                    }
                    // 三个 net 记录字段的新可空聚合：回退值落成**载荷类型**
                    // （Url 句柄 / Header / Tls / Duration），已经同型就原样。
                    // 右侧 null 落载荷的零值（与 LLVM 的 `?? null` 同一语义）。
                    if matches!(
                        opt_ty.as_str(),
                        "hi_opt_url" | "hi_opt_header" | "hi_opt_tls" | "hi_opt_duration" | "hi_opt_bytes"
                    ) {
                        let payload = Self::optional_payload(&opt_ty).unwrap();
                        let fallback = if matches!(right_ir, Value::Literal(Literal::Null)) {
                            self.default_return(payload)
                        } else {
                            // 同名 record 遮蔽时把用户记录当作内建载荷的回退值：两种 C 类型
                            // 不同，不能生成非法 C。明确拒绝（与 LLVM 的「不支持的类型转换」同类）。
                            if let Some(right_ty) = self.value_ctype_opt(right_ir) {
                                if right_ty != payload {
                                    return Err(format!(
                                        "ir_to_c `??` 的回退值类型不匹配：左侧载荷是 {payload}，右侧是 {right_ty}（同名 record 遮蔽时把用户记录当回退值未支持）"
                                    ));
                                }
                            }
                            self.coerce_to_ctype(payload, Some(right_ir), right)?
                        };
                        return Ok(format!(
                            "({{ {opt_ty} {temp} = {left}; {temp}.has ? {temp}.value : ({fallback}); }})"
                        ));
                    }
                    // n01：可空列表的回退值要落成载荷列表（`[]` 还要按载荷
                    // 容器换壳）。不能像标量那样强转成 `hi_int`——那是编译错误。
                    if opt_ty == "hi_opt_ilist" || opt_ty == "hi_opt_slist" || opt_ty == "hi_opt_map" {
                        // P2：右侧 null 不能当载荷落（C 这里本来会走到旧的「只支持标量
                        // 可空」文案）；与 LLVM 共用一条明确的「本轮不支持」诊断。
                        if matches!(right_ir, Value::Literal(Literal::Null)) {
                            let message = if opt_ty == "hi_opt_map" {
                                OPTIONAL_MAP_COALESCE_NULL_MESSAGE
                            } else {
                                OPTIONAL_LIST_COALESCE_NULL_MESSAGE
                            };
                            return Err(message.to_string());
                        }
                        let payload = Self::optional_payload(&opt_ty).unwrap();
                        let fallback = self.coerce_to_ctype(payload, Some(right_ir), right)?;
                        return Ok(format!(
                            "({{ {opt_ty} {temp} = {left}; {temp}.has ? {temp}.value : ({fallback}); }})"
                        ));
                    }
                    // 回退值的类型跟着载荷走（与 `cbackend` 的 `??` 分支同一张表）。
                    let fallback_cast = match opt_ty.as_str() {
                        "hi_opt_str" => "const char*",
                        "hi_opt_float" => "hi_float",
                        // Boolean 的载荷在 C 里是 int（不是 hi_int）。
                        "hi_opt_bool" => "int",
                        _ if matches!(self.value_ctype_opt(right_ir), Some(ty) if ty == "hi_float") => {
                            "hi_float"
                        }
                        _ => "hi_int",
                    };
                    return Ok(format!(
                        "({{ {opt_ty} {temp} = {left}; {temp}.has ? {temp}.value : ({fallback_cast})({right}); }})"
                    ));
                }
                // 幂运算走 libm：`2 ** 10` → `((hi_int)pow((double)2, (double)10))`（旧路径同形）。
                if *op == BinOp::Pow {
                    return Ok(format!("((hi_int)pow((double){left}, (double){right}))"));
                }
                // 取模与整除都要插除零检查：`x % 2` / `7 / 2` → `(hi_check_div(2), ...)`。
                // 旧路径对两种都插，不只是取模。
                if matches!(op, BinOp::Mod | BinOp::Div) {
                    let symbol = if *op == BinOp::Mod { "%" } else { "/" };
                    return Ok(format!("(hi_check_div({right}), {left} {symbol} {right})"));
                }
                Ok(format!("({left} {symbol} {right})"))
            }
            Value::Unary { op, operand, .. } => {
                let operand = self.emit_value(operand)?;
                let code = match op {
                    UnOp::Neg => format!("(-{operand})"),
                    UnOp::Pos => format!("(+{operand})"),
                    UnOp::Not => format!("(!{operand})"),
                };
                Ok(code)
            }
            Value::Call { callee, recv, args, origin } => {
                self.emit_call(callee, recv.as_deref(), args, origin)
            }
            Value::Load(place) => self.emit_place(place),
            // 读字段 `p.x`：与 Load(Place::Field) 等价，语法上 Value::Field 直接承载位置。
            Value::Field(place) => self.emit_place(place),
            // 值位置的下标读（`xs[0]`）：与 Load(Place::Index) 等价。
            Value::Index(place) => self.emit_place(place),
            // `comptime { ... }`：静态缓存槽 + 首次求值（0026）。
            //
            // 槽发在**文件作用域**（ADR 0036 D1），语句表达式里只有「判定 + 赋值 + 读」：
            //
            // ```c
            // static int hi_ctdone_1;     /* 零初始化即「还没求值过」 */
            // static hi_int hi_ctval_1;
            //
            // ({ if (!hi_ctdone_1) {  hi_ctval_1 = <value>; hi_ctdone_1 = 1; }
            //    hi_ctval_1; })
            // ```
            //
            // **不能写成语句表达式里的 `static`**：C 里那是「每个出现位置一个对象」，
            // 宏展开出的两个副本各得一份缓存，副作用跑两次——那就是 C 印 1 / 2
            // 而解释器印 1 / 1 的根因。详见 `finish` 里发这两行的那一段。
            //
            // 注意 `if` 花括号后面有**两个空格**（旧路径拼串留下的），照搬。
            Value::Comptime {
                cache_id,
                prelude,
                value,
                ..
            } => {
                let mut body = String::new();
                // 前导语句是**纯副作用**：照原样落成语句，块的值只由 `value` 决定。
                //
                // 以前这里把「前导末位的赋值」**当成**块的值（`hi_ctval_N = (runs = …)`），
                // 因为旧下降侧把末位赋值的右值另存了一份当尾值，生成侧无法区分两者。
                // 现在下降侧把末位赋值整条提升成 `Value::Assign`（见 lower 的 comptime
                // 分支），前导里剩下的赋值就都是**副作用**——再拿它当值会把
                // `comptime { runs = runs + 1; runs * 40 + 2 }` 算成 1（2026-11-28 实测）。
                for stmt in prelude {
                    match stmt {
                        // 表达式语句：求值即可。
                        Stmt::Expr(expr) => {
                            let code = self.emit_value(expr)?;
                            body.push_str(&format!("{code};"));
                        }
                        // 普通赋值：`runs = runs + 1` 这种前导副作用（0026 明确允许）。
                        Stmt::Assign {
                            target: Place::Slot(assign_slot),
                            op: None,
                            value: assign_value,
                            ..
                        } => {
                            let name = self.slot_name(*assign_slot, &Mir::default())?;
                            let code = self.emit_value(assign_value)?;
                            body.push_str(&format!("({name} = {code});"));
                        }
                        other => {
                            return Err(format!(
                                "comptime 的前导语句里出现了意外形态：{other:?}"
                            ))
                        }
                    }
                }
                let done = format!("hi_ctdone_{cache_id}");
                let slot = format!("hi_ctval_{cache_id}");
                // 值表达式外层再包一层括号——旧路径 `hi_ctval_N = ((3 * 4))` 是双括号。
                let inner = self.emit_value(value)?;
                let value_code = format!("({inner})");
                // **槽必须按值的真实 C 类型定型**，不能写死 `hi_int`（ADR 0036 §3.3 第一条）：
                // `comptime { 1.5 + 1.7 }` 会被截成 `3` 再印成 `3.0`（静默错值），
                // `comptime { "a" + "b" }` 则是「pointer to integer」编不过。
                let slot_ty = self.comptime_slot_ctype(value)?;
                // 槽本身**不在这里声明**：登记进 `comptime_slots`，由 `finish` 发成
                // 文件作用域 `static`（ADR 0036 D1）。语句表达式里只留「首次判定 +
                // 赋值 + 读」——两个宏副本于是共用同一个对象，副作用只发生一次。
                self.record_comptime_slot(*cache_id, &slot_ty)?;
                Ok(format!(
                    "({{ if (!{done}) {{  {body}{slot} = {value_code}; {done} = 1; }} {slot}; }})"
                ))
            }
            // `quote { ... }` 的产物是**块内**的源码文本（0026），C 里就是字符串字面量。
            // `text` 是含 `quote { … }` 外壳的源码切片，要剥掉外壳与两侧空白。
            Value::Quote { text, .. } => {
                let inner = text
                    .trim()
                    .trim_start_matches("quote")
                    .trim()
                    .trim_start_matches('{')
                    .trim_end_matches('}')
                    .trim();
                Ok(format!("\"{}\"", Self::escape_c(inner)))
            }
            // 闭包值有两种表示（见 `capturing_closures` 字段）：
            //
            // | 模块 | 表示 |
            // |---|---|
            // | 无捕获 | 函数名（0023：lambda 落成 C 函数），与旧直译产物同形 |
            // | 有捕获 | `{ fn, env }` 二元值，**在构造点**复制环境（D1 / D4 / D6） |
            //
            // 名字一律走 `closure_rank`（F-4：定义与调用只有一个口径）。
            Value::Closure { id, captured, .. } => {
                let rank = self.closure_rank(id.0)?;
                if !self.capturing_closures {
                    return Ok(format!("hi_lam_{rank}"));
                }
                self.emit_closure_value(rank, captured)
            }
            // Map 字面量：静态键数组 + hi_vals + 逐项赋值 + hi_map 聚合（旧路径同形）。
            Value::Map { entries, .. } => self.emit_map(entries),
            // union 变体：C 里就是枚举常量名。登记后由 finish 统一发 enum。
            Value::VariantValue(name) => {
                if !self.variants.contains(name) {
                    self.variants.push(name.clone());
                }
                Ok(name.clone())
            }
            // 表达式位置的 `if`（`let label = if c then a else b`）：GNU 语句表达式 + 输出槽。
            //
            // 与旧路径（`cbackend` 的 `NodeKind::IfExpr` 分支）**同一形状**：
            //
            // ```c
            // ({ <条件里的临时语句>
            //    T hi_tN = <零值>;
            //    if (cond) {
            //      <then 里的临时语句>
            //      hi_tN = then;
            //    }
            //    else {
            //      <else 里的临时语句>
            //      hi_tN = else;
            //    }
            //    hi_tN; })
            // ```
            //
            // 分支里的临时语句必须挪进各自的块：无条件执行等于把没走的那个分支的副作用
            // 也执行一遍。缩进沿用当前块的（旧路径也不在语句表达式里加层）。
            Value::If {
                cond,
                then_value,
                else_value,
                ..
            } => self.emit_if_value(cond, then_value, else_value, None),
            // Sequence：prelude 里的语句先发射，再求 value。
            //
            // prelude 里只可能出现 `?` 传播展开出来的两种语句（临时槽声明 + 提前返回检查），
            // 它们的槽名都在 self.names 里，所以不需要把 mir 传进来。
            Value::Sequence { prelude, value, .. } => {
                for stmt in prelude {
                    match stmt {
                        Stmt::Decl { slot, name, ty, init, .. } => {
                            let code = match init {
                                Some(init) => self.emit_value(init)?,
                                None => "0".to_string(),
                            };
                            self.names.insert(slot.0, name.clone());
                            // 类型判据只有一份：`sequence_decl_ctype`（见该函数的注释）。
                            //
                            // 这里曾经是一张「按初值形态硬编码」的表，末尾是
                            // `_ => "hi_result"` 兜底。记录构造 / 文本列表 / 表达式 if 的
                            // 临时槽全部掉进那条兜底，生成错类型（实测：`R(x: 5) then 1`
                            // → `hi_result $then = (R){ .x = 5 };`、`["a","b"] then 1`
                            // → `hi_ilist $then = hi_slist_from(...);`，C 侧两者都编译不过，
                            // 而 LLVM 腿正常）。2026-11-29 改成「推不出来就报错」。
                            // 名字用 `ctype` 而不是复用 `ty`：下面登记 Map 值类型要
                            // 用**声明注解** `ty`（`&Ty`），复用会让它被这个 C 类型串遮蔽。
                            let ctype = self.sequence_decl_ctype(name, ty, init.as_ref())?;
                            // `? d = Duration.parse(s)?` 的临时槽：声明点就是这里，
                            // 「Ok 载荷是 Duration」必须在这里登记——普通 `Stmt::Decl`
                            // 那条路（`emit_stmt` 的 Decl 分支）登记过，Sequence 的
                            // 前导块不走它。与 `ir_to_llvm::emit_decl` 的同名登记同源
                            // （那边就在 emit_decl 里按 `is_duration_parse_call` 登记）。
                            if let Some(init) = init {
                                if Self::is_duration_parse_call(init) {
                                    self.slot_duration_result.insert(slot.0);
                                }
                                // `?` 的临时槽：`lower_try` 写的是占位名 `Ty::Named("Result")`，
                                // 真实载荷只在初值（被传播的那次调用）的静态类型上。
                                // 登记「Ok 载荷是记录」之后，`t.value` 才会从 `.obj` 解箱
                                // （否则记录会被当成 `hi_int` 读）。只对 `hi_result` 登记：
                                // 别的结果聚合没有 `obj` 字段。
                                if ctype == "hi_result" {
                                    if let Some(init_ty) = self.value_static_ty(init) {
                                        self.note_result_of_ty(*slot, &init_ty);
                                    }
                                }
                            }
                            // 可空目标：初值落成聚合（与普通 `Stmt::Decl` 同一份转换）。
                            let code = self.coerce_to_ctype(&ctype, init.as_ref(), code)?;
                            self.slot_types.insert(slot.0, ctype.clone());
                            self.line(format!("{ctype} {name} = {code};"));
                            // 值语义的登记必须与普通 `Stmt::Decl` **同一份**。
                            //
                            // 这里原先只登记名字与类型，漏了这三条，于是临时槽的
                            // 「当前值承载什么」是空的：`print(({"a": 1} then 1))`
                            // 的 Map V 查不到，值槽打印器退化成 null → 解释器印
                            // `{a: 1}`、C 腿印 `{a: null}`（**静默错值**）；
                            // 同理 `[MapEntry(…)] then …` 会报「无法判断 MapEntry
                            // 列表的值类型 V」。普通声明路径（emit_stmt 的 Decl 分支）
                            // 一直有这三条，Sequence 路径漏抄了。
                            if let Some(init) = init {
                                self.note_value_kind(*slot, init);
                                // 前导块里的 `Stmt::Decl.ty` 与普通声明同源，
                                // 无注解同样是 `Ty::Unknown`。
                                self.note_map_value_from_init(
                                    *slot,
                                    init,
                                    Some(MapVEvidence::Decl(ty)),
                                );
                                self.note_container_value(*slot, init);
                            }
                        }
                        Stmt::PropagateIfErr { result, .. } => {
                            let name = self.emit_place(result)?;
                            let line = self.propagate_if_err_line(result, &name)?;
                            self.line(line);
                        }
                        // 宏展开后的前导块就是**普通语句序列**（`let tmp$lower = 1;`），
                        // 必须能逐条发射——它不是一个受限的小集合。
                        other => self.emit_stmt(other, &Mir::default())?,
                      
                    }
                }
                self.emit_value(value)
            }
            Value::List { items, origin } => self.emit_list(items, origin),
            // 插值有两种生成形态，取决于**位置**：
            // - 值位置（`let s = "...{x}..."`）：format 池表达式，见 emit_interpolation_value；
            // - print 位置：展开成一串 `hi_print_*(...); hi_nl();`，见 emit_interpolation。
            // 旧路径就是这两条不同的发射路径。
            Value::Interpolate { parts, .. } => self.emit_interpolation_value(parts),
            // 值位置的 switch（`let v = switch …`）：落到 GNU 语句表达式。
            //
            // C 没有「表达式级 switch」，而语句表达式里可以有 `if`——先在临时量里装
            // 被匹配值，再逐分支 `if / else if`，命中那一支把值写进结果临时量。
            // 与 `Value::If` 同一条思路，产物形状也一致。
            Value::Match { scrutinee, arms, .. } => self.emit_match_value(scrutinee, arms, None),
            // 赋值表达式：值是**赋进去的值**（eval.rs 的
            // assignment_as_tail_expression_returns_value）。
            Value::Assign { target, value, origin } => {
                self.emit_assign_value(target, value, origin)
            }
            other => Err(format!("ir_to_c 尚未支持值：{other:?}")),
        }
    }

    /// 表达式 if（`if c then a else b`）在**值位置**的发射。
    ///
    /// `target` 是**落位点给的目标 C 类型**（`Stmt::Decl` / `Assign` / `return` /
    /// 实参 / 字段初值都已经持有它）。它是本函数存在的全部理由：
    ///
    /// **分支汇合必须走收口 `coerce_to_ctype`，不能各分支各自裸赋值。**
    /// 传 `None` 时沿用旧行为（按分支形态推类型、原样赋值）——那是"没有落位点"的
    /// 情形（例如 if 出现在一个不要求特定类型的表达式里）。
    ///
    /// 为什么必须有 `target`：`let x: Integer? = if false then 1 else null` 的两支
    /// 分别是 `1`（`hi_int`）与 `null`（旧路径落 `0`）。没有目标时结果临时量被推成
    /// `hi_int`，`else null` 就落成 `0`；随后 `coerce_to_ctype` 拿到这个 `0`
    /// 再包成 `{ 1, 0 }`——**`has` 恒为 1**，`print(x)` 印 0、`x ?? 7` 也因为
    /// "有值"而返回 0。两处静默错值，根因都是汇合处不知道目标。
    ///
    /// 产物形状：
    ///
    /// ```c
    /// ({ <条件里的临时语句>
    ///    T hi_tN = <T 的零值>;
    ///    if (cond) { <then 里的临时语句> hi_tN = <then 落进 T>; }
    ///    else      { <else 里的临时语句> hi_tN = <else 落进 T>; }
    ///    hi_tN; })
    /// ```
    fn emit_if_value(
        &mut self,
        cond: &Value,
        then_value: &Value,
        else_value: &Value,
        target: Option<&str>,
    ) -> Result<String, String> {
        let out_ty = match target {
            Some(target) => target.to_string(),
            None => self
                .infer_value_ctype(else_value)
                .or_else(|| self.infer_value_ctype(then_value))
                .unwrap_or_else(|| "hi_int".to_string()),
        };
        let mut parts: Vec<String> = Vec::new();
        let start = self.lines.len();
        let cond_code = self.emit_value(cond)?;
        parts.extend(self.lines.drain(start..));
        self.temp_seq += 1;
        let out = format!("hi_t{}", self.temp_seq);
        // 零值按**目标**类型取：可空目标是 `(hi_opt_int){ 0, 0 }`（= null），
        // 不是 `0`。它只在"两支都没写进 out"的不可达情形下可见，但写错就是
        // 「类型一致、语义不对」的伪零值。
        let zero = self.default_return(&out_ty);
        parts.push(format!("{out_ty} {out} = {zero};"));
        parts.push(format!("if ({cond_code}) {{"));
        let then_code = self.emit_branch_into(then_value, &out_ty, target.is_some(), &mut parts)?;
        parts.push(format!("{out} = {then_code};"));
        parts.push("}".to_string());
        parts.push("else {".to_string());
        let else_code = self.emit_branch_into(else_value, &out_ty, target.is_some(), &mut parts)?;
        parts.push(format!("{out} = {else_code};"));
        parts.push("}".to_string());
        parts.push(format!("{out};"));
        Ok(format!("({{ {} }})", parts.join("\n")))
    }

    /// 一个 `if` / `switch` 分支值落进汇合处的**目标类型**。
    ///
    /// 两条约束：
    ///
    /// 1. 分支里的临时语句必须留在**本分支的 `{ }` 内**——挪到外面等于把没走的
    ///    那一支的副作用也执行一遍；
    /// 2. 落位必须走 `coerce_to_ctype`（收口）。已经有一个目标时不再先求值一遍：
    ///    分支本身是 `If` / `Match` 时直接把目标**传下去**，汇合点逐层下传，
    ///    最终每个叶子值各自落位——这正是"落位点知道目标"该有的形状。
    fn emit_branch_into(
        &mut self,
        value: &Value,
        target: &str,
        coerce: bool,
        parts: &mut Vec<String>,
    ) -> Result<String, String> {
        if coerce {
            match value {
                Value::If {
                    cond,
                    then_value,
                    else_value,
                    ..
                } => return self.emit_if_value(cond, then_value, else_value, Some(target)),
                Value::Match { scrutinee, arms, .. } => {
                    return self.emit_match_value(scrutinee, arms, Some(target))
                }
                _ => {}
            }
        }
        let start = self.lines.len();
        let code = self.emit_value(value)?;
        parts.extend(self.lines.drain(start..));
        if !coerce {
            return Ok(code);
        }
        self.coerce_to_ctype(target, Some(value), code)
    }

    /// 赋值**表达式**（值位置）：值是赋进去的值。
    ///
    /// 形态与 `Stmt::Assign` 的下标分支同一条思路，但多一个临时量承载结果：
    ///
    /// ```c
    /// ({ <目标位置/右值里的临时语句>
    ///    hi_int hi_tN = <右值>;
    ///    <目标> = hi_tN;
    ///    hi_tN; })
    /// ```
    ///
    /// 右值只求值**一次**（先落临时量再写回），所以目标与右值里即使有副作用也不会重跑。
    /// 下标表达式同样先落一次临时量：`xs[i]` 的 `i` 不能因为「写」与「取值」被算两遍
    /// （与 `Stmt::Assign` 的下标分支同一形状）。
    ///
    /// 为什么不在 `lower` 里折成「赋值语句 + 读回」：那样会丢掉「表达式位置」这个约束
    /// ——实参位置、链式 `p = q = 3`、分支尾值都得靠它；读回还会让下标 / 字段再求值一次。
    fn emit_assign_value(
        &mut self,
        target: &Place,
        value: &Value,
        origin: &crate::ir::Origin,
    ) -> Result<String, String> {
        // 这些临时语句（目标 / 下标 / 右值里的副作用）必须一起进语句表达式，
        // 不能留在外层：它们属于这个表达式，挪出去会改变求值顺序与作用域。
        let start = self.lines.len();
        // 捕获槽不能重新绑定（0035 §1.4）：与 `Stmt::Assign` 同一句运行时错误。
        // 只能在**走到这个表达式**时才触发——生成期报错会把从未执行的分支也判死。
        let captured = match target {
            Place::Slot(slot) => self.captured_now.contains(&slot.0).then(|| {
                let line = self.line_of_origin(origin).unwrap_or(0);
                let shown = self.names.get(&slot.0).cloned().unwrap_or_default();
                (line, shown)
            }),
            _ => None,
        };
        // 类型：赋值表达式的值就是写进去的值，所以取**目标位置**的 C 类型；
        // 位置类型查不到时才按右值形态推（与 `value_ctype_opt` 的兜底顺序一致）。
        let ctype = self
            .place_ctype(target)
            .or_else(|| self.value_ctype_opt(value))
            .unwrap_or_else(|| "hi_int".to_string());
        if let Some((line, shown)) = captured {
            let zero = self.default_return(&ctype);
            return Ok(format!(
                "({{ hi_runtime_error({line}, \"闭包不能修改外层绑定 {shown}；要共享状态请用 Cell\"); {zero}; }})"
            ));
        }
        let mut parts: Vec<String> = Vec::new();
        let out = self.fresh_temp();
        match target {
            // 下标：基座与下标表达式各求值一次，进临时量后再写。
            Place::Index(base, index) => {
                // 值槽列表的元素 V：与下标读同一个判据（`vlist_element_ctype_of`），
                // **要在 `emit_place` 把 base 换成代码串之前**算。
               let vlist_element = self.vlist_element_ctype_of(base);
                // `hi_rlist` 的元素类型（记录名 / `hi_map` / 嵌套容器）：元素写回要按它
                // 装箱，判据与 `emit_list` 的 Records / Maps / Lists 三条路径同一份。
                // **必须在下面 `base` 被换成代码串之前算。**
                let rlist_element = self.index_element_ctype(base);
               let container = self.place_ctype(base);
                let base = self.emit_place(base)?;
                let index_code = self.emit_value(index)?;
                let value_code = self.emit_value(value)?;
                let value_code = self.coerce_to_ctype(&ctype, Some(value), value_code)?;
                parts.extend(self.lines.drain(start..));
                let index = self.fresh_temp();
                parts.push(format!("hi_int {index} = {index_code};"));
                // 值槽列表：元素是 `hi_val`，写进去要先装箱（与 `box_value` / 转换
                // 函数同一套标签规则）。直接写 `xs.items[i] = 10.0` 是
                // `assigning to 'hi_val' from incompatible type 'double'`。
                if container.as_deref() == Some("hi_vlist") {
                    vlist_element.ok_or_else(|| {
                        "ir_to_c 无法确定这个值槽列表（hi_vlist）的元素类型：\
                         `List<Number>` / `List<Boolean>` 的 V 只登记在声明处，\
                         请给该容器写上元素类型标注"
                            .to_string()
                    })?;
                    // 标签按**写入值**的真实形态打（同 `Stmt::Assign` 的下标分支）：
                    // 照容器 V 包成 Float 会把整数 10 印成 10.0。
                    let written = self.value_ctype(value)?;
                    let boxed = self.box_value(&written, &format!("({ctype})({value_code})"))?;
                    parts.push(format!("{ctype} {out} = {value_code};"));
                    parts.push(format!("{base}.items[{index}] = {boxed};"));
                } else if container.as_deref() == Some("hi_rlist") {
                    // 记录 / Map / 嵌套列表容器：`hi_rlist.items` 是 `void **`，元素在
                    // 里面是**指向堆上副本的指针**（见 `emit_list` 的 Records / Maps /
                    // Lists 三条装箱路径）。直接写 `items[i] = <聚合值>` 是非法 C：
                    // `assigning to 'void *' from incompatible type 'hi_ilist'`（P0-4）。
                    let element = rlist_element.ok_or_else(|| {
                        "ir_to_c 无法确定这个记录列表的元素类型（只登记在声明处）".to_string()
                    })?;
                    parts.push(format!("{ctype} {out} = {value_code};"));
                    if element == "hi_json*" {
                        // Json 句柄**不装箱**（与 `ListKind::Jsons` 同一条：句柄本身就是元素）。
                        parts.push(format!("{base}.items[{index}] = (void *)({out});"));
                    } else {
                        parts.push(format!(
                            "{base}.items[{index}] = hi_record_box(sizeof({ctype}), &{out});"
                        ));
                    }
               } else {
                   parts.push(format!("{ctype} {out} = {value_code};"));
                   parts.push(format!("{base}.items[{index}] = {out};"));
               }
            }
            // 槽 / 字段 / 解引用：位置本身就是左值，直接写。
            Place::Slot(_) | Place::Field(..) | Place::Deref(_) => {
                let place = self.emit_place(target)?;
                let value_code = self.emit_value(value)?;
                let value_code = self.coerce_to_ctype(&ctype, Some(value), value_code)?;
                parts.extend(self.lines.drain(start..));
                parts.push(format!("{ctype} {out} = {value_code};"));
                parts.push(format!("{place} = {out};"));
            }
        }
        parts.push(format!("{out};"));
        // 槽的值语义跟着写入值走（打印 / 插值按**当前**值选 hi_print_*）。
        if let Place::Slot(slot) = target {
            self.note_value_kind(*slot, value);
            self.note_container_value(*slot, value);
        }
        Ok(format!("({{ {} }})", parts.join("\n")))
    }

    fn emit_call(
        &mut self,
        callee: &Callee,
        recv: Option<&Value>,
        args: &[crate::ir::Arg],
        origin: &crate::ir::Origin,
    ) -> Result<String, String> {
        // 方法调用：按**接收者的 C 类型**分派（旧路径同口径，见 cbackend.rs 的
        // `let receiver_ty = self.expr_ctype(receiver);`）。
        if let Callee::Method(name) = callee {
            let receiver = recv
                .as_ref()
                .ok_or_else(|| format!("方法 `{name}` 缺少接收者"))?;
            // 调用点写的成员名参与首字母大小写折叠（0004）：`(-7).abs()` 与
            // `(-7).Abs()` 是同一个方法。查表 / 分派一律用**规范键**，
            // 而产物里的函数名仍用**声明处**的写法（`hi_cls_Counter_GetName`）。
            // 旧路径同口径：cbackend 在成员调用入口就把名字过一遍
            // `overload::canonical_fn_name`（见那里的 `folded_method`）。
            let folded = crate::overload::canonical_fn_name(name);
            let name = &folded;
            // `Iter.repeat(v).take(n)` 必须在**求值接收者之前**拦截：
            // `Iter.repeat` 是无限源，单独求值会产出一条无意义的临时量
            // （旧路径根本没有那条）。整条改写成 `hi_list_repeat(v, n)`。
            if name == "take" {
                if let Value::Call {
                    callee: Callee::Builtin { owner, name: builtin },
                    args: repeat_args,
                    ..
                } = receiver
                {
                    if owner == "Iter" && builtin == "repeat" {
                        let seed = match repeat_args.first() {
                            Some(arg) => self.emit_value(&arg.value)?,
                            None => return Err("Iter.repeat 缺少种子值".to_string()),
                        };
                        let count = match args.first() {
                            Some(arg) => self.emit_value(&arg.value)?,
                            None => "0".to_string(),
                        };
                        return Ok(format!("hi_list_repeat({seed}, {count})"));
                    }
                }
            }
            let receiver_ty = self.value_ctype(receiver)?;
            // 只有**要用接收者字段**（`.len` / `.items`）的方法才需要先落临时量：
            // 否则 `f(...).len` 会在这条表达式里重复求值，产物也与旧路径不同形。
            // `split` 之类直接用接收者本身的，不需要。
            // 值槽列表（hi_vlist）的方法同样要取 .len / .items：内联接收者
            // （[1.5, 2.5].sum()）必须先落临时量，否则拼出 ({…}).len 不合法。
            let needs_fields = matches!(
                receiver_ty.as_str(),
                "hi_slist" | "hi_ilist" | "hi_vlist"
            );
            let value = if !needs_fields || matches!(receiver, Value::Load(Place::Slot(_))) {
                self.emit_value(receiver)?
            } else {
                let inner = self.emit_value(receiver)?;
                self.temp_seq += 1;
                let temp = format!("hi_t{}", self.temp_seq);
                self.line(format!("{receiver_ty} {temp} = {inner};"));
                temp
            };
            let mut rendered = Vec::new();
            for arg in args {
                // 高阶方法的 lambda 实参**不能**传闭包值本身：运行时的回调类型
                // （`hi_int (*)(hi_int)`）没有环境形参，捕获模块里要换成转发包装。
                // 实参既可能是 lambda 字面量，也可能是**读一个闭包槽**
                // （`let f = (x) => …` 之后 `map(f)`）——两者走同一条解析，
                // 否则前一种能过、后一种会拼出不存在的 C 名字。
                if let Some(code) = self.closure_callback_code(&arg.value)? {
                    rendered.push(code);
                    continue;
                }
                rendered.push(self.emit_value(&arg.value)?);
            }
            let arg0 = rendered.first().cloned().unwrap_or_default();
            let arg1 = rendered.get(1).cloned().unwrap_or_default();
            // 行号：标量实例方法里的 `lcm` / `pow` / `clamp` 要走带行号的运行时入口
            // 报错（与内建调用同一个取法：实参的 origin → 行号）。
            let line = args
                .first()
                .and_then(|arg| self.line_of_origin(&arg.origin))
                .unwrap_or(0);
            // 调用点自身的行号：无实参的方法（sum / mean / sorted）靠它定位
            // 运行期错误。取实参 origin 的那条在 args 为空时只能给 0，
            // 与解释器 stderr 的「行号: 消息」对不上。
            let call_line = self.line_of_origin(origin).unwrap_or(0);
            // 类方法：`c.area()` → `hi_cls_Circle_area(c)`。
            if let Some((_, method)) = self.class_methods.iter().enumerate().find(|(_, method)| {
                let expected_ty = if method.is_class {
                    format!("hi_cls_{}", method.owner)
                } else {
                    method.owner.clone()
                };
                // 声明名与调用名都可能写在任一侧，按折叠后的规范键比对。
                crate::overload::same_fn_name(&method.name, name) && expected_ty == receiver_ty
            }) {
                let prefix = if method.is_class { "hi_cls" } else { "hi_ext" };
                let fn_name = format!("{prefix}_{}_{}", method.owner, method.name);
                // 形参目标类型先取出来：`coerce_to_ctype` 现在要 `&mut self`
                //（可空来源要按可选形态重新求值），不能一边借着 `method.params`。
                let param_targets: Vec<String> = method
                    .params
                    .iter()
                    .map(|(_, target)| target.clone())
                    .collect();
                let mut parts = vec![value];
                // 可空形参：与用户函数调用点同一份落位（`coerce_to_ctype`）。
                for (index, code) in rendered.iter().enumerate() {
                    let code = match (param_targets.get(index), args.get(index)) {
                        (Some(target), Some(arg)) => {
                            self.coerce_to_ctype(target, Some(&arg.value), code.clone())?
                        }
                        _ => code.clone(),
                    };
                    parts.push(code);
                }
                return Ok(format!("{fn_name}({})", parts.join(", ")));
            }
            let produced = match (receiver_ty.as_str(), name.as_str()) {
                // 字符串 → 字符串列表
                ("const char*", "split") => format!("hi_str_split_fields({value}, {arg0})"),
                // `.count(.inGrapheme)` / `.count(.inByte)`（text.md：按单位计数）。
                // 实参是 DotName，在 IR 里是 `Literal::Text("inGrapheme")`，这里剥掉引号与点号比对。
                // **grapheme 按码点计**——与解释器同一口径（它写明这是近似、无 unicode 依赖）。
                ("const char*", "count") => {
                    let unit = arg0.trim_matches('"').trim_start_matches('.');
                    match unit {
                        // 无实参时解释器默认 inGrapheme
                        "" | "inGrapheme" => format!("hi_str_count_grapheme({value})"),
                        "inByte" => format!("hi_str_count_byte({value})"),
                        other => return Err(format!("ir_to_c 尚未支持 `.count(.{other})`")),
                    }
                }
                ("const char*", "grapheme") => {
                    format!("hi_str_grapheme({value}, {arg0})")
                }
                // `.trim()`：去首尾空白（`text.md` 已登记，运行时同一码点集合）。
                ("const char*", "trim") => format!("hi_str_trim({value})"),
                // `.replace(old, new)`：字面替换全部出现（不是正则，见 text.md）。
                // 实参缺一个时**明确报错**：直接拼出来的是 `hi_str_replace(a, b, )`，
                // clang 只会说「expected expression」，离根因很远。
                ("const char*", "replace") => {
                    if args.len() < 2 {
                        return Err("replace 需要两个文本实参（old, new）".to_string());
                    }
                    format!("hi_str_replace({value}, {arg0}, {arg1})")
                }
                // `.startsWith(p)` / `.endsWith(p)` / `.contains(p)`：字面前缀 / 后缀 /
                // 子串（`text.md:23-25`）。返回语言层 Boolean → C 的 `int`
                // （共享表按文档的 `Boolean` 已经给出 `int`，这里只补发码）。
                // 缺实参时**明确报错**：直接拼出来的是 `hi_str_starts_with(a, )`，
                // clang 只会说「expected expression」，离根因很远（与 replace 同一条约定）。
                ("const char*", method @ ("startsWith" | "endsWith" | "contains")) => {
                    if args.is_empty() {
                        return Err(format!("{method} 需要字符串参数"));
                    }
                    let function = match method {
                        "startsWith" => "hi_str_starts_with",
                        "endsWith" => "hi_str_ends_with",
                        _ => "hi_str_contains",
                    };
                    format!("{function}({value}, {arg0})")
                }
                // `.indexOf(p)`（`text.md:26`）：返回 `Integer?`——**可空整数**，
                // 找不到是 `null`，绝不是 -1 哨兵。落 `hi_opt_int`（判型见
                // `method_return` 的手写条目：文档的 `Integer?` 共享表答 None）。
                ("const char*", "indexOf") => {
                    if args.is_empty() {
                        return Err("indexOf 需要字符串参数".to_string());
                    }
                    format!("hi_str_index_of({value}, {arg0})")
                }
                // `.slice(from, to)`（`text.md:17`）：**grapheme 下标、左闭右开**，
                // 不是字节下标。省略 `to` 切到末尾：用 has_to 标志告诉运行时，
                // 不能拿 -1 当哨兵（显式 -1 在解释器里给空串）。
                ("const char*", "slice") => {
                    let has_to = args.len() >= 2;
                    let from = if args.is_empty() { "0".to_string() } else { arg0.clone() };
                    let to = if has_to { arg1 } else { "0".to_string() };
                    format!(
                        "hi_str_slice({value}, {from}, {to}, {})",
                        if has_to { 1 } else { 0 }
                    )
                }
                // `.padStart(n, fill)` / `.padEnd(n, fill)`（`text.md:27-28`）：
                // `fill` 的缺省值是空格（文档写 `fill: String = " "`）——
                // 实参缺省时由这里补上文本常量，运行时不替调用方猜缺省。
                ("const char*", "padStart") => {
                    let width = if args.is_empty() { "0".to_string() } else { arg0.clone() };
                    let fill = if args.len() >= 2 { arg1 } else { "\" \"".to_string() };
                    format!("hi_str_pad_start({value}, {width}, {fill})")
                }
                ("const char*", "padEnd") => {
                    let width = if args.is_empty() { "0".to_string() } else { arg0.clone() };
                    let fill = if args.len() >= 2 { arg1 } else { "\" \"".to_string() };
                    format!("hi_str_pad_end({value}, {width}, {fill})")
                }
                // `hi_ilist` 的 `.to(.list)`：迭代管道的结果本来就是列表，恒等。
                ("hi_ilist", "to") => value.clone(),
                // 文本**没有** `.isEmpty`：`text.md` 没有登记（`isEmpty` 只挂在
                // List / Map 的 `Countable` 契约上）。这句要在「尚未支持该方法」的
                // 泛化报错之前说清楚：「语言没定义」与「后端没做」不是一回事。
                ("const char*", "isEmpty") => {
                    return Err(crate::check::TEXT_ISEMPTY_MESSAGE.to_string())
                }
                // 错误载荷取值：`Err(e)` 绑定的 `e` 在 C 里就是 `const char*`，
                // `e.message()` 是**恒等取值**（旧路径与 LLVM 侧同一条语义）。
                ("const char*", "message") => value.clone(),
                // ---- Bytes（ADR 0044 P0 的最小方法集）----
                //
                // 与解释器 `eval::call_builtin` 的 Bytes 分支逐个对应：语义只写一遍，
                // 这里的字符串只是「同一语义的 C 入口」。hex / base64 / toList 明确报
                // 未实现——不许静默退化成 `List<Integer>`。
                ("const char*", "bytes") => format!("hi_bytes_from_text({value})"),
                ("hi_bytes", "isEmpty") => format!("(({value}).len == 0)"),
                ("hi_bytes", "get") => {
                    if args.is_empty() {
                        return Err("get 需要整数下标".to_string());
                    }
                    format!("hi_bytes_get_opt({value}, {arg0})")
                }
                // `b.slice(from, to)`：与 `hi_str_slice` 同一条 ABI（has_to 标志决定
                // 「省略 to 切到末尾」还是「显式 to」），越界钳制、from > to 得空。
                ("hi_bytes", "slice") => {
                    let has_to = args.len() >= 2;
                    let from = if args.is_empty() { "0".to_string() } else { arg0.clone() };
                    let to = if has_to { arg1 } else { "0".to_string() };
                    format!(
                        "hi_bytes_slice({value}, {from}, {to}, {})",
                        if has_to { 1 } else { 0 }
                    )
                }
                ("hi_bytes", "concat") => {
                    if args.is_empty() {
                        return Err("concat 需要 Bytes 实参".to_string());
                    }
                    format!("hi_bytes_concat({value}, {arg0})")
                }
                // `b.clone()`：Bytes 是不可变值，clone 就是**身份复制**（ADR 0044 D1）。
                // 解释器 `eval.rs` 的 `"clone" => Ok(Some(receiver.clone()))` 同一条语义；
                // 缺这一支时落到末尾的泛化报错「ir_to_c 尚未支持 `hi_bytes` 上的方法 `clone`」。
                ("hi_bytes", "clone") => value.clone(),
                // `b.text()`：严格 UTF-8 解码，非法序列是 `Err(Text)`（ADR 0044 D7）
                ("hi_bytes", "text") => format!("hi_bytes_to_text({value})"),
                // `b.to(.hex)` / `b.to(.base64)`（ADR 0044 D2）：选项名与
                // `Text.to(.upper)` 同一条形态（IR 里是去点号的 `Literal::Text`）。
                // 运行时入口分两种：按值（C 内联，只求值一次接收者）/ 按字段（LLVM）。
                ("hi_bytes", "to") => {
                    let option = arg0.trim_matches('"').trim_start_matches('.');
                    match option {
                        "hex" => format!("hi_bytes_to_hex({value})"),
                        "base64" => format!("hi_bytes_to_base64({value})"),
                        other => {
                            return Err(format!(
                                "Bytes.to 不认识 .{other}（只支持 .hex / .base64）"
                            ))
                        }
                    }
                }
                // 迁移口：`b.toList() -> List<Integer>`（ADR 0044 D2 / D8）。
                ("hi_bytes", "toList") => format!("hi_bytes_to_ilist({value})"),
                // `JsonError`：`e.message()` 是 `e.message` 字段，`e.path` 也是字段。
                // 旧路径同一结论（cbackend 的 `json_errors` 分支）。
                ("hi_json_error", "message") => format!("{value}.message"),
                ("hi_json_error", "path") => format!("{value}.path"),
                // `.to(.upper)` / `.to(.lower)`：实参是 DotName，在 IR 里是
                // `Literal::Text("upper")`（lower 的 DotName 分支），这里剥掉点号比对。
                ("const char*", "to") => {
                    let option = arg0.trim_matches('"').trim_start_matches('.');
                    match option {
                        "upper" => format!("hi_str_upper({value})"),
                        "lower" => format!("hi_str_lower({value})"),
                        // `.to(.list)`：迭代管道的结果本来就是列表，恒等。
                        "list" => value.clone(),
                        other => {
                            return Err(format!("ir_to_c 尚未支持 `.to(.{other})`"))
                        }
                    }
                }
                // Regex 实例方法（置 used_native）。
                ("hi_regex *", "isMatch") => {
                    self.used_native = true;
                    format!("hi_regex_is_match_text({value}, {arg0})")
                }
                ("hi_regex *", "findAll") => {
                    self.used_native = true;
                    format!("hi_regex_find_all_text({value}, {arg0})")
                }
                ("hi_regex *", "replace") => {
                    self.used_native = true;
                    format!("hi_regex_replace_text({value}, {arg0}, {arg1})")
                }
                // Time 实例方法（置 used_time）。
                ("hi_datetime", "add") => {
                    self.used_time = true;
                    format!("hi_time_add({value}, {arg0})")
                }
                ("hi_datetime", "until") => {
                    self.used_time = true;
                    format!("hi_time_until({value}, {arg0})")
                }
                ("hi_datetime", "inZone") => {
                    self.used_time = true;
                    format!("hi_time_in_zone({value}, {arg0})")
                }
                ("hi_datetime", "format") => {
                    self.used_time = true;
                    format!("hi_time_format_pattern({value}, {arg0})")
                }
                ("hi_datetime", "unixMillis") => format!("{value}.unix_millis"),
                // `d.to(.milliseconds)`：选项名 → 单位编号（`time::duration_option_code`
                // 是权威映射，与解释器同一份），向零截断。
                // 实参是 DotName，在 MIR 里是 `Literal::Text("milliseconds")`（可能带引号）。
                ("hi_duration", "to") => {
                    let option = arg0
                        .trim()
                        .trim_matches('"')
                        .trim_start_matches('.');
                    let code = crate::time::duration_option_code(option).ok_or_else(|| {
                        format!(
                            "`.to(.{option})` 不认识（只支持 .milliseconds / .seconds / .minutes / .hours / .days）"
                        )
                    })?;
                    // `hi_duration_to` 是时间前导里的内联函数，要用得带上它。
                    self.used_time = true;
                    format!("hi_duration_to({value}, {code})")
                }
                // Duration 实例方法（纯算术，不置 used_time——旧路径同样不置）。
                ("hi_duration", "toMillis") => value.clone(),
                ("hi_duration", "toSeconds") => format!("((hi_float)({value}) / 1000.0)"),
                ("hi_duration", "toMinutes") => format!("((hi_float)({value}) / 60000.0)"),
                ("hi_duration", "toHours") => format!("((hi_float)({value}) / 3600000.0)"),
                ("hi_duration", "toDays") => format!("((hi_float)({value}) / 86400000.0)"),
                // 时间部件：`{code}` 是 crate::time 的 PART_* 常量。
                ("hi_datetime", "year") => {
                    self.used_time = true;
                    format!("hi_time_part({value}, {})", crate::time::PART_YEAR)
                }
                ("hi_datetime", "month") => {
                    self.used_time = true;
                    format!("hi_time_part({value}, {})", crate::time::PART_MONTH)
                }
                ("hi_datetime", "day") => {
                    self.used_time = true;
                    format!("hi_time_part({value}, {})", crate::time::PART_DAY)
                }
                ("hi_datetime", "hour") => {
                    self.used_time = true;
                    format!("hi_time_part({value}, {})", crate::time::PART_HOUR)
                }
                ("hi_datetime", "minute") => {
                    self.used_time = true;
                    format!("hi_time_part({value}, {})", crate::time::PART_MINUTE)
                }
                ("hi_datetime", "second") => {
                    self.used_time = true;
                    format!("hi_time_part({value}, {})", crate::time::PART_SECOND)
                }
                ("hi_datetime", "weekday") => {
                    self.used_time = true;
                    format!("hi_time_part({value}, {})", crate::time::PART_WEEKDAY)
                }
                // `t.at(zone)`：只换呈现偏移，瞬时不变。实参是**文本表达式**
                // （`"+08:00"` / `"UTC"` / IANA 名）。IANA 名在原生后端明确失败
                // （`hi_time_at` → `rt_time_zone_offset` 给文案后 `exit(1)`），
                // 不静默当成 UTC——见 `time.md` 的「原生后端边界」。
                ("hi_datetime", "at") => {
                    self.used_time = true;
                    format!("hi_time_at({value}, {arg0})")
                }
                // `t.unixMillis()` 是方法形态；`t.unixMillis` / `t.unix` 是**属性**
                // （不带括号），走 `emit_place` 的字段分支，不在这里。
                // `t.toIso(zulu: Boolean = false)`：缺省 `false` 走 `hi_time_iso`
                // （UTC 写 `+00:00`）；给了实参走 `hi_time_iso_mode`，
                // 与 LLVM 侧 `FORMAT_ISO` / `FORMAT_ISO_Z` 的 `select` 同一条判据。
                ("hi_datetime", "toIso") => {
                    self.used_time = true;
                    if args.is_empty() {
                        format!("hi_time_iso({value})")
                    } else {
                        format!("hi_time_iso_mode({value}, {arg0})")
                    }
                }
                // `t.part(.year)`：选项名 → Part 的 ABI 编号（与 `t.year()` 同一个运行时符号）。
                // 实参是 DotName，在 MIR 里是 `Literal::Text("year")`（可能带引号）。
                ("hi_datetime", "part") => {
                    let option = arg0
                        .trim()
                        .trim_matches('"')
                        .trim_start_matches('.');
                    let code = match option {
                        "year" => crate::time::PART_YEAR,
                        "month" => crate::time::PART_MONTH,
                        "day" => crate::time::PART_DAY,
                        "hour" => crate::time::PART_HOUR,
                        "minute" => crate::time::PART_MINUTE,
                        "second" => crate::time::PART_SECOND,
                        "weekday" => crate::time::PART_WEEKDAY,
                        other => {
                            return Err(format!(
                                "`.part(.{other})` 不认识（只支持 .year / .month / .day / .hour / .minute / .second / .weekday）"
                            ))
                        }
                    };
                    self.used_time = true;
                    format!("hi_time_part({value}, {code})")
                }
                // `t.truncate(.day)`：截断到单位边界、**偏移不变**（与 eval.rs 的
                // `truncate` 分支同一条语义）。选项名 → ABI 编号只用
                // `crate::time::truncate_unit_code`（解释器的唯一映射），不在这里
                // 另写一份 match——两份 match 迟早漂移。实参是 DotName，在 MIR 里
                // 是 `Literal::Text("day")`（可能带引号，见 `part` 的同一处理）。
                ("hi_datetime", "truncate") => {
                    let option = arg0.trim().trim_matches('"').trim_start_matches('.');
                    let code = crate::time::truncate_unit_code(option).ok_or_else(|| {
                        format!(
                            "truncate 不认识 .{option}（只支持 .day / .hour / .minute / .second）"
                        )
                    })?;
                    // `hi_time_truncate` 是时间前导里的内联函数，要用得带上它。
                    self.used_time = true;
                    format!("hi_time_truncate({value}, {code})")
                }
                ("hi_datetime", "toDate") => {
                    self.used_time = true;
                    format!("hi_time_date({value})")
                }
                ("hi_datetime", "toTime") => {
                    self.used_time = true;
                    format!("hi_time_time({value})")
                }
                // Map 的方法：与旧路径同形——接收者先落临时量，整个调用是一个语句表达式。
                // 值类型 V 决定装箱 / 拆箱 / `values()` 的列表形态（见 `map_method_code`）。
                (
                    "hi_map",
                    method
                    @ ("keys"
                        | "get"
                        | "has"
                        | "contains"
                        | "isEmpty"
                        | "values"
                        | "entries"
                        | "set"
                        | "remove"
                        | "mapValues"),
                ) => {
                    let holder = self.fresh_temp();
                    let body =
                        self.map_method_code(method, &holder, receiver, args, &arg0, &arg1)?;
                    format!("({{ hi_map {holder} = {value}; {body}; }})")
                }
                // 高阶方法：lambda 在 C 里就是函数名，直接传。
                //
                // 结果表示取决于泛型参数 U（`map -> List<U>`、`fold -> U`），
                // 而运行时只有 U = Integer 的入口——U 不是 Integer 时**明确报错**，
                // 不许静默截断（见 `require_list_u_integer`）。
                ("hi_ilist", "map") => {
                    self.require_list_u_integer("map", None, args.first().map(|a| &a.value), "hi_int")?;
                    format!("hi_list_map_fields({value}.len, {value}.items, {arg0})")
                }
                ("hi_ilist", "filter") => {
                    // `filter` 的判据是 `(T) => Boolean`、结果表示恒等于接收者，
                    // 没有 U 的问题——所以这里不校验（它是唯一天然正确的那个）。
                    format!("hi_list_filter_fields({value}.len, {value}.items, {arg0})")
                }
                // `takeWhile`（`iter.md:19`）：判据与 `filter` 同形（`(T) => Boolean`），
                // 结果表示恒等于接收者，因此没有 U 的问题；区别只在「首个假处即停」。
                ("hi_ilist", "takeWhile") => {
                    format!("hi_list_takewhile_fields({value}.len, {value}.items, {arg0})")
                }
                ("hi_ilist", "fold") => {
                    self.require_list_u_integer(
                        "fold",
                        args.first().map(|a| &a.value),
                        args.get(1).map(|a| &a.value),
                        "hi_int",
                    )?;
                    let arg1 = rendered.get(1).cloned().unwrap_or_default();
                    format!("hi_list_fold_fields({value}.len, {value}.items, {arg0}, {arg1})")
                }
                // Cell 的方法（0030）。
                //
                // `advance(.after)` 的实参是 DotName，在 IR 里是 `Literal::Text("after")`；
                // 缺省步长 1。旧路径按这两种模式分派，不认识就报错。
                ("hi_cell *", "advance") => {
                    let mode = args
                        .first()
                        .and_then(|arg| match &arg.value {
                            Value::Literal(Literal::Text(text)) => Some(text.clone()),
                            _ => None,
                        })
                        .ok_or_else(|| "Cell.advance 需要 .after / .before".to_string())?;
                    let step = if arg1.is_empty() { "1".to_string() } else { arg1.clone() };
                    match mode.as_str() {
                        "after" => format!("hi_cell_after({value}, {step})"),
                        "before" => format!("hi_cell_before({value}, {step})"),
                        other => {
                            return Err(format!("Cell.advance 不认识 .{other}"));
                        }
                    }
                }
                ("hi_cell *", "jump") => {
                    let target = if arg0.is_empty() { "0".to_string() } else { arg0.clone() };
                    format!("hi_cell_jump({value}, {target})")
                }
                // 迭代管道：`iter()` 恒等、`map` / `filter` / `take` / `drop` 各落一步。
                //
                // 旧路径把管道**每一步都落成一个临时量**（`hi_ilist hi_tN = ...`），
                // 所以这里也照做——产物形状必须一致。
                ("hi_ilist", "iter") => value.clone(),
                ("hi_ilist", "map") => {
                    // 迭代管道里的 `map` 与直接调用同一条判据、同一条报错文案。
                    self.require_list_u_integer("map", None, args.first().map(|a| &a.value), "hi_int")?;
                    format!("hi_list_map_fields({value}.len, {value}.items, {arg0})")
                }
                ("hi_ilist", "filter") => {
                    format!("hi_list_filter_fields({value}.len, {value}.items, {arg0})")
                }
                ("hi_ilist", "take") => {
                    format!("hi_list_take_fields({value}.len, {value}.items, {arg0})")
                }
                ("hi_ilist", "drop") => {
                    format!("hi_list_drop_fields({value}.len, {value}.items, {arg0})")
                }
                // `chunk(n) -> Iter<List<Integer>>`（`iter.md:24`）：结果是嵌套列表
                // `hi_illist`（每块一个独立 `hi_ilist`）。C 侧以前只有 for 循环
                // 里的块消费路径，没有可携带的嵌套列表表示。
                ("hi_ilist", "chunk") => {
                    if arg0.is_empty() {
                        return Err("chunk 需要整数".to_string());
                    }
                    // 非整数实参在解释器是**运行期**明确拒绝（"chunk 需要整数"）；
                    // 后端有类型信息，提前到编译期用同一句文案，而不是让 clang
                    // 报一句「指针转整数」——那离根因两跳。
                    if let Some(ty) = self.value_ctype_opt(&args[0].value) {
                        if ty != "hi_int" {
                            return Err("chunk 需要整数".to_string());
                        }
                    }
                    format!("hi_list_chunk_fields({value}.len, {value}.items, {arg0})")
                }
                // `chunk(…).to(.list)`：块列表已经物化，.list 是恒等。
                ("hi_illist", "to") => value.clone(),
                // 整数列表的方法
                ("hi_ilist", "sorted") => {
                    format!("hi_list_sorted_fields({value}.len, {value}.items)")
                }
                ("hi_ilist", "clone") => {
                    format!("hi_list_clone_fields({value}.len, {value}.items)")
                }
                ("hi_ilist", "sum") => {
                    format!("hi_list_sum_fields({value}.len, {value}.items)")
                }
                // ---- `list.md` 的聚合终结子（27 / 30 / 32 / 33 行）----
                // `product` 的幺元是 1（空表为 1），`contains` 按元素相等判定，
                // `min` / `max` 空表给 `null`——它们返回 `T?`，落成可空聚合。
                ("hi_ilist", "product") => {
                    format!("hi_list_product_fields({value}.len, {value}.items)")
                }
                ("hi_ilist", "contains") => {
                    if arg0.is_empty() {
                        return Err("contains 需要一个元素实参".to_string());
                    }
                    format!("hi_list_contains_fields({value}.len, {value}.items, {arg0})")
                }
                ("hi_slist", "contains") => {
                    if arg0.is_empty() {
                        return Err("contains 需要一个元素实参".to_string());
                    }
                    format!("hi_slist_contains_fields({value}.len, {value}.items, {arg0})")
                }
                ("hi_ilist", "min") => format!("hi_list_min_fields({value}.len, {value}.items)"),
                ("hi_ilist", "max") => format!("hi_list_max_fields({value}.len, {value}.items)"),
                ("hi_slist", "min") => format!("hi_slist_min_fields({value}.len, {value}.items)"),
                ("hi_slist", "max") => format!("hi_slist_max_fields({value}.len, {value}.items)"),
                // 数值终结子只接数值列表。解释器是**运行期**拒绝（"product 需要整数列表"
                // / "mean 需要数值列表"）；后端有类型信息，提前到编译期，措辞照抄。
                ("hi_slist", "product") => {
                    return Err("product 需要整数列表".to_string())
                }
                ("hi_slist", "mean") => return Err("mean 需要数值列表".to_string()),
                // ---- `list.md` 的取值 / 切片 / 拼接 / 去重（18 / 23 / 24 / 26 行）----
                // `get` 越界给**可空聚合的无值**（不是崩溃、也不是元素零值）；
                // `slice` 左闭右开、两侧钳制；`distinct` 按首次出现保序。
                ("hi_ilist", "get") => {
                    if arg0.is_empty() {
                        return Err("get 需要整数下标".to_string());
                    }
                    format!("hi_list_get_fields({value}.len, {value}.items, {arg0})")
                }
                ("hi_slist", "get") => {
                    if arg0.is_empty() {
                        return Err("get 需要整数下标".to_string());
                    }
                    format!("hi_slist_get_fields({value}.len, {value}.items, {arg0})")
                }
                // 解释器的 `slice` 对缺省实参有定义（缺 from 按 0、缺 to 按长度），
                // 后端照抄——少给实参是**同样的切片**，不是错误。
                ("hi_ilist", "slice") => {
                    let from = if arg0.is_empty() { "0".to_string() } else { arg0.clone() };
                    let to = if arg1.is_empty() {
                        format!("{value}.len")
                    } else {
                        arg1.clone()
                    };
                    format!("hi_list_slice_fields({value}.len, {value}.items, {from}, {to})")
                }
                ("hi_slist", "slice") => {
                    let from = if arg0.is_empty() { "0".to_string() } else { arg0.clone() };
                    let to = if arg1.is_empty() {
                        format!("{value}.len")
                    } else {
                        arg1.clone()
                    };
                    format!("hi_slist_slice_fields({value}.len, {value}.items, {from}, {to})")
                }
                ("hi_ilist", "concat") | ("hi_slist", "concat") => {
                    if arg0.is_empty() {
                        return Err("concat 需要列表".to_string());
                    }
                    // 实参必须是**同一种列表**：类型对不上时明确报出来，而不是让
                    // clang 在结构体赋值处报一句离根因两跳的 incompatible type。
                    if let Some(other_ty) = self.value_ctype_opt(&args[0].value) {
                        if other_ty != receiver_ty {
                            return Err(format!(
                                "concat 需要同类型的列表（接收者是 {receiver_ty}，实参是 {other_ty}）"
                            ));
                        }
                    }
                    // 实参只求值一次：先落临时量再取字段。
                    let holder = self.fresh_temp();
                    let function = if receiver_ty == "hi_ilist" {
                        "hi_list_concat_fields"
                    } else {
                        "hi_slist_concat_fields"
                    };
                    format!(
                        "({{ {receiver_ty} {holder} = {arg0}; {function}({value}.len, {value}.items, {holder}.len, {holder}.items); }})"
                    )
                }
                ("hi_ilist", "distinct") => {
                    format!("hi_list_distinct_fields({value}.len, {value}.items)")
                }
                ("hi_slist", "distinct") => {
                    format!("hi_slist_distinct_fields({value}.len, {value}.items)")
                }
                // mean -> Number?：空表给 null，非空给浮点平均。可空浮点落成
                // hi_opt_float——打印器是 9d4aaf7 加的那个，不是把平均值塞回
                // hi_float 再自己判空。
                ("hi_ilist", "mean") => {
                    format!("hi_list_mean_fields({value}.len, {value}.items)")
                }
                // `Countable`：`list.md:17` 登记 `xs.isEmpty() -> Boolean`（带括号）。
                // 两种列表的布局都是 `{ len, items }`，判空只看 `len`——元素类型无关。
                // 返回类型不用在这里记：判型走 `method_return` → `shared_method_c_type`
                // （`docs/stdlib` 的签名，`List.isEmpty -> Boolean` → `int`），
                // 所以这里只补发码，不另立一张表。
                ("hi_ilist", "isEmpty") | ("hi_slist", "isEmpty") => {
                    format!("({value}.len == 0)")
                }
                ("hi_ilist", "join") => {
                    format!("hi_list_join_fields({value}.len, {value}.items, {arg0})")
                }
                // ---- 值槽列表（List<Number> / List<Boolean>，hi_vlist）----
                //
                // 元素是带 kind 标签的 hi_val，所以入口全部落在运行时的
                // hi_vlist_* 上（见 cbackend_runtime.c）：搬运型共用同一份
                // 「字节搬运 + 比较器」骨架，归约型按 kind 取数。
                // 归约入口带 call_line：非数值元素（Boolean / Text）在解释器是
                // **运行期**拒绝，后端照抄同一句文案与行号（明确报错，不是静默错值）。
                ("hi_vlist", "iter") | ("hi_vlist", "to") => value.clone(),
                ("hi_vlist", "clone") => {
                    format!("hi_vlist_clone_fields({value}.len, {value}.items)")
                }
                ("hi_vlist", "slice") => {
                    let from = if arg0.is_empty() { "0".to_string() } else { arg0.clone() };
                    let to = if arg1.is_empty() {
                        format!("{value}.len")
                    } else {
                        arg1.clone()
                    };
                    format!("hi_vlist_slice_fields({value}.len, {value}.items, {from}, {to})")
                }
                ("hi_vlist", "concat") => {
                    if arg0.is_empty() {
                        return Err("concat 需要列表".to_string());
                    }
                    if let Some(other_ty) = self.value_ctype_opt(&args[0].value) {
                        if other_ty != "hi_vlist" {
                            return Err(format!(
                                "concat 需要同类型的列表（接收者是 hi_vlist，实参是 {other_ty}）"
                            ));
                        }
                    }
                    let holder = self.fresh_temp();
                    format!(
                        "({{ hi_vlist {holder} = {arg0}; hi_vlist_concat_fields({value}.len, {value}.items, {holder}.len, {holder}.items); }})"
                    )
                }
                ("hi_vlist", "distinct") => {
                    format!("hi_vlist_distinct_fields({value}.len, {value}.items)")
                }
                ("hi_vlist", "sorted") => {
                    format!("hi_vlist_sorted_fields({value}.len, {value}.items, {call_line})")
                }
                ("hi_vlist", "contains") => {
                    if arg0.is_empty() {
                        return Err("contains 需要一个元素实参".to_string());
                    }
                    // 相等按**运行时 kind**：Int(1) 与 Float(1.0) 不相等，
                    // 与解释器的 Value 相等同一条判据（见 hi_val_slot_equal）。
                    // 元素标签按值的真实类型打（box_value 与字面量共用一份规则）。
                    let needle_ty = self.value_ctype(&args[0].value)?;
                    let boxed = self.box_value(&needle_ty, &arg0)?;
                    let holder = self.fresh_temp();
                    format!(
                        "({{ hi_val {holder} = {boxed}; hi_vlist_contains_fields({value}.len, {value}.items, &{holder}); }})"
                    )
                }
                ("hi_vlist", "get") => {
                    if arg0.is_empty() {
                        return Err("get 需要整数下标".to_string());
                    }
                    format!("hi_vlist_get_fields({value}.len, {value}.items, {arg0})")
                }
                ("hi_vlist", "sum") => {
                    format!("hi_vlist_sum_fields({value}.len, {value}.items, {call_line})")
                }
                ("hi_vlist", "product") => {
                    format!("hi_vlist_product_fields({value}.len, {value}.items, {call_line})")
                }
                ("hi_vlist", "min") => {
                    format!("hi_vlist_min_fields({value}.len, {value}.items, {call_line})")
                }
                ("hi_vlist", "max") => {
                    format!("hi_vlist_max_fields({value}.len, {value}.items, {call_line})")
                }
                ("hi_vlist", "mean") => {
                    format!("hi_vlist_mean_fields({value}.len, {value}.items, {call_line})")
                }
                ("hi_vlist", "join") => {
                    // 分隔符缺省与 ilist 同口径（", "）。
                    let sep = if arg0.is_empty() { "\", \"".to_string() } else { arg0.clone() };
                    format!("hi_vlist_join_fields({value}.len, {value}.items, {sep})")
                }
                ("hi_vlist", "isEmpty") => format!("({value}.len == 0)"),
                // Json 的 `Countable`（`json.md:40`：「与 `isEmpty()` 同属 `Countable`，
                // 非容器为 `0`」）。判据与解释器 `eval.rs:5673` 逐字同源：
                // `Json.length(tree) == 0`——**标量也算「空」**（`Json.of(3).isEmpty()`
                // 解释器给 `true`，因为标量的 length 是 0）。别按「空对象 / 空数组」
                // 另立一套语义，那就是三路分裂。
                //
                // 基数用 `is_json_ctype` 判而不是写死 `"hi_json *"`：声明侧是带空格的
                // `hi_json *`（`stdlib_named_ctype`），而产物里两种写法都出现过。
                (ty, "isEmpty") if is_json_ctype(ty) => {
                    self.used_native = true;
                    format!("(hi_json_length_value({value}) == 0)")
                }
                // `j.at(path: String) -> Json?`（`json.md`）：RFC 6901 指针，
                // 命中给**该节点的新句柄**，缺席给空指针。
                //
                // 缺席为什么落成空指针而不是新聚合：`rt_json_at` 的返回契约本来就是
                // 「没命中 → NULL」（`henosis-rt/src/lib.rs:683`），`hi_json_at_text`
                // 已经是它的薄封装；而 `Json.Constants.Null` 是**真实节点**（非空指针）。
                // 两者因此天然可分，与解释器 `Value::Null` / `Value::Json(Json::Null)`
                // 两种值一一对应，不需要把可空信息合并掉。
                (ty, "at") if is_json_ctype(ty) => {
                    if arg0.is_empty() {
                        return Err("at 需要字符串路径".to_string());
                    }
                    self.used_native = true;
                    format!("hi_json_at_text({value}, {arg0})")
                }
                // 字符串列表的方法
                ("hi_slist", "sorted") => {
                    format!("hi_slist_sorted_fields({value}.len, {value}.items)")
                }
                ("hi_slist", "clone") => {
                    format!("hi_slist_clone_fields({value}.len, {value}.items)")
                }
                ("hi_slist", "join") => {
                    format!("hi_slist_join_fields({value}.len, {value}.items, {arg0})")
                }
                // 标量实例方法（`(-7).abs()` / `x.floor()`）：与 `Math.*` 的静态形式
                // **共用同一批运行时函数**，语义不分叉。这一组必须与 cbackend 的
                // `scalar_method` 名单逐项对应（那里是 hi_int 8 项 + hi_float 6 项）——
                // 新路径自己另起一张小表，就是这一批「成员调用没接上」的来源。
                // `lcm` / `pow` / `clamp` 带行号参数，行号取法同内建调用。
                ("hi_int", "abs") => format!("hi_math_abs_int({value})"),
                ("hi_int", "sign") => format!("hi_math_sign_int({value})"),
                ("hi_int", "gcd") => format!("hi_math_gcd({value}, {arg0})"),
                ("hi_int", "lcm") => format!("hi_math_lcm({value}, {arg0}, {line})"),
                ("hi_int", "pow") => format!("hi_math_pow_int({value}, {arg0}, {line})"),
                ("hi_int", "clamp") => {
                    format!("hi_math_clamp_int({value}, {arg0}, {arg1}, {line})")
                }
                ("hi_int", "isEven") => format!("((({value}) % 2) == 0)"),
                ("hi_int", "isOdd") => format!("((({value}) % 2) != 0)"),
                ("hi_float", "abs") => format!("hi_math_abs_float({value})"),
                ("hi_float", "floor") => format!("hi_math_floor_float({value})"),
                ("hi_float", "ceil") => format!("hi_math_ceil_float({value})"),
                ("hi_float", "round") => format!("hi_math_round_float({value})"),
                ("hi_float", "trunc") => format!("hi_math_trunc_float({value})"),
                ("hi_float", "sqrt") => format!("hi_math_sqrt({value})"),
                // **`Header` 的实例方法**（0030 D4.2：保序、保重复，名字大小写不敏感）。
                //
                // `Header` 在 C 里是普通记录 `{ hi_rlist entries; }`，运行时看不到那个
                // typedef，所以元素大小 / 字段偏移由这里用 `sizeof` / `offsetof` 传进去
                // （见 `cbackend_native.c` 的「Header 的条目操作」一节）。
                ("hi_net_Header", "get") => {
                    self.used_native = true;
                    // 返回 `Text?`：落成与 `hi_opt_str` 同构的聚合（`{ has, value }`），
                    // 判据是**指针是否为 NULL**——与 `Url.query` 那条完全同形。
                    //
                    // 裸 `const char*` 表达不了「缺席」：`print(h.get("missing"))` 打印
                    // 走 `hi_print_str`（NULL 现在印 null，但 `== null` / `??` 仍需要
                    // 聚合的 has 标志），所以这里必须落成 `{ has, value }`。
                    // `has` 的判据是指针非 NULL——与运行期 NULL 文本包 `Text?` 同一条。
                    let has = self.fresh_temp();
                    let payload = self.fresh_temp();
                    let option = self.fresh_temp();
                    format!(
                        "({{ hi_opt_str {option}; const char *{payload} = hi_header_get({value}.entries, offsetof(hi_net_HeaderEntry, name), offsetof(hi_net_HeaderEntry, value), {arg0}); int32_t {has} = {payload} != NULL; {option}.has = {has}; {option}.value = {payload}; {option}; }})"
                    )
                }
                ("hi_net_Header", "getAll") => {
                    self.used_native = true;
                    format!(
                        "hi_header_get_all({value}.entries, offsetof(hi_net_HeaderEntry, name), offsetof(hi_net_HeaderEntry, value), {arg0})"
                    )
                }
                ("hi_net_Header", "with") => {
                    self.used_native = true;
                    format!(
                        "(hi_net_Header){{ .entries = hi_header_with({value}.entries, sizeof(hi_net_HeaderEntry), offsetof(hi_net_HeaderEntry, name), offsetof(hi_net_HeaderEntry, value), {arg0}, {arg1}) }}"
                    )
                }
                ("hi_net_Header", "set") => {
                    self.used_native = true;
                    format!(
                        "(hi_net_Header){{ .entries = hi_header_set({value}.entries, sizeof(hi_net_HeaderEntry), offsetof(hi_net_HeaderEntry, name), offsetof(hi_net_HeaderEntry, value), {arg0}, {arg1}) }}"
                    )
                }
                // `NetError.message()`：解释器 `NetError.message` 返回 `detail`
                // （0030 D2）。运行时入口 `hi_net_error_message` 早已存在
                // （`cbackend_native.c`），缺的只是这条分派。
                ("hi_net_error *", "message") | ("hi_net_error*", "message") => {
                    self.used_native = true;
                    format!("hi_net_error_message({value})")
                }
                (ty, method) => {
                    return Err(format!(
                        "ir_to_c 尚未支持 `{ty}` 上的方法 `{method}`"
                    ))
                }
            };
            return Ok(produced);
        }
        // 内建 / 标准库静态方法（`Math.abs` / `Integer.parse` …）。
        //
        // `Log.<level>` 要在**通用实参求值之前**拦截：它的第二实参是结构化字段
        // 字面量（`{"free": "2GiB"}`），必须先按 entries 拆开再逐值求值。
        // 先进通用求值就会在 Map 字面量处报「尚未支持该 Map 值形态」。
        if let Callee::Builtin { owner, name } = callee {
            // 内建静态方法名同样参与首字母折叠（0004）：`Math.Abs` ≡ `Math.abs`。
            // 这里只折叠**成员名**；所有者是类型门面（`Math` / `Json` / `Time`），
            // 类型名不参与折叠——与 cbackend 的 `qualified = base.method` 同口径
            // （那里 `base` 保持原样，只把成员名过 canonical_fn_name）。
            let folded = crate::overload::canonical_fn_name(name);
            let name = &folded;
            if owner == "Log" && matches!(name.as_str(), "debug" | "info" | "warn" | "error") {
                return self.emit_log_write(name, args);
            }
            let mut rendered = Vec::new();
            for arg in args {
                rendered.push(self.emit_value(&arg.value)?);
            }
            // 行号：部分运行时函数用它报错（`Math.clamp` / `Math.lcm` / `Log.setLevel`）。
            // span 是字节偏移，Generator 不持有源码，所以调用方要在建 Builder 时把
            // 行号表传进来——见 `set_source_lines`。
            self.current_line = args
                .first()
                .and_then(|arg| self.line_of_origin(&arg.origin))
                .unwrap_or(0);
            return self.emit_builtin(owner, name, &rendered, args);
        }
        // 闭包调用：`add(2, 3)`。
        //
        // 无捕获模块沿用旧形 `hi_lam_0(2, 3)`（0023：lambda 就是 C 函数）。
        //
        // 捕获模块必须**从槽里取当前值再间接调用**：`id` 是下降期按名字决议到的那个
        // 字面量（决定形状），而同一个槽在运行期可能装着**另一个**闭包
        // （`f0 = () => i` 覆盖了 `f0 = () => -1`，环境也是另一份）。直接
        // `hi_lam_id(...)` 会拿到错误的函数与错误的环境，而产物仍然合法。
        //
        // 槽**由调用点带进 MIR**（`Callee::Closure { slot }`），不在这里按 id 反查：
        // 闭包别名（`let g = f`）让一个 id 对应多个槽，反查只能挑到一个——`g(1)`
        // 就会去读 `f` 的槽，`f` 重新赋值后读到的是另一个闭包（甚至不是闭包）。
        if let Callee::Closure { id, slot } = callee {
            let rank = self.closure_rank(id.0)?;
            // 实参按**形参的声明类型**落位（`f(null)` 要落成 `hi_opt_int`）。
            //
            // 原先这里直接 `emit_value` 拼进去：`let f = (v: Integer?) => …` 的
            // 签名已经是 `hi_opt_int v`，而实参 `null` 发的是 `0`，C 侧报
            // 「passing int to parameter of incompatible type hi_opt_int」。
            // 有值是能过的，无值才炸——只测一个参数值的用例抓不到（与 `x2` 同形）。
            //
            // 形参类型与原型 / 定义 / 间接调用强转**同源**（`closure_param_ctypes`）。
            let param_ctypes = self.closure_param_ctypes_opt(id.0);
            let mut parts = Vec::new();
            for (index, arg) in args.iter().enumerate() {
                let code = self.emit_value(&arg.value)?;
                let code = match param_ctypes.as_ref().and_then(|types| types.get(index)) {
                    Some(target) => self.coerce_to_ctype(target, Some(&arg.value), code)?,
                    None => code,
                };
                parts.push(code);
            }
            if !self.capturing_closures {
                return Ok(format!("hi_lam_{rank}({})", parts.join(", ")));
            }
            let (ret, param_ctypes) = self
                .closure_shapes
                .get(&id.0)
                .cloned()
                .ok_or_else(|| format!("ir_to_c 找不到闭包 hi_lam_{rank} 的形状"))?;
            let arity = param_ctypes.len();
            if parts.len() != arity {
                return Err(format!(
                    "ir_to_c 的闭包 hi_lam_{rank} 需要 {arity} 个实参，实际 {}",
                    parts.len()
                ));
            }
            let holder = self.resolve_slot(*slot)?;
            // 强转里的形参类型必须与原型 / 定义**同源**（见 `closure_shapes` 的注释）：
            // 一律写 hi_int 的话，`let g = f` 之后的 `g("hi")` 会把指针当整数传。
            let mut signature = format!("{ret} (*)(void *");
            for ctype in &param_ctypes {
                signature.push_str(", ");
                signature.push_str(ctype);
            }
            signature.push(')');
            let mut rendered = vec![format!("{holder}.env")];
            rendered.extend(parts);
            return Ok(format!(
                "(({signature}){holder}.fn)({})",
                rendered.join(", ")
            ));
        }
        // `Ok(v)` / `Err(e)`：落成 hi_result 聚合（旧路径同形）。
        if let Callee::Function { name, .. } = callee {
            if name == "Ok" || name == "Err" {
                let payload = match args.first() {
                    Some(arg) => self.emit_value(&arg.value)?,
                    None => return Err(format!("`{name}` 缺少载荷")),
                };
                let is_err = if name == "Err" { 1 } else { 0 };
                // `Ok(载荷)` 的容器**加宽**：`Result<List<Number>, _>` 的 Ok 是
                // `hi_vlist`，而 `Ok([1])` 的字面量是 `hi_ilist`。直接放进
                // `.value` 会让 clang 报 `initializing 'hi_vlist' with 'hi_ilist'`。
                // 与 `coerce_to_ctype` 的「列表元素加宽」同一条路（运行时
                // `hi_vlist_of_ilist`），这里只是补在 Ok 字段这一处。
                let widened_payload = if is_err == 0 {
                    let aggregate = self
                        .current_return
                        .as_deref()
                        .filter(|ty| Self::is_result_type(ty))
                        .unwrap_or("hi_result");
                    let target = Self::result_payload_ctype(aggregate);
                    let source = args.first().and_then(|arg| self.value_ctype_opt(&arg.value));
                    if matches!(target, "hi_ilist" | "hi_slist" | "hi_vlist" | "hi_rlist")
                        && source.as_deref() != Some(target)
                    {
                        Some(self.coerce_to_ctype(target, args.first().map(|a| &a.value), payload.clone())?)
                    } else {
                        None
                    }
                } else {
                    None
                };
                let payload = widened_payload.unwrap_or(payload);
                // `Ok(记录)` / `Err(记录)` 的载荷不能塞进标量字段：那会生成
                // `(hi_result){ 0, (Order){…}, 0 }`——clang 直接报
                // 「initializing 'hi_int' with an expression of incompatible type 'Order'」。
                // 记录载荷（成功与失败都一样）要拷进句柄表管理的一块存储，`obj`
                // 槽指向它（旧路径的 Ok(记录) 同形）。只有 `hi_result` 有 `obj` 字段；
                // 别的结果聚合没有记录载荷的位置，保持原来的构造路径。
                let record_aggregate = self
                    .current_return
                    .as_deref()
                    .filter(|ty| Self::is_result_type(ty))
                    .unwrap_or("hi_result");
                if record_aggregate == "hi_result" {
                    let payload_ty = args
                        .first()
                        .and_then(|arg| self.value_ctype_opt(&arg.value));
                    if let Some(ctype) = payload_ty {
                        if self.record_layouts.iter().any(|(name, _)| *name == ctype) {
                            self.used_native = true;
                            let holder = self.fresh_temp();
                            return Ok(format!(
                                "({{ {ctype} {holder} = {payload}; (hi_result){{ .is_err = {is_err}, .obj = hi_result_record_box(&{holder}, sizeof({ctype})) }}; }})"
                            ));
                        }
                    }
                }
                // 聚合形状按**当前函数的返回类型**选，与本条 `Ok(v)` 要落位的地方
                // 同源——`fn f() -> Result<DateTime, TimeError> { Ok(t) }` 必须发出
                // `(hi_dt_result){ 0, t, 0 }`，而写死 `(hi_result)` 会让
                // `hi_int value` 接一个 `hi_datetime`，clang 报
                // 「initializing 'hi_int' with an expression of incompatible type
                // 'hi_datetime'」。
                //
                // 拿不到函数返回类型时（顶层 `Ok(1)` 之类）退回 `hi_result`：
                // 那是旧产物形状，`ir_path_parity` 的逐字节比对依赖它。
                let aggregate = self
                    .current_return
                    .as_deref()
                    .filter(|ty| Self::is_result_type(ty))
                    .unwrap_or("hi_result");
                // **不要写裸的 `0` 去占「载荷」那一格。**
                //
                // `hi_result` / `hi_str_result` / `hi_fresult` 的载荷是标量，写 0 无妨；
                // 但 `hi_slist_result` 的第 1 个字段是 `hi_slist`（结构体），
                // `hi_dt_result` 的是 `hi_datetime`（结构体），`hi_regex_result` 的是指针。
                // 原来一律发 `{ 1, 0, payload }`，C 的复合字面量会**按位置**填：
                // `0` 去初始化一个结构体字段时只把首成员置零，后续成员与
                // 「第 3 个字段 `const char *error`」全部错位——clang 报的是
                // 「incompatible pointer types initializing 'const char **' with
                // 'char[5]'」，指向第 3 个字段（`hi_slist_result` 的 error 恰好与
                // `hi_slist.items` 的 `const char **` 混在一起），**离根因两跳**。
                //
                // 修法是**按字段名写**（C99 指定初始化器）：错位的可能性从根上消失，
                // 也不用为每种聚合记一条「它的载荷零值长什么样」——`default_return`
                // 已有那张表，直接复用。
                let zero = self.default_return(Self::result_payload_ctype(aggregate));
                // Ok 载荷的**字段名**：`hi_json_str_result`（`Result<String, JsonError>`）
                // 叫 `text`，其余叫 `value`（0034 §1，与 `bind_payload` 同一判据）。
                let ok_field = if aggregate == "hi_json_str_result" { "text" } else { "value" };
                return Ok(if is_err == 1 {
                    // Err 侧：载荷零值 + 文本错误。
                    format!("({aggregate}){{ .is_err = 1, .{ok_field} = {zero}, .error = {payload} }}")
                } else {
                    format!("({aggregate}){{ .is_err = 0, .{ok_field} = {payload} }}")
                });
            }
        }
        // 构造器：`Point(x: 3, y: 4)` → `(Point){ .x = 3, .y = 4 }`（旧路径同形）。
        // 类的构造用 `hi_cls_<Name>` 作 C 类型名。
        if let Callee::Construct(name) = callee {
            // 类优先：`hi_cls_<Name>` 的布局在 class_layouts 里。
            let class_name = format!("hi_cls_{name}");
            let (target, layout) = if let Some((_, fields)) = self
                .class_layouts
                .iter()
                .find(|(layout, _)| *layout == class_name)
            {
                (class_name.clone(), fields.clone())
            } else {
                let layout = self
                    .record_layouts
                    .iter()
                    .find(|(layout, _)| layout == name)
                    .map(|(_, fields)| fields.clone())
                    .ok_or_else(|| format!("ir_to_c 找不到记录布局 `{name}`"))?;
                (name.clone(), layout)
            };
            let _ = &target;
            let name = &target;
            let mut parts = Vec::new();
            for (index, arg) in args.iter().enumerate() {
                let (field, field_ty) = layout
                    .get(index)
                    .cloned()
                    .ok_or_else(|| format!("构造 `{name}` 的实参比字段多"))?;
               let code = self.emit_value(&arg.value)?;
                // 嵌套列表字段：字段声明的内层容器必须与实参字面量一致（见
                // `check_nested_list_value`）。缺这一处时 `R(xs: [[1], [2]])` 会把
                // `hi_ilist` 副本塞进声明为 `hi_vlist` 的键里（静默错值）。
                if let Some(declared) = self
                    .record_declared
                    .get(&target)
                    .and_then(|fields| fields.get(index))
                    .map(|(_, ty)| ty.clone())
                {
                    self.check_nested_list_value(&declared, &arg.value)?;
                }
               // 可空字段的初值同样要落成聚合（`P(x: null)` → `{ 0, 0 }`）。
               let code = self.coerce_to_ctype(&field_ty, Some(&arg.value), code)?;
               parts.push(format!(".{field} = {code}"));
            }
            return Ok(format!("({name}){{ {} }}", parts.join(", ")));
        }
        let Callee::Function { name, .. } = callee else {
            return Err(format!("ir_to_c 尚未支持这类调用：{callee:?}"));
        };
        // **内建 net 记录的构造**（`Header()` / `HeaderEntry(…)` / `Response(…)` 等）。
        //
        // 解释器在 `eval.rs` 里按 `net::constructor_fields` 的表装配（缺字段为 null，
        // `Header.entries` 归一成空列表）。但那些名字**不在** `lower::type_names` 里
        // （它们不是用户声明的 record），所以下降阶段把它们降成普通
        // `Callee::Function`，生成侧就到不了 `Callee::Construct` 那条路——
        // 于是报「未知函数 `Header`」。
        //
        // 这里按**同一张表**（`net::constructor_fields`）接住，不另立字段名清单。
        if let Some(fields) = crate::net::constructor_fields(name) {
            // **NetError 字面构造**：它是已有不透明句柄 hi_net_error*（不是可合成布局）。
            // 走运行时入口，字段顺序就是 constructor_fields 的顺序（lower 已对齐）。
            if name == "NetError" {
                self.used_native = true;
                let mut ptrs: Vec<String> = Vec::new();
                for index in 0..3usize {
                    // constructor_fields: kind / url / status / detail → 0,1,3 取文本，
                    // 2 是 status（整数字段，下面单取）。
                    let field_index = if index == 2 { 3 } else { index };
                    let code = match args.get(field_index) {
                        Some(argument)
                            if !matches!(argument.value, Value::Literal(crate::ir::Literal::Null)) =>
                        {
                            self.emit_value(&argument.value)?
                        }
                        _ => "0".to_string(),
                    };
                    ptrs.push(code);
                }
                let (has_status, status) = match args.get(2) {
                    Some(argument) if !matches!(argument.value, Value::Literal(crate::ir::Literal::Null)) => {
                        let code = self.emit_value(&argument.value)?;
                        (1, format!("(hi_int)({code})"))
                    }
                    _ => (0, "0".to_string()),
                };
                return Ok(format!(
                    "hi_net_error_construct({}, {}, {}, {}, {})",
                    ptrs[0], ptrs[1], has_status, status, ptrs[2]
                ));
            }
            // 布局可能不存在：net 的内建记录**不在** `mir.types` 里（解释器用
            // `Value::Record` 的动态字段表，没有静态布局）。这里按需合成一份。
            // 内建 net 记录的 C 类型是**保留名** hi_net_*（用户同名 record 不撞车，B4）。
            let c_name = net_c_type(name).unwrap_or(name);
            if !self.record_layouts.iter().any(|(layout, _)| layout == c_name) {
                self.synthesize_net_record(name)?;
            }
            // **无条件返回**：这里不能再套一层「布局是否存在」的判断。
            // 布局在第一次调用时就合成好了（`synthesize_net_record` 有副作用），
            // 于是第二次走到这里时布局已存在——按旧写法就跳过返回、落到下面的
            // 「未知函数」。
            let declared = self.record_declared.get(c_name).cloned().unwrap_or_default();
            let mut parts: Vec<String> = Vec::new();
            for (index, field) in fields.iter().enumerate() {
                let ctype = declared
                    .iter()
                    .find(|(field_name, _)| field_name == field)
                    .map(|(_, ty)| self.param_ctype(ty.clone()))
                    .unwrap_or_else(|| "hi_int".to_string());
                let zero = if ctype == "const char*" {
                    // 文字字段的 null 落 NULL 指针（hi_print_str 现在把 NULL 印成 null）。
                    "0".to_string()
                } else {
                    self.default_return(&ctype)
                };
                let code = match args.get(index) {
                    Some(argument) if matches!(argument.value, Value::Literal(crate::ir::Literal::Null)) => zero,
                    Some(argument) => {
                        let code = self.emit_value(&argument.value)?;
                        self.coerce_to_ctype(&ctype, Some(&argument.value), code)?
                    }
                    None => zero,
                };
                parts.push(format!(".{field} = {code}"));
            }
            return Ok(format!("({c_name}){{ {} }}", parts.join(", ")));
        }
        if name != "print" {
            // 用户函数：按源码顺序传参（0028 的求值顺序从左到右）。
            let Some(actual) = self.function_name(name) else {
                return Err(format!("ir_to_c 未知函数 `{name}`"));
            };
            let declared = self
                .function_params
                .get(&actual)
                .cloned()
                .unwrap_or_default();
            let mut parts = Vec::new();
            for (index, arg) in args.iter().enumerate() {
                if arg.mode == crate::ir::ArgMode::Ref {
                    return Err(format!("ir_to_c 尚未支持 by ref 实参（调用 `{name}`）"));
                }
               let code = self.emit_value(&arg.value)?;
                // 嵌套列表形参：形参声明的内层容器必须与实参字面量一致（见
                // `check_nested_list_value`）。缺这一处时 `f([[1], [2]])` 把 `hi_ilist`
                // 副本交给声明为 `hi_vlist` 的形参键（静默错值）。
                if let Some(ty) = self
                    .function_param_tys
                    .get(&actual)
                    .and_then(|tys| tys.get(index))
                    .cloned()
                {
                    self.check_nested_list_value(&ty, &arg.value)?;
                }
               // 可空形参：实参要包成聚合（与声明 / 返回同一份转换，见 `coerce_to_ctype`）。
               let code = match declared.get(index) {
                    Some(target) => self.coerce_to_ctype(target, Some(&arg.value), code)?,
                    None => code,
                };
                parts.push(code);
            }
            return Ok(format!("{actual}({})", parts.join(", ")));
        }
        let Some(arg) = args.first() else {
            return Err("print 缺少实参".to_string());
        };
        // 插值特殊：它本身就是一串 `hi_print_*(...); hi_nl();`，不再外包 print。
        if let Value::Interpolate { parts, .. } = &arg.value {
            return self.emit_interpolation(parts);
        }
        // 裸 `null` 字面量：解释器印 `null`。C 里没有「无类型 null」的表示，
        // 这里落成一段文本——不能退回「推断不出类型」的报错，更不能落成 0。
        if matches!(&arg.value, Value::Literal(crate::ir::Literal::Null)) {
            return Ok("hi_print_str(\"null\"); hi_nl();".to_string());
        }
        // `print(Json.parse(s))`：旧路径展开成 `hi_print_json_result_fields(...)`，
        // 并且把实参表达式**求值三次**（is_err / value / error 各一次）。
        // 这是既有产物形状，照搬——不是我们新引入的重复求值。
        if let Value::Call {
            callee: Callee::Builtin { owner, name },
            ..
        } = &arg.value
        {
            if owner == "Json" && name == "parse" {
                let code = self.emit_value(&arg.value)?;
                return Ok(format!(
                    "hi_print_json_result_fields({code}.is_err, {code}.value, {code}.error); hi_nl();"
                ));
            }
            // `print(Math.sqrt(x))`：`hi_fresult` 同样按字段展开（旧路径同形）。
            // 走到下面 `builtin_return` 的兜底会落成 `hi_print_int(结构体)`。
            if owner == "Math" && name == "sqrt" {
                let code = self.emit_value(&arg.value)?;
                return Ok(format!(
                    "hi_print_fresult_fields({code}.is_err, {code}.value, {code}.error); hi_nl();"
                ));
            }
        }
        // 返回 `Option` 的值（`Map.get` / `Integer.tryParse` / `Process.get` /
        // `JsonError.position`）必须按**可选值**打印：缺失时解释器印 `null`，
        // 按载荷打印就是「能编过、答案错」——`Map.get` 缺失印 0，`tryParse` /
        // `Process.get` 则是把 `hi_opt_int` / `hi_opt_str` 塞进 `hi_print_int`（C 编译错误）。
        if let Some(opt_ty) = self.option_print_ctype(&arg.value)? {
            return self.emit_print_option(&arg.value, &opt_ty);
        }
        // 值槽结果（hi_vlist 的 sum / product）：Number 是 Integer/Float 联合，
        // 打印必须**按 kind**，所以先落一个左值再交给 hi_print_val_display。
        // 统一按 Float 印会把整数结果印成 3.0（解释器是 3）。
        if self.value_ctype_opt(&arg.value).as_deref() == Some("hi_val") {
            let code = self.emit_value(&arg.value)?;
            let holder = self.fresh_temp();
            return Ok(format!(
                "({{ hi_val {holder} = {code}; hi_print_val_display(&{holder}); }}); hi_nl();"
            ));
        }
        let arg_code = self.emit_value(&arg.value)?;
        // 列表**字面量**：形状分派只认 `Load(槽)`（变量能打、内联报错），所以在这里
        // 直接按 `list_kind` 分派——与 `emit_list` 的产物同一判据，不是另推一套
        // （`value_ctype_opt` 对文本列表给的是 `hi_ilist`，照它分派会挑错打印器）。
        if let Value::List { items, .. } = &arg.value {
            return match self.list_kind(items) {
                ListKind::Ints => Ok(format!("hi_print_ilist({arg_code}); hi_nl();")),
                ListKind::Texts => Ok(format!("hi_print_slist({arg_code}); hi_nl();")),
                ListKind::Values(value_ty) => {
                    let printer = self.vlist_val_printer(&value_ty)?;
                    let holder = self.fresh_temp();
                    Ok(format!(
                        "({{ hi_vlist {holder} = {arg_code}; hi_print_vlist_fields({holder}.len, {holder}.items, {printer}); 0; }}); hi_nl();"
                    ))
                }
                ListKind::Entries => {
                    let value_ty = self.entries_value_ctype(&arg.value).ok_or_else(|| {
                        "ir_to_c 无法判断这个 MapEntry 列表的值类型 V".to_string()
                    })?;
                    let printer = self.val_printer(&value_ty)?;
                    let holder = self.fresh_temp();
                    Ok(format!(
                        "({{ hi_entries {holder} = {arg_code}; hi_print_entries_fields({holder}.len, {holder}.keys, {holder}.values, {printer}); 0; }}); hi_nl();"
                    ))
                }
                // 记录 / Map / Json 元素的列表：三种元素共用 `hi_rlist`，元素打印器
                // 由字面量自己的元素类型选（与 `list_kind` 同一判据，见
                // `rlist_print_key_of_literal`）——不再像以前那样一律拒绝。
                ListKind::Records | ListKind::Maps | ListKind::Jsons | ListKind::Lists => {
                    // `items` 是 `ListInit` 而不是裸切片：取不到 `Items` 形态
                    // （定长 / 分段 / 空槽）时就说明它不是这三种元素，明确报错。
                    let crate::ir::ListInit::Items(elements) = items else {
                        return Err(
                            "ir_to_c 还不能打印这个形态的列表（只有 Items 形态的记录 / Map / Json 列表有打印器）"
                                .to_string(),
                        );
                    };
                    let key = self.rlist_print_key_of_literal(elements).ok_or_else(|| {
                        "ir_to_c 还不能打印这个列表的元素（只支持记录 / Map / Json / 列表）".to_string()
                    })?;
                    self.emit_print_rlist(&arg_code, &key)
                }
            };
        }
        // 容器类：条目流 / 值槽列表的元素 V 是静态的，打印要把它作为回调交给运行时
        // （不能只选一个 `hi_print_*` 函数名）。
        match self.value_ctype_opt(&arg.value).as_deref() {
            Some("hi_entries") => {
                let value_ty = self.entries_value_ctype(&arg.value).ok_or_else(|| {
                    "ir_to_c 无法判断这个 MapEntry 列表的值类型 V".to_string()
                })?;
                let printer = self.val_printer(&value_ty)?;
                let holder = self.fresh_temp();
                return Ok(format!(
                    "({{ hi_entries {holder} = {arg_code}; hi_print_entries_fields({holder}.len, {holder}.keys, {holder}.values, {printer}); 0; }}); hi_nl();"
                ));
            }
            Some("hi_vlist") => {
                let value_ty = self.vlist_value_ctype(&arg.value).ok_or_else(|| {
                    "ir_to_c 无法判断这个值槽列表的元素类型 V".to_string()
                })?;
                // 列表的打印器要宽容 Integer 标签的 Number（见 `vlist_val_printer`）。
                let printer = self.vlist_val_printer(&value_ty)?;
                let holder = self.fresh_temp();
                return Ok(format!(
                    "({{ hi_vlist {holder} = {arg_code}; hi_print_vlist_fields({holder}.len, {holder}.items, {printer}); 0; }}); hi_nl();"
                ));
            }
            // 记录 / Map / Json 元素的列表（`Map<Text, 记录>.values()` 与
            // `let xs = [P(x: 1)]` 的槽读）：元素打印器按**声明处登记的打印器键**选。
            //
            // 拿不到键时**保留明确拒绝**：没有元素类型就没有打印器，按指针印出来
            // 是错值（这正是这条缺口最早的形状）。
            Some("hi_rlist") => {
                // 两个来源，同一条判据（`rlist_printer_key_of_ty`）：
                //   1. 读槽：查发射期登记的键表；
                //   2. **字段读取**（`print(o.xs)`，`xs` 是 `List<记录>` 字段）：
                //      按记录的**声明字段类型**推——`record_declared` 是那张表的
                //      事实源，与槽表同一份推导，不是新规则。
                //
                // 第 2 条以前没有，于是 `record Outer { xs: List<Inner> }` 的
                // `print(o.xs)` 两后端都报「元素类型没有登记在声明处」——
                // 而**同一个列表落到槽上**再打印是通的。
                let key = match &arg.value {
                    Value::Load(Place::Slot(slot)) => {
                        self.rlist_printers_keys.get(&slot.0).cloned()
                    }
                    Value::Field(place) => self.field_list_printer_key(place),
                    _ => None,
                };
                let Some(key) = key else {
                    return Err(
                        "ir_to_c 还不能打印这个列表：元素类型（记录 / Map / Json）没有登记在声明处，".to_string()
                        + "请把列表落到一个带类型标注的变量上（let xs: List<记录> / List<Map<Text, V>> / List<Json>）",
                    );
                };
                return self.emit_print_rlist(&arg_code, &key);
            }
            // 块列表（`chunk` 的物化结果）：运行时按嵌套形状印成
            // `[[1, 2], [3, 4], [5]]`（与解释器的 List<List<Integer>> 同形）。
            Some("hi_illist") => {
                return Ok(format!("hi_print_illist({arg_code}); hi_nl();"))
            }
            // n01：`b.xs ?? [9]` / `if ... then [...] else [...]` 这类列表
            // **表达式**（不是读槽 / 字段 / 字面量）的 C 类型就是裸列表容器。
            // 以前这里落进形状分派末尾的 `_ => hi_print_int`，C 侧报类型不符。
            Some("hi_ilist") => return Ok(format!("hi_print_ilist({arg_code}); hi_nl();")),
            Some("hi_slist") => return Ok(format!("hi_print_slist({arg_code}); hi_nl();")),
            _ => {}
        }
        // Map：值槽打印器由 MIR 里的值类型决定（与旧路径同形）。
        //
        // 旧路径的产物形状是「语句表达式 + 值打印器回调」：
        //   ({ hi_map hi_t1 = make();
        //      hi_print_map_fields(hi_t1.len, hi_t1.keys, hi_t1.values, hi_valprint_0); 0; });
        //
        // **不能拿不到 V 就退化成 nullptr**——那会让运行时按 "null" 落地，
        // 看起来像「函数返回值丢了载荷」。拿不到就不传（旧路径同形），
        // 但 V 在 MIR 里是可得的（Ty::Map 的第二个分量），正常程序不会走到那一支。
        if self.value_ctype_opt(&arg.value).as_deref() == Some("hi_map") {
            let value_ty = self.map_value_of(&arg.value);
            // 拿不到 V **明确报错**，不传 `0`。传 0 会让运行时按 `null` 落地，
            // 印出 `{a: null}` —— 那是静默错值（2026-12-05 的 `print(ms[0])` 实测）。
            // 健全性优先：宁可编译失败，也不要印出结构对、值错的东西。
            let Some(ty) = value_ty else {
                return Err(
                    "ir_to_c 无法确定要打印的 Map 的值类型（V 未登记）：\
                     请给该 Map 落到一个带类型标注的变量上（let m: Map<Text, Integer> = …）"
                        .to_string(),
                );
            };
            let printer = self.val_printer(&ty)?;
            self.temp_seq += 1;
            let holder = format!("hi_t{}", self.temp_seq);
            return Ok(format!(
                "({{ hi_map {holder} = {arg_code}; hi_print_map_fields({holder}.len, {holder}.keys, {holder}.values, {printer}); 0; }}); hi_nl();"
            ));
        }
        // 值槽列表的元素（`xs[i]`，xs: List<Number> / List<Boolean>）：**按标签印**，
        // 不按声明的 V。拓宽后的容器里元素带着 Integer 标签，按 V 用
        // hi_print_float 会把 1 印成 1.0（`fn f(xs: List<Number>) -> Text => "{xs[0]}"`
        // 实测就是这样，解释器印 1）。判据在运行时那一处（hi_print_val_display）。
        if let Value::Load(place) | Value::Index(place) = &arg.value {
            if let Some((base_code, index_code)) = self.vlist_element_parts(place)? {
                let slot = self.fresh_temp();
                let index = self.fresh_temp();
                return Ok(format!(
                    "({{ hi_vlist {slot} = {base_code}; hi_int {index} = {index_code}; hi_print_val_display(&{slot}.items[{index}]); }}); hi_nl();"
                ));
            }
        }
        // 打印函数按**实参类型**选：字面量直接看，读槽看槽的 C 类型。
        let printed = match &arg.value {
            Value::Literal(Literal::Int(_)) => "hi_print_int",
            Value::Literal(Literal::Float(_)) => "hi_print_float",
            Value::Literal(Literal::Bool(_)) => "hi_print_bool",
            Value::Literal(Literal::Text(_)) => "hi_print_str",
            // 字节串字面量（ADR 0044 D2）：规范形式 `b"…"`，与解释器 Display 逐字节一致
            Value::Literal(Literal::Bytes(_)) => "hi_print_bytes",
            // **字段读取**（`print(r.items)`）：类型来自布局表，与读槽同一条分派。
            //
            // 以前这里只认 `Load(Slot)`，`Value::Field` 落到末尾的 `_ => hi_print_int`
            // 兜底——于是 `record R { items: List<Integer> }` 的 `print(r.items)`
            // 生成 `hi_print_int(r.items)`，clang 报「passing 'hi_ilist' to parameter of
            // incompatible type 'hi_int'」。记录**字段的打印器**（`print(r)` 内部）
            // 早就对了，只有「把字段单独拿出来打印」这一条没接上。
            //
            // **只在能确定打印器时接管，否则落回下面原有的形状分派**：这条分支排在
            // `Value::Load` 之前，一刀切会让 `print(i.value)`（`i` 是 `Cell`，
            // `field_ctype` 说不清）生成没有打印器的语句，`29-cells` 的输出从
            // `0|1|2|2|4|10` 变成 `0||2|2`（实测回归）。
            Value::Field(place)
                if matches!(
                    self.field_ctype(place).as_deref(),
                    Some(
                        "hi_int"
                            | "int"
                            | "hi_float"
                            | "const char*"
                            | "hi_ilist"
                            | "hi_slist"
                            // Bytes 字段（`print(p.payload)`）：与 hi_ilist / hi_slist 同一条，
                            // 缺这一格时字段读回落进末尾的 `_ => hi_print_int` 兜底，
                            // 生成的 `hi_print_int(p.payload)` 把聚合传进 hi_int 形参。
                            | "hi_bytes"
                    )
                ) =>
            {
                match self.field_ctype(place).as_deref() {
                    Some("hi_int") => "hi_print_int",
                    Some("int") => "hi_print_bool",
                    Some("hi_float") => "hi_print_float",
                    Some("const char*") => "hi_print_str",
                    Some("hi_ilist") => "hi_print_ilist",
                    Some("hi_slist") => "hi_print_slist",
                    Some("hi_bytes") => "hi_print_bytes",
                    _ => "hi_print_int",
                }
            }
            // 记录字段：交给生成的 `hi_print_<Record>`。
            Value::Field(place)
                if self
                    .field_ctype(place)
                    .is_some_and(|ty| self.record_layouts.iter().any(|(name, _)| *name == ty)) =>
            {
                let ty = self.field_ctype(place).unwrap_or_default();
                return Ok(format!("hi_print_{ty}({arg_code}); hi_nl();"));
            }
            // 读槽：基础类型选对应打印器，记录类型用生成的 hi_print_<Record>。
            Value::Load(Place::Slot(slot)) => {
                // 先取出拥有所有权的类型：下面的结果打印可能要**生成**元素打印器
                // （`rlist_val_printer` 需要 `&mut self`），不能借着 `self` 的
                // 不可变借用跨过整个 match。
                let print_ty = self.slot_print_type(*slot).map(str::to_owned);
                match print_ty.as_deref() {
                    Some("hi_int") => "hi_print_int",
                    // 槽类型 `int` 就是语言层的 Boolean（`ctype` 把 Ty::Bool 落成 int）。
                    // 与 hi_int 合并会印成 1/0，与解释器的 true/false 分裂（0034 §6.1 第五例）。
                    Some("int") => "hi_print_bool",
                    Some("hi_float") => "hi_print_float",
                    Some("const char*") => "hi_print_str",
                    Some(record) if self.record_layouts.iter().any(|(name, _)| name == record) => {
                        return Ok(format!("hi_print_{record}({arg_code}); hi_nl();"));
                    }
                    // Json 句柄：走运行时的 `hi_print_json_value`（与内建调用、
                    // `??`、`Sequence` 三处同一入口）。缺这一格时
                    // `let v = Json.of(3); print(v)` 报「无法判断要打印的值的类型」，
                    // 而 `print(Json.of(3))` 内联是通的——同一件事两处实现、漏一处。
                    Some(ty) if is_json_ctype(ty) => {
                        return Ok(format!("hi_print_json_value({arg_code}); hi_nl();"))
                    }
                    // `Url` 句柄（`let u = Url.parse(s)` 解构出来的那份）：与解释器
                    // `Value::Display` 的 `Url {{ scheme: …, … }}` 逐字节一致。
                    Some("hi_url *") | Some("hi_url*") => {
                        self.used_native = true;
                        return Ok(format!("hi_print_url_value({arg_code}); hi_nl();"))
                    }
                    // `NetError` 整条（`let e = …` 之后 `print(e)`）：
                    // `hi_print_net_error` 与解释器 Display 逐字节一致。
                    Some("hi_net_error *") | Some("hi_net_error*") => {
                        self.used_native = true;
                        return Ok(format!("hi_print_net_error({arg_code}); hi_nl();"))
                    }
                    // 列表类：runtime 里有对应的整体打印器。
                    Some("hi_ilist") => "hi_print_ilist",
                    Some("hi_slist") => "hi_print_slist",
                    // Bytes（ADR 0044 D2）：整体打印成规范字面量 `b"…"`
                    Some("hi_bytes") => "hi_print_bytes",
                    // Duration 槽（`let d = e.timeout ?? Duration.seconds(5)`）：
                    // hi_duration 是标量 typedef，运行时入口收毫秒。
                    Some("hi_duration") => {
                        return Ok(format!("hi_print_duration_fields({arg_code}); hi_nl();"))
                    }
                    // ---- 结果聚合（`let r = f(); print(r)`）----
                    //
                    // 这一支**漏了整整一族**：方法调用 / 函数调用 / Sequence 三处的
                    // 打印分派都有 `*_result`，只有读槽没有。于是
                    // `print(Integer.parse("42"))`（内联）能过、
                    // `let r = Integer.parse("42"); print(r)` 报
                    // 「无法判断要打印的值的类型」——同一件事两处实现、漏一处的老账。
                    //
                    // 两个入口按字段展开而不是整结构体按值传（与各处的 `_fields` 同源）。
                    //
                    // **记录载荷必须挡在这些 arm 之前**：`Result<记录, JsonError>` 注册的
                    // C 类型也是 `hi_result`，而它的载荷在 `.obj`（堆上的记录实例），
                    // `.value` 恒为 0——落到 `hi_print_result` 就是**静默输出 `Ok(0)`**。
                    // 文档写死了「print(Result<记录>) 暂不支持，先 switch」，这里维持拒绝。
                    Some(ty)
                        if Self::is_result_type(ty)
                            && self.slot_record_result.contains_key(&slot.0) =>
                    {
                        return Err(
                            "ir_to_c 还不能直接打印 Result<记录, …>——请先用 switch 取出载荷"
                                .to_string(),
                        )
                    }
                    // ---- 结果聚合（`let r = f(); print(r)`）----
                    //
                    // **一张表，不在这里逐种列**：载荷怎么拆由
                    // `result_print_statement`（`result_payload_ctype` 的同一份
                    // 事实源）决定。以前这里是一长串 `Some("hi_xxx_result")` 的
                    // arm，每加一种聚合就要逐处补一条，`hi_dt_result` 与
                    // `hi_regex_result` 各漏过一次。
                    //
                    // `Result<Boolean, …>` / `Result<Duration, …>` 的 C 聚合都是
                    // `hi_result`（载荷与 `hi_int` 同形），语义却不同——判据是
                    // **声明类型**，两个标志位由调用点算好传进去。
                    Some(ty) if Self::is_result_type(ty) => {
                        return self.result_print_statement(
                            ty,
                            &arg_code,
                            self.result_payload_is_bool(&arg.value),
                            self.result_payload_is_duration(&arg.value),
                            Some(&arg.value),
                        );
                    }
                    _ => return Err("ir_to_c 无法判断要打印的值的类型".to_string()),
                }
            }
            // 方法调用的结果直接打印（`print(x.sorted())`）。
            Value::Call {
                callee: Callee::Method(name),
                recv: Some(inner),
                ..
            } => {
                let inner_ty = self.value_ctype(inner)?;
                // 类方法优先：按 class_methods 查返回类型。
                if let Some((_, method)) = self.class_methods.iter().enumerate().find(|(_, m)| {
                    let expected = if m.is_class {
                        format!("hi_cls_{}", m.owner)
                    } else {
                        m.owner.clone()
                    };
                    crate::overload::same_fn_name(&m.name, name) && expected == inner_ty
                }) {
                    return Ok(match method.ret.as_str() {
                        "hi_int" => format!("hi_print_int({arg_code}); hi_nl();"),
                        "hi_float" => format!("hi_print_float({arg_code}); hi_nl();"),
                        "const char*" => format!("hi_print_str({arg_code}); hi_nl();"),
                        "int" => format!("hi_print_bool({arg_code}); hi_nl();"),
                        other => {
                            return Err(format!("类方法 `{name}` 返回 {other}，还没有对应打印器"))
                        }
                    });
                }
                // Map 的方法返回类型依赖 V（静态表给不出），先按 `map_method_return` 分派。
                if inner_ty == "hi_map" {
                    if let Some(ret) = self.map_method_return(name, inner) {
                        // 记录：交给生成的 `hi_print_<Record>`。
                        if self.record_layouts.iter().any(|(layout, _)| *layout == ret) {
                            return Ok(format!("hi_print_{ret}({arg_code}); hi_nl();"));
                        }
                        match ret.as_str() {
                            "hi_ilist" => {
                                return Ok(format!("hi_print_ilist({arg_code}); hi_nl();"))
                            }
                            "hi_slist" => {
                                return Ok(format!("hi_print_slist({arg_code}); hi_nl();"))
                            }
                            "hi_int" => {
                                return Ok(format!("hi_print_int({arg_code}); hi_nl();"))
                            }
                            "hi_float" => {
                                return Ok(format!("hi_print_float({arg_code}); hi_nl();"))
                            }
                            "int" => {
                                return Ok(format!("hi_print_bool({arg_code}); hi_nl();"))
                            }
                            "const char*" => {
                                return Ok(format!("hi_print_str({arg_code}); hi_nl();"))
                            }
                            "hi_entries" | "hi_vlist" | "hi_rlist" => {
                                return Err(format!(
                                    "ir_to_c 打印 `{name}` 的容器分支没有接上（应该在前面就分流了）"
                                ))
                            }
                            // `print(m.get(k))`：`Map<Text, Json>` 的 V 是 Json 句柄，
                            // get 直接给出那一个句柄（缺席时是空指针）。
                            //
                            // 缺这一格时它是「`get` 返回 hi_json*，ir_to_c 还没有对应
                            // 打印器」——而解释器照常印 `9`。与读槽 / 内建调用 / `??`
                            // 三处同一入口：运行时 `hi_print_json_value`（空指针印 null，
                            // 见 cbackend_native.c）。
                            ty if is_json_ctype(ty) => {
                                return Ok(format!("hi_print_json_value({arg_code}); hi_nl();"))
                            }
                            // `set` / `remove` / `mapValues` 返回 Map：与 print(Map) 同一条。
                            "hi_map" => {
                                let value_ty = self.map_value_of(&arg.value).ok_or_else(|| {
                                    format!("ir_to_c 无法判断 `{name}` 返回的 Map 的值类型")
                                })?;
                                let printer = self.val_printer(&value_ty)?;
                                let holder = self.fresh_temp();
                                return Ok(format!(
                                    "({{ hi_map {holder} = {arg_code}; hi_print_map_fields({holder}.len, {holder}.keys, {holder}.values, {printer}); 0; }}); hi_nl();"
                                ));
                            }
                            other => {
                                return Err(format!(
                                    "`{name}` 返回 {other}，ir_to_c 还没有对应打印器"
                                ))
                            }
                        }
                    }
                }
                match Self::method_return(&inner_ty, name) {
                    Some("hi_slist") => "hi_print_slist",
                    Some("hi_ilist") => "hi_print_ilist",
                    // Bytes（ADR 0044 D2）：slice / concat / clone 的返回值。
                    Some("hi_bytes") => "hi_print_bytes",
                    // Bytes.get 返回 Integer?（hi_opt_int）；缺席时运行时就印 null。
                    Some("hi_opt_int") => "hi_print_opt_int",
                    Some("const char*") => "hi_print_str",
                    Some("hi_int") => "hi_print_int",
                    Some("hi_float") => "hi_print_float",
                    Some("int") => "hi_print_bool",
                    // `print(t.at("/zz"))`：缺席是空指针，运行时的
                    // `hi_print_json_value` 对空指针印 `null`（见 cbackend_native.c）。
                    Some(ty) if is_json_ctype(ty) => "hi_print_json_value",
                    // 结果聚合走同一张表（`result_print_statement`）：运行时没有
                    // 「整结构体」入口，一律按字段展开。
                    Some(ty) if Self::is_result_type(ty) => {
                        return self.result_print_statement(
                            ty,
                            &arg_code,
                            self.result_payload_is_bool(&arg.value),
                            self.result_payload_is_duration(&arg.value),
                            Some(&arg.value),
                        );
                    }
                    _ => {
                        return Err(format!(
                            "无法判断 `{name}` 的返回类型（接收者 C 类型 {inner_ty}）"
                        ))
                    }
                }
            }
            // `print(fib(10))`：按被调函数的返回类型选打印器。
            //
            // 容器返回值（`List<Integer>` / `List<Text>` / 记录）曾经整个漏在这里：
            // `fn mk() -> List<Integer> => [1, 2, 3]` 的 `print(mk())` 只报
            // 「无法判断返回类型」。变量形态（`let xs = mk()`）能打是因为走的是
            // 读槽分支——同一件事两处实现、漏一处的老账。这里补上同一张表里
            // 读槽分支已有的那几种（见下面 `Value::Load` 的列表分支）。
            Value::Call {
                callee: Callee::Function { name, .. },
                ..
            } => {
                let ret = self
                    .function_return(name)
                    // **内建 net 记录**（`print(Header())`）：它们是纯记录形状，
                    // 布局由 `synthesize_net_record` 在 emit 时合成——上面那行
                    // `emit_value(&arg.value)` 已经跑过，所以此刻布局一定在。
                    //
                    // 缺这一条时 `print(Header())` 报「无法判断 `Header` 的返回类型」，
                    // 而同一个值落到变量上（`let h = Header()` + `print(h)`）是通的。
                    .or_else(|| net_c_type(name).map(str::to_string))
                    .or_else(|| {
                        (name == "NetError" && !self.functions.contains(name))
                            .then(|| "hi_net_error *".to_string())
                    })
                    .ok_or_else(|| format!("ir_to_c 无法判断 `{name}` 的返回类型"))?;
                // 记录 / 类：交给生成的 `hi_print_<Record>`（读槽分支同一判据）。
                if self.record_layouts.iter().any(|(layout, _)| *layout == ret) {
                    return Ok(format!("hi_print_{ret}({arg_code}); hi_nl();"));
                }
                match ret.as_str() {
                    "hi_int" => "hi_print_int",
                    // `-> Boolean` 的 C 返回类型是 int
                    "int" => "hi_print_bool",
                    "hi_float" => "hi_print_float",
                    "const char*" => "hi_print_str",
                    "hi_ilist" => "hi_print_ilist",
                    "hi_slist" => "hi_print_slist",
                    // Bytes：`fn f() -> Bytes` 的返回值（ADR 0044 D2）。
                    "hi_bytes" => "hi_print_bytes",
                    // Integer?：函数返回的可空整数（缺席印 null）。
                    "hi_opt_int" => "hi_print_opt_int",
                    // NetError(...) 字面构造的返回值：句柄，整条打印走 runtime 入口。
                    "hi_net_error *" | "hi_net_error*" => {
                        self.used_native = true;
                        return Ok(format!("hi_print_net_error({arg_code}); hi_nl();"));
                    }
                    // 结果聚合（`-> Result<…>`）：**一张表**，见
                    // `result_print_statement`。这里曾经是一长串逐种 arm，
                    // `hi_slist_result` 与 `hi_dt_result` 各漏过一次——
                    // 漏了就落到下面的 `other` 报「还不能直接打印 f 的返回值」，
                    // 而同一段程序先绑定再打印是通的（走读槽分支）。
                    ty if Self::is_result_type(ty) => {
                        return self.result_print_statement(
                            ty,
                            &arg_code,
                            self.result_payload_is_bool(&arg.value),
                            self.result_payload_is_duration(&arg.value),
                            Some(&arg.value),
                        );
                    }
                    // Json 句柄（`fn f(s: Text) -> Json` 的 `print(f("1"))`）：
                    // 打印器与内建调用 / 读槽是**同一个** `hi_print_json_value`
                    // （`json.md:130`：`print(Json 值)` 与插值共用 `rt_json_display`）。
                    // 漏这一格的后果是「函数返回值不能打印、先绑定却能」——
                    // 与前面 `hi_fresult` / `hi_dt_result` / `hi_regex_result` 同一条老账。
                    ty if is_json_ctype(ty) => {
                        return Ok(format!("hi_print_json_value({arg_code}); hi_nl();"))
                    }
                    other => {
                        return Err(format!(
                            "ir_to_c 还不能直接打印 `{name}` 的返回值（C 类型 {other}）——请先 `let v = {name}(…)` 再 `print(v)`"
                        ))
                    }
                }
            }
            // `Sequence`（`then` 展开 / `?` 传播 / 宏体 / 值位置块）的打印：
            // **按值的 C 类型分派**，不按内层节点的形状猜。
            //
            // 这一支原来是一张形状表（字面量 / 二元各一条，其余 `_ => "hi_print_int"`），
            // 于是记录 / 类 / 列表的临时槽全部落成整数打印器：
            // `print((R(x: 5) then 1))` → `hi_print_int($then)`，C 侧把 `R` 传进
            // `hi_int` 形参，编译不过——而 LLVM 腿正常（它按生成出来的类型分派）。
            // 这与 `sequence_decl_ctype` 修的那条兜底是同一类：`value_ctype_opt` 的文档
            // 明说「不许兜成默认值」，这里就曾经兜成 `hi_print_int`。
            //
            // 能安全按类型分派的前提是：`arg_code` 已在上面由 `emit_value` 求过，
            // 所以 prelude 里的临时槽类型已经登记进 `slot_types` / `slot_kinds`
            // （`place_ctype` 因此查得到）。顺序不能反过来。
            Value::Sequence { value: inner, .. } => {
                let ty = self.value_ctype(inner)?;
                // 记录：交给生成的 `hi_print_<Name>`（与"读槽"那条同一判据）。
                // 类没有整值打印器（构造分支同样明确拒绝），所以这里只认记录布局。
                if self.record_layouts.iter().any(|(layout, _)| *layout == ty) {
                    return Ok(format!("hi_print_{ty}({arg_code}); hi_nl();"));
                }
                match ty.as_str() {
                    "hi_int" => "hi_print_int",
                    // C 的 `int` 就是语言层 Boolean（`ctype` 把 `Ty::Bool` 落成 int）。
                    "int" => "hi_print_bool",
                    "hi_float" => "hi_print_float",
                    "const char*" => "hi_print_str",
                    "hi_ilist" => "hi_print_ilist",
                    "hi_slist" => "hi_print_slist",
                    "hi_bytes" => "hi_print_bytes",
                    "hi_opt_int" => "hi_print_opt_int",
                    // 结果聚合：与其余四处同一张表（`result_print_statement`）。
                    ty if Self::is_result_type(ty) => {
                        return self.result_print_statement(
                            ty,
                            &arg_code,
                            self.result_payload_is_bool(&arg.value),
                            self.result_payload_is_duration(&arg.value),
                            Some(&arg.value),
                        );
                    }
                    other if is_json_ctype(other) => {
                        return Ok(format!("hi_print_json_value({arg_code}); hi_nl();"))
                    }
                    // NetError：命名实参构造现在会包一层 Sequence（求值顺序 prelude），
                    // 所以内联 print 会走这一支而不是 Call 分支。
                    "hi_net_error *" | "hi_net_error*" => {
                        self.used_native = true;
                        return Ok(format!("hi_print_net_error({arg_code}); hi_nl();"))
                    }
                    // 其余（类 / Map / 值槽列表 / 记录列表）运行时都没有整值打印器：
                    // **明确报错**，不兜 `hi_print_int` —— 兜默认值正是本条修掉的形态。
                    other => {
                        return Err(format!(
                            "ir_to_c 打印 Sequence 的结果时没有对应打印器（C 类型 {other}）；\
                             请先 `let v = <表达式>` 再 `print(v)`"
                        ))
                    }
                }
            }
            // 闭包调用结果：按闭包登记的形状选打印器（与 `value_ctype_opt` 同一份
            // `closure_shapes`）。一律 hi_int 只对 `x => x * 2` 成立——闭包也可能是
            // 有标注返回类型的普通函数的包装（`let f = greet`，`-> Text`）。
            Value::Call {
                callee: Callee::Closure { id, .. },
                ..
            } => match self.closure_shapes.get(&id.0).map(|(ret, _)| ret.as_str()) {
                Some("const char*") => "hi_print_str",
                Some("hi_float") => "hi_print_float",
                Some("int") => "hi_print_bool",
                Some("void") => {
                    return Err("该闭包没有返回值（-> None），不能打印".to_string())
                }
                _ => "hi_print_int",
            },
            // 内建调用结果：按 builtin_return 选打印器。
            //
            // `args` 必须从**内层**调用解构出来：写 `..` 就会命中外层 `emit_call` 的
            // `args`（print 自己的实参，只有一个、而且是个 `Value::Call`），
            // `value_is_float(Call)` 恒为 false —— `Math.abs(-7.5)` 于是按整数打印。
            Value::Call {
                callee: Callee::Builtin { owner, name },
                args,
                ..
            } => match self.builtin_return_for(owner, name, args).as_deref() {
                // ---- 结果聚合：**一张表**，见 `result_print_statement` ----
                //
                // 这里曾经是逐种 `Some("hi_xxx_result")` 的 arm。`hi_dt_result` 与
                // `hi_regex_result` **压根没登记**，于是 `print(DateTime.parse(…))` /
                // `print(Regex.compile(…))` 落到下面那条 `_ => "hi_print_int"`，产物是
                // `hi_print_int(hi_time_parse(…))`，clang 报「passing 'hi_dt_result'
                // to parameter of incompatible type 'hi_int'」。
                Some(ty) if Self::is_result_type(ty) => {
                    return self.result_print_statement(
                        ty,
                        &arg_code,
                        self.result_payload_is_bool(&arg.value),
                        self.result_payload_is_duration(&arg.value),
                            Some(&arg.value),
                    );
                }
                Some("hi_float") => "hi_print_float",
                Some("const char*") => "hi_print_str",
                Some("int") => "hi_print_bool",
                // **整数字面量必须显式登记**：这条以前靠 `_ => "hi_print_int"` 兜着，
                // 把兜底改成明确报错时就漏了它——`print(Math.abs(-7))` 当场变红
                // （`ir_path_parity` 的 15-stdlib 就是这么暴露的）。
                // 兜底改成报错的正确做法是**把兜底原本在干活的那几条显式列全**，
                // 不是只把 `_` 换掉。
                Some("hi_int") => "hi_print_int",
                // `Json.Constants.Null` 这类返回 Json 句柄的零参内建：打印走运行时。
                Some("hi_json*") => "hi_print_json_value",
                Some("void") => return Err(format!("`{owner}.{name}` 没有返回值，不能打印")),
                // `DateTime.now()` / `Time.now()` 返回 `hi_datetime`，`Duration.seconds(…)`
                // 返回 `hi_duration`：运行时各有 `hi_print_*_fields`（记录字段那条路
                // 早就在用），这里只是把内联打印接上同一批入口。
                Some("hi_datetime") => {
                    return Ok(format!(
                        "hi_print_datetime_fields({arg_code}.unix_millis, {arg_code}.offset_minutes); hi_nl();"
                    ))
                }
                Some("hi_duration") => {
                    return Ok(format!("hi_print_duration_fields({arg_code}); hi_nl();"))
                }
                // ---- 其余：**明确报错**，不兜 'hi_print_int' ----
                //
                // 兜 `hi_print_int` 的后果是把聚合塞进 `hi_int` 形参：C 侧报的是
                // ABI 类型错（离根因两跳），而「这个类型还没有打印器」才是真话。
                // 尤其 `Math.primes` / `Iter.repeat` 这类返回 `hi_ilist` 的内建：
                // 解释器那侧基准现在是确定的（`<iter>`，分配序号已从 `Value::Display`
                // 去掉），但后端把迭代器落成列表，补一条列表打印器会得到「能编过、
                // 与基准不同」——那属于 `Iter` 在后端本就有的表示偏差，比明确报错更糟。
                Some(other) => {
                    return Err(format!(
                        "ir_to_c 还不能直接打印 `{owner}.{name}` 的返回值（C 类型 {other}）——\
                         请先 `let v = {owner}.{name}(…)` 再 `print(v)`，或用 switch 取出载荷"
                    ))
                }
                None => {
                    return Err(format!(
                        "ir_to_c 无法判断内建 `{owner}.{name}` 的返回类型，不能直接打印它"
                    ))
                }
            },
            // `??` 的结果类型 = 左侧可选值的载荷类型（左值非可选时就是左值本身）。
            // 以前这里只看**右值是不是文本**，于是 `f() ?? 0`（f 返回 `Text?`）
            // 会被当成整数打印 —— 与 `value_ctype_opt` 的 `??` 分支对齐。
            Value::Binary {
                op: BinOp::Coalesce,
                ..
            } => {
                let ty = self.value_ctype(&arg.value)?;
                // 记录：`m.get(k) ?? User(...)` 的载荷是记录，交给生成的打印器。
                if self.record_layouts.iter().any(|(name, _)| *name == ty) {
                    return Ok(format!("hi_print_{ty}({arg_code}); hi_nl();"));
                }
                // Json 句柄：`m.get(k) ?? Json.Constants.Null` 的结果就是 Json。
                // 落到 `hi_print_int` 是把指针当整数打印——能编过、输出错值。
                if is_json_ctype(&ty) {
                    return Ok(format!("hi_print_json_value({arg_code}); hi_nl();"));
                }
                // Url 句柄：`Request.url ?? u` 的载荷是 `hi_url *`。
                // 缺这一格时 C 把句柄交给 `hi_print_int`，直接编译失败（net-review F2）。
                if ty == "hi_url *" || ty == "hi_url*" {
                    self.used_native = true;
                    return Ok(format!("hi_print_url_value({arg_code}); hi_nl();"));
                }
                // Duration：`Request.timeout ?? Duration.seconds(5)` 的载荷。
                if ty == "hi_duration" {
                    return Ok(format!("hi_print_duration_fields({arg_code}); hi_nl();"));
                }
                match ty.as_str() {
                    "const char*" => "hi_print_str",
                    "hi_float" => "hi_print_float",
                    "int" => "hi_print_bool",
                    // Bytes? 的 `??` 结果是载荷 Bytes（ADR 0044 D5）：走规范 `b"..."` 打印器；
                    // 缺这一格会落进 `hi_print_int`，clang 报 passing 'hi_bytes' to 'hi_int'。
                    "hi_bytes" => "hi_print_bytes",
                    _ => "hi_print_int",
                }
            }
            // 一元运算：`not` 的结果恒为语言层 Boolean（C 类型 int），
            // 其余（负号 / 正号）沿用操作数类型。
            Value::Unary { op, operand, .. } => {
                if *op == UnOp::Not {
                    "hi_print_bool"
                } else if self.value_is_float(operand) {
                    "hi_print_float"
                } else {
                    "hi_print_int"
                }
            }
            // 二元/一元运算：比较与逻辑的结果是 Boolean（C 类型 int），
            // 其余按操作数类型推断——只要有一边是 hi_float 就用浮点打印。
            Value::Binary { op, left, right, .. } => {
                if Self::op_yields_bool(*op) {
                    return Ok(format!("hi_print_bool({arg_code}); hi_nl();"));
                }
                // 文本拼接的结果必须走 hi_print_str。这里以前只在「是否浮点」之间二选一，
                // 于是 `print(a + b)`（两个 Text 相加）被当成整数打印，C 侧报
                // 「incompatible pointer to integer conversion passing 'char *'」。
                // 说不清的类型（区间一类没有值表示）仍按旧口径落整数。
                if matches!(self.value_ctype_opt(&arg.value), Some(ty) if ty == "const char*") {
                    return Ok(format!("hi_print_str({arg_code}); hi_nl();"));
                }
                let float = self.value_is_float(left) || self.value_is_float(right);
                if float { "hi_print_float" } else { "hi_print_int" }
            }
            Value::Field(place) => {
                // 字段类型：从基座的记录 / 类布局里查（Boolean 字段是 int）。
                match self.field_ctype(place).as_deref() {
                    Some("int") => "hi_print_bool",
                    Some("const char*") => "hi_print_str",
                    Some("hi_float") => "hi_print_float",
                    _ => "hi_print_int",
                }
            }
            // 值位置 switch（`print(switch j { … })`）：打印器按**分支值**的类型选，
            // 与 `emit_match_value` 取结果类型同一条判据（第一个能确定的分支）。
            Value::Match { arms, .. } => {
                let ty = arms
                    .iter()
                    .find_map(|arm| match &arm.body {
                        crate::ir::MatchBody::Value(value) => self.value_ctype_opt(value),
                        crate::ir::MatchBody::Block(block) => {
                            block.tail.as_ref().and_then(|value| self.value_ctype_opt(value))
                        }
                    })
                    .ok_or_else(|| {
                        "print 里的 switch 无法判断结果类型（分支里没有值）".to_string()
                    })?;
                // 记录 / 类：交给生成的 `hi_print_<Name>`（与读槽那条同一判据）。
                if self
                    .record_layouts
                    .iter()
                    .any(|(layout, _)| *layout == ty)
                {
                    return Ok(format!("hi_print_{ty}({arg_code}); hi_nl();"));
                }
                // 整数列表 / 文本列表：运行时各有整表打印器。
                if ty == "hi_ilist" {
                    return Ok(format!("hi_print_ilist({arg_code}); hi_nl();"));
                }
                if ty == "hi_slist" {
                    return Ok(format!("hi_print_slist({arg_code}); hi_nl();"));
                }
                match ty.as_str() {
                    "const char*" => "hi_print_str",
                    "hi_float" => "hi_print_float",
                    "int" => "hi_print_bool",
                    // `print(switch j { 1 => 10, _ => 30 })`：整数分支的结果类型是 hi_int，
                    // 以前只认布尔（int）就走兜底报错——一支整数 switch 打印不了。
                    "hi_int" => "hi_print_int",
                    "hi_json*" | "hi_json *" => "hi_print_json_value",
                    other => {
                        return Err(format!(
                            "print 里的 switch 结果类型 {other} 还没有打印器"
                        ))
                    }
                }
            }
            // 赋值表达式：值就是写进去的值，打印器按**目标位置**的 C 类型选。
            Value::Assign { target, .. } => match self.place_ctype(target).as_deref() {
                Some("const char*") => "hi_print_str",
                Some("hi_float") => "hi_print_float",
                Some("int") => "hi_print_bool",
                _ => "hi_print_int",
            },
            // 记录 / 类构造（`print(Point(x: 3, y: 4))`）：`Callee::Construct` 不在上面的
            // `Function` / `Method` 臂里，漏了它就是「尚未支持打印该表达式」——而变量形态
            // （`let p = Point(…)` + `print(p)`）走 `Load(槽)` 一直是对的。
            Value::Call {
                callee: Callee::Construct(..),
                ..
            } => {
                let ty = self.value_ctype(&arg.value)?;
                if self.record_layouts.iter().any(|(layout, _)| *layout == ty) {
                    return Ok(format!("hi_print_{ty}({arg_code}); hi_nl();"));
                }
                return Err(format!(
                    "ir_to_c 还不能打印 {ty} 的实例：只给记录生成了 hi_print_ 打印器，类还没有"
                ));
            }
            // 兜底：改走**类型分派**（与 LLVM 侧同一条判据：先求值、再按值的类型选打印器）。
            //
            // 形状分派天生漏项——每加一种表达式形态（表达式 if、comptime、元组后的新种类）
            // 都要在这里补一支，漏了就报「尚未支持打印该表达式」，而同一段程序在 LLVM
            // 上跑得好好的。类型是可推断的（`print_ctype`），就让类型来选。
            //
            // 仍然**只认有对应打印器的类型**：说不清 / 没有整表打印器（`hi_rlist` 等）
            // 一律明确报错，不许退回 `hi_print_int` 把指针低位印出来。
            other => {
                let Some(ty) = self.print_ctype(&arg.value) else {
                    return Err(format!(
                        "ir_to_c 尚未支持打印该表达式（无法推断 C 类型）：{other:?}"
                    ));
                };
                // 记录 / 类：交给生成的 `hi_print_<Name>`（类还没有，明确报错）。
                if self.record_layouts.iter().any(|(layout, _)| *layout == ty) {
                    return Ok(format!("hi_print_{ty}({arg_code}); hi_nl();"));
                }
                // Json 句柄：与 `Value::Load(Place::Slot)` 那一支同一个入口。
                // 缺这一格时 `print(js[0])`（js 是 List<Json>）报「尚未支持打印该表达式」
                // ——类型判得出、打印分派没有对应格。
                if is_json_ctype(&ty) {
                    return Ok(format!("hi_print_json_value({arg_code}); hi_nl();"));
                }
                // `Url` 句柄：与解释器 `Value::Display` 的 `Url {{ … }}` 逐字节一致。
                if ty == "hi_url *" || ty == "hi_url*" {
                    self.used_native = true;
                    return Ok(format!("hi_print_url_value({arg_code}); hi_nl();"));
                }
                // `NetError` 整条打印：`hi_print_net_error` 与解释器 `Value::Display`
                // 的 `NetError { kind: …, url: …, status: …, detail: … }` 逐字节一致
                // （`cbackend_native.c`）。缺这一支时 `print(e)` 报「无法判断要打印的值的类型」。
                if ty == "hi_net_error *" || ty == "hi_net_error*" {
                    self.used_native = true;
                    return Ok(format!("hi_print_net_error({arg_code}); hi_nl();"));
                }
                // 结果聚合（含 `Result<Url, NetError>`）：同一张表，不在各处分列。
                if Self::is_result_type(&ty) {
                    return self.result_print_statement(
                        &ty,
                        &arg_code,
                        self.result_payload_is_bool(&arg.value),
                        self.result_payload_is_duration(&arg.value),
                            Some(&arg.value),
                    );
                }
                return match ty.as_str() {
                    "hi_ilist" => Ok(format!("hi_print_ilist({arg_code}); hi_nl();")),
                    "hi_slist" => Ok(format!("hi_print_slist({arg_code}); hi_nl();")),
                    "const char*" => Ok(format!("hi_print_str({arg_code}); hi_nl();")),
                    "hi_float" => Ok(format!("hi_print_float({arg_code}); hi_nl();")),
                    // Boolean 在 C 侧是 int。
                    "int" => Ok(format!("hi_print_bool({arg_code}); hi_nl();")),
                    "hi_int" => Ok(format!("hi_print_int({arg_code}); hi_nl();")),
                    other_ty => Err(format!(
                        "ir_to_c 尚未支持打印该表达式（推断出的 C 类型：{other_ty}）：{other:?}"
                    )),
                };
            }
        };
        Ok(format!("{printed}({arg_code}); hi_nl();"))
    }

    /// 语言层 `Option` 的 C 聚合类型（打印用）：`hi_opt_int` / `hi_opt_str`。
    ///
    /// 三个返回值：
    ///
    /// - `Ok(Some(ty))` —— 这是可选值，用 `ty` 这套打印器（缺失印 `null`）；
    /// - `Ok(None)` —— 不是可选值，调用方按原来的载荷分派；
    /// - `Err(…)` —— **是**可选值，但没有对应的打印器（`Number?` / `Boolean?` /
    ///   记录 / Json）。必须报错：退回载荷打印就是静默错值（缺失印零值）。
    ///
    /// `Map.get` 要单独判：C 侧它的**值形态是裸载荷**（缺失给 V 的零值，见
    /// `map_method_code`），可选形态只在打印 / `??` 处临时构造一次。
    /// 其余三处（`Integer.tryParse` / `Process.get` / `JsonError.position`）
    /// 求值本身就是聚合，直接看 `value_ctype` 即可。
    fn option_print_ctype(&self, value: &Value) -> Result<Option<String>, String> {
        if let Value::Call {
            callee: Callee::Method(method),
            recv: Some(receiver),
            ..
        } = value
        {
            if crate::overload::same_fn_name(method, "get")
                && self.value_ctype(receiver)?.as_str() == "hi_map"
            {
                // 可选形态的**唯一判决**在 `value_optional_ctype`（与落位 / 声明同一份），
                // 这里只负责「没有可选表示时怎么报」——打印器缺失比落位失败更早暴露。
                return match self.value_optional_ctype(value) {
                    Some(optional) => Ok(Some(optional)),
                    None => {
                        let value_ty = self.require_map_value(receiver, "get")?;
                        // **例外：V 是 Json 句柄**——它没有可选聚合，但裸句柄本身
                        // 就是正确表示：缺席 = 空指针，运行时的 `hi_print_json_value`
                        // 对空指针印 `null`（cbackend_native.c），与解释器 `get`
                        // 缺失给 `null` 同一条。走「载荷零值」那条才会静默印错。
                        //
                        // 放行（`Ok(None)`）之后由下面方法调用的打印分派按
                        // `is_json_ctype` 选 `hi_print_json_value`，不在这里另发代码。
                        if is_json_ctype(&value_ty) {
                            return Ok(None);
                        }
                        Err(format!(
                            "ir_to_c 还没有 `Map<Text, {value_ty}>.get` 缺失值的打印器：解释器缺失时印 `null`，\
                             按载荷打印会静默印成零值。请先用 `??` 给出缺省值"
                        ))
                    }
                };
            }
        }
        match self.value_ctype_opt(value).as_deref() {
            Some(ty) if Self::optional_payload(ty).is_some() => Ok(Some(ty.to_string())),
            _ => Ok(None),
        }
    }

    /// 把「语言层可选值」求值成 C 聚合（`hi_opt_int` / `hi_opt_str`）。
    ///
    /// 除 `Map.get` 之外的值求值本身就是聚合，直接 `emit_value`。
    /// `Map.get` 要额外造一次「命中标志 + 载荷」——与 `??` 的语句表达式同一形状
    /// （见 `emit_value` 的 Map.get 分支），只是这里把结果包成聚合而不是当场拆开。
    /// 未命中时载荷是零值槽的内容，`has == 0` 时打印器不会读它。
    fn emit_option_value(&mut self, value: &Value, opt_ty: &str) -> Result<String, String> {
        if let Value::Call {
            callee: Callee::Method(method),
            recv: Some(receiver),
            args,
            ..
        } = value
        {
            if crate::overload::same_fn_name(method, "get")
                && self.value_ctype(receiver)?.as_str() == "hi_map"
            {
                let receiver_code = self.emit_value(receiver)?;
                let key = match args.first() {
                    Some(arg) => self.emit_value(&arg.value)?,
                    None => return Err("Map.get 缺少键".to_string()),
                };
                let value_ty = self.require_map_value(receiver, "get")?;
                let holder = self.fresh_temp();
                let slot = self.fresh_temp();
                let found = self.fresh_temp();
                let unboxed = self.unbox_value(&value_ty, &slot)?;
                return Ok(format!(
                    "({{ hi_map {holder} = {receiver_code}; hi_val {slot} = {{ 0, 0, 0.0, 0 }}; hi_int {found} = hi_map_try_get_ptr({holder}.len, {holder}.keys, {holder}.values, {key}, &{slot}); ({opt_ty}){{ {found}, {unboxed} }}; }})"
                ));
            }
        }
        self.emit_value(value)
    }

    /// 值位置的 `print(<可选值>)`：缺失印 `null`，命中印载荷。
    fn emit_print_option(&mut self, value: &Value, opt_ty: &str) -> Result<String, String> {
        let code = self.emit_option_value(value, opt_ty)?;
        // n08：可空 Map 的值槽打印器由 V 决定，不能像标量那样选一个固定运行时入口。
        // 先落一个临时聚合再拆字段（不按值跨边界传聚合），缺失时由运行时印 null。
        if opt_ty == "hi_opt_map" {
            let value_ty = self.map_value_of(value).ok_or_else(|| {
                "ir_to_c 无法确定要打印的可空 Map 的值类型（V 未登记）：请给该 Map 落到一个带类型标注的变量上（let m: Map<Text, Integer>? = …）"
                    .to_string()
            })?;
            let printer = self.val_printer(&value_ty)?;
            let holder = self.fresh_temp();
            return Ok(format!(
                "({{ hi_opt_map {holder} = {code}; hi_print_opt_map_fields({holder}.has, {holder}.value.len, {holder}.value.keys, {holder}.value.values, {printer}); }}); hi_nl();"
            ));
        }
        // 三个 net 记录字段的新可空聚合：url / duration 走 runtime 入口；
        // header / tls 是生成的记录布局，直接展开成 if 分支调用对应记录打印器
        // （C 语句表达式作为打印语句，先落临时量避免重复求值）。
        match opt_ty {
            "hi_opt_url" => return Ok(format!("hi_print_opt_url({code}); hi_nl();")),
            "hi_opt_duration" => return Ok(format!("hi_print_opt_duration({code}); hi_nl();")),
            "hi_opt_header" | "hi_opt_tls" => {
                let inner = if opt_ty == "hi_opt_header" { "hi_net_Header" } else { "hi_net_Tls" };
                let holder = self.fresh_temp();
                return Ok(format!(
                    "({{ {opt_ty} {holder} = {code}; if ({holder}.has) {{ hi_print_{inner}({holder}.value); }} else {{ hi_print_str(\"null\"); }} }}); hi_nl();"
                ));
            }
            _ => {}
        }
        let printer = match opt_ty {
            "hi_opt_int" => "hi_print_opt_int",
            "hi_opt_str" => "hi_print_opt_str",
            "hi_opt_float" => "hi_print_opt_float",
            "hi_opt_bool" => "hi_print_opt_bool",
            // 值槽列表的取值：按 kind 精确印（Int 印 1，Float 印 1.5）。
            "hi_opt_val" => "hi_print_opt_val",
            // n01：可空标量列表（缺失印 null，命中印列表）。
            "hi_opt_ilist" => "hi_print_opt_ilist",
            "hi_opt_slist" => "hi_print_opt_slist",
            "hi_opt_bytes" => "hi_print_opt_bytes",
            other => return Err(format!("ir_to_c 没有可选值 {other} 的打印器")),
        };
        Ok(format!("{printer}({code}); hi_nl();"))
    }

    /// 结果聚合 → 一条完整的打印语句。`None` = 这个 C 类型不是结果聚合。
    ///
    /// **载荷怎么拆由 `result_payload_ctype` 决定，这里不另列一张表。**
    /// 那一张表是「结果聚合 → Ok 载荷 C 类型」的唯一事实源：`hi_slist_result` 的
    /// 载荷是 `hi_slist`（结构体，要拆 len / items）、`hi_dt_result` 是
    /// `hi_datetime`（要拆 unix_millis / offset_minutes）、`hi_regex_result` 是
    /// `hi_regex *`（运行时**没有**打印器）。以前每个打印分支各自 `match` 一遍
    /// 聚合名，于是每加一种聚合就要在四五个地方各补一条——`hi_dt_result` 与
    /// `hi_regex_result` 就各漏了一次，漏的那一处落进 `_ => "hi_print_int"`，
    /// 产物是 `hi_print_int(hi_time_parse(...))`，clang 报
    /// 「passing 'hi_dt_result' to parameter of incompatible type 'hi_int'」。
    ///
    /// 现在判据只有「是不是结果聚合」（`is_result_type`）+ 载荷表，
    /// 漏登记的表现是**生成期的可读报错**，不是 clang 的 ABI 报错。
    ///
    /// `bool_payload` / `duration_payload` 只对 `hi_result` 有意义——
    /// `Result<Boolean, …>` 与 `Result<Duration, …>` 的 C 聚合都是 `hi_result`
    /// （载荷与 `hi_int` 同形），语义却不同，只能靠**声明类型**（调用方判）区分。
    fn result_print_statement(
        &mut self,
        ctype: &str,
        code: &str,
        bool_payload: bool,
        duration_payload: bool,
        source: Option<&Value>,
    ) -> Result<String, String> {
        if !Self::is_result_type(ctype) {
            return Err(format!("ir_to_c 的内部判据不一致：{ctype} 不是结果聚合"));
        }
        let payload = Self::result_payload_ctype(ctype);
        match (ctype, payload) {
            // `Result<Boolean, …>` / `Result<Duration, …>`：同一个 C 聚合，两种语义。
            ("hi_result", _) if bool_payload => Ok(format!(
                "hi_print_bool_result_fields({code}.is_err, {code}.value, {code}.error); hi_nl();"
            )),
            ("hi_result", _) if duration_payload => Ok(format!(
                "hi_print_duration_result_fields({code}.is_err, {code}.value, {code}.error); hi_nl();"
            )),
            ("hi_result", _) => Ok(format!(
                "hi_print_result_fields({code}.is_err, {code}.value, {code}.error); hi_nl();"
            )),
            ("hi_fresult", _) => Ok(format!(
                "hi_print_fresult_fields({code}.is_err, {code}.value, {code}.error); hi_nl();"
            )),
            ("hi_str_result", _) => Ok(format!(
                "hi_print_str_result_fields({code}.is_err, {code}.value, {code}.error); hi_nl();"
            )),
            // 字段名是 `text` 而不是 `value`（0034 §1），且 Err 侧还有 path / position。
            ("hi_json_str_result", _) => Ok(format!(
                "hi_print_json_str_result_fields({code}.is_err, {code}.text, {code}.error); hi_nl();"
            )),
            ("hi_json_result", _) => Ok(format!(
                "hi_print_json_result_fields({code}.is_err, {code}.value, {code}.error); hi_nl();"
            )),
            // 载荷是结构体：运行时只收拆开的 len / items。
            ("hi_slist_result", _) => Ok(format!(
                "hi_print_slist_result_fields({code}.is_err, {code}.value.len, {code}.value.items, {code}.error); hi_nl();"
            )),
            // `Result<List<Integer>, …>`：载荷是 `hi_ilist`，同样只收拆开的 len / items。
            ("hi_ilist_result", _) => Ok(format!(
                "hi_print_ilist_result_fields({code}.is_err, {code}.value.len, {code}.value.items, {code}.error); hi_nl();"
            )),
            // `Result<Bytes, …>`：载荷是 hi_bytes，同样只收拆开的 len / data。
            ("hi_bytes_result", _) => Ok(format!(
                "hi_print_bytes_result_fields({code}.is_err, {code}.value.len, {code}.value.data, {code}.error); hi_nl();"
            )),
            // `Result<List<Number|Boolean>, …>`：载荷是 `hi_vlist`（值槽列表）。
            // 运行时按**动态标签**印元素——Number 的列表里可以有 Integer 标签的 1。
            ("hi_vlist_result", _) => Ok(format!(
                "hi_print_vlist_result_fields({code}.is_err, {code}.value.len, {code}.value.items, {code}.error); hi_nl();"
            )),
            // `Result<List<记录>, …>`：载荷是 `hi_rlist`，打印要元素打印器回调。
            // 键取自**声明处**（`result_rlist_key`），不是按值猜。
            ("hi_rlist_result", _) => {
                let key = source
                    .and_then(|value| self.result_rlist_key(value))
                    .ok_or_else(|| {
                        "ir_to_c 无法判断 Result<List<记录>> 的元素类型：请把结果落到带类型标注的变量上"
                            .to_string()
                    })?;
                let printer = self.rlist_val_printer(&key)?;
                Ok(format!(
                    "hi_print_rlist_result_fields({code}.is_err, {code}.value.len, {code}.value.items, {code}.error, {printer}); hi_nl();"
                ))
            }
            // 载荷是 `hi_datetime`：运行时只收拆开的两个标量。
            ("hi_dt_result", _) => Ok(format!(
                "hi_print_dt_result_fields({code}.is_err, {code}.value.unix_millis, {code}.value.offset_minutes, {code}.error); hi_nl();"
            )),
            // 载荷是**不透明指针**（`hi_regex *`），打印器不解引用它：语言层
            // `Value::Regex` 的 Display 是常量 `<regex>`（`value.rs:160`，分配序号
            // 已按 c962899 去掉），运行时那侧的 `hi_print_regex_result_fields`
            // 也只按 `is_err` 分派、Ok 侧写死同一段文本——基准是确定的。
            // 以前这一支明确拒绝（理由是「补它要动 hi_regex 运行时」）；现在
            // 打印器已经落在 `cbackend_native.c`，与其余结果聚合同一条口径。
            ("hi_regex_result", _) => Ok(format!(
                "hi_print_regex_result_fields({code}.is_err, {code}.value, {code}.error); hi_nl();"
            )),
            // `Result<Url, NetError>`：Ok 是 `hi_url *`、Err 是 `hi_net_error *`，
            // 两者都由 `cbackend_native.c` 的打印器展开（与解释器 `Value::Display` 逐字节一致）。
            ("hi_url_result", _) => Ok(format!(
                "hi_print_url_result_fields({code}.is_err, {code}.value, {code}.error); hi_nl();"
            )),
            // 仍未登记的结果聚合：明确报错——比「能编过、输出与基准不同」好，
            // 也让用户看到「先 switch 取出载荷」而不是 clang 的类型错。
            _ => Err(format!(
                "ir_to_c 还不能打印结果聚合 {ctype}（运行时没有对应的 `hi_print_*_result_fields` 入口）——请先用 switch 取出载荷"
            )),
        }
    }

    /// 用户函数在产物里的名字：**只做精确查表**。
    ///
    /// 这里曾经还有一层「原样查不到就按连字符映射编码后再查」的兜底
    /// （`4ff0883` 为 `mutual_recursion` 加的，`is-odd` → `is_odd`）。它现在的
    /// 存在理由已经消失，所以删掉；删它的理由比当初加它更重要：
    ///
    /// - 当初之所以需要，是因为 `lower::encode_mir_names` 用 `_ => {}` 兜 `Stmt`
    ///   的未列变体，把 `Stmt::Return` 里的调用点静默跳过——**声明**编码了、**调用点**
    ///   没编码，生成侧只好替下降阶段猜一次；
    /// - `a2fdb15` 把 `_ => {}` 改成逐一枚举 13 个语句变体之后，MIR 里调用点与声明
    ///   已经是同一个名字（`lower` 的 `return_call_site_is_encoded_like_its_declaration`
    ///   钉住这一点）。兜底便成了**同一份映射的第二处实现**——今天反复出现的那类缺陷：
    ///   下降侧映射再变一次时，这里会按旧映射把漏掉的调用点「修」成看似能编过的产物，
    ///   彩色产物掩盖真正的缺口。
    ///
    /// 于是：查不到就是查不到。那是下降阶段的缺口，应当以「未知函数」的形式暴露，
    /// 而不是在生成阶段被猜过去。
    ///
    /// 相邻的一条缺口——**记录在案、未修**（不是本路径能单方面修的）：
    ///
    /// `Callee::Method` / `Callee::Construct` 的名字**不参与编码**（见
    /// `lower::encode_mir_names` 上的同一段说明）：内建方法按字面量分派，
    /// 构造名与 `Ty::Named` 共用原始类型名。要改必须连 `Ty` 的名字编码一起改，
    /// 只改一半会让「声明编码了、构造没编码」的分裂静默通过。
    ///
    /// 捕获闭包已经支持（见 `capturing_closures` 与模块头文档）；仍未支持的三个边角
    /// 都是**明确报错**，不会静默出错：闭包返回 `Unknown` 类型（列表 / 文本）、
    /// 别名槽里的闭包作实参（F-3，要 `lower` 先认「槽里存的是闭包」）、
    /// 捕获闭包作 `map` / `filter` / `fold` 的回调（运行时回调位置没有环境）。
    fn function_name(&self, name: &str) -> Option<String> {
        // extern 的调用点落到 shim 上（ADR 0043）：宿主符号的形状是
        // name(hn_ctx *cx, …, R *out)，内部调用点写的却是 name(a0, …)。
        if let Some(shim) = self.extern_shims.get(name) {
            return Some(shim.clone());
        }
        if self.functions.contains(name) {
            return Some(name.to_string());
        }
        None
    }

    /// 用户函数的返回 C 类型（名字按 `function_name` 归一）。
    fn function_return(&self, name: &str) -> Option<String> {
        let actual = self.function_name(name)?;
        self.function_returns.get(&actual).cloned()
    }

    /// 二元运算符的结果是不是**语言层 Boolean**（C 类型 `int`）。
    ///
    /// 比较与逻辑的结果类型与操作数无关，一律是 Boolean——打印时必须走
    /// `hi_print_bool`，落到 `hi_print_int` 就会与解释器的 true/false 分裂。
    fn op_yields_bool(op: BinOp) -> bool {
        matches!(
            op,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
                | BinOp::And | BinOp::Or | BinOp::IsNot
        )
    }

    /// 这个 C 类型是不是「长度存在第 0 槽」的容器（列表 / 映射族）。
    ///
    /// 语言层的 `.length` 在这些类型上**不是 C 字段访问**：运行时的布局是
    /// `{ len, items… }`，生成侧把它翻成 `.len`。所以「这个字段叫什么、是什么类型」
    /// 在同一条判据上，**判型侧（`field_ctype`）与生成侧（`emit_place`）必须共用这张表**。
    ///
    /// 只写在生成侧时，类型查询那条路（表达式位置取字段：`[1,2,3].length`、
    /// `xs.length + 1`）会把 `.length` 当成「不认识的记录字段」判成 `None`，
    /// 于是报「无法判断该值的 C 类型」——而生成侧明明知道怎么发。
    /// 反过来只写在判型侧，就是「类型判得出、代码发不出」。两边同源才不会分裂。
    fn container_length_ctype(ty: &str) -> bool {
        matches!(
            ty,
            "hi_ilist" | "hi_slist" | "hi_vlist" | "hi_rlist" | "hi_entries" | "hi_map"
                // `hi_bytes` 的表示也是 `{ len, … }`（ADR 0044 D3），`.length` 因此同一条生成
                | "hi_bytes"
        )
    }

    /// 记录 / 类字段在 C 里的类型（按基座的布局查）。
    ///
    /// 字段读取（`r.flag`）的类型不能靠猜：Boolean 字段是 `int`，整数是 `hi_int`，
    /// 猜错的表现就是打印时选错打印器。
    fn field_ctype(&self, place: &Place) -> Option<String> {
        let Place::Field(base, name) = place else {
            return None;
        };
        // 基座类型一律走 `place_ctype`：它认识槽、字段**与下标**。
        // 只认槽 + 字段时，`users[0].name`（下标基座）一律落 `None`，
        // 于是「记录列表里取字段」在类型判决这一层就被判成「不知道」——
        // 而生成侧其实已经能发 `(*(const User *)hi_rlist_get(...)).name`。
        let base_ty = self.place_ctype(base)?;
        // `Header.length`：条目数（解释器 `net::header_length`）。
        // 它不是存储字段——C 里只有 `entries` 一个成员，长度要从列表取。
        if base_ty == "hi_net_Header" && name == "length" {
            return Some("hi_int".to_string());
        }

        // `NetError` 也不是记录：C 侧是 `cbackend_native.c` 里写死的 `hi_net_error`。
        //
        // 三个 `Text` 字段 + 一个 `Integer?`。缺这一支时 `Err(e) => print(e.kind)`
        // 报「ir_to_c 无法判断该值的 C 类型（生成侧需要它来选类型 / 打印器）」——
        // 与 `hi_json_error` 当初缺同一格是同一类缺口（判型侧少一条）。
        // 载荷按指针绑定（`hi_net_error *`），所以判据要认带星号的形式。
        if base_ty == "hi_net_error" || base_ty == "hi_net_error *" {
            return match name.as_str() {
                "kind" | "url" | "detail" => Some("const char*".to_string()),
                // `status` 是 `Integer?`：与 `JsonError.position` 同一个可选整数表示。
                "status" => Some("hi_opt_int".to_string()),
                _ => None,
            };
        }
        // `JsonError` 不是记录（C 侧是运行时里写死的 `hi_json_error`），布局表里没有它。
        //
        // `position` 是**可选**的（字符串 / 树解析成功时没有位置，解释器印 `null`），
        // 所以它的 C 类型是 `hi_opt_int` 而不是裸整数——取值见 `emit_place` 的同一分支。
        if base_ty == "hi_json_error" {
            return match name.as_str() {
                "message" | "path" => Some("const char*".to_string()),
                "position" => Some("hi_opt_int".to_string()),
                _ => None,
            };
        }
        // `Url` 句柄：字段不是 C 结构体成员，而是 `hi_url_str_field` /
        // `hi_url_str_optional` 一类运行时的返回值。类型按语言层声明（net.md 的
        // 字段表）：`scheme` / `host` / `path` 是 `Text`；`userinfo` / `query` / `fragment`
        // 是 `Text?`；`port` 是 `Integer?`——与解释器 `to_value` 里 `Value::Str` /
        // `Value::Null` 的分布逐项对应。
        if base_ty == "hi_url *" || base_ty == "hi_url*" {
            return match name.as_str() {
                "scheme" | "host" | "path" => Some("const char*".to_string()),
                // `Text?`：可空文本聚合（与 `hi_opt_str` 同构）。
                "userinfo" | "query" | "fragment" => Some("hi_opt_str".to_string()),
                // `Integer?`：可空整数聚合（与 `hi_opt_int` 同构）。
                "port" => Some("hi_opt_int".to_string()),
                _ => None,
            };
        }
        // JSON 无类型树句柄：`fields.length` 是**问运行时长度**，不是读 C 字段。
        // 这样的基座在 C 里是不透明指针（没有 `.len`），所以类型只能在这里判。
        if is_json_ctype(&base_ty) {
            return match name.as_str() {
                "length" => Some("hi_int".to_string()),
                _ => None,
            };
        }
        // 容器的 `.length`：语言层类型恒为 Integer（C 里是 `len` 字段）。
        //
        // 以前这一支只存在于生成侧（`emit_place`），判型侧没有，于是
        // 「表达式位置取字段」这条查类型的路判不出：
        // `print([1, 2, 3].length)`（字面量先落临时槽 → `Value::Sequence` 的类型分派）
        // 和 `print(xs.length + 1)`（二元运算要先判「是不是文本拼接」）都报
        // 「无法判断该值的 C 类型」。`print(xs.length)` 只是**碰巧**过了：
        // 它对 `Value::Field` 的打印器选择有一条 `_ => hi_print_int` 的兜底。
        // 判据与生成侧同一份：`container_length_ctype`。
        if name == "length" && Self::container_length_ctype(&base_ty) {
            return Some("hi_int".to_string());
        }
        // n01：可空标量列表的 `.length` 是载荷列表的长度（非空时）。生成侧
        // 走带判空的运行时入口——null 接收者报运行时错误，不静默读成 0。
        if name == "length" && matches!(base_ty.as_str(), "hi_opt_ilist" | "hi_opt_slist" | "hi_opt_map") {
            return Some("hi_int".to_string());
        }
        // 结果聚合的字段：`t.value`（Ok 载荷）/ `t.error`（Err 文本）/ `t.is_err`。
        //
        // 缺这一支的后果是 `expr?` 的**载荷类型整个判不出来**：`lower_try` 把
        // `DateTime.parse(s)?` 展开成「临时槽 + PropagateIfErr + `t.value`」，
        // 而 `t.value` 落进本函数后查不到 `hi_dt_result` 的布局（它不是用户记录），
        // 于是返回 `None` → 调用方按 `hi_int` 落 → `hi_int t = hi_t1.value;`
        // 而 `hi_t1.value` 是 `hi_datetime`。三种载荷各错一次：
        // `hi_dt_result` / `hi_regex_result` / `hi_json_result`。
        // 只判**真实存在的 C 字段**：`hi_json_result` 的 Err 在 `switch` 里会被
        // 重组成 `hi_json_error` 聚合，但那件事归 `payload_field` / `bind_payload`，
        // 不是字段直读——`t.error` 在 C 里就是一个 `const char*` 成员。
        // 在这里把它答成 `hi_json_error` 会让「能生成」与「判型」两处说法不一。
        if Self::is_result_type(&base_ty) {
            return match name.as_str() {
                "value" => Some(self.result_value_ctype(base, &base_ty)),
                "text" => Some("const char*".to_string()),
                "error" => Some("const char*".to_string()),
                "is_err" => Some("int".to_string()),
                _ => None,
            };
        }
        // `hi_datetime` 的**派生属性**（`t.zone` / `t.unix` / `t.unixMillis`）：
        // 它们不是存储字段，取值要走运行时函数（见 `emit_place` 的同一张表）。
        //
        // 缺这一支时判型阶会说「不知道」，而生成侧其实拼得出
        // `hi_time_zone_name(t)`——两处各少一条就是「能生成但判不出类型」。
        // `offsetMinutes` / `unixMillis` 是存储字段，C 里就是那两个成员。
        if base_ty == "hi_datetime" {
            return match name.as_str() {
                "zone" => Some("const char*".to_string()),
                "unix" | "unixMillis" => Some("hi_int".to_string()),
                "offsetMinutes" => Some("hi_int".to_string()),
                _ => None,
            };
        }
        // `MapEntry`：结构体字段是 `key` + `hi_val value`，但对外 `entry.value`
        // 的类型是 V（要按 V 拆箱，见 `emit_place` 的同一分支）。
        if base_ty == "MapEntry" {
            return match name.as_str() {
                "key" => Some("const char*".to_string()),
                "value" => match &**base {
                    Place::Slot(slot) => self.entry_values.get(&slot.0).cloned(),
                    _ => None,
                },
                _ => None,
            };
        }
        let layouts = if base_ty.starts_with("hi_cls_") {
            &self.class_layouts
        } else {
            &self.record_layouts
        };
        layouts
            .iter()
            .find(|(layout, _)| *layout == base_ty)
            .and_then(|(_, fields)| fields.iter().find(|(n, _)| n == name))
            .map(|(_, ctype)| ctype.clone())
    }

    /// 登记「Ok 载荷是记录」的结果槽：C 类型是 `hi_result`，两条载荷都读 `.obj`。
    fn register_record_result(
        &mut self,
        slot: crate::ir::SymbolId,
        name: &str,
        record: &str,
        ty: Option<&crate::ir::Ty>,
    ) {
        self.slot_types.insert(slot.0, "hi_result".to_string());
        self.names.insert(slot.0, name.to_string());
        self.slot_record_result.insert(slot.0, record.to_string());
        if let Some(ty) = ty {
            self.slot_result_ty.insert(slot.0, ty.clone());
        }
        self.declared.insert(slot.0);
    }

    /// 登记「这个槽承载 `Result<记录, …>`」：Ok 记录名 **+ 完整声明类型**。
    ///
    /// 两个投影在同一处写，是为了不出现「记录名登记了、Err 形态没登记」的半截状态：
    /// 绑定 `Err(e)` 时两者缺一不可——记录名决定走 `.obj`，声明类型决定 `.obj`
    /// 里装的是 `hi_json_error` 还是用户记录，或者根本是 `.error` 里的文本。
    fn note_result_of_ty(&mut self, slot: crate::ir::SymbolId, ty: &crate::ir::Ty) {
        if let Some(record) = self.record_result_target(ty) {
            self.slot_record_result.insert(slot.0, record);
            self.slot_result_ty.insert(slot.0, ty.clone());
        }
    }

    /// 从**声明的类型**登记「Ok 载荷是记录」的结果槽（形参）。
    ///
    /// 与 `note_map_value_of_ty` 同一件事、同一条理由：这张表（`slot_record_result`）
    /// 以前只由 `Stmt::Decl` 的 `record_result_target` 填，而
    /// `fn pick(r: Result<Order, JsonError>) => switch r { Ok(o) => o.id }`
    /// 的形参不是任何 `Decl`——载荷于是按普通 `.value`（`hi_int`）绑定，
    /// 生成 `hi_int o = ...`，随后 `o.id` 在 C 侧报
    /// `member reference base type 'hi_int' is not a structure or union`。
    ///
    /// 判据与声明路径**同一份**（`record_result_target`）：声明类型是
    /// 同一条事实的另一种写法，不是更强的来源。**已有登记不覆盖**——
    /// `Decl` 那一头可能已经写了更具体的记录名。
    fn note_record_result_of_ty(&mut self, slot: crate::ir::SymbolId, ty: &crate::ir::Ty) {
        if self.slot_record_result.contains_key(&slot.0) {
            return;
        }
        self.note_result_of_ty(slot, ty);
    }

    /// 生成侧的一个新临时量名（`hi_tN`），与下降阶段共用同一个编号空间。
    fn fresh_temp(&mut self) -> String {
        self.temp_seq += 1;
        format!("hi_t{}", self.temp_seq)
    }

    /// `Result<记录, JsonError>` 注解 → 记录名。
    ///
    /// 命中意味着这个结果槽的两条载荷都在 `.obj` 里：Ok 是堆上的记录实例
    /// （`hi_result_record_box` 分配的那块），Err 是 `hi_json_error`。
    /// 不命中就按普通的 `hi_result` 族处理（`.value` / `.error`）。
    /// 给 net 的**纯记录形状**内建（`Header` / `HeaderEntry`）合成 C 布局。
    ///
    /// 它们不在 `mir.types` 里（解释器侧是 `Value::Record` 的动态字段表），
    /// 所以 `record_layouts` / `record_declared` 都没有它们。字段类型全都能用
    /// 语言层的 `Ty` 表达，因此合成一份与用户记录**完全同形**的布局即可——
    /// 打印器、字段读写、列表元素键全部复用既有路径，不新增任何机制。
    ///
    /// `Url` / `NetError` **不在这里**：它们走各自的不透明句柄（`hi_url` /
    /// `hi_net_error`），合成记录会与既有表示打架。`Request` / `Response` / `Tls`
    /// 是 P2 的三路承诺（#27 Option B），字段全部落可空聚合；它们不再承载任何
    /// 网络调用——`fetch` / `resolve` / `stream` 仍是 0030 D8 的 C 级。
    /// 类型位置**只引用、不构造**内建 net 记录时也要先合成布局（net-review F4）。
    ///
    /// 否则 `fn takes(r: Request)` 的形参走 `param_ctype` 的兜底落成 `hi_int`
    /// （静默降型），而 LLVM 侧的类型是 `%Request`——两个后端对同一份源码给出不同
    /// 的签名。预扫描只看**声明类型**，不扫表达式；构造调用另有自己的按需合成。
    fn prepare_net_record_types(&mut self, mir: &Mir) -> Result<(), String> {
        let mut names = std::collections::BTreeSet::new();
        for (_, ty) in mir.all_slot_types() {
            collect_builtin_net_record_names(&ty, &mut names);
        }
        for function in &mir.functions {
            for (_, _, ty) in &function.params {
                collect_builtin_net_record_names(ty, &mut names);
            }
            collect_builtin_net_record_names(&function.ret, &mut names);
        }
        for layout in &mir.types {
            for field in &layout.fields {
                collect_builtin_net_record_names(&field.ty, &mut names);
            }
            for method in &layout.methods {
                for (_, _, ty) in &method.params {
                    collect_builtin_net_record_names(ty, &mut names);
                }
                collect_builtin_net_record_names(&method.ret, &mut names);
            }
        }
        for global in &mir.globals {
            collect_builtin_net_record_names(&global.ty, &mut names);
        }
        for closure in &mir.closures {
            for (_, _, ty) in &closure.params {
                collect_builtin_net_record_names(ty, &mut names);
            }
            collect_builtin_net_record_names(&closure.ret, &mut names);
        }
        // 声明类型之外，还要扫**表达式里的内建 net 构造调用**：内联列表字面量里的
        // `[HeaderEntry(...)]` 只出现在值里，不扫就会在布局合成前被 list_kind 归成 Ints。
        let mut ctor_names = std::collections::BTreeSet::new();
        for function in &mir.functions {
            collect_net_ctor_calls_in_block(&function.body, &mut ctor_names);
        }
        for layout in &mir.types {
            for method in &layout.methods {
                collect_net_ctor_calls_in_block(&method.body, &mut ctor_names);
            }
        }
        for closure in &mir.closures {
            collect_net_ctor_calls_in_block(&closure.body, &mut ctor_names);
        }
        names.extend(ctor_names);
        // 固定依赖顺序：HeaderEntry → Header → Tls → Request → Response。
        // 用户已声明同名 record / class / interface 时不再多合成一份（class/interface
        // 占的是别的 C 类型名，纯用户程序不该被塞进 net 打印器）。
        for name in ["HeaderEntry", "Header", "Tls", "Request", "Response"] {
            let user_declared = mir.types.iter().any(|layout| layout.name == name);
            if names.contains(name)
                && !user_declared
                && !self.record_layouts.iter().any(|(known, _)| known == name)
            {
                self.synthesize_net_record(name)?;
            }
        }
        Ok(())
    }

    fn synthesize_net_record(&mut self, name: &str) -> Result<(), String> {
        let Some(c_name) = net_c_type(name) else {
            return Err(format!(
                "ir_to_c 还不能为内建记录 `{name}` 合成 C 布局（Url / NetError 走不透明句柄；\
                 Request / Response / Tls 已有合成布局，走到这里说明名字不在内建表里）"
            ));
        };
        // 已登记（本函数自己合过）→ 不重复 typedef。**用户同名 record 不挡道**：
        // 用户 record 占可见名 `Header`，内建占保留名 `hi_net_Header`（net-review B4）。
        if self.record_layouts.iter().any(|(layout, _)| layout == c_name) {
            return Ok(());
        }
        let nullable = |inner: Ty| Ty::Nullable(Box::new(inner));
        // 内建记录之间的引用一律走保留名：`Ty::Named("Header")` 在用户声明了
        // 同名 record 时代表的是**用户的** Header。
        let header_entry = Ty::Named("hi_net_HeaderEntry".to_string());
        let header = Ty::Named("hi_net_Header".to_string());
        let tls = Ty::Named("hi_net_Tls".to_string());
        match name {
            "HeaderEntry" => {
                let fields = vec![
                    ("name".to_string(), Ty::Text),
                    ("value".to_string(), Ty::Text),
                ];
                self.register_synthesized_record(c_name, &fields);
                Ok(())
            }
            "Header" => {
                // `entries` 的元素是记录，所以**先**保证 `HeaderEntry` 已登记：
                // `param_ctype` 判「具名类型是记录」靠的就是布局表。
                self.synthesize_net_record("HeaderEntry")?;
                let fields = vec![("entries".to_string(), Ty::List(Box::new(header_entry)))];
                self.register_synthesized_record(c_name, &fields);
                Ok(())
            }
            // `Tls` / `Request` / `Response`：字段全部按**可空聚合**落（hi_opt_str /
            // hi_opt_slist / hi_opt_int / hi_opt_ilist / hi_opt_bool 已是既有表示；
            // Url / Header / Tls / Duration 四个新可选聚合见 optional_net_aggregate）。
            // 缺字段是语言层 null（解释器 net::construct 的 `unwrap_or(Value::Null)`），
            // 用可选聚合才能让 print / == null / 记录相等三路逐字节一致。
            "Tls" => {
                self.used_native = true;
                let fields = vec![
                    ("verify".to_string(), nullable(Ty::Text)),
                    (
                        "roots".to_string(),
                        nullable(Ty::List(Box::new(Ty::Text))),
                    ),
                    ("serverName".to_string(), nullable(Ty::Text)),
                ];
                self.register_synthesized_record(c_name, &fields);
                Ok(())
            }
            "Request" => {
                self.used_native = true;
                self.synthesize_net_record("Header")?;
                self.synthesize_net_record("Tls")?;
                let fields = vec![
                    ("url".to_string(), nullable(Ty::Named("Url".to_string()))),
                    ("method".to_string(), nullable(Ty::Text)),
                    ("headers".to_string(), nullable(header.clone())),
                    ("body".to_string(), nullable(Ty::Text)),
                    (
                        "bodyBytes".to_string(),
                        nullable(Ty::Bytes),
                    ),
                    (
                        "timeout".to_string(),
                        nullable(Ty::Named("Duration".to_string())),
                    ),
                    ("tls".to_string(), nullable(tls.clone())),
                    ("followRedirects".to_string(), nullable(Ty::Bool)),
                ];
                self.register_synthesized_record(c_name, &fields);
                Ok(())
            }
            "Response" => {
                self.used_native = true;
                self.synthesize_net_record("Header")?;
                let fields = vec![
                    ("status".to_string(), nullable(Ty::Int)),
                    ("headers".to_string(), nullable(header.clone())),
                    ("url".to_string(), nullable(Ty::Named("Url".to_string()))),
                    ("body".to_string(), nullable(Ty::Text)),
                    (
                        "bodyBytes".to_string(),
                        nullable(Ty::Bytes),
                    ),
                ];
                self.register_synthesized_record(c_name, &fields);
                Ok(())
            }
            _ => unreachable!("net_c_type 与 synthesize_net_record 的分支必须一一对应"),
        }
    }

    /// 这三个 net 记录字段的**新的**可空聚合：Url / Header / Tls / Duration。
    ///
    /// 合成字段用内部保留名 `hi_net_Header` / `hi_net_Tls` 引用；用户可见的 `Header` /
    /// `Tls` 只有在用户**没有**声明同名 record / class 时才指内建记录（B4：用户同名
    /// record 时 `Header?` 是用户的 Header，不能误映射到内建可空聚合）。
    fn optional_net_aggregate(&self, inner: &Ty) -> Option<&'static str> {
        let user_declares = |name: &str| {
            self.record_layouts.iter().any(|(layout, _)| layout == name)
                || self
                    .class_layouts
                    .iter()
                    .any(|(layout, _)| *layout == format!("hi_cls_{name}"))
        };
        match inner {
            Ty::Named(name) => match name.as_str() {
                "Url" => Some("hi_opt_url"),
                "Duration" => Some("hi_opt_duration"),
                "hi_net_Header" if self.net_synth_records.contains("hi_net_Header") => {
                    Some("hi_opt_header")
                }
                "hi_net_Tls" if self.net_synth_records.contains("hi_net_Tls") => {
                    Some("hi_opt_tls")
                }
                "Header"
                    if !user_declares("Header")
                        && self.net_synth_records.contains("hi_net_Header") =>
                {
                    Some("hi_opt_header")
                }
                "Tls"
                    if !user_declares("Tls") && self.net_synth_records.contains("hi_net_Tls") =>
                {
                    Some("hi_opt_tls")
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// 把一份合成布局登记进两张表（名字先登记、字段后回填，与 `mir.types` 同一顺序）。
    fn register_synthesized_record(&mut self, name: &str, fields: &[(String, Ty)]) {
        self.net_synth_records.insert(name.to_string());
        self.record_layouts.push((name.to_string(), Vec::new()));
        self.record_declared.insert(name.to_string(), fields.to_vec());
        let mut layout = Vec::new();
        for (field, ty) in fields {
            let c = self.param_ctype(ty.clone());
            layout.push((field.clone(), c));
        }
        if let Some(entry) = self
            .record_layouts
            .iter_mut()
            .find(|(layout, _)| layout == name)
        {
            entry.1 = layout;
        }
    }

    fn record_result_target(&self, ty: &crate::ir::Ty) -> Option<String> {
        let crate::ir::Ty::Result(ok, err) = ty else {
            return None;
        };
        let crate::ir::Ty::Named(record) = &**ok else {
            return None;
        };
        if !self.record_layouts.iter().any(|(name, _)| name == record) {
            return None;
        }
        // **Err 载荷三种可表示形态**（不能只看 `JsonError`——那是历史缺口）：
        //   - `JsonError`：失败对象是 `hi_json_error`，同样在 `.obj` 里；
        //   - `Text`：错误文本在 `.error`；
        //   - 用户记录：与 Ok 记录同一条装箱协议，`Err(e)` 也放 `.obj`。
        // 其余错误载荷（List / Map / Number …）在这套 `hi_result` 里没有位置，
        // 明确退回旧行为（由后续路径报错），**不**假装支持。
        let err_supported = match &**err {
            crate::ir::Ty::Text => true,
            crate::ir::Ty::Named(name) => {
                name == "JsonError" || self.record_layouts.iter().any(|(known, _)| known == name)
            }
            _ => false,
        };
        if !err_supported {
            return None;
        }
        Some(record.clone())
    }

    /// `Result<_, Err>` 的 Err 载荷是**用户记录**时返回记录名。
    ///
    /// 只在聚合本身是 `hi_result` 时成立：别的结果聚合（`hi_str_result` /
    /// `hi_dt_result` …）没有 `.obj` 字段，装不下记录。`JsonError` 不在这里
    /// （它走 `.obj` 里的 `hi_json_error`，与记录是两种不同的绑定形态）。
    ///
    /// 与 `ir_to_llvm::error_record_name` 是同一个判据的两种输出形式。
    fn result_err_record(&self, ty: &crate::ir::Ty) -> Option<String> {
        let crate::ir::Ty::Result(ok, err) = ty else {
            return None;
        };
        if self.result_ctype_of(ok, err) != "hi_result" {
            return None;
        }
        let crate::ir::Ty::Named(name) = &**err else {
            return None;
        };
        if name == "JsonError" {
            return None;
        }
        if self.record_layouts.iter().any(|(known, _)| known == name) {
            Some(name.clone())
        } else {
            None
        }
    }

    /// 一个位置承载 `Result<记录, …>` 时，它的 Ok 记录名（记录在聚合的 `.obj` 里）。
    ///
    /// 只认槽：字段 / 下标位置没有登记处，硬推就是猜。
    fn record_result_record_of(&self, place: &Place) -> Option<String> {
        match place {
            Place::Slot(slot) => self.slot_record_result.get(&slot.0).cloned(),
            _ => None,
        }
    }

    /// 初值是「`Json.parse(一个实参)`」的表达式吗？是就返回那个文本实参的槽位。
    fn typed_json_parse_source<'a>(&self, init: Option<&'a Value>) -> Option<&'a Value> {
        match init {
            Some(Value::Call {
                callee: Callee::Builtin { owner, name },
                args,
                ..
            }) if owner == "Json" && name == "parse" && args.len() == 1 => {
                args.first().map(|argument| &argument.value)
            }
            _ => None,
        }
    }

    /// 带目标记录的 `Json.parse`：解析成树后逐字段填进堆上的记录实例。
    ///
    /// 形状与旧直译（`cbackend::emit_typed_json_parse`）**逐步同形**——同一个运行时入口
    /// `hi_json_parse_ptr` + 逐字段 `hi_json_field_*`，错误文案与 path 全部在
    /// `cbackend_native.c` 里，只此一份。产物是一段 GNU 语句表达式，值是一个 `hi_result`：
    ///
    /// | 情形 | `.is_err` | `.error` | `.obj` |
    /// |---|---|---|---|
    /// | 文本解析失败 | 1 | message | `hi_json_error` |
    /// | 字段缺失 / 类型不符 | 1 | message | `hi_json_error`（position 为 null） |
    /// | 全部成功 | 0 | 空 | 堆上的记录实例 |
    ///
    /// 记录载荷只覆盖**非空标量字段**（Integer / Number / Boolean / Text 及其可空形态），
    /// 其它字段类型明确报错——不猜，猜错的代价是生成的代码静默取错字段。
    fn emit_typed_json_parse(&mut self, record: &str, text: &Value) -> Result<String, String> {
        let fields = self
            .record_declared
            .get(record)
            .cloned()
            .ok_or_else(|| format!("ir_to_c 未知记录 {record} 的字段声明"))?;
        let layout = self
            .record_layouts
            .iter()
            .find(|(name, _)| name == record)
            .map(|(_, fields)| fields.clone())
            .ok_or_else(|| format!("ir_to_c 未知记录 {record} 的 C 布局"))?;
        // 先规划：每个字段用哪个提取器、是否可空。规划失败就整体报错，不生成半个产物。
        //
        // 提取器按**C 布局**选（那是唯一的类型事实源），可空性按声明类型判——
        // 两者的依据不同，混用会让「可空整数」落成「可空字符串」这类错位。
        let mut plan: Vec<(String, &'static str, i32)> = Vec::new();
        for (field, declared) in &fields {
            let nullable = if matches!(declared, crate::ir::Ty::Nullable(_)) {
                1
            } else {
                0
            };
            let ctype = layout
                .iter()
                .find(|(name, _)| name == field)
                .map(|(_, ctype)| ctype.clone())
                .unwrap_or_default();
            let extractor = match ctype.as_str() {
                "hi_int" => "hi_json_field_int",
                "hi_float" => "hi_json_field_float",
                "int" => "hi_json_field_bool",
                "const char*" => "hi_json_field_string",
                other => {
                    return Err(format!(
                        "ir_to_c 暂不支持把 Json.parse 落到 {record}.{field}：字段的 C 类型是 {other}；\
                         记录载荷只覆盖非空标量字段（见 docs/stdlib/core/json.md「原生后端边界」）"
                    ))
                }
            };
            plan.push((field.clone(), extractor, nullable));
        }
        let text_code = self.emit_value(text)?;
        self.used_native = true;
        let flag = self.fresh_temp();
        let tree = self.fresh_temp();
        let message = self.fresh_temp();
        let path = self.fresh_temp();
        let position = self.fresh_temp();
        let has_position = self.fresh_temp();
        let out = self.fresh_temp();
        let instance = self.fresh_temp();
        let failed = self.fresh_temp();
        let mut parts: Vec<String> = Vec::new();
        parts.push(format!("int {flag} = 0;"));
        parts.push(format!("hi_json *{tree} = 0;"));
        parts.push(format!("const char *{message} = \"\";"));
        parts.push(format!("const char *{path} = \"\";"));
        parts.push(format!("hi_int {position} = 0;"));
        parts.push(format!("int {has_position} = 0;"));
        parts.push(format!(
            "hi_json_parse_ptr({text_code}, &{flag}, &{tree}, &{message}, &{path}, &{position}, &{has_position});"
        ));
        parts.push(format!("hi_result {out};"));
        parts.push(format!("if ({flag}) {{"));
        parts.push(format!(
            "{out} = (hi_result){{ 1, 0, {message}, hi_json_error_new({message}, {path}, {position}, {has_position}) }};"
        ));
        parts.push("} else {".to_string());
        parts.push(format!(
            "{record} *{instance} = ({record} *)hi_result_record_box(0, sizeof({record}));"
        ));
        parts.push(format!("int {failed} = 0;"));
        for (field, extractor, nullable) in &plan {
            parts.push(format!(
                "if (!{failed} && !{extractor}({tree}, \"{}\", {nullable}, &{instance}->{field}, &{message}, &{path})) {failed} = 1;",
                Self::escape_c(field)
            ));
        }
        parts.push(format!("if ({failed}) {{"));
        parts.push(format!(
            "{out} = (hi_result){{ 1, 0, {message}, hi_json_error_new({message}, {path}, 0, 0) }};"
        ));
        parts.push("} else {".to_string());
        parts.push(format!("{out} = (hi_result){{ 0, 0, 0, {instance} }};"));
        parts.push("}".to_string());
        parts.push("}".to_string());
        parts.push(format!("{out};"));
        Ok(format!("({{ {} }})", parts.join("
")))
    }

    /// 一个槽该用哪个 C 类型：MIR 登记的与「按初值形态推出来」的取**更具体**的那个。
    ///
    /// MIR 的 `slot_types` 来自下降阶段，缺一条规则时就落成 `hi_int` 兜底。这时按初值
    /// 形态推断更准：`fn mk(...) -> Pair` 之后 `let p = mk(3)` 若按 `hi_int` 声明，C 侧直
    /// 接报「initializing 'hi_int' with an expression of incompatible type 'Pair'」。
    ///
    /// 只在「MIR 说是 hi_int、而值形态给出别的类型」时反超，其余一律信 MIR——不然
    /// 就变成用两套各自不完整的推断互相覆盖了。
    /// 槽的 C 类型判决之上再补一条：**已登记的可空类型不许被初值形态反推掉**。
    ///
    /// 顶层 `let a: Integer? = 5` 在 prepare 阶段已经按声明注解登记成 `hi_opt_int`，
    /// 而它的初值形态 `5` 推出来是 `hi_int`——不保的话，可空信息就在这一步被
    /// 反推成整数，随后 `a == null` / `print(a)` 全部按载荷走（静默错值）。
    fn keep_nullable(&self, slot: crate::ir::SymbolId, chosen: Option<String>) -> Option<String> {
        let Some(existing) = self.slot_types.get(&slot.0) else {
            return chosen;
        };
        // **只在「初值反推正好把可空反推成载荷」时生效**：那才是可空信息会被丢掉的
        // 唯一形态（`Integer?` 的槽 + 初值 `5` → 反推成 `hi_int`）。
        //
        // 不能写成「只要不相同就保留已登记类型」：`let bad: Result<Json, JsonError> =
        // Json.parse(...)` 的初值反推拿到的是更**具体**的别名 `hi_json_result`，
        // 而已登记的是泛化 `hi_result`——一刀切保留就会把具体降级成泛化，
        // 生成 `hi_result bad = hi_json_parse_text(...)`（C 侧编译不过）。
        // 「补查 A」当 A 与推断都能给出类型时，判据必须是**更具体的那个赢**。
        match Self::optional_payload(existing) {
            Some(payload) if chosen.as_deref() == Some(payload) || chosen.is_none() => {
                Some(existing.clone())
            }
            _ => chosen,
        }
    }

    /// 顶层绑定的「声明注解」证据。
    ///
    /// `GlobalVar.ty` **不等于**用户写下的注解：无注解时下降阶段会用
    /// `literal_init_ty` 按初值形状补上（`lower.rs:933-940`），而它对列表只看
    /// **首元素是不是字面量**——首元素是读槽 / 调用 / 字段时一律兜底 `Ty::Int`。
    /// 于是 `let xs = [s]` 的 `GlobalVar.ty` 与用户真写了 `let xs: List<Integer>`
    /// 同形（都是 `List<Int>`）——**「注解是否存在」在 MIR 里已经丢了**。
    ///
    /// 所以这里不猜注解，而是拿「声明类型」和**发射形态**（`list_ctype`，与
    /// `emit_list` 同一份判据）对一下：
    ///
    /// - 一致 → 这个类型可信（注解本来就与初值吻合，或补出来的形状正好也是它）；
    /// - 矛盾 → 只可能是补出来的形状。用户真写矛盾的注解时 `check` 会先拒：
    ///   `let xs: List<Integer> = [s]` 报「xs 标注为 List<Integer>，初值是
    ///   List<Text>」（实测 exit=1），根本到不了代码生成。此时交回 `slot_ctype`
    ///   的发射期反超，产物才能编过、且与解释器逐字节一致。
    ///
    /// 只认 `Ty::List`：其它形态没有「一个 Ty 多种 C 表示」的问题（Map / 记录
    /// 各只有一种表示），标量的形状推断与发射形态必然一致。
    fn top_level_annotation(&self, ty: crate::ir::Ty, init: Option<&Value>) -> crate::ir::Ty {
        let crate::ir::Ty::List(_) = &ty else {
            return ty;
        };
        let Some(Value::List { items, .. }) = init else {
            return ty;
        };
        let declared = self.param_ctype(ty.clone());
        match self.list_ctype(items) {
            Some(emitted) if emitted != declared => crate::ir::Ty::Unknown,
            _ => ty,
        }
    }

    /// `declared` 是 AST 上的**声明注解类型**（`Stmt::Decl.ty`），只用于下面那条
    /// 「文本列表反超」——它必须能区分「用户写了 `List<Integer>`」与「用户什么都没写」。
    /// 顶层 `let` 走 `Stmt::Assign`，那里传 `None`。
    /// 顶层列表的 C 类型：`global.ty` 说不清元素时，用初值再推一次。
    ///
    /// 判据**只认一种形态**：`[<槽>]`。其余（字面量 / 调用 / 嵌套列表）一律返回
    /// `None`，交给原来的 `param_ctype`——不猜，猜错的代价是静默换成另一种容器。
    fn refine_hoisted_list_ctype(
        &self,
        mir: &Mir,
        global: &crate::ir::GlobalVar,
        current: &str,
    ) -> Option<String> {
        // 只有「已经落成默认整数列表」的才需要纠：其余说明 `param_ctype` 已经认出来了。
        if current != "hi_ilist" {
            return None;
        }
        let Ty::List(inner) = &global.ty else {
            return None;
        };
        if !matches!(**inner, Ty::Int) {
            return None;
        }
        // 入口函数里那个槽的初值。
        let index = mir.entry?;
        let body = &mir.functions.get(index)?.body;
        // **顶层 `let` 在 MIR 里是 `Stmt::Assign` 而不是 `Stmt::Decl`**
        // （入口函数是 `$script`，它的顶层绑定都落成赋值语句）。
        // 只认 `Decl` 的话这里恒为 `None`——实测就是这么漏的。
        let init = body.stmts.iter().find_map(|statement| match statement {
            crate::ir::Stmt::Assign {
                target: crate::ir::Place::Slot(slot),
                value,
                ..
            } if slot == &global.slot => Some(value),
            crate::ir::Stmt::Decl {
                slot,
                init: Some(init),
                ..
            } if slot == &global.slot => Some(init),
            _ => None,
        })?;
        let crate::ir::Value::List {
            items: crate::ir::ListInit::Items(items),
            ..
        } = init
        else {
            return None;
        };
        let crate::ir::Value::Load(crate::ir::Place::Slot(element)) = items.first()? else {
            return None;
        };
        let element_ty = mir.slot_type(*element)?.clone();
        self.list_ctype_of_ty(&element_ty).map(|ty| ty.to_string())
    }

    fn slot_ctype(
        &self,
        mir_ty: Option<String>,
        init: Option<&Value>,
        declared: Option<&crate::ir::Ty>,
    ) -> Option<String> {
        let inferred = init.and_then(|init| self.infer_value_ctype(init));
        // **无标注槽不许把「可空来源」反推成裸载荷。**
        //
        // `var a = m.get(key: "zzz")` 在 MIR 里没有类型（`Ty::Unknown` 不进
        // `slot_types`），槽类型完全由下一行「初值形态反推」决定；而 `Map.get` 的
        // 初值形态是**裸载荷**（`hi_int`），语言层却是 `Integer?`。不在这里拦，
        // 可空信息就在声明处丢光，后续 `print(a)` / `a ?? 9` 全按载荷走。
        //
        // 判据用 `value_optional_ctype`（语义形态），**不是** `infer_value_ctype`
        // （发射形态）——后者对 `Map.get` 只会答 `hi_int`，这正是本缺陷的入口。
        // 只在**没有 MIR 类型**时生效：有注解时注解说了算（`Integer?` 已经是
        // `hi_opt_int`，`Integer` 则是显式的不符，交给 `coerce_to_ctype` 报）。
        if mir_ty.is_none() {
            if let Some(optional) = init.and_then(|init| self.value_optional_ctype(init)) {
                return Some(optional);
            }
        }
        // C 侧的**容器形态**比 MIR 的 `Ty::List` 更细：`List<MapEntry>` 是
        // `hi_entries`、`List<Number>` / `List<Boolean>` 是 `hi_vlist`，
        // 而 MIR 只到「列表」这一层（`hi_ilist` / `hi_slist`）。这两种形态由元素
        // 形态唯一决定，所以推断可以反超 MIR——与「hi_int 兜底被反超」同一条理由。
        if let (Some(inferred), Some(mir)) = (inferred.as_deref(), mir_ty.as_deref()) {
            if matches!(inferred, "hi_entries" | "hi_vlist" | "hi_rlist")
                && matches!(mir, "hi_ilist" | "hi_slist")
            {
                return Some(inferred.to_string());
            }
        }
        // **文本列表：MIR 的粗兜底被发射形态反超。**
        //
        // `let s = "hi"  let xs = [s]` 在 MIR 里的槽类型是 `List<Integer>`——
        // `lower::fill_slot_types` 第二遍用 `literal_init_ty` 看初值，首元素是
        // `Load(槽)`（非常量）时给不出元素类型，兜底 `Int`（`lower.rs:5341-5345`）。
        // 而 `emit_list` 按 `list_kind` 判成 `Texts`，发的是
        // `({ const char* hi_t1[] = { s }; hi_slist_clone_fields(1, hi_t1); })`。
        // 不反超就是：
        //
        //     hi_ilist xs = ({ … hi_slist_clone_fields(1, hi_t1); });
        //     error: initializing 'hi_ilist' with an expression of incompatible
        //            type 'hi_slist'
        //
        // 与 `ir_to_llvm::emit_decl`（`ir_to_llvm.rs:2839-2850`）里
        // `%hi_ilist` → `%hi_slist` 那条**同一口径**：推断可以反超 MIR 的粗兜底，
        // 因为「值是什么形态」是**发射时**的事实。三条同时成立才生效：
        //
        // 1. MIR 说是 `hi_ilist`（那只是兜底，不是精确信息）；
        // 2. **声明上没有类型注解**（`declared` 为 `Unknown`）——写下来的
        //    `List<Integer>` 是用户的事实，不许被这条盖掉，否则
        //    `let xs: List<Integer> = [s]` 会静默变成文本列表；
        // 3. 初值是列表字面量，且 `list_kind` 判成 `Texts`——那正是 `emit_list`
        //    发出 `hi_slist` 的唯一判据（不是另推一套，见 `list_kind` 的注释）。
        //
        // 作用域：形参 / 返回值 / 记录字段根本不经过本函数。两条声明路径都要覆盖：
        //
        // - 函数体内的 `let`：`Stmt::Decl`，`declared` 就是 `Stmt::Decl.ty`
        //   （无注解就是 `Ty::Unknown`，没有被任何东西补过）；
        // - 顶层 `let` / `var`：`Stmt::Assign`，`declared` 由 `mir.globals` 的
        //   `GlobalVar.ty` 经 `top_level_annotation` 换算（那张表在无注解时被
        //   `lower.rs:933-940` 按初值形状补过，与发射形态矛盾时换算成 `Ty::Unknown`）。
        //
        // **例外**是「提升成 `static` 的全局」与「重新赋值」：前者的 C 类型由
        // `emit_module_globals` 按 `GlobalVar.ty` 独立定型（反超只会把类型不符挪
        // 个地方），后者本来就不该改存储类型——两处调用点都传 `None`。
        if mir_ty.as_deref() == Some("hi_ilist")
            && matches!(declared, Some(crate::ir::Ty::Unknown))
        {
            if let Some(Value::List { items, .. }) = init {
                if matches!(self.list_kind(items), ListKind::Texts) {
                    return Some("hi_slist".to_string());
                }
            }
        }
        match (mir_ty, inferred) {
            (Some(mir), Some(inferred)) if mir == "hi_int" && inferred != "hi_int" => {
                Some(inferred)
            }
            // `Number?` 与 `Integer?` 是同一条：MIR 的槽类型只到**载荷**
            // （`Number.tryParse` 的签名在 `stdlib_types` 里被剥掉 `?` 落成 `hi_float`），
            // 可空聚合只出现在初值形态上。不许它反超的话，
            // `let t = Number.tryParse("2.0")` 会声明成 `hi_float t = hi_parse_float_opt(…)`，
            // C 侧报 incompatible type。判据刻意收窄成这一对，不做通用
            // 「所有可空聚合都反超」——那会改变 `Process.get` 等既有产物的形状。
            (Some(mir), Some(inferred)) if mir == "hi_float" && inferred == "hi_opt_float" => {
                Some(inferred)
            }
            (Some(mir), _) => Some(mir),
            (None, inferred) => inferred,
        }
    }

    /// `Value::Sequence` 的 prelude 里一条 `Stmt::Decl` 该用哪个 C 类型。
    ///
    /// 判据顺序与 `ir_to_llvm::emit_decl` 同一套（「声明注解优先，其次初值形态」）：
    ///
    /// 1. **Result 聚合先判**：`?` 的临时槽由 `lower_try` 写成 `Ty::Named("Result")`，
    ///    而 `ctype` 对 `Ty::Named` 一律落 `hi_int`（只有 `Ty::Result` 才是 `hi_result`）。
    ///    交给 `param_ctype` 会让**所有** `?` 的临时槽声明成整数。
    /// 2. 声明注解是写下来的事实 → 走 `slot_ctype`，与普通 `Stmt::Decl` 同一条规则
    ///    （含「`hi_int` 兜底可被初值形态反超」）。
    /// 3. 没有注解 → 按初值形态推。**容器列表必须走 `list_kind`**（与 `emit_list` 的
    ///    实际产物同一份判据）：`list_ctype` 对文本列表给 `hi_ilist`，而生成侧发的是
    ///    `hi_slist`——两套判据一漂就是 C 编译失败。
    /// 4. 都推不出来 → **报错**，不兜默认值。
    ///
    /// 第 4 条是这一版的重点：这里曾经是 `_ => "hi_result"` 的兜底，而
    /// `value_ctype_opt` 的文档明说「返回 `None` 表示形态里没有可推断的信息。
    /// 调用方不许把它兜成默认值：需要类型又拿不到时应当报错」——那条规则写在
    /// 同一个文件里，下面几十行就是它的反例。兜成 `hi_result` 的代价实测是：
    /// 记录构造 / 文本列表 / 表达式 if 的临时槽全部声明错类型，C 侧编译不过，
    /// **报错位置离根因两跳**（指向运行时函数的形参，而不是这里的声明）。
    /// **不要把它加回去。**
    fn sequence_decl_ctype(
        &self,
        name: &str,
        declared: &crate::ir::Ty,
        init: Option<&Value>,
    ) -> Result<String, String> {
        // `Ty::Named("Result")` 是 `?` 传播的**占位名**（`lower_try` 写的），
        // 它**不带载荷信息**——真实类型只能从初值（被传播的那次调用）推。
        //
        // 以前这里先无条件返回 `hi_result`，于是**每一种** `?` 都落成泛化聚合：
        // `DateTime.parse(s)?` 得到 `hi_result hi_t1 = hi_time_parse(s);`，
        // 而 `hi_time_parse` 返回的是 `hi_dt_result`——clang 直接报
        // 「initializing 'hi_result' with an expression of incompatible type
        // 'hi_dt_result'」。`Regex.compile` / `Json.parse` 同形（`hi_regex_result` /
        // `hi_json_result`），三种载荷各错一次。
        //
        // 为什么以前没暴露：`examples/runnable/17-time.henosis` 用的是
        // `switch Time.parse(...) { Ok(t) => … }`，**不走 `?`**。
        if matches!(declared, crate::ir::Ty::Named(n) if n == "Result") {
            if let Some(init) = init {
                if let Some(ty) = self.value_ctype_opt(init) {
                    return Ok(ty);
                }
            }
            return Ok("hi_result".to_string());
        }
        // `Ty::Result(ok, err)` 带载荷信息，但 C 侧的聚合表示由**错误类型**决定
        // （`TimeError` → `hi_dt_result` 等），判据与 LLVM 的
        // `result_aggregate_of_tys` 同一条。这里仍按初值优先：
        // 初值一定是构造这次结果的那个调用，它给出的表示最不可能错。
        if let crate::ir::Ty::Result(..) = declared {
            if let Some(init) = init {
                if let Some(ty) = self.value_ctype_opt(init) {
                    if Self::is_result_type(&ty) {
                        return Ok(ty);
                    }
                }
            }
            return Ok("hi_result".to_string());
        }
        if !matches!(declared, crate::ir::Ty::Unknown) {
            // 注解是写下来的事实：第三个实参原样交下去，让「文本列表反超」只在
            // 声明为 `Unknown` 时生效（这里 `declared` 已知不是 `Unknown`）。
            if let Some(ty) = self.slot_ctype(Some(self.param_ctype(declared.clone())), init, Some(declared))
            {
                return Ok(ty);
            }
        }
        if let Some(init) = init {
            if let Value::List { items, .. } = init {
                return Ok(match self.list_kind(items) {
                    ListKind::Ints => "hi_ilist",
                    ListKind::Texts => "hi_slist",
                    ListKind::Values(_) => "hi_vlist",
                    // 记录 / 映射 / Json 元素共用 hi_rlist（见 ListKind 的说明）。
                    // 嵌套列表同理：元素是另一个容器，装箱之后同样是 hi_rlist。
                    ListKind::Records
                    | ListKind::Maps
                    | ListKind::Jsons
                    | ListKind::Lists => "hi_rlist",
                    ListKind::Entries => "hi_entries",
                }
                .to_string());
            }
            if let Some(ty) = self.value_ctype_opt(init) {
                return Ok(ty);
            }
        }
        Err(format!(
            "ir_to_c 推不出 Sequence 临时槽 `{name}` 的 C 类型（声明类型 {declared:?}，初值形态 {}）：\
             这里**不兜底**——给该表达式补类型标注，或报缺陷",
            init.map(|value| format!("{value:?}"))
                .unwrap_or_else(|| "无".to_string())
        ))
    }

    /// 记下这个槽当前承载的是布尔还是整数（只关心 `hi_int` / `int` 这根轴）。
    ///
    /// 与 `cbackend` 的 `emit_assign` 同一套口径：只在整数族的两侧之间换登记，
    /// 其它类型（文本 / 浮点 / 列表 / 记录）不动这张表——跨大类赋值本来就不是这里该猜的。
    /// 写侧在这里，读侧是 `slot_print_type`。
    fn note_value_kind(&mut self, slot: crate::ir::SymbolId, value: &Value) {
        match self.infer_value_ctype(value).as_deref() {
            Some("int") => {
                self.slot_kinds.insert(slot.0, "int".to_string());
            }
            Some("hi_int") => {
                self.slot_kinds.insert(slot.0, "hi_int".to_string());
            }
            _ => {}
        }
    }

    /// 打印 / 插值这个槽时该用的 C 类型：**当前**值语义优先，其次才看声明类型。
    fn slot_print_type(&self, slot: crate::ir::SymbolId) -> Option<&str> {
        self.slot_kinds
            .get(&slot.0)
            .or_else(|| self.slot_types.get(&slot.0))
            .map(|ty| ty.as_str())
    }

    /// 选 `hi_fmt_*` 时用的 C 类型：读槽返回**当前**值语义，其余按 `value_ctype`。
    fn value_print_ctype(&self, value: &Value) -> Result<String, String> {
        if let Value::Load(Place::Slot(slot)) = value {
            if let Some(ty) = self.slot_print_type(*slot) {
                return Ok(ty.to_string());
            }
        }
        self.value_ctype(value)
    }

    /// 被匹配值的**标量值语义**（`Boolean` / `Integer` / `Number`），不是声明类型。
    ///
    /// 读槽时看 `slot_kinds` 的当前登记（`var c = false` 之后 `c = 5` 就是整数）——
    /// 与打印选型 `value_print_ctype` 同一条口径；其余值按 `value_ctype` 推。
    /// 推不出标量（文本 / 结果聚合 / Json / 记录 / 列表）时返回 `None`：
    /// 那些主语由 `match_condition` 自己的分支处理，不走标量判据。
    fn scalar_subject_of(&self, value: &Value) -> Option<ScalarSubject> {
        let ctype = self.value_print_ctype(value).ok()?;
        let base = ScalarSubject::of_ctype(&ctype)?;
        // union 与整数在 C 里同形（都是 `hi_int`）：C 类型只能作到「整数族」这一层，
        // 「这个整数其实是 union 变体」只有 MIR 说得清。升级只在整数族上做——
        // Boolean / Number 的主语本来就不可能承载变体。
        if base == ScalarSubject::Integer && self.value_is_union(value) {
            return Some(ScalarSubject::Union);
        }
        Some(base)
    }

    /// 这个值是不是 union 别名的值（`Ty::Named("Action")`，且不是记录 / 类 / Json）。
    ///
    /// 判据与 `record_name_of_ty` 同一份：**布局表**才是「具名类型是记录 / 类，
    /// 还是 union 别名」的唯一来源（`param_ctype` 对查不到布局的具名类型一律落
    /// `hi_int`，见 `ctype` 的 `Ty::Named` 分支）。`Json` / `Result` 另有自己的
    /// 表示（`hi_json*` / `hi_result`），在 C 类型那一层就已被 `of_ctype` 挡掉，
    /// 这里再显式排除一次，免得将来谁把它们落成整数时静默变成「union」。
    fn value_is_union(&self, value: &Value) -> bool {
        match value {
            // 变体字面量（`Attack`）本身就是 union 值，不需要类型表。
            Value::VariantValue(_) => true,
            _ => self
                .value_mir_ty(value)
                .is_some_and(|ty| self.mir_ty_is_union(ty)),
        }
    }

    /// 一个值的 MIR 静态类型：槽查快照，用户函数调用查返回类型。
    ///
    /// 其余形态（字段 / 下标 / 分支）一律说「不知道」——宁可退回原来的比较口径，
    /// 也不在这里新造一套表达式类型推断（那是 `slot_types` 存在的理由）。
    fn value_mir_ty(&self, value: &Value) -> Option<&crate::ir::Ty> {
        match value {
            Value::Load(Place::Slot(slot)) => self.slot_mir_types.get(&slot.0),
            Value::Call {
                callee: Callee::Function { name, .. },
                ..
            } => self.fn_ret_mir_types.get(name),
            _ => None,
        }
    }

    /// `Result<List<记录>, _>` 的**元素打印 / 比较键**（记录名）。
    ///
    /// 两种输入同一条判据：`value_mir_ty` 给出 `Result<List<记录>, _>`（函数返回 /
    /// 结果槽），或已经是绑定出来的 `List<记录>`（`switch` 的 `Ok(xs)` 槽）。
    /// 取不到就返回 `None`，调用方明确报错——按指针打印 / 比较是静默错值。
    fn result_rlist_key(&self, value: &Value) -> Option<String> {
        let ty = self.value_mir_ty(value)?;
        let ok = match ty {
            crate::ir::Ty::Result(ok, _) => &**ok,
            other => other,
        };
        let crate::ir::Ty::List(inner) = ok else {
            return None;
        };
        self.rlist_printer_key_of_ty(inner)
    }

    /// 这个值的**声明类型**是不是 `Result<Boolean, …>`。
    ///
    /// 判据只认声明事实（[`Self::value_mir_ty`]：槽的 MIR 类型 / 用户函数的
    /// 返回类型），不按值形态猜。`Boolean` 的载荷在 C 里是 `hi_int`——与
    /// `Integer` **同形**，所以「这个 Ok 该印 `true` 还是 `1`」只剩声明类型
    /// 这一条线索（运行时聚合里没有类型标签，也不需要）。
    fn result_payload_is_bool(&self, value: &Value) -> bool {
        matches!(
            self.value_mir_ty(value),
            Some(crate::ir::Ty::Result(ok, _)) if matches!(&**ok, crate::ir::Ty::Bool)
        )
    }

    /// 这个值的**声明类型**是不是 `Result<Duration, …>`。
    ///
    /// 三种来源都是声明事实，任一成立即算：
    /// 1. `value_mir_ty` 写着 `Result<Duration, …>`（槽 / 用户函数返回类型）；
    /// 2. `slot_duration_result` 登记过（`let d = Duration.parse(s)` 的槽）；
    /// 3. 值本身就是 `Duration.parse(...)`（内建签名即声明事实）。
    fn result_payload_is_duration(&self, value: &Value) -> bool {
        if Self::is_duration_parse_call(value) {
            return true;
        }
        if let Value::Load(Place::Slot(slot)) = value {
            if self.slot_duration_result.contains(&slot.0) {
                return true;
            }
        }
        matches!(
            self.value_mir_ty(value),
            Some(crate::ir::Ty::Result(ok, _))
                if matches!(&**ok, crate::ir::Ty::Named(name) if name == "Duration")
        )
    }

    /// `Ty::Named(name)` 且既不是记录 / 类、也不是标准库具名类型 → union 别名。
    ///
    /// 判据必须是**三选一**：标准库具名类型（`DateTime` / `Duration` / `Json` /
    /// `Regex`）在 C 里各有自己的表示，把它们当成 union 归类会把它们当整数处理
    /// （`switch` 的变体名模式会静默命中，见 `ScalarSubject::Union` 的说明）。
    /// 以前这里只硬编了 `Json` 与 `Result` 两个名字，漏了其余三个——
    /// `stdlib_named_ctype` 落地之后，这些名字必须走同一条判据。
    fn mir_ty_is_union(&self, ty: &crate::ir::Ty) -> bool {
        match ty {
            crate::ir::Ty::Named(name) => {
                name != "Result"
                    && stdlib_named_ctype(name).is_none()
                    && self.record_name_of_ty(ty).is_none()
            }
            _ => false,
        }
    }

    /// 这个值在 `==` 里的族别（`EqFamily`）。推不出来就 `None`——退回原生比较。
    ///
    /// 必须看**当前值语义**（`value_print_ctype` → `slot_kinds` 优先），不能看
    /// 声明类型：`var c = false; c = 5` 的槽仍声明成 `int`，槽里却已经是整数，
    /// 解释器的 `c == 5` 因此是 `true`。按声明类型判成「Boolean 对 Integer」
    /// 会把这一行错成 `false`——那是拿一个静默错值换另一个静默错值。
    fn value_eq_family(&self, value: &Value) -> Option<EqFamily> {
        if self.value_is_union(value) {
            return Some(EqFamily::Union);
        }
        EqFamily::of_ctype(&self.value_print_ctype(value).ok()?)
    }

    /// 两端的族别都确定、且**不同族**：`==` 恒为 `false`（`!=` 恒为 `true`）。
    ///
    /// 任一端说不清就返回 `false`（「不确定」≠「跨族」）：本判决只砍掉
    /// 「后端替语言做了隐式提升」这一类，不去动记录 / 列表 / 可空的原生比较。
    fn equality_is_cross_family(&self, left: &Value, right: &Value) -> bool {
        let (Some(left_family), Some(right_family)) =
            (self.value_eq_family(left), self.value_eq_family(right))
        else {
            return false;
        };
        strict_equality(left_family, right_family) == Some(false)
    }

    /// 一个值的 C 类型（用于 switch 的临时量与字段选择）。
    /// 登记一个槽的 Map 值类型（MIR 里 Ty::Map 的第二个分量）。
    ///
    /// 打印 Map 时要生成值槽打印器 hi_valprint_N；它的形状由 V 的 C 类型决定。
    /// 这个类型在 MIR 里是确定的，不需要像旧路径那样按 AST 反推。
    fn record_map_value(&mut self, slot: crate::ir::SymbolId, mir: &Mir) {
        if let Some(value) = mir.slot_type(slot).and_then(map_value_ty_of).cloned() {
            // V 未知（`let m = {}` 没写标注）：**不登记**。
            //
            // 早前这里靠下面的 `param_ctype` 兜底，未知 V 会被当成 `hi_int`——
            // 于是 `m.get(k)` 静默取到整数 0（解释器给 null），属于「静默错值」。
            // 不登记之后，需要 V 的地方会报出
            // 「无法确定 Map 的值类型（.get 需要 Map<Text, V> 的 V）：请给变量写上标注」。
            // 空 Map 字面量本身不需要 V（没有值要装箱），所以 `{{}}` 仍然可以生成。
            if matches!(value, Ty::Unknown) {
                return;
            }
            // V 走**共享判决**（`map_value_kind` → `map_value_ctype_of_ty`），
            // 不能直接 `param_ctype`：`Named("Json")` 在 C 侧是运行时句柄
            // （`hi_json *`），而 `param_ctype` 对「不是记录 / 类的具名类型」
            // 一律落 `hi_int`（union 别名的兜底）。落错的后果是 Map<Text, Json>
            // 把 Json 当成整数装箱——打印出 1、取值取到指针低位，全是静默错值。
            let value_ty = self
                .map_value_ctype_of_ty(&value)
                .unwrap_or_else(|| self.param_ctype(value.clone()));
            self.map_values.insert(slot.0, value_ty);
        }
    }

    /// 从**声明的类型**登记 Map 的 V（形参 / 模块级全局）。
    ///
    /// 这是 `record_map_value` 的姊妹口，两者分工是「事实从哪来」：
    ///
    /// | 口 | 来源 | 覆盖 |
    /// |---|---|---|
    /// | `record_map_value` | `Mir::slot_types` | 局部声明（下降阶段已登记的） |
    /// | `note_map_value_of_ty` | `Function::params` / `ClassMethod::params` / `GlobalVar.ty` | 形参与顶层 |
    ///
    /// **为什么必须有第二个口**：`lower::fill_slot_types` 只扫 `Stmt::Decl` 与
    /// `GlobalVar.ty`，形参的 `Ty::Map(K, V)` 一次都不会进 `slot_types`。
    /// 于是 `fn pick(m: Map<Text, Integer>) => m.get(key: "zzz")` 在这里查不到 V，
    /// 报出「请给变量写上 Map<Text, V> 标注」——而用户**已经写了**，只是写在形参上。
    /// 这条文案会让人以为是自己的错，比单纯不支持更糟。
    ///
    /// 判据与 `record_map_value` **同一份**（共享判决 `map_value_kind`）：
    /// 两处各推一套的话，`Map<Text, Json>` 会在一处是 `hi_json *`、另一处是
    /// `hi_int`——那就不再是「漏登记」，而是「两份互相矛盾的事实」。
    fn note_map_value_of_ty(&mut self, slot: crate::ir::SymbolId, ty: &Ty) {
        // 已有登记不覆盖：`map_values` 里可能已经有一条更细的（初值形态、
        // `set` / `remove` 的 V 继承）。声明类型是**同一条事实的另一种说法**，
        // 不是更强的来源。
        if self.map_values.contains_key(&slot.0) {
            return;
        }
        let Some(value) = map_value_ty_of(ty) else {
            return;
        };
        // V 未知（只写了 `Map`、没写元素类型的注解）：**不登记**。理由与
        // `record_map_value` 那条相同——登记成兜底值会让 `.get(k)` 静默取到零值，
        // 而解释器给 null。
        if matches!(value, Ty::Unknown) {
            return;
        }
        let value_ty = self
            .map_value_ctype_of_ty(value)
            .unwrap_or_else(|| self.param_ctype(value.clone()));
        self.map_values.insert(slot.0, value_ty);
    }

    /// 剥掉 `Value::Sequence` 的壳：对**类型 / 打印器判决**它是透明的。
    ///
    /// `Sequence` 只是「前置语句 + 值」（`then` 展开、`?` 传播、宏体、值位置块），
    /// 它的类型与打印器都该按 `value` 判。不剥壳的代价实测是**静默错值**：
    /// `print(({"a": 1} then 1))` 里 Map 的 V 查不到，值槽打印器退化成
    /// `hi_valprint_null`，解释器印 `{a: 1}`、C 腿印 `{a: null}`。
    ///
    /// 循环剥而不是只剥一层：`Sequence` 可以嵌套（`(a then b) then c`）。
    fn strip_sequence(mut value: &Value) -> &Value {
        while let Value::Sequence { value: inner, .. } = value {
            value = inner;
        }
        value
    }

    /// 一个 Map 值的值类型（C 表示）。拿不到就 None。
    /// 一个**字段读取**的声明类型（`r.m` / `o.xs` 的 `Ty`）。
    ///
    /// 记录里的容器字段（`m: Map<Text, Integer>` / `xs: List<Inner>`）的 V 与元素类型
    /// 只写在**字段声明**上——槽表里没有它（那个位置是字段，不是槽）。
    /// 判据与 `field_list_printer_key` 同一份：字段基座是槽、具名类型查 `slot_types`
    /// （发射期登记的 C 类型名，对合成记录也有效），字段取 `record_declared`。
    fn field_declared_ty(&self, place: &Place) -> Option<crate::ir::Ty> {
        let Place::Field(base, name) = place else {
            return None;
        };
        // `Result<记录, …>.value`：语言层的载荷类型就是那个记录（C 里在 `.obj`）。
        // 缺这一支时 `make()?.id` 的嵌套字段链取不到静态类型，嵌套列表闸门等
        // 「按声明判」的路径会把它当成未知。
        if name == "value" {
            if let Some(record) = self.record_result_record_of(base) {
                return Some(crate::ir::Ty::Named(record));
            }
        }
        // **基座不是槽**（`o.inner.xss`：基座是另一个字段读取）：用
        // `place_static_ty` 取语义类型 → `Ty::Named(记录名)` 再查字段。
        // 以前这里直接 `None`，于是嵌套字段链的静态 Ty 拿不到 → 闸门放行 →
        // 加宽落位按错容器读（P0-S1 的静默错值）。
        let type_name = match &**base {
            Place::Slot(slot) => match self.slot_types.get(&slot.0) {
                Some(ctype) => ctype.clone(),
                None => match self.slot_mir_types.get(&slot.0)? {
                    Ty::Named(name) => name.clone(),
                    _ => return None,
                },
            },
            other => match self.place_static_ty(other)? {
                Ty::Named(name) => name.clone(),
                _ => return None,
            },
        };
        self.record_declared
            .get(type_name.as_str())?
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, ty)| ty.clone())
    }

    /// 记录列表元素键 → 元素的 **C 值类型**（`hi_map` / `hi_json*` / 记录名）。
    ///
    /// 槽与字段两条来源共用这一处：键的形态（`hi_map#<V>` 前缀 / `hi_json*`）
    /// 决定「怎么从 `void**` 里取出来」，与 `emit_place` 的 `hi_rlist` 分支同一条判据。
    fn rlist_element_ctype_of_key(key: &str) -> Option<String> {
        // 键语法只有一份（见 `ValueKey`），这里只做「键 → 元素的 C 值类型」的投影：
        // Map 键的元素是 `hi_map` 值、列表键的元素是那个容器、其余（记录 / Json）
        // 的键文本**本身就是**元素的 C 类型。
        match ValueKey::parse(key) {
            ValueKey::Map(_) => Some("hi_map".to_string()),
            ValueKey::List(container) => Some(container),
            ValueKey::Scalar(text) => Some(text),
        }
    }

    fn map_value_of(&self, value: &Value) -> Option<String> {
        let value = Self::strip_sequence(value);
        match value {
            Value::Load(Place::Slot(slot)) => self.map_values.get(&slot.0).cloned(),
            // **记录字段里的 Map**（`record R { m: Map<Text, Integer> }` + `print(r.m)`）：
            // V 只写在字段声明上，槽表里没有这个位置。缺这一支时打印
            // `print(r.m)` 报「无法确定要打印的 Map 的值类型（V 未登记）」——
            // 而同一个 Map 落到槽上再打印是通的。
            Value::Field(place) => {
                let declared = self.field_declared_ty(place)?;
                // n08：字段可以是可空 Map（`r.m: Map<Text, Integer>?`），V 仍只在声明上。
                let value = map_value_ty_of(&declared)?;
                self.map_value_ctype_of_ty(value)
            }
            Value::Call {
                callee: Callee::Function { name, .. },
                ..
            } => self
                .function_name(name)
                .and_then(|actual| self.fn_map_values.get(&actual).cloned()),
            // 字面量：值的形态决定 V（与旧路径同一套判定：必须同为一种类型）
            Value::Map { entries, .. } => {
                let (_, first) = entries.first()?;
                let ty = self.map_value_key_of_value(first)?;
                if entries
                    .iter()
                    .any(|(_, value)| self.map_value_key_of_value(value).as_deref() != Some(ty.as_str()))
                {
                    return None;
                }
                Some(ty)
            }
            // `set` / `remove` / `mapValues` 都**保持 V**（map.md：更新一律返回新 Map，
            // 只有 mapValues 换值类型，它的 V 由实参 lambda 决定，这里给不出）。
            Value::Call {
                callee: Callee::Method(method),
                recv: Some(receiver),
                ..
            } if matches!(method.as_str(), "set" | "remove") => self.map_value_of(receiver),
            // `mapValues` **换**值类型：V2 是实参 lambda 的返回类型，在
            // `prepare_map_value_lambdas` 里登记（`closure_ret_types`）。
            Value::Call {
                callee: Callee::Method(method),
                args,
                ..
            } if crate::overload::same_fn_name(method, "mapValues") => {
                let argument = args.first()?;
                let Value::Closure { id, .. } = &argument.value else {
                    return None;
                };
                self.closure_ret_types.get(&id.0).cloned()
            }
            // n10：`Map<Text, V>.get(k)` 命中时给出 V。V 本身是 Map 时，
            // 结果（可选 Map）的载荷 V 是内层 V（剥掉一层 `hi_map#`）。
            Value::Call {
                callee: Callee::Method(method),
                recv: Some(receiver),
                ..
            } if crate::overload::same_fn_name(method, "get")
                && self.value_ctype_opt(receiver).as_deref() == Some("hi_map") =>
            {
                let value = self.map_value_of(receiver)?;
                match ValueKey::parse(&value) {
                    ValueKey::Map(inner) => Some(inner.text()),
                    _ => None,
                }
            }
            // n08：用户类 / 记录方法返回 Map?（或 Map）时，V 在 MethodPlan 的 ret_ty 上。
            // 缺这一支时 `print(b.get())` 与 `let g = b.get(); print(g)` 拿不到 V。
            Value::Call {
                callee: Callee::Method(method),
                recv: Some(receiver),
                ..
            } => {
                let recv_ty = self.value_ctype_opt(receiver)?;
                let planned = self.class_methods.iter().find(|planned| {
                    crate::overload::same_fn_name(&planned.name, method)
                        && if planned.is_class {
                            format!("hi_cls_{}", planned.owner) == recv_ty
                        } else {
                            planned.owner == recv_ty
                        }
                })?;
                let value = map_value_ty_of(&planned.ret_ty)?;
                self.map_value_ctype_of_ty(value)
            }
            // 容器列表的**元素**（`ms[0]`，`ms: List<Map<Text, V>>`）：V 在元素列表的
            // 打印机键里（`hi_map#<V>`，见 `note_record_list_element`）。缺这一支时
            // `print(ms[0])` 拿不到 V，落到下面 `printer = "0"` 的兜底——运行时按
            // `null` 落地，印出 `{a: null}`（**静默错值**，实测于 2026-12-05）。
            Value::Load(Place::Index(base, _)) | Value::Index(Place::Index(base, _)) => {
                let Place::Slot(slot) = &**base else {
                    return None;
                };
                let key = self.rlist_printers_keys.get(&slot.0)?;
                // 键语法只有一份（见 `ValueKey`）：取 Map 键里的 V，其余键形态不答。
                match ValueKey::parse(key) {
                    ValueKey::Map(value) => Some(value.text()),
                    _ => None,
                }
            }
            // `Map.from(list)`：V 来自实参 `List<MapEntry<K, V>>` 的 V。
            Value::Call {
                callee: Callee::Builtin { owner, name },
                args,
                ..
            } if owner == "Map" && crate::overload::same_fn_name(name, "from") => {
                self.entries_value_ctype(&args.first()?.value)
            }
            // n08：`m ?? { ... }` 的结果是载荷 Map；V 从左值（可空 Map）或右值取得，
            // 与 print / 比较同一份 V 判决（否则 `print(r.m ?? {...})` 拿不到 V）。
            Value::Binary { op: BinOp::Coalesce, left, right, .. } => self
                .map_value_of(left)
                .or_else(|| self.map_value_of(right)),
            // n08：有返回标注的闭包返回 Map（载荷）时，V 在闭包声明类型上。
            Value::Call { callee: Callee::Closure { id, .. }, .. } => self
                .closure_ret_tys
                .get(&id.0)
                .and_then(map_value_ty_of)
                .and_then(|value| self.map_value_ctype_of_ty(value)),
            _ => None,
        }
    }

    /// 槽是 Map、而 MIR 的槽类型是 `Unknown`（`let more = m.set(…)`）时，
    /// V 只能从右值形态继承（`set` / `remove` 都保持 V）。
    ///
    /// 另一件事：MIR 登记过、但登记的是**粗兜底** `hi_int` 时，初值形态可以反超
    /// （判据见 `map_value_overtakes_fallback`）。这正是
    /// `let m = { "k": Json.of(9) }` 的缺陷所在：MIR 的 V 落 `Int`、
    /// 打印器走整数分支，解释器 `{k: 9}`、C `{k: 0}`。
    fn note_map_value_from_init(
        &mut self,
        slot: crate::ir::SymbolId,
        value: &Value,
        evidence: Option<MapVEvidence<'_>>,
    ) {
        // n08：可空 Map 的初值（`let g = b.get()` / 可空 Map 的别名）同样要把 V
        // 从初值形态搬进本槽的登记表；只认 hi_map 会让可空 Map 的 V 丢失。
        if !matches!(self.value_ctype_opt(value).as_deref(), Some("hi_map" | "hi_opt_map")) {
            return;
        }
        let Some(value_ty) = self.map_value_of(value) else {
            return;
        };
        match self.map_values.get(&slot.0).cloned() {
            // 没有登记（MIR 的 V 是 Unknown）：细来源照旧补上。
            None => {
                self.map_values.insert(slot.0, value_ty);
            }
            // 已经登记、且与初值形态一致：不动。
            Some(existing) if existing == value_ty => {}
            // 已经登记、但不一致：只有「粗兜底被细来源反超」这一种情形才覆盖。
            Some(existing) => {
                if self.map_value_overtakes_fallback(&existing, &value_ty, value, evidence) {
                    self.map_values.insert(slot.0, value_ty);
                }
            }
        }
    }

    /// 「MIR 登记的粗兜底 V」能不能被**初值形态**反超。
    ///
    /// 与列表那两处（`slot_ctype` 的「文本列表反超」、`ir_to_llvm::emit_decl`）
    /// 同一精神：`lower::fill_slot_types` 用 `literal_init_ty` 看初值时，
    /// **不是字面量**的条目值（调用 / 读槽 / 字段）一律兜底 `Int`
    /// （`lower.rs` 里 `literal_init_ty` 的 `_ => Ty::Int`）——`Json.of(9)`
    /// 就是这一类。发射时值到底是什么形态，只有这里知道。
    ///
    /// 四条同时成立才反超：
    ///
    /// 1. 已登记的是 `hi_int`——`literal_init_ty` 唯一的兜底值，也是
    ///    `slot_ctype` 里「MIR 说是 hi_int」那条反超的同一判据。已登记是别的
    ///    类型说明 MIR 拿到过更细的信息，不动；
    /// 2. 初值（剥掉 `Sequence`）是 **Map 字面量**：`map_value_of` 只对它逐条目
    ///    比对形态，给出的 V 与 `emit_map` 给值槽打标签用的**同一个**
    ///    `value_ctype` 一致——所以反超不会造出「按 A 装箱、按 B 拆箱」；
    /// 3. 细来源给出的是另一个类型（调用方已保证）；
    /// 4. 证据证明**用户没写 V 注解**（`MapVEvidence`）。
    ///
    /// 为什么不会误伤 `Map<Text, Integer>`：函数体内的注解在 `Decl.ty` 上，
    /// 写了就**不是** `Ty::Unknown`，第 4 条直接不成立；顶层的 `GlobalVar.ty`
    /// 在无注解时才被补成 `Map(Text, Int)`，与用户真写 `Map<Text, Integer>`
    /// 同形——但后者若给出 Json / Text 值，`check` 会先拒（与
    /// `top_level_annotation` 对列表「矛盾注解 check 先拒」同一条理由），
    /// 能走到发射的一定是「注解本来就与初值吻合」。真的整数 Map
    /// （`let m = {"k": 9}`）里 `fine == "hi_int"`，第 1 条就不成立。
    fn map_value_overtakes_fallback(
        &self,
        existing: &str,
        fine: &str,
        value: &Value,
        evidence: Option<MapVEvidence<'_>>,
    ) -> bool {
        if existing != "hi_int" || fine == "hi_int" {
            return false;
        }
        if !matches!(Self::strip_sequence(value), Value::Map { .. }) {
            return false;
        }
        match evidence {
            // 函数体内的 `let`：`Stmt::Decl.ty` 无注解就是 `Ty::Unknown`
            // （它不会被任何东西补过），这是确定事实。
            Some(MapVEvidence::Decl(ty)) => matches!(ty, Ty::Unknown),
            // 顶层 `let`：只承认「声明 V 恰好就是 Int」这一种形状——
            // 那既可能是补出来的，也可能是用户写的 `Integer`；用户的注解若与
            // 初值矛盾，`check` 早就拒了（见函数注释第 4 条）。
            Some(MapVEvidence::Global(ty)) => match ty {
                Ty::Map(_, inner) => {
                    self.map_value_ctype_of_ty(inner).as_deref() == Some("hi_int")
                }
                _ => false,
            },
            // 没有证据（重新赋值 / 提升成 static 的全局 / 其它路径）：不反超。
            None => false,
        }
    }

    /// `hi_entries` 值的 V（C 表示）。
    ///
    /// 条目流的来源只有三种：`m.entries()`（V 就是那个 Map 的 V）、
    /// `[MapEntry(…)]` 字面量、以及承载它们的变量。
    fn entries_value_ctype(&self, value: &Value) -> Option<String> {
        let value = Self::strip_sequence(value);
        match value {
            Value::Call {
                callee: Callee::Method(method),
                recv: Some(receiver),
                ..
            } if crate::overload::same_fn_name(method, "entries") => self.map_value_of(receiver),
            Value::Load(Place::Slot(slot)) => self.entry_values.get(&slot.0).cloned(),
            Value::List { items, .. } => match items {
                crate::ir::ListInit::Items(items) => items.first().and_then(|item| {
                    // `MapEntry(key:, value:)`：实参按源码顺序，第 2 个是值。
                    match item {
                        Value::Call { args, .. } => {
                            args.get(1).and_then(|arg| self.value_ctype_opt(&arg.value))
                        }
                        _ => None,
                    }
                }),
                _ => None,
            },
            _ => None,
        }
    }

    /// `hi_vlist` / `hi_rlist` 值的元素 V（C 表示）。
    fn vlist_value_ctype(&self, value: &Value) -> Option<String> {
        let value = Self::strip_sequence(value);
        match value {
            Value::Call {
                callee: Callee::Method(method),
                recv: Some(receiver),
                ..
            } if crate::overload::same_fn_name(method, "values") => self.map_value_of(receiver),
            // 值槽列表的**变换型**结果（`sorted` / `clone` / `slice` / `distinct` /
            // `concat` / `iter` / `to`）：元素 V 跟随接收者（concat 的类型检查
            // 已要求两侧同型）。少了这一支，`print(xs.distinct())` 会在打印分派处
            // 报「无法判断这个值槽列表的元素类型 V」——而它的 V 明明就是 xs 的 V。
            Value::Call {
                callee: Callee::Method(method),
                recv: Some(receiver),
                ..
            } if ["sorted", "clone", "slice", "distinct", "concat", "iter", "to"]
                .iter()
                .any(|name| crate::overload::same_fn_name(method, name)) =>
            {
                self.vlist_value_ctype(receiver)
            }
            // 列表字面量（`print([1.5, 2.5].sorted())`）：V 由 `list_kind` 给出
            // ——它同时是 `emit_list` 的判据，不能另推一套。
            Value::List { items, .. } => match self.list_kind(items) {
                ListKind::Values(ty) => Some(ty),
                _ => None,
            },
            // 读槽：与下标读同一个入口（`vlist_element_ctype_of`）。
            //
            // 以前这里只查 `vlist_values`（发射期登记的表，只有「字面量的 V」与
            // 「`Map.values()` 的 V」进得去），于是 `fn show(xs: List<Number>)
            // { print(xs) }` 报「无法判断这个值槽列表的元素类型 V」——形参没有值可看，
            // 但它的 V 明明白白写在注解上（MIR 的 `Ty::List`）。
            Value::Load(Place::Slot(slot)) => self.vlist_element_ctype_of(&Place::Slot(*slot)),
            _ => None,
        }
    }

    /// 记下这个槽承载的容器 V（`hi_vlist` / `hi_rlist` / `hi_entries`）：
    ///
    /// MIR 的槽类型只到容器这一层（`List` / `Map`），而打印与 `entry.value`
    /// 拆箱需要元素 V。声明处是唯一能确定它的地方——与方法里 `map_value_of`
    /// 同一条思路，不额外造一张「按名字」的表。
    fn note_container_value(&mut self, slot: crate::ir::SymbolId, value: &Value) {
        match self.value_ctype_opt(value).as_deref() {
            Some("hi_vlist") | Some("hi_rlist") => {
                if let Some(element) = self.vlist_value_ctype(value) {
                    self.vlist_values.insert(slot.0, element);
                }
            }
            Some("hi_entries") => {
                if let Some(element) = self.entries_value_ctype(value) {
                    self.entry_values.insert(slot.0, element);
                }
            }
            _ => {}
        }
    }

    /// 记下记录列表槽的元素记录 / 类（`hi_rlist` 取值要按它解引用）。
    ///
    /// 类型来源按优先级：MIR 的槽类型（`Ty::List(记录)`——写注解的声明与形参都有）、
    /// 初值形态（无注解的 `[User(…)]` 字面量、返回 `List<User>` 的函数调用）。
    /// 两处都要，因为 `let users = [User(…)]` 这种写法在 MIR 里未必带注解类型。
    fn note_record_list_element(
        &mut self,
        slot: crate::ir::SymbolId,
        mir: &Mir,
        value: Option<&Value>,
    ) {
        let element = match mir.slot_type(slot) {
            Some(Ty::List(inner)) => self.record_name_of_ty(inner),
            _ => None,
        }
        .or_else(|| value.and_then(|value| self.record_list_element_of_value(value, mir)));
        if let Some(element) = element {
            self.rlist_elements.insert(slot.0, element);
        }
        // 打印器键另登记一份：Map / Json 元素的列表**没有**记录名，
        // 但同样要能打印（见 `note_rlist_printer_key_of_ty`）。
        let key = match mir.slot_type(slot) {
            Some(Ty::List(inner)) => self.rlist_printer_key_of_ty(inner),
            _ => None,
        }
        .or_else(|| value.and_then(|value| self.rlist_printer_key_of_value(value, mir)));
        if let Some(key) = key {
            self.rlist_printers_keys.insert(slot.0, key);
        }
    }

    /// `hi_rlist` 的**打印器键**：记录名 / `hi_map#<V 的 C 类型>` / `hi_json*`。
    ///
    /// 与 `rlist_elements`（解引用用）是**两件事**，故意分开：
    ///
    /// | 键 | 谁记的 | 干什么用 |
    /// |---|---|---|
    /// | 记录名 | `rlist_elements` | `*(const User *)hi_rlist_get(…)` |
    /// | `hi_map#<V>` | `rlist_printers_keys` | `hi_print_map_fields(…, <V 的值槽打印器>)` |
    /// | `hi_json*` | `rlist_printers_keys` | `hi_print_json_value((hi_json *)…)` |
    ///
    /// 记录那一种两边都登记（同一个名字），所以打印分派仍然只查一张表。
    fn note_rlist_printer_key_of_ty(&mut self, slot: crate::ir::SymbolId, ty: &Ty) {
        let key = match ty {
            Ty::List(inner) => self.rlist_printer_key_of_ty(inner),
            _ => None,
        };
        if let Some(key) = key {
            self.rlist_printers_keys.insert(slot.0, key);
        }
    }

    /// 元素类型（`Ty`）→ `hi_rlist` 的打印器键；不是记录 / Map / Json 就 `None`。
    ///
    /// 与 `list_kind` 的元素类别判决**同源**（记录 → 布局表、Map → `hi_map`、
    /// Json → `is_json_ctype`），所以「发什么容器」与「怎么打印」不会各认一套。
    fn rlist_printer_key_of_ty(&self, inner: &Ty) -> Option<String> {
        // Map 元素：键要带上值类型 V——打印 Map 时必须给它那份值槽打印器。
        if let Ty::Map(_, value) = inner {
            let value_ty = self.map_value_ctype_of_ty(value)?;
            return Some(format!("hi_map#{value_ty}"));
        }
        // **嵌套列表**（`List<List<T>>`）：元素是另一个列表容器 → `hi_list#<容器>`。
        //
        // 容器 ctype 由 `list_ctype_of_ty` 给（与签名 / 生成侧同一份判据），但入参
        // 必须是**内层列表的元素类型**：这里拿到的是外层列表的元素类型
        // `List<T>`，而 `list_ctype_of_ty` 问的是「`List<arg>` 用什么容器」。
        if let Ty::List(element) = inner {
            let container = self.list_ctype_of_ty(element)?;
            return Some(ValueKey::List(container.to_string()).text());
        }
        // **记录优先**：用户可能自己定义一个叫 `Json` 的记录，`map_value_kind`
        // 会先命中 `name == "Json"` 那一格。布局表才是「它到底是不是记录」的
        // 事实，所以这一句必须排在 Json 之前。
        if let Some(record) = self.record_name_of_ty(inner) {
            return Some(record);
        }
        // 其余类别走共享判决点 `map_value_kind`（与 `list_ctype_of_ty` 同一份）。
        match map_value_kind(inner)? {
            // Json 句柄：元素本身就是 `hi_json *`，打印走原生模块的入口。
            MapValueKind::Json => Some("hi_json*".to_string()),
            _ => None,
        }
    }

    /// 记录 / 类的**列表字段**在 C 侧的打印器键（`print(o.xs)` 用）。
    ///
    /// 判据与槽那条**同一个** `rlist_printer_key_of_ty`：字段的声明类型就是那条事实。
    /// 只在字段基座是具名记录 / 类时才查得到；其余（下标、嵌套字段）返回 `None`，
    /// 调用方保留原来的明确报错——不猜元素类型（猜错就是按指针印值）。
    fn field_list_printer_key(&self, place: &Place) -> Option<String> {
        let Place::Field(base, name) = place else {
            return None;
        };
        // 字段基座必须是**槽**（`o.xs` 的 `o`）；嵌套字段 / 下标基座这里不追——
        // 追下去就是另写一套路径类型推断，而这条缺口只需要覆盖最常见的一层。
        let Place::Slot(slot) = &**base else {
            return None;
        };
        // **先查发射期登记的 `slot_types`，再退回 MIR 类型**。
        //
        // MIR 里 `let h = Header()` 的槽是 `Ty::Unknown`（内建 net 记录不在
        // `lower::type_names` 里，下降阶段不知道它是构造），只有发射期补登的
        // `slot_types` 才知道它是 `Header`。只查 MIR 时这条判据对
        // `print(h.entries)` 恒为 `None`，于是报「元素类型没有登记在声明处」。
        let type_name = match self.slot_types.get(&slot.0) {
            Some(ctype) => ctype.clone(),
            None => match self.slot_mir_types.get(&slot.0)? {
                Ty::Named(name) => name.clone(),
                _ => return None,
            },
        };
        let declared = self.record_declared.get(type_name.as_str())?;
        let (_, ty) = declared.iter().find(|(field, _)| field == name)?;
        let Ty::List(inner) = ty else {
            return None;
        };
        self.rlist_printer_key_of_ty(inner)
    }

    /// 从**声明的类型**登记记录列表元素（形参 / 顶层全局：它们的类型不在
    /// `Mir::slot_types` 里，而是在 `Function::params` / `Mir::globals` 上）。
    fn note_record_list_element_of_ty(&mut self, slot: crate::ir::SymbolId, ty: &Ty) {
        let element = match ty {
            Ty::List(inner) => self.record_name_of_ty(inner),
            _ => None,
        };
        if let Some(element) = element {
            self.rlist_elements.insert(slot.0, element);
        }
        // 形参 / 全局同样要登记打印器键：`fn show(xs: List<Map<Text, Integer>>)`
        // 的 V 只写在注解上（没有值可看），漏了这一句 `print(xs)` 就报
        // 「无法确定打印器」——而同一个程序在函数体内联打印是通的。
        self.note_rlist_printer_key_of_ty(slot, ty);
    }

    /// 一个**值**是记录列表时，它的元素记录 / 类的 C 类型。
    fn record_list_element_of_value(&self, value: &Value, mir: &Mir) -> Option<String> {
        match value {
            Value::List {
                items: crate::ir::ListInit::Items(items),
                ..
            } => {
                let ty = self.value_ctype_opt(items.first()?)?;
                if self.record_layouts.iter().any(|(name, _)| *name == ty)
                    || self.class_layouts.iter().any(|(name, _)| *name == ty)
                {
                    Some(ty)
                } else {
                    None
                }
            }
            // `let users = make()`：元素类型在**被调函数的返回标注**上。
            Value::Call {
                callee: Callee::Function { name, .. },
                ..
            } => {
                let function = mir.functions.iter().find(|f| &f.name == name)?;
                match &function.ret {
                    Ty::List(inner) => self.record_name_of_ty(inner),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// 一个**值**是 `hi_rlist` 时，它的打印器键（判据见
    /// `note_rlist_printer_key_of_ty`）。来源与 `record_list_element_of_value` 逐条
    /// 对应，只是元素类别放宽到「记录 / Map / Json」三种。
    fn rlist_printer_key_of_value(&self, value: &Value, mir: &Mir) -> Option<String> {
        match value {
            // 列表字面量：交给 `rlist_print_key_of_literal`（打印内联字面量走的
            // 就是那一个），不再另写一份元素类别判决。
            Value::List {
                items: crate::ir::ListInit::Items(items),
                ..
            } => self.rlist_print_key_of_literal(items),
            Value::Call {
                callee: Callee::Function { name, .. },
                ..
            } => {
                let function = mir.functions.iter().find(|f| &f.name == name)?;
                match &function.ret {
                    Ty::List(inner) => self.rlist_printer_key_of_ty(inner),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// 一个 Map 表达式的值类型（C 表示），**优先查 MIR 的声明类型**。
    ///
    /// `map_values` 是**发射期**登记的表，在预扫描阶段还不完整；而声明类型
    /// （`Mir::slot_types` 里 `Map(Text, V)` 的 V、字面量的首个值、函数返回类型）
    /// 那时已经可用。两条来源合成一个入口，避免预扫描与发射各推一套。
    fn map_value_ctype_mir(&self, value: &Value, mir: &Mir) -> Option<String> {
        match value {
            Value::Load(Place::Slot(slot)) => match mir
                .slot_type(*slot)
                .and_then(map_value_ty_of)
                .cloned()
            {
                Some(inner) => self
                    .map_value_ctype_of_ty(&inner)
                    .or_else(|| Some(self.param_ctype(inner))),
                None => self.map_values.get(&slot.0).cloned(),
            },
            other => self.map_value_of(other),
        }
    }

    /// 扫全模块，登记 `mapValues` 的 lambda 的形参 / 返回 C 类型（见调用点注释）。
    fn prepare_map_value_lambdas(&mut self, mir: &Mir) {
        let mut found: Vec<(u32, String)> = Vec::new();
        for function in &mir.functions {
            self.collect_map_value_lambdas(&function.body, mir, &mut found);
        }
        for layout in &mir.types {
            for method in &layout.methods {
                self.collect_map_value_lambdas(&method.body, mir, &mut found);
            }
        }
        for closure in &mir.closures {
            self.collect_map_value_lambdas(&closure.body, mir, &mut found);
        }
        for (id, value_ty) in found {
            let Some(closure) = mir.closures.get(id as usize) else {
                continue;
            };
            // 形参：mapValues 的 lambda 只有一个形参，其类型就是 V。
            let params: Vec<String> = closure
                .params
                .iter()
                .enumerate()
                .map(|(index, (slot, _, _))| {
                    let ty = if index == 0 {
                        value_ty.clone()
                    } else {
                        "hi_int".to_string()
                    };
                    // 同时写进 `slot_types`：闭包体里读形参走的是槽表，
                    // 而 `emit_closure` 的声明也从这里取，两处不会分叉。
                    self.slot_types.insert(slot.0, ty.clone());
                    ty
                })
                .collect();
            // 返回类型：闭包体尾值的 C 类型（`v => v * 2.0` → hi_float）。
            // 推断不出来时退回 `Unknown` 的既有表示（hi_int），与旧路径同口径。
            let ret = closure
                .body
                .tail
                .as_ref()
                .and_then(|value| self.value_ctype_opt(value))
                .unwrap_or_else(|| "hi_int".to_string());
            self.closure_param_types.insert(id, params);
            self.closure_ret_types.insert(id, ret);
        }
    }

    /// `prepare_map_value_lambdas` 的扫描腿：找 `m.mapValues(lambda)`。
    ///
    /// 只关心一种形状（接收者是 Map、实参是闭包字面量），其余一律跳过；但
    /// **必须递归**：mapValues 可以出现在任意嵌套值里（`print(m.mapValues(…))`）。
    fn collect_map_value_lambdas(
        &self,
        block: &crate::ir::Block,
        mir: &Mir,
        found: &mut Vec<(u32, String)>,
    ) {
        for stmt in &block.stmts {
            self.collect_stmt_map_value_lambdas(stmt, mir, found);
        }
        if let Some(tail) = &block.tail {
            self.collect_value_map_value_lambdas(tail, mir, found);
        }
    }

    fn collect_stmt_map_value_lambdas(
        &self,
        stmt: &crate::ir::Stmt,
        mir: &Mir,
        found: &mut Vec<(u32, String)>,
    ) {
        use crate::ir::Stmt;
        match stmt {
            Stmt::Decl { init, .. } => {
                if let Some(init) = init {
                    self.collect_value_map_value_lambdas(init, mir, found);
                }
            }
            Stmt::Assign { target, value, .. } => {
                self.collect_place_map_value_lambdas(target, mir, found);
                self.collect_value_map_value_lambdas(value, mir, found);
            }
            Stmt::Expr(value) => self.collect_value_map_value_lambdas(value, mir, found),
            Stmt::If {
                cond,
                then_block,
                else_block,
                ..
            } => {
                self.collect_value_map_value_lambdas(cond, mir, found);
                self.collect_map_value_lambdas(then_block, mir, found);
                if let Some(otherwise) = else_block {
                    self.collect_map_value_lambdas(otherwise, mir, found);
                }
            }
            Stmt::While { cond, body, .. } => {
                self.collect_value_map_value_lambdas(cond, mir, found);
                self.collect_map_value_lambdas(body, mir, found);
            }
            Stmt::For {
                iterable, body, ..
            } => {
                self.collect_value_map_value_lambdas(iterable, mir, found);
                self.collect_map_value_lambdas(body, mir, found);
            }
            Stmt::Partition {
                iterable,
                parts,
                body,
                ..
            } => {
                self.collect_value_map_value_lambdas(iterable, mir, found);
                self.collect_value_map_value_lambdas(parts, mir, found);
                self.collect_map_value_lambdas(body, mir, found);
            }
            Stmt::Switch {
                scrutinee, arms, ..
            } => {
                self.collect_value_map_value_lambdas(scrutinee, mir, found);
                for arm in arms {
                    match &arm.body {
                        crate::ir::MatchBody::Block(block) => {
                            self.collect_map_value_lambdas(block, mir, found)
                        }
                        crate::ir::MatchBody::Value(value) => {
                            self.collect_value_map_value_lambdas(value, mir, found)
                        }
                    }
                }
            }
            Stmt::Block(inner) => self.collect_map_value_lambdas(inner, mir, found),
            Stmt::Return { value, .. } => {
                if let Some(value) = value {
                    self.collect_value_map_value_lambdas(value, mir, found);
                }
            }
            Stmt::PropagateIfErr { .. } | Stmt::Break { .. } | Stmt::Continue { .. } => {}
        }
    }

    fn collect_place_map_value_lambdas(
        &self,
        place: &Place,
        mir: &Mir,
        found: &mut Vec<(u32, String)>,
    ) {
        match place {
            Place::Slot(_) => {}
            Place::Index(base, index) => {
                self.collect_place_map_value_lambdas(base, mir, found);
                self.collect_value_map_value_lambdas(index, mir, found);
            }
            Place::Field(base, _) => self.collect_place_map_value_lambdas(base, mir, found),
            Place::Deref(value) => self.collect_value_map_value_lambdas(value, mir, found),
        }
    }

    fn collect_value_map_value_lambdas(
        &self,
        value: &Value,
        mir: &Mir,
        found: &mut Vec<(u32, String)>,
    ) {
        match value {
            Value::Literal(_) | Value::VariantValue(_) | Value::Quote { .. } => {}
            // `self` 是方法体里的当前实例：既不是字面量也不含嵌套表达式，无 lambda 可收。
            Value::SelfValue => {}
            Value::Load(place) | Value::Index(place) | Value::Field(place) => {
                self.collect_place_map_value_lambdas(place, mir, found)
            }
            Value::Call {
                callee,
                recv,
                args,
                ..
            } => {
                if let (Callee::Method(name), Some(receiver)) = (callee, recv.as_deref()) {
                    if crate::overload::same_fn_name(name, "mapValues") {
                        if let Some(value_ty) = self.map_value_ctype_mir(receiver, mir) {
                            if let Some(argument) = args.first() {
                                if let Value::Closure { id, .. } = &argument.value {
                                    found.push((id.0, value_ty));
                                }
                            }
                        }
                    }
                }
                if let Some(receiver) = recv.as_deref() {
                    self.collect_value_map_value_lambdas(receiver, mir, found);
                }
                for arg in args {
                    self.collect_value_map_value_lambdas(&arg.value, mir, found);
                }
            }
            Value::Binary { left, right, .. } => {
                self.collect_value_map_value_lambdas(left, mir, found);
                self.collect_value_map_value_lambdas(right, mir, found);
            }
            Value::Unary { operand, .. } => {
                self.collect_value_map_value_lambdas(operand, mir, found)
            }
            Value::List { items, .. } => match items {
                crate::ir::ListInit::Items(items) => {
                    for item in items {
                        self.collect_value_map_value_lambdas(item, mir, found);
                    }
                }
                crate::ir::ListInit::Sized(len) => {
                    self.collect_value_map_value_lambdas(len, mir, found)
                }
                crate::ir::ListInit::Filled { len, value } => {
                    self.collect_value_map_value_lambdas(len, mir, found);
                    self.collect_value_map_value_lambdas(value, mir, found);
                }
                crate::ir::ListInit::Segmented { len, ops } => {
                    self.collect_value_map_value_lambdas(len, mir, found);
                    for op in ops {
                        match op {
                            crate::ir::ListSegment::Fill(value) => {
                                self.collect_value_map_value_lambdas(value, mir, found);
                            }
                            crate::ir::ListSegment::Started(values)
                            | crate::ir::ListSegment::Ended(values) => {
                                for value in values {
                                    self.collect_value_map_value_lambdas(value, mir, found);
                                }
                            }
                        }
                    }
                }
                crate::ir::ListInit::Holes(holes) => {
                    for hole in holes.iter().flatten() {
                        self.collect_value_map_value_lambdas(hole, mir, found);
                    }
                }
            },
            Value::Map { entries, .. } => {
                for (key, value) in entries {
                    self.collect_value_map_value_lambdas(key, mir, found);
                    self.collect_value_map_value_lambdas(value, mir, found);
                }
            }
            Value::Tuple { items, .. } => {
                for item in items {
                    self.collect_value_map_value_lambdas(item, mir, found);
                }
            }
            Value::Closure { .. } => {}
            Value::If {
                cond,
                then_value,
                else_value,
                ..
            } => {
                self.collect_value_map_value_lambdas(cond, mir, found);
                self.collect_value_map_value_lambdas(then_value, mir, found);
                self.collect_value_map_value_lambdas(else_value, mir, found);
            }
            Value::Match {
                scrutinee, arms, ..
            } => {
                self.collect_value_map_value_lambdas(scrutinee, mir, found);
                for arm in arms {
                    match &arm.body {
                        crate::ir::MatchBody::Block(block) => {
                            self.collect_map_value_lambdas(block, mir, found)
                        }
                        crate::ir::MatchBody::Value(value) => {
                            self.collect_value_map_value_lambdas(value, mir, found)
                        }
                    }
                }
            }
            Value::Interpolate { parts, .. } => {
                for part in parts {
                    if let crate::ir::InterpPart::Value(inner) = part {
                        self.collect_value_map_value_lambdas(inner, mir, found);
                    }
                }
            }
            Value::Comptime { prelude, value, .. }
            | Value::Sequence { prelude, value, .. } => {
                for stmt in prelude {
                    self.collect_stmt_map_value_lambdas(stmt, mir, found);
                }
                self.collect_value_map_value_lambdas(value, mir, found);
            }
            // 赋值表达式：目标位置（下标）与右值都要扫——右值里可能构造 Map 值闭包。
            Value::Assign { target, value, .. } => {
                self.collect_place_map_value_lambdas(target, mir, found);
                self.collect_value_map_value_lambdas(value, mir, found);
            }
        }
    }

    /// 一个 C 类型名 → Map 值类别。`box_value` / `unbox_value` / 值打印器 /
    /// `values()` 的列表形态都从这里分派，不各写一张 if 链。
    fn map_value_kind_of_ctype(&self, ctype: &str) -> Result<MapValueKind, String> {
        // **先按唯一的一份键语法解析**（见 `ValueKey`）：本函数答「V 是哪种标量 /
        // 记录 / Json / 一层嵌套 Map」——更深的键与列表键明确拒绝。
        let key = ValueKey::parse(ctype);
        let ValueKey::Scalar(ctype) = &key else {
            // n10：`hi_map#<叶子>`，叶子只收 Integer / Text / Boolean（与共享
            // `is_supported_nested_map_value` 同一集合）。
            if let ValueKey::Map(inner) = &key {
                if let ValueKey::Scalar(leaf) = &**inner {
                    let bare: String = leaf.chars().filter(|c| !c.is_whitespace()).collect();
                    if matches!(bare.as_str(), "hi_int" | "constchar*" | "int") {
                        return Ok(MapValueKind::Map);
                    }
                }
            }
            return Err(format!(
                "ir_to_c 暂不支持作为 Map 值的类型 {}（只支持 Integer / Number / Boolean / Text / 记录 / Json，以及一层嵌套 Map<Text, Map<Text, Integer|Text|Boolean>>）",
                key.text()
            ));
        };
        // 指针声明有两种既存写法（`hi_json*` / `hi_json *`），比对前抹掉空白。
        let bare: String = ctype.chars().filter(|c| !c.is_whitespace()).collect();
        match bare.as_str() {
            "hi_int" => Ok(MapValueKind::Int),
            "hi_float" => Ok(MapValueKind::Num),
            "int" => Ok(MapValueKind::Bool),
            "constchar*" => Ok(MapValueKind::Text),
            "hi_json*" => Ok(MapValueKind::Json),
            other
                if self.record_layouts.iter().any(|(name, _)| name == other)
                    || self.class_layouts.iter().any(|(name, _)| name == other) =>
            {
                Ok(MapValueKind::Record)
            }
            other => Err(format!(
                "ir_to_c 暂不支持作为 Map 值的类型 {other}（只支持 Integer / Number / Boolean / Text / 记录 / Json）"
            )),
        }
    }

    /// `Ty` → 本后端的 V 类型名（走共享的 `map_value_kind` 判决）。
    fn map_value_ctype_of_ty(&self, ty: &Ty) -> Option<String> {
        match map_value_kind(ty)? {
            MapValueKind::Int => Some("hi_int".to_string()),
            MapValueKind::Num => Some("hi_float".to_string()),
            MapValueKind::Bool => Some("int".to_string()),
            MapValueKind::Text => Some("const char*".to_string()),
            MapValueKind::Json => Some("hi_json *".to_string()),
            // 记录 / 类：C 侧是 typedef 出来的真实类型名（`hi_cls_<Name>` / `<Name>`）。
            MapValueKind::Record => match self.param_ctype(ty.clone()).as_str() {
                "hi_int" => None,
                other => Some(other.to_string()),
            },
            // n10：V 本身是 Map，键要带上内层 V（`hi_map#<内层键>`）。
            MapValueKind::Map => self.map_value_key_of_ty(ty),
        }
    }

    /// n10：把一个**已判为受支持**的 V `Ty` 编成值键文本（`Integer` → `hi_int`，
    /// `Map<Text, Integer>` → `hi_map#hi_int`）。只服务 Map 值 = Map 的一层嵌套；
    /// 叶子由调用方用 `is_supported_nested_map_value` 收窄。
    fn map_value_key_of_ty(&self, ty: &Ty) -> Option<String> {
        match ty {
            Ty::Int => Some("hi_int".to_string()),
            Ty::Text => Some("const char*".to_string()),
            Ty::Bool => Some("int".to_string()),
            Ty::Map(key, value)
                if matches!(key.as_ref(), Ty::Text)
                    && matches!(value.as_ref(), Ty::Int | Ty::Text | Ty::Bool) =>
            {
                Some(format!("hi_map#{}", self.map_value_key_of_ty(value)?))
            }
            _ => None,
        }
    }

    /// n10：一个值作为「Map 的 V」时的键（`hi_map#<内层键>` 或标量 ctype）。
    /// 不是 Map 的值返回其普通 ctype；Map 值返回它自己的 V 键（内层 Map 再套一层）。
    fn map_value_key_of_value(&self, value: &Value) -> Option<String> {
        let ctype = self.value_ctype_opt(value)?;
        if ctype == "hi_map" {
            let inner = self.map_value_of(value)?;
            // 只放行一层叶子（Integer / Text / Boolean）；更深 / Number / 记录 / Json
            // 一律返回 None → 上层明确报错（不生成按错宽度读的 C）。
            if matches!(inner.as_str(), "hi_int" | "const char*" | "int") {
                Some(format!("hi_map#{inner}"))
            } else {
                None
            }
        } else {
            Some(ctype)
        }
    }

    /// 把 V 装进 hi_val 值槽。标签常量见 runtime 的 `HI_VAL_*`（生成代码写死）。
    ///
    /// 与旧路径 `cbackend::box_value` 逐项同形：两边必须发同一个标签，
    /// 否则同一个 Map 在解释器 / C / LLVM 三处打印出不同的东西。
    fn box_value(&mut self, ctype: &str, expr: &str) -> Result<String, String> {
        match self.map_value_kind_of_ctype(ctype)? {
            MapValueKind::Int => Ok(format!("(hi_val){{ 1, (hi_int)({expr}), 0.0, 0 }}")),
            MapValueKind::Num => Ok(format!("(hi_val){{ 2, 0, (double)({expr}), 0 }}")),
            MapValueKind::Bool => Ok(format!("(hi_val){{ 3, (hi_int)({expr}), 0.0, 0 }}")),
            MapValueKind::Text => Ok(format!("(hi_val){{ 4, 0, 0.0, (void *)({expr}) }}")),
            MapValueKind::Json => {
                self.used_native = true;
                Ok(format!("(hi_val){{ 6, 0, 0.0, (void *)({expr}) }}"))
            }
            MapValueKind::Record => {
                let holder = self.fresh_temp();
                Ok(format!(
                    "({{ {ctype} {holder} = {expr}; (hi_val){{ 5, 0, 0.0, hi_record_box(sizeof({ctype}), &{holder}) }}; }})"
                ))
            }
            // n10：Map 值也按「堆副本指针 + 标签 5」装箱（与记录同一条表示；
            // hi_val 结构不变，内层 V 由键 `hi_map#…` 在生成期携带）。
            MapValueKind::Map => {
                let holder = self.fresh_temp();
                Ok(format!(
                    "({{ hi_map {holder} = {expr}; (hi_val){{ 5, 0, 0.0, hi_record_box(sizeof(hi_map), &{holder}) }}; }})"
                ))
            }
        }
    }

/// 把一个 C 值构造成 JSON 树（`Json.of` 的发射体 / `Json.serialize` 将来共用）。
    ///
    /// 与旧路径 `cbackend::json_build_value_of` **逐项同形**：两边必须发同一批
    /// `hi_json_new_*` / `hi_json_*_set`，否则同一段程序在两条路上构造出不同的树。
    ///
    /// `value` 只用来在 Map 上查 V（`hi_map` 的值槽要先按 V 拆箱再构造子节点）——
    /// 与旧路径「Map 的值类型只能从上下文推断」同一条理由；其余形态只看 C 类型。
    fn json_build(
        &mut self,
        ctype: &str,
        code: &str,
        value: Option<&Value>,
    ) -> Result<String, String> {
        self.used_native = true;
        match ctype {
            "hi_json*" | "hi_json *" => Ok(format!("hi_json_clone_value({code})")),
            "const char*" => Ok(format!("hi_json_new_str({code})")),
            // C 侧 Boolean 是 int、整数是 hi_int：混了就是把 true 变成 1（与旧路径同一条）。
            "int" => Ok(format!("hi_json_new_bool({code})")),
            "hi_int" => Ok(format!("hi_json_new_int((hi_int)({code}))")),
            "hi_float" => Ok(format!("hi_json_new_float({code})")),
            "hi_ilist" => {
                let list = self.fresh_temp();
                let index = self.fresh_temp();
                let tree = self.fresh_temp();
                Ok(format!(
                    "({{ hi_ilist {list} = {code}; hi_json *{tree} = hi_json_new_array({list}.len); for (hi_int {index} = 0; {index} < {list}.len; {index}++) hi_json_array_set({tree}, {index}, hi_json_new_int({list}.items[{index}])); {tree}; }})"
                ))
            }
            "hi_slist" => {
                let list = self.fresh_temp();
                let index = self.fresh_temp();
                let tree = self.fresh_temp();
                Ok(format!(
                    "({{ hi_slist {list} = {code}; hi_json *{tree} = hi_json_new_array({list}.len); for (hi_int {index} = 0; {index} < {list}.len; {index}++) hi_json_array_set({tree}, {index}, hi_json_new_str({list}.items[{index}])); {tree}; }})"
                ))
            }
            "hi_map" => {
                // **静态空 Map 字面量 `{}`：V 在运行时根本用不到**（没有值可装箱、
                // 循环体一次都不进），所以不该去问 V。
                //
                // 以前这里无条件走 `map_value_of`，而它对空字面量走
                // `entries.first()?` → `None`，于是 `Json.of({})` 报「无法确定
                // Map 的值类型」。那是**判据用错了层次**：`{}` 在语言层就是明确的
                // 空对象（`emit_map` 的注释也写着「V 在运行时根本不存在」），
                // 拿不到 V 与「V 推不出来」是两件事。
                //
                // 判据是**「值本身是空 Items 的 Map 字面量」**这一条硬信息，
                // 不是「V 查不到」——非空但 V 推不出的形态仍然落到下面的
                // 明确报错（保留原行为），不会被这条放过。
                // 与 LLVM 侧的空字面量特化（`hi_json_new_object(0)`）同形，
                // 两条后端发同一个节点，不是各造一个「差不多」的对象。
                //
                // 先剥 `Sequence`（与 `map_value_of` 的第一行同一手法）：`?` 传播 /
                // 表达式 if 会把值包一层前置语句，形状会变，但那条信息没变。
                if let Some(Value::Map { entries, .. }) = value.map(Self::strip_sequence) {
                    if entries.is_empty() {
                        // 直接发运行时入口：它本身就是「新分配的空对象」，不需要
                        // 再落一个临时量，也不会与 LLVM 侧的形态分叉。
                        return Ok("hi_json_new_object(0)".to_string());
                    }
                }
                let map = self.fresh_temp();
                let index = self.fresh_temp();
                let tree = self.fresh_temp();
                let value_ty = value
                    .and_then(|value| self.map_value_of(value))
                    .ok_or_else(|| {
                        "ir_to_c 无法确定 Map 的值类型（Json.of 需要 Map<Text, V> 的 V）：请给变量写上 Map<Text, V> 标注"
                            .to_string()
                    })?;
                let slot = format!("{map}.values[{index}]");
                let unboxed = self.unbox_value(&value_ty, &slot)?;
                let child = self.json_build(&value_ty, &unboxed, None)?;
                Ok(format!(
                    "({{ hi_map {map} = {code}; hi_json *{tree} = hi_json_new_object({map}.len); for (hi_int {index} = 0; {index} < {map}.len; {index}++) hi_json_object_set({tree}, {index}, {map}.keys[{index}], {child}); {tree}; }})"
                ))
            }
            other if self.record_layouts.iter().any(|(name, _)| name == other) => {
                let fields = self
                    .record_layouts
                    .iter()
                    .find(|(name, _)| name == other)
                    .map(|(_, fields)| fields.clone())
                    .unwrap_or_default();
                let holder = self.fresh_temp();
                let tree = self.fresh_temp();
                let mut out = format!(
                    "({{ {other} {holder} = {code}; hi_json *{tree} = hi_json_new_object({}); ",
                    fields.len()
                );
                for (index, (field, field_ty)) in fields.iter().enumerate() {
                    let child =
                        self.json_build(field_ty, &format!("{holder}.{field}"), None)?;
                    out.push_str(&format!(
                        "hi_json_object_set({tree}, {index}, \"{}\", {child}); ",
                        Self::escape_c(field)
                    ));
                }
                out.push_str(&format!("{tree}; }})"));
                Ok(out)
            }
            other => Err(format!(
                "ir_to_c 暂不支持把 {other} 转成 Json（见 docs/stdlib/core/json.md「边界」）"
            )),
        }
    }

    /// 值槽列表元素（`hi_vlist`）的解箱入口：按**元素 V** 选一个运行时函数名。
    ///
    /// 与 `unbox_value`（Map 值槽）分开的**唯一处**是 Number：Map 的标签与静态 V
    /// 恒一致（写进去时按 V 打的标签），而列表会经过「`List<Integer>` 拓宽成
    /// `List<Number>`」这条转换——元素带着 Integer 标签进了一个 V 是 Number 的容器。
    /// 语言层的 Number 是 Integer / Float 的联合，所以这里必须读得进两者
    /// （`hi_val_number_of`）；用 `hi_val_float_of` 只取 f 字段，整数元素一律读到 0。
    ///
    /// 其余三种与 `unbox_value` 同一条（标签与 V 恒一致），不另立表示。
    fn vlist_unbox_of(ctype: &str) -> Result<&'static str, String> {
        match ctype {
            "hi_float" => Ok("hi_val_number_of"),
            "hi_int" => Ok("hi_val_int_of"),
            "int" => Ok("hi_val_bool_of"),
            "const char*" => Ok("hi_val_text_of"),
            other => Err(format!(
                "ir_to_c 还不支持把 hi_vlist 的元素当 {other} 读（目前只有 Number / Integer / \
                 Boolean / Text）"
            )),
        }
    }

    /// 把 hi_val 值槽按 V 拆箱。`holder` 必须能取地址（左值表达式）。
    fn unbox_value(&mut self, ctype: &str, holder: &str) -> Result<String, String> {
        match self.map_value_kind_of_ctype(ctype)? {
            MapValueKind::Int => Ok(format!("hi_val_int_of(&({holder}))")),
            MapValueKind::Num => Ok(format!("hi_val_float_of(&({holder}))")),
            MapValueKind::Bool => Ok(format!("((int)hi_val_bool_of(&({holder})))")),
            MapValueKind::Text => Ok(format!("hi_val_text_of(&({holder}))")),
            MapValueKind::Json => {
                self.used_native = true;
                Ok(format!("((hi_json *)hi_val_obj_of(&({holder})))"))
            }
            MapValueKind::Record => {
                // 缺失的槽不能解引用：给出该记录的零值（与旧路径同形）。
                let object = self.fresh_temp();
                let slot = self.fresh_temp();
                Ok(format!(
                    "({{ void *{object} = hi_val_obj_of(&({holder})); {ctype} {slot} = {object} ? *(const {ctype} *){object} : ({ctype}){{0}}; {slot}; }})"
                ))
            }
            // n10：Map 值的拆箱——槽里是指向 hi_map 副本的指针，缺失给零值。
            MapValueKind::Map => {
                let object = self.fresh_temp();
                let slot = self.fresh_temp();
                Ok(format!(
                    "({{ void *{object} = hi_val_obj_of(&({holder})); hi_map {slot} = {object} ? *(const hi_map *){object} : (hi_map){{0, 0, 0}}; {slot}; }})"
                ))
            }
        }
    }

    /// `hi_vlist` 的元素打印器：与 `val_printer` 只差 Number 一种。
    ///
    /// 列表会经过「`List<Integer>` 拓宽成 `List<Number>`」这条转换：元素带着
    /// Integer 标签进了一个 V 是 Number 的容器。按 `v->f` 打印就得到 `[0.0, 0.0]`
    /// （实测，本次缺陷暴露出来的第四处同形问题）。所以列表的 Number 打印器必须
    /// 宽容两种标签（`hi_val_number_of`）。
    ///
    /// Map **不能**跟着改：那边的标签与静态 V 恒一致（写的时候按 V 打的标签），
    /// 改了会漂既有产物（`ir_path_parity` 逐字节比对），而且没有对应的缺陷。
    fn vlist_val_printer(&mut self, _ctype: &str) -> Result<String, String> {
        // **一律按标签印**，不看声明的 V。
        //
        // 原先只有 Number（hi_float）走这一条，其余交回静态 `val_printer`。
        // 但值槽列表的元素标签**不保证与 V 一致**：`List<Integer>` 拓宽成
        // `List<Number>` 时元素仍带 Integer 标签，`concat` 还能把两种标签混进
        // 同一个列表（解释器允许）。静态打印器读的是另一个字段——
        // `[1, 2] ++ [3.5]` 会印成 `[1, 2, 0]`（实测）。
        // 同一个编号空间，但键与 Map 的打印器分开（见上：两者不能合并）。
        let key = "hi_vlist#kind";
        if let Some(name) = self.val_printers.get(key) {
            return Ok(name.clone());
        }
        let name = format!("hi_valprint_{}", self.val_printers.len());
        self.val_printer_prototypes
            .push(format!("static void {name}(const hi_val *v);"));
        // **按标签印**，不按声明的 V：拓宽后的容器里元素带着 Integer 标签，
        // 按 V 用 hi_print_float 会把 1 印成 1.0（与解释器差一层）。
        // 判据在运行时那一处（`hi_print_val_display`），与解释器 Value::Display 同口径。
        self.val_printer_defs.push(format!(
            "static void {name}(const hi_val *v) {{\n    hi_print_val_display(v);\n}}\n"
        ));
        self.val_printers.insert(key.to_string(), name.clone());
        Ok(name)
    }

    /// 记录的 **fmt 池**打印器：`static void hi_fmtprint_N(char *slot, <Record> v)`。
    ///
    /// 运行时只有 `hi_print_<Record>`（直接 `hi_print_str` 到 stdout），**没有**
    /// 「记录 → fmt 池」的入口；而值位置插值（`let s = "p={p}"`）与文本 `+`
    /// 要的是把值追加进池。所以按需生成一份写池的版本。
    ///
    /// 与 `finish` 里的 `hi_print_<Record>` **逐字段同源**：同样的 `Name {` 开头、
    /// 同样的 `" x: "` / `", y: "` 分隔、同样的 `" }"` 结尾，字段打印器一一对应
    /// （`hi_print_int` ↔ `hi_fmt_int`、嵌套记录递归……）。两边一旦分叉，
    /// `print(p)` 与 `print("p={p}")` 就会印出两种文本——这正是本任务要消除的分裂。
    fn record_fmt_printer(&mut self, ctype: &str) -> Result<String, String> {
        if let Some(name) = self.record_fmt_printers.get(ctype) {
            return Ok(name.clone());
        }
        let fields = self
            .record_layouts
            .iter()
            .find(|entry| entry.0.as_str() == ctype)
            .map(|(_, fields)| fields.clone())
            .ok_or_else(|| format!("ir_to_c 里没有记录 {ctype} 的布局，不能生成插值打印器"))?;
        let name = format!("hi_fmtprint_{}", self.record_fmt_printers.len());
        // 先登记名字再拼函数体：嵌套记录（`record Outer { i: Inner }`）要递归，
        // 而编号顺序不该依赖 `mir.types` 的声明顺序。
        self.record_fmt_printers.insert(ctype.to_string(), name.clone());
        let record_names: std::collections::HashSet<String> =
            self.record_layouts.iter().map(|(n, _)| n.clone()).collect();
        let display = net_logical_name(ctype).unwrap_or(ctype);
        let mut body = format!("    hi_fmt_str(slot, \"{display} {{\");\n");
        for (index, (field, fctype)) in fields.iter().enumerate() {
            let separator = if index == 0 { " " } else { ", " };
            body.push_str(&format!(
                "    hi_fmt_str(slot, \"{separator}{field}: \");\n"
            ));
            if record_names.contains(fctype.as_str()) {
                let printer = self.record_fmt_printer(fctype)?;
                body.push_str(&format!("    {printer}(slot, v.{field});\n"));
                continue;
            }
            // DateTime / Duration 的文本与 `hi_print_datetime_fields` /
            // `hi_print_duration_fields` 逐字节相同（运行时没有 fmt 版入口，
            // 这里按同一串字面量展开，不改运行时）。
            if fctype == "hi_datetime" {
                // 注意：格式串里的字面 `{` / `}` 必须写成 `{{` / `}}`。
                body.push_str(&format!(
                    "    hi_fmt_str(slot, \"DateTime {{ unixMillis: \");\n    hi_fmt_int(slot, v.{field}.unix_millis);\n    hi_fmt_str(slot, \", offsetMinutes: \");\n    hi_fmt_int(slot, v.{field}.offset_minutes);\n    hi_fmt_str(slot, \" }}\");\n"
                ));
                continue;
            }
            if fctype == "hi_duration" {
                body.push_str(&format!(
                    "    hi_fmt_str(slot, \"Duration {{ millis: \");\n    hi_fmt_int(slot, v.{field});\n    hi_fmt_str(slot, \" }}\");\n"
                ));
                continue;
            }
            let statement = match fctype.as_str() {
                "hi_int" => format!("hi_fmt_int(slot, v.{field});"),
                // Boolean 的 C 类型是 int，与 hi_int 必须分开（同 fmt_append_code）。
                "int" => format!("hi_fmt_bool(slot, v.{field});"),
                "const char*" => format!("hi_fmt_str(slot, v.{field});"),
                "hi_float" => format!("hi_fmt_float(slot, v.{field});"),
                "hi_opt_int" => {
                    format!("hi_fmt_opt_int(slot, v.{field}.has, v.{field}.value);")
                }
                "hi_opt_str" => {
                    format!("hi_fmt_opt_str(slot, v.{field}.has, v.{field}.value);")
                }
                "hi_opt_float" => {
                    format!("hi_fmt_opt_float(slot, v.{field}.has, v.{field}.value);")
                }
                "hi_opt_bool" => {
                    format!("hi_fmt_opt_bool(slot, v.{field}.has, v.{field}.value);")
                }
                // n01：可空标量列表的字段插值（缺失写 null）。
                "hi_opt_ilist" => format!("hi_fmt_opt_ilist(slot, v.{field}.has, v.{field}.value.len, v.{field}.value.items);"),
                "hi_opt_slist" => format!("hi_fmt_opt_slist(slot, v.{field}.has, v.{field}.value.len, v.{field}.value.items);"),
                "hi_opt_bytes" => format!("hi_fmt_opt_bytes(slot, v.{field}.has, v.{field}.value.len, v.{field}.value.data);"),
                // n08：可空 Map 的字段插值（缺失写 null；V 四类标量按动态标签写池）。
                "hi_opt_map" => format!("hi_fmt_opt_map_display(slot, v.{field}.has, v.{field}.value.len, v.{field}.value.keys, v.{field}.value.values);"),
                // 与 `hi_print_<Record>` 的同一条边界：类字段（`hi_cls_X`）没有
                // 整值打印器，明确报错而不是猜一个。
                // Bytes（ADR 0044 D2）：与 `hi_print_<Record>` 的 hi_print_bytes 同一份
                // 规范文本（运行时共用 hi_bytes_escape），否则 `print(p)` 与 `print("p={p}")`
                // 会把同一个字段印成两种形态。
                "hi_bytes" => {
                    format!("hi_fmt_bytes(slot, v.{field}.len, v.{field}.data);")
                }
                other => {
                    return Err(format!("记录字段 `{field}` 的类型 {other} 还不能插值"))
                }
            };
            body.push_str(&format!("    {statement}\n"));
        }
        body.push_str("    hi_fmt_str(slot, \" }\");\n");
        self.record_fmt_printer_defs.push((
            format!("static void {name}(char *slot, {ctype} v);"),
            format!("static void {name}(char *slot, {ctype} v) {{\n{body}}}\n"),
        ));
        Ok(name)
    }

    /// V 的值打印器：`static void hi_valprint_N(const hi_val *v)`，给 hi_print_map_fields 当回调。
    ///
    /// 与旧路径**逐字同形**（函数名按首次使用顺序编号、函数体一致），否则
    /// `ir_path_parity` 的产物会漂。记录值的打印函数只有生成代码能给——
    /// 运行时不知道记录长什么样。
    fn val_printer(&mut self, ctype: &str) -> Result<String, String> {
        if let Some(name) = self.val_printers.get(ctype) {
            return Ok(name.clone());
        }
        let name = format!("hi_valprint_{}", self.val_printers.len());
        // **先登记名字再生成函数体**：Map 值（n10）的打印器会递归要内层 V 的打印器，
        // 先登记才不会让内外两层抢到同一个 `hi_valprint_N` 编号。
        self.val_printers.insert(ctype.to_string(), name.clone());
        // 键语法只有一份（见 `ValueKey`）：值槽打印器认标量 / 记录 / Json，
        // 也认一层嵌套的 `hi_map#<叶子键>`（n10）。更深的容器键仍明确拒绝。
        let body = match ValueKey::parse(ctype) {
            ValueKey::Map(inner) => {
                let printer = self.val_printer(&inner.text())?;
                format!(
                    "    hi_map m = *(const hi_map *)v->p;\n    hi_print_map_fields(m.len, m.keys, m.values, {printer});"
                )
            }
            ValueKey::Scalar(text) => match text.as_str() {
                "hi_int" => "    hi_print_int(v->i);".to_string(),
                "hi_float" => "    hi_print_float(v->f);".to_string(),
                "int" => "    hi_print_bool((int)v->i);".to_string(),
                "const char*" => "    hi_print_str(hi_val_text_of(v));".to_string(),
                // Json 是运行时句柄：打印函数来自原生模块（与旧路径同一入口）。
                "hi_json*" | "hi_json *" => {
                    self.used_native = true;
                    "    hi_print_json_value((hi_json *)v->p);".to_string()
                }
                other if self.record_layouts.iter().any(|(name, _)| name == other) => {
                    format!("    hi_print_{other}(*(const {other} *)v->p);")
                }
                other => {
                    return Err(format!(
                        "ir_to_c 暂不支持打印值为 {other} 的 Map（只支持 Integer / Number / Boolean / Text / 记录 / 一层嵌套 Map）"
                    ))
                }
            },
            ValueKey::List(_) => {
                return Err(format!(
                    "ir_to_c 暂不支持打印值为 {ctype} 的 Map（列表值不在本批）"
                ))
            }
        };
        // 原型与定义同一处收集：定义排在所有函数之后，而打印 Map 的调用点
        // 可能出现在任何先发射的函数 / 方法体里（见 `emit_module` 的回填）。
        self.val_printer_prototypes
            .push(format!("static void {name}(const hi_val *v);"));
        self.val_printer_defs
            .push(format!("static void {name}(const hi_val *v) {{\n{body}\n}}\n"));
        Ok(name)
    }

    /// `hi_rlist` 的元素打印器：`static void hi_rprint_N(const void *v)`。
    ///
    /// 交给运行时的 `hi_print_rlist_fields(len, items, print_one)` 当回调
    /// （`hi_obj_printer` = `void (*)(const void *)`，运行时时那头的形参就是它）。
    ///
    /// **键就是元素类型**，三种来源同一个编号空间
    /// （见 `note_rlist_printer_key_of_ty`）：
    ///
    /// | 键 | 函数体 |
    /// |---|---|
    /// | `<记录名>` | `hi_print_<记录>(*(const <记录名> *)v);` |
    /// | `hi_map#<V>` | `hi_print_map_fields(m.len, m.keys, m.values, <V 的值槽打印器>);` |
    /// | `hi_json*` | `hi_print_json_value((hi_json *)v);` |
    ///
    /// 与 `val_printer` 的分工：那个的入参是 `const hi_val *`（带标签的值槽，
    /// Map 的 values() 用它），这个的入参是**裸的堆副本指针**。两者不能合并——
    /// 值槽里的记录元素在 `v->p`，而 `hi_rlist.items[i]` 本身就是那个指针。
    /// `hi_list#<容器>` 的元素打印器函数体：容器名 → 现成的运行时入口。
    ///
    /// 三种可打印的容器都**不需要新运行时函数**（它们本来就有拆参数的入口，
    /// 见 `cbackend_runtime.c`）：`hi_print_ilist` / `hi_print_slist` /
    /// `hi_print_vlist_fields`。
    ///
    /// `hi_rlist`（元素是记录列表）与 `hi_entries`（元素是条目流）**说不出内层
    /// 元素类型**——它们自己也需要一个元素打印器，那是递归形态（`List<List<记录>>`），
    /// 本批明确拒绝并给出与 LLVM 侧同一段文案，不猜一个按指针印的值。
    fn nested_list_printer_body(&mut self, container: &str) -> Result<String, String> {
        match container {
            "hi_ilist" => Ok("    hi_print_ilist(*(const hi_ilist *)v);".to_string()),
            "hi_slist" => Ok("    hi_print_slist(*(const hi_slist *)v);".to_string()),
            // 值槽列表的元素**按标签印**（`hi_print_val_display`）：与
            // `vlist_val_printer` 同一条判据，拓宽过的容器里 Integer 元素带着
            // Integer 标签，按声明的 V 印会把 `[1, 2]` 印成 `[0.0, 0.0]`。
            "hi_vlist" => Ok(concat!(
                "    hi_vlist list = *(const hi_vlist *)v;\n",
                "    hi_print_vlist_fields(list.len, list.items, hi_print_val_display);"
            )
            .to_string()),
            other => Err(nested_list_printer_unsupported(other)),
        }
    }

    /// `hi_list#<容器>` 的元素比较器函数体：容器名 → 现成的结构相等入口。
    ///
    /// 与 `nested_list_printer_body` 同一套覆盖范围：标量元素的容器三种都支持，
    /// 记录列表 / 条目流两种明确拒绝。
    fn nested_list_equal_body(container: &str) -> Result<String, String> {
        match container {
            "hi_ilist" => Ok("    const hi_ilist *x = (const hi_ilist *)a;\n    const hi_ilist *y = (const hi_ilist *)b;\n    return hi_ilist_equal(x->len, x->items, y->len, y->items);".to_string()),
            "hi_slist" => Ok("    const hi_slist *x = (const hi_slist *)a;\n    const hi_slist *y = (const hi_slist *)b;\n    return hi_slist_equal(x->len, x->items, y->len, y->items);".to_string()),
            // 值槽列表的相等**按标签比**（`hi_vlist_equal`），与打印同一条口径。
            "hi_vlist" => Ok("    const hi_vlist *x = (const hi_vlist *)a;\n    const hi_vlist *y = (const hi_vlist *)b;\n    return hi_vlist_equal(x->len, x->items, y->len, y->items);".to_string()),
            other => Err(nested_list_printer_unsupported(other)),
        }
    }

    fn rlist_val_printer(&mut self, key: &str) -> Result<String, String> {
        if let Some(name) = self.rlist_printers.get(key) {
            return Ok(name.clone());
        }
        let name = format!("hi_rprint_{}", self.rlist_printers.len());
        // 键语法只有一份（见 `ValueKey`）：先解析，再按「记录 / Map / 列表 / Json」
        // 四族分派——不再是 `strip_prefix` 套 `strip_prefix` 的字符串手术。
        let body = match ValueKey::parse(key) {
            // Json 句柄：与 `print(Json 值)` / Map 的 Json 元素**同一个入口**。
            ValueKey::Scalar(text) if text == "hi_json*" => {
                self.used_native = true;
                "    hi_print_json_value((hi_json *)v);".to_string()
            }
            // Map 元素：运行时段落只搬字段，值槽打印器由生成代码给（按 V）。
            ValueKey::Map(value) => {
                let printer = self.val_printer(&value.text())?;
                format!(
                    "    hi_map m = *(const hi_map *)v;\n    hi_print_map_fields(m.len, m.keys, m.values, {printer});"
                )
            }
            // 嵌套列表元素：容器有现成的打印入口（见 `nested_list_printer_body`）。
            ValueKey::List(container) => self.nested_list_printer_body(&container)?,
            // 记录 / 类：与 `print(p)` **同一个**生成的打印器（按值传）。
            ValueKey::Scalar(text)
                if self.record_layouts.iter().any(|(name, _)| *name == text) =>
            {
                format!("    hi_print_{text}(*(const {text} *)v);")
            }
            // 类（`hi_cls_X`）与其余说不出打印器的键：明确报错，不猜。
            ValueKey::Scalar(_) => {
                return Err(format!(
                    "ir_to_c 还不能打印元素类型为 {key} 的列表（hi_rlist）：只支持记录 / Map / Json"
                ))
            }
        };
        // 原型与定义同一处收集（与 `val_printer` 同一机制：定义排在所有函数之后，
        // 而调用点可以出现在任何函数体里）。
        self.val_printer_prototypes
            .push(format!("static void {name}(const void *v);"));
        self.val_printer_defs
            .push(format!("static void {name}(const void *v) {{\n{body}\n}}\n"));
        self.rlist_printers.insert(key.to_string(), name.clone());
        Ok(name)
    }

    /// 记录列表的元素比较器：`static int hi_requal_N(const void *a, const void *b)`。
    ///
    /// 与 `rlist_val_printer` 同一套机制（同一个 `key` 空间：记录名 / `hi_map#<V>` /
    /// `hi_json*`），区别只在回调签名——运行时 `hi_rlist_equal` 收
    /// `int (*)(const void *, const void *)`。
    ///
    /// **元素是装箱的裸指针**：记录按值解引用后调它自己的 `hi_eqeq_<Record>`。
    fn rlist_val_equal(&mut self, key: &str) -> Result<String, String> {
        if let Some(name) = self.rlist_eqeqs.get(key) {
            return Ok(name.clone());
        }
        let name = format!("hi_requal_{}", self.rlist_eqeqs.len());
        let body = match ValueKey::parse(key) {
            // 嵌套列表元素：容器各有现成的结构相等入口（见 `nested_list_equal_body`）。
            ValueKey::List(container) => Self::nested_list_equal_body(&container)?,
            // Json 句柄：**不装箱**，句柄本身就是元素（与打印那侧同形）。
            ValueKey::Scalar(text) if text == "hi_json*" => {
                self.used_native = true;
                "    return hi_json_equal_value((hi_json *)a, (hi_json *)b);".to_string()
            }
            ValueKey::Scalar(text)
                if self.record_layouts.iter().any(|(layout, _)| *layout == text) =>
            {
                // 先把这个记录的结构相等函数登记上（`finish` 据此生成）。
                self.record_eq_used.insert(text.clone());
                format!("    return hi_eqeq_{text}(*(const {text} *)a, *(const {text} *)b);")
            }
            _ => {
                return Err(format!(
                    "ir_to_c 还不能比较元素类型为 {key} 的列表（hi_rlist）：\
                     目前覆盖记录 / Json / 标量元素的列表；Map 元素（hi_map#…）要逐键查值，属下一批"
                ))
            }
        };
        // 原型与定义同一处收集（与 `rlist_val_printer` 同一个回填位置）。
        self.val_printer_prototypes
            .push(format!("static int {name}(const void *a, const void *b);"));
        self.val_printer_defs.push(format!(
            "static int {name}(const void *a, const void *b) {{\n{body}\n}}\n"
        ));
        self.rlist_eqeqs.insert(key.to_string(), name.clone());
        Ok(name)
    }

    /// 打印一个 `hi_rlist`：元素打印器由 `key` 选（见 `rlist_val_printer`）。
    fn emit_print_rlist(&mut self, code: &str, key: &str) -> Result<String, String> {
        let printer = self.rlist_val_printer(key)?;
        let holder = self.fresh_temp();
        Ok(format!(
            "({{ hi_rlist {holder} = {code}; hi_print_rlist_fields({holder}.len, {holder}.items, {printer}); 0; }}); hi_nl();"
        ))
    }

    /// 列表**字面量**（`[{ "a": 1 }]` / `[Json.of(1)]` / `[P(x: 1)]`）的
    /// `hi_rlist` 打印器键：只查类型表，不查 MIR（`emit_print` 拿不到 `mir`）。
    ///
    /// 判据与 `list_kind` 的元素类别**同一套**（`value_ctype_opt` + `is_json_ctype`
    /// + 记录布局表），所以「发什么容器」与「选哪个打印器」不会各认一套。
    fn rlist_print_key_of_literal(&self, items: &[Value]) -> Option<String> {
        let ctype = self.value_ctype_opt(items.first()?)?;
        if is_json_ctype(&ctype) {
            return Some("hi_json*".to_string());
        }
        // Map 元素：键里必须带上值类型 V（打印时要传它的值槽打印器）。
        if ctype == "hi_map" {
            let value_ty = self.map_value_of(items.first()?)?;
            return Some(format!("hi_map#{value_ty}"));
        }
        // **嵌套列表**（`[[1, 2], [3]]`）：元素是另一个列表容器，键要带容器名
        // （`hi_list#hi_ilist`），打印器按它选内层那份容器打印入口。
        if is_list_container(&ctype) {
            return Some(ValueKey::List(ctype).text());
        }
        // 记录：键就是记录名（`hi_print_<记录>` 按这个名生成）。
        if self.record_layouts.iter().any(|(name, _)| *name == ctype) {
            return Some(ctype);
        }
        // 类（`hi_cls_X`）：**没有**生成的打印器（只有记录有），明确报错。
        None
    }

    /// 一个值的 C 类型，**查不到就报错**。
    ///
    /// 这里是 `docs/audit-match-fallbacks.md` §3 P1 点名的那个「窄管子」的另一半：
    /// 它以前把查不到的形状一律兜成 `hi_int`，于是「不知道」被伪装成「整数」——
    /// 打印器选错、临时量声明错，而错误只在 C 编译器的两句报错里出现，
    /// 离根因很远。现在只有 `value_ctype_opt` 能说「我不知道」，这里必须响。
    fn value_ctype(&self, value: &Value) -> Result<String, String> {
        self.value_ctype_opt(value).ok_or_else(|| {
            // `Text.length` 不是语言的一部分（`text.md` 只有 `count(.in*)`）：
            // 它在 C 里是「对 `const char*` 取结构体字段」，本来就无值可发。
            // 必须在泛化的「无法判断 C 类型」**之前**说清楚，与 check / eval /
            // ir_to_llvm 报同一句话（TEXT_LENGTH_MESSAGE）。
            if let Value::Field(Place::Field(base, name)) = value {
                let base_ty = self.place_ctype(base);
                if name == "length" && base_ty.as_deref() == Some("const char*") {
                    return crate::check::TEXT_LENGTH_MESSAGE.to_string();
                }
                // 同一条口径：文本没有 `.isEmpty`（`text.md` 没有登记）。
                if name == "isEmpty" && base_ty.as_deref() == Some("const char*") {
                    return crate::check::TEXT_ISEMPTY_MESSAGE.to_string();
                }
            }
            format!("ir_to_c 无法判断该值的 C 类型（生成侧需要它来选类型 / 打印器）：{value:?}")
        })
    }

    /// `comptime { … }` 缓存槽（`hi_ctval_N`）的 C 类型（0026 / ADR 0036 §3.3）。
    ///
    /// **槽的类型必须是 `emit_value(value)` 真实产出的类型**。以前这里写死 `hi_int`，
    /// 后果分两种：
    ///
    /// - **静默错值**：`comptime { 1.5 + 1.7 }` 生成 `static hi_int hi_ctval_1; … hi_ctval_1 = (3.2)`
    ///   —— 赋值处截成 `3`，打印成 `3.0`（解释器 / LLVM 都是 `3.2`）。
    ///   整数形式的浮点结果（`comptime { 1.5 + 2.5 }`）会**假绿**：4.0 截成 4 再转回浮点仍是 4.0。
    /// - **编不过**：`comptime { "a" + "b" }` 是「incompatible pointer to integer conversion」。
    ///
    /// 判据取 `print_ctype`——它按**发射形态**给类型（列表走 `list_kind`，与 `emit_list`
    /// 的产物一一对应；其余走 `value_ctype_opt`），与打印分派同源，所以「槽的声明类型」
    /// 与「打印器认的类型」不会各说一套（用 `value_ctype_opt` 判文本列表会得到 `hi_ilist`，
    /// 而 `emit_list` 发的是 `hi_slist`）。
    ///
    /// **落不成 `static` 的类型一律明确报错，绝不退回 `hi_int`**（那正是本函数要消灭的错值）：
    ///
    /// | 情形 | 判据 |
    /// |---|---|
    /// | 推不出类型（裸 `null` / 元组 / 无捕获闭包的名字 / 区间） | `print_ctype` 给 `None` |
    /// | `void`（值位置上的无返回值调用） | `static void x;` 是非法 C |
    /// | 带数组 / 函数声明符的写法（含 `[` / `(`） | `static <那种类型> x;` 落不下来；现有 `value_ctype_opt` 只产出 typedef 名与指针（`const char*` / `hi_json *`），这条只防将来加形态时静默写坏 |
    fn comptime_slot_ctype(&self, value: &Value) -> Result<String, String> {
        let Some(ty) = self.print_ctype(value) else {
            return Err(format!(
                "ir_to_c 无法确定 `comptime` 缓存槽的 C 类型（不许退回 hi_int：那会静默截断或让文本 / 聚合类型编不过）：{value:?}"
            ));
        };
        if ty == "void" || ty.contains('[') || ty.contains('(') {
            return Err(format!(
                "ir_to_c 不能把类型 `{ty}` 落成 `comptime` 的 static 缓存槽：{value:?}"
            ));
        }
        Ok(ty)
    }

    /// 登记一个 `comptime` 缓存槽（`hi_ctdone_N` / `hi_ctval_N`），由 `finish`
    /// 发成**文件作用域** static（ADR 0036 D1）。
    ///
    /// 同一个 `cache_id` 会登记多次：宏展开出的两个副本共享 id，各自走到这个分支。
    /// 所以按 id 去重。**类型必须一致**——不一致说明同一个缓存键被两种值形态用到，
    /// 那是 id 分配（`lower.rs` 按 `(单元, span)` 查表）出了问题，不是这里能兜的：
    /// C 变量只有一种类型，静默取第一个会让第二个副本按错的宽度读写。
    fn record_comptime_slot(&mut self, cache_id: u32, slot_ty: &str) -> Result<(), String> {
        if let Some((_, existing)) = self.comptime_slots.iter().find(|entry| entry.0 == cache_id) {
            if existing.as_str() != slot_ty {
                return Err(format!(
                    "ir_to_c 的 comptime 缓存槽 hi_ctval_{cache_id} 被两种 C 类型用到（`{existing}` 与 `{slot_ty}`）：同一个 cache_id 的两个副本必须是同一种值"
                ));
            }
            return Ok(());
        }
        self.comptime_slots.push((cache_id, slot_ty.to_string()));
        Ok(())
    }

    /// 分支条件（**模式命中判据的唯一判决点**之一，另一处是
    /// `ir_to_llvm::emit_switch_test`）：按被匹配值的类型分派。
    ///
    /// 三种「比常量」的模式在 MIR 里是**分开的**（见 `crate::ir::Pattern`），
    /// 因为解释器比的对象不同：
    ///
    /// | 模式 | 结果聚合 | Json | `const char*` | 标量 | 其它主语 |
    /// |---|---|---|---|---|---|
    /// | `Variant`（裸名字 / `Ok(v)`） | `is_err` | 种类编号 | 恒不命中 | 只有 union 命中 | 恒不命中 |
    /// | `Constant`（`.name`） | 恒不命中 | 恒不命中 | `strcmp` | 恒不命中 | 恒不命中 |
    /// | `Literal`（`0` / `"x"`） | 恒不命中 | 恒不命中 | 文本字面量才 `strcmp` | `scalar_match` | 恒不命中 |
    ///
    /// 「恒不命中」写成常量 `0` 而不是报错：解释器对这些组合就是「不命中」，
    /// 后端没有比基准更严格的资格（与 `scalar_match` 同一条规则）。
    ///
    /// `scalar_subject` 是**值语义**（`slot_kinds` 优先），`subject_type` 是槽的
    /// **声明**类型：`var c = false` 之后 `c = 5`，槽仍是 `int`，值语义是 `hi_int`，
    /// 模式比较必须按后者（解释器比的是运行时值）。
    fn match_condition(
        &mut self,
        binder: &str,
        subject_type: &str,
        scalar_subject: Option<ScalarSubject>,
        pattern: &crate::ir::Pattern,
    ) -> Result<String, String> {
        use crate::ir::Pattern as P;
        match pattern {
            P::Wildcard => Ok("1".to_string()),
            // 裸名字绑定 `x`（`x => …`）：匹配范围与 `_` **完全相同**（任何值都命中），
            // 区别只在「把整个被匹配值绑到槽」。所以条件是恒真 `1`；绑定本身
            // 不在这里发，由 `bind_payload` 负责（与 `Ok(v)` 的载荷绑定同一条路）。
            P::Bind(..) => Ok("1".to_string()),
            // 结果类型不止 `hi_result` 一种：`hi_regex_result` / `hi_dt_result` /
            // `hi_str_result` / `hi_slist_result` …… 它们都有 `is_err` 字段，判据相同。
            // 硬认 `hi_result` 会让 Regex / Time / Fs 的 switch 全部报「不支持该分支模式」。
            P::Variant { name, .. } if Self::is_result_type(subject_type) => {
                match name.as_str() {
                    "Ok" => Ok(format!("!{binder}.is_err")),
                    "Err" => Ok(format!("{binder}.is_err")),
                    other => Err(format!("结果类型上没有变体 `{other}`")),
                }
            }
            // Json 无类型树：**裸名字**（六个构造器模式）比运行时种类编号
            // （`hi_json_kind_value(x) == kind`）。表外的名字**明确报错并列出六个**，
            // 不落到别的比较上——那会让 clang 报「未声明的标识符」，把编译期错误
            // 推到链接期。
            P::Variant { name, .. } if is_json_ctype(subject_type) => {
                let Some(kind) = json_kind_of(name) else {
                    return Err(format!(
                        "Json 上没有变体 `{name}`（只有 {}）",
                        JsonKind::NAMES.join(" / ")
                    ));
                };
                self.used_native = true;
                Ok(format!("hi_json_kind_value({binder}) == {}", kind.code()))
            }
            // 文本主语：字面量与 `.name` 都**比内容，不比指针**（`parts.join("")`
            // 拼出来的字符串与字面量地址不同，比指针会静默失配）。
            //
            // 裸名字（`Variant`）**不在**这一支：解释器比的是
            // `Value::Variant("Attack") != Value::Str("Attack")`，结论是不命中；
            // 以前两者同形（都落 `Constant`），这里用 `strcmp` 比出了命中。
            P::Literal(text) | P::Constant(text) if subject_type == "const char*" => {
                // `Literal` 里只有文本字面量能与文本相等（`switch "a" { 1 => }` 不命中）。
                if matches!(pattern, P::Literal(_))
                    && !matches!(classify_pattern_text(text), PatternText::Text(_))
                    && !text.starts_with('\u{1}')
                {
                    return Ok("0".to_string());
                }
                let expected = if text.starts_with('"') {
                    text.clone()
                } else {
                    format!(r#""{}""#, Self::escape_c(text))
                };
                Ok(format!("strcmp({binder}, {expected}) == 0"))
            }
            // 标量主语上的字面量：命中判据走 `scalar_match`（两种后端同一份）。
            //
            // 以前这里把模式文本原样拼进 C 表达式，于是两种形态各错一次：
            // `b == true` 里的 `true` 在 C 产物里**没有声明**（C 的布尔是
            // `<stdbool.h>` 的宏，生成产物不带它）；`x == 1`（x 是 double）则让
            // C 把整数提升成浮点，而语言层的相等是严格相等（`switch 2.0 { 2 => … }`
            // 在解释器里不命中）。
            P::Literal(text) => {
                let Some(subject) = scalar_subject else {
                    // 记录 / 列表 / 聚合主语：解释器比的是 `Value` 枚举本身，
                    // 字面量与它们不同族 → 恒不命中。
                    return Ok("0".to_string());
                };
                // `null` 这类「Literal 节点但原文不是字面量写法」的形态：标量里
                // 没有可比的 null，恒不命中（不许被 `scalar_match` 当成变体名）。
                if matches!(classify_pattern_text(text), PatternText::Name(_)) {
                    return Ok("0".to_string());
                }
                match scalar_match(subject, text) {
                    // 恒不命中：模式常量与主语不同族。写成常量 `0` 而不是报错——
                    // 解释器对这种程序就是「不命中」，后端不该比基准更严格。
                    ScalarMatch::Never => Ok("0".to_string()),
                    ScalarMatch::Integer(value) => Ok(format!("{binder} == {value}")),
                    // `:?` 是 Rust 的 Debug：给的是能按 C 读回的最短写法（`1.5`、`2.0`）。
                    ScalarMatch::Number(value) => Ok(format!("{binder} == {value:?}")),
                    ScalarMatch::Variant(name) => {
                        Ok(self.union_variant_condition(binder, name))
                    }
                }
            }
            // 标量主语上的裸名字：只有 **union 主语**才有变体可比。
            // 整数 / 布尔 / 浮点主语上的变体名，解释器比的是
            // `Value::Int(0) != Value::Variant("Attack")` → 不命中。
            P::Variant { name, .. } => {
                if scalar_subject != Some(ScalarSubject::Union) {
                    return Ok("0".to_string());
                }
                Ok(self.union_variant_condition(binder, name))
            }
            // `.name` 比的是 `Value::Str(名字)`：与标量、记录、列表、结果聚合都不相等。
            P::Constant(_) => Ok("0".to_string()),
            other => Err(format!("ir_to_c 尚未支持该分支模式：{other:?}")),
        }
    }

    /// union 变体模式的条件（C 里就是枚举常量名 `enum { Attack = 0, … }`）。
    ///
    /// **模式位置也要登记**：值位置（`Value::VariantValue`）只登记「作为值出现过」
    /// 的变体，只写在模式里的变体从没进过 `variants`，于是 `enum { Attack = 0 }`
    /// 少一个成员，clang 报 `use of undeclared identifier 'Defend'`。
    /// 编号口径与 LLVM 侧同一个「按首次出现顺序」——两边都只在生成到这一处时登记，
    /// 所以同一个模块里的编号一致。
    fn union_variant_condition(&mut self, binder: &str, name: &str) -> String {
        if !self.variants.iter().any(|existing| existing == name) {
            self.variants.push(name.to_string());
        }
        format!("{binder} == {name}")
    }

    /// `?` 传播那一行：`if (t.is_err) return t;`。
    ///
    /// **这是 `?` 的语义检查点**，与 `ir_to_llvm` 的同名分支（`PropagateIfErr`）
    /// 必须给出同一批结论。C 侧原先无条件照发，于是三种「语义上不成立」的
    /// `?` 会生成**编译不过的 C**，报错停留在 clang 层：
    ///
    /// | 情形 | 旧产物 | 应该 |
    /// |---|---|---|
    /// | 在入口 `$script` 里（没有返回类型） | `return hi_dt_result;` 于 `int main` | 明确报错 |
    /// | 函数返回 `DateTime`（不是 Result） | `return hi_dt_result;` | 明确报错 |
    /// | 函数返回 `Result<X, E>` 但聚合不同（`hi_result` vs `hi_dt_result`） | 同上 | **隐式向上转型**（0004:202，见下） |
    ///
    /// LLVM 侧早就是明确报错（「`?` 只能出现在值返回函数里」/「`?` 传播类型与
    /// 函数返回类型不一致」），C 侧漏了——同一条程序在两条腿上一条给诊断、
    /// 一条把错误丢给 clang，那正是「三路不一致」里最难查的一类。
    fn propagate_if_err_line(&self, result: &Place, name: &str) -> Result<String, String> {
        let scrutinee_ty = self
            .place_ctype(result)
            .ok_or_else(|| format!("ir_to_c 判不出 `?` 临时槽的 C 类型：{result:?}"))?;
        if !Self::is_result_type(&scrutinee_ty) {
            return Err(format!(
                "ir_to_c 的 `?` 只支持结果聚合（槽的类型是 {scrutinee_ty}）"
            ));
        }
        // 返回的就是**同一个聚合**：`?` 的语义是原样往上抛，不做跨聚合转换。
        let Some(target) = self.current_return.clone() else {
            // 入口 `int main` 没有结果载荷可抛：`expr?` 在这里**没法**表达。
            // 解释器在这种情况下是「`?` 失败就跳过后续语句」，那是它独有的行为，
            // 两个原生后端都不实现——这里明确停下，不生成编译不过的 C。
            return Err(
                "ir_to_c 的 `?` 只能出现在返回 `Result<…>` 的函数里（入口 `$script` 没有可抛的结果）"
                    .to_string(),
            );
        };
        if target != scrutinee_ty {
            // `?` 的**隐式向上转型**（`docs/decisions/0004-syntax-baseline.md:202`：
            // 「`Result<T, E1>` 经 `?` 传播到返回 `Result<U, Error>` 的函数时，
            // **要求 `E1` 是 `Error` 的子类并做隐式向上转型**」）。
            //
            // **相容性判据不在这里。** check 层的 `is_sub`（`check.rs` 的
            // `walk_question`）已经判过一轮，不兼容的程序到不了这里。本处只负责
            // 「放行之后怎么搬」，**不重复判一次**——同一份判据写两处，两处迟早
            // 漂开，而「两处实现」正是这一整轮反复出现的病根。
            //
            // 只搬 `is_err` + `error`，其余字段零初始化（C99 指定初始化器）：
            // 这里走的是**失败路径**，目标聚合的 Ok 载荷没有值可言。
            // 代价是目标聚合上多出来的错误字段（`hi_json_result` /
            // `hi_json_str_result` 的 `path` / `position` / `has_position`）
            // **会丢**——那是文档规定的转型结果，不是缺陷：目标是
            // `Result<Integer, Text>` 时它本来就没有那几个字段。
            return Ok(format!(
                "if ({name}.is_err) return ({target}){{ .is_err = 1, .error = {name}.error }};"
            ));
        }
        Ok(format!("if ({name}.is_err) return {name};"))
    }

    /// `Result<Ok, Err>` 的 C 聚合表示（C 侧专属入口）。
    ///
    /// 与 `ir_to_llvm::result_aggregate_of_tys` 是**同一条判据的两种输出形式**：
    /// 先看错误类型（`JsonError` / `TimeError` / `RegexError` 是最稳的一维），
    /// 再看 Ok 载荷（文本 / Number / DateTime / Regex / Json / 列表 / 记录）。
    ///
    /// 缺这一层时 `Ty::Result(..)` 一律落 `hi_result`：
    /// `fn f() -> Result<DateTime, TimeError> { DateTime.parse(s)? }` 的返回类型
    /// 与 `?` 抛出来的 `hi_dt_result` 对不上，生成期就撞「类型不一致」；
    /// 而 `switch` 的 `Ok(t)` 载荷也会按 `hi_result` 的 `value` 字段读成 `hi_int`。
    fn result_ctype_of(&self, ok: &crate::ir::Ty, err: &crate::ir::Ty) -> &'static str {
        // **聚合由 Ok 载荷决定，不由错误类型决定。**
        //
        // 错误类型只说明「失败时带什么」，而 C 聚合的第 1 个字段装的是**成功**
        // 时的载荷：`hi_dt_result` 的该字段是 `hi_datetime`，`hi_result` 的是 `hi_int`。
        // 按错误类型先判会得到荒谬的结果：`Result<Integer, TimeError>` 会落成
        // `hi_dt_result`（因为它带 TimeError），于是 `Ok(2026)` 这个整数被塞进
        // `hi_datetime` 字段——能编过但语义错，或者编不过。
        //
        // `JsonError` 是唯一的例外方向：它**区分**文本载荷的两种聚合
        // （`hi_json_str_result` 与 `hi_str_result`），所以要在文本里用它再分一层。
        // `Result<String, JsonError>`（`Json.serialize`）装的是文本，聚合名与
        // `hi_json_result` 不同——**必须先按 Ok 判**，否则会选成「Json 树聚合」。
        if matches!(ok, crate::ir::Ty::Text) && matches!(err, crate::ir::Ty::Named(n) if n == "JsonError") {
            return "hi_json_str_result";
        }
        match ok {
            // Bytes（ADR 0044 D5）：`Fs.readBytes` / `Response.bytes()` 的 Ok 载荷。
            crate::ir::Ty::Bytes => "hi_bytes_result",
            crate::ir::Ty::Text => "hi_str_result",
            crate::ir::Ty::Num => "hi_fresult",
            crate::ir::Ty::Named(name) => match name.as_str() {
                "DateTime" => "hi_dt_result",
                // `Duration` 的 Ok 载荷是 `hi_duration`（`long long`），与 `hi_result`
                // 的 `value`（`hi_int`）**同形**——而 C 运行时里从来没有
                // `hi_duration_result` 这个聚合（见 runtime.rs 的 TIME_PRELUDE：
                // 只有 `hi_dt_result`，`Duration.parse` 的入口 `hi_duration_parse`
                // 返回的也是 `hi_result`）。写成不存在的类型名就是 clang 的
                // 「unknown type name」，所以这里必须落回 `hi_result`。
                "Duration" => "hi_result",
                "Regex" => "hi_regex_result",
                "Json" => "hi_json_result",
                // `Result<Url, NetError>`：载荷是不透明句柄（见 cbackend_native.c）。
                "Url" => "hi_url_result",
                _ => "hi_result",
            },
            // 列表的 Result：按**元素类型**选聚合，与其它分支同一条判据
            // （聚合由 Ok 载荷决定）。
            //   `List<Text>`    → `hi_slist_result`（`hi_slist`，16 字节）
            //   `List<Integer>` → `hi_ilist_result`（`hi_ilist`，12 字节）
            //
            // 后者原先落到 `hi_result`，而那个的 `value` 是 `hi_int`——装不下
            // `hi_ilist`，clang 报 `initializing 'hi_int' with an expression of
            // incompatible type 'hi_ilist'`。
            crate::ir::Ty::List(inner) => match &**inner {
                crate::ir::Ty::Text => "hi_slist_result",
                crate::ir::Ty::Int => "hi_ilist_result",
                // `List<Number>` / `List<Boolean>`：两者都是 `hi_vlist`
                // （元素带动态标签的值槽列表），共用 `hi_vlist_result`。
                crate::ir::Ty::Num | crate::ir::Ty::Bool => "hi_vlist_result",
                // `List<记录>`（`hi_rlist`）：元素是装箱指针，打印 / 相等靠
                // **元素回调**（与 `hi_print_rlist_fields` 同一套协议）。
                other if self.record_name_of_ty(other).is_some() => "hi_rlist_result",
                // `List<Map>` 等其余形态仍未覆盖：明确落 `hi_result`，构造处报错。
                _ => "hi_result",
            },
            _ => "hi_result",
        }
    }

    /// 结果聚合 `value` 字段（Ok 载荷）的 C 类型。
    ///
    /// `hi_result` 的该字段是 `hi_int`，而 `Result<Duration, TimeError>` 的 Ok
    /// 载荷是 `hi_duration`——两者是 **同一个底层类型的不同名字**，方法分派
    /// 却按类型名查表（`d.to(.minutes)`）。所以「这个槽声明的是哪一种 Result」
    /// 必须在读字段时用上，否则 `? d = Duration.parse(s)?` 会报
    /// 「`hi_int` 上的方法 `to`」。
    ///
    /// 判据是**声明事实**，两个来源都不猜：
    /// 1. `slot_duration_result`——声明点（`let p = Duration.parse(s)` 或 `?`
    ///    的临时槽）登记过「Ok 载荷是 Duration」；
    /// 2. `slot_mir_types` 里写着 `Result<Duration, …>`（用户函数返回类型）。
    ///
    /// 其余一律走 `result_payload_ctype`（聚合名本身已经带着载荷的那一族）。
    fn result_value_ctype(&self, base: &Place, base_ty: &str) -> String {
        // Ok 载荷是**用户记录**时，`.value` 不是记录本身：记录在 `.obj` 里
        // （`hi_result_record_box` 装箱的那块）。判据是声明处登记的记录名——
        // `?` 也是从这里取载荷（`lower_try` 固定写成 `t.value`）。
        if let Some(record) = self.record_result_record_of(base) {
            return record;
        }
        // 只有 `hi_result` 需要细化：别的聚合（`hi_dt_result` / `hi_json_result` …）
        // 的字段类型就写在结构体上，读出来天然是对的。
        if base_ty == "hi_result" {
            if let Place::Slot(slot) = base {
                let duration_ok = self.slot_duration_result.contains(&slot.0)
                    || self
                        .slot_mir_types
                        .get(&slot.0)
                        .and_then(Self::duration_ok_payload)
                        .is_some();
                if duration_ok {
                    return "hi_duration".to_string();
                }
            }
        }
        Self::result_payload_ctype(base_ty).to_string()
    }

    /// `Result<Duration, TimeError>` 的 Ok 载荷在 C 里的类型名。
    ///
    /// 只有声明类型**确实写着** `Duration` 时才返回 `Some`——这是声明处的既有信息，
    /// 不是推断。其余形态一律 `None`，由调用方走原有的兜底。
    ///
    /// 为什么需要这一层：`hi_duration` 是 `long long` 的 typedef，与 `hi_int`
    /// **同形但不同名**，而方法分派（`shared_method_c_type` / `emit_method`）
    /// 按**类型名**查表。绑成 `hi_int` 的 `Ok(d)` 调 `d.to(.seconds)` 就查不到。
    fn duration_ok_payload(ty: &crate::ir::Ty) -> Option<&'static str> {
        let crate::ir::Ty::Result(ok, _) = ty else {
            return None;
        };
        match &**ok {
            crate::ir::Ty::Named(name) if name == "Duration" => Some("hi_duration"),
            _ => None,
        }
    }

    /// 一个 C 类型是不是「结果类型」（有 `is_err` 字段的聚合）。
    ///
    /// `hi_fresult`（`Result<Number, MathError>`，见运行时 `hi_math_sqrt`）**不叫
    /// `*_result`**，所以按后缀认的那一套漏掉了它：`switch Math.sqrt(-1.0) { Ok(v) … }`
    /// 走到 `match_condition` 的兜底分支，报「尚未支持该分支模式：Variant { Ok … }」——
    /// 文案指向分支模式，根因却是「结果类型判定漏了一种聚合」。
    fn is_result_type(ctype: &str) -> bool {
        ctype == "hi_result"
            || ctype == "hi_fresult"
            || (ctype.starts_with("hi_") && ctype.ends_with("_result"))
    }

    /// 结果类型的 Ok 载荷字段类型（按容器类型查）。
    fn result_payload_ctype(subject_type: &str) -> &'static str {
        match subject_type {
            "hi_regex_result" => "hi_regex *",
            "hi_json_result" => "hi_json *",
            // `Result<Url, NetError>`：两侧都是句柄（见 cbackend_native.c 的 `hi_url_result`）。
            "hi_url_result" => "hi_url *",
            // `hi_dt_result` 的载荷**按函数区分**：`DateTime.parse` 装的是
            // `hi_datetime`，`Duration.parse` 装的是 `hi_duration`（标量毫秒）。
            // 两者同名只是历史原因（`hi_dt_result` 的 Ok 字段类型固定为
            // `hi_datetime`，而 `hi_duration` 是 `long long`）——Duration.parse
            // 实际返回的是 `hi_result`（见 `runtime.rs` 的 `hi_duration_parse`），
            // 所以这里不该把 `hi_dt_result` 的载荷给成 datetime 之外的东西。
            "hi_dt_result" => "hi_datetime",
            "hi_duration_result" => "hi_duration",
            "hi_str_result" => "const char*",
            // `Result<String, JsonError>`（`Json.serialize`）：Ok 载荷同样是文本，
            // 字段名是 `text` 而不是 `value`（见 `bind_payload` 的字段选择）。
            "hi_json_str_result" => "const char*",
            "hi_slist_result" => "hi_slist",
            "hi_bytes_result" => "hi_bytes",
            "hi_ilist_result" => "hi_ilist",
            "hi_vlist_result" => "hi_vlist",
            "hi_rlist_result" => "hi_rlist",
            "hi_fresult" => "hi_float",
            // `hi_result` 的载荷按**声明类型**决定：`Result<Duration, TimeError>`
            // 的 Ok 是 `hi_duration`（`long long`，与 `hi_int` 同形），但方法分派
            // 按类型名查表——绑成 `hi_int` 的话 `d.to(.seconds)` 会报
            // 「`hi_int` 上的方法 `to`」。调用点已知声明类型时那里会更准（见
            // `bind_payload` 对 `hi_result` 的处理），这里只兜底。
            _ => "hi_int",
        }
    }

    /// 这个值是不是 `Duration.parse(...)` 的内建调用。
    ///
    /// 只看 `Callee::Builtin{ owner: "Duration", name: "parse" }` 这一条：
    /// 那是文档写着 `Result<Duration, TimeError>` 的那条内建，**声明处的事实**，
    /// 不是按值形态猜出来的。
    fn is_duration_parse_call(value: &Value) -> bool {
        matches!(
            value,
            Value::Call {
                callee: crate::ir::Callee::Builtin { owner, name },
                ..
            } if owner == "Duration" && name == "parse"
        )
    }

    /// 被匹配值的 **MIR 声明类型**（只对槽取值；其余形态 `None`）。
    ///
    /// 用途只有一个：`switch` 的 `Ok(v)` 载荷要按声明处的 `Result<Duration, …>`
    /// 细化类型名（见 `duration_ok_payload`）。**这是声明事实，不是推断**——
    /// `slot_mir_types` 是 `Mir::all_slot_types()` 的快照，只含声明点写得出的类型。
    ///
    /// 拿不到就返回 `None`，调用方走原有兜底：不猜、不按值形态反推。
    /// 两个来源，按可靠度取：
    ///
    /// 1. `slot_mir_types` 里真有 `Result<…>` 的（用户函数返回类型写明的）；
    /// 2. 声明点登记的「这条内建的 Ok 载荷是 Duration」（`slot_duration_result`）
    ///    —— 内建 Result 不进 `fill_slot_types`，所以只能在这里补。
    fn scrutinee_ok_ty(&self, scrutinee: &Value) -> Option<crate::ir::Ty> {
        // 内联形态 `switch Duration.parse(s) { … }`：被匹配值不是槽，但
        // **那条内建的签名本身就是声明事实**（文档写 `Result<Duration, TimeError>`），
        // 所以与「登记过的槽」是同一条判据的另一种输入，不是猜。
        if Self::is_duration_parse_call(scrutinee) {
            return Some(crate::ir::Ty::Result(
                Box::new(crate::ir::Ty::Named("Duration".to_string())),
                Box::new(crate::ir::Ty::Named("TimeError".to_string())),
            ));
        }
        // **不只认槽**：`switch r { … }` 与 `switch make() { … }` 是同一件事的两种写法。
        // 以前这里 `let Value::Load(Place::Slot(slot)) = scrutinee else { return None }`，
        // 于是内联的被匹配值（函数调用）拿不到声明类型，`Ok(e)` 的 `e` 被兜成 `hi_int`：
        // C 侧生成 `hi_print_int(e.msg)`，clang 报「base type 'hi_int' is not a
        // structure or union」；LLVM 侧报「基座类型 i64 不是记录」。
        //
        // `value_mir_ty` 本来就是「槽查快照 + 用户函数调用查返回类型」的同一条判据，
        // 复用它可以覆盖两种写法，且不新造表达式类型推断。
        if let Value::Load(Place::Slot(slot)) = scrutinee {
            if self.slot_duration_result.contains(&slot.0) {
                return Some(crate::ir::Ty::Result(
                    Box::new(crate::ir::Ty::Named("Duration".to_string())),
                    Box::new(crate::ir::Ty::Named("TimeError".to_string())),
                ));
            }
        }
        // 登记表兜底：函数体里 `let r: Result<记录, JsonError> = Json.parse(w)` 的
        // 注解**不在** `slot_types`（`fill_slot_types` 不收 `Result`——`Ty` 表达不了
        // 「哪一种 Result」），`slot_mir_types` 同样没有它；只有声明点自己登记的
        // 全量类型还在手边。缺这条时 `Err(e)` 的失败载荷形态判不出来（`ok_ty` 是
        // `None`，绑定退回「错误文本」），`e.path` 随后就报「无法判断该值的 C 类型」。
        if let Value::Load(Place::Slot(slot)) = scrutinee {
            if let Some(ty) = self.slot_result_ty.get(&slot.0) {
                return Some(ty.clone());
            }
        }
        self.value_mir_ty(scrutinee).cloned()
    }

    /// 被匹配值是「Ok 载荷是记录」的结果时，返回那个记录名——载荷绑定要看它选 `.obj`。
    ///
    /// 两个来源，**同一个判据**（`record_result_target`）：
    ///
    /// 1. 槽读取（`switch r { … }`，`r` 是 `let r = f()` 或形参）：查
    ///    `slot_record_result` 那张登记表（`Stmt::Decl` 与形参两条路都往里写）。
    /// 2. **非槽读取**（`switch make() { Ok(e) => e.msg }`，被匹配值是函数调用）：
    ///    表里查不到，但**声明类型**仍在手边——`scrutinee_ok_ty` 给的就是它。
    ///
    /// 第 2 条以前没有，于是 `switch make() { Ok(e) => print(e.msg) }` 两后端都把
    /// `e` 兜成 `hi_int`：C 侧生成 `hi_print_int(e.msg)`、clang 报
    /// `member reference base type 'hi_int' is not a structure or union`；
    /// LLVM 侧报「基座类型 i64 不是记录」。**`Result<记录, JsonError>` 与
    /// `Result<记录, Text>` 都中**——所以这不是「错误类型不对」，
    /// 是「被匹配值的形状没覆盖」。
    ///
    /// 与 `note_record_result_of_ty` 同一件事的第三种来源写法：那里是**形参**，
    /// 这里是**内联的被匹配值**。判据不另写一份。
    fn match_record_ok(&self, scrutinee: &Value) -> Option<String> {
        // 登记表优先（`Json.parse` 的执行期登记最具体），查不到再按**声明类型**判。
        // 两条路最终用的是同一个判据 `record_result_target`——登记表只是它的一个更早的
        // 快照，不是另一套规则。
        //
        // 槽读取**也要回退**：`let r = make()` 的槽不在 `slot_record_result` 里
        // （那张表只有 `Json.parse` 带类型标注时才写），回退到 `slot_mir_types`。
        if let Value::Load(Place::Slot(slot)) = scrutinee {
            if let Some(record) = self.slot_record_result.get(&slot.0) {
                return Some(record.clone());
            }
        }
        self.scrutinee_ok_ty(scrutinee)
            .and_then(|ty| self.record_result_target(&ty))
    }

    /// switch 分支的载荷绑定（`Ok(v)` / `Err(e)`）：返回那一行 C 声明，并登记名字与类型。
    ///
    /// `record_ok` 命中时走 `.obj`：Ok 载荷是堆上的**记录实例**（`hi_result_record_box`
    /// 分配的那块），Err 载荷是 `hi_json_error`。其余的 `hi_result` 族照旧读
    /// `.value` / `.error`（`hi_json_result` 的 Err 还要重组成聚合字面量）。
    fn bind_payload(
        &mut self,
        binder: &str,
        subject_type: &str,
        pattern: &crate::ir::Pattern,
        record_ok: Option<&str>,
        ok_ty: Option<&crate::ir::Ty>,
    ) -> Result<Option<String>, String> {
        // 裸名字绑定 `x`（`x => …`）：与 `Ok(v)` 的载荷绑定**只差读哪里**。
        // 载荷绑定要从结果聚合里读 `.value` / `.error` 字段；这里没有字段可读——
        // `binder` 装的就是整个被匹配值，直接声明一个新变量接住它即可。
        //
        // 语义上 `x => …` 等价于 `_ => { let x = <被匹配值>; … }`，
        // 所以条件恒真（见 `match_condition`），绑定值就是被匹配值本身。
        if let crate::ir::Pattern::Bind(slot, name) = pattern {
            self.names.insert(slot.0, name.clone());
            self.slot_types.insert(slot.0, subject_type.to_string());
            return Ok(Some(format!("{subject_type} {name} = {binder};")));
        }
        let Some((slot, name)) = Self::payload_of(pattern) else {
            return Ok(None);
        };
        // `_` 在 C 里是保留标识符，旧路径把它写成 `__`（C 侧同理）。
        let name = if name == "_" { "__".to_string() } else { name };
        self.names.insert(slot.0, name.clone());
        // JSON 无类型树：**容器模式绑的是句柄本身**（不重新求值/重读一遍值），
        // 标量模式按种类走对应的运行时转换。种类判定与 `match_condition` 同源
        // （都查 `json_kind_of`），所以「能匹配上」与「能绑出来」不会各说各话。
        if is_json_ctype(subject_type) {
            let kind = match pattern {
                crate::ir::Pattern::Variant { name: variant, .. } => json_kind_of(variant),
                _ => None,
            }
            .ok_or_else(|| format!("Json 上没有能承载载荷的变体：{pattern:?}"))?;
            self.used_native = true;
            let line = match kind {
                // `fields` / `items` 就是被匹配的那个句柄：后面还要 `.length`、打印、索引。
                JsonKind::Array | JsonKind::Object => {
                    self.slot_types.insert(slot.0, "hi_json*".to_string());
                    format!("hi_json *{name} = {binder};")
                }
                JsonKind::Bool => {
                    self.slot_types.insert(slot.0, "int".to_string());
                    format!("int {name} = hi_json_bool_value({binder});")
                }
                // 无类型树里的 JSON 数字按 Decimal 取（与旧路径 declare_float 同口径）。
                JsonKind::Number => {
                    self.slot_types.insert(slot.0, "hi_float".to_string());
                    format!("hi_float {name} = hi_json_float_value({binder});")
                }
                JsonKind::String => {
                    self.slot_types.insert(slot.0, "const char*".to_string());
                    format!("const char *{name} = hi_json_str_text({binder});")
                }
                JsonKind::Null => {
                    return Err(format!(
                        "JsonNull 不携带载荷（写成 JsonNull({name}) 绑不出值）；去掉括号，或改用 Json 的其它变体"
                    ))
                }
            };
            return Ok(Some(line));
        }
        let is_err = matches!(
            pattern,
            crate::ir::Pattern::Variant { name, .. } if name == "Err"
        );
        // **Err 载荷是用户记录**：与 Ok 记录同一条装箱协议（`hi_result.obj`）。
        // 这一支必须排在 `record_ok` 之前——`Result<记录, 记录错误>` 的 Ok 侧
        // 也是记录，只看 `record_ok` 会把 Err 当成 `JsonError` / 文本读。
        if is_err {
            if let Some(err_record) = ok_ty.and_then(|ty| self.result_err_record(ty)) {
                self.slot_types.insert(slot.0, err_record.clone());
                return Ok(Some(format!(
                    "{err_record} {name} = *({err_record} *)({binder}.obj);"
                )));
            }
        }
        if let Some(record) = record_ok {
            return Ok(Some(if is_err {
                // `Result<记录, JsonError>` 的失败对象是 `hi_json_error`（也在 `.obj`）；
                // `Result<记录, Text>` 等其余形态的错误文本在 `.error`。
                let json_error = matches!(
                    ok_ty,
                    Some(crate::ir::Ty::Result(_, err))
                        if matches!(&**err, crate::ir::Ty::Named(name) if name == "JsonError")
                );
                if json_error {
                    self.slot_types.insert(slot.0, "hi_json_error".to_string());
                    format!("hi_json_error {name} = *(hi_json_error *)({binder}.obj);")
                } else {
                    self.slot_types.insert(slot.0, "const char*".to_string());
                    format!("const char* {name} = {binder}.error;")
                }
            } else {
                self.slot_types.insert(slot.0, record.to_string());
                format!("{record} {name} = *({record} *)({binder}.obj);")
            }));
        }
        // `hi_result` 的 Ok 载荷按**声明类型**细化。
        //
        // `Result<Duration, TimeError>` 的 Ok 是 `hi_duration`（`long long`），与
        // `hi_result.value` 的 `hi_int` **同形但不同名**，而方法分派按类型名查表：
        // 绑成 `hi_int` 的话
        // `switch Duration.parse(s) { Ok(d) => d.to(.seconds) }` 就报
        // 「`hi_int` 上的方法 `to`」。
        //
        // 这里**不猜**：`ok_ty` 是被匹配值的声明类型（`Mir::all_slot_types` 里
        // 写着 `Result<Duration, TimeError>`），只有它确实是 `Duration` 才细化；
        // 其余情况保持原有的 `hi_int` 兜底。
        // **只对 `Ok` 细化**：`Err` 的载荷恒为错误文本（`const char*`），
        // 与 Ok 载荷的类型无关。不区分就会把 `Err(e)` 的 `e` 也当成
        // `hi_duration`，随后 `print(e)` 报「无法判断要打印的值的类型」。
        let is_ok = matches!(pattern, crate::ir::Pattern::Variant { name, .. } if name == "Ok");
        let field = match ok_ty.filter(|_| is_ok).map(Self::duration_ok_payload) {
            Some(Some(refined)) if subject_type == "hi_result" => refined.to_string(),
            _ => self.payload_field(subject_type, pattern),
        };
        self.slot_types.insert(slot.0, field.clone());
        // 容器载荷（`Result<List<Number>>` 的 `hi_vlist`）把元素 V 登记到槽上：
        // 打印器要按 V 选（Number / Boolean 共用动态打印器，但 `vlist_values`
        // 这张表是索引与 `sum` 等路径的唯一来源）。`ok_ty` 是声明处的事实。
        if is_ok && field == "hi_vlist" {
            // `ok_ty` 是**整个 `Result<Ok, Err>`**（`scrutinee_ok_ty` 返回声明类型），
            // 先取 Ok 内层再判列表——直接匹配 `Ty::List` 永远不会命中。
            if let Some(crate::ir::Ty::Result(ok, _)) = ok_ty {
                if let crate::ir::Ty::List(inner) = &**ok {
                    if let Some(element) = self.map_value_ctype_of_ty(inner) {
                        self.vlist_values.insert(slot.0, element);
                    }
                }
            }
        }
        if is_ok && field == "hi_rlist" {
            if let Some(crate::ir::Ty::Result(ok, _)) = ok_ty {
                if let crate::ir::Ty::List(inner) = &**ok {
                    if let Some(key) = self.rlist_printer_key_of_ty(inner) {
                        self.rlist_printers_keys.insert(slot.0, key);
                    }
                }
            }
        }
        // Ok 的载荷是 `.value`、Err 的是 `.error`。
        // 例外：`hi_json_str_result`（`Result<String, JsonError>`）的 Ok 字段叫 `text`
        // ——与 C 侧结构体定义一致，写错就是 clang 的「no member named value」。
        let field_name = match pattern {
            crate::ir::Pattern::Variant { name, .. } if name == "Err" => "error",
            _ if subject_type == "hi_json_str_result" => "text",
            _ => "value",
        };
        // `hi_json_result` 的 Err 载荷要重组成聚合字面量（旧路径同形）。
        if field == "hi_json_error" {
            return Ok(Some(format!(
                "{field} {name} = {{ {binder}.error, {binder}.path, {binder}.position, {binder}.has_position }};"
            )));
        }
        // `Result<Url, NetError>` 的两条载荷都是**指针**（`hi_url *` / `hi_net_error *`）：
        // 直接赋值即可，与下面两条指针拼写规则同形。
        if field.ends_with(" *") {
            // 指针声明有两种既存写法，必须分别复现：
            //   `hi_regex *re`  —— 类型文本以 " *" 结尾时直接拼名字；
            //   `const char* e` —— 其余情况类型与名字之间留一个空格。
            return Ok(Some(format!("{field}{name} = {binder}.{field_name};")));
        }
        Ok(Some(format!("{field} {name} = {binder}.{field_name};")))
    }

    /// 分支的载荷绑定（`Ok(v)` / `Err(e)`）。
    fn payload_of(pattern: &crate::ir::Pattern) -> Option<(crate::ir::SymbolId, String)> {
        match pattern {
            crate::ir::Pattern::Variant { payload, .. } => payload.clone(),
            _ => None,
        }
    }

    /// 载荷在 C 里的字段类型。
    fn payload_field(&self, subject_type: &str, pattern: &crate::ir::Pattern) -> String {
        match pattern {
            crate::ir::Pattern::Variant { name, .. } if Self::is_result_type(subject_type) => {
                if name == "Err" {
                    // `hi_json_result` 的错误载荷是聚合（message + path + position），
                    // 其它结果类型是 `const char*`。旧路径同样区分。
                    if subject_type == "hi_json_result" {
                        "hi_json_error".to_string()
                    } else if subject_type == "hi_url_result" {
                        // `Url.parse` / `Url.join` 的 Err 是 `NetError` 记录，
                        // 载荷是不透明聚合（cbackend_native.c 的 `hi_net_error`）。
                        "hi_net_error *".to_string()
                    } else {
                        "const char*".to_string()
                    }
                } else {
                    Self::result_payload_ctype(subject_type).to_string()
                }
            }
            _ => "hi_int".to_string(),
        }
    }

    /// 值位置的 switch（`let v = switch …`）：一段 GNU 语句表达式，值就是分支算出来的值。
    ///
    /// 产物形状：
    ///
    /// ```c
    /// ({ hi_json_result hi_t5 = loaded;
    ///    char *hi_t6 = "";
    ///    if (!hi_t5.is_err) { Order o = *(Order *)(hi_t5.obj); hi_t6 = ({ …插值… }); }
    ///    else if (hi_t5.is_err) { … }
    ///    hi_t6; })
    /// ```
    ///
    /// 结果类型取**第一个能确定的分支值**（语言层要求各分支同类型，解释器也这么判）；
    /// 拿不到就明确报错——猜成 `hi_int` 会让文本被截成整数（那类静默错值最难查）。
    fn emit_match_value(
        &mut self,
        scrutinee: &Value,
        arms: &[crate::ir::MatchArm],
        target: Option<&str>,
    ) -> Result<String, String> {
        let mut parts: Vec<String> = Vec::new();
        // 被匹配值的求值语句（可能自带 prelude）要先落到语句表达式里面。
        let start = self.lines.len();
        let subject = self.emit_value(scrutinee)?;
        parts.extend(self.lines.drain(start..));
        let subject_type = self.value_ctype(scrutinee)?;
        let scalar_subject = self.scalar_subject_of(scrutinee);
        let record_ok = self.match_record_ok(scrutinee);
        let ok_ty = self.scrutinee_ok_ty(scrutinee);
        let binder = self.fresh_temp();
        parts.push(format!("{subject_type} {binder} = {subject};"));
        // 第一遍只登记载荷槽的类型：分支体里的 `o.id` / `e.path` 要按它查布局，
        // 而结果类型也常常只能从分支值推出来（`"{o.id}"` → const char*）。
        for arm in arms {
            self.bind_payload(&binder, &subject_type, &arm.pattern, record_ok.as_deref(), ok_ty.as_ref())?;
        }
        let out_ty = match target {
            Some(target) => target.to_string(),
            None => arms
                .iter()
                .find_map(|arm| match &arm.body {
                    crate::ir::MatchBody::Value(value) => self.value_ctype_opt(value),
                    crate::ir::MatchBody::Block(block) => {
                        block.tail.as_ref().and_then(|value| self.value_ctype_opt(value))
                    }
                })
                .ok_or_else(|| {
                    "ir_to_c 无法判断值位置 switch 的结果类型（分支里没有值）".to_string()
                })?,
        };
        let out = self.fresh_temp();
        let zero = self.default_return(&out_ty);
        parts.push(format!("{out_ty} {out} = {zero};"));
        for (index, arm) in arms.iter().enumerate() {
            let cond = self.match_condition(&binder, &subject_type, scalar_subject, &arm.pattern)?;
            parts.push(if index == 0 {
                format!("if ({cond}) {{")
            } else {
                format!("}} else if ({cond}) {{")
            });
            // 载荷绑定（名字 + 类型已经登记过，这里再取一次声明行）。
            if let Some(line) = self
                .bind_payload(&binder, &subject_type, &arm.pattern, record_ok.as_deref(), ok_ty.as_ref())?
            {
                parts.push(line);
            }
            // 分支值落进结果临时量：与 `emit_if_value` 的分支同一条口径——
            // 有目标时走收口 `coerce_to_ctype`（`emit_branch_into`），没有目标时维持旧行为。
            //
            // 不落位的话，`switch` 的分支值 `null` 与 `Integer?` 目标之间的
            // 「有值 / 缺失」区别就丢了：`null` 落 0、结果临时量是 `hi_int`，
            // 与 `if` 分支汇合处是同一种静默错值。
            let coerce = target.is_some();
            match &arm.body {
                crate::ir::MatchBody::Value(value) => {
                    let code = self.emit_branch_into(value, &out_ty, coerce, &mut parts)?;
                    parts.push(format!("{out} = {code};"));
                }
                // 块形态的分支体：语句照发，块尾值写进结果临时量。
                // 块里的临时语句必须留在本分支的 `{ }` 内——挪到外面就等于把没走那支的
                // 副作用也执行一遍（与 `Value::If` 同一条）。
                crate::ir::MatchBody::Block(block) => {
                    let start = self.lines.len();
                    let mut result = Ok(());
                    for statement in &block.stmts {
                        result = self.emit_stmt(statement, &Mir::default());
                        if result.is_err() {
                            break;
                        }
                    }
                    parts.extend(self.lines.drain(start..));
                    result?;
                    if let Some(tail) = &block.tail {
                        let code = self.emit_branch_into(tail, &out_ty, coerce, &mut parts)?;
                        parts.push(format!("{out} = {code};"));
                    }
                }
            }
        }
        parts.push("}".to_string());
        // 语句表达式的值：命中分支已经把它写进 out，没命中任何分支时保持零值。
        parts.push(format!("{out};"));
        Ok(format!("({{ {} }})", parts.join("\n")))
    }

    /// 分支体：块或单个值。
    ///
    /// `value_position` 是**这个 switch 是不是值位置**——由调用方显式判定后传下来，
    /// 不从 `current_return.is_some()` 反推。「在不在函数体内」与「是不是值位置」
    /// 是两件事：前者对所有语句都成立，后者只对「块的值就是分支值」的那一处成立。
    ///
    /// 判据错成后者时，`switch` 写在语句位置（后面还有代码）会把分支值当成返回值
    /// 提前 `return`：程序能编过、不报错，后面的语句全成死代码（2026-12-03 实测，
    /// 解释器 `after` / `99`、C 与 LLVM 都只给 `0`）。
    fn emit_match_body(
        &mut self,
        body: &crate::ir::MatchBody,
        mir: &Mir,
        ret: Option<&Ty>,
        value_position: bool,
    ) -> Result<(), String> {
        match body {
            // 块形态的分支体外面多包一层 `{ }`——旧路径把 Block 当语句整体发射，
            // 与 if / while 的循环体同一口径。
            crate::ir::MatchBody::Block(block) => {
                self.line("{");
                self.indent += 1;
                let result = match (value_position, ret) {
                    // 值位置：块尾就是分支值（`0 => { print("a")\n 10 }`）。
                    // 以前一律走 `emit_block`，那一层从不发 return，块尾值被
                    // `(void)(…);` 丢掉——C 侧于是把这一支印成 0。
                    (true, Some(ret)) => {
                        self.emit_body_with_returns(block, mir, ret, false, true)
                    }
                    _ => self.emit_block(block, mir),
                };
                self.indent -= 1;
                self.line("}");
                result
            }
            crate::ir::MatchBody::Value(value) => {
                let code = self.emit_value(value)?;
                if value_position {
                    self.line(format!("return {code};"));
                } else {
                    // 语句位置：求值后丢弃。副作用照常发生，值不进返回值。
                    self.line(format!("{code};"));
                }
                Ok(())
            }
        }
    }

    /// `switch` 语句的公共发射体（语句位置与值位置共用一份形状）。
    ///
    /// `value_position` 只影响**分支体**怎么发（见 `emit_match_body`），
    /// 被测值的落位、模式判定、载荷绑定两边完全相同。
    fn emit_switch_stmt(
        &mut self,
        scrutinee: &Value,
        arms: &[crate::ir::MatchArm],
        mir: &Mir,
        ret: Option<&Ty>,
        value_position: bool,
    ) -> Result<(), String> {
        let subject = self.emit_value(scrutinee)?;
        // 被匹配值先落到一个临时量（多个分支要复用它）。
        let binder = self.fresh_temp();
        let subject_type = self.value_ctype(scrutinee)?;
        // 模式比较看**值语义**（`var c = false` 之后 `c = 5` 就是整数），
        // 而槽的声明类型只决定变量声明——两者分开取。
        let scalar_subject = self.scalar_subject_of(scrutinee);
        // `Result<记录, JsonError>` 的载荷在 `.obj` 里，不在 `.value` / `.error` 里。
        let record_ok = self.match_record_ok(scrutinee);
        // 声明处的 `Result<Duration, …>` 要用来细化 `Ok` 载荷的类型名
        // （见 `duration_ok_payload`）：取不到就是 `None`，走原有兜底。
        let ok_ty = self.scrutinee_ok_ty(scrutinee);
        self.line(format!("{subject_type} {binder} = {subject};"));
        for (index, arm) in arms.iter().enumerate() {
            let cond = self.match_condition(&binder, &subject_type, scalar_subject, &arm.pattern)?;
            if index == 0 {
                self.line(format!("if ({cond}) {{"));
            } else {
                self.line(format!("}} else if ({cond}) {{"));
            }
            self.indent += 1;
            if let Some(line) = self
                .bind_payload(&binder, &subject_type, &arm.pattern, record_ok.as_deref(), ok_ty.as_ref())?
            {
                self.line(line);
            }
            self.emit_match_body(&arm.body, mir, ret, value_position)?;
            self.indent -= 1;
        }
        if !arms.is_empty() {
            self.line("}");
        }
        Ok(())
    }

    /// 取 Map 的 V（C 表示），拿不到就报出「需要哪个方法」的错误。
    ///
    /// **文案要说清是哪个接收者、哪种位置查不到。**
    ///
    /// 旧文案是「请给变量写上 `Map<Text, V>` 标注」——它默认「查不到 = 用户没写」，
    /// 而形参接收者恰恰是**用户写了、后端没登记**：`lower::fill_slot_types` 不收形参，
    /// `fn pick(m: Map<Text, Integer>) => m.get(key: "zzz")` 会落进这句，让用户以为
    /// 自己少写了标注，去找一处本来就在的代码。**把后端缺口说成用户的错，比不支持更糟。**
    ///
    /// 现在的形状（三段：方法 → 接收者 → 该位置的归因）：
    ///
    /// ```text
    /// ir_to_c 无法确定 Map 的值类型（.get 需要 Map<Text, V> 的 V）：
    /// 接收者 m（槽 41），该槽的 C 类型已确定是 hi_map，但没有登记值类型 V：
    /// 请给它的声明或所在函数的形参写上 Map<Text, V> 标注。
    /// ```
    fn require_map_value(&self, receiver: &Value, method: &str) -> Result<String, String> {
        self.map_value_of(receiver).ok_or_else(|| {
            format!(
                "ir_to_c 无法确定 Map 的值类型（.{method} 需要 Map<Text, V> 的 V）：\
                 接收者 {}，{}",
                self.describe_map_receiver(receiver),
                self.describe_where_the_v_was_lost(receiver),
            )
        })
    }

    /// 报错用：这个 Map 接收者在源码里长什么样。
    ///
    /// 只描述形态、不猜原因——名字来自 `names` 表（槽 → 源码里的标识符），
    /// 查不到就退回「槽 N」，不编一个名字出来。
    fn describe_map_receiver(&self, receiver: &Value) -> String {
        match Self::strip_sequence(receiver) {
            Value::Load(Place::Slot(slot)) => match self.names.get(&slot.0) {
                Some(name) => format!("`{name}`（槽 {}）", slot.0),
                None => format!("槽 {}", slot.0),
            },
            Value::Call {
                callee: Callee::Function { name, .. },
                ..
            } => format!("函数调用 `{name}(…)`"),
            Value::Call {
                callee: Callee::Method(name),
                ..
            } => format!("方法调用 .{name}(…)"),
            Value::Map { .. } => "映射字面量".to_string(),
            other => format!("{other:?}"),
        }
    }

    /// 报错用：V 是从哪一步开始没有的。
    ///
    /// 三种位置的**归因不同**，所以必须分开说——这正是旧文案最大的问题
    /// （它对三种位置说同一句话，而三种位置里只有第一种是用户能改的）：
    ///
    /// | 接收者 | V 本应来自 | 用户能做什么 |
    /// |---|---|---|
    /// | 槽 | 形参 / 声明注解 / set·remove 的继承 | 写上标注，或让来源可推 |
    /// | 字面量 | 各 entry 的值的静态类型必须同型 | 让所有值同型 |
    /// | 调用 / 其它 | 被调函数返回的 Map<Text, V> | 给函数写返回标注 |
    fn describe_where_the_v_was_lost(&self, receiver: &Value) -> String {
        match Self::strip_sequence(receiver) {
            Value::Load(Place::Slot(slot)) => {
                if self.slot_types.contains_key(&slot.0) {
                    // 槽有 C 类型（所以它确实是 Map），只是没登记 V。
                    "该槽的 C 类型已确定是 hi_map，但没有登记值类型 V：\
                     请给它的声明或所在函数的形参写上 Map<Text, V> 标注。"
                        .to_string()
                } else {
                    "查不到该槽的任何类型信息（它既没有声明注解，也不是已登记的形参）：\
                     请写清 Map<Text, V> 标注。"
                        .to_string()
                }
            }
            Value::Map { entries, .. } => {
                if entries.is_empty() {
                    "空映射字面量本身没有值可推断 V：请给承载它的变量写上 Map<Text, V> 标注。"
                        .to_string()
                } else {
                    "映射字面量的各 entry 值的类型必须全部相同，才能定出 V。"
                        .to_string()
                }
            }
            Value::Call {
                callee: Callee::Function { name, .. },
                ..
            } => format!(
                "函数 {name} 的返回类型里没有 Map<Text, V>（返回标注缺失或 V 未写）：\
                 请给该函数写上返回标注 Map<Text, V>。"
            ),
            _ => "这个接收者不是槽读取、字面量或用户函数调用，V 无从推断：\
                  请先把它落到一个带 Map<Text, V> 标注的变量上。"
                .to_string(),
        }
    }

    /// `hi_map` 上某个方法的方法体（接收者已经落在 `holder` 里）。
    ///
    /// 这些方法的**共同点**：都要按 V 装箱 / 拆箱，或按 V 选列表形态。
    /// 所以它们集中在这里、共用 `map_value_kind_of_ctype` 一张类别表——
    /// 旧路径是同一处集中实现（`cbackend::emit_expr` 的 `receiver_ty == "hi_map"` 段），
    /// 两边不必各写一份「哪些 V 支持什么」。
    fn map_method_code(
        &mut self,
        method: &str,
        holder: &str,
        receiver: &Value,
        args: &[crate::ir::Arg],
        arg0: &str,
        arg1: &str,
    ) -> Result<String, String> {
        match method {
            "keys" => Ok(format!(
                "hi_slist_from({holder}.len, hi_map_keys({holder}.len, {holder}.keys))"
            )),
            "isEmpty" => Ok(format!("({holder}.len == 0)")),
            "has" | "contains" => Ok(format!(
                "(hi_map_has({holder}.len, {holder}.keys, {arg0}) != 0)"
            )),
            "get" => {
                let value_ty = self.require_map_value(receiver, method)?;
                let slot = self.fresh_temp();
                let unboxed = self.unbox_value(&value_ty, &slot)?;
                Ok(format!(
                    "({{ hi_val {slot} = {{ 0, 0, 0.0, 0 }}; hi_map_try_get_ptr({holder}.len, {holder}.keys, {holder}.values, {arg0}, &{slot}); {unboxed}; }})"
                ))
            }
            "values" => {
                let value_ty = self.require_map_value(receiver, method)?;
                let items = self.fresh_temp();
                match self.map_value_kind_of_ctype(&value_ty)? {
                    MapValueKind::Int => Ok(format!(
                        "({{ hi_int *{items} = 0; hi_map_values_ints({holder}.len, {holder}.values, &{items}); (hi_ilist){{ {holder}.len, {items} }}; }})"
                    )),
                    MapValueKind::Text => Ok(format!(
                        "({{ const char **{items} = 0; hi_map_values_texts({holder}.len, {holder}.values, &{items}); (hi_slist){{ {holder}.len, {items} }}; }})"
                    )),
                    MapValueKind::Record => Ok(format!(
                        "({{ void **{items} = 0; hi_map_values_objs({holder}.len, {holder}.values, &{items}); (hi_rlist){{ {holder}.len, {items} }}; }})"
                    )),
                    MapValueKind::Num | MapValueKind::Bool => Ok(format!(
                        "({{ hi_val *{items} = 0; hi_map_values_slots({holder}.len, {holder}.values, &{items}); (hi_vlist){{ {holder}.len, {items} }}; }})"
                    )),
                    // Json 没有强类型列表（见 map.md「原生后端边界」）：明确报错，不猜。
                    MapValueKind::Json => Err(
                        "ir_to_c 的 Map<Text, Json>.values() 没有对应的列表类型（见 map.md「原生后端边界」）"
                            .to_string(),
                    ),
                    // n10：Map 值没有对应的列表表示（List<Map<…>> 的 V 不进 C 布局）。
                    // 不猜一个；明确拒绝。
                    MapValueKind::Map => Err(
                        "ir_to_c 的 Map<Text, Map<…>>.values() 尚未支持：Map 值的列表没有对应的元素打印器 / 比较器（拒绝生成，不给错值）"
                            .to_string(),
                    ),
                }
            }
            "entries" => {
                if self
                    .require_map_value(receiver, method)
                    .ok()
                    .is_some_and(|key| matches!(ValueKey::parse(&key), ValueKey::Map(_)))
                {
                    return Err(
                        "ir_to_c 的 Map<Text, Map<…>>.entries() 尚未支持：MapEntry.value 的 Map 拆箱 / 比较 / 打印本批未覆盖（拒绝生成，不给错值）"
                            .to_string(),
                    );
                }
                Ok(format!(
                    "(hi_entries){{ {holder}.len, {holder}.keys, {holder}.values }}"
                ))
            }
            "set" => {
                let value_ty = self.require_map_value(receiver, method)?;
                // n10：`.set` 的实参若是 Map（或接收者的 V 是 Map），同样必须
                // 「实际 V 键 == 接收者的 V 键」；否则值槽按实参叶子打标签、按
                // 接收者 V 读，静默错值（实测 Integer 嵌套 Map 塞 Text 值印 0）。
                let expected_is_map = matches!(ValueKey::parse(&value_ty), ValueKey::Map(_));
                let argument_is_map = args
                    .get(1)
                    .map(|argument| self.value_ctype_opt(&argument.value).as_deref() == Some("hi_map"))
                    .unwrap_or(false);
                if expected_is_map || argument_is_map {
                    let Some(argument) = args.get(1) else {
                        return Err("Map.set 需要键与值（m.set(key:, value:)）".to_string());
                    };
                    let actual = self.map_value_key_of_value(&argument.value).ok_or_else(|| {
                        nested_map_value_unsupported("Map.set 实参 Map 的 V")
                    })?;
                    if actual != value_ty {
                        return Err(map_value_key_mismatch(" Map.set 调用", &value_ty, &actual));
                    }
                }
                let boxed = self.box_value(&value_ty, arg1)?;
                let out_len = self.fresh_temp();
                let out_keys = self.fresh_temp();
                let out_values = self.fresh_temp();
                let boxed_holder = self.fresh_temp();
                Ok(format!(
                    "({{ hi_int {out_len} = 0; const char **{out_keys} = 0; hi_val *{out_values} = 0; hi_val {boxed_holder} = {boxed}; hi_map_set_ptr({holder}.len, {holder}.keys, {holder}.values, {arg0}, &{boxed_holder}, &{out_len}, &{out_keys}, &{out_values}); (hi_map){{ {out_len}, {out_keys}, {out_values} }}; }})"
                ))
            }
            "remove" => {
                let out_len = self.fresh_temp();
                let out_keys = self.fresh_temp();
                let out_values = self.fresh_temp();
                Ok(format!(
                    "({{ hi_int {out_len} = 0; const char **{out_keys} = 0; hi_val *{out_values} = 0; hi_map_remove_ptr({holder}.len, {holder}.keys, {holder}.values, {arg0}, &{out_len}, &{out_keys}, &{out_values}); (hi_map){{ {out_len}, {out_keys}, {out_values} }}; }})"
                ))
            }
            "mapValues" => {
                let value_ty = self.require_map_value(receiver, method)?;
                if matches!(ValueKey::parse(&value_ty), ValueKey::Map(_)) {
                    return Err(
                        "ir_to_c 的 Map<Text, Map<…>>.mapValues() 尚未支持：Map 值槽的桥接（拆箱 / 装箱 / 比较）本批未覆盖（拒绝生成，不给错值）"
                            .to_string(),
                    );
                }
                let Some(argument) = args.first() else {
                    return Err("mapValues 需要一个 lambda 实参".to_string());
                };
                let Value::Closure { id, .. } = &argument.value else {
                    return Err("ir_to_c 的 mapValues 只支持 lambda 字面量实参".to_string());
                };
                let bridge = self.value_bridge(id.0, &value_ty)?;
                let out_values = self.fresh_temp();
                Ok(format!(
                    "({{ hi_val *{out_values} = hi_map_map_values({holder}.len, {holder}.values, {bridge}); (hi_map){{ {holder}.len, {holder}.keys, {out_values} }}; }})"
                ))
            }
            other => Err(format!("ir_to_c 尚未支持 Map 上的方法 `{other}`")),
        }
    }

    /// `mapValues` 的桥接函数：运行时只搬 `hi_val`，桥接函数负责「拆成 V →
    /// 调用用户的 lambda → 按 V2 装箱」。签名由运行时固定：
    /// `void (hi_val *out, const hi_val *in)`。
    fn value_bridge(&mut self, id: u32, value_ty: &str) -> Result<String, String> {
        let rank = self.closure_rank(id)?;
        // 桥接函数的 ABI 里没有环境参数：捕获模块的 lambda 无法经它调用。
        // 明确报错，而不是生成一个把环境指针当第一个实参的调用。
        if self.capturing_closures {
            return Err(
                "ir_to_c 的 mapValues 还不支持捕获外部变量的 lambda（桥接函数的 ABI 没有环境参数）"
                    .to_string(),
            );
        }
        let key = (value_ty.to_string(), rank);
        if let Some((_, name)) = self.value_bridges.iter().find(|(entry, _)| *entry == key) {
            return Ok(name.clone());
        }
        let name = format!("hi_lamv_{}", self.value_bridges.len());
        self.value_bridges.push((key, name.clone()));
        self.lambda_prototypes
            .push(format!("static void {name}(hi_val *out, const hi_val *in);"));
        let ret_ty = self
            .closure_ret_types
            .get(&id)
            .cloned()
            .unwrap_or_else(|| "hi_int".to_string());
        let unboxed = self.unbox_value(value_ty, "(*in)")?;
        let boxed = self.box_value(&ret_ty, &format!("hi_lam_{rank}({unboxed})"))?;
        self.lambda_defs.push(format!(
            "static void {name}(hi_val *out, const hi_val *in) {{\n    *out = {boxed};\n}}\n"
        ));
        Ok(name)
    }

    /// 类 / 记录 extend 上的用户方法返回什么 C 类型（查已规划的方法表）。
    ///
    /// 接收者类型在 C 侧就是 `hi_cls_<Name>`（类）或 `<Name>`（记录的 extend）。
    /// 查不到（不是用户方法）返回 `None`，由调用方再退到标准库的 `method_return`。
    fn class_method_ret(&self, receiver_ty: &str, method: &str) -> Option<String> {
        self.class_methods
            .iter()
            .find(|candidate| {
                let expected = if candidate.is_class {
                    format!("hi_cls_{}", candidate.owner)
                } else {
                    candidate.owner.clone()
                };
                // 折叠同口径：声明写 `GetName`、调用写 `getName` 也是一条。
                crate::overload::same_fn_name(&candidate.name, method) && expected == receiver_ty
            })
            .map(|candidate| candidate.ret.clone())
    }

    /// `hi_map` 上方法的返回 C 类型。**依赖 V**，所以进不了静态表
    /// （`method_return` 只能返回 `&'static str`）。
    fn map_method_return(&self, method: &str, receiver: &Value) -> Option<String> {
        let folded = crate::overload::canonical_fn_name(method);
        match folded.as_str() {
            "keys" => Some("hi_slist".to_string()),
            "entries" => Some("hi_entries".to_string()),
            "has" | "contains" | "isEmpty" => Some("int".to_string()),
            // `get` 在 C 侧**直接给出 V**（缺失即 V 的零值），`??` 由
            // `emit_value` 的语句表达式承载「是否命中」（见那里的 Map.get 分支）。
            "get" => {
                let key = self.map_value_of(receiver)?;
                // n10：V 的键是 `hi_map#…` 时，拆箱后的 C 值类型是 `hi_map`；
                // 其他键本身就是载荷 ctype。
                Some(match ValueKey::parse(&key) {
                    ValueKey::Map(_) => "hi_map".to_string(),
                    ValueKey::Scalar(text) => text,
                    ValueKey::List(container) => container,
                })
            }
            "values" => {
                let value_ty = self.map_value_of(receiver)?;
                match self.map_value_kind_of_ctype(&value_ty).ok()? {
                    MapValueKind::Int => Some("hi_ilist".to_string()),
                    MapValueKind::Text => Some("hi_slist".to_string()),
                    MapValueKind::Record => Some("hi_rlist".to_string()),
                    MapValueKind::Num | MapValueKind::Bool => Some("hi_vlist".to_string()),
                    MapValueKind::Json => None,
                    MapValueKind::Map => None,
                }
            }
            "set" | "remove" | "mapValues" => Some("hi_map".to_string()),
            _ => None,
        }
    }

    /// 列表高阶方法（`map` / `fold`）的泛型参数 U 必须是 Integer，否则明确报错。
    ///
    /// `list.md` 写的是 `map(f: (T) => U) -> List<U>`、`fold(init: U, f: (U, T) => U) -> U`
    /// —— 结果表示由 U 决定。而两个后端**只有 U = Integer 的实现**：
    /// `map` 发 `hi_list_map_fields`（`hi_int (*)(hi_int)` → `hi_ilist`）、
    /// `fold` 发 `hi_list_fold_fields`（返回 `hi_int`）。U 不是 Integer 时继续按
    /// 这套落码，结果会被**静默截断成整数**：`[1, 2].map(x => x * 1.5)` → `[1, 3]`，
    /// 退出码 0。所以这里把它变成明确报错。
    ///
    /// U 的来源：`fold` 是初值 `init` 的类型，`map` 是 lambda 的返回类型；
    /// 后者在 MIR 里是 `Unknown`，只能从闭包体尾值推断（与
    /// `prepare_map_value_lambdas` 同一手法）。推断**不可靠**时也一并报错——
    /// 见 `list_higher_order_u_unsupported` 的说明。
    fn require_list_u_integer(
        &mut self,
        method: &str,
        seed: Option<&Value>,
        lambda: Option<&Value>,
        elem_ctype: &str,
    ) -> Result<(), String> {
        // fold 的 U 由初值给出（`fold(init: U, …)`），先判它：初值不是 Integer 时
        // 连 lambda 形参的宽度都不对，没必要再往下推。
        let seed_ctype = seed.and_then(|value| self.value_ctype_opt(value));
        if let Some(seed) = &seed_ctype {
            if seed != "hi_int" {
                return Err(list_higher_order_u_unsupported(
                    method,
                    scalar_language_name(seed),
                ));
            }
        }
        // 实参可能是 lambda 字面量，也可能是**读一个闭包槽**
        // （`let f = (x) => …` 之后 `map(f)`）。后者在 MIR 里只是 `Load(Slot)`，
        // 具体是哪个 lambda 由 `closure_slot_ids` 还原 —— 不还原就只能报
        // 「U 推不出来」（那正是本任务要修掉的退化）。
        // 还原**只解决「推得出」**：U 的判据照旧在下面逐条生效，
        // `let f = (x) => x * 1.5` 仍然因为 U = Number 被拒。
        let closure_id = match lambda {
            Some(Value::Closure { id, .. }) => Some(id.0),
            Some(Value::Load(Place::Slot(slot))) => {
                self.closure_slot_ids.get(&slot.0).copied()
            }
            _ => None,
        };
        let u = match (closure_id, lambda) {
            (Some(id), _) => {
                // 推断前先把形参槽登记进 `slot_types`（`fold` 的累加器是 U、
                // 元素是接收者的元素类型），否则「体就是读形参」的 lambda 只能推成空。
                if let Some(params) = self.closure_param_slots.get(&id).cloned() {
                    for (index, (slot, _)) in params.iter().enumerate() {
                        let ty = match (method, index) {
                            ("fold", 0) => seed_ctype.clone(),
                            ("fold", 1) | ("map", 0) => Some(elem_ctype.to_string()),
                            _ => None,
                        };
                        if let Some(ty) = ty {
                            self.slot_types.entry(*slot).or_insert(ty);
                        }
                    }
                }
                // 有标注时以标注为准（块体没有尾值，只按尾值推会误报）。
                match self.closure_declared_rets.get(&id) {
                    Some(declared) => Some(declared.clone()),
                    None => match self.closure_tails.get(&id) {
                        Some(Some(tail)) => self.value_ctype_opt(tail),
                        _ => None,
                    },
                }
            }
            // 具名函数做实参（`.map(todoFrom)`）：U 就是它的返回类型。
            (None, Some(other)) => self.callable_return_ctype(other),
            (None, None) => None,
        };
        match u {
            Some(ty) if ty == "hi_int" => Ok(()),
            Some(ty) => Err(list_higher_order_u_unsupported(
                method,
                scalar_language_name(&ty),
            )),
            None => Err(list_higher_order_u_unknown(method)),
        }
    }

    /// `Value` 作为「可调用值」时的返回 C 类型：只认具名函数引用。
    fn callable_return_ctype(&self, value: &Value) -> Option<String> {
        let Value::Load(Place::Slot(slot)) = value else {
            return None;
        };
        let name = self.names.get(&slot.0)?;
        self.function_returns.get(name).cloned()
    }

    /// 方法的返回 C 类型（接收者类型 + 方法名）。
    ///
    /// 这是 `cbackend.rs::expr_ctype` 里那一套的子集；补新方法时**两边都要加**——
    /// 否则 ir_to_c 会因「不知道返回类型」而在声明处退化成 hi_int。
    fn method_return(receiver_ty: &str, method: &str) -> Option<&'static str> {
        // 查表前先折叠成员名（0004）：声明写 `abs`、调用写 `Abs` 都查同一行。
        // 这是**唯一的类型推断入口**，所以必须在这里折叠——调用方（打印分派、
        // `value_ctype_opt`）各自折一遍就会漏（实测：`print((-7).Abs())` 在
        // `emit_call` 通过之后，还会在打印分派这里报「无法判断返回类型」）。
        let folded = crate::overload::canonical_fn_name(method);
        let method = folded.as_str();
        // **优先查共享事实源**（`docs/stdlib` 的签名），再退回下面的手写表。
        //
        // 与 LLVM 侧同一个做法：文档说返回什么 → 翻译成 C 类型。
        // 手写表里被覆盖的条目会在下一刀删掉。
        if let Some(c_ty) = shared_method_c_type(receiver_ty, method) {
            // `&'static str` 是这个函数的签名约束；共享表的返回值是运行时拼的，
            // 所以只在能静态给出时才用——见 `shared_method_c_type` 的说明。
            return Some(c_ty);
        }
        match (receiver_ty, method) {
            ("hi_slist", "sorted") | ("hi_slist", "clone") => Some("hi_slist"),
            ("hi_ilist", "sorted") | ("hi_ilist", "clone") => Some("hi_ilist"),
            ("hi_ilist", "map") | ("hi_ilist", "filter") => Some("hi_ilist"),
            ("hi_ilist", "iter") | ("hi_ilist", "take") | ("hi_ilist", "drop") => {
                Some("hi_ilist")
            }
            // `takeWhile` 是「不产新类型」的变换：结果表示与接收者相同。
            ("hi_ilist", "takeWhile") => Some("hi_ilist"),
            // `chunk` 的元素是**列表**，所以结果换成嵌套列表类型 `hi_illist`；
            // 它在 `.to(.list)` 上是恒等（块已经物化）。
            ("hi_ilist", "chunk") => Some("hi_illist"),
            ("hi_illist", "to") => Some("hi_illist"),
            ("hi_ilist", "to") => Some("hi_ilist"),
            ("hi_ilist", "fold") => Some("hi_int"),
            // ---- Bytes（ADR 0044 P0 的最小方法集）----
            // `slice` / `concat` / `clone` 跟随接收者；`get` 是 `Integer?`；
            // `text` 是 `Result<Text, Text>`（`hi_str_result`）；`Text.bytes()` 进 Bytes。
            ("hi_bytes", "slice") | ("hi_bytes", "concat") | ("hi_bytes", "clone") => {
                Some("hi_bytes")
            }
            ("hi_bytes", "get") => Some("hi_opt_int"),
            ("hi_bytes", "isEmpty") => Some("int"),
            ("hi_bytes", "text") => Some("hi_str_result"),
            // `b.to(.hex)` / `b.to(.base64)` 是 Text；`b.toList()` 是
            // `List<Integer>` 的稠密表示 `hi_ilist`（ADR 0044 D2）。
            ("hi_bytes", "to") => Some("const char*"),
            ("hi_bytes", "toList") => Some("hi_ilist"),
            ("const char*", "bytes") => Some("hi_bytes"),
            // 列表聚合终结子（`list.md` 的 27 / 30 / 32 / 33 行）：返回类型
            // **跟随元素类型**，文档写 `T?` / `Number`，共享表（按文档原文翻 C 类型）
            // 对泛型与可空一律答 `None`，所以这里按**接收者的 C 类型**给出唯一答案。
            // 缺了这几条，即使发码正确，外围的 print / `??` / 链式下一步仍判不出
            // 类型（`litlen` 那一轮的同一类缺陷）。`contains -> Boolean` 不在此列：
            // 共享表本来就答 `int`——那一个只缺 arm。
            ("hi_ilist", "product") => Some("hi_int"),
            ("hi_ilist", "min") | ("hi_ilist", "max") => Some("hi_opt_int"),
            ("hi_slist", "min") | ("hi_slist", "max") => Some("hi_opt_str"),
            // 取值与变换：`get -> T?` 落成对应的可空聚合；`slice` / `concat` /
            // `distinct -> List<T>` 跟随接收者（文档的 `List<T>` 分不清稠密 / 稀疏，
            // 共享表因此答 `None`，这里按接收者的 C 类型给唯一答案）。
            ("hi_ilist", "get") => Some("hi_opt_int"),
            ("hi_slist", "get") => Some("hi_opt_str"),
            ("hi_ilist", "slice") | ("hi_ilist", "concat") | ("hi_ilist", "distinct") => {
                Some("hi_ilist")
            }
            ("hi_slist", "slice") | ("hi_slist", "concat") | ("hi_slist", "distinct") => {
                Some("hi_slist")
            }
            // mean -> Number?：可空浮点，走 hi_opt_float（9d4aaf7 的打印器）。
            ("hi_ilist", "mean") => Some("hi_opt_float"),
            // ---- 值槽列表（List<Number> / List<Boolean>，接收者 hi_vlist）----
            // 搬运型跟随接收者；归约型按**语言层真实结果**选表示：
            //   sum / product / min / max / get 可能是整数也可能是浮点
            //   （Number 是 Integer / Float 的联合），统一落 Float 会把
            //   整数结果印成 3.0 —— 用 hi_val / hi_opt_val 承载带标签的值槽；
            //   mean 恒为浮点，走 hi_opt_float；
            //   contains / isEmpty 是 Boolean（C 的 int）。
            ("hi_vlist", "clone")
            | ("hi_vlist", "sorted")
            | ("hi_vlist", "slice")
            | ("hi_vlist", "concat")
            | ("hi_vlist", "distinct")
            | ("hi_vlist", "iter")
            | ("hi_vlist", "to") => Some("hi_vlist"),
            ("hi_vlist", "sum") | ("hi_vlist", "product") => Some("hi_val"),
            ("hi_vlist", "min") | ("hi_vlist", "max") | ("hi_vlist", "get") => {
                Some("hi_opt_val")
            }
            ("hi_vlist", "mean") => Some("hi_opt_float"),
            ("hi_vlist", "join") => Some("const char*"),
            ("hi_vlist", "isEmpty") | ("hi_vlist", "contains") => Some("int"),
            // `j.isEmpty() -> Boolean`（`Countable` 契约，见 `emit_method` 里同一判据）。
            // 判据里用 `is_json_ctype` 而不是写死一种指针写法：`hi_json *` 带空格
            // 是声明侧的形态，`hi_json*` 是产物里的另一种。
            (ty, "isEmpty") if is_json_ctype(ty) => Some("int"),
            // `j.at(path) -> Json?`：文档的返回类型带 `?`，共享表对可空返回一律
            // 答 `None`（`c_type_of_doc_return`），所以必须在这里给出唯一答案。
            // 缺席用**空指针**表示，类型仍是 Json 句柄本身（见 `emit_call` 的
            // `at` 分支与 `coerce_to_ctype` 的 null 落法）。
            (ty, "at") if is_json_ctype(ty) => Some("hi_json*"),
            ("hi_map", "keys") => Some("hi_slist"),
            ("hi_regex *", "isMatch") => Some("int"),
            ("hi_regex *", "findAll") => Some("hi_slist"),
            ("hi_datetime", "format") => Some("const char*"),
            ("hi_datetime", "unixMillis") => Some("hi_int"),
            // 时间部件：`t.part(.year)` 与 `t.year()` 同一个符号，返回整数。
            ("hi_datetime", "part") => Some("hi_int"),
            // 错误载荷取值：`Err(e)` 绑定的 e 在 C 里就是 const char*，
            // `message()` 是恒等取值（旧路径与 LLVM 侧同一条）。
            ("const char*", "message") => Some("const char*"),
            // `.indexOf(p) -> Integer?`：文档写的是可空类型，共享表（`c_type_of_doc_return`）
            // 对带 `?` 的返回一律答 `None`，所以可空聚合必须在这里手写。
            // 缺这一条的表现：`??` 判不出左值是可选值，右值被整个丢掉。
            ("const char*", "indexOf") => Some("hi_opt_int"),
            // `.to(.upper)` / `.to(.lower)` / `.to(.list)`：都是文本操作
            // （与 cbackend 的 `expr_ctype` 同一结论）。
            ("const char*", "to") => Some("const char*"),
            // JsonError 的 `message()` 就是它的 `message` 字段（见 emit_call 的分派）。
            ("hi_json_error", "message") => Some("const char*"),
        // `NetError.message()` → `detail`（0030 D2）。缺这一格时 `print(e.message())`
        // 走打印兜底、`print_ctype` 把整条 `NetError` 的类型答回来，于是印出整条
        // 记录而不是那行 detail。
        ("hi_net_error *", "message") | ("hi_net_error*", "message") => Some("const char*"),
        // `Header` 的四个实例方法：`get` 是 `Text?`（载荷是 `const char*`，NULL = 缺席），
        // `getAll` 是 `List<Text>`，`with` / `set` 返回新的 `Header`。
        ("hi_net_Header", "get") => Some("hi_opt_str"),
        ("hi_net_Header", "getAll") => Some("hi_slist"),
        ("hi_net_Header", "with") | ("hi_net_Header", "set") => Some("hi_net_Header"),
            ("hi_json_error", "path") => Some("const char*"),
            ("hi_ilist", "sum") => Some("hi_int"),
            ("hi_cell *", "advance") | ("hi_cell *", "jump") => Some("hi_int"),
            // 标量实例方法里共享表答不出的两项：`Number.abs()` 文档写 `-> Number`
            // （可能是整数也可能是浮点，共享表不猜），而 C 侧接收者已经是
            // `hi_float`，返回值确定是浮点；`Number.sqrt()` 文档写
            // `Result<Number, MathError>`，C 侧的聚合是 `hi_fresult`——
            // 与 cbackend 的 expr_ctype 逐项一致。
            ("hi_float", "abs") => Some("hi_float"),
            ("hi_float", "sqrt") => Some("hi_fresult"),
            _ => None,
        }
    }

    /// 一个 origin 的起始字节 → 行号（1 基）。
    ///
    /// 行号表是「每个换行符的字节偏移」，用二分找插入位置即可（旧路径的
    /// `token_line` 用同一套口径：行号供运行时错误信息使用，不是诊断定位）。
    fn line_of_origin(&self, origin: &crate::ir::Origin) -> Option<usize> {
        let byte = origin.span.start;
        if self.line_of_byte.is_empty() {
            return None;
        }
        // 找第一个 > byte 的换行偏移，它的下标就是行号。
        let index = self.line_of_byte.partition_point(|&offset| offset < byte);
        Some(index + 1)
    }

    /// `Log.<level>(message, {字段: 值})`。
    ///
    /// 第二实参是结构化字段字面量。旧路径用**局部**数组 + 语句表达式，不用文件作用域
    /// static——因为字段值是任意表达式（`Json.of(...)` 本身就是语句表达式），
    /// 不能提到文件作用域去。
    fn emit_log_write(
        &mut self,
        level: &str,
        args: &[crate::ir::Arg],
    ) -> Result<String, String> {
        let message = match args.first() {
            Some(arg) => self.emit_value(&arg.value)?,
            None => "\"\"".to_string(),
        };
        let entries = match args.get(1).map(|arg| &arg.value) {
            Some(Value::Map { entries, .. }) => entries.clone(),
            None => Vec::new(),
            Some(other) => {
                return Err(format!("Log 的字段实参必须是一个映射字面量，实际是 {other:?}"))
            }
        };
        if entries.is_empty() {
            return Ok(format!("hi_log_write(\"{level}\", {message}, 0, 0, 0)"));
        }
        let mut keys = Vec::new();
        let mut values = Vec::new();
        for (key, value) in &entries {
            match key {
                Value::Literal(Literal::Text(text)) => keys.push(text.clone()),
                other => {
                    return Err(format!("Log 字段的键必须是字符串字面量，实际是 {other:?}"))
                }
            }
            values.push(self.emit_value(value)?);
        }
        self.temp_seq += 1;
        let key_temp = format!("hi_t{}", self.temp_seq);
        self.temp_seq += 1;
        let value_temp = format!("hi_t{}", self.temp_seq);
        let key_list = keys
            .iter()
            .map(|key| format!("\"{}\"", Self::escape_c(key)))
            .collect::<Vec<_>>()
            .join(", ");
        let value_list = values.join(", ");
        let count = keys.len();
        // 旧路径**同时**把键数组登记到了文件作用域（`hi_mk_N`），但实际用的是这里的
        // 局部数组——登记出来的那份是死代码。为了产物逐字节相同，这份死代码也要复现。
        // 这不是我们引入的冗余，是既有产物的形状（c-diff 报出来才发现的）。
        if !self.map_keys.iter().any(|(_, items)| *items == keys) {
            let name = format!("hi_mk_{}", self.map_keys.len());
            self.map_keys.push((name, keys.clone()));
        }
        Ok(format!(
            "({{ const char *{key_temp}[] = {{ {key_list} }}; const char *{value_temp}[] = {{ {value_list} }}; hi_log_write(\"{level}\", {message}, {count}, {key_temp}, {value_temp}); }})"
        ))
    }

    /// 内建 / 标准库静态方法 → C 调用。
    ///
    /// 这段是 `cbackend.rs::emit_static_method` 的**子集**，按 `owner.name` 查表。
    /// 覆盖率随需要增长；遇到不支持的名字报错并带上全名，方便照着补。
    fn emit_builtin(
        &mut self,
        owner: &str,
        name: &str,
        rendered: &[String],
        args: &[crate::ir::Arg],
    ) -> Result<String, String> {
        let arg0 = rendered.first().cloned().unwrap_or_default();
        let arg1 = rendered.get(1).cloned().unwrap_or_default();
        let arg2 = rendered.get(2).cloned().unwrap_or_default();
        // 行号：部分运行时函数用它做错误信息（旧路径的 token_line 同口径）。
        let line = self.current_line;
        let produced = match (owner, name) {
            // ---- Map ----
            // `Map.from(entries)`：重复键后者胜（运行时 `hi_map_from_entries_ptr`）。
            ("Map", "from") => {
                let entries = self.fresh_temp();
                let out_len = self.fresh_temp();
                let out_keys = self.fresh_temp();
                let out_values = self.fresh_temp();
                format!(
                    "({{ hi_entries {entries} = {arg0}; hi_int {out_len} = 0; const char **{out_keys} = 0; hi_val *{out_values} = 0; hi_map_from_entries_ptr({entries}.len, {entries}.keys, {entries}.values, &{out_len}, &{out_keys}, &{out_values}); (hi_map){{ {out_len}, {out_keys}, {out_values} }}; }})"
                )
            }
            // ---- Integer ----
            ("Integer", "parse") => format!("hi_parse_int_result({arg0})"),
            ("Integer", "tryParse") => format!("hi_parse_int_opt({arg0})"),
            // ---- Number：与 Integer 同名同形，只把载荷换成浮点 ----
            // `parse` 的 Result<Number, ParseError> 在 C 是 hi_fresult（Math.sqrt 同一种聚合），
            // `tryParse` 的 Number? 是 hi_opt_float（9d4aaf7 的打印器，别绕开）。
            // 运行时侧两个入口都直接对齐解释器的 trim + Rust f64 解析口径。
            ("Number", "parse") => format!("hi_parse_float_result({arg0})"),
            ("Number", "tryParse") => format!("hi_parse_float_opt({arg0})"),
            // ---- Math ----
            ("Math", "abs") => {
                // 整数与浮点走不同运行时入口（与旧路径同口径：按实参类型选）。
                let float = args
                    .first()
                    .map(|arg| self.value_is_float(&arg.value))
                    .unwrap_or(false);
                if float {
                    format!("hi_math_abs_float({arg0})")
                } else {
                    format!("hi_math_abs_int({arg0})")
                }
            }
            // `Math.sign(T) -> Integer`：实参是浮点时走 `hi_math_sign_float`。
            // 一律 `_int` 会先截断再判号——`Math.sign(0.5)` 静默得 0（应为 1）。
            ("Math", "sign") => {
                let float = args
                    .first()
                    .map(|arg| self.value_is_float(&arg.value))
                    .unwrap_or(false);
                if float {
                    format!("hi_math_sign_float({arg0})")
                } else {
                    format!("hi_math_sign_int({arg0})")
                }
            }
            // round / floor / ceil / trunc 的签名是 `T -> Integer`：**整数实参不调
            // 运行时**，落成恒等强转（旧路径同形，产物也同形）。一律走 `_float`
            // 会让 `|x| > 2^53` 的整数先损失精度再截回。
            ("Math", name @ ("round" | "floor" | "ceil" | "trunc")) => {
                let float = args
                    .first()
                    .map(|arg| self.value_is_float(&arg.value))
                    .unwrap_or(false);
                if float {
                    format!("hi_math_{name}_float({arg0})")
                } else {
                    format!("(hi_int)({arg0})")
                }
            }
            // `sqrt(x: Number)`：显式转 double（旧路径同形）。
            ("Math", "sqrt") => format!("hi_math_sqrt((double)({arg0}))"),
            // max / min 落成三元表达式（旧路径同形，含两边的类型强转）。
            ("Math", "max") | ("Math", "min") => {
                let float = args.iter().any(|arg| self.value_is_float(&arg.value));
                let common = if float { "hi_float" } else { "hi_int" };
                let compare = if name == "max" { ">=" } else { "<=" };
                format!(
                    "((({common})({arg0}) {compare} ({common})({arg1})) ? ({common})({arg0}) : ({common})({arg1}))"
                )
            }
            ("Math", "gcd") => format!("hi_math_gcd({arg0}, {arg1})"),
            // `Math.clamp(x: T, lo: T, hi: T) -> T`：运行时函数要**四**个实参
            // （value, lo, hi, line）——这里曾经只传三个（漏了 `hi`），clang 报
            // `too few arguments to function call, expected 4, have 3`。
            // 同表里的 `Math.lcm` 只要三个（a, b, line），不要照着 clamp 改。
            ("Math", "clamp") => {
                let float = args.iter().any(|arg| self.value_is_float(&arg.value));
                if float {
                    format!("hi_math_clamp_float((double)({arg0}), (double)({arg1}), (double)({arg2}), {line})")
                } else {
                    format!("hi_math_clamp_int((hi_int)({arg0}), (hi_int)({arg1}), (hi_int)({arg2}), {line})")
                }
            }
            ("Math", "lcm") => format!("hi_math_lcm({arg0}, {arg1}, {line})"),
            ("Math", "isqrt") => format!("hi_math_isqrt({arg0})"),
            ("Math", "factorial") => format!("hi_math_factorial({arg0})"),
            ("Math", "binomial") => format!("hi_math_binomial({arg0}, {arg1})"),
            ("Math", "powMod") => format!("hi_math_pow_mod({arg0}, {arg1}, {arg2})"),
            ("Math", "isPrime") => format!("hi_math_is_prime({arg0})"),
            ("Math", "primes") => format!("hi_math_primes({arg0})"),
            ("Math", "pow") => format!("pow((double)({arg0}), (double)({arg1}))"),
            // ---- Bytes（ADR 0044 D2 的构造入口）----
            // 三者都返回 `Result<Bytes, Text>`（聚合 `hi_bytes_result`）；
            // 语义与错误文案在运行时里，与解释器 `eval.rs` 逐字一致。
            // 形状不对时**在生成期明确拒绝**，不让 clang 用一句
            // 「incompatible type」替我们解释（ADR 0044 §十一：不支持的形状明确拒绝）。
            ("Bytes", "fromHex") | ("Bytes", "fromBase64") => {
                let entry = if name == "fromHex" {
                    "hi_bytes_from_hex"
                } else {
                    "hi_bytes_from_base64"
                };
                if let Some(argument) = args.first() {
                    // 已知类型时**在生成期**拒绝（不让 clang 用一句 incompatible type
                    // 替我们解释）；推不出类型时放行，交给 clang 的同一处检查。
                    if let Some(ctype) = self.value_ctype_opt(&argument.value) {
                        if !ctype.ends_with("char*") {
                            return Err(format!("Bytes.{name} 需要 Text（得到 {ctype}）"));
                        }
                    }
                }
                format!("{entry}({arg0})")
            }
            ("Bytes", "fromList") => {
                if let Some(argument) = args.first() {
                    if let Some(ctype) = self.value_ctype_opt(&argument.value) {
                        if ctype != "hi_ilist" {
                            return Err(format!(
                                "Bytes.fromList 需要 List<Integer>（得到 {ctype}）；先收集成 List<Integer> 再转换"
                            ));
                        }
                    }
                }
                format!("hi_bytes_from_ilist({arg0})")
            }
            // ---- Fs ----
            ("Fs", "read") => format!("hi_fs_read({arg0})"),
            ("Fs", "readBytes") => format!("hi_fs_read_bytes({arg0})"),
            ("Fs", "writeBytes") => format!("hi_fs_write_bytes({arg0}, {arg1})"),
            ("Fs", "write") => format!("hi_fs_write({arg0}, {arg1})"),
            ("Fs", "append") => format!("hi_fs_append({arg0}, {arg1})"),
            ("Fs", "exists") => format!("hi_fs_exists({arg0})"),
            ("Fs", "isFile") => format!("hi_fs_is_file({arg0})"),
            ("Fs", "isDirectory") => format!("hi_fs_is_directory({arg0})"),
            ("Fs", "remove") => format!("hi_fs_remove({arg0})"),
            ("Fs", "mkdir") => format!("hi_fs_mkdir({arg0})"),
            ("Fs", "list") => format!("hi_fs_list({arg0})"),
            ("Fs", "join") => format!("hi_fs_join({arg0}, {arg1})"),
            ("Fs", "basename") => format!("hi_fs_basename({arg0})"),
            ("Fs", "dirname") => format!("hi_fs_dirname({arg0})"),
            ("Fs", "extension") => format!("hi_fs_extension({arg0})"),
            ("Fs", "currentDirectory") => "hi_fs_current_directory()".to_string(),
            // ---- Process ----
            ("Process", "get") => format!("hi_env_get({arg0})"),
            ("Process", "platform") => "hi_platform()".to_string(),
            ("Process", "architecture") => format!("\"{}\"", std::env::consts::ARCH),
            // ---- Url ----
            // 语义（RFC 3986 的 parse / join / 归一化）全部在 `henosis::net`，
            // 运行时入口只做指针适配（`cbackend_native.c` 的 `hi_url_*_text`）。
            ("Url", "parse") => {
                self.used_native = true;
                format!("hi_url_parse_text({arg0})")
            }
            // `Url.join(base, ref)`：语义与解释器同一份（`henosis::net::join`）。
            ("Url", "join") => {
                self.used_native = true;
                format!("hi_url_join_text({arg0}, {arg1})")
            }
            // ---- Regex ----
            // 注意：C 后端**根本不读** flags 参数（旧路径的既有行为，见 static-method-map.md）。
            ("Regex", "compile") => {
                self.used_native = true;
                format!("hi_regex_compile_text({arg0})")
            }
            // ---- Json ----
            ("Json", "parse") => {
                self.used_native = true;
                format!("hi_json_parse_text({arg0})")
            }
            ("Json", "stringify") => {
                self.used_native = true;
                format!("hi_json_stringify_text({arg0})")
            }
            // `Json.serialize(v, indent = 0)`：运行时早就有 `hi_json_serialize_text`
            // （`cbackend_native.c`，`stringify` 就是它的 indent=0 入口），缺的只是这个 arm。
            // 值先按 `Json.of` 同一条路径构树（`json_build`）——文档承诺 serialize 与 of
            // 的转换规则一致，共用一份才不会再分叉；实参本来就是 Json 树时 json_build
            // 落成 `hi_json_clone_value`。
            ("Json", "serialize") => {
                let argument = args
                    .first()
                    .ok_or_else(|| "Json.serialize 需要一个实参".to_string())?;
                let ctype = self.value_ctype(&argument.value)?;
                let tree = self.json_build(&ctype, &arg0, Some(&argument.value))?;
                // `indent` 缺省是 0（紧凑）；显式给了就原样交给运行时。
                let indent = if arg1.is_empty() {
                    "0".to_string()
                } else {
                    arg1.clone()
                };
                format!("hi_json_serialize_text({tree}, {indent})")
            }
            // `Json.of(v)`：把语言值构造成 JSON 树（边界见 docs/stdlib/core/json.md）。
            // 逐项与旧路径 `cbackend::json_build_value_of` 同形——两条路径必须发同一批
            // `hi_json_new_*` / `hi_json_*_set`，否则同一段程序在两条路上构造出不同的树。
            ("Json", "of") => {
                let argument = args
                    .first()
                    .ok_or_else(|| "Json.of 需要一个实参".to_string())?;
                // `Json.of(null)`：语言层 `null` 是**缺席**（`T?`），JSON 的 null 却是
                // 一个**值**——解释器 `json::from_value(Value::Null)` 给的就是
                // `Json::Null`。两者在 C 侧本来就各有表示，所以这里按**调用点**特化：
                // 实参是裸 `null` 字面量时直接发运行时那个 JSON null 节点，
                // 与 `Json.Constants.Null` 走同一个入口（`hi_json_null_value()`）。
                //
                // 为什么不在 `json_build` 里兜：那里拿到的只有 C 类型串，
                // 裸 `null` 的 C 类型是「不知道」（`value_ctype_opt` 对
                // `Literal::Null` 返回 `None`），根本走不到 `json_build`。
                // 也不让裸 `Literal(Null)` 变得可推断——`let x = null` 必须继续被拒
                // （见 tests/native_parity.rs 的 `null_without_a_nullable_annotation_...`）。
                if matches!(&argument.value, Value::Literal(crate::ir::Literal::Null)) {
                    self.used_native = true;
                    return Ok("hi_json_null_value()".to_string());
                }
                let ctype = self.value_ctype(&argument.value)?;
                self.json_build(&ctype, &arg0, Some(&argument.value))?
            }
            // `Json.equal(a, b)`：`json.md:41` 的 `Json.equal(a: Json, b: Json) -> Boolean`。
            //
            // 语义**照解释器 `eval.rs:4557` 对齐**，而不是「序列化后比字符串」：
            // 运行时 `hi_json_equal_value` → `rt_json_equal` → `json::equal`，
            // 与解释器**同一份**深比较实现（对象键顺序不参与、数组顺序参与、
            // 数字按 f64 值比 —— `Json.of(1)` 与 `Json.of(1.0)` 都是 `Json::Num(1.0)`，
            // 因此相等。这是 `json.md:18`「JSON 数字不区分整数与小数」的直接推论）。
            //
            // 实参已经是 Json 句柄（`value_ctype` 会把它判成 `hi_json*`），
            // 不需要再走 `json_build`：`Json.equal(Json.of(1), …)` 的两侧都是句柄。
            ("Json", "equal") => {
                if rendered.len() < 2 {
                    return Err("Json.equal 需要两个 Json 实参".to_string());
                }
                // 实参必须**在语言层**就是 Json。不查的话 `Json.equal(1, 2)` 会把
                // 两个 `hi_int` 当指针传给 `hi_json_equal_value`，clang 报
                // 「incompatible integer to pointer conversion」——离根因两跳。
                // 文案与解释器 `eval.rs:4559` 的「Json.equal 需要两个 Json」同口径。
                for argument in args.iter().take(2) {
                    let argument_ty = self.value_ctype_opt(&argument.value);
                    if !argument_ty.as_deref().is_some_and(is_json_ctype) {
                        return Err("Json.equal 需要两个 Json".to_string());
                    }
                }
                self.used_native = true;
                format!("hi_json_equal_value({arg0}, {arg1})")
            }
            // `Json.Constants.Null`：JSON 的 null 是运行时分配的值节点，**不是**
            // 语言层 null（那是 `Literal::Null`，C 落成 0 就是静默错值）。
            // MIR 里它是零参内建调用（见 `lower::lower_member_value`），生成一次
            // 运行时分派即可。成员名在这里已折叠成小写首字母（见 `emit_call`）。
            ("Json", "constants.Null") => {
                self.used_native = true;
                "hi_json_null_value()".to_string()
            }
            // ---- Time / Duration：要内嵌时间库 ----
            // `Duration.of(days:hours:minutes:seconds:)`：命名实参在 `lower` 已按
            // 签名位置对齐（`align_args`），这里拿到的 `args` 就是那四个位置——
            // 缺省的由 `lower` 补成默认值表达式，所以按序取即可。
            ("Duration", "of") => {
                self.used_time = true;
                let days = if arg0.is_empty() { "0".to_string() } else { arg0.clone() };
                let hours = if arg1.is_empty() { "0".to_string() } else { arg1.clone() };
                let minutes = rendered.get(2).cloned().unwrap_or_else(|| "0".to_string());
                let seconds = rendered.get(3).cloned().unwrap_or_else(|| "0".to_string());
                format!("hi_duration_of({days}, {hours}, {minutes}, {seconds})")
            }
            // `Duration.parse(s)`：Ok 走毫秒载荷、Err 走错误文本，形状与 `hi_result`
            // 一致（`switch` 与打印都复用既有规则）。
            ("Duration", "parse") => {
                self.used_time = true;
                format!("hi_duration_parse({arg0})")
            }
            ("Time", "parse") | ("DateTime", "parse") => {
                self.used_time = true;
                format!("hi_time_parse({arg0})")
            }
            ("Time", "now") | ("DateTime", "now") => {
                self.used_time = true;
                let offset = if arg0.is_empty() { "0".to_string() } else { arg0.clone() };
                format!("hi_time_now({offset})")
            }
            ("Time", "duration") => {
                self.used_time = true;
                // 单位只能是字符串字面量（`"ms"` / `"s"` / `"m"` / `"h"` / `"d"`）。
                let unit = args
                    .first()
                    .and_then(|arg| match &arg.value {
                        Value::Literal(Literal::Text(text)) => Some(text.clone()),
                        _ => None,
                    })
                    .ok_or_else(|| "Time.duration 的单位必须是字符串字面量".to_string())?;
                // 单位 → 常量：`time::duration_unit_code` 已是权威映射，直接复用。
                let code = crate::time::duration_unit_code(&unit)
                    .ok_or_else(|| format!("Time.duration 不认识的单位 `{unit}`"))?;
                let amount = if arg1.is_empty() { "0".to_string() } else { arg1.clone() };
                format!("hi_time_duration({code}, {amount})")
            }
            ("Duration", "seconds") => {
                self.used_time = true;
                format!("((hi_duration)hi_time_unix_millis({arg0}))")
            }
            // 秒 → DateTime：运行时的 `hi_time_from_unix`（与 `Duration.seconds` 共用
            // 同一个「秒 → 毫秒」入口）。实参是浮点时先截成整数（旧路径同口径）。
            ("Time", "fromUnix") | ("DateTime", "fromUnix") => {
                self.used_time = true;
                let value = match args.first() {
                    Some(arg) if self.value_ctype(&arg.value)?.as_str() == "hi_float" => {
                        format!("(hi_int)({arg0})")
                    }
                    _ => arg0.clone(),
                };
                format!("hi_time_from_unix({value})")
            }
            // ---- Log ----
            // ---- Cell（0030 的共享单元）----
            ("Cell", "new") => format!("hi_cell_new({arg0})"),
            // ---- Iter ----
            // `Iter.repeat(v)` 不是真正的值表达式（无限源），只能被 `take` 消费——
            // 那个特例在方法分派里处理，这里给出独立求值时的形态（旧路径同形）。
            // `Iter.repeat(v)` 只有一个实参；无限源单独求值没有意义，
            // 数量取 0 只是占位（正常都会被 `take` 特例消费掉）。
            ("Iter", "repeat") => format!("hi_list_repeat({arg0}, 0)"),
            ("Log", "setLevel") => format!("hi_log_set_level_at({arg0}, {line})"),
            ("Log", "debug") | ("Log", "info") | ("Log", "warn") | ("Log", "error") => {
                let message = if arg0.is_empty() {
                    "\"\"".to_string()
                } else {
                    arg0.clone()
                };
                // 第二实参是结构化字段：`{"free": "2GiB"}`。
                //
                // 旧路径用**局部**数组 + 语句表达式，不用文件作用域 static——
                // 因为字段值是任意表达式（`Json.of(...)` 本身就是语句表达式），
                // 不能提到文件作用域去。
                let fields = args.get(1).and_then(|arg| match &arg.value {
                    Value::Map { entries, .. } => Some(entries.clone()),
                    _ => None,
                });
                match fields {
                    Some(entries) if !entries.is_empty() => {
                        let mut keys = Vec::new();
                        let mut values = Vec::new();
                        for (key, value) in &entries {
                            match key {
                                Value::Literal(Literal::Text(text)) => {
                                    keys.push(text.clone());
                                }
                                other => {
                                    return Err(format!(
                                        "Log 字段的键必须是字符串字面量，实际是 {other:?}"
                                    ))
                                }
                            }
                            values.push(self.emit_value(value)?);
                        }
                        self.temp_seq += 1;
                        let key_temp = format!("hi_t{}", self.temp_seq);
                        self.temp_seq += 1;
                        let value_temp = format!("hi_t{}", self.temp_seq);
                        let key_list = keys
                            .iter()
                            .map(|key| format!("\"{}\"", Self::escape_c(key)))
                            .collect::<Vec<_>>()
                            .join(", ");
                        let value_list = values.join(", ");
                        let count = keys.len();
                        format!(
                            "({{ const char *{key_temp}[] = {{ {key_list} }}; const char *{value_temp}[] = {{ {value_list} }}; hi_log_write(\"{name}\", {message}, {count}, {key_temp}, {value_temp}); }})"
                        )
                    }
                    _ => format!("hi_log_write(\"{name}\", {message}, 0, 0, 0)"),
                }
            }
            ("Log", "level") => "hi_log_level()".to_string(),
            _ => {
                return Err(format!(
                    "ir_to_c 尚未支持内建调用 `{owner}.{name}`"
                ))
            }
        };
        Ok(produced)
    }
    /// 识别 `xs.iter().chunk(n)` 形态：返回 (源表达式, 块大小表达式)。
    fn chunk_source<'a>(
        &self,
        value: &'a Value,
    ) -> Option<(&'a Value, &'a Value)> {
        let Value::Call {
            callee: Callee::Method(method),
            recv: Some(inner),
            args,
            ..
        } = value
        else {
            return None;
        };
        if method != "chunk" {
            return None;
        }
        let size = &args.first()?.value;
        // 内层必须是 `.iter()`（或直接是列表）——两种都接受。
        let source = match &**inner {
            Value::Call {
                callee: Callee::Method(inner_method),
                recv: Some(source),
                ..
            } if inner_method == "iter" => &**source,
            other => other,
        };
        Some((source, size))
    }

    /// `for block in xs.iter().chunk(n)` —— 步长循环 + 切片（旧路径同形）。
    fn emit_chunk_loop(
        &mut self,
        chunk: &(&Value, &Value),
        item_slot: &(crate::ir::SymbolId, String),
        body: &Block,
        mir: &Mir,
    ) -> Result<(), String> {
        let source_code = self.emit_value(chunk.0)?;
        let size_code = self.emit_value(chunk.1)?;
        self.temp_seq += 1;
        let source = format!("hi_t{}", self.temp_seq);
        self.line(format!("hi_ilist {source} = {source_code};"));
        self.temp_seq += 1;
        let index = format!("hi_t{}", self.temp_seq);
        self.line(format!(
            "for (hi_int {index} = 0; {index} < {source}.len; {index} += {size_code}) {{"
        ));
        self.indent += 1;
        self.temp_seq += 1;
        let count = format!("hi_t{}", self.temp_seq);
        self.line(format!(
            "hi_int {count} = ({source}.len - {index} < {size_code}) ? ({source}.len - {index}) : {size_code};"
        ));
        self.temp_seq += 1;
        let items = format!("hi_t{}", self.temp_seq);
        self.line(format!(
            "hi_int *{items} = hi_run_alloc(sizeof(hi_int) * {count});"
        ));
        self.line(format!(
            "for (hi_int j = 0; j < {count}; j++) {items}[j] = {source}.items[{index} + j];"
        ));
        let (slot, name) = item_slot;
        self.names.insert(slot.0, name.clone());
        self.slot_types.insert(slot.0, "hi_ilist".to_string());
        self.line(format!("hi_ilist {name} = {{ {count}, {items} }};"));
        self.line("{");
        self.indent += 1;
        self.emit_block(body, mir)?;
        self.indent -= 1;
        self.line("}");
        self.indent -= 1;
        self.line("}");
        Ok(())
    }
    /// 内建调用的返回 C 类型（`emit_builtin` 的配套表，补新内建时两处都要加）。
    ///
    /// **这张表与 `cbackend.rs::emit_static_method` 是两份**（那份是旧直译路径），
    /// 加 / 改内建时必须两边同时看：漏一边的表现是「新路径某个成员调用报未支持」，
    /// 或者更糟——签名对得上但返回类别写错（见 `builtin_return_for`）。
    fn builtin_return(owner: &str, name: &str) -> Option<&'static str> {
        // 与 `emit_call` 的内建分派同一口径：成员名先折叠成规范键。
        let folded = crate::overload::canonical_fn_name(name);
        let name = folded.as_str();
        match (owner, name) {
            ("Map", "from") => Some("hi_map"),
            ("Integer", "parse") => Some("hi_result"),
            ("Integer", "tryParse") => Some("hi_opt_int"),
            // Number 的同名成员：返回类别与 Integer 只差载荷（hi_fresult / hi_opt_float）。
            ("Number", "parse") => Some("hi_fresult"),
            ("Number", "tryParse") => Some("hi_opt_float"),
            ("Math", "abs") => Some("hi_int"),
            ("Math", "sign") | ("Math", "gcd") => Some("hi_int"),
            ("Math", "round") | ("Math", "floor") | ("Math", "ceil") | ("Math", "trunc") => {
                Some("hi_int")
            }
            ("Math", "sqrt") => Some("hi_fresult"),
            ("Math", "max") | ("Math", "min") => Some("hi_int"),
            ("Math", "clamp") | ("Math", "lcm") => Some("hi_int"),
            ("Math", "isqrt") => Some("hi_result"),
            ("Math", "factorial") => Some("hi_result"),
            ("Math", "binomial") => Some("hi_result"),
            ("Math", "powMod") => Some("hi_result"),
            ("Math", "isPrime") => Some("int"),
            ("Math", "primes") => Some("hi_ilist"),
            ("Math", "pow") => Some("hi_float"),
            // ---- Bytes ----
            ("Bytes", "fromHex") | ("Bytes", "fromBase64") | ("Bytes", "fromList") => {
                Some("hi_bytes_result")
            }
            // ---- Fs ----
            ("Fs", "read") => Some("hi_str_result"),
            ("Fs", "readBytes") => Some("hi_bytes_result"),
            ("Fs", "write") | ("Fs", "writeBytes") | ("Fs", "append") | ("Fs", "remove") | ("Fs", "mkdir") => {
                Some("hi_result")
            }
            ("Fs", "exists") | ("Fs", "isFile") | ("Fs", "isDirectory") => Some("int"),
            ("Fs", "list") => Some("hi_slist_result"),
            ("Fs", "join") | ("Fs", "basename") | ("Fs", "dirname") | ("Fs", "extension") => {
                Some("const char*")
            }
            ("Fs", "currentDirectory") => Some("const char*"),
            // ---- Process ----
            ("Process", "get") => Some("hi_opt_str"),
            ("Process", "platform") | ("Process", "architecture") => Some("const char*"),
            // ---- Url ----
            // `Url.parse` / `Url.join` 都是 `Result<Url, NetError>`：与其余 Result
            // 一样是「一个 is_err + 一个载荷」，但**载荷本身是不透明句柄**
            // （`hi_url *`），错误侧是 `hi_net_error *`。见 cbackend_native.c 的
            // 「Url」一节：`Option` 字段在那里按「指针是否为 NULL」编码。
            ("Url", "parse") | ("Url", "join") => Some("hi_url_result"),
            // ---- Regex / Json ----
            ("Regex", "compile") => Some("hi_regex_result"),
            ("Json", "parse") => Some("hi_json_result"),
            ("Json", "stringify") => Some("hi_str_result"),
            // `Json.serialize`：`Result<String, JsonError>`。与 `stringify` 的
            // `Result<String, String>` 不是同一种聚合（Err 侧带 path / position）。
            ("Json", "serialize") => Some("hi_json_str_result"),
            // `Json.Constants.Null` 是 Json 句柄（零参内建调用，见 `emit_builtin`）。
            ("Json", "constants.Null") => Some("hi_json*"),
            // `Json.of(v)` 造出来的也是 Json 句柄。
            ("Json", "of") => Some("hi_json*"),
            // `Json.equal` 返回语言层 Boolean（C 的 int）。与文档
            // `-> Boolean` 一致，也决定打印走 `hi_print_bool`。
            ("Json", "equal") => Some("int"),
            // ---- Log ----
            ("Cell", "new") => Some("hi_cell *"),
            ("Iter", "repeat") => Some("hi_ilist"),
            ("Log", "setLevel") => Some("void"),
            ("Log", "level") => Some("const char*"),
            // ---- Time ----
            ("Time", "parse") | ("DateTime", "parse") => Some("hi_dt_result"),
            ("Time", "now") | ("DateTime", "now") => Some("hi_datetime"),
            ("Time", "fromUnix") | ("DateTime", "fromUnix") => Some("hi_datetime"),
            ("Duration", "seconds") | ("Time", "duration") => Some("hi_duration"),
            // `Duration.of(...)` 与 `Duration.seconds(n)` 同形。
            ("Duration", "of") => Some("hi_duration"),
            // `Duration.parse` 是 `Result<Duration, TimeError>`：与 `DateTime.parse`
            // 同一聚合形状（`hi_dt_result`），Ok 载荷是 `hi_duration`（标量毫秒）。
            // `Duration.parse` 的运行时是 `hi_duration_parse`，返回的是 **`hi_result`**
            // （Ok 载荷是 `hi_duration` = `long long`，正好是 `hi_result.value` 的
            // `hi_int`）；`hi_dt_result` 的 Ok 字段是 `hi_datetime` 结构体，装不下。
            ("Duration", "parse") => Some("hi_result"),
            _ => None,
        }
    }

    /// 内建调用的返回 C 类型，**把「返回类别跟实参走」的那几项算进去**。
    ///
    /// `docs/stdlib/core/math.md` 里 `abs` / `min` / `max` / `clamp` 的签名是
    /// `T -> T`（入参 Integer 就返 Integer，Number 就返 Number）。静态表只能写一个，
    /// 而 `hi_int` 是**错的那一个**：`Math.max(9, 3.5)` 若声明成 `hi_int`，
    /// 三元表达式里的 3.5 被截成 3，打印出 `9` 而不是 `9.0` ——
    /// 能编译、不报错、值错（比「明确报不支持」严重一档）。
    fn builtin_return_for(
        &self,
        owner: &str,
        name: &str,
        args: &[crate::ir::Arg],
    ) -> Option<String> {
        let base = Self::builtin_return(owner, name)?;
        let folded = crate::overload::canonical_fn_name(name);
        if owner == "Math"
            && matches!(folded.as_str(), "abs" | "max" | "min" | "clamp")
            && args.iter().any(|arg| self.value_is_float(&arg.value))
        {
            return Some("hi_float".to_string());
        }
        Some(base.to_string())
    }

    /// `??` 左侧**可选值**的 C 聚合类型（`hi_opt_int` / `hi_opt_str`）。
    ///
    /// 返回 `None` = 左值不是可选值，`??` 退化成「非空值直接取左」
    /// （与 `cbackend` 的「其余情况：非空值直接取左」同一结论，产物也同形）。
    ///
    /// 以前这里对「非内建调用」一律兜 `hi_opt_int`：`fn f() -> String?` 之后
    /// `f() ?? "none"` 的临时量被声明成 `hi_opt_int`，C 侧报
    /// 「incompatible pointer to integer conversion」——报错位置离根因两跳。
    /// 类型从 `value_ctype_opt` 取，**查不到不兜默认值**。
    fn option_ctype(&self, value: &Value) -> Option<String> {
        let ty = self.value_ctype_opt(value)?;
        if Self::optional_payload(&ty).is_some() {
            Some(ty)
        } else {
            // 其余类型都不是可选聚合：调用方按「非空值直接取左」处理。
            None
        }
    }

    /// 一个值**在语言层**是不是可空值；是的话，它的 C 聚合类型是什么。
    ///
    /// 这个函数与 `value_ctype_opt` 的分工必须分清，本文件最容易混的就是这一处：
    ///
    /// | 问的是 | 答 | 例子 |
    /// |---|---|---|
    /// | `value_ctype_opt` | 这个值**求值出来**是什么 C 类型（发射形态） | `m.get(k)` → `hi_int` |
    /// | 本函数 | 这个值**在语言层**是不是 `T?`（语义形态） | `m.get(k)` → `hi_opt_int` |
    ///
    /// **两者不等的地方正是可空信息丢失的地方。** `Map.get` 的 C 表达式是**裸载荷**
    /// ——`map_method_code` 的 `get` 分支把 `hi_map_try_get_ptr` 的命中标志**丢弃**，
    /// 只留下 `unbox_value` 拆出来的载荷（`hi_val_int_of` 一类）。而它在语言层是
    /// `V?`。只按 `value_ctype_opt` 判「源是不是可选值」，就会把可空来源当成裸值：
    /// `var a = m.get(key: "zzz")` 声明成 `hi_int a`，`a ?? 9` 于是「左值不是可选值」，
    /// 右值被整个丢掉——解释器 `null` / `9`，C 侧 `0` / `0`（复现见 task-116）。
    ///
    /// 判据只有两条，**第二条不能并进第一条**（并进去就是把「发射形态」当「语义形态」）：
    ///
    /// 1. 值的求值结果已经是可选聚合（`hi_opt_*`）→ 就是它；
    /// 2. `Map.get` 且 V 是标量 → 对应的可选聚合（V 是记录 / Json 时没有可选表示，
    ///    返回 `None`，调用方按原有路径处理——那种形态的可空表示还没做）。
    fn value_optional_ctype(&self, value: &Value) -> Option<String> {
        if let Some(ty) = self.value_ctype_opt(value) {
            if Self::optional_payload(&ty).is_some() {
                return Some(ty);
            }
        }
        let Value::Call {
            callee: Callee::Method(method),
            recv: Some(receiver),
            ..
        } = value
        else {
            return None;
        };
        if !crate::overload::same_fn_name(method, "get") {
            return None;
        }
        if self.value_ctype_opt(receiver).as_deref() != Some("hi_map") {
            return None;
        }
        match self.map_value_of(receiver)?.as_str() {
            "hi_int" => Some("hi_opt_int".to_string()),
            "const char*" => Some("hi_opt_str".to_string()),
            "hi_float" => Some("hi_opt_float".to_string()),
            "int" => Some("hi_opt_bool".to_string()),
            // n10：V 本身是 Map<Text, 叶子> 时，.get() 的语言层结果是 Map?（载荷 Map
            // 的 V 是那个叶子）。键形如 `hi_map#hi_int`；只认受支持的叶子集合，
            // 与 `is_supported_nullable_map` 同一份。
            key => {
                if let ValueKey::Map(inner) = ValueKey::parse(key) {
                    if let ValueKey::Scalar(leaf) = &*inner {
                        let bare: String = leaf.chars().filter(|c| !c.is_whitespace()).collect();
                        if matches!(bare.as_str(), "hi_int" | "constchar*" | "int") {
                            return Some("hi_opt_map".to_string());
                        }
                    }
                }
                None
            }
            // 记录 / Json 的 V 还没有可选聚合表示：明确落 None，不猜一个 hi_opt_int。
        }
    }

    /// n10：这个表达式在语言层的类型是不是 `Map<Text, V>?`（含 `Map<Text, Map<…>>.get`
    /// 那种「发射形态是裸载荷 hi_map、语义却是可选 Map」的形态）。
    fn expr_is_optional_map(&self, value: &Value) -> bool {
        self.value_ctype_opt(value).as_deref() == Some("hi_opt_map")
            || self.value_optional_ctype(value).as_deref() == Some("hi_opt_map")
    }

    /// n10：把一个「可选 Map 语义」的表达式求成 `hi_opt_map` 聚合。
    /// 槽 / 字段 / 可空值本身已是聚合 → 直接 `emit_value`；`Map.get` 的裸载荷
    /// 形态 → 走 `emit_option_value` 重新构造「命中标志 + 载荷」。
    fn emit_optional_map_operand(&mut self, value: &Value) -> Result<String, String> {
        if self.value_ctype_opt(value).as_deref() == Some("hi_opt_map") {
            self.emit_value(value)
        } else {
            self.emit_option_value(value, "hi_opt_map")
        }
    }

    /// 一个值的 C 类型（能判定时）。**类型推断的唯一入口**。
    ///
    /// `infer_value_ctype` / `value_is_text` / `option_ctype` 都从这里取，
    /// 不再各写一套（同一文件里同一类函数分散成几份，就是
    /// `docs/audit-match-fallbacks.md` §2.1 那批缺陷的温床）。
    ///
    /// 返回 `None` 表示**形态里没有可推断的信息**。调用方不许把它兜成默认值：
    /// 需要类型又拿不到时应当报错——猜 `hi_int` 的代价是静默生成错码
    /// （`ir_to_llvm` 的 `undecided_type()` 是同一口径）。
    fn value_ctype_opt(&self, value: &Value) -> Option<String> {
        match value {
            Value::Literal(Literal::Int(_)) => Some("hi_int".to_string()),
            Value::Literal(Literal::Text(_)) => Some("const char*".to_string()),
            // 字节串字面量（ADR 0044 D2）：C 表示是 `hi_bytes` 聚合
            Value::Literal(Literal::Bytes(_)) => Some("hi_bytes".to_string()),
            Value::Literal(Literal::Float(_)) => Some("hi_float".to_string()),
            Value::Literal(Literal::Bool(_)) => Some("int".to_string()),
            // `null` 在 C 侧没有表示（两个原生后端都还不支持），所以是「不知道」。
            Value::Literal(Literal::Null) => None,
            // `self` 的 C 类型：方法体里它恒为**当前方法所属类的布局**
            // （`hi_cls_<声明类>`）。这个推导与 `emit_class_method` 的 self 形参
            // 同源，所以 `super.m()` 把 self 当第一个实参传出去时类型必然对得上。
            Value::SelfValue => self.current_self_ctype.clone(),
            // 读槽 / 下标 / 解引用：按登记表与容器元素类型查。
            Value::Load(place) | Value::Index(place) => self.place_ctype(place),
            // 字段读取：按基座的记录 / 类布局查（Boolean 字段是 int）。
            Value::Field(place) => self.field_ctype(place),
            Value::Call { callee, recv, args, .. } => match callee {
                // 用户函数调用：查登记表的返回类型。
                //
                // 缺这一支的后果是类型退化成 `hi_int`：`fn mk(...) -> Pair` 之后
                // `let p = mk(3)` 会声明成 `hi_int p = mk(3);`；`-> Boolean` 的函数
                // 返回值则印成 1 / 0（0034 §6.1 第五例）。
                // 内建 net 记录的构造（`Header()` 等）：下降阶段把它们降成普通
                // `Callee::Function`（它们不在 `lower::type_names` 里），
                // 于是 `function_return` 查不到、答 `hi_int`——
                // `let h = Header()` 会声明成 `hi_int h = (Header){…}`，clang 报
                // `initializing 'hi_int' with an expression of incompatible type 'Header'`。
                //
                // 布局由 `emit_value` 按需合成（见 `synthesize_net_record`），
                // 判型这一步只查表：**输入是构造调用、表里有那个布局**，就返回它。
                Callee::Function { name, .. } => {
                    // **不能依赖「布局已合成」**：判型常常发生在 `emit_value` 之前
                    // （`let h = Header().with(…)` 要先算 `h` 的 C 类型，再 emit 初值）。
                    // 那时 `record_layouts` 里还没有 `Header`，`filter` 会把它滤掉，
                    // 于是整条链判型失败——实测 `p5` 报
                    // 「无法判断该值的 C 类型：Call { callee: Function { name: "Header" } }」。
                    //
                    // 判据改成**静态事实**：`Header` / `HeaderEntry` 是纯记录形状
                    // （见 `synthesize_net_record`），布局**一定**会在 emit 时合成。
                    // 其余内建记录（Url / NetError / Request …）走各自的不透明句柄，
                    // 不在这里冒充记录。
                    if let Some(c_name) = net_c_type(name) {
                        return Some(c_name.to_string());
                    }
                    if name == "NetError" && !self.functions.contains(name) {
                        return Some("hi_net_error *".to_string());
                    }
                    self.function_return(name)
                }
                // 内建调用（`void` 没有值，按「不知道」处理）。
                Callee::Builtin { owner, name } => self
                    .builtin_return_for(owner, name, args)
                    .filter(|ty| ty != "void"),
                // 方法调用：接收者类型先查出来，再查方法的返回类型。
                //
                // 类 / 记录 extend 上的方法**查已规划的方法表**（`class_methods`），
                // 只有标准库 / 内建方法才落 `method_return` 的手写表。
                // 以前这里只查 `method_return`，于是 `b.get()`（用户类方法）返回 `None`，
                // 落在二元运算里就报「无法判断该值的 C 类型」——类方法明明已经在
                // `emit_value` 与打印两条路径上支持了，只在这里漏了一种查法。
                Callee::Method(name) => {
                    let inner_ty = self.value_ctype_opt(recv.as_deref()?)?;
                    // Map 的方法返回什么**依赖 V**（get / values / entries），
                    // 静态表 `method_return` 给不出，先走 `map_method_return`。
                    if inner_ty == "hi_map" {
                        if let Some(ret) = self.map_method_return(name, recv.as_deref()?) {
                            return Some(ret);
                        }
                    }
                    match self.class_method_ret(&inner_ty, name) {
                        Some(ret) => Some(ret),
                        None => Self::method_return(&inner_ty, name).map(|ty| ty.to_string()),
                    }
                }
                // 构造调用：类是 `hi_cls_<Name>`，记录是记录名。
                Callee::Construct(name) => {
                    let class_name = format!("hi_cls_{name}");
                    if self
                        .class_layouts
                        .iter()
                        .any(|(layout, _)| *layout == class_name)
                    {
                        Some(class_name)
                    } else {
                        Some(name.clone())
                    }
                }
                // 闭包调用：查闭包登记的形状（`closure_shapes` 与原型 / 定义同源）。
                //
                // 原来这里一律 `hi_int`（理由是「IR 里的 ret 是 Unknown」）——那对
                // `x => x * 2` 成立，但闭包也可以是**有标注返回类型的普通函数**的
                // 包装（`let f = greet`，`fn greet(...) -> Text`），此时 ret 是确定的
                // Text / Boolean：继续按整数印就会生成 `hi_print_int(<const char*>)`，
                // 那个产物编译不过，而报错指向运行时函数，离根因两跳。
                //
                // void 调用没有值（与内建调用的 `.filter(ty != "void")` 同一口径）：
                // 返回 None，让调用方按「推不出来」处理，而不是拿一个 void 当值用。
                Callee::Closure { id, .. } => match self.closure_shapes.get(&id.0) {
                    Some((ret, _)) if ret == "void" => None,
                    Some((ret, _)) => Some(ret.clone()),
                    None => Some("hi_int".to_string()),
                },
            },
            // 二元运算：比较 / 逻辑 → int；`??` → 左值载荷类型；文本 `+` → 文本拼接；
            // 其余算术 → 任一边浮点则 hi_float。
            Value::Binary { op, left, right, .. } => {
                if Self::op_yields_bool(*op) {
                    return Some("int".to_string());
                }
                // 值槽参与算术的结果仍是**带标签的值槽**（见 emit_value 的
                // hi_val_*_slots 分支）：整数和 + 1 必须还是整数，不能落成浮点。
                if matches!(
                    op,
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
                ) && (self.value_ctype_opt(left).as_deref() == Some("hi_val")
                    || self.value_ctype_opt(right).as_deref() == Some("hi_val"))
                {
                    return Some("hi_val".to_string());
                }
                if *op == BinOp::Coalesce {
                    return match self.option_ctype(left).as_deref() {
                        // 与 `cbackend.rs` 的 `expr_ctype` 的 `??` 分支同一张表。
                        Some("hi_opt_int") => Some(
                            if matches!(self.value_ctype_opt(right), Some(ty) if ty == "hi_float")
                            {
                                "hi_float"
                            } else {
                                "hi_int"
                            }
                            .to_string(),
                        ),
                        Some("hi_opt_str") => Some("const char*".to_string()),
                        Some("hi_opt_float") => Some("hi_float".to_string()),
                        // Boolean 的载荷在 C 里是 int。
                        Some("hi_opt_bool") => Some("int".to_string()),
                        // 值槽载荷（hi_vlist 的 get）：回退值装箱后仍是带标签的值。
                        Some("hi_opt_val") => Some("hi_val".to_string()),
                        // n01：可空标量列表的 `??` 结果是它的载荷列表。
                        Some("hi_opt_ilist") => Some("hi_ilist".to_string()),
                        Some("hi_opt_slist") => Some("hi_slist".to_string()),
                        // Bytes? 的 `??` 结果是载荷 Bytes。
                        Some("hi_opt_bytes") => Some("hi_bytes".to_string()),
                        // n08：可空 Map 的 `??` 结果是它的载荷 Map。
                        Some("hi_opt_map") => Some("hi_map".to_string()),
                        // 三个 net 记录字段的新可空聚合：`??` 的结果是载荷类型。
                        Some("hi_opt_url") => Some("hi_url *".to_string()),
                        Some("hi_opt_header") => Some("hi_net_Header".to_string()),
                        Some("hi_opt_tls") => Some("hi_net_Tls".to_string()),
                        Some("hi_opt_duration") => Some("hi_duration".to_string()),
                        // 左值不是可选值：`??` 的结果就是左值本身。
                        None => self.value_ctype_opt(left),
                        Some(_) => None,
                    };
                }
                if *op == BinOp::Add {
                    // 文本相加是**字符串拼接**（旧路径 `expr_ctype` 同一结论；
                    // 生成形态见 `emit_value` 的 `text_concat`）。
                    let left_text = self.value_is_text(left).ok()?;
                    let right_text = self.value_is_text(right).ok()?;
                    if left_text || right_text {
                        return Some("const char*".to_string());
                    }
                }
                match op {
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div => {
                        let float = self.value_is_float(left) || self.value_is_float(right);
                        Some(if float { "hi_float" } else { "hi_int" }.to_string())
                    }
                    // 取模 / 幂运算的结果恒为整数（与生成侧同口径）。
                    BinOp::Mod | BinOp::Pow => Some("hi_int".to_string()),
                    // 区间在 C 侧没有独立的**值**表示（只作为 `for` 的迭代源展开）。
                    BinOp::Range | BinOp::RangeExclusive => None,
                    _ => None,
                }
            }
            // 一元运算：`not` 恒为语言层 Boolean（C 类型 int），其余沿用操作数类型。
            Value::Unary { op: UnOp::Not, .. } => Some("int".to_string()),
            Value::Unary { operand, .. } => self.value_ctype_opt(operand),
            Value::List { items, .. } => self.list_ctype(items),
            Value::Map { .. } => Some("hi_map".to_string()),
            // union 变体在 C 里是枚举常量（`enum { Attack = 0, … }` 的成员）。
            Value::VariantValue(_) => Some("hi_int".to_string()),
            // 元组在 C 侧还没有对应的**值**类型。
            Value::Tuple { .. } => None,
            // 闭包值：无捕获时就是函数名（不是可存放的值）；捕获模块里是
            // `hi_closure` 结构体，可以作初值 / 赋值的类型依据。
            Value::Closure { .. } => {
                if self.capturing_closures {
                    Some("hi_closure".to_string())
                } else {
                    None
                }
            }
            // 表达式位置的 if：两臂同类型时取那一臂（旧路径按 else 臂算）。
            Value::If {
                then_value,
                else_value,
                ..
            } => self
                .value_ctype_opt(else_value)
                .or_else(|| self.value_ctype_opt(then_value)),
            // 表达式位置的 switch：取第一个能确定的分支值（各分支在语言层必须同类型）。
            // 块形态的分支按块尾值算；全都没有值时才说「不知道」。
            Value::Match { arms, .. } => arms.iter().find_map(|arm| match &arm.body {
                crate::ir::MatchBody::Value(value) => self.value_ctype_opt(value),
                crate::ir::MatchBody::Block(block) => block
                    .tail
                    .as_ref()
                    .and_then(|value| self.value_ctype_opt(value)),
            }),
            Value::Quote { .. } => Some("const char*".to_string()),
            Value::Interpolate { .. } => Some("const char*".to_string()),
            // comptime / 前置语句（then 展开）：类型由块尾值决定。
            Value::Comptime { value: inner, .. } => self.value_ctype_opt(inner),
            Value::Sequence { value: inner, .. } => self.value_ctype_opt(inner),
            // 赋值表达式的值 = **写进去的值**，所以类型就是目标位置的类型。
            Value::Assign { target, .. } => self.place_ctype(target),
        }
    }

    /// 一个 `Place`（读位置的 C 类型）。
    ///
    /// 槽查登记表；字段查布局；下标按**容器元素宽度**映射
    /// （`hi_ilist` 存 `hi_int`、`hi_slist` 存 `const char*`）。
    /// 值槽列表 / 记录列表的元素宽度取决于元素类型，这里不猜。
    /// 打印器要用的 C 类型——**类型分派的桥**（`emit_print` 兜底分支用）。
    ///
    /// `value_ctype_opt` 不能直接拿来选打印器：它对**文本列表**给的是 `hi_ilist`
    /// （只为接住 MIR 缺声明的情形，见 `list_ctype` 的注释），而 `emit_list` 实际
    /// 产出的是 `hi_slist`。所以列表走 `list_kind`，只有当**生成与打印用同一份
    /// 判据**时打印器才不会挑错。
    ///
    /// 表达式 `if` 递归到两臂：值位置 if 的结果类型就是臂的类型（语言层要求两臂同型，
    /// 与 `emit_if_value` 取 else 臂同一口径）。
    fn print_ctype(&self, value: &Value) -> Option<String> {
        if let Value::List { items, .. } = value {
            return Some(
                match self.list_kind(items) {
                    ListKind::Ints => "hi_ilist",
                    ListKind::Texts => "hi_slist",
                    ListKind::Values(_) => "hi_vlist",
                    // 记录 / 映射 / Json 三种元素共用 hi_rlist（void **）：
                    // 元素是什么只有 rlist_elements 那张登记表知道。
                    ListKind::Records
                    | ListKind::Maps
                    | ListKind::Jsons
                    | ListKind::Lists => "hi_rlist",
                    ListKind::Entries => "hi_entries",
                }
                .to_string(),
            );
        }
        if let Value::If {
            then_value,
            else_value,
            ..
        } = value
        {
            return self
                .print_ctype(else_value)
                .or_else(|| self.print_ctype(then_value));
        }
        self.value_ctype_opt(value)
    }

    /// 列表字面量的 C 类型：默认 `hi_ilist`，两种形态例外——
    /// `[MapEntry(…), …]` 是 `hi_entries`（并行键值数组），元素是
    /// Number / Boolean 的是 `hi_vlist`（带标签的值槽列表，见 runtime）。
    ///
    /// 其余（含 Text）保持原来的 `hi_ilist`：声明类型 `List<Text>` 由 MIR 给出
    /// `hi_slist`，这里的推断只用来接住「MIR 说是 hi_int」的兜底情形，
    /// 动它会改变既有产物的形状。
    /// 列表字面量的 C 表示形态——**`emit_list` 与打印分派共用的唯一判据**。
    ///
    /// 顺序就是判据的优先级（条目 → 值槽 → 文本 → 记录 → 整数），与 `emit_list`
    /// 各分支的产物一一对应。以前 `emit_list` 自己按四条 `if` 判断，打印侧又按
    /// AST 形状另推一次，于是 `print([...])` 内联时根本没有分支可走
    /// （`print` 的形状分派只认 `Load(槽)`）——变量能打、内联报「尚未支持打印该表达式」。
    fn list_kind(&self, init: &crate::ir::ListInit) -> ListKind {
        let crate::ir::ListInit::Items(items) = init else {
            // 定长 / 分段 / 空槽：`emit_list` 一律产出 `hi_ilist`。
            return ListKind::Ints;
        };
        if items.is_empty() {
            return ListKind::Ints;
        }
        // `[MapEntry(…), …]`：按构造器名判，与 `emit_entry_list` 同一判据。
        if items.iter().all(|item| {
            matches!(
                item,
                Value::Call { callee: Callee::Function { name, .. }, .. }
                    if crate::overload::same_fn_name(name, "MapEntry")
            )
        }) {
            return ListKind::Entries;
        }
        // Number / Boolean 的元素只能进带标签的值槽列表（`hi_vlist`）；别的类别
        // （Int / Text / Record / Json）继续往下判。
        if let Some(ty) = self.value_ctype_opt(&items[0]) {
            if let Ok(kind) = self.map_value_kind_of_ctype(&ty) {
                if matches!(kind, MapValueKind::Num | MapValueKind::Bool) {
                    return ListKind::Values(ty);
                }
            }
        }
        if items
            .iter()
            .all(|item| self.value_ctype_opt(item).as_deref() == Some("const char*"))
        {
            return ListKind::Texts;
        }
        // 映射元素的列表（`[{ "a": 1 }, …]`）：`hi_map` 是个聚合，塞不进
        // `hi_int` 也塞不进 `const char*`——以前落到整数那一支，被
        // 「还没有 hi_int 之外的运行期列表表示」明确拒绝。
        //
        // 判据与 `emit_list` 的 Maps 分支**同一句**（都是 `value_ctype_opt`），
        // 所以「发什么」与「怎么打印」不会各认一套。
        if items
            .iter()
            .all(|item| self.value_ctype_opt(item).as_deref() == Some("hi_map"))
        {
            return ListKind::Maps;
        }
        // 元素是**另一个列表容器**的列表（`[[1, 2], [3]]`）：容器本身是聚合
        // （`hi_ilist` 是 `{ len, items }`），塞不进 `hi_int` 也塞不进
        // `const char*`——所以同样落到 `hi_rlist` 的「一串装箱指针」上。
        //
        // 判据是 `value_ctype_opt` + `is_list_container`，且要求**所有元素是同一种
        // 容器**：混合容器的字面量（`[[1], ["a"]]`）在语言层就是「元素类型不一致」，
        // 后端只给第一部分元素判一个容器会静默按错的打印器印后半段。
        if let Some(first_ty) = self.value_ctype_opt(&items[0]) {
            if is_list_container(&first_ty)
                && items
                    .iter()
                    .all(|item| self.value_ctype_opt(item).as_deref() == Some(first_ty.as_str()))
            {
                return ListKind::Lists;
            }
        }
        // Json 句柄的列表（`[Json.of(1), …]`）：句柄是 `hi_json *`，同样是
        // 指针而非整数。放在记录判据之前：Json 不是记录布局，两边不会抢。
        if items
            .iter()
            .all(|item| self.value_ctype_opt(item).is_some_and(|ty| is_json_ctype(&ty)))
        {
            return ListKind::Jsons;
        }
        if items.iter().all(|item| {
            self.value_ctype_opt(item)
                .map(|ty| {
                    self.record_layouts.iter().any(|(name, _)| *name == ty)
                        || self.class_layouts.iter().any(|(name, _)| *name == ty)
                })
                .unwrap_or(false)
        }) {
            return ListKind::Records;
        }
        ListKind::Ints
    }

    fn list_ctype(&self, items: &crate::ir::ListInit) -> Option<String> {
        let crate::ir::ListInit::Items(items) = items else {
            return Some("hi_ilist".to_string());
        };
        let Some(first) = items.first() else {
            return Some("hi_ilist".to_string());
        };
        // `[MapEntry(…)]`：按构造器名判，与 `emit_list` 同一判据。
        if matches!(
            first,
            Value::Call { callee: Callee::Function { name, .. }, .. }
                if crate::overload::same_fn_name(name, "MapEntry")
        ) {
            return Some("hi_entries".to_string());
        }
        // 映射元素（`[{ "a": 1 }]`）：`hi_map` 是聚合，**不是**这里的
        // `map_value_kind_of_ctype` 能认的「V 类别」——那个函数答的是
        // 「Map 的值类型有哪些」，而 `hi_map` 是容器本身。所以先单独拦。
        if self.value_ctype_opt(first).as_deref() == Some("hi_map") {
            return Some("hi_rlist".to_string());
        }
        // 元素是**另一个列表容器**（`[[1, 2], [3]]`）：容器本身是聚合，同样落 `hi_rlist`。
        // 判据与 `list_kind` 的 Lists 分支同源（`value_ctype_opt` + `is_list_container`）。
        if self
            .value_ctype_opt(first)
            .is_some_and(|ty| is_list_container(&ty))
        {
            return Some("hi_rlist".to_string());
        }
        match self
            .value_ctype_opt(first)
            .and_then(|ty| self.map_value_kind_of_ctype(&ty).ok())
        {
            Some(MapValueKind::Num) | Some(MapValueKind::Bool) => {
                Some("hi_vlist".to_string())
            }
            // 记录 / 类 / Map / Json 元素的列表 → `hi_rlist`（`void **`）。
            //
            // 四种元素共用同一个运行期表示是刻意的（见 `ListKind` 的说明）：
            // `hi_rlist` 的布局本来就只说「一串指针」，元素是什么由 `rlist_elements`
            // 那张登记表决定。判据取自共享表 `map_value_kind_of_ctype`，与 `param_ctype`
            // 的 `List<记录>` 分支是同一条判决，不在这里另认一遍类型名。
            Some(MapValueKind::Record | MapValueKind::Json) => Some("hi_rlist".to_string()),
            // 文本字面量列表在 C 里是**稀疏列表** `hi_slist`（`{ len, const char** }`），
            // `emit_list` 按 `ListKind::Texts` 发的就是 `hi_slist_from`。
            // 这里以前漏了这一臂，于是同一个字面量在「生成」与「判型」两处各说一套：
            // `for x in ["a", "b"]` 的接收者被判成 `hi_ilist`、实际值是 `hi_slist`，
            // clang 报 incompatible type —— 那是「C 侧生成错类型」的根因。
            Some(MapValueKind::Text) => Some("hi_slist".to_string()),
            _ => Some("hi_ilist".to_string()),
        }
    }

    /// 一个 `Place`（读位置）的 C 类型；说不清就 `None`。
    ///
    /// **两级查**（顺序不能反）：
    ///
    /// 1. `slot_types`——本生成器**发射时登记**的 C 类型。它是精确表示（`hi_vlist` /
    ///    `hi_entries` / 记录名 / 类名），而且带着「当前值语义」这一层信息，优先。
    /// 2. `slot_mir_types`——MIR 静态类型的快照（`Mir::all_slot_types`，含形参与
    ///    模块级变量），只在第 1 级缺席时用，且**必须经 `slot_mir_ctype` 转换**。
    ///
    /// 为什么需要第 2 级：C 侧的判决（`value_is_text` / `option_print_ctype` /
    /// `value_ctype`）发生在 `emit_value` **之前**，而临时槽的类型要到发射时才
    /// 登记。今天 `print(f().x + 1)` 就是撞在这条缝上——读路径把 `f()` 落进
    /// `Sequence.prelude` 的临时槽，判决问「`f().x` 是不是文本」时 prelude 还没发，
    /// 第 1 级查不到，第 2 级（MIR 里明明是 `R`）以前根本没有，于是报
    /// 「无法判断该值的 C 类型」，而 LLVM 腿按自己的发射期登记表正常通过。
    ///
    /// 回落到 MIR 表**不会**重演 `strictness` 那次「形参查不到」的洞：`slot_mir_types`
    /// 是 `Mir::all_slot_types()` 的快照，形参与模块级变量都在里面（`Mir::slot_types`
    /// 才不含它们）。也不会把「不知道」伪装成整数：`all_slot_types` 的 `add` 跳过
    /// `Ty::Unknown`，快照里没有 Unknown 条目。
    ///
    /// `Field` / `Index` / `Deref` 都递归回这里，所以槽这一级补上，
    /// `f().x` 与 `mk().i.y` 两条链自动通，不必各自再补一遍。
    fn place_ctype(&self, place: &Place) -> Option<String> {
        match place {
            Place::Slot(slot) => self
                .slot_types
                .get(&slot.0)
                .cloned()
                .or_else(|| self.slot_mir_types.get(&slot.0).map(|ty| self.slot_mir_ctype(ty))),
            Place::Field(..) => self.field_ctype(place),
            Place::Index(base, _) => self.index_element_ctype(base),
            Place::Deref(value) => self.value_ctype_opt(value),
        }
    }

    /// MIR 静态类型 → 槽的 C 类型（`place_ctype` 的回落一级）。
    ///
    /// **不能直接用 `param_ctype`**：它对 `Ty::Named` 一律落 `hi_int`（那是 union
    /// 别名的正确形态），而 `?` 的临时槽在 MIR 里正是 `Ty::Named("Result")`
    /// （`lower_try` 写的）。判据与 `sequence_decl_ctype` 的头一条同口径，
    /// 两处必须一致——否则 `?` 的槽在「还没发射」的窗口里会被当成整数。
    fn slot_mir_ctype(&self, ty: &crate::ir::Ty) -> String {
        if matches!(ty, crate::ir::Ty::Result(..))
            || matches!(ty, crate::ir::Ty::Named(name) if name == "Result")
        {
            return "hi_result".to_string();
        }
        self.param_ctype(ty.clone())
    }

    /// 列表下标读出来的元素 C 类型。
    ///
    /// 三种列表的元素宽度不同：`hi_ilist` → `hi_int`、`hi_slist` → `const char*`、
    /// `hi_rlist` → 声明处记下的那个记录 / 类（元素指针已解引用，所以是**记录值**）。
    /// `hi_rlist` 的元素类型只有声明处知道（`rlist_elements`），非槽基座查不到时
    /// 返回 `None`——由调用方报「不知道」，不许兜成 `hi_int`。
    fn index_element_ctype(&self, base: &Place) -> Option<String> {
        match self.place_ctype(base)?.as_str() {
            "hi_ilist" => Some("hi_int".to_string()),
            "hi_slist" => Some("const char*".to_string()),
            // `b[i]`：字节值 0..255，语言层是 Integer（ADR 0044 D1）。
            "hi_bytes" => Some("hi_int".to_string()),
            // 记录 / Map / Json 三种元素共用 `hi_rlist`（`void**`），元素类型分两张表：
            // 记录名在 `rlist_elements`，Map / Json 在 `rlist_printers_keys`
            // （键：`hi_map#<V>` / `hi_json*`）。
            //
            // 这里返回的是**元素的 C 值类型**（记录名 / `hi_map` / `hi_json*`），
            // 而「怎么从 `void**` 里取出它」三种不一样，交给 `emit_place` 判：
            // 记录与 Map 装箱了要解引用，Json 不装箱、句柄就是元素本身。
            "hi_rlist" => match base {
                Place::Slot(slot) => self.rlist_elements.get(&slot.0).cloned().or_else(|| {
                    let key = self.rlist_printers_keys.get(&slot.0)?;
                    Self::rlist_element_ctype_of_key(key)
                }),
                // **记录字段里的记录列表**（`o.xs[0]`）：元素类型只写在字段声明上。
                // 缺这一支时报「无法确定这个记录列表的元素类型（只登记在声明处）」——
                // `print(o.xs)` 是通的（那条走 `field_list_printer_key`），
                // 但**下标访问**走的是这里，两条路各漏一次。
                Place::Field(_, _) => match self.field_declared_ty(base)? {
                    Ty::List(inner) => {
                        let key = self.rlist_printer_key_of_ty(&inner)?;
                        Self::rlist_element_ctype_of_key(&key)
                    }
                    _ => None,
                },
                _ => None,
            },
            // 值槽列表：元素是 `hi_val`，**载荷宽度**由 V 决定（Number → hi_float、
            // Boolean → int）。这里以前不认 hi_vlist，于是 `xs[0] + xs[1]`
            // （xs: List<Number>）在二元运算判断处报「无法判断该值的 C 类型」——
            // 报错指向表达式，根因是元素类型没登记。
            "hi_vlist" => self.vlist_element_ctype_of(base),
            _ => None,
        }
    }

    /// 一个**迭代源值**是记录列表（`hi_rlist`）时，元素的 C 值类型。
    ///
    /// 与 `index_element_ctype` 同一条判据，只是入口从 `Place` 放宽到 `Value`：
    /// `for x in xs` 的 `xs` 可能是槽、字段、下标或函数调用。三条来源都只认
    /// **声明事实**（槽表 / 字段声明 / 函数返回标注），拿不到就 `None`。
    fn rlist_element_ctype_of_value(&self, value: &Value) -> Option<String> {
        match value {
            Value::Load(place) | Value::Field(place) | Value::Index(place) => {
                self.index_element_ctype(place)
            }
            Value::List {
                items: crate::ir::ListInit::Items(items),
                ..
            } => {
                let key = self.rlist_print_key_of_literal(items)?;
                Self::rlist_element_ctype_of_key(&key)
            }
            _ => {
                let ty = self.value_static_ty(value)?;
                let crate::ir::Ty::List(inner) = ty else {
                    return None;
                };
                let key = self.rlist_printer_key_of_ty(&inner)?;
                Self::rlist_element_ctype_of_key(&key)
            }
        }
    }

    /// 一个**迭代源值**是值槽列表（`hi_vlist`）时，元素的**载荷** C 类型。
    ///
    /// 与 `vlist_element_ctype_of` 同一优先级：发射期登记表 → MIR 声明类型；
    /// 列表字面量按 `list_kind`（与 `emit_list` 实际发出的容器同一判据）。
    fn vlist_element_ctype_of_value(&self, value: &Value) -> Option<String> {
        match value {
            Value::Load(place) | Value::Field(place) | Value::Index(place) => {
                self.vlist_element_ctype_of(place)
            }
            Value::List { items, .. } => match self.list_kind(items) {
                ListKind::Values(value_ty) => Some(value_ty),
                _ => None,
            },
            _ => {
                let ty = self.value_static_ty(value)?;
                let crate::ir::Ty::List(inner) = ty else {
                    return None;
                };
                self.map_value_ctype_of_ty(&inner)
            }
        }
    }

    /// `xs[i]` 是 `hi_vlist` 的元素时，交出 (容器表达式, 下标表达式)。
    ///
    /// 打印 / 插值**不能**走解箱后的载荷：解箱按声明的 V 选函数，而拓宽后的
    /// 容器里元素带着 Integer 标签，`fn f(xs: List<Number>) -> Text => "{xs[0]}"`
    /// 与 `f([1, 2])` 会印出 `1.0`（解释器是 `1`）。所以这两条路要拿到值槽本身，
    /// 交给按标签分派的 `hi_print_val_display` / `hi_fmt_val_display`。
    fn vlist_element_parts(&mut self, place: &Place) -> Result<Option<(String, String)>, String> {
        let Place::Index(base, index) = place else {
            return Ok(None);
        };
        if self.place_ctype(base).as_deref() != Some("hi_vlist") {
            return Ok(None);
        }
        let base_code = self.emit_place(base)?;
        let index_code = self.emit_value(index)?;
        Ok(Some((base_code, index_code)))
    }

    /// 值槽列表（`hi_vlist`）元素的**载荷** C 类型（`hi_int` / `hi_float` / `int` …）。
    ///
    /// 两条来源，缺一不可：
    /// 1. `vlist_values`——发射期登记的表（字面量的 V、`Map.values()` 的 V）；
    /// 2. MIR 的槽类型 `Ty::List(inner)`——形参与带注解的声明**没有值可看**，
    ///    它们的 V 只写在注解上（`fn sum2(xs: List<Number>)` 就是这一种）。
    ///
    /// 都拿不到时返回 `None`，由调用方报错。**不许按目标类型猜一个**：
    /// 猜错不报错、只印错值，正是今天反复出现的「判据太松」。
    fn vlist_element_ctype_of(&self, base: &Place) -> Option<String> {
        let Place::Slot(slot) = base else {
            // 非槽基座（`f().items[0]` 一类）：V 没有登记的地方，明确报「不知道」。
            return None;
        };
        if let Some(known) = self.vlist_values.get(&slot.0) {
            return Some(known.clone());
        }
        match self.slot_mir_types.get(&slot.0)? {
            crate::ir::Ty::List(inner) => self.map_value_ctype_of_ty(inner),
            _ => None,
        }
    }

    /// 这个列表**声明的元素类型**是不是可空（`List<T?>`）。
    ///
    /// `index_element_ctype` 只答得了「元素的 C 宽度」（`hi_ilist` → `hi_int`），
    /// 答不了「元素在语言层是不是 `T?`」——`List<Integer?>` 在 C 侧仍是
    /// `hi_ilist`，可空信息**不在** C 类型里。所以这条判据只能回到 MIR 静态类型
    /// （`slot_mir_types`，含形参与全局槽）上查。
    ///
    /// 用途只有一处：`xs[0] = null` 的报错文案要区分「容器套可空还没做」与
    /// 「类型不符」——把两者混成一句，用户会以为自己写错了标注。
    fn list_declares_nullable_element(&self, base: &Place) -> bool {
        let Place::Slot(slot) = base else {
            return false;
        };
        matches!(
            self.slot_mir_types.get(&slot.0),
            Some(crate::ir::Ty::List(inner)) if matches!(**inner, crate::ir::Ty::Nullable(_))
        )
    }

    /// 列表**元素**的落位：`xs[0] = v` 与 `Decl` / `Assign(Slot)` 走同一个入口
    /// （`coerce_to_ctype`），只在前面加一层元素语义的报错分派。
    ///
    /// 为什么不能直接调 `coerce_to_ctype`：它只认「目标 C 类型是不是可选聚合」，
    /// 而列表元素的可空信息根本不在 C 类型里（`List<Integer?>` 与 `List<Integer>`
    /// 都是 `hi_ilist`）。所以这里必须先按**语言层**判据把两种错分开：
    ///
    /// | 场景 | 报什么 |
    /// |---|---|
    /// | `List<T?>` 的元素赋 `null` | 「容器套可空还没做」——不是用户写错 |
    /// | `List<T>`（非可空）赋 `null` | 「类型不符」——是用户写错 |
    fn coerce_index_element(
        &mut self,
        element_ty: &str,
        nullable_element: bool,
        value: Option<&Value>,
        code: String,
    ) -> Result<String, String> {
        // 两种可空**来源**都要在这里拦：裸 `null`，以及可空值（`Map.get` 一类）。
        //
        // 判据必须用语言层的 `value_optional_ctype`：元素的可空信息**不在 C 类型里**
        // （`List<Integer>` 与 `List<Integer?>` 都是 `hi_ilist`），而可空来源的发射
        // 形态同样是裸载荷（`hi_int`）——只看 C 类型串两者完全一样，这正是「判据太松」。
        let nullable_source = value
            .and_then(|value| self.value_optional_ctype(value))
            .is_some();
        if Self::optional_payload(element_ty).is_none()
            && (matches!(value, Some(Value::Literal(crate::ir::Literal::Null)))
                || nullable_source)
        {
            return Err(if nullable_element {
                "ir_to_c 还不支持容器套可空（`List<T?>`）：元素没有独立的可空表示，\
                 可空值（含 `null`）落进列表无处可放（退回 0 会让 `xs[0] ?? 9` 静默印 0）"
                    .to_string()
            } else {
                format!(
                    "ir_to_c 的类型不符：`{element_ty}` 不是可空类型，列表下标不能赋可空值（退回 0 \
                     会让 `xs[0] ?? 9` 静默印 0）"
                )
            });
        }
        self.coerce_to_ctype(element_ty, value, code)
    }

    /// 从值的形态反推它的 C 类型（`Stmt::Decl` / `Stmt::Assign` 共用的入口）。
    ///
    /// **`Stmt::Decl` 与 `Stmt::Assign` 必须共用这一个函数**：这两条路径分别是
    /// 「函数体内的 `let`」和「顶层的 `let`」，历史上已经三次因为给一边加分支、
    /// 忘了另一边而退化类型（List / comptime / 二元算术各一次）。
    ///
    /// 返回 `None` 表示形态里没有可推断的信息，调用方保留原类型。
    fn infer_value_ctype(&self, value: &Value) -> Option<String> {
        self.value_ctype_opt(value)
    }

    /// 一个值在 C 侧**是不是文本**（决定 `==` 要不要落成 strcmp、`+` 要不要拼接）。
    ///
    /// **按类型判断，不按值形态判断**：`cat("a", "b")` 的调用、字段读取、表达式 if
    /// 都会产出文本，而它们的形态里没有「Text」这个词。以前这里写 `_ => false`，
    /// 于是 `cat("a", "b") == cat("a", "b")` 退化成**指针比较**，
    /// 静默印 `false`（解释器与 LLVM 路径都是 `true`）。
    ///
    /// 说不清就报错（与 `ir_to_llvm` 的 `undecided_type()` 同一口径）：
    /// 猜 `false` 的代价是静默错值，而报错至少能被看见。
    fn value_is_text(&self, value: &Value) -> Result<bool, String> {
        match self.value_ctype_opt(value) {
            Some(ty) => Ok(ty == "const char*"),
            None => Err(format!(
                "ir_to_c 无法判断该值的 C 类型（决定比较 / 拼接是否按文本处理）：{value:?}"
            )),
        }
    }

    /// `value_is_text` 的**宽容版**：类型判不出来时返回 `false`（当「不是文本」）。
    ///
    /// 只给文本的**大小比较**（`<` / `<=` / `>` / `>=`）用。理由是两个方向的
    /// 错法不对等：
    ///
    /// - 判错成文本（本该是整数却发 `strcmp`）：产物里是 `strcmp(hi_int, hi_int)`，
    ///   **clang 直接报错**，看得见、不会静默错值；
    /// - 判错成非文本（本该是文本却发 `(a < b)`）：指针地址比较，
    ///   **能编译、值错**。
    ///
    /// 而「判不出来」恰恰落在后者：那四个运算在改动前根本不判类型，若在这里
    /// 沿用 `value_is_text` 的报错口径，就会把本来能编译的程序变成编译错误
    /// （0034 §6.5 禁止后端比基准更严格）。所以判不出来时返回 `false` 是**与
    /// 改动前完全一致**的行为（改动前这四个运算也不看类型），只把「两个操作数
    /// 的类型都明确是 `const char*`」这一格从指针比较换成内容比较。
    fn value_is_text_lenient(&self, value: &Value) -> bool {
        self.value_ctype_opt(value)
            .as_deref()
            .is_some_and(|ty| ty == "const char*")
    }

    /// 一个值是否是浮点（用于选择打印器）。
    fn value_is_float(&self, value: &Value) -> bool {
        match value {
            Value::Literal(Literal::Float(_)) => true,
            Value::Load(Place::Slot(slot)) => {
                // hi_val（Number 的带标签结果）参与算术时按浮点宽读（见 emit_value
                // 的二元分支）——它承载的是 Number，不是 Boolean。
                self.slot_types
                    .get(&slot.0)
                    .map(|t| t == "hi_float" || t == "hi_val")
                    .unwrap_or(false)
            }
            Value::Binary { left, right, .. } => {
                self.value_is_float(left) || self.value_is_float(right)
            }
            Value::Unary { operand, .. } => self.value_is_float(operand),
            // 方法调用结果（xs.sum() 一类）：按它的 C 类型判，hi_val 视作浮点。
            other => self.value_ctype_opt(other).as_deref() == Some("hi_val"),
        }
    }

    /// 「值 → 文本」的**唯一**类型分派：把一段已求值的 C 表达式追加进 fmt 池。
    ///
    /// 插值、文本 `+`、复合赋值 `s += v` 全部走这一份。以前文本 `+` 只认
    /// `const char*`（混排直接报错），而插值另有一套 `match ty`——同一件事两处实现，
    /// 于是 `"n=" + n` 在解释器里印 `n=5`、两个后端却拒绝。
    ///
    /// 不认识的类型**报错**，不退回按整数拼：后者会把列表 / 记录按指针低位印出来。
    fn fmt_append_code(slot: &str, code: &str, ty: &str) -> Result<String, String> {
        // Json 句柄：走运行时的 `hi_json_display_text`——它内部就是
        // `hi_json_to_text(value, display=1)` → `rt_json_display`，
        // 与 `print(Json 值)` / `hi_print_json_value` 是**同一份显示规则**
        // （字符串不加引号、对象写 `{k: v}`、空指针印 `null`），
        // 生成器里不另写一套序列化。
        //
        // 拼接缓冲是固定容量池（`hi_fmt_append` 做 snprintf 拷贝），
        // 所以这里直接吃 `const char *` 即可；返回文本按调用分配，
        // 生命周期与解释器「按调用分配」同策略（见 cbackend_native.c 的说明）。
        if is_json_ctype(ty) {
            return Ok(format!("hi_fmt_str({slot}, hi_json_display_text({code}));"));
        }
        let append = match ty {
            "const char*" => "hi_fmt_str",
            "hi_float" => "hi_fmt_float",
            // Boolean 在 C 侧是 int：走 hi_fmt_bool，与 hi_fmt_int 分开
            // （否则同一个布尔在拼接里印成 1、在 print 里印成 true）。
            "int" => "hi_fmt_bool",
            "hi_int" => "hi_fmt_int",
            // Bytes（ADR 0044 D2）：追加规范字面量 `b"…"`，与 `print(b)` 逐字节一致。
            //
            // 这一支**提前 return**：`code` 可能是函数调用（`b.slice(…)`、
            // `b"…".concat(…)`、`hi_bytes_from_text(…)`），在实参位置读 `.len` / `.data`
            // 会把同一次求值做两遍，所以先落到语句表达式的临时量里（与 hi_map 同形）。
            "hi_bytes" => {
                return Ok(format!(
                    "({{ hi_bytes hi_hb_fmt = {code}; hi_fmt_bytes({slot}, hi_hb_fmt.len, hi_hb_fmt.data); }});"
                ))
            }
            other => {
                return Err(format!(
                    "文本拼接 / 插值不支持 {other} 类型的值：只支持 Text、Integer、Number、\
                     Boolean 与可选值（容器 / 记录请先用 print 或 std 的转换）"
                ))
            }
        };
        Ok(format!("{append}({slot}, {code});"))
    }

    /// 一个值的追加产物：`(前置声明, 追加语句)`。
    ///
    /// 可选值要先落临时量（`Map.get` 的求值是语句表达式，`.has` / `.value` 直接写
    /// 会把它求值两次），所以声明不能省。追加函数仍由 `fmt_append_code` 一份分派。
    fn fmt_append_parts(&mut self, slot: &str, value: &Value) -> Result<(String, String), String> {
        // 裸 `null`：解释器在插值 / 拼接里印 `null`。C 里没有无类型 null。
        if matches!(value, Value::Literal(crate::ir::Literal::Null)) {
            return Ok((
                String::new(),
                format!("hi_fmt_str({slot}, \"null\");"),
            ));
        }
        // 值槽列表的元素（`xs[i]`）：**按标签格式化**，不按声明的 V——见
        // `vlist_element_parts` 与运行时的 `hi_fmt_val_display`。
        if let Value::Load(place) | Value::Index(place) = value {
            if let Some((base_code, index_code)) = self.vlist_element_parts(place)? {
                // `decl` 与 `stmt` 都会做 `{t}` → fmt 池槽的替换（见调用方），
                // 所以第一个实参必须是 `{t}`，不能是容器本身。
                let holder = self.fresh_temp();
                let index = self.fresh_temp();
                return Ok((
                    format!("hi_vlist {holder} = {base_code}; hi_int {index} = {index_code};"),
                    format!("hi_fmt_val_display({{t}}, &{holder}.items[{index}]);"),
                ));
            }
        }
        // 可选值：先求值成聚合（`Map.get` 的值形态是裸载荷，这里临时构造一次）。
        let (code, ty) = match self.option_print_ctype(value)? {
            Some(opt_ty) => (self.emit_option_value(value, &opt_ty)?, opt_ty),
            None => {
                let code = self.emit_value(value)?;
                // 追加用的函数按值的**当前** C 类型选（旧路径按当前登记，同口径）。
                let ty = self.value_print_ctype(value)?;
                (code, ty)
            }
        };
        if Self::optional_payload(&ty).is_some() {
            let temp = self.fresh_temp();
            // 值槽载荷（Number? / Boolean?）：按 kind 精确印，入口取指针。
            if ty == "hi_opt_val" {
                return Ok((
                    format!("hi_opt_val {temp} = {code};"),
                    format!("hi_fmt_opt_val({slot}, {temp}.has, &{temp}.value);"),
                ));
            }
            let append = match ty.as_str() {
                "hi_opt_int" => "hi_fmt_opt_int",
                "hi_opt_str" => "hi_fmt_opt_str",
                "hi_opt_float" => "hi_fmt_opt_float",
                _ => "hi_fmt_opt_bool",
            };
            // n01：可空列表走拆字段的 `hi_fmt_opt_*`（列表聚合按值传参只在 C 侧；
            // 这里传字段，与 LLVM 侧同一个运行时入口）。
            if ty == "hi_opt_bytes" {
                return Ok((
                    format!("{ty} {temp} = {code};"),
                    format!("hi_fmt_opt_bytes({slot}, {temp}.has, {temp}.value.len, {temp}.value.data);"),
                ));
            }
            if ty == "hi_opt_ilist" {
                return Ok((
                    format!("{ty} {temp} = {code};"),
                    format!("hi_fmt_opt_ilist({slot}, {temp}.has, {temp}.value.len, {temp}.value.items);"),
                ));
            }
            if ty == "hi_opt_slist" {
                return Ok((
                    format!("{ty} {temp} = {code};"),
                    format!("hi_fmt_opt_slist({slot}, {temp}.has, {temp}.value.len, {temp}.value.items);"),
                ));
            }
            // n08：可空 Map 的插值走按动态标签写池的运行时入口（V 被闸门限为 Integer / Text / Boolean，
            // 动态标签与静态 V 恒一致）。
            if ty == "hi_opt_map" {
                return Ok((
                    format!("{ty} {temp} = {code};"),
                    format!("hi_fmt_opt_map_display({slot}, {temp}.has, {temp}.value.len, {temp}.value.keys, {temp}.value.values);"),
                ));
            }
            return Ok((
                format!("{ty} {temp} = {code};"),
                format!("{append}({slot}, {temp}.has, {temp}.value);"),
            ));
        }
        // 值槽结果（hi_vlist 的 sum / product）：按 kind 精确印。
        if ty == "hi_val" {
            let temp = self.fresh_temp();
            return Ok((
                format!("hi_val {temp} = {code};"),
                format!("hi_fmt_val_display({slot}, &{temp});"),
            ));
        }
        // 记录：运行时没有「记录 → fmt 池」的入口，按需生成一份写池的打印器
        // （见 `record_fmt_printer`）。以前这里落到 `fmt_append_code` 的
        // 「文本拼接 / 插值不支持 P 类型的值」——而同一份记录 `print(p)` 一直能打。
        if self.record_layouts.iter().any(|(name, _)| *name == ty) {
            let printer = self.record_fmt_printer(&ty)?;
            return Ok((String::new(), format!("{printer}({slot}, {code});")));
        }
        Ok((String::new(), Self::fmt_append_code(slot, &code, &ty)?))
    }

    /// 文本拼接 `a + b` 的**唯一**实现（与 `ir_to_llvm::emit_text_concat` 同一形状）：
    /// 取一个 fmt 池槽，两侧按各自的 C 类型追加进去。
    ///
    /// 左操作数允许是「已求值的 C 表达式」：复合赋值的左值是目标位置（槽名 /
    /// `items[i]`），不是 MIR `Value`，但它必须走同一条拼接路径。
    fn emit_text_concat(
        &mut self,
        left: ConcatOperand<'_>,
        right: ConcatOperand<'_>,
    ) -> Result<String, String> {
        let slot = self.fresh_temp();
        let mut body = format!("char *{slot} = hi_fmt_begin();");
        for operand in [left, right] {
            match operand {
                ConcatOperand::Value(value) => {
                    let (decl, stmt) = self.fmt_append_parts(&slot, value)?;
                    body.push_str(&decl);
                    body.push_str(&stmt);
                }
                ConcatOperand::Code { code, ty } => {
                    body.push_str(&Self::fmt_append_code(&slot, &code, &ty)?);
                }
            }
        }
        body.push_str(&format!(" {slot};"));
        Ok(format!("({{ {body} }})"))
    }

    /// 值位置的插值：format 池表达式（旧路径同形）。
    ///
    /// ```c
    /// ({ char *hi_t1 = hi_fmt_begin();hi_fmt_str(hi_t1, "...");hi_t1; })
    /// ```
    ///
    /// 注意 `hi_fmt_str(...)` 后面**紧接** `hi_t1;`，没有空格——旧路径就是这样拼的。
    ///
    /// 文本段用 `hi_fmt_str`；值段走 `fmt_append_parts`（与文本 `+` 同一份分派）。
    fn emit_interpolation_value(
        &mut self,
        parts: &[crate::ir::InterpPart],
    ) -> Result<String, String> {
        let mut body = String::new();
        for part in parts {
            match part {
                crate::ir::InterpPart::Text(text) => {
                    body.push_str(&format!("hi_fmt_str({{t}}, \"{}\");", Self::escape_c(text)));
                }
                crate::ir::InterpPart::Value(value) => {
                    let (decl, stmt) = self.fmt_append_parts("{t}", value)?;
                    body.push_str(&decl);
                    body.push_str(&stmt);
                }
            }
        }
        self.temp_seq += 1;
        let slot = format!("hi_t{}", self.temp_seq);
        let body = body.replace("{t}", &slot);
        Ok(format!("({{ char *{slot} = hi_fmt_begin();{body}{slot}; }})"))
    }

    /// print 位置的插值：逐段发射 `hi_print_str` / `hi_print_int` / …，末尾一个 `hi_nl()`。
    ///
    /// 与旧路径同形（旧路径把插值直接展开成这串语句，而不是先拼成字符串）。
    fn emit_interpolation(&mut self, parts: &[crate::ir::InterpPart]) -> Result<String, String> {
        let mut statements = Vec::new();
        for part in parts {
            match part {
                crate::ir::InterpPart::Text(text) => {
                    statements.push(format!("hi_print_str(\"{}\");", Self::escape_c(text)));
                }
                crate::ir::InterpPart::Value(value) => {
                    // 可选值：缺失印 `null`，命中印载荷——与值位置打印同一套分派。
                    // 漏这支的表现是 `{m.get(k)}` 印成 0（插值走了载荷路径）。
                    if let Some(opt_ty) = self.option_print_ctype(value)? {
                        let code = self.emit_option_value(value, &opt_ty)?;
                        if opt_ty == "hi_opt_map" {
                            let value_ty = self.map_value_of(value).ok_or_else(|| {
                                "ir_to_c 无法确定要打印的可空 Map 的值类型（V 未登记）".to_string()
                            })?;
                            let printer = self.val_printer(&value_ty)?;
                            let holder = self.fresh_temp();
                            statements.push(format!(
                                "({{ hi_opt_map {holder} = {code}; hi_print_opt_map_fields({holder}.has, {holder}.value.len, {holder}.value.keys, {holder}.value.values, {printer}); }});"
                            ));
                            continue;
                        }
                        let printer = match opt_ty.as_str() {
                            "hi_opt_int" => "hi_print_opt_int",
                            "hi_opt_float" => "hi_print_opt_float",
                            "hi_opt_bool" => "hi_print_opt_bool",
                            "hi_opt_val" => "hi_print_opt_val",
                            "hi_opt_ilist" => "hi_print_opt_ilist",
                            "hi_opt_slist" => "hi_print_opt_slist",
                            "hi_opt_bytes" => "hi_print_opt_bytes",
                            _ => "hi_print_opt_str",
                        };
                        statements.push(format!("{printer}({code});"));
                        continue;
                    }
                    // 值槽结果（hi_vlist 的 sum / product）：按 kind 精确印。
                    if self.value_ctype_opt(value).as_deref() == Some("hi_val") {
                        let code = self.emit_value(value)?;
                        let holder = self.fresh_temp();
                        statements.push(format!(
                            "({{ hi_val {holder} = {code}; hi_print_val_display(&{holder}); }});"
                        ));
                        continue;
                    }
                    // 值槽列表的元素（`xs[i]`）：**按标签印**，不按声明的 V。
                    //
                    // 与值位置插值（`fmt_append_parts` 的 `vlist_element_parts` 分支）
                    // 以及 `print(xs[i])`（`emit_print` 同名分支）**同一条判据**：
                    // 拓宽后的容器里 Integer 元素带着 Integer 标签，按 V 用
                    // `hi_print_float` 会把 2 印成 2.0。插值这条路以前漏了这一支，
                    // 于是 `print("{m[1]}")` 印 2.0 而 `print(m[1])` 印 2——同一个值两种结果。
                    if let Value::Load(place) | Value::Index(place) = value {
                        if let Some((base_code, index_code)) = self.vlist_element_parts(place)? {
                            let holder = self.fresh_temp();
                            let index = self.fresh_temp();
                            statements.push(format!(
                                "({{ hi_vlist {holder} = {base_code}; hi_int {index} = {index_code}; hi_print_val_display(&{holder}.items[{index}]); }});"
                            ));
                            continue;
                        }
                    }
                    let mut code = self.emit_value(value)?;
                    // `hi_json_error` 的打印要取 `.message`（旧路径同形）。
                    if let Value::Load(Place::Slot(slot)) = value {
                        if self.slot_types.get(&slot.0).map(|t| t.as_str()) == Some("hi_json_error")
                        {
                            code = format!("{code}.message");
                        }
                    }
                    let printed = match value {
                        Value::Literal(Literal::Int(_)) => "hi_print_int",
                        Value::Literal(Literal::Text(_)) => "hi_print_str",
                        Value::Literal(Literal::Float(_)) => "hi_print_float",
                        Value::Literal(Literal::Bool(_)) => "hi_print_bool",
                        // 字节串字面量（ADR 0044 D2）：与 `print(b"…")` 同一个打印器。
                        Value::Literal(Literal::Bytes(_)) => "hi_print_bytes",
                        Value::Load(Place::Slot(slot)) => match self.slot_print_type(*slot) {
                            Some("hi_int") => "hi_print_int",
                            Some("const char*") => "hi_print_str",
                            Some("hi_float") => "hi_print_float",
                            // 插值按 **C 类型**选打印器；`int` 是 Boolean，与 hi_int 必须分开。
                            // 旧路径不区分（那时 C 后端整体就把布尔印成 1/0），修复后两条
                            // 路径要一起对齐，否则 ir_path_parity 会红。
                            Some("int") => "hi_print_bool",
                            // `hi_json_error` 是不可直接打印的聚合：取 message 字段。
                            Some("hi_json_error") => "hi_print_str",
                            // Bytes（ADR 0044 D2）：`print("v={b}")` —— 与 `print(b)`
                            // 同一个入口，印规范字面量 `b"…"`。缺这一格时插值落到末尾的
                            // 「插值里无法判断值的类型（槽类型 Some("hi_bytes")）」，
                            // 而同一个值 `print(b)` 一直能打。
                            Some("hi_bytes") => "hi_print_bytes",
                            // Json 句柄：与 `print(j)` 同一个入口，空指针印 null。
                            Some(ty) if is_json_ctype(ty) => "hi_print_json_value",
                            // 记录：与 `print(p)` **同一个入口**（`finish` 里生成的
                            // `hi_print_<Record>`）。插值以前没有这一格，于是
                            // `print("p={p}")` 报「插值里无法判断值的类型（槽类型 Some("P")）」
                            // ——而 `print(p)` 一直能打，同一个值两种待遇。
                            Some(record)
                                if self
                                    .record_layouts
                                    .iter()
                                    .any(|(name, _)| name == record) =>
                            {
                                statements.push(format!("hi_print_{record}({code});"));
                                continue;
                            }
                            other => {
                                return Err(format!(
                                    "插值里无法判断值的类型（槽类型 {other:?}）"
                                ));
                            }
                        },
                        // 其余表达式（字段读取 / 方法调用 / 内建调用 …）：按**类型**选打印器，
                        // 与值位置插值（`emit_interpolation_value`）同一套判据。
                        //
                        // 这里原来一律报「插值里尚未支持该表达式」，于是
                        // `print("ERR {e.path} {e.message()}")` 这种最普通的写法用不了——
                        // 而它是 JsonError 唯一合理的输出方式。
                        other => {
                            let ty = self.value_print_ctype(other)?;
                            // Json 句柄（`Json.of(..)` / `Json.parse(..)` / `j.at(..)`
                            // 等表达式）：与 `print(Json 值)` 同一个入口，
                            // 不走下面按标量猜的 `_ => hi_print_int`（那会把指针低位印出来）。
                            if is_json_ctype(&ty) {
                                statements.push(format!("hi_print_json_value({code});"));
                                continue;
                            }
                            if ty == "hi_opt_int" {
                                // 缺失印 `null`（JsonError.position 的语义）。
                                statements.push(format!("hi_print_opt_int({code});"));
                                continue;
                            }
                            // 记录（`print("p={P(x: 1, s: \"hi\")}")` 这类内联构造）：
                            // 与 `print(<记录值>)` 同一个生成打印器。
                            if self
                                .record_layouts
                                .iter()
                                .any(|(name, _)| *name == ty)
                            {
                                statements.push(format!("hi_print_{ty}({code});"));
                                continue;
                            }
                            match ty.as_str() {
                                "const char*" => "hi_print_str",
                                "hi_float" => "hi_print_float",
                                "int" => "hi_print_bool",
                                // Bytes（字段 / 方法调用 / 内联字面量）：同上一条。
                                "hi_bytes" => "hi_print_bytes",
                                "hi_json_error" => {
                                    // 不可直接打印的聚合：取 message 字段（旧路径同形）。
                                    statements.push(format!("hi_print_str({code}.message);"));
                                    continue;
                                }
                                _ => "hi_print_int",
                            }
                        }
                    };
                    statements.push(format!("{printed}({code});"));
                }
            }
        }
        statements.push("hi_nl();".to_string());
        Ok(statements.join(" "))
    }

    /// C 字符串字面量的转义。
    ///
    /// 入参是**已解码**的文本（`Literal::Text` 走的是 `lexer::decode_escapes`），
    /// 所以这里只要保证「文本里的字节原样回到运行期」：
    /// 反斜杠与引号要转义，`\n` / `\t` / `\r` 写成别名，
    /// 其余控制字符（以及 DEL）写成**三位八进制**——不能用 `\xNN`，
    /// 它会把后面紧跟的十六进制字符一起吃进去（`\x0D` + `a` = `\x0Da`）。
    ///
    /// `\r` 以前没有这一支：CR 于是以**裸字节**落进 C 源文件的字符串字面量里，
    /// 生成物 `"\ra"` 的长度按编译器对裸 CR 的解释变成 3，而解释器是 2——
    /// `\r` 这一路的三路不一致就出在这里。
    fn escape_c(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for ch in text.chars() {
            match ch {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                '\n' => out.push_str("\\n"),
                '\t' => out.push_str("\\t"),
                '\r' => out.push_str("\\r"),
                '?' => out.push_str("\\?"),
                other if (other as u32) < 0x20 || other as u32 == 0x7F => {
                    out.push_str(&format!("\\{:03o}", other as u32));
                }
                other => out.push(other),
            }
        }
        out
    }

    /// Map 字面量。
    ///
    /// 旧路径的形状：
    ///
    /// ```c
    /// static const char* hi_mk_0[] = { "ada", "alan" };
    /// ({ hi_val *hi_t1 = hi_vals(2);
    ///    hi_t1[0] = (hi_val){ 1, (hi_int)(1), 0.0, 0 };
    ///    hi_t1[1] = (hi_val){ 1, (hi_int)(2), 0.0, 0 };
    ///    (hi_map){ 2, hi_mk_0, hi_t1 }; })
    /// ```
    ///
    /// 目前只支持「键是字符串字面量、值是整数字面量」这一种形态——14/26 两个程序都是它，
    /// 其它形态明确报错。
    fn emit_map(&mut self, entries: &[(Value, Value)]) -> Result<String, String> {
        // V 由**值的静态类型**决定（键限 Text，见 map.md「当前实现的键限 Text」）。
        // 以前这里只认 `Literal::Int`，于是 Number / Boolean / 记录 / Json 作值
        // 一律报「尚未支持该 Map 值形态」——那是这一批的两个根因之一。
        let Some((_, first_value)) = entries.first() else {
            // 空 Map：**V 在运行时根本不存在**——没有值可装箱，值槽数组长度为 0。
            // 键同理，len==0 时没人读 keys/values，给空指针即可
            // （LLVM 侧一直是这个做法：`[0 x i8*]` + `hi_vals(0)`）。
            //
            // 早前这里直接报「值类型 V 无从确定」，但 V 只在**用到它的地方**才需要
            // （`.get(k)` 的结果类型、打印时选哪支值槽打印器），那些路径各自有明确报错
            // （例如「无法确定 Map 的值类型（.get 需要 Map<Text, V> 的 V）：请给变量写上
            // Map<Text, V> 标注」）。在字面量处拦下来只会把 `let m: Map<Text, Integer> = {}`
            // 这种**V 明明由标注给出**的写法也一起挡掉。
            let pool = self.fresh_temp();
            return Ok(format!(
                "({{ hi_val *{pool} = hi_vals(0); (hi_map){{ 0, 0, {pool} }}; }})"
            ));
        };
        // n10：entry 值是 Map 字面量时，`value_ctype` 只能给出裸 `hi_map`（说不
        // 出内层 V）；V 键要带上内层类型（`hi_map#<叶子键>`），否则 box_value
        // 无法把一个 Map 正确装进值槽。
        //
        // **每一层 Map 只能有一个 V**：首个 entry 定了键之后，后续 entry 必须用
        // 同一个键（同一叶子）；否则标签按实际类型打、打印器按首个 V 读，会静默错值。
        // 校验只在「值涉及 Map」时启用——标量 Map 的既有混型行为不在本批扩大。
        let expected_is_map = self.value_ctype_opt(first_value).as_deref() == Some("hi_map");
        let expected_key = if expected_is_map {
            Some(self.map_value_key_of_value(first_value).ok_or_else(|| {
                nested_map_value_unsupported("首项内层 Map 的 V 不是受支持叶子")
            })?)
        } else {
            None
        };
        let value_ty = match &expected_key {
            Some(key) => key.clone(),
            None => self
                .value_ctype(first_value)
                .unwrap_or_else(|_| "hi_map".to_string()),
        };
        let mut keys = Vec::new();
        let mut values = Vec::new();
        for (index, (key, value)) in entries.iter().enumerate() {
            match key {
                Value::Literal(Literal::Text(text)) => keys.push(Self::escape_c(text)),
                other => return Err(format!("ir_to_c 尚未支持该 Map 键形态：{other:?}")),
            }
            // n10：逐项核对「实际 V 键 == 期望 V 键」。值涉及 Map 时（本项是 Map，
            // 或期望是 Map）不相等就明确拒绝；标量 ↔ 标量的既有混型不在此列。
            let entry_is_map = self.value_ctype_opt(value).as_deref() == Some("hi_map");
            if entry_is_map || expected_is_map {
                let actual = self.map_value_key_of_value(value).ok_or_else(|| {
                    nested_map_value_unsupported(&format!("第 {} 项的 Map 值 V", index + 1))
                })?;
                let expected = expected_key.as_deref().unwrap_or("（非 Map）");
                if actual != expected {
                    return Err(map_value_key_mismatch(" Map 字面量", expected, &actual));
                }
            }
            // 每一项都按**同一个 V** 装箱：V 的标签由静态类型写死（见 map.md）。
            let rendered = self.emit_value(value)?;
            values.push(self.box_value(&value_ty, &rendered)?);
        }
        // 键数组按内容去重（旧路径也这样）。
        let array = match self.map_keys.iter().find(|(_, items)| *items == keys) {
            Some((name, _)) => name.clone(),
            None => {
                let name = format!("hi_mk_{}", self.map_keys.len());
                self.map_keys.push((name.clone(), keys.clone()));
                name
            }
        };
        let count = keys.len();
        let pool = self.fresh_temp();
        let mut body = format!("hi_val *{pool} = hi_vals({count});");
        for (index, value) in values.iter().enumerate() {
            body.push_str(&format!(" {pool}[{index}] = {value};"));
        }
        Ok(format!("({{ {body} (hi_map){{ {count}, {array}, {pool} }}; }})"))
    }

    /// 列表字面量：整数字面量 → 静态数组 + `(hi_ilist){ n, arr }`（旧路径同形）。
    ///
    /// **常量元素走静态数组，非常量元素走运行期构造**（见 `emit_list_runtime_ints`
    /// 与 `emit_list_runtime_texts`）：元素只要有一个不是字面量，就没法在
    /// file scope 写出那个数组——以前这里对 `[i]` 直接报错，而文本列表更糟：
    /// 它把变量名当字面量塞进 `static const char* hi_sarr_N[] = { s };`，
    /// 生成的是**非法 C**，且若那个名字恰好与某个 C 全局同名就静默绑错值。
    fn emit_list(
        &mut self,
        init: &crate::ir::ListInit,
        origin: &crate::ir::Origin,
    ) -> Result<String, String> {
        // 段修饰符（0038）：ops 是**有序的写入列表**，按书写顺序依次执行、
        // 后写覆盖先写（ADR 第二节）。这里绝不能重排——顺序就是语义。
        //
        // 越界判据是「**这一次写入**是否超过容量」（不是段总长）：两次写入各自
        // 合法、加起来超过容量并**不是**错误。N 可能是运行期值，所以检查落成
        // **运行期**代码，并带源码行号（与解释器 stderr 的「行号: 消息」同口径，
        // 也比照 clamp 那次的教训）。
        if let crate::ir::ListInit::Segmented { len, ops } = init {
            let count_code = self.emit_value(len)?;
            let count = self.fresh_temp();
            self.line(format!("hi_int {count} = {count_code};"));
            let line = self.line_of_origin(origin).unwrap_or(0);
            let items = self.fresh_temp();
            self.line(format!("hi_int *{items} = hi_list_zeroed({count});"));
            for op in ops {
                match op {
                    crate::ir::ListSegment::Fill(fill_value) => {
                        // 初值只求值一次（与 `filled with` 的 0028 同一条规则）：直接把它
                        // 写进循环体会让每轮都重算一次表达式，带副作用时静默变成 N 次。
                        let rendered = self.emit_value(fill_value)?;
                        let seed = self.fresh_temp();
                        self.line(format!("hi_int {seed} = {rendered};"));
                        let index = self.fresh_temp();
                        self.line(format!(
                            "for (hi_int {index} = 0; {index} < {count}; {index}++) {items}[{index}] = {seed};"
                        ));
                    }
                    crate::ir::ListSegment::Started(values) => {
                        let written = values.len();
                        if written > 0 {
                            self.line(format!(
                                "if ({written} > {count}) hi_runtime_error({line}, \"定长列表的 started with 写入超过容量\");"
                            ));
                        }
                        for (index, value) in values.iter().enumerate() {
                            let rendered = self.emit_value(value)?;
                            self.line(format!("{items}[{index}] = {rendered};"));
                        }
                    }
                    crate::ir::ListSegment::Ended(values) => {
                        let written = values.len();
                        if written == 0 {
                            continue;
                        }
                        self.line(format!(
                            "if ({written} > {count}) hi_runtime_error({line}, \"定长列表的 ended with 写入超过容量\");"
                        ));
                        let base = self.fresh_temp();
                        self.line(format!("hi_int {base} = {count} - {written};"));
                        for (offset, value) in values.iter().enumerate() {
                            let rendered = self.emit_value(value)?;
                            self.line(format!("{items}[{base} + {offset}] = {rendered};"));
                        }
                    }
                }
            }
            return Ok(format!("(hi_ilist){{ {count}, {items} }}"));
        }
        // `[ ... n ]`：定长零值列表 → `(hi_ilist){ n, hi_list_zeroed(n) }`（旧路径同形）。
        if let crate::ir::ListInit::Sized(len) = init {
            let count = self.emit_value(len)?;
            return Ok(format!("(hi_ilist){{ {count}, hi_list_zeroed({count}) }}"));
        }
        // `[ ... n ] filled with v`：长度 n、每槽 v。
        if let crate::ir::ListInit::Filled { len, value } = init {
            let count = self.emit_value(len)?;
            let item = self.emit_value(value)?;
            return Ok(format!("(hi_ilist){{ {count}, hi_list_filled({count}, {item}) }}"));
        }
        // `[ , , ]`：空槽列表，按元素类型的零值填（旧路径同形：`static hi_int hi_arr_N[] = { 0, 0, 0 };`）。
        if let crate::ir::ListInit::Holes(holes) = init {
            let elements: Vec<String> = holes.iter().map(|_| "0".to_string()).collect();
            let name = match self.arrays.iter().find(|(_, items)| *items == elements) {
                Some((name, _)) => name.clone(),
                None => {
                    let name = format!("hi_arr_{}", self.arrays.len());
                    self.arrays.push((name.clone(), elements.clone()));
                    name
                }
            };
            return Ok(format!("(hi_ilist){{ {}, {name} }}", elements.len()));
        }
        let crate::ir::ListInit::Items(items) = init else {
            return Err(format!("ir_to_c 尚未支持这种列表初始化：{init:?}"));
        };
        // 元素全是列表容器、但**容器不一致**（`[[1.5], [2]]`）：外层 `hi_rlist` 只能
        // 按一个容器解释元素，混合容器必然按错布局读其中一种（LLVM 侧实测静默错值）。
        // 这里给出一条说得清的拒绝，而不是让 `list_kind` 落到整数那一支、报
        // 「还没有 `hi_int` 之外的运行期列表表示」（与 LLVM 侧同一段文案）。
        let mut first_container: Option<String> = None;
        let mut containers_differ = None;
        for item in items {
            let Some(actual) = self.value_ctype_opt(item) else {
                continue;
            };
            if !is_list_container(&actual) {
                continue;
            }
            match &first_container {
                None => first_container = Some(actual),
                Some(first) if *first != actual => {
                    containers_differ = Some(nested_list_elements_disagree(first, &actual));
                    break;
                }
                _ => {}
            }
        }
        if let Some(message) = containers_differ {
            return Err(message);
        }
        // 形态判据与打印分派共用 `list_kind`（见那里的注释：各推一套会让
        // `print([...])` 挑到与产物不符的打印器）。
        match self.list_kind(init) {
            // `[MapEntry(key: …, value: …), …]` → `hi_entries`（并行键值数组，见 map.md）。
            ListKind::Entries => {
                let entries = self.emit_entry_list(items)?.ok_or_else(|| {
                    "ir_to_c 判定这是 MapEntry 列表，但条目生成器不认——两处判据已漂移"
                        .to_string()
                })?;
                return Ok(entries);
            }
            // 元素是 Number / Boolean 的字面量列表 → `hi_vlist`（带标签的值槽列表）。
            // `hi_ilist` 只能存整数、`hi_slist` 只能存指针，这两种类型硬塞进去会
            // 静默改变语义（Number 截断、Boolean 印成 1/0）。
            ListKind::Values(_) => {
                let count = items.len();
                let pool = self.fresh_temp();
                let mut body = format!("hi_val *{pool} = hi_vals({count});");
                // **标签按每个元素自己的真实类型打，不按首元素（= 容器 V）统一。**
                //
                // `List<Number>` 是 Integer / Float 的联合，所以 `[1.5, 2]` 里两个元素的
                // 标签必须不同（FLOAT 与 INT）。照容器 V 一律包成 Float，`2` 就变成
                // `(hi_val){ 2, 0, 2.0, 0 }`——kind 那一刻就定型了，后面「按 kind 打印」
                // 再也印不回 `2`，与解释器的 `[1.5, 2]` 差一层。
                //
                // 与 `box_value` 同一条规则（它就是按传入的 C 类型发标签），这里只是
                // 把「问哪个类型」从首元素改成逐元素，不另写一份判据。
                for (index, item) in items.iter().enumerate() {
                    let item_ty = self.value_ctype(item)?;
                    let rendered = self.emit_value(item)?;
                    let boxed = self.box_value(&item_ty, &rendered)?;
                    body.push_str(&format!(" {pool}[{index}] = {boxed};"));
                }
                return Ok(format!("({{ {body} (hi_vlist){{ {count}, {pool} }}; }})"));
            }
            // 文本列表（`List<Text>`）是 **hi_slist**，不是 hi_ilist：元素是指针数组，
            // 值由 `hi_slist_from(n, arr)` 拼出来（旧路径同一形状与同一套数组命名）。
            ListKind::Texts => {
                // **必须是字面量才走静态数组。** 以前这里不看形态，把 `emit_value` 的
                // 文本直接拼进 file scope 的 `static const char* hi_sarr_N[] = { … };`：
                // `[s]` 于是生成 `{ s }`——`s` 是个局部变量，产物是**非法 C**
                // （`use of undeclared identifier`），而若那个名字恰好与某个 C 全局
                // 同名，就变成**静默绑错值**。非常量元素改走运行期构造。
                //
                // 判据是**元素形态**（全部 `Literal::Text`），不是「拼出来的文本像
                // 不像字面量」——按文本猜会把 `"\""` 之类的转义写法判错。
                if items
                    .iter()
                    .all(|item| matches!(item, Value::Literal(Literal::Text(_))))
                {
                    let mut elements = Vec::new();
                    for item in items {
                        elements.push(self.emit_value(item)?);
                    }
                    let name = format!("hi_sarr_{}", self.arrays.len());
                    self.arrays.push((name.clone(), elements.clone()));
                    return Ok(format!("hi_slist_from({}, {name})", elements.len()));
                }
                return self.emit_list_runtime_texts(items);
            }
            // 记录 / 类元素的列表 → **`hi_rlist`**（元素是堆上记录副本的指针）。
            // C 侧记录是按值传的结构体，而 `hi_rlist.items` 是 `void **`，所以每个元素
            // 都要先装箱（运行时 `hi_record_box`）——与 Map 值槽装记录是同一处运行时。
            //
            // 判据落到**布局表**（记录 / 类），不按「具名类型」一概而论：
            // `[Attack, Defend]`（union 变体）仍是 `hi_ilist`。
            ListKind::Records => {
                let mut boxed = Vec::new();
                for item in items {
                    let ctype = self.value_ctype(item)?;
                    let rendered = self.emit_value(item)?;
                    let holder = self.fresh_temp();
                    boxed.push(format!(
                        "({{ {ctype} {holder} = {rendered}; hi_record_box(sizeof({ctype}), &{holder}); }})"
                    ));
                }
                return Ok(format!(
                    "hi_rlist_from({}, (void *[]){{ {} }})",
                    items.len(),
                    boxed.join(", ")
                ));
            }
            // Map 元素的列表 → **同一个 `hi_rlist`**（`void **`）。
            //
            // `hi_map` 是 24 字节的聚合（`{ len, keys, values }`），既进不了
            // `hi_ilist` 的 `hi_int*` 也进不了 `hi_slist` 的 `const char**`，
            // 所以每个元素同样先 `hi_record_box` 拷一份到堆上。
            //
            // 为什么复用而不是新造一个 `hi_mlist`：`hi_rlist` 的布局只说
            // 「一串指针」，**运行时不需要知道元素是什么**，元素类型只在
            // 「怎么打印 / 怎么解引用」时用到——那件事已经有 `rlist_printers_keys`
            // 一张登记表。新造表示只会让「哪个容器装什么」多一份判据。
            ListKind::Maps => {
                let mut boxed = Vec::new();
                for item in items {
                    let rendered = self.emit_value(item)?;
                    let holder = self.fresh_temp();
                    boxed.push(format!(
                        "({{ hi_map {holder} = {rendered}; hi_record_box(sizeof(hi_map), &{holder}); }})"
                    ));
                }
                return Ok(format!(
                    "hi_rlist_from({}, (void *[]){{ {} }})",
                    items.len(),
                    boxed.join(", ")
                ));
            }
            // 元素是**另一个列表容器**的列表（`[[1, 2], [3]]`）→ 同一个 `hi_rlist`。
            //
            // 容器本身是聚合（`hi_ilist` 是 `{ len, items }`，16 字节），既进不了
            // `hi_ilist` 的 `hi_int *` 也进不了 `hi_slist` 的 `const char **`，
            // 所以每个元素先 `hi_record_box` 拷一份到堆上——与记录 / Map 元素是
            // **同一条装箱路径**（`hi_record_box` 的 size 由元素自己的 C 类型给，
            // 运行时不需要知道它是什么）。
            //
            // 为什么复用而不是新造一个 `hi_llist`：见 `ListKind::Lists` 的说明。
            ListKind::Lists => {
                let mut boxed = Vec::new();
                for item in items {
                    let ctype = self.value_ctype(item)?;
                    let rendered = self.emit_value(item)?;
                    let holder = self.fresh_temp();
                    boxed.push(format!(
                        "({{ {ctype} {holder} = {rendered}; hi_record_box(sizeof({ctype}), &{holder}); }})"
                    ));
                }
                return Ok(format!(
                    "hi_rlist_from({}, (void *[]){{ {} }})",
                    items.len(),
                    boxed.join(", ")
                ));
            }
            // Json 句柄的列表 → 同样复用 `hi_rlist`，但**不装箱**：
            // `hi_json *` 本身就是指针，直接放进 `void **` 即可。
            //
            // 装箱反而会错：`hi_record_box` 会复制那一个指针（8 字节），
            // 得到的二级指针仍能解引用成原来的句柄，但生命周期语义变复杂、
            // 且和 `Map<Text, Json>.values()` 的 `hi_map_values_objs`（不复制）
            // 分家——两者必须同形，否则 `print(xs)` 与 `print(m.values())` 会不同。
            ListKind::Jsons => {
                let mut raw = Vec::new();
                for item in items {
                    // 显式转 `void *`：`hi_json *` 直接进 `void *[]` 在 clang 下
                    // 是「incompatible pointer types」警告，-Werror 环境会红。
                    let rendered = self.emit_value(item)?;
                    raw.push(format!("(void *)({rendered})"));
                }
                return Ok(format!(
                    "hi_rlist_from({}, (void *[]){{ {} }})",
                    items.len(),
                    raw.join(", ")
                ));
            }
            // 整数元素 / 空列表：落到下面的静态整数数组。
            ListKind::Ints => {}
        }
        // **元素必须全是整数字面量**才走静态数组；有任何一个不是（变量 / 字段 /
        // 调用 / 循环变量…）就改走运行期构造。
        //
        // 这条判据以前不存在：`match item { Literal(Int) => …, other => Err }` 把
        // 非常量元素一律拒了，于是 `print([i])` 报「尚未支持该列表元素」，
        // 而 LLVM 腿正常跑——「C 编不过、LLVM 能跑」的反向缺口就是这里。
        let all_literal_ints = items
            .iter()
            .all(|item| matches!(item, Value::Literal(Literal::Int(_))));
        if !all_literal_ints {
            return self.emit_list_runtime_ints(items);
        }
        let mut elements = Vec::new();
        for item in items {
            match item {
                Value::Literal(Literal::Int(value)) => elements.push(value.to_string()),
                // `all_literal_ints` 已保证走不到这里；留着是为了将来加形态时
                // 编译器不逼着重排分支，也避免 `unreachable!` 在生产代码里。
                other => return Err(format!("ir_to_c 尚未支持该列表元素：{other:?}")),
            }
        }
        // 同一份元素列表复用同一个静态数组（旧路径也是按内容去重的，按顺序编号）。
        let name = match self.arrays.iter().find(|(_, items)| *items == elements) {
            Some((name, _)) => name.clone(),
            None => {
                let name = format!("hi_arr_{}", self.arrays.len());
                self.arrays.push((name.clone(), elements.clone()));
                name
            }
        };
        Ok(format!("(hi_ilist){{ {}, {name} }}", elements.len()))
    }

    /// 非常量整数列表 → 运行期构造：**块作用域的数组 + 深拷贝到堆**。
    ///
    /// 生成形态（`let i = 5; print([i, 1])`）：
    ///
    /// ```c
    /// ({ hi_int hi_t1[] = { i, 1 };
    ///    hi_list_clone_fields(2, hi_t1); })
    /// ```
    ///
    /// 三个约束都在这里：
    ///
    /// 1. **不能进 file scope**：元素是运行期表达式（读槽 / 字段 / 调用），
    ///    file scope 的初始值只能是常量表达式——这正是以前那条路写不出来的原因。
    /// 2. **必须拷贝到堆**：`hi_t1` 是**块作用域**数组，语句表达式一结束就失效。
    ///    列表可以从函数返回（`fn f(x: Integer) -> List<Integer> { [x] }`），
    ///    直接把 `(hi_ilist){ 1, hi_t1 }` 交出去就是**悬垂指针**——返回值仍能印对，
    ///    直到那块栈被下一层调用覆盖。所以走 `hi_list_clone_fields`
    ///    （`cbackend_runtime.c:969`）：它 malloc 一份新的 `hi_int*` 再逐项复制
    ///    （内层 `hi_list_clone`，同文件 `:959`），返回的指针活得比这个块久。
    /// 3. **元素只求值一次**：逐项落进数组，而不是在 `hi_list_clone_fields` 的
    ///    实参里重复写表达式。
    ///
    /// 数组名直接用 `fresh_temp` 的 `hi_tN`：它本来就是这个生成器全局唯一的
    /// 临时量编号（下划线路径里的 `hi_t1` 不是另一套命名）。
    fn emit_list_runtime_ints(&mut self, items: &[Value]) -> Result<String, String> {
        let mut elements = Vec::new();
        for item in items {
            // **只放行 C 类型是 `hi_int` 的元素**，其余一律保持拒绝。
            //
            // 能走到这条路径的形态是**封闭**的一小撮：`list_kind` 已经把
            // Entries / Values / Texts / Records 全分走了，剩下的只有「全 Integer」
            // （含 union 变体枚举常量，C 侧同样是 `hi_int`）、「Json 句柄」与
            // 「混合类型」（`[1, b]`）。前者的正主是 `hi_int[]`；后两者塞进去
            // 都能编过——Json 是「指针转整数」的 warning，`int` 是隐式提升成
            // `hi_int`——于是变成**能编译、值错**。而这两种形态解释器本来就会
            // 拒绝（`3: 列表元素类型不一致：先是 Integer，这里是 Boolean`），
            // 后端没有资格比基准更宽松。
            //
            // 嵌套列表（`[[1], [2]]`）的元素是 `hi_ilist`，同样落在这里被拒：
            // 那是两个后端都还不支持的独立缺口，本批只**保持既有拒绝**，不顺手实现。
            if let Some(ty) = self.value_ctype_opt(item) {
                if ty != "hi_int" {
                    return Err(format!(
                        "ir_to_c 尚未支持该列表元素：{item:?}（元素的 C 类型是 {ty}，还没有 `hi_int` 之外的运行期列表表示）"
                    ));
                }
            } else {
                // 类型都推不出来的元素（`null` / 元组 / 无捕获闭包值）同样保持拒绝：
                // 它们以前落的是同一条「尚未支持该列表元素」，现在放过去就是
                // 「能编译、值错」。判据仍是**推不出来就报错**，不猜成 0。
                return Err(format!("ir_to_c 尚未支持该列表元素：{item:?}"));
            }
            elements.push(self.emit_value(item)?);
        }
        let count = elements.len();
        let holder = self.fresh_temp();
        Ok(format!(
            "({{ hi_int {holder}[] = {{ {} }}; hi_list_clone_fields({count}, {holder}); }})",
            elements.join(", ")
        ))
    }

    /// 非常量文本列表 → 运行期构造（理由与 `emit_list_runtime_ints` 逐条相同）。
    ///
    /// 生成形态（`let s = "hi"; print([s])`）：
    ///
    /// ```c
    /// ({ const char* hi_t1[] = { s };
    ///    hi_slist_clone_fields(1, hi_t1); })
    /// ```
    ///
    /// 为什么必须是 `hi_slist_clone_fields`（`cbackend_runtime.c:344`）而不是
    /// `hi_slist_from`：`hi_slist_from`（`:258`）只存指针、**不复制**，
    /// 既会让 `hi_t1` 悬垂（同上一条），也不复制**字符串本身**——而
    /// `clone_fields` 每个元素 `malloc` 一份文本副本。这正是返回值能被安全带出
    /// 这个块的原因（`fn g(s: Text) -> List<Text> { [s] }`）。
    fn emit_list_runtime_texts(&mut self, items: &[Value]) -> Result<String, String> {
        let mut elements = Vec::new();
        for item in items {
            elements.push(self.emit_value(item)?);
        }
        let count = elements.len();
        let holder = self.fresh_temp();
        Ok(format!(
            "({{ const char* {holder}[] = {{ {} }}; hi_slist_clone_fields({count}, {holder}); }})",
            elements.join(", ")
        ))
    }

    /// `[MapEntry(key: …, value: …), …]` → `hi_entries`。`None` = 不是条目列表。
    ///
    /// 键必须是**字符串字面量**：`hi_entries.keys` 是 `const char**`，指向的数组
    /// 要活过这个表达式，所以只能落成文件作用域的 static 表（旧路径同一条约束，
    /// 那里也是「非字符串字面量必须明确拒绝」）。
    fn emit_entry_list(&mut self, items: &[Value]) -> Result<Option<String>, String> {
        let is_entries = !items.is_empty()
            && items.iter().all(|item| {
                matches!(
                    item,
                    Value::Call { callee: Callee::Function { name, .. }, .. }
                        if crate::overload::same_fn_name(name, "MapEntry")
                )
            });
        if !is_entries {
            return Ok(None);
        }
        let mut keys: Vec<String> = Vec::new();
        let mut values: Vec<String> = Vec::new();
        let mut value_ty: Option<String> = None;
        for item in items {
            let Value::Call { args, .. } = item else {
                return Ok(None);
            };
            // `MapEntry(key:, value:)` 的实参按**源码顺序**落成位置实参，
            // 第 1 个是键、第 2 个是值（MIR 里没有形参名，与 map.md 的写法一致）。
            let (Some(key_arg), Some(value_arg)) = (args.first(), args.get(1)) else {
                return Err("MapEntry 需要 key 与 value 两个实参".to_string());
            };
            let Value::Literal(Literal::Text(text)) = &key_arg.value else {
                return Err(
                    "ir_to_c 的 MapEntry 键必须是字符串字面量（键数组是文件作用域的 static）"
                        .to_string(),
                );
            };
            keys.push(Self::escape_c(text));
            let value_ty = match &value_ty {
                Some(ty) => ty.clone(),
                None => {
                    let ty = self.value_ctype(&value_arg.value)?;
                    value_ty = Some(ty.clone());
                    ty
                }
            };
            let rendered = self.emit_value(&value_arg.value)?;
            values.push(self.box_value(&value_ty, &rendered)?);
        }
        let count = keys.len();
        let key_array = match self.entry_keys.iter().find(|(_, items)| *items == keys) {
            Some((name, _)) => name.clone(),
            None => {
                let name = format!("hi_ek_{}", self.entry_keys.len());
                self.entry_keys.push((name.clone(), keys.clone()));
                name
            }
        };
        let pool = self.fresh_temp();
        let mut body = format!("hi_val *{pool} = hi_vals({count});");
        for (index, value) in values.iter().enumerate() {
            body.push_str(&format!(" {pool}[{index}] = {value};"));
        }
        // `MapEntry` 自身只在这条路径上出现：用到才发 typedef（旧路径同一条判据）。
        self.map_entry_typedef = true;
        Ok(Some(format!(
            "({{ {body} (hi_entries){{ {count}, {key_array}, {pool} }}; }})"
        )))
    }

    /// 读一个位置：变量槽、下标（`xs.items[i]`）、字段（`p.x`）。
    fn emit_place(&mut self, place: &Place) -> Result<String, String> {
        match place {
            Place::Slot(slot) => self.resolve_slot(*slot).map_err(|_| {
                format!(
                    "ir_to_c 找不到槽 {:?} 的名字（已登记 {} 个；当前方法上下文见 field_refs）",
                    slot,
                    self.names.len()
                )
            }),
            // `xs[i]` → `(xs.items[i])`：旧路径给下标读包一层括号，产物形状要对齐。
            Place::Index(base, index) => {
                let element = self.index_element_ctype(base);
                let container = self.place_ctype(base);
                // n01：可空标量列表还没有下标取用（`.length` 已有带判空的入口）。
                // 明确拒绝，别让它落到 `{base}.items[...]` 生成 clang 的成员错误。
                if matches!(container.as_deref(), Some("hi_opt_ilist" | "hi_opt_slist")) {
                    return Err("ir_to_c 还不支持对可空列表下标取值：先用 `??` 收敛成非空列表，或改用 `.length`".to_string());
                }
                // 值槽列表的元素 V：**先算**（下面 `emit_place` 会把 base 换成代码串，
                // 而 `vlist_element_ctype_of` 要的是 `Place`）。
                let vlist_element = self.vlist_element_ctype_of(base);
                let base = self.emit_place(base)?;
                let index = self.emit_value(index)?;
                // 记录列表：`hi_rlist.items` 是 `void **`——元素是**指向堆上记录副本的
                // 指针**，所以取出来要先转成记录指针再解引用。取值走运行时的
                // `hi_rlist_get`（越界判据在运行时那一处，不在生成器里重写一遍）。
                //
                // 不加 `const`：`users[0] = User(…)` 的写回也走这里，写进的是那份
                // 堆上副本（记录是值类型，列表里存的就是它自己的副本）。
                if container.as_deref() == Some("hi_rlist") {
                    // `hi_rlist.items` 是 `void **`，但**元素在里面的形态有两种**：
                    //
                    // - 记录 / Map：`emit_list` 用 `hi_record_box` 装箱，`void**` 里是指向
                    //   堆上副本的指针 ⇒ 取值要**解引用**，得到记录 / `hi_map` 值本身。
                    // - Json：**不装箱**（`(void *)(句柄)`，见 `ListKind::Jsons`），
                    //   `void**` 里就是 `hi_json *` 句柄 ⇒ 取值**只做转换、不解引用**。
                    //   照记录那样加 `*(...)` 会把句柄当结构体读（`hi_json` 是 opaque，
                    //   前 8 字节是 kind 标签）⇒ 段错误。
                    let element = element.ok_or_else(|| {
                        "ir_to_c 无法确定这个记录列表的元素类型（只登记在声明处）".to_string()
                    })?;
                    return Ok(match element.as_str() {
                        // Json：句柄本身，**不解引用**。
                        "hi_json*" => format!("(hi_json *)hi_rlist_get({base}, {index})"),
                        // 记录 / Map：装箱了，解引用。
                        _ => format!("(*({element} *)hi_rlist_get({base}, {index}))"),
                    });
                }
                // 值槽列表（`hi_vlist`）：`items` 是 `hi_val*`，元素**不是**载荷。
                // 直接交出 `(xs.items[i])` 会让 `xs[0] + xs[1]` 变成两个结构体相加，
                // clang 报 `used struct type value where scalar is required`。
                //
                // 解箱依据是**声明处的元素 V**（`vlist_element_ctype_of`：
                // `List<Number>` → `hi_float`、`List<Boolean>` → `int`），不是从
                // 使用处的目标类型反推——反推就是猜，猜错只错值不报错。
                // V 拿不到时报错，不兜 `hi_val_int_of`（那会把浮点读成 0）。
                if container.as_deref() == Some("hi_vlist") {
                    let element = vlist_element.ok_or_else(|| {
                        "ir_to_c 无法确定这个值槽列表（hi_vlist）的元素类型：\
                         `List<Number>` / `List<Boolean>` 的 V 只登记在声明处，\
                         请给该容器写上元素类型标注"
                            .to_string()
                    })?;
                    let unboxed = Self::vlist_unbox_of(&element)?.to_string();
                    let slot = self.fresh_temp();
                    return Ok(format!(
                        "({{ hi_vlist {slot} = {base}; {unboxed}(&{slot}.items[{index}]); }})"
                    ));
                }
                // 字节串下标：`hi_bytes.data` 是 `const unsigned char *`，不是 `items`。
                // 越界 / 负下标走运行期错误（ADR 0044 D1 / D7），不返回 0。
                if container.as_deref() == Some("hi_bytes") {
                    return Ok(format!("hi_bytes_get({base}, {index}, 0)"));
                }
                Ok(format!("({base}.items[{index}])"))
            }
            Place::Field(base, name) => {
                // `xs.length` 在 C 里是 `xs.len`（列表/字符串列表的共同字段名），
                // 而记录字段就是字段名本身。按基座的 C 类型区分。
                //
                // **基座不只可能是槽**：`r.items.length` 的基座是 `Place::Field`，
                // `users[0].tags.length` 的基座是 `Place::Index`。只认槽时
                // `base_ty` 恒为 `None`，`.length` 落到末尾的 `{base}.{name}`，
                // 生成 `r.items.length`，clang 报 `no member named 'length' in 'hi_ilist'`。
                //
                // **但不能直接用 `place_ctype`**：它对槽在 `slot_types` 未登记时会回落到
                // `slot_mir_ctype`，而 `Cell` 在 MIR 里是 `Ty::Named("Cell")` → 落成
                // `hi_int`。于是 `i.advance(.after)`（i 是 Cell）走错分支，`29-cells`
                // 的输出从 `0|1|2|2|4|10` 变成 `0||2|2`（实测回归）。
                //
                // 所以按来源分开取：
                //   - 槽：**只查 `slot_types`**（发射期登记的当前值语义），与改动前一致；
                //   - 字段 / 下标：查 `place_ctype`（那里没有"当前值"的概念，
                //     布局与元素类型就是唯一事实）。
                // 基座类型分三种来源，**顺序不能换**：
                //   1. 槽：只查 `slot_types`（发射期登记的当前值语义，与改动前一致）。
                //      回落到 `place_ctype` 会让 `Cell`（MIR 里是 `Ty::Named\("Cell"\)`）
                //      落成 `hi_int`，`i.value` / `i.advance(…)` 全走错分支——
                //      `29-cells` 的输出会从 `0|1|2|2|4|10` 变成 `0||2|2`（实测回归）。
                //   2. **只在 `.length` 上**为字段 / 下标基座补查 `place_ctype`：
                //      `r.items.length` 的基座是 `Place::Field`、`xs[0].tags.length` 是
                //      `Place::Index`，以前一律 `None`，于是 `.length` 落到末尾的
                //      `{base}.{name}`，生成 `r.items.length`，clang 报
                //      `no member named 'length' in 'hi_ilist'`。
                //   3. 其余一律 `None`（保持改动前的行为——`hi_cell` / `hi_url` 这些
                //      不透明句柄的字段读取各有专门分支，不能靠这里的兜底）。
                let base_ty = match &**base {
                    Place::Slot(slot) => self.slot_types.get(&slot.0).cloned(),
                    other if name == "length" => self.place_ctype(other),
                    _ => None,
                };
                // `Result<记录, …>` 的 Ok 载荷在 `.obj` 里，**不在 `.value`**。
                // `lower_try` 把 `expr?` 固定降成 `t.value`，所以这里是唯一能把
                // 「取 Ok 载荷」重定向到记录的地方。`record_result_record_of` 只认
                // 登记过的槽（声明 / `?` 临时槽），拿不到就保持原来的 `.value` 读法。
                if name == "value" {
                    if let Some(record) = self.record_result_record_of(base) {
                        let base = self.emit_place(base)?;
                        return Ok(format!("(*({record} *)({base}.obj))"));
                    }
                }
                // `MapEntry`：`entry.key` 是普通字段；`entry.value` 是 hi_val 值槽，
                // 要按 V 拆箱（外层再取字段 `entry.value.name` 也走这里）。
                if base_ty.as_deref() == Some("MapEntry") {
                    let entry = self.emit_place(base)?;
                    if name == "key" {
                        return Ok(format!("{entry}.key"));
                    }
                    if name == "value" {
                        let value_ty = match &**base {
                            Place::Slot(slot) => self.entry_values.get(&slot.0).cloned(),
                            _ => None,
                        }
                        .ok_or_else(|| "ir_to_c 不知道这个 MapEntry 的值类型".to_string())?;
                        let unboxed =
                            self.unbox_value(&value_ty, &format!("{entry}.value"))?;
                        return Ok(format!("({unboxed})"));
                    }
                }
                // 标准库具名类型的**派生属性**：`t.zone` / `t.unix` / `t.unixMillis`。
                //
                // 它们**不是** `hi_datetime` 的存储字段——C 里只有 `unix_millis` 与
                // `offset_minutes` 两个字段，其余是运行时算出来的。与解释器
                // `eval.rs` 的两个特判（`DateTime.zone` / `DateTime.unix`）同一口径。
                //
                // 以前这里没有这一支：`t.zone` 直发成 `t.zone`，clang 报
                // `no member named 'zone' in 'hi_datetime'`——报错指向 C 代码，
                // 而根因是「派生属性没有落地」。
                //
                // 判型侧（`field_ctype`）有同一张表，两处必须逐条对应。
                if self.place_ctype(base).as_deref() == Some("hi_datetime") {
                    let handle = self.emit_place(base)?;
                    self.used_time = true;
                    return match name.as_str() {
                        "zone" => Ok(format!("hi_time_zone_name({handle})")),
                        "unix" => Ok(format!("hi_time_unix_seconds({handle})")),
                        "unixMillis" => Ok(format!("{handle}.unix_millis")),
                        "offsetMinutes" => Ok(format!("{handle}.offset_minutes")),
                        other => Err(format!(
                            "DateTime 没有属性 `{other}`（派生属性只有 zone / unix / unixMillis / offsetMinutes）"
                        )),
                    };
                }
                // `Url` 句柄的字段读取：**不能**直接拼 `base.name`——`hi_url` 是不透明
                // 结构体，布局只属于 `cbackend_native.c`。走它给出的取值入口，
                // 与判型侧（`field_ctype`）那张表逐项对应。
                //
                // `Option` 字段在这里**不**丢可空信息：`Text?` 取回来是 `hi_opt_str`
                // （`has = 指针非 NULL`），`Integer?` 取回来是 `hi_opt_int`——与 `??` /
                // 打印 / `== null` 的现有路径完全同形。缺席是 NULL，**不是空串**：
                // `"http://a.com/x?"` 的 query 是 `Some("")`，它的 has 是 1。
                // `NetError` 的字段读取：同样是**不透明聚合**（`cbackend_native.c` 的
                // `hi_net_error`），不能拼 `base.name`。三个 `Text` 走
                // `hi_net_error_str_field`，`status` 走与 `hi_opt_int` 同构的聚合。
                //
                // 缺这一支时 `Err(e) => print(e.kind)` 生成 `hi_print_int((*e).kind)`——
                // 判型侧有分支、生成侧没有，clang 报 incompatible pointer to integer。
                if base_ty.as_deref() == Some("hi_net_error *") || base_ty.as_deref() == Some("hi_net_error*") {
                    let handle = self.emit_place(base)?;
                    self.used_native = true;
                    return match name.as_str() {
                        "kind" | "url" | "detail" => Ok(format!(
                            "hi_net_error_str_field({handle}, \"{name}\")"
                        )),
                        // `Integer?`：与 `hi_url` 的 `port` 同一个可选整数聚合。
                        "status" => {
                            let has = self.fresh_temp();
                            let payload = self.fresh_temp();
                            let option = self.fresh_temp();
                            Ok(format!(
                                "({{ hi_opt_int {option}; int32_t {has} = 0; hi_int {payload} = 0; hi_net_error_status_optional_ptr({handle}, &{has}, &{payload}); {option}.has = {has}; {option}.value = {payload}; {option}; }})"
                            ))
                        }
                        other => Err(format!(
                            "NetError 没有字段 `{other}`（只有 kind / url / status / detail；message 是方法）"
                        )),
                    };
                }
                if base_ty.as_deref() == Some("hi_url *") || base_ty.as_deref() == Some("hi_url*") {
                    let handle = self.emit_place(base)?;
                    self.used_native = true;
                    let field = crate::net::url_field_index(name).ok_or_else(|| {
                        format!(
                            "Url 没有字段 `{name}`（字段表见 docs/stdlib/std/net.md：scheme / userinfo / host / port / path / query / fragment）"
                        )
                    })?;
                    return match name.as_str() {
                        // `Text`：直接给指针（句柄内存储，不分配）。
                        "scheme" | "host" | "path" => {
                            Ok(format!("hi_url_str_field({handle}, {field})"))
                        }
                        // `Text?`：落成与 `hi_opt_str` 同构的聚合（`{ has, value }`），
                        // 判据是**指针是否为 NULL**——`Some("")` 的指针非 NULL，因此与缺席不同。
                        "userinfo" | "query" | "fragment" => {
                            let has = self.fresh_temp();
                            let payload = self.fresh_temp();
                            let option = self.fresh_temp();
                            Ok(format!(
                                "({{ hi_opt_str {option}; int32_t {has} = 0; const char *{payload} = 0; hi_url_str_field_optional_ptr({handle}, {field}, &{has}, &{payload}); {option}.has = {has}; {option}.value = {payload}; {option}; }})"
                            ))
                        }
                        // `Integer?`：落成与 `hi_opt_int` 同构的聚合。
                        "port" => {
                            let has = self.fresh_temp();
                            let payload = self.fresh_temp();
                            let option = self.fresh_temp();
                            Ok(format!(
                                "({{ hi_opt_int {option}; int32_t {has} = 0; hi_int {payload} = 0; hi_url_port_field_optional_ptr({handle}, &{has}, &{payload}); {option}.has = {has}; {option}.value = {payload}; {option}; }})"
                            ))
                        }
                        // 判型侧（`field_ctype`）已经挡住了其余名字，这里是兜底而不是猜测。
                        other => Err(format!(
                            "ir_to_c 的 Url 字段表与运行时不一致：{other}"
                        )),
                    };
                }
                // JSON 无类型树句柄：`fields.length` 落成 `hi_json_length_value(fields)`。
                //
                // 必须在下面「指针基座先解引用」**之前**：`hi_json*` 也以 `*` 结尾，
                // 走到那里会变成 `(*fields).length`——对一个不透明类型解引用。
                if is_json_ctype(base_ty.as_deref().unwrap_or("")) {
                    let handle = self.emit_place(base)?;
                    self.used_native = true;
                    return match name.as_str() {
                        "length" => Ok(format!("hi_json_length_value({handle})")),
                        other => Err(format!(
                            "Json 句柄上没有字段 `{other}`（无类型树只有 `length`；取节点用 `at(...)`）"
                        )),
                    };
                }
                // `Text.length` 不是语言的一部分（`text.md` 只有 `count(.in*)`）。
                // 必须在「指针基座先解引用」**之前**拒绝：否则会生成 `(*s).length`，
                // 把一个 C 编译错误留给用户，而真正的问题在语义层。
                if name == "length" && base_ty.as_deref() == Some("const char*") {
                    return Err(crate::check::TEXT_LENGTH_MESSAGE.to_string());
                }
                // `Text.isEmpty` 同理：语言没定义（见 `TEXT_ISEMPTY_MESSAGE`）。
                // 必须在「指针基座先解引用」之前拒绝，否则生成 `(*s).isEmpty`。
                if name == "isEmpty" && base_ty.as_deref() == Some("const char*") {
                    return Err(crate::check::TEXT_ISEMPTY_MESSAGE.to_string());
                }
                // 指针类型的基座要先解引用：`i.value` → `(*i).value`（旧路径同形）。
                let base = self.emit_place(base)?;
                let base = if base_ty
                    .as_deref()
                    .map(|ty| ty.ends_with('*'))
                    .unwrap_or(false)
                {
                    format!("(*{base})")
                } else {
                    base
                };
                // JsonError 的 `position` 在 C 里是「可选整数」聚合：`has_position` 决定
                // 有没有值。直接取 `e.position` 会把「没有位置」印成 0 而不是 null。
                if name == "position" && base_ty.as_deref() == Some("hi_json_error") {
                    return Ok(format!(
                        "(hi_opt_int){{ {base}.has_position, {base}.position }}"
                    ));
                }
                // `Header.length`：条目数。C 里没有这个成员，它等于 `entries.len`
                // （解释器 `net::header_length` 数的是条目表）。
                if name == "length" && base_ty.as_deref() == Some("hi_net_Header") {
                    return Ok(format!("{base}.entries.len"));
                }
                // 容器的 `.length` 在 C 里是 `len` 字段（槽 0）。`hi_entries` 同样是
                // `{ len, keys, values }`——漏了它，`List<MapEntry<K, V>>` 形参的
                // `xs.length` 会落成 `xs.length`，clang 报 `no member named 'length'`。
                //
                // 判据与**判型侧**（`field_ctype`）共用 `container_length_ctype`：
                // 两处各写一份 `matches!` 就是本文件反复出现的「同一事实两份实现」，
                // 而这次的缺陷正是其中一份（判型侧）漏了一整支。
                if name == "length"
                    && base_ty
                        .as_deref()
                        .map(Self::container_length_ctype)
                        .unwrap_or(false)
                {
                    return Ok(format!("{base}.len"));
                }
                // n01：可空标量列表 `.length`：先判 has，null 时由运行时报错；
                // 非空时取载荷的 len。`base` 只求值一次（窗口里落临时量）。
                if name == "length" && matches!(base_ty.as_deref(), Some("hi_opt_ilist" | "hi_opt_slist")) {
                    let ty = base_ty.as_deref().unwrap();
                    let holder = self.fresh_temp();
                    return Ok(format!(
                        "({{ {ty} {holder} = {base}; hi_opt_list_length_fields({holder}.has, {holder}.value.len); }})"
                    ));
                }
                // n08：可空 Map 的 `.length` 同样先判 has；null 走运行时失败，
                // 绝不把缺失载荷的 len 读成 0。
                if name == "length" && base_ty.as_deref() == Some("hi_opt_map") {
                    let holder = self.fresh_temp();
                    return Ok(format!(
                        "({{ hi_opt_map {holder} = {base}; hi_opt_map_length_fields({holder}.has, {holder}.value.len); }})"
                    ));
                }
                Ok(format!("{base}.{name}"))
            }
            Place::Deref(value) => {
                let value = self.emit_value(value)?;
                Ok(format!("(*{value})"))
            }
        }
    }

    fn slot_name(&self, slot: crate::ir::SymbolId, _mir: &Mir) -> Result<String, String> {
        // 闭包体里的捕获量是本帧局部变量，`names` 里那个名字在外层帧（`resolve_slot` 优先）。
        self.resolve_slot(slot)
    }

    /// 一个 `Ty` 若落在记录 / 类的布局表里，返回它在本后端的 C 类型名。
    ///
    /// 「这个具名类型是记录 / 类，还是 union 别名」只有一个判决来源：布局表。
    /// 只看 `Ty::Named` 不够——union 别名（`type Action = Attack | Defend`）
    /// 也是 `Named`，而它在 C 里是 `hi_int`。
    fn record_name_of_ty(&self, ty: &crate::ir::Ty) -> Option<String> {
        let ty = match ty {
            // 嵌套列表没有独立的 C 表示（`List<List<T>>` 两侧都还不支持），
            // 直接说「不是记录」，也避免与 `param_ctype` 互相递归。
            crate::ir::Ty::List(_) => return None,
            crate::ir::Ty::Nullable(inner) => (**inner).clone(),
            other => other.clone(),
        };
        let ctype = self.param_ctype(ty);
        if self.record_layouts.iter().any(|(name, _)| *name == ctype)
            || self.class_layouts.iter().any(|(name, _)| *name == ctype)
        {
            Some(ctype)
        } else {
            None
        }
    }

    fn ctype(&self, ty: Ty) -> String {
        match ty {
            Ty::Int => "hi_int".to_string(),
            Ty::Num => "hi_float".to_string(),
            Ty::Text => "const char*".to_string(),
            // Bytes（ADR 0044 D3）：`typedef struct { hi_int len; const unsigned char *data; } hi_bytes;`
            // 与运行时逐字段一致，也与 LLVM 的 `%hi_bytes = { i64, i8* }` 逐字段一致。
            Ty::Bytes => "hi_bytes".to_string(),
            Ty::Bool => "int".to_string(),
            // `-> None` / 无返回标注的单元类型落成 `void`。
            //
            // 原来缺这一条，落进 `_ => "hi_int"`，于是 `fn noop() -> None {}` 生成
            // `hi_int noop()`——与 `cbackend` 的 `void noop()` 不一致，也让
            // `ir_path_parity` 的逐字节比对在小例上就开始漂。
            Ty::NoneTy => "void".to_string(),
            // Result 落成运行时已有的 hi_result 聚合类型（cbackend_runtime.c 里定义）。
            Ty::Result(..) => "hi_result".to_string(),
            // List / Map / 具名类型：与 `cbackend.rs` 的 `ctype_of_type_node` 同一套映射，
            // 只是拿不到元素类型（IR 的 Ty 只到 List 这一层），统一落成整数列表。
            // `List<Text>` 在 C 里是稀疏列表 hi_slist（指针数组），其余是 hi_ilist。
            // 这条以前一律落 hi_ilist，于是 `let parts = ["ge", "t"]` 声明成 hi_ilist、
            // 却拿到 `hi_slist_from(...)`——C 侧直接报类型不匹配。
            Ty::List(inner) => match *inner {
                Ty::Text => "hi_slist".to_string(),
                _ => "hi_ilist".to_string(),
            },
            Ty::Map(..) => "hi_map".to_string(),
            // 具名类型要分四种，不能一律用名字：
            // - 类 → `hi_cls_<Name>`；
            // - 记录 → 记录名本身（typedef 已发）；
            // - **标准库具名类型**（`DateTime` / `Duration` / `Json` / `Regex`）→
            //   运行时的那份表示，见 `stdlib_named_ctype`；
            // - union 别名（`type Action = Attack | Defend`）→ **`hi_int`**，
            //   因为它在 C 里是枚举常量，没有自己的类型。
            //
            // 前两条由 `param_ctype` 查布局表拦截，走不到这里；走到这里的是
            // 「标准库具名类型」与「union 别名」两种。
            //
            // **这条兜底以前一律给 `hi_int`**，于是凡是被**静态标注**过的
            // 标准库具名类型全部塌成整数：`fn f(x: DateTime)` 的形参、
            // `fn f(j: Json)` 的形参、`record W { at: DateTime }` 的字段、
            // `fn mk() -> DateTime` 的返回值——它们进到方法分派表时接收者是
            // `hi_int`，于是报「尚未支持 `hi_int` 上的方法 toIso」。
            // 而内建调用（`DateTime.now()`）返回的值本来就是对的，
            // 所以 `examples/runnable/17-time.henosis` 一直是绿的，掩盖了这个洞。
            Ty::Named(name) => {
                if let Some(reserved) = net_c_type(name.as_str()) {
                    if self
                        .record_layouts
                        .iter()
                        .any(|(layout, _)| layout == reserved)
                        && !self
                            .record_layouts
                            .iter()
                            .any(|(layout, _)| layout == name.as_str())
                    {
                        return reserved.to_string();
                    }
                }
                stdlib_named_ctype(name.as_str())
                    .unwrap_or("hi_int")
                    .to_string()
            }
            // `T?` 的 C 表示：**标量走可空聚合**（`hi_opt_int` / `hi_opt_str` /
            // `hi_opt_float` / `hi_opt_bool`），其余内层类型暂时仍按内层类型落。
            //
            // 以前这里无条件 `Self::ctype(*inner)`，可空信息在 C 侧整个丢掉：
            // `let a: Integer? = null` 落成 `hi_int a = 0;`，`print(a)` 印 `0`，
            // 而 `a ?? 7` 因为「左值不是可选值」直接把右值**整个丢掉**——三处都是
            // 静默错值。聚合表示与 `ir_to_llvm` 的 `%hi_opt_*`、运行时的
            // `hi_opt_int` 同构，三个后端只有这一份。
            //
            // 内层类型还没有可空表示（记录 / 类 / Json / 列表）：仍按内层类型落，
            // 但那种位置上的 `null` 会**明确报错**（`coerce_to_ctype`），不静默落 0。
            Ty::Nullable(inner) => match Self::optional_scalar(&inner)
                .or_else(|| self.optional_net_aggregate(&inner))
            {
                Some(opt) => opt.to_string(),
                None => self.ctype(*inner),
            },
            // 没有注解（`Ty::Unknown`）：C 侧的既有表示就是整数。这是**显式**的选择，
            // 不是「忘了处理」——无标注的闭包形参 / 返回类型在两个后端都按整数落
            // （`ir_to_llvm::ir_type_of` 的兜底同样是 `i64`）。
            Ty::Unknown => "hi_int".to_string(),
        }
    }

    /// 空容器在目标表示下的全零聚合字面量（`[]` 该长成什么样）。
    ///
    /// 字段顺序与运行时结构逐字段一致（见 `cbackend_runtime.c` 的
    /// `hi_ilist` / `hi_slist` / `hi_vlist` / `hi_rlist` / `hi_entries`）。
    /// `None` = 目标不是列表容器。
    fn empty_container_literal(target: &str) -> Option<&'static str> {
        match target {
            "hi_ilist" => Some("(hi_ilist){ 0, 0 }"),
            "hi_slist" => Some("(hi_slist){ 0, 0 }"),
            "hi_vlist" => Some("(hi_vlist){ 0, 0 }"),
            "hi_rlist" => Some("(hi_rlist){ 0, 0 }"),
            "hi_entries" => Some("(hi_entries){ 0, 0, 0 }"),
            _ => None,
        }
    }
    /// `List<List<T>>` 的**内层容器**（由 T 决定，与 `list_ctype_of_ty` 同一判据）。
    ///
    /// 返回 `None` = 声明的不是嵌套列表，或 T 的容器说不清（那时另有明确拒绝）。
    fn nested_list_inner_container(&self, declared: &Ty) -> Option<&'static str> {
        let Ty::List(inner) = declared else {
            return None;
        };
        let Ty::List(element) = &**inner else {
            return None;
        };
        self.list_ctype_of_ty(element)
    }

    /// 一个值的**静态 MIR 类型**。
    ///
    /// 闸门要看「内层容器」，而 `value_ctype_opt` 只到 C 类型——`hi_rlist` 说不出
    /// 内层是哪个容器。语义类型在这里取：读槽 / 下标 / 字段 / 函数调用 / if
    /// 表达式 / 前导块。**不猜**：拿不到就 `None`，调用方保留现状（不据此拒绝）。
    fn value_static_ty(&self, value: &Value) -> Option<Ty> {
        match value {
            Value::Load(place) | Value::Index(place) => self.place_static_ty(place),
            Value::Field(place) => self.field_declared_ty(place),
            Value::Call {
                callee: Callee::Function { name, .. },
                ..
            } => {
                let actual = self.function_name(name)?;
                self.function_return_tys.get(&actual).cloned()
            }
            Value::Sequence { value, .. } | Value::Comptime { value, .. } => {
                self.value_static_ty(value)
            }
            Value::If {
                then_value,
                else_value,
                ..
            } => self
                .value_static_ty(then_value)
                .or_else(|| self.value_static_ty(else_value)),
            // 用户方法的返回类型在**已规划的方法表**里（`ClassMethod.ret_ty`）。
            // 缺这一支时 `b.get()` 的静态 Ty 拿不到 → 加宽落位按错容器读（P0-S2）。
            Value::Call {
                callee: Callee::Method(name),
                recv: Some(receiver),
                ..
            } => {
                let receiver_ty = self.value_ctype_opt(receiver)?;
                self.class_method_ty(&receiver_ty, name).cloned()
            }
            // 闭包调用：返回类型只在闭包声明上（有标注才有）。
            Value::Call {
                callee: Callee::Closure { id, .. },
                ..
            } => self.closure_ret_tys.get(&id.0).cloned(),
            _ => None,
        }
    }

    /// 类 / 记录 extend 上用户方法的**声明返回类型**（`Ty`）。
    ///
    /// 与 `class_method_ret`（只答 C 类型）同一套查法：接收者类型 + 折叠后的方法名。
    fn class_method_ty(&self, receiver_ty: &str, method: &str) -> Option<&crate::ir::Ty> {
        self.class_methods
            .iter()
            .find(|candidate| {
                let expected = if candidate.is_class {
                    format!("hi_cls_{}", candidate.owner)
                } else {
                    candidate.owner.clone()
                };
                crate::overload::same_fn_name(&candidate.name, method) && expected == receiver_ty
            })
            .map(|candidate| &candidate.ret_ty)
    }

    /// 读位置的静态 MIR 类型（`value_static_ty` 的一半）。
    fn place_static_ty(&self, place: &Place) -> Option<Ty> {
        match place {
            Place::Slot(slot) => self.slot_mir_types.get(&slot.0).cloned(),
            Place::Field(..) => self.field_declared_ty(place),
            Place::Index(base, _) => match self.place_static_ty(base)? {
                Ty::List(inner) => Some((*inner).clone()),
                _ => None,
            },
            Place::Deref(value) => self.value_static_ty(value),
        }
    }

    /// **嵌套列表的容器一致性闸门**（P0：静默错值）。
    ///
    /// `declared` 是写下来的声明类型，`value` 是落到该位置的值。两者都指向
    /// 「外层是列表、内层也是列表」时，核对**值的实际内层容器**必须等于声明要求的
    /// 那个：
    ///
    /// - 字面量：逐个核**每个内层元素**实际发出的容器（不是只看首个——
    ///   `[[1.5], [2]]` 的首个是 `hi_vlist`、第二个是 `hi_ilist`）；
    /// - `if` / `match`：逐支用同一个 `declared` 递归；
    /// - 其余（读槽 / 字段 / 下标 / 函数调用）：取 `value_static_ty` 的**静态 Ty**，
    ///   用 `list_ctype_of_ty(元素类型)` 算它实际的内层容器。
    ///
    /// **非字面量来源必须走静态 Ty**：以前这里对非字面量直接 `Ok(())` 放行，
    /// 于是 `let a: List<List<Integer>>; let xs: List<List<Number>> = a`、
    /// `= g()`、`f(a)`、`R(xs: a)`、`return a`、`xs = a`、`if … then a else …`
    /// 八类有效程序全部**静默错值**（解释器印 `[[1]]`，C 印指针、LLVM 印 `[[0]]`）。
    /// 闭包的体尾（`closure_tails` 快照）是不是**嵌套列表**（容器 `hi_rlist`）。
    ///
    /// 用来判「未标注返回、但体尾发的是嵌套列表」——那正是 `hi_int` 返回类型 +
    /// `hi_rlist` 尾值的非法 C 组合。
    fn closure_tail_is_nested_list(&self, id: u32) -> bool {
        self.closure_tails
            .get(&id)
            .and_then(|tail| tail.as_ref())
            .and_then(|tail| self.value_ctype_opt(tail))
            .as_deref()
            == Some("hi_rlist")
    }

    fn check_nested_list_value(&self, declared: &Ty, value: &Value) -> Result<(), String> {
        let Some(expected) = self.nested_list_inner_container(declared) else {
            return Ok(());
        };
        // 闭包返回嵌套列表但**没有标注返回类型**（`Ty::Unknown`）：闸门拿不到内层
        // 容器。不能放行（会按错容器读），也不能猜——统一要求补标注。
        if let Value::Call {
            callee: Callee::Closure { id, .. },
            ..
        } = value
        {
            if !self.closure_ret_tys.contains_key(&id.0) && self.closure_tail_is_nested_list(id.0) {
                return Err(unannotated_closure_nested_list());
            }
        }
        // 分支形态：`if` 的结果类型就是两支的类型，所以两支各自都要与声明一致。
        match value {
            Value::If {
                then_value,
                else_value,
                ..
            } => {
                self.check_nested_list_value(declared, then_value)?;
                return self.check_nested_list_value(declared, else_value);
            }
            Value::Match { arms, .. } => {
                for arm in arms {
                    match &arm.body {
                        crate::ir::MatchBody::Value(value) => {
                            self.check_nested_list_value(declared, value)?
                        }
                        crate::ir::MatchBody::Block(block) => {
                            if let Some(value) = &block.tail {
                                self.check_nested_list_value(declared, value)?;
                            }
                        }
                    }
                }
                return Ok(());
            }
            Value::Sequence { value, .. } | Value::Comptime { value, .. } => {
                return self.check_nested_list_value(declared, value);
            }
            _ => {}
        }
        if let Value::List {
            items: crate::ir::ListInit::Items(elements),
            ..
        } = value
        {
            // **先判「元素之间是否一致」，再判「是否等于声明」**：两条都可以拒绝，
            // 但先报「不一致」能让 C / LLVM 对同一个程序给出同一类理由（LLVM 的闸门
            // 在发射字面量之前跑，看不到 `list_kind` 那条「混合容器」判据）。
            let mut first: Option<String> = None;
            let mut actuals = Vec::new();
            for element in elements {
                let Some(actual) = self.value_ctype_opt(element) else {
                    continue;
                };
                match &first {
                    None => first = Some(actual.clone()),
                    Some(head) if *head != actual => {
                        return Err(nested_list_elements_disagree(head, &actual));
                    }
                    _ => {}
                }
                actuals.push(actual);
            }
            for actual in actuals {
                if actual != expected {
                    return Err(nested_list_container_mismatch(expected, &actual));
                }
            }
            return Ok(());
        }
        // **非字面量来源**：取静态 Ty，按 `list_ctype_of_ty(元素类型)` 算实际容器。
        let Some(ty) = self.value_static_ty(value) else {
            return Ok(());
        };
        let Ty::List(inner) = ty else {
            return Ok(());
        };
        let Ty::List(element) = &*inner else {
            return Ok(());
        };
        let Some(actual) = self.list_ctype_of_ty(element) else {
            return Ok(());
        };
        if actual != expected {
            return Err(nested_list_container_mismatch(expected, &actual));
        }
        Ok(())
    }


    /// `List<T>` 的 C 表示形态（`hi_ilist` / `hi_slist` / `hi_vlist` / `hi_rlist`）。
    ///
    /// **这是签名侧的唯一判据**，与字面量侧的 `list_kind` / `list_ctype` 是
    /// 「同一张判据的两半」：
    ///
    /// - 重叠的部分必须给出同一个答案——两边的**元素类别 → 容器**映射都落在
    ///   `map_value_kind`（本文件 123 行的唯一判决点）上，这里只做
    ///   「类别 → 容器名」的接续，不另认一遍类型名；
    /// - **不能合并成一个函数**：`list_kind` 手里是 `ListInit`，它能看见
    ///   `Ints` 那一支真正的来源（空列表 / 定长 / 空槽 / 分段），以及 `Values`
    ///   要的元素 C 类型（`hi_val` 打包用）；这些信息 `Ty` 里根本不存在。
    ///   反过来，签名侧手上没有字面量。所以是「共用判决层、两个入口」。
    ///
    /// `None` = `Ty` 说不清（`List<?>` / 未知元素类型）；调用方沿用 `ctype`
    /// 的既有兜底（`hi_ilist`），不在这里猜。
    ///
    /// `List<MapEntry<K, V>>` 是**并行键值数组**（`hi_entries`，见 map.md），
    /// 必须在 `map_value_kind` 之前拦下：那个函数把一切具名类型归成 `Record`，
    /// 会让条目列表错落成 `hi_rlist`。
    ///
    /// `Ty` 里它确实只剩名字：`lower::ty_of_annotation` 对 `MapEntry<K, V>` 只保留
    /// 基名（`Ty::Named("MapEntry")`，children 被忽略），K / V 已丢失。这**不影响
    /// 签名**——`hi_entries` 是无元素类型的并行键值数组（`{ len, keys, values }`），
    /// 实参由字面量自己的构造参数生成（`emit_entry_list`）。
    fn list_ctype_of_ty(&self, inner: &crate::ir::Ty) -> Option<&'static str> {
        if matches!(inner, crate::ir::Ty::Named(name) if name == "MapEntry") {
            return Some("hi_entries");
        }
        // **元素本身是列表**（`List<List<T>>`）：外层是 `hi_rlist`（元素是装箱的
        // 容器副本）。装箱不需要知道内层是哪种容器，所以这里**不下钻**——
        // 内层容器由 `rlist_printer_key_of_ty` 在需要打印 / 解引用时再问一次。
        if matches!(inner, crate::ir::Ty::List(_)) {
            return Some("hi_rlist");
        }
        Some(match map_value_kind(inner)? {
            // Number / Boolean 只能进带标签的值槽列表（`hi_val` 池）。
            MapValueKind::Num | MapValueKind::Bool => "hi_vlist",
            MapValueKind::Text => "hi_slist",
            // 只有**布局表里有**的记录 / 类才是 `hi_rlist`（元素是堆上副本的指针）。
            // union 别名（`List<Action>`）同样是「具名类型的列表」，但它在 C 里是
            // `hi_int` 的列表——按 `Ty::Named` 一概而论会静默改变语义。
            MapValueKind::Record => {
                if self.record_name_of_ty(inner).is_some() {
                    "hi_rlist"
                } else {
                    "hi_ilist"
                }
            }
            // `List<Json>` 的既有产物仍是整数列表（`list_kind` 不认 Json，落到
            // 整数那一支）；保持同形，改它属于另一件事。
            MapValueKind::Int | MapValueKind::Json => "hi_ilist",
            // n10：Map 元素的列表在签名侧沿用既有行为（字面量侧由 list_ctype 判
            // 成 hi_rlist）；这里不借新变体顺带改 List<Map> 的签名口径。
            MapValueKind::Map => return None,
        })
    }

    /// 形参 / 返回值用的 C 类型：在 `ctype` 之上补「记录名与类名」两种具名类型。
    ///
    /// `ctype` 拿不到布局表，所以具名类型一律落成 `hi_int`（union 别名的正确形态）。
    /// 类与记录在这里按表修正——它们是 typedef 出来的真实类型。
    fn param_ctype(&self, ty: crate::ir::Ty) -> String {
        // **先处理可空**：标量 `T?` 落成 `hi_opt_*`（见 `ctype` 的
        // `Ty::Nullable` 分支）；其余内层类型仍按下层类型落，而布局修正这一步
        // 只认裸的 `Ty::Named`。
        // 不剥的话 `fn hi(u: User?)` 会落进 `ctype` 的 `Ty::Named => hi_int` 兜底，
        // 形参声明成整数，函数体里 `u.name` 就是 clang 的
        // `member reference base type 'hi_int' is not a structure or union`——
        // 也就是「生成的代码编译不过」，不是一句明确的不支持报错。
        if let crate::ir::Ty::Nullable(inner) = ty {
            if let Some(opt) = Self::optional_scalar(&inner)
                .or_else(|| self.optional_net_aggregate(&inner))
            {
                return opt.to_string();
            }
            return self.param_ctype(*inner);
        }
        // `List<T>` 的 C 表示由**元素类型**决定（`hi_ilist` / `hi_slist` /
        // `hi_vlist` / `hi_rlist` / `hi_entries`），判据只有一份：`list_ctype_of_ty`。
        //
        // 以前这里只认 `List<记录>`（`hi_rlist`），其余经 `ctype` 一律落 `hi_ilist`：
        // `fn show(xs: List<Number>)` 声明成 `hi_ilist`，而调用点的 `[1.5, 2.5]`
        // 发的是 `hi_vlist`——C 侧 `passing 'hi_vlist' to parameter of incompatible
        // type 'hi_ilist'`。`List<Boolean>` 同形（`List<MapEntry<K, V>>` 另议，见
        // `list_ctype_of_ty` 的说明）。
        if let crate::ir::Ty::List(inner) = &ty {
            if let Some(ctype) = self.list_ctype_of_ty(inner) {
                return ctype.to_string();
            }
        }
        if let crate::ir::Ty::Named(name) = &ty {
            let class_name = format!("hi_cls_{name}");
            if self.class_layouts.iter().any(|(layout, _)| *layout == class_name) {
                return class_name;
            }
            if self.record_layouts.iter().any(|(layout, _)| layout == name) {
                return name.clone();
            }
            // 内建 net 记录占保留名 `hi_net_*`（用户声明同名 record 时上面那条先返回用户名）。
            if let Some(reserved) = net_c_type(name) {
                if self
                    .record_layouts
                    .iter()
                    .any(|(layout, _)| layout == reserved)
                {
                    return reserved.to_string();
                }
            }
        }
        // `Result<Ok, Err>` 的 C 聚合**由载荷决定**，不是一律 `hi_result`。
        //
        // `fn f() -> Result<DateTime, TimeError>` 的返回类型原先落成 `hi_result`
        // （`ctype` 的 `Ty::Result(..) => "hi_result"`），而 `DateTime.parse` 给出的是
        // `hi_dt_result`——`?` 传播当场撞上「类型不一致」，`switch` 的 `Ok(t)` 绑定
        // 也会拿到 `hi_int` 载荷。三种载荷各错一次（`hi_dt_result` /
        // `hi_regex_result` / `hi_json_result`）。
        //
        // 判据与 `ir_to_llvm::result_aggregate_of_tys` **同一套**：先看错误类型
        // （最稳的一维），再看 Ok 载荷。两处各写一份就是漂移的来源。
        if let crate::ir::Ty::Result(ok, err) = &ty {
            return self.result_ctype_of(ok, err).to_string();
        }
        self.ctype(ty)
    }

    /// 语言层 `T?` 的 C 聚合类型（标量四种）。
    ///
    /// `None` = 这个内层类型还没有可空表示：`T?` 仍然按内层类型落，可空信息在
    /// C 侧丢失（见 `ctype` 的 `Ty::Nullable` 分支）。那种位置上出现 `null`
    /// 会**明确报错**（见 `coerce_to_ctype`），不再静默落成 `0`。
    fn optional_scalar(inner: &Ty) -> Option<&'static str> {
        match inner {
            Ty::Int => Some("hi_opt_int"),
            Ty::Text => Some("hi_opt_str"),
            Ty::Num => Some("hi_opt_float"),
            Ty::Bool => Some("hi_opt_bool"),
            // Bytes?（ADR 0044 D3）：载荷是 hi_bytes 聚合。
            Ty::Bytes => Some("hi_opt_bytes"),
            // n01：只收标量元素的两种列表（Integer / Text）。
            // 其余列表（Number / Boolean / 记录 / 嵌套列表）与 Map 的可空版本
            // 由 `reject_unsupported_nullable_containers` 明确拒绝。
            Ty::List(elem) => match &**elem {
                Ty::Int => Some("hi_opt_ilist"),
                Ty::Text => Some("hi_opt_slist"),
                _ => None,
            },
            // n08：标量值的 Map<Text, V>?（判据与共享闸门同一份）。
            Ty::Map(..) if is_supported_nullable_map(inner) => Some("hi_opt_map"),
            _ => None,
        }
    }

    /// 可选聚合 → 载荷的 C 类型；非可选类型返回 `None`。
    ///
    /// 与 `cbackend_runtime.c` 的 `hi_opt_int` / `hi_opt_str` / `hi_opt_float` /
    /// `hi_opt_bool` **逐字段一致**（`{ int has; <载荷> value; }`），也与
    /// `ir_to_llvm` 的 `%hi_opt_*` 同构——三个后端只有这一份可空表示。
    fn optional_payload(ctype: &str) -> Option<&'static str> {
        match ctype {
            "hi_opt_int" => Some("hi_int"),
            "hi_opt_str" => Some("const char*"),
            "hi_opt_float" => Some("hi_float"),
            "hi_opt_bool" => Some("int"),
            // 值槽列表的取值 / 最小 / 最大：载荷本身就是带标签的值槽
            // （Number 的 Integer/Float 联合不能压成一个标量）。
            "hi_opt_val" => Some("hi_val"),
            // n01：可空标量列表的载荷就是列表聚合本身。
            "hi_opt_ilist" => Some("hi_ilist"),
            "hi_opt_slist" => Some("hi_slist"),
            // Bytes?（ADR 0044 D3）。
            "hi_opt_bytes" => Some("hi_bytes"),
            // n08：可空 Map 的载荷就是 Map 聚合本身。
            "hi_opt_map" => Some("hi_map"),
            // 三个 net 记录字段的新可空聚合载荷。
            "hi_opt_url" => Some("hi_url *"),
            "hi_opt_header" => Some("hi_net_Header"),
            "hi_opt_tls" => Some("hi_net_Tls"),
            "hi_opt_duration" => Some("hi_duration"),
            _ => None,
        }
    }

    /// 把一段已生成的 C 表达式落进**目标 C 类型**：可空目标要包成 `{ has, 载荷 }`。
    ///
    /// 这是 `T?` 类型链的最后一环：声明 / 赋值 / `return` / 实参 / 字段初值都走它，
    /// **不许各写一份**——同一类转换分散成几份，就是今天反复出现的两处漂移。
    ///
    /// - `null`（以及「没有初值」）→ `{ 0, 0 }`；
    /// - 已经是同一个可选聚合 → 原样（`a = b` 两侧都 `Integer?`）；
    /// - 其余 → `{ 1, (载荷类型)(code) }`。
    ///
    /// 目标不是可选类型、值却是 `null`：**报错**。退化成 `0` 正是本缺陷的原始形态
    /// （`Integer? = null` 静默印 `0`）。
    fn coerce_to_ctype(
        &mut self,
        target: &str,
        value: Option<&Value>,
        code: String,
    ) -> Result<String, String> {
        // 源的**语义形态**（这个值在语言层是不是可空值）。
        //
        // 判据必须走 `value_optional_ctype`，不能只看 `value_ctype_opt`：
        // `Map.get` 的发射形态是裸载荷（`hi_int`），语义形态却是 `Integer?`。
        // 只比 C 类型串就会把「可空来源」与「本来就是裸载荷」混成一类——
        // 这是今天第三次「判据太松」（前两次：`T?` 按内层类型表示、`mir.globals` 补查）。
        // **判据要同时看两样：发射形态 + 可空性。**
        // `Json?` 的缺席用**空指针**表示（见 `emit_call` 的 `at` 分支）：
        // `null` 落进 Json 句柄目标就是空指针，而 `Json.Constants.Null` 走的是
        // 真实节点（`hi_json_null_value()`），两者不是一回事。
        //
        // 只对 `null` 字面量生效：显式的空指针不是「没有值」的另一种写法，
        // 是它唯一的写法——C 里没有第二个可用的表示。
        if is_json_ctype(target)
            && matches!(value, Some(Value::Literal(crate::ir::Literal::Null)))
        {
            self.used_native = true;
            return Ok("0".to_string());
        }
        let source_optional = value.and_then(|value| self.value_optional_ctype(value));
        let source_ctype = value.and_then(|value| self.value_ctype_opt(value));
        let Some(payload) = Self::optional_payload(target) else {
            // ---- 目标不是可空类型 ----
            if matches!(value, Some(Value::Literal(crate::ir::Literal::Null))) {
                return Err(format!(
                    "ir_to_c 还没有 {target} 的可空表示（目前只支持 Integer? / Text? / Number? / \
                     Boolean?）：这是 `null` 落不进的目标类型，退回 0 会静默印成零值"
                ));
            }
            // **可空值不能当非空用**（0024「可空值」、tour.md「可空值只有三条路」：
            // `??` 兜底 / `?.` 安全访问 / 判空后的流敏感收敛，没有隐式解包）。
            //
            // 这里以前是静默穿过：`var b = 0; b = m.get(key: "zzz")` 解释器印
            // `null`、C 侧印 `0`——退出码 0、有产物，只是答案是错的。
            if let Some(source) = &source_optional {
                return Err(format!(
                    "ir_to_c 的类型不符：`{target}` 不是可空类型，而这里给的是一个可空值（`{source}`）。\
                     可空值不能当非空用（见 docs/decisions/0024-type-system.md）：\
                     用 `??` 给缺省值，或先判空再取用"
                ));
            }
            // 空列表字面量 `[]`：目标容器由**元素类型**决定（`hi_vlist` /
            // `hi_slist` / `hi_rlist` / `hi_entries`），而 `emit_list` 对空列表
            // 只能发「整数列表」那一支——字面量里没有元素可判类别，`list_kind`
            // 的 `Ints` 兜底正是为它留的。
            //
            // 这里按**目标容器**重发一句全零聚合。判据是「值为空」这一条硬信息，
            // 不是猜：len = 0 的容器只有 len 字段有意义（`hi_entries` 多一个键数组，
            // 同样零值），五种表示在这个前提下等价。
            if source_ctype.as_deref() != Some(target) {
                if let Some(empty) = Self::empty_container_literal(target) {
                    if let Some(Value::List {
                        items: crate::ir::ListInit::Items(items),
                        ..
                    }) = value
                    {
                        if items.is_empty() {
                            return Ok(empty.to_string());
                        }
                    }
                }
            }
            // 列表**元素加宽**：整数列表喂给数值列表（`List<Integer>` → `List<Number>`）。
            //
            // 语言层明确承诺了这一条（`check.rs` 的 `is_sub_vty`：
            // `(Vty::List(a), Vty::List(b)) => is_sub_vty(a, b)`），解释器也真的能跑；
            // 但两个 C 表示不同——整数列表是 `hi_ilist`（元素是裸 `hi_int`），
            // 数值列表是 `hi_vlist`（元素是带标签的 `hi_val`）。所以落位时**必须
            // 逐元素包装**，直接把 `hi_ilist` 传过去只会得到
            // `passing 'hi_ilist' to parameter of incompatible type 'hi_vlist'`。
            //
            // 包装交给运行时（`hi_vlist_of_ilist`），标签与 Map 值槽同一套规则
            // （Integer → `HI_VAL_INT`，见 `box_value`）——生成侧不自己拼标签。
            //
            // 两条判据**都对上**才动手：目标的容器是 `hi_vlist`，源的发射形态是
            // `hi_ilist`。源本来就是数值列表（`hi_vlist`）时下面的「同型原样」会接住。
            if target == "hi_vlist" && source_ctype.as_deref() == Some("hi_ilist") {
                let holder = self.fresh_temp();
                return Ok(format!(
                    "({{ hi_ilist {holder} = {code}; hi_vlist_of_ilist({holder}.len, {holder}.items); }})"
                ));
            }
            // 值槽结果（hi_vlist 的 sum / product）落到标量目标：按**值的真实标签**
            // 宽读。`let n: Number = xs.sum()` 因此取到 3 或 3.5，与打印同一条判据
            // （hi_val_number_of 对 Integer / Float 两种标签都读得进）。
            if source_ctype.as_deref() == Some("hi_val") {
                let reader = match target {
                    "hi_float" => "hi_val_number_of",
                    "hi_int" => "hi_val_int_of",
                    // Boolean 的载荷在 C 里是 int。
                    "int" => "hi_val_bool_of",
                    other => {
                        return Err(format!(
                            "ir_to_c 还不能把 hi_val 结果落进 {other}（只支持 Number / Integer / Boolean）"
                        ))
                    }
                };
                let holder = self.fresh_temp();
                return Ok(format!(
                    "({reader}(&({{ hi_val {holder} = {code}; {holder}; }})))"
                ));
            }
            return Ok(code);
        };
        match value {
            Some(Value::Literal(crate::ir::Literal::Null)) | None => {
                // 聚合载荷的零值不能写 `{ 0, 0 }`（hi_ilist / hi_slist 是嵌套
                // 聚合，必须按 default_return 逐层给零值）。标量载荷的产物与
                // 以前逐字节相同（default_return 对 hi_opt_int 等给的正是 { 0, 0 }）。
                Ok(self.default_return(target))
            }
            Some(value) => {
                // 「同型原样」= **C 类型串相同 且 可空性相同**。
                // 两样都对上才是真的同一个可选聚合，否则下面按语义重新落位。
                if source_ctype.as_deref() == Some(target)
                    && source_optional.as_deref() == Some(target)
                {
                    return Ok(code);
                }
                if let Some(source) = &source_optional {
                    if source != target {
                        return Err(format!(
                            "ir_to_c 的类型不符：目标是可空类型 `{target}`，而这里给的可空值是 `{source}`"
                        ));
                    }
                    // 语义同型、但发射形态是裸载荷（`Map.get`）：按**可选形态重新求值**，
                    // 让 `has` 取到 `hi_map_try_get_ptr` 的命中标志（`emit_option_value`）。
                    //
                    // 丢弃刚拿到的 `code` 是安全的：`emit_value` 只返回字符串、不改发射流，
                    // 这里整段替换成重新求值的那一份，运行时**只求值一次**。
                    return self.emit_option_value(value, target);
                }
                // ---- 目标可空，而值是「分支汇合」形态 ----
                //
                // `let x: Integer? = if false then 1 else null` 以前走到下面那条兜底：
                // 整条 if 表达式先被求成 `hi_int`（`else null` 落 `0`），再包成
                // `{ 1, 0 }`——**`has` 恒为 1**，于是 `print(x)` 印 0、`x ?? 7`
                // 也因为"有值"而返回 0。两处静默错值。
                //
                // 兜底那条判据本身没错，错在它把"已求值的标量"套进聚合：对 `If` / `Match`
                // 而言值根本还没落位，目标必须**下传到分支汇合**，让每一支各自走本函数。
                // 这正是 `emit_option_value` 处理 `Map.get` 的同一条思路（重新求值，
                // 而不是把错形状包起来）：`emit_value` 对 `If` / `Match` 只返回字符串、
                // 内部已 drain 临时语句，所以重发不会产生重复求值。
                match value {
                    Value::If {
                        cond,
                        then_value,
                        else_value,
                        ..
                    } => return self.emit_if_value(cond, then_value, else_value, Some(target)),
                    Value::Match { scrutinee, arms, .. } => {
                        return self.emit_match_value(scrutinee, arms, Some(target))
                    }
                    _ => {}
                }
                // 载荷是**指针**（`hi_opt_str` 的 const char*、`hi_opt_url` 的 hi_url*）：
                // 运行期 NULL 必须落成 has=0，否则解释器的 null 会被包成「有值、载荷为空」，
                // 于是 `== Tls()` / `== null` / `??` 全错（net-review F1）。
                // 判据与 `Header.get` 那条同源：指针非 NULL 才算有值。
                if Self::optional_payload(target).is_some_and(|payload| payload.ends_with('*')) {
                    let payload = Self::optional_payload(target).unwrap();
                    let payload_code = self.coerce_to_ctype(payload, Some(value), code)?;
                    let holder = self.fresh_temp();
                    return Ok(format!(
                        "({{ {payload} {holder} = {payload_code}; ({holder} ? ({target}){{ 1, {holder} }} : ({target}){{ 0, 0 }}); }})"
                    ));
                }
                // n01：可空列表的载荷是**聚合**，C 不允许把聚合强转换成类型名
                // （`(hi_ilist)(code)` 是约束违规）。落位走载荷目标的同一条
                // `coerce_to_ctype`（含 `[]` 的容器换壳），再包成 `{ 1, 载荷 }`。
                if target == "hi_opt_ilist"
                    || target == "hi_opt_slist"
                    || target == "hi_opt_bytes"
                    || target == "hi_opt_map"
                    || target == "hi_opt_url"
                    || target == "hi_opt_header"
                    || target == "hi_opt_tls"
                    || target == "hi_opt_duration"
                {
                    let payload = Self::optional_payload(target).unwrap();
                    let payload_code = self.coerce_to_ctype(payload, Some(value), code)?;
                    return Ok(format!("({target}){{ 1, {payload_code} }}"));
                }
                Ok(format!("({target}){{ 1, ({payload})({code}) }}"))
            }
        }
    }

    /// `return <值>`：返回类型是可空标量时按聚合落位（见 `coerce_to_ctype`）。
   fn emit_return_value(&mut self, value: &Value) -> Result<(), String> {
        // 嵌套列表返回值：函数声明的内层容器必须与返回的字面量一致（见
        // `check_nested_list_value`）。
        if let Some(declared) = self.current_return_ty.clone() {
            self.check_nested_list_value(&declared, value)?;
        }
       let code = self.emit_value(value)?;
        let code = match self.current_return.clone() {
            Some(target) => self.coerce_to_ctype(&target, Some(value), code)?,
            None => code,
        };
        self.line(format!("return {code};"));
        Ok(())
    }

    /// `x == null` / `x != null`：判可选聚合的 `has`，不是拿载荷与 0 比。
    ///
    /// 旧产物是 `(a == 0)`：`Integer? = null` 时巧合为真、`Integer? = 5` 时
    /// `5 == 0` 恰好也为假，但那是**载荷**在与零比较，不是「有没有值」；
    /// `Text?` 上更是拿指针与 0 比。可空有了聚合表示，判据必须落到 `has` 上。
    fn emit_null_compare(
        &mut self,
        op: BinOp,
        left: &Value,
        right: &Value,
    ) -> Result<Option<String>, String> {
        let other = match (left, right) {
            (Value::Literal(crate::ir::Literal::Null), other) => other,
            (other, Value::Literal(crate::ir::Literal::Null)) => other,
            _ => return Ok(None),
        };
        let Some(ty) = self.value_ctype_opt(other) else {
            return Err(format!(
                "ir_to_c 无法判断与 null 比较的那个值的 C 类型：{other:?}"
            ));
        };
        // n10：`Map<Text, Map<…>>.get` 的发射形态是裸 hi_map，语义却是
        // `Map<Text, V>?`（hi_opt_map）。判空要看可选语义 → 构造 has + 载荷。
        let optional_map_get = ty != "hi_opt_map"
            && self.value_optional_ctype(other).as_deref() == Some("hi_opt_map");
        let ty = if optional_map_get {
            "hi_opt_map".to_string()
        } else {
            ty
        };
        // `Json?` 的判空：缺席用**空指针**表示（见 `emit_call` 的 `at` 分支）。
        // 与 `Json.Constants.Null` 的真实节点不冲突——后者是非空指针，比较结果是
        // 「不是 null」，与解释器 `Value::Json(Json::Null) is null == false` 一致。
        if is_json_ctype(&ty) {
            let code = self.emit_value(other)?;
            let compare = if op == BinOp::Eq { "==" } else { "!=" };
            self.used_native = true;
            return Ok(Some(format!("(({code}) {compare} 0)")));
        }
        if Self::optional_payload(&ty).is_none() {
            return Err(format!(
                "ir_to_c 只能把 null 与可空值比较，`{ty}` 不是可空类型"
            ));
        }
        // 三个 net 记录的新可空聚合（url/header/tls/duration）：直接读聚合的 has。
        // 用语句表达式落一次临时量，避免把带副作用的 `code` 求值两遍。
        if matches!(
            ty.as_str(),
            "hi_opt_url" | "hi_opt_header" | "hi_opt_tls" | "hi_opt_duration"
        ) {
            let code = if optional_map_get {
                self.emit_option_value(other, "hi_opt_map")?
            } else {
                self.emit_value(other)?
            };
            let wanted = if op == BinOp::Eq { 0 } else { 1 };
            let tmp = self.fresh_temp();
            return Ok(Some(format!(
                "({{ {ty} {tmp} = {code}; ({tmp}.has == {wanted}); }})"
            )));
        }
        let Some(has) = Self::optional_has_fn(&ty) else {
            return Err(format!("ir_to_c 没有 {ty} 的判空入口"));
        };
        let code = if optional_map_get {
            self.emit_option_value(other, "hi_opt_map")?
        } else {
            self.emit_value(other)?
        };
        let wanted = if op == BinOp::Eq { 0 } else { 1 };
        // 用运行时的判空入口，不拼 `({ … })` 语句表达式：那是 GNU 扩展，
        // 放进外来 API 的实参位置时 clang 会拒绝（`hi_print_bool(({ … }))`）。
        Ok(Some(format!("({has}({code}) == {wanted})")))
    }

    /// 可选聚合的判空入口（运行时 `hi_opt_*_has`）。
    fn optional_has_fn(ctype: &str) -> Option<&'static str> {
        match ctype {
            "hi_opt_int" => Some("hi_opt_int_has"),
            "hi_opt_str" => Some("hi_opt_str_has"),
            "hi_opt_float" => Some("hi_opt_float_has"),
            "hi_opt_bool" => Some("hi_opt_bool_has"),
            "hi_opt_val" => Some("hi_opt_val_has"),
            "hi_opt_ilist" => Some("hi_opt_ilist_has"),
            "hi_opt_slist" => Some("hi_opt_slist_has"),
            "hi_opt_bytes" => Some("hi_opt_bytes_has"),
            "hi_opt_map" => Some("hi_opt_map_has"),
            _ => None,
        }
    }

    /// 复合赋值运算符（`(n -= 1)` 这种形式）。
    fn compound_symbol(op: BinOp) -> Result<&'static str, String> {
        let symbol = match op {
            BinOp::Add => "+=",
            BinOp::Sub => "-=",
            BinOp::Mul => "*=",
            BinOp::Div => "/=",
            BinOp::Mod => "%=",
            other => return Err(format!("ir_to_c 尚未支持复合赋值：{other:?}")),
        };
        Ok(symbol)
    }

    fn binop_symbol(op: BinOp) -> Result<&'static str, String> {
        let symbol = match op {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Mod => "%",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::And => "&&",
            BinOp::Or => "||",
            other => return Err(format!("ir_to_c 尚未支持运算符：{other:?}")),
        };
        Ok(symbol)
    }

    fn literal_code(literal: &Literal) -> String {
        match literal {
            Literal::Int(value) => value.to_string(),
            Literal::Float(text) => text.clone(),
            Literal::Bool(value) => {
                if *value { "1".to_string() } else { "0".to_string() }
            }
            // 文本字面量要按 C 规则转义：原始字符串（`r"..."`）里的引号不转义会破坏字面量。
            Literal::Text(text) => format!("\"{}\"", Self::escape_c(text)),
            // 字节串（ADR 0044 D2）：**静态数据**，不在运行期分配。
            //
            // 每个字节一律 `\\xNN`，不用 C 的可打印字符：`\\x` 的贪婪匹配会让
            // 「可打印字符紧跟十六进制数字」这类组合（`\x41` + `B`）被吃成一个转义。
            // 全 `\\xNN` 形式下每个转义后面永远是 `\\` 或 `"`，不存在歧义。
            // 长度单独传：C 字符串里的 `\0` 不会被 `strlen` 看见，也不能被看见。
            Literal::Bytes(bytes) => format!(
                "hi_bytes_from_static({}, (const unsigned char *)\"{}\")",
                bytes.len(),
                Self::escape_c_bytes(bytes)
            ),
            Literal::Null => "0".to_string(),
        }
    }

    /// 字节序列 → C 字符串字面量的**正文**（每个字节都写成 `\\xNN`）。
    fn escape_c_bytes(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len() * 4);
        for byte in bytes {
            out.push_str(&format!("\\x{byte:02x}"));
        }
        out
    }

    fn line(&mut self, text: impl AsRef<str>) {
        let text = text.as_ref();
        // 与旧直译路径同一缩进宽度（cbackend.rs 的 line 用四个空格），
        // 否则 c-diff 会把整段都算成差异。
        let pad = "    ".repeat(self.indent);
        self.lines.push(format!("{pad}{text}"));
    }

    /// 入口的插入点是否已经终止：最后一条非空语句是不是 `return …;`。
    ///
    /// 与 `ir_to_llvm::Generator::current_block_terminated` 同一口径（那边看的是
    /// IR 基本块）。它决定 `main` 末尾的 arena 释放与探针报告要不要发：
    /// `main() { …; return }` 与 `fn main() -> Integer` 的块尾 `return` 都会让
    /// 插入点终止，那两种形状的堆块由运行时的 `atexit` 归还。
    fn entry_terminated(&self) -> bool {
        self.lines
            .iter()
            .rev()
            .find(|line| !line.trim().is_empty())
            .map(|line| {
                let trimmed = line.trim();
                trimmed == "return;" || trimmed.starts_with("return ")
            })
            .unwrap_or(false)
    }

    /// 收尾：按**已发射的用户代码**决定 `main` 末尾那条 `hi_run_arena_release()`
    /// 要不要留（ADR 0040 P2）。
    ///
    /// `main` 体末尾放的是一行占位注释 `/*HI_RUN_ARENA_RELEASE*/`：入口先于函数与
    /// 闭包体发射，那一刻还不知道后面会不会出现分配（闭包体排在 `main` 之后）。
    /// 收尾时一次性判完：
    ///
    /// - 用户代码里出现 [`RUN_ARENA_MARKERS`] 之一 → 换成真调用；
    /// - 一个都没有 → 整行删掉。
    ///
    /// 于是「不用闭包环境 / List / Cell / Map 的程序」用户代码段与改动前逐字节相同，
    /// 而有分配的程序才多出这一条释放。判据不依赖 MIR 形状清单，不会因为以后新增
    /// 一个分配入口就漏发（漏了归还点就退回 `atexit`，探针会看见 live 不归零）。
    ///
    /// **只认「整行就是占位」**（`line.trim() == MARKER`，与 LLVM 侧同一判据）：
    /// 用户字符串字面量里出现同一串注释时，`print("/*HI_RUN_ARENA_RELEASE*/x")` 所在行
    /// 前面还有别的东西、trim 不等于标记，不会被误认成占位行；用 `contains` 会先命中
    /// 那一行、再把它整条删掉（静默改变输出）。
    fn resolve_run_arena_release(&mut self) {
        const MARKER: &str = "/*HI_RUN_ARENA_RELEASE*/";
        let Some(index) = self.lines.iter().position(|line| line.trim() == MARKER) else {
            return;
        };
        let needed = {
            let emitted = self.lines.join("\n");
            RUN_ARENA_MARKERS
                .iter()
                .any(|marker| emitted.contains(marker))
        };
        if needed {
            self.lines[index] = self.lines[index].replace(MARKER, "hi_run_arena_release();");
        } else {
            self.lines.remove(index);
        }
    }

    /// 收尾：按**已发射的用户代码**决定 `main` 末尾那条 `hi_native_release_all()`
    /// 要不要留（ADR 0040 P2 / issue #23 的 native 句柄一组）。
    ///
    /// 与 [`Self::resolve_run_arena_release`] 同一套机制与同一条判据：占位行只认
    /// 「整行就是标记」，收尾时按已发射文本匹配 [`NATIVE_HANDLE_MARKERS`]。
    /// **句柄的分配语义没有改动**：`hi_native_track` 的调用点一个没动，变的只是
    /// 归还点——从「只有 `atexit`」变成「`main` 末尾一次 + `atexit` 兜底」。
    ///
    /// **必须置位 `used_native`**：`hi_native_release_all` 定义在
    /// `cbackend_native.c`，而这份运行时是按需内嵌的；不发就会引用一个没有定义的
    /// 符号（clang 报 `call to undeclared function`）。真实句柄程序本来就会因为原生
    /// 类型而内嵌它，这条只是把「判据命中」与「运行时在位」绑成不变式。
    ///
    /// 过量命中（用户字符串字面量里恰好出现标记串）方向仍然安全：多一条空转的释放。
    fn resolve_native_release(&mut self) {
        const MARKER: &str = "/*HI_NATIVE_RELEASE*/";
        let Some(index) = self.lines.iter().position(|line| line.trim() == MARKER) else {
            return;
        };
        let needed = {
            let emitted = self.lines.join("\n");
            NATIVE_HANDLE_MARKERS
                .iter()
                .any(|marker| marker_is_called(&emitted, marker))
        };
        if needed {
            self.used_native = true;
            self.lines[index] = self.lines[index].replace(MARKER, "hi_native_release_all();");
        } else {
            self.lines.remove(index);
        }
    }

    /// 按**已经发射出来的文本**补齐运行时内嵌。
    ///
    /// `used_native` / `used_time` 是「生成过程中顺手置位」的机制——那是 15+ 处手工
    /// 置位点，漏一处就产出无法编译的 C。这个函数不取代那些置位点（它们仍然保证
    /// 运行时函数被带进来），而是补上**类型**这一维：只要产物里出现了某个只由
    /// 某份运行时定义的类型名，那份运行时就必须在。
    ///
    /// 判据是「这个名字**只**由谁定义」，不是「谁也能定义」：
    /// `hi_str_result` 两份运行时都有（`native.c` 里在 `#ifndef HI_RUNTIME_TYPES`
    /// 之内，C 后端走 `runtime.c` 那份），所以它不在这里。
    fn ensure_runtime_for_emitted_types(&mut self) {
        // 只由 `cbackend_native.c` 定义的类型。
        //
        // `hi_regex` / `hi_json` 是不透明结构体（只有前置声明），
        // `hi_json_error` / `hi_regex_result` / `hi_json_result` /
        // `hi_json_str_result` 是它的四个聚合。
        // `hi_url` / `hi_net_error` / `hi_url_result`：`Url` 族的不透明句柄，
        // 同样只由 `cbackend_native.c` 定义（见那里的「Url」一节）。
        const NATIVE_ONLY_TYPES: [&str; 9] = [
            "hi_json_error",
            "hi_regex_result",
            "hi_json_result",
            "hi_json_str_result",
            "hi_regex",
            "hi_json",
            "hi_url",
            "hi_net_error",
            "hi_url_result",
        ];
        if self.used_native {
            return;
        }
        // 已发射的文本：函数体 / 原型 / 记录布局 / 打印器全在里面。
        let emitted = self.lines.join("\n");
        let layout_text = self
            .record_layouts
            .iter()
            .flat_map(|(_, fields)| fields.iter().map(|(_, ctype)| ctype.as_str()))
            .chain(
                self.class_layouts
                    .iter()
                    .flat_map(|(_, fields)| fields.iter().map(|(_, ctype)| ctype.as_str())),
            )
            .collect::<Vec<_>>()
            .join("\n");
        // `comptime` 缓存槽的类型也在这份判据里：它们发在 `finish` 后半段
        // （`self.lines` 之前），若某个槽是 `hi_json *` 这类只由 native 运行时
        // 定义的类型，漏掉这一份就是「未知类型名」。
        let comptime_text = self
            .comptime_slots
            .iter()
            .map(|(_, ctype)| ctype.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let haystack = format!("{emitted}\n{layout_text}\n{comptime_text}");
        // 按「词边界」判，避免 `hi_json` 命中 `hi_json_error` 之外的偶然子串。
        // 这里刻意用朴素子串：类型名都以 `hi_` 开头且不以标识符字符续接，
        // 误判的方向只会是「多带一份运行时」（安全），不会是「少带」（编译失败）。
        if NATIVE_ONLY_TYPES
            .iter()
            .any(|name| mentions_c_type(&haystack, name))
        {
            self.used_native = true;
        }
    }

    fn finish(mut self) -> Result<String, String> {
        // 运行边界 arena 的释放语句是否真的需要：判据是**已发射的用户代码**，
        // 见 `resolve_run_arena_release`。
        self.resolve_run_arena_release();
        // 原生句柄表的归还点（native 句柄一组）：同一套「按已发射文本判」的机制。
        // 排在下面 `ensure_runtime_for_emitted_types` 与运行时拼接之前——它可能置位
        // `used_native`（见方法注释）。
        self.resolve_native_release();
        // **不变式：产物里出现的每个 C 类型都必须有定义。**
        //
        // `run` / `native` 两份运行时各自定义一批聚合类型，而它们都是**按需内嵌**的。
        // 以前这件事靠 15+ 处 `self.used_native = true` 手工置位——漏一处就是
        // 「类型指对了、但那个文件没被带进来」，clang 报 `unknown type name`：
        //
        //   error: unknown type name 'hi_json_str_result'
        //
        // 实测触发：`fn s() -> Result<Text, JsonError> => Ok("hi")` 落成
        // `hi_json_str_result`（正确），但这条路上没有任何一处置位 `used_native`。
        //
        // 与其在「决定聚合类型」的每个调用方补一次（那正是会漏的形状），
        // 不如在**收尾时按实际发射的文本判一次**：文本是产物本身，它说什么就是什么。
        // 判据是「这个类型名只由谁定义」，见 `NATIVE_ONLY_TYPES`。
        self.ensure_runtime_for_emitted_types();
        let mut out = String::new();
        // ADR 0043：公共头必须先于运行时里那块 #ifdef HENOSIS_FFI，否则
        // hn_ctx / hn_val 在运行时里是未知类型。
        if self.ffi {
            out.push_str("#define HENOSIS_FFI 1\n#include \"henosis/ffi.h\"\n\n");
        }
        out.push_str(crate::runtime::runtime_prelude());
        out.push('\n');
        // 时间库与原生运行时按需内嵌（旧路径同口径：不用就不带，控制产物大小）。
        if self.used_time {
            out.push_str(crate::runtime::time_prelude());
            out.push('\n');
        }
        if self.used_native {
            out.push_str(crate::runtime::native_runtime());
            out.push('\n');
        }
        // union 枚举：变体是按出现顺序编号的（与旧路径的 enum 定义同形）。
        if !self.variants.is_empty() {
            let entries: Vec<String> = self
                .variants
                .iter()
                .enumerate()
                .map(|(index, name)| format!("{name} = {index}"))
                .collect();
            out.push_str(&format!("enum {{ {} }};\n\n", entries.join(", ")));
        }
        // union 枚举要在函数之前。变体是边生成边收集的，所以函数都发完后再插到最前面——
        // 见 finish 里的处理。
        // 记录 typedef 要在函数之前（与旧路径同位置）。
        for (name, fields) in &self.record_layouts {
            out.push_str("typedef struct {\n");
            for (field, ctype) in fields {
                out.push_str(&format!("    {ctype} {field};\n"));
            }
            out.push_str(&format!("}} {name};\n"));
            // 新可空聚合的 typedef 紧随对应记录的 typedef（必须在引用它们的
            // Request / Response 之前）。没有合成对应记录就不发——不多塞内容。
            if name == "hi_net_Header" && self.net_synth_records.contains("hi_net_Header") {
                out.push_str("typedef struct {\n    int has;\n    hi_net_Header value;\n} hi_opt_header;\n");
            }
            if name == "hi_net_Tls" && self.net_synth_records.contains("hi_net_Tls") {
                out.push_str("typedef struct {\n    int has;\n    hi_net_Tls value;\n} hi_opt_tls;\n");
            }
        }
        // `MapEntry`：entries() / Map.from 的元素类型，只在真的用到时才发
        // （旧路径同一条判据：避免给每个程序都塞一个用不到的 typedef）。
        if self.map_entry_typedef {
            out.push_str("typedef struct {\n    const char *key;\n    hi_val value;\n} MapEntry;\n");
        }
        // 类的 typedef（`hi_cls_<Name>`）：紧接记录 typedef，中间不留空行。
        for (name, fields) in &self.class_layouts {
            out.push_str("typedef struct {\n");
            for (field, ctype) in fields {
                out.push_str(&format!("    {ctype} {field};\n"));
            }
            out.push_str(&format!("}} {name};\n"));
        }
        if !self.record_layouts.is_empty() || !self.class_layouts.is_empty() {
            out.push('\n');
        }
        // 闭包值的统一表示 + 每个捕获闭包的环境结构体（0035 §3.5）。
        //
        // 只在「本模块有捕获闭包」时发：无捕获模块的闭包值是**函数名**，
        // 多一个 typedef 就会让 `ir_path_parity` 的逐字节比对漂掉。
        if self.capturing_closures {
            out.push_str("typedef struct {\n");
            out.push_str("    void *fn;\n");
            out.push_str("    void *env;\n");
            out.push_str("} hi_closure;\n");
            let mut envs = self.env_structs.clone();
            envs.sort_by_key(|(rank, _)| *rank);
            for (rank, fields) in &envs {
                out.push_str("typedef struct {\n");
                for (index, slot) in fields.iter().enumerate() {
                    // 到这里所有函数体 / 入口 / 闭包体都已经发完，槽类型齐全。
                    let ctype = self.slot_types.get(&slot.0).cloned().ok_or_else(|| {
                        format!(
                            "ir_to_c 确定不了闭包 hi_lam_{rank} 捕获槽 {} 的 C 类型",
                            slot.0
                        )
                    })?;
                    out.push_str(&format!("    {ctype} f{index};\n"));
                }
                out.push_str(&format!("}} hi_env_{rank};\n"));
            }
            out.push('\n');
        }
        // **记录打印器可能要调值槽打印器**（`record Outer { xs: List<Inner> }` 的
        // `hi_rprint_N`）：它们的原型原本只回填进 `self.lines`，而本函数拼的
        // `out` 在 `self.lines` **之前**输出——于是记录打印器调用了一个
        // 还没声明的函数，clang 报 `use of undeclared identifier 'hi_rprint_0'`。
        //
        // 所以在记录打印器**之前**把已生成的原型写进 `out`。
        // 只写原型、不写定义：定义仍留在 `val_printer_defs`，与旧路径同位置
        // （所有函数之后），产物形状只在「记录里有列表字段」时才多这几行。
        // **记录打印器要调用的元素打印器，必须在这之前声明。**
        //
        // `hi_rprint_N` 的原型原本只回填进 `self.lines`，而本函数拼的 `out`
        // 排在 `self.lines` **之前**——于是记录打印器调用了一个还没声明的函数，
        // clang 报 use of undeclared identifier。
        //
        // 这里直接按 `rlist_printers`（已生成的那批）**补写原型**，
        // 不再依赖 `val_printer_prototypes`——那张表在 `emit_module` 里已被
        // `std::mem::take` 消费过一次，`finish` 里新 push 的条目没有人会读
        // （实测：表里有、产物里没有）。
        //
        // 定义仍在 `self.lines` 的既有位置（所有函数之后），C 允许先声明后定义。
        {
            // **先预生成**：记录打印器的循环体里才调 `rlist_val_printer`，
            // 而原型必须排在记录打印器**之前**。不预生成时 `rlist_printers` 还是空的，
            // 补写的原型也就是空的——`print(o)` 于是报
            // `use of undeclared identifier 'hi_rprint_0'`（`print(o.xs)` 那条不经过
            // 记录打印器，所以先修那条时看不出来）。
            {
                let layouts = self.record_layouts.clone();
                let mut keys: Vec<String> = Vec::new();
                // **Map 字段的值槽打印器**同样要预生成：它进的是同一张
                // `val_printer_defs` / `val_printer_prototypes`，而原型必须排在
                // 记录打印器之前。缺这一步时 `record R { m: Map<…> }` 那行生成
                // `hi_print_map_fields(…, hi_valprint_0)`，clang 报
                // `use of undeclared identifier 'hi_valprint_0'`。
                let mut map_values: Vec<String> = Vec::new();
                for (record, fields) in &layouts {
                    for (field, ctype) in fields {
                        let declared = self.record_declared.get(record.as_str()).and_then(
                            |declared| {
                                declared.iter().find(|(name, _)| name == field)
                            },
                        );
                        match ctype.as_str() {
                            "hi_rlist" => {
                                if let Some(key) =
                                    declared.and_then(|(_, ty)| match ty {
                                        Ty::List(inner) => self.rlist_printer_key_of_ty(inner),
                                        _ => None,
                                    })
                                {
                                    keys.push(key);
                                }
                            }
                            "hi_map" => {
                                if let Some(value_ty) =
                                    declared.and_then(|(_, ty)| match ty {
                                        Ty::Map(_, value) => self.map_value_ctype_of_ty(value),
                                        _ => None,
                                    })
                                {
                                    map_values.push(value_ty);
                                }
                            }
                            // n08：记录字段里的可空 Map 打印也要按 V 选值槽打印器，
                            // 其原型必须排在记录打印器之前（同 hi_map 的预生成）。
                            "hi_opt_map" => {
                                if let Some(value_ty) = declared.and_then(|(_, ty)| {
                                    map_value_ty_of(ty)
                                        .and_then(|value| self.map_value_ctype_of_ty(value))
                                }) {
                                    map_values.push(value_ty);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                self.rlist_pre_generated_defs.clear();
                let before = self.val_printer_defs.len();
                for key in &keys {
                    self.rlist_val_printer(key)?;
                }
                for value_ty in &map_values {
                    self.val_printer(value_ty)?;
                }
                // 定义同样要留一份：`val_printer_defs` 在 `emit_module` 里已被
                // `std::mem::take` 消费，此处新 push 的条目没有别的读者。
                self.rlist_pre_generated_defs = self.val_printer_defs.drain(before..).collect();
            }
            // **两类原型都要补**：`rlist_printers`（`hi_rprint_N`，参数 `const void *`）
            // 与 `val_printer_prototypes`（`hi_valprint_N`，参数 `const hi_val *`）。
            // 后者的签名由 `val_printer` 自己给出，直接用它的文本。
            let mut prototypes: Vec<String> = self
                .rlist_printers
                .values()
                .map(|name| format!("static void {name}(const void *v);"))
                .collect();
            prototypes.extend(self.val_printer_prototypes.iter().cloned());
            // **按表重建**，不只补新生成的：`emit_module` 阶段就已经调用过
            // `val_printer` 的场景（`print(r.m)` 直接打 Map 字段）里，原型
            // 被那轮 `std::mem::take` 回填进了 `self.lines`——**位置在记录打印器
            // 之后**（`self.lines` 追加在 `out` 末尾）。而记录打印器里也要用它，
            // 于是报 `use of undeclared identifier 'hi_valprint_0'`。
            //
            // 表里有的就都能重建：名字已经定了，签名是固定的
            // （`static void {name}(const hi_val *v)`）。
            prototypes.extend(
                self.val_printers
                    .values()
                    .map(|name| format!("static void {name}(const hi_val *v);")),
            );
            prototypes.sort();
            prototypes.dedup();
            if !prototypes.is_empty() {
                // 打印器定义里会调 `hi_print_<记录>`，所以**记录的打印器也要先声明**。
                // `nested` 那条前置声明只覆盖「记录作字段」的情形
                // （`record Outer { i: Inner }`）；「记录作列表元素」在这里才第一次出现，
                // 不补就是 `call to undeclared function 'hi_print_Inner'`。
                for (record, _) in &self.record_layouts {
                    out.push_str(&format!("static void hi_print_{record}({record} v);\n"));
                }
                out.push('\n');
                for prototype in &prototypes {
                    out.push_str(prototype);
                    out.push('\n');
                }
                out.push('\n');
                // 定义紧随其后：C 允许先声明后定义，而记录打印器（下面马上要发）
                // 只要**声明**在它之前就够了。
                for definition in &self.rlist_pre_generated_defs {
                    out.push_str(definition);
                    out.push('\n');
                }
                out.push('\n');
            }
        }

        // 记录打印器（旧路径在 typedef 之后、main 之前生成）。
        //
        // **字段可以是另一个记录**（`record Outer { i: Inner }`）：那时要递归调用
        // 那一个记录的打印器。定义按 `mir.types` 的顺序发，而字段引用不看顺序
        // （`Outer` 可以写在 `Inner` 前面），所以有记录字段时先补一轮前置声明。
        // 没有记录字段的模块**一行都不多发**：产物与改动前逐字节相同。
        // owned `String`：循环体里要 `&mut self`（`rlist_val_printer`），
        // 借 `&str` 会把 `record_layouts` 借住一整个作用域。
        let record_names: std::collections::HashSet<String> = self
            .record_layouts
            .iter()
            .map(|(name, _)| name.clone())
            .collect();
        let nested = self.record_layouts.iter().any(|(_, fields)| {
            fields
                .iter()
                .any(|(_, ctype)| record_names.contains(ctype.as_str()))
        });
        if nested {
            for (name, _) in &self.record_layouts {
                out.push_str(&format!("static void hi_print_{name}({name} v);\n"));
            }
            out.push('\n');
        }
        // **遍历快照**：循环体里要调 `rlist_val_printer`（需要 `&mut self`），
        // 而 `&self.record_layouts` 会把整个 self 借住。生成期代码，克隆一次无妨。
        let layouts_snapshot = self.record_layouts.clone();
        for (name, fields) in &layouts_snapshot {
            out.push_str(&format!("\nstatic void hi_print_{name}({name} v) {{\n"));
            // 内建 net 记录用保留 C 名，但 Display 的标题仍是语言层记录名（Tls / Request ...）。
            let display = net_logical_name(name).unwrap_or(name.as_str());
            out.push_str(&format!("    hi_print_str(\"{display} {{\");\n"));
            for (index, (field, ctype)) in fields.iter().enumerate() {
                // 旧路径：第一个字段前是一个空格，之后是 ", "。
                let separator = if index == 0 { " " } else { ", " };
                out.push_str(&format!("    hi_print_str(\"{separator}{field}: \");\n"));
                // 记录字段走那个记录自己的打印器（递归），其余按标量类型分派。
                if record_names.contains(ctype.as_str()) {
                    let printer = format!("hi_print_{ctype}");
                    out.push_str(&format!("    {printer}(v.{field});\n"));
                    continue;
                }
                // 标准库具名类型的字段（`record W { at: DateTime }`）：
                // 与解释器 `Value::Display` 逐字节一致（`DateTime { unixMillis: …,
                // offsetMinutes: … }` / `Duration { millis: … }`），
                // 运行时入口就在**常驻**的 `cbackend_runtime.c` 里。
                //
                // 以前这两个类型在记录字段上塌成 `hi_int`，打印器选 `hi_print_int`，
                // 印出来是裸毫秒数——能编译、值错。类型映射修正之后必须把打印一起补上，
                // 否则会把「静默错值」换成「编译失败」，那是退步。
                if ctype == "hi_datetime" {
                    out.push_str(&format!(
                        "    hi_print_datetime_fields(v.{field}.unix_millis, v.{field}.offset_minutes);\n"
                    ));
                    continue;
                }
                if ctype == "hi_duration" {
                    out.push_str(&format!("    hi_print_duration_fields(v.{field});\n"));
                    continue;
                }
                // 列表 / 映射字段（`record R { items: List<Integer> }`）：
                // 这些是**按值传的聚合**，运行时的整表打印器直接吃它——与
                // 顶层 `print(xs)` 走同一个入口，不是另写一套。
                //
                // 以前它们落到下面的 `other` 分支报「还不能打印」。而**记录字段的
                // 打印器是生成期定死的**（不像顶层 print 那样有类型分派可挑），
                // 所以每加一种可放的字段类型，这里就要多一格。
                //
                // `hi_rlist`（记录 / Map / Json 元素的列表）单独处理：它需要元素
                // 打印器，而元素类型登记在 `rlist_printers_keys` 的**槽**上，
                // 记录字段里的列表没有槽——见下面的明确报错。
                if ctype == "hi_ilist" {
                    out.push_str(&format!("    hi_print_ilist(v.{field});\n"));
                    continue;
                }
                if ctype == "hi_slist" {
                    out.push_str(&format!("    hi_print_slist(v.{field});\n"));
                    continue;
                }
                if ctype == "hi_vlist" {
                    out.push_str(&format!("    hi_print_vlist(v.{field});\n"));
                    continue;
                }
                // **记录 / Map / Json 元素的列表**（`record Outer { xs: List<Inner> }`）：
                // 整表打印器需要一个元素打印器，元素类型只能从**声明字段类型**推
                // （`record_declared`），与槽那条同一个 `rlist_printer_key_of_ty`。
                //
                // 拿不到键时明确报错，不兜 `hi_print_int`——那会把指针印成数值。
                // **记录字段里的 Map**（`record R { m: Map<Text, Integer> }`）：
                // `hi_map` 是按值传的聚合（`{ len, keys, values }`），整表打印器直接吃它，
                // 但**值槽打印器要按 V 选**——V 只写在字段声明上。
                if ctype == "hi_map" {
                    let value_ty = self
                        .record_declared
                        .get(name.as_str())
                        .and_then(|declared| {
                            declared.iter().find(|(field_name, _)| field_name == field)
                        })
                        .and_then(|(_, ty)| match ty {
                            Ty::Map(_, value) => self.map_value_ctype_of_ty(value),
                            _ => None,
                        })
                        .ok_or_else(|| {
                            format!(
                                "记录字段 `{field}` 的类型 {ctype} 还不能打印：\
                                 它的值类型没有写在字段声明上（写成 `{field}: Map<Text, V>`）"
                            )
                        })?;
                    let printer = self.val_printer(&value_ty)?;
                    out.push_str(&format!(
                        "    hi_print_map_fields(v.{field}.len, v.{field}.keys, v.{field}.values, {printer});\n"
                    ));
                    continue;
                }
                // n08：记录字段里的可空 Map（缺失印 null，命中按 V 的打印器印载荷）。
                if ctype == "hi_opt_map" {
                    let value_ty = self
                        .record_declared
                        .get(name.as_str())
                        .and_then(|declared| {
                            declared.iter().find(|(field_name, _)| field_name == field)
                        })
                        .and_then(|(_, ty)| {
                            map_value_ty_of(ty).and_then(|value| self.map_value_ctype_of_ty(value))
                        })
                        .ok_or_else(|| {
                            format!(
                                "记录字段 `{field}` 的类型 {ctype} 还不能打印：                                 它的值类型没有写在字段声明上（写成 `{field}: Map<Text, V>?`）"
                            )
                        })?;
                    let printer = self.val_printer(&value_ty)?;
                    out.push_str(&format!(
                        "    hi_print_opt_map_fields(v.{field}.has, v.{field}.value.len, v.{field}.value.keys, v.{field}.value.values, {printer});\n"
                    ));
                    continue;
                }
                // 三个 net 记录的新可空聚合字段（Request / Response / Tls）。
                // 缺失印 `null`；命中时 url / duration 走 runtime 的 *_fields 入口，
                // header / tls 递归调对应记录打印器。
                if ctype == "hi_opt_url" {
                    out.push_str(&format!("    hi_print_opt_url(v.{field});\n"));
                    continue;
                }
                if ctype == "hi_opt_duration" {
                    out.push_str(&format!("    hi_print_opt_duration(v.{field});\n"));
                    continue;
                }
                if ctype == "hi_opt_header" || ctype == "hi_opt_tls" {
                    let inner = if ctype == "hi_opt_header" { "hi_net_Header" } else { "hi_net_Tls" };
                    out.push_str(&format!(
                        "    if (v.{field}.has) {{ hi_print_{inner}(v.{field}.value); }} else {{ hi_print_str(\"null\"); }}\n"
                    ));
                    continue;
                }
                if ctype == "hi_rlist" {
                    let key = self
                        .record_declared
                        .get(name.as_str())
                        .and_then(|declared| {
                            declared.iter().find(|(field_name, _)| field_name == field)
                        })
                        .and_then(|(_, ty)| match ty {
                            Ty::List(inner) => self.rlist_printer_key_of_ty(inner),
                            _ => None,
                        })
                        .ok_or_else(|| {
                            format!(
                                "记录字段 `{field}` 的类型 {ctype} 还不能打印：\
                                 它的元素类型没有写在字段声明上（写成 `{field}: List<记录>`）"
                            )
                        })?;
                    let printer = self.rlist_val_printer(&key)?;
                    out.push_str(&format!(
                        "    hi_print_rlist_fields(v.{field}.len, v.{field}.items, {printer});\n"
                    ));
                    continue;
                }
                let printer = match ctype.as_str() {
                    "hi_int" => "hi_print_int",
                    // Boolean 字段的 C 类型是 int（旧路径同样走 hi_print_bool）
                    "int" => "hi_print_bool",
                    "const char*" => "hi_print_str",
                    "hi_float" => "hi_print_float",
                    // 可空字段（`record P { x: Integer? }`）：缺失印 `null`。
                    "hi_opt_int" => "hi_print_opt_int",
                    "hi_opt_str" => "hi_print_opt_str",
                    "hi_opt_float" => "hi_print_opt_float",
                    "hi_opt_bool" => "hi_print_opt_bool",
                    "hi_opt_ilist" => "hi_print_opt_ilist",
                    "hi_opt_slist" => "hi_print_opt_slist",
                    "hi_opt_bytes" => "hi_print_opt_bytes",
                    // Bytes（ADR 0044 D2）：整值印规范字面量 `b"…"`，与 `print(b)` 同一入口。
                    // 记录字段的打印器是**生成期定死**的，所以要在这里显式登记一格；
                    // 漏了这一格，`record Packet { payload: Bytes }` 的任何打印都编不过。
                    "hi_bytes" => "hi_print_bytes",
                    other => return Err(format!("记录字段 `{field}` 的类型 {other} 还不能打印")),
                };
                out.push_str(&format!("    {printer}(v.{field});\n"));
            }
            out.push_str("    hi_print_str(\" }\");\n}\n");
        }
        if !self.record_layouts.is_empty() {
            out.push('\n');
        }
        // **记录的结构相等**（`a == b` / `a != b`）。
        //
        // 与解释器 `value.rs:183` 的 `impl PartialEq for Value` 同一条语义：**逐字段比**，
        // 不是比内存、也不是比指针。缺这一步时 C 直接生成 `a == b`，clang 报
        // `invalid operands to binary expression ('P' and 'P')`——聚合类型没有内建 `==`。
        //
        // 字段分派与打印器同一张表（那是「字段的 C 类型」唯一的事实源）：
        // 标量直接比、文本走 strcmp、嵌套记录递归、可选比 `has` + 载荷。
        // **其余字段类型明确报错**——不猜，猜错就是静默的 `false`。
        if !self.record_eq_used.is_empty() {
            // 比较器的文本先写缓冲：生成比较器时可能按需追加元素比较器
            // （Header.entries → hi_requal_N）；它的原型必须排在本块之前。
            let mut eqeq_buf = String::new();
            // **传递闭包**：比较器会递归调用字段记录的比较器
            // （`record B { a: A }` 的 `hi_eqeq_B` 里调 `hi_eqeq_A`），
            // 所以被引用到的记录也要生成。只登记「用户直接比较的那个」时，
            // 字段分派会落到「不支持的字段类型」分支，报
            // `还不能比较记录 B 的字段 a（类型 A）`——实测 e10 就是这么挂的。
            loop {
                let mut added = Vec::new();
                for (name, fields) in &self.record_layouts {
                    if !self.record_eq_used.contains(name) {
                        continue;
                    }
                    for (field, ctype) in fields {
                        if self.record_layouts.iter().any(|(other, _)| other == ctype)
                            && !self.record_eq_used.contains(ctype)
                        {
                            added.push(ctype.clone());
                        }
                        // 新可空聚合的载荷是记录：hi_eqeq_Header / hi_eqeq_Tls 也要在。
                        let nested = match ctype.as_str() {
                            "hi_opt_header" => Some("hi_net_Header"),
                            "hi_opt_tls" => Some("hi_net_Tls"),
                            _ => None,
                        };
                        if let Some(nested) = nested {
                            if self
                                .record_layouts
                                .iter()
                                .any(|(other, _)| other == nested)
                                && !self.record_eq_used.contains(nested)
                            {
                                added.push(nested.to_string());
                            }
                        }
                        // hi_rlist 字段（Header.entries）的元素记录：hi_requal_N 会调它的
                        // hi_eqeq_<Element>，所以也要在闭包里。
                        if ctype == "hi_rlist" {
                            let key = self
                                .record_declared
                                .get(name.as_str())
                                .and_then(|declared| {
                                    declared.iter().find(|(field_name, _)| field_name == field)
                                })
                                .and_then(|(_, ty)| match ty {
                                    Ty::List(inner) => self.rlist_printer_key_of_ty(inner),
                                    _ => None,
                                });
                            if let Some(key) = key {
                                if self.record_layouts.iter().any(|(other, _)| *other == key)
                                    && !self.record_eq_used.contains(&key)
                                {
                                    added.push(key);
                                }
                            }
                        }
                    }
                }
                if added.is_empty() {
                    break;
                }
                for name in added {
                    self.record_eq_used.insert(name);
                }
            }
            // 互相引用（`record A { b: B }` + `record B { a: A }`）时先补一轮前置声明。
            for record in &self.record_eq_used {
                eqeq_buf.push_str(&format!(
                    "static int hi_eqeq_{record}({record} a, {record} b);\n"
                ));
            }
            eqeq_buf.push('\n');
            let layouts = self.record_layouts.clone();
            let used = self.record_eq_used.clone();
            for (name, fields) in &layouts {
                if !used.contains(name) {
                    continue;
                }
                eqeq_buf.push_str(&format!(
                    "\nstatic int hi_eqeq_{name}({name} a, {name} b) {{\n"
                ));
                for (field, ctype) in fields {
                    let comparison = match ctype.as_str() {
                        "hi_int" | "int" | "hi_float" => format!("a.{field} == b.{field}"),
                        "const char*" => format!(
                            "(hi_text_equal(a.{field}, b.{field}))"
                        ),
                        // Bytes（ADR 0044 D2）：按**内容**逐字节比，不是比 data 指针。
                        // 与解释器 `Value::PartialEq` 的 Bytes 分支同一条语义；缺这一格时
                        // 含 Bytes 字段的记录一旦比较就报「还不能比较…」，而记录打印已能走。
                        "hi_bytes" => format!(
                            "(hi_bytes_equal(a.{field}, b.{field}))"
                        ),
                        // 可空：先比 `has`，都有值再比载荷。缺失与零值必须分开
                        // （`x: Integer?` 的 `null` 与 `0` 不相等）。
                        "hi_opt_int" => format!(
                            "(a.{field}.has == b.{field}.has && (!a.{field}.has || a.{field}.value == b.{field}.value))"
                        ),
                        "hi_opt_str" => format!(
                            "(a.{field}.has == b.{field}.has && (!a.{field}.has || hi_text_equal(a.{field}.value, b.{field}.value)))"
                        ),
                        "hi_opt_float" => format!(
                            "(a.{field}.has == b.{field}.has && (!a.{field}.has || a.{field}.value == b.{field}.value))"
                        ),
                        "hi_opt_bool" => format!(
                            "(a.{field}.has == b.{field}.has && (!a.{field}.has || a.{field}.value == b.{field}.value))"
                        ),
                        // n01：可空标量列表先比 has，两边都有值时逐元素比（null 只等于 null）。
                        "hi_opt_ilist" => format!("hi_opt_ilist_equal_fields(a.{field}.has, a.{field}.value.len, a.{field}.value.items, b.{field}.has, b.{field}.value.len, b.{field}.value.items)"),
                        "hi_opt_slist" => format!("hi_opt_slist_equal_fields(a.{field}.has, a.{field}.value.len, a.{field}.value.items, b.{field}.has, b.{field}.value.len, b.{field}.value.items)"),
                        "hi_opt_bytes" => format!("(a.{field}.has == b.{field}.has && (!a.{field}.has || hi_bytes_equal(a.{field}.value, b.{field}.value)))"),
                        // n08：可空 Map 字段先比 has，再按 Map 结构（键序 + 逐槽）比。
                        // V 被闸门限为 Integer / Text / Boolean，hi_map_equal 的逐槽比较就是答案。
                        "hi_opt_map" => format!("hi_opt_map_equal_fields(a.{field}.has, a.{field}.value.len, a.{field}.value.keys, a.{field}.value.values, b.{field}.has, b.{field}.value.len, b.{field}.value.keys, b.{field}.value.values)"),
                        // 三个 net 记录字段的新可空聚合：先比 has，再比载荷。
                        "hi_opt_url" => format!("({{ hi_opt_url _oa = a.{field}; hi_opt_url _ob = b.{field}; (_oa.has == _ob.has && (!_oa.has || hi_url_equal(_oa.value, _ob.value))); }})"),
                        "hi_opt_header" => format!("({{ hi_opt_header _oa = a.{field}; hi_opt_header _ob = b.{field}; (_oa.has == _ob.has && (!_oa.has || hi_eqeq_hi_net_Header(_oa.value, _ob.value))); }})"),
                        "hi_opt_tls" => format!("({{ hi_opt_tls _oa = a.{field}; hi_opt_tls _ob = b.{field}; (_oa.has == _ob.has && (!_oa.has || hi_eqeq_hi_net_Tls(_oa.value, _ob.value))); }})"),
                        "hi_opt_duration" => format!("({{ hi_opt_duration _oa = a.{field}; hi_opt_duration _ob = b.{field}; (_oa.has == _ob.has && (!_oa.has || _oa.value == _ob.value)); }})"),
                        // Header.entries 是 hi_rlist（元素 HeaderEntry）：按元素比较器比。
                        // 这是 Request/Response 的 hi_opt_header 相等递归到 Header 时要用到的。
                        "hi_rlist" => {
                            let element_key = self
                                .record_declared
                                .get(name.as_str())
                                .and_then(|declared| {
                                    declared.iter().find(|(field_name, _)| field_name == field)
                                })
                                .and_then(|(_, ty)| match ty {
                                    Ty::List(inner) => self.rlist_printer_key_of_ty(inner),
                                    _ => None,
                                });
                            let Some(key) = element_key else {
                                return Err(format!(
                                    "ir_to_c 不能比较记录 {name} 的 hi_rlist 字段 {field}：取不到元素类型"
                                ));
                            };
                            let equal = self.rlist_val_equal(&key)?;
                            format!(
                                "({{ hi_rlist _la = a.{field}; hi_rlist _lb = b.{field}; hi_rlist_equal(_la.len, _la.items, _lb.len, _lb.items, {equal}); }})"
                            )
                        }
                        other if used.contains(other) => {
                            format!("(hi_eqeq_{other}(a.{field}, b.{field}))")
                        }
                        // 列表 / Map / DateTime 等：本批**明确报错**，不猜。
                        // 猜错（比如比成内存）就是静默的 `false`，比编译失败危险得多。
                        other => {
                            return Err(format!(
                                "ir_to_c 还不能比较记录 `{name}` 的字段 `{field}`（类型 {other}）：\
                                 结构相等目前覆盖标量 / 文本 / 可空标量 / 嵌套记录"
                            ))
                        }
                    };
                    // **括号不能省**：`comparison` 是 `a.v == b.v` 这类表达式，
                    // 写成 `if (!{comparison})` 会被解析成 `if ((!a.v) == b.v)`——
                    // 实测 `P(v: 1) == P(v: 2)` 返回 `true`（`0 == 2` 是假，于是
                    // 不 return 0，走到 return 1）。必须包一层括号。
                    eqeq_buf.push_str(&format!(
                        "    if (!({comparison})) {{\n        return 0;\n    }}\n"
                    ));
                }
                eqeq_buf.push_str("    return 1;\n}\n");
            }
            // 比较器按需生成的 hi_requal_N：原型先于 eqeq_buf，定义排在后面
            // （C 只需要声明在调用之前）。
            for prototype in std::mem::take(&mut self.val_printer_prototypes) {
                out.push_str(&prototype);
                out.push('\n');
            }
            out.push_str(&eqeq_buf);
            for definition in std::mem::take(&mut self.val_printer_defs) {
                out.push_str(&definition);
                out.push('\n');
            }
        }
        // 记录的 **fmt 池**打印器（值位置插值 / 文本 `+` 用，见
        // `record_fmt_printer`）：只在某处真的把记录插进 fmt 池时才存在，
        // 不插值记录的模块一行都不多发。
        //
        // 位置：原型与定义都排在记录 typedef **之后**（形参是 `<Record> v` 按值传，
        // typedef 没发就是「未知类型名」）。原型必须与定义同批、且都排在
        // `self.lines`（函数体，调用点所在）之前——所以两者都发在这里，
        // 而 `finish` 的 `self.lines` 在更后面。
        let record_fmt_printers = std::mem::take(&mut self.record_fmt_printer_defs);
        if !record_fmt_printers.is_empty() {
            for (prototype, _) in &record_fmt_printers {
                out.push_str(prototype);
                out.push('\n');
            }
            out.push('\n');
            for (_, definition) in &record_fmt_printers {
                out.push_str(definition);
            }
            out.push('\n');
        }
        // `MapEntry` 字面量列表的静态键数组（`hi_ek_N`）。
        for (name, items) in &self.entry_keys {
            out.push_str(&format!(
                "static const char* {name}[] = {{ {} }};\n",
                items
                    .iter()
                    .map(|item| format!("\"{item}\""))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if !self.entry_keys.is_empty() {
            out.push('\n');
        }
        // Map 的静态键数组（旧路径在函数之前）。
        for (name, items) in &self.map_keys {
            out.push_str(&format!(
                "static const char* {name}[] = {{ {} }};\n",
                items
                    .iter()
                    .map(|item| format!("\"{item}\""))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if !self.map_keys.is_empty() {
            out.push('\n');
        }
        // 静态数组要在函数之前（与旧路径同位置）。
        for (name, items) in &self.arrays {
            // 元素是字符串字面量时用 const char*，否则是整数（旧路径同一判据）。
            let is_str = items.iter().any(|item| item.trim_start().starts_with('"'));
            let elem = if is_str { "const char*" } else { "hi_int" };
            out.push_str(&format!("static {elem} {name}[] = {{ {} }};\n", items.join(", ")));
        }
        if !self.arrays.is_empty() {
            out.push('\n');
        }
        // `comptime` 缓存槽（ADR 0036 D1）：`hi_ctdone_N` / `hi_ctval_N` 必须发在
        // **文件作用域**，且在所有使用点（方法体 / 函数体 / 闭包体 / `main`，都在
        // `self.lines` 里）之前。
        //
        // 以前它们写在语句表达式里（`({ static int hi_ctdone_N = 0; static T hi_ctval_N; … })`），
        // 在 C 里那是「每个出现位置一个对象」——宏展开出的两个副本各得一份缓存，
        // `comptime { n = n + 1; n }` 的副作用于是跑两次（C 印 1 / 2，解释器 1 / 1）。
        // 提到文件作用域后两个副本共享同一个对象，与解释器的 D1 一致，也与
        // `ir_to_llvm` 的 module-level global 同形。
        //
        // 为什么只能在这里发：槽是**发射期**才登记的（`emit_value` 走到那一处才知道
        // 值是什么），类型要查记录 / 类布局、槽类型表、函数返回表——到那时这些都齐了。
        // 所以不能像模块全局那样在发函数体之前就落笔，只能等全部发射完毕补在最前面。
        //
        // **零初始化已确认**：C 的文件作用域 `static` 默认零初始化（C11 §6.7.9p10），
        // `hi_ctdone_N` 天然是 0（「还没求值过」），于是语句表达式里的
        // `static int hi_ctdone_N = 0;` 这份显式初值可以去掉而不改变语义。
        // 值槽本来就是 `static T hi_ctval_N;`（无初值），零初始化对它一视同仁——
        // 聚合 / 指针类型的「零」与 `= 0` 不是一回事，这里保持不写初值。
        if !self.comptime_slots.is_empty() {
            for (cache_id, slot_ty) in &self.comptime_slots {
                out.push_str(&format!(
                    "static int hi_ctdone_{cache_id};\nstatic {slot_ty} hi_ctval_{cache_id};\n"
                ));
            }
            out.push('\n');
        }
        for line in &self.lines {
            out.push_str(line);
            out.push('\n');
        }
        Ok(out)
    }
}

/// 块体在**值位置**的尾值：`Block.tail`，没有则退到末条表达式语句。
///
/// 判据与 `emit_body_with_returns` 的 `last_is_expr` **同一条**（那里把它发成
/// `return`，这里把它当 U 的推断来源）：`lower_block` 只把「最后一个表达式形态的
/// 子节点」当 `tail`，而语句位置的表达式落进 `Stmt::Expr` —— 所以
/// `let f = (x: Integer) -> Integer { x * 2 }` 的 `Block.tail` 是 `None`，
/// 值在 `stmts.last()` 里。
///
/// 不认这一条，**块体 lambda** 一律报「U 推不出来」，而两个后端其实都能正确
/// 返回它（`let f = (x: Integer) => { x * 2 }` 之后 `f(3)` 两侧都印 6）。
/// 这不是「猜类型」：语言语义里块的值就是末条表达式（解释器同样如此），
/// 生成侧早已按这条落码，推断侧只是要和它对齐。
///
/// **末条是调用时不算尾值**：调用可能「没有值」（`print` / 无返回标注的用户
/// 函数），而「void」在两个后端**不可比** —— C 的类型表把它当「不知道」
/// （`value_ctype_opt` 返回 `None`，判据是 `builtin_return_for` 的 `void` 过滤），
/// LLVM 里 void 调用仍在 IR 上带一个 `i32` 返回（ABI），却被读成 Boolean。
/// 把它当尾值就会让同一条程序撞上两种不同的拒绝文案 —— 比不支持更糟。
/// 所以这里只认**表达式型**尾值（二元、读槽、索引、if / switch 表达式…）。
pub(crate) fn block_value_tail(block: &Block) -> Option<&Value> {
    if let Some(tail) = &block.tail {
        return Some(tail);
    }
    match block.stmts.last() {
        Some(Stmt::Expr(value)) if !matches!(value, Value::Call { .. }) => Some(value),
        _ => None,
    }
}

/// 递归扫一个块，收集「哪些槽存过闭包值」与「有没有闭包别名」。
///
/// 与 `ir_to_llvm::scan_block_for_closures` 同一批复，比 `lower.rs` 的
/// `note_closure_binding` 少一个「注销」维度（这是**静态快照**：一个槽只要在某一处
/// 装过闭包值就登记，后续重新赋值成非闭包的写法两边都没有建模——那属于动态类型，
/// MIR 这一层不追）。两种登记：
///
/// | 形态 | 含义 |
/// |---|---|
/// | 初值 / 赋值右值直接是 lambda 字面量 | 这个槽存着闭包值，且是**哪一个** lambda |
/// | 初值 / 赋值右值是**读另一个闭包槽** | 别名（`let g = f`）：目标槽也是闭包槽，id 跟着源槽 |
///
/// 别名必须登记：否则 `g` 的槽会被当成 `hi_int`，而它实际装的是 16 字节的
/// `hi_closure`——产物仍然合法，运行起来读到的是垃圾（与 0035 里那条
/// 「闭包值写进 8 字节槽」是同一类错误）。
///
/// 顺序敏感：别名只认「源槽**此前**已被扫成闭包槽」的情形。先别名、后给源赋 lambda
/// 的写法（`var f = 1` / `let g = f` / `f = (x) => …`）里 `g` 拿的是 `1`，不是闭包——
/// 那时它确实不该是闭包槽。
///
/// 子块的变体**逐个列出**而不是 `_ => {}`：将来给 `Stmt` 加带子块的变体时，
/// 编译器会逼着人回答「它要不要扫」。
fn scan_block_for_closures(
    block: &Block,
    value_slots: &mut std::collections::HashSet<u32>,
    closure_ids: &mut std::collections::HashMap<u32, u32>,
    alias: &mut bool,
) {
    for statement in &block.stmts {
        match statement {
            Stmt::Decl {
                slot,
                init: Some(Value::Closure { id, .. }),
                ..
            }
            | Stmt::Assign {
                target: Place::Slot(slot),
                value: Value::Closure { id, .. },
                ..
            } => {
                value_slots.insert(slot.0);
                // 先登记的为准：同一个槽先后装两个 lambda 时保留第一个，
                // 与 `value_slots` 的「静态快照」口径一致（不追动态重绑定）。
                closure_ids.entry(slot.0).or_insert(id.0);
            }
            // 别名：右值只是读一个**已经装着闭包值**的槽。
            Stmt::Decl {
                slot,
                init: Some(Value::Load(Place::Slot(source))),
                ..
            }
            | Stmt::Assign {
                target: Place::Slot(slot),
                op: None,
                value: Value::Load(Place::Slot(source)),
                ..
            } if value_slots.contains(&source.0) => {
                value_slots.insert(slot.0);
                // 别名跟着**源槽**的 id 走：`map(g)` 要能顺着 `let g = f`
                // 解析回 `f` 那个 lambda。源槽的 id 一定已在表里（上面那条
                // 守卫 `value_slots.contains(&source.0)` 与它同一份扫描顺序），
                // 取不到就只是不登记，不会登记一个错的 id。
                if let Some(id) = closure_ids.get(&source.0).copied() {
                    closure_ids.entry(slot.0).or_insert(id);
                }
                *alias = true;
            }
            Stmt::If {
                then_block,
                else_block,
                ..
            } => {
                scan_block_for_closures(then_block, value_slots, closure_ids, alias);
                if let Some(else_block) = else_block {
                    scan_block_for_closures(else_block, value_slots, closure_ids, alias);
                }
            }
            Stmt::While { body, .. } | Stmt::Block(body) => {
                scan_block_for_closures(body, value_slots, closure_ids, alias);
            }
            Stmt::For { body, .. } | Stmt::Partition { body, .. } => {
                scan_block_for_closures(body, value_slots, closure_ids, alias);
            }
            Stmt::Switch { arms, .. } => {
                for arm in arms {
                    if let crate::ir::MatchBody::Block(body) = &arm.body {
                        scan_block_for_closures(body, value_slots, closure_ids, alias);
                    }
                }
            }
            // 不带子块、也不可能是闭包绑定的变体。
            Stmt::Decl { .. }
            | Stmt::Assign { .. }
            | Stmt::Expr(_)
            | Stmt::Return { .. }
            | Stmt::PropagateIfErr { .. }
            | Stmt::Break { .. }
            | Stmt::Continue { .. } => {}
        }
    }
}

/// 实例方法 → C 返回类型，来源是 `docs/stdlib` 的签名（**共享事实源**）。
///
/// 与两个后端各自的手写表同一职责，但数据来自文档：文档说
/// `s.split(sep) -> List<String>`，这里只负责「`List<String>` 在 C 里是 `hi_slist`」。
fn shared_method_c_type(receiver_ty: &str, method: &str) -> Option<&'static str> {
    let doc_ty = crate::stdlib_types::doc_type_of_c_ctype(receiver_ty)?;
    let text = crate::stdlib_types::member_return_text(doc_ty, method)?;
    // `Duration` 的换算方法恒为浮点。文档写 `-> Number`，这里的 `Number`
    // 是方法的固有约定（换算结果带小数），不是泛型推导——与 `List.sum()` 的
    // `Number`（跟随元素类型）语义不同。
    // `d.to(.milliseconds)` 是**整数**（文档写 `-> Integer`，向零截断），
    // 而 `toMillis` / `toSeconds` / … 那批是**浮点**（文档写 `-> Number`）。
    // 判据是「方法名恰好是 `to`」这一条要**排除掉**，否则 `to` 会被当成换算族，
    // 产物印成 `93600000.0` 而解释器给 `93600000`。
    // 判据是**逐个方法名**，不是前缀：`toMillis` 的文档是 `-> Integer`，
    // 落成浮点会让产物印 `93600000.0`（LLVM 侧是 `i64`，三路立刻不一致）。
    // `to` 同样不在这个名单里——它也是整数（见 time.md 的 `d.to(.unit) -> Integer`）。
    // 这一族只剩真正带小数的四个。
    if receiver_ty == "hi_duration"
        && matches!(method, "toSeconds" | "toMinutes" | "toHours" | "toDays")
    {
        return Some("hi_float");
    }
    c_type_of_doc_return(text)
}

/// 文档返回类型文本 → C 类型名（仅限能静态确定的）。
///
/// `None` 表示「文档说了，但 C 里没有唯一表示」——比如泛型 `T`、
/// 或列表分稠密（`hi_ilist`）/ 稀疏（`hi_slist`）而文档不区分。
/// **不猜**：猜错会让后续方法分派落到错误的表上。
fn c_type_of_doc_return(text: &str) -> Option<&'static str> {
    // Result 的各种聚合由后端按载荷决定，这里不接管。
    if crate::stdlib_types::result_payloads(text).is_some() {
        return None;
    }
    let trimmed = text.trim();
    if trimmed.ends_with('?') {
        return None;
    }
    // `Number` 能不能落成 `hi_float`，取决于**这是不是泛型推导**：
    // - `Duration.toMinutes() -> Number` 是方法的固有约定，恒为浮点 → 可以落；
    // - `List.sum() -> Number` 跟随元素类型，整数列表是整数 → 不能落。
    // 类型名同是 `Number`，语义不同。这里只接「换算类」的确定性来源：
    // 由 `shared_method_c_type` 的调用方按方法名区分，而不是在这里猜。
    // 列表的表示由**元素类型**决定，不是猜：`hi_slist` 存 `const char*`，
    // `hi_ilist` 存 `hi_int`。`List<T>` 这种泛型参数文档才写不出元素类型。
    if let Some(element) = trimmed.strip_prefix("List<").and_then(|t| t.strip_suffix('>')) {
        return match element.trim() {
            "String" => Some("hi_slist"),
            "Integer" | "int" | "Number" => Some("hi_ilist"),
            "Entry" => Some("hi_slist"),
            _ => None,
        };
    }
    match trimmed {
        "Integer" | "int" => Some("hi_int"),
        "String" => Some("const char*"),
        "Boolean" => Some("int"),
        "DateTime" => Some("hi_datetime"),
        "Duration" => Some("hi_duration"),
        // `Number` **不接管**：文档用它表示「可能是整数也可能是浮点」，
        // 后端按实参/元素类型决定。`List.sum` 就是例子——文档写 `-> Number`，
        // 而 C 后端对整数列表返回 `hi_int`，翻成 `hi_float` 会让打印器选错
        // （`hi_print_float` vs `hi_print_int`，产物立刻不同）。
        // 列表分稠密/稀疏、Map 的键值类型文档写不全——同样交给手写表。
        _ => None,
    }
}

#[cfg(test)]
mod shared_method_tests {
    use super::*;

    /// 文档能确定的方法返回类型，共享表必须答得出来。
    ///
    /// 每一条都是「文档写了、C 里也有唯一表示」的组合。
    #[test]
    fn documented_methods_map_to_c_types() {
        let cases = [
            ("const char*", "split", "hi_slist"),
            ("const char*", "to", "const char*"),
            ("hi_ilist", "join", "const char*"),
            ("hi_regex *", "replace", "const char*"),
            ("hi_datetime", "toIso", "const char*"),
            ("hi_datetime", "add", "hi_datetime"),
            ("hi_datetime", "until", "hi_duration"),
            // 补齐 time.md 之后新进共享表的三项（原先只有在手写表里）：
            // 它们必须与手写表给出同一个 C 类型，否则共享表接管反而会改变产物。
            ("hi_datetime", "format", "const char*"),
            ("hi_datetime", "unixMillis", "hi_int"),
            ("hi_datetime", "inZone", "hi_datetime"),
            // `Countable.isEmpty`（`list.md:17` / `map.md:22`）：返回 Boolean → C 的 int。
            // 两种列表与映射同一条；判型与发码都不必各自再认一遍返回类型。
            ("hi_ilist", "isEmpty", "int"),
            ("hi_slist", "isEmpty", "int"),
            ("hi_map", "isEmpty", "int"),
        ];
        for (receiver, method, expected) in cases {
            assert_eq!(
                shared_method_c_type(receiver, method),
                Some(expected),
                "{receiver} 上的 {method} 应当映射到 {expected}"
            );
        }
    }

    /// **文档说不清就必须返回 `None`**，不许猜。
    ///
    /// `List.sum` 是最典型的例子：文档写 `-> Number`（表示「可能是整数也可能是浮点」），
    /// 而后端按元素类型返回。翻成 `hi_float` 会让整数列表的 `sum` 用浮点打印器，
    /// 产物立刻不同（`06-collections` 实测）。
    #[test]
    fn ambiguous_documents_answer_none() {
        // `Number`：二进制上是整数还是浮点由实参决定。
        assert_eq!(shared_method_c_type("hi_ilist", "sum"), None);
        // 泛型 `T`：`Iter.sum()` 的返回类型跟随元素。
        assert_eq!(shared_method_c_type("hi_ilist", "fold"), None);
        // 泛型 `List<T>`：分不清稠密/稀疏。
        assert_eq!(shared_method_c_type("hi_ilist", "sorted"), None);
        // 可空类型：文档写 `Integer?`，C 里有专门的 opt 聚合。
        assert_eq!(shared_method_c_type("const char*", "indexOf"), None);
        // 文档里没有的方法：查不到就答 None，不猜。
        //
        // 这条原来用 `hi_datetime` 的 `format` 当样本——那时它是「后端有、文档没有」。
        // 该成员已补进 time.md（`stdlib_types::BACKEND_ONLY` 因此清空），
        // 于是样本改成**真的不存在**的名字；`format` 的正向映射在
        // `documented_methods_map_to_c_types` 里锁着。
        assert_eq!(shared_method_c_type("hi_datetime", "noSuchDocumentedMethod"), None);
        // 泛型参数 `List<K>`：文档写不出元素类型，分不清稠密/稀疏。
        assert_eq!(shared_method_c_type("hi_map", "keys"), None);
    }
}

/// Json 构造器模式 → 运行时种类：**唯一判决点**的回归测试。
///
/// 这组测试是「不给两个后端各写一份名字白名单」的凭据：正例证明六个名字都接得上
/// `json::KIND_*`，反例证明用户 union 的名字（`Attack`）与文本常量**不会**被误认。
#[cfg(test)]
mod json_kind_tests {
    use super::*;

    /// 六个构造器模式逐个命中，编号与运行时/解释器共用的 `json::KIND_*` 一致。
    #[test]
    fn json_patterns_map_to_runtime_kinds() {
        let cases = [
            ("JsonNull", JsonKind::Null),
            ("JsonBool", JsonKind::Bool),
            ("JsonNumber", JsonKind::Number),
            ("JsonString", JsonKind::String),
            ("JsonArray", JsonKind::Array),
            ("JsonObject", JsonKind::Object),
        ];
        assert_eq!(
            cases.len(),
            JsonKind::NAMES.len(),
            "名字表与种类枚举要同步（新增变体时两处一起改）"
        );
        for (name, kind) in cases {
            assert_eq!(json_kind_of(name), Some(kind), "{name} 没有落到 {kind:?}");
            assert!(
                JsonKind::NAMES.contains(&name),
                "{name} 不在报错用的名字表里，报错会漏掉它"
            );
        }
        // 编号必须是运行时那一份：解释器 `json::kind()` 与原生运行时
        // `hi_json_kind_value` → `rt_json_kind` → `json::kind()` 用的是同一组常量。
        assert_eq!(JsonKind::Null.code(), crate::json::KIND_NULL);
        assert_eq!(JsonKind::Bool.code(), crate::json::KIND_BOOL);
        assert_eq!(JsonKind::Number.code(), crate::json::KIND_NUMBER);
        assert_eq!(JsonKind::String.code(), crate::json::KIND_STRING);
        assert_eq!(JsonKind::Array.code(), crate::json::KIND_ARRAY);
        assert_eq!(JsonKind::Object.code(), crate::json::KIND_OBJECT);
        // 六个编号互不相同：抄成重复值时两个变体会走同一分支（静默错分支）。
        let mut codes: Vec<i64> = cases.iter().map(|(_, kind)| kind.code()).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), cases.len(), "种类编号有重复");
    }

    /// **反例比正例更重要**：表外的名字必须返回 `None`。
    ///
    /// 若这里失败，说明判决点开始「猜形状」（比如按 PascalCase 前缀认），
    /// 后果是把用户 union 的 `Attack` 当成 Json 种类——不报错、静默走错分支。
    #[test]
    fn non_json_names_are_not_json_kinds() {
        for name in [
            "Attack",
            "Defend",
            "Ok",
            "Err",
            "Json",
            "json",
            "jsonnull",
            "JsonNull(",
            "JsonFoo",
            "\"JsonObject\"",
            "",
        ] {
            assert_eq!(json_kind_of(name), None, "{name} 不该被当成 Json 种类");
        }
    }

    /// Json 句柄的两种既有写法都认，别的 `hi_json_*` 聚合一律不认。
    #[test]
    fn json_ctype_accepts_both_spellings_only() {
        assert!(is_json_ctype("hi_json*"));
        assert!(is_json_ctype("hi_json *"));
        for other in [
            "hi_json",
            "hi_json_result",
            "hi_json_str_result",
            "hi_json_error",
            "const char*",
            "hi_map",
        ] {
            assert!(!is_json_ctype(other), "{other} 不是 Json 句柄");
        }
    }
}

/// 模式常量的**写法分类**与「命中什么」：唯一判决点的回归测试。
///
/// 反例比正例更重要（`docs/loop-checklist.md`）：判错的后果不是「报错」，而是
/// **静默走错分支**——`true` 曾被编成 union 变体 0（于是 `let b = true` 命中
/// `false` 分支）、`1.5` 曾被当成变体名。
#[cfg(test)]
mod pattern_constant_tests {
    use super::*;

    #[test]
    fn boolean_literals_are_not_variant_names() {
        assert!(matches!(
            classify_pattern_text("true"),
            PatternText::Boolean(true)
        ));
        assert!(matches!(
            classify_pattern_text("false"),
            PatternText::Boolean(false)
        ));
    }

    #[test]
    fn numeric_literals_are_parsed() {
        assert!(matches!(
            classify_pattern_text("1"),
            PatternText::Integer(1)
        ));
        // 下划线分隔符：C 里不是合法记号，解析时去掉（否则会被当成变体名）。
        assert!(matches!(
            classify_pattern_text("1_000"),
            PatternText::Integer(1000)
        ));
        assert!(matches!(
            classify_pattern_text("-2"),
            PatternText::Integer(-2)
        ));
        assert!(matches!(
            classify_pattern_text("1.5"),
            PatternText::Number(value) if value == 1.5
        ));
        assert!(matches!(
            classify_pattern_text("1e3"),
            PatternText::Number(value) if value == 1000.0
        ));
    }

    /// 反例：`f64::from_str` 能解析 `inf` / `NaN`，但它们在模式位置只可能是名字。
    #[test]
    fn words_that_parse_as_floats_stay_names() {
        for name in ["inf", "-inf", "NaN", "Attack", "JsonNull", "get"] {
            assert!(
                matches!(classify_pattern_text(name), PatternText::Name(_)),
                "{name} 应当按变体名处理"
            );
        }
    }

    #[test]
    fn quoted_literals_stay_text() {
        assert!(matches!(
            classify_pattern_text("\"1\""),
            PatternText::Text(_)
        ));
        assert!(matches!(
            classify_pattern_text("\"\""),
            PatternText::Text(_)
        ));
    }

    #[test]
    fn boolean_subject_matches_only_boolean_constants() {
        use ScalarSubject::Boolean;
        assert!(matches!(
            scalar_match(Boolean, "true"),
            ScalarMatch::Integer(1)
        ));
        assert!(matches!(
            scalar_match(Boolean, "false"),
            ScalarMatch::Integer(0)
        ));
        // 严格相等：布尔值不与 1 / 0 这些**整数常量**相等。
        assert!(matches!(
            scalar_match(Boolean, "1"),
            ScalarMatch::Never
        ));
    }

    /// 缺陷 2 的判决：整数模式匹配不上 Number 主语（`2.0` 也不等于 `2`）。
    #[test]
    fn number_subject_never_matches_an_integer_pattern() {
        use ScalarSubject::Number;
        assert!(matches!(
            scalar_match(Number, "2"),
            ScalarMatch::Never
        ));
        assert!(matches!(
            scalar_match(Number, "2.0"),
            ScalarMatch::Number(value) if value == 2.0
        ));
        assert!(matches!(
            scalar_match(Number, "true"),
            ScalarMatch::Never
        ));
    }

    #[test]
    fn integer_subject_never_matches_a_float_pattern() {
        use ScalarSubject::Integer;
        assert!(matches!(
            scalar_match(Integer, "1.5"),
            ScalarMatch::Never
        ));
        assert!(matches!(
            scalar_match(Integer, "true"),
            ScalarMatch::Never
        ));
        assert!(matches!(
            scalar_match(Integer, "1"),
            ScalarMatch::Integer(1)
        ));
    }

    /// union 变体名落在**非 union** 主语上：结论是「恒不命中」，不是报错。
    ///
    /// 解释器比的是 `Value` 枚举本身（`Value::Bool(true) != Value::Variant("Attack")`、
    /// `Value::Int(0) != Value::Variant("Attack")`），所以它跑得通、走 `_`。
    /// 后端若在这里报错，就是「run 能过、build 不过」——同一语言两种行为；
    /// 若按枚举编号比（`Attack` = 0），就是**静默错值**：`switch 0 { Attack => … }`
    /// 会在两个后端里命中，而解释器说 `other`（2026-11-29 实测）。
    #[test]
    fn variant_names_never_match_non_union_subjects() {
        for subject in [
            ScalarSubject::Boolean,
            ScalarSubject::Integer,
            ScalarSubject::Number,
        ] {
            assert!(
                matches!(scalar_match(subject, "Attack"), ScalarMatch::Never),
                "{subject:?} 上的变体名应当恒不命中"
            );
        }
    }

    /// 变体名只对 **union 主语**有意义（那是「按枚举编号比」的唯一合法场合）。
    #[test]
    fn variant_names_match_only_union_subjects() {
        assert!(matches!(
            scalar_match(ScalarSubject::Union, "Attack"),
            ScalarMatch::Variant("Attack")
        ));
        for pattern in ["1", "1.5", "true", "\"Attack\""] {
            assert!(
                matches!(scalar_match(ScalarSubject::Union, pattern), ScalarMatch::Never),
                "union 主语上的模式 {pattern} 应当恒不命中"
            );
        }
    }

    /// 带引号的文本模式对任何标量主语都不命中（严格相等）。
    #[test]
    fn text_pattern_never_matches_a_scalar_subject() {
        for subject in [
            ScalarSubject::Boolean,
            ScalarSubject::Integer,
            ScalarSubject::Number,
            ScalarSubject::Union,
        ] {
            assert!(
                matches!(scalar_match(subject, "\"1\""), ScalarMatch::Never),
                "{subject:?} 上的文本模式应当恒不命中"
            );
        }
    }

    /// `==` 的跨族判决：族别不同 → 恒不相等；同族 → 交回后端原生比较。
    ///
    /// 反例比正例重要：**同族必须返回 `None`**（不是 `Some(true)`）——本判决只
    /// 负责「后端替语言做了隐式提升」这一类，同族里的相等仍由各后端自己发指令
    /// （整数 `icmp`、浮点 `fcmp`、文本 `strcmp`）。
    #[test]
    fn equality_is_strict_across_families() {
        use EqFamily::*;
        // 2026-11-29 实测错值的那一条：C / LLVM 都印 true，解释器 false。
        assert_eq!(strict_equality(Integer, Number), Some(false));
        assert_eq!(strict_equality(Boolean, Integer), Some(false));
        assert_eq!(strict_equality(Text, Integer), Some(false));
        assert_eq!(strict_equality(Union, Integer), Some(false));
        assert_eq!(strict_equality(Text, Boolean), Some(false));
        for family in [Boolean, Integer, Number, Union, Text] {
            assert_eq!(strict_equality(family, family), None);
        }
    }

    /// 两种后端的类型名到族别的映射：认得的给出族，认不得的必须 `None`
    /// （`None` = 退回原生比较，不许在这里瞎归族）。
    #[test]
    fn eq_family_maps_only_known_representations() {
        use EqFamily::*;
        assert_eq!(EqFamily::of_ctype("int"), Some(Boolean));
        assert_eq!(EqFamily::of_ctype("hi_int"), Some(Integer));
        assert_eq!(EqFamily::of_ctype("hi_float"), Some(Number));
        assert_eq!(EqFamily::of_ctype("const char*"), Some(Text));
        for other in ["hi_result", "hi_ilist", "void", "hi_map", "User"] {
            assert_eq!(EqFamily::of_ctype(other), None, "{other} 不该被归族");
        }
        assert_eq!(EqFamily::of_llvm("i32"), Some(Boolean));
        assert_eq!(EqFamily::of_llvm("i64"), Some(Integer));
        assert_eq!(EqFamily::of_llvm("double"), Some(Number));
        assert_eq!(EqFamily::of_llvm("i8*"), Some(Text));
        for other in ["%hi_result", "i1", "void", "%hi_map"] {
            assert_eq!(EqFamily::of_llvm(other), None, "{other} 不该被归族");
        }
    }
}
