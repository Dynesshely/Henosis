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
