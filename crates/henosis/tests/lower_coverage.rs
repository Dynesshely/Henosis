//! AST → MIR 下降的**真实程序覆盖**守护。
//!
//! `lower.rs` 自己的单测都是我自己挑的用例；这里换一批**别人写的**程序——
//! `examples/runnable` 的 30 个 runnable 必须都能完整下降到 MIR，
//! 例外清单显式登记（知道差在哪，比「恰好跑过」可靠）。
//!
//! 这一层能抓到单测抓不到的东西：**用真实程序时**，
//! `09-lambdas` 曾因为「顶层 Decl 只登记 GlobalVar、把初值整个丢掉」而闭包数为 0——
//! 那个 bug 所有单测都绿。

use std::fs;
use std::path::Path;

/// 已知的下降缺口：文件名 + 期望错误里出现的关键词。
///
/// 加进这个表等于承认「这个程序还不能下降」；修好之后要从这里删掉，
/// 否则 `known_gaps_are_still_gaps` 会因为「本应失败却通过了」而红。
const KNOWN_GAPS: &[(&str, &str)] = &[(
    "27-metaprogramming.henosis",
    "comptime 尚未下降到 MIR",
)];

#[test]
fn every_runnable_program_lowers_to_mir() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/runnable");
    let mut lowered = 0;
    let mut failures = Vec::new();
    for entry in fs::read_dir(&root).expect("examples/runnable 应当存在") {
        let path = entry.unwrap().path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("henosis") {
            continue;
        }
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let src = fs::read_to_string(&path).unwrap();
        match henosis::lower::lower_source(&src) {
            Ok(_) => {
                lowered += 1;
                if let Some((_, marker)) = KNOWN_GAPS.iter().find(|(file, _)| *file == name) {
                    failures.push(format!("{name}: 已能从缺口清单里删掉（{marker}）"));
                }
            }
            Err(error) => {
                match KNOWN_GAPS.iter().find(|(file, _)| *file == name) {
                    Some((_, marker)) => {
                        if !error.message.contains(marker) {
                            failures.push(format!("{name}: 失败原因变了，期望含「{marker}」，实得「{error}」"));
                        }
                    }
                    None => failures.push(format!("{name}: {error}")),
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "下降覆盖出现意外（通过 {lowered} 个）：\n{}",
        failures.join("\n")
    );
}

/// 缺口清单本身要诚实：登记却已能下降 = 清单过期；登记了但报的是别的错 = 归因错了。
#[test]
fn known_gaps_are_still_gaps() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/runnable");
    for (file, marker) in KNOWN_GAPS {
        let path = root.join(file);
        assert!(path.exists(), "缺口清单里登记了不存在的程序：{file}");
        let src = fs::read_to_string(&path).unwrap();
        match henosis::lower::lower_source(&src) {
            Ok(_) => panic!("{file} 已能下降，请从 KNOWN_GAPS 删掉"),
            Err(error) => assert!(
                error.message.contains(marker),
                "{file} 的失败原因变了：期望含「{marker}」，实得「{error}」"
            ),
        }
    }
}