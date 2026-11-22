//! 标准库文档的"门面纪律"测试。
//!
//! 文档是标准库的 API 面——它和代码一样必须被机器检查，否则会慢慢漂移。

use std::fs;
use std::path::{Path, PathBuf};

fn docs_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/stdlib")
}

fn module_docs() -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "md")
                && path.file_name().is_some_and(|n| n != "README.md")
            {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(&docs_root(), &mut out);
    out.sort();
    out
}

const REQUIRED_SECTIONS: &[&str] = &["## 入口", "## 函数表", "## 示例", "## 边界", "## 待定"];

#[test]
fn every_module_doc_has_required_sections() {
    let docs = module_docs();
    assert!(!docs.is_empty(), "docs/stdlib 下没有模块文档");
    let mut bad = Vec::new();
    for doc in &docs {
        let src = fs::read_to_string(doc).unwrap();
        for section in REQUIRED_SECTIONS {
            if !src.contains(section) {
                bad.push(format!("{} 缺少 {}", doc.display(), section));
            }
        }
    }
    assert!(bad.is_empty(), "模块文档结构不合规: {bad:#?}");
}

#[test]
fn no_banned_constructs_in_docs() {
    let banned: [(&str, &str); 4] = [
        ("unwrap", "标准库不提供 unwrap"),
        ("== null", "空值判定只能用 is / is not"),
        ("!= null", "空值判定只能用 is / is not"),
        (".toUpper(", "闭合选项集应写成 .to(.upper)"),
    ];
    let mut bad = Vec::new();
    for doc in &module_docs() {
        let src = fs::read_to_string(doc).unwrap();
        for (pattern, why) in banned {
            if src.contains(pattern) {
                bad.push(format!("{} 含 {pattern:?}（{why}）", doc.display()));
            }
        }
    }
    assert!(bad.is_empty(), "文档出现被否掉的写法: {bad:#?}");
}

#[test]
fn code_fences_are_tagged_henosis() {
    let mut bad = Vec::new();
    for doc in &module_docs() {
        let src = fs::read_to_string(doc).unwrap();
        for line in src.lines() {
            if let Some(rest) = line.strip_prefix("```") {
                let tag = rest.trim();
                if !tag.is_empty() && tag != "henosis" && tag != "markdown" {
                    bad.push(format!("{} 的代码块标记为 {tag:?}", doc.display()));
                }
            }
        }
    }
    assert!(bad.is_empty(), "代码块标记异常: {bad:#?}");
}
