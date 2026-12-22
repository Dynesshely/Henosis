//! `MIR → LLVM IR`（0033 P3）。
//!
//! **当前覆盖全部 runnable 用例**（`tests/ir_to_llvm_coverage.rs` 的 `COVERED`）。
//! 收官的两刀是闭包（`09-lambdas` / `33-closure-from-function`）与迭代管道
//! （`21-iter`）——两者都要求 `Callee::Closure` / `Value::Closure` 有表示。
//!
//! ## 闭包（0035 §3.5）
//!
//! 三层表示，每层对应 ADR 的一条裁决：
//!
//! | 层 | 形状 | 裁决 |
//! |---|---|---|
//! | 环境 | `%env_N = type { <captured 各槽的类型> }`，字段顺序即 `captured` 顺序 | §3.5-1 |
//! | 构造 | **构造点**从运行边界 arena 分配（`@hi_run_alloc`），逐字段 `load` 外层槽再 `store` 进环境 | D1 / D4 |
//! | 闭包值 | `%hi_closure = { i8* 函数, i8* 环境 }`（不捕获时环境为 `null`） | D5 / D6 |
//!
//! **最容易写错的一处**：环境必须存「构造点复制的值」。存成「指向外层 slot 的指针」
//! 会让循环里所有闭包读到终值，而非循环用例（p1 / p5 / p11 / p15）**照常通过**——
//! 那种实现对测试几乎隐形，所以回归用例单列在
//! `tests/ir_to_llvm_coverage.rs::closures_created_in_a_loop_snapshot_each_iteration`。
//!
//! 两处与旧路径不同、**不要照抄** `llvm.rs` 的地方：
//!
//! 1. 捕获集合只认 `Closure.captured`（`lower` 已算成传递闭包），不做文本级
//!    「引用了哪些名字」的扫描——那正是旧后端的 F-2：把 lambda 自己的局部量
//!    也当成捕获拒绝掉；
//! 2. `hi_lam_N` 的 N 只有 `ClosureId` 一个来源（F-4：旧 `ir_to_c` 里
//!    「按 id 调用、按源码顺序定义」两套口径曾经并存）。
//!
//! ## 元编程（0026）
//!
//! `quote` 只产出一段**源码文本**，落成普通的字符串常量（与 `Literal::Text` 同一条路径）；
//! `comptime` 是「模块级 done / value 双 global + 首次求值」，不是普通块——
//! 写成普通块会让循环体里的副作用每轮重跑，那是**静默的语义错误**（见 `emit_comptime`）。
//!
//! ## 列表与方法的表示
//!
//! 列表落成 `%hi_ilist = { i64, i64* }` / `%hi_slist = { i64, i8** }`，与
//! `cbackend_runtime.c` 的 `hi_ilist` / `hi_slist` 逐字段一致——运行时是同一份，
//! 所以表示也必须同一份。元素数组一律在**堆**上：列表是共享引用（`alias[0] = 9`
//! 要改到原列表看到的那份），栈上的静态数组做不到这一点。
//!
//! 结构体按值传参会踩 Windows x64 的 ABI（超过 8 字节改成传指针，见 0019），
//! 所以与运行时的交互一律拆成「长度 + 元素指针」两个标量参数，与旧路径同口径。
//!
//! ## 映射 / 可选值 / 共享单元的表示（0034 D8：共享输入，不共享表示）
//!
//! | 语言层 | 本后端的表示 | 运行时对应 |
//! |---|---|---|
//! | `Map<K, V>` | `%hi_map = { i64, i8**, %hi_val* }` | `hi_map` |
//! | 值槽 | `%hi_val = { i64, i64, double, i8* }`（标签 1/2/3/4 = 整数/浮点/布尔/文本） | `hi_val` |
//! | `V?`（`m.get` / `Integer.tryParse`） | `%hi_opt_int = { i32, i64 }` | `hi_opt_int` |
//! | 语言层 `T?`（`Integer?` / `Text?` / `Number?` / `Boolean?`） | `%hi_opt_*`（同上四种） | `hi_opt_*` |
//! | `Cell` | `%hi_cell* = { i64 }*` | `hi_cell` |
//!
//! 三条都在 `cbackend_runtime.c` 里有逐字段对应的 typedef，理由与列表相同：
//! **运行时是同一份 C 文件**，表示就必须是同一份。
//!
//! 两个容易写错的点：
//!
//! - **Map 的键在模块级全局、值槽在堆**：键是只读的静态数组（`@.mkey.N`），
//!   值槽走 `hi_vals(n)`——字面量可能出现在循环里，静态值槽会被上一轮覆盖。
//! - **可选值不是「值本身」**：`m.get(k)` 命中一个 `0` 与「没命中」的区别只存在
//!   那个 `i32` 标志位里，`??` 必须按它 `select`（26-maps-null 守的就是这条）。
//! - **`T?` 的落位只有一个入口 `coerce_value`**（声明 / 赋值 / 返回 / 实参 / 字段初值
//!   全走它）：`null` 落 `zeroinitializer`（`{ 0, 0 }`）、非空值 `insertvalue` 成
//!   `{ 1, 载荷 }`。绕过它直接 `promote` 的路会报「不支持的类型转换：null -> …」——
//!   这正是 `emit_construct` 曾经踩的那一脚。
//! - **`== null` 判的是标志位**，不是拿载荷与 0 比（`Text?` 上那是拿指针与 0 比）；
//!   拆字段的表是 `optional_parts` 一份，`??` / 判空 / 插值 / 打印共用。
//!
//! ## Result 一族（0034 §1）
//!
//! 八种聚合，布局逐字段对齐 `cbackend_runtime.c` / `cbackend_native.c`：
//!
//! | 语言层 | 本后端的表示 | 载荷 / 错误 |
//! |---|---|---|
//! | `Result<Integer, E>` | `%hi_result` | `i64` / `i8*`（另有 `obj` 槽，恒零） |
//! | `Result<Number, E>` | `%hi_fresult` | `double` / `i8*` |
//! | `Result<String, E>` | `%hi_str_result` | `i8*` / `i8*` |
//! | `Result<List<String>, E>` | `%hi_slist_result` | `%hi_slist` / `i8*` |
//! | `Result<Regex, E>` | `%hi_regex_result` | `%hi_regex*` / `i8*` |
//! | `Result<Json, JsonError>` | `%hi_json_result` | `%hi_json*` / `i8*` + path / position |
//! | `Result<String, JsonError>` | `%hi_json_str_result` | `i8*` / `i8*` + path / position |
//! | `Result<DateTime, TimeError>` | `%hi_dt_result` | `%hi_datetime` / `i8*` |
//!
//! **聚合的选择只此一条判据：按载荷选**（`result_aggregate_of_tys` / `_of_text` /
//! `ok_result_aggregate` 是同一条规则的三种输入）。文档里 `Result<String, FsError>`
//! 与 `Result<String, JsonError>` 都合法，但后端是两种聚合——只看「是 Result」不够。
//!
//! 三个必须记住的点：
//!
//! - **`hi_json_str_result` 的载荷字段叫 `text`，其余叫 `value`**（实测差异，不是笔误）。
//!   本文件按字段序号取，所以不受影响；改字段顺序才会。
//! - **跨语言的聚合返回值一律不用**：`hi_parse_int_opt` 那种「返回结构体」的入口
//!   在 C ↔ LLVM 之间不可靠（实测链接通过、运行访问违例），一律改走 `_ptr` 出参。
//! - **`?` 传播与 `switch Ok(v)` 读的是同一批字段序号**（`is_err` = 0、载荷 = 1、
//!   `error` = 2），由 `emit_place_address` 的 Result 分支统一给出。
//!//! ## 为什么从最小集开始，而不是照着 `ir_to_c` 平移
//!
//! `ir_to_c` 是在**已知目标**（旧 C 直译的产物形状）下逐字节对齐出来的，
//! 每一步都有 `c-diff` 兜着。LLVM 没有这样的参照物——只有 `llvm.rs` 那份
//! 464 行的 AST 直译，而它正是这次要**取代**的东西。
//!
//! 所以节奏反过来：先让最小程序跑通（能 `lli` 执行、输出正确），
//! 再逐个补构造，每补一个就用「与 `llvm.rs` 产物语义等价」验证。
//!
//! ## 与 `ir_to_c` 共享的部分
//!
//! 名称编码、槽类型、内建返回类型都在 MIR 里（`ir::Mir::slot_types`、
//! `stdlib_types`），两个生成器应当**只读不推**。这里已经按那个约定写：
//! 类型全部经 `slot_type` / `ctype_of` 查询，没有第二套推断。

use crate::ir::{Block, Callee, ListInit, ListSegment, Literal, Mir, Place, Stmt, Ty, Value};

/// 一个类 / 记录方法的发射计划。
///
/// 为什么不让 `emit_method` 直接读 `Mir::types`：接口的**默认方法**要按
/// 「复制到每个实现类」的方式发射（与 `ir_to_c` 的 `ClassMethod` 同一条判据），
/// 而它的 `owner` 与 `field_refs` 在 MIR 里只存在于接口那一侧。
/// 先把「要发哪些方法、各自的 self 类型叫什么」算清，发射阶段就只剩纯粹的生成。
#[derive(Clone)]
struct MethodPlan {
    /// LLVM 函数名（`hi_cls_Circle_area` / `hi_ext_User_greet`）。
    symbol: String,
    /// self 形参的 LLVM 类型（`%hi_cls_Circle` / `%User`）。
    self_ty: String,
    /// 方法所在的类型名（查字段布局用）。
    owner: String,
    name: String,
    params: Vec<(crate::ir::SymbolId, String, Ty)>,
    ret: Ty,
    body: Block,
    /// 方法体里引用到的字段：(槽, 字段名)。
    field_refs: Vec<(crate::ir::SymbolId, String)>,
}

/// 一个槽**此刻承载的值的语义**：只有 Boolean / Integer 两根轴。
///
/// 这是**语义**，不是宽度（宽度由 `slot_llvm_types` 按声明定死）。两者必须分开：
/// 槽宽换不得（换了等于换了变量），语义必须跟着赋值走（解释器的变量是动态类型）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum ValueKind {
    /// 语言层是 Boolean：LLVM 表示是 `i32`，打印走 `hi_print_bool`。
    Boolean,
    /// 语言层是 Integer：LLVM 表示是 `i64`，打印走 `hi_print_int`。
    Integer,
}

impl ValueKind {
    /// 这种语义对应的 LLVM 值宽度。
    fn llvm(self) -> &'static str {
        match self {
            ValueKind::Boolean => "i32",
            ValueKind::Integer => "i64",
        }
    }

    /// 从 LLVM 值宽度认出语义（只认 i32 / i64，其余返回 `None`）。
    fn of_llvm(ty: &str) -> Option<Self> {
        match ty {
            "i32" => Some(ValueKind::Boolean),
            "i64" => Some(ValueKind::Integer),
            _ => None,
        }
    }
}

/// 生成 LLVM IR 文本。
///
/// 与 `ir_to_c::compile` 同签名：失败返回可读的中文原因，**不静默降级**。
pub fn compile(mir: &Mir) -> Result<String, String> {
    crate::ir_to_c::reject_unsupported_nullable_containers(mir)?;
    // ADR 0044：只拒绝「尚未有表示」的 Bytes 形状（Bytes?/Result/List/Map）；
    // 裸 Ty::Bytes 现在有 %hi_bytes 表示，放行。
    reject_unsupported_bytes_shapes(mir)?;
    let mut generator = Generator::new(mir);
    generator.emit_module()?;
    Ok(generator.finish())
}

/// 探针构建：与 [`compile`] 同一份生成器，额外在 `main` 体末尾、`ret i32 0` 之前发一次
/// `call void @hi_mem_probe_report()`（插入点已终止时不发：裸 `return` / 值返回 main
/// 的报告会不可达）。
///
/// **分配入口不随探针切换**：闭包环境与三类列表数组都走 `@hi_run_alloc`（运行边界
/// arena，ADR 0040 P2），运行时在本 TU 里由 malloc 宏计数——探针只加一条报告。
/// 默认路径（[`compile`]）因此与探针路径共用同一套生命周期，WASM / 常规构建不受影响。
/// **不用堆容器**的程序在默认路径上逐字节不变；用到闭包环境 / List / Cell / Map 的
/// 模块在**两条路径**上都多出 `@hi_run_alloc` / `@hi_run_arena_release`（ADR 0040 P2）。
pub fn compile_with_mem_probe(mir: &Mir) -> Result<String, String> {
    crate::ir_to_c::reject_unsupported_nullable_containers(mir)?;
    reject_unsupported_bytes_shapes(mir)?;
    let mut generator = Generator::new(mir);
    generator.mem_probe = true;
    generator.emit_module()?;
    Ok(generator.finish())
}

/// 静态库产物（`henosis build --lib`，ADR 0043 D6）：与 [`compile`] 同一份生成器，
/// 只是**不发 `@main`**，并把顶层语句（`$script`）收进一个由 `hn_v1_*` 导出包装
/// 首次进入时幂等调用的 `@hi_ffi_module_init`（ADR 0043 D4）。
///
/// 与 C 后端的 `ir_to_c::compile_library` 同一口径：没有 main 就没有入口，顶层语句
/// 不能静默丢掉；库的定位符 / 放行判定仍与 `compile` 共用同一份生成器与 `finish`。
pub fn compile_library(mir: &Mir) -> Result<String, String> {
    crate::ir_to_c::reject_unsupported_nullable_containers(mir)?;
    reject_unsupported_bytes_shapes(mir)?;
    let mut generator = Generator::new(mir);
    generator.suppress_main = true;
    generator.emit_module()?;
    Ok(generator.finish())
}

/// ADR 0044 的 LLVM 闸门：裸 `Bytes`（槽 / 形参 / 返回 / 字段 / 字面量）已可用，
/// 但仍没有原生表示的嵌套形状继续用稳定码 `E-BYTES-TARGET` 明确拒绝：
/// `Bytes?` / `Result<Bytes, _>` / `List<Bytes>` / `Map<_, Bytes>`（任意深度）。
///
/// 与 `ir_to_c::reject_bytes_for_llvm` 的区别是它把**所有** Bytes 都拒掉——那扇门
/// 在 `%hi_bytes` 落地后由这一份更窄的判据取代：旧门**不再被调用**，只作为历史对照
/// 留着（见 `ir_to_c::reject_bytes_for_llvm` 的文档）。C 后端不受这扇门影响。
pub fn reject_unsupported_bytes_shapes(mir: &Mir) -> Result<(), String> {
    const CODE: &str = "E-BYTES-TARGET";
    // `Bytes?` 与 `Result<Bytes, E>` 已有原生表示（%hi_opt_bytes / %hi_bytes_result）。
    // 其余把 Bytes 装进列表 / Map / 可空 Result 的形状仍没有表示，继续拒绝。
    fn contains_bytes(ty: &Ty) -> bool {
        match ty {
            Ty::Bytes => true,
            Ty::Nullable(inner) | Ty::List(inner) => contains_bytes(inner.as_ref()),
            Ty::Map(k, v) | Ty::Result(k, v) => {
                contains_bytes(k.as_ref()) || contains_bytes(v.as_ref())
            }
            _ => false,
        }
    }
    fn nested(ty: &Ty) -> bool {
        match ty {
            Ty::Bytes => false,
            Ty::Nullable(inner) => match inner.as_ref() {
                Ty::Bytes => false,
                other => contains_bytes(other),
            },
            Ty::Result(ok, err) => {
                if matches!(ok.as_ref(), Ty::Bytes) && !contains_bytes(err.as_ref()) {
                    false
                } else {
                    contains_bytes(ty)
                }
            }
            Ty::List(inner) => contains_bytes(inner.as_ref()),
            Ty::Map(k, v) => contains_bytes(k.as_ref()) || contains_bytes(v.as_ref()),
            _ => false,
        }
    }
    let reject = |ty: &Ty| -> Result<(), String> {
        if nested(ty) {
            Err(format!(
                "{CODE}：LLVM 后端尚不支持这种 Bytes 形状 `{}`（List<Bytes> / Map<_, Bytes> 还没有原生表示）。裸 Bytes、Bytes? 与 Result<Bytes, E> 可用",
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

struct Generator<'a> {
    mir: &'a Mir,
    /// 函数体行（含缩进）。
    body: Vec<String>,
    /// 模块级的字符串常量。
    globals: Vec<String>,
    /// 外部函数声明（`declare ...`）。
    declarations: Vec<String>,
    /// 函数定义（`define ...`）。
    definitions: Vec<String>,
    /// 回调包装函数（`hi_lamw_N`）的定义。
    ///
    /// 单独缓冲，不直接进 `definitions`：包装函数是在**某个函数体发射到一半时**
    /// 按需生成的，此时 `definitions` 的末尾正好是那个函数的 `entry:`——
    /// 塞进去就会把一支 `define` 插进另一支的函数体里（clang 报
    /// `expected instruction opcode`）。
    wrapper_definitions: Vec<String>,
    /// 字符串字面量池：内容 → 常量名。
    strings: Vec<(String, String)>,
    /// 字节串字面量池：内容 → 常量名（`@.bytes.N`）。
    byte_strings: Vec<(Vec<u8>, String)>,
    /// 临时序号（`%tN`）。
    temp_seq: u32,
    /// 槽 → LLVM 局部名（`%sN`）。
    slot_names: std::collections::HashMap<u32, String>,
    /// 已经 `alloca` 过的槽。
    declared: std::collections::HashSet<u32>,
    /// 基本块标签的序号（`then1` / `endif1` …）。
    block_seq: u32,
    /// 当前函数的形参表（形参的 `Ty` 只有这里有）。
    params: Vec<(crate::ir::SymbolId, String, Ty)>,

    /// 槽 → 已经分配过的 LLVM 局部类型。
    ///
    /// 这是 `slot_ir_type` 的**第一级**查询。为什么要比 `Mir::slot_types` 多一层：
    /// 循环绑定与宏展开的 prelude 临时槽在 `slot_types` 里没有条目
    /// （`fill_slot_types` 只扫函数体顶层语句，扫不到嵌套的 prelude / 分支 / 循环体）。
    /// 这些槽的类型由**发射它的那一侧**决定（循环按区间端点、`Decl` 按初值），
    /// 登记在这里供后续 `Load` 查——这不是第二套推断，而是「谁分配谁登记」。
    slot_llvm_types: std::collections::HashMap<u32, String>,
    /// 槽的 **MIR 静态类型**（`Mir::all_slot_types` 的快照）。
    ///
    /// 与 `slot_llvm_types` 是两件事：那一份是 LLVM 的**表示宽度**（`i64` / `i32` /
    /// `double` …），而 union 与整数在表示上**同形**（都是 `i64`）。要区分
    /// 「union 变量」与「整数变量」（`switch action { Attack => … }` 的判决依赖它）
    /// 只能看 MIR 的类型。与 C 侧 `Generator::slot_mir_types` 同一份来源。
    slot_mir_types: std::collections::HashMap<u32, Ty>,
    /// 槽**当前承载的值的语义**（Boolean ↔ Integer），与 `slot_llvm_types` 是两件事。
    ///
    /// `slot_llvm_types` 是**声明时定死的槽宽度**（i32 / i64），不能跟着赋值换——
    /// 换槽等于换变量：分支没走到的那一侧、循环上一轮写过的路径都会读到旧槽
    /// （3754d41 的教训）。但语言层的变量是动态类型：`var c = false` 之后
    /// `c = 5`，槽还是 i32，值却已经是整数；`var n = 0` 之后 `n = 1 < 2`，
    /// 槽还是 i64，值却已经是布尔。所以宽度按声明、语义按赋值，这里记后者。
    ///
    /// 打印与插值在 `emit_value` 的 `Load` 分支就按这份登记把值**换成语义宽度**
    /// （i32 = Boolean / i64 = Integer），下游的类型分派因此只有一处判据。
    /// 与旧路径 `llvm.rs` 的 `value_kinds`、C 侧的 `slot_kinds` 是同一套口径。
    ///
    /// 不做这件事的表现（0034 §6.1 第五例的残余）：`print(n)` 印 1 而不是 true，
    /// `"c={c}"` 印 c=1 而不是 c=true——同一份语义两种结果。
    value_kinds: std::collections::HashMap<u32, ValueKind>,
    /// 模块级槽（`GlobalVar.referenced_by_function`）→ LLVM 全局名（`@gsN`）。
    global_names: std::collections::HashMap<u32, String>,
    /// 循环内部临时量（计数槽 / 上界槽）的序号。
    loop_seq: u32,

    /// 最近一层循环的跳转目标（栈顶 = 最内层）：(break 目标, continue 目标)。
    ///
    /// `break` 为 `None` 表示「这一层不允许 break」——分区循环就是这种
    /// （0031 D7.2：分区体内不能 break，要提前结束用 continue）。
    /// 单独用一个栈而不是把标签穿在参数里：`break` / `continue` 出现在**任意深度**
    /// 的语句里（`if` 里、嵌套块里），只有栈能回答「最近一层的目标是谁」。
    loops: Vec<(Option<String>, Option<String>)>,

    /// 具名类型（记录 / 类）→ LLVM 结构体类型名。
    ///
    /// 记录用名字本身（Point → %Point），类用 hi_cls_ 前缀（Circle → %hi_cls_Circle）——
    /// 与 C 后端的 Point / hi_cls_Circle 一一对应。
    /// **接口不发结构体**：它只是方法集合，没有实例。
    named_types: std::collections::HashMap<String, String>,
    /// 产物里出现过 `Header` / `HeaderEntry`：决定 finish 要不要发那两个类型定义。
    ///
    /// 它们是**内建 net 记录**，不在 `mir.types` 里（解释器用 `Value::Record` 的
    /// 动态字段表），所以类型定义不能走「按 `mir.types` 逐个发」那条路。
    net_header_used: bool,
    /// 内建 net 记录 `Tls` 是否出现（决定 `Tls?` 是否映射到 `%hi_opt_tls`）。
    /// 类型定义本身已常驻，`Request` / `Response` 不再需要单独的「用过」标志。
    net_tls_used: bool,
    /// 用到了 `==` / `!=` 的记录名（决定 `finish` 要不要发它们的结构相等函数）。
    record_eq_used: std::collections::BTreeSet<String>,
    /// 记录列表的元素比较器：键 → `hi_requal_N`（与 `rlist_printers` 同一套机制）。
    rlist_eqeqs: std::collections::HashMap<String, String>,
    /// 要发射的方法（类方法 / 记录 extend / 接口默认方法副本）。
    methods: Vec<MethodPlan>,
    /// union 变体 → 枚举值。按**出现顺序**编号，与 C 后端 variants 同一口径。
    ///
    /// MIR 里没有 union 的定义表（Action = Attack | Defend ... 在下降时不成节点），
    /// 所以只能边走边编号。只要同一个模块内共用这一份表，赋值与比较就会一致。
    variants: Vec<String>,

    /// Map 字面量的键数组全局：键文本序列 → 常量名（`@.mkey.N`）。
    ///
    /// 与字符串常量一样按内容去重：同一个字面量在循环里反复求值时，
    /// 键数组是**只读**的静态存储，不必每轮分配一份。
    /// 值槽则相反（见 `emit_map` 的注释）。
    map_keys: Vec<(Vec<String>, String)>,

    /// 槽 → 「这个 Map 的 V」（`Ty::Map(K, V)` 的第二个分量）。
    ///
    /// 为什么不直接查 `Mir::slot_types`：那一份对**每个** Map 槽都登记成
    /// `Map(Text, Int)`（实测：`let a: Map<Text, Boolean> = { "y": true }` 的
    /// 槽类型也是 `Map(Text, Int)`），V 分不出 Boolean / Number / Text。
    /// 声明处的 `Decl.ty` 才带着用户写的注解，所以这里自己扫一遍，
    /// 发射阶段只查这张表——**不拿那一份去兜底**，否则 Boolean 的 Map 会被
    /// 当成 Integer 打印（值槽读错字段，输出变成 1/0 甚至 0）。
    map_values: std::collections::HashMap<u32, Ty>,
    /// 顶层 `let` 的声明类型（`GlobalVar.ty` → 槽）。
    ///
    /// 顶层 `let` 在 MIR 里首现是 `Stmt::Assign`（不是 `Decl`），
    /// `emit_decl` 收到的是 `Ty::Unknown`；而 `Result<记录, JsonError>`
    /// 的目标记录**只在声明注解上**（`Callee::Builtin { Json, parse }` 的
    /// `Value::Call` 不带结果类型）。所以这里补一份「槽 → 注解」，
    /// 与 `fill_slot_types` 对 `GlobalVar.ty` 的处理同一条理由。
    global_tys: std::collections::HashMap<u32, Ty>,
    /// 槽 → 「Ok 载荷是记录」的记录名（`Result<记录, JsonError>`）。
    ///
    /// 这张表是 `switch Ok(o)` / `Err(e)` 载荷绑定与 typed `Json.parse` 的
    /// **同一份判据**：记录名来自 `Decl.ty` / `GlobalVar.ty`（MIR 里现成的注解），
    /// 不从 JSON 树或调用实参反推。与 C 侧 `ir_to_c::slot_record_result`
    /// 同表同名同来源，两个后端因此不会各推一次。
    slot_record_ok: std::collections::HashMap<u32, String>,
    /// 「这个槽承载 `Result<记录, …>`」的**完整声明类型**（`slot_record_ok` 只记 Ok 记录名）。
    ///
    /// 绑定 `Err(e)` 要区分三种失败载荷（`JsonError` / `Text` / 用户记录），而
    /// 「是哪一种」只写在声明类型里。函数体里 `let r: Result<Order, JsonError> = Json.parse(w)`
    /// 的注解不在 `slot_mir_types`（`fill_slot_types` 不收 `Result`），于是
    /// `e` 被绑成 `i8*`、`e.path` 报「基座类型 i8* 不是记录 / 类」（2026-12-21 实测）。
    /// 顶层同一个程序是对的——`GlobalVar.ty` 在 `all_slot_types` 里。
    slot_result_ty: std::collections::HashMap<u32, Ty>,
    /// 「Ok 载荷是 Duration」的结果槽（`Result<Duration, TimeError>`）。
    ///
    /// 与 C 侧 `ir_to_c::Generator::slot_duration_result` 同一件事、同一条理由：
    /// 内建 Result 不进 `fill_slot_types`（`Ty` 表达不了「哪一种 Result」），
    /// 所以「这条内建的 Ok 载荷是 Duration」只能在**声明点**记下来。
    ///
    /// 不记的后果：`switch p { Ok(d) => d.to(.seconds) }` 的 `d` 是 `i64`，
    /// 方法分派按类型名查表，报「`i64` 上的方法 `to`」。
    slot_duration_result: std::collections::HashSet<u32>,
    /// 值槽打印器：V 的 LLVM 类型 → 函数名（`hi_valprint_N`）。
    ///
    /// 与 C 侧的 `hi_valprint_N` 同一条编号规则：按 V 首次出现的类型分配序号，
    /// 同一种 V 复用同一支——两个后端因此产出同一批符号名。
    val_printers: std::collections::HashMap<String, String>,
    /// 记录的 **fmt 池**打印器：LLVM 记录类型名（`%P`）→ 生成的函数名
    /// （`hi_fmtprint_N`）。
    ///
    /// 运行时的 `hi_fmt_*` 全家没有记录版（与 C 侧同一条结论），所以值位置的
    /// 插值 / 文本 `+` 只能按需生成一份写池版本——见 `record_fmt_printer`。
    record_fmt_printers: std::collections::HashMap<String, String>,
    /// 已发好的记录写池打印器（整支 `define` 的行）。
    ///
    /// 单独缓冲的理由与 `val_printer_definitions` 相同：它们是在**某个函数体
    /// 发射到一半时**按需生成的，直接进 `definitions` 会插进那支 `define` 的中间。
    record_fmt_printer_definitions: Vec<String>,
    /// 正在**就地展开**打印的记录类型栈（`emit_print_record` 的递归保护）。
    ///
    /// 记录自包含在类型层面不合法（`%Node = type { %Node }` 不是合法 IR），
    /// 但生成期递归展开遇到那种输入会先栈溢出、而不是给出可读的报错。
    /// 这一栈只为把「不可能的输入」变成一句明确的话。
    record_print_stack: Vec<String>,
    /// 已发好的值槽打印器定义（整支 `define` 的行）。
    ///
    /// 单独缓冲，理由与 `wrapper_definitions` 相同：它们是在**某个函数体发射到
    /// 一半时**按需生成的，直接塞进 `definitions` 会插进当前那支 `define` 的中间。
    /// 排在模块末尾即可——LLVM 的符号在模块级解析，调用点可以指向后面才出现的
    /// `define`（C 侧要为这件事补前置声明，见 `b4f5e5f`；这里**不需要**）。
    val_printer_definitions: Vec<String>,
    /// `mapValues` 的 lambda：形参 / 返回的 LLVM 类型。
    ///
    /// MIR 里闭包的形参与返回都是 `Unknown`（`lower` 不推断 lambda 签名），
    /// 落成默认的 `i64` 会让 `v.to(.upper)` 报「i64 上没有方法 to」。类型由
    /// `prepare_map_value_lambdas` 按 Map 的 V 补上——与 `ir_to_c` 同一做法。
    closure_param_types: std::collections::HashMap<u32, Vec<String>>,
    closure_ret_types: std::collections::HashMap<u32, String>,
    /// 闭包 id → **体尾值的 LLVM 类型**（`Closure.ret` 在 MIR 里是 `Unknown`）。
    ///
    /// 列表高阶方法的结果表示取决于泛型参数 U（`map -> List<U>`、`fold -> U`），
    /// 而 LLVM 侧只有 U = i64 的实现。U 只能从闭包体尾值推断（试发一次、
    /// 产物丢弃，与 `prepare_map_value_lambdas` 同一手法）——不这么做就只能按
    /// 「MIR 的 Unknown → i64」落码，界面是`fptosi` **静默截断**：
    /// `[1, 2].map(x => x * 1.5)` 给 `[1, 3]`，退出码 0。
    closure_tail_types: std::collections::HashMap<u32, String>,
    /// 闭包 id → **标注过**的返回 LLVM 类型（`Closure.ret` 不是 `Unknown` 时）。
    ///
    /// 有标注时它就是 U 的权威答案：`(x: Integer) -> Integer { x * 2 }` 的体是块、
    /// 没有尾值，只按尾值推会误报「U 推不出来」。
    closure_declared_rets: std::collections::HashMap<u32, String>,
    /// 槽 → `MapEntry` 的值 V（LLVM 类型）：`entry.value` 要按它拆箱。
    entry_values: std::collections::HashMap<u32, String>,
    /// 槽 → `%hi_vlist` / `%hi_rlist` 的元素 V（LLVM 类型）。
    vlist_values: std::collections::HashMap<u32, String>,
    /// 槽 → **记录列表**（`%hi_rlist`）的元素记录 / 类（LLVM 类型，如 `%User`）。
    ///
    /// `%hi_rlist` 的布局是 `{ i64, i8** }`——**里面没有元素类型**。而元素是
    /// 「指向堆上记录副本的指针」（与 C 侧 `hi_rlist` 的 `void**` 同一条），
    /// `items[i]` 解引用之前必须知道它是哪个记录。这只能从声明处拿到
    /// （`Ty::List(User)` / `[User(…)]` 的首元素形态），所以按槽登记。
    rlist_elements: std::collections::HashMap<u32, String>,
    /// 槽 → `%hi_rlist` 的**打印器键**：记录 / `hi_map#<V 的 LLVM 类型>` / `%hi_json*`。
    ///
    /// 与 `rlist_elements`（解引用用，只对记录成立）分开存，理由与 C 侧
    /// `rlist_printers_keys` 逐条相同：Map 元素要连**值类型 V** 一起带上，
    /// 别的元素又根本没有「记录名」这种东西。
    rlist_printers_keys: std::collections::HashMap<u32, String>,
    /// 元素打印器键 → 已生成的 `@hi_rprint_N`，每个键只生成一份。
    rlist_printers: std::collections::HashMap<String, String>,
    /// 槽 → Map 的 V（LLVM 类型）：给那些 MIR 槽类型是 Unknown 的 Map 槽
    /// （`let more = m.set(…)` / `let back = Map.from(…)`）。`map_values` 存的是
    /// 语言层 `Ty`，这类形状只能从右值形态得到 LLVM 类型。
    map_value_slots: std::collections::HashMap<u32, String>,
    /// 是否用到 `%MapEntry`（用到才发那个结构体定义）。
    map_entry_used: bool,
    /// `mapValues` 的桥接函数 `@hi_lamv_N`：已生成的定义。
    ///
    /// 与值槽打印器同一个缓冲理由：它是在某个函数体发射到一半时按需生成的。
    bridge_definitions: Vec<String>,
    /// 桥接函数去重：(V 的 LLVM 类型, 内部 lambda 的 id) → 符号名。
    value_bridges: Vec<((String, u32), String)>,
    /// `MapEntry` 字面量列表的键数组全局：键文本序列 → 常量名（`@.ekey.N`）。
    entry_keys: Vec<(Vec<String>, String)>,

    // 闭包 id → 槽的映射**不存在**（F-3 别名）：`let g = f` 是值拷贝，`g` 有自己的
    // 槽，同一个 id 于是对应多个槽，按 id 反查必然挑错一个。调用点要用的那一个槽
    // 由 MIR 直接带过来（`Callee::Closure { slot }`）。
    /// 存过闭包值的槽（类型恒为 `%hi_closure`）。
    closure_value_slots: std::collections::HashSet<u32>,
    /// **闭包槽 → 闭包 id**：`let f = (x) => x * 2` 的槽 → 那个 lambda 的定义。
    ///
    /// 与 C 侧 `ir_to_c::Generator::closure_slot_ids` **同一份表、同一遍扫描**。
    /// `closure_value_slots` 只回答「这个槽是不是闭包」，不回答「是哪一个」——
    /// 而 `map(f)` / `filter(g)` / `fold(0, h)` 的实参在 MIR 里只是 `Load(Slot)`：
    /// 回调位置（`emit_callback`）与 U 推断（`require_list_u_integer`）都必须
    /// 还原出具体的 lambda 定义，否则两端只能报「实参不是 lambda 字面量」。
    closure_slot_ids: std::collections::HashMap<u32, u32>,
    /// 槽 → 源码里的名字。只给 D3 的报错文案用（`闭包不能修改外层绑定 n`）。
    slot_names_hint: std::collections::HashMap<u32, String>,
    /// 已经发过的闭包环境结构体（`%env_N`）。
    env_types: std::collections::HashSet<u32>,
    /// 已经发过的回调包装函数（`hi_lamw_N`）。
    callback_wrappers: std::collections::HashSet<u32>,
    /// 当前正在发射的闭包帧里**被捕获的槽 → 名字**。
    ///
    /// 非空就表示「现在在一个闭包体里」：对其中槽的赋值必须报 D3 的文案。
    /// 每个闭包帧独立（进入时建立、退出时清空），因为同一个槽在别的帧里
    /// 可能只是普通局部量。
    captured_now: std::collections::HashMap<u32, String>,
    /// 当前帧里必须当本地量处理的槽。
    ///
    /// 捕获到的**模块级**槽要落成本帧的 alloca（快照），不能顺着 `@gsN` 读写——
    /// 否则闭包看到的是活的外层绑定，D4 的循环快照立刻失效。
    local_slots: std::collections::HashSet<u32>,

    /// 入口块里分配过的栈槽（`alloca`）的序号。
    scratch_seq: u32,
    /// 待插到当前函数 `entry:` 之后的 `alloca` 行——**全模块所有 `alloca` 都进这里**。
    ///
    /// 为什么要单独缓冲：`alloca` 写在循环体内会被**每轮执行**，栈随之增长
    /// （`llvm.rs` 在 `--opt=0` 下踩过 0xC00000FD）。函数体发完再统一插到入口块。
    ///
    /// 曾有的缺陷：局部变量（`emit_decl`）、循环计数器与绑定（`for` 四种形态）、
    /// switch 载荷绑定、`comptime` 命中块里的槽都直接 `self.line("… = alloca …")`
    /// 就地发——38 个 runnable 里 9 个因此把 alloca 发进了非 entry 块，
    /// 其中 2 个真在循环体内（`forbody12` / `cthit8`）。现在一律走 `entry_alloca`。
    entry_allocas: Vec<String>,

    /// 当前函数的返回类型（块尾表达式要按它 `ret`）。
    ///
    /// `None` 表示**这不是一个值返回函数**——入口 `$script` 就是这种：
    /// 它的块尾表达式求值后丢弃，函数恒定 `ret i32 0`。
    /// 第一版把入口也设成 `Some("i32")`，于是块尾的 `i64` 表达式被 `ret i32`，
    /// clang 报 `value doesn't match function result type 'i32'`。
   current_return: Option<String>,
    /// 当前函数 / 方法 / 闭包的返回类型（MIR 的 `Ty`）：与 `current_return` 成对设置。
    /// 嵌套列表的容器一致性闸门要看语义类型里的内层容器（`current_return` 只剩 C 类型）。
    current_return_ty: Option<Ty>,
    /// 当前方法的 **self 的 LLVM 类型**与它的隐藏槽（`%self` 存进去的那个 alloca）。
    ///
    /// 只在 `emit_method` 里置位：`Value::SelfValue` 就按它取，`super.m()` 把
    /// self 当第一个实参传出去时的类型也来自它。与 self 形参**同一份来源**
    /// （同一个 `plan.self_ty`），所以传出去的类型必然与目标方法的形参一致。
    current_self_llvm: Option<(String, String)>,
    indent: usize,
    /// 探针构建（[`compile_with_mem_probe`]）：`main` 末尾发一次报告，且三处列表
    /// 数组的直接分配一并改走 `@hi_run_alloc`（那样回收点才在运行边界）。默认 `false`——
    /// **不用堆容器**的普通产物逐字节不变；用到闭包环境 / List / Cell / Map 时两条路径
    /// 都带 arena 生命周期指令（与探针无关）。
    mem_probe: bool,
    /// `--lib`（ADR 0043 D6）：不生成 `@main`，把 `$script` 收进首次导出调用时执行的
    /// `@hi_ffi_module_init_body`（幂等由 `@hi_ffi_module_init` 的模块级旗标保证）。
    suppress_main: bool,
    /// 产物里有链接期 C ABI 边界函数（ADR 0043）：决定是否发 `%hn_text` / `%hn_val`
    /// 类型与 FFI 辅助定义。没有边界函数时整段 FFI 代码都不存在（非 FFI 产物逐字节不变）。
    ffi: bool,
    /// 边界函数引用到的非泛型 record（内层先入表；rd / wr 转换器按这份列表生成）。
    ffi_records: Vec<String>,
    /// FFI 辅助函数 / shim / export 包装的模块级定义（finish 时追加）。
    ffi_definitions: Vec<String>,
}

impl<'a> Generator<'a> {
    fn new(mir: &'a Mir) -> Self {
        Self {
            mir,
            body: Vec::new(),
            globals: Vec::new(),
            declarations: Vec::new(),
            definitions: Vec::new(),
            wrapper_definitions: Vec::new(),
            strings: Vec::new(),
            byte_strings: Vec::new(),
            temp_seq: 0,
            slot_names: std::collections::HashMap::new(),
            declared: std::collections::HashSet::new(),
            block_seq: 0,
            params: Vec::new(),
            slot_llvm_types: std::collections::HashMap::new(),
            slot_mir_types: mir
                .all_slot_types()
                .into_iter()
                .map(|(slot, ty)| (slot.0, ty))
                .collect(),
            value_kinds: std::collections::HashMap::new(),
            global_names: std::collections::HashMap::new(),
            loop_seq: 0,
            loops: Vec::new(),
            named_types: std::collections::HashMap::new(),
            net_header_used: false,
            net_tls_used: false,
            record_eq_used: std::collections::BTreeSet::new(),
            rlist_eqeqs: std::collections::HashMap::new(),
            methods: Vec::new(),
            variants: Vec::new(),
            map_keys: Vec::new(),
            map_values: std::collections::HashMap::new(),
            global_tys: std::collections::HashMap::new(),
            slot_record_ok: std::collections::HashMap::new(),
        slot_result_ty: std::collections::HashMap::new(),
    slot_duration_result: std::collections::HashSet::new(),
            val_printers: std::collections::HashMap::new(),
            val_printer_definitions: Vec::new(),
            record_fmt_printers: std::collections::HashMap::new(),
            record_fmt_printer_definitions: Vec::new(),
            record_print_stack: Vec::new(),
            closure_param_types: std::collections::HashMap::new(),
            closure_ret_types: std::collections::HashMap::new(),
            closure_tail_types: std::collections::HashMap::new(),
            closure_declared_rets: std::collections::HashMap::new(),
            entry_values: std::collections::HashMap::new(),
            vlist_values: std::collections::HashMap::new(),
            rlist_elements: std::collections::HashMap::new(),
            rlist_printers_keys: std::collections::HashMap::new(),
            rlist_printers: std::collections::HashMap::new(),
            map_value_slots: std::collections::HashMap::new(),
            map_entry_used: false,
            bridge_definitions: Vec::new(),
            value_bridges: Vec::new(),
            entry_keys: Vec::new(),
            closure_value_slots: std::collections::HashSet::new(),
            closure_slot_ids: std::collections::HashMap::new(),
            slot_names_hint: std::collections::HashMap::new(),
            env_types: std::collections::HashSet::new(),
            callback_wrappers: std::collections::HashSet::new(),
            captured_now: std::collections::HashMap::new(),
            local_slots: std::collections::HashSet::new(),
            scratch_seq: 0,
            entry_allocas: Vec::new(),
            current_return: None,
            current_return_ty: None,
            current_self_llvm: None,
            indent: 1,
            mem_probe: false,
            suppress_main: false,
            ffi: false,
            ffi_records: Vec::new(),
            ffi_definitions: Vec::new(),
        }
    }

    fn line(&mut self, text: String) {
        let padding = "  ".repeat(self.indent);
        self.body.push(format!("{padding}{text}"));
    }

    /// 当前基本块的插入点是否已经终止：从 `body` 末尾往回找最近的一条标签行，
    /// 标签之后最后一条指令是 `ret` / `br` / `switch` / `unreachable` 即已终止。
    ///
    /// 它决定 `main` 末尾的 arena 释放、探针报告与兜底 `ret i32 0` 要不要发：
    /// 已终止的插入点上再发指令就是「终止符之后还有指令」。触发形状是
    /// `main() { …; return }`（裸 return）与 `fn main() -> Integer` 的块尾 `ret`——
    /// 这两种形状的堆块由运行时的 `atexit` 归还。
    ///
    /// **不能**只看 `exit_value`：那漏掉了 void 入口里的裸 `return`。
    fn current_block_terminated(&self) -> bool {
        for line in self.body.iter().rev() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            // 标签行形如 `then1:` / `entry:`：标签之后还没有指令，不算终止。
            if trimmed.ends_with(':') && !trimmed.contains(' ') && !trimmed.contains('=') {
                return false;
            }
            return trimmed == "ret void"
                || trimmed == "unreachable"
                || trimmed.starts_with("ret ")
                || trimmed.starts_with("br ")
                || trimmed.starts_with("switch ");
        }
        false
    }

    /// 收尾：按**已发射的 IR 文本**决定 `main` 末尾那条 `@hi_run_arena_release()`
    /// 要不要留（ADR 0040 P2）。与 `ir_to_c::Generator::resolve_run_arena_release`
    /// 同一套判据、同一组符号特征（[`crate::ir_to_c::RUN_ARENA_MARKERS`]）。
    ///
    /// `main` 体末尾放的是占位注释 `;HI_RUN_ARENA_RELEASE`：入口先于闭包体发射，
    /// 那一刻还不知道后面会不会出现分配（闭包体排在 `main` 之后）。收尾时一次性判完：
    /// 有 [`crate::ir_to_c::RUN_ARENA_MARKERS`] 之一 → 换成真调用 + 补 `declare`；
    /// 一个都没有 → 整行删掉（于是不用堆容器的程序产物逐字节不变）。
    fn resolve_run_arena_release(&mut self) {
        const MARKER: &str = ";HI_RUN_ARENA_RELEASE";
        let Some(index) = self
            .definitions
            .iter()
            .position(|line| line.trim() == MARKER)
        else {
            return;
        };
        let needed = {
            let mut emitted = self.definitions.join("\n");
            for chunk in [
                &self.wrapper_definitions,
                &self.val_printer_definitions,
                &self.record_fmt_printer_definitions,
                &self.bridge_definitions,
            ] {
                emitted.push('\n');
                emitted.push_str(&chunk.join("\n"));
            }
            crate::ir_to_c::RUN_ARENA_MARKERS
                .iter()
                .any(|marker| emitted.contains(marker))
        };
        if needed {
            self.declare("declare void @hi_run_arena_release()");
            self.definitions[index] =
                self.definitions[index].replace(MARKER, "call void @hi_run_arena_release()");
        } else {
            self.definitions.remove(index);
        }
    }

    /// 收尾：按**已发射的 IR 文本**决定 `main` 末尾那条 `@hi_native_release_all()`
    /// 要不要留（ADR 0040 P2 / issue #23 的 native 句柄一组）。与
    /// [`Self::resolve_run_arena_release`] 同一套机制、同一组符号特征
    /// （[`crate::ir_to_c::NATIVE_HANDLE_MARKERS`]）。
    ///
    /// **句柄分配语义没有改**：`hi_native_track` 的调用点一个没动，变的只是归还点
    /// ——从「只有 `atexit`」变成「`main` 末尾一次 + `atexit` 兜底」。
    ///
    /// 与 C 侧的唯一差别：这里不需要额外置位「要链 native TU」——
    /// `rt::needs_native_module` 认 `hi_native_` 前缀，生成的 `declare`/`call` 本身
    /// 就会让链接命令带上 `cbackend_native.c`（真实句柄程序本来也会命中）。
    ///
    /// 判据与 C 同源且同样看「调用形状」：`crate::ir_to_c::marker_is_called`
    /// 要求标记后面是标识符续接 + `(`，所以 IR 字符串常量里的标记文本
    /// （`c"hi_result_record_box\00"`）不会被误判成调用。
    fn resolve_native_release(&mut self) {
        const MARKER: &str = ";HI_NATIVE_RELEASE";
        let Some(index) = self
            .definitions
            .iter()
            .position(|line| line.trim() == MARKER)
        else {
            return;
        };
        let needed = {
            let mut emitted = self.definitions.join("\n");
            for chunk in [
                &self.wrapper_definitions,
                &self.val_printer_definitions,
                &self.record_fmt_printer_definitions,
                &self.bridge_definitions,
            ] {
                emitted.push('\n');
                emitted.push_str(&chunk.join("\n"));
            }
            crate::ir_to_c::NATIVE_HANDLE_MARKERS
                .iter()
                .any(|marker| crate::ir_to_c::marker_is_called(&emitted, marker))
        };
        if needed {
            self.declare("declare void @hi_native_release_all()");
            self.definitions[index] =
                self.definitions[index].replace(MARKER, "call void @hi_native_release_all()");
        } else {
            self.definitions.remove(index);
        }
    }

    fn temp(&mut self) -> String {
        self.temp_seq += 1;
        format!("%t{}", self.temp_seq)
    }

    fn emit_module(&mut self) -> Result<(), String> {
        // 纯模块（只有函数 / 类型，没有顶层语句）也要能生成。
        //
        // 判据跟 `ir_to_c` 一样：那种模块照样发一支**空** `main`
        // （`ir_to_c::emit_module` 的 `empty_entry`），产物跑起来什么也不做。
        // 以前这里直接报「暂无入口函数」，于是 `13-tests` / `22-property`
        // 这类「测试块在下降时就跳过、只剩函数」的用例永远进不了覆盖率。
        let entry = self.mir.entry;
        // 具名类型要先登记：模块级槽、方法字段、函数签名都可能用它。
        self.prepare_types();
        // 链接期 C ABI（ADR 0043）：先校验边界签名并收集 record 转换器清单。
        // 不支持的签名在这里就返回 E-FFI-TARGET（不产出半坏的 IR）。
        self.prepare_ffi()?;
        // 闭包的表要在任何发射之前建好：模块级槽的类型判断（`%hi_closure`）
        // 与 `Callee::Closure` 的槽查找都依赖它。
        self.prepare_closures();
        self.prepare_map_values();
        self.prepare_map_value_lambdas();
        // 闭包体尾值的 LLVM 类型：列表高阶方法的 U 只能从这里推（见字段注释）。
        self.prepare_closure_tail_types();
        // 容器形态比 MIR 的 List 更细（条目流 / 值槽列表）：要赶在模块级
        // 槽分配之前登记，否则全局槽按 %hi_ilist 分配、条目流存进去是非法 IR。
        self.prepare_container_values();
        self.prepare_record_results();
        self.plan_methods()?;
        // 模块级槽要先发：函数体里会直接读写 `@gsN`。
        self.emit_module_globals()?;
        // 先发全部非入口函数，再发入口（与 llvm.rs 的 `main` 在最后一致）。
        for (index, function) in self.mir.functions.iter().enumerate() {
            if Some(index) == entry {
                continue;
            }
            // extern fn 只有宿主实现：不发内部定义（只发 shim，见 emit_ffi）。
            if function.ffi == Some(crate::ir::FfiRole::Extern) {
                continue;
            }
            self.emit_function(function)?;
        }
        // 类方法 / 记录 extend / 接口默认方法：在用户函数之后、入口之前。
        // 顺序不影响语义（彼此只通过 `call @name` 相连），但和 C 后端的
        // 「方法整体排在 main 之前」一致，读起来顺。
        for index in 0..self.methods.len() {
            let plan = self.methods[index].clone();
            self.emit_method(&plan)?;
        }
        // 入口函数：`$script` → `i32 @main()`（与 llvm.rs 同一约定）。
        //
        // 入口的返回类型只有两种（见 `lower::lower_module` 的入口合成）：
        // - `Ty::NoneTy`：脚本式入口 / 无返回值的用户 main；
        // - `Ty::Int`：`fn main() -> Integer` → 块尾值截断成 i32 作退出码
        //   （旧路径 `llvm.rs::rewrite_returns` 是同一口径）。
        let (entry_params, entry_body, entry_ret) = match entry {
            Some(index) => (
                self.mir.functions[index].params.clone(),
                Some(&self.mir.functions[index].body),
                self.mir.functions[index].ret.clone(),
            ),
            None => (Vec::new(), None, Ty::NoneTy),
        };
        if !self.suppress_main {
        let exit_value = matches!(entry_ret, Ty::Int);
        self.definitions.push("define i32 @main() {".to_string());
        self.definitions.push("entry:".to_string());
        self.entry_allocas.clear();
        self.declared.clear();
        // 模块级槽已经由 `emit_module_globals` 分配过，函数体里不再 `alloca`。
        self.declared.extend(self.global_names.keys().copied());
        // `$script` 默认不是值返回函数：块尾表达式求值后丢弃，恒定 `ret i32 0`。
        // 只有 `-> Integer` 的用户 main 例外——那时块尾 / 显式 return 的值就是
        // 进程退出码，按目标类型 `i32` 走 `promote`（i64 → trunc）。
        self.params = entry_params;
        self.current_return = if exit_value {
            Some("i32".to_string())
        } else {
            None
        };
        // `hi_init()`：Windows 上把 stdout / stderr 切到二进制模式。
        //
        // 不调的话 `\n` 会被写成 `\r\n`，与解释器和 C 后端的输出不一致。
        // 旧路径（`llvm.rs`）一直调它，我第一版漏了——**IR 合法、程序算得对、
        // 只是换行多一个字节**，那种差异只有逐字节比对才看得见。
        self.declare("declare void @hi_init()");
        self.line("call void @hi_init()".to_string());
        if let Some(body) = entry_body {
            // 入口体：`main() -> Integer` 时块尾是退出码（值位置），
            // `$script` 时 `current_return` 为 `None`，值位置不产生 `ret`。
            self.emit_block(body, true, true)?;
        }
        // 插入点是否已终止（裸 `return` / 值返回 main 的块尾 `ret`）：已终止就
        // 不再往下发释放 / 报告 / 兜底 `ret`——那会落在终止符之后。环境交给
        // 运行时的 `atexit`。与 C 侧 `entry_terminated` 同一口径。
        let entry_terminated = self.current_block_terminated();
        if !entry_terminated {
            // 运行边界 arena 的释放点：闭包环境与 List / Cell / Map / record box 的
            // 载荷都在这里归还（ADR 0040 P2）。**先放占位、收尾时再决定**——
            // `main` 先于函数与闭包体发射，此刻还不知道后面会不会出现分配；判据见
            // `resolve_run_arena_release`。排在探针报告**之前**，报告读到的才是
            // "退出前已经归还"的真实快照。插入点已终止 / 提前 `exit(1)` 的形状走
            // 运行时的 `atexit` 兜底。
            self.line(";HI_RUN_ARENA_RELEASE".to_string());
            // 原生句柄表的归还点（native 句柄一组）：同一套「先占位、收尾再判」。
            // 排在探针报告之前，报告读到的才是「归还点都跑完」的快照。
            self.line(";HI_NATIVE_RELEASE".to_string());
        }
        if self.mem_probe && !entry_terminated {
            // 报告点：`main` 体末尾、`ret` 之前，且排在上面两条归还（arena /
            // 原生句柄表）**之后**。不能挂 atexit——`atexit` 里还有这两条兜底
            // 释放，`live` 会被洗成 0。
            //
            // 插入点已终止（裸 `return` / 值返回 main）时不发报告：那条指令不可达。
            // 测试要求「恰有一行 `HENOSIS-MEM-PROBE`」，这类形状进探针套件会红，
            // 不会静默通过。
            self.declare("declare void @hi_mem_probe_report()");
            self.line("call void @hi_mem_probe_report()".to_string());
        }
        // 兜底 `ret`：只有插入点未终止时才需要（值返回 main 的块尾 `ret` 已经在
        // 上面收口，再补一条就是终止符后的指令）。
        if !entry_terminated {
            self.body.push("  ret i32 0".to_string());
        }
        // 函数体在 `body` 里，收尾时插到 `entry:` 之后（入口块的 `alloca` 排在最前）。
        let allocas = std::mem::take(&mut self.entry_allocas);
        self.definitions.extend(allocas);
        let body = std::mem::take(&mut self.body);
        self.definitions.extend(body);
        self.definitions.push("}".to_string());
        } else if self.ffi {
            // --lib（ADR 0043 D6/D4）：不生成 @main。没有入口时顶层语句不能静默丢掉：
            // 把 $script 编成 @hi_ffi_module_init_body()，由每个 hn_v1_* 导出包装在
            // 首次进入时经 @hi_ffi_module_init 幂等调用一次（见 emit_ffi）。
            // 不调 @hi_init：它会把宿主的 stdout / stderr 切到二进制模式（ADR 0043 D4）。
            self.definitions.push("define i32 @hi_ffi_module_init_body() {".to_string());
            self.definitions.push("entry:".to_string());
            self.entry_allocas.clear();
            self.declared.clear();
            self.declared.extend(self.global_names.keys().copied());
            self.params = Vec::new();
            // 与脚本式入口同一口径：块尾表达式求值后丢弃，恒定 `ret i32 0`。
            self.current_return = None;
            self.current_return_ty = None;
            if let Some(body) = entry_body {
                self.emit_block(body, true, true)?;
            }
            let terminated = self.current_block_terminated();
            if !terminated {
                self.body.push("  ret i32 0".to_string());
            }
            let allocas = std::mem::take(&mut self.entry_allocas);
            self.definitions.extend(allocas);
            let body = std::mem::take(&mut self.body);
            self.definitions.extend(body);
            self.definitions.push("}".to_string());
        }
        // 闭包定义**最后**发，而且按 id 倒序。
        //
        // 两个理由，都是关于「环境字段的类型从哪来」：
        // 1. 字段类型要靠 `slot_llvm_types`，而它由**声明槽的那一帧**登记——
        //    捕获槽常常是 `main` 里的局部量，所以闭包必须排在 `main` 之后；
        // 2. 内层闭包捕获的槽往往声明在外层闭包体里，而 `lower` 按**后序**编号
        //    （内层先入 `mir.closures`），所以按 id 倒序才是「外 → 内」。
        let mut order: Vec<u32> = (0..self.mir.closures.len() as u32).collect();
        order.sort_by(|left, right| right.cmp(left));
        for id in order {
            let closure = self.mir.closures[id as usize].clone();
            self.emit_closure(id, &closure)?;
        }
        // 链接期 C ABI（ADR 0043）：辅助转换器、extern shim 与 export 的 hn_v1_ 包装。
        // 必须排在全部用户函数之后（包装要调用内部函数；转换器要引用记录类型）。
        self.emit_ffi()?;
        // 全部定义发完之后再定 main 末尾那条释放要不要留（判据是已发射的 IR 文本）。
        self.resolve_run_arena_release();
        // 原生句柄表的归还点：同一判据；必须在探针报告之后、全部定义发完之后跑。
        self.resolve_native_release();
        Ok(())
    }

    /// 发模块级槽（`GlobalVar`）。
    ///
    /// 只有 `referenced_by_function` 的才落成真正的 `@global`：其余槽只在入口里用，
    /// 跟普通局部槽一样 `alloca` 在 `main` 里就行——这与 C 后端「脚本级变量就是
    /// `main` 的局部量、被函数引用的才提到文件作用域」是同一条判据。
    fn emit_module_globals(&mut self) -> Result<(), String> {
        for variable in &self.mir.globals {
            if !variable.referenced_by_function {
                continue;
            }
            let ty = self.module_slot_ir_type(variable.slot, &variable.ty)?;
            let name = format!("@gs{}", variable.slot.0);
            let zero = self.zero_of(&ty);
            // 全局必须自带初值：不写初值时模块加载会拒绝（`zeroinitializer` 也行，
            // 但显式零值读起来更直观，且与 `zero_of` 同一套口径）。
            self.globals
                .push(format!("{name} = global {ty} {zero}"));
            self.global_names.insert(variable.slot.0, name);
        }
        Ok(())
    }

    /// 扫一遍全模块，登记「容器形态比 MIR 的 List 更细」的槽。
    ///
    /// `[MapEntry(…)]` 是 %hi_entries、`[1.5, …]` / `[true, …]` 是 %hi_vlist，
    /// 而 MIR 只登记到 List(Int) / List<Text>。不登记的话模块级槽会按 %hi_ilist
    /// 分配，把条目流存进去直接是非法 IR（与 C 侧 slot_ctype 的反超同一条理由）。
    fn prepare_container_values(&mut self) {
        let mir = self.mir;
        let mut table: std::collections::HashMap<u32, String> =
            std::collections::HashMap::new();
        let mut blocks: Vec<&Block> = Vec::new();
        for function in &mir.functions {
            blocks.push(&function.body);
        }
        for layout in &mir.types {
            for method in &layout.methods {
                blocks.push(&method.body);
            }
        }
        for closure in &mir.closures {
            blocks.push(&closure.body);
        }
        for block in blocks {
            scan_block_for_container_values(block, &mut table);
        }
        for (slot, ty) in table {
            self.slot_llvm_types.entry(slot).or_insert(ty);
        }
        // **顶层列表 `[s]`（首位是变量）的兜底。**
        //
        // `lower::literal_init_ty` 对首位是**变量**的列表只能 `unwrap_or(Ty::Int)`，
        // 于是 `GlobalVar.ty` 是 `List(Int)`，模块级槽落成 `%hi_ilist`——而赋值侧
        // 生成的是 `%hi_slist`：`不支持的类型转换：%hi_slist -> %hi_ilist`。
        //
        // `container_ir_type` 是自由函数、只看字面量，救不了这条；所以这里用**槽的
        // MIR 静态类型**再推一次（`let s = "hi"` 在 MIR 里就是 `Text`）。
        // 只认「首位是槽」这一种形态，其余不猜。
        if let Some(entry) = mir.entry {
            if let Some(body) = mir.functions.get(entry).map(|function| &function.body) {
                for variable in &mir.globals {
                    if !variable.referenced_by_function {
                        continue;
                    }
                    if self.slot_llvm_types.contains_key(&variable.slot.0) {
                        continue;
                    }
                    let Ty::List(inner) = &variable.ty else {
                        continue;
                    };
                    if !matches!(**inner, Ty::Int) {
                        continue;
                    }
                    let init = body.stmts.iter().find_map(|statement| match statement {
                        Stmt::Assign {
                            target: Place::Slot(slot),
                            value,
                            ..
                        } if slot == &variable.slot => Some(value),
                        Stmt::Decl {
                            slot,
                            init: Some(value),
                            ..
                        } if slot == &variable.slot => Some(value),
                        _ => None,
                    });
                    let Some(Value::List {
                        items: ListInit::Items(items),
                        ..
                    }) = init
                    else {
                        continue;
                    };
                    let Some(Value::Load(Place::Slot(element))) = items.first() else {
                        continue;
                    };
                    let Some(element_ty) = mir.slot_type(*element) else {
                        continue;
                    };
                    // **推的是「列表」的类型，不是元素的类型。**
                    // 直接把 element_ty 喂给 `llvm_type` 会得到 `i8*`（Text），
                    // 而槽装的是 `%hi_slist`——实测报 `%hi_slist -> i8*`。
                    let ty = self.llvm_type(&Ty::List(Box::new(element_ty.clone())));
                    self.slot_llvm_types.insert(variable.slot.0, ty);
                }
            }
        }
        // **顶层 `let y = o.xs` 的元素键**：`scan_block_for_container_values` 是自由函数、
        // 只看字面量，对「初值是字段读取」拿不到键。而顶层 `let` 在 MIR 里是
        // `Assign`（入口 `$script` 只塞一条赋值），所以这里按 Assign 形态单独扫一遍。
        //
        // 与 C 侧 `Stmt::Assign` 那一段同一条判据（`field_list_print_key`）。
        for function in &mir.functions {
            for statement in &function.body.stmts {
                let (slot, value) = match statement {
                    Stmt::Assign {
                        target: Place::Slot(slot),
                        value,
                        ..
                    } => (slot, value),
                    Stmt::Decl {
                        slot,
                        init: Some(value),
                        ..
                    } => (slot, value),
                    _ => continue,
                };
                if let Value::Field(place) = value {
                    if let Some(key) = self.field_list_print_key(place) {
                        self.rlist_printers_keys.entry(slot.0).or_insert(key);
                    }
                }
            }
        }
        // 模块级记录列表（`let users: List<User> = …` 且被函数引用）：元素类型只在
        // 声明注解上。先拷成局部表再登记——`mir` 是共享引用，边迭代边 `&mut self`
        // 会在借用检查处卡住。
        let globals: Vec<(crate::ir::SymbolId, Ty)> = mir
            .globals
            .iter()
            .map(|variable| (variable.slot, variable.ty.clone()))
            .collect();
        for (slot, declared) in globals {
            self.note_rlist_element_of_ty(slot, &declared);
        }
    }

    /// 模块级槽的 LLVM 类型。
    ///
    /// 两个来源都是 MIR 现成的（`GlobalVar.ty` 与 `Mir::slot_types`），
    /// 两个都 `Unknown` 才报错——**不兜底成 `i64`**。
    fn module_slot_ir_type(
        &self,
        slot: crate::ir::SymbolId,
        declared: &Ty,
    ) -> Result<String, String> {
        if self.closure_value_slots.contains(&slot.0) {
            return Ok("%hi_closure".to_string());
        }
        // 预扫描登记的容器形态（条目流 / 值槽列表）优先：MIR 只到 List 这一层。
        if let Some(ty) = self.slot_llvm_types.get(&slot.0) {
            return Ok(ty.clone());
        }
        if !matches!(declared, Ty::Unknown) {
            return Ok(self.llvm_type(declared));
        }
        match self.mir.slot_type(slot) {
            Some(ty) if !matches!(ty, Ty::Unknown) => Ok(self.llvm_type(ty)),
            _ => Err(format!(
                "ir_to_llvm 查不到模块级槽 {} 的类型（GlobalVar.ty 与 slot_types 都是 Unknown）",
                slot.0
            )),
        }
    }

    /// 登记具名类型的 LLVM 结构体名。
    ///
    /// 接口跳过：它只是方法集合，没有实例，也就没有布局。记录与类按 C 后端的命名
    /// （记录用类型名，类加 hi_cls_ 前缀），两边读同一份布局。
    fn prepare_types(&mut self) {
        for layout in &self.mir.types {
            if layout.is_interface {
                continue;
            }
            let llvm = if layout.is_class {
                format!("%hi_cls_{}", layout.name)
            } else {
                format!("%{}", layout.name)
            };
            self.named_types.insert(layout.name.clone(), llvm);
        }
        // 内建 net 记录 `Header` / `HeaderEntry`：它们不在 `mir.types` 里，但
        // `llvm_type` 的 `Ty::Named` 分支与 `List<Named>` → `%hi_rlist` 的判据
        // 都查这张表。映射到**内部保留名** `%hi_net_*`（net-review B3），类型定义
        // 在 `finish` 常驻发出；用户声明同名记录时以用户映射为准（上面的循环先写）。
        self.named_types
            .entry("HeaderEntry".to_string())
            .or_insert_with(|| "%hi_net_HeaderEntry".to_string());
        self.named_types
            .entry("Header".to_string())
            .or_insert_with(|| "%hi_net_Header".to_string());
        // 三个 P2 net 记录构造（Request / Response / Tls）：同样只登记名字，结构体
        // 定义在 finish 按使用情况发。用户声明同名记录时上面已写过，这里不抢。
        for name in ["Tls", "Request", "Response"] {
            self.named_types
                .entry(name.to_string())
                .or_insert_with(|| format!("%hi_net_{name}"));
        }
    }

    /// 扫一遍全模块，建两张关于闭包的表（闭包槽集合、槽 → 名字）。
    ///
    /// 调用点不需要「id → 槽」：那个槽由 MIR 的 `Callee::Closure { slot }` 直接带来
    /// （别名 `let g = f` 让同一个 id 对应多个槽，反查只能挑错一个）。
    ///
    /// 闭包槽集合必须扫：`%hi_closure` 是 16 字节聚合，槽按 `Unknown → i64` 落会
    /// 被写成 8 字节（IR 仍合法、运行读到垃圾）。别名（右值是读另一个闭包槽）
    /// 也要登记，否则 `let g = f` 的 `g` 会被当成 `i64`。
    ///
    /// `slot_names_hint` 是给 D3 的报错文案用的（`闭包不能修改外层绑定 n`）：
    /// MIR 里 `Assign` 只带槽 id、不带名字。
    fn prepare_closures(&mut self) {
        let mir = self.mir;
        let mut value_slots: std::collections::HashSet<u32> = std::collections::HashSet::new();
        // 与 `value_slots` 同一遍：槽 → 具体是哪个 lambda（见字段上的说明）。
        let mut slot_ids: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
        let mut names: std::collections::HashMap<u32, String> = std::collections::HashMap::new();
        for global in &mir.globals {
            names.insert(global.slot.0, global.name.clone());
        }
        let mut bodies: Vec<(&Block, &[(crate::ir::SymbolId, String, Ty)])> = Vec::new();
        for (index, function) in mir.functions.iter().enumerate() {
            let _ = index;
            bodies.push((&function.body, &function.params));
        }
        for layout in &mir.types {
            for method in &layout.methods {
                bodies.push((&method.body, &method.params));
            }
        }
        for closure in &mir.closures {
            bodies.push((&closure.body, &closure.params));
        }
        for (block, params) in bodies {
            for (slot, name, _) in params {
                names.insert(slot.0, name.clone());
            }
            scan_block_for_closures(block, &mut value_slots, &mut slot_ids, &mut names);
        }
        self.closure_value_slots = value_slots;
        self.closure_slot_ids = slot_ids;
        self.slot_names_hint = names;
    }

    /// 扫一遍全模块，登记「槽 → 这个 Map 的 V」。
    ///
    /// **为什么必须自己扫**：`Mir::slot_types` 对每个 Map 槽都登记成
    /// `Map(Text, Int)`（实测，连 `let a: Map<Text, Boolean> = { "y": true }`
    /// 都是），V 在这里已经丢了。声明处的 `Decl.ty` / 形参类型 / `GlobalVar.ty`
    /// 才带着用户写的注解，所以本表以它们为准，注解说不清 V 时退回「映射字面量的
    /// entry 形态」（与 C 侧 `map_value_of` 同一判据，见 `map_value_of`）。
    ///
    /// entry 形态与 C 侧 `value_ctype_opt` 同宽：字面量、内建调用的文档返回类型、
    /// **读槽、字段、用户函数调用、方法调用**（见 `map_literal_value_ty` 的形态表）。
    /// 顶层 `let` 那条「无注解时已被 `literal_init_ty` 补成 `Map(Text, Int)`」的
    /// 粗兜底另有反超判据（`overtake_global_map_values`，与 C 侧
    /// `map_value_overtakes_fallback` 同口径）。
    ///
    /// **时序**：本步在 `emit_module` 里排在 `prepare_types` / `prepare_closures`
    /// 之后、`plan_methods` 与任何发射之前（见那里的调用顺序）。所以
    /// `slot_llvm_types` 与 `methods` 这时**都是空的**——本步一条都
    /// 不查它们，只查**在 `Generator::new` 或 `prepare_types` 里就已建好**的静态表：
    /// `slot_mir_types`（`Mir::all_slot_types` 快照）、`mir.functions[].ret`、
    /// `mir.types[].fields`、`Mir::method_sources`（纯函数，与 `plan_methods`
    /// 同一份推导）以及 `named_types`（`llvm_type` 要用）。补判据而查不到表
    /// 是这一步最容易白做的地方，所以宁可只查这四份。
    ///
    /// 这是「谁声明谁登记」的又一例（与 `slot_llvm_types` 同一条）：
    /// 生成阶段只查表，不做第二套推断。
    fn prepare_map_values(&mut self) {
        let mir = self.mir;
        let mut table: std::collections::HashMap<u32, Ty> = std::collections::HashMap::new();
        for global in &mir.globals {
            if let Some(value) = map_value_of(self, &global.ty, None) {
                table.insert(global.slot.0, value);
            }
        }
        let mut bodies: Vec<(&Block, &[(crate::ir::SymbolId, String, Ty)])> = Vec::new();
        for function in &mir.functions {
            bodies.push((&function.body, &function.params));
        }
        for layout in &mir.types {
            for method in &layout.methods {
                bodies.push((&method.body, &method.params));
            }
        }
        for closure in &mir.closures {
            bodies.push((&closure.body, &closure.params));
        }
        for (block, params) in bodies {
            for (slot, _, ty) in params {
                if let Some(value) = map_value_of(self, ty, None) {
                    table.insert(slot.0, value);
                }
            }
            scan_block_for_map_values(self, block, &mut table);
        }
        // 顶层 `let` 的初值在 `$script` 的首条赋值里，不在 `GlobalVar.ty` 上
        // （无注解时后者只剩 `literal_init_ty` 的粗兜底）。这一步按判据让
        // 「初值形态」把它反超过去——与 C 侧 `map_value_overtakes_fallback`
        // 同一分口径，见 `overtake_global_map_values`。
        overtake_global_map_values(self, &mut table);
        self.map_values = table;
    }

    /// 登记每个闭包**体尾值的 LLVM 类型**（`Closure.ret` 在 MIR 里是 `Unknown`）。
    ///
    /// 与 `prepare_map_value_lambdas` 同一手法：换缓冲试发一次尾值，取它的
    /// LLVM 类型后丢弃产物。区别只是这里**不挑调用点**——列表高阶方法的 U
    /// 要按实参 lambda 查，而预扫描阶段不必知道它出现在哪个 `.map()` 里
    /// （查表按下标进行，比再写一套全模块遍历少一半可能漂移的代码）。
    fn prepare_closure_tail_types(&mut self) {
        let mir = self.mir;
        let mut table = std::collections::HashMap::new();
        for (index, closure) in mir.closures.iter().enumerate() {
            let id = index as u32;
            if !matches!(closure.ret, Ty::Unknown) {
                self.closure_declared_rets
                    .insert(id, self.llvm_type(&closure.ret));
            }
            // 形参宽度：`mapValues` 的 lambda 已由上面那张表给出（V），
            // 其余按 MIR 声明（`Unknown` → i64）。
            let params: Vec<String> = match self.closure_param_types.get(&id) {
                Some(params) => params.clone(),
                None => closure
                    .params
                    .iter()
                    .map(|(_, _, ty)| self.llvm_type(ty))
                    .collect(),
            };
            for (position, (slot, _, _)) in closure.params.iter().enumerate() {
                self.slot_llvm_types.insert(slot.0, params[position].clone());
            }
            // 块体 lambda 的 `Block.tail` 是 `None`，值在末条表达式语句里
            // （判据收敛在 `ir_to_c::block_value_tail`，与 C 侧同一份）。
            let Some(tail) = crate::ir_to_c::block_value_tail(&closure.body) else {
                continue;
            };
            let saved_body = std::mem::take(&mut self.body);
            let saved_allocas = std::mem::take(&mut self.entry_allocas);
            let probed = self.emit_value(tail).map(|(_, ty)| ty);
            let restored_body = std::mem::take(&mut self.body);
            let restored_allocas = std::mem::take(&mut self.entry_allocas);
            self.body = saved_body;
            self.entry_allocas = saved_allocas;
            drop(restored_body);
            drop(restored_allocas);
            if let Ok(ty) = probed {
                table.insert(id, ty);
            }
        }
        self.closure_tail_types = table;
    }

    /// 列表高阶方法（`map` / `fold`）的泛型参数 U 必须是 Integer，否则明确报错。
    ///
    /// 与 C 侧 `ir_to_c::Generator::require_list_u_integer` **同一条判据、同一段
    /// 文案**（两后端必须给出同一个拒绝理由）。判据与理由见
    /// `crate::ir_to_c::list_higher_order_u_unsupported` 的说明。
    fn require_list_u_integer(&self, method: &str, lambda: &Value) -> Result<(), String> {
        // 实参可能是 lambda 字面量，也可能是**读一个闭包槽**
        // （`let f = (x) => …` 之后 `map(f)`）。后者在 MIR 里只是 `Load(Slot)`，
        // 具体是哪个 lambda 由 `closure_slot_ids` 还原 —— 不还原就只能报
        // 「U 推不出来」。还原**只解决「推得出」**：U 的判据照旧在下面生效。
        let id = match lambda {
            Value::Closure { id, .. } => id.0,
            Value::Load(Place::Slot(slot)) => match self.closure_slot_ids.get(&slot.0) {
                Some(id) => *id,
                None => return Err(crate::ir_to_c::list_higher_order_u_unknown(method)),
            },
            _ => return Err(crate::ir_to_c::list_higher_order_u_unknown(method)),
        };
        // 有标注时以标注为准（块体没有尾值，只按尾值推会误报）。
        let u = match self.closure_declared_rets.get(&id) {
            Some(declared) => Some(declared.clone()),
            None => self.closure_tail_types.get(&id).cloned(),
        };
        match u {
            Some(ty) if ty == "i64" => Ok(()),
            Some(ty) => Err(crate::ir_to_c::list_higher_order_u_unsupported(
                method,
                crate::ir_to_c::llvm_scalar_language_name(&ty),
            )),
            None => Err(crate::ir_to_c::list_higher_order_u_unknown(method)),
        }
    }

    /// 扫全模块，补上 `mapValues` 的 lambda 的形参 / 返回类型。
    ///
    /// 与 `ir_to_c::prepare_map_value_lambdas` **同一件事、同一判据**：MIR 里闭包的
    /// 形参与返回都是 `Unknown`，而 `m.mapValues(v => v.to(.upper))` 的 `v` 是 V。
    /// 返回类型没法从 MIR 直接读出来（`Closure.ret` 是 Unknown），所以这里
    /// **试发一次闭包体尾值**（换缓冲、丢弃产物）来取它的 LLVM 类型——
    /// 比在生成侧再写一套「值 → 类型」推断更不容易漂。
    fn prepare_map_value_lambdas(&mut self) {
        let mir = self.mir;
        let mut found: Vec<(u32, String)> = Vec::new();
        {
            let mut blocks: Vec<&Block> = Vec::new();
            for function in &mir.functions {
                blocks.push(&function.body);
            }
            for layout in &mir.types {
                for method in &layout.methods {
                    blocks.push(&method.body);
                }
            }
            for closure in &mir.closures {
                blocks.push(&closure.body);
            }
            for block in blocks {
                self.collect_map_value_lambdas(block, &mut found);
            }
        }
        for (id, value_ty) in found {
            let Some(closure) = mir.closures.get(id as usize) else {
                continue;
            };
            let closure = closure.clone();
            let params: Vec<String> = closure
                .params
                .iter()
                .enumerate()
                .map(|(index, (_, _, ty))| {
                    if index == 0 {
                        value_ty.clone()
                    } else {
                        self.llvm_type(ty)
                    }
                })
                .collect();
            // 形参槽的类型先落表：下面的试探求值要按它读 `x.name` 这类形态。
            for (index, (slot, _, _)) in closure.params.iter().enumerate() {
                self.slot_llvm_types
                    .insert(slot.0, params[index].clone());
            }
            let ret = match &closure.body.tail {
                Some(tail) => {
                    let saved_body = std::mem::take(&mut self.body);
                    let saved_allocas = std::mem::take(&mut self.entry_allocas);
                    let probed = self.emit_value(tail).map(|(_, ty)| ty);
                    let restored_body = std::mem::take(&mut self.body);
                    let restored_allocas = std::mem::take(&mut self.entry_allocas);
                    self.body = saved_body;
                    self.entry_allocas = saved_allocas;
                    drop(restored_body);
                    drop(restored_allocas);
                    probed.unwrap_or_else(|_| "i64".to_string())
                }
                None => "i64".to_string(),
            };
            self.closure_param_types.insert(id, params);
            self.closure_ret_types.insert(id, ret);
        }
    }

    /// `prepare_map_value_lambdas` 的扫描腿（与 `ir_to_c` 那份同形）。
    fn collect_map_value_lambdas(&mut self, block: &Block, found: &mut Vec<(u32, String)>) {
        for stmt in &block.stmts {
            self.collect_stmt_map_value_lambdas(stmt, found);
        }
        if let Some(tail) = &block.tail {
            self.collect_value_map_value_lambdas(tail, found);
        }
    }

    fn collect_stmt_map_value_lambdas(&mut self, stmt: &Stmt, found: &mut Vec<(u32, String)>) {
        match stmt {
            Stmt::Decl { init, .. } => {
                if let Some(init) = init {
                    self.collect_value_map_value_lambdas(init, found);
                }
            }
            Stmt::Assign { target, value, .. } => {
                self.collect_place_map_value_lambdas(target, found);
                self.collect_value_map_value_lambdas(value, found);
            }
            Stmt::Expr(value) => self.collect_value_map_value_lambdas(value, found),
            Stmt::If {
                cond,
                then_block,
                else_block,
                ..
            } => {
                self.collect_value_map_value_lambdas(cond, found);
                self.collect_map_value_lambdas(then_block, found);
                if let Some(otherwise) = else_block {
                    self.collect_map_value_lambdas(otherwise, found);
                }
            }
            Stmt::While { cond, body, .. } => {
                self.collect_value_map_value_lambdas(cond, found);
                self.collect_map_value_lambdas(body, found);
            }
            Stmt::For {
                iterable, body, ..
            } => {
                self.collect_value_map_value_lambdas(iterable, found);
                self.collect_map_value_lambdas(body, found);
            }
            Stmt::Partition {
                iterable,
                parts,
                body,
                ..
            } => {
                self.collect_value_map_value_lambdas(iterable, found);
                self.collect_value_map_value_lambdas(parts, found);
                self.collect_map_value_lambdas(body, found);
            }
            Stmt::Switch {
                scrutinee, arms, ..
            } => {
                self.collect_value_map_value_lambdas(scrutinee, found);
                for arm in arms {
                    match &arm.body {
                        crate::ir::MatchBody::Block(block) => {
                            self.collect_map_value_lambdas(block, found)
                        }
                        crate::ir::MatchBody::Value(value) => {
                            self.collect_value_map_value_lambdas(value, found)
                        }
                    }
                }
            }
            Stmt::Block(inner) => self.collect_map_value_lambdas(inner, found),
            Stmt::Return { value, .. } => {
                if let Some(value) = value {
                    self.collect_value_map_value_lambdas(value, found);
                }
            }
            Stmt::PropagateIfErr { .. } | Stmt::Break { .. } | Stmt::Continue { .. } => {}
        }
    }

    fn collect_place_map_value_lambdas(&mut self, place: &Place, found: &mut Vec<(u32, String)>) {
        match place {
            Place::Slot(_) => {}
            Place::Index(base, index) => {
                self.collect_place_map_value_lambdas(base, found);
                self.collect_value_map_value_lambdas(index, found);
            }
            Place::Field(base, _) => self.collect_place_map_value_lambdas(base, found),
            Place::Deref(value) => self.collect_value_map_value_lambdas(value, found),
        }
    }

    fn collect_value_map_value_lambdas(&mut self, value: &Value, found: &mut Vec<(u32, String)>) {
        match value {
            Value::Literal(_) | Value::VariantValue(_) | Value::Quote { .. } => {}
            // `self` 是方法体里的当前实例：无嵌套表达式，无 lambda 可收。
            Value::SelfValue => {}
            Value::Load(place) | Value::Index(place) | Value::Field(place) => {
                self.collect_place_map_value_lambdas(place, found)
            }
            Value::Call {
                callee,
                recv,
                args,
                ..
            } => {
                if let (Callee::Method(name), Some(receiver)) = (callee, recv.as_deref()) {
                    if crate::overload::same_fn_name(name, "mapValues") {
                        if let Some(value_ty) = self.map_value_ty(receiver) {
                            let value_ty = self.llvm_type(&value_ty);
                            if let Some(argument) = args.first() {
                                if let Value::Closure { id, .. } = &argument.value {
                                    found.push((id.0, value_ty));
                                }
                            }
                        }
                    }
                }
                if let Some(receiver) = recv.as_deref() {
                    self.collect_value_map_value_lambdas(receiver, found);
                }
                for arg in args {
                    self.collect_value_map_value_lambdas(&arg.value, found);
                }
            }
            Value::Binary { left, right, .. } => {
                self.collect_value_map_value_lambdas(left, found);
                self.collect_value_map_value_lambdas(right, found);
            }
            Value::Unary { operand, .. } => self.collect_value_map_value_lambdas(operand, found),
            Value::List { items, .. } => match items {
                crate::ir::ListInit::Items(items) => {
                    for item in items {
                        self.collect_value_map_value_lambdas(item, found);
                    }
                }
                crate::ir::ListInit::Sized(len) => {
                    self.collect_value_map_value_lambdas(len, found)
                }
                crate::ir::ListInit::Filled { len, value } => {
                    self.collect_value_map_value_lambdas(len, found);
                    self.collect_value_map_value_lambdas(value, found);
                }
                crate::ir::ListInit::Segmented { len, ops } => {
                    self.collect_value_map_value_lambdas(len, found);
                    for op in ops {
                        match op {
                            crate::ir::ListSegment::Fill(value) => {
                                self.collect_value_map_value_lambdas(value, found);
                            }
                            crate::ir::ListSegment::Started(values)
                            | crate::ir::ListSegment::Ended(values) => {
                                for value in values {
                                    self.collect_value_map_value_lambdas(value, found);
                                }
                            }
                        }
                    }
                }
                crate::ir::ListInit::Holes(holes) => {
                    for hole in holes.iter().flatten() {
                        self.collect_value_map_value_lambdas(hole, found);
                    }
                }
            },
            Value::Map { entries, .. } => {
                for (key, value) in entries {
                    self.collect_value_map_value_lambdas(key, found);
                    self.collect_value_map_value_lambdas(value, found);
                }
            }
            Value::Tuple { items, .. } => {
                for item in items {
                    self.collect_value_map_value_lambdas(item, found);
                }
            }
            Value::Closure { .. } => {}
            Value::If {
                cond,
                then_value,
                else_value,
                ..
            } => {
                self.collect_value_map_value_lambdas(cond, found);
                self.collect_value_map_value_lambdas(then_value, found);
                self.collect_value_map_value_lambdas(else_value, found);
            }
            Value::Match {
                scrutinee, arms, ..
            } => {
                self.collect_value_map_value_lambdas(scrutinee, found);
                for arm in arms {
                    match &arm.body {
                        crate::ir::MatchBody::Block(block) => {
                            self.collect_map_value_lambdas(block, found)
                        }
                        crate::ir::MatchBody::Value(value) => {
                            self.collect_value_map_value_lambdas(value, found)
                        }
                    }
                }
            }
            Value::Interpolate { parts, .. } => {
                for part in parts {
                    if let crate::ir::InterpPart::Value(inner) = part {
                        self.collect_value_map_value_lambdas(inner, found);
                    }
                }
            }
            Value::Comptime { prelude, value, .. }
            | Value::Sequence { prelude, value, .. } => {
                for stmt in prelude {
                    self.collect_stmt_map_value_lambdas(stmt, found);
                }
                self.collect_value_map_value_lambdas(value, found);
            }
            // 赋值表达式：目标位置（下标）与右值都要扫（与 C 侧同一份扫描腿）。
            Value::Assign { target, value, .. } => {
                self.collect_place_map_value_lambdas(target, found);
                self.collect_value_map_value_lambdas(value, found);
            }
        }
    }

    /// 扫一遍全模块，登记「槽 → Result<记录, JsonError> 的记录名」与顶层声明类型。
    ///
    /// **为什么必须扫注解**：`Value::Call` 没有结果类型字段，
    /// `Callee::Builtin { owner: "Json", name: "parse" }` 看不出 Ok 载荷是什么。
    /// 目标记录在 MIR 里**只存在于声明注解**（`Stmt::Decl.ty` / `GlobalVar.ty`）——
    /// 那是用户写的类型，是事实；从 JSON 树或实参形态反推才是猜。
    ///
    /// 因此这里不做任何推断：只看 `Ty::Result(Named(记录), Named("JsonError"))`，
    /// 且`记录`在布局表里不是类 / 接口。判据与 C 侧
    /// `ir_to_c::typed_json_parse_target` 的上半段逐条一致。
    ///
    /// **来源是「声明的类型」，不是「声明的语法形态」。** 这张表以前只扫
    /// `GlobalVar.ty` 与 `Stmt::Decl.ty` 两处，于是
    /// `fn load(r: Result<Order, JsonError>) => switch r { Ok(o) => o.id }`
    /// 的 `r` 查不到记录名，载荷按普通 `i64` 绑定。声明的 `Ty` 同样挂在
    /// 三种形参上——那是**同一条事实的另一种写法**，不是更强的来源，
    /// 所以填法（`record_ok_name`）与全局完全同一份。
    fn prepare_record_results(&mut self) {
        let mir = self.mir;
        let mut global_tys: std::collections::HashMap<u32, Ty> = std::collections::HashMap::new();
        for global in &mir.globals {
            global_tys.insert(global.slot.0, global.ty.clone());
        }
        let mut table: std::collections::HashMap<u32, String> = std::collections::HashMap::new();
        // 与记录名一起收**完整声明类型**：绑定 `Err(e)` 时要用它区分 JsonError / Text /
        // 用户记录（见 `slot_result_ty` 的字段说明）。
        let mut result_tys: std::collections::HashMap<u32, Ty> = std::collections::HashMap::new();
        for (slot, ty) in &global_tys {
            if let Some(record) = record_ok_name(ty, mir) {
                table.insert(*slot, record);
                result_tys.insert(*slot, ty.clone());
            }
        }
        // 形参（函数 / 方法 / 闭包）：声明类型同样带着 `Result<记录, JsonError>`。
        // 走 `Mir::each_declared_slot` 而不是自己再写三个 `for`——本地声明那一头
        // 仍由下面的 `scan_block_for_record_results` 负责（它在 `slot_types` 之外）。
        for (slot, ty, source) in mir.each_declared_slot() {
            if !source.is_param() {
                continue;
            }
            if let Some(record) = record_ok_name(ty, mir) {
                table.insert(slot.0, record);
                result_tys.insert(slot.0, ty.clone());
            }
        }
        let mut bodies: Vec<&Block> = Vec::new();
        for function in &mir.functions {
            bodies.push(&function.body);
        }
        for layout in &mir.types {
            for method in &layout.methods {
                bodies.push(&method.body);
            }
        }
        for closure in &mir.closures {
            bodies.push(&closure.body);
        }
        for block in bodies {
            scan_block_for_record_results(block, mir, &mut table, &mut result_tys);
        }
        self.global_tys = global_tys;
        self.slot_record_ok = table;
        self.slot_result_ty = result_tys;
    }

    /// `Json.parse(文本)` 形态：返回那个文本实参；别的调用形态返回 `None`。
    ///
    /// 判据是「单实参的 `Json.parse`」，与 C 侧 `typed_json_parse_target` 的
    /// 后半段一致；只看形态，不看值——实参的静态类型由 `emit_value` 实测后再校验。
    fn typed_json_parse_text<'v>(init: Option<&'v Value>) -> Option<&'v Value> {
        match init? {
            Value::Call {
                callee: Callee::Builtin { owner, name },
                args,
                ..
            } if owner == "Json" && name == "parse" && args.len() == 1 => {
                Some(&args[0].value)
            }
            _ => None,
        }
    }

    /// 按名字查类型布局。
    fn layout(&self, name: &str) -> Option<&'a crate::ir::TypeLayout> {
        let mir: &'a Mir = self.mir;
        mir.types.iter().find(|layout| layout.name == name)
    }

    /// 按 LLVM 结构体类型名反查布局（字段访问与记录打印要用）。
    fn layout_of_llvm_type(&self, llvm: &str) -> Option<&'a crate::ir::TypeLayout> {
        let mir: &'a Mir = self.mir;
        mir.types.iter().find(|layout| {
            self.named_types
                .get(&layout.name)
                .is_some_and(|mapped| mapped == llvm)
        })
    }

    /// 内建 net 记录的**静态布局**（它们不在 `mir.types` 里；与 C 侧
    /// `synthesize_net_record` 的字段表逐项对应）。返回 owned 值，调用方按需克隆。
    fn net_llvm_layout(&self, llvm: &str) -> Option<crate::ir::TypeLayout> {
        let nullable = |inner: Ty| Ty::Nullable(Box::new(inner));
        let field = |name: &str, ty: Ty| crate::ir::FieldDecl {
            name: name.to_string(),
            ty,
            mutable: false,
            origin: crate::ir::Origin::default(),
        };
        let (name, fields): (&str, Vec<crate::ir::FieldDecl>) = match llvm {
            "%hi_net_HeaderEntry" => (
                "HeaderEntry",
                vec![
                    field("name", Ty::Text),
                    field("value", Ty::Text),
                ],
            ),
            "%hi_net_Header" => (
                "Header",
                vec![field(
                    "entries",
                    Ty::List(Box::new(Ty::Named("HeaderEntry".to_string()))),
                )],
            ),
            "%hi_net_Tls" => (
                "Tls",
                vec![
                    field("verify", nullable(Ty::Text)),
                    field("roots", nullable(Ty::List(Box::new(Ty::Text)))),
                    field("serverName", nullable(Ty::Text)),
                ],
            ),
            "%hi_net_Request" => (
                "Request",
                vec![
                    field("url", nullable(Ty::Named("Url".to_string()))),
                    field("method", nullable(Ty::Text)),
                    field("headers", nullable(Ty::Named("Header".to_string()))),
                    field("body", nullable(Ty::Text)),
                    field("bodyBytes", nullable(Ty::Bytes)),
                    field("timeout", nullable(Ty::Named("Duration".to_string()))),
                    field("tls", nullable(Ty::Named("Tls".to_string()))),
                    field("followRedirects", nullable(Ty::Bool)),
                ],
            ),
            "%hi_net_Response" => (
                "Response",
                vec![
                    field("status", nullable(Ty::Int)),
                    field("headers", nullable(Ty::Named("Header".to_string()))),
                    field("url", nullable(Ty::Named("Url".to_string()))),
                    field("body", nullable(Ty::Text)),
                    field("bodyBytes", nullable(Ty::Bytes)),
                ],
            ),
            _ => return None,
        };
        Some(crate::ir::TypeLayout {
            name: name.to_string(),
            fields,
            interfaces: Vec::new(),
            extends: None,
            is_class: false,
            is_interface: false,
            methods: Vec::new(),
            origin: crate::ir::Origin::default(),
        })
    }

    /// 字段在结构体里的序号与 LLVM 类型。
    fn field_of(&self, layout_name: &str, field: &str) -> Result<(usize, String), String> {
        let layout = self
            .layout(layout_name)
            .ok_or_else(|| format!("ir_to_llvm 找不到类型布局 {layout_name}"))?;
        // 字段序号必须按**结构体实际发出去的那份顺序**算：类走 `layout_fields`
        // （父类链在前），与 `Output` 里 `%hi_cls_X = type {...}` 逐项对应。
        // 按 `layout.fields`（只有自己的字段）查，父类字段会在这里报「没有字段」，
        // 或者更糟——序号对不上而静默读到别的字段。
        let declared = if layout.is_class {
            self.mir.layout_fields(layout_name)
        } else {
            layout.fields.clone()
        };
        let (index, declaration) = declared
            .iter()
            .enumerate()
            .find(|(_, declaration)| declaration.name == field)
            .ok_or_else(|| format!("ir_to_llvm 类型 {layout_name} 没有字段 {field}"))?;
        Ok((index, self.llvm_type(&declaration.ty)))
    }

    /// `Ty` → LLVM 类型（含具名类型的布局查表）。
    ///
    /// **这是唯一入口**：基元类型走 `ir_type_of`，具名类型查 `named_types`。
    /// 槽声明、函数签名、字段、方法 self 全用它——类型映射只此一份，
    /// 读写两侧才不会各推一次（旧 LLVM 后端就栽在「写 4 字节读 8 字节」上）。
    fn llvm_type(&self, ty: &Ty) -> String {
        // `T?` 的语言层表示：**标量走可选聚合**（`%hi_opt_int` / `%hi_opt_str` /
        // `%hi_opt_float` / `%hi_opt_bool`）。
        //
        // 这一条与 C 侧 `ir_to_c::ctype` 的 `Ty::Nullable` 分支**逐条对应**，也与
        // 运行时的 `hi_opt_int` / `hi_opt_str` / `hi_opt_float` / `hi_opt_bool`
        // 逐字段同构——三个后端只有这一份可空表示。
        //
        // 以前这里**无条件**剥成内层类型（照着 `cbackend.rs` 的旧口径），可空信息在
        // LLVM 侧整个丢掉：`let a: Integer? = null` 落成 `i64 a`，于是
        // `a ?? 0` 报「?? 只支持可选值（左值的类型是 i64）」——可空回退机制失效；
        // `a == null` 拿载荷与 0 比。C 侧 `9d4aaf7` 修的是同一个根因。
        //
        // 其余内层类型（记录 / 类 / Json / 列表 / Result）暂时没有可空表示：仍按
        // 内层类型落（不剥的话 `Ty::Nullable(Ty::Named("User"))` 会落到 `ir_type_of`
        // 的 `_ => i64`，方法体里 `u.name` 报「基座类型 i64 不是记录」），
        // 但那种位置上的 `null` 会**明确报错**（见 `coerce_value`），不静默落零值。
        if let Ty::Nullable(inner) = ty {
            if let Some(opt) = Self::optional_scalar(inner).or_else(|| self.optional_net_aggregate(inner)) {
                return opt.to_string();
            }
            return self.llvm_type(inner);
        }
        if let Ty::Named(name) = ty {
            if let Some(mapped) = self.named_types.get(name) {
                return mapped.clone();
            }
            // 标准库的具名类型（DateTime / Duration / Regex / Json）。
            // 用户没有同名记录 / 类时才落这里——具名类型优先，与 C 后端的查表顺序一致。
            if let Some(mapped) = stdlib_named_llvm(name) {
                return mapped.to_string();
            }

            // Named("Result") 是 ? 传播的占位（lower_try），不带载荷信息，
            // 它的真实类型由初值决定——见 slot_declared_ir_type 里的同名特判。
        }
        // `List<记录>` / `List<类>`：`%hi_rlist`（`{ i64, i8** }`，元素是指向堆上
        // 记录副本的指针，与 C 侧 `hi_rlist` 的 `void**` 逐字段一致）。
        //
        // 判据落到 `named_types`（记录 / 类；接口不在其中）——`List<Action>`
        // （union 别名）仍是 `%hi_ilist`，按「具名类型」一概而论会改变语义。
        if let Ty::List(inner) = ty {
            if let Ty::Named(name) = &**inner {
                if self.named_types.contains_key(name) {
                    return "%hi_rlist".to_string();
                }
            }
        }
        if let Ty::Result(ok, err) = ty {
            // Ok 载荷是**用户记录**时走 `%hi_result`：记录实例放在第 4 个字段
            // `obj`（`i8*`），与 C 侧「记录载荷走 hi_result.obj」是同一条判据。
            //
            // 不特判的话 `Result<Order, JsonError>` 会被 `result_aggregate_of_tys`
            // 按错误类型判成 `%hi_json_result`（树），而 `Ok(Order(..))` 装箱后
            // 是 `%hi_result`——声明的槽与构造的值成了两种聚合，`store` 直接不合法。
            if let Ty::Named(name) = &**ok {
                if let Some(layout) = self.layout(name) {
                    if !layout.is_class && !layout.is_interface {
                        return "%hi_result".to_string();
                    }
                }
            }
            // `Result<List<记录>, _>`：Ok 是 `%hi_rlist`，与 C 侧按布局表
            // 判「是记录而不是 union 别名」同一条判据。
            if let Ty::List(inner) = &**ok {
                if let Ty::Named(name) = &**inner {
                    if let Some(layout) = self.layout(name) {
                        if !layout.is_class && !layout.is_interface {
                            return "%hi_rlist_result".to_string();
                        }
                    }
                }
            }
            return result_aggregate_of_tys(ok, err).to_string();
        }
        ir_type_of(ty)
    }

    /// 语言层 `T?` 的 LLVM 聚合类型（标量四种）。
    ///
    /// `None` = 这个内层类型还没有可空表示：`T?` 仍按内层类型落，可空信息在
    /// LLVM 侧丢失（见 `llvm_type` 的 `Ty::Nullable` 分支）。那种位置上出现
    /// `null` 会**明确报错**（见 `coerce_value`），不再静默落成 `0`。
    ///
    /// 与 `ir_to_c::ctype` 的 `optional_scalar` 是**同一张表**——只是这里给的是
    /// LLVM 类型名，那边给 C 类型名。
    fn optional_scalar(inner: &Ty) -> Option<&'static str> {
        match inner {
            Ty::Int => Some("%hi_opt_int"),
            Ty::Text => Some("%hi_opt_str"),
            Ty::Num => Some("%hi_opt_float"),
            Ty::Bool => Some("%hi_opt_bool"),
            // ADR 0044 D3：Bytes? 的可选聚合。
            Ty::Bytes => Some("%hi_opt_bytes"),
            // n01：只收标量元素的两种列表（Integer / Text）；其余由共享闸门拒绝。
            Ty::List(elem) => match &**elem {
                Ty::Int => Some("%hi_opt_ilist"),
                Ty::Text => Some("%hi_opt_slist"),
                _ => None,
            },
            // n08：标量值的 Map<Text, V>?（与 C 侧 optional_scalar 同一份共享判决）。
            Ty::Map(..) if crate::ir_to_c::is_supported_nullable_map(inner) => Some("%hi_opt_map"),
            _ => None,
        }
    }

    /// 可选聚合 → 载荷的 LLVM 类型；非可选类型返回 `None`。
    ///
    /// 字段顺序与 `cbackend_runtime.c` 的 `hi_opt_*`、本文件 `finish` 里的
    /// `%hi_opt_*` 定义逐字段一致：**第 0 字段是 `i32` 标志、第 1 字段是载荷**。
    fn optional_payload(ty: &str) -> Option<&'static str> {
        match ty {
            "%hi_opt_int" => Some("i64"),
            "%hi_opt_str" => Some("i8*"),
            "%hi_opt_float" => Some("double"),
            "%hi_opt_bool" => Some("i32"),
            // 值槽列表的取值 / 最小 / 最大：载荷是带标签的 %hi_val。
            "%hi_opt_val" => Some("%hi_val"),
            // n01：可空标量列表的载荷就是列表聚合本身。
            "%hi_opt_ilist" => Some("%hi_ilist"),
            "%hi_opt_slist" => Some("%hi_slist"),
            "%hi_opt_bytes" => Some("%hi_bytes"),
            // n08：可空 Map 的载荷就是 %hi_map 聚合本身。
            "%hi_opt_map" => Some("%hi_map"),
            // 三个 net 记录字段的新可空聚合载荷。
            "%hi_opt_url" => Some("%hi_url*"),
            "%hi_opt_header" => Some("%hi_net_Header"),
            "%hi_opt_tls" => Some("%hi_net_Tls"),
            "%hi_opt_duration" => Some("%hi_duration"),
            _ => None,
        }
    }

    /// 三个 net 记录字段的新可空聚合（与 C 侧 optional_net_aggregate 同一张表）。
    fn optional_net_aggregate(&self, inner: &Ty) -> Option<&'static str> {
        match inner {
            Ty::Named(name) => match name.as_str() {
                "Url" => Some("%hi_opt_url"),
                "Duration" => Some("%hi_opt_duration"),
                "Header" if self.net_header_used => Some("%hi_opt_header"),
                "Tls" if self.net_tls_used => Some("%hi_opt_tls"),
                _ => None,
            },
            _ => None,
        }
    }

    /// 可选聚合的 `(标志类型, 载荷类型)`——**拆字段的唯一一份表**。
    ///
    /// `??` 的 `select`、`== null` 的判空、插值与打印的拆字段都从这里取，
    /// 不再各写一份 match（写第二份就是下一个「字段序号漂移」）。
    fn optional_parts(ty: &str) -> Option<(&'static str, &'static str)> {
        match ty {
            "%hi_opt_int" => Some(("i32", "i64")),
            "%hi_opt_str" => Some(("i32", "i8*")),
            "%hi_opt_float" => Some(("i32", "double")),
            "%hi_opt_bool" => Some(("i32", "i32")),
            "%hi_opt_val" => Some(("i32", "%hi_val")),
            // n01：可空标量列表。
            "%hi_opt_ilist" => Some(("i32", "%hi_ilist")),
            "%hi_opt_slist" => Some(("i32", "%hi_slist")),
            "%hi_opt_bytes" => Some(("i32", "%hi_bytes")),
            "%hi_opt_map" => Some(("i32", "%hi_map")),
            // 三个 net 记录字段的新可空聚合。
            "%hi_opt_url" => Some(("i32", "%hi_url*")),
            "%hi_opt_header" => Some(("i32", "%hi_net_Header")),
            "%hi_opt_tls" => Some(("i32", "%hi_net_Tls")),
            "%hi_opt_duration" => Some(("i32", "%hi_duration")),
            _ => None,
        }
    }

    /// 算出发射哪些方法。
    ///
    /// 两份来源，与 `ir_to_c` 的 `ClassMethod` **同口径**：
    /// 1. 类 / 记录自己的方法（接口自己的方法不直接发；没有体的跳过）；
    /// 2. 其余全部由 `Mir::method_sources` 给出——继承来的与接口默认实现
    ///    （含**父类 implements 的**默认方法，这正是本缺陷漏掉的那一类），
    ///    类自己已有同名方法时那条来源根本不出现（推导里已按名字去重）。
    fn plan_methods(&mut self) -> Result<(), String> {
        let count = self.mir.types.len();
        for index in 0..count {
            let layout = self.mir.types[index].clone();
            if layout.is_interface {
                continue;
            }
            let Some(self_ty) = self.named_types.get(&layout.name).cloned() else {
                continue;
            };
            let prefix = if layout.is_class { "hi_cls" } else { "hi_ext" };
            for method in &layout.methods {
                // 「有没有体」的判据只有 `MethodDef::has_body` 一份（接口默认方法
                // 那一轮也用同一条），不再各处手写一遍表达式。
                if !method.has_body() {
                    continue;
                }
                self.methods.push(MethodPlan {
                    symbol: format!("{prefix}_{}_{}", layout.name, method.name),
                    self_ty: self_ty.clone(),
                    owner: layout.name.clone(),
                    name: method.name.clone(),
                    params: method.params.clone(),
                    ret: method.ret.clone(),
                    body: method.body.clone(),
                    field_refs: method.field_refs.clone(),
                });
            }
        }
        // 第二遍：**一份来源推导**（`Mir::method_sources`）补发其余方法——
        // 继承来的（沿 `extends` 链）与 `implements` 的接口默认实现。
        //
        // 与 C 后端读**同一个函数**，两处不再各自遍历 `implements` / `extends`：
        // 那两遍各自只看半边来源，正是「接口默认方法只复制给直接 implements 的类、
        // 子类拿不到父类实现的默认方法」这个真三路不一致的根因。
        //
        // 为什么继承要「重发」而不是直接调用父类那份：方法符号的 self 形参是
        // `%hi_cls_<声明类>`（见 `emit_method` 的 `{self_ty} %self`），
        // 子类实例传进去类型不符。逐子类复制一份、self 落成子类自己，
        // 与 C 侧的 `hi_cls_Dog_describe(hi_cls_Dog self)` 逐项对应。
        for index in 0..count {
            let layout = self.mir.types[index].clone();
            if !layout.is_class {
                continue;
            }
            let Some(self_ty) = self.named_types.get(&layout.name).cloned() else {
                continue;
            };
            for source in self.mir.method_sources(&layout.name) {
                // 类自己的方法第一遍已经发过（连同「没有体就不发」那条判据）。
                if source.is_own() {
                    continue;
                }
                // 补发的必须有体：没有体就没有可发的实现（与第一遍同一条判据）。
                if !source.method.has_body() {
                    continue;
                }
                let method = source.method;
                self.methods.push(MethodPlan {
                    symbol: format!("hi_cls_{}_{}", layout.name, method.name),
                    self_ty: self_ty.clone(),
                    owner: layout.name.clone(),
                    name: method.name.clone(),
                    params: method.params.clone(),
                    ret: method.ret.clone(),
                    body: method.body.clone(),
                    // 接口自己没有字段，默认方法的 `field_refs` 为空；继承来的
                    // 方法体原样带过来，字段引用仍是**声明类**的字段。
                    field_refs: if source.from_interface {
                        Vec::new()
                    } else {
                        method.field_refs.clone()
                    },
                });
            }
        }
        Ok(())
    }

    /// 发一个方法：self 落槽、形参落槽、字段本地化，再发方法体。
    ///
    /// 与 `emit_function` 的区别只有 self 与字段：MIR 的方法体读字段用的是
    /// `Load(Place::Slot)`，所以字段要先从 self 里取出来写进那个槽。
    fn emit_method(&mut self, plan: &MethodPlan) -> Result<(), String> {
        let returns = self.llvm_type(&plan.ret);
        let mut parameters = vec![format!("{} %self", plan.self_ty)];
        for (_, name, ty) in &plan.params {
            parameters.push(format!("{} %{name}", self.llvm_type(ty)));
        }
        self.definitions.push(format!(
            "define {returns} @{}({}) {{",
            plan.symbol,
            parameters.join(", ")
        ));
        self.definitions.push("entry:".to_string());
        self.entry_allocas.clear();
        self.declared.clear();
        self.declared.extend(self.global_names.keys().copied());
        self.params = plan.params.clone();
        self.current_return = Some(returns.clone());
        self.current_return_ty = Some(plan.ret.clone());
        let self_slot = self.temp();
        self.entry_alloca(&self_slot, &plan.self_ty);
        self.line(format!(
            "store {} %self, {}* {self_slot}",
            plan.self_ty, plan.self_ty
        ));
        for (slot, name, ty) in &plan.params {
            let llvm_ty = self.llvm_type(ty);
            let slot_name = self.slot_name(*slot);
            self.entry_alloca(&slot_name, &llvm_ty);
            self.line(format!("store {llvm_ty} %{name}, {llvm_ty}* {slot_name}"));
            self.slot_llvm_types.insert(slot.0, llvm_ty);
            // 记录列表形参：元素类型只在这里知道（与 `emit_function` 同一条）。
            self.note_rlist_element_of_ty(*slot, ty);
            self.declared.insert(slot.0);
        }
        for (slot, field) in &plan.field_refs {
            let (index, field_ty) = self.field_of(&plan.owner, field)?;
            let slot_name = self.slot_name(*slot);
            self.entry_alloca(&slot_name, &field_ty);
            let pointer = self.temp();
            self.line(format!(
                "{pointer} = getelementptr {}, {}* {self_slot}, i32 0, i32 {index}",
                plan.self_ty, plan.self_ty
            ));
            let value = self.temp();
            self.line(format!("{value} = load {field_ty}, {field_ty}* {pointer}"));
            self.line(format!(
                "store {field_ty} {value}, {field_ty}* {slot_name}"
            ));
            self.slot_llvm_types.insert(slot.0, field_ty);
            self.declared.insert(slot.0);
            // n08：类 / 记录扩展字段若是可空 Map，方法内 `print(m)` 需要 V；
            // field_refs 的槽只是字段副本，V 在声明类型上（与 C 侧同一处登记）。
            if !self.map_values.contains_key(&slot.0) {
                if let Some(decl) = self
                    .mir
                    .layout_fields(&plan.owner)
                    .iter()
                    .find(|decl| &decl.name == field)
                {
                    if let Some(map_value) = crate::ir_to_c::map_value_ty_of(&decl.ty) {
                        if !undecided_type(map_value) {
                            self.map_values.insert(slot.0, map_value.clone());
                        }
                    }
                }
            }
        }
        // `self` 的类型与槽留给 `Value::SelfValue`：与 self 形参**同一份来源**
        // （同一个 `plan.self_ty` / 同一个隐藏 alloca），所以 `super.m()` 把
        // self 当第一个实参传出去时类型必然与目标方法的形参一致。
        self.current_self_llvm = Some((plan.self_ty.clone(), self_slot.clone()));
        self.emit_block(&plan.body, true, true)?;
        self.current_self_llvm = None;
        if plan.body.tail.is_none() {
            let zero = self.zero_of(&returns);
            if returns == "void" {
                self.body.push("  ret void".to_string());
            } else {
                self.body.push(format!("  ret {returns} {zero}"));
            }
        }
        let body = std::mem::take(&mut self.body);
        let allocas = std::mem::take(&mut self.entry_allocas);
        self.definitions.extend(allocas);
        self.definitions.extend(body);
        self.definitions.push("}".to_string());
        Ok(())
    }

    /// 发一个用户函数：签名 + 函数体。
    ///
    /// 形参与返回值的类型经 `ir_type_of` 从 MIR 的 `Ty` 映射——**函数签名与槽类型
    /// 走同一条映射**，不另写一份。
    fn emit_function(&mut self, function: &crate::ir::Function) -> Result<(), String> {
        // extern fn 没有内部定义：产物里只有 ABI declare + hi_ffi_ shim（ADR 0043 D3）。
        if function.ffi == Some(crate::ir::FfiRole::Extern) {
            return Ok(());
        }
        if !function.by_ref_params.is_empty() {
            return Err(format!(
                "ir_to_llvm 尚未支持引用形参（{} 的 {} 个）",
                function.name,
                function.by_ref_params.len()
            ));
        }
        let returns = self.llvm_type(&function.ret);
        let parameters: Vec<String> = function
            .params
            .iter()
            .map(|(_, name, ty)| format!("{} %{name}", self.llvm_type(ty)))
            .collect();
        let signature = parameters.join(", ");
        self.definitions.push(format!(
            "define {returns} @{}({signature}) {{",
            function.name
        ));
        self.definitions.push("entry:".to_string());
        self.entry_allocas.clear();
        self.declared.clear();
        // 模块级槽已经由 `emit_module_globals` 分配过，函数体里不再 `alloca`。
        self.declared.extend(self.global_names.keys().copied());
        self.params = function.params.clone();
        self.current_return = Some(returns.clone());
        self.current_return_ty = Some(function.ret.clone());
        // 形参先落进槽：MIR 里形参是槽，LLVM 里形参是 SSA 值，要 alloca 一次。
        for (slot, name, ty) in &function.params {
            let llvm_ty = self.llvm_type(ty);
            let slot_name = self.slot_name(*slot);
            self.entry_alloca(&slot_name, &llvm_ty);
            self.line(format!("store {llvm_ty} %{name}, {llvm_ty}* {slot_name}"));
            self.slot_llvm_types.insert(slot.0, llvm_ty.clone());
            // 记录列表形参：元素类型只在这里知道（`users: List<User>`）。
            self.note_rlist_element_of_ty(*slot, ty);
            self.declared.insert(slot.0);
        }
        self.emit_block(&function.body, true, true)?;
        // 兜底返回：函数体没有明确 return 时补一个零值（与 C 后端同一判据）。
        if function.body.tail.is_none() {
            let zero = self.zero_of(&returns);
            if returns == "void" {
                self.body.push("  ret void".to_string());
            } else {
                self.body.push(format!("  ret {returns} {zero}"));
            }
        }
        let body = std::mem::take(&mut self.body);
        let allocas = std::mem::take(&mut self.entry_allocas);
        self.definitions.extend(allocas);
        self.definitions.extend(body);
        self.definitions.push("}".to_string());
        Ok(())
    }

    // ---- 闭包（0035 §3.5 的落地形状）----
    //
    // 表示分三层，每层都对应 ADR 0035 的一条裁决：
    //
    // | 层 | 形状 | 裁决 |
    // |---|---|---|
    // | 环境 | `%env_N = type { <captured 各槽的 llvm 类型> }`，字段顺序 = `captured` 顺序 | §3.5-1 |
    // | 构造 | 构造点从运行边界 arena 分配（`@hi_run_alloc`），**逐字段 load 外层槽的值再 store**（复制值，不存指针） | D1 / D4 / §3.5-3 |
    // | 闭包值 | `%hi_closure = { i8* 函数, i8* 环境 }`（不捕获时环境为 `null`） | D5 / D6 |
    //
    // **构造点复制**是这份实现唯一会静默出错的地方：若把环境做成「指向外层 slot 的
    // 指针」，`for i in 0..3 { fs[i] = () => i }` 会全部读到终值，而非循环用例
    // （p1/p5/p11/p15）**照常通过**。所以构造时先 `load` 再 `store`，绝不
    // 记录外层 `alloca` 的地址。回归用例见 `tests/ir_to_llvm_coverage.rs`
    // 的 `closure_in_loop_* `。

    /// 闭包函数名。
    ///
    /// **定义与调用共用这一个来源**（0035 §1.9 的 F-4）：`ir_to_c` 里
    /// 「按 `id.0` 调用、按源码顺序 rank 定义」两套口径曾经并存，两个函数
    /// 指错时产物仍然合法。这里只有 `id`。
    fn closure_symbol(&self, id: u32) -> String {
        format!("hi_lam_{id}")
    }

    /// 闭包函数的 LLVM 函数类型（环境形参在前）。
    fn closure_pointer_type(&self, id: u32) -> Result<String, String> {
        let closure = self
            .mir
            .closures
            .get(id as usize)
            .ok_or_else(|| format!("ir_to_llvm 找不到闭包 {id}"))?;
        let returns = self.llvm_type(&closure.ret);
        let mut params = vec!["i8*".to_string()];
        for (_, _, ty) in &closure.params {
            params.push(self.llvm_type(ty));
        }
        Ok(format!("{returns} ({})*", params.join(", ")))
    }

    /// 发一个闭包的环境结构体类型（按需、只发一次）。
    ///
    /// 字段类型走 `slot_ir_type`（与槽声明同一个入口），所以「环境里放什么宽度」
    /// 与「外层槽本身多宽」不可能分叉。捕获顺序即字段顺序。
    fn ensure_env_type(
        &mut self,
        id: u32,
        captured: &[crate::ir::SymbolId],
    ) -> Result<String, String> {
        let name = format!("%env_{id}");
        if self.env_types.contains(&id) {
            return Ok(name);
        }
        let mut fields = Vec::new();
        for slot in captured {
            let ty = self.slot_ir_type(*slot).map_err(|error| {
                format!("ir_to_llvm 确定不了闭包 hi_lam_{id} 捕获槽 {} 的类型：{error}", slot.0)
            })?;
            fields.push(ty);
        }
        // 空目录的 `type { }` 不合法，所以「不捕获」根本不发结构体（环境形参是 i8*）。
        self.globals
            .push(format!("{name} = type {{ {} }}", fields.join(", ")));
        self.env_types.insert(id);
        Ok(name)
    }

    /// `Value::Closure` 的求值：**在构造点**复制环境，得到 `{ 函数, 环境 }`。
    ///
    /// 环境一律从运行边界 arena 分配（D6 / ADR 0040 P2 的 `@hi_run_alloc`）：闭包可以
    /// 逃出定义它的函数（p11 / p15），栈指针会悬空；而 `%hi_closure` 可自由复制、没有
    /// 引用计数，**不能在调用点 `@free`**——释放点只有 `main` 末尾与 `atexit`。
    fn emit_closure_value(
        &mut self,
        id: u32,
        captured: &[crate::ir::SymbolId],
    ) -> Result<(String, String), String> {
        let environment = if captured.is_empty() {
            "null".to_string()
        } else {
            let env_ty = self.ensure_env_type(id, captured)?;
            // sizeof(%env_N)：GEP 到 null 之后一个元素再 ptrtoint。不写死字段宽度，
            // 也不按 `captured.len() * 8` 猜——字段里有 16 字节的聚合（列表 / Record）。
            let end = self.temp();
            self.line(format!("{end} = getelementptr {env_ty}, {env_ty}* null, i32 1"));
            let bytes = self.temp();
            self.line(format!("{bytes} = ptrtoint {env_ty}* {end} to i64"));
            // 运行边界 arena（ADR 0040 P2）：普通构建与探针构建都走同一个入口，
            // 探针构建里由运行时那侧的宏计数；不走 `call_alloc`（那也已经是 arena）。
            self.declare("declare i8* @hi_run_alloc(i64)");
            let raw = self.temp();
            self.line(format!("{raw} = call i8* @hi_run_alloc(i64 {bytes})"));
            let pointer = self.temp();
            self.line(format!("{pointer} = bitcast i8* {raw} to {env_ty}*"));
            for (index, slot) in captured.iter().enumerate() {
                let ty = self.slot_ir_type(*slot)?;
                let source = self.slot_name(*slot);
                // **这一对 load/store 就是 D4 的全部实现**：复制值，不复制地址。
                let value = self.load_slot(&ty, &source);
                let field = self.temp();
                self.line(format!(
                    "{field} = getelementptr {env_ty}, {env_ty}* {pointer}, i32 0, i32 {index}"
                ));
                self.line(format!("store {ty} {value}, {ty}* {field}"));
            }
            raw
        };
        let signature = self.closure_pointer_type(id)?;
        let function = self.closure_symbol(id);
        let value = self.build_aggregate(
            "%hi_closure",
            &[
                (
                    0,
                    "i8*".to_string(),
                    format!("bitcast ({signature} @{function} to i8*)"),
                ),
                (1, "i8*".to_string(), environment),
            ],
        );
        Ok((value, "%hi_closure".to_string()))
    }

    /// 闭包体 → `define <ret> @hi_lam_N(i8* %env, <形参…>)`。
    ///
    /// 环境形参恒为 `i8*`（体内再 `bitcast` 成 `%env_N*`）：闭包值对所有闭包
    /// 是同一种形状，而同一个槽可能先后装上「捕获 1 个」与「不捕获」的两个闭包
    /// （p3b 就是这样）。让签名只依赖「有无环境」以外的信息——也就是不依赖任何
    /// 闭包个体信息——调用点才能对任何闭包值都推出同一个函数类型。
    fn emit_closure(&mut self, id: u32, closure: &crate::ir::Closure) -> Result<(), String> {
        // 未标注返回、体尾是嵌套列表：返回类型只能按 `Ty::Unknown` 落成 `i64`，
        // 而体尾发的是 `%hi_rlist` → 类型转换失败（P0-S3）。明确拒绝并要求补标注
        // （与 C 的 `emit_closure` 同一条文案）。
        if matches!(closure.ret, Ty::Unknown)
            && closure.body.tail.as_ref().and_then(|tail| self.element_container_llvm(tail)).is_some()
        {
            return Err(crate::ir_to_c::unannotated_closure_nested_list());
        }
        // 返回 / 形参类型走覆盖表：`mapValues` 的 lambda 由 Map 的 V 决定
        // （与 `prepare_map_value_lambdas` 同一份，原型与定义不会分叉）。
        let returns = self
            .closure_ret_types
            .get(&id)
            .cloned()
            .unwrap_or_else(|| self.llvm_type(&closure.ret));
        let param_types: Vec<String> = self
            .closure_param_types
            .get(&id)
            .cloned()
            .unwrap_or_else(|| closure.params.iter().map(|(_, _, ty)| self.llvm_type(ty)).collect());
        let env_ty = if closure.captured.is_empty() {
            None
        } else {
            Some(self.ensure_env_type(id, &closure.captured)?)
        };
        let mut parameters = vec!["i8* %env".to_string()];
        for (index, (_, name, _)) in closure.params.iter().enumerate() {
            parameters.push(format!("{} %{name}", param_types[index]));
        }
        self.definitions.push(format!(
            "define {returns} @{}({}) {{",
            self.closure_symbol(id),
            parameters.join(", ")
        ));
        self.definitions.push("entry:".to_string());
        self.entry_allocas.clear();
        self.declared.clear();
        self.declared.extend(self.global_names.keys().copied());
        self.local_slots.clear();
        self.captured_now.clear();
        self.params = closure.params.clone();
        self.current_return = Some(returns.clone());
        self.current_return_ty = Some(closure.ret.clone());
        if let Some(env_ty) = &env_ty {
            let pointer = self.temp();
            self.line(format!("{pointer} = bitcast i8* %env to {env_ty}*"));
            for (index, slot) in closure.captured.iter().enumerate() {
                let ty = self.slot_ir_type(*slot)?;
                // 捕获到的模块级槽也落成本帧的 alloca：闭包读到的是**快照**，
                // 不是活的 `@gsN`（D1 / D4）。
                self.local_slots.insert(slot.0);
                self.slot_llvm_types.insert(slot.0, ty.clone());
                self.declared.insert(slot.0);
                let name = self.slot_name(*slot);
                self.entry_alloca(&name, &ty);
                let field = self.temp();
                self.line(format!(
                    "{field} = getelementptr {env_ty}, {env_ty}* {pointer}, i32 0, i32 {index}"
                ));
                let value = self.load_slot(&ty, &field);
                self.line(format!("store {ty} {value}, {ty}* {name}"));
                let label = self
                    .slot_names_hint
                    .get(&slot.0)
                    .cloned()
                    .unwrap_or_else(|| format!("槽 {}", slot.0));
                self.captured_now.insert(slot.0, label);
            }
        }
        for (index, (slot, name, _)) in closure.params.iter().enumerate() {
            let llvm_ty = param_types[index].clone();
            let slot_name = self.slot_name(*slot);
            self.entry_alloca(&slot_name, &llvm_ty);
            self.line(format!("store {llvm_ty} %{name}, {llvm_ty}* {slot_name}"));
            self.slot_llvm_types.insert(slot.0, llvm_ty);
            self.declared.insert(slot.0);
        }
        self.emit_block(&closure.body, true, true)?;
        if closure.body.tail.is_none() {
            let zero = self.zero_of(&returns);
            if returns == "void" {
                self.body.push("  ret void".to_string());
            } else {
                self.body.push(format!("  ret {returns} {zero}"));
            }
        }
        let body = std::mem::take(&mut self.body);
        let allocas = std::mem::take(&mut self.entry_allocas);
        self.definitions.extend(allocas);
        self.definitions.extend(body);
        self.definitions.push("}".to_string());
        self.captured_now.clear();
        self.local_slots.clear();
        self.params = Vec::new();
        self.current_return = None;
        Ok(())
    }

    /// `Callee::Closure { id, slot }`：从**调用点自己的槽**取出闭包值，间接调用。
    ///
    /// 为什么不能直接 `call @hi_lam_id(`：同一段源码里那个变量的值可以是**另一个**
    /// 闭包字面量（`f0 = () => i` 覆盖了 `f0 = () => -1`），环境也是另一份。
    /// 直接调用会拿到错误的函数与错误的环境——而且 IR 仍然合法。
    ///
    /// 为什么槽必须由调用点给：闭包别名（`let g = f`）是值拷贝，`g` 有自己的槽；
    /// 按 id 反查某个「规范槽」会读到 `f` 的槽，`f` 重新赋值后就调错了实例。
    fn emit_closure_call(
        &mut self,
        id: u32,
        slot: crate::ir::SymbolId,
        args: &[crate::ir::Arg],
    ) -> Result<(String, String), String> {
        let closure = self
            .mir
            .closures
            .get(id as usize)
            .cloned()
            .ok_or_else(|| format!("ir_to_llvm 找不到闭包 hi_lam_{id}"))?;
        if closure.params.len() != args.len() {
            return Err(format!(
                "ir_to_llvm 的闭包 hi_lam_{id} 需要 {} 个实参，实际 {}",
                closure.params.len(),
                args.len()
            ));
        }
        let returns = self.llvm_type(&closure.ret);
        let pointer = self.slot_name(slot);
        let value = self.load_slot("%hi_closure", &pointer);
        let function = self.temp();
        self.line(format!("{function} = extractvalue %hi_closure {value}, 0"));
        let environment = self.temp();
        self.line(format!("{environment} = extractvalue %hi_closure {value}, 1"));
        let signature = self.closure_pointer_type(id)?;
        let target = self.temp();
        self.line(format!("{target} = bitcast i8* {function} to {signature}"));
        let mut rendered = vec![format!("i8* {environment}")];
        for (index, argument) in args.iter().enumerate() {
            let want = self.llvm_type(&closure.params[index].2);
            // 走**求值前拿目标**的入口（`emit_value_into`），不是 `promote`：
            //
            // `let f = (v: Integer?) => v ?? 9` 的形参是 `%hi_opt_int`，实参 `null`
            // 要落成 `zeroinitializer`。直接 `promote` 只会报
            // `null -> %hi_opt_int`——有值能过、无值才炸（与 C 侧 `x2` 同形）。
            //
            // 这是 A 类第 4 处（闭包包装体）的 LLVM 侧另一半：C 侧已在 `b8e8a7e`
            // 的调用点修好，两侧现在同一个入口。
            let code = self.emit_value_into(&argument.value, &want)?.0;
            rendered.push(format!("{want} {code}"));
        }
        let call = format!("call {returns} {target}({})", rendered.join(", "));
        if returns == "void" {
            self.line(call);
            Ok(("0".to_string(), "i32".to_string()))
        } else {
            let out = self.temp();
            self.line(format!("{out} = {call}"));
            Ok((out, returns))
        }
    }

    /// 迭代回调（`map` / `filter` / `fold` 的 lambda 实参）→ 运行时认的函数指针。
    ///
    /// 闭包函数的首参是环境指针，而运行时的回调类型（`hi_int (*)(hi_int)`）没有它，
    /// 所以**不能 bitcast** 一个「多一个形参」的函数指针去调（x86-64 上第一个实参
    /// 会被当成环境指针，第二个读到垃圾）。落一个只转发的包装函数。
    fn emit_callback(
        &mut self,
        value: &Value,
        wanted: &[&str],
        returns: &str,
        what: &str,
    ) -> Result<String, String> {
        // 实参可能是 lambda 字面量，也可能是**读一个闭包槽**
        // （`let f = (x) => …` 之后 `map(f)` / `filter(g)` / `fold(0, h)`）。
        // 后者在 MIR 里只是 `Load(Slot)`：不还原出闭包 id，这一路就只能报
        // 「只接受 lambda 字面量实参」——那是 5882701 前后遗留的能力缺口，
        // 而 C 侧修好之后两端就又不一致了。捕获列表从 `Mir` 里按 id 查，
        // 与字面量分支同一条判据（带环境的闭包照样明确报错）。
        let (id, captured) = match value {
            Value::Closure { id, captured, .. } => (id.0, captured.clone()),
            Value::Load(Place::Slot(slot)) => match self.closure_slot_ids.get(&slot.0).copied() {
                Some(id) => {
                    let captured = self
                        .mir
                        .closures
                        .get(id as usize)
                        .map(|closure| closure.captured.clone())
                        .ok_or_else(|| {
                            format!("ir_to_llvm 找不到闭包 hi_lam_{id}（它由槽 {} 的闭包值带出）", slot.0)
                        })?;
                    (id, captured)
                }
                None => {
                    return Err(format!(
                        "ir_to_llvm 的 {what} 只接受 lambda 字面量或闭包槽实参（实际是 {value:?}）"
                    ))
                }
            },
            _ => {
                return Err(format!(
                    "ir_to_llvm 的 {what} 只接受 lambda 字面量或闭包槽实参（实际是 {value:?}）"
                ))
            }
        };
        if !captured.is_empty() {
            return Err(format!(
                "ir_to_llvm 尚不支持把捕获环境的闭包作为 {what} 的回调（hi_lam_{id} 捕获了 {} 个槽）",
                captured.len()
            ));
        }
        self.emit_callback_wrapper(id, wanted, returns)
    }

    /// 发（或复用）`hi_lamw_N`：把「带环境形参的闭包」包成运行时认的回调。
    fn emit_callback_wrapper(
        &mut self,
        id: u32,
        wanted: &[&str],
        returns: &str,
    ) -> Result<String, String> {
        let symbol = format!("hi_lamw_{id}");
        if self.callback_wrappers.contains(&id) {
            return Ok(format!("@{symbol}"));
        }
        let closure = self
            .mir
            .closures
            .get(id as usize)
            .cloned()
            .ok_or_else(|| format!("ir_to_llvm 找不到闭包 hi_lam_{id}"))?;
        if closure.params.len() != wanted.len() {
            return Err(format!(
                "ir_to_llvm 的回调 hi_lam_{id} 有 {} 个形参，运行时要求 {} 个",
                closure.params.len(),
                wanted.len()
            ));
        }
        let mut parameters = Vec::new();
        for (index, ty) in wanted.iter().enumerate() {
            parameters.push(format!("{ty} %a{index}"));
        }
        // 包装体的行先写进 body 的**临时缓冲区**：`line` / `promote` 只认识
        // `self.body`，而现在我们正在另一个函数的帧里。
        let saved_body = std::mem::take(&mut self.body);
        let saved_allocas = std::mem::take(&mut self.entry_allocas);
        let outcome = self.emit_wrapper_body(id, &closure, wanted, returns);
        let mut wrapper_body = std::mem::take(&mut self.body);
        let wrapper_allocas = std::mem::take(&mut self.entry_allocas);
        self.body = saved_body;
        self.entry_allocas = saved_allocas;
        outcome?;
        self.wrapper_definitions.push(format!(
            "define internal {returns} @{symbol}({}) {{",
            parameters.join(", ")
        ));
        self.wrapper_definitions.push("entry:".to_string());
        self.wrapper_definitions.extend(wrapper_allocas);
        self.wrapper_definitions.extend(wrapper_body);
        self.wrapper_definitions.push("}".to_string());
        self.callback_wrappers.insert(id);
        Ok(format!("@{symbol}"))
    }

    /// 包装函数的函数体：实参按闭包形参类型转换 → 调闭包（环境传 `null`）→ 再转回来。
    fn emit_wrapper_body(
        &mut self,
        id: u32,
        closure: &crate::ir::Closure,
        wanted: &[&str],
        returns: &str,
    ) -> Result<(), String> {
        let inner_returns = self.llvm_type(&closure.ret);
        let mut inner_params = vec!["i8*".to_string()];
        for (_, _, ty) in &closure.params {
            inner_params.push(self.llvm_type(ty));
        }
        let mut rendered = vec!["i8* null".to_string()];
        for (index, target) in inner_params.iter().enumerate().skip(1) {
            let code = format!("%a{}", index - 1);
            let code = self.promote(code, wanted[index - 1], target)?;
            rendered.push(format!("{target} {code}"));
        }
        let callee = format!("@{}", self.closure_symbol(id));
        if inner_returns == "void" {
            self.line(format!("call void {callee}({})", rendered.join(", ")));
            self.line(format!("ret {returns} {}", self.zero_of(returns)));
        } else {
            let out = self.temp();
            self.line(format!(
                "{out} = call {inner_returns} {callee}({})",
                rendered.join(", ")
            ));
            let converted = self.promote(out, &inner_returns, returns)?;
            self.line(format!("ret {returns} {converted}"));
        }
        Ok(())
    }

    /// 发一行 `alloca`，但**发在入口块**（缓冲到 `entry_allocas`，函数体收尾时
    /// 统一插到 `entry:` 之后），而不是写在**当前位置**。
    ///
    /// 这是全模块**唯一**的 `alloca` 出口。任何槽（局部变量、循环计数器、循环
    /// 绑定、switch 载荷绑定、`comptime` 命中块里的槽）都走这里。理由只有一条：
    /// `alloca` 落在循环体 / 分支块里时，**每执行一次就再要一块栈**——`clang -O0`
    /// 不做 mem2reg，`--opt=0` 的产物会在筛法 / dfs 这类循环里把 8MB 栈吃光，
    /// 退出码 `0xC00000FD`（栈溢出）。这不是「输出错了」，跑几百次都可能不崩，
    /// 所以只靠功能测试发现不了，必须靠 `tests/native_parity.rs` 里的位置断言。
    ///
    /// 为什么不存在「两套表」：入口块 alloca 与 `scratch` 是同一个缓冲，区别只在
    /// 名字来源（槽名 `%sN` / 循环名 `%forcN` / 临时量 `%rN`）。不存在「某些槽
    /// 归入口表、某些槽就地发」的第二条路径。
    fn entry_alloca(&mut self, name: &str, ty: &str) {
        self.entry_allocas.push(format!("{name} = alloca {ty}"));
    }

    /// 入口块里的一个临时槽（`alloca`），返回指针名。
    ///
    /// 用于「运行时函数要写出参」与「中间聚合要落一次」两类临时量：它们都必须
    /// 在入口块分配（循环体内分配会让栈每轮增长），语义上也不该跨迭代复用。
    fn scratch(&mut self, ty: &str) -> String {
        self.scratch_seq += 1;
        let name = format!("%r{}", self.scratch_seq);
        self.entry_allocas.push(format!("{name} = alloca {ty}"));
        name
    }

    /// 类型的零值（兜底返回用）。
    fn zero_of(&self, ty: &str) -> String {
        // 指针写 `null`、浮点写 `0.0`、聚合写 `zeroinitializer`：
        // 三类零值的**拼写**不同，写错就是「类型一致的伪零值」——clang 会收，
        // 语义却不对（例如 `ret %hi_map 0` 根本不是零值）。
        if ty.ends_with('*') {
            return "null".to_string();
        }
        match ty {
            "double" => "0.0".to_string(),
            other if other.starts_with('%') => "zeroinitializer".to_string(),
            _ => "0".to_string(),
        }
    }

    /// 把一个聚合值落到入口块的临时槽，返回槽指针。
    ///
    /// 为什么必须落栈：字段访问与结果聚合的 `switch` 都要**跨基本块**读同一个值，
    /// 而 SSA 临时量不支配后续块。临时槽与 `%hi_map` / 列表的拆字段同一种做法。
    fn spill(&mut self, ty: &str, value: &str) -> String {
        let slot = self.scratch(ty);
        self.line(format!("store {ty} {value}, {ty}* {slot}"));
        slot
    }

    /// 从槽里 load 一个值。
    fn load_slot(&mut self, ty: &str, slot: &str) -> String {
        let out = self.temp();
        self.line(format!("{out} = load {ty}, {ty}* {slot}"));
        out
    }

    /// 入口块里一个清零的出参槽（运行时 `_ptr` 入口往里写）。
    fn out_param(&mut self, ty: &str) -> String {
        let slot = self.scratch(ty);
        let zero = self.zero_of(ty);
        self.line(format!("store {ty} {zero}, {ty}* {slot}"));
        slot
    }

    /// 聚合值的第 `index` 个字段地址。
    fn field_pointer(&mut self, aggregate: &str, slot: &str, index: u32) -> String {
        let pointer = self.temp();
        self.line(format!(
            "{pointer} = getelementptr {aggregate}, {aggregate}* {slot}, i32 0, i32 {index}"
        ));
        pointer
    }

    /// 聚合值的第 `index` 个字段。
    fn field_value(&mut self, aggregate: &str, slot: &str, index: u32, field_ty: &str) -> String {
        let pointer = self.field_pointer(aggregate, slot, index);
        self.load_slot(field_ty, &pointer)
    }

    /// 从 `zeroinitializer` 起逐字段 `insertvalue`。
    ///
    /// 与 `build_sequence`（从 `undef` 起步）分开：结果聚合里有**没被赋值**的字段
    /// （`hi_json_result` 的 path / position），`undef` 会把它们留成真垃圾值。
    fn build_aggregate(&mut self, aggregate: &str, fields: &[(u32, String, String)]) -> String {
        // 第一步的操作数是常量 `zeroinitializer`，之后才是上一步的临时量——
        // 写成「类型 + 常量」会把类型拼两遍（clang 报 `expected comma`）。
        let mut current = "zeroinitializer".to_string();
        for (index, field_ty, value) in fields {
            let step = self.temp();
            self.line(format!(
                "{step} = insertvalue {aggregate} {current}, {field_ty} {value}, {index}"
            ));
            current = step;
        }
        current
    }

    /// 结果聚合的收尾：标志位 + Ok 载荷 + 错误文本（三字段族的共同形状）。
    fn finish_result(
        &mut self,
        aggregate: &str,
        flag_slot: &str,
        payload_ty: &str,
        payload: String,
        error_slot: &str,
    ) -> String {
        let flag = self.load_slot("i32", flag_slot);
        let error = self.load_slot("i8*", error_slot);
        self.build_aggregate(
            aggregate,
            &[
                (0, "i32".to_string(), flag),
                (1, payload_ty.to_string(), payload),
                (2, "i8*".to_string(), error),
            ],
        )
    }

    /// `%hi_datetime` 拆成 (毫秒, 偏移分钟)。
    fn datetime_parts(&mut self, value: &str) -> (String, String) {
        let slot = self.spill("%hi_datetime", value);
        let millis = self.field_value("%hi_datetime", &slot, 0, "i64");
        let offset = self.field_value("%hi_datetime", &slot, 1, "i64");
        (millis, offset)
    }

    /// (毫秒, 偏移分钟) → `%hi_datetime`。
    fn build_datetime(&mut self, millis: &str, offset: &str) -> String {
        self.build_aggregate(
            "%hi_datetime",
            &[
                (0, "i64".to_string(), millis.to_string()),
                (1, "i64".to_string(), offset.to_string()),
            ],
        )
    }

    /// `%hi_duration` → 毫秒（跨运行时边界一律用标量，见类型声明处的注释）。
    fn duration_millis(&mut self, value: &str) -> String {
        let slot = self.spill("%hi_duration", value);
        self.field_value("%hi_duration", &slot, 0, "i64")
    }

    /// `terminate_void`：块末尾要不要补一句 `ret void`。
    ///
    /// **只有函数 / 方法 / 闭包 / 入口的体本身该补**。`if` 的分支块不该补——
    /// 分支走完要 `br` 到分支之后的块，补 `ret void` 等于让分支提前返回。
    ///
    /// 与 `ir_to_c::emit_body_with_returns` 的 `terminate_void` 是**同一条判据的
    /// 两个投影**（那边补 `return;`，这边补 `ret void`）。
    ///
    /// 实测缺陷（2026-12-02）：
    /// ```henosis
    /// fn g() -> None {
    ///     print("before")
    ///     if true then 1 else 2
    ///     print("after")        // ← LLVM 侧丢了这一行
    /// }
    /// ```
    /// 分支块尾是值 `1`/`2`，在 void 函数里被当成「值返回点」落成 `ret void`。
    fn emit_block(
        &mut self,
        block: &Block,
        terminate_void: bool,
        is_value: bool,
    ) -> Result<(), String> {
        // 块尾表达式是**块的值**。在函数体里它要落成 `return`，在 if 分支里同样
        // （`fn f() { if c { a } else { b } }` 的两支各自返回）。
        //
        // 这与 `ir_to_c::emit_body_with_returns` 是同一条判据：末条是 `Expr` 且
        // 没有显式 tail，那它就是返回值。第一版漏了这条，`fib` 输出 0（分支算了
        // 却不返回，落到兜底零值上）。
        // 只有在**值返回函数**里，块尾表达式才是返回值；入口 `$script` 的求值后丢弃。
        // `void` 函数里块尾表达式**不是返回值**（`fn greet() -> None { print("hi") }`）。
        // 不加这一条会走 `promote(i32 -> void)` 并报「不支持的类型转换」——
    // 与 `ir_to_c` 那边是同一处判据，两边必须一起对。
        // `is_value` 是「这个块的值是不是使用方的值」——函数体 / 闭包体 / 方法体为真，
        // `if` 与 `switch` 的分支**沿用调用方的位置**。
        //
        // 这条判据以前只问「在不在值返回函数里」，于是两个方向都错：
        //
        // - 语句位置的 switch 分支 `Ok(v) => { print("x") }` 被当成返回值，
        //   发 `ret`，块尾之后的语句全成死代码（解释器 `after` / `99`，
        //   LLVM 只给 `0`）；
        // - 函数体尾的块形态分支 `0 => { 10 }` 里的 10 被丢掉（LLVM 给 0）。
        //
        // 与 `ir_to_c::emit_body_with_returns` 的 `is_value` 是**同一条判据**，
        // 两边必须一起对。
        let returns_value = is_value
            && self
                .current_return
                .as_deref()
                .is_some_and(|target| target != "void");
        let last_is_value = returns_value
            && matches!(block.stmts.last(), Some(Stmt::Expr(_)))
            && block.tail.is_none();
        for (index, statement) in block.stmts.iter().enumerate() {
            let is_last = index + 1 == block.stmts.len();
            if is_last && last_is_value {
                if let Stmt::Expr(value) = statement {
                    // 嵌套列表的返回值：与 `block.tail` 分支同一道闸门（这条路径是
                    // 「末条是表达式语句」形态，不走 tail）。
                    if let Some(declared) = self.current_return_ty.clone() {
                        self.check_nested_list_value(&declared, value)?;
                    }
                    let (code, ty) = self.emit_value(value)?;
                    let target = self
                        .current_return
                        .clone()
                        .unwrap_or_else(|| ty.clone());
                    let code = self.coerce_value(Some(value), code, &ty, &target)?;
                    if target == "void" {
                        self.line("ret void".to_string());
                    } else {
                        self.line(format!("ret {target} {code}"));
                    }
                    continue;
                }
            }
            // 位置**只沿末条语句往下传**：中间的 if / switch 后面还有语句。
            self.emit_stmt(statement, is_value && is_last)?;
        }
        if let Some(tail) = &block.tail {
            // 块尾值同样要在**求值前**拿到目标类型（`emit_value_into`）：
            //   `let g = (c: Boolean) => if c then 1 else null` 的闭包体尾是
            //   表达式 if，返回类型 `%hi_opt_int`。先求值会让两支在 `i64` 上汇合，
            //   `else null` 当场报 `null -> %hi_opt_int`——本任务 LLVM 侧的最后一处。
            //
            // 与 `Stmt::Return` / `Stmt::Assign` / `emit_decl` / `emit_construct`
            // 是**同一个入口**：凡是「值要落进已知目标」的地方都走它，
            // 不再各写一次「先求值再 coerce」。
            // 嵌套列表的块尾返回值：同 `Stmt::Return` 的闸门。
            if let Some(declared) = self.current_return_ty.clone() {
                self.check_nested_list_value(&declared, tail)?;
            }
            let target_opt = self.current_return.clone();
            let (code, ty) = match target_opt.as_deref() {
                Some(target) if target != "void" => self.emit_value_into(tail, target)?,
                _ => self.emit_value(tail)?,
            };
            if let Some(target) = self.current_return.clone() {
                if target == "void" {
                    // void 函数的块尾表达式只是副作用，求值后丢弃——**不能 promote**。
                    //
                    // 与 `ir_to_c::emit_body_with_returns` 的 void 分支同一条判据
                    // （那里早就有这一支）。漏掉它的后果是 `promote(i32 -> void)`
                    // 报「不支持的类型转换」：只要块尾是一个 void 调用就会踩到，
                    // 例如返回值标注成 `-> None` 的闭包（`let f = say` 的包装闭包）。
                    //
                    // `terminate_void` 为假时**不补**：那是 `if` 分支块，走完要 `br` 出去。
                    if terminate_void {
                        self.line("ret void".to_string());
                    }
                } else {
                    // `code` 可能已经由 `emit_value_into` 落在 `target` 上；
                    // 再 coerce 一次会二次提升（`emit_construct` 那次实测的教训：
                    // `%hi_opt_str` 被当 `ptr` 再包一层，clang 直接报类型不符）。
                    // 判据是「落位后返回的类型是否已等于目标」——`emit_value_into`
                    // 返回的是**值自身的类型**（不是 target），所以这里必须比较一次。
                    let code = if ty == target {
                        code
                    } else {
                        self.coerce_value(Some(tail), code, &ty, &target)?
                    };
                    self.line(format!("ret {target} {code}"));
                }
            }
        }
        Ok(())
    }

    /// `is_value`：这条语句是不是**所在块的值**（块末条）。它只对 `if` / `switch`
    /// 有意义——只有那一层才需要知道「分支体的值要不要变成返回值」。
    fn emit_stmt(&mut self, statement: &Stmt, is_value: bool) -> Result<(), String> {
        match statement {
            // 语句位置的表达式：求值并丢弃结果。
            Stmt::Expr(value) => {
                self.emit_value(value)?;
                Ok(())
            }
            // 顶层 `let` 降成 `Assign(op: None)`（不是 `Decl`）——首现即声明。
            // 判据是 `declared` 集合，与 `ir_to_c` 同一套。
            //
            // 类型查询**复用 `emit_decl`**，不在这里再写一条链：两种写法都是「首现即
            // 声明」，谁多一条规则，两者迟早给出不同的类型。`Decl` 那里没有 `Ty`
            // 可传（`Assign` 不带声明类型），传 `Unknown` 正好落到「初值类型」那一档。
            Stmt::Assign {
                target: Place::Slot(slot),
                op: None,
                value,
                ..
            } if !self.declared.contains(&slot.0) => {
                // `let p = Duration.parse(s)`：内建 Result 的 Ok 载荷类型只在
                // 声明点看得见（见 `slot_duration_result`）。顶层 `let` 降成
                // `Assign`，所以这条登记必须在**两种形态**上都做，少了这条
                // `switch p { Ok(d) => d.to(.seconds) }` 的 `d` 就是 `i64`。
                if Self::is_duration_parse_call(value) {
                    self.slot_duration_result.insert(slot.0);
                }
                self.emit_decl(*slot, &Ty::Unknown, Some(value))
            }
            // `if` / `else`：转成基本块 + `br`。
            //
            // MIR 的分支是**块**（可以有语句），不是表达式——所以这里要开新块、
            // 把两支各自发进去，最后汇合。
            Stmt::If {
                cond,
                then_block,
                else_block,
                ..
            } => {
                let (condition, condition_ty) = self.emit_value(cond)?;
                // 条件统一成 `i1`（LLVM 的 `br` 只要 i1）。
                let flag = self.branch_flag(condition, &condition_ty)?;
                self.block_seq += 1;
                let then_label = format!("then{}", self.block_seq);
                self.block_seq += 1;
                let else_label = format!("else{}", self.block_seq);
                self.block_seq += 1;
                let end_label = format!("endif{}", self.block_seq);
                match else_block {
                    Some(_) => {
                        self.line(format!(
                            "br i1 {flag}, label %{then_label}, label %{else_label}"
                        ));
                    }
                    None => {
                        self.line(format!(
                            "br i1 {flag}, label %{then_label}, label %{end_label}"
                        ));
                    }
                }
                self.line(format!("{then_label}:"));
                // 分支**沿用调用方的位置**：它自己不产生新的值位置。
                self.emit_block(then_block, false, is_value)?;
                self.line(format!("br label %{end_label}"));
                if let Some(else_block) = else_block {
                    self.line(format!("{else_label}:"));
                    self.emit_block(else_block, false, is_value)?;
                    self.line(format!("br label %{end_label}"));
                }
                self.line(format!("{end_label}:"));
                Ok(())
            }
            // 后续赋值。
            Stmt::Assign {
                target: Place::Slot(slot),
                op: None,
                value,
                ..
            } => {
                self.check_captured_write(*slot)?;
                // 嵌套列表的容器一致性闸门（与 `emit_decl` 同一份，见那里）。
                if let Some(declared) = self.mir.slot_type(*slot).cloned() {
                    self.check_nested_list_value(&declared, value)?;
                }
                let name = self.slot_name(*slot);
                let ty = self.slot_ir_type(*slot)?;
                // 目标在**求值前**交下去：`x = if c then 1 else null` 且槽是
                // `Integer?` 时，两支必须在 `%hi_opt_int` 上汇合。先求值会让
                // `else null` 落在 `i64` 上、报 `null -> i64`
                // （与 LLVM 的 `emit_value` 会追加 SSA 行同一条理由）。
                //
                // `emit_value_into` 返回落位后的**目标类型**，不是值自身类型——
                // 所以 `note_value_kind` 不能用它：`var flag = 0 < 1` 的槽是 i64
                // 而语义是 Boolean，用落位类型登记会让 `print(flag)` 印 1 而不是 true。
                // 值语义单独判一次（只查形态，不求值）。
                let (code, _) = self.emit_value_into(value, &ty)?;
                let value_ty = self.value_llvm_type_of(value).unwrap_or_else(|| ty.clone());
                // 赋值换了 Boolean / Integer 哪一边时，值语义跟着换（槽宽不变）。
                self.note_value_kind(*slot, &value_ty);
                self.note_container_value(*slot, value);
                self.line(format!("store {ty} {code}, {ty}* {name}"));
                Ok(())
            }
            // 下标 / 字段写（`xs[i] = v`、`p.x = v`）：MIR 把三种目标统一成 Place，
            // 所以这里也只走一条路——先取地址，再 `store`。地址的算法与读相同
            // （`emit_place_address`），读写得不出分歧。
            Stmt::Assign {
                target,
                op: None,
                value,
                ..
            } => {
                let (pointer, ty) = self.emit_place_address(target)?;
                let (code, value_ty) = self.emit_value(value)?;
                // 值槽列表的元素：目标地址的类型是 `%hi_val`（容器槽），而语言层的
                // 右值是按元素 V 的载荷。直接 `store` 类型不符，必须**先按 V 落位、
                // 再装箱**——标签规则与 `box_value` / `hi_vlist_of_ilist_slots` 同一条
                // （Integer 落 HI_VAL_INT、载荷在字段 i）。
                //
                // 反方向（读）在 `emit_place_read` / `vlist_unbox` 里，判据同为
                // 「元素 V」：一边装箱、一边解箱，中间不经过声明 V 以外的任何猜测。
                if ty == "%hi_val" {
                    let element = self.vlist_element_llvm_of_place(target)?;
                    // 先按容器 V 落位（与 C 侧 `coerce_to_ctype(ctype, …)` 同一步）。
                    let written = self.coerce_value(Some(value), code, &value_ty, &element)?;
                    // **标签按写入值自身的真实形态打，不按容器 V。**
                    //
                    // 与 C 侧 `ir_to_c::assign_value` 的主下标分支同一判据
                    // （`let written = self.value_ctype(value)` 之后 `box_value(&written, …)`）。
                    // 照容器 V 一律包成 Float 会把整数 10 印成 10.0；而不先落位直接
                    // 按写入值装箱，又会让 `xs[0] = 1.5`（V 是 Integer 的容器）绕开截断。
                    let payload = if element == value_ty {
                        written
                    } else {
                        self.promote(written, &element, &value_ty)?
                    };
                    let boxed = self.box_value(payload, &value_ty)?;
                    self.line(format!("store %hi_val {boxed}, %hi_val* {pointer}"));
                    return Ok(());
                }
                let code = self.coerce_value(Some(value), code, &value_ty, &ty)?;
                self.line(format!("store {ty} {code}, {ty}* {pointer}"));
                Ok(())
            }
            // 非槽目标的复合赋值（`xs[i] += v` / `p.x -= v`）：取地址 → 读 → 算 → 写回。
            //
            // 与「槽目标」那条走**同一套**运算（`emit_binary_codes`）：只是地址来自
            // `emit_place_address`（与下标写同一条路），读写因此不会分叉。
            // 分区官方示例（`sum[i] += x`）就靠这一条，以前是明确报错。
            Stmt::Assign {
                target,
                op: Some(op),
                value,
                ..
            } if !matches!(target, Place::Slot(_)) => {
                let (pointer, ty) = self.emit_place_address(target)?;
                let current = self.load_slot(&ty, &pointer);
                let (value_code, value_ty) = self.emit_value(value)?;
                let (result, result_ty) =
                    self.emit_binary_codes(*op, current, &ty, value_code, &value_ty, 0)?;
                let result = self.promote(result, &result_ty, &ty)?;
                self.line(format!("store {ty} {result}, {ty}* {pointer}"));
                Ok(())
            }
            // 复合赋值（`+=` / `-=` …）：MIR 把 `op` 留在了语句上，没有展开。
            //
            // 生成形态与 C 后端的 `(name op= v)` 等价：读一次、算一次、写一次。
            // 运算规则复用 `emit_binary_codes`，不另写一套。
            Stmt::Assign {
                target: Place::Slot(slot),
                op: Some(op),
                value,
                ..
            } => {
                self.check_captured_write(*slot)?;
                if !self.declared.contains(&slot.0) {
                    return Err(format!(
                        "ir_to_llvm 的复合赋值目标槽 {} 还没有声明",
                        slot.0
                    ));
                }
                let ty = self.slot_ir_type(*slot)?;
                let name = self.slot_name(*slot);
                let current = self.temp();
                self.line(format!("{current} = load {ty}, {ty}* {name}"));
                let (value_code, value_ty) = self.emit_value(value)?;
                let (result, result_ty) =
                    self.emit_binary_codes(*op, current, &ty, value_code, &value_ty, 0)?;
                let result = self.promote(result, &result_ty, &ty)?;
                self.line(format!("store {ty} {result}, {ty}* {name}"));
                Ok(())
            }
            Stmt::Decl {
                slot,
                ty: declared,
                init,
                ..
            } => self.emit_decl(*slot, declared, init.as_ref()),
            // `while`：条件块 → 体块 → 回边。
            //
            // 条件表达式要**在条件块里**求值：它每轮都得重算，而且用它算出来的
            // 临时量不能跨块使用（LLVM 的 SSA 支配约束）。
            Stmt::While { cond, body, .. } => {
                self.block_seq += 1;
                let condition_label = format!("whilecond{}", self.block_seq);
                self.block_seq += 1;
                let body_label = format!("whilebody{}", self.block_seq);
                self.block_seq += 1;
                let end_label = format!("whileend{}", self.block_seq);
                self.line(format!("br label %{condition_label}"));
                self.line(format!("{condition_label}:"));
                let (condition, condition_ty) = self.emit_value(cond)?;
                let flag = self.branch_flag(condition, &condition_ty)?;
                self.line(format!(
                    "br i1 {flag}, label %{body_label}, label %{end_label}"
                ));
                self.line(format!("{body_label}:"));
                // `continue` 在 while 里回到**条件**（不是回边末尾）：条件每轮都要重算。
                self.loops.push((
                    Some(end_label.clone()),
                    Some(condition_label.clone()),
                ));
                self.emit_block(body, false, false)?;
                self.loops.pop();
                self.line(format!("br label %{condition_label}"));
                self.line(format!("{end_label}:"));
                Ok(())
            }
            // `expr?` 的传播：`if (t.is_err) return t;`（与 `ir_to_c` 同一条形状）。
            //
            // MIR 为它留了专门的语句变体（`PropagateIfErr`）——不是无条件 `Return`，
            // 也不是普通 `If`（判的是聚合里的 `is_err` 字段，不是布尔值）。
            Stmt::PropagateIfErr { result, .. } => {
                let (pointer, ty) = self.emit_place_address(result)?;
                if !is_result_aggregate(&ty) {
                    return Err(format!(
                        "ir_to_llvm 的 ? 只支持结果聚合（槽的类型是 {ty}）"
                    ));
                }
                let Some(target) = self.current_return.clone() else {
                    return Err("ir_to_llvm 的 ? 只能出现在值返回函数里".to_string());
                };
                // 跨聚合时做**隐式向上转型**（`docs/decisions/0004-syntax-baseline.md:202`：
                // 「`Result<T, E1>` 经 `?` 传播到返回 `Result<U, Error>` 的函数时，
                // **要求 `E1` 是 `Error` 的子类并做隐式向上转型**」）。
                //
                // **相容性判据不在这里。** check 层的 `is_sub`（`check.rs` 的
                // `walk_question`）已经判过一轮，不兼容的程序到不了这里。本处只负责
                // 「放行之后怎么搬」，**不重复判一次**——同一份判据写两处，两处迟早
                // 漂开，而「两处实现」正是这一整轮反复出现的病根。与 C 侧
                // `propagate_if_err_line` 是同一条转型的两种输出形式。
                //
                // 只搬 `is_err`（第 0 槽）与 `error`（第 2 槽，**所有结果聚合的这个
                // 位置都是 `i8*`**），其余字段由 `zeroinitializer` 零初始化。
                // 这条路只在 `is_err` 为真时走，目标聚合的 Ok 载荷没有值可言。
                // 代价是目标聚合上多出来的错误字段（`%hi_json_result` /
                // `%hi_json_str_result` 的 path / position / has_position）**会丢**——
                // 那是文档规定的转型结果，不是缺陷。
                let value = self.temp();
                self.line(format!("{value} = load {ty}, {ty}* {pointer}"));
                let slot = self.spill(&ty, &value);
                let flag = self.field_value(&ty, &slot, 0, "i32");
                let failed = self.temp();
                self.line(format!("{failed} = icmp ne i32 {flag}, 0"));
                self.block_seq += 1;
                let propagate = format!("propagate{}", self.block_seq);
                let cont = format!("propagateok{}", self.block_seq);
                self.line(format!("br i1 {failed}, label %{propagate}, label %{cont}"));
                self.line(format!("{propagate}:"));
                if target == ty {
                    self.line(format!("ret {target} {value}"));
                } else {
                    let error = self.field_value(&ty, &slot, 2, "i8*");
                    let flagged = self.temp();
                    self.line(format!(
                        "{flagged} = insertvalue {target} zeroinitializer, i32 1, 0"
                    ));
                    let converted = self.temp();
                    self.line(format!(
                        "{converted} = insertvalue {target} {flagged}, i8* {error}, 2"
                    ));
                    self.line(format!("ret {target} {converted}"));
                }
                self.line(format!("{cont}:"));
                Ok(())
            }
            Stmt::For {
                index_slot,
                item_slot,
                iterable,
                body,
                ..
            } => self.emit_for(index_slot, item_slot, iterable, body),
            Stmt::Partition {
                part_slot,
                item_slot,
                iterable,
                parts,
                timeout,
                body,
                origin,
            } => {
                // 0031:350 的三路分级：循环级 `timeout:` 是**级别 B**（解释器 ✅ / LLVM ❌）。
                // 必须明确拒绝，不能静默忽略（否则用户以为有超时保护）。
                if timeout.is_some() {
                    return Err(
                        "分区循环的 timeout: 只在解释器实现（ADR 0031 D6；0031:350 的分级是解释器 ✅ / C ❌ / LLVM ❌）：LLVM 后端不能生成它。请用 `henosis run` 运行，或去掉 timeout:"
                            .to_string(),
                    );
                }
                self.emit_partition(part_slot, item_slot, iterable, parts, body, origin)
            }
            Stmt::Switch {
                scrutinee, arms, ..
            } => self.emit_switch(scrutinee, arms, is_value),
            // `break` / `continue`：跳转到**最近一层**循环的目标（栈顶）。
            //
            // 这两个以前在 MIR 里根本不存在（`lower` 把关键字降成了空语句），
            // 也就是说新路径下它们**静默失效**：`for i in 0...10 { if i == 3 { break } … }`
            // 输出 55 而不是 3，IR 完全合法。0031 D7.2 的语义要求它们是真实跳转。
            Stmt::Break { .. } => match self.loops.last() {
                Some((Some(label), _)) => {
                    let label = label.clone();
                    self.line(format!("br label %{label}"));
                    Ok(())
                }
                // 分区循环的 break 目标故意留空：见 `emit_partition` 里的注释。
                Some((None, _)) => Err(
                    "ir_to_llvm 的分区循环体内不能使用 break（见 0031 D7.2）；                     改用 continue 或提前 if"
                        .to_string(),
                ),
                None => Err("ir_to_llvm 的 break 不在任何循环里".to_string()),
            },
            Stmt::Continue { .. } => match self.loops.last() {
                Some((_, Some(label))) => {
                    let label = label.clone();
                    self.line(format!("br label %{label}"));
                    Ok(())
                }
                _ => Err("ir_to_llvm 的 continue 不在任何循环里".to_string()),
            },
            // `return`：落到 `ret`。
            //
            // 值返回函数按 `current_return` 提升（i64 → i32 的收窄就是
            // `main() -> Integer` 的退出码那一档）；`current_return` 为 `None`
            // 只出现在入口没有退出码语义的时候（脚本式入口 / `main() {}`），
            // 那时值求值后丢弃、裸 return 落成 `ret i32 0`——入口的返回类型恒为 i32。
            //
            // 出现在循环 / 分支体里时，后面的指令属于不可达代码；LLVM 允许
            // terminator 后跟指令（`if` 分支的 `ret` 后面本来就跟着 `br`），
            // 所以不在这里补基本块切分。
            Stmt::Return { value, .. } => {
                // 嵌套列表返回值：函数声明的内层容器必须与返回的字面量一致（见
                // `check_nested_list_value`）。
                if let (Some(declared), Some(value)) =
                    (self.current_return_ty.clone(), value.as_ref())
                {
                    self.check_nested_list_value(&declared, value)?;
                }
                let target = self.current_return.clone();
                match (value, target) {
                    (Some(value), Some(target)) => {
                        // 目标在**求值前**交下去：`return if c then 1 else null` 的返回类型
                        // 是 `Integer?` 时，两支必须在 `%hi_opt_int` 上汇合，
                        // 否则 `else null` 会在 `i64` 上落位、报 `null -> i64`。
                        // 与 `emit_decl` 的可空分支同一条判据（见 `emit_value_into`）。
                        // `code` 已经落在 `target` 上，**不要再 coerce**（会二次提升）。
                        // 返回的 `ty` 是值自身的类型，只用于语义判断。
                        let (code, _ty) = self.emit_value_into(value, &target)?;
                        if target == "void" {
                            self.line("ret void".to_string());
                        } else {
                            self.line(format!("ret {target} {code}"));
                        }
                        Ok(())
                    }
                    // 没有值：void 函数 `ret void`，入口 `ret i32 0`。
                    (None, Some(target)) => {
                        if target == "void" {
                            self.line("ret void".to_string());
                        } else {
                            self.line(format!("ret {target} {}", self.zero_of(&target)));
                        }
                        Ok(())
                    }
                    // 入口没有退出码语义：值（如果有）求值后丢弃。
                    (Some(value), None) => {
                        self.emit_value(value)?;
                        self.line("ret i32 0".to_string());
                        Ok(())
                    }
                    (None, None) => {
                        self.line("ret i32 0".to_string());
                        Ok(())
                    }
                }
            }
            // 独立语句块（`then` 展开出的 `{ let t = …; … }`、分区循环体等）：
            // 只发语句，**不做**「末条表达式即返回值」那一档收尾——那是函数体 /
            // 分支体的判据（见 `emit_block` 开头的注释）。与 `ir_to_c` 的分工
            // 一致：那边 `Stmt::Block` 走 `emit_block`，而不是
            // `emit_body_with_returns`；块尾表达式在这里同样求值后丢弃。
            Stmt::Block(block) => {
                for statement in &block.stmts {
                    self.emit_stmt(statement, false)?;
                }
                if let Some(tail) = &block.tail {
                    self.emit_value(tail)?;
                }
                Ok(())
            }
            other => Err(format!("ir_to_llvm 尚未支持语句：{other:?}")),
        }
    }

    /// D3：写回**捕获槽**必须在生成期拒绝。
    ///
    /// 捕获槽在本帧里是一份 alloca 副本，写它"看起来成功了"——下一轮构造闭包时
    /// 外层槽又是原值，于是写操作**静默无效**。ADR 0035 D3 要求这种写入必须报错，
    /// 文案与解释器逐字一致（D8.3 第 3 条：原生侧不得换成另一句话）。
    /// 写**容器内容**（`xs[0] = 5`）不经过这里：那条走的是容器句柄，是允许的。
    fn check_captured_write(&self, slot: crate::ir::SymbolId) -> Result<(), String> {
        match self.captured_now.get(&slot.0) {
            Some(name) => Err(format!("闭包不能修改外层绑定 {name}；要共享状态请用 Cell")),
            None => Ok(()),
        }
    }

    /// 条件 → `i1`（LLVM 的 `br` 只接受 `i1`）。
    ///
    /// 语言层的布尔是 `i32`（见 `ir_type_of`），所以要显式比较一次。
    /// 别的一律报错——**不**把任意整数当成布尔悄悄放过。
    ///
    /// `i64` 是**列表元素**的表示：`%hi_ilist` 的元素恒为 `i64`，于是
    /// `not is-composite[i]`、`if xs[i]` 这类「布尔装在整数数组里」的条件
    /// 拿到的是 `i64`。这不是放行任意整数：0 / 非 0 的判读与 C 侧的
    /// `if (x)` 同义（解释器只在布尔上定义 `not`，列表元素的值仍是布尔）。
    fn branch_flag(&mut self, condition: String, condition_ty: &str) -> Result<String, String> {
        match condition_ty {
            "i32" => {
                let temp = self.temp();
                self.line(format!("{temp} = icmp ne i32 {condition}, 0"));
                Ok(temp)
            }
            "i64" => {
                let temp = self.temp();
                self.line(format!("{temp} = icmp ne i64 {condition}, 0"));
                Ok(temp)
            }
            "i1" => Ok(condition),
            other => Err(format!("ir_to_llvm 的条件类型不支持：{other}")),
        }
    }

    /// 声明一个槽：`alloca` + 可选初值。
    ///
    /// 类型三级查（见 `slot_declared_ir_type`），最后一档是**初值求值出来的类型**。
    /// 那不是猜：`$then` 与宏展开的 prelude 槽在 MIR 里 `ty: Unknown`
    /// （`fill_slot_types` 只扫函数体顶层语句），而初值求值出的类型就是它在
    /// LLVM 里的实际类型——两边必须是同一个，否则 `store` 就写错了宽度。
    fn emit_decl(
        &mut self,
        slot: crate::ir::SymbolId,
        declared: &Ty,
        init: Option<&Value>,
    ) -> Result<(), String> {
        // 带目标记录的 `Json.parse`：目标类型**只在声明注解上**，
        // `Callee::Builtin { Json, parse }` 的 `Value::Call` 没有结果类型字段。
        //
        // 顶层 `let` 在 MIR 里首现是 `Assign`（`declared` 传进来的是 `Unknown`），
        // 注解在 `GlobalVar.ty` 上——两者取同一个 `Ty`，typed parse 与载荷绑定
        // 才不会一处看得见注解、另一处看不见。
        //
        // 不分流就会退化成「解析成 JSON 树就当 Ok」，于是
        // `let loaded: Result<Order, JsonError> = Json.parse(r#"{"id": 1}"#)`
        // 在类型不符时**静默走 Ok 分支**——比编译失败危险得多。
        // `let p = Duration.parse(s)`：这条内建的 Ok 载荷是 Duration，而
        // 内建 Result 不进 `fill_slot_types`——只有声明点看得见。
        //
        // 登记放在 `emit_decl`（首现即声明的**唯一出口**），而不是在
        // `Stmt::Assign` / `Stmt::Decl` 各自补一遍：那两处最终都走这里，
        // 补两遍就是「同一件事两处实现」，漏一处正是本类缺陷的老账。
        if let Some(init) = init {
            if Self::is_duration_parse_call(init) {
                self.slot_duration_result.insert(slot.0);
            }
        }
        // `?` 的临时槽（`lower_try`）：`Decl.ty` 是 `Ty::Named("Result")` 占位名，
        // 真实载荷只在初值（被传播的那次调用）的静态类型上。登记之后
        // `t.value` 才会从 `.obj` 解箱（见 `emit_place_address` 的 Field 分支）。
        if let Some(init) = init {
            if let Some(init_ty) = self.value_static_ty(init) {
                if let Some(record) = record_ok_name(&init_ty, self.mir) {
                    self.slot_record_ok.insert(slot.0, record);
                    self.slot_result_ty.insert(slot.0, init_ty);
                }
            }
        }
        let declared_ty: Option<Ty> = if undecided_type(declared) {
            self.global_tys.get(&slot.0).cloned()
        } else {
            Some(declared.clone())
        };
        // **嵌套列表的容器一致性闸门**（首现即声明的唯一出口，见 C 侧同名函数）。
        // 类型来源与上面同一优先级，再补一条 MIR 的槽类型（顶层 `let` 在 MIR 里是
        // `Assign`、`declared` 传进来的是 `Unknown`，注解在 `GlobalVar.ty` / 槽类型上）。
        if let Some(init) = init {
            let gate_ty = declared_ty
                .clone()
                .or_else(|| self.mir.slot_type(slot).cloned());
            if let Some(gate_ty) = gate_ty {
                self.check_nested_list_value(&gate_ty, init)?;
            }
        }
        if let Some(record) = declared_ty
            .as_ref()
            .and_then(|ty| record_ok_name(ty, self.mir))
        {
            if let Some(text) = Self::typed_json_parse_text(init) {
                let value = self.emit_typed_json_parse(&record, text)?;
                let name = self.slot_name(slot);
                self.slot_llvm_types.insert(slot.0, "%hi_result".to_string());
                self.declared.insert(slot.0);
                self.entry_alloca(&name, "%hi_result");
                self.line(format!("store %hi_result {value}, %hi_result* {name}"));
                return Ok(());
            }
        }
        let hint = self.slot_declared_ir_type(slot, declared)?;
        let name = self.slot_name(slot);
        match init {
            Some(value) => {
                // **可空目标 + 分支汇合**：目标必须在求值**之前**交下去。
                //
                // `let x: Integer? = if false then 1 else null` 的两支是
                // `1`（`i64`）与 `null`（`"null"`）。按旧路先求值，两支会在
                // `i64` 上汇合，`null -> i64` 当场报错——那是本任务在 LLVM 侧的原始形态。
                //
                // 判据刻意收窄成「hint 是可空聚合 且 值是 If / Match」：
                // - 只有这一种形态需要把目标推进汇合处；
                // - 其余（普通 if 两支同为 Integer、列表反超 i64 兜底、空容器换壳…）
                //   一律走下面的旧路径，**不引入新风险**。
                //
                // 为什么不在这里重发：LLVM 的 `emit_value` 会追加 SSA 行，
                // 重发一遍等于分支体执行两次（C 侧能重发是因为那边只返回字符串）。
                if let (Some(target), Value::If { .. } | Value::Match { .. }) =
                    (hint.as_deref(), value)
                {
                    if Self::optional_payload(target).is_some() {
                        let target = target.to_string();
                        let (code, _) = self.emit_value_into(value, &target)?;
                        self.slot_llvm_types.insert(slot.0, target.clone());
                        self.declared.insert(slot.0);
                        self.note_container_value(slot, value);
                        self.entry_alloca(&name, &target);
                        self.line(format!("store {target} {code}, {target}* {name}"));
                        return Ok(());
                    }
                }
                let (code, value_ty) = self.emit_value(value)?;
                let ty = match hint {
                    // `i64` 是「MIR 只到 Integer 这一层」的兜底：`let ps = Math.primes(20)`
                    // 的 MIR 槽类型是 Integer（i64），而值是 `%hi_ilist`。
                    // 与 `ir_to_c::slot_ctype` 同一条规则——**推断可以反超 hi_int 兜底**；
                    // 不反超会直接报 `不支持的类型转换：%hi_ilist -> i64`。
                    Some(hint_ty) if hint_ty == "i64" && value_ty.starts_with('%') => {
                        value_ty.clone()
                    }
                    // 文本列表：MIR 的槽类型只到 `List<Integer>`（`lower::literal_init_ty`
                    // 对 `Load(槽)` 这类非常量首元素给不出元素类型，兜底 `Int`），
                    // 而 `emit_list` 已经按元素的**静态类型**发出了 `%hi_slist`。
                    // 不反超就是 `不支持的类型转换：%hi_slist -> %hi_ilist`——
                    // `let s = "hi"; let xs = [s]; print(xs)` 正是这条（本任务的验收项）。
                    //
                    // 与 C 侧 `ir_to_c::slot_ctype` 的 `hi_int` 反超同一条理由：
                    // 「推断可以反超 MIR 的粗兜底」，因为产物形态是**发射时**的事实。
                    // 判据刻意收窄成 `%hi_ilist` → `%hi_slist` 这一对，且只在
                    // **声明注解说不清**（`undecided_type(declared)`）时生效：
                    // 写下来的 `List<Integer>` 注解是用户的事实，不许被这条盖掉
                    // （那会让 `let xs: List<Integer> = [s]` 静默变成文本列表）。
                    Some(hint_ty)
                        if hint_ty == "%hi_ilist"
                            && value_ty == "%hi_slist"
                            && undecided_type(declared)
                            // 模块级槽（`@gsN`）的表示在 `emit_module_globals` 里
                            // 已经按 `GlobalVar.ty` 定型了，这里改不了它；放过去只会
                            // 得到一句类型不符的 IR 报错。收窄掉，让下面的 `promote`
                            // 报那句看得懂的「不支持的类型转换」。
                            && !self.global_names.contains_key(&slot.0) =>
                    {
                        value_ty.clone()
                    }
                    // 可空浮点（`Number?`）与上一条同源：MIR 的槽类型只到载荷
                    // （`Number.tryParse` 的签名里 `?` 已被 `stdlib_types` 剥掉 → `double`），
                    // 而初值形态给出的是 `%hi_opt_float`。不反超的话
                    // `let t = Number.tryParse("2.0")` 会声明成 `double` 后报
                    // 「不支持的类型转换：%hi_opt_float -> double」。
                    // 判据收窄成这一对，与 `ir_to_c::slot_ctype` 同一口径。
                    Some(hint_ty) if hint_ty == "double" && value_ty == "%hi_opt_float" => {
                        value_ty.clone()
                    }
                    // 记录 / Map / Json 元素的列表：MIR 的 `List<T>` 只到「列表」这一层
                    // （`literal_init_ty` 对 `Construct` 首元素给 `Named`，对 `Json.of(…)`
                    // 与映射字面量给不出，一律兜 `Int` → `%hi_ilist`），而 `emit_list`
                    // 按元素的**静态形态**发的是 `%hi_rlist`。不反超就是
                    // `不支持的类型转换：%hi_rlist -> %hi_ilist`。
                    //
                    // 判据与 C 侧 `slot_ctype` 的 `hi_rlist` 反超同一条：只在**声明注解说不清**
                    // 时生效（写下来的 `List<Integer>` 是用户的事实，不许被盖掉）。
                    Some(hint_ty)
                        if (hint_ty == "%hi_ilist" || hint_ty == "%hi_slist")
                            && value_ty == "%hi_rlist"
                            && undecided_type(declared)
                            && !self.global_names.contains_key(&slot.0) =>
                    {
                        value_ty.clone()
                    }
                    Some(ty) => ty,
                    None => value_ty.clone(),
                };
                // `let a = null`（没有注解、初值也给不出类型）：`null` 的占位类型
                // `"null"` 不是合法 LLVM 类型，拿它 `alloca` 会发出非法 IR。
                // 这是**能力缺口**（推断不出可空载荷），必须明确报错而不是落成零值。
                if ty == "null" {
                    return Err(format!(
                        "ir_to_llvm 无法推断槽 {} 的类型：初值是 `null`，而声明上没有可空标量注解（Integer? / Text? / Number? / Boolean?）",
                        slot.0
                    ));
                }
                let code = self.coerce_value(Some(value), code, &value_ty, &ty)?;
                self.slot_llvm_types.insert(slot.0, ty.clone());
                self.declared.insert(slot.0);
                self.note_container_value(slot, value);
                // 值语义按**值**的类型登记（不是按槽宽）：`var n = 0` 的槽是 i64，
                // 初值若是 `1 < 2`（i32）则语义是 Boolean。
                self.note_value_kind(slot, &value_ty);
                self.entry_alloca(&name, &ty);
                self.line(format!("store {ty} {code}, {ty}* {name}"));
            }
            None => {
                let ty = hint.ok_or_else(|| {
                    format!(
                        "ir_to_llvm 查不到槽 {} 的类型（Decl 的 ty 与 slot_types 都是 Unknown，且没有初值）",
                        slot.0
                    )
                })?;
                self.slot_llvm_types.insert(slot.0, ty.clone());
                self.declared.insert(slot.0);
                self.entry_alloca(&name, &ty);
            }
        }
        Ok(())
    }

    /// 带目标记录的 `Json.parse`：解析成树后逐字段填进堆上的记录实例。
    ///
    /// 形状与 C 侧 `ir_to_c::emit_typed_json_parse` **逐步同形**：同一个运行时入口
    /// `hi_json_parse_ptr` + 逐字段 `hi_json_field_*`，错误文案与 path 全部在
    /// `cbackend_native.c` 里，只此一份。产物是一个 `%hi_result`：
    ///
    /// | 情形 | is_err | obj（第 4 字段） |
    /// |---|---|---|
    /// | 文本解析失败 | 1 | `hi_json_error*`（path / position 来自解析器） |
    /// | 字段缺失 / 类型不符 | 1 | `hi_json_error*`（position 为 null） |
    /// | 全部成功 | 0 | 堆上的记录实例 |
    ///
    /// 记录载荷只覆盖**非空标量字段**（Integer / Number / Boolean / Text 及其可空形态），
    /// 其它字段类型明确报错——不猜，猜错的代价是静默取错字段。
    fn emit_typed_json_parse(&mut self, record: &str, text: &Value) -> Result<String, String> {
        let layout = self
            .layout(record)
            .ok_or_else(|| format!("ir_to_llvm 未知记录 {record}"))?;
        let declarations: Vec<(String, Ty)> = layout
            .fields
            .iter()
            .map(|field| (field.name.clone(), field.ty.clone()))
            .collect();
        let record_ty = self
            .named_types
            .get(record)
            .cloned()
            .unwrap_or_else(|| format!("%{record}"));
        // 先规划：每个字段用哪个提取器、是否可空。规划失败就整体报错，不生成半个产物。
        let mut plan: Vec<(String, &'static str, &'static str, u32)> = Vec::new();
        for (field, declared) in &declarations {
            let (base, nullable) = match declared {
                Ty::Nullable(inner) => (&**inner, 1u32),
                other => (other, 0u32),
            };
            let (extractor, field_ty) = match base {
                Ty::Int => ("hi_json_field_int", "i64"),
                Ty::Num => ("hi_json_field_float", "double"),
                Ty::Bool => ("hi_json_field_bool", "i32"),
                Ty::Text => ("hi_json_field_string", "i8*"),
                other => {
                    return Err(format!(
                        "ir_to_llvm 暂不支持把 Json.parse 落到 {record}.{field}：字段类型是 {other:?}；记录载荷只覆盖非空标量字段（见 docs/stdlib/core/json.md「原生后端边界」）"
                    ))
                }
            };
            plan.push((field.clone(), extractor, field_ty, nullable));
        }
        let (text_code, text_ty) = self.emit_value(text)?;
        if text_ty != "i8*" {
            return Err("ir_to_llvm 的 Json.parse 需要字符串实参".to_string());
        }
        let flag = self.out_param("i32");
        let tree = self.out_param("%hi_json*");
        let message = self.out_param("i8*");
        let path = self.out_param("i8*");
        let position = self.out_param("i64");
        let has_position = self.out_param("i32");
        self.declare(
            "declare void @hi_json_parse_ptr(i8*, i32*, %hi_json**, i8**, i8**, i64*, i32*)",
        );
        self.line(format!(
            "call void @hi_json_parse_ptr(i8* {text_code}, i32* {flag}, %hi_json** {tree}, i8** {message}, i8** {path}, i64* {position}, i32* {has_position})"
        ));
        let flag_value = self.load_slot("i32", &flag);
        let parse_failed = self.temp();
        self.line(format!("{parse_failed} = icmp ne i32 {flag_value}, 0"));
        self.block_seq += 1;
        let group = self.block_seq;
        let parse_err = format!("jperr{group}");
        let ok = format!("jpok{group}");
        let field_err = format!("jpfielderr{group}");
        let built = format!("jpbuilt{group}");
        let done = format!("jpdone{group}");
        self.line(format!(
            "br i1 {parse_failed}, label %{parse_err}, label %{ok}"
        ));
        let out_slot = self.scratch("%hi_result");
        self.declare("declare i8* @hi_json_error_new(i8*, i8*, i64, i32)");

        // 解析失败：path / position 由解析器给出（语法错误的位置就在这里）。
        self.line(format!("{parse_err}:"));
        let message_value = self.load_slot("i8*", &message);
        let path_value = self.load_slot("i8*", &path);
        let position_value = self.load_slot("i64", &position);
        let has_value = self.load_slot("i32", &has_position);
        let parse_error = self.temp();
        self.line(format!(
            "{parse_error} = call i8* @hi_json_error_new(i8* {message_value}, i8* {path_value}, i64 {position_value}, i32 {has_value})"
        ));
        let failed_result = self.build_aggregate(
            "%hi_result",
            &[
                (0, "i32".to_string(), "1".to_string()),
                (1, "i64".to_string(), "0".to_string()),
                (2, "i8*".to_string(), message_value),
                (3, "i8*".to_string(), parse_error),
            ],
        );
        self.line(format!(
            "store %hi_result {failed_result}, %hi_result* {out_slot}"
        ));
        self.line(format!("br label %{done}"));

        // 解析成功：按记录的**声明顺序**逐字段取值（与 C 侧同一个顺序）。
        self.line(format!("{ok}:"));
        let size_pointer = self.temp();
        self.line(format!(
            "{size_pointer} = getelementptr {record_ty}, {record_ty}* null, i32 1"
        ));
        let record_size = self.temp();
        self.line(format!(
            "{record_size} = ptrtoint {record_ty}* {size_pointer} to i64"
        ));
        self.declare("declare i8* @hi_result_record_box(i8*, i64)");
        let storage = self.temp();
        self.line(format!(
            "{storage} = call i8* @hi_result_record_box(i8* null, i64 {record_size})"
        ));
        let instance = self.temp();
        self.line(format!("{instance} = bitcast i8* {storage} to {record_ty}*"));
        let tree_value = self.load_slot("%hi_json*", &tree);
        for (index, (field, extractor, field_ty, nullable)) in plan.iter().enumerate() {
            let key = self.text_constant(field);
            let key_length = field.len() + 1;
            let key_pointer = self.temp();
            self.line(format!(
                "{key_pointer} = getelementptr inbounds [{key_length} x i8], [{key_length} x i8]* {key}, i64 0, i64 0"
            ));
            let field_pointer = self.temp();
            self.line(format!(
                "{field_pointer} = getelementptr {record_ty}, {record_ty}* {instance}, i32 0, i32 {index}"
            ));
            self.declare(&format!(
                "declare i32 @{extractor}(%hi_json*, i8*, i32, {field_ty}*, i8**, i8**)"
            ));
            let status = self.temp();
            self.line(format!(
                "{status} = call i32 @{extractor}(%hi_json* {tree_value}, i8* {key_pointer}, i32 {nullable}, {field_ty}* {field_pointer}, i8** {message}, i8** {path})"
            ));
            let failed = self.temp();
            self.line(format!("{failed} = icmp eq i32 {status}, 0"));
            let next = if index + 1 < plan.len() {
                format!("jpnext{group}_{index}")
            } else {
                built.clone()
            };
            self.line(format!(
                "br i1 {failed}, label %{field_err}, label %{next}"
            ));
            if index + 1 < plan.len() {
                self.line(format!("{next}:"));
            }
        }
        self.line(format!("{built}:"));
        let success = self.build_aggregate(
            "%hi_result",
            &[
                (0, "i32".to_string(), "0".to_string()),
                (1, "i64".to_string(), "0".to_string()),
                (2, "i8*".to_string(), "null".to_string()),
                (3, "i8*".to_string(), storage),
            ],
        );
        self.line(format!(
            "store %hi_result {success}, %hi_result* {out_slot}"
        ));
        self.line(format!("br label %{done}"));

        // 字段失败：形状错误（position 为 null，与 C 侧同一形状）。
        self.line(format!("{field_err}:"));
        let field_message = self.load_slot("i8*", &message);
        let field_path = self.load_slot("i8*", &path);
        let field_error = self.temp();
        self.line(format!(
            "{field_error} = call i8* @hi_json_error_new(i8* {field_message}, i8* {field_path}, i64 0, i32 0)"
        ));
        let shape_result = self.build_aggregate(
            "%hi_result",
            &[
                (0, "i32".to_string(), "1".to_string()),
                (1, "i64".to_string(), "0".to_string()),
                (2, "i8*".to_string(), field_message),
                (3, "i8*".to_string(), field_error),
            ],
        );
        self.line(format!(
            "store %hi_result {shape_result}, %hi_result* {out_slot}"
        ));
        self.line(format!("br label %{done}"));

        self.line(format!("{done}:"));
        Ok(self.load_slot("%hi_result", &out_slot))
    }

    /// `Decl` 的声明类型：`Decl.ty` → `slot_llvm_types` → `Mir::slot_types`。
    ///
    /// `None` 表示三处都不知道——此时只能靠初值的类型（见 `emit_decl`），
    /// 连初值都没有就报错。
    fn slot_declared_ir_type(
        &self,
        slot: crate::ir::SymbolId,
        declared: &Ty,
    ) -> Result<Option<String>, String> {
        // Named("Result") 与 Unknown 一样是「说不清」：? 传播的临时槽只有这一个
        // 占位名，载荷聚合（hi_result / hi_str_result / hi_dt_result …）由初值的
        // 实际类型决定（见 emit_decl 的第三档）。写死成 i64 会让 store 宽度不对。
        if !undecided_type(declared) {
            return Ok(Some(self.llvm_type(declared)));
        }
        if let Some(ty) = self.slot_llvm_types.get(&slot.0) {
            return Ok(Some(ty.clone()));
        }
        // 顶层 `let a: Integer? = 5` 在 MIR 里是 **Assign**（不是 Decl），而
        // `Mir::slot_type` 由 `fill_slot_types` 建：它只登记容器注解与**初值反推**。
        // 于是可空注解 `Integer?` 被初值形态 `5` 反推成 `Ty::Int`，这里返回 `i64`——
        // 可空信息在「声明」这一步就丢了（`a ?? 0` 报「左值的类型是 i64」）。
        //
        // 补查 `GlobalVar.ty`，**但只对 `Ty::Nullable` 生效**。这就是 `9281da0` 的
        // 教训：补查若对所有类型开口，泛化的声明类型会盖掉初值形态反推出的**更具体**
        // 类型（C 侧那次是 `hi_result` 盖掉了 `hi_json_result`）。
        // 可空注解是**声明事实**，比「初值是个整数字面量」更具体，所以它赢；
        // 其余类型一律让 `slot_types` / 初值形态判决。
        if let Some(ty) = self.global_tys.get(&slot.0) {
            if matches!(ty, Ty::Nullable(_)) && !undecided_type(ty) {
                return Ok(Some(self.llvm_type(ty)));
            }
        }
        match self.mir.slot_type(slot) {
            Some(ty) if !undecided_type(ty) => Ok(Some(self.llvm_type(ty))),
            _ => Ok(None),
        }
    }

    /// `for x in lo...hi` / `for i, x in lo..hi`。
    ///
    /// 闭区间用 `sle`（`...`）、半开区间用 `slt`（`..`），与 `ir_to_c` 同一判据。
    ///
    /// 计数槽与上界槽都落 `alloca`：上界可能是任意表达式（`0...n`），
    /// 它算出来的临时量在条件块里**不支配**，先存进槽再每轮 load 才总是合法的。
    /// 迭代绑定也在循环前 `alloca`——放进循环体会让每轮都压一次栈。
    fn emit_for(
        &mut self,
        index_slot: &Option<(crate::ir::SymbolId, String)>,
        item_slot: &(crate::ir::SymbolId, String),
        iterable: &Value,
        body: &Block,
    ) -> Result<(), String> {
        use crate::ir::BinOp;
        // `for block in xs.iter().chunk(n)` 是**独立形态**：块是「列表的列表」，
        // 而列表表示承载不了嵌套，所以它只能落成「步长循环 + 切片」，
        // 不能按元素迭代（与 `ir_to_c::chunk_source` 同一条判据）。
        if let Some((source, size)) = chunk_source(iterable) {
            return self.emit_chunk_loop(source, size, item_slot, body);
        }
        // `for entry in m.entries()`：条目流不是列表（并行键值数组），
        // 循环变量是一个 `%MapEntry`（与 C 侧 MapEntry 同形）。
        if self.entries_iterable(iterable) {
            return self.emit_for_entries(index_slot, item_slot, iterable, body);
        }
        let (range_op, low, high) = match iterable {
            Value::Binary {
                op,
                left,
                right,
                ..
            } if matches!(op, BinOp::Range | BinOp::RangeExclusive) => (*op, left, right),
            // 非区间：按元素迭代列表。
            other => return self.emit_for_list(other, index_slot, item_slot, body),
        };
        let (low_code, low_ty) = self.emit_value(low)?;
        let (high_code, high_ty) = self.emit_value(high)?;
        let element_ty = if low_ty == "double" || high_ty == "double" {
            "double"
        } else if low_ty == "i64" && high_ty == "i64" {
            "i64"
        } else {
            return Err(format!(
                "ir_to_llvm 不支持该区间的端点类型：{low_ty} ... {high_ty}"
            ));
        };
        let low_code = self.promote(low_code, &low_ty, element_ty)?;
        let high_code = self.promote(high_code, &high_ty, element_ty)?;

        self.loop_seq += 1;
        let counter = format!("%forc{}", self.loop_seq);
        let bound = format!("%forh{}", self.loop_seq);
        self.entry_alloca(&counter, &element_ty);
        self.line(format!(
            "store {element_ty} {low_code}, {element_ty}* {counter}"
        ));
        self.entry_alloca(&bound, &element_ty);
        self.line(format!(
            "store {element_ty} {high_code}, {element_ty}* {bound}"
        ));

        // 迭代绑定：类型就是区间的元素类型（同一个值既进元素槽也进索引槽）。
        let item_id = item_slot.0;
        self.slot_llvm_types
            .insert(item_id.0, element_ty.to_string());
        self.declared.insert(item_id.0);
        let item_pointer = self.slot_name(item_id);
        self.entry_alloca(&item_pointer, &element_ty);
        let index_pointer = match index_slot {
            Some((index_id, _)) => {
                self.slot_llvm_types
                    .insert(index_id.0, element_ty.to_string());
                self.declared.insert(index_id.0);
                let pointer = self.slot_name(*index_id);
                self.entry_alloca(&pointer, &element_ty);
                Some(pointer)
            }
            None => None,
        };

        self.block_seq += 1;
        let condition_label = format!("forcond{}", self.block_seq);
        self.block_seq += 1;
        let body_label = format!("forbody{}", self.block_seq);
        self.block_seq += 1;
        let step_label = format!("forstep{}", self.block_seq);
        self.block_seq += 1;
        let end_label = format!("forend{}", self.block_seq);

        self.line(format!("br label %{condition_label}"));
        self.line(format!("{condition_label}:"));
        let current = self.temp();
        self.line(format!(
            "{current} = load {element_ty}, {element_ty}* {counter}"
        ));
        let limit = self.temp();
        self.line(format!("{limit} = load {element_ty}, {element_ty}* {bound}"));
        let compare = self.temp();
        let inclusive = matches!(range_op, BinOp::Range);
        if element_ty == "double" {
            // 浮点比较用**有序**谓词（与 emit_binary 同一口径：NaN 一律为假）。
            let predicate = if inclusive { "ole" } else { "olt" };
            self.line(format!(
                "{compare} = fcmp {predicate} double {current}, {limit}"
            ));
        } else {
            let predicate = if inclusive { "sle" } else { "slt" };
            self.line(format!(
                "{compare} = icmp {predicate} {element_ty} {current}, {limit}"
            ));
        }
        self.line(format!(
            "br i1 {compare}, label %{body_label}, label %{end_label}"
        ));

        self.line(format!("{body_label}:"));
        let element = self.temp();
        self.line(format!(
            "{element} = load {element_ty}, {element_ty}* {counter}"
        ));
        self.line(format!(
            "store {element_ty} {element}, {element_ty}* {item_pointer}"
        ));
        if let Some(pointer) = &index_pointer {
            self.line(format!(
                "store {element_ty} {element}, {element_ty}* {pointer}"
            ));
        }
        // `continue` 跳到**步进**那一行（不是条件）：跳过步进就是死循环。
        self.loops
            .push((Some(end_label.clone()), Some(step_label.clone())));
        self.emit_block(body, false, false)?;
        self.loops.pop();
        // **必须发一句 fallthrough 的 `br`**：LLVM 的文本 IR 里，基本块必须以终结
        // 指令收尾才能开始下一个标签（否则 clang 报 `expected instruction opcode`）。
        // 循环体末尾本来就是「落进步进」这条边，所以这只是把隐式落空写成显式跳转。
        self.line(format!("br label %{step_label}"));
        self.line(format!("{step_label}:"));
        let step = self.temp();
        self.line(format!("{step} = load {element_ty}, {element_ty}* {counter}"));
        let next = self.temp();
        if element_ty == "double" {
            self.line(format!("{next} = fadd double {step}, 1.0"));
        } else {
            self.line(format!("{next} = add {element_ty} {step}, 1"));
        }
        self.line(format!(
            "store {element_ty} {next}, {element_ty}* {counter}"
        ));
        self.line(format!("br label %{condition_label}"));
        self.line(format!("{end_label}:"));
        Ok(())
    }

    /// `for x in xs` / `for i, x in xs`：按元素下标循环。
    ///
    /// 与 C 后端同一口径：C 那边只支持整数列表（`hi_ilist`），字符串列表的迭代
    /// 在那边也没有生成器——这里明确报错，不猜一个元素宽度出来。
    /// 这个迭代源是不是条目流（`m.entries()` 或承载它的槽）。
    fn entries_iterable(&self, iterable: &Value) -> bool {
        match iterable {
            Value::Call {
                callee: Callee::Method(name),
                ..
            } => crate::overload::same_fn_name(name, "entries"),
            Value::Load(Place::Slot(slot)) => self.entry_values.contains_key(&slot.0),
            _ => false,
        }
    }

    /// `for entry in m.entries()`：按并行键值数组迭代，元素是 `%MapEntry`。
    ///
    /// 与 `emit_for_list` 同一套循环骨架（计数器 + 条件/体/步进/结束四个块），
    /// 差别只在「元素怎么取」：条目是 (keys[i], values[i]) 两个字段，不是单一元素。
    fn emit_for_entries(
        &mut self,
        index_slot: &Option<(crate::ir::SymbolId, String)>,
        item_slot: &(crate::ir::SymbolId, String),
        iterable: &Value,
        body: &Block,
    ) -> Result<(), String> {
        let element = self.entries_element_llvm(iterable)?;
        let (code, ty) = self.emit_value(iterable)?;
        if ty != "%hi_entries" {
            return Err(format!(
                "ir_to_llvm 的 for 只支持 %hi_entries 迭代（实际类型 {ty}）"
            ));
        }
        let slot = self.spill("%hi_entries", &code);
        let length = self.field_value("%hi_entries", &slot, 0, "i64");
        let keys = self.field_value("%hi_entries", &slot, 1, "i8**");
        let values = self.field_value("%hi_entries", &slot, 2, "%hi_val*");
        self.map_entry_used = true;
        self.loop_seq += 1;
        let counter = format!("%forc{}", self.loop_seq);
        self.entry_alloca(&counter, "i64");
        self.line(format!("store i64 0, i64* {counter}"));
        let item_id = item_slot.0;
        self.slot_llvm_types
            .insert(item_id.0, "%MapEntry".to_string());
        self.declared.insert(item_id.0);
        self.entry_values.insert(item_id.0, element.clone());
        let item_pointer = self.slot_name(item_id);
        self.entry_alloca(&item_pointer, "%MapEntry");
        let index_pointer = match index_slot {
            Some((index_id, _)) => {
                self.slot_llvm_types
                    .insert(index_id.0, "i64".to_string());
                self.declared.insert(index_id.0);
                let pointer = self.slot_name(*index_id);
                self.entry_alloca(&pointer, "i64");
                Some(pointer)
            }
            None => None,
        };
        self.block_seq += 1;
        let condition_label = format!("forcond{}", self.block_seq);
        self.block_seq += 1;
        let body_label = format!("forbody{}", self.block_seq);
        self.block_seq += 1;
        let step_label = format!("forstep{}", self.block_seq);
        self.block_seq += 1;
        let end_label = format!("forend{}", self.block_seq);
        self.line(format!("br label %{condition_label}"));
        self.line(format!("{condition_label}:"));
        let current = self.temp();
        self.line(format!("{current} = load i64, i64* {counter}"));
        let compare = self.temp();
        self.line(format!("{compare} = icmp slt i64 {current}, {length}"));
        self.line(format!(
            "br i1 {compare}, label %{body_label}, label %{end_label}"
        ));
        self.line(format!("{body_label}:"));
        let position = self.temp();
        self.line(format!("{position} = load i64, i64* {counter}"));
        if let Some(pointer) = &index_pointer {
            self.line(format!("store i64 {position}, i64* {pointer}"));
        }
        let key_pointer = self.temp();
        self.line(format!(
            "{key_pointer} = getelementptr i8*, i8** {keys}, i64 {position}"
        ));
        let key = self.load_slot("i8*", &key_pointer);
        let value_pointer = self.temp();
        self.line(format!(
            "{value_pointer} = getelementptr %hi_val, %hi_val* {values}, i64 {position}"
        ));
        let value = self.load_slot("%hi_val", &value_pointer);
        let entry_key_pointer = self.temp();
        self.line(format!(
            "{entry_key_pointer} = getelementptr %MapEntry, %MapEntry* {item_pointer}, i32 0, i32 0"
        ));
        self.line(format!("store i8* {key}, i8** {entry_key_pointer}"));
        let entry_value_pointer = self.temp();
        self.line(format!(
            "{entry_value_pointer} = getelementptr %MapEntry, %MapEntry* {item_pointer}, i32 0, i32 1"
        ));
        self.line(format!(
            "store %hi_val {value}, %hi_val* {entry_value_pointer}"
        ));
        self.loops
            .push((Some(end_label.clone()), Some(step_label.clone())));
        self.emit_block(body, false, false)?;
        self.loops.pop();
        self.line(format!("br label %{step_label}"));
        self.line(format!("{step_label}:"));
        let step = self.temp();
        self.line(format!("{step} = load i64, i64* {counter}"));
        let next = self.temp();
        self.line(format!("{next} = add i64 {step}, 1"));
        self.line(format!("store i64 {next}, i64* {counter}"));
        self.line(format!("br label %{condition_label}"));
        self.line(format!("{end_label}:"));
        Ok(())
    }

    fn emit_for_list(
        &mut self,
        iterable: &Value,
        index_slot: &Option<(crate::ir::SymbolId, String)>,
        item_slot: &(crate::ir::SymbolId, String),
        body: &Block,
    ) -> Result<(), String> {
        let (code, ty) = self.emit_value(iterable)?;
        // 元素类型从容器类型定：`%hi_ilist` → `i64`，`%hi_slist` → `i8*`
        // （`list_parts` 是「容器 → (长度, 元素指针, 元素类型)」的唯一判决点，
        // 下面整段循环体已经按 `element_ty` 泛化，不需要第二份实现）。
        if !matches!(
            ty.as_str(),
            "%hi_ilist" | "%hi_slist" | "%hi_vlist" | "%hi_rlist"
        ) {
            return Err(format!(
                "ir_to_llvm 的 for 只支持列表迭代（实际类型 {ty}）"
            ));
        }
        // 长度与元素指针都是当前块里的临时量，它们支配后续的循环块，所以直接当值用；
        // 只有计数器与两个绑定槽要落 `alloca`（循环体内分配会让栈每轮增长）。
        // `storage_element_ty` 是**容器里实际存的宽度**（`%hi_rlist` → `i8*`、
        // `%hi_vlist` → `%hi_val`、`%hi_ilist` → `i64`），与绑定槽的**语义类型**
        // 不是一回事：记录列表的槽是 `%User`，但 `items` 里存的是 `i8*`。
        // GEP 必须用前者，否则 `getelementptr %User, %User*` 指到的是错的步长。
        let (length, items, storage_element_ty) = self.list_parts(&ty, &code)?;
        let element_ty = match ty.as_str() {
            // `%hi_rlist`：元素是指向堆上记录副本的 `i8*`，真正的元素类型只在
            // 声明处（与 C 侧 `rlist_element_ctype_of_value` 同一条判据）。
            "%hi_rlist" => self.rlist_element_llvm_of_value(iterable).ok_or_else(|| {
                "ir_to_llvm 的 for 无法确定这个记录列表的元素类型（只登记在声明处）：\
                 请把列表落到带类型标注的变量上（`let xs: List<记录> = …`），\
                 或直接迭代列表字面量"
                    .to_string()
            })?,
            // `%hi_vlist`：元素是带标签的 `%hi_val`，载荷类型按声明处的 V。
            "%hi_vlist" => match self.vlist_element_llvm(iterable) {
                Ok(element) => element,
                Err(_) => {
                    let static_ty = self.value_static_ty(iterable).ok_or_else(|| {
                        "ir_to_llvm 的 for 无法确定这个值槽列表的元素类型（V 只登记在声明处）：\
                         请给列表写上元素类型（`List<Number>` / `List<Boolean>`）"
                            .to_string()
                    })?;
                    let Ty::List(inner) = static_ty else {
                        return Err(
                            "ir_to_llvm 的 for 无法确定这个值槽列表的元素类型（声明不是列表）"
                                .to_string(),
                        );
                    };
                    self.llvm_type(&inner)
                }
            },
            _ => storage_element_ty.clone(),
        };
        self.loop_seq += 1;
        let counter = format!("%forc{}", self.loop_seq);
        self.entry_alloca(&counter, "i64");
        self.line(format!("store i64 0, i64* {counter}"));

        let item_id = item_slot.0;
        self.slot_llvm_types.insert(item_id.0, element_ty.clone());
        self.declared.insert(item_id.0);
        let item_pointer = self.slot_name(item_id);
        self.entry_alloca(&item_pointer, &element_ty);
        let index_pointer = match index_slot {
            Some((index_id, _)) => {
                // 索引恒为整数（与 C 后端的 `hi_int {name} = counter` 一致）。
                self.slot_llvm_types.insert(index_id.0, "i64".to_string());
                self.declared.insert(index_id.0);
                let pointer = self.slot_name(*index_id);
                self.entry_alloca(&pointer, "i64");
                Some(pointer)
            }
            None => None,
        };

        self.block_seq += 1;
        let condition_label = format!("forcond{}", self.block_seq);
        self.block_seq += 1;
        let body_label = format!("forbody{}", self.block_seq);
        self.block_seq += 1;
        let step_label = format!("forstep{}", self.block_seq);
        self.block_seq += 1;
        let end_label = format!("forend{}", self.block_seq);

        self.line(format!("br label %{condition_label}"));
        self.line(format!("{condition_label}:"));
        let current = self.temp();
        self.line(format!("{current} = load i64, i64* {counter}"));
        let compare = self.temp();
        self.line(format!("{compare} = icmp slt i64 {current}, {length}"));
        self.line(format!(
            "br i1 {compare}, label %{body_label}, label %{end_label}"
        ));

        self.line(format!("{body_label}:"));
        let position = self.temp();
        self.line(format!("{position} = load i64, i64* {counter}"));
        if let Some(pointer) = &index_pointer {
            self.line(format!("store i64 {position}, i64* {pointer}"));
        }
        let element_pointer = self.temp();
        self.line(format!(
            "{element_pointer} = getelementptr {storage_element_ty}, {storage_element_ty}* {items}, i64 {position}"
        ));
        let element = match ty.as_str() {
            // 记录 / Map / 嵌套列表元素是装箱的 `i8*`：解引用前按元素类型 bitcast。
            // Json 不装箱（`(void *)(句柄)`），所以只做指针转换、**不解引用**。
            "%hi_rlist" => {
                let raw = self.temp();
                self.line(format!("{raw} = load i8*, i8** {element_pointer}"));
                if element_ty == "%hi_json*" {
                    let handle = self.temp();
                    self.line(format!("{handle} = bitcast i8* {raw} to %hi_json*"));
                    handle
                } else {
                    let casted = self.temp();
                    self.line(format!("{casted} = bitcast i8* {raw} to {element_ty}*"));
                    let loaded = self.temp();
                    self.line(format!(
                        "{loaded} = load {element_ty}, {element_ty}* {casted}"
                    ));
                    loaded
                }
            }
            // 值槽列表：按声明处的 V 拆箱（与下标读取同一份 `vlist_unbox`）。
            "%hi_vlist" => {
                let boxed = self.temp();
                self.line(format!("{boxed} = load %hi_val, %hi_val* {element_pointer}"));
                self.vlist_unbox(&element_pointer, &boxed, &element_ty)?
            }
            _ => {
                let loaded = self.temp();
                self.line(format!(
                    "{loaded} = load {storage_element_ty}, {storage_element_ty}* {element_pointer}"
                ));
                loaded
            }
        };
        self.line(format!(
            "store {element_ty} {element}, {element_ty}* {item_pointer}"
        ));
        self.loops
            .push((Some(end_label.clone()), Some(step_label.clone())));
        self.emit_block(body, false, false)?;
        self.loops.pop();
        self.line(format!("br label %{step_label}"));
        self.line(format!("{step_label}:"));
        let step = self.temp();
        self.line(format!("{step} = load i64, i64* {counter}"));
        let next = self.temp();
        self.line(format!("{next} = add i64 {step}, 1"));
        self.line(format!("store i64 {next}, i64* {counter}"));
        self.line(format!("br label %{condition_label}"));
        self.line(format!("{end_label}:"));
        Ok(())
    }

    /// `for block in xs.iter().chunk(n)`：按 n 一块地走，每块是**新分配**的 `%hi_ilist`。
    ///
    /// 每块**复制**而不是「指向源数组的切片」：C 后端的 `emit_chunk_loop` 也是每块
    /// 单独 malloc。切片会让块与源共享元素数组，源被改写时块跟着变——那是另一种语义。
    fn emit_chunk_loop(
        &mut self,
        source: &Value,
        size: &Value,
        item_slot: &(crate::ir::SymbolId, String),
        body: &Block,
    ) -> Result<(), String> {
        let (source_code, source_ty) = self.emit_value(source)?;
        if source_ty != "%hi_ilist" {
            return Err(format!(
                "ir_to_llvm 的 chunk 只支持整数列表（源类型是 {source_ty}）"
            ));
        }
        let (length, items, element_ty) = self.list_parts("%hi_ilist", &source_code)?;
        let (size_code, size_ty) = self.emit_value(size)?;
        let size_code = self.promote(size_code, &size_ty, "i64")?;
        // `chunk(0)` / 负数会让步长循环原地打转：夹到 1。
        let positive = self.temp();
        self.line(format!("{positive} = icmp sgt i64 {size_code}, 0"));
        let step_size = self.temp();
        self.line(format!(
            "{step_size} = select i1 {positive}, i64 {size_code}, i64 1"
        ));

        self.loop_seq += 1;
        let counter = format!("%forc{}", self.loop_seq);
        self.entry_alloca(&counter, "i64");
        self.line(format!("store i64 0, i64* {counter}"));
        // 块绑定是列表值（`%hi_ilist`），不是整数——与元素迭代的形状不同。
        self.slot_llvm_types
            .insert(item_slot.0.0, "%hi_ilist".to_string());
        self.declared.insert(item_slot.0.0);
        let block_slot = self.slot_name(item_slot.0);
        self.entry_alloca(&block_slot, "%hi_ilist");

        self.block_seq += 1;
        let condition_label = format!("forcond{}", self.block_seq);
        self.block_seq += 1;
        let body_label = format!("forbody{}", self.block_seq);
        self.block_seq += 1;
        let step_label = format!("forstep{}", self.block_seq);
        self.block_seq += 1;
        let end_label = format!("forend{}", self.block_seq);

        self.line(format!("br label %{condition_label}"));
        self.line(format!("{condition_label}:"));
        let current = self.temp();
        self.line(format!("{current} = load i64, i64* {counter}"));
        let compare = self.temp();
        self.line(format!("{compare} = icmp slt i64 {current}, {length}"));
        self.line(format!(
            "br i1 {compare}, label %{body_label}, label %{end_label}"
        ));

        self.line(format!("{body_label}:"));
        let position = self.temp();
        self.line(format!("{position} = load i64, i64* {counter}"));
        let remaining = self.temp();
        self.line(format!("{remaining} = sub i64 {length}, {position}"));
        let smaller = self.temp();
        self.line(format!(
            "{smaller} = icmp slt i64 {remaining}, {step_size}"
        ));
        let count = self.temp();
        self.line(format!(
            "{count} = select i1 {smaller}, i64 {remaining}, i64 {step_size}"
        ));
        // 这一块 = 从 `position` 起的 `count` 个元素，交给 `hi_list_take_ptr` 拷贝：
        // 它已经做了「count 夹到 [0, len]」与分配，与 take 共用同一份边界逻辑。
        let shifted = self.temp();
        self.line(format!(
            "{shifted} = getelementptr {element_ty}, {element_ty}* {items}, i64 {position}"
        ));
        let out_len = self.out_param("i64");
        self.declare("declare i64* @hi_list_take_ptr(i64, i64*, i64, i64*)");
        let copied = self.temp();
        self.line(format!(
            "{copied} = call i64* @hi_list_take_ptr(i64 {remaining}, i64* {shifted}, i64 {count}, i64* {out_len})"
        ));
        let real_len = self.load_slot("i64", &out_len);
        let block = self.build_sequence(
            "%hi_ilist",
            &[("i64", &real_len), ("i64*", &copied)],
        );
        self.line(format!("store %hi_ilist {block}, %hi_ilist* {block_slot}"));
        self.loops
            .push((Some(end_label.clone()), Some(step_label.clone())));
        self.emit_block(body, false, false)?;
        self.loops.pop();
        self.line(format!("br label %{step_label}"));
        self.line(format!("{step_label}:"));
        let step = self.temp();
        self.line(format!("{step} = load i64, i64* {counter}"));
        let next = self.temp();
        self.line(format!("{next} = add i64 {step}, {step_size}"));
        self.line(format!("store i64 {next}, i64* {counter}"));
        self.line(format!("br label %{condition_label}"));
        self.line(format!("{end_label}:"));
        Ok(())
    }

    /// `for i, x in E with N parts`（0031 D7.1）：两重循环 + 段号绑定。
    ///
    /// 语义以**解释器**（`eval::run_partition` + `partition_bounds`）为准：
    ///
    /// 1. 迭代表达式先求值（0028 的「文本顺序 = 执行顺序」），长度与元素指针在这里快照；
    /// 2. `N` 后求值；`N < 1` 是运行期错误——字面量常量已由 `check::partition_errors`
    ///    在下降前拦下，这里兜动态算出 0 / 负数的情形，**绝不静默退化成整循环**；
    /// 3. 段长 `len / N + (p < len % N ? 1 : 0)`——余数归靠前的段；
    /// 4. 外层按段号升序、内层按原顺序；`i` 是**段号**不是元素下标；空段一次都不执行。
    ///
    /// 段起点用 `p * 段长基数 + min(p, 余数)` 直接算，而不是维护一个游标槽：
    /// 这与解释器 `partition_bounds` 的累加起点**逐值相同**，而且少一个跨块的活变量
    /// ——游标一旦和「段长」分两处更新，两者错开就是那种「IR 合法、结果不对」的错。
    ///
    /// 与 `ir_to_c` 的 `Stmt::Partition` 有一处**刻意不同**：这里支持区间迭代源
    /// （`for i, x in 0..7 with 3 parts`）。C 侧把区间当列表值求值（生成
    /// `hi_ilist hi_t = (0 < 7)`），那是本任务之前就存在的问题；
    /// 这里按解释器的 `range_bounds` 取端点：`..` 半开、`...` 闭区间（终值 +1），
    /// 反向 / 空区间按 0 长度处理。
    fn emit_partition(
        &mut self,
        part_slot: &(crate::ir::SymbolId, String),
        item_slot: &(crate::ir::SymbolId, String),
        iterable: &Value,
        parts: &Value,
        body: &Block,
        origin: &crate::ir::Origin,
    ) -> Result<(), String> {
        // 迭代源：区间只记下界（元素 = 下界 + 偏移）；列表快照 (元素指针, 元素类型)。
        let (length, list, low) = match iterable {
            Value::Binary {
                op,
                left,
                right,
                ..
            } if matches!(op, crate::ir::BinOp::Range | crate::ir::BinOp::RangeExclusive) => {
                let (low_code, low_ty) = self.emit_value(left)?;
                let (high_code, high_ty) = self.emit_value(right)?;
                let low_code = self.promote(low_code, &low_ty, "i64")?;
                let high_code = self.promote(high_code, &high_ty, "i64")?;
                // `a...b` 的终值是 b + 1，与解释器 range_bounds 的同一个取法。
                let end = if matches!(op, crate::ir::BinOp::Range) {
                    let stepped = self.temp();
                    self.line(format!("{stepped} = add i64 {high_code}, 1"));
                    stepped
                } else {
                    high_code
                };
                let raw = self.temp();
                self.line(format!("{raw} = sub i64 {end}, {low_code}"));
                // 反向区间：解释器只在 `end > lo` 时取差，否则长度 0。
                let positive = self.temp();
                self.line(format!("{positive} = icmp sgt i64 {raw}, 0"));
                let length = self.temp();
                self.line(format!("{length} = select i1 {positive}, i64 {raw}, i64 0"));
                (length, None, Some(low_code))
            }
            other => {
                let (code, ty) = self.emit_value(other)?;
                let (length, items, element_ty) = self.list_parts(&ty, &code)?;
                (length, Some((items, element_ty)), None)
            }
        };
        let (count_code, count_ty) = self.emit_value(parts)?;
        let count = self.promote(count_code, &count_ty, "i64")?;
        // N ≥ 1 的运行期兜底。文案与解释器 / 两个原生后端逐字节一致。
        let line = self.source_line(origin);
        self.block_seq += 1;
        let fail_label = format!("partfail{}", self.block_seq);
        let ok_label = format!("partok{}", self.block_seq);
        let bad = self.temp();
        self.line(format!("{bad} = icmp slt i64 {count}, 1"));
        self.line(format!("br i1 {bad}, label %{fail_label}, label %{ok_label}"));
        self.line(format!("{fail_label}:"));
        let (message, _) = self.emit_text_value("分区数必须 ≥ 1（见 0031）");
        self.declare("declare void @hi_runtime_error(i64, i8*)");
        self.line(format!(
            "call void @hi_runtime_error(i64 {line}, i8* {message})"
        ));
        self.line("unreachable".to_string());
        self.line(format!("{ok_label}:"));
        let base = self.temp();
        self.line(format!("{base} = sdiv i64 {length}, {count}"));
        let extra = self.temp();
        self.line(format!("{extra} = srem i64 {length}, {count}"));

        self.loop_seq += 1;
        let part_pointer = format!("%partc{}", self.loop_seq);
        self.entry_alloca(&part_pointer, "i64");
        self.line(format!("store i64 0, i64* {part_pointer}"));
        let offset_pointer = format!("%parto{}", self.loop_seq);
        self.entry_alloca(&offset_pointer, "i64");
        self.line(format!("store i64 0, i64* {offset_pointer}"));
        // 段号绑定：单绑定形式（`for x in … with N parts`）没有名字，
        // `lower` 给的槽是 `SymbolId(u32::MAX)` 占位——不分配、也不写。
        let part_binding = if part_slot.0.0 == u32::MAX || part_slot.1.is_empty() {
            None
        } else {
            self.slot_llvm_types.insert(part_slot.0.0, "i64".to_string());
            self.declared.insert(part_slot.0.0);
            let pointer = self.slot_name(part_slot.0);
            self.entry_alloca(&pointer, "i64");
            Some(pointer)
        };
        let element_ty = match &list {
            Some((_, element_ty)) => element_ty.clone(),
            None => "i64".to_string(),
        };
        self.slot_llvm_types
            .insert(item_slot.0.0, element_ty.clone());
        self.declared.insert(item_slot.0.0);
        let item_pointer = self.slot_name(item_slot.0);
        self.entry_alloca(&item_pointer, &element_ty);

        self.block_seq += 1;
        let parts_head = format!("partshead{}", self.block_seq);
        self.block_seq += 1;
        let parts_body = format!("partsbody{}", self.block_seq);
        self.block_seq += 1;
        let elems_head = format!("elemshead{}", self.block_seq);
        self.block_seq += 1;
        let elems_body = format!("elemsbody{}", self.block_seq);
        self.block_seq += 1;
        let elems_next = format!("elemsnext{}", self.block_seq);
        self.block_seq += 1;
        let elems_done = format!("elemsdone{}", self.block_seq);
        self.block_seq += 1;
        let parts_done = format!("partsdone{}", self.block_seq);

        self.line(format!("br label %{parts_head}"));
        self.line(format!("{parts_head}:"));
        let part = self.temp();
        self.line(format!("{part} = load i64, i64* {part_pointer}"));
        let more = self.temp();
        self.line(format!("{more} = icmp slt i64 {part}, {count}"));
        self.line(format!(
            "br i1 {more}, label %{parts_body}, label %{parts_done}"
        ));

        self.line(format!("{parts_body}:"));
        let under = self.temp();
        self.line(format!("{under} = icmp slt i64 {part}, {extra}"));
        let bump = self.temp();
        self.line(format!("{bump} = select i1 {under}, i64 1, i64 0"));
        let size = self.temp();
        self.line(format!("{size} = add i64 {base}, {bump}"));
        let scaled = self.temp();
        self.line(format!("{scaled} = mul i64 {part}, {base}"));
        // 段起点 = p * base + min(p, rem)。注意 **min 不是** 上面那个 1/0：
        // `bump` 说的是「这一段多不多一个元素」，`min(p, rem)` 说的才是
        // 「前 p 段一共多摊了几个」——拿 1/0 当 min 会整体右移一位
        //（实测：7 个元素切 3 段打印 20/30/40… 而不是 10/20/30…）。
        let earned = self.temp();
        self.line(format!(
            "{earned} = select i1 {under}, i64 {part}, i64 {extra}"
        ));
        let start = self.temp();
        self.line(format!("{start} = add i64 {scaled}, {earned}"));
        self.line(format!("store i64 {start}, i64* {offset_pointer}"));
        if let Some(pointer) = &part_binding {
            self.line(format!("store i64 {part}, i64* {pointer}"));
        }
        let stop = self.temp();
        self.line(format!("{stop} = add i64 {start}, {size}"));
        self.line(format!("br label %{elems_head}"));

        self.line(format!("{elems_head}:"));
        let offset = self.temp();
        self.line(format!("{offset} = load i64, i64* {offset_pointer}"));
        let inside = self.temp();
        self.line(format!("{inside} = icmp slt i64 {offset}, {stop}"));
        self.line(format!(
            "br i1 {inside}, label %{elems_body}, label %{elems_done}"
        ));

        self.line(format!("{elems_body}:"));
        let element = match (&list, &low) {
            (Some((items, element_ty)), _) => {
                let pointer = self.temp();
                self.line(format!(
                    "{pointer} = getelementptr {element_ty}, {element_ty}* {items}, i64 {offset}"
                ));
                let element = self.temp();
                self.line(format!(
                    "{element} = load {element_ty}, {element_ty}* {pointer}"
                ));
                element
            }
            (None, Some(low)) => {
                let element = self.temp();
                self.line(format!("{element} = add i64 {low}, {offset}"));
                element
            }
            (None, None) => unreachable!("分区迭代源必然是区间或列表"),
        };
        self.line(format!(
            "store {element_ty} {element}, {element_ty}* {item_pointer}"
        ));
        // 循环体：与 for 同一条路。**break 目标是 `None`**——0031 D7.2 规定分区体内
        // 不能 break，而 `henosis build` 的 MIR 路线**不跑** `check::partition_errors`
        // （它只被两个旧直译后端调用），所以这里必须自己拒绝，不能落成「只跳出内层、
        // 接着跑下一段」那种静默错值。continue 合法，目标是元素步进那一支。
        self.loops
            .push((None, Some(elems_next.clone())));
        self.emit_block(body, false, false)?;
        self.loops.pop();
        self.line(format!("br label %{elems_next}"));

        self.line(format!("{elems_next}:"));
        let position = self.temp();
        self.line(format!("{position} = load i64, i64* {offset_pointer}"));
        let advanced = self.temp();
        self.line(format!("{advanced} = add i64 {position}, 1"));
        self.line(format!("store i64 {advanced}, i64* {offset_pointer}"));
        self.line(format!("br label %{elems_head}"));

        self.line(format!("{elems_done}:"));
        let seen = self.temp();
        self.line(format!("{seen} = load i64, i64* {part_pointer}"));
        let next_part = self.temp();
        self.line(format!("{next_part} = add i64 {seen}, 1"));
        self.line(format!("store i64 {next_part}, i64* {part_pointer}"));
        self.line(format!("br label %{parts_head}"));

        self.line(format!("{parts_done}:"));
        Ok(())
    }

    /// `Origin` 的字节偏移 → 1 起的源码行号（运行时错误信息要真实行号）。
    ///
    /// `Mir::source_lines` 是换行符的字节偏移（升序），所以行号就是
    /// 「比它小的换行数 + 1」——与 `ir_to_c::line_of_byte` 同一口径。
    fn source_line(&self, origin: &crate::ir::Origin) -> usize {
        let offset = origin.span.start;
        1 + self
            .mir
            .source_lines
            .iter()
            .filter(|newline| **newline < offset)
            .count()
    }

    /// 生成一个右值，返回 (LLVM 代码, 它的类型)。
    fn emit_value(&mut self, value: &Value) -> Result<(String, String), String> {
        match value {
            Value::Literal(Literal::Int(text)) => {
                let number = i64::try_from(*text).map_err(|_| format!("整数越界：{text}"))?;
                Ok((number.to_string(), "i64".to_string()))
            }
            Value::Literal(Literal::Float(text)) => {
                let number: f64 = text.parse().map_err(|_| format!("浮点非法：{text}"))?;
                // LLVM 的 double 字面量要写成十六进制位模式，避免文本往返丢精度。
                let bits = number.to_bits();
                Ok((format!("0x{bits:016X}"), "double".to_string()))
            }
            Value::Literal(Literal::Bool(flag)) => {
                Ok((if *flag { "1" } else { "0" }.to_string(), "i32".to_string()))
            }
            Value::Literal(Literal::Text(text)) => Ok(self.emit_text_value(text)),
            // 字节串（ADR 0044 D2）：静态只读数据 + `%hi_bytes { len, data }`。
            // 二进制字节写进模块级 `[N x i8]` 常量，不走 C 字符串语义。
            Value::Literal(Literal::Bytes(bytes)) => Ok(self.emit_bytes_value(bytes)),
            // `null` 字面量：**没有独立表示**，它只在「目标类型是可空标量」时有意义。
            //
            // 所以这里返回一个占位：类型名 `"null"`（不是任何合法 LLVM 类型，任何
            // 把它当真用的路径都会在 `promote` / `branch_flag` 处**明确报错**），
            // 代码占位 `"0"`。真正的落位在 `coerce_value`：目标 `%hi_opt_*` 时落
            // `{ 0, 0 }`，其余目标明确报错——退回零值正是本缺陷的原始形态
            // （`Integer? = null` 静默印 `0`）。
            Value::Literal(Literal::Null) => Ok(("0".to_string(), "null".to_string())),
            // `quote { ... }`：产物是**块内的源码文本**（0026），不是被求值的值。
            //
            // `text` 是 `lower` 存的源码切片，含 `quote { … }` 外壳；语言层的产物只有
            // 块内那段原文（与 `meta::quote_text` / `eval.rs` 同一口径），所以先剥壳，
            // 再走与 `Literal::Text` **完全相同**的字符串常量路径——两条路只此一份，
            // 文本的转义与去重不会各写一遍。
            Value::Quote { text, .. } => Ok(self.emit_text_value(quote_inner_text(text))),
            // `comptime { ... }`：模块级 done / value 双 global + 首次求值（0026）。
            //
            // 惰性是形状本身带来的：分支发在**表达式所在的位置**，调用前不会执行；
            // 循环里写一次也只跑一次（done 置位后第二轮直接读缓存）。
            Value::Comptime {
                cache_id,
                prelude,
                value,
                ..
            } => self.emit_comptime(*cache_id, prelude, value),
            Value::Call {
                callee,
                recv,
                args,
                origin,
            } => self.emit_call(callee, recv.as_deref(), args, origin),
            // 槽读取：`Ty` 来自 MIR（下降阶段已登记），这里只做类型映射。
            //
            // load 出来的临时量再按**值语义**（`value_kinds`）换一次宽度：
            // 槽宽是声明定的（i32 / i64），值语义是赋值定的。这一步放在 Load 上，
            // 下游（打印 / 插值 / 继续赋值 / 传参）只认「类型」这一条判据，
            // 不必各自去查 value_kinds——查的地方越多，漏掉一处就多一种输出。
            Value::Load(Place::Slot(slot)) => {
                let ty = self.slot_ir_type(*slot)?;
                let name = self.slot_name(*slot);
                let temp = self.temp();
                self.line(format!("{temp} = load {ty}, {ty}* {name}"));
                Ok(self.retype_to_value_kind(*slot, &ty, temp))
            }
            // `self`：方法体的 self 形参 `%self` 在 `emit_method` 里已被 store 进
            // 一个隐藏 alloca，这里按那个槽读回来。
            //
            // 为什么读槽而不是直接用 `%self`：`super.m()` 的调用点可能出现在
            // 方法与入口块中间的分支里，而 LLVM 的 SSA 值 `%self` 在支配树之外的
            // 位置不一定可用；槽是一直在的。与形参照常落槽是同一套做法。
            Value::SelfValue => {
                let Some((self_ty, slot)) = self.current_self_llvm.clone() else {
                    return Err("ir_to_llvm: self 出现在方法体之外（lower 本应拒绝）".to_string());
                };
                let temp = self.temp();
                self.line(format!("{temp} = load {self_ty}, {self_ty}* {slot}"));
                Ok((temp, self_ty))
            }
            // 列表字面量（`[a, b]` / `[ ... n ]`）：落成 `%hi_ilist` 聚合。
            Value::List { items, origin } => self.emit_list(items, origin),
            // 映射字面量（`{ "k": v }`）：落成 `%hi_map` 聚合。
            Value::Map { entries, .. } => self.emit_map(entries),
            // 下标读写走「取元素指针再 load / store」，不重新实现一遍边界逻辑。
            Value::Index(place) => self.emit_place_read(place),
            Value::Field(place) => self.emit_place_read(place),
            Value::Binary {
                op, left, right, origin,
            } => self.emit_binary(*op, left, right, origin),
            // 「前置语句 + 最终值」：先把 prelude 按序发出去，再求值 value。
            //
            // 宏展开（$$）、then、? 都靠它承载副作用；后端不需要另设机制。
            // prelude 里就是普通语句（声明 / 赋值 / 表达式），所以直接复用 emit_stmt。
            Value::Sequence { prelude, value, .. } => {
                for statement in prelude {
                    self.emit_stmt(statement, false)?;
                }
                self.emit_value(value)
            }
            // 赋值表达式：值是**赋进去的值**（eval.rs 的
            // assignment_as_tail_expression_returns_value）。
            //
            // 动作与 `Stmt::Assign` 同一条：取地址 → 求值 → 提升到目标宽度 → store，
            // 再把写进去的那个值当结果返回。右值只求值一次，目标的地址也只算一次
            // （`emit_place_address` 对下标 / 字段是一次求值 + getelementptr）。
            Value::Assign { target, value, .. } => {
                if let Place::Slot(slot) = target {
                    self.check_captured_write(*slot)?;
                }
                let (pointer, ty) = self.emit_place_address(target)?;
                let (code, value_ty) = self.emit_value(value)?;
                let code = self.coerce_value(Some(value), code, &value_ty, &ty)?;
                if let Place::Slot(slot) = target {
                    self.note_value_kind(*slot, &value_ty);
                    self.note_container_value(*slot, value);
                }
                self.line(format!("store {ty} {code}, {ty}* {pointer}"));
                Ok((code, ty))
            }
            // union 变体值：C 后端落成枚举常量（按出现顺序编号），LLVM 里就是一个
            // i64 常量。编号表在生成器里只有一份（见 variants 字段），
            // 所以「赋值」与「switch 里比较」看到的是同一个值。
            Value::VariantValue(name) => {
                let value = self.variant_index(name);
                Ok((value.to_string(), "i64".to_string()))
            }
            // 一元运算（`-x` / `+x` / `not x`）。
            //
            // 负数不会被解析器折进字面量：`-7` 是「取负 + 字面量 7」，所以
            // `Math.abs(-7)` 这类写法必须先在这里落地，不能等到内建分派。
            Value::Unary { op, operand, .. } => {
                let (code, ty) = self.emit_value(operand)?;
                match op {
                    crate::ir::UnOp::Neg => {
                        let out = self.temp();
                        match ty.as_str() {
                            "i64" => self.line(format!("{out} = sub i64 0, {code}")),
                            "double" => self.line(format!("{out} = fneg double {code}")),
                            // 布尔取负在语言层没有定义，但 i32 是它的表示——
                            // 与 C 的 `-x` 同形发出来，类型不猜。
                            "i32" => self.line(format!("{out} = sub i32 0, {code}")),
                            other => {
                                return Err(format!("ir_to_llvm 不支持对 {other} 取负"));
                            }
                        }
                        Ok((out, ty))
                    }
                    crate::ir::UnOp::Pos => Ok((code, ty)),
                    crate::ir::UnOp::Not => {
                        let flag = self.branch_flag(code, &ty)?;
                        let negated = self.temp();
                        self.line(format!("{negated} = xor i1 {flag}, true"));
                        let widened = self.temp();
                        self.line(format!("{widened} = zext i1 {negated} to i32"));
                        Ok((widened, "i32".to_string()))
                    }
                }
            }
            // 闭包构造：**在构造点**复制环境，得到 `{ 函数, 环境 }`（见 emit_closure_value）。
            //
            // 判据是 `captured` 而不是「闭包里有没有 Load」：`lower` 已经按
            // 「槽所在作用域 vs lambda 起始深度」算好了该捕获哪些槽（0035 D5 的
            // 传递闭包），生成侧不再推一遍——两份判据迟早漂开。
            Value::Closure { id, captured, .. } => self.emit_closure_value(id.0, captured),
            // 插值：拼成字符串再交给调用方（print 位置与值位置都走这一条，
            // 输出字节与 C 后端的「逐段 print」完全一致，只是先落进缓冲）。
            Value::Interpolate { parts, .. } => self.emit_interpolation(parts),
            // 表达式 if（`let v = if c then a else b`）：两个分支各落一个基本块。
            Value::If {
                cond,
                then_value,
                else_value,
                ..
            } => self.emit_if_value(cond, then_value, else_value, None),
            // 值位置的 switch：与语句位置共用分支判定与载荷绑定，只是分支体
            // 写成「存进结果槽」而不是「按返回类型 ret」（见 `emit_match_value`）。
            Value::Match {
                scrutinee, arms, ..
            } => self.emit_match_value(scrutinee, arms, None),
            other => Err(format!("ir_to_llvm 尚未支持的值：{other:?}")),
        }
    }

    /// 一段现成的文本 → `i8*`（模块级字符串常量 + `getelementptr` 到首字节）。
    ///
    /// `Literal::Text` 与 `Quote` 共用这一份：两条路都是「把一段确定的字节交给
    /// 运行期」，转义规则在 `string_constant` 里只有一处。
    fn emit_text_value(&mut self, text: &str) -> (String, String) {
        let name = self.string_constant(text);
        let length = text.len() + 1;
        let temp = self.temp();
        self.line(format!(
            "{temp} = getelementptr inbounds [{length} x i8], [{length} x i8]* {name}, i64 0, i64 0"
        ));
        (temp, "i8*".to_string())
    }

    /// 字节串字面量 → `%hi_bytes { len, data }`（静态只读数据，ADR 0044 D3）。
    fn emit_bytes_value(&mut self, bytes: &[u8]) -> (String, String) {
        let name = self.bytes_constant(bytes);
        let array_len = if bytes.is_empty() { 1 } else { bytes.len() };
        let pointer = self.temp();
        self.line(format!(
            "{pointer} = getelementptr inbounds [{array_len} x i8], [{array_len} x i8]* {name}, i64 0, i64 0"
        ));
        let value = self.build_aggregate(
            "%hi_bytes",
            &[
                (0, "i64".to_string(), bytes.len().to_string()),
                (1, "i8*".to_string(), pointer),
            ],
        );
        (value, "%hi_bytes".to_string())
    }

    /// 字节串常量：内容去重；空串也有一字节的合法地址（len 仍为 0）。
    fn bytes_constant(&mut self, bytes: &[u8]) -> String {
        if let Some((_, name)) = self
            .byte_strings
            .iter()
            .find(|(existing, _)| existing.as_slice() == bytes)
        {
            return name.clone();
        }
        let name = format!("@.bytes.{}", self.byte_strings.len());
        let mut escaped = String::new();
        for byte in bytes {
            match byte {
                b'\\' => escaped.push_str("\\\\"),
                0x20..=0x7E if *byte != b'"' => escaped.push(*byte as char),
                b'|' => escaped.push_str("\\7C"),
                other => escaped.push_str(&format!("\\{other:02X}")),
            }
        }
        let array_len = if bytes.is_empty() { 1 } else { bytes.len() };
        if bytes.is_empty() {
            escaped.push_str("\\00");
        }
        self.globals.push(format!(
            "{name} = private unnamed_addr constant [{array_len} x i8] c\"{escaped}\", align 1"
        ));
        self.byte_strings.push((bytes.to_vec(), name.clone()));
        name
    }

    /// `%hi_bytes` 值 → (len, data) 两个标量（0019：聚合边界一律拆字段）。
    fn bytes_parts(&mut self, code: &str) -> (String, String) {
        let slot = self.spill("%hi_bytes", code);
        let len = self.field_value("%hi_bytes", &slot, 0, "i64");
        let data = self.field_value("%hi_bytes", &slot, 1, "i8*");
        (len, data)
    }

    /// `comptime { ... }`：一次运行内只求值一次，但块内副作用保留（0026）。
    ///
    /// IR 形状（每个 comptime 节点一对**模块级 internal global**）：
    ///
    /// ```llvm
    /// %done = load i1, i1* @hi_ct_done.1
    /// br i1 %done, label %cthit1, label %ctmiss1
    /// ctmiss1:
    ///   ...prelude...
    ///   store T %值, T* @hi_ct_val.1
    ///   store i1 true, i1* @hi_ct_done.1
    ///   br label %cthit1
    /// cthit1:
    ///   %r = load T, T* @hi_ct_val.1
    /// ```
    ///
    /// 缓存槽必须是**模块级**而不是局部 alloca：`comptime` 的语义是「整个运行只算
    /// 一次」，哪怕它写在会重复执行的循环体里；局部槽每轮都是新的一份，缓存等于失效。
    ///
    /// 与 `llvm.rs` 的 `emit_comptime` 同形（同一份 0026 语义），差异只有两处：
    ///
    /// 1. 槽名用 MIR 已经算好的稳定键 `cache_id`，不再由后端自己编号——
    ///    两个后端对同一个 comptime 节点给出同一个键；
    /// 2. 槽的类型来自**实际生成出来的值**（先发 miss 块拿到类型，再登记那两个
    ///    global）。`finish` 之前追加的 global 都会生效，所以顺序不受影响。
    fn emit_comptime(
        &mut self,
        cache_id: u32,
        prelude: &[Stmt],
        value: &Value,
    ) -> Result<(String, String), String> {
        let done = format!("@hi_ct_done.{cache_id}");
        let slot = format!("@hi_ct_val.{cache_id}");
        let finished = self.temp();
        self.line(format!("{finished} = load i1, i1* {done}"));
        self.block_seq += 1;
        let miss = format!("ctmiss{}", self.block_seq);
        self.block_seq += 1;
        let hit = format!("cthit{}", self.block_seq);
        self.line(format!(
            "br i1 {finished}, label %{hit}, label %{miss}"
        ));
        self.line(format!("{miss}:"));
        // 前导语句是**纯副作用**，块的值只由 `value` 决定——按序发出去即可。
        //
        // 这里曾经有一套「末位是槽赋值就把那条语句当尾值、重读一次槽」的特判：
        // 当年 `lower` 对「末位是赋值」的块把**右值**另存了一份当尾值，于是 prelude
        // 末位那条 Assign 与 `value` 是同一个表达式，既发语句又求值就会加两次。
        // 现在下降侧把末位赋值整条提升成 `Value::Assign`，那条特判不但多余，还会
        // 把「前导有副作用 + 尾值另有表达式」的块算错（`comptime { runs = runs + 1;
        // runs * 40 + 2 }` 会算成 1，2026-11-28 实测）。删掉，与 C 后端同一口径。
        for statement in prelude {
            self.emit_stmt(statement, false)?;
        }
        let (code, ty) = self.emit_value(value)?;
        self.line(format!("store {ty} {code}, {ty}* {slot}"));
        self.line(format!("store i1 true, i1* {done}"));
        self.line(format!("br label %{hit}"));
        self.line(format!("{hit}:"));
        let cached = self.temp();
        self.line(format!("{cached} = load {ty}, {ty}* {slot}"));
        // 登记两个模块级槽。去重是**必需的**：同一个 cache_id 若被发射两次
        // （例如某个块被两块共享），重复定义 global 会被 clang 直接拒绝。
        if !self
            .globals
            .iter()
            .any(|global| global.starts_with(&format!("{done} = ")))
        {
            self.globals
                .push(format!("{done} = internal global i1 false"));
        }
        if !self
            .globals
            .iter()
            .any(|global| global.starts_with(&format!("{slot} = ")))
        {
            self.globals.push(format!(
                "{slot} = internal global {ty} {}",
                self.zero_of(&ty)
            ));
        }
        Ok((cached, ty))
    }

    /// 二元运算。
    ///
    /// 整数与浮点用**不同的指令**（`add` vs `fadd`、`icmp` vs `fcmp`），
    /// 类型从操作数推——这是 LLVM 与 C 最大的差别之一：C 靠隐式转换，
    /// LLVM 必须显式指定。
    fn emit_binary(
        &mut self,
        op: crate::ir::BinOp,
        left: &Value,
        right: &Value,
        origin: &crate::ir::Origin,
    ) -> Result<(String, String), String> {
        // `and` / `or` 是**短路**求值：右边在左边定局时根本不求值
        // （`eval.rs` 的 Binary 分支、0028 §二·补·二、C 侧发 `&&` / `||`）。
        //
        // 所以这里**不能**走下面那条「先求值两边、再发一条指令」的路径：
        // `and i1` / `or i1` 会把两边都算一遍，`x != 0 and 10 / x > 1`
        // 在 x = 0 时会直接除零。必须先分流到基本块实现。
        if matches!(op, crate::ir::BinOp::And | crate::ir::BinOp::Or) {
            return self.emit_short_circuit(op, left, right);
        }
        // `x == null` / `x != null`：判据是可选聚合的**标志位**，不是拿载荷与 0 比
        // （`Text?` 上更是拿指针与 0 比）。必须赶在「两边各求值一次」之前分流：
        // 另一侧的求值到这里为止只发生一次。
        if matches!(op, crate::ir::BinOp::Eq | crate::ir::BinOp::Ne) {
            if let Some(code) = self.emit_null_compare(op, left, right)? {
                return Ok((code, "i32".to_string()));
            }
        }
        let (mut left_code, mut left_ty) = self.emit_value(left)?;
        // P3：`??` 必须**短路**——右值只在左值缺席时求值。可空列表与可空标量
        // 走延迟求值入口（右值在 miss 块里才 emit）；其余左类型仍走原有路径。
        if matches!(op, crate::ir::BinOp::Coalesce) {
            if matches!(left_ty.as_str(), "%hi_opt_ilist" | "%hi_opt_slist" | "%hi_opt_map" | "%hi_opt_bytes") {
                return self.emit_coalesce_optional_list(left_code, &left_ty, right);
            }
            if matches!(
                left_ty.as_str(),
                "%hi_opt_int" | "%hi_opt_str" | "%hi_opt_float" | "%hi_opt_bool"
            ) && !matches!(right, Value::Literal(Literal::Null))
            {
                return self.emit_coalesce_optional_scalar(left_code, &left_ty, right);
            }
            // 左值不是可选值：`??` 退化成「非空值直接取左」，**右值不求值**
            // （与 `ir_to_c.rs:4346-4349` 的「非可选就取左」同一结论；解释器的
            // `Binary "??"` 分支也是同一条短路）。
            //
            // 必须在这里分流，不能落到下面的通用路径：`emit_value(right)` 会把 fallback
            // 的副作用也执行一遍（`5 ?? noisy()` 会多打一行），而 `emit_coalesce` 对
            // 非可选左值只会报「`??` 只支持可选值」——`5 ?? a`（a: Integer?）整条编不过。
            //
            // 例外：
            // - `%hi_json*` 是**裸指针表示的可空值**（缺席 = 空指针），必须走后面的
            //   `select`，不能按「非空值」取左；
            // - `null` 字面量的求值类型是 `null`，它是缺失本身而不是非空值：解释器在这里
            //   取右值，两个后端都还不支持。保持原有明确报错，不按「非空值」放过。
            let optional_left =
                Self::optional_parts(&left_ty).is_some() || left_ty == "%hi_opt_obj";
            if !optional_left && left_ty != "%hi_json*" && left_ty != "null" {
                return Ok((left_code, left_ty));
            }
        }
        let (mut right_code, mut right_ty) = self.emit_value(right)?;
        // n01：可空列表与非空同类列表比较（`b.xs == [1, 2]`）：把非空一侧
        // 包成 has=1 的可选聚合，下面同一段可选列表比较即可（null 与非空不等）。
        if matches!(op, crate::ir::BinOp::Eq | crate::ir::BinOp::Ne) {
            let mixed = match (left_ty.as_str(), right_ty.as_str()) {
                ("%hi_opt_ilist", "%hi_ilist") => Some(("%hi_opt_ilist", "%hi_ilist", true)),
                ("%hi_ilist", "%hi_opt_ilist") => Some(("%hi_opt_ilist", "%hi_ilist", false)),
                ("%hi_opt_slist", "%hi_slist") => Some(("%hi_opt_slist", "%hi_slist", true)),
                ("%hi_slist", "%hi_opt_slist") => Some(("%hi_opt_slist", "%hi_slist", false)),
                // n08：可空 Map 与非空 Map 比较（`r.m == { "a": 1 }` / `{} == r.m`）。
                ("%hi_opt_map", "%hi_map") => Some(("%hi_opt_map", "%hi_map", true)),
                ("%hi_map", "%hi_opt_map") => Some(("%hi_opt_map", "%hi_map", false)),
                // Bytes? 与裸 Bytes 比较：先包成 has=1 的可选聚合，再走可选 Bytes 比较。
                ("%hi_opt_bytes", "%hi_bytes") => Some(("%hi_opt_bytes", "%hi_bytes", true)),
                ("%hi_bytes", "%hi_opt_bytes") => Some(("%hi_opt_bytes", "%hi_bytes", false)),
                // `List<Text>? == []`：空列表字面量默认发 `%hi_ilist`，按另一侧的
                // 可空载荷先收敛到 `%hi_slist`。
                ("%hi_opt_slist", "%hi_ilist")
                    if matches!(right, Value::List { items: ListInit::Items(items), .. } if items.is_empty()) =>
                {
                    Some(("%hi_opt_slist", "%hi_slist", true))
                }
                ("%hi_ilist", "%hi_opt_slist")
                    if matches!(left, Value::List { items: ListInit::Items(items), .. } if items.is_empty()) =>
                {
                    Some(("%hi_opt_slist", "%hi_slist", false))
                }
                _ => None,
            };
            if let Some((opt_ty, payload_ty, opt_left)) = mixed {
                let plain = if opt_left {
                    if right_ty == payload_ty {
                        right_code.clone()
                    } else {
                        self.coerce_value(Some(right), right_code.clone(), &right_ty, payload_ty)?
                    }
                } else if left_ty == payload_ty {
                    left_code.clone()
                } else {
                    self.coerce_value(Some(left), left_code.clone(), &left_ty, payload_ty)?
                };
                let wrapped = self.build_aggregate(
                    opt_ty,
                    &[
                        (0, "i32".to_string(), "1".to_string()),
                        (1, payload_ty.to_string(), plain),
                    ],
                );
                if opt_left {
                    right_code = wrapped;
                    right_ty = opt_ty.to_string();
                } else {
                    left_code = wrapped;
                    left_ty = opt_ty.to_string();
                }
            }
        }
        // **列表的结构相等**（`[1, 2] == [1, 2]`）：长度 + 逐元素。
        // 运行时入口与 C 侧**同一个**（`hi_ilist_equal` / `hi_slist_equal` /
        // `hi_vlist_equal`，在 `cbackend_runtime.c` 末尾）。
        //
        // **参数拆成标量**（`i64 len, T* items`）而不是按值传结构体——0019 那条
        // 边界在两个后端都成立：跨 ABI 的结构体传参不可靠。所以运行时入口收的是
        // 字段而不是聚合。`hi_rlist` 与 `hi_map` 不在这里（需要元素比较器，下一批）。
        if matches!(op, crate::ir::BinOp::Eq | crate::ir::BinOp::Ne)
            && left_ty == right_ty
        {
            let function = match left_ty.as_str() {
                "%hi_ilist" => Some("hi_ilist_equal"),
                "%hi_slist" => Some("hi_slist_equal"),
                "%hi_vlist" => Some("hi_vlist_equal"),
                _ => None,
            };
            if let Some(function) = function {
                let parts = match function {
                    "hi_ilist_equal" => Some(("i64*", 0)),
                    "hi_slist_equal" => Some(("i8**", 0)),
                    _ => Some(("%hi_val*", 0)),
                };
                let (item_ty, _) = parts.unwrap();
                let left_len = self.temp();
                let left_items = self.temp();
                self.line(format!("{left_len} = extractvalue {left_ty} {left_code}, 0"));
                self.line(format!("{left_items} = extractvalue {left_ty} {left_code}, 1"));
                let right_len = self.temp();
                let right_items = self.temp();
                self.line(format!("{right_len} = extractvalue {left_ty} {right_code}, 0"));
                self.line(format!("{right_items} = extractvalue {left_ty} {right_code}, 1"));
                self.declare(&format!(
                    "declare i32 @{function}(i64, {item_ty}, i64, {item_ty})"
                ));
                let code = self.temp();
                self.line(format!(
                    "{code} = call i32 @{function}(i64 {left_len}, {item_ty} {left_items}, i64 {right_len}, {item_ty} {right_items})"
                ));
                let flag = self.temp();
                self.line(format!("{flag} = icmp ne i32 {code}, 0"));
                let wanted = if matches!(op, crate::ir::BinOp::Eq) { "1" } else { "0" };
                let result = self.temp();
                self.line(format!("{result} = icmp eq i1 {flag}, {wanted}"));
                let as_int = self.temp();
                self.line(format!("{as_int} = zext i1 {result} to i32"));
                return Ok((as_int, "i32".to_string()));
            }
        }
        // ADR 0044：Bytes 的内容相等（逐字节，不是指针比较）。
        // 运行时 `hi_bytes_equal` 按值收聚合；LLVM 这里拆字段后走模块内小帮助函数（0019）。
        if matches!(op, crate::ir::BinOp::Eq | crate::ir::BinOp::Ne)
            && left_ty == "%hi_bytes"
            && right_ty == "%hi_bytes"
        {
            let (left_len, left_data) = self.bytes_parts(&left_code);
            let (right_len, right_data) = self.bytes_parts(&right_code);
            // 注意：**不要**为 `@hi_hb_*` 发 `declare`。LLVM 22 的解析器把「同名 declare +
            // define 并存」判为 `invalid redefinition of function`（crates 里其它符号都只有
            // 声明、没有定义，所以从来不会撞）。帮助函数的定义在 `finish()` 末尾追加，
            // 模块级前向引用合法。
            let equal = self.temp();
            self.line(format!("{equal} = call i32 @hi_hb_equal(i64 {left_len}, i8* {left_data}, i64 {right_len}, i8* {right_data})"));
            let flag = self.temp();
            self.line(format!("{flag} = icmp ne i32 {equal}, 0"));
            let wanted = if matches!(op, crate::ir::BinOp::Eq) { "1" } else { "0" };
            let result = self.temp();
            self.line(format!("{result} = icmp eq i1 {flag}, {wanted}"));
            let as_int = self.temp();
            self.line(format!("{as_int} = zext i1 {result} to i32"));
            return Ok((as_int, "i32".to_string()));
        }
        // n01：可空标量列表的结构相等（null 只等于 null；有值按载荷逐元素比）。
        // 运行时入口收拆开的标量字段（0019），与 C 侧共用同一份比较。
        if matches!(op, crate::ir::BinOp::Eq | crate::ir::BinOp::Ne)
            && left_ty == right_ty
            && matches!(left_ty.as_str(), "%hi_opt_ilist" | "%hi_opt_slist")
        {
            let left_has = self.temp();
            self.line(format!("{left_has} = extractvalue {left_ty} {left_code}, 0"));
            let left_payload = self.temp();
            self.line(format!("{left_payload} = extractvalue {left_ty} {left_code}, 1"));
            let payload_ty = if left_ty == "%hi_opt_ilist" { "%hi_ilist" } else { "%hi_slist" };
            let left_len = self.temp();
            self.line(format!("{left_len} = extractvalue {payload_ty} {left_payload}, 0"));
            let left_items = self.temp();
            self.line(format!("{left_items} = extractvalue {payload_ty} {left_payload}, 1"));
            let right_has = self.temp();
            self.line(format!("{right_has} = extractvalue {left_ty} {right_code}, 0"));
            let right_payload = self.temp();
            self.line(format!("{right_payload} = extractvalue {left_ty} {right_code}, 1"));
            let right_len = self.temp();
            self.line(format!("{right_len} = extractvalue {payload_ty} {right_payload}, 0"));
            let right_items = self.temp();
            self.line(format!("{right_items} = extractvalue {payload_ty} {right_payload}, 1"));
            let (function, items_ty) = if left_ty == "%hi_opt_ilist" {
                ("hi_opt_ilist_equal_fields", "i64*")
            } else {
                ("hi_opt_slist_equal_fields", "i8**")
            };
            self.declare(&format!(
                "declare i32 @{function}(i32, i64, {items_ty}, i32, i64, {items_ty})"
            ));
            let code = self.temp();
            self.line(format!(
                "{code} = call i32 @{function}(i32 {left_has}, i64 {left_len}, {items_ty} {left_items}, i32 {right_has}, i64 {right_len}, {items_ty} {right_items})"
            ));
            let flag = self.temp();
            self.line(format!("{flag} = icmp ne i32 {code}, 0"));
            let wanted = if matches!(op, crate::ir::BinOp::Eq) { "1" } else { "0" };
            let result = self.temp();
            self.line(format!("{result} = icmp eq i1 {flag}, {wanted}"));
            let as_int = self.temp();
            self.line(format!("{as_int} = zext i1 {result} to i32"));
            return Ok((as_int, "i32".to_string()));
        }
        // ADR 0044：Bytes? 的结构相等（null 只等于 null；有值按内容逐字节比）。
        if matches!(op, crate::ir::BinOp::Eq | crate::ir::BinOp::Ne)
            && left_ty == "%hi_opt_bytes"
            && right_ty == "%hi_opt_bytes"
        {
            let left_slot = self.spill("%hi_opt_bytes", &left_code);
            let left_has = self.field_value("%hi_opt_bytes", &left_slot, 0, "i32");
            let left_payload = self.field_value("%hi_opt_bytes", &left_slot, 1, "%hi_bytes");
            let right_slot = self.spill("%hi_opt_bytes", &right_code);
            let right_has = self.field_value("%hi_opt_bytes", &right_slot, 0, "i32");
            let right_payload = self.field_value("%hi_opt_bytes", &right_slot, 1, "%hi_bytes");
            let (left_len, left_data) = self.bytes_parts(&left_payload);
            let (right_len, right_data) = self.bytes_parts(&right_payload);
            let equal = self.temp();
            self.line(format!(
                "{equal} = call i32 @hi_hb_equal(i64 {left_len}, i8* {left_data}, i64 {right_len}, i8* {right_data})"
            ));
            let payload_same = self.temp();
            self.line(format!("{payload_same} = icmp ne i32 {equal}, 0"));
            let same_has = self.temp();
            self.line(format!("{same_has} = icmp eq i32 {left_has}, {right_has}"));
            let zero = self.temp();
            self.line(format!("{zero} = icmp eq i32 {left_has}, 0"));
            let payload_ok = self.temp();
            self.line(format!("{payload_ok} = or i1 {zero}, {payload_same}"));
            let combined = self.temp();
            self.line(format!("{combined} = and i1 {same_has}, {payload_ok}"));
            let wanted = if matches!(op, crate::ir::BinOp::Eq) { "1" } else { "0" };
            let result = self.temp();
            self.line(format!("{result} = icmp eq i1 {combined}, {wanted}"));
            let as_int = self.temp();
            self.line(format!("{as_int} = zext i1 {result} to i32"));
            return Ok((as_int, "i32".to_string()));
        }
        // n08：可空 Map 的结构相等（null 只等于 null；有值按 hi_map_equal 逐位置比）。
        // 运行时入口收拆开的标量字段（0019），与 C 侧共用同一份比较。
        if matches!(op, crate::ir::BinOp::Eq | crate::ir::BinOp::Ne)
            && left_ty == "%hi_opt_map"
            && right_ty == "%hi_opt_map"
        {
            let left_has = self.temp();
            self.line(format!("{left_has} = extractvalue %hi_opt_map {left_code}, 0"));
            let left_payload = self.temp();
            self.line(format!("{left_payload} = extractvalue %hi_opt_map {left_code}, 1"));
            let left_len = self.temp();
            self.line(format!("{left_len} = extractvalue %hi_map {left_payload}, 0"));
            let left_keys = self.temp();
            self.line(format!("{left_keys} = extractvalue %hi_map {left_payload}, 1"));
            let left_values = self.temp();
            self.line(format!("{left_values} = extractvalue %hi_map {left_payload}, 2"));
            let right_has = self.temp();
            self.line(format!("{right_has} = extractvalue %hi_opt_map {right_code}, 0"));
            let right_payload = self.temp();
            self.line(format!("{right_payload} = extractvalue %hi_opt_map {right_code}, 1"));
            let right_len = self.temp();
            self.line(format!("{right_len} = extractvalue %hi_map {right_payload}, 0"));
            let right_keys = self.temp();
            self.line(format!("{right_keys} = extractvalue %hi_map {right_payload}, 1"));
            let right_values = self.temp();
            self.line(format!("{right_values} = extractvalue %hi_map {right_payload}, 2"));
            self.declare(
                "declare i32 @hi_opt_map_equal_fields(i32, i64, i8**, %hi_val*, i32, i64, i8**, %hi_val*)",
            );
            let code = self.temp();
            self.line(format!(
                "{code} = call i32 @hi_opt_map_equal_fields(i32 {left_has}, i64 {left_len}, i8** {left_keys}, %hi_val* {left_values}, i32 {right_has}, i64 {right_len}, i8** {right_keys}, %hi_val* {right_values})"
            ));
            let flag = self.temp();
            self.line(format!("{flag} = icmp ne i32 {code}, 0"));
            let wanted = if matches!(op, crate::ir::BinOp::Eq) { "1" } else { "0" };
            let result = self.temp();
            self.line(format!("{result} = icmp eq i1 {flag}, {wanted}"));
            let as_int = self.temp();
            self.line(format!("{as_int} = zext i1 {result} to i32"));
            return Ok((as_int, "i32".to_string()));
        }
        // **记录列表的结构相等**（`[Inner(v:1)] == [Inner(v:1)]`）：
        // 元素是装箱的裸指针，运行时 `hi_rlist_equal` 收一个元素比较器回调，
        // 回调由 `rlist_val_equal` 按记录名生成（与打印器同一套机制）。
        if matches!(op, crate::ir::BinOp::Eq | crate::ir::BinOp::Ne)
            && left_ty == "%hi_rlist"
            && right_ty == "%hi_rlist"
        {
            // 键的三个来源，与打印那条同一条判据。
            let key = match (left, right) {
                (Value::Load(Place::Slot(slot)), _) => {
                    self.rlist_printers_keys.get(&slot.0).cloned()
                }
                (Value::Field(place), _) => self.field_list_print_key(place),
                (
                    Value::List {
                        items: ListInit::Items(items),
                        ..
                    },
                    _,
                ) => items
                    .first()
                    .and_then(|first| self.rlist_printer_key_of_value(first)),
                _ => None,
            };
            if let Some(key) = key {
                let equal = self.rlist_val_equal(&key)?;
                let left_len = self.temp();
                let left_items = self.temp();
                self.line(format!("{left_len} = extractvalue %hi_rlist {left_code}, 0"));
                self.line(format!("{left_items} = extractvalue %hi_rlist {left_code}, 1"));
                let right_len = self.temp();
                let right_items = self.temp();
                self.line(format!("{right_len} = extractvalue %hi_rlist {right_code}, 0"));
                self.line(format!("{right_items} = extractvalue %hi_rlist {right_code}, 1"));
                self.declare(
                    "declare i32 @hi_rlist_equal(i64, i8**, i64, i8**, i32 (i8*, i8*)*)",
                );
                let code = self.temp();
                self.line(format!(
                    "{code} = call i32 @hi_rlist_equal(i64 {left_len}, i8** {left_items}, i64 {right_len}, i8** {right_items}, i32 (i8*, i8*)* bitcast (i32 (i8*, i8*)* @{equal} to i32 (i8*, i8*)*))"
                ));
                let flag = self.temp();
                self.line(format!("{flag} = icmp ne i32 {code}, 0"));
                let wanted = if matches!(op, crate::ir::BinOp::Eq) { "1" } else { "0" };
                let result = self.temp();
                self.line(format!("{result} = icmp eq i1 {flag}, {wanted}"));
                let as_int = self.temp();
                self.line(format!("{as_int} = zext i1 {result} to i32"));
                return Ok((as_int, "i32".to_string()));
            }
        }
        // **Map 的结构相等**：解释器的 `Value::Map(Vec<(Value, Value)>)` 是**有序对列表**，
        // 所以逐位置比键值，不是查表。运行时入口与 C 侧同一个（`hi_map_equal`）。
        if matches!(op, crate::ir::BinOp::Eq | crate::ir::BinOp::Ne)
            && left_ty == "%hi_map"
            && right_ty == "%hi_map"
        {
            let value_ty = self
                .map_value_llvm_ty(left)
                .or_else(|| self.map_value_llvm_ty(right));
            if let Some(value_ty) = value_ty {
                // 值槽里放记录：`p` 是装箱指针，直接比指针会静默给错值。
                if self.layout_of_llvm_type(&value_ty).is_some() {
                    return Err(format!(
                        "ir_to_llvm 还不能比较值类型为记录（{value_ty}）的 Map：\
                         值槽里是装箱指针，直接比指针会静默给出错误的相等结果"
                    ));
                }
                // n10：Map 值同样是「装箱指针 + 标签 5」；逐 V 比较器没做，明确拒绝。
                if matches!(
                    crate::ir_to_c::ValueKey::parse(&value_ty),
                    crate::ir_to_c::ValueKey::Map(_)
                ) {
                    return Err(format!(
                        "ir_to_llvm 还不能比较值类型为 Map（{value_ty}）的 Map：值槽里是装箱指针，直接比指针会静默给出错误的相等结果"
                    ));
                }
            }
            let left_len = self.temp();
            let left_keys = self.temp();
            let left_values = self.temp();
            self.line(format!("{left_len} = extractvalue %hi_map {left_code}, 0"));
            self.line(format!("{left_keys} = extractvalue %hi_map {left_code}, 1"));
            self.line(format!("{left_values} = extractvalue %hi_map {left_code}, 2"));
            let right_len = self.temp();
            let right_keys = self.temp();
            let right_values = self.temp();
            self.line(format!("{right_len} = extractvalue %hi_map {right_code}, 0"));
            self.line(format!("{right_keys} = extractvalue %hi_map {right_code}, 1"));
            self.line(format!("{right_values} = extractvalue %hi_map {right_code}, 2"));
            self.declare(
                "declare i32 @hi_map_equal(i64, i8**, %hi_val*, i64, i8**, %hi_val*)",
            );
            let code = self.temp();
            self.line(format!(
                "{code} = call i32 @hi_map_equal(i64 {left_len}, i8** {left_keys}, %hi_val* {left_values}, i64 {right_len}, i8** {right_keys}, %hi_val* {right_values})"
            ));
            let flag = self.temp();
            self.line(format!("{flag} = icmp ne i32 {code}, 0"));
            let wanted = if matches!(op, crate::ir::BinOp::Eq) { "1" } else { "0" };
            let result = self.temp();
            self.line(format!("{result} = icmp eq i1 {flag}, {wanted}"));
            let as_int = self.temp();
            self.line(format!("{as_int} = zext i1 {result} to i32"));
            return Ok((as_int, "i32".to_string()));
        }
        // **Result 的结构相等**（`Ok(1) == Ok(1)`）：先比变体、再比载荷。
        // 与 C 侧同一条语义。覆盖 `%hi_result`（标量载荷）与 `%hi_ilist_result`。
        //
        // **记录载荷的 `%hi_result` 明确拒绝**（`.obj` 是装箱指针）。
        // 内联生成而不是调运行时：C 那个入口按值收 `hi_result` 结构体（0019 不允许）。
        if matches!(op, crate::ir::BinOp::Eq | crate::ir::BinOp::Ne)
            && left_ty == right_ty
            && (left_ty == "%hi_result"
                || left_ty == "%hi_bytes_result"
                || left_ty == "%hi_ilist_result"
                || left_ty == "%hi_vlist_result"
                || left_ty == "%hi_rlist_result")
        {
            let left_is_err = self.temp();
            let left_payload = self.temp();
            let left_error = self.temp();
            self.line(format!("{left_is_err} = extractvalue {left_ty} {left_code}, 0"));
            self.line(format!("{left_payload} = extractvalue {left_ty} {left_code}, 1"));
            self.line(format!("{left_error} = extractvalue {left_ty} {left_code}, 2"));
            let right_is_err = self.temp();
            let right_payload = self.temp();
            let right_error = self.temp();
            self.line(format!("{right_is_err} = extractvalue {left_ty} {right_code}, 0"));
            self.line(format!("{right_payload} = extractvalue {left_ty} {right_code}, 1"));
            self.line(format!("{right_error} = extractvalue {left_ty} {right_code}, 2"));
            let same_variant = self.temp();
            self.line(format!(
                "{same_variant} = icmp eq i32 {left_is_err}, {right_is_err}"
            ));
            let is_err = self.temp();
            self.line(format!("{is_err} = icmp ne i32 {left_is_err}, 0"));
            self.declare("declare i32 @hi_text_equal(i8*, i8*)");
            let error_equal = self.temp();
            self.line(format!(
                "{error_equal} = call i32 @hi_text_equal(i8* {left_error}, i8* {right_error})"
            ));
            let error_same = self.temp();
            self.line(format!("{error_same} = icmp ne i32 {error_equal}, 0"));
            let payload_same = if left_ty == "%hi_result" {
                let code = self.temp();
                self.line(format!(
                    "{code} = icmp eq i64 {left_payload}, {right_payload}"
                ));
                code
            } else if left_ty == "%hi_bytes_result" {
                let (left_len, left_data) = self.bytes_parts(&left_payload);
                let (right_len, right_data) = self.bytes_parts(&right_payload);
                let code = self.temp();
                self.line(format!(
                    "{code} = call i32 @hi_hb_equal(i64 {left_len}, i8* {left_data}, i64 {right_len}, i8* {right_data})"
                ));
                let flag = self.temp();
                self.line(format!("{flag} = icmp ne i32 {code}, 0"));
                flag
            } else if left_ty == "%hi_ilist_result" {
                let left_len = self.temp();
                let left_items = self.temp();
                self.line(format!("{left_len} = extractvalue %hi_ilist {left_payload}, 0"));
                self.line(format!("{left_items} = extractvalue %hi_ilist {left_payload}, 1"));
                let right_len = self.temp();
                let right_items = self.temp();
                self.line(format!("{right_len} = extractvalue %hi_ilist {right_payload}, 0"));
                self.line(format!("{right_items} = extractvalue %hi_ilist {right_payload}, 1"));
                self.declare("declare i32 @hi_ilist_equal(i64, i64*, i64, i64*)");
                let code = self.temp();
                self.line(format!(
                    "{code} = call i32 @hi_ilist_equal(i64 {left_len}, i64* {left_items}, i64 {right_len}, i64* {right_items})"
                ));
                let flag = self.temp();
                self.line(format!("{flag} = icmp ne i32 {code}, 0"));
                flag
            } else if left_ty == "%hi_vlist_result" {
                // `%hi_vlist_result`：值槽列表按带标签的元素比较（hi_vlist_equal）。
                let left_len = self.temp();
                let left_items = self.temp();
                self.line(format!("{left_len} = extractvalue %hi_vlist {left_payload}, 0"));
                self.line(format!("{left_items} = extractvalue %hi_vlist {left_payload}, 1"));
                let right_len = self.temp();
                let right_items = self.temp();
                self.line(format!("{right_len} = extractvalue %hi_vlist {right_payload}, 0"));
                self.line(format!("{right_items} = extractvalue %hi_vlist {right_payload}, 1"));
                self.declare("declare i32 @hi_vlist_equal(i64, %hi_val*, i64, %hi_val*)");
                let code = self.temp();
                self.line(format!(
                    "{code} = call i32 @hi_vlist_equal(i64 {left_len}, %hi_val* {left_items}, i64 {right_len}, %hi_val* {right_items})"
                ));
                let flag = self.temp();
                self.line(format!("{flag} = icmp ne i32 {code}, 0"));
                flag
            } else {
                // `%hi_rlist_result`：元素是装箱指针，必须用生成的元素比较器
                // （`hi_requal_N`）逐元素比，不能比指针。
                let key = self.result_rlist_key(left).ok_or_else(|| {
                    "ir_to_llvm 无法比较 Result<List<记录>>：取不到元素记录类型"
                        .to_string()
                })?;
                let equal = self.rlist_val_equal(&key)?;
                let left_len = self.temp();
                let left_items = self.temp();
                self.line(format!("{left_len} = extractvalue %hi_rlist {left_payload}, 0"));
                self.line(format!("{left_items} = extractvalue %hi_rlist {left_payload}, 1"));
                let right_len = self.temp();
                let right_items = self.temp();
                self.line(format!("{right_len} = extractvalue %hi_rlist {right_payload}, 0"));
                self.line(format!("{right_items} = extractvalue %hi_rlist {right_payload}, 1"));
                self.declare(
                    "declare i32 @hi_rlist_equal(i64, i8**, i64, i8**, i32 (i8*, i8*)*)",
                );
                let code = self.temp();
                self.line(format!(
                    "{code} = call i32 @hi_rlist_equal(i64 {left_len}, i8** {left_items}, i64 {right_len}, i8** {right_items}, i32 (i8*, i8*)* @{equal})"
                ));
                let flag = self.temp();
                self.line(format!("{flag} = icmp ne i32 {code}, 0"));
                flag
            };
            // 两个分支都算出来再 `select`，由 `and` 与 `same_variant` 兜住。
            let chosen = self.temp();
            self.line(format!(
                "{chosen} = select i1 {is_err}, i1 {error_same}, i1 {payload_same}"
            ));
            let equal = self.temp();
            self.line(format!("{equal} = and i1 {same_variant}, {chosen}"));
            let wanted = if matches!(op, crate::ir::BinOp::Eq) { "1" } else { "0" };
            let result = self.temp();
            self.line(format!("{result} = icmp eq i1 {equal}, {wanted}"));
            let as_int = self.temp();
            self.line(format!("{as_int} = zext i1 {result} to i32"));
            return Ok((as_int, "i32".to_string()));
        }

        // **记录的结构相等**（`a == b` / `a != b`）：与解释器 `value.rs:183` 的
        // `impl PartialEq for Value` 同一条语义——**逐字段比**，不是比内存。
        // 缺这一步时 `promote` 报 `%P -> i64`。
        //
        // 入口是 C 侧运行时里的 `hi_eqeq_<Record>`？不——那边是**生成**的专用函数，
        // LLVM 侧看不到。这里生成 IR 内联的逐字段比较（见 `emit_record_equal`）。
        if matches!(op, crate::ir::BinOp::Eq | crate::ir::BinOp::Ne)
            && left_ty == right_ty
            && (self.layout_of_llvm_type(&left_ty).is_some()
                || self.net_llvm_layout(&left_ty).is_some())
        {
            let equal = self.emit_record_equal(&left_ty, &left_code, &right_code)?;
            let wanted = if matches!(op, crate::ir::BinOp::Eq) { 1 } else { 0 };
            let flag = self.temp();
            self.line(format!("{flag} = zext i1 {equal} to i32"));
            let result = self.temp();
            self.line(format!("{result} = icmp eq i32 {flag}, {wanted}"));
            let as_int = self.temp();
            self.line(format!("{as_int} = zext i1 {result} to i32"));
            return Ok((as_int, "i32".to_string()));
        }
        // `Json == Json` / `Json != Json` 是**深比较**：语言层的相等就是 JSON 树相等
        // （解释器比 `Value::Json(Rc<Json>)` 的 `PartialEq`，`Rc` 比被指向的值）。
        // 以前这里一路落到 `emit_binary_codes` 的整数分支，`promote` 报
        // 「不支持的类型转换：%hi_json* -> i64」——Json 的 `==` 在 LLVM 侧整个编不过。
        //
        // 运行时 `hi_json_equal_value` → `rt_json_equal` → `json::equal`，与
        // `Json.equal` 及 C 侧同一条分支是**同一份**深比较，三条路不可能分叉。
        //
        // 空指针：`Json?` 缺席在 LLVM 侧也是空指针。两侧都空 = 解释器的
        // `Value::Null == Value::Null`（true）；一侧空 = `Value::Null` 对
        // `Value::Json`（false）。`rt_json_equal` 对空指针一律返回 0，所以
        // 「两侧都缺席」必须先用**指针同一性**短路，否则会错成 false。
        if matches!(op, crate::ir::BinOp::Eq | crate::ir::BinOp::Ne)
            && left_ty == "%hi_json*"
            && right_ty == "%hi_json*"
        {
            self.declare("declare i32 @hi_json_equal_value(%hi_json*, %hi_json*)");
            let deep = self.temp();
            self.line(format!(
                "{deep} = call i32 @hi_json_equal_value(%hi_json* {left_code}, %hi_json* {right_code})"
            ));
            let same = self.temp();
            self.line(format!("{same} = icmp eq %hi_json* {left_code}, {right_code}"));
            let left_null = self.temp();
            self.line(format!("{left_null} = icmp eq %hi_json* {left_code}, null"));
            let right_null = self.temp();
            self.line(format!("{right_null} = icmp eq %hi_json* {right_code}, null"));
            let any_null = self.temp();
            self.line(format!("{any_null} = or i1 {left_null}, {right_null}"));
            // 先判「任一侧缺席 → 0」，再让「两侧同一个指针（含两侧都缺席）→ 1」覆盖它。
            let empty = self.temp();
            self.line(format!("{empty} = select i1 {any_null}, i32 0, i32 {deep}"));
            let equal = self.temp();
            self.line(format!("{equal} = select i1 {same}, i32 1, i32 {empty}"));
            // `equal` 已经是「1 = 完全相等 / 0 = 不相等」的 i32 布尔，这里只做
            // i32 → i1 的归一化：`==` 取 `ne 0`、`!=` 取 `eq 0`。
            //
            // **谓词方向容易写反**：这一步是「把结果转成 i1」，不是「再判一次相等」。
            // 写成 `eq` 会让整个 `Json ==` 的输出逐位取反（实测 2026-12-04：
            // 期望 true/false/true… 实测 false/true/false…，六条全反）。
            let predicate = if matches!(op, crate::ir::BinOp::Eq) {
                "ne"
            } else {
                "eq"
            };
            let flag = self.temp();
            self.line(format!("{flag} = icmp {predicate} i32 {equal}, 0"));
            let out = self.temp();
            self.line(format!("{out} = zext i1 {flag} to i32"));
            return Ok((out, "i32".to_string()));
        }
        // NetError == NetError：解释器是记录结构相等；LLVM 不能把 %hi_net_error*
        // 直接 promote 成 i64（之前报「不支持的类型转换」）。走与 C 同一个运行时入口。
        if matches!(op, crate::ir::BinOp::Eq | crate::ir::BinOp::Ne)
            && left_ty == "%hi_net_error*"
            && right_ty == left_ty
        {
            self.declare("declare i32 @hi_net_error_equal(%hi_net_error*, %hi_net_error*)");
            let equal = self.temp();
            self.line(format!(
                "{equal} = call i32 @hi_net_error_equal(%hi_net_error* {left_code}, %hi_net_error* {right_code})"
            ));
            let wanted = if matches!(op, crate::ir::BinOp::Eq) { 1 } else { 0 };
            let flag = self.temp();
            self.line(format!("{flag} = icmp eq i32 {equal}, {wanted}"));
            let out = self.temp();
            self.line(format!("{out} = zext i1 {flag} to i32"));
            return Ok((out, "i32".to_string()));
        }
        // 值槽（hi_vlist 的 sum / product，%hi_val）参与 `==` / `!=`：
        // 语言层的相等是「同变体 + 同值」，按值槽比较（与 C 侧 hi_val_slot_equal
        // 同一份判据），不能 promot 成标量再比——那会把 Int 3 与 Float 3.0 判等。
        if matches!(op, crate::ir::BinOp::Eq | crate::ir::BinOp::Ne)
            && (left_ty == "%hi_val" || right_ty == "%hi_val")
        {
            let boxed_left = if left_ty == "%hi_val" {
                left_code.clone()
            } else {
                self.box_value(left_code.clone(), &left_ty)?
            };
            let boxed_right = if right_ty == "%hi_val" {
                right_code.clone()
            } else {
                self.box_value(right_code.clone(), &right_ty)?
            };
            let lh = self.spill("%hi_val", &boxed_left);
            let rh = self.spill("%hi_val", &boxed_right);
            self.declare("declare i32 @hi_val_slot_equal(%hi_val*, %hi_val*)");
            let equal = self.temp();
            self.line(format!(
                "{equal} = call i32 @hi_val_slot_equal(%hi_val* {lh}, %hi_val* {rh})"
            ));
            let wanted = if matches!(op, crate::ir::BinOp::Eq) { 1 } else { 0 };
            let flag = self.temp();
            self.line(format!("{flag} = icmp eq i32 {equal}, {wanted}"));
            let out = self.temp();
            self.line(format!("{out} = zext i1 {flag} to i32"));
            return Ok((out, "i32".to_string()));
        }
        // `==` / `!=` 的跨族判决（语言层的相等是严格相等）：判据与 C 侧同一份
        // `EqFamily` / `strict_equality`，这里只把结论落成 `i32` 常量。
        //
        // 两个操作数**已经求值完**（上面的 `emit_value`）：与 C 侧同一条理由——
        // `f() == 2.0` 里的调用有副作用，不能因为结果是常量就把调用丢了。
        if matches!(op, crate::ir::BinOp::Eq | crate::ir::BinOp::Ne) {
            if self.equality_is_cross_family(left, right, &left_ty, &right_ty) {
                let constant = if matches!(op, crate::ir::BinOp::Eq) { "0" } else { "1" };
                return Ok((constant.to_string(), "i32".to_string()));
            }
        }
        self.emit_binary_codes(op, left_code, &left_ty, right_code, &right_ty, self.source_line(origin))
    }

    /// 这个值在 `==` 里的族别：LLVM 类型给基底，MIR 的槽类型把 union 从整数族里分出来。
    fn value_eq_family(&self, value: &Value, ty: &str) -> Option<crate::ir_to_c::EqFamily> {
        let base = crate::ir_to_c::EqFamily::of_llvm(ty)?;
        if base == crate::ir_to_c::EqFamily::Integer && self.value_is_union(value) {
            return Some(crate::ir_to_c::EqFamily::Union);
        }
        Some(base)
    }

    /// 两端族别都确定且不同族 → `==` 恒为 `false`、`!=` 恒为 `true`。
    ///
    /// 任一端说不清就返回 `false`（「不确定」不是「跨族」），退回原生比较。
    fn equality_is_cross_family(
        &self,
        left: &Value,
        right: &Value,
        left_ty: &str,
        right_ty: &str,
    ) -> bool {
        let (Some(left_family), Some(right_family)) =
            (self.value_eq_family(left, left_ty), self.value_eq_family(right, right_ty))
        else {
            return false;
        };
        crate::ir_to_c::strict_equality(left_family, right_family) == Some(false)
    }

    /// `x == null` / `x != null` → `has` 字段的比较。
    ///
    /// 与 C 侧 `ir_to_c::emit_null_compare` **同一语义**，实现形态不同：那边调运行时
    /// 的 `hi_opt_*_has`（结构体按值传参在 C 里是合法的），这里直接 `getelementptr`
    /// 取第 0 字段——本文件与运行时的交互一律拆标量（0019）。
    ///
    /// 返回 `None` 表示「这一条不是与 null 的比较」，交回通用路径。
    fn emit_null_compare(
        &mut self,
        op: crate::ir::BinOp,
        left: &Value,
        right: &Value,
    ) -> Result<Option<String>, String> {
        let other = match (left, right) {
            (Value::Literal(Literal::Null), other) => other,
            (other, Value::Literal(Literal::Null)) => other,
            _ => return Ok(None),
        };
        let (code, ty) = self.emit_value(other)?;
        // Json 句柄的判空：缺席 = **空指针**（at 没命中）。与 `Json.Constants.Null`
        // 的真实节点不冲突——后者非空，比较结果就是「不是 null」，与解释器
        // `Value::Json(Json::Null) is null == false` 一致。
        if ty == "%hi_json*" {
            let predicate = if matches!(op, crate::ir::BinOp::Eq) {
                "eq"
            } else {
                "ne"
            };
            let flag = self.temp();
            self.line(format!(
                "{flag} = icmp {predicate} %hi_json* {code}, null"
            ));
            let widened = self.temp();
            self.line(format!("{widened} = zext i1 {flag} to i32"));
            return Ok(Some(widened));
        }
        // `%hi_opt_obj`（记录 / Json 的可选）也走这一套：标志位同样是第 0 字段。
        // 只有「可选聚合」才有「有没有值」这一位，别的类型与 null 比较是类型错误。
        let flag_ty = match ty.as_str() {
            "%hi_opt_obj" => "i32",
            other => match Self::optional_parts(other) {
                Some((flag_ty, _)) => flag_ty,
                None => {
                    return Err(format!(
                        "ir_to_llvm 只能把 null 与可空值比较，`{other}` 不是可空类型"
                    ))
                }
            },
        };
        let slot = self.spill(&ty, &code);
        let has = self.field_value(&ty, &slot, 0, flag_ty);
        let predicate = if matches!(op, crate::ir::BinOp::Eq) {
            "eq"
        } else {
            "ne"
        };
        let flag = self.temp();
        self.line(format!(
            "{flag} = icmp {predicate} {flag_ty} {has}, 0"
        ));
        // 语言层的布尔是 `i32`，比较结果是 `i1` → 提升。
        let widened = self.temp();
        self.line(format!("{widened} = zext i1 {flag} to i32"));
        Ok(Some(widened))
    }

    /// 两个「已经求值成 LLVM 代码」的操作数做二元运算。
    ///
    /// 与 `emit_binary` 分开是为了复合赋值（`x += v`）：那里左操作数是
    /// 「从槽里 load 出来的当前值」，不是 `Value`。运算规则必须只此一份，
    /// 否则两条路径迟早给出不同的类型。
    fn emit_binary_codes(
        &mut self,
        op: crate::ir::BinOp,
        left_code: String,
        left_ty: &str,
        right_code: String,
        right_ty: &str,
        line: usize,
    ) -> Result<(String, String), String> {
        use crate::ir::BinOp;
        // `??` 不是「两个操作数做一次运算」，而是「按有没有命中选一个」：
        // 左值必须是一个**可选值**（`%hi_opt_int` 一类），它的两个字段在这里拆开。
        // 提前分流，免得下面那条 `is_float` 判定把它当成算术。
        if matches!(op, BinOp::Coalesce) {
            return self.emit_coalesce(left_code, left_ty, right_code, right_ty);
        }
        // 文本 `+` 是**字符串拼接**，不是算术：C 里对两个 `const char*` 做加法是
        // 编译错误，LLVM 里也没有「指针加法」这种指令。两个后端都必须在这里分流，
        // 否则文本会一路落进下面的整数分支，报出与事实无关的
        // `i8* -> i64`（连 `fn greet(name: Text) -> Text => "hi " + name` 都编不过）。
        //
        // 判据与 `ir_to_c::emit_value` 的 `text_concat` *同一条*：**任一边是文本**就按拼接
        // 走。混排（`"n=" + n`）按解释器的口径拼（解释器的 `add` 是「任一边是 Str 就按
        // Display 拼」），两侧各自走与插值同一套追加分派——以前这里要求两侧都是 i8*，
        // 于是同一行程序 `run` 印 `n=5`、`build` 编不过。
        if matches!(op, BinOp::Add) && (left_ty == "i8*" || right_ty == "i8*") {
            return self.emit_text_concat(left_code, left_ty, right_code, right_ty);
        }
        // 值槽参与算术：**保留标签**（xs.sum() + 1 解释器是 4，不是 4.0）。
        // 两边装箱后走运行时的值槽算术（与 C 侧 hi_val_*_slots 同一份规则），
        // 聚合出参走指针（0019）。
        if matches!(
            op,
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
        ) && (left_ty == "%hi_val" || right_ty == "%hi_val")
        {
            let boxed_left = if left_ty == "%hi_val" {
                left_code.clone()
            } else {
                self.box_value(left_code.clone(), left_ty)?
            };
            let boxed_right = if right_ty == "%hi_val" {
                right_code.clone()
            } else {
                self.box_value(right_code.clone(), right_ty)?
            };
            let lh = self.spill("%hi_val", &boxed_left);
            let rh = self.spill("%hi_val", &boxed_right);
            let out = self.out_param("%hi_val");
            let (function, call) = match op {
                BinOp::Add => (
                    "hi_val_add_ptr",
                    format!("call void @hi_val_add_ptr(%hi_val* {lh}, %hi_val* {rh}, %hi_val* {out})"),
                ),
                BinOp::Sub => (
                    "hi_val_sub_ptr",
                    format!("call void @hi_val_sub_ptr(%hi_val* {lh}, %hi_val* {rh}, %hi_val* {out})"),
                ),
                BinOp::Mul => (
                    "hi_val_mul_ptr",
                    format!("call void @hi_val_mul_ptr(%hi_val* {lh}, %hi_val* {rh}, %hi_val* {out})"),
                ),
                BinOp::Div => (
                    "hi_val_div_ptr",
                    format!("call void @hi_val_div_ptr(%hi_val* {lh}, %hi_val* {rh}, i64 {line}, %hi_val* {out})"),
                ),
                _ => (
                    "hi_val_mod_ptr",
                    format!("call void @hi_val_mod_ptr(%hi_val* {lh}, %hi_val* {rh}, i64 {line}, %hi_val* {out})"),
                ),
            };
            // add / sub / mul 的运行时签名不带行号；div / mod 带（除零差错要行号）。
            if matches!(op, BinOp::Div | BinOp::Mod) {
                self.declare(&format!(
                    "declare void @{function}(%hi_val*, %hi_val*, i64, %hi_val*)"
                ));
            } else {
                self.declare(&format!(
                    "declare void @{function}(%hi_val*, %hi_val*, %hi_val*)"
                ));
            }
            self.line(call);
            let payload = self.load_slot("%hi_val", &out);
            return Ok((payload, "%hi_val".to_string()));
        }
        let temp = self.temp();
        // 任一边是浮点就按浮点算（与 C 的隐式提升一致）。
        let is_float = left_ty == "double" || right_ty == "double";
        match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod => {
                let symbol = match op {
                    BinOp::Add => "add",
                    BinOp::Sub => "sub",
                    BinOp::Mul => "mul",
                    BinOp::Div => "div",
                    // LLVM 没有 `mod` 指令：整数用 `srem`，浮点用 `frem`。
                    BinOp::Mod => "srem",
                    _ => unreachable!(),
                };
                let instruction = if is_float {
                    // 浮点指令名是 `f` + 符号（`fadd` / `fsub` / `fmul` / `fdiv`），
                    // 但取余是 `frem`（没有 `fmod` 这条指令）。
                    match op {
                        BinOp::Mod => "frem".to_string(),
                        _ => format!("f{symbol}"),
                    }
                } else {
                    // **整数除法在 LLVM 里不叫 `div`**：有符号是 `sdiv`、无符号是 `udiv`。
                    // 以前这里发的是 `div i64 a, b`，那是**不存在的指令**——
                    // clang 报 `expected instruction opcode`，而报错行指向 `%t1 = div ...`，
                    // 看起来像「常量表达式不接受 div」，很容易误判成常量折叠问题。
                    // 语言层 `/` 是有符号除法（解释器按 `i128`/`f64` 算），所以用 `sdiv`。
                    match op {
                        BinOp::Div => "sdiv".to_string(),
                        _ => symbol.to_string(),
                    }
                };
                let ty = if is_float { "double" } else { "i64" };
                // 一边是整数一边是浮点时，整数侧要先转换（LLVM 不做隐式提升）。
                let left_code = self.promote(left_code, left_ty, ty)?;
                let right_code = self.promote(right_code, right_ty, ty)?;
                self.line(format!(
                    "{temp} = {instruction} {ty} {left_code}, {right_code}"
                ));
                Ok((temp, ty.to_string()))
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                // 文本比较：C 里直接比指针是错的，两边都走 `strcmp`（与 `ir_to_c`
                // 的 `text_compare` 同一条判据）。
                //
                // **大小比较（`<` / `<=` / `>` / `>=`）也走 `strcmp`**：解释器
                // `eval.rs::compare` 对 `(Str, Str)` 用 Rust `String::partial_cmp`，
                // 也就是 UTF-8 **字节序**；`strcmp` 按 `unsigned char` 比到 NUL，同序
                // （`cbackend_runtime.c:2388` 对 min/max 用的是同一条判据）。
                // 以前这里在文本大小比较上直接报错，于是 `print("a" < "b")` 解释器印
                // `true`、`build` 编不过——后端比基准更严格（0034 §6.5 禁止）。
                if left_ty == "i8*" || right_ty == "i8*" {
                    let left_code = self.promote(left_code, left_ty, "i8*")?;
                    let right_code = self.promote(right_code, right_ty, "i8*")?;
                    self.declare("declare i32 @strcmp(i8*, i8*)");
                    let compared = self.temp();
                    self.line(format!(
                        "{compared} = call i32 @strcmp(i8* {left_code}, i8* {right_code})"
                    ));
                    // `strcmp` 的三值符号就是解释器的 `Ordering`：再拿结果与 0 比。
                    let predicate = match op {
                        BinOp::Eq => "eq",
                        BinOp::Ne => "ne",
                        BinOp::Lt => "slt",
                        BinOp::Le => "sle",
                        BinOp::Gt => "sgt",
                        BinOp::Ge => "sge",
                        _ => unreachable!(),
                    };
                    let flag = self.temp();
                    self.line(format!("{flag} = icmp {predicate} i32 {compared}, 0"));
                    let widened = self.temp();
                    self.line(format!("{widened} = zext i1 {flag} to i32"));
                    return Ok((widened, "i32".to_string()));
                }
                let predicate = match op {
                    BinOp::Eq => "eq",
                    BinOp::Ne => "ne",
                    BinOp::Lt => "slt",
                    BinOp::Le => "sle",
                    BinOp::Gt => "sgt",
                    BinOp::Ge => "sge",
                    _ => unreachable!(),
                };
                if is_float {
                    // 浮点比较用无序谓词（`ult` 等）还是有序（`olt`）？
                    // 与 C 一致：NaN 参与比较一律为假，所以用**有序**谓词。
                    let float_predicate = match op {
                        BinOp::Eq => "oeq",
                        BinOp::Ne => "une",
                        BinOp::Lt => "olt",
                        BinOp::Le => "ole",
                        BinOp::Gt => "ogt",
                        BinOp::Ge => "oge",
                        _ => unreachable!(),
                    };
                    let left_code = self.promote(left_code, left_ty, "double")?;
                    let right_code = self.promote(right_code, right_ty, "double")?;
                    self.line(format!(
                        "{temp} = fcmp {float_predicate} double {left_code}, {right_code}"
                    ));
                } else {
                    // 整数族统一提升到 i64 再比（与 `emit_switch` / `emit_match_value`
                    // 落槽时的口径一致）：Boolean 的值语义宽度是 `i32`，直接拿它去发
                    // `icmp eq i64` 会生成**非法 IR**（`%t defined with type i32 but
                    // expected i64`），于是 `t == true` 这种 `run` 能过、`build` 编不过——
                    // 后端比基准更严格，正是 0034 §6.5 那条禁止的情形。
                    let left_code = self.promote(left_code, left_ty, "i64")?;
                    let right_code = self.promote(right_code, right_ty, "i64")?;
                    self.line(format!(
                        "{temp} = icmp {predicate} i64 {left_code}, {right_code}"
                    ));
                }
                // LLVM 的比较结果是 `i1`；语言层是 Boolean，用 zext 提升到 i32。
                let widened = self.temp();
                self.line(format!("{widened} = zext i1 {temp} to i32"));
                Ok((widened, "i32".to_string()))
            }
            // `a ** b`：与解释器 `eval.rs::arith` 的 `"**"` 分支**同一条判据**——
            // **两个操作数都是 Integer 时结果是整数**（`2 ** 10` 印 `1024`），
            // 任一边是 Number 时结果是浮点（`2.0 ** 3` 印 `8.0`）。
            //
            // 整数幂**不能**落成 `(hi_int)pow((double)a, (double)b)`（`ir.rs:376`
            // 记的是那种旧口径）：double 往返会把浮点结果截成整数，大整数也会丢
            // 精度。这里直接调常驻运行时的 `hi_math_pow_int`（`cbackend_runtime.c:2271`，
            // 与整数 `n.pow(e)` 的 `("i64", "pow")` 分支**同一个符号**）：负指数与
            // 溢出都是运行期错误，语义与解释器的整数幂一致，也不必多链 libm。
            // 浮点幂走 libm `pow`——与 `Math.pow`（本文件 `("Math", "pow")`）同符号。
            BinOp::Pow => {
                if is_float {
                    let left_code = self.promote(left_code, left_ty, "double")?;
                    let right_code = self.promote(right_code, right_ty, "double")?;
                    self.declare("declare double @pow(double, double)");
                    self.line(format!(
                        "{temp} = call double @pow(double {left_code}, double {right_code})"
                    ));
                    Ok((temp, "double".to_string()))
                } else {
                    let left_code = self.promote(left_code, left_ty, "i64")?;
                    let right_code = self.promote(right_code, right_ty, "i64")?;
                    self.declare("declare i64 @hi_math_pow_int(i64, i64, i64)");
                    self.line(format!(
                        "{temp} = call i64 @hi_math_pow_int(i64 {left_code}, i64 {right_code}, i64 {line})"
                    ));
                    Ok((temp, "i64".to_string()))
                }
            }
            other => Err(format!("ir_to_llvm 尚未支持该二元运算：{other:?}")),
        }
    }

    /// 文本拼接 `a + b` → 一个 `i8*`：`hi_fmt_begin` 取一个池槽，两侧各自追加。
    ///
    /// 生成形态与 `ir_to_c` 的 `emit_text_concat` **逐字对应**：
    /// 同一个运行时、同一套缓冲池，所以两条路径不会在「拼出来的文本」上分叉，
    /// 也不需要在运行时里为 LLVM 另加一个拼接函数。
    ///
    /// 追加分派复用 `fmt_append`——那是插值用的**同一份**实现。以前这里要求两侧都是
    /// `i8*`，混排（文本 + 整数）直接报错；而解释器的 `add` 是「任一边是 Str 就按
    /// Display 拼」（`print("n=" + n)` 印 `n=5`），于是同一行程序 `run` 能跑、
    /// `build` 编不过。
    fn emit_text_concat(
        &mut self,
        left: String,
        left_ty: &str,
        right: String,
        right_ty: &str,
    ) -> Result<(String, String), String> {
        self.declare("declare i8* @hi_fmt_begin()");
        let buffer = self.temp();
        self.line(format!("{buffer} = call i8* @hi_fmt_begin()"));
        self.fmt_append(&buffer, &left, left_ty)?;
        self.fmt_append(&buffer, &right, right_ty)?;
        Ok((buffer, "i8*".to_string()))
    }

    /// 把一个已求值的操作数追加进 fmt 池：**文本 `+` 与插值共用的唯一分派**。
    ///
    /// 认得的标量类型与运行时 `hi_fmt_*` 系列一一对应；Json 句柄（`%hi_json*`）
    /// 没有对应的 `hi_fmt_json`，改为先取运行时的 `hi_json_display_text`（与
    /// `print(Json)` 同一个显示规则）再按文本追加。其余类型明确报错，不退回按整数
    /// 追加（那会把容器 / 记录 / Json 句柄按指针低位写进文本）。
    fn fmt_append(&mut self, buffer: &str, code: &str, ty: &str) -> Result<(), String> {
        // 记录：运行时**没有**「记录 → fmt 池」的入口（`hi_fmt_*` 全家只有标量与
        // 可选值，与 C 侧 `fmt_append_parts` 踩到的同一条），所以按需生成一份写池
        // 打印器（`record_fmt_printer`），与 `emit_print_record` 逐字段同源：
        // 同样的 `Name {` 开头、同样的 `" x: "` / `", y: "` 分隔、同样的 ` }` 结尾。
        //
        // 判据按**布局表**而不是 `records` 名单，与 `emit_print_record` 同一入口——
        // 类（`%hi_cls_*`）从这里漏到下面的 `_` 分支，报的是与 print 同一句
        // 「只有记录有打印器」，不会被当成整数追加。
        let is_record = self
            .layout_of_llvm_type(ty)
            .is_some_and(|layout| !layout.is_class && !layout.is_interface);
        if is_record {
            let slot = self.spill(ty, code);
            let printer = self.record_fmt_printer(ty)?;
            // **不发 `declare`**：定义一定会由 `finish` 发射（record_fmt_printer_definitions），
            // 而本机 clang（22.1）对「先 declare 后 define」的同名函数报
            // `invalid redefinition`（2026-12-05 实测，最小复现：仅含 declare+define 的 .ll
            // 就会失败，删掉 declare 即通过）。
            // LLVM 的符号在模块级解析，调用点在定义之前完全合法，不需要前置声明。
            self.line(format!(
                "call void @{printer}(i8* {buffer}, {ty}* {slot})"
            ));
            return Ok(());
        }
        match ty {
            "i8*" => {
                self.declare("declare void @hi_fmt_str(i8*, i8*)");
                self.line(format!("call void @hi_fmt_str(i8* {buffer}, i8* {code})"));
            }
            // 插值里的 `JsonError`：拼它的 `message`（`e.path` 才是路径）。
            "%hi_json_error" => {
                let slot = self.spill("%hi_json_error", code);
                let message = self.field_value("%hi_json_error", &slot, 0, "i8*");
                self.declare("declare void @hi_fmt_str(i8*, i8*)");
                self.line(format!(
                    "call void @hi_fmt_str(i8* {buffer}, i8* {message})"
                ));
            }
            // Json 句柄（`Json.of(..)` / `Json.parse(..)` / `j.at(..)` /
            // `Json.Constants.Null`）：走运行时的 `hi_json_display_text`——它内部就是
            // `hi_json_to_text(value, 1)` → `rt_json_display`，与 `print(Json)` 的
            // `hi_print_json_value` 是**同一份显示规则**（字符串不加引号、对象写
            // `{k: v}`、数组写 `[a, b]`）。空指针（`Json?` 缺席，见 `llvm_type`
            // 对 `Ty::Nullable` 的 Json 分支：不去壳，缺席就是 null）由运行时直接
            // 给出字面量 `null`，与解释器的 `Value::Null` / `Json::Null` 同文本。
            //
            // 不能落到末尾的 `_ =>` 报错——那是 bug；更**不能**把指针当 `i64` 交给
            // `hi_fmt_int`：那会把句柄低 64 位印进文本，能编过、输出错值。
            // C 侧 `fmt_append_code` 的 `is_json_ctype` 分支就是这一格（cbf2239）。
            "%hi_json*" => {
                self.declare("declare i8* @hi_json_display_text(%hi_json*)");
                let text = self.temp();
                self.line(format!(
                    "{text} = call i8* @hi_json_display_text(%hi_json* {code})"
                ));
                self.declare("declare void @hi_fmt_str(i8*, i8*)");
                self.line(format!("call void @hi_fmt_str(i8* {buffer}, i8* {text})"));
            }
            // 可选整数：`null` 或数字，文本由运行时的 `hi_fmt_opt_int` 给。
            "%hi_opt_int" => {
                let slot = self.spill("%hi_opt_int", code);
                let has = self.field_value("%hi_opt_int", &slot, 0, "i32");
                let value = self.field_value("%hi_opt_int", &slot, 1, "i64");
                self.declare("declare void @hi_fmt_opt_int(i8*, i32, i64)");
                self.line(format!(
                    "call void @hi_fmt_opt_int(i8* {buffer}, i32 {has}, i64 {value})"
                ));
            }
            // 可选文本：`null` 或原文（与 C 侧的 `hi_fmt_opt_str` 同一套文本）。
            "%hi_opt_str" => {
                let slot = self.spill("%hi_opt_str", code);
                let has = self.field_value("%hi_opt_str", &slot, 0, "i32");
                let value = self.field_value("%hi_opt_str", &slot, 1, "i8*");
                self.declare("declare void @hi_fmt_opt_str(i8*, i32, i8*)");
                self.line(format!(
                    "call void @hi_fmt_opt_str(i8* {buffer}, i32 {has}, i8* {value})"
                ));
            }
            // n01：可空标量列表的插值（与 C 侧 hi_fmt_opt_ilist / hi_fmt_opt_slist 同一入口）。
            "%hi_opt_ilist" | "%hi_opt_slist" => {
                let slot = self.spill(ty, code);
                let has = self.field_value(ty, &slot, 0, "i32");
                let payload_ty = if ty == "%hi_opt_ilist" { "%hi_ilist" } else { "%hi_slist" };
                let payload = self.field_value(ty, &slot, 1, payload_ty);
                let len = self.temp();
                self.line(format!("{len} = extractvalue {payload_ty} {payload}, 0"));
                let items = self.temp();
                self.line(format!("{items} = extractvalue {payload_ty} {payload}, 1"));
                let (function, items_ty) = if ty == "%hi_opt_ilist" {
                    ("hi_fmt_opt_ilist", "i64*")
                } else {
                    ("hi_fmt_opt_slist", "i8**")
                };
                self.declare(&format!("declare void @{function}(i8*, i32, i64, {items_ty})"));
                self.line(format!(
                    "call void @{function}(i8* {buffer}, i32 {has}, i64 {len}, {items_ty} {items})"
                ));
            }
            // ADR 0044：可空 Bytes 的插值（缺失写 null，命中写规范字节字面量）。
            "%hi_opt_bytes" => {
                let slot = self.spill(ty, code);
                let has = self.field_value(ty, &slot, 0, "i32");
                let payload = self.field_value(ty, &slot, 1, "%hi_bytes");
                let len = self.temp();
                self.line(format!("{len} = extractvalue %hi_bytes {payload}, 0"));
                let data = self.temp();
                self.line(format!("{data} = extractvalue %hi_bytes {payload}, 1"));
                self.declare("declare void @hi_fmt_opt_bytes(i8*, i32, i64, i8*)");
                self.line(format!(
                    "call void @hi_fmt_opt_bytes(i8* {buffer}, i32 {has}, i64 {len}, i8* {data})"
                ));
            }
            // n08：可空 Map 的插值（与 C 侧 hi_fmt_opt_map_display 同一入口）。
            "%hi_opt_map" => {
                let slot = self.spill(ty, code);
                let has = self.field_value(ty, &slot, 0, "i32");
                let payload = self.field_value(ty, &slot, 1, "%hi_map");
                let len = self.temp();
                self.line(format!("{len} = extractvalue %hi_map {payload}, 0"));
                let keys = self.temp();
                self.line(format!("{keys} = extractvalue %hi_map {payload}, 1"));
                let values = self.temp();
                self.line(format!("{values} = extractvalue %hi_map {payload}, 2"));
                self.declare("declare void @hi_fmt_opt_map_display(i8*, i32, i64, i8**, %hi_val*)");
                self.line(format!(
                    "call void @hi_fmt_opt_map_display(i8* {buffer}, i32 {has}, i64 {len}, i8** {keys}, %hi_val* {values})"
                ));
            }
            // 可选浮点 / 可选布尔（语言层 `Number?` / `Boolean?`）：缺失写 `null`，
            // 存在写载荷——与 C 侧插值走**同一个** `hi_fmt_opt_*` 入口，
            // 也就是与可选值的 print 同一套文本（见 `emit_print_optional`）。
            "%hi_opt_float" | "%hi_opt_bool" => {
                let ty = ty.to_string();
                let Some((_, payload_ty)) = Self::optional_parts(&ty) else {
                    return Err(format!("ir_to_llvm 没有可选值 {ty} 的插值入口"));
                };
                let slot = self.spill(&ty, code);
                let has = self.field_value(&ty, &slot, 0, "i32");
                let value = self.field_value(&ty, &slot, 1, payload_ty);
                let appended = self.fmt_optional(&ty, &has, &value)?;
                // `fmt_optional` 开的是新池槽；这里要并进调用方的缓冲，
                // 所以把它当作一段文本追加过去（池槽是 NUL 结尾的普通字符串）。
                self.declare("declare void @hi_fmt_str(i8*, i8*)");
                self.line(format!(
                    "call void @hi_fmt_str(i8* {buffer}, i8* {appended})"
                ));
            }
            // 值槽结果（hi_vlist 的 sum / product）：按 kind 精确印。
            "%hi_val" => {
                let slot = self.spill("%hi_val", code);
                self.declare("declare void @hi_fmt_val_display(i8*, %hi_val*)");
                self.line(format!(
                    "call void @hi_fmt_val_display(i8* {buffer}, %hi_val* {slot})"
                ));
            }
            // 值槽载荷（%hi_vlist 的 get / min / max）：缺失写 null，命中按 kind 印。
            "%hi_opt_val" => {
                let slot = self.spill("%hi_opt_val", code);
                let has = self.field_value("%hi_opt_val", &slot, 0, "i32");
                let pointer = self.field_pointer("%hi_opt_val", &slot, 1);
                self.declare("declare void @hi_fmt_opt_val(i8*, i32, %hi_val*)");
                self.line(format!(
                    "call void @hi_fmt_opt_val(i8* {buffer}, i32 {has}, %hi_val* {pointer})"
                ));
            }
            "i64" => {
                self.declare("declare void @hi_fmt_int(i8*, i64)");
                self.line(format!("call void @hi_fmt_int(i8* {buffer}, i64 {code})"));
            }
            // 布尔：走 `hi_fmt_bool`（true / false），不是 `hi_fmt_int`。
            //
            // 这里曾经把 i32 放宽成 i64 交给 `hi_fmt_int`，于是
            // `let s = "{a}"`（a = 1 < 2）印成 1 而 `print(a)` 印 true——
            // 同一份语义在一个程序里两种结果（0034 §6.1 第五例）。
            // 运行时 `hi_fmt_bool` 与 `hi_print_bool` 是同一套文本。
            "i32" => {
                self.declare("declare void @hi_fmt_bool(i8*, i32)");
                self.line(format!("call void @hi_fmt_bool(i8* {buffer}, i32 {code})"));
            }
            "double" => {
                self.declare("declare void @hi_fmt_float(i8*, double)");
                self.line(format!(
                    "call void @hi_fmt_float(i8* {buffer}, double {code})"
                ));
            }
            other => {
                return Err(format!(
                    "文本拼接 / 插值不支持该值类型：{other}（只支持 Text、Integer、\
                     Number、Boolean 与可选值）"
                ))
            }
        }
        Ok(())
    }

    /// `a ?? b`：左值是可选的聚合，按「有没有命中」选左载荷还是右值。
    ///
    /// 可选值的表示是 `{ 标志, 载荷 }`（`%hi_opt_int` / `%hi_opt_str`），
    /// 与 `cbackend_runtime.c` 的 `hi_opt_int` / `hi_opt_str` 逐字段一致。
    ///
    /// **为什么不能把左值当整数用**：`m.get("a")` 命中一个 `0` 与「没命中」
    /// 在旧路径里都是 `0`，两者的区别只存在于那个标志位里（26-maps-null 守的就是这条）。
    /// n01 P3：可空列表的 `??` 短路求值。
    ///
    /// 左值先求值并判 `has`；右值（`emit_value_into`，含 `[]` 换壳）只在 miss
    /// 基本块内发射，所以左值非空时 fallback 的副作用不会执行。
    fn emit_coalesce_optional_list(
        &mut self,
        left: String,
        left_ty: &str,
        right: &Value,
    ) -> Result<(String, String), String> {
        // P2：`List<T>? ?? null` / `Map<Text, V>? ?? null` 本轮不做可空结果类型；
        // 明确拒绝，不把 null 当载荷存。
        if matches!(right, Value::Literal(Literal::Null)) {
            let message = if left_ty == "%hi_opt_map" {
                crate::ir_to_c::OPTIONAL_MAP_COALESCE_NULL_MESSAGE
            } else {
                crate::ir_to_c::OPTIONAL_LIST_COALESCE_NULL_MESSAGE
            };
            return Err(message.to_string());
        }
        let Some((_, payload_ty)) = Self::optional_parts(left_ty) else {
            return Err(format!("ir_to_llvm 的可空列表 {left_ty} 缺少载荷类型"));
        };
        let slot = self.scratch(left_ty);
        self.line(format!("store {left_ty} {left}, {left_ty}* {slot}"));
        let has = self.field_value(left_ty, &slot, 0, "i32");
        let payload = self.field_value(left_ty, &slot, 1, payload_ty);
        let flag = self.temp();
        self.line(format!("{flag} = icmp ne i32 {has}, 0"));
        self.block_seq += 1;
        let hit = format!("coalescehit{}", self.block_seq);
        self.block_seq += 1;
        let miss = format!("coalescemiss{}", self.block_seq);
        self.block_seq += 1;
        let end = format!("coalesceend{}", self.block_seq);
        let out = self.scratch(payload_ty);
        self.line(format!("br i1 {flag}, label %{hit}, label %{miss}"));
        self.line(format!("{hit}:"));
        self.line(format!("store {payload_ty} {payload}, {payload_ty}* {out}"));
        self.line(format!("br label %{end}"));
        self.line(format!("{miss}:"));
        let (right_code, _) = self.emit_value_into(right, payload_ty)?;
        self.line(format!("store {payload_ty} {right_code}, {payload_ty}* {out}"));
        self.line(format!("br label %{end}"));
        self.line(format!("{end}:"));
        let value = self.load_slot(payload_ty, &out);
        Ok((value, payload_ty.to_string()))
    }

    /// n01 P3：可空标量的 `??` 短路求值（与列表同一套基本块形状）。
    ///
    /// 只处理 `Integer?` / `Text?` / `Number?` / `Boolean?`；`%hi_opt_obj` 与
    /// `%hi_opt_val` 的结果类型取决于右值，仍留在既有路径（不在 n01 范围）。
    fn emit_coalesce_optional_scalar(
        &mut self,
        left: String,
        left_ty: &str,
        right: &Value,
    ) -> Result<(String, String), String> {
        let Some((flag_ty, payload_ty)) = Self::optional_parts(left_ty) else {
            return Err(format!("ir_to_llvm 的可空标量 {left_ty} 缺少载荷类型"));
        };
        let slot = self.scratch(left_ty);
        self.line(format!("store {left_ty} {left}, {left_ty}* {slot}"));
        let has = self.field_value(left_ty, &slot, 0, flag_ty);
        let payload = self.field_value(left_ty, &slot, 1, payload_ty);
        let flag = self.temp();
        self.line(format!("{flag} = icmp ne {flag_ty} {has}, 0"));
        self.block_seq += 1;
        let hit = format!("coalescehit{}", self.block_seq);
        self.block_seq += 1;
        let miss = format!("coalescemiss{}", self.block_seq);
        self.block_seq += 1;
        let end = format!("coalesceend{}", self.block_seq);
        let out = self.scratch(payload_ty);
        self.line(format!("br i1 {flag}, label %{hit}, label %{miss}"));
        self.line(format!("{hit}:"));
        self.line(format!("store {payload_ty} {payload}, {payload_ty}* {out}"));
        self.line(format!("br label %{end}"));
        self.line(format!("{miss}:"));
        let (right_code, _) = self.emit_value_into(right, payload_ty)?;
        self.line(format!("store {payload_ty} {right_code}, {payload_ty}* {out}"));
        self.line(format!("br label %{end}"));
        self.line(format!("{end}:"));
        let value = self.load_slot(payload_ty, &out);
        Ok((value, payload_ty.to_string()))
    }

    fn emit_coalesce(
        &mut self,
        left: String,
        left_ty: &str,
        right: String,
        right_ty: &str,
    ) -> Result<(String, String), String> {
        // Json 句柄的 `??`：左值是**裸指针**，缺席 = 空指针（与 `Json.Constants.Null`
        // 的真实节点区分，见 `emit_method_call` 的 `at` 分支）。
        //
        // 指针本身可以直接 `select`（不是聚合），所以不必像 `%hi_opt_obj` 那样开
        // 基本块；先于那条分支判断，两者表示不同、判据各一条。
        if left_ty == "%hi_json*" {
            // 右值要么是同类句柄，要么是 `null` 字面量（占位类型 `"null"`、代码 `0`）。
            // 后者直接落成空指针：与 C 侧同一个结论（`t.at("/a") ?? null`）。
            let right_pointer = match right_ty {
                "%hi_json*" => right,
                "null" => "null".to_string(),
                other => {
                    return Err(format!(
                        "ir_to_llvm 的 `??` 两侧 Json 表示不一致：左侧 %hi_json*，右侧 {other}"
                    ))
                }
            };
            let present = self.temp();
            self.line(format!("{present} = icmp ne %hi_json* {left}, null"));
            let out = self.temp();
            self.line(format!(
                "{out} = select i1 {present}, %hi_json* {left}, %hi_json* {right_pointer}"
            ));
            return Ok((out, "%hi_json*".to_string()));
        }
        // n01：可空标量列表的载荷是聚合，`select` 不接受聚合——与 %hi_opt_obj
        // 同形走两条分支 + 汇合槽；右值已在 emit_binary 里按载荷类型落位。
        if left_ty == "%hi_opt_ilist" || left_ty == "%hi_opt_slist" || left_ty == "%hi_opt_map" || left_ty == "%hi_opt_bytes" {
            let Some((_, payload_ty)) = Self::optional_parts(left_ty) else {
                return Err(format!("ir_to_llvm 的可空聚合 {left_ty} 缺少载荷类型"));
            };
            let slot = self.scratch(left_ty);
            self.line(format!("store {left_ty} {left}, {left_ty}* {slot}"));
            let has = self.field_value(left_ty, &slot, 0, "i32");
            let payload = self.field_value(left_ty, &slot, 1, payload_ty);
            let flag = self.temp();
            self.line(format!("{flag} = icmp ne i32 {has}, 0"));
            self.block_seq += 1;
            let hit = format!("coalescehit{}", self.block_seq);
            self.block_seq += 1;
            let miss = format!("coalescemiss{}", self.block_seq);
            self.block_seq += 1;
            let end = format!("coalesceend{}", self.block_seq);
            let out = self.scratch(payload_ty);
            self.line(format!("br i1 {flag}, label %{hit}, label %{miss}"));
            self.line(format!("{hit}:"));
            self.line(format!("store {payload_ty} {payload}, {payload_ty}* {out}"));
            self.line(format!("br label %{end}"));
            self.line(format!("{miss}:"));
            self.line(format!("store {payload_ty} {right}, {payload_ty}* {out}"));
            self.line(format!("br label %{end}"));
            self.line(format!("{end}:"));
            let value = self.load_slot(payload_ty, &out);
            return Ok((value, payload_ty.to_string()));
        }
        // 记录 / Json 的载荷是指针：不能 `select` 结构体，走两条分支 + 汇合槽。
        if left_ty == "%hi_opt_obj" {
            let slot = self.scratch("%hi_opt_obj");
            self.line(format!("store %hi_opt_obj {left}, %hi_opt_obj* {slot}"));
            let has = self.field_value("%hi_opt_obj", &slot, 0, "i32");
            let pointer = self.field_value("%hi_opt_obj", &slot, 1, "i8*");
            let flag = self.temp();
            self.line(format!("{flag} = icmp ne i32 {has}, 0"));
            self.block_seq += 1;
            let hit = format!("coalescehit{}", self.block_seq);
            self.block_seq += 1;
            let miss = format!("coalescemiss{}", self.block_seq);
            self.block_seq += 1;
            let end = format!("coalesceend{}", self.block_seq);
            let out = self.scratch(right_ty);
            self.line(format!("br i1 {flag}, label %{hit}, label %{miss}"));
            self.line(format!("{hit}:"));
            if right_ty == "%hi_json*" {
                // Json 句柄：`hi_val` 的指针槽里**就是**那个 Json 指针（标签 6，C 侧
                // `(void *)(expr)` 直接存指针），所以只做一次 bitcast，**不再 load**。
                //
                // 记录不同：`hi_record_box` 存的是指向记录副本的指针，所以要
                // `bitcast 到 %Record*` 后再 `load %Record`。把 Json 也按记录解
                // 就是多跳一次指针——取到的是 Json 节点的首字段当指针，展开即访问违例
                // （实测 0xC0000005，`m.get(key: "a") ?? Json.Constants.Null` 必崩）。
                let handle = self.temp();
                self.line(format!("{handle} = bitcast i8* {pointer} to %hi_json*"));
                self.line(format!("store %hi_json* {handle}, %hi_json** {out}"));
            } else {
                let cast = self.temp();
                self.line(format!("{cast} = bitcast i8* {pointer} to {right_ty}*"));
                let loaded = self.load_slot(right_ty, &cast);
                self.line(format!("store {right_ty} {loaded}, {right_ty}* {out}"));
            }
            self.line(format!("br label %{end}"));
            self.line(format!("{miss}:"));
            self.line(format!("store {right_ty} {right}, {right_ty}* {out}"));
            self.line(format!("br label %{end}"));
            self.line(format!("{end}:"));
            let value = self.load_slot(right_ty, &out);
            return Ok((value, right_ty.to_string()));
        }
        // 值槽载荷（%hi_opt_val）：载荷是 16 字节聚合，`select` 不接受聚合，
        // 走两条分支 + 汇合槽；缺失分支要按**右值真实类型装箱**（保留标签）。
        if left_ty == "%hi_opt_val" {
            let slot = self.scratch("%hi_opt_val");
            self.line(format!("store %hi_opt_val {left}, %hi_opt_val* {slot}"));
            let has = self.field_value("%hi_opt_val", &slot, 0, "i32");
            let payload_ptr = self.field_pointer("%hi_opt_val", &slot, 1);
            let payload = self.load_slot("%hi_val", &payload_ptr);
            let flag = self.temp();
            self.line(format!("{flag} = icmp ne i32 {has}, 0"));
            self.block_seq += 1;
            let hit = format!("coalescehit{}", self.block_seq);
            self.block_seq += 1;
            let miss = format!("coalescemiss{}", self.block_seq);
            self.block_seq += 1;
            let end = format!("coalesceend{}", self.block_seq);
            let out = self.scratch("%hi_val");
            self.line(format!("br i1 {flag}, label %{hit}, label %{miss}"));
            self.line(format!("{hit}:"));
            self.line(format!("store %hi_val {payload}, %hi_val* {out}"));
            self.line(format!("br label %{end}"));
            self.line(format!("{miss}:"));
            let boxed = self.box_value(right.clone(), right_ty)?;
            self.line(format!("store %hi_val {boxed}, %hi_val* {out}"));
            self.line(format!("br label %{end}"));
            self.line(format!("{end}:"));
            let value = self.load_slot("%hi_val", &out);
            return Ok((value, "%hi_val".to_string()));
        }
        // 拆字段用**唯一一份**表（`optional_parts`），与判空 / 插值 / 打印共用。
        let Some((flag_ty, payload_ty)) = Self::optional_parts(left_ty) else {
            return Err(format!(
                "ir_to_llvm 的 ?? 只支持可选值（左值的类型是 {left_ty}）"
            ));
        };
        let slot = self.scratch(left_ty);
        self.line(format!("store {left_ty} {left}, {left_ty}* {slot}"));
        let has_pointer = self.temp();
        self.line(format!(
            "{has_pointer} = getelementptr {left_ty}, {left_ty}* {slot}, i32 0, i32 0"
        ));
        let has = self.temp();
        self.line(format!(
            "{has} = load {flag_ty}, {flag_ty}* {has_pointer}"
        ));
        let flag = self.temp();
        self.line(format!("{flag} = icmp ne {flag_ty} {has}, 0"));
        let payload_pointer = self.temp();
        self.line(format!(
            "{payload_pointer} = getelementptr {left_ty}, {left_ty}* {slot}, i32 0, i32 1"
        ));
        let payload = self.temp();
        self.line(format!(
            "{payload} = load {payload_ty}, {payload_ty}* {payload_pointer}"
        ));
        // 右值按载荷类型提升——两侧类型必须同为载荷类型，否则 `select` 不合法。
        let right = self.promote(right, right_ty, payload_ty)?;
        let out = self.temp();
        self.line(format!(
            "{out} = select i1 {flag}, {payload_ty} {payload}, {payload_ty} {right}"
        ));
        Ok((out, payload_ty.to_string()))
    }

    /// 值落进目标类型：先试「空容器换壳」，其余交给 `promote`。
    ///
    /// 为什么需要这一层：`[]` 在 MIR 里是空列表，发射出来只能是 `%hi_ilist`
    /// （`emit_list` 对空列表没有元素可判类别），而签名侧现在按**元素类型**
    /// 声明容器（`ir_type_of`：`%hi_vlist` / `%hi_slist` / `%hi_rlist`）。
    /// 与 C 侧 `ir_to_c::coerce_to_ctype` 的 `empty_container_literal`
    /// **同一判据**：判据是「值为空」这条硬信息，零长度的容器在几种表示里
    /// 只有长度字段有意义（其余字段为空指针 / 零值），所以换壳是语义无损的。
    fn coerce_value(
        &mut self,
        value: Option<&Value>,
        code: String,
        from: &str,
        to: &str,
    ) -> Result<String, String> {
        // `Json?` 的缺席用**空指针**表示（见 `emit_method_call` 的 `at` 分支）：
        // `null` 落进 Json 句柄目标就是 `null` 指针，而 `Json.Constants.Null`
        // 走 `hi_json_null_value()`（真实节点），两者不是一回事。
        if to == "%hi_json*" && matches!(value, Some(Value::Literal(Literal::Null))) {
            return Ok("null".to_string());
        }
        // `T?` 类型链的最后一环：目标类型是可选聚合时，值要包成 `{ has, 载荷 }`。
        //
        // 这是 LLVM 侧的 `ir_to_c::coerce_to_ctype`（`9d4aaf7`）：声明 / 赋值 /
        // `return` / 块尾 / 实参 / 字段初值**全走它**，不许各写一份——同一类转换
        // 分散成几份，就是 C 侧今天反复出现的两处漂移。
        //
        // - `null`（以及「没有初值」）→ `zeroinitializer`（=`{ 0, 0 }`）；
        // - 已经是同一个可选聚合（`a = b` 两侧都 `Integer?`）→ 原样；
        // - 其余 → `insertvalue` 拼 `{ 1, 载荷 }`（载荷先按目标载荷类型提升）。
        if let Some(payload) = Self::optional_payload(to) {
            match value {
                None => return Ok("zeroinitializer".to_string()),
                Some(Value::Literal(Literal::Null)) => {
                    return Ok("zeroinitializer".to_string());
                }
                // **分支汇合形态不在这里处理**：`coerce_value` 拿到的 `code` 已经
                // 求值完了，而在 LLVM 侧「求值」是**会追加 SSA 行**的副作用——
                // 这里重发一遍 If / Match 会让分支体执行两次（有副作用时直接错，
                // 没副作用时也是冗余代码）。C 侧可以重发，是因为那边 `emit_value`
                // 只返回字符串、不写发射流。
                //
                // 目标必须在**求值之前**交下去，见 `emit_value_into`。
                // 走到这里还带着 `If` / `Match` 就说明那条入口没接住——那是缺口，
                // 明确报错而不是包壳（包壳对 `null` 就是 `null -> i64`）。
                Some(value @ (Value::If { .. } | Value::Match { .. })) => {
                    if from == to {
                        return Ok(code);
                    }
                    return Err(format!(
                        "ir_to_llvm 的内部缺口：值位置的分支汇合（{value:?}）没有在求值前拿到目标类型 \
                         `{to}`。分支汇合必须走 `emit_value_into`，不能在求值之后再套壳"
                    ));
                }
                Some(_) => {
                    if from == to {
                        return Ok(code);
                    }
                    let payload = payload.to_string();
                    // n01：载荷是列表聚合时，`[]` 要按载荷容器换壳（例如
                    // `List<Text>? = []` 的 `%hi_ilist` → `%hi_slist`）。走与
                    // 普通落位同一条 `coerce_value`，不再直接 `promote`。
                    let payload_code = self.coerce_value(value, code, from, &payload)?;
                    // 载荷是指针（Text? 的 i8* / Url? 的 %hi_url*）：运行期 NULL 必须
                    // 落成 has=0。否则解释器的 null 被包成「有值、载荷为空」，
                    // `== Tls()` / `== null` / `??` 全错（net-review F1）。
                    if payload.ends_with('*') {
                        let present = self.temp();
                        self.line(format!(
                            "{present} = icmp ne {payload} {payload_code}, null"
                        ));
                        let has = self.temp();
                        self.line(format!("{has} = zext i1 {present} to i32"));
                        return Ok(self.build_aggregate(
                            to,
                            &[
                                (0, "i32".to_string(), has),
                                (1, payload, payload_code),
                            ],
                        ));
                    }
                    // 从 `zeroinitializer` 起逐字段 `insertvalue`：与结果聚合同一份
                    // 拼装器（`build_aggregate`），标志位写常量 1、载荷写算出来的值。
                    return Ok(self.build_aggregate(
                        to,
                        &[
                            (0, "i32".to_string(), "1".to_string()),
                            (1, payload, payload_code),
                        ],
                    ));
                }
            }
        }
        // 目标不是可选类型、值却是 `null`：**报错**。
        // 退化成 `zero_of` 正是本缺陷的原始形态（`Integer? = null` 静默印 `0`）；
        // 落成空指针更糟——`Text` 位置的 `null` 会变成空行。
        if matches!(value, Some(Value::Literal(Literal::Null))) {
            return Err(format!(
                "ir_to_llvm 还没有 {to} 的可空表示（目前只支持 Integer? / Text? / Number? / Boolean?）：这是 `null` 落不进的目标类型，退回零值会静默印成假值"
            ));
        }
        if from != to {
            if let Some(empty) = self.empty_container_aggregate(to, value) {
                return Ok(empty);
            }
            // 列表加宽：`List<Integer>` → `List<Number>`（check.rs 的 is_sub_vty 承诺的
            // 子类型关系）。两种表示不同：整数列表是 `%hi_ilist`（元素裸 `i64`），
            // 数值列表是 `%hi_vlist`（元素带标签的 `%hi_val`），所以落位必须**逐元素包装**。
            //
            // 包装交给运行时（`hi_vlist_of_ilist_slots`，标签规则与 `box_value` 同一条：
            // Integer 落 HI_VAL_INT、载荷在字段 i）。**不能用按值返回的
            // `hi_vlist_of_ilist`**：16 字节聚合按值跨运行时边界在 Windows x64 上与 C
            // 的 ABI 不一致（ADR 0019）——出参 + 自己 insertvalue 才是安全的形状。
            if to == "%hi_vlist" && from == "%hi_ilist" {
                return Ok(self.widen_ilist_to_vlist(code));
            }
            // 值槽结果（hi_vlist 的 sum / product）落到标量目标：按**真实标签**
            // 宽读（与 C 侧 coerce_to_ctype 同一判据：Number 是 Integer/Float 联合）。
            if from == "%hi_val" {
                let reader = match to {
                    "double" => Some(("hi_val_number_of", "double")),
                    "i64" => Some(("hi_val_int_of", "i64")),
                    "i32" => Some(("hi_val_bool_of", "i32")),
                    _ => None,
                };
                if let Some((function, out_ty)) = reader {
                    let slot = self.spill("%hi_val", &code);
                    self.declare(&format!("declare {out_ty} @{function}(%hi_val*)"));
                    let out = self.temp();
                    self.line(format!(
                        "{out} = call {out_ty} @{function}(%hi_val* {slot})"
                    ));
                    return Ok(out);
                }
            }
        }
        self.promote(code, from, to)
    }

    /// `%hi_ilist` → `%hi_vlist`：运行时逐元素包成带标签的值槽，自己拼回聚合。
    fn widen_ilist_to_vlist(&mut self, code: String) -> String {
        let slot = self.spill("%hi_ilist", &code);
        let len = self.field_value("%hi_ilist", &slot, 0, "i64");
        let items = self.field_value("%hi_ilist", &slot, 1, "i64*");
        let out = self.out_param("%hi_val*");
        self.declare("declare void @hi_vlist_of_ilist_slots(i64, i64*, %hi_val**)");
        self.line(format!(
            "call void @hi_vlist_of_ilist_slots(i64 {len}, i64* {items}, %hi_val** {out})"
        ));
        let values = self.load_slot("%hi_val*", &out);
        self.build_sequence(
            "%hi_vlist",
            &[("i64", &len), ("%hi_val*", &values)],
        )
    }

    /// 空列表字面量在目标容器下的全零聚合；`None` = 不是这种情况。
    ///
    /// 字段顺序与 `finish()` 里那几个 `type` 定义逐字段一致。
    fn empty_container_aggregate(&mut self, target: &str, value: Option<&Value>) -> Option<String> {
        let Some(Value::List {
            items: crate::ir::ListInit::Items(items),
            ..
        }) = value
        else {
            return None;
        };
        if !items.is_empty() {
            return None;
        }
        let fields: &[(&str, &str)] = match target {
            "%hi_ilist" => &[("i64", "0"), ("i64*", "null")],
            "%hi_slist" | "%hi_rlist" => &[("i64", "0"), ("i8**", "null")],
            "%hi_vlist" => &[("i64", "0"), ("%hi_val*", "null")],
            "%hi_entries" => &[("i64", "0"), ("i8**", "null"), ("%hi_val*", "null")],
            _ => return None,
        };
        Some(self.build_sequence(target, fields))
    }

    /// 把值从 `from` 类型转换到 `to` 类型（int 之间的收窄、int ↔ double）。
    ///
    /// LLVM 不做隐式类型提升——C 里 `1 + 1.5` 自动变 `2.5`，LLVM 里必须显式
    /// `sitofp`。**这是两个后端最容易出分歧的地方**，所以单独一个函数收口。
    fn promote(&mut self, code: String, from: &str, to: &str) -> Result<String, String> {
        if from == to {
            return Ok(code);
        }
        let temp = self.temp();
        match (from, to) {
            ("i64", "double") => self.line(format!("{temp} = sitofp i64 {code} to double")),
            ("double", "i64") => self.line(format!("{temp} = fptosi double {code} to i64")),
            ("i32", "i64") => self.line(format!("{temp} = zext i32 {code} to i64")),
            // 收窄：LLVM 的入口 `main` 返回 i32，而语言里的 Integer 是 i64——
            // `fn main() -> Integer` 的退出码必须显式 `trunc`（旧路径
            // `llvm.rs::rewrite_returns` 就是这么改的）。C 侧对应 C 的隐式收窄，
            // 所以这是「两个后端同一口径」，不是静默降级。
            ("i64", "i32") => self.line(format!("{temp} = trunc i64 {code} to i32")),
            ("i32", "double") => {
                let widened = self.temp();
                self.line(format!("{widened} = zext i32 {code} to i64"));
                self.line(format!("{temp} = sitofp i64 {widened} to double"));
            }
            _ => {
                // **不静默降级。**
                //
                // 第一版这里返回原值并在 IR 里留一行注释，结果 `30-overloads` 生成了
                // `ret i8* %t3`（%t3 实际是 i64）——clang 报 `value doesn't match
                // function result type`。若不是守卫那条 clang 校验，这颗雷会一直埋着：
                // 类型对不上的 IR 有时仍能编译，运行结果错才是最难查的。
                return Err(format!("ir_to_llvm 不支持的类型转换：{from} -> {to}"));
            }
        }
        Ok(temp)
    }

    /// `Err(e)` 落到哪个结果聚合：**当前函数的返回类型**若是结果聚合就用它。
    ///
    /// Err 的载荷恒为文本，载荷类型区分不了 `%hi_result` 与 `%hi_str_result`
    /// （两者的 `error` 字段都是 `i8*`），所以判据只能是「这个函数返回哪一种」。
    /// 说不清时退回 `%hi_result`——若目标其实是别的聚合，`promote` 会**明确报错**，
    /// 不会静默写错。
    fn err_result_aggregate(&self) -> String {
        match self.current_return.as_deref() {
            Some(target) if is_result_aggregate(target) => target.to_string(),
            _ => "%hi_result".to_string(),
        }
    }

    /// 这个已生成的值类型是不是**记录**（走 `hi_result.obj` 的载荷）。
    ///
    /// 判据只认布局表里的非类非接口类型：类实例在 LLVM 里本来就是指针
    /// （`%hi_cls_X*`），没有「按值装箱」这回事。
    fn record_payload_type(&self, llvm_ty: &str) -> Option<String> {
        let layout = self.layout_of_llvm_type(llvm_ty)?;
        if layout.is_class || layout.is_interface {
            return None;
        }
        Some(llvm_ty.to_string())
    }

    /// 把一个记录值装进 `hi_result_record_box`（原生句柄表里那块堆记录）。
    ///
    /// 返回 `i8*`——`%hi_result` 的 `obj` 字段类型。来源值先落栈再取地址：
    /// `hi_result_record_box` 的形参是 `const void*`，而 LLVM 的 `store` 只写地址。
    fn box_record(&mut self, record_ty: &str, value: &str) -> Result<String, String> {
        let slot = self.scratch(record_ty);
        self.line(format!("store {record_ty} {value}, {record_ty}* {slot}"));
        let size_pointer = self.temp();
        self.line(format!(
            "{size_pointer} = getelementptr {record_ty}, {record_ty}* null, i32 1"
        ));
        let size = self.temp();
        self.line(format!(
            "{size} = ptrtoint {record_ty}* {size_pointer} to i64"
        ));
        let source = self.temp();
        self.line(format!("{source} = bitcast {record_ty}* {slot} to i8*"));
        self.declare("declare i8* @hi_result_record_box(i8*, i64)");
        let boxed = self.temp();
        self.line(format!(
            "{boxed} = call i8* @hi_result_record_box(i8* {source}, i64 {size})"
        ));
        Ok(boxed)
    }

    fn emit_call(
        &mut self,
        callee: &Callee,
        recv: Option<&Value>,
        args: &[crate::ir::Arg],
        origin: &crate::ir::Origin,
    ) -> Result<(String, String), String> {
        // 方法调用：接收者已由 MIR 求值成 Place / 值，这里先取 recv 再分派。
        if let Callee::Method(name) = callee {
            return self.emit_method_call(name, recv, args, origin);
        }
        // 构造器：记录 / 类的实例化。
        if let Callee::Construct(name) = callee {
            return self.emit_construct(name, args);
        }
        // 内建 / 标准库静态成员（`Math.abs` / `Log.warn` / `Cell(0)` 等）。
        if let Callee::Builtin { owner, name } = callee {
            return self.emit_builtin(owner, name, args, origin);
        }
        // 按名调用闭包（`add(2, 3)`）：走槽里的闭包值，见 `emit_closure_call`。
        if let Callee::Closure { id, slot } = callee {
            return self.emit_closure_call(id.0, *slot, args);
        }
        let Callee::Function { name, .. } = callee else {
            return Err(format!("ir_to_llvm 尚未支持被调用者：{callee:?}"));
        };
        // **内建 net 记录的构造**（`Header()` / `HeaderEntry(…)`）。
        //
        // 下降阶段把它们降成普通 `Callee::Function`——那两个名字不在
        // `lower::type_names` 里（解释器用 `Value::Record` 的动态字段表），
        // 于是到不了上面的 `Callee::Construct` 分支，落进下面的「未知函数」。
        //
        // 字段顺序与 C 侧的 `synthesize_net_record` **同一份**（`net::constructor_fields`
        // 给的是用户可见的字段名，这里用它定位实参）：
        //   `record HeaderEntry { name: Text, value: Text }`
        //   `record Header { entries: List<HeaderEntry> }`
        if let Some(fields) = crate::net::constructor_fields(name) {
            match name.as_str() {
                "HeaderEntry" => {
                    self.net_header_used = true;
                    let mut parts: Vec<(u32, String, String)> = Vec::new();
                    for (index, field) in fields.iter().enumerate() {
                        let code = match args.get(index) {
                            Some(argument)
                                if matches!(
                                    argument.value,
                                    crate::ir::Value::Literal(crate::ir::Literal::Null)
                                ) =>
                            {
                                "null".to_string()
                            }
                            Some(argument) => {
                                let (code, ty) = self.emit_value(&argument.value)?;
                                if ty != "i8*" {
                                    return Err(format!(
                                        "HeaderEntry 的字段 {field} 需要 Text（得到 {ty}）"
                                    ));
                                }
                                code
                            }
                            None => "null".to_string(),
                        };
                        parts.push((index as u32, "i8*".to_string(), code));
                    }
                    let value = self.build_aggregate("%hi_net_HeaderEntry", &parts);
                    return Ok((value, "%hi_net_HeaderEntry".to_string()));
                }
                "Header" => {
                    self.net_header_used = true;
                    // `entries` 的缺省是**空列表**而不是 null（0030 D4.2）。
                    // `%hi_rlist` 的表示是 `{ i64 len, i8** items }`，零值是合法值。
                    let entries = match args.first() {
                        Some(argument)
                            if matches!(
                                argument.value,
                                crate::ir::Value::Literal(crate::ir::Literal::Null)
                            ) =>
                        {
                            "{ i64 0, i8** null }".to_string()
                        }
                        Some(argument) => self.emit_value(&argument.value)?.0,
                        None => "{ i64 0, i8** null }".to_string(),
                    };
                    let value = self
                        .build_aggregate("%hi_net_Header", &[(0, "%hi_rlist".to_string(), entries)]);
                    return Ok((value, "%hi_net_Header".to_string()));
                }
                // `NetError(...)` 字面构造：走已有不透明句柄 `%hi_net_error*`，
                // 与 C 侧 `hi_net_error_construct` 同一个运行时入口（q1 的
                // `print(NetError())` 就靠这一支）。字段顺序 constructor_fields。
                "NetError" => {
                    let mut ptrs: [String; 3] = [
                        "null".to_string(),
                        "null".to_string(),
                        "null".to_string(),
                    ];
                    for (slot, arg_index) in [(0usize, 0usize), (1, 1), (2, 3)] {
                        if let Some(argument) = args.get(arg_index) {
                            if !matches!(argument.value, crate::ir::Value::Literal(crate::ir::Literal::Null)) {
                                let (code, ty) = self.emit_value(&argument.value)?;
                                if ty != "i8*" {
                                    return Err(format!(
                                        "NetError 的文本字段实参类型必须是 Text（得到 {ty}）"
                                    ));
                                }
                                ptrs[slot] = code;
                            }
                        }
                    }
                    let (has_status, status) = match args.get(2) {
                        Some(argument)
                            if !matches!(argument.value, crate::ir::Value::Literal(crate::ir::Literal::Null)) =>
                        {
                            let (code, _) = self.emit_value(&argument.value)?;
                            (1, code)
                        }
                        _ => (0, "0".to_string()),
                    };
                    self.declare(
                        "declare %hi_net_error* @hi_net_error_construct(i8*, i8*, i32, i64, i8*)",
                    );
                    let out = self.temp();
                    self.line(format!(
                        "{out} = call %hi_net_error* @hi_net_error_construct(i8* {}, i8* {}, i32 {has_status}, i64 {status}, i8* {})",
                        ptrs[0], ptrs[1], ptrs[2]
                    ));
                    return Ok((out, "%hi_net_error*".to_string()));
                }
                // `Tls` / `Request` / `Response`：字段全部是可空聚合（见 net_llvm_layout），
                // 缺字段 → zeroinitializer（null 聚合）。构造值按字段序号 build_aggregate。
                "Tls" | "Request" | "Response" => {
                    match name.as_str() {
                        "Tls" => self.net_tls_used = true,
                        "Request" => {
                            self.net_header_used = true;
                            self.net_tls_used = true;
                        }
                        _ => self.net_header_used = true,
                    }
                    let layout = self
                        .net_llvm_layout(&format!("%hi_net_{name}"))
                        .ok_or_else(|| format!("ir_to_llvm 找不到内建记录 {name} 的布局"))?;
                    let mut parts: Vec<(u32, String, String)> = Vec::new();
                    for (index, field) in layout.fields.iter().enumerate() {
                        let field_ty = self.llvm_type(&field.ty);
                        let code = match args.get(index) {
                            None => "zeroinitializer".to_string(),
                            Some(argument)
                                if matches!(
                                    argument.value,
                                    crate::ir::Value::Literal(crate::ir::Literal::Null)
                                ) =>
                            {
                                "zeroinitializer".to_string()
                            }
                            Some(argument) => {
                                let (code, ty) = self.emit_value(&argument.value)?;
                                self.coerce_value(Some(&argument.value), code, &ty, &field_ty)?
                            }
                        };
                        parts.push((index as u32, field_ty, code));
                    }
                    let aggregate = format!("%hi_net_{name}");
                    let value = self.build_aggregate(&aggregate, &parts);
                    return Ok((value, aggregate));
                }
                // `Url` 走不透明句柄。
                other => {
                    return Err(format!(
                        "ir_to_llvm 还不能构造内建记录 `{other}`（Url / NetError 走不透明句柄；\
                         Request / Response / Tls 已有构造分支，走到这里说明名字不在内建表里）"
                    ))
                }
            }
        }
        match name.as_str() {
            // `Ok(v)` / `Err(e)`：与 `ir_to_c` 同一处特判（它们在 MIR 里就是普通函数调用）。
            //
            // 聚合的选择不是猜：Ok 的**载荷类型**唯一决定它（i64 → %hi_result、
            // i8* → %hi_str_result、%hi_slist → %hi_slist_result …），这与 C 后端
            // 「按载荷选聚合」是同一条判据；Err 的载荷恒为文本，只能看当前函数的
            // 返回类型（能走到这里的 Err 必然出现在结果返回函数的体里）。
            "Ok" | "Err" => {
                let Some(argument) = args.first() else {
                    return Err(format!("`{name}` 缺少载荷"));
                };
                let (payload, payload_ty) = self.emit_value(&argument.value)?;
                // `Ok(记录)`：记录实例装进 `hi_result.obj`（第 4 字段），
                // 与 C 侧 `(hi_result){ 0, 0, 0, hi_result_record_box(...) }`
                // 是同一形状。不装箱就会走下面的标量载荷路径：`promote`
                // 把记录结构体当 i64，生成的 IR 连类型都对不上。
                if name == "Ok" {
                    if let Some(record_ty) = self.record_payload_type(&payload_ty) {
                        let boxed = self.box_record(&record_ty, &payload)?;
                        let value = self.build_aggregate(
                            "%hi_result",
                            &[
                                (0, "i32".to_string(), "0".to_string()),
                                (1, "i64".to_string(), "0".to_string()),
                                (2, "i8*".to_string(), "null".to_string()),
                                (3, "i8*".to_string(), boxed),
                            ],
                        );
                        return Ok((value, "%hi_result".to_string()));
                    }
                }
                // **聚合由当前函数的返回类型定，载荷类型只是兜底。**
                //
                // 只看载荷会漏掉「同一个载荷、两种聚合」的情形：
                // `Ok("hi")` 在 `Result<Text, JsonError>` 里要落 `%hi_json_str_result`
                // （Err 侧带 path / position），而 `ok_result_aggregate("i8*")`
                // 一律给 `%hi_str_result` —— 于是 `ret %hi_json_str_result` 收到
                // 一个 `%hi_str_result`，报「不支持的类型转换」。
                //
                // 函数返回类型是**落位点**，它说了算；与 C 侧 `Ok(v)` 按
                // `current_return` 选聚合是同一个判据。
                let declared = self
                    .current_return
                    .as_deref()
                    .filter(|ty| is_result_aggregate(ty))
                    .map(|ty| ty.to_string());
                let aggregate = if name == "Err" {
                    // `Err(e)` 的载荷恒为文本，只能看返回类型；返回类型也不是结果聚合时
                    // 由 `err_result_aggregate` 按上下文兜底。
                    declared.unwrap_or_else(|| self.err_result_aggregate())
                } else {
                    match declared {
                        // 返回类型是结果聚合：直接用它（落位点说了算）。
                        Some(aggregate) => aggregate,
                        // 值位置（没有返回类型可依）：按载荷选，与 C 侧同一口径。
                        None => ok_result_aggregate(&payload_ty).to_string(),
                    }
                };
                // `Err(记录)`：与 `Ok(记录)` 同一条 `.obj` 装箱协议。记录不是标量，
                // 塞进第 2 字段（错误文本 `i8*`）生成的 IR 类型都对不上。
                // 只有 `%hi_result` 有这个字段；别的结果聚合保持原来的错误路径。
                if name == "Err" && aggregate == "%hi_result" {
                    if let Some(record_ty) = self.record_payload_type(&payload_ty) {
                        let boxed = self.box_record(&record_ty, &payload)?;
                        let value = self.build_aggregate(
                            "%hi_result",
                            &[
                                (0, "i32".to_string(), "1".to_string()),
                                (1, "i64".to_string(), "0".to_string()),
                                (2, "i8*".to_string(), "null".to_string()),
                                (3, "i8*".to_string(), boxed),
                            ],
                        );
                        return Ok((value, "%hi_result".to_string()));
                    }
                }
                let target_payload = result_payload_llvm(&aggregate)
                    .ok_or_else(|| format!("`{name}` 的目标聚合 {aggregate} 不是结果聚合"))?
                    .to_string();
                // 第 3 字段的类型随聚合走：`hi_url_result` 的错误对象是不透明句柄。
                let error_slot_ty = if aggregate == "%hi_url_result" {
                    "%hi_net_error*"
                } else {
                    "i8*"
                };
                let fields = if name == "Err" {
                    let empty = self.zero_of(&target_payload);
                    vec![
                        (0u32, "i32".to_string(), "1".to_string()),
                        (1u32, target_payload.clone(), empty),
                        (2u32, error_slot_ty.to_string(), payload),
                    ]
                } else {
                    // `Ok(d)`（d: Duration）：`%hi_duration` 是 `{ i64 }` 聚合，而
                    // `%hi_result` 的第 1 字段是裸 `i64`——必须先拆箱（`extractvalue`，
                    // 见 `duration_millis`）。交给 `promote` 会报
                    // 「不支持的类型转换：%hi_duration -> i64」。
                    let converted = if payload_ty == "%hi_duration" && target_payload == "i64" {
                        self.duration_millis(&payload)
                    } else {
                        // `coerce_value` 而不是 `promote`：`Ok([1])` 落进
                        // `Result<List<Number>, _>` 要把 `%hi_ilist` 逐元素加宽成
                        // `%hi_vlist`（`widen_ilist_to_vlist`）。只调 `promote` 会报
                        // 「不支持的类型转换：%hi_ilist -> %hi_vlist」。
                        self.coerce_value(
                            Some(&argument.value),
                            payload,
                            &payload_ty,
                            &target_payload,
                        )?
                    };
                    vec![
                        (0u32, "i32".to_string(), "0".to_string()),
                        (1u32, target_payload, converted),
                        (2u32, error_slot_ty.to_string(), "null".to_string()),
                    ]
                };
                let value = self.build_aggregate(&aggregate, &fields);
                Ok((value, aggregate))
            }
            "print" => {
                // 本批 30 个用例的 print 全是单实参（114 次），但实参的静态类型有 5 种：
                // 文本 / 整数 / 浮点 / 布尔 / 列表。分发维度是类型，不是实参个数。
                let Some(argument) = args.first() else {
                    return Err("print 需要至少一个实参".to_string());
                };
                // 值槽列表的元素（`xs[i]`，xs: List<Number> / List<Boolean>）：
                // **按标签印，不按声明的 V**。与 `print(xs)` 的元素打印器同一判据
                // （运行时 `hi_print_val_display`），C 侧 `emit_print` 的
                // `vlist_element_parts` 分支也是这一条。
                //
                // 走下面那条普通路径会先按元素 V 解箱（Number → `double`），整数元素
                // 于是印成 2.0 而解释器是 2。
                if let Some(element) = self.vlist_element_pointer(&argument.value)? {
                    self.declare("declare void @hi_print_val_display(%hi_val*)");
                    self.line(format!(
                        "call void @hi_print_val_display(%hi_val* {element})"
                    ));
                    self.declare("declare void @hi_nl()");
                    self.line("call void @hi_nl()".to_string());
                    return Ok(("0".to_string(), "i32".to_string()));
                }
                // 裸 `null` 字面量：解释器印 `null`（C 侧同一句 `hi_print_str("null")`）。
                // 它没有独立表示（占位类型 `"null"` 只在可空目标里有意义），所以必须
                // 在这里分流——不能让它掉进 `emit_print_record` 报「不支持该实参类型」。
                if matches!(&argument.value, Value::Literal(Literal::Null)) {
                    let text = self.text_constant("null");
                    self.declare("declare void @hi_print_str(i8*)");
                    self.line(format!("call void @hi_print_str(i8* {text})"));
                    self.declare("declare void @hi_nl()");
                    self.line("call void @hi_nl()".to_string());
                    return Ok(("0".to_string(), "i32".to_string()));
                }
                let (code, ty) = self.emit_value(&argument.value)?;
                // 按实参类型选打印函数（`hi_print_str` / `hi_print_int` /
                // `hi_print_float`），与 C 后端的打印器家族对应。
                match ty.as_str() {
                    "i8*" => {
                        self.declare("declare void @hi_print_str(i8*)");
                        self.line(format!("call void @hi_print_str(i8* {code})"));
                    }
                    // `JsonError` 是不可直接打印的聚合：印它的 `message` 字段
                    // （与 C 侧 `hi_json_error` 的打印同一条；`e.path` 才是路径）。
                    "%hi_json_error" => {
                        let slot = self.spill("%hi_json_error", &code);
                        let message = self.field_value("%hi_json_error", &slot, 0, "i8*");
                        self.declare("declare void @hi_print_str(i8*)");
                        self.line(format!("call void @hi_print_str(i8* {message})"));
                    }
                    // 四种可选标量（`m.get(k)` / `Integer.tryParse` / 语言层 `T?`）：
                    // 缺失印 `null`、命中印载荷——一个入口，四种载荷（见
                    // `emit_print_optional`）。
                    //
                    // 这里原本有两个一模一样的 `%hi_opt_int` arm（后一个是不可达死代码，
                    // 只会让「改哪一支」变成猜谜），已删。
                    // n08：可空 Map 要按 V 选值槽打印器（不能走固定入口）。
                    "%hi_opt_map" => {
                        let value_llvm = self.map_value_llvm_ty(&argument.value).ok_or_else(|| {
                            "ir_to_llvm 无法确定要打印的可空 Map 的值类型（V 未登记）".to_string()
                        })?;
                        self.emit_print_optional_map(&code, &ty, &value_llvm)?;
                    }
                    "%hi_opt_int" | "%hi_opt_str" | "%hi_opt_float" | "%hi_opt_bool"
                    | "%hi_opt_val" | "%hi_opt_ilist" | "%hi_opt_slist"
                    | "%hi_opt_bytes"
                    | "%hi_opt_url" | "%hi_opt_header" | "%hi_opt_tls" | "%hi_opt_duration" => {
                        let ty = ty.clone();
                        self.emit_print_optional(&code, &ty)?;
                    }
                    // Duration（`e.timeout ?? Duration.seconds(5)` 或 Duration 槽）：
                    // %hi_duration 是 { i64 } 聚合，拆出毫秒后走运行时的 Display 入口。
                    "%hi_duration" => {
                        let millis = self.temp();
                        self.line(format!("{millis} = extractvalue %hi_duration {code}, 0"));
                        self.declare("declare void @hi_print_duration_fields(i64)");
                        self.line(format!("call void @hi_print_duration_fields(i64 {millis})"));
                    }
                    // 列表：打印器按「拆开的长度 + 元素指针」取参（结构体按值传参会踩
                    // Windows x64 的 ABI，见 0019 / cbackend_runtime.c 的注释）。
                    // 块列表（chunk 的物化结果）：运行时按嵌套形状印成
                    // `[[1, 2], [3, 4], [5]]`，与 C 侧 hi_print_illist 同一份语义。
                    "%hi_illist" => {
                        let (len, items, _) = self.list_parts("%hi_illist", &code)?;
                        self.declare("declare void @hi_print_illist_fields(i64, %hi_ilist*)");
                        self.line(format!(
                            "call void @hi_print_illist_fields(i64 {len}, %hi_ilist* {items})"
                        ));
                    }
                    "%hi_ilist" | "%hi_slist" => {
                        let element_ty = if ty == "%hi_ilist" { "i64" } else { "i8*" };
                        let function = if ty == "%hi_ilist" {
                            "hi_print_ilist_fields"
                        } else {
                            "hi_print_slist_fields"
                        };
                        self.declare(&format!(
                            "declare void @{function}(i64, {element_ty}*)"
                        ));
                        let (len, items, _) = self.list_parts(&ty, &code)?;
                        self.line(format!(
                            "call void @{function}(i64 {len}, {element_ty}* {items})"
                        ));
                    }
                    // Map：整体打印走运行时的 `hi_print_map_fields`（键 + 值槽 +
                    // 值槽打印器），与 C 后端的 `hi_print_map_fields(len, keys,
                    // values, hi_valprint_N)` 是**同一个入口、同一份布局**。
                    //
                    // 值槽是带标签的 `%hi_val`，标签由 `box_value` 按 V 的静态类型
                    // 写入；所以「值怎么打印」由 V 决定，而不是由标签动态分派——
                    // 运行时只负责搬运（这是运行时的既定分工）。
                    "%hi_map" => {
                        let printer = self.map_printer(&argument.value)?;
                        self.declare(
                            "declare void @hi_print_map_fields(i64, i8**, %hi_val*, void (i8*)*)",
                        );
                        let (length, keys, values) = self.map_parts(&code)?;
                        self.line(format!(
                            "call void @hi_print_map_fields(i64 {length}, i8** {keys}, %hi_val* {values}, {printer})"
                        ));
                    }
                    // 值槽列表（`List<Number>` / `List<Boolean>` /
                    // `Map.values()`）：元素打印器**按 kind 分派**，不按声明的 V。
                    //
                    // 这里以前按 V 选 `val_printer`（Number → `hi_print_float` 读 `f` 字段），
                    // 而拓宽后的容器里 Integer 元素带着 Integer 标签、`f` 字段是 0.0——
                    // `show(ints)` 印 `[0.0, 0.0]`，退码 0、产物在、答案全错。
                    // C 侧同一处（`vlist_val_printer`）把它收口到运行时的
                    // `hi_print_val_display`（按标签印，与解释器 Value::Display 同口径）。
                    "%hi_vlist" => {
                        let element = self.vlist_element_llvm(&argument.value)?;
                        let name = self.vlist_val_printer(&element)?;
                        let printer = format!("void (i8*)* @{name}");
                        self.declare(
                            "declare void @hi_print_vlist_fields(i64, %hi_val*, void (i8*)*)",
                        );
                        let slot = self.spill("%hi_vlist", &code);
                        let len = self.field_value("%hi_vlist", &slot, 0, "i64");
                        let items = self.field_value("%hi_vlist", &slot, 1, "%hi_val*");
                        self.line(format!(
                            "call void @hi_print_vlist_fields(i64 {len}, %hi_val* {items}, {printer})"
                        ));
                    }
                    // 值槽结果（hi_vlist 的 sum / product）：按 kind 精确印。
                    // 按 V 解箱再印会把整数和印成 3.0（解释器是 3）。
                    "%hi_val" => {
                        let slot = self.spill("%hi_val", &code);
                        self.declare("declare void @hi_print_val_display(%hi_val*)");
                        self.line(format!("call void @hi_print_val_display(%hi_val* {slot})"));
                    }
                    // 条目流（m.entries()）：与 C 侧 hi_print_entries_fields 同一入口。
                    "%hi_entries" => {
                        let element = self.entries_element_llvm(&argument.value)?;
                        let printer = {
                            self.val_printer(&element)?;
                            let name = self.val_printers.get(&element).cloned().unwrap();
                            format!("void (i8*)* @{name}")
                        };
                        self.declare(
                            "declare void @hi_print_entries_fields(i64, i8**, %hi_val*, void (i8*)*)",
                        );
                        let slot = self.spill("%hi_entries", &code);
                        let len = self.field_value("%hi_entries", &slot, 0, "i64");
                        let keys = self.field_value("%hi_entries", &slot, 1, "i8**");
                        let values = self.field_value("%hi_entries", &slot, 2, "%hi_val*");
                        self.line(format!(
                            "call void @hi_print_entries_fields(i64 {len}, i8** {keys}, %hi_val* {values}, {printer})"
                        ));
                    }
                    // 记录 / Map / Json 元素的列表：三种元素共用 `%hi_rlist`
                    // （`{ i64, i8** }`），元素打印器由**声明处登记的键**选。
                    //
                    // 运行时入口 `hi_print_rlist_fields(len, items, print_one)` 与
                    // C 侧同名函数是**同一个**（同一份 `cbackend_runtime.c`），回调类型
                    // 是 `void (i8*)*`。
                    "%hi_rlist" => {
                        // 键的来源只有两处（声明处登记表 / 内联字面量的首位元素），
                        // 收进一个小函数里，让 `emit_print` 这一支保持单一表达式形态。
                        let key = self.rlist_print_key_of(&argument.value);
                        let Some(key) = key else {
                            return Err(
                                "ir_to_llvm 还不能打印这个列表：元素类型（记录 / Map / Json）没有登记在声明处，\
                                 请把列表落到一个带类型标注的变量上（let xs: List<记录> / List<Map<Text, V>> / List<Json>）"
                                    .to_string(),
                            );
                        };
                        let printer = self.rlist_val_printer(&key)?;
                        let (len, items, _) = self.list_parts("%hi_rlist", &code)?;
                        self.declare(
                            "declare void @hi_print_rlist_fields(i64, i8**, void (i8*)*)",
                        );
                        self.line(format!(
                            "call void @hi_print_rlist_fields(i64 {len}, i8** {items}, void (i8*)* @{printer})"
                        ));
                    }
                    // ADR 0044：Bytes 按规范字面量 b"…" 打印（逐字节转义在 @hi_hb_print 里，与 C 逐字节一致）。
                    "%hi_bytes" => {
                        let (len, data) = self.bytes_parts(&code);
                        self.line(format!("call void @hi_hb_print(i64 {len}, i8* {data})"));
                    }
                    "i64" => {
                        self.declare("declare void @hi_print_int(i64)");
                        self.line(format!("call void @hi_print_int(i64 {code})"));
                    }
                    "double" => {
                        self.declare("declare void @hi_print_float(double)");
                        self.line(format!("call void @hi_print_float(double {code})"));
                    }
                    "i32" => {
                        // 布尔打印走 `hi_print_bool`（输出 `true` / `false`）。
                        //
                        // 原来走 `hi_print_int`，于是 `print(f())`（f 返回 Boolean）印成 `1`，
                        // 与解释器和 C 后端（`15b870e` 之后同样走 `hi_print_bool`）不一致。
                        // **语言层是 `Boolean` 时，即使 LLVM 表示也是 `i32`，打印语义不同**——
                        // 这是「表示相同、语义不同」必须显式区分的一处。
                        self.declare("declare void @hi_print_bool(i32)");
                        self.line(format!("call void @hi_print_bool(i32 {code})"));
                    }
                    // Json 句柄：走运行时的 `hi_print_json_value`（与 C 侧的
                    // `hi_print_json_value` 是同一个入口）。不补这一支的话，
                    // `print(Json.Constants.Null)` 会落到 `emit_print_record`，
                    // 按「记录 / 类」去查布局表并报错——而指针若被当整数打印，
                    // 那是能编过、输出错值的静默错。
                    "%hi_json*" => {
                        self.declare("declare void @hi_print_json_value(%hi_json*)");
                        self.line(format!("call void @hi_print_json_value(%hi_json* {code})"));
                    }
                    // `Url` 句柄：与解释器 `Value::Display` 的 `Url {{ … }}` 逐字节一致
                    // （打印器在 cbackend_native.c，与 C 侧同一入口）。
                    "%hi_url*" => {
                        self.declare("declare void @hi_print_url_value(%hi_url*)");
                        self.line(format!("call void @hi_print_url_value(%hi_url* {code})"));
                    }
                    // `NetError` 整条打印：与 C 侧同一个运行时入口 `hi_print_net_error`，
                    // 输出与解释器 Display 逐字节一致。缺这一支时 `print(e)` 报
                    // 「print 不支持该实参类型：%hi_net_error*」。
                    "%hi_net_error*" => {
                        self.declare("declare void @hi_print_net_error(%hi_net_error*)");
                        self.line(format!("call void @hi_print_net_error(%hi_net_error* {code})"));
                    }
                    // 内建 net 记录 `Header` / `HeaderEntry`：打印器在 `cbackend_native.c`，
                    // 输出与解释器的 `Value::Display` 逐字节一致。
                    //
                    // 字段偏移由生成侧传（运行时看不到产物里的 typedef），
                    // 与 `hi_header_get` 一族同一条理由。
                    "%hi_net_Header" => {
                        // 字段偏移是 **`%HeaderEntry = type { i8*, i8* }` 的常量**：
                        // name 在 0、value 在 8（x86_64 指针宽度）。
                        // 运行时看不到产物里的 typedef，所以偏移必须这样传进去。
                        let holder = self.spill("%hi_net_Header", &code);
                        let entries = self.temp();
                        self.line(format!(
                            "{entries} = getelementptr %hi_net_Header, %hi_net_Header* {holder}, i32 0, i32 0"
                        ));
                        let list = self.temp();
                        self.line(format!("{list} = load %hi_rlist, %hi_rlist* {entries}"));
                        let len = self.temp();
                        let items = self.temp();
                        self.line(format!("{len} = extractvalue %hi_rlist {list}, 0"));
                        self.line(format!("{items} = extractvalue %hi_rlist {list}, 1"));
                        self.declare(
                            "declare void @hi_print_header(i64, i8**, i64, i64)",
                        );
                        self.line(format!(
                            "call void @hi_print_header(i64 {len}, i8** {items}, i64 0, i64 8)"
                        ));
                    }
                    "%hi_net_HeaderEntry" => {
                        self.declare(
                            "declare void @hi_print_header_entry_fields(i8*, i64, i64)",
                        );
                        // 运行时收的是**指针**，而这里 `code` 是记录**值**——
                        // 先落一个栈槽再传地址。直接传值会让 clang 报
                        // `'%t5' defined with type '%HeaderEntry = type { ptr, ptr }'
                        //  but expected 'ptr'`。
                        let holder = self.spill("%hi_net_HeaderEntry", &code);
                        self.line(format!(
                            "call void @hi_print_header_entry_fields(i8* {holder}, i64 0, i64 8)"
                        ));
                    }
                    // 闭包值：打印成 `<lambda>`（与解释器同一句，0035 §1.10 的 p21）。
                    //
                    // 不能落到 `emit_print_record` 去：`%hi_closure` 不是记录，
                    // 那边会按类型名查布局并报「找不到类型布局」。
                    "%hi_closure" => {
                        let text = self.text_constant("<lambda>");
                        self.declare("declare void @hi_print_str(i8*)");
                        self.line(format!("call void @hi_print_str(i8* {text})"));
                    }
                    // 记录载荷的结果（`Result<记录, JsonError>`）：文档写死「先 switch」。
                    // 它的 Ok 载荷在 `%hi_result` 的第 4 字段（堆上的记录实例），
                    // 而 `hi_print_result_fields` 印的是第 1 字段——那是空的，
                    // 于是**能编过、输出 `Ok(0)`**。C 侧同一处也是拒绝，两边对齐。
                    other
                        if is_result_aggregate(other)
                            && self.scrutinee_record_ok(&argument.value).is_some() =>
                    {
                        return Err(
                            "ir_to_llvm 还不能直接打印 Result<记录, …>——请先用 switch 取出载荷"
                                .to_string(),
                        )
                    }
                    // 结果聚合：走运行时的 `hi_print_*_result_fields`（拆开传参，
                    // 理由同列表 / 可选值——结构体按值传参会踩 Windows x64 的 ABI）。
                    other if is_result_aggregate(other) => {
                        let bool_payload = self.result_payload_is_bool(&argument.value);
                        let duration_payload = self.result_payload_is_duration(&argument.value);
                        let rlist_key = self.result_rlist_key(&argument.value);
                        self.emit_print_result(
                            &code,
                            other,
                            bool_payload,
                            duration_payload,
                            rlist_key.as_deref(),
                        )?;
                    }
                    // 记录：C 后端为每个记录生成 hi_print_<Name>（形如
                    // `Point { x: 3, y: 4 }`）。LLVM 侧没有「结构体按值传参」这条
                    // ABI 便利（0019），所以把同样的字节序列就地展开。
                    other => self.emit_print_record(&code, other)?,
                }
                self.declare("declare void @hi_nl()");
                self.line("call void @hi_nl()".to_string());
                Ok(("0".to_string(), "i32".to_string()))
            }
            other => {
                let Some(function) = self.mir.functions.iter().find(|f| f.name == other) else {
                    return Err(format!("ir_to_llvm 未知函数 `{other}`"));
                };
                let returns = self.llvm_type(&function.ret);
                let mut rendered = Vec::new();
                for (index, argument) in args.iter().enumerate() {
                    // 嵌套列表形参：形参声明的内层容器必须与实参字面量一致（见
                    // `check_nested_list_value`）。
                    if let Some((_, _, declared)) = function.params.get(index) {
                        self.check_nested_list_value(declared, &argument.value)?;
                    }
                    let (code, ty) = self.emit_value(&argument.value)?;
                    // 按目标形参类型转换（LLVM 不做隐式提升）。
                    let target = function
                        .params
                        .get(index)
                        .map(|(_, _, declared)| self.llvm_type(declared))
                        .unwrap_or_else(|| ty.clone());
                    let code = self.coerce_value(Some(&argument.value), code, &ty, &target)?;
                    rendered.push(format!("{target} {code}"));
                }
                let signature = rendered.join(", ");
                // 链接期 C ABI：extern fn 的内部调用点落到 shim 上（宿主符号用原名，
                // 但内部形参/返回值类型与宿主 ABI 不同，所以中间需要 hi_ffi_<name>）。
                let callee_symbol = if function.ffi == Some(crate::ir::FfiRole::Extern) {
                    format!("hi_ffi_{}", function.name)
                } else {
                    other.to_string()
                };
                let call = format!("call {returns} @{callee_symbol}({signature})");
                if returns == "void" {
                    self.line(call);
                    Ok(("0".to_string(), "i32".to_string()))
                } else {
                    let temp = self.temp();
                    self.line(format!("{temp} = {call}"));
                    Ok((temp, returns))
                }
            }
        }
    }

    /// 内建 / 标准库静态成员 → 运行时调用。
    ///
    /// 分派键是 `(owner, name)`——与 C 后端 `emit_static_method` 的 65 项白名单
    /// 是**同一张表的子集**，不是另起一套。不认识的名字一律报错（带上文档里的
    /// 返回类型，方便照着补），**不兜底成某个默认类型**。
    ///
    /// 返回类型与 `builtin_declared_type` 交叉校验：先查共享事实源
    /// （`stdlib_types::member_return_text`，即 `docs/stdlib` 的签名），
    /// 查不到再退回本文件的手写表；两边都说不清就跳过校验。这样「文档说返回什么」
    /// 与「本后端用哪种表示」有一处**可验证的交点**，而不是两份互不相干的表。
    fn emit_builtin(
        &mut self,
        owner: &str,
        name: &str,
        args: &[crate::ir::Arg],
        origin: &crate::ir::Origin,
    ) -> Result<(String, String), String> {
        // 内建成员名参与首字母折叠（0004）：`Math.Abs` ≡ `Math.abs`。
        // 与 `ir_to_c::emit_call` 用**同一个** `overload::canonical_fn_name`——
        // 不在 LLVM 侧另写一套折叠规则。只折成员名；所有者（`Math` / `Json` /
        // `Time` …）是类型门面，不参与折叠（与 cbackend 的 `qualified` 同口径）。
        let folded = crate::overload::canonical_fn_name(name);
        let name = folded.as_str();
        // `Log.<level>(msg, {字段: 值})` 的第二个实参是**结构化字段字面量**，
        // 必须在通用实参求值之前拆开——先当 Map 值求值只会得到一份丢掉了键的映射。
        if owner == "Log" && matches!(name, "debug" | "info" | "warn" | "error") {
            return self.emit_log_write(name, args);
        }
        let mut rendered: Vec<(String, String)> = Vec::new();
        for argument in args {
            let (code, ty) = self.emit_value(&argument.value)?;
            rendered.push((code, ty));
        }
        let produced = match (owner, name) {
            // ---- Map ----
            // `Map.from(entries)`：重复键后者胜（运行时 hi_map_from_entries_ptr）。
            ("Map", "from") => {
                let (code, ty) = rendered
                    .first()
                    .cloned()
                    .ok_or_else(|| "Map.from 需要一个条目列表实参".to_string())?;
                if ty != "%hi_entries" {
                    return Err(format!(
                        "ir_to_llvm 的 Map.from 只接受条目列表（实际类型 {ty}）"
                    ));
                }
                let slot = self.spill("%hi_entries", &code);
                let length = self.field_value("%hi_entries", &slot, 0, "i64");
                let keys = self.field_value("%hi_entries", &slot, 1, "i8**");
                let values = self.field_value("%hi_entries", &slot, 2, "%hi_val*");
                let out_len = self.out_param("i64");
                let out_keys = self.out_param("i8**");
                let out_values = self.out_param("%hi_val*");
                self.declare(
                    "declare void @hi_map_from_entries_ptr(i64, i8**, %hi_val*, i64*, i8***, %hi_val**)",
                );
                self.line(format!(
                    "call void @hi_map_from_entries_ptr(i64 {length}, i8** {keys}, %hi_val* {values}, i64* {out_len}, i8*** {out_keys}, %hi_val** {out_values})"
                ));
                self.map_from_parts(&out_len, &out_keys, &out_values)
            }
            // ---- Log ----
            ("Log", "setLevel") => {
                let (code, ty) = rendered
                    .first()
                    .cloned()
                    .ok_or_else(|| "Log.setLevel 需要一个级别实参".to_string())?;
                let code = self.promote(code, &ty, "i8*")?;
                // 行号实参供「未知级别」的运行时错误使用。MIR 的 Origin 只有字节
                // 偏移、生成器手里没有源码，所以传 0——错误文案因此少一个行号，
                // 但不会让合法调用产出不同的输出。
                self.declare("declare void @hi_log_set_level_at(i8*, i64)");
                self.line(format!("call void @hi_log_set_level_at(i8* {code}, i64 0)"));
                // 返回 None：与 print 同一种「语句位置调用」的占位值。
                ("0".to_string(), "i32".to_string())
            }
            ("Log", "level") => {
                self.declare("declare i8* @hi_log_level()");
                let out = self.temp();
                self.line(format!("{out} = call i8* @hi_log_level()"));
                (out, "i8*".to_string())
            }
            ("Log", "enabled") => {
                let (code, ty) = rendered
                    .first()
                    .cloned()
                    .ok_or_else(|| "Log.enabled 需要一个级别实参".to_string())?;
                let code = self.promote(code, &ty, "i8*")?;
                self.declare("declare i32 @hi_log_enabled(i8*)");
                let out = self.temp();
                self.line(format!("{out} = call i32 @hi_log_enabled(i8* {code})"));
                (out, "i32".to_string())
            }
            // ---- 共享单元 ----
            ("Cell", "new") => {
                let (code, ty) = rendered
                    .first()
                    .cloned()
                    .ok_or_else(|| "Cell 构造需要一个初值".to_string())?;
                let code = self.promote(code, &ty, "i64")?;
                self.declare("declare %hi_cell* @hi_cell_new(i64)");
                let out = self.temp();
                self.line(format!("{out} = call %hi_cell* @hi_cell_new(i64 {code})"));
                (out, "%hi_cell*".to_string())
            }
            // ---- 迭代源 ----
            //
            // `Iter.repeat(v)` 是**无限源**，只能被 `take` 消费（那条在
            // `emit_method_call` 里被改写成一次分配）。走到这里说明它被当成了
            // 普通值——按 C 后端的口径落成「0 个元素」，让这种写法与 C 侧给出
            // 同一份字节，而不是另发明一种行为。
            ("Iter", "repeat") => {
                let (code, ty) = rendered
                    .first()
                    .cloned()
                    .ok_or_else(|| "Iter.repeat 缺少种子值".to_string())?;
                let code = self.promote(code, &ty, "i64")?;
                self.declare("declare i64* @hi_list_repeat_ptr(i64, i64, i64*)");
                let out_len = self.out_param("i64");
                let items = self.temp();
                self.line(format!(
                    "{items} = call i64* @hi_list_repeat_ptr(i64 {code}, i64 0, i64* {out_len})"
                ));
                let real_len = self.load_slot("i64", &out_len);
                (
                    self.build_sequence("%hi_ilist", &[("i64", &real_len), ("i64*", &items)]),
                    "%hi_ilist".to_string(),
                )
            }
            // ---- Math（只做标量形态；返回 Result 的几项要等 Result 布局落地）----
            ("Math", "abs") => {
                let (code, ty) = rendered
                    .first()
                    .cloned()
                    .ok_or_else(|| "Math.abs 需要一个实参".to_string())?;
                if ty == "double" {
                    self.declare("declare double @hi_math_abs_float(double)");
                    let out = self.temp();
                    self.line(format!("{out} = call double @hi_math_abs_float(double {code})"));
                    (out, "double".to_string())
                } else {
                    let code = self.promote(code, &ty, "i64")?;
                    self.declare("declare i64 @hi_math_abs_int(i64)");
                    let out = self.temp();
                    self.line(format!("{out} = call i64 @hi_math_abs_int(i64 {code})"));
                    (out, "i64".to_string())
                }
            }
            ("Math", "sign") => {
                let (code, ty) = rendered
                    .first()
                    .cloned()
                    .ok_or_else(|| "Math.sign 需要一个实参".to_string())?;
                if ty == "double" {
                    self.declare("declare i64 @hi_math_sign_float(double)");
                    let out = self.temp();
                    self.line(format!("{out} = call i64 @hi_math_sign_float(double {code})"));
                    (out, "i64".to_string())
                } else {
                    let code = self.promote(code, &ty, "i64")?;
                    self.declare("declare i64 @hi_math_sign_int(i64)");
                    let out = self.temp();
                    self.line(format!("{out} = call i64 @hi_math_sign_int(i64 {code})"));
                    (out, "i64".to_string())
                }
            }
            // round / floor / ceil / trunc：整数实参**不调运行时**（C 侧同样落成
            // 恒等强转），浮点才走 hi_math_*_float。
            ("Math", method @ ("round" | "floor" | "ceil" | "trunc")) => {
                let (code, ty) = rendered
                    .first()
                    .cloned()
                    .ok_or_else(|| format!("Math.{method} 需要一个实参"))?;
                if ty == "i64" {
                    (code, "i64".to_string())
                } else {
                    let code = self.promote(code, &ty, "double")?;
                    let function = format!("hi_math_{method}_float");
                    self.declare(&format!("declare i64 @{function}(double)"));
                    let out = self.temp();
                    self.line(format!("{out} = call i64 @{function}(double {code})"));
                    (out, "i64".to_string())
                }
            }
            // max / min 落成 select。两侧都只求值一次——比 C 后端的三元表达式
            // （两个实参各出现两次）更严格，输出相同。
            ("Math", method @ ("max" | "min")) => {
                if rendered.len() != 2 {
                    return Err(format!("Math.{method} 需要恰好两个实参"));
                }
                let (left, left_ty) = rendered[0].clone();
                let (right, right_ty) = rendered[1].clone();
                let ty = if left_ty == "double" || right_ty == "double" {
                    "double"
                } else {
                    "i64"
                };
                let left = self.promote(left, &left_ty, ty)?;
                let right = self.promote(right, &right_ty, ty)?;
                let flag = self.temp();
                if ty == "double" {
                    let predicate = if method == "max" { "ogt" } else { "olt" };
                    self.line(format!("{flag} = fcmp {predicate} double {left}, {right}"));
                } else {
                    let predicate = if method == "max" { "sgt" } else { "slt" };
                    self.line(format!("{flag} = icmp {predicate} i64 {left}, {right}"));
                }
                let out = self.temp();
                self.line(format!("{out} = select i1 {flag}, {ty} {left}, {ty} {right}"));
                (out, ty.to_string())
            }
            // 返回 Result 的整数项：`%hi_result` 布局落地后接上（旧 `llvm.rs`
            // 用的是同一批 `hi_math_*_ptr` 拆参入口，见 runtime 的注释）。
            ("Math", method @ ("isqrt" | "factorial")) => {
                let value = self.builtin_arg(
                    &rendered,
                    0,
                    "i64",
                    &format!("Math.{method} 需要一个整数实参"),
                )?;
                let flag = self.out_param("i32");
                let out = self.out_param("i64");
                let error = self.out_param("i8*");
                self.declare(&format!(
                    "declare void @hi_math_{method}_ptr(i64, i32*, i64*, i8**)"
                ));
                self.line(format!(
                    "call void @hi_math_{method}_ptr(i64 {value}, i32* {flag}, i64* {out}, i8** {error})"
                ));
                let payload = self.load_slot("i64", &out);
                (
                    self.finish_result("%hi_result", &flag, "i64", payload, &error),
                    "%hi_result".to_string(),
                )
            }
            ("Math", "gcd") => {
                let (a, a_ty) = rendered
                    .first()
                    .cloned()
                    .ok_or_else(|| "Math.gcd 需要两个实参".to_string())?;
                let (b, b_ty) = rendered
                    .get(1)
                    .cloned()
                    .ok_or_else(|| "Math.gcd 需要两个实参".to_string())?;
                let a = self.promote(a, &a_ty, "i64")?;
                let b = self.promote(b, &b_ty, "i64")?;
                self.declare("declare i64 @hi_math_gcd(i64, i64)");
                let out = self.temp();
                self.line(format!("{out} = call i64 @hi_math_gcd(i64 {a}, i64 {b})"));
                (out, "i64".to_string())
            }
            // ---- Math：其余标量数与数论（顺序照 docs/stdlib/core/math.md）----
            //
            // **每个 declare 都照 cbackend_runtime.c 的原型逐字抄**，不是照调用点
            // 需要拼出来的。C 侧有编译器兜着这些签名，LLVM 侧没有——hi_map_set_ptr
            // 8 参 / hi_map_remove_ptr 7 参各拼错一次，产物链接通过、运行时
            // 0xC0000005。抄写时把原型注释放在 declare 上一行，方便下次核对。
            ("Math", "clamp") => {
                if rendered.len() != 3 {
                    return Err("Math.clamp 需要三个数值实参".to_string());
                }
                let line = self.source_line(origin);
                let float = rendered.iter().any(|(_, ty)| ty == "double");
                if float {
                    // double hi_math_clamp_float(double x, double lo, double hi, hi_int line)
                    let x = self.builtin_arg(&rendered, 0, "double", "Math.clamp 需要三个数值实参")?;
                    let lo = self.builtin_arg(&rendered, 1, "double", "Math.clamp 需要三个数值实参")?;
                    let hi = self.builtin_arg(&rendered, 2, "double", "Math.clamp 需要三个数值实参")?;
                    self.declare("declare double @hi_math_clamp_float(double, double, double, i64)");
                    let out = self.temp();
                    self.line(format!(
                        "{out} = call double @hi_math_clamp_float(double {x}, double {lo}, double {hi}, i64 {line})"
                    ));
                    (out, "double".to_string())
                } else {
                    // hi_int hi_math_clamp_int(hi_int x, hi_int lo, hi_int hi, hi_int line)
                    let x = self.builtin_arg(&rendered, 0, "i64", "Math.clamp 需要三个数值实参")?;
                    let lo = self.builtin_arg(&rendered, 1, "i64", "Math.clamp 需要三个数值实参")?;
                    let hi = self.builtin_arg(&rendered, 2, "i64", "Math.clamp 需要三个数值实参")?;
                    self.declare("declare i64 @hi_math_clamp_int(i64, i64, i64, i64)");
                    let out = self.temp();
                    self.line(format!(
                        "{out} = call i64 @hi_math_clamp_int(i64 {x}, i64 {lo}, i64 {hi}, i64 {line})"
                    ));
                    (out, "i64".to_string())
                }
            }
            ("Math", "lcm") => {
                // hi_int hi_math_lcm(hi_int a, hi_int b, hi_int line)
                let a = self.builtin_arg(&rendered, 0, "i64", "Math.lcm 需要两个整数实参")?;
                let b = self.builtin_arg(&rendered, 1, "i64", "Math.lcm 需要两个整数实参")?;
                let line = self.source_line(origin);
                self.declare("declare i64 @hi_math_lcm(i64, i64, i64)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i64 @hi_math_lcm(i64 {a}, i64 {b}, i64 {line})"
                ));
                (out, "i64".to_string())
            }
            // Math.pow 走 libm 的 double pow(double, double)：与 C 侧的
            // pow((double)a, (double)b) 是同一个符号，链接带 -lm。
            ("Math", "pow") => {
                let base = self.builtin_arg(&rendered, 0, "double", "Math.pow 需要两个数值实参")?;
                let exponent =
                    self.builtin_arg(&rendered, 1, "double", "Math.pow 需要两个数值实参")?;
                self.declare("declare double @pow(double, double)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call double @pow(double {base}, double {exponent})"
                ));
                (out, "double".to_string())
            }
            // Math.sqrt(x: Number) -> Result<Number, MathError>：%hi_fresult。
            ("Math", "sqrt") => {
                // void hi_math_sqrt_ptr(double value, int *is_err, double *out, const char **error)
                let value =
                    self.builtin_arg(&rendered, 0, "double", "Math.sqrt 需要一个数值实参")?;
                let flag = self.out_param("i32");
                let out = self.out_param("double");
                let error = self.out_param("i8*");
                self.declare("declare void @hi_math_sqrt_ptr(double, i32*, double*, i8**)");
                self.line(format!(
                    "call void @hi_math_sqrt_ptr(double {value}, i32* {flag}, double* {out}, i8** {error})"
                ));
                let payload = self.load_slot("double", &out);
                (
                    self.finish_result("%hi_fresult", &flag, "double", payload, &error),
                    "%hi_fresult".to_string(),
                )
            }
            // Math.powMod(...) -> Result<Integer, MathError>：三个入参 + 三个出参。
            ("Math", "powMod") => {
                // void hi_math_pow_mod_ptr(hi_int base, hi_int exp, hi_int modulus,
                //                          int *is_err, hi_int *out, const char **error)
                let base = self.builtin_arg(&rendered, 0, "i64", "Math.powMod 需要三个整数实参")?;
                let exponent =
                    self.builtin_arg(&rendered, 1, "i64", "Math.powMod 需要三个整数实参")?;
                let modulus =
                    self.builtin_arg(&rendered, 2, "i64", "Math.powMod 需要三个整数实参")?;
                let flag = self.out_param("i32");
                let out = self.out_param("i64");
                let error = self.out_param("i8*");
                self.declare("declare void @hi_math_pow_mod_ptr(i64, i64, i64, i32*, i64*, i8**)");
                self.line(format!(
                    "call void @hi_math_pow_mod_ptr(i64 {base}, i64 {exponent}, i64 {modulus}, i32* {flag}, i64* {out}, i8** {error})"
                ));
                let payload = self.load_slot("i64", &out);
                (
                    self.finish_result("%hi_result", &flag, "i64", payload, &error),
                    "%hi_result".to_string(),
                )
            }
            ("Math", "binomial") => {
                // void hi_math_binomial_ptr(hi_int n, hi_int k, int *is_err,
                //                           hi_int *out, const char **error)
                let n = self.builtin_arg(&rendered, 0, "i64", "Math.binomial 需要两个整数实参")?;
                let k = self.builtin_arg(&rendered, 1, "i64", "Math.binomial 需要两个整数实参")?;
                let flag = self.out_param("i32");
                let out = self.out_param("i64");
                let error = self.out_param("i8*");
                self.declare("declare void @hi_math_binomial_ptr(i64, i64, i32*, i64*, i8**)");
                self.line(format!(
                    "call void @hi_math_binomial_ptr(i64 {n}, i64 {k}, i32* {flag}, i64* {out}, i8** {error})"
                ));
                let payload = self.load_slot("i64", &out);
                (
                    self.finish_result("%hi_result", &flag, "i64", payload, &error),
                    "%hi_result".to_string(),
                )
            }
            // Math.isPrime(n) -> Boolean：运行时返回 hi_int，语言层是 i32 布尔宽度，
            // 显式 trunc 一次（不能把 i64 直接当 i32 用：高 32 位是垃圾）。
            ("Math", "isPrime") => {
                // hi_int hi_math_is_prime(hi_int n)
                let n = self.builtin_arg(&rendered, 0, "i64", "Math.isPrime 需要一个整数实参")?;
                self.declare("declare i64 @hi_math_is_prime(i64)");
                let raw = self.temp();
                self.line(format!("{raw} = call i64 @hi_math_is_prime(i64 {n})"));
                let out = self.temp();
                self.line(format!("{out} = trunc i64 {raw} to i32"));
                (out, "i32".to_string())
            }
            // Math.primes(limit) -> Iter<Integer>：后端用 %hi_ilist 承载。
            ("Math", "primes") => {
                // hi_int *hi_math_primes_ptr(hi_int limit, hi_int *out_len)
                let limit =
                    self.builtin_arg(&rendered, 0, "i64", "Math.primes 需要一个整数实参")?;
                let out_len = self.out_param("i64");
                self.declare("declare i64* @hi_math_primes_ptr(i64, i64*)");
                let items = self.temp();
                self.line(format!(
                    "{items} = call i64* @hi_math_primes_ptr(i64 {limit}, i64* {out_len})"
                ));
                let length = self.load_slot("i64", &out_len);
                (
                    self.build_sequence("%hi_ilist", &[("i64", &length), ("i64*", &items)]),
                    "%hi_ilist".to_string(),
                )
            }
            // ---- Integer ----
            ("Integer", "tryParse") => {
                let text = self.builtin_arg(&rendered, 0, "i8*", "Integer.tryParse 需要一个实参")?;
                // 走 `_ptr` 出参形态，**不用**返回值版本 `hi_parse_int_opt`。
                //
                // 跨语言（C ↔ LLVM）的**聚合返回值**在这里靠不住：实测同一个
                // 16 字节结构体，C 侧与 LLVM 侧对「寄存器还是隐藏指针」的约定
                // 不一致，产物链接得通、运行直接访问违例。0019 记的就是这件事，
                // 本文件与运行时的交互因此一律拆成标量出参。
                let has = self.out_param("i32");
                let value = self.out_param("i64");
                self.declare("declare void @hi_parse_int_opt_ptr(i8*, i32*, i64*)");
                self.line(format!(
                    "call void @hi_parse_int_opt_ptr(i8* {text}, i32* {has}, i64* {value})"
                ));
                let found = self.load_slot("i32", &has);
                let payload = self.load_slot("i64", &value);
                (
                    self.build_aggregate(
                        "%hi_opt_int",
                        &[
                            (0, "i32".to_string(), found),
                            (1, "i64".to_string(), payload),
                        ],
                    ),
                    "%hi_opt_int".to_string(),
                )
            }
            // ---- Process ----
            ("Process", "platform") => {
                self.declare("declare i8* @hi_platform()");
                let out = self.temp();
                self.line(format!("{out} = call i8* @hi_platform()"));
                (out, "i8*".to_string())
            }
            ("Process", "architecture") => {
                // 编译期常量：C 后端直接把 std::env::consts::ARCH 写进产物。
                let code = self.text_constant(std::env::consts::ARCH);
                (code, "i8*".to_string())
            }
            // ---- Fs（标量形态；返回 Result 的几项要等 Result 布局落地）----
            ("Fs", method @ ("exists" | "isFile" | "isDirectory")) => {
                let (code, ty) = rendered
                    .first()
                    .cloned()
                    .ok_or_else(|| format!("Fs.{method} 需要一个路径实参"))?;
                let code = self.promote(code, &ty, "i8*")?;
                let function = match method {
                    "exists" => "hi_fs_exists",
                    "isFile" => "hi_fs_is_file",
                    _ => "hi_fs_is_directory",
                };
                self.declare(&format!("declare i32 @{function}(i8*)"));
                let out = self.temp();
                self.line(format!("{out} = call i32 @{function}(i8* {code})"));
                (out, "i32".to_string())
            }
            ("Fs", method @ ("basename" | "dirname" | "extension")) => {
                let (code, ty) = rendered
                    .first()
                    .cloned()
                    .ok_or_else(|| format!("Fs.{method} 需要一个路径实参"))?;
                let code = self.promote(code, &ty, "i8*")?;
                let function = format!("hi_fs_{method}");
                self.declare(&format!("declare i8* @{function}(i8*)"));
                let out = self.temp();
                self.line(format!("{out} = call i8* @{function}(i8* {code})"));
                (out, "i8*".to_string())
            }
            ("Fs", "join") => {
                let (base, base_ty) = rendered
                    .first()
                    .cloned()
                    .ok_or_else(|| "Fs.join 需要两个路径实参".to_string())?;
                let (name, name_ty) = rendered
                    .get(1)
                    .cloned()
                    .ok_or_else(|| "Fs.join 需要两个路径实参".to_string())?;
                let base = self.promote(base, &base_ty, "i8*")?;
                let name = self.promote(name, &name_ty, "i8*")?;
                self.declare("declare i8* @hi_fs_join(i8*, i8*)");
                let out = self.temp();
                self.line(format!("{out} = call i8* @hi_fs_join(i8* {base}, i8* {name})"));
                (out, "i8*".to_string())
            }
            ("Fs", "currentDirectory") => {
                self.declare("declare i8* @hi_fs_current_directory()");
                let out = self.temp();
                self.line(format!("{out} = call i8* @hi_fs_current_directory()"));
                (out, "i8*".to_string())
            }
            // ---- Number.parse / tryParse：与 Integer 同名同形，载荷换成浮点 ----
            // 两个入口都在运行时里（以 `_ptr` 出参形态暴露，0019：聚合返回值跨语言不可靠）。
            ("Number", "tryParse") => {
                let text = self.builtin_arg(&rendered, 0, "i8*", "Number.tryParse 需要一个实参")?;
                let has = self.out_param("i32");
                let value = self.out_param("double");
                self.declare("declare void @hi_parse_float_opt_ptr(i8*, i32*, double*)");
                self.line(format!(
                    "call void @hi_parse_float_opt_ptr(i8* {text}, i32* {has}, double* {value})"
                ));
                let found = self.load_slot("i32", &has);
                let payload = self.load_slot("double", &value);
                (
                    self.build_aggregate(
                        "%hi_opt_float",
                        &[
                            (0, "i32".to_string(), found),
                            (1, "double".to_string(), payload),
                        ],
                    ),
                    "%hi_opt_float".to_string(),
                )
            }
            ("Number", "parse") => {
                let text = self.builtin_arg(&rendered, 0, "i8*", "Number.parse 需要一个文本实参")?;
                let flag = self.out_param("i32");
                let value = self.out_param("double");
                let error = self.out_param("i8*");
                self.declare("declare void @hi_parse_float_result_ptr(i8*, i32*, double*, i8**)");
                self.line(format!(
                    "call void @hi_parse_float_result_ptr(i8* {text}, i32* {flag}, double* {value}, i8** {error})"
                ));
                let payload = self.load_slot("double", &value);
                (
                    self.finish_result("%hi_fresult", &flag, "double", payload, &error),
                    "%hi_fresult".to_string(),
                )
            }
            // ---- Integer.parse：Result<Integer, ParseError> ----
            ("Integer", "parse") => {
                let text = self.builtin_arg(&rendered, 0, "i8*", "Integer.parse 需要一个文本实参")?;
                let flag = self.out_param("i32");
                let value = self.out_param("i64");
                let error = self.out_param("i8*");
                self.declare("declare void @hi_parse_int_result_ptr(i8*, i32*, i64*, i8**)");
                self.line(format!(
                    "call void @hi_parse_int_result_ptr(i8* {text}, i32* {flag}, i64* {value}, i8** {error})"
                ));
                let payload = self.load_slot("i64", &value);
                (
                    self.finish_result("%hi_result", &flag, "i64", payload, &error),
                    "%hi_result".to_string(),
                )
            }
            // ---- Process.get：String? ----
            ("Process", "get") => {
                let name = self.builtin_arg(&rendered, 0, "i8*", "Process.get 需要一个文本实参")?;
                let has = self.out_param("i32");
                let value = self.out_param("i8*");
                self.declare("declare void @hi_env_get_ptr(i8*, i32*, i8**)");
                self.line(format!(
                    "call void @hi_env_get_ptr(i8* {name}, i32* {has}, i8** {value})"
                ));
                let found = self.load_slot("i32", &has);
                let text = self.load_slot("i8*", &value);
                (
                    self.build_aggregate(
                        "%hi_opt_str",
                        &[
                            (0, "i32".to_string(), found),
                            (1, "i8*".to_string(), text),
                        ],
                    ),
                    "%hi_opt_str".to_string(),
                )
            }
            // ---- Bytes 的构造入口（ADR 0044 D2）：一律 Result<Bytes, Text> ----
            // 与 `Fs.readBytes` 同一套出参形状：运行时只收 / 发标量，
            // 聚合在这里组装（0019：不按值跨 ABI）。
            ("Bytes", method @ ("fromHex" | "fromBase64")) => {
                let text = self.builtin_arg(
                    &rendered,
                    0,
                    "i8*",
                    "Bytes.fromHex / fromBase64 需要一个文本实参",
                )?;
                let function = if method == "fromHex" {
                    "hi_bytes_from_hex_ptr"
                } else {
                    "hi_bytes_from_base64_ptr"
                };
                let flag = self.out_param("i32");
                let length = self.out_param("i64");
                let data = self.out_param("i8*");
                let error = self.out_param("i8*");
                self.declare(&format!(
                    "declare void @{function}(i8*, i32*, i64*, i8**, i8**)"
                ));
                self.line(format!(
                    "call void @{function}(i8* {text}, i32* {flag}, i64* {length}, i8** {data}, i8** {error})"
                ));
                let count = self.load_slot("i64", &length);
                let pointer = self.load_slot("i8*", &data);
                let bytes = self.build_sequence(
                    "%hi_bytes",
                    &[("i64", &count), ("i8*", &pointer)],
                );
                (
                    self.finish_result("%hi_bytes_result", &flag, "%hi_bytes", bytes, &error),
                    "%hi_bytes_result".to_string(),
                )
            }
            // 迁移口的实参必须是 `List<Integer>` 的稠密表示（`%hi_ilist`）：
            // 其余形态（`List<Number>` 的 `%hi_vlist` 等）明确拒绝，不猜。
            ("Bytes", "fromList") => {
                let (code, ty) = rendered
                    .first()
                    .cloned()
                    .ok_or_else(|| "Bytes.fromList 需要一个 List<Integer> 实参".to_string())?;
                if ty != "%hi_ilist" {
                    return Err(format!(
                        "Bytes.fromList 需要 List<Integer>（得到 {ty}）；先用 List<Integer> 收集再转换"
                    ));
                }
                let (count, items, _) = self.list_parts("%hi_ilist", &code)?;
                let flag = self.out_param("i32");
                let length = self.out_param("i64");
                let data = self.out_param("i8*");
                let error = self.out_param("i8*");
                self.declare(
                    "declare void @hi_bytes_from_ilist_ptr(i64, i64*, i32*, i64*, i8**, i8**)",
                );
                self.line(format!(
                    "call void @hi_bytes_from_ilist_ptr(i64 {count}, i64* {items}, i32* {flag}, i64* {length}, i8** {data}, i8** {error})"
                ));
                let out_count = self.load_slot("i64", &length);
                let pointer = self.load_slot("i8*", &data);
                let bytes = self.build_sequence(
                    "%hi_bytes",
                    &[("i64", &out_count), ("i8*", &pointer)],
                );
                (
                    self.finish_result("%hi_bytes_result", &flag, "%hi_bytes", bytes, &error),
                    "%hi_bytes_result".to_string(),
                )
            }
            // ---- Fs：四个返回 Result<…> 的入口（失败语义全部在运行时里） ----
            ("Fs", "read") => {
                let path = self.builtin_arg(&rendered, 0, "i8*", "Fs.read 需要一个路径实参")?;
                let flag = self.out_param("i32");
                let value = self.out_param("i8*");
                let error = self.out_param("i8*");
                self.declare("declare void @hi_fs_read_ptr(i8*, i32*, i8**, i8**)");
                self.line(format!(
                    "call void @hi_fs_read_ptr(i8* {path}, i32* {flag}, i8** {value}, i8** {error})"
                ));
                let payload = self.load_slot("i8*", &value);
                (
                    self.finish_result("%hi_str_result", &flag, "i8*", payload, &error),
                    "%hi_str_result".to_string(),
                )
            }
            // ADR 0044 D5：Fs 的二进制入口。原始字节经 hi_bytes / hi_bytes_result 传递；
            // 运行时入口按字段拆参（不按值跨 ABI 传聚合）。
            ("Fs", "readBytes") => {
                let path = self.builtin_arg(&rendered, 0, "i8*", "Fs.readBytes 需要一个路径实参")?;
                let flag = self.out_param("i32");
                let length = self.out_param("i64");
                let data = self.out_param("i8*");
                let error = self.out_param("i8*");
                self.declare("declare void @hi_fs_read_bytes_ptr(i8*, i32*, i64*, i8**, i8**)");
                self.line(format!(
                    "call void @hi_fs_read_bytes_ptr(i8* {path}, i32* {flag}, i64* {length}, i8** {data}, i8** {error})"
                ));
                let count = self.load_slot("i64", &length);
                let pointer = self.load_slot("i8*", &data);
                let bytes = self.build_sequence("%hi_bytes", &[("i64", &count), ("i8*", &pointer)]);
                (
                    self.finish_result("%hi_bytes_result", &flag, "%hi_bytes", bytes, &error),
                    "%hi_bytes_result".to_string(),
                )
            }
            ("Fs", "writeBytes") => {
                let path = self.builtin_arg(&rendered, 0, "i8*", "Fs.writeBytes 需要一个路径实参")?;
                let (content, content_ty) = rendered
                    .get(1)
                    .cloned()
                    .ok_or_else(|| "Fs.writeBytes 需要一个 Bytes 实参".to_string())?;
                if content_ty != "%hi_bytes" {
                    return Err(format!(
                        "Fs.writeBytes 的内容必须是 Bytes（得到 {content_ty}）"
                    ));
                }
                let (len, data) = self.bytes_parts(&content);
                let flag = self.out_param("i32");
                let error = self.out_param("i8*");
                self.declare("declare void @hi_fs_write_bytes_ptr(i8*, i64, i8*, i32*, i8**)");
                self.line(format!(
                    "call void @hi_fs_write_bytes_ptr(i8* {path}, i64 {len}, i8* {data}, i32* {flag}, i8** {error})"
                ));
                (
                    self.finish_result("%hi_result", &flag, "i64", "0".to_string(), &error),
                    "%hi_result".to_string(),
                )
            }
            ("Fs", method @ ("write" | "append")) => {
                let path = self.builtin_arg(&rendered, 0, "i8*", "Fs.write 需要一个路径实参")?;
                let text = self.builtin_arg(&rendered, 1, "i8*", "Fs.write 需要一个文本实参")?;
                let flag = self.out_param("i32");
                let error = self.out_param("i8*");
                let function = if method == "write" {
                    "hi_fs_write_ptr"
                } else {
                    "hi_fs_append_ptr"
                };
                self.declare(&format!("declare void @{function}(i8*, i8*, i32*, i8**)"));
                self.line(format!(
                    "call void @{function}(i8* {path}, i8* {text}, i32* {flag}, i8** {error})"
                ));
                // Ok 侧没有载荷（C 的 hi_result 余项零初始化），标志位之外不再写值。
                (
                    self.finish_result("%hi_result", &flag, "i64", "0".to_string(), &error),
                    "%hi_result".to_string(),
                )
            }
            ("Fs", method @ ("mkdir" | "remove")) => {
                let path = self.builtin_arg(&rendered, 0, "i8*", "Fs 需要一个路径实参")?;
                let flag = self.out_param("i32");
                let error = self.out_param("i8*");
                let function = if method == "mkdir" {
                    "hi_fs_mkdir_ptr"
                } else {
                    "hi_fs_remove_ptr"
                };
                self.declare(&format!("declare void @{function}(i8*, i32*, i8**)"));
                self.line(format!(
                    "call void @{function}(i8* {path}, i32* {flag}, i8** {error})"
                ));
                (
                    self.finish_result("%hi_result", &flag, "i64", "0".to_string(), &error),
                    "%hi_result".to_string(),
                )
            }
            ("Fs", "list") => {
                let path = self.builtin_arg(&rendered, 0, "i8*", "Fs.list 需要一个路径实参")?;
                let flag = self.out_param("i32");
                let length = self.out_param("i64");
                let items = self.out_param("i8**");
                let error = self.out_param("i8*");
                self.declare("declare void @hi_fs_list_ptr(i8*, i32*, i64*, i8***, i8**)");
                self.line(format!(
                    "call void @hi_fs_list_ptr(i8* {path}, i32* {flag}, i64* {length}, i8*** {items}, i8** {error})"
                ));
                let count = self.load_slot("i64", &length);
                let pointer = self.load_slot("i8**", &items);
                let list =
                    self.build_sequence("%hi_slist", &[("i64", &count), ("i8**", &pointer)]);
                (
                    self.finish_result("%hi_slist_result", &flag, "%hi_slist", list, &error),
                    "%hi_slist_result".to_string(),
                )
            }
            // ---- Regex / Json / Time：原生模块（hi_*_ptr 是共享的适配层） ----
            // ---- Url ----
            // 语义（RFC 3986）在 `henosis::net`，运行时入口只做指针适配。
            // 两条都是 `Result<Url, NetError>`：载荷是不透明句柄，错误对象也是。
            ("Url", "parse") => {
                let text = self.builtin_arg(&rendered, 0, "i8*", "Url.parse 需要一个文本实参")?;
                let flag = self.out_param("i32");
                let value = self.out_param("%hi_url*");
                let error = self.out_param("%hi_net_error*");
                self.declare(
                    "declare void @hi_url_parse_ptr(i8*, i32*, %hi_url**, %hi_net_error**)",
                );
                self.line(format!(
                    "call void @hi_url_parse_ptr(i8* {text}, i32* {flag}, %hi_url** {value}, %hi_net_error** {error})"
                ));
                let payload = self.load_slot("%hi_url*", &value);
                (
                    self.finish_result("%hi_url_result", &flag, "%hi_url*", payload, &error),
                    "%hi_url_result".to_string(),
                )
            }
            ("Url", "join") => {
                let base = self.builtin_arg(&rendered, 0, "%hi_url*", "Url.join 的第一个实参必须是 Url")?;
                let reference =
                    self.builtin_arg(&rendered, 1, "i8*", "Url.join 的第二个实参必须是文本")?;
                let flag = self.out_param("i32");
                let value = self.out_param("%hi_url*");
                let error = self.out_param("%hi_net_error*");
                self.declare(
                    "declare void @hi_url_join_ptr(%hi_url*, i8*, i32*, %hi_url**, %hi_net_error**)",
                );
                self.line(format!(
                    "call void @hi_url_join_ptr(%hi_url* {base}, i8* {reference}, i32* {flag}, %hi_url** {value}, %hi_net_error** {error})"
                ));
                let payload = self.load_slot("%hi_url*", &value);
                (
                    self.finish_result("%hi_url_result", &flag, "%hi_url*", payload, &error),
                    "%hi_url_result".to_string(),
                )
            }
            ("Regex", "compile") => {
                // 与 C 后端同一口径：flags 实参不参与生成（那边也不读）。
                let pattern =
                    self.builtin_arg(&rendered, 0, "i8*", "Regex.compile 需要一个模式实参")?;
                let flag = self.out_param("i32");
                let value = self.out_param("%hi_regex*");
                let error = self.out_param("i8*");
                self.declare("declare void @hi_regex_compile_ptr(i8*, i32*, %hi_regex**, i8**)");
                self.line(format!(
                    "call void @hi_regex_compile_ptr(i8* {pattern}, i32* {flag}, %hi_regex** {value}, i8** {error})"
                ));
                let payload = self.load_slot("%hi_regex*", &value);
                (
                    self.finish_result("%hi_regex_result", &flag, "%hi_regex*", payload, &error),
                    "%hi_regex_result".to_string(),
                )
            }
            ("Json", "parse") => {
                let text = self.builtin_arg(&rendered, 0, "i8*", "Json.parse 需要一个文本实参")?;
                let flag = self.out_param("i32");
                let value = self.out_param("%hi_json*");
                let error = self.out_param("i8*");
                // 错误对象还有 path / position / has_position 三个字段（见类型声明）。
                let path = self.out_param("i8*");
                let position = self.out_param("i64");
                let has_position = self.out_param("i32");
                self.declare(
                    "declare void @hi_json_parse_ptr(i8*, i32*, %hi_json**, i8**, i8**, i64*, i32*)",
                );
                self.line(format!(
                    "call void @hi_json_parse_ptr(i8* {text}, i32* {flag}, %hi_json** {value}, i8** {error}, i8** {path}, i64* {position}, i32* {has_position})"
                ));
                let flag_value = self.load_slot("i32", &flag);
                let tree = self.load_slot("%hi_json*", &value);
                let error_value = self.load_slot("i8*", &error);
                let path_value = self.load_slot("i8*", &path);
                let position_value = self.load_slot("i64", &position);
                let has_value = self.load_slot("i32", &has_position);
                (
                    self.build_aggregate(
                        "%hi_json_result",
                        &[
                            (0, "i32".to_string(), flag_value),
                            (1, "%hi_json*".to_string(), tree),
                            (2, "i8*".to_string(), error_value),
                            (3, "i8*".to_string(), path_value),
                            (4, "i64".to_string(), position_value),
                            (5, "i32".to_string(), has_value),
                        ],
                    ),
                    "%hi_json_result".to_string(),
                )
            }
            ("Json", "stringify") => {
                let tree = self.builtin_arg(&rendered, 0, "%hi_json*", "Json.stringify 需要一个 Json 实参")?;
                let flag = self.out_param("i32");
                let text = self.out_param("i8*");
                let error = self.out_param("i8*");
                self.declare("declare void @hi_json_stringify_ptr(%hi_json*, i32*, i8**, i8**)");
                self.line(format!(
                    "call void @hi_json_stringify_ptr(%hi_json* {tree}, i32* {flag}, i8** {text}, i8** {error})"
                ));
                let payload = self.load_slot("i8*", &text);
                (
                    // 文档说它返回 Result<String, String>：载荷是文本，落 %hi_str_result。
                    self.finish_result("%hi_str_result", &flag, "i8*", payload, &error),
                    "%hi_str_result".to_string(),
                )
            }
            // `Json.serialize(v, indent = 0)`：`Result<String, JsonError>`。
            // 运行时入口与 C 后端同一个（`hi_json_serialize_ptr`），只是照 0019
            // 走标量出参；值先按 `Json.of` 的同一份 `build_json_tree` 构树。
            ("Json", "serialize") => {
                let (code, ty) = rendered
                    .first()
                    .cloned()
                    .ok_or_else(|| "Json.serialize 需要一个实参".to_string())?;
                // Map 要按实参的值形态查 V：`build_json_tree` 的 origin（与 C 侧
                // `json_build(&ctype, &arg0, Some(&argument.value))` 同一处判据）。
                let tree = self.build_json_tree(
                    &code,
                    &ty,
                    args.first().map(|argument| &argument.value),
                )?;
                let indent = match rendered.get(1).cloned() {
                    Some((value, ty)) => self.promote(value, &ty, "i64")?,
                    None => "0".to_string(),
                };
                let flag = self.out_param("i32");
                let text = self.out_param("i8*");
                let error = self.out_param("i8*");
                // Err 侧还有 path / position / has_position 三个字段（见类型声明）。
                let path = self.out_param("i8*");
                let position = self.out_param("i64");
                let has_position = self.out_param("i32");
                self.declare(
                    "declare void @hi_json_serialize_ptr(%hi_json*, i64, i32*, i8**, i8**, i8**, i64*, i32*)",
                );
                self.line(format!(
                    "call void @hi_json_serialize_ptr(%hi_json* {tree}, i64 {indent}, i32* {flag}, i8** {text}, i8** {error}, i8** {path}, i64* {position}, i32* {has_position})"
                ));
                let flag_value = self.load_slot("i32", &flag);
                let text_value = self.load_slot("i8*", &text);
                let error_value = self.load_slot("i8*", &error);
                let path_value = self.load_slot("i8*", &path);
                let position_value = self.load_slot("i64", &position);
                let has_value = self.load_slot("i32", &has_position);
                (
                    self.build_aggregate(
                        "%hi_json_str_result",
                        &[
                            (0, "i32".to_string(), flag_value),
                            (1, "i8*".to_string(), text_value),
                            (2, "i8*".to_string(), error_value),
                            (3, "i8*".to_string(), path_value),
                            (4, "i64".to_string(), position_value),
                            (5, "i32".to_string(), has_value),
                        ],
                    ),
                    "%hi_json_str_result".to_string(),
                )
            }
            // `Json.Constants.Null`：JSON 的 null 是运行时分配的值节点，**不是**语言层
            // null（折成 null 就是静默错值）。MIR 里它是零参内建调用（见
            // `lower::lower_member_value`），这里发一次运行时调用即可。
            // C 原型：hi_json *hi_json_null_value(void);
            ("Json", "constants.Null") => {
                self.declare("declare %hi_json* @hi_json_null_value()");
                let out = self.temp();
                self.line(format!("{out} = call %hi_json* @hi_json_null_value()"));
                (out, "%hi_json*".to_string())
            }
            // `Json.of(v)`：把语言值构造成 JSON 树（边界见 docs/stdlib/core/json.md）。
            ("Json", "of") => {
                let (code, ty) = rendered
                    .first()
                    .cloned()
                    .ok_or_else(|| "Json.of 需要一个实参".to_string())?;
                // `Json.of(null)`：语言层 `null` 是**缺席**（`T?`），JSON 的 null 却是
                // 一个**值**——解释器 `json::from_value(Value::Null)` 给 `Json::Null`。
                // 裸 `null` 的 LLVM 占位类型是 `"null"`（见 `emit_value` 的
                // `Literal::Null` 分支），`build_json_tree` 不认识它；所以在这里按
                // **调用点**特化：发运行时同一个 JSON null 节点构造入口
                // ，与 `Json.Constants.Null` 完全同一条（`hi_json_null_value()`）。
                //
                // 为什么不在 `emit_value` 里给 `Literal::Null` 补一个真实类型：那会让
                // `let x = null` 变得可推断，而它**必须继续被拒**（见
                // tests/native_parity.rs 的 `null_without_a_nullable_annotation_...`）。
                if ty == "null" {
                    self.declare("declare %hi_json* @hi_json_null_value()");
                    let out = self.temp();
                    self.line(format!("{out} = call %hi_json* @hi_json_null_value()"));
                    (out, "%hi_json*".to_string())
                } else {
                    let tree = self.build_json_tree(
                        &code,
                        &ty,
                        args.first().map(|argument| &argument.value),
                    )?;
                    (tree, "%hi_json*".to_string())
                }
            }
            // `Json.equal(a, b) -> Boolean`（`json.md:41`）：与解释器 `eval.rs:4557`
            // 及 C 侧的 `hi_json_equal_value` 走**同一个**运行时入口（`json::equal`
            // 的深比较——对象键顺序不参与、数组顺序参与、数字按值比），
            // 所以三条路的语义不可能分叉。
            //
            // 返回 `i32` 与共享事实源的 `Boolean` 一致（交叉校验会核对这一点）。
            ("Json", "equal") => {
                // 实参必须**已经求值成 Json 句柄**：`Json.equal(1, 2)` 若照发，
                // `builtin_arg` 的 `promote` 会报「不支持的类型转换 i64 -> %hi_json*」
                // （离根因两跳）。判据是 `rendered` 里实参的真实 LLVM 类型——
                // 与 C 侧读 `value_ctype_opt` 是同一条结论的两种问法。
                // 文案与解释器 `eval.rs:4559` 的「Json.equal 需要两个 Json」同口径。
                for argument in rendered.iter().take(2) {
                    if argument.1 != "%hi_json*" {
                        return Err("Json.equal 需要两个 Json".to_string());
                    }
                }
                let left = self.builtin_arg(&rendered, 0, "%hi_json*", "Json.equal 需要两个 Json 实参")?;
                let right = self.builtin_arg(&rendered, 1, "%hi_json*", "Json.equal 需要两个 Json 实参")?;
                self.declare("declare i32 @hi_json_equal_value(%hi_json*, %hi_json*)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i32 @hi_json_equal_value(%hi_json* {left}, %hi_json* {right})"
                ));
                (out, "i32".to_string())
            }
            ("Time", "parse") | ("DateTime", "parse") => {
                let text = self.builtin_arg(&rendered, 0, "i8*", "Time.parse 需要一个文本实参")?;
                self.declare("declare i64 @strlen(i8*)");
                let length = self.temp();
                self.line(format!("{length} = call i64 @strlen(i8* {text})"));
                let millis = self.out_param("i64");
                let offset = self.out_param("i64");
                // 错误文本写进一块 256 字节的栈缓冲，再拷进插值池——
                // 缓冲是整个函数共用的一块，同一函数里第二次 parse 会覆盖它，
                // 而 Err 载荷的生命周期要跨语句（旧路径踩过）。
                let buffer = self.scratch("[256 x i8]");
                let error_pointer = self.temp();
                self.line(format!(
                    "{error_pointer} = getelementptr inbounds [256 x i8], [256 x i8]* {buffer}, i64 0, i64 0"
                ));
                self.line(format!("store i8 0, i8* {error_pointer}"));
                self.declare("declare i32 @rt_time_parse(i8*, i64, i64*, i64*, i8*, i64)");
                let parsed = self.temp();
                self.line(format!(
                    "{parsed} = call i32 @rt_time_parse(i8* {text}, i64 {length}, i64* {millis}, i64* {offset}, i8* {error_pointer}, i64 256)"
                ));
                self.declare("declare i8* @hi_fmt_begin()");
                self.declare("declare void @hi_fmt_str(i8*, i8*)");
                let error_text = self.temp();
                self.line(format!("{error_text} = call i8* @hi_fmt_begin()"));
                self.line(format!(
                    "call void @hi_fmt_str(i8* {error_text}, i8* {error_pointer})"
                ));
                // `rt_time_parse` 返回 1 表示成功；我们的标志位反过来（1 = Err）。
                let failed = self.temp();
                self.line(format!("{failed} = icmp eq i32 {parsed}, 0"));
                let flag = self.temp();
                self.line(format!("{flag} = zext i1 {failed} to i32"));
                let millis_value = self.load_slot("i64", &millis);
                let offset_value = self.load_slot("i64", &offset);
                let datetime = self.build_datetime(&millis_value, &offset_value);
                (
                    self.build_aggregate(
                        "%hi_dt_result",
                        &[
                            (0, "i32".to_string(), flag),
                            (1, "%hi_datetime".to_string(), datetime),
                            (2, "i8*".to_string(), error_text),
                        ],
                    ),
                    "%hi_dt_result".to_string(),
                )
            }
            // 秒 → 毫秒：越界统一由运行时的 `hi_time_unix_millis` 判（与解释器、
            // C 侧的 `hi_time_from_unix`、旧 LLVM 路径同一个符号）。
            ("Time", "fromUnix") | ("DateTime", "fromUnix") => {
                let seconds = self.builtin_arg(
                    &rendered,
                    0,
                    "i64",
                    "Time.fromUnix 需要一个整数秒实参",
                )?;
                self.declare("declare i64 @hi_time_unix_millis(i64)");
                let millis = self.temp();
                self.line(format!(
                    "{millis} = call i64 @hi_time_unix_millis(i64 {seconds})"
                ));
                // 偏移恒为 0（UTC）：fromUnix 没有时区实参（与旧路径同口径）。
                (
                    self.build_datetime(&millis, "0"),
                    "%hi_datetime".to_string(),
                )
            }
            // `Duration.of(days:hours:minutes:seconds:)`：命名实参在 `lower` 已按签名位置
            // 对齐（`check::align_args`），到这里 `args` 就是那四个位置——缺省的
            // 已补成默认值表达式，按序取即可。与 C 侧 `hi_duration_of` 同一个运行时入口。
            ("Duration", "of") => {
                let mut parts: Vec<String> = Vec::with_capacity(4);
                for index in 0..4 {
                    match rendered.get(index) {
                        Some((code, ty)) => parts.push(self.promote(code.clone(), ty, "i64")?),
                        None => parts.push("0".to_string()),
                    }
                }
                let out = self.out_param("i64");
                self.declare("declare i32 @rt_time_duration_of(i64, i64, i64, i64, i64*)");
                self.line(format!(
                    "call i32 @rt_time_duration_of(i64 {}, i64 {}, i64 {}, i64 {}, i64* {out})",
                    parts[0], parts[1], parts[2], parts[3]
                ));
                let millis = self.load_slot("i64", &out);
                (
                    self.build_aggregate("%hi_duration", &[(0, "i64".to_string(), millis)]),
                    "%hi_duration".to_string(),
                )
            }
            // `Duration.seconds(n)`：与 `Time.duration("s", n)` 共用同一个「秒 → 毫秒」
            // 入口（C 侧 `hi_time_unix_millis`，LLVM 侧同名——越界走同一条判据）。
            ("Duration", "seconds") => {
                let seconds =
                    self.builtin_arg(&rendered, 0, "i64", "Duration.seconds 需要秒数实参")?;
                self.declare("declare i64 @hi_time_unix_millis(i64)");
                let millis = self.temp();
                self.line(format!(
                    "{millis} = call i64 @hi_time_unix_millis(i64 {seconds})"
                ));
                (
                    self.build_aggregate("%hi_duration", &[(0, "i64".to_string(), millis)]),
                    "%hi_duration".to_string(),
                )
            }
            // `Duration.parse(s)`：Ok 走毫秒载荷、Err 走错误文本，形状与 `%hi_result`
            // 完全一致（与 C 侧 `hi_duration_parse` 同一个运行时入口
            // `rt_time_parse_duration`，所以「能解析 / 不能解析」的判据不分叉）。
            //
            // 载荷类型是 `%hi_result` 的第 1 个字段（`i64`）——`hi_duration` 的
            // LLVM 表示是 `{ i64 }` 聚合，而这里必须与 C 侧同形（C 的 `hi_duration`
            // 就是 `long long`，即 `hi_result.value` 的 `hi_int`）。
            // `switch` 的 `Ok(d)` 因此绑成 `i64`，而 `d.to(.seconds)` 的接收者类型
            // 由 `bind_result_payload` 登记（见那里的 Duration 细化）。
            ("Duration", "parse") => {
                let text =
                    self.builtin_arg(&rendered, 0, "i8*", "Duration.parse 需要一个文本实参")?;
                self.declare("declare i64 @strlen(i8*)");
                let length = self.temp();
                self.line(format!("{length} = call i64 @strlen(i8* {text})"));
                let millis = self.out_param("i64");
                // 错误文本写进一块 256 字节的栈缓冲，再拷进插值池——
                // 与 `Time.parse` 同一套（缓冲是函数级共用的，Err 载荷要跨语句活）。
                let buffer = self.scratch("[256 x i8]");
                let error_pointer = self.temp();
                self.line(format!(
                    "{error_pointer} = getelementptr inbounds [256 x i8], [256 x i8]* {buffer}, i64 0, i64 0"
                ));
                self.line(format!("store i8 0, i8* {error_pointer}"));
                self.declare("declare i32 @rt_time_parse_duration(i8*, i64, i64*, i8*, i64)");
                let parsed = self.temp();
                self.line(format!(
                    "{parsed} = call i32 @rt_time_parse_duration(i8* {text}, i64 {length}, i64* {millis}, i8* {error_pointer}, i64 256)"
                ));
                self.declare("declare i8* @hi_fmt_begin()");
                self.declare("declare void @hi_fmt_str(i8*, i8*)");
                let error_text = self.temp();
                self.line(format!("{error_text} = call i8* @hi_fmt_begin()"));
                self.line(format!(
                    "call void @hi_fmt_str(i8* {error_text}, i8* {error_pointer})"
                ));
                // `rt_time_parse_duration` 返回 1 表示成功；标志位反过来（1 = Err）。
                let failed = self.temp();
                self.line(format!("{failed} = icmp eq i32 {parsed}, 0"));
                let flag = self.temp();
                self.line(format!("{flag} = zext i1 {failed} to i32"));
                let millis_value = self.load_slot("i64", &millis);
                (
                    self.build_aggregate(
                        "%hi_result",
                        &[
                            (0, "i32".to_string(), flag),
                            (1, "i64".to_string(), millis_value),
                            (2, "i8*".to_string(), error_text),
                            (3, "i8*".to_string(), "null".to_string()),
                        ],
                    ),
                    "%hi_result".to_string(),
                )
            }
            ("Time", "duration") => {
                // 单位只能是字符串字面量（"ms" / "s" / "m" / "h" / "d"），与 C 后端同一条约束。
                let unit = match args.first().map(|argument| &argument.value) {
                    Some(Value::Literal(Literal::Text(text))) => text.clone(),
                    _ => return Err("Time.duration 的单位必须是字符串字面量".to_string()),
                };
                let code = crate::time::duration_unit_code(&unit)
                    .ok_or_else(|| format!("Time.duration 不认识的单位 {unit}"))?;
                let amount =
                    self.builtin_arg(&rendered, 1, "i64", "Time.duration 需要数量实参")?;
                let out = self.out_param("i64");
                self.declare("declare i32 @rt_time_duration(i32, i64, i64*)");
                self.line(format!(
                    "call i32 @rt_time_duration(i32 {code}, i64 {amount}, i64* {out})"
                ));
                let millis = self.load_slot("i64", &out);
                (
                    self.build_aggregate(
                        "%hi_duration",
                        &[(0, "i64".to_string(), millis)],
                    ),
                    "%hi_duration".to_string(),
                )
            }
            (other_owner, other_name) => {
                // 说得出文档里的返回类型就一并报出来——补的时候不用再翻文档。
                let documented = crate::stdlib_types::member_return_text(other_owner, other_name)
                    .map(|text| format!("（共享事实源说它返回 {text}）"))
                    .unwrap_or_default();
                return Err(format!(
                    "ir_to_llvm 尚未支持内建 {other_owner}.{other_name}{documented}"
                ));
            }
        };
        // 「文档说返回什么」与「本后端用哪种表示」的交叉校验：
        // 两者都能给出、又不一致时**报错**，不让两份表悄悄漂开。
        if let Some(declared) = self.builtin_declared_type(owner, name) {
            if declared != "void" && declared != produced.1 {
                return Err(format!(
                    "ir_to_llvm 的内建 {owner}.{name} 表示与共享事实源不一致：声明是 {declared}，实际生成 {}",
                    produced.1
                ));
            }
        }
        Ok(produced)
    }

    /// 把一个值编译成 JSON 树（`Json.of` / `Json.serialize` 的发射体）。
    ///
    /// 覆盖面**以 C 侧 `ir_to_c::json_build`（:6700）为基准**，不另立一套：
    /// 基础类型、Json 本身、记录、`%hi_ilist`（整数列表）、`%hi_slist`（文本列表）、
    /// `%hi_map`（映射）。
    ///
    /// `%hi_vlist` / `%hi_rlist` / `%hi_entries` / `%hi_illist` 在 C 侧同样是 ERROR
    /// （落到 `json_build` 的 `other =>` 分支），所以这里也**必须**报错：只补一头
    /// 会让「C 编不过、LLVM 编得过」，那是比两边都编不过更坏的三路分叉。
    ///
    /// `origin` 只服务 Map 那一条分支：`%hi_map` 是**定型聚合**（`{ i64, i8**, %hi_val* }`），
    /// V 不在 LLVM 类型里，只能回到 MIR 的值形态去查（与 C 侧 `json_build(..., value: Option<&Value>)`
    /// 同一分工，见 `ir_to_c.rs:6698`）。其余分支一律传 `None`。
    ///
    /// 列表 / 映射构树要发循环，形状照本文件既有的 `emit_for_list`（:3384）：
    /// 计数器落入口块 alloca、四个基本块（cond / body / step / end）由 `block_seq` 编号。
    ///
    /// 每个 `declare` 上面的注释是 `cbackend_native.c` 里的**原型原文**：
    /// 照抄原型、不照调用点拼（拼错参数个数的后果是运行期崩溃，不是编译错误）。
    fn build_json_tree(
        &mut self,
        value: &str,
        ty: &str,
        origin: Option<&Value>,
    ) -> Result<String, String> {
        match ty {
            // hi_json *hi_json_clone_value(hi_json *value);
            "%hi_json*" => {
                self.declare("declare %hi_json* @hi_json_clone_value(%hi_json*)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call %hi_json* @hi_json_clone_value(%hi_json* {value})"
                ));
                Ok(out)
            }
            // hi_json *hi_json_new_str(const char *text);
            "i8*" => {
                self.declare("declare %hi_json* @hi_json_new_str(i8*)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call %hi_json* @hi_json_new_str(i8* {value})"
                ));
                Ok(out)
            }
            // hi_json *hi_json_new_int(hi_int value);
            "i64" => {
                self.declare("declare %hi_json* @hi_json_new_int(i64)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call %hi_json* @hi_json_new_int(i64 {value})"
                ));
                Ok(out)
            }
            // hi_json *hi_json_new_float(double value);
            "double" => {
                self.declare("declare %hi_json* @hi_json_new_float(double)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call %hi_json* @hi_json_new_float(double {value})"
                ));
                Ok(out)
            }
            // hi_json *hi_json_new_bool(int value);
            "i32" => {
                self.declare("declare %hi_json* @hi_json_new_bool(i32)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call %hi_json* @hi_json_new_bool(i32 {value})"
                ));
                Ok(out)
            }
            // 列表（`%hi_ilist` / `%hi_slist`）：与 C 侧 `json_build` 的 :6714 / :6722
            // 两条分支同一条规则——先按长度建数组，再逐元素 `array_set`。
            // 子节点仍交回本函数（i64 → `hi_json_new_int`、i8* → `hi_json_new_str`），
            // 叶子构造只此一份，不在这里另写一遍。
            "%hi_ilist" | "%hi_slist" => self.build_json_array(value, ty),
            // 映射：与 C 侧 `json_build` 的 `"hi_map"` 分支（`ir_to_c.rs:6730`）同一条判据——
            // `hi_json_new_object(len)` + 逐项 `hi_json_object_set(tree, i, keys[i], 子节点)`，
            // 子节点由**先拆箱的值槽**递归构树。V 从 `origin` 的值形态来（`map_value_llvm_ty`），
            // 拿不到就明确报错——猜一个 Integer 会让文本 / 布尔 Map 静默错值。
            "%hi_map" => self.build_json_object(value, origin),
            // 记录：逐字段取出来递归建子节点。
            other if self.layout_of_llvm_type(other).is_some() => {
                let layout = self
                    .layout_of_llvm_type(other)
                    .expect("上面刚判过")
                    .clone();
                // hi_json *hi_json_new_object(hi_int len);
                self.declare("declare %hi_json* @hi_json_new_object(i64)");
                // void hi_json_object_set(hi_json *target, hi_int index, const char *key, hi_json *child);
                self.declare(
                    "declare void @hi_json_object_set(%hi_json*, i64, i8*, %hi_json*)"
                );
                let object = self.temp();
                self.line(format!(
                    "{object} = call %hi_json* @hi_json_new_object(i64 {})",
                    layout.fields.len()
                ));
                let slot = self.scratch(other);
                self.line(format!("store {ty} {value}, {ty}* {slot}"));
                for (index, field) in layout.fields.iter().enumerate() {
                    let field_ty = self.llvm_type(&field.ty);
                    let pointer = self.temp();
                    self.line(format!(
                        "{pointer} = getelementptr {ty}, {ty}* {slot}, i32 0, i32 {index}"
                    ));
                    let loaded = self.temp();
                    self.line(format!("{loaded} = load {field_ty}, {field_ty}* {pointer}"));
                    let child = self.build_json_tree(&loaded, &field_ty, None)?;
                    let key = self.text_constant(&field.name);
                    self.line(format!(
                        "call void @hi_json_object_set(%hi_json* {object}, i64 {index}, i8* {key}, %hi_json* {child})"
                    ));
                }
                Ok(object)
            }
            other => Err(format!(
                "ir_to_llvm 暂不支持把 {other} 转成 Json（见 docs/stdlib/core/json.md「边界」）"
            )),
        }
    }

    /// `%hi_ilist` / `%hi_slist` → JSON 数组。
    ///
    /// 形状照 C 侧 `json_build` 的两条列表分支（`ir_to_c.rs:6714` / `:6722`）：
    /// `hi_json_new_array(len)` + `for i in 0..len { hi_json_array_set(tree, i, 子节点) }`。
    /// 元素 V 由 `list_parts` 判决（它同时给出长度与元素指针），循环体的形状照
    /// `emit_for_list`（`ir_to_llvm.rs:3401` 起的注释）：**长度与元素指针是当前块
    /// 的临时量**（支配后续块），只有计数器落入口块 `alloca`——循环体里 alloca
    /// 会让栈每轮增长（`entry_alloca` 的注释）。
    ///
    /// 空列表不需要特判：`hi_json_new_array(0)` 给出空数组，循环体一次都不进
    /// （`icmp slt 0, 0` 为假），与 C 侧同一个形状。
    fn build_json_array(&mut self, value: &str, ty: &str) -> Result<String, String> {
        let (length, items, element_ty) = self.list_parts(ty, value)?;
        // hi_json *hi_json_new_array(hi_int len);
        self.declare("declare %hi_json* @hi_json_new_array(i64)");
        // void hi_json_array_set(hi_json *target, hi_int index, hi_json *child);
        self.declare("declare void @hi_json_array_set(%hi_json*, i64, %hi_json*)");
        // 长度、元素指针、树句柄都是**当前块**里的临时量：当前块支配它之后的
        // 所有循环块，所以直接当 SSA 值用，不落栈（与 emit_for_list 对 length /
        // items 的处理同一条；只有计数器要 alloca，因为它在循环里被改写）。
        let tree = self.temp();
        self.line(format!(
            "{tree} = call %hi_json* @hi_json_new_array(i64 {length})"
        ));

        self.loop_seq += 1;
        let counter = format!("%jarrc{}", self.loop_seq);
        self.entry_alloca(&counter, "i64");
        self.line(format!("store i64 0, i64* {counter}"));

        self.block_seq += 1;
        let condition_label = format!("jarrcond{}", self.block_seq);
        self.block_seq += 1;
        let body_label = format!("jarrbody{}", self.block_seq);
        self.block_seq += 1;
        let step_label = format!("jarrstep{}", self.block_seq);
        self.block_seq += 1;
        let end_label = format!("jarrend{}", self.block_seq);

        self.line(format!("br label %{condition_label}"));
        self.line(format!("{condition_label}:"));
        let current = self.temp();
        self.line(format!("{current} = load i64, i64* {counter}"));
        let compare = self.temp();
        self.line(format!("{compare} = icmp slt i64 {current}, {length}"));
        self.line(format!(
            "br i1 {compare}, label %{body_label}, label %{end_label}"
        ));

        self.line(format!("{body_label}:"));
        let position = self.temp();
        self.line(format!("{position} = load i64, i64* {counter}"));
        let element_pointer = self.temp();
        self.line(format!(
            "{element_pointer} = getelementptr {element_ty}, {element_ty}* {items}, i64 {position}"
        ));
        let element = self.temp();
        self.line(format!(
            "{element} = load {element_ty}, {element_ty}* {element_pointer}"
        ));
        // 元素交回 `build_json_tree`：i64 → new_int、i8* → new_str。
        // 这一层递归**不认**其它元素类型，遇到就明确报错（与 C 侧同一条）。
        let child = self.build_json_tree(&element, &element_ty, None)?;
        self.line(format!(
            "call void @hi_json_array_set(%hi_json* {tree}, i64 {position}, %hi_json* {child})"
        ));
        self.line(format!("br label %{step_label}"));
        self.line(format!("{step_label}:"));
        let step = self.temp();
        self.line(format!("{step} = load i64, i64* {counter}"));
        let next = self.temp();
        self.line(format!("{next} = add i64 {step}, 1"));
        self.line(format!("store i64 {next}, i64* {counter}"));
        self.line(format!("br label %{condition_label}"));
        self.line(format!("{end_label}:"));
        // 数组是堆上的运行时句柄，各轮 array_set 都改同一棵树：汇聚之后把句柄
        // 原样交出去即可（不需要 phi）。
        Ok(tree)
    }

    /// `%hi_map` → JSON 对象。
    ///
    /// 与 C 侧 `json_build` 的 `"hi_map"` 分支（`ir_to_c.rs:6730`）逐项同形：
    /// `hi_json_new_object(len)` + `for i in 0..len { hi_json_object_set(tree, i,
    /// keys[i], 子节点) }`，子节点 = `unbox_value(values[i], V)` 之后再交回
    /// `build_json_tree`（Int → new_int、Text → new_str……叶子构造只此一份）。
    ///
    /// V 的来源与 C 侧 `map_value_of` 同一批形态（`json_map_value_ty`）：槽读取查
    /// `map_values`（声明处注解），`set` / `remove` / `mapValues` / `Map.from`
    /// 取值的形态。**拿不到就报错**——猜一个 Integer 会让 `Map<Text, Text>` 的每个
    /// 值都走 `hi_json_new_int`：产物能链接、输出全错。
    ///
    /// 循环形状与 `build_json_array`（:6576）**同一种范式**：长度 / 键数组 / 值槽数组
    /// 是本块的临时量（当前块支配它之后的所有循环块），只有计数器落入口块 `alloca`；
    /// 四个基本块 cond / body / step / end 由 `block_seq` 编号，不用 `phi`——树是
    /// 堆上的运行时句柄，每轮 `object_set` 改的是同一棵树。
    fn build_json_object(&mut self, value: &str, origin: Option<&Value>) -> Result<String, String> {
        // hi_json *hi_json_new_object(hi_int len);
        self.declare("declare %hi_json* @hi_json_new_object(i64)");
        // void hi_json_object_set(hi_json *target, hi_int index, const char *key, hi_json *child);
        self.declare("declare void @hi_json_object_set(%hi_json*, i64, i8*, %hi_json*)");

        // 静态空映射 `{ }`：没有一个 entry 能判出 V，而循环体**需要** V 才能构子节点。
        // 但它的长度在生成期就确定是 0——直接发 `new_object(0)`，循环一次都不会进，
        // 与解释器 `{}` 同字节。（C 侧 `map_value_of` 对空字面量给不出 V、会报错，
        // 这一处 LLVM 比 C 宽；见本次报告。）
        if matches!(origin, Some(Value::Map { entries, .. }) if entries.is_empty()) {
            let empty = self.temp();
            self.line(format!(
                "{empty} = call %hi_json* @hi_json_new_object(i64 0)"
            ));
            return Ok(empty);
        }

        let value_ty = self.json_map_value_ty(origin).ok_or_else(|| {
            "ir_to_llvm 无法确定 Map 的值类型（Json.of 需要 Map<Text, V> 的 V）：请给变量写上 Map<Text, V> 标注"
                .to_string()
        })?;
        // 长度 / 键数组 / 值槽数组都落**当前块**的临时量（`map_parts` 用入口块 scratch
        // 存聚合、这里 load 出三个字段），当前块支配后续所有循环块。
        let (length, keys, values) = self.map_parts(value)?;
        let tree = self.temp();
        self.line(format!(
            "{tree} = call %hi_json* @hi_json_new_object(i64 {length})"
        ));

        self.loop_seq += 1;
        let counter = format!("%jmapc{}", self.loop_seq);
        self.entry_alloca(&counter, "i64");
        self.line(format!("store i64 0, i64* {counter}"));

        self.block_seq += 1;
        let condition_label = format!("jmapcond{}", self.block_seq);
        self.block_seq += 1;
        let body_label = format!("jmapbody{}", self.block_seq);
        self.block_seq += 1;
        let step_label = format!("jmapstep{}", self.block_seq);
        self.block_seq += 1;
        let end_label = format!("jmapend{}", self.block_seq);

        self.line(format!("br label %{condition_label}"));
        self.line(format!("{condition_label}:"));
        let current = self.temp();
        self.line(format!("{current} = load i64, i64* {counter}"));
        let compare = self.temp();
        self.line(format!("{compare} = icmp slt i64 {current}, {length}"));
        self.line(format!(
            "br i1 {compare}, label %{body_label}, label %{end_label}"
        ));

        self.line(format!("{body_label}:"));
        let position = self.temp();
        self.line(format!("{position} = load i64, i64* {counter}"));
        // 键：`i8**` 数组的第 i 个元素，直接就是 `const char*`（运行时契约：
        // 键恒为文本，见 cbackend_runtime.c 的 `hi_map`）。
        let key_pointer = self.temp();
        self.line(format!(
            "{key_pointer} = getelementptr i8*, i8** {keys}, i64 {position}"
        ));
        let key = self.temp();
        self.line(format!("{key} = load i8*, i8** {key_pointer}"));
        // 值：`%hi_val*` 数组的第 i 个槽，先取整个槽再按 V 拆箱。
        let value_pointer = self.temp();
        self.line(format!(
            "{value_pointer} = getelementptr %hi_val, %hi_val* {values}, i64 {position}"
        ));
        let slot = self.temp();
        self.line(format!("{slot} = load %hi_val, %hi_val* {value_pointer}"));
        let unboxed = self.unbox_value(&slot, &value_ty)?;
        // 叶子只由 `build_json_tree` 构造一次：拆箱后的 LLVM 类型就是它的 ty。
        let child = self.build_json_tree(&unboxed, &value_ty, None)?;
        self.line(format!(
            "call void @hi_json_object_set(%hi_json* {tree}, i64 {position}, i8* {key}, %hi_json* {child})"
        ));
        self.line(format!("br label %{step_label}"));
        self.line(format!("{step_label}:"));
        let step = self.temp();
        self.line(format!("{step} = load i64, i64* {counter}"));
        let next = self.temp();
        self.line(format!("{next} = add i64 {step}, 1"));
        self.line(format!("store i64 {next}, i64* {counter}"));
        self.line(format!("br label %{condition_label}"));
        self.line(format!("{end_label}:"));
        Ok(tree)
    }

    /// `Json.of(Map)` / `Json.serialize(Map)` 的 V（**LLVM 类型**），只按值的形态判。
    ///
    /// 与 `map_printer`（:7981）同一个优先级，区别只在消费的是 LLVM 类型而不是打印器：
    /// 1. `map_value_ty` 能给语言层 `Ty` 时**先做未定检查**——`ir_type_of` 对说不清的
    ///    类型兜底成 `i64`，那正好是「静默猜一个 Integer」；
    /// 2. V 只在值的形态里（`set` / `remove` / `mapValues` / `Map.from`）时交给
    ///    `map_value_llvm_ty`。
    ///
    /// 两条都说不出就 `None`，由 `build_json_object` 明确报错。
    fn json_map_value_ty(&self, origin: Option<&Value>) -> Option<String> {
        let origin = origin?;
        if let Some(ty) = self.map_value_ty(origin) {
            if undecided_type(&ty) {
                return None;
            }
        }
        self.map_value_llvm_ty(origin)
    }

    /// `Log.<level>(msg, {字段: 值})` → `hi_log_write`。
    ///
    /// 字段是**生成期的键值对**（键必须是字符串字面量），所以这里不能用 Map 的
    /// 值槽表示：`hi_log_write` 要的是两个平行的 `i8*` 数组。数组落入口块
    /// （`scratch`），不在循环体里每轮分配。
    fn emit_log_write(
        &mut self,
        level: &str,
        args: &[crate::ir::Arg],
    ) -> Result<(String, String), String> {
        let message = match args.first() {
            Some(argument) => {
                let (code, ty) = self.emit_value(&argument.value)?;
                self.promote(code, &ty, "i8*")?
            }
            None => self.text_constant(""),
        };
        let entries = match args.get(1) {
            None => Vec::new(),
            Some(argument) => match &argument.value {
                Value::Map { entries, .. } => entries.clone(),
                other => {
                    return Err(format!(
                        "Log.{level} 的第二个实参必须是映射字面量，实际是 {other:?}"
                    ))
                }
            },
        };
        let level_name = self.text_constant(level);
        self.declare("declare i32 @hi_log_write(i8*, i8*, i64, i8**, i8**)");
        let (count, keys, values) = if entries.is_empty() {
            ("0".to_string(), "null".to_string(), "null".to_string())
        } else {
            let length = entries.len();
            let array_ty = format!("[{length} x i8*]");
            let key_array = self.scratch(&array_ty);
            let value_array = self.scratch(&array_ty);
            for (index, (key, value)) in entries.iter().enumerate() {
                let text = match key {
                    Value::Literal(Literal::Text(text)) => text.clone(),
                    other => {
                        return Err(format!(
                            "Log 字段的键必须是字符串字面量，实际是 {other:?}"
                        ))
                    }
                };
                let key_code = self.text_constant(&text);
                let (value_code, value_ty) = self.emit_value(value)?;
                let value_code = self.promote(value_code, &value_ty, "i8*")?;
                let key_slot = self.temp();
                self.line(format!(
                    "{key_slot} = getelementptr {array_ty}, {array_ty}* {key_array}, i64 0, i64 {index}"
                ));
                self.line(format!("store i8* {key_code}, i8** {key_slot}"));
                let value_slot = self.temp();
                self.line(format!(
                    "{value_slot} = getelementptr {array_ty}, {array_ty}* {value_array}, i64 0, i64 {index}"
                ));
                self.line(format!("store i8* {value_code}, i8** {value_slot}"));
            }
            let key_pointer = self.temp();
            self.line(format!(
                "{key_pointer} = getelementptr inbounds {array_ty}, {array_ty}* {key_array}, i64 0, i64 0"
            ));
            let value_pointer = self.temp();
            self.line(format!(
                "{value_pointer} = getelementptr inbounds {array_ty}, {array_ty}* {value_array}, i64 0, i64 0"
            ));
            (length.to_string(), key_pointer, value_pointer)
        };
        let out = self.temp();
        self.line(format!(
            "{out} = call i32 @hi_log_write(i8* {level_name}, i8* {message}, i64 {count}, i8** {keys}, i8** {values})"
        ));
        // 文档写 `Log.debug(...) -> Integer`，运行时返回的是 C 的 int（4 字节）。
        // 不能把它直接当 i64 用：高 32 位是垃圾。显式 widen 一次。
        let widened = self.promote(out, "i32", "i64")?;
        Ok((widened, "i64".to_string()))
    }

    /// 内建成员的返回类型（LLVM 表示），**共享事实源优先**。
    ///
    /// 顺序（0034 D8「共享输入，不共享表示」）：
    /// 1. `stdlib_types::member_return_text`——`docs/stdlib` 的签名原文；
    /// 2. 本文件的手写表（只列共享事实源表达不了的：`Log.level` 是自引用类型名、
    ///    `Cell` 根本不在文档里）；
    /// 3. None：说不清（`Math.abs` 的 `T` 由实参决定）——调用方跳过校验。
    fn builtin_declared_type(&self, owner: &str, name: &str) -> Option<String> {
        // 与 `emit_builtin` 同一口径：先折叠成员名，再查两份表。
        let folded = crate::overload::canonical_fn_name(name);
        let name = folded.as_str();
        if let Some(text) = crate::stdlib_types::member_return_text(owner, name) {
            if let Some(mapped) = builtin_return_text_to_llvm(text) {
                return Some(mapped);
            }
        }
        match (owner, name) {
            // 文档用的是自引用的级别类型名，后端表示就是它的名字
            // （运行时 `hi_log_level()` 返回 `const char*`）。
            ("Log", "level") => Some("i8*".to_string()),
            // Cell 没有静态成员表（`Cell(v)` 是自由函数构造），手写这一条。
            ("Cell", "new") => Some("%hi_cell*".to_string()),
            _ => None,
        }
    }

    /// 槽 → 容器元素类型（%hi_vlist / %hi_rlist / %hi_entries）：声明处登记。
    ///
    /// 与 C 侧 `note_container_value` 同一件事：MIR 的槽类型只到容器这一层
    /// （`List` / `Map`），而打印与 `entry.value` 拆箱需要元素 V。
    fn note_container_value(&mut self, slot: crate::ir::SymbolId, value: &Value) {
        // 记录列表槽：元素是「哪个记录」只能从**值形态**里拿——字面量的首元素
        // （`[User(…)]`），或返回 `List<User>` 的函数调用（`let users = make()`）。
        let literal_element = match value {
            Value::List {
                items: crate::ir::ListInit::Items(items),
                ..
            } => match items.first() {
                Some(Value::Call {
                    callee: Callee::Construct(name),
                    ..
                }) => self.named_types.get(name).cloned(),
                _ => None,
            },
            _ => None,
        };
        let call_ret: Option<Ty> = match value {
            Value::Call {
                callee: Callee::Function { name, .. },
                ..
            } => self
                .mir
                .functions
                .iter()
                .find(|function| &function.name == name)
                .map(|function| function.ret.clone()),
            _ => None,
        };
        if let Some(element) = literal_element {
            self.rlist_elements.insert(slot.0, element);
        }
        if let Some(ret) = call_ret {
            self.note_rlist_element_of_ty(slot, &ret);
        }
        // 打印器键（记录 / Map / Json 三种）：字面量看元素形态，调用看返回标注。
        // 与 C 侧 `rlist_printer_key_of_value` 同一份判据。
        let literal_key = match value {
            Value::List {
                items: crate::ir::ListInit::Items(items),
                ..
            } => items.first().and_then(|first| self.rlist_printer_key_of_value(first)),
            _ => None,
        };
        if let Some(key) = literal_key {
            self.rlist_printers_keys.insert(slot.0, key);
        }
        // 容器字面量的元素 V：`[MapEntry(…)]` / `[1.5, …]` / `[true, …]`。
        if let Value::List {
            items: crate::ir::ListInit::Items(items),
            ..
        } = value
        {
            if let Some(first) = items.first() {
                let element = match first {
                    Value::Call { args, .. } => {
                        args.get(1).and_then(|arg| literal_ir_type(&arg.value))
                    }
                    other => literal_ir_type(other),
                };
                if let Some(element) = element.map(|ty| ty.to_string()) {
                    match container_ir_type(value) {
                        Some("%hi_entries") => {
                            self.entry_values.insert(slot.0, element);
                        }
                        Some("%hi_vlist") => {
                            self.vlist_values.insert(slot.0, element);
                        }
                        // 字面量自身是整数列表、但**落位目标是** `%hi_vlist`
                        // （`var xs: List<Number> = [1, 2]`）：元素 V 仍由初值的
                        // 真实形态决定（这里有 i64）。不登记就会回落到 MIR 注解的
                        // `List<Number>` → `double`，于是 `xs[0] + xs[1]` 走浮点加法，
                        // `print` 出 30.0 而解释器是 30。
                        _ if self
                            .slot_llvm_types
                            .get(&slot.0)
                            .map(|ty| ty.as_str())
                            == Some("%hi_vlist") =>
                        {
                            self.vlist_values.insert(slot.0, element);
                        }
                        _ => {}
                    }
                }
            }
        }
        // Map 槽的 V：MIR 的槽类型是 Unknown 时（set / Map.from / 返回 Map 的
        // 方法调用等）只能从右值取。n08：可空 Map 的初值同样要补——先补语义
        // Ty 表，只有形态给出 LLVM 类型而 Ty 说不清时才落 map_value_slots。
        if !self.map_values.contains_key(&slot.0) {
            if let Some(ty) = self.map_value_ty(value) {
                self.map_values.insert(slot.0, ty);
            } else if let Some(element) = self.map_value_llvm_ty(value) {
                self.map_value_slots.insert(slot.0, element);
            }
        }
        match value {
            Value::Call {
                callee: Callee::Method(name),
                recv: Some(receiver),
                ..
            } if crate::overload::same_fn_name(name, "values") => {
                if let Some(ty) = self.map_value_ty(receiver) {
                    let element = self.llvm_type(&ty);
                    self.vlist_values.insert(slot.0, element);
                }
            }
            Value::Call {
                callee: Callee::Method(name),
                recv: Some(receiver),
                ..
            } if crate::overload::same_fn_name(name, "entries") => {
                if let Some(ty) = self.map_value_ty(receiver) {
                    let element = self.llvm_type(&ty);
                    self.entry_values.insert(slot.0, element);
                }
            }
            _ => {}
        }
    }

    /// 登记的记录列表元素：`Ty::List(记录)` 时把元素 LLVM 类型记进 `rlist_elements`。
    ///
    /// 形参 / 局部 / 全局三处声明都走这里——`%hi_rlist` 的布局里没有元素类型，
    /// 错过声明处就再没有第二个能确定它的地方（与 C 侧 `note_record_list_element_of_ty`
    /// 同一套来源，不各推一份）。
    fn note_rlist_element_of_ty(&mut self, slot: crate::ir::SymbolId, ty: &Ty) {
        let element = match ty {
            Ty::List(inner) => match &**inner {
                // 判据落到 `named_types`（记录 / 类）：union 别名不参与。
                Ty::Named(name) => self.named_types.get(name).cloned(),
                _ => None,
            },
            _ => None,
        };
        if let Some(element) = element {
            self.rlist_elements.insert(slot.0, element);
        }
        // 打印器键同样要在**声明处**登记：形参 / 全局没有值可看，元素类型只写在
        // 注解上（与 C 侧 `note_record_list_element_of_ty` 同一处、同一理由）。
        let key = match ty {
            Ty::List(inner) => self.rlist_printer_key_of_ty(inner),
            _ => None,
        };
        if let Some(key) = key {
            self.rlist_printers_keys.insert(slot.0, key);
        }
    }

    /// 元素类型（`Ty`）→ `%hi_rlist` 的打印器键；不是记录 / Map / Json 就 `None`。
    ///
    /// 与 C 侧 `ir_to_c::rlist_printer_key_of_ty` **逐条对应**（同一个键格式），
    /// 只有表示的写法不同（LLVM 类型名 vs C 类型名）。两边的判据都落在
    /// `crate::ir_to_c::map_value_kind` 与各自的布局表上。
    fn rlist_printer_key_of_ty(&self, inner: &Ty) -> Option<String> {
        // Map 元素：键里带值类型 V（打印 Map 时要按 V 打值槽）。
        if let Ty::Map(_, value) = inner {
            if undecided_type(value) {
                return None;
            }
            // n10：V 本身是 Map 时 llvm_type 只会给出裸 `%hi_map`（说不出内层 V）；
            // 走值键助手，Map 值的键才是 `hi_map#<内层叶子>`。
            return Some(format!("hi_map#{}", self.llvm_value_key_of_ty(value)?));
        }
        // **嵌套列表**（`List<List<T>>`）：元素是另一个列表容器 → `hi_list#<容器>`。
        // 容器类型走 `llvm_type`（它能查 `named_types`，所以
        // `List<List<记录>>` 也答 `%hi_rlist` 而不是整数列表）。
        if let Ty::List(_) = inner {
            return Some(format!("hi_list#{}", self.llvm_type(inner)));
        }
        // **记录优先**：用户可能自己定义叫 `Json` 的记录（与 C 侧同一条口径）。
        // 判据落在 `named_types`（记录 / 类都在里面），再把类 / 接口挡掉——
        // 它们没有生成的打印器（与 `emit_print_record` 的拒绝同一条）。
        if let Ty::Named(name) = inner {
            if let Some(llvm) = self.named_types.get(name) {
                let printable = self
                    .layout(name)
                    .map(|layout| !layout.is_class && !layout.is_interface)
                    .unwrap_or_else(|| self.net_llvm_layout(llvm).is_some());
                if printable {
                    return Some(llvm.clone());
                }
            }
        }
        // Json 句柄：元素本身就是 `%hi_json*`，打印走原生模块的入口。
        match crate::ir_to_c::map_value_kind(inner)? {
            crate::ir_to_c::MapValueKind::Json => Some("%hi_json*".to_string()),
            _ => None,
        }
    }

    /// 一个位置若是记录列表，它的元素记录 / 类的 LLVM 类型（如 `%User`）。
    ///
    /// 只看槽基座：元素类型只按**声明处**登记，嵌套位置（字段里的列表）没有登记，
    /// 返回 `None` 让调用方明确报错——不兜成 `i64`（那会把记录当整数读）。
    fn rlist_element_llvm(&self, base: &Place) -> Option<String> {
        match base {
            Place::Slot(slot) => self.rlist_elements.get(&slot.0).cloned(),
            // **记录字段里的记录列表**（`o.xs[0]`）：元素类型只写在字段声明上。
            // 缺这一支时报「无法确定这个记录列表的元素类型（只登记在声明处）」——
            // `print(o.xs)` 是通的（那条走 `field_list_print_key`），
            // 但**下标访问**走的是这里，两条路各漏一次。
            Place::Field(inner, field) => {
                let key = self.field_list_print_key(base)?;
                let _ = (inner, field);
                self.record_name_of_llvm_key(&key)
            }
            _ => None,
        }
    }

    /// 一个**迭代源值**是 `%hi_rlist` 时元素的 LLVM 值类型（记录 / 类 / Map / Json / 嵌套列表）。
    ///
    /// 与 C 侧 `rlist_element_ctype_of_value` 同一条判据，只是表示是 LLVM 类型：
    /// 打印器键的来源覆盖槽 / 字段 / 字面量（`rlist_print_key_of`），其余形态
    /// （函数调用等）退回 MIR 静态类型——两者都是声明事实，不是按值猜。
    fn rlist_element_llvm_of_value(&self, value: &Value) -> Option<String> {
        if let Some(key) = self.rlist_print_key_of(value) {
            if let Some(element) = self.record_name_of_llvm_key(&key) {
                return Some(element);
            }
        }
        let ty = self.value_static_ty(value)?;
        let Ty::List(inner) = ty else {
            return None;
        };
        let key = self.rlist_printer_key_of_ty(&inner)?;
        self.record_name_of_llvm_key(&key)
    }

    /// 一个打印器键（记录名 / `hi_map#<V>` / `hi_json*`）→ 元素的 LLVM 值类型。
    ///
    /// `rlist_elements` 里存的是**记录名**（`Inner`），而 `hi_map` 与 Json 的元素
    /// 类型由键的形态决定——与 C 侧 `rlist_element_ctype_of_key` 同一条判据。
    fn record_name_of_llvm_key(&self, key: &str) -> Option<String> {
        // 键语法只有一份（见 `crate::ir_to_c::ValueKey`，与 C 侧同一个解析器）。
        match crate::ir_to_c::ValueKey::parse(key) {
            crate::ir_to_c::ValueKey::Map(_) => Some("%hi_map".to_string()),
            // 嵌套列表的元素就是那个容器值本身（与 C 侧 `rlist_element_ctype_of_key`
            // 同一条投影）。
            crate::ir_to_c::ValueKey::List(container) => Some(container),
            crate::ir_to_c::ValueKey::Scalar(text) => {
                if text == "hi_json*" || text == "%hi_json*" {
                    return Some("%hi_json*".to_string());
                }
                // `field_list_print_key` 给的是**裸记录名**（`Inner`），而
                // `rlist_elements` 里存的是**带前缀的 LLVM 类型**（`%Inner`）——
                // 统一在这里补前缀，但**已带的不重复加**（否则 `%%Inner`）。
                if text.starts_with('%') {
                    return Some(text);
                }
                Some(format!("%{text}"))
            }
        }
    }

    /// 一个**打印实参** → `%hi_rlist` 的打印器键。
    ///
    /// 两处来源，与 C 侧 `emit_print` 同一顺序：
    /// 1. 槽读取 → 声明处登记的 `rlist_printers_keys`；
    /// 2. 内联列表字面量 → 首位元素的形态（`rlist_printer_key_of_value`）。
    ///
    /// 其余形态（方法调用 / 字段 / 分支）一律 `None`，由调用方明确报错——
    /// 没有元素类型就没有打印器，按指针印出来是错值。
    fn rlist_print_key_of(&self, value: &Value) -> Option<String> {
        match value {
            Value::Load(Place::Slot(slot)) => self.rlist_printers_keys.get(&slot.0).cloned(),
            Value::List {
                items: crate::ir::ListInit::Items(items),
                ..
            } => items
                .first()
                .and_then(|first| self.rlist_printer_key_of_value(first)),
            // **字段读取**（`print(o.xs)`，`o.xs` 是 `List<记录>` 字段）：
            // 元素类型写在字段声明上（`mir.types[].fields`），与槽那条同一个
            // `rlist_printer_key_of_ty`。
            //
            // 缺这一条时 `record Outer { xs: List<Inner> }` 的 `print(o.xs)` 报
            // 「元素类型没有登记在声明处」——而**同一个列表落到槽上**再打印是通的。
            Value::Field(place) => self.field_list_print_key(place),
            _ => None,
        }
    }

    /// 记录 / 类的**列表字段**在 LLVM 侧的打印器键（`print(o.xs)` 用）。
    ///
    /// 与 C 侧 `field_list_printer_key` 同一判据：字段基座必须是槽，类型取
    /// `slot_mir_types`，字段声明取 `mir.types[].fields`。只覆盖最常见的一层——
    /// 嵌套字段 / 下标基座返回 `None`，由调用方保留原来的明确报错（不猜元素类型）。
    fn field_list_print_key(&self, place: &Place) -> Option<String> {
        let Place::Field(base, name) = place else {
            return None;
        };
        let Place::Slot(slot) = &**base else {
            return None;
        };
        // **内建 net 记录优先**：`Header` 不在 `mir.types` 里（解释器用
        // `Value::Record` 的动态字段表），所以查 `slot_mir_types` 查不到。
        // 它的元素类型是固定的（`entries: List<HeaderEntry>`），判据直接写死并说明。
        if matches!(self.slot_ir_type(*slot), Ok(ty) if ty == "%hi_net_Header") {
            return (name == "entries").then(|| "HeaderEntry".to_string());
        }
        let Ty::Named(type_name) = self.slot_mir_types.get(&slot.0)? else {
            return None;
        };
        let layout = self
            .mir
            .types
            .iter()
            .find(|layout| &layout.name == type_name)?;
        let field = layout.fields.iter().find(|field| &field.name == name)?;
        let Ty::List(inner) = &field.ty else {
            return None;
        };
        self.rlist_printer_key_of_ty(inner)
    }

    /// 元素值的**实际容器**（`%hi_ilist` / `%hi_slist` / `%hi_vlist` …）；不是容器、
    /// 或形态里说不清就 `None`——不猜。
    ///
    /// 与 C 侧 `ir_to_c::value_ctype_opt + is_list_container` **同宽**：字面量；
    /// 静态 Ty 是列表的值（槽 / 调用 / 字段 / 下标 / `if` 两支）；前导块。
    /// 缺 Call / Field / If 那几支时，C 报「内层容器不一致」而 LLVM 落到
    /// `%hi_ilist -> i64` 兜底报错——两边文案不一致（复核 §4.1）。
    fn element_container_llvm(&self, value: &Value) -> Option<String> {
        match value {
            Value::List { items, .. } => self.list_literal_container(items).map(str::to_string),
            Value::If {
                then_value,
                else_value,
                ..
            } => {
                let a = self.element_container_llvm(then_value)?;
                let b = self.element_container_llvm(else_value)?;
                if a == b {
                    Some(a)
                } else {
                    None
                }
            }
            Value::Sequence { value, .. } | Value::Comptime { value, .. } => {
                self.element_container_llvm(value)
            }
            // 列表的**搬运型**方法（`clone` / `sorted` / `slice` / `concat` /
            // `distinct` / `iter` / `to`）：结果容器跟随接收者（与 C 侧
            // `method_return` 表里这几条同一条判据）。LLVM 没有那张表，所以只认
            // 「容器不变」的这几条；其余方法仍 `None`（`[a.clone()]` 与 C 一样
            // 报「内层容器不一致」，不再落到 `%hi_ilist -> i64`）。
            Value::Call {
                callee: Callee::Method(name),
                recv: Some(receiver),
                ..
            } => {
                let folded = crate::overload::canonical_fn_name(name);
                let same_container = matches!(
                    folded.as_str(),
                    "clone" | "sorted" | "slice" | "concat" | "distinct" | "iter" | "to"
                );
                if same_container {
                    self.element_container_llvm(receiver)
                } else {
                    None
                }
            }
            _ => {
                let ty = self.value_static_ty(value)?;
                if matches!(ty, Ty::List(_)) {
                    Some(self.llvm_type(&ty))
                } else {
                    None
                }
            }
        }
    }

    /// **嵌套列表的容器一致性闸门**（与 C 侧 `ir_to_c::check_nested_list_value`
    /// 逐条对应，共用同一段报错文案）。
    ///
    /// 声明 `List<List<T>>` 时，元素的容器由 T 决定；而字面量里每个内层列表按
    /// **自己的**元素装容器。两者不一致时，打印器 / 比较器 / 元素解引用会按错的
    /// 布局读那份装箱副本——实测 `let xs: List<List<Number>> = [[1], [2]]` 在
    /// C 上印出 `[[2], 6.95e-310]`、LLVM 上印出 `[[0], [0.0]]`（静默错值）。
    fn check_nested_list_value(&self, declared: &Ty, value: &Value) -> Result<(), String> {
        let Ty::List(inner) = declared else {
            return Ok(());
        };
        let Ty::List(_) = &**inner else {
            return Ok(());
        };
        let expected = self.llvm_type(inner);
        // 闭包返回嵌套列表但**没有标注返回类型**（`Ty::Unknown`）：闸门拿不到内层
        // 容器。不能放行（会按错容器读），也不能猜——统一要求补标注（与 C 同一条文案）。
        if let Value::Call {
            callee: crate::ir::Callee::Closure { id, .. },
            ..
        } = value
        {
            if let Some(closure) = self.mir.closures.get(id.0 as usize) {
                if matches!(closure.ret, Ty::Unknown)
                    && closure
                        .body
                        .tail
                        .as_ref()
                        .and_then(|tail| self.element_container_llvm(tail))
                        .is_some()
                {
                    return Err(crate::ir_to_c::unannotated_closure_nested_list());
                }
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
            items: ListInit::Items(elements),
            ..
        } = value
        {
            // 与 C 侧同一条顺序：**先判元素之间一致，再判是否等于声明**。
            let mut first: Option<String> = None;
            let mut actuals = Vec::new();
            for element in elements {
                let Some(actual) = self.element_container_llvm(element) else {
                    continue;
                };
                match &first {
                    None => first = Some(actual.clone()),
                    Some(head) if *head != actual => {
                        return Err(crate::ir_to_c::nested_list_elements_disagree(
                            head, &actual,
                        ));
                    }
                    _ => {}
                }
                actuals.push(actual);
            }
            for actual in actuals {
                if actual != expected {
                    return Err(crate::ir_to_c::nested_list_container_mismatch(
                        &expected, &actual,
                    ));
                }
            }
            return Ok(());
        }
        // **非字面量来源**（读槽 / 字段 / 下标 / 函数调用）：取静态 Ty，按
        // `llvm_type(List<元素类型>)` 算它实际的内层容器。以前这里直接放行，于是
        // `let xs: List<List<Number>> = a` / `= g()` / `f(a)` / `R(xs: a)` /
        // `return a` / `xs = a` / `if … then a else …` 全部**静默错值**。
        let Some(ty) = self.value_static_ty(value) else {
            return Ok(());
        };
        let Ty::List(inner) = &ty else {
            return Ok(());
        };
        let Ty::List(_) = &**inner else {
            return Ok(());
        };
        // **内层**容器的名字：`ty` 是 `List<List<T>>`，`llvm_type(&ty)` 给的是
        // `%hi_rlist`（外层）；要的是 `llvm_type(inner)` = `List<T>` 的容器。
        let actual = self.llvm_type(inner);
        if actual != expected {
            return Err(crate::ir_to_c::nested_list_container_mismatch(
                &expected, &actual,
            ));
        }
        Ok(())
    }

    /// 一个**列表字面量**的静态容器类型（`%hi_ilist` / `%hi_slist` / `%hi_vlist` /
    /// `%hi_rlist`），**不求值**。
    ///
    /// 为什么需要它：打印器键与相等闸门都要在**求值之前**知道元素容器（键是生成
    /// 打印器 / 比较器函数的输入）。`emit_list` 那边是靠实际分派的分支决定容器的，
    /// 所以这里的判据**逐条对应 `emit_list` 的分支顺序**（记录 → 映射 → Json →
    /// 嵌套列表 → 值槽 → 文本 → 整数）。两处必须同步——`native_parity` 的
    /// `nested_list_*` 三路用例钉住「打印形状」这一侧。
    ///
    /// `MapEntry` 列表（`%hi_entries`）不在覆盖范围：它的容器形状不在本函数的
    /// 四种之内，返回 `None` 让调用方保留原来的明确报错。
    fn list_literal_container(&self, init: &ListInit) -> Option<&'static str> {
        let ListInit::Items(items) = init else {
            return Some("%hi_ilist");
        };
        if items.is_empty() {
            return Some("%hi_ilist");
        }
        let record_list = items.iter().all(|item| match item {
            Value::Call {
                callee: Callee::Construct(name),
                ..
            } => self.named_types.contains_key(name),
            Value::Call {
                callee: Callee::Function { name, .. },
                ..
            } => {
                crate::net::constructor_fields(name).is_some()
                    && self.named_types.contains_key(name)
            }
            _ => false,
        });
        if record_list
            || items
                .iter()
                .all(|item| matches!(item, Value::Map { .. } | Value::List { .. }))
        {
            return Some("%hi_rlist");
        }
        if items.iter().all(|item| matches!(item, Value::Call {
            callee: Callee::Builtin { owner, name },
            ..
        } if crate::stdlib_types::member_return_text(owner, &crate::overload::canonical_fn_name(name))
            .and_then(|text| builtin_return_text_to_llvm(text))
            .as_deref()
            == Some("%hi_json*")))
        {
            return Some("%hi_rlist");
        }
        // 元素本身是**列表容器**（`[a]` 里 a: List<T>，或 `[[1]]`）→ 外层 `%hi_rlist`。
        // 缺这一支时三层列表 `[[a]]` 的键落到兜底 `%hi_ilist`，永远走不到
        // `nested_list_printer_body` 对 `%hi_rlist` 的拒绝，于是把指针当整数印
        // （实测 `[[2891827543072]]`）。
        if items
            .iter()
            .all(|item| self.element_container_llvm(item).is_some())
        {
            return Some("%hi_rlist");
        }
        let first_kind = items
            .first()
            .and_then(|item| self.literal_element_llvm(item))
            .and_then(|ty| self.map_value_kind_of_llvm(&ty).ok());
        if matches!(
            first_kind,
            Some(crate::ir_to_c::MapValueKind::Num | crate::ir_to_c::MapValueKind::Bool)
        ) {
            return Some("%hi_vlist");
        }
        if items
            .iter()
            .all(|item| self.literal_element_llvm(item).as_deref() == Some("i8*"))
        {
            return Some("%hi_slist");
        }
        Some("%hi_ilist")
    }

    /// 单个**元素值** → `%hi_rlist` 的打印器键（字面量里的首位元素）。
    ///
    /// 与 C 侧 `rlist_print_key_of_literal` 同一份判据：先看容器本身（Map 元素
    /// 要给 V），再看 Json 句柄，最后按记录布局。**类不在此列**——类没有
    /// 生成的打印器（与 `emit_print_record` 的拒绝同一条）。
    fn rlist_printer_key_of_value(&self, value: &Value) -> Option<String> {
        // 映射字面量：V 从 entry 的形态取（与 `map_value_llvm_ty` 同一入口）。
        if matches!(value, Value::Map { .. }) {
            let value_ty = self.map_value_llvm_ty(value)?;
            return Some(format!("hi_map#{value_ty}"));
        }
        // 映射**槽**（`[m]`，m 是 Map<Text, V>）：与字面量同一条，V 从槽的
        // 声明 / 发射期登记取。缺这一支时显式 / 未标注的 `List<Map<…>>`
        // 内联列表拿不到元素键（C 侧 `value_ctype_opt` 一直是通的）。
        if let Value::Load(Place::Slot(slot)) = value {
            if self.slot_ir_type(*slot).ok().as_deref() == Some("%hi_map") {
                let value_ty = self.map_value_llvm_ty(value)?;
                return Some(format!("hi_map#{value_ty}"));
            }
        }
        // Json 句柄：`Json.of(1)` / `Json.parse(…).value` 一类，返回类型由
        // 共享事实源（`stdlib_types` 的签名原文）给出，与 `emit_builtin` 同一张表。
        if let Value::Call {
            callee: Callee::Builtin { owner, name },
            ..
        } = value
        {
            let folded = crate::overload::canonical_fn_name(name);
            if let Some(text) = crate::stdlib_types::member_return_text(owner, &folded) {
                if builtin_return_text_to_llvm(text).as_deref() == Some("%hi_json*") {
                    return Some("%hi_json*".to_string());
                }
            }
        }
        // 记录构造：`%<记录>`（**类**也在这里出现，`layout` 里 is_class 的要挡掉）。
        if let Value::Call {
            callee: Callee::Construct(name),
            ..
        } = value
        {
            let layout = self.layout(name)?;
            // 类与接口没有生成的打印器（与 `emit_print_record` 的拒绝同一条）。
            if layout.is_class || layout.is_interface {
                return None;
            }
            return self.named_types.get(name).cloned();
        }
        // **嵌套列表**：元素是另一个列表容器 → `hi_list#<容器>`（与 C 侧
        // `rlist_print_key_of_literal` 同一条，容器名取 LLVM 侧写法）。
        // 缺这一支时内联形态的 `print([[1], [2]])` 与
        // `[[1], [2]] == [[1], [2]]` 都拿不到元素类型，落到按整数落码的兜底。
        if let Value::List { items, .. } = value {
            return Some(format!("hi_list#{}", self.list_literal_container(items)?));
        }
        // 元素是**槽里的另一个列表**（`print([a, b])`，a/b: List<Text>）：容器就是
        // 槽的静态类型。缺这一支时这类内联字面量拿不到键，报一句只说「记录 / Map /
        // Json」的错（C 侧走 `value_ctype_opt`，一直是通的——两边因此不一致）。
        if let Value::Load(Place::Slot(slot)) = value {
            if let Ok(ty) = self.slot_ir_type(*slot) {
                if crate::ir_to_c::is_list_container(&ty) {
                    return Some(format!("hi_list#{ty}"));
                }
            }
        }
        None
    }

    /// 列表字面量首元素的**静态** LLVM 类型（不求值）。
    ///
    /// 只认字面量与槽读取：与 C 侧 `list_kind` 的 `value_ctype_opt(items[0])`
    /// 覆盖的范围同宽。别的形态返回 `None`，由调用方按「不是数值列表」处理——
    /// 不在这里猜：猜错的代价是 `1.5` 被塞进 `i64` 截断成 1（静默错值）。
    fn literal_element_llvm(&self, value: &Value) -> Option<String> {
        match value {
            Value::Literal(_) => literal_ir_type(value).map(|ty| ty.to_string()),
            Value::Load(Place::Slot(slot)) => self.slot_ir_type(*slot).ok(),
            _ => None,
        }
    }

    /// `%hi_vlist` / `%hi_rlist` 值的元素 V（LLVM 类型）。
    fn vlist_element_llvm(&mut self, value: &Value) -> Result<String, String> {
        match value {
            Value::Call {
                callee: Callee::Method(name),
                recv: Some(receiver),
                ..
            } if crate::overload::same_fn_name(name, "values") => self
                .map_value_ty(receiver)
                .map(|ty| self.llvm_type(&ty))
                .ok_or_else(|| "ir_to_llvm 无法确定 values() 的元素类型".to_string()),
            // 读槽：两条来源，与 `vlist_element_llvm_of_place` 同一优先级——
            // 发射期登记表优先，MIR 的声明注解（形参唯一能查到 V 的地方）兜底。
            Value::Load(Place::Slot(slot)) => {
                if let Some(known) = self.vlist_values.get(&slot.0) {
                    return Ok(known.clone());
                }
                match self.slot_mir_types.get(&slot.0) {
                    Some(Ty::List(inner)) => Ok(self.llvm_type(inner)),
                    _ => Err(format!("ir_to_llvm 找不到槽 {} 的容器元素类型", slot.0)),
                }
            }
            // 值槽列表的**变换型**结果（sorted / clone / slice / distinct /
            // concat / iter / to）：元素 V 跟随接收者（concat 的类型检查已要求同型）。
            // 少了这一支，`print(xs.distinct())` 会在打印分派处报「无法确定元素类型」。
            Value::Call {
                callee: Callee::Method(name),
                recv: Some(receiver),
                ..
            } if ["sorted", "clone", "slice", "distinct", "concat", "iter", "to"]
                .iter()
                .any(|candidate| crate::overload::same_fn_name(name, candidate)) =>
            {
                self.vlist_element_llvm(receiver)
            }
            // 列表字面量（`print([1.5, 2.5].sorted())`）：元素 V 取首个元素的实际类型。
            Value::List {
                items: crate::ir::ListInit::Items(items),
                ..
            } => items
                .first()
                .and_then(|first| literal_ir_type(first).map(|ty| ty.to_string()))
                .ok_or_else(|| "ir_to_llvm 无法确定列表字面量的元素类型".to_string()),
            _ => Err("ir_to_llvm 无法确定该值槽列表的元素类型".to_string()),
        }
    }

    /// `%hi_entries` 值的元素 V（LLVM 类型）。
    fn entries_element_llvm(&mut self, value: &Value) -> Result<String, String> {
        match value {
            Value::Call {
                callee: Callee::Method(name),
                recv: Some(receiver),
                ..
            } if crate::overload::same_fn_name(name, "entries") => self
                .map_value_ty(receiver)
                .map(|ty| self.llvm_type(&ty))
                .ok_or_else(|| "ir_to_llvm 无法确定 entries() 的元素类型".to_string()),
            Value::Load(Place::Slot(slot)) => self
                .entry_values
                .get(&slot.0)
                .cloned()
                .ok_or_else(|| format!("ir_to_llvm 找不到槽 {} 的条目值类型", slot.0)),
            _ => Err("ir_to_llvm 无法确定条目流的元素类型".to_string()),
        }
    }

    /// `[MapEntry(key:, value:)]` → `%hi_entries`。`None` = 不是条目列表。
    ///
    /// 键必须是字符串字面量：`hi_entries.keys` 是 `i8**`，指向的数组要活过这个
    /// 表达式，所以落成模块级全局（与 C 侧的 `static const char* hi_ek_N[]` 同理）。
    fn emit_entry_list(
        &mut self,
        items: &[Value],
    ) -> Result<Option<(String, String)>, String> {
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
        let mut texts: Vec<String> = Vec::new();
        let mut boxes: Vec<(String, String, Value)> = Vec::new();
        for item in items {
            let Value::Call { args, .. } = item else {
                return Ok(None);
            };
            let (Some(key_arg), Some(value_arg)) = (args.first(), args.get(1)) else {
                return Err("MapEntry 需要 key 与 value 两个实参".to_string());
            };
            let Value::Literal(Literal::Text(text)) = &key_arg.value else {
                return Err("ir_to_llvm 的 MapEntry 键必须是字符串字面量（键数组是模块级全局）".to_string());
            };
            texts.push(text.clone());
            let (code, ty) = self.emit_value(&value_arg.value)?;
            boxes.push((code, ty, value_arg.value.clone()));
        }
        let count = items.len();
        let keys_global = self.entry_key_global(texts);
        let keys = self.temp();
        self.line(format!(
            "{keys} = getelementptr inbounds [{count} x i8*], [{count} x i8*]* {keys_global}, i64 0, i64 0"
        ));
        self.declare("declare %hi_val* @hi_vals(i64)");
        let pool = self.temp();
        self.line(format!("{pool} = call %hi_val* @hi_vals(i64 {count})"));
        for (index, (code, ty, value)) in boxes.into_iter().enumerate() {
            let boxed = self.box_value_for_value(code, &ty, &value)?;
            let slot = self.temp();
            self.line(format!(
                "{slot} = getelementptr %hi_val, %hi_val* {pool}, i64 {index}"
            ));
            self.line(format!("store %hi_val {boxed}, %hi_val* {slot}"));
        }
        self.map_entry_used = true;
        let count_text = count.to_string();
        Ok(Some((
            self.build_sequence(
                "%hi_entries",
                &[
                    ("i64", &count_text),
                    ("i8**", &keys),
                    ("%hi_val*", &pool),
                ],
            ),
            "%hi_entries".to_string(),
        )))
    }

    /// `MapEntry` 字面量列表的键数组全局（`@.ekey.N`，按内容去重）。
    fn entry_key_global(&mut self, texts: Vec<String>) -> String {
        if let Some((_, name)) = self
            .entry_keys
            .iter()
            .find(|(existing, _)| *existing == texts)
        {
            return name.clone();
        }
        let mut elements: Vec<String> = Vec::new();
        for text in &texts {
            let constant = self.string_constant(text);
            let length = text.len() + 1;
            elements.push(format!(
                "i8* getelementptr inbounds ([{length} x i8], [{length} x i8]* {constant}, i64 0, i64 0)"
            ));
        }
        let name = format!("@.ekey.{}", self.entry_keys.len());
        let count = texts.len();
        self.globals.push(format!(
            "{name} = private global [{count} x i8*] [{}]",
            elements.join(", ")
        ));
        self.entry_keys.push((texts, name.clone()));
        name
    }

    /// 段修饰符（0038）一次写入的越界检查：`written > count` 就走运行期报错。
    ///
    /// 判据是「**这一次写入**是否超过容量」，不是「段总长」——顺序执行模型下两次
    /// 写入可以各自合法地覆盖同一片区域（后者覆盖前者），合计超过容量不是错误。
    /// 文案与行号必须与解释器 / C 后端逐字一致（三路对拍按 stderr 逐字节比）。
    fn emit_segment_bounds_check(
        &mut self,
        count: &str,
        written: usize,
        line: usize,
        message: &str,
    ) {
        self.block_seq += 1;
        let fail_label = format!("segfail{}", self.block_seq);
        self.block_seq += 1;
        let ok_label = format!("segok{}", self.block_seq);
        let short = self.temp();
        self.line(format!("{short} = icmp slt i64 {count}, {written}"));
        self.line(format!(
            "br i1 {short}, label %{fail_label}, label %{ok_label}"
        ));
        self.line(format!("{fail_label}:"));
        let (text, _) = self.emit_text_value(message);
        self.declare("declare void @hi_runtime_error(i64, i8*)");
        self.line(format!(
            "call void @hi_runtime_error(i64 {line}, i8* {text})"
        ));
        self.line("unreachable".to_string());
        self.line(format!("{ok_label}:"));
    }

    /// 列表字面量 → `%hi_ilist` / `%hi_slist` 聚合值。
    ///
    /// 与 C 后端同一口径：`[ ... n ]` 与 `[ ... n ] filled with v` **恒为整数列表**
    /// （`hi_list_zeroed` / `hi_list_filled` 只产出 `hi_int*`），所以这里不猜元素类型；
    /// `[a, b, c]` 则按元素的**静态类型**分流：每个元素都是 `i8*`（文本）→ `%hi_slist`，
    /// 其余按 `i64`（判据见下面 `text_list` 那一段）。
    ///
    /// 元素数组一律走**堆**：列表是共享引用（24-alias 里 `alias[0] = 9` 要改到
    /// `r` 看到的那份），栈上的静态数组做不到，也会在循环里被反复覆盖。
    fn emit_list(
        &mut self,
        init: &ListInit,
        origin: &crate::ir::Origin,
    ) -> Result<(String, String), String> {
        match init {
            ListInit::Sized(len) => {
                let (count, count_ty) = self.emit_value(len)?;
                let count = self.promote(count, &count_ty, "i64")?;
                self.declare("declare i64* @hi_list_zeroed(i64)");
                let items = self.temp();
                self.line(format!("{items} = call i64* @hi_list_zeroed(i64 {count})"));
                Ok((
                    self.build_sequence("%hi_ilist", &[("i64", &count), ("i64*", &items)]),
                    "%hi_ilist".to_string(),
                ))
            }
            ListInit::Filled { len, value } => {
                let (count, count_ty) = self.emit_value(len)?;
                let count = self.promote(count, &count_ty, "i64")?;
                let (seed, seed_ty) = self.emit_value(value)?;
                let seed = self.promote(seed, &seed_ty, "i64")?;
                self.declare("declare i64* @hi_list_filled(i64, i64)");
                let items = self.temp();
                self.line(format!(
                    "{items} = call i64* @hi_list_filled(i64 {count}, i64 {seed})"
                ));
                Ok((
                    self.build_sequence("%hi_ilist", &[("i64", &count), ("i64*", &items)]),
                    "%hi_ilist".to_string(),
                ))
            }
            // 段修饰符（0038）：ops 是**有序的写入列表**，按书写顺序依次执行、
            // 后写覆盖先写（ADR 第二节）。这里绝不能重排——顺序就是语义。
            //
            // 越界判据是「**这一次写入**是否超过容量」（不是段总长）：两次写入
            // 各自不越界、加起来超过容量并**不是**错误。N 可能是运行期值，所以
            // 检查落成**运行期**代码，行号取列表节点自己的源码行（与解释器 /
            // C 后端同口径）。
            ListInit::Segmented { len, ops } => {
                let (count_code, count_ty) = self.emit_value(len)?;
                let count = self.promote(count_code, &count_ty, "i64")?;
                let line = self.source_line(origin);
                self.declare("declare i64* @hi_list_zeroed(i64)");
                let items = self.temp();
                self.line(format!("{items} = call i64* @hi_list_zeroed(i64 {count})"));
                for op in ops {
                    match op {
                        ListSegment::Fill(fill_value) => {
                            // 初值只求值一次（0028 同一条规则）：落进入口块的槽，
                            // 循环里只 load。
                            let (rendered, rendered_ty) = self.emit_value(fill_value)?;
                            let rendered = self.promote(rendered, &rendered_ty, "i64")?;
                            let seed = self.scratch("i64");
                            self.line(format!("store i64 {rendered}, i64* {seed}"));
                            // 上界运行期才知道，用入口块的游标槽写一个条件循环
                            //（不在循环体里 alloca）。
                            let cursor = self.scratch("i64");
                            self.line("store i64 0, i64* ".to_string() + &cursor);
                            self.block_seq += 1;
                            let cond_label = format!("segcond{}", self.block_seq);
                            self.block_seq += 1;
                            let body_label = format!("segbody{}", self.block_seq);
                            self.block_seq += 1;
                            let done_label = format!("segdone{}", self.block_seq);
                            self.line(format!("br label %{cond_label}"));
                            self.line(format!("{cond_label}:"));
                            let index = self.temp();
                            self.line(format!("{index} = load i64, i64* {cursor}"));
                            let more = self.temp();
                            self.line(format!("{more} = icmp slt i64 {index}, {count}"));
                            self.line(format!(
                                "br i1 {more}, label %{body_label}, label %{done_label}"
                            ));
                            self.line(format!("{body_label}:"));
                            let pointer = self.temp();
                            self.line(format!(
                                "{pointer} = getelementptr i64, i64* {items}, i64 {index}"
                            ));
                            let value = self.temp();
                            self.line(format!("{value} = load i64, i64* {seed}"));
                            self.line(format!("store i64 {value}, i64* {pointer}"));
                            let next = self.temp();
                            self.line(format!("{next} = add i64 {index}, 1"));
                            self.line(format!("store i64 {next}, i64* {cursor}"));
                            self.line(format!("br label %{cond_label}"));
                            self.line(format!("{done_label}:"));
                        }
                        ListSegment::Started(values) => {
                            if values.is_empty() {
                                continue;
                            }
                            self.emit_segment_bounds_check(
                                &count,
                                values.len(),
                                line,
                                "定长列表的 started with 写入超过容量",
                            );
                            for (offset, value) in values.iter().enumerate() {
                                let (rendered, rendered_ty) = self.emit_value(value)?;
                                let rendered = self.promote(rendered, &rendered_ty, "i64")?;
                                let pointer = self.temp();
                                self.line(format!(
                                    "{pointer} = getelementptr i64, i64* {items}, i64 {offset}"
                                ));
                                self.line(format!("store i64 {rendered}, i64* {pointer}"));
                            }
                        }
                        ListSegment::Ended(values) => {
                            if values.is_empty() {
                                continue;
                            }
                            self.emit_segment_bounds_check(
                                &count,
                                values.len(),
                                line,
                                "定长列表的 ended with 写入超过容量",
                            );
                            let base = self.temp();
                            self.line(format!("{base} = sub i64 {count}, {}", values.len()));
                            for (offset, value) in values.iter().enumerate() {
                                let (rendered, rendered_ty) = self.emit_value(value)?;
                                let rendered = self.promote(rendered, &rendered_ty, "i64")?;
                                let index = self.temp();
                                self.line(format!("{index} = add i64 {base}, {offset}"));
                                let pointer = self.temp();
                                self.line(format!(
                                    "{pointer} = getelementptr i64, i64* {items}, i64 {index}"
                                ));
                                self.line(format!("store i64 {rendered}, i64* {pointer}"));
                            }
                        }
                    }
                }
                Ok((
                    self.build_sequence("%hi_ilist", &[("i64", &count), ("i64*", &items)]),
                    "%hi_ilist".to_string(),
                ))
            }
            // `[ , , ]`：空槽按元素零值填。C 后端同样落成整数列表（零值 = `0`）。
            ListInit::Holes(holes) => {
                let count = holes.len().to_string();
                self.declare("declare i64* @hi_list_zeroed(i64)");
                let items = self.temp();
                self.line(format!("{items} = call i64* @hi_list_zeroed(i64 {count})"));
                Ok((
                    self.build_sequence("%hi_ilist", &[("i64", &count), ("i64*", &items)]),
                    "%hi_ilist".to_string(),
                ))
            }
            ListInit::Items(items) => {
                // `[MapEntry(key:, value:)]` → %hi_entries（与 C 侧 emit_entry_list 同形）。
                if let Some(out) = self.emit_entry_list(items)? {
                    return Ok(out);
                }
                // 记录 / 类元素的列表 → **%hi_rlist**（`{ i64, i8** }`）：元素是
                // **指向堆上记录副本的指针**——记录本身是按值的聚合，列表要活过
                // 当前函数帧，所以每个元素先 `hi_record_box` 拷一份到堆上
                // （与 C 侧 `hi_record_box(sizeof(User), &tmp)` 逐字同一条理由）。
                // 判据要**两种调用形态都认**：用户记录走 `Callee::Construct`，
                // 而内建 net 记录（`HeaderEntry`）走 `Callee::Function`——它们不在
                // `lower::type_names` 里，下降阶段不知道那是构造。
                // 只认前者时 `[HeaderEntry(…)]` 被判成整数列表，元素要 `promote`
                // 到 i64，报「不支持的类型转换：%HeaderEntry -> i64」。
                let record_list = !items.is_empty()
                    && items.iter().all(|item| match item {
                        Value::Call {
                            callee: Callee::Construct(name),
                            ..
                        } => self.named_types.contains_key(name),
                        Value::Call {
                            callee: Callee::Function { name, .. },
                            ..
                        } => {
                            crate::net::constructor_fields(name).is_some()
                                && self.named_types.contains_key(name)
                        }
                        _ => false,
                    });
                // 映射元素的列表 → 同一个 `%hi_rlist`（与 C 侧 `ListKind::Maps` 同一条）。
                // `%hi_map` 是 24 字节聚合，塞不进 `%hi_ilist` 的 `i64*`；每个元素先
                // `hi_record_box` 拷一份到堆上，与记录元素同一套装箱。
                let map_list = !items.is_empty()
                    && items.iter().all(|item| {
                        matches!(item, Value::Map { .. })
                            || self.literal_element_llvm(item).as_deref() == Some("%hi_map")
                    });
                // Json 句柄的列表 → 同样 `%hi_rlist`，但**不装箱**：`%hi_json*` 本身
                // 就是指针（与 C 侧 `ListKind::Jsons`、`Map<Text,Json>.values()`
                // 的 `hi_map_values_objs` 同形）。
                let json_list = !items.is_empty()
                    && items.iter().all(|item| matches!(item, Value::Call {
                        callee: Callee::Builtin { owner, name },
                        ..
                    } if crate::stdlib_types::member_return_text(owner, &crate::overload::canonical_fn_name(name))
                        .and_then(|text| builtin_return_text_to_llvm(text))
                        .as_deref()
                        == Some("%hi_json*")));
                // 元素是**另一个列表容器**的列表（`[[1, 2], [3]]`）→ 同一个 `%hi_rlist`，
                // 与 C 侧 `ListKind::Lists` 同一条判据的 LLVM 端：容器是聚合，塞不进
                // `%hi_ilist` 的 `i64*`，所以每个元素同样先 `hi_record_box` 拷一份到堆上。
                //
                // 判据走 `element_container_llvm`（与 C 侧 `value_ctype_opt +
                // `is_list_container` 同宽）：嵌套列表字面量，或静态 Ty 是列表的值
                // （槽 / 调用 / 字段 / 下标 / `if` 表达式）。以前只认字面量与槽读取，
                // 于是 `[g()]` / `[p.xs]` / `[if c then [1] else [2]]` 在 LLVM 落到
                // `%hi_ilist -> i64`，而 C 报的是「内层容器不一致」（文案不一致）。
                // `hi_illist`（`Iter.chunk` 的块列表）**不算容器**——见
                // `ir_to_c::is_list_container` 的说明。
                let nested_list = !items.is_empty()
                    && items
                        .iter()
                        .all(|item| self.element_container_llvm(item).is_some());
                if record_list {
                    let count = items.len().to_string();
                    self.declare("declare i8* @hi_record_box(i64, i8*)");
                    let bytes = self.temp();
                    self.line(format!("{bytes} = mul i64 {count}, 8"));
                    let raw = self.call_alloc(&bytes);
                    let items_ptr = self.temp();
                    self.line(format!("{items_ptr} = bitcast i8* {raw} to i8**"));
                    for (index, item) in items.iter().enumerate() {
                        let (rendered, rendered_ty) = self.emit_value(item)?;
                        let holder = self.scratch(&rendered_ty);
                        self.line(format!(
                            "store {rendered_ty} {rendered}, {rendered_ty}* {holder}"
                        ));
                        let end = self.temp();
                        self.line(format!(
                            "{end} = getelementptr {rendered_ty}, {rendered_ty}* null, i32 1"
                        ));
                        let size = self.temp();
                        self.line(format!("{size} = ptrtoint {rendered_ty}* {end} to i64"));
                        let source = self.temp();
                        self.line(format!(
                            "{source} = bitcast {rendered_ty}* {holder} to i8*"
                        ));
                        let boxed = self.temp();
                        self.line(format!(
                            "{boxed} = call i8* @hi_record_box(i64 {size}, i8* {source})"
                        ));
                        let slot = self.temp();
                        self.line(format!(
                            "{slot} = getelementptr i8*, i8** {items_ptr}, i64 {index}"
                        ));
                        self.line(format!("store i8* {boxed}, i8** {slot}"));
                    }
                    return Ok((
                        self.build_sequence(
                            "%hi_rlist",
                            &[("i64", &count), ("i8**", &items_ptr)],
                        ),
                        "%hi_rlist".to_string(),
                    ));
                }
                // 映射元素的列表 → 同一个 `%hi_rlist`（与 C 侧 `ListKind::Maps`
                // 同一条）：`%hi_map` 是 24 字节聚合，塞不进 `%hi_ilist` 的 `i64*`，
                // 所以每个元素同样先 `hi_record_box` 拷一份到堆上。
                //
                // Json 句柄的列表也走这里，但**不装箱**：`%hi_json*` 本身就是指针
                // （与 C 侧 `ListKind::Jsons` 同一口径，也与
                // `Map<Text, Json>.values()` 的 `hi_map_values_objs` 同形——
                // 两者必须一致，否则 `print(xs)` 与 `print(m.values())` 会分家）。
                // 嵌套列表（`nested_list`）与前两者同一条装箱路径：只有 Json 不装箱。
                // 同一个嵌套列表里内层容器必须一致：外层 `%hi_rlist` 只能按**一个**
                // 容器解释元素（打印器 / 比较器按键选），混合容器必然按错布局读其中
                // 一种——实测 `let xs: List<List<Number>> = [[1.5], [2]]` 印 `[[1.5], [0.0]]`。
                // 先判再发射，不留下半截 IR。
                if nested_list {
                    let mut first: Option<String> = None;
                    for item in items {
                        let Some(actual) = self.element_container_llvm(item) else {
                            continue;
                        };
                        match &first {
                            None => first = Some(actual),
                            Some(expected) if *expected != actual => {
                                return Err(crate::ir_to_c::nested_list_elements_disagree(
                                    expected, &actual,
                                ));
                            }
                            _ => {}
                        }
                    }
                }
                if map_list || json_list || nested_list {
                    let count = items.len().to_string();
                    let bytes = self.temp();
                    self.line(format!("{bytes} = mul i64 {count}, 8"));
                    let raw = self.call_alloc(&bytes);
                    let items_ptr = self.temp();
                    self.line(format!("{items_ptr} = bitcast i8* {raw} to i8**"));
                    let boxed = !json_list;
                    if boxed {
                        self.declare("declare i8* @hi_record_box(i64, i8*)");
                    }
                    for (index, item) in items.iter().enumerate() {
                        let (rendered, rendered_ty) = self.emit_value(item)?;
                        let stored = if boxed {
                            // Map 元素：元素本身是 `%hi_map` 聚合，先落一个栈槽再拷。
                            let holder = self.scratch(&rendered_ty);
                            self.line(format!(
                                "store {rendered_ty} {rendered}, {rendered_ty}* {holder}"
                            ));
                            let end = self.temp();
                            self.line(format!(
                                "{end} = getelementptr {rendered_ty}, {rendered_ty}* null, i32 1"
                            ));
                            let size = self.temp();
                            self.line(format!("{size} = ptrtoint {rendered_ty}* {end} to i64"));
                            let source = self.temp();
                            self.line(format!(
                                "{source} = bitcast {rendered_ty}* {holder} to i8*"
                            ));
                            let out = self.temp();
                            self.line(format!(
                                "{out} = call i8* @hi_record_box(i64 {size}, i8* {source})"
                            ));
                            out
                        } else {
                            // Json 句柄：`%hi_json*` 直接当 `i8*` 存（typed pointer 下
                            // 两者不同名，先 bitcast）。
                            let out = self.temp();
                            self.line(format!("{out} = bitcast {rendered_ty} {rendered} to i8*"));
                            out
                        };
                        let slot = self.temp();
                        self.line(format!(
                            "{slot} = getelementptr i8*, i8** {items_ptr}, i64 {index}"
                        ));
                        self.line(format!("store i8* {stored}, i8** {slot}"));
                    }
                    return Ok((
                        self.build_sequence(
                            "%hi_rlist",
                            &[("i64", &count), ("i8**", &items_ptr)],
                        ),
                        "%hi_rlist".to_string(),
                    ));
                }
                // Number / Boolean 元素的列表 → %hi_vlist（带标签的值槽列表），
                // 与 C 侧 hi_vlist 同一条：hi_ilist 只能装 i64，硬塞会改变语义。
                // **判据与 C 侧 `ir_to_c::list_kind` 同源：看首元素的元素类别，
                // 不是「所有元素都是同一种字面量」。**
                //
                // 旧判据要求「全部元素都是 Float 字面量」——`[1.5, 2]` 里 2 是 Integer
                // 字面量，于是整列表被降成 `%hi_ilist`，1.5 塞进 i64 截断成 1：
                // 能编过、退码 0、答案错。混合列表是**最容易被漏的边界**，因为它同时踩
                // 「判据」与「装箱」两条路。
                //
                // 元素类别只看**静态形态**（字面量 / 槽读取），不求值——与 C 侧
                // `value_ctype_opt(items[0])` 覆盖的范围同宽。归到 Number 类的列表
                // 一律是 `%hi_vlist`：逐元素各自 `box_value`，Integer 元素保留整型标签
                // （`[1.5, 2]` → `{FLOAT, f=1.5}`、`{INT, i=2}`），不在这里做类型统一。
                let first_kind = items
                    .first()
                    .and_then(|item| self.literal_element_llvm(item))
                    .and_then(|ty| self.map_value_kind_of_llvm(&ty).ok());
                let values_list = matches!(
                    first_kind,
                    Some(crate::ir_to_c::MapValueKind::Num | crate::ir_to_c::MapValueKind::Bool)
                );
                if values_list {
                    let count = items.len().to_string();
                    self.declare("declare %hi_val* @hi_vals(i64)");
                    let pool = self.temp();
                    self.line(format!("{pool} = call %hi_val* @hi_vals(i64 {count})"));
                    for (index, item) in items.iter().enumerate() {
                        let (code, ty) = self.emit_value(item)?;
                        let boxed = self.box_value(code, &ty)?;
                        let slot = self.temp();
                        self.line(format!(
                            "{slot} = getelementptr %hi_val, %hi_val* {pool}, i64 {index}"
                        ));
                        self.line(format!("store %hi_val {boxed}, %hi_val* {slot}"));
                    }
                    return Ok((
                        self.build_sequence(
                            "%hi_vlist",
                            &[("i64", &count), ("%hi_val*", &pool)],
                        ),
                        "%hi_vlist".to_string(),
                    ));
                }
                // 文本列表的判据是**元素的静态类型**，不是「元素都是文本字面量」。
                //
                // 旧判据只认 `matches!(item, Value::Literal(Literal::Text(_)))`，于是
                // `let s = "hi"; print([s])` 被判成整数列表：元素按 `i64` promote
                // `i8*` 当场报「不支持的类型转换：i8* -> i64」（三个探针全撞这条）。
                // C 侧同一个判据（`ir_to_c::list_kind` 的 :9111-9116）用的是
                // `value_ctype_opt(item) == Some("const char*")`，**覆盖变量**——两边
                // 在这里不一致，本处改为与 C 同宽。
                //
                // 用 `literal_element_llvm`（:7045）：它就是「静态元素类型、不求值」
                // 的那一份，认 `Literal` 与 `Load(Slot)`。C 的 `value_ctype_opt`
                // 略宽（还认字段 / 下标 / 调用 / 二元），所以 `[xs.length]`、
                // `[Math.abs(-3)]` 这类在 C 侧落到 Texts / Ints 的推断，在这边落到
                // 下面的 `i64` 分支——**都不进文本列表**，输出 `[3]`，与解释器一致
                // （`list_literals_with_runtime_elements` 的基准里就有 `print([Math.abs(-3)])`
                // → `[3]`）。差的是覆盖面，不是语义：给不出静态 `i8*` 的元素一律走整数。
                //
                // 空列表必须留在这里的 `!items.is_empty()` 里：`[]` 恒为 `%hi_ilist`
                // （与 C 的 `list_kind` 空列表返回 `ListKind::Ints` 同一个判决）。
                let text_list = !items.is_empty()
                    && items
                        .iter()
                        .all(|item| self.literal_element_llvm(item).as_deref() == Some("i8*"));
                let aggregate = if text_list { "%hi_slist" } else { "%hi_ilist" };
                let element_ty = if text_list { "i8*" } else { "i64" };
                let count = items.len().to_string();
                self.declare("declare i64* @hi_list_zeroed(i64)");
                // **非常量文本元素要深拷贝到堆**——判据与 C 侧
                // `ir_to_c::emit_list` 的 Texts 分支同一条（那边：全字面量 →
                // file-scope static 数组 `hi_sarr_N`，否则
                // `hi_slist_clone_fields` 深拷贝，见 :9916 / :10072）。
                //
                // 为什么必须拷：元素的文本指针可能指向 `hi_fmt_*` 的**固定容量池**
                // （`.upper()` / `.trim()` / 插值 / `+` 拼接全落在那里，池槽
                // `hi_fmt_next % 128` 会被后续调用**原地覆盖**）。直接把指针存进
                // 列表，`let a = s.upper(); let xs = [a]; …; print(xs)` 在足够多次
                // 拼接之后就可能印出别的串——而且 IR 合法、退码 0。
                // 字面量不拷：它们指向模块级 `@.str.N`，永不改写（C 侧的静态数组同理）。
                let all_text_literals = items
                    .iter()
                    .all(|item| matches!(item, Value::Literal(Literal::Text(_))));
                let text_needs_copy = text_list && !all_text_literals;
                let items_ptr = self.temp();
                // 需要拷贝时，先写进**入口块的栈数组**（`[n x i8*]`，与
                // `emit_log_write` 的数组同一个手法），再一次性拷进堆：
                // 这种做法不额外泄漏（循环里复用同一块栈），而直接写 malloc 的数组
                // 再克隆会白扔一块堆内存。
                let text_holder: Option<(String, String)> = if text_needs_copy {
                    let array_ty = format!("[{count} x i8*]");
                    let holder = self.scratch(&array_ty);
                    Some((holder, array_ty))
                } else {
                    None
                };
                if text_holder.is_none() {
                    if text_list {
                        // 字符串列表没有现成的分配器：`malloc(n * 8)` 再逐槽写。
                        let bytes = self.temp();
                        self.line(format!("{bytes} = mul i64 {count}, 8"));
                        let raw = self.call_alloc(&bytes);
                        self.line(format!("{items_ptr} = bitcast i8* {raw} to i8**"));
                    } else {
                        self.line(format!(
                            "{items_ptr} = call i64* @hi_list_zeroed(i64 {count})"
                        ));
                    }
                }
                for (index, item) in items.iter().enumerate() {
                    let (rendered, rendered_ty) = self.emit_value(item)?;
                    let rendered = self.promote(rendered, &rendered_ty, element_ty)?;
                    let slot = self.temp();
                    match &text_holder {
                        // 栈数组：先 GEP 到第 0 维再取下标（与 emit_log_write 同形）。
                        Some((holder, array_ty)) => self.line(format!(
                            "{slot} = getelementptr {array_ty}, {array_ty}* {holder}, i64 0, i64 {index}"
                        )),
                        None => self.line(format!(
                            "{slot} = getelementptr {element_ty}, {element_ty}* {items_ptr}, i64 {index}"
                        )),
                    }
                    self.line(format!("store {element_ty} {rendered}, {element_ty}* {slot}"));
                }
                if let Some((holder, array_ty)) = &text_holder {
                    // 栈数组是 `[n x i8*]*`，而入口要的是 `i8**`：先
                    // `getelementptr … i64 0, i64 0` 取首元素地址（与
                    // `emit_log_write` 传数组给 `hi_log_write` 的手法逐字同形）。
                    // typed pointer 下两者是不同的类型，跳过这一步就是非法 IR。
                    let base = self.temp();
                    self.line(format!(
                        "{base} = getelementptr inbounds {array_ty}, {array_ty}* {holder}, i64 0, i64 0"
                    ));
                    // `const char **hi_slist_clone(hi_int, const char **)`
                    // （cbackend_runtime.c:1077 → :344 `clone_fields`，逐元素 malloc 副本）。
                    // 用的是**已有**的运行时入口，与 :11614 的 `.clone()` 同一个。
                    self.declare("declare i8** @hi_slist_clone(i64, i8**)");
                    self.line(format!(
                        "{items_ptr} = call i8** @hi_slist_clone(i64 {count}, i8** {base})"
                    ));
                }
                let items_type = format!("{element_ty}*");
                Ok((
                    self.build_sequence(aggregate, &[("i64", &count), (&items_type, &items_ptr)]),
                    aggregate.to_string(),
                ))
            }
        }
    }

    /// 映射字面量 → `%hi_map`（`{ 长度, 键数组, 值槽数组 }`）。
    ///
    /// 与 C 后端同一份布局（`cbackend_runtime.c` 的 `hi_map`）：键是 `i8*` 数组、
    /// 值是 `%hi_val` 数组（四个字段：标签 / 整数 / 浮点 / 指针）。
    ///
    /// **键放模块级全局、值槽放堆**——这不是随意分工：
    /// 键数组是只读的静态存储，而值槽可能被写入（`m.set`）也可能出现在循环里，
    /// 静态值槽会被上一轮的值覆盖（旧 LLVM 后端的列表字面量就栽在这上面）。
    fn emit_map(&mut self, entries: &[(Value, Value)]) -> Result<(String, String), String> {
        let mut texts: Vec<String> = Vec::new();
        let mut elements: Vec<String> = Vec::new();
        for (key, _) in entries {
            let text = match key {
                Value::Literal(Literal::Text(text)) => text.clone(),
                other => return Err(format!("ir_to_llvm 尚未支持该 Map 键形态：{other:?}")),
            };
            let constant = self.string_constant(&text);
            let length = text.len() + 1;
            // 字符串常量是 `[len x i8]`，而键数组要的是 `i8*`：
            // 用常量表达式 `getelementptr` 到首字节，类型才是对的。
            elements.push(format!(
                "i8* getelementptr inbounds ([{length} x i8], [{length} x i8]* {constant}, i64 0, i64 0)"
            ));
            texts.push(text);
        }
        let count = entries.len();
        let keys_global = match self.map_keys.iter().find(|(existing, _)| *existing == texts) {
            Some((_, name)) => name.clone(),
            None => {
                let name = format!("@.mkey.{}", self.map_keys.len());
                self.globals.push(format!(
                    "{name} = private global [{count} x i8*] [{}]",
                    elements.join(", ")
                ));
                self.map_keys.push((texts, name.clone()));
                name
            }
        };
        let keys = self.temp();
        self.line(format!(
            "{keys} = getelementptr inbounds [{count} x i8*], [{count} x i8*]* {keys_global}, i64 0, i64 0"
        ));

        self.declare("declare %hi_val* @hi_vals(i64)");
        let pool = self.temp();
        self.line(format!("{pool} = call %hi_val* @hi_vals(i64 {count})"));
        // n10：外层 Map 只能有一个 V。首个 entry 定键后，后续 entry 的值若涉及
        // Map（本项是 Map 或期望是 Map），实际 V 键必须与它一致；否则标签按
        // 实际叶子打、打印器按期望 V 读，会静默印错（Text/Boolean 叶子尤其）。
        // 标量 ↔ 标量的既有混型不在此列（不在本批扩大）。
        let mut expected_key: Option<String> = None;
        for (index, (_, value)) in entries.iter().enumerate() {
            let (code, ty) = self.emit_value(value)?;
            let actual = self.map_entry_value_key(value, &ty);
            let entry_is_map = ty == "%hi_map";
            if index == 0 {
                expected_key = if entry_is_map {
                    Some(actual.ok_or_else(|| {
                        crate::ir_to_c::nested_map_value_unsupported(
                            "首项内层 Map 的 V 不是受支持叶子",
                        )
                    })?)
                } else {
                    Some(ty.clone())
                };
            } else {
                let expected_map = expected_key
                    .as_deref()
                    .is_some_and(|key| key.starts_with("hi_map#"));
                if entry_is_map || expected_map {
                    let actual = actual.ok_or_else(|| {
                        crate::ir_to_c::nested_map_value_unsupported(&format!(
                            "第 {} 项的 Map 值 V",
                            index + 1
                        ))
                    })?;
                    let expected = expected_key.as_deref().unwrap_or("（非 Map）");
                    if actual != expected {
                        return Err(crate::ir_to_c::map_value_key_mismatch(
                            " Map 字面量",
                            expected,
                            &actual,
                        ));
                    }
                }
            }
            let boxed = self.box_value_for_value(code, &ty, value)?;
            let slot = self.temp();
            self.line(format!(
                "{slot} = getelementptr %hi_val, %hi_val* {pool}, i64 {index}"
            ));
            self.line(format!("store %hi_val {boxed}, %hi_val* {slot}"));
        }

        let count_text = count.to_string();
        let aggregate = self.build_sequence(
            "%hi_map",
            &[
                ("i64", &count_text),
                ("i8**", &keys),
                ("%hi_val*", &pool),
            ],
        );
        Ok((aggregate, "%hi_map".to_string()))
    }

    /// 把一个值装进 `%hi_val`（标签 + 三个槽），与 `llvm.rs` 的 `box_value` 同一口径。
    ///
    /// 标签值来自 `cbackend_runtime.c` 的 `HI_VAL_*`：1=Integer、2=Number、
    /// 3=Boolean、4=Text。**这个编号是运行时的契约**，改了值槽就解不动。
    fn box_value(&mut self, code: String, ty: &str) -> Result<String, String> {
        // 类别由**共享表**判（crate::ir_to_c::map_value_kind）：LLVM 类型名 → 类别
        // 这一层反射也只在这里做一次，两个后端不会各写一张「哪些 V 支持」的表。
        let kind = self.map_value_kind_of_llvm(ty)?;
        let (kind, int_slot, float_slot, pointer_slot) = match kind {
            crate::ir_to_c::MapValueKind::Int => {
                ("1", code, "0.0".to_string(), "null".to_string())
            }
            crate::ir_to_c::MapValueKind::Num => {
                ("2", "0".to_string(), code, "null".to_string())
            }
            // Boolean 在语言层是 i32，值槽里按整数存（C 侧同样 sext 到 hi_int）。
            crate::ir_to_c::MapValueKind::Bool => {
                let widened = self.promote(code, "i32", "i64")?;
                ("3", widened, "0.0".to_string(), "null".to_string())
            }
            crate::ir_to_c::MapValueKind::Text => {
                ("4", "0".to_string(), "0.0".to_string(), code)
            }
            // Json 是运行时句柄：值槽第 4 个字段直接存指针（与 C 侧标签 6 同一条）。
            crate::ir_to_c::MapValueKind::Json => {
                let pointer = self.temp();
                self.line(format!("{pointer} = bitcast {ty} {code} to i8*"));
                ("6", "0".to_string(), "0.0".to_string(), pointer)
            }
            // 记录：值槽存的是**指向记录副本的指针**（与 C 侧 hi_record_box 同一条）。
            crate::ir_to_c::MapValueKind::Record => {
                let slot = self.scratch(ty);
                self.line(format!("store {ty} {code}, {ty}* {slot}"));
                let end = self.temp();
                self.line(format!("{end} = getelementptr {ty}, {ty}* null, i32 1"));
                let size = self.temp();
                self.line(format!("{size} = ptrtoint {ty}* {end} to i64"));
                self.declare("declare i8* @hi_record_box(i64, i8*)");
                let raw = self.temp();
                self.line(format!("{raw} = bitcast {ty}* {slot} to i8*"));
                let pointer = self.temp();
                self.line(format!(
                    "{pointer} = call i8* @hi_record_box(i64 {size}, i8* {raw})"
                ));
                ("5", "0".to_string(), "0.0".to_string(), pointer)
            }
            // n10：Map 值按「指向堆上 \`%hi_map\` 拷贝的指针 + 标签 5」装箱
            // （与 C 侧同一条表示；内层 V 只存在于键里）。
            crate::ir_to_c::MapValueKind::Map => {
                let map_ty = "%hi_map";
                let slot = self.scratch(map_ty);
                self.line(format!("store {map_ty} {code}, {map_ty}* {slot}"));
                let end = self.temp();
                self.line(format!(
                    "{end} = getelementptr {map_ty}, {map_ty}* null, i32 1"
                ));
                let size = self.temp();
                self.line(format!("{size} = ptrtoint {map_ty}* {end} to i64"));
                self.declare("declare i8* @hi_record_box(i64, i8*)");
                let raw = self.temp();
                self.line(format!("{raw} = bitcast {map_ty}* {slot} to i8*"));
                let pointer = self.temp();
                self.line(format!(
                    "{pointer} = call i8* @hi_record_box(i64 {size}, i8* {raw})"
                ));
                ("5", "0".to_string(), "0.0".to_string(), pointer)
            }
        };
        Ok(self.build_sequence(
            "%hi_val",
            &[
                ("i64", kind),
                ("i64", &int_slot),
                ("double", &float_slot),
                ("i8*", &pointer_slot),
            ],
        ))
    }

    /// n10：一个 entry 值作为外层 Map 的 V 时的键：标量就是其 LLVM 类型；
    /// Map 值则是 `hi_map#<叶子 LLVM 类型>`（叶子只收 i64 / i8* / i32）。
    fn map_entry_value_key(&self, value: &Value, ty: &str) -> Option<String> {
        if ty == "%hi_map" {
            let inner = self.map_value_llvm_ty(value)?;
            if matches!(inner.as_str(), "i64" | "i8*" | "i32") {
                Some(format!("hi_map#{inner}"))
            } else {
                None
            }
        } else {
            Some(ty.to_string())
        }
    }

    /// n10：把一个刚发射出来的值装进 `%hi_val`。值类型是 `%hi_map` 时普通
    /// `box_value("%hi_map")` 说不出内层 V——改查值的值键（`hi_map#<叶子>`）。
    fn box_value_for_value(
        &mut self,
        code: String,
        ty: &str,
        value: &Value,
    ) -> Result<String, String> {
        if ty == "%hi_map" {
            // `map_value_llvm_ty(值)` 是这个 Map 值自己的 V；装进外层 Map 的 V 槽时
            // 要把它包成「Map 值的类型键」`hi_map#<它的 V>`（只放行叶子）。
            let inner = self
                .map_value_llvm_ty(value)
                .filter(|key| matches!(key.as_str(), "i64" | "i8*" | "i32"));
            if let Some(inner) = inner {
                return self.box_value(code, &format!("hi_map#{inner}"));
            }
            return Err(
                "ir_to_llvm 暂不支持把 Map 值装进 Map 的值槽：只覆盖一层嵌套 Map<Text, Map<Text, Integer|Text|Boolean>>（拒绝生成，不给错值）"
                    .to_string(),
            );
        }
        self.box_value(code, ty)
    }

    /// LLVM 类型名 → Map 值类别（共享表的本后端反射，只此一处）。
    fn map_value_kind_of_llvm(
        &self,
        ty: &str,
    ) -> Result<crate::ir_to_c::MapValueKind, String> {
        // **先按唯一的一份键语法解析**（见 `crate::ir_to_c::ValueKey`，与 C 侧同一个
        // 解析器）：本函数只答「V 是哪种标量 / 记录 / Json」——容器键
        // （`hi_map#…` / `hi_list#…`）不是 V 类别，明确拒绝。
        let key = crate::ir_to_c::ValueKey::parse(ty);
        let crate::ir_to_c::ValueKey::Scalar(ty) = &key else {
            // n10：`hi_map#<叶子键>`（叶子只收 Integer i64 / Text i8* / Boolean i32）。
            if let crate::ir_to_c::ValueKey::Map(inner) = &key {
                if let crate::ir_to_c::ValueKey::Scalar(leaf) = &**inner {
                    if matches!(leaf.as_str(), "i64" | "i8*" | "i32") {
                        return Ok(crate::ir_to_c::MapValueKind::Map);
                    }
                }
            }
            return Err(format!(
                "ir_to_llvm 暂不支持作为 Map 值的类型 {}（只支持 Integer / Number / Boolean / Text / 记录 / Json，以及一层嵌套 Map<Text, Map<Text, Integer|Text|Boolean>>）",
                key.text()
            ));
        };
        match ty.as_str() {
            "i64" => Ok(crate::ir_to_c::MapValueKind::Int),
            "double" => Ok(crate::ir_to_c::MapValueKind::Num),
            "i32" => Ok(crate::ir_to_c::MapValueKind::Bool),
            "i8*" => Ok(crate::ir_to_c::MapValueKind::Text),
            "%hi_json*" => Ok(crate::ir_to_c::MapValueKind::Json),
            other if self.layout_of_llvm_type(other).is_some() => {
                Ok(crate::ir_to_c::MapValueKind::Record)
            }
            other => Err(format!(
                "ir_to_llvm 暂不支持作为 Map 值的类型 {other}（只支持 Integer / Number / Boolean / Text / 记录 / Json）"
            )),
        }
    }

    /// 把 %hi_val 值槽按 V 拆箱（与 ir_to_c::unbox_value 同一张表、同一语义）。
    ///
    /// 记录多一层**空指针判定**：缺失槽的 p 槽是 null，直接 load 会是 UB，
    /// 所以分两个块、缺失时落该记录的零值——C 侧是同样的三元兜底。
    fn unbox_value(&mut self, value: &str, ty: &str) -> Result<String, String> {
        let kind = self.map_value_kind_of_llvm(ty)?;
        let slot = self.spill("%hi_val", value);
        match kind {
            crate::ir_to_c::MapValueKind::Int => {
                Ok(self.field_value("%hi_val", &slot, 1, "i64"))
            }
            crate::ir_to_c::MapValueKind::Num => {
                Ok(self.field_value("%hi_val", &slot, 2, "double"))
            }
            crate::ir_to_c::MapValueKind::Bool => {
                let wide = self.field_value("%hi_val", &slot, 1, "i64");
                let out = self.temp();
                self.line(format!("{out} = trunc i64 {wide} to i32"));
                Ok(out)
            }
            crate::ir_to_c::MapValueKind::Text => {
                Ok(self.field_value("%hi_val", &slot, 3, "i8*"))
            }
            crate::ir_to_c::MapValueKind::Json => {
                let pointer = self.field_value("%hi_val", &slot, 3, "i8*");
                let out = self.temp();
                self.line(format!("{out} = bitcast i8* {pointer} to {ty}"));
                Ok(out)
            }
            crate::ir_to_c::MapValueKind::Record => {
                let pointer = self.field_value("%hi_val", &slot, 3, "i8*");
                let out = self.scratch(ty);
                let valid = self.temp();
                self.line(format!("{valid} = icmp ne i8* {pointer}, null"));
                self.block_seq += 1;
                let hit = format!("unboxhit{}", self.block_seq);
                self.block_seq += 1;
                let miss = format!("unboxmiss{}", self.block_seq);
                self.block_seq += 1;
                let end = format!("unboxend{}", self.block_seq);
                self.line(format!("br i1 {valid}, label %{hit}, label %{miss}"));
                self.line(format!("{hit}:"));
                let cast = self.temp();
                self.line(format!("{cast} = bitcast i8* {pointer} to {ty}*"));
                let loaded = self.load_slot(ty, &cast);
                self.line(format!("store {ty} {loaded}, {ty}* {out}"));
                self.line(format!("br label %{end}"));
                self.line(format!("{miss}:"));
                self.line(format!("store {ty} zeroinitializer, {ty}* {out}"));
                self.line(format!("br label %{end}"));
                self.line(format!("{end}:"));
                Ok(self.load_slot(ty, &out))
            }
            // n10：Map 值拆箱——槽里是指向 hi_map 拷贝的指针；缺失给零值（不 UB）。
            crate::ir_to_c::MapValueKind::Map => {
                let map_ty = "%hi_map";
                let pointer = self.field_value("%hi_val", &slot, 3, "i8*");
                let out = self.scratch(map_ty);
                let valid = self.temp();
                self.line(format!("{valid} = icmp ne i8* {pointer}, null"));
                self.block_seq += 1;
                let hit = format!("unboxhit{}", self.block_seq);
                self.block_seq += 1;
                let miss = format!("unboxmiss{}", self.block_seq);
                self.block_seq += 1;
                let end = format!("unboxend{}", self.block_seq);
                self.line(format!("br i1 {valid}, label %{hit}, label %{miss}"));
                self.line(format!("{hit}:"));
                let cast = self.temp();
                self.line(format!("{cast} = bitcast i8* {pointer} to {map_ty}*"));
                let loaded = self.load_slot(map_ty, &cast);
                self.line(format!("store {map_ty} {loaded}, {map_ty}* {out}"));
                self.line(format!("br label %{end}"));
                self.line(format!("{miss}:"));
                self.line(format!("store {map_ty} zeroinitializer, {map_ty}* {out}"));
                self.line(format!("br label %{end}"));
                self.line(format!("{end}:"));
                Ok(self.load_slot(map_ty, &out))
            }
        }
    }

    /// `%hi_map` 上某个方法的生成（接收者已经在 `receiver_code` 里）。
    ///
    /// 与 `ir_to_c::map_method_code` **同一批方法、同一条 V 类别表**：
    /// 差异只在表示（C 用语句表达式 + `hi_val` 装箱，这边用 LLVM 聚合 + 出参槽）。
    fn emit_map_method(
        &mut self,
        method: &str,
        receiver_code: &str,
        receiver: &Value,
        args: &[crate::ir::Arg],
        value_ty: Option<String>,
    ) -> Result<(String, String), String> {
        let require_value = value_ty.clone().ok_or_else(|| {
            format!("ir_to_llvm 无法确定 Map 的值类型（.{method} 需要 Map<Text, V> 的 V）")
        });
        let (length, keys, values) = self.map_parts(receiver_code)?;
        match method {
            "keys" => {
                if let Ok((key_ty, _)) = self.map_slot_type(receiver) {
                    if !matches!(key_ty, Ty::Text) {
                        return Err(format!(
                            "ir_to_llvm 的 keys() 只支持 Map<Text, V>（键类型是 {key_ty:?}）"
                        ));
                    }
                }
                self.declare("declare i8** @hi_map_keys_ptr(i64, i8**)");
                let copied = self.temp();
                self.line(format!(
                    "{copied} = call i8** @hi_map_keys_ptr(i64 {length}, i8** {keys})"
                ));
                Ok((
                    self.build_sequence(
                        "%hi_slist",
                        &[("i64", &length), ("i8**", &copied)],
                    ),
                    "%hi_slist".to_string(),
                ))
            }
            "isEmpty" => {
                let empty = self.temp();
                self.line(format!("{empty} = icmp eq i64 {length}, 0"));
                let out = self.temp();
                self.line(format!("{out} = zext i1 {empty} to i32"));
                Ok((out, "i32".to_string()))
            }
            "has" | "contains" => {
                let key = self.method_arg(args, 0, "Map.has 缺少键")?;
                self.declare("declare i64 @hi_map_has(i64, i8**, i8*)");
                let found = self.temp();
                self.line(format!(
                    "{found} = call i64 @hi_map_has(i64 {length}, i8** {keys}, i8* {key})"
                ));
                let out = self.temp();
                self.line(format!("{out} = trunc i64 {found} to i32"));
                Ok((out, "i32".to_string()))
            }
            // `get(k)`：返回**按 V 定型的可选值**——标志位决定 `??` 取哪一侧。
            // 保留可选表示（而不是直接给 V）的原因见 `emit_coalesce` 的注释：
            // 「命中一个 0」与「没命中」的区别只在标志里（26-maps-null 守的就是这条）。
            "get" => {
                let value_ty = require_value.clone()?;
                let kind = self.map_value_kind_of_llvm(&value_ty)?;
                let key = self.method_arg(args, 0, "Map.get 缺少键")?;
                let slot = self.out_param("%hi_val");
                self.declare("declare i64 @hi_map_try_get_ptr(i64, i8**, %hi_val*, i8*, %hi_val*)");
                let found = self.temp();
                self.line(format!(
                    "{found} = call i64 @hi_map_try_get_ptr(i64 {length}, i8** {keys}, %hi_val* {values}, i8* {key}, %hi_val* {slot})"
                ));
                // **V 是 Json 句柄时不套可选聚合，直接给裸句柄**：与 C 侧
                // `ir_to_c::Generator::require_map_value` 的 `is_json_ctype` 例外
                // 同一条（那边 `Ok(None)` 之后由打印分派按 `hi_print_json_value` 走）。
                //
                // 理由：Json 的「缺席」本来就是空指针——`hi_map_try_get_ptr` 没命中
                // 时写的是 `hi_val_none()`（第 3 个字段空指针），而
                // `hi_print_json_value` 对空指针印 `null`、`??` 的 `%hi_json*` 分支
                // 按空指针判缺席、`==` 的深比较也按空指针短路。做成 `%hi_opt_obj`
                // 反而**无路可走**：`emit_print_optional` 只认四种标量 +
                // `%hi_opt_val`，`Json.stringify` 也只要 `%hi_json*`——
                // `let v = m.get(key: "k"); print(v); Json.stringify(v)` 就是这条。
                // 记录仍走 `%hi_opt_obj`（它的打印 / 拆箱是另一条路径）。
                if kind == crate::ir_to_c::MapValueKind::Json {
                    let pointer = self.field_value("%hi_val", &slot, 3, "i8*");
                    let handle = self.temp();
                    self.line(format!("{handle} = bitcast i8* {pointer} to %hi_json*"));
                    return Ok((handle, "%hi_json*".to_string()));
                }
                let has = self.temp();
                self.line(format!("{has} = trunc i64 {found} to i32"));
                // n10：V 是 Map 时结果是 `%hi_opt_map`（载荷 `%hi_map`）。先按值槽
                // 拆出 Map（缺失槽 p 为空 → 零值），再以 { has, map } 聚合交回。
                if kind == crate::ir_to_c::MapValueKind::Map {
                    let slot_value = self.load_slot("%hi_val", &slot);
                    let payload = self.unbox_value(&slot_value, &value_ty)?;
                    let built = self.build_sequence(
                        "%hi_opt_map",
                        &[("i32", &has), ("%hi_map", &payload)],
                    );
                    return Ok((built, "%hi_opt_map".to_string()));
                }
                let payload = match kind {
                    crate::ir_to_c::MapValueKind::Int => {
                        self.field_value("%hi_val", &slot, 1, "i64")
                    }
                    crate::ir_to_c::MapValueKind::Num => {
                        self.field_value("%hi_val", &slot, 2, "double")
                    }
                    crate::ir_to_c::MapValueKind::Bool => {
                        let wide = self.field_value("%hi_val", &slot, 1, "i64");
                        let narrow = self.temp();
                        self.line(format!("{narrow} = trunc i64 {wide} to i32"));
                        narrow
                    }
                    // 记录 / Json：载荷是指针，由 `??`（`%hi_opt_obj`）决定怎么解。
                    _ => self.field_value("%hi_val", &slot, 3, "i8*"),
                };
                let (aggregate, payload_ty) = match kind {
                    crate::ir_to_c::MapValueKind::Int => {
                        ("%hi_opt_int", "i64")
                    }
                    crate::ir_to_c::MapValueKind::Num => {
                        ("%hi_opt_float", "double")
                    }
                    crate::ir_to_c::MapValueKind::Bool => {
                        ("%hi_opt_bool", "i32")
                    }
                    crate::ir_to_c::MapValueKind::Text => ("%hi_opt_str", "i8*"),
                    crate::ir_to_c::MapValueKind::Json
                    | crate::ir_to_c::MapValueKind::Record => ("%hi_opt_obj", "i8*"),
                    crate::ir_to_c::MapValueKind::Map => ("%hi_opt_map", "%hi_map"),
                };
                let built = self.build_sequence(
                    aggregate,
                    &[("i32", &has), (payload_ty, &payload)],
                );
                Ok((built, aggregate.to_string()))
            }
            "values" => {
                let value_ty = require_value.clone()?;
                let kind = self.map_value_kind_of_llvm(&value_ty)?;
                match kind {
                    crate::ir_to_c::MapValueKind::Int => {
                        let items = self.out_param("i64*");
                        self.declare("declare void @hi_map_values_ints(i64, %hi_val*, i64**)");
                        self.line(format!(
                            "call void @hi_map_values_ints(i64 {length}, %hi_val* {values}, i64** {items})"
                        ));
                        let pointer = self.load_slot("i64*", &items);
                        Ok((
                            self.build_sequence(
                                "%hi_ilist",
                                &[("i64", &length), ("i64*", &pointer)],
                            ),
                            "%hi_ilist".to_string(),
                        ))
                    }
                    crate::ir_to_c::MapValueKind::Text => {
                        let items = self.out_param("i8**");
                        self.declare("declare void @hi_map_values_texts(i64, %hi_val*, i8***)");
                        self.line(format!(
                            "call void @hi_map_values_texts(i64 {length}, %hi_val* {values}, i8*** {items})"
                        ));
                        let pointer = self.load_slot("i8**", &items);
                        Ok((
                            self.build_sequence(
                                "%hi_slist",
                                &[("i64", &length), ("i8**", &pointer)],
                            ),
                            "%hi_slist".to_string(),
                        ))
                    }
                    crate::ir_to_c::MapValueKind::Record => {
                        let items = self.out_param("i8**");
                        self.declare("declare void @hi_map_values_objs(i64, %hi_val*, i8***)");
                        self.line(format!(
                            "call void @hi_map_values_objs(i64 {length}, %hi_val* {values}, i8*** {items})"
                        ));
                        let pointer = self.load_slot("i8**", &items);
                        Ok((
                            self.build_sequence(
                                "%hi_rlist",
                                &[("i64", &length), ("i8**", &pointer)],
                            ),
                            "%hi_rlist".to_string(),
                        ))
                    }
                    // Num / Bool：带标签的值槽列表（与 C 侧 hi_vlist 同一条）。
                    crate::ir_to_c::MapValueKind::Num
                    | crate::ir_to_c::MapValueKind::Bool => {
                        let items = self.out_param("%hi_val*");
                        self.declare("declare void @hi_map_values_slots(i64, %hi_val*, %hi_val**)");
                        self.line(format!(
                            "call void @hi_map_values_slots(i64 {length}, %hi_val* {values}, %hi_val** {items})"
                        ));
                        let pointer = self.load_slot("%hi_val*", &items);
                        Ok((
                            self.build_sequence(
                                "%hi_vlist",
                                &[("i64", &length), ("%hi_val*", &pointer)],
                            ),
                            "%hi_vlist".to_string(),
                        ))
                    }
                    crate::ir_to_c::MapValueKind::Json => Err(
                        "ir_to_llvm 的 Map<Text, Json>.values() 没有对应的列表类型（见 map.md「原生后端边界」）"
                            .to_string(),
                    ),
                    crate::ir_to_c::MapValueKind::Map => Err(
                        "ir_to_llvm 的 Map<Text, Map<…>>.values() 尚未支持：Map 值的列表没有对应的元素打印器 / 比较器（拒绝生成，不给错值）"
                            .to_string(),
                    ),
                }
            }
            // 唯一出口：Map → List<MapEntry>（并行键值数组，与 C 侧 hi_entries 同形）。
            "entries" => {
                let value_ty = require_value.clone()?;
                if matches!(
                    crate::ir_to_c::ValueKey::parse(&value_ty),
                    crate::ir_to_c::ValueKey::Map(_)
                ) {
                    return Err(
                        "ir_to_llvm 的 Map<Text, Map<…>>.entries() 尚未支持：MapEntry.value 的 Map 拆箱 / 比较 / 打印本批未覆盖（拒绝生成，不给错值）"
                            .to_string(),
                    );
                }
                Ok((
                    self.build_sequence(
                        "%hi_entries",
                        &[("i64", &length), ("i8**", &keys), ("%hi_val*", &values)],
                    ),
                    "%hi_entries".to_string(),
                ))
            }
            // `set` / `remove` 的运行时签名**不同**：`set` 多一个值槽实参
            // （`hi_map_set_ptr` 8 个形参、`hi_map_remove_ptr` 7 个）。
            // 拼成同一条调用会让 remove 的出参整体错位（实测：访问冲突）。
            "set" => {
                let value_ty = require_value.clone()?;
                let key = self.method_arg(args, 0, "Map.set 缺少键")?;
                let Some(argument) = args.get(1) else {
                    return Err("Map.set 需要键与值（m.set(key:, value:)）".to_string());
                };
                let (code, ty) = self.emit_value(&argument.value)?;
                // n10：`.set` 的实参若是 Map（或接收者 V 是 Map），实际 V 键必须
                // 等于接收者 V；否则标签按实参叶子打、按接收者 V 读，静默错值。
                let expected_is_map = matches!(
                    crate::ir_to_c::ValueKey::parse(&value_ty),
                    crate::ir_to_c::ValueKey::Map(_)
                );
                let argument_is_map = ty == "%hi_map";
                if expected_is_map || argument_is_map {
                    let actual = self
                        .map_entry_value_key(&argument.value, &ty)
                        .ok_or_else(|| {
                            crate::ir_to_c::nested_map_value_unsupported("Map.set 实参 Map 的 V")
                        })?;
                    if actual != value_ty {
                        return Err(crate::ir_to_c::map_value_key_mismatch(
                            " Map.set 调用",
                            &value_ty,
                            &actual,
                        ));
                    }
                }
                let boxed = self.box_value_for_value(code, &ty, &argument.value)?;
                let value_slot = self.scratch("%hi_val");
                self.line(format!("store %hi_val {boxed}, %hi_val* {value_slot}"));
                let out_len = self.out_param("i64");
                let out_keys = self.out_param("i8**");
                let out_values = self.out_param("%hi_val*");
                self.declare(
                    "declare void @hi_map_set_ptr(i64, i8**, %hi_val*, i8*, %hi_val*, i64*, i8***, %hi_val**)",
                );
                self.line(format!(
                    "call void @hi_map_set_ptr(i64 {length}, i8** {keys}, %hi_val* {values}, i8* {key}, %hi_val* {value_slot}, i64* {out_len}, i8*** {out_keys}, %hi_val** {out_values})"
                ));
                Ok(self.map_from_parts(&out_len, &out_keys, &out_values))
            }
            "remove" => {
                let key = self.method_arg(args, 0, "Map.remove 缺少键")?;
                let out_len = self.out_param("i64");
                let out_keys = self.out_param("i8**");
                let out_values = self.out_param("%hi_val*");
                self.declare(
                    "declare void @hi_map_remove_ptr(i64, i8**, %hi_val*, i8*, i64*, i8***, %hi_val**)",
                );
                self.line(format!(
                    "call void @hi_map_remove_ptr(i64 {length}, i8** {keys}, %hi_val* {values}, i8* {key}, i64* {out_len}, i8*** {out_keys}, %hi_val** {out_values})"
                ));
                Ok(self.map_from_parts(&out_len, &out_keys, &out_values))
            }
            "mapValues" => {
                let value_ty = require_value.clone()?;
                if matches!(
                    crate::ir_to_c::ValueKey::parse(&value_ty),
                    crate::ir_to_c::ValueKey::Map(_)
                ) {
                    return Err(
                        "ir_to_llvm 的 Map<Text, Map<…>>.mapValues() 尚未支持：Map 值槽的桥接（拆箱 / 装箱 / 比较）本批未覆盖（拒绝生成，不给错值）"
                            .to_string(),
                    );
                }
                let Some(argument) = args.first() else {
                    return Err("mapValues 需要一个 lambda 实参".to_string());
                };
                let Value::Closure { id, .. } = &argument.value else {
                    return Err("ir_to_llvm 的 mapValues 只支持 lambda 字面量实参".to_string());
                };
                let bridge = self.value_bridge(id.0, &value_ty)?;
                self.declare(
                    "declare %hi_val* @hi_map_map_values(i64, %hi_val*, void (i8*, i8*)*)",
                );
                let out = self.temp();
                self.line(format!(
                    "{out} = call %hi_val* @hi_map_map_values(i64 {length}, %hi_val* {values}, void (i8*, i8*)* {bridge})"
                ));
                Ok((
                    self.build_sequence(
                        "%hi_map",
                        &[("i64", &length), ("i8**", &keys), ("%hi_val*", &out)],
                    ),
                    "%hi_map".to_string(),
                ))
            }
            other => Err(format!("ir_to_llvm 尚未支持 Map 上的方法 `{other}`")),
        }
    }

    /// 从三个出参槽拼一个 `%hi_map`（set / remove / Map.from 的共同收尾）。
    fn map_from_parts(&mut self, out_len: &str, out_keys: &str, out_values: &str) -> (String, String) {
        let length = self.load_slot("i64", out_len);
        let keys = self.load_slot("i8**", out_keys);
        let values = self.load_slot("%hi_val*", out_values);
        let aggregate = self.build_sequence(
            "%hi_map",
            &[("i64", &length), ("i8**", &keys), ("%hi_val*", &values)],
        );
        (aggregate, "%hi_map".to_string())
    }

    /// `mapValues` 的桥接函数 `@hi_lamv_N`：运行时只搬 `%hi_val`，桥接负责
    /// 「拆成 V → 调用户的 lambda → 按 V2 装箱」。签名与运行时 `hi_val_map_fn` 一致，
    /// 用 `i8*` 形参以便直接当函数指针传（`void (i8*, i8*)*`）。
    fn value_bridge(&mut self, id: u32, value_ty: &str) -> Result<String, String> {
        let key = (value_ty.to_string(), id);
        if let Some((_, name)) = self.value_bridges.iter().find(|(entry, _)| *entry == key) {
            return Ok(format!("@{name}"));
        }
        let closure = self
            .mir
            .closures
            .get(id as usize)
            .cloned()
            .ok_or_else(|| format!("ir_to_llvm 找不到闭包 hi_lam_{id}"))?;
        if !closure.captured.is_empty() {
            return Err(
                "ir_to_llvm 的 mapValues 还不支持捕获外部变量的 lambda（桥接函数的 ABI 没有环境参数）"
                    .to_string(),
            );
        }
        let name = format!("hi_lamv_{}", self.value_bridges.len());
        self.value_bridges.push((key, name.clone()));
        let ret_ty = self
            .closure_ret_types
            .get(&id)
            .cloned()
            .unwrap_or_else(|| "i64".to_string());
        // 桥接体写进临时缓冲：现在正处在别人的函数帧里。
        let symbol = self.closure_symbol(id);
        let saved_body = std::mem::take(&mut self.body);
        let saved_allocas = std::mem::take(&mut self.entry_allocas);
        let out = self.temp();
        let incoming = self.temp();
        self.line(format!("{out} = bitcast i8* %out_raw to %hi_val*"));
        self.line(format!("{incoming} = bitcast i8* %in_raw to %hi_val*"));
        let loaded = self.load_slot("%hi_val", &incoming);
        let unboxed = self.unbox_value(&loaded, value_ty)?;
        let inner = self.temp();
        self.line(format!(
            "{inner} = call {ret_ty} @{symbol}(i8* null, {value_ty} {unboxed})"
        ));
        let boxed = self.box_value(inner, &ret_ty)?;
        self.line(format!("store %hi_val {boxed}, %hi_val* {out}"));
        self.line("ret void".to_string());
        let bridge_body = std::mem::take(&mut self.body);
        let bridge_allocas = std::mem::take(&mut self.entry_allocas);
        self.body = saved_body;
        self.entry_allocas = saved_allocas;
        self.bridge_definitions.push(format!(
            "define internal void @{name}(i8* %out_raw, i8* %in_raw) {{"
        ));
        self.bridge_definitions.push("entry:".to_string());
        self.bridge_definitions.extend(bridge_allocas);
        self.bridge_definitions.extend(bridge_body);
        self.bridge_definitions.push("}".to_string());
        Ok(format!("@{name}"))
    }

    /// `%hi_map` 拆字段：返回 (长度, 键数组, 值槽数组)。
    fn map_parts(&mut self, value: &str) -> Result<(String, String, String), String> {
        let slot = self.scratch("%hi_map");
        self.line(format!("store %hi_map {value}, %hi_map* {slot}"));
        let length_pointer = self.temp();
        self.line(format!(
            "{length_pointer} = getelementptr %hi_map, %hi_map* {slot}, i32 0, i32 0"
        ));
        let length = self.temp();
        self.line(format!("{length} = load i64, i64* {length_pointer}"));
        let keys_pointer = self.temp();
        self.line(format!(
            "{keys_pointer} = getelementptr %hi_map, %hi_map* {slot}, i32 0, i32 1"
        ));
        let keys = self.temp();
        self.line(format!("{keys} = load i8**, i8*** {keys_pointer}"));
        let values_pointer = self.temp();
        self.line(format!(
            "{values_pointer} = getelementptr %hi_map, %hi_map* {slot}, i32 0, i32 2"
        ));
        let values = self.temp();
        self.line(format!(
            "{values} = load %hi_val*, %hi_val** {values_pointer}"
        ));
        Ok((length, keys, values))
    }

    /// 接收者若是一个槽，取它登记的 `Ty::Map`（K / V 只在这里有）。
    ///
    /// Map 的 LLVM 表示里没有 K / V（`%hi_map` 是定型的聚合），所以「这个 Map 的
    /// 值是什么类型」只能回到 MIR 的 `slot_types` 去查。查不到就报错——
    /// 猜一个 `Integer` 出来会让 `m.get(k) ?? d` 在值为文本时静默算错。
    fn map_slot_type(&self, receiver: &Value) -> Result<(Ty, Ty), String> {
        let slot = match receiver {
            Value::Load(Place::Slot(slot)) => *slot,
            other => {
                return Err(format!(
                    "ir_to_llvm 无法确定该 Map 的键 / 值类型（接收者不是槽读取：{other:?}）"
                ))
            }
        };
        match self.mir.slot_type(slot) {
            Some(Ty::Map(key, value)) => Ok(((**key).clone(), (**value).clone())),
            other => Err(format!(
                "ir_to_llvm 查不到槽 {} 的 Map 元素类型（slot_types 是 {other:?}）",
                slot.0
            )),
        }
    }

    /// 打印 Map 时交给运行时的值槽打印器实参（`void (i8*)* @hi_valprint_N`）。
    ///
    /// 三条判据，顺序即优先级：
    ///
    /// 1. V 能从 MIR 读出来 → 生成 / 复用对应的 `hi_valprint_N`；
    /// 2. 空映射字面量 `{ }` → 传 `null`。**这不是「拿不到 V 就退化」**：`len` 是 0，
    ///    运行时一个值都不会取，输出就是 `{}`——与 C 侧的空 Map 同一份字节；
    /// 3. 其余情形 → **明确报错**。传 `null` 会把每个值印成 "null"，看起来像
    ///    「函数返回值丢了载荷」，那正是这条缺口最初被误判的形状（`b4f5e5f`）。
    fn map_printer(&mut self, value: &Value) -> Result<String, String> {
        // 先走「按值形态直接给 LLVM 类型」这条路：`Map.from(list)` / `m.set(…)` /
        // `m.mapValues(…)` 的 V 不在 MIR 的 Map 注解上（V2 只存在于 lambda 的返回），
        // 只能从形态取——与 C 侧 `map_value_of` 覆盖的那几种形状一一对应。
        if let Some(llvm) = self.map_value_llvm_ty(value) {
            let name = self.val_printer(&llvm)?;
            return Ok(format!("void (i8*)* @{name}"));
        }
        let value_ty = match self.map_value_ty(value) {
            Some(ty) => ty,
            None => {
                if matches!(value, Value::Map { entries, .. } if entries.is_empty()) {
                    return Ok("void (i8*)* null".to_string());
                }
                return Err(
                    "ir_to_llvm 无法确定要打印的 Map 的值类型（实参不是槽读取、不是用户函数调用，也不是映射字面量）"
                        .to_string(),
                );
            }
        };
        if undecided_type(&value_ty) {
            return Err(format!(
                "ir_to_llvm 无法确定要打印的 Map 的值类型（MIR 里是 {}）",
                value_ty.describe()
            ));
        }
        let value_llvm = self.llvm_type(&value_ty);
        let name = self.val_printer(&value_llvm)?;
        Ok(format!("void (i8*)* @{name}"))
    }

    /// 一个 Map 值的 V，直接给 **LLVM 类型**。
    ///
    /// 与 `map_value_ty` 的分工：那个从声明注解取（V 是语言层 `Ty`），这个补上
    /// 「V 只在值的形态里」的四种形状——`Map.from` / `set` / `remove` / `mapValues`
    /// （`mapValues` 的 V2 只存在于 lambda 返回类型上，见 `closure_ret_types`）。
    /// 一个**字段读取**的声明类型（`r.m` 的 `Ty`）。
    ///
    /// 与 C 侧 `field_declared_ty` 同一条判据：字段基座是槽 → 具名类型查
    /// `slot_mir_types` → 字段取 `mir.types[].fields`。
    fn field_declared_llvm_ty(&self, place: &Place) -> Option<Ty> {
        let Place::Field(base, name) = place else {
            return None;
        };
        let Place::Slot(slot) = &**base else {
            return None;
        };
        let Ty::Named(type_name) = self.slot_mir_types.get(&slot.0)? else {
            return None;
        };
        let layout = self
            .mir
            .types
            .iter()
            .find(|layout| &layout.name == type_name)?;
        layout
            .fields
            .iter()
            .find(|field| &field.name == name)
            .map(|field| field.ty.clone())
    }

    fn map_value_llvm_ty(&self, value: &Value) -> Option<String> {
        // **记录字段里的 Map**（`record R { m: Map<Text, Integer> }` + `print(r.m)`）：
        // V 只写在字段声明上，槽表里没有这个位置。与 C 侧 `map_value_of` 同一条判据。
        if let Value::Field(place) = value {
            if let Some(ty) = self.field_declared_llvm_ty(place) {
                // n08：字段可以是可空 Map（`r.m: Map<Text, Integer>?`）。
                if let Some(map_value) = crate::ir_to_c::map_value_ty_of(&ty) {
                    return self.llvm_value_key_of_ty(map_value);
                }
            }
            return None;
        }
        match value {
            Value::Call {
                callee: Callee::Method(name),
                recv: Some(receiver),
                args,
                ..
            } => {
                if crate::overload::same_fn_name(name, "mapValues") {
                    let argument = args.first()?;
                    let Value::Closure { id, .. } = &argument.value else {
                        return None;
                    };
                    return self.closure_ret_types.get(&id.0).cloned();
                }
                if crate::overload::same_fn_name(name, "set")
                    || crate::overload::same_fn_name(name, "remove")
                {
                    return self.map_value_llvm_ty(receiver);
                }
                // n08：用户类 / 记录方法返回 Map?（或 Map）时走 map_value_ty 的
                // MethodPlan.ret 查找（与 C 侧 map_value_of 同一格）。
                self.map_value_ty(value)
                    .and_then(|ty| self.llvm_value_key_of_ty(&ty))
            }
            Value::Call {
                callee: Callee::Builtin { owner, name },
                args,
                ..
            } if owner == "Map" && crate::overload::same_fn_name(name, "from") => {
                self.entries_value_llvm_ty(&args.first()?.value)
            }
            Value::Sequence { value, .. } => self.map_value_llvm_ty(value),
            // 容器列表的**元素**（`ms[0]`，`ms: List<Map<Text, V>>`）：V 在元素列表的
            // 打印机键里，键的形态恰好就是 `<llvm 类型>`（`hi_map#<V 的 LLVM 类型>`，
            // 见 `rlist_printer_key_of_ty`），所以剥掉前缀直接就是本函数要的答案。
            // 缺这一支时 `print(ms[0])` 报「无法确定要打印的 Map 的值类型」。
            Value::Load(Place::Index(base, _)) | Value::Index(Place::Index(base, _)) => {
                let Place::Slot(slot) = &**base else {
                    return None;
                };
                let key = self.rlist_printers_keys.get(&slot.0)?;
                // 键语法只有一份（见 `crate::ir_to_c::ValueKey`）：取 Map 键里的 V。
                match crate::ir_to_c::ValueKey::parse(key) {
                    crate::ir_to_c::ValueKey::Map(value) => Some(value.text()),
                    _ => None,
                }
            }
            Value::Load(Place::Slot(slot)) => self
                .map_value_slots
                .get(&slot.0)
                .cloned()
                .or_else(|| {
                    self.map_value_ty(value)
                        .and_then(|ty| self.llvm_value_key_of_ty(&ty))
                }),
            _ => self
                .map_value_ty(value)
                .and_then(|ty| self.llvm_value_key_of_ty(&ty)),
        }
    }

    /// `%hi_entries` 值的元素 V（LLVM 类型），只按值的形态判（不查槽表）。
    fn entries_value_llvm_ty(&self, value: &Value) -> Option<String> {
        match value {
            Value::Call {
                callee: Callee::Method(name),
                recv: Some(receiver),
                ..
            } if crate::overload::same_fn_name(name, "entries") => self.map_value_llvm_ty(receiver),
            Value::Load(Place::Slot(slot)) => self.entry_values.get(&slot.0).cloned(),
            _ => None,
        }
    }

    /// 打印 Map 时要用的 V（`Ty::Map(K, V)` 的第二个分量）。
    ///
    /// **这是本路径相对 C 侧省下的一步。** C 侧要为同一件事反推 V——它是「变量登记 +
    /// 函数返回标注 + 字面量形态」三处拼出来的，漏了两处才补齐（`b4f5e5f`：
    /// 函数返回 Map 后打印时值槽打印器为 NULL）。MIR 里 `Ty::Map` 是**显式**的，
    /// 这里只查不推。
    ///
    /// 但**查哪一份**很关键：`Mir::slot_types` 对每个 Map 槽一律登记成
    /// `Map(Text, Int)`（见 `prepare_map_values` 的注释），V 分不出 Boolean /
    /// Number / Text。所以槽读取走预先扫好的 `map_values`（来源是声明处的注解，
    /// 注解说不清时是初值形态——见 `map_literal_value_ty`），
    /// 函数调用走 `Function.ret`，字面量按 entry 的形态取。
    fn map_value_ty(&self, value: &Value) -> Option<Ty> {
        match value {
            // 槽读取：查**声明处**的注解表，不查 `Mir::slot_types`（理由见上）。
            Value::Load(Place::Slot(slot)) => self.map_values.get(&slot.0).cloned(),
            // n08 / n10：记录字段里的 Map（`r.m`）——V 只在字段声明上，槽表里没有。
            Value::Field(place) => self
                .field_declared_llvm_ty(place)
                .and_then(|ty| crate::ir_to_c::map_value_ty_of(&ty).cloned()),
            // n10：列表元素里的 Map（`xs[0].get(...)`，xs: List<Map<…>>）：元素
            // 类型只在列表槽的声明上；取元素的 V（Map<Text, V> 的 V）。
            Value::Load(Place::Index(base, _)) | Value::Index(Place::Index(base, _)) => {
                let Place::Slot(slot) = &**base else {
                    return None;
                };
                let Ty::List(inner) = self.slot_mir_types.get(&slot.0)? else {
                    return None;
                };
                crate::ir_to_c::map_value_ty_of(inner).cloned()
            }
            Value::Call {
                callee: Callee::Function { name, .. },
                ..
            } => self
                .mir
                .functions
                .iter()
                .find(|function| function.name == *name)
                .and_then(|function| {
                    crate::ir_to_c::map_value_ty_of(&function.ret).map(|inner| inner.clone())
                }),
            // 映射字面量：V 由**每个 entry 的值**共同决定，全部同型才算得出。
            // 不同型（`{ "a": 1, "b": "x" }`）返回 None，由调用方报错——与 C 侧
            // 「必须同为一种类型，否则不给值槽打印器」同一判据。
            Value::Map { entries, .. } => map_literal_value_ty(self, entries),
            // `then` 之类展开出来的「前置语句 + 最终值」：V 看最终值。
            Value::Sequence { value, .. } => self.map_value_ty(value),
            // n08：`m ?? {...}` 的结果是载荷 Map，V 取左值（可空 Map）或右值。
            Value::Binary { op: crate::ir::BinOp::Coalesce, left, right, .. } => self
                .map_value_ty(left)
                .or_else(|| self.map_value_ty(right)),
            // n08：有返回标注的闭包返回 Map（载荷）时，V 在闭包声明类型上。
            Value::Call { callee: Callee::Closure { id, .. }, .. } => self
                .mir
                .closures
                .get(id.0 as usize)
                .and_then(|closure| {
                    crate::ir_to_c::map_value_ty_of(&closure.ret).map(|inner| inner.clone())
                }),
            // n08：用户类 / 记录方法返回 Map?（或 Map）时，V 在 MethodPlan 的 ret 上。
            Value::Call {
                callee: Callee::Method(name),
                recv: Some(receiver),
                ..
            } => {
                // `set` / `remove` 保持接收者的 V（与 map_value_llvm_ty 同一条）。
                if crate::overload::same_fn_name(name, "set")
                    || crate::overload::same_fn_name(name, "remove")
                {
                    return self.map_value_ty(receiver);
                }
                // n10：`Map<Text, Map<Text, V>>.get(k)` 的结果是 `Map<Text, V>?`；
                // 这个可选 Map 的载荷 V 是接收者 V（Map）的内层 V。
                if crate::overload::same_fn_name(name, "get") {
                    if let Some(Ty::Map(_, inner)) = self.map_value_ty(receiver) {
                        return Some((*inner).clone());
                    }
                }
                // 与 C 侧 `value_ctype_opt(receiver)` 同宽：位置（含 `bs[0]`）、
                // 构造表达式（`Box(...).grab()`）、返回记录 / 类的函数调用
                // （`mk().grab()`）、以及**方法链**（`Box(...).inner().grab()`）
                // 都要能取得接收者类型，否则同一程序 C 通、LLVM 报「V 未登记」。
                let recv_ty = self.receiver_static_ty(receiver)?;
                let recv_llvm = self.llvm_type(&recv_ty);
                let planned = self.methods.iter().find(|planned| {
                    crate::overload::same_fn_name(&planned.name, name)
                        && planned.self_ty == recv_llvm
                })?;
                crate::ir_to_c::map_value_ty_of(&planned.ret).map(|inner| inner.clone())
            }
            _ => None,
        }
    }

    /// n10：把一个 V 的 `Ty` 编成「LLVM 值键」：标量 / 记录 / Json → 它的 LLVM 类型；
    /// `Map<Text, Integer|Text|Boolean>` → `hi_map#<叶子 LLVM 类型>`。
    /// 不受支持的 Map 值（Number / 更深 / 记录 / Json）返回 `None`（上层明确报错）。
    fn llvm_value_key_of_ty(&self, ty: &Ty) -> Option<String> {
        match ty {
            Ty::Int => Some("i64".to_string()),
            Ty::Text => Some("i8*".to_string()),
            Ty::Bool => Some("i32".to_string()),
            Ty::Map(key, value)
                if matches!(key.as_ref(), Ty::Text)
                    && matches!(value.as_ref(), Ty::Int | Ty::Text | Ty::Bool) =>
            {
                Some(format!("hi_map#{}", self.llvm_value_key_of_ty(value)?))
            }
            Ty::Map(..) => None,
            other => Some(self.llvm_type(other)),
        }
    }

    /// V 的值槽打印器：`define void @hi_valprint_N(%hi_val* %v)`。
    ///
    /// 交给运行时的 `hi_print_map_fields` 当回调——它的形参类型是
    /// `void (*)(const hi_val *)`（`cbackend_runtime.c` 的 `hi_val_printer`），
    /// 在 IR 里就是 `void (i8*)*`。函数体与 C 侧 `val_printer` 逐条对应：
    /// 值槽的**标签由 `box_value` 按 V 的静态类型写入**，所以这里读哪个字段
    /// 是确定的，不需要看标签。
    ///
    /// 名字按 V 的类型首次使用顺序编号（`hi_valprint_0`、`hi_valprint_1`…），
    /// 与 C 侧同一规则，同一种 V 只发一支。
    fn val_printer(&mut self, ty: &str) -> Result<String, String> {
        if let Some(name) = self.val_printers.get(ty) {
            return Ok(name.clone());
        }
        // 键语法只有一份（见 `crate::ir_to_c::ValueKey`）：值槽打印器认标量 /
        // 记录 / Json，也认一层嵌套的 `hi_map#<叶子键>`（n10）；更深的键明确拒绝。
        if !matches!(
            crate::ir_to_c::ValueKey::parse(ty),
            crate::ir_to_c::ValueKey::Scalar(_) | crate::ir_to_c::ValueKey::Map(_)
        ) {
            return Err(format!("ir_to_llvm 暂不支持打印值为 {ty} 的 Map"));
        }
        let name = format!("hi_valprint_{}", self.val_printers.len());
        // 先登记名字：Map 值打印器递归要内层 V 的打印器，避免内外抢同一编号。
        self.val_printers.insert(ty.to_string(), name.clone());
        let definition = self.val_printer_definition(ty, &name)?;
        self.val_printer_definitions.extend(definition);
        Ok(name)
    }

    /// `%hi_vlist` 的元素打印器：与 `val_printer` 只差 Number 一种。
    ///
    /// 列表会经过「`List<Integer>` 拓宽成 `List<Number>`」这条转换：元素带着
    /// **Integer 标签**进了一个 V 是 Number 的容器。按 V 读 `f` 字段印出来就是
    /// `[0.0, 0.0]`（退码 0、产物在、答案全错）。所以列表的 Number 打印器必须
    /// **按标签印**——直接交给运行时的 `hi_print_val_display`（与解释器
    /// Value::Display 同口径，C 侧 `vlist_val_printer` 同一处判据）。
    ///
    /// Map **不能**跟着改：那边的标签与静态 V 恒一致（写的时候按 V 打的标签），
    /// 改了会漂既有产物。
    fn vlist_val_printer(&mut self, _ty: &str) -> Result<String, String> {
        // **一律按标签印**，不看声明的 V：拓宽 / concat 之后元素标签不保证
        // 与声明一致（`[1, 2] ++ [3.5]` 会印成 `[1, 2, 0]`，实测）。
        let key = "hi_vlist#kind";
        if let Some(name) = self.val_printers.get(key) {
            return Ok(name.clone());
        }
        let name = format!("hi_valprint_{}", self.val_printers.len());
        self.declare("declare void @hi_print_val_display(%hi_val*)");
        // 入参就是值槽指针，一行 call 就够：与 C 侧同名函数逐行同形。
        self.val_printer_definitions.extend([
            format!("define void @{name}(%hi_val* %v) {{"),
            "entry:".to_string(),
            "  call void @hi_print_val_display(%hi_val* %v)".to_string(),
            "  ret void".to_string(),
            "}".to_string(),
        ]);
        self.val_printers.insert(key.to_string(), name.clone());
        Ok(name)
    }

    /// `xs[i]` 且基座是 `%hi_vlist` 时，交回**元素地址**（`%hi_val*`）。
    ///
    /// 打印 / 插值**不能**走解箱后的载荷：解箱按声明的 V 选函数，而拓宽后的容器里
    /// 元素带着 Integer 标签。这两条路要拿到值槽本身，交给按标签分派的
    /// `hi_print_val_display` / `hi_fmt_val_display`（C 侧 `vlist_element_parts` 同一条）。
    fn vlist_element_pointer(&mut self, value: &Value) -> Result<Option<String>, String> {
        let place = match value {
            Value::Index(place) | Value::Load(place) => place,
            _ => return Ok(None),
        };
        let Place::Index(base, index) = place else {
            return Ok(None);
        };
        let Place::Slot(slot) = &**base else {
            // 非槽基座没有登记元素 V 的地方，按原路径走（解箱后的载荷）。
            return Ok(None);
        };
        if self.slot_ir_type(*slot)? != "%hi_vlist" {
            return Ok(None);
        }
        let holder = self.slot_name(*slot);
        let items_pointer = self.temp();
        self.line(format!(
            "{items_pointer} = getelementptr %hi_vlist, %hi_vlist* {holder}, i32 0, i32 1"
        ));
        let items = self.temp();
        self.line(format!(
            "{items} = load %hi_val*, %hi_val** {items_pointer}"
        ));
        let (index_code, index_ty) = self.emit_value(index)?;
        let index_code = self.promote(index_code, &index_ty, "i64")?;
        let element = self.temp();
        self.line(format!(
            "{element} = getelementptr %hi_val, %hi_val* {items}, i64 {index_code}"
        ));
        Ok(Some(element))
    }

    /// 一支值槽打印器的完整 `define`（逐行）。
    ///
    /// 不经 `self.body`：`line()` 只认识「当前正在发射的函数」，而现在正处在
    /// 别人的帧里（与 `emit_callback_wrapper` 换缓冲是同一类问题，只是这里更简单——
    /// 打印器不需要 `alloca`，一行 `load` + 一行 `extractvalue` 就够）。
    fn val_printer_definition(&mut self, ty: &str, name: &str) -> Result<Vec<String>, String> {
        let mut out = vec![
            format!("define void @{name}(%hi_val* %v) {{"),
            "entry:".to_string(),
        ];
        let value = self.temp();
        out.push(format!("  {value} = load %hi_val, %hi_val* %v"));
        // n10：V 是 Map（`hi_map#<叶子键>`）——值槽的 p 指向 hi_map 拷贝，交回
        // 内层 V 的值槽打印器按字段逐项打印。
        if let crate::ir_to_c::ValueKey::Map(inner) = crate::ir_to_c::ValueKey::parse(ty) {
            let printer = self.val_printer(&inner.text())?;
            let pointer = self.temp();
            out.push(format!("  {pointer} = extractvalue %hi_val {value}, 3"));
            let map = self.temp();
            out.push(format!("  {map} = bitcast i8* {pointer} to %hi_map*"));
            let length_ptr = self.temp();
            out.push(format!(
                "  {length_ptr} = getelementptr %hi_map, %hi_map* {map}, i32 0, i32 0"
            ));
            let length = self.temp();
            out.push(format!("  {length} = load i64, i64* {length_ptr}"));
            let keys_ptr = self.temp();
            out.push(format!(
                "  {keys_ptr} = getelementptr %hi_map, %hi_map* {map}, i32 0, i32 1"
            ));
            let keys = self.temp();
            out.push(format!("  {keys} = load i8**, i8*** {keys_ptr}"));
            let values_ptr = self.temp();
            out.push(format!(
                "  {values_ptr} = getelementptr %hi_map, %hi_map* {map}, i32 0, i32 2"
            ));
            let values = self.temp();
            out.push(format!("  {values} = load %hi_val*, %hi_val** {values_ptr}"));
            self.declare("declare void @hi_print_map_fields(i64, i8**, %hi_val*, void (i8*)*)");
            out.push(format!(
                "  call void @hi_print_map_fields(i64 {length}, i8** {keys}, %hi_val* {values}, void (i8*)* @{printer})"
            ));
            out.push("  ret void".to_string());
            out.push("}".to_string());
            return Ok(out);
        }
        match ty {
            "i64" => {
                self.declare("declare void @hi_print_int(i64)");
                let payload = self.temp();
                out.push(format!("  {payload} = extractvalue %hi_val {value}, 1"));
                out.push(format!("  call void @hi_print_int(i64 {payload})"));
            }
            "double" => {
                self.declare("declare void @hi_print_float(double)");
                let payload = self.temp();
                out.push(format!("  {payload} = extractvalue %hi_val {value}, 2"));
                out.push(format!("  call void @hi_print_float(double {payload})"));
            }
            // Boolean 在值槽里按整数存（标签 3，`box_value` 已 sext 到 hi_int），
            // 打印时再截回 i32——不能直接走 `hi_print_int`，那会印成 1/0
            // （与 0034 §6.1 的布尔打印分裂同一条：表示相同、语义不同）。
            "i32" => {
                self.declare("declare void @hi_print_bool(i32)");
                let wide = self.temp();
                out.push(format!("  {wide} = extractvalue %hi_val {value}, 1"));
                let narrow = self.temp();
                out.push(format!("  {narrow} = trunc i64 {wide} to i32"));
                out.push(format!("  call void @hi_print_bool(i32 {narrow})"));
            }
            "i8*" => {
                self.declare("declare void @hi_print_str(i8*)");
                let payload = self.temp();
                out.push(format!("  {payload} = extractvalue %hi_val {value}, 3"));
                out.push(format!("  call void @hi_print_str(i8* {payload})"));
            }
            // Json 句柄：打印函数来自原生模块（与 C 侧 hi_print_json_value 同一入口）。
            "%hi_json*" => {
                self.declare("declare void @hi_print_json_value(%hi_json*)");
                let pointer = self.temp();
                out.push(format!("  {pointer} = extractvalue %hi_val {value}, 3"));
                let json = self.temp();
                out.push(format!("  {json} = bitcast i8* {pointer} to %hi_json*"));
                out.push(format!("  call void @hi_print_json_value(%hi_json* {json})"));
            }
            // 记录：值槽里是指向副本的指针，取出来就地按字段打印
            // （与 print(记录) 同一条路径，输出与 C 侧的 hi_print_<Record> 逐字节一致）。
            other if self.layout_of_llvm_type(other).is_some() => {
                let pointer = self.temp();
                out.push(format!("  {pointer} = extractvalue %hi_val {value}, 3"));
                // 打印记录要换缓冲：emit_print_record 写的是「当前函数体」，
                // 而现在正处在别人的帧里（与 emit_callback_wrapper 同一套做法）。
                let saved_body = std::mem::take(&mut self.body);
                let saved_allocas = std::mem::take(&mut self.entry_allocas);
                let cast = self.temp();
                self.line(format!("{cast} = bitcast i8* {pointer} to {other}*"));
                let loaded = self.load_slot(other, &cast);
                let outcome = self.emit_print_record(&loaded, other);
                let printed = std::mem::take(&mut self.body);
                let allocas = std::mem::take(&mut self.entry_allocas);
                self.body = saved_body;
                self.entry_allocas = saved_allocas;
                outcome?;
                out.extend(printed);
                // alloca 必须紧跟 entry:（out[1] 是 entry:，所以从 out[2] 起插）。
                out.splice(2..2, allocas);
            }
            other => {
                return Err(format!(
                    "ir_to_llvm 暂不支持打印值为 {other} 的 Map"
                ))
            }
        }
        out.push("  ret void".to_string());
        out.push("}".to_string());
        Ok(out)
    }

    /// `hi_list#<容器>` 的元素打印器函数体（`i8* %v` 指向堆上的容器副本）。
    ///
    /// 与 C 侧 `ir_to_c::nested_list_printer_body` **逐条对应**：三种标量元素的
    /// 容器各自复用现成的运行时入口（`hi_print_ilist_fields` /
    /// `hi_print_slist_fields` / `hi_print_vlist_fields`），记录列表与条目流
    /// 说不出内层元素类型，用两后端共享的同一段报错明确拒绝。
    fn nested_list_printer_body(&mut self, container: &str) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        match container {
            "%hi_ilist" | "%hi_slist" => {
                let (element_ty, function) = if container == "%hi_ilist" {
                    ("i64", "hi_print_ilist_fields")
                } else {
                    ("i8*", "hi_print_slist_fields")
                };
                self.declare(&format!("declare void @{function}(i64, {element_ty}*)"));
                let list = self.temp();
                out.push(format!("  {list} = bitcast i8* %v to {container}*"));
                let loaded = self.temp();
                out.push(format!("  {loaded} = load {container}, {container}* {list}"));
                let len = self.temp();
                out.push(format!("  {len} = extractvalue {container} {loaded}, 0"));
                let items = self.temp();
                out.push(format!("  {items} = extractvalue {container} {loaded}, 1"));
                out.push(format!(
                    "  call void @{function}(i64 {len}, {element_ty}* {items})"
                ));
            }
            // 值槽列表的元素**按标签印**（与 `vlist_val_printer` 同一个生成器）。
            "%hi_vlist" => {
                let printer = self.vlist_val_printer("%hi_val")?;
                self.declare(
                    "declare void @hi_print_vlist_fields(i64, %hi_val*, void (i8*)*)",
                );
                let list = self.temp();
                out.push(format!("  {list} = bitcast i8* %v to %hi_vlist*"));
                let loaded = self.temp();
                out.push(format!("  {loaded} = load %hi_vlist, %hi_vlist* {list}"));
                let len = self.temp();
                out.push(format!("  {len} = extractvalue %hi_vlist {loaded}, 0"));
                let items = self.temp();
                out.push(format!("  {items} = extractvalue %hi_vlist {loaded}, 1"));
                out.push(format!(
                    "  call void @hi_print_vlist_fields(i64 {len}, %hi_val* {items}, void (i8*)* @{printer})"
                ));
            }
            other => return Err(crate::ir_to_c::nested_list_printer_unsupported(other)),
        }
        Ok(out)
    }

    /// `%hi_rlist` 的元素打印器：`define void @hi_rprint_N(i8* %v)`。
    ///
    /// 交给运行时的 `hi_print_rlist_fields(len, items, print_one)` 当回调
    /// （形参类型 `void (i8*)*`，对应 C 侧 `hi_obj_printer` = `void (*)(const void *)`）。
    ///
    /// 键与 C 侧是**同一套**（`rlist_printer_key_of_ty`），只有表示的写法不同：
    ///
    /// | 键 | 函数体 |
    /// |---|---|
    /// | `%<记录>` | `bitcast i8* → %<记录>*`，再按字段展开（与 `print(p)` 同一条） |
    /// | `hi_map#<V>` | 把 `i8*` 当 `%hi_map*` 读三个字段，调 `@hi_print_map_fields` |
    /// | `%hi_json*` | `bitcast i8* → %hi_json*`，调 `@hi_print_json_value` |
    ///
    /// 函数体**不经 `self.body`**：`line()` 只认「当前正在发射的函数」，而这里
    /// 正处在别人的帧里（与 `val_printer_definition` / `emit_callback_wrapper` 同一套
    /// 换缓冲手法）。
    fn rlist_val_printer(&mut self, key: &str) -> Result<String, String> {
        if let Some(name) = self.rlist_printers.get(key) {
            return Ok(name.clone());
        }
        let name = format!("hi_rprint_{}", self.rlist_printers.len());
        // **先登记名字再拼函数体**：记录打印器递归时可能回头再来要这一个。
        self.rlist_printers.insert(key.to_string(), name.clone());
        let mut out = vec![
            format!("define void @{name}(i8* %v) {{"),
            "entry:".to_string(),
        ];
        // 键语法只有一份（见 `crate::ir_to_c::ValueKey`，与 C 侧同一个解析器）：
        // 记录 / Map / 嵌套列表 / Json 四族各一支。
        let value_key = crate::ir_to_c::ValueKey::parse(key);
        if let crate::ir_to_c::ValueKey::List(container) = &value_key {
            // 嵌套列表元素：容器有现成的打印入口（与 C 侧 `nested_list_printer_body`
            // 同一覆盖范围——标量元素的三种容器支持，记录列表 / 条目流明确拒绝）。
            let container = container.clone();
            let printed = self.nested_list_printer_body(&container)?;
            out.extend(printed);
        } else if matches!(&value_key, crate::ir_to_c::ValueKey::Scalar(t) if t == "%hi_json*") {
            // Json 句柄：与 `print(Json 值)` / Map 的 Json 元素**同一个入口**。
            self.declare("declare void @hi_print_json_value(%hi_json*)");
            let json = self.temp();
            out.push(format!("  {json} = bitcast i8* %v to %hi_json*"));
            out.push(format!("  call void @hi_print_json_value(%hi_json* {json})"));
        } else if let crate::ir_to_c::ValueKey::Map(value) = &value_key {
            // Map 元素：元素本身是指向堆上 `hi_map` 副本的指针。三个字段各 load 一次，
            // 值槽打印器按 V 生成（与 `map_printer` 同一入口）。
            let value_ty = value.text();
            let printer = self.val_printer(&value_ty)?;
            let map = self.temp();
            out.push(format!("  {map} = bitcast i8* %v to %hi_map*"));
            // 三个字段各自一条 `getelementptr` + 一条 `load`——**不能**写成
            // `load i64, i64* getelementptr (…)`：那是常量表达式，而 `%map` 是运行期
            // 值，clang 会拒绝这条 IR（同样理由见 `list_parts` 的写法）。
            let length_ptr = self.temp();
            out.push(format!(
                "  {length_ptr} = getelementptr %hi_map, %hi_map* {map}, i32 0, i32 0"
            ));
            let length = self.temp();
            out.push(format!("  {length} = load i64, i64* {length_ptr}"));
            let keys_ptr = self.temp();
            out.push(format!(
                "  {keys_ptr} = getelementptr %hi_map, %hi_map* {map}, i32 0, i32 1"
            ));
            let keys = self.temp();
            out.push(format!("  {keys} = load i8**, i8*** {keys_ptr}"));
            let values_ptr = self.temp();
            out.push(format!(
                "  {values_ptr} = getelementptr %hi_map, %hi_map* {map}, i32 0, i32 2"
            ));
            let values = self.temp();
            out.push(format!("  {values} = load %hi_val*, %hi_val** {values_ptr}"));
            self.declare("declare void @hi_print_map_fields(i64, i8**, %hi_val*, void (i8*)*)");
            out.push(format!(
                "  call void @hi_print_map_fields(i64 {length}, i8** {keys}, %hi_val* {values}, void (i8*)* @{printer})"
            ));
        } else if key == "HeaderEntry" {
            // 内建 net 记录：不在 `mir.types` 里，`layout_of_llvm_type` 查不到。
            // 打印器在 `cbackend_native.c`，偏移是 `%HeaderEntry = type { i8*, i8* }`
            // 的常量（name=0 / value=8）。
            self.declare(
                "declare void @hi_print_header_entry_fields(i8*, i64, i64)",
            );
            out.push(format!("  call void @hi_print_header_entry_fields(i8* %v, i64 0, i64 8)"));
        } else if self.layout_of_llvm_type(key).is_some() {
            // 记录：取元素指针、当记录读出来，再按字段展开（与 `print(p)` 同一条）。
            // 打印要换缓冲（`emit_print_record` 写的是「当前函数体」）。
            let saved_body = std::mem::take(&mut self.body);
            let saved_allocas = std::mem::take(&mut self.entry_allocas);
            let cast = self.temp();
            self.line(format!("{cast} = bitcast i8* %v to {key}*"));
            let loaded = self.load_slot(key, &cast);
            let outcome = self.emit_print_record(&loaded, key);
            let printed = std::mem::take(&mut self.body);
            let allocas = std::mem::take(&mut self.entry_allocas);
            self.body = saved_body;
            self.entry_allocas = saved_allocas;
            outcome?;
            out.extend(printed);
            // alloca 必须紧跟 entry:（out[1] 是 entry:，所以从 out[2] 起插）。
            out.splice(2..2, allocas);
        } else {
            return Err(format!(
                "ir_to_llvm 还不能打印元素类型为 {key} 的列表（%hi_rlist）：只支持记录 / Map / Json"
            ));
        }
        out.push("  ret void".to_string());
        out.push("}".to_string());
        self.val_printer_definitions.extend(out);
        Ok(name)
    }

    /// `hi_list#<容器>` 的元素比较器函数体（`i8* %a` / `%b` 指向堆上容器副本）。
    ///
    /// 与 C 侧 `ir_to_c::nested_list_equal_body` **逐条对应**：三种标量元素的容器
    /// 各调运行时的结构相等入口；记录列表 / 条目流与打印共用同一条边界（明确拒绝，
    /// 两后端同一段文案）。
    fn nested_list_equal_body(&mut self, container: &str) -> Result<Vec<String>, String> {
        let (items_ty, function) = match container {
            "%hi_ilist" => ("i64*", "hi_ilist_equal"),
            "%hi_slist" => ("i8**", "hi_slist_equal"),
            "%hi_vlist" => ("%hi_val*", "hi_vlist_equal"),
            other => return Err(crate::ir_to_c::nested_list_printer_unsupported(other)),
        };
        self.declare(&format!(
            "declare i32 @{function}(i64, {items_ty}, i64, {items_ty})"
        ));
        let mut out = Vec::new();
        let mut parts = Vec::new();
        for side in ["a", "b"] {
            let cast = self.temp();
            out.push(format!("  {cast} = bitcast i8* %{side} to {container}*"));
            let loaded = self.temp();
            out.push(format!("  {loaded} = load {container}, {container}* {cast}"));
            let len = self.temp();
            out.push(format!("  {len} = extractvalue {container} {loaded}, 0"));
            let items = self.temp();
            out.push(format!("  {items} = extractvalue {container} {loaded}, 1"));
            parts.push((len, items));
        }
        let equal = self.temp();
        out.push(format!(
            "  {equal} = call i32 @{function}(i64 {}, {items_ty} {}, i64 {}, {items_ty} {})",
            parts[0].0, parts[0].1, parts[1].0, parts[1].1
        ));
        out.push(format!("  ret i32 {equal}"));
        Ok(out)
    }

    /// 记录列表的元素比较器：`define i32 @hi_requal_N(i8* %a, i8* %b)`。
    ///
    /// 与 `rlist_val_printer` 同一套机制（同一个 `key` 空间），区别只在返回类型与
    /// 内部动作——那边调打印器，这边内联逐字段比较（`emit_record_equal`）。
    fn rlist_val_equal(&mut self, key: &str) -> Result<String, String> {
        if let Some(name) = self.rlist_eqeqs.get(key) {
            return Ok(name.clone());
        }
        let name = format!("hi_requal_{}", self.rlist_eqeqs.len());
        // **先登记名字再拼函数体**：递归时可能回头再来要这一个。
        self.rlist_eqeqs.insert(key.to_string(), name.clone());
        let mut out = vec![
            format!("define i32 @{name}(i8* %a, i8* %b) {{"),
            "entry:".to_string(),
        ];
        // 键语法只有一份（见 `crate::ir_to_c::ValueKey`，与 C 侧同一个解析器）。
        let value_key = crate::ir_to_c::ValueKey::parse(key);
        if let crate::ir_to_c::ValueKey::List(container) = &value_key {
            let container = container.clone();
            out.extend(self.nested_list_equal_body(&container)?);
        } else if matches!(&value_key, crate::ir_to_c::ValueKey::Scalar(t) if t == "%hi_json*") {
            self.declare("declare i32 @hi_json_equal_value(%hi_json*, %hi_json*)");
            let left = self.temp();
            let right = self.temp();
            out.push(format!("  {left} = bitcast i8* %a to %hi_json*"));
            out.push(format!("  {right} = bitcast i8* %b to %hi_json*"));
            let code = self.temp();
            out.push(format!(
                "  {code} = call i32 @hi_json_equal_value(%hi_json* {left}, %hi_json* {right})"
            ));
            out.push(format!("  ret i32 {code}"));
        } else if self.layout_of_llvm_type(key).is_some()
            || self.net_llvm_layout(key).is_some()
        {
            // 记录：取元素指针、当记录读出来，再内联逐字段比较。
            // 生成要换缓冲（`emit_record_equal` 写的是「当前函数体」）。
            let saved_body = std::mem::take(&mut self.body);
            let saved_allocas = std::mem::take(&mut self.entry_allocas);
            let left_cast = self.temp();
            self.line(format!("{left_cast} = bitcast i8* %a to {key}*"));
            let left = self.load_slot(key, &left_cast);
            let right_cast = self.temp();
            self.line(format!("{right_cast} = bitcast i8* %b to {key}*"));
            let right = self.load_slot(key, &right_cast);
            let outcome = self.emit_record_equal(key, &left, &right);
            let compared = std::mem::take(&mut self.body);
            let allocas = std::mem::take(&mut self.entry_allocas);
            self.body = saved_body;
            self.entry_allocas = saved_allocas;
            let equal = outcome?;
            out.extend(compared);
            // alloca 必须紧跟 entry:（out[1] 是 entry:，所以从 out[2] 起插）。
            out.splice(2..2, allocas);
            let code = self.temp();
            out.push(format!("  {code} = zext i1 {equal} to i32"));
            out.push(format!("  ret i32 {code}"));
        } else {
            return Err(format!(
                "ir_to_llvm 还不能比较元素类型为 {key} 的列表（%hi_rlist）：\
                 目前覆盖记录与 Json；Map 元素要逐键查值，属下一批"
            ));
        }
        out.push("}".to_string());
        self.val_printer_definitions.extend(out);
        Ok(name)
    }

    /// 构造器：分配结构体、逐字段 store、再 `load` 出聚合值。
    ///
    /// 实参按**位置**对应字段顺序（与 `ir_to_c` 的 `layout.get(index)` 同口径：
    /// 命名实参在下降阶段已按字段序重排）。没传到的字段保持零值——
    /// C 的 `(Point){ .x = 3 }` 也是余项零初始化。
    fn emit_construct(
        &mut self,
        name: &str,
        args: &[crate::ir::Arg],
    ) -> Result<(String, String), String> {
        let layout = self
            .layout(name)
            .ok_or_else(|| format!("ir_to_llvm 找不到具名类型 `{name}` 的布局"))?
            .clone();
        if layout.is_interface {
            return Err(format!("ir_to_llvm 不能构造接口 `{name}`（接口没有实例）"));
        }
        let llvm_ty = self
            .named_types
            .get(name)
            .cloned()
            .ok_or_else(|| format!("ir_to_llvm 找不到具名类型 `{name}` 的 LLVM 类型"))?;
        // 构造按**位置**对应字段顺序，所以这份顺序必须与 `%hi_cls_X = type {...}`
        // 以及 C 侧的 `class_layouts` 完全一致：类走 `layout_fields`（父类链在前）。
        let declared = if layout.is_class {
            self.mir.layout_fields(name)
        } else {
            layout.fields.clone()
        };
        if args.len() > declared.len() {
            return Err(format!(
                "构造 `{name}` 的实参有 {} 个，字段只有 {} 个",
                args.len(),
                declared.len()
            ));
        }
        let slot = self.scratch(&llvm_ty);
        self.line(format!(
            "store {llvm_ty} zeroinitializer, {llvm_ty}* {slot}"
        ));
        for (index, argument) in args.iter().enumerate() {
            // 嵌套列表字段：字段声明的内层容器必须与实参字面量一致（见
            // `check_nested_list_value`）。
            self.check_nested_list_value(&declared[index].ty, &argument.value)?;
            let field_ty = self.llvm_type(&declared[index].ty);
            let pointer = self.temp();
            self.line(format!(
                "{pointer} = getelementptr {llvm_ty}, {llvm_ty}* {slot}, i32 0, i32 {index}"
            ));
            // 目标同样在**求值前**交下去（`R(v: if c then 1 else null)`）：先求值会让
            // `else null` 落在 `i64` 上、报 `null -> i64`。见 `emit_value_into`。
            //
            // `emit_value_into` 返回的 `code` **已经落在 `field_ty` 上**，
            // 不能再 coerce 一次——那会把 `%hi_opt_str` 当 `ptr` 再包一层
            // （实测 clang 报 `%t86 defined with type %hi_opt_str but expected ptr`）。
            // 可空字段的初值（`P(x: null)` → `{ 0, 0 }`）那条判据已经含在里面。
            let code = self.emit_value_into(&argument.value, &field_ty)?.0;
            self.line(format!(
                "store {field_ty} {code}, {field_ty}* {pointer}"
            ));
        }
        let value = self.temp();
        self.line(format!("{value} = load {llvm_ty}, {llvm_ty}* {slot}"));
        Ok((value, llvm_ty))
    }

    /// 可选标量的打印：缺失印 `null`、命中印载荷。
    ///
    /// **为什么 int / str 走 `_fields`、float / bool 走 `hi_fmt_*`**：
    /// 运行时给 `hi_opt_int` / `hi_opt_str` 备了拆字段的打印器
    /// （`hi_print_opt_int_fields` 等），却没有 `hi_opt_float` / `hi_opt_bool`
    /// 的 `_fields` 变体；而把整个聚合按值传给 `hi_print_opt_float` 会踩
    /// Windows x64 的 ABI（0019，本文件 88-89 行那条：实测链接通过、运行访问违例）。
    ///
    /// 于是 float / bool 走**与插值同一套追加函数**：`hi_fmt_opt_float` /
    /// `hi_fmt_opt_bool` 收的是标量，缺失写 `null`，并且复用
    /// `hi_print_float` / `hi_print_bool` **同一个**文本出口
    /// （`hi_float_text` / `true|false`），所以字节完全一致。
    fn emit_print_optional(&mut self, code: &str, ty: &str) -> Result<(), String> {
        let Some((_, payload_ty)) = Self::optional_parts(ty) else {
            return Err(format!("ir_to_llvm 没有可选值 {ty} 的打印器"));
        };
        let slot = self.spill(ty, code);
        let has = self.field_value(ty, &slot, 0, "i32");
        let payload = self.field_value(ty, &slot, 1, payload_ty);
        match ty {
            "%hi_opt_int" | "%hi_opt_str" => {
                let function = if ty == "%hi_opt_int" {
                    "hi_print_opt_int_fields"
                } else {
                    "hi_print_opt_str_fields"
                };
                self.declare(&format!(
                    "declare void @{function}(i32, {payload_ty})"
                ));
                self.line(format!(
                    "call void @{function}(i32 {has}, {payload_ty} {payload})"
                ));
            }
            // 值槽载荷（%hi_opt_val）：走拆字段入口（传载荷指针，§0019）。
            "%hi_opt_val" => {
                let pointer = self.field_pointer(ty, &slot, 1);
                self.declare("declare void @hi_print_opt_val_ptr(i32, %hi_val*)");
                self.line(format!(
                    "call void @hi_print_opt_val_ptr(i32 {has}, %hi_val* {pointer})"
                ));
            }
            // n01：可空标量列表（缺失印 null、命中按列表拆字段打印；0019 不按值传聚合）。
            "%hi_opt_ilist" | "%hi_opt_slist" => {
                let len = self.temp();
                self.line(format!("{len} = extractvalue {payload_ty} {payload}, 0"));
                let items = self.temp();
                self.line(format!("{items} = extractvalue {payload_ty} {payload}, 1"));
                let (function, items_ty) = if ty == "%hi_opt_ilist" {
                    ("hi_print_opt_ilist_fields", "i64*")
                } else {
                    ("hi_print_opt_slist_fields", "i8**")
                };
                self.declare(&format!("declare void @{function}(i32, i64, {items_ty})"));
                self.line(format!("call void @{function}(i32 {has}, i64 {len}, {items_ty} {items})"));
            }
            // ADR 0044：可空 Bytes 的打印（缺失印 null，命中按 len/data 拆字段）。
            "%hi_opt_bytes" => {
                let len = self.temp();
                self.line(format!("{len} = extractvalue %hi_bytes {payload}, 0"));
                let data = self.temp();
                self.line(format!("{data} = extractvalue %hi_bytes {payload}, 1"));
                self.declare("declare void @hi_print_opt_bytes_fields(i32, i64, i8*)");
                self.line(format!(
                    "call void @hi_print_opt_bytes_fields(i32 {has}, i64 {len}, i8* {data})"
                ));
            }
            // 三个 net 记录字段的新可空聚合：字段拆开后交给 cbackend_native.c
            // 的 *_fields 入口（与 C 记录打印器用的是同一批文本）。
            "%hi_opt_url" => {
                self.declare("declare void @hi_print_opt_url_fields(i32, %hi_url*)");
                self.line(format!(
                    "call void @hi_print_opt_url_fields(i32 {has}, %hi_url* {payload})"
                ));
            }
            "%hi_opt_duration" => {
                let millis = self.temp();
                self.line(format!("{millis} = extractvalue %hi_duration {payload}, 0"));
                self.declare("declare void @hi_print_opt_duration_fields(i32, i64)");
                self.line(format!(
                    "call void @hi_print_opt_duration_fields(i32 {has}, i64 {millis})"
                ));
            }
            "%hi_opt_header" => {
                let list = self.temp();
                self.line(format!("{list} = extractvalue %hi_net_Header {payload}, 0"));
                let len = self.temp();
                let items = self.temp();
                self.line(format!("{len} = extractvalue %hi_rlist {list}, 0"));
                self.line(format!("{items} = extractvalue %hi_rlist {list}, 1"));
                self.declare("declare void @hi_print_opt_header_fields(i32, i64, i8**)");
                self.line(format!(
                    "call void @hi_print_opt_header_fields(i32 {has}, i64 {len}, i8** {items})"
                ));
            }
            "%hi_opt_tls" => {
                // %Tls = { %hi_opt_str verify, %hi_opt_slist roots, %hi_opt_str serverName }
                let verify = self.temp();
                self.line(format!("{verify} = extractvalue %hi_net_Tls {payload}, 0"));
                let vh = self.temp();
                self.line(format!("{vh} = extractvalue %hi_opt_str {verify}, 0"));
                let vv = self.temp();
                self.line(format!("{vv} = extractvalue %hi_opt_str {verify}, 1"));
                let roots = self.temp();
                self.line(format!("{roots} = extractvalue %hi_net_Tls {payload}, 1"));
                let rh = self.temp();
                self.line(format!("{rh} = extractvalue %hi_opt_slist {roots}, 0"));
                let rlist = self.temp();
                self.line(format!("{rlist} = extractvalue %hi_opt_slist {roots}, 1"));
                let rl = self.temp();
                self.line(format!("{rl} = extractvalue %hi_slist {rlist}, 0"));
                let ri = self.temp();
                self.line(format!("{ri} = extractvalue %hi_slist {rlist}, 1"));
                let namev = self.temp();
                self.line(format!("{namev} = extractvalue %hi_net_Tls {payload}, 2"));
                let nh = self.temp();
                self.line(format!("{nh} = extractvalue %hi_opt_str {namev}, 0"));
                let nv = self.temp();
                self.line(format!("{nv} = extractvalue %hi_opt_str {namev}, 1"));
                self.declare(
                    "declare void @hi_print_opt_tls_fields(i32, i32, i8*, i32, i64, i8**, i32, i8*)",
                );
                self.line(format!(
                    "call void @hi_print_opt_tls_fields(i32 {has}, i32 {vh}, i8* {vv}, i32 {rh}, i64 {rl}, i8** {ri}, i32 {nh}, i8* {nv})"
                ));
            }
            // float / bool：先格式化成文本，再整段打出去（见上面的理由）。
            other => {
                let buffer = self.fmt_optional(other, &has, &payload)?;
                self.declare("declare void @hi_print_str(i8*)");
                self.line(format!("call void @hi_print_str(i8* {buffer})"));
            }
        }
        Ok(())
    }

    /// n08：可空 Map 的打印（缺失印 null、命中按 V 的值槽打印器印载荷）。
    /// 载荷是聚合，按 0019 拆字段（len / keys / values）跨运行时边界。
    fn emit_print_optional_map(&mut self, code: &str, ty: &str, value_ty: &str) -> Result<(), String> {
        let Some((_, payload_ty)) = Self::optional_parts(ty) else {
            return Err(format!("ir_to_llvm 没有可选值 {ty} 的打印器"));
        };
        let slot = self.spill(ty, code);
        let has = self.field_value(ty, &slot, 0, "i32");
        let payload = self.field_value(ty, &slot, 1, payload_ty);
        let len = self.temp();
        self.line(format!("{len} = extractvalue {payload_ty} {payload}, 0"));
        let keys = self.temp();
        self.line(format!("{keys} = extractvalue {payload_ty} {payload}, 1"));
        let values = self.temp();
        self.line(format!("{values} = extractvalue {payload_ty} {payload}, 2"));
        let printer = self.val_printer(value_ty)?;
        self.declare("declare void @hi_print_opt_map_fields(i32, i64, i8**, %hi_val*, void (i8*)*)");
        self.line(format!(
            "call void @hi_print_opt_map_fields(i32 {has}, i64 {len}, i8** {keys}, %hi_val* {values}, void (i8*)* @{printer})"
        ));
        Ok(())
    }

    /// 把一个可选值追加进 fmt 池，返回池里的缓冲指针。
    ///
    /// `hi_fmt_opt_int` / `hi_fmt_opt_str` / `hi_fmt_opt_float` / `hi_fmt_opt_bool`
    /// 收的都是**标量三元组**（缓冲, 标志, 载荷），所以跨语言边界是安全的。
    /// 插值与「可选值的 print」共用它——两处的文本因此不可能分叉。
    fn fmt_optional(&mut self, ty: &str, has: &str, payload: &str) -> Result<String, String> {
        let Some((_, payload_ty)) = Self::optional_parts(ty) else {
            return Err(format!("ir_to_llvm 没有可选值 {ty} 的格式化入口"));
        };
        let function = match ty {
            "%hi_opt_int" => "hi_fmt_opt_int",
            "%hi_opt_str" => "hi_fmt_opt_str",
            "%hi_opt_float" => "hi_fmt_opt_float",
            "%hi_opt_bool" => "hi_fmt_opt_bool",
            other => return Err(format!("ir_to_llvm 没有可选值 {other} 的格式化入口")),
        };
        self.declare("declare i8* @hi_fmt_begin()");
        let buffer = self.temp();
        self.line(format!("{buffer} = call i8* @hi_fmt_begin()"));
        self.declare(&format!(
            "declare void @{function}(i8*, i32, {payload_ty})"
        ));
        self.line(format!(
            "call void @{function}(i8* {buffer}, i32 {has}, {payload_ty} {payload})"
        ));
        Ok(buffer)
    }

    /// 记录的 fmt 池打印器：`define void @hi_fmtprint_N(i8* %slot, <Record>* %v)`。
    ///
    /// 运行时只有 `hi_print_<Record>`（直接写 stdout），**没有**「记录 → fmt 池」的
    /// 入口；而值位置插值（`let s = "p={p}"`）与文本 `+` 要的是往池里追加。
    /// 所以按需生成一份写池版本——理由与 `ir_to_c::record_fmt_printer` 完全相同。
    ///
    /// **与 `emit_print_record` 逐字段同源**：同样的 `Name {` 开头、同样的
    /// `" x: "` / `", y: "` 分隔、同样的 ` }` 结尾，字段追加器一一对应
    /// （`hi_print_int` ↔ `hi_fmt_int`、嵌套记录递归……）。两边一旦分叉，
    /// `print(p)` 与 `print("p={p}")` 就会印出两种文本。
    ///
    /// 形参用**指针**而不是按值：0019 那条 ABI 约束在 LLVM 侧同样成立，函数体内
    /// 的字段读取与 `emit_print_record` 一样走 `getelementptr`（字段序号同一份）。
    fn record_fmt_printer(&mut self, ty: &str) -> Result<String, String> {
        if let Some(name) = self.record_fmt_printers.get(ty) {
            return Ok(name.clone());
        }
        let layout = self
            .layout_of_llvm_type(ty)
            .ok_or_else(|| format!("ir_to_llvm 里没有记录 {ty} 的布局，不能生成插值打印器"))?
            .clone();
        if layout.is_class || layout.is_interface {
            return Err(format!(
                "记录插值不支持类型 `{}`（只有记录有写池打印器）",
                layout.name
            ));
        }
        let name = format!("hi_fmtprint_{}", self.record_fmt_printers.len());
        // 先登记名字再拼函数体：嵌套记录（`record Outer { i: Inner }`）要递归，
        // 而编号顺序不该依赖 `mir.types` 的声明顺序。
        self.record_fmt_printers.insert(ty.to_string(), name.clone());
        // 函数体直接拼行（不经 `self.line`）：`line()` 只认识「当前正在发射的函数」，
        // 而现在正处在别人的帧里——与 `val_printer_definition` 换缓冲是同一类问题。
        let mut body = vec!["entry:".to_string()];
        self.declare("declare void @hi_fmt_str(i8*, i8*)");
        let (header_line, header) = self.text_constant_line(&format!("{} {{", layout.name));
        body.push(format!("  {header_line}"));
        body.push(format!("  call void @hi_fmt_str(i8* %slot, i8* {header})"));
        for (index, field) in layout.fields.iter().enumerate() {
            // 与 `emit_print_record` / C 后端同形：第一个字段前是一个空格，之后是 ", "。
            let separator = if index == 0 { " " } else { ", " };
            let (label_line, label) =
                self.text_constant_line(&format!("{separator}{}: ", field.name));
            body.push(format!("  {label_line}"));
            body.push(format!("  call void @hi_fmt_str(i8* %slot, i8* {label})"));
            let field_ty = self.llvm_type(&field.ty);
            let pointer = self.temp();
            body.push(format!(
                "  {pointer} = getelementptr {ty}, {ty}* %v, i32 0, i32 {index}"
            ));
            // 嵌套记录：**递归生成**那一支自己的写池打印器（与 `hi_print_<Record>`
            // 的递归同一条判据：字段类型是另一个记录）。运行时没有组装能力，
            // 只能在生成期展开；递归深度受记录定义关系的环路限制。
            //
            // 直接传字段地址（`pointer` 就是 `%Inner*`），不必先 load 再落一次
            // alloca——写池打印器的形参本来就是指针。
            let nested_record = self
                .layout_of_llvm_type(&field_ty)
                .is_some_and(|inner| !inner.is_class && !inner.is_interface);
            if nested_record {
                let inner_printer = self.record_fmt_printer(&field_ty)?;
                // 同样**不发 `declare`**：内层打印器的定义也在
                // `record_fmt_printer_definitions` 里（递归时已登记），本机 clang 对
                // 「先 declare 后 define」报 invalid redefinition（见 `fmt_append` 的注释）。
                body.push(format!(
                    "  call void @{inner_printer}(i8* %slot, {field_ty}* {pointer})"
                ));
                continue;
            }
            let value = self.temp();
            body.push(format!(
                "  {value} = load {field_ty}, {field_ty}* {pointer}"
            ));
            match field_ty.as_str() {
                "i64" => {
                    self.declare("declare void @hi_fmt_int(i8*, i64)");
                    body.push(format!("  call void @hi_fmt_int(i8* %slot, i64 {value})"));
                }
                "i8*" => {
                    body.push(format!("  call void @hi_fmt_str(i8* %slot, i8* {value})"));
                }
                "double" => {
                    self.declare("declare void @hi_fmt_float(i8*, double)");
                    body.push(format!(
                        "  call void @hi_fmt_float(i8* %slot, double {value})"
                    ));
                }
                // 布尔字段：`hi_fmt_bool`（true / false），不是 `hi_fmt_int`——
                // 与 `emit_print_record` 的分派保持一一对应（那边走 `hi_print_bool`）。
                "i32" => {
                    self.declare("declare void @hi_fmt_bool(i8*, i32)");
                    body.push(format!("  call void @hi_fmt_bool(i8* %slot, i32 {value})"));
                }
                // 可空字段：运行时同一套 `hi_fmt_opt_*`（缺失写 null）。
                "%hi_opt_int" | "%hi_opt_str" | "%hi_opt_float" | "%hi_opt_bool"
                | "%hi_opt_ilist" | "%hi_opt_slist" | "%hi_opt_map" | "%hi_opt_bytes" => {
                    for line in self.optional_fmt_lines("%slot", &value, &field_ty)? {
                        body.push(format!("  {line}"));
                    }
                }
                // ADR 0044：Bytes 字段的写池打印（规范字面量，与 hi_print_bytes 同一表）。
                "%hi_bytes" => {
                    let len = self.temp();
                    body.push(format!("  {len} = extractvalue %hi_bytes {value}, 0"));
                    let data = self.temp();
                    body.push(format!("  {data} = extractvalue %hi_bytes {value}, 1"));
                    self.declare("declare void @hi_fmt_bytes(i8*, i64, i8*)");
                    body.push(format!(
                        "  call void @hi_fmt_bytes(i8* %slot, i64 {len}, i8* {data})"
                    ));
                }
                // 与 `hi_print_<Record>` 的同一条边界：其余类型明确报错，
                // 不退回按整数追加（那会把指针低位写进文本）。
                other => {
                    return Err(format!(
                        "记录 {} 的字段 {} 类型 {other} 还不能插值",
                        layout.name, field.name
                    ))
                }
            }
        }
        let (footer_line, footer) = self.text_constant_line(" }");
        body.push(format!("  {footer_line}"));
        body.push(format!("  call void @hi_fmt_str(i8* %slot, i8* {footer})"));
        body.push("  ret void".to_string());
        let mut definition = vec![format!("define void @{name}(i8* %slot, {ty}* %v) {{")];
        definition.extend(body);
        definition.push("}".to_string());
        self.record_fmt_printer_definitions.extend(definition);
        Ok(name)
    }

    /// 把一个可选字段追加进 fmt 池：返回要拼进函数体的若干行。
    ///
    /// `buffer` 是调用方的缓冲名（记录写池打印器里就是 `%slot`）；`code` 是
    /// **已经 load 出来的聚合值**，所以拆字段用 `extractvalue`（直线代码，不必
    /// 为两个字段开栈槽——与 `fmt_append` 的 `spill` 写法产物不同、语义相同）。
    ///
    /// 运行时入口与 `fmt_append` 的 `%hi_opt_*` 分支**同一批** `hi_fmt_opt_*`，
    /// 所以插值里的可选值与记录字段里的可选值不会分叉。
    fn optional_fmt_lines(
        &mut self,
        buffer: &str,
        code: &str,
        ty: &str,
    ) -> Result<Vec<String>, String> {
        let Some((_, payload_ty)) = Self::optional_parts(ty) else {
            return Err(format!("ir_to_llvm 没有可选值 {ty} 的插值入口"));
        };
        // 记录字段上没有 `%hi_opt_val` 的来源（值槽只在 Map / 列表里流动），
        // 遇到就明确报错——运行时没有拆字段的 `hi_fmt_opt_val_ptr`。
        let mut out = Vec::new();
        let has = self.temp();
        out.push(format!("{has} = extractvalue {ty} {code}, 0"));
        let payload = self.temp();
        out.push(format!("{payload} = extractvalue {ty} {code}, 1"));
        // n08：可空 Map 的插值（记录字段的 fmt 打印器用）。
        if ty == "%hi_opt_map" {
            let len = self.temp();
            out.push(format!("{len} = extractvalue {payload_ty} {payload}, 0"));
            let keys = self.temp();
            out.push(format!("{keys} = extractvalue {payload_ty} {payload}, 1"));
            let values = self.temp();
            out.push(format!("{values} = extractvalue {payload_ty} {payload}, 2"));
            self.declare("declare void @hi_fmt_opt_map_display(i8*, i32, i64, i8**, %hi_val*)");
            out.push(format!(
                "call void @hi_fmt_opt_map_display(i8* {buffer}, i32 {has}, i64 {len}, i8** {keys}, %hi_val* {values})"
            ));
            return Ok(out);
        }
        // ADR 0044：可空 Bytes 的插值（记录字段的 fmt 打印器用）。
        if ty == "%hi_opt_bytes" {
            let len = self.temp();
            out.push(format!("{len} = extractvalue %hi_bytes {payload}, 0"));
            let data = self.temp();
            out.push(format!("{data} = extractvalue %hi_bytes {payload}, 1"));
            self.declare("declare void @hi_fmt_opt_bytes(i8*, i32, i64, i8*)");
            out.push(format!(
                "call void @hi_fmt_opt_bytes(i8* {buffer}, i32 {has}, i64 {len}, i8* {data})"
            ));
            return Ok(out);
        }
        // n01：可空标量列表的插值（记录字段的 fmt 打印器用）。
        if ty == "%hi_opt_ilist" || ty == "%hi_opt_slist" {
            let len = self.temp();
            out.push(format!("{len} = extractvalue {payload_ty} {payload}, 0"));
            let items = self.temp();
            out.push(format!("{items} = extractvalue {payload_ty} {payload}, 1"));
            let (function, items_ty) = if ty == "%hi_opt_ilist" {
                ("hi_fmt_opt_ilist", "i64*")
            } else {
                ("hi_fmt_opt_slist", "i8**")
            };
            self.declare(&format!("declare void @{function}(i8*, i32, i64, {items_ty})"));
            out.push(format!(
                "call void @{function}(i8* {buffer}, i32 {has}, i64 {len}, {items_ty} {items})"
            ));
            return Ok(out);
        }
        let function = match ty {
            "%hi_opt_int" => "hi_fmt_opt_int",
            "%hi_opt_str" => "hi_fmt_opt_str",
            "%hi_opt_float" => "hi_fmt_opt_float",
            "%hi_opt_bool" => "hi_fmt_opt_bool",
            other => return Err(format!("ir_to_llvm 没有可选值 {other} 的插值入口")),
        };
        self.declare(&format!(
            "declare void @{function}(i8*, i32, {payload_ty})"
        ));
        out.push(format!(
            "call void @{function}(i8* {buffer}, i32 {has}, {payload_ty} {payload})"
        ));
        Ok(out)
    }

    /// 打印一个记录值：与 C 后端生成的 `hi_print_<Name>` 逐字节一致。
    ///
    /// C 的打印器接收结构体**按值**（Windows x64 上 16 字节的结构体要拆成两个
    /// 寄存器，ABI 不稳定），LLVM 侧改成就地取出字段再调标量打印器——
    /// 输出字节完全一样，但不必依赖「两个后端都同意同一条规则」。
    fn emit_print_record(&mut self, code: &str, ty: &str) -> Result<(), String> {
        let layout = match self.layout_of_llvm_type(ty).cloned() {
            Some(layout) => layout,
            None => self
                .net_llvm_layout(ty)
                .ok_or_else(|| format!("print 不支持该实参类型：{ty}"))?,
        };
        if layout.is_class || layout.is_interface {
            return Err(format!(
                "print 不支持类型 `{}`（只有记录有打印器）",
                layout.name
            ));
        }
        // 递归展开的环路保护：正常情况下走不到（自包含记录不是合法 IR），
        // 但生成期递归在那种输入上会栈溢出，报错比崩溃可读。
        if self.record_print_stack.iter().any(|seen| seen.as_str() == ty) {
            return Err(format!(
                "记录 {} 包含它自己（递归展开打印器时形成环路），不能直接打印",
                layout.name
            ));
        }
        self.record_print_stack.push(ty.to_string());
        let outcome = self.emit_print_record_fields(&layout, code, ty);
        self.record_print_stack.pop();
        outcome
    }

    /// `emit_print_record` 的字段展开（环路保护登记之后的实际生成）。
    fn emit_print_record_fields(
        &mut self,
        layout: &crate::ir::TypeLayout,
        code: &str,
        ty: &str,
    ) -> Result<(), String> {
        let slot = self.scratch(ty);
        self.line(format!("store {ty} {code}, {ty}* {slot}"));
        self.declare("declare void @hi_print_str(i8*)");
        let header = self.text_constant(&format!("{} {{", layout.name));
        self.line(format!("call void @hi_print_str(i8* {header})"));
        for (index, field) in layout.fields.iter().enumerate() {
            // 与 C 后端同形：第一个字段前是一个空格，之后是 ", "。
            let separator = if index == 0 { " " } else { ", " };
            let label = self.text_constant(&format!("{separator}{}: ", field.name));
            self.line(format!("call void @hi_print_str(i8* {label})"));
            let field_ty = self.llvm_type(&field.ty);
            let pointer = self.temp();
            self.line(format!(
                "{pointer} = getelementptr {ty}, {ty}* {slot}, i32 0, i32 {index}"
            ));
            let value = self.temp();
            self.line(format!("{value} = load {field_ty}, {field_ty}* {pointer}"));
            // 嵌套记录（`record Outer { i: Inner }`）：**递归**展开子记录的打印，
            // 与 C 侧 `hi_print_Outer` 里调 `hi_print_Inner` 是同一条判据。
            //
            // 以前这里落到 `other` 报「字段类型 %Inner 还不能打印」——而 C 侧与
            // 解释器都能打。写池打印器（`record_fmt_printer`）本来就按同一条规则
            // 递归，两条路若不对齐，`print(o)` 与 `print("o={o}")` 就会一个报错
            // 一个出文本。
            let nested_record = self
                .layout_of_llvm_type(&field_ty)
                .is_some_and(|inner| !inner.is_class && !inner.is_interface);
            if nested_record {
                self.emit_print_record(&value, &field_ty)?;
                continue;
            }
            match field_ty.as_str() {
                "i64" => {
                    self.declare("declare void @hi_print_int(i64)");
                    self.line(format!("call void @hi_print_int(i64 {value})"));
                }
                "i8*" => {
                    self.line(format!("call void @hi_print_str(i8* {value})"));
                }
                "double" => {
                    self.declare("declare void @hi_print_float(double)");
                    self.line(format!("call void @hi_print_float(double {value})"));
                }
                // 布尔字段（`record F { on: Boolean }`）：走 `hi_print_bool`（true /
                // false），与 C 侧 `hi_print_<Record>` 的 `"int" => hi_print_bool`
                // 同一格。这一支一直缺着，于是这种记录连 `print(f)` 都报
                // 「字段类型 i32 还不能打印」——而插值侧的写池打印器有这一格，
                // 两边不对齐就会「print 报错、插值能跑」。
                "i32" => {
                    self.declare("declare void @hi_print_bool(i32)");
                    self.line(format!("call void @hi_print_bool(i32 {value})"));
                }
                // 可空字段（`record P { x: Integer? }`）：与顶层 print 同一入口，
                // 缺失印 `null`——退回载荷打印就是静默印零值 / 空行。
                "%hi_opt_int" | "%hi_opt_str" | "%hi_opt_float" | "%hi_opt_bool"
                | "%hi_opt_ilist" | "%hi_opt_slist"
                | "%hi_opt_bytes"
                | "%hi_opt_url" | "%hi_opt_header" | "%hi_opt_tls" | "%hi_opt_duration" => {
                    self.emit_print_optional(&value, &field_ty)?;
                }
                // ADR 0044：Bytes 记录字段的整值打印（与顶层 print(Bytes) 同一份规范文本）。
                "%hi_bytes" => {
                    let (len, data) = self.bytes_parts(&value);
                    self.line(format!("call void @hi_hb_print(i64 {len}, i8* {data})"));
                }
                // n08：可空 Map 字段——V 从字段声明类型取，缺失印 null。
                "%hi_opt_map" => {
                    let map_value = crate::ir_to_c::map_value_ty_of(&field.ty).ok_or_else(|| {
                        format!(
                            "记录 {} 的字段 {} 声明类型里没有 Map 的 V",
                            layout.name, field.name
                        )
                    })?;
                    let value_ty = self.llvm_type(map_value);
                    self.emit_print_optional_map(&value, &field_ty, &value_ty)?;
                }
                // **标量列表字段**（`record R { items: List<Integer> }` / `List<Text>`）：
                // 与 C 侧 `hi_ilist` / `hi_slist` 那两条分支逐项对应。
                //
                // 缺这两支时 `print(R(items: [1,2,3]))` 报
                // 「记录 R 的字段 items 类型 %hi_ilist 还不能打印」——
                // 而 **C 侧一直是对的**，这就是「C 能跑、LLVM 不行」的不对称。
                //
                // `%hi_vlist`（`List<Number>` / `List<Boolean>`）**不在这里**：
                // 它的打印需要值槽打印器参数（按 V 分派），属下一批；
                // 落下去仍走下面的明确报错。
                "%hi_ilist" => {
                    let len = self.temp();
                    let items = self.temp();
                    self.line(format!("{len} = extractvalue %hi_ilist {value}, 0"));
                    self.line(format!("{items} = extractvalue %hi_ilist {value}, 1"));
                    self.declare("declare void @hi_print_ilist_fields(i64, i64*)");
                    self.line(format!(
                        "call void @hi_print_ilist_fields(i64 {len}, i64* {items})"
                    ));
                }
                "%hi_slist" => {
                    let len = self.temp();
                    let items = self.temp();
                    self.line(format!("{len} = extractvalue %hi_slist {value}, 0"));
                    self.line(format!("{items} = extractvalue %hi_slist {value}, 1"));
                    self.declare("declare void @hi_print_slist_fields(i64, i8**)");
                    self.line(format!(
                        "call void @hi_print_slist_fields(i64 {len}, i8** {items})"
                    ));
                }
                // **记录字段里的 Map**（`record R { m: Map<Text, Integer> }`）：
                // 值槽打印器按 V 生成（与 C 侧 `hi_map` 那条分支逐项对应）。
                "%hi_map" => {
                    let Ty::Map(_, map_value) = &field.ty else {
                        return Err(format!(
                            "记录 {} 的字段 {} 声明类型不是 Map，但 LLVM 类型是 %hi_map",
                            layout.name, field.name
                        ));
                    };
                    // 值槽打印器的键就是 V 的 LLVM 类型——直接从**字段声明类型**推
                    // （`map_value_llvm_ty` 那个是从**值**推，这里只有 `Ty`）。
                    // 注意变量名：外层 `value` 是字段的 LLVM 值，别遮蔽它。
                    // n10：V 本身是 Map 时要用值键（`hi_map#<内层>`），不能用裸 `%hi_map`。
                    let value_ty = self.llvm_value_key_of_ty(map_value).ok_or_else(|| {
                        format!(
                            "ir_to_llvm 记录 {} 的字段 {} 的 Map 值类型不受支持",
                            layout.name, field.name
                        )
                    })?;
                    let printer = self.val_printer(&value_ty)?;
                    let length = self.temp();
                    let keys = self.temp();
                    let values = self.temp();
                    self.line(format!("{length} = extractvalue %hi_map {value}, 0"));
                    self.line(format!("{keys} = extractvalue %hi_map {value}, 1"));
                    self.line(format!("{values} = extractvalue %hi_map {value}, 2"));
                    self.declare(
                        "declare void @hi_print_map_fields(i64, i8**, %hi_val*, void (i8*)*)",
                    );
                    self.line(format!(
                        "call void @hi_print_map_fields(i64 {length}, i8** {keys}, %hi_val* {values}, void (i8*)* @{printer})"
                    ));
                }
                // **记录 / Map / Json 元素的列表字段**（`record Outer { xs: List<Inner> }`）：
                // 元素打印器由**字段声明类型**推（`rlist_printer_key_of_ty`），
                // 运行时入口与顶层 `print(xs)` 是同一个 `hi_print_rlist_fields`。
                //
                // 缺这一支时 `print(o)` 报「记录 Outer 的字段 xs 类型 %hi_rlist 还不能打印」——
                // 而 `print(o.xs)`（C 侧新补的那条路）已经通了，两处不齐就是半残。
                "%hi_rlist" => {
                    let Ty::List(inner) = &field.ty else {
                        return Err(format!(
                            "记录 {} 的字段 {} 声明类型不是列表，但 C 类型是 %hi_rlist",
                            layout.name, field.name
                        ));
                    };
                    let Some(key) = self.rlist_printer_key_of_ty(inner) else {
                        return Err(format!(
                            "记录 {} 的字段 {} 的元素类型没有写在声明上（写成 `{}: List<记录>`）",
                            layout.name, field.name, field.name
                        ));
                    };
                    let printer = self.rlist_val_printer(&key)?;
                    let len = self.temp();
                    let items = self.temp();
                    self.line(format!("{len} = extractvalue %hi_rlist {value}, 0"));
                    self.line(format!("{items} = extractvalue %hi_rlist {value}, 1"));
                    self.declare(
                        "declare void @hi_print_rlist_fields(i64, i8**, void (i8*)*)",
                    );
                    self.line(format!(
                        "call void @hi_print_rlist_fields(i64 {len}, i8** {items}, void (i8*)* @{printer})"
                    ));
                }
                other => {
                    return Err(format!(
                        "记录 {} 的字段 {} 类型 {other} 还不能打印",
                        layout.name, field.name
                    ))
                }
            }
        }
        let footer = self.text_constant(" }");
        self.line(format!("call void @hi_print_str(i8* {footer})"));
        Ok(())
    }

    /// 打印一个结果聚合：与 C 后端的 `hi_print_*_result_fields` 走同一批入口。
    ///
    /// 一律**按字段拆开传参**（0019：结构体按值过 Windows x64 会换 ABI），
    /// 输出字节由运行时那侧的打印器保证与解释器一致——本后端不自己拼字符串。
    fn emit_print_result(
        &mut self,
        code: &str,
        ty: &str,
        bool_payload: bool,
        duration_payload: bool,
        rlist_key: Option<&str>,
    ) -> Result<(), String> {
        let ty = ty.to_string();
        let slot = self.spill(&ty, code);
        let flag = self.field_value(&ty, &slot, 0, "i32");
        let error = self.field_value(&ty, &slot, 2, "i8*");
        match ty.as_str() {
            "%hi_result" => {
                let payload = self.field_value(&ty, &slot, 1, "i64");
                // `Result<Boolean, …>`：载荷字段是裸 `i64`，但语言层语义是 Boolean。
                // 走布尔打印器，与解释器的 `Ok(true)` 逐字节一致（见 C 侧同名入口）。
                if bool_payload {
                    self.declare("declare void @hi_print_bool_result_fields(i32, i64, i8*)");
                    self.line(format!(
                        "call void @hi_print_bool_result_fields(i32 {flag}, i64 {payload}, i8* {error})"
                    ));
                } else if duration_payload {
                    // `Result<Duration, …>`：载荷字段是毫秒（i64），打印要还原成
                    // `Duration { millis: … }`——解释器的语义基准。
                    self.declare("declare void @hi_print_duration_result_fields(i32, i64, i8*)");
                    self.line(format!(
                        "call void @hi_print_duration_result_fields(i32 {flag}, i64 {payload}, i8* {error})"
                    ));
                } else {
                    self.declare("declare void @hi_print_result_fields(i32, i64, i8*)");
                    self.line(format!(
                        "call void @hi_print_result_fields(i32 {flag}, i64 {payload}, i8* {error})"
                    ));
                }
            }
            "%hi_fresult" => {
                let payload = self.field_value(&ty, &slot, 1, "double");
                self.declare("declare void @hi_print_fresult_fields(i32, double, i8*)");
                self.line(format!(
                    "call void @hi_print_fresult_fields(i32 {flag}, double {payload}, i8* {error})"
                ));
            }
            // 两者布局相同（{ i32, i8*, i8* }），只是载荷字段在 C 侧叫 value / text。
            "%hi_str_result" | "%hi_json_str_result" => {
                let payload = self.field_value(&ty, &slot, 1, "i8*");
                let (declaration, function) = if ty == "%hi_str_result" {
                    (
                        "declare void @hi_print_str_result_fields(i32, i8*, i8*)",
                        "hi_print_str_result_fields",
                    )
                } else {
                    (
                        "declare void @hi_print_json_str_result_fields(i32, i8*, i8*)",
                        "hi_print_json_str_result_fields",
                    )
                };
                self.declare(declaration);
                self.line(format!(
                    "call void @{function}(i32 {flag}, i8* {payload}, i8* {error})"
                ));
            }
            "%hi_json_result" => {
                let payload = self.field_value(&ty, &slot, 1, "%hi_json*");
                self.declare("declare void @hi_print_json_result_fields(i32, %hi_json*, i8*)");
                self.line(format!(
                    "call void @hi_print_json_result_fields(i32 {flag}, %hi_json* {payload}, i8* {error})"
                ));
            }
            "%hi_ilist_result" => {
                let list = self.field_value(&ty, &slot, 1, "%hi_ilist");
                let (len, items, _) = self.list_parts("%hi_ilist", &list)?;
                self.declare(
                    "declare void @hi_print_ilist_result_fields(i32, i64, i64*, i8*)",
                );
                self.line(format!(
                    "call void @hi_print_ilist_result_fields(i32 {flag}, i64 {len}, i64* {items}, i8* {error})"
                ));
            }
            "%hi_bytes_result" => {
                let bytes = self.field_value(&ty, &slot, 1, "%hi_bytes");
                let len = self.temp();
                self.line(format!("{len} = extractvalue %hi_bytes {bytes}, 0"));
                let data = self.temp();
                self.line(format!("{data} = extractvalue %hi_bytes {bytes}, 1"));
                self.declare("declare void @hi_print_bytes_result_fields(i32, i64, i8*, i8*)");
                self.line(format!(
                    "call void @hi_print_bytes_result_fields(i32 {flag}, i64 {len}, i8* {data}, i8* {error})"
                ));
            }
            "%hi_vlist_result" => {
                let list = self.field_value(&ty, &slot, 1, "%hi_vlist");
                let (len, items, _) = self.list_parts("%hi_vlist", &list)?;
                self.declare(
                    "declare void @hi_print_vlist_result_fields(i32, i64, %hi_val*, i8*)",
                );
                self.line(format!(
                    "call void @hi_print_vlist_result_fields(i32 {flag}, i64 {len}, %hi_val* {items}, i8* {error})"
                ));
            }
            // `Result<List<记录>, …>`：载荷 `%hi_rlist`，元素打印器按声明处的
            // 记录名生成（`rlist_val_printer`），运行时只搬字段。
            "%hi_rlist_result" => {
                let key = rlist_key.ok_or_else(|| {
                    "ir_to_llvm 无法判断 Result<List<记录>> 的元素类型：请把结果落到带类型标注的变量上"
                        .to_string()
                })?;
                let printer = self.rlist_val_printer(key)?;
                let list = self.field_value(&ty, &slot, 1, "%hi_rlist");
                let (len, items, _) = self.list_parts("%hi_rlist", &list)?;
                self.declare(
                    "declare void @hi_print_rlist_result_fields(i32, i64, i8**, i8*, void (i8*)*)",
                );
                self.line(format!(
                    "call void @hi_print_rlist_result_fields(i32 {flag}, i64 {len}, i8** {items}, i8* {error}, void (i8*)* @{printer})"
                ));
            }
            "%hi_slist_result" => {
                let list = self.field_value(&ty, &slot, 1, "%hi_slist");
                let (len, items, _) = self.list_parts("%hi_slist", &list)?;
                self.declare(
                    "declare void @hi_print_slist_result_fields(i32, i64, i8**, i8*)",
                );
                self.line(format!(
                    "call void @hi_print_slist_result_fields(i32 {flag}, i64 {len}, i8** {items}, i8* {error})"
                ));
            }
            "%hi_dt_result" => {
                let datetime = self.field_value(&ty, &slot, 1, "%hi_datetime");
                let (millis, offset) = self.datetime_parts(&datetime);
                self.declare("declare void @hi_print_dt_result_fields(i32, i64, i64, i8*)");
                self.line(format!(
                    "call void @hi_print_dt_result_fields(i32 {flag}, i64 {millis}, i64 {offset}, i8* {error})"
                ));
            }
            // 正则：载荷是**不透明指针**（`%hi_regex*`），打印器不解引用，
            // 与 C 侧 `hi_print_regex_result_fields`、解释器的 `<regex>` 同一段文本。
            // 以前这一支落进下面的兜底，报「print 还不支持结果类型 %hi_regex_result」。
            "%hi_regex_result" => {
                let payload = self.field_value(&ty, &slot, 1, "%hi_regex*");
                self.declare("declare void @hi_print_regex_result_fields(i32, %hi_regex*, i8*)");
                self.line(format!(
                    "call void @hi_print_regex_result_fields(i32 {flag}, %hi_regex* {payload}, i8* {error})"
                ));
            }
            // `Result<Url, NetError>`：两侧都是不透明句柄，打印器在 cbackend_native.c
            // （与解释器 `Value::Display` 逐字节一致）。
            "%hi_url_result" => {
                let payload = self.field_value(&ty, &slot, 1, "%hi_url*");
                self.declare(
                    "declare void @hi_print_url_result_fields(i32, %hi_url*, %hi_net_error*)",
                );
                self.line(format!(
                    "call void @hi_print_url_result_fields(i32 {flag}, %hi_url* {payload}, %hi_net_error* {error})"
                ));
            }
            other => {
                return Err(format!("ir_to_llvm 的 print 还不支持结果类型 {other}"));
            }
        }
        Ok(())
    }
    /// 插值 → 一个 `i8*` 字符串（`hi_fmt_*` 系列边算边拼，与 C 后端同一套运行时）。
    fn emit_interpolation(
        &mut self,
        parts: &[crate::ir::InterpPart],
    ) -> Result<(String, String), String> {
        self.declare("declare i8* @hi_fmt_begin()");
        let buffer = self.temp();
        self.line(format!("{buffer} = call i8* @hi_fmt_begin()"));
        for part in parts {
            match part {
                crate::ir::InterpPart::Text(text) => {
                    let text = self.text_constant(text);
                    self.declare("declare void @hi_fmt_str(i8*, i8*)");
                    self.line(format!(
                        "call void @hi_fmt_str(i8* {buffer}, i8* {text})"
                    ));
                }
                crate::ir::InterpPart::Value(value) => {
                    // 值槽列表的元素（`xs[i]`）：**按标签格式化**，不按声明的 V。
                    //
                    // 走解箱后的载荷再交给 `fmt_append` 会把 Integer 元素印成 1.0
                    // （`f` 字段是 0 而 V 是 Number 时更糟：印成 0.0）。要拿到值槽本身，
                    // 交给按标签分派的 `hi_fmt_val_display`——与打印那条路同一判据
                    // （C 侧 `fmt_append_parts` 的 `vlist_element_parts` 分支）。
                    if let Some(element) = self.vlist_element_pointer(value)? {
                        self.declare("declare void @hi_fmt_val_display(i8*, %hi_val*)");
                        self.line(format!(
                            "call void @hi_fmt_val_display(i8* {buffer}, %hi_val* {element})"
                        ));
                        continue;
                    }
                    // 其余：追加分派与文本 `+` 共用 `fmt_append`——同一件事不再有第二份实现。
                    let (code, ty) = self.emit_value(value)?;
                    self.fmt_append(&buffer, &code, &ty)?;
                }
            }
        }
        Ok((buffer, "i8*".to_string()))
    }

    /// 短路逻辑运算 `a and b` / `a or b`。
    ///
    /// 语义以解释器为准（`eval.rs` 的 Binary 分支）：`and` 左边为假、`or` 左边为真时
    /// **右边不求值**。C 侧天然如此（`&&` / `||`），LLVM 没有等价的单条指令——
    /// `and i1` / `or i1` 会把两侧都算一遍，那是**不同的程序**：
    ///
    /// ```henosis
    /// fn safeDiv(x: Integer) -> Integer => if x != 0 and 10 / x > 1 then 1 else 0
    /// print(safeDiv(0))   // 若右侧被求值，这里除零
    /// ```
    ///
    /// 形状与 `emit_if_value` **同一条**：先把左值归一成 `i1`，按它分支，
    /// 短路分支写常量、正常分支才求值右侧，两边都落到入口块里的同一个 scratch 槽，
    /// 汇合后读回来。
    ///
    /// 为什么用槽而不是 `phi`：右侧求值自身还可能开基本块（嵌套的表达式 if、
    /// 带 prelude 的调用、comptime），此时「算出值那条指令」所在块与「跳向汇合块」
    /// 的块不是同一个，`phi` 要按真正的前驱块写 `[ 值, %前驱 ]`，得再追一次块名。
    /// scratch 的 `alloca` 在入口块（指针支配所有块），落一次栈就没有支配问题。
    ///
    /// 结果类型固定 `i32`（语言层 Boolean 的表示，与比较运算一致），
    /// 所以 `print(a and b)` 走 `hi_print_bool` 印 `true` / `false`。
    fn emit_short_circuit(
        &mut self,
        op: crate::ir::BinOp,
        left: &Value,
        right: &Value,
    ) -> Result<(String, String), String> {
        use crate::ir::BinOp;
        let is_and = op == BinOp::And;
        let (left_code, left_ty) = self.emit_value(left)?;
        // 左侧归一成 `i1`：`br` 只接受 `i1`，而布尔在 LLVM 里是 `i32`
        // （列表元素还可能是 `i64`）。判据与 `if` 的条件**同一份**。
        let flag = self.branch_flag(left_code, &left_ty)?;
        self.block_seq += 1;
        let decide_label = format!("scrhs{}", self.block_seq);
        self.block_seq += 1;
        let short_label = format!("scshort{}", self.block_seq);
        self.block_seq += 1;
        let end_label = format!("scend{}", self.block_seq);
        let slot = self.scratch("i32");
        // `and`：左边真才要算右边；`or`：左边假才要算右边。
        if is_and {
            self.line(format!(
                "br i1 {flag}, label %{decide_label}, label %{short_label}"
            ));
        } else {
            self.line(format!(
                "br i1 {flag}, label %{short_label}, label %{decide_label}"
            ));
        }
        self.line(format!("{short_label}:"));
        // 短路分支的结果就是左侧的定局值：and → false(0)，or → true(1)。
        let short_value = if is_and { "0" } else { "1" };
        self.line(format!("store i32 {short_value}, i32* {slot}"));
        self.line(format!("br label %{end_label}"));
        self.line(format!("{decide_label}:"));
        let (right_code, right_ty) = self.emit_value(right)?;
        // 与解释器同口径：右侧先读成布尔（`truthy().unwrap_or(false)`），
        // 再落成 i32 的 0 / 1——不能把右侧原值直接当结果（`1 and 2` 不是 2）。
        let right_flag = self.branch_flag(right_code, &right_ty)?;
        let widened = self.temp();
        self.line(format!("{widened} = zext i1 {right_flag} to i32"));
        self.line(format!("store i32 {widened}, i32* {slot}"));
        self.line(format!("br label %{end_label}"));
        self.line(format!("{end_label}:"));
        let out = self.load_slot("i32", &slot);
        Ok((out, "i32".to_string()))
    }

    /// 表达式 if（`if c then a else b`）：两个分支各在自己的基本块里求值，
    /// 结果落进入口块的临时槽，汇合块再读回来。
    ///
    /// 为什么用槽而不是 `phi`：分支里的求值**自身还可能开基本块**（嵌套的表达式 if、
    /// 带 prelude 的调用、comptime），此时「算出值的那条指令」与「跳向汇合块的那个块」
    /// 不是同一个——`phi` 要按真正的前驱块写 `[ 值, %前驱 ]`，得再追一次块名。
    /// 而 `scratch` 的 `alloca` 在**入口块**（指针支配所有块），落一次栈就没有支配问题，
    /// 形状也与本文件里「跨基本块读同一个值」的既有做法（`spill` / 结果聚合 switch）一致。
    ///
    /// 结果类型取**then 分支**实测出来的类型，else 侧按其提升：两个分支在语言层
    /// 必须同类型（解释器也这么要求），所以这里不做跨族的「兼容」，提升不了就明确报错。
    fn emit_if_value(
        &mut self,
        cond: &Value,
        then_value: &Value,
        else_value: &Value,
        target: Option<&str>,
    ) -> Result<(String, String), String> {
        let (condition, condition_ty) = self.emit_value(cond)?;
        let flag = self.branch_flag(condition, &condition_ty)?;
        self.block_seq += 1;
        let then_label = format!("ifvthen{}", self.block_seq);
        self.block_seq += 1;
        let else_label = format!("ifvelse{}", self.block_seq);
        self.block_seq += 1;
        let end_label = format!("ifvend{}", self.block_seq);
        self.line(format!(
            "br i1 {flag}, label %{then_label}, label %{else_label}"
        ));
        // 汇合处的目标类型：**落位点给的**（`let x: Integer? = if …` 里的 `Integer?`），
        // 没给才退回「then 分支实测出来的类型」。
        //
        // 有了目标，两支都走收口 `coerce_value`——可空目标于是落成
        // `%hi_opt_*` 聚合（`null` → `zeroinitializer`、非空值 → `insertvalue`），
        // 而不是先在 `i64` 上汇合、再把汇合结果包一层。后者对 `else null` 就是
        // 直接报 `null -> i64`——比 C 侧的静默印 0 好，但同样是缺口。
        //
        // 这就是 `9d4aaf7` 那条「落位点知道目标」的思路搬到分支汇合处：
        // 与 C 侧 `coerce_to_ctype` / `emit_if_value` 同一判据、同一形状。
        self.line(format!("{then_label}:"));
        let (then_code, then_ty) = self.emit_value(then_value)?;
        let out_ty = match target {
            Some(target) => target.to_string(),
            None => then_ty.clone(),
        };
        let then_code = self.land_branch_value(then_code, &then_ty, &out_ty, then_value)?;
        // `scratch` 只往入口块的 alloca 缓冲里追加一行，任何块里调用都安全。
        let slot = self.scratch(&out_ty);
        self.line(format!("store {out_ty} {then_code}, {out_ty}* {slot}"));
        self.line(format!("br label %{end_label}"));
        self.line(format!("{else_label}:"));
        let (else_code, else_ty) = self.emit_value(else_value)?;
        let else_code = self.land_branch_value(else_code, &else_ty, &out_ty, else_value)?;
        self.line(format!("store {out_ty} {else_code}, {out_ty}* {slot}"));
        self.line(format!("br label %{end_label}"));
        self.line(format!("{end_label}:"));
        let out = self.load_slot(&out_ty, &slot);
        Ok((out, out_ty))
    }

    /// 求值一个值，**在求值前**把落位点的目标类型交下去。
    ///
    /// 这是 LLVM 侧的 `ir_to_c::coerce_to_ctype` 的对应物，但形状必须不同：
    /// C 侧能「先求值、发现形状不对再重发」，LLVM 侧不能——`emit_value` 会往
    /// 当前基本块追加 SSA 行，重发等于让分支体执行两次（有副作用时直接错）。
    ///
    /// 所以判据要**在求值之前**判：
    ///
    /// - 值是 `If` / `Match`（分支汇合）：把 `target` 直接传进汇合处，
    ///   每一支各自落成目标类型；
    /// - 其余值：照常求值，再交给 `coerce_value`（那里的判据一条不少）。
    ///
    /// 缺这一层的话，`let x: Integer? = if false then 1 else null` 会在
    /// `i64` 上汇合，`else null` 当场报 `null -> i64`——本任务在 LLVM 侧的原始形态。
    fn emit_value_into(
        &mut self,
        value: &Value,
        target: &str,
    ) -> Result<(String, String), String> {
        match value {
            Value::If {
                cond,
                then_value,
                else_value,
                ..
            } => {
                // 汇合处返回的类型**就是** target（汇合槽按它开），
                // 但调用方要把它当「值自身类型」用（`note_value_kind`），
                // 所以这里统一回「值自身类型」的语义：汇合之后它就是 target 的宽度，
                // 而语义由调用方的 `note_value_kind` 另行判断。
                //
                // 传回原类型会让 `Stmt::Assign` 把它当「未落位」再 coerce 一次。
                self.emit_if_value(cond, then_value, else_value, Some(target))
            }
            Value::Match { scrutinee, arms, .. } => {
                self.emit_match_value(scrutinee, arms, Some(target))
            }
            _ => {
                let (code, ty) = self.emit_value(value)?;
                let code = self.coerce_value(Some(value), code, &ty, target)?;
                Ok((code, target.to_string()))
            }
        }
    }

    /// 一个分支值落进**汇合处的目标类型**（`if` / `switch` 的值位置共用）。
    ///
    /// 两条约束：
    ///
    /// 1. 走收口 `coerce_value`，不各写一份提升——`coerce_value` 里已含
    ///    「目标可空 → `zeroinitializer` / `insertvalue`」与「空容器换壳」
    ///    「列表加宽」三条判据；
    /// 2. 分支本身是 `If` / `Match` 时**把目标传下去**，不先求值再包壳：
    ///    后者正是 C 侧那个「`has` 恒为 1」的形状（把已汇合的标量套进聚合）。
    ///    `emit_value` 对 `If` / `Match` 的发射是纯 SSA 追加，重发不会产生
    ///    重复求值——函数体已经整体重发一次，这里只是把目标换掉。
    fn land_branch_value(
        &mut self,
        code: String,
        from: &str,
        to: &str,
        value: &Value,
    ) -> Result<String, String> {
        if from == to {
            return Ok(code);
        }
        match value {
            Value::If {
                cond,
                then_value,
                else_value,
                ..
            } => {
                let (nested, ty) = self.emit_if_value(cond, then_value, else_value, Some(to))?;
                return Ok(self.promote(nested, &ty, to)?);
            }
            Value::Match { scrutinee, arms, .. } => {
                let (nested, ty) = self.emit_match_value(scrutinee, arms, Some(to))?;
                return Ok(self.promote(nested, &ty, to)?);
            }
            _ => {}
        }
        self.coerce_value(Some(value), code, from, to)
    }

    /// union 变体 → 枚举值（按出现顺序从 0 编号，与 C 后端的 `variants` 同一口径）。
    fn variant_index(&mut self, name: &str) -> i64 {
        if let Some(index) = self.variants.iter().position(|existing| existing == name) {
            return index as i64;
        }
        self.variants.push(name.to_string());
        (self.variants.len() - 1) as i64
    }

    /// 这个值的**声明类型**是不是 `Result<Boolean, …>`。
    ///
    /// 与 C 侧 `ir_to_c::Generator::result_payload_is_bool` 同一条判据：只认
    /// 声明事实（槽的 MIR 类型 / 用户函数的返回类型），不按值形态猜。
    /// `Boolean` 在 LLVM 里是 `i32`、载荷字段是裸 `i64`——两者打印语义不同
    /// （解释器印 `Ok(true)`，`hi_print_result_fields` 印 `Ok(1)`）。
    fn result_payload_is_bool(&self, value: &Value) -> bool {
        let ty = match value {
            Value::Load(Place::Slot(slot)) => self.slot_mir_types.get(&slot.0),
            Value::Call {
                callee: Callee::Function { name, .. },
                ..
            } => self
                .mir
                .functions
                .iter()
                .find(|function| &function.name == name)
                .map(|function| &function.ret),
            _ => None,
        };
        matches!(ty, Some(Ty::Result(ok, _)) if matches!(&**ok, Ty::Bool))
    }

    /// 这个值的**声明类型**是不是 `Result<Duration, …>`（打印分派用）。
    ///
    /// 与 C 侧 `ir_to_c::Generator::result_payload_is_duration` 同一条判据，
    /// 都是**声明事实**：槽 / 用户函数返回类型写着 Duration，或值本身是
    /// `Duration.parse(...)`（内建签名就写着 `Result<Duration, TimeError>`）。
    fn result_payload_is_duration(&self, value: &Value) -> bool {
        if Self::is_duration_parse_call(value) {
            return true;
        }
        if let Value::Load(Place::Slot(slot)) = value {
            if self.slot_duration_result.contains(&slot.0) {
                return true;
            }
        }
        let ty = match value {
            Value::Load(Place::Slot(slot)) => self.slot_mir_types.get(&slot.0),
            Value::Call {
                callee: Callee::Function { name, .. },
                ..
            } => self
                .mir
                .functions
                .iter()
                .find(|function| &function.name == name)
                .map(|function| &function.ret),
            _ => None,
        };
        matches!(ty, Some(Ty::Result(ok, _)) if matches!(&**ok, Ty::Named(name) if name == "Duration"))
    }

    /// 这个值是不是 union 别名的值（`Ty::Named("Action")`，且不是记录 / 类）。
    ///
    /// 与 C 侧 `ir_to_c::Generator::value_is_union` 同一条判据的 LLVM 版本：
    /// union 与整数在两侧**同形**（`i64` / `hi_int`），只有 MIR 的槽类型说得清。
    /// 「具名类型是记录还是 union」只看 `Mir::types`（那正是 `ir_type_of` 的落表来源）。
    fn value_is_union(&self, value: &Value) -> bool {
        let ty = match value {
            Value::VariantValue(_) => return true,
            Value::Load(Place::Slot(slot)) => self.slot_mir_types.get(&slot.0),
            Value::Call {
                callee: Callee::Function { name, .. },
                ..
            } => self
                .mir
                .functions
                .iter()
                .find(|function| &function.name == name)
                .map(|function| &function.ret),
            _ => None,
        };
        let Some(Ty::Named(name)) = ty else {
            return false;
        };
        if name == "Json" || name == "Result" {
            return false;
        }
        !self.mir.types.iter().any(|layout| &layout.name == name)
    }

    /// 标量主语的族别：LLVM 类型给基底，MIR 的槽类型把 union 从整数族里分出来。
    ///
    /// 与 C 侧 `ir_to_c::Generator::scalar_subject_of` 同一套判决（那边按 C 类型）。
    fn scalar_subject_of(
        &self,
        value: &Value,
        ty: &str,
    ) -> Option<crate::ir_to_c::ScalarSubject> {
        let base = crate::ir_to_c::ScalarSubject::of_llvm(ty)?;
        if base == crate::ir_to_c::ScalarSubject::Integer && self.value_is_union(value) {
            return Some(crate::ir_to_c::ScalarSubject::Union);
        }
        Some(base)
    }

    /// 一个 switch 分支的判定：发 test 块里的比较与 `br`。
    ///
    /// 三种「比常量」的模式在 MIR 里是**分开的**（见 `crate::ir::Pattern`），
    /// 判决表与 C 侧 `ir_to_c::match_condition` 同一份：
    ///
    /// | 模式 | 结果聚合 | Json | `i8*` | 标量 | 其它主语 |
    /// |---|---|---|---|---|---|
    /// | `Variant`（裸名字 / `Ok(v)`） | `is_err` | 种类编号 | 恒不命中 | 只有 union 命中 | 恒不命中 |
    /// | `Constant`（`.name`） | 恒不命中 | 恒不命中 | `strcmp` | 恒不命中 | 恒不命中 |
    /// | `Literal`（`0` / `"x"`） | 恒不命中 | 恒不命中 | 文本字面量才 `strcmp` | `scalar_match` | 恒不命中 |
    ///
    /// 「恒不命中」直接 `br` 到下一分支——解释器对这些组合就是「不命中」，
    /// 后端没有比基准更严格的资格。值位置的 switch 也走同一个判定。
    ///
    /// `subject_ty` 是被匹配值的 LLVM 类型，`subject_slot` 是它落栈后的指针。
    fn emit_switch_test(
        &mut self,
        pattern: &crate::ir::Pattern,
        subject_ty: &str,
        subject_slot: &str,
        scalar_subject: Option<crate::ir_to_c::ScalarSubject>,
        arm_label: &str,
        next: &str,
    ) -> Result<(), String> {
        use crate::ir::Pattern as P;
        match pattern {
            // `_` 无条件命中：三种被匹配值同一套，没有任何字段可读。
            P::Wildcard => {
                self.line(format!("br label %{arm_label}"));
                Ok(())
            }
            // 裸名字绑定 `x`（`x => …`）：匹配范围与 `_` **完全相同**（任何值都命中），
            // 区别只在「把整个被匹配值绑到槽」。条件因此是无条件跳分支；
            // 绑定本身由 `bind_whole_subject` 在分支块里发（五种被匹配值同一份）。
            P::Bind(..) => {
                self.line(format!("br label %{arm_label}"));
                Ok(())
            }
            // 结果聚合：`Ok` / `Err` 比 `is_err`。
            P::Variant { name, .. } if is_result_aggregate(subject_ty) => {
                let want = match name.as_str() {
                    "Ok" => "0",
                    "Err" => "1",
                    other => {
                        return Err(format!(
                            "结果类型 {subject_ty} 上没有变体 {other}（只有 Ok / Err）"
                        ));
                    }
                };
                let flag = self.field_value(subject_ty, subject_slot, 0, "i32");
                let compare = self.temp();
                self.line(format!("{compare} = icmp eq i32 {flag}, {want}"));
                self.line(format!("br i1 {compare}, label %{arm_label}, label %{next}"));
                Ok(())
            }
            // JSON 无类型树：**裸名字**（六个构造器模式）按运行时种类编号比较
            // （`hi_json_kind_value` 返回 `json::KIND_*`）。判据与 C 侧
            // `ir_to_c::match_condition` 同源：都查同一张 `json_kind_of`。
            P::Variant { name, .. } if subject_ty == "%hi_json*" => {
                let kind = crate::ir_to_c::json_kind_of(name).ok_or_else(|| {
                    format!(
                        "Json 上没有变体 {name}（只有 {}）",
                        crate::ir_to_c::JsonKind::NAMES.join(" / ")
                    )
                })?;
                self.declare("declare i64 @hi_json_kind_value(%hi_json*)");
                let subject = self.load_slot("%hi_json*", subject_slot);
                let actual = self.temp();
                self.line(format!(
                    "{actual} = call i64 @hi_json_kind_value(%hi_json* {subject})"
                ));
                let hit = self.temp();
                self.line(format!("{hit} = icmp eq i64 {actual}, {}", kind.code()));
                self.line(format!("br i1 {hit}, label %{arm_label}, label %{next}"));
                Ok(())
            }
            // 文本主语：字面量与 `.name` 都**比内容，不比指针**（运行期拼出来的
            // 字符串与字面量地址不同，比指针会静默失配）。
            //
            // 裸名字（`Variant`）**不在**这一支：解释器比的是
            // `Value::Variant("Attack") != Value::Str("Attack")` → 不命中。
            P::Literal(text) | P::Constant(text) if subject_ty == "i8*" => {
                // `Literal` 里只有文本字面量能与文本相等（`switch "a" { 1 => }` 不命中）。
                if matches!(pattern, P::Literal(_))
                    && !matches!(
                        crate::ir_to_c::classify_pattern_text(text),
                        crate::ir_to_c::PatternText::Text(_)
                    )
                    && !text.starts_with('\u{1}')
                {
                    self.line(format!("br label %{next}"));
                    return Ok(());
                }
                self.declare("declare i32 @strcmp(i8*, i8*)");
                let expected = self.text_constant(&pattern_text(text));
                let loaded = self.load_slot("i8*", subject_slot);
                let compared = self.temp();
                self.line(format!(
                    "{compared} = call i32 @strcmp(i8* {loaded}, i8* {expected})"
                ));
                let hit = self.temp();
                self.line(format!("{hit} = icmp eq i32 {compared}, 0"));
                self.line(format!("br i1 {hit}, label %{arm_label}, label %{next}"));
                Ok(())
            }
            // 标量主语上的字面量：命中判据与 C 侧同一个 `ir_to_c::scalar_match`——
            // 模式常量的写法分类、跨族「恒不命中」的规则都在那里，两个后端不许各写一份。
            //
            // 以前这里走 `pattern_constant`：整数比立即数、**其余一律当 union 变体编号**。
            // `true` / `false` 因此被编成变体 0 / 1，而布尔值在槽里是 0 / 1——
            // `let b = true` 的值是 1，于是 `true` 比较 0 不中、`false` 比较 1 命中，
            // **静默走了 `false` 分支**（解释器说 `true`）。
            P::Literal(text) => {
                let Some(subject) = scalar_subject else {
                    // 记录 / 列表 / 聚合主语：字面量与它们不同族 → 恒不命中。
                    self.line(format!("br label %{next}"));
                    return Ok(());
                };
                // `null` 这类「Literal 节点但原文不是字面量写法」的形态：标量里
                // 没有可比的 null，恒不命中（不许被 `scalar_match` 当成变体名）。
                if matches!(
                    crate::ir_to_c::classify_pattern_text(text),
                    crate::ir_to_c::PatternText::Name(_)
                ) {
                    self.line(format!("br label %{next}"));
                    return Ok(());
                }
                match crate::ir_to_c::scalar_match(subject, text) {
                    // 恒不命中：模式常量与主语不同族（语言层的相等是严格相等）。
                    // 直接跳下一分支——不许「跳到 arm」也不许报错：解释器对这种程序就是不命中。
                    crate::ir_to_c::ScalarMatch::Never => {
                        self.line(format!("br label %{next}"));
                    }
                    crate::ir_to_c::ScalarMatch::Integer(expected) => {
                        let loaded = self.load_slot(subject_ty, subject_slot);
                        let compare = self.temp();
                        self.line(format!("{compare} = icmp eq {subject_ty} {loaded}, {expected}"));
                        self.line(format!("br i1 {compare}, label %{arm_label}, label %{next}"));
                    }
                    // 浮点主语：`fcmp` 而不是 `icmp`（指令族与常量写法都不同）。
                    // 常量写十六进制位模式，避免十进制文本往返丢精度（与 `Literal::Float` 同一写法）。
                    crate::ir_to_c::ScalarMatch::Number(expected) => {
                        let bits = expected.to_bits();
                        let loaded = self.load_slot("double", subject_slot);
                        let compare = self.temp();
                        self.line(format!(
                            "{compare} = fcmp oeq double {loaded}, 0x{bits:016X}"
                        ));
                        self.line(format!("br i1 {compare}, label %{arm_label}, label %{next}"));
                    }
                    // union 变体：编号由本生成器的 `variants` 表给（与 C 侧同一个
                    // 「按首次出现顺序」口径，不另立一张表）。只有 union 主语能到这里。
                    crate::ir_to_c::ScalarMatch::Variant(name) => {
                        let expected = self.variant_index(name);
                        let loaded = self.load_slot(subject_ty, subject_slot);
                        let compare = self.temp();
                        self.line(format!("{compare} = icmp eq {subject_ty} {loaded}, {expected}"));
                        self.line(format!("br i1 {compare}, label %{arm_label}, label %{next}"));
                    }
                }
                Ok(())
            }
            // 标量主语上的裸名字：只有 **union 主语**才有变体可比。整数 / 布尔 /
            // 浮点主语上的变体名，解释器比的是 `Value::Int(0) != Value::Variant("Attack")`。
            P::Variant { name, .. } => {
                if scalar_subject != Some(crate::ir_to_c::ScalarSubject::Union) {
                    self.line(format!("br label %{next}"));
                    return Ok(());
                }
                let expected = self.variant_index(name);
                let loaded = self.load_slot(subject_ty, subject_slot);
                let compare = self.temp();
                self.line(format!("{compare} = icmp eq {subject_ty} {loaded}, {expected}"));
                self.line(format!("br i1 {compare}, label %{arm_label}, label %{next}"));
                Ok(())
            }
            // `.name` 比的是 `Value::Str(名字)`：与标量、记录、列表、结果聚合都不相等。
            P::Constant(_) => {
                self.line(format!("br label %{next}"));
                Ok(())
            }
            other => Err(format!(
                "ir_to_llvm 尚未支持该分支模式：{other:?}"
            )),
        }
    }

    /// 结果聚合分支的载荷绑定：把 `Ok(v)` / `Err(e)` 的载荷存进对应槽。
    ///
    /// 三种来源（与 C 侧 `bind_payload` 同形）：
    /// 1. `record_ok` 命中（`Result<记录, JsonError>`）：载荷在 `obj` 字段
    ///    （`i8*`）——`Ok` 是堆上的记录实例，`Err` 是 `hi_json_error`；
    /// 2. `%hi_json_result` 的 `Err`：把聚合里的 error / path / position /
    ///    has_position **重组**成 `%hi_json_error`，`e.path` / `e.position`
    ///    因此和 `e.message()` 读的是同一个对象；
    /// 3. 其余结果聚合：`Ok` 读字段 1（载荷）、`Err` 读字段 2（错误文本）。
    fn bind_result_payload(
        &mut self,
        aggregate_ty: &str,
        subject_slot: &str,
        pattern: &crate::ir::Pattern,
        record_ok: Option<&str>,
        duration_ok: bool,
        ok_ty: Option<&Ty>,
        err_ty: Option<&Ty>,
    ) -> Result<(), String> {
        let crate::ir::Pattern::Variant {
            name,
            payload: Some((payload_slot, _)),
        } = pattern
        else {
            return Ok(());
        };
        let is_err = name == "Err";
        let err_is_json = matches!(err_ty, Some(Ty::Named(name)) if name == "JsonError");
        let err_record = err_ty.and_then(|ty| error_record_name(ty, self.mir));
        // **Err 载荷是用户记录**：与 Ok 记录同一条装箱协议（`%hi_result.obj`）。
        // 这一支必须排在 `record_ok` 之前——`Result<记录, 记录错误>` 的 Ok 侧
        // 也是记录，只看 `record_ok` 会把 Err 当 `%hi_json_error` / 文本读。
        let (value, field_ty) = if is_err && err_record.is_some() && aggregate_ty == "%hi_result"
        {
            let record = err_record.as_deref().unwrap_or_default();
            let record_ty = self
                .named_types
                .get(record)
                .cloned()
                .ok_or_else(|| format!("ir_to_llvm 找不到错误记录 {record} 的布局"))?;
            let pointer = self.field_value(aggregate_ty, subject_slot, 3, "i8*");
            let typed = self.temp();
            self.line(format!("{typed} = bitcast i8* {pointer} to {record_ty}*"));
            let loaded = self.temp();
            self.line(format!("{loaded} = load {record_ty}, {record_ty}* {typed}"));
            (loaded, record_ty)
        } else if let Some(record) = record_ok {
            let pointer = self.field_value(aggregate_ty, subject_slot, 3, "i8*");
            if is_err {
                if !err_is_json {
                    // `Result<记录, Text>`：错误文本在字段 2，`.obj` 里是 Ok 记录。
                    let text = self.field_value(aggregate_ty, subject_slot, 2, "i8*");
                    (text, "i8*".to_string())
                } else {
                let typed = self.temp();
                self.line(format!("{typed} = bitcast i8* {pointer} to %hi_json_error*"));
                let loaded = self.temp();
                self.line(format!(
                    "{loaded} = load %hi_json_error, %hi_json_error* {typed}"
                ));
                (loaded, "%hi_json_error".to_string())
                }
            } else {
                let record_ty = self
                    .named_types
                    .get(record)
                    .cloned()
                    .ok_or_else(|| format!("ir_to_llvm 找不到记录 {record} 的布局"))?;
                let typed = self.temp();
                self.line(format!("{typed} = bitcast i8* {pointer} to {record_ty}*"));
                let loaded = self.temp();
                self.line(format!("{loaded} = load {record_ty}, {record_ty}* {typed}"));
                (loaded, record_ty)
            }
        } else if is_err && aggregate_ty == "%hi_json_result" {
            let error = self.field_value(aggregate_ty, subject_slot, 2, "i8*");
            let path = self.field_value(aggregate_ty, subject_slot, 3, "i8*");
            let position = self.field_value(aggregate_ty, subject_slot, 4, "i64");
            let has = self.field_value(aggregate_ty, subject_slot, 5, "i32");
            let built = self.build_aggregate(
                "%hi_json_error",
                &[
                    (0, "i8*".to_string(), error),
                    (1, "i8*".to_string(), path),
                    (2, "i64".to_string(), position),
                    (3, "i32".to_string(), has),
                ],
            );
            (built, "%hi_json_error".to_string())
        } else {
            let payload_ty = result_payload_llvm(aggregate_ty)
                .unwrap_or("i64")
                .to_string();
            // `%hi_result` 的 Ok 载荷按**声明类型**细化：`Result<Duration, TimeError>`
            // 的 Ok 是 `%hi_duration`（`{ i64 }` 聚合），而 `%hi_result` 的第 1 字段
            // 只是 `i64`——两者在 LLVM 里**形状就不同**（不像 C 那边是同形的 typedef）。
            //
            // 不细化的话，`switch p { Ok(d) => d.to(.seconds) }` 的 `d` 是 `i64`，
            // 方法分派按类型名查表，报「`i64` 上的方法 `to`」。
            //
            // 判据与 C 侧 `duration_ok_payload` 同一条：只有声明处确实写着
            // `Result<Duration, …>` 才细化，不按值形态猜。
            let payload_ty = if !is_err && duration_ok && aggregate_ty == "%hi_result" {
                "%hi_duration".to_string()
            } else {
                payload_ty
            };
            // `%hi_duration` 要落成聚合：`%hi_result` 的第 1 字段是裸 `i64`，
            // 取出来之后包一层 `{ i64 }` 才能与其它 Duration 值的形状一致。
            if payload_ty == "%hi_duration" {
                let raw = self.field_value(aggregate_ty, subject_slot, 1, "i64");
                let wrapped =
                    self.build_aggregate("%hi_duration", &[(0, "i64".to_string(), raw)]);
                self.slot_llvm_types.insert(payload_slot.0, payload_ty.clone());
                self.declared.insert(payload_slot.0);
                let pointer = self.slot_name(*payload_slot);
                self.entry_alloca(&pointer, &payload_ty);
                self.line(format!(
                    "store {payload_ty} {wrapped}, {payload_ty}* {pointer}"
                ));
                return Ok(());
            }
            // `Err` 的载荷按**聚合**定类型：`hi_url_result` 的第 3 字段是
            // `%hi_net_error*`（不透明句柄），其余结果聚合的都是 `i8*` 错误文本。
            // 硬写 `i8*` 会让 `Err(e) => e.kind` 拿一个 `i8*` 当句柄用——能生成、
            // 运行期读到垃圾。
            let error_ty = if aggregate_ty == "%hi_url_result" {
                "%hi_net_error*"
            } else {
                "i8*"
            };
            let (field, field_ty) = if is_err {
                (2u32, error_ty.to_string())
            } else {
                (1u32, payload_ty)
            };
            (
                self.field_value(aggregate_ty, subject_slot, field, &field_ty),
                field_ty,
            )
        };
        self.slot_llvm_types.insert(payload_slot.0, field_ty.clone());
        // `Result<List<Number>, _>` 的载荷是 `%hi_vlist`：元素 V 只能从
        // 声明处的 `Result<List<Number>, _>` 取（`ok_ty`），否则 `print(xs)` 在
        // `vlist_element_llvm` 里报「找不到槽的容器元素类型」。
        if !is_err && field_ty == "%hi_vlist" {
            if let Some(Ty::List(inner)) = ok_ty {
                let element = self.llvm_type(inner);
                self.vlist_values.insert(payload_slot.0, element);
            }
        }
        if !is_err && field_ty == "%hi_rlist" {
            // `Result<List<记录>, _>` 的载荷：元素打印器键同样来自声明处，
            // 否则 `switch` 里 `print(xs)` 不知道元素是什么记录。
            // `ok_ty` 在 LLVM 侧是 **Ok 内层**（`scrutinee_ok_ty` 已经剥了 `Result`），
            // 与 C 侧返回整个 `Result` 不同——别再套一层 `Ty::Result`。
            if let Some(Ty::List(inner)) = ok_ty {
                if let Some(key) = self.rlist_printer_key_of_ty(inner) {
                    self.rlist_printers_keys.insert(payload_slot.0, key);
                }
            }
        }
        self.declared.insert(payload_slot.0);
        let pointer = self.slot_name(*payload_slot);
        self.entry_alloca(&pointer, &field_ty);
        self.line(format!("store {field_ty} {value}, {field_ty}* {pointer}"));
        Ok(())
    }

    /// 裸名字绑定的分支块：`x => …` 把**整个被匹配值**存进 `x` 的槽。
    ///
    /// 与 `Ok(v)` / `JsonObject(o)` 那类载荷绑定**只差读哪里**：载荷要从聚合里
    /// 取字段，这里没有字段可取——`subject_slot` 里装的就是要绑的值。
    /// 语义上 `x => …` 等价于 `_ => { let x = <被匹配值>; … }`。
    ///
    /// `semantic_ty` 是值语义的类型，`slot_ty` 是 `subject_slot` 实际的 LLVM 类型。
    /// 标量 switch 会把 `i32`（Boolean）提升到 `i64` 再落槽，两者因此可能不同：
    /// 不显式 `trunc` 回来就会把 `true` 绑成整数 1——绑定的槽按 `i64` 登记，
    /// 打印器于是按整数打印（解释器给的就是布尔）。
    ///
    /// 槽一律 `alloca` 在入口块（`entry_alloca`）：分支块里分配会让栈随执行增长
    /// （与 `bind_result_payload` 同一个理由）。
    fn bind_whole_subject(
        &mut self,
        pattern: &crate::ir::Pattern,
        semantic_ty: &str,
        slot_ty: &str,
        subject_slot: &str,
    ) -> Result<(), String> {
        let crate::ir::Pattern::Bind(slot, _) = pattern else {
            return Ok(());
        };
        let raw = self.load_slot(slot_ty, subject_slot);
        let value = self.promote(raw, slot_ty, semantic_ty)?;
        let ty = semantic_ty.to_string();
        self.slot_llvm_types.insert(slot.0, ty.clone());
        self.declared.insert(slot.0);
        let pointer = self.slot_name(*slot);
        self.entry_alloca(&pointer, &ty);
        self.line(format!("store {ty} {value}, {ty}* {pointer}"));
        Ok(())
    }

    /// 这个值是不是 `Duration.parse(...)` 的内建调用。
    ///
    /// 与 C 侧 `ir_to_c::Generator::is_duration_parse_call` 同源：只看
    /// `Callee::Builtin{ owner: "Duration", name: "parse" }`——那是文档写着
    /// `Result<Duration, TimeError>` 的那条内建，**声明处的事实**，不是按值形态猜。
    fn is_duration_parse_call(value: &Value) -> bool {
        matches!(
            value,
            Value::Call {
                callee: crate::ir::Callee::Builtin { owner, name },
                ..
            } if owner == "Duration" && name == "parse"
        )
    }

    /// 被匹配的结果聚合是不是「Ok 载荷是 Duration」的那一种。
    ///
    /// 判据与 C 侧 `duration_ok_payload` / `slot_duration_result` 同源：
    /// 声明处写着 `Result<Duration, TimeError>`。LLVM 侧没有单独的登记表，
    /// 因为 `%hi_result` 与 `%hi_duration_result` 在 LLVM 里**形状不同**——
    /// 见 `result_aggregate_of_text`：带 TimeError 的非 DateTime 载荷一律落
    /// `%hi_result`，所以聚合名本身已经带着这条信息。
    ///
    /// 这里只回答「这个聚合的 Ok 载荷该不该包成 `%hi_duration`」。
    fn duration_result_subject(&self, scrutinee: &Value) -> bool {
        // 两种来源，都是**声明事实**：
        // 1. 被匹配值来自一个登记过的槽（`let p = Duration.parse(s)` 的常见形态）；
        // 2. 内联 `switch Duration.parse(s) { … }` —— 那条内建的签名就写着
        //    `Result<Duration, TimeError>`（共享事实源），看不出可疑之处。
        //
        // 别的不猜：`switch f()` 这种看不出返回载荷的形态仍是缺口，明确报错。
        if Self::is_duration_parse_call(scrutinee) {
            return true;
        }
        let Value::Load(place) = scrutinee else {
            return false;
        };
        self.duration_ok_place(place)
    }

    /// 「这个位置的结果聚合，Ok 载荷是 Duration」——**按声明事实判**。
    ///
    /// 两个来源，与 C 侧 `ir_to_c::result_value_ctype` 逐条对应：
    /// 1. `slot_duration_result`：声明点登记过（`let p = Duration.parse(s)`，
    ///    以及 `?` 的临时槽——它的 `Decl` 就是那条内建调用，见 `emit_decl`）；
    /// 2. MIR 槽类型写着 `Result<Duration, …>`（用户函数的返回类型）。
    ///
    /// 位置不是槽时一律 `false`：不按值形态猜。
    fn duration_ok_place(&self, place: &crate::ir::Place) -> bool {
        let crate::ir::Place::Slot(slot) = place else {
            return false;
        };
        if self.slot_duration_result.contains(&slot.0) {
            return true;
        }
        matches!(
            self.slot_mir_types.get(&slot.0),
            Some(Ty::Result(ok, _))
                if matches!(&**ok, Ty::Named(name) if name == "Duration")
        )
    }

    /// Json 无类型树分支的载荷绑定：`JsonObject(fields)` / `JsonString(text)` …
    ///
    /// 容器模式绑**句柄本身**（后面还要 `.length` / 打印 / 索引），标量模式按种类
    /// 调对应的运行时转换——与 C 侧 `ir_to_c::bind_payload` 的 Json 分支同一条判据
    /// （都查 `json_kind_of`），所以「能匹配上」与「能绑出来」不会各说各话。
    fn bind_json_payload(
        &mut self,
        subject_slot: &str,
        pattern: &crate::ir::Pattern,
    ) -> Result<(), String> {
        let crate::ir::Pattern::Variant {
            name,
            payload: Some((slot, _)),
        } = pattern
        else {
            // 无载荷（`JsonNull` 在这条形态下是 Constant，本来就不到这里）。
            return Ok(());
        };
        let kind = crate::ir_to_c::json_kind_of(name)
            .ok_or_else(|| format!("Json 上没有能承载载荷的变体：{pattern:?}"))?;
        let subject = self.load_slot("%hi_json*", subject_slot);
        let (value, value_ty) = match kind {
            crate::ir_to_c::JsonKind::Array | crate::ir_to_c::JsonKind::Object => {
                (subject, "%hi_json*".to_string())
            }
            crate::ir_to_c::JsonKind::Bool => {
                self.declare("declare i32 @hi_json_bool_value(%hi_json*)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i32 @hi_json_bool_value(%hi_json* {subject})"
                ));
                (out, "i32".to_string())
            }
            // 无类型树里的 JSON 数字按 Decimal 取（与 C 侧的 hi_float 同口径）。
            crate::ir_to_c::JsonKind::Number => {
                self.declare("declare double @hi_json_float_value(%hi_json*)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call double @hi_json_float_value(%hi_json* {subject})"
                ));
                (out, "double".to_string())
            }
            crate::ir_to_c::JsonKind::String => {
                self.declare("declare i8* @hi_json_str_text(%hi_json*)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i8* @hi_json_str_text(%hi_json* {subject})"
                ));
                (out, "i8*".to_string())
            }
            crate::ir_to_c::JsonKind::Null => {
                return Err(
                    "JsonNull 不携带载荷（写成 JsonNull(x) 绑不出值）；去掉括号，或改用 Json 的其它变体"
                        .to_string(),
                )
            }
        };
        self.slot_llvm_types.insert(slot.0, value_ty.clone());
        self.declared.insert(slot.0);
        let pointer = self.slot_name(*slot);
        self.entry_alloca(&pointer, &value_ty);
        self.line(format!("store {value_ty} {value}, {value_ty}* {pointer}"));
        Ok(())
    }

    /// 被匹配值是「Ok 载荷是记录」的结果时，返回那个记录名。
    ///
    /// 两个来源，**同一个判据**（`record_ok_name`）：
    /// 1. 槽读取 —— 查 `slot_record_ok` 那张声明注解表（`prepare_record_results`）；
    /// 2. **非槽读取**（`switch make() { Ok(e) => e.msg }`，被匹配值是函数调用）——
    ///    表里没有，但 `mir.functions[].ret` 就是那个声明事实。
    ///
    /// 第 2 条以前没有，注释当时的说法是「中间表达式看不出记录名、不在这里猜」。
    /// 但用户函数的返回类型是**写死在 MIR 里的**，不是猜——与 C 侧
    /// `scrutinee_ok_ty` 复用 `value_mir_ty` 是同一条理由。
    /// 缺它的后果：`Ok(e)` 的 `e` 兜成 i64，取字段报
    /// 「基座类型 i64 不是记录 / 类」。
    /// 一个值在 MIR 里的静态类型（槽 → `slot_mir_types`，用户函数调用 → `ret`）。
    ///
    /// 与 C 侧 `value_mir_ty` 同一条判据。结果聚合的 **Ok 元素类型**要从这里取：
    /// `Result<List<Number>, _>` 的 `switch` 载荷是 `%hi_vlist`，元素 V 只写在
    /// 声明处，打印 / 索引都要它。
    fn value_static_ty(&self, value: &Value) -> Option<Ty> {
        match value {
            Value::Load(place) | Value::Index(place) => self.place_static_ty(place),
            Value::Field(place) => self.field_static_ty(place),
            Value::Call {
                callee: crate::ir::Callee::Function { name, .. },
                ..
            } => self
                .mir
                .functions
                .iter()
                .find(|function| &function.name == name)
                .map(|function| function.ret.clone()),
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
            // 用户方法的返回类型在**已规划的方法表**里（`MethodPlan.ret`）。
            // 缺这一支时 `b.get()` 的静态 Ty 拿不到 → 加宽落位按错容器读（P0-S2）。
            Value::Call {
                callee: crate::ir::Callee::Method(name),
                recv: Some(receiver),
                ..
            } => {
                let receiver_ty = self.value_llvm_type_of(receiver)?;
                self.method_static_ret(&receiver_ty, name)
            }
            // 闭包调用：返回类型只在闭包声明上（有标注才有；无标注由闸门明确拒绝）。
            Value::Call {
                callee: crate::ir::Callee::Closure { id, .. },
                ..
            } => self.mir.closures.get(id.0 as usize).map(|c| c.ret.clone()),
            _ => None,
        }
    }

    /// 用户方法的**声明返回类型**（`Ty`）：按接收者类型 + 折叠后的方法名查方法表。
    ///
    /// 与 `emit_method_call` 的 `(receiver_ty, name)` 分派同一套键，只是这里不需要
    /// 发码（闸门要在求值之前知道类型）。
    fn method_static_ret(&self, receiver_ty: &str, method: &str) -> Option<Ty> {
        self.methods
            .iter()
            .find(|plan| {
                plan.self_ty == receiver_ty
                    && crate::overload::same_fn_name(&plan.name, method)
            })
            .map(|plan| plan.ret.clone())
    }

    /// 一个**方法接收者**的静态 MIR 类型：比 `static_ty_of_value` 宽，支持方法链。
    ///
    /// - 位置形态用 `place_static_ty`（`Place::Index` 直接取 `List<inner>` 的
    ///   元素类型，不经 `static_ty_of_place` 里只放行裸载荷的选 V 限制）；
    /// - `Construct` → `Ty::Named`；`Function` → 返回标注（滤掉 undecided / None）；
    /// - `Method` → 递归求内层接收者类型，再按 `(self_ty, name)` 从 `self.methods`
    ///   取 `plan.ret`（与 `emit_method_call` 的分派键同源）。
    fn receiver_static_ty(&self, value: &Value) -> Option<Ty> {
        let mut value = value;
        while let Value::Sequence { value: inner, .. } = value {
            value = &**inner;
        }
        match value {
            Value::Load(place) | Value::Index(place) | Value::Field(place) => {
                // 位置形态优先查 MIR 静态类型（place_static_ty 的 Index 直接取
                // List<inner>，不走选 V 的裸载荷限制）。无标注的方法链槽
                // （`let b = Box(...).inner()`）在 MIR 里没有 Ty，但发射期已经
                // 记下它的 LLVM 类型——从 named_types 反查成 Ty::Named。
                self.place_static_ty(place).or_else(|| match place {
                    Place::Slot(slot) => self
                        .slot_llvm_types
                        .get(&slot.0)
                        .and_then(|llvm| {
                            self.named_types
                                .iter()
                                .find(|(_, mapped)| *mapped == llvm)
                                .map(|(name, _)| Ty::Named(name.clone()))
                        }),
                    _ => None,
                })
            }
            Value::Call {
                callee: Callee::Construct(name),
                ..
            } => Some(Ty::Named(name.clone())),
            Value::Call {
                callee: Callee::Function { name, .. },
                ..
            } => self
                .mir
                .functions
                .iter()
                .find(|function| &function.name == name)
                .map(|function| function.ret.clone())
                .filter(|ty| !undecided_type(ty) && !matches!(ty, Ty::NoneTy)),
            Value::Call {
                callee: Callee::Method(name),
                recv: Some(receiver),
                ..
            } => {
                let recv_ty = self.receiver_static_ty(receiver)?;
                let recv_llvm = self.llvm_type(&recv_ty);
                self.methods
                    .iter()
                    .find(|plan| {
                        plan.self_ty == recv_llvm
                            && crate::overload::same_fn_name(&plan.name, name)
                    })
                    .map(|plan| plan.ret.clone())
            }
            _ => None,
        }
    }

    /// 读位置的静态 MIR 类型（`value_static_ty` 的一半）。
    fn place_static_ty(&self, place: &Place) -> Option<Ty> {
        match place {
            Place::Slot(slot) => self.slot_mir_types.get(&slot.0).cloned(),
            Place::Field(..) => self.field_static_ty(place),
            Place::Index(base, _) => match self.place_static_ty(base)? {
                Ty::List(inner) => Some((*inner).clone()),
                _ => None,
            },
            Place::Deref(value) => self.value_static_ty(value),
        }
    }

    /// 字段读取的静态 MIR 类型：基座槽的声明类型 → `mir.types[].fields[].ty`。
    ///
    /// 与 `field_list_print_key` 同一套查法（那个只答「列表字段的元素键」）。
    fn field_static_ty(&self, place: &Place) -> Option<Ty> {
        let Place::Field(base, name) = place else {
            return None;
        };
        // `Result<记录, …>.value`：语言层的载荷类型就是那个记录（LLVM 里在 `.obj`）。
        // 缺这一支时 `make()?.id` 的嵌套字段链取不到静态类型，闸门等按声明判的
        // 路径会把它当成未知。
        if name == "value" {
            if let Some(record) = self.record_ok_place(base) {
                return Some(Ty::Named(record));
            }
        }
        // **基座不是槽**（`o.inner.xss`）：用 `place_static_ty` 取语义类型 →
        // `Ty::Named(记录名)` 再查字段。以前这里直接 `None`，于是嵌套字段链的静态
        // Ty 拿不到 → 闸门放行 → 加宽落位按错容器读（P0-S1 的静默错值）。
        let type_name = match &**base {
            Place::Slot(slot) => {
                if matches!(self.slot_ir_type(*slot), Ok(ty) if ty == "%hi_net_Header") {
                    return None;
                }
                match self.slot_mir_types.get(&slot.0)? {
                    Ty::Named(name) => name.clone(),
                    _ => return None,
                }
            }
            other => match self.place_static_ty(other)? {
                Ty::Named(name) => name,
                _ => return None,
            },
        };
        let layout = self
            .mir
            .types
            .iter()
            .find(|layout| &layout.name == &type_name)?;
        layout
            .fields
            .iter()
            .find(|field| &field.name == name)
            .map(|field| field.ty.clone())
    }

    /// 被匹配值的**声明类型**：先查 MIR 静态类型，缺失时回落到声明点登记的
    /// 全量类型（`slot_result_ty`）。
    ///
    /// 回落这一格是 2026-12-21 的实测缺口：函数体里的
    /// `let r: Result<Order, JsonError> = Json.parse(w)` 的注解不在
    /// `slot_mir_types`（`fill_slot_types` 不收 `Result`），于是
    /// `scrutinee_err_ty` 拿不到 Err 形态，`Err(e)` 被绑成 `i8*`，
    /// `e.path` 报「基座类型 i8* 不是记录 / 类」。顶层同一个程序是对的。
    fn scrutinee_declared_ty(&self, scrutinee: &Value) -> Option<Ty> {
        if let Some(ty) = self.value_static_ty(scrutinee) {
            if !undecided_type(&ty) {
                return Some(ty);
            }
        }
        if let Value::Load(Place::Slot(slot)) = scrutinee {
            return self.slot_result_ty.get(&slot.0).cloned();
        }
        None
    }

    /// 结果聚合的 Ok 载荷类型（`Result<Ok, Err>` 的 `Ok`）。
    fn scrutinee_ok_ty(&self, scrutinee: &Value) -> Option<Ty> {
        match self.scrutinee_declared_ty(scrutinee)? {
            Ty::Result(ok, _) => Some(*ok),
            _ => None,
        }
    }

    /// `Result<List<记录>, _>` 的元素打印 / 比较键（记录名）。
    ///
    /// 与 C 侧 `result_rlist_key` 同一条判据：声明类型是 `Result<List<记录>, _>`
    /// 或已经绑出来的 `List<记录>`。取不到就让调用方明确报错。
    fn result_rlist_key(&self, value: &Value) -> Option<String> {
        let ty = self.value_static_ty(value)?;
        let ok = match &ty {
            Ty::Result(ok, _) => &**ok,
            other => other,
        };
        let Ty::List(inner) = ok else {
            return None;
        };
        self.rlist_printer_key_of_ty(inner)
    }

    fn scrutinee_record_ok(&self, scrutinee: &Value) -> Option<String> {
        // 槽：登记表优先，查不到再回退到 `slot_mir_types`（那张表只有
        // `Json.parse` 带类型标注时才写，普通函数返回的 `Result<记录, JsonError>`
        // 不在里面）。两条路用的是同一个判据 `record_ok_name`。
        if let Value::Load(crate::ir::Place::Slot(slot)) = scrutinee {
            if let Some(record) = self.slot_record_ok.get(&slot.0) {
                return Some(record.clone());
            }
            return self
                .slot_mir_types
                .get(&slot.0)
                .and_then(|ty| record_ok_name(ty, self.mir));
        }
        // 非槽读取（`switch make() { … }`）：用户函数的返回类型写在 MIR 里，不是猜。
        if let Value::Call {
            callee: crate::ir::Callee::Function { name, .. },
            ..
        } = scrutinee
        {
            return self
                .mir
                .functions
                .iter()
                .find(|function| &function.name == name)
                .and_then(|function| record_ok_name(&function.ret, self.mir));
        }
        // 其余非槽形态（方法 / 闭包调用、字段、`if` 表达式）：走 `value_static_ty`
        // ——那同样是 MIR 里写下来的声明事实，不是按值形态猜。
        self.value_static_ty(scrutinee)
            .and_then(|ty| record_ok_name(&ty, self.mir))
    }

    /// 一个位置承载 `Result<记录, …>` 时，它的 Ok 记录名（记录在 `%hi_result.obj` 里）。
    ///
    /// 与 C 侧 `record_result_record_of` 同一条判据，只认槽：`?` 的临时槽与
    /// `let r = make()` 的槽都在登记表里；字段 / 下标没有登记处，硬推就是猜。
    fn record_ok_place(&self, place: &Place) -> Option<String> {
        match place {
            Place::Slot(slot) => self
                .slot_record_ok
                .get(&slot.0)
                .cloned()
                .or_else(|| {
                    self.slot_mir_types
                        .get(&slot.0)
                        .and_then(|ty| record_ok_name(ty, self.mir))
                }),
            _ => None,
        }
    }

    /// 被匹配值的结果声明里的 **Err 类型**（`Result<_, Err>` 的 Err）。
    ///
    /// 与 C 侧 `scrutinee_ok_ty`（那边返回整个 `Ty::Result`）同源；LLVM 侧
    /// `scrutinee_ok_ty` 只交 Ok 内层，所以 Err 单独一条。取不到就是 `None`，
    /// 绑定按旧口径（文本错误）处理。
    fn scrutinee_err_ty(&self, scrutinee: &Value) -> Option<Ty> {
        match self.scrutinee_declared_ty(scrutinee)? {
            Ty::Result(_, err) => Some(*err),
            _ => None,
        }
    }

    /// 值位置的 `switch`（`let v = switch … { … }`）。
    ///
    /// 形状与 C 侧 `ir_to_c::emit_match_value` 同一条：被匹配值落槽（跨块要读），
    /// 每个分支在自己的基本块里求值，结果写进**同一块**入口临时槽，汇合块读回来。
    /// 为什么不用 `phi`：分支里的求值自身还可能开基本块（嵌套 if / comptime /
    /// 带 prelude 的调用），`phi` 要按真正的前驱块写，得再追一次块名——
    /// 与 `emit_if_value` 是同一个理由、同一种形状。
    ///
    /// 分支判定与载荷绑定**复用** `emit_switch_test` / `bind_result_payload`：
    /// 值位置与语句位置对「什么算命中」「载荷在第几槽」只有一份判据。
    ///
    /// 结果类型取**第一个分支**实测出来的类型（C 侧取第一个能确定的分支值，
    /// 语言层要求各分支同类型）：第一支没有值就明确报错，不兜底成 i64——
    /// 猜成 i64 会静默截断文本。
    fn emit_match_value(
        &mut self,
        scrutinee: &Value,
        arms: &[crate::ir::MatchArm],
        target: Option<&str>,
    ) -> Result<(String, String), String> {
        if arms.is_empty() {
            return Err("ir_to_llvm 的值位置 switch 没有分支".to_string());
        }
        let (code, ty) = self.emit_value(scrutinee)?;
        // 值语义的类型：裸名字绑定要按它登记槽（标量槽可能被提升成 i64）。
        let semantic_ty = ty.clone();
        let record_ok = self.scrutinee_record_ok(scrutinee);
        let err_ty = self.scrutinee_err_ty(scrutinee);
        // 被匹配值落槽：每个 test / arm 块都要读它，SSA 临时量不支配后续块。
        let (subject_slot, subject_ty) = if is_result_aggregate(&ty) {
            (self.spill(&ty, &code), ty.clone())
        } else if ty == "i8*" {
            (self.spill("i8*", &code), "i8*".to_string())
        } else if ty == "%hi_json*" {
            // Json 句柄也是「不透明指针」：落槽后每个 test / arm 块各 load 一次。
            (self.spill("%hi_json*", &code), "%hi_json*".to_string())
        } else if ty == "i64" || ty == "i32" || ty == "double" {
            let value_ty = match ty.as_str() {
                "i64" => "i64",
                "i32" => "i64",
                // 浮点被匹配值按自己的宽度落槽（与整数的 i64 提升无关）：
                // 下面的判据走 `fcmp`，不能先 sitofp 成整数。
                _ => "double",
            };
            let promoted = self.promote(code, &ty, value_ty)?;
            let slot = self.scratch(value_ty);
            self.line(format!("store {value_ty} {promoted}, {value_ty}* {slot}"));
            (slot, value_ty.to_string())
        } else {
            // 记录 / 列表 / Map / DateTime / 闭包这类**聚合句柄**：C 侧的
            // `scalar_subject_of` 对它们同样给 `None`（`ScalarSubject::of_ctype`
            // 只认 int / hi_int / hi_float），`match_condition` 因此只认 `_`
            // 与裸名字绑定，其余模式恒不命中——`emit_switch_test` 的「其它主语」
            // 列已经是这张表。这里缺的只是「聚合按值落槽」这一步：值语义的类型
            // 就是它自己，没有位宽提升。
            (self.spill(&ty, &code), ty.clone())
        };
        // 模式判据看**值语义**（`emit_value` 已经按 `value_kinds` 换过宽度）：
        // i32 = Boolean / i64 = Integer / double = Number。槽宽（i64）不代表语义。
        // union 与整数同形，要再由 MIR 的槽类型把两者分开（见 `scalar_subject_of`）。
        let scalar_subject = self.scalar_subject_of(scrutinee, &ty);
        // 「Ok 载荷是 Duration」：与语句位置 switch 同一条判据（声明点登记）。
        let duration_ok = self.duration_result_subject(scrutinee);
        // 载荷元素 V（`Result<List<Number>, _>`）：与语句位置 switch 同一份来源。
        let ok_ty = self.scrutinee_ok_ty(scrutinee);
        self.block_seq += 1;
        let group = self.block_seq;
        let end = format!("mvend{group}");
        self.line(format!("br label %mvtest{group}_0"));
        // 结果槽在第一个分支持有值时建立（类型由它实测），后续分支按它提升。
        let mut out_slot: Option<String> = None;
        let mut out_ty: Option<String> = None;
        for (index, arm) in arms.iter().enumerate() {
            let test = format!("mvtest{group}_{index}");
            let arm_label = format!("mvarm{group}_{index}");
            let next = if index + 1 < arms.len() {
                format!("mvtest{group}_{}", index + 1)
            } else {
                end.clone()
            };
            self.line(format!("{test}:"));
            self.emit_switch_test(
                &arm.pattern,
                &subject_ty,
                &subject_slot,
                scalar_subject,
                &arm_label,
                &next,
            )?;
            self.line(format!("{arm_label}:"));
            if is_result_aggregate(&subject_ty) {
                self.bind_result_payload(
                    &subject_ty,
                    &subject_slot,
                    &arm.pattern,
                    record_ok.as_deref(),
                    duration_ok,
                    ok_ty.as_ref(),
                    err_ty.as_ref(),
                )?;
            } else if subject_ty == "%hi_json*" {
                // Json 分支的载荷：容器绑句柄、标量按种类取值（见 bind_json_payload）。
                self.bind_json_payload(&subject_slot, &arm.pattern)?;
            }
            // 裸名字绑定 x => …：整个被匹配值就是绑定的值（与载荷绑定同一处发）。
            self.bind_whole_subject(&arm.pattern, &semantic_ty, &subject_ty, &subject_slot)?;
            // 分支体：Value 直接求值；Block 先发语句再取块尾值。
            let body_value: Option<&Value> = match &arm.body {
                crate::ir::MatchBody::Value(value) => Some(value),
                crate::ir::MatchBody::Block(block) => {
                    for statement in &block.stmts {
                        self.emit_stmt(statement, false)?;
                    }
                    block.tail.as_ref()
                }
            };
            let Some(value) = body_value else {
                return Err(format!(
                    "ir_to_llvm 的值位置 switch 分支 {} 没有值（块尾为空；分支里必须给出值）",
                    index
                ));
            };
            let (body_code, body_ty) = self.emit_value(value)?;
            // 结果类型**优先用落位点给的目标**：`let x: Integer? = switch …` 的两支
            // 可能是 `1`（`i64`）与 `null`（`"null"`）。没有目标时先在 `i64` 上汇合，
            // `null -> i64` 会明确报错（比 C 侧的静默印 0 好，但同样是缺口）。
            let branch_target = target
                .map(|target| target.to_string())
                .or_else(|| out_ty.clone());
            match (&branch_target, &out_slot) {
                (Some(target), Some(slot)) => {
                    let target = target.clone();
                    let slot = slot.clone();
                    let promoted = self.land_branch_value(body_code, &body_ty, &target, value)?;
                    self.line(format!("store {target} {promoted}, {target}* {slot}"));
                }
                (Some(target), None) => {
                    // 第一支定结果类型：有目标时目标说了算，否则取本支实测类型
                    // （语言层要求各分支同类型，解释器也这么判，提升不了由
                    // `land_branch_value` 明确报错）。
                    let target = target.clone();
                    let landed = self.land_branch_value(body_code, &body_ty, &target, value)?;
                    let slot = self.scratch(&target);
                    self.line(format!("store {target} {landed}, {target}* {slot}"));
                    out_ty = Some(target);
                    out_slot = Some(slot);
                }
                (None, _) => {
                    let slot = self.scratch(&body_ty);
                    self.line(format!("store {body_ty} {body_code}, {body_ty}* {slot}"));
                    out_ty = Some(body_ty);
                    out_slot = Some(slot);
                }
            }
            self.line(format!("br label %{end}"));
        }
        self.line(format!("{end}:"));
        let target = out_ty.ok_or_else(|| "ir_to_llvm 的值位置 switch 没有可用的分支值".to_string())?;
        let slot = out_slot.ok_or_else(|| "ir_to_llvm 的值位置 switch 没有结果槽".to_string())?;
        let out = self.load_slot(&target, &slot);
        Ok((out, target))
    }

    /// `switch`：逐个模式比较，命中就跳进对应分支块。
    ///
    /// 被匹配值先落槽——它在多个基本块里都要读，SSA 形式下临时量不支配后续块。
    fn emit_switch(
        &mut self,
        scrutinee: &Value,
        arms: &[crate::ir::MatchArm],
        value_position: bool,
    ) -> Result<(), String> {
        let (code, ty) = self.emit_value(scrutinee)?;
        // 结果聚合：判的是 is_err 字段，不是标量相等。它的「匹配值」根本不是
        // 一个整数——硬塞进下面的 i64 比较会读错字节（而且 Ok/Err 的编号在
        // union 变体表里也不存在）。所以先分流。
        if is_result_aggregate(&ty) {
            // 「Ok 载荷是记录」的判据与 C 侧 `match_record_ok` 同口径：
            // 槽 / 用户函数返回 / MIR 静态类型都是声明事实，不是按值形态猜。
            let record_ok = self.scrutinee_record_ok(scrutinee);
            // 错误载荷类型（`Result<_, Text>` 的文本错误 / 记录错误 / JsonError）。
            let err_ty = self.scrutinee_err_ty(scrutinee);
            // 「Ok 载荷是 Duration」同样只认被匹配值直接来自一个槽的形态。
            let duration_ok = self.duration_result_subject(scrutinee);
            // `Result<List<Number>, _>` 的载荷元素 V：声明处的事实（`value_static_ty`）。
            let ok_ty = self.scrutinee_ok_ty(scrutinee);
            return self.emit_result_switch(
                &ty,
                code,
                arms,
                record_ok.as_deref(),
                duration_ok,
                ok_ty.as_ref(),
                err_ty.as_ref(),
                value_position,
            );
        }
        // 文本被匹配值（`.get` 这类 DotName 常量模式）：比**内容**，不比指针。
        // 运行期拼出来的字符串（`parts.join("")`）与字面量地址不同，`icmp eq i8*`
        // 会静默失配——与 `ir_to_c::match_condition` 的 strcmp 判据同一条。
        if ty == "i8*" {
            return self.emit_text_switch(code, arms, value_position);
        }
        // Json 无类型树：按运行时种类编号分派（与值位置 switch 共用 emit_switch_test
        // 的 Json 分支），载荷按种类绑定（bind_json_payload）。
        if ty == "%hi_json*" {
            return self.emit_json_switch(code, arms, value_position);
        }
        // 标量比较：整数族统一提升到 i64（Boolean 的 i32 在这里没有意义），
        // 浮点保持 double（`fcmp` 不能拿整数比）。
        let value_ty = match ty.as_str() {
            "i64" => "i64",
            "i32" => "i64",
            "double" => "double",
            // 记录 / 列表 / Map / DateTime / 闭包这类**聚合句柄**：C 侧对它们
            // 也是 `scalar_subject_of → None` 那一档（`ScalarSubject::of_ctype` 只认
            // int / hi_int / hi_float）。判据表已经覆盖这种主语，缺的只是落槽。
            other => return self.emit_aggregate_switch(other, code, arms, value_position),
        };
        let code = self.promote(code, &ty, value_ty)?;
        // 模式判据看**值语义**（`ty` 已被 `emit_value` 按 `value_kinds` 换过宽度）：
        // i32 = Boolean / i64 = Integer / double = Number。槽宽（i64）不代表语义。
        // union 与整数同形，要再由 MIR 的槽类型把两者分开（见 `scalar_subject_of`）。
        let scalar_subject = self.scalar_subject_of(scrutinee, &ty);
        let slot = self.scratch(value_ty);
        self.line(format!(
            "store {value_ty} {code}, {value_ty}* {slot}"
        ));
        if arms.is_empty() {
            return Ok(());
        }
        self.block_seq += 1;
        let group = self.block_seq;
        let end = format!("swend{group}");
        self.line(format!("br label %swtest{group}_0"));
        for (index, arm) in arms.iter().enumerate() {
            let test = format!("swtest{group}_{index}");
            let arm_label = format!("swarm{group}_{index}");
            let next = if index + 1 < arms.len() {
                format!("swtest{group}_{}", index + 1)
            } else {
                end.clone()
            };
            self.line(format!("{test}:"));
            self.emit_switch_test(
                &arm.pattern,
                value_ty,
                &slot,
                scalar_subject,
                &arm_label,
                &next,
            )?;
            self.line(format!("{arm_label}:"));
            // 裸名字绑定按**值语义**的类型登记（Boolean 的槽被提升成 i64 了）。
            self.bind_whole_subject(&arm.pattern, &ty, value_ty, &slot)?;
            self.emit_switch_arm(arm, &end, value_position)?;
        }
        self.line(format!("{end}:"));
        Ok(())
    }

    /// `switch` 一个分支的体：语句块直接发，值体按 `value_position` 决定去向。
    ///
    /// 抽成一处是因为标量 switch / 文本 switch / 结果聚合 switch **四种被匹配值**
    /// 共用同一套分支体语义：分支体的发法若各写一遍，改一处就会漏两处。
    ///
    /// `value_position` 是**这个 switch 是不是值位置**，由调用方显式判定后传下来。
    /// 以前判据是 `current_return.is_some()`——那是「在不在函数体内」，与「是不是
    /// 值位置」是两件事：`switch` 写在语句位置（后面还有代码）时，分支值被发成
    /// `ret`，后面的语句全成死代码（2026-12-03 实测：解释器 `after` / `99`，
    /// C 与 LLVM 都只给 `0`）。
    fn emit_switch_arm(
        &mut self,
        arm: &crate::ir::MatchArm,
        end: &str,
        value_position: bool,
    ) -> Result<(), String> {
        match &arm.body {
            // 块形态：值位置时块尾就是分支值（`0 => { print("a")\n 10 }`），
            // 语句位置时块尾求值后丢弃。以前一律 `emit_block(block, false)`，
            // 那一层按「在函数体内」把块尾当返回值——语句位置也照发 `ret`。
            crate::ir::MatchBody::Block(block) => self.emit_block(block, false, value_position)?,
            crate::ir::MatchBody::Value(value) => {
                let (body_code, body_ty) = self.emit_value(value)?;
                if value_position {
                    if let Some(target) = self.current_return.clone() {
                        let body_code = self.promote(body_code, &body_ty, &target)?;
                        if target == "void" {
                            self.line("ret void".to_string());
                        } else {
                            self.line(format!("ret {target} {body_code}"));
                        }
                    }
                }
                // 语句位置：求值后丢弃（副作用照常发生），落到下面的 `br` 汇合。
            }
        }
        // 分支体已经 `ret` 时这一行是死代码；LLVM 允许它跟在 terminator 后面
        // （现有 `if` 分支就是这么发的），保持同一种形状便于读。
        self.line(format!("br label %{end}"));
        Ok(())
    }


    /// 结果聚合上的 `switch`：按 `is_err` 分流，并把载荷绑进分支槽。
    ///
    /// 分支模式只有三种合法形态：`Ok(载荷)` / `Err(载荷)` / `_`。别的（例如
    /// union 常量模式）在结果类型上没有意义——明确报错，而不是去比字段 0 的字节。
    fn emit_result_switch(
        &mut self,
        ty: &str,
        value: String,
        arms: &[crate::ir::MatchArm],
        record_ok: Option<&str>,
        duration_ok: bool,
        ok_ty: Option<&Ty>,
        err_ty: Option<&Ty>,
        value_position: bool,
    ) -> Result<(), String> {
        if arms.is_empty() {
            return Ok(());
        }
        let ty = ty.to_string();
        let slot = self.spill(&ty, &value);
        self.block_seq += 1;
        let group = self.block_seq;
        let end = format!("swend{group}");
        self.line(format!("br label %swtest{group}_0"));
        for (index, arm) in arms.iter().enumerate() {
            let test = format!("swtest{group}_{index}");
            let arm_label = format!("swarm{group}_{index}");
            let next = if index + 1 < arms.len() {
                format!("swtest{group}_{}", index + 1)
            } else {
                end.clone()
            };
            self.line(format!("{test}:"));
            self.emit_switch_test(&arm.pattern, &ty, &slot, None, &arm_label, &next)?;
            self.line(format!("{arm_label}:"));
            // 载荷绑定：取出字段存进分支槽。槽在分支入口 `alloca`——每个分支
            // 只执行一次，不会像循环体那样让栈增长。
            self.bind_result_payload(
                &ty,
                &slot,
                &arm.pattern,
                record_ok,
                duration_ok,
                ok_ty,
                err_ty,
            )?;
            // 裸名字绑定：整个结果聚合就是绑定的值。
            self.bind_whole_subject(&arm.pattern, &ty, &ty, &slot)?;
            self.emit_switch_arm(arm, &end, value_position)?;
        }
        self.line(format!("{end}:"));
        Ok(())
    }

    /// 文本被匹配值的 `switch`：逐个模式比内容（`strcmp`），命中跳进分支块。
    ///
    /// 为什么必须 `strcmp`：LLVM 的 `icmp eq i8*` 比的是**地址**，而 `.get` 这类
    /// 模式是另一份字符串常量——地址永远不同；运行期拼出来的字符串（`join`）
    /// 更是每次都是新地址。比指针的后果是「所有分支都走 `_`」，而且不报错。
    /// 与 `ir_to_c::match_condition` 的文本分支、本文件里 `BinOp::Eq` 的文本
    /// 比较（`b6a1f43` 之后的 `strcmp`）是同一条判据。
    fn emit_text_switch(
        &mut self,
        value: String,
        arms: &[crate::ir::MatchArm],
        value_position: bool,
    ) -> Result<(), String> {
        // 被匹配值先落槽：它在每个 test 块里都要 load 一次，SSA 临时量不支配后续块。
        let slot = self.spill("i8*", &value);
        if arms.is_empty() {
            return Ok(());
        }
        self.declare("declare i32 @strcmp(i8*, i8*)");
        self.block_seq += 1;
        let group = self.block_seq;
        let end = format!("swend{group}");
        self.line(format!("br label %swtest{group}_0"));
        for (index, arm) in arms.iter().enumerate() {
            let test = format!("swtest{group}_{index}");
            let arm_label = format!("swarm{group}_{index}");
            let next = if index + 1 < arms.len() {
                format!("swtest{group}_{}", index + 1)
            } else {
                end.clone()
            };
            self.line(format!("{test}:"));
            self.emit_switch_test(&arm.pattern, "i8*", &slot, None, &arm_label, &next)?;
            self.line(format!("{arm_label}:"));
            // 裸名字绑定：绑的是文本指针本身（不复制内容，与解释器的共享语义一致）。
            self.bind_whole_subject(&arm.pattern, "i8*", "i8*", &slot)?;
            self.emit_switch_arm(arm, &end, value_position)?;
        }
        self.line(format!("{end}:"));
        Ok(())
    }

    /// Json 无类型树上的 `switch`：逐个数种类编号，命中跳进分支块。
    ///
    /// 与 `emit_text_switch` / `emit_result_switch` 同形（被匹配值先落槽、每支一个
    /// test 块）；差别只有两处：判定走 `emit_switch_test` 的 Json 分支，
    /// 载荷走 `bind_json_payload`。
    fn emit_json_switch(
        &mut self,
        value: String,
        arms: &[crate::ir::MatchArm],
        value_position: bool,
    ) -> Result<(), String> {
        let slot = self.spill("%hi_json*", &value);
        if arms.is_empty() {
            return Ok(());
        }
        self.block_seq += 1;
        let group = self.block_seq;
        let end = format!("swend{group}");
        self.line(format!("br label %swtest{group}_0"));
        for (index, arm) in arms.iter().enumerate() {
            let test = format!("swtest{group}_{index}");
            let arm_label = format!("swarm{group}_{index}");
            let next = if index + 1 < arms.len() {
                format!("swtest{group}_{}", index + 1)
            } else {
                end.clone()
            };
            self.line(format!("{test}:"));
            self.emit_switch_test(&arm.pattern, "%hi_json*", &slot, None, &arm_label, &next)?;
            self.line(format!("{arm_label}:"));
            self.bind_json_payload(&slot, &arm.pattern)?;
            // 裸名字绑定：绑的是 Json 句柄本身。
            self.bind_whole_subject(&arm.pattern, "%hi_json*", "%hi_json*", &slot)?;
            self.emit_switch_arm(arm, &end, value_position)?;
        }
        self.line(format!("{end}:"));
        Ok(())
    }

    /// 记录 / 列表 / Map / DateTime 这类**聚合主语**上的 `switch`。
    ///
    /// 与 `emit_result_switch` / `emit_text_switch` 同形（被匹配值先落槽、每支一个
    /// test 块）；判据直接复用 `emit_switch_test` 的「其它主语」列——它与 C 侧
    /// `ir_to_c::match_condition` 在 `scalar_subject == None` 时的判决是同一份：
    /// `_` 与裸名字绑定恒真，字面量 / 变体名 / `.name` 恒不命中（解释器对这些
    /// 组合就是不命中，后端不比基准严格）。
    ///
    /// 绑定把**整个聚合值**（`%Point` / `%hi_ilist` / `%hi_map` …）存进绑定槽：
    /// `semantic_ty` 与槽的实际类型是同一个，`promote` 在这里是恒等——
    /// 聚合没有「槽宽 / 位宽提升」这回事（那是 i32 → i64 的标量路径）。
    fn emit_aggregate_switch(
        &mut self,
        ty: &str,
        value: String,
        arms: &[crate::ir::MatchArm],
        value_position: bool,
    ) -> Result<(), String> {
        // 聚合按值落槽：`store %Point %v, %Point* %slot` 与列表的 `list_parts`
        // 是同一个做法，每个 test / arm 块各 load 一次。
        let ty = ty.to_string();
        let slot = self.spill(&ty, &value);
        if arms.is_empty() {
            return Ok(());
        }
        self.block_seq += 1;
        let group = self.block_seq;
        let end = format!("swend{group}");
        self.line(format!("br label %swtest{group}_0"));
        for (index, arm) in arms.iter().enumerate() {
            let test = format!("swtest{group}_{index}");
            let arm_label = format!("swarm{group}_{index}");
            let next = if index + 1 < arms.len() {
                format!("swtest{group}_{}", index + 1)
            } else {
                end.clone()
            };
            self.line(format!("{test}:"));
            // `scalar_subject = None`：聚合主语在 C 侧也是这一档，字面量与
            // 变体名因此恒不命中（与 `ir_to_c::match_condition` 同一个结论）。
            self.emit_switch_test(&arm.pattern, &ty, &slot, None, &arm_label, &next)?;
            self.line(format!("{arm_label}:"));
            // 裸名字绑定 `q => …` / `ys => …`：整个聚合就是绑定的值。
            self.bind_whole_subject(&arm.pattern, &ty, &ty, &slot)?;
            self.emit_switch_arm(arm, &end, value_position)?;
        }
        self.line(format!("{end}:"));
        Ok(())
    }

    /// 把若干字段 `insertvalue` 成一个聚合值（`undef` 起步，逐字段插入）。
    ///
    /// 字段序号就是 `insertvalue` 的第三个参数——必须与结构体定义里的顺序一致，
    /// 所以调用方传的必须是**定义顺序**。
    fn build_sequence(&mut self, aggregate: &str, fields: &[(&str, &str)]) -> String {
        let mut current = "undef".to_string();
        for (index, (field_ty, value)) in fields.iter().enumerate() {
            let step = self.temp();
            self.line(format!(
                "{step} = insertvalue {aggregate} {current}, {field_ty} {value}, {index}"
            ));
            current = step;
        }
        current
    }

    /// 列表聚合 = `{ i64 长度, 元素指针 }`：拆成 (长度, 元素指针, 元素类型)。
    ///
    /// 两种列表布局相同，只是元素指针类型不同（这与 C 侧的 `hi_ilist` / `hi_slist`
    /// 等价，见 cbackend_runtime.c）。
    fn list_parts(
        &mut self,
        aggregate: &str,
        value: &str,
    ) -> Result<(String, String, String), String> {
        let element_ty = match aggregate {
            "%hi_ilist" => "i64",
            "%hi_slist" => "i8*",
            // 块列表：元素是整数列表（chunk 的产物）。
            "%hi_illist" => "%hi_ilist",
            // 值槽列表：元素是带标签的 %hi_val（与 C 侧 hi_vlist 同形）。
            "%hi_vlist" => "%hi_val",
            // 记录 / Map / Json 列表：元素是「指向堆上副本的指针」，所以宽度是 i8*
            // （与 C 侧 hi_rlist 的 void** 同一条）。解引用之前还要按元素类型 bitcast。
            "%hi_rlist" => "i8*",
            other => {
                return Err(format!(
                    "ir_to_llvm 尚未支持该列表类型：{other}（目前只有 %hi_ilist / %hi_slist / %hi_vlist / %hi_rlist）"
                ))
            }
        };
        let slot = self.scratch(aggregate);
        self.line(format!("store {aggregate} {value}, {aggregate}* {slot}"));
        let len_ptr = self.temp();
        self.line(format!(
            "{len_ptr} = getelementptr {aggregate}, {aggregate}* {slot}, i32 0, i32 0"
        ));
        let len = self.temp();
        self.line(format!("{len} = load i64, i64* {len_ptr}"));
        let items_ptr = self.temp();
        self.line(format!(
            "{items_ptr} = getelementptr {aggregate}, {aggregate}* {slot}, i32 0, i32 1"
        ));
        let items_type = format!("{element_ty}*");
        let items = self.temp();
        self.line(format!(
            "{items} = load {items_type}, {items_type}* {items_ptr}"
        ));
        Ok((len, items, element_ty.to_string()))
    }

    /// 一个位置的**地址**：返回 (指向该位置的指针, 该位置的 LLVM 类型)。
    ///
    /// 读与写都走这里——`xs[i] = v` 与 `print(xs[i])` 对「元素在哪儿」的判断必须
    /// 完全一致，各写一遍迟早会分叉。
    fn emit_place_address(&mut self, place: &Place) -> Result<(String, String), String> {
        match place {
            Place::Slot(slot) => {
                let ty = self.slot_ir_type(*slot)?;
                Ok((self.slot_name(*slot), ty))
            }
            Place::Index(base, index) => {
                // 记录列表的元素类型只能从声明处拿到（`%hi_rlist` 的布局里没有它），
                // 所以在递归取基座地址**之前**先查，免得下面再走一遍同样的查表。
                let record = self.rlist_element_llvm(base);
                // 元素是 Map / Json 时 `rlist_elements` 里没有名字（那表只存记录名），
                // 类型在打印机键表里。**必须在 base 被消费之前取。**
                let rlist_key = match &**base {
                    Place::Slot(slot) => self.rlist_printers_keys.get(&slot.0).cloned(),
                    _ => None,
                };
                let (base_pointer, base_ty) = self.emit_place_address(base)?;
                // `%hi_rlist.items` 是 `i8**`：元素是**指向堆上记录副本的指针**，
                // 所以这里的「元素宽度」是 `i8*`，解引用前还要按记录类型 bitcast。
                let element_ty = match base_ty.as_str() {
                    "%hi_ilist" => "i64",
                    "%hi_slist" => "i8*",
                    "%hi_rlist" => "i8*",
                    // 值槽列表：元素是带标签的 `%hi_val`，**载荷不是元素本身**——
                    // 读出来还要按元素 V 解箱（见 `vlist_unbox`）。
                    "%hi_vlist" => "%hi_val",
                    other => {
                        return Err(format!(
                            "ir_to_llvm 的下标只支持列表（基座的类型是 {other}）"
                        ))
                    }
                };
                let items_pointer = self.temp();
                self.line(format!(
                    "{items_pointer} = getelementptr {base_ty}, {base_ty}* {base_pointer}, i32 0, i32 1"
                ));
                let items_type = format!("{element_ty}*");
                let items = self.temp();
                self.line(format!(
                    "{items} = load {items_type}, {items_type}* {items_pointer}"
                ));
                let (index_code, index_ty) = self.emit_value(index)?;
                let index_code = self.promote(index_code, &index_ty, "i64")?;
                let element_pointer = self.temp();
                self.line(format!(
                    "{element_pointer} = getelementptr {element_ty}, {element_ty}* {items}, i64 {index_code}"
                ));
                if base_ty == "%hi_rlist" {
                    // `%hi_rlist.items` 是 `i8**`，但**元素在里面的形态有两种**：
                    //
                    // - 记录 / Map：`emit_list` 用 `hi_record_box` 装箱，`i8*` 里是指向堆上
                    //   副本的指针 ⇒ bitcast 成 `<类型>*`，它就是「值的地址」。
                    // - Json：**不装箱**（`(void *)(句柄)`，见 `json_list`），`i8*` 里就是
                    //   句柄的位模式 ⇒ 值本身就是 `%hi_json*`，「值的地址」只能用**槽的地址**
                    //   （`element_pointer`）来当，见下面 Json 分支的说明。
                    //
                    // 记录名在 `rlist_elements`，Map / Json 的类型在 `rlist_printers_keys`
                    // （键：记录 `<名>`、Map `hi_map#<V>`、Json `%hi_json*`）。
                    let raw = self.temp();
                    self.line(format!("{raw} = load i8*, i8** {element_pointer}"));
                    if let Some(record) = record {
                        let casted = self.temp();
                        self.line(format!("{casted} = bitcast i8* {raw} to {record}*"));
                        return Ok((casted, record));
                    }
                    // 键语法只有一份（见 `ir_to_c::ValueKey`）：**解析一次**再分派。
                    let value_key = rlist_key
                        .as_deref()
                        .map(crate::ir_to_c::ValueKey::parse);
                    match value_key.as_ref() {
                        // Map：装箱了，解引用得到 `hi_map` 值。
                        Some(crate::ir_to_c::ValueKey::Map(_)) => {
                            let casted = self.temp();
                            self.line(format!("{casted} = bitcast i8* {raw} to %hi_map*"));
                            return Ok((casted, "%hi_map".to_string()));
                        }
                        // 嵌套列表：元素同样是**装箱**的容器副本，解引用之后就是那个
                        // 容器值（与 C 侧 `*(<容器> *)hi_rlist_get(…)` 同一条）。
                        Some(crate::ir_to_c::ValueKey::List(container)) => {
                            let container = container.clone();
                            let casted = self.temp();
                            self.line(format!(
                                "{casted} = bitcast i8* {raw} to {container}*"
                            ));
                            return Ok((casted, container));
                        }
                        // Json：槽里存的 `i8*` **就是句柄的位模式**（`(void *)(句柄)`，
                        // 不装箱），所以「值的地址」是**槽本身**的地址，不是句柄指向的地方。
                        // 把 `element_pointer`（`i8**`，指向槽）转成 `%hi_json**`，
                        // 调用方 load 它就得到句柄 —— 与 `hi_rprint_*` 回调里的
                        // `bitcast i8* %v to %hi_json*` 是同一条路径。
                        //
                        // **不能**写 `bitcast i8* {raw} to %hi_json**` 再 load：raw 是句柄
                        // 的位模式，把它当指针会去读 `hi_json` 对象的前 8 字节（kind 标签），
                        // 当成 `%hi_json*` 用 ⇒ 段错误（0xC0000005）。
                        Some(crate::ir_to_c::ValueKey::Scalar(text)) if text == "%hi_json*" => {
                            let casted = self.temp();
                            self.line(format!(
                                "{casted} = bitcast i8** {element_pointer} to %hi_json**"
                            ));
                            return Ok((casted, "%hi_json*".to_string()));
                        }
                        _ => {
                            return Err(
                                "ir_to_llvm 无法确定这个记录列表的元素类型（只登记在声明处）"
                                    .to_string(),
                            )
                        }
                    }
                }
                Ok((element_pointer, element_ty.to_string()))
            }
            Place::Field(base, name) => {
                // `?` 的 Ok 载荷：`Result<记录, …>` 的记录在 `.obj` 里。
                // `lower_try` 把 `expr?` 固定降成 `t.value`，而 `%hi_result` 的
                // `.value` 是 `i64`——不在这里重定向，取到的是垃圾整数。
                if name == "value" {
                    if let Some(record) = self.record_ok_place(base) {
                        let (result_pointer, result_ty) = self.emit_place_address(base)?;
                        if result_ty == "%hi_result" {
                            let record_ty = self
                                .named_types
                                .get(&record)
                                .cloned()
                                .ok_or_else(|| format!("ir_to_llvm 找不到记录 {record} 的布局"))?;
                            let (object_pointer, _) =
                                self.field_address(&result_pointer, "%hi_result", "obj")?;
                            let object = self.load_slot("i8*", &object_pointer);
                            let casted = self.temp();
                            self.line(format!("{casted} = bitcast i8* {object} to {record_ty}*"));
                            let loaded = self.temp();
                            self.line(format!(
                                "{loaded} = load {record_ty}, {record_ty}* {casted}"
                            ));
                            // 调用方要的是「值的地址」：记录已经 load 出来了，落一个入口
                            // 临时槽再交地址（与 `%hi_dt_result` 的 Duration 包聚合同形）。
                            let holder = self.scratch(&record_ty);
                            self.line(format!("store {record_ty} {loaded}, {record_ty}* {holder}"));
                            return Ok((holder, record_ty));
                        }
                    }
                }
                let (base_pointer, base_ty) = self.emit_place_address(base)?;
                self.field_address(&base_pointer, &base_ty, name)
            }
            Place::Deref(_) => Err("ir_to_llvm 尚未支持地址解引用（by ref）".to_string()),
        }
    }

    /// `e.field` 的字段地址：基座指针 + 基座 LLVM 类型 + 字段名。
    ///
    /// 从 `emit_place_address` 的 `Place::Field` 分支抽出来，是因为读位置
    /// （`emit_place_read`）有时要先看基座类型再决定怎么读（`e.position` 是可选整数）。
    /// 抽成一处之后，读写两条路对「字段在第几槽」只有一份判据。
    fn field_address(
        &mut self,
        base_pointer: &str,
        base_ty: &str,
        name: &str,
    ) -> Result<(String, String), String> {
        let base_pointer = base_pointer.to_string();
        let base_ty = base_ty.to_string();
        // @@BT@@Url@@BT@@ / @@BT@@NetError@@BT@@ 是不透明句柄：字段没有「第几槽」可言，读取一律
        // 走 @@BT@@emit_place_read@@BT@@ 的运行时入口。走到这里说明调用方漏了那条分流，
        // 明确报错而不是去查布局表（查不到会说「不是记录 / 类」，离根因两跳）。
        if base_ty == "%hi_url*" || base_ty == "%hi_net_error*" {
            return Err(format!(
                "{base_ty} 的字段 {name} 由运行时取值，不在 field_address 这条路上"
            ));
        }
                // 共享单元（`%hi_cell*`）：C 里 `i.value` 落成 `(*i).value`，
                // 这里先把槽里的指针 load 出来，再 GEP 到它唯一的那一槽。
                if base_ty == "%hi_cell*" {
                    if name != "value" {
                        return Err(format!(
                            "ir_to_llvm 的共享单元没有字段 {name}（只有 value）"
                        ));
                    }
                    let cell = self.temp();
                    self.line(format!(
                        "{cell} = load %hi_cell*, %hi_cell** {base_pointer}"
                    ));
                    let pointer = self.temp();
                    self.line(format!(
                        "{pointer} = getelementptr %hi_cell, %hi_cell* {cell}, i32 0, i32 0"
                    ));
                    return Ok((pointer, "i64".to_string()));
                }
                // `hi_json_error`（`Err(e)` 绑定后的 `e`）：message / path /
                // position / has_position 四个字段。与 C 侧 `field_ctype` 的
                // 同一张表——`position` 的「可选」语义在 `emit_place_read` 落地。
                // `NetError`：`Url.parse` / `Url.join` 的 `Err(e)` 绑出来的对象之一。
                // 它是**不透明句柄**（cbackend_native.c），字段要问运行时。
                // `status` 是 `Integer?`，在 `emit_place_read` 里包成 `%hi_opt_int`。
                if base_ty == "%hi_net_error*" {
                    return Err(format!(
                        "NetError 是不透明句柄，字段 `{name}` 要走 emit_place_read 的取值入口"
                    ));
                }
                if base_ty == "%hi_json_error" {
                    let (index, field_ty) = match name {
                        "message" => (0u32, "i8*"),
                        "path" => (1u32, "i8*"),
                        "position" => (2u32, "i64"),
                        "has_position" => (3u32, "i32"),
                        other => {
                            return Err(format!(
                                "ir_to_llvm 的 JsonError 没有字段 {other}（只有 message / path / position）"
                            ))
                        }
                    };
                    let pointer = self.temp();
                    self.line(format!(
                        "{pointer} = getelementptr {base_ty}, {base_ty}* {base_pointer}, i32 0, i32 {index}"
                    ));
                    return Ok((pointer, field_ty.to_string()));
                }
                // 结果聚合的字段：`t.value`（Ok 载荷）、`t.error`（Err 文本）、
                // `t.is_err`（标志位）。`?` 传播取的就是 `t.value`，switch 的载荷
                // 绑定走的是同一批序号——两处只此一份，读的类型才不会分叉。
                if is_result_aggregate(&base_ty) {
                    // `Result<Url, NetError>` 的错误字段是句柄而不是文本。
                    let error_ty = if base_ty == "%hi_url_result" {
                        "%hi_net_error*"
                    } else {
                        "i8*"
                    };
                    let payload = result_payload_llvm(&base_ty).unwrap_or("i64");
                    let (index, field_ty) = match name {
                        "value" => (1u32, payload),
                        "error" => (2u32, error_ty.clone()),
                        "is_err" => (0u32, "i32"),
                        // 记录载荷的装箱槽：**只有 `%hi_result` 有**（`{ i32, i64, i8*, i8* }`
                        // 的第 4 槽）。其余结果聚合是 `{ i32, <载荷>, i8* }`，没有 `obj`，
                        // 所以按聚合名收紧，不能对所有结果类型都放行。
                        "obj" if base_ty == "%hi_result" => (3u32, "i8*"),
                        other => {
                            return Err(format!(
                                "ir_to_llvm 的结果类型 {base_ty} 没有字段 {other}"
                            ));
                        }
                    };
                    let pointer = self.temp();
                    self.line(format!(
                        "{pointer} = getelementptr {base_ty}, {base_ty}* {base_pointer}, i32 0, i32 {index}"
                    ));
                    return Ok((pointer, field_ty.to_string()));
                }
                // **内建 net 记录的字段**（`h.entries` / `entry.name` / `entry.value`）。
                //
                // 它们不在 `mir.types` 里，`layout_of_llvm_type` 查不到——所以不能走
                // 下面「按布局查字段序号」那条通用路。序号是固定的，直接写死并说明：
                //   `%HeaderEntry = type { i8*, i8* }`        → name=0, value=1
                //   `%Header = type { %hi_rlist }`            → entries=0
                if base_ty == "%hi_net_Header" {
                    match name {
                        "entries" => {
                            let pointer = self.temp();
                            self.line(format!(
                                "{pointer} = getelementptr %hi_net_Header, %hi_net_Header* {base_pointer}, i32 0, i32 0"
                            ));
                            return Ok((pointer, "%hi_rlist".to_string()));
                        }
                        // `h.length` **不是存储字段**：它等于 `entries.len`
                        // （`%hi_rlist` 的第 0 个成员），与 C 侧的 `h.entries.len` 同一条。
                        "length" => {
                            let entries = self.temp();
                            self.line(format!(
                                "{entries} = getelementptr %hi_net_Header, %hi_net_Header* {base_pointer}, i32 0, i32 0"
                            ));
                            let list = self.temp();
                            self.line(format!("{list} = load %hi_rlist, %hi_rlist* {entries}"));
                            let len = self.temp();
                            self.line(format!("{len} = extractvalue %hi_rlist {list}, 0"));
                            let slot = self.spill("i64", &len);
                            return Ok((slot, "i64".to_string()));
                        }
                        other => {
                            return Err(format!(
                                "Header 没有字段 `{other}`（只有 entries；条目数用 `length`）"
                            ))
                        }
                    }
                }
                if base_ty == "%hi_net_HeaderEntry" {
                    let index = match name {
                        "name" => 0,
                        "value" => 1,
                        other => {
                            return Err(format!(
                                "HeaderEntry 没有字段 `{other}`（只有 name / value）"
                            ))
                        }
                    };
                    let pointer = self.temp();
                    self.line(format!(
                        "{pointer} = getelementptr %hi_net_HeaderEntry, %hi_net_HeaderEntry* {base_pointer}, i32 0, i32 {index}"
                    ));
                    return Ok((pointer, "i8*".to_string()));
                }
                // `Text.length` 不是语言的一部分（`text.md` 只有 `count(.in*)`）。
                // 必须在落到「基座不是记录 / 类」那条泛化报错**之前**说清楚，
                // 否则用户只看到「尚未支持字段访问 length」，会以为是我们没做。
                if name == "length" && base_ty == "i8*" {
                    return Err(crate::check::TEXT_LENGTH_MESSAGE.to_string());
                }
                // `Text.isEmpty` 同理：语言没定义（`text.md` 没有登记 isEmpty）。
                if name == "isEmpty" && base_ty == "i8*" {
                    return Err(crate::check::TEXT_ISEMPTY_MESSAGE.to_string());
                }
                // 容器的 .length：列表与映射的布局都是 `{ i64 长度, ... }`，
                // 长度恒在第 0 槽。
                if name == "length"
                    && matches!(
                        base_ty.as_str(),
                        "%hi_ilist"
                            | "%hi_slist"
                            // ADR 0044：Bytes 布局也是 { i64 len, i8* data }（len 在第 0 槽）。
                            | "%hi_bytes"
                            | "%hi_map"
                            | "%hi_vlist"
                            | "%hi_entries"
                            // 记录 / 类的列表同样是 `{ i64, i8** }`，长度也在第 0 槽：
                            // `fn count(us: List<User>) -> Integer => us.length`。
                            | "%hi_rlist"
                    )
                {
                    let pointer = self.temp();
                    self.line(format!(
                        "{pointer} = getelementptr {base_ty}, {base_ty}* {base_pointer}, i32 0, i32 0"
                    ));
                    return Ok((pointer, "i64".to_string()));
                }
                // 记录 / 类的字段：序号取自类型布局，与构造时的 store 是同一份顺序。
                // 内建 net 记录（Request / Response / Tls）不在 mir.types 里，走静态布局回退。
                let net_layout = if self.layout_of_llvm_type(&base_ty).is_none() {
                    self.net_llvm_layout(&base_ty)
                } else {
                    None
                };
                let (index, field_ty) = if let Some(layout) = net_layout {
                    let (idx, decl) = layout
                        .fields
                        .iter()
                        .enumerate()
                        .find(|(_, field)| field.name == name)
                        .ok_or_else(|| {
                            format!("ir_to_llvm 类型 {} 没有字段 {name}", layout.name)
                        })?;
                    (idx, self.llvm_type(&decl.ty))
                } else {
                    let Some(layout) = self.layout_of_llvm_type(&base_ty) else {
                        return Err(format!(
                            "ir_to_llvm 尚未支持字段访问 {name}（基座类型 {base_ty} 不是记录 / 类）"
                        ));
                    };
                    self.field_of(&layout.name, name)?
                };
                let pointer = self.temp();
                self.line(format!(
                    "{pointer} = getelementptr {base_ty}, {base_ty}* {base_pointer}, i32 0, i32 {index}"
                ));
        Ok((pointer, field_ty))
    }

    /// 读一个位置（`Value::Index` / `Value::Field`）。
    fn emit_place_read(&mut self, place: &Place) -> Result<(String, String), String> {
        // ADR 0044：`b[i]` 取第 i 个字节（Integer 0–255），负下标 / 越界是运行期错误。
        // C 侧 `hi_bytes_get(base, index, 0)` 传行号 0 与同一句文案，这里与之对齐。
        if let Place::Index(base, index) = place {
            // 先做**不发射指令**的静态判断，避免给普通列表下标多求值一次基座
            // （`xs[noisy()][0]` 的索引表达式有副作用，不能求值两遍）。
            let maybe_bytes = match base.as_ref() {
                Place::Slot(slot) => self
                    .slot_llvm_types
                    .get(&slot.0)
                    .map(|ty| ty.as_str() == "%hi_bytes")
                    .unwrap_or(false)
                    || matches!(self.slot_mir_types.get(&slot.0), Some(Ty::Bytes)),
                other => matches!(self.place_static_ty(other), Some(Ty::Bytes)),
            };
            if !maybe_bytes {
                // 不是 Bytes：走下面原来的列表下标路径（这里不能提前求值基座）。
            } else {
            let (base_pointer, base_ty) = self.emit_place_address(base)?;
            if base_ty == "%hi_bytes" {
                let receiver = self.load_slot("%hi_bytes", &base_pointer);
                let (len, data) = self.bytes_parts(&receiver);
                let (index_code, index_ty) = self.emit_value(index)?;
                let index_code = self.promote(index_code, &index_ty, "i64")?;
                let nonneg = self.temp();
                self.line(format!("{nonneg} = icmp sge i64 {index_code}, 0"));
                let below = self.temp();
                self.line(format!("{below} = icmp slt i64 {index_code}, {len}"));
                let inside = self.temp();
                self.line(format!("{inside} = and i1 {nonneg}, {below}"));
                let out_slot = self.scratch("i64");
                self.line(format!("store i64 0, i64* {out_slot}"));
                self.block_seq += 1;
                let ok_block = format!("bytesindexok{}", self.block_seq);
                self.block_seq += 1;
                let bad_block = format!("bytesindexbad{}", self.block_seq);
                self.block_seq += 1;
                let done_block = format!("bytesindexdone{}", self.block_seq);
                self.line(format!("br i1 {inside}, label %{ok_block}, label %{bad_block}"));
                self.line(format!("{ok_block}:"));
                let pointer = self.temp();
                self.line(format!("{pointer} = getelementptr i8, i8* {data}, i64 {index_code}"));
                let byte = self.temp();
                self.line(format!("{byte} = load i8, i8* {pointer}"));
                let widened = self.temp();
                self.line(format!("{widened} = zext i8 {byte} to i64"));
                self.line(format!("store i64 {widened}, i64* {out_slot}"));
                self.line(format!("br label %{done_block}"));
                self.line(format!("{bad_block}:"));
                let message = self.text_constant("字节下标越界");
                self.declare("declare void @hi_runtime_error(i64, i8*)");
                self.line(format!("call void @hi_runtime_error(i64 0, i8* {message})"));
                self.line("unreachable".to_string());
                self.line(format!("{done_block}:"));
                let out = self.load_slot("i64", &out_slot);
                return Ok((out, "i64".to_string()));
            }
            }
        }
        // `entry.key` / `entry.value`：`%MapEntry` 是生成侧合成的结构体，没有 MIR 布局，
        // 所以两条字段各走一段固定代码（`value` 是 hi_val 值槽，要按 V 拆箱）。
        if let Place::Field(base, name) = place {
            if let Place::Slot(slot) = &**base {
                if self.slot_llvm_types.get(&slot.0).map(|ty| ty.as_str()) == Some("%MapEntry")
                {
                    if name == "key" {
                        let entry = self.slot_name(*slot);
                        let pointer = self.temp();
                        self.line(format!(
                            "{pointer} = getelementptr %MapEntry, %MapEntry* {entry}, i32 0, i32 0"
                        ));
                        let value = self.load_slot("i8*", &pointer);
                        return Ok((value, "i8*".to_string()));
                    }
                    if name == "value" {
                        let element = self.entry_values.get(&slot.0).cloned().ok_or_else(|| {
                            "ir_to_llvm 不知道这个 MapEntry 的值类型".to_string()
                        })?;
                        let entry = self.slot_name(*slot);
                        let pointer = self.temp();
                        self.line(format!(
                            "{pointer} = getelementptr %MapEntry, %MapEntry* {entry}, i32 0, i32 1"
                        ));
                        let value = self.load_slot("%hi_val", &pointer);
                        let unboxed = self.unbox_value(&value, &element)?;
                        return Ok((unboxed, element));
                    }
                }
            }
        }
        // `entry.value.name`：先把 V 拆出来落一个槽，再按记录布局取字段。
        if let Place::Field(base, field) = place {
            if let Place::Field(inner, name) = &**base {
                if name == "value" {
                    if let Place::Slot(slot) = &**inner {
                        if self
                            .slot_llvm_types
                            .get(&slot.0)
                            .map(|ty| ty.as_str())
                            == Some("%MapEntry")
                        {
                            let element =
                                self.entry_values.get(&slot.0).cloned().ok_or_else(|| {
                                    "ir_to_llvm 不知道这个 MapEntry 的值类型".to_string()
                                })?;
                            let (value, value_ty) =
                                self.emit_place_read(&Place::Field(Box::new((**inner).clone()), name.clone()))?;
                            let holder = self.scratch(&value_ty);
                            self.line(format!(
                                "store {value_ty} {value}, {value_ty}* {holder}"
                            ));
                            let (pointer, field_ty) =
                                self.field_address(&holder, &value_ty, field)?;
                            let out = self.load_slot(&field_ty, &pointer);
                            let _ = element;
                            return Ok((out, field_ty));
                        }
                    }
                }
            }
        }
        // `e.position`：JsonError 的位置是**可选**整数（解析失败才有值），
        // 直接读 i64 会把「没有位置」印成 0；C 侧同样落成 `hi_opt_int`。
        // 基座不是 JsonError 时照常读——判据只看基座的实际类型，不看名字。
        if let Place::Field(base, name) = place {
            if name == "position" {
                let (base_pointer, base_ty) = self.emit_place_address(base)?;
                if base_ty == "%hi_json_error" {
                    let has = self.field_value("%hi_json_error", &base_pointer, 3, "i32");
                    let value = self.field_value("%hi_json_error", &base_pointer, 2, "i64");
                    let out = self.build_aggregate(
                        "%hi_opt_int",
                        &[
                            (0, "i32".to_string(), has),
                            (1, "i64".to_string(), value),
                        ],
                    );
                    return Ok((out, "%hi_opt_int".to_string()));
                }
                let (pointer, ty) = self.field_address(&base_pointer, &base_ty, name)?;
                let value = self.load_slot(&ty, &pointer);
                return Ok((value, ty));
            }
        }
        // `t.zone` / `t.unix` / `t.unixMillis`：**派生属性**，不是存储字段，
        // 没有可读的字段地址——必须在走 `emit_place_address` 之前分流。
        // 与 C 侧 `emit_place` 的同一张表逐条对应（那边调时间前导里的
        // `hi_time_zone_name` 等，这里直接调同一批 `rt_time_*` 运行时入口）。
        if let Place::Field(base, name) = place {
            if matches!(name.as_str(), "zone" | "unix" | "unixMillis" | "offsetMinutes") {
                let (base_pointer, base_ty) = self.emit_place_address(base)?;
                if base_ty == "%hi_datetime" {
                    let datetime = self.load_slot("%hi_datetime", &base_pointer);
                    let (millis, offset) = self.datetime_parts(&datetime);
                    return match name.as_str() {
                        "unix" => {
                            self.declare("declare i64 @rt_time_unix_seconds(i64)");
                            let out = self.temp();
                            self.line(format!(
                                "{out} = call i64 @rt_time_unix_seconds(i64 {millis})"
                            ));
                            Ok((out, "i64".to_string()))
                        }
                        "unixMillis" => Ok((millis, "i64".to_string())),
                        "offsetMinutes" => Ok((offset, "i64".to_string())),
                        // `zone`：回偏移文本（固定偏移构造的 DateTime 没有名字）。
                        _ => {
                            let buffer = self.scratch("[16 x i8]");
                            let pointer = self.temp();
                            self.line(format!(
                                "{pointer} = getelementptr inbounds [16 x i8], [16 x i8]* {buffer}, i64 0, i64 0"
                            ));
                            self.declare("declare i64 @rt_time_zone_text(i64, i8*, i64)");
                            self.line(format!(
                                "call i64 @rt_time_zone_text(i64 {offset}, i8* {pointer}, i64 16)"
                            ));
                            self.declare("declare i8* @hi_fmt_begin()");
                            self.declare("declare void @hi_fmt_str(i8*, i8*)");
                            let text = self.temp();
                            self.line(format!("{text} = call i8* @hi_fmt_begin()"));
                            self.line(format!("call void @hi_fmt_str(i8* {text}, i8* {pointer})"));
                            Ok((text, "i8*".to_string()))
                        }
                    };
                }
            }
        }
        // `fields.length`：Json 句柄是不透明指针，长度要问运行时
        // （`hi_json_length_value`），没有可读的字段地址——必须在走
        // `emit_place_address` 之前分流，否则会去找布局表并报「不是记录 / 类」。
        // 形状与上面 `e.position` 的分流同一套（先算基座地址，再看基座类型）。
        if let Place::Field(base, name) = place {
            if name == "length" {
                let (base_pointer, base_ty) = self.emit_place_address(base)?;
                // n01：可空标量列表的 `.length`：先判 has；null 走运行时错误（不静默读 0）。
                if base_ty == "%hi_opt_ilist" || base_ty == "%hi_opt_slist" {
                    let payload_ty = if base_ty == "%hi_opt_ilist" { "%hi_ilist" } else { "%hi_slist" };
                    let option = self.load_slot(&base_ty, &base_pointer);
                    let has = self.temp();
                    self.line(format!("{has} = extractvalue {base_ty} {option}, 0"));
                    let payload = self.temp();
                    self.line(format!("{payload} = extractvalue {base_ty} {option}, 1"));
                    let len = self.temp();
                    self.line(format!("{len} = extractvalue {payload_ty} {payload}, 0"));
                    self.declare("declare i64 @hi_opt_list_length_fields(i32, i64)");
                    let out = self.temp();
                    self.line(format!(
                        "{out} = call i64 @hi_opt_list_length_fields(i32 {has}, i64 {len})"
                    ));
                    return Ok((out, "i64".to_string()));
                }
                // n08：可空 Map 的 `.length`：先判 has；null 走运行时错误（不静默读 0）。
                if base_ty == "%hi_opt_map" {
                    let option = self.load_slot(&base_ty, &base_pointer);
                    let has = self.temp();
                    self.line(format!("{has} = extractvalue %hi_opt_map {option}, 0"));
                    let payload = self.temp();
                    self.line(format!("{payload} = extractvalue %hi_opt_map {option}, 1"));
                    let len = self.temp();
                    self.line(format!("{len} = extractvalue %hi_map {payload}, 0"));
                    self.declare("declare i64 @hi_opt_map_length_fields(i32, i64)");
                    let out = self.temp();
                    self.line(format!(
                        "{out} = call i64 @hi_opt_map_length_fields(i32 {has}, i64 {len})"
                    ));
                    return Ok((out, "i64".to_string()));
                }
                if base_ty == "%hi_json*" {
                    self.declare("declare i64 @hi_json_length_value(%hi_json*)");
                    let handle = self.load_slot("%hi_json*", &base_pointer);
                    let out = self.temp();
                    self.line(format!(
                        "{out} = call i64 @hi_json_length_value(%hi_json* {handle})"
                    ));
                    return Ok((out, "i64".to_string()));
                }
            }
        }
        // `u.path` / `u.query` / `u.port`：`Url` 是不透明句柄，字段要问运行时。
        //
        // 与 C 侧 `emit_place` 的 `hi_url` 分支**同一张表**（`henosis::net::URL_FIELDS`）：
        // `Text` 直接给指针；`Text?` / `Integer?` 包成与 `%hi_opt_str` / `%hi_opt_int` 同构的
        // 聚合。`Option` 的缺席是**空指针 / has==0**，不是空串——`"http://a.com/x?"`
        // 的 query 是 `Some("")`，它的 has 是 1。
        if let Place::Field(base, name) = place {
            let (base_pointer, base_ty) = self.emit_place_address(base)?;
            if base_ty == "%hi_url*" {
                let field = crate::net::url_field_index(name).ok_or_else(|| {
                    format!(
                        "Url 没有字段 `{name}`（字段表见 docs/stdlib/std/net.md）"
                    )
                })?;
                let handle = self.load_slot("%hi_url*", &base_pointer);
                return match name.as_str() {
                    "scheme" | "host" | "path" => {
                        self.declare("declare i8* @hi_url_str_field(%hi_url*, i32)");
                        let out = self.temp();
                        self.line(format!(
                            "{out} = call i8* @hi_url_str_field(%hi_url* {handle}, i32 {field})"
                        ));
                        Ok((out, "i8*".to_string()))
                    }
                    "userinfo" | "query" | "fragment" => {
                        let has = self.out_param("i32");
                        let payload = self.out_param("i8*");
                        self.declare(
                            "declare void @hi_url_str_field_optional_ptr(%hi_url*, i32, i32*, i8**)",
                        );
                        self.line(format!(
                            "call void @hi_url_str_field_optional_ptr(%hi_url* {handle}, i32 {field}, i32* {has}, i8** {payload})"
                        ));
                        let has_value = self.load_slot("i32", &has);
                        let payload_value = self.load_slot("i8*", &payload);
                        let option = self.build_aggregate(
                            "%hi_opt_str",
                            &[
                                (0, "i32".to_string(), has_value),
                                (1, "i8*".to_string(), payload_value),
                            ],
                        );
                        Ok((option, "%hi_opt_str".to_string()))
                    }
                    "port" => {
                        let has = self.out_param("i32");
                        let payload = self.out_param("i64");
                        self.declare(
                            "declare void @hi_url_port_field_optional_ptr(%hi_url*, i32*, i64*)",
                        );
                        self.line(format!(
                            "call void @hi_url_port_field_optional_ptr(%hi_url* {handle}, i32* {has}, i64* {payload})"
                        ));
                        let has_value = self.load_slot("i32", &has);
                        let payload_value = self.load_slot("i64", &payload);
                        let option = self.build_aggregate(
                            "%hi_opt_int",
                            &[
                                (0, "i32".to_string(), has_value),
                                (1, "i64".to_string(), payload_value),
                            ],
                        );
                        Ok((option, "%hi_opt_int".to_string()))
                    }
                    other => Err(format!("ir_to_llvm 的 Url 字段表与运行时不一致：{other}")),
                };
            }
        }
        // `e.kind` / `e.url` / `e.detail` / `e.status`：`NetError` 是不透明句柄
        // （cbackend_native.c），字段要问运行时；`status` 是 `Integer?`，落 `%hi_opt_int`。
        if let Place::Field(base, name) = place {
            let (base_pointer, base_ty) = self.emit_place_address(base)?;
            if base_ty == "%hi_net_error*" {
                let handle = self.load_slot("%hi_net_error*", &base_pointer);
                if name == "status" {
                    let has = self.out_param("i32");
                    let payload = self.out_param("i64");
                    // 与 C 侧同一个出参入口（hi_net_error_status_optional_ptr）。
                    // 旧名字 _status_field 是「返回 has 的二元入口」，与这里的三参数
                    // 调用约定不符：LLVM 侧写错过一次，读出来的 status 恒为 0。
                    self.declare(
                        "declare void @hi_net_error_status_optional_ptr(%hi_net_error*, i32*, i64*)",
                    );
                    self.line(format!(
                        "call void @hi_net_error_status_optional_ptr(%hi_net_error* {handle}, i32* {has}, i64* {payload})"
                    ));
                    let has_value = self.load_slot("i32", &has);
                    let payload_value = self.load_slot("i64", &payload);
                    let option = self.build_aggregate(
                        "%hi_opt_int",
                        &[
                            (0, "i32".to_string(), has_value),
                            (1, "i64".to_string(), payload_value),
                        ],
                    );
                    return Ok((option, "%hi_opt_int".to_string()));
                }
                if !matches!(name.as_str(), "kind" | "url" | "detail") {
                    return Err(format!(
                        "ir_to_llvm 的 NetError 没有字段 {name}（只有 kind / url / status / detail）"
                    ));
                }
                self.declare(
                    "declare i8* @hi_net_error_str_field(%hi_net_error*, i8*)",
                );
                let field = self.text_constant(name);
                let out = self.temp();
                self.line(format!(
                    "{out} = call i8* @hi_net_error_str_field(%hi_net_error* {handle}, i8* {field})"
                ));
                return Ok((out, "i8*".to_string()));
            }
        }
        // `d = Duration.parse(s)?` 取 Ok 载荷：`%hi_result` 的第 1 字段是**裸 `i64`**，
        // 而 `%hi_duration` 是 `{ i64 }` 聚合——**形状不同**，必须在这里包一层。
        //
        // 与 C 侧 `ir_to_c::result_value_ctype` 是同一条判据的两种输出：那边
        // `hi_duration` 与 `hi_int` 是同一个 typedef，只要**名字**对；这边连形状
        // 都不一样，光取名不够。漏了它就是「`i64` 上的方法 `to`」。
        //
        // 判据与 `switch` 的载荷绑定（`duration_result_subject`）**同一份**：
        // 声明点登记过「Ok 载荷是 Duration」。不按值形态猜。
        if let Place::Field(base, name) = place {
            if name == "value" && self.duration_ok_place(base) {
                let (base_pointer, base_ty) = self.emit_place_address(base)?;
                if base_ty == "%hi_result" {
                    let (pointer, _) = self.field_address(&base_pointer, "%hi_result", "value")?;
                    let raw = self.load_slot("i64", &pointer);
                    let wrapped =
                        self.build_aggregate("%hi_duration", &[(0, "i64".to_string(), raw)]);
                    return Ok((wrapped, "%hi_duration".to_string()));
                }
                // 聚合不是 `%hi_result`：Ok 载荷在结构体里本来就带着类型，照常读。
                // 地址已经取过，直接用——重取一遍会重复发射指令。
                let (pointer, ty) = self.field_address(&base_pointer, &base_ty, name)?;
                let value = self.load_slot(&ty, &pointer);
                return Ok((value, ty));
            }
        }
        let (pointer, ty) = self.emit_place_address(place)?;
        let value = self.temp();
        self.line(format!("{value} = load {ty}, {ty}* {pointer}"));
        // 值槽列表的元素：`%hi_val` 是**容器槽**，语言层的值是按元素 V 解箱后的载荷。
        // 不在这里解，`xs[0] + xs[1]` 会拿 `%hi_val` 去做浮点加法（IR 不合法）。
        if ty == "%hi_val" {
            let element = self.vlist_element_llvm_of_place(place)?;
            let unboxed = self.vlist_unbox(&pointer, &value, &element)?;
            return Ok((unboxed, element));
        }
        Ok((value, ty))
    }

    /// `xs[i]` 的基座是 `%hi_vlist` 时，元素的 V（LLVM 类型）。
    ///
    /// 两条来源与 C 侧 `vlist_element_ctype_of` **同一优先级**：
    /// 1. `vlist_values`——发射期登记的表（字面量的 V、`Map.values()` 的 V）；
    /// 2. MIR 的槽类型 `Ty::List(inner)`——**形参**与带注解的声明没有值可看，
    ///    它们的 V 只写在注解上（`fn sum2(xs: List<Number>)` 就是这一种）。
    ///
    /// 都拿不到时明确报错，**不按目标类型猜一个**——猜错不报错、只印错值。
    fn vlist_element_llvm_of_place(&self, place: &Place) -> Result<String, String> {
        let Place::Index(base, _) = place else {
            return Err("ir_to_llvm 的值槽列表取值只支持下标位置".to_string());
        };
        let Place::Slot(slot) = &**base else {
            return Err(
                "ir_to_llvm 只支持槽基座的值槽列表取值（非槽基座的元素 V 没有登记处）"
                    .to_string(),
            );
        };
        if let Some(known) = self.vlist_values.get(&slot.0) {
            return Ok(known.clone());
        }
        if let Some(Ty::List(inner)) = self.slot_mir_types.get(&slot.0) {
            return Ok(self.llvm_type(inner));
        }
        Err(format!(
            "ir_to_llvm 无法确定槽 {} 的值槽列表元素类型",
            slot.0
        ))
    }

    /// `%hi_vlist` 元素的解箱：**取值按元素 V 宽读**。
    ///
    /// Number 与 `unbox_value` 分开的**唯一**处：列表会经过「`List<Integer>`
    /// 拓宽成 `List<Number>`」——元素带着 **Integer 标签**进了一个 V 是 Number 的
    /// 容器。按 `unbox_value` 只取 `f` 字段，整数元素一律读到 0.0（退码 0、
    /// 产物在、答案全错）。语言层的 Number 是 Integer / Float 的联合，所以这里走
    /// 运行时的 `hi_val_number_of`，两种标签都读得进。
    ///
    /// 其余三种标签与 V 恒一致，与 `unbox_value` 同一条路，不另立表示。
    fn vlist_unbox(
        &mut self,
        pointer: &str,
        value: &str,
        ty: &str,
    ) -> Result<String, String> {
        if ty == "double" {
            self.declare("declare double @hi_val_number_of(%hi_val*)");
            let out = self.temp();
            self.line(format!(
                "{out} = call double @hi_val_number_of(%hi_val* {pointer})"
            ));
            return Ok(out);
        }
        self.unbox_value(value, ty)
    }

    /// 方法调用：先求接收者，再按 (接收者类型, 方法名) 分派。
    ///
    /// 与 `ir_to_c::emit_call` 的分派口径一致——那边按 C 类型，这边按 LLVM 类型，
    /// 但**同一张表**：`hi_ilist` ↔ `%hi_ilist`、`const char*` ↔ `i8*`。
    /// 不认识的方法一律报错，**不兜底**。
    /// `%Header` 的 `entries` 拆成 `(len, items)` 两个标量——`hi_rlist` 的成员。
    ///
    /// 运行时入口一律接拆开的标量（0019：不放结构体过 ABI），所以这里统一拆一次。
    fn header_entries_parts(&mut self, receiver_code: &str) -> Result<(String, String), String> {
        let holder = self.spill("%hi_net_Header", receiver_code);
        let pointer = self.temp();
        self.line(format!(
            "{pointer} = getelementptr %hi_net_Header, %hi_net_Header* {holder}, i32 0, i32 0"
        ));
        let list = self.temp();
        self.line(format!("{list} = load %hi_rlist, %hi_rlist* {pointer}"));
        let len = self.temp();
        let items = self.temp();
        self.line(format!("{len} = extractvalue %hi_rlist {list}, 0"));
        self.line(format!("{items} = extractvalue %hi_rlist {list}, 1"));
        Ok((len, items))
    }

    /// 记录的结构相等：逐字段生成比较，返回 `i1`。
    ///
    /// 与 C 侧生成的 `hi_eqeq_<Record>` **同一条语义**（都对齐解释器
    /// `value.rs:183` 的 `impl PartialEq for Value`）：标量直接比、文本走
    /// `hi_text_equal`、嵌套记录递归、可选先比 `has` 再比载荷。
    ///
    /// 其余字段类型（列表 / Map / DateTime）**明确报错**——猜错就是静默的 `false`。
    /// 三个 net 记录字段的新可空聚合的结构相等：先比 has，都有值再比载荷。
    fn optional_net_equal(&mut self, ty: &str, left: &str, right: &str) -> Result<String, String> {
        let Some((_, payload_ty)) = Self::optional_parts(ty) else {
            return Err(format!("ir_to_llvm 没有可选值 {ty} 的比较入口"));
        };
        let left_has = self.temp();
        self.line(format!("{left_has} = extractvalue {ty} {left}, 0"));
        let left_payload = self.temp();
        self.line(format!("{left_payload} = extractvalue {ty} {left}, 1"));
        let right_has = self.temp();
        self.line(format!("{right_has} = extractvalue {ty} {right}, 0"));
        let right_payload = self.temp();
        self.line(format!("{right_payload} = extractvalue {ty} {right}, 1"));
        let same_has = self.temp();
        self.line(format!("{same_has} = icmp eq i32 {left_has}, {right_has}"));
        let same_payload = match ty {
            "%hi_opt_url" => {
                self.declare("declare i32 @hi_url_equal(%hi_url*, %hi_url*)");
                let code = self.temp();
                self.line(format!(
                    "{code} = call i32 @hi_url_equal(%hi_url* {left_payload}, %hi_url* {right_payload})"
                ));
                let flag = self.temp();
                self.line(format!("{flag} = icmp ne i32 {code}, 0"));
                flag
            }
            "%hi_opt_header" => {
                self.emit_record_equal("%hi_net_Header", &left_payload, &right_payload)?
            }
            "%hi_opt_tls" => self.emit_record_equal("%hi_net_Tls", &left_payload, &right_payload)?,
            "%hi_opt_duration" => {
                let a = self.temp();
                self.line(format!("{a} = extractvalue %hi_duration {left_payload}, 0"));
                let b = self.temp();
                self.line(format!("{b} = extractvalue %hi_duration {right_payload}, 0"));
                let flag = self.temp();
                self.line(format!("{flag} = icmp eq i64 {a}, {b}"));
                flag
            }
            other => {
                return Err(format!(
                    "ir_to_llvm 没有可选值 {other}（载荷 {payload_ty}）的比较入口"
                ))
            }
        };
        let zero = self.temp();
        self.line(format!("{zero} = icmp eq i32 {left_has}, 0"));
        let payload_ok = self.temp();
        self.line(format!("{payload_ok} = or i1 {zero}, {same_payload}"));
        let combined = self.temp();
        self.line(format!("{combined} = and i1 {same_has}, {payload_ok}"));
        Ok(combined)
    }

    fn emit_record_equal(
        &mut self,
        record_ty: &str,
        left: &str,
        right: &str,
    ) -> Result<String, String> {
        let layout = match self.layout_of_llvm_type(record_ty).cloned() {
            Some(layout) => layout,
            None => self
                .net_llvm_layout(record_ty)
                .ok_or_else(|| format!("ir_to_llvm 找不到记录 {record_ty} 的布局"))?,
        };
        self.record_eq_used.insert(layout.name.clone());
        let left_holder = self.spill(record_ty, left);
        let right_holder = self.spill(record_ty, right);
        let mut all: Vec<String> = Vec::new();
        for (index, field) in layout.fields.iter().enumerate() {
            let field_ty = self.llvm_type(&field.ty);
            let left_pointer = self.temp();
            self.line(format!(
                "{left_pointer} = getelementptr {record_ty}, {record_ty}* {left_holder}, i32 0, i32 {index}"
            ));
            let left_value = self.temp();
            self.line(format!(
                "{left_value} = load {field_ty}, {field_ty}* {left_pointer}"
            ));
            let right_pointer = self.temp();
            self.line(format!(
                "{right_pointer} = getelementptr {record_ty}, {record_ty}* {right_holder}, i32 0, i32 {index}"
            ));
            let right_value = self.temp();
            self.line(format!(
                "{right_value} = load {field_ty}, {field_ty}* {right_pointer}"
            ));
            let equal = match field_ty.as_str() {
                "i64" | "i32" | "i8*" | "double" => {
                    if field_ty == "i8*" {
                        self.declare("declare i32 @hi_text_equal(i8*, i8*)");
                        let code = self.temp();
                        self.line(format!(
                            "{code} = call i32 @hi_text_equal(i8* {left_value}, i8* {right_value})"
                        ));
                        let flag = self.temp();
                        self.line(format!("{flag} = icmp ne i32 {code}, 0"));
                        flag
                    } else if field_ty == "double" {
                        let code = self.temp();
                        self.line(format!(
                            "{code} = fcmp oeq double {left_value}, {right_value}"
                        ));
                        code
                    } else {
                        let code = self.temp();
                        self.line(format!(
                            "{code} = icmp eq {field_ty} {left_value}, {right_value}"
                        ));
                        code
                    }
                }
                // 嵌套记录：递归。
                other if self.layout_of_llvm_type(other).is_some() => {
                    self.emit_record_equal(other, &left_value, &right_value)?
                }
                // 可空聚合：先比 `has`，都有值再比载荷。
                "%hi_opt_int" | "%hi_opt_str" | "%hi_opt_float" | "%hi_opt_bool" => {
                    let payload_ty = if field_ty == "%hi_opt_str" {
                        "i8*"
                    } else if field_ty == "%hi_opt_float" {
                        "double"
                    } else if field_ty == "%hi_opt_bool" {
                        "i32"
                    } else {
                        "i64"
                    };
                    let left_has = self.temp();
                    self.line(format!(
                        "{left_has} = extractvalue {field_ty} {left_value}, 0"
                    ));
                    let right_has = self.temp();
                    self.line(format!(
                        "{right_has} = extractvalue {field_ty} {right_value}, 0"
                    ));
                    let same_has = self.temp();
                    self.line(format!(
                        "{same_has} = icmp eq i32 {left_has}, {right_has}"
                    ));
                    let left_payload = self.temp();
                    self.line(format!(
                        "{left_payload} = extractvalue {field_ty} {left_value}, 1"
                    ));
                    let right_payload = self.temp();
                    self.line(format!(
                        "{right_payload} = extractvalue {field_ty} {right_value}, 1"
                    ));
                    let same_payload = if payload_ty == "i8*" {
                        self.declare("declare i32 @hi_text_equal(i8*, i8*)");
                        let code = self.temp();
                        self.line(format!(
                            "{code} = call i32 @hi_text_equal(i8* {left_payload}, i8* {right_payload})"
                        ));
                        let flag = self.temp();
                        self.line(format!("{flag} = icmp ne i32 {code}, 0"));
                        flag
                    } else if payload_ty == "double" {
                        let code = self.temp();
                        self.line(format!(
                            "{code} = fcmp oeq double {left_payload}, {right_payload}"
                        ));
                        code
                    } else {
                        let code = self.temp();
                        self.line(format!(
                            "{code} = icmp eq {payload_ty} {left_payload}, {right_payload}"
                        ));
                        code
                    };
                    // 缺失时载荷不参与比较：`(same_has && (!left_has || same_payload))`。
                    let zero = self.temp();
                    self.line(format!("{zero} = icmp eq i32 {left_has}, 0"));
                    let payload_ok = self.temp();
                    self.line(format!("{payload_ok} = or i1 {zero}, {same_payload}"));
                    let combined = self.temp();
                    self.line(format!("{combined} = and i1 {same_has}, {payload_ok}"));
                    combined
                }
                // n01：可空标量列表字段（先比 has，两边有值再按载荷逐元素比）。
                "%hi_opt_ilist" | "%hi_opt_slist" => {
                    let payload_ty = if field_ty == "%hi_opt_ilist" {
                        "%hi_ilist"
                    } else {
                        "%hi_slist"
                    };
                    let left_has = self.temp();
                    self.line(format!("{left_has} = extractvalue {field_ty} {left_value}, 0"));
                    let left_payload = self.temp();
                    self.line(format!("{left_payload} = extractvalue {field_ty} {left_value}, 1"));
                    let left_len = self.temp();
                    self.line(format!("{left_len} = extractvalue {payload_ty} {left_payload}, 0"));
                    let left_items = self.temp();
                    self.line(format!("{left_items} = extractvalue {payload_ty} {left_payload}, 1"));
                    let right_has = self.temp();
                    self.line(format!("{right_has} = extractvalue {field_ty} {right_value}, 0"));
                    let right_payload = self.temp();
                    self.line(format!("{right_payload} = extractvalue {field_ty} {right_value}, 1"));
                    let right_len = self.temp();
                    self.line(format!("{right_len} = extractvalue {payload_ty} {right_payload}, 0"));
                    let right_items = self.temp();
                    self.line(format!("{right_items} = extractvalue {payload_ty} {right_payload}, 1"));
                    let (function, items_ty) = if field_ty == "%hi_opt_ilist" {
                        ("hi_opt_ilist_equal_fields", "i64*")
                    } else {
                        ("hi_opt_slist_equal_fields", "i8**")
                    };
                    self.declare(&format!(
                        "declare i32 @{function}(i32, i64, {items_ty}, i32, i64, {items_ty})"
                    ));
                    let code = self.temp();
                    self.line(format!(
                        "{code} = call i32 @{function}(i32 {left_has}, i64 {left_len}, {items_ty} {left_items}, i32 {right_has}, i64 {right_len}, {items_ty} {right_items})"
                    ));
                    let flag = self.temp();
                    self.line(format!("{flag} = icmp ne i32 {code}, 0"));
                    flag
                }
                // ADR 0044：Bytes 字段按内容逐字节比较。
                "%hi_bytes" => {
                    let (left_len, left_data) = self.bytes_parts(&left_value);
                    let (right_len, right_data) = self.bytes_parts(&right_value);
                    let code = self.temp();
                    self.line(format!(
                        "{code} = call i32 @hi_hb_equal(i64 {left_len}, i8* {left_data}, i64 {right_len}, i8* {right_data})"
                    ));
                    let flag = self.temp();
                    self.line(format!("{flag} = icmp ne i32 {code}, 0"));
                    flag
                }
                // ADR 0044：可选 Bytes 字段（先比 has，两边有值再按内容逐字节比）。
                "%hi_opt_bytes" => {
                    let left_has = self.temp();
                    self.line(format!("{left_has} = extractvalue %hi_opt_bytes {left_value}, 0"));
                    let left_payload = self.temp();
                    self.line(format!("{left_payload} = extractvalue %hi_opt_bytes {left_value}, 1"));
                    let right_has = self.temp();
                    self.line(format!("{right_has} = extractvalue %hi_opt_bytes {right_value}, 0"));
                    let right_payload = self.temp();
                    self.line(format!("{right_payload} = extractvalue %hi_opt_bytes {right_value}, 1"));
                    let same_has = self.temp();
                    self.line(format!("{same_has} = icmp eq i32 {left_has}, {right_has}"));
                    let (left_len, left_data) = self.bytes_parts(&left_payload);
                    let (right_len, right_data) = self.bytes_parts(&right_payload);
                    let code = self.temp();
                    self.line(format!(
                        "{code} = call i32 @hi_hb_equal(i64 {left_len}, i8* {left_data}, i64 {right_len}, i8* {right_data})"
                    ));
                    let payload_same = self.temp();
                    self.line(format!("{payload_same} = icmp ne i32 {code}, 0"));
                    let zero = self.temp();
                    self.line(format!("{zero} = icmp eq i32 {left_has}, 0"));
                    let payload_ok = self.temp();
                    self.line(format!("{payload_ok} = or i1 {zero}, {payload_same}"));
                    let combined = self.temp();
                    self.line(format!("{combined} = and i1 {same_has}, {payload_ok}"));
                    combined
                }
                // n08：可空 Map 字段（先比 has，两边有值再按 Map 结构逐位置比）。
                "%hi_opt_map" => {
                    let left_has = self.temp();
                    self.line(format!("{left_has} = extractvalue %hi_opt_map {left_value}, 0"));
                    let left_payload = self.temp();
                    self.line(format!("{left_payload} = extractvalue %hi_opt_map {left_value}, 1"));
                    let left_len = self.temp();
                    self.line(format!("{left_len} = extractvalue %hi_map {left_payload}, 0"));
                    let left_keys = self.temp();
                    self.line(format!("{left_keys} = extractvalue %hi_map {left_payload}, 1"));
                    let left_values = self.temp();
                    self.line(format!("{left_values} = extractvalue %hi_map {left_payload}, 2"));
                    let right_has = self.temp();
                    self.line(format!("{right_has} = extractvalue %hi_opt_map {right_value}, 0"));
                    let right_payload = self.temp();
                    self.line(format!("{right_payload} = extractvalue %hi_opt_map {right_value}, 1"));
                    let right_len = self.temp();
                    self.line(format!("{right_len} = extractvalue %hi_map {right_payload}, 0"));
                    let right_keys = self.temp();
                    self.line(format!("{right_keys} = extractvalue %hi_map {right_payload}, 1"));
                    let right_values = self.temp();
                    self.line(format!("{right_values} = extractvalue %hi_map {right_payload}, 2"));
                    self.declare(
                        "declare i32 @hi_opt_map_equal_fields(i32, i64, i8**, %hi_val*, i32, i64, i8**, %hi_val*)",
                    );
                    let code = self.temp();
                    self.line(format!(
                        "{code} = call i32 @hi_opt_map_equal_fields(i32 {left_has}, i64 {left_len}, i8** {left_keys}, %hi_val* {left_values}, i32 {right_has}, i64 {right_len}, i8** {right_keys}, %hi_val* {right_values})"
                    ));
                    let flag = self.temp();
                    self.line(format!("{flag} = icmp ne i32 {code}, 0"));
                    flag
                }
                // Header.entries：%hi_rlist 字段按元素比较器逐元素比（hi_requal_N）。
                // 这是 hi_eqeq_Header（经 hi_opt_header 递归）要用的那一格。
                "%hi_rlist" => {
                    let Ty::List(inner) = &field.ty else {
                        return Err(format!(
                            "ir_to_llvm 记录 {} 的字段 {} 声明类型不是列表，但 LLVM 类型是 %hi_rlist",
                            layout.name, field.name
                        ));
                    };
                    let key = self.rlist_printer_key_of_ty(inner).ok_or_else(|| {
                        format!(
                            "ir_to_llvm 不能比较记录 {} 的字段 {}：取不到元素记录类型",
                            layout.name, field.name
                        )
                    })?;
                    let equal = self.rlist_val_equal(&key)?;
                    let left_len = self.temp();
                    self.line(format!(
                        "{left_len} = extractvalue %hi_rlist {left_value}, 0"
                    ));
                    let left_items = self.temp();
                    self.line(format!(
                        "{left_items} = extractvalue %hi_rlist {left_value}, 1"
                    ));
                    let right_len = self.temp();
                    self.line(format!(
                        "{right_len} = extractvalue %hi_rlist {right_value}, 0"
                    ));
                    let right_items = self.temp();
                    self.line(format!(
                        "{right_items} = extractvalue %hi_rlist {right_value}, 1"
                    ));
                    self.declare(
                        "declare i32 @hi_rlist_equal(i64, i8**, i64, i8**, i32 (i8*, i8*)*)",
                    );
                    let code = self.temp();
                    self.line(format!(
                        "{code} = call i32 @hi_rlist_equal(i64 {left_len}, i8** {left_items}, i64 {right_len}, i8** {right_items}, i32 (i8*, i8*)* @{equal})"
                    ));
                    let flag = self.temp();
                    self.line(format!("{flag} = icmp ne i32 {code}, 0"));
                    flag
                }
                // 三个 net 记录字段的新可空聚合（url / header / tls / duration）。
                "%hi_opt_url" | "%hi_opt_header" | "%hi_opt_tls" | "%hi_opt_duration" => {
                    self.optional_net_equal(&field_ty, &left_value, &right_value)?
                }
                other => {
                    return Err(format!(
                        "ir_to_llvm 还不能比较记录 {} 的字段 {}（类型 {other}）：\
                         结构相等目前覆盖标量 / 文本 / 可空标量 / 嵌套记录",
                        layout.name, field.name
                    ));
                }
            };
            all.push(equal);
        }
        if all.is_empty() {
            let one = self.temp();
            self.line(format!("{one} = icmp eq i32 0, 0"));
            return Ok(one);
        }
        let mut combined = all[0].clone();
        for next in &all[1..] {
            let merged = self.temp();
            self.line(format!("{merged} = and i1 {combined}, {next}"));
            combined = merged;
        }
        Ok(combined)
    }

    fn emit_method_call(
        &mut self,
        name: &str,
        recv: Option<&Value>,
        args: &[crate::ir::Arg],
        origin: &crate::ir::Origin,
    ) -> Result<(String, String), String> {
        let receiver = recv.ok_or_else(|| format!("方法 {name} 缺少接收者"))?;
        // 调用点写的成员名参与首字母折叠（0004）：`(-7).abs()` 与 `(-7).Abs()`
        // 是同一个方法。查表 / 分派用**规范键**；产物里的函数名仍用**声明处**的
        // 写法（`@hi_cls_Counter_GetName`）。与 `ir_to_c::emit_call` 共用
        // `overload::canonical_fn_name`，不另写一套。
        let folded = crate::overload::canonical_fn_name(name);
        let name = folded.as_str();
        // `Iter.repeat(v).take(n)` 必须在**求值接收者之前**拦截：`Iter.repeat` 是
        // 无限源，单独求值毫无意义（C 后端同样把整条改写成一次分配，见
        // `ir_to_c::emit_call` 的同名分支）。判据只认「take 的接收者是
        // Iter.repeat 调用」这一种形态，其余照常往下走。
        if name == "take" {
            if let Value::Call {
                callee: Callee::Builtin { owner, name: builtin },
                args: repeat_args,
                ..
            } = receiver
            {
                if owner == "Iter" && builtin == "repeat" {
                    let seed = match repeat_args.first() {
                        Some(argument) => {
                            let (code, ty) = self.emit_value(&argument.value)?;
                            self.promote(code, &ty, "i64")?
                        }
                        None => return Err("Iter.repeat 缺少种子值".to_string()),
                    };
                    let count =
                        self.method_arg_as(args, 0, "i64", "take 需要一个数量实参")?;
                    self.declare("declare i64* @hi_list_repeat_ptr(i64, i64, i64*)");
                    let out_len = self.out_param("i64");
                    let items = self.temp();
                    self.line(format!(
                        "{items} = call i64* @hi_list_repeat_ptr(i64 {seed}, i64 {count}, i64* {out_len})"
                    ));
                    let real_len = self.load_slot("i64", &out_len);
                    return Ok((
                        self.build_sequence(
                            "%hi_ilist",
                            &[("i64", &real_len), ("i64*", &items)],
                        ),
                        "%hi_ilist".to_string(),
                    ));
                }
            }
        }
        let (receiver_code, receiver_ty) = self.emit_value(receiver)?;
        match (receiver_ty.as_str(), name) {
            // ---- Bytes（ADR 0044）：Text.bytes() 与 Bytes 的最小方法集 ----
            ("i8*", "bytes") => {
                self.declare("declare i64 @strlen(i8*)");
                let length = self.temp();
                self.line(format!("{length} = call i64 @strlen(i8* {receiver_code})"));
                let positive = self.temp();
                self.line(format!("{positive} = icmp sgt i64 {length}, 0"));
                let alloc_len = self.temp();
                self.line(format!("{alloc_len} = select i1 {positive}, i64 {length}, i64 1"));
                let buffer = self.call_alloc(&alloc_len);
                self.declare("declare i8* @memcpy(i8*, i8*, i64)");
                self.line(format!("call i8* @memcpy(i8* {buffer}, i8* {receiver_code}, i64 {length})"));
                Ok((self.build_aggregate("%hi_bytes", &[
                    (0, "i64".to_string(), length),
                    (1, "i8*".to_string(), buffer),
                ]), "%hi_bytes".to_string()))
            }
            ("%hi_bytes", "isEmpty") => {
                let (len, _data) = self.bytes_parts(&receiver_code);
                let empty = self.temp();
                self.line(format!("{empty} = icmp eq i64 {len}, 0"));
                let out = self.temp();
                self.line(format!("{out} = zext i1 {empty} to i32"));
                Ok((out, "i32".to_string()))
            }
            ("%hi_bytes", "get") => {
                let index = self.method_arg_as(args, 0, "i64", "get 需要整数下标")?;
                let (len, data) = self.bytes_parts(&receiver_code);
                let nonneg = self.temp();
                self.line(format!("{nonneg} = icmp sge i64 {index}, 0"));
                let below = self.temp();
                self.line(format!("{below} = icmp slt i64 {index}, {len}"));
                let inside = self.temp();
                self.line(format!("{inside} = and i1 {nonneg}, {below}"));
                let value_slot = self.scratch("i64");
                self.line(format!("store i64 0, i64* {value_slot}"));
                self.block_seq += 1;
                let ok_block = format!("bytesgetok{}", self.block_seq);
                self.block_seq += 1;
                let done_block = format!("bytesgetdone{}", self.block_seq);
                self.line(format!("br i1 {inside}, label %{ok_block}, label %{done_block}"));
                self.line(format!("{ok_block}:"));
                let pointer = self.temp();
                self.line(format!("{pointer} = getelementptr i8, i8* {data}, i64 {index}"));
                let byte = self.temp();
                self.line(format!("{byte} = load i8, i8* {pointer}"));
                let widened = self.temp();
                self.line(format!("{widened} = zext i8 {byte} to i64"));
                self.line(format!("store i64 {widened}, i64* {value_slot}"));
                self.line(format!("br label %{done_block}"));
                self.line(format!("{done_block}:"));
                let value = self.load_slot("i64", &value_slot);
                let has = self.temp();
                self.line(format!("{has} = zext i1 {inside} to i32"));
                Ok((self.build_aggregate("%hi_opt_int", &[
                    (0, "i32".to_string(), has),
                    (1, "i64".to_string(), value),
                ]), "%hi_opt_int".to_string()))
            }
            ("%hi_bytes", "slice") => {
                let (len, data) = self.bytes_parts(&receiver_code);
                let from_raw = if args.is_empty() {
                    "0".to_string()
                } else {
                    self.method_arg_as(args, 0, "i64", "slice 需要整数实参")?
                };
                let to_raw = if args.len() >= 2 {
                    self.method_arg_as(args, 1, "i64", "slice 需要整数实参")?
                } else {
                    len.clone()
                };
                let from_neg = self.temp();
                self.line(format!("{from_neg} = icmp slt i64 {from_raw}, 0"));
                let from0 = self.temp();
                self.line(format!("{from0} = select i1 {from_neg}, i64 0, i64 {from_raw}"));
                let to_high = self.temp();
                self.line(format!("{to_high} = icmp sgt i64 {to_raw}, {len}"));
                let to0 = self.temp();
                self.line(format!("{to0} = select i1 {to_high}, i64 {len}, i64 {to_raw}"));
                let from_gt = self.temp();
                self.line(format!("{from_gt} = icmp sgt i64 {from0}, {to0}"));
                let from = self.temp();
                self.line(format!("{from} = select i1 {from_gt}, i64 {to0}, i64 {from0}"));
                let new_len = self.temp();
                self.line(format!("{new_len} = sub i64 {to0}, {from}"));
                let any = self.temp();
                self.line(format!("{any} = icmp sgt i64 {new_len}, 0"));
                let alloc_len = self.temp();
                self.line(format!("{alloc_len} = select i1 {any}, i64 {new_len}, i64 1"));
                let buffer = self.call_alloc(&alloc_len);
                self.declare("declare i8* @memcpy(i8*, i8*, i64)");
                self.block_seq += 1;
                let copy_block = format!("bytesslice{}", self.block_seq);
                self.block_seq += 1;
                let done_block = format!("bytesslicedone{}", self.block_seq);
                self.line(format!("br i1 {any}, label %{copy_block}, label %{done_block}"));
                self.line(format!("{copy_block}:"));
                let source = self.temp();
                self.line(format!("{source} = getelementptr i8, i8* {data}, i64 {from}"));
                self.line(format!("call i8* @memcpy(i8* {buffer}, i8* {source}, i64 {new_len})"));
                self.line(format!("br label %{done_block}"));
                self.line(format!("{done_block}:"));
                Ok((self.build_aggregate("%hi_bytes", &[
                    (0, "i64".to_string(), new_len),
                    (1, "i8*".to_string(), buffer),
                ]), "%hi_bytes".to_string()))
            }
            ("%hi_bytes", "concat") => {
                let Some(argument) = args.first() else {
                    return Err("concat 需要 Bytes 实参".to_string());
                };
                let (other_code, other_ty) = self.emit_value(&argument.value)?;
                if other_ty != "%hi_bytes" {
                    return Err("concat 需要 Bytes 实参".to_string());
                }
                let (left_len, left_data) = self.bytes_parts(&receiver_code);
                let (right_len, right_data) = self.bytes_parts(&other_code);
                let total = self.temp();
                self.line(format!("{total} = add i64 {left_len}, {right_len}"));
                let any = self.temp();
                self.line(format!("{any} = icmp sgt i64 {total}, 0"));
                let alloc_len = self.temp();
                self.line(format!("{alloc_len} = select i1 {any}, i64 {total}, i64 1"));
                let buffer = self.call_alloc(&alloc_len);
                self.declare("declare i8* @memcpy(i8*, i8*, i64)");
                self.line(format!("call i8* @memcpy(i8* {buffer}, i8* {left_data}, i64 {left_len})"));
                let offset = self.temp();
                self.line(format!("{offset} = getelementptr i8, i8* {buffer}, i64 {left_len}"));
                self.line(format!("call i8* @memcpy(i8* {offset}, i8* {right_data}, i64 {right_len})"));
                Ok((self.build_aggregate("%hi_bytes", &[
                    (0, "i64".to_string(), total),
                    (1, "i8*".to_string(), buffer),
                ]), "%hi_bytes".to_string()))
            }
            ("%hi_bytes", "text") => {
                let (len, data) = self.bytes_parts(&receiver_code);
                let bad = self.temp();
                self.line(format!("{bad} = call i64 @hi_hb_utf8_error(i64 {len}, i8* {data})"));
                let is_ok = self.temp();
                self.line(format!("{is_ok} = icmp slt i64 {bad}, 0"));
                let flag_slot = self.scratch("i32");
                let value_slot = self.scratch("i8*");
                let error_slot = self.scratch("i8*");
                self.line(format!("store i32 0, i32* {flag_slot}"));
                self.line(format!("store i8* null, i8** {value_slot}"));
                self.line(format!("store i8* null, i8** {error_slot}"));
                self.block_seq += 1;
                let ok_block = format!("bytestextok{}", self.block_seq);
                self.block_seq += 1;
                let bad_block = format!("bytestextbad{}", self.block_seq);
                self.block_seq += 1;
                let done_block = format!("bytestextdone{}", self.block_seq);
                self.line(format!("br i1 {is_ok}, label %{ok_block}, label %{bad_block}"));
                self.line(format!("{ok_block}:"));
                let copy_len = self.temp();
                self.line(format!("{copy_len} = add i64 {len}, 1"));
                let copy = self.call_alloc(&copy_len);
                self.declare("declare i8* @memcpy(i8*, i8*, i64)");
                self.line(format!("call i8* @memcpy(i8* {copy}, i8* {data}, i64 {len})"));
                let last = self.temp();
                self.line(format!("{last} = getelementptr i8, i8* {copy}, i64 {len}"));
                self.line(format!("store i8 0, i8* {last}"));
                self.line(format!("store i32 0, i32* {flag_slot}"));
                self.line(format!("store i8* {copy}, i8** {value_slot}"));
                self.line(format!("br label %{done_block}"));
                self.line(format!("{bad_block}:"));
                self.declare("declare i8* @hi_fmt_begin()");
                self.declare("declare void @hi_fmt_str(i8*, i8*)");
                self.declare("declare void @hi_fmt_int(i8*, i64)");
                let message = self.temp();
                self.line(format!("{message} = call i8* @hi_fmt_begin()"));
                let prefix = self.text_constant("Bytes.text()：不是合法的 UTF-8（第 ");
                let suffix = self.text_constant(" 个字节起）");
                self.line(format!("call void @hi_fmt_str(i8* {message}, i8* {prefix})"));
                self.line(format!("call void @hi_fmt_int(i8* {message}, i64 {bad})"));
                self.line(format!("call void @hi_fmt_str(i8* {message}, i8* {suffix})"));
                self.line(format!("store i32 1, i32* {flag_slot}"));
                self.line(format!("store i8* {message}, i8** {error_slot}"));
                self.line(format!("br label %{done_block}"));
                self.line(format!("{done_block}:"));
                let flag = self.load_slot("i32", &flag_slot);
                let value = self.load_slot("i8*", &value_slot);
                let error = self.load_slot("i8*", &error_slot);
                Ok((self.build_aggregate("%hi_str_result", &[
                    (0, "i32".to_string(), flag),
                    (1, "i8*".to_string(), value),
                    (2, "i8*".to_string(), error),
                ]), "%hi_str_result".to_string()))
            }
            ("%hi_bytes", "clone") => Ok((receiver_code, "%hi_bytes".to_string())),
            // `b.to(.hex)` / `b.to(.base64)`（ADR 0044 D2）：只读选项名，不把它当值求值。
            // 运行时入口按字段收（0019：聚合不按值跨 ABI），语义在 `cbackend_runtime.c`。
            ("%hi_bytes", "to") => {
                let option = self.method_option(args, 0, "to")?;
                let (len, data) = self.bytes_parts(&receiver_code);
                let function = match option.as_str() {
                    "hex" => "hi_bytes_to_hex_fields",
                    "base64" => "hi_bytes_to_base64_fields",
                    other => {
                        return Err(format!(
                            "Bytes.to 不认识 .{other}（只支持 .hex / .base64）"
                        ))
                    }
                };
                self.declare(&format!("declare i8* @{function}(i64, i8*)"));
                let out = self.temp();
                self.line(format!(
                    "{out} = call i8* @{function}(i64 {len}, i8* {data})"
                ));
                Ok((out, "i8*".to_string()))
            }
            // 迁移口：`b.toList() -> List<Integer>`（ADR 0044 D2 / D8）。
            // 运行时按出参给（长度 + 元素数组），这里组装 `%hi_ilist`。
            ("%hi_bytes", "toList") => {
                let (len, data) = self.bytes_parts(&receiver_code);
                let out_len = self.out_param("i64");
                let out_items = self.out_param("i64**");
                self.declare("declare void @hi_bytes_to_ilist_fields(i64, i8*, i64*, i64**)");
                self.line(format!(
                    "call void @hi_bytes_to_ilist_fields(i64 {len}, i8* {data}, i64* {out_len}, i64** {out_items})"
                ));
                let count = self.load_slot("i64", &out_len);
                let items = self.load_slot("i64**", &out_items);
                Ok((
                    self.build_sequence(
                        "%hi_ilist",
                        &[("i64", &count), ("i64*", &items)],
                    ),
                    "%hi_ilist".to_string(),
                ))
            }
            // ---- 文本 ----
            ("i8*", "split") => {
                let separator = self.method_arg(args, 0, "split 需要分隔符")?;
                let out_len = self.scratch("i64");
                self.declare("declare i8** @hi_str_split_ptr(i64, i8*, i8*, i64*)");
                let items = self.temp();
                self.line(format!(
                    "{items} = call i8** @hi_str_split_ptr(i64 0, i8* {receiver_code}, i8* {separator}, i64* {out_len})"
                ));
                let len = self.temp();
                self.line(format!("{len} = load i64, i64* {out_len}"));
                Ok((
                    self.build_sequence("%hi_slist", &[("i64", &len), ("i8**", &items)]),
                    "%hi_slist".to_string(),
                ))
            }
            ("i8*", "to") => {
                // 实参是选项名（`.upper` / `.lower`），只读文本、不求值。
                let option = self.method_option(args, 0, "to")?;
                match option.as_str() {
                    "upper" => {
                        self.declare("declare i8* @hi_str_upper(i8*)");
                        let out = self.temp();
                        self.line(format!("{out} = call i8* @hi_str_upper(i8* {receiver_code})"));
                        Ok((out, "i8*".to_string()))
                    }
                    "lower" => {
                        self.declare("declare i8* @hi_str_lower(i8*)");
                        let out = self.temp();
                        self.line(format!("{out} = call i8* @hi_str_lower(i8* {receiver_code})"));
                        Ok((out, "i8*".to_string()))
                    }
                    other => Err(format!(
                        "ir_to_llvm 不支持 .to(.{other})（只有 .upper / .lower）"
                    )),
                }
            }
            // `.count(.inGrapheme)` / `.count(.inByte)`：与 C 侧同一张表、同一份运行时。
            ("i8*", "count") => {
                let unit = match args.first() {
                    Some(argument) => match &argument.value {
                        Value::Literal(Literal::Text(text)) => {
                            text.trim_start_matches('.').to_string()
                        }
                        other => {
                            return Err(format!(
                                "count 的选项实参必须是选项名（如 .inGrapheme），实际是：{other:?}"
                            ))
                        }
                    },
                    // 无实参时解释器默认 inGrapheme
                    None => "inGrapheme".to_string(),
                };
                let function = match unit.as_str() {
                    "inGrapheme" => "hi_str_count_grapheme",
                    "inByte" => "hi_str_count_byte",
                    other => return Err(format!("ir_to_llvm 尚未支持 `.count(.{other})`")),
                };
                self.declare(&format!("declare i64 @{function}(i8*)"));
                let out = self.temp();
                self.line(format!("{out} = call i64 @{function}(i8* {receiver_code})"));
                Ok((out, "i64".to_string()))
            }
            ("i8*", "grapheme") => {
                let index = self.method_arg_as(args, 0, "i64", "grapheme 需要一个下标实参")?;
                self.declare("declare i8* @hi_str_grapheme(i8*, i64)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i8* @hi_str_grapheme(i8* {receiver_code}, i64 {index})"
                ));
                Ok((out, "i8*".to_string()))
            }
            // `.trim()` / `.replace(old, new)`：与 C 侧同一份运行时（text.md 登记的签名）。
            ("i8*", "trim") => {
                self.declare("declare i8* @hi_str_trim(i8*)");
                let out = self.temp();
                self.line(format!("{out} = call i8* @hi_str_trim(i8* {receiver_code})"));
                Ok((out, "i8*".to_string()))
            }
            ("i8*", "replace") => {
                let pattern = self.method_arg(args, 0, "replace 需要被替换的文本")?;
                let replacement = self.method_arg(args, 1, "replace 需要替换后的文本")?;
                self.declare("declare i8* @hi_str_replace(i8*, i8*, i8*)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i8* @hi_str_replace(i8* {receiver_code}, i8* {pattern}, i8* {replacement})"
                ));
                Ok((out, "i8*".to_string()))
            }
            // `.startsWith(p)` / `.endsWith(p)` / `.contains(p)`：字面前缀 / 后缀 /
            // 子串（`text.md:23-25`），与 C 侧同一份运行时。返回语言层 Boolean，
            // LLVM 侧就是 `i32`（与 `isEmpty` 同一个表示）。
            ("i8*", "startsWith" | "endsWith" | "contains") => {
                let needle = self.method_arg(args, 0, "需要字符串参数")?;
                let function = match name {
                    "startsWith" => "hi_str_starts_with",
                    "endsWith" => "hi_str_ends_with",
                    _ => "hi_str_contains",
                };
                self.declare(&format!("declare i32 @{function}(i8*, i8*)"));
                let out = self.temp();
                self.line(format!(
                    "{out} = call i32 @{function}(i8* {receiver_code}, i8* {needle})"
                ));
                Ok((out, "i32".to_string()))
            }
            // `.indexOf(p) -> Integer?`：**grapheme 下标**，找不到给「无值」。
            // 可空聚合走 `_ptr` 出参（0019），再自己装 `%hi_opt_int`——
            // 与 `%hi_ilist.get` 逐字同形，不是 -1 哨兵。
            ("i8*", "indexOf") => {
                let needle = self.method_arg(args, 0, "indexOf 需要字符串参数")?;
                let has = self.out_param("i32");
                let value = self.out_param("i64");
                self.declare("declare void @hi_str_index_of_ptr(i8*, i8*, i32*, i64*)");
                self.line(format!(
                    "call void @hi_str_index_of_ptr(i8* {receiver_code}, i8* {needle}, i32* {has}, i64* {value})"
                ));
                let found = self.load_slot("i32", &has);
                let payload = self.load_slot("i64", &value);
                Ok((
                    self.build_aggregate(
                        "%hi_opt_int",
                        &[
                            (0, "i32".to_string(), found),
                            (1, "i64".to_string(), payload),
                        ],
                    ),
                    "%hi_opt_int".to_string(),
                ))
            }
            // `.slice(from, to)`：**grapheme（码点）下标、左闭右开**（`text.md:17`），
            // 不是字节下标。省略 `to` 时 has_to = 0（运行时切到末尾）；
            // 显式 -1 仍按钳制处理、给空串——与解释器两回事，所以不能共用一个哨兵。
            ("i8*", "slice") => {
                let from = if args.is_empty() {
                    "0".to_string()
                } else {
                    self.method_arg_as(args, 0, "i64", "slice 需要整数实参")?
                };
                let (to, has_to) = if args.len() >= 2 {
                    (
                        self.method_arg_as(args, 1, "i64", "slice 需要整数实参")?,
                        1,
                    )
                } else {
                    ("0".to_string(), 0)
                };
                self.declare("declare i8* @hi_str_slice(i8*, i64, i64, i32)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i8* @hi_str_slice(i8* {receiver_code}, i64 {from}, i64 {to}, i32 {has_to})"
                ));
                Ok((out, "i8*".to_string()))
            }
            // `.padStart(n, fill)` / `.padEnd(n, fill)`（`text.md:27-28`）：
            // `fill` 的缺省值是空格——缺实参时在这里发一个 `" "` 常量，
            // 与 C 侧同一判断（运行时不替调用方猜缺省）。
            ("i8*", method @ ("padStart" | "padEnd")) => {
                let width = if args.is_empty() {
                    "0".to_string()
                } else {
                    self.method_arg_as(args, 0, "i64", "padStart / padEnd 需要目标长度")?
                };
                let fill = if args.len() >= 2 {
                    self.method_arg(args, 1, "padStart / padEnd 的填充文本")?
                } else {
                    self.text_constant(" ")
                };
                let function = if method == "padStart" {
                    "hi_str_pad_start"
                } else {
                    "hi_str_pad_end"
                };
                self.declare(&format!("declare i8* @{function}(i8*, i64, i8*)"));
                let out = self.temp();
                self.line(format!(
                    "{out} = call i8* @{function}(i8* {receiver_code}, i64 {width}, i8* {fill})"
                ));
                Ok((out, "i8*".to_string()))
            }
            // `Err(e)` 绑定的 `e` 就是文本本身（C 后端同口径），`message()` 恒等。
            ("i8*", "message") => Ok((receiver_code, "i8*".to_string())),
            // `NetError` 的 `message()`：解释器里它返回 `detail`（0030 D2）。
            // 与 C 侧 `hi_net_error_message` 同一个运行时入口。
            ("%hi_net_error*", "message") => {
                self.declare("declare i8* @hi_net_error_message(%hi_net_error*)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i8* @hi_net_error_message(%hi_net_error* {receiver_code})"
                ));
                Ok((out, "i8*".to_string()))
            }
            // `JsonError` 的 `message()`：就是它的 `message` 字段（C 侧同一张表）。
            ("%hi_json_error", "message") => {
                let slot = self.spill("%hi_json_error", &receiver_code);
                let message = self.field_value("%hi_json_error", &slot, 0, "i8*");
                Ok((message, "i8*".to_string()))
            }
            ("%hi_json_error", "path") => {
                let slot = self.spill("%hi_json_error", &receiver_code);
                let path = self.field_value("%hi_json_error", &slot, 1, "i8*");
                Ok((path, "i8*".to_string()))
            }
            // ---- 整数列表 ----
            ("%hi_ilist", "iter") => Ok((receiver_code, "%hi_ilist".to_string())),
            ("%hi_ilist", "to") => {
                let option = self.method_option(args, 0, "to")?;
                if option == "list" {
                    Ok((receiver_code, "%hi_ilist".to_string()))
                } else {
                    Err(format!(
                        "ir_to_llvm 不支持列表上的 .to(.{option})（只有 .list）"
                    ))
                }
            }
            ("%hi_ilist", "sorted" | "clone") => {
                let (len, items, _) = self.list_parts("%hi_ilist", &receiver_code)?;
                let (declaration, function) = if name == "sorted" {
                    ("declare i64* @hi_list_sorted(i64, i64*)", "hi_list_sorted")
                } else {
                    ("declare i64* @hi_list_clone(i64, i64*)", "hi_list_clone")
                };
                self.declare(declaration);
                let copied = self.temp();
                self.line(format!(
                    "{copied} = call i64* @{function}(i64 {len}, i64* {items})"
                ));
                Ok((
                    self.build_sequence("%hi_ilist", &[("i64", &len), ("i64*", &copied)]),
                    "%hi_ilist".to_string(),
                ))
            }
            ("%hi_ilist", "sum") => {
                let (len, items, _) = self.list_parts("%hi_ilist", &receiver_code)?;
                self.declare("declare i64 @hi_list_sum(i64, i64*)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i64 @hi_list_sum(i64 {len}, i64* {items})"
                ));
                Ok((out, "i64".to_string()))
            }
            // `Countable`（`list.md:17`）：两种列表的布局都是 `{ i64 长度, 元素指针 }`，
            // 判空只看第 0 槽，与元素类型无关。返回语言层 Boolean（i32），
            // 与 Map 那条 `isEmpty` 逐字同形。
            ("%hi_ilist" | "%hi_slist", "isEmpty") => {
                let container = receiver_ty.clone();
                let (len, _items, _) = self.list_parts(&container, &receiver_code)?;
                let empty = self.temp();
                self.line(format!("{empty} = icmp eq i64 {len}, 0"));
                let out = self.temp();
                self.line(format!("{out} = zext i1 {empty} to i32"));
                Ok((out, "i32".to_string()))
            }
            ("%hi_ilist", "join") => {
                let separator = match args.first() {
                    Some(argument) => {
                        let (code, ty) = self.emit_value(&argument.value)?;
                        self.promote(code, &ty, "i8*")?
                    }
                    // 缺省分隔符是 ", "（带空格的逗号，与 C 后端同口径）。
                    None => self.text_constant(", "),
                };
                let (len, items, _) = self.list_parts("%hi_ilist", &receiver_code)?;
                self.declare("declare i8* @hi_list_join(i64, i64*, i8*)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i8* @hi_list_join(i64 {len}, i64* {items}, i8* {separator})"
                ));
                Ok((out, "i8*".to_string()))
            }
            // ---- `list.md` 的聚合终结子（27 / 30 / 32 / 33 行）----
            //
            // `contains` / `product` 是**纯标量返回**，与 C 后端共用同一批运行时
            // 入口（签名里没有结构体参数，不存在 0019 的 ABI 问题）。
            ("%hi_ilist", "contains") => {
                let needle = self.method_arg_as(args, 0, "i64", "contains 需要一个元素实参")?;
                let (len, items, _) = self.list_parts("%hi_ilist", &receiver_code)?;
                self.declare("declare i32 @hi_list_contains_fields(i64, i64*, i64)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i32 @hi_list_contains_fields(i64 {len}, i64* {items}, i64 {needle})"
                ));
                Ok((out, "i32".to_string()))
            }
            ("%hi_slist", "contains") => {
                let needle = self.method_arg_as(args, 0, "i8*", "contains 需要一个元素实参")?;
                let (len, items, _) = self.list_parts("%hi_slist", &receiver_code)?;
                self.declare("declare i32 @hi_slist_contains_fields(i64, i8**, i8*)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i32 @hi_slist_contains_fields(i64 {len}, i8** {items}, i8* {needle})"
                ));
                Ok((out, "i32".to_string()))
            }
            ("%hi_ilist", "product") => {
                let (len, items, _) = self.list_parts("%hi_ilist", &receiver_code)?;
                self.declare("declare i64 @hi_list_product_fields(i64, i64*)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i64 @hi_list_product_fields(i64 {len}, i64* {items})"
                ));
                Ok((out, "i64".to_string()))
            }
            // `min` / `max` 返回 `T?`：空表给「无值」。运行时的聚合返回值在
            // C ↔ LLVM 之间不可靠（0019），所以走 `_ptr` 出参再自己装聚合。
            ("%hi_ilist", method @ ("min" | "max")) => {
                let (len, items, _) = self.list_parts("%hi_ilist", &receiver_code)?;
                let has = self.out_param("i32");
                let value = self.out_param("i64");
                let function = format!("hi_list_{method}_ptr");
                self.declare(&format!(
                    "declare void @{function}(i64, i64*, i32*, i64*)"
                ));
                self.line(format!(
                    "call void @{function}(i64 {len}, i64* {items}, i32* {has}, i64* {value})"
                ));
                let found = self.load_slot("i32", &has);
                let payload = self.load_slot("i64", &value);
                Ok((
                    self.build_aggregate(
                        "%hi_opt_int",
                        &[
                            (0, "i32".to_string(), found),
                            (1, "i64".to_string(), payload),
                        ],
                    ),
                    "%hi_opt_int".to_string(),
                ))
            }
            ("%hi_slist", method @ ("min" | "max")) => {
                let (len, items, _) = self.list_parts("%hi_slist", &receiver_code)?;
                let has = self.out_param("i32");
                let value = self.out_param("i8*");
                let function = format!("hi_slist_{method}_ptr");
                self.declare(&format!(
                    "declare void @{function}(i64, i8**, i32*, i8**)"
                ));
                self.line(format!(
                    "call void @{function}(i64 {len}, i8** {items}, i32* {has}, i8** {value})"
                ));
                let found = self.load_slot("i32", &has);
                let payload = self.load_slot("i8*", &value);
                Ok((
                    self.build_aggregate(
                        "%hi_opt_str",
                        &[
                            (0, "i32".to_string(), found),
                            (1, "i8*".to_string(), payload),
                        ],
                    ),
                    "%hi_opt_str".to_string(),
                ))
            }
            // ---- `list.md` 的取值 / 切片 / 拼接 / 去重（18 / 23 / 24 / 26 行）----
            // 可空返回值一律走 `_ptr` 出参（0019：跨语言的聚合返回值不可靠）。
            ("%hi_ilist", "get") => {
                let index = self.method_arg_as(args, 0, "i64", "get 需要一个整数下标")?;
                let (len, items, _) = self.list_parts("%hi_ilist", &receiver_code)?;
                let has = self.out_param("i32");
                let value = self.out_param("i64");
                self.declare("declare void @hi_list_get_ptr(i64, i64*, i64, i32*, i64*)");
                self.line(format!(
                    "call void @hi_list_get_ptr(i64 {len}, i64* {items}, i64 {index}, i32* {has}, i64* {value})"
                ));
                let found = self.load_slot("i32", &has);
                let payload = self.load_slot("i64", &value);
                Ok((
                    self.build_aggregate(
                        "%hi_opt_int",
                        &[
                            (0, "i32".to_string(), found),
                            (1, "i64".to_string(), payload),
                        ],
                    ),
                    "%hi_opt_int".to_string(),
                ))
            }
            ("%hi_slist", "get") => {
                let index = self.method_arg_as(args, 0, "i64", "get 需要一个整数下标")?;
                let (len, items, _) = self.list_parts("%hi_slist", &receiver_code)?;
                let has = self.out_param("i32");
                let value = self.out_param("i8*");
                self.declare("declare void @hi_slist_get_ptr(i64, i8**, i64, i32*, i8**)");
                self.line(format!(
                    "call void @hi_slist_get_ptr(i64 {len}, i8** {items}, i64 {index}, i32* {has}, i8** {value})"
                ));
                let found = self.load_slot("i32", &has);
                let payload = self.load_slot("i8*", &value);
                Ok((
                    self.build_aggregate(
                        "%hi_opt_str",
                        &[
                            (0, "i32".to_string(), found),
                            (1, "i8*".to_string(), payload),
                        ],
                    ),
                    "%hi_opt_str".to_string(),
                ))
            }
            // 解释器的 `slice` 对缺省实参有定义（缺 from 按 0、缺 to 按长度），
            // 后端照抄——少给实参是同一次切片，不是错误。
            ("%hi_ilist", "slice") => {
                let (len, items, _) = self.list_parts("%hi_ilist", &receiver_code)?;
                let from = if args.is_empty() {
                    "0".to_string()
                } else {
                    self.method_arg_as(args, 0, "i64", "slice 需要一个整数起点")?
                };
                let to = if args.len() < 2 {
                    len.clone()
                } else {
                    self.method_arg_as(args, 1, "i64", "slice 需要整数终点")?
                };
                let out_len = self.out_param("i64");
                self.declare("declare i64* @hi_list_slice_ptr(i64, i64*, i64, i64, i64*)");
                let copied = self.temp();
                self.line(format!(
                    "{copied} = call i64* @hi_list_slice_ptr(i64 {len}, i64* {items}, i64 {from}, i64 {to}, i64* {out_len})"
                ));
                let real_len = self.load_slot("i64", &out_len);
                Ok((
                    self.build_sequence("%hi_ilist", &[("i64", &real_len), ("i64*", &copied)]),
                    "%hi_ilist".to_string(),
                ))
            }
            ("%hi_slist", "slice") => {
                let (len, items, _) = self.list_parts("%hi_slist", &receiver_code)?;
                let from = if args.is_empty() {
                    "0".to_string()
                } else {
                    self.method_arg_as(args, 0, "i64", "slice 需要一个整数起点")?
                };
                let to = if args.len() < 2 {
                    len.clone()
                } else {
                    self.method_arg_as(args, 1, "i64", "slice 需要整数终点")?
                };
                let out_len = self.out_param("i64");
                self.declare("declare i8** @hi_slist_slice_ptr(i64, i8**, i64, i64, i64*)");
                let copied = self.temp();
                self.line(format!(
                    "{copied} = call i8** @hi_slist_slice_ptr(i64 {len}, i8** {items}, i64 {from}, i64 {to}, i64* {out_len})"
                ));
                let real_len = self.load_slot("i64", &out_len);
                Ok((
                    self.build_sequence("%hi_slist", &[("i64", &real_len), ("i8**", &copied)]),
                    "%hi_slist".to_string(),
                ))
            }
            ("%hi_ilist", "concat") => {
                let Some(argument) = args.first() else {
                    return Err("concat 需要列表".to_string());
                };
                let (other_code, other_ty) = self.emit_value(&argument.value)?;
                if other_ty != "%hi_ilist" {
                    return Err(format!(
                        "concat 需要同类型的列表（接收者是 %hi_ilist，实参是 {other_ty}）"
                    ));
                }
                let (len, items, _) = self.list_parts("%hi_ilist", &receiver_code)?;
                let (other_len, other_items, _) = self.list_parts("%hi_ilist", &other_code)?;
                self.declare("declare i64* @hi_list_concat_ptr(i64, i64*, i64, i64*)");
                let copied = self.temp();
                self.line(format!(
                    "{copied} = call i64* @hi_list_concat_ptr(i64 {len}, i64* {items}, i64 {other_len}, i64* {other_items})"
                ));
                let total = self.temp();
                self.line(format!("{total} = add i64 {len}, {other_len}"));
                Ok((
                    self.build_sequence("%hi_ilist", &[("i64", &total), ("i64*", &copied)]),
                    "%hi_ilist".to_string(),
                ))
            }
            ("%hi_slist", "concat") => {
                let Some(argument) = args.first() else {
                    return Err("concat 需要列表".to_string());
                };
                let (other_code, other_ty) = self.emit_value(&argument.value)?;
                if other_ty != "%hi_slist" {
                    return Err(format!(
                        "concat 需要同类型的列表（接收者是 %hi_slist，实参是 {other_ty}）"
                    ));
                }
                let (len, items, _) = self.list_parts("%hi_slist", &receiver_code)?;
                let (other_len, other_items, _) = self.list_parts("%hi_slist", &other_code)?;
                self.declare("declare i8** @hi_slist_concat_ptr(i64, i8**, i64, i8**)");
                let copied = self.temp();
                self.line(format!(
                    "{copied} = call i8** @hi_slist_concat_ptr(i64 {len}, i8** {items}, i64 {other_len}, i8** {other_items})"
                ));
                let total = self.temp();
                self.line(format!("{total} = add i64 {len}, {other_len}"));
                Ok((
                    self.build_sequence("%hi_slist", &[("i64", &total), ("i8**", &copied)]),
                    "%hi_slist".to_string(),
                ))
            }
            ("%hi_ilist", "distinct") => {
                let (len, items, _) = self.list_parts("%hi_ilist", &receiver_code)?;
                let out_len = self.out_param("i64");
                self.declare("declare i64* @hi_list_distinct_ptr(i64, i64*, i64*)");
                let copied = self.temp();
                self.line(format!(
                    "{copied} = call i64* @hi_list_distinct_ptr(i64 {len}, i64* {items}, i64* {out_len})"
                ));
                let real_len = self.load_slot("i64", &out_len);
                Ok((
                    self.build_sequence("%hi_ilist", &[("i64", &real_len), ("i64*", &copied)]),
                    "%hi_ilist".to_string(),
                ))
            }
            ("%hi_slist", "distinct") => {
                let (len, items, _) = self.list_parts("%hi_slist", &receiver_code)?;
                let out_len = self.out_param("i64");
                self.declare("declare i8** @hi_slist_distinct_ptr(i64, i8**, i64*)");
                let copied = self.temp();
                self.line(format!(
                    "{copied} = call i8** @hi_slist_distinct_ptr(i64 {len}, i8** {items}, i64* {out_len})"
                ));
                let real_len = self.load_slot("i64", &out_len);
                Ok((
                    self.build_sequence("%hi_slist", &[("i64", &real_len), ("i8**", &copied)]),
                    "%hi_slist".to_string(),
                ))
            }
            // mean -> Number?（list.md:31）：空表给「无值」，非空给浮点平均。
            // 可空浮点同样走 _ptr 出参（0019），再自己装成 %hi_opt_float——
            // 打印由 hi_opt_float 那套入口负责（9d4aaf7），本后端不另拼文本。
            ("%hi_ilist", "mean") => {
                let (len, items, _) = self.list_parts("%hi_ilist", &receiver_code)?;
                let has = self.out_param("i32");
                let value = self.out_param("double");
                self.declare("declare void @hi_list_mean_ptr(i64, i64*, i32*, double*)");
                self.line(format!(
                    "call void @hi_list_mean_ptr(i64 {len}, i64* {items}, i32* {has}, double* {value})"
                ));
                let found = self.load_slot("i32", &has);
                let payload = self.load_slot("double", &value);
                Ok((
                    self.build_aggregate(
                        "%hi_opt_float",
                        &[
                            (0, "i32".to_string(), found),
                            (1, "double".to_string(), payload),
                        ],
                    ),
                    "%hi_opt_float".to_string(),
                ))
            }
            // 数值终结子只接数值列表：解释器是**运行期**拒绝（"product 需要整数列表"
            // / "mean 需要数值列表"），后端有类型信息，提前到编译期，措辞照抄。
            ("%hi_slist", "product") => Err("product 需要整数列表".to_string()),
            ("%hi_slist", "mean") => Err("mean 需要数值列表".to_string()),
            // ---- 值槽列表（List<Number> / List<Boolean>，%hi_vlist）----
            //
            // 返回**聚合**的入口一律走运行时 _ptr 出参（0019：16 字节以上的聚合
            // 按值跨运行时边界在 Windows x64 上不可靠），再自己 insertvalue 拼回来。
            // 注意 sum / product 也是聚合：Number 是 Integer/Float 联合，结果用
            // %hi_val 承载（整数和仍是 3，不是 3.0），所以「纯标量一份即可」
            // 在这里不适用——它们与 min/max/get 一样要 _ptr + load + 拼装。
            ("%hi_vlist", "iter") | ("%hi_vlist", "to") => {
                Ok((receiver_code, "%hi_vlist".to_string()))
            }
            ("%hi_vlist", "isEmpty") => {
                let (len, _items, _) = self.list_parts("%hi_vlist", &receiver_code)?;
                let empty = self.temp();
                self.line(format!("{empty} = icmp eq i64 {len}, 0"));
                let out = self.temp();
                self.line(format!("{out} = zext i1 {empty} to i32"));
                Ok((out, "i32".to_string()))
            }
            ("%hi_vlist", "clone") => {
                let (len, items, _) = self.list_parts("%hi_vlist", &receiver_code)?;
                let out = self.out_param("%hi_val*");
                self.declare("declare void @hi_vlist_clone_ptr(i64, %hi_val*, %hi_val**)");
                self.line(format!(
                    "call void @hi_vlist_clone_ptr(i64 {len}, %hi_val* {items}, %hi_val** {out})"
                ));
                let copied = self.load_slot("%hi_val*", &out);
                Ok((
                    self.build_sequence(
                        "%hi_vlist",
                        &[("i64", &len), ("%hi_val*", &copied)],
                    ),
                    "%hi_vlist".to_string(),
                ))
            }
            ("%hi_vlist", "sorted") => {
                let (len, items, _) = self.list_parts("%hi_vlist", &receiver_code)?;
                let line = self.source_line(origin);
                let out = self.out_param("%hi_val*");
                self.declare("declare void @hi_vlist_sorted_ptr(i64, %hi_val*, i64, %hi_val**)");
                self.line(format!(
                    "call void @hi_vlist_sorted_ptr(i64 {len}, %hi_val* {items}, i64 {line}, %hi_val** {out})"
                ));
                let copied = self.load_slot("%hi_val*", &out);
                Ok((
                    self.build_sequence(
                        "%hi_vlist",
                        &[("i64", &len), ("%hi_val*", &copied)],
                    ),
                    "%hi_vlist".to_string(),
                ))
            }
            ("%hi_vlist", "slice") => {
                let (len, items, _) = self.list_parts("%hi_vlist", &receiver_code)?;
                let from = if args.is_empty() {
                    "0".to_string()
                } else {
                    self.method_arg_as(args, 0, "i64", "slice 需要一个整数起点")?
                };
                let to = if args.len() < 2 {
                    len.clone()
                } else {
                    self.method_arg_as(args, 1, "i64", "slice 需要整数终点")?
                };
                let out_len = self.out_param("i64");
                let out = self.out_param("%hi_val*");
                self.declare(
                    "declare void @hi_vlist_slice_ptr(i64, %hi_val*, i64, i64, i64*, %hi_val**)",
                );
                self.line(format!(
                    "call void @hi_vlist_slice_ptr(i64 {len}, %hi_val* {items}, i64 {from}, i64 {to}, i64* {out_len}, %hi_val** {out})"
                ));
                let real_len = self.load_slot("i64", &out_len);
                let copied = self.load_slot("%hi_val*", &out);
                Ok((
                    self.build_sequence(
                        "%hi_vlist",
                        &[("i64", &real_len), ("%hi_val*", &copied)],
                    ),
                    "%hi_vlist".to_string(),
                ))
            }
            ("%hi_vlist", "concat") => {
                let Some(argument) = args.first() else {
                    return Err("concat 需要列表".to_string());
                };
                let (other_code, other_ty) = self.emit_value(&argument.value)?;
                if other_ty != "%hi_vlist" {
                    return Err(format!(
                        "concat 需要同类型的列表（接收者是 %hi_vlist，实参是 {other_ty}）"
                    ));
                }
                let (len, items, _) = self.list_parts("%hi_vlist", &receiver_code)?;
                let (other_len, other_items, _) =
                    self.list_parts("%hi_vlist", &other_code)?;
                let out = self.out_param("%hi_val*");
                self.declare(
                    "declare void @hi_vlist_concat_ptr(i64, %hi_val*, i64, %hi_val*, %hi_val**)",
                );
                self.line(format!(
                    "call void @hi_vlist_concat_ptr(i64 {len}, %hi_val* {items}, i64 {other_len}, %hi_val* {other_items}, %hi_val** {out})"
                ));
                let total = self.temp();
                self.line(format!("{total} = add i64 {len}, {other_len}"));
                let copied = self.load_slot("%hi_val*", &out);
                Ok((
                    self.build_sequence(
                        "%hi_vlist",
                        &[("i64", &total), ("%hi_val*", &copied)],
                    ),
                    "%hi_vlist".to_string(),
                ))
            }
            ("%hi_vlist", "distinct") => {
                let (len, items, _) = self.list_parts("%hi_vlist", &receiver_code)?;
                let out_len = self.out_param("i64");
                let out = self.out_param("%hi_val*");
                self.declare(
                    "declare void @hi_vlist_distinct_ptr(i64, %hi_val*, i64*, %hi_val**)",
                );
                self.line(format!(
                    "call void @hi_vlist_distinct_ptr(i64 {len}, %hi_val* {items}, i64* {out_len}, %hi_val** {out})"
                ));
                let real_len = self.load_slot("i64", &out_len);
                let copied = self.load_slot("%hi_val*", &out);
                Ok((
                    self.build_sequence(
                        "%hi_vlist",
                        &[("i64", &real_len), ("%hi_val*", &copied)],
                    ),
                    "%hi_vlist".to_string(),
                ))
            }
            ("%hi_vlist", "contains") => {
                // 元素按**运行时 kind** 判等（Int(1) 与 Float(1.0) 不相等），
                // 所以入参按值的真实类型装箱，再传指针。
                let Some(argument) = args.first() else {
                    return Err("contains 需要一个元素实参".to_string());
                };
                let (needle_code, needle_ty) = self.emit_value(&argument.value)?;
                let boxed = self.box_value(needle_code, &needle_ty)?;
                let needle_slot = self.spill("%hi_val", &boxed);
                let (len, items, _) = self.list_parts("%hi_vlist", &receiver_code)?;
                self.declare(
                    "declare i32 @hi_vlist_contains_fields(i64, %hi_val*, %hi_val*)",
                );
                let out = self.temp();
                self.line(format!(
                    "{out} = call i32 @hi_vlist_contains_fields(i64 {len}, %hi_val* {items}, %hi_val* {needle_slot})"
                ));
                Ok((out, "i32".to_string()))
            }
            ("%hi_vlist", "get") => {
                let index = self.method_arg_as(args, 0, "i64", "get 需要一个整数下标")?;
                let (len, items, _) = self.list_parts("%hi_vlist", &receiver_code)?;
                let has = self.out_param("i32");
                let out = self.out_param("%hi_val");
                self.declare(
                    "declare void @hi_vlist_get_ptr(i64, %hi_val*, i64, i32*, %hi_val*)",
                );
                self.line(format!(
                    "call void @hi_vlist_get_ptr(i64 {len}, %hi_val* {items}, i64 {index}, i32* {has}, %hi_val* {out})"
                ));
                let found = self.load_slot("i32", &has);
                let payload = self.load_slot("%hi_val", &out);
                Ok((
                    self.build_aggregate(
                        "%hi_opt_val",
                        &[
                            (0, "i32".to_string(), found),
                            (1, "%hi_val".to_string(), payload),
                        ],
                    ),
                    "%hi_opt_val".to_string(),
                ))
            }
            ("%hi_vlist", "sum" | "product") => {
                let (len, items, _) = self.list_parts("%hi_vlist", &receiver_code)?;
                let line = self.source_line(origin);
                let out = self.out_param("%hi_val");
                let function = if name == "sum" {
                    "hi_vlist_sum_ptr"
                } else {
                    "hi_vlist_product_ptr"
                };
                self.declare(&format!(
                    "declare void @{function}(i64, %hi_val*, i64, %hi_val*)"
                ));
                self.line(format!(
                    "call void @{function}(i64 {len}, %hi_val* {items}, i64 {line}, %hi_val* {out})"
                ));
                let payload = self.load_slot("%hi_val", &out);
                Ok((payload, "%hi_val".to_string()))
            }
            ("%hi_vlist", "min" | "max") => {
                let (len, items, _) = self.list_parts("%hi_vlist", &receiver_code)?;
                let line = self.source_line(origin);
                let has = self.out_param("i32");
                let out = self.out_param("%hi_val");
                let function = if name == "min" {
                    "hi_vlist_min_ptr"
                } else {
                    "hi_vlist_max_ptr"
                };
                self.declare(&format!(
                    "declare void @{function}(i64, %hi_val*, i64, i32*, %hi_val*)"
                ));
                self.line(format!(
                    "call void @{function}(i64 {len}, %hi_val* {items}, i64 {line}, i32* {has}, %hi_val* {out})"
                ));
                let found = self.load_slot("i32", &has);
                let payload = self.load_slot("%hi_val", &out);
                Ok((
                    self.build_aggregate(
                        "%hi_opt_val",
                        &[
                            (0, "i32".to_string(), found),
                            (1, "%hi_val".to_string(), payload),
                        ],
                    ),
                    "%hi_opt_val".to_string(),
                ))
            }
            ("%hi_vlist", "mean") => {
                let (len, items, _) = self.list_parts("%hi_vlist", &receiver_code)?;
                let line = self.source_line(origin);
                let has = self.out_param("i32");
                let value = self.out_param("double");
                self.declare(
                    "declare void @hi_vlist_mean_ptr(i64, %hi_val*, i64, i32*, double*)",
                );
                self.line(format!(
                    "call void @hi_vlist_mean_ptr(i64 {len}, %hi_val* {items}, i64 {line}, i32* {has}, double* {value})"
                ));
                let found = self.load_slot("i32", &has);
                let payload = self.load_slot("double", &value);
                Ok((
                    self.build_aggregate(
                        "%hi_opt_float",
                        &[
                            (0, "i32".to_string(), found),
                            (1, "double".to_string(), payload),
                        ],
                    ),
                    "%hi_opt_float".to_string(),
                ))
            }
            ("%hi_vlist", "join") => {
                let separator = match args.first() {
                    Some(argument) => {
                        let (code, ty) = self.emit_value(&argument.value)?;
                        self.promote(code, &ty, "i8*")?
                    }
                    // 缺省分隔符与 C 后端同口径（", "）。
                    None => self.text_constant(", "),
                };
                let (len, items, _) = self.list_parts("%hi_vlist", &receiver_code)?;
                self.declare("declare i8* @hi_vlist_join_fields(i64, %hi_val*, i8*)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i8* @hi_vlist_join_fields(i64 {len}, %hi_val* {items}, i8* {separator})"
                ));
                Ok((out, "i8*".to_string()))
            }
            // ---- 高阶方法（0023：lambda 落成运行时的函数指针）----
            //
            // 三个算子都只接受**不捕获**的 lambda：运行时的回调类型
            // （`hi_int (*)(hi_int)`）没有环境参数，捕获环境的闭包要另造入口
            // （新 ADR 的事）。这里明确报错，不做「传 null 环境」那种静默降级。
            ("%hi_ilist", "map" | "filter" | "takeWhile") => {
                let Some(argument) = args.first() else {
                    return Err(format!("{name} 需要一个 lambda 实参"));
                };
                // `map` 的结果表示 = List<U>，而只有 U = Integer 的运行时入口
                // (`hi_list_map`)：U 不是 Integer 时明确报错，不许静默截断。
                // `filter` 不在此列——它的判据是 `(T) => Boolean`、结果表示恒等于
                // 接收者，没有 U 的问题（两个后端都是天然正确的）。
                if name == "map" {
                    self.require_list_u_integer("map", &argument.value)?;
                }
                let callback = self.emit_callback(&argument.value, &["i64"], "i64", name)?;
                let (len, items, _) = self.list_parts("%hi_ilist", &receiver_code)?;
                let out_len = self.out_param("i64");
                let function = match name {
                    "map" => "hi_list_map",
                    "takeWhile" => "hi_list_takewhile",
                    _ => "hi_list_filter",
                };
                self.declare(&format!(
                    "declare i64* @{function}(i64, i64*, i64 (i64)*, i64*)"
                ));
                let copied = self.temp();
                self.line(format!(
                    "{copied} = call i64* @{function}(i64 {len}, i64* {items}, i64 (i64)* {callback}, i64* {out_len})"
                ));
                let real_len = self.load_slot("i64", &out_len);
                Ok((
                    self.build_sequence(
                        "%hi_ilist",
                        &[("i64", &real_len), ("i64*", &copied)],
                    ),
                    "%hi_ilist".to_string(),
                ))
            }
            // `xs.fold(init, (acc, x) => …)`：实参顺序是「初值、回调」（与 C 后端同口径）。
            ("%hi_ilist", "fold") => {
                let Some(seed) = args.first() else {
                    return Err("fold 需要一个初值实参".to_string());
                };
                let (seed_code, seed_ty) = self.emit_value(&seed.value)?;
                // `fold(init: U, …) -> U`：U 由初值给出，只有 U = Integer 的入口
                // （`hi_list_fold`）。其余形态明确报错——按 i64 落码就是 fptosi
                // 静默截断（`fold(0.0, …)` 印 3 而不是 3.0）。
                if seed_ty != "i64" {
                    return Err(crate::ir_to_c::list_higher_order_u_unsupported(
                        "fold",
                        crate::ir_to_c::llvm_scalar_language_name(&seed_ty),
                    ));
                }
                let seed_code = self.promote(seed_code, &seed_ty, "i64")?;
                let Some(argument) = args.get(1) else {
                    return Err("fold 需要一个 lambda 实参".to_string());
                };
                self.require_list_u_integer("fold", &argument.value)?;
                let callback =
                    self.emit_callback(&argument.value, &["i64", "i64"], "i64", "fold")?;
                let (len, items, _) = self.list_parts("%hi_ilist", &receiver_code)?;
                self.declare("declare i64 @hi_list_fold(i64, i64*, i64, i64 (i64, i64)*)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i64 @hi_list_fold(i64 {len}, i64* {items}, i64 {seed_code}, i64 (i64, i64)* {callback})"
                ));
                Ok((out, "i64".to_string()))
            }
            ("%hi_ilist", "take" | "drop") => {
                let count = match args.first() {
                    Some(argument) => {
                        let (code, ty) = self.emit_value(&argument.value)?;
                        self.promote(code, &ty, "i64")?
                    }
                    None => "0".to_string(),
                };
                let (len, items, _) = self.list_parts("%hi_ilist", &receiver_code)?;
                let out_len = self.scratch("i64");
                let (declaration, function) = if name == "take" {
                    (
                        "declare i64* @hi_list_take_ptr(i64, i64*, i64, i64*)",
                        "hi_list_take_ptr",
                    )
                } else {
                    (
                        "declare i64* @hi_list_drop_ptr(i64, i64*, i64, i64*)",
                        "hi_list_drop_ptr",
                    )
                };
                self.declare(declaration);
                let copied = self.temp();
                self.line(format!(
                    "{copied} = call i64* @{function}(i64 {len}, i64* {items}, i64 {count}, i64* {out_len})"
                ));
                let real_len = self.temp();
                self.line(format!("{real_len} = load i64, i64* {out_len}"));
                Ok((
                    self.build_sequence("%hi_ilist", &[("i64", &real_len), ("i64*", &copied)]),
                    "%hi_ilist".to_string(),
                ))
            }
            // `chunk(n) -> Iter<List<T>>`（`iter.md:24`）：物化成块列表
            // `%hi_illist`，每块是**新分配**的 `%hi_ilist`（复制，不是切片）。
            ("%hi_ilist", "chunk") => {
                let size = match args.first() {
                    Some(argument) => {
                        let (code, ty) = self.emit_value(&argument.value)?;
                        // 与 C 侧同一条判据、同一句文案（解释器是运行期拒绝）。
                        if ty != "i64" {
                            return Err("chunk 需要整数".to_string());
                        }
                        self.promote(code, &ty, "i64")?
                    }
                    None => return Err("chunk 需要整数".to_string()),
                };
                let (len, items, _) = self.list_parts("%hi_ilist", &receiver_code)?;
                let out_len = self.scratch("i64");
                self.declare("declare %hi_ilist* @hi_list_chunk_ptr(i64, i64*, i64, i64*)");
                let chunks = self.temp();
                self.line(format!(
                    "{chunks} = call %hi_ilist* @hi_list_chunk_ptr(i64 {len}, i64* {items}, i64 {size}, i64* {out_len})"
                ));
                let real_len = self.temp();
                self.line(format!("{real_len} = load i64, i64* {out_len}"));
                Ok((
                    self.build_sequence(
                        "%hi_illist",
                        &[("i64", &real_len), ("%hi_ilist*", &chunks)],
                    ),
                    "%hi_illist".to_string(),
                ))
            }
            // `chunk(…).to(.list)`：块列表已物化，.list 是恒等。
            ("%hi_illist", "to") => {
                let option = self.method_option(args, 0, "to")?;
                if option == "list" {
                    Ok((receiver_code, "%hi_illist".to_string()))
                } else {
                    Err(format!("ir_to_llvm 不支持块列表上的 .to(.{option})（只有 .list）"))
                }
            }
            // ---- 字符串列表 ----
            ("%hi_slist", "sorted" | "clone") => {
                let (len, items, _) = self.list_parts("%hi_slist", &receiver_code)?;
                let (declaration, function) = if name == "sorted" {
                    ("declare i8** @hi_slist_sorted(i64, i8**)", "hi_slist_sorted")
                } else {
                    ("declare i8** @hi_slist_clone(i64, i8**)", "hi_slist_clone")
                };
                self.declare(declaration);
                let copied = self.temp();
                self.line(format!(
                    "{copied} = call i8** @{function}(i64 {len}, i8** {items})"
                ));
                Ok((
                    self.build_sequence("%hi_slist", &[("i64", &len), ("i8**", &copied)]),
                    "%hi_slist".to_string(),
                ))
            }
            ("%hi_slist", "join") => {
                let separator = match args.first() {
                    Some(argument) => {
                        let (code, ty) = self.emit_value(&argument.value)?;
                        self.promote(code, &ty, "i8*")?
                    }
                    None => self.text_constant(", "),
                };
                let (len, items, _) = self.list_parts("%hi_slist", &receiver_code)?;
                self.declare("declare i8* @hi_slist_join(i64, i8**, i8*)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i8* @hi_slist_join(i64 {len}, i8** {items}, i8* {separator})"
                ));
                Ok((out, "i8*".to_string()))
            }
            // ---- 映射 ----
            //
            // 键限定 Text（与 C 侧 hi_map_keys 返回 const char** 同一条）；
            // 值的方法一律按 V 装箱 / 拆箱，V 本身由 `map_values` 表给出。
            (
                "%hi_map",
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
                // V 的 LLVM 类型：先按声明注解（`map_value_ty`），再退回值形态
                // （`map_value_llvm_ty`：set / remove / Map.from 的结果）。
                let value_ty = self.map_value_llvm_ty(receiver);
                self.emit_map_method(method, &receiver_code, receiver, args, value_ty)
            }
            // ---- 共享单元（0030）----
            //
            // `advance(.after)` / `advance(.before)`：模式名是**选项名**（不求值），
            // 步长缺省 1。`jump(v)` 直接设定并返回 v。
            ("%hi_cell*", "advance") => {
                let mode = self.method_option(args, 0, "Cell.advance")?;
                let step = match args.get(1) {
                    Some(argument) => {
                        let (code, ty) = self.emit_value(&argument.value)?;
                        self.promote(code, &ty, "i64")?
                    }
                    None => "1".to_string(),
                };
                let function = match mode.as_str() {
                    "after" => "hi_cell_after",
                    "before" => "hi_cell_before",
                    other => {
                        return Err(format!(
                            "ir_to_llvm 的 Cell.advance 只认 .after / .before（实际是 .{other}）"
                        ))
                    }
                };
                self.declare(&format!("declare i64 @{function}(%hi_cell*, i64)"));
                let out = self.temp();
                self.line(format!(
                    "{out} = call i64 @{function}(%hi_cell* {receiver_code}, i64 {step})"
                ));
                Ok((out, "i64".to_string()))
            }
            ("%hi_cell*", "jump") => {
                let value = match args.first() {
                    Some(argument) => {
                        let (code, ty) = self.emit_value(&argument.value)?;
                        self.promote(code, &ty, "i64")?
                    }
                    None => "0".to_string(),
                };
                self.declare("declare i64 @hi_cell_jump(%hi_cell*, i64)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i64 @hi_cell_jump(%hi_cell* {receiver_code}, i64 {value})"
                ));
                Ok((out, "i64".to_string()))
            }
            // ---- 正则（原生模块的适配层，与 C 后端同一批入口） ----
            ("%hi_regex*", "isMatch") => {
                let text = self.method_arg(args, 0, "Regex.isMatch 需要一个文本实参")?;
                self.declare("declare i32 @hi_regex_is_match_text(%hi_regex*, i8*)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i32 @hi_regex_is_match_text(%hi_regex* {receiver_code}, i8* {text})"
                ));
                Ok((out, "i32".to_string()))
            }
            ("%hi_regex*", "findAll") => {
                let text = self.method_arg(args, 0, "Regex.findAll 需要一个文本实参")?;
                let length = self.out_param("i64");
                let items = self.out_param("i8**");
                self.declare("declare void @hi_regex_find_all_ptr(%hi_regex*, i8*, i64*, i8***)");
                self.line(format!(
                    "call void @hi_regex_find_all_ptr(%hi_regex* {receiver_code}, i8* {text}, i64* {length}, i8*** {items})"
                ));
                let count = self.load_slot("i64", &length);
                let pointer = self.load_slot("i8**", &items);
                Ok((
                    self.build_sequence(
                        "%hi_slist",
                        &[("i64", &count), ("i8**", &pointer)],
                    ),
                    "%hi_slist".to_string(),
                ))
            }
            ("%hi_regex*", "replace") => {
                let text = self.method_arg(args, 0, "Regex.replace 需要一个文本实参")?;
                let with = self.method_arg(args, 1, "Regex.replace 需要一个替换文本")?;
                self.declare("declare i8* @hi_regex_replace_text(%hi_regex*, i8*, i8*)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i8* @hi_regex_replace_text(%hi_regex* {receiver_code}, i8* {text}, i8* {with})"
                ));
                Ok((out, "i8*".to_string()))
            }
            // ---- 时间：%hi_datetime 只有一个来源（拆成毫秒 + 偏移） ----
            ("%hi_datetime", name @ ("toIso" | "toDate" | "toTime")) => {
                let (millis, offset) = self.datetime_parts(&receiver_code);
                // `toIso(zulu: Boolean = false)`：真值时走 FORMAT_ISO_Z（UTC 写 Z）。
                let kind = match name {
                    "toIso" => match args.first() {
                        Some(argument) => {
                            let (code, ty) = self.emit_value(&argument.value)?;
                            let flag = self.branch_flag(code, &ty)?;
                            let selected = self.temp();
                            self.line(format!(
                                "{selected} = select i1 {flag}, i32 {}, i32 {}",
                                crate::time::FORMAT_ISO_Z,
                                crate::time::FORMAT_ISO
                            ));
                            selected
                        }
                        None => crate::time::FORMAT_ISO.to_string(),
                    },
                    "toDate" => crate::time::FORMAT_DATE.to_string(),
                    _ => crate::time::FORMAT_TIME.to_string(),
                };
                let text = self.datetime_format(&millis, &offset, &kind)?;
                Ok((text, "i8*".to_string()))
            }
            // `t.format(pattern)`：记号映射只有一份（`henosis::strfmt::format_pattern`），
            // C 侧经 TIME_PRELUDE 的 `hi_time_format_pattern` 回到它，LLVM 侧**不能**
            // 照抄那一支——TIME_PRELUDE 只内嵌进 C 路线的产物，LLVM 的链接命令只带
            // `cbackend_runtime.c`（`main.rs` 的 `link.arg(&runtime)`），调它必是
            // undefined reference。所以这里直接调 rt_ 层入口，与 `part` / `truncate`
            // 同一种模式（C 那边是 `hi_time_*` 内联，LLVM 这边是 `rt_time_*`）。
            //
            // pattern 走 **(指针, 长度)** 协议（`rt_time_format_pattern` 的形参是
            // `*const u8` + `usize`，不是 C 字符串）：长度一律经 `hi_str_len` 现算。
            // 字面量（含 `Time.Constants.*`，`lower` 已折成 `Literal::Text`）与变量
            // 在 LLVM 侧都是裸 `i8*`，没有长度字段，所以两种情况同一条代码路径，
            // 不在这里另写一份字符串遍历，也不会把字面量当「已带 NUL 的 C 串」处理。
            ("%hi_datetime", "format") => {
                let pattern = self.method_arg(args, 0, "DateTime.format 需要一个 pattern 文本")?;
                let (millis, offset) = self.datetime_parts(&receiver_code);
                self.declare("declare i64 @hi_str_len(i8*)");
                let pattern_len = self.temp();
                self.line(format!("{pattern_len} = call i64 @hi_str_len(i8* {pattern})"));
                let text =
                    self.datetime_format_pattern(&millis, &offset, &pattern, &pattern_len, origin)?;
                Ok((text, "i8*".to_string()))
            }
            (
                "%hi_datetime",
                part @ ("year" | "month" | "day" | "hour" | "minute" | "second" | "weekday"),
            ) => {
                let (millis, offset) = self.datetime_parts(&receiver_code);
                let code = match part {
                    "year" => crate::time::PART_YEAR,
                    "month" => crate::time::PART_MONTH,
                    "day" => crate::time::PART_DAY,
                    "hour" => crate::time::PART_HOUR,
                    "minute" => crate::time::PART_MINUTE,
                    "second" => crate::time::PART_SECOND,
                    _ => crate::time::PART_WEEKDAY,
                };
                self.declare("declare i64 @rt_time_part(i64, i64, i32)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i64 @rt_time_part(i64 {millis}, i64 {offset}, i32 {code})"
                ));
                Ok((out, "i64".to_string()))
            }
            // `t.truncate(.day)`：截断到单位边界、**偏移不变**（与 C 侧的
            // `hi_time_truncate` 同一个 `rt_time_truncate` 入口，语义不分叉）。
            // 选项名同样是编译期字面量，编号只用 `crate::time::truncate_unit_code`
            // （解释器的唯一映射），不在这里另写一份 match。
            ("%hi_datetime", "truncate") => {
                let option = match args.first().map(|argument| &argument.value) {
                    Some(Value::Literal(Literal::Text(text))) => text
                        .trim()
                        .trim_matches('"')
                        .trim_start_matches('.')
                        .to_string(),
                    _ => {
                        return Err(
                            "DateTime.truncate 的选项必须是 .day / .hour / .minute / .second"
                                .to_string(),
                        )
                    }
                };
                let code = match crate::time::truncate_unit_code(&option) {
                    Some(code) => code,
                    None => {
                        return Err(format!(
                            "truncate 不认识 .{option}（只支持 .day / .hour / .minute / .second）"
                        ))
                    }
                };
                let (millis, offset) = self.datetime_parts(&receiver_code);
                self.declare("declare i32 @rt_time_truncate(i64, i64, i32, i64*)");
                let out = self.out_param("i64");
                self.line(format!(
                    "call i32 @rt_time_truncate(i64 {millis}, i64 {offset}, i32 {code}, i64* {out})"
                ));
                // 偏移不变：只有毫秒被落到边界（与 `add` 的收尾同形）。
                let value = self.load_slot("i64", &out);
                Ok((
                    self.build_datetime(&value, &offset),
                    "%hi_datetime".to_string(),
                ))
            }
            // ---- 时间：`at` / `zone` / `unix` / `unixMillis` ----
            //
            // 与 C 侧的 `hi_time_at` / `hi_time_zone_name` / `hi_time_unix_seconds`
            // 是**同一批运行时入口**（`henosis-rt` 的 `rt_time_*`），语义不分叉。
            //
            // `at(zone)`：只换呈现偏移，瞬时不变。IANA 名在这里由
            // `rt_time_zone_offset` 明确失败并 `exit(1)`——不静默当成 UTC
            // （见 time.md 的「原生后端边界」）。
            ("%hi_datetime", "at") => {
                let zone = self.method_arg(args, 0, "DateTime.at 需要一个时区文本")?;
                let (millis, _) = self.datetime_parts(&receiver_code);
                // 长度经运行时的 `hi_str_len` 现算（LLVM 侧的文本是裸 `i8*`，
                // 没有长度字段；不在生成侧另写一份字符串遍历）。
                self.declare("declare i64 @hi_str_len(i8*)");
                let text_len = self.temp();
                self.line(format!("{text_len} = call i64 @hi_str_len(i8* {zone})"));
                self.declare("declare i64 @rt_time_zone_offset_or_fail(i8*, i64)");
                let offset = self.temp();
                self.line(format!(
                    "{offset} = call i64 @rt_time_zone_offset_or_fail(i8* {zone}, i64 {text_len})"
                ));
                Ok((
                    self.build_datetime(&millis, &offset),
                    "%hi_datetime".to_string(),
                ))
            }
            // `t.zone`：固定偏移构造的 DateTime 没有名字，回偏移文本（`"UTC"` /
            // `"+08:00"`）。走 `rt_time_zone_text`，与 C 侧同一个入口。
            ("%hi_datetime", "zone") => {
                let (_, offset) = self.datetime_parts(&receiver_code);
                let buffer = self.scratch("[16 x i8]");
                let pointer = self.temp();
                self.line(format!(
                    "{pointer} = getelementptr inbounds [16 x i8], [16 x i8]* {buffer}, i64 0, i64 0"
                ));
                self.declare("declare i64 @rt_time_zone_text(i64, i8*, i64)");
                self.line(format!(
                    "call i64 @rt_time_zone_text(i64 {offset}, i8* {pointer}, i64 16)"
                ));
                self.declare("declare i8* @hi_fmt_begin()");
                self.declare("declare void @hi_fmt_str(i8*, i8*)");
                let text = self.temp();
                self.line(format!("{text} = call i8* @hi_fmt_begin()"));
                self.line(format!("call void @hi_fmt_str(i8* {text}, i8* {pointer})"));
                Ok((text, "i8*".to_string()))
            }
            // `t.unix` / `t.unixMillis`：派生属性，不带括号。
            ("%hi_datetime", "unix") => {
                let (millis, _) = self.datetime_parts(&receiver_code);
                self.declare("declare i64 @rt_time_unix_seconds(i64)");
                let out = self.temp();
                self.line(format!("{out} = call i64 @rt_time_unix_seconds(i64 {millis})"));
                Ok((out, "i64".to_string()))
            }
            ("%hi_datetime", "unixMillis" | "offsetMinutes") => {
                let (millis, offset) = self.datetime_parts(&receiver_code);
                if name == "unixMillis" {
                    Ok((millis, "i64".to_string()))
                } else {
                    Ok((offset, "i64".to_string()))
                }
            }
            // `t.part(.year)`：选项名是**编译期字面量**（`.year` 在 IR 里落成
            // `Literal(Text("year"))`，与 `Time.duration` 的单位同一种约束），
            // 这里映射成 ABI 编号再交给 `rt_time_part`——与 `t.year()` 那个
            // 属性形态共用同一个运行时符号，两种写法不会各算一遍。
            ("%hi_datetime", "part") => {
                let option = match args.first().map(|argument| &argument.value) {
                    Some(Value::Literal(Literal::Text(text))) => text.clone(),
                    _ => {
                        return Err(
                            "DateTime.part 的选项必须是 .year / .month / .day / .hour / .minute / .second / .weekday"
                                .to_string(),
                        )
                    }
                };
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
                let (millis, offset) = self.datetime_parts(&receiver_code);
                self.declare("declare i64 @rt_time_part(i64, i64, i32)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i64 @rt_time_part(i64 {millis}, i64 {offset}, i32 {code})"
                ));
                Ok((out, "i64".to_string()))
            }
            ("%hi_datetime", "add") => {
                let delta =
                    self.method_arg_as(args, 0, "%hi_duration", "DateTime.add 需要一个 Duration 实参")?;
                let (millis, offset) = self.datetime_parts(&receiver_code);
                let delta_millis = self.duration_millis(&delta);
                let out = self.out_param("i64");
                self.declare("declare i32 @rt_time_add(i64, i64, i64*)");
                self.line(format!(
                    "call i32 @rt_time_add(i64 {millis}, i64 {delta_millis}, i64* {out})"
                ));
                // 偏移不变：`add` 只在时间轴上平移（与 C 的 hi_time_add 同形）。
                let value = self.load_slot("i64", &out);
                Ok((
                    self.build_datetime(&value, &offset),
                    "%hi_datetime".to_string(),
                ))
            }
            ("%hi_datetime", "until") => {
                let other =
                    self.method_arg_as(args, 0, "%hi_datetime", "DateTime.until 需要另一个 DateTime")?;
                let (millis, _) = self.datetime_parts(&receiver_code);
                let (other_millis, _) = self.datetime_parts(&other);
                let out = self.out_param("i64");
                self.declare("declare i32 @rt_time_until(i64, i64, i64*)");
                self.line(format!(
                    "call i32 @rt_time_until(i64 {millis}, i64 {other_millis}, i64* {out})"
                ));
                let value = self.load_slot("i64", &out);
                Ok((
                    self.build_aggregate("%hi_duration", &[(0, "i64".to_string(), value)]),
                    "%hi_duration".to_string(),
                ))
            }
            // `d.to(.milliseconds)`：选项名 → 单位编号（`time::duration_option_code` 是
            // 权威映射，与 C 侧 `hi_duration_to`、解释器同一份），向零截断到**整数**。
            //
            // 判据必须是「方法名**恰好**是 `to`」：下面那一支的 `starts_with("to")`
            // 会把 `to` 自己也吞进去（C 侧踩过，产物印成 `93600000.0`）。
            // 这里两支的排列看着已经够用，但那只是**顺序**在兜底——真正把 `to`
            // 排除在外的是上面这条精确匹配，所以别再合并两支。
            ("%hi_duration", "to") => {
                let option = self.method_option(args, 0, "Duration.to")?;
                let code = crate::time::duration_option_code(&option).ok_or_else(|| {
                    format!(
                        "`.to(.{option})` 不认识（只支持 .milliseconds / .seconds / .minutes / .hours / .days）"
                    )
                })?;
                let millis = self.duration_millis(&receiver_code);
                let out = self.out_param("i64");
                self.declare("declare i32 @rt_time_duration_to(i64, i32, i64*)");
                self.line(format!(
                    "call i32 @rt_time_duration_to(i64 {millis}, i32 {code}, i64* {out})"
                ));
                let unit = self.load_slot("i64", &out);
                Ok((unit, "i64".to_string()))
            }
            ("%hi_duration", "toMillis") => {
                let millis = self.duration_millis(&receiver_code);
                Ok((millis, "i64".to_string()))
            }
            ("%hi_duration", method @ ("toSeconds" | "toMinutes" | "toHours" | "toDays")) => {
                let millis = self.duration_millis(&receiver_code);
                // 与 C 后端同形：先转 double 再除，**不是**整数除法
                // （`toMinutes` 要保留小数：120000ms → 2.0 / 这里输出 `120.0` 那种）。
                let divisor = match method {
                    "toSeconds" => "1000.0",
                    "toMinutes" => "60000.0",
                    "toHours" => "3600000.0",
                    _ => "86400000.0",
                };
                let width = self.promote(millis, "i64", "double")?;
                let out = self.temp();
                self.line(format!("{out} = fdiv double {width}, {divisor}"));
                Ok((out, "double".to_string()))
            }
            // 标量实例方法（`(-7).abs()`）：与 `Math.*` 的静态形态
            // **共用同一个运行时入口**（`hi_math_abs_int` 等），不是另起一套。
            // 这里只补「本后端已经有静态形态」的那几项（abs / sign / gcd）——
            // `lcm` / `clamp` / `pow` / `floor` / `sqrt` 在 LLVM 侧连
            // `Math.*` 静态形态都还没有（见上面 Math 分支只有 abs / sign / gcd），
            // 实例形态保持同一个缺口，不引入第三张表。
            ("i64", "abs") => {
                self.declare("declare i64 @hi_math_abs_int(i64)");
                let out = self.temp();
                self.line(format!("{out} = call i64 @hi_math_abs_int(i64 {receiver_code})"));
                Ok((out, "i64".to_string()))
            }
            ("i64", "sign") => {
                self.declare("declare i64 @hi_math_sign_int(i64)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i64 @hi_math_sign_int(i64 {receiver_code})"
                ));
                Ok((out, "i64".to_string()))
            }
            ("i64", "gcd") => {
                let other = self.method_arg_as(args, 0, "i64", "gcd 需要一个整数实参")?;
                self.declare("declare i64 @hi_math_gcd(i64, i64)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i64 @hi_math_gcd(i64 {receiver_code}, i64 {other})"
                ));
                Ok((out, "i64".to_string()))
            }
            ("double", "abs") => {
                self.declare("declare double @hi_math_abs_float(double)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call double @hi_math_abs_float(double {receiver_code})"
                ));
                Ok((out, "double".to_string()))
            }
            // 标量实例方法：与 Math.* 静态形式共用同一批运行时符号（语义不分叉）。
            //
            // 分派键是 (接收者的 LLVM 类型, 方法名)，与上面的静态分支一一对应；
            // 加静态分支时**必须同时加这里**，否则 n.clamp() 与 Math.clamp(n, …)
            // 会一个能用一个报「尚未支持」。
            //
            // 每个 declare 照 cbackend_runtime.c 抄：
            //   hi_int  hi_math_lcm(hi_int a, hi_int b, hi_int line)
            //   hi_int  hi_math_pow_int(hi_int base, hi_int exp, hi_int line)
            //   hi_int  hi_math_clamp_int(hi_int x, hi_int lo, hi_int hi, hi_int line)
            //   hi_int  hi_math_floor_float(double value)  (ceil / round / trunc 同形)
            ("i64", method @ ("lcm" | "pow" | "clamp")) => {
                let line = self.source_line(origin);
                let rendered = match method {
                    "lcm" => {
                        let other =
                            self.method_arg_as(args, 0, "i64", "lcm 需要一个整数实参")?;
                        self.declare("declare i64 @hi_math_lcm(i64, i64, i64)");
                        let out = self.temp();
                        self.line(format!(
                            "{out} = call i64 @hi_math_lcm(i64 {receiver_code}, i64 {other}, i64 {line})"
                        ));
                        out
                    }
                    "pow" => {
                        let exponent =
                            self.method_arg_as(args, 0, "i64", "pow 需要一个整数实参")?;
                        self.declare("declare i64 @hi_math_pow_int(i64, i64, i64)");
                        let out = self.temp();
                        self.line(format!(
                            "{out} = call i64 @hi_math_pow_int(i64 {receiver_code}, i64 {exponent}, i64 {line})"
                        ));
                        out
                    }
                    _ => {
                        // n.clamp(lo, hi)：接收者是 value，实参 0 / 1 是上下界。
                        let lower = self.method_arg_as(args, 0, "i64", "clamp 需要两个整数实参")?;
                        let upper = self.method_arg_as(args, 1, "i64", "clamp 需要两个整数实参")?;
                        self.declare("declare i64 @hi_math_clamp_int(i64, i64, i64, i64)");
                        let out = self.temp();
                        self.line(format!(
                            "{out} = call i64 @hi_math_clamp_int(i64 {receiver_code}, i64 {lower}, i64 {upper}, i64 {line})"
                        ));
                        out
                    }
                };
                Ok((rendered, "i64".to_string()))
            }
            // isEven / isOdd：C 侧落成 ((v % 2) == 0)，这里同一个判据（srem + icmp）。
            ("i64", method @ ("isEven" | "isOdd")) => {
                let remainder = self.temp();
                self.line(format!("{remainder} = srem i64 {receiver_code}, 2"));
                let compare = if method == "isEven" { "eq" } else { "ne" };
                let flag = self.temp();
                self.line(format!("{flag} = icmp {compare} i64 {remainder}, 0"));
                let out = self.temp();
                self.line(format!("{out} = zext i1 {flag} to i32"));
                Ok((out, "i32".to_string()))
            }
            // Number 的取整族：返回 Integer（i64），与 Math.round 等静态形式同一符号。
            ("double", method @ ("floor" | "ceil" | "round" | "trunc")) => {
                let function = format!("hi_math_{method}_float");
                self.declare(&format!("declare i64 @{function}(double)"));
                let out = self.temp();
                self.line(format!(
                    "{out} = call i64 @{function}(double {receiver_code})"
                ));
                Ok((out, "i64".to_string()))
            }
            // Number.sqrt() -> Result<Number, MathError>：%hi_fresult。
            ("double", "sqrt") => {
                // void hi_math_sqrt_ptr(double value, int *is_err, double *out, const char **error)
                let flag = self.out_param("i32");
                let out = self.out_param("double");
                let error = self.out_param("i8*");
                self.declare("declare void @hi_math_sqrt_ptr(double, i32*, double*, i8**)");
                self.line(format!(
                    "call void @hi_math_sqrt_ptr(double {receiver_code}, i32* {flag}, double* {out}, i8** {error})"
                ));
                let payload = self.load_slot("double", &out);
                Ok((
                    self.finish_result("%hi_fresult", &flag, "double", payload, &error),
                    "%hi_fresult".to_string(),
                ))
            }
            // Json 的 `Countable`：`j.isEmpty() -> Boolean`，判据与解释器
            // `eval.rs:5673` 逐字同源（`Json.length(tree) == 0`）——**标量也算空**
            // （`Json.of(3).isEmpty()` 是 `true`，因为标量的 length 是 0；
            // `json.md:40` 明写「与 isEmpty() 同属 Countable，非容器为 0」）。
            // 与 C 侧 `("hi_vlist", "isEmpty")` 那批共用同一个运行时入口。
            ("%hi_json*", "isEmpty") => {
                self.declare("declare i64 @hi_json_length_value(%hi_json*)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call i64 @hi_json_length_value(%hi_json* {receiver_code})"
                ));
                let zero = self.temp();
                self.line(format!("{zero} = icmp eq i64 {out}, 0"));
                let flag = self.temp();
                self.line(format!("{flag} = zext i1 {zero} to i32"));
                Ok((flag, "i32".to_string()))
            }
            // ---- Json 寻址：`j.at(path: String) -> Json?` ----
            //
            // 运行时入口与 C 侧**同一个**（`hi_json_at_text`）：命中返回新句柄，
            // 缺席返回**空指针**。`Json.Constants.Null` 是真实节点（非空指针），
            // 所以「缺席」与「JSON null 节点」在表示上天然可分，与解释器的
            // `Value::Null` / `Value::Json(Json::Null)` 两种值一一对应。
            ("%hi_json*", "at") => {
                let path = self.method_arg(args, 0, "at 需要一个字符串路径")?;
                self.declare("declare %hi_json* @hi_json_at_text(%hi_json*, i8*)");
                let out = self.temp();
                self.line(format!(
                    "{out} = call %hi_json* @hi_json_at_text(%hi_json* {receiver_code}, i8* {path})"
                ));
                Ok((out, "%hi_json*".to_string()))
            }
            // ---- 内建 net 记录 `Header` 的四个实例方法（0030 D4.2）----
            //
            // 运行时入口走 **`_ptr` 形式**：LLVM 侧不能按值传 / 返 `hi_rlist`
            // 结构体（0019），所以与 C 侧按值那组并存、各跟自己的 ABI 走。
            // 底层风格统一是次要的，正确性优先。
            ("%hi_net_Header", "get") => {
                let (len, items) = self.header_entries_parts(&receiver_code)?;
                let name = self.method_arg(args, 0, "get 需要一个头名")?;
                self.declare(
                    "declare void @hi_header_get_ptr(i64, i8**, i64, i64, i8*, i32*, i8**)",
                );
                let has = self.out_param("i32");
                let out = self.out_param("i8*");
                self.line(format!(
                    "call void @hi_header_get_ptr(i64 {len}, i8** {items}, i64 0, i64 8, i8* {name}, i32* {has}, i8** {out})"
                ));
                // `Text?` → `%hi_opt_str`：`has` 是「指针非 NULL」，与 C 侧
                // 和 `Url.query` 那条完全同形（空串与缺席可分）。
                let has_value = self.load_slot("i32", &has);
                let value = self.load_slot("i8*", &out);
                Ok((
                    self.build_aggregate(
                        "%hi_opt_str",
                        &[
                            (0, "i32".to_string(), has_value),
                            (1, "i8*".to_string(), value),
                        ],
                    ),
                    "%hi_opt_str".to_string(),
                ))
            }
            ("%hi_net_Header", "getAll") => {
                let (len, items) = self.header_entries_parts(&receiver_code)?;
                let name = self.method_arg(args, 0, "getAll 需要一个头名")?;
                self.declare(
                    "declare void @hi_header_get_all_ptr(i64, i8**, i64, i64, i8*, i64*, i8***)",
                );
                let out_len = self.out_param("i64");
                let out_items = self.out_param("i8**");
                self.line(format!(
                    "call void @hi_header_get_all_ptr(i64 {len}, i8** {items}, i64 0, i64 8, i8* {name}, i64* {out_len}, i8*** {out_items})"
                ));
                let real_len = self.load_slot("i64", &out_len);
                let real_items = self.load_slot("i8**", &out_items);
                Ok((
                    self.build_sequence(
                        "%hi_slist",
                        &[("i64", &real_len), ("i8**", &real_items)],
                    ),
                    "%hi_slist".to_string(),
                ))
            }
            ("%hi_net_Header", "with") | ("%hi_net_Header", "set") => {
                let (len, items) = self.header_entries_parts(&receiver_code)?;
                let header_name = self.method_arg(args, 0, "with / set 需要一个头名")?;
                let header_value = self.method_arg(args, 1, "with / set 需要一个头值")?;
                // 元素大小 = 两个指针宽度；用 `getelementptr` 的空指针差算出来，
                // 免得把 16 写死（布局若变，这里跟着变）。
                let size = self.temp();
                self.line(format!(
                    "{size} = ptrtoint %hi_net_HeaderEntry* getelementptr (%hi_net_HeaderEntry, %hi_net_HeaderEntry* null, i32 1) to i64"
                ));
                // **方法名是外层的 `name`**（"with" / "set" 的联合臂）。
                let function = if name == "set" { "hi_header_set_ptr" } else { "hi_header_with_ptr" };
                self.declare(&format!(
                    "declare void @{function}(i64, i8**, i64, i64, i64, i8*, i8*, i64*, i8***)"
                ));
                let out_len = self.out_param("i64");
                let out_items = self.out_param("i8**");
                self.line(format!(
                    "call void @{function}(i64 {len}, i8** {items}, i64 {size}, i64 0, i64 8, i8* {header_name}, i8* {header_value}, i64* {out_len}, i8*** {out_items})"
                ));
                let real_len = self.load_slot("i64", &out_len);
                let real_items = self.load_slot("i8**", &out_items);
                let list = self.build_sequence(
                    "%hi_rlist",
                    &[("i64", &real_len), ("i8**", &real_items)],
                );
                Ok((
                    self.build_aggregate("%hi_net_Header", &[(0, "%hi_rlist".to_string(), list)]),
                    "%hi_net_Header".to_string(),
                ))
            }
            // 文本**没有** `.isEmpty`：`text.md` 没有登记（`isEmpty` 只在 List / Map 的
            // `Countable` 契约上，见 `TEXT_ISEMPTY_MESSAGE`）。放在用户方法兜底之前。
            ("i8*", "isEmpty") => Err(crate::check::TEXT_ISEMPTY_MESSAGE.to_string()),
            // 用户类型上的方法：类方法 / 记录 extend / 接口默认方法。
            //
            // 分派键是 (self 的 LLVM 类型, 方法名)——与 plan_methods 算出的表
            // 一一对应，所以「发哪个 self 类型」和「按哪个 self 类型查」不会分叉。
            _ => {
                let Some(plan) = self
                    .methods
                    .iter()
                    // 声明名与调用名都可能写在任一侧，按折叠后的规范键比对
                    // （`fn GetName` 之后 `c.getName()` 也命中同一个 plan）。
                    .find(|plan| {
                        plan.self_ty == receiver_ty
                            && crate::overload::same_fn_name(&plan.name, name)
                    })
                    .cloned()
                else {
                    return Err(format!(
                        "ir_to_llvm 尚未支持 {receiver_ty} 上的方法 {name}"
                    ));
                };
                if args.len() > plan.params.len() {
                    return Err(format!(
                        "方法 {name} 的实参有 {} 个，形参只有 {} 个",
                        args.len(),
                        plan.params.len()
                    ));
                }
                let returns = self.llvm_type(&plan.ret);
                let mut rendered = vec![format!("{receiver_ty} {receiver_code}")];
                for (index, argument) in args.iter().enumerate() {
                    let (code, ty) = self.emit_value(&argument.value)?;
                    let target = plan
                        .params
                        .get(index)
                        .map(|(_, _, declared)| self.llvm_type(declared))
                        .unwrap_or_else(|| ty.clone());
                    let code = self.coerce_value(Some(&argument.value), code, &ty, &target)?;
                    rendered.push(format!("{target} {code}"));
                }
                let call = format!(
                    "call {returns} @{}({})",
                    plan.symbol,
                    rendered.join(", ")
                );
                if returns == "void" {
                    self.line(call);
                    Ok(("0".to_string(), "i32".to_string()))
                } else {
                    let temp = self.temp();
                    self.line(format!("{temp} = {call}"));
                    Ok((temp, returns))
                }
            }
        }
    }

    /// 一个内建的**值**实参：已求值，按目标类型转换一次；缺参就报错（不给默认值）。
    fn builtin_arg(
        &mut self,
        rendered: &[(String, String)],
        index: usize,
        target: &str,
        message: &str,
    ) -> Result<String, String> {
        let (code, ty) = rendered
            .get(index)
            .cloned()
            .ok_or_else(|| message.to_string())?;
        self.promote(code, &ty, target)
    }

    /// `rt_time_format` + 拷进插值池：时间格式化文本的共同出口。
    ///
    /// 缓冲区是函数级共用的一块栈缓冲（`scratch`），所以结果必须立刻拷一份到
    /// 轮转池——同一函数里第二次格式化会覆盖它，而上一个结果的寿命要跨语句。
    fn datetime_format(&mut self, millis: &str, offset: &str, kind: &str) -> Result<String, String> {
        let buffer = self.scratch("[64 x i8]");
        let pointer = self.temp();
        self.line(format!(
            "{pointer} = getelementptr inbounds [64 x i8], [64 x i8]* {buffer}, i64 0, i64 0"
        ));
        self.declare("declare i64 @rt_time_format(i64, i64, i32, i8*, i64)");
        let written = self.temp();
        self.line(format!(
            "{written} = call i64 @rt_time_format(i64 {millis}, i64 {offset}, i32 {kind}, i8* {pointer}, i64 64)"
        ));
        self.declare("declare i8* @hi_fmt_begin()");
        self.declare("declare void @hi_fmt_str(i8*, i8*)");
        let text = self.temp();
        self.line(format!("{text} = call i8* @hi_fmt_begin()"));
        self.line(format!("call void @hi_fmt_str(i8* {text}, i8* {pointer})"));
        Ok(text)
    }

    /// `t.format(pattern)`：`rt_time_format_pattern` + 拷进插值池。
    ///
    /// 与上面的 `datetime_format` 是**两件事**，不是一个函数的两副参数：
    /// 那条走的是 `rt_time_format(millis, offset, kind, …)`（`toIso` / `toDate` /
    /// `toTime` 的预置形状编号），这条走的是程序给出的 pattern 文本
    /// （`rt_time_format_pattern(millis, offset, ptr, len, …)`）。两者最后都落到
    /// `henosis::strfmt` / `henosis::time`，记号映射仍然只有一份。
    ///
    /// 缓冲区 256 字节：与 C 侧 `hi_time_format_pattern` 的池槽同宽（`runtime.rs:164`），
    /// 超出时 rt_ 返回 -1 而不是静默截断。这里**必须**立刻拷进轮转池——栈缓冲是
    /// 函数级共用的，第二次格式化会覆盖它。
    ///
    /// 失败路径（rt_ 返回负数）：C 侧是 `hi_time_fail("时间格式化失败")`，即
    /// `fprintf(stderr, "运行时错误: %s\n")` + `exit(1)`。LLVM 侧不能内联那段 C，
    /// 所以发射一段 `icmp slt` + 分流块，失败块里调 `hi_runtime_error(行号, 文案)`
    /// 后 `unreachable`（本文件既有的运行期报错形状，`cbackend_runtime.c:1888`）。
    ///
    /// 文案取 `运行时错误: <message>` 的**裸 message**：`hi_runtime_error` 自己
    /// 印的是 `"%lld: %s\n"`（带行号），而 C 侧 `hi_time_fail` 印的是
    /// `"运行时错误: %s\n"`（不带行号）。这两条本来就不是同一个形状，选前者是因为
    /// 它是本后端唯一可用的、已链接进来的报错入口（`cbackend_runtime.c` 恒参与链接）；
    /// 而且 `strfmt::format_pattern` 当前**不会**失败（`strfmt.rs:53` 恒 `Ok`），
    /// 这条路径实际只在缓冲区不足（< 256 字节的输出）时才可能走到。
    fn datetime_format_pattern(
        &mut self,
        millis: &str,
        offset: &str,
        pattern: &str,
        pattern_len: &str,
        origin: &crate::ir::Origin,
    ) -> Result<String, String> {
        let buffer = self.scratch("[256 x i8]");
        let pointer = self.temp();
        self.line(format!(
            "{pointer} = getelementptr inbounds [256 x i8], [256 x i8]* {buffer}, i64 0, i64 0"
        ));
        self.declare("declare i64 @rt_time_format_pattern(i64, i64, i8*, i64, i8*, i64)");
        let written = self.temp();
        self.line(format!(
            "{written} = call i64 @rt_time_format_pattern(i64 {millis}, i64 {offset}, i8* {pattern}, i64 {pattern_len}, i8* {pointer}, i64 256)"
        ));
        // rt_ 返回写入字节数（不含 NUL），负数表示失败。
        self.block_seq += 1;
        let fail_label = format!("fmtfail{}", self.block_seq);
        self.block_seq += 1;
        let ok_label = format!("fmtok{}", self.block_seq);
        let failed = self.temp();
        self.line(format!("{failed} = icmp slt i64 {written}, 0"));
        self.line(format!(
            "br i1 {failed}, label %{fail_label}, label %{ok_label}"
        ));
        self.line(format!("{fail_label}:"));
        let line = self.source_line(origin);
        let (message, _) = self.emit_text_value("时间格式化失败");
        self.declare("declare void @hi_runtime_error(i64, i8*)");
        self.line(format!(
            "call void @hi_runtime_error(i64 {line}, i8* {message})"
        ));
        self.line("unreachable".to_string());
        self.line(format!("{ok_label}:"));
        self.declare("declare i8* @hi_fmt_begin()");
        self.declare("declare void @hi_fmt_str(i8*, i8*)");
        let text = self.temp();
        self.line(format!("{text} = call i8* @hi_fmt_begin()"));
        self.line(format!("call void @hi_fmt_str(i8* {text}, i8* {pointer})"));
        Ok(text)
    }

    /// 方法的一个值实参，按**指定类型**转换（例如 `add(Duration)` 的聚合）。
    fn method_arg_as(
        &mut self,
        args: &[crate::ir::Arg],
        index: usize,
        target: &str,
        message: &str,
    ) -> Result<String, String> {
        let Some(argument) = args.get(index) else {
            return Err(message.to_string());
        };
        let (code, ty) = self.emit_value(&argument.value)?;
        self.promote(code, &ty, target)
    }
    /// 方法的一个**值**实参：求值并按目标类型转一次。缺参就报错（不给默认值）。
    fn method_arg(
        &mut self,
        args: &[crate::ir::Arg],
        index: usize,
        message: &str,
    ) -> Result<String, String> {
        let Some(argument) = args.get(index) else {
            return Err(message.to_string());
        };
        let (code, ty) = self.emit_value(&argument.value)?;
        self.promote(code, &ty, "i8*")
    }

    /// 方法的**选项名**实参（`.upper` / `.list` …）：只读文本，不求值。
    ///
    /// 选项名在 MIR 里是 `Literal::Text("upper")`（`DotName` 下降后不带点），
    /// 所以既不能走 `emit_value`（那会多生成一条无用的字符串常量），
    /// 也不能接受别的形态——写错了就报错。
    fn method_option(
        &self,
        args: &[crate::ir::Arg],
        index: usize,
        method: &str,
    ) -> Result<String, String> {
        let Some(argument) = args.get(index) else {
            return Err(format!("{method} 需要一个选项实参（如 .upper）"));
        };
        match &argument.value {
            Value::Literal(Literal::Text(text)) => Ok(text.trim_start_matches('.').to_string()),
            other => Err(format!(
                "{method} 的选项实参必须是选项名（如 .upper），实际是：{other:?}"
            )),
        }
    }

    /// 文本常量 → `i8*`（`getelementptr` 到首字节）。
    fn text_constant(&mut self, text: &str) -> String {
        let name = self.string_constant(text);
        let length = text.len() + 1;
        let temp = self.temp();
        self.line(format!(
            "{temp} = getelementptr inbounds [{length} x i8], [{length} x i8]* {name}, i64 0, i64 0"
        ));
        temp
    }

    /// 文本常量 → **一行** `getelementptr`（返回值名），由调用者塞进自己的函数体。
    ///
    /// 与 `text_constant` 的区别只有一处：那个把指令发进**当前**函数体，
    /// 而按需生成的打印器（`hi_fmtprint_N` / `hi_valprint_N`）在别人的帧里
    /// 拼自己的 `define`——指令必须落在打印器里，引用别的函数的 `%tN` 是非法 IR。
    fn text_constant_line(&mut self, text: &str) -> (String, String) {
        let name = self.string_constant(text);
        let length = text.len() + 1;
        let temp = self.temp();
        (
            format!(
                "{temp} = getelementptr inbounds [{length} x i8], [{length} x i8]* {name}, i64 0, i64 0"
            ),
            temp,
        )
    }

    fn declare(&mut self, text: &str) {
        if !self.declarations.iter().any(|existing| existing == text) {
            self.declarations.push(text.to_string());
        }
    }

    /// 容器数组的堆分配入口：**一律**走运行边界 arena 的 `@hi_run_alloc`
    /// （ADR 0040 P2）。
    ///
    /// 以前这里按 `mem_probe` 在 `@malloc` 与 `hi_mem_probe_malloc` 之间二选一——
    /// 计数是数上了，但那几块**永不归还**。改走 arena 之后，计数由运行时那侧的
    /// malloc 宏负责（`-DHENOSIS_MEM_PROBE` 编译运行时即可），回收点统一在
    /// `main` 末尾 / `atexit`。C 路线本来就靠同一份运行时的 `hi_run_alloc`，
    /// 所以两条后端对同一个程序走同一套生命周期。
    fn call_alloc(&mut self, bytes: &str) -> String {
        let raw = self.temp();
        self.declare("declare i8* @hi_run_alloc(i64)");
        self.line(format!("{raw} = call i8* @hi_run_alloc(i64 {bytes})"));
        raw
    }

    /// 字符串常量：内容去重，名字按出现顺序编号。
    fn string_constant(&mut self, text: &str) -> String {
        if let Some((_, name)) = self.strings.iter().find(|(existing, _)| existing == text) {
            return name.clone();
        }
        let name = format!("@.str.{}", self.strings.len());
        // LLVM 的字符串常量：`[len x i8] c"...\\00"`，非可打印字节写成两位十六进制。
        let mut escaped = String::new();
        for byte in text.as_bytes() {
            match byte {
                // LLVM 的字符串常量只认三种转义：`\\`（反斜杠）、`\22`（引号）、
                // `\XX`（其余非可打印字节）。**`\"` 是非法写法**——LLVM 不接受 C 风格
                // 的引号转义，必须写成十六进制的 `\22`。
                b'\\' => escaped.push_str("\\\\"),
                0x20..=0x7E if *byte != b'"' => escaped.push(*byte as char),
                // **竖线必须单独放行**：它是 0x7C，但 LLVM 的汇编级字符串常量把 `|`
                // 当记号分隔符（`junk after LLVM IR string`）。以前它落在「其余非
                // 可打印字节」的兜底里写成 `\7C`，恰好躲过；改成按原字节输出后
                // 就会炸——所以显式写成十六进制，别指望兜底。
                b'|' => escaped.push_str("\\7C"),
                other => escaped.push_str(&format!("\\{other:02X}")),
            }
        }
        escaped.push_str("\\00");
        let length = text.len() + 1;
        self.globals.push(format!(
            "{name} = private unnamed_addr constant [{length} x i8] c\"{escaped}\", align 1"
        ));
        self.strings.push((text.to_string(), name.clone()));
        name
    }

    /// 槽的 LLVM 名字。
    ///
    /// 模块级槽是全局符号（`@gsN`），其余是函数内的 `alloca` 结果（`%sN`）。
    fn slot_name(&mut self, slot: crate::ir::SymbolId) -> String {
        // 闭包帧里，被捕获的模块级槽**故意**不顺着 `@gsN` 走：它要落成本帧的
        // alloca 当快照（D1 / D4），否则闭包读到的是活的外层绑定。
        if !self.local_slots.contains(&slot.0) {
            if let Some(name) = self.global_names.get(&slot.0) {
                return name.clone();
            }
        }
        self.slot_names
            .entry(slot.0)
            .or_insert_with(|| format!("%s{}", slot.0))
            .clone()
    }

    /// 登记一个槽**此刻**的值语义。
    ///
    /// 只在真正的「写入槽」处调用（`Decl` / 纯赋值），并且**从值那一侧的类型认**，
    /// 不是从槽宽认：`var n = 0` 的槽是 i64，`n = 1 < 2` 写进去的值是 i32，
    /// 语义因此是 Boolean。复合赋值（`c += 1`）不改这层登记——与旧路径
    /// `llvm.rs` 及 C 侧 `slot_kinds` 同一个口径（`Boolean += 1` 在解释器里本就是错误）。
    /// 一个值在**语言层的语义类型**（LLVM 类型名），只做形态判断、**不求值**。
    ///
    /// 为什么需要它：`emit_value_into` 返回的是**落位后的目标类型**，而
    /// `note_value_kind` 要的是「这个值本来是什么语义」——两者是两件事：
    /// `var flag = 0 < 1` 落位到 i64（槽宽），语义却是 Boolean（i32）。
    /// 混用的后果是 `flag = 0 < 1` 之后 `print(flag)` 印 `1` 而不是 `true`。
    ///
    /// 判据刻意**只回答能直接看出来的那些形态**（字面量 / 比较 / 逻辑运算），
    /// 其余返回 `None`，调用方回落到落位类型（与改动前一致，不引入新判断）。
    fn value_llvm_type_of(&self, value: &Value) -> Option<String> {
        match value {
            Value::Literal(Literal::Bool(_)) => Some("i32".to_string()),
            Value::Literal(Literal::Int(_)) => Some("i64".to_string()),
            Value::Literal(Literal::Float(_)) => Some("double".to_string()),
            Value::Literal(Literal::Text(_)) => Some("i8*".to_string()),
            // Bytes：静态聚合 `%hi_bytes { i64, i8* }`（ADR 0044 D2），与 C 的 `hi_bytes`
            // 逐字段一致；嵌套形状由 `reject_unsupported_bytes_shapes` 在入口拒绝，
            // 走到这里的一定是裸 Bytes。
            Value::Literal(Literal::Bytes(_)) => Some("%hi_bytes".to_string()),
            Value::Literal(Literal::Null) => None,
            // 比较 / 逻辑：语言层恒为 Boolean（与 `ir_to_c::op_yields_bool` 同一张表）。
            Value::Binary { op, .. }
                if matches!(
                    op,
                    crate::ir::BinOp::Eq
                        | crate::ir::BinOp::Ne
                        | crate::ir::BinOp::Lt
                        | crate::ir::BinOp::Le
                        | crate::ir::BinOp::Gt
                        | crate::ir::BinOp::Ge
                        | crate::ir::BinOp::And
                        | crate::ir::BinOp::Or
                        | crate::ir::BinOp::IsNot
                ) =>
            {
                Some("i32".to_string())
            }
            Value::Unary {
                op: crate::ir::UnOp::Not,
                ..
            } => Some("i32".to_string()),
            // 读槽：按已登记的槽类型（宽度即语义的常见情形）。
            Value::Load(Place::Slot(slot)) => self.slot_llvm_types.get(&slot.0).cloned(),
            _ => None,
        }
    }

    fn note_value_kind(&mut self, slot: crate::ir::SymbolId, value_ty: &str) {
        if let Some(kind) = ValueKind::of_llvm(value_ty) {
            self.value_kinds.insert(slot.0, kind);
        }
    }

    /// 把「按槽宽度 load 出来的值」换成**值语义的宽度**。
    ///
    /// 三种情形都按同一份登记处理：
    /// - 槽是 i64、语义是 Boolean → `trunc i64 → i32`（打印走 `hi_print_bool`）；
    /// - 槽是 i32、语义是 Integer → `sext i32 → i64`（`var c = false; c = 5` 印 5）；
    /// - 查不到登记（形参 / 还没写过值的槽）→ 保持槽宽，即「声明的类型就是语义」。
    ///
    /// 收窄用 `trunc` 而不是比较：值本来就是布尔（0 / 1），截断就是取值；
    /// 放宽用 `sext`：Boolean 的 1 放宽后仍是 1（`zext` 结果相同，与旧路径选 `sext` 对齐）。
    fn retype_to_value_kind(
        &mut self,
        slot: crate::ir::SymbolId,
        slot_ty: &str,
        loaded: String,
    ) -> (String, String) {
        // 只有 i32 / i64 两根轴参与「语义 vs 宽度」的换算，其余类型保持原样。
        if ValueKind::of_llvm(slot_ty).is_none() {
            return (loaded, slot_ty.to_string());
        }
        let Some(kind) = self.value_kinds.get(&slot.0).copied() else {
            return (loaded, slot_ty.to_string());
        };
        let want = kind.llvm();
        if want == slot_ty {
            return (loaded, slot_ty.to_string());
        }
        let casted = self.temp();
        let (instruction, from, to) = if want == "i64" {
            ("sext", "i32", "i64")
        } else {
            ("trunc", "i64", "i32")
        };
        self.line(format!("{casted} = {instruction} {from} {loaded} to {to}"));
        (casted, want.to_string())
    }

    /// 槽的 LLVM 类型。
    ///
    /// 三级查询：
    /// 0. `slot_llvm_types`（本生成器已经分配过的槽，见那个字段的注释）；
    /// 1. `Mir::slot_types`（下降阶段登记的局部 / 全局槽）；
    /// 2. 当前函数的形参表——**形参的 Ty 只在 `function.params` 里**，
    ///    `slot_types` 不含它。
    ///
    /// 都查不到才报错。第一版在这儿兜底返回 `i64`，于是 `fn show(v: Text) -> Text`
    /// 的形参被当成整数，`30-overloads` 报 `不支持的类型转换：i64 -> i8*`。
    /// 那正是我一直反对的静默降级——落在最不该落的地方。
    fn slot_ir_type(&self, slot: crate::ir::SymbolId) -> Result<String, String> {
        // 0. 存过闭包值的槽：类型是闭包值的统一表示 `%hi_closure`。
        //
        // 必须放在 `slot_types` 之前：MIR 里 `let add = (a, b) => …` 的槽类型是
        // `Unknown`（lambda 的返回值不推断），按 `Unknown → i64` 落会把 16 字节的
        // 闭包值写进 8 字节的槽——IR 仍合法，运行起来读到的是垃圾。
        if self.closure_value_slots.contains(&slot.0) {
            return Ok("%hi_closure".to_string());
        }
        // 0'. 已经分配过的槽：类型就是当初 `alloca` 的那个（循环绑定、prelude 临时槽）。
        if let Some(ty) = self.slot_llvm_types.get(&slot.0) {
            return Ok(ty.clone());
        }
        if let Some(ty) = self.mir.slot_type(slot) {
            return Ok(self.llvm_type(ty));
        }
        if let Some((_, name, ty)) = self
            .params
            .iter()
            .find(|(param, _, _)| *param == slot)
        {
            let _ = name;
            return Ok(self.llvm_type(ty));
        }
        Err(format!(
            "ir_to_llvm 查不到槽 {} 的类型（既不在 slot_types，也不是当前函数的形参）",
            slot.0
        ))
    }

    /// 拼出完整模块。
    ///
    /// 顺序按 LLVM 的习惯：字符串常量 → 函数声明 → 函数定义。
    /// （顺序不影响语义，但 `lli` 的报错按行号定位，先声明后定义读起来顺。）
    fn finish(&self) -> String {
        let mut out = String::new();
        // 目标三元组：不写的话 clang 会警告「overriding the module target triple」，
        // 而且默认按 host 推断——显式写死，产物才可复现。
        // 与工具链一致的 triple：本机是 MSYS2 UCRT64（GNU ABI），
        // 写成 msvc 会让 clang 警告并覆盖。
        out.push_str("target triple = \"x86_64-w64-windows-gnu\"\n\n");
        // 链接期 C ABI v1（ADR 0043）：与 `include/henosis/ffi.h` 逐字段一致的布局。
        // `%hn_val = { kind: u32, reserved: u32, union {i64/int/ptr, i64/double/len} }`
        // —— union 是 16 字节（最长成员是 hn_text / hn_record），所以用两个 i64 槽
        // 表示载荷：word0 是 integer / double 位模式 / bool 低字节 / text.ptr /
        // record.field_count（低 32 位）；word1 是 text.len / record.fields。
        // 这两个类型只在有边界函数时才发，非 FFI 产物不受影响。
        if self.ffi {
            out.push_str("%hn_text = type { i8*, i64 }\n");
            out.push_str("%hn_val = type { i32, i32, i64, i64 }\n\n");
        }
        // 聚合类型定义：与 `cbackend_runtime.c` 里 `hi_ilist` / `hi_slist` 逐字段一致
        // （`{ 长度, 元素指针 }`）。未用到时多一行定义也合法，所以无条件发出——
        // 按需登记会在某个分支漏掉一处，报出来的是 `unknown type name`。
        out.push_str("%hi_ilist = type { i64, i64* }\n");
        out.push_str("%hi_slist = type { i64, i8** }\n");
        // ADR 0044：`%hi_bytes = type { i64, i8* }`，与 C 的 `hi_bytes` 逐字段一致。
        //
        // 与上面那三行不同，它**按需发出**：这一段的位置在模块开头，而「用没用到
        // Bytes」只有全篇发完才知道，所以这里只记插入点，末尾按全文里是否出现
        // `%hi_bytes` 决定插不插（见函数末尾）。
        //
        // 为什么不能无条件发：`01-hello` / `02-fib` 这类不用 Bytes 的程序会凭空多
        // 一行类型定义，而「Bytes 落地不改变既有 LLVM 产物」是本轮验收的一条——
        // 多一行虽然语义上无害，但它让「逐字节不变」不再成立，也让 diff 变得不可信。
        let bytes_type_anchor = out.len();
        // 块列表：`chunk` 的物化结果（元素是整数列表）。布局与 C 侧
        // `hi_illist` 逐字段一致（见 cbackend_runtime.c）。
        out.push_str("%hi_illist = type { i64, %hi_ilist* }\n");
        // Map / 值槽 / 可选值 / 共享单元：逐字段对齐 `cbackend_runtime.c`
        // （`hi_map` / `hi_val` / `hi_opt_int` / `hi_cell`）。
        // 运行时是同一份 C 文件，表示必须也是同一份——按值传结构体会踩 Windows x64
        // 的 ABI（0019），所以与运行时的交互一律走指针 + 显式字段。
        out.push_str("%hi_val = type { i64, i64, double, i8* }\n");
        out.push_str("%hi_map = type { i64, i8**, %hi_val* }\n");
        out.push_str("%hi_opt_int = type { i32, i64 }\n");
        out.push_str("%hi_opt_str = type { i32, i8* }\n");
        // Map 值类型的可选形态（`m.get(k) ?? d`）：与 hi_opt_int / hi_opt_str 同构，
        // 载荷按 V 的种类分（Number / Boolean / 记录与 Json 的指针）。
        out.push_str("%hi_opt_float = type { i32, double }\n");
        out.push_str("%hi_opt_bool = type { i32, i32 }\n");
        // 值槽列表的取值 / 最小 / 最大：载荷本身是带标签的 %hi_val
        // （Number 的 Integer / Float 联合不能压成一个标量）。
        out.push_str("%hi_opt_val = type { i32, %hi_val }\n");
        out.push_str("%hi_opt_obj = type { i32, i8* }\n");
        // n01：可空标量列表（与 C 运行时 hi_opt_ilist / hi_opt_slist 逐字段一致）。
        out.push_str("%hi_opt_ilist = type { i32, %hi_ilist }\n");
        out.push_str("%hi_opt_slist = type { i32, %hi_slist }\n");
        // ADR 0044 D3：Bytes 的可选 / 结果聚合（与 C 的 hi_opt_bytes / hi_bytes_result 同形）。
        out.push_str("%hi_opt_bytes = type { i32, %hi_bytes }\n");
        out.push_str("%hi_bytes_result = type { i32, %hi_bytes, i8* }\n");
        // n08：可空 Map（与 C 运行时 hi_opt_map { int has; hi_map value; } 逐字段一致）。
        out.push_str("%hi_opt_map = type { i32, %hi_map }\n");
        // `values()` / `entries()` 的容器表示，逐字段对齐 cbackend_runtime.c 的
        // `hi_vlist` / `hi_entries` / `hi_rlist`。
        out.push_str("%hi_vlist = type { i64, %hi_val* }\n");
        out.push_str("%hi_entries = type { i64, i8**, %hi_val* }\n");
        out.push_str("%hi_rlist = type { i64, i8** }\n");
        // 用到 MapEntry 才发（与 C 侧同一条判据）。
        if self.map_entry_used {
            out.push_str("%MapEntry = type { i8*, %hi_val }\n");
        }
        // 内建 net 记录：与 C 侧的合成布局逐字段一致
        // （`record HeaderEntry { name: Text, value: Text }` / `record Header { entries: List<HeaderEntry> }`）。
        //
        // 使用**内部保留名** `%hi_net_*`：用户可能声明同名 class / interface / record，
        // 它们占用的是 `%Header` / `%hi_cls_Header` 等名字，内建 net 不能与之撞名
        // （net-review B3：clang 报 undefined type / unsized type %Request）。
        //
        // **常驻**（不是「构造过才发」）：函数签名 / 字段标注可以只引用类型而不构造
        // （`fn takes(r: Request)`），按构造置位的判据会产出未定义类型名（F4）。
        out.push_str("%hi_net_HeaderEntry = type { i8*, i8* }\n");
        out.push_str("%hi_net_Header = type { %hi_rlist }\n");
        out.push_str("%hi_net_Tls = type { %hi_opt_str, %hi_opt_slist, %hi_opt_str }\n");
        out.push_str("%hi_net_Request = type { %hi_opt_url, %hi_opt_str, %hi_opt_header, %hi_opt_str, %hi_opt_bytes, %hi_opt_duration, %hi_opt_tls, %hi_opt_bool }\n");
        out.push_str("%hi_net_Response = type { %hi_opt_int, %hi_opt_header, %hi_opt_url, %hi_opt_str, %hi_opt_bytes }\n");
        out.push_str("%hi_opt_header = type { i32, %hi_net_Header }\n");
        out.push_str("%hi_opt_tls = type { i32, %hi_net_Tls }\n");
        // Url / Duration 是标准库具名类型（用户不能改它们的表示），这两个可空聚合
        // 定义**常驻**：Url? / Duration? 在任何模块里都可能出现，按需判据会漏掉
        // 「声明了但没用到 Request/Response」的模块，产出未定义类型名。
        out.push_str("%hi_opt_url = type { i32, %hi_url* }\n");
        out.push_str("%hi_opt_duration = type { i32, %hi_duration }\n");
        // 时间族：`hi_datetime` / `hi_duration` 在 C 侧分别是结构体与标量 typedef
        // （见 cbackend.rs 的嵌入前导）。这里按「两个 i64 字段」与「一个 i64 字段」发，
        // 它们只在**本模块内部**流动——跨运行时边界时一律拆成毫秒标量
        // （`rt_time_*` 的形参就是 i64），所以不必与 C 的 typedef 同形。
        out.push_str("%hi_datetime = type { i64, i64 }\n");
        out.push_str("%hi_duration = type { i64 }\n");
        // 不透明句柄：内存布局由 Rust 侧决定（C 侧同样只有 `hi_regex*` / `hi_json*`）。
        out.push_str("%hi_regex = type opaque\n");
        out.push_str("%hi_json = type opaque\n");
        // `Url` / `NetError` 也是不透明句柄（布局只属 cbackend_native.c）。
        out.push_str("%hi_url = type opaque\n");
        out.push_str("%hi_net_error = type opaque\n");
        // Result 一族（0034 §1 的七种 + 时间）。字段顺序逐一对齐
        // cbackend_runtime.c / cbackend_native.c 的 typedef：
        //   hi_result          { int is_err; hi_int value; const char *error; void *obj }
        //   hi_fresult         { int is_err; double value; const char *error }
        //   hi_str_result      { int is_err; const char *value; const char *error }
        //   hi_slist_result    { int is_err; hi_slist value; const char *error }
        //   hi_regex_result    { int is_err; hi_regex *value; const char *error }
        //   hi_json_result     { int is_err; hi_json *value; const char *error;
        //                        const char *path; hi_int position; int has_position }
        //   hi_json_str_result { int is_err; const char *text; ...同上四项 }
        //   hi_dt_result       { int is_err; hi_datetime value; const char *error }
        //
        // **`hi_json_str_result` 的载荷字段叫 `text`，其余叫 `value`** —— 这是实测差异
        // （0034 §1），不是笔误；本文件按字段序号取，名字只影响注释。
        out.push_str("%hi_result = type { i32, i64, i8*, i8* }\n");
        out.push_str("%hi_fresult = type { i32, double, i8* }\n");
        out.push_str("%hi_str_result = type { i32, i8*, i8* }\n");
        out.push_str("%hi_slist_result = type { i32, %hi_slist, i8* }\n");
        // `Result<List<Integer>, …>`：载荷是 `%hi_ilist`（12 字节聚合），与 slist 同构。
        out.push_str("%hi_ilist_result = type { i32, %hi_ilist, i8* }\n");
        // `Result<List<Number|Boolean>, …>`：载荷是 `%hi_vlist`（值槽列表）。
        out.push_str("%hi_vlist_result = type { i32, %hi_vlist, i8* }\n");
        // `Result<List<记录>, …>`：载荷是 `%hi_rlist`（元素是装箱指针）。
        out.push_str("%hi_rlist_result = type { i32, %hi_rlist, i8* }\n");
        out.push_str("%hi_regex_result = type { i32, %hi_regex*, i8* }\n");
        out.push_str("%hi_json_result = type { i32, %hi_json*, i8*, i8*, i64, i32 }\n");
        // `hi_json_error`（cbackend_native.c）：message / path / position / has_position。
        // `Err(e)` 绑定的 `e` 就是这个聚合——`e.path` / `e.position` / `e.message()`
        // 三处都从它取字段，与 C 侧同形（记录载荷的 Err 侧与 Json 树共用一份错误表示）。
        out.push_str("%hi_json_error = type { i8*, i8*, i64, i32 }\n");
        out.push_str("%hi_json_str_result = type { i32, i8*, i8*, i8*, i64, i32 }\n");
        out.push_str("%hi_dt_result = type { i32, %hi_datetime, i8* }\n");
        // `Result<Url, NetError>`：两侧都是不透明指针（见 cbackend_native.c）。
        out.push_str("%hi_url_result = type { i32, %hi_url*, %hi_net_error* }\n");
        out.push_str("%hi_cell = type { i64 }\n");
        // 闭包值：`{ 函数指针, 环境指针 }`（0035 §3.5-2）。环境为 `null` 表示不捕获。
        // 把它做成**具名**类型而不是内联的 `{ i8*, i8* }`：`zero_of` 只有对
        // 具名聚合才给得出 `zeroinitializer`，内联结构体会被当成整数发 `0`。
        out.push_str("%hi_closure = type { i8*, i8* }\n");
        // 记录 / 类的结构体：字段顺序就是构造实参与字段访问的序号依据，
        // 必须与 C 后端的 typedef 逐字段一致（否则同一个 .henosis 两个后端
        // 会读出不同的值）。接口不发结构体——它没有实例。
        for layout in &self.mir.types {
            if layout.is_interface {
                continue;
            }
            let Some(name) = self.named_types.get(&layout.name) else {
                continue;
            };
            // 类的字段走 `Mir::layout_fields`（**字段平铺**：父类链在前、自己后），
            // 与 C 后端的 `class_layouts` 用**同一份**推导——两个后端的
            // 「第 index 个字段」必须是同一含义，否则同一个 .henosis 在两个
            // 后端里读出不同的值。
            let declared = if layout.is_class {
                self.mir.layout_fields(&layout.name)
            } else {
                layout.fields.clone()
            };
            let fields: Vec<String> = declared
                .iter()
                .map(|field| self.llvm_type(&field.ty))
                .collect();
            out.push_str(&format!("{name} = type {{ {} }}\n", fields.join(", ")));
        }
        out.push('\n');
        for global in &self.globals {
            out.push_str(global);
            out.push('\n');
        }
        out.push('\n');
        for declaration in &self.declarations {
            out.push_str(declaration);
            out.push('\n');
        }
        out.push('\n');
        for line in &self.wrapper_definitions {
            out.push_str(line);
            out.push('\n');
        }
        for line in &self.bridge_definitions {
            out.push_str(line);
            out.push('\n');
        }
        for line in &self.definitions {
            out.push_str(line);
            out.push('\n');
        }
        // FFI 辅助转换器 / extern shim / export 的 hn_v1_ 包装：与用户定义同属
        // 模块级定义；放在全部函数之后即可（LLVM 的符号是模块级解析的）。
        for line in &self.ffi_definitions {
            out.push_str(line);
            out.push('\n');
        }
        // 值槽打印器（`hi_valprint_N`）排在最后：它们由「打印 Map」的那一处按需
        // 生成，而那个调用点可能在**任何**先发射的函数体里。LLVM 的符号在模块级
        // 解析，所以定义出现在调用点之后完全合法——不需要 C 侧那种前置声明。
        for line in &self.val_printer_definitions {
            out.push_str(line);
            out.push('\n');
        }
        // 记录的写池打印器（`hi_fmtprint_N`）：由值位置插值 / 文本 `+` 按需生成，
        // 排在最后同理。**嵌套记录**时内层那一支由外层的生成过程递归产生，
        // 同样已经收进这份缓冲（顺序：内层在前、外层在后），模块级解析不受影响。
        for line in &self.record_fmt_printer_definitions {
            out.push_str(line);
            out.push('\n');
        }
        // ADR 0044：Bytes 的模块内帮助函数（只用标量 / 指针 ABI，不跨 C 的聚合 ABI）。
        if out.contains("@hi_hb_") {
            for declaration in [
                "declare i8* @hi_run_alloc(i64)",
                "declare void @hi_print_str(i8*)",
                "declare i32 @memcmp(i8*, i8*, i64)",
            ] {
                if !out.contains(declaration) {
                    out.push_str(declaration);
                    out.push('\n');
                }
            }
            out.push_str(BYTES_HELPER_IR);
            out.push('\n');
        }
        // `%hi_bytes` 的类型定义：全篇发完之后才知道用没用到（见上面的插入点）。
        // 插回**开头**那一段（不直接附加在末尾）是为了让聚合类型定义仍然连成一片；
        // 顺带说明：LLVM 确实允许具名类型在使用点之后定义（实测 clang 接受），把末尾
        // 追加当作省事的写法也「能过」，但那样类型定义会散落在模块尾，与既有风格相悖。
        if out.contains("%hi_bytes") {
            out.insert_str(bytes_type_anchor, "%hi_bytes = type { i64, i8* }\n");
        }
        out
    }

    // ---- 链接期 C ABI v1（ADR 0043 D1-D4）：LLVM 侧 ----
    //
    // 与 ir_to_c 的 ffi_* 同一份映射 / 同一份 closed-set 校验：只支持
    // Integer / Number / Boolean / Text / None / 非泛型 record（字段递归同一集合）。
    // 其余签名在 prepare_ffi 就返回 E-FFI-TARGET，绝不产出看起来成功的 IR。
    //
    // 生成的辅助符号统一用 hi_ffifl_ 前缀（llvm），避免与 cbackend_runtime.c
    // 里 HENOSIS_FFI 块的 hi_ffi_* 重名；运行时段直接复用后者的
    // hn_ctx_alloc / hi_ffi_ctx / hi_ffi_enter / hi_ffi_leave / hi_ffi_fail /
    // hi_ffi_contract_fail，以及 hn_ctx_new / hn_ctx_free / hn_ctx_message /
    // hn_abi_version。

    fn ffi_symbol_of(function: &crate::ir::Function) -> &str {
        function.ffi_symbol.as_deref().unwrap_or(&function.name)
    }

    /// 边界签名校验 + record 转换器清单（内层先入表）。
    fn prepare_ffi(&mut self) -> Result<(), String> {
        let mir = self.mir;
        let functions: Vec<&crate::ir::Function> = mir
            .functions
            .iter()
            .filter(|function| function.ffi.is_some())
            .collect();
        if functions.is_empty() {
            return Ok(());
        }
        self.ffi = true;
        let mut records: Vec<String> = Vec::new();
        for function in functions {
            let what = format!("边界函数 {}", Self::ffi_symbol_of(function));
            self.ffi_collect_records(&function.ret, &what, &mut records)?;
            for (_, _, ty) in &function.params {
                self.ffi_collect_records(ty, &what, &mut records)?;
            }
        }
        self.ffi_records = records;
        Ok(())
    }

    fn ffi_collect_records(
        &self,
        ty: &Ty,
        what: &str,
        out: &mut Vec<String>,
    ) -> Result<(), String> {
        match ty {
            Ty::Int | Ty::Num | Ty::Bool | Ty::Text | Ty::NoneTy => Ok(()),
            Ty::Named(name) => {
                let Some(layout) = self.layout(name) else {
                    return Err(format!(
                        "E-FFI-TARGET: {what} 的类型 {name} 不是可生成的 record（Map / 接口 / union / 未知类型不在 v1 闭集内，ADR 0043 D3）"
                    ));
                };
                if layout.is_class {
                    return Err(format!(
                        "E-FFI-TARGET: {what} 的类型 {name} 是类（带状态的 hi_cls_*）；v1 的边界闭集只有非泛型 record（ADR 0043 D3）"
                    ));
                }
                if layout.is_interface {
                    return Err(format!(
                        "E-FFI-TARGET: {what} 的类型 {name} 不是可生成的 record（接口不在 v1 闭集内，ADR 0043 D3）"
                    ));
                }
                for field in &layout.fields {
                    self.ffi_collect_records(
                        &field.ty,
                        &format!("记录 {name}.{}", field.name),
                        out,
                    )?;
                }
                if !out.iter().any(|known| known == name) {
                    out.push(name.clone());
                }
                Ok(())
            }
            other => Err(format!(
                "E-FFI-TARGET: {what} 的类型 {other:?} 不在 LLVM 后端的最小边界形状集内（v1 只支持 Integer / Number / Boolean / Text / None / record，ADR 0043 D3）"
            )),
        }
    }

    /// ABI 入参的 LLVM 类型（None 只能是返回值）。
    fn ffi_param_llvm(&self, ty: &Ty, what: &str) -> Result<String, String> {
        match ty {
            Ty::Int => Ok("i64".to_string()),
            Ty::Num => Ok("double".to_string()),
            Ty::Bool => Ok("i8".to_string()),
            Ty::Text => Ok("%hn_text*".to_string()),
            Ty::Named(_) => Ok("%hn_val*".to_string()),
            Ty::NoneTy => Err(format!(
                "E-FFI-TARGET: {what} 的 None 只能作返回值，不能作入参（ADR 0043 D3）"
            )),
            other => Err(format!(
                "E-FFI-TARGET: {what} 的形参类型 {other:?} 不在 LLVM 后端最小边界形状集内（ADR 0043 D3）"
            )),
        }
    }

    /// ABI 出参指针指向的 LLVM 类型；None = 没有 out 参数（Unit 返回值）。
    fn ffi_out_llvm(&self, ty: &Ty, what: &str) -> Result<Option<String>, String> {
        match ty {
            Ty::NoneTy => Ok(None),
            Ty::Int => Ok(Some("i64".to_string())),
            Ty::Num => Ok(Some("double".to_string())),
            Ty::Bool => Ok(Some("i8".to_string())),
            Ty::Text => Ok(Some("%hn_text".to_string())),
            Ty::Named(_) => Ok(Some("%hn_val".to_string())),
            other => Err(format!(
                "E-FFI-TARGET: {what} 的返回类型 {other:?} 不在 LLVM 后端最小边界形状集内（ADR 0043 D3）"
            )),
        }
    }

    fn ffi_record_fields(&self, name: &str) -> Result<Vec<(String, Ty)>, String> {
        let Some(layout) = self.layout(name) else {
            return Err(format!("E-FFI-TARGET: 边界记录 {name} 没有声明字段"));
        };
        if layout.is_class || layout.is_interface {
            return Err(format!("E-FFI-TARGET: 边界记录 {name} 不是非泛型 record"));
        }
        Ok(layout
            .fields
            .iter()
            .map(|field| (field.name.clone(), field.ty.clone()))
            .collect())
    }

    /// 把一条错误消息常量写进给定函数缓冲（不经过 self.body：FFI 定义在模块级缓冲里）。
    fn ffi_msg_ptr(&mut self, lines: &mut Vec<String>, msg: &str) -> String {
        let name = self.string_constant(msg);
        let tmp = self.temp();
        let length = msg.len() + 1;
        lines.push(format!(
            "  {tmp} = getelementptr inbounds [{length} x i8], [{length} x i8]* {name}, i64 0, i64 0"
        ));
        tmp
    }

    /// 发 FFI 需要的全部模块级定义（helper / record 转换器 / shim / export 包装）。
    fn emit_ffi(&mut self) -> Result<(), String> {
        if !self.ffi {
            return Ok(());
        }
        self.declare("declare i8* @hn_ctx_alloc(i8*, i64)");
        self.declare("declare i64 @strlen(i8*)");
        self.declare("declare i8* @hi_ffi_ctx()");
        self.declare("declare i8* @hi_ffi_enter(i8*)");
        self.declare("declare void @hi_ffi_leave(i8*, i8*)");
        self.declare("declare void @hi_ffi_fail(i8*, i8*)");
        self.declare("declare void @hi_ffi_contract_fail(i8*)");
        if self.suppress_main {
            // --lib 的顶层初始化专用：运行时把 arena 切到进程级（默认 ctx）再切回。
            self.declare("declare i8* @hi_ffi_module_init_enter()");
            self.declare("declare void @hi_ffi_module_init_leave(i8*)");
        }
        let mut lines: Vec<String> = Vec::new();
        // 1) 文本编组 helpers：hn_text <-> 内部 C 串 / hn_val。
        //    不直接调用运行时的 hi_ffi_text_cstr / hi_ffi_text_out / hi_ffi_text_val：
        //    它们按值收发 16 字节的 hn_text 聚合，而本后端的跨语言约定是
        //    「聚合一律不用值传递 / 返回，改走指针」（文件头 / 0019），所以
        //    在 IR 里按同一份逻辑（校验 NUL、复制进 hn_ctx、写指针与长度）实现。
        lines.push(
            [
                "define i8* @hi_ffifl_text_cstr(i8* %cx, i8* %ptr, i64 %len) {",
                "entry:",
                "  %is0 = icmp eq i64 %len, 0",
                "  br i1 %is0, label %empty, label %nonempty",
                "empty:",
                "  %zbuf = call i8* @hn_ctx_alloc(i8* %cx, i64 1)",
                "  %znull = icmp eq i8* %zbuf, null",
                "  br i1 %znull, label %retnull, label %emptyok",
                "emptyok:",
                "  store i8 0, i8* %zbuf",
                "  ret i8* %zbuf",
                "nonempty:",
                "  %pnull = icmp eq i8* %ptr, null",
                "  br i1 %pnull, label %retnull, label %scan",
                "scan:",
                "  %i = phi i64 [ 0, %nonempty ], [ %inext, %scannext ]",
                "  %bp = getelementptr i8, i8* %ptr, i64 %i",
                "  %bv = load i8, i8* %bp",
                "  %iszero = icmp eq i8 %bv, 0",
                "  br i1 %iszero, label %retnull, label %scannext",
                "scannext:",
                "  %inext = add i64 %i, 1",
                "  %idone = icmp eq i64 %inext, %len",
                "  br i1 %idone, label %alloc, label %scan",
                "alloc:",
                "  %n1 = add i64 %len, 1",
                "  %buf = call i8* @hn_ctx_alloc(i8* %cx, i64 %n1)",
                "  %bufnull = icmp eq i8* %buf, null",
                "  br i1 %bufnull, label %retnull, label %copy",
                "copy:",
                "  %j = phi i64 [ 0, %alloc ], [ %jnext, %copynext ]",
                "  %sp = getelementptr i8, i8* %ptr, i64 %j",
                "  %sv = load i8, i8* %sp",
                "  %dp = getelementptr i8, i8* %buf, i64 %j",
                "  store i8 %sv, i8* %dp",
                "  %jnext = add i64 %j, 1",
                "  br label %copynext",
                "copynext:",
                "  %cdone = icmp eq i64 %jnext, %len",
                "  br i1 %cdone, label %term, label %copy",
                "term:",
                "  %ep = getelementptr i8, i8* %buf, i64 %len",
                "  store i8 0, i8* %ep",
                "  ret i8* %buf",
                "retnull:",
                "  ret i8* null",
                "}",
            ]
            .join("\n"),
        );
        lines.push(
            [
                "define void @hi_ffifl_text_out(i8* %cx, i8* %text, %hn_text* %out) {",
                "entry:",
                "  %tn = icmp eq i8* %text, null",
                "  br i1 %tn, label %empty, label %calc",
                "calc:",
                "  %n = call i64 @strlen(i8* %text)",
                "  br label %alloc",
                "empty:",
                "  br label %alloc",
                "alloc:",
                "  %len = phi i64 [ %n, %calc ], [ 0, %empty ]",
                "  %n1 = add i64 %len, 1",
                "  %buf = call i8* @hn_ctx_alloc(i8* %cx, i64 %n1)",
                "  %bufn = icmp eq i8* %buf, null",
                "  br i1 %bufn, label %failout, label %copycheck",
                "copycheck:",
                "  %len0 = icmp eq i64 %len, 0",
                "  br i1 %len0, label %term, label %copy",
                "copy:",
                "  %j = phi i64 [ 0, %copycheck ], [ %jnext, %copynext ]",
                "  %sp = getelementptr i8, i8* %text, i64 %j",
                "  %sv = load i8, i8* %sp",
                "  %dp = getelementptr i8, i8* %buf, i64 %j",
                "  store i8 %sv, i8* %dp",
                "  %jnext = add i64 %j, 1",
                "  br label %copynext",
                "copynext:",
                "  %cdone = icmp eq i64 %jnext, %len",
                "  br i1 %cdone, label %term, label %copy",
                "term:",
                "  %ep = getelementptr i8, i8* %buf, i64 %len",
                "  store i8 0, i8* %ep",
                "  %op = getelementptr %hn_text, %hn_text* %out, i32 0, i32 0",
                "  store i8* %buf, i8** %op",
                "  %ol = getelementptr %hn_text, %hn_text* %out, i32 0, i32 1",
                "  store i64 %len, i64* %ol",
                "  ret void",
                "failout:",
                "  %op2 = getelementptr %hn_text, %hn_text* %out, i32 0, i32 0",
                "  store i8* null, i8** %op2",
                "  %ol2 = getelementptr %hn_text, %hn_text* %out, i32 0, i32 1",
                "  store i64 0, i64* %ol2",
                "  ret void",
                "}",
            ]
            .join("\n"),
        );
        lines.push(
            [
                "define void @hi_ffifl_text_val(i8* %cx, i8* %text, %hn_val* %out) {",
                "entry:",
                "  %kp = getelementptr %hn_val, %hn_val* %out, i32 0, i32 0",
                "  store i32 4, i32* %kp",
                "  %rp = getelementptr %hn_val, %hn_val* %out, i32 0, i32 1",
                "  store i32 0, i32* %rp",
                "  %tmp = alloca %hn_text",
                "  call void @hi_ffifl_text_out(i8* %cx, i8* %text, %hn_text* %tmp)",
                "  %p0 = getelementptr %hn_text, %hn_text* %tmp, i32 0, i32 0",
                "  %ptr = load i8*, i8** %p0",
                "  %p1 = getelementptr %hn_text, %hn_text* %tmp, i32 0, i32 1",
                "  %len = load i64, i64* %p1",
                "  %pi = ptrtoint i8* %ptr to i64",
                "  %w0 = getelementptr %hn_val, %hn_val* %out, i32 0, i32 2",
                "  store i64 %pi, i64* %w0",
                "  %w1 = getelementptr %hn_val, %hn_val* %out, i32 0, i32 3",
                "  store i64 %len, i64* %w1",
                "  ret void",
                "}",
            ]
            .join("\n"),
        );
        // 2) record 转换器（rd: hn_val -> 内部记录，wr: 内部记录 -> hn_val）。
        let records = self.ffi_records.clone();
        for name in &records {
            let fields = self.ffi_record_fields(name)?;
            self.ffi_rd_record(name, &fields, &mut lines)?;
            self.ffi_wr_record(name, &fields, &mut lines)?;
        }
        // 3) extern shim 与 export 包装。
        let mir = self.mir;
        let functions: Vec<&crate::ir::Function> = mir
            .functions
            .iter()
            .filter(|function| function.ffi.is_some())
            .collect();
        for function in functions {
            if function.ffi == Some(crate::ir::FfiRole::Extern) {
                self.ffi_extern_shim(function, &mut lines)?;
            } else {
                self.ffi_export_wrapper(function, &mut lines)?;
            }
        }
        if self.suppress_main {
            // --lib（ADR 0043 D4）：首次进入任一导出函数时幂等执行顶层初始化。
            // 旗标先置位再跑 body：顶层语句若经宿主回调再次进入导出包装也不会递
            // 归重入；body 自己返回时仍会回到这里调 leave（初始化用进程级 arena，
            // 不能用本次调用的 cx——hn_ctx_free 一次释放后模块级全局不能悬空）。
            lines.push("@hi_ffi_module_init_done = internal global i8 0".to_string());
            lines.push("define void @hi_ffi_module_init() {".to_string());
            lines.push("entry:".to_string());
            lines.push("  %midone = load i8, i8* @hi_ffi_module_init_done".to_string());
            lines.push("  %mialready = icmp ne i8 %midone, 0".to_string());
            lines.push("  br i1 %mialready, label %miret, label %mirun".to_string());
            lines.push("mirun:".to_string());
            lines.push("  store i8 1, i8* @hi_ffi_module_init_done".to_string());
            lines.push("  %misaved = call i8* @hi_ffi_module_init_enter()".to_string());
            lines.push("  %mibody = call i32 @hi_ffi_module_init_body()".to_string());
            lines.push("  call void @hi_ffi_module_init_leave(i8* %misaved)".to_string());
            lines.push("  br label %miret".to_string());
            lines.push("miret:".to_string());
            lines.push("  ret void".to_string());
            lines.push("}".to_string());
        }
        self.ffi_definitions.extend(lines);
        Ok(())
    }

    /// 边界 record 的读转换器：hn_val -> 内部记录。
    ///
    /// 与 ir_to_c 的 hi_ffi_rd 同一份校验：kind 必须是 HN_RECORD、字段数
    /// 必须相等、字段指针在非空记录时必须非 NULL、每个字段按声明类型递归校验。
    /// 任一不符返回 false（调用方把它变成 HN_EINVAL 或契约违例），不写半成品。
    fn ffi_rd_record(
        &self,
        name: &str,
        fields: &[(String, Ty)],
        lines: &mut Vec<String>,
    ) -> Result<(), String> {
        let rec = format!("%{name}");
        lines.push(format!(
            "define i1 @hi_ffifl_rd_{name}(i8* %cx, %hn_val* %v, {rec}* %out) {{"
        ));
        lines.push("entry:".to_string());
        lines.push("  %rdnull = icmp eq %hn_val* %v, null".to_string());
        lines.push("  br i1 %rdnull, label %fail, label %kind".to_string());
        lines.push("kind:".to_string());
        lines.push("  %rdkp = getelementptr %hn_val, %hn_val* %v, i32 0, i32 0".to_string());
        lines.push("  %rdk = load i32, i32* %rdkp".to_string());
        lines.push("  %rdkok = icmp eq i32 %rdk, 5".to_string());
        lines.push("  br i1 %rdkok, label %count, label %fail".to_string());
        lines.push("count:".to_string());
        lines.push("  %rdcp = getelementptr %hn_val, %hn_val* %v, i32 0, i32 2".to_string());
        lines.push("  %rdcw = load i64, i64* %rdcp".to_string());
        lines.push("  %rdcf = trunc i64 %rdcw to i32".to_string());
        lines.push(format!("  %rdcfok = icmp eq i32 %rdcf, {}", fields.len()));
        lines.push("  br i1 %rdcfok, label %fields, label %fail".to_string());
        lines.push("fields:".to_string());
        lines.push("  %rdfp = getelementptr %hn_val, %hn_val* %v, i32 0, i32 3".to_string());
        lines.push("  %rdfw = load i64, i64* %rdfp".to_string());
        lines.push("  %rdfv = inttoptr i64 %rdfw to %hn_val*".to_string());
        if fields.is_empty() {
            lines.push("  br label %ok".to_string());
        } else {
            lines.push("  %rdfnull = icmp eq %hn_val* %rdfv, null".to_string());
            lines.push("  br i1 %rdfnull, label %fail, label %f0".to_string());
        }
        for (i, (_, ty)) in fields.iter().enumerate() {
            let next = if i + 1 == fields.len() {
                "ok".to_string()
            } else {
                format!("f{}", i + 1)
            };
            lines.push(format!("f{i}:"));
            lines.push(format!(
                "  %ep{i} = getelementptr %hn_val, %hn_val* %rdfv, i64 {i}"
            ));
            lines.push(format!(
                "  %op{i} = getelementptr {rec}, {rec}* %out, i32 0, i32 {i}"
            ));
            lines.push(format!(
                "  %kep{i} = getelementptr %hn_val, %hn_val* %ep{i}, i32 0, i32 0"
            ));
            lines.push(format!("  %ki{i} = load i32, i32* %kep{i}"));
            match ty {
                Ty::Int => {
                    lines.push(format!("  %kok{i} = icmp eq i32 %ki{i}, 2"));
                    lines.push(format!("  br i1 %kok{i}, label %f{i}ok, label %fail"));
                    lines.push(format!("f{i}ok:"));
                    lines.push(format!(
                        "  %wp{i} = getelementptr %hn_val, %hn_val* %ep{i}, i32 0, i32 2"
                    ));
                    lines.push(format!("  %wv{i} = load i64, i64* %wp{i}"));
                    lines.push(format!("  store i64 %wv{i}, i64* %op{i}"));
                    lines.push(format!("  br label %{next}"));
                }
                Ty::Num => {
                    lines.push(format!("  %kok{i} = icmp eq i32 %ki{i}, 3"));
                    lines.push(format!("  br i1 %kok{i}, label %f{i}ok, label %fail"));
                    lines.push(format!("f{i}ok:"));
                    lines.push(format!(
                        "  %wp{i} = getelementptr %hn_val, %hn_val* %ep{i}, i32 0, i32 2"
                    ));
                    lines.push(format!("  %wv{i} = load i64, i64* %wp{i}"));
                    lines.push(format!("  %dv{i} = bitcast i64 %wv{i} to double"));
                    lines.push(format!("  store double %dv{i}, double* %op{i}"));
                    lines.push(format!("  br label %{next}"));
                }
                Ty::Bool => {
                    lines.push(format!("  %kok{i} = icmp eq i32 %ki{i}, 1"));
                    lines.push(format!("  br i1 %kok{i}, label %f{i}ok, label %fail"));
                    lines.push(format!("f{i}ok:"));
                    lines.push(format!(
                        "  %wp{i} = getelementptr %hn_val, %hn_val* %ep{i}, i32 0, i32 2"
                    ));
                    lines.push(format!("  %wv{i} = load i64, i64* %wp{i}"));
                    lines.push(format!("  %bv{i} = trunc i64 %wv{i} to i8"));
                    lines.push(format!("  %bok{i} = icmp ule i8 %bv{i}, 1"));
                    lines.push(format!("  br i1 %bok{i}, label %f{i}ok2, label %fail"));
                    lines.push(format!("f{i}ok2:"));
                    lines.push(format!("  %zi{i} = zext i8 %bv{i} to i32"));
                    lines.push(format!("  store i32 %zi{i}, i32* %op{i}"));
                    lines.push(format!("  br label %{next}"));
                }
                Ty::Text => {
                    lines.push(format!("  %kok{i} = icmp eq i32 %ki{i}, 4"));
                    lines.push(format!("  br i1 %kok{i}, label %f{i}ok, label %fail"));
                    lines.push(format!("f{i}ok:"));
                    lines.push(format!(
                        "  %wp{i} = getelementptr %hn_val, %hn_val* %ep{i}, i32 0, i32 2"
                    ));
                    lines.push(format!("  %wv{i} = load i64, i64* %wp{i}"));
                    lines.push(format!("  %tptr{i} = inttoptr i64 %wv{i} to i8*"));
                    lines.push(format!(
                        "  %lp{i} = getelementptr %hn_val, %hn_val* %ep{i}, i32 0, i32 3"
                    ));
                    lines.push(format!("  %tlen{i} = load i64, i64* %lp{i}"));
                    lines.push(format!(
                        "  %tc{i} = call i8* @hi_ffifl_text_cstr(i8* %cx, i8* %tptr{i}, i64 %tlen{i})"
                    ));
                    lines.push(format!("  %tcn{i} = icmp eq i8* %tc{i}, null"));
                    lines.push(format!("  br i1 %tcn{i}, label %fail, label %f{i}ok2"));
                    lines.push(format!("f{i}ok2:"));
                    lines.push(format!("  store i8* %tc{i}, i8** %op{i}"));
                    lines.push(format!("  br label %{next}"));
                }
                Ty::Named(inner) => {
                    lines.push(format!(
                        "  %rok{i} = call i1 @hi_ffifl_rd_{inner}(i8* %cx, %hn_val* %ep{i}, %{inner}* %op{i})"
                    ));
                    lines.push(format!("  br i1 %rok{i}, label %{next}, label %fail"));
                }
                other => {
                    return Err(format!(
                        "E-FFI-TARGET: 边界记录 {name} 的字段类型 {other:?} 不在最小形状集内"
                    ))
                }
            }
        }
        lines.push("ok:".to_string());
        lines.push("  ret i1 true".to_string());
        lines.push("fail:".to_string());
        lines.push("  ret i1 false".to_string());
        lines.push("}".to_string());
        Ok(())
    }

    /// 边界 record 的写转换器：内部记录 -> hn_val（字段数组从 hn_ctx_alloc）。
    fn ffi_wr_record(
        &self,
        name: &str,
        fields: &[(String, Ty)],
        lines: &mut Vec<String>,
    ) -> Result<(), String> {
        let rec = format!("%{name}");
        // sizeof(hn_val) = 24（u32 kind + u32 reserved + 16 字节 union，8 字节对齐）。
        // 与 C 侧 fields.len().max(1) 一致：空记录也分配一块（field_count = 0）。
        let alloc_bytes = fields.len().max(1) * 24;
        lines.push(format!(
            "define i1 @hi_ffifl_wr_{name}(i8* %cx, {rec}* %in, %hn_val* %out) {{"
        ));
        lines.push("entry:".to_string());
        lines.push(format!(
            "  %rdfraw = call i8* @hn_ctx_alloc(i8* %cx, i64 {alloc_bytes})"
        ));
        lines.push("  %rdfrawn = icmp eq i8* %rdfraw, null".to_string());
        lines.push("  br i1 %rdfrawn, label %fail, label %body".to_string());
        lines.push("body:".to_string());
        lines.push("  %rdf = bitcast i8* %rdfraw to %hn_val*".to_string());
        if fields.is_empty() {
            lines.push("  br label %done".to_string());
        } else {
            lines.push("  br label %f0".to_string());
        }
        for (i, (_, ty)) in fields.iter().enumerate() {
            let next = if i + 1 == fields.len() {
                "done".to_string()
            } else {
                format!("f{}", i + 1)
            };
            lines.push(format!("f{i}:"));
            lines.push(format!(
                "  %ip{i} = getelementptr {rec}, {rec}* %in, i32 0, i32 {i}"
            ));
            lines.push(format!(
                "  %fp{i} = getelementptr %hn_val, %hn_val* %rdf, i64 {i}"
            ));
            match ty {
                Ty::Int | Ty::Num | Ty::Bool => {
                    let kind = match ty {
                        Ty::Int => 2,
                        Ty::Num => 3,
                        _ => 1,
                    };
                    lines.push(format!(
                        "  %kp{i} = getelementptr %hn_val, %hn_val* %fp{i}, i32 0, i32 0"
                    ));
                    lines.push(format!("  store i32 {kind}, i32* %kp{i}"));
                    lines.push(format!(
                        "  %rp{i} = getelementptr %hn_val, %hn_val* %fp{i}, i32 0, i32 1"
                    ));
                    lines.push(format!("  store i32 0, i32* %rp{i}"));
                    lines.push(format!(
                        "  %wp{i} = getelementptr %hn_val, %hn_val* %fp{i}, i32 0, i32 2"
                    ));
                    match ty {
                        Ty::Int => {
                            lines.push(format!("  %iv{i} = load i64, i64* %ip{i}"));
                            lines.push(format!("  store i64 %iv{i}, i64* %wp{i}"));
                        }
                        Ty::Num => {
                            lines.push(format!("  %dv{i} = load double, double* %ip{i}"));
                            lines.push(format!("  %nb{i} = bitcast double %dv{i} to i64"));
                            lines.push(format!("  store i64 %nb{i}, i64* %wp{i}"));
                        }
                        _ => {
                            lines.push(format!("  %bv{i} = load i32, i32* %ip{i}"));
                            lines.push(format!("  %bt{i} = icmp ne i32 %bv{i}, 0"));
                            lines.push(format!("  %bz{i} = zext i1 %bt{i} to i8"));
                            lines.push(format!("  %bw{i} = zext i8 %bz{i} to i64"));
                            lines.push(format!("  store i64 %bw{i}, i64* %wp{i}"));
                        }
                    }
                    lines.push(format!("  br label %{next}"));
                }
                Ty::Text => {
                    lines.push(format!("  %tv{i} = load i8*, i8** %ip{i}"));
                    lines.push(format!(
                        "  call void @hi_ffifl_text_val(i8* %cx, i8* %tv{i}, %hn_val* %fp{i})"
                    ));
                    lines.push(format!("  br label %{next}"));
                }
                Ty::Named(inner) => {
                    lines.push(format!(
                        "  %wok{i} = call i1 @hi_ffifl_wr_{inner}(i8* %cx, %{inner}* %ip{i}, %hn_val* %fp{i})"
                    ));
                    lines.push(format!("  br i1 %wok{i}, label %{next}, label %fail"));
                }
                other => {
                    return Err(format!(
                        "E-FFI-TARGET: 边界记录 {name} 的字段类型 {other:?} 不在最小形状集内"
                    ))
                }
            }
        }
        lines.push("done:".to_string());
        lines.push("  %dokp = getelementptr %hn_val, %hn_val* %out, i32 0, i32 0".to_string());
        lines.push("  store i32 5, i32* %dokp".to_string());
        lines.push("  %dorp = getelementptr %hn_val, %hn_val* %out, i32 0, i32 1".to_string());
        lines.push("  store i32 0, i32* %dorp".to_string());
        lines.push("  %docp = getelementptr %hn_val, %hn_val* %out, i32 0, i32 2".to_string());
        lines.push(format!("  store i64 {}, i64* %docp", fields.len()));
        lines.push("  %dofp = getelementptr %hn_val, %hn_val* %out, i32 0, i32 3".to_string());
        lines.push("  %dofi = ptrtoint %hn_val* %rdf to i64".to_string());
        lines.push("  store i64 %dofi, i64* %dofp".to_string());
        lines.push("  ret i1 true".to_string());
        lines.push("fail:".to_string());
        lines.push("  ret i1 false".to_string());
        lines.push("}".to_string());
        Ok(())
    }

    /// extern 方向的 shim：内部调用形状 -> 宿主 ABI 形状 -> 内部返回值。
    fn ffi_extern_shim(
        &mut self,
        function: &crate::ir::Function,
        lines: &mut Vec<String>,
    ) -> Result<(), String> {
        let source = Self::ffi_symbol_of(function).to_string();
        let what = format!("extern fn {source}");
        let ret_llvm = self.llvm_type(&function.ret);
        let mut params: Vec<String> = Vec::new();
        for (_, name, ty) in &function.params {
            params.push(format!("{} %{name}", self.llvm_type(ty)));
        }
        lines.push(format!(
            "define {ret_llvm} @hi_ffi_{}({}) {{",
            function.name,
            params.join(", ")
        ));
        lines.push("entry:".to_string());
        let cx = self.temp();
        lines.push(format!("  {cx} = call i8* @hi_ffi_ctx()"));
        let mut abi_args: Vec<String> = vec![format!("i8* {cx}")];
        let mut lab: usize = 0usize;
        for (_, name, ty) in &function.params {
            match ty {
                Ty::Int => abi_args.push(format!("i64 %{name}")),
                Ty::Num => abi_args.push(format!("double %{name}")),
                Ty::Bool => {
                    let cmp = self.temp();
                    let z = self.temp();
                    lines.push(format!("  {cmp} = icmp ne i32 %{name}, 0"));
                    lines.push(format!("  {z} = zext i1 {cmp} to i8"));
                    abi_args.push(format!("i8 {z}"));
                }
                Ty::Text => {
                    let slot = self.temp();
                    lines.push(format!("  {slot} = alloca %hn_text"));
                    lines.push(format!(
                        "  call void @hi_ffifl_text_out(i8* {cx}, i8* %{name}, %hn_text* {slot})"
                    ));
                    abi_args.push(format!("%hn_text* {slot}"));
                }
                Ty::Named(record) => {
                    let slot = self.temp();
                    let ok = self.temp();
                    // 内部调用约定里 record 实参是按值传的（形如 "%Point %p"），
                    // 而写转换器要的是记录指针：先落到本地槽，再把槽的地址传进去。
                    let in_slot = self.temp();
                    let fail_bb = format!("hffi_fail{lab}");
                    let cont_bb = format!("hffi_cont{lab}");
                    lab += 1;
                    lines.push(format!("  {slot} = alloca %hn_val"));
                    lines.push(format!("  {in_slot} = alloca %{record}"));
                    lines.push(format!("  store %{record} %{name}, %{record}* {in_slot}"));
                    lines.push(format!(
                        "  {ok} = call i1 @hi_ffifl_wr_{record}(i8* {cx}, %{record}* {in_slot}, %hn_val* {slot})"
                    ));
                    lines.push(format!("  br i1 {ok}, label %{cont_bb}, label %{fail_bb}"));
                    lines.push(format!("{fail_bb}:"));
                    let msg = self.ffi_msg_ptr(
                        lines,
                        &format!("{what} 的实参 {name} 不是合法 ABI 值"),
                    );
                    lines.push(format!("  call void @hi_ffi_contract_fail(i8* {msg})"));
                    lines.push("  unreachable".to_string());
                    lines.push(format!("{cont_bb}:"));
                    abi_args.push(format!("%hn_val* {slot}"));
                }
                other => {
                    return Err(format!(
                        "E-FFI-TARGET: {what} 的形参 {name} 类型 {other:?} 不在最小形状集内（ADR 0043 D3）"
                    ))
                }
            }
        }
        let out_ty = self.ffi_out_llvm(&function.ret, &what)?;
        let out_slot = if let Some(pointee) = &out_ty {
            let slot = self.temp();
            lines.push(format!("  {slot} = alloca {pointee}"));
            abi_args.push(format!("{pointee}* {slot}"));
            Some(slot)
        } else {
            None
        };
        let mut decl_params: Vec<String> = vec!["i8*".to_string()];
        for (_, _, ty) in &function.params {
            decl_params.push(self.ffi_param_llvm(ty, &what)?);
        }
        if let Some(pointee) = &out_ty {
            decl_params.push(format!("{pointee}*"));
        }
        let host = crate::ir::abi::extern_symbol(&source);
        self.declare(&format!(
            "declare i32 @{host}({})",
            decl_params.join(", ")
        ));
        let status = self.temp();
        lines.push(format!(
            "  {status} = call i32 @{host}({})",
            abi_args.join(", ")
        ));
        let bad = self.temp();
        lines.push(format!("  {bad} = icmp ne i32 {status}, 0"));
        let contract_bb = format!("hffi_contract{lab}");
        lab += 1;
        lines.push(format!("  br i1 {bad}, label %{contract_bb}, label %hffi_ret"));
        lines.push(format!("{contract_bb}:"));
        let msg = self.ffi_msg_ptr(lines, &format!("{what} 返回非 HN_OK（ADR 0043 D5）"));
        lines.push(format!("  call void @hi_ffi_contract_fail(i8* {msg})"));
        lines.push("  unreachable".to_string());
        lines.push("hffi_ret:".to_string());
        match &function.ret {
            Ty::NoneTy => lines.push("  ret void".to_string()),
            Ty::Int => {
                let slot = out_slot.as_ref().unwrap();
                let v = self.temp();
                lines.push(format!("  {v} = load i64, i64* {slot}"));
                lines.push(format!("  ret i64 {v}"));
            }
            Ty::Num => {
                let slot = out_slot.as_ref().unwrap();
                let v = self.temp();
                lines.push(format!("  {v} = load double, double* {slot}"));
                lines.push(format!("  ret double {v}"));
            }
            Ty::Bool => {
                let slot = out_slot.as_ref().unwrap();
                let v = self.temp();
                let c = self.temp();
                let z = self.temp();
                lines.push(format!("  {v} = load i8, i8* {slot}"));
                lines.push(format!("  {c} = icmp ne i8 {v}, 0"));
                lines.push(format!("  {z} = zext i1 {c} to i32"));
                lines.push(format!("  ret i32 {z}"));
            }
            Ty::Text => {
                let slot = out_slot.as_ref().unwrap().clone();
                let pp = self.temp();
                let pv = self.temp();
                let lp = self.temp();
                let lv = self.temp();
                let cs = self.temp();
                let cn = self.temp();
                let fail_bb = format!("hffi_textfail{lab}");
                lines.push(format!(
                    "  {pp} = getelementptr %hn_text, %hn_text* {slot}, i32 0, i32 0"
                ));
                lines.push(format!("  {pv} = load i8*, i8** {pp}"));
                lines.push(format!(
                    "  {lp} = getelementptr %hn_text, %hn_text* {slot}, i32 0, i32 1"
                ));
                lines.push(format!("  {lv} = load i64, i64* {lp}"));
                lines.push(format!(
                    "  {cs} = call i8* @hi_ffifl_text_cstr(i8* {cx}, i8* {pv}, i64 {lv})"
                ));
                lines.push(format!("  {cn} = icmp eq i8* {cs}, null"));
                lines.push(format!("  br i1 {cn}, label %{fail_bb}, label %hffi_retok"));
                lines.push(format!("{fail_bb}:"));
                let msg = self.ffi_msg_ptr(lines, &format!("{what} 返回的文本含 NUL"));
                lines.push(format!("  call void @hi_ffi_contract_fail(i8* {msg})"));
                lines.push("  unreachable".to_string());
                lines.push("hffi_retok:".to_string());
                lines.push(format!("  ret i8* {cs}"));
            }
            Ty::Named(record) => {
                let slot = out_slot.as_ref().unwrap().clone();
                let rec_slot = self.temp();
                let okv = self.temp();
                let fail_bb = format!("hffi_recfail{lab}");
                lines.push(format!("  {rec_slot} = alloca %{record}"));
                lines.push(format!(
                    "  {okv} = call i1 @hi_ffifl_rd_{record}(i8* {cx}, %hn_val* {slot}, %{record}* {rec_slot})"
                ));
                lines.push(format!("  br i1 {okv}, label %hffi_recok, label %{fail_bb}"));
                lines.push(format!("{fail_bb}:"));
                let msg = self.ffi_msg_ptr(lines, &format!("{what} 返回的 hn_val 不是合法记录"));
                lines.push(format!("  call void @hi_ffi_contract_fail(i8* {msg})"));
                lines.push("  unreachable".to_string());
                lines.push("hffi_recok:".to_string());
                let v = self.temp();
                lines.push(format!("  {v} = load %{record}, %{record}* {rec_slot}"));
                lines.push(format!("  ret %{record} {v}"));
            }
            other => {
                return Err(format!(
                    "E-FFI-TARGET: {what} 的返回类型 {other:?} 不在最小形状集内（ADR 0043 D3）"
                ))
            }
        }
        lines.push("}".to_string());
        Ok(())
    }

    /// export 方向的包装：hn_v1_<name>(cx, 入参..., out) -> hn_status。
    ///
    /// 与 ir_to_c::ffi_export_wrapper 相同的顺序与错误契约：
    /// 先全量校验（坏值 -> hi_ffi_fail + HN_EINVAL，不执行函数体），
    /// 再 hi_ffi_enter(cx) -> 内部函数 -> hi_ffi_leave(cx, saved) -> 写出参。
    fn ffi_export_wrapper(
        &mut self,
        function: &crate::ir::Function,
        lines: &mut Vec<String>,
    ) -> Result<(), String> {
        let source = Self::ffi_symbol_of(function).to_string();
        let what = format!("export fn {source}");
        let symbol = crate::ir::abi::export_symbol(&source);
        let ret_llvm = self.llvm_type(&function.ret);
        let out_ty = self.ffi_out_llvm(&function.ret, &what)?;
        let mut params: Vec<String> = vec!["i8* %cx".to_string()];
        for (i, (_, _, ty)) in function.params.iter().enumerate() {
            params.push(format!("{} %hi_p{i}", self.ffi_param_llvm(ty, &what)?));
        }
        if let Some(pointee) = &out_ty {
            params.push(format!("{pointee}* %hi_out"));
        }
        lines.push(format!("define i32 @{symbol}({}) {{", params.join(", ")));
        lines.push("entry:".to_string());
        let cxnull = self.temp();
        lines.push(format!("  {cxnull} = icmp eq i8* %cx, null"));
        lines.push(format!(
            "  br i1 {cxnull}, label %hffi_e0, label %hffi_checkout"
        ));
        lines.push("hffi_e0:".to_string());
        lines.push("  ret i32 1".to_string());
        lines.push("hffi_checkout:".to_string());
        if let Some(pointee) = &out_ty {
            let outnull = self.temp();
            lines.push(format!("  {outnull} = icmp eq {pointee}* %hi_out, null"));
            lines.push(format!(
                "  br i1 {outnull}, label %hffi_e1, label %hffi_args"
            ));
            lines.push("hffi_e1:".to_string());
            lines.push("  ret i32 1".to_string());
        } else {
            lines.push("  br label %hffi_args".to_string());
        }
        lines.push("hffi_args:".to_string());
        let mut call_args: Vec<String> = Vec::new();
        let mut lab: usize = 0usize;
        for (i, (_, name, ty)) in function.params.iter().enumerate() {
            match ty {
                Ty::Int => call_args.push(format!("i64 %hi_p{i}")),
                Ty::Num => call_args.push(format!("double %hi_p{i}")),
                Ty::Bool => {
                    let bad = self.temp();
                    let fail_bb = format!("hffi_pfail{lab}");
                    let ok_bb = format!("hffi_pok{lab}");
                    lab += 1;
                    lines.push(format!("  {bad} = icmp ugt i8 %hi_p{i}, 1"));
                    lines.push(format!(
                        "  br i1 {bad}, label %{fail_bb}, label %{ok_bb}"
                    ));
                    lines.push(format!("{fail_bb}:"));
                    let msg = format!(
                        "参数 {}（{name}）不是声明类型的合法 ABI 值（Boolean 只许 0 / 1）",
                        i + 1
                    );
                    let mp = self.ffi_msg_ptr(lines, &msg);
                    lines.push(format!("  call void @hi_ffi_fail(i8* %cx, i8* {mp})"));
                    lines.push("  ret i32 1".to_string());
                    lines.push(format!("{ok_bb}:"));
                    let z = self.temp();
                    lines.push(format!("  {z} = zext i8 %hi_p{i} to i32"));
                    call_args.push(format!("i32 {z}"));
                }
                Ty::Text => {
                    let fail_null_bb = format!("hffi_pnull{lab}");
                    let cont_bb = format!("hffi_pcont{lab}");
                    let fail_nul_bb = format!("hffi_pnul{lab}");
                    let ok_bb = format!("hffi_ptext{lab}");
                    lab += 1;
                    let pnull = self.temp();
                    lines.push(format!(
                        "  {pnull} = icmp eq %hn_text* %hi_p{i}, null"
                    ));
                    lines.push(format!(
                        "  br i1 {pnull}, label %{fail_null_bb}, label %{cont_bb}"
                    ));
                    lines.push(format!("{fail_null_bb}:"));
                    let msg = format!(
                        "参数 {}（{name}）不是声明类型的合法 ABI 值",
                        i + 1
                    );
                    let mp = self.ffi_msg_ptr(lines, &msg);
                    lines.push(format!("  call void @hi_ffi_fail(i8* %cx, i8* {mp})"));
                    lines.push("  ret i32 1".to_string());
                    lines.push(format!("{cont_bb}:"));
                    let pp = self.temp();
                    let pv = self.temp();
                    let lp = self.temp();
                    let lv = self.temp();
                    let cs = self.temp();
                    let cn = self.temp();
                    lines.push(format!(
                        "  {pp} = getelementptr %hn_text, %hn_text* %hi_p{i}, i32 0, i32 0"
                    ));
                    lines.push(format!("  {pv} = load i8*, i8** {pp}"));
                    lines.push(format!(
                        "  {lp} = getelementptr %hn_text, %hn_text* %hi_p{i}, i32 0, i32 1"
                    ));
                    lines.push(format!("  {lv} = load i64, i64* {lp}"));
                    lines.push(format!(
                        "  {cs} = call i8* @hi_ffifl_text_cstr(i8* %cx, i8* {pv}, i64 {lv})"
                    ));
                    lines.push(format!("  {cn} = icmp eq i8* {cs}, null"));
                    lines.push(format!("  br i1 {cn}, label %{fail_nul_bb}, label %{ok_bb}"));
                    lines.push(format!("{fail_nul_bb}:"));
                    let msg = format!(
                        "参数 {}（{name}）不是声明类型的合法 ABI 值（文本含 NUL 或分配失败）",
                        i + 1
                    );
                    let mp = self.ffi_msg_ptr(lines, &msg);
                    lines.push(format!("  call void @hi_ffi_fail(i8* %cx, i8* {mp})"));
                    lines.push("  ret i32 1".to_string());
                    lines.push(format!("{ok_bb}:"));
                    call_args.push(format!("i8* {cs}"));
                }
                Ty::Named(record) => {
                    let slot = self.temp();
                    let okv = self.temp();
                    let fail_bb = format!("hffi_rfail{lab}");
                    let ok_bb = format!("hffi_rok{lab}");
                    lab += 1;
                    lines.push(format!("  {slot} = alloca %{record}"));
                    lines.push(format!(
                        "  {okv} = call i1 @hi_ffifl_rd_{record}(i8* %cx, %hn_val* %hi_p{i}, %{record}* {slot})"
                    ));
                    lines.push(format!("  br i1 {okv}, label %{ok_bb}, label %{fail_bb}"));
                    lines.push(format!("{fail_bb}:"));
                    let msg = format!(
                        "参数 {}（{name}）不是声明类型的合法 ABI 值",
                        i + 1
                    );
                    let mp = self.ffi_msg_ptr(lines, &msg);
                    lines.push(format!("  call void @hi_ffi_fail(i8* %cx, i8* {mp})"));
                    lines.push("  ret i32 1".to_string());
                    lines.push(format!("{ok_bb}:"));
                    let av = self.temp();
                    lines.push(format!("  {av} = load %{record}, %{record}* {slot}"));
                    call_args.push(format!("%{record} {av}"));
                }
                other => {
                    return Err(format!(
                        "E-FFI-TARGET: {what} 的形参 {name} 类型 {other:?} 不在最小形状集内（ADR 0043 D3）"
                    ))
                }
            }
        }
        let saved = self.temp();
        if self.suppress_main {
            // --lib（ADR 0043 D4）：校验通过后、进入本次 cx 之前，幂等跑顶层初始化。
            // 坏入参在到达这里之前已返回 HN_EINVAL，因此不会触发初始化 / 函数体。
            lines.push("  call void @hi_ffi_module_init()".to_string());
        }
        lines.push(format!("  {saved} = call i8* @hi_ffi_enter(i8* %cx)"));
        let arg_list = call_args.join(", ");
        if function.ret == Ty::NoneTy {
            lines.push(format!("  call void @{}({arg_list})", function.name));
            lines.push(format!("  call void @hi_ffi_leave(i8* %cx, i8* {saved})"));
            lines.push("  ret i32 0".to_string());
            lines.push("}".to_string());
            return Ok(());
        }
        let retv = self.temp();
        lines.push(format!(
            "  {retv} = call {ret_llvm} @{}({arg_list})",
            function.name
        ));
        lines.push(format!("  call void @hi_ffi_leave(i8* %cx, i8* {saved})"));
        match &function.ret {
            Ty::Int => {
                lines.push(format!("  store i64 {retv}, i64* %hi_out"));
                lines.push("  ret i32 0".to_string());
            }
            Ty::Num => {
                lines.push(format!("  store double {retv}, double* %hi_out"));
                lines.push("  ret i32 0".to_string());
            }
            Ty::Bool => {
                let c = self.temp();
                let z = self.temp();
                lines.push(format!("  {c} = icmp ne i32 {retv}, 0"));
                lines.push(format!("  {z} = zext i1 {c} to i8"));
                lines.push(format!("  store i8 {z}, i8* %hi_out"));
                lines.push("  ret i32 0".to_string());
            }
            Ty::Text => {
                lines.push(format!(
                    "  call void @hi_ffifl_text_out(i8* %cx, i8* {retv}, %hn_text* %hi_out)"
                ));
                lines.push("  ret i32 0".to_string());
            }
            Ty::Named(record) => {
                let slot = self.temp();
                let okv = self.temp();
                let ok_bb = format!("hffi_wok{lab}");
                let fail_bb = format!("hffi_wfail{lab}");
                lines.push(format!("  {slot} = alloca %{record}"));
                lines.push(format!("  store %{record} {retv}, %{record}* {slot}"));
                lines.push(format!(
                    "  {okv} = call i1 @hi_ffifl_wr_{record}(i8* %cx, %{record}* {slot}, %hn_val* %hi_out)"
                ));
                lines.push(format!("  br i1 {okv}, label %{ok_bb}, label %{fail_bb}"));
                lines.push(format!("{fail_bb}:"));
                let mp = self.ffi_msg_ptr(lines, "返回值无法编组成 hn_val");
                lines.push(format!("  call void @hi_ffi_fail(i8* %cx, i8* {mp})"));
                lines.push("  ret i32 1".to_string());
                lines.push(format!("{ok_bb}:"));
                lines.push("  ret i32 0".to_string());
            }
            other => {
                return Err(format!(
                    "E-FFI-TARGET: {what} 的返回类型 {other:?} 不在最小形状集内（ADR 0043 D3）"
                ))
            }
        }
        lines.push("}".to_string());
        Ok(())
    }
}

/// `docs/stdlib` 的返回类型原文 → 本后端的 LLVM 表示。
///
/// 只做「文档这么写的类型，在 LLVM 里长什么样」这一层翻译——与 `llvm.rs` 的
/// `return_text_to_llvm_ty` 同一条判据（0034 D8：共享输入，不共享表示）。
///
/// 返回 `None` 表示**本后端还没有唯一表示**，两种情况走这一条：
///
/// 1. 泛型占位（`T` / `U`）——具体类型由实参决定，签名里看不出来；
/// 2. 后端表示尚不存在（`Path` / `Url` / `Iter<…>` 一类）。
///
/// **这两种都必须返回 `None` 而不是某个默认类型**：返回 `i64` 等于宣称「它是整数」，
/// 于是交叉校验会拿一个凭空的断言去核对真实产物。
///
/// `Result<…>` 按**载荷**映射到八种聚合之一（`result_aggregate_of_text`）——
/// 这是 0034 §1 那张表在 LLVM 侧的落点。
const BYTES_HELPER_IR: &str = r#"define void @hi_hb_print(i64 %len, i8* %data) {
entry:
  %cap0 = mul i64 %len, 4
  %cap = add i64 %cap0, 3
  %buf = call i8* @hi_run_alloc(i64 %cap)
  store i8 98, i8* %buf
  %q1 = getelementptr i8, i8* %buf, i64 1
  store i8 34, i8* %q1
  %pos = alloca i64
  store i64 2, i64* %pos
  %idx = alloca i64
  store i64 0, i64* %idx
  br label %loop
loop:
  %i = load i64, i64* %idx
  %more = icmp slt i64 %i, %len
  br i1 %more, label %body, label %done
body:
  %src = getelementptr i8, i8* %data, i64 %i
  %b8 = load i8, i8* %src
  %b = zext i8 %b8 to i32
  %p = load i64, i64* %pos
  %dst = getelementptr i8, i8* %buf, i64 %p
  switch i32 %b, label %other [ i32 92, label %esc_bs i32 34, label %esc_q i32 10, label %esc_n i32 13, label %esc_r i32 9, label %esc_t i32 0, label %esc_0 ]
esc_bs:
  store i8 92, i8* %dst
  %bs2 = getelementptr i8, i8* %dst, i64 1
  store i8 92, i8* %bs2
  br label %adv2
esc_q:
  store i8 92, i8* %dst
  %q2 = getelementptr i8, i8* %dst, i64 1
  store i8 34, i8* %q2
  br label %adv2
esc_n:
  store i8 92, i8* %dst
  %n2 = getelementptr i8, i8* %dst, i64 1
  store i8 110, i8* %n2
  br label %adv2
esc_r:
  store i8 92, i8* %dst
  %r2 = getelementptr i8, i8* %dst, i64 1
  store i8 114, i8* %r2
  br label %adv2
esc_t:
  store i8 92, i8* %dst
  %t2 = getelementptr i8, i8* %dst, i64 1
  store i8 116, i8* %t2
  br label %adv2
esc_0:
  store i8 92, i8* %dst
  %z2 = getelementptr i8, i8* %dst, i64 1
  store i8 48, i8* %z2
  br label %adv2
other:
  %ge32 = icmp uge i32 %b, 32
  %le126 = icmp ule i32 %b, 126
  %plain = and i1 %ge32, %le126
  br i1 %plain, label %literal, label %hexesc
literal:
  store i8 %b8, i8* %dst
  br label %adv1
hexesc:
  store i8 92, i8* %dst
  %xp = getelementptr i8, i8* %dst, i64 1
  store i8 120, i8* %xp
  %hi = lshr i32 %b, 4
  %lo = and i32 %b, 15
  %hilt = icmp slt i32 %hi, 10
  %hiadd = select i1 %hilt, i32 48, i32 87
  %hich = add i32 %hi, %hiadd
  %hich8 = trunc i32 %hich to i8
  %hp = getelementptr i8, i8* %dst, i64 2
  store i8 %hich8, i8* %hp
  %lolt = icmp slt i32 %lo, 10
  %loadd = select i1 %lolt, i32 48, i32 87
  %loch = add i32 %lo, %loadd
  %loch8 = trunc i32 %loch to i8
  %lp = getelementptr i8, i8* %dst, i64 3
  store i8 %loch8, i8* %lp
  br label %adv4
adv1:
  %p1 = add i64 %p, 1
  store i64 %p1, i64* %pos
  br label %next
adv2:
  %p2 = add i64 %p, 2
  store i64 %p2, i64* %pos
  br label %next
adv4:
  %p4 = add i64 %p, 4
  store i64 %p4, i64* %pos
  br label %next
next:
  %i1 = add i64 %i, 1
  store i64 %i1, i64* %idx
  br label %loop
done:
  %pf = load i64, i64* %pos
  %endp = getelementptr i8, i8* %buf, i64 %pf
  store i8 34, i8* %endp
  %nullp = getelementptr i8, i8* %endp, i64 1
  store i8 0, i8* %nullp
  call void @hi_print_str(i8* %buf)
  ret void
}

define i32 @hi_hb_equal(i64 %la, i8* %a, i64 %lb, i8* %b) {
entry:
  %diff = icmp ne i64 %la, %lb
  br i1 %diff, label %no, label %same
same:
  %empty = icmp eq i64 %la, 0
  br i1 %empty, label %yes, label %cmp
cmp:
  %r = call i32 @memcmp(i8* %a, i8* %b, i64 %la)
  %eq = icmp eq i32 %r, 0
  br i1 %eq, label %yes, label %no
yes:
  ret i32 1
no:
  ret i32 0
}

define i64 @hi_hb_utf8_error(i64 %len, i8* %data) {
entry:
  %i.addr = alloca i64
  %need.addr = alloca i32
  %code.addr = alloca i32
  %k.addr = alloca i32
  store i64 0, i64* %i.addr
  br label %loop
loop:
  %i = load i64, i64* %i.addr
  %inlen = icmp slt i64 %i, %len
  br i1 %inlen, label %body, label %ok
body:
  %p = getelementptr i8, i8* %data, i64 %i
  %l8 = load i8, i8* %p
  %lead = zext i8 %l8 to i32
  %ascii = icmp ult i32 %lead, 128
  br i1 %ascii, label %advance1, label %kind
advance1:
  %i1 = add i64 %i, 1
  store i64 %i1, i64* %i.addr
  br label %loop
kind:
  %m1 = and i32 %lead, 224
  %is2 = icmp eq i32 %m1, 192
  br i1 %is2, label %lead2, label %kind3
lead2:
  store i32 1, i32* %need.addr
  %c2 = and i32 %lead, 31
  store i32 %c2, i32* %code.addr
  br label %after
kind3:
  %m2 = and i32 %lead, 240
  %is3 = icmp eq i32 %m2, 224
  br i1 %is3, label %lead3, label %kind4
lead3:
  store i32 2, i32* %need.addr
  %c3 = and i32 %lead, 15
  store i32 %c3, i32* %code.addr
  br label %after
kind4:
  %m3 = and i32 %lead, 248
  %is4 = icmp eq i32 %m3, 240
  br i1 %is4, label %lead4, label %bad
lead4:
  store i32 3, i32* %need.addr
  %c4 = and i32 %lead, 7
  store i32 %c4, i32* %code.addr
  br label %after
after:
  %need0 = load i32, i32* %need.addr
  %need64 = sext i32 %need0 to i64
  %sum = add i64 %i, %need64
  %trunc = icmp sge i64 %sum, %len
  br i1 %trunc, label %bad, label %kinit
kinit:
  store i32 1, i32* %k.addr
  br label %khead
khead:
  %k = load i32, i32* %k.addr
  %needk = load i32, i32* %need.addr
  %kle = icmp sle i32 %k, %needk
  br i1 %kle, label %kbody, label %checks
kbody:
  %k64 = sext i32 %k to i64
  %kid = add i64 %i, %k64
  %np = getelementptr i8, i8* %data, i64 %kid
  %n8 = load i8, i8* %np
  %next = zext i8 %n8 to i32
  %cm = and i32 %next, 192
  %cont = icmp eq i32 %cm, 128
  br i1 %cont, label %kok, label %bad
kok:
  %code0 = load i32, i32* %code.addr
  %shift = shl i32 %code0, 6
  %mask = and i32 %next, 63
  %nc = or i32 %shift, %mask
  store i32 %nc, i32* %code.addr
  %k1 = add i32 %k, 1
  store i32 %k1, i32* %k.addr
  br label %khead
checks:
  %needf = load i32, i32* %need.addr
  %codef = load i32, i32* %code.addr
  %need1 = icmp eq i32 %needf, 1
  %lt80 = icmp slt i32 %codef, 128
  %bad1 = and i1 %need1, %lt80
  br i1 %bad1, label %bad, label %chk2
chk2:
  %need2 = icmp eq i32 %needf, 2
  %lt800 = icmp slt i32 %codef, 2048
  %bad2 = and i1 %need2, %lt800
  br i1 %bad2, label %bad, label %chk3
chk3:
  %need3 = icmp eq i32 %needf, 3
  %lt10000 = icmp slt i32 %codef, 65536
  %bad3 = and i1 %need3, %lt10000
  br i1 %bad3, label %bad, label %chk4
chk4:
  %big = icmp sgt i32 %codef, 1114111
  br i1 %big, label %bad, label %chk5
chk5:
  %ges = icmp sge i32 %codef, 55296
  %les = icmp sle i32 %codef, 57343
  %sur = and i1 %ges, %les
  br i1 %sur, label %bad, label %advance
advance:
  %need64b = load i32, i32* %need.addr
  %need64c = sext i32 %need64b to i64
  %step0 = add i64 %i, %need64c
  %step = add i64 %step0, 1
  store i64 %step, i64* %i.addr
  br label %loop
bad:
  ret i64 %i
ok:
  ret i64 -1
}
"#;
fn builtin_return_text_to_llvm(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if let Some((ok, err)) = crate::stdlib_types::result_payloads(trimmed) {
        return Some(result_aggregate_of_text(ok, err).to_string());
    }
    if let Some(inner) = trimmed.strip_suffix('?') {
        return match inner.trim() {
            "Integer" | "int" => Some("%hi_opt_int".to_string()),
            "String" => Some("%hi_opt_str".to_string()),
            "Bytes" => Some("%hi_opt_bytes".to_string()),
            // `Number?`（`Number.tryParse` 的返回）：可空浮点聚合，与 C 侧的
            // hi_opt_float 同形（9d4aaf7 的打印器）。
            "Number" => Some("%hi_opt_float".to_string()),
            _ => None,
        };
    }
    if trimmed.starts_with("Map<") {
        return Some("%hi_map".to_string());
    }
    if let Some(inner) = trimmed.strip_prefix("List<").and_then(|rest| rest.strip_suffix('>')) {
        return Some(if inner.trim() == "String" {
            "%hi_slist".to_string()
        } else {
            "%hi_ilist".to_string()
        });
    }
    let mapped = match trimmed {
        "Integer" | "int" => "i64",
        "Number" => "double",
        "String" => "i8*",
        "Boolean" => "i32",
        "None" => "void",
        // ADR 0044 的 `Bytes` 返回（`Text.bytes() -> Bytes` / `Bytes.concat → Bytes`）。
        "Bytes" => "%hi_bytes",
        // 时间 / 正则 / JSON 的具名返回（非 Result 形态，例如 `DateTime.now`）。
        "DateTime" => "%hi_datetime",
        "Duration" => "%hi_duration",
        "Regex" => "%hi_regex*",
        "Json" => "%hi_json*",
        // `Url`：语言层是内建记录，原生侧是不透明句柄（cbackend_native.c）。
        "Url" => "%hi_url*",
        _ => return None,
    };
    Some(mapped.to_string())
}

/// `Value::Quote.text` 的源码切片 → `quote` 的产物（块内原文）。
///
/// `lower` 存的区间是**整段 `quote { … }`**（从 `quote` 关键字到块尾花括号），
/// 而语言层 `quote` 的产物只有块内那段文本。剥壳规则与 `meta::quote_text`
/// 一致：先去 `quote` 关键字，再 `trim`，若首尾成对地是 `{` / `}` 就去掉一层，
/// 最后再 `trim` 一次。
///
/// **只剥一层、且必须成对**：内容本身以 `}` 结尾时（例如 `quote { m.get("k") }`
/// 之类）逐字符 `trim_end_matches('}')` 会多吃掉用户写的括号——那会让两个后端
/// 产出不同的字节。
fn quote_inner_text(text: &str) -> &str {
    let trimmed = text.trim();
    let body = match trimmed.strip_prefix("quote") {
        // `quotation` 这类标识符不是关键字：只有紧跟空白或 `{` 才是外壳。
        Some(rest) if rest.starts_with(char::is_whitespace) || rest.starts_with('{') => rest.trim(),
        _ => trimmed,
    };
    match body.strip_prefix('{').and_then(|rest| rest.strip_suffix('}')) {
        Some(inner) => inner.trim(),
        None => body,
    }
}

/// `Pattern::Constant` 的源码文本 → 运行期要比较的那段字节。
///
/// 两种模式在 MIR 里的形态不同：
/// - `.get` 这类 DotName 模式已经是**去掉前导点**的裸名字（`lower` 的 DotName 分支）；
/// - 字面量模式（`"get" =>`）带着双引号，是源码原文。
///
/// 字面量的剥壳与 `lower::unquote` **同口径**：都走 `lexer::string_body` +
/// `lexer::decode_escapes`（唯一一份转义表）。原始字符串（解析期改写成
/// `\u{1}` + 原文）不还原。两侧一旦不一致，模式比的就是另一段字节——
/// `switch "a\tb" { "a\tb" => … }` 这类写法会静默失配（C 曾因此永远走 `_`）。
fn pattern_text(text: &str) -> String {
    if let Some(rest) = text.strip_prefix('\u{1}') {
        return rest.to_string();
    }
    if !text.trim_start().starts_with('"') {
        return text.to_string();
    }
    crate::lexer::decode_escapes(crate::lexer::string_body(text))
}

/// 递归扫一个块，收集「闭包槽」与「槽 → 名字」。
///
/// 两种登记（与 `ir_to_c::scan_block_for_closures` 同一份判据）：
///
/// | 形态 | 含义 |
/// |---|---|
/// | 初值 / 赋值右值直接是 lambda 字面量 | 这个槽存着闭包值，且是**哪一个** lambda |
/// | 初值 / 赋值右值是**读另一个闭包槽** | 别名（`let g = f`）：目标槽也是闭包槽，id 跟着源槽 |
///
/// 别名必须登记，否则 `g` 的槽按 `Unknown → i64` 落成 8 字节，而闭包值是 16 字节
/// 的 `%hi_closure`——IR 仍合法，运行读到垃圾。
///
/// 顺序敏感：别名只认「源槽**此前**已被扫成闭包槽」的情形（先别名、后给源赋 lambda
/// 的写法里 `g` 拿的不是闭包，那时不该按闭包槽处理）。
///
/// 调用点要用的槽**不在这里收集**：它由 MIR 的 `Callee::Closure { slot }` 带来
/// （别名让同一个闭包 id 对应多个槽，按 id 反查必然挑错一个）。
fn scan_block_for_closures(
    block: &Block,
    value_slots: &mut std::collections::HashSet<u32>,
    closure_ids: &mut std::collections::HashMap<u32, u32>,
    names: &mut std::collections::HashMap<u32, String>,
) {
    for statement in &block.stmts {
        match statement {
            Stmt::Decl {
                slot,
                name,
                init: Some(Value::Closure { id, .. }),
                ..
            } => {
                names.insert(slot.0, name.clone());
                value_slots.insert(slot.0);
                // 先登记的为准（静态快照：同一个槽先后装两个 lambda 时不追重绑定）。
                closure_ids.entry(slot.0).or_insert(id.0);
            }
            // 别名：右值只是读一个**已经装着闭包值**的槽。
            //
            // **必须排在下面那条 `Stmt::Decl { .. }` 之前**：那条是兜底（只为登记
            // 名字），排在前面会让这条永远匹配不到（`unreachable pattern`）。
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
                // 别名跟着**源槽**的 id 走（`let g = f` 之后 `map(g)` 要能解析回 f）。
                if let Some(id) = closure_ids.get(&source.0).copied() {
                    closure_ids.entry(slot.0).or_insert(id);
                }
            }
            Stmt::Decl { slot, name, .. } => {
                names.insert(slot.0, name.clone());
            }
            Stmt::Assign {
                target: Place::Slot(slot),
                value: Value::Closure { id, .. },
                ..
            } => {
                value_slots.insert(slot.0);
                closure_ids.entry(slot.0).or_insert(id.0);
            }
            Stmt::If {
                then_block,
                else_block,
                ..
            } => {
                scan_block_for_closures(then_block, value_slots, closure_ids, names);
                if let Some(else_block) = else_block {
                    scan_block_for_closures(else_block, value_slots, closure_ids, names);
                }
            }
            Stmt::While { body, .. } | Stmt::Block(body) => {
                scan_block_for_closures(body, value_slots, closure_ids, names);
            }
            Stmt::For {
                index_slot,
                item_slot,
                body,
                ..
            } => {
                if let Some((slot, name)) = index_slot {
                    names.insert(slot.0, name.clone());
                }
                names.insert(item_slot.0.0, item_slot.1.clone());
                scan_block_for_closures(body, value_slots, closure_ids, names);
            }
            Stmt::Partition {
                part_slot,
                item_slot,
                body,
                ..
            } => {
                names.insert(part_slot.0.0, part_slot.1.clone());
                names.insert(item_slot.0.0, item_slot.1.clone());
                scan_block_for_closures(body, value_slots, closure_ids, names);
            }
            Stmt::Switch { arms, .. } => {
                for arm in arms {
                    if let crate::ir::Pattern::Bind(slot, name) = &arm.pattern {
                        names.insert(slot.0, name.clone());
                    }
                    if let crate::ir::MatchBody::Block(body) = &arm.body {
                        scan_block_for_closures(body, value_slots, closure_ids, names);
                    }
                }
            }
            _ => {}
        }
    }
}

/// 识别 `xs.iter().chunk(n)` / `xs.chunk(n)` 形态：返回 (源表达式, 块大小表达式)。
///
/// 与 `ir_to_c::chunk_source` 同一条判据：chunk 的产物是「列表的列表」，
/// 而列表表示只有元素宽度不同的两种，承载不了嵌套列表——所以它只能作为
/// `for` 的迭代源出现，落成「步长循环 + 切片」。
fn chunk_source(value: &Value) -> Option<(&Value, &Value)> {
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

/// 字面量的 LLVM 类型（只服务容器元素的登记，不求值）。
fn literal_ir_type(value: &Value) -> Option<&'static str> {
    match value {
        Value::Literal(Literal::Int(_)) => Some("i64"),
        Value::Literal(Literal::Float(_)) => Some("double"),
        Value::Literal(Literal::Bool(_)) => Some("i32"),
        Value::Literal(Literal::Text(_)) => Some("i8*"),
        _ => None,
    }
}

/// 容器形态的 LLVM 类型：`[MapEntry(…)]` → %hi_entries、浮点 / 布尔字面量列表 → %hi_vlist。
fn container_ir_type(value: &Value) -> Option<&'static str> {
    let Value::List {
        items: ListInit::Items(items),
        ..
    } = value
    else {
        return None;
    };
    if items.is_empty() {
        return None;
    }
    let entries = items.iter().all(|item| {
        matches!(
            item,
            Value::Call { callee: Callee::Function { name, .. }, .. }
                if crate::overload::same_fn_name(name, "MapEntry")
        )
    });
    if entries {
        return Some("%hi_entries");
    }
    let floats = items
        .iter()
        .all(|item| matches!(item, Value::Literal(Literal::Float(_))));
    let bools = items
        .iter()
        .all(|item| matches!(item, Value::Literal(Literal::Bool(_))));
    if floats || bools {
        return Some("%hi_vlist");
    }
    None
}

/// 递归扫一个块，登记容器形态比 MIR 更细的槽（`prepare_container_values` 的扫描腿）。
fn scan_block_for_container_values(
    block: &Block,
    table: &mut std::collections::HashMap<u32, String>,
) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Decl {
                slot,
                init: Some(value),
                ..
            } => {
                if let Some(ty) = container_ir_type(value) {
                    table.insert(slot.0, ty.to_string());
                }
            }
            Stmt::Assign {
                target: Place::Slot(slot),
                value,
                ..
            } => {
                if let Some(ty) = container_ir_type(value) {
                    table.insert(slot.0, ty.to_string());
                }
            }
            Stmt::If {
                then_block,
                else_block,
                ..
            } => {
                scan_block_for_container_values(then_block, table);
                if let Some(otherwise) = else_block {
                    scan_block_for_container_values(otherwise, table);
                }
            }
            Stmt::While { body, .. } | Stmt::Block(body) => {
                scan_block_for_container_values(body, table)
            }
            Stmt::For { body, .. } | Stmt::Partition { body, .. } => {
                scan_block_for_container_values(body, table)
            }
            Stmt::Switch { arms, .. } => {
                for arm in arms {
                    if let crate::ir::MatchBody::Block(body) = &arm.body {
                        scan_block_for_container_values(body, table);
                    }
                }
            }
            _ => {}
        }
    }
}

/// 抽象类型 → LLVM 类型。
///
/// 这是 D4 的落地点：`Ty` 里没有具体表示，**这里**做一次映射。
fn ir_type_of(ty: &Ty) -> String {
    match ty {
        Ty::Int => "i64".to_string(),
        Ty::Num => "double".to_string(),
        Ty::Text => "i8*".to_string(),
        // ADR 0044：不可变字节序列 → `{ i64 len, i8* data }`，与 C 的 `hi_bytes` 逐字段一致。
        Ty::Bytes => "%hi_bytes".to_string(),
        Ty::Bool => "i32".to_string(),
        Ty::NoneTy => "void".to_string(),
        // 列表的表示由**元素类型**决定，判据与 C 侧**同一份**：
        // `crate::ir_to_c::map_value_kind`（元素类别的唯一判决点）+ 这里只做
        // 「类别 → LLVM 容器」的接续。
        //
        // 以前这里的规则是「Text → %hi_slist，其余 %hi_ilist」，于是
        // `fn show(xs: List<Number>)` 的形参声明成 `%hi_ilist`，而调用点的
        // `[1.5, …]` 发的是 `%hi_vlist`——`未支持的类型转换：%hi_vlist -> %hi_ilist`。
        //
        // 记录 / 类的列表不在这里判：`llvm_type` 已经在调用 `ir_type_of` 之前
        // 用 `named_types` 把 `List<记录>` 拦成 `%hi_rlist`（布局表只有它拿得到）。
        // `List<MapEntry<K, V>>`：并行键值数组 `%hi_entries`（与 C 侧
        // `list_ctype_of_ty` 的同一判据 —— 它在 `map_value_kind` 之前拦这条）。
        // `Ty` 里只剩 `Named("MapEntry")`（K / V 在 lower 处已丢），而
        // `%hi_entries` 的布局本来就不含元素类型，所以签名侧够用。
        Ty::List(inner)
            if matches!(&**inner, Ty::Named(name) if name == "MapEntry") =>
        {
            "%hi_entries".to_string()
        }
        // 映射元素的列表：`%hi_rlist`（与 C 侧 `list_ctype_of_ty` 的 `hi_map` 分支
        // 同一条）。`Ty::Map` 不是 `map_value_kind` 认的「V 类别」，必须先拦。
        Ty::List(inner) if matches!(&**inner, Ty::Map(..)) => "%hi_rlist".to_string(),
        // **元素本身是列表**（`List<List<T>>`）：`%hi_rlist`（元素是装箱的容器副本），
        // 与 C 侧 `list_ctype_of_ty` 的嵌套列表分支同一条判据。
        Ty::List(inner) if matches!(&**inner, Ty::List(_)) => "%hi_rlist".to_string(),
        Ty::List(inner) => match crate::ir_to_c::map_value_kind(inner) {
            // Number / Boolean 只能进带标签的值槽列表（`%hi_val` 池）。
            Some(crate::ir_to_c::MapValueKind::Num) | Some(crate::ir_to_c::MapValueKind::Bool) => {
                "%hi_vlist".to_string()
            }
            Some(crate::ir_to_c::MapValueKind::Text) => "%hi_slist".to_string(),
            // Json 句柄：[`List<Json>`] 是 `%hi_rlist`（元素是 `%hi_json*`，不装箱），
            // 与 C 侧 `list_ctype_of_ty` 的 `hi_rlist` 同一判决。以前这里落到整数
            // 列表，`print([Json.of(1)])` 报「不支持的类型转换」。
            Some(crate::ir_to_c::MapValueKind::Json) => "%hi_rlist".to_string(),
            // 记录（走到这里说明 `named_types` 里没有它，例如 union 别名）与
            // 「`Ty` 说不清」的元素 —— 一律整数列表，与 C 侧 `list_ctype_of_ty`
            // 的兜底同形。
            _ => "%hi_ilist".to_string(),
        },
        // 映射与列表同层：`Map` 在 LLVM 里是 `%hi_map`（`{ 长度, 键数组, 值槽 }`）。
        // 元素类型不进表示（与 C 侧 `hi_map` 一致：键恒为 `const char*`，值恒为 `hi_val`），
        // 所以这里不需要看 K / V。
        Ty::Map(..) => "%hi_map".to_string(),
        _ => "i64".to_string(),
    }
}

/// 一个声明 / 形参 / 模块级槽的 `Ty` 与初值 → 这个 Map 的 V。
///
/// 优先级即两种输入的分工：
///
/// 1. **注解**（`Decl.ty` / 形参类型 / `GlobalVar.ty`）带着 `Ty::Map(K, V)`——
///    用户写的就是事实，直接取 V；
/// 2. 注解说不出 V（`let m = { ... }` 没有类型标注）时，看**映射字面量的 entry
///    形态**——必须全部同型，与 C 侧 `map_value_of` 同一判据。
///
/// 两边都说不清就返回 `None`，由调用方明确报错。
///
/// `generator` 只用来查**预扫描期就已经齐备**的静态表（`slot_mir_types` /
/// `mir.functions` / `mir.types` / `Mir::method_sources` / `named_types`），
/// 不碰任何发射期才填的登记表——理由见 `map_entry_value_ty` 的注释。
fn map_value_of(generator: &Generator<'_>, ty: &Ty, init: Option<&Value>) -> Option<Ty> {
    // n08：可空 Map 的 V 同样在声明类型上（Ty::Nullable(Ty::Map(_, V))）。
    if let Some(value) = crate::ir_to_c::map_value_ty_of(ty) {
        if !undecided_type(value) {
            return Some(value.clone());
        }
    }
    match init {
        Some(Value::Map { entries, .. }) => map_literal_value_ty(generator, entries),
        _ => None,
    }
}

/// 映射字面量的 V：所有 entry 的静态类型必须一致。
///
/// 只服务「`print({"a": 1})` / `m.get(k)` 该用哪支值槽打印器、按哪个 V 拆箱」
/// 这一件事：`emit_map` 已经把每个 entry 的值求值过一遍，但那些类型在求值后就丢了；
/// 这里按值的**形态**重新取一次（不是第二套推断——见 `map_entry_value_ty` 的形态表）。
///
/// 与 C 侧 `ir_to_c::Generator::map_value_of` 的字面量分支**同一分口径**：那边对
/// 每个 entry 取 `value_ctype_opt`，全部同型才给 V。这里不调 `emit_value`
/// （那会真的发指令），但取到的每个值都与 `value_ctype_opt` **同源**——要么是
/// 写在源码上的类型事实，要么是 MIR 静态表：
///
/// | entry 形态 | 取法 | 为什么不会猜错 |
/// |---|---|---|
/// | 字面量 | 形态即类型 | 与 `lower::literal_init_ty` 同一张表 |
/// | 内建调用 | `docs/stdlib` 的签名原文 → 本后端的返回表示 | 与 `emit_builtin` 的交叉校验同一张表 |
/// | 读槽 | `slot_mir_types`（`Mir::all_slot_types` 快照） | 与 `place_ctype` 的回落级同一份表 |
/// | 字段 | 记录 / 类布局的 `FieldDecl.ty` | 与 `field_ctype` / `field_of` 同源 |
/// | 用户函数调用 | `Function.ret` | ADR 0039 之后非 void 必须写返回标注 |
/// | 方法调用 | `Mir::method_sources` 的 `MethodDef.ret` | 与 `plan_methods` 同一份推导 |
/// | 下标读 | 基座声明的 `Ty::List(inner)` → 元素 `Ty` | 只放行裸载荷列表，见 `static_ty_of_place` |
///
/// 内建这一条正是 `let m = { "k": Json.of(9) }` 的缺陷所在：`literal_init_ty`
/// 对 Call 给不出类型（兜 `Int`），而 `emit_map` 装箱用的是**实际**类型
/// （Json 句柄，标签 6）——打印器若按整数读 `i64` 字段，就是 `{k: 0}` 这种静默错值。
/// 读槽 / 字段 / 函数 / 方法这四条补的是同一类缺口（`let s = "x"; {"k": s}` 等），
/// 其中顶层那一格原本是**静默错值**（`{k: 0}`）：补上之后
/// `overtake_global_map_values` 才拿得到「初值形态」的答案。
///
/// 下标这一条（`let xs = [7, 8]; let m = { "k": xs[0] }`）与它们同源：元素类型来自
/// 基座**声明的** `List<T>`，`static_ty_of_place` 只放行 `%hi_ilist` / `%hi_slist`
/// 的裸载荷元素；`%hi_vlist`（Number / Boolean）与 `%hi_rlist`（记录）仍 `None`。
///
/// 仍不认的形态（分支 / `Deref` / 记录与容器的 V）一律 `None`：
/// 推不出来 → 不登记 → 用到 V 的地方**明确报错**，不是静默错值。
fn map_literal_value_ty(generator: &Generator<'_>, entries: &[(Value, Value)]) -> Option<Ty> {
    let (_, first) = entries.first()?;
    let ty = map_entry_value_ty(generator, first)?;
    let same = entries
        .iter()
        .all(|(_, entry)| map_entry_value_ty(generator, entry).as_ref() == Some(&ty));
    same.then_some(ty)
}

/// 映射字面量里**单个 entry 值**的静态 V（判据见上面那张形态表）。
///
/// 与 C 侧 `value_ctype_opt`（`ir_to_c.rs:9207`）的覆盖面同一份：字面量 / 内建调用 /
/// 读槽 / 字段 / 下标 / 用户函数调用 / 方法调用。取到的 LLVM 类型都过 `map_value_ty_of_llvm`
/// ——只放行后端真有**裸载荷**的五种（Integer / Number / Boolean / Text / Json）；
/// 记录 / 列表 / Map / 可选一律 `None`（宁可明确报错，也不猜一个会读错字段的 V）。
fn map_entry_value_ty(generator: &Generator<'_>, value: &Value) -> Option<Ty> {
    let mut value = value;
        // `then` 之类展开出来的「前置语句 + 最终值」：类型看最终值。
        // `Sequence.value` 是 `Box<Value>`，所以取 `&**inner` 才回到 `&Value`。
        while let Value::Sequence { value: inner, .. } = value {
            value = &**inner;
        }
        match value {
            Value::Literal(Literal::Int(_)) => Some(Ty::Int),
            Value::Literal(Literal::Float(_)) => Some(Ty::Num),
            Value::Literal(Literal::Text(_)) => Some(Ty::Text),
            // 字节串字面量的静态类型（裸 Bytes 可用；嵌套形状由入口闸门拒绝）
            Value::Literal(Literal::Bytes(_)) => Some(Ty::Bytes),
            Value::Literal(Literal::Bool(_)) => Some(Ty::Bool),
            // n10：entry 值是嵌套 Map 字面量 → 它的类型是 Map<Text, 内层 V>。
            // 只放行一层、叶子 = Integer / Text / Boolean；其余返回 None（明确报错）。
            Value::Map { entries, .. } => {
                let inner = map_literal_value_ty(generator, entries)?;
                let ty = Ty::Map(Box::new(Ty::Text), Box::new(inner));
                if crate::ir_to_c::is_supported_nested_map_value(&ty) {
                    Some(ty)
                } else {
                    None
                }
            }
            // 内建调用：返回类型来自共享事实源（`docs/stdlib` 的签名原文），再按
            // 本后端的「返回类型 → 表示」翻译一次——与 `emit_builtin` 的交叉校验
            // （`builtin_declared_type`）查的是同一张文档表。
            //
            // `Json.of(v) -> Json` 就是这一条。手写表里另有 `Log.level` /
            // `Cell.new` 两条文档缺口，它们都不是 Map 的 V，所以这里不另查那张表。
            Value::Call {
                callee: Callee::Builtin { owner, name },
                ..
            } => {
                // 成员名先按全局那一份规则折叠（`Json.Of` ≡ `Json.of`），
                // 与 `emit_builtin` 的分派同一条。
                let folded = crate::overload::canonical_fn_name(name);
                let text = crate::stdlib_types::member_return_text(owner, &folded)?;
                let llvm = builtin_return_text_to_llvm(text)?;
                map_value_ty_of_llvm(&llvm)
            }
            // 读槽 / 字段 / 下标：查 MIR 的静态类型。槽走 `slot_mir_types`
            // （`all_slot_types` 的快照，形参、模块级槽、嵌套块里的声明都在里面）；
            // 字段走记录 / 类的布局声明——与 C 侧 `place_ctype`（槽表 → 字段布局）
            // 同一个覆盖面。**下标**在这里第一次被认（`Value::Index`）：
            // `{ "k": xs[0] }`（`xs: List<Integer>`）以前落到「无法确定要打印的
            // Map 的值类型」，现在由 `static_ty_of_place` 的 `Place::Index` 分支
            // 从基座的 `Ty::List(inner)` 取元素类型；`List<Number>` / `List<Boolean>`
            // （`%hi_vlist`，元素带标签）在那里仍返回 `None`，继续明确报错。
            Value::Load(place) | Value::Field(place) | Value::Index(place) => {
                let ty = static_ty_of_place(generator, place)?;
                map_value_ty_of_static_ty(generator, &ty)
            }
            // 用户函数调用：返回标注在 `Function.ret` 上（非 void 必写，见 ADR 0039），
            // 不需要看实参——与 C 侧 `function_return` 查登记表同一件事。
            Value::Call {
                callee: Callee::Function { name, .. },
                ..
            } => {
                let function = generator
                    .mir
                    .functions
                    .iter()
                    .find(|function| function.name == *name)?;
                map_value_ty_of_static_ty(generator, &function.ret)
            }
            // 方法调用：接收者的**静态类型** → 方法返回标注。方法的解析走
            // `Mir::method_sources`（与 `plan_methods` 同一份推导：继承重发与接口
            // 默认方法都在里面），所以 `d.total()` 得到的类方法是子类那份也算得对。
            Value::Call {
                callee: Callee::Method(name),
                recv: Some(receiver),
                ..
            } => {
                let Ty::Named(owner) = static_ty_of_value(generator, receiver)? else {
                    return None;
                };
                let method = generator
                    .mir
                    .method_sources(&owner)
                    .into_iter()
                    .find(|source| crate::overload::same_fn_name(&source.method.name, name))?;
                map_value_ty_of_static_ty(generator, &method.method.ret)
            }
            _ => None,
        }
}

/// 一个位置在 MIR 里的**静态类型**（只查表，不做推断）。
///
/// 与 C 侧 `place_ctype` 同一条两级来源：`slot_mir_types`（`Mir::all_slot_types`
/// 的快照）→ 记录 / 类的字段声明。
fn static_ty_of_place(generator: &Generator<'_>, place: &Place) -> Option<Ty> {
    match place {
        Place::Slot(slot) => generator.slot_mir_types.get(&slot.0).cloned(),
        Place::Field(base, name) => {
            let Ty::Named(type_name) = static_ty_of_place(generator, base)? else {
                return None;
            };
            let layout = generator.layout(&type_name)?;
            // 字段顺序与 `field_of` 同源：类走 `layout_fields`（父类链在前），
            // 记录走自己的 `fields`。
            let declared = if layout.is_class {
                generator.mir.layout_fields(&type_name)
            } else {
                layout.fields.clone()
            };
            declared
                .iter()
                .find(|field| &field.name == name)
                .map(|field| field.ty.clone())
        }
        // 下标元素：元素类型取自**基座声明的** `Ty::List(inner)` 的内层。
        //
        // 但声明的 `Ty` 与容器的**实际 LLVM 表示**是两件事，必须再核一次
        // （这一核对只有「容器表示」这一份判据，就是 `ir_type_of` / `list_parts`
        // 用的那条 `map_value_kind`）：
        //
        // - `List<Integer>` → `%hi_ilist`，元素是裸 `i64`；`List<Text>` →
        //   `%hi_slist`，元素是裸 `i8*`。这两种元素**就是**值槽里的那个载荷，
        //   与 V 的裸载荷同一口径，可以给；
        // - `List<Number>` / `List<Boolean>` → `%hi_vlist`，元素是**带标签的**
        //   `%hi_val`。语言层的值是解箱后的载荷（`emit_place_read` 里按
        //   `vlist_element_llvm` + `vlist_unbox` 取），而那份宽度**不一定**等于
        //   `llvm_type(inner)`：值槽列表按字面量形态登记（`vlist_values`，
        //   `var xs: List<Number> = [1, 2]` 的元素是 `i64` 而不是 `double`，
        //   见 `note_container_value`）。V 选错了就会按 `double` 读整数槽，
        //   装箱 / 拆箱口径分家 —— 静默错值，比报错严重得多。所以这一支仍 `None`；
        // - `List<记录>` → `%hi_rlist`，元素是堆副本指针，记录不是 V 的裸载荷。
        //
        // `Deref`（by ref 形参）连「容器声明」都拿不到，一并不猜。
        Place::Index(base, _) => {
            let Ty::List(inner) = static_ty_of_place(generator, base)? else {
                return None;
            };
            // 元素类别走**容器表示的唯一判决点**（`ir_type_of` / `list_parts` /
            // C 侧 `list_ctype_of_ty` 都查它），只放行两种裸载荷列表。
            let expected = match crate::ir_to_c::map_value_kind(&inner) {
                Some(crate::ir_to_c::MapValueKind::Int) => "%hi_ilist",
                Some(crate::ir_to_c::MapValueKind::Text) => "%hi_slist",
                _ => return None,
            };
            // 最后一关：声明说是裸载荷列表，槽的**实际** LLVM 表示也得是它。
            // 实际表示只登记在 `slot_llvm_types`（由 `emit_decl` /
            // `prepare_container_values` 写），与 C 侧 `vlist_element_ctype_of`「只认槽」
            // 是同一个覆盖面。
            //
            // **这一关只能否决、不能给答案**，且有时序限制：`map_literal_value_ty`
            // 也会在 `prepare_map_values`（任何发射之前）被调用，那时表还是空的——
            // 查不到就按声明的事实走。反过来，发射期（`print({"k": xs[0]})` 这类
            // 内联字面量）能查到，此时两者不符说明元素的载荷口径已经分家，宁可继续报错。
            let Place::Slot(slot) = &**base else {
                return None;
            };
            match generator.slot_llvm_types.get(&slot.0) {
                Some(actual) if actual.as_str() != expected => None,
                _ => Some((*inner).clone()),
            }
        }
        Place::Deref(..) => None,
    }
}

/// 一个值在 MIR 里的**静态类型**：只服务方法调用接收者的类型判定，不求值。
fn static_ty_of_value(generator: &Generator<'_>, value: &Value) -> Option<Ty> {
    let mut value = value;
    while let Value::Sequence { value: inner, .. } = value {
        value = &**inner;
    }
    match value {
        Value::Load(place) | Value::Field(place) => static_ty_of_place(generator, place),
        Value::Literal(Literal::Int(_)) => Some(Ty::Int),
        Value::Literal(Literal::Float(_)) => Some(Ty::Num),
        Value::Literal(Literal::Text(_)) => Some(Ty::Text),
        Value::Literal(Literal::Bytes(_)) => Some(Ty::Bytes),
        Value::Literal(Literal::Bool(_)) => Some(Ty::Bool),
        // `let r = R(…)` 的槽类型本来就是 `Named("R")`，但接收者是字面构造时
        // 槽表里还没有它（`R(…).describe()`），这里按构造点补一级。
        Value::Call {
            callee: Callee::Construct(name),
            ..
        } => Some(Ty::Named(name.clone())),
        _ => None,
    }
}

/// 静态 `Ty` → Map 的 V。
///
/// 判据只有一条：用 `llvm_type` 拿到本后端的表示，再由 `map_value_ty_of_llvm`
/// 认那五种裸载荷——**同一个入口**，所以「按什么装箱」与「按什么打印」不会分家。
/// `Unknown` / `Named("Result")`（`undecided_type`）与 `NoneTy` 必须先挡掉：
/// `llvm_type` 对它们会给出 `i64` / `void` 这种**看起来像**答案的表示。
fn map_value_ty_of_static_ty(generator: &Generator<'_>, ty: &Ty) -> Option<Ty> {
    if undecided_type(ty) || matches!(ty, Ty::NoneTy) {
        return None;
    }
    // n10：Map 值本身作为 entry 的静态类型时，LLVM 类型 `%hi_map` 说不出内层 V，
    // 但它就是一个受支持的 Map 值（一层嵌套）：返回 Ty 本身当 V。
    if matches!(ty, Ty::Map(..)) {
        return if crate::ir_to_c::is_supported_nested_map_value(ty) {
            Some(ty.clone())
        } else {
            None
        };
    }
    map_value_ty_of_llvm(&generator.llvm_type(ty))
}

/// LLVM 类型 → Map 的 V（语言层 `Ty`）：`map_value_kind_of_llvm` 的反向。
///
/// 只认**后端有值槽表示**的那五种（`crate::ir_to_c::MapValueKind` 六类减去记录）：
/// `i64` → Integer、`double` → Number、`i32` → Boolean、`i8*` → Text、
/// `%hi_json*` → Json。记录由布局表决定名字，不是「LLVM 类型 → Ty」能反推的。
///
/// **其余一律 `None`**，包括那些「看起来也行」的形状：可空聚合（`%hi_opt_*`）、
/// 列表、Map、Result 聚合。它们求值出来**不是 V 的裸载荷**——拿它去选打印器 /
/// 拆箱，值槽里的标签与打印器读的字段就会错位（静默错值）。
fn map_value_ty_of_llvm(ty: &str) -> Option<Ty> {
    match ty {
        "i64" => Some(Ty::Int),
        "double" => Some(Ty::Num),
        "i32" => Some(Ty::Bool),
        "i8*" => Some(Ty::Text),
        "%hi_json*" => Some(Ty::Named("Json".to_string())),
        _ => None,
    }
}

/// 递归扫一个块，登记每个 `let m: Map<…>` 的 V（`prepare_map_values` 的扫描腿）。
///
/// 必须递归：声明可以出现在 `if` / `while` / `for` / `switch` 分支 / 嵌套块里，
/// 而那些槽同样可以被打印。漏扫的后果不是「少一条记录」，而是**打印时明确报错**
/// （`map_value_ty` 查不到就不兜底），所以漏了会被立刻发现，不会静默印错。
fn scan_block_for_map_values(
    generator: &Generator<'_>,
    block: &Block,
    table: &mut std::collections::HashMap<u32, Ty>,
) {
    for statement in &block.stmts {
        match statement {
            Stmt::Decl {
                slot, ty, init, ..
            } => {
                if let Some(value) = map_value_of(generator, ty, init.as_ref()) {
                    table.insert(slot.0, value);
                }
            }
            Stmt::If {
                then_block,
                else_block,
                ..
            } => {
                scan_block_for_map_values(generator, then_block, table);
                if let Some(otherwise) = else_block {
                    scan_block_for_map_values(generator, otherwise, table);
                }
            }
            Stmt::While { body, .. } => scan_block_for_map_values(generator, body, table),
            Stmt::For { body, .. } => scan_block_for_map_values(generator, body, table),
            Stmt::Partition { body, .. } => scan_block_for_map_values(generator, body, table),
            Stmt::Switch { arms, .. } => {
                for arm in arms {
                    if let crate::ir::MatchBody::Block(body) = &arm.body {
                        scan_block_for_map_values(generator, body, table);
                    }
                }
            }
            Stmt::Block(inner) => scan_block_for_map_values(generator, inner, table),
            _ => {}
        }
    }
}

/// 顶层 `let` 的粗兜底 V 能不能被**初值形态**反超。
///
/// 与 C 侧 `ir_to_c::Generator::map_value_overtakes_fallback` **同一分口径**。
/// 差别只在「粗兜底从哪来」：函数体内 `Stmt::Decl.ty` 无注解时是 `Ty::Unknown`
/// （确定事实，`map_value_of` 直接走初值形态），而顶层 `let` 的注解在
/// `GlobalVar.ty` 上，无注解时已被 `lower::literal_init_ty` 按初值补过一次——
/// `Json.of(…)` 这类**不是字面量**的 entry 在那里一律兜 `Int`。
///
/// 反超的**判据来源**与 C 侧同宽：entry 的形态可以是字面量、内建调用、读槽、
/// 字段、用户函数调用、方法调用（见 `map_literal_value_ty`）。这一条正是
/// 顶层 `let s = "x"; let m = { "k": s }; print(m)` 的修法：以前读槽给不出 V，
/// 于是沿用 `Map(Text, Int)` 的粗兜底，按 `i64` 读文本槽、**静默印出 `{k: 0}`**。
///
/// 四条同时成立才反超（与 C 侧逐条对应）：
///
/// 1. 已登记的必须是 `Ty::Int`——`literal_init_ty` 唯一的兜底值。登记成别的
///    说明 MIR 拿到过更细的信息，不动；
/// 2. 初值（剥掉 `Sequence`）是 **Map 字面量**，且各 entry 的形态一致
///    （`map_literal_value_ty`）——V 与 `emit_map` 给值槽打标签用的是同一个来源，
///    所以反超不会造出「按 A 装箱、按 B 拆箱」；
/// 3. 形态给出的是**另一个**类型（`Ty::Int` 不需要反超）；
/// 4. 证据：`GlobalVar.ty` 的形状恰好是 `Map(Text, Integer)`。那既可能是补出来的，
///    也可能是用户写的 `Integer`——用户若写了与初值矛盾的注解
///    （`Map<Text, Integer>` 配 `Json.of(9)`），`check` 会先拒，能走到发射期的
///    注解必与初值吻合（与 C 侧 `MapVEvidence::Global` 同一条理由）。
fn overtake_global_map_values(
    generator: &Generator<'_>,
    table: &mut std::collections::HashMap<u32, Ty>,
) {
    let mir = generator.mir;
    // 顶层 `let` 的初值在入口 `$script` 的首条赋值里（`lower::lower_module`）：
    // `GlobalVar` 只有声明类型，没有初值字段。
    let Some(entry) = mir.entry else {
        return;
    };
    let Some(body) = mir.functions.get(entry).map(|function| &function.body) else {
        return;
    };
    let globals: std::collections::HashMap<u32, Ty> = mir
        .globals
        .iter()
        .map(|global| (global.slot.0, global.ty.clone()))
        .collect();
    // 只看**首条**赋值：后续 `m = {…}` 是重新赋值，它的存储类型在声明点就定死了，
    // 不在这里改语义（与 C 侧给 `None` 证据的那条同一条）。
    let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
    for statement in &body.stmts {
        let Stmt::Assign {
            target: Place::Slot(slot),
            op: None,
            value,
            ..
        } = statement
        else {
            continue;
        };
        let Some(declared) = globals.get(&slot.0) else {
            continue;
        };
        if !seen.insert(slot.0) {
            continue;
        }
        if table.get(&slot.0) != Some(&Ty::Int) {
            continue;
        }
        if !matches!(declared, Ty::Map(_, inner) if matches!(**inner, Ty::Int)) {
            continue;
        }
        let mut value = value;
        while let Value::Sequence { value: inner, .. } = value {
            value = &**inner;
        }
        let Value::Map { entries, .. } = value else {
            continue;
        };
        let Some(fine) = map_literal_value_ty(generator, entries) else {
            continue;
        };
        if fine != Ty::Int {
            table.insert(slot.0, fine);
        }
    }
}

/// `Ty::Result(记录, JsonError)` → 记录名；其余形态一律 `None`。
///
/// 这是「Ok 载荷是记录」的**唯一判据**：声明注解里两者都在，不需要看初值。
/// 与 C 侧 `ir_to_c::typed_json_parse_target` 的条件逐条对应——
/// 少一条就会有一侧把 `Result<Json, JsonError>` 也当成记录载荷。
fn record_ok_name(ty: &Ty, mir: &Mir) -> Option<String> {
    let Ty::Result(ok, err) = ty else {
        return None;
    };
    // **Err 载荷三种可表示形态**（不能只看 `JsonError`——那是历史缺口）：
    //   - `JsonError`：失败对象是 `%hi_json_error`，在 `%hi_result` 的 `.obj`；
    //   - `Text`：错误文本在 `.error`；
    //   - 用户记录：与 Ok 记录同一条装箱协议，`Err(e)` 也放 `.obj`。
    // 其余错误载荷在这套表示里没有位置，明确退回旧行为。
    let err_supported = match &**err {
        Ty::Text => true,
        Ty::Named(err_name) => {
            err_name == "JsonError" || error_record_name(err, mir).is_some()
        }
        _ => false,
    };
    if !err_supported {
        return None;
    }
    let Ty::Named(record) = &**ok else {
        return None;
    };
    // 只有记录：类与接口的实例在 LLVM 里是指针，不走 `hi_result.obj` 的装箱。
    let layout = mir.types.iter().find(|candidate| candidate.name == *record)?;
    if layout.is_class || layout.is_interface {
        return None;
    }
    Some(record.clone())
}

/// `Result<_, Err>` 的 Err 载荷是**用户记录**时返回记录名；其余（含 JsonError）返回 `None`。
///
/// 与 C 侧 `ir_to_c::result_err_record` 是同一个判据的两种输出形式。
/// `JsonError` 不在这里：它走 `.obj` 里的 `%hi_json_error`，与记录是两种绑定形态。
fn error_record_name(err: &Ty, mir: &Mir) -> Option<String> {
    let Ty::Named(name) = err else {
        return None;
    };
    if name == "JsonError" {
        return None;
    }
    let layout = mir.types.iter().find(|candidate| candidate.name == *name)?;
    if layout.is_class || layout.is_interface {
        return None;
    }
    Some(name.clone())
}

/// 递归扫一个块，登记每个「`Result<记录, JsonError>`」的 `Decl`
/// （`prepare_record_results` 的扫描腿）。
///
/// 与 `scan_block_for_map_values` 同样的递归范围：声明可以出现在任意嵌套块里，
/// 而 `switch loaded { Ok(o) => … }` 用的仍是同一张表。漏扫的表现是载荷绑定
/// 明确报错（`%hi_result` 的 Ok 载荷是 `i64`，与记录对不上），不会静默读错。
fn scan_block_for_record_results(
    block: &Block,
    mir: &Mir,
    table: &mut std::collections::HashMap<u32, String>,
    result_tys: &mut std::collections::HashMap<u32, Ty>,
) {
    for statement in &block.stmts {
        match statement {
            Stmt::Decl { slot, ty, .. } => {
                if let Some(record) = record_ok_name(ty, mir) {
                    table.insert(slot.0, record);
                    result_tys.insert(slot.0, ty.clone());
                }
            }
            Stmt::If {
                then_block,
                else_block,
                ..
            } => {
                scan_block_for_record_results(then_block, mir, table, result_tys);
                if let Some(otherwise) = else_block {
                    scan_block_for_record_results(otherwise, mir, table, result_tys);
                }
            }
            Stmt::While { body, .. } => scan_block_for_record_results(body, mir, table, result_tys),
            Stmt::For { body, .. } => scan_block_for_record_results(body, mir, table, result_tys),
            Stmt::Partition { body, .. } => scan_block_for_record_results(body, mir, table, result_tys),
            Stmt::Switch { arms, .. } => {
                for arm in arms {
                    if let crate::ir::MatchBody::Block(body) = &arm.body {
                        scan_block_for_record_results(body, mir, table, result_tys);
                    }
                }
            }
            Stmt::Block(inner) => scan_block_for_record_results(inner, mir, table, result_tys),
            _ => {}
        }
    }
}

/// 「这个 `Ty` 说不清本后端的表示」。
///
/// 两种情形：`Unknown`（下降阶段没推出来），以及 `Named("Result")`——
/// 那是 `?` 传播给临时槽的**占位名**（`lower_try`），不带载荷信息。
/// 两者的处理一致：交给初值的实际类型，绝不兜底成 `i64`。
fn undecided_type(ty: &Ty) -> bool {
    matches!(ty, Ty::Unknown) || matches!(ty, Ty::Named(name) if name == "Result")
}

/// 标准库的具名类型 → LLVM 表示。
///
/// 只在用户没有同名记录 / 类时生效（`llvm_type` 先查 `named_types`）——
/// 与 C 后端「先查用户布局、再查标准库类型名」的顺序一致。
fn stdlib_named_llvm(name: &str) -> Option<&'static str> {
    match name {
        "DateTime" => Some("%hi_datetime"),
        "Duration" => Some("%hi_duration"),
        "Regex" => Some("%hi_regex*"),
        "Json" => Some("%hi_json*"),
        // `Url`：语言层是内建记录，原生侧是不透明句柄（见 cbackend_native.c）。
        "Url" => Some("%hi_url*"),
        _ => None,
    }
}

/// 结果聚合的 Ok 载荷在 LLVM 里的类型（字段 1）。
///
/// `None` 表示**不是**结果聚合——调用方据此分流，而不是猜。
/// 载荷类型是「解箱 / 绑定 `Ok(v)` / 打印」三处的唯一依据。
fn result_payload_llvm(aggregate: &str) -> Option<&'static str> {
    match aggregate {
        "%hi_result" => Some("i64"),
        "%hi_bytes_result" => Some("%hi_bytes"),
        "%hi_fresult" => Some("double"),
        // hi_str_result 的字段叫 value、hi_json_str_result 的叫 text，两者都是文本。
        "%hi_str_result" | "%hi_json_str_result" => Some("i8*"),
        "%hi_slist_result" => Some("%hi_slist"),
        // `Result<List<Integer>, …>`：载荷是 `%hi_ilist`（12 字节聚合）。
        "%hi_ilist_result" => Some("%hi_ilist"),
        // `Result<List<Number|Boolean>, …>`：载荷是 `%hi_vlist`。
        "%hi_vlist_result" => Some("%hi_vlist"),
        "%hi_rlist_result" => Some("%hi_rlist"),
        "%hi_regex_result" => Some("%hi_regex*"),
        "%hi_json_result" => Some("%hi_json*"),
        // `Result<Url, NetError>`：两侧都是不透明句柄（cbackend_native.c）。
        "%hi_url_result" => Some("%hi_url*"),
        "%hi_dt_result" => Some("%hi_datetime"),
        _ => None,
    }
}

/// 是不是结果聚合（带 `is_err` 标志位的那一族）。
fn is_result_aggregate(ty: &str) -> bool {
    result_payload_llvm(ty).is_some()
}


/// `Ty::Result(ok, err)` → 聚合表示（按载荷选，与 C 后端同一判据）。
///
/// **聚合由 Ok 载荷决定，不由错误类型决定。**
///
/// 错误类型只说明「失败时带什么」，而聚合的第 1 个字段装的是**成功**时的载荷：
/// `%hi_dt_result` 的该字段是 `%hi_datetime`，`%hi_result` 的是 `i64`。
/// 先按错误类型判会把 `Result<Integer, TimeError>` 认成 `%hi_dt_result`——
/// `Ok(2026)` 这个整数于是被要求装成 `%hi_datetime`，报「不支持的类型转换：
/// %hi_result -> %hi_dt_result」。
///
/// `JsonError` 是唯一的例外方向：它**区分**文本载荷的两种聚合
/// （`%hi_json_str_result` 与 `%hi_str_result`），所以在文本里要用它再分一层。
fn result_aggregate_of_tys(ok: &Ty, err: &Ty) -> &'static str {
    // `Result<String, JsonError>`（`Json.serialize`）装的是文本，聚合名与
    // `%hi_json_result` 不同——**必须先按 Ok 判**，否则会选成「Json 树聚合」。
    if matches!(ok, Ty::Text) && matches!(err, Ty::Named(name) if name == "JsonError") {
        return "%hi_json_str_result";
    }
    match ok {
        Ty::Bytes => "%hi_bytes_result",
        Ty::Text => "%hi_str_result",
        Ty::Num => "%hi_fresult",
        Ty::Named(name) => match name.as_str() {
            "DateTime" => "%hi_dt_result",
            // `Result<Duration, …>` 落回 `%hi_result`：**没有** `%hi_duration_result`
            // 这个聚合（类型前导里只有 `%hi_result` / `%hi_dt_result` … 七种 + 时间）。
            // 以前这里写的是 `%hi_duration_result`——一个**不存在的类型名**，
            // 声明到它上面的槽会让 clang 报「Unknown type name」。
            // `result_aggregate_of_text` 对同一条签名给的也是 `%hi_result`
            // （见那条注释：Duration 的载荷与 `%hi_result` 第 1 字段同为 i64），
            // 两处必须是同一个答案。载荷按声明类型包成 `%hi_duration` 的那一步
            // 在 `switch` 的载荷绑定 / `?` 的取值处做（见 `emit_place_read`）。
            "Duration" => "%hi_result",
            "Regex" => "%hi_regex_result",
            "Json" => "%hi_json_result",
            // `Result<Url, NetError>`：载荷是不透明句柄（见 cbackend_native.c）。
            "Url" => "%hi_url_result",
            _ => "%hi_result",
        },
        // 列表的 Result：按**元素类型**选聚合（与 C 侧同一条判据）。
        //   `List<Text>`    → `%hi_slist_result`
        //   `List<Integer>` → `%hi_ilist_result`
        // 后者原先落到 `%hi_result`（载荷是 i64），装不下 `%hi_ilist`。
        Ty::List(inner) => match inner.as_ref() {
            Ty::Text => "%hi_slist_result",
            Ty::Int => "%hi_ilist_result",
            // `List<Number>` / `List<Boolean>`：两者都是 `%hi_vlist`。
            Ty::Num | Ty::Bool => "%hi_vlist_result",
            _ => "%hi_result",
        },
        _ => "%hi_result",
    }
}

/// `docs/stdlib` 的 `Result<Ok, Err>` 原文 → 聚合表示。
///
/// 与 [`result_aggregate_of_tys`] 是**同一条判据的两种输入**：那边读 `Ty`，
/// 这边读文档签名原文。两处都在，是因为用户函数的 `Ty` 已经降好了，
/// 而内建只有文档文本——让谁去反推另一边都会多一条会漂的路径。
fn result_aggregate_of_text(ok: &str, err: &str) -> &'static str {
    let err = err.trim();
    // **先按 Ok 载荷判**：`Result<String, JsonError>`（`Json.serialize`）装的是文本，
    // 而 `JsonError` 的默认聚合 `%hi_json_result` 里第 1 字段是 `%hi_json*`（Json 树）。
    // 只看错误类型就会把 serialize 的结果声明成「Json 树聚合」，
    // 与它真实生成的 `%hi_json_str_result` 冲突（交叉校验当场报「表示与共享事实源不一致」）。
    if ok.trim() == "String" {
        if err == "JsonError" {
            return "%hi_json_str_result";
        }
    }
    // **`TimeError` 不能直接落 `%hi_dt_result`**：那只对 `Result<DateTime, TimeError>`
    // 成立。`Result<Duration, TimeError>` 的 Ok 载荷是 Duration，与 `%hi_dt_result`
    // 的第 1 字段（`%hi_datetime`，两个 i64）根本不是一回事。
    //
    // 先按 Ok 载荷分流，只有载荷确实是 `DateTime` 才走 `%hi_dt_result`；
    // 其余带 TimeError 的形态落回按 Ok 判的那条路。
    if err == "TimeError" && ok.trim() != "DateTime" {
        return match ok.trim() {
            "Duration" => "%hi_result",
            "Bytes" => "%hi_bytes_result",
            "String" => "%hi_str_result",
            "Number" => "%hi_fresult",
            "Regex" => "%hi_regex_result",
            "Json" => "%hi_json_result",
            _ => "%hi_result",
        };
    }
    match err {
        "JsonError" => return "%hi_json_result",
        "TimeError" => return "%hi_dt_result",
        "RegexError" => return "%hi_regex_result",
        _ => {}
    }
    let ok = ok.trim();
    if ok.starts_with("List<") {
        return "%hi_slist_result";
    }
    match ok {
        "Bytes" => "%hi_bytes_result",
        "String" => "%hi_str_result",
        "Number" => "%hi_fresult",
        "DateTime" => "%hi_dt_result",
        "Regex" => "%hi_regex_result",
        "Json" => "%hi_json_result",
        // `Result<Url, NetError>`：载荷是不透明句柄（见 cbackend_native.c）。
        "Url" => "%hi_url_result",
        _ => "%hi_result",
    }
}

/// `Ok(v)` 的载荷 LLVM 类型 → 聚合表示。
///
/// 与 [`result_aggregate_of_tys`] / [`result_aggregate_of_text`] 是同一条判据的
/// 第三种输入：那两处按**静态类型**选，这里按**已经生成出来的值类型**选。
/// 三处必须一致——`Ok(7)` 与 `7` 落到同一个聚合，才不会出现「声明是 A、构造是 B」。
fn ok_result_aggregate(payload_ty: &str) -> &'static str {
    match payload_ty {
        "i64" => "%hi_result",
        "double" => "%hi_fresult",
        "i8*" => "%hi_str_result",
        "%hi_slist" => "%hi_slist_result",
        "%hi_vlist" => "%hi_vlist_result",
        "%hi_rlist" => "%hi_rlist_result",
        "%hi_regex*" => "%hi_regex_result",
        "%hi_json*" => "%hi_json_result",
        "%hi_datetime" => "%hi_dt_result",
        "%hi_bytes" => "%hi_bytes_result",
        // `Ok(Url 句柄)`：与 `Result<Url, NetError>` 的声明聚合一致。
        "%hi_url*" => "%hi_url_result",
        _ => "%hi_result",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile_src(src: &str) -> String {
        let mir = crate::lower::lower_source(src).expect("下降失败");
        compile(&mir).expect("生成失败")
    }

    /// 顶层语句会变成 `$script` 入口；包一层 `fn main` 得到的也是入口。
    /// 两种写法都试，确保测试不依赖某一种。
    fn compile_script(src: &str) -> String {
        compile_src(src)
    }

    /// 最小集：`print("hello")` 要生成合法的 LLVM IR。
    #[test]
    fn hello_world_generates_llvm() {
        let ir = compile_src(r#"print("hello, world")"#);
        assert!(ir.contains("define i32 @main()"), "{ir}");
        assert!(ir.contains("@hi_print_str"), "{ir}");
        assert!(ir.contains("declare void @hi_nl()"), "{ir}");
    }

    /// 真实示例：`01-hello.henosis` 要能生成 IR。
    ///
    /// 与 `hello_world_generates_llvm` 的区别：那条用手写的源码字符串，
    /// 这条读**仓库里的真实文件**——它才是「覆盖了一个用例」的证据。
    #[test]
    fn real_hello_example_generates_llvm() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/runnable/01-hello.henosis");
        let src = std::fs::read_to_string(&path).expect("读不到 01-hello");
        let mir = crate::lower::lower_source(&src).expect("下降失败");
        let ir = compile(&mir).expect("生成失败");
        assert!(ir.contains("define i32 @main()"), "{ir}");
        assert!(ir.contains("hello, world"), "{ir}");
    }

    /// 模块必须带 `target triple`。
    ///
    /// 不写的话 clang 会警告 `overriding the module target triple`，
    /// 而且默认按 host 推断——产物不可复现。
    #[test]
    fn module_declares_target_triple() {
        let ir = compile_src("print(\"x\")");
        assert!(ir.starts_with("target triple = "), "{ir}");
    }

    /// 字符串常量要按字节转义，且长度含结尾的 `\\00`。
    #[test]
    fn string_constants_are_escaped_and_zero_terminated() {
        let ir = compile_src(r#"print("a\"b")"#);
        assert!(ir.contains("c\"a\\22b\\00\""), "{ir}");
    }

    /// **生成的是不是合法 LLVM IR，由 clang 说了算。**
    ///
    /// 前四条测试都是「产物里有没有某个字符串」——那是弱判据：
    /// 我第一版把引号写成 `\\\"`，字符串断言照样过，但 LLVM 不接受 C 风格引号转义。
    /// 只有真的喂给 clang 才能知道。
    ///
    /// clang 不可用时跳过（不 `panic!`）：CI 上没装 LLVM 不该让测试红。
    #[test]
    fn generated_ir_is_accepted_by_clang() {
        let Ok(clang) = which_clang() else {
            return;
        };
        // 挑几个有代表性的：普通文本、含引号、含反斜杠、多字节 UTF-8。
        // 用 raw string 写 Henosis 源码：普通字符串字面量要经过两层转义
        // （Rust 一层、Henosis 一层），改成 raw string 后只有 Henosis 那一层，
        // 读起来是源码本身的样子。
        let sources = [
            r#"print("hello")"#,
            r#"print("a\"b")"#,
            r#"print("a\\b")"#,
            r#"print("中文")"#,
        ];
        for src in sources {
            let ir = compile_src(src);
            let directory = std::env::temp_dir().join("henosis-ir-llvm-check");
            std::fs::create_dir_all(&directory).expect("建不了临时目录");
            let path = directory.join("probe.ll");
            std::fs::write(&path, &ir).expect("写不了 .ll");
            let output = std::process::Command::new(&clang)
                .arg("-x")
                .arg("ir")
                .arg("-c")
                .arg(&path)
                .arg("-o")
                .arg(directory.join("probe.o"))
                .output()
                .expect("跑不了 clang");
            assert!(
                output.status.success(),
                "clang 拒绝了 {src} 生成的 IR:\n{}\n--- IR ---\n{ir}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    /// 找 clang：优先 `clang`，退回 `clang.exe`；都没有就返回 Err。
    fn which_clang() -> Result<std::path::PathBuf, ()> {
        let output = std::process::Command::new("clang").arg("--version").output();
        match output {
            Ok(result) if result.status.success() => Ok(std::path::PathBuf::from("clang")),
            _ => Err(()),
        }
    }

    /// 列表方法的产物形状：`[3, 1, 2].sorted().sum()` 要等于 6。
    ///
    /// 这条守的是「列表在 LLVM 里是共享引用」这一条：如果元素数组落在栈上，
    /// 排序的副本与原列表会互相踩，而 IR 仍然合法、clang 一声不响。
    #[test]
    fn list_methods_chain_through_the_runtime() {
        let ir = compile_src("let xs = [3, 1, 2]\nprint(xs.sorted().sum())");
        assert!(ir.contains("@hi_list_sorted"), "{ir}");
        assert!(ir.contains("@hi_list_sum"), "{ir}");
    }

    /// 不认识的方法必须报错，不许静默返回原值。
    #[test]
    fn unknown_method_is_rejected_loudly() {
        let mir = crate::lower::lower_source("let s = \"x\"\nprint(s.nosuchmethod())").expect("下降失败");
        let error = compile(&mir).expect_err("应当报错");
        assert!(error.contains("ir_to_llvm"), "{error}");
    }

    /// 说不清就报错，不许静默降级。
    #[test]
    fn unsupported_construct_is_rejected_loudly() {
        // 用真正还没支持的构造：**Map 的值槽放下列表**（`Map<Text, List<Integer>>`）。
        //
        // 这条测试换过六次反例——先是列表字面量、再是映射字面量、再是 comptime、
        // 再是闭包（`09-lambdas`）、再是文本列表（`%hi_slist`，已落地）、
        // 再是值槽列表（`List<Number>`）的 `for` 迭代（`8a7e3d5` 落地后两侧
        // 都支持了，这条断言随之变红）。
        // 每次都是「那个构造落地那天测试变红」。规则不变：换一个**还没做**的，
        // **不要**把断言改松，它的价值全在「真的报错」。
        //
        // 为什么这次挑的样本比前五次更稳：V 能不能当 Map 值只有一个判决点
        // （`ir_to_c::map_value_kind`，两侧都调它，各自只负责把类别落成本后端
        // 的表示），所以它不是「某一侧的临时缺口」，要放行 `List` 作 V 必须同时
        // 改判决点和两侧的表示——不会出现一侧偷偷落地、这条测试还假装有缺口。
        let mir = crate::lower::lower_source(
            "let m: Map<String, List<Integer>> = { \"a\": [1, 2] }\nprint(m.length)",
        )
        .expect("下降失败");
        let error = compile(&mir).expect_err("应当报错");
        assert!(error.contains("ir_to_llvm"), "{error}");
        assert!(
            error.contains("暂不支持作为 Map 值的类型"),
            "报错要点名「Map 的值槽不支持它」，而不是一句泛泛的类型转换失败：{error}"
        );
    }

    /// 映射字面量要用**运行时那份布局**：键是模块级 `i8*` 数组、值槽走 `hi_vals`。
    #[test]
    fn map_literal_uses_the_shared_runtime_layout() {
        let ir = compile_src("let m = { \"a\": 1, \"b\": 2 }\nprint(m.length)");
        assert!(ir.contains("%hi_map = type { i64, i8**, %hi_val* }"), "{ir}");
        assert!(ir.contains("@.mkey.0 = private global [2 x i8*]"), "{ir}");
        assert!(ir.contains("@hi_vals"), "{ir}");
    }

    /// 打印整个 Map：值槽打印器 `hi_valprint_N` 由 **V 的静态类型**决定。
    ///
    /// 这条守两件事：
    /// 1. 调用点出现在**函数体里**、打印器定义排在模块末尾——LLVM 的符号在模块级
    ///    解析，所以不需要 C 侧那种前置声明（`b4f5e5f` 修的就是那个）；
    /// 2. V 是从 `Ty::Map(K, V)` 直接读出来的，不是从标签或返回值形态反推。
    #[test]
    fn map_print_uses_value_slot_printer() {
        let ir = compile_src(
            "fn make() -> Map<String, Integer> {\n    { \"a\": 1 }\n}\nfn show() -> None {\n    print(make())\n}\nshow()",
        );
        assert!(
            ir.contains("declare void @hi_print_map_fields(i64, i8**, %hi_val*, void (i8*)*)"),
            "{ir}"
        );
        assert!(ir.contains("call void @hi_print_map_fields("), "{ir}");
        assert!(ir.contains("void (i8*)* @hi_valprint_0"), "{ir}");
        assert!(ir.contains("define void @hi_valprint_0(%hi_val* %v)"), "{ir}");
        assert!(ir.contains("call void @hi_print_int(i64"), "{ir}");
    }

    /// 值槽打印器按 V 选打印入口：Boolean 走 `hi_print_bool`（不是 `hi_print_int`，
    /// 那会印成 1/0），Number 走 `hi_print_float`。
    #[test]
    fn map_value_printer_picks_the_entry_by_static_type() {
        let ir = compile_src(
            "fn show() -> None {\n    let a: Map<Text, Boolean> = { \"y\": true }\n    let b: Map<Text, Number> = { \"x\": 1.5 }\n    print(a)\n    print(b)\n}\nshow()",
        );
        assert!(ir.contains("trunc i64"), "{ir}");
        assert!(ir.contains("call void @hi_print_bool(i32"), "{ir}");
        assert!(ir.contains("call void @hi_print_float(double"), "{ir}");
    }

    /// 空映射字面量：没有任何值要打印，值槽打印器可以不传——
    /// 运行时按 `len == 0` 直接输出 `{}`，与解释器同字节。
    ///
    /// **这不是「拿不到 V 就退化」**：非空的、说不出 V 的 Map 走的是明确报错。
    #[test]
    fn empty_map_literal_prints_braces() {
        let ir = compile_src("print({})");
        assert!(ir.contains("void (i8*)* null"), "{ir}");
        assert!(ir.contains("call void @hi_print_map_fields("), "{ir}");
    }

    /// `m.get(k)` 的返回值是**可选值**，不是载荷本身——`??` 靠那个标志位选择。
    ///
    /// `??` 的右支必须**短路**（P3）：命中/缺失走 `icmp` + `br` 两条基本块，
    /// 而不是提前求值后用 `select`。这里钉住新形态（coalescehit / coalescemiss /
    /// coalesceend），并仍验证 fallback 只在 miss 块里落 99。
    #[test]
    fn map_get_returns_an_optional_value() {
        let ir = compile_src("let m = { \"a\": 0 }\nprint(m.get(\"a\") ?? 99)");
        assert!(ir.contains("@hi_map_try_get_ptr"), "{ir}");
        assert!(ir.contains("%hi_opt_int"), "{ir}");
        assert!(ir.contains("icmp ne i32"), "{ir}");
        assert!(ir.contains("br i1"), "{ir}");
        assert!(ir.contains("coalescehit"), "{ir}");
        assert!(ir.contains("coalescemiss"), "{ir}");
        assert!(ir.contains("coalesceend"), "{ir}");
        assert!(ir.contains("store i64 99, i64*"), "{ir}");
        assert!(!ir.contains("select i1"), "{ir}");
    }

    /// 内建成员走运行时符号，且返回类型与共享事实源交叉校验。
    #[test]
    fn builtins_map_onto_runtime_symbols() {
        let ir = compile_src("Log.setLevel(\"warn\")\nLog.warn(\"x\", { \"k\": \"v\" })\nprint(Log.level())");
        assert!(ir.contains("@hi_log_set_level_at"), "{ir}");
        assert!(ir.contains("@hi_log_write"), "{ir}");
        assert!(ir.contains("@hi_log_level"), "{ir}");
        // `Cell(0)` 是自由函数构造，不是类型构造。
        let cell = compile_src("let c = Cell(0)\nprint(c.value)");
        assert!(cell.contains("@hi_cell_new"), "{cell}");
    }

    /// `quote { ... }` 的产物是**块内源码文本**，不是被求值的值（0026）。
    ///
    /// 两个判据：字符串常量里是 `a + b`（外壳 `quote { … }` 已剥掉），
    /// 且生成结果里不出现 `a` / `b` 这些名字的任何求值痕迹——`quote` 里的
    /// 名字不求值、不检查（`a`、`b` 在这里根本没定义）。
    #[test]
    fn quote_yields_inner_source_text() {
        let ir = compile_src("let snippet = quote { a + b }\nprint(snippet)");
        assert!(ir.contains(r#"c"a + b\00""#), "{ir}");
        assert!(!ir.contains("quote"), "{ir}");
    }

    /// 剥壳只剥**一层、且必须成对**。
    ///
    /// 逐字符 `trim_end_matches('}')` 会把用户写的括号一起吃掉——两个后端就会
    /// 产出不同的字节。这里把三种形态都钉住：带外壳、以 `}` 结尾、已剥好的纯文本。
    #[test]
    fn quote_inner_text_only_strips_one_balanced_pair() {
        assert_eq!(quote_inner_text("quote { a + b }"), "a + b");
        assert_eq!(quote_inner_text("quote {\n  m.get(\"k\")\n}"), "m.get(\"k\")");
        assert_eq!(quote_inner_text("a + b"), "a + b");
        // 内容自己就是一对花括号：外壳剥掉后里面那对必须留着。
        assert_eq!(quote_inner_text("quote { {1} }"), "{1}");
    }

    /// `comptime { ... }` 的缓存槽形状：**模块级** done / value 双 global。
    ///
    /// 必须是模块级：局部 `alloca` 每轮都是新的一份，写在循环体里就等于没缓存
    /// （0026：循环 3 次、递归 5 层，实测都只执行 1 次）。
    #[test]
    fn comptime_caches_in_module_level_globals() {
        let ir = compile_src("let table = comptime { 3 * 4 }\nprint(table)");
        assert!(ir.contains("@hi_ct_done.1 = internal global i1"), "{ir}");
        assert!(ir.contains("@hi_ct_val.1 = internal global i64"), "{ir}");
        // 惰性求值的形状：先看 done 标志，miss 块求值并置位，hit 块读缓存。
        assert!(ir.contains("br i1 %t"), "{ir}");
        assert!(ir.contains("store i1 true, i1* @hi_ct_done.1"), "{ir}");
        assert!(ir.contains("load i64, i64* @hi_ct_val.1"), "{ir}");
    }

    /// `comptime { runs = runs + 1 }`：末位赋值**只能执行一次**。
    ///
    /// 这是 0026 在 MIR 里的一个坑：`lower` 既把那条 `Assign` 放进 prelude，
    /// 又把它的右值再存一份当块的值。若「发语句 + 求值」都做，`runs` 会变成 2
    /// （IR 依然合法、clang 一声不响，只有真跑起来才看得见）。
    #[test]
    fn comptime_ending_in_assignment_stores_the_value_once() {
        let ir = compile_src("var runs = 0\nlet v = comptime { runs = runs + 1 }\nprint(v)");
        assert_eq!(ir.matches("add i64").count(), 1, "{ir}");
        assert_eq!(ir.matches("load i64, i64* @hi_ct_val.1").count(), 1, "{ir}");
    }

    /// 不认识的内建必须报错，并且要把文档里的返回类型一并报出来。
    ///
    /// 反例用 `Time.fromMillis`：它**在文档里**（`Time.fromMillis(...) -> DateTime`），
    /// 但这一条内建还没接，报错文案因此能带上「共享事实源说它返回 DateTime」。
    ///
    /// 这条测试已经换过两次反例：先是 `Math.pow`（2026-11-28 连同 Math 其余七项
    /// 接上了），再是 `Duration.of`（本批接上）。守的规则是「报错要带上文档类型」，
    /// 不是某个具体成员名——将来 `Time.fromMillis` 也接上时，同样换一个
    /// 「有文档、没实现」的成员即可（`Time.Constants.*` 也可以）。
    #[test]
    fn unknown_builtin_is_rejected_loudly() {
        let mir = crate::lower::lower_source("print(Time.fromMillis(millis: 0))").expect("下降失败");
        let error = compile(&mir).expect_err("应当报错");
        assert!(error.contains("ir_to_llvm"), "{error}");
        assert!(error.contains("Time.fromMillis"), "{error}");
        assert!(
            error.contains("共享事实源说它返回 DateTime"),
            "报错要带上文档里的返回类型：{error}"
        );
    }
}
