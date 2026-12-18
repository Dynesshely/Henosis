//! 标准库「已知缺口」的契约测试骨架。
//!
//! 每一节对应 stdlib 文档里已经写下、但当前实现尚未提供的能力：
//! `docs/stdlib/core/time.md`、`log.md`、`text.md`、`map.md`、`docs/stdlib/std/net.md`。
//!
//! 用法：每个测试里的程序就是**期望行为**的验收程序；去掉 `#[ignore]` 后它应当通过。
//! 失败消息里带着「当前实际行为」，方便实现者对照——现在跑 `-- --ignored`，
//! 每条都会因为缺口而失败（而不是编译不过）。
//!
//! ## 缺口清单
//!
//! | 缺口 | 测试 | 状态 |
//! |---|---|---|
//! | `t.at(zone)` | `time_at_iana_zone` | **已补**（chrono-tz 内置 tzdata），测试转正 |
//! | `t.zone` | `time_zone_name` | **已补**（同上），测试转正 |
//! | `t.part(.year)` | `time_part_field` | **已补**，测试转正 |
//! | `t.truncate(.day)` | `time_truncate_to_unit` | **已补**，测试转正 |
//! | `t.unix` | `time_unix_seconds` | **已补**，测试转正 |
//! | `Duration.of(...)` | `duration_of_named_args` | **已补**，测试转正 |
//! | `Duration.parse("P1DT2H")` | `duration_parse_iso8601` | **已补**，测试转正 |
//! | `d.to(.milliseconds)` | `duration_to_unit` | **已补**，测试转正 |
//! | `Log.bind` + `Logger` | `log_bind_derived_logger` | **已补**，测试转正（原生后端无记录派生，明确报错） |
//! | `Log.attach(LogSink)` | `log_attach_sink` | **已补**，测试转正（原生后端无动态派发，明确报错） |
//! | 自由函数 `log(...)` | `log_free_function` | **已补**，测试转正（三路一致） |
//! | `Log.setLevel(.trace)` | `log_set_level_trace` | **已补**，测试转正（trace 档 + 未知级别硬报错） |
//! | `value.format(pattern)` | `string_format_time_patterns` | **已补**，测试转正 |
//! | `Map<Text, Number>.values()` | `map_values_number` | **已补**，测试转正 |
//! | `Map<Text, Boolean>.values()` | `map_values_boolean` | **已补**，测试转正 |
//! | `Url.parse` / `join` / `query` | `net_url_parse_join_query` | **已补**（P1 纯解释器），测试转正 |
//! | `fetch` / `Request` / `Response.status` | `net_fetch_response_status` | **已补**（P1 纯解释器），测试转正 |

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

// ---------------------------------------------------------------- 解释器路径

/// 解释器跑一段程序，断言 stdout 恰好等于契约里的期望输出。
///
/// 失败时把当前实现的真实状态写进消息：这就是本文件的「现状断言」。
fn assert_program(src: &str, expected: &str) {
    match henosis::eval::run(src) {
        Ok(actual) => assert_eq!(
            actual, expected,
            "程序能跑，但输出与契约不符（缺口只差语义，不是「没有」）"
        ),
        Err(error) => panic!(
            "程序当前跑不起来——这就是缺口的现状：第 {} 行：{}\n\n--- 契约期望的 stdout ---\n{expected}",
            error.line, error.message
        ),
    }
}

/// 日志级别是**进程级全局量**（`log::LEVEL`）：本文件里所有会调 `Log.setLevel` 的测试
/// 串行执行，否则并行跑时会互相改阈值，断言结果时真时假。
static LOG_GUARD: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn log_guard() -> std::sync::MutexGuard<'static, ()> {
    LOG_GUARD
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ---------------------------------------------------------------- 原生后端路径

fn compiler() -> String {
    std::env::var("HENOSIS_CC").unwrap_or_else(|_| {
        if cfg!(windows) {
            "clang".to_string()
        } else {
            "cc".to_string()
        }
    })
}

fn have_compiler() -> bool {
    Command::new(compiler())
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn out_dir(tag: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("stdlib_contract")
        .join(tag);
    fs::create_dir_all(&dir).expect("创建临时目录失败");
    dir
}

fn run_product(exe: &Path) -> String {
    let output = Command::new(exe).output().expect("运行产物失败");
    assert!(
        output.status.success(),
        "产物退出码 {}：\n{}",
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn run_c_product(code: &str, dir: &Path) -> String {
    let c_path = dir.join("program.c");
    let exe = dir.join(format!("program-c{}", std::env::consts::EXE_SUFFIX));
    fs::write(&c_path, code).expect("写入 C 源码失败");
    let output = Command::new(compiler())
        .arg("-O2")
        .arg("-o")
        .arg(&exe)
        .arg(&c_path)
        .arg("-lm")
        .output()
        .expect("调用 C 编译器失败");
    assert!(
        output.status.success(),
        "C 编译失败：\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    run_product(&exe)
}

fn run_llvm_product(ir: &str, dir: &Path) -> String {
    let ll_path = dir.join("program.ll");
    let obj_path = dir.join("program.o");
    let exe = dir.join(format!("program-llvm{}", std::env::consts::EXE_SUFFIX));
    let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cbackend_runtime.c");
    fs::write(&ll_path, ir).expect("写入 IR 失败");
    let object = Command::new(compiler())
        .arg("-O2")
        .arg("-c")
        .arg(&ll_path)
        .arg("-o")
        .arg(&obj_path)
        .output()
        .expect("调用编译器失败");
    assert!(
        object.status.success(),
        "编译 IR 失败：\n{}",
        String::from_utf8_lossy(&object.stderr)
    );
    let link = Command::new(compiler())
        .arg("-O2")
        .arg("-o")
        .arg(&exe)
        .arg(&obj_path)
        .arg(&runtime)
        .arg("-lm")
        .output()
        .expect("链接失败");
    assert!(
        link.status.success(),
        "链接失败：\n{}",
        String::from_utf8_lossy(&link.stderr)
    );
    run_product(&exe)
}

/// 断言一份程序在两条原生路径（C / LLVM）上都能编译并给出与解释器一致的输出。
fn assert_native_program(tag: &str, src: &str, expected: &str) {
    let mut rejected = Vec::new();
    let mir = match henosis::lower::lower_source(src) {
        Ok(mir) => Some(mir),
        Err(error) => {
            rejected.push(format!("下降到 MIR：{error}"));
            None
        }
    };
    let c_code = match mir.as_ref().map(henosis::ir_to_c::compile) {
        Some(Ok(code)) => Some(code),
        Some(Err(error)) => {
            rejected.push(format!("C 后端：{error}"));
            None
        }
        None => None,
    };
    let ir = match mir.as_ref().map(henosis::ir_to_llvm::compile) {
        Some(Ok(ir)) => Some(ir),
        Some(Err(error)) => {
            rejected.push(format!("LLVM 后端：{error}"));
            None
        }
        None => None,
    };
    assert!(
        rejected.is_empty(),
        "原生后端都拒绝这份程序——这就是缺口的现状：\n  {}\n\n--- 契约期望的 stdout ---\n{expected}",
        rejected.join("\n  ")
    );
    let (c_code, ir) = (c_code.unwrap(), ir.unwrap());
    if !have_compiler() {
        eprintln!("跳过 {tag} 的产物运行：找不到 C 编译器（可用 HENOSIS_CC 指定）");
        return;
    }
    let dir = out_dir(tag);
    assert_eq!(
        run_c_product(&c_code, &dir),
        expected,
        "C 产物输出与契约不符"
    );
    assert_eq!(
        run_llvm_product(&ir, &dir),
        expected,
        "LLVM 产物输出与契约不符"
    );
}

/// 只应答一次的本地 HTTP 服务：让 net 的契约测试不依赖外网。
fn serve_once() -> u16 {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("绑定本地端口失败");
    let port = listener.local_addr().expect("读取本地端口失败").port();
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let mut request = [0u8; 1024];
        let _ = stream.read(&mut request);
        let body = "ok";
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.flush();
    });
    port
}

// ---------------------------------------------------------------------- time
//
// 事实源：docs/stdlib/core/time.md。

#[test]
fn time_at_iana_zone() {
    let src = r#"let stamp = DateTime.parse("2026-11-23T01:30:05+08:00")
switch stamp {
    Ok(t) => {
        print(t.at("Asia/Hong_Kong").toIso())
        print(t.at("UTC").toIso())
    }
    Err(e) => print(e.message())
}
"#;
    // 换时区只换呈现，瞬时不变：17:30:05Z 在 UTC 与 +08:00 各写一遍。
    assert_program(
        src,
        "2026-11-23T01:30:05.000+08:00\n2026-11-22T17:30:05.000+00:00\n",
    );
}

#[test]
fn time_zone_name() {
    let src = r#"let utc = DateTime.fromUnix(1795368605)
print(utc.zone)
print(utc.at("Asia/Hong_Kong").zone)
"#;
    // 文档：偏移的 IANA 名；UTC 写作 "UTC"。
    assert_program(src, "UTC\nAsia/Hong_Kong\n");
}

#[test]
fn time_part_field() {
    let src = r#"let stamp = DateTime.parse("2026-11-23T01:30:05+08:00")
switch stamp {
    Ok(t) => {
        print(t.part(.year))
        print(t.part(.month))
        print(t.part(.hour))
        print(t.part(.minute))
    }
    Err(e) => print(e.message())
}
"#;
    // 按当前偏移读日历字段：+08:00 偏移下 17:30Z 就是 01:30 的 23 日。
    assert_program(src, "2026\n11\n1\n30\n");
}

#[test]
fn time_truncate_to_unit() {
    let src = r#"let stamp = DateTime.parse("2026-11-23T01:30:05.250+08:00")
switch stamp {
    Ok(t) => {
        print(t.truncate(.day).toIso())
        print(t.truncate(.hour).toIso())
    }
    Err(e) => print(e.message())
}
"#;
    // 截断到单位边界，偏移必须保留。
    assert_program(
        src,
        "2026-11-23T00:00:00.000+08:00\n2026-11-23T01:00:00.000+08:00\n",
    );
}

#[test]
fn time_unix_seconds() {
    let src = r#"let stamp = DateTime.parse("2026-11-23T01:30:05+08:00")
switch stamp {
    Ok(t) => {
        print(t.unix)
        print(DateTime.fromUnix(t.unix).toIso())
    }
    Err(e) => print(e.message())
}
"#;
    // 2026-11-23T01:30:05+08:00 就是 2026-11-22T17:30:05Z。
    assert_program(src, "1795368605\n2026-11-22T17:30:05.000+00:00\n");
}

#[test]
fn duration_of_named_args() {
    let src = r#"let d = Duration.of(days: 1, hours: 2, minutes: 3, seconds: 4)
print(d.toMillis())
print(Duration.of(days: -1).toMillis())
print(Duration.of(seconds: 90).toMillis())
"#;
    // 命名实参构造；缺省为 0，负数表示反向。
    assert_program(src, "93784000\n-86400000\n90000\n");
}

#[test]
fn duration_parse_iso8601() {
    let src = r#"switch Duration.parse("P1DT2H") {
    Ok(d) => print(d.toMillis())
    Err(e) => print("valid rejected")
}
switch Duration.parse("not a duration") {
    Ok(d) => print("invalid accepted")
    Err(e) => print("invalid rejected")
}
"#;
    assert_program(src, "93600000\ninvalid rejected\n");
}

#[test]
fn duration_of_partial_named_args_bind_by_name() {
    let src = r#"print(Duration.of(minutes: 1).to(.milliseconds))
print(Duration.of(hours: 1).to(.milliseconds))
print(Duration.of(days: 0, minutes: 1).to(.milliseconds))
print(Duration.of(minutes: 90).to(.hours))
"#;
    // 「只给一个命名实参」必须与「四个全给」等价：内建静态调用的命名实参
    // 曾经只按源码顺序落位，于是 `minutes: 1` 落进 `days` 那一格。
    assert_program(src, "60000\n3600000\n60000\n1\n");
}

#[test]
fn duration_parse_ok_payload_is_a_duration_even_inline() {
    // **内联** `switch Duration.parse(...)`：被匹配值不是槽，而是那条内建的
    // 直接调用。Ok 载荷的声明类型仍然可从共享事实源的签名读到
    // （`Result<Duration, TimeError>`），所以 `x.to(.seconds)` 必须能分派。
    //
    // 只剩「登记过的槽」一条来源时，这个写法报「`hi_int` 上的方法 `to`」。
    let src = r#"let d = switch Duration.parse("P1DT2H") { Ok(x) => x  Err(e) => Duration.of() }
print(d.to(.seconds))
"#;
    assert_program(src, "93600\n");
}

#[test]
fn duration_to_and_to_millis_are_integers() {
    let src = r#"print(Duration.of(days: 1, hours: 2).to(.milliseconds))
print(Duration.seconds(5).to(.milliseconds))
print(Duration.seconds(5).to(.seconds))
print(Duration.of(seconds: 90).toMillis())
"#;
    // `to` 与 `toMillis` 都返回 Integer（文档写 `-> Integer`）。
    // `to` 曾经被 `starts_with("to")` 的宽判据当成换算族，产物印 93600000.0；
    // `toMillis` 同样被误判成浮点，而 LLVM 侧一直给整数。
    assert_program(src, "93600000\n5000\n5\n90000\n");
}

#[test]
fn duration_to_unit() {
    let src = r#"print(Time.duration("s", 5).to(.milliseconds))
print(Time.duration("m", 2).to(.seconds))
print(Time.duration("h", 36).to(.days))
print(Time.duration("s", -5).to(.milliseconds))
"#;
    // 向零截断：36 小时 = 1 天（余数丢弃）。
    assert_program(src, "5000\n120\n1\n-5000\n");
}

// ----------------------------------------------------------------------- log
//
// 事实源：docs/stdlib/core/log.md。日志写 stderr，所以 stdout 只应剩程序自己的输出。

#[test]
fn log_bind_derived_logger() {
    let _guard = log_guard();
    let src = r#"Log.setLevel("info")
let checkout = Log.bind({ "module": "checkout", "order": Json.of("A-1") })
checkout.log("paid", fields: { "amount": Json.of(42) })
checkout.log("charge failed", level: .error, fields: { "reason": Json.of("declined") })
print("ok")
"#;
    // 固定字段先写、调用字段可覆盖；两条记录都进 stderr，stdout 只剩 "ok"。
    assert_program(src, "ok\n");
}

#[test]
fn log_attach_sink() {
    let _guard = log_guard();
    let src = r#"interface LogSink {
    fn emit(e: LogEntry) -> None
}

class Collector implements LogSink {
    fn emit(e: LogEntry) => print("sink: {e.message}")
}

Log.setLevel(.info)
Log.attach(Collector())
Log.info("hello")
"#;
    // 写入器自己 print 到 stdout；控制台 sink 仍写 stderr。
    assert_program(src, "sink: hello\n");
}

#[test]
fn log_free_function() {
    let _guard = log_guard();
    let src = r#"Log.setLevel(.debug)
log("hello", .info, { "module": Json.of("checkout") })
print("ok")
"#;
    assert_program(src, "ok\n");
}

#[test]
fn log_set_level_trace() {
    let _guard = log_guard();
    let src = r#"Log.setLevel(.info)
print(Log.enabled(.trace))
Log.setLevel(.trace)
print(Log.enabled(.trace))
print(Log.enabled(.debug))
"#;
    // 默认 info 阈值下 .trace 关闭；设成 trace 后 trace / debug 都打开。
    assert_program(src, "false\ntrue\ntrue\n");
}

// -------------------------------------------------------------------- String
//
// 事实源：docs/stdlib/core/text.md 的 format + core/time.md 的占位符表。

#[test]
fn string_format_time_patterns() {
    let src = r#"let stamp = DateTime.parse("2026-11-23T01:30:05.250+08:00")
switch stamp {
    Ok(t) => {
        print(t.format(Time.Constants.Iso8601))
        print(t.format(Time.Constants.Iso8601Z))
        print(t.format(Time.Constants.IsoDate))
    }
    Err(e) => print(e.message())
}
print(DateTime.fromUnix(1795368605).format(Time.Constants.Iso8601Z))
"#;
    // 与 toIso() / toIso(true) / toDate() 逐字节一致；XXX 只有 UTC 才写 Z。
    assert_program(
        src,
        "2026-11-23T01:30:05.250+08:00\n2026-11-23T01:30:05.250+08:00\n2026-11-23\n2026-11-22T17:30:05.000Z\n",
    );
}

// ----------------------------------------------------------------------- Map
//
// 事实源：docs/stdlib/core/map.md「原生后端边界」。解释器已经支持，缺口在两个原生后端。
// 程序形状与 Integer 的可用基线一致（let vs = m.values() → length / print），
// 只是值类型换成 Number / Boolean。

#[test]
fn map_values_number() {
    let src = r#"let m: Map<Text, Number> = { "pi": 3.5 }
let vs = m.values()
print(vs.length)
print(vs)
"#;
    assert_native_program("map_values_number", src, "1\n[3.5]\n");
}

#[test]
fn map_values_boolean() {
    let src = r#"let m: Map<Text, Boolean> = { "ok": true }
let vs = m.values()
print(vs.length)
print(vs)
"#;
    assert_native_program("map_values_boolean", src, "1\n[true]\n");
}

// ----------------------------------------------------------------------- Net
//
// 事实源：docs/stdlib/std/net.md。正式入口是 import { fetch, Url } from @std/net；
// 模块系统还没有 @std 模块，所以按全局入口书写（与 Log / Time 等门面一致）。

#[test]
fn net_url_parse_join_query() {
    let src = r#"switch Url.parse("https://example.com/items?page=2&page=9&q=a") {
    Ok(u) => {
        print(u.query("page"))
        print(u.query("missing"))
        switch Url.join(u, "/healthz?probe=1") {
            Ok(j) => print(j.query("probe"))
            Err(e) => print("join failed")
        }
    }
    Err(e) => print("parse failed")
}
print("done")
"#;
    // 同名参数取第一个；缺席为 null；join 按 RFC 3986 重写路径与查询。
    assert_program(src, "2\nnull\n1\ndone\n");
}

#[test]
fn net_fetch_response_status() {
    let port = serve_once();
    let src = r#"switch Url.parse("http://127.0.0.1:__PORT__/") {
    Ok(u) => {
        switch fetch(Request(url: u, method: .get, timeout: Duration.seconds(5))) {
            Ok(r) => print(r.status)
            Err(e) => print("request failed")
        }
    }
    Err(e) => print("bad url")
}
"#
    .replace("__PORT__", &port.to_string());
    // 本地一次性服务应答 200：Response.status 是 Integer 属性，不带括号。
    assert_program(&src, "200\n");
}
