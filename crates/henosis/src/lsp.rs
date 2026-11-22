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
                        ("foldingRangeProvider".into(), Json::Bool(true)),
                        (
                            "codeActionProvider".into(),
                            Json::Obj(vec![(
                                "codeActionKinds".into(),
                                Json::Arr(vec![Json::Str("quickfix".into())]),
                            )]),
                        ),
                        ("hoverProvider".into(), Json::Bool(true)),
                        ("definitionProvider".into(), Json::Bool(true)),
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
        "textDocument/foldingRange" => {
            let Some(uri) = uri_of(params) else { return vec![respond(id, Json::Arr(Vec::new()))] };
            let Some(text) = docs.get(&uri) else { return vec![respond(id, Json::Arr(Vec::new()))] };
            vec![respond(id, Json::Arr(folding_ranges(text)))]
        }
        "textDocument/codeAction" => {
            let Some(uri) = uri_of(params) else { return vec![respond(id, Json::Arr(Vec::new()))] };
            let Some(text) = docs.get(&uri) else { return vec![respond(id, Json::Arr(Vec::new()))] };
            let range = params.get("range").cloned().unwrap_or(Json::Null);
            vec![respond(id, Json::Arr(code_actions(text, &range)))]
        }
        "textDocument/hover" => {
            let Some(uri) = uri_of(params) else { return vec![respond(id, Json::Null)] };
            let position = params.get("position").cloned().unwrap_or(Json::Null);
            let Some(text) = docs.get(&uri) else { return vec![respond(id, Json::Null)] };
            let byte = position_to_byte(text, &position);
            match word_at(text, byte) {
                Some((start, end, word)) => match find_symbol(text, &word, start) {
                    Some((kind, type_name, decl)) => {
                        let mut value = format!("{kind} {word}");
                        if let Some(ty) = type_name {
                            value.push_str(&format!(": {ty}"));
                        }
                        let (line, character) = offset_position(text, start);
                        let (end_line, end_character) = offset_position(text, end);
                        vec![respond(
                            id,
                            Json::Obj(vec![
                                (
                                    "contents".into(),
                                    Json::Obj(vec![
                                        ("kind".into(), Json::Str("markdown".into())),
                                        ("value".into(), Json::Str(format!("```henosis\n{value}\n```"))),
                                    ]),
                                ),
                                (
                                    "range".into(),
                                    range_json(line, character, end_line, end_character),
                                ),
                            ]),
                        )]
                    }
                    None => vec![respond(id, Json::Null)],
                },
                None => vec![respond(id, Json::Null)],
            }
        }
        "textDocument/definition" => {
            let Some(uri) = uri_of(params) else { return vec![respond(id, Json::Null)] };
            let position = params.get("position").cloned().unwrap_or(Json::Null);
            let Some(text) = docs.get(&uri) else { return vec![respond(id, Json::Null)] };
            let byte = position_to_byte(text, &position);
            match word_at(text, byte) {
                Some((start, _, word)) => match find_symbol(text, &word, start) {
                    Some((_, _, decl)) => {
                        let (line, character) = offset_position(text, decl);
                        vec![respond(
                            id,
                            Json::Obj(vec![
                                ("uri".into(), Json::Str(uri.clone())),
                                ("range".into(), range_json(line, character, line, character + word.chars().count())),
                            ]),
                        )]
                    }
                    // 本地找不到就查导入的模块
                    None => match find_imported_symbol(&uri, text, &word) {
                        Some((target_uri, line, character)) => vec![respond(
                            id,
                            Json::Obj(vec![
                                ("uri".into(), Json::Str(target_uri)),
                                ("range".into(), range_json(line, character, line, character + word.chars().count())),
                            ]),
                        )],
                        None => vec![respond(id, Json::Null)],
                    },
                },
                None => vec![respond(id, Json::Null)],
            }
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

/// 折叠范围：由花括号/圆括号配对得出（跨行才折叠）。
fn folding_ranges(text: &str) -> Vec<Json> {
    use crate::lexer::{lex, TokenKind};
    let tokens = lex(text).unwrap_or_default();
    let mut stack: Vec<(String, usize)> = Vec::new();
    let mut out = Vec::new();
    for token in &tokens {
        let slice = &text[token.start.min(text.len())..token.end.min(text.len())];
        if token.kind != TokenKind::Punct {
            continue;
        }
        match slice {
            "{" | "(" | "[" => {
                let (line, _) = offset_position(text, token.start);
                stack.push((slice.to_string(), line));
            }
            "}" | ")" | "]" => {
                if let Some((open, start_line)) = stack.pop() {
                    let _ = open;
                    let (end_line, _) = offset_position(text, token.start);
                    if end_line > start_line {
                        out.push(Json::Obj(vec![
                            ("startLine".into(), Json::Num(start_line as f64)),
                            ("endLine".into(), Json::Num(end_line as f64)),
                            ("kind".into(), Json::Str("region".into())),
                        ]));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn code_actions(text: &str, range: &Json) -> Vec<Json> {
    let mut out = Vec::new();
    let line = range.get("start").and_then(|s| s.get("line")).and_then(|v| v.as_usize()).unwrap_or(0);
    for diagnostic in lint::lint(text) {
        if diagnostic.line.saturating_sub(1) != line {
            continue;
        }
        let (title, replacement) = match diagnostic.code {
            "unused-variable" => {
                let name = text
                    .lines()
                    .nth(diagnostic.line.saturating_sub(1))
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or_default()
                    .trim_end_matches(':')
                    .to_string();
                if name.is_empty() {
                    continue;
                }
                (
                    format!("标记 {name} 为有意未使用（加下划线前缀）"),
                    format!("_{name}"),
                )
            }
            "naming/type" => {
                let raw = text
                    .lines()
                    .nth(diagnostic.line.saturating_sub(1))
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or_default()
                    .to_string();
                if raw.is_empty() {
                    continue;
                }
                let mut chars = raw.chars();
                let Some(first) = chars.next() else { continue };
                (
                    format!("改为 PascalCase：{}", first.to_uppercase().collect::<String>() + chars.as_str()),
                    first.to_uppercase().collect::<String>() + chars.as_str(),
                )
            }
            _ => continue,
        };
        let start = line;
        let range = Json::Obj(vec![
            (
                "start".into(),
                Json::Obj(vec![
                    ("line".into(), Json::Num(start as f64)),
                    ("character".into(), Json::Num(diagnostic.column as f64 - 1.0)),
                ]),
            ),
            (
                "end".into(),
                Json::Obj(vec![
                    ("line".into(), Json::Num(start as f64)),
                    (
                        "character".into(),
                        Json::Num((diagnostic.column - 1 + diagnostic.length) as f64),
                    ),
                ]),
            ),
        ]);
        out.push(Json::Obj(vec![
            ("title".into(), Json::Str(title)),
            ("kind".into(), Json::Str("quickfix".into())),
            (
                "edit".into(),
                Json::Obj(vec![(
                    "changes".into(),
                    Json::Obj(vec![(
                        "*".into(),
                        Json::Arr(vec![Json::Obj(vec![
                            ("range".into(), range),
                            ("newText".into(), Json::Str(replacement)),
                        ])]),
                    )]),
                )]),
            ),
        ]));
    }
    out
}

fn range_json(start_line: usize, start_char: usize, end_line: usize, end_char: usize) -> Json {
    Json::Obj(vec![
        (
            "start".into(),
            Json::Obj(vec![
                ("line".into(), Json::Num(start_line as f64)),
                ("character".into(), Json::Num(start_char as f64)),
            ]),
        ),
        (
            "end".into(),
            Json::Obj(vec![
                ("line".into(), Json::Num(end_line as f64)),
                ("character".into(), Json::Num(end_char as f64)),
            ]),
        ),
    ])
}

fn position_to_byte(text: &str, position: &Json) -> usize {
    let line = position.get("line").and_then(|v| v.as_usize()).unwrap_or(0);
    let character = position.get("character").and_then(|v| v.as_usize()).unwrap_or(0);
    let mut byte = 0usize;
    let mut current = 0usize;
    for (index, ch) in text.char_indices() {
        if current == line {
            break;
        }
        if ch == '\n' {
            current += 1;
            byte = index + 1;
        }
    }
    let mut units = 0usize;
    let mut index = byte;
    while index < text.len() && units < character {
        let ch = text[index..].chars().next().unwrap();
        units += ch.len_utf16();
        index += ch.len_utf8();
    }
    index
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

fn word_at(text: &str, byte: usize) -> Option<(usize, usize, String)> {
    let mut start = byte.min(text.len());
    while start > 0 {
        let prev = text[..start].chars().next_back()?;
        if !is_word_char(prev) {
            break;
        }
        start -= prev.len_utf8();
    }
    let mut end = byte.min(text.len());
    while end < text.len() {
        let next = text[end..].chars().next()?;
        if !is_word_char(next) {
            break;
        }
        end += next.len_utf8();
    }
    if start == end {
        return None;
    }
    Some((start, end, text[start..end].to_string()))
}

fn find_symbol(text: &str, word: &str, at: usize) -> Option<(String, Option<String>, usize)> {
    let parsed = parse(text);
    let table = collect(&parsed.root);
    let mut candidates: Vec<_> = table
        .symbols
        .iter()
        .filter(|s| s.name == word)
        .collect();
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by_key(|s| s.start);
    let byte_of = |index: usize| parsed.tokens.get(index).map(|t| t.start).unwrap_or(0);
    let chosen = candidates
        .iter()
        .filter(|s| byte_of(s.start) <= at)
        .next_back()
        .copied()
        .unwrap_or(candidates[0]);
    // 声明关键字本身不是标识符：跳到紧随其后的名字
    let mut decl = byte_of(chosen.start);
    if let Some(token) = parsed.tokens.get(chosen.start) {
        let text_of = &text[token.start.min(text.len())..token.end.min(text.len())];
        if matches!(
            text_of,
            "fn" | "function" | "record" | "class" | "interface" | "let" | "var" | "const"
        ) {
            if let Some(next) = parsed.tokens.get(chosen.start + 1) {
                decl = next.start;
            }
        }
    }
    Some((
        chosen.kind.to_string(),
        chosen.type_name.clone(),
        decl,
    ))
}

fn uri_to_path(uri: &str) -> Option<std::path::PathBuf> {
    let rest = uri.strip_prefix("file:///")?;
    let decoded = rest.replace("%20", " ");
    Some(std::path::PathBuf::from(decoded))
}

fn path_to_uri(path: &std::path::Path) -> String {
    let text = path.to_string_lossy().trim_start_matches("\\\\?\\").replace('\\', "/");
    format!("file:///{text}")
}

/// 在导入的模块里找顶层声明（单层）。
fn find_imported_symbol(uri: &str, text: &str, word: &str) -> Option<(String, usize, usize)> {
    let path = uri_to_path(uri)?;
    let parsed = parse(text);
    let resolver = crate::modules::Resolver::new(path.parent().unwrap_or(std::path::Path::new(".")));
    for module in crate::modules::imports_of(&parsed.root) {
        let Ok(found) = resolver.resolve(&path, &module) else { continue };
        let Ok(source) = std::fs::read_to_string(&found) else { continue };
        let other = parse(&source);
        for node in &other.root.children {
            if !matches!(
                node.kind,
                NodeKind::Fn | NodeKind::Record | NodeKind::Class | NodeKind::Interface | NodeKind::TypeAlias
            ) {
                continue;
            }
            if node.text.as_deref() != Some(word) {
                continue;
            }
            let start = other.tokens.get(node.start).map(|t| t.start).unwrap_or(0);
            let mut byte = start;
            if let Some(token) = other.tokens.get(node.start) {
                let head = &source[token.start.min(source.len())..token.end.min(source.len())];
                if matches!(head, "fn" | "function" | "record" | "class" | "interface" | "type") {
                    if let Some(next) = other.tokens.get(node.start + 1) {
                        byte = next.start;
                    }
                }
            }
            let (line, character) = offset_position(&source, byte);
            let normalized = std::fs::canonicalize(&found).unwrap_or(found);
            return Some((path_to_uri(&normalized), line, character));
        }
    }
    None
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

#[cfg(test)]
mod nav_tests {
    use super::*;

    #[test]
    fn word_at_matches_kebab_names() {
        let text = "let user-count = 1\n";
        let (start, end, word) = word_at(text, 6).unwrap();
        assert_eq!(word, "user-count");
        assert_eq!(&text[start..end], "user-count");
    }

    #[test]
    fn position_maps_to_byte() {
        let text = "let a = 1\nlet b = 2\n";
        let position = json::parse(r#"{"line":1,"character":4}"#).unwrap();
        assert_eq!(position_to_byte(text, &position), 14);
    }

    #[test]
    fn find_symbol_points_at_the_name() {
        let text = "fn area() -> Integer => 1\nprint(area())\n";
        let (kind, _, decl) = find_symbol(text, "area", text.len() - 3).unwrap();
        assert_eq!(kind, "fn");
        assert_eq!(&text[decl..decl + 4], "area");
    }
}
