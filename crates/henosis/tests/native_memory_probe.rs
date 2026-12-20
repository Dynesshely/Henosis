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
//! ## 闭包环境已经是 0 / 1，剩下的正数来自**别的**未释放路径
//!
//! ADR 0040 P2 的第一个真实修复（运行边界 arena）落地后，**闭包捕获环境在程序
//! 正常结束前统一释放**：生成代码在 `main` 末尾发 `hi_env_arena_release()`，运行时
//! 另有 `atexit` 兜底；释放排在探针报告之前。所以「只构造闭包」的 workload 基线是
//! **0**，「闭包 + 一个动态列表」是 **1**——那 1 块是列表，不是环境。
//!
//! 剩下的正数是**其它**未释放路径（列表 / Cell / record box 还没有析构），不是漏测。
//! 本组测试的价值是把「漏多少」变成确定、可回归的数字：那些路径以后修好时把期望
//! 改成 0，并把 `live == 0` 写成显式验收。**绿色不代表整体 leak-free。**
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
//! henosis-rt（Rust）内部。workload 因此刻意不碰 Regex / Json / Fs 等原生模块，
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

/// C 路线：`compile_with_mem_probe` → 带 `-DHENOSIS_MEM_PROBE` 编译**同一个** TU。
///
/// 关键点：宏块就在运行时前缀里，所以生成代码（含内嵌 native）的每一处分配都会
/// 进计数器——不需要额外给生成代码注入口。
fn run_c_lane(name: &str, mir: &henosis::ir::Mir) -> (String, MemProbeReport) {
    let dir = common::ScratchDir::new("native-mem-probe");
    let code = henosis::ir_to_c::compile_with_mem_probe(mir)
        .unwrap_or_else(|error| panic!("{name}: C 代码生成失败：{error}"));
    assert!(
        code.contains("hi_mem_probe_report();"),
        "{name}: C 产物里没有报告调用（compile_with_mem_probe 没生效？）"
    );
    let source = dir.join("probe.c");
    let exe = dir.join(format!("probe-c{}", std::env::consts::EXE_SUFFIX));
    fs::write(&source, &code).unwrap();
    let build = Command::new(compiler_name())
        .arg("-O1")
        .arg("-DHENOSIS_MEM_PROBE")
        .arg("-o")
        .arg(&exe)
        .arg(&source)
        .arg("-lm")
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{name}: C 编译失败\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    run_probe_exe(&format!("{name}/C"), &exe)
}

/// LLVM 路线：IR 与**单独编译**的运行时对象链接；运行时必须带探针宏，
/// 否则 `hi_mem_probe_malloc` / `hi_mem_probe_report` 都是未定义符号。
fn run_llvm_lane(name: &str, mir: &henosis::ir::Mir) -> (String, MemProbeReport) {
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
            ir.contains("call i8* @hi_env_alloc(i64 "),
            "{name}: 捕获环境没有走 @hi_env_alloc（运行边界 arena）入口"
        );
        assert!(
            ir.contains("call void @hi_env_arena_release()"),
            "{name}: 有捕获闭包却没有发 @hi_env_arena_release()——环境块会被漏数"
        );
    }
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
    let compile_runtime = Command::new(compiler_name())
        .arg("-O1")
        .arg("-DHENOSIS_MEM_PROBE")
        .arg("-c")
        .arg(runtime_path())
        .arg("-o")
        .arg(&runtime_obj)
        .output()
        .unwrap();
    assert!(
        compile_runtime.status.success(),
        "{name}: 编译运行时失败\n{}",
        String::from_utf8_lossy(&compile_runtime.stderr)
    );
    let link = Command::new(compiler_name())
        .arg("-O1")
        .arg("-o")
        .arg(&exe)
        .arg(&ir_obj)
        .arg(&runtime_obj)
        .arg("-lm")
        .output()
        .unwrap();
    assert!(
        link.status.success(),
        "{name}: 链接失败\n{}",
        String::from_utf8_lossy(&link.stderr)
    );
    run_probe_exe(&format!("{name}/LLVM"), &exe)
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

    let (c_stdout, c_report) = run_c_lane(name, &mir);
    assert_eq!(c_stdout, expected_stdout, "{name}: C 产物输出与解释器不一致");
    assert_eq!(
        c_report.live, expected_c_live,
        "{name}: C 的 live 基线变了（{} != {expected_c_live}）。拆分仅作诊断：{c_report:?}",
        c_report.live
    );

    let (llvm_stdout, llvm_report) = run_llvm_lane(name, &mir);
    assert_eq!(llvm_stdout, expected_stdout, "{name}: LLVM 产物输出与解释器不一致");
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
// 每个 workload 只碰「闭包环境」与「动态列表」两条路径：
// - 捕获闭包每构造一次就是一块 env（两条路线都走 `hi_env_alloc`），它在 `main` 末尾
//   被 arena 归还——所以环境块**不进** live 基线；
// - 元素不是常量的列表要走 hi_list_clone_fields（C: malloc）/ hi_list_zeroed（LLVM: calloc）。
// 标量与循环计数都在栈上，print 不新增我们的分配，所以剩下的计数就是「列表数」。

/// 8 次捕获闭包 + 1 个动态 int 列表 → live = 1：环境块已由 arena 归还，只剩列表那 1 块。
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

/// 16 次捕获闭包 + 1 个动态列表 → 仍是 1：闭包数不再影响 live（环境块都已归还）。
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

/// 只数动态列表：一个元素非常量的 int 列表 → live = 1（归因列表，不含闭包）。
/// 这条的正数**不在本步范围内**：列表还没有析构，是 ADR 0040 P2 的后续项。
const LIST_ONLY: &str = r#"main() {
    let a = 3
    let xs = [a, a + 1, a + 2]
    print(xs[0] + xs[2])
}
"#;

#[test]
fn closures_and_dynamic_list_baseline_matches_both_backends() {
    probe_three_way("probe", CLOSURES_AND_LIST, "58\n", 1, 1);
}

#[test]
fn closure_count_no_longer_changes_the_live_count() {
    // 8 个与 16 个捕获闭包的 live 相同（都是 1）：环境块在报告前已由 arena 归还，
    // 所以这一行不会再随闭包数线性增长——这正是本步要钉死的回归。
    probe_three_way("probe16", CLOSURES_16_AND_LIST, "242\n", 1, 1);
}

#[test]
fn closures_only_baseline_is_zero_after_the_run_arena_release() {
    probe_three_way("closure-only", CLOSURES_ONLY, "120\n", 0, 0);
}

#[test]
fn list_only_baseline_attributes_the_list_helper() {
    probe_three_way("list-only", LIST_ONLY, "8\n", 1, 1);
}

/// 闭包环境的所有权：默认构建也得走运行边界 arena，而且释放必须是活代码。
///
/// 这条不需要编译器，所有平台都会真的跑。它钉四件事：
/// 1. 默认 C / LLVM 产物用 `hi_env_alloc`，不再发裸 `malloc`（修复不是探针专属）；
/// 2. 默认产物的 `hi_env_arena_release()` 在 `main` 的 `return` **之前**（不是死代码）；
/// 3. 探针构建里释放排在报告**之前**（否则报告会把已归还的块又算成 live）；
/// 4. 不带捕获闭包的程序完全不出现 arena 符号（默认产物保持原样）。
#[test]
fn closure_environment_lives_in_the_run_arena() {
    let mir = henosis::lower::lower_source(CLOSURES_ONLY).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect("C 代码生成失败");
    let user_code = c
        .strip_prefix(henosis::runtime::runtime_prelude())
        .expect("C 产物没有以运行时前缀开头");
    assert!(
        user_code.contains("= hi_env_alloc(sizeof(hi_env_"),
        "捕获环境没有走 hi_env_alloc（运行边界 arena）：\n{user_code}"
    );
    let main_at = user_code.find("int main(void) {").expect("没有 main");
    let main_body = &user_code[main_at..];
    let release_at = main_body
        .find("hi_env_arena_release();")
        .expect("main 里没有发 hi_env_arena_release()——环境块会漏");
    let return_at = main_body.find("return 0;").expect("main 里没有 return 0;");
    assert!(
        release_at < return_at,
        "hi_env_arena_release() 排在 return 之后（死代码）：\n{main_body}"
    );

    let probe_c = henosis::ir_to_c::compile_with_mem_probe(&mir).expect("C 探针代码生成失败");
    let probe_user = probe_c
        .strip_prefix(henosis::runtime::runtime_prelude())
        .expect("C 探针产物没有以运行时前缀开头");
    let probe_main = &probe_user[probe_user.find("int main(void) {").expect("没有 main")..];
    let probe_release = probe_main
        .find("hi_env_arena_release();")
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
        ir.contains("call i8* @hi_env_alloc(i64 "),
        "LLVM 的捕获环境没有走 @hi_env_alloc：\n{ir}"
    );
    let ir_main_at = ir.find("define i32 @main() {").expect("没有 @main");
    let ir_main = &ir[ir_main_at..];
    let ir_release = ir_main
        .find("call void @hi_env_arena_release()")
        .expect("LLVM main 里没有发 @hi_env_arena_release()");
    let ir_ret = ir_main
        .find("ret i32 0")
        .expect("LLVM main 里没有 ret i32 0");
    assert!(
        ir_release < ir_ret,
        "LLVM 的 @hi_env_arena_release() 排在 ret 之后（死代码）：\n{ir_main}"
    );
    let probe_ir = henosis::ir_to_llvm::compile_with_mem_probe(&mir).expect("LLVM 探针生成失败");
    assert!(
        probe_ir
            .find("call void @hi_env_arena_release()")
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
        !plain_user.contains("hi_env_"),
        "无捕获闭包的程序不该出现 arena 符号：\n{plain_user}"
    );
    let plain_ir = henosis::ir_to_llvm::compile(&plain_mir).expect("LLVM 代码生成失败");
    assert!(
        !plain_ir.contains("hi_env_"),
        "无捕获闭包的程序不该出现 arena 符号：\n{plain_ir}"
    );
}

/// 插入点已终止时**不发** arena 释放与探针报告，且运行时必须登记 `atexit` 兜底。
///
/// 覆盖两种「终止符之后不能有指令」的形状：
/// - `main() { …; return }`：裸 `return`（void 入口）；
/// - `fn main() -> Integer { … }`：块尾 `return` 就是退出码。
///
/// 这两种形状的捕获环境只能靠运行时的 `atexit` 归还，所以这里同时钉住它确实登记了——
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
            user_code.contains("= hi_env_alloc(sizeof(hi_env_"),
            "{name}: 捕获环境没有走 hi_env_alloc：\n{user_code}"
        );
        assert!(
            !user_code.contains("hi_env_arena_release();"),
            "{name}: 插入点已终止，仍发了 hi_env_arena_release()（不可达语句）：\n{user_code}"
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
            ir.contains("call i8* @hi_env_alloc(i64 "),
            "{name}: LLVM 的捕获环境没有走 @hi_env_alloc：\n{ir}"
        );
        assert!(
            !ir.contains("call void @hi_env_arena_release()"),
            "{name}: 终止符之后又发了 @hi_env_arena_release()：\n{ir}"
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
        henosis::runtime::runtime_prelude().contains("atexit(hi_env_arena_release)"),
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

// ---- 另外几个「已换分配入口」的形状 ----
//
// LLVM 侧的分配入口共 4 处：闭包环境（`@hi_env_alloc`，运行边界 arena）、记录列表
// 数组、Map/Json/嵌套列表数组、字符串列表数组（后三处是 `call_alloc`）。闭包环境由
// 闭包那几条 workload 与 `closure_environment_lives_in_the_run_arena` 守着；记录列表与
// Map 列表见下面的 workload；文本列表见 `TEXT_LITERAL_LIST`（两个后端表示不同，**只钉单边**）。

/// 记录列表：元素装箱（`hi_record_box`）+ 数组分配 → 两边都是 3 块。
///
/// 覆盖 LLVM 的 `record_list` 分配点：漏换入口的话这里会少 1 块（数组）而不是漏 3 块，
/// 因为 `hi_record_box` 走的是运行时 helper、本来就会被宏计数。
const RECORD_LIST: &str = r#"record Point {
    n: Integer
}

main() {
    let xs = [Point(n: 1), Point(n: 2)]
    print(xs[1].n)
}
"#;

/// Map 列表：数组分配（C: `hi_record_box` 前的 malloc / LLVM: 直接 malloc）
/// + 每个 Map 一份 `hi_map`（calloc）→ 两边都是 5 块（3 malloc + 2 calloc）。
///
/// 覆盖 LLVM 的 `map_list || json_list || nested_list` 分配点。
const MAP_LIST: &str = r#"main() {
    let ms = [{ "a": 1 }, { "a": 2 }]
    print(ms[1])
}
"#;

#[test]
fn record_list_baseline_matches_both_backends() {
    probe_three_way("record-list", RECORD_LIST, "2\n", 3, 3);
}

#[test]
fn map_list_baseline_matches_both_backends() {
    probe_three_way("map-list", MAP_LIST, "{a: 2}\n", 5, 5);
}

/// 全文本字面量列表：**只钉单边**（C 0 / LLVM 1），两个后端的表示本来就不同：
/// C 走 file-scope static 数组 `hi_sarr_N`（不分配），LLVM 走 `malloc(n * 8)`。
///
/// 它守的是第 4 个直接分配点：把 `call_alloc` 改回 `@malloc` 之后探针数不到那 1 块，
/// 这条立刻红（`run_llvm_lane` 的 IR 符号断言先触发；若只是把分配**次数**改掉、符号还在，
/// 就轮到这里的单边数字报错）。所以**不要**为了「好看」改成 C==LLVM 的等式断言——
/// 那会让这个守护失效（C 恒为 0）。想让两边相等，得先统一容器表示（P2 之后的活）。
const TEXT_LITERAL_LIST: &str = r#"main() {
    let xs = ["a", "b"]
    print(xs[1])
}"#;

#[test]
fn text_literal_list_baseline_pins_the_fourth_alloc_site() {
    probe_three_way_asymmetric("text-literal-list", TEXT_LITERAL_LIST, "b\n", 0, 1);
}

// ## 已知不对称（实测，**故意不**进等式表）
//
// 下面这种形状在 C / LLVM 上的 `live` 也不同，原因同样是**表示不同、分配次数不同**：
//
// | 形状 | C live | LLVM live | 差异来源 |
// |---|---|---|---|
// | `let xs = [[1, 2], [3]]`（嵌套列表） | 3 | 5 | LLVM 的内层列表多两份 calloc |
//
// 它比 `TEXT_LITERAL_LIST` 更不稳定（内层列表的分配点会随容器表示改动而变，而且没有
// 一个「第四处直接分配点」要守），所以**不钉**：写成 `probe_three_way` 会红，而红得没有
// 意义。全文本字面量列表则已经钉了单边（见上）。
