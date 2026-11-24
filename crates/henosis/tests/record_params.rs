//! record / class 作函数参数与返回值：解释器、C 后端、LLVM 后端三路必须逐字节一致。
//!
//! 每条用例同时断言两侧后端的**生成文本**（签名与字段访问）和**运行输出**，
//! 避免只测一侧。找不到 C 编译器时跳过编译运行，但仍校验生成文本。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Case {
    name: &'static str,
    source: &'static str,
    expected: &'static str,
    c_needles: &'static [&'static str],
    llvm_needles: &'static [&'static str],
}

fn cases() -> Vec<Case> {
    vec![
        Case {
            name: "record-param",
            source: "record User {\n    name: Text\n    age: Integer\n}\nfn hi(u: User) -> Text => u.name\nlet u = User(name: \"ada\", age: 36)\nprint(hi(u))\n",
            expected: "ada\n",
            c_needles: &["const char* hi(User u);", "return u.name;"],
            llvm_needles: &[
                "define i8* @hi(%User* %u.arg) {",
                "getelementptr %User, %User* %u.arg, i32 0, i32 0",
            ],
        },
        Case {
            name: "record-return",
            source: "record User {\n    name: Text\n    age: Integer\n}\nfn make(n: Text) -> User => User(name: n, age: 7)\nlet u = make(\"bob\")\nprint(u.name)\nprint(u.age)\n",
            expected: "bob\n7\n",
            c_needles: &["User make(const char* n);", "User u = make(\"bob\");"],
            llvm_needles: &["define %User @make(i8* %n.arg) {", "%u.slot = alloca %User"],
        },
        Case {
            name: "class-param",
            source: "class Box(let n: Integer) {\n    fn get() -> Integer => n\n}\nfn bump(b: Box) -> Integer => b.get() + 1\nlet b = Box(n: 4)\nprint(bump(b))\n",
            expected: "5\n",
            c_needles: &["hi_int bump(hi_cls_Box b);", "hi_cls_Box_get(b)"],
            llvm_needles: &[
                "define i64 @bump(%hi_cls_Box* %b.arg) {",
                "define i64 @hi_cls_Box_get(%hi_cls_Box* %self) {",
            ],
        },
        Case {
            name: "class-return",
            source: "class Box(let n: Integer) {\n    fn get() -> Integer => n\n}\nfn make(v: Integer) -> Box => Box(n: v)\nlet b = make(6)\nprint(b.get())\n",
            expected: "6\n",
            c_needles: &["hi_cls_Box make(hi_int v);", "hi_cls_Box b = make(6);"],
            llvm_needles: &["define %hi_cls_Box @make(i64 %v.arg) {"],
        },
        Case {
            name: "list-record-field",
            source: "record User {\n    name: Text\n}\nlet users = [User(name: \"a\"), User(name: \"b\")]\nprint(users[0].name)\n",
            expected: "a\n",
            c_needles: &["hi_rlist users = hi_rlist_from(2", "hi_rlist_get(users, 0)"],
            llvm_needles: &[
                "%hi_rlist = type { i64, i8** }",
                "%users.slot = alloca %hi_rlist",
                "getelementptr i8*, i8**",
            ],
        },
        Case {
            name: "record-list-param",
            source: "record User {\n    name: Text\n}\nfn first_name(users: List<User>) -> Text => users[0].name\nlet users = [User(name: \"a\"), User(name: \"b\")]\nprint(first_name(users))\n",
            expected: "a\n",
            // 标识符编码（names.rs）：first_name -> first__name，users 不变
        c_needles: &["const char* first__name(hi_rlist users);", "hi_rlist_get(users, 0)"],
            llvm_needles: &[
                "define i8* @first__name(%hi_rlist %users.arg) {",
                "getelementptr %hi_rlist, %hi_rlist* %users.slot",
            ],
        },
        Case {
            name: "record-list-return",
            source: "record User {\n    name: Text\n}\nfn make() -> List<User> => [User(name: \"x\")]\nlet users = make()\nprint(users[0].name)\n",
            expected: "x\n",
            c_needles: &["hi_rlist make();", "hi_rlist users = make();"],
            llvm_needles: &[
                "define %hi_rlist @make() {",
                "%users.slot = alloca %hi_rlist",
            ],
        },
        Case {
            name: "nullable-record-param",
            source: "record User {\n    name: Text\n}\nfn hi(u: User?) -> Text => u.name\nlet u = User(name: \"ada\")\nprint(hi(u))\n",
            expected: "ada\n",
            c_needles: &["const char* hi(User u);"],
            llvm_needles: &["define i8* @hi(%User* %u.arg) {"],
        },
        Case {
            name: "field-let-type",
            source: "record User {\n    name: Text\n    age: Integer\n}\nlet u = User(name: \"ada\", age: 36)\nlet f = u.name\nprint(f)\n",
            expected: "ada\n",
            c_needles: &["const char* f = u.name;"],
            llvm_needles: &["%f.slot = alloca i8*"],
        },
    ]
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

fn have_compiler(compiler: &str) -> bool {
    Command::new(compiler)
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn runtime_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cbackend_runtime.c")
}

fn run_binary(path: &Path) -> Result<String, String> {
    match Command::new(path).output() {
        Ok(output) => Ok(String::from_utf8_lossy(&output.stdout).to_string()),
        Err(error) => Err(format!("无法运行 {}: {error}", path.display())),
    }
}

/// 编译并运行 C 产物，输出与解释器逐字节比较。
fn check_c(
    compiler: &str,
    dir: &Path,
    case: &Case,
    code: &str,
    failures: &mut Vec<String>,
) {
    let c_path = dir.join(format!("{}.c", case.name));
    let exe_path = dir.join(format!("{}{}", case.name, std::env::consts::EXE_SUFFIX));
    if let Err(error) = fs::write(&c_path, code) {
        failures.push(format!("{}: 写入 C 失败: {error}", case.name));
        return;
    }
    let build = Command::new(compiler)
        .arg("-O2")
        .arg("-o")
        .arg(&exe_path)
        .arg(&c_path)
        .output();
    match build {
        Ok(output) if output.status.success() => {}
        Ok(output) => {
            failures.push(format!(
                "{}: C 编译失败\n{}",
                case.name,
                String::from_utf8_lossy(&output.stderr)
            ));
            return;
        }
        Err(error) => {
            failures.push(format!("{}: 无法调用 {compiler}: {error}", case.name));
            return;
        }
    }
    match run_binary(&exe_path) {
        Ok(actual) if actual == case.expected => {}
        Ok(actual) => failures.push(format!(
            "{}: C 输出 {}，期望 {}",
            case.name,
            actual.escape_debug(),
            case.expected.escape_debug()
        )),
        Err(error) => failures.push(format!("{}: {error}", case.name)),
    }
}

/// 编译并运行 LLVM 产物（.ll → .o → 链接运行时），输出与解释器逐字节比较。
fn check_llvm(
    compiler: &str,
    dir: &Path,
    case: &Case,
    ir: &str,
    failures: &mut Vec<String>,
) {
    let ll_path = dir.join(format!("{}.ll", case.name));
    let obj_path = dir.join(format!("{}.o", case.name));
    let exe_path = dir.join(format!("{}-llvm{}", case.name, std::env::consts::EXE_SUFFIX));
    if let Err(error) = fs::write(&ll_path, ir) {
        failures.push(format!("{}: 写入 IR 失败: {error}", case.name));
        return;
    }
    let object = Command::new(compiler)
        .arg("-O2")
        .arg("-c")
        .arg(&ll_path)
        .arg("-o")
        .arg(&obj_path)
        .output();
    match object {
        Ok(output) if output.status.success() => {}
        Ok(output) => {
            failures.push(format!(
                "{}: clang 编译 IR 失败\n{}",
                case.name,
                String::from_utf8_lossy(&output.stderr)
            ));
            return;
        }
        Err(error) => {
            failures.push(format!("{}: 无法调用 {compiler}: {error}", case.name));
            return;
        }
    }
    let link = Command::new(compiler)
        .arg("-O2")
        .arg("-o")
        .arg(&exe_path)
        .arg(&obj_path)
        .arg(runtime_path())
        .arg("-lm")
        .output();
    match link {
        Ok(output) if output.status.success() => {}
        Ok(output) => {
            failures.push(format!(
                "{}: LLVM 链接失败\n{}",
                case.name,
                String::from_utf8_lossy(&output.stderr)
            ));
            return;
        }
        Err(error) => {
            failures.push(format!("{}: 无法调用 {compiler}: {error}", case.name));
            return;
        }
    }
    match run_binary(&exe_path) {
        Ok(actual) if actual == case.expected => {}
        Ok(actual) => failures.push(format!(
            "{}: LLVM 输出 {}，期望 {}",
            case.name,
            actual.escape_debug(),
            case.expected.escape_debug()
        )),
        Err(error) => failures.push(format!("{}: {error}", case.name)),
    }
}

#[test]
fn record_parameters_match_interpreter_on_both_backends() {
    let dir = std::env::temp_dir().join("henosis-record-params");
    let _ = fs::create_dir_all(&dir);
    let compiler = compiler_name();
    let can_build = have_compiler(&compiler);
    if !can_build {
        eprintln!("跳过编译运行：找不到 C 编译器（可用 HENOSIS_CC 指定），仍校验生成文本");
    }

    let mut failures: Vec<String> = Vec::new();
    let mut checked = 0;
    for case in cases() {
        match henosis::eval::run(case.source) {
            Ok(actual) if actual == case.expected => {}
            Ok(actual) => failures.push(format!(
                "{}: 解释器输出 {}，期望 {}",
                case.name,
                actual.escape_debug(),
                case.expected.escape_debug()
            )),
            Err(error) => {
                failures.push(format!(
                    "{}: 解释器运行失败（第 {} 行）: {}",
                    case.name, error.line, error.message
                ));
                continue;
            }
        }

        match henosis::cbackend::compile(case.source) {
            Ok(code) => {
                for needle in case.c_needles {
                    if !code.contains(needle) {
                        failures.push(format!(
                            "{}: C 产物里找不到 {needle:?}",
                            case.name
                        ));
                    }
                }
                if can_build {
                    check_c(&compiler, &dir, &case, &code, &mut failures);
                }
            }
            Err(error) => failures.push(format!("{}: C 代码生成失败: {error}", case.name)),
        }

        match henosis::llvm::compile(case.source) {
            Ok(ir) => {
                for needle in case.llvm_needles {
                    if !ir.contains(needle) {
                        failures.push(format!(
                            "{}: LLVM 产物里找不到 {needle:?}",
                            case.name
                        ));
                    }
                }
                if can_build {
                    check_llvm(&compiler, &dir, &case, &ir, &mut failures);
                }
            }
            Err(error) => failures.push(format!("{}: LLVM 代码生成失败: {error}", case.name)),
        }
        checked += 1;
    }

    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
    eprintln!("record/class 参数三路一致性：校验了 {checked} 个用例");
}
