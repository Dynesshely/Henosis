//! 「被函数引用的顶层变量」两处统计必须一致。
//!
//! 同一件事现在有两个实现：
//!
//! - AST 名字扫描 `lower::names_used_in_functions`（两个直译后端用它，因为拿不到 MIR）；
//! - 下降阶段按槽统计的 `GlobalVar.referenced_by_function`（`ir_to_*` 用它）。
//!
//! 两处曾经**各抄一份并一起错**：都整棵跳过 `NodeKind::Param`，于是 `print(g)`
//! 这类只在调用实参里出现的引用两边都统计不到。这条测试守的就是「别再漂」。

use std::collections::HashSet;
use std::path::Path;

fn runnable_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/runnable")
}

#[test]
fn ast_name_scan_agrees_with_mir_flags() {
    let mut files: Vec<_> = std::fs::read_dir(runnable_dir())
        .expect("读不到 examples/runnable")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "henosis"))
        .collect();
    files.sort();

    let mut checked = 0usize;
    let mut bad = Vec::new();
    for path in files {
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let src = std::fs::read_to_string(&path).expect("读不到用例");
        let parsed = henosis::parser::parse(&src);
        let ast_names = henosis::lower::names_used_in_functions(&parsed.root);
        // 下降还没有覆盖全部构造：降不动的用例跳过，不当作失败。
        let Ok(mir) = henosis::lower::lower_source(&src) else {
            continue;
        };
        let from_ast: HashSet<&str> = mir
            .globals
            .iter()
            .filter(|global| ast_names.contains(&global.name))
            .map(|global| global.name.as_str())
            .collect();
        let from_mir: HashSet<&str> = mir
            .globals
            .iter()
            .filter(|global| global.referenced_by_function)
            .map(|global| global.name.as_str())
            .collect();
        if !mir.globals.is_empty() {
            checked += 1;
        }
        if from_ast != from_mir {
            bad.push(format!("{name}: AST {from_ast:?} / MIR {from_mir:?}"));
        }
    }
    assert!(bad.is_empty(), "两处统计不一致：\n{}", bad.join("\n"));
    assert!(checked > 0, "一个带顶层变量的用例都没检查到，这条测试失去了作用");
}
