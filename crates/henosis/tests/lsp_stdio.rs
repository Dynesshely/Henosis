//! `henosis lsp --stdio` 的**真 stdio** 测试：走真实进程、真实 JSON-RPC，不是直接调函数。
//!
//! 为什么必须这样测：阶段 1 的核心是「publishDiagnostics 里能看到 check 的错误，且区间不是零宽」，
//! 这条链路跨 `lsp.rs` 的合并、token→字节换算、JSON 序列化三段；只测 `diagnostics_for` 会漏掉
//! 「通知没发出去」「range 字段名写错」这类问题。

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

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

    /// initialize → initialized → didOpen，返回 publishDiagnostics 里的 diagnostics 数组。
    fn open(&mut self, uri: &str, text: &str) -> Vec<henosis::json::Json> {
        self.send(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"processId":null,"rootUri":null,"capabilities":{}}}"#);
        self.wait_for("\"id\":1");
        self.send(r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#);
        let escaped = text
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n");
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