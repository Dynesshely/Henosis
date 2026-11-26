//! P2 的通路验证：`AST → IR → C` 与旧直译产出**规范化后相同**的 C。
//!
//! 0033 §4 的 P2 验收就是这条。当前只覆盖最小子集（字面量 + print），
//! 覆盖面随 `ir_to_c` 的能力增长而扩大——遇到不支持的构造时**跳过而不是放水**：
//! 跳过要显式计数并断言「跳过数 ≤ 已知上限」，否则它会悄悄退化成「什么都不比」。

use std::path::Path;

/// 当前 `ir_to_c` 支持的程序。加进这个列表 = 承诺两条路径产物一致。
const COVERED: &[&str] = &[
    "01-hello.henosis",
    "02-fib.henosis",
    "04-countdown.henosis",
];

fn runnable(name: &str) -> Option<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/runnable").join(name);
    std::fs::read_to_string(path).ok()
}

/// 把浮点 / 临时符号 / 空白按 c-diff 的规则规范化（Rust 版，供单测用）。
///
/// 与 scripts/c-diff.ps1 保持同一套规则；两边都改动时要同步。
fn normalize(text: &str) -> String {
    // 1) 临时符号按出现顺序重编号
    let mut mapped: Vec<(String, u32)> = Vec::new();
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        // 匹配 hi_t<数字> 与 hi_ct*_<数字>
        let rest = &text[index..];
        let prefixes = ["hi_ctdone_", "hi_ctval_", "hi_t"];
        let mut matched = None;
        for prefix in prefixes {
            if let Some(after) = rest.strip_prefix(prefix) {
                let digits: String = after.chars().take_while(|ch| ch.is_ascii_digit()).collect();
                if !digits.is_empty() {
                    matched = Some((prefix, digits));
                    break;
                }
            }
        }
        if let Some((prefix, digits)) = matched {
            let key = format!("{prefix}{digits}");
            let next = if let Some((_, id)) = mapped.iter().find(|(k, _)| *k == key) {
                *id
            } else {
                let id = mapped.len() as u32;
                mapped.push((key.clone(), id));
                id
            };
            out.push_str(&format!("{prefix}T{next}"));
            index += key.len();
            continue;
        }
        let ch = text[index..].chars().next().unwrap();
        out.push(ch);
        index += ch.len_utf8();
    }
    // 2) 空白：去掉行尾、连续空行压成一行
    let mut lines: Vec<String> = Vec::new();
    let mut blank = 0;
    for line in out.split('\n') {
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        lines.push(trimmed.to_string());
    }
    lines.join("\n")
}

#[test]
fn ir_path_matches_direct_path_on_covered_programs() {
    let mut compared = 0;
    for name in COVERED {
        let Some(src) = runnable(name) else {
            panic!("{name} 不存在");
        };
        let old = henosis::cbackend::compile(&src).unwrap_or_else(|e| panic!("{name}: 旧路径失败 {e}"));
        let mir = henosis::lower::lower_source(&src).unwrap_or_else(|e| panic!("{name}: 下降到 MIR 失败 {e}"));
        let new = henosis::ir_to_c::compile(&mir)
            .unwrap_or_else(|e| panic!("{name}: ir_to_c 失败 {e}（若已支持，请加进 COVERED）"));
        assert_eq!(
            normalize(&new),
            normalize(&old),
            "{name}: 两条路径的 C 产物（规范化后）应当相同"
        );
        compared += 1;
    }
    assert!(compared >= 1, "至少要比较一个程序");
}

/// `ir_to_c` 目前只吃最小子集；对不支持的构造必须**明确报错**，不能静默产出残缺代码。
#[test]
fn unsupported_construct_is_rejected_loudly() {
    let src = "let xs = [1, 2]\nprint(xs)";
    let mir = henosis::lower::lower_source(src).expect("下降应当成功");
    let error = henosis::ir_to_c::compile(&mir).expect_err("应当因不支持的构造报错");
    assert!(!error.is_empty(), "报错文案不能为空");
}
