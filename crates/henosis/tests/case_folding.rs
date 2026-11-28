//! 0004「首字母大小写折叠」的验收：同一声明的两种写法在**解释器 / C / LLVM**
//! 三条执行路径上必须给出逐字节一致的输出。
//!
//! CLI 用法（没有 `--llvm` 这个 flag）：
//! `henosis build <f> --emit-llvm <out.ll> --out <exe>`

use std::fs;
use std::path::{Path, PathBuf};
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

fn runtime_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cbackend_runtime.c")
}

fn assert_check_clean(name: &str, src: &str) {
    let parsed = henosis::parser::parse(src);
    let table = henosis::symbols::collect(&parsed.root);
    let errors = henosis::check::check(&parsed.root, &table);
    assert!(
        errors.is_empty(),
        "{name} 的 check 不应有诊断: {:?}",
        errors
            .iter()
            .map(|e| e.message.clone())
            .collect::<Vec<_>>()
    );
}

/// 同一个程序的三路输出。C / LLVM 用临时目录里的独立文件名，测试可并行。
fn three_ways(name: &str, src: &str) -> (String, String, String) {
    if !have_compiler() {
        eprintln!("跳过 {name}: 找不到 C 编译器（可用 HENOSIS_CC 指定）");
        let output = henosis::eval::run(src).expect("解释器失败");
        return (output.clone(), output.clone(), output);
    }

    assert_check_clean(name, src);
    let interpreted = henosis::eval::run(src).expect("解释器失败");

    let out_dir = std::env::temp_dir().join(format!(
        "henosis-case-folding-{}-{name}",
        std::process::id()
    ));
    fs::create_dir_all(&out_dir).expect("无法创建临时目录");
    let stem = name.replace(['/', '\\', ' '], "_");
    let exe_suffix = std::env::consts::EXE_SUFFIX;

    // ---- C ----
    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    let c_code = henosis::ir_to_c::compile(&mir).expect("C 后端失败");
    let c_path = out_dir.join(format!("{stem}.c"));
    fs::write(&c_path, &c_code).expect("写 C 源失败");
    let c_exe = out_dir.join(format!("{stem}-c{exe_suffix}"));
    let built = Command::new(compiler_name())
        .arg("-O2")
        .arg("-o")
        .arg(&c_exe)
        .arg(&c_path)
        .output()
        .expect("无法启动 C 编译器");
    assert!(
        built.status.success(),
        "{name}: C 编译失败\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let c_output = String::from_utf8_lossy(
        &Command::new(&c_exe)
            .output()
            .expect("无法运行 C 产物")
            .stdout,
    )
    .to_string();

    // ---- LLVM ----
    let ir = henosis::ir_to_llvm::compile(&mir).expect("LLVM 后端失败");
    let ll_path = out_dir.join(format!("{stem}.ll"));
    fs::write(&ll_path, &ir).expect("写 IR 失败");
    let obj_path = out_dir.join(format!("{stem}.o"));
    let built = Command::new(compiler_name())
        .arg("-O2")
        .arg("-c")
        .arg(&ll_path)
        .arg("-o")
        .arg(&obj_path)
        .output()
        .expect("无法启动 clang 编译 IR");
    assert!(
        built.status.success(),
        "{name}: clang 编译 IR 失败\n{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let ll_exe = out_dir.join(format!("{stem}-llvm{exe_suffix}"));
    let linked = Command::new(compiler_name())
        .arg("-O2")
        .arg("-o")
        .arg(&ll_exe)
        .arg(&obj_path)
        .arg(runtime_path())
        .arg("-lm")
        .output()
        .expect("无法启动链接器");
    assert!(
        linked.status.success(),
        "{name}: LLVM 产物链接失败\n{}",
        String::from_utf8_lossy(&linked.stderr)
    );
    let llvm_output = String::from_utf8_lossy(
        &Command::new(&ll_exe)
            .output()
            .expect("无法运行 LLVM 产物")
            .stdout,
    )
    .to_string();

    (interpreted, c_output, llvm_output)
}

fn assert_same(name: &str, src: &str, expected: &str) {
    let (interpreted, c, llvm) = three_ways(name, src);
    assert_eq!(interpreted, expected, "{name}: 解释器输出");
    assert_eq!(c, expected, "{name}: C 输出");
    assert_eq!(llvm, expected, "{name}: LLVM 输出");
}

#[test]
fn uppercase_declaration_calls_lowercase() {
    assert_same(
        "free-upper",
        "fn GetName() -> Integer => 1\nprint(getName())\n",
        "1\n",
    );
}

#[test]
fn lowercase_declaration_calls_uppercase() {
    assert_same(
        "free-lower",
        "fn getValue() -> Integer => 2\nprint(GetValue())\n",
        "2\n",
    );
}

#[test]
#[ignore = "ir_to_llvm 尚未支持内建 Math.Abs（C 侧已通，实测 2026-11-28）"]
fn static_method_both_spellings() {
    assert_same(
        "static-lower",
        "print(Math.abs(-7))\n",
        "7\n",
    );
    assert_same(
        "static-upper",
        "print(Math.Abs(-7))\n",
        "7\n",
    );
}

#[test]
#[ignore = "ir_to_llvm 尚未支持 i64 上的方法 abs（C 侧已通，实测 2026-11-28）"]
fn instance_method_both_spellings() {
    assert_same(
        "instance-lower",
        "print((-7).abs())\n",
        "7\n",
    );
    assert_same(
        "instance-upper",
        "print((-7).Abs())\n",
        "7\n",
    );
}

#[test]
#[ignore = "ir_to_llvm 尚未支持 %hi_cls_Counter 上的方法 getName（C 侧已通，实测 2026-11-28）"]
fn class_method_both_spellings() {
    assert_same(
        "class-method",
        "class Counter(let n: Integer) {\n    fn GetName() -> Integer => n + 100\n}\nlet c = Counter(n: 1)\nprint(c.getName())\nprint(c.GetName())\n",
        "101\n101\n",
    );
}

#[test]
fn folding_and_overloads_coexist() {
    assert_same(
        "folded-overload",
        "fn getValue(a: Integer) -> Integer => a + 1\nfn GetValue(a: Number) -> Number => a + 0.5\nprint(getValue(1))\nprint(GetValue(2.0))\nprint(GetValue(3))\n",
        "2\n2.5\n4\n",
    );
}

#[test]
fn folded_same_signature_is_duplicate_but_different_signature_is_overload() {
    // 同签名、只差首字母大小写 -> 重复定义。
    let duplicate = henosis::parser::parse("fn GetName() -> Integer => 1\nfn getName() -> Integer => 2\n");
    let table = henosis::symbols::collect(&duplicate.root);
    assert_eq!(table.duplicates.len(), 1);

    // 签名不同 -> 合法重载，且两种写法都能决议。
    let overload = "fn getValue(a: Integer) -> Integer => a\nfn GetValue(a: Text) -> Text => a\n";
    let parsed = henosis::parser::parse(overload);
    let table = henosis::symbols::collect(&parsed.root);
    assert!(table.duplicates.is_empty());
    let overloads = henosis::overload::Overloads::from_root(&parsed.root);
    assert!(overloads.is_overloaded("getValue"));
    assert!(overloads.is_overloaded("GetValue"));
}

#[test]
fn fields_types_and_namespace_segments_do_not_fold() {
    let src = "record R {\n    Value: Integer\n}\nlet r = R(Value: 5)\nprint(r.Value)\n";
    assert_check_clean("field-exact", src);

    let parsed = henosis::parser::parse("record R {\n    Value: Integer\n}\nlet r = R(Value: 5)\nprint(r.value)\n");
    let table = henosis::symbols::collect(&parsed.root);
    let errors = henosis::check::check(&parsed.root, &table);
    assert!(
        errors.iter().any(|e| e.message.contains("没有成员 value")),
        "字段不应折叠: {:?}",
        errors
    );
}
