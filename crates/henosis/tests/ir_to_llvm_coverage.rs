//! `ir_to_llvm` 的覆盖率守卫（0033 P3）。
//!
//! 与 `tests/ir_path_parity.rs` 同一角色，但判据不同——那里是「产物逐字节相同」，
//! 这里只能做到「**生成的 IR 被 clang 接受**」：
//!
//! - `ir_path_parity` 与旧 C 直译对比，有明确的参照物；
//! - LLVM 侧的旧实现（`llvm.rs`）生成的是不同形状的 IR（命名、临时量、基本块标签都不同），
//!   逐字节对比没有意义。**能编译**才是硬判据。
//!
//! 于是这份测试守两件事：
//!
//! 1. `COVERED` 里的用例，`ir_to_llvm` 必须生成**clang 接受**的 IR；
//! 2. 不在 `COVERED` 里的用例，必须**明确报错**（不许静默生成半成品）。

use std::path::{Path, PathBuf};
use std::process::Command;

/// 已覆盖的 `examples/runnable` 用例。
///
/// 每补一个构造就往这里加名字；配合下面那条「未覆盖的必须报错」，
/// 这份清单既是进度表，也是「不许偷偷降级」的约束。
const COVERED: &[&str] = &["01-hello.henosis"];

fn runnable_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/runnable")
}

/// 本机的 clang 路径；没有就返回 `None`（测试跳过，不 panic）。
fn clang() -> Option<PathBuf> {
    let output = Command::new("clang").arg("--version").output().ok()?;
    output.status.success().then(|| PathBuf::from("clang"))
}

/// 把 IR 交给 clang 做语法校验；返回 Err 里带 clang 的报错原文。
fn clang_accepts(ir: &str, label: &str) -> Result<(), String> {
    let Some(clang) = clang() else {
        return Ok(());
    };
    let directory = std::env::temp_dir().join("henosis-ir-to-llvm-guard");
    std::fs::create_dir_all(&directory).map_err(|e| format!("建不了临时目录：{e}"))?;
    let path = directory.join("probe.ll");
    std::fs::write(&path, ir).map_err(|e| format!("写不了 .ll：{e}"))?;
    let output = Command::new(&clang)
        .args(["-x", "ir", "-c"])
        .arg(&path)
        .arg("-o")
        .arg(directory.join("probe.o"))
        .output()
        .map_err(|e| format!("跑不了 clang：{e}"))?;
    if output.status.success() {
        return Ok(());
    }
    Err(format!(
        "{label} 生成的 IR 被 clang 拒绝:\n{}\n--- IR ---\n{ir}",
        String::from_utf8_lossy(&output.stderr)
    ))
}

#[test]
fn covered_programs_generate_llvm_clang_accepts() {
    let mut failures = Vec::new();
    let mut checked = 0usize;
    for name in COVERED {
        let path = runnable_dir().join(name);
        let src = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("读不到 {}: {e}", path.display()));
        let mir = match henosis::lower::lower_source(&src) {
            Ok(mir) => mir,
            Err(error) => {
                failures.push(format!("{name}: 下降到 MIR 失败 {error}"));
                continue;
            }
        };
        match henosis::ir_to_llvm::compile(&mir) {
            Ok(ir) => {
                if let Err(error) = clang_accepts(&ir, name) {
                    failures.push(error);
                }
                checked += 1;
            }
            Err(error) => failures.push(format!("{name}: 生成失败 {error}")),
        }
    }
    assert!(
        failures.is_empty(),
        "{} / {} 个已覆盖用例失败:\n{}",
        failures.len(),
        COVERED.len(),
        failures.join("\n")
    );
    assert!(checked > 0, "COVERED 为空，这条测试失去了作用");
}

/// 未覆盖的用例必须**明确报错**，不许静默生成半成品。
///
/// 这条与 `ir_to_c` 那边的「尚未支持 X」是同一条原则：宁可编译报错，
/// 也不要静默降级。生成出半成品 IR 的危害是它可能仍然能编译通过，
/// 但运行结果错——那种错最难查。
#[test]
fn uncovered_programs_are_rejected_loudly() {
    let Ok(entries) = std::fs::read_dir(runnable_dir()) else {
        return;
    };
    let mut silent = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.ends_with(".henosis") || COVERED.contains(&name) {
            continue;
        }
        let Ok(src) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(mir) = henosis::lower::lower_source(&src) else {
            // 下降阶段就失败的，不属于这条测试的范围。
            continue;
        };
        if let Ok(ir) = henosis::ir_to_llvm::compile(&mir) {
            // 生成了却没登记进 COVERED —— 要么补登记，要么说明它其实不该通过。
            silent.push(format!("{name} 能生成 IR 但不在 COVERED 里（IR {} 字节）", ir.len()));
        }
    }
    assert!(
        silent.is_empty(),
        "{} 个用例生成了 IR 却没登记（补进 COVERED，或让它报错）:\n{}",
        silent.len(),
        silent.join("\n")
    );
}
