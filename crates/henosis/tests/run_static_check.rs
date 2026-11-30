//! `henosis run` 的编译期门必须与 `build` / `check` 一致：静态错误的程序不许跑出结果。
//!
//! 走**真实的可执行文件**（CARGO_BIN_EXE_henosis）：要验的正是命令行的退出码、stdout 与
//! 诊断文案，「run 内部先跑了一遍 check」这种实现细节在库级别看不出来。
//!
//! 回归背景：`f98b7c5`（ADR 0039「非 void 函数必须写返回类型标注」）之后，`build` 明确拒绝的
//! `fn add3(a, b) => a + b` 在 `run` 下照样打出 3——`run` 走的是 `eval::run`，那条路不跑
//! `check::check`。同一个程序两条命令两种结论，正是本文件要钉住的东西。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn henosis() -> &'static str {
    env!("CARGO_BIN_EXE_henosis")
}

/// 每个用例独占一个临时目录：测试是并发跑的，共用固定目录会互相踩（见 7279629）。
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("henosis-runcheck-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_program(dir: &Path, name: &str, lines: &[&str]) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, lines.join("\n") + "\n").unwrap();
    path
}

fn run_henosis(dir: &Path, args: &[&str]) -> Output {
    Command::new(henosis())
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap_or_else(|e| panic!("跑不动 henosis {args:?}: {e}"))
}

fn stdout_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).replace("\r\n", "\n")
}

/// 没有返回类型标注的非 void 函数：`run` 与 `build` 必须给同一句话，且都不许跑出结果。
#[test]
fn run_refuses_what_build_refuses() {
    let dir = scratch("return-type");
    let program = write_program(
        &dir,
        "add3.henosis",
        &[
            "fn add3(a: Integer, b: Integer) => a + b",
            "print(add3(1, 2))",
        ],
    );
    let path = program.to_string_lossy().to_string();

    let run = run_henosis(&dir, &["run", &path]);
    assert!(
        !run.status.success(),
        "run 必须拒绝没有返回类型标注的函数（exit={:?}）\n--- stdout ---\n{}",
        run.status.code(),
        stdout_of(&run)
    );
    assert_eq!(
        stdout_of(&run).trim(),
        "",
        "被静态检查拒绝的程序不许留下任何运行输出"
    );
    let run_err = stderr_of(&run);
    assert!(
        run_err.contains("函数 add3 没有写返回类型标注"),
        "run 的诊断必须说清是哪条规则：{run_err}"
    );
    // 与 `henosis check` 同一份格式与同一句话（两份共用一个打印函数）。
    assert!(
        run_err.trim().starts_with("1: "),
        "行号前缀要与 check 一致（\"1: …\"），实际是：{run_err}"
    );

    let check = run_henosis(&dir, &["check", &path]);
    assert!(!check.status.success(), "check 必须同样拒绝");
    assert_eq!(
        stderr_of(&check).trim(),
        run_err.trim(),
        "run 与 check 对同一条静态错误必须逐字相同"
    );

    // build 在下降之前就拒绝（clang 还没被调用，所以这条用例不依赖 C 编译器）。
    let exe = dir.join("add3.exe").to_string_lossy().to_string();
    let build = run_henosis(&dir, &["build", &path, &format!("--out={exe}")]);
    assert!(!build.status.success(), "build 必须同样拒绝");
    assert!(
        stderr_of(&build).contains("函数 add3 没有写返回类型标注"),
        "build 报的必须是同一条规则：{}",
        stderr_of(&build)
    );
    assert!(!Path::new(&exe).exists(), "被拒绝的程序不该留下产物");
}

/// 反向守卫：写全标注的正常程序照旧能跑——加静态门不许把能跑的程序卡住。
#[test]
fn run_still_runs_annotated_program() {
    let dir = scratch("annotated");
    let program = write_program(
        &dir,
        "add3.henosis",
        &[
            "fn add3(a: Integer, b: Integer) -> Integer => a + b",
            "print(add3(1, 2))",
        ],
    );
    let output = run_henosis(&dir, &["run", &program.to_string_lossy()]);
    assert!(
        output.status.success(),
        "写全标注的程序必须仍能 run（exit={:?}）\n--- stderr ---\n{}",
        output.status.code(),
        stderr_of(&output)
    );
    assert_eq!(stdout_of(&output), "3\n");
}


/// 标识符混排（`a-_b`）：编码后可能撞成同一个产物符号，属于静态错误。
///
/// 回归背景（task-99）：这条规则原先只在 `lower::check_before_lowering` 里，于是
/// `check` / `run` 放过、`build` 拒绝——两个门各跑一套规则，差集就是反向不一致。
/// 现在判据在 `check::pre_lower_errors`，三边同门同话。
#[test]
fn ambiguous_identifier_is_rejected_by_all_three_paths() {
    let dir = scratch("ambiguous-ident");
    let program = write_program(
        &dir,
        "amb.henosis",
        &["fn a-_b() -> Integer { 1 }", "main() { print(a-_b()) }"],
    );
    let path = program.to_string_lossy().to_string();
    let check = run_henosis(&dir, &["check", &path]);
    let run = run_henosis(&dir, &["run", &path]);
    let exe = dir.join("amb.exe").to_string_lossy().to_string();
    let build = run_henosis(&dir, &["build", &path, &format!("--out={exe}")]);
    for (label, output) in [("check", &check), ("run", &run), ("build", &build)] {
        assert!(!output.status.success(), "{label} 必须拒绝标识符混排");
        assert!(
            stderr_of(output).contains("连字符与下划线相邻"),
            "{label} 报的必须是同一条规则：{}",
            stderr_of(output)
        );
    }
    // 三边共用 `print_check_error`：同一份程序必须给出逐字相同的诊断。
    assert_eq!(stderr_of(&run).trim(), stderr_of(&check).trim(), "run 与 check 的文案必须相同");
    assert_eq!(stderr_of(&build).trim(), stderr_of(&check).trim(), "build 与 check 的文案必须相同");
    assert!(!Path::new(&exe).exists(), "被拒绝的程序不该留下产物");
}

/// `switch` 的模式 `.foo` 是文本常量，只能匹配 Text；用 Integer 去匹配是静态错误。
///
/// 回归背景（task-99）：这条规则只在 `check::check` 里，`build` 的旧门（三条）不跑它，
/// 于是 `check` / `run` 拒绝、`build` 照样生成产物。
#[test]
fn switch_pattern_type_is_rejected_by_all_three_paths() {
    let dir = scratch("switch-pattern");
    let program = write_program(
        &dir,
        "sw.henosis",
        &[
            "let n = 1",
            "switch n {",
            "    .foo => print(\"a\")",
            "    _ => print(\"b\")",
            "}",
        ],
    );
    let path = program.to_string_lossy().to_string();
    let check = run_henosis(&dir, &["check", &path]);
    let run = run_henosis(&dir, &["run", &path]);
    let exe = dir.join("sw.exe").to_string_lossy().to_string();
    let build = run_henosis(&dir, &["build", &path, &format!("--out={exe}")]);
    for (label, output) in [("check", &check), ("run", &run), ("build", &build)] {
        assert!(!output.status.success(), "{label} 必须拒绝不可能的 switch 模式");
        assert!(
            stderr_of(output).contains("只能匹配 Text"),
            "{label} 报的必须是同一条规则：{}",
            stderr_of(output)
        );
    }
    assert_eq!(stderr_of(&run).trim(), stderr_of(&check).trim(), "run 与 check 的文案必须相同");
    assert_eq!(stderr_of(&build).trim(), stderr_of(&check).trim(), "build 与 check 的文案必须相同");
    assert!(!Path::new(&exe).exists(), "被拒绝的程序不该留下产物");
}
/// 不完整语法（`let x: Integer =`）：三条命令都必须拒绝，并指到第 1 行。
///
/// 回归背景（task-104）：parser 把它记进 `stats.decl_fallback` 却**不产生 diag**，
/// 而原树形判据 `first_opaque` 只认「空 ExprStmt / 空 Decl」——这条声明有名字、有
/// `Type Integer` 子节点，树上完全正常。于是 `check` / `run` / `build` 全部静默
/// exit 0：编辑器里没有红波浪线，CI 里 `check` 对不完整语法放行。
#[test]
fn incomplete_initializer_is_rejected_by_all_three_paths() {
    let dir = scratch("incomplete-init");
    let program = write_program(&dir, "x.henosis", &["let x: Integer ="]);
    let path = program.to_string_lossy().to_string();

    let check = run_henosis(&dir, &["check", &path]);
    let run = run_henosis(&dir, &["run", &path]);
    let exe = dir.join("x.exe").to_string_lossy().to_string();
    let build = run_henosis(&dir, &["build", &path, &format!("--out={exe}")]);
    for (label, output) in [("check", &check), ("run", &run), ("build", &build)] {
        assert!(
            !output.status.success(),
            "{label} 必须拒绝没写完的声明（exit={:?}）\n--- stderr ---\n{}",
            output.status.code(),
            stderr_of(output)
        );
        let err = stderr_of(output);
        assert!(err.starts_with("1: "), "{label} 必须指到第 1 行：{err}");
        assert!(err.contains("语法错误"), "{label} 必须报语法错误：{err}");
        assert!(err.contains("初值"), "{label} 必须说清缺的是初值：{err}");
    }
    // 三条命令共用同一份诊断：同一份源码必须逐字相同。
    assert_eq!(
        stderr_of(&run).trim(),
        stderr_of(&check).trim(),
        "run 与 check 的文案必须相同"
    );
    assert_eq!(
        stderr_of(&build).trim(),
        stderr_of(&check).trim(),
        "build 与 check 的文案必须相同"
    );
    assert_eq!(stdout_of(&run).trim(), "", "被拒绝的程序不许留下运行输出");
    assert!(!Path::new(&exe).exists(), "被拒绝的程序不该留下产物");
}

/// 反向守卫：`let x: Integer` 是**合法**写法（有类型、没初值），不许被语法门误杀。
///
/// 判据一旦写成「声明没有初值就拒绝」，这一条会第一个红——它正是把
/// `decl_fallback`（有 `=`、右边空）与「本来就不写初值」区分开的红线。
#[test]
fn declaration_without_initializer_still_passes_all_three_paths() {
    let dir = scratch("no-init-ok");
    let program = write_program(
        &dir,
        "ok.henosis",
        &["var total: Integer", "total = 2", "print(total)"],
    );
    let path = program.to_string_lossy().to_string();

    let check = run_henosis(&dir, &["check", &path]);
    assert!(
        check.status.success(),
        "合法声明不该被 check 拒绝：{}",
        stderr_of(&check)
    );
    let run = run_henosis(&dir, &["run", &path]);
    assert!(
        run.status.success(),
        "合法声明不该被 run 拒绝：{}",
        stderr_of(&run)
    );
    assert_eq!(stdout_of(&run), "2\n");
    let exe = dir.join("ok.exe").to_string_lossy().to_string();
    let build = run_henosis(&dir, &["build", &path, &format!("--out={exe}")]);
    assert!(
        build.status.success(),
        "合法声明不该被 build 拒绝：{}",
        stderr_of(&build)
    );
}

/// `check` 也要报语法诊断：此前它完全没读 `parsed.diags`，
/// 连 `for`（缺少绑定模式）都能 exit 0——同一个程序 run / build / lint 三种结论。
#[test]
fn check_reports_parse_diagnostics() {
    let dir = scratch("parse-diag");
    let program = write_program(&dir, "bad.henosis", &["for"]);
    let path = program.to_string_lossy().to_string();

    let check = run_henosis(&dir, &["check", &path]);
    assert!(
        !check.status.success(),
        "check 必须拒绝语法错误（exit={:?}）",
        check.status.code()
    );
    let err = stderr_of(&check);
    assert!(err.starts_with("1: "), "必须带行号：{err}");
    assert!(err.contains("for 子句缺少绑定模式"), "必须报那条语法诊断：{err}");

    let run = run_henosis(&dir, &["run", &path]);
    assert!(!run.status.success(), "run 必须拒绝");
    assert_eq!(stderr_of(&run).trim(), err.trim(), "run 与 check 文案必须相同");
}

/// 语法没过时仍然由解释器那条路报「语法错误」，不被残缺 AST 喂出来的语义错误盖掉。
#[test]
fn syntax_error_still_reported_first() {
    let dir = scratch("syntax");
    let program = write_program(&dir, "bad.henosis", &["print(\"a\"", "}"]);
    let output = run_henosis(&dir, &["run", &program.to_string_lossy()]);
    assert!(!output.status.success(), "语法错误的程序不许跑");
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("语法错误"),
        "必须报语法错误本身，实际是：{stderr}"
    );
}
