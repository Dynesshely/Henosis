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
    let mut command = Command::new(compiler_name());
    command
        .arg("-O2")
        .arg("-o")
        .arg(&c_exe)
        .arg(&c_path);
    // Linux 的数学函数在 libm；Windows CRT 自带，不需要也不接受 -lm 的 MSVC 风格。
    if !cfg!(windows) {
        command.arg("-lm");
    }
    let built = command.output().expect("无法启动 C 编译器");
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

/// 把源码降到 MIR 后分别用两个原生后端生成产物（只生成，不编译不运行）。
fn c_of(src: &str) -> String {
    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    henosis::ir_to_c::compile(&mir).expect("C 后端失败")
}

fn llvm_of(src: &str) -> String {
    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    henosis::ir_to_llvm::compile(&mir).expect("LLVM 后端失败")
}

/// 折叠回归：分派表里的**每个**名字，两种写法必须落到同一个入口。
///
/// 判据比「能编过」更严：两段源码生成的产物要**逐字节相同**。产物里的函数名
/// 用**声明处**的写法（`hi_cls_Counter_GetName`、`hi_math_abs_int`），所以任一侧
/// 绕过折叠（自己拼名字、或只在小写名下补表项）都会让两份产物分叉。
///
/// 这一簇缺陷的来源就是「新增方法时只在小写名下加一行」——`Math.Abs` /
/// `(-7).abs()` / `c.getName()` 三条 ignore 全属于此类，所以在这里钉住：
/// 以后往标量实例方法表 / 内建静态表里加项，**两种写法都要能过这条**。
#[test]
fn folded_call_spellings_generate_identical_products() {
    // ---- C 侧：整张标量实例方法表 + 内建静态方法 + 文本方法 + 类方法 ----
    let c_cases: [(&str, &str, &str); 18] = [
        (
            "Math.abs",
            "print(Math.abs(-7))\n",
            "print(Math.Abs(-7))\n",
        ),
        (
            "Math.sign",
            "print(Math.sign(-7))\n",
            "print(Math.Sign(-7))\n",
        ),
        (
            "Math.gcd",
            "print(Math.gcd(12, 18))\n",
            "print(Math.Gcd(12, 18))\n",
        ),
        // 整数接收者上的标量族
        ("int.abs", "print((-7).abs())\n", "print((-7).Abs())\n"),
        (
            "int.sign",
            "print((-7).sign())\n",
            "print((-7).Sign())\n",
        ),
        (
            "int.gcd",
            "print((-6).gcd(4))\n",
            "print((-6).Gcd(4))\n",
        ),
        (
            "int.lcm",
            "print((-6).lcm(4))\n",
            "print((-6).Lcm(4))\n",
        ),
        ("int.pow", "print((2).pow(3))\n", "print((2).Pow(3))\n"),
        (
            "int.clamp",
            "print((5).clamp(0, 3))\n",
            "print((5).Clamp(0, 3))\n",
        ),
        (
            "int.isEven",
            "print((4).isEven())\n",
            "print((4).IsEven())\n",
        ),
        (
            "int.isOdd",
            "print((3).isOdd())\n",
            "print((3).IsOdd())\n",
        ),
        // 浮点接收者上的标量族
        (
            "float.abs",
            "print((2.5).abs())\n",
            "print((2.5).Abs())\n",
        ),
        (
            "float.floor",
            "print((2.5).floor())\n",
            "print((2.5).Floor())\n",
        ),
        (
            "float.ceil",
            "print((2.5).ceil())\n",
            "print((2.5).Ceil())\n",
        ),
        (
            "float.round",
            "print((2.5).round())\n",
            "print((2.5).Round())\n",
        ),
        (
            "float.trunc",
            "print((2.5).trunc())\n",
            "print((2.5).Trunc())\n",
        ),
        // 文本上的方法
        (
            "text.to",
            "print(\"ab\".to(.upper))\n",
            "print(\"ab\".To(.upper))\n",
        ),
        // 用户类方法：声明写 GetName，调用写哪一侧都行
        (
            "class.GetName",
            "class Counter(let n: Integer) {\n    fn GetName() -> Integer => n + 100\n}\nlet c = Counter(n: 1)\nprint(c.getName())\n",
            "class Counter(let n: Integer) {\n    fn GetName() -> Integer => n + 100\n}\nlet c = Counter(n: 1)\nprint(c.GetName())\n",
        ),
    ];
    for &(name, lower, upper) in &c_cases {
        assert_eq!(
            c_of(lower),
            c_of(upper),
            "{name}: 两种写法的 C 产物应逐字节相同"
        );
    }

    // ---- LLVM 侧：只列 LLVM 已支持的项 ----
    //
    // 标量族里 LLVM 目前只有 abs / sign / gcd（`Math.lcm` / `clamp` / `pow` /
    // `floor` / `sqrt` 的静态形态都还没落地），实例形态与静态形态保持同一个
    // 缺口——这里不拿「C 有、LLVM 没有」的项去要求 LLVM，也不因此在 LLVM 里
    // 另造第二张表。
    let llvm_cases: [(&str, &str, &str); 8] = [
        (
            "Math.abs",
            "print(Math.abs(-7))\n",
            "print(Math.Abs(-7))\n",
        ),
        (
            "Math.sign",
            "print(Math.sign(-7))\n",
            "print(Math.Sign(-7))\n",
        ),
        (
            "Math.gcd",
            "print(Math.gcd(12, 18))\n",
            "print(Math.Gcd(12, 18))\n",
        ),
        ("int.abs", "print((-7).abs())\n", "print((-7).Abs())\n"),
        (
            "int.sign",
            "print((-7).sign())\n",
            "print((-7).Sign())\n",
        ),
        (
            "int.gcd",
            "print((-6).gcd(4))\n",
            "print((-6).Gcd(4))\n",
        ),
        (
            "float.abs",
            "print((2.5).abs())\n",
            "print((2.5).Abs())\n",
        ),
        (
            "class.GetName",
            "class Counter(let n: Integer) {\n    fn GetName() -> Integer => n + 100\n}\nlet c = Counter(n: 1)\nprint(c.getName())\n",
            "class Counter(let n: Integer) {\n    fn GetName() -> Integer => n + 100\n}\nlet c = Counter(n: 1)\nprint(c.GetName())\n",
        ),
    ];
    for &(name, lower, upper) in &llvm_cases {
        assert_eq!(
            llvm_of(lower),
            llvm_of(upper),
            "{name}: 两种写法的 LLVM IR 应逐字节相同"
        );
    }
}
