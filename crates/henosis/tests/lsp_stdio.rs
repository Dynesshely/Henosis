//! `henosis lsp --stdio` 的**真 stdio** 测试：走真实进程、真实 JSON-RPC，不是直接调函数。
//!
//! 为什么必须这样测：阶段 1 的核心是「publishDiagnostics 里能看到 check 的错误，且区间不是零宽」，
//! 这条链路跨 `lsp.rs` 的合并、token→字节换算、JSON 序列化三段；只测 `diagnostics_for` 会漏掉
//! 「通知没发出去」「range 字段名写错」这类问题。

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(20);

struct Client {
    #[allow(dead_code)]
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<String>,
}

impl Client {
    fn start() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_henosis"))
            .args(["lsp", "--stdio"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("启动 henosis lsp --stdio 失败");
        let stdin = child.stdin.take().expect("没有 stdin");
        let stdout = child.stdout.take().expect("没有 stdout");
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut length = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let trimmed = line.trim_end();
                    if trimmed.is_empty() {
                        break;
                    }
                    if let Some(rest) = trimmed.strip_prefix("Content-Length:") {
                        length = rest.trim().parse().unwrap_or(0);
                    }
                }
                if length == 0 {
                    return;
                }
                let mut buffer = vec![0u8; length];
                if reader.read_exact(&mut buffer).is_err() {
                    return;
                }
                if tx.send(String::from_utf8_lossy(&buffer).to_string()).is_err() {
                    return;
                }
            }
        });
        Self { child, stdin, rx }
    }

    fn send(&mut self, body: &str) {
        let framed = format!("Content-Length: {}\r\n\r\n{}", body.len(), body);
        self.stdin.write_all(framed.as_bytes()).expect("写 stdin 失败");
        self.stdin.flush().expect("flush 失败");
    }

    fn next(&self) -> String {
        self.rx.recv_timeout(TIMEOUT).expect("LSP 在 20 秒内没有回消息")
    }

    fn wait_for(&self, needle: &str) -> String {
        loop {
            let message = self.next();
            if message.contains(needle) {
                return message;
            }
        }
    }

    /// 发一次 `textDocument/hover`（真 JSON-RPC 往返），返回正文与覆盖范围。
    ///
    /// 每次都用同一个请求 id：`wait_for` 会把每条响应读到才返回，所以串行取值不会错配。
    fn hover(&mut self, uri: &str, text: &str, byte: usize) -> Option<Hover> {
        let (line, character) = position_of(text, byte);
        self.send(&format!(
            r#"{{"jsonrpc":"2.0","id":9,"method":"textDocument/hover","params":{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":{line},"character":{character}}}}}}}"#
        ));
        let message = self.wait_for("\"id\":9");
        let parsed = henosis::json::parse(&message).expect("hover 响应不是合法 JSON");
        let result = parsed.get("result")?;
        if matches!(result, henosis::json::Json::Null) {
            return None;
        }
        let markdown = result
            .get("contents")
            .and_then(|c| c.get("value"))
            .and_then(|v| v.as_str())?
            .to_string();
        let range = result.get("range")?;
        let pos = |key: &str| {
            let p = range.get(key)?;
            Some((
                p.get("line")?.as_num()? as usize,
                p.get("character")?.as_num()? as usize,
            ))
        };
        Some(Hover {
            markdown,
            start: pos("start")?,
            end: pos("end")?,
        })
    }

    /// 发一次 `textDocument/inlayHint`（真 JSON-RPC 往返），请求区间用字节给出。
    ///
    /// 返回的每一条都带上服务端原样给出的 kind / paddingLeft —— 形状错了这里就会失败，
    /// 而不是等到 VS Code 里看见一个位置歪掉的灰字。
    fn inlay_hint(&mut self, uri: &str, text: &str, start: usize, end: usize) -> Vec<InlayHint> {
        let (start_line, start_char) = position_of(text, start);
        let (end_line, end_char) = position_of(text, end);
        self.send(&format!(
            r#"{{"jsonrpc":"2.0","id":10,"method":"textDocument/inlayHint","params":{{"textDocument":{{"uri":"{uri}"}},"range":{{"start":{{"line":{start_line},"character":{start_char}}},"end":{{"line":{end_line},"character":{end_char}}}}}}}}}"#
        ));
        let message = self.wait_for("\"id\":10");
        let parsed = henosis::json::parse(&message).expect("inlayHint 响应不是合法 JSON");
        let Some(result) = parsed.get("result") else {
            panic!("inlayHint 响应没有 result：{message}")
        };
        // as_arr 对非数组返回空切片：result 不是数组时会表现为「没有 hint」而不是崩，
        // 断言那边用「预期的那条必须存在」兜住。
        let items = result.as_arr();
        items
            .iter()
            .map(|item| {
                let position = item.get("position").expect("inlayHint 缺 position");
                InlayHint {
                    line: position
                        .get("line")
                        .and_then(|v| v.as_num())
                        .expect("position 缺 line") as usize,
                    character: position
                        .get("character")
                        .and_then(|v| v.as_num())
                        .expect("position 缺 character") as usize,
                    label: item
                        .get("label")
                        .and_then(|v| v.as_str())
                        .expect("inlayHint 缺 label（字符串）")
                        .to_string(),
                    kind: item.get("kind").and_then(|v| v.as_num()),
                    // 缺省按 true（LSP 的默认值），显式给了才按服务端的值判
                    padding_left: match item.get("paddingLeft") {
                        Some(henosis::json::Json::Bool(value)) => *value,
                        _ => true,
                    },
                }
            })
            .collect()
    }


    /// 发一次 `textDocument/documentHighlight`（真 JSON-RPC 往返）。
    ///
    /// 返回每条 highlight 的起止与 kind：kind 的形状错了这里就失败，
    /// 而不是等到 VS Code 里看不出「这一条到底有没有盖住声明」。
    fn highlight(&mut self, uri: &str, text: &str, byte: usize) -> Vec<Highlight> {
        let (line, character) = position_of(text, byte);
        self.send(&format!(
            r#"{{"jsonrpc":"2.0","id":11,"method":"textDocument/documentHighlight","params":{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":{line},"character":{character}}}}}}}"#
        ));
        let message = self.wait_for("\"id\":11");
        let parsed = henosis::json::parse(&message).expect("documentHighlight 响应不是合法 JSON");
        let Some(result) = parsed.get("result") else {
            panic!("documentHighlight 响应没有 result：{message}")
        };
        assert!(
            matches!(result, henosis::json::Json::Arr(_)),
            "documentHighlight 必须是数组（空也是 []，不是 null）：{message}"
        );
        result
            .as_arr()
            .iter()
            .map(|item| {
                let range = item.get("range").expect("DocumentHighlight 缺 range");
                let point = |key: &str| {
                    let side = range.get(key).expect("range 缺字段");
                    (
                        side.get("line").and_then(|v| v.as_usize()).expect("缺 line"),
                        side.get("character")
                            .and_then(|v| v.as_usize())
                            .expect("缺 character"),
                    )
                };
                Highlight {
                    start: point("start"),
                    end: point("end"),
                    kind: item.get("kind").and_then(|v| v.as_num()),
                }
            })
            .collect()
    }

    /// 发一次 `textDocument/typeDefinition`；`None` 表示服务端返回 `null`。
    fn type_definition(
        &mut self,
        uri: &str,
        text: &str,
        byte: usize,
    ) -> Option<((usize, usize), (usize, usize))> {
        let (line, character) = position_of(text, byte);
        self.send(&format!(
            r#"{{"jsonrpc":"2.0","id":12,"method":"textDocument/typeDefinition","params":{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":{line},"character":{character}}}}}}}"#
        ));
        let message = self.wait_for("\"id\":12");
        let parsed = henosis::json::parse(&message).expect("typeDefinition 响应不是合法 JSON");
        let Some(result) = parsed.get("result") else {
            panic!("typeDefinition 响应没有 result：{message}")
        };
        if matches!(result, henosis::json::Json::Null) {
            return None;
        }
        let range = result.get("range").expect("Location 缺 range");
        let point = |key: &str| {
            let side = range.get(key).expect("range 缺字段");
            (
                side.get("line").and_then(|v| v.as_usize()).expect("缺 line"),
                side.get("character")
                    .and_then(|v| v.as_usize())
                    .expect("缺 character"),
            )
        };
        Some((point("start"), point("end")))
    }

    /// initialize → initialized → didOpen，返回 publishDiagnostics 里的 diagnostics 数组。
    fn open(&mut self, uri: &str, text: &str) -> Vec<henosis::json::Json> {
        self.send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"processId":null,"rootUri":null,"capabilities":{}}}"#);
        self.wait_for("\"id\":1");
        self.send(r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#);
        let escaped = escape_json(text);
        self.send(&format!(
            r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"{uri}","languageId":"henosis","version":1,"text":"{escaped}"}}}}}}"#
        ));
        let message = self.wait_for("textDocument/publishDiagnostics");
        let parsed = henosis::json::parse(&message).expect("publishDiagnostics 不是合法 JSON");
        parsed
            .get("params")
            .and_then(|p| p.get("diagnostics"))
            .map(|d| d.as_arr().to_vec())
            .unwrap_or_default()
    }

    /// 发一次 `textDocument/didChange`（整份替换，与客户端实际发的形状一致），
    /// 等它的 `publishDiagnostics` 回来再返回——返回后再发别的请求才是串行的。
    fn change(&mut self, uri: &str, text: &str) {
        let escaped = escape_json(text);
        self.send(&format!(
            r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"textDocument":{{"uri":"{uri}","version":2}},"contentChanges":[{{"text":"{escaped}"}}]}}}}"#
        ));
        self.wait_for("textDocument/publishDiagnostics");
    }
}

/// 把源码塞进 JSON 字符串字面量里（只转义必需的三个字符）。
fn escape_json(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

struct Range {
    code: String,
    start: (usize, usize),
    end: (usize, usize),
    message: String,
}

fn ranges(items: &[henosis::json::Json]) -> Vec<Range> {
    items.iter().map(|d| {
        let pos = |key: &str| {
            let p = d.get("range").and_then(|r| r.get(key)).expect("range 缺字段");
            (
                p.get("line").and_then(|v| v.as_num()).expect("缺 line") as usize,
                p.get("character").and_then(|v| v.as_num()).expect("缺 character") as usize,
            )
        };
        Range {
            code: d.get("code").and_then(|c| c.as_str()).unwrap_or_default().to_string(),
            start: pos("start"),
            end: pos("end"),
            message: d.get("message").and_then(|m| m.as_str()).unwrap_or_default().to_string(),
        }
    }).collect()
}

/// 字节偏移 →（0-based 行, 0-based 字符列）。测试语料全是 ASCII，字符列 = 字节列。
fn position_of(text: &str, byte: usize) -> (usize, usize) {
    let upto = &text[..byte];
    let line = upto.matches('\n').count();
    let line_start = upto.rfind('\n').map(|i| i + 1).unwrap_or(0);
    (line, text[line_start..byte].chars().count())
}

/// 核心断言：一条有类型错误的文件，`publishDiagnostics` 里必须出现**带具体 code、区间非零宽**的
/// check 诊断，且区间正好覆盖出错的表达式。
#[test]
fn stdio_publish_diagnostics_includes_check_errors_with_real_ranges() {
    let text = "fn g(x: Integer) -> Integer { x }\nlet n: Integer = \"abc\"\nprint(g(\"oops\"))\n";
    let mut client = Client::start();
    let items = client.open("file:///stdio-check.henosis", text);
    let found = ranges(&items);
    assert!(!found.is_empty(), "publishDiagnostics 一条诊断都没有：{items:?}");

    // 1) 旧的粗粒度 code 必须消失（它只有 1 字符宽，看不出错在哪）
    assert!(
        !found.iter().any(|r| r.code == "check"),
        "还残留 code=check 的粗粒度诊断：{:?}",
        found.iter().map(|r| (&r.code, r.start, r.end)).collect::<Vec<_>>()
    );

    // 2) 标注与初值不符：区间必须正好是初值 "abc"
    let literal = text.find("\"abc\"").expect("语料里有 abc 字面量");
    let expected = (position_of(text, literal), position_of(text, literal + 5));
    let annotation = found
        .iter()
        .find(|r| r.code == "E-ANNOTATION")
        .unwrap_or_else(|| panic!("没有 E-ANNOTATION 诊断：{items:?}"));
    assert_eq!((annotation.start, annotation.end), expected, "区间不对：{items:?}");
    assert!(annotation.message.contains("标注为 Integer"));

    // 3) 实参类型不符：区间必须正好是实参 "oops"（含引号）
    let arg = text.find("\"oops\"").expect("语料里有 oops 字面量");
    let expected = (position_of(text, arg), position_of(text, arg + 6));
    let mismatch = found
        .iter()
        .find(|r| r.code == "E-ARG-TYPE")
        .unwrap_or_else(|| panic!("没有 E-ARG-TYPE 诊断：{items:?}"));
    assert_eq!((mismatch.start, mismatch.end), expected, "区间不对：{items:?}");

    // 4) 所有 check 诊断都非零宽（零宽在 VS Code 里就是一条竖线）
    for item in found.iter().filter(|r| r.code.starts_with("E-")) {
        assert!(
            item.end > item.start,
            "{} 是零宽区间：{:?}",
            item.code,
            (item.start, item.end)
        );
    }

    // 5) 顺序：按起点升序（同起点按 code）
    let mut sorted = found.iter().map(|r| (r.start, r.code.clone())).collect::<Vec<_>>();
    let before = sorted.clone();
    sorted.sort();
    assert_eq!(before, sorted, "诊断没有按起点排序：{items:?}");
}

/// `check::check` 内部已经包含分区 / 元组规则：LSP 不能再单独调 partition_errors / tuple_errors，
/// 否则同一位置会出现两条一模一样的消息。这条测试锁住「不重复」。
#[test]
fn stdio_does_not_duplicate_partition_and_tuple_rules() {
    let text = "var (a, b) = (1, 2, 3)\nfor i in 0..3 with 2 parts {\n    break\n}\n";
    let mut client = Client::start();
    let items = client.open("file:///stdio-dupes.henosis", text);
    let found = ranges(&items);
    for code in ["E-TUPLE-LENGTH", "E-PARTITION-BREAK"] {
        let hits = found.iter().filter(|r| r.code == code).count();
        assert_eq!(hits, 1, "{code} 应该只出现一次，实际 {hits} 次：{items:?}");
    }
    // 同一条消息在不同 code 下也不该重复出现
    let mut messages = found.iter().map(|r| r.message.clone()).collect::<Vec<_>>();
    let total = messages.len();
    messages.sort();
    messages.dedup();
    assert_eq!(messages.len(), total, "同一条消息被发布了多次：{items:?}");
}

// ---- hover 的推断类型（阶段 2）----

struct Hover {
    markdown: String,
    start: (usize, usize),
    end: (usize, usize),
}

/// hover 里「推断类型」那一行（与实现里的渲染形态一致）。
fn inferred_line(expected: &str) -> String {
    format!("推断类型：`{expected}`")
}

/// 六类位置各一条：成员访问 / 调用结果 / 无注解绑定 / 无注解形参 / 算术 / 集合字面量。
///
/// 语料是**一个文件**：推断必须按光标所在函数的作用域算（`takes` 的形参 `x` 只能在
/// `takes` 体内拿到 `Integer`），单点单测测不出这类串味。
#[test]
fn stdio_hover_shows_inferred_types_for_six_positions() {
    let text = r#"record User {
    name: Text
    age: Integer
}

fn greet(u: User) -> Text => u.name

fn takes(x) -> Integer => x

let ada = User(name: "ada", age: 36)
let a = 1
let sum = a + 1
let xs = [1, 2, 3]
let m = { "k": 1 }

print(greet(ada))
print(takes(42))
"#;
    let uri = "file:///stdio-hover-types.henosis";
    let mut client = Client::start();
    client.open(uri, text);
    let cases: Vec<(&str, usize, &str)> = vec![
        ("成员访问 u.name 的 name", text.find("u.name").unwrap() + 2, "Text"),
        ("调用结果 greet(ada) 的 greet", text.rfind("greet(").unwrap(), "Text"),
        ("无注解绑定 let ada 的 ada", text.find("let ada").unwrap() + 4, "User"),
        ("无注解形参 fn takes(x) 的 x", text.find("takes(x)").unwrap() + 6, "Integer"),
        ("算术 a + 1 的 +", text.find("a + 1").unwrap() + 2, "Integer"),
        ("列表字面量 [1, 2, 3] 的 [", text.find("[1, 2, 3]").unwrap(), "List<Integer>"),
        ("映射字面量 { \"k\": 1 } 的 {", text.find("{ \"k\": 1 }").unwrap(), "Map<Text, Integer>"),
    ];
    for (label, byte, expected) in cases {
        let hover = client
            .hover(uri, text, byte)
            .unwrap_or_else(|| panic!("{label}：hover 返回 null"));
        assert!(
            hover.markdown.contains(&inferred_line(expected)),
            "{label}：期望 {}，实际 {}",
            inferred_line(expected),
            hover.markdown
        );
        assert!(
            hover.end > hover.start,
            "{label}：hover 的 range 是零宽 {:?}",
            (hover.start, hover.end)
        );
    }

    // 声明形态与推断类型必须是两段（0037 的教训：同一处显示两个东西会分不清）
    let ada = client
        .hover(uri, text, text.find("let ada").unwrap() + 4)
        .expect("ada 有 hover");
    let separator = ada.markdown.find("---").expect("推断类型前应有分隔线");
    let line = ada
        .markdown
        .find(&inferred_line("User"))
        .expect("ada 应显示推断类型 User");
    assert!(separator < line, "推断类型没有单起一段：{}", ada.markdown);
}

/// 作用域隔离：两个函数的同名形参各拿各的类型，全局同名的 let x 不许串进来。
#[test]
fn stdio_hover_keeps_function_scopes_apart() {
    // 全局有个 x: Text，wide 的形参也叫 x 但是 Integer —— 只用全局 env 就会拿成 Text。
    let text = r#"let x: Text = "global"

fn wide(x: Integer) -> Integer => x

fn tall(x: Text) -> Text => x
"#;
    let uri = "file:///stdio-hover-scopes.henosis";
    let mut client = Client::start();
    client.open(uri, text);

    let wide = text.find("=> x").unwrap() + 3;
    let tall = text.rfind("=> x").unwrap() + 3;
    for (label, byte, expected) in [
        ("wide 体内的 x", wide, "Integer"),
        ("tall 体内的 x", tall, "Text"),
    ] {
        let hover = client
            .hover(uri, text, byte)
            .unwrap_or_else(|| panic!("{label}：hover 返回 null"));
        assert!(
            hover.markdown.contains(&inferred_line(expected)),
            "{label}：期望 {}，实际 {}",
            inferred_line(expected),
            hover.markdown
        );
    }
}

/// 推不出来（Unknown / 半成品泛型）时**不显示**「推断类型」那一行：未知不是信息。
#[test]
fn stdio_hover_omits_the_line_when_the_type_is_unknown() {
    // empty 是空列表（List<?>），w 的初值 print(...) 没有可当类型的返回值
    let text = "let empty = []\nlet w = print(1)\n";
    let uri = "file:///stdio-hover-unknown.henosis";
    let mut client = Client::start();
    client.open(uri, text);
    for (label, byte) in [
        ("空列表绑定 empty", text.find("let empty").unwrap() + 4),
        ("无类型返回值 w", text.find("let w").unwrap() + 4),
    ] {
        let hover = client
            .hover(uri, text, byte)
            .unwrap_or_else(|| panic!("{label}：声明的 hover 不该是 null"));
        assert!(
            !hover.markdown.contains("推断类型"),
            "{label}：Unknown 不该显示推断类型，实际 {}",
            hover.markdown
        );
        // 声明形态仍在（少一行推断，不是少整条 hover）
        assert!(hover.markdown.contains("binding"), "{}", hover.markdown);
    }
}

/// 光标落在空白上不给推断（否则行尾 / 缩进位置会随机冒出一个类型）；
/// 落在语法符号上则给出所在表达式的类型。
#[test]
fn stdio_hover_only_offers_a_type_on_a_real_symbol() {
    // 加号后故意多一个空格：那个位置的表达式推得出来（Integer），但光标不在符号上
    let text = "let a = 1\nlet sum = a +  1\n";
    let uri = "file:///stdio-hover-symbols.henosis";
    let mut client = Client::start();
    client.open(uri, text);
    let plus = text.find("a +").unwrap() + 2;
    assert!(
        client.hover(uri, text, plus + 1).is_none(),
        "空白位置不该给推断"
    );
    let on_plus = client.hover(uri, text, plus).expect("加号上应有推断");
    assert!(
        on_plus.markdown.contains(&inferred_line("Integer")),
        "{}",
        on_plus.markdown
    );
}

// ---- inlayHint（阶段 3）----

struct InlayHint {
    line: usize,
    character: usize,
    label: String,
    kind: Option<f64>,
    padding_left: bool,
}

/// 两类位置各至少一条：无注解绑定、无注解形参；且形状合规。
///
/// 语料故意**一整个文件**：形参 `x` 的类型只能从 `takes(42)` 回填，
/// 绑定 `ada` 只能从构造器调用推。
#[test]
fn stdio_inlay_hint_shows_unannotated_binding_and_param_types() {
    let text = r#"record User {
    name: Text
    age: Integer
}

fn takes(x) -> Integer => x

let ada = User(name: "ada", age: 36)
print(takes(42))
"#;
    let uri = "file:///stdio-inlay-types.henosis";
    let mut client = Client::start();
    client.open(uri, text);
    let hints = client.inlay_hint(uri, text, 0, text.len());
    assert!(!hints.is_empty(), "整篇范围里一个 inlayHint 都没有");

    // 1) 无注解绑定：插在 ada 后面，label 含冒号
    let ada = text.find("let ada").unwrap() + 7;
    let (line, character) = position_of(text, ada);
    let binding = hints
        .iter()
        .find(|hint| hint.line == line && hint.character == character)
        .unwrap_or_else(|| {
            panic!(
                "ada 后面没有 hint：{:?}",
                hints.iter().map(|h| (h.line, h.character, &h.label)).collect::<Vec<_>>()
            )
        });
    assert_eq!(binding.label, ": User", "label 必须自带冒号");
    assert_eq!(binding.kind, Some(1.0), "kind 必须是 1（Type）");
    assert!(!binding.padding_left, "label 里已有空格，paddingLeft 必须是 false");

    // 2) 无注解形参：插在 x 后面，类型来自调用点 takes(42)
    let param = text.find("takes(x)").unwrap() + 7;
    let (line, character) = position_of(text, param);
    let inferred_param = hints
        .iter()
        .find(|hint| hint.line == line && hint.character == character)
        .unwrap_or_else(|| panic!("形参 x 后面没有 hint：{hints:?}", hints = hints.iter().map(|h| (h.line, h.character, &h.label)).collect::<Vec<_>>()));
    assert_eq!(inferred_param.label, ": Integer", "形参类型要能从调用点回填");
}

/// 不显示的三类：已注解的、未知的（含 List<?> 这种半成品），且不是「什么都不返回」。
#[test]
fn stdio_inlay_hint_skips_annotated_and_unknown() {
    // n 已注解；empty 是空列表（List<?>，is_concrete 为假）；w 的初值没有可当类型的返回值
    let text = "let n: Integer = 1\nlet empty = []\nlet w = print(1)\nlet ok = \"fine\"\n";
    let uri = "file:///stdio-inlay-unknown.henosis";
    let mut client = Client::start();
    client.open(uri, text);
    let hints = client.inlay_hint(uri, text, 0, text.len());
    let labels: Vec<(&usize, &usize, &String)> = hints
        .iter()
        .map(|hint| (&hint.line, &hint.character, &hint.label))
        .collect();
    let at = |needle: &str, offset: usize| {
        let (line, character) = position_of(text, text.find(needle).unwrap() + offset);
        hints
            .iter()
            .find(|hint| hint.line == line && hint.character == character)
    };
    assert!(
        at("let n", 5).is_none(),
        "已注解的绑定不该再挂一个同类型 hint：{labels:?}"
    );
    assert!(
        at("let empty", 9).is_none(),
        "List<?> 这种半成品不该显示：{labels:?}"
    );
    assert!(
        at("let w", 5).is_none(),
        "推不出类型（print 没有返回值类型）不该显示：{labels:?}"
    );
    // 反向对照：同一份文件里能推出来的那条必须在，否则上面的「没有」可能只是没实现
    let ok = at("let ok", 6).expect("fine 的绑定应该有 hint");
    assert_eq!(ok.label, ": Text");
}

/// `range` 是性能验收：只返回请求范围内的 hint，范围外的连类型都不推。
#[test]
fn stdio_inlay_hint_only_returns_hints_inside_the_requested_range() {
    // 形参的调用点在请求范围之外（第 10 行），但形参本身在范围内：
    // 范围过滤只能限制「报哪些」，不能把类型推断的来源一起剪掉。
    let text = r#"fn takes(x) -> Integer => x

let first = 1
let second = "two"
let third = 3

print(takes(42))
"#;
    let uri = "file:///stdio-inlay-range.henosis";
    let mut client = Client::start();
    client.open(uri, text);

    // 1) 只请求第 3 行（`let second = "two"`）那一行的范围
    let line_start = text.find("let second").unwrap();
    let line_end = text.find("let third").unwrap();
    let hints = client.inlay_hint(uri, text, line_start, line_end);
    let expected = position_of(text, line_start + 10);
    assert_eq!(
        hints.len(),
        1,
        "范围里只有 second 这一条，实际 {:?}",
        hints.iter().map(|hint| (hint.line, hint.character, &hint.label)).collect::<Vec<_>>()
    );
    assert_eq!(
        (hints[0].line, hints[0].character),
        expected,
        "hint 位置不对"
    );
    assert_eq!(hints[0].label, ": Text");

    // 2) 只请求第 1 行（函数声明）：形参在范围内，调用点在第 10 行也必须能回填
    let fn_line_end = text.find("let first").unwrap();
    let fn_hints = client.inlay_hint(uri, text, 0, fn_line_end);
    let param = position_of(text, text.find("takes(x)").unwrap() + 7);
    assert!(
        fn_hints
            .iter()
            .any(|hint| (hint.line, hint.character) == param && hint.label == ": Integer"),
        "范围外的调用点仍要被用来回填形参：{:?}",
        fn_hints.iter().map(|hint| (hint.line, hint.character, &hint.label)).collect::<Vec<_>>()
    );

    // 3) 整篇范围里 first / second / third 各有 hint，说明第 1 步的「只有 1 条」确实来自范围
    let all = client.inlay_hint(uri, text, 0, text.len());
    for (needle, label) in [("let first", ": Integer"), ("let second", ": Text"), ("let third", ": Integer")] {
        let name = needle.trim_start_matches("let ");
        let position = position_of(text, text.find(needle).unwrap() + 4 + name.len());
        assert!(
            all.iter()
                .any(|hint| (hint.line, hint.character) == position && hint.label == label),
            "{needle} 应有 {label}：{:?}",
            all.iter().map(|hint| (hint.line, hint.character, &hint.label)).collect::<Vec<_>>()
        );
    }
}

/// lint 自己的诊断（命名 / 未使用）不能因为合并而丢失。
#[test]
fn stdio_keeps_lint_diagnostics() {
    let text = "let unused = 1\nrecord point { X: Integer }\n";
    let mut client = Client::start();
    let items = client.open("file:///stdio-lint.henosis", text);
    let codes = ranges(&items).into_iter().map(|r| r.code).collect::<Vec<_>>();
    assert!(codes.iter().any(|c| c == "unused-variable"), "{items:?}");
    assert!(codes.iter().any(|c| c == "naming/type"), "{items:?}");
}

// ---- documentHighlight / typeDefinition（阶段 5）----

#[derive(Debug)]
struct Highlight {
    start: (usize, usize),
    end: (usize, usize),
    kind: Option<f64>,
}

/// 某个字节处的名字对应的 LSP range（起点、终点）。
fn span_of(text: &str, byte: usize, name: &str) -> ((usize, usize), (usize, usize)) {
    (position_of(text, byte), position_of(text, byte + name.len()))
}

/// 声明必须在高亮结果里 —— 这一点与 references 的 includeDeclaration 开关**无关**：
/// 规范里 documentHighlight 没有那个开关，漏掉声明就是漏了一处高亮。
#[test]
fn stdio_document_highlight_includes_the_declaration() {
    let text = "fn area(w: Integer, h: Integer) -> Integer => w * h\nfn main() {\n    let a = area(1, 2)\n    let b = area(3, 4)\n}\n";
    let uri = "file:///stdio-highlight.henosis";
    let mut client = Client::start();
    client.open(uri, text);
    let declaration = span_of(text, text.find("area(").unwrap(), "area");
    let first_call = span_of(text, text.find("area(1").unwrap(), "area");
    let second_call = span_of(text, text.find("area(3").unwrap(), "area");
    // 声明处与调用处必须对称，结果里**都**有声明
    for (label, byte) in [
        ("声明处", text.find("area(").unwrap()),
        ("调用处", text.find("area(3").unwrap()),
    ] {
        let highlights = client.highlight(uri, text, byte);
        let spans: Vec<((usize, usize), (usize, usize))> =
            highlights.iter().map(|item| (item.start, item.end)).collect();
        assert_eq!(
            spans,
            vec![declaration, first_call, second_call],
            "{label}：高亮应含声明 + 两处调用"
        );
        for item in &highlights {
            assert_eq!(item.kind, Some(1.0), "kind 只报 Text（1），实际 {:?}", item.kind);
            assert_eq!(item.start.0, item.end.0, "{label}：标识符不跨行");
            assert_eq!(item.end.1 - item.start.1, "area".len(), "{label}：range 只盖住名字");
        }
    }
    // 非符号位置（注释 / 空白）：空数组，不是 null
    let comment = text.len();
    assert!(client.highlight(uri, text, comment).is_empty(), "文末空白不该有高亮");
}

/// 跳到「类型的声明」：绑定与注解两种落点各一条；泛型（内建）一律 null。
#[test]
fn stdio_type_definition_jumps_to_the_type_declaration() {
    let text = "record User {\n    name: Text\n}\n\nfn main() {\n    let ada = User(name: \"ada\")\n    let xs: List<Integer> = [1, 2]\n    print(ada)\n    print(xs)\n}\n";
    let uri = "file:///stdio-typedef.henosis";
    let mut client = Client::start();
    client.open(uri, text);
    let record = span_of(text, text.find("record User").unwrap() + "record ".len(), "User");
    // 1) 绑定 ada 的推断类型是 User → record User
    assert_eq!(
        client.type_definition(uri, text, text.find("let ada").unwrap() + "let ".len()),
        Some(record),
        "ada 的类型是 User"
    );
    // 2) 光标就在注解里的类型名上
    let annotation = text.find("User(name").unwrap();
    assert_eq!(client.type_definition(uri, text, annotation), Some(record), "构造器里的 User");
    // 3) 泛型：List<Integer> 的基础类型是内建 List，没有声明可跳 → null
    assert_eq!(
        client.type_definition(uri, text, text.find("let xs").unwrap() + "let ".len()),
        None,
        "内建泛型不该猜一个目标"
    );
    assert_eq!(
        client.type_definition(uri, text, text.find("Integer").unwrap()),
        None,
        "内建标量类型没有声明"
    );
    // 4) 空白处
    assert_eq!(client.type_definition(uri, text, text.len()), None);
}

/// 性能验收：documentHighlight 每次光标移动都会请求，不能每次重解析整个文件。
///
/// 冷请求（didOpen 之后第一次）必须 parse + collect + resolve；热请求只做定位。
/// 这里用**同一进程**的冷 / 热对比：一旦缓存被拿掉，两者会回到同一数量级，断言随即转红。
/// 合成文档约 500 行 / 17 KB —— 接近「大文件」而不是 hello world。
#[test]
fn stdio_document_highlight_is_cached_between_cursor_moves() {
    let mut text = String::new();
    for index in 0..120 {
        text.push_str(&format!("record R{index} {{ a: Integer  b: Text }}\n"));
        text.push_str(&format!(
            "fn f{index}(x: R{index}) -> Integer => x.a + {index}\n"
        ));
        text.push_str(&format!(
            "fn g{index}() -> Integer {{ let v{index}: Integer = f{index}(R{index}(a: {index}, b: \"s\"))  v{index} }}\n"
        ));
    }
    let uri = "file:///stdio-highlight-perf.henosis";
    let mut client = Client::start();
    client.open(uri, &text);
    let byte = text.find("let v0").unwrap() + "let ".len();

    let cold_started = Instant::now();
    let cold = client.highlight(uri, &text, byte);
    let cold_ms = cold_started.elapsed().as_secs_f64() * 1000.0;
    assert!(cold.len() >= 2, "高亮结果至少含声明与一处引用：{cold:?}");

    let mut warm = Vec::new();
    for _ in 0..30 {
        let started = Instant::now();
        let items = client.highlight(uri, &text, byte);
        warm.push(started.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(items.len(), cold.len(), "热请求结果必须与冷请求一致");
    }
    warm.sort_by(|a, b| a.partial_cmp(b).expect("耗时不会是 NaN"));
    let warm_median = warm[warm.len() / 2];
    eprintln!(
        "documentHighlight：{} 字节 / 冷 {cold_ms:.2} ms / 热中位数 {warm_median:.3} ms",
        text.len()
    );
    assert!(
        warm_median * 3.0 < cold_ms,
        "文档级分析缓存没生效：冷 {cold_ms:.2} ms、热中位数 {warm_median:.3} ms（热应当快一个数量级）"
    );
    assert!(
        warm_median < 5.0,
        "热请求中位数 {warm_median:.3} ms，超出「每次光标移动都要快」的可接受范围"
    );
}

// ---- 文档级缓存里的 CallTyper（阶段 6）----

/// hover 的推断类型必须跟着**当前**源码走，而不是建缓存时那份。
///
/// 形参 `x` 自己没有标注，类型只能从调用点回填（`echo(1)` → Integer、
/// `echo("s")` → Text）。所以这条同时钉住两件事：didChange 之后整份
/// `DocAnalysis`（AST + 符号表 + `CallTyper`）作废，且缓存下来的类型环境
/// 没有停在旧文本上——这正是「值变了但缓存没失效」的典型形态。
#[test]
fn stdio_hover_type_follows_did_change() {
    let before = "fn echo(x) -> Text => x\nfn main() -> Text {\n    let v = echo(1)\n    v\n}\n";
    let after =
        "fn echo(x) -> Text => x\nfn main() -> Text {\n    let v = echo(\"s\")\n    v\n}\n";
    let uri = "file:///stdio-call-typer.henosis";
    let mut client = Client::start();
    client.open(uri, before);
    let byte = before.find("=> x").expect("语料里有 => x") + 3;
    let first = client
        .hover(uri, before, byte)
        .expect("第一次 hover 不该是 null");
    assert!(
        first.markdown.contains(&inferred_line("Integer")),
        "before: {}",
        first.markdown
    );
    client.change(uri, after);
    let second = client
        .hover(uri, after, byte)
        .expect("改完再 hover 不该是 null");
    assert!(
        second.markdown.contains(&inferred_line("Text")),
        "调用点换成 echo(\"s\") 后必须推成 Text：{}",
        second.markdown
    );
    assert!(
        !second.markdown.contains(&inferred_line("Integer")),
        "旧类型没被换掉，说明缓存的 CallTyper 没跟着失效：{}",
        second.markdown
    );
}

/// 重复 hover / typeDefinition 必须走文档级缓存。
///
/// 热请求要是还在每次重建 `CallTyper`，这里会以两个数量级的差距失败
/// （阶段 5 实测：17.5 KB 文件上 hover 161.9 ms、typeDefinition 139.5 ms）。
#[test]
fn stdio_hover_and_type_definition_warm_requests_stay_fast() {
    let mut text = String::new();
    for index in 0..120 {
        text.push_str(&format!("record R{index} {{ a: Integer  b: Text }}\n"));
        text.push_str(&format!(
            "fn f{index}(x: R{index}) -> Integer => x.a + {index}\n"
        ));
        text.push_str(&format!(
            "fn g{index}() -> Integer {{ let v{index}: Integer = f{index}(R{index}(a: {index}, b: \"s\"))  v{index} }}\n"
        ));
    }
    let uri = "file:///stdio-hover-perf.henosis";
    let mut client = Client::start();
    client.open(uri, &text);
    let byte = text.find("let v0").expect("语料里有 let v0") + "let ".len();

    /// 冷一次（建缓存）+ 热 30 次，断言热中位数既远快于冷、又落在个位数毫秒。
    macro_rules! measure {
        ($label:expr, $call:expr) => {{
            let cold_started = Instant::now();
            let _ = $call;
            let cold_ms = cold_started.elapsed().as_secs_f64() * 1000.0;
            let mut warm = Vec::new();
            for _ in 0..30 {
                let started = Instant::now();
                let _ = $call;
                warm.push(started.elapsed().as_secs_f64() * 1000.0);
            }
            warm.sort_by(|a, b| a.partial_cmp(b).expect("耗时不会是 NaN"));
            let warm_median = warm[warm.len() / 2];
            eprintln!(
                "{}：{} 字节 / 冷 {cold_ms:.2} ms / 热中位数 {warm_median:.3} ms",
                $label,
                text.len()
            );
            (cold_ms, warm_median)
        }};
    }
    let (hover_cold, hover_warm) = measure!("hover", client.hover(uri, &text, byte));
    let (typedef_cold, typedef_warm) = measure!("typeDefinition", client.type_definition(uri, &text, byte));

    // 冷热差距只对 hover 断言：它才是那个「第一请求要建整份文档分析」的人。
    // typeDefinition 复用的就是 hover 建好的缓存（同一个 `ServerState`），
    // 它的冷请求本来就该和热请求一样快——这里断言差距反而是在测上一次调用。
    assert!(
        hover_warm * 3.0 < hover_cold,
        "hover：文档级缓存没生效——冷 {hover_cold:.2} ms、热中位数 {hover_warm:.3} ms"
    );
    eprintln!("typeDefinition 冷请求（缓存已被 hover 建好）：{typedef_cold:.2} ms");
    for (label, warm) in [("hover", hover_warm), ("typeDefinition", typedef_warm)] {
        // 共享 CI runner 上 5 ms 会抖（实测 6 ms），但缓存失效是 100+ ms 量级；
        // 这条断言只需区分「命中文档缓存」与「每次重建 CallTyper」，不测机器性能。
        assert!(
            warm < 25.0,
            "{label}：热请求中位数 {warm:.3} ms，看起来文档级缓存未命中"
        );
    }
}
