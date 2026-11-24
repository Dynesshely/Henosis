//! C 后端的唯一真理标准：**编译产物的输出必须与解释器逐字节一致**。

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

fn have_c_compiler() -> bool {
    Command::new(compiler_name())
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[test]
fn compiled_output_matches_interpreter() {
    if !have_c_compiler() {
        eprintln!("跳过：找不到 C 编译器（可用 HENOSIS_CC 指定）");
        return;
    }
    let dir = runnable_dir();
    let out_dir = std::env::temp_dir().join("henosis-cbackend");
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
        let Ok(code) = henosis::cbackend::compile(&src) else {
            continue;
        };
        let stem = program.file_stem().unwrap().to_string_lossy().to_string();
        let c_path = out_dir.join(format!("{stem}.c"));
        let exe_path = out_dir.join(format!("{stem}{}", std::env::consts::EXE_SUFFIX));
        fs::write(&c_path, &code).unwrap();

        // 用到原生运行时（时间 / 正则 / JSON）的产物还需要链接内嵌的 henosis-rt；
        // 没有可用库时跳过该用例并说明原因。
        let native = if code.contains("rt_time_")
            || code.contains("rt_regex_")
            || code.contains("rt_json_")
        {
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
        let mut build = Command::new(compiler_name());
        build.arg("-O2").arg("-o").arg(&exe_path).arg(&c_path);
        if let Some(native) = &native {
            build.args(&native.args);
        }
        let build = build.output().unwrap();
        if !build.status.success() {
            mismatched.push(format!("{stem}: C 编译失败\n{}", String::from_utf8_lossy(&build.stderr)));
            continue;
        }
        let run = Command::new(&exe_path).output().unwrap();
        let actual = String::from_utf8_lossy(&run.stdout).to_string();
        checked += 1;
        if actual != expected {
            mismatched.push(format!(
                "{stem}: 输出不一致\n  解释器: {expected:?}\n  编译后: {actual:?}"
            ));
        }
    }

    assert!(mismatched.is_empty(), "{}", mismatched.join("\n\n"));
    eprintln!("C 后端校验了 {checked} 个用例");
}

/// 覆盖率基线：后端能编译的用例数不得下降。
#[test]
fn cbackend_coverage_baseline() {
    const BASELINE: usize = 28;
    let dir = runnable_dir();
    let mut supported = 0;
    for entry in fs::read_dir(&dir).expect("缺少 examples/runnable").flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e != "henosis") {
            continue;
        }
        let src = fs::read_to_string(&path).unwrap();
        if henosis::cbackend::compile(&src).is_ok() {
            supported += 1;
        }
    }
    assert!(supported >= BASELINE, "C 后端可编译用例从 {BASELINE} 掉到 {supported}");
}
