//! 面向编辑器的检查输出：把语义检查、符号查重与少量风格规则合成统一诊断。

use crate::lexer::TokenKind;
use crate::parser::{Node, NodeKind, parse};
use crate::symbols::{SymbolTable, collect, resolve};
use crate::check;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub line: usize,
    pub column: usize,
    pub length: usize,
    pub severity: Severity,
    pub code: &'static str,
    pub message: String,
}

pub fn lint(src: &str) -> Vec<Diagnostic> {
    lint_with_path(src, None)
}

/// 带文件路径的检查：额外解析 import（需要项目位置）。
pub fn lint_with_path(src: &str, path: Option<&std::path::Path>) -> Vec<Diagnostic> {
    let parsed = parse(src);
    let mut out = Vec::new();

    // 1. 语法错误优先，其余检查在语法树不完整时没有意义
    for diag in &parsed.diags {
        out.push(Diagnostic {
            line: line_of(src, diag.start),
            column: column_of(src, diag.start),
            length: diag.end.saturating_sub(diag.start).max(1),
            severity: Severity::Error,
            // 错误码由 parser 给（`E-SYNTAX` / `E-UNKNOWN-KEYWORD`…），与 `check` /
            // `run` / `build` 印的是同一个字符串——同一条规则只有一份命名。
            code: diag.code,
            message: diag.message.clone(),
        });
    }
    if !out.is_empty() {
        return out;
    }

    let table = collect(&parsed.root);

    // 2. 语义检查
    //
    // 元组类型标注的误用（元素类型不符、元数不符）也走这一条：逐位置比较的唯一
    // 事实源是 check 的 Vty::Tuple 臂，lint 不再复制第二套规则（两层各报一遍
    // 同一条错，用户会在编辑器里看到两条重复的下划线）。
    //
    // 边界声明（ADR 0043）是**例外**：`E-FFI-*` 是 ADR 定死的稳定码，脚本与编辑器按码
    // 分诊；落成聚合值 `check` 等于把码丢掉（`henosis lint` 只印 `[check]`）。
    // 所以 FFI 家族原样透出真实码，其余语义错误仍是聚合值——`lsp.rs` 靠 `check`
    // 认出「lint 转手的粗粒度副本」并丢弃，改这里要同步 `lsp::diagnostics_for`。
    let mut ffi_spans: Vec<(usize, usize)> = Vec::new();
    let mut check_diags: Vec<(usize, usize, Option<&'static str>, String)> = Vec::new();
    for error in check::check(&parsed.root, &table) {
        // 位置走 `CheckError::byte_range`——token 下标 → 字节区间只有这一份换算，
        // LSP 也用同一条。长度必须是**真实宽度**（以前固定 1 字符）：否则终端与
        // `--json` 只能指出「从哪开始」，看不出错覆盖了多大范围。
        let (start_byte, end_byte) = error.byte_range(&parsed.tokens);
        let code = error.code.as_str();
        let ffi = code.starts_with("E-FFI-");
        if ffi {
            ffi_spans.push((start_byte, end_byte));
        }
        check_diags.push((start_byte, end_byte, ffi.then_some(code), error.message));
    }
    for (start_byte, end_byte, ffi_code, message) in check_diags {
        // 同一区间上已经有更具体的 `E-FFI-*` 时，不再补一条泛化诊断：
        // `extern fn f()`（漏写返回类型）同时命中 `E-FFI-SIGNATURE` 与 `E-RETURN-TYPE`，
        // 两条区间完全相同，编辑器里是两个重叠的下划线。只说更具体的那条。
        if ffi_code.is_none()
            && ffi_spans
                .iter()
                .any(|(start, end)| *start == start_byte && *end == end_byte)
        {
            continue;
        }
        out.push(Diagnostic {
            line: line_of(src, start_byte),
            column: column_of(src, start_byte),
            length: span_length(src, start_byte, end_byte),
            severity: Severity::Error,
            code: ffi_code.unwrap_or("check"),
            message,
        });
    }

    // 2.5 定长列表段修饰符（0038）：只剩**结构错误**。
    //
    // 「重复修饰符」在顺序执行模型下是合法的（后者覆盖前者），parser 已不再产出
    // 那条错误；「filled 多余」也不再存在——`filled` 永远全填，永远不越界。
    // 越界判据是「这一次写入是否超过容量」，而容量可能是运行期值，
    // 所以那条检查落在**运行期**（解释器与两个后端生成带行号的报错），不在 lint。
    //
    // parser 不把结构错误做成 diags（`try_parse_expr` 会因「解析期间新增诊断」整体
    // 回滚，整条 `let` 退化成不透明声明），而是把错误原文写进 ListFill 的 text 标记；
    // 这里翻成正常诊断，下降 / 解释器也从同一个标记拒绝——三处同一条事实源。
    fn walk_list_fills<'a>(node: &'a Node, out: &mut Vec<&'a Node>) {
        if node.kind == NodeKind::ListFill {
            out.push(node);
        }
        for child in &node.children {
            walk_list_fills(child, out);
        }
    }
    let mut list_fills = Vec::new();
    walk_list_fills(&parsed.root, &mut list_fills);
    for node in list_fills {
        let Some(message) = crate::parser::list_fill_error(node) else {
            continue;
        };
        let byte = parsed.tokens.get(node.start).map(|t| t.start).unwrap_or(0);
        out.push(Diagnostic {
            line: line_of(src, byte),
            column: column_of(src, byte),
            length: 2,
            severity: Severity::Error,
            code: "list-segment",
            message: message.to_string(),
        });
    }

    // 2.6 分区循环头的 `timeout:` 误用（0031 D6）。
    //
    // `timeout` 是**上下文词**，只有紧跟 `parts` 且带冒号时才被 parser 认成超时预算。
    // 写错位置时 parser 不报错，而是把那一行当成**循环体**（`ExprStmt` fallback）——
    // 循环照跑、却没有任何超时保护。这类「看起来生效、实际没生效」必须给提示。
    //
    // 这条提示同时**豁免**同位置的语法兜底（见文末第 13 节）：那一行的兜底正是
    // 「被当成循环体」的证据，0031 D6 定的处置是 Warning、不拒绝，所以不能再补一条
    // Error——否则文档写的行为（循环照跑 + 一条警告）就被这条兜底推翻了。
    let mut covered_by_timeout_warning: Vec<usize> = Vec::new();
    {
        /// `for` 后面第一条循环体语句（块或单语句，与 eval / check 同一取法）。
        fn first_body(node: &Node) -> Option<&Node> {
            node.children
                .iter()
                .find(|c| matches!(c.kind, NodeKind::Block | NodeKind::ExprStmt))
        }
        fn walk_timeout_misuse(node: &Node, src: &str, tokens: &[crate::lexer::Token], out: &mut Vec<(usize, String)>) {
            if node.kind == NodeKind::For {
                let partition = node
                    .children
                    .iter()
                    .filter(|c| c.kind == NodeKind::ForClause)
                    .flat_map(|c| c.children.iter())
                    .find(|c| c.kind == NodeKind::Partition);
                if let Some(body) = first_body(node) {
                    let is_timeout = tokens
                        .get(body.start)
                        .is_some_and(|t| t.kind == TokenKind::Ident && t.text(src) == "timeout");
                    if is_timeout {
                        let next = tokens.get(body.start + 1);
                        let colon =
                            next.is_some_and(|t| t.kind == TokenKind::Punct && t.text(src) == ":");
                        let ident = next.is_some_and(|t| t.kind == TokenKind::Ident);
                        let message = if partition.is_none() {
                            // `for x in E timeout: d { … }`：根本没有分区
                            colon.then_some(
                                "`timeout:` 只能写在分区循环头（`for … with N parts timeout: Duration.…`，见 0031 D6）：这里没有 `with N parts`，这一行会被当成循环体，而不是超时预算",
                            )
                        } else {
                            // `for … with N parts timeout d`：漏了冒号
                            ident.then_some(
                                "分区循环的 `timeout` 之后必须紧跟 `:`（0031 D6）：`with N parts timeout: Duration.…`；缺冒号时这一行会被当成循环体，超时预算不会生效",
                            )
                        };
                        if let Some(message) = message {
                            out.push((body.start, message.to_string()));
                        }
                    }
                }
            }
            for child in &node.children {
                walk_timeout_misuse(child, src, tokens, out);
            }
        }
        let mut misuses = Vec::new();
        walk_timeout_misuse(&parsed.root, src, &parsed.tokens, &mut misuses);
        for (token_index, message) in misuses {
            covered_by_timeout_warning.push(token_index);
            let byte = parsed.tokens.get(token_index).map(|t| t.start).unwrap_or(0);
            out.push(Diagnostic {
                line: line_of(src, byte),
                column: column_of(src, byte),
                length: 7,
                severity: Severity::Warning,
                code: "partition/timeout",
                message,
            });
        }
    }

    // 3. 重复定义
    for symbol in &table.duplicates {
        let byte = parsed.tokens.get(symbol.start).map(|t| t.start).unwrap_or(0);
        out.push(Diagnostic {
            line: line_of(src, byte),
            column: column_of(src, byte),
            length: symbol.name.chars().count(),
            severity: Severity::Error,
            code: "duplicate-definition",
            message: format!("{} {} 重复定义", symbol.kind, symbol.name),
        });
    }

    // 3.5 模块解析：import 的目标必须存在
    if let Some(path) = path {
        match crate::modules::Resolver::try_for_file(path) {
            Err(error) => out.push(Diagnostic {
                line: 1,
                column: 1,
                length: 1,
                severity: Severity::Error,
                code: "manifest-error",
                message: error,
            }),
            Ok(resolver) => {
                for node in &parsed.root.children {
                    if node.kind != NodeKind::Import {
                        continue;
                    }
                    let Some(module) = crate::modules::module_path_of(node) else {
                        continue;
                    };
                    if let Err(error) = resolver.resolve(path, &module) {
                        let byte = parsed.tokens.get(node.start).map(|t| t.start).unwrap_or(0);
                        // 标准库尚未提供时按警告处理：语法合法，缺的是实现
                        let std_module = module.starts_with("@std/") || module.starts_with("@extra/");
                        out.push(Diagnostic {
                            line: line_of(src, byte),
                            column: column_of(src, byte),
                            length: 6,
                            severity: if std_module { Severity::Warning } else { Severity::Error },
                            code: "module-not-found",
                            message: error,
                        });
                    }
                }
            }
        }
    }

    // 4. 命名约定：类型声明用 PascalCase
    for node in &parsed.root.children {
        if matches!(
            node.kind,
            NodeKind::Class | NodeKind::Record | NodeKind::Interface | NodeKind::Test
        ) {
            if let Some(name) = &node.text {
                if node.kind != NodeKind::Test
                    && !name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                {
                    let byte = parsed.tokens.get(node.start).map(|t| t.start).unwrap_or(0);
                    out.push(Diagnostic {
                        line: line_of(src, byte),
                        column: column_of(src, byte),
                        length: name.chars().count(),
                        severity: Severity::Warning,
                        code: "naming/type",
                        message: format!("类型名 {name} 应使用 PascalCase"),
                    });
                }
            }
        }
    }

    // 5. 未使用的绑定（近似：名字从未出现在任何解析结果里）
    let resolution = resolve(&parsed.root, &table);
    let mut used: std::collections::HashSet<String> =
        resolution.resolved.iter().map(|r| r.name.clone()).collect();
    // 字符串插值里的名字不会被解析成 Name 节点，这里补上
    for token in &parsed.tokens {
        let slice = &src[token.start.min(src.len())..token.end.min(src.len())];
        if !slice.starts_with('"') {
            continue;
        }
        let mut rest = slice;
        while let Some(open) = rest.find('{') {
            let Some(close) = rest[open..].find('}') else { break };
            let inner = &rest[open + 1..open + close];
            for part in inner.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')) {
                if !part.is_empty() && part.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
                    used.insert(part.to_string());
                }
            }
            rest = &rest[open + close + 1..];
        }
    }
    fn collect_decls<'a>(node: &'a Node, out: &mut Vec<&'a Node>) {
        if node.kind == NodeKind::Decl {
            out.push(node);
        }
        for child in &node.children {
            collect_decls(child, out);
        }
    }
    let mut decls = Vec::new();
    collect_decls(&parsed.root, &mut decls);
    for node in decls {
        if node.kind == NodeKind::Decl {
            // 解构声明 `var (a, b) = …` 的每个名字都是独立绑定（见 0004「元组」）：
            // 与普通 `let a` 一样，没被用到就报 unused-variable。
            if node.text.is_none() {
                let mut names = Vec::new();
                for child in &node.children {
                    if child.kind == NodeKind::Pattern {
                        crate::check::pattern_names(child, &mut names);
                    }
                }
                for (name, start) in names {
                    if used.contains(name.as_str()) || name.starts_with('_') {
                        continue;
                    }
                    let byte = parsed.tokens.get(start).map(|t| t.start).unwrap_or(0);
                    out.push(Diagnostic {
                        line: line_of(src, byte),
                        column: column_of(src, byte),
                        length: name.chars().count(),
                        severity: Severity::Warning,
                        code: "unused-variable",
                        message: format!("{name} 定义后未使用"),
                    });
                }
                continue;
            }
            if let Some(name) = &node.text {
                if !used.contains(name.as_str()) && !name.starts_with('_') {
                    let byte = parsed.tokens.get(node.start).map(|t| t.start).unwrap_or(0);
                    out.push(Diagnostic {
                        line: line_of(src, byte),
                        column: column_of(src, byte),
                        length: name.chars().count(),
                        severity: Severity::Warning,
                        code: "unused-variable",
                        message: format!("{name} 定义后未使用"),
                    });
                }
            }
        }
    }

    // 6. 模块卫生：被导入的模块不应有顶层副作用。
    //    判据是"声明了 namespace"——入口文件按 0021 属于全局命名空间。
    let is_library_module = crate::modules::namespace_of(&parsed.root).is_some();
    if is_library_module {
        for item in &parsed.root.children {
            if matches!(
                item.kind,
                NodeKind::Fn
                    | NodeKind::Record
                    | NodeKind::Class
                    | NodeKind::Interface
                    | NodeKind::TypeAlias
                    | NodeKind::Import
                    | NodeKind::Namespace
                    | NodeKind::Using
                    | NodeKind::Test
                    | NodeKind::Extend
            ) {
                continue;
            }
            let byte = parsed.tokens.get(item.start).map(|t| t.start).unwrap_or(0);
            out.push(Diagnostic {
                line: line_of(src, byte),
                column: column_of(src, byte),
                length: 1,
                severity: Severity::Warning,
                code: "module-top-level-side-effect",
                message: "被导入的模块不应在顶层执行语句（解释器不会执行它们）".into(),
            });
        }
    }

    // 7. 命名空间的最后一段必须与文件名一致（0021）
    if let Some(path) = path {
        if let Some(declared) = crate::modules::namespace_of(&parsed.root) {
            let stem = path
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            let last = declared.rsplit('.').next().unwrap_or("").to_string();
            if last != stem {
                let byte = parsed
                    .root
                    .children
                    .iter()
                    .find(|c| c.kind == NodeKind::Namespace)
                    .and_then(|c| parsed.tokens.get(c.start))
                    .map(|t| t.start)
                    .unwrap_or(0);
                out.push(Diagnostic {
                    line: line_of(src, byte),
                    column: column_of(src, byte),
                    length: 1,
                    severity: Severity::Warning,
                    code: "namespace/path-mismatch",
                    message: format!(
                        "命名空间 {declared} 的最后一段应为文件名 {stem}"
                    ),
                });
            }
        }
    }

    // 8. 表达式层 `then` 的右侧：`A then B ≡ { let __t = A; B; __t }`，右侧的值
    //    一律被丢弃，只剩副作用（0028「二·补」）。右侧没有副作用 ⇒ B 完全冗余。
    //    左侧不警告：模型 L 下它总是被当作值用（`print(a then a.clone())` 合法）。
    //    语句层的 `then` 在解析器里已经变成隐式块，不是 `NodeKind::Then`，
    //    所以这里天然只覆盖表达式层。
    fn collect_then<'a>(node: &'a Node, out: &mut Vec<&'a Node>) {
        if node.kind == NodeKind::Then {
            out.push(node);
        }
        for child in &node.children {
            collect_then(child, out);
        }
    }
    let mut thens = Vec::new();
    collect_then(&parsed.root, &mut thens);
    for node in thens {
        let Some(right) = node.children.get(1) else {
            continue;
        };
        if !is_side_effect_free(right) {
            continue;
        }
        let byte = parsed.tokens.get(right.start).map(|t| t.start).unwrap_or(0);
        out.push(Diagnostic {
            line: line_of(src, byte),
            column: column_of(src, byte),
            length: 1,
            severity: Severity::Warning,
            code: "then/discarded-value",
            message: "then 右侧没有副作用，它的值也被丢弃，是冗余的".into(),
        });
    }

    // 9. 分区循环的跨段共享写（0031 D7.3）。
    //    禁止：对**外层**变量的赋值、以及对非分区序号下标的写入——
    //    这些在顺序执行下「看起来对」，一旦真并行就会静默给出错误结果。
    //    允许：以分区序号索引的写入（sum[i] = …，0005:85 的正规带出方式）、
    //    Cell 的 jump / advance（不是赋值语句，天然不会被这里扫到）、
    //    段内自己声明的局部变量。
    //
    // 0031:390 另有一条「分区循环内的输出顺序不作保证（`--jobs>1` 时 `print` 交错）」——
    // **这里有意不做**，因为它的适用条件 `lint` 根本拿不到：
    //
    // - 前提是 `--jobs>1`，而 `lint` 只有源码、没有 CLI 上下文；并行度不在语法树里，
    //   也不在 `henosis.toml` 里（0031 把默认值钉成 1）。硬做成「只要用了分区循环就提示」等于
    //   对每个走默认顺序执行的程序都说「输出顺序不作保证」——与事实相反，是假警报。
    // - 它会立刻打破 lint 基线：`examples/runnable/37-loop-control.henosis:17` 就是分区循环，
    //   加一条就从 3 条变 4 条，而基线（3 条 `comptime/cache-shared`）被 AGENTS.md §七钉住。
    //
    // 现阶段这条提醒写在 `henosis run --help`（RUN_USAGE）里：那里知道 `--jobs` 的语义。
    // P2 执行器落地、`--jobs` 真的可大于 1 之后，正确的落点是**运行期**在首段启动时提示一次
    // （只有那时才知道并行度是否 > 1），而不是编译期的 lint。
    for (start, message) in partition_shared_writes(&parsed.root) {
        let byte = parsed.tokens.get(start).map(|t| t.start).unwrap_or(0);
        out.push(Diagnostic {
            line: line_of(src, byte),
            column: column_of(src, byte),
            length: 1,
            severity: Severity::Error,
            code: "partition/shared-write",
            message,
        });
    }

    // 10. switch 分支的可达性：irrefutable 模式之后的分支永远走不到。
    //
    // 「irrefutable」的判据是 lower.rs 的 lower_pattern 三分类（见
    // unreachable_switch_arms），不在这里另立一套：`_` 与裸名字绑定
    // （`x => ...`）永远匹配，PascalCase 是 union 变体名、仍然可失败。
    // 解释器与两个后端都按「首个命中」求值，所以后面的分支是确定的死代码。
    for (start, end, message) in unreachable_switch_arms(&parsed.root) {
        let byte = parsed.tokens.get(start).map(|t| t.start).unwrap_or(0);
        let end_byte = if end > start {
            parsed.tokens.get(end - 1).map(|t| t.end).unwrap_or(byte + 1)
        } else {
            byte + 1
        };
        out.push(Diagnostic {
            line: line_of(src, byte),
            column: column_of(src, byte),
            length: end_byte.saturating_sub(byte).max(1),
            severity: Severity::Warning,
            code: "switch/unreachable-arm",
            message,
        });
    }

    // 11. `comptime` 块的缓存键不含实参、也不含调用上下文（0036 D4）。
    //
    // 同一个 comptime 节点只在**首次**求值时算出值，之后每次执行都复用第一次的结果；
    // 块里若引用了形参或外层可变变量，换个实参 / 变量换了值都不会重算——这是 D4
    // 的必然推论（不是缺陷），但它是用户可见的陷阱，ADR 0036 §D4 提议 lint 提示。
    //
    // 判据复用 symbols 的解析结果，不另立一套名字解析：
    //   - 引用解析到的符号 `kind == "param"` ⇒ 形参；
    //   - `kind == "binding"` 且声明处首 token 是 `var` ⇒ 可变绑定
    //     （`Symbol::start` 就是声明关键字 token，见 symbols::decl_name_byte 的文档）；
    //   - 以上都不命中、但该名字在**数据流**上是脏的（`let y = n * 2` 里的 `y`）
    //     ⇒ 间接依赖。脏表按语句顺序维护，`var` 恒脏、`let` 看初值。
    // 块内自己声明的名字（lambda 形参、局部 `var`）的声明落在 comptime 的 token
    // 区间内，跳过：它们是块自身的一部分，不构成对外部上下文的依赖。
    for (byte, message) in
        comptime_shared_context(&parsed.root, &resolution, &table, &parsed.tokens, src)
    {
        out.push(Diagnostic {
            line: line_of(src, byte),
            column: column_of(src, byte),
            length: 8,
            severity: Severity::Warning,
            code: "comptime/cache-shared",
            message,
        });
    }

    // 12. `|>` 右侧的空括号（ADR 0041 §9 / D6）：`x |> f()` 与 `x |> f` 等价，
    //     括号可以省略。只是风格提示（Warning），不影响语义；错误由 check 统一给。
    {
        fn walk(node: &Node, src: &str, tokens: &[crate::lexer::Token], out: &mut Vec<(usize, usize)>) {
            if node.kind == NodeKind::Binary && node.text.as_deref() == Some("|>") {
                if let Some(rhs) = node.children.get(1) {
                    if rhs.kind == NodeKind::Call && rhs.children.len() == 1 {
                        let byte = tokens.get(rhs.start).map(|t| t.start).unwrap_or(0);
                        let end_byte = tokens
                            .get(rhs.end.saturating_sub(1))
                            .map(|t| t.end)
                            .unwrap_or(byte + 1);
                        let length = src.get(byte..end_byte).map(|s| s.chars().count()).unwrap_or(1).max(1);
                        out.push((byte, length));
                    }
                }
            }
            for child in &node.children {
                walk(child, src, tokens, out);
            }
        }
        let mut hits = Vec::new();
        walk(&parsed.root, src, &parsed.tokens, &mut hits);
        for (byte, length) in hits {
            out.push(Diagnostic {
                line: line_of(src, byte),
                column: column_of(src, byte),
                length,
                severity: Severity::Warning,
                code: "pipe/empty-parens",
                message: "`|>` 右侧的空括号可以省略：写成 `x |> f` / `x |> List.distinct` 即可（语义相同）".into(),
            });
        }
    }

    // 13. 语法**兜底**（语法门的另一半）：`let x =` / 整条语句解析不出来 / `for` 头解析
    //     不出来，这三类只记了计数与位置，**没有 diag**。以前 lint 只读 diags，于是这类
    //     源码在编辑器里一条诊断都没有——`clas Foo { … }` 最典型（`check` / `run` 拒绝、
    //     `lint` 全绿），`let x =` 加一行更是连 `run` 都能静默跑过。
    //     判据与 `check` / `run` / `build` 完全同源：`parser::parse_gaps`。
    //
    //     放在**最后**而不是最前：同一处兜底可能已经有更具体的诊断（第 2.6 节的
    //     `timeout:` 误用），那条是 Warning、也是 0031 D6 定的处置，不能被一条泛化的
    //     兜底 Error 顶掉。
    for gap in crate::parser::parse_gaps(src, &parsed) {
        if covered_by_timeout_warning.contains(&gap.token) {
            continue;
        }
        let byte = parsed.tokens.get(gap.token).map(|t| t.start).unwrap_or(0);
        let end = parsed.tokens.get(gap.token).map(|t| t.end).unwrap_or(byte);
        out.push(Diagnostic {
            line: line_of(src, byte),
            column: column_of(src, byte),
            length: span_length(src, byte, end),
            severity: Severity::Error,
            code: gap.code,
            message: format!("{}：{}", gap.message, gap.text),
        });
    }

    out.sort_by_key(|d| (d.line, d.column));
    out
}

/// 判断一个表达式是否「只读」：没有赋值、调用、成员访问等可能的副作用。
///
/// 只认能确定的形态；拿不准一律当作有副作用（不报 diagnostic）。
/// 给 lint 的 `then` 规则用，宁可漏报也不误报。
fn is_side_effect_free(node: &Node) -> bool {
    match node.kind {
        NodeKind::Literal | NodeKind::BytesLiteral | NodeKind::Name => true,
        NodeKind::Unary => node
            .children
            .first()
            .map(is_side_effect_free)
            .unwrap_or(false),
        NodeKind::Binary => {
            let op = node.text.as_deref().unwrap_or_default();
            let pure_op = matches!(
                op,
                "+" | "-"
                    | "*"
                    | "/"
                    | "%"
                    | "**"
                    | "=="
                    | "!="
                    | "<"
                    | "<="
                    | ">"
                    | ">="
                    | "and"
                    | "or"
                    | "xor"
                    | "is"
                    | "is not"
                    | "&"
                    | "|"
                    | "^"
                    | "<<"
                    | ">>"
                    | "bitand"
                    | "bitor"
                    | "bitxor"
                    | "bitshl"
                    | "bitshr"
                    | "mod"
            );
            pure_op && node.children.iter().all(is_side_effect_free)
        }
        // 下标只是读元素；元素本身与下标都要只读
        NodeKind::Index => node.children.iter().all(is_side_effect_free),
        _ => false,
    }
}

/// 分区循环体内的跨段共享写（0031 D7.3）。
///
/// 判据（允许 / 禁止），与 0031 D7.3 的表逐行对应：
///
/// | 写入目标 | 结果 |
/// |---|---|
/// | `sum[i] = …` / `m[i][k] = …`，下标**含分区序号** | 允许（0005:85 的正规带出方式） |
/// | `Cell` 上的 `jump` / `advance` | 允许（显式共享原语，不是赋值） |
/// | 段内自己声明的局部变量、段内新建的容器 | 允许（不跨段） |
/// | 外层 `var` / `let` 的重新绑定 | 禁止 |
/// | 外层容器的非分区序号下标 | 禁止 |
///
/// 这条规则是 0031「先检查、后并行」的落点：顺序执行下这类程序看起来全对
/// （cx14 输出 21 / 21），真并行时会静默给出错误结果。
fn partition_shared_writes(root: &Node) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    fn walk(node: &Node, out: &mut Vec<(usize, String)>) {
        if node.kind == NodeKind::For {
            if let Some(partition) = partition_of(node) {
                let bindings = for_bindings(node);
                // `for i, x in …` 的第一个绑定是分区序号；只写 x 时没有序号可用
                let index_name = if bindings.len() >= 2 {
                    Some(bindings[0].clone())
                } else {
                    None
                };
                if let Some(body) = node
                    .children
                    .iter()
                    .find(|c| c.kind == NodeKind::Block || c.kind == NodeKind::ExprStmt)
                {
                    let mut locals: std::collections::HashSet<String> =
                        bindings.iter().cloned().collect();
                    collect_partition_locals(body, &mut locals);
                    scan_partition_writes(body, index_name.as_deref(), &locals, partition, out);
                }
            }
        }
        for child in &node.children {
            walk(child, out);
        }
    }
    walk(root, &mut out);
    out
}

fn partition_of(for_node: &Node) -> Option<&Node> {
    for_node
        .children
        .iter()
        .filter(|c| c.kind == NodeKind::ForClause)
        .flat_map(|clause| clause.children.iter())
        .find(|c| c.kind == NodeKind::Partition)
}

fn for_bindings(for_node: &Node) -> Vec<String> {
    for_node
        .children
        .iter()
        .filter(|c| c.kind == NodeKind::ForClause)
        .filter_map(|clause| clause.children.first())
        .filter(|pattern| pattern.kind == NodeKind::Pattern)
        .flat_map(|pattern| pattern.children.iter())
        .filter_map(|c| c.text.clone())
        .collect()
}

/// 分区体内自己声明的名字（let / var / 内层循环绑定）：这些写入不跨段。
fn collect_partition_locals(node: &Node, locals: &mut std::collections::HashSet<String>) {
    if node.kind == NodeKind::Decl {
        if let Some(name) = &node.text {
            locals.insert(name.clone());
        }
    }
    if node.kind == NodeKind::For {
        for name in for_bindings(node) {
            locals.insert(name);
        }
    }
    for child in &node.children {
        collect_partition_locals(child, locals);
    }
}

fn is_assignment_op(op: &str) -> bool {
    matches!(op, "=" | "+=" | "-=" | "*=" | "/=" | "%=")
}

fn scan_partition_writes(
    node: &Node,
    index_name: Option<&str>,
    locals: &std::collections::HashSet<String>,
    partition: &Node,
    out: &mut Vec<(usize, String)>,
) {
    // 嵌套的分区循环是 check 的错误（D7.2）；这里仍然只看外层，避免重复报
    if node.kind == NodeKind::For && partition_of(node).is_some() {
        return;
    }
    if node.kind == NodeKind::Binary {
        let op = node.text.as_deref().unwrap_or_default();
        if is_assignment_op(op) {
            if let Some(target) = node.children.first() {
                check_write_target(target, index_name, locals, node, partition, out);
            }
        }
    }
    for child in &node.children {
        scan_partition_writes(child, index_name, locals, partition, out);
    }
}

fn check_write_target(
    target: &Node,
    index_name: Option<&str>,
    locals: &std::collections::HashSet<String>,
    partition: &Node,
    assign: &Node,
    out: &mut Vec<(usize, String)>,
) {
    let _ = partition;
    match target.kind {
        NodeKind::Name => {
            let name = target.text.clone().unwrap_or_default();
            if locals.contains(&name) {
                return;
            }
            out.push((
                assign.start,
                format!(
                    "分区循环体内不能改写外层变量 {name}：这会形成跨段共享状态，而分段执行顺序不作保证（0031 D7.3）；要共享请用 Cell，或用分区序号索引的容器（sum[i] = …）带出结果"
                ),
            ));
        }
        NodeKind::Index => {
            // 顺着嵌套下标找根名字与全部下标表达式：`m[i][k]` 的 i 也算「以分区序号索引」
            let mut indices: Vec<&Node> = Vec::new();
            let mut cursor = target;
            loop {
                match cursor.kind {
                    NodeKind::Index => {
                        if let Some(index) = cursor.children.get(1) {
                            indices.push(index);
                        }
                        match cursor.children.first() {
                            Some(base) => cursor = base,
                            None => return,
                        }
                    }
                    NodeKind::Name => break,
                    _ => return,
                }
            }
            let base = cursor.text.clone().unwrap_or_default();
            if locals.contains(&base) {
                return;
            }
            let keyed_by_part = match index_name {
                Some(name) => indices.iter().any(|index| {
                    index.kind == NodeKind::Name && index.text.as_deref() == Some(name)
                }),
                None => false,
            };
            if keyed_by_part {
                return;
            }
            let hint = match index_name {
                Some(name) => format!("下标里没有分区序号 {name}"),
                None => "循环头没有绑定分区序号（应写成 for i, x in …）".to_string(),
            };
            out.push((
                assign.start,
                format!(
                    "分区循环体内不能按非分区序号下标写外层容器 {base}（{hint}）：这会形成跨段共享状态，而分段执行顺序不作保证（0031 D7.3）；要共享请用 Cell"
                ),
            ));
        }
        _ => {}
    }
}

/// switch 分支的可达性：一个 **irrefutable** 模式之后的分支永远走不到。
///
/// 判据与 lower.rs 里 `Lowerer::lower_pattern` 的三分类**同一口径**（常量 / 变体 /
/// 绑定），不另立一套：
///
/// | 模式 | `lower_pattern` 的结果 | 可失败？ |
/// |---|---|---|
/// | `_`（`NodeKind::Wildcard`） | `Pattern::Wildcard` | 否 |
/// | 裸名字且首字母**不是** ASCII 大写（`x` / `_x`） | `Pattern::Bind` | 否 |
/// | 裸名字且 PascalCase（`Attack`） | `Pattern::Variant` | 是（只命中该变体） |
/// | `.name`（`NodeKind::DotName`） | `Pattern::Constant` | 是 |
/// | 字面量（`2` / `"a"`） | `Pattern::Literal` | 是 |
/// | `Ok(v)` / `Err(e)`（`NodeKind::Call`） | `Pattern::Variant` | 是 |
///
/// 一个分支可以写多个逗号分隔的模式（`"a", _ => ...`）：只要**任意一个**
/// irrefutable，整个分支就不会失败。
///
/// 返回 `(起 token, 止 token, 消息)`：区间是该分支的**模式**，不含分支体。
fn unreachable_switch_arms(root: &Node) -> Vec<(usize, usize, String)> {
    /// 一个 `Pattern` 节点是 irrefutable 时返回它的原文（`_` 或绑定名）。
    ///
    /// `Pattern` 下的子节点就是逗号分隔的若干个模式（`parse_switch_body`）：裸名字
    /// 在 AST 里是 `Name`，`_` 是 `Wildcard`。首字母大写的裸名字是**变体**不是
    /// 绑定，仍然可失败——判据与 `Lowerer::looks_like_type` 相同。
    fn irrefutable_name(pattern: &Node) -> Option<String> {
        let mut found = None;
        for one in &pattern.children {
            match one.kind {
                NodeKind::Wildcard => found = Some("_".to_string()),
                NodeKind::Name => {
                    let name = one.text.as_deref().unwrap_or_default();
                    // 空文本是退化 AST（解析兜底），不判：宁可漏报也不误报。
                    if !name.is_empty()
                        && !name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                    {
                        found = Some(name.to_string());
                    }
                }
                _ => {}
            }
        }
        found
    }

    fn walk(node: &Node, out: &mut Vec<(usize, usize, String)>) {
        // 语句位置是 `Switch`、表达式位置是 `SwitchExpr`，分支列表形状相同。
        if matches!(node.kind, NodeKind::Switch | NodeKind::SwitchExpr) {
            // 分支列表是最后一个 `Block` 子节点（`parse_switch_body`）；每个分支是
            // `Binary(text="=>")`，`children[0]` 是 `Pattern`、`children[1]` 是分支体。
            // 与 `lower_switch` / `lower_switch_expr` 读的是同一形状。
            if let Some(arms) = node
                .children
                .iter()
                .rev()
                .find(|child| child.kind == NodeKind::Block)
            {
                let mut earlier: Option<String> = None;
                for arm in &arms.children {
                    let Some(pattern) = arm.children.first() else {
                        continue;
                    };
                    if pattern.kind != NodeKind::Pattern {
                        continue;
                    }
                    if let Some(name) = &earlier {
                        out.push((
                            pattern.start,
                            pattern.end,
                            format!(
                                "该分支在 {name} 之后不可达：{name} 已经匹配所有值，它之后的分支永远走不到；删除这一分支，或把 {name} 移到最后"
                            ),
                        ));
                        continue;
                    }
                    if let Some(name) = irrefutable_name(pattern) {
                        earlier = Some(name);
                    }
                }
            }
        }
        for child in &node.children {
            walk(child, out);
        }
    }

    let mut out = Vec::new();
    walk(root, &mut out);
    out
}

/// `comptime` 块对外部上下文的依赖（0036 §D4）。
///
/// 返回 `(comptime 关键字的字节偏移, 消息)`：每个块**最多一条**，把块里命中的名字
/// 归并到一个提示里（同一个块引用两个形参时用户只需要看见一处）。
///
/// 判两类依赖，它们都可能在每次执行 comptime 节点时不同，而缓存只按节点位置
/// （`cache_id`）取首次的值：
///
/// 1. **直接**依赖：块里引用的名字本身是形参，或是外层 `var`；
/// 2. **间接**依赖（污点传播）：块里引用的名字是 `let` 绑定，但它的初值里出现了
///    脏名字。典型是 `let y = n * 2` 之后 comptime 里用 `y`——`y` 不是形参、
///    声明关键字也不是 `var`，两条直接判据都不命中，但它确实会跟着 `n` 变。
///
/// 「脏」的定义：直接或间接取自函数形参或外层 `var`。传播按语句顺序走一份
/// **作用域栈**里的 `名字 → 脏` 表（见下面 `DirtyScopes`）：`var` 恒脏，`let` / `const`
/// 脏 ⇔ 初值表达式里出现任一脏名字。
///
/// 不判的（宁可漏报，避免误报）：
/// - **解构声明**（`var (a, b) = …`）的可变性与数据流：名字在 `Pattern` 里，
///   不能确定哪个分量接到了脏值，一律按「不脏」放过；
/// - 初值缺省（`let x`）与解析兜底出来的 `Decl`：拿不到初值就当不脏。
fn comptime_shared_context(
    root: &Node,
    resolution: &crate::symbols::Resolution,
    table: &SymbolTable,
    tokens: &[crate::lexer::Token],
    src: &str,
) -> Vec<(usize, String)> {
    /// `comptime { … }` 与 `macro 名字(…) { … }` 在 AST 里同为 `NodeKind::Macro`
    ///（parser 的 `kind_for` / `parse_block_stmt`），区别只有两处：前者 `text` 是
    /// None、后者 `text` 是名字；首个 token 的原文也分别是 `comptime` / `macro`。
    /// 两个条件都查，避免把 `macro` 声明当成 comptime 块。
    fn is_comptime_block(node: &Node, tokens: &[crate::lexer::Token], src: &str) -> bool {
        node.kind == NodeKind::Macro
            && node.text.is_none()
            && tokens
                .get(node.start)
                .map(|token| token.text(src))
                .unwrap_or_default()
                == "comptime"
    }

    fn collect_names<'a>(node: &'a Node, out: &mut Vec<&'a Node>) {
        if node.kind == NodeKind::Name {
            out.push(node);
        }
        for child in &node.children {
            collect_names(child, out);
        }
    }

    /// 「脏」= 这个值直接或间接取自**函数形参**或**外层 `var`**。
    ///
    /// 用**作用域栈**而不是一张平表：同一个名字在内层被 `let` 重新绑成纯常量后，
    /// 内层就不脏了（`dirty_lookup` 只看最内层的那条声明）。
    type DirtyScopes = Vec<std::collections::HashMap<String, bool>>;

    fn dirty_push(scopes: &mut DirtyScopes) {
        scopes.push(std::collections::HashMap::new());
    }

    fn dirty_mark(scopes: &mut DirtyScopes, name: &str, dirty: bool) {
        if name.is_empty() {
            return;
        }
        if let Some(frame) = scopes.last_mut() {
            frame.insert(name.to_string(), dirty);
        }
    }

    /// 沿作用域链找**最内层**的同名声明；找不到时按「不脏」处理（保守放过）。
    fn dirty_lookup(scopes: &DirtyScopes, name: &str) -> Option<bool> {
        scopes
            .iter()
            .rev()
            .find_map(|frame| frame.get(name).copied())
    }

    fn is_dirty(scopes: &DirtyScopes, name: &str) -> bool {
        dirty_lookup(scopes, name).unwrap_or(false)
    }

    /// 表达式子树里是否出现**任何一个**脏名字。命中即短路。
    fn depends_on_dirty(node: &Node, scopes: &DirtyScopes) -> bool {
        if node.kind == NodeKind::Name {
            if let Some(name) = node.text.as_deref() {
                if is_dirty(scopes, name) {
                    return true;
                }
            }
        }
        node.children
            .iter()
            .any(|child| depends_on_dirty(child, scopes))
    }

    /// `Decl` 的初值表达式。
    ///
    /// 依据 `parser::parse_decl`：children 依次是 `[Pattern]`（解构）/
    /// `[Type?]` / `[初值?]`，所以初值就是「既不是 `Type` 也不是 `Pattern`」
    /// 的那个子节点。**不扫 token 区间**：树里初值就是一个节点，而 token 扫描要自己
    /// 处理注释、续行、括号深度与「到语句结束」的判定，容易多认或漏认。
    fn initializer_of(node: &Node) -> Option<&Node> {
        node.children
            .iter()
            .find(|child| child.kind != NodeKind::Type && child.kind != NodeKind::Pattern)
    }

    /// 声明的关键字（`let` / `var` / `const`）。`Symbol::start` 与
    /// `Decl.start` 是**同一口径**（声明关键字 token 下标，见 `symbols` 模块文档）。
    fn decl_keyword(tokens: &[crate::lexer::Token], src: &str, start: usize) -> String {
        tokens
            .get(start)
            .map(|token| token.text(src).to_string())
            .unwrap_or_default()
    }

    fn scan(
        node: &Node,
        tokens: &[crate::lexer::Token],
        src: &str,
        table: &SymbolTable,
        targets: &std::collections::HashMap<usize, usize>,
        scopes: &mut DirtyScopes,
        out: &mut Vec<(usize, String)>,
    ) {
        // 1. 进入新作用域并**先**播种子。
        //
        // 作用域边界比 `symbols::walk` 的 `child_scope`（只有 `Fn` 与
        // `type-body`）**多**在 `Block` / `Macro` / `Test` / `Lambda` 上也开一层——
        // 脏表比符号表只需要更保守：多开一层只会让遮蔽更准确（内层 `let` 显式
        // 重新绑定成纯常量时不脏），不会漏掉外层的帧（`dirty_lookup` 反向走整条链）。
        //
        // 形参是**脏源**：`fn` 与 lambda 的形参在 AST 里都是直接 `Param` 子节点
        //（parser 的 `parse_params_until_rparen` / `parse_lambda` 同形）。
        let is_function = matches!(node.kind, NodeKind::Fn | NodeKind::Lambda);
        let opens_scope = is_function
            || matches!(
                node.kind,
                NodeKind::Block | NodeKind::Macro | NodeKind::Test
            );
        if opens_scope {
            dirty_push(scopes);
        }
        if is_function {
            for child in &node.children {
                if child.kind != NodeKind::Param {
                    continue;
                }
                if let Some(name) = child.text.as_deref() {
                    dirty_mark(scopes, name, true);
                }
            }
        }

        if is_comptime_block(node, tokens, src) {
            let mut names = Vec::new();
            collect_names(node, &mut names);
            let mut params: Vec<String> = Vec::new();
            let mut mutables: Vec<String> = Vec::new();
            let mut indirect: Vec<String> = Vec::new();
            for name in names {
                let Some(&index) = targets.get(&name.start) else {
                    continue;
                };
                let Some(symbol) = table.symbols.get(index) else {
                    continue;
                };
                // 块内自己的声明（lambda 形参、局部 var）不是外部上下文
                if symbol.start >= node.start && symbol.start < node.end {
                    continue;
                }
                // 现有判据，原样保留：直接引用形参 / 外层 var
                match symbol.kind {
                    "param" => {
                        if !params.contains(&symbol.name) {
                            params.push(symbol.name.clone());
                        }
                    }
                    "binding" => {
                        if decl_keyword(tokens, src, symbol.start) == "var" {
                            if !mutables.contains(&symbol.name) {
                                mutables.push(symbol.name.clone());
                            }
                        } else if is_dirty(&*scopes, &symbol.name)
                            && !indirect.contains(&symbol.name)
                        {
                            // 新增判据：**间接**依赖。`let y = n * 2` 里的 `y` 是
                            // binding，但声明关键字是 `let`，前一条不命中；它脏不脏
                            // 只能看数据流。只对 `binding` 查脏表：函数 / 类型 / 变体
                            // 名字不参与数据流，避免被同名变量带成误报。
                            indirect.push(symbol.name.clone());
                        }
                    }
                    _ => {}
                }
            }
            if !params.is_empty() || !mutables.is_empty() || !indirect.is_empty() {
                let mut parts = Vec::new();
                if !params.is_empty() {
                    parts.push(format!("形参 {}", params.join("、")));
                }
                if !mutables.is_empty() {
                    parts.push(format!("外层可变变量 {}", mutables.join("、")));
                }
                if !indirect.is_empty() {
                    parts.push(format!("间接依赖形参或外层可变变量的 {}", indirect.join("、")));
                }
                out.push((
                    tokens.get(node.start).map(|token| token.start).unwrap_or(0),
                    format!(
                        "comptime 块引用了{}：它的缓存键不含实参、也不含调用上下文（0036 D4），首次求值的结果会被之后每次执行复用，实参换了或变量变了都不会重算",
                        parts.join(" 与 ")
                    ),
                ));
            }
        }

        // 2. 声明：`var` 恒脏（脏源），`let` / `const` 脏 ⇔ 初值里出现脏名字。
        //
        // 判据用的是 `Decl` 节点本身，而不是符号表：只有节点才握有初值表达式。
        // 解构声明（`Decl.text` 为 None）不做数据流——名字在 Pattern 里，
        // 归到哪个分量无法在 AST 层确定，按「不脏」放过（宁可漏报，避免误报）。
        if node.kind == NodeKind::Decl {
            if let Some(name) = node.text.as_deref() {
                let keyword = decl_keyword(tokens, src, node.start);
                let dirty = if keyword == "var" {
                    true
                } else {
                    initializer_of(node)
                        .map(|init| depends_on_dirty(init, &*scopes))
                        .unwrap_or(false)
                };
                dirty_mark(scopes, name, dirty);
            }
        }

        for child in &node.children {
            scan(child, tokens, src, table, targets, scopes, out);
        }

        // 3. 语句按源码顺序走完，离开作用域时**整帧丢弃**：内层同名 `let`
        // 对外层不可见，函数形参也不会泄漏到函数外。
        if opens_scope {
            scopes.pop();
        }
    }

    let mut targets: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for resolved in &resolution.resolved {
        targets.insert(resolved.start, resolved.target);
    }
    let mut scopes: DirtyScopes = Vec::new();
    dirty_push(&mut scopes);
    let mut out = Vec::new();
    scan(root, tokens, src, table, &targets, &mut scopes, &mut out);
    out
}

pub fn to_json(diagnostics: &[Diagnostic], file: &str) -> String {
    let mut out = String::from("[");
    for (i, d) in diagnostics.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"file\":\"{}\",\"line\":{},\"column\":{},\"length\":{},\"severity\":\"{}\",\"code\":\"{}\",\"message\":\"{}\"}}",
            escape(file),
            d.line,
            d.column,
            d.length,
            d.severity.as_str(),
            d.code,
            escape(&d.message)
        ));
    }
    out.push(']');
    out
}

fn escape(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c if (c as u32) < 0x20 => out.push(' '),
            c => out.push(c),
        }
    }
    out
}


pub fn line_of(src: &str, byte: usize) -> usize {
    src[..byte.min(src.len())].matches('\n').count() + 1
}

pub fn column_of(src: &str, byte: usize) -> usize {
    let upto = &src[..byte.min(src.len())];
    let line_start = upto.rfind('\n').map(|i| i + 1).unwrap_or(0);
    src[line_start..byte.min(src.len())].chars().count() + 1
}

/// 一段字节区间在**这一行**上的字符宽度（`Diagnostic.length` 的单位是字符）。
///
/// 为什么不直接 `end - start`：字节差在含多字节字符（中文 / emoji）时会比字符数大，
/// 编辑器里的下划线会画过头；跨行区间则截到行尾——一行以内的宽度才是编辑器要的。
fn span_length(src: &str, start: usize, end: usize) -> usize {
    let start = start.min(src.len());
    let end = end.min(src.len()).max(start);
    let line_start = src[..start].rfind('\n').map(|index| index + 1).unwrap_or(0);
    let line_end = src[start..]
        .find('\n')
        .map(|index| start + index)
        .unwrap_or(src.len());
    let visible_end = end.min(line_end);
    let from = src[line_start..start].chars().count();
    let to = src[line_start..visible_end].chars().count();
    to.saturating_sub(from).max(1)
}

/// 供 LSP 复用的解析入口。
pub fn analyze(src: &str) -> (Vec<Diagnostic>, Option<Node>, Option<SymbolTable>) {
    let diagnostics = lint(src);
    let parsed = parse(src);
    if !parsed.diags.is_empty() {
        return (diagnostics, None, None);
    }
    let table = collect(&parsed.root);
    (diagnostics, Some(parsed.root), Some(table))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(src: &str) -> Vec<&'static str> {
        lint(src).into_iter().map(|d| d.code).collect()
    }

    #[test]
    fn clean_file_has_no_diagnostics() {
        assert!(lint("let a = 1\nprint(a)\n").is_empty());
    }

    /// 0036 D4：comptime 块按节点位置缓存，块里引用**形参**时换个实参调用也不会重算。
    #[test]
    fn comptime_referencing_a_param_is_reported() {
        let src = "fn f(x: Integer) -> Integer {\n    comptime { x * 2 }\n}\nprint(f(1))\nprint(f(2))\n";
        assert!(codes(src).contains(&"comptime/cache-shared"));
    }

    /// 0036 D4：外层 `var` 后来变了，同样不会让 comptime 块重算。
    #[test]
    fn comptime_referencing_an_outer_var_is_reported() {
        let src = "var n = 0\nfn f() -> Integer {\n    comptime { n = n + 1; n }\n}\nprint(f())\n";
        assert!(codes(src).contains(&"comptime/cache-shared"));
    }

    /// 纯字面量的 comptime 块与外部上下文无关，不该报。
    #[test]
    fn comptime_of_literals_is_clean() {
        let src = "fn f() -> Integer {\n    comptime { 3 * 4 }\n}\nprint(f())\n";
        assert!(codes(src).is_empty());
    }

    /// 块内**自己的**局部变量不算「外部上下文」，不该报。
    ///
    /// 判据是「声明 token 落在 comptime 的 [start, end) 内就跳过」——块内自己的
    /// `var` / lambda 形参与缓存无关（它们每次执行都是新的）。
    #[test]
    fn comptime_own_locals_are_clean() {
        let src = "fn f() -> Integer {\n    comptime {\n        var k = 0\n        k = k + 1\n        k * 3\n    }\n}\nprint(f())\n";
        assert!(
            !codes(src).contains(&"comptime/cache-shared"),
            "块内自己的 var 不该被当成外部上下文：{:?}",
            lint(src)
        );
    }

    /// 0036 D4：`let` **间接**取自外层 `var` 时同样要报。
    ///
    /// `let y = n * 2` 里的 `y` 是 binding，但声明关键字是 `let`——既不是形参、
    /// 也不是 `var`，两条直接判据都不命中。它脏不脏只能看数据流：`y` 的初值里
    /// 出现了外层 `var n`，所以 `y` 也脏。
    #[test]
    fn comptime_referencing_a_let_derived_from_an_outer_var_is_reported() {
        let src = "var n = 0\nlet y = n * 2\ncomptime { y }\n";
        assert!(
            codes(src).contains(&"comptime/cache-shared"),
            "{:?}",
            lint(src)
        );
    }

    /// 同一件事的**传递**形态：`a` 脏 ⇒ `b = a * 2` 也脏 ⇒ comptime 里用 `b` 要报。
    #[test]
    fn comptime_referencing_a_transitively_derived_let_is_reported() {
        let src = "var n = 0\nlet a = n\nlet b = a * 2\ncomptime { b }\n";
        assert!(
            codes(src).contains(&"comptime/cache-shared"),
            "{:?}",
            lint(src)
        );
    }

    /// 纯常量的 `let` 不取自任何脏源：不该报（这条钉住「不许多报」）。
    #[test]
    fn comptime_referencing_a_pure_let_is_clean() {
        let src = "let y = 1\ncomptime { y }\n";
        assert!(
            !codes(src).contains(&"comptime/cache-shared"),
            "{:?}",
            lint(src)
        );
    }

    /// 函数有**形参**、但 comptime 用的是纯常量 `let`：也不该报。
    ///
    /// 形参名只是脏表的种子，必须配合「初值里真的出现了脏名字」才传染；
    /// 不能因为「这个函数有形参」就把函数体里所有 `let` 都标脏。
    #[test]
    fn comptime_referencing_a_pure_let_inside_a_function_with_params_is_clean() {
        let src = "fn f(x: Integer) -> Integer {\n    let y = 1\n    comptime { y }\n}\nprint(f(1))\n";
        assert!(
            !codes(src).contains(&"comptime/cache-shared"),
            "{:?}",
            lint(src)
        );
    }

    /// `examples/runnable` 里那三处**有意**引用外层 `var` 的 comptime 示例。
    ///
    /// 这条用例的作用不是「断言它们干净」，而是**记录这个已知且有意保留的警告**：
    /// 这两个示例的 intent 就是演示「同一个 comptime 只求值一次」，而那是 D4 陷阱
    /// 本身——要演示它就必须有可观察的副作用，就必须引用外层 var。
    /// 因此 `lint examples\runnable` 的基线是 **3 条 Warning / 0 Error**，不是 0 条。
    /// 若未来有人改了这两个示例的写法，这条用例会失败，提醒同步更新基线。
    #[test]
    fn the_three_intentional_comptime_warnings_are_known() {
        let thirty_nine = std::fs::read_to_string(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/runnable/39-comptime-statement.henosis"),
        )
        .expect("示例应可读");
        let hits: Vec<&str> = lint(&thirty_nine)
            .into_iter()
            .filter(|d| d.code == "comptime/cache-shared")
            .map(|d| d.code)
            .collect();
        assert_eq!(
            hits.len(),
            2,
            "39-comptime-statement 里应恰好有 2 处有意引用外层 var 的 comptime"
        );
    }

    /// 0031 D6：`timeout:` 是上下文词，写错位置会被当成**循环体**而不报错。
    /// 两种误用各给一条 warning；合法写法与普通 `with N parts` 一律不报。
    #[test]
    fn timeout_outside_a_partition_header_is_reported() {
        // 没有分区：`for x in E timeout: d { … }`
        let no_parts = "for x in [1, 2] timeout: Duration.seconds(1) {\n    print(x)\n}\n";
        assert!(codes(no_parts).contains(&"partition/timeout"), "{:?}", codes(no_parts));
        // 分区但漏了冒号：`with N parts timeout d`
        let no_colon = "for i, x in [1, 2] with 2 parts timeout Duration.seconds(1) {\n    print(i)\n}\n";
        assert!(codes(no_colon).contains(&"partition/timeout"), "{:?}", codes(no_colon));
        // 合法写法（无论带不带 timeout）不报。
        assert!(!codes("for i, x in [1, 2] with 2 parts {\n    print(i)\n}\n")
            .contains(&"partition/timeout"));
        assert!(!codes(
            "for i, x in [1, 2] with 2 parts timeout: Duration.seconds(1) {\n    print(i)\n}\n"
        )
        .contains(&"partition/timeout"));
    }

    #[test]
    fn reports_unused_binding() {
        assert_eq!(codes("let unused = 1\n"), vec!["unused-variable"]);
    }

    /// 元组解构（0004「元组」）：
    /// 1. 每个名字都是绑定，未使用要照常报 unused-variable；
    /// 2. 个数不匹配由 check 层报出（lint 汇总 check 诊断，不重复实现一套规则）。
    #[test]
    fn destructuring_uses_the_check_layer_and_normal_binding_rules() {
        // 两个名字都用上了：干净
        assert!(
            lint("var (a, b) = (1, 2)\nprint(a)\nprint(b)\n").is_empty(),
            "{:?}",
            lint("var (a, b) = (1, 2)\nprint(a)\nprint(b)\n")
        );
        // 只用了一个：另一个按普通绑定报未使用
        let found = lint("var (a, b) = (1, 2)\nprint(a)\n");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].code, "unused-variable");
        assert!(found[0].message.contains('b'), "{found:?}");

        // 个数不匹配：走 check 层（0004 要求编译期报）
        let found = lint("var (a, b) = (1, 2, 3)\nprint(a)\nprint(b)\n");
        let mismatch = found
            .iter()
            .find(|d| d.message.contains("元组解构的元素个数不匹配"))
            .unwrap_or_else(|| panic!("{found:?}"));
        assert_eq!(mismatch.code, "check");
        assert_eq!(mismatch.severity, Severity::Error);
        assert!(mismatch.message.contains("模式期望 2 个，右值给出 3 个"), "{mismatch:?}");
    }

    /// 元组类型标注：合法的过，元素 / 元数不符由 check 层报（lint 不复制规则）。
    #[test]
    fn tuple_type_misuse_comes_from_the_check_layer() {
        // 合法的标注不产生语义诊断（未使用的 t 另有 unused-binding，不算数）
        assert!(!codes("let t: (Integer, Text) = (1, \"a\")\n").contains(&"check"));
        for src in [
            "let t: (Integer, Text) = (1, 2)\n",
            "let t: (Integer, Text) = (1, \"a\", 3)\n",
        ] {
            let found = codes(src);
            assert!(found.contains(&"check"), "{src:?} 应报 check：{found:?}");
        }
    }

    #[test]
    fn reports_duplicate_definition() {
        let found = codes("fn f() -> Integer => 1\nfn f() -> Integer => 2\n");
        assert!(found.contains(&"duplicate-definition"), "{found:?}");
    }

    #[test]
    fn reports_non_pascal_type() {
        let found = codes("record lower { x: Integer }\n");
        assert!(found.contains(&"naming/type"), "{found:?}");
    }

    /// 表达式层 `then` 右侧无副作用 → 冗余警告；有副作用 / 语句层不报（0028「二·补」）。
    #[test]
    fn warns_when_then_right_has_no_side_effect() {
        // 右侧纯读、值与副作用都没有 ⇒ 冗余
        let found = codes("let a = 1\nlet b = 2\nprint(a then b)\n");
        assert!(found.contains(&"then/discarded-value"), "{found:?}");

        // 右侧自增（有副作用）⇒ 不报；左侧纯读也不再警告（模型 L 左侧是值）
        let found = codes("var c = 0\nprint(c then c += 1)\n");
        assert!(!found.contains(&"then/discarded-value"), "{found:?}");

        // 语句层 then 是隐式块，不是 NodeKind::Then，不报
        let found = codes("var n = 1 then while n < 3 { n += 1 }\n");
        assert!(!found.contains(&"then/discarded-value"), "{found:?}");
    }


    /// 0031 D7.3：跨段共享写。
    ///
    /// 允许：以分区序号索引的写入（0005:85 的正规带出方式）、Cell、段内局部变量。
    /// 禁止：外层变量的重新绑定、外层容器的非分区序号下标。
    #[test]
    fn allows_writes_keyed_by_the_part_number() {
        // 0005:85 的正规带出方式
        let found = codes(
            "let arr = [1, 2, 3, 4, 5, 6]\nvar sum = [0, 0, 0]\nfor i, x in arr with 3 parts {\n    sum[i] += x\n}\nprint(sum)\n",
        );
        assert!(!found.contains(&"partition/shared-write"), "{found:?}");

        // 嵌套下标里含分区序号（m[i][k]）
        let found = codes(
            "var m = [[0, 0], [0, 0]]\nlet xs = [1, 2]\nfor i, x in xs with 2 parts {\n    m[i][0] += x\n}\nprint(m)\n",
        );
        assert!(!found.contains(&"partition/shared-write"), "{found:?}");

        // Cell 是显式共享原语
        let found = codes(
            "let xs = [1, 2, 3]\nlet total = Cell(0)\nfor i, x in xs with 2 parts {\n    total.advance(.after, x)\n}\nprint(total.value)\n",
        );
        assert!(!found.contains(&"partition/shared-write"), "{found:?}");

        // 段内自己声明的变量
        let found = codes(
            "let xs = [1, 2, 3]\nfor i, x in xs with 2 parts {\n    var local = 0\n    local += x\n    print(local)\n}\n",
        );
        assert!(!found.contains(&"partition/shared-write"), "{found:?}");
    }

    #[test]
    fn forbids_writes_to_outer_bindings_from_a_partition_body() {
        let found = codes(
            "let xs = [1, 2, 3, 4]\nvar total = 0\nfor i, x in xs with 2 parts {\n    total += x\n}\nprint(total)\n",
        );
        assert!(found.contains(&"partition/shared-write"), "{found:?}");
    }

    #[test]
    fn forbids_writes_not_keyed_by_the_part_number() {
        let found = codes(
            "let xs = [1, 2, 3, 4]\nvar sum = [0, 0]\nfor i, x in xs with 2 parts {\n    sum[0] += x\n}\nprint(sum)\n",
        );
        assert!(found.contains(&"partition/shared-write"), "{found:?}");
    }

    /// 分区循环外的写入不受影响（这条规则只管分区循环体内）。
    #[test]
    fn regular_loops_may_still_write_outer_bindings() {
        let found = codes("var total = 0\nfor x in [1, 2, 3] {\n    total += x\n}\nprint(total)\n");
        assert!(!found.contains(&"partition/shared-write"), "{found:?}");
    }

    #[test]
    fn syntax_error_stops_further_checks() {
        let found = codes("fn {\n");
        // 错误码来自 parser（`CODE_SYNTAX`），与 `check` / `run` / `build` 印的一致。
        assert_eq!(found, vec!["E-SYNTAX"]);
    }

    /// 拼错的关键字必须**在 lint 里**报出来，而且是 Error。
    ///
    /// 回归背景：`fnn main() { print(1) }` 曾被 `looks_like_type_first_fn` 读成
    /// 「返回类型 fnn 的函数」——lint 零诊断、`run` 还真的把 `main` 跑起来（打出 1）。
    #[test]
    fn misspelled_keyword_is_reported() {
        let found = lint("fnn main() { print(1) }\n");
        let diag = found
            .iter()
            .find(|d| d.code == "E-UNKNOWN-KEYWORD")
            .unwrap_or_else(|| panic!("{found:?}"));
        assert_eq!(diag.severity, Severity::Error);
        assert_eq!((diag.line, diag.column), (1, 1));
        assert!(diag.message.contains("fn"), "{diag:?}");
    }

    /// 语法兜底（没有 diag 的那一半）也必须报 Error：`let x =` 加一行就是这么静默的。
    #[test]
    fn parse_gaps_are_reported_as_errors() {
        let found = lint("let x =\nprint(1)\n");
        let diag = found
            .iter()
            .find(|d| d.code == "E-DECL-INITIALIZER")
            .unwrap_or_else(|| panic!("{found:?}"));
        assert_eq!(diag.severity, Severity::Error);
        assert_eq!((diag.line, diag.column), (1, 1));
        assert!(diag.message.contains("初值"), "{diag:?}");
    }

    /// 段修饰符（0038）：结构错误必须作为**错误**报出来。
    ///
    /// parser 不把这几类问题做成 diags（推测解析会整体回滚），错误原文写在
    /// ListFill 的 text 标记里；lint 负责翻译成编辑器诊断，下降 / 解释器也从
    /// 同一个标记拒绝——三处同一条事实源。
    ///
    /// **重复修饰符不再报错**：顺序执行模型下它合法（后者覆盖前者）。
    /// 「filled 多余」也不再是错误：`filled` 永远全填，永远不越界。
    #[test]
    fn list_segment_rules_are_reported() {
        for (src, needle) in [
            (
                "let e = [ ... 5 ] started with xs\nprint(e)\n",
                "必须是列表字面量",
            ),
            (
                "let e = [ ... 5 ] ended with [ ... 2 ]\nprint(e)\n",
                "不能是",
            ),
            (
                "let e = [ ... 5 ] started with [1, , 3]\nprint(e)\n",
                "不允许空槽",
            ),
        ] {
            let found = lint(src);
            let hit = found
                .iter()
                .find(|diagnostic| diagnostic.code == "list-segment")
                .unwrap_or_else(|| panic!("{src:?} 没有 list-segment 诊断：{found:?}"));
            assert_eq!(hit.severity, Severity::Error);
            assert!(hit.message.contains(needle), "{:?}", hit.message);
        }
        // 合法形态不报：任意顺序、重复修饰符、filled 与段同时出现（后者覆盖前者）。
        for src in [
            "let e = [ ... 5 ] started with [1] ended with [2]\nprint(e)\n",
            "let e = [ ... 5 ] started with [1] started with [2]\nprint(e)\n",
            "let e = [ ... 5 ] started with [1, 2, 3] filled with 0\nprint(e)\n",
            "let e = [ ... 5 ] ended with [1] filled with 0 ended with [2]\nprint(e)\n",
        ] {
            let found = lint(src);
            assert!(found.is_empty(), "{src:?} 不该有诊断：{found:?}");
        }
    }

    /// switch 的可达性：irrefutable 模式（`_` / 裸名字绑定）之后的分支永远走不到。
    ///
    /// 判据与 lower.rs 的 `lower_pattern` 同一口径：PascalCase 裸名字是 union 变体、
    /// 仍然可失败，不能算 irrefutable。这一条钉住「可失败 / 不可失败」的分界。
    #[test]
    fn switch_arms_after_irrefutable_pattern_are_unreachable() {
        let count = |src: &str| {
            lint(src)
                .into_iter()
                .filter(|d| d.code == "switch/unreachable-arm")
                .count()
        };

        // `_` 之后还有分支：后面的分支不可达
        assert_eq!(
            count("fn f(n: Integer) -> Integer { switch n { _ => 1 2 => 2 } }
"),
            1
        );
        // 裸名字绑定之后还有分支：同样不可达
        assert_eq!(
            count("fn f(n: Integer) -> Integer { switch n { x => 1 2 => x } }
"),
            1
        );
        // 表达式位置的 switch 也要报
        assert_eq!(
            count("print(switch 3 { y => \"a\" z => \"b\" })
"),
            1
        );

        // irrefutable 在最后：没有不可达分支
        assert_eq!(
            count("fn f(n: Integer) -> Integer { switch n { 1 => 1 _ => 2 } }
"),
            0
        );
        // 全是可失败模式：不报
        assert_eq!(
            count("fn f(n: Integer) -> Integer { switch n { 1 => 1 2 => 2 } }
"),
            0
        );
        // PascalCase 裸名字是变体（可失败），不能当绑定处理
        assert_eq!(
            count("fn f(a: Attack) -> Integer { switch a { Attack => 1 _ => 2 } }
"),
            0
        );
        // 一个分支写多个模式：任一 irrefutable 即整臂不可失败
        assert_eq!(
            count("fn f(n: Integer) -> Integer { switch n { 1, _ => 1 2 => 2 } }
"),
            1
        );
    }

    // ---- `|>` 管道（ADR 0041）----

    #[test]
    fn lint_accepts_pipe_without_errors_or_unused_false_positives() {
        let src = "fn twice(x: Integer) -> Integer => x * 2\nprint(5 |> twice)\nprint([3, 1, 2] |> List.distinct)\n";
        let found = lint(src);
        assert!(found.is_empty(), "合法管道不该产生 lint 诊断：{found:?}");
    }

    #[test]
    fn lint_warns_on_empty_parens_after_pipe() {
        let found = lint("fn twice(x: Integer) -> Integer => x * 2\nprint(5 |> twice())\n");
        let warning = found.iter().find(|d| d.code == "pipe/empty-parens");
        assert!(warning.is_some(), "{found:?}");
        assert_eq!(warning.unwrap().severity, Severity::Warning);
        let found = lint("print([3, 1] |> List.distinct())\n");
        assert!(found.iter().any(|d| d.code == "pipe/empty-parens" && d.severity == Severity::Warning), "{found:?}");
    }

    #[test]
    fn lint_reports_pipe_target_as_check_error() {
        let found = lint("print(5 |> 1)\n");
        assert!(
            found.iter().any(|d| d.code == "check" && d.severity == Severity::Error && d.message.contains("调用目标")),
            "{found:?}"
        );
    }

    #[test]
    fn lint_keeps_view_reserved_error() {
        let found = lint("view X(a: Integer) {\n    heading \"x\"\n}\n");
        assert!(found.iter().any(|d| d.code == "check" && d.severity == Severity::Error && d.message.contains("保留语法")), "{found:?}");
    }
}
