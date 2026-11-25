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
