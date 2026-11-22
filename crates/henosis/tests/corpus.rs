//! corpus 测试：`examples/` 下的示例即规范。

use henosis::fmt::format_source;
use std::fs;
use std::path::{Path, PathBuf};

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect(&p, out);
        } else if p.extension().is_some_and(|e| e == "henosis") {
            out.push(p);
        }
    }
}

fn corpus() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let mut files = Vec::new();
    collect(&root, &mut files);
    files.sort();
    files
}

fn strip_ws(s: &str) -> String {
    s.chars().filter(|c| *c != ' ' && *c != '\t').collect()
}

#[test]
fn corpus_exists() {
    let files = corpus();
    assert!(!files.is_empty(), "examples/ 下没有找到 .henosis 文件");
}

#[test]
fn format_is_idempotent() {
    let mut bad = Vec::new();
    for file in corpus() {
        let src = fs::read_to_string(&file).unwrap();
        let once = format_source(&src);
        let twice = format_source(&once);
        if once != twice {
            bad.push(file);
        }
    }
    assert!(bad.is_empty(), "格式化不幂等: {bad:#?}");
}

#[test]
fn format_preserves_content() {
    let mut bad = Vec::new();
    for file in corpus() {
        let src = fs::read_to_string(&file).unwrap();
        let out = format_source(&src);
        if strip_ws(&src) != strip_ws(&out) {
            bad.push(file);
        }
    }
    assert!(bad.is_empty(), "格式化改变了内容: {bad:#?}");
}

#[test]
fn corpus_uses_lf() {
    let mut bad = Vec::new();
    for file in corpus() {
        let src = fs::read_to_string(&file).unwrap();
        if src.contains('\r') {
            bad.push(file);
        }
    }
    assert!(
        bad.is_empty(),
        "以下文件包含 CRLF（检查 .gitattributes 的 eol=lf）: {bad:#?}"
    );
}

#[test]
fn corpus_is_formatted() {
    let mut bad = Vec::new();
    for file in corpus() {
        let src = fs::read_to_string(&file).unwrap();
        if format_source(&src) != src {
            bad.push(file);
        }
    }
    assert!(bad.is_empty(), "以下文件尚未格式化: {bad:#?}");
}

#[test]
fn lex_roundtrip() {
    for file in corpus() {
        let src = fs::read_to_string(&file).unwrap();
        let tokens = henosis::lexer::lex(&src)
            .unwrap_or_else(|e| panic!("{}: {}", file.display(), e.message));
        let joined: String = tokens.iter().map(|t| t.text(&src)).collect();
        assert_eq!(joined, src, "词法往返失败: {}", file.display());
    }
}

#[test]
fn parse_has_no_diagnostics() {
    let mut bad: Vec<(std::path::PathBuf, String)> = Vec::new();
    for file in corpus() {
        let src = fs::read_to_string(&file).unwrap();
        let result = henosis::parser::parse(&src);
        if !result.diags.is_empty() {
            let msgs: Vec<String> = result
                .diags
                .iter()
                .map(|d| format!("{}..{} {}", d.start, d.end, d.message))
                .collect();
            bad.push((file, msgs.join("; ")));
        }
    }
    assert!(bad.is_empty(), "解析出现诊断: {bad:#?}");
}

#[test]
fn parse_produces_items() {
    let mut bad = Vec::new();
    for file in corpus() {
        let src = fs::read_to_string(&file).unwrap();
        let result = henosis::parser::parse(&src);
        if result.root.children.is_empty() {
            bad.push(file);
        }
    }
    assert!(bad.is_empty(), "未产出任何顶层项: {bad:#?}");
}

#[test]
fn decl_expressions_all_parse() {
    let mut bad = Vec::new();
    for file in corpus() {
        let src = fs::read_to_string(&file).unwrap();
        let result = henosis::parser::parse(&src);
        if result.stats.decl_fallback > 0 {
            bad.push((file, result.stats.decl_fallback));
        }
    }
    assert!(bad.is_empty(), "声明右值未能解析: {bad:#?}");
}

/// 表达式语句的兜底次数基线。
///
/// 这个数字只应该下降：下降表示表达式覆盖率提升；上升说明新语法让更多语句退回
/// "不透明区间"。兜底本身不报错，所以必须靠这个计数防止覆盖率悄悄退化。
const EXPRSTMT_FALLBACK_BASELINE: usize = 0;

#[test]
fn exprstmt_fallbacks_do_not_grow() {
    let mut total = 0;
    for file in corpus() {
        let src = fs::read_to_string(&file).unwrap();
        let result = henosis::parser::parse(&src);
        total += result.stats.exprstmt_fallback;
    }
    assert!(
        total <= EXPRSTMT_FALLBACK_BASELINE,
        "表达式语句兜底次数从 {} 涨到 {}",
        EXPRSTMT_FALLBACK_BASELINE,
        total
    );
}

#[test]
fn for_headers_all_parse() {
    let mut bad = Vec::new();
    for file in corpus() {
        let src = fs::read_to_string(&file).unwrap();
        let result = henosis::parser::parse(&src);
        if result.stats.for_opaque > 0 {
            bad.push((file, result.stats.for_opaque));
        }
    }
    assert!(bad.is_empty(), "for 头未能解析: {bad:#?}");
}

#[test]
fn types_all_parse() {
    let mut bad = Vec::new();
    for file in corpus() {
        let src = fs::read_to_string(&file).unwrap();
        let result = henosis::parser::parse(&src);
        if result.stats.type_fallback > 0 {
            bad.push((file, result.stats.type_fallback));
        }
    }
    assert!(bad.is_empty(), "类型注解回退: {bad:#?}");
}

#[test]
fn no_duplicate_definitions() {
    let mut bad = Vec::new();
    for file in corpus() {
        let src = fs::read_to_string(&file).unwrap();
        let result = henosis::parser::parse(&src);
        let table = henosis::symbols::collect(&result.root);
        if !table.duplicates.is_empty() {
            let names: Vec<String> = table
                .duplicates
                .iter()
                .map(|s| format!("{}({})", s.name, s.kind))
                .collect();
            bad.push((file, names.join(" ")));
        }
    }
    assert!(bad.is_empty(), "存在重复定义: {bad:#?}");
}

/// 已解析名字的下限与未解析名字的上限。
/// 未解析大多是标准库/前奏（print）与 union 变体，属已知欠账；这两个数字只准好转。
const RESOLVED_FLOOR: usize = 229;
// 模式结构化之后，分支里的名字（Attack / Ok / Err …）第一次可见，所以上限比此前更高。
const UNRESOLVED_CEILING: usize = 146;

#[test]
fn name_resolution_is_stable() {
    let (mut resolved, mut unresolved) = (0usize, 0usize);
    for file in corpus() {
        let src = fs::read_to_string(&file).unwrap();
        let result = henosis::parser::parse(&src);
        let table = henosis::symbols::collect(&result.root);
        let resolution = henosis::symbols::resolve(&result.root, &table);
        resolved += resolution.resolved.len();
        unresolved += resolution.unresolved.len();
    }
    assert!(
        resolved >= RESOLVED_FLOOR,
        "已解析名字从 {} 降到 {}",
        RESOLVED_FLOOR,
        resolved
    );
    assert!(
        unresolved <= UNRESOLVED_CEILING,
        "未解析名字从 {} 涨到 {}",
        UNRESOLVED_CEILING,
        unresolved
    );
}

#[test]
fn check_reports_no_errors() {
    let mut bad = Vec::new();
    for file in corpus() {
        let src = fs::read_to_string(&file).unwrap();
        let result = henosis::parser::parse(&src);
        let table = henosis::symbols::collect(&result.root);
        let errors = henosis::check::check(&result.root, &table);
        if !errors.is_empty() {
            let msgs: Vec<String> = errors.iter().map(|e| e.message.clone()).collect();
            bad.push((file, msgs.join("; ")));
        }
    }
    assert!(bad.is_empty(), "检查报错: {bad:#?}");
}
