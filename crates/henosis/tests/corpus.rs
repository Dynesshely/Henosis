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
