//! Map 值泛化后的四路一致性：解释器 / check / C 后端 / LLVM 后端。
//!
//! 值可以是任意标量或记录（见 docs/stdlib/core/map.md）；这里逐个种类把
//! 编译产物的 stdout 与解释器逐字节比对，并确认 check 侧不再报错。

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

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
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn runtime_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cbackend_runtime.c")
}

/// 本次调用独占的临时目录（pid + 计数器，见 `tests/common/mod.rs`）。
fn out_dir() -> common::ScratchDir {
    common::ScratchDir::new("map-generic")
}

/// Json 作 Map 值（由 `json_as_map_value_matches_three_way` 使用；task-56 之后已转绿）。
const JSON_MAP_PROGRAM: &str = r#"let payload: Json = Json.of(1)
let m: Map<Text, Json> = { "a": payload }
print(m)
print(m.get(key: "a") ?? Json.Constants.Null)
print(m.set(key: "b", value: Json.of("x")))
"#;

/// 每个用例覆盖一种值类型 + 文档承诺的方法组合。
fn programs() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "integer",
            r#"let m: Map<Text, Integer> = { "a": 1, "b": 2 }
print(m)
print(m.length)
print(m.get(key: "a") ?? 0)
print(m.get(key: "zzz") ?? -1)
print(m.has(key: "b"))
print(m.has(key: "zzz"))
print(m.set(key: "c", value: 3))
print(m)
print(m.remove(key: "a"))
print(m)
print(m.keys())
print(m.values())
print(m.entries())
print(Map.from(m.entries()))
for entry in m.entries() {
    print("{entry.key} = {entry.value}")
}
"#,
        ),
        (
            "text",
            r#"let m: Map<Text, Text> = { "a": "x", "b": "y" }
print(m)
print(m.get(key: "a") ?? "-")
print(m.values())
print(m.mapValues(v => v.to(.upper)))
print(m)
print(m.remove(key: "zzz"))
"#,
        ),
        (
            "number",
            r#"let m: Map<Text, Number> = { "pi": 3.5, "e": 2.5 }
print(m)
print(m.get(key: "pi") ?? 0.0)
print(m.set(key: "phi", value: 1.5))
print(m.mapValues(v => v * 2.0))
"#,
        ),
        (
            "boolean",
            r#"let m: Map<Text, Boolean> = { "on": true, "off": false }
print(m)
print(m.get(key: "on") ?? false)
print(m.has(key: "off"))
print(m.set(key: "maybe", value: true))
print(m.mapValues(v => v))
"#,
        ),
        (
            "record",
            r#"record User {
  name: Text
  age: Integer
}
let m: Map<Text, User> = { "u1": User(name: "ada", age: 30) }
print(m)
let u = m.get(key: "u1") ?? User(name: "none", age: 0)
print(u.name)
print(u.age)
print(m.get(key: "u1") ?? User(name: "none", age: 0))
for entry in m.entries() {
    print("{entry.key}")
    print(entry.value.name)
}
print(m.mapValues(x => x.name))
let more = m.set(key: "u2", value: User(name: "grace", age: 36))
print(more)
print(m)
"#,
        ),
        // "json" 不进这个共享列表：它的 `print(m)` 形态由 `json_as_map_value_matches_three_way`
        // 单独覆盖（那条曾经因 task-56 的两条 Json 缺口标 `#[ignore]`，现已转绿）。
        // 单独列的原因不是 Map，而是 Json 这一侧：`Json.of(…)` 的内建分派与
        // `Json.Constants.Null` 的 MIR 表示。
        (
            "roundtrip",
            r#"let es = [MapEntry(key: "x", value: 1), MapEntry(key: "y", value: 9), MapEntry(key: "x", value: 2)]
let m = Map.from(es)
print(m)
print(m.get(key: "x") ?? 0)
print(Map.from(m.entries()))
let back = Map.from(m.entries())
print(back.get(key: "y") ?? 0)
"#,
        ),
    ]
}

fn check_errors(src: &str) -> Vec<String> {
    let result = henosis::parser::parse(src);
    let table = henosis::symbols::collect(&result.root);
    henosis::check::check(&result.root, &table)
        .into_iter()
        .map(|error| error.message)
        .collect()
}

fn run_c(name: &str, src: &str) -> Result<String, String> {
    let mir = henosis::lower::lower_source(src).map_err(|error| error.to_string())?;
    let code = henosis::ir_to_c::compile(&mir)?;
    let dir = out_dir();
    let c_path = dir.join(format!("{name}.c"));
    let exe_path = dir.join(format!("{name}-c{}", std::env::consts::EXE_SUFFIX));
    fs::write(&c_path, &code).map_err(|e| e.to_string())?;
    // 用到原生模块（Json 值）时要链接内嵌的 henosis-rt；
    // 判据来自 `henosis::rt`，与 `henosis build` 同一份。
    let uses_native =
        henosis::rt::needs_native_module(&code) || henosis::rt::needs_native_lib(&code);
    let native = if uses_native {
        match henosis::rt::link_support(&compiler_name()) {
            Ok(lib) => Some(lib),
            Err(message) => return Err(format!("跳过（原生运行库不可用）: {message}")),
        }
    } else {
        None
    };
    let mut build = Command::new(compiler_name());
    build.arg("-O2").arg("-o").arg(&exe_path).arg(&c_path).arg("-lm");
    if let Some(native) = &native {
        build.args(&native.args);
    }
    let build = build.output().map_err(|e| e.to_string())?;
    if !build.status.success() {
        return Err(format!(
            "C 编译失败: {}",
            String::from_utf8_lossy(&build.stderr)
        ));
    }
    let run = Command::new(&exe_path).output().map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&run.stdout).to_string())
}

fn run_llvm(name: &str, src: &str) -> Result<String, String> {
    let mir = henosis::lower::lower_source(src).map_err(|error| error.to_string())?;
    let ir = henosis::ir_to_llvm::compile(&mir)?;
    let dir = out_dir();
    let ll_path = dir.join(format!("{name}.ll"));
    let obj_path = dir.join(format!("{name}.o"));
    let exe_path = dir.join(format!("{name}-llvm{}", std::env::consts::EXE_SUFFIX));
    fs::write(&ll_path, &ir).map_err(|e| e.to_string())?;
    let object = Command::new(compiler_name())
        .arg("-O2")
        .arg("-c")
        .arg(&ll_path)
        .arg("-o")
        .arg(&obj_path)
        .output()
        .map_err(|e| e.to_string())?;
    if !object.status.success() {
        return Err(format!(
            "clang 编译 IR 失败: {}",
            String::from_utf8_lossy(&object.stderr)
        ));
    }
    let uses_native_module = henosis::rt::needs_native_module(&ir);
    let native = if henosis::rt::needs_native_lib(&ir) || uses_native_module {
        match henosis::rt::link_support(&compiler_name()) {
            Ok(lib) => Some(lib),
            Err(message) => return Err(format!("跳过（原生运行库不可用）: {message}")),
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
        link.arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cbackend_native.c"));
    }
    link.arg("-lm");
    if let Some(native) = &native {
        link.args(&native.args);
    }
    let link = link.output().map_err(|e| e.to_string())?;
    if !link.status.success() {
        return Err(format!(
            "链接失败: {}",
            String::from_utf8_lossy(&link.stderr)
        ));
    }
    let run = Command::new(&exe_path).output().map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&run.stdout).to_string())
}

#[test]
fn check_accepts_documented_map_methods() {
    for (name, src) in programs() {
        let errors = check_errors(src);
        assert!(errors.is_empty(), "{name} 的 check 诊断: {errors:?}");
    }
}

#[test]
fn c_backend_matches_interpreter() {
    if !have_compiler() {
        eprintln!("跳过：找不到 C 编译器（可用 HENOSIS_CC 指定）");
        return;
    }
    let mut mismatched = Vec::new();
    for (name, src) in programs() {
        let expected = henosis::eval::run(src)
            .unwrap_or_else(|e| panic!("{name} 解释器失败: {}", e.message));
        match run_c(name, src) {
            Ok(actual) if actual == expected => {}
            Ok(actual) => mismatched.push(format!(
                "{name}: 输出不一致\n  解释器: {expected:?}\n  C 后端: {actual:?}"
            )),
            Err(message) => mismatched.push(format!("{name}: {message}")),
        }
    }
    assert!(mismatched.is_empty(), "{}", mismatched.join("\n\n"));
}

/// Json 作 Map 值：阻塞点从来**不在 Map**，而在 task-56 的两条 Json 缺口——
/// `Json.of(…)` 的内建分派与 `Json.Constants.Null` 的 MIR 表示（后端侧还要会按
/// `hi_val` 标签 6 拆出 Json 句柄）。两条都补齐后这条同时跑通解释器 / C / LLVM 三路。
///
/// 顺带守住了 `Map<Text, Json>` 的 **V 判决**：`param_ctype` 对「不是记录 / 类的具名
/// 类型」一律落 `hi_int`，Json 若走那条就会按整数装箱（打印出 1、取值取到指针低位）。
/// 两个后端的 V 都必须走共享的 `MapValueKind` 判决。
#[test]
fn json_as_map_value_matches_three_way() {
    let src = JSON_MAP_PROGRAM;
    let expected = henosis::eval::run(src)
        .unwrap_or_else(|e| panic!("json 解释器失败: {}", e.message));
    if !have_compiler() {
        eprintln!("跳过：找不到 C 编译器（可用 HENOSIS_CC 指定）");
        return;
    }
    let mut problems = Vec::new();
    match run_c("json", src) {
        Ok(actual) if actual == expected => {}
        Ok(actual) => problems.push(format!(
            "C 后端输出不一致\n  解释器: {expected:?}\n  C 后端: {actual:?}"
        )),
        Err(message) => problems.push(format!("C 后端: {message}")),
    }
    match run_llvm("json", src) {
        Ok(actual) if actual == expected => {}
        Ok(actual) => problems.push(format!(
            "LLVM 后端输出不一致\n  解释器: {expected:?}\n  LLVM 后端: {actual:?}"
        )),
        Err(message) => problems.push(format!("LLVM 后端: {message}")),
    }
    assert!(problems.is_empty(), "{}", problems.join("\n\n"));
}

#[test]
fn llvm_backend_matches_interpreter() {
    if !have_compiler() {
        eprintln!("跳过：找不到 C 编译器（可用 HENOSIS_CC 指定）");
        return;
    }
    let mut mismatched = Vec::new();
    for (name, src) in programs() {
        let expected = henosis::eval::run(src)
            .unwrap_or_else(|e| panic!("{name} 解释器失败: {}", e.message));
        match run_llvm(name, src) {
            Ok(actual) if actual == expected => {}
            Ok(actual) => mismatched.push(format!(
                "{name}: 输出不一致\n  解释器: {expected:?}\n  LLVM 后端: {actual:?}"
            )),
            Err(message) => mismatched.push(format!("{name}: {message}")),
        }
    }
    assert!(mismatched.is_empty(), "{}", mismatched.join("\n\n"));
}
