//! Math 标准库的三路对拍与语义基线。
//!
//! 事实源是 `docs/stdlib/core/math.md`：这里只验证三条实现路径（解释器 / C / LLVM）
//! 对同一份程序给出**逐字节相同**的 stdout + stderr + 退出码。

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn data_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data")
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

fn have_compiler() -> bool {
    Command::new(compiler_name())
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn runtime_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cbackend_runtime.c")
}

fn run_exe(path: &Path) -> (Vec<u8>, Vec<u8>, i32) {
    let output = Command::new(path).output().expect("运行产物失败");
    (
        output.stdout,
        output.stderr,
        output.status.code().unwrap_or(-1),
    )
}

/// 解释器的 (stdout, stderr, 退出码)：与 `henosis run` 的输出规则一致。
fn run_interpreter(src: &str) -> (Vec<u8>, Vec<u8>, i32) {
    match henosis::eval::run(src) {
        Ok(out) => (out.into_bytes(), Vec::new(), 0),
        Err(error) => (
            Vec::new(),
            format!("{}: {}\n", error.line, error.message).into_bytes(),
            1,
        ),
    }
}

fn compile_c(src: &str, out_dir: &Path) -> PathBuf {
    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    let code = henosis::ir_to_c::compile(&mir).expect("C 后端编译失败");
    let c_path = out_dir.join("math.c");
    let exe_path = out_dir.join(format!("math-c{}", std::env::consts::EXE_SUFFIX));
    fs::write(&c_path, code).unwrap();
    let output = Command::new(compiler_name())
        .arg("-O2")
        .arg("-o")
        .arg(&exe_path)
        .arg(&c_path)
        .arg("-lm")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "C 编译失败:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    exe_path
}

fn compile_llvm(src: &str, out_dir: &Path) -> PathBuf {
    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    let ir = henosis::ir_to_llvm::compile(&mir).expect("LLVM 代码生成失败");
    let ll_path = out_dir.join("math.ll");
    let obj_path = out_dir.join("math.o");
    let exe_path = out_dir.join(format!("math-l{}", std::env::consts::EXE_SUFFIX));
    fs::write(&ll_path, ir).unwrap();
    let object = Command::new(compiler_name())
        .arg("-O2")
        .arg("-c")
        .arg(&ll_path)
        .arg("-o")
        .arg(&obj_path)
        .output()
        .unwrap();
    assert!(
        object.status.success(),
        "clang 编译 IR 失败:\n{}",
        String::from_utf8_lossy(&object.stderr)
    );
    let link = Command::new(compiler_name())
        .arg("-O2")
        .arg("-o")
        .arg(&exe_path)
        .arg(&obj_path)
        .arg(runtime_path())
        .arg("-lm")
        .output()
        .unwrap();
    assert!(
        link.status.success(),
        "链接失败:\n{}",
        String::from_utf8_lossy(&link.stderr)
    );
    exe_path
}

fn parity(name: &str) {
    if !have_compiler() {
        eprintln!("跳过 {name}：找不到 C 编译器（可用 HENOSIS_CC 指定）");
        return;
    }
    let src = fs::read_to_string(data_dir().join(name)).unwrap();
    let expected = run_interpreter(&src);
    // 每个用例独占目录（pid + 计数器，见 `tests/common/mod.rs`）；以前按用例名分子目录，
    // 只解决了同进程内撞名，两个 `cargo test` 进程仍会抢同一个 `math-c.exe`。
    let out_dir = common::ScratchDir::new("math-api");
    let c = run_exe(&compile_c(&src, &out_dir));
    let llvm = run_exe(&compile_llvm(&src, &out_dir));
    assert_eq!(
        (c.0.clone(), c.1.clone(), c.2),
        expected,
        "{name}: C 后端的 stdout/stderr/退出码与解释器不一致"
    );
    assert_eq!(
        (llvm.0.clone(), llvm.1.clone(), llvm.2),
        expected,
        "{name}: LLVM 后端的 stdout/stderr/退出码与解释器不一致"
    );
}

/// `docs/stdlib/core/math.md` 的完整 API 面：三路（解释器 / C / LLVM）逐字节对拍。
///
/// 这两条长期是 `#[ignore]`，2026-11-28 一起清零。缺口的位置值得留一笔——
/// **两条腿各缺一块，而 `#[ignore]` 的文案长期只写着其中一条**：
///
/// - C 腿（`ir_to_c`）：`Math.clamp` 生成时漏传第三个实参（运行时原型要 4 个，
///   clang 报 too few arguments）；`Math.abs/max/min/clamp` 的返回类别 `T` 被静态表
///   写成 `hi_int`（`abs(-7.5)` 印 7、`max(9, 3.5)` 印 9）；`Math.sign` 对浮点先
///   截断再判号（`sign(0.5)` 静默得 0）；`is_result_type` 不认 `hi_fresult`，
///   于是 `switch Math.sqrt(…) { Ok(v) … }` 报「尚未支持该分支模式」。
/// - LLVM 腿（`ir_to_llvm`）：缺 `clamp / lcm / pow / powMod / binomial / isPrime /
///   primes / sqrt` 八项 Math 内建，以及 `n.clamp() / n.lcm() / n.pow() /
///   n.isEven() / x.floor() / x.sqrt()` 等实例方法。
///
/// 教训：`parity()` 断言两条腿，忽略文案一旦只写一条，下一个人就会照着错的
/// 根因去修（这条记录的就是「文案指向分支模式、根因是类型判定漏项」那一类）。
///
/// 也**不要**为了让它变绿把 `parity()` 拆成「只断言 C 腿」——那会让测试看起来
/// 还在跑、其实测的东西变少了。
#[test]
fn math_api_three_way_matches() {
    parity("math-api.henosis");
}

#[test]
fn math_error_path_three_way_matches() {
    parity("math-error.henosis");
}

/// 解释器语义基线（三路对拍的期望值来自这里，改动 API 必须同步改本测试）。
#[test]
fn interpreter_math_api_output_is_stable() {
    let src = fs::read_to_string(data_dir().join("math-api.henosis")).unwrap();
    let (stdout, stderr, code) = run_interpreter(&src);
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&stderr));
    assert!(stderr.is_empty());
    let text = String::from_utf8(stdout).unwrap();
    let expected = "3.141592653589793
2.718281828459045
6.283185307179586
7
7.5
-1
0
3
9.0
3
3.0
2
3
-3
-2
Ok(3.0)
1024.0
Ok(4)
6
12
Ok(120)
Ok(10)
Ok(0)
Ok(24)
true
false
2
3
5
7
11
13
17
19
sqrt: Math.sqrt 的参数不能为负
isqrt: Math.isqrt 的参数不能为负
factorial: Math.factorial 的参数不能为负
binomial: Math.binomial 的参数不能为负
powMod: Math.powMod 的模数不能为 0
7
-1
7
21
-343
false
true
-10
2.6
2
3
3
2
Ok(1.61245154965971)
number.sqrt: Math.sqrt 的参数不能为负
";
    assert_eq!(text, expected);
}
