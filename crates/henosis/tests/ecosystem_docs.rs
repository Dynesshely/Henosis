//! 生态文档的完整性检查。
//!
//! 这批文档的读者是"另一个会话"（扩展作者），缺一节就会让实现走偏。

use std::fs;
use std::path::{Path, PathBuf};

fn eco_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/ecosystem")
}

#[test]
fn required_documents_exist() {
    let required = [
        "README.md",
        "textmate.md",
        "semantic-tokens.md",
        "completion.md",
        "lsp.md",
        "extension.md",
    ];
    let mut missing = Vec::new();
    for name in required {
        let path = eco_root().join(name);
        match fs::read_to_string(&path) {
            Ok(src) if src.lines().count() >= 30 => {}
            Ok(_) => missing.push(format!("{name} 过短")),
            Err(_) => missing.push(format!("{name} 不存在")),
        }
    }
    assert!(missing.is_empty(), "生态文档缺失: {missing:#?}");
}

#[test]
fn readme_links_every_document() {
    let readme = fs::read_to_string(eco_root().join("README.md")).unwrap();
    for name in ["textmate.md", "semantic-tokens.md", "completion.md", "lsp.md", "extension.md"] {
        assert!(readme.contains(name), "README 未链接 {name}");
    }
}

#[test]
fn no_banned_constructs_in_ecosystem_docs() {
    let banned = ["unwrap()", "== null", "!= null"];
    let mut bad = Vec::new();
    for entry in fs::read_dir(eco_root()).unwrap().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "md") {
            let src = fs::read_to_string(&path).unwrap();
            for pattern in banned {
                if src.contains(pattern) {
                    bad.push(format!("{} 含 {pattern:?}", path.display()));
                }
            }
        }
    }
    assert!(bad.is_empty(), "文档出现被否掉的写法: {bad:#?}");
}
