//! 可运行示例的端到端验收：程序输出必须与同名 `.out` 完全一致。

use std::fs;
use std::path::{Path, PathBuf};

fn runnable_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/runnable")
}

#[test]
fn runnable_examples_match_expected_output() {
    let dir = runnable_dir();
    let mut programs: Vec<PathBuf> = fs::read_dir(&dir)
        .expect("缺少 examples/runnable")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "henosis"))
        .collect();
    programs.sort();
    assert!(!programs.is_empty(), "examples/runnable 下没有程序");

    let mut failures = Vec::new();
    for program in programs {
        let src = fs::read_to_string(&program).unwrap();
        let expected_path = program.with_extension("out");
        let expected = fs::read_to_string(&expected_path)
            .unwrap_or_else(|_| panic!("缺少 {} ", expected_path.display()));
        match henosis::eval::run(&src) {
            Ok(actual) => {
                if actual != expected {
                    failures.push(format!(
                        "{} 输出不符\n--- 期望 ---\n{expected}\n--- 实际 ---\n{actual}",
                        program.display()
                    ));
                }
            }
            Err(e) => failures.push(format!("{} 运行失败 ({}): {}", program.display(), e.line, e.message)),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}
