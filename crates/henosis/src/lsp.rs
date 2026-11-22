//! 最小 LSP 服务（stdio + JSON-RPC），契约见 docs/ecosystem/lsp.md。
//!
//! 已实现：initialize / didOpen / didChange / didClose（诊断）、formatting、
//! documentSymbol、completion（基础）、shutdown / exit。
//! 未实现：semanticTokens、definition、hover、codeAction。

use crate::fmt::format_source;
use crate::json::{self, Json};
use crate::lint;
use crate::parser::{Node, NodeKind, parse};
use crate::symbols::collect;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, BufWriter, Write};

pub fn serve_stdio() -> std::io::Result<()> {
    let stdin = std::io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let stdout = std::io::stdout();
    let mut writer = BufWriter::new(stdout.lock());
    let mut docs: HashMap<String, String> = HashMap::new();

    loop {
        let Some(body) = read_message(&mut reader)? else {
            return Ok(());
        };
        let Some(message) = json::parse(&body) else {
            continue;
        };
        let method = message
            .get("method")
            .and_then(|m| m.as_str())
            .unwrap_or("")
            .to_string();
        if method == "exit" {
            return Ok(());
        }
        let id = message.get("id").cloned();
        let params = message.get("params").cloned().unwrap_or(Json::Null);
        for out in handle(&method, &params, &mut docs, id.as_ref()) {
            write_message(&mut writer, &out)?;
        }
    }
}

fn respond(id: Option<&Json>, result: Json) -> String {
    let id = id.cloned().unwrap_or(Json::Null);
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{}}}",
        json::render(&id),
        json::render(&result)
    )
}

fn empty_object() -> Json {
    Json::Obj(Vec::new())
}

fn handle(
    method: &str,
    params: &Json,
    docs: &mut HashMap<String, String>,
    id: Option<&Json>,
) -> Vec<String> {
    match method {
        "initialize" => vec![respond(
            id,
            Json::Obj(vec![
                (
                    "capabilities".into(),
                    Json::Obj(vec![
                        ("textDocumentSync".into(), Json::Num(1.0)),
                        ("documentFormattingProvider".into(), Json::Bool(true)),
                        ("documentSymbolProvider".into(), Json::Bool(true)),
                        (
                            "completionProvider".into(),
                            Json::Obj(vec![(
                                "triggerCharacters".into(),
                                Json::Arr(vec![Json::Str(".".into()), Json::Str(":".into())]),
                            )]),
                        ),
                        (
                            "semanticTokensProvider".into(),
                            Json::Obj(vec![
                                (
                                    "legend".into(),
                                    Json::Obj(vec![
                                        (
                                            "tokenTypes".into(),
                                            Json::Arr(
                                                crate::semantic::TOKEN_TYPES
                                                    .iter()
                                                    .map(|t| Json::Str((*t).into()))
                                                    .collect(),
                                            ),
                                        ),
                                        (
                                            "tokenModifiers".into(),
                                            Json::Arr(
                                                crate::semantic::TOKEN_MODIFIERS
                                                    .iter()
                                                    .map(|m| Json::Str((*m).into()))
                                                    .collect(),
                                            ),
                                        ),
                                    ]),
                                ),
                                ("full".into(), Json::Bool(true)),
                            ]),
                        ),
                        ("hoverProvider".into(), Json::Bool(false)),
                        ("definitionProvider".into(), Json::Bool(false)),
                    ]),
                ),
                (
                    "serverInfo".into(),
                    Json::Obj(vec![
                        ("name".into(), Json::Str("henosis".into())),
                        ("version".into(), Json::Str(env!("CARGO_PKG_VERSION").into())),
                    ]),
                ),
            ]),
        )],
        "initialized" | "$/setTrace" => Vec::new(),
        "shutdown" => vec![respond(id, Json::Null)],
        "textDocument/didOpen" => {
            let Some(uri) = uri_of(params) else { return Vec::new() };
            let Some(text) = params.get("textDocument").and_then(|d| d.get("text")).and_then(|t| t.as_str()) else {
                return Vec::new();
            };
            docs.insert(uri.clone(), text.to_string());
            vec![diagnostics_notification(&uri, docs)]
        }
        "textDocument/didChange" => {
            let Some(uri) = uri_of(params) else { return Vec::new() };
            let Some(text) = params
                .get("contentChanges")
                .and_then(|c| c.as_arr().last())
                .and_then(|c| c.get("text"))
                .and_then(|t| t.as_str())
            else {
                return Vec::new();
            };
            docs.insert(uri.clone(), text.to_string());
            vec![diagnostics_notification(&uri, docs)]
        }
        "textDocument/didClose" => {
            let Some(uri) = uri_of(params) else { return Vec::new() };
            docs.remove(&uri);
            vec![push_empty_diagnostics(uri)]
        }
        "textDocument/formatting" => {
            let Some(uri) = uri_of(params) else { return vec![respond(id, Json::Arr(Vec::new()))] };
            let Some(text) = docs.get(&uri) else { return vec![respond(id, Json::Arr(Vec::new()))] };
            let formatted = format_source(&crate::fmt::normalize_spacing(&crate::fmt::reindent(text)));
            if formatted == *text {
                return vec![respond(id, Json::Arr(Vec::new()))];
            }
            let (line, character) = offset_position(text, text.len());
            let edit = Json::Obj(vec![
                (
                    "range".into(),
                    Json::Obj(vec![
                        (
                            "start".into(),
                            Json::Obj(vec![
                                ("line".into(), Json::Num(0.0)),
                                ("character".into(), Json::Num(0.0)),
                            ]),
                        ),
                        (
                            "end".into(),
                            Json::Obj(vec![
                                ("line".into(), Json::Num(line as f64)),
                                ("character".into(), Json::Num(character as f64)),
                            ]),
                        ),
                    ]),
                ),
                ("newText".into(), Json::Str(formatted)),
            ]);
            vec![respond(id, Json::Arr(vec![edit]))]
        }
        "textDocument/semanticTokens/full" => {
            let Some(uri) = uri_of(params) else {
                return vec![respond(id, Json::Obj(vec![("data".into(), Json::Arr(Vec::new()))]))];
            };
            let Some(text) = docs.get(&uri) else {
                return vec![respond(id, Json::Obj(vec![("data".into(), Json::Arr(Vec::new()))]))];
            };
            let data = crate::semantic::tokens_data(text)
                .into_iter()
                .map(|n| Json::Num(n as f64))
                .collect();
            vec![respond(id, Json::Obj(vec![("data".into(), Json::Arr(data))]))]
        }
        "textDocument/documentSymbol" => {
            let Some(uri) = uri_of(params) else { return vec![respond(id, Json::Arr(Vec::new()))] };
            let Some(text) = docs.get(&uri) else { return vec![respond(id, Json::Arr(Vec::new()))] };
            vec![respond(id, Json::Arr(document_symbols(text)))]
        }
        "textDocument/completion" => {
            let Some(uri) = uri_of(params) else { return vec![respond(id, empty_object())] };
            let Some(text) = docs.get(&uri) else { return vec![respond(id, empty_object())] };
            let items = completion_items(text);
            vec![respond(
                id,
                Json::Obj(vec![("items".into(), Json::Arr(items))]),
            )]
        }
        _ => {
            if id.is_some() {
                vec![respond(id, Json::Null)]
            } else {
                Vec::new()
            }
        }
    }
}

fn uri_of(params: &Json) -> Option<String> {
    params
        .get("textDocument")
        .and_then(|d| d.get("uri"))
        .and_then(|u| u.as_str())
        .map(|s| s.to_string())
}

fn push_empty_diagnostics(uri: String) -> String {
    notification(
        "textDocument/publishDiagnostics",
        Json::Obj(vec![
            ("uri".into(), Json::Str(uri)),
            ("diagnostics".into(), Json::Arr(Vec::new())),
        ]),
    )
}

fn notification(method: &str, params: Json) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"method\":\"{}\",\"params\":{}}}",
        method,
        json::render(&params)
    )
}

fn read_message(reader: &mut impl BufRead) -> std::io::Result<Option<String>> {
    let mut length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Ok(None);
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
        return Ok(None);
    }
    let mut buffer = vec![0u8; length];
    reader.read_exact(&mut buffer)?;
    Ok(Some(String::from_utf8_lossy(&buffer).to_string()))
}

fn write_message(writer: &mut impl Write, body: &str) -> std::io::Result<()> {
    write!(writer, "Content-Length: {}\r\n\r\n{}", body.len(), body)?;
    writer.flush()
}

fn diagnostics_notification(uri: &str, docs: &HashMap<String, String>) -> String {
    let text = docs.get(uri).cloned().unwrap_or_default();
    let items: Vec<Json> = lint::lint(&text)
        .into_iter()
        .map(|d| {
            let start = position_of(&text, d.line, d.column);
            let end = Json::Obj(vec![
                ("line".into(), Json::Num(d.line as f64 - 1.0)),
                ("character".into(), Json::Num((d.column - 1 + d.length.max(1)) as f64)),
            ]);
            Json::Obj(vec![
                (
                    "range".into(),
                    Json::Obj(vec![("start".into(), start), ("end".into(), end)]),
                ),
                (
                    "severity".into(),
                    Json::Num(match d.severity {
                        lint::Severity::Error => 1.0,
                        lint::Severity::Warning => 2.0,
                        lint::Severity::Info => 3.0,
                    }),
                ),
                ("source".into(), Json::Str("henosis".into())),
                ("code".into(), Json::Str(d.code.into())),
                ("message".into(), Json::Str(d.message)),
            ])
        })
        .collect();
    notification(
        "textDocument/publishDiagnostics",
        Json::Obj(vec![
            ("uri".into(), Json::Str(uri.to_string())),
            ("diagnostics".into(), Json::Arr(items)),
        ]),
    )
}

fn position_of(text: &str, line1: usize, column1: usize) -> Json {
    let _ = text;
    Json::Obj(vec![
        ("line".into(), Json::Num(line1 as f64 - 1.0)),
        ("character".into(), Json::Num(column1 as f64 - 1.0)),
    ])
}

fn offset_position(text: &str, byte: usize) -> (usize, usize) {
    let upto = &text[..byte.min(text.len())];
    let line = upto.matches('\n').count();
    let line_start = upto.rfind('\n').map(|i| i + 1).unwrap_or(0);
    (line, text[line_start..byte.min(text.len())].chars().count())
}

fn document_symbols(text: &str) -> Vec<Json> {
    let parsed = parse(text);
    let mut out = Vec::new();
    for node in &parsed.root.children {
        let (kind, name) = match node.kind {
            NodeKind::Fn => (12.0, node.text.clone()),
            NodeKind::Record => (23.0, node.text.clone()),
            NodeKind::Class => (5.0, node.text.clone()),
            NodeKind::Interface => (11.0, node.text.clone()),
            NodeKind::TypeAlias => (26.0, type_alias_name(node)),
            NodeKind::View => (12.0, node.text.clone()),
            NodeKind::Test => (12.0, node.text.clone().map(|t| t.trim_matches('"').to_string())),
            _ => continue,
        };
        let Some(name) = name else { continue };
        let start = parsed.tokens.get(node.start).map(|t| t.start).unwrap_or(0);
        let (line, character) = offset_position(text, start);
        out.push(Json::Obj(vec![
            ("name".into(), Json::Str(name)),
            ("kind".into(), Json::Num(kind)),
            (
                "range".into(),
                Json::Obj(vec![
                    (
                        "start".into(),
                        Json::Obj(vec![
                            ("line".into(), Json::Num(line as f64)),
                            ("character".into(), Json::Num(character as f64)),
                        ]),
                    ),
                    (
                        "end".into(),
                        Json::Obj(vec![
                            ("line".into(), Json::Num(line as f64)),
                            ("character".into(), Json::Num((character + 1) as f64)),
                        ]),
                    ),
                ]),
            ),
        ]));
    }
    out
}

fn type_alias_name(node: &Node) -> Option<String> {
    node.children
        .iter()
        .find(|c| c.kind == NodeKind::UnionType)
        .and_then(|c| c.text.clone())
}

const KEYWORDS: &[&str] = &[
    "let", "var", "const", "fn", "function", "class", "record", "interface", "extend", "implements",
    "override", "macro", "comptime", "import", "as", "from", "for", "in", "while", "if", "then",
    "else", "switch", "when", "return", "break", "continue", "test", "snapshot", "view",
    "transaction", "on", "fail", "expect", "with", "quote", "builtIn", "true", "false", "null",
    "and", "or", "not", "is", "by", "ref", "value",
];

fn completion_items(text: &str) -> Vec<Json> {
    let parsed = parse(text);
    let table = collect(&parsed.root);
    let mut items: Vec<Json> = Vec::new();
    for symbol in table.symbols.iter().take(400) {
        let kind = match symbol.kind {
            "fn" => 3.0,
            "class" | "record" | "interface" => 7.0,
            "variant" => 20.0,
            _ => 6.0,
        };
        items.push(Json::Obj(vec![
            ("label".into(), Json::Str(symbol.name.clone())),
            ("kind".into(), Json::Num(kind)),
            ("detail".into(), Json::Str(symbol.kind.to_string())),
        ]));
    }
    for keyword in KEYWORDS {
        items.push(Json::Obj(vec![
            ("label".into(), Json::Str((*keyword).into())),
            ("kind".into(), Json::Num(14.0)),
        ]));
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_symbols_cover_top_level_declarations() {
        let src = "record Point { x: Integer }\nclass Circle(let r: Integer) { fn area() -> Integer => r }\nfn f() -> Integer => 1\ntype Action = Attack | Defend\n";
        let symbols = document_symbols(src);
        let names: Vec<String> = symbols
            .iter()
            .filter_map(|s| s.get("name").and_then(|n| n.as_str()).map(|n| n.to_string()))
            .collect();
        assert!(names.contains(&"Point".to_string()), "{names:?}");
        assert!(names.contains(&"Circle".to_string()), "{names:?}");
        assert!(names.contains(&"f".to_string()), "{names:?}");
    }

    #[test]
    fn completion_includes_declarations_and_keywords() {
        let items = completion_items("fn helper() -> Integer => 1\n");
        let labels: Vec<String> = items
            .iter()
            .filter_map(|i| i.get("label").and_then(|l| l.as_str()).map(|l| l.to_string()))
            .collect();
        assert!(labels.contains(&"helper".to_string()));
        assert!(labels.contains(&"fn".to_string()));
    }

    #[test]
    fn diagnostics_are_reported_for_open_document() {
        let mut docs = HashMap::new();
        let params = json::parse(r#"{"textDocument":{"uri":"file:///a.henosis","text":"fn f() -> Integer => 1\nfn f() -> Integer => 2\n"}}"#).unwrap();
        docs.insert("file:///a.henosis".to_string(), "fn f() -> Integer => 1\nfn f() -> Integer => 2\n".to_string());
        let out = handle("textDocument/didOpen", &params, &mut docs, None);
        assert_eq!(out.len(), 1);
        assert!(out[0].contains("duplicate-definition"), "{}", out[0]);
    }
}
