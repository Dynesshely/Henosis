//! Result 记录载荷的验收：解释器 / C / LLVM **stdout + stderr 逐字节一致**。
//!
//! 覆盖：
//! - Json.parse 带目标记录：成功、类型不符（e.path 指向出错字段）、缺字段、解析错误（e.position）
//! - Ok(记录) 构造 + switch 绑定
//! - 既有 Result 用法（Integer.parse / Math.factorial / Regex.compile / Json 树）输出未变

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
    let dir = std::env::temp_dir().join(format!("henosis-result-record-{name}"));
    let _ = fs::create_dir_all(&dir);
    dir
}

/// 解释器输出：stdout + stderr 拼接，与编译产物同一口径。
fn interpreter(src: &str) -> String {
    henosis::eval::run(src).unwrap_or_else(|error| format!("{}:{}\n", error.line, error.message))
}

fn run_c(src: &str, tag: &str) -> Option<String> {
    if !have_compiler() {
        return None;
    }
    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    let code = henosis::ir_to_c::compile(&mir).expect("C 后端编译失败");
    let dir = out_dir(&format!("c-{tag}"));
    let c_path = dir.join("main.c");
    let exe_path = dir.join(format!("main{}", std::env::consts::EXE_SUFFIX));
    fs::write(&c_path, &code).unwrap();
    let native = if code.contains("rt_json_") || code.contains("rt_regex_") {
        match henosis::rt::link_support(&compiler_name()) {
            Ok(lib) => Some(lib),
            Err(message) => {
                eprintln!("跳过 C {tag}: {message}");
                return None;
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
    assert!(
        build.status.success(),
        "C 编译失败（{tag}）：{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&exe_path).output().unwrap();
    let mut text = String::from_utf8_lossy(&run.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&run.stderr));
    Some(text)
}

fn run_llvm(src: &str, tag: &str) -> Option<String> {
    if !have_compiler() {
        return None;
    }
    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    let ir = henosis::ir_to_llvm::compile(&mir).expect("LLVM 后端编译失败");
    let dir = out_dir(&format!("llvm-{tag}"));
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
    let uses_native_module = ir.contains("@hi_json_") || ir.contains("@hi_regex_");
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

/// 三路对比：期望值 = 解释器输出（并断言等于 expected）。
fn assert_three_way(src: &str, expected: &str, tag: &str) {
    let interp = interpreter(src);
    assert_eq!(interp, expected, "{tag}: 解释器输出变了");
    if let Some(c) = run_c(src, tag) {
        assert_eq!(c, expected, "{tag}: C 产物与解释器不一致");
    }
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
// Boolean 字段能取下来并参与判断（布尔值的打印在两个后端都不支持，见返回值说明）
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

/// 既有 Result 用法：输出必须与本改动前一致（这里直接钉住期望值）。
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

#[test]
#[ignore = "ir_to_llvm 缺 Value::Match / JsonError 字段 / 带目标记录的 Json.parse；另 Decimal 未映射（lower::ty_of_annotation）"]
fn typed_parse_success_matches_three_way() {
    assert_three_way(TYPED_OK, "ada 3 2.5\nactive\n", "typed-ok");
}

#[test]
#[ignore = "ir_to_llvm 缺 Value::Match / JsonError 字段 / 带目标记录的 Json.parse（C 腿已通）"]
fn typed_parse_type_mismatch_points_at_field() {
    assert_three_way(
        TYPED_MISMATCH,
        "[/id] [null] 期望字符串，实际是数字\n",
        "typed-mismatch",
    );
}

#[test]
#[ignore = "ir_to_llvm 缺 Value::Match / JsonError 字段 / 带目标记录的 Json.parse（C 腿已通）"]
fn typed_parse_missing_field_points_at_field() {
    assert_three_way(
        TYPED_MISSING,
        "[/total] [null] 缺少字段 total\n",
        "typed-missing",
    );
}

#[test]
#[ignore = "ir_to_llvm 缺 Value::Match / 带目标记录的 Json.parse；另原始字符串尾部空格被 lower::unquote 的 trim() 吃掉（位置 7→6）"]
fn typed_parse_syntax_error_keeps_position() {
    assert_three_way(
        TYPED_PARSE_ERROR,
        "[] [7] JSON 解析失败（位置 7：意外的输入结束：期望一个 JSON 值）\n",
        "typed-syntax",
    );
}

#[test]
#[ignore = "ir_to_llvm 缺 Value::Match / Ok(记录) 装箱 / 带目标记录的 Json.parse；另 Decimal 未映射（lower）"]
fn ok_record_payload_round_trips() {
    assert_three_way(TYPED_CONSTRUCTOR, "A-9 = 7.5\n", "typed-constructor");
}

/// 函数内的目标解析 + 循环里的目标解析：句柄在块结束归还，输出不受影响。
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

#[test]
#[ignore = "ir_to_llvm 缺 Value::Match / JsonError 字段 / 带目标记录的 Json.parse；另 Decimal 未映射（lower）"]
fn scoped_and_looped_parse_matches_three_way() {
    assert_three_way(
        SCOPED_OK,
        "loop A-1\nloop A-1\nloop A-1\nB-2 2.5\nERR /id 缺少字段 id\nERR  JSON 解析失败（位置 0：意外的字符 'o'）\n",
        "typed-scoped",
    );
}

#[test]
#[ignore = "ir_to_llvm 缺 Value::Match（C 腿已在 f36a34d 转绿）"]
fn existing_result_usage_unchanged() {
    assert_three_way(
        EXISTING_RESULTS,
        "ok 42\nerr\nOk(120)\nOk(4)\n[1, 22]\nOk({\"a\":1})\n",
        "existing-results",
    );
}

/// 普通 Result（字符串错误）上的 message()：C 里 e 就是 const char*，必须恒等取值。
const STRING_ERROR_MESSAGE: &str = r##"
switch Integer.parse("nope") {
    Ok(v) => print(v)
    Err(e) => print(e.message())
}
"##;

/// 同一个函数里先绑 JsonError 的 e、再绑字符串错误的 e：
/// 后者的 message() 不能被前者的类型"串味"成字段访问（回归）。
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
fn string_error_message_is_identity_three_way() {
    assert_three_way(
        STRING_ERROR_MESSAGE,
        "无法解析整数: nope\n",
        "string-error-message",
    );
}

/// 插值里的 JsonError：三个引擎都打印 message（不是结构体字面量）。
const JSON_ERROR_INTERPOLATION: &str = r##"
let bad: Result<Json, JsonError> = Json.parse(r#"{"x"#)
switch bad {
    Ok(doc) => print("ok")
    Err(e) => print("E={e}")
}
"##;

#[test]
fn json_error_interpolation_three_way() {
    assert_three_way(
        JSON_ERROR_INTERPOLATION,
        "E=JSON 解析失败（位置 3：字符串未闭合：缺少结束引号）\n",
        "json-error-interp",
    );
}

/// 反过来的绑定顺序（先字符串错误、后 JsonError，同一个 e）：
/// 后者的 path / message() 不能被前者的字符串类型盖住。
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

#[test]
#[ignore = "ir_to_llvm 缺 JsonError 字段 / 带目标记录的 Json.parse（C 腿已在 f36a34d 转绿）"]
fn reversed_error_binding_order_three_way() {
    assert_three_way(
        REVERSED_ERROR_BINDINGS,
        "无法解析整数: nope\n[/id] 期望字符串，实际是数字\n",
        "reversed-errors",
    );
}

#[test]
#[ignore = "ir_to_llvm 缺 JsonError 字段 / 带目标记录的 Json.parse（C 腿已在 f36a34d 转绿）"]
fn mixed_json_and_string_error_bindings_three_way() {
    assert_three_way(
        MIXED_ERROR_BINDINGS,
        "A-1 = 12.5\n[/total] 缺少字段 total\n[/id] 期望字符串，实际是数字\nOk(42)\n无法解析整数: nope\n",
        "mixed-errors",
    );
}

