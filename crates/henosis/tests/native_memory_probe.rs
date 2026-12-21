//! `HENOSIS_MEM_PROBE` 计数探针的验收（ADR 0040 / issue #23 P2 首步）。
//!
//! 这组测试做三件事：
//!
//! 1. **默认构建不带探针**：`ir_to_c::compile` / `ir_to_llvm::compile` 的产物里
//!    不能出现 `hi_mem_probe_*`——C 产物同时是 WASM 的输入（`main.rs` 的
//!    `build_wasm` 会 strip 掉运行时前缀换 `wasm_runtime.c`），多一个未定义符号
//!    就是链接失败；
//! 2. **探针构建能数到数**：用真实 clang 编 `-DHENOSIS_MEM_PROBE` 的运行时，跑最小
//!    workload，从 stderr 读出**唯一**一行 `HENOSIS-MEM-PROBE ...`；
//! 3. **钉住当前基线**：C 与 LLVM 对同一 workload 的 `live` 等于各自钉死的数字；除**刻意
//!    标注的单边形状**（全文本字面量列表，见 `TEXT_LITERAL_LIST`——两种表示本来就不同）
//!    之外，还要求两条路线的 `live` 相等。
//!
//! ## 运行边界 arena 已经覆盖闭包环境、堆容器、原生临时文本、Header 条目与解析错误文本
//!
//! ADR 0040 P2 的五步真实修复：
//!
//! - **S1**：闭包捕获环境改由运行边界 arena 分配，`main` 末尾 / `atexit` 统一释放；
//! - **S2**：List / Cell / Map / record box 的载荷接进**同一个** arena
//!   （`hi_run_alloc` / `hi_run_calloc`），归还点同样是 `main` 末尾 / `atexit`；
//! - **S3**：`cbackend_native.c` 里正则与 Json 的**临时文本缓冲**——
//!   `findAll` 的结果数组与每段匹配串、`replace` 的结果串、Json 的
//!   display / stringify / serialize(indent) 文本与 `JsonString(s)` 载荷——改从
//!   同一个 arena 分配，并删掉那些「渲染完立刻 free」与出错时的 free
//!   （arena 块交给 libc `free` 是堆损坏）。
//! - **S4**（memory-s4）：Header 的**条目物化**——`with` / `set` 复制的 entries 指针
//!   数组、`getAll` 的结果数组、堆上的 `HeaderEntry` 记录与小写头名——改从同一个
//!   arena 分配。Header 没有句柄登记项，所以它的 live 基线是 **0**（不是 1）。
//! - **S5**（本批）：原生**句柄登记表**与它登记的句柄（Regex 句柄、Json 树 / 错误
//!   对象、Url / NetError 块、记录实例装箱）在 `main` 末尾由生成代码发一次
//!   `hi_native_release_all()` 归还；`atexit` 仍是兜底（覆盖裸 `return` / `exit(1)`）。
//!   释放时登记表本身也 `free`，并把指针 / 长度 / 容量清零，所以重复调用是空转、
//!   不会 double free。**句柄的分配入口一个没动**。归还判据看「入口是否被调用」
//!   而不是裸文本子串：字符串字面量里的同名文本不触发（见 P2 复核）。
//! - **S6**（memory-s6）：`Integer.parse` / `Number.parse` 的**失败载荷文本**
//!   （`hi_parse_error_text`）改从同一个 arena 分配。它与 S3 的临时文本同一形状：
//!   不 realloc、不 free，运行时不掌握别名数量，所以从 `hi_run_alloc` 分配、
//!   在运行边界归还。同文件的 `hi_parse_f64` 那份临时 `buffer` **不放进来**——它
//!   用完即 `free`，是自管生命周期的 libc 块，塞进 arena 再 free 就是堆损坏。
//! - **S6 范围**（memory-s6）：只换了这一组入口；`hi_str_split_fields` 的数组
//!   （构造中 `realloc`）、Fs / Process 自管的宽字符缓冲仍在原地，属后续批次。
//!
//! 于是**堆容器类** workload 与 **Header 条目物化** workload 的 `live` 基线都是 **0**：
//! 报告点在 `main` 体末尾、arena 释放**之后**，读到的是"退出前已经归还"的真实快照。
//!
//! **原生模块 workload 的基线现在也是 0**（S5）。S3 之前那 1 块来自
//! `hi_native_track` 的**句柄登记表**（第一次 `realloc(NULL, 8 × sizeof)`）：
//! 句柄表与它登记的 Regex / Json / Url 句柄原先只在 `atexit` 归还，而报告点
//! **故意**排在 `atexit` 之前，所以那一块一直留在 live 里。S5 让生成代码在
//! `main` 末尾（报告点之前）发一次 `hi_native_release_all()`：先逐个释放句柄，
//! 再把登记表本身 `free` 掉，报告点因此读到 0。`atexit` 仍是兜底——它覆盖裸
//! `return` / `exit(1)` 这类走不到 `main` 末尾的形状。
//!
//! S3 留下的**对照组**（只构造句柄、不渲染文本的 `regex-handle-only` /
//! `json-handle-only`，S5 起再加 `url-handle-only` / `mixed-handles`）同样变成 0：
//! 「临时文本缓冲不贡献 live 块」仍由「临时文本 workload 与对照组相等」钉住，
//! 而不是靠一个绝对值蒙对。
//!
//! **`live` 归零不是 leak-free 证明。** 它只说明这几个最小 workload 的堆块都在
//! 归还点上归还了。仍然漏的路径（`hi_str_split_fields` 的数组与切分段、
//! Fs / Process 自管的宽字符缓冲、`henosis-rt` 内部）不在本文件覆盖范围内；
//! arena / 句柄表也只在
//! 运行边界归还，**峰值内存不变**（循环里构造的每一块都活到程序结束）。
//! 公开文案不得据此宣称 leak-free。
//!
//! ## 为什么只断言 `live` 总数、不断言 malloc/calloc 拆分
//!
//! C 路线的运行时与生成代码在**同一翻译单元**，宏重定向自动覆盖生成器直接发出的
//! malloc；LLVM 路线走 `hi_record_box` / `hi_list_zeroed` 这类运行时 helper（calloc）。
//! 同一 workload 于是可能 C `malloc=N calloc=0`、LLVM `malloc=N-1 calloc=1`——**总数
//! 相同、拆分不同**。拆分只作诊断打印，不进断言。另有两处**表示不同导致总数也不同**
//! （全文本字面量列表、嵌套列表），见文件末尾「已知不对称」。
//!
//! ## 覆盖边界（与运行时里的注释同一口径）
//!
//! 只统计运行时 TU 的分配（C 路线含内嵌 native）；**不**混入 libc/stdio 内部与
//! henosis-rt（Rust）内部。S3 起 workload 会用 Regex / Json，因此这两条路线的
//! 链接命令要带上内嵌的 `henosis-rt`（判据与 `henosis build` 同源：
//! `rt::needs_native_module` / `rt::needs_native_lib`）；**当前构建没有内嵌静态库时
//! 这些用例跳过**，与「找不到 C 编译器」同一条口径。`Fs` / `Process` 仍不碰：它们的
//! 缓冲会 `realloc` / 自己 `free`，本来就不属于 arena。
//!
//! 也不数字节、不检测 double-free——v0 只回答「净未归还块数」。
//!
//! 没有 C 编译器时按 `native_parity.rs` 的老约定跳过（`have_compiler()`），
//! 所以三平台 CI 不需要额外改 workflow。

mod common;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn compiler_name() -> String {
    std::env::var("HENOSIS_CC").unwrap_or_else(|_| {
        if cfg!(windows) {
            "clang".to_string()
        } else {
            "cc".to_string()
        }
    })
}

fn have_compiler() -> bool {
    Command::new(compiler_name())
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn runtime_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cbackend_runtime.c")
}

/// 一条 `HENOSIS-MEM-PROBE ...` 报告的解析结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MemProbeReport {
    live: u64,
    allocs: u64,
    callocs: u64,
    reallocs: u64,
    frees: u64,
}

/// 从进程 stderr 里取出**唯一一条**报告。
///
/// 不存在、多于一条、字段缺失都直接失败：探针「静默没测到」比数字不对更危险——
/// 那会让这条测试永远绿，泄漏回归就没人看得见。
fn parse_report(lane: &str, stderr: &[u8]) -> MemProbeReport {
    let text = String::from_utf8_lossy(stderr);
    let reports: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("HENOSIS-MEM-PROBE "))
        .collect();
    assert_eq!(
        reports.len(),
        1,
        "{lane}: stderr 里应当恰有一条 HENOSIS-MEM-PROBE 报告，实际 {} 条：\n{text}",
        reports.len()
    );
    let body = reports[0].trim_start_matches("HENOSIS-MEM-PROBE ");
    let mut fields: HashMap<&str, u64> = HashMap::new();
    for part in body.split_whitespace() {
        let (key, value) = part
            .split_once('=')
            .unwrap_or_else(|| panic!("{lane}: 报告字段不是 key=value：{part:?}"));
        let parsed: u64 = value
            .parse()
            .unwrap_or_else(|_| panic!("{lane}: 报告字段 {key} 不是整数：{value:?}"));
        fields.insert(key, parsed);
    }
    let field = |key: &str| {
        *fields
            .get(key)
            .unwrap_or_else(|| panic!("{lane}: 报告缺少 {key} 字段：\n{text}"))
    };
    MemProbeReport {
        live: field("live"),
        allocs: field("allocs"),
        callocs: field("callocs"),
        reallocs: field("reallocs"),
        frees: field("frees"),
    }
}

/// 跑一个探针构建出来的可执行文件：退出码必须是 0，stderr 必须恰有一行报告。
fn run_probe_exe(lane: &str, exe: &Path) -> (String, MemProbeReport) {
    let output = Command::new(exe)
        .output()
        .unwrap_or_else(|error| panic!("{lane}: 跑不起来 {}: {error}", exe.display()));
    assert_eq!(
        output.status.code(),
        Some(0),
        "{lane}: 退出码不是 0\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report = parse_report(lane, &output.stderr);
    (String::from_utf8_lossy(&output.stdout).into_owned(), report)
}

/// 一次链接要追加的原生运行时库（`henosis-rt`）的状态。
///
/// `Regex` / `Json` 的语义在 Rust 侧的 `henosis-rt` 里，`hi_regex_*` / `hi_json_*`
/// 只是它的 C 适配层，所以这类 workload 必须链接内嵌的静态库。判据不另写一份：
/// 直接用 `henosis build` 用的那两个函数（[`henosis::rt::needs_native_module`] /
/// [`henosis::rt::needs_native_lib`]），否则「测试能跑、用户编不过」会漂开。
enum NativeLink {
    /// 程序没碰原生模块：不链接（与 `henosis build` 同一条判据）。
    NotNeeded,
    /// 需要，且拿到了内嵌库（临时目录在 `Drop` 时清理）。
    Ready(henosis::rt::NativeLib),
    /// 需要，但当前 henosis 构建没有内嵌 `henosis-rt`：跳过这条用例。
    Unavailable,
}

fn native_link(artifact: &str) -> NativeLink {
    if !(henosis::rt::needs_native_module(artifact) || henosis::rt::needs_native_lib(artifact)) {
        return NativeLink::NotNeeded;
    }
    match henosis::rt::link_support(&compiler_name()) {
        Ok(lib) => NativeLink::Ready(lib),
        Err(_) => NativeLink::Unavailable,
    }
}

/// C 产物的**用户代码段**：去掉开头那份运行时前缀（`cbackend_runtime.c`）后的部分。
///
/// 与 WASM 路线同一个刀法（`main.rs::build_wasm` 也是 `strip_prefix(runtime_prelude())`）。
/// 判「要不要链 `henosis-rt`」**必须**落在这一段上：运行时前缀里有一批 `rt_*` 的注释与
/// 声明（`cbackend_runtime.c:853` 的注释就写着 `rt_time_zone_text`），而
/// `needs_native_lib` 是纯子串判定——拿整份产物去判，**每一个** C 产物都“看起来”
/// 需要 henosis-rt；`link_support` 失败时用例静默 `return`，在没有内嵌静态库的机器上
/// 整个 C lane 会假绿（复核 P2）。
///
/// **时间前缀 / 原生前缀是条件内嵌的**（真用到才出现在产物里），它们留在用户代码段
/// 里是对的：出现在那里就说明程序真的调了 `rt_time_*` / `rt_regex_*`。
fn c_user_code(code: &str) -> &str {
    code.strip_prefix(henosis::runtime::runtime_prelude())
        .expect("C 产物没有以运行时前缀开头（`finish` 的第一段就是它）")
}

/// 这条 C 产物是否需要在链接时追加 `henosis-rt`。判据只看用户代码段，见 [`c_user_code`]。
fn c_needs_native_lib(code: &str) -> bool {
    let user = c_user_code(code);
    henosis::rt::needs_native_module(user) || henosis::rt::needs_native_lib(user)
}

/// C 路线：`compile_with_mem_probe` → 带 `-DHENOSIS_MEM_PROBE` 编译**同一个** TU。
///
/// 关键点：宏块就在运行时前缀里，所以生成代码（含内嵌 native）的每一处分配都会
/// 进计数器——不需要额外给生成代码注入口。也因此**不能**把 native 适配层拆成第二个
/// TU：那样它的分配会落在另一份计数器里，`live` 只会看见一半。
///
/// 返回 `None` = 环境不具备（没有内嵌 `henosis-rt`），调用方直接跳过。
fn run_c_lane(name: &str, mir: &henosis::ir::Mir) -> Option<(String, MemProbeReport)> {
    let dir = common::ScratchDir::new("native-mem-probe");
    let code = henosis::ir_to_c::compile_with_mem_probe(mir)
        .unwrap_or_else(|error| panic!("{name}: C 代码生成失败：{error}"));
    assert!(
        code.contains("hi_mem_probe_report();"),
        "{name}: C 产物里没有报告调用（compile_with_mem_probe 没生效？）"
    );
    // 只用**用户代码段**判（不是整份产物）：否则运行时前缀里的 `rt_*` 注释会让每条
    // 用例都被判成需要 henosis-rt，没有内嵌库时全部静默跳过。
    let native = match native_link(c_user_code(&code)) {
        NativeLink::NotNeeded => None,
        NativeLink::Ready(lib) => Some(lib),
        NativeLink::Unavailable => {
            eprintln!(
                "跳过 {name}：用户代码段用到 Regex / Json / Time，但当前构建没有内嵌 henosis-rt"
            );
            return None;
        }
    };
    let source = dir.join("probe.c");
    let exe = dir.join(format!("probe-c{}", std::env::consts::EXE_SUFFIX));
    fs::write(&source, &code).unwrap();
    let mut build = Command::new(compiler_name());
    build
        .arg("-O1")
        .arg("-DHENOSIS_MEM_PROBE")
        .arg("-o")
        .arg(&exe)
        .arg(&source)
        .arg("-lm");
    if let Some(native) = &native {
        build.args(&native.args);
    }
    let build = build.output().unwrap();
    assert!(
        build.status.success(),
        "{name}: C 编译失败\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    Some(run_probe_exe(&format!("{name}/C"), &exe))
}

/// LLVM 路线：IR 与**单独编译**的运行时对象链接；运行时必须带探针宏，
/// 否则 `hi_mem_probe_malloc` / `hi_mem_probe_report` 都是未定义符号。
///
/// **原生模块的 workload 把两份运行时拼成同一个 TU**（`cbackend_runtime.c` +
/// `cbackend_native.c`，正是 C 后端 `finish` 的拼法）：探针计数器是 TU 内的静态量，
/// 分成两个 TU 编译就会得到两份计数器，报告只看得见其中一份。链接时仍然只链**一份**
/// 运行时对象，外加 `henosis-rt`。
///
/// 返回 `None` = 环境不具备（没有内嵌 `henosis-rt`），调用方直接跳过。
fn run_llvm_lane(name: &str, mir: &henosis::ir::Mir) -> Option<(String, MemProbeReport)> {
    let dir = common::ScratchDir::new("native-mem-probe");
    let ir = henosis::ir_to_llvm::compile_with_mem_probe(mir)
        .unwrap_or_else(|error| panic!("{name}: LLVM 代码生成失败：{error}"));
    assert!(
        ir.contains("call void @hi_mem_probe_report()"),
        "{name}: IR 里没有报告调用（compile_with_mem_probe 没生效？）"
    );
    assert!(
        !ir.contains("call i8* @malloc("),
        "{name}: IR 里还有未走探针入口的裸 @malloc——那一块会被漏数"
    );
    // 有捕获闭包时，环境必须走运行边界 arena 的入口，且末尾要有释放调用：
    // 分配入口换了、释放没发，live 会永远留下环境块（本步要守的正是这一对）。
    if mir
        .closures
        .iter()
        .any(|closure| !closure.captured.is_empty())
    {
        assert!(
            ir.contains("call i8* @hi_run_alloc(i64 "),
            "{name}: 捕获环境没有走 @hi_run_alloc（运行边界 arena）入口"
        );
        assert!(
            ir.contains("call void @hi_run_arena_release()"),
            "{name}: 有捕获闭包却没有发 @hi_run_arena_release()——环境块会被漏数"
        );
    }
    // 原生适配层的符号在哪个 TU、静态库要不要链：判据与 `henosis build` 同源。
    // IR 里只有用户代码（运行时那份前缀不在 IR 文本里），所以这条判据天然是精确的；
    // C 路线必须先剥前缀，见 [`c_user_code`]。
    let uses_native = henosis::rt::needs_native_module(&ir);
    let native = match native_link(&ir) {
        NativeLink::NotNeeded => None,
        NativeLink::Ready(lib) => Some(lib),
        NativeLink::Unavailable => {
            eprintln!("跳过 {name}：当前构建没有内嵌 henosis-rt（原生运行库不可用）");
            return None;
        }
    };
    let ir_path = dir.join("probe.ll");
    let ir_obj = dir.join("probe.o");
    let runtime_obj = dir.join("runtime.o");
    let exe = dir.join(format!("probe-ll{}", std::env::consts::EXE_SUFFIX));
    fs::write(&ir_path, &ir).unwrap();
    let compile_ir = Command::new(compiler_name())
        .arg("-O1")
        .arg("-c")
        .arg(&ir_path)
        .arg("-o")
        .arg(&ir_obj)
        .output()
        .unwrap();
    assert!(
        compile_ir.status.success(),
        "{name}: clang 编译 IR 失败\n{}",
        String::from_utf8_lossy(&compile_ir.stderr)
    );
    let runtime_source = if uses_native {
        // 与 `ir_to_c::finish` 的拼接同源：先运行时、再 native 适配层。
        let combined = dir.join("runtime.c");
        let mut text = String::from(henosis::runtime::runtime_prelude());
        text.push('\n');
        text.push_str(henosis::runtime::native_runtime());
        fs::write(&combined, text).unwrap();
        combined
    } else {
        runtime_path()
    };
    let compile_runtime = Command::new(compiler_name())
        .arg("-O1")
        .arg("-DHENOSIS_MEM_PROBE")
        .arg("-c")
        .arg(&runtime_source)
        .arg("-o")
        .arg(&runtime_obj)
        .output()
        .unwrap();
    assert!(
        compile_runtime.status.success(),
        "{name}: 编译运行时失败\n{}",
        String::from_utf8_lossy(&compile_runtime.stderr)
    );
    let mut link = Command::new(compiler_name());
    link.arg("-O1")
        .arg("-o")
        .arg(&exe)
        .arg(&ir_obj)
        .arg(&runtime_obj)
        .arg("-lm");
    if let Some(native) = &native {
        link.args(&native.args);
    }
    let link = link.output().unwrap();
    assert!(
        link.status.success(),
        "{name}: 链接失败\n{}",
        String::from_utf8_lossy(&link.stderr)
    );
    Some(run_probe_exe(&format!("{name}/LLVM"), &exe))
}

/// 三路对拍 + 探针基线：解释器给 stdout 基准，C / LLVM 各给一条计数报告。
///
/// `expected_c_live` / `expected_llvm_live` 是**当前实现的待清零基线**（见文件头）。
/// 这里额外要求两条路线的 `live` 相等——它是「同一 workload 在两种后端上漏得一样多」
/// 的判据。**表示本来就不同**的形状走 [`probe_three_way_asymmetric`]。
fn probe_three_way(
    name: &str,
    src: &str,
    expected_stdout: &str,
    expected_c_live: u64,
    expected_llvm_live: u64,
) {
    probe_three_way_with(
        name,
        src,
        expected_stdout,
        expected_c_live,
        expected_llvm_live,
        true,
    )
}

/// 与 [`probe_three_way`] 相同，但**不要求**两条路线的 `live` 相等。
///
/// 用于「两个后端的容器表示不同、分配次数本来就不一样」的形状。单边数字仍各自钉死，
/// 所以「探针数不到某条路线」依然是红（例如把 LLVM 的分配入口改回 `@malloc`，那一路的
/// `live` 会掉到 0，断言立刻失败）。
fn probe_three_way_asymmetric(
    name: &str,
    src: &str,
    expected_stdout: &str,
    expected_c_live: u64,
    expected_llvm_live: u64,
) {
    probe_three_way_with(
        name,
        src,
        expected_stdout,
        expected_c_live,
        expected_llvm_live,
        false,
    )
}

fn probe_three_way_with(
    name: &str,
    src: &str,
    expected_stdout: &str,
    expected_c_live: u64,
    expected_llvm_live: u64,
    require_same_live: bool,
) {
    if !have_compiler() {
        eprintln!("跳过：找不到 C 编译器（可用 HENOSIS_CC 指定）");
        return;
    }
    let interpreter = henosis::eval::run(src)
        .unwrap_or_else(|error| panic!("{name}: 解释器失败 {}: {}", error.line, error.message));
    assert_eq!(
        interpreter, expected_stdout,
        "{name}: 解释器输出与源码手算不一致（本测试以它为基准）"
    );
    let mir = henosis::lower::lower_source(src)
        .unwrap_or_else(|error| panic!("{name}: 下降到 MIR 失败：{error}"));

    let Some((c_stdout, c_report)) = run_c_lane(name, &mir) else {
        return;
    };
    assert_eq!(
        c_stdout, expected_stdout,
        "{name}: C 产物输出与解释器不一致"
    );
    assert_eq!(
        c_report.live, expected_c_live,
        "{name}: C 的 live 基线变了（{} != {expected_c_live}）。拆分仅作诊断：{c_report:?}",
        c_report.live
    );

    let Some((llvm_stdout, llvm_report)) = run_llvm_lane(name, &mir) else {
        return;
    };
    assert_eq!(
        llvm_stdout, expected_stdout,
        "{name}: LLVM 产物输出与解释器不一致"
    );
    assert_eq!(
        llvm_report.live, expected_llvm_live,
        "{name}: LLVM 的 live 基线变了（{} != {expected_llvm_live}）。拆分仅作诊断：{llvm_report:?}",
        llvm_report.live
    );

    // 默认要求两条路线相等——这才是「同一个 workload 在两种后端上漏得一样多」的判据。
    // 表示不同的形状显式关掉它（见 `probe_three_way_asymmetric`）。
    if require_same_live {
        assert_eq!(
            c_report.live, llvm_report.live,
            "{name}: C 与 LLVM 的 live 不一致（C {c_report:?} / LLVM {llvm_report:?}）"
        );
    }
}

// ---- workload ----
//
// 每个 workload 只碰「闭包环境」与「动态列表 / Cell」几条路径：
// - 捕获闭包每构造一次就是一块 env（两条路线都走 `hi_run_alloc`），它在 `main` 末尾
//   被 arena 归还——所以环境块**不进** live 基线；
// - 元素不是常量的列表要走 hi_list_clone_fields（C）/ hi_list_zeroed（LLVM），
//   两者内部都改走 `hi_run_alloc` / `hi_run_calloc`，同样在 `main` 末尾归还。
// 标量与循环计数都在栈上，print 不新增我们的分配，所以基线全部是 0。

/// 8 次捕获闭包 + 1 个动态 int 列表 → live = 0：环境与列表都在报告前归还。
const CLOSURES_AND_LIST: &str = r#"fn make(n: Integer) -> Integer {
    let add = (x: Integer) => x + n
    add(0)
}

main() {
    var acc = 0
    for i in 0..8 {
        acc = acc + make(i)
    }
    let base = acc
    let xs = [base, base + 1, base + 2]
    print(xs[0] + xs[2])
}
"#;

/// 16 次捕获闭包 + 1 个动态列表 → 仍是 0：闭包数不再影响 live（环境块都已归还）。
const CLOSURES_16_AND_LIST: &str = r#"fn make(n: Integer) -> Integer {
    let add = (x: Integer) => x + n
    add(0)
}

main() {
    var acc = 0
    for i in 0..16 {
        acc = acc + make(i)
    }
    let base = acc
    let xs = [base, base + 1, base + 2]
    print(xs[0] + xs[2])
}
"#;

/// 只数闭包环境：16 次捕获闭包，没有列表 → live = 0（arena 在报告前已经把环境归还）。
const CLOSURES_ONLY: &str = r#"fn make(n: Integer) -> Integer {
    let add = (x: Integer) => x + n
    add(0)
}
main() {
    var acc = 0
    for i in 0..16 {
        acc = acc + make(i)
    }
    print(acc)
}
"#;

/// 只数动态列表：一个元素非常量的 int 列表 → live = 0（列表数组也是运行边界 arena 的一块）。
const LIST_ONLY: &str = r#"main() {
    let a = 3
    let xs = [a, a + 1, a + 2]
    print(xs[0] + xs[2])
}
"#;

#[test]
fn closures_and_dynamic_list_baseline_matches_both_backends() {
    probe_three_way("probe", CLOSURES_AND_LIST, "58\n", 0, 0);
}

#[test]
fn closure_count_no_longer_changes_the_live_count() {
    // 8 个与 16 个捕获闭包的 live 相同（都是 0）：环境块在报告前已由 arena 归还，
    // 所以这一行不会再随闭包数线性增长——这正是本步要钉死的回归。
    probe_three_way("probe16", CLOSURES_16_AND_LIST, "242\n", 0, 0);
}

#[test]
fn closures_only_baseline_is_zero_after_the_run_arena_release() {
    probe_three_way("closure-only", CLOSURES_ONLY, "120\n", 0, 0);
}

#[test]
fn list_only_baseline_attributes_the_list_helper() {
    probe_three_way("list-only", LIST_ONLY, "8\n", 0, 0);
}

/// 共享单元 `Cell`：一块 `hi_cell`，同样由运行边界 arena 归还 → live = 0。
const CELL_ONLY: &str = r#"main() {
    let counter = Cell(0)
    print(counter.advance(.after))
    counter.jump(10)
    print(counter.value)
}
"#;

#[test]
fn cell_baseline_matches_both_backends() {
    probe_three_way("cell-only", CELL_ONLY, "0\n10\n", 0, 0);
}

/// List / Cell 的分配也走运行边界 arena（不是探针专属）。
///
/// 这条不需要编译器：直接看**默认 `compile`** 的产物形状，所以三平台都会真的跑。
/// 它钉两件事：分配入口是 arena（不是裸 `malloc`），且 `main` 末尾有释放调用、
/// 排在 `return` 之前（不是死代码）。C 与 LLVM 同一判据。
#[test]
fn heap_containers_live_in_the_run_arena() {
    // 动态 int 列表：C 走 `hi_list_clone_fields`（内部 hi_run_alloc），
    // LLVM 走 `@hi_list_zeroed`（运行时 hi_run_calloc）。
    let mir = henosis::lower::lower_source(LIST_ONLY).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect("C 代码生成失败");
    let user = c
        .strip_prefix(henosis::runtime::runtime_prelude())
        .expect("C 产物没有以运行时前缀开头");
    assert!(
        user.contains("hi_list_clone_fields("),
        "动态列表没有走 hi_list_clone_fields：\n{user}"
    );
    let main_body = &user[user.find("int main(void) {").expect("没有 main")..];
    let release = main_body
        .find("hi_run_arena_release();")
        .expect("main 里没有发 hi_run_arena_release()——列表数组会漏");
    let ret = main_body.find("return 0;").expect("main 里没有 return 0;");
    assert!(
        release < ret,
        "hi_run_arena_release() 排在 return 之后（死代码）：\n{main_body}"
    );

    let ir = henosis::ir_to_llvm::compile(&mir).expect("LLVM 代码生成失败");
    assert!(
        ir.contains("call i64* @hi_list_zeroed(i64 "),
        "LLVM 的列表数组没有走 @hi_list_zeroed：\n{ir}"
    );
    let ir_main = &ir[ir.find("define i32 @main() {").expect("没有 @main")..];
    assert!(
        ir_main
            .find("call void @hi_run_arena_release()")
            .expect("LLVM main 里没有发 @hi_run_arena_release()")
            < ir_main
                .find("ret i32 0")
                .expect("LLVM main 里没有 ret i32 0"),
        "LLVM 的 @hi_run_arena_release() 排在 ret 之后（死代码）：\n{ir_main}"
    );

    // Cell：`hi_cell` 是运行时不透明结构，分配入口同样是 `hi_run_alloc`。
    let cell_mir = henosis::lower::lower_source(CELL_ONLY).expect("下降到 MIR 失败");
    let cell_c = henosis::ir_to_c::compile(&cell_mir).expect("C 代码生成失败");
    let cell_user = cell_c
        .strip_prefix(henosis::runtime::runtime_prelude())
        .expect("C 产物没有以运行时前缀开头");
    assert!(
        cell_user.contains("hi_cell_new("),
        "Cell 没有走 hi_cell_new：\n{cell_user}"
    );
    assert!(
        cell_user.contains("hi_run_arena_release();"),
        "Cell 程序没有发 hi_run_arena_release()：\n{cell_user}"
    );
    let cell_ir = henosis::ir_to_llvm::compile(&cell_mir).expect("LLVM 代码生成失败");
    assert!(
        cell_ir.contains("call %hi_cell* @hi_cell_new(i64 "),
        "LLVM 的 Cell 没有走 @hi_cell_new：\n{cell_ir}"
    );
    assert!(
        cell_ir.contains("call void @hi_run_arena_release()"),
        "LLVM 的 Cell 程序没有发 @hi_run_arena_release()：\n{cell_ir}"
    );
}
/// 运行边界 arena 的所有权（闭包环境 · S1）：默认构建也得走 arena，释放必须是活代码。
///
/// 这条不需要编译器，所有平台都会真的跑。它钉四件事：
/// 1. 默认 C / LLVM 产物用 `hi_run_alloc`，不再发裸 `malloc`（修复不是探针专属）；
/// 2. 默认产物的 `hi_run_arena_release()` 在 `main` 的 `return` **之前**（不是死代码）；
/// 3. 探针构建里释放排在报告**之前**（否则报告会把已归还的块又算成 live）；
/// 4. 不用堆容器的程序完全不出现 arena 符号（默认产物保持原样）。
#[test]
fn closure_environment_lives_in_the_run_arena() {
    let mir = henosis::lower::lower_source(CLOSURES_ONLY).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect("C 代码生成失败");
    let user_code = c
        .strip_prefix(henosis::runtime::runtime_prelude())
        .expect("C 产物没有以运行时前缀开头");
    assert!(
        user_code.contains("= hi_run_alloc(sizeof(hi_env_"),
        "捕获环境没有走 hi_run_alloc（运行边界 arena）：\n{user_code}"
    );
    let main_at = user_code.find("int main(void) {").expect("没有 main");
    let main_body = &user_code[main_at..];
    let release_at = main_body
        .find("hi_run_arena_release();")
        .expect("main 里没有发 hi_run_arena_release()——环境块会漏");
    let return_at = main_body.find("return 0;").expect("main 里没有 return 0;");
    assert!(
        release_at < return_at,
        "hi_run_arena_release() 排在 return 之后（死代码）：\n{main_body}"
    );

    let probe_c = henosis::ir_to_c::compile_with_mem_probe(&mir).expect("C 探针代码生成失败");
    let probe_user = probe_c
        .strip_prefix(henosis::runtime::runtime_prelude())
        .expect("C 探针产物没有以运行时前缀开头");
    let probe_main = &probe_user[probe_user.find("int main(void) {").expect("没有 main")..];
    let probe_release = probe_main
        .find("hi_run_arena_release();")
        .expect("探针 main 里没有发 arena 释放");
    let probe_report = probe_main
        .find("hi_mem_probe_report();")
        .expect("探针 main 里没有发报告");
    assert!(
        probe_release < probe_report,
        "探针构建里 arena 释放必须排在报告之前，否则 live 会把已归还的块又算进来"
    );

    let ir = henosis::ir_to_llvm::compile(&mir).expect("LLVM 代码生成失败");
    assert!(
        ir.contains("call i8* @hi_run_alloc(i64 "),
        "LLVM 的捕获环境没有走 @hi_run_alloc：\n{ir}"
    );
    let ir_main_at = ir.find("define i32 @main() {").expect("没有 @main");
    let ir_main = &ir[ir_main_at..];
    let ir_release = ir_main
        .find("call void @hi_run_arena_release()")
        .expect("LLVM main 里没有发 @hi_run_arena_release()");
    let ir_ret = ir_main
        .find("ret i32 0")
        .expect("LLVM main 里没有 ret i32 0");
    assert!(
        ir_release < ir_ret,
        "LLVM 的 @hi_run_arena_release() 排在 ret 之后（死代码）：\n{ir_main}"
    );
    let probe_ir = henosis::ir_to_llvm::compile_with_mem_probe(&mir).expect("LLVM 探针生成失败");
    assert!(
        probe_ir
            .find("call void @hi_run_arena_release()")
            .expect("LLVM 探针 main 里没有 arena 释放")
            < probe_ir
                .find("call void @hi_mem_probe_report()")
                .expect("LLVM 探针 main 里没有报告"),
        "LLVM 探针构建里 arena 释放必须排在报告之前"
    );

    // 不带捕获的程序：默认产物里一个 arena 符号都不该有（与改动前同形）。
    let plain = "main() {\n    print(1)\n}\n";
    let plain_mir = henosis::lower::lower_source(plain).expect("下降到 MIR 失败");
    let plain_c = henosis::ir_to_c::compile(&plain_mir).expect("C 代码生成失败");
    let plain_user = plain_c
        .strip_prefix(henosis::runtime::runtime_prelude())
        .expect("C 产物没有以运行时前缀开头");
    assert!(
        !plain_user.contains("hi_run_alloc(") && !plain_user.contains("hi_run_arena_release"),
        "不用堆容器的程序不该出现 arena 符号：\n{plain_user}"
    );
    let plain_ir = henosis::ir_to_llvm::compile(&plain_mir).expect("LLVM 代码生成失败");
    assert!(
        !plain_ir.contains("@hi_run_alloc(") && !plain_ir.contains("@hi_run_arena_release"),
        "不用堆容器的程序不该出现 arena 符号：\n{plain_ir}"
    );
}

/// 插入点已终止时**不发** arena 释放与探针报告，且运行时必须登记 `atexit` 兜底。
///
/// 覆盖两种「终止符之后不能有指令」的形状：
/// - `main() { …; return }`：裸 `return`（void 入口）；
/// - `fn main() -> Integer { … }`：块尾 `return` 就是退出码。
///
/// 这两种形状的堆块只能靠运行时的 `atexit` 归还，所以这里同时钉住它确实登记了——
/// 只钉「不发 release」的话，把 `atexit` 删掉仍然全绿。
#[test]
fn arena_release_is_skipped_at_terminated_entry_points() {
    let bare_return = "fn make(n: Integer) -> Integer {\n    let add = (x: Integer) => x + n\n    add(0)\n}\nmain() {\n    print(make(1))\n    return\n}\n";
    let value_return = "fn make(n: Integer) -> Integer {\n    let add = (x: Integer) => x + n\n    add(0)\n}\nfn main() -> Integer {\n    make(2)\n}\n";
    for (name, src, expected_stdout) in [
        ("bare-return", bare_return, "1\n"),
        ("value-return", value_return, ""),
    ] {
        let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
        assert_eq!(
            henosis::eval::run(src).expect("解释器失败"),
            expected_stdout,
            "{name}: workload 的解释器输出与手算不一致"
        );

        // 环境照旧从 arena 分配：只是「归还点」交给 atexit，不是不分配。
        let c = henosis::ir_to_c::compile(&mir).expect("C 代码生成失败");
        let user_code = c
            .strip_prefix(henosis::runtime::runtime_prelude())
            .expect("C 产物没有以运行时前缀开头");
        assert!(
            user_code.contains("= hi_run_alloc(sizeof(hi_env_"),
            "{name}: 捕获环境没有走 hi_run_alloc：\n{user_code}"
        );
        assert!(
            !user_code.contains("hi_run_arena_release();"),
            "{name}: 插入点已终止，仍发了 hi_run_arena_release()（不可达语句）：\n{user_code}"
        );

        // 探针报告同一条判据：不发（发了也不可达，报告缺失会让套件直接红）。
        let probe_c = henosis::ir_to_c::compile_with_mem_probe(&mir).expect("C 探针代码生成失败");
        let probe_user = probe_c
            .strip_prefix(henosis::runtime::runtime_prelude())
            .expect("C 探针产物没有以运行时前缀开头");
        assert!(
            !probe_user.contains("hi_mem_probe_report();"),
            "{name}: 插入点已终止，仍发了探针报告（不可达）：\n{probe_user}"
        );

        // LLVM：终止符之后不许再有指令。
        //
        // 报告必须用**探针构建**的 IR 断言：默认 `compile()` 本来就不发
        // `@hi_mem_probe_report()`，拿它断言「不存在」会恒真，什么都守不住。
        let ir = henosis::ir_to_llvm::compile(&mir).expect("LLVM 代码生成失败");
        assert!(
            ir.contains("call i8* @hi_run_alloc(i64 "),
            "{name}: LLVM 的捕获环境没有走 @hi_run_alloc：\n{ir}"
        );
        assert!(
            !ir.contains("call void @hi_run_arena_release()"),
            "{name}: 终止符之后又发了 @hi_run_arena_release()：\n{ir}"
        );
        let probe_ir =
            henosis::ir_to_llvm::compile_with_mem_probe(&mir).expect("LLVM 探针代码生成失败");
        assert!(
            !probe_ir.contains("call void @hi_mem_probe_report()"),
            "{name}: 终止符之后又发了 @hi_mem_probe_report()：\n{probe_ir}"
        );
    }

    // 兜底不是可选项：上面两种形状一旦不发 release，运行时就必须有 atexit。
    assert!(
        henosis::runtime::runtime_prelude().contains("atexit(hi_run_arena_release)"),
        "运行时的 arena 没有登记 atexit：插入点已终止的形状就真的漏了"
    );
}

/// 默认构建**不许**发探针报告。这条不需要编译器，所有平台都会真的跑。
///
/// 判据要落在**用户代码段**上，不能拿整份 C 去 `contains`：运行时前缀里本来就
/// 有 `#ifdef HENOSIS_MEM_PROBE` 那一整块（普通构建被预处理掉，但它仍是源码
/// 文本的一部分）。WASM 路线做的正是「丢掉前缀、留下用户代码」，所以这里用
/// 同一条切分来断言：切出来的用户代码里一个 `hi_mem_probe` 都不能有。
#[test]
fn default_builds_do_not_emit_the_probe() {
    let src = "main() {\n    print(1)\n}\n";
    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect("C 代码生成失败");
    let user_code = c
        .strip_prefix(henosis::runtime::runtime_prelude())
        .expect("C 产物没有以运行时前缀开头（WASM 路线会直接失败）");
    assert!(
        !user_code.contains("hi_mem_probe"),
        "默认 C 产物的用户代码里出现了探针调用——WASM 会链接缺符号"
    );
    assert!(
        c.contains("#ifdef HENOSIS_MEM_PROBE"),
        "运行时前缀里没有探针块：探针构建就算定义了宏也数不到数"
    );
    let ir = henosis::ir_to_llvm::compile(&mir).expect("LLVM 代码生成失败");
    assert!(
        !ir.contains("hi_mem_probe"),
        "默认 IR 里出现了探针符号——普通构建会多一个外部依赖"
    );
}

/// 用户字符串字面量里出现占位注释文本时，**不许**被当成占位行删掉。
///
/// `resolve_run_arena_release` 只认「整行就是占位」（`line.trim() == MARKER`），与 LLVM
/// 侧同一判据。C 侧曾用 `contains`：`print("/*HI_RUN_ARENA_RELEASE*/x")` 会先命中那条
/// print 行；这条程序没有堆分配、`needed` 为假，于是**整条 print 被删掉**（静默改变输出）。
#[test]
fn run_arena_marker_inside_a_string_literal_is_not_treated_as_the_placeholder() {
    let src = "main() {\n    print(\"/*HI_RUN_ARENA_RELEASE*/x\")\n}\n";
    assert_eq!(
        henosis::eval::run(src).expect("解释器失败"),
        "/*HI_RUN_ARENA_RELEASE*/x\n"
    );
    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect("C 代码生成失败");
    let user_code = c
        .strip_prefix(henosis::runtime::runtime_prelude())
        .expect("C 产物没有以运行时前缀开头");
    assert!(
        user_code.contains("\"/*HI_RUN_ARENA_RELEASE*/x\""),
        "用户字符串字面量所在语句被当成占位行删掉了：\n{user_code}"
    );
    assert!(
        !user_code
            .lines()
            .any(|line| line.trim() == "/*HI_RUN_ARENA_RELEASE*/"),
        "程序不用堆容器，占位行却没有清掉：\n{user_code}"
    );
    assert!(
        !user_code.contains("hi_run_arena_release();"),
        "没有堆分配的程序不该发释放调用：\n{user_code}"
    );
}

// ---- 另外几个「已换分配入口」的形状 ----
//
// LLVM 侧的分配入口共 4 处，**全部**走运行边界 arena：闭包环境与三处列表数组
// （记录 / Map·Json·嵌套 / 文本）都落成 `@hi_run_alloc`（后三处经 `call_alloc`）。
// 闭包环境由闭包那几条 workload 与 `closure_environment_lives_in_the_run_arena` 守着；
// 记录列表与 Map 列表见下面的 workload；文本列表见 `TEXT_LITERAL_LIST`。

/// 记录列表：元素装箱（`hi_record_box`）+ 数组分配 → 两边各分配 3 块，归还后 live = 0。
///
/// 覆盖 LLVM 的 `record_list` 分配点：漏换入口的话这里会少 1 块（数组）而不是漏 3 块，
/// 因为 `hi_record_box` 走的是运行时 helper、本来就会被宏计数；但**没归还**时 live 会
/// 留 3——现在两条路线都是 0。
const RECORD_LIST: &str = r#"record Point {
    n: Integer
}

main() {
    let xs = [Point(n: 1), Point(n: 2)]
    print(xs[1].n)
}
"#;

/// Map 列表：数组分配 + 每个 Map 一份键/值数组 → 两边各分配 5 块，归还后 live = 0。
///
/// 覆盖 LLVM 的 `map_list || json_list || nested_list` 分配点。
const MAP_LIST: &str = r#"main() {
    let ms = [{ "a": 1 }, { "a": 2 }]
    print(ms[1])
}
"#;

#[test]
fn record_list_baseline_matches_both_backends() {
    probe_three_way("record-list", RECORD_LIST, "2\n", 0, 0);
}

#[test]
fn map_list_baseline_matches_both_backends() {
    probe_three_way("map-list", MAP_LIST, "{a: 2}\n", 0, 0);
}

/// 全文本字面量列表：两个后端的**分配次数**不同（C 走 file-scope static 数组
/// `hi_sarr_N`，0 次；LLVM 走 `hi_run_alloc(n * 8)`，1 次），但 `live` 都是 0。
///
/// 它守的是第 4 个直接分配点：把 `call_alloc` 改回裸 `@malloc`，`run_llvm_lane` 的
/// 「IR 里不许有裸 `@malloc`」断言先红；再把 `hi_run_alloc` 换成别的入口，这条的
/// `live` 会从 0 变回正数。这里仍然只钉**单边的分配次数**，不要求两边相等：
/// C 恒不分配，等式断言会把守护变成恒真。
const TEXT_LITERAL_LIST: &str = r#"main() {
    let xs = ["a", "b"]
    print(xs[1])
}"#;

#[test]
fn text_literal_list_baseline_pins_the_fourth_alloc_site() {
    // C 不分配、LLVM 分配一块（都已归还），所以 live 两边都是 0：
    // 仍用「不要求相等」的入口，是为了在表示再分叉时不会因为 live 恰好相同而误判。
    probe_three_way_asymmetric("text-literal-list", TEXT_LITERAL_LIST, "b\n", 0, 0);
}

// ## 已知不对称（实测，**故意不**进等式表）
//
// 下面这种形状在 C / LLVM 上的**分配次数**不同（表示不同）：
//
// | 形状 | C 分配 | LLVM 分配 | 差异来源 |
// |---|---|---|---|
// | `let xs = [[1, 2], [3]]`（嵌套列表） | 3 | 5 | LLVM 的内层列表多两份分配 |
//
// `live` 现在两边都是 0（都归 arena），所以**数字本身不再有回归价值**：分配次数的差异
// 会随容器表示改动而变，钉它只会红得没有意义。全文本字面量列表则钉了单边（见上）。

// ---- S3：原生适配层（Regex / Json）的临时文本缓冲 ----
//
// 这一组的形状统一：**先问长度、再分配、返回一个可自由复制的 `const char *` 或数组**。
// 调用方（打印器 / 插值 / `Result` 载荷 / 列表元素）不掌握别名数量，所以处理方式与
// List / Cell 的载荷完全一样：从 `hi_run_alloc` 分配、在运行边界归还、**没有 free**。
//
//
// ## 基线为什么是 0（S5 之前是 1）
//
// 任何用到 Regex / Json / Url 的程序，第一次 `hi_native_track` 都会分配**句柄登记表**
// （`realloc(NULL, 8 × sizeof(hi_native_handle))`）。S5 之前那张表与它登记的句柄只在
// `atexit` 归还（`hi_native_release_all`），而报告点**故意**排在 `atexit` 之前——所以
// 「退出前还剩 1 块」是当时**未修的 native 句柄组**的真实快照，不是探针漏数。
//
// S5 起生成代码在 `main` 末尾（报告点之前）发 `hi_native_release_all()`：句柄逐个释放、
// 登记表本身也 `free`，所以这组基线是 0。每组仍配一条**只构造句柄、不渲染文本**的
// 对照组：只有当「临时文本 workload」与「对照组」的 live *相等*，才说明临时文本缓冲
// 一块都不剩。只钉绝对值的写法会退化成「碰巧相等」——把一处渲染改成不进 arena，
// 两条仍会一起变。

/// 对照组：只编译正则并做一次匹配，**不产生任何临时文本缓冲**。
const REGEX_HANDLE_ONLY: &str = r#"switch Regex.compile("\\d+") {
    Ok(re) => print(re.isMatch("abc 123"))
    Err(e) => print("bad pattern: {e}")
}
"#;

/// 正则的临时文本：`findAll` 的**结果数组 + 每段匹配串**、`replace` 的**结果串**。
/// 一整组 5 块（数组 1 + 匹配串 3 + 替换结果 1），修前全部留在 live 里。
// 原文里有 `"#`（`re.replace(..., "#")`），所以这里用 `r##"…"##`：`r#"…"#` 会在那
// 一处提前收尾（实测报 `expected ;`）。
const REGEX_TEXT: &str = r##"switch Regex.compile("\\d+") {
    Ok(re) => {
        print(re.findAll("a1 b22 c333"))
        print(re.replace("a1 b22", "#"))
    }
    Err(e) => print("bad pattern: {e}")
}
"##;

/// 对照组：只解析 JSON 并读 `length`，**不做任何渲染**（display / stringify 都会分配）。
const JSON_HANDLE_ONLY: &str = r#"let wire = "\{\"name\":\"ada\",\"age\":36}"
switch Json.parse(wire) {
    Ok(doc) => print(doc.length)
    Err(e) => print("bad json: {e}")
}
"#;

/// 对照组：只构造 `Url` 句柄并读一个字段，**不做任何文本渲染**。
/// `Url` 的块是 `hi_url_take` 里一次 `malloc` + `hi_native_track(block, 2)`，
/// 所以它是「kind 2 句柄」的独立代表（与 Regex 的 kind 0、Json 的 kind 1 分开）。
const URL_HANDLE_ONLY: &str = r#"switch Url.parse("http://example.com/a?x=1") {
    Ok(u) => print(u.path)
    Err(e) => print(e)
}
"#;

/// 三种句柄 + arena 临时文本混在一起：Regex `findAll`（arena 文本）、Json 句柄
/// （kind 1）、Url 句柄（kind 2）。两个归还点（arena / 句柄表）都必须按顺序跑完，
/// 报告点读到的 live 才是 0。
const MIXED_HANDLES: &str = r#"switch Regex.compile("\\d+") {
    Ok(re) => print(re.findAll("a1 b22 c333"))
    Err(e) => print("bad")
}
let wire = "\{\"name\":\"ada\"}"
switch Json.parse(wire) {
    Ok(doc) => print(doc.length)
    Err(e) => print("bad")
}
switch Url.parse("http://example.com/a?x=1") {
    Ok(u) => print(u.path)
    Err(e) => print("bad")
}
"#;

/// 对照组：只构造 `NetError` 字面量并读一个字段。`NetError(...)` 走
/// `hi_net_error_construct`（`hi_native_track(error, 2)`），是句柄表的一等入口；
/// 它曾经不在 `NATIVE_HANDLE_MARKERS` 里，于是 live 停在 2（表 + 块），
/// main 末尾也不发归还（复核 P1）。
const NET_ERROR_HANDLE_ONLY: &str = r#"let e = NetError(kind: .dns, url: "u", status: 3, detail: "d")
print(e.kind)
"#;

/// Json 的临时文本：`stringify`（紧凑）、`serialize(indent)`、`print(Json 值)` 的
/// display 文本。**C 与 LLVM 的分配块数不同**（C 侧这批调用被发射成三份、逐份求值，
/// LLVM 只算一次），所以只钉「live 与对照组相同」，不钉分配次数。
const JSON_TEXT: &str = r#"let wire = "\{\"name\":\"ada\",\"age\":36}"
switch Json.parse(wire) {
    Ok(doc) => {
        print(Json.stringify(doc))
        print(Json.serialize(doc, 2))
        print(doc)
        print("len={doc.length}")
    }
    Err(e) => print("bad json: {e}")
}
"#;

#[test]
fn regex_temp_text_baseline_matches_both_backends() {
    probe_three_way("regex-text", REGEX_TEXT, "[1, 22, 333]\na# b#\n", 0, 0);
}

#[test]
fn json_temp_text_baseline_matches_both_backends() {
    probe_three_way(
        "json-text",
        JSON_TEXT,
        concat!(
            "Ok({\"name\":\"ada\",\"age\":36})\n",
            "Ok({\n  \"name\": \"ada\",\n  \"age\": 36\n})\n",
            "{name: ada, age: 36}\n",
            "len=2\n",
        ),
        0,
        0,
    );
}

/// 对照组：**只构造句柄**的 workload，live 现在是 0（句柄表与句柄都在 `main` 末尾归还）。
///
/// 这三条与上面的临时文本 workload 配对，用来证明「临时文本缓冲不贡献 live 块」：
/// 把任意一处 `hi_run_alloc` 改回 `malloc`，临时文本 workload 的 live 会涨到对照组之上。
/// 反过来，把 `hi_native_release_all()` 从 `main` 末尾拿掉，这一组的 live 会回到 1。
#[test]
fn handle_only_baseline_is_zero_after_the_native_release() {
    probe_three_way("regex-handle-only", REGEX_HANDLE_ONLY, "true\n", 0, 0);
    probe_three_way("json-handle-only", JSON_HANDLE_ONLY, "2\n", 0, 0);
    probe_three_way("url-handle-only", URL_HANDLE_ONLY, "/a\n", 0, 0);
    probe_three_way("neterror-handle-only", NET_ERROR_HANDLE_ONLY, "dns\n", 0, 0);
}

/// 混合 workload：三种句柄 + arena 文本。live 0 说明两条归还点都跑完了；
/// 若只顾 arena、忘了句柄表，这里会是 1（Url 的 kind 2 块 + 表会留 2）。
#[test]
fn mixed_handle_workload_returns_every_handle_kind() {
    probe_three_way(
        "mixed-handles",
        MIXED_HANDLES,
        "[1, 22, 333]\n1\n/a\n",
        0,
        0,
    );
}

/// `signature` 处函数定义到**列 0 的收尾 `}`** 之间的源码文本（不含签名之前的注释）。
fn function_body<'a>(source: &'a str, signature: &str) -> &'a str {
    let start = source
        .find(signature)
        .unwrap_or_else(|| panic!("运行时里找不到 {signature}"));
    let rest = &source[start..];
    let end = rest
        .find("\n}\n")
        .unwrap_or_else(|| panic!("{signature} 之后没有函数收尾"))
        + 3;
    &rest[..end]
}

/// 分配入口钉在**运行时源码**上（不需要编译器，三平台都会跑）。
///
/// 这五个入口都是「先问长度、再分配」的临时文本缓冲。它们必须：
/// 1. 从运行边界 arena 分配（`hi_run_alloc`）；
/// 2. 不再出现裸 `malloc`；
/// 3. 不再出现 `free` —— arena 块交给 libc `free` 是**堆损坏**（块头被当成用户数据），
///    不是「多释放一次」，所以这条断言比 live 数字更早挡住回退。
#[test]
fn native_temp_text_allocators_are_the_run_arena() {
    let source = henosis::runtime::native_runtime();
    for signature in [
        "void hi_regex_find_all_ptr(",
        "const char *hi_regex_replace_text(",
        "static char *hi_json_to_text(",
        "static char *hi_json_to_text_indent(",
        "const char *hi_json_str_text(",
    ] {
        let body = function_body(source, signature);
        assert!(
            body.contains("hi_run_alloc("),
            "{signature} 的缓冲没有走运行边界 arena：\n{body}"
        );
        assert!(
            !body.contains("malloc("),
            "{signature} 里还有裸 malloc：\n{body}"
        );
        assert!(
            !body.contains("free("),
            "{signature} 里还有 free——arena 块交给 libc free 是堆损坏：\n{body}"
        );
    }
}

/// 默认产物：临时文本缓冲让「用到 Regex / Json」的程序也带上 arena 生命周期。
///
/// 这条不需要编译器。它守的是 `RUN_ARENA_MARKERS` 与 native 入口的**对应关系**：
/// 新增一个进 arena 的适配层入口、却忘了把符号加进判据时，`main` 末尾不会发释放，
/// 归还点退回 `atexit`——探针会把那几块算成 live（对有编译器的机器是红），
/// 而这条在所有平台上都先红。
#[test]
fn native_temp_text_lives_in_the_run_arena() {
    for (name, src) in [("regex-text", REGEX_TEXT), ("json-text", JSON_TEXT)] {
        let mir = henosis::lower::lower_source(src)
            .unwrap_or_else(|error| panic!("{name}: 下降到 MIR 失败：{error}"));
        let c = henosis::ir_to_c::compile(&mir)
            .unwrap_or_else(|error| panic!("{name}: C 代码生成失败：{error}"));
        let user = c
            .strip_prefix(henosis::runtime::runtime_prelude())
            .unwrap_or_else(|| panic!("{name}: C 产物没有以运行时前缀开头"));
        let main_body = &user[user
            .find("int main(void) {")
            .unwrap_or_else(|| panic!("{name}: 没有 main"))..];
        let release = main_body
            .find("hi_run_arena_release();")
            .unwrap_or_else(|| {
                panic!(
                    "{name}: main 里没有发 hi_run_arena_release()——临时文本块会漏：\n{main_body}"
                )
            });
        let ret = main_body
            .find("return 0;")
            .unwrap_or_else(|| panic!("{name}: main 里没有 return 0;"));
        assert!(
            release < ret,
            "{name}: hi_run_arena_release() 排在 return 之后（死代码）：\n{main_body}"
        );

        let ir = henosis::ir_to_llvm::compile(&mir)
            .unwrap_or_else(|error| panic!("{name}: LLVM 代码生成失败：{error}"));
        let ir_main = &ir[ir
            .find("define i32 @main() {")
            .unwrap_or_else(|| panic!("{name}: 没有 @main"))..];
        let ir_release = ir_main
            .find("call void @hi_run_arena_release()")
            .unwrap_or_else(|| {
                panic!("{name}: LLVM main 里没有发 @hi_run_arena_release()：\n{ir_main}")
            });
        let ir_ret = ir_main
            .find("ret i32 0")
            .unwrap_or_else(|| panic!("{name}: LLVM main 里没有 ret i32 0"));
        assert!(
            ir_release < ir_ret,
            "{name}: @hi_run_arena_release() 排在 ret 之后（死代码）：\n{ir_main}"
        );
    }
}

// ---- S4：Header 的条目物化 ----
//
// `Header` 是不可变值：`with` / `set` 复制一份 entries 指针数组、追加 / 替换一条堆上的
// `HeaderEntry`；每条条目还带一份 ASCII 小写头名；`getAll` 再分配一份结果数组。
// 这些指针可以被赋值、返回、插进列表，运行时不掌握别名数量，所以与 S3 的临时文本
// 同一条口径：从 `hi_run_alloc` / `hi_run_calloc` 分配、没有 free、运行边界归还。
//
// Header **不**经过 `hi_native_track`（它不是原生句柄），所以本组没有 S3 那种「句柄表
// 1 块」的余量：修好后 live 是 0，不是 1。

/// Header-only：3 次 `with`（每次 1 份数组复制 + 1 条记录 + 1 份小写名）、1 次 `getAll`
/// （1 份结果数组）、1 次 `set`（1 份数组复制 + 1 条记录 + 1 份小写名），共 13 块。
/// 修前这 13 块全部留在 live 里（C / LLVM 都是 13）；修后为 0。
const HEADER_ONLY: &str = r#"main() {
    let h = Header().with("X-Mixed-Case", "1").with("Y", "2").with("x-MIXED-CASE", "3")
    print(h.get("x-mixed-case"))
    print(h.getAll("X-Mixed-Case"))
    let s = h.set("Y", "two")
    print(s)
    print(h)
}
"#;

#[test]
fn header_materialization_baseline_matches_both_backends() {
    probe_three_way(
        "header-only",
        HEADER_ONLY,
        concat!(
            "1\n",
            "[1, 3]\n",
            "Header { entries: [HeaderEntry { name: x-mixed-case, value: 1 }, HeaderEntry { name: y, value: two }, HeaderEntry { name: x-mixed-case, value: 3 }] }\n",
            "Header { entries: [HeaderEntry { name: x-mixed-case, value: 1 }, HeaderEntry { name: y, value: 2 }, HeaderEntry { name: x-mixed-case, value: 3 }] }\n",
        ),
        0,
        0,
    );
}

/// 四个物化入口钉在运行时源码上（不需要编译器，三平台都会跑）。
///
/// 与 S3 的结构断言同一目的：`live` 只能说明「这个 workload 没有留下块」，这条直接
/// 钉住**每个入口**都换了分配器、且没有 free（arena 块交给 libc free 是堆损坏，
/// 比漏分配更危险）。
#[test]
fn header_materialization_allocators_are_the_run_arena() {
    let source = henosis::runtime::native_runtime();
    for (signature, allocator) in [
        ("hi_slist hi_header_get_all(", "hi_run_alloc("),
        ("static void **hi_header_copy_items(", "hi_run_alloc("),
        ("static const char *hi_header_lower_name(", "hi_run_alloc("),
        ("static void *hi_header_make_entry(", "hi_run_calloc("),
    ] {
        let body = function_body(source, signature);
        assert!(
            body.contains(allocator),
            "{signature} 的物化缓冲没有走 `{allocator}`：\n{body}"
        );
        // 去掉 arena 入口本身再查裸 libc 分配：`hi_run_calloc(` 里含 `calloc(`。
        let bare = body
            .replace("hi_run_calloc(", "")
            .replace("hi_run_alloc(", "");
        assert!(
            !bare.contains("malloc(") && !bare.contains("calloc("),
            "{signature} 里还有裸 libc 分配：\n{body}"
        );
        assert!(
            !bare.contains("free("),
            "{signature} 里还有 free——arena 块交给 libc free 是堆损坏：\n{body}"
        );
    }
}

/// 默认产物：Header 物化让程序带上 arena 生命周期（不需要编译器）。
///
/// 守的是 `RUN_ARENA_MARKERS` 与 `hi_header_*` 的对应关系：新增入口却忘了加标记，
/// `main` 末尾就不会发释放，归还点退回 `atexit`——探针在**有编译器的机器**上会红，
/// 而这条在**所有平台**上先红。
#[test]
fn header_materialization_lives_in_the_run_arena() {
    let mir = henosis::lower::lower_source(HEADER_ONLY).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect("C 代码生成失败");
    let user = c
        .strip_prefix(henosis::runtime::runtime_prelude())
        .expect("C 产物没有以运行时前缀开头");
    assert!(
        user.contains("hi_header_with("),
        "Header 的 with 没有落到 hi_header_with：\n{user}"
    );
    let main_body = &user[user.find("int main(void) {").expect("没有 main")..];
    let release = main_body
        .find("hi_run_arena_release();")
        .expect("main 里没有发 hi_run_arena_release()——Header 物化块会漏");
    let ret = main_body.find("return 0;").expect("main 里没有 return 0;");
    assert!(
        release < ret,
        "hi_run_arena_release() 排在 return 之后（死代码）：\n{main_body}"
    );

    let ir = henosis::ir_to_llvm::compile(&mir).expect("LLVM 代码生成失败");
    assert!(
        ir.contains("call void @hi_header_with_ptr("),
        "LLVM 的 Header.with 没有落到 @hi_header_with_ptr：\n{ir}"
    );
    let ir_main = &ir[ir.find("define i32 @main() {").expect("没有 @main")..];
    assert!(
        ir_main
            .find("call void @hi_run_arena_release()")
            .expect("LLVM main 里没有发 @hi_run_arena_release()——Header 物化块会漏")
            < ir_main
                .find("ret i32 0")
                .expect("LLVM main 里没有 ret i32 0"),
        "LLVM 的 @hi_run_arena_release() 排在 ret 之后（死代码）：\n{ir_main}"
    );
}

/// 只读 `get` 不分配，因此**不该**触发 arena 释放（标记精确性）。
///
/// 若把标记写成宽前缀 `hi_header_`，这条会红：`get` 路径（`hi_header_get` / `_ptr`）
/// 只读条目、不分配。多一条空转释放虽然安全，但那会让「不用堆的产物逐字节不变」
/// 这条性质失真，也说明判据在扩大误报面。
#[test]
fn header_get_only_does_not_emit_the_release() {
    const SRC: &str = "main() {\n    print(Header().get(\"a\"))\n}\n";
    assert_eq!(
        henosis::eval::run(SRC).expect("解释器失败"),
        "null\n",
        "get 的解释器基准变了"
    );
    let mir = henosis::lower::lower_source(SRC).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect("C 代码生成失败");
    let user = c
        .strip_prefix(henosis::runtime::runtime_prelude())
        .expect("C 产物没有以运行时前缀开头");
    assert!(
        user.contains("hi_header_get("),
        "Header 的 get 没有落到 hi_header_get：\n{user}"
    );
    assert!(
        !user.contains("hi_run_arena_release();"),
        "只读 get 不该发 hi_run_arena_release()——标记误报了：\n{user}"
    );
    let ir = henosis::ir_to_llvm::compile(&mir).expect("LLVM 代码生成失败");
    assert!(
        ir.contains("call void @hi_header_get_ptr("),
        "LLVM 的 Header.get 没有落到 @hi_header_get_ptr：\n{ir}"
    );
    assert!(
        !ir.contains("@hi_run_arena_release"),
        "只读 get 不该发 @hi_run_arena_release——标记误报了：\n{ir}"
    );
}

/// 判「要不要链 `henosis-rt`」只看**用户代码段**（复核 P2 的回归）。
///
/// 背景：运行时前缀里有一句注释（`cbackend_runtime.c:853`）写着 `rt_time_zone_text`，
/// 而 `needs_native_lib` 是纯子串判定。这里曾经拿**整份 C 产物**去判，于是每个
/// workload 都被判成「需要 henosis-rt」；`link_support` 失败时用例静默 `return` ——
/// 在没有内嵌静态库的机器上，整条 C lane 会**假绿**（全绿，但一块都没测）。
#[test]
fn native_link_judgement_only_looks_at_the_user_code() {
    let plain_mir = henosis::lower::lower_source(LIST_ONLY).expect("下降到 MIR 失败");
    let plain = henosis::ir_to_c::compile_with_mem_probe(&plain_mir).expect("C 代码生成失败");
    assert!(
        henosis::rt::needs_native_lib(&plain),
        "前提变了：运行时前缀里已经不含 `rt_*` 文本——这条回归的前提消失（可以删）"
    );
    assert!(
        !c_needs_native_lib(&plain),
        "用户代码段不需要 henosis-rt，判据却把整份产物算成需要：没有内嵌静态库的机器上 \
         C lane 会静默跳过，测试假绿"
    );
    // 直接钉「根本不会去碰 link_support」：`NotNeeded` 在查库之前就返回，所以这条
    // 在任何机器上（含没有内嵌 henosis-rt 的机器）都是 `NotNeeded`，不会走到 skip。
    assert!(
        matches!(native_link(c_user_code(&plain)), NativeLink::NotNeeded),
        "纯标量 workload 应当判成 NotNeeded——判成 Unavailable 就是静默跳过"
    );

    // 真用到 Json 时必须仍然判成「需要」，否则就是漏链（undefined reference）。
    let json_mir = henosis::lower::lower_source(JSON_TEXT).expect("下降到 MIR 失败");
    let json = henosis::ir_to_c::compile_with_mem_probe(&json_mir).expect("C 代码生成失败");
    assert!(
        c_needs_native_lib(&json),
        "Json workload 没有被判成需要 henosis-rt——那是漏链"
    );
}

// ---- S5：原生句柄登记表的生命周期 ----
//
// `hi_native_track` 的登记项（Regex 句柄 / Json 树 / Url 块 / `hi_json_error` /
// 记录实例）**不是** arena 块：表会 `realloc` 增长，句柄要交给 `rt_*_free` / `free`。
// 所以它们有独立的归还点：`main` 末尾的 `hi_native_release_all()` + `atexit` 兜底。
// 这一组钉四件事：
//
// 1. 生成代码在 `main` 末尾、报告点之前发这条调用（C / LLVM 同源）；
// 2. 没构造过句柄的程序完全不长出这个符号（判据精度）；
// 3. `hi_native_release_all` 把登记表本身也归还，且重复调用是空转（幂等 / 不 double free）；
// 4. 句柄的**分配入口一个没动**（`hi_native_track` 仍是唯一登记点）。

const HANDLE_ONLY_WORKLOADS: [(&str, &str); 5] = [
    ("regex-handle-only", REGEX_HANDLE_ONLY),
    ("json-handle-only", JSON_HANDLE_ONLY),
    ("url-handle-only", URL_HANDLE_ONLY),
    ("neterror-handle-only", NET_ERROR_HANDLE_ONLY),
    ("mixed-handles", MIXED_HANDLES),
];

/// 默认产物 + 探针产物：两种后端都要在 `main` 末尾发句柄表归还，且排在报告之前。
#[test]
fn native_handle_release_is_emitted_before_the_probe_report() {
    for (name, src) in HANDLE_ONLY_WORKLOADS {
        let mir = henosis::lower::lower_source(src)
            .unwrap_or_else(|error| panic!("{name}: 下降到 MIR 失败：{error}"));

        let c = henosis::ir_to_c::compile(&mir)
            .unwrap_or_else(|error| panic!("{name}: C 代码生成失败：{error}"));
        let user = c
            .strip_prefix(henosis::runtime::runtime_prelude())
            .unwrap_or_else(|| panic!("{name}: C 产物没有以运行时前缀开头"));
        let main_body = &user[user
            .find("int main(void) {")
            .unwrap_or_else(|| panic!("{name}: 没有 main"))..];
        let release = main_body
            .find("hi_native_release_all();")
            .unwrap_or_else(|| {
                panic!("{name}: C main 里没有发 hi_native_release_all()——句柄表会漏：\n{main_body}")
            });
        let ret = main_body
            .find("return 0;")
            .unwrap_or_else(|| panic!("{name}: main 里没有 return 0;"));
        assert!(
            release < ret,
            "{name}: hi_native_release_all() 排在 return 之后（死代码）：\n{main_body}"
        );

        let probe_c = henosis::ir_to_c::compile_with_mem_probe(&mir)
            .unwrap_or_else(|error| panic!("{name}: C 探针代码生成失败：{error}"));
        let probe_user = probe_c
            .strip_prefix(henosis::runtime::runtime_prelude())
            .unwrap_or_else(|| panic!("{name}: C 探针产物没有以运行时前缀开头"));
        let probe_main = &probe_user[probe_user
            .find("int main(void) {")
            .unwrap_or_else(|| panic!("{name}: 没有 main"))..];
        let probe_release = probe_main
            .find("hi_native_release_all();")
            .unwrap_or_else(|| panic!("{name}: 探针 main 里没有发句柄表归还"));
        let probe_report = probe_main
            .find("hi_mem_probe_report();")
            .unwrap_or_else(|| panic!("{name}: 探针 main 里没有发报告"));
        assert!(
            probe_release < probe_report,
            "{name}: 句柄表归还必须排在探针报告之前，否则报告会把已归还的块又算进来"
        );

        let ir = henosis::ir_to_llvm::compile(&mir)
            .unwrap_or_else(|error| panic!("{name}: LLVM 代码生成失败：{error}"));
        assert!(
            ir.contains("declare void @hi_native_release_all()"),
            "{name}: LLVM 产物缺 @hi_native_release_all 的 declare：\n{ir}"
        );
        let ir_main = &ir[ir
            .find("define i32 @main() {")
            .unwrap_or_else(|| panic!("{name}: 没有 @main"))..];
        let ir_release = ir_main
            .find("call void @hi_native_release_all()")
            .unwrap_or_else(|| {
                panic!("{name}: LLVM main 里没有发 @hi_native_release_all：\n{ir_main}")
            });
        let ir_ret = ir_main
            .find("ret i32 0")
            .unwrap_or_else(|| panic!("{name}: 没有 ret i32 0"));
        assert!(
            ir_release < ir_ret,
            "{name}: @hi_native_release_all() 排在 ret 之后（死代码）：\n{ir_main}"
        );
    }
}

/// 判据精度：没构造过句柄的程序**不长出**这个符号。
///
/// `Header` 是反例：它有堆物化（entries / 条目 / 小写名），但**不**登记句柄表；
/// 它走的是 arena，所以不该出现 `hi_native_release_all`。纯标量程序同理。
#[test]
fn native_handle_release_is_not_emitted_without_handles() {
    for (name, src) in [
        ("header-only", HEADER_ONLY),
        ("plain", "main() {\n    print(1)\n}\n"),
    ] {
        let mir = henosis::lower::lower_source(src)
            .unwrap_or_else(|error| panic!("{name}: 下降到 MIR 失败：{error}"));
        let c = henosis::ir_to_c::compile(&mir)
            .unwrap_or_else(|error| panic!("{name}: C 代码生成失败：{error}"));
        let user = c
            .strip_prefix(henosis::runtime::runtime_prelude())
            .unwrap_or_else(|| panic!("{name}: C 产物没有以运行时前缀开头"));
        // 断言落在 **main 体**上，不是整段用户代码：`Header` 的程序会按需内嵌
        // `cbackend_native.c`（`used_native`），那份运行时里本来就有归还函数的定义。
        // 真正要钉的是「判据没有误发这条调用」，那只会出现在 main 里。
        let main_body = &user[user
            .find("int main(void) {")
            .unwrap_or_else(|| panic!("{name}: 没有 main"))..];
        assert!(
            !main_body.contains("hi_native_release_all();"),
            "{name}: 没构造句柄的程序出现了句柄表归还（判据误报）：\n{main_body}"
        );
        let ir = henosis::ir_to_llvm::compile(&mir)
            .unwrap_or_else(|error| panic!("{name}: LLVM 代码生成失败：{error}"));
        assert!(
            !ir.contains("hi_native_release_all"),
            "{name}: 没构造句柄的 IR 出现了句柄表归还（判据误报）：\n{ir}"
        );
    }
}

/// 占位行只认「整行就是标记」：字符串字面量里出现同一串文本时不会被误删。
#[test]
fn native_release_marker_inside_a_string_literal_is_not_treated_as_the_placeholder() {
    let src = "main() {\n    print(\"/*HI_NATIVE_RELEASE*/x\")\n}\n";
    assert_eq!(
        henosis::eval::run(src).expect("解释器失败"),
        "/*HI_NATIVE_RELEASE*/x\n"
    );
    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect("C 代码生成失败");
    let user = c
        .strip_prefix(henosis::runtime::runtime_prelude())
        .expect("C 产物没有以运行时前缀开头");
    assert!(
        user.contains("\"/*HI_NATIVE_RELEASE*/x\""),
        "用户字符串字面量所在语句被当成占位行删掉了：\n{user}"
    );
    assert!(
        !user
            .lines()
            .any(|line| line.trim() == "/*HI_NATIVE_RELEASE*/"),
        "没有句柄的程序，占位行却没有清掉：\n{user}"
    );
    assert!(
        !user.contains("hi_native_release_all();"),
        "没有句柄的程序不该发归还调用：\n{user}"
    );
}

/// 插入点已终止时**不发**句柄表归还：那条语句不可达，归还点退回 `atexit`。
///
/// 两种终止形状都要覆盖：`main() { …; return }`（裸 `return`）与
/// `fn main() -> Integer { … }`（块尾值即退出码）。运行时必须仍然登记 `atexit`
/// ——只钉「不发调用」的话，把 `atexit` 删掉仍然全绿。
#[test]
fn native_handle_release_is_skipped_at_terminated_entry_points() {
    let bare_return = "main() {\n    switch Json.parse(\"\\{\\\"a\\\":1}\") {\n        Ok(doc) => print(doc.length)\n        Err(e) => print(\"bad\")\n    }\n    return\n}\n";
    let value_return = "fn main() -> Integer {\n    switch Json.parse(\"\\{\\\"a\\\":1}\") {\n        Ok(doc) => print(doc.length)\n        Err(e) => print(\"bad\")\n    }\n    0\n}\n";
    for (name, src) in [("bare-return", bare_return), ("value-return", value_return)] {
        let mir = henosis::lower::lower_source(src)
            .unwrap_or_else(|error| panic!("{name}: 下降到 MIR 失败：{error}"));
        let c = henosis::ir_to_c::compile(&mir)
            .unwrap_or_else(|error| panic!("{name}: C 代码生成失败：{error}"));
        let user = c
            .strip_prefix(henosis::runtime::runtime_prelude())
            .unwrap_or_else(|| panic!("{name}: C 产物没有以运行时前缀开头"));
        let main_body = &user[user
            .find("int main(void) {")
            .unwrap_or_else(|| panic!("{name}: 没有 main"))..];
        assert!(
            !main_body.contains("hi_native_release_all();"),
            "{name}: 插入点已终止，仍发了句柄表归还（不可达语句）：\n{main_body}"
        );
        let ir = henosis::ir_to_llvm::compile(&mir)
            .unwrap_or_else(|error| panic!("{name}: LLVM 代码生成失败：{error}"));
        assert!(
            !ir.contains("hi_native_release_all"),
            "{name}: 终止符之后又发了 @hi_native_release_all：\n{ir}"
        );
    }
    // 兜底不是可选项：上面两种形状的句柄只能靠运行时的 atexit 归还。
    assert!(
        henosis::runtime::native_runtime().contains("atexit(hi_native_release_all)"),
        "运行时的句柄表没有登记 atexit：插入点已终止的形状就真的漏了"
    );
}

/// 运行时源码：归还函数必须（1）导出、（2）归还表本身、（3）仍挂 atexit，
/// 且**分配入口一个没动**。
#[test]
fn native_handle_release_all_frees_the_table_and_stays_idempotent() {
    let source = henosis::runtime::native_runtime();
    assert!(
        !source.contains("static void hi_native_release_all"),
        "hi_native_release_all 不能是 static：LLVM 路线单独编译 native TU，静态函数没有外部链接"
    );
    let body = function_body(source, "void hi_native_release_all(void) {");
    for needle in [
        "free(hi_native_handles)",
        "hi_native_handles = NULL",
        "hi_native_capacity = 0",
    ] {
        assert!(
            body.contains(needle),
            "hi_native_release_all 没有做到「表也归还 + 归零」：缺 {needle}\n{body}"
        );
    }
    assert!(
        source.contains("atexit(hi_native_release_all)"),
        "atexit 兜底被删了：裸 return / exit(1) 形状就真的漏了"
    );
    // 分配语义不变：登记点还是这几处，kind 不变。
    for (signature, expected) in [
        ("void hi_regex_compile_ptr(", "hi_native_track(out, 0)"),
        ("static hi_json *hi_json_take(", "hi_native_track(raw, 1)"),
        ("void *hi_result_record_box(", "hi_native_track(block, 2)"),
        ("void *hi_json_error_new(", "hi_native_track(block, 2)"),
        ("static hi_url *hi_url_take(", "hi_native_track(block, 2)"),
        ("hi_net_error_construct(", "hi_native_track(error, 2)"),
        ("int hi_json_field_string(", "hi_native_track(buffer, 2)"),
    ] {
        let body = function_body(source, signature);
        assert!(
            body.contains(expected),
            "{signature} 的登记点变了：缺 {expected}\n{body}"
        );
    }
}

/// `hi_native_release_all` 的行为级验证：登记两个 kind 2 块后连调两次，再报告。
///
/// 第一次调用归还两个块 + 登记表；第二次必须是空转（表已归零）——不幂等就是
/// `free` 同一个指针，进程会崩（退出码非 0），测试直接红。探针的数字同时说明
/// 表本身也归还了：live 归零、frees 覆盖两块 + 表。
#[test]
fn native_release_all_is_idempotent_under_the_mem_probe() {
    if !have_compiler() {
        eprintln!("跳过：找不到 C 编译器（可用 HENOSIS_CC 指定）");
        return;
    }
    let dir = common::ScratchDir::new("native-mem-probe");
    let source_path = dir.join("release-idempotent.c");
    let exe = dir.join(format!(
        "release-idempotent{}",
        std::env::consts::EXE_SUFFIX
    ));
    let mut source = String::from(henosis::runtime::runtime_prelude());
    source.push_str("\n");
    source.push_str(henosis::runtime::native_runtime());
    source.push_str(
        r#"
int main(void) {
    /* 两个 kind 2 的登记项：第一次 hi_native_track 顺带把登记表长出来（8 项）。 */
    void *first = hi_result_record_box(NULL, 16);
    void *second = hi_result_record_box(NULL, 16);
    (void)first;
    (void)second;
    /* main 末尾的归还点：句柄 + 表。 */
    hi_native_release_all();
    /* 幂等：第二次必须空转（表指针 / 长度 / 容量都已归零）。 */
    hi_native_release_all();
    hi_mem_probe_report();
    return 0;
}
"#,
    );
    fs::write(&source_path, &source).unwrap();
    // native 适配层整体都会进 TU，里面每个入口都引用 `rt_*`——即使本 harness 只用到
    // `hi_result_record_box`，链接器仍然需要 henosis-rt。没有内嵌静态库时跳过。
    let native = match henosis::rt::link_support(&compiler_name()) {
        Ok(lib) => lib,
        Err(_) => {
            eprintln!("跳过：当前构建没有内嵌 henosis-rt（原生运行时不可用）");
            return;
        }
    };
    let mut build = Command::new(compiler_name());
    build
        .arg("-O1")
        .arg("-DHENOSIS_MEM_PROBE")
        .arg("-o")
        .arg(&exe)
        .arg(&source_path)
        .arg("-lm")
        .args(&native.args);
    let build = build.output().unwrap();
    assert!(
        build.status.success(),
        "编译幂等性 harness 失败\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let (stdout, report) = run_probe_exe("release-idempotent", &exe);
    assert_eq!(stdout, "", "harness 不该有 stdout");
    assert_eq!(report.live, 0, "登记表或句柄没归还：{report:?}");
    assert_eq!(report.callocs, 2, "两个记录块都是 calloc：{report:?}");
    assert_eq!(
        report.reallocs, 1,
        "登记表应当只长一次（realloc(NULL, …)）：{report:?}"
    );
    assert_eq!(
        report.frees, 3,
        "应当恰好 free 两块 + 登记表（重复调用不得多 free）：{report:?}"
    );
}

/// P2 复核：标记文本只出现在**字符串字面量**里时，不许触发归还，也不许把 native
/// 运行时内嵌进纯标量产物——那会让原本可编的 WASM 变成拒绝。
///
/// 两条各覆盖一类：`hi_url_parse_` 还含类型名前缀（`hi_url`），`hi_result_record_box`
/// 不含。C 侧看产物形状（不需要编译器），LLVM 侧看 IR 里有没有调用。
#[test]
fn marker_text_in_a_string_literal_does_not_emit_the_release_or_embed_native() {
    for (name, src, expected) in [
        (
            "marker-literal-url",
            "main() {\n    print(\"hi_url_parse_\")\n}\n",
            "hi_url_parse_\n",
        ),
        (
            "marker-literal-box",
            "main() {\n    print(\"hi_result_record_box\")\n}\n",
            "hi_result_record_box\n",
        ),
    ] {
        assert_eq!(henosis::eval::run(src).expect("解释器失败"), expected);
        let mir = henosis::lower::lower_source(src)
            .unwrap_or_else(|error| panic!("{name}: 下降到 MIR 失败：{error}"));
        let c = henosis::ir_to_c::compile(&mir)
            .unwrap_or_else(|error| panic!("{name}: C 代码生成失败：{error}"));
        let user = c
            .strip_prefix(henosis::runtime::runtime_prelude())
            .unwrap_or_else(|| panic!("{name}: C 产物没有以运行时前缀开头"));
        assert!(
            !user.contains("hi_native_release_all();"),
            "{name}: 字面量误命中，发了归还调用：\n{user}"
        );
        assert!(
            !user.contains("void hi_native_release_all(void)"),
            "{name}: 纯标量产物内嵌了 native 运行时（WASM 会被误拒）：\n{user}"
        );
        let ir = henosis::ir_to_llvm::compile(&mir)
            .unwrap_or_else(|error| panic!("{name}: LLVM 代码生成失败：{error}"));
        assert!(
            !ir.contains("@hi_native_release_all"),
            "{name}: IR 字面量误命中，发了 @hi_native_release_all：\n{ir}"
        );
    }
}

/// 与上一条同一组输入，走真实三路：C / LLVM 仍要编得过、跑得出原文、live=0。
/// `hi_native_release_all` 不再被引用，但两个 lane 仍会按既有判据链上 henosis-rt
/// （标记文本本身命中 `needs_native_module`），所以这条也顺手覆盖了链接面。
#[test]
fn marker_text_in_a_string_literal_still_runs_three_way() {
    probe_three_way(
        "marker-literal-url",
        "main() {\n    print(\"hi_url_parse_\")\n}\n",
        "hi_url_parse_\n",
        0,
        0,
    );
    probe_three_way(
        "marker-literal-box",
        "main() {\n    print(\"hi_result_record_box\")\n}\n",
        "hi_result_record_box\n",
        0,
        0,
    );
}

// ---- S6：解析错误文本（`Integer.parse` / `Number.parse` 的 Err 载荷） ----
//
// `hi_parse_error_text` 是这两条 `parse` 失败载荷的**唯一**来源：前缀 + trim 后的原文
// 拼成一个新串，交给 `hi_result.error` / `hi_fresult.error`。它与 S3 的正则 / Json
// 临时文本同一形状：**不 realloc、也不 free**，运行时不掌握别名数量（打印、插值、
// 存进记录 / 列表都行），所以从 `hi_run_alloc` 分配、在运行边界归还（memory-s6）。
//
// 同文件的 `hi_parse_f64` 里那份临时 `buffer` **不同**：它在 `strtod` 之后立刻 `free`，
// 属于自己管理生命周期的 libc 块；把 arena 块交给 libc `free` 是堆损坏，所以它保持
// 原样，**不在**本组——下面的结构断言双向钉住这条边界。

/// 两条 `parse` 的失败路径 + 一条成功路径。
///
/// 修前每次失败各留 1 块（`hi_parse_error_text` 的 `malloc`），所以 C / LLVM 都是 2；
/// 修后都是 0。成功路径（`Integer.parse("42")`）本身不分配，它只让输出里同时出现
/// Ok 与 Err 两种载荷。
const PARSE_ERROR_TEXT: &str = r#"main() {
    switch Integer.parse("  nope ") {
        Ok(n) => print(n)
        Err(e) => print(e)
    }
    switch Number.parse("1x") {
        Ok(v) => print(v)
        Err(e) => print(e)
    }
    switch Integer.parse("42") {
        Ok(n) => print(n)
        Err(e) => print(e)
    }
}
"#;

#[test]
fn parse_error_text_baseline_matches_both_backends() {
    probe_three_way(
        "parse-error-text",
        PARSE_ERROR_TEXT,
        "无法解析整数: nope\n无法解析数值: 1x\n42\n",
        0,
        0,
    );
}

/// 分配入口钉在运行时源码上（不需要编译器，三平台都会跑）。
///
/// 与 S3 / S4 的结构断言同一目的：`live` 只说明这个 workload 没留下块，这条直接钉
/// 「入口换了、且没有 free」。`hi_run_alloc(` 里含 `alloc(`，所以先剥掉它再查裸 libc
/// 入口（与 S4 的写法同源）。反向同时钉住 `hi_parse_f64` 的临时 buffer **不**进
/// arena——那才是「arena 块交给 libc free」的堆损坏入口。
#[test]
fn parse_error_text_allocator_is_the_run_arena() {
    let source = henosis::runtime::runtime_prelude();
    let body = function_body(source, "static char *hi_parse_error_text(");
    assert!(
        body.contains("hi_run_alloc("),
        "hi_parse_error_text 的错误文本没有走运行边界 arena：\n{body}"
    );
    let bare = body.replace("hi_run_alloc(", "");
    assert!(
        !bare.contains("malloc("),
        "hi_parse_error_text 里还有裸 malloc：\n{body}"
    );
    assert!(
        !bare.contains("free("),
        "hi_parse_error_text 里还有 free——arena 块交给 libc free 是堆损坏：\n{body}"
    );
    // 反例：临时 buffer 是**自己 free** 的 libc 块，塞进 arena 就是堆损坏。
    let f64 = function_body(source, "static int hi_parse_f64(");
    assert!(
        !f64.contains("hi_run_alloc("),
        "hi_parse_f64 的临时 buffer 不该进 arena（它用完即 free）：\n{f64}"
    );
    assert!(
        f64.contains("free(buffer);"),
        "hi_parse_f64 的临时 buffer 不再 free 了——判据前提变了：\n{f64}"
    );
}

/// 默认产物：解析错误文本让程序带上 arena 生命周期（不需要编译器）。
///
/// 守的是 `RUN_ARENA_MARKERS` 与运行时入口的**对应关系**：换了分配入口却忘了加标记，
/// `main` 末尾就不会发释放，归还点退回 `atexit`——探针在**有编译器的机器**上会红，
/// 这条在**所有平台**上先红（与 S3 / S4 同一条防线）。
#[test]
fn parse_error_text_lives_in_the_run_arena() {
    let mir = henosis::lower::lower_source(PARSE_ERROR_TEXT).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect("C 代码生成失败");
    let user = c
        .strip_prefix(henosis::runtime::runtime_prelude())
        .expect("C 产物没有以运行时前缀开头");
    for needle in ["hi_parse_int_result(", "hi_parse_float_result("] {
        assert!(
            user.contains(needle),
            "C 产物里没有 {needle}（workload 的两个失败路径没被发射？）：\n{user}"
        );
    }
    let main_body = &user[user.find("int main(void) {").expect("没有 main")..];
    let release = main_body
        .find("hi_run_arena_release();")
        .expect("main 里没有发 hi_run_arena_release()——解析错误文本会漏");
    let ret = main_body.find("return 0;").expect("main 里没有 return 0;");
    assert!(
        release < ret,
        "hi_run_arena_release() 排在 return 之后（死代码）：\n{main_body}"
    );

    let ir = henosis::ir_to_llvm::compile(&mir).expect("LLVM 代码生成失败");
    for needle in ["@hi_parse_int_result_ptr(", "@hi_parse_float_result_ptr("] {
        assert!(
            ir.contains(needle),
            "IR 里没有 {needle}（workload 的两个失败路径没被发射？）：\n{ir}"
        );
    }
    let ir_main = &ir[ir.find("define i32 @main() {").expect("没有 @main")..];
    assert!(
        ir_main
            .find("call void @hi_run_arena_release()")
            .expect("LLVM main 里没有发 @hi_run_arena_release()——解析错误文本会漏")
            < ir_main
                .find("ret i32 0")
                .expect("LLVM main 里没有 ret i32 0"),
        "LLVM 的 @hi_run_arena_release() 排在 ret 之后（死代码）：\n{ir_main}"
    );
}

/// 标记精度：`tryParse` 只走 `hi_parse_*_opt`，**不分配**，所以不该发释放。
///
/// 若把标记放宽成 `hi_parse_` 前缀，这条会红——那是「多发一条空转释放」，虽然安全，
/// 但会让「不用堆的产物逐字节不变」这条性质失真（与 Header `get` 同一条精度要求）。
#[test]
fn parse_try_parse_only_does_not_emit_the_release() {
    const SRC: &str = "main() {\n    print(Integer.tryParse(\"7\"))\n}\n";
    assert_eq!(
        henosis::eval::run(SRC).expect("解释器失败"),
        "7\n",
        "tryParse 的解释器基准变了"
    );
    let mir = henosis::lower::lower_source(SRC).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect("C 代码生成失败");
    let user = c
        .strip_prefix(henosis::runtime::runtime_prelude())
        .expect("C 产物没有以运行时前缀开头");
    assert!(
        user.contains("hi_parse_int_opt("),
        "tryParse 没有落到 hi_parse_int_opt：\n{user}"
    );
    assert!(
        !user.contains("hi_run_arena_release();"),
        "只调 tryParse 不该发 hi_run_arena_release()——标记误报了：\n{user}"
    );
    let ir = henosis::ir_to_llvm::compile(&mir).expect("LLVM 代码生成失败");
    assert!(
        ir.contains("call void @hi_parse_int_opt_ptr("),
        "LLVM 的 tryParse 没有落到 @hi_parse_int_opt_ptr：\n{ir}"
    );
    assert!(
        !ir.contains("@hi_run_arena_release"),
        "只调 tryParse 不该发 @hi_run_arena_release——标记误报了：\n{ir}"
    );
}
