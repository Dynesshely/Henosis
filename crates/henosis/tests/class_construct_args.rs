//! 构造实参的落位：解释器 / C / LLVM **三路**逐字节一致。
//!
//! 缺陷原貌（2026-11-30）：`P(1, 2)`（全位置实参）在解释器报
//! 「未定义的变量 x」——解释器把实参的 `text` 当字段名，位置实参没有名字，
//! 于是造出名字为空串的字段；两个原生后端反而是对的（位置对应字段顺序）。
//! 三路的语义基准在这里**反过来**错了一路，留着它最危险的地方是修好之后
//! 有人会以为是两个后端错了。
//!
//! 为什么单开一个文件而不并进 `native_parity.rs`：本任务与另一个会话在同一个
//! 工作树上并行（`git status` 里 `native_parity.rs` 是 `M`，那边正在追加
//! 继承字段的用例）。按仓库 AGENTS.md「别人正在编辑的文件不要动」，用例放新文件，
//! 两边的 hunk 不互相踩。

mod common;

use std::fs;
use std::process::Command;

fn compiler_name() -> String {
    std::env::var("HENOSIS_CC").unwrap_or_else(|_| {
        if cfg!(windows) {
            "clang".to_string()
        } else {
            "cc".to_string()
        }
    })
}

fn have_compiler() -> bool {
    Command::new(compiler_name())
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// 走真实 CLI 的三路对拍：解释器的输出先断言成**字面量**（它不是自动正确的基准，
/// 这条缺陷就是解释器错），再要求两个产物逐字节相同。
fn run_three_way(name: &str, src: &str, expected: &str) {
    if !have_compiler() {
        eprintln!("跳过：找不到 C 编译器（可用 HENOSIS_CC 指定）");
        return;
    }
    let interpreter = henosis::eval::run(src)
        .unwrap_or_else(|e| panic!("{name}: 解释器失败 {}: {}", e.line, e.message));
    assert_eq!(
        interpreter, expected,
        "{name}: 解释器的语义基准变了：{interpreter:?}"
    );
    let out_dir = common::ScratchDir::new("class-construct-args");
    let src_path = out_dir.join(format!("{name}.henosis"));
    fs::write(&src_path, src).unwrap();
    for (flavor, extra) in [("C", None), ("LLVM", Some("--emit-llvm"))] {
        let exe = out_dir.join(format!("{name}-{flavor}{}", std::env::consts::EXE_SUFFIX));
        let mut command = Command::new(env!("CARGO_BIN_EXE_henosis"));
        command
            .arg("build")
            .arg(&src_path)
            .arg(format!("--out={}", exe.display()));
        if let Some(flag) = extra {
            command.arg(flag);
        }
        let build = command.output().unwrap();
        assert!(
            build.status.success(),
            "{name}: {flavor} 后端构建失败\n{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let run = Command::new(&exe).output().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&run.stdout),
            expected,
            "{name}: {flavor} 产物输出与解释器不一致"
        );
    }
}

/// 位置实参按**声明顺序**绑定字段：`P(1, 2)` → `1` / `2`。
const POSITIONAL: &str = r#"class P(let x: Integer, let y: Integer) {
    fn showX() -> Integer => x
    fn showY() -> Integer => y
}

let a = P(1, 2)
print(a.showX())
print(a.showY())
"#;

#[test]
fn positional_arguments_bind_in_declaration_order() {
    run_three_way("positional", POSITIONAL, "1\n2\n");
}

/// 全命名（顺序无关）：这条一直是三路一致的，别修坏。
const NAMED: &str = r#"class P(let x: Integer, let y: Integer) {
    fn showX() -> Integer => x
    fn showY() -> Integer => y
}

let a = P(x: 1, y: 2)
let b = P(y: 2, x: 1)
print(a.showX())
print(a.showY())
print(b.showX())
print(b.showY())
"#;

#[test]
fn fully_named_arguments_bind_by_name() {
    run_three_way("named", NAMED, "1\n2\n1\n2\n");
}

/// 位置 + 命名混用：位置实参填下一个未占用的字段。
///
/// 语言文档没规定这条；按两个后端今天的行为定（`P(1, y: 2)` → `1` / `2`），
/// 解释器跟上，三路一致。
const MIXED: &str = r#"class P(let x: Integer, let y: Integer) {
    fn showX() -> Integer => x
    fn showY() -> Integer => y
}

let a = P(1, y: 2)
print(a.showX())
print(a.showY())
"#;

#[test]
fn positional_and_named_arguments_mix() {
    run_three_way("mixed", MIXED, "1\n2\n");
}

/// 缺字段是**零初始化**，不是报错：两个后端的构造器按字段布局落零，解释器同值。
///
/// 这里只用**全位置**的 `P(1)`：`P(y: 2)`（命名 + 缺字段）解释器给 `0` / `2`、
/// C 也给 `0` / `2`，但 LLVM 今天构建失败——`lower` 给缺的格子补的是
/// `Literal(Null)`，`ir_to_llvm` 报「尚未支持的值：Literal(Null)」。
/// 那是 `lower` / 后端侧的问题，不在本次改动的边界内；解释器这一侧由
/// `eval.rs` 的 `class_missing_constructor_fields_are_zero_initialized` 钉住。
const PARTIAL: &str = r#"class P(let x: Integer, let y: Integer) {
    fn showX() -> Integer => x
    fn showY() -> Integer => y
}

let a = P(1)
print(a.showX())
print(a.showY())
"#;

#[test]
fn missing_fields_are_zero_initialized() {
    run_three_way("partial", PARTIAL, "1\n0\n");
}

/// 类体字段也在构造顺序里：头部构造字段在前、类体字段在后（`TypeLayout.fields` 同）。
const BODY_FIELDS: &str = r#"class C(let head: Integer) {
    body: Integer

    fn showHead() -> Integer => head
    fn showBody() -> Integer => body
}

let c = C(1, 2)
print(c.showHead())
print(c.showBody())
"#;

#[test]
fn body_fields_follow_header_fields() {
    run_three_way("body-fields", BODY_FIELDS, "1\n2\n");
}

/// 构造实参只求值**一次**：`P(bump())` 的副作用不能跑两遍
/// （解释器的类 / record 分支以前各自又求值了一遍）。
const SINGLE_EVAL: &str = r#"var n = 0

class P(let x: Integer) {
    fn show() -> Integer => x
}

fn bump() -> Integer {
    n += 1
    n
}

let p = P(bump())
print(p.show())
print(n)
"#;

#[test]
fn constructor_arguments_are_evaluated_once() {
    run_three_way("single-eval", SINGLE_EVAL, "1\n1\n");
}

/// 多余实参：三路都**明确报错**（解释器在运行期，两个后端在生成阶段）。
#[test]
fn too_many_constructor_arguments_is_rejected_everywhere() {
    let src = "class P(let x: Integer, let y: Integer) {\n    fn showX() -> Integer => x\n}\nlet a = P(1, 2, 3)\nprint(a.showX())\n";
    let error = henosis::eval::run(src).expect_err("解释器必须拒绝多余实参");
    assert!(
        error.message.contains("实参过多"),
        "解释器报错没点明实参过多：{}",
        error.message
    );
    // 下降阶段对**全位置**构造不重排（源码顺序就是字段顺序），多余实参留到生成侧
    // 按布局判定——所以这里 lower_source 仍应成功，两个后端各自拒绝。
    let mir = henosis::lower::lower_source(src)
        .unwrap_or_else(|e| panic!("下降不该在这里失败：{}", e.message));
    let c = henosis::ir_to_c::compile(&mir).expect_err("C 后端必须拒绝多余实参");
    assert!(
        c.contains("实参比字段多"),
        "C 侧报错没点明实参比字段多：{c}"
    );
    let ll = henosis::ir_to_llvm::compile(&mir).expect_err("LLVM 后端必须拒绝多余实参");
    assert!(
        ll.contains("字段只有"),
        "LLVM 侧报错没点明实参比字段多：{ll}"
    );
}
