//! P1 包构建的端到端验收（0032 §4 P1 的 8 条）。
//!
//! 这里全部走**真实的 henosis 可执行文件**（CARGO_BIN_EXE_henosis），因为要验的正是
//! 「命令行入口 → 清单 → 包根 → 产物目录」这条链，单测覆盖不到进程边界与退出码。
//!
//! 每个用例建在自己的临时目录里，产物一律落 <包根>/target（绝不碰仓库根，AGENTS.md §九）。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn henosis() -> &'static str {
    env!("CARGO_BIN_EXE_henosis")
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

fn have_c_compiler() -> bool {
    Command::new(compiler_name())
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// 每个用例独占一个临时目录。
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("henosis-pkg-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, text).unwrap();
}

fn run_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(henosis())
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap_or_else(|e| panic!("跑不动 henosis {args:?}: {e}"))
}

fn run_from(dir: &Path, args: &[&str]) -> Output {
    run_in(dir, args)
}

fn stdout_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).replace("\r\n", "\n")
}

fn assert_success(output: &Output, what: &str) {
    assert!(
        output.status.success(),
        "{what} 失败（exit={:?}）\n--- stdout ---\n{}\n--- stderr ---\n{}",
        output.status.code(),
        stdout_of(output),
        stderr_of(output)
    );
}

/// 标准的最小包：清单 + 入口 + 一个被 import 的模块。
fn demo_package(dir: &Path) {
    write(
        &dir.join("henosis.toml"),
        concat!(
            "[project]\n",
            "name = \"demo\"\n",
            "version = \"0.1.0\"\n",
            "entry = \"src/main.henosis\"\n",
            "source = \"src\"\n",
            "\n",
            "[build]\n",
            "out = \"target\"\n",
            "opt = 1\n",
        ),
    );
    write(
        &dir.join("src/util/math.henosis"),
        "namespace util.math\n\nfn twice(n: Integer) -> Integer => n * 2\n",
    );
    write(
        &dir.join("src/main.henosis"),
        "import util.math\n\nfn main() {\n    print(twice(21))\n}\n",
    );
}

/// 收集目录下所有文件的相对路径（用来断言「产物不落源码树」）。
fn files_under(root: &Path) -> Vec<String> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, root, out);
            } else {
                out.push(
                    path.strip_prefix(root)
                        .unwrap_or(&path)
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

// ---------------------------------------------------------------------------
// 验收 1：henosis build <包目录> 一条命令产出 <out>/<name>.exe，src/ 下不新增任何文件
// ---------------------------------------------------------------------------

#[test]
fn builds_package_directory_and_keeps_sources_clean() {
    if !have_c_compiler() {
        eprintln!("跳过：找不到 C 编译器（可用 HENOSIS_CC 指定）");
        return;
    }
    let dir = scratch("build");
    demo_package(&dir);
    let before = files_under(&dir.join("src"));

    // 包目录用绝对路径传给命令，避开「相对路径 + current_dir」的双重解析。
    let output = run_from(&dir, &["build", &dir.to_string_lossy()]);
    assert_success(&output, "build <包目录>");
    let report = stdout_of(&output);
    let exe = dir
        .join("target")
        .join(if cfg!(windows) { "demo.exe" } else { "demo" });
    assert!(exe.is_file(), "没有产出 {}：{report}", exe.display());
    // 中间产物也在 [build].out 里（0032 D6-4）。
    assert!(
        dir.join("target/demo.c").is_file(),
        "C 源码没落进产物目录：{report}"
    );

    let run = Command::new(&exe).output().expect("跑不了产物");
    assert_eq!(stdout_of(&run), "42\n", "产物输出不对");
    // 源码树里一个文件都不能多出来。
    assert_eq!(before, files_under(&dir.join("src")), "src/ 下多了文件");

    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 验收 1（续）：--out= 覆盖清单的 [build].out（CLI > 清单 > 默认）
// ---------------------------------------------------------------------------

#[test]
fn cli_out_overrides_manifest_out() {
    if !have_c_compiler() {
        eprintln!("跳过：找不到 C 编译器");
        return;
    }
    let dir = scratch("out");
    demo_package(&dir);
    let custom = dir.join("elsewhere/custom.exe");
    let output = run_from(
        &dir,
        &[
            "build",
            &dir.to_string_lossy(),
            &format!("--out={}", custom.to_string_lossy()),
        ],
    );
    assert_success(&output, "build --out=");
    assert!(custom.is_file(), "没有产出 {}", custom.display());
    let run = Command::new(&custom).output().unwrap();
    assert_eq!(stdout_of(&run), "42\n");
    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 验收 2：run <包目录> 输出非空、退出 0，且与 exe 输出逐字节一致
// ---------------------------------------------------------------------------

#[test]
fn run_package_matches_built_binary_byte_for_byte() {
    if !have_c_compiler() {
        eprintln!("跳过：找不到 C 编译器");
        return;
    }
    let dir = scratch("run");
    demo_package(&dir);
    let built = run_from(&dir, &["build", &dir.to_string_lossy()]);
    assert_success(&built, "build");
    let exe = dir
        .join("target")
        .join(if cfg!(windows) { "demo.exe" } else { "demo" });
    let from_exe = stdout_of(&Command::new(&exe).output().unwrap());

    let run = run_from(&dir, &["run", &dir.to_string_lossy()]);
    assert_success(&run, "run <包目录>");
    let from_run = stdout_of(&run);
    assert!(!from_run.is_empty(), "多文件 + fn main() 不该是空输出");
    assert_eq!(from_run, from_exe, "run 与产物输出不一致");
    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 验收 1/2（续）：省略参数时用 [project].entry
// ---------------------------------------------------------------------------

#[test]
fn omitted_arguments_use_project_entry() {
    if !have_c_compiler() {
        eprintln!("跳过：找不到 C 编译器");
        return;
    }
    let dir = scratch("omitted");
    demo_package(&dir);
    // 在包根执行，且**不传路径**。
    let run = run_in(&dir, &["run"]);
    assert_success(&run, "run（省略参数）");
    assert_eq!(stdout_of(&run), "42\n");

    let build = run_in(&dir, &["build"]);
    assert_success(&build, "build（省略参数）");
    let exe = dir
        .join("target")
        .join(if cfg!(windows) { "demo.exe" } else { "demo" });
    assert!(exe.is_file(), "省略参数时没有产出 {}", exe.display());

    // 在包的子目录执行同样有效（向上取最近的清单，0029:20）。
    let deep = dir.join("src/util");
    let from_deep = run_in(&deep, &["run"]);
    assert_success(&from_deep, "run（子目录里省略参数）");
    assert_eq!(stdout_of(&from_deep), "42\n");
    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 验收 3：test <包目录> 能跑一个 import ./xxx 的测试文件（B8）
// ---------------------------------------------------------------------------

#[test]
fn test_package_resolves_imports() {
    let dir = scratch("test");
    write(
        &dir.join("henosis.toml"),
        concat!(
            "[project]\n",
            "name = \"testdemo\"\n",
            "entry = \"src/main.henosis\"\n",
            "source = \"src\"\n",
        ),
    );
    write(
        &dir.join("src/helper.henosis"),
        "fn add(a: Integer, b: Integer) -> Integer => a + b\n",
    );
    write(
        &dir.join("src/main.henosis"),
        concat!(
            "import ./helper\n",
            "\n",
            "test \"add works\" {\n",
            "    assert add(2, 3) == 5\n",
            "}\n",
        ),
    );
    let output = run_from(&dir, &["test", &dir.to_string_lossy()]);
    assert_success(&output, "test <包目录>");
    let report = stdout_of(&output);
    assert!(report.contains("PASS"), "{report}");
    assert!(report.contains("1 passed, 0 failed"), "{report}");

    // 包内省略参数同样走清单入口。
    let omitted = run_in(&dir, &["test"]);
    assert_success(&omitted, "test（省略参数）");
    assert!(stdout_of(&omitted).contains("1 passed, 0 failed"));
    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 验收 4：@std/net 的 import 在 run / build / check 三条路上都解析成功；
//         @std/nosuch 是 error 且文案不含磁盘路径。
// ---------------------------------------------------------------------------

#[test]
fn std_import_resolves_without_touching_disk() {
    let dir = scratch("std");
    write(
        &dir.join("henosis.toml"),
        "[project]\nname = \"stdlib\"\nentry = \"src/main.henosis\"\n",
    );
    write(
        &dir.join("src/main.henosis"),
        concat!(
            "import { fetch, Url } from @std/net\n",
            "\n",
            "fn main() {\n",
            "    print(\"std-import-ok\")\n",
            "}\n",
        ),
    );
    let run = run_from(&dir, &["run", &dir.to_string_lossy()]);
    assert_success(&run, "run（import @std/net）");
    assert_eq!(stdout_of(&run), "std-import-ok\n");

    let check = run_from(
        &dir,
        &["check", &dir.join("src/main.henosis").to_string_lossy()],
    );
    assert_success(&check, "check（import @std/net）");
    // lint 的 module-not-found 不能把合法的 @std/net 报成「找不到」。
    let lint = run_from(
        &dir,
        &["lint", &dir.join("src/main.henosis").to_string_lossy()],
    );
    assert_success(&lint, "lint（import @std/net）");
    assert!(
        stdout_of(&lint).contains("0 条诊断"),
        "lint 不该对 @std/net 报诊断：{}",
        stdout_of(&lint)
    );

    let module = run_from(
        &dir,
        &["modules", &dir.join("src/main.henosis").to_string_lossy()],
    );
    assert_success(&module, "modules");
    assert!(
        stdout_of(&module).contains("@std/net -> "),
        "modules 没解析出 @std/net：{}",
        stdout_of(&module)
    );

    if have_c_compiler() {
        let build = run_from(&dir, &["build", &dir.to_string_lossy()]);
        assert_success(&build, "build（import @std/net）");
        let exe = dir.join("target").join(if cfg!(windows) {
            "stdlib.exe"
        } else {
            "stdlib"
        });
        assert_eq!(
            stdout_of(&Command::new(&exe).output().unwrap()),
            "std-import-ok\n"
        );
    }

    // 未实现的模块：必须是 error，且文案里不能出现磁盘布局（0032 D5 / 验收 4）。
    write(
        &dir.join("src/nosuch.henosis"),
        "import @std/nosuch\n\nfn main() { print(1) }\n",
    );
    let bad = run_from(
        &dir,
        &["run", &dir.join("src/nosuch.henosis").to_string_lossy()],
    );
    assert!(!bad.status.success(), "import @std/nosuch 不该成功");
    let message = stderr_of(&bad) + &stdout_of(&bad);
    assert!(message.contains("找不到模块 @std/nosuch"), "{message}");
    assert!(
        !message.contains(".henosis"),
        "文案泄漏了磁盘路径：{message}"
    );
    assert!(
        !message.contains("std/net"),
        "文案泄漏了磁盘布局：{message}"
    );

    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 验收 5（B9）：点分 import 相对**源码根**，不是导入者目录
// ---------------------------------------------------------------------------

#[test]
fn dotted_import_is_relative_to_source_root() {
    let dir = scratch("deep");
    write(
        &dir.join("henosis.toml"),
        concat!(
            "[project]\n",
            "name = \"deep\"\n",
            "entry = \"src/main.henosis\"\n",
            "source = \"src\"\n",
        ),
    );
    write(
        &dir.join("src/app/util.henosis"),
        "namespace app.util\n\nfn twice(n: Integer) -> Integer => n * 2\n",
    );
    write(
        &dir.join("src/app/models/user.henosis"),
        concat!(
            "namespace app.models.user\n",
            "\n",
            "import app.util\n",
            "\n",
            "fn describe() -> Integer => twice(4)\n",
        ),
    );
    write(
        &dir.join("src/main.henosis"),
        "import app.models.user\n\nfn main() {\n    print(describe())\n}\n",
    );
    let run = run_from(&dir, &["run", &dir.to_string_lossy()]);
    assert_success(&run, "run（深层点分 import）");
    assert_eq!(stdout_of(&run), "8\n");
    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 验收 6：清单语法错误 → 报错、带行号、**不回退默认值**
// ---------------------------------------------------------------------------

#[test]
fn manifest_syntax_error_reports_line_and_does_not_fall_back() {
    let dir = scratch("badsyntax");
    write(
        &dir.join("henosis.toml"),
        concat!(
            "[project]\n",
            "name = \"bad\"\n",
            "entry = \"src/main.henosis\"\n",
            "\n",
            "[toolchain\n",
            "executable = \"nope\"\n",
        ),
    );
    write(&dir.join("src/main.henosis"), "fn main() { print(1) }\n");
    for command in ["build", "run"] {
        let output = run_from(&dir, &[command, &dir.to_string_lossy()]);
        assert!(!output.status.success(), "{command} 不该成功");
        let message = stderr_of(&output) + &stdout_of(&output);
        assert!(
            message.contains("henosis.toml:5:"),
            "{command} 的诊断没有行号：{message}"
        );
        assert!(
            message.contains("表头没有闭合"),
            "{command} 的诊断没说明原因：{message}"
        );
        // 不回退默认值：不能「先警告再照常构建」。
        assert!(!message.contains("已生成"), "{message}");
    }
    assert!(
        !dir.join("target")
            .join(if cfg!(windows) { "bad.exe" } else { "bad" })
            .exists(),
        "语法错误时不该产出可执行文件"
    );
    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 验收 7：拼错的 [build] 键给 warning 并继续；未知段静默忽略
// ---------------------------------------------------------------------------

#[test]
fn misspelled_build_key_warns_but_builds() {
    if !have_c_compiler() {
        eprintln!("跳过：找不到 C 编译器");
        return;
    }
    let dir = scratch("warn");
    write(
        &dir.join("henosis.toml"),
        concat!(
            "[project]\n",
            "name = \"warn\"\n",
            "entry = \"src/main.henosis\"\n",
            "\n",
            "[build]\n",
            "optimise = \"3\"\n",
            "\n",
            "[unknownsection]\n",
            "whatever = \"x\"\n",
        ),
    );
    write(
        &dir.join("src/main.henosis"),
        "fn main() {\n    print(\"ok\")\n}\n",
    );
    let output = run_from(&dir, &["build", &dir.to_string_lossy()]);
    assert_success(&output, "build（拼错的 [build] 键）");
    let message = stderr_of(&output);
    assert!(message.contains("optimise"), "没有警告拼错的键：{message}");
    assert!(
        !message.contains("unknownsection"),
        "未知段应当静默忽略：{message}"
    );
    // 产物名仍按 [project].name。
    let exe = dir
        .join("target")
        .join(if cfg!(windows) { "warn.exe" } else { "warn" });
    assert!(exe.is_file(), "没有产出 {}", exe.display());
    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 验收 5（0032 D6-5）：[toolchain].executable 指向不存在时，build 行为不变
// ---------------------------------------------------------------------------

#[test]
fn toolchain_executable_does_not_affect_build() {
    if !have_c_compiler() {
        eprintln!("跳过：找不到 C 编译器");
        return;
    }
    let dir = scratch("toolchain");
    write(
        &dir.join("henosis.toml"),
        concat!(
            "[project]\n",
            "name = \"tcdemo\"\n",
            "entry = \"src/main.henosis\"\n",
            "\n",
            "[toolchain]\n",
            "executable = \"C:/definitely/not/here/henosis.exe\"\n",
        ),
    );
    write(
        &dir.join("src/main.henosis"),
        "fn main() {\n    print(\"toolchain-decoupled\")\n}\n",
    );
    let output = run_from(&dir, &["build", &dir.to_string_lossy()]);
    assert_success(&output, "build（[toolchain] 指向不存在的可执行文件）");
    let message = stderr_of(&output) + &stdout_of(&output);
    assert!(
        !message.contains("not/here"),
        "构建不该理会 [toolchain].executable：{message}"
    );
    let exe = dir.join("target").join(if cfg!(windows) {
        "tcdemo.exe"
    } else {
        "tcdemo"
    });
    assert_eq!(
        stdout_of(&Command::new(&exe).output().unwrap()),
        "toolchain-decoupled\n"
    );
    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 回归：匿名包（无清单）行为与今天一致——单文件仍能 build / run
// ---------------------------------------------------------------------------

#[test]
fn anonymous_file_still_builds_like_before() {
    if !have_c_compiler() {
        eprintln!("跳过：找不到 C 编译器");
        return;
    }
    let dir = scratch("anon");
    let file = dir.join("hello.henosis");
    write(&file, "fn main() {\n    print(7)\n}\n");
    let output = run_from(&dir, &["build", &file.to_string_lossy()]);
    assert_success(&output, "build <单个文件>");
    let exe = dir.join(if cfg!(windows) { "hello.exe" } else { "hello" });
    assert!(exe.is_file(), "匿名包的产物应当落在源码旁边");
    assert_eq!(stdout_of(&Command::new(&exe).output().unwrap()), "7\n");
    let run = run_from(&dir, &["run", &file.to_string_lossy()]);
    assert_success(&run, "run <单个文件>");
    assert_eq!(stdout_of(&run), "7\n");
    let _ = fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 0032 §9（#25 Option A）：本地 path 依赖 —— build / run / test 全离线
// ---------------------------------------------------------------------------

fn path_dependency_workspace(root: &Path) -> PathBuf {
    write(
        &root.join("base/henosis.toml"),
        concat!(
            "[project]\n",
            "name = \"base\"\n",
            "version = \"0.1.0\"\n",
            "entry = \"src/main.henosis\"\n",
            "source = \"src\"\n",
        ),
    );
    write(
        &root.join("base/src/main.henosis"),
        "namespace me.base.main\n\nfn inc(n: Integer) -> Integer => n + 1\n",
    );

    write(
        &root.join("util/henosis.toml"),
        concat!(
            "[project]\n",
            "name = \"util\"\n",
            "version = \"0.1.0\"\n",
            "entry = \"src/main.henosis\"\n",
            "source = \"src\"\n",
            "\n",
            "[dependencies.base]\n",
            "owner = \"me\"\n",
            "path = \"../base\"\n",
        ),
    );
    write(
        &root.join("util/src/main.henosis"),
        concat!(
            "namespace me.util.main\n",
            "\n",
            "import lib.helpers\n",
            "import @me/base\n",
            "\n",
            "fn double_inc(n: Integer) -> Integer => plus_two(inc(n * 2))\n",
        ),
    );
    write(
        &root.join("util/src/lib/helpers.henosis"),
        "namespace me.util.lib.helpers\n\nfn plus_two(n: Integer) -> Integer => n + 2\n",
    );
    write(
        &root.join("util/src/extra.henosis"),
        "namespace me.util.extra\n\nfn quadruple(n: Integer) -> Integer => n * 4\n",
    );

    write(
        &root.join("app/henosis.toml"),
        concat!(
            "[project]\n",
            "name = \"app\"\n",
            "version = \"0.1.0\"\n",
            "entry = \"src/main.henosis\"\n",
            "source = \"src\"\n",
            "\n",
            "[dependencies.util]\n",
            "owner = \"me\"\n",
            "path = \"../util\"\n",
        ),
    );
    write(
        &root.join("app/src/main.henosis"),
        concat!(
            "import @me/util\n",
            "import @me/util/extra\n",
            "\n",
            "fn main() {\n",
            "    print(double_inc(20))\n",
            "    print(quadruple(2))\n",
            "}\n",
            "\n",
            "test \"path dependency\" {\n",
            "    assert double_inc(3) == 9\n",
            "    assert quadruple(3) == 12\n",
            "}\n",
        ),
    );
    root.join("app")
}

/// 代理指向不可达端口 + HENOSIS_LIB 指向不存在目录：path 依赖必须只靠本地清单解析。
fn run_offline(dir: &Path, args: &[&str]) -> Output {
    Command::new(henosis())
        .args(args)
        .current_dir(dir)
        .env("HTTP_PROXY", "http://127.0.0.1:9")
        .env("HTTPS_PROXY", "http://127.0.0.1:9")
        .env("ALL_PROXY", "http://127.0.0.1:9")
        .env("HENOSIS_LIB", dir.join("no-such-lib-root"))
        .output()
        .unwrap_or_else(|e| panic!("跑不动 henosis {args:?}: {e}"))
}

#[test]
fn local_path_dependency_runs_tests_and_builds_offline() {
    let root = scratch("pathdeps");
    let app = path_dependency_workspace(&root);

    let run = run_offline(&app, &["run"]);
    assert_success(&run, "run（传递 path 依赖）");
    assert_eq!(stdout_of(&run), "43\n8\n");

    let test = run_offline(&app, &["test", &app.to_string_lossy()]);
    assert_success(&test, "test（path 依赖）");
    let report = stdout_of(&test);
    assert!(report.contains("PASS main.henosis / path dependency"), "{report}");
    assert!(report.contains("1 passed, 0 failed"), "{report}");

    let main_path = app.join("src/main.henosis");
    let modules = run_from(&app, &["modules", &main_path.to_string_lossy()]);
    assert_success(&modules, "modules（path 依赖）");
    let listing = stdout_of(&modules);
    assert!(listing.contains("@me/util ->"), "{listing}");
    assert!(listing.contains("@me/util/extra ->"), "{listing}");

    let lint = run_from(&app, &["lint", &main_path.to_string_lossy()]);
    assert_success(&lint, "lint（path 依赖）");
    assert!(
        !stdout_of(&lint).contains("module-not-found"),
        "{}",
        stdout_of(&lint)
    );

    if !have_c_compiler() {
        eprintln!("跳过 build 部分：找不到 C 编译器");
        let _ = fs::remove_dir_all(&root);
        return;
    }
    let build = run_offline(&app, &["build", &app.to_string_lossy()]);
    assert_success(&build, "build（path 依赖）");
    let exe = app.join("target").join(if cfg!(windows) {
        "app.exe"
    } else {
        "app"
    });
    assert!(exe.is_file(), "没有产出 {}", exe.display());
    assert_eq!(stdout_of(&Command::new(&exe).output().unwrap()), "43\n8\n");
    // 依赖只被加载，不会被当成独立构建目标在各自目录里产出 target/。
    assert!(!root.join("util/target").exists());
    assert!(!root.join("base/target").exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn path_dependency_errors_are_explicit() {
    // 缺失清单（path 写错 / 目录不存在）
    let root = scratch("pathmissing");
    write(
        &root.join("app/henosis.toml"),
        concat!(
            "[project]\nname = \"app\"\nentry = \"src/main.henosis\"\n",
            "[dependencies.util]\nowner = \"me\"\npath = \"../missing\"\n",
        ),
    );
    write(&root.join("app/src/main.henosis"), "fn main() { print(1) }\n");
    let missing = run_in(&root.join("app"), &["run"]);
    assert!(!missing.status.success());
    let message = stderr_of(&missing) + &stdout_of(&missing);
    assert!(message.contains("找不到清单"), "{message}");
    assert!(message.contains("missing"), "{message}");

    // [project].name 必须等于依赖名（0032 D4）
    let mismatch_root = scratch("pathname");
    write(
        &mismatch_root.join("dep/henosis.toml"),
        "[project]\nname = \"other\"\nentry = \"src/main.henosis\"\n",
    );
    write(&mismatch_root.join("dep/src/main.henosis"), "fn f() -> Integer => 1\n");
    write(
        &mismatch_root.join("app/henosis.toml"),
        concat!(
            "[project]\nname = \"app\"\nentry = \"src/main.henosis\"\n",
            "[dependencies.dep]\nowner = \"me\"\npath = \"../dep\"\n",
        ),
    );
    write(
        &mismatch_root.join("app/src/main.henosis"),
        "import @me/dep\n\nfn main() { print(f()) }\n",
    );
    let mismatch = run_in(&mismatch_root.join("app"), &["run"]);
    assert!(!mismatch.status.success());
    let message = stderr_of(&mismatch) + &stdout_of(&mismatch);
    assert!(message.contains("[project].name"), "{message}");
    assert!(message.contains("不一致"), "{message}");

    // path 依赖没有 owner：说明导入名怎么写
    let owner_root = scratch("pathowner");
    write(
        &owner_root.join("dep/henosis.toml"),
        "[project]\nname = \"dep\"\nentry = \"src/main.henosis\"\n",
    );
    write(&owner_root.join("dep/src/main.henosis"), "fn f() -> Integer => 1\n");
    write(
        &owner_root.join("app/henosis.toml"),
        concat!(
            "[project]\nname = \"app\"\nentry = \"src/main.henosis\"\n",
            "[dependencies.dep]\npath = \"../dep\"\n",
        ),
    );
    write(&owner_root.join("app/src/main.henosis"), "fn main() { print(1) }\n");
    let owner = run_in(&owner_root.join("app"), &["run"]);
    assert!(!owner.status.success());
    let message = stderr_of(&owner) + &stdout_of(&owner);
    assert!(message.contains("owner"), "{message}");
    assert!(message.contains("@<owner>/dep"), "{message}");

    // 未声明的 @owner/pkg 导入：明确提示未声明依赖
    let undeclared_root = scratch("pathundeclared");
    write(
        &undeclared_root.join("app/henosis.toml"),
        "[project]\nname = \"app\"\nentry = \"src/main.henosis\"\n",
    );
    write(
        &undeclared_root.join("app/src/main.henosis"),
        "import @me/nope\n\nfn main() { print(1) }\n",
    );
    let undeclared = run_in(&undeclared_root.join("app"), &["run"]);
    assert!(!undeclared.status.success());
    let message = stderr_of(&undeclared) + &stdout_of(&undeclared);
    assert!(message.contains("未声明依赖 @me/nope"), "{message}");

    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&mismatch_root);
    let _ = fs::remove_dir_all(&owner_root);
    let _ = fs::remove_dir_all(&undeclared_root);
}

#[test]
fn path_dependency_cycle_is_rejected() {
    let root = scratch("pathcycle");
    write(
        &root.join("a/henosis.toml"),
        concat!(
            "[project]\nname = \"a\"\nentry = \"src/main.henosis\"\n",
            "[dependencies.b]\nowner = \"me\"\npath = \"../b\"\n",
        ),
    );
    write(&root.join("a/src/main.henosis"), "fn main() { print(1) }\n");
    write(
        &root.join("b/henosis.toml"),
        concat!(
            "[project]\nname = \"b\"\nentry = \"src/main.henosis\"\n",
            "[dependencies.a]\nowner = \"me\"\npath = \"../a\"\n",
        ),
    );
    write(&root.join("b/src/main.henosis"), "fn main() { print(2) }\n");
    let output = run_in(&root.join("a"), &["run"]);
    assert!(!output.status.success(), "包级 path 环不该成功");
    let message = stderr_of(&output) + &stdout_of(&output);
    assert!(message.contains("成环"), "{message}");
    assert!(message.contains("me/a"), "{message}");
    assert!(message.contains("me/b"), "{message}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn remote_dependency_sources_are_rejected_as_p2() {
    for (name, manifest) in [
        (
            "git",
            concat!(
                "[project]\nname = \"app\"\nentry = \"src/main.henosis\"\n",
                "[dependencies.remote]\nowner = \"acme\"\ngit = \"https://example.invalid/remote.git\"\ntag = \"v1.0.0\"\n",
            ),
        ),
        (
            "version",
            concat!(
                "[project]\nname = \"app\"\nentry = \"src/main.henosis\"\n",
                "[dependencies]\nutil = \"1.2.3\"\n",
            ),
        ),
    ] {
        let root = scratch(&format!("remote-{name}"));
        write(&root.join("henosis.toml"), manifest);
        write(&root.join("src/main.henosis"), "fn main() { print(1) }\n");
        for command in ["run", "build", "test"] {
            let output = run_in(&root, &[command]);
            assert!(!output.status.success(), "{command} 不该接受远程来源");
            let message = stderr_of(&output) + &stdout_of(&output);
            assert!(message.contains("后续 P2"), "{command}: {message}");
            assert!(
                message.contains("path"),
                "{command} 的拒绝文案该说明只支持 path：{message}"
            );
        }
        assert!(!root.join("target").exists(), "拒绝时不该产出 target/");
        let _ = fs::remove_dir_all(&root);
    }
}

// ---------------------------------------------------------------------------
// 0032 §9：henosis new <dir>
// ---------------------------------------------------------------------------

#[test]
fn henosis_new_scaffolds_a_package_that_runs_and_builds() {
    let root = scratch("new");
    let dir = root.join("my-app");
    let created = run_from(&root, &["new", &dir.to_string_lossy()]);
    assert_success(&created, "henosis new");
    let manifest = fs::read_to_string(dir.join("henosis.toml")).expect("缺少 henosis.toml");
    assert!(manifest.contains("name = \"my-app\""), "{manifest}");
    assert!(manifest.contains("entry = \"src/main.henosis\""), "{manifest}");
    assert!(dir.join("src/main.henosis").is_file());

    let run = run_in(&dir, &["run"]);
    assert_success(&run, "新包直接 run");
    assert_eq!(stdout_of(&run), "hello from my-app\n");

    let format = run_in(&dir, &["format", "--check", "src/main.henosis"]);
    assert_success(&format, "新包入口应通过 format --check");

    if have_c_compiler() {
        let build = run_in(&dir, &["build"]);
        assert_success(&build, "新包直接 build");
        let exe = dir.join("target").join(if cfg!(windows) {
            "my-app.exe"
        } else {
            "my-app"
        });
        assert!(exe.is_file(), "没有产出 {}", exe.display());
        assert_eq!(stdout_of(&Command::new(&exe).output().unwrap()), "hello from my-app\n");
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn henosis_new_never_overwrites_existing_paths() {
    let root = scratch("newexists");

    // 非空目录：拒绝，原文件保持不动
    let occupied = root.join("occupied");
    write(&occupied.join("keep.txt"), "keep");
    let refused = run_from(&root, &["new", &occupied.to_string_lossy()]);
    assert!(!refused.status.success(), "已有非空目录不该被覆盖");
    let message = stderr_of(&refused) + &stdout_of(&refused);
    assert!(message.contains("已存在") || message.contains("不会覆盖"), "{message}");
    assert_eq!(fs::read_to_string(occupied.join("keep.txt")).unwrap(), "keep");
    assert!(!occupied.join("henosis.toml").exists());
    assert!(!occupied.join("src").exists());

    // 空目录：同样拒绝（不往已有目录里写东西）
    let empty = root.join("empty");
    fs::create_dir_all(&empty).unwrap();
    let refused = run_from(&root, &["new", &empty.to_string_lossy()]);
    assert!(!refused.status.success(), "已有空目录也应当拒绝");
    assert!(!empty.join("henosis.toml").exists());

    // 已有文件：拒绝且内容不变
    let file = root.join("plain.txt");
    write(&file, "original");
    let refused = run_from(&root, &["new", &file.to_string_lossy()]);
    assert!(!refused.status.success(), "已有文件不该被覆盖");
    assert_eq!(fs::read_to_string(&file).unwrap(), "original");

    // 目录名不是合法包名时：清理成合法包名，不把奇怪字符写进清单
    let odd = root.join("My App!");
    let created = run_from(&root, &["new", &odd.to_string_lossy()]);
    assert_success(&created, "henosis new（非常规目录名）");
    let manifest = fs::read_to_string(odd.join("henosis.toml")).unwrap();
    assert!(manifest.contains("name = \"my-app\""), "{manifest}");
    let run = run_in(&odd, &["run"]);
    assert_success(&run, "清理后的新包 run");
    assert_eq!(stdout_of(&run), "hello from my-app\n");

    let _ = fs::remove_dir_all(&root);
}


// ---------------------------------------------------------------------------
// packages-review 回归：包图错误、符号链接、命名空间、.. 模块、lint / LSP
// ---------------------------------------------------------------------------

#[test]
fn path_dependency_graph_error_cases_are_explicit() {
    // 同一个 @owner/name 从两条依赖路径指向两个不同目录
    let dup_root = scratch("pathdupe");
    write(
        &dup_root.join("shared-a/henosis.toml"),
        "[project]\nname = \"shared\"\nentry = \"src/main.henosis\"\n",
    );
    write(&dup_root.join("shared-a/src/main.henosis"), "fn s() -> Integer => 1\n");
    write(
        &dup_root.join("shared-b/henosis.toml"),
        "[project]\nname = \"shared\"\nentry = \"src/main.henosis\"\n",
    );
    write(&dup_root.join("shared-b/src/main.henosis"), "fn s() -> Integer => 2\n");
    write(
        &dup_root.join("left/henosis.toml"),
        concat!(
            "[project]\nname = \"left\"\nentry = \"src/main.henosis\"\n",
            "[dependencies.shared]\nowner = \"me\"\npath = \"../shared-a\"\n",
        ),
    );
    write(&dup_root.join("left/src/main.henosis"), "fn f() -> Integer => 1\n");
    write(
        &dup_root.join("right/henosis.toml"),
        concat!(
            "[project]\nname = \"right\"\nentry = \"src/main.henosis\"\n",
            "[dependencies.shared]\nowner = \"me\"\npath = \"../shared-b\"\n",
        ),
    );
    write(&dup_root.join("right/src/main.henosis"), "fn f() -> Integer => 2\n");
    write(
        &dup_root.join("app/henosis.toml"),
        concat!(
            "[project]\nname = \"app\"\nentry = \"src/main.henosis\"\n",
            "[dependencies.left]\nowner = \"me\"\npath = \"../left\"\n",
            "[dependencies.right]\nowner = \"me\"\npath = \"../right\"\n",
        ),
    );
    write(&dup_root.join("app/src/main.henosis"), "fn main() { print(1) }\n");
    let duplicate = run_in(&dup_root.join("app"), &["run"]);
    assert!(!duplicate.status.success());
    let message = stderr_of(&duplicate) + &stdout_of(&duplicate);
    assert!(message.contains("同一个导入名 @me/shared"), "{message}");
    assert!(message.contains("两个不同的本地包"), "{message}");

    // 被依赖包缺 [project].name
    let noname_root = scratch("pathnoname");
    write(
        &noname_root.join("dep/henosis.toml"),
        "[project]\nentry = \"src/main.henosis\"\n",
    );
    write(&noname_root.join("dep/src/main.henosis"), "fn f() -> Integer => 1\n");
    write(
        &noname_root.join("app/henosis.toml"),
        concat!(
            "[project]\nname = \"app\"\nentry = \"src/main.henosis\"\n",
            "[dependencies.dep]\nowner = \"me\"\npath = \"../dep\"\n",
        ),
    );
    write(
        &noname_root.join("app/src/main.henosis"),
        "import @me/dep\n\nfn main() { print(f()) }\n",
    );
    let noname = run_in(&noname_root.join("app"), &["run"]);
    assert!(!noname.status.success());
    let message = stderr_of(&noname) + &stdout_of(&noname);
    assert!(message.contains("缺少 [project].name"), "{message}");
    assert!(message.contains("dep"), "{message}");

    // 依赖里的命名空间反例：按依赖自己的源码根应为 main
    let ns_root = scratch("pathbadns");
    write(
        &ns_root.join("util/henosis.toml"),
        concat!(
            "[project]\nname = \"util\"\nentry = \"src/main.henosis\"\nsource = \"src\"\n",
        ),
    );
    write(
        &ns_root.join("util/src/main.henosis"),
        "namespace wrong.name\n\nfn util_fn() -> Integer => 1\n",
    );
    write(
        &ns_root.join("app/henosis.toml"),
        concat!(
            "[project]\nname = \"app\"\nentry = \"src/main.henosis\"\nsource = \"src\"\n",
            "[dependencies.util]\nowner = \"me\"\npath = \"../util\"\n",
        ),
    );
    write(
        &ns_root.join("app/src/main.henosis"),
        "import @me/util\n\nfn main() { print(util_fn()) }\n",
    );
    let namespace = run_in(&ns_root.join("app"), &["run"]);
    assert!(!namespace.status.success());
    let message = stderr_of(&namespace) + &stdout_of(&namespace);
    assert!(message.contains("声明了命名空间 wrong.name"), "{message}");
    assert!(message.contains("应为 main"), "{message}");

    // @owner/pkg 子路径里的 .. 必须拒绝（不能逃出依赖源码根）
    let dotdot_root = scratch("pathdotdot");
    write(
        &dotdot_root.join("util/henosis.toml"),
        "[project]\nname = \"util\"\nentry = \"src/main.henosis\"\nsource = \"src\"\n",
    );
    write(
        &dotdot_root.join("util/src/main.henosis"),
        "fn util_fn() -> Integer => 1\n",
    );
    write(
        &dotdot_root.join("app/henosis.toml"),
        concat!(
            "[project]\nname = \"app\"\nentry = \"src/main.henosis\"\nsource = \"src\"\n",
            "[dependencies.util]\nowner = \"me\"\npath = \"../util\"\n",
        ),
    );
    write(
        &dotdot_root.join("app/src/main.henosis"),
        "import @me/util/../secret\n\nfn main() { print(util_fn()) }\n",
    );
    let dotdot = run_in(&dotdot_root.join("app"), &["run"]);
    assert!(!dotdot.status.success(), ".. 模块路径不该成功");
    let message = stderr_of(&dotdot) + &stdout_of(&dotdot);
    assert!(message.contains("无效的模块名"), "{message}");

    let _ = fs::remove_dir_all(&dup_root);
    let _ = fs::remove_dir_all(&noname_root);
    let _ = fs::remove_dir_all(&ns_root);
    let _ = fs::remove_dir_all(&dotdot_root);
}

#[cfg(windows)]
fn create_dir_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(target, link)
}

#[cfg(unix)]
fn create_dir_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[test]
fn henosis_new_refuses_existing_symlink_when_platform_allows() {
    let root = scratch("newlink");
    let real = root.join("real");
    write(&real.join("keep.txt"), "keep");
    let link = root.join("link");
    if create_dir_symlink(&real, &link).is_err() {
        eprintln!("跳过：当前平台 / 权限无法创建目录符号链接");
        let _ = fs::remove_dir_all(&root);
        return;
    }
    let refused = run_from(&root, &["new", &link.to_string_lossy()]);
    assert!(!refused.status.success(), "已有目录符号链接不该被覆盖");
    assert_eq!(fs::read_to_string(real.join("keep.txt")).unwrap(), "keep");
    assert!(!real.join("henosis.toml").exists());
    assert!(!link.join("henosis.toml").exists());

    // dangling symlink 也属于“已有路径”：symlink_metadata 能看到，拒绝写入。
    let missing_target = root.join("missing-target");
    let dangling = root.join("dangling-link");
    if create_dir_symlink(&missing_target, &dangling).is_ok() {
        let refused = run_from(&root, &["new", &dangling.to_string_lossy()]);
        assert!(!refused.status.success(), "dangling symlink 也不该被写入");
        assert!(!missing_target.exists());
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn henosis_new_dotdot_target_does_not_create_parent_dirs() {
    let root = scratch("newdotdot");
    let weird = root.join("never-created").join("..");
    let refused = run_from(&root, &["new", &weird.to_string_lossy()]);
    assert!(!refused.status.success(), "以 .. 结尾的目标路径应被拒绝");
    assert!(
        !root.join("never-created").exists(),
        "拒绝前不该先建出空父目录"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn lint_reports_manifest_errors_instead_of_undeclared_import() {
    let root = scratch("lintbadgraph");

    // git 依赖 + import：应是 manifest-error（后续 P2），不是「未声明依赖」
    write(
        &root.join("gitapp/henosis.toml"),
        concat!(
            "[project]\nname = \"app\"\nentry = \"src/main.henosis\"\nsource = \"src\"\n",
            "[dependencies.remote]\nowner = \"acme\"\ngit = \"https://example.invalid/remote.git\"\n",
        ),
    );
    let git_main = root.join("gitapp/src/main.henosis");
    write(
        &git_main,
        "import @acme/remote\n\nfn main() { print(remote_fn()) }\n",
    );
    let git_lint = run_from(&root, &["lint", &git_main.to_string_lossy()]);
    assert!(!git_lint.status.success(), "清单错误在 lint 里应是 Error");
    let message = stdout_of(&git_lint) + &stderr_of(&git_lint);
    assert!(message.contains("manifest-error"), "{message}");
    assert!(message.contains("后续 P2"), "{message}");
    assert!(!message.contains("未声明依赖 @acme/remote"), "{message}");
    assert!(!message.contains("module-not-found"), "{message}");

    // 坏 path 依赖 + import：同样只报 manifest-error
    write(
        &root.join("badpath/henosis.toml"),
        concat!(
            "[project]\nname = \"app\"\nentry = \"src/main.henosis\"\nsource = \"src\"\n",
            "[dependencies.util]\nowner = \"me\"\npath = \"../missing\"\n",
        ),
    );
    let bad_main = root.join("badpath/src/main.henosis");
    write(
        &bad_main,
        "import @me/util\n\nfn main() { print(util_fn()) }\n",
    );
    let bad_lint = run_from(&root, &["lint", &bad_main.to_string_lossy()]);
    assert!(!bad_lint.status.success(), "坏 path 依赖在 lint 里应是 Error");
    let message = stdout_of(&bad_lint) + &stderr_of(&bad_lint);
    assert!(message.contains("manifest-error"), "{message}");
    assert!(message.contains("找不到清单"), "{message}");
    assert!(!message.contains("未声明依赖 @me/util"), "{message}");
    assert!(!message.contains("module-not-found"), "{message}");

    let _ = fs::remove_dir_all(&root);
}


/// 启动真实 henosis lsp --stdio，发 initialize → didOpen → definition，返回 id=2 响应。
fn lsp_definition_response(
    project_dir: &Path,
    lib_dir: &Path,
    file: &Path,
    text: &str,
    needle: &str,
) -> String {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::Stdio;

    fn send(stdin: &mut std::process::ChildStdin, body: &str) {
        let frame = format!("Content-Length: {}\r\n\r\n{}", body.len(), body);
        stdin.write_all(frame.as_bytes()).expect("写 lsp stdin 失败");
        stdin.flush().expect("flush lsp stdin 失败");
    }

    fn read_one(reader: &mut BufReader<std::process::ChildStdout>) -> String {
        let mut length = 0usize;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return String::new();
            }
            let trimmed = line.trim_end();
            if trimmed.is_empty() {
                break;
            }
            if let Some(rest) = trimmed.strip_prefix("Content-Length:") {
                length = rest.trim().parse().unwrap_or(0);
            }
        }
        let mut buffer = vec![0u8; length];
        if reader.read_exact(&mut buffer).is_err() {
            return String::new();
        }
        String::from_utf8_lossy(&buffer).to_string()
    }

    let mut child = Command::new(henosis())
        .args(["lsp", "--stdio"])
        .current_dir(project_dir)
        .env("HENOSIS_LIB", lib_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("启动 henosis lsp --stdio 失败");
    let mut stdin = child.stdin.take().expect("lsp 没有 stdin");
    let mut reader = BufReader::new(child.stdout.take().expect("lsp 没有 stdout"));

    let uri = format!(
        "file:///{}",
        file.to_string_lossy().replace('\\', "/").replace(' ', "%20")
    );
    send(
        &mut stdin,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"processId":null,"rootUri":null,"capabilities":{}}}"#,
    );
    loop {
        let message = read_one(&mut reader);
        assert!(!message.is_empty(), "LSP 在 initialize 响应前关闭了输出");
        if message.contains("\"id\":1") {
            break;
        }
    }
    send(
        &mut stdin,
        r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#,
    );
    let escaped = text
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    let did_open = format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"{uri}","languageId":"henosis","version":1,"text":"{escaped}"}}}}}}"#
    );
    send(&mut stdin, &did_open);

    let byte = text.find(needle).expect("测试文本里没有 definition 目标名");
    let line = text[..byte].matches('\n').count();
    let line_start = text[..byte].rfind('\n').map(|index| index + 1).unwrap_or(0);
    let character = text[line_start..byte].chars().count();
    let definition = format!(
        r#"{{"jsonrpc":"2.0","id":2,"method":"textDocument/definition","params":{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":{line},"character":{character}}}}}}}"#
    );
    send(&mut stdin, &definition);
    let response = loop {
        let message = read_one(&mut reader);
        assert!(!message.is_empty(), "LSP 在 definition 响应前关闭了输出");
        if message.contains("\"id\":2") {
            break message;
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    response
}

#[test]
fn lsp_definition_skips_manifest_error_instead_of_falling_back_to_lib_root() {
    let root = scratch("lspbadgraph");
    let app = root.join("app");
    write(
        &app.join("henosis.toml"),
        concat!(
            "[project]\nname = \"app\"\nentry = \"src/main.henosis\"\nsource = \"src\"\n",
            "[dependencies.remote]\nowner = \"acme\"\ngit = \"https://example.invalid/remote.git\"\n",
        ),
    );
    let text = "import @acme/remote\n\nfn main() {\n    print(remote_fn())\n}\n";
    let main = app.join("src/main.henosis");
    write(&main, text);
    // 旧 for_file 吞掉包图错误后，会退回没有包上下文的 Resolver，再从 HENOSIS_LIB
    // 命中这个同名文件并给出一个 definition——修复后必须返回 null。
    write(
        &root.join("lib/acme/remote.henosis"),
        "fn remote_fn() -> Integer => 1\n",
    );
    let response = lsp_definition_response(&app, &root.join("lib"), &main, text, "remote_fn");
    let parsed = henosis::json::parse(&response).expect("definition 响应不是合法 JSON");
    assert!(
        matches!(parsed.get("result"), Some(henosis::json::Json::Null)),
        "清单有错时 definition 应返回 null（不走旧 lib 兜底）：{response}"
    );
    let _ = fs::remove_dir_all(&root);
}
