//! `Result` 记录载荷在 **LLVM 一侧**的验收（只开 LLVM 腿）。
//!
//! `result_record.rs` 是三路（解释器 / C / LLVM）对比，其中 9 条因 `ir_to_c` 与
//! `ir_to_llvm` 的历史缺口被 `#[ignore]`。LLVM 侧的四项（`Value::Match`、
//! `JsonError` 的 path / position / message()、带目标记录的 `Json.parse`、
//! `Ok(记录)` 装箱）补齐之后，这里用同一批程序只跑 LLVM 腿，
//! 把「LLVM 侧能过到哪」单独钉住——C 侧的 `#[ignore]` 归 `ir_to_c` 的会话维护，
//! 两个后端的进度因此互不遮挡。
//!
//! 期望值一律等于解释器输出（与三路测试同一口径）。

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
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn runtime_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cbackend_runtime.c")
}

fn native_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cbackend_native.c")
}

fn out_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("henosis-result-record-llvm-{name}"));
    let _ = fs::create_dir_all(&dir);
    dir
}

fn interpreter(src: &str) -> String {
    henosis::eval::run(src).unwrap_or_else(|error| format!("{}:{}\n", error.line, error.message))
}

fn run_llvm(src: &str, tag: &str) -> Option<String> {
    if !have_compiler() {
        return None;
    }
    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    let ir = henosis::ir_to_llvm::compile(&mir).expect("LLVM 后端编译失败");
    let dir = out_dir(tag);
    let ll_path = dir.join("main.ll");
    let obj_path = dir.join("main.o");
    let exe_path = dir.join(format!("main{}", std::env::consts::EXE_SUFFIX));
    fs::write(&ll_path, &ir).unwrap();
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
        "clang 编译 IR 失败（{tag}）：{}",
        String::from_utf8_lossy(&object.stderr)
    );
    // `hi_result_record_box` 定义在 cbackend_native.c 里（`Ok(记录)` 的装箱入口），
    // 所以「只有 Ok(记录) 的产物」同样要链接 native 模块。
    let uses_native_module = ir.contains("@hi_json_")
        || ir.contains("@hi_regex_")
        || ir.contains("@hi_native_")
        || ir.contains("@hi_result_record_box");
    let native = if uses_native_module {
        match henosis::rt::link_support(&compiler_name()) {
            Ok(lib) => Some(lib),
            Err(message) => {
                eprintln!("跳过 LLVM {tag}: {message}");
                return None;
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
        link.arg(native_path());
    }
    link.arg("-lm");
    if let Some(native) = &native {
        link.args(&native.args);
    }
    let link = link.output().unwrap();
    assert!(
        link.status.success(),
        "链接失败（{tag}）：{}",
        String::from_utf8_lossy(&link.stderr)
    );
    let run = Command::new(&exe_path).output().unwrap();
    let mut text = String::from_utf8_lossy(&run.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&run.stderr));
    Some(text)
}

/// 解释器（基准）与 LLVM 双路对比：期望值必须同时等于两边。
fn assert_llvm_three_way(src: &str, expected: &str, tag: &str) {
    let interp = interpreter(src);
    assert_eq!(interp, expected, "{tag}: 解释器输出变了");
    if let Some(llvm) = run_llvm(src, tag) {
        assert_eq!(llvm, expected, "{tag}: LLVM 产物与解释器不一致");
    }
}

const TYPED_OK: &str = r##"
record Item {
    name: String
    count: Integer
    active: Boolean
    price: Decimal
}

let wire = r#"{"name": "ada", "count": 3, "active": true, "price": 2.5}"#
let loaded: Result<Item, JsonError> = Json.parse(wire)
let shown = switch loaded {
    Ok(item) => "{item.name} {item.count} {item.price}"
    Err(e) => "ERR {e.path} {e.message()}"
}
print(shown)
switch loaded {
    Ok(item) => {
        if item.active { print("active") } else { print("inactive") }
    }
    Err(e) => print("ERR")
}
"##;

const TYPED_MISMATCH: &str = r##"
record Order {
    id: String
    total: Decimal
}

let loaded: Result<Order, JsonError> = Json.parse(r#"{"id": 3, "total": 1.5}"#)
let why = switch loaded {
    Ok(o) => "ok"
    Err(e) => "[{e.path}] [{e.position}] {e.message()}"
}
print(why)
"##;

const TYPED_MISSING: &str = r##"
record Order {
    id: String
    total: Decimal
}

let loaded: Result<Order, JsonError> = Json.parse(r#"{"id": "A-1"}"#)
let why = switch loaded {
    Ok(o) => "ok"
    Err(e) => "[{e.path}] [{e.position}] {e.message()}"
}
print(why)
"##;

const TYPED_PARSE_ERROR: &str = r##"
record Order {
    id: String
}

let loaded: Result<Order, JsonError> = Json.parse(r#"{"id": "#)
let why = switch loaded {
    Ok(o) => "ok"
    Err(e) => "[{e.path}] [{e.position}] {e.message()}"
}
print(why)
"##;

const TYPED_CONSTRUCTOR: &str = r##"
record Order {
    id: String
    total: Decimal
}

let loaded: Result<Order, JsonError> = Ok(Order(id: "A-9", total: 7.5))
let shown = switch loaded {
    Ok(o) => "{o.id} = {o.total}"
    Err(e) => "ERR {e.path}"
}
print(shown)
"##;

const EXISTING_RESULTS: &str = r##"
let parsed = switch Integer.parse("42") {
    Ok(n) => "ok {n}"
    Err(e) => "err {e}"
}
print(parsed)
let failed = switch Integer.parse("nope") {
    Ok(n) => "ok {n}"
    Err(e) => "err"
}
print(failed)
print(Math.factorial(5))
print(Math.isqrt(17))
switch Regex.compile("\\d+") {
    Ok(re) => print(re.findAll("a1 b22"))
    Err(e) => print("bad")
}
switch Json.parse(r#"{"a": 1}"#) {
    Ok(doc) => print(Json.stringify(doc))
    Err(e) => print("bad")
}
"##;

const SCOPED_OK: &str = r##"
record Order {
    id: String
    total: Decimal
}

fn describe(wire: String) -> String {
    let loaded: Result<Order, JsonError> = Json.parse(wire)
    let shown = switch loaded {
        Ok(o) => "{o.id} {o.total}"
        Err(e) => "ERR {e.path} {e.message()}"
    }
    shown
}

var i = 0
while i < 3 {
    let loaded: Result<Order, JsonError> = Json.parse(r#"{"id": "A-1", "total": 1.5}"#)
    switch loaded {
        Ok(o) => print("loop {o.id}")
        Err(e) => print("bad")
    }
    i = i + 1
}

print(describe(r#"{"id": "B-2", "total": 2.5}"#))
print(describe(r#"{"nope": 1}"#))
print(describe(r#"oops"#))
"##;

const STRING_ERROR_MESSAGE: &str = r##"
switch Integer.parse("nope") {
    Ok(v) => print(v)
    Err(e) => print(e.message())
}
"##;

const JSON_ERROR_INTERPOLATION: &str = r##"
let bad: Result<Json, JsonError> = Json.parse(r#"{"x"#)
switch bad {
    Ok(doc) => print("ok")
    Err(e) => print("E={e}")
}
"##;

const REVERSED_ERROR_BINDINGS: &str = r##"
record Order {
    id: String
}
switch Integer.parse("nope") {
    Ok(v) => print(v)
    Err(e) => print(e.message())
}
let loaded: Result<Order, JsonError> = Json.parse(r#"{"id": 1}"#)
switch loaded {
    Ok(o) => print("OK")
    Err(e) => print("[{e.path}] {e.message()}")
}
"##;

const MIXED_ERROR_BINDINGS: &str = r##"
record Order {
    id: Text
    total: Number
}
let good = "\{\"id\":\"A-1\",\"total\":12.5}"
let loaded: Result<Order, JsonError> = Json.parse(good)
switch loaded {
    Ok(o) => print("{o.id} = {o.total}")
    Err(e) => print("ERR {e.path} {e.message()}")
}
let bad = "\{\"id\":\"A-1\"}"
let missing: Result<Order, JsonError> = Json.parse(bad)
switch missing {
    Ok(o) => print("OK")
    Err(e) => print("[{e.path}] {e.message()}")
}
let wrong = "\{\"id\":1,\"total\":2.5}"
let typed: Result<Order, JsonError> = Json.parse(wrong)
switch typed {
    Ok(o) => print("OK")
    Err(e) => print("[{e.path}] {e.message()}")
}
print(Integer.parse("42"))
switch Integer.parse("nope") {
    Ok(v) => print(v)
    Err(e) => print(e.message())
}
"##;

#[test]
fn typed_parse_success_matches_llvm() {
    assert_llvm_three_way(TYPED_OK, "ada 3 2.5\nactive\n", "typed-ok");
}

#[test]
fn typed_parse_type_mismatch_points_at_field() {
    assert_llvm_three_way(
        TYPED_MISMATCH,
        "[/id] [null] 期望字符串，实际是数字\n",
        "typed-mismatch",
    );
}

#[test]
fn typed_parse_missing_field_points_at_field() {
    assert_llvm_three_way(
        TYPED_MISSING,
        "[/total] [null] 缺少字段 total\n",
        "typed-missing",
    );
}

#[test]
fn typed_parse_syntax_error_keeps_position() {
    assert_llvm_three_way(
        TYPED_PARSE_ERROR,
        "[] [7] JSON 解析失败（位置 7：意外的输入结束：期望一个 JSON 值）\n",
        "typed-syntax",
    );
}

#[test]
fn ok_record_payload_round_trips() {
    assert_llvm_three_way(TYPED_CONSTRUCTOR, "A-9 = 7.5\n", "typed-constructor");
}

#[test]
fn scoped_and_looped_parse_matches_llvm() {
    assert_llvm_three_way(
        SCOPED_OK,
        "loop A-1\nloop A-1\nloop A-1\nB-2 2.5\nERR /id 缺少字段 id\nERR  JSON 解析失败（位置 0：意外的字符 'o'）\n",
        "typed-scoped",
    );
}

#[test]
fn existing_result_usage_unchanged() {
    assert_llvm_three_way(
        EXISTING_RESULTS,
        "ok 42\nerr\nOk(120)\nOk(4)\n[1, 22]\nOk({\"a\":1})\n",
        "existing-results",
    );
}

#[test]
fn string_error_message_is_identity() {
    assert_llvm_three_way(
        STRING_ERROR_MESSAGE,
        "无法解析整数: nope\n",
        "string-error-message",
    );
}

#[test]
fn json_error_interpolation_matches_llvm() {
    assert_llvm_three_way(
        JSON_ERROR_INTERPOLATION,
        "E=JSON 解析失败（位置 3：字符串未闭合：缺少结束引号）\n",
        "json-error-interp",
    );
}

#[test]
fn reversed_error_binding_order_matches_llvm() {
    assert_llvm_three_way(
        REVERSED_ERROR_BINDINGS,
        "无法解析整数: nope\n[/id] 期望字符串，实际是数字\n",
        "reversed-errors",
    );
}

#[test]
fn mixed_json_and_string_error_bindings_match_llvm() {
    assert_llvm_three_way(
        MIXED_ERROR_BINDINGS,
        "A-1 = 12.5\n[/total] 缺少字段 total\n[/id] 期望字符串，实际是数字\nOk(42)\n无法解析整数: nope\n",
        "mixed-errors",
    );
}
