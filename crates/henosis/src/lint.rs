//! 面向编辑器的检查输出：把语义检查、符号查重与少量风格规则合成统一诊断。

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
            code: "syntax",
            message: diag.message.clone(),
        });
    }
    if !out.is_empty() {
        return out;
    }

    let table = collect(&parsed.root);

    // 2. 语义检查
    for error in check::check(&parsed.root, &table) {
        let byte = parsed
            .tokens
            .get(error.start)
            .map(|t| t.start)
            .unwrap_or(0);
        out.push(Diagnostic {
            line: line_of(src, byte),
            column: column_of(src, byte),
            length: 1,
            severity: Severity::Error,
            code: "check",
            message: error.message,
        });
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
        let resolver = crate::modules::Resolver::new(path.parent().unwrap_or(std::path::Path::new(".")));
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

    // 6. 模块卫生：被导入的模块不应有顶层副作用
    if !is_entry_file(path) {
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

    out.sort_by_key(|d| (d.line, d.column));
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


/// 入口文件（能直接 run）的判断：文件名为 main。
fn is_entry_file(path: Option<&std::path::Path>) -> bool {
    match path {
        Some(path) => path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .as_deref()
            == Some("main"),
        None => true,
    }
}

pub fn line_of(src: &str, byte: usize) -> usize {
    src[..byte.min(src.len())].matches('\n').count() + 1
}

pub fn column_of(src: &str, byte: usize) -> usize {
    let upto = &src[..byte.min(src.len())];
    let line_start = upto.rfind('\n').map(|i| i + 1).unwrap_or(0);
    src[line_start..byte.min(src.len())].chars().count() + 1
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

    #[test]
    fn reports_unused_binding() {
        assert_eq!(codes("let unused = 1\n"), vec!["unused-variable"]);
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

    #[test]
    fn syntax_error_stops_further_checks() {
        let found = codes("fn {\n");
        assert_eq!(found, vec!["syntax"]);
    }
}
