//! LLVM 后端的验收：**编译产物的输出必须与解释器逐字节一致**。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn runnable_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/runnable")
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

fn have_clang() -> bool {
    Command::new(compiler_name())
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn runtime_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cbackend_runtime.c")
}

#[test]
fn llvm_output_matches_interpreter() {
    if !have_clang() {
        eprintln!("跳过：找不到 clang");
        return;
    }
    let dir = runnable_dir();
    let out_dir = std::env::temp_dir().join("henosis-llvm");
    let _ = fs::create_dir_all(&out_dir);

    let mut programs: Vec<PathBuf> = fs::read_dir(&dir)
        .expect("缺少 examples/runnable")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "henosis"))
        .collect();
    programs.sort();

    let mut checked = 0;
    let mut mismatched = Vec::new();
    for program in programs {
        let src = fs::read_to_string(&program).unwrap();
        let Ok(expected) = henosis::eval::run(&src) else {
            continue;
        };
        let Ok(ir) = henosis::llvm::compile(&src) else {
            continue;
        };
        let stem = program.file_stem().unwrap().to_string_lossy().to_string();
        let ll_path = out_dir.join(format!("{stem}.ll"));
        let obj_path = out_dir.join(format!("{stem}.o"));
        let exe_path = out_dir.join(format!("{stem}{}", std::env::consts::EXE_SUFFIX));
        fs::write(&ll_path, &ir).unwrap();

        let object = Command::new(compiler_name())
            .arg("-O2")
            .arg("-c")
            .arg(&ll_path)
            .arg("-o")
            .arg(&obj_path)
            .output()
            .unwrap();
        if !object.status.success() {
            mismatched.push(format!("{stem}: clang 编译 IR 失败\n{}", String::from_utf8_lossy(&object.stderr)));
            continue;
        }
        // 用到原生运行时（时间 / 正则 / JSON）的产物还需要链接内嵌的 henosis-rt；
        // Regex / JSON 的适配层是独立的 C 文件，用到时才参与链接。
        let uses_native_module = ir.contains("@hi_regex_")
            || ir.contains("@hi_json_")
            || ir.contains("@hi_native_");
        let native = if ir.contains("@rt_time_") || uses_native_module {
            match henosis::rt::link_support(&compiler_name()) {
                Ok(lib) => Some(lib),
                Err(message) => {
                    eprintln!("跳过 {stem}: {message}");
                    continue;
                }
            }
        } else {
            None
        };
        let mut link = Command::new(compiler_name());
        link.arg("-O2")
            .arg("-o")
            .arg(&exe_path)
            .arg(&obj_path)
            .arg(runtime_path());
        if uses_native_module {
            link.arg(
                Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cbackend_native.c"),
            );
        }
        link.arg("-lm");
        if let Some(native) = &native {
            link.args(&native.args);
        }
        let link = link.output().unwrap();
        if !link.status.success() {
            mismatched.push(format!("{stem}: 链接失败\n{}", String::from_utf8_lossy(&link.stderr)));
            continue;
        }
        let run = Command::new(&exe_path).output().unwrap();
        let actual = String::from_utf8_lossy(&run.stdout).to_string();
        checked += 1;
        if actual != expected {
            mismatched.push(format!("{stem}: 输出不一致\n  解释器: {expected:?}\n  LLVM: {actual:?}"));
        }
    }

    assert!(mismatched.is_empty(), "{}", mismatched.join("\n\n"));
    eprintln!("LLVM 后端校验了 {checked} 个用例");
}

/// 每个 `define` 之后、第一个非入口标签之前才允许出现 `alloca`。
///
/// 这就是栈溢出的根因约束：alloca 落在循环 / 分支块里时，每执行一次就再要一块栈
/// （clang -O0 不做 mem2reg，--opt=0 的产物会在 dfs / 筛法这类循环里把 8MB 栈吃光，
/// 退出码 0xC00000FD）。所以这里对**整份 IR**做位置断言，而不是只看某几个函数。
fn assert_allocas_only_in_entry(ir: &str) {
    let mut inside_define = false;
    let mut block = String::new();
    for (index, line) in ir.lines().enumerate() {
        let text = line.trim();
        if text.starts_with("define ") && text.ends_with('{') {
            inside_define = true;
            block.clear();
            continue;
        }
        if inside_define && text == "}" {
            inside_define = false;
            block.clear();
            continue;
        }
        if !inside_define {
            continue;
        }
        if let Some(label) = text.strip_suffix(':') {
            if !label.is_empty() && !label.starts_with(';') && !label.contains(' ') {
                block = label.to_string();
                continue;
            }
        }
        if text.contains(" = alloca ") {
            assert_eq!(
                block,
                "entry",
                "第 {} 行的 alloca 落在 {block} 块里（只允许在 entry 块）：\n{line}",
                index + 1
            );
        }
    }
}

/// 循环 / 分支里的临时量必须提到入口块：否则每轮迭代涨一次栈。
#[test]
fn every_alloca_lives_in_the_entry_block() {
    let sources: [&str; 6] = [
        // 欧拉筛：内层 while 里的 var j（就是 0xC00000FD 的复现形状）
        "fn sieve(n: Integer) -> Integer {\n    var composite = [ ... (n + 1) ] filled with false\n    var count = 0\n    for i in 2...n {\n        var j = 0 then while j < 3 {\n            composite[j] = true\n            j += 1\n        }\n        count += 1\n    }\n    count\n}\nprint(sieve(10))\n",
        // 列表 / 区间 for、MapEntry 迭代、分区循环
        "let xs = [1, 2, 3]\nfor i, x in xs { print(i + x) }\nfor i in 0...3 { print(i) }\nfor p, y in xs with 2 parts { print(p + y) }\n",
        // Map 的 entries / values / for 迭代
        "let m: Map<Text, Integer> = { \"a\": 1 }\nfor e in m.entries() { print(e.key) }\nfor v in m.values() { print(v) }\nprint(m)\n",
        // 结果解构（switch 的绑定槽）
        "switch Integer.parse(\"12\") {\n    Ok(v) => print(v)\n    Err(e) => print(e.message())\n}\n",
        // 时间 / 数学出参调用
        "let t = DateTime.now()\nprint(t.unixMillis())\nprint(t.add(Duration.seconds(1)).toDate())\nprint(Math.sqrt(16.0))\n",
        // 字符串插值 + 列表打印 + 记录打印（临时槽都在循环里）
        "record User {\n    name: Text\n}\nlet users = [User(name: \"a\"), User(name: \"b\")]\nfor u in users { print(\"user={u.name}\") }\nprint(users)\n",
    ];
    let mut checked = 0;
    for src in sources {
        let Ok(ir) = henosis::llvm::compile(src) else {
            continue;
        };
        assert!(ir.contains("alloca "), "用例没有生成任何 alloca：\n{ir}");
        assert_allocas_only_in_entry(&ir);
        checked += 1;
    }
    assert!(checked >= 4, "只校验了 {checked} 个用例，覆盖不足");
}

/// 整个 examples/runnable 的产物同样要满足入口块约束（覆盖率基线的另一半）。
#[test]
fn runnable_programs_keep_allocas_in_the_entry_block() {
    let dir = runnable_dir();
    let mut checked = 0;
    for entry in fs::read_dir(&dir)
        .expect("缺少 examples/runnable")
        .flatten()
    {
        let path = entry.path();
        if path.extension().is_some_and(|e| e != "henosis") {
            continue;
        }
        let src = fs::read_to_string(&path).unwrap();
        let Ok(ir) = henosis::llvm::compile(&src) else {
            continue;
        };
        assert_allocas_only_in_entry(&ir);
        checked += 1;
    }
    assert!(checked >= 30, "只校验了 {checked} 个 runnable 用例");
}

/// 入口块共用一块 temps 缓冲时，同一函数里两次格式化不能互相覆盖。
///
/// 回归：把 toIso() 的 [64 x i8] 提到入口块后，函数里只有一个缓冲，
/// 第二次格式化会把第一次的结果改掉（C 后端的 hi_time_format 用 static pool[8]
/// 轮转就是为了避开这一点）。修法是把文本拷进运行时的轮转池再返回。
#[test]
fn formatted_time_texts_do_not_clobber_each_other() {
    if !have_clang() {
        eprintln!("跳过：找不到 clang");
        return;
    }
    let src = "record Holder {\n    name: Text\n}\nlet base = DateTime.fromUnix(0)\nvar h0 = Holder(name: \"x\")\nvar h1 = Holder(name: \"y\")\nvar i = 0\nwhile i < 2 {\n    let s = base.add(Duration.seconds(i)).toIso()\n    if i == 0 {\n        h0 = Holder(name: s)\n    } else {\n        h1 = Holder(name: s)\n    }\n    i += 1\n}\nprint(h0.name)\nprint(h1.name)\n";
    let expected = henosis::eval::run(src).expect("解释器执行失败");
    let ir = henosis::llvm::compile(src).expect("LLVM 代码生成失败");
    let dir = std::env::temp_dir().join("henosis-llvm-time-alias");
    let _ = fs::create_dir_all(&dir);
    let ll_path = dir.join("alias.ll");
    let exe_path = dir.join(format!("alias{}", std::env::consts::EXE_SUFFIX));
    fs::write(&ll_path, &ir).unwrap();
    let native = henosis::rt::link_support(&compiler_name()).ok();
    let mut link = Command::new(compiler_name());
    link.arg("-O0")
        .arg("-o")
        .arg(&exe_path)
        .arg(&ll_path)
        .arg(runtime_path())
        .arg("-lm");
    if let Some(native) = &native {
        link.args(&native.args);
    }
    let built = link.output().unwrap();
    assert!(
        built.status.success(),
        "clang 链接失败（-O0）：\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let run = Command::new(&exe_path).output().unwrap();
    let actual = String::from_utf8_lossy(&run.stdout).to_string();
    assert_eq!(
        actual, expected,
        "-O0 产物里两次格式化的结果互相覆盖了：\n{ir}"
    );
}

/// 覆盖率基线：LLVM 后端能编译的用例数不得下降。
#[test]
fn llvm_coverage_baseline() {
    const BASELINE: usize = 30;
    let dir = runnable_dir();
    let mut supported = 0;
    for entry in fs::read_dir(&dir).expect("缺少 examples/runnable").flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e != "henosis") {
            continue;
        }
        let src = fs::read_to_string(&path).unwrap();
        if henosis::llvm::compile(&src).is_ok() {
            supported += 1;
        }
    }
    assert!(supported >= BASELINE, "LLVM 后端可编译用例从 {BASELINE} 掉到 {supported}");
}
