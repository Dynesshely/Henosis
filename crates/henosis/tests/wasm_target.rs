//! L4 第一期验收：`--target=wasm` 的产物要**在 Node 里跑出与解释器逐字节一致的输出**。
//!
//! 判据不是「能编出 .wasm」——一个跑出空串的 .wasm 也能过前一条。真正的判据是：
//! 解释器写进 `examples/runnable/01-hello.out` 的字节，和 wasm 在 Node 里跑出来的字节相同。
//!
//! 环境缺席时的约定（测试**不许静默跳过**）：
//! - 没有 clang 的 wasm32 目标 → 打印 skip 理由后返回（本机 LLVM 自带 wasm32，正常不会跳过）；
//! - 没有 node → 同样打印 skip 理由后返回。
//! 拒绝类用例（fs / 时间 / `--emit-llvm` 冲突）在**调用 clang 之前**就报错，所以它们不需要 node。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn runnable(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/runnable")
        .join(name)
}

fn out_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("henosis-wasm-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("无法创建临时产物目录");
    dir
}

fn compiler_name() -> String {
    std::env::var("HENOSIS_CC").unwrap_or_else(|_| {
        if cfg!(windows) {
            "clang".to_string()
        } else {
            "cc".to_string()
        }
    })
}

/// WASM 工具链是否真的可用：**真编一个探针**，而不是只看 `--print-targets`。
///
/// 只看 `--print-targets` 会误判：clang 列出了 wasm32 目标，但链接阶段要 `wasm-ld`
/// （Windows 上随 LLVM 装好；Linux 上来自单独的 lld 包，CI 镜像不保证有）。
/// 探针失败时把 stderr 片段带出来，跳过理由才可复现。
fn wasm_toolchain_probe() -> Result<(), String> {
    let dir = out_dir();
    let source = dir.join("probe.c");
    let wasm = dir.join("probe.wasm");
    fs::write(
        &source,
        "__attribute__((import_module(\"env\"), import_name(\"print_str\")))\nextern void print_str(const char *s);\nint main(void) { print_str(\"probe\"); return 0; }\n",
    )
    .expect("写探针源码失败");
    let output = Command::new(compiler_name())
        .arg("--target=wasm32-unknown-unknown")
        .arg("-O2")
        .arg("-nostdlib")
        .arg("-Wl,--no-entry")
        .arg("-Wl,--export=main")
        .arg("-Wl,--export-memory")
        .arg("-o")
        .arg(&wasm)
        .arg(&source)
        .output();
    match output {
        Ok(output) if output.status.success() && wasm.is_file() => Ok(()),
        Ok(output) => Err(format!(
            "{} 编不出 wasm32（缺 wasm32 目标或 wasm-ld？）:\n{}",
            compiler_name(),
            String::from_utf8_lossy(&output.stderr)
        )),
        Err(error) => Err(format!("无法启动 {}: {error}", compiler_name())),
    }
}

fn have_node() -> bool {
    Command::new("node")
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn build_wasm(entry: &Path, out: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_henosis"))
        .arg("build")
        .arg(entry)
        .arg("--target=wasm")
        .arg(format!("--out={}", out.display()))
        .output()
        .expect("无法启动 henosis")
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

/// 用产物旁边的 .mjs 加载器跑 .wasm（取的是 std**out**，与原生程序可比）。
fn run_with_node(loader: &Path, wasm: &Path) -> String {
    let output = Command::new("node")
        .arg(loader)
        .arg(wasm)
        .output()
        .expect("无法启动 node");
    assert!(
        output.status.success(),
        "node 跑 wasm 失败（退出码 {:?}）:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).to_string()
}

/// 01-hello 是本期的**唯一**目标：`print("hello, world")`。
///
/// 这条用例同时钉住三件事：产物真的是 wasm（魔数 \0asm）、加载器生成在产物旁边、
/// 输出与解释器的 .out 逐字节相同。
#[test]
fn wasm_hello_matches_interpreter() {
    if let Err(reason) = wasm_toolchain_probe() {
        eprintln!("skip wasm_hello_matches_interpreter：{reason}");
        return;
    }
    if !have_node() {
        eprintln!("skip wasm_hello_matches_interpreter：环境里没有 node（无法执行 .wasm）");
        return;
    }
    let entry = runnable("01-hello.henosis");
    let wasm = out_dir().join("hello.wasm");
    let output = build_wasm(&entry, &wasm);
    assert!(
        output.status.success(),
        "wasm 构建失败:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        stderr_of(&output)
    );
    let bytes = fs::read(&wasm).expect("产物不存在");
    assert!(bytes.len() > 8, "wasm 产物太小：{} 字节", bytes.len());
    assert_eq!(&bytes[..4], b"\0asm", "产物不是 wasm 模块（魔数不对）");

    let loader = wasm.with_extension("mjs");
    assert!(loader.is_file(), "没有生成加载器 {}", loader.display());
    assert!(
        fs::read_to_string(&loader)
            .expect("读加载器失败")
            .contains("print_str"),
        "加载器里没有 print_str 的 import 实现"
    );

    let stdout = run_with_node(&loader, &wasm);
    let expected = fs::read_to_string(runnable("01-hello.out")).expect("读 01-hello.out 失败");
    assert_eq!(stdout, expected, "wasm 输出与解释器不一致");
}

/// 用到 Fs 的程序必须**明确报错**，且不留下半成品 .wasm（明确报错 > 静默错值）。
#[test]
fn wasm_rejects_fs() {
    let wasm = out_dir().join("fs.wasm");
    let output = build_wasm(&runnable("18-fs.henosis"), &wasm);
    assert!(!output.status.success(), "用到 Fs 的程序不该构建成功");
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("--target=wasm 不支持") && stderr.contains("文件系统"),
        "错误信息没有说清是文件系统不支持：\n{stderr}"
    );
    assert!(!wasm.exists(), "报错之后还留下了产物 {}", wasm.display());
}

/// 时间（Time / DateTime / Duration）同样必须明确报错。
#[test]
fn wasm_rejects_time() {
    let wasm = out_dir().join("time.wasm");
    let output = build_wasm(&runnable("17-time.henosis"), &wasm);
    assert!(!output.status.success(), "用到 Time 的程序不该构建成功");
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("--target=wasm 不支持") && stderr.contains("时间"),
        "错误信息没有说清是时间不支持：\n{stderr}"
    );
    assert!(!wasm.exists(), "报错之后还留下了产物 {}", wasm.display());
}

/// 列表 / Map 属于第二期：现在必须报「还没实现」，而不是让 clang 喷一堆 undeclared identifier。
#[test]
fn wasm_reports_lists_as_phase_two() {
    let wasm = out_dir().join("collections.wasm");
    let output = build_wasm(&runnable("06-collections.henosis"), &wasm);
    assert!(!output.status.success(), "用到 List 的程序不该构建成功");
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("--target=wasm 不支持") && stderr.contains("第二期"),
        "错误信息没有指出是第二期能力：\n{stderr}"
    );
    assert!(!wasm.exists(), "报错之后还留下了产物 {}", wasm.display());
}

/// WASM 只走 C 后端：`--target=wasm` 与 `--emit-llvm` 同时给必须明确拒绝，而不是二选一静默生效。
#[test]
fn wasm_rejects_llvm_backend() {
    let output = Command::new(env!("CARGO_BIN_EXE_henosis"))
        .arg("build")
        .arg(runnable("01-hello.henosis"))
        .arg("--target=wasm")
        .arg("--emit-llvm")
        .arg(format!("--out={}", out_dir().join("nope.wasm").display()))
        .output()
        .expect("无法启动 henosis");
    assert!(!output.status.success(), "--target=wasm + --emit-llvm 不该成功");
    assert!(
        stderr_of(&output).contains("不能与 LLVM 后端同用"),
        "错误信息没有说清冲突：\n{}",
        stderr_of(&output)
    );
}
