//! 链接期 C ABI（ADR 0043）的回归测试：`extern fn` / `export fn` / `--link` / `--lib`。
//!
//! ## 为什么有这一份
//!
//! FFI 的 `--lib` 顶层初始化与 `--link` 归档（提交 `861cc42`）落地时同样**没有自动化
//! 测试**：当时的 76 项真实 CLI 冒烟全在 `.meta/dynesshely/henosis/ffi-lib-build/` 的
//! 手工脚本里，那份报告自己把「无自动化测试」列为第一风险。门禁也覆盖不到这里——
//! 66 个 examples、67 个 sweep 程序、111 个对拍探针里没有一条 FFI 程序。
//!
//! ## 判据
//!
//! 1. **能跑的程序要给出正确结果**：`extern fn` 的实现由宿主提供，所以解释器按
//!    ADR 0043 D7 明确拒绝；C 与 LLVM 两个原生后端必须跑出同一串输出，且与显式期望
//!    一致（只对拍两个后端只能证明「两边一起错」）。
//! 2. **宿主侧按公开头文件接入**：测试用例只 `#include "henosis/ffi.h"` + 链接 henosis
//!    产出的静态库，与 `henosis build --help` 承诺的宿主接入方式一致；若 ABI 头或符号
//!    命名漂了，这里会红。
//! 3. **拒绝路径要给稳定码且不留半坏产物**：`--lib` 带 `main` 是 `E-FFI-SIGNATURE`，
//!    `--target=wasm` 下的 FFI 声明（含 `--lib`）、解释器里的 `extern fn`、以及边界
//!    闭集之外的类型（如 `List<Integer>` 形参）都是 `E-FFI-TARGET`。
//!
//! ## 环境缺席
//!
//! 需要借宿主 C 程序才能验证的用例（`--link` / `--lib`）在没有 C 编译器时**打印理由
//! 后跳过**（`HENOSIS_CC` 可指定），与 `native_parity.rs` 同口径。纯拒绝类用例在调用
//! clang 之前就报错，因此不依赖工具链。
//!
//! ## 目录
//!
//! 每个用例独占临时目录（`tests/common/mod.rs` 的 `ScratchDir`），静态库、生成的 C /
//! IR、宿主 exe 全部落在里面，绝不落仓库根（AGENTS.md §九）。

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn henosis() -> &'static str {
    env!("CARGO_BIN_EXE_henosis")
}

/// 与 `native_parity.rs` / `package_build.rs` 同一口径：Windows 默认 `clang`，其余 `cc`。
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
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// 没有 C 编译器时打印理由并让调用方 return（**不静默通过**）。
fn skip_reason(test: &str) -> bool {
    if have_compiler() {
        return false;
    }
    eprintln!("skip {test}：找不到 C 编译器（可用 HENOSIS_CC 指定）；宿主侧无法编译链接");
    true
}

/// `--lib` 的默认后缀：Windows 是 `.lib`，其余是 `.a`（ADR 0043 D6）。
fn lib_extension() -> &'static str {
    if cfg!(windows) { "lib" } else { "a" }
}

/// 公共头所在目录（`include/henosis/ffi.h`）：宿主编译与 henosis 自己链接时用的是同一份。
fn include_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../include")
}

fn stdout_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).replace("\r\n", "\n")
}

fn write_file(dir: &Path, name: &str, content: &str) -> PathBuf {
    fs::create_dir_all(dir)
        .unwrap_or_else(|error| panic!("建不了用例目录 {}: {error}", dir.display()));
    let path = dir.join(name);
    fs::write(&path, content).unwrap_or_else(|error| panic!("写不了 {}: {error}", path.display()));
    path
}

/// `henosis build` 的一条腿：`--lib` / `--emit-llvm` / 多个 `--link=` 按需追加。
fn build(dir: &Path, source: &Path, out: &Path, llvm: bool, lib: bool, links: &[&Path]) -> Output {
    let mut command = Command::new(henosis());
    command.arg("build").arg(source);
    if lib {
        command.arg("--lib");
    }
    if llvm {
        command.arg("--emit-llvm");
    }
    for link in links {
        command.arg(format!("--link={}", link.display()));
    }
    command.arg(format!("--out={}", out.display()));
    command
        .current_dir(dir)
        .output()
        .unwrap_or_else(|error| panic!("无法启动 henosis build: {error}"))
}

/// 把宿主 C 源与 henosis 产出的静态库链成可执行文件。
///
/// 参数口径照抄 `henosis build` 自己的 C 链接命令（`main.rs`）：`-O0 -I <include> … -lm`。
/// Linux/glibc 的数学符号在 libm 里，少了会在**链接期**报 undefined reference。
fn compile_host(dir: &Path, sources: &[&Path], lib: &Path, exe: &Path) -> Output {
    let include = include_dir();
    let header = include.join("henosis/ffi.h");
    assert!(
        header.is_file(),
        "找不到公共头 {}（宿主编译要靠它对接 hn_v1_* / hn_ctx）",
        header.display()
    );
    let mut command = Command::new(compiler_name());
    command.arg("-O0").arg("-I").arg(&include);
    for source in sources {
        command.arg(source);
    }
    command.arg(lib).arg("-o").arg(exe);
    if cfg!(not(windows)) {
        command.arg("-lm");
    }
    command
        .current_dir(dir)
        .output()
        .unwrap_or_else(|error| panic!("无法启动宿主编译器 {}: {error}", compiler_name()))
}

/// 跑宿主 / 产物可执行文件，失败时带出两段输出。
fn run_exe(exe: &Path, dir: &Path) -> Output {
    Command::new(exe)
        .current_dir(dir)
        .output()
        .unwrap_or_else(|error| panic!("跑不动 {}: {error}", exe.display()))
}

// ===========================================================================
// 用例源码（全部内联：测试不依赖 `.meta` 下的手工夹具）
// ===========================================================================

/// 边界闭集四类形状各有一次真实调用：Integer / Text / Boolean / record，
/// 外加一个 `export fn` 在程序内部被调用（导出包装也要能被自己的代码用）。
const FFI_PROBE: &str = r#"record Pair {
    id: Integer
    name: Text
}

extern fn host_bias(n: Integer) -> Integer
extern fn host_join(a: Text, b: Text) -> Text
extern fn host_flag() -> Boolean
extern fn host_pair(n: Integer) -> Pair

export fn shifted(n: Integer) -> Integer { n + 5 }

fn main() {
    print(host_bias(7))
    print(host_join("ab", "cd"))
    print(host_flag())
    let q = host_pair(9)
    print(q.id)
    print(q.name)
    print(shifted(3))
}
"#;

/// 宿主实现：签名照扮演生成的 ABI 声明（`hn_status(hn_ctx*, …, out*)`，返回 `i32` 状态）。
/// 这一段就是「宿主按公开头文件接进来」的真实样本。
const FFI_HOST_C: &str = r#"#include "henosis/ffi.h"
#include <stdio.h>
#include <string.h>

/* extern fn host_bias(n: Integer) -> Integer */
hn_status host_bias(hn_ctx *cx, int64_t n, int64_t *out) {
    (void)cx;
    *out = n + 35;
    return HN_OK;
}

/* extern fn host_join(a: Text, b: Text) -> Text */
hn_status host_join(hn_ctx *cx, const hn_text *a, const hn_text *b, hn_text *out) {
    static char buffer[256];
    size_t na = (a != NULL) ? a->len : 0;
    size_t nb = (b != NULL) ? b->len : 0;
    (void)cx;
    if (na + nb > sizeof(buffer) - 4) return HN_EINVAL;
    if (na > 0) memcpy(buffer, a->ptr, na);
    if (nb > 0) memcpy(buffer + na, b->ptr, nb);
    out->ptr = (const uint8_t *)buffer;
    out->len = na + nb;
    return HN_OK;
}

/* extern fn host_flag() -> Boolean */
hn_status host_flag(hn_ctx *cx, uint8_t *out) {
    (void)cx;
    *out = 1;
    return HN_OK;
}

/* extern fn host_pair(n: Integer) -> Pair（字段顺序：id: Integer, name: Text） */
hn_status host_pair(hn_ctx *cx, int64_t n, hn_val *out) {
    static const uint8_t name[] = "pair";
    hn_val *fields = (hn_val *)hn_ctx_alloc(cx, 2 * sizeof(hn_val));
    if (fields == NULL) return HN_EINVAL;
    fields[0].kind = HN_INT;
    fields[0].reserved = 0;
    fields[0].as.integer = n * 2;
    fields[1].kind = HN_TEXT;
    fields[1].reserved = 0;
    fields[1].as.text.ptr = name;
    fields[1].as.text.len = sizeof(name) - 1;
    out->kind = HN_RECORD;
    out->reserved = 0;
    out->as.record.field_count = 2;
    out->as.record.fields = fields;
    return HN_OK;
}
"#;

const FFI_PROBE_EXPECTED: &str = concat!("42\n", "abcd\n", "true\n", "18\n", "pair\n", "8\n",);

/// `--lib` 的验收样本：顶层初始化（ADR 0043 D4）必须在**首次进入任一导出函数**时
/// 幂等跑一次；模块级 `List` 不能在 `hn_ctx_free` 之后悬空。
const INIT_LIB: &str = r#"var init_runs = 0
var greeting = "unset"
var nums: List<Integer> = []

init_runs += 1
greeting = "ready"
nums = [10, 20, 30]

export fn init_count() -> Integer => init_runs
export fn greeting_out() -> Text => greeting
export fn list_sum() -> Integer => nums[0] + nums[1] + nums[2]
export fn flag_ok(flag: Boolean) -> Integer => if flag then 1 else 0
"#;

/// 宿主自检：坏入参不进初始化、初始化只跑一次、`hn_ctx_free` 之后模块级 List 仍有效。
/// 失败时返回 1 并打印 `init FAILED`，所以「退出码 0 + `init ok`」是双重判据。
const INIT_HOST_C: &str = r#"#include "henosis/ffi.h"
#include <stdio.h>
#include <string.h>

extern hn_status hn_v1_init_count(hn_ctx *cx, int64_t *out);
extern hn_status hn_v1_greeting_out(hn_ctx *cx, hn_text *out);
extern hn_status hn_v1_list_sum(hn_ctx *cx, int64_t *out);
extern hn_status hn_v1_flag_ok(hn_ctx *cx, uint8_t flag, int64_t *out);

static int failures = 0;
static void expect(int condition, const char *what) {
    if (!condition) { printf("FAIL %s\n", what); failures += 1; }
}

int main(void) {
    hn_ctx *cx = hn_ctx_new();
    int64_t value = 0;
    hn_text text = {NULL, 0};
    uint8_t bad = 2;
    expect(hn_abi_version() == HN_ABI_VERSION, "hn_abi_version");
    /* 坏入参在初始化之前就被拒绝：不应触发顶层初始化。 */
    expect(hn_v1_flag_ok(cx, bad, &value) == HN_EINVAL, "bad bool before init");
    expect(hn_v1_init_count(cx, &value) == HN_OK && value == 1, "init runs once on first valid call");
    printf("first init_count = %lld\n", (long long)value);
    expect(hn_v1_init_count(cx, &value) == HN_OK && value == 1, "init is idempotent in same ctx");
    expect(hn_v1_greeting_out(cx, &text) == HN_OK && text.len == 5 && memcmp(text.ptr, "ready", 5) == 0, "top-level greeting");
    expect(hn_v1_list_sum(cx, &value) == HN_OK && value == 60, "top-level list");
    hn_ctx_free(cx);
    /* 新的 ctx：初始化不重跑；模块级 List 不能在旧 ctx 释放后悬空。 */
    cx = hn_ctx_new();
    expect(hn_v1_init_count(cx, &value) == HN_OK && value == 1, "init stays once across ctx free");
    expect(hn_v1_list_sum(cx, &value) == HN_OK && value == 60, "module list survives ctx free");
    text.ptr = NULL; text.len = 0;
    expect(hn_v1_greeting_out(cx, &text) == HN_OK && text.len == 5 && memcmp(text.ptr, "ready", 5) == 0, "greeting survives ctx free");
    expect(hn_v1_flag_ok(cx, 1, &value) == HN_OK && value == 1, "valid flag after init");
    hn_ctx_free(cx);
    printf(failures == 0 ? "init ok\n" : "init FAILED\n");
    return failures == 0 ? 0 : 1;
}
"#;

/// `--lib` + `--link` 的验收样本：`extern fn` 的实现由 `--link` 的宿主 `.c` 提供，
/// 归档进静态库后，宿主驱动**只链静态库**也能解析到该符号。
const CALC_LIB: &str = r#"extern fn host_bias() -> Integer
export fn shifted(a: Integer) -> Integer => a + host_bias()
"#;

const LINK_IMPL_C: &str = r#"#include "henosis/ffi.h"
hn_status host_bias(hn_ctx *cx, int64_t *out) {
    (void)cx;
    *out = 7;
    return HN_OK;
}
"#;

const LINK_DRIVER_C: &str = r#"/* 只链接 henosis 产物静态库：extern fn 的实现必须在库里（--lib + --link）。 */
#include "henosis/ffi.h"
#include <stdio.h>
extern hn_status hn_v1_shifted(hn_ctx *cx, int64_t a, int64_t *out);
int main(void) {
    hn_ctx *cx = hn_ctx_new();
    int64_t out = 0;
    hn_status st = hn_v1_shifted(cx, 35, &out);
    int ok = (hn_abi_version() == HN_ABI_VERSION) && st == HN_OK && out == 42;
    printf("shifted = %lld (status %d)\n", (long long)out, (int)st);
    hn_ctx_free(cx);
    printf(ok ? "link ok\n" : "link FAILED\n");
    return ok ? 0 : 1;
}
"#;

/// 静态库不能带 `main`（ADR 0043 D6）：`--lib` 的拒绝样本。
const LIB_WITH_MAIN: &str = r#"fn main() {
    print("main")
}
"#;

// ===========================================================================
// 一、解释器：没有宿主符号，必须明确拒绝（ADR 0043 D7）
// ===========================================================================

#[test]
fn interpreter_rejects_extern_functions() {
    let scratch = common::ScratchDir::new("ffi-interp");
    let dir = scratch.path().join("run");
    let src = write_file(&dir, "ffi_probe.henosis", FFI_PROBE);
    let run = Command::new(henosis())
        .arg("run")
        .arg(&src)
        .current_dir(&dir)
        .output()
        .expect("无法启动 henosis run");
    assert!(
        !run.status.success(),
        "解释器没有宿主符号，`henosis run` 不该跑通 extern fn：\n{}",
        stdout_of(&run)
    );
    let stderr = stderr_of(&run);
    assert!(
        stderr.contains("E-FFI-TARGET"),
        "解释器拒绝 extern fn 时必须给稳定码 E-FFI-TARGET：\n{stderr}"
    );
    assert!(
        stderr.contains("宿主符号"),
        "错误信息没有说清原因（宿主符号缺失）：\n{stderr}"
    );
    assert_eq!(
        stdout_of(&run),
        "",
        "拒绝时不该有程序输出（半跑半停比报错更糟）"
    );
}

// ===========================================================================
// 二、extern + --link host.c：C 与 LLVM 都要跑出同一结果
// ===========================================================================

#[test]
fn extern_link_host_runs_identically_on_both_backends() {
    if skip_reason("extern_link_host_runs_identically_on_both_backends") {
        return;
    }
    let scratch = common::ScratchDir::new("ffi-link");
    let mut outputs = Vec::new();
    for llvm in [false, true] {
        let tag = if llvm { "llvm" } else { "c" };
        let dir = scratch.path().join(tag);
        let src = write_file(&dir, "ffi_probe.henosis", FFI_PROBE);
        let host = write_file(&dir, "host.c", FFI_HOST_C);
        let exe = dir.join(format!("ffi-probe-{tag}{}", std::env::consts::EXE_SUFFIX));
        let build = build(&dir, &src, &exe, llvm, false, &[&host]);
        assert!(
            build.status.success(),
            "{tag}: extern fn + --link=host.c 构建失败（exit={:?}）\nstdout:\n{}\nstderr:\n{}",
            build.status.code(),
            stdout_of(&build),
            stderr_of(&build)
        );
        assert!(exe.is_file(), "{tag}: 构建成功却没有产物 {}", exe.display());
        let run = run_exe(&exe, &dir);
        assert!(
            run.status.success(),
            "{tag}: 产物运行失败（exit={:?}）\nstdout:\n{}\nstderr:\n{}",
            run.status.code(),
            stdout_of(&run),
            stderr_of(&run)
        );
        outputs.push(stdout_of(&run));
    }
    assert_eq!(
        outputs[0], FFI_PROBE_EXPECTED,
        "C 后端的 FFI 输出与期望不符"
    );
    assert_eq!(
        outputs[1], outputs[0],
        "C 与 LLVM 两个后端的 FFI 输出不一致（同一份宿主实现，结果必须相同）"
    );
}

// ===========================================================================
// 三、export + --lib：宿主只链静态库就能调导出函数
// ===========================================================================

#[test]
fn lib_exports_are_callable_from_host() {
    if skip_reason("lib_exports_are_callable_from_host") {
        return;
    }
    let scratch = common::ScratchDir::new("ffi-lib");
    for llvm in [false, true] {
        let tag = if llvm { "llvm" } else { "c" };
        let dir = scratch.path().join(tag);
        let src = write_file(&dir, "init_lib.henosis", INIT_LIB);
        let lib = dir.join(format!("init_lib.{}", lib_extension()));
        let build = build(&dir, &src, &lib, llvm, true, &[]);
        assert!(
            build.status.success(),
            "{tag}: --lib 构建失败（exit={:?}）\nstdout:\n{}\nstderr:\n{}",
            build.status.code(),
            stdout_of(&build),
            stderr_of(&build)
        );
        assert!(lib.is_file(), "{tag}: 没有产出静态库 {}", lib.display());
        assert!(
            fs::metadata(&lib).map(|meta| meta.len()).unwrap_or(0) > 0,
            "{tag}: 静态库是空文件 {}",
            lib.display()
        );

        let host_src = write_file(&dir, "init_host.c", INIT_HOST_C);
        let host = dir.join(format!("init_host-{tag}{}", std::env::consts::EXE_SUFFIX));
        let compiled = compile_host(&dir, &[&host_src], &lib, &host);
        assert!(
            compiled.status.success(),
            "{tag}: 宿主没有链接成功\nstdout:\n{}\nstderr:\n{}",
            stdout_of(&compiled),
            stderr_of(&compiled)
        );

        let run = run_exe(&host, &dir);
        let stdout = stdout_of(&run);
        assert!(
            run.status.success(),
            "{tag}: 宿主自检失败（exit={:?}）\n{stdout}",
            run.status.code()
        );
        assert!(
            stdout.contains("first init_count = 1"),
            "{tag}: 顶层初始化没有在首次进入导出函数时跑一次：\n{stdout}"
        );
        assert!(
            stdout.contains("init ok"),
            "{tag}: 宿主断言失败：\n{stdout}"
        );
    }
}

// ===========================================================================
// 四、--lib 与 --link 同用：宿主实现在库里，驱动只链静态库
// ===========================================================================

#[test]
fn lib_with_link_archives_host_implementation() {
    if skip_reason("lib_with_link_archives_host_implementation") {
        return;
    }
    let scratch = common::ScratchDir::new("ffi-lib-link");
    for llvm in [false, true] {
        let tag = if llvm { "llvm" } else { "c" };
        let dir = scratch.path().join(tag);
        let src = write_file(&dir, "calc_lib.henosis", CALC_LIB);
        let impl_c = write_file(&dir, "link_impl.c", LINK_IMPL_C);
        let lib = dir.join(format!("calc.{}", lib_extension()));
        let build = build(&dir, &src, &lib, llvm, true, &[&impl_c]);
        assert!(
            build.status.success(),
            "{tag}: --lib --link 构建失败（exit={:?}）\nstdout:\n{}\nstderr:\n{}",
            build.status.code(),
            stdout_of(&build),
            stderr_of(&build)
        );
        assert!(lib.is_file(), "{tag}: 没有产出静态库 {}", lib.display());

        let driver = write_file(&dir, "link_driver.c", LINK_DRIVER_C);
        let exe = dir.join(format!("link-driver-{tag}{}", std::env::consts::EXE_SUFFIX));
        let compiled = compile_host(&dir, &[&driver], &lib, &exe);
        assert!(
            compiled.status.success(),
            "{tag}: 驱动只链静态库时链接失败（说明 --link 的宿主实现没进归档）\nstdout:\n{}\nstderr:\n{}",
            stdout_of(&compiled),
            stderr_of(&compiled)
        );

        let run = run_exe(&exe, &dir);
        let stdout = stdout_of(&run);
        assert!(
            run.status.success(),
            "{tag}: 驱动自检失败（exit={:?}）\n{stdout}",
            run.status.code()
        );
        assert!(
            stdout.contains("shifted = 42 (status 0)"),
            "{tag}: 导出函数的返回值不对：\n{stdout}"
        );
        assert!(
            stdout.contains("link ok"),
            "{tag}: 驱动断言失败：\n{stdout}"
        );
    }
}

// ===========================================================================
// 五、拒绝路径：--lib 带 main / --target=wasm 的 FFI
// ===========================================================================

/// `--lib` 产出静态库，没有入口；源码里有 `main()` 必须在**编译生成之前**就拒绝，
/// 且不许留下半坏的 `.lib`（两个后端同一条口径）。
///
/// 这条闸门在调用 clang 之前，因此不需要 C 编译器。
#[test]
fn lib_rejects_main_in_both_backends() {
    let scratch = common::ScratchDir::new("ffi-lib-main");
    for llvm in [false, true] {
        let tag = if llvm { "llvm" } else { "c" };
        let dir = scratch.path().join(tag);
        let src = write_file(&dir, "lib_with_main.henosis", LIB_WITH_MAIN);
        let out = dir.join(format!("bad.{}", lib_extension()));
        let build = build(&dir, &src, &out, llvm, true, &[]);
        assert!(
            !build.status.success(),
            "{tag}: --lib 产出静态库，带 main 必须被拒绝：\n{}",
            stdout_of(&build)
        );
        let stderr = stderr_of(&build);
        assert!(
            stderr.contains("E-FFI-SIGNATURE"),
            "{tag}: --lib 带 main 必须给稳定码 E-FFI-SIGNATURE：\n{stderr}"
        );
        assert!(
            !out.exists(),
            "{tag}: 拒绝之后还留下了产物 {}",
            out.display()
        );
    }
}

/// `--target=wasm` 一律拒绝链接期 C ABI（ADR 0043 D7）：extern / export / `--lib`
/// 在 WASM 上都没有实现，所以加不加 `--lib` 都必须是 `E-FFI-TARGET`。
///
/// 闸门同样在调用 clang 之前，因此不需要 wasm32 工具链。
#[test]
fn wasm_rejects_ffi_declarations() {
    for pass_lib in [false, true] {
        let tag = if pass_lib { "lib" } else { "plain" };
        let scratch = common::ScratchDir::new(&format!("ffi-wasm-{tag}"));
        let dir = scratch.path().join("work");
        let src = write_file(&dir, "ffi_probe.henosis", FFI_PROBE);
        let out = dir.join(format!("prog-{tag}.wasm"));
        let mut command = Command::new(henosis());
        command.arg("build").arg(&src).arg("--target=wasm");
        if pass_lib {
            command.arg("--lib");
        }
        let build = command
            .arg(format!("--out={}", out.display()))
            .current_dir(&dir)
            .output()
            .expect("无法启动 henosis");
        assert!(
            !build.status.success(),
            "{tag}: --target=wasm 上一律不接受 FFI 声明，不该构建成功：\n{}",
            stdout_of(&build)
        );
        let stderr = stderr_of(&build);
        assert!(
            stderr.contains("E-FFI-TARGET"),
            "{tag}: WASM 拒绝 FFI 时必须给稳定码 E-FFI-TARGET：\n{stderr}"
        );
        assert!(
            stderr.contains("wasm"),
            "{tag}: 错误信息没有指向目标平台 wasm：\n{stderr}"
        );
        assert!(
            !out.exists(),
            "{tag}: 拒绝之后还留下了产物 {}",
            out.display()
        );
    }
}
// ===========================================================================
// 六、边界闭集之外的类型：必须是 E-FFI-TARGET，而不是让 clang 喷生成代码
// ===========================================================================

/// `List<Integer>` 不在 ADR 0043 D3 的 v1 闭集里（Integer / Number / Boolean / Text /
/// None / 非泛型 record）。实现必须在**生成阶段**给稳定码，而不是产出 ABI 声明让 clang
/// 在生成代码上报 `incompatible type`——那样错误信息指向生成物而不是源程序。
const OUTSIDE_CLOSED_SET: &str = r#"extern fn host_many(xs: List<Integer>) -> Integer

fn main() {
    print(host_many([1, 2]))
}
"#;

/// 闸门在生成阶段、调用 clang 之前，因此不需要 C 编译器。
#[test]
fn ffi_rejects_types_outside_closed_set() {
    let scratch = common::ScratchDir::new("ffi-closed-set");
    for llvm in [false, true] {
        let tag = if llvm { "llvm" } else { "c" };
        let dir = scratch.path().join(tag);
        let src = write_file(&dir, "outside_closed_set.henosis", OUTSIDE_CLOSED_SET);
        let out = dir.join(format!("outside{tag}{}", std::env::consts::EXE_SUFFIX));
        let build = build(&dir, &src, &out, llvm, false, &[]);
        assert!(
            !build.status.success(),
            "{tag}: 边界闭集外的类型必须构建失败：\n{}",
            stdout_of(&build)
        );
        let stderr = stderr_of(&build);
        assert!(
            stderr.contains("E-FFI-TARGET"),
            "{tag}: 闭集外类型必须给稳定码 E-FFI-TARGET：\n{stderr}"
        );
        assert!(
            stderr.contains("最小边界形状集"),
            "{tag}: 错误信息没有点明「不在最小边界形状集内」：\n{stderr}"
        );
        assert!(
            !out.exists(),
            "{tag}: 拒绝之后还留下了产物 {}",
            out.display()
        );
    }
}
