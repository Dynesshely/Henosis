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
/// **`COVERED` 只证明「生成且被 clang 接受」**，不证明「运行结果正确」。
/// 后者由 `ir_to_llvm_runs_match_c_backend` 守（需要真的跑二进制）。
///
/// 每补一个构造就往这里加名字；配合下面那条「未覆盖的必须报错」，
/// 这份清单既是进度表，也是「不许偷偷降级」的约束。
const COVERED: &[&str] = &[
    "01-hello.henosis",
    "02-fib.henosis",
    "03-sum.henosis",
    "04-countdown.henosis",
    "05-enumerate.henosis",
    "06-collections.henosis",
    "07-records.henosis",
    "08-switch.henosis",
    "10-classes.henosis",
    "12-interfaces.henosis",
    "13-tests.henosis",
    "14-maps.henosis",
    "20-log.henosis",
    "22-property.henosis",
    "23-fill.henosis",
    "24-alias.henosis",
    "25-slist.henosis",
    "26-maps-null.henosis",
    "28-macros.henosis",
    "29-cells.henosis",
    "30-overloads.henosis",
    "31-globals-shared.henosis",
    "32-hyphen-and-none.henosis",
];

/// 本次测试进程专属的临时目录。
///
/// 只用固定名字会让**两个测试进程互相踩**：`cargo test` 与 `cargo test --test <某一条>`
/// 同时跑时两边都写同一个 `probe.ll` / `probe.exe`，报出来的「输出不一致」其实是
/// 对方刚覆盖掉的文件——那是一次假失败，而它看起来像后端算错了。
fn scratch_dir(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("{name}-{}", std::process::id()))
}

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
    let directory = scratch_dir("henosis-ir-to-llvm-guard");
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
/// **运行输出必须与 C 后端一致。**
///
/// `covered_programs_generate_llvm_clang_accepts` 只证明「IR 能被编译」，
/// 不证明「程序算得对」。这条补上：生成 → clang 链接 → 跑 → 与 C 路径比输出。
///
/// 为什么必须有一条这样的测试：`ir_to_llvm` 第一版把块尾表达式漏成「求值后丢弃」，
/// `fib` 输出 `0` 而不是 `55`——**IR 完全合法、clang 一声不响**。
/// 只有真的跑起来比对才能发现。
///
/// clang 不可用时跳过。
#[test]
fn ir_to_llvm_runs_match_c_backend() {
    let Some(clang) = clang() else {
        return;
    };
    let directory = scratch_dir("henosis-ir-to-llvm-run");
    std::fs::create_dir_all(&directory).expect("建不了临时目录");
    let mut failures = Vec::new();
    for name in COVERED {
        let path = runnable_dir().join(name);
        let src = std::fs::read_to_string(&path).expect("读不到用例");
        let Ok(mir) = henosis::lower::lower_source(&src) else {
            continue;
        };
        let Ok(ir) = henosis::ir_to_llvm::compile(&mir) else {
            continue;
        };
        let ll = directory.join("probe.ll");
        let exe = directory.join("probe.exe");
        std::fs::write(&ll, &ir).expect("写不了 .ll");
        // 链接运行时：与 CLI 走同一份 `cbackend_runtime.c`。
        let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cbackend_runtime.c");
        let built = Command::new(&clang)
            .arg(&ll)
            .arg(&runtime)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("跑不了 clang");
        if !built.status.success() {
            failures.push(format!(
                "{name}: clang 链接失败\n{}",
                String::from_utf8_lossy(&built.stderr)
            ));
            continue;
        }
        let output = Command::new(&exe).output().expect("跑不了产物");
        let produced = String::from_utf8_lossy(&output.stdout).to_string();
        // C 路径拿来做参照：走 `cbackend` 生成 C，再用同一个 clang 编译。
        let Ok(c_source) = henosis::cbackend::compile(&src) else {
            continue;
        };
        let c_path = directory.join("probe.c");
        let c_exe = directory.join("probe-c.exe");
        std::fs::write(&c_path, &c_source).expect("写不了 .c");
        let c_built = Command::new(&clang)
            .arg(&c_path)
            .arg("-o")
            .arg(&c_exe)
            .output()
            .expect("跑不了 clang");
        if !c_built.status.success() {
            continue;
        }
        let reference = Command::new(&c_exe).output().expect("跑不了 C 产物");
        let expected = String::from_utf8_lossy(&reference.stdout).to_string();
        if produced != expected {
            failures.push(format!(
                "{name}: 输出不一致\n  IR 路径: {produced:?}\n  C  路径: {expected:?}"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} 个用例运行结果不一致:\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}
/// **`-O0` 下的运行结果也必须与 C 后端一致。**
///
/// 这条不是重复上面那条，而是补它的盲区。`ir_to_llvm_runs_match_c_backend` 用 clang
/// 的默认优化级别；而默认优化级别会**掩盖**某些缺陷：
///
/// 旧 LLVM 后端有个真实例子——布尔槽写 4 字节、读 8 字节。`-O2` 的常量折叠从 4 字节
/// 的 alloca 直接推出正确值，输出完全正确；`-O0` 才暴露（输出 `4294967297`）。
/// **只在默认优化级别下测，等于让编译器替你把 bug 藏起来。**
///
/// clang 不可用时跳过。
#[test]
fn ir_to_llvm_runs_match_c_backend_without_optimization() {
    let Some(clang) = clang() else {
        return;
    };
    let directory = scratch_dir("henosis-ir-to-llvm-run-o0");
    std::fs::create_dir_all(&directory).expect("建不了临时目录");
    let mut failures = Vec::new();
    for name in COVERED {
        let path = runnable_dir().join(name);
        let src = std::fs::read_to_string(&path).expect("读不到用例");
        let Ok(mir) = henosis::lower::lower_source(&src) else {
            continue;
        };
        let Ok(ir) = henosis::ir_to_llvm::compile(&mir) else {
            continue;
        };
        let ll = directory.join("probe.ll");
        let exe = directory.join("probe.exe");
        std::fs::write(&ll, &ir).expect("写不了 .ll");
        let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cbackend_runtime.c");
        // 唯一的区别：加 `-O0`。
        let built = Command::new(&clang)
            .arg("-O0")
            .arg(&ll)
            .arg(&runtime)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("跑不了 clang");
        if !built.status.success() {
            failures.push(format!(
                "{name}: -O0 链接失败\n{}",
                String::from_utf8_lossy(&built.stderr)
            ));
            continue;
        }
        let output = Command::new(&exe).output().expect("跑不了产物");
        let produced = String::from_utf8_lossy(&output.stdout).to_string();
        // 参照也用 `-O0` 编译，两边优化级别一致才可比。
        let Ok(c_source) = henosis::cbackend::compile(&src) else {
            continue;
        };
        let c_path = directory.join("probe.c");
        let c_exe = directory.join("probe-c.exe");
        std::fs::write(&c_path, &c_source).expect("写不了 .c");
        let c_built = Command::new(&clang)
            .arg("-O0")
            .arg(&c_path)
            .arg("-o")
            .arg(&c_exe)
            .output()
            .expect("跑不了 clang");
        if !c_built.status.success() {
            continue;
        }
        let reference = Command::new(&c_exe).output().expect("跑不了 C 产物");
        let expected = String::from_utf8_lossy(&reference.stdout).to_string();
        if produced != expected {
            failures.push(format!(
                "{name}: -O0 下输出不一致\n  IR 路径: {produced:?}\n  C  路径: {expected:?}"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} 个用例在 -O0 下运行结果不一致:\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}