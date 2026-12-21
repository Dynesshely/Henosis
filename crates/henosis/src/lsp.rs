//! 最小 LSP 服务（stdio + JSON-RPC），契约见 docs/ecosystem/lsp.md。
//!
//! 已实现：initialize / didOpen / didChange / didClose（诊断）、formatting、
//! documentSymbol、completion（基础）、hover（声明 + 内置词法）、inlayHint（推断类型）、
//! semanticTokens、definition、typeDefinition、signatureHelp、
//! references（单文件）、documentHighlight（单文件）、rename（单文件）、shutdown / exit。
//! 未实现：codeAction。

use crate::fmt::{format_source, normalize_spacing, reindent};
use crate::json::{self, Json};
use crate::check;
use crate::lint;
use crate::parser::{Node, NodeKind, ParseResult, parse};
use crate::symbols::{SymbolTable, collect};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, BufWriter, Write};

/// LSP 主循环的栈大小。深嵌套源码即使有 parser 的深度上限兜底，
/// 32 MiB 也是第二道防线：编辑器里出现的任何一处栈溢出都会直接杀掉进程。
const LSP_STACK_SIZE: usize = 32 * 1024 * 1024;

pub fn serve_stdio() -> std::io::Result<()> {
    // 主循环跑在大栈线程里；请求级 panic 仍由循环内的 catch_unwind 兜住。
    let builder = std::thread::Builder::new()
        .name("henosis-lsp".to_string())
        .stack_size(LSP_STACK_SIZE);
    let worker = match builder.spawn(serve_stdio_loop) {
        Ok(handle) => handle,
        Err(err) => {
            eprintln!("henosis lsp: 建不出 32 MiB 栈的线程（{err}），退回当前线程运行");
            return serve_stdio_loop();
        }
    };
    match worker.join() {
        Ok(result) => result,
        Err(payload) => {
            eprintln!(
                "henosis lsp: 主循环线程 panic：{}（已打印，进程按正常退出收尾）",
                panic_message(&payload)
            );
            Ok(())
        }
    }
}

fn serve_stdio_loop() -> std::io::Result<()> {
    let stdin = std::io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let stdout = std::io::stdout();
    let mut writer = BufWriter::new(stdout.lock());
    let mut state = ServerState::default();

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
        // 单次请求的 panic 不能带走整个语言服务器：编辑器正在输入半截代码时，
        // 解析器偶发越界是必须兜住的，否则补全/高亮会整条断线。
        let outputs = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            handle(&method, &params, &mut state, id.as_ref())
        })) {
            Ok(outputs) => outputs,
            Err(payload) => {
                eprintln!(
                    "henosis lsp: 处理 `{method}` 时 panic：{}（已丢弃本次请求，进程继续）",
                    panic_message(&payload)
                );
                if id.is_some() {
                    // 请求方还在等响应，回 null 而不是让它挂到超时。
                    vec![respond(id.as_ref(), Json::Null)]
                } else {
                    Vec::new()
                }
            }
        };
        for out in outputs {
            write_message(&mut writer, &out)?;
        }
    }
}

/// 从 `catch_unwind` 的 payload 里取出可读信息。
fn panic_message(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "<非字符串 panic>".to_string()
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

/// JSON-RPC 2.0 错误响应。
///
/// 用到它的只有 rename 的「拒绝」一类（新名字非法 / 会冲突）：请求本身合法，是执行失败，
/// 所以用 LSP 的 `RequestFailed` 而不是 `InvalidParams`——编辑器会把 message 显示给用户。
fn error_response(id: Option<&Json>, code: f64, message: &str) -> String {
    let id = id.cloned().unwrap_or(Json::Null);
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"error\":{{\"code\":{},\"message\":{}}}}}",
        json::render(&id),
        json::render(&Json::Num(code)),
        json::render(&Json::Str(message.to_string()))
    )
}

/// 语言服务器跨请求保存的状态：打开中的文档 + initialize 传入的格式化选项。
/// 放在 `docs` 旁边而不是全局 static，多实例（测试、并行客户端）互不串味。
#[derive(Debug, Default)]
struct ServerState {
    docs: HashMap<String, String>,
    /// 每份文档的解析结果缓存，见 [`DocAnalysis`]。
    analysis: HashMap<String, DocAnalysis>,
    /// `initializationOptions.format.reindent`，默认 false（与 CLI `format --stdin` 一致）。
    format_reindent: bool,
}

/// 一份文档的「与请求位置无关」的那部分分析：AST + 符号表 + 引用解析 + 调用点类型环境。
///
/// `documentHighlight` 在**每次光标移动**时都会请求，`references` / `definition` /
/// `typeDefinition` / `hover` / `inlayHint` 也都要这几步；而它们只取决于**文档内容**，
/// 与光标无关。之前每个请求都重算一遍（阶段 5 实测 17.5 KB 文件上 references 单次中位数
/// 约 19 ms），高频能力会把这个成本直接放大成「编辑器里每次动光标都卡一下」。
///
/// `typer` 是同一份 AST 上建好的 [`check::CallTyper`]（含调用点回填）。它一同被缓存的原因：
/// `type_at` 原先每次请求 `CallTyper::new` + `infer_param_types_from_calls` 扫两遍整棵树，
/// hover 因此 161.9 ms / typeDefinition 139.5 ms。**它的失效与 AST 完全同一时刻**——
/// 两者都只由源码决定，任何一条失效路径都不能只丢一个留一个。
///
/// 失效有两道：didOpen / didChange / didClose 显式移除，`source` 逐字比较是第二道
/// （万一有调用方只改了 `docs` 没发通知，也不会拿旧 AST 去应答）。
#[derive(Debug)]
struct DocAnalysis {
    /// 计算这份分析时的源码。与请求时的文档文本相等才算命中。
    source: String,
    parsed: ParseResult,
    table: SymbolTable,
    resolution: crate::symbols::Resolution,
    /// `|>` 糖化后的 AST（ADR 0041）：只给类型推断类请求用（hover / inlayHint / typeDefinition）。
    /// 原树保留给符号 / 引用 / 诊断。
    pipe_parsed: ParseResult,
    /// 与 `pipe_parsed` 配套的调用点类型环境。
    pipe_typer: check::CallTyper,
}

/// 取（必要时算）某份文档的分析结果。
///
/// 同一个 uri 只保留**最新**的一份：文档内容一变，旧的那份就再也不会被命中，
/// 留着只会占内存（长会话里打开的每一份文档都改过很多次）。
fn doc_analysis<'a>(
    cache: &'a mut HashMap<String, DocAnalysis>,
    uri: &str,
    text: &str,
) -> &'a DocAnalysis {
    let fresh = cache
        .get(uri)
        .map(|entry| entry.source == text)
        .unwrap_or(false);
    if !fresh {
        let parsed = parse(text);
        let table = collect(&parsed.root);
        let resolution = crate::symbols::resolve(&parsed.root, &table);
        // 和 AST 同一份源码、同一时刻构建：类型环境不可能比解析结果更旧。
        // 管道：类型类请求看糖化树（`x |> f` 的 hover / inlayHint 才能看到结果类型）。
        let (pipe_root, _) = crate::pipe::sugar(&parsed.root, &table);
        let pipe_parsed = ParseResult {
            root: pipe_root,
            diags: parsed.diags.clone(),
            tokens: parsed.tokens.clone(),
            src_len: parsed.src_len,
            stats: parsed.stats,
        };
        let pipe_typer = check::CallTyper::for_analysis(&pipe_parsed.root);
        cache.insert(
            uri.to_string(),
            DocAnalysis {
                source: text.to_string(),
                parsed,
                table,
                resolution,
                pipe_parsed,
                pipe_typer,
            },
        );
    }
    cache.get(uri).expect("刚刚插入过")
}

/// core 格式化管线：与 CLI 的 `format --stdin [--reindent]` 完全一致。
fn formatting_text(src: &str, reindent_enabled: bool) -> String {
    if reindent_enabled {
        format_source(&normalize_spacing(&reindent(src)))
    } else {
        format_source(src)
    }
}

/// 从 initialize 参数里读 `initializationOptions.format.reindent`；缺失 / 非布尔按 false。
fn reindent_option(params: &Json) -> bool {
    matches!(
        params
            .get("initializationOptions")
            .and_then(|options| options.get("format"))
            .and_then(|format| format.get("reindent")),
        Some(Json::Bool(true))
    )
}

fn handle(
    method: &str,
    params: &Json,
    state: &mut ServerState,
    id: Option<&Json>,
) -> Vec<String> {
    let docs = &mut state.docs;
    let analysis_cache = &mut state.analysis;
    match method {
        "initialize" => {
            state.format_reindent = reindent_option(params);
            vec![respond(
            id,
            Json::Obj(vec![
                (
                    "capabilities".into(),
                    Json::Obj(vec![
                        // 扩展用它判断服务端 API 版本（缺省视为 1，破坏性变化 +1）
                        (
                            "experimental".into(),
                            Json::Obj(vec![(
                                "henosis".into(),
                                Json::Obj(vec![("api".into(), Json::Num(1.0))]),
                            )]),
                        ),
                        ("textDocumentSync".into(), Json::Num(1.0)),
                        ("documentFormattingProvider".into(), Json::Bool(true)),
                        ("documentSymbolProvider".into(), Json::Bool(true)),
                        (
                            "completionProvider".into(),
                            Json::Obj(vec![(
                                "triggerCharacters".into(),
                                Json::Arr(vec![
                                    Json::Str(".".into()),
                                    Json::Str(":".into()),
                                    Json::Str("(".into()),
                                    Json::Str(",".into()),
                                    Json::Str("@".into()),
                                ]),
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
                        // 类型灰字（inlayHint）：与 hover 同源（check::type_at 的那套推断），
                        // 但不用动鼠标。resolveProvider: false —— 一次就把 label 拼好返回，
                        // 不需要 resolve 二次往返。
                        (
                            "inlayHintProvider".into(),
                            Json::Obj(vec![("resolveProvider".into(), Json::Bool(false))]),
                        ),
                        ("definitionProvider".into(), Json::Bool(true)),
                        // 跳到**类型的声明**（`record User` / `type X` …）：判据是光标处表达式的
                        // 推断类型名（阶段 2 的 check::type_at），再走 definition 的符号表查询。
                        // 内建类型（List / Integer …）没有声明可跳 → null，不猜近似的目标。
                        ("typeDefinitionProvider".into(), Json::Bool(true)),
                        // 引用查找（单文件）。跨文件是后续独立一步（docs/lsp-references-plan.md Step 4）。
                        ("referencesProvider".into(), Json::Bool(true)),
                        // 语义引用高亮（单文件）。与 references 共用同一套定位，但**总是包含声明**：
                        // 规范里 documentHighlight 没有 includeDeclaration 开关，漏掉声明就是错的。
                        ("documentHighlightProvider".into(), Json::Bool(true)),
                        // 重命名（单文件）。prepareRename 让编辑器按 F2 时先问「这里能不能改」
                        // 并拿到当前写法当占位符；不能改的位置回 null（规范定义的「不可重命名」）。
                        (
                            "renameProvider".into(),
                            Json::Obj(vec![("prepareProvider".into(), Json::Bool(true))]),
                        ),
                        // 签名提示：左括号与逗号触发；retrigger 让编辑器在继续敲逗号时重新请求。
                        // 扩展侧没有 middleware 过滤，声明了就会自动转发（client.ts 是裸 LanguageClient）。
                        (
                            "signatureHelpProvider".into(),
                            Json::Obj(vec![
                                (
                                    "triggerCharacters".into(),
                                    Json::Arr(vec![Json::Str("(".into()), Json::Str(",".into())]),
                                ),
                                (
                                    "retriggerCharacters".into(),
                                    Json::Arr(vec![Json::Str(",".into())]),
                                ),
                            ]),
                        ),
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
            )]
        }
        "initialized" | "$/setTrace" => Vec::new(),
        "shutdown" => vec![respond(id, Json::Null)],
        "textDocument/didOpen" => {
            let Some(uri) = uri_of(params) else { return Vec::new() };
            let Some(text) = params.get("textDocument").and_then(|d| d.get("text")).and_then(|t| t.as_str()) else {
                return Vec::new();
            };
            docs.insert(uri.clone(), text.to_string());
            // 文档内容变了：旧的 AST / 符号表作废（source 比较是第二道保险）。
            analysis_cache.remove(&uri);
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
            analysis_cache.remove(&uri);
            vec![diagnostics_notification(&uri, docs)]
        }
        "textDocument/didClose" => {
            let Some(uri) = uri_of(params) else { return Vec::new() };
            docs.remove(&uri);
            analysis_cache.remove(&uri);
            vec![push_empty_diagnostics(uri)]
        }
        "textDocument/formatting" => {
            let Some(uri) = uri_of(params) else { return vec![respond(id, Json::Arr(Vec::new()))] };
            let Some(text) = docs.get(&uri) else { return vec![respond(id, Json::Arr(Vec::new()))] };
            let formatted = formatting_text(text, state.format_reindent);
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
            // 多词固定搭配优先：「filled with」被拆成两个独立 hover 是错的语义，
            // 必须在单词逻辑之前整体命中，range 也要盖住整条搭配。
            if let Some((start, end, markdown)) = multiword_hover(text, byte) {
                return vec![hover_response(id, text, start, end, &markdown)];
            }
            // 文档级缓存：AST / 符号表 / 类型环境都来自这一份，请求时不再重建。
            // `typer` 与 `parsed` 是同一时刻、同一份源码的产物（`DocAnalysis` 一起建、一起失效）。
            let analysis = doc_analysis(analysis_cache, &uri, text);
            let inferred =
                check::type_at_with_typer(text, &analysis.pipe_parsed, byte, &analysis.pipe_typer);
            match word_at(text, byte) {
                Some((start, end, word)) => {
                    // 内建词法要知道前一个字符：`.trace` 这类选项集成员只在点号后成立。
                    let prev = text[..start].chars().next_back();
                    // 边界修饰符（ADR 0043 D1）：extern / export 不是关键字、也没有符号表
                    // 条目，但它们是真实的语法成分，必须能悬停出说明。判据是 AST 上真有
                    // Fn 的 Decorator 子节点落在这个词的起点——同名变量不会有。
                    if let Some(modifier) = ffi_modifier_at(&analysis.parsed, text, start) {
                        return vec![hover_response(id, text, start, end, &ffi_modifier_markdown(modifier))];
                    }
                    match find_symbol(&analysis.parsed, &analysis.table, text, &word, start) {
                        Some(hit) => {
                            let markdown =
                                fix_tuple_type_markdown(&symbol_hover_markdown(&hit, &word), &analysis.parsed);
                            vec![hover_response(
                                id,
                                text,
                                start,
                                end,
                                &with_inferred_type(&markdown, inferred.as_ref()),
                            )]
                        }
                        // 声明里找不到（关键字 / 内建类型 / 内建函数 / 日志级别）时回落到内建词法表。
                        None => match builtin_hover(&word, prev) {
                            Some(markdown) => vec![hover_response(id, text, start, end, &markdown)],
                            // 既没有声明也没有内建文案：退到「这里的表达式是什么类型」
                            None => match inferred {
                                Some(ty) => vec![hover_response(
                                    id,
                                    text,
                                    ty.start,
                                    ty.end,
                                    &inferred_type_markdown(&ty.text),
                                )],
                                None => vec![respond(id, Json::Null)],
                            },
                        },
                    }
                }
                // 光标不在标识符上：语法符号（`+` / `[` / `{` …）也给出所在表达式的推断类型。
                // 空白不算——否则行尾 / 缩进这种位置会随机冒出一个类型。
                None => {
                    let on_symbol = text[byte..]
                        .chars()
                        .next()
                        .map(|c| !c.is_whitespace())
                        .unwrap_or(false);
                    match (on_symbol, inferred) {
                        (true, Some(ty)) => vec![hover_response(
                            id,
                            text,
                            ty.start,
                            ty.end,
                            &inferred_type_markdown(&ty.text),
                        )],
                        _ => vec![respond(id, Json::Null)],
                    }
                }
            }
        }
        "textDocument/inlayHint" => {
            let Some(uri) = uri_of(params) else { return vec![respond(id, Json::Arr(Vec::new()))] };
            let Some(text) = docs.get(&uri) else { return vec![respond(id, Json::Arr(Vec::new()))] };
            let range = params.get("range").cloned().unwrap_or(Json::Null);
            let analysis = doc_analysis(analysis_cache, &uri, text);
            vec![respond(id, Json::Arr(inlay_hints(text, analysis, &range)))]
        }
        "textDocument/definition" => {
            let Some(uri) = uri_of(params) else { return vec![respond(id, Json::Null)] };
            let position = params.get("position").cloned().unwrap_or(Json::Null);
            let Some(text) = docs.get(&uri) else { return vec![respond(id, Json::Null)] };
            let byte = position_to_byte(text, &position);
            // 符号表来自文档级缓存：同一份文档上 definition / references /
            // documentHighlight / typeDefinition 不再各 parse 一遍。
            let analysis = doc_analysis(analysis_cache, &uri, text);
            match word_at(text, byte) {
                Some((start, _end, word)) => {
                    match find_symbol(&analysis.parsed, &analysis.table, text, &word, start) {
                        // 声明名区间只有 symbols::decl_name_span 一份实现，
                        // 这里改用 shared 的 declaration_location（与 typeDefinition 同一份）。
                        Some(hit) => vec![respond(
                            id,
                            declaration_location(text, &uri, &hit.symbol.name, hit.decl)
                                .unwrap_or(Json::Null),
                        )],
                        // 本地找不到就查导入的模块
                        None => match find_imported_symbol(&uri, text, &word) {
                            Some((target_uri, (line, character), (end_line, end_character))) => {
                                vec![respond(
                                    id,
                                    Json::Obj(vec![
                                        ("uri".into(), Json::Str(target_uri)),
                                        (
                                            "range".into(),
                                            range_json(line, character, end_line, end_character),
                                        ),
                                    ]),
                                )]
                            }
                            None => vec![respond(id, Json::Null)],
                        },
                    }
                }
                None => vec![respond(id, Json::Null)],
            }
        }
        "textDocument/typeDefinition" => {
            let Some(uri) = uri_of(params) else { return vec![respond(id, Json::Null)] };
            let position = params.get("position").cloned().unwrap_or(Json::Null);
            let Some(text) = docs.get(&uri) else { return vec![respond(id, Json::Null)] };
            let analysis = doc_analysis(analysis_cache, &uri, text);
            // 找不到类型声明（内建类型 / 推断不出来）→ null：规范定义的「没有」，
            // 不返回一个近似位置去误导 F12。
            let location = type_definition(text, &uri, analysis, &position).unwrap_or(Json::Null);
            vec![respond(id, location)]
        }
        "textDocument/signatureHelp" => {
            let Some(uri) = uri_of(params) else { return vec![respond(id, Json::Null)] };
            let position = params.get("position").cloned().unwrap_or(Json::Null);
            let Some(text) = docs.get(&uri) else { return vec![respond(id, Json::Null)] };
            vec![respond(id, signature_help(text, &position))]
        }
        "textDocument/references" => {
            let Some(uri) = uri_of(params) else { return vec![respond(id, Json::Arr(Vec::new()))] };
            let position = params.get("position").cloned().unwrap_or(Json::Null);
            // includeDeclaration 是**客户端传的**（docs/lsp-references-plan.md §3.10）：
            // VS Code 的「Find All References」传 true，也有客户端传 false。
            // 想「声明总在里面」而写死 true，就是拿自己的假设冒充客户端的请求。
            // 规范里它是 ReferenceContext 的必填项；漏传时按缺省 true，而不是猜成 false。
            let include_declaration = match params
                .get("context")
                .and_then(|context| context.get("includeDeclaration"))
            {
                Some(Json::Bool(value)) => *value,
                _ => true,
            };
            let Some(text) = docs.get(&uri) else { return vec![respond(id, Json::Arr(Vec::new()))] };
            let analysis = doc_analysis(analysis_cache, &uri, text);
            vec![respond(
                id,
                Json::Arr(references(text, &uri, analysis, &position, include_declaration)),
            )]
        }
        // 每次光标移动都会来一次：与 references 共用定位与符号身份判定，
        // **唯一差别是规范要求包含声明**（没有 includeDeclaration 开关）。
        "textDocument/documentHighlight" => {
            let Some(uri) = uri_of(params) else { return vec![respond(id, Json::Arr(Vec::new()))] };
            let position = params.get("position").cloned().unwrap_or(Json::Null);
            let Some(text) = docs.get(&uri) else { return vec![respond(id, Json::Arr(Vec::new()))] };
            let analysis = doc_analysis(analysis_cache, &uri, text);
            vec![respond(
                id,
                Json::Arr(document_highlight(text, analysis, &position)),
            )]
        }
        "textDocument/prepareRename" => {
            let Some(uri) = uri_of(params) else { return vec![respond(id, Json::Null)] };
            let position = params.get("position").cloned().unwrap_or(Json::Null);
            let Some(text) = docs.get(&uri) else { return vec![respond(id, Json::Null)] };
            // 规范里「不能重命名」就是 null：编辑器会直接禁用 F2；
            // 抛错误反而会被当成服务端故障。所以这里不产生 error 响应。
            vec![respond(
                id,
                prepare_rename(text, &position).unwrap_or(Json::Null),
            )]
        }
        "textDocument/rename" => {
            let Some(uri) = uri_of(params) else { return vec![respond(id, Json::Null)] };
            let position = params.get("position").cloned().unwrap_or(Json::Null);
            let new_name = params
                .get("newName")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string();
            let Some(text) = docs.get(&uri) else { return vec![respond(id, Json::Null)] };
            match rename(text, &uri, &position, &new_name) {
                RenameOutcome::Edit(edit) => vec![respond(id, edit)],
                RenameOutcome::NotRenameable => vec![respond(id, Json::Null)],
                // 新名字非法 / 会冲突：请求本身合法但执行失败，走 RequestFailed，
                // 编辑器会把 message 原样显示给用户（比笼统的「重命名失败」有用）。
                RenameOutcome::Rejected(message) => {
                    vec![error_response(id, REQUEST_FAILED, &message)]
                }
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
            // LSP 的 character 是 UTF-16 code unit；先换回字节偏移，再拆成行内字节列
            let position = params.get("position").cloned().unwrap_or(Json::Null);
            let byte = position_to_byte(text, &position);
            let (line, column) = line_and_byte_column(text, byte);
            let items = completion_items(text, line as u32, column as u32);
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

/// 合并前的一条诊断：既有**字节区间**（排序 / 去重只认它），也有渲染用的 LSP position。
struct PendingDiagnostic {
    start_byte: usize,
    end_byte: usize,
    start: Json,
    end: Json,
    severity: f64,
    code: String,
    message: String,
}

fn diagnostics_notification(uri: &str, docs: &HashMap<String, String>) -> String {
    let text = docs.get(uri).cloned().unwrap_or_default();
    let items = diagnostics_for(&text);
    notification(
        "textDocument/publishDiagnostics",
        Json::Obj(vec![
            ("uri".into(), Json::Str(uri.to_string())),
            ("diagnostics".into(), Json::Arr(items)),
        ]),
    )
}

/// `publishDiagnostics` 的唯一数据来源：风格规则 + 语义检查合并后的结果。
///
/// 两个来源的分工：
///
/// - `lint::lint` 负责语法错误、命名约定、未使用变量、重复定义、缺模块——lint 自有 code；
/// - `check::check` 负责全部语义错误（成员 / 实参 / 重载 / `?` 传播 / 列表 / switch 模式 /
///   分区循环 / 元组解构）。
///
/// **不再单独调用 `check::partition_errors` / `check::tuple_errors`**：`check()` 内部已经
/// 串了这两条规则（见 check.rs 的 check()），再调一遍会在同一位置产出**同一条消息**的
/// 重复条目（实测 7 条：4 分区 + 3 元组）。这条依赖由 check.rs 的注释固定，改那边要同步这里。
fn diagnostics_for(text: &str) -> Vec<Json> {
    let parsed = parse(text);
    let mut pending: Vec<PendingDiagnostic> = Vec::new();

    for d in lint::lint(text) {
        // `code == "check"` 是 lint 里语义错误的**粗粒度残留**：固定 1 字符宽、code 统一。
        // 丢掉它们，改由下面的 `check::check` 给出真实区间与具体 code。
        //
        // 边界声明（ADR 0043 D1）的 E-FFI-* 有两个来源：parser（如 E-FFI-BODY）与
        // check（如 E-FFI-NAME）。parser 出过诊断时下面根本不跑 check（AST 不完整），
        // 那一份必须留下；parser 干净时 check 会另给一份同码的**真实区间**诊断，
        // 这里丢掉 lint 的转手副本，避免同一处出现两条。
        if d.code == "check" || (parsed.diags.is_empty() && d.code.starts_with("E-FFI-")) {
            continue;
        }
        let length = d.length.max(1);
        let start_byte = byte_of_line_col(text, d.line, d.column);
        pending.push(PendingDiagnostic {
            start_byte,
            end_byte: byte_of_line_col(text, d.line, d.column + length).max(start_byte),
            start: position_of(text, d.line, d.column),
            end: Json::Obj(vec![
                ("line".into(), Json::Num(d.line as f64 - 1.0)),
                ("character".into(), Json::Num((d.column - 1 + length) as f64)),
            ]),
            severity: match d.severity {
                lint::Severity::Error => 1.0,
                lint::Severity::Warning => 2.0,
                lint::Severity::Info => 3.0,
            },
            code: d.code.to_string(),
            message: d.message,
        });
    }

    // 语法有错时 AST 不完整，语义错误的判定没有意义——与 lint 的早退同口径。
    if parsed.diags.is_empty() {
        let table = collect(&parsed.root);
        for error in check::check(&parsed.root, &table) {
            let (start_byte, end_byte) = error.byte_range(&parsed.tokens);
            let (start_line, start_char) = offset_position(text, start_byte);
            let (end_line, end_char) = offset_position(text, end_byte);
            pending.push(PendingDiagnostic {
                start_byte,
                end_byte,
                start: Json::Obj(vec![
                    ("line".into(), Json::Num(start_line as f64)),
                    ("character".into(), Json::Num(start_char as f64)),
                ]),
                end: Json::Obj(vec![
                    ("line".into(), Json::Num(end_line as f64)),
                    ("character".into(), Json::Num(end_char as f64)),
                ]),
                severity: 1.0, // check 全部是错误；warning/info 只有 lint 会给
                code: error.code.as_str().to_string(),
                message: error.message.clone(),
            });
        }
    }

    // 排序：起点升序 → 同起点按 code 升序 → 同 code 按终点升序。
    // 第三个键是去重的前置条件：只有同一三元组相邻，dedupe 才看得见它们。
    // sort_by 是稳定排序，等价诊断的先后不会在两次请求之间抖动。
    pending.sort_by(|a, b| {
        a.start_byte
            .cmp(&b.start_byte)
            .then_with(|| a.code.cmp(&b.code))
            .then_with(|| a.end_byte.cmp(&b.end_byte))
    });
    // 去重规则（由 75 个 examples + 26 条合成规则的实测数据定）：
    // (start, end, code) 三者都相同 → 只保留第一条。实测两份语料里没有出现
    // 「三元组相同但 message 不同」的情况；若将来出现，应在这里补 message 或换规则，
    // 不能悄悄丢消息。
    pending.dedup_by(|a, b| {
        a.start_byte == b.start_byte && a.end_byte == b.end_byte && a.code == b.code
    });

    pending
        .into_iter()
        .map(|d| {
            Json::Obj(vec![
                (
                    "range".into(),
                    Json::Obj(vec![("start".into(), d.start), ("end".into(), d.end)]),
                ),
                ("severity".into(), Json::Num(d.severity)),
                ("source".into(), Json::Str("henosis".into())),
                ("code".into(), Json::Str(d.code)),
                ("message".into(), Json::Str(d.message)),
            ])
        })
        .collect()
}

/// 1-based（行, 列）→ 字节偏移；列与 lint 一样按 **char** 计。
///
/// 列超出行尾时给**行尾**，不能越过换行落到下一行：lint 的 `length` 偶尔会比行尾
/// 长（例如末列的错误），跨行会让 `(start, end, code)` 去重键把两条无关诊断当成同一条。
fn byte_of_line_col(text: &str, line1: usize, column1: usize) -> usize {
    let mut line_start = 0usize;
    let mut line = 1usize;
    for (i, ch) in text.char_indices() {
        if line >= line1 {
            break;
        }
        if ch == '\n' {
            line += 1;
            line_start = i + 1;
        }
    }
    let line_end = text[line_start..]
        .find('\n')
        .map(|i| line_start + i)
        .unwrap_or(text.len());
    let mut column = 1usize;
    for (i, _) in text[line_start..line_end].char_indices() {
        if column >= column1 {
            return line_start + i;
        }
        column += 1;
    }
    line_end
}

fn position_of(text: &str, line1: usize, column1: usize) -> Json {
    let _ = text;
    Json::Obj(vec![
        ("line".into(), Json::Num(line1 as f64 - 1.0)),
        ("character".into(), Json::Num(column1 as f64 - 1.0)),
    ])
}

/// 字节偏移 →（行号, 行内列）。
///
/// 列的单位是 **UTF-16 码元**：LSP 规范把 `Position.character` 定义为
/// "UTF-16 code units"（3.17 Position），所以这里必须按 `char::len_utf16()` 累加。
///
/// 曾经用的是 `chars().count()`，与反方向的 `position_to_byte`（用 `len_utf16()`）
/// 单位不一致：`print("😀", area())` 里 `😀` 占 **2** 个码元、1 个 char，
/// 于是 hover 的 range 起点报 11（应为 12）。hover 只是下划线偏一列，
/// 但 rename 会用同一个函数生成 WorkspaceEdit——列算错就是**改坏源码**。
/// 一进一出两个方向必须同单位，见 docs/lsp-references-plan.md §2.2(a)/§3.7。
fn offset_position(text: &str, byte: usize) -> (usize, usize) {
    // 不在字符边界上时向下取整：宁可列号偏左一格，也不能在切片上 panic。
    let mut limit = byte.min(text.len());
    while !text.is_char_boundary(limit) {
        limit -= 1;
    }
    let upto = &text[..limit];
    let line = upto.matches('\n').count();
    let line_start = upto.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let character = text[line_start..limit]
        .chars()
        .map(char::len_utf16)
        .sum::<usize>();
    (line, character)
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

/// `textDocument/inlayHint`：请求范围（VS Code 传可视范围）内的类型灰字。
///
/// 两件事在这里分开管：
///
/// - **范围**：`range` 是线/字符（UTF-16），先换成字节再交给 `check::inlay_hints_in`；
///   那边按节点字节区间剪枝，范围外的子树整棵跳过。VS Code 滚动时会频繁请求，
///   全文件扫大文件会卡——范围过滤是性能要求，不是「返回前再筛一遍」。
/// - **形状**：`label` 自带冒号（LSP 不会加）、`kind: 1` 是 Type、`paddingLeft: false`
///   因为 label 里已经有空格（`": User"`），再加 padding 会多一列空白。
///
/// 没有 resolve：`inlayHintProvider.resolveProvider` 声明的是 false，这里一次给全。
fn inlay_hints(text: &str, analysis: &DocAnalysis, range: &Json) -> Vec<Json> {
    let byte_at = |key: &str| {
        range
            .get(key)
            .map(|position| position_to_byte(text, position))
            .unwrap_or(0)
    };
    let start = byte_at("start");
    let end = range
        .get("end")
        .map(|position| position_to_byte(text, position))
        .unwrap_or(text.len());
    // 与 hover 共用同一份文档级缓存：AST 与类型环境都不再每请求重建。
    check::inlay_hints_in_with_typer(text, &analysis.pipe_parsed, start, end, &analysis.pipe_typer)
        .into_iter()
        .map(|hint| {
            let (line, character) = offset_position(text, hint.byte);
            Json::Obj(vec![
                (
                    "position".into(),
                    Json::Obj(vec![
                        ("line".into(), Json::Num(line as f64)),
                        ("character".into(), Json::Num(character as f64)),
                    ]),
                ),
                ("label".into(), Json::Str(hint.label)),
                ("kind".into(), Json::Num(1.0)),
                ("paddingLeft".into(), Json::Bool(false)),
            ])
        })
        .collect()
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

/// 光标所在的 extern / export 修饰符（ADR 0043 D1）。
///
/// 判据是 AST：`Fn` 的**第一个子节点**是 `Decorator`、且它的起始 token 的字节正好是
/// 光标所在词的起点。不按「文本等于 extern」判——extern 不是保留字（ADR D1），
/// 同名变量、`with extern` 这类类型修饰器都不该命中。
fn ffi_modifier_at(
    parsed: &ParseResult,
    text: &str,
    byte: usize,
) -> Option<crate::parser::FfiModifier> {
    let _ = text;
    fn walk(
        node: &Node,
        tokens: &[crate::lexer::Token],
        byte: usize,
    ) -> Option<crate::parser::FfiModifier> {
        if node.kind == NodeKind::Fn {
            if let Some(decorator) = node.children.first() {
                if decorator.kind == NodeKind::Decorator
                    && tokens.get(decorator.start).map(|t| t.start) == Some(byte)
                {
                    return crate::parser::ffi_modifier(node);
                }
            }
        }
        node.children.iter().find_map(|child| walk(child, tokens, byte))
    }
    walk(&parsed.root, &parsed.tokens, byte)
}

/// 边界修饰符的悬停正文（ADR 0043 第一节）：说清方向、该不该有体、会发什么符号。
///
/// 第一行用 `**修饰符 fn**` 标记而不是代码块：与既有「`**关键字** x`」同属
/// docs/ecosystem/lsp.md「悬停的返回约定」允许的两种首行形态。
fn ffi_modifier_markdown(modifier: crate::parser::FfiModifier) -> String {
    match modifier {
        crate::parser::FfiModifier::Extern => "**extern fn**（边界声明，ADR 0043 D1）\n\n声明的是**宿主提供实现**的函数：本模块不生成定义，链接期由宿主侧（C 源码 / 目标文件）提供同名符号。因此不能写函数体（E-FFI-BODY）、必须在模块顶层（E-FFI-SIGNATURE）、名字必须是 C 标识符（E-FFI-NAME）、签名只能用边界闭集里的类型（E-FFI-TYPE）；`henosis run` 不能运行它（E-FFI-TARGET）。".to_string(),
        crate::parser::FfiModifier::Export => "**export fn**（边界声明，ADR 0043 D1）\n\n把这个函数**导出**给宿主调用：必须是本模块自己的实现（缺函数体会报 E-FFI-BODY），产物里额外发一个 `hn_v1_<名字>` 符号；调用与导出都用原拼写，不参与首字母大小写折叠。".to_string(),
    }
}

/// hover / definition 共用的一次查询结果。
///
/// 解析与符号收集由调用方各做**一次**，这里只带引用出去——
/// 不允许在 hover 里为了回查 AST 再 parse 一遍（LSP 每次请求已经有一次 O(n)）。
struct SymbolHit<'a> {
    symbol: &'a crate::symbols::Symbol,
    /// 声明处**名字**的字节偏移（跳过 `fn` / `let` 这类声明关键字）
    decl: usize,
    /// 与它同名的函数条数（含自己）；1 表示没有重载
    overloads: usize,
    /// 边界修饰符（extern / export，ADR 0043 D1）；普通声明是 None
    ffi: Option<crate::parser::FfiModifier>,
}

fn find_symbol<'a>(
    parsed: &ParseResult,
    table: &'a SymbolTable,
    text: &str,
    word: &str,
    at: usize,
) -> Option<SymbolHit<'a>> {
    // 先找同名的；一个都没有时再按 0004 的首字母折叠找函数（`getName()` → 声明 `GetName`）。
    // 顺序不能反：同名变量必须压过折叠出来的同名函数，否则遮蔽关系会被 hover 颠倒。
    let mut candidates: Vec<&crate::symbols::Symbol> = table
        .symbols
        .iter()
        .filter(|s| s.name == word)
        .collect();
    if candidates.is_empty() {
        candidates = table
            .symbols
            .iter()
            .filter(|s| s.kind == "fn" && crate::overload::same_fn_name(&s.name, word))
            .collect();
    }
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
    // 重载：同**作用域**内的同名函数条数（同名不同签名是合法重载，符号表里每条都在）。
    // 必须限同作用域：`interface I { fn run } ` 与 `class C { fn run }` 的同名方法
    // 不是重载，跨作用域数会给出误导性的「另有 1 个重载」。
    // 变量 / 字段没有重载概念，恒为 1。
    let overloads = if chosen.kind == "fn" {
        table
            .symbols
            .iter()
            .filter(|s| {
                s.kind == "fn"
                    && s.scope == chosen.scope
                    && crate::overload::same_fn_name(&s.name, &chosen.name)
            })
            .count()
    } else {
        1
    };
    // 声明关键字本身不是标识符：取名字的规则只有 symbols 一份实现（见 §3.1）。
    let decl = crate::symbols::decl_name_byte(text, &parsed.tokens, chosen.start, &chosen.name);
    // 边界声明（ADR 0043 D1）：hover 的签名要带修饰符前缀，还要说清会发什么符号。
    let ffi = fn_node_at(&parsed.root, chosen.start).and_then(crate::parser::ffi_modifier);
    Some(SymbolHit {
        symbol: chosen,
        decl,
        overloads,
        ffi,
    })
}

/// 起始 token 下标为 `start` 的 `Fn` 节点（判断边界修饰符用）。
///
/// 边界声明的 `Fn.start` 与修饰符 `Decorator.start` 都指向修饰符那一个 token，
/// 所以符号表里的 `Symbol::start` 就是它——这里按同一个下标反查回 AST 节点。
fn fn_node_at<'a>(node: &'a Node, start: usize) -> Option<&'a Node> {
    if node.kind == NodeKind::Fn && node.start == start {
        return Some(node);
    }
    node.children.iter().find_map(|child| fn_node_at(child, start))
}

// ---- signatureHelp ----

/// 光标在实参列表里的位置。
///
/// index 是顶层逗号个数，也就是光标所在实参的 0 基序号（LSP 的 activeParameter 用这个）；
/// count 是「已经写下的实参个数」，只用来按「必填 ≤ 个数 ≤ 总数」筛重载：
/// f( 是 0 个，f(1 是 1 个，f(1,  是 2 个（第一个已完成、第二个正在写）。
struct ArgumentSlot {
    index: usize,
    count: usize,
    /// 光标落在命名实参 key: 上时的 key
    label: Option<String>,
}

fn token_start(parsed: &ParseResult, index: usize) -> Option<usize> {
    parsed.tokens.get(index).map(|token| token.start)
}

fn token_text<'a>(text: &'a str, parsed: &ParseResult, index: usize) -> &'a str {
    parsed
        .tokens
        .get(index)
        .and_then(|token| text.get(token.start..token.end))
        .unwrap_or("")
}

/// 找**最深**的、跨度包含光标的 Call 节点。
///
/// 光标落在被调名上（fo|o(...)）时也返回它，交给调用方判成「不给提示」——
/// 不能退回外层调用：f(g|(1)) 里光标正在写 g，弹出 f 的签名是噪音。
fn call_containing<'a>(parsed: &'a ParseResult, node: &'a Node, byte: usize) -> Option<&'a Node> {
    for child in &node.children {
        if let Some(found) = call_containing(parsed, child, byte) {
            return Some(found);
        }
    }
    if node.kind != NodeKind::Call || node.children.is_empty() {
        return None;
    }
    let start = token_start(parsed, node.start)?;
    let close = token_start(parsed, node.end.checked_sub(1)?)?;
    if start <= byte && byte <= close {
        Some(node)
    } else {
        None
    }
}

/// 完整调用处的光标定位：返回 (被调节点, 左括号 token, 右括号 token)。
///
/// 裸 `Name` 与 `Owner.method`（Member）都返回；成员调用的签名由调用方从
/// `STD_MEMBERS` 取（用户类型方法没有权威签名表 → 不给提示）。
fn complete_call_site<'a>(parsed: &'a ParseResult, byte: usize) -> Option<(&'a Node, usize, usize)> {
    let call = call_containing(parsed, &parsed.root, byte)?;
    let callee = call.children.first()?;
    if !matches!(callee.kind, NodeKind::Name | NodeKind::Member) {
        return None;
    }
    // callee.end 是「被调之后」的 token 下标，也就是左括号那一个；call.end - 1 是右括号。
    let open = callee.end;
    let close = call.end.checked_sub(1)?;
    if byte <= token_start(parsed, open)? {
        // 光标在被调名或它和左括号之间：不给提示
        return None;
    }
    Some((callee, open, close))
}

/// 光标在左括号之后的实参列表里处于什么位置。
///
/// 只做词法层的括号 / 逗号配对（token 已经分好词，字符串与注释里的逗号不会混进来）；
/// 名字 → 声明的解析不在这里做。按顶层逗号把实参列表切段，再取光标所在的那一段——
/// 这样光标正好压在 `key` 的第一个字符上时也能看到后面的冒号。
fn argument_slot(
    text: &str,
    parsed: &ParseResult,
    open: usize,
    close: usize,
    byte: usize,
) -> ArgumentSlot {
    use crate::lexer::TokenKind;
    let mut depth = 0usize;
    let mut segments: Vec<Vec<usize>> = vec![Vec::new()];
    let mut commas = 0usize;
    for index in (open + 1)..close.min(parsed.tokens.len()) {
        match token_text(text, parsed, index) {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth = depth.saturating_sub(1),
            "," if depth == 0 => {
                if parsed.tokens[index].start < byte {
                    commas += 1;
                }
                segments.push(Vec::new());
                continue;
            }
            _ => {}
        }
        segments.last_mut().expect("至少有一段").push(index);
    }
    let current = segments.get(commas).cloned().unwrap_or_default();
    let typed = current
        .iter()
        .any(|&index| parsed.tokens[index].start <= byte);
    // 左括号后什么都没写时是「0 个实参」而不是「1 个空实参」；
    // 逗号之后则是在写下一个实参（编辑器补全常常先补上「, 」）。
    let count = if commas == 0 && !typed { 0 } else { commas + 1 };
    // 命名实参的标签：这一段以「标识符 + 冒号」开头就是 key: value 写法。
    let label = match current.as_slice() {
        [first, colon, ..]
            if parsed.tokens[*first].kind == TokenKind::Ident
                && token_text(text, parsed, *colon) == ":" =>
        {
            Some(token_text(text, parsed, *first).to_string())
        }
        _ => None,
    };
    ArgumentSlot {
        index: commas,
        count,
        label,
    }
}

/// 一条声明的签名架子：label + 每个形参在 label 里的那段文本 + 实参契约。
///
/// parameter_labels 必须是 label 的子串（LSP 3.17 ParameterInformation.label 的要求），
/// 所以两者都从同一组 (名字, 类型) 渲染出来。
struct SignatureEntry {
    label: String,
    parameter_labels: Vec<String>,
    names: Vec<String>,
    required: usize,
    total: usize,
}

fn signature_entry(
    parsed: &ParseResult,
    table: &SymbolTable,
    index: usize,
) -> Option<SignatureEntry> {
    let symbol = table.symbols.get(index)?;
    let fn_node = crate::check::find_fn(&parsed.root, table, index)?;
    // 必填 / 总数只有 check::signature_of 算得出来（Param 下的 DefaultValue）——
    // 这里不重数一遍，避免同一条规则两处实现。
    let arity = crate::check::signature_of(fn_node);
    let parameter_labels: Vec<String> = symbol
        .params
        .iter()
        .map(|(name, ty)| {
            if ty.is_empty() {
                name.clone()
            } else {
                format!("{name}: {ty}")
            }
        })
        .collect();
    let mut label = format!("fn {}({})", symbol.name, parameter_labels.join(", "));
    if let Some(ret) = &symbol.ret {
        label.push_str(" -> ");
        label.push_str(ret);
    }
    Some(SignatureEntry {
        label,
        parameter_labels,
        names: arity.names,
        required: arity.required,
        total: arity.total,
    })
}

/// 同作用域内的同名函数（合法重载），按声明顺序——activeSignature 的下标就是这里的下标。
fn same_scope_functions(table: &SymbolTable, symbol: &crate::symbols::Symbol) -> Vec<usize> {
    let mut indices: Vec<usize> = table
        .symbols
        .iter()
        .enumerate()
        .filter(|(_, other)| {
            other.kind == "fn"
                && other.scope == symbol.scope
                && crate::overload::same_fn_name(&other.name, &symbol.name)
        })
        .map(|(index, _)| index)
        .collect();
    indices.sort_by_key(|&index| table.symbols[index].start);
    indices
}

/// 选哪条重载当 activeSignature。
///
/// 打分三项，都越小越好：① 必填数不超过已给个数 ② 总参数数够用 ③ 总参数数与实参个数最接近。
/// 并列时保持声明顺序——同一处代码的提示不该在两次请求间来回跳。
fn signature_score(entry: &SignatureEntry, arg_count: usize) -> (u8, u8, usize) {
    (
        u8::from(entry.required > arg_count),
        u8::from(arg_count > entry.total),
        entry.total.abs_diff(arg_count),
    )
}

fn pick_active_signature(
    entries: &[SignatureEntry],
    arg_count: usize,
    label: Option<&str>,
) -> usize {
    // 命名实参先缩一圈：只留下确实有这个形参名的声明，否则「按名字写实参」无法区分重载。
    let narrowed: Vec<usize> = match label {
        Some(name) => (0..entries.len())
            .filter(|&index| entries[index].names.iter().any(|n| n == name))
            .collect(),
        None => Vec::new(),
    };
    let pool: Vec<usize> = if narrowed.is_empty() {
        (0..entries.len()).collect()
    } else {
        narrowed
    };
    let mut best = pool[0];
    for &index in &pool {
        if signature_score(&entries[index], arg_count) < signature_score(&entries[best], arg_count)
        {
            best = index;
        }
    }
    best
}

/// textDocument/signatureHelp 的结果。
///
/// 只读提示：光标在某个调用的实参列表里时给出被调函数的签名（含重载）。
/// 被调名上、成员调用、函数当值调用一律不给——那些要么不是调用，要么需要类型推导。
fn signature_help(text: &str, position: &Json) -> Json {
    let byte = position_to_byte(text, position);
    let parsed = parse(text);
    let table = collect(&parsed.root);
    let Some((callee_node, open, close)) = complete_call_site(&parsed, byte) else {
        return Json::Null;
    };
    let callee = callee_node.start;
    // ADR 0041：`x |> f(...)` 的实参位看的是注入后的签名——`x` 占第一个位置形参，
    // 所以已经写下的实参个数与高亮下标都要 +1。
    let after_pipe = {
        let mut index = callee;
        let mut hit = false;
        while index > 0 {
            index -= 1;
            match parsed.tokens.get(index) {
                Some(token) if token.kind == crate::lexer::TokenKind::Newline => continue,
                Some(_) => {
                    hit = token_text(text, &parsed, index) == "|>";
                    break;
                }
                None => break,
            }
        }
        hit
    };
    let slot = argument_slot(text, &parsed, open, close, byte);
    // 被调种类决定签名来源与注入槽：
    // - 裸函数名：同作用域重载；`|>` 注入占第一个位置形参；
    // - `Owner.method`：只有标准库生成表有权威签名；实例成员不占形参槽，
    //   静态函数（Math.abs / Math.max …）被管道注入时占第一槽。
    let (entries, injected_first): (Vec<SignatureEntry>, bool) =
        if callee_node.kind == NodeKind::Member {
            let Some(root) = callee_node.children.first() else {
                return Json::Null;
            };
            if root.kind != NodeKind::Name {
                return Json::Null;
            }
            let Some(label) = callee_node.text.as_deref() else {
                return Json::Null;
            };
            if label.starts_with("?.") {
                return Json::Null;
            }
            let owner = root.text.clone().unwrap_or_default();
            let member = label.trim_start_matches('.');
            let mut found: Option<(String, crate::pipe::StdlibSignature, bool)> = None;
            for (signature, is_static) in crate::pipe::stdlib_member_candidates(&owner, member) {
                let Some(params) = crate::pipe::parse_stdlib_signature(signature) else {
                    continue;
                };
                if found.is_some() {
                    // 同名同时是静态与实例权威签名：不猜，交给 check 的歧义诊断。
                    return Json::Null;
                }
                found = Some((signature.to_string(), params, is_static));
            }
            let Some((label, params, is_static)) = found else {
                return Json::Null;
            };
            let entry = SignatureEntry {
                label,
                parameter_labels: params.labels,
                names: params.names,
                required: params.required,
                total: params.total,
            };
            (vec![entry], after_pipe && is_static)
        } else {
            let resolution = crate::symbols::resolve(&parsed.root, &table);
            let Some(target) = resolution
                .resolved
                .iter()
                .find(|entry| entry.start == callee)
                .map(|entry| entry.target)
            else {
                return Json::Null;
            };
            let Some(symbol) = table.symbols.get(target) else {
                return Json::Null;
            };
            if symbol.kind != "fn" {
                return Json::Null;
            }
            let entries: Vec<SignatureEntry> = same_scope_functions(&table, symbol)
                .into_iter()
                .filter_map(|index| signature_entry(&parsed, &table, index))
                .collect();
            (entries, after_pipe)
        };
    if entries.is_empty() {
        return Json::Null;
    }
    let written_count = slot.count + usize::from(injected_first);
    let active = pick_active_signature(&entries, written_count, slot.label.as_deref());
    let active_parameter = match &slot.label {
        // 命名实参：activeParameter 指向**声明里那个名字**的位置，不是它在调用里排第几。
        // LSP 3.16 的 SignatureInformation.activeParameter 就是按这个语义写的
        // （「命名实参对不上任何形参时无活动参数」）。
        // 对不上时干脆不给 activeParameter：宁可不高亮，也不指到错误的形参上。
        Some(label) => entries[active].names.iter().position(|name| name == label),
        None if entries[active].total == 0 => None,
        None => Some((slot.index + usize::from(injected_first)).min(entries[active].total - 1)),
    };
    let signatures: Vec<Json> = entries
        .iter()
        .map(|entry| {
            let parameters: Vec<Json> = entry
                .parameter_labels
                .iter()
                .map(|label| Json::Obj(vec![("label".into(), Json::Str(label.clone()))]))
                .collect();
            Json::Obj(vec![
                ("label".into(), Json::Str(entry.label.clone())),
                ("parameters".into(), Json::Arr(parameters)),
            ])
        })
        .collect();
    let mut result = vec![
        ("signatures".into(), Json::Arr(signatures)),
        ("activeSignature".into(), Json::Num(active as f64)),
    ];
    if let Some(parameter) = active_parameter {
        result.push(("activeParameter".into(), Json::Num(parameter as f64)));
    }
    Json::Obj(result)
}

// ---- references ----

/// 光标是否落在某个 token 上。
///
/// 右边界也算（`start <= byte <= end`）：「Find All References」是点在词上，
/// 而编辑器（以及选区）经常把光标停在词的**末尾**；只认严格包含会漏掉这一种落点。
/// token 之间总有分隔符，所以相邻的两个标识符不会同时命中同一个字节。
fn token_at(parsed: &ParseResult, index: usize, byte: usize) -> bool {
    matches!(parsed.tokens.get(index), Some(token) if token.start <= byte && byte <= token.end)
}

/// 光标落在哪条**声明**的名字上。
///
/// 声明名不是 `Name` 节点：它是 `Fn` / `Decl` / `Field` … 自己的 `text`，
/// `symbols::resolve` 的结果里根本没有「声明处」这一条引用。所以光标在声明上时
/// 必须先按符号表的「声明名区间」反查符号身份，不能指望拿名字去 `resolve` 里找。
///
/// 只认「区间原文正好等于符号名」的那些：`ImportBinding` 的 `text` 是整段
/// `show add`，不是标识符；把它算进来会给出一个盖住 `show` 的假位置。
fn declaration_symbol_at(
    text: &str,
    parsed: &ParseResult,
    table: &SymbolTable,
    byte: usize,
) -> Option<usize> {
    table.symbols.iter().position(|symbol| {
        let (start, end) =
            crate::symbols::decl_name_span(text, &parsed.tokens, symbol.start, &symbol.name);
        start < end
            && start <= byte
            && byte <= end
            && text.get(start..end) == Some(symbol.name.as_str())
    })
}

/// 一条 `Location`：`uri` + **只覆盖标识符本身**的 range。
///
/// 两个方向都走 `offset_position`（UTF-16 码元），不在这里自己按字符数列宽。
fn location_json(text: &str, uri: &str, start: usize, end: usize) -> Json {
    let (line, character) = offset_position(text, start);
    let (end_line, end_character) = offset_position(text, end);
    Json::Obj(vec![
        ("uri".into(), Json::Str(uri.to_string())),
        (
            "range".into(),
            range_json(line, character, end_line, end_character),
        ),
    ])
}

/// 光标处的符号下标：先在声明名区间里反查，再从 `resolve` 的结果里找。
///
/// references 与 rename / prepareRename **共用这一份定位**（计划 §3.1 的「定位只有一处」），
/// 各自不要另写一套「光标落在哪个名字上」的判定。
fn symbol_at_position(
    text: &str,
    parsed: &ParseResult,
    table: &SymbolTable,
    resolution: &crate::symbols::Resolution,
    position: &Json,
) -> Option<usize> {
    let byte = position_to_byte(text, position);
    // 光标在声明上时从声明名区间反查，在引用上时从 resolve 的那一条取 target。
    declaration_symbol_at(text, parsed, table, byte).or_else(|| {
        resolution
            .resolved
            .iter()
            .find(|entry| token_at(parsed, entry.start, byte))
            .map(|entry| entry.target)
    })
}

/// 一组符号在源码里的出现位置：声明名（可选）+ `resolve` 给出的全部 `Name` 引用。
///
/// **符号身份用符号表下标**，不是名字：`targets` 里的每个下标都算同一组，
/// 其余符号的引用一概不收（同名不同符号不能混，见下一条注释的用例）。
///
/// 区间只来自 `decl_name_span` 与 token 的字节区间——**不按字符串搜索**：
/// 注释与字符串里的同名文本根本不是 token（计划 §2.2d）。成员名、命名实参标签、
/// 类型注解另有来源（见 `rename_spans`）。
fn occurrence_spans(
    text: &str,
    parsed: &ParseResult,
    table: &SymbolTable,
    resolution: &crate::symbols::Resolution,
    targets: &[usize],
    include_declarations: bool,
) -> Vec<(usize, usize)> {
    let mut spans: Vec<(usize, usize)> = resolution
        .resolved
        .iter()
        .filter(|entry| targets.contains(&entry.target))
        .filter_map(|entry| {
            parsed
                .tokens
                .get(entry.start)
                .map(|token| (token.start, token.end))
        })
        .collect();
    if include_declarations {
        for &target in targets {
            let Some(symbol) = table.symbols.get(target) else { continue };
            let (start, end) =
                crate::symbols::decl_name_span(text, &parsed.tokens, symbol.start, &symbol.name);
            // 取不到真正的名字 token（例如整段文本的导入绑定）时宁可不给声明位置，
            // 也不给一个盖住关键字 / `show` 的区间。
            if start < end && text.get(start..end) == Some(symbol.name.as_str()) {
                spans.push((start, end));
            }
        }
    }
    spans.sort_unstable();
    spans.dedup();
    spans
}

/// textDocument/references 的结果（**单文件**，见 docs/lsp-references-plan.md Step 2）。
///
/// **符号身份 = 符号表下标**，不是名字。同名不同符号是这里最容易做错的地方：
///
/// ```henosis
/// fn f() -> Integer { let x = 1  x }
/// fn g() -> Integer { let x = 2  x }
/// ```
///
/// 两个 `x` 在 `symbols` 里是两条声明、两个作用域。按名字匹配会把 `g` 的 `x`
/// 一起算进 `f` 的引用里——用户据此重命名或删函数就会改错地方。
/// 所以只收 `Resolved.target == target` 的条目。
///
/// 只对「经 `Name` 节点解析到的声明」给结果；成员名 `todo.title`、限定调用
/// `math.add(...)`、导入名一律返回**空数组**（`resolve` 是文件内解析，成员名根本
/// 没有 `Name` 节点）——不猜，比猜错安全（计划 §2.1 的「Step 2 明确不覆盖」）。
fn references(
    text: &str,
    uri: &str,
    analysis: &DocAnalysis,
    position: &Json,
    include_declaration: bool,
) -> Vec<Json> {
    // AST / 符号表 / 引用解析来自文档级缓存：光标移动只做「定位 + 取区间」，
    // 不再每请求重算一遍（见 DocAnalysis）。
    let Some(target) = symbol_at_position(
        text,
        &analysis.parsed,
        &analysis.table,
        &analysis.resolution,
        position,
    ) else {
        return Vec::new();
    };
    occurrence_spans(
        text,
        &analysis.parsed,
        &analysis.table,
        &analysis.resolution,
        &[target],
        include_declaration,
    )
    .into_iter()
    .map(|(start, end)| location_json(text, uri, start, end))
    .collect()
}

/// 一条「声明」的 `Location`：`uri` + **声明名字本身**的 range。
///
/// definition 与 typeDefinition 共用这一份。`decl` 来自 `SymbolHit::decl`
/// （即 `symbols::decl_name_byte` 的唯一实现），这里再要求「区间原文正好等于符号名」——
/// `ImportBinding` 那种整段文本（`show add`）会给出一个盖住关键字的位置，宁可返回 `None`。
fn declaration_location(text: &str, uri: &str, name: &str, decl: usize) -> Option<Json> {
    let end = decl + name.len();
    if text.get(decl..end) != Some(name) {
        return None;
    }
    Some(location_json(text, uri, decl, end))
}

// ---- documentHighlight ----

/// LSP 的 `DocumentHighlightKind`：1 = Text（不区分读 / 写）。
///
/// 现有的定位不区分「这里是读还是写」，所以如实报 Text。猜一个 `3`（Write）
/// 会让编辑器把只读位置也染成写色——比不区分更误导。
const HIGHLIGHT_KIND_TEXT: f64 = 1.0;

/// `textDocument/documentHighlight`：光标处符号在本文件内的**全部**出现位置（含声明）。
///
/// 定位与符号身份判定**完全复用** references 的那一份（`symbol_at_position` +
/// `occurrence_spans`），本函数只做两件 references 不做的事：
///
/// 1. `include_declarations` 恒为 `true`——规范里 documentHighlight **没有**
///    `includeDeclaration` 开关，漏掉声明就是漏了一处高亮；
/// 2. 输出 `DocumentHighlight`（`{ range, kind }`），不是 `Location`（不带 `uri`）。
fn document_highlight(text: &str, analysis: &DocAnalysis, position: &Json) -> Vec<Json> {
    // 边界修饰符（ADR 0043 D1）不是符号，但确实是这一处的语法成分：光标落在
    // extern / export 上时只把这一个词高亮（没有「其他出现位置」可连带）。
    let byte = position_to_byte(text, position);
    if let Some((start, end, _word)) = word_at(text, byte) {
        if ffi_modifier_at(&analysis.parsed, text, start).is_some() {
            let (line, character) = offset_position(text, start);
            let (end_line, end_character) = offset_position(text, end);
            return vec![Json::Obj(vec![
                (
                    "range".into(),
                    range_json(line, character, end_line, end_character),
                ),
                ("kind".into(), Json::Num(HIGHLIGHT_KIND_TEXT)),
            ])];
        }
    }
    let Some(target) = symbol_at_position(
        text,
        &analysis.parsed,
        &analysis.table,
        &analysis.resolution,
        position,
    ) else {
        return Vec::new();
    };
    occurrence_spans(
        text,
        &analysis.parsed,
        &analysis.table,
        &analysis.resolution,
        &[target],
        true,
    )
    .into_iter()
    .map(|(start, end)| {
        let (line, character) = offset_position(text, start);
        let (end_line, end_character) = offset_position(text, end);
        Json::Obj(vec![
            (
                "range".into(),
                range_json(line, character, end_line, end_character),
            ),
            ("kind".into(), Json::Num(HIGHLIGHT_KIND_TEXT)),
        ])
    })
    .collect()
}

// ---- typeDefinition ----

/// 这个符号是不是**类型声明**（F12 跳过去的那个目标）。
fn is_type_symbol(symbol: &crate::symbols::Symbol) -> bool {
    TYPE_KINDS.contains(&symbol.kind)
}

/// `textDocument/typeDefinition`：跳到光标处**类型**的声明。
///
/// 两种落点，顺序不能反：
///
/// 1. 光标本身落在类型名上（`record User` 的声明、`: User` 的注解、`List<User>`
///    的实参、构造器 `User(...)`）——那个名字就是答案，直接走 definition 的符号表查询
///    （`find_symbol` + `declaration_location`，不另写一套）；
/// 2. 否则取阶段 2 的 `check::type_at` 推断类型，再查符号表。
///
/// **泛型怎么办**：`List<Integer>` 的基础类型名是 `List`，内建类型没有声明可跳
/// → 返回 `None`（规范里就是 `null`）。跳错比不跳更伤人，不猜近似目标。
fn type_definition(
    text: &str,
    uri: &str,
    analysis: &DocAnalysis,
    position: &Json,
) -> Option<Json> {
    let parsed = &analysis.parsed;
    let table = &analysis.table;
    let byte = position_to_byte(text, position);
    if let Some((start, _, word)) = word_at(text, byte) {
        if let Some(hit) = find_symbol(parsed, table, text, &word, start) {
            if is_type_symbol(hit.symbol) {
                return declaration_location(text, uri, &hit.symbol.name, hit.decl);
            }
        }
    }
    let inferred = check::type_at_with_typer(text, &analysis.pipe_parsed, byte, &analysis.pipe_typer)?;
    // 基础类型名由 check 提供（类型文本语法只在那里有一份实现）。
    let name = check::base_type_name(&inferred.text);
    if name.is_empty() {
        return None;
    }
    let hit = find_symbol(parsed, table, text, name, byte)?;
    if !is_type_symbol(hit.symbol) {
        return None;
    }
    declaration_location(text, uri, &hit.symbol.name, hit.decl)
}

// ---- rename ----

/// LSP 3.17 的 `ErrorCodes.RequestFailed`（-32803）：请求合法但执行失败。
/// 编辑器会把 `message` 原样显示给用户，正好用来解释「这次改名为什么被拒绝」。
const REQUEST_FAILED: f64 = -32803.0;

/// 一次改名的三种结局，与 LSP 的三种返回语义一一对应，不能混用。
enum RenameOutcome {
    /// 可以改：下发的 `WorkspaceEdit`
    Edit(Json),
    /// 这个位置不可重命名 → 响应 `null`（规范定义的「不能改」）
    NotRenameable,
    /// 拒绝 → `RequestFailed` 错误，理由给用户看
    Rejected(String),
}

/// 会出现在 `Type` 节点里的声明种类（类型名不是 `Name` 节点，见 `type_reference_spans`）。
const TYPE_KINDS: &[&str] = &["type", "record", "class", "interface", "view"];

/// rename 的作用单元：光标处符号 + **同作用域里同名**的声明。
///
/// 裁决（task-71）：改名改的是「名字」本身，所以同名的重载必须一起改——
/// 只改一条重载会让「两个同名函数变成一个改了名、一个没改」。函数的「同名」走
/// `overload::same_fn_name`（0004 首字母折叠：`GetName` 与 `getName` 是同一个名字），
/// 其余符号按字面相等；函数与非函数互不归组（`fn size` 与 `let size` 是两回事）。
///
/// **必须限同作用域**：不同作用域里的同名变量是遮蔽关系而不是同一个名字
/// （references 的用例 `same_name_in_another_function_is_a_different_symbol` 钉住了这条），
/// 改 `f` 里的 `x` 不能连带 `g` 里的 `x`。
fn rename_group(table: &SymbolTable, target: usize) -> Vec<usize> {
    let Some(anchor) = table.symbols.get(target) else {
        return Vec::new();
    };
    table
        .symbols
        .iter()
        .enumerate()
        .filter(|(_, symbol)| {
            if symbol.scope != anchor.scope {
                return false;
            }
            if anchor.kind == "fn" {
                symbol.kind == "fn" && crate::overload::same_fn_name(&symbol.name, &anchor.name)
            } else {
                symbol.kind != "fn" && symbol.name == anchor.name
            }
        })
        .map(|(index, _)| index)
        .collect()
}

/// 「这一类声明能不能改名」的统一判定：不能改时给出一句理由。
///
/// 两种情况都是「节点层面定位不到使用处，只能改一半」的硬伤，所以明确拒绝而不是
/// 下发半个编辑——半个编辑就是改坏用户的代码：
/// - **成员名**（`todo.title` / `self.helper()`）：`Member::text` 带前导点，没有 `Name` 节点；
/// - **导入子句里的名字**：`ImportBinding::text` 是整段 `show add`，属于跨文件重命名（Step 4）。
fn rename_blocker(parsed: &ParseResult, table: &SymbolTable, group: &[usize]) -> Option<String> {
    for &index in group {
        let Some(symbol) = table.symbols.get(index) else { continue };
        if symbol.kind == "import" {
            return Some(format!(
                "`{}` 出现在 import 子句里：跨文件重命名尚未支持（docs/lsp-references-plan.md Step 4）",
                symbol.name
            ));
        }
        if is_type_body_member(parsed, symbol) {
            return Some(format!(
                "`{}` 是类型体里的成员：成员名的使用处（`todo.{}` / `self.{}()`）在语法树里没有独立的 `Name` 节点，改名会只改声明、改不到使用处，故单文件 rename 暂不支持",
                symbol.name, symbol.name, symbol.name
            ));
        }
    }
    None
}

/// 声明是不是**类型体里的成员**（`record` / `class` / `interface` 里的字段或方法）。
///
/// 判据是「声明节点**直接**挂在 `type-body` 块的子节点里」：只看直接父层，
/// 方法体里声明的嵌套函数不是成员。
fn is_type_body_member(parsed: &ParseResult, symbol: &crate::symbols::Symbol) -> bool {
    fn walk(node: &Node, start: usize, parent_is_type_body: bool) -> Option<bool> {
        if node.start == start && matches!(node.kind, NodeKind::Field | NodeKind::Fn) {
            return Some(parent_is_type_body);
        }
        let child_is_member =
            node.kind == NodeKind::Block && node.text.as_deref() == Some("type-body");
        node.children
            .iter()
            .find_map(|child| walk(child, start, child_is_member))
    }
    walk(&parsed.root, symbol.start, false).unwrap_or(false)
}

/// 新名字是不是一个**标识符**：判据来自 lexer，不在这里手写字符规则
/// （计划 §2.2b：不能拿 `is_word_char` 这种文本层启发式当语法规则）。
///
/// 返回 `Some(理由)` 表示不能用作名字。
fn identifier_problem(raw: &str) -> Option<String> {
    use crate::lexer::TokenKind;
    if raw.is_empty() {
        return Some("新名字不能为空".to_string());
    }
    let Ok(tokens) = crate::lexer::lex(raw) else {
        return Some(format!("`{raw}` 不是合法标识符：词法分析失败"));
    };
    // 词法上必须**恰好一个 Ident token，且盖满整段输入**：
    // 这一条同时挡掉空串、纯数字、含空格、含标点的情况。
    let significant: Vec<&crate::lexer::Token> = tokens
        .iter()
        .filter(|token| {
            !matches!(
                token.kind,
                TokenKind::Whitespace | TokenKind::Newline | TokenKind::Comment | TokenKind::Eof
            )
        })
        .collect();
    match significant.as_slice() {
        [token] if token.kind == TokenKind::Ident && token.start == 0 && token.end == raw.len() => {}
        _ => {
            return Some(format!(
                "`{raw}` 不是合法标识符：名字必须是一条词法上的标识符（允许字母、数字、`_` 与 `-`，不能以数字开头，不能含空格或标点）"
            ));
        }
    }
    // 关键字与内建类型名同样不能当名字：词表只有 parser 一处，不在 LSP 里另抄。
    if crate::parser::keyword_list().iter().any(|keyword| *keyword == raw) {
        return Some(format!("`{raw}` 是关键字，不能当作名字"));
    }
    if builtin_type_names().iter().any(|name| name == raw)
        || type_alias_pairs().iter().any(|(alias, _)| alias == raw)
    {
        return Some(format!("`{raw}` 是内建类型名（或它的别名），不能当作名字"));
    }
    None
}

/// 类型名出现在 `Type` 节点里（`fn f(u: User)`、`List<User>`、`-> User`）：
/// 那不是 `Name` 节点，`resolve` 不会给出它。按节点补上——否则改类型名只改声明，
/// 使用处的注解还指着旧名，直接把代码改坏。
fn type_reference_spans(
    parsed: &ParseResult,
    table: &SymbolTable,
    group: &[usize],
) -> Vec<(usize, usize)> {
    let mut names: Vec<&str> = Vec::new();
    for &index in group {
        let Some(symbol) = table.symbols.get(index) else { continue };
        if TYPE_KINDS.contains(&symbol.kind) {
            names.push(symbol.name.as_str());
        }
    }
    if names.is_empty() {
        return Vec::new();
    }
    let mut spans = Vec::new();
    collect_type_spans(&parsed.root, &parsed.tokens, &names, &mut spans);
    spans
}

fn collect_type_spans(
    node: &Node,
    tokens: &[crate::lexer::Token],
    names: &[&str],
    out: &mut Vec<(usize, usize)>,
) {
    if node.kind == NodeKind::Type {
        if let Some(text) = node.text.as_deref() {
            if names.contains(&text) {
                if let Some(token) = tokens.get(node.start) {
                    out.push((token.start, token.end));
                }
            }
        }
    }
    for child in &node.children {
        collect_type_spans(child, tokens, names, out);
    }
}

/// 形参改名时，命名实参的标签要一起改。
///
/// `f(w: 2)` 里的 `w` 是 `Param::text`，**不是 `Name` 节点**，`resolve` 不会给出它。
/// 只改形参名而标签留着旧名，调用点就绑不上——这是「按节点改」覆盖不到的一处，
/// 必须补上（计划 §2.3 的探针 p1：`Param w w: 2`）。
fn named_argument_spans(
    parsed: &ParseResult,
    table: &SymbolTable,
    resolution: &crate::symbols::Resolution,
    group: &[usize],
) -> Vec<(usize, usize)> {
    let params: Vec<&crate::symbols::Symbol> = group
        .iter()
        .filter_map(|&index| table.symbols.get(index))
        .filter(|symbol| symbol.kind == "param")
        .collect();
    if params.is_empty() {
        return Vec::new();
    }
    // 形参属于哪个函数：在 AST 里找「直接包含这个 Param 节点的 Fn」，再把那个 Fn 的
    // 关键字 token 对回符号表。不能拿 scope 反查——形参在函数的**子**作用域里，
    // 而 fn 符号本身在父作用域，两者 scope 不同。
    let owners: Vec<usize> = params
        .iter()
        .filter_map(|param| owning_fn_start(&parsed.root, param.start))
        .filter_map(|start| {
            table
                .symbols
                .iter()
                .position(|symbol| symbol.kind == "fn" && symbol.start == start)
        })
        .collect();
    let names: Vec<&str> = params.iter().map(|param| param.name.as_str()).collect();
    let mut spans = Vec::new();
    collect_named_argument_spans(&parsed.root, parsed, resolution, &owners, &names, &mut spans);
    spans
}

/// 包含某个形参声明的 `Fn` 节点的关键字 token 下标。
fn owning_fn_start(node: &Node, param_start: usize) -> Option<usize> {
    if node.kind == NodeKind::Fn
        && node
            .children
            .iter()
            .any(|child| child.kind == NodeKind::Param && child.start == param_start)
    {
        return Some(node.start);
    }
    node.children
        .iter()
        .find_map(|child| owning_fn_start(child, param_start))
}

fn collect_named_argument_spans(
    node: &Node,
    parsed: &ParseResult,
    resolution: &crate::symbols::Resolution,
    owners: &[usize],
    names: &[&str],
    out: &mut Vec<(usize, usize)>,
) {
    if node.kind == NodeKind::Call {
        if let Some(callee) = node.children.first() {
            if callee.kind == NodeKind::Name {
                let target = resolution
                    .resolved
                    .iter()
                    .find(|entry| entry.start == callee.start)
                    .map(|entry| entry.target);
                if target.map(|target| owners.contains(&target)).unwrap_or(false) {
                    for argument in node.children.iter().skip(1) {
                        if argument.kind != NodeKind::Param {
                            continue;
                        }
                        // 位置实参的 `Param::text` 是 None，只有命名实参有标签。
                        let Some(label) = argument.text.as_deref() else { continue };
                        if !names.contains(&label) {
                            continue;
                        }
                        if let Some(token) = parsed.tokens.get(argument.start) {
                            out.push((token.start, token.end));
                        }
                    }
                }
            }
        }
    }
    for child in &node.children {
        collect_named_argument_spans(child, parsed, resolution, owners, names, out);
    }
}

/// rename 要改的**全部**位置：声明名 + `Name` 引用 + 命名实参标签 + 类型注解。
fn rename_spans(
    text: &str,
    parsed: &ParseResult,
    table: &SymbolTable,
    resolution: &crate::symbols::Resolution,
    group: &[usize],
) -> Vec<(usize, usize)> {
    let mut spans = occurrence_spans(text, parsed, table, resolution, group, true);
    spans.extend(named_argument_spans(parsed, table, resolution, group));
    spans.extend(type_reference_spans(parsed, table, group));
    spans.sort_unstable();
    spans.dedup();
    spans
}

/// 改名后同一作用域里是否还留着**另一个**同名声明。
///
/// `duplicates` 只覆盖函数 / 类型的重复定义；变量允许重复声明（后声明取代前值），
/// 所以「把 `b` 改成已存在的 `a`」不会进 duplicates，却会让原来的 `a` 被遮蔽——
/// 那同样是改坏代码，必须一起拒绝。函数按 0004 折叠判定（`same_fn_name`）。
fn same_scope_conflict(table: &SymbolTable, group: &[usize], new_name: &str) -> Option<String> {
    let anchor = table.symbols.get(*group.first()?)?;
    let renaming_functions = anchor.kind == "fn";
    let scopes: Vec<usize> = group
        .iter()
        .filter_map(|&index| table.symbols.get(index).map(|symbol| symbol.scope))
        .collect();
    table
        .symbols
        .iter()
        .enumerate()
        .filter(|(index, _)| !group.contains(index))
        .find(|(_, symbol)| {
            scopes.contains(&symbol.scope)
                && if renaming_functions {
                    symbol.kind == "fn" && crate::overload::same_fn_name(&symbol.name, new_name)
                } else {
                    symbol.kind != "fn" && symbol.name == new_name
                }
        })
        .map(|(_, symbol)| format!("{} `{}`", symbol.kind, symbol.name))
}

/// 把若干互不重叠的区间一次性替换成同一段文本。
///
/// 输入必须已排序（`rename_spans` 已排序去重）；遇到重叠 / 越界就跳过后面那一处，
/// 宁可少改也不要拼出重复文本。
fn replace_spans(text: &str, spans: &[(usize, usize)], replacement: &str) -> String {
    let mut out = String::with_capacity(text.len() + spans.len() * replacement.len());
    let mut cursor = 0usize;
    for &(start, end) in spans {
        if start < cursor || end > text.len() || start > end {
            continue;
        }
        out.push_str(&text[cursor..start]);
        out.push_str(replacement);
        cursor = end;
    }
    out.push_str(&text[cursor..]);
    out
}

/// 一条 `TextEdit`：range 覆盖**标识符本身**（UTF-16 码元），newText 是新名字。
fn rename_edit(text: &str, start: usize, end: usize, new_name: &str) -> Json {
    let (line, character) = offset_position(text, start);
    let (end_line, end_character) = offset_position(text, end);
    Json::Obj(vec![
        (
            "range".into(),
            range_json(line, character, end_line, end_character),
        ),
        ("newText".into(), Json::Str(new_name.to_string())),
    ])
}

/// `WorkspaceEdit.changes`：uri → 一组 `TextEdit`。
///
/// 返回的是**规范里的 WorkspaceEdit 对象**，不是自定义结构：
/// 客户端（含其它语言的 LSP 客户端）只认这个形状（LSP 3.17 §textDocument/rename）。
fn workspace_edit(uri: &str, edits: Vec<Json>) -> Json {
    Json::Obj(vec![(
        "changes".into(),
        Json::Obj(vec![(uri.to_string(), Json::Arr(edits))]),
    )])
}

/// `textDocument/prepareRename`：`{range, placeholder}`，不可改名时返回 `None` → `null`。
fn prepare_rename(text: &str, position: &Json) -> Option<Json> {
    let parsed = parse(text);
    let table = collect(&parsed.root);
    let resolution = crate::symbols::resolve(&parsed.root, &table);
    let target = symbol_at_position(text, &parsed, &table, &resolution, position)?;
    let group = rename_group(&table, target);
    if group.is_empty() || rename_blocker(&parsed, &table, &group).is_some() {
        return None;
    }
    let cursor = position_to_byte(text, position);
    let (start, end) = rename_spans(text, &parsed, &table, &resolution, &group)
        .into_iter()
        .find(|&(start, end)| start <= cursor && cursor <= end)?;
    let (line, character) = offset_position(text, start);
    let (end_line, end_character) = offset_position(text, end);
    Some(Json::Obj(vec![
        (
            "range".into(),
            range_json(line, character, end_line, end_character),
        ),
        // 占位符是**光标处那一种写法**：折叠名场景下声明写 `GetName`、调用点写 `getName`，
        // 用户正在改的是他看见的那个（改完以后全部统一成新名字）。
        (
            "placeholder".into(),
            Json::Str(text.get(start..end)?.to_string()),
        ),
    ]))
}

/// `textDocument/rename` 的全部决策。
fn rename(text: &str, uri: &str, position: &Json, new_name: &str) -> RenameOutcome {
    let parsed = parse(text);
    let table = collect(&parsed.root);
    let resolution = crate::symbols::resolve(&parsed.root, &table);
    let Some(target) = symbol_at_position(text, &parsed, &table, &resolution, position) else {
        return RenameOutcome::NotRenameable;
    };
    let group = rename_group(&table, target);
    if group.is_empty() {
        return RenameOutcome::NotRenameable;
    }
    if let Some(problem) = rename_blocker(&parsed, &table, &group) {
        return RenameOutcome::Rejected(problem);
    }
    if let Some(problem) = identifier_problem(new_name) {
        return RenameOutcome::Rejected(problem);
    }
    let spans = rename_spans(text, &parsed, &table, &resolution, &group);
    if spans.is_empty() {
        return RenameOutcome::NotRenameable;
    }
    let edited = replace_spans(text, &spans, new_name);
    // 自校验（计划 §2.2c）：改完**重新 parse + collect**。
    let after = parse(&edited);
    if after.diags.len() > parsed.diags.len() {
        return RenameOutcome::Rejected(format!(
            "改名为 `{new_name}` 后解析诊断由 {} 条变成 {} 条，已拒绝这次改动",
            parsed.diags.len(),
            after.diags.len()
        ));
    }
    let after_table = collect(&after.root);
    // duplicates 是 `symbols::collect` 对「同作用域重名」的判定；函数名比较走
    // `symbols::same_declaration` → `overload::same_fn_name`（0004 首字母折叠）。
    // 所以这里**不必也不该**再拿 `==` 比较名字：数一数有没有变多就够了。
    if after_table.duplicates.len() > table.duplicates.len() {
        return RenameOutcome::Rejected(format!(
            "改名为 `{new_name}` 后同作用域出现重复定义（duplicates {} → {} 条），已拒绝这次改动",
            table.duplicates.len(),
            after_table.duplicates.len()
        ));
    }
    if let Some(conflict) = same_scope_conflict(&table, &group, new_name) {
        return RenameOutcome::Rejected(format!(
            "改名为 `{new_name}` 会与同作用域的 {conflict} 冲突，已拒绝这次改动"
        ));
    }
    let edits: Vec<Json> = spans
        .iter()
        .map(|&(start, end)| rename_edit(text, start, end, new_name))
        .collect();
    RenameOutcome::Edit(workspace_edit(uri, edits))
}

/// `record` 字段表最多显示的条数；其余归入「… 另有 N 个」。
const RECORD_FIELDS_SHOWN: usize = 8;

/// 一条声明的 hover 正文。
///
/// 三类各自成形：函数给**完整签名**（参数名 + 类型 + 返回类型）、`record` 给字段表、
/// 其余沿用 `kind 名字: 类型`。类型一律走 `type_display`（已渲染泛型参数与 `?`）；
/// 只有没有 `type_display` 的符号才退回外层名 `type_name`。
fn symbol_hover_markdown(hit: &SymbolHit, word: &str) -> String {
    let symbol = hit.symbol;
    let mut value = match symbol.kind {
        "fn" => {
            let params: Vec<String> = symbol
                .params
                .iter()
                .map(|(name, ty)| {
                    if ty.is_empty() {
                        name.clone()
                    } else {
                        format!("{name}: {ty}")
                    }
                })
                .collect();
            // 边界声明（ADR 0043 D1）的签名带修饰符前缀：hover 要能看出「这是宿主
            // 提供的 / 导出给宿主的」，而不是一条普通 fn。
            let mut signature = match hit.ffi {
                Some(modifier) => format!("{} fn {word}({})", modifier.as_str(), params.join(", ")),
                None => format!("fn {word}({})", params.join(", ")),
            };
            if let Some(ret) = &symbol.ret {
                signature.push_str(" -> ");
                signature.push_str(ret);
            }
            signature
        }
        "record" if !symbol.fields.is_empty() => {
            let mut body = format!("record {word} {{");
            for (name, ty) in symbol.fields.iter().take(RECORD_FIELDS_SHOWN) {
                body.push_str(&format!("\n  {name}: {ty}"));
            }
            let hidden = symbol.fields.len().saturating_sub(RECORD_FIELDS_SHOWN);
            if hidden > 0 {
                body.push_str(&format!("\n  … 另有 {hidden} 个"));
            }
            body.push_str("\n}");
            body
        }
        kind => match crate::symbols::type_display_or_name(symbol) {
            Some(ty) => format!("{kind} {word}: {ty}"),
            None => format!("{kind} {word}"),
        },
    };
    if hit.overloads > 1 {
        let others = hit.overloads - 1;
        value.push_str(&format!("\n// 另有 {others} 个重载"));
    }
    // 边界声明（ADR 0043 D1）：一行说清「谁提供实现 / 导出成什么符号」。
    match hit.ffi {
        Some(crate::parser::FfiModifier::Extern) => value.push_str(&format!(
            "\n// 宿主提供实现（C ABI）：本模块不发定义，链接期需要宿主侧的 {} 符号",
            symbol.name
        )),
        Some(crate::parser::FfiModifier::Export) => value.push_str(&format!(
            "\n// 导出给宿主：产物里额外发 {}（ADR 0043 D1）",
            crate::ir::abi::export_symbol(&symbol.name)
        )),
        None => {}
    }
    format!("```henosis\n{value}\n```")
}

/// 元组类型的 hover 文案修正。
///
/// 类型文本由 symbols 渲染，而 symbols 只认「具名 + 泛型」形态：元组类型的 Type
/// 节点没有 text，会被渲染成 `<Integer, Text>`——一个用户写不出来的类型。
/// 这里按同一份 AST 把每种元组形态的「假渲染」换成 check 的口径（`(Integer, Text)`），
/// 不改 symbols 的渲染规则（它还有别的调用方，且不在本任务的可改范围内）。
fn fix_tuple_type_markdown(markdown: &str, parsed: &ParseResult) -> String {
    if !markdown.contains('<') {
        return markdown.to_string();
    }
    let mut pairs: Vec<(String, String)> = Vec::new();
    fn scan(node: &Node, pairs: &mut Vec<(String, String)>) {
        if matches!(
            node.kind,
            NodeKind::Type | NodeKind::TypeNullable | NodeKind::DecoratedType
        ) && crate::check::annotation_has_tuple(node)
        {
            if let (Some(bogus), Some(proper)) = (
                crate::symbols::type_display_of(node),
                crate::check::annotation_display(node),
            ) {
                if bogus != proper && !pairs.iter().any(|(seen, _)| *seen == bogus) {
                    pairs.push((bogus, proper));
                }
            }
        }
        for child in &node.children {
            scan(child, pairs);
        }
    }
    scan(&parsed.root, &mut pairs);
    let mut out = markdown.to_string();
    // 外层先替换（pre-order），内层的假渲染随之消失。
    for (bogus, proper) in pairs {
        out = out.replace(&bogus, &proper);
    }
    out
}

/// 把「推断类型」追加到声明形态后面。
///
/// 单起一段而不是塞进签名：签名讲「声明是什么」，推断讲「这里是什么」——
/// 两个语义塞在一起，用户分不清哪一段说的是哪个（0037 的教训）。
/// 推断不出来（`check::type_at` 返回 None）时原样返回，不显示 `Unknown`。
fn with_inferred_type(markdown: &str, inferred: Option<&check::InferredType>) -> String {
    match inferred {
        Some(ty) => format!("{markdown}\n\n---\n\n推断类型：`{}`", ty.text),
        None => markdown.to_string(),
    }
}

/// 只有推断类型、没有声明的 hover 正文（光标落在表达式 / 字面量上时）。
fn inferred_type_markdown(text: &str) -> String {
    format!("推断类型：`{text}`")
}

/// hover 响应的统一外壳：Markdown 正文 + 覆盖光标所在词的范围。
fn hover_response(id: Option<&Json>, text: &str, start: usize, end: usize, markdown: &str) -> String {
    let (line, character) = offset_position(text, start);
    let (end_line, end_character) = offset_position(text, end);
    respond(
        id,
        Json::Obj(vec![
            (
                "contents".into(),
                Json::Obj(vec![
                    ("kind".into(), Json::Str("markdown".into())),
                    ("value".into(), Json::Str(markdown.to_string())),
                ]),
            ),
            (
                "range".into(),
                range_json(line, character, end_line, end_character),
            ),
        ]),
    )
}

/// `describe_json()` 的 `type_aliases`：别名 → 规范名。
///
/// 解析失败时返回空表：宁可少一条 hover，也不在 LSP 里手抄一份别名对照。
fn type_alias_pairs() -> Vec<(String, String)> {
    let Some(described) = json::parse(&crate::parser::describe_json()) else {
        return Vec::new();
    };
    let Some(Json::Obj(items)) = described.get("type_aliases") else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|(alias, target)| Some((alias.clone(), target.as_str()?.to_string())))
        .collect()
}

/// `describe_json()` 的 `builtin_types`。
fn builtin_type_names() -> Vec<String> {
    let Some(described) = json::parse(&crate::parser::describe_json()) else {
        return Vec::new();
    };
    described
        .get("builtin_types")
        .map(|list| {
            list.as_arr()
                .iter()
                .filter_map(|item| item.as_str().map(|name| name.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

/// 内建类型的一句话说明。键是规范名（别名的目标），缺键时走兜底。
fn builtin_type_doc(name: &str) -> Option<&'static str> {
    Some(match name {
        "Integer" => "任意精度整数，溢出自动提升。",
        "Number" => "双精度浮点（`f64`）；与整数混算时按需提升成 `Number`。",
        "Text" => "UTF-8 存储、grapheme 感知索引的不可变文本序列。",
        // ADR 0044 D2：Bytes 与 Text 并列，不是它的子类型
        "Bytes" => "不可变的原始字节序列；`b\"…\"` 字面量，长度是**字节数**，没有编码与字符边界。",
        "Boolean" => "布尔值：`true` / `false`。",
        "None" => "单元类型：只表示「没有值」（函数不返回值时的结果类型）。",
        "List" => "有序序列 `List<T>`；下标从 0 开始，长度用 `.length`。",
        "Map" => "键值表 `Map<K, V>`；用 `{ \"k\": v }` 建，遍历用 `.entries()`。",
        "Result" => "可能失败的结果 `Result<T, E>`：`Ok(v)` 或 `Err(e)`，用 `switch` 分支取出。",
        "DateTime" => "瞬时 + 显式偏移（内部按 UTC 基准）；`DateTime.now()` 返回 UTC。",
        "Duration" => "精确时长；日历月 / 年不在该类型里。",
        _ => return None,
    })
}

/// 内建类型的 hover：先用 `builtin_types` + `type_aliases` 校验，再补说明与别名。
///
/// `DateTime` / `Duration` 不在 `builtin_types`（它们在 stdlib 的 time 模块里定义），
/// 存在性用生成的成员表确认——同样是既有事实源，不在这里另立清单。
fn builtin_type_hover(word: &str) -> Option<String> {
    let aliases = type_alias_pairs();
    let canonical = aliases
        .iter()
        .find(|(alias, _)| alias == word)
        .map(|(_, target)| target.clone())
        .unwrap_or_else(|| word.to_string());
    let in_describe = builtin_type_names().iter().any(|name| *name == canonical);
    let in_stdlib_table = matches!(canonical.as_str(), "DateTime" | "Duration")
        && crate::stdlib_members::STD_MEMBERS
            .iter()
            .any(|(facade, _)| *facade == canonical);
    if !in_describe && !in_stdlib_table {
        return None;
    }
    let doc = builtin_type_doc(&canonical).unwrap_or("语言内建类型。");
    let mut out = format!("**内建类型** `{canonical}`\n\n{doc}");
    if word != canonical {
        out.push_str(&format!("\n\n`{word}` 是 `{canonical}` 的别名。"));
    }
    let names: Vec<&str> = aliases
        .iter()
        .filter(|(_, target)| *target == canonical)
        .map(|(alias, _)| alias.as_str())
        .collect();
    if !names.is_empty() && word == canonical {
        let list: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
        out.push_str(&format!("\n\n别名：{}", list.join("、")));
    }
    Some(out)
}

/// 内建函数的一句话说明（签名另取，见 `builtin_fn_hover`）。
fn builtin_fn_doc(name: &str) -> &'static str {
    match name {
        "print" => "把各实参依次写到标准输出，末尾补一个换行；返回 `None`。",
        "write" => "把各实参依次写到标准输出，**不**补换行；返回 `None`。",
        _ => "解释器直接分派的内建函数。",
    }
}

/// 内建函数的 hover：签名 + 一句话。
///
/// `print` / `write` 的签名取补全表的同一份（`completion::BUILTIN_FNS`）；
/// `assert` 是一元运算符形态、`log` 是 stdlib 的自由函数入口，签名在文档里。
fn builtin_fn_hover(word: &str) -> Option<String> {
    if let Some((_, signature, _)) = crate::completion::BUILTIN_FNS
        .iter()
        .find(|(name, _, _)| *name == word)
    {
        return Some(format!("```henosis\n{signature}\n```\n\n{}", builtin_fn_doc(word)));
    }
    match word {
        "assert" => Some(
            "```henosis\nassert condition\n```\n\n一元运算符形态的断言：条件为真时原样返回该值，否则抛运行时错误「断言失败」。"
                .to_string(),
        ),
        "log" => Some(
            "```henosis\nlog(message: String, level: Log.level = .info, fields: Map<String, Json> = {}) -> None\n```\n\n写一条带级别与结构化字段的诊断日志（级别缺省 `.info`，字段缺省空表），输出到标准错误；程序里自己声明了 `log(...)` 时让位给用户的函数。"
                .to_string(),
        ),
        _ => None,
    }
}

/// 关键字的一句话说明。
///
/// 清单来自 `parser::keyword_list()`（`describe --json` 的同源清单），本函数只补文案：
/// 表里没有的词条由调用方兜底成「关键字 `X`」，不会静默返回 null。
fn keyword_doc(word: &str) -> Option<&'static str> {
    Some(match word {
        "let" => "只读绑定：绑定之后不能再指向别的值（改内容仍合法，见 0022）。",
        "var" => "可变绑定：绑定之后可以重新赋值。",
        "const" => "只读绑定（与 `let` 同为浅不可变）：不能重新绑定，元素内容仍可修改。",
        "fn" => "函数声明：`fn 名字(参数: 类型) -> 返回类型 { 体 }`，单表达式体可写 `=>`。",
        "record" => "记录声明：一组具名字段的数据形状，按值传递。",
        "class" => "类声明：可带内联构造参数、实现接口，成员方法写进体内。",
        "interface" => "接口声明：一组方法签名（可带默认实现），由 `class` 通过 `implements` 实现。",
        "extend" => "给已有类型（含 `record`）追加方法：`extend 类型 { fn ... }`。",
        "if" => "条件语句：`if 条件 then 表达式` 或 `if 条件 { 块 } else { 块 }`。",
        "for" => "循环语句：`for x in 区间 { 块 }`，区间用 `..`（左闭右开）或 `...`（左闭右闭）。",
        "while" => "循环语句：条件为真时重复执行体；条件每轮重新求值。",
        "switch" => "分支语句：按 union 变体 / 结果 / 字面量匹配，分支用 `=>` 引出。",
        "when" => "语句级守卫（0028）：`stmt when cond` ≡ `if cond then stmt`；只能用在语句上，守卫范围是整个左侧表达式。",
        "then" => "语句序列器与表达式序列器（0028）：语句层把多条语句串成隐式块；表达式层 `a then b` 先求 a 并留住它、执行 b、**值取左侧 a**（与 Kotlin 的 `also` 同义）。",
        "break" => "跳出当前循环；也可写 `break when 条件` 作守卫。",
        "continue" => "跳过本轮剩余部分，进入下一轮循环。",
        "return" => "从当前函数返回；裸 `return` 返回 `None`。",
        "filled" => "定长列表的初值填充（0028）：`[ ... n ] filled with v`；在段修饰符里只填 `started` 与 `ended` 之间的区段（0038）。",
        "started" => "定长列表的前段修饰符（0038）：`started with [a, b]` 从索引 0 放起。",
        "ended" => "定长列表的后段修饰符（0038）：`ended with [a, b]` 从末位向前放起。",
        _ => return None,
    })
}

/// 多词固定搭配表：词序列 → 语义说明。
///
/// 与 `keyword_doc`（单词文案表）**分开登记**：固定搭配一旦被拆成两个独立单词，语义就不成立
/// （`filled with` 不是「filled」+「with」，`by ref` 也不是「by」+「ref」），所以 hover
/// 先按同一行的 token 序列整体匹配这张表，命中就返回**一条**说明、范围覆盖整条搭配。
///
/// 序列里的 `None` 是**通配槽**：吃掉 1–3 个 token（`for … with n + 1 parts` 的计数是表达式）。
/// 通配槽里的词不参与触发 —— 光标落在那个标识符上仍按普通符号给 hover。
const MULTIWORD_HOVER: &[(&[Option<&str>], &str)] = &[
    (
        &[Some("filled"), Some("with")],
        "定长列表的初值填充（0028）：`[ ... n ] filled with v` 生成 n 个 v。v 是引用类型时所有槽共享同一个对象——需要各自独立的副本就写 `filled with <值>.clone()`。",
    ),
    (
        &[Some("started"), Some("with")],
        "定长列表的前段（0038）：`[ ... n ] started with [a, b]` 把元素从**索引 0** 依次放入，其余位置填零值（或 `filled with` 的值）。段总长超过 N 是**运行期**错误。",
    ),
    (
        &[Some("ended"), Some("with")],
        "定长列表的后段（0038）：`[ ... n ] ended with [a, b]` 把元素从**末位向前**依次放入（保持列表顺序），其余位置填零值（或 `filled with` 的值）。段总长超过 N 是**运行期**错误。",
    ),
    (
        &[Some("by"), Some("ref")],
        "按引用传参（0004）：`swap(a, b) by ref` 把实参的地址传进去，函数内的写入直接落到原变量；要求实参可寻址（变量 / 下标 / 字段）且绑定可变。",
    ),
    (
        &[Some("by"), Some("value")],
        "按值传参（0004）：`swap(a, b) by value` 是纯函数形态，返回交换后的值对，原变量不变。",
    ),
    (
        &[Some("on"), Some("fail")],
        "补偿子句（0004）：`transaction { … } on fail (e) => { … }`，事务块里任一步失败时执行收尾块，`e` 是那次失败；与 `Result` 正交，可与 `Result` 叠加使用。",
    ),
    (
        &[Some("expect"), Some("error")],
        "错误断言（stdlib/test）：`expect error { … }` 要求块内必须抛出错误，没抛就算这次测试失败。",
    ),
    (
        &[Some("is"), Some("not")],
        "可空判定运算符（两个词）：`x is not null` 当且仅当 x 非空时为真。判空只能用 `is` / `is not`；对可空值用 `==` / `!=` 一律编译报错，取值走 `??` 或 `?.`。",
    ),
    (
        &[Some("with"), None, Some("parts")],
        "分区循环（0004 / demos/02、0031 D7）：`for i, x in E with N parts` 把 E 连续切成 N 段。`i` 是**段号**（`0..N-1`），`x` 是当前元素，每个元素恰被一个段处理一次；除不尽时余数归靠前的段，N 大于元素数时后面的段为空。**P1 仍顺序执行**——并行只是执行器策略（`--jobs`），要到 P2 才真并行；当前版本 `--jobs` 只接受 1，`--jobs>1` 在解释器与两个后端都是明确报错（指向 0031，不静默按 1 跑）。体内禁用 `break` / `return` / `?` 传播 / 嵌套分区（都是编译期错误），`continue` 合法。跨段共享写只能用 `Cell` 或**按段号索引**的容器（`sum[i] = …`）；改外层 `var` 或按别的下标写会被 lint 拒绝。",
    ),
    (
        // 0031 D6：分区循环头的总预算是 `parts` 之后的上下文搭配。
        // 排在 `with … parts` 之后：光标落在 with / parts 上仍先命中上一条说明，
        // 只有 `timeout` 这个实词槽会落到这一条。
        &[Some("parts"), Some("timeout")],
        "分区循环的总时间预算（0031 D6）：`for i, x in E with N parts timeout: Duration.…` 给**整个循环**一个总预算，与 0030 D7 的 fetch 超时同口径，不按阶段拆分。超时即取消，是**运行时致命错误**（与「执行步数超限」同类，不是 Result；`line` 报 0）。`timeout` 是**上下文词而非关键字**：只在 `parts` 之后、紧跟 `:` 时成立，`Request.timeout` 这类字段名不受影响。当前只有解释器实现；C / LLVM 后端遇到带 `timeout:` 的分区循环会明确编译报错（0031:350 的分级：解释器 ✅ / C ❌ / LLVM ❌）。",
    ),
];

/// 多词固定搭配的 hover：命中返回（起点字节, 终点字节, markdown）。
///
/// 只看**同一行**的 token 序列——`filled` 换行之后再写 `with` 不是初值填充。
/// 光标必须落在搭配里的**实词**上；通配槽里的标识符不抢 hover（`with n parts` 的 `n` 照常按变量给）。
fn multiword_hover(text: &str, byte: usize) -> Option<(usize, usize, String)> {
    use crate::lexer::{lex, TokenKind};
    let byte = byte.min(text.len());
    let (word_start, word_end, _) = word_at(text, byte)?;
    let line_start = text[..byte].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line_end = text[byte..].find('\n').map(|i| byte + i).unwrap_or(text.len());
    let tokens: Vec<(usize, usize, TokenKind)> = lex(text)
        .ok()?
        .into_iter()
        .filter(|token| {
            token.start >= line_start
                && token.end <= line_end
                && !matches!(
                    token.kind,
                    TokenKind::Whitespace | TokenKind::Newline | TokenKind::Comment | TokenKind::Eof
                )
        })
        .map(|token| (token.start, token.end, token.kind))
        .collect();
    // 光标所在的词必须是行内一个**标识符** token：字符串 / 注释里的词不算搭配。
    let focus = tokens.iter().position(|(start, end, kind)| {
        *start == word_start && *end == word_end && *kind == TokenKind::Ident
    })?;
    for (pattern, doc) in MULTIWORD_HOVER {
        for from in 0..tokens.len() {
            let mut spans: Vec<(usize, usize)> = Vec::new();
            if match_phrase(text, &tokens, from, pattern, &mut spans).is_none() {
                continue;
            }
            let hit = spans.iter().enumerate().any(|(slot, (start, stop))| {
                pattern[slot].is_some() && (*start..*stop).contains(&focus)
            });
            if !hit {
                continue;
            }
            let (start, stop) = (tokens[from].0, tokens[spans.last()?.1 - 1].1);
            let phrase = &text[start..stop];
            return Some((start, stop, format!("**固定搭配** `{phrase}`\n\n{doc}")));
        }
    }
    None
}

/// 从 token 下标 `from` 起按 `pattern` 逐槽匹配，成功返回结束下标（不含下一个）。
///
/// 每个槽吃掉的 token 区间按槽位顺序压进 `spans`，调用方据此判断光标落在实词槽还是通配槽。
fn match_phrase(
    text: &str,
    tokens: &[(usize, usize, crate::lexer::TokenKind)],
    from: usize,
    pattern: &[Option<&str>],
    spans: &mut Vec<(usize, usize)>,
) -> Option<usize> {
    use crate::lexer::TokenKind;
    let Some((slot, rest)) = pattern.split_first() else {
        return Some(from);
    };
    match slot {
        Some(word) => {
            let (start, end, kind) = *tokens.get(from)?;
            if kind != TokenKind::Ident || &text[start..end] != *word {
                return None;
            }
            spans.push((from, from + 1));
            if let Some(found) = match_phrase(text, tokens, from + 1, rest, spans) {
                return Some(found);
            }
            spans.pop();
            None
        }
        // 通配槽：吃掉 1–3 个 token（分区数是个表达式，可能不止一个 token）。
        None => {
            for take in 1..=3usize {
                if from + take > tokens.len() {
                    break;
                }
                spans.push((from, from + take));
                if let Some(found) = match_phrase(text, tokens, from + take, rest, spans) {
                    return Some(found);
                }
                spans.pop();
            }
            None
        }
    }
}

/// 日志级别的选项集成员（`.trace` / `.debug` / `.info` / `.warn` / `.error`）。
///
/// 只在点号之后成立（`.error`），裸名字 `error` 不是关键字；顺序取自 `log::LEVELS`。
fn log_level_hover(word: &str, prev: Option<char>) -> Option<String> {
    if prev != Some('.') {
        return None;
    }
    let levels = crate::log::LEVELS;
    let index = levels.iter().position(|level| *level == word)?;
    let chain = levels.join(" < ");
    let rank = index + 1;
    let total = levels.len();
    Some(format!(
        "**日志级别** `.{word}`\n\n严重度第 {rank}/{total} 档。级别顺序（严重度递增）：`{chain}`；默认阈值 `info`，低于阈值的记录在格式化之前就被丢弃。"
    ))
}

/// 内置词法的 hover：关键字 / 内建类型 / 内建函数 / 日志级别选项集成员。
///
/// 只覆盖**词法层**就能确定的说明（不查符号表、不做类型推导）：`find_symbol` 已经在
/// 声明里找过一遍，这里是它返回 None 之后的回落。名单一律来自既有事实源——
/// `parser::keyword_list()`、`describe_json()` 的 `builtin_types` / `type_aliases`、
/// 生成的 stdlib 成员表、`log::LEVELS`——本函数只补文案，不造第二份清单。
fn described_keywords() -> Vec<String> {
    let mut words: Vec<String> = crate::parser::keyword_list()
        .into_iter()
        .map(|word| word.to_string())
        .collect();
    // `return` / `assert` 是一元运算符形态的关键字：它们不在 keyword_list()，
    // 而在 describe --json 的 unary_operators 里（同一份描述的同源字段）。
    if let Some(described) = json::parse(&crate::parser::describe_json()) {
        for item in described.get("unary_operators").map(|v| v.as_arr()).unwrap_or(&[]) {
            if let Some(word) = item.as_str() {
                if !words.iter().any(|existing| existing == word) {
                    words.push(word.to_string());
                }
            }
        }
    }
    words
}

fn builtin_hover(word: &str, prev: Option<char>) -> Option<String> {
    if let Some(markdown) = log_level_hover(word, prev) {
        return Some(markdown);
    }
    // 顺序：有关键字文案 ⇒ 关键字；否则 (assert 这类) 内建函数签名；再否则类型。
    // 关键字表里没有文案的词条最后兜底成「关键字 X」，不静默 null。
    if let Some(doc) = keyword_doc(word) {
        return Some(format!("**关键字** `{word}`\n\n{doc}"));
    }
    if let Some(markdown) = builtin_fn_hover(word) {
        return Some(markdown);
    }
    if let Some(markdown) = builtin_type_hover(word) {
        return Some(markdown);
    }
    if described_keywords().iter().any(|keyword| keyword == word) {
        return Some(format!("**关键字** `{word}`\n\n语言关键字（暂无逐条说明）。"));
    }
    None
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
///
/// 返回 `(目标 uri, 名字起点, 名字终点)`，两端都是 **UTF-16** 行列：
/// 调用方直接拿去拼 `range_json`，不要再按 `word.chars().count()` 自己加列宽
/// （名字里只要有一个 BMP 外字符就会错位）。
fn find_imported_symbol(
    uri: &str,
    text: &str,
    word: &str,
) -> Option<(String, (usize, usize), (usize, usize))> {
    let path = uri_to_path(uri)?;
    let parsed = parse(text);
    // 清单 / 包图有错时不进入跨文件查找，也不退回旧 lib 根（否则会把清单错误
    // 掩盖成另一个结果）；definition 正常返回 null。
    let resolver = match crate::modules::Resolver::try_for_file(&path) {
        Ok(resolver) => resolver,
        Err(_) => return None,
    };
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
            // 与 find_symbol 同一份取名字实现，不再手抄关键字清单。
            let byte = crate::symbols::decl_name_byte(&source, &other.tokens, node.start, word);
            let end = byte + word.len();
            let (line, character) = offset_position(&source, byte);
            let (end_line, end_character) = offset_position(&source, end);
            let normalized = std::fs::canonicalize(&found).unwrap_or(found);
            return Some((
                path_to_uri(&normalized),
                (line, character),
                (end_line, end_character),
            ));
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
        // 声明的完整跨度：从首 token 到末 token 的结束位置。
        let end = node
            .end
            .checked_sub(1)
            .and_then(|i| parsed.tokens.get(i))
            .map(|t| t.end)
            .unwrap_or(start);
        // 名字本身的范围：LSP 要求 selectionRange 是 range 的子区间。
        //
        // 边界声明（ADR 0043 D1）的 Fn.start 指向 extern / export 修饰符，按
        // 「首 token + 名字长度」算会把 ext 三个字母当成名字（大纲里选中错误的列）。
        // 声明名的唯一取法是 symbols::decl_name_span（3 token 前视覆盖 extern fn 名字）；
        // 普通声明保持原有口径不变。
        let ffi = crate::parser::ffi_modifier(node);
        let (name_start, name_end) = match ffi {
            Some(_) => crate::symbols::decl_name_span(text, &parsed.tokens, node.start, &name),
            None => {
                let end = (start + name.len()).min(text.len()).max(start);
                (start, end)
            }
        };
        let (start_line, start_char) = offset_position(text, start);
        let (end_line, end_char) = offset_position(text, end.max(start));
        let (sel_start_line, sel_start_char) = offset_position(text, name_start.min(text.len()));
        let (sel_end_line, sel_end_char) = offset_position(text, name_end);
        let range = Json::Obj(vec![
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
        ]);
        let selection_range = Json::Obj(vec![
            (
                "start".into(),
                Json::Obj(vec![
                    ("line".into(), Json::Num(sel_start_line as f64)),
                    ("character".into(), Json::Num(sel_start_char as f64)),
                ]),
            ),
            (
                "end".into(),
                Json::Obj(vec![
                    ("line".into(), Json::Num(sel_end_line as f64)),
                    ("character".into(), Json::Num(sel_end_char as f64)),
                ]),
            ),
        ]);
        let mut fields = vec![
            ("name".into(), Json::Str(name)),
            ("kind".into(), Json::Num(kind)),
            ("range".into(), range),
            // 缺了 selectionRange，vscode-languageclient 会把它当成 SymbolInformation
            // （那条路径要求 location），进而抛 Cannot read properties of undefined，
            // 大纲与 Ctrl+Shift+O 直接失效。
            ("selectionRange".into(), selection_range),
        ];
        // 边界声明（ADR 0043 D1）在大纲里与普通 fn 同图标（Function），用 detail 区分方向：
        // 只看名字分不出「宿主提供」和「导出给宿主」。
        if let Some(modifier) = ffi {
            fields.push(("detail".into(), Json::Str(modifier.as_str().to_string())));
        }
        out.push(Json::Obj(fields));
    }
    out
}

fn type_alias_name(node: &Node) -> Option<String> {
    node.children
        .iter()
        .find(|c| c.kind == NodeKind::UnionType)
        .and_then(|c| c.text.clone())
}

/// 字节偏移 →（行号, 行内字节列）。补全逻辑要的是字节列，不是 UTF-16 列。
fn line_and_byte_column(text: &str, byte: usize) -> (usize, usize) {
    let byte = byte.min(text.len());
    let upto = &text[..byte];
    let line = upto.matches('\n').count();
    let line_start = upto.rfind('\n').map(|i| i + 1).unwrap_or(0);
    (line, byte - line_start)
}

/// 把补全候选序列化成 LSP CompletionItem（排序走 sortText）。
fn completion_items(text: &str, line: u32, column: u32) -> Vec<Json> {
    crate::completion::complete(text, line, column)
        .into_iter()
        .map(|item| {
            let mut fields = vec![
                ("label".into(), Json::Str(item.label)),
                ("kind".into(), Json::Num(item.kind as f64)),
                ("detail".into(), Json::Str(item.detail)),
                ("insertText".into(), Json::Str(item.insert_text)),
                // 1 = PlainText，2 = Snippet：VS Code 据此启用 Tab 跳转参数占位。
                (
                    "insertTextFormat".into(),
                    Json::Num(item.insert_text_format as f64),
                ),
                ("sortText".into(), Json::Str(item.sort_key)),
            ];
            if let Some(filter) = item.filter_text {
                fields.push(("filterText".into(), Json::Str(filter)));
            }
            Json::Obj(fields)
        })
        .collect()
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
    fn completion_is_context_aware() {
        let text = "record Todo {\n    id: Integer\n    title: String\n}\nfn f(todo: Todo) {\n    todo.\n}\n";
        let items = completion_items(text, 5, 9);
        let labels: Vec<String> = items
            .iter()
            .filter_map(|i| i.get("label").and_then(|l| l.as_str()).map(|l| l.to_string()))
            .collect();
        assert_eq!(labels, vec!["id".to_string(), "title".to_string()], "{items:?}");
    }

    #[test]
    fn completion_item_carries_lsp_fields() {
        let text = "fn helper(a: Integer) {\n    hel\n}\n";
        let items = completion_items(text, 1, 7);
        assert_eq!(items.len(), 1, "{items:?}");
        let item = &items[0];
        assert_eq!(
            item.get("label").and_then(|v| v.as_str()),
            Some("helper(a: Integer)")
        );
        // snippet：参数占位 + insertTextFormat=2 + filterText 纯名字，缺一不可。
        assert_eq!(
            item.get("insertText").and_then(|v| v.as_str()),
            Some("helper(${1:a})")
        );
        assert_eq!(
            item.get("insertTextFormat").and_then(|v| v.as_num()),
            Some(2.0)
        );
        assert_eq!(
            item.get("filterText").and_then(|v| v.as_str()),
            Some("helper")
        );
        assert!(item
            .get("sortText")
            .and_then(|v| v.as_str())
            .is_some_and(|key| key.starts_with("10")));
        assert_eq!(item.get("kind").and_then(|v| v.as_num()), Some(3.0));
    }

    /// 内建函数必须作为可调用 snippet 序列化（print(${1:value})）。
    #[test]
    fn completion_builtin_is_serialized_as_a_call_snippet() {
        let items = completion_items("pri", 0, 3);
        assert_eq!(items.len(), 1, "{items:?}");
        let item = &items[0];
        assert_eq!(item.get("label").and_then(|v| v.as_str()), Some("print"));
        assert_eq!(
            item.get("insertText").and_then(|v| v.as_str()),
            Some("print(${1:value})")
        );
        assert_eq!(
            item.get("insertTextFormat").and_then(|v| v.as_num()),
            Some(2.0)
        );
    }

    /// 上下文语法（[ ... n ] filled with）的 snippet 字段要走完整条 LSP 序列化。
    #[test]
    fn completion_context_syntax_is_serialized_as_a_snippet() {
        let text = "fn f(n: Integer) {\n    let arr = [ ... n ] fi\n}\n";
        let items = completion_items(text, 1, 26);
        assert_eq!(items.len(), 1, "{items:?}");
        let item = &items[0];
        assert_eq!(
            item.get("label").and_then(|v| v.as_str()),
            Some("filled with expression")
        );
        assert_eq!(
            item.get("insertText").and_then(|v| v.as_str()),
            Some("filled with ${1:expression}")
        );
        assert_eq!(
            item.get("insertTextFormat").and_then(|v| v.as_num()),
            Some(2.0)
        );
        assert!(item
            .get("sortText")
            .and_then(|v| v.as_str())
            .is_some_and(|key| key.starts_with("05")));
    }

    #[test]
    fn completion_items_include_every_overload() {
        let text = "fn greet(name: String) {\n}\nfn greet(age: Integer) {\n}\nfn f() {\n    gre\n}\n";
        let items = completion_items(text, 5, 7);
        assert_eq!(items.len(), 2, "{items:?}");
        let labels: Vec<&str> = items
            .iter()
            .filter_map(|item| item.get("label").and_then(|v| v.as_str()))
            .collect();
        assert_eq!(
            labels,
            vec!["greet(name: String)", "greet(age: Integer)"],
            "{items:?}"
        );
        let inserts: Vec<&str> = items
            .iter()
            .filter_map(|item| item.get("insertText").and_then(|v| v.as_str()))
            .collect();
        assert_eq!(
            inserts,
            vec!["greet(${1:name})", "greet(${1:age})"],
            "{items:?}"
        );
        assert!(items.iter().all(|item| {
            item.get("insertTextFormat").and_then(|v| v.as_num()) == Some(2.0)
                && item.get("filterText").and_then(|v| v.as_str()) == Some("greet")
        }));
    }

    /// 元组解构声明的每个名字都要进补全候选（见 0004「元组」）。
    #[test]
    fn completion_lists_destructured_bindings() {
        let text = "var (alpha, beta) = (1, 2)\nprint(al)\n";
        let items = completion_items(text, 1, 8);
        let labels: Vec<String> = items
            .iter()
            .filter_map(|i| i.get("label").and_then(|l| l.as_str()).map(|l| l.to_string()))
            .collect();
        assert_eq!(labels, vec!["alpha".to_string()], "{items:?}");

        // 嵌套解构的每一层名字都能补全
        let text = "var (a, (bb, cc)) = (1, (2, 3))\nprint(c)\n";
        let items = completion_items(text, 1, 7);
        let labels: Vec<String> = items
            .iter()
            .filter_map(|i| i.get("label").and_then(|l| l.as_str()).map(|l| l.to_string()))
            .collect();
        assert_eq!(labels, vec!["cc".to_string()], "{items:?}");
    }

    /// 解构声明的名字要能被 hover 找到，并且认得出可变性。
    #[test]
    fn hover_finds_destructured_bindings() {
        let text = "var (alpha, beta) = (1, 2)\nprint(alpha)\n";
        let mut state = ServerState::default();
        state
            .docs
            .insert("file:///t.henosis".to_string(), text.to_string());
        let at = text.rfind("alpha").unwrap() + 1;
        let params = json::parse(&format!(
            r#"{{"textDocument":{{"uri":"file:///t.henosis"}},"position":{{"line":1,"character":{}}}}}"#,
            at - text.find('\n').unwrap() - 1
        ))
        .unwrap();
        let out = handle("textDocument/hover", &params, &mut state, Some(&Json::Num(1.0)));
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(out[0].contains("binding alpha"), "{}", out[0]);
        // go-to-definition 指到**声明处**的 alpha（第 0 行），不是 beta
        let parsed = parse(text);
        let table = collect(&parsed.root);
        let hit = find_symbol(&parsed, &table, text, "alpha", at).unwrap();
        assert_eq!(&text[hit.decl..hit.decl + 5], "alpha");
    }

    /// check 诊断的列单位必须是 **UTF-16 码元**（LSP 规范），且区间要覆盖出错的表达式。
    /// 这里在同一行里放一个 emoji：按 char 数算会少 1 列，被这条测试抓住。
    #[test]
    fn diagnostics_use_utf16_columns_and_real_ranges() {
        let text = "fn g(x: Integer) -> Integer { x }\nprint(\"😀\", g(\"oops\"))\n";
        let items = diagnostics_for(text);
        let found = items
            .iter()
            .find(|d| d.get("code").and_then(|c| c.as_str()) == Some("E-ARG-TYPE"))
            .unwrap_or_else(|| panic!("没有 E-ARG-TYPE：{items:?}"));
        let range = found.get("range").expect("缺 range");
        let position = |key: &str| {
            let p = range.get(key).unwrap();
            (
                p.get("line").and_then(|v| v.as_num()).unwrap() as usize,
                p.get("character").and_then(|v| v.as_num()).unwrap() as usize,
            )
        };
        // `print("😀", g("oops"))`：`"oops"` 的 UTF-16 起点是 14，按 char 数是 13。
        // 断言 14 而不是 13，就是为了让「按 char 算」的实现红。
        assert_eq!(position("start"), (1, 14), "{items:?}");
        assert_eq!(position("end"), (1, 20), "{items:?}");
    }
    #[test]
    fn diagnostics_are_reported_for_open_document() {
        let mut state = ServerState::default();
        let params = json::parse(r#"{"textDocument":{"uri":"file:///a.henosis","text":"fn f() -> Integer => 1\nfn f() -> Integer => 2\n"}}"#).unwrap();
        state.docs.insert("file:///a.henosis".to_string(), "fn f() -> Integer => 1\nfn f() -> Integer => 2\n".to_string());
        let out = handle("textDocument/didOpen", &params, &mut state, None);
        assert_eq!(out.len(), 1);
        assert!(out[0].contains("duplicate-definition"), "{}", out[0]);
    }

    /// 元组类型标注不再被 parser 当成语法错误：合法标注 0 诊断；元素 / 元数不符
    /// 由 check 报（E-ANNOTATION），范围落在初值上。
    #[test]
    fn tuple_type_annotation_diagnostics_come_from_check() {
        assert!(diagnostics_for("let t: (Integer, Text) = (1, \"a\")\nprint(t)\n").is_empty());
        let items = diagnostics_for("let t: (Integer, Text) = (1, 2)\nprint(t)\n");
        assert!(
            items
                .iter()
                .any(|d| d.get("code").and_then(|c| c.as_str()) == Some("E-ANNOTATION")),
            "{items:?}"
        );
    }

    /// 格式化开关必须与 CLI 的 `--stdin` / `--stdin --reindent` 逐字对应：
    /// 默认不重排版；开了以后结果等于 normalize_spacing(reindent(src))。
    #[test]
    fn formatting_reindent_option_selects_pipeline() {
        let src = "fn   add( a:Integer,b:Integer ) {\nlet m = -a\nprint(m)\n}\n";
        let plain = formatting_text(src, false);
        let deep = formatting_text(src, true);
        assert_ne!(plain, deep, "重排版开关没有产生差异");
        assert_eq!(plain, format_source(src));
        assert_eq!(deep, format_source(&normalize_spacing(&reindent(src))));
        // 一元符号回归：重排版后仍应是 `= -a`，不能变成 `=- a`。
        assert!(deep.contains("= -a"), "{deep}");
        assert!(!deep.contains("=- a"), "{deep}");

        let on = json::parse(r#"{"initializationOptions":{"format":{"reindent":true}}}"#).unwrap();
        let off = json::parse(r#"{"initializationOptions":{"format":{"reindent":false}}}"#).unwrap();
        let absent = json::parse("{}").unwrap();
        assert!(reindent_option(&on));
        assert!(!reindent_option(&off));
        assert!(!reindent_option(&absent));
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

    /// 出（offset_position）与入（position_to_byte）必须同单位：UTF-16 码元。
    ///
    /// 只要两侧有一侧按 chars() 数，含 BMP 外字符（emoji）、中文或组合字符的行
    /// 就会往返不回来——而 rename 正是靠这一对函数生成编辑区间的。
    #[test]
    fn position_round_trip_stays_in_utf16_on_emoji_and_cjk() {
        let text = "let a = 1\nprint(\"😀\", area())\nlet 名字 = \"中文\"\nlet e = e\u{301}\n";
        for (byte, ch) in text.char_indices() {
            let (line, character) = offset_position(text, byte);
            let position = Json::Obj(vec![
                ("line".into(), Json::Num(line as f64)),
                ("character".into(), Json::Num(character as f64)),
            ]);
            assert_eq!(
                position_to_byte(text, &position),
                byte,
                "byte {byte}（{ch:?}）往返失败：({line}, {character})"
            );
        }
        // 文末也要能往返
        let (line, character) = offset_position(text, text.len());
        let position = Json::Obj(vec![
            ("line".into(), Json::Num(line as f64)),
            ("character".into(), Json::Num(character as f64)),
        ]);
        assert_eq!(position_to_byte(text, &position), text.len());
    }

    /// 不在字符边界上的字节不能 panic：向下取整到前一个边界。
    #[test]
    fn offset_position_tolerates_a_mid_character_byte() {
        let text = "print(\"😀\")";
        let emoji = text.find('😀').unwrap();
        let (line, character) = offset_position(text, emoji + 1);
        assert_eq!((line, character), (0, emoji));
        assert_eq!(offset_position(text, text.len() + 99), (0, 11));
    }

    /// hover 的 range 起点必须是 UTF-16 列：emoji 占 2 个码元，area 从 12 开始。
    #[test]
    fn hover_range_after_emoji_is_in_utf16_units() {
        let text = "fn area() -> Integer => 1\nprint(\"😀\", area())\n";
        let mut state = ServerState::default();
        state.docs.insert("file:///t.henosis".to_string(), text.to_string());
        let params = json::parse(
            r#"{"textDocument":{"uri":"file:///t.henosis"},"position":{"line":1,"character":14}}"#,
        )
        .unwrap();
        let out = handle("textDocument/hover", &params, &mut state, Some(&Json::Num(1.0)));
        assert_eq!(out.len(), 1, "{out:?}");
        let response = json::parse(&out[0]).expect("hover 响应要是合法 JSON");
        let range = response
            .get("result")
            .and_then(|r| r.get("range"))
            .expect("hover 必须带 range");
        let start = range.get("start").unwrap();
        assert_eq!(start.get("line").and_then(|v| v.as_usize()), Some(1));
        assert_eq!(
            start.get("character").and_then(|v| v.as_usize()),
            Some(12),
            "{}",
            out[0]
        );
        let end = range.get("end").unwrap();
        assert_eq!(end.get("character").and_then(|v| v.as_usize()), Some(16));
    }

    /// go-to-definition 的 range 终点同样按 UTF-16 算（不是 start + chars().count()）。
    #[test]
    fn definition_range_end_is_in_utf16_units() {
        let text = "fn area() -> Integer => 1\nprint(\"😀\", area())\n";
        let mut state = ServerState::default();
        state.docs.insert("file:///t.henosis".to_string(), text.to_string());
        let params = json::parse(
            r#"{"textDocument":{"uri":"file:///t.henosis"},"position":{"line":1,"character":14}}"#,
        )
        .unwrap();
        let out = handle("textDocument/definition", &params, &mut state, Some(&Json::Num(1.0)));
        let response = json::parse(&out[0]).expect("definition 响应要是合法 JSON");
        let range = response
            .get("result")
            .and_then(|r| r.get("range"))
            .expect("definition 必须带 range");
        let start = range.get("start").unwrap();
        assert_eq!(start.get("line").and_then(|v| v.as_usize()), Some(0));
        assert_eq!(start.get("character").and_then(|v| v.as_usize()), Some(3));
        let end = range.get("end").unwrap();
        assert_eq!(end.get("character").and_then(|v| v.as_usize()), Some(7));
    }

    #[test]
    fn find_symbol_points_at_the_name() {
        let text = "fn area() -> Integer => 1\nprint(area())\n";
        let parsed = parse(text);
        let table = collect(&parsed.root);
        let hit = find_symbol(&parsed, &table, text, "area", text.len() - 3).unwrap();
        assert_eq!(hit.symbol.kind, "fn");
        assert_eq!(&text[hit.decl..hit.decl + 4], "area");
    }

    /// 函数 hover 给完整签名：参数名 + 类型 + 返回类型（不是 `fn area: Integer`）。
    #[test]
    fn fn_hover_shows_full_signature() {
        let text = "fn add(a: Integer, b: Integer) -> Integer {\n    return a + b\n}\n";
        let parsed = parse(text);
        let table = collect(&parsed.root);
        let hit = find_symbol(&parsed, &table, text, "add", text.len() - 5).unwrap();
        let markdown = symbol_hover_markdown(&hit, "add");
        assert!(markdown.contains("fn add(a: Integer, b: Integer) -> Integer"), "{markdown}");
        assert!(!markdown.contains("重载"), "{markdown}");
    }

    /// 泛型类型不能丢参数：`xs: List<Integer>` 不是 `xs: List`。
    #[test]
    fn binding_hover_keeps_generic_arguments() {
        let text = "let xs: List<Integer> = [1, 2]\n";
        let parsed = parse(text);
        let table = collect(&parsed.root);
        let hit = find_symbol(&parsed, &table, text, "xs", 0).unwrap();
        let markdown = symbol_hover_markdown(&hit, "xs");
        assert!(markdown.contains("binding xs: List<Integer>"), "{markdown}");
    }

    /// 嵌套 / 多参数 / 可空都要渲染出来。
    #[test]
    fn type_display_renders_generics_and_nullable() {
        let render = |src: &str| crate::symbols::type_display_of(&parse(src).root.children[0]).unwrap();
        assert_eq!(render("let a: Map<Text, Integer> = {}\n"), "Map<Text, Integer>");
        assert_eq!(render("let a: Text? = null\n"), "Text?");
        assert_eq!(render("let a: List<List<Integer>> = []\n"), "List<List<Integer>>");
        // 老接口保持「只有外层名」：既有调用方（check / completion / overload）不受影响。
        assert_eq!(
            crate::symbols::type_name_of(&parse("let a: List<Integer> = []\n").root.children[0]),
            Some("List".to_string())
        );
    }

    /// record 的 hover 列字段表：名字 + 类型，一个字段一行。
    #[test]
    fn record_hover_lists_fields() {
        let text = "record P {\n    x: Integer\n    y: Text?\n}\n";
        let parsed = parse(text);
        let table = collect(&parsed.root);
        let hit = find_symbol(&parsed, &table, text, "P", 0).unwrap();
        let markdown = symbol_hover_markdown(&hit, "P");
        assert!(markdown.contains("record P {"), "{markdown}");
        assert!(markdown.contains("x: Integer"), "{markdown}");
        assert!(markdown.contains("y: Text?"), "{markdown}");
    }

    /// 折叠调用点：`getName()` 的 hover 必须落到声明 `GetName`（0004 首字母折叠）。
    #[test]
    fn folded_call_hover_finds_the_declaration() {
        let text = "fn GetName() -> Text => \"x\"\nprint(getName())\n";
        let parsed = parse(text);
        let table = collect(&parsed.root);
        let hit = find_symbol(&parsed, &table, text, "getName", text.len() - 3).unwrap();
        assert_eq!(hit.symbol.name, "GetName");
        let markdown = symbol_hover_markdown(&hit, "getName");
        assert!(markdown.contains("fn getName() -> Text"), "{markdown}");
    }

    /// 不同作用域的同名方法（interface I 与 class C 里的 `run`）不是重载，不许互相计数。
    #[test]
    fn same_name_in_other_scope_is_not_an_overload() {
        let text = "interface I {\n    fn run() -> Integer\n}\nclass C implements I {\n    fn run() -> Integer { return 1 }\n}\n";
        let parsed = parse(text);
        let table = collect(&parsed.root);
        let at = text.rfind("fn run").unwrap() + 3;
        let hit = find_symbol(&parsed, &table, text, "run", at).unwrap();
        let markdown = symbol_hover_markdown(&hit, "run");
        assert!(markdown.contains("fn run() -> Integer"), "{markdown}");
        assert!(!markdown.contains("重载"), "{markdown}");
    }

    /// 重载：只显示当前这条签名，末尾注明另有 N 个。
    #[test]
    fn overload_hover_notes_the_other_declarations() {
        let text = "fn f(a: Integer) -> Integer => a\nfn f(b: Text) -> Text => b\n";
        let parsed = parse(text);
        let table = collect(&parsed.root);
        // 光标在第二行定义的函数名上，应取第二条声明。
        let at = text.rfind("fn f").unwrap() + 3;
        let hit = find_symbol(&parsed, &table, text, "f", at).unwrap();
        let markdown = symbol_hover_markdown(&hit, "f");
        assert!(markdown.contains("fn f("), "{markdown}");
        assert!(markdown.contains("另有 1 个重载"), "{markdown}");
    }

    /// 声明关键字要有说明，`var` 注明可变、`const` 注明只读。
    #[test]
    fn builtin_hover_covers_binding_keywords() {
        for word in ["let", "var", "const", "fn", "record", "class", "interface", "extend"] {
            let hover = builtin_hover(word, None).unwrap_or_else(|| panic!("{word} 没有 hover"));
            assert!(hover.contains("关键字"), "{word}: {hover}");
            assert!(hover.contains(word), "{word}: {hover}");
        }
        assert!(builtin_hover("var", None).unwrap().contains("可变"));
        assert!(builtin_hover("const", None).unwrap().contains("只读"));
    }

    /// 控制关键字：`when` 与 `then` 必须提到 0028。
    #[test]
    fn builtin_hover_covers_control_keywords() {
        for word in ["if", "for", "while", "switch", "when", "then", "break", "continue", "return"] {
            let hover = builtin_hover(word, None).unwrap_or_else(|| panic!("{word} 没有 hover"));
            assert!(hover.contains("关键字"), "{word}: {hover}");
        }
        assert!(builtin_hover("when", None).unwrap().contains("0028"));
        let then = builtin_hover("then", None).unwrap();
        assert!(then.contains("0028"), "{then}");
        assert!(then.contains("左侧"), "then 要说明值取左侧：{then}");
    }

    /// 关键字表里没有文案的词条不能静默 null。
    #[test]
    fn keyword_hover_falls_back_instead_of_null() {
        let hover = builtin_hover("transaction", None).expect("缺文案的关键字必须兜底");
        assert!(hover.contains("关键字"), "{hover}");
        assert!(hover.contains("transaction"), "{hover}");
    }

    /// 内建类型：说明里的别名必须来自 describe_json 的 type_aliases。
    #[test]
    fn builtin_hover_covers_types_with_describe_aliases() {
        for name in ["Integer", "Text", "Bytes", "Number", "Boolean", "List", "Map", "Result", "DateTime", "Duration"] {
            let hover = builtin_hover(name, None).unwrap_or_else(|| panic!("{name} 没有 hover"));
            assert!(hover.contains("内建类型"), "{name}: {hover}");
            assert!(hover.contains(name), "{name}: {hover}");
        }
        let aliases = type_alias_pairs();
        assert!(!aliases.is_empty(), "type_aliases 没解析出来");
        for (alias, target) in &aliases {
            let hover = builtin_hover(alias, None).unwrap_or_else(|| panic!("别名 {alias} 没有 hover"));
            assert!(hover.contains(target.as_str()), "{alias} → {target}: {hover}");
        }
    }

    /// 内建函数要有签名，且 print / write 的签名与补全表同源。
    #[test]
    fn builtin_hover_covers_builtin_functions() {
        assert!(builtin_hover("print", None).unwrap().contains("print(...) -> None"));
        assert!(builtin_hover("write", None).unwrap().contains("write(...) -> None"));
        assert!(builtin_hover("assert", None).unwrap().contains("assert condition"));
        assert!(builtin_hover("log", None).unwrap().contains("log(message: String"));
    }

    /// 日志级别只在点号之后成立，且顺序要把 5 档写清。
    #[test]
    fn builtin_hover_covers_log_levels_only_after_dot() {
        for level in crate::log::LEVELS {
            let hover = builtin_hover(level, Some('.')).unwrap_or_else(|| panic!(".{level} 没有 hover"));
            assert!(hover.contains("trace < debug < info < warn < error"), "{hover}");
        }
        assert!(builtin_hover("error", None).is_none(), "裸名字不该当级别");
    }

    /// 走完整条 LSP 路径：关键字 hover 的 range 覆盖光标所在词。
    #[test]
    fn hover_over_keyword_returns_markdown_with_range() {
        let text = "fn f() {\n    var n = 1\n}\n";
        let mut state = ServerState::default();
        state.docs.insert("file:///a.henosis".to_string(), text.to_string());
        let params = json::parse(r#"{"textDocument":{"uri":"file:///a.henosis"},"position":{"line":1,"character":6}}"#).unwrap();
        let out = handle("textDocument/hover", &params, &mut state, Some(&Json::Num(1.0)));
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(out[0].contains("markdown"), "{}", out[0]);
        assert!(out[0].contains("可变"), "{}", out[0]);
    }

    /// 多词固定搭配必须**整体**命中：`filled` / `with` 都返回同一条说明，
    /// 范围从 `filled` 的起点盖到 `with` 的终点。
    #[test]
    fn multiword_hover_merges_filled_with_into_one_entry() {
        let text = "fn f(n: Integer) {\n    let xs = [ ... n ] filled with 0\n}\n";
        let filled = text.find("filled").unwrap();
        let with = text.find("with").unwrap();
        let (start, end, doc) = multiword_hover(text, filled).expect("filled 应命中搭配");
        assert_eq!(&text[start..end], "filled with");
        assert!(doc.contains("定长列表"), "{doc}");
        // 光标落在后一个词上，拿到的必须是同一条说明 + 同一个范围。
        assert_eq!(multiword_hover(text, with).map(|(s, e, _)| (s, e)), Some((start, end)));
        assert_eq!(multiword_hover(text, with).map(|(_, _, d)| d), Some(doc));
    }

    /// 段修饰符（0038）也走多词 hover：`started with` / `ended with` 各自整体命中。
    #[test]
    fn multiword_hover_covers_started_and_ended_with() {
        let text = "let a = [ ... 5 ] started with [1] ended with [2]\n";
        for (word, phrase, needle) in [
            ("started", "started with", "前段"),
            ("ended", "ended with", "后段"),
        ] {
            let (start, end, doc) = multiword_hover(text, text.find(word).unwrap())
                .unwrap_or_else(|| panic!("{word} with 应命中搭配"));
            assert_eq!(&text[start..end], phrase);
            assert!(doc.contains(needle), "{doc}");
        }
    }

    /// 后一个词对不上就不许硬套搭配：`by` 后面不是 `ref` / `value` 时退回单词逻辑。
    #[test]
    fn multiword_hover_keeps_the_single_word_when_the_phrase_breaks() {
        let text = "fn f() {\n    swap(a, b) by reference\n}\n";
        let by = text.find("by").unwrap();
        assert!(multiword_hover(text, by).is_none(), "reference 不是 ref，不该命中 by ref");
        // 单词兜底仍在：by 是关键字。
        assert!(builtin_hover("by", None).is_some());
    }

    /// `by ref` / `on fail` 两个词都命中，range 覆盖整条搭配。
    #[test]
    fn multiword_hover_covers_by_ref_and_on_fail() {
        let text = "swap(a, b) by ref\ntransaction { f() } on fail (e) => { g(e) }\n";
        let (start, end, doc) = multiword_hover(text, text.find("by").unwrap()).expect("by ref 应命中");
        assert_eq!(&text[start..end], "by ref");
        assert!(doc.contains("引用"), "{doc}");
        let ref_pos = text.find("ref").unwrap();
        assert_eq!(multiword_hover(text, ref_pos).map(|(s, e, _)| (s, e)), Some((start, end)));
        let on = text.find("on fail").unwrap();
        let (start, end, doc) = multiword_hover(text, on).expect("on fail 应命中");
        assert_eq!(&text[start..end], "on fail");
        assert!(doc.contains("补偿"), "{doc}");
        let fail_pos = text.find("fail").unwrap() + 1;
        assert_eq!(multiword_hover(text, fail_pos).map(|(s, e, _)| (s, e)), Some((start, end)));
    }

    /// `is not` 是两个词，两处光标都要给整条。
    #[test]
    fn multiword_hover_covers_is_not() {
        let text = "if a is not null {\n    print(a)\n}\n";
        let (start, end, doc) = multiword_hover(text, text.find("is").unwrap()).expect("is not 应命中");
        assert_eq!(&text[start..end], "is not");
        assert!(doc.contains("可空"), "{doc}");
        assert_eq!(
            multiword_hover(text, text.find("not").unwrap()).map(|(s, e, _)| (s, e)),
            Some((start, end))
        );
    }

    /// `parts timeout`：0031 D6 的分区循环总预算搭配，只有 `timeout` 这个实词抢 hover。
    ///
    /// 必须同时守住两条：`with … parts` 的原有范围不被它抢走（旧的通配槽仍盖住它），
    /// 以及 `Request.timeout` 这类**字段名**不会被误认成搭配（它前面不是 `parts`）。
    #[test]
    fn multiword_hover_covers_parts_timeout_but_not_field_access() {
        let text = "for i, x in arr with 3 parts timeout: Duration.seconds(1) {\n    print(x)\n}\n";
        let (start, end, doc) = multiword_hover(text, text.find("timeout").unwrap())
            .expect("parts timeout 应命中");
        assert_eq!(&text[start..end], "parts timeout");
        assert!(doc.contains("0031"), "{doc}");
        // `parts` 仍归上一条 `with … parts`（表里在前），不被这条吞掉。
        let parts = text.find("parts").unwrap();
        let (pstart, pend, _) = multiword_hover(text, parts).expect("parts 应命中 with … parts");
        assert_eq!(&text[pstart..pend], "with 3 parts");
        // 字段访问 / 普通标识符不命中这条搭配。
        let field = "let t = r.timeout\nprint(t)\n";
        assert!(multiword_hover(field, field.find("timeout").unwrap()).is_none());
    }

    /// `with N parts`：实词（with / parts）命中整条，通配槽里的计数仍归普通符号。
    #[test]
    fn multiword_hover_covers_with_parts_but_leaves_the_count_alone() {
        let text = "for i, x in arr with 3 parts {\n    print(x)\n}\n";
        let (start, end, doc) = multiword_hover(text, text.find("with").unwrap()).expect("with parts 应命中");
        assert_eq!(&text[start..end], "with 3 parts");
        assert!(doc.contains("分区"), "{doc}");
        let parts = text.find("parts").unwrap();
        assert_eq!(multiword_hover(text, parts).map(|(s, e, _)| (s, e)), Some((start, end)));
        // 计数本身是普通数字/标识符，不该被搭配吞掉。
        assert!(multiword_hover(text, text.find("3 parts").unwrap()).is_none());
    }

    /// 只匹配同一行：`filled` 换行后再写 `with` 不是初值填充。
    #[test]
    fn multiword_hover_requires_a_single_line() {
        let text = "let a = [ ... 3 ] filled\n    with 0\n";
        assert!(multiword_hover(text, text.find("filled").unwrap()).is_none());
    }

    /// 走完整条 LSP 路径：两个词各探一次，range 都必须盖住 `filled with`。
    #[test]
    fn hover_over_multiword_phrase_spans_both_words() {
        let text = "fn f(n: Integer) {\n    let xs = [ ... n ] filled with 0\n}\n";
        let line_text = text.lines().nth(1).unwrap();
        let start = line_text.find("filled").unwrap();
        let stop = line_text.find("with").unwrap() + "with".len();
        let mut state = ServerState::default();
        state.docs.insert("file:///a.henosis".to_string(), text.to_string());
        for probe in [start, stop - 1] {
            let params = json::parse(&format!(
                r#"{{"textDocument":{{"uri":"file:///a.henosis"}},"position":{{"line":1,"character":{probe}}}}}"#
            ))
            .unwrap();
            let out = handle("textDocument/hover", &params, &mut state, Some(&Json::Num(1.0)));
            assert_eq!(out.len(), 1, "{out:?}");
            let response = json::parse(&out[0]).expect("hover 响应要是合法 JSON");
            let range = response.get("result").and_then(|r| r.get("range")).expect("缺 range");
            assert_eq!(range.get("start").and_then(|s| s.get("line")).and_then(|v| v.as_usize()), Some(1));
            assert_eq!(
                range.get("start").and_then(|s| s.get("character")).and_then(|v| v.as_usize()),
                Some(start),
                "range 起点要是 filled 的起点"
            );
            assert_eq!(
                range.get("end").and_then(|e| e.get("character")).and_then(|v| v.as_usize()),
                Some(stop),
                "range 终点要是 with 的终点"
            );
            assert!(out[0].contains("定长列表"), "{}", out[0]);
        }
    }
}
#[cfg(test)]
mod signature_help_tests {
    use super::*;

    /// 拼多行源码：避免在测试里写转义，字节位置也更好数。
    fn lines(items: &[&str]) -> String {
        let mut out = String::new();
        for item in items {
            out.push_str(item);
            out.push('\n');
        }
        out
    }

    /// 走完整条 LSP 路径：文档先进 docs，再发 signatureHelp；byte 是光标字节偏移。
    fn help(text: &str, byte: usize) -> Json {
        let (line, character) = offset_position(text, byte);
        let uri = "file:///sig.henosis";
        let mut state = ServerState::default();
        state.docs.insert(uri.to_string(), text.to_string());
        let params = json::parse(&format!(
            r#"{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":{line},"character":{character}}}}}"#
        ))
        .unwrap();
        let out = handle(
            "textDocument/signatureHelp",
            &params,
            &mut state,
            Some(&Json::Num(1.0)),
        );
        assert_eq!(out.len(), 1, "{out:?}");
        json::parse(&out[0]).expect("signatureHelp 响应要是合法 JSON")
    }

    fn result_of(response: &Json) -> &Json {
        response.get("result").expect("响应必须带 result")
    }

    fn signature_labels(result: &Json) -> Vec<String> {
        result
            .get("signatures")
            .map(|signatures| signatures.as_arr())
            .unwrap_or(&[])
            .iter()
            .filter_map(|signature| {
                signature
                    .get("label")
                    .and_then(|label| label.as_str())
                    .map(str::to_string)
            })
            .collect()
    }

    fn parameter_labels(result: &Json, signature: usize) -> Vec<String> {
        let signatures = result
            .get("signatures")
            .map(|value| value.as_arr())
            .unwrap_or(&[]);
        signatures
            .get(signature)
            .and_then(|value| value.get("parameters"))
            .map(|parameters| parameters.as_arr())
            .unwrap_or(&[])
            .iter()
            .filter_map(|parameter| {
                parameter
                    .get("label")
                    .and_then(|label| label.as_str())
                    .map(str::to_string)
            })
            .collect()
    }

    fn active_signature(result: &Json) -> Option<usize> {
        result
            .get("activeSignature")
            .and_then(|value| value.as_usize())
    }

    fn active_parameter(result: &Json) -> Option<usize> {
        result
            .get("activeParameter")
            .and_then(|value| value.as_usize())
    }

    /// 位置实参：光标在第几个实参上，activeParameter 就是几号形参。
    #[test]
    fn positional_argument_sets_active_parameter() {
        let src = lines(&[
            "fn area(w: Integer, h: Integer) -> Integer => w * h",
            "fn main() {",
            "    let r = area(1, 2)",
            "}",
        ]);
        // 第二个实参：", 2" 的 2
        let cursor = src.find(", 2").unwrap() + 2;
        let response = help(&src, cursor);
        let result = result_of(&response);
        assert_eq!(
            signature_labels(result),
            vec!["fn area(w: Integer, h: Integer) -> Integer".to_string()],
            "{result:?}"
        );
        assert_eq!(active_signature(result), Some(0));
        assert_eq!(active_parameter(result), Some(1));
        // LSP 3.17：parameter.label 是字符串时必须是签名 label 的子串。
        let label = &signature_labels(result)[0];
        for parameter in parameter_labels(result, 0) {
            assert!(
                label.contains(&parameter),
                "{parameter} 不是 {label} 的子串"
            );
        }
    }

    /// 命名实参：activeParameter 指向**声明里那个名字**的位置，不是它在调用里排第几。
    #[test]
    fn named_argument_points_at_the_declared_parameter() {
        let src = lines(&[
            "fn f(a: Integer, b: Integer) -> Integer => a + b",
            "fn main() {",
            "    let v = f(b: 1, a: 2)",
            "}",
        ]);
        // 调用点相对偏移：f=0 ( =1 b=2 :=3 空格=4 1=5 ,=6 空格=7 a=8 :=9 空格=10 2=11
        let call = src.find("f(b: 1").unwrap();
        let on_label = help(&src, call + 8);
        assert_eq!(
            active_parameter(result_of(&on_label)),
            Some(0),
            "a 是第 1 个形参，虽然它是第 2 个实参：{:?}",
            result_of(&on_label)
        );
        let on_value = help(&src, call + 11);
        assert_eq!(active_parameter(result_of(&on_value)), Some(0));
        assert_eq!(
            parameter_labels(result_of(&on_label), 0),
            vec!["a: Integer".to_string(), "b: Integer".to_string()]
        );
    }

    /// 命名实参对不上任何形参时不给 activeParameter（宁可不高亮，也不指错形参）。
    #[test]
    fn unknown_named_argument_leaves_no_active_parameter() {
        let src = lines(&[
            "fn f(a: Integer) -> Integer => a",
            "fn main() {",
            "    let v = f(bogus: 1)",
            "}",
        ]);
        let response = help(&src, src.find("bogus").unwrap());
        let result = result_of(&response);
        assert_eq!(signature_labels(result).len(), 1, "{result:?}");
        assert_eq!(active_parameter(result), None, "{result:?}");
        assert_eq!(active_signature(result), Some(0));
    }

    /// 被调名上、成员调用、函数声明的形参表：都不给签名提示。
    #[test]
    fn callee_member_and_declaration_positions_get_no_help() {
        let src = lines(&[
            "fn area(w: Integer) -> Integer => w",
            "fn main() {",
            "    area(1)",
            "}",
        ]);
        let on_callee = help(&src, src.rfind("area").unwrap());
        assert!(matches!(result_of(&on_callee), Json::Null), "{on_callee:?}");
        // 函数声明的形参表（半截路径也必须判成「不是调用」）
        let in_params = help(&src, src.find("area(w:").unwrap() + 5);
        assert!(matches!(result_of(&in_params), Json::Null), "{in_params:?}");
        // 成员调用
        let member = lines(&[
            "class C {",
            "    fn run(x: Integer) -> Integer => x",
            "}",
            "fn main(c: C) {",
            "    c.run(1)",
            "}",
        ]);
        let on_member = help(&member, member.rfind("run(1)").unwrap() + 4);
        assert!(matches!(result_of(&on_member), Json::Null), "{on_member:?}");
    }

    /// 重载按实参个数挑：两个实参、一个实参、零个实参各取各的。
    #[test]
    fn overload_selection_follows_the_argument_count() {
        let src = lines(&[
            "fn f() -> Integer => 0",
            "fn f(a: Integer) -> Integer => a",
            "fn f(a: Integer, b: Integer) -> Integer => a + b",
            "fn main() {",
            "    let x = f(1, 2)",
            "    let y = f(1)",
            "    let z = f()",
            "}",
        ]);
        // 三条重载都要列出来（客户端可能自己切换），由 activeSignature 指哪条最匹配。
        let two = help(&src, src.find("f(1, 2)").unwrap() + 5);
        let result = result_of(&two);
        assert_eq!(signature_labels(result).len(), 3, "{result:?}");
        assert_eq!(active_signature(result), Some(2), "{result:?}");
        assert_eq!(
            signature_labels(result)[2],
            "fn f(a: Integer, b: Integer) -> Integer"
        );
        assert_eq!(active_parameter(result), Some(1));
        let one = help(&src, src.find("f(1)").unwrap() + 2);
        let result = result_of(&one);
        assert_eq!(active_signature(result), Some(1), "{result:?}");
        assert_eq!(signature_labels(result)[1], "fn f(a: Integer) -> Integer");
        assert_eq!(active_parameter(result), Some(0));
        // 左括号后什么都没写：是 0 个实参，零参重载正好匹配
        let zero = help(&src, src.rfind("f()").unwrap() + 2);
        let result = result_of(&zero);
        assert_eq!(active_signature(result), Some(0), "{result:?}");
        assert_eq!(signature_labels(result)[0], "fn f() -> Integer");
        assert_eq!(active_parameter(result), None);
    }

    /// 默认值：必填数由 check::signature_of 数 DefaultValue 得出（lsp 不自己数）。
    #[test]
    fn default_values_only_relax_the_required_count() {
        let src = lines(&[
            "fn f(a: Integer, b: Integer = 0) -> Integer => a + b",
            "fn main() {",
            "    let v = f(1)",
            "}",
        ]);
        let response = help(&src, src.find("f(1)").unwrap() + 2);
        let result = result_of(&response);
        assert_eq!(
            signature_labels(result),
            vec!["fn f(a: Integer, b: Integer) -> Integer".to_string()],
            "{result:?}"
        );
        assert_eq!(active_parameter(result), Some(0));
    }

    /// 嵌套调用落到内层；光标在外层第二个实参时给外层。
    #[test]
    fn nested_calls_pick_the_innermost_one() {
        let src = lines(&[
            "fn inner(a: Integer) -> Integer => a",
            "fn outer(a: Integer, b: Integer) -> Integer => a + b",
            "fn main() {",
            "    let v = outer(inner(1), 2)",
            "}",
        ]);
        let on_inner = help(&src, src.rfind("(1)").unwrap() + 1);
        assert_eq!(
            signature_labels(result_of(&on_inner)),
            vec!["fn inner(a: Integer) -> Integer".to_string()],
            "{:?}",
            result_of(&on_inner)
        );
        let on_outer = help(&src, src.rfind(", 2").unwrap() + 2);
        assert_eq!(
            signature_labels(result_of(&on_outer)),
            vec!["fn outer(a: Integer, b: Integer) -> Integer".to_string()],
            "{:?}",
            result_of(&on_outer)
        );
        assert_eq!(active_parameter(result_of(&on_outer)), Some(1));
    }

    /// initialize 必须声明 signatureHelpProvider，且触发字符含 ( 与 ,。
    #[test]
    fn initialize_advertises_signature_help() {
        let mut state = ServerState::default();
        let params = json::parse("{}").unwrap();
        let out = handle("initialize", &params, &mut state, Some(&Json::Num(1.0)));
        let response = json::parse(&out[0]).expect("initialize 响应要是合法 JSON");
        let provider = response
            .get("result")
            .and_then(|result| result.get("capabilities"))
            .and_then(|capabilities| capabilities.get("signatureHelpProvider"))
            .expect("没声明 signatureHelpProvider");
        let triggers: Vec<&str> = provider
            .get("triggerCharacters")
            .map(|value| value.as_arr())
            .unwrap_or(&[])
            .iter()
            .filter_map(|value| value.as_str())
            .collect();
        assert!(triggers.contains(&"("), "{triggers:?}");
        assert!(triggers.contains(&","), "{triggers:?}");
    }

    /// ADR 0041：`x |> f(...)` 的签名帮助按注入后的实参计数——`x` 已占第一个形参。
    #[test]
    fn pipe_injected_argument_shifts_active_parameter() {
        let src = lines(&[
            "fn area(w: Integer, h: Integer) -> Integer => w * h",
            "fn main() {",
            "    let r = 5 |> area(2)",
            "}",
        ]);
        // 光标在 `2` 上：注入的 5 是第一个实参，2 是第二个 → activeParameter = 1
        let cursor = src.find("area(2)").unwrap() + 5;
        let response = help(&src, cursor);
        let result = result_of(&response);
        assert_eq!(
            signature_labels(result),
            vec!["fn area(w: Integer, h: Integer) -> Integer".to_string()],
            "{result:?}"
        );
        assert_eq!(active_parameter(result), Some(1), "{result:?}");
    }

    /// ADR 0041 §9：`x |> List.map(...)` 的限定成员目标也要给签名帮助；
    /// 实例方法的注入值是接收者，不占形参槽，所以 activeParameter 不平移。
    #[test]
    fn pipe_qualified_member_target_gets_signature_help() {
        let src = lines(&[
            "fn main() {",
            "    let v = [1, 2] |> List.map(0)",
            "}",
        ]);
        let cursor = src.find("List.map(0)").unwrap() + 9;
        let response = help(&src, cursor);
        let result = result_of(&response);
        let labels = signature_labels(result);
        assert!(
            labels.iter().any(|label| label.contains("map(f: (T) => U)")),
            "{result:?}"
        );
        assert_eq!(active_signature(result), Some(0));
        assert_eq!(active_parameter(result), Some(0), "{result:?}");
        // 静态成员：注入值占第一形参，显式实参从第二个形参开始。
        let src = lines(&[
            "fn main() {",
            "    let v = 5 |> Math.max(1, 2)",
            "}",
        ]);
        let cursor = src.find("Math.max(1").unwrap() + 9;
        let response = help(&src, cursor);
        let result = result_of(&response);
        assert_eq!(active_parameter(result), Some(1), "{result:?}");
    }
}

#[cfg(test)]
mod references_tests {
    use super::*;

    /// 拼多行源码：避免在测试里写转义，字节位置也更好数。
    fn lines(items: &[&str]) -> String {
        let mut out = String::new();
        for item in items {
            out.push_str(item);
            out.push('\n');
        }
        out
    }

    type Range = (usize, usize, usize, usize);

    /// 走完整条 LSP 路径：文档先进 docs，再发 references。
    /// context 为 None 表示客户端**漏传** context.includeDeclaration。
    fn refs(text: &str, byte: usize, context: Option<bool>) -> Vec<Range> {
        let (line, character) = offset_position(text, byte);
        let uri = "file:///refs.henosis";
        let mut state = ServerState::default();
        state.docs.insert(uri.to_string(), text.to_string());
        let context = match context {
            Some(value) => format!(r#""context":{{"includeDeclaration":{value}}},"#),
            None => String::new(),
        };
        let params = json::parse(&format!(
            r#"{{{context}"textDocument":{{"uri":"{uri}"}},"position":{{"line":{line},"character":{character}}}}}"#
        ))
        .unwrap();
        let out = handle(
            "textDocument/references",
            &params,
            &mut state,
            Some(&Json::Num(1.0)),
        );
        assert_eq!(out.len(), 1, "{out:?}");
        let response = json::parse(&out[0]).expect("references 响应要是合法 JSON");
        let result = response.get("result").expect("响应必须带 result");
        assert!(
            matches!(result, Json::Arr(_)),
            "references 的结果必须是数组（空也返回 []，不是 null）: {result:?}"
        );
        result
            .as_arr()
            .iter()
            .map(|location| {
                let range = location.get("range").expect("Location 必须带 range");
                let point = |key: &str| {
                    let side = range.get(key).expect("range 必须有起止");
                    (
                        side.get("line").and_then(|v| v.as_usize()).expect("缺 line"),
                        side.get("character")
                            .and_then(|v| v.as_usize())
                            .expect("缺 character"),
                    )
                };
                let (start_line, start_character) = point("start");
                let (end_line, end_character) = point("end");
                (start_line, start_character, end_line, end_character)
            })
            .collect()
    }

    /// 源码里字节 byte 处的名字对应的 LSP range。期望值这样算，避免手抄列号。
    fn span_at(text: &str, byte: usize, name: &str) -> Range {
        let (line, character) = offset_position(text, byte);
        let (end_line, end_character) = offset_position(text, byte + name.len());
        (line, character, end_line, end_character)
    }

    /// 所有 name 出现处的 range —— 仅用于「这里每一处都是同一个符号」的用例。
    fn all_spans(text: &str, name: &str) -> Vec<Range> {
        text.match_indices(name)
            .map(|(byte, _)| span_at(text, byte, name))
            .collect()
    }

    /// 场景 1：光标在函数**声明**上 —— 声明 + 所有调用点，对称于在调用点上。
    #[test]
    fn function_references_are_symmetric_on_declaration_and_call() {
        let src = lines(&[
            "fn area(w: Integer, h: Integer) -> Integer => w * h",
            "fn main() {",
            "    let a = area(1, 2)",
            "    let b = area(3, 4)",
            "}",
        ]);
        let expected = all_spans(&src, "area");
        assert_eq!(expected.len(), 3, "{expected:?}");
        let on_declaration = refs(&src, src.find("area(").unwrap(), Some(true));
        assert_eq!(on_declaration, expected, "声明处查询");
        let on_call = refs(&src, src.find("area(3").unwrap(), Some(true));
        assert_eq!(on_call, expected, "调用点查询必须与声明处对称");
        // 每条 range 只盖住标识符本身，不能盖住整行或整段调用
        for (line, character, end_line, end_character) in on_call {
            assert_eq!(line, end_line, "标识符不跨行");
            assert_eq!(end_character - character, "area".len(), "range 要正好包住 area");
        }
    }

    /// 场景 2（最容易错的一条）：同名变量分属两个函数，**不能跨符号混**。
    ///
    /// 按名字匹配时这里会返回 4 条；按符号表下标匹配只有 2 条（声明 + 本函数里的引用）。
    #[test]
    fn same_name_in_another_function_is_a_different_symbol() {
        let src = lines(&[
            "fn f() -> Integer {",
            "    let x = 1",
            "    x",
            "}",
            "fn g() -> Integer {",
            "    let x = 2",
            "    x",
            "}",
        ]);
        let f_decl = src.find("let x = 1").unwrap() + 4;
        let f_use = src.find("\n    x\n").unwrap() + 5;
        let g_decl = src.find("let x = 2").unwrap() + 4;
        let g_use = src.rfind("\n    x\n").unwrap() + 5;
        assert_eq!(
            refs(&src, f_decl, Some(true)),
            vec![span_at(&src, f_decl, "x"), span_at(&src, f_use, "x")],
            "f 里的 x 只应引到 f 里的 x"
        );
        assert_eq!(
            refs(&src, g_decl, Some(true)),
            vec![span_at(&src, g_decl, "x"), span_at(&src, g_use, "x")],
            "g 里的 x 只应引到 g 里的 x"
        );
        // 在引用处查询同样不能跑出本函数
        assert_eq!(
            refs(&src, f_use, Some(true)),
            vec![span_at(&src, f_decl, "x"), span_at(&src, f_use, "x")],
            "在引用处查 f 的 x"
        );
    }

    /// 场景 3：includeDeclaration 是客户端选项 —— false 必须去掉声明位置。
    /// 同时钉住缺省：客户端漏传 context 时按 true（不是按 false 猜）。
    #[test]
    fn include_declaration_follows_the_client_option() {
        let src = lines(&[
            "fn area(w: Integer) -> Integer => w",
            "fn main() {",
            "    let a = area(1)",
            "}",
        ]);
        let on_declaration = src.find("area(").unwrap();
        let with_declaration = refs(&src, on_declaration, Some(true));
        assert_eq!(with_declaration, all_spans(&src, "area"), "{with_declaration:?}");
        let without_declaration = refs(&src, on_declaration, Some(false));
        assert_eq!(
            without_declaration,
            vec![span_at(&src, src.find("area(1)").unwrap(), "area")],
            "includeDeclaration=false 只能有调用点"
        );
        // 缺省（客户端没传 context.includeDeclaration）
        assert_eq!(refs(&src, on_declaration, None), with_declaration, "缺省应含声明");
    }

    /// 只含声明的符号（没有引用）在 includeDeclaration=false 时返回空数组。
    #[test]
    fn declaration_only_symbol_can_return_an_empty_array() {
        let src = lines(&[
            "fn unused() -> Integer => 1",
            "fn main() {",
            "    let a = 2",
            "}",
        ]);
        let on_declaration = src.find("unused(").unwrap();
        assert_eq!(refs(&src, on_declaration, Some(true)), all_spans(&src, "unused"));
        assert!(refs(&src, on_declaration, Some(false)).is_empty());
    }

    /// 场景 4：光标在空白 / 注释上 —— 空数组，不是错误、也不是碰巧命中某个词。
    #[test]
    fn blank_and_comment_positions_return_an_empty_array() {
        let src = lines(&[
            "fn f() -> Integer => 1",
            "// f 在这里只是注释里的字",
            "",
            "fn g() -> Integer => 2",
        ]);
        // 注释里的 f：词法上是注释，不是引用
        let in_comment = src.find("// f").unwrap() + 3;
        assert!(refs(&src, in_comment, Some(true)).is_empty());
        // 空行位置
        let blank = src.find("\n\n").unwrap() + 1;
        assert!(refs(&src, blank, Some(true)).is_empty());
        // 形参表这种「名字附近但不在任何标识符上」的落点
        let between = src.find("() ->").unwrap() + 1;
        assert!(refs(&src, between, Some(true)).is_empty());
    }

    /// 场景 5：record 字段 / class 方法的**声明**能定位。
    /// （成员名不是 Name 节点，所以这里只给声明位置；成员访问见下一个用例。）
    #[test]
    fn record_field_and_class_method_declarations_are_located() {
        let src = lines(&[
            "record User {",
            "    name: String",
            "    age: Integer",
            "}",
            "class Counter {",
            "    fn run(self) -> Integer => 1",
            "}",
        ]);
        let field = src.find("name:").unwrap();
        assert_eq!(
            refs(&src, field, Some(true)),
            vec![span_at(&src, field, "name")],
            "字段声明应能定位到自身"
        );
        let method = src.find("run(").unwrap();
        assert_eq!(
            refs(&src, method, Some(true)),
            vec![span_at(&src, method, "run")],
            "方法声明应能定位到自身"
        );
    }

    /// 成员访问的名字不是 Name 节点，resolve 拿不到符号身份：
    /// 返回空数组，不按名字猜（计划 §2.1）。
    #[test]
    fn member_access_returns_empty() {
        let src = lines(&[
            "record Todo {",
            "    title: String",
            "}",
            "fn f(todo: Todo) {",
            "    print(todo.title)",
            "}",
        ]);
        let member = src.find("title)").unwrap();
        assert!(
            refs(&src, member, Some(true)).is_empty(),
            "成员名没有符号身份，不能按名字匹配字段声明"
        );
    }

    /// 变量遮蔽同名函数时（计划 §3.5 的 call-aware resolve）：
    /// \`fn size\` 的引用只含**调用点**，不含那个同名变量。
    #[test]
    fn call_site_reference_does_not_leak_into_the_shadowing_variable() {
        let src = lines(&[
            "fn size() -> Integer => 10",
            "let size = 3",
            "fn main() {",
            "    print(size())",
            "    print(size)",
            "}",
        ]);
        let declaration = src.find("fn size").unwrap() + 3;
        let call = src.find("print(size())").unwrap() + 6;
        let bare = src.find("print(size)").unwrap() + 6;
        assert_ne!(call, bare);
        assert_eq!(
            refs(&src, declaration, Some(true)),
            vec![span_at(&src, declaration, "size"), span_at(&src, call, "size")],
            "调用点算 fn size 的引用，裸名字算变量"
        );
        // 反过来：在变量上查，不能把调用点算进去
        let variable = src.find("let size").unwrap() + 4;
        assert_eq!(
            refs(&src, variable, Some(true)),
            vec![span_at(&src, variable, "size"), span_at(&src, bare, "size")],
            "变量的引用不含 size() 的调用点"
        );
    }

    /// 0004 首字母折叠：getName() 与声明 GetName 是同一个符号。
    /// range 仍必须盖住**源码里的写法**（调用点是 7 个字符的 getName）。
    #[test]
    fn folded_function_name_is_the_same_symbol() {
        let src = lines(&[
            "fn GetName() -> Integer => 1",
            "fn main() {",
            "    print(getName())",
            "}",
        ]);
        let on_declaration = src.find("GetName").unwrap();
        let call = src.find("getName()").unwrap();
        assert_eq!(
            refs(&src, on_declaration, Some(true)),
            vec![span_at(&src, on_declaration, "GetName"), span_at(&src, call, "getName")],
        );
        assert_eq!(
            refs(&src, call, Some(true)),
            refs(&src, on_declaration, Some(true)),
            "在折叠名的调用点查询应与声明处对称"
        );
    }

    /// initialize 必须声明 referencesProvider（形状 === true）。
    #[test]
    fn initialize_advertises_references() {
        let mut state = ServerState::default();
        let params = json::parse("{}").unwrap();
        let out = handle("initialize", &params, &mut state, Some(&Json::Num(1.0)));
        let response = json::parse(&out[0]).expect("initialize 响应要是合法 JSON");
        let provider = response
            .get("result")
            .and_then(|result| result.get("capabilities"))
            .and_then(|capabilities| capabilities.get("referencesProvider"))
            .expect("没声明 referencesProvider");
        assert!(matches!(provider, Json::Bool(true)), "{provider:?}");
    }
}

#[cfg(test)]
mod rename_tests {
    use super::*;

    /// 拼多行源码：避免在测试里写转义，字节位置也更好数。
    fn lines(items: &[&str]) -> String {
        let mut out = String::new();
        for item in items {
            out.push_str(item);
            out.push('\n');
        }
        out
    }

    /// rename 的三种结局，与 LSP 的三种返回语义一一对应。
    #[derive(Debug)]
    enum Outcome {
        /// 可以改：下发的 WorkspaceEdit
        Edit(Json),
        /// 这个位置不可重命名（响应 null）
        NotRenameable,
        /// 拒绝：RequestFailed 错误，消息给用户看
        Rejected(String),
    }

    /// 走完整条 LSP 路径（docs → handle → JSON），与 references 的用例同一套做法。
    fn rename_at(text: &str, byte: usize, new_name: &str) -> Outcome {
        let (line, character) = offset_position(text, byte);
        let uri = "file:///rename.henosis";
        let mut state = ServerState::default();
        state.docs.insert(uri.to_string(), text.to_string());
        let params = json::parse(&format!(
            r#"{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":{line},"character":{character}}},"newName":{}}}"#,
            json::render(&Json::Str(new_name.to_string()))
        ))
        .unwrap();
        let out = handle(
            "textDocument/rename",
            &params,
            &mut state,
            Some(&Json::Num(1.0)),
        );
        assert_eq!(out.len(), 1, "{out:?}");
        let response = json::parse(&out[0]).expect("rename 响应要是合法 JSON");
        if let Some(error) = response.get("error") {
            return Outcome::Rejected(
                error
                    .get("message")
                    .and_then(|message| message.as_str())
                    .unwrap_or("")
                    .to_string(),
            );
        }
        let result = response.get("result").expect("响应必须带 result");
        if matches!(result, Json::Null) {
            return Outcome::NotRenameable;
        }
        Outcome::Edit(result.clone())
    }

    /// 把 WorkspaceEdit 应用到原文。
    ///
    /// range 用**被测代码自己的** position_to_byte 反算字节：这样断言里写的是
    /// 「改完应该长什么样」，不用手数每一处列号；而 UTF-16 列算错时反算出来的位置
    /// 也会错——所以这个断言同时守着「编辑区间按 UTF-16 码元」这条硬约束。
    fn apply(text: &str, edit: &Json) -> String {
        let changes = edit.get("changes").expect("WorkspaceEdit 必须带 changes");
        let Json::Obj(files) = changes else {
            panic!("changes 必须是对象：{changes:?}");
        };
        let mut spans: Vec<(usize, usize, String)> = Vec::new();
        for (_, edits) in files {
            for item in edits.as_arr() {
                let range = item.get("range").expect("编辑必须带 range");
                let byte_at = |key: &str| {
                    let side = range.get(key).expect("range 要有起止");
                    position_to_byte(text, side)
                };
                assert_eq!(
                    range.get("start").and_then(|side| side.get("line")),
                    range.get("end").and_then(|side| side.get("line")),
                    "标识符不跨行"
                );
                let new_text = item
                    .get("newText")
                    .and_then(|value| value.as_str())
                    .expect("编辑必须带 newText")
                    .to_string();
                spans.push((byte_at("start"), byte_at("end"), new_text));
            }
        }
        spans.sort_by_key(|(start, _, _)| *start);
        let mut out = String::new();
        let mut cursor = 0usize;
        for (start, end, new_text) in spans {
            assert!(start >= cursor, "编辑区间不能重叠");
            out.push_str(&text[cursor..start]);
            out.push_str(&new_text);
            cursor = end;
        }
        out.push_str(&text[cursor..]);
        out
    }

    /// 期望「可以改名」并返回改完的源码。
    fn renamed(text: &str, byte: usize, new_name: &str) -> String {
        match rename_at(text, byte, new_name) {
            Outcome::Edit(edit) => apply(text, &edit),
            other => panic!("期望可以改名，实际 {other:?}"),
        }
    }

    /// 场景 1：重命名函数 —— 声明 + 所有调用点都改，注释 / 字符串里的同名文本不动。
    #[test]
    fn renaming_a_function_rewrites_declarations_and_calls_only() {
        let src = lines(&[
            "fn area(w: Integer, h: Integer) -> Integer => w * h",
            "// area 在注释里只是字，不是引用",
            "fn main() {",
            "    let a = area(1, 2)",
            "    let b = area(3, 4)",
            "    print(\"area\")",
            "}",
        ]);
        let expected = src
            .replace("fn area(", "fn size_of(")
            .replace("area(1, 2)", "size_of(1, 2)")
            .replace("area(3, 4)", "size_of(3, 4)");
        // 在调用点改
        assert_eq!(renamed(&src, src.find("area(1").unwrap(), "size_of"), expected);
        // 在声明上改必须得到同一份结果
        assert_eq!(renamed(&src, src.find("area(").unwrap(), "size_of"), expected);
    }

    /// 场景 2：重命名局部变量 —— 只改本作用域（声明 + 本函数里的引用）。
    #[test]
    fn renaming_a_local_variable_touches_only_its_own_scope() {
        let src = lines(&[
            "fn f() -> Integer {",
            "    let count = 1",
            "    count",
            "}",
            "fn g() -> Integer {",
            "    let count = 2",
            "    count",
            "}",
        ]);
        let expected = lines(&[
            "fn f() -> Integer {",
            "    let n = 1",
            "    n",
            "}",
            "fn g() -> Integer {",
            "    let count = 2",
            "    count",
            "}",
        ]);
        assert_eq!(renamed(&src, src.find("count = 1").unwrap(), "n"), expected);
    }

    /// 场景 3：另一函数里的同名变量**不受影响**（按符号表下标，不按名字）。
    #[test]
    fn a_same_named_variable_in_another_function_is_untouched() {
        let src = lines(&[
            "fn f() -> Integer {",
            "    let count = 1",
            "    count",
            "}",
            "fn g() -> Integer {",
            "    let count = 2",
            "    count",
            "}",
        ]);
        // 在 g 的引用处改，f 里的 count 一处都不能动
        let result = renamed(&src, src.rfind("count").unwrap(), "total");
        assert!(result.contains("let count = 1"), "{result}");
        assert!(result.contains("let total = 2"), "{result}");
        assert_eq!(result.matches("count").count(), 2, "{result}");
    }

    /// 场景 4：新名与已有符号冲突 —— 自校验必须拒绝（不能把两条声明合成一条）。
    #[test]
    fn renaming_onto_an_existing_name_is_rejected() {
        let src = lines(&[
            "fn alpha() -> Integer => 1",
            "fn beta() -> Integer => 2",
            "fn main() -> Integer => alpha() + beta()",
        ]);
        match rename_at(&src, src.find("fn beta").unwrap() + 3, "alpha") {
            Outcome::Rejected(message) => assert!(message.contains("alpha"), "{message}"),
            other => panic!("与已有函数同名必须拒绝，实际 {other:?}"),
        }
        // 变量同理：改成同作用域里已存在的名字会遮蔽原来的声明
        let locals = lines(&[
            "fn f() -> Integer {",
            "    let a = 1",
            "    let b = 2",
            "    a + b",
            "}",
        ]);
        match rename_at(&locals, locals.find("b = 2").unwrap(), "a") {
            Outcome::Rejected(message) => assert!(message.contains("a"), "{message}"),
            other => panic!("与已有变量同名必须拒绝，实际 {other:?}"),
        }
    }

    /// 场景 5：非法新名 —— 空、含空格、纯数字、关键字、内建类型名，全部拒绝。
    #[test]
    fn invalid_new_names_are_rejected() {
        let src = lines(&["fn area() -> Integer => 1", "fn main() -> Integer => area()"]);
        let at = src.find("fn area").unwrap() + 3;
        for bad in ["", "two words", "123", "area()", "let", "Integer"] {
            match rename_at(&src, at, bad) {
                Outcome::Rejected(message) => {
                    assert!(!message.trim().is_empty(), "拒绝理由为空：{bad}");
                }
                other => panic!("非法名字 {bad} 应被拒绝，实际 {other:?}"),
            }
        }
        // 合法名字必须放行：连字符标识符是 0008 的正规写法
        assert!(renamed(&src, at, "area-of").contains("fn area-of"));
    }

    /// 场景 6：注释与字符串里出现同名 —— **不改**。
    ///
    /// 这是「按节点改」与「字符串全局替换」的分界线：全局替换会把这三处一起改掉。
    #[test]
    fn comment_and_string_occurrences_are_never_edited() {
        let src = lines(&[
            "fn area() -> Integer => 1",
            "// area 在注释里，不是引用",
            "fn main() {",
            "    let s = \"area\"",
            "    print(area())",
            "}",
        ]);
        let result = renamed(&src, src.find("fn area").unwrap() + 3, "size");
        assert!(result.contains("// area 在注释里，不是引用"), "{result}");
        assert!(result.contains("\"area\""), "{result}");
        assert!(result.contains("print(size())"), "{result}");
    }

    /// 场景 7：重载 —— 同名不同签名的声明**一起改**（task-71 的裁决）。
    #[test]
    fn overload_declarations_with_the_same_name_are_renamed_together() {
        let src = lines(&[
            "fn area(w: Integer) -> Integer => w",
            "fn area(w: Integer, h: Integer) -> Integer => w * h",
            "fn main() -> Integer => area(2) + area(2, 3)",
        ]);
        let result = renamed(&src, src.rfind("fn area").unwrap() + 3, "size");
        assert_eq!(result, src.replace("area", "size"));
        // 两条声明都还在（没有把一条重载吞掉）
        assert_eq!(result.matches("fn size(").count(), 2, "{result}");
    }

    /// 0004 首字母折叠：在调用点 getName() 上改名，声明 GetName 要一起改。
    #[test]
    fn renaming_through_a_folded_name_rewrites_the_declaration() {
        let src = lines(&[
            "fn GetName() -> Integer => 1",
            "fn main() -> Integer => getName()",
        ]);
        let result = renamed(&src, src.find("getName()").unwrap(), "read_name");
        assert!(result.contains("fn read_name()"), "{result}");
        assert!(!result.contains("GetName"), "{result}");
        assert!(!result.contains("getName"), "{result}");
    }

    /// 含 emoji 的行：编辑区间必须按 **UTF-16 码元**算。
    ///
    /// offset_position 曾经按 chars().count() 算列：这一行里 emoji 占 2 个码元、
    /// 1 个 char，列号会差 1 —— 对 rename 就是**把源码改坏**（计划 §2.2a）。
    #[test]
    fn edits_on_a_line_with_emoji_use_utf16_columns() {
        let src = lines(&[
            "fn area() -> Integer => 1",
            "fn main() {",
            "    print(\"😀\", area())",
            "}",
        ]);
        assert_eq!(
            renamed(&src, src.find("area()").unwrap(), "size"),
            src.replace("area", "size")
        );
    }

    /// 命名实参的标签是 Param::text，不是 Name 节点：改形参名必须一起改。
    #[test]
    fn renaming_a_parameter_rewrites_named_argument_labels() {
        let src = lines(&[
            "fn area(width: Integer) -> Integer => width",
            "fn main() -> Integer => area(width: 2)",
        ]);
        assert_eq!(
            renamed(&src, src.find("width").unwrap(), "w"),
            lines(&[
                "fn area(w: Integer) -> Integer => w",
                "fn main() -> Integer => area(w: 2)",
            ])
        );
    }

    /// 类型名出现在 Type 节点里（不是 Name 节点）：注解必须跟着改。
    #[test]
    fn renaming_a_type_rewrites_annotations() {
        let src = lines(&[
            "record User {",
            "    name: Text",
            "}",
            "fn f(u: User) -> List<User> => [u]",
        ]);
        assert_eq!(
            renamed(&src, src.find("User").unwrap(), "Person"),
            src.replace("User", "Person")
        );
    }

    /// 元组类型标注里的类型名也走 collect_type_spans：它递归进元组节点的 children，
    /// 所以形参与返回两处的 User 都要跟着改，半个都不许留。
    #[test]
    fn renaming_a_type_rewrites_tuple_annotations() {
        let src = lines(&[
            "record User {",
            "    name: Text",
            "}",
            "fn f(p: (User, Text)) -> (User, Text) => (p[0], p[1])",
        ]);
        assert_eq!(
            renamed(&src, src.find("User").unwrap(), "Person"),
            src.replace("User", "Person")
        );
    }

    /// map 字面量的键是**表达式**（{ id: 1 } 取变量 id 的值当键），所以它是真引用：
    /// 改名时必须一起改，但注释 / 字符串里的同名不动。
    #[test]
    fn a_bare_name_map_key_is_a_real_reference() {
        let src = lines(&[
            "fn main() {",
            "    let id = 5",
            "    let m: Map<Integer, Integer> = { id: 1 }",
            "    print(id)",
            "    print(m)",
            "}",
        ]);
        let result = renamed(&src, src.find("id = 5").unwrap(), "key");
        assert!(result.contains("{ key: 1 }"), "{result}");
        assert!(result.contains("print(key)"), "{result}");
    }

    /// 成员名（类型体里的字段 / 方法）**拒绝**，不给半个编辑。
    #[test]
    fn renaming_a_type_body_member_is_refused() {
        let src = lines(&[
            "record Todo {",
            "    title: Text",
            "}",
            "fn f(todo: Todo) -> Text => todo.title",
        ]);
        match rename_at(&src, src.find("title").unwrap(), "name") {
            Outcome::Rejected(message) => assert!(message.contains("成员"), "{message}"),
            other => panic!("成员改名必须拒绝，实际 {other:?}"),
        }
    }

    /// import 子句里的名字（`as math` 的别名）属于跨文件重命名：拒绝，不改半个。
    #[test]
    fn renaming_an_import_binding_is_refused() {
        let src = lines(&[
            "import demo.math as math show add, double",
            "fn main() -> Integer => add(1, 2)",
        ]);
        match rename_at(&src, src.find("as math").unwrap() + 3, "m") {
            Outcome::Rejected(message) => assert!(message.contains("import"), "{message}"),
            other => panic!("导入别名改名必须拒绝，实际 {other:?}"),
        }
    }

    /// 空白 / 注释上的光标：不可重命名（null），不是错误；改成同名是空编辑、不是错误。
    #[test]
    fn positions_without_a_symbol_are_not_renameable() {
        let src = lines(&["fn f() -> Integer => 1", "// f 只是注释", ""]);
        assert!(matches!(
            rename_at(&src, src.find("// f").unwrap() + 3, "g"),
            Outcome::NotRenameable
        ));
        assert!(matches!(
            rename_at(&src, src.len(), "g"),
            Outcome::NotRenameable
        ));
        match rename_at(&src, src.find("fn f").unwrap() + 3, "f") {
            Outcome::Edit(edit) => assert_eq!(apply(&src, &edit), src, "改成同名应当原样返回"),
            other => panic!("改成同名应当是空编辑，实际 {other:?}"),
        }
    }

    /// prepareRename：给出**名字本身**的区间与当前写法。
    #[test]
    fn prepare_rename_reports_the_identifier_range() {
        let src = lines(&["fn area() -> Integer => 1", "fn main() -> Integer => area()"]);
        let area = src.rfind("area").unwrap();
        let (line, character) = offset_position(&src, area);
        let uri = "file:///rename.henosis";
        let mut state = ServerState::default();
        state.docs.insert(uri.to_string(), src.clone());
        let params = json::parse(&format!(
            r#"{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":{line},"character":{character}}}}}"#
        ))
        .unwrap();
        let out = handle(
            "textDocument/prepareRename",
            &params,
            &mut state,
            Some(&Json::Num(1.0)),
        );
        let response = json::parse(&out[0]).expect("prepareRename 响应要是合法 JSON");
        let result = response.get("result").expect("响应必须带 result");
        assert_eq!(
            result.get("placeholder").and_then(|value| value.as_str()),
            Some("area"),
            "{result:?}"
        );
        let range = result.get("range").expect("prepareRename 必须带 range");
        let point = |side: &str| {
            let value = range.get(side).expect("range 要有起止");
            (
                value.get("line").and_then(|v| v.as_usize()).expect("缺 line"),
                value
                    .get("character")
                    .and_then(|v| v.as_usize())
                    .expect("缺 character"),
            )
        };
        assert_eq!(point("start"), (line, character), "起点必须落在名字上");
        assert_eq!(point("end"), (line, character + 4), "终点必须正好是名字之后");
    }

    /// initialize 必须声明 renameProvider（带 prepareProvider）。
    #[test]
    fn initialize_advertises_rename_with_prepare() {
        let mut state = ServerState::default();
        let params = json::parse("{}").unwrap();
        let out = handle("initialize", &params, &mut state, Some(&Json::Num(1.0)));
        let response = json::parse(&out[0]).expect("initialize 响应要是合法 JSON");
        let provider = response
            .get("result")
            .and_then(|result| result.get("capabilities"))
            .and_then(|capabilities| capabilities.get("renameProvider"))
            .expect("没声明 renameProvider");
        assert_eq!(
            provider.get("prepareProvider"),
            Some(&Json::Bool(true)),
            "{provider:?}"
        );
    }
}


#[cfg(test)]
mod document_highlight_tests {
    use super::*;

    /// 拼多行源码：避免在测试里写转义，字节位置也更好数。
    fn lines(items: &[&str]) -> String {
        let mut out = String::new();
        for item in items {
            out.push_str(item);
            out.push('\n');
        }
        out
    }

    type Range = (usize, usize, usize, usize);

    /// 走完整条 LSP 路径发一次 documentHighlight，返回所有 range。
    ///
    /// 顺带钉住形状：结果永远是数组（空也是 []，不是 null）、每条都带 range，
    /// 且 kind 落在 LSP 定义的 1/2/3 里（我们只报 1 Text，不猜读写）。
    fn highlights(state: &mut ServerState, uri: &str, text: &str, byte: usize) -> Vec<Range> {
        let (line, character) = offset_position(text, byte);
        let params = json::parse(&format!(
            r#"{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":{line},"character":{character}}}}}"#
        ))
        .unwrap();
        let out = handle(
            "textDocument/documentHighlight",
            &params,
            state,
            Some(&Json::Num(1.0)),
        );
        assert_eq!(out.len(), 1, "{out:?}");
        let response = json::parse(&out[0]).expect("documentHighlight 响应要是合法 JSON");
        let result = response.get("result").expect("响应必须带 result");
        assert!(
            matches!(result, Json::Arr(_)),
            "documentHighlight 的结果必须是数组（空也返回 []，不是 null）: {result:?}"
        );
        result
            .as_arr()
            .iter()
            .map(|item| {
                let kind = item
                    .get("kind")
                    .and_then(|value| value.as_num())
                    .expect("DocumentHighlight 必须带 kind");
                assert!(
                    (1.0..=3.0).contains(&kind),
                    "kind 必须是 1/2/3（Text/Read/Write），实际 {kind}"
                );
                assert_eq!(kind, HIGHLIGHT_KIND_TEXT, "只区分到 Text，不猜读写: {item:?}");
                let range = item.get("range").expect("DocumentHighlight 必须带 range");
                let point = |key: &str| {
                    let side = range.get(key).expect("range 必须有起止");
                    (
                        side.get("line").and_then(|v| v.as_usize()).expect("缺 line"),
                        side.get("character")
                            .and_then(|v| v.as_usize())
                            .expect("缺 character"),
                    )
                };
                let (start_line, start_character) = point("start");
                let (end_line, end_character) = point("end");
                (start_line, start_character, end_line, end_character)
            })
            .collect()
    }

    fn fresh_highlights(text: &str, byte: usize) -> Vec<Range> {
        let uri = "file:///highlight.henosis";
        let mut state = ServerState::default();
        state.docs.insert(uri.to_string(), text.to_string());
        highlights(&mut state, uri, text, byte)
    }

    /// 源码里字节 byte 处的名字对应的 LSP range。期望值这样算，避免手抄列号。
    fn span_at(text: &str, byte: usize, name: &str) -> Range {
        let (line, character) = offset_position(text, byte);
        let (end_line, end_character) = offset_position(text, byte + name.len());
        (line, character, end_line, end_character)
    }

    fn all_spans(text: &str, name: &str) -> Vec<Range> {
        text.match_indices(name)
            .map(|(byte, _)| span_at(text, byte, name))
            .collect()
    }

    /// 核心差异：highlight **包含声明**，而且没有 includeDeclaration 开关。
    ///
    /// 这条如果照 references 的默认逻辑写（不带声明）就会少一条 —— 规范里
    /// DocumentHighlight 的出现位置包含声明本身。
    #[test]
    fn highlights_include_the_declaration_without_any_switch() {
        let src = lines(&[
            "fn area(w: Integer, h: Integer) -> Integer => w * h",
            "fn main() {",
            "    let a = area(1, 2)",
            "    let b = area(3, 4)",
            "}",
        ]);
        let expected = all_spans(&src, "area");
        assert_eq!(expected.len(), 3, "{expected:?}");
        // 声明处查询
        assert_eq!(fresh_highlights(&src, src.find("area(").unwrap()), expected);
        // 引用处查询必须对称，且声明仍在里面
        assert_eq!(fresh_highlights(&src, src.find("area(3").unwrap()), expected);
    }

    /// 符号身份仍是**符号表下标**：同名不同作用域的 x 不能互相高亮。
    ///
    /// 复用 references 的定位，这条自然会过；一旦有人「按名字重写一份」就会红。
    #[test]
    fn same_name_in_another_function_is_not_highlighted() {
        let src = lines(&[
            "fn f() -> Integer {",
            "    let x = 1",
            "    x",
            "}",
            "fn g() -> Integer {",
            "    let x = 2",
            "    x",
            "}",
        ]);
        let f_decl = src.find("let x = 1").unwrap() + 4;
        let f_use = src.find("\n    x\n").unwrap() + 5;
        assert_eq!(
            fresh_highlights(&src, f_use),
            vec![span_at(&src, f_decl, "x"), span_at(&src, f_use, "x")]
        );
    }

    /// 成员名 / 空白 / 注释不产生高亮（返回空数组，不是 null）。
    ///
    /// todo.title 的成员名没有 Name 节点、resolve 不覆盖它 —— 不猜，
    /// 与 references 的既有裁决一致。
    #[test]
    fn member_names_and_non_symbols_highlight_nothing() {
        let src = lines(&[
            "record Todo {",
            "    title: Text",
            "}",
            "fn f(todo: Todo) -> Text => todo.title",
            "// title 只是注释",
        ]);
        assert!(fresh_highlights(&src, src.find("todo.title").unwrap() + 5).is_empty());
        assert!(fresh_highlights(&src, src.find("// title").unwrap() + 3).is_empty());
        assert!(fresh_highlights(&src, src.len()).is_empty());
    }

    /// 文档级分析缓存必须跟着**文本**走。
    ///
    /// 第二道保险：这里故意只改 docs、不调 didChange（也不清缓存），
    /// 如果缓存只按 uri 命中，就会拿旧 AST 解释新文本 —— 返回空的或错的位置。
    #[test]
    fn cached_analysis_follows_the_document_text() {
        let first = lines(&[
            "fn area() -> Integer => 1",
            "fn main() -> Integer => area()",
        ]);
        let second = lines(&[
            "fn size() -> Integer => 1",
            "fn area() -> Integer => 2",
            "fn main() -> Integer => size() + size()",
        ]);
        let uri = "file:///cache.henosis";
        let mut state = ServerState::default();
        state.docs.insert(uri.to_string(), first.clone());
        assert_eq!(
            highlights(&mut state, uri, &first, first.find("area()").unwrap()),
            all_spans(&first, "area")
        );
        // 换文本但**不**发 didChange：命中条件里的 source 比较必须拦住旧缓存。
        state.docs.insert(uri.to_string(), second.clone());
        assert_eq!(
            highlights(&mut state, uri, &second, second.find("size()").unwrap()),
            vec![
                span_at(&second, second.find("size()").unwrap(), "size"),
                span_at(&second, second.find("size() + size").unwrap(), "size"),
                span_at(&second, second.rfind("size()").unwrap(), "size"),
            ],
            "换了文本就得重新解析（旧缓存会把 size 认成没有声明）"
        );
    }

    /// initialize 必须声明 documentHighlightProvider。
    #[test]
    fn initialize_advertises_document_highlight() {
        let mut state = ServerState::default();
        let params = json::parse("{}").unwrap();
        let out = handle("initialize", &params, &mut state, Some(&Json::Num(1.0)));
        let response = json::parse(&out[0]).expect("initialize 响应要是合法 JSON");
        let provider = response
            .get("result")
            .and_then(|result| result.get("capabilities"))
            .and_then(|capabilities| capabilities.get("documentHighlightProvider"));
        assert_eq!(provider, Some(&Json::Bool(true)), "{provider:?}");
    }
}

#[cfg(test)]
mod type_definition_tests {
    use super::*;

    fn lines(items: &[&str]) -> String {
        let mut out = String::new();
        for item in items {
            out.push_str(item);
            out.push('\n');
        }
        out
    }

    type Range = (usize, usize, usize, usize);

    /// 走完整条 LSP 路径发一次 typeDefinition；None 表示服务端返回 null。
    fn typedef(text: &str, byte: usize) -> Option<Range> {
        let (line, character) = offset_position(text, byte);
        let uri = "file:///typedef.henosis";
        let mut state = ServerState::default();
        state.docs.insert(uri.to_string(), text.to_string());
        let params = json::parse(&format!(
            r#"{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":{line},"character":{character}}}}}"#
        ))
        .unwrap();
        let out = handle(
            "textDocument/typeDefinition",
            &params,
            &mut state,
            Some(&Json::Num(1.0)),
        );
        assert_eq!(out.len(), 1, "{out:?}");
        let response = json::parse(&out[0]).expect("typeDefinition 响应要是合法 JSON");
        let result = response.get("result").expect("响应必须带 result");
        if matches!(result, Json::Null) {
            return None;
        }
        let range = result.get("range").expect("Location 必须带 range");
        let point = |key: &str| {
            let side = range.get(key).expect("range 必须有起止");
            (
                side.get("line").and_then(|v| v.as_usize()).expect("缺 line"),
                side.get("character")
                    .and_then(|v| v.as_usize())
                    .expect("缺 character"),
            )
        };
        let (start_line, start_character) = point("start");
        let (end_line, end_character) = point("end");
        Some((start_line, start_character, end_line, end_character))
    }

    fn span_at(text: &str, byte: usize, name: &str) -> Range {
        let (line, character) = offset_position(text, byte);
        let (end_line, end_character) = offset_position(text, byte + name.len());
        (line, character, end_line, end_character)
    }

    /// 主场景：绑定 ada 的推断类型是 User → 跳到 record User 的声明。
    #[test]
    fn jumps_from_a_binding_to_its_record_declaration() {
        let src = lines(&[
            "record User {",
            "    name: Text",
            "}",
            "",
            "fn main() {",
            "    let ada = User(name: \"ada\")",
            "    print(ada)",
            "}",
        ]);
        let record = src.find("record User").unwrap() + "record ".len();
        let ada = src.find("let ada").unwrap() + "let ".len();
        assert_eq!(
            typedef(&src, ada),
            Some(span_at(&src, record, "User")),
            "ada 的类型是 User，要跳到 record User"
        );
    }

    /// 光标就在类型注解上（let u: User）—— 那个名字本身就是答案，
    /// 走 definition 同一条符号表查询。
    #[test]
    fn jumps_from_the_annotation_name_itself() {
        let src = lines(&[
            "record User {",
            "    name: Text",
            "}",
            "",
            "fn main() {",
            "    let u: User = User(name: \"u\")",
            "    print(u)",
            "}",
        ]);
        let record = src.find("record User").unwrap() + "record ".len();
        let annotation = src.find(": User").unwrap() + 2;
        assert_eq!(typedef(&src, annotation), Some(span_at(&src, record, "User")));
    }

    /// 元组类型标注里的具名类型同样能跳到声明：光标落在 (User, Text) 的 User 上。
    #[test]
    fn jumps_from_a_type_inside_a_tuple_annotation() {
        let src = lines(&[
            "record User {",
            "    name: Text",
            "}",
            "",
            "fn f(p: (User, Text)) -> Integer => 0",
        ]);
        let record = src.find("record User").unwrap() + "record ".len();
        let inside = src.find("(User").unwrap() + 1;
        assert_eq!(typedef(&src, inside), Some(span_at(&src, record, "User")));
    }

    /// 泛型：List<Integer> 的基础类型是内建 List，**没有声明可跳 → null**。
    ///
    /// 关键是不许「取到 User 就跳」：List<User> 的 List 仍无声明，
    /// 猜一个 User 或随便一个位置都比 null 更糟。
    #[test]
    fn builtin_generic_types_have_no_declaration_to_jump_to() {
        let src = lines(&[
            "record User {",
            "    name: Text",
            "}",
            "",
            "fn main() {",
            "    let xs: List<Integer> = [1, 2]",
            "    let us: List<User> = []",
            "    let m: Map<Text, Integer> = { \"k\": 1 }",
            "    print(xs)",
            "    print(us)",
            "    print(m)",
            "}",
        ]);
        for needle in ["let xs", "let us", "let m"] {
            let byte = src.find(needle).unwrap() + "let ".len();
            assert_eq!(typedef(&src, byte), None, "{needle}：内建泛型没有类型声明");
        }
        // 反向对照：List<User> 里的 User 本身**有**声明，光标在它上面必须跳得到。
        let record = src.find("record User").unwrap() + "record ".len();
        let user_arg = src.find("List<User>").unwrap() + "List<".len();
        assert_eq!(typedef(&src, user_arg), Some(span_at(&src, record, "User")));
    }

    /// 单独一条 Integer 注解、空白处、注释里：都没有类型声明可跳。
    #[test]
    fn scalar_annotations_and_non_symbols_return_null() {
        let src = lines(&[
            "fn main() {",
            "    let n: Integer = 1",
            "    // Integer 只是注释",
            "    print(n)",
            "}",
        ]);
        assert_eq!(typedef(&src, src.find("let n").unwrap() + "let ".len()), None);
        assert_eq!(typedef(&src, src.find("Integer").unwrap()), None);
        assert_eq!(typedef(&src, src.find("// Integer").unwrap() + 3), None);
        assert_eq!(typedef(&src, src.len()), None);
    }

    /// record 与 class 两种类型声明都能从注解处直接命中（不经类型推断）。
    ///
    /// 注意：`type X = A | B` 的**别名本身**目前没有进符号表（documentSymbol / hover
    /// 也看不到它），这是既有缺口，不在本能力里另造一套类型索引。
    #[test]
    fn record_and_class_declarations_are_reachable_from_annotations() {
        let src = lines(&[
            "record User { name: Text }",
            "class Hero(u: User) { fn realname() -> Text => u.name }",
            "",
            "fn make(h: Hero) -> Hero => h",
            "",
            "fn main() {",
            "    let u: User = User(name: \"a\")",
            "    print(u)",
            "}",
        ]);
        let user_decl = src.find("record User").unwrap() + "record ".len();
        let param = src.find("(u: User)").unwrap() + "(u: ".len();
        assert_eq!(typedef(&src, param), Some(span_at(&src, user_decl, "User")));
        let hero_decl = src.find("class Hero").unwrap() + "class ".len();
        let hero_param = src.find("make(h: Hero)").unwrap() + "make(h: ".len();
        assert_eq!(typedef(&src, hero_param), Some(span_at(&src, hero_decl, "Hero")));
        let hero_return = src.find("-> Hero").unwrap() + 3;
        assert_eq!(typedef(&src, hero_return), Some(span_at(&src, hero_decl, "Hero")));
    }

    /// initialize 必须声明 typeDefinitionProvider。
    #[test]
    fn initialize_advertises_type_definition() {
        let mut state = ServerState::default();
        let params = json::parse("{}").unwrap();
        let out = handle("initialize", &params, &mut state, Some(&Json::Num(1.0)));
        let response = json::parse(&out[0]).expect("initialize 响应要是合法 JSON");
        let provider = response
            .get("result")
            .and_then(|result| result.get("capabilities"))
            .and_then(|capabilities| capabilities.get("typeDefinitionProvider"));
        assert_eq!(provider, Some(&Json::Bool(true)), "{provider:?}");
    }
}

#[cfg(test)]
mod call_typer_cache_tests {
    use super::*;

    fn lines(items: &[&str]) -> String {
        let mut out = String::new();
        for item in items {
            out.push_str(item);
            out.push('\n');
        }
        out
    }

    /// 走完整条 LSP 路径发一次 hover，取回 Markdown 正文。
    fn hover_markdown(state: &mut ServerState, uri: &str, text: &str, byte: usize) -> String {
        let (line, character) = offset_position(text, byte);
        let params = json::parse(&format!(
            r#"{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":{line},"character":{character}}}}}"#
        ))
        .expect("hover 参数要是合法 JSON");
        let out = handle("textDocument/hover", &params, state, Some(&Json::Num(1.0)));
        assert_eq!(out.len(), 1, "{out:?}");
        let response = json::parse(&out[0]).expect("hover 响应要是合法 JSON");
        response
            .get("result")
            .and_then(|result| result.get("contents"))
            .and_then(|contents| contents.get("value"))
            .and_then(|value| value.as_str())
            .unwrap_or("<null> 或没有 value 字段")
            .to_string()
    }

    /// 元组标注的 hover 显示用户能写出来的形态 `(Integer, Text)`，
    /// 而不是 symbols 的泛型渲染 `<Integer, Text>`。
    #[test]
    fn tuple_annotation_hover_shows_the_source_syntax() {
        let text = "let t: (Integer, Text) = (1, \"a\")\nprint(t)\n";
        let mut state = ServerState::default();
        let uri = "file:///tuple.henosis";
        state.docs.insert(uri.to_string(), text.to_string());
        let markdown = hover_markdown(&mut state, uri, text, text.find("t: ").unwrap());
        assert!(markdown.contains("(Integer, Text)"), "{markdown}");
        assert!(!markdown.contains("<Integer, Text>"), "{markdown}");
    }

    /// 文档级缓存的 `CallTyper` 必须跟着**文本**走，而不只是 AST 跟着走。
    ///
    /// 这里故意只改 `docs`、不发 didChange（也不清缓存）：命中条件是 source 逐字比较，
    /// 它保证 AST / 符号表 / 类型环境三者**同时**换新。只让 AST 换新、类型环境停在旧文本上，
    /// 正是本阶段要防的那一类 bug——形参 `x` 的类型只能从调用点回填，
    /// 旧环境会把 `echo("s")` 说成 `Integer`。
    #[test]
    fn cached_call_typer_follows_the_document_text() {
        let first = lines(&[
            "fn echo(x) -> Text => x",
            "fn main() -> Text {",
            "    let v = echo(1)",
            "    v",
            "}",
        ]);
        let second = lines(&[
            "fn echo(x) -> Text => x",
            "fn main() -> Text {",
            "    let v = echo(\"s\")",
            "    v",
            "}",
        ]);
        let uri = "file:///call-typer.henosis";
        let mut state = ServerState::default();
        state.docs.insert(uri.to_string(), first.clone());
        let byte = first.find("=> x").expect("语料里有 => x") + 3;
        assert!(
            hover_markdown(&mut state, uri, &first, byte).contains("推断类型：`Integer`"),
            "调用点是 echo(1)，形参该推成 Integer"
        );
        // 换文本但**不**发 didChange：缓存必须自己发现文本变了。
        state.docs.insert(uri.to_string(), second.clone());
        let after = hover_markdown(&mut state, uri, &second, byte);
        assert!(
            after.contains("推断类型：`Text`"),
            "换了文本就得重新推类型，实际：{after}"
        );
        assert!(
            !after.contains("推断类型：`Integer`"),
            "旧类型没被换掉：缓存的 CallTyper 没跟着 source 失效：{after}"
        );
    }
}




#[cfg(test)]
mod pipe_lsp_tests {
    use super::*;

    fn hover_md(state: &mut ServerState, uri: &str, text: &str, byte: usize) -> String {
        let (line, character) = offset_position(text, byte);
        let params = json::parse(&format!(
            r#"{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":{line},"character":{character}}}}}"#
        ))
        .expect("hover 参数要是合法 JSON");
        let out = handle("textDocument/hover", &params, state, Some(&Json::Num(1.0)));
        let response = json::parse(&out[0]).expect("hover 响应要是合法 JSON");
        response
            .get("result")
            .and_then(|result| result.get("contents"))
            .and_then(|contents| contents.get("value"))
            .and_then(|value| value.as_str())
            .unwrap_or("<null>")
            .to_string()
    }

    #[test]
    fn pipe_diagnostics_use_pipe_target_and_keep_view_reserved() {
        assert!(diagnostics_for("fn twice(x: Integer) -> Integer => x * 2\nprint(5 |> twice)\n").is_empty());
        let items = diagnostics_for("fn twice(x: Integer) -> Integer => x * 2\nprint(5 |> 1)\n");
        assert!(items.iter().any(|d| d.get("code").and_then(|c| c.as_str()) == Some("E-PIPE-TARGET")), "{items:?}");
        assert!(!items.iter().any(|d| d.get("code").and_then(|c| c.as_str()) == Some("E-RESERVED")), "{items:?}");
        let view = diagnostics_for("view X(a: Integer) {\n    heading \"x\"\n}\n");
        assert!(view.iter().any(|d| d.get("code").and_then(|c| c.as_str()) == Some("E-RESERVED")), "{view:?}");
    }

    #[test]
    fn pipe_hover_reports_final_type_and_rhs_signature() {
        let text = "fn twice(x: Integer) -> Integer => x * 2\nprint(5 |> twice)\n";
        let uri = "file:///pipe-hover.henosis";
        let mut state = ServerState::default();
        state.docs.insert(uri.to_string(), text.to_string());
        let rhs = text.rfind("twice").unwrap();
        let md = hover_md(&mut state, uri, text, rhs);
        assert!(md.contains("推断类型：`Integer`"), "RHS 名字 hover 要给最终结果类型：{md}");
        assert!(md.contains("twice"), "RHS 名字 hover 要给目标签名：{md}");
        let op = text.find("|>").unwrap();
        let md = hover_md(&mut state, uri, text, op);
        assert!(md.contains("Integer"), "整条管道上的 hover 要给最终结果类型：{md}");
    }

    #[test]
    fn pipe_definition_jumps_to_rhs_function_declaration() {
        let text = "fn twice(x: Integer) -> Integer => x * 2\nprint(5 |> twice)\n";
        let uri = "file:///pipe-def.henosis";
        let mut state = ServerState::default();
        state.docs.insert(uri.to_string(), text.to_string());
        let byte = text.rfind("twice").unwrap();
        let (line, character) = offset_position(text, byte);
        let params = json::parse(&format!(
            r#"{{"textDocument":{{"uri":"{uri}"}},"position":{{"line":{line},"character":{character}}}}}"#
        ))
        .unwrap();
        let out = handle("textDocument/definition", &params, &mut state, Some(&Json::Num(2.0)));
        let response = json::parse(&out[0]).expect("definition 响应要是合法 JSON");
        let result = response.get("result").expect("缺 result");
        assert_eq!(
            result.get("uri").and_then(|value| value.as_str()),
            Some(uri),
            "{result:?}"
        );
        let start = result.get("range").and_then(|range| range.get("start")).expect("缺 range.start");
        assert_eq!(start.get("line").and_then(|value| value.as_usize()), Some(0), "{result:?}");
        assert_eq!(
            start.get("character").and_then(|value| value.as_usize()),
            Some(3),
            "\"fn twice\" 的名字从第 3 列开始：{result:?}"
        );
    }
}
