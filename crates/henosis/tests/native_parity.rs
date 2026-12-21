//! 原生后端（C / LLVM）本轮补齐的表达力验收：
//!
//! - 连字符标识符的编码（C 与 LLVM 必须落成同一批符号）；
//! - 顶层变量提升成全局变量（函数体里能读到）；
//! - `main()` / `main() -> Integer` 的入口签名；
//! - 表达式 if（`let v = if c then a else b`）；
//! - break / continue；
//! - LLVM 的下标读 / 写与同名局部变量的 alloca 唯一化。
//!
//! 每个用例都要求三路（解释器 / C / LLVM）**逐字节**一致。

mod common;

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

fn runnable_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/runnable")
}

/// 取 `.ll` 里第一个带指定类型的**模块级全局**的名字（`@gs0` 之类）。
///
/// MIR 路径的模块级槽按序号命名，不再是旧直译的 `@g_g.slot`；名字本身不是语义，
/// 「顶层变量被提升成模块级 global，函数体通过指针读写它」才是。
fn module_global(ir: &str, type_marker: &str) -> String {
    for line in ir.lines() {
        let line = line.trim();
        if line.starts_with('@') && line.contains(" = global ") && line.contains(type_marker) {
            if let Some(name) = line.split(" = global ").next() {
                return name.trim().to_string();
            }
        }
    }
    panic!("LLVM 产物里没有类型含 {type_marker:?} 的模块级全局：\n{ir}");
}

/// 小容量欧拉筛：与 examples/scenarios/algorithms/02-primes 同形（连字符标识符、
/// 顶层数组被函数引用、break when、not、列表下标读与写），规模缩到能秒跑。
const PRIMES: &str = r#"let prv_capacity = `80`
let prv_n        = 60

var primes       = [ ... prv_capacity ]
var count        = 0
var is-composite = [ ... prv_capacity ] filled with false

fn get-primes(n: Integer) -> List<int> {
    for i in 2...n {
        primes[count] = i then count += 1 when not is-composite[i]
        var j = 0 then while primes[j] * i <= n {
            is-composite[primes[j] * i] = true
            break when i mod primes[j] == 0
            j += 1
        }
    }
    primes
}

main() {
    print(get-primes(prv_n).take(count))
}
"#;

/// 同一函数里两处 for 绑定同名变量 + 嵌套块里重名的 let（LLVM alloca 不能撞名）。
const SAME_NAME_BINDINGS: &str = r#"fn twice(n: Integer) -> List<int> {
    var out = [ ... n ]
    var k = 0
    for i in 0...n - 1 {
        out[i] = i
    }
    for i in 0...n - 1 {
        let x = out[i]
        if x mod 2 == 0 {
            out[k] = x
            k += 1
        }
    }
    out
}

let base = 6
main() {
    print(twice(base).take(3))
}
"#;

/// 表达式 if + 顶层变量被函数引用 + continue。
const IF_EXPR: &str = r#"let mode = "odd"

fn classify(n: Integer) -> Text {
    if n mod 2 == 0 {
        "even"
    } else {
        "odd"
    }
}

fn only-odd(limit: Integer) -> List<int> {
    var out = [ ... limit ]
    var k = 0
    for i in 0...limit - 1 {
        continue when i mod 2 == 0
        out[k] = i
        k += 1
    }
    out
}

main() {
    let label = if mode == "odd" then "奇" else "偶"
    print(label)
    print(classify(4))
    print(only-odd(6).take(2))
}
"#;

/// 三路对拍：解释器 / C 后端 / LLVM 后端逐字节一致。
///
/// **走真实 CLI**（`CARGO_BIN_EXE_henosis`）而不是手搓 clang：后者只把
/// `cbackend_runtime.c` 作为第二个翻译单元参与链接，**不链 henosis-rt 静态库**，
/// 因此凡是调用 `rt_time_*` / `rt_regex_*` / `rt_net_*` 等符号的程序（标准库的时间、
/// 正则、网络部分）在 LLVM 路线上会「undefined reference」链接失败。
/// 那意味着三路对拍**覆盖不到标准库**——而这正是三个后端重复实现最多的区域。
///
/// 代价：失去对 `.ll` 文本本身的直接断言（那条由 `assert_allocas_only_in_entry`
/// 等专门的产物测试承担），换来的是「凡能构建的程序都能对拍」。
fn run_three_way(name: &str, src: &str) {
    if !have_compiler() {
        eprintln!("跳过：找不到 C 编译器（可用 HENOSIS_CC 指定）");
        return;
    }
    let expected = henosis::eval::run(src)
        .unwrap_or_else(|e| panic!("{name}: 解释器失败 {}: {}", e.line, e.message));
    // 每个用例独占目录：两个 `cargo test` 进程并跑时不能抢同一批 .exe（见 tests/common/mod.rs）。
    let out_dir = common::ScratchDir::new("native-parity");
    let src_path = out_dir.join(format!("{name}.henosis"));
    fs::write(&src_path, src).unwrap();

    // C 路线：真实 build（链接 henosis-rt，与用户拿到的产物一致）
    let c_exe = out_dir.join(format!("{name}-c{}", std::env::consts::EXE_SUFFIX));
    let c_build = Command::new(env!("CARGO_BIN_EXE_henosis"))
        .arg("build")
        .arg(&src_path)
        .arg(format!("--out={}", c_exe.display()))
        .output()
        .unwrap();
    assert!(
        c_build.status.success(),
        "{name}: C 后端构建失败\n{}",
        String::from_utf8_lossy(&c_build.stderr)
    );
    let c_run = Command::new(&c_exe).output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&c_run.stdout),
        expected,
        "{name}: C 产物输出与解释器不一致"
    );

    // LLVM 路线：同样走真实 build（带 --emit-llvm 让 .ll 也落盘，便于排查）
    let ll_exe = out_dir.join(format!("{name}-ll{}", std::env::consts::EXE_SUFFIX));
    let ll_ir = out_dir.join(format!("{name}.ll"));
    let ll_build = Command::new(env!("CARGO_BIN_EXE_henosis"))
        .arg("build")
        .arg(&src_path)
        .arg(format!("--emit-llvm={}", ll_ir.display()))
        .arg(format!("--out={}", ll_exe.display()))
        .output()
        .unwrap();
    assert!(
        ll_build.status.success(),
        "{name}: LLVM 后端构建失败\n{}",
        String::from_utf8_lossy(&ll_build.stderr)
    );
    let ll_run = Command::new(&ll_exe).output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&ll_run.stdout),
        expected,
        "{name}: LLVM 产物输出与解释器不一致"
    );
    assert_eq!(
        c_run.stderr, ll_run.stderr,
        "{name}: 两个后端的 stderr 不一致"
    );
}

#[test]
fn primes_like_program_runs_three_way() {
    run_three_way("primes", PRIMES);
}

#[test]
fn duplicate_loop_binding_names_run_three_way() {
    run_three_way("bindings", SAME_NAME_BINDINGS);
}

#[test]
fn expression_if_and_continue_run_three_way() {
    run_three_way("ifexpr", IF_EXPR);
}

/// 表达式 if 作**函数尾表达式**：`if n < 2 then n else fib(n - 1) + fib(n - 2)`。
///
/// 回归背景（2026-11-28，`examples/bench/light/01-fib.henosis` 的最小形状）：
/// 下降阶段的分支只认 Block，表达式 if 的两个分支于是被降成语句——else 整段丢掉、
/// then 的值降成一句 Expr，函数体尾值为空。两个后端各自补上默认 `return 0`：
/// **不报错、能编译、解释器 55 / C 0 / LLVM 0**。
///
/// 它能活到今天，是因为旧的三路判据只比「两条 C 路径产物相同」——两边都错所以一直绿。
/// 这条测试的基准是解释器，才真正证明了「对」，而不只是「一致」。
const TAIL_IF_EXPRESSION: &str = r#"fn fib(n: Integer) -> Integer {
    if n < 2 then n else fib(n - 1) + fib(n - 2)
}

print(fib(10))
"#;

#[test]
fn tail_if_expression_runs_three_way() {
    let expected = henosis::eval::run(TAIL_IF_EXPRESSION).expect("解释器执行失败");
    assert_eq!(expected, "55\n", "fib(10) 的语义基准变了：{expected:?}");
    run_three_way("tail-if-expression", TAIL_IF_EXPRESSION);
}

/// 表达式 if 作 `let` 初值：同一个缺陷的对照形态——它一直是对的，
/// 因为这里走的是 `Value::If` 而不是语句 `Stmt::If`。三条一起钉，防止「修一条坏两条」。
const LET_IF_EXPRESSION: &str = r#"fn pick(n: Integer) -> Text {
    let label = if n mod 2 == 0 then "even" else "odd"
    label
}

print(pick(4))
print(pick(5))
"#;

#[test]
fn let_initializer_if_expression_runs_three_way() {
    let expected = henosis::eval::run(LET_IF_EXPRESSION).expect("解释器执行失败");
    assert_eq!(expected, "even\nodd\n", "let 初值形态的语义基准变了：{expected:?}");
    run_three_way("let-if-expression", LET_IF_EXPRESSION);
}

/// 表达式 if 作 `return` 的参数（`return if … then … else …`）。
const RETURN_IF_EXPRESSION: &str = r#"fn sign(n: Integer) -> Integer {
    return if n < 0 then -1 else 1
}

print(sign(-7))
print(sign(9))
"#;

#[test]
fn return_argument_if_expression_runs_three_way() {
    let expected = henosis::eval::run(RETURN_IF_EXPRESSION).expect("解释器执行失败");
    assert_eq!(expected, "-1\n1\n", "return 参数形态的语义基准变了：{expected:?}");
    run_three_way("return-if-expression", RETURN_IF_EXPRESSION);
}

/// 前向调用：调用写在被调用函数**之前**。
///
/// 缺陷原貌（C 后端）：函数定义按源码顺序生成，而原型是紧贴各自定义发的，
/// 于是 `relay` 里的 `show()` 落在 `show` 的声明之前，clang 直接拒绝：
///
/// ```text
/// error: call to undeclared function 'show'; ISO C99 and later do not support
///        implicit function declarations [-Wimplicit-function-declaration]
/// ```
///
/// 解释器与 LLVM 后端都输出 `1`，只有 C 编译失败。修法是**所有函数的原型
/// 统一发在所有定义之前**（原型与定义用同一套签名推导）。
const FORWARD_CALL: &str = r#"fn relay() -> None {
    show()
}

fn show() -> None {
    print(1)
}

relay()
"#;

#[test]
fn forward_call_runs_three_way() {
    let expected = henosis::eval::run(FORWARD_CALL).expect("解释器执行失败");
    assert_eq!(expected, "1\n", "前向调用的语义基准变了：{expected:?}");
    run_three_way("forward-call", FORWARD_CALL);
}

/// 互相调用 A↔B：两个方向各有一处「调用在前、定义在后」。
///
/// 前向调用修好之前，这一条在 C 后端是**两次**编译失败（`is-even` 看不到
/// `is-odd`，`is-odd` 也看不到 `is-even`）。也顺带钉住递归返回值：
/// 两个函数都是非 void，原型与定义的返回类型必须一致（否则是
/// `conflicting types for 'is-odd'` 而不是 undeclared）。
const MUTUAL_CALL: &str = r#"fn is-even(n: Integer) -> Boolean {
    if n == 0 {
        return true
    }
    return is-odd(n - 1)
}

fn is-odd(n: Integer) -> Boolean {
    if n == 0 {
        return false
    }
    return is-even(n - 1)
}

print(is-even(6))
print(is-odd(7))
print(is-even(3))
"#;

/// 无返回标注 + 前向调用链：`a` 调 `b`、`c` 调 `a`，三条都定义在源码里。
///
/// 这一条钉的是**原型与定义的返回类型必须按同一顺序结算**：`fn a() { b() }`
/// 的签名取决于 `b` 是不是 None，若原型按「预登记表」算、定义按「已结算表」算，
/// 就会算出两种返回类型，C 侧报的是 `conflicting types`（比 undeclared 更难查）。
const UNANNOTATED_CHAIN: &str = r#"fn a() {
    b()
}

fn b() {
    print(1)
}

fn c() {
    a()
}

c()
"#;

#[test]
fn unannotated_forward_chain_runs_three_way() {
    let expected = henosis::eval::run(UNANNOTATED_CHAIN).expect("解释器执行失败");
    assert_eq!(expected, "1\n", "无标注函数链的语义基准变了：{expected:?}");
    run_three_way("unannotated-chain", UNANNOTATED_CHAIN);
}

#[test]
fn mutual_recursion_runs_three_way() {
    let expected = henosis::eval::run(MUTUAL_CALL).expect("解释器执行失败");
    assert_eq!(
        expected, "true\ntrue\nfalse\n",
        "互相调用的语义基准变了：{expected:?}"
    );
    run_three_way("mutual-call", MUTUAL_CALL);
}

/// 布尔语义：**以解释器为准**，三个后端都必须输出 true / false。
///
/// 缺陷（0034 §6.1 第五例）：C 后端在**表达式位置**对（`print(1 < 2)` → true），
/// 在**变量位置**错（`print(a)` → 1）。根因是 Boolean 的 C 类型就是 `int`，
/// 而整数是 `hi_int`——旧代码把两者并进同一个类型登记，于是按变量名查类型时
/// 认不出布尔，一路落到 `hi_print_int`。LLVM 后端是同一个分裂的另一份实现。
///
/// 判据不能是「两个原生后端互相一致」：它们会一起错。这里用解释器的输出做基准。
const BOOLEAN_PRINTS: &str = r#"let a = 1 < 2
let b = 1 > 2

// 表达式位置：修复前就对，用来钉住「不能为了修变量位置把这里改坏」
print(1 < 2)
print(3 > 4)

// 变量位置：本条用例的主目标
print(a)
print(b)

// 插值：值位置走 hi_fmt_* 池，与逐段 print 是另一条路径
print("{a} and {b}")

// 赋值收窄：var c = false 之后 c = a
var c = false
c = a
print(c)
print("c={c}")


// 函数返回 / 实参 / 取反
fn is-big(n: Integer) -> Boolean {
    return n > 10
}
let big = is-big(11)
print(big)
print(is-big(3))
print(not big)
print(not is-big(3))

fn shout(flag: Boolean) -> None {
    print(flag)
}
shout(big)
shout(c)

// 记录的 Boolean 字段
record Flag {
    on: Boolean
}
let f = Flag(on: a)
print(f.on)

if a {
    print("if-true")
}
"#;

#[test]
fn boolean_prints_run_three_way() {
    // 先把语义基准钉死：解释器说什么，另外两路就得说什么。
    let expected = henosis::eval::run(BOOLEAN_PRINTS).expect("解释器执行失败");
    assert!(
        expected.contains("true and false\n"),
        "解释器的布尔打印语义变了（true/false 是基准）：\n{expected}"
    );
    assert!(
        !expected.contains('1') && !expected.contains('0'),
        "解释器对布尔应该只输出 true / false：\n{expected}"
    );
    run_three_way("boolean-prints", BOOLEAN_PRINTS);
}

/// 赋值在 Boolean ↔ Integer 之间切换时，**值语义登记要跟着换**（0034 §6.1 第五例的另一半）。
///
/// C 后端由 `15b870e` 修过：Boolean 在 C 侧就是 `int`，赋值时只改类型登记就够了。
/// LLVM 侧要同时满足两件事：**槽的宽度**由声明定死（`3754d41`，换宽度会让同一个槽
/// 读写不同步），**值的语义**随赋值变（解释器的变量是动态类型）。所以这里只换
/// 打印分派，不换槽——`var c = false` 之后的 `c = 5` 曾经印成 `true`。
///
/// 两个方向都要钉住：布尔槽收整数、整数槽收布尔。判据是解释器的输出。
const BOOLEAN_ASSIGNMENT_SWITCHES: &str = r#"// 布尔槽 → 整数：修复前 LLVM 印成 true（槽还是 i32 + bool 登记）
var c = false
c = 5
print(c)
print("c={c}")

// 整数槽 → 布尔：修复前 LLVM 印成 1（槽还是 i64 + 整数登记）
var n = 0
n = 1 < 2
print(n)
print("n={n}")

// 来回翻：换过的槽还要能再换回去
var flip = false
flip = 7
print(flip)
flip = true
print(flip)
flip = 9
print(flip)
print("flip={flip}")

// 带类型标注时同样是「按值的实际类型打印」，不是按标注
var annotated: Integer = 0
annotated = 1 < 2
print(annotated)
var flagged: Boolean = false
flagged = 42
print(flagged)

// 函数内的同名局部量（与顶层走的是同一段 emit_assign）
fn local-demo() -> None {
    var inner = false
    inner = 3
    print(inner)
    print("inner={inner}")
}
local-demo()
"#;

#[test]
fn boolean_assignment_switches_between_bool_and_int_run_three_way() {
    let expected = henosis::eval::run(BOOLEAN_ASSIGNMENT_SWITCHES).expect("解释器执行失败");
    assert!(
        expected.contains("5\nc=5\ntrue\nn=true\n"),
        "解释器的赋值语义变了（布尔槽收整数要变成整数、整数槽收布尔要变成布尔）：\n{expected}"
    );
    run_three_way("boolean-switch", BOOLEAN_ASSIGNMENT_SWITCHES);
}

/// **值位置**插值：`let s = "{a}"` 走 `hi_fmt_*` 池，与 `print("{a}")` 是两条路径。
///
/// 缺陷（0034 §6.1 第五例的又一处）：`print` 位置的插值按值的实际类型分派
/// （`i32` → `hi_print_bool`），值位置却一路落到 `hi_fmt_int`，于是
/// `let a = 1 < 2; let s = "{a}"` 在 LLVM 上输出 `1`，而解释器输出 `true`——
/// 又是「同一份语义在一个程序里两种结果」。
const BOOLEAN_VALUE_INTERPOLATION: &str = r#"let a = 1 < 2
let b = 1 > 2
let n = 7

// 值位置插值：本条用例的主目标
let s = "{a}"
print(s)
let t = "{a} and {b}"
print(t)
let mixed = "{a}/{n}"
print(mixed)

// print 位置：修复前就对，用来钉住「不能为了改值位置把这里改坏」
print("{a}")
print("{a} and {b}")

// 变量位置：与值位置必须一致
print(a)
print(b)

// 赋值换类型之后再用值位置插值
var c = false
c = 5
let after-int = "c={c}"
print(after-int)
c = a
let after-bool = "c={c}"
print(after-bool)
"#;

#[test]
fn boolean_value_interpolation_runs_three_way() {
    let expected = henosis::eval::run(BOOLEAN_VALUE_INTERPOLATION).expect("解释器执行失败");
    assert!(
        expected.starts_with("true\ntrue and false\ntrue/7\n"),
        "解释器的布尔插值语义变了（值位置必须是 true / false）：\n{expected}"
    );
    assert!(
        !expected.contains("true/7\ntrue and false\n1"),
        "解释器的值位置插值不该出现整数的 1：\n{expected}"
    );
    run_three_way("boolean-value-interpolation", BOOLEAN_VALUE_INTERPOLATION);
}

/// `switch` 上的**布尔常量模式**（`true` / `false`）。
///
/// 缺陷（2026-11-29）：模式常量被当成「union 变体名」编号——`true` → 0、
/// `false` → 1。而布尔在槽里的表示是 0 / 1，于是 `let b = true`
/// 的 `switch b { true => "yes" false => "no" }` 命中了 **`false` 分支**：
/// 不报错、能跑、答案是错的（解释器说 `yes`）。C 侧则把 `true` 原样拼进
/// 表达式，clang 报「use of undeclared identifier」（C 的布尔是 stdbool 的宏）。
const BOOLEAN_SWITCH_PATTERNS: &str = r#"let flag = true
print(switch flag {
    true => "yes"
    false => "no"
})

let off = false
print(switch off {
    true => "yes"
    false => "no"
})

// 语句位置与值位置共用同一份判据
fn describe(flag: Boolean) -> Text {
    switch flag {
        true => "on"
        false => "off"
    }
}
print(describe(true))
print(describe(false))
print(1 < 2)
print(switch 1 < 2 {
    true => "computed"
    false => "never"
})
"#;

#[test]
fn boolean_switch_patterns_run_three_way() {
    let expected = henosis::eval::run(BOOLEAN_SWITCH_PATTERNS).expect("解释器执行失败");
    assert_eq!(
        expected,
        "yes\nno\non\noff\ntrue\ncomputed\n",
        "解释器的布尔模式语义变了"
    );
    run_three_way("boolean-switch-patterns", BOOLEAN_SWITCH_PATTERNS);
}

/// `switch` 上的**浮点被匹配值与数字模式常量**。
///
/// 缺陷（2026-11-29）：LLVM 的 switch 只认整数被匹配值，`let x = 1.5`
/// 直接报「只支持整数 / 文本 / 结果聚合型」；而 C 侧把模式常量原样拼进
/// 表达式，`x == 1`（x 是 double）被 C 的隐式提升算成命中——
/// `switch 2.0 { 2 => "two" _ => "no" }` 在 C 里走 "two"、解释器走 "no"。
///
/// 语言层的相等是**严格相等**（解释器比 Value 枚举本身），所以判决是
/// 「整数模式匹配不上 Number 主语」，两条路都按这个来。
const NUMBER_SWITCH_PATTERNS: &str = r#"let ratio = 1.5
print(switch ratio {
    1.5 => "eq"
    _ => "other"
})
print(switch ratio {
    1 => "int"
    _ => "not-int"
})

let whole = 2.0
print(switch whole {
    2 => "int-two"
    _ => "not-int"
})
print(switch whole {
    2.0 => "num-two"
    _ => "other"
})

// 语句位置（带 `_`）与值位置共用同一份判据
fn classify(x: Number) -> Text {
    switch x {
        0.5 => "half"
        1.5 => "one-half"
        _ => "other"
    }
}
print(classify(0.5))
print(classify(1.5))
print(classify(9.0))
"#;

#[test]
fn number_switch_patterns_run_three_way() {
    let expected = henosis::eval::run(NUMBER_SWITCH_PATTERNS).expect("解释器执行失败");
    assert_eq!(
        expected,
        "eq\nnot-int\nnot-int\nnum-two\nhalf\none-half\nother\n",
        "解释器的浮点模式语义变了"
    );
    run_three_way("number-switch-patterns", NUMBER_SWITCH_PATTERNS);
}

/// `switch` 模式位置上的 **union 变体名**。
///
/// 缺陷（2026-11-29）：C 后端只为**值位置**出现过的变体发 enum 成员
/// （`Value::VariantValue` 登记），只写在模式里的变体从没进过表，于是
/// `let a = Attack; switch a { Attack => … Defend => … }` 生成的
/// `enum { Attack = 0 }` 缺 `Defend`，clang 报 undeclared identifier ——
/// 报错指向生成的 C，离根因两跳。
///
/// 这里同时钉住「编号口径」：变体按**首次出现顺序**编号，两个后端各自只在
/// 生成到那一处时登记——所以「值位置先出现」与「模式先出现」两种顺序
/// 三路都必须是同一个答案。
const UNION_SWITCH_PATTERNS: &str = r#"type Action = Attack | Defend | Potion

// 值位置只出现 Attack：Defend / Potion 只在模式里
let first = Attack
print(switch first {
    Attack => "attack"
    Defend => "defend"
    Potion => "potion"
})

// 同一个 union 的第二种值（这一支的变体也在模式里出现过）
let second = Defend
print(switch second {
    Attack => "a"
    Defend => "d"
    Potion => "p"
})

// 变体先由函数体的值位置登记（函数先于 main 发射），模式在后面
fn pick() -> Action {
    Defend
}
print(switch pick() {
    Attack => "call-a"
    Defend => "call-d"
    Potion => "call-p"
})
"#;

#[test]
fn union_switch_patterns_run_three_way() {
    let expected = henosis::eval::run(UNION_SWITCH_PATTERNS).expect("解释器执行失败");
    assert_eq!(
        expected,
        "attack\nd\ncall-d\n",
        "解释器的 union 模式语义变了"
    );
    run_three_way("union-switch-patterns", UNION_SWITCH_PATTERNS);
}

/// union 变体名落在**非 union** 的被匹配值上：解释器是「不命中」，后端必须同样不命中。
///
/// 这一条守的是「run 能过、build 不过」——同一语言两种行为。
/// 修缺陷 1 / 2 的那一版里，`scalar_match` 对 Boolean / Number 主语上的变体名返回
/// `Err`（理由是「说不清就 Err」），于是
///
/// ```henosis
/// type Action = Attack | Defend
/// let b = true
/// print(switch b { Attack => "atk" _ => "other" })
/// ```
///
/// `run` 走 `_` 印 `other`、`build` 却报错。判据回到解释器（`three-way.ps1` 写明它
/// 是语义基准）：它比的是 `Value` 枚举本身，`Value::Bool(true) != Value::Variant(..)`，
/// 结论就是**不命中**。后端不许比基准更严格。
const VARIANT_PATTERN_ON_NON_UNION: &str = r#"type Action = Attack | Defend

// 布尔主语
let flag = true
print(switch flag {
    Attack => "atk"
    _ => "other"
})

// 浮点主语
let ratio = 1.5
print(switch ratio {
    Attack => "atk"
    _ => "other"
})

// 值位置（`let label = switch …`）：与语句位置共用同一份判据
let off = false
let label = switch off {
    Attack => "atk"
    _ => "fallback"
}
print(label)
"#;

#[test]
fn variant_pattern_on_non_union_runs_three_way() {
    let expected = henosis::eval::run(VARIANT_PATTERN_ON_NON_UNION).expect("解释器执行失败");
    assert_eq!(
        expected,
        "other\nother\nfallback\n",
        "解释器对非 union 主语上的变体名应当不命中"
    );
    run_three_way("variant-pattern-non-union", VARIANT_PATTERN_ON_NON_UNION);
}

/// union 变体名在**整数主语**上：解释器「不命中」，两个后端也必须不命中。
///
/// 缺陷（2026-11-29）：两个后端都把 union 值表示成**整数**（`hi_int` / `i64`），
/// 于是「这个整数是 union 变体」与「这个整数只是整数」在生成侧同形。变体名模式
/// 一律按枚举编号比，`switch 0 { Attack => … }` 因此命中编号 0——
/// `run` 印 `other`、两条 `build` 腿都印 `atk`，**不报错、答案错**。
///
/// 修法是把 MIR 的 `Ty::Named("Action")`（且不是记录 / 类 / Json）接进模式判决：
/// 只有 union 主语才允许「变体名 → 枚举编号」。所以这条同时钉住**对照**——
/// 真 union 主语（初值推断 / 注解 / 函数返回三种来源）必须仍然命中。
const UNION_VARIANT_NEEDS_UNION_SUBJECT: &str = r#"type Action = Attack | Defend

// 整数主语：变体名不是编号 0
let n = 0
print(switch n {
    Attack => "atk"
    _ => "other"
})

// 浮点主语
let ratio = 0.0
print(switch ratio {
    Attack => "atk"
    _ => "other"
})

// 布尔主语（值位置：与语句位置同一份判据）
let off = false
let label = switch off {
    Attack => "atk"
    _ => "fallback"
}
print(label)

// 对照 1：初值推断出来的 union 类型
let move = Defend
print(switch move {
    Attack => "attack"
    Defend => "defend"
})

// 对照 2：注解形式的 union
let chosen: Action = Attack
print(switch chosen {
    Attack => "attack"
    Defend => "defend"
})

// 对照 3：返回 union 的函数（被匹配值不是槽，类型在返回标注上）
fn next() -> Action => Defend
print(switch next() {
    Attack => "call-a"
    Defend => "call-d"
})
"#;

#[test]
fn union_variant_needs_union_subject_run_three_way() {
    let expected =
        henosis::eval::run(UNION_VARIANT_NEEDS_UNION_SUBJECT).expect("解释器执行失败");
    assert_eq!(
        expected,
        "other\nother\nfallback\ndefend\nattack\ncall-d\n",
        "解释器对整数主语上的变体名应当不命中、对真 union 主语应当命中"
    );
    run_three_way("union-variant-needs-union", UNION_VARIANT_NEEDS_UNION_SUBJECT);
}

/// `==` / `!=` 是**严格相等**：解释器比 `Value` 枚举本身，不存在隐式提升。
///
/// 缺陷（2026-11-29）：两个后端直接发原生比较（C 的 `==` 走 usual arithmetic
/// conversions、LLVM 侧先 `promote` 到 double），于是 `2.0 == 2` 两边都印 `true`，
/// 而基准是 `false`。
///
/// 反例同样是重点：**同族**必须照常比（`2 == 2` 真、`"x" == "x"` 真）；
/// 变量是动态类型的，`var c = false; c = 5` 之后比较要按**当前值**（整数）判。
const EQUALITY_IS_STRICT: &str = r#"let whole = 2.0
let two = 2
print(whole == two)
print(two == whole)
print(whole != two)
print(two == 2)
print(whole == 2.0)
print("x" == "x")
print("2" == 2)

let flag = true
print(flag == 1)
print(flag == true)

type Action = Attack | Defend
let move = Attack
print(move == 0)

// 值语义：槽声明成 Boolean，赋值后装的是整数
var c = false
c = 5
print(c == 5)
print(c == true)

// 操作数里的副作用不能被「结果是常量」吃掉
fn side() -> Integer {
    print("side")
    1
}
print(side() == 2.0)
print(side() == 1)
"#;

#[test]
fn equality_is_strict_run_three_way() {
    let expected = henosis::eval::run(EQUALITY_IS_STRICT).expect("解释器执行失败");
    assert_eq!(
        expected,
        "false\nfalse\ntrue\ntrue\ntrue\ntrue\nfalse\nfalse\ntrue\nfalse\ntrue\nfalse\nside\nfalse\nside\ntrue\n",
        "解释器的 == 语义变了（应当严格相等、无隐式提升）"
    );
    run_three_way("equality-strict", EQUALITY_IS_STRICT);
}

/// 错误文本池：一个函数里同时存活 16 条 Time.parse 的错误文本。
///
/// C 后端早前只有 4 个槽并按 % 4 轮转，第 5 条起会覆盖前面的——用户拿到的是**别人的**
/// 错误信息，而且不报错。槽数提到 128 后三路必须逐字节一致。
///
/// 这条走**真实 CLI**（CARGO_BIN_EXE_henosis）而不是 `run_three_way` 的手搓 clang 命令：
/// 后者只链 cbackend_runtime.c，不链 henosis-rt 静态库，凡是调 `rt_*` 的程序（Time / Regex /
/// Net …）在 LLVM 路线上都会链接失败。那是测试基建的既有缺口，与语言行为无关。
#[test]
fn many_time_error_texts_survive_three_way() {
    let mut lines = vec!["fn f(s: Text) -> Text {".to_string()];
    lines.push("    switch Time.parse(s) {".to_string());
    lines.push("        Ok(v) => \"ok\"".to_string());
    lines.push("        Err(e) => e.message()".to_string());
    lines.push("    }".to_string());
    lines.push("}".to_string());
    for i in 0..16 {
        lines.push(format!("let t{i} = f(\"e{i}\")"));
    }
    for i in 0..16 {
        lines.push(format!("print(t{i})"));
    }
    let src = lines.join("\n") + "\n";
    let expected = henosis::eval::run(&src).expect("解释器失败");

    let out_dir = common::ScratchDir::new("native-parity-errpool");
    let src_path = out_dir.join("errpool.henosis");
    fs::write(&src_path, &src).unwrap();

    let c_exe = out_dir.join("errpool-c.exe");
    let ll_exe = out_dir.join("errpool-ll.exe");
    let ll_ir = out_dir.join("errpool.ll");
    for (label, exe, extra) in [
        ("c", &c_exe, vec![format!("--out={}", c_exe.display())]),
        (
            "llvm",
            &ll_exe,
            vec![
                format!("--emit-llvm={}", ll_ir.display()),
                format!("--out={}", ll_exe.display()),
            ],
        ),
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_henosis"));
        command.arg("build").arg(&src_path);
        for arg in &extra {
            command.arg(arg);
        }
        let build = command.output().unwrap();
        assert!(
            build.status.success(),
            "errpool/{label}: 构建失败\n{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let run = Command::new(exe).output().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&run.stdout),
            expected,
            "errpool/{label}: 产物输出与解释器不一致（错误文本被覆盖）"
        );
    }
}

/// 标准库路线的三路对拍：时间 / 正则都要调 `rt_*` 符号，
/// 走真实 CLI 才能链接 henosis-rt（手搓 clang 时代这条会 undefined reference）。
///
/// 只用三路**都支持**的 API：`Text.length` / `.count(.inGrapheme)` 这类字符串成员
/// 在原生后端还没实现（见提交说明里的清单），不算进这条对拍。
#[test]
fn stdlib_time_regex_run_three_way() {
    let src = r#"let t0 = DateTime.fromUnix(0)
let t1 = DateTime.fromUnix(86400)

fn digits(s: Text) -> Boolean {
    switch Regex.compile("^[0-9]+$") {
        Ok(re) => re.isMatch(s)
        Err(e) => false
    }
}

print(t0.toIso())
print(t1.toIso())
print(t0.part(.year))
print(t1.part(.day))
print(digits("12345"))
print(digits("12a45"))
"#;
    run_three_way("stdlib", src);
}
/// 名字编码：同一份程序在 C 与 .ll 产物里必须落成同一批符号，且连字符与下划线不撞名。
#[test]
fn both_backends_encode_identifiers_identically() {
    let src = "fn get-primes(n: Integer) -> Integer { n }\nfn get_primes(n: Integer) -> Integer { n }\nmain() { print(get-primes(3)); print(get_primes(4)) }\n";
    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect("C 代码生成失败");
    let ll = henosis::ir_to_llvm::compile(&mir).expect("LLVM 代码生成失败");
    for (label, artifact) in [("C", &c), ("LLVM", &ll)] {
        assert!(artifact.contains("get_primes"), "{label} 产物里没有 get-primes 的编码");
        assert!(artifact.contains("get__primes"), "{label} 产物里没有 get_primes 的编码");
        assert!(
            !artifact.contains("get-primes"),
            "{label} 产物里出现了连字符标识符"
        );
    }
}

/// 相邻混排（a-_b）会被编码拦下：宁可报错，也不静默生成可能撞名的符号。
///
/// 检查点在 `lower_source` 的**入口**（下降之前）：MIR 是两个原生后端共读的一层，
/// 名字编码也只发生一次（`encode_mir_names`），所以这道诊断只能有一处——
/// 两个后端都拿不到可生成的 MIR，效果等于「两条腿都拒绝」。
/// 同时钉住行号：诊断必须指回源码第 1 行，而不是只给字节区间。
#[test]
fn ambiguous_identifier_is_rejected_before_both_backends() {
    let src = "fn a-_b() -> Integer { 1 }\nmain() { print(a-_b()) }\n";
    let error = henosis::lower::lower_source(src).expect_err("下降必须拒绝相邻混排的标识符");
    for expected in ["相邻", "第 1 行", "a-_b"] {
        assert!(
            error.message.contains(expected),
            "报错缺「{expected}」：{}",
            error.message
        );
    }
}

/// 顶层变量被函数引用时必须提升成全局：产物里应能看出这一点。
#[test]
fn top_level_values_referenced_by_functions_become_globals() {
    let src = "var primes = [ ... 4 ]\nfn first-prime() -> Integer { primes[0] }\nmain() { primes[0] = 7; print(first-prime()) }\n";
    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect("C 代码生成失败");
    assert!(c.contains("static hi_ilist primes;"), "C 没有把 primes 提升成全局：\n{c}");
    let ll = henosis::ir_to_llvm::compile(&mir).expect("LLVM 代码生成失败");
    // 槽名按序号（`@gs0`），类型才是判据：`var primes = [ ... 4 ]` 是 i64 列表，
    // 在 IR 里落成 `%hi_ilist`；函数体必须**通过指针**读到那块模块级内存。
    let slot = module_global(&ll, "%hi_ilist");
    assert!(
        ll.contains(&format!("getelementptr %hi_ilist, %hi_ilist* {slot}")),
        "LLVM 的 first-prime 没有通过模块级全局 {slot} 读 primes：\n{ll}"
    );
}

/// 只在**调用实参**里被函数引用的顶层变量也必须提升。
///
/// 回归背景：两个直译后端各自统计「函数体引用到的名字」时都整棵跳过 `NodeKind::Param`，
/// 而实参也包在 Param 里，于是 `print(g)` 里的 g 统计不到——C 报
/// `use of undeclared identifier`、LLVM 报 `后端未知变量 g`。
#[test]
fn top_level_values_referenced_only_as_call_arguments_become_globals() {
    let src = "var g = 7\nfn show() -> Integer {\n    print(g)\n    1\n}\nshow()\n";
    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect("C 代码生成失败");
    assert!(c.contains("static hi_int g;"), "C 没有把 g 提升成全局：\n{c}");
    let ll = henosis::ir_to_llvm::compile(&mir).expect("LLVM 代码生成失败");
    // 模块级槽名是序号（`@gs0`）；判据是「show 直接从模块级 i64 读 g」。
    let slot = module_global(&ll, "i64");
    assert!(
        ll.contains(&format!("load i64, i64* {slot}")),
        "LLVM 的 show 没有从模块级 global {slot} 读 g：\n{ll}"
    );
}

/// 「无返回标注 + 块尾是 void 调用」：函数体只做副作用，按 None 处理。
///
/// 回归背景（0034 第六例）：两个直译后端在**没有返回标注**时分别默认 `const char*` /
/// `i8*`，而同一条 `emit_body` 会把块尾表达式当返回值，于是 `fn show() { print(1) }`
/// 生成 `return hi_print_int(1); hi_nl();;`——C 侧报
/// 「returning 'void' from a function with incompatible result type 'const char *'」，
/// LLVM 侧报「无法把 void 提升到 i8*」。解释器一直是 1。
///
/// 判据同样是解释器：两路都必须是 1。
///
/// 无返回标注的 **void** 函数照旧不需要标注（ADR 0039 的豁免：块尾只做副作用 /
/// 尾调 void 函数）。而「块尾是值」的函数——下面那个 `text`——0039 之后**必须**写
/// 标注：不写就只能兜底成 `Text`，那是「猜对了也还是猜」的错值源头。
const VOID_TAIL: &str = r#"fn show() {
    print(1)
}

fn twice() {
    print("a")
    print("b")
}

// 尾表达式是返回 None 的用户函数：同样按 None
fn relay() {
    show()
}

// 有返回值：必须写标注（0039）。`-> Text` 与旧兜底的结论相同，区别是不再靠猜。
fn text() -> Text {
    "hi"
}

show()
twice()
relay()
print(text())
"#;

#[test]
fn void_tail_expression_runs_three_way() {
    let expected = henosis::eval::run(VOID_TAIL).expect("解释器执行失败");
    assert_eq!(
        expected, "1\na\nb\n1\nhi\n",
        "解释器口径变了（本用例以它为基准）：\n{expected}"
    );
    run_three_way("void-tail", VOID_TAIL);
}

/// 类 / 接口 / extend 的方法体读顶层变量：**静默错误**那一条。
///
/// 回归背景（0034 第六例，由修另一条缺陷时发现）：`extend C { fn show() -> Integer => g }`
/// 在 C 后端输出 `0`——编译通过、正常退出、结果看起来合理。两处叠加：
///
/// 1. 收集阶段按 `self.records` 查 extend 的目标，**类被整块丢掉**，方法根本不存在，
///    于是接口的默认实现（返回零值）顶了上去；
/// 2. 方法定义排在顶层变量的 `static` 声明之前（LLVM 侧是在 `emit_main` 填
///    `self.globals` 之前生成方法体），于是另一种写法直接编译失败。
///
/// 两条现在都必须与解释器逐字节一致 —— 判据是解释器，不是「两个后端互相一致」。
const METHODS_SEE_GLOBALS: &str = r#"var g = 7
var bumps = 0

interface Showable {
    fn show() -> Integer
}

class C(let value: Integer) implements Showable {
}

extend C {
    fn show() -> Integer => g + value
    fn bump() -> None {
        bumps = bumps + 1
        print("bump {value}")
    }
}

class D(let n: Integer) {
    fn show() -> Integer => n + g
}

record Tag {
    name: Text
}

extend Tag {
    fn label() -> Text => "{name}/{g}"
}

let s: Showable = C(value: 3)
print(s.show())
let c = C(value: 5)
c.bump()
print(bumps)
let d = D(n: 1)
print(d.show())
let t = Tag(name: "t")
print(t.label())
"#;

#[test]
fn methods_referencing_top_level_variables_run_three_way() {
    let expected = henosis::eval::run(METHODS_SEE_GLOBALS).expect("解释器执行失败");
    // 静默错误的表现就是这里的 0 / 空：先把基准钉死
    assert_eq!(
        expected, "10\nbump 5\n1\n8\nt/7\n",
        "解释器口径变了（本用例以它为基准）：\n{expected}"
    );
    run_three_way("methods-globals", METHODS_SEE_GLOBALS);
}

/// 两个 for 绑定同名变量时，LLVM 的 alloca 名必须各不相同。
#[test]
fn llvm_alloca_names_are_unique_per_binding() {
    let src = "fn f(n: Integer) -> Integer {\n    var total = 0\n    for i in 0...n { total += i }\n    for i in 0...n { total += i }\n    total\n}\nmain() { print(f(3)) }\n";
    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    let ll = henosis::ir_to_llvm::compile(&mir).expect("LLVM 代码生成失败");
    let allocas: Vec<&str> = ll
        .lines()
        .filter(|line| line.contains("= alloca i64"))
        .collect();
    let mut slot_names: Vec<&str> = allocas
        .iter()
        .filter_map(|line| line.trim().split(" = ").next())
        .collect();
    let count = slot_names.len();
    slot_names.sort();
    slot_names.dedup();
    assert_eq!(count, slot_names.len(), "LLVM 里有重名的 alloca：\n{ll}");
}

/// main() -> Integer：返回值作进程退出码（C 与 LLVM 同一口径；解释器忽略它）。
#[test]
fn integer_main_returns_exit_code() {
    if !have_compiler() {
        eprintln!("跳过：找不到 C 编译器（可用 HENOSIS_CC 指定）");
        return;
    }
    // 注意：省略 fn 关键字只对「无返回标注」的 main 生效（解析器既有规则），
    // 带 -> Integer 时必须写 fn main，否则整条语句会退化成不透明区间。
    let src = "fn main() -> Integer {\n    print(\"bye\")\n    3\n}\n";
    // 每个用例独占目录：两个 `cargo test` 进程并跑时不能抢同一批 .exe（见 tests/common/mod.rs）。
    let out_dir = common::ScratchDir::new("native-parity");

    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    let code = henosis::ir_to_c::compile(&mir).expect("C 代码生成失败");
    assert!(code.contains("int main(void)"), "C 入口签名不对：\n{code}");
    let c_path = out_dir.join("exitcode.c");
    let c_exe = out_dir.join(format!("exitcode-c{}", std::env::consts::EXE_SUFFIX));
    fs::write(&c_path, &code).unwrap();
    let build = Command::new(compiler_name())
        .arg("-O1")
        .arg("-o")
        .arg(&c_exe)
        .arg(&c_path)
        .arg("-lm")
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "C 编译失败\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let c_run = Command::new(&c_exe).output().unwrap();
    assert_eq!(c_run.status.code(), Some(3), "C 的退出码不是 main 的返回值");

    let ir = henosis::ir_to_llvm::compile(&mir).expect("LLVM 代码生成失败");
    assert!(ir.contains("define i32 @main()"), "LLVM 入口签名不对：\n{ir}");
    let ll_path = out_dir.join("exitcode.ll");
    let ll_obj = out_dir.join("exitcode.o");
    let ll_exe = out_dir.join(format!("exitcode-ll{}", std::env::consts::EXE_SUFFIX));
    fs::write(&ll_path, &ir).unwrap();
    let object = Command::new(compiler_name())
        .arg("-O1")
        .arg("-c")
        .arg(&ll_path)
        .arg("-o")
        .arg(&ll_obj)
        .output()
        .unwrap();
    assert!(
        object.status.success(),
        "clang 编译 IR 失败\n{}",
        String::from_utf8_lossy(&object.stderr)
    );
    let link = Command::new(compiler_name())
        .arg("-O1")
        .arg("-o")
        .arg(&ll_exe)
        .arg(&ll_obj)
        .arg(runtime_path())
        .arg("-lm")
        .output()
        .unwrap();
    assert!(link.status.success(), "{}", String::from_utf8_lossy(&link.stderr));
    let ll_run = Command::new(&ll_exe).output().unwrap();
    assert_eq!(ll_run.status.code(), Some(3), "LLVM 的退出码不是 main 的返回值");
}

/// 显式 return：中段返回、循环内跳出**整个函数**、if 两条分支都返回、
/// void 函数的裸 return、递归函数里的 return。三路逐字节一致。
const RETURN_STATEMENTS: &str = r#"fn mid(x: Integer) -> Integer {
    if x > 0 {
        return 1
    }
    print("mid")
    return 2
}

fn first-even(xs: List<Integer>) -> Integer {
    for x in xs {
        if x % 2 == 0 {
            return x
        }
    }
    -1
}

fn loop-out(n: Integer) -> Integer {
    var i = n
    while i > 0 {
        if i == 3 {
            return i * 10
        }
        i -= 1
    }
    0
}

fn sign(x: Integer) -> Integer {
    if x > 0 {
        return 1
    } else {
        return -1
    }
}

fn stop() {
    print("before")
    return
    print("after")
}

fn fact(n: Integer) -> Integer {
    if n <= 1 {
        return 1
    }
    return n * fact(n - 1)
}

type Kind = A | B

fn pick(k: Kind) -> Integer {
    switch k {
        A => return 10
        _ => 20
    }
}

print(mid(5))
print(mid(-5))
print(first-even([1, 3, 4, 5]))
print(first-even([1, 3, 5]))
print(loop-out(5))
print(loop-out(2))
print(sign(5))
print(sign(-5))
stop()
print("done")
print(fact(5))
print(pick(A))
print(pick(B))
"#;

#[test]
fn return_statement_runs_three_way() {
    run_three_way("return-statements", RETURN_STATEMENTS);
}

/// 字符串 / 记录返回值，以及 comptime 块里 return 当块值（与解释器同口径）。
const RETURN_VALUES: &str = r#"record Pair {
    a: Integer
    b: Integer
}

fn label(n: Integer) -> Text {
    if n > 0 {
        return "positive"
    }
    return "non-positive"
}

fn mk(x: Integer) -> Pair {
    return Pair(a: x, b: x + 1)
}

fn swap(p: Pair) -> Pair {
    if p.a > p.b {
        return Pair(a: p.b, b: p.a)
    }
    p
}

let k = comptime {
    return 7
}

print(label(1))
print(label(0))
let p = mk(3)
print(p.a)
print(p.b)
let q = swap(Pair(a: 9, b: 2))
print(q.a)
print(q.b)
print(k)
"#;

#[test]
fn return_values_run_three_way() {
    run_three_way("return-values", RETURN_VALUES);
}

/// 模式位置的 `.name` 是**常量模式**（见 0004）：三路都按 DotName 的值比较，
/// 与 DotName 表达式（`.debug` ⇒ `"debug"`）一致。
///
/// 覆盖三种命中（`.get` / `.post`）、未命中落到 `_`（`.dns`），
/// 以及运行期才拼出来的字符串（`parts.join("")`）——后者必须比内容，
/// 比指针会静默失配。
const DOT_NAME_SWITCH: &str = r#"fn classify(m: Text) -> Text {
    switch m {
        .get => "get"
        .post => "post"
        _ => "other"
    }
}

main() {
    print(classify(.get))
    print(classify(.post))
    print(classify(.dns))
    let parts = ["ge", "t"]
    print(classify(parts.join("")))
}
"#;

#[test]
fn dot_name_patterns_run_three_way() {
    run_three_way("dot-name-switch", DOT_NAME_SWITCH);
}

/// 结构回归：分支行尾的 `.name` 不能被上一行吞成成员链。
///
/// 曾经 `.get => "get"` 的下一行 `.post => …` 被续成 `"get".post`，
/// 于是第二个分支的模式退化成**空模式**（万能匹配），所有分支静默走第二条。
#[test]
fn dot_name_arm_does_not_swallow_next_line() {
    let parsed = henosis::parser::parse(DOT_NAME_SWITCH);
    assert!(parsed.diags.is_empty(), "{:?}", parsed.diags);
    fn find_switch(node: &henosis::parser::Node) -> Option<&henosis::parser::Node> {
        if node.kind == henosis::parser::NodeKind::Switch {
            return Some(node);
        }
        node.children.iter().find_map(find_switch)
    }
    let switch = find_switch(&parsed.root).expect("没有找到 switch");
    let body = switch
        .children
        .iter()
        .find(|c| c.kind == henosis::parser::NodeKind::Block)
        .expect("switch 缺少分支块");
    assert_eq!(body.children.len(), 3, "分支被续行吞掉了");
    for (index, expected) in [(0usize, "get"), (1, "post")] {
        let arm = &body.children[index];
        let pattern = &arm.children[0];
        assert_eq!(pattern.kind, henosis::parser::NodeKind::Pattern);
        assert_eq!(pattern.children.len(), 1, "分支 {index} 的模式被成员链污染");
        let inner = &pattern.children[0];
        assert_eq!(inner.kind, henosis::parser::NodeKind::DotName);
        assert_eq!(inner.text.as_deref(), Some(expected));
        assert_eq!(
            arm.children[1].kind,
            henosis::parser::NodeKind::Literal,
            "分支 {index} 的体被下一行吞掉了"
        );
    }
}

/// Json 的六个构造器模式（`JsonObject(fields)` 之类）不受 `.name` 常量模式影响：
/// 它们仍按运行时种类编号分派，不走文本比较。
///
/// **曾经缺的三处（task-54 / task-56 已全部补齐，留档防回归）**：
///
/// | # | 位置 | 当时的实测报错 |
/// |---|---|---|
/// | 1 | `lower.rs` 的值位置成员访问 | `Json.Constants.Null` 按字段链下降，报「未定义的变量 Json」 |
/// | 2 | `ir_to_c` 的 switch 分支模式 | `ir_to_c 尚未支持该分支模式：Variant { name: "JsonObject", payload: … }` |
/// | 3 | `ir_to_llvm` 的值位置 switch | `只支持整数 / 文本 / 结果聚合型被匹配值（实际是 %hi_json*）` |
///
/// 第 1 条落成**零参内建调用** `Callee::Builtin { owner: "Json", name: "Constants.Null" }`：
/// JSON 的 null 是运行时分配的值节点（`hi_json_null_value()`），与语言层表示缺席的
/// `null` 不是一回事（json.md 明说不互相隐式转换）。**不能折成 `Literal::Null`**——
/// 那会让 C 落成 `0`、LLVM 根本不支持该字面量，是静默错值。
/// 第 2、3 条两个后端走同一个判决点 `ir_to_c::json_kind_of`（编号直接取 `json::KIND_*`），
/// 判据是「被匹配值是不是 Json」而不是「模式名白名单」：六个构造器模式在 MIR 里有两种
/// 形状（带载荷的 `Variant` / 不带载荷的 `Constant`），两种都汇进同一处。
/// 断言把 Json 种类分派钉在两条新路径的产物上，不能删。
#[test]
fn json_constructor_patterns_are_not_dot_name_patterns() {
    let src = r#"main() {
    let tree: Json = switch Json.parse("\{\"a\":1,\"b\":2}") {
        Ok(j) => j
        Err(e) => Json.Constants.Null
    }
    print(switch tree {
        JsonObject(fields) => "{fields.length} keys"
        JsonArray(items) => "{items.length} items"
        _ => "scalar"
    })
}
"#;
    let expected = henosis::eval::run(src)
        .unwrap_or_else(|e| panic!("解释器失败 {}: {}", e.line, e.message));
    assert_eq!(expected, "2 keys\n", "既有的 Json 构造器模式用例行为变了");
    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect("C 代码生成失败");
    assert!(
        c.contains("hi_json_kind_value("),
        "C 产物里没有 Json 种类分派：\n{c}"
    );
    let ll = henosis::ir_to_llvm::compile(&mir).expect("LLVM 代码生成失败");
    assert!(
        ll.contains("@hi_json_kind_value"),
        "LLVM 产物里没有 Json 种类分派：\n{ll}"
    );
}

/// 分区循环（0004:38-42 / 0005:83 / 0031 D7.1）：`i` 是**段号**，`x` 是当前元素。
///
/// 7 个元素切 3 段：连续切分、余数归靠前的段 → 3 / 2 / 2。
/// 三路（解释器 / C / LLVM）必须逐字节一致。
const PARTITION_PARTS: &str = r#"main() {
    let xs = [10, 20, 30, 40, 50, 60, 70]
    for i, x in xs with 3 parts { print("{i}={x}") }
}
"#;

#[test]
fn partition_part_number_runs_three_way() {
    run_three_way("partition", PARTITION_PARTS);
}

/// 0005:85 的官方示例（与 demos/02 同形）：空槽列表做预分配容器，
/// 以分区序号索引带出结果 → [6, 15, 24]。
const PARTITION_SUM: &str = r#"main() {
    let arr = [1, 2, 3, 4, 5, 6, 7, 8, 9]
    let sum = [ , , ]
    for i, x in arr with 3 parts {
        sum[i] += x
    }
    print(sum)
}
"#;

#[test]
fn partition_official_sum_example_runs_three_way() {
    run_three_way("partition-sum", PARTITION_SUM);
}

/// 边界矩阵：N=1 / N=len / N>len（空段）/ 空列表 / 单元素 / 区间迭代。
const PARTITION_EDGES: &str = r#"main() {
    let xs = [1, 2, 3, 4, 5]
    for i, x in xs with 1 parts { print("one {i}={x}") }
    for i, x in xs with 5 parts { print("len {i}={x}") }
    for i, x in xs with 9 parts { print("gt  {i}={x}") }
    let empty = [ ... 0 ]
    for i, x in empty with 3 parts { print("never {i}") }
    let one = [42]
    for i, x in one with 4 parts { print("single {i}={x}") }
    for i, x in 0..7 with 3 parts { print("range {i}={x}") }
}
"#;

#[test]
fn partition_boundary_matrix_runs_three_way() {
    run_three_way("partition-edges", PARTITION_EDGES);
}

/// `continue` 在分区体内合法；`i` / `x` 的正确绑定是它唯一可依赖的东西。
const PARTITION_CONTINUE: &str = r#"main() {
    let xs = [1, 2, 3, 4, 5, 6]
    for i, x in xs with 3 parts {
        continue when x mod 2 == 0
        print("{i}:{x}")
    }
}
"#;

#[test]
fn partition_continue_runs_three_way() {
    run_three_way("partition-continue", PARTITION_CONTINUE);
}

/// 分区数 < 1 是编译期诊断（0031 D7.1），MIR 路线与解释器都必须拒绝。
///
/// `check::partition_errors` 现在由 `lower_source` 在下降前调用——规则只有它一份实现，
/// 两个原生后端拿到的是同一份 MIR，所以「都拒绝」由「根本下降不出来」保证。
/// 判据里带上行号：旧的运行期兜底报的是 `3: 分区数必须 ≥ 1`，编译期诊断要能指回第 3 行。
#[test]
fn partition_count_below_one_is_rejected_before_both_backends() {
    let src = "main() {\n    let xs = [1, 2]\n    for i, x in xs with 0 parts { print(\"{i}\") }\n}\n";
    let error = henosis::lower::lower_source(src).expect_err("下降必须在编译期拒绝分区数 < 1");
    for expected in ["分区数必须 ≥ 1", "第 3 行", "这里是 0"] {
        assert!(
            error.message.contains(expected),
            "报错缺「{expected}」：{}",
            error.message
        );
    }
    let error = henosis::eval::run(src).unwrap_err();
    assert!(error.message.contains("分区数必须 ≥ 1"), "{}", error.message);
}

/// 控制流限制（0031 D7.2）：分区体内的 break / return 与嵌套分区是编译期错误。
///
/// 同一个根因（`check::partition_errors` 只被旧直译后端调用）在 MIR 路线上
/// 曾让三种情形全部放行：C 侧 break 被当成普通循环跳出（静默错值）、return 与
/// 嵌套分区两条腿都照常生成。现在诊断统一在 `lower_source` 入口跑，
/// 三种情形都在下降阶段拒绝，并各自指回源码行。
#[test]
fn partition_body_control_flow_is_rejected_before_both_backends() {
    let cases = [
        (
            "main() {\n    let xs = [1, 2]\n    for i, x in xs with 2 parts { break }\n}\n",
            "不能使用 break",
        ),
        (
            "fn f(xs: List<Integer>) -> Integer {\n    for i, x in xs with 2 parts { return x }\n    0\n}\nmain() { print(f([1, 2])) }\n",
            "不能使用 return",
        ),
        (
            "main() {\n    let xs = [1, 2]\n    for i, x in xs with 2 parts {\n        for j, y in xs with 2 parts { print(\"{j}\") }\n    }\n}\n",
            "分区循环不能嵌套",
        ),
    ];
    for (src, expected) in cases {
        let error = henosis::lower::lower_source(src)
            .err()
            .unwrap_or_else(|| panic!("下降必须拒绝分区体内的控制流（期望「{expected}」）"));
        assert!(
            error.message.contains(expected),
            "报错文案不含「{expected}」：{}",
            error.message
        );
        assert!(
            error.message.contains("第 "),
            "编译期诊断缺行号：{}",
            error.message
        );
    }
}

/// 产物形状：C 是 return 语句，LLVM 是 ret 指令；void 函数是裸 return。
/// IR 的合法性（每个基本块以终结指令收尾）由 run_three_way 里的 clang 编译验证。
#[test]
fn return_lowers_to_native_return_statements() {
    // stop 显式标注 -> None：没有 `->` 的函数按 `const char*` / `i8*` 返回（既有规则）
    let src = "fn f(x: Integer) -> Integer {\n    if x > 0 {\n        return 1\n    }\n    return 2\n}\nfn stop() -> None {\n    return\n}\nmain() { print(f(1)); stop() }\n";
    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect("C 代码生成失败");
    assert!(c.contains("return 1;"), "C 没有生成 return 1;：\n{c}");
    assert!(c.contains("return 2;"), "C 没有生成 return 2;：\n{c}");
    assert!(c.contains("    return;"), "C 没有生成裸 return;：\n{c}");
    let ll = henosis::ir_to_llvm::compile(&mir).expect("LLVM 代码生成失败");
    assert!(ll.contains("ret i64 1"), "LLVM 没有生成 ret i64 1：\n{ll}");
    assert!(ll.contains("ret i64 2"), "LLVM 没有生成 ret i64 2：\n{ll}");
    assert!(ll.contains("ret void"), "LLVM 没有生成 ret void：\n{ll}");
}

/// 函数返回 Map 后直接打印：**值槽的打印回调（hi_valprint_N）必须选对**。
///
/// 缺陷原貌（2026-11-28）：解释器输出 `{a: 1, b: 2}`，两个原生后端都输出
/// `{a: null, b: null}`。看起来像「返回值丢了载荷」，实际**载荷一直在**——
/// `make().length` 是 2、`make().keys()` 也对。真正缺的是打印回调：
/// Map 的值槽是带标签的 hi_val，打印时按 V 的静态类型选 `hi_valprint_N`；
/// 而两个后端都只从「变量登记」反推 V，没有处理「V 来自函数返回标注」这一支，
/// 于是回调传 NULL，运行时按 `"null"` 落地。
///
/// 判据只能用解释器：两个原生后端在这里是**一起错**的。
const MAP_RETURN: &str = r#"fn make() -> Map<String, Integer> {
    let n = {
        "a": 1
        "b": 2
    }
    n
}

fn one() -> Map<String, Integer> {
    {
        "only": 7
    }
}

print(make())
print(one())
"#;

#[test]
fn map_return_runs_three_way() {
    let expected = henosis::eval::run(MAP_RETURN).expect("解释器执行失败");
    assert_eq!(
        expected, "{a: 1, b: 2}\n{only: 7}\n",
        "函数返回 Map 的语义基准变了：{expected:?}"
    );
    run_three_way("map-return", MAP_RETURN);
}

/// **函数体内**打印 Map：值打印器（`hi_valprint_N`）的定义排在所有函数之后，
/// 唯一的使用点在先发射的函数体里。
///
/// 缺陷原貌（2026-11-28，第三次同类）：解释器与 LLVM 输出 `{a: 1}`，C 后端
/// `use of undeclared identifier 'hi_valprint_0'`。C 侧按「先发全部用户函数体、
/// 再发值打印器定义、最后 int main」排列，函数体里的调用点看不见后面的定义。
///
/// 与 8883c97（用户函数原型）、86aeb43（闭包原型）是**同一条缺陷**：任何排在
/// 函数定义之后的辅助定义，只要可能被函数体提前调用，就必须先有原型。
const MAP_IN_FUNCTION: &str = r#"fn show() -> None {
    let m: Map<Text, Integer> = {
        "a": 1
    }
    print(m)
}

show()
"#;

#[test]
fn map_in_function_runs_three_way() {
    let expected = henosis::eval::run(MAP_IN_FUNCTION).expect("解释器执行失败");
    assert_eq!(
        expected, "{a: 1}\n",
        "函数体内打印 Map 的语义基准变了：{expected:?}"
    );
    run_three_way("map-in-function", MAP_IN_FUNCTION);
}

// ---- 从已删除的 tests/llvm.rs 迁移过来的两条（L1 退役第二步）----

/// 每个 `define` 之后、第一个非入口标签之前才允许出现 `alloca`。
///
/// 这是栈溢出的根因约束：alloca 落在循环 / 分支块里时，每执行一次就再要一块栈
/// （clang -O0 不做 mem2reg，`--opt=0` 的产物会在 dfs / 筛法这类循环里把 8MB 栈吃光，
/// 退出码 0xC00000FD）。所以这里对**整份 IR**做位置断言，而不是只看某几个函数。
fn assert_allocas_only_in_entry(ir: &str) {
    let mut inside_define = false;
    let mut block = String::new();
    for (index, line) in ir.lines().enumerate() {
        let text = line.trim();
        if text.starts_with("define ") && text.ends_with('{') {
            inside_define = true;
            block.clear();
            continue;
        }
        if inside_define && text == "}" {
            inside_define = false;
            block.clear();
            continue;
        }
        if !inside_define {
            continue;
        }
        if let Some(label) = text.strip_suffix(':') {
            if !label.is_empty() && !label.starts_with(';') && !label.contains(' ') {
                block = label.to_string();
                continue;
            }
        }
        if text.contains(" = alloca ") {
            assert_eq!(
                block,
                "entry",
                "第 {} 行的 alloca 落在 {block} 块里（只允许在 entry 块）：\n{line}",
                index + 1
            );
        }
    }
}

/// 循环 / 分支里的临时量必须提到入口块：否则每轮迭代涨一次栈。
///
/// 这条断言**曾经带 `#[ignore]`**（L1 退役第二步实测）：新 LLVM 路径（`ir_to_llvm`）把
/// 局部变量、循环计数器与绑定、switch 载荷绑定、`comptime` 命中块里的槽就地 `alloca`
/// ——按 `examples/runnable` 全量 + 下面 6 个最小用例统计，9 个程序的 IR 里有 alloca
/// 落在**非 entry 块**，其中 2 个真在**循环体**里（每轮迭代都 alloca 一块新栈）：
///
/// - `27-metaprogramming`：`main` 的 `cthit8` 块里 `%s4 = alloca i64`
/// - `38-closure-capture`：`main` 的 `forbody12` 块里 `%s9 = alloca %hi_closure`
///
/// 现在这些路径全部改走 `ir_to_llvm::Generator::entry_alloca`（全模块唯一的 `alloca`
/// 出口），断言因此无条件成立，不再是 `#[ignore]`。老 `tests/llvm.rs` 的这两条
/// （`every_alloca_lives_in_the_entry_block` / `runnable_programs_keep_allocas_in_the_entry_block`）
/// 就是唯一的验证点；退役时按「语义迁移而不是跟着文件消失」搬到此处。
#[test]
fn every_alloca_lives_in_the_entry_block() {
    let sources: [&str; 6] = [
        // 欧拉筛：内层 while 里的 var j（就是 0xC00000FD 的复现形状）
        "fn sieve(n: Integer) -> Integer {\n    var composite = [ ... (n + 1) ] filled with false\n    var count = 0\n    for i in 2...n {\n        var j = 0 then while j < 3 {\n            composite[j] = true\n            j += 1\n        }\n        count += 1\n    }\n    count\n}\nprint(sieve(10))\n",
        // 列表 / 区间 for、MapEntry 迭代、分区循环
        "let xs = [1, 2, 3]\nfor i, x in xs { print(i + x) }\nfor i in 0...3 { print(i) }\nfor p, y in xs with 2 parts { print(p + y) }\n",
        // Map 的 entries / values / for 迭代
        "let m: Map<Text, Integer> = { \"a\": 1 }\nfor e in m.entries() { print(e.key) }\nfor v in m.values() { print(v) }\nprint(m)\n",
        // 结果解构（switch 的绑定槽）
        "switch Integer.parse(\"12\") {\n    Ok(v) => print(v)\n    Err(e) => print(e.message())\n}\n",
        // 时间 / 数学出参调用
        "let t = DateTime.now()\nprint(t.unixMillis())\nprint(t.add(Duration.seconds(1)).toDate())\nprint(Math.sqrt(16.0))\n",
        // 字符串插值 + 列表打印 + 记录打印（临时槽都在循环里）
        "record User {\n    name: Text\n}\nlet users = [User(name: \"a\"), User(name: \"b\")]\nfor u in users { print(\"user={u.name}\") }\nprint(users)\n",
    ];
    let mut checked = 0;
    for src in sources {
        let Ok(mir) = henosis::lower::lower_source(src) else {
            continue;
        };
        let Ok(ir) = henosis::ir_to_llvm::compile(&mir) else {
            continue;
        };
        assert!(ir.contains("alloca "), "用例没有生成任何 alloca：\n{ir}");
        assert_allocas_only_in_entry(&ir);
        checked += 1;
    }
    assert!(checked >= 4, "只校验了 {checked} 个用例，覆盖不足");

    // 整个 examples/runnable 的产物同样要满足入口块约束（覆盖率基线的另一半）。
    let dir = runnable_dir();
    let mut runnable_checked = 0;
    for entry in fs::read_dir(&dir)
        .expect("缺少 examples/runnable")
        .flatten()
    {
        let path = entry.path();
        if path.extension().is_some_and(|e| e != "henosis") {
            continue;
        }
        let src = fs::read_to_string(&path).unwrap();
        let Ok(mir) = henosis::lower::lower_source(&src) else {
            continue;
        };
        let Ok(ir) = henosis::ir_to_llvm::compile(&mir) else {
            continue;
        };
        assert_allocas_only_in_entry(&ir);
        runnable_checked += 1;
    }
    assert!(
        runnable_checked >= 30,
        "只校验了 {runnable_checked} 个 runnable 用例"
    );
}

/// 布尔槽：**每个优化级别**下产物都与解释器逐字节一致。
///
/// 迁移自已删除的 `tests/llvm.rs`（`boolean_variable_matches_the_interpreter_at_every_opt_level`
/// / `boolean_slots_are_written_and_read_at_the_same_width`）。原用例除了语义判据，还断言旧直译
/// IR 的具体形状（`alloca i32` / `load i32, i32*`）——那是被删实现的内部细节，按「只保留语义断言」
/// 处理；语义判据只有一个：**每个优化级别下输出都必须等于解释器**。
///
/// 为什么必须四个级别都测：旧 LLVM 后端有过「写 4 字节、读 8 字节」的布尔槽缺陷，
/// `-O2` 的常量折叠把它掩盖成正确值（输出 `true`），只有 `-O0` 暴露成 `4294967297`。
/// 只在默认级别测，等于让编译器替你把 bug 藏起来。
#[test]
fn boolean_variables_match_the_interpreter_at_every_opt_level() {
    if !have_compiler() {
        eprintln!("跳过：找不到 C 编译器（可用 HENOSIS_CC 指定）");
        return;
    }
    let src = concat!(
        "let a = 1 < 2\n",
        "print(a)\n",
        "let b = 1 > 2\n",
        "print(b)\n",
        "print(1 < 2)\n",
        "if a {\n",
        "    print(\"yes\")\n",
        "} else {\n",
        "    print(\"no\")\n",
        "}\n",
        "fn is-big(n: Integer) -> Boolean {\n",
        "    return n > 10\n",
        "}\n",
        "var n = 0\n",
        "while n < 12 {\n",
        "    n += 1\n",
        "}\n",
        "let big = is-big(n)\n",
        "print(big)\n",
        "print(not big)\n",
        "var flag = false\n",
        "flag = a\n",
        "print(flag)\n",
        "fn shout(flag: Boolean) -> None {\n",
        "    print(flag)\n",
        "}\n",
        "shout(big)\n",
        "shout(flag)\n",
    );
    let expected = henosis::eval::run(src).expect("解释器执行失败");
    assert_eq!(
        expected, "true\nfalse\ntrue\nyes\ntrue\nfalse\ntrue\ntrue\ntrue\n",
        "解释器对布尔变量的输出变了（本用例以它为基准）：{expected:?}"
    );
    let out_dir = common::ScratchDir::new("native-parity-bool-opt");
    let src_path = out_dir.join("bools.henosis");
    fs::write(&src_path, src).unwrap();
    for opt in ["0", "1", "2", "3"] {
        let exe = out_dir.join(format!("bools-O{opt}{}", std::env::consts::EXE_SUFFIX));
        let ll = out_dir.join(format!("bools-O{opt}.ll"));
        // 走真实 CLI：`--emit-llvm` 让这条用例落在 LLVM 路线上（与旧用例同一后端）。
        let build = Command::new(env!("CARGO_BIN_EXE_henosis"))
            .arg("build")
            .arg(&src_path)
            .arg(format!("--opt={opt}"))
            .arg(format!("--emit-llvm={}", ll.display()))
            .arg(format!("--out={}", exe.display()))
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "-O{opt} 构建失败\n{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let run = Command::new(&exe).output().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&run.stdout),
            expected,
            "-O{opt} 产物与解释器不一致（布尔槽读写宽度不同？）"
        );
    }
}

// ---- Option 的打印分派（task-81）----

/// 返回 `Option` 的四个调用点**直接 `print`** 时必须与解释器一致：
///
/// 回归背景：`ir_to_c` 的打印分派只认载荷类型。`Map.get` 缺失时**静默印 0**
/// （能编过、能跑、答案错——最危险的一类）；`Integer.tryParse` / `Process.get` /
/// `JsonError.position` 则把 `hi_opt_int` / `hi_opt_str` 塞进 `hi_print_int`，
/// 变成 C 编译错误；LLVM 侧的 `%hi_opt_str` 干脆没有打印分支。
/// 两个后端还必须与解释器逐字节一致，否则「C 印 0、LLVM 印 null」会互相掩盖。
const OPTION_PRINTS: &str = r#"record R {
    id: String
}

let m: Map<Text, Integer> = {
    "a": 1
}
print("map-hit")
print(m.get("a"))
print("map-missing")
print(m.get("b"))

let t: Map<Text, Text> = {
    "a": "x"
}
print("text-hit")
print(t.get("a"))
print("text-missing")
print(t.get("b"))

print("tryparse-hit")
print(Integer.tryParse("42"))
print("tryparse-missing")
print(Integer.tryParse("nope"))

print("process-hit")
print(Process.get("PATH"))
print("process-missing")
print(Process.get("HENOSIS_OPT_PRINT_NOT_SET"))

print("json-position")
switch Json.parse("not json") {
    Ok(doc) => print("ok")
    Err(e) => print(e.position)
}

let wire = "\{\"id\": 1\}"
let loaded: Result<R, JsonError> = Json.parse(wire)
print("json-shape-position")
switch loaded {
    Ok(o) => print(o.id)
    Err(e) => print(e.position)
}

// 插值走的是另一条发射路径（hi_fmt_opt_*）；漏了它就是 silently 0。
let key = "b"
let text = "interp={m.get(key)}"
print(text)
"#;

#[test]
fn option_values_print_like_the_interpreter() {
    let expected = henosis::eval::run(OPTION_PRINTS).expect("解释器执行失败");
    // 语义基准逐条钉住：缺失一律 `null`，命中印载荷。
    for (label, want) in [
        ("map-hit", "1"),
        ("map-missing", "null"),
        ("text-hit", "x"),
        ("text-missing", "null"),
        ("tryparse-hit", "42"),
        ("tryparse-missing", "null"),
        ("process-missing", "null"),
        ("json-position", "1"),
        ("json-shape-position", "null"),
    ] {
        assert!(
            expected.contains(&format!("{label}\n{want}\n")),
            "解释器输出里 `{label}` 不是 `{want}`：{expected:?}"
        );
    }
    assert!(
        !expected.contains("process-hit\nnull"),
        "PATH 应当存在（本用例用它测「命中」分支）：{expected:?}"
    );
    assert!(
        expected.contains("interp=null\n"),
        "插值里的缺失 Map.get 应当是 null：{expected:?}"
    );
    run_three_way("option-prints", OPTION_PRINTS);
}

/// 段修饰符（0038）的三路对拍：五种形态 + 修饰符逆序 + 运行期长度。
///
/// 语义基准是解释器：先建全零列表，再**按书写顺序**依次执行修饰符、后写覆盖先写。
/// `started` 从索引 0 放起、`ended` 从末位向前放起（保持列表顺序）、`filled` 全填。
/// 未写 `filled` 时没被写到的槽保持**零值**（不是复制 started 的末元素）。
///
/// **这段源码是 0038 修订前的合法写法**：它的期望输出在修订前后**必须逐字不变**
/// （归一化模型与顺序模型对单次修饰符的结果一致），这是向后兼容的直接证据。
const LIST_SEGMENTS: &str = r#"let a = [ ... 5 ]
let b = [ ... 5 ] filled with 0
let c = [ ... 5 ] started with [1, 2, 3]
let d = [ ... 5 ] ended with [3, 4, 5]
let e = [ ... 7 ] filled with 0 started with [1, 2, 3] ended with [5, 6, 7]
let swapped = [ ... 7 ] ended with [5, 6, 7] started with [1, 2, 3]
let n = 4
let grows = [ ... n ] started with [1]
print(a)
print(b)
print(c)
print(d)
print(e)
print(swapped)
print(grows)
print(e.length)
"#;

#[test]
fn list_segments_run_three_way() {
    let expected = henosis::eval::run(LIST_SEGMENTS).expect("解释器执行失败");
    assert_eq!(
        expected,
        "[0, 0, 0, 0, 0]\n[0, 0, 0, 0, 0]\n[1, 2, 3, 0, 0]\n[0, 0, 3, 4, 5]\n[1, 2, 3, 0, 5, 6, 7]\n[1, 2, 3, 0, 5, 6, 7]\n[1, 0, 0, 0]\n7\n",
        "段修饰符的语义基准变了：{expected:?}"
    );
    run_three_way("list-segments", LIST_SEGMENTS);
}

/// 0038 修订后的语义：修饰符**可任意排序、可重复**，按**书写顺序**依次执行、
/// 后写覆盖先写（不再归一化）。
///
/// 覆盖用户给的例子、`filled` 写在后面（全填会盖掉前面的段）、`ended` 重复、
/// 三段乱序、以及运行期长度。
const LIST_SEGMENTS_ORDERED: &str = r#"let f = [ ... 5 ] filled with 0 started with [1, 2, 3] started with [4, 5]
let g = [ ... 5 ] started with [1, 2, 3] filled with 0
let h = [ ... 5 ] ended with [1, 2] ended with [8, 9]
let i = [ ... 7 ] ended with [5, 6, 7] started with [1, 2, 3] filled with 0
let j = [ ... 5 ] started with [1, 2, 3] ended with [7, 8] started with [3]
let n = 4
let k = [ ... n ] started with [1, 2, 3] filled with 9 ended with [7]
print(f)
print(g)
print(h)
print(i)
print(j)
print(k)
"#;

#[test]
fn list_segments_run_in_written_order_three_way() {
    let expected = henosis::eval::run(LIST_SEGMENTS_ORDERED).expect("解释器执行失败");
    assert_eq!(
        expected,
        "[4, 5, 3, 0, 0]\n[0, 0, 0, 0, 0]\n[0, 0, 0, 8, 9]\n[0, 0, 0, 0, 0, 0, 0]\n[3, 2, 3, 7, 8]\n[9, 9, 9, 7]\n",
        "顺序执行 / 后者覆盖的语义基准不对：{expected:?}"
    );
    run_three_way("list-segments-ordered", LIST_SEGMENTS_ORDERED);
}

/// 运行期边界（0038 第七节）：`N` 是变量时「**这一次写入**是否超过容量」只能
/// 运行期判定，两个后端必须生成检查代码，且**行号取列表所在行**（clamp 那次的教训）。
///
/// 注意判据从「段总长」改成了「单次写入」（0038 修订）：旧写法
/// `started [1, 2] ended [3, 4]` 在 n=3 时合计 4 > 3，旧模型报错；
/// 新模型两次写入各 2 个元素、都不越界，结果是 `[1, 3, 4]`（合法）。
/// 所以这里用**单个 started 就超容量**的写法。
const LIST_SEGMENTS_OVERFLOW: &str = r#"fn main() {
    let n = 3
    let bad = [ ... n ] started with [1, 2, 3, 4]
    print(bad)
}
"#;

/// 内联聚合表达式直接打印：`print([ ... 5 ] started with […])` 这类**不先落变量**
/// 的写法以前只有 C 后端拒绝（「ir_to_c 尚未支持打印该表达式」），解释器与 LLVM 都行。
///
/// 根因不在下降（MIR 里 `print` 的实参就是原始 `Value::List`，没有被包成
/// `Sequence` / 临时量），而在 **C 侧打印分派的判据**：它按值的**形状**选打印器，
/// 形状表里只有 `Load(槽)` 查得到 `hi_ilist`，列表字面量本身没有分支。
/// 修法是让打印与生成共用 `list_kind`（`ir_to_c`），并给记录构造 / 整数分支的
/// switch 补上打印器。这一条把三种聚合形态固化在三路对拍上。
const PRINT_INLINE_AGGREGATES: &str = r#"record Point {
    x: Integer
    y: Integer
}

fn main() {
    print([1, 2, 3])
    print([ ... 3 ] filled with 0)
    print([ ... 5 ] started with [1, 2, 3] started with [4, 5])
    print(["a", "b"])
    print([])
    print(Point(x: 3, y: 4))
    print({ "a": 1 })

    let j = 2
    print(switch j {
        1 => 10
        2 => 20
        _ => 30
    })

    // 表达式 if 与 comptime 也是「内联」的聚合来源，形状分派同样漏了它们。
    let c = 1 < 2
    print(if c then [1, 2] else [3, 4])
    print(comptime { 1 + 1 })
}
"#;

/// 字符串转义：**解释器是基准**，两个后端的字节数必须一样。
///
/// 缺陷：`lower::unquote` 只还原 `\"` 与 `\\`，其余转义留给插值那一步；
/// 而「不含 `{` 的字符串」根本不进插值，于是 `"\ta"` 带着反斜杠走到
/// `escape_c` 被二次转义成字面 `\t`——解释器 2 字节、两个后端 3 字节。
/// 现在转义表只有一份（`lexer::escape_char`），三路同一个字节数。
const ESCAPES: &str = r#"// 七个定义的转义：一律按一个字符算
print("\ta".count(.inByte))
print("\na".count(.inByte))
print("\ra".count(.inByte))
print("\\a".count(.inByte))
print("\"a".count(.inByte))
print("\{a\}".count(.inByte))

// 未定义转义：丢反斜杠、留字符（不报错）
print("\q".count(.inByte))
print("[\q]")

// 字面花括号不开启插值
print("[\{ x \}]")

// 多行字符串的定界符是三个引号
print("""a\tb""".count(.inByte))

// 模式位置的文本常量与值位置同口径
switch "a\tb" {
    "a\tb" => print("hit")
    _ => print("miss")
}
"#;

#[test]
fn string_escapes_run_three_way() {
    let expected = henosis::eval::run(ESCAPES).expect("解释器执行失败");
    assert_eq!(
        expected,
        "2
2
2
2
2
3
1
[q]
[{ x }]
3
hit
",
        "转义的语义基准变了（基准是解释器）：{expected:?}"
    );
    run_three_way("escapes", ESCAPES);
}

/// `super.m()`：父类版本必须**物化**到子类上，而不是「找到现成的」。
///
/// 前提（已核实代码）：继承重发那一遍有 `shadowed_by_own`——子类自己有同名
/// 方法就 `continue`，所以 `Dog` 上只有 `hi_cls_Dog_describe`（Dog 自己的体），
/// 父类那份**根本不存在**。`super` 因此不是「查表命中」，而是「复制一份父类的
/// 方法体、按子类 self 重发」。这条用例钉住的正是这条身份：
/// 同一个类上两份方法并存，各调各的。
///
/// 防递归的判据：`Dog::describe` 调 `super.describe()`、而 `Animal::describe`
/// **不调** super。若后者被错误的决议到 Dog 自己的版本，运行时就会栈溢出
/// （不是输出错，是进程崩）——所以这条用例同时是「不递归」的证据。
const SUPER_BASIC: &str = r#"class Animal(let name: Text) {
    fn describe() -> Text => "I am " + name
}
class Dog(let name: Text) extends Animal(name: name) {
    fn describe() -> Text => "Dog: " + super.describe()
}
print(Dog(name: "Rex").describe())
"#;

#[test]
fn super_call_uses_the_parent_version_three_way() {
    let expected = henosis::eval::run(SUPER_BASIC).expect("解释器执行失败");
    assert_eq!(
        expected, "Dog: I am Rex\n",
        "super 的语义基准变了（解释器是基准）：{expected:?}"
    );
    run_three_way("super-basic", SUPER_BASIC);
}

/// 三层链：`C extends B extends A`，B 与 C 都覆盖并调 `super`。
///
/// 这条同时钉住两件事：
/// - **每层的 super 只看得到紧邻的上一层**（C 的 super 是 B、B 的 super 是 A），
///   不是「一路到最顶上」；
/// - **父类方法体里的 super 继续往上走**：B 的 describe 里写 `super.describe()`，
///   它自己的 `super` 早在 B 被下降时就决议成了 A。C 上物化的是 B 的体，
///   而 B 的体里调的是 `super__A__describe`——链因此逐层收窄，不会绕回。
const SUPER_THREE_LAYERS: &str = r#"class A {
    fn describe() -> Text => "A"
}
class B extends A {
    fn describe() -> Text => "B(" + super.describe() + ")"
}
class C extends B {
    fn describe() -> Text => "C(" + super.describe() + ")"
}
print(C().describe())
print(B().describe())
print(A().describe())
"#;

#[test]
fn super_call_walks_the_chain_layer_by_layer_three_way() {
    let expected = henosis::eval::run(SUPER_THREE_LAYERS).expect("解释器执行失败");
    assert_eq!(
        expected, "C(B(A))\nB(A)\nA\n",
        "三层 super 的语义基准变了：{expected:?}"
    );
    run_three_way("super-three-layers", SUPER_THREE_LAYERS);
}

/// 覆盖回归：**不写 super** 的继承 / 覆盖三路一致。
///
/// 与上面两条是一组对照：物化只在真的出现 `super` 时发生，普通覆盖的
/// 产物形状（符号名、调用目标）一个字节都不该变。
const OVERRIDE_WITHOUT_SUPER: &str = r#"class Animal(let name: Text) {
    fn describe() -> Text => "I am " + name
    fn speak() -> Text => "..."
}
class Dog(let name: Text) extends Animal(name: name) {
    fn speak() -> Text => "Woof"
}
// 只覆盖 speak，describe 走继承重发
print(Dog(name: "Rex").describe())
print(Dog(name: "Rex").speak())
print(Animal(name: "Cat").speak())
"#;

#[test]
fn override_without_super_runs_three_way() {
    let expected = henosis::eval::run(OVERRIDE_WITHOUT_SUPER).expect("解释器执行失败");
    assert_eq!(
        expected, "I am Rex\nWoof\n...\n",
        "覆盖（无 super）的语义基准变了：{expected:?}"
    );
    run_three_way("override-without-super", OVERRIDE_WITHOUT_SUPER);
}

/// `super` 也要能落到 **`extend` 追加上去的方法**上。
///
/// 解释器 `find_method_on_parent` 在类方法之后继续查 `extensions`，所以
/// `extend Base { fn extra() … }` 也属于「父类链上有这个方法」。
/// 这条用例钉住的是**顺序**：物化阶段从 `layout.methods` 取父类版本，所以
/// extend 的合并必须排在 `super` 物化**之前**——反过来写会得到
/// 「下降期指向 Base，Mir::super_target 指向 None」。
const SUPER_ONTO_EXTEND_METHOD: &str = r#"class Base {
    fn greet() -> Text => "base-greet"
}
extend Base {
    fn extra() -> Text => "base-extra"
}
class Sub extends Base {
    fn greet() -> Text => "sub(" + super.greet() + ")"
    fn callExtra() -> Text => super.extra()
}
print(Sub().greet())
print(Sub().callExtra())
"#;

#[test]
fn super_resolves_onto_extend_methods_three_way() {
    let expected = henosis::eval::run(SUPER_ONTO_EXTEND_METHOD).expect("解释器执行失败");
    assert_eq!(
        expected, "sub(base-greet)\nbase-extra\n",
        "super 落到 extend 方法上的语义基准变了：{expected:?}"
    );
    run_three_way("super-onto-extend", SUPER_ONTO_EXTEND_METHOD);
}

/// 接口默认方法里写**裸方法名**：调同接口的另一个方法。
///
/// 缺陷原貌（2026-11-30）：`twice()` 里的 `greet()` 被下降成顶层函数调用，
/// 两个后端都报「未知函数 greet」——而 `greet` 就写在同一个接口的第 2 行。
/// 解释器此前同样不支持（`34d1bd7` 修的是它），三路一起缺。
///
/// 判据：接收者类型取 `method_owner` 栈顶（`call_method` 压进去的**接收者实例类型**），
/// 于是实现类覆盖 `greet` 时调的是实现类的（动态派发，与 Java / Kotlin 的 default method 一致）。
const BARE_CALL_IN_INTERFACE_DEFAULT: &str = r#"interface Greeter {
    fn greet() -> Text => "hello"
    fn twice() -> Text => "{greet()} {greet()}"
}

class Sub implements Greeter {
    fn greet() -> Text => "sub"
}

class Plain implements Greeter {
}

print(Sub().twice())
print(Plain().twice())
"#;

#[test]
fn bare_method_call_inside_interface_default_runs_three_way() {
    let expected =
        henosis::eval::run(BARE_CALL_IN_INTERFACE_DEFAULT).expect("解释器执行失败");
    assert_eq!(
        expected, "sub sub\nhello hello\n",
        "接口默认方法内裸名调用的语义基准变了：{expected:?}"
    );
    run_three_way("bare-call-in-interface-default", BARE_CALL_IN_INTERFACE_DEFAULT);
}

/// 普通类的方法之间互调：同一判据，不是给接口开的特例。
///
/// 缺陷原貌与上面同一条路：`eval_call` 的裸名分支根本不查方法。
const BARE_CALL_IN_CLASS_METHOD: &str = r#"class A {
    fn greet() -> Text => "hi"
    fn twice() -> Text => "{greet()}!"
}

print(A().twice())
"#;

#[test]
fn bare_method_call_inside_class_method_runs_three_way() {
    let expected = henosis::eval::run(BARE_CALL_IN_CLASS_METHOD).expect("解释器执行失败");
    assert_eq!(
        expected, "hi!\n",
        "类方法内裸名调用的语义基准变了：{expected:?}"
    );
    run_three_way("bare-call-in-class-method", BARE_CALL_IN_CLASS_METHOD);
}

/// **顶层函数优先**：方法体里的裸名只要是顶层函数，就不能被方法抢走。
///
/// 这条钉的是「向后兼容钉死的顺序」：方法体里的裸名以前解析到顶层函数，
/// 加了方法回退之后不能反过来让既有程序静默改语义。
const BARE_NAME_PREFERS_TOP_LEVEL_FUNCTION: &str = r#"fn greet() -> Text => "top"

class A {
    fn greet() -> Text => "hi"
    fn twice() -> Text => "{greet()}!"
}

print(A().twice())
"#;

#[test]
fn bare_name_prefers_a_top_level_function_three_way() {
    let expected =
        henosis::eval::run(BARE_NAME_PREFERS_TOP_LEVEL_FUNCTION).expect("解释器执行失败");
    assert_eq!(
        expected, "top!\n",
        "裸名优先级（顶层函数优先）的语义基准变了：{expected:?}"
    );
    run_three_way("bare-name-prefers-top-level", BARE_NAME_PREFERS_TOP_LEVEL_FUNCTION);
}

/// `super` 落到**父类 `implements` 的接口默认方法**上。
///
/// 缺陷原貌（2026-11-30）：解释器 `find_method_on_parent` 在类方法 / extend 之后
/// 还有第三轮——沿同一条 extends 链查 `implements`，只认有默认实现的接口方法；
/// 两个原生后端没有这一轮，同一个程序在解释器给出 `iface-default`、在 build 下
/// 报「父类链上没有方法 greet」。这是**真三路不一致**里最糟的一类。
///
/// 注意与「自己直接 implements」的区别：那种写法 `super` 从**父类**开始找，
/// 自己实现的接口不在链上，三路一致拒绝（见 `super_call_from_a_direct_implementer_is_rejected`）。
const SUPER_ONTO_PARENT_IMPLEMENTS_DEFAULT: &str = r#"interface Greeter {
    fn greet() -> Text => "iface-default"
}

class Base implements Greeter {
}

class S extends Base {
    fn greet() -> Text => "s"
    fn call() -> Text => super.greet()
}

print(S().call())
"#;

#[test]
fn super_lands_on_a_parents_interface_default_three_way() {
    let expected =
        henosis::eval::run(SUPER_ONTO_PARENT_IMPLEMENTS_DEFAULT).expect("解释器执行失败");
    assert_eq!(
        expected, "iface-default\n",
        "super 落到父类 implements 的接口默认方法的语义基准变了：{expected:?}"
    );
    run_three_way("super-parent-implements-default", SUPER_ONTO_PARENT_IMPLEMENTS_DEFAULT);
}

/// `super` 落到接口默认方法之后，方法体里**再裸调本接口方法**仍然虚派发到实现类。
///
/// 这一条钉住 `method_owner`（接收者类型，裸名虚派发）与 `method_layer`（方法体出处，
/// `super` 跳过的起点）是**两个栈**。混用一个栈时解释器给 `base/base`、两个后端给
/// `s(base)/s(base)`——同一份源码两种输出。
const SUPER_DEFAULT_BODY_CALLS_VIRTUALLY: &str = r#"interface Greeter {
    fn greet() -> Text => "iface-default"
    fn twice() -> Text => "{greet()}/{greet()}"
}

class Base implements Greeter {
    fn greet() -> Text => "base"
}

class S extends Base {
    fn greet() -> Text => "s(" + super.greet() + ")"
    fn viaDefault() -> Text => super.twice()
}

print(S().greet())
print(S().viaDefault())
"#;

#[test]
fn super_into_a_default_method_body_still_dispatches_virtually_three_way() {
    let expected = henosis::eval::run(SUPER_DEFAULT_BODY_CALLS_VIRTUALLY)
        .expect("解释器执行失败");
    assert_eq!(
        expected, "s(base)\ns(base)/s(base)\n",
        "super 进入默认方法体后的虚派发语义变了：{expected:?}"
    );
    run_three_way("super-default-body-virtual", SUPER_DEFAULT_BODY_CALLS_VIRTUALLY);
}

/// 方法只声明在**祖父类**、直接父类没有时，`layer` 必须取声明处而不是直接父类。
///
/// 这条钉的是「`super` 跳过的起点是方法体的**出处**」：取直接父类会让祖父方法体里
/// 再写 `super.m()` 指回自己（无限递归）；取声明处才继续往上走。
/// 同一份程序还顺带钉住父类方法体里的裸名调用是**虚派发**（`A(describe)` 里
/// 裸调 `name()` 拿到的是 `C::name`，不是 `A::name`）——Java / Kotlin 同一条语义。
const SUPER_FROM_A_GRANDPARENT: &str = r#"class A {
    fn describe() -> Text => "A(" + name() + ")"
    fn name() -> Text => "a"
}

class B extends A {
}

class C extends B {
    fn describe() -> Text => "C:" + super.describe()
    fn name() -> Text => "c"
}

print(C().describe())
"#;

#[test]
fn super_from_a_grandparent_keeps_dispatching_virtually_three_way() {
    let expected = henosis::eval::run(SUPER_FROM_A_GRANDPARENT).expect("解释器执行失败");
    assert_eq!(
        expected, "C:A(c)\n",
        "祖父类 super 的语义基准变了：{expected:?}"
    );
    run_three_way("super-from-grandparent", SUPER_FROM_A_GRANDPARENT);
}

/// 负向：父类链上没有这个方法时必须报错，且**三路的文案与行号一致**。
///
/// 不能退化成「调自己」（无限递归）或「编译通过、运行崩」。
/// 解释器的措辞是「父类链上没有方法 …（super 从 X 的父类开始找）」，
/// 下降阶段必须逐字复刻——用户看到的同一个错误不该因为换了执行方式而变化。
#[test]
fn super_call_to_a_missing_parent_method_is_rejected() {
    // 解释器：明确拒绝而不是崩。
    let src = "class A {\n    fn hi() -> Text => \"A.hi\"\n}\nclass B extends A {\n    fn call() -> Text => super.nope()\n}\nprint(B().call())\n";
    let error = henosis::eval::run(src).expect_err("父类链上没有 super.nope");
    assert!(
        error.message.contains("父类链上没有方法"),
        "解释器的措辞变了：{}",
        error.message
    );

    // 下降阶段：同一类错误必须在 build 时就报出来（不是留到运行期）。
    let lowered = henosis::lower::Lowerer::new(src, &henosis::parser::parse(src).tokens)
        .lower_module(&henosis::parser::parse(src).root);
    let error = lowered.expect_err("下降阶段必须拒绝父类链上不存在的方法");
    assert!(
        error.message.contains("父类链上没有方法"),
        "下降阶段的措辞应当与解释器一致，实际：{}",
        error.message
    );
}

#[test]
fn print_inline_aggregates_runs_three_way() {
    let expected = henosis::eval::run(PRINT_INLINE_AGGREGATES).expect("解释器执行失败");
    assert_eq!(
        expected,
        "[1, 2, 3]
[0, 0, 0]
[4, 5, 3, 0, 0]
[a, b]
[]
Point { x: 3, y: 4 }
{a: 1}
20
[1, 2]
2
",
        "内联聚合打印的语义基准变了：{expected:?}"
    );
    run_three_way("print-inline-aggregates", PRINT_INLINE_AGGREGATES);
}

/// 三路都**必须失败**，且 stderr 逐字节一致（解释器 / C / LLVM 同一个行号与文案）。
fn assert_three_way_stderr(name: &str, src: &str, expected: &str) {
    if !have_compiler() {
        eprintln!("跳过：找不到 C 编译器（可用 HENOSIS_CC 指定）");
        return;
    }
    // 每个用例独占目录：两个 `cargo test` 进程并跑时不能抢同一批 .exe（见 tests/common/mod.rs）。
    let out_dir = common::ScratchDir::new("native-parity");
    let src_path = out_dir.join(format!("{name}.henosis"));
    fs::write(&src_path, src).unwrap();

    let interpreter = henosis::eval::run(src).expect_err("解释器必须拒绝这段源码");
    assert_eq!(
        format!("{}: {}\n", interpreter.line, interpreter.message),
        expected,
        "{name}: 解释器的行号 / 文案与基准不一致"
    );

    let c_exe = out_dir.join(format!("{name}-c{}", std::env::consts::EXE_SUFFIX));
    let c_build = Command::new(env!("CARGO_BIN_EXE_henosis"))
        .arg("build")
        .arg(&src_path)
        .arg(format!("--out={}", c_exe.display()))
        .output()
        .unwrap();
    assert!(
        c_build.status.success(),
        "{name}: 运行期边界不该让 C 后端编译失败\n{}",
        String::from_utf8_lossy(&c_build.stderr)
    );
    let c_run = Command::new(&c_exe).output().unwrap();
    assert_eq!(c_run.status.code(), Some(1), "{name}: C 产物应当以 1 退出");
    assert_eq!(
        String::from_utf8_lossy(&c_run.stderr),
        expected,
        "{name}: C 产物的报错与解释器不一致"
    );

    let ll_exe = out_dir.join(format!("{name}-ll{}", std::env::consts::EXE_SUFFIX));
    let ll_ir = out_dir.join(format!("{name}.ll"));
    let ll_build = Command::new(env!("CARGO_BIN_EXE_henosis"))
        .arg("build")
        .arg(&src_path)
        .arg(format!("--emit-llvm={}", ll_ir.display()))
        .arg(format!("--out={}", ll_exe.display()))
        .output()
        .unwrap();
    assert!(
        ll_build.status.success(),
        "{name}: 运行期边界不该让 LLVM 后端编译失败\n{}",
        String::from_utf8_lossy(&ll_build.stderr)
    );
    let ll_run = Command::new(&ll_exe).output().unwrap();
    assert_eq!(ll_run.status.code(), Some(1), "{name}: LLVM 产物应当以 1 退出");
    assert_eq!(
        String::from_utf8_lossy(&ll_run.stderr),
        expected,
        "{name}: LLVM 产物的报错与解释器不一致"
    );
}

/// `Result` 的**最后三种聚合**：`hi_slist_result` / `hi_dt_result` / `hi_regex_result`。
///
/// 三种缺陷各有各的根因，一起钉在这里：
///
/// 1. `print(DateTime.parse(…))` 内联打印：C 的**内建返回分支**压根没登记
///    `hi_dt_result`，落到 `_ => "hi_print_int"`，产物是
///    `hi_print_int(hi_time_parse(…))`，clang 报「passing 'hi_dt_result' to
///    parameter of incompatible type 'hi_int'」。先绑定再打印是通的（走读槽分支）
///    ——同一件事两处实现、漏一处。
/// 2. `Err("boom")` 的复合字面量：原来发 `{ 1, 0, "boom" }`，第 2 格给**标量 0**
///    去初始化 `hi_slist`（结构体）字段，字段整体错位，clang 报的却是第 3 格
///    `const char **` vs `char[5]` —— 离根因两跳。改 C99 指定初始化器。
/// 3. `print(f())`（f 返回 `Result<List<Text>, Text>`）：用户函数分支漏了
///    `hi_slist_result`，报「还不能直接打印 f 的返回值」而绑定形态正常。
///
/// **`Regex` 已经并回同一条判据**：`hi_regex_result` 的打印入口
/// （`hi_print_regex_result_fields`）补齐后，三路都印 `Ok(<regex>)`——
/// 见 `regex_compile_inline_print_runs_three_way`。
const RESULT_AGGREGATE_TAIL: &str = r#"fn ok_list() -> Result<List<Text>, Text> {
    Ok(["a", "b"])
}

print(ok_list())
print(DateTime.parse("2026-11-23T01:30:05Z"))
"#;

/// `Err("boom")` 走**绑定**形态：这条以前是 clang 崩溃（复合字面量错位）。
const RESULT_AGGREGATE_TAIL_ERR_BOUND: &str = r#"fn err_list() -> Result<List<Text>, Text> {
    Err("boom")
}

let v = err_list()
print(v)
"#;

#[test]
fn result_aggregate_tail_runs_three_way() {
    let expected = henosis::eval::run(RESULT_AGGREGATE_TAIL).expect("解释器执行失败");
    assert_eq!(
        expected,
        "Ok([a, b])\nOk(DateTime { unixMillis: 1795397405000, offsetMinutes: 0 })\n",
        "Result 尾部聚合的语义基准变了：{expected:?}"
    );
    run_three_way("result-aggregate-tail", RESULT_AGGREGATE_TAIL);

    let expected =
        henosis::eval::run(RESULT_AGGREGATE_TAIL_ERR_BOUND).expect("解释器执行失败");
    assert_eq!(expected, "Err(boom)\n", "绑定形态的 Err 语义基准变了");
    run_three_way("result-aggregate-tail-err-bound", RESULT_AGGREGATE_TAIL_ERR_BOUND);
}

/// `print(Regex.compile(…))` 三路一致：`Ok(<regex>)`。
///
/// 基准来自解释器 `Value::Regex` 的 Display：**不带分配序号**（`value.rs:160`，
/// c962899 之后是 `<regex>`）。两个后端各走一次同一段运行时文本：
///
/// - C：`result_print_statement` 的 `("hi_regex_result", _)` 分支 →
///   `hi_print_regex_result_fields`；
/// - LLVM：`emit_print_result` 的 `%hi_regex_result` 分支 → 同一个运行时入口。
///
/// **不透明指针是关键**：`hi_regex` 只有 `typedef struct hi_regex hi_regex;`，
/// 打印器只按 `is_err` 分派、Ok 侧写死文本——所以不需要解引用、不需要读模式。
///
/// 这条以前钉的是「明确报错」（`hi_regex_result` 没有打印入口，兜底落
/// `hi_print_int` 会让 clang 报 ABI 不兼容）。现在入口补齐，测试改为钉**三路一致**：
/// 两个**不同**的正则必须印出**相同**文本（序号真的没了，不是碰巧相同）。
///
/// 另附一条回归：`switch` 取出 Ok 载荷后 `.isMatch` 仍可用（不能修坏）。
const REGEX_RESULT_PRINT: &str = r#"print(Regex.compile("a+"))
print(Regex.compile("b+"))
switch Regex.compile("a+") {
    Ok(x) => print(x.isMatch("xa"))
    Err(e) => print(e)
}
"#;

#[test]
fn regex_compile_inline_print_runs_three_way() {
    if !have_compiler() {
        eprintln!("跳过：找不到 C 编译器（可用 HENOSIS_CC 指定）");
        return;
    }
    let expected = henosis::eval::run(REGEX_RESULT_PRINT).expect("解释器执行失败");
    assert_eq!(
        expected,
        "Ok(<regex>)\nOk(<regex>)\ntrue\n",
        "Regex 打印的语义基准变了（两个不同正则必须印同一段文本）：{expected:?}"
    );
    run_three_way("regex-inline-print", REGEX_RESULT_PRINT);
}

#[test]
fn list_segments_overflow_is_a_runtime_error_with_line() {
    assert_three_way_stderr(
        "list-segments-overflow",
        LIST_SEGMENTS_OVERFLOW,
        "3: 定长列表的 started with 写入超过容量\n",
    );
}

/// 编译期边界（0038 第三节）：结构错误在下降阶段就拒绝，不留给运行期——
/// 这样编辑器与 `build` 看到的是同一条错误。
///
/// 「重复修饰符」与「filled 多余」都已从这张表里移除：0038 修订后前者合法
/// （每次都是独立写入）、后者不可能（`filled` 永远全填）。
#[test]
fn list_segment_structure_errors_are_compile_time() {
    for (src, needle) in [
        (
            "let e = [ ... 5 ] started with xs\n",
            "必须是列表字面量",
        ),
        (
            "let e = [ ... 5 ] ended with [ ... 2 ]\n",
            "不能是",
        ),
        (
            "let e = [ ... 5 ] started with [1, , 3]\n",
            "不允许空槽",
        ),
        (
            "let e = [ ... 5 ] started with [\"a\"]\n",
            "只支持整数元素",
        ),
    ] {
        let error = henosis::lower::lower_source(src)
            .err()
            .unwrap_or_else(|| panic!("这段源码必须被下降阶段拒绝：{src:?}"));
        assert!(
            error.to_string().contains(needle),
            "报错没点明 {needle}：{error}"
        );
    }
}

/// 构造实参必须按**字段名**落位，不是按源码顺序。
///
/// 缺陷原貌（2026-11-30，既有缺陷，不是本批引入）：解释器按字段名绑值
/// （`values.insert(field, value)`），两个后端却按**实参位置**对应字段顺序
/// （`ir_to_c` 的 `layout.get(index)` / `ir_to_llvm` 的 `layout.fields[index]`）。
/// 于是 `P(y: 2, x: 1)` 在解释器给 `x=1, y=2`，两个后端一起给 `x=2, y=1`——
/// **两个后端互相一致所以一起错**，只有拿解释器做基准才看得出来。
///
/// 修法在 `lower`：实参名只在 AST 的 `Param.text` 上（MIR 的 `Value::Call` 不带名字），
/// 下降是最后一个还看得见名字的地方。判据复用 `check::align_args`（与函数调用同一套）。
const CONSTRUCT_NAMED_ARGS_OUT_OF_ORDER: &str = r#"class P(let x: Integer, let y: Integer) {
    fn showX() -> Integer => x
    fn showY() -> Integer => y
}

let a = P(y: 2, x: 1)
print(a.showX())
print(a.showY())
"#;

#[test]
fn construct_named_args_out_of_order_run_three_way() {
    let expected = henosis::eval::run(CONSTRUCT_NAMED_ARGS_OUT_OF_ORDER).expect("解释器执行失败");
    assert_eq!(
        expected, "1\n2\n",
        "乱序命名实参的语义基准变了：{expected:?}"
    );
    run_three_way("construct-named-out-of-order", CONSTRUCT_NAMED_ARGS_OUT_OF_ORDER);
}

/// 对照组：**位置实参**的构造按声明顺序落位，重排判据不能把它写坏。
///
/// 这条只走两个原生后端（解释器对全位置构造有既有的字段绑定缺陷，与本次修复无关），
/// 所以直接调 `compile` 而不走 `run_three_way`——判据是「产物能构建且输出正确」。
const CONSTRUCT_POSITIONAL_ARGS: &str = r#"class P(let x: Integer, let y: Integer) {
    fn showX() -> Integer => x
    fn showY() -> Integer => y
}

let a = P(1, 2)
print(a.showX())
print(a.showY())
"#;

#[test]
fn construct_positional_args_keep_declaration_order() {
    if !have_compiler() {
        eprintln!("跳过：找不到 C 编译器（可用 HENOSIS_CC 指定）");
        return;
    }
    let out_dir = common::ScratchDir::new("construct-positional");
    let src_path = out_dir.join("construct-positional.henosis");
    fs::write(&src_path, CONSTRUCT_POSITIONAL_ARGS).unwrap();
    for (flavor, extra) in [("c", None), ("llvm", Some("--emit-llvm"))] {
        let exe = out_dir.join(format!("pos-{flavor}{}", std::env::consts::EXE_SUFFIX));
        let mut command = Command::new(env!("CARGO_BIN_EXE_henosis"));
        command.arg("build").arg(&src_path).arg(format!("--out={}", exe.display()));
        if let Some(flag) = extra {
            command.arg(flag);
        }
        let build = command.output().unwrap();
        assert!(
            build.status.success(),
            "位置实参构造（{flavor}）构建失败\n{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let run = Command::new(&exe).output().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&run.stdout),
            "1\n2\n",
            "位置实参构造（{flavor}）的输出不对：字段顺序被重排判据写坏了"
        );
    }
}

/// 语言层 `T?` 的**赋值与返回**（四段补齐的第 2 段）。
///
/// `let a: Integer? = 5` 的表示落对之后，这两条本该自动通——赋值与 `return` 都走
/// `coerce_value`（LLVM 侧的 `ir_to_c::coerce_to_ctype`）。这里钉住它们**真的**通了，
/// 并且 `b = null` 写进去的是缺失聚合（`b ?? 9` 必须是 9，不是载荷 0）。
const NULLABLE_ASSIGNMENT_AND_RETURN: &str = r#"var b: Integer? = 1
print(b ?? 9)
b = null
print(b ?? 9)
b = 4
print(b ?? 9)

var d: Integer? = null
d = 6
print(d ?? 9)

var c: Text? = "t"
print(c ?? "none")
c = null
print(c ?? "none")

fn five() -> Integer? => 5
fn none() -> Integer? => null
fn sign(n: Integer) -> Text? {
    if n > 0 then "pos" else null
}
fn echo(x: Integer?) -> Integer? => x
print(five() ?? 0)
print(none() ?? 0)
print(sign(1) ?? "none")
print(sign(-1) ?? "none")
print(echo(null) ?? 9)
print(echo(5) ?? 9)
"#;

#[test]
fn nullable_assignment_and_return_run_three_way() {
    let expected = henosis::eval::run(NULLABLE_ASSIGNMENT_AND_RETURN).expect("解释器执行失败");
    // 「先有值再 null」「先 null 再有值」两个方向都在：只测一个方向会漏掉
    // 「聚合槽被部分覆盖」（例如只写了载荷、标志位还是上一轮的值）这类问题。
    assert_eq!(
        expected, "1\n9\n4\n6\nt\nnone\n5\n0\npos\nnone\n9\n5\n",
        "可空赋值的语义基准变了：{expected:?}"
    );
    run_three_way("nullable-assign-return", NULLABLE_ASSIGNMENT_AND_RETURN);
}

/// 语言层 `T?` 的**形参 / 实参 / 字段**（四段补齐的第 3 段）。
///
/// 形参与实参本来就走 `coerce_value`；这一段真正修的是**字段初值**——
/// `emit_construct` 曾经绕过那个收口直接 `promote`，于是 `R(tag: null)` 报
/// 「不支持的类型转换：null -> %hi_opt_str」。记录与类在 MIR 里是两条路径
/// （`layout_fields` / `layout_fields` 的父类链版本），所以两条都钉。
///
/// 注意 `x ?? fallback` 的 **fallback 不能是可空值**（`Integer?`）：
/// 那在 C 侧就是既有缺陷（`(hi_int)(fallback)` 把聚合当标量强转，编译报错），
/// 与本段无关，这里用非可空 fallback 把本段的判据隔出来。
const NULLABLE_PARAMETERS_AND_FIELDS: &str = r#"record R {
    tag: Text?
    num: Integer?
}

extend R {
    fn label() -> Text => tag ?? "none"
    fn orElse(fallback: Integer) -> Integer? => num ?? fallback
}

class C {
    let v: Integer?
    let tag: Text?
    fn get() -> Integer => v ?? -1
    fn label() -> Text => tag ?? "none"
    fn orElse(fallback: Integer) -> Integer? => v ?? fallback
}

fn pick(x: Integer?) -> Integer? => x

print(R(tag: null, num: null).tag ?? "none")
print(R(tag: "x", num: 3).tag ?? "none")
print(R(tag: null, num: null).label())
print(R(tag: null, num: 5).orElse(2) ?? 0)
print(pick(null) ?? 1)
print(pick(8) ?? 1)
print(C(v: null, tag: null).get())
print(C(v: 5, tag: "t").get())
print(C(v: null, tag: null).label())
print(C(v: null, tag: null).orElse(2) ?? 0)
"#;

#[test]
fn nullable_parameters_and_fields_run_three_way() {
    let expected = henosis::eval::run(NULLABLE_PARAMETERS_AND_FIELDS).expect("解释器执行失败");
    assert_eq!(
        expected, "none\nx\nnone\n5\n1\n8\n-1\n5\nnone\n2\n",
        "可空字段的语义基准变了：{expected:?}"
    );
    run_three_way("nullable-params-fields", NULLABLE_PARAMETERS_AND_FIELDS);
}

/// 可选载荷的打印：**两侧都不许退回载荷打印**（缺失印零值就是这里的静默错值）。
///
/// 判据分两层：
/// 1. 产物形状——C 侧必须调 `hi_print_opt_float`，LLVM 侧必须走缺失感知的追加入口
///    `hi_fmt_opt_float`（它复用 `hi_print_float` 的文本出口）；
/// 2. 端到端——三路逐字节一致，所以「形状对了但印成 0」也过不了。
#[test]
fn option_payload_print_never_falls_back_to_payload() {
    let src = "let m: Map<Text, Number> = { \"a\": 1.5 }\nprint(m.get(\"b\"))\n";
    let expected = henosis::eval::run(src).expect("解释器执行失败");
    assert_eq!(expected, "null\n", "语义基准变了：{expected:?}");
    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect("C 后端应当支持打印 Number? 的可选值");
    assert!(
        c.contains("hi_print_opt_float"),
        "C 侧没有走可选值打印器（会退回载荷印成 0）：\n{c}"
    );
    let ll = henosis::ir_to_llvm::compile(&mir).expect("LLVM 后端应当支持打印 %hi_opt_float");
    assert!(
        ll.contains("hi_fmt_opt_float"),
        "LLVM 侧没有走缺失感知的格式化入口（会退回载荷印成 0）：\n{ll}"
    );
    run_three_way("option-print-number", src);
}

/// 语言层 `T?`（Integer? / Text? / Number? / Boolean?）的表示：
/// 两个原生后端都是**可选聚合**（`hi_opt_*` / `%hi_opt_*`），`null` 落成 `{ 0, 0 }`，
/// 与运行时逐字段同构。
///
/// 回归背景（2026-12-01）：`Ty::Nullable` 曾被两边的类型映射无条件剥成内层类型
/// （C 的 `ctype` / LLVM 的 `llvm_type`），于是 `let a: Integer? = null` 落成
/// `hi_int a = 0` / `i64 a`——`print(a)` 印 `0`、`a ?? 7` 因为「左值不是可选值」
/// 把右值**整个丢掉**也印 `0`，`Text? = null` 印空行。三条全是静默错值，退出码 0。
const NULLABLE_SCALARS: &str = r#"let a: Integer? = null
print(a)
print(a ?? 7)
let b: Text? = null
print(b)
print(b ?? "none")
print(null)
print(a == null)
let c: Integer? = 42
print(c)
print(c ?? 0)
print(c == null)
let d: Number? = null
print(d)
let e: Boolean? = null
print(e)
let f: Text? = "hi"
print(f)
print(f == null)
print("{b}|{f}")

fn pass(x: Integer?) -> Integer? => x
print(pass(null))
print(pass(5))
print(pass(null) ?? 9)

record P {
    x: Integer?
}
let p = P(x: null)
print(p.x)
print(P(x: 3).x ?? 8)
"#;

#[test]
fn nullable_scalars_match_the_interpreter_three_way() {
    // 四段补齐之后这条是**三路**对拍：表示、`null` 落位、`??`、`== null`、
    // `print`、插值、形参 / 返回、记录字段全部参与。
    run_three_way("nullable-scalars", NULLABLE_SCALARS);
}

/// 第 4 段：四种可空标量 × 两态 × **两种打印方式**（`print` 与插值）。
///
/// 每一对「`print(x ?? d)`」与「`print("{x ?? d}")`」必须**字节一致**——
/// 这两个请求在 LLVM 侧走的是两条不同的运行时入口（可选值的 print 走
/// `hi_fmt_opt_*` 再 `hi_print_str`；插值走同一个 `hi_fmt_opt_*` 但并进池槽），
/// 一旦分叉就是「同一个值在两种写法下印出不同文本」。
///
/// 顺带钉三件事：
/// - 直接打印可空值（缺失印 `null`、有值印载荷），四种载荷都走；
/// - `== null` / `!= null` 判的是标志位，不是拿载荷与 0 比；
/// - 裸 `print(null)` 印 `null`（C 侧同一句）。
const NULLABLE_PRINT_AND_INTERPOLATION: &str = r#"let i1: Integer? = 7
let i2: Integer? = null
let t1: Text? = "x"
let t2: Text? = null
let n1: Number? = 2.5
let n2: Number? = null
let b1: Boolean? = true
let b2: Boolean? = null
let none = "none"

print(i1 ?? 0)
print("{i1 ?? 0}")
print(i2 ?? 0)
print("{i2 ?? 0}")
print(t1 ?? none)
print("{t1 ?? none}")
print(t2 ?? none)
print("{t2 ?? none}")
print(n1 ?? 0.0)
print("{n1 ?? 0.0}")
print(n2 ?? 0.0)
print("{n2 ?? 0.0}")
print(b1 ?? false)
print("{b1 ?? false}")
print(b2 ?? false)
print("{b2 ?? false}")

print(i1)
print(i2)
print(t1)
print(t2)
print(n1)
print(n2)
print(b1)
print(b2)
print("{i1}|{i2}|{t1}|{t2}|{n1}|{n2}|{b1}|{b2}")
print(i1 == null)
print(i2 == null)
print(t1 == null)
print(t2 == null)
print(n2 == null)
print(b1 == null)
print(null)
"#;

/// 分支汇合处的可空落位：`if` / `switch` 的分支值必须落进**声明类型**。
///
/// 缺陷形态（task-126）：`let x: Integer? = if false then 1 else null` 的结果临时量
/// 被推成 `hi_int`，`else null` 当场落成 `0`；随后 `coerce_to_ctype` 又把这个
/// 标量包成 `{ 1, 0 }`——**`has` 恒为 1**。于是 `print(x)` 印 `0`（解释器 `null`）、
/// `x ?? 7` 印 `0`（解释器 `7`）：退出码 0、有产物，答案却错。
///
/// 这里同时钉三件事：
/// - **两条分支都要测**（`if false` 走 else、`if true` 走 then）——只测一边等于没测；
/// - **普通 `if`（两边都是 `Integer`）不许被拖进新路径**，结果必须与解释器一致；
/// - **分支里有副作用时只求值一次**（汇合处的重新求值不能变成「整条 if 重跑」）。
const IF_BRANCH_JOIN_NULLABLE: &str = r#"type Action = Attack | Defend

fn side() -> Integer {
    print("求值了")
    return 1
}
fn go(a: Action) -> Integer {
    let x: Integer? = if false then 1 else null
    print(x)
    print(x ?? 7)
    let y: Integer? = if true then 1 else null
    print(y)
    print(y ?? 7)
    let plain: Integer = if true then 10 else 20
    print(plain)
    let plain2: Integer = if false then 10 else 20
    print(plain2)
    let side_effect: Integer? = if false then side() else null
    print(side_effect ?? 7)
    let side_hit: Integer? = if true then side() else null
    print(side_hit ?? 7)
    let tag: Integer? = switch a {
        Attack => 1
        Defend => null
    }
    print(tag)
    print(tag ?? 7)
    return 0
}
go(Attack)
go(Defend)
"#;

#[test]
fn if_branch_join_lands_in_the_declared_nullable_type() {
    let expected = henosis::eval::run(IF_BRANCH_JOIN_NULLABLE).expect("解释器执行失败");
    assert_eq!(
        expected,
        // go(Attack)：`if false` 走 null 支 → `null` / `7`；`if true` 走 1 → `1` / `1`；
        // 普通 if → `10` / `20`；`side_effect ?? 7` **不调用** side → `7`；
        // `side_hit` 调用一次 → `求值了` / `1`；`switch` 命中 Attack → `1` / `1`。
        // go(Defend)：`switch` 命中 Defend（null 支）→ `null` / `7`。
        "null\n7\n1\n1\n10\n20\n7\n求值了\n1\n1\n1\nnull\n7\n\
         1\n1\n10\n20\n7\n求值了\n1\nnull\n7\n",
        "分支汇合的可空基准变了：{expected:?}"
    );
    run_three_way("if-branch-join-nullable", IF_BRANCH_JOIN_NULLABLE);
}

#[test]
fn nullable_print_and_interpolation_run_three_way() {
    let expected = henosis::eval::run(NULLABLE_PRINT_AND_INTERPOLATION).expect("解释器执行失败");
    assert_eq!(
        expected,
        "7\n7\n0\n0\nx\nx\nnone\nnone\n2.5\n2.5\n0.0\n0.0\ntrue\ntrue\nfalse\nfalse\n\
         7\nnull\nx\nnull\n2.5\nnull\ntrue\nnull\n\
         7|null|x|null|2.5|null|true|null\n\
         false\ntrue\nfalse\ntrue\ntrue\nfalse\nnull\n",
        "可空标量的打印基准变了：{expected:?}"
    );
    run_three_way("nullable-print-interp", NULLABLE_PRINT_AND_INTERPOLATION);
}

/// 没有可空注解的 `null`：两个后端都必须**明确拒绝**。
///
/// 解释器能跑（`null` 在它那里是无类型的值），但两个原生后端都需要一个载荷类型
/// 才能把 `null` 落成 `{ 0, 0 }`。这里钉「明确拒绝」而不是「随便挑个类型」——
/// 退回零值正是本缺陷的原始形态。
#[test]
fn null_without_a_nullable_annotation_is_rejected_by_both_backends() {
    let src = "let a = null\nprint(a)\n";
    let expected = henosis::eval::run(src).expect("解释器执行失败");
    assert_eq!(expected, "null\n", "语义基准变了：{expected:?}");
    for flavor in ["c", "llvm"] {
        let out_dir = common::ScratchDir::new("native-parity-null");
        let src_path = out_dir.join(format!("null-{flavor}.henosis"));
        fs::write(&src_path, src).unwrap();
        let exe = out_dir.join(format!("null-{flavor}{}", std::env::consts::EXE_SUFFIX));
        let mut command = Command::new(env!("CARGO_BIN_EXE_henosis"));
        command.arg("build").arg(&src_path).arg(format!("--out={}", exe.display()));
        if flavor == "llvm" {
            command.arg(format!(
                "--emit-llvm={}",
                out_dir.join("null.ll").display()
            ));
        }
        let build = command.output().unwrap();
        assert!(
            !build.status.success(),
            "{flavor}: 没有可空注解的 null 本应被拒绝，却构建成功（静默落零值）"
        );
        let stderr = String::from_utf8_lossy(&build.stderr);
        assert!(
            stderr.contains("可空") || stderr.contains("null"),
            "{flavor}: 拒绝理由没说到点上：{stderr}"
        );
    }
}

/// `xs[i] = null`：**必须明确报错**，不许静默落成 `0`。
///
/// 缺陷原貌（2026-12-01）：`Stmt::Assign { target: Place::Index(..), op: None }`
/// 直接 `emit_value(value)`，没有走补漏后的唯一入口 `coerce_to_ctype`。于是
///
/// ```henosis
/// var xs: List<Integer> = [1, 2, 3]
/// xs[0] = null
/// print(xs)
/// ```
///
/// 解释器印 `[null, 2, 3]`、C 后端印 `[0, 2, 3]` —— **退出码 0、有产物**，
/// 是静默错值（`null` 落成 `0`），正是 `9d4aaf7` 修过的那类病在列表下标上的残留。
///
/// 这里钉两件事，且**区分文案**：
///
/// | 场景 | 要求 |
/// |---|---|
/// | `List<Integer>`（非可空）赋 `null` | 报错，文案说「类型不符」 |
/// | `List<Integer?>` 赋 `null` | 报错，文案说「容器套可空」还没支持 |
///
/// 两者都必须是**生成期拒绝**（退出码 1、无产物），不是运行时错误——
/// 那是类型错误，不是某一个分支才走到的事。
#[test]
fn index_assignment_of_null_is_rejected_loudly() {
    let cases: Vec<(&str, &str, &str)> = vec![
        (
            "list-element-null-nonnull",
            "var xs: List<Integer> = [1, 2, 3]
xs[0] = null
print(xs)
",
            "类型不符",
        ),
        (
            "list-element-null-nullable",
            "var xs: List<Integer?> = [1, 2, 3]
xs[0] = null
print(xs)
",
            "容器套可空",
        ),
        (
            "text-list-element-null",
            "var xs: List<Text> = [\"a\", \"b\"]
xs[0] = null
print(xs)
",
            "类型不符",
        ),
    ];
    for (name, src, expected) in cases {
        // 解释器能跑（缺口在后端），所以这不是「输入非法」，是能力缺口。
        let out = henosis::eval::run(src)
            .unwrap_or_else(|e| panic!("{name}: 解释器也失败了 {}（用例选错了）：{}", e.line, e.message));
        assert!(
            out.contains("null"),
            "{name}: 解释器本应印出 null，实际是 {out:?}——用例前提变了"
        );
        let mir = henosis::lower::lower_source(src).expect("下降应当成功");
        match henosis::ir_to_c::compile(&mir) {
            Ok(c) => panic!(
                "{name}: C 后端把 `xs[i] = null` 静默落成了值（退出码 0、有产物）。\
                 这就是本次要消灭的静默错值：\n{c}"
            ),
            Err(error) => {
                assert!(
                    error.contains(expected),
                    "{name}: 拒绝文案没说清是哪一种（期望含 {expected:?}）：{error}"
                );
                // 反向：不许退化成「落成 0」这种看似成功的产物。
                assert!(
                    !error.contains("尚未支持该列表元素"),
                    "{name}: 报的仍是**字面量列表**那条旧文案，说明没走到下标赋值分支：{error}"
                );
            }
        }
    }
}

/// 同一处的**正向**：下标赋非 `null` 的值仍然三路一致（修缺陷不能把正常路径一起挡掉）。
///
/// `coerce_to_ctype` 对「目标非可空、值也不是 null」是原样穿过，所以这条应当毫无变化。
#[test]
fn index_assignment_of_non_null_still_works() {
    let cases: Vec<(&str, &str)> = vec![
        (
            "int-list-index-assign",
            "var xs: List<Integer> = [1, 2, 3]
xs[0] = 5
print(xs)
",
        ),
        (
            "text-list-index-assign",
            "var xs: List<Text> = [\"a\", \"b\"]
xs[1] = \"z\"
print(xs)
",
        ),
        (
            "index-compound-assign",
            "var xs: List<Integer> = [1, 2, 3]
xs[0] += 10
print(xs)
",
        ),
    ];
    for (name, src) in cases {
        run_three_way(name, src);
    }
}

/// 可空**值的来源**（`Map.get`）不许被发射形态骗成裸载荷（task-116）。
///
/// 缺陷原貌（2026-12-01）：`Map.get` 的 C 表达式是**裸载荷**——`map_method_code` 的
/// `get` 分支把 `hi_map_try_get_ptr` 的命中标志丢掉，只留下 `unbox_value` 拆出来的
/// `hi_val_int_of(&slot)`。而它在语言层是 `V?`。`coerce_to_ctype` 的「同型原样」
/// 判据只比 C 类型串，于是：
///
/// ```henosis
/// let m: Map<Text, Integer> = { "a": 1 }
/// var a = m.get(key: "zzz")   // 无标注 → 声明成 `hi_int a`
/// print(a)                    // 解释器 null / C 0
/// print(a ?? 9)               // 解释器 9    / C 0（右值被整个丢掉）
/// ```
///
/// 修法是让「源类型」判据同时看**发射形态 + 可空性**（`value_optional_ctype`），
/// 无标注槽于是落成 `hi_opt_int`，`has` 取 `hi_map_try_get_ptr` 的命中标志。
#[test]
fn map_get_source_keeps_its_nullability_three_way() {
    const SRC: &str = r#"let m: Map<Text, Integer> = { "a": 1 }
var a = m.get(key: "zzz")
print(a)
print(a ?? 9)
var hit = m.get(key: "a")
print(hit)
print(hit ?? 9)
let c: Integer? = m.get(key: "zzz")
print(c)
print(c ?? 7)
print(m.get(key: "a"))
print(m.get(key: "zzz"))
print(m.get(key: "zzz") ?? 42)
let tm: Map<Text, Text> = { "k": "v" }
var s = tm.get(key: "nope")
print(s)
print(s ?? "none")
print(tm.get(key: "k"))
var b = m.get(key: "a")
print(b)
"#;
    // 语义基准（解释器）：缺失一律 `null`，命中印载荷。
    let expected = "null\n9\n1\n1\nnull\n7\n1\nnull\n42\nnull\nnone\nv\n1\n";
    assert_eq!(
        henosis::eval::run(SRC).expect("解释器执行失败"),
        expected,
        "语义基准变了：先解释器为什么不是这个输出"
    );
    run_three_way("map-get-nullable-source", SRC);
    // 判据落到产物上：无标注槽必须是可选聚合，而不是裸整数。
    let mir = henosis::lower::lower_source(SRC).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect("C 后端应当支持可空来源落进无标注槽");
    assert!(
        c.contains("hi_opt_int a ="),
        "无标注槽没有落成可选聚合（可空信息又在声明处丢了）：\n{c}"
    );
}

/// **Map 作为形参**：V 只在 `Function::params` / `ClassMethod::param_slots` 上，
/// 而它不是任何 `Stmt::Decl`。
///
/// 缺陷原貌（2026-12-01）：`ir_to_c::map_values` 是一张**发射期**表，三个入口
/// （`record_map_value` 查 `Mir::slot_types`、`note_map_value_from_init` 查右值、
/// 以及 `map_value_of` 的字面量 / `Map.from` / `mapValues` 分支）全都只挂在声明点上。
/// `lower::fill_slot_types` 又只扫 `Stmt::Decl` 与 `GlobalVar.ty`，形参的
/// `Ty::Map(K, V)` 一次都进不去——于是形参接收者查不到 V：
///
/// ```text
/// fn pick(m: Map<Text, Integer>) -> Integer? => m.get(key: "zzz")
/// // ir_to_c 无法确定 Map 的值类型（.get 需要 Map<Text, V> 的 V）：请给变量写上标注
/// ```
///
/// 文案本身也是缺陷的一半：**用户已经写了** `Map<Text, Integer>`，只是写在形参上。
/// 「请给变量写上标注」把后端缺口说成用户的错，比单纯不支持更糟。
///
/// 注意 `fn pick(...) -> Integer?` 这条在 LLVM 侧仍被 `%hi_opt_int -> i64` 挡住
/// （可空**返回**的另一条缺口，与 Map 无关：`fn f() -> Integer? { let v: Integer = 1; v }`
/// 同样失败）。所以本用例的返回类型一律写成非可空的 `?? 兜底` 形态，
/// 让三路都落在**这一刀修的那条**上。
const MAP_PARAM: &str = r#"fn hit(m: Map<Text, Integer>) -> Integer => m.get(key: "a") ?? 0
fn miss(m: Map<Text, Integer>) -> Integer => m.get(key: "zzz") ?? -1
fn has(m: Map<Text, Integer>) -> Boolean => m.has(key: "a")
fn show(m: Map<Text, Integer>) -> None {
    print(m)
}
fn vals(m: Map<Text, Integer>) -> None {
    for v in m.values() { print(v) }
}
fn keys(m: Map<Text, Integer>) -> None {
    for e in m.entries() { print(e.key) }
}
fn texts(m: Map<Text, Text>) -> Text => m.get(key: "k") ?? "none"
fn nums(m: Map<Text, Number>) -> Number => m.get(key: "a") ?? 0.0
fn bools(m: Map<Text, Boolean>) -> Boolean => m.get(key: "a") ?? false

class C {
    base: Integer
    fn chit(m: Map<Text, Integer>) -> Integer => m.get(key: "a") ?? 0
    fn cshow(m: Map<Text, Integer>) -> None {
        print(m)
    }
}

record R {
    tag: Text
}

extend R {
    fn rhit(m: Map<Text, Integer>) -> Integer => m.get(key: "a") ?? 0
}

let m: Map<Text, Integer> = {"a": 1, "b": 2}
print(hit(m))
print(miss(m))
print(has(m))
show(m)
vals(m)
keys(m)
let t: Map<Text, Text> = {"k": "v"}
print(texts(t))
let n: Map<Text, Number> = {"a": 1.5}
print(nums(n))
let b: Map<Text, Boolean> = {"a": true}
print(bools(b))
let c = C(base: 9)
print(c.chit(m))
c.cshow(m)
let r = R(tag: "t")
print(r.rhit(m))
"#;

#[test]
fn map_parameter_receivers_find_their_value_type_three_way() {
    let expected = henosis::eval::run(MAP_PARAM).expect("解释器执行失败");
    assert_eq!(
        expected, "1\n-1\ntrue\n{a: 1, b: 2}\n1\n2\na\nb\nv\n1.5\ntrue\n1\n{a: 1, b: 2}\n1\n",
        "语义基准变了：{expected:?}"
    );
    run_three_way("map-param", MAP_PARAM);
}

/// 形参的 V 必须落到**共享判决**上，而不是另一套兜底：`Map<Text, Json>` 在 C 侧
/// 是 `hi_json *`，落成 `hi_int` 就是静默错值。
#[test]
fn map_parameter_value_type_follows_the_shared_verdict() {
    let src = r#"fn find(m: Map<Text, Json>) -> None {
    print(m.has(key: "a"))
}
let m: Map<Text, Json> = {}
find(m)
"#;
    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect("C 后端应当支持 Json 值的 Map 形参");
    // 形参本身是 `hi_map`；V 的表示只有在 `values()` / `.get` 的结果类型上才看得见，
    // 所以判据落在「没有落到兜底的 hi_int」——即编译通过且形参声明是 hi_map。
    assert!(
        c.contains("hi_map m"),
        "Map 形参没有落成 hi_map：\n{c}"
    );
}

/// 负向：**真的**没有来源时，文案必须说清是哪个接收者、哪种位置。
///
/// 旧文案「请给变量写上 `Map<Text, V>` 标注」对三种位置说同一句话，而槽接收者里
/// 「形参已经写了」是最常见的那种——它会让用户去改一处本来就对的地方。
#[test]
fn undetermined_map_value_names_the_receiver_and_the_position() {
    // 空字面量：V 无从推断（没有值可以给出类型）。
    let src = "let m = {}\nprint(m.get(key: \"a\"))\n";
    let mir = henosis::lower::lower_source(src).expect("下降应当成功");
    let error = henosis::ir_to_c::compile(&mir)
        .expect_err("C 后端本应拒绝：空字面量的 V 无从推断");
    assert!(
        error.contains("`m`"),
        "报错没有点出接收者的名字（用户不知道是哪一个 Map）：{error}"
    );
    assert!(
        error.contains("空映射字面量") || error.contains("没有登记值类型 V"),
        "报错没有说清 V 是在哪种位置丢的：{error}"
    );
    assert!(
        !error.contains("请给变量写上 Map<Text, V> 标注。"),
        "旧文案还在：它把「后端没登记」说成「用户没写」：{error}"
    );
}

/// 反向：可空来源落进**非可空目标**必须明确报错。
///
/// 依据 `docs/decisions/0024-type-system.md`「可空值不能当非空用」与
/// `docs/tour.md`「可空值只有三条路：`??` / `?.` / 判空后的收敛」——没有隐式解包。
/// 修前这三种都是**静默**：`b = m.get(key: "zzz")` 解释器 `null`、C 印 `0`，退出码 0。
#[test]
fn nullable_source_into_non_nullable_target_is_rejected_loudly() {
    let cases: Vec<(&str, &str, &str)> = vec![
        (
            "assign-from-map-get",
            r#"let m: Map<Text, Integer> = { "a": 1 }
var b = 0
b = m.get(key: "zzz")
print(b)
"#,
            "可空值不能当非空用",
        ),
        (
            "index-from-map-get-nonnull",
            r#"let m: Map<Text, Integer> = { "a": 1 }
var xs: List<Integer> = [1, 2, 3]
xs[0] = m.get(key: "zzz")
print(xs)
"#,
            "类型不符",
        ),
        (
            "index-from-map-get-nullable",
            r#"let m: Map<Text, Integer> = { "a": 1 }
var xs: List<Integer?> = [1, 2, 3]
xs[0] = m.get(key: "zzz")
print(xs)
"#,
            "容器套可空",
        ),
    ];
    for (name, src, expected) in cases {
        // 解释器能跑（缺口在后端），所以这不是「输入非法」，是类型 / 能力缺口。
        henosis::eval::run(src)
            .unwrap_or_else(|e| panic!("{name}: 解释器也失败了 {}（用例选错了）：{}", e.line, e.message));
        let mir = henosis::lower::lower_source(src).expect("下降应当成功");
        match henosis::ir_to_c::compile(&mir) {
            Ok(c) => panic!(
                "{name}: C 后端把可空来源静默落成了裸载荷（退出码 0、有产物）：\n{c}"
            ),
            Err(error) => assert!(
                error.contains(expected),
                "{name}: 拒绝文案不对（期望含 {expected:?}）：{error}"
            ),
        }
    }
}


/// 类继承（`class Dog extends Animal`）：**继承来的方法**必须三路一致。
///
/// 缺陷原貌（2026-11-30）：两个原生后端都在方法决议处明确拒绝——
/// `ir_to_c 尚未支持 hi_cls_Dog 上的方法 describe`，退出码 1、无产物。
///
/// 修法是**沿 `extends` 链为子类重发一份父类方法**，与接口默认实现
/// （`implements`，那一遍早就工作了）**同一套判据**：类方法的 self 恒为
/// 「声明方法的类」的布局，子类实例直接传给父类签名在 C / LLVM 里都是类型不符。
///
/// 这里钉三件事：子类调继承方法、子类覆盖父类方法、三层链（最近祖先优先）。
const INHERITED_METHOD: &str = r#"class Animal(let name: Text) {
    fn speak() -> Text => "..."
    fn describe() -> Text => "I am " + name
}

class Dog(let name: Text) extends Animal(name: name) {
    fn speak() -> Text => "Woof"
}

print(Dog(name: "Rex").speak())
print(Dog(name: "Rex").describe())
"#;

#[test]
fn inherited_method_runs_three_way() {
    let expected = henosis::eval::run(INHERITED_METHOD).expect("解释器执行失败");
    assert_eq!(
        expected, "Woof\nI am Rex\n",
        "继承方法的语义基准变了：{expected:?}"
    );
    run_three_way("inherited-method", INHERITED_METHOD);
}

/// 三层链 `C extends B extends A`：最远祖先的方法也要到得了，
/// 且中间层的方法是**最近祖先优先**（`B` 覆盖了 `A` 的 `hi`）。
const INHERITED_METHOD_THREE_LEVELS: &str = r#"class A(let name: Text) {
    fn hi() -> Text => "A:" + name
}

class B(let name: Text) extends A(name: name) {
    fn hi() -> Text => "B:" + name
    fn mid() -> Text => "mid"
}

class C(let name: Text) extends B(name: name) {
    fn low() -> Text => "low"
}

let c = C(name: "x")
print(c.hi())
print(c.mid())
print(c.low())
"#;

#[test]
fn inherited_method_through_three_levels_runs_three_way() {
    let expected = henosis::eval::run(INHERITED_METHOD_THREE_LEVELS).expect("解释器执行失败");
    assert_eq!(
        expected, "B:x\nmid\nlow\n",
        "三层继承的语义基准变了：{expected:?}"
    );
    run_three_way("inherited-three-levels", INHERITED_METHOD_THREE_LEVELS);
}

/// 第二步：**父类字段进子类布局**（字段平铺）。
///
/// 第一步只让「继承来的方法」有得调，但那时的方法体一读父类字段就露馅：
/// `class Dog extends Animal` 的 `hi_cls_Dog` 里没有 `name`，C 报
/// `no member named name in hi_cls_Dog`、LLVM 报 `类型 Dog 没有字段 name`。
///
/// 布局选的是**字段平铺**而不是「结构体首成员是父类」：
/// - 方法签名恒为 `hi_cls_<声明类>_<method>(hi_cls_<声明类> self, ...)`，
///   而继承方法已按子类重发一份——平铺时 `self.name` 一个字都不用改写；
///   首成员形态则要让每个父级字段访问多绕一层 `self.base.name`；
/// - 平铺与 LLVM 的 `%hi_cls_Dog = type { <父类字段>, <自己字段> }` 同构，
///   两个后端的字段序号天然一致。
///
/// 顺序是「祖先在前、后代在后」，与 `lower` 预扫描的 `construct_fields`
/// **同一份来源**，所以构造实参按位置落位在两层都成立。
const INHERITED_FIELDS: &str = r#"class Animal(let name: Text, let age: Integer) {
    fn describe() -> Text => name
    fn years() -> Integer => age
}

class Dog extends Animal {
    fn speak() -> Text => "Woof"
}

let d = Dog(name: "Rex", age: 3)
print(d.describe())
print(d.years())
print(d.speak())
"#;

#[test]
fn inherited_fields_are_readable_by_inherited_methods() {
    let expected = henosis::eval::run(INHERITED_FIELDS).expect("解释器执行失败");
    assert_eq!(
        expected, "Rex\n3\nWoof\n",
        "父类字段的语义基准变了：{expected:?}"
    );
    run_three_way("inherited-fields", INHERITED_FIELDS);
}

/// 三层链上的字段继承：`C` 读到最远祖先 `A` 的字段，中间层是纯转发。
const INHERITED_FIELDS_THREE_LEVELS: &str = r#"class A(let name: Text) {
    fn hi() -> Text => "A:" + name
}

class B extends A {
    fn mid() -> Text => "B"
}

class C extends B {
    fn low() -> Text => "C"
}

let c = C(name: "x")
print(c.hi())
print(c.mid())
print(c.low())
"#;

#[test]
fn inherited_fields_through_three_levels() {
    let expected =
        henosis::eval::run(INHERITED_FIELDS_THREE_LEVELS).expect("解释器执行失败");
    assert_eq!(
        expected, "A:x\nB\nC\n",
        "三层继承字段的语义基准变了：{expected:?}"
    );
    run_three_way("inherited-fields-three-levels", INHERITED_FIELDS_THREE_LEVELS);
}

/// 子类**自己**新增字段与父类字段共存：平铺后两截都在，且序号不重叠。
///
/// 这条钉的是「合并不能把子类自己的字段挤掉」——合并只去重同名，不重排。
const INHERITED_PLUS_OWN_FIELDS: &str = r#"class Animal(let name: Text) {
    fn describe() -> Text => name
}

class Dog(let breed: Text) extends Animal {
    fn own() -> Text => breed
}

let d = Dog(name: "Rex", breed: "lab")
print(d.describe())
print(d.own())
"#;

#[test]
fn inherited_plus_own_fields() {
    let expected = henosis::eval::run(INHERITED_PLUS_OWN_FIELDS).expect("解释器执行失败");
    assert_eq!(
        expected, "Rex\nlab\n",
        "父类 + 子类字段的语义基准变了：{expected:?}"
    );
    run_three_way("inherited-plus-own-fields", INHERITED_PLUS_OWN_FIELDS);
}

/// 继承环（`class A extends B` / `class B extends A`）：链推导必须停下来。
///
/// 判据不能是「报错」——解释器同样靠 `seen` 截断，三路都是「截断后照常出结果」。
/// 这里钉的是**不挂起**：没有环保护时这条测试会一直跑到超时。
const INHERITED_CYCLE: &str = r#"class A extends B {
    fn ha() -> Text => "A"
}

class B extends A {
    fn hb() -> Text => "B"
}

print(A().ha())
"#;

#[test]
fn inherited_cycle_terminates_three_way() {
    let expected = henosis::eval::run(INHERITED_CYCLE).expect("解释器执行失败");
    assert_eq!(expected, "A\n", "继承环的语义基准变了：{expected:?}");
    run_three_way("inherited-cycle", INHERITED_CYCLE);
}

/// 接口默认方法**随继承传递**（s7，2026-11-30 的真三路不一致）。
///
/// 缺陷原貌：
///
/// ```henosis
/// interface I { fn twice() -> Text => "t-default" }
/// class Base implements I { }
/// class S extends Base { }
/// print(S().twice())
/// ```
///
/// 解释器印 `t-default`，两个原生后端同声报
/// 「尚未支持 `hi_cls_S` 上的方法 `twice`」——退出码 1、无产物。
///
/// 根因是**两遍各只看半边来源**：接口默认方法那一遍只遍历目标类自己的
/// `layout.interfaces`（直接 `implements` 的），继承重发那一遍只读祖先的
/// `layout.methods`。`Base` 于是有 `hi_cls_Base_twice`，`S` 一份也没有。
///
/// 修法：两遍合成 `Mir::method_sources` 的**一份**推导（顺序 = 解释器
/// `find_method`：链上逐层类方法 → 链上逐层 `implements` 的默认实现），
/// 两个后端读同一个函数。
const INHERITED_INTERFACE_DEFAULT: &str = r#"interface I {
    fn twice() -> Text => "t-default"
}

class Base implements I { }
class S extends Base { }

print(S().twice())
print(Base().twice())
"#;

#[test]
fn interface_default_method_is_inherited_three_way() {
    let expected = henosis::eval::run(INHERITED_INTERFACE_DEFAULT).expect("解释器执行失败");
    assert_eq!(
        expected, "t-default\nt-default\n",
        "接口默认方法随继承传递的语义基准变了：{expected:?}"
    );
    run_three_way("inherited-interface-default", INHERITED_INTERFACE_DEFAULT);
}

/// 多层链：默认方法从最远祖先 `implements` 的接口一路传下来
/// （`C extends B extends A`，`A implements I`）。
const INHERITED_INTERFACE_DEFAULT_THREE_LEVELS: &str = r#"interface I {
    fn twice() -> Text => "t-default"
}

class A implements I { }
class B extends A { }
class C extends B { }

print(C().twice())
print(B().twice())
print(A().twice())
"#;

#[test]
fn interface_default_method_through_three_levels_three_way() {
    let expected =
        henosis::eval::run(INHERITED_INTERFACE_DEFAULT_THREE_LEVELS).expect("解释器执行失败");
    assert_eq!(
        expected, "t-default\nt-default\nt-default\n",
        "多层链上的接口默认方法语义变了：{expected:?}"
    );
    // 三路（解释器 / C / LLVM）逐字节一致，含「更近的类自己没覆盖」这一条。
    run_three_way(
        "inherited-interface-default-three-levels",
        INHERITED_INTERFACE_DEFAULT_THREE_LEVELS,
    );
}

/// 子类自己覆盖：调自己的那一份，父类仍是默认实现。
const INHERITED_INTERFACE_DEFAULT_OVERRIDDEN: &str = r#"interface I {
    fn twice() -> Text => "t-default"
}

class Base implements I { }
class S extends Base {
    fn twice() -> Text => "own"
}

print(S().twice())
print(Base().twice())
"#;

#[test]
fn inherited_interface_default_is_overridden_by_subclass_three_way() {
    let expected =
        henosis::eval::run(INHERITED_INTERFACE_DEFAULT_OVERRIDDEN).expect("解释器执行失败");
    assert_eq!(
        expected, "own\nt-default\n",
        "子类覆盖接口默认方法的语义基准变了：{expected:?}"
    );
    run_three_way(
        "inherited-interface-default-overridden",
        INHERITED_INTERFACE_DEFAULT_OVERRIDDEN,
    );
}

/// 优先级：**父类自己的类方法**胜过子类新 `implements` 的接口默认方法。
///
/// 这条钉的是两遍合并后的**顺序**——要是先取接口默认方法、再取链上类方法，
/// 这里就会印 `iface`，而解释器（`find_method`：先链上类方法、后接口）
/// 印 `base`。判据抽到 `Mir::method_sources` 后仍然按这个顺序，
/// 两个后端才不会各自挑到不同的那一份。
const PARENT_CLASS_METHOD_BEATS_CHILD_INTERFACE_DEFAULT: &str = r#"interface I {
    fn twice() -> Text => "iface"
}

class Base {
    fn twice() -> Text => "base"
}

class S extends Base implements I { }

print(S().twice())
"#;

#[test]
fn parent_class_method_beats_child_interface_default_three_way() {
    let expected = henosis::eval::run(PARENT_CLASS_METHOD_BEATS_CHILD_INTERFACE_DEFAULT)
        .expect("解释器执行失败");
    assert_eq!(
        expected, "base\n",
        "父类类方法与子类接口默认方法的优先级变了：{expected:?}"
    );
    run_three_way(
        "parent-class-method-beats-child-interface-default",
        PARENT_CLASS_METHOD_BEATS_CHILD_INTERFACE_DEFAULT,
    );
}

/// 继承来的默认方法体里**裸方法名调用**照样成立（默认方法之间互调）。
///
/// 与 `bare-call-in-interface-default` 同一条语义，只是接收者换成了子类：
/// 默认方法 `greet` 里的 `name()` 必须也随继承一起到达 `S`，
/// 否则这里会变成「C / LLVM 报 `尚未支持 hi_cls_S 上的方法 name`」。
const INHERITED_INTERFACE_DEFAULT_CALLS_DEFAULT: &str = r#"interface Greeter {
    fn name() -> Text => "base"
    fn greet() -> Text => "hi " + name()
}

class Base implements Greeter { }
class S extends Base { }

print(S().greet())
"#;

#[test]
fn inherited_interface_default_body_calls_its_sibling_three_way() {
    let expected = henosis::eval::run(INHERITED_INTERFACE_DEFAULT_CALLS_DEFAULT)
        .expect("解释器执行失败");
    assert_eq!(
        expected, "hi base\n",
        "继承来的默认方法体内的裸调用语义变了：{expected:?}"
    );
    run_three_way(
        "inherited-interface-default-bare-call",
        INHERITED_INTERFACE_DEFAULT_CALLS_DEFAULT,
    );
}

/// 负向：接口默认方法**不跨无继承关系的类**传递。
///
/// `Other` 实现了 `I`，但 `S extends Base` 与那条链毫无关系——
/// 三路都必须拒绝，且不能一边拒绝一边静默给出别的值。

/// `else if` 多路分支：三路（解释器 / C / LLVM）输出必须逐字节一致。
///
/// 覆盖面：四层链**每条分支都走一遍**（归属不对时只有第一支的 10 会被打印），
/// 以及 `else if` 与「`else` 里嵌 `if`」两种写法在同一个程序里混用。
const ELSE_IF_CHAIN: &str = r#"fn pick(a: Integer, b: Integer, c: Integer, d: Integer) -> Integer {
    if a == 1 {
        10
    } else if b == 1 {
        20
    } else if c == 1 {
        30
    } else {
        40
    }
}

fn single-line(n: Integer) -> Text {
    if n < 0 { "neg" } else if n == 0 { "zero" } else if n < 10 { "small" } else { "big" }
}

fn nested(n: Integer) -> Text {
    if n < 0 {
        "neg"
    } else if n == 0 {
        "zero"
    } else {
        if n < 10 { "small" } else { "big" }
    }
}

fn main() {
    print(pick(1, 0, 0, 0))
    print(pick(0, 1, 0, 0))
    print(pick(0, 0, 1, 0))
    print(pick(0, 0, 0, 1))
    print(pick(0, 0, 0, 0))
    print(single-line(-3))
    print(single-line(0))
    print(single-line(5))
    print(single-line(50))
    print(nested(-3))
    print(nested(0))
    print(nested(5))
    print(nested(50))
}
"#;

#[test]
fn else_if_chain_runs_three_way() {
    // 解释器的期望输出先钉死：三路一致还不够，**一致地错**也是三路一致。
    let expected = "10\n20\n30\n40\n40\nneg\nzero\nsmall\nbig\nneg\nzero\nsmall\nbig\n";
    assert_eq!(
        henosis::eval::run(ELSE_IF_CHAIN).expect("解释器执行失败"),
        expected,
        "else if 的分支归属错了"
    );
    run_three_way("else-if-chain", ELSE_IF_CHAIN);
}

/// 字符串列表的 `for`：C 侧以前把接收者一律声明成 `hi_ilist`（实际值是 `hi_slist`），
/// LLVM 侧的 `for` 只认 `%hi_ilist`。两处都不再靠「元素恒为整数」的假设。
#[test]
fn string_list_for_runs_three_way() {
    let src = "let xs: List<String> = [\"a\", \"b\"]\n\
for x in xs { print(x) }\n\
for x in [\"c\", \"d\"] { print(x) }\n\
let parts = \"x,y\".split(\",\")\n\
for i, p in parts { print(\"{i}={p}\") }\n\
print(xs.length)\n";
    let expected = "a\nb\nc\nd\n0=x\n1=y\n2\n";
    assert_eq!(
        henosis::eval::run(src).expect("解释器执行失败"),
        expected,
        "解释器侧的字符串列表遍历输出变了"
    );
    run_three_way("string-list-for", src);
}

/// `and` / `or` 是**短路**求值（eval 的 Binary 分支），LLVM 侧必须用基本块实现，
/// 不能发 `and i1` / `or i1`——那会把右侧也求值一次。
///
/// 判据就是这条：右边在左边定局时**不能**有副作用，否则 `safeDiv(0)` 会除零。
#[test]
fn and_or_short_circuit_three_way() {
    let src = "fn safeDiv(x: Integer) -> Integer => if x != 0 and 10 / x > 1 then 1 else 0\n\
print(safeDiv(0))\n\
print(safeDiv(5))\n\
print(true and false)\n\
print(true or false)\n\
print(false or true)\n\
print(not false and not true)\n";
    // 解释器的期望先钉死：三路一致还不够，一致地错也是三路一致。
    let expected = "0\n1\nfalse\ntrue\ntrue\nfalse\n";
    assert_eq!(
        henosis::eval::run(src).expect("解释器执行失败"),
        expected,
        "短路语义错了（右边被求值？）"
    );
    run_three_way("and-or-short-circuit", src);

    // 短路最硬的判据是**副作用**：右边不该被求值（不能被「结果一致」蒙混过去）。
    let side = "fn sideEffect() -> Boolean {\n\
    print(\"被求值了\")\n\
    return true\n\
}\n\
print(false and sideEffect())\n\
print(true or sideEffect())\n\
print(true and sideEffect())\n\
print(false or sideEffect())\n";
    let expected = "false\ntrue\n被求值了\ntrue\n被求值了\ntrue\n";
    assert_eq!(
        henosis::eval::run(side).expect("解释器执行失败"),
        expected,
        "解释器侧的短路输出变了"
    );
    run_three_way("and-or-side-effect", side);
}

/// `Text.length` 不是语言的一部分：文本长度必须按单位计数
/// （`docs/stdlib/core/text.md` 只有 `count(.inGrapheme|.inByte|.inCodePoint)`）。
/// 解释器以前给 `s.chars().count()`（code point 数），那是文档之外的第四种语义。
#[test]
fn text_length_is_rejected_three_way() {
    for src in [
        "print(\"hello\".length)\n",
        "let s: String = \"héllo\"\nprint(s.length)\n",
    ] {
        let error = henosis::eval::run(src).expect_err("解释器必须拒绝文本长度");
        assert!(
            error.message.contains(".count(.inByte)"),
            "解释器的措辞变了：{}",
            error.message
        );
        let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
        let c = henosis::ir_to_c::compile(&mir).expect_err("C 后端必须拒绝文本长度");
        assert!(c.contains(".count(.inByte)"), "C 侧措辞变了：{c}");
        let ll = henosis::ir_to_llvm::compile(&mir).expect_err("LLVM 后端必须拒绝文本长度");
        assert!(ll.contains(".count(.inByte)"), "LLVM 侧措辞变了：{ll}");
    }
    // 别修坏：集合的 `.length` 仍然三路可用。
    run_three_way(
        "text-length-ok",
        "let xs: List<Integer> = [1, 2, 3]\nprint(xs.length)\nlet m = {\"a\": 1}\nprint(m.length)\nlet parts: List<String> = [\"a\"]\nprint(parts.length)\n",
    );
}

/// 列表高阶方法的**结果表示**取决于泛型参数 U（`list.md`：`map(f: (T) => U) -> List<U>`、
/// `fold(init: U, f: (U, T) => U) -> U`），而两个后端只有 U = Integer 的实现。
///
/// 缺陷原貌（2026-12-02）：U 被硬编码成「接收者表示 / `hi_int`」，于是
///
/// | 程序 | 解释器 | C / LLVM |
/// |---|---|---|
/// | `[1, 2].map(x => x * 1.5)` | `[1.5, 3.0]` | **`[1, 3]`** |
/// | `[1, 2].fold(0.0, (a, x) => a + x)` | `3.0` | **`3`** |
/// | `[1, 2].map(x => x > 1)` | `[false, true]` | **`[0, 1]`** |
///
/// 都是**退出码 0 的静默错值**——这比「明确报错」严重得多。修法是明确报错：
/// U 在 MIR 里是 `Unknown`，只能从闭包体尾值推，而「推得出」不等于「推得对」
/// （见 `ir_to_c::require_list_u_integer`），所以不放行任何非 Integer 的 U。
///
/// 两个后端必须给出**逐字相同**的理由：同一条程序撞上两种措辞，用户会以为
/// 是两个不同的限制。
#[test]
fn list_higher_order_non_integer_u_is_rejected_three_way() {
    for (src, expected_u) in [
        ("print([1, 2].map(x => x * 1.5))\n", "Number"),
        ("print([1, 2].map(x => x > 1))\n", "Boolean"),
        ("print([1, 2].map(x => \"n\"))\n", "Text"),
        ("print([1, 2].fold(0.0, (a, x) => a + x))\n", "Number"),
        // 迭代管道里的 `map` 是**另一条发码路径**（`iter().map()`），一起钉。
        ("print([1, 2].iter().map(x => x * 1.5).to(.list))\n", "Number"),
    ] {
        // 解释器是**对的**（它按运行期的值走），所以这条只钉两个原生后端。
        assert!(henosis::eval::run(src).is_ok(), "解释器不该拒绝：{src}");
        let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
        let c = henosis::ir_to_c::compile(&mir).expect_err("C 后端必须拒绝非整数的 U");
        let ll = henosis::ir_to_llvm::compile(&mir).expect_err("LLVM 后端必须拒绝非整数的 U");
        assert_eq!(
            c, ll,
            "两侧的拒绝理由必须逐字相同：\nC   = {c}\nLLVM= {ll}"
        );
        assert!(
            c.contains(expected_u),
            "报错里要点出 U 的实际类型 {expected_u}：{c}"
        );
        assert!(c.contains("只支持 U = Integer"), "报错里要给出判据：{c}");
    }
    // 别修坏：U = Integer 的那几条仍然三路正确，且 `filter` 不受影响
    // （它的判据是 `(T) => Boolean`、结果表示恒等于接收者，本来就没有 U 的问题）。
    run_three_way(
        "list-hof-integer",
        "print([1, 2].map(x => x * 2))\nprint([1, 2].fold(0, (a, x) => a + x))\nprint([1, 2].filter(x => x > 1))\nprint([1, 2].map(x => x))\n",
    );
}

/// 闭包**绑定后再传**（`let f = (x) => …` 之后 `map(f)`）：三路一致。
///
/// 缺陷原貌（2026-12-02）：`5882701` 把 `map` / `fold` 的结果类型收紧成
/// 「U 不是 Integer 就明确报错」之后，`map(x => x * 2)` 仍能过，而
/// `let f = (x: Integer) => x * 2` + `map(f)` 却进了「实参不是 lambda 字面量
/// → U 推不出来」的拒绝分支 —— 报错本身是对的，丢的是**能力**。
///
/// 根因是缺一张映射：`scan_block_for_closures` 只记「哪些槽存过闭包值」
/// （`closure_value_slots`），不记**是哪一个** lambda。无捕获模块里闭包槽
/// 根本没有 C 变量（闭包值就是函数名 `hi_lam_N`），所以回调位置拼出来的实参
/// 是那个不存在的变量名（`[1, 2].filter(g)` 曾生成
/// `hi_list_filter_fields(…, g)`，clang 报 use of undeclared identifier）；
/// LLVM 侧则在 `emit_callback` 直接报「只接受 lambda 字面量实参」。
///
/// 修法：同一次扫描里登记 `槽 → 闭包 id`（`closure_slot_ids`，别名
/// `let g = f` 跟着源槽走），回调位置与 U 推断都先还原 id，再走与字面量
/// **完全相同**的路径。这里同时钉住那条硬边界：还原**不等于放行** ——
/// 绑定后的 lambda 若 U 不是 Integer，仍然必须明确报错（见下面的负向用例）。
#[test]
fn list_higher_order_bound_lambda_three_way() {
    // 正向：绑定后的 lambda 作为实参，与内联写法同一条路径。
    run_three_way(
        "list-hof-bound-lambda",
        "let f = (x: Integer) => x * 2\n\
let g = (x) => x > 1\n\
let h = (a, x) => a + x\n\
print([1, 2].map(f))\n\
print([1, 2].filter(g))\n\
print([1, 2, 3].fold(0, h))\n\
print([1, 2].iter().map(f).to(.list))\n",
    );
    // 块体 lambda：U 只能从**块的值**推，而 `Block.tail` 对语句位置的末条
    // 表达式是 `None`（值在 `stmts.last()` 里）——两条尾巴不在同一位置。
    // 判据收敛在 `ir_to_c::block_value_tail`，两个后端共用同一份。
    run_three_way(
        "list-hof-bound-lambda-block",
        "let f = (x: Integer) -> Integer {\n    x * 2\n}\n\
print([1, 2].map(f))\n\
let g = (x: Integer) => {\n    x * 2\n}\n\
print([1, 2].map(g))\n\
print([1, 2].map((x: Integer) -> Integer { x * 2 }))\n",
    );
    // 别名（`let i = f`）也要能解析回同一个 lambda：别名把模块升级成
    // `hi_closure` 形态，回调走的是另一条包装路径（`hi_lamw_N`）——
    // 只修「无捕获模块」是不够的。
    run_three_way(
        "list-hof-bound-lambda-alias",
        "let f = (x: Integer) => x * 2\nlet i = f\nprint([1, 2].map(i))\n",
    );
    // 负向（**关键判据**）：能解析出 lambda ≠ 放行。U 的判据照旧生效。
    for (src, expected_u) in [
        ("let f = (x) => x * 1.5\nprint([1, 2].map(f))\n", "Number"),
        ("let f = (x) => x > 1\nprint([1, 2].map(f))\n", "Boolean"),
        ("let h = (a, x) => a + x\nprint([1, 2].fold(0.0, h))\n", "Number"),
        // 块体 lambda 的 U 同样要按块值判，不是「能解析就放行」。
        ("let f = (x) => {\n    x * 1.5\n}\nprint([1, 2].map(f))\n", "Number"),
        ("print([1, 2].map(x => { x * 1.5 }))\n", "Number"),
    ] {
        assert!(henosis::eval::run(src).is_ok(), "解释器不该拒绝：{src}");
        let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
        let c = henosis::ir_to_c::compile(&mir).expect_err("C 后端必须拒绝非整数的 U");
        let ll = henosis::ir_to_llvm::compile(&mir).expect_err("LLVM 后端必须拒绝非整数的 U");
        assert_eq!(c, ll, "两侧的拒绝理由必须逐字相同：\nC   = {c}\nLLVM= {ll}");
        assert!(
            c.contains(expected_u),
            "报错里要点出 U 的实际类型 {expected_u}：{c}"
        );
        assert!(c.contains("只支持 U = Integer"), "报错里要给出判据：{c}");
    }
    // 产物侧：回调位置必须是**具体的闭包符号**，不能再是那个不存在的变量名。
    let src = "let f = (x: Integer) => x * 2\nprint([1, 2].map(f))\n";
    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect("C 代码生成失败");
    assert!(
        c.contains("hi_list_map_fields(hi_t1.len, hi_t1.items, hi_lam_0)"),
        "C 没有把闭包槽还原成 hi_lam_0：\n{c}"
    );
}

/// 容器字面量**直接**取 `.length`（`[1, 2, 3].length`）：三路一致。
///
/// 缺陷原貌（2026-12-02）：解释器 `3`、LLVM `3`，C 后端**拒绝**：
/// `ir_to_c 无法判断该值的 C 类型 … Field(Field(Slot(SymbolId(0)), "length"))`。
///
/// 判据不是「字面量能不能取 length」，而是**同一条判据只写在了生成侧**：
/// `.length` 在 C 里落成 `len` 字段，这条规则原先只在 `emit_place` 里，
/// 判型侧 `field_ctype` 没有——于是凡是要**先查类型**的位置都判不出：
///
/// - `print([1, 2, 3].length)`：字面量先落临时槽，走 `Value::Sequence` 的类型分派；
/// - `print(xs.length + 1)`：二元运算要先判「是不是文本拼接」——**先绑定也一样**，
///   所以缺口与「字面量落位」无关（临时槽有机型：产物就是
///   `hi_ilist hi_t1 = …; hi_print_int(hi_t1.len);`）；
/// - `print(xs.length)` 只是**碰巧**过了：它对 `Value::Field` 的打印器选择有
///   `_ => hi_print_int` 的兜底，恰好蒙对了整数字段。
///
/// 修法是把这条判据收敛成 `ir_to_c::container_length_ctype`，判型与生成共用同一份。
#[test]
fn container_literal_length_runs_three_way() {
    let src = r#"record R { v: Integer }

fn id(n: Integer) -> Integer => n

print([1, 2, 3].length)
print(["a", "b"].length)
print({"a": 1}.length)
print([1, 2].length + 10)
print(id([1, 2, 3, 4].length))
print([1, 2, 3].length == 3)
print("n={[1, 2, 3].length}")

let xs = [1, 2, 3]
print(xs.length)
print(xs.length + 1)
print(R(v: 9).v + [7, 8].length)
"#;
    // 解释器基准先钉死：三路一致还不够，**一致地错**也是三路一致。
    let expected = "3\n2\n1\n12\n4\ntrue\nn=3\n3\n4\n11\n";
    assert_eq!(
        henosis::eval::run(src).expect("解释器执行失败"),
        expected,
        "容器 .length 的解释器基准变了"
    );
    run_three_way("container-literal-length", src);
    // 产物侧再钉一次「落位形状」：临时槽是容器，`.length` 落成 `.len`。
    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect("C 代码生成失败");
    assert!(
        c.contains("hi_print_int(hi_t1.len);"),
        "C 没有把 [1, 2, 3].length 落成临时槽的 .len：\n{c}"
    );
    assert!(
        c.contains("hi_print_int((xs.len + 1));"),
        "C 没有把 xs.length + 1 落成 .len（复合表达式里同样要判型）：\n{c}"
    );
}

/// `List.isEmpty()`：`list.md:17` 登记的 `Countable` 方法——三路一致。
///
/// 缺陷原貌（2026-12-02）：解释器 `false`，**两个原生后端都拒绝**
/// （`尚未支持 hi_ilist / %hi_ilist 上的方法 isEmpty`）。Map 一侧一直是好的
/// （`map.md:22`），所以这是**同一份 `Countable` 契约只兑现了一半**：
/// 文档定义了、Map 实现了、列表漏了。
///
/// 判据很干净：返回类型两边本来就知道是 Boolean（判型走 `docs/stdlib` 的签名，
/// `List.isEmpty -> Boolean` → C 的 `int` / LLVM 的 `i32`），所以只补发码：
/// 列表布局 `{ len, items }`，判空就是 `len == 0`，与元素类型无关。
#[test]
fn list_isempty_runs_three_way() {
    let src = r#"print([1, 2].isEmpty())
print([].isEmpty())
let xs = [1, 2]
print(xs.isEmpty())
print({"a": 1}.isEmpty())
print(["a"].isEmpty())
let ys: List<String> = []
print(ys.isEmpty())
let m = {}
print(m.isEmpty())
"#;
    // 解释器基准先钉死：三路一致还不够，**一致地错**也是三路一致。
    let expected = "false\ntrue\nfalse\nfalse\nfalse\ntrue\ntrue\n";
    assert_eq!(
        henosis::eval::run(src).expect("解释器执行失败"),
        expected,
        "List / Map 的 isEmpty 解释器基准变了"
    );
    run_three_way("list-isempty", src);
}

/// `Text.isEmpty` **不是语言的一部分**：`text.md` 没有登记 `isEmpty`
/// （`isEmpty` 只挂在 `list.md:17` / `map.md:22` 的 `Countable` 上）。
///
/// 与 `String.length`（4bb5436）同一类修法：后端原来报「尚未支持 `const char*` 上的
/// 方法 isEmpty」——那是「后端没做」，而实话是「**语言没定义**」。四路报同一句话。
/// 两种形态都要拒绝：属性形态（`t.isEmpty`）与调用形态（`"".isEmpty()`）。
#[test]
fn text_isempty_is_rejected_three_way() {
    for src in [
        "print(\"\".isEmpty())\n",
        "let t = \"abc\"\nprint(t.isEmpty)\n",
    ] {
        let error = henosis::eval::run(src).expect_err("解释器必须拒绝文本 isEmpty");
        assert!(
            error.message.contains(".count(.inByte) == 0"),
            "解释器的措辞变了：{}",
            error.message
        );
        let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
        let c = henosis::ir_to_c::compile(&mir).expect_err("C 后端必须拒绝文本 isEmpty");
        assert!(c.contains(".count(.inByte) == 0"), "C 侧措辞变了：{c}");
        let ll = henosis::ir_to_llvm::compile(&mir).expect_err("LLVM 后端必须拒绝文本 isEmpty");
        assert!(ll.contains(".count(.inByte) == 0"), "LLVM 侧措辞变了：{ll}");
    }
}

#[test]
fn interface_default_is_not_inherited_across_an_unrelated_chain() {
    let src = "interface I {\n    fn twice() -> Text => \"t-default\"\n}\n\nclass Other implements I { }\nclass Base { }\nclass S extends Base { }\n\nprint(S().twice())\n";
    let error = henosis::eval::run(src).expect_err("解释器必须拒绝无继承关系上的默认方法调用");
    assert!(
        error.message.contains("twice"),
        "解释器的措辞变了：{}",
        error.message
    );
    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect_err("C 后端必须拒绝：S 上没有 twice");
    assert!(c.contains("twice"), "C 侧措辞没提到那个方法：{c}");
    let ll = henosis::ir_to_llvm::compile(&mir).expect_err("LLVM 后端必须拒绝：S 上没有 twice");
    assert!(ll.contains("twice"), "LLVM 侧措辞没提到那个方法：{ll}");
}

/// `list.md` 的聚合终结子（第 1 批）：`product` / `contains` / `min` / `max`。
///
/// 缺陷原貌（2026-12-02）：`docs/stdlib/core/list.md` 已登记、解释器已实现，
/// **两个原生后端都报「尚未支持 hi_ilist 上的方法 xxx」**。根因是一处：列表方法的
/// 发码只有 `ir_to_c::emit_call` / `ir_to_llvm::emit_call` 里**同一个 match**，
/// 新成员只加了文档与解释器，没有补 arm。
///
/// 判型回填在 `ir_to_c::method_return`：`product -> Number` 共享表答 `None`
/// （Number 跟随元素类型），所以手写表给出 `hi_int`；`contains -> Boolean`
/// 共享表本来就答 `int`——那一个**只缺 arm**。`min` / `max` 返回 `T?`，
/// 手写表按接收者给 `hi_opt_int` / `hi_opt_str`。
///
/// 空表是对照组：`product` 的幺元是 1（不是 0），`min` / `max` 给 `null`。
#[test]
fn list_aggregate_members_run_three_way() {
    let src = r#"print([1, 2, 3].product())
print([].product())
print([1, 2, 3].contains(2))
print([1, 2, 3].contains(99))
print([].contains(1))
print([3, 1, 2].min())
print([3, 1, 2].max())
print([].min())
print([].max())
print(["b", "a", "c"].min())
print(["b", "a", "c"].max())
let no: List<String> = []
print(no.min())
print(no.max())
let xs = [4, 5, 6]
print(xs.product())
print(xs.min() ?? 0)
print(xs.max() ?? 0)
"#;
    // 解释器基准先钉死：三路一致还不够，**一致地错**也是三路一致。
    let expected = "6\n1\ntrue\nfalse\nfalse\n1\n3\nnull\nnull\na\nc\nnull\nnull\n120\n4\n6\n";
    assert_eq!(
        henosis::eval::run(src).expect("解释器执行失败"),
        expected,
        "列表聚合终结子的解释器基准变了"
    );
    run_three_way("list-aggregates", src);
}

/// `list.md` 的取值 / 切片 / 拼接 / 去重（第 2 批）：`get` / `slice` / `concat` / `distinct`。
///
/// 与第 1 批同一处根因（列表方法只有 `emit_call` 里那一个 match），但这一批**还要补判型**：
/// `get -> T?`、`slice` / `concat` / `distinct -> List<T>` 都是泛型 / 可空，共享表
/// （按 docs 原文翻 C 类型）答 `None`，必须在 `method_return` 里按接收者补上。
///
/// 判型没补的后果正是 `get` 那两条 `??`：左值判不成可空聚合，`??` 会走
/// 「非空值直接取左」，右值被整个丢掉——发码对、外围错。
///
/// 边界：`get` 越界给 `null`（不是崩溃）；`slice` 两侧钳制，反向区间给空表
/// （解释器口径：`from = min(from, to)`）；`distinct` 保首次出现顺序。
#[test]
fn list_access_members_run_three_way() {
    let src = r#"let xs = [3, 1, 2]
print(xs.get(0))
print(xs.get(99))
print([].get(0))
print(xs.slice(1, 3))
print(xs.slice(0, 99))
print(xs.slice(3, 1))
print(xs.slice(2))
print(xs.slice())
print([].slice(0, 5))
print(xs.concat([9]))
print([].concat([1]))
print([1, 1, 2, 1].distinct())
print([].distinct())
print(xs.get(99) ?? 0)
print(xs.get(0) ?? 0)
let s: List<String> = ["b", "a", "b"]
print(s.get(1))
print(s.get(9))
print(s.slice(0, 2))
print(s.concat(["z"]))
print(s.distinct())
"#;
    // 解释器基准先钉死：三路一致还不够，**一致地错**也是三路一致。
    let expected = "3\nnull\nnull\n[1, 2]\n[3, 1, 2]\n[]\n[2]\n[3, 1, 2]\n[]\n[3, 1, 2, 9]\n[1]\n[1, 2]\n[]\n0\n3\na\nnull\n[b, a]\n[b, a, b, z]\n[b, a]\n";
    assert_eq!(
        henosis::eval::run(src).expect("解释器执行失败"),
        expected,
        "列表取值 / 变换成员的解释器基准变了"
    );
    run_three_way("list-access", src);
}

/// `list.md` 的 `mean`（第 3 批）：`xs.mean() -> Number?`。
///
/// 唯一一个**可空浮点**返回值：空表给 `null`、非空给浮点平均（整数列表也给 `5.0`）。
/// 落位是 `hi_opt_float` / `%hi_opt_float`——`9d4aaf7` 加的那套打印器，
/// 不是把平均值塞回 `hi_float` 再自己判空（那样空表会印成 `0.0`）。
///
/// LLVM 侧仍走 `_ptr` 出参：可空聚合按值跨语言返回在 Windows x64 上不可靠（0019）。
/// 判型补在 `method_return`（`Number?` 共享表答 `None`），否则 `mean() ?? …` 判不出左值。
#[test]
fn list_mean_runs_three_way() {
    let src = r#"print([1, 2, 3].mean())
print([1, 2, 3, 4].mean())
print([1, 2].mean())
print([].mean())
print([5].mean())
let xs = [1, 2, 3]
print(xs.mean() ?? 0.0)
print(xs.mean() ?? 0)
let empty: List<Integer> = []
print(empty.mean())
print(empty.mean() ?? 0.0)
"#;
    // 解释器基准先钉死：三路一致还不够，**一致地错**也是三路一致。
    let expected = "2.0\n2.5\n1.5\nnull\n5.0\n2.0\n2.0\nnull\n0.0\n";
    assert_eq!(
        henosis::eval::run(src).expect("解释器执行失败"),
        expected,
        "mean 的解释器基准变了"
    );
    run_three_way("list-mean", src);
}
/// `product` / `mean` 只接数值列表：字符串列表在解释器是**运行期**拒绝
/// （"product 需要整数列表" / "mean 需要数值列表"），两个后端在编译期就拒绝，
/// 措辞照抄解释器——四路同一个结论，不是「后端没做」。
#[test]
fn list_numeric_terminals_reject_text_lists_four_way() {
    for (src, expected) in [
        ("print([\"a\"].product())\n", "product 需要整数列表"),
        ("print([\"a\"].mean())\n", "mean 需要数值列表"),
    ] {
        let error = henosis::eval::run(src).expect_err("解释器必须拒绝文本列表的数值终结子");
        assert!(
            error.message.contains(expected),
            "解释器的措辞变了：{}",
            error.message
        );
        let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
        let c = henosis::ir_to_c::compile(&mir).expect_err("C 后端必须拒绝");
        assert!(c.contains(expected), "C 侧措辞变了：{c}");
        let ll = henosis::ir_to_llvm::compile(&mir).expect_err("LLVM 后端必须拒绝");
        assert!(ll.contains(expected), "LLVM 侧措辞变了：{ll}");
    }
}



/// `hi_vlist`（`List<Number>` / `List<Boolean>`）的成员：三路逐字节一致。
///
/// 缺陷原貌（2026-12-02）：整个接收者**没有任何 arm**——`[1.5, 2.5].mean()` /
/// `sum()` / `sorted()` 在 C 与 LLVM 两侧都报「尚未支持 hi_vlist 上的方法」。
///
/// 判据是「元素语义」而不是「遍历形状」：
///
/// - 搬运型（clone / slice / concat / distinct / sorted）只依赖元素宽度与
///   相等器 / 比较器，运行时抽出 `hi_slots_*` 共用骨架（ilist / slist / vlist
///   三种表示真共用）；
/// - 归约型（sum / product / mean / min / max / get / contains / join）的元素
///   取值语义不同（裸 hi_int / const char* / 带 kind 的 hi_val），各自实现。
///
/// Number 是 Integer / Float 的联合：`xs.sum()` 对整数列表必须给 3（不是 3.0），
/// 结果因此用带标签的 `hi_val` / `hi_opt_val` 承载，打印按 kind 精确印；
/// 连算术也在值槽上做（`xs.sum() + 1` = 4，不是 4.0）。
#[test]
fn vlist_members_run_three_way() {
    let src = r#"print([1.5, 2.5].mean())
print([1.5, 2.5].sum())
print([1.5, 2.5].sorted())
print([2.5, 1.5].sorted())
print([].mean())
print([1.5].sum())
let xs: List<Number> = [1, 2]
print(xs.sum())
print(xs.mean())
print(xs.get(0))
print(xs.get(9))
print(xs.min())
print(xs.max())
print(xs.contains(2))
print(xs.contains(2.0))
print(xs.distinct())
print(xs.slice(1))
print(xs.concat([3.5]))
print(xs.join(","))
print(xs.isEmpty())
print(xs.length)
print(xs.clone())
print(xs.sum() + 1)
print(xs.sum() == 3)
print(xs.get(9) ?? 0)
print("sum={xs.sum()}")
print([true, false].get(0))
print([true, false].contains(true))
print([true, false].distinct())
print([true, false].slice(0, 1))
print([true, false].concat([false]))
print([true, false].isEmpty())
print([true, false].join(","))
print([true].sorted())
let bs: List<Boolean> = [true, false, true]
print(bs.get(1) ?? true)
print(bs.distinct())
"#;
    // 解释器基准先钉死：三路一致还不够，**一致地错**也是三路一致。
    let expected = "2.0\n4.0\n[1.5, 2.5]\n[1.5, 2.5]\nnull\n1.5\n3\n1.5\n1\nnull\n1\n2\ntrue\nfalse\n[1, 2]\n[2]\n[1, 2, 3.5]\n1,2\nfalse\n2\n[1, 2]\n4\ntrue\n0\nsum=3\ntrue\ntrue\n[true, false]\n[true]\n[true, false, false]\nfalse\ntrue,false\n[true]\nfalse\n[true, false]\n";
    assert_eq!(
        henosis::eval::run(src).expect("解释器执行失败"),
        expected,
        "hi_vlist 成员的解释器基准变了"
    );
    run_three_way("vlist-members", src);
}

/// 非数值元素（Boolean / 浮点）的归约：解释器是**运行期**拒绝，文案与行号
/// 是基准。两个后端照抄同一句、同一个行号（明确报错，不是静默错值）。
///
/// 刻意**不**在编译期按 V 一刀切：`[true].sorted()` / `.min()` / `.max()`
/// 在解释器里合法（单元素不比较），编译期拒绝会多拒合法程序；而 sum / mean /
/// product 的判据是逐元素的，运行期同一句文案也覆盖 V 登记缺失的形态。
#[test]
fn vlist_non_numeric_reductions_reject_three_way() {
    for (file, src, expected) in [
        ("vlist-bool-sum", "print([true, false].sum())\n", "1: sum 需要数值列表\n"),
        ("vlist-bool-mean", "print([true, false].mean())\n", "1: mean 需要数值列表\n"),
        ("vlist-bool-product", "print([true, false].product())\n", "1: product 需要整数列表\n"),
        ("vlist-bool-sorted", "print([true, false].sorted())\n", "1: sorted 需要同类型元素\n"),
        ("vlist-bool-min", "print([true, false].min())\n", "1: min/max 需要同类型列表\n"),
        ("vlist-bool-max", "print([true, false].max())\n", "1: min/max 需要同类型列表\n"),
        ("vlist-float-product", "print([1.5].product())\n", "1: product 需要整数列表\n"),
    ] {
        assert_three_way_stderr(file, src, expected);
    }
}

/// `text.md:23-25` 的 `startsWith` / `endsWith` / `contains`：**字面**前缀 / 后缀 /
/// 子串，返回 Boolean。
///
/// 缺陷原貌（2026-12-02）：解释器已实现，两个原生后端都报「尚未支持
/// `const char*` / `i8*` 上的方法 startsWith」。这一批只补发码与运行时；
/// 判型走共享表（文档写 `Boolean` → C 的 `int`），不另写手写条目。
///
/// 真 / 假两态都钉住——只判真的错实现（`return 1`）过不了假那几条；
/// 空串按解释器的 Rust 语义恒真。
#[test]
fn text_search_members_run_three_way() {
    let src = r#"let s = "hello"
print(s.startsWith("he"))
print(s.startsWith("lo"))
print(s.startsWith(""))
print(s.startsWith("hello!"))
print(s.endsWith("lo"))
print(s.endsWith("he"))
print(s.endsWith(""))
print(s.endsWith("xhello"))
print(s.contains("ell"))
print(s.contains("xyz"))
print(s.contains(""))
print(s.contains("hello!"))
print("héllo".contains("é"))
print("héllo".startsWith("hé"))
print("héllo".endsWith("llo"))
"#;
    // 解释器基准先钉死：三路一致还不够，**一致地错**也是三路一致。
    let expected = "true
false
true
false
true
false
true
false
true
false
true
false
true
true
true
";
    assert_eq!(
        henosis::eval::run(src).expect("解释器执行失败"),
        expected,
        "文本前缀 / 后缀 / 子串成员的解释器基准变了"
    );
    run_three_way("text-search", src);
}

/// `text.md:26` 的 `indexOf(p) -> Integer?`：**grapheme 下标**，找不到是 `null`。
///
/// 落法是可空整数 `hi_opt_int` / `%hi_opt_int`（两个字段：有没有值、载荷）——
/// **不是 -1 之类的哨兵**：哨兵会把「找不到」和「真下标」混成一个值，
/// `?? ` 也就没法把右值取出来。
///
/// 判型必须手写一条（文档的 `Integer?` 在共享表里一律答 `None`），
/// 否则 `i ?? -1` 判不出左值是可选值、右值被丢掉。
#[test]
fn text_index_of_runs_three_way() {
    let src = r#"let s = "hello"
print(s.indexOf("ll"))
print(s.indexOf("l"))
print(s.indexOf("xyz"))
print(s.indexOf(""))
print(s.indexOf("hello"))
print("héllo".indexOf("llo"))
print("héllo".indexOf("é"))
print("".indexOf("a"))
print(s.indexOf("xyz") ?? -1)
print(s.indexOf("ll") ?? -1)
let i: Integer? = s.indexOf("l")
print(i)
print(i ?? 0)
"#;
    // 解释器基准先钉死：三路一致还不够，**一致地错**也是三路一致。
    let expected = "2\n2\nnull\n0\n0\n2\n1\nnull\n-1\n2\n2\n2\n";
    assert_eq!(
        henosis::eval::run(src).expect("解释器执行失败"),
        expected,
        "indexOf 的解释器基准变了"
    );
    run_three_way("text-index-of", src);
}

/// `text.md:17` 的 `slice(from, to) -> String`：**grapheme（码点）下标、左闭右开**。
///
/// 判据是解释器的 `chars[from..to]`（eval.rs:5736-5743）：两侧钳制到
/// [0, 码点数]，反向区间给空串（`from = min(from, to)`），省略 `to` 切到末尾。
///
/// **按字节切会当场露馅**：`"héllo".slice(1, 2)` 的 `é` 是 2 字节，
/// 字节切片会切出半个 UTF-8 序列（印成乱码或空串）。
#[test]
fn text_slice_runs_three_way() {
    let src = r#"let s = "hello"
print(s.slice(1, 3))
print(s.slice(0, 99))
print(s.slice(3, 1))
print(s.slice(2))
print(s.slice())
print(s.slice(-1, 2))
print(s.slice(2, 2))
print("héllo".slice(1, 2))
print("héllo".slice(0, 2))
print("héllo".slice(0, 99))
print("".slice(0, 3))
print("héllo".count(.inGrapheme))
"#;
    // 解释器基准先钉死：三路一致还不够，**一致地错**也是三路一致。
    let expected = "el\nhello\n\nllo\nhello\nhe\n\né\nhé\nhéllo\n\n5\n";
    assert_eq!(
        henosis::eval::run(src).expect("解释器执行失败"),
        expected,
        "slice 的解释器基准变了"
    );
    run_three_way("text-slice", src);
}

/// `text.md:27-28` 的 `padStart(n, fill)` / `padEnd(n, fill)`：长度按 **grapheme
/// （码点）** 计，`fill` 取首个码点重复，**缺省 fill 是空格**。
///
/// 三条容易做错的地方都在用例里钉着：
/// - 缺省 fill（`"5".padStart(10)` 是九个空格 + 5，不是补 "0" 也不是不补）；
/// - 目标长度已经够时**原样返回、不截断**（`"hello".padEnd(2, "-")` → hello）；
/// - `fill` 是**多字节**时按码点数（`"é".padEnd(3, "é")` → ééé，不是字节数）。
#[test]
fn text_pad_runs_three_way() {
    let src = r#"print("5".padStart(3, "0"))
print("5".padStart(10))
print("5".padEnd(3, "-"))
print("hello".padEnd(2, "-"))
print("hello".padEnd(10))
print("".padStart(3, "ab"))
print("x".padStart(4, ""))
print("héllo".padStart(6))
print("é".padEnd(3, "é"))
print("5".padStart(0))
"#;
    // 解释器基准先钉死：三路一致还不够，**一致地错**也是三路一致。
    let expected = "005\n         5\n5--\nhello\nhello     \naaa\n   x\n héllo\nééé\n5\n";
    assert_eq!(
        henosis::eval::run(src).expect("解释器执行失败"),
        expected,
        "padStart / padEnd 的解释器基准变了"
    );
    run_three_way("text-pad", src);
}

/// **负向实测**：文本成员缺实参时，解释器与两个后端都必须明确拒绝——
/// 不能拼出 `hi_str_starts_with(a, )` 那种「clang 说 expected expression」的产物。
///
/// 三边的措辞不完全一样（解释器是运行期「行号: 消息」，后端是编译期报错），
/// 所以只要求三者都**命中同一句根因**，不要求字节相同。
#[test]
fn text_members_reject_missing_args() {
    for (src, needle) in [
        ("print(\"hello\".startsWith())\n", "需要字符串参数"),
        ("print(\"hello\".endsWith())\n", "需要字符串参数"),
        ("print(\"hello\".contains())\n", "需要字符串参数"),
        // 解释器这条的措辞是「indexOf 需要字符串」（无「参数」二字），
        // 后端跟它对齐到同一句根因即可。
        ("print(\"hello\".indexOf())\n", "需要字符串"),
    ] {
        let error = henosis::eval::run(src).expect_err("解释器必须拒绝缺实参的文本成员");
        assert!(
            error.message.contains(needle),
            "解释器的措辞变了：{}",
            error.message
        );
        let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
        let c = henosis::ir_to_c::compile(&mir).expect_err("C 后端必须拒绝");
        assert!(c.contains(needle), "C 侧措辞变了：{c}");
        let ll = henosis::ir_to_llvm::compile(&mir).expect_err("LLVM 后端必须拒绝");
        assert!(ll.contains(needle), "LLVM 侧措辞变了：{ll}");
    }
}

/// `iter.md:26-30` 的五个聚合终结子（`sum` / `product` / `min` / `max` / `mean`）
/// 与 `iter.md:9` 的终端 `fold`。
///
/// 缺陷原貌（2026-12-02）：这六个在解释器里一律报「未实现的方法」，而 C / LLVM
/// 早已能跑 —— 与前几批方向相反：**后端比语义基准跑得多**，那些值从未被基准验证过。
/// 所以这里的做法不是「让后端也拒绝」，而是补基准，再用基准去核对后端原有输出
/// （实测 C 的原值全部正确，未改其发码）。
///
/// 空集语义按文档：`sum -> 0`、`product -> 1`、`min` / `max` / `mean -> null`。
#[test]
fn iter_aggregate_terminals_three_way() {
    let src = r#"print([1, 2, 3].iter().sum())
print([1, 2, 3].iter().product())
print([3, 1, 2].iter().min())
print([3, 1, 2].iter().max())
print([1, 2, 3].iter().mean())
print([].iter().sum())
print([].iter().product())
print([].iter().min())
print([].iter().max())
print([].iter().mean())
print([1.5, 2.5].iter().sum())
print([1.5, 2.5].iter().mean())
print([1, 2, 3].iter().fold(0, (a, x) => a + x))
print([1, 2, 3].iter().map(x => x * 2).sum())
print([1, 2, 3, 4].iter().take(2).sum())
"#;
    // 解释器基准先钉死：三路一致还不够，**一致地错**也是三路一致。
    let expected = "6\n6\n1\n3\n2.0\n0\n1\nnull\nnull\nnull\n4.0\n2.0\n6\n12\n3\n";
    assert_eq!(
        henosis::eval::run(src).expect("解释器执行失败"),
        expected,
        "Iter 聚合终结子的解释器基准变了"
    );
    run_three_way("iter-aggregate-terminals", src);
}

/// `iter.md:19` / `iter.md:24` 的 `takeWhile` 与 `chunk`。
///
/// 缺陷原貌：解释器两条都有（它把管道落成 `Step::TakeWhile` / `Step::Chunk`，
/// 惰性求值），两个原生后端**一律拒绝**（C 报「无法判断该值的 C 类型」，
/// LLVM 报「尚未支持 %hi_ilist 上的方法」）—— 典型的「一边有一边没有」。
///
/// `chunk` 的元素是**列表**（`Iter<List<T>>`）：C / LLVM 原先没有嵌套列表的
/// 表示（只有 `for` 循环里那条 `emit_chunk_loop` 能消费块），所以两处都补了一个
/// `hi_illist` = `{ len, hi_ilist *items }`，每块是**复制**而不是指向源数组的切片。
///
/// `n <= 0` 在 `iter.md` 里还是「待定」，这里按解释器的实现夹到 1，三路同一条。
#[test]
fn iter_takewhile_and_chunk_three_way() {
    let src = r#"let xs: List<Integer> = [1, 2, 3, 4, 5]
print(xs.iter().takeWhile(x => x < 3).to(.list))
print(xs.iter().takeWhile(x => x < 0).to(.list))
print(xs.iter().takeWhile(x => true).to(.list))
print([].iter().takeWhile(x => true).to(.list))
print(xs.iter().chunk(2).to(.list))
print(xs.iter().chunk(3).to(.list))
print(xs.iter().chunk(9).to(.list))
print(xs.iter().chunk(1).to(.list))
print([].iter().chunk(2).to(.list))
for block in xs.iter().chunk(2) {
    print(block.length)
}
"#;
    let expected = "[1, 2]\n[]\n[1, 2, 3, 4, 5]\n[]\n[[1, 2], [3, 4], [5]]\n[[1, 2, 3], [4, 5]]\n[[1, 2, 3, 4, 5]]\n[[1], [2], [3], [4], [5]]\n[]\n2\n2\n1\n";
    assert_eq!(
        henosis::eval::run(src).expect("解释器执行失败"),
        expected,
        "takeWhile / chunk 的解释器基准变了"
    );
    run_three_way("iter-takewhile-chunk", src);
}

/// **负向实测**：`chunk` 的实参不是整数时，解释器与两个后端都必须明确拒绝。
///
/// 缺这条判据时，后端会把 `"x"` 原样塞进 `hi_int size` 形参，clang 报一句
/// 「incompatible pointer to integer conversion」—— 离根因两跳。
/// 三边措辞不完全一样（运行期「行号: 消息」vs 编译期报错），只要求命中同一句根因。
#[test]
fn iter_chunk_rejects_non_integer_size() {
    let src = "print([1, 2, 3].iter().chunk(\"x\").to(.list))\n";
    let error = henosis::eval::run(src).expect_err("解释器必须拒绝非整数块大小");
    assert!(
        error.message.contains("chunk 需要整数"),
        "解释器的措辞变了：{}",
        error.message
    );
    let mir = henosis::lower::lower_source(src).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect_err("C 后端必须拒绝非整数块大小");
    assert!(c.contains("chunk 需要整数"), "C 侧措辞变了：{c}");
    let ll = henosis::ir_to_llvm::compile(&mir).expect_err("LLVM 后端必须拒绝非整数块大小");
    assert!(ll.contains("chunk 需要整数"), "LLVM 侧措辞变了：{ll}");
}

/// `Number.parse` / `Number.tryParse` 的原生腿。
///
/// 背景（2026-12-02）：解释器早就有这两个成员，`Number` 的实例方法
/// （`abs` / `floor` / …）也都在两个原生后端里，**只有 `parse` / `tryParse`
/// 这一对静态入口没接**——同一件事修了一半。C / LLVM 都报
/// 「尚未支持内建调用 Number.parse（共享事实源说它返回 …）」。
///
/// 表示与 `Integer` 的同名成员逐项对应，只换载荷类型：
///   - `parse`：`hi_result` → `hi_fresult`（`Result<Number, ParseError>`）；
///   - `tryParse`：`hi_opt_int` → `hi_opt_float`（`Number?`，9d4aaf7 的打印器）。
///
/// 解析口径必须与解释器的 `str::parse::<f64>()` 一致，所以这一条同时钉住
/// 几个 strtod 会比 Rust 宽的边界（十六进制浮点、`nan(...)`、下划线）。
const NUMBER_PARSE: &str = r#"print(Number.tryParse("3.5"))
print(Number.tryParse("xx"))
print(Number.tryParse("xx") ?? 0.0)
print(Number.parse("2.5"))
print(Number.parse("xx"))
switch Number.parse(" -1e3 ") {
    Ok(v) => print(v)
    Err(e) => print(e.message())
}
print(Number.parse(".5"))
print(Number.parse("3."))
print(Number.parse("nan"))
print(Number.parse("0x10"))
print(Number.tryParse("1_0"))
"#;

#[test]
fn number_parse_and_try_parse_run_three_way() {
    let expected = "3.5\nnull\n0.0\nOk(2.5)\nErr(无法解析数值: xx)\n-1000.0\nOk(0.5)\nOk(3.0)\nOk(NaN)\nErr(无法解析数值: 0x10)\nnull\n";
    assert_eq!(
        henosis::eval::run(NUMBER_PARSE).expect("解释器执行失败"),
        expected,
        "Number.parse / tryParse 的解释器基准变了"
    );
    run_three_way("number-parse", NUMBER_PARSE);
}

/// **「先把 Result 绑到变量、再打印」** —— 用户最自然的写法，C 侧一直是坏的。
///
/// 背景（2026-12-02）：`Value::Load` 的打印分派**漏了整整一族** `*_result`，
/// 而方法调用 / 函数调用 / Sequence 三处都有。于是
/// `print(Integer.parse("42"))`（内联）正常，而
/// `let a = Integer.parse("42")\nprint(a)` 报「ir_to_c 无法判断要打印的值的类型」；
/// LLVM 侧两条都好（它按生成出来的类型分派）。`Json.parse` 的报错
/// 「无法判断要打印的值的类型」是这同一个缺口，**不是** parse 内建没实现。
const READ_SLOT_RESULT_PRINT: &str = r#"let a = Integer.parse("42")
print(a)
let b = Integer.parse("xx")
print(b)
let c = Json.parse("\{\"a\":1\}")
print(c)
let d = Number.parse("3.5")
print(d)
let e = Json.of(3)
print(Json.serialize(e))
"#;

#[test]
fn read_slot_result_printing_runs_three_way() {
    let expected = "Ok(42)\nErr(无法解析整数: xx)\nOk({a: 1})\nOk(3.5)\nOk(3)\n";
    assert_eq!(
        henosis::eval::run(READ_SLOT_RESULT_PRINT).expect("解释器执行失败"),
        expected,
        "读槽打印 Result 的解释器基准变了"
    );
    run_three_way("read-slot-result-print", READ_SLOT_RESULT_PRINT);
}

/// `Json.serialize(v, indent = 0)`：运行时早就有 `hi_json_serialize_text`
/// （`Json.stringify` 是它的 indent=0 入口），缺的只是两个后端的 arm。
///
/// 返回值是 `Result<String, JsonError>` —— 在 C 是 `hi_json_str_result`、
/// 在 LLVM 是 `%hi_json_str_result`（Ok 字段叫 `text`，与 `hi_str_result` 的 `value` 不同）。
/// LLVM 侧还要把「按错误类型选聚合」的默认规则补一条：`Result<String, JsonError>`
/// 不能落成 `%hi_json_result`（那是装 Json 树的）。
const JSON_SERIALIZE: &str = r#"let j = Json.of(3)
print(Json.serialize(j))
print(Json.serialize(j, indent: 2))
let s = Json.serialize(j, indent: 2)
print(s)
switch Json.serialize(j, indent: 2) {
    Ok(text) => print(text)
    Err(e) => print(e.message())
}
record Order {
    id: Integer
}
let o = Order(id: 7)
print(Json.serialize(o))
print(Json.serialize(o, indent: 2))
"#;

#[test]
fn json_serialize_runs_three_way() {
    let expected = "Ok(3)\nOk(3)\nOk(3)\n3\nOk({\"id\":7})\nOk({\n  \"id\": 7\n})\n";
    assert_eq!(
        henosis::eval::run(JSON_SERIALIZE).expect("解释器执行失败"),
        expected,
        "Json.serialize 的解释器基准变了"
    );
    run_three_way("json-serialize", JSON_SERIALIZE);
}

/// `Json.equal` / `j.isEmpty()`：两个**没有后端实现**的 Json 成员。
///
/// 两个成员的语义都不直觉，所以基准逐条钉住（都是文档 + 解释器共同给出的）：
///
/// - `Json.equal(Json.of(1), Json.of(1.0))` 是 `true`：JSON 数字不区分整数与小数
///   （`json.md:18`），两侧都是 `Json::Num(1.0)`；而 `hi_val` 的 INT/FLOAT 标签
///   是**值槽**的表示，Json 树里没有标签，两者不是一层。比较器本身是
///   `henosis::json::equal`——解释器 `eval.rs:4562` 与运行时 `rt_json_equal` 调的
///   **同一个函数**，不是「两份实现碰巧一致」。
/// - `Json.of(3).isEmpty()` 是 `true`：`isEmpty` 的判据是 `length == 0`，
///   标量的 length 是 0（`json.md:40`：「与 `isEmpty()` 同属 `Countable`，非容器为 `0`」）。
///   按直觉实现成「空对象 / 空数组」会立刻三路分裂。
///
/// 还覆盖「两条构造路径产出同一棵树」：`Json.of(x)` 与 `Json.parse(文本)` 必须
/// 互相 `equal`、`isEmpty` 答案一致——共用比较器只保证「同一棵树比较结果相同」，
/// 不保证「两条构造路径产出同一棵树」。
const JSON_EQUAL_ISEMPTY: &str = r#"fn parsed(s: String) -> Json {
    switch Json.parse(s) {
        Ok(v) => v
        Err(e) => Json.Constants.Null
    }
}

print(Json.equal(Json.of(1), Json.of(1)))
print(Json.equal(Json.of(1), Json.of(1.0)))
print(Json.equal(Json.of(1), Json.of(2)))
print(Json.equal(Json.of("a"), Json.of("a")))
print(Json.equal(Json.of(1.5), Json.of(1.5)))

record P {
    a: Integer
    b: Integer
}

let p = P(a: 1, b: 2)
let q = P(a: 1, b: 2)
let r = P(a: 1, b: 3)
print(Json.equal(Json.of(p), Json.of(q)))
print(Json.equal(Json.of(p), Json.of(r)))

let arr1 = parsed("[1, 2]")
let arr2 = parsed("[2, 1]")
let arr3 = parsed("[1, 2]")
print(Json.equal(arr1, arr2))
print(Json.equal(arr1, arr3))
print(Json.equal(arr1, parsed("[1, 2]")))

print(Json.equal(Json.of(1), parsed("1")))
print(Json.equal(Json.of(1.5), parsed("1.5")))
print(Json.equal(Json.of(1.0), parsed("1")))

print(Json.of(3).isEmpty())
print(Json.of(0).isEmpty())
print(Json.of("").isEmpty())
print(Json.of(1.5).isEmpty())
print(Json.of(true).isEmpty())
print(Json.of(p).isEmpty())
print(Json.of(p).length)
print(parsed("[]").isEmpty())
print(parsed("{}").isEmpty())
print(parsed("[1]").isEmpty())
print(parsed("[1, 2]").isEmpty())
print(parsed("[1, 2]").length)
print(arr1.isEmpty())
print(arr1.length)
"#;

#[test]
fn json_equal_and_is_empty_run_three_way() {
    // 27 行，按「equal 组 / isEmpty 组」两种语义分段写，读的时候能对上上面的程序。
    let expected = concat!(
        // 5 条 Json.equal：1==1 / 1==1.0 / 1==2 / "a"=="a" / 1.5==1.5
        "true\n", "true\n", "false\n", "true\n", "true\n",
        // record 深比较 + 键顺序无关：同字段 true、异字段 false
        "true\n", "false\n",
        // switch 出来的数组：[1,2] vs [2,1] / [1,2] vs [1,2] / 与 parse 再来一次
        "false\n", "true\n", "true\n",
        // Json.of 与 Json.parse 必须产出同一棵树（两条构造路径的交叉验证）
        "true\n", "true\n", "true\n",
        // isEmpty：标量 3 / 0 / "" / 1.5 / true 全是 true（length 为 0）
        "true\n", "true\n", "true\n", "true\n", "true\n",
        // 记录是对象、两个字段 → **不空**（false），length 印 2
        "false\n", "2\n",
        // parse 出来的空数组 / 空对象是空，[1] 与 [1, 2] 不是
        "true\n", "true\n", "false\n", "false\n", "2\n",
        // 从 switch 绑定的槽上再问一次（与内联形态同一判据）
        "false\n", "2\n",
    );
    assert_eq!(
        henosis::eval::run(JSON_EQUAL_ISEMPTY).expect("解释器执行失败"),
        expected,
        "Json.equal / isEmpty 的解释器基准变了"
    );
    run_three_way("json-equal-isempty", JSON_EQUAL_ISEMPTY);
}

/// **负向实测**：`Json.equal` 的实参必须**在语言层**就是 Json。
///
/// 不查的话 `Json.equal(1, 2)` 在 C 侧是「incompatible integer to pointer
/// conversion」（clang 报的，离根因两跳）、LLVM 侧是「不支持的类型转换
/// i64 -> %hi_json*」。解释器给的是「1: Json.equal 需要两个 Json」，所以
/// 两个后端要在**生成期**给出同一句话——这里钉的就是这一点。
const JSON_EQUAL_NON_JSON: &str = r#"print(Json.equal(1, 2))
"#;

#[test]
fn json_equal_rejects_non_json_arguments() {
    assert_eq!(
        henosis::eval::run(JSON_EQUAL_NON_JSON)
            .expect_err("解释器应当拒绝非 Json 实参")
            .message,
        "Json.equal 需要两个 Json"
    );
    let mir = henosis::lower::lower_source(JSON_EQUAL_NON_JSON).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect_err("C 后端必须拒绝非 Json 实参");
    assert!(c.contains("Json.equal 需要两个 Json"), "C 侧措辞变了：{c}");
    let ll = henosis::ir_to_llvm::compile(&mir).expect_err("LLVM 后端必须拒绝非 Json 实参");
    assert!(ll.contains("Json.equal 需要两个 Json"), "LLVM 侧措辞变了：{ll}");
}

/// **负向实测**：`print(Result<记录, JsonError>)` 仍然必须是编译错误。
///
/// 这一条守的是上一条修复的边界：`Result<记录, …>` 注册的 C 类型也是 `hi_result`，
/// 但载荷在 `.obj`（堆上的记录实例），`.value` 恒为 0。放开打印就是**能编过、
/// 输出 `Ok(0)`** 的静默错值（LLVM 侧原先就这样）。文档写死「先 switch」，
/// 两个后端都必须明确拒绝，且文案说清下一步。
const PRINT_RECORD_RESULT: &str = r#"record Order {
    id: Integer
}
let bad: Result<Order, JsonError> = Json.parse("\{\"id\": 1\}")
print(bad)
"#;

#[test]
fn printing_record_result_stays_rejected() {
    // 解释器支持（它会把记录完整打印出来）——拒绝的是两个原生后端。
    assert_eq!(
        henosis::eval::run(PRINT_RECORD_RESULT).expect("解释器执行失败"),
        "Ok(Order { id: 1 })\n"
    );
    let mir = henosis::lower::lower_source(PRINT_RECORD_RESULT).expect("下降到 MIR 失败");
    let c = henosis::ir_to_c::compile(&mir).expect_err("C 后端必须拒绝打印记录 Result");
    assert!(c.contains("请先用 switch"), "C 侧措辞变了：{c}");
    let ll = henosis::ir_to_llvm::compile(&mir).expect_err("LLVM 后端必须拒绝打印记录 Result");
    assert!(ll.contains("请先用 switch"), "LLVM 侧措辞变了：{ll}");
}

/// `?` 剥出的 Ok 载荷必须**按声明类型细化**：`Result<Duration, TimeError>` 的
/// Ok 载荷是 `hi_duration`（`long long`），与 `hi_result.value` 的 `hi_int`
/// **同形但不同名**——方法分派按类型名查表，绑成 `hi_int` 就是
/// 「`hi_int` 上的方法 `to`」。
///
/// 回归背景（2026-12-03）：`lower_try` 把 `?` 的临时槽声明成占位的
/// `Ty::Named("Result")`——一个**不带载荷的**名字，于是「哪一种 Result」在
/// 下降期就丢了。收起这一条的是两件事：临时槽的 `ty` 写成被传播表达式的真实
/// `Ty::Result(ok, err)`（`lower_try`），以及读 `.value` 时按声明事实细化
/// （C 的 `result_value_ctype` / LLVM 的 `emit_place_read`）。
const TRY_DURATION_PAYLOAD: &str = r#"fn p(s: Text) -> Result<Integer, TimeError> {
    let d = Duration.parse(s)?
    Ok(d.to(.minutes))
}

print(p("PT2H"))
"#;

#[test]
fn try_duration_payload_runs_three_way() {
    run_three_way("try-duration", TRY_DURATION_PAYLOAD);
}

/// `Result<Duration, TimeError>` 的 **Ok 构造与打印**（`?` 之外的直接形态）。
///
/// 回归背景（2026-12-03）：LLVM 侧 `Ok(d)` 的载荷是 `%hi_duration`（`{ i64 }`
/// 聚合），而 `%hi_result` 的第 1 字段是裸 `i64`——装箱缺少拆箱（`extractvalue`），
/// 报「不支持的类型转换：%hi_duration -> i64」。C 侧能跑，但打印退化成
/// `Ok(60000)`（解释器是 `Ok(Duration { millis: 60000 })`）。
///
/// 覆盖四个落位形态，缺一条都测不出完整行为：
/// 1. `print(f())` —— 用户函数返回值；
/// 2. `let r = f(); print(r)` —— 读槽（类型来自 `slot_mir_types`）；
/// 3. `print(Duration.parse(...))` —— 内联内建（声明事实来自签名）；
/// 4. `Duration.parse("nope")` —— 失败路径仍印 `Err(…)`。
const RESULT_DURATION_PAYLOAD: &str = r#"fn f() -> Result<Duration, TimeError> {
    let d = Duration.parse("PT1M")?
    Ok(d)
}

let r = f()
print(f())
print(r)
print(Duration.parse("PT2H"))
print(Duration.parse("nope"))
"#;

#[test]
fn duration_payload_of_result_runs_three_way() {
    run_three_way("result-duration", RESULT_DURATION_PAYLOAD);
}

/// `?` 的**跨聚合隐式向上转型**（`docs/decisions/0004-syntax-baseline.md:202`）。
///
/// `DateTime.parse` / `Json.parse` / `Regex.compile` 的 Err 聚合分别是
/// `hi_dt_result` / `hi_json_result` / `hi_regex_result`，而
/// `fn f() -> Result<Integer, Text>` 的返回聚合由 **Ok 载荷**决定 = `hi_result`。
///
/// 改写前两个后端都在 `PropagateIfErr` 处明确报错（「`?` 传播类型与函数返回
/// 类型不一致」）——那是**比文档更严的第二道闸**：相容性归 `check` 的 `is_sub`
/// 判，后端只该负责「放行之后怎么搬」。注意这跟「错误类型怎么写」无关：
/// `Result<Integer, TimeError>` 一样是 `hi_result`，照样撞。
///
/// Regex 那一支刻意写成 `if … then 1 else 0`：这条用例只钉「跨聚合搬运」，
/// 不掺 `Result<Boolean, _>` 的打印（那条由 `bool_payload_of_result_prints_as_boolean`
/// 单独覆盖）。
const TRY_CROSS_AGGREGATE_PAYLOAD: &str = r#"fn f() -> Result<Integer, Text> {
    let t = DateTime.parse("2026-11-23T01:30:05Z")?
    Ok(t.year())
}

fn g() -> Result<Integer, Text> {
    let j = Json.parse("[1]")?
    Ok(j.length)
}

fn h() -> Result<Integer, Text> {
    let r = Regex.compile("a+")?
    Ok(if r.isMatch("xa") then 1 else 0)
}

print(f())
print(g())
print(h())
"#;

#[test]
fn try_cross_aggregate_payload_runs_three_way() {
    run_three_way("try-cross-payload", TRY_CROSS_AGGREGATE_PAYLOAD);
}

/// 跨聚合转型走的是**失败路径**：只搬 `is_err` 与 `error`，其余字段零初始化。
///
/// 成功路径压根不进那条分支，所以单靠上一条测不出「错误文本搬对没有」。
/// 这一条同时钉住三件事：`is_err` 是 1、`error` 文本逐字相同、
/// 目标聚合比源聚合少字段（`JsonError` 的 path / position）时**不越界写**。
const TRY_CROSS_AGGREGATE_ERROR: &str = r#"fn badDuration(s: Text) -> Result<Integer, Text> {
    let d = Duration.parse(s)?
    Ok(0)
}

fn badTime() -> Result<Integer, Text> {
    let t = DateTime.parse("nope")?
    Ok(0)
}

fn badJson() -> Result<Integer, Text> {
    let j = Json.parse("nope")?
    Ok(0)
}

print(badDuration("not a duration"))
print(badTime())
print(badJson())
"#;

#[test]
fn try_cross_aggregate_error_carries_the_text_three_way() {
    run_three_way("try-cross-error", TRY_CROSS_AGGREGATE_ERROR);
}

/// `Result<Boolean, E>` 的 Ok 载荷**按布尔打印**，三路逐字节一致。
///
/// 回归背景（2026-12-03）：结果聚合的载荷字段只有 `hi_int` / `i64` 一种形状，
/// `Boolean` 与 `Integer` 在 C / LLVM 里**同形**（`int` / `i32` 落位时拓宽成
/// `hi_int` / `i64`），于是打印器一律按整数走——解释器印 `Ok(true)`，两个
/// 原生后端印 `Ok(1)`。判据只能是**声明类型**（`Result<Boolean, …>`），
/// 不需要给聚合加类型标签。
///
/// 覆盖三种落位形态，缺一条就会漏：
/// 1. `print(h())` —— 直接打印用户函数返回值；
/// 2. `let r = h(); print(r)` —— 读槽，类型来自 `slot_mir_types`；
/// 3. `Ok(false)` —— 假值同样按布尔印（不能被 `value != 0` 的判据吞掉）。
#[test]
fn bool_payload_of_result_prints_as_boolean() {
    const SRC: &str = r#"fn h() -> Result<Boolean, Text> {
    Ok(true)
}

fn f() -> Result<Boolean, Text> {
    Ok(false)
}

let r = h()
print(h())
print(f())
print(r)
"#;
    run_three_way("result-bool", SRC);
}

/// `Result<Number, E>`（C 聚合 `hi_fresult`）的三种落位形态，三路逐字节一致。
///
/// 回归背景（2026-12-03）：`hi_fresult` 在 C 侧有**两处独立的表漏项**，
/// 而 LLVM 侧从一开始就是通的——所以这是 C 独有的缺口，不是两个后端都缺。
///
/// 1. `default_return` 表整条漏了 `hi_fresult`，兜底落到 `_ => "0"`，clang 报
///    `returning 'int' from a function with incompatible result type 'hi_fresult'`。
///    这跟「`hi_float` 的零值表示与 `hi_int` 不同」无关：表里 `hi_float` 早写着
///    `"0.0"`，是 `hi_fresult` **没进表**。注意零值仍是复合字面量而不是裸 `0.0`。
/// 2. 用户函数返回值那条打印分派表漏了 `"hi_fresult"`——读槽 / 方法 / 内建三条
///    分支都有，只有 `Callee::Function` 这一处没有，于是 `print(n())` 报
///    「还不能直接打印 `n` 的返回值」，而 `let v = n(); print(v)` 反而正常。
///
/// 三条缺一不可：内联（新表项）、读槽（本来就通，防回归）、Err 路径（错误文本）。
#[test]
fn fresult_payload_of_result_runs_three_way() {
    const SRC: &str = r#"fn n() -> Result<Number, Text> {
    Ok(1.5)
}

fn m() -> Result<Number, Text> => Err("x")

print(n())
let v = n()
print(v)
print(m())
let e = m()
print(e)
"#;
    run_three_way("result-fresult", SRC);
}

/// `switch` 模式位置上的**裸名字绑定**（`x => …`）。
///
/// 语义：`x => …` = **匹配任何值 + 把被匹配值绑到 `x`**，等价于
/// `_ => { let x = <被匹配值>; … }`。`_`（通配）与 `Ok(v)`（变体载荷绑定）
/// 两个后端本来就支持，缺的只有「裸名字」这一条：MIR 下降出
/// `Pattern::Bind(slot, name)` 之后，C / LLVM 的模式判定各自只差一条，
/// 于是同一份程序解释器印 `got`、两个原生后端报
/// 「尚未支持该分支模式：Bind(SymbolId(1), "x")」。
///
/// 修法：`Bind` 的**匹配条件恒真**（C 写 `1`、LLVM 无条件 `br`），绑定由
/// `ir_to_c::bind_payload` / `ir_to_llvm::bind_whole_subject` 负责——
/// 与 `Ok(v)` 的载荷绑定同一条路，只是没有聚合字段可读：被匹配值本身就是
/// 要绑的值。
///
/// 覆盖四个面，缺一条都测不出完整行为：
/// 1. 只有一个裸名字分支（`x => "got"`，缺陷原文）；
/// 2. 字面量在前、裸名字兜底（`0 => … x => …`）——`x` 的匹配范围与 `_` 相同；
/// 3. **绑定真被赋值**：`x => x * 2` / `x => x + 1`（不是 0、不是未定义）；
/// 4. 各类被匹配值：整数（值位置 / 语句位置）、文本、浮点、Boolean、
///    union、结果聚合、Json。Boolean 单列是因为标量 switch 会把 `i32` 提升
///    成 `i64` 再落槽——绑定值必须按值语义 `trunc` 回来，否则 `true` 印成 `1`。
///
/// 顺带钉住「裸名字与 `_` 的匹配范围相同」的后果：
/// `switch 3 { x => "first" y => "second" }` 的第二个分支**永远不可达**，
/// 解释器本来就走第一个。后端照旧生成、三路一致；「要不要警告不可达分支」
/// 是 linter 的事，不在本用例范围。
const BARE_NAME_BIND_PATTERNS: &str = r#"fn bare(n: Integer) -> Text {
    switch n {
        x => "got"
    }
}

fn fallback(n: Integer) -> Text {
    switch n {
        0 => "zero"
        x => "other"
    }
}

fn twice(n: Integer) -> Integer {
    switch n {
        x => x * 2
    }
}

fn stmt_then_code(n: Integer) -> Integer {
    switch n {
        x => print(x)
    }
    print("after")
    99
}

fn text_stmt(s: Text) -> Text {
    switch s {
        v => print(v)
    }
    "done"
}

type Action = Attack | Defend

let flag = true
let act = Attack

print(bare(3))
print(fallback(0))
print(fallback(7))
print(twice(21))
print(stmt_then_code(5))
print(text_stmt("hi"))
print(switch 42 { x => x + 1 })
print(switch "hi" { s => "{s}!" })
print(switch 2.5 { n => "{n}" })
print(switch flag { b => b })
print(switch act { v => "union-bound" })
print(switch 3 { x => "first" y => "second" })
print(switch Json.parse("1") { j => "json-bound" })
print(switch Integer.parse("12") { r => "any" })
"#;

#[test]
fn bare_name_binding_patterns_run_three_way() {
    let expected = henosis::eval::run(BARE_NAME_BIND_PATTERNS).expect("解释器执行失败");
    assert_eq!(
        expected,
        "got\nzero\nother\n42\n5\nafter\n99\nhi\ndone\n43\nhi!\n2.5\ntrue\nunion-bound\nfirst\njson-bound\nany\n",
        "解释器的裸名字绑定语义变了"
    );
    run_three_way("bare-name-bind", BARE_NAME_BIND_PATTERNS);
}

/// 列表字面量的**非常量元素**：变量、字段访问、函数调用。
///
/// C 侧原来只认 `Value::Literal(Literal::Int)`，其余直接报「尚未支持该列表元素」；
/// 文本列表更糟——它把 `emit_value` 的结果塞进 file-scope static 数组，变量名在那
/// 个作用域不可见，于是**生成非法 C**（`use of undeclared identifier 's'`）。
///
/// 修法的关键是**生命周期**：非常量元素要落成运行期构造，且必须调
/// `hi_list_clone_fields` / `hi_slist_clone_fields`（深拷贝到堆），不能直接把块
/// 作用域的复合字面量塞进 `hi_ilist` —— 那样 `fn f(x: Integer) -> List<Integer> { [x] }`
/// 返回后就是悬垂指针。这条用例里的函数返回形态就是钉这一点的。
const LIST_LITERAL_WITH_RUNTIME_ELEMENTS: &str = r#"fn from_var(x: Integer) -> List<Integer> {
    [x]
}

fn from_text(s: Text) -> List<Text> {
    [s]
}

let n = 2
let s = "hi"

print([5])
print([n])
print([1, n, 3])
print([n, n])
print(from_var(7))
print(from_var(7).length)
print([s])
print(["a", s])
print(from_text("hi"))
print([Math.abs(-3)])
print([1, 2, 3])
print(["a", "b"])
print([])

// 绑定到变量：C 侧曾把槽声明成 hi_ilist 而值发 hi_slist（C 编译失败）；
// LLVM 侧曾把 [s] 当整数列表（i8* -> i64）。两边各补了一条「发射期类型
// 反超 MIR 粗兜底」的规则。
//
// 必须在函数体内：顶层 `let bound = [s]` 走模块全局定型
// （emit_module_globals 按 GlobalVar.ty 定成 %hi_ilist），那是另一处既有缺口，
// 两边都还没修。用例只钉函数内这一格。
fn bind_and_print(s: Text) -> List<Text> {
    let bound = [s]
    print(bound)
    print(bound.length)
    for item in bound {
        print(item)
    }
    bound
}

print(bind_and_print("hi"))
"#;

#[test]
fn list_literals_with_runtime_elements_run_three_way() {
    let expected = henosis::eval::run(LIST_LITERAL_WITH_RUNTIME_ELEMENTS).expect("解释器执行失败");
    assert_eq!(
        expected,
        "[5]\n[2]\n[1, 2, 3]\n[2, 2]\n[7]\n1\n[hi]\n[a, hi]\n[hi]\n[3]\n[1, 2, 3]\n[a, b]\n[]\n[hi]\n1\nhi\n[hi]\n",
        "列表字面量的解释器基准变了"
    );
    run_three_way("list-literals-runtime-elements", LIST_LITERAL_WITH_RUNTIME_ELEMENTS);
}

/// `comptime { … }` 的缓存槽按**值的真实 C 类型**定型。
///
/// 原来是写死 `static hi_int`，于是浮点被截断、文本编不过。最阴的一条是
/// `comptime { 1.5 + 2.5 }` → `4.0`：4.0 截成 4 再按浮点打印仍是 4.0，**假绿**。
/// 换成 `1.5 + 1.7` 才暴露（`3.0` vs `3.2`）。
///
/// 槽类型取 `print_ctype`（与打印分派同源）：列表走 `list_kind`，与 `emit_list`
/// 的产物一一对应；否则文本列表会得 `hi_ilist` 而实际发 `hi_slist`。
const COMPTIME_SLOT_TYPES: &str = r#"record Pair {
    a: Integer
    b: Integer
}

fn main() {
    print(comptime { 3 * 4 })
    print(comptime { "a" + "b" })
    print(comptime { 1.5 + 1.7 })
    print(comptime { 3 > 2 })
    print(comptime { Pair(a: 1, b: 2) })
    print(comptime { [1, 2, 3] })
    var n = 0
    print(comptime { n = n + 1; 42 })
    print(comptime { n = n + 1; 42 })
    print(n)
}"#;

#[test]
fn comptime_slot_types_cover_every_value_kind() {
    let expected = henosis::eval::run(COMPTIME_SLOT_TYPES).expect("解释器执行失败");
    assert_eq!(
        expected,
        "12\nab\n3.2\ntrue\nPair { a: 1, b: 2 }\n[1, 2, 3]\n42\n42\n2\n",
        "comptime 的解释器基准变了（注意浮点必须是 3.2 而不是 3.0）"
    );
    run_three_way("comptime-slot-types", COMPTIME_SLOT_TYPES);
}
/// `DateTime` 的 `truncate` / `format`：两个原生后端都曾缺分派。
///
/// 两者都是「文档声称已实现、运行时入口也在、只差生成端接线」：
/// - `truncate`：`docs/stdlib/core/time.md:115` 列在「已实现」，`:122` 甚至说两个后端
///   编译期就定成 ABI 编号（`TRUNCATE_*`）；
/// - `format`：`time.md:112-114` 明写「三个后端都调 `format_pattern`」，LLVM 侧没有。
///
/// `17-time.henosis` 用的是 `.format(...)`，所以 LLVM 那条腿此前跑不了它。
/// 注意 `truncate` 的偏移必须保持不变：`+08:00` 的 `.day` 是当地 00:00。
const DATETIME_TRUNCATE_AND_FORMAT: &str = r#"let t = DateTime.parse("2026-11-22T09:30:45.250+08:00")
switch t {
    Ok(d) => {
        print(d.format(Time.Constants.IsoDate))
        print(d.format("yyyy/MM/dd"))
        print(d.truncate(.day).toIso())
        print(d.truncate(.hour).toIso())
        print(d.truncate(.day).format(Time.Constants.IsoDate))
        print(d.part(.year))
    }
    Err(e) => print("bad")
}
"#;

#[test]
fn datetime_truncate_and_format_run_three_way() {
    let expected = henosis::eval::run(DATETIME_TRUNCATE_AND_FORMAT).expect("解释器执行失败");
    assert_eq!(
        expected,
        "2026-11-22\n2026/11/22\n2026-11-22T00:00:00.000+08:00\n2026-11-22T09:00:00.000+08:00\n2026-11-22\n2026\n",
        "truncate / format 的解释器基准变了"
    );
    run_three_way("datetime-truncate-format", DATETIME_TRUNCATE_AND_FORMAT);
}

/// `truncate` 的非法单位在三路都是**明确报错**，文案同口径。
#[test]
fn datetime_truncate_rejects_an_unknown_unit() {
    let src = "let t = DateTime.parse(\"2026-11-22T09:30:00+08:00\")\nswitch t { Ok(d) => print(d.truncate(.year)) Err(e) => print(\"bad\") }\n";
    // 解释器是运行期失败，两个原生后端是编译期失败——三路都要**明确报错**，
    // 不能有谁静默给出一个错值。这里的判据是「解释器必须失败」，
    // 后端的失败由 `run_three_way` 之外的路径覆盖（它要求三路成功）。
    assert!(
        henosis::eval::run(src).is_err(),
        "truncate 对 .year 必须报错，不能静默截断"
    );
}
/// 从容器列表里取元素再打印（`print(xs[0])`），三种元素形态。
///
/// 三者共用 `%hi_rlist` 的 `void**`，但**装进去的形态有两种**：
/// - 记录 / Map：`hi_record_box` 装箱，槽里是指向堆上副本的指针 ⇒ 取值要解引用；
/// - Json：**不装箱**（`(void *)(句柄)`），槽里就是句柄的位模式 ⇒ 只转换、不解引用。
///   照记录那样解引用会去读 `hi_json` 对象的前 8 字节（kind 标签）当指针用 ⇒ 段错误。
///
/// 曾经只有「记录元素」是对的：`index_element_ctype` 对 `hi_rlist` 只查
/// `rlist_elements`（那张表只存记录名），Map / Json 没有名字，于是报
/// 「无法确定这个记录列表的元素类型（只登记在声明处）」。
const CONTAINER_ELEMENT_INDEX: &str = r#"record P {
    x: Integer
}

fn main() {
    let ps = [P(x: 1), P(x: 2)]
    print(ps[0])
    print(ps[1].x)

    let ms = [{ "a": 1 }, { "a": 2 }]
    print(ms[0])
    let one = ms[1]
    print(one)

    let js = [Json.of(1), Json.of(2)]
    print(js[0])
    print(Json.stringify(js[1]))
}"#;

#[test]
fn container_element_index_runs_three_way() {
    let expected = henosis::eval::run(CONTAINER_ELEMENT_INDEX).expect("解释器执行失败");
    assert_eq!(
        expected,
        "P { x: 1 }\n2\n{a: 1}\n{a: 2}\n1\nOk(2)\n",
        "容器元素下标的解释器基准变了"
    );
    run_three_way("container-element-index", CONTAINER_ELEMENT_INDEX);
}
/// 记录值进字符串插值（LLVM 侧）。
///
/// C 侧在 `4392c4a` 修好，LLVM 侧一直没有：`fmt_append` 的类型表里没有记录，
/// 插值直接报「文本拼接 / 插值不支持该值类型：%P」。而运行时**没有**「记录 → fmt 池」
/// 的入口（`hi_fmt_*` 全家只有标量与可选值），所以按需生成写池打印器
/// `hi_fmtprint_N`，与记录打印器逐字段同源。
///
/// **踩到的坑**：clang 22.1 对「先 `declare` 后 `define`」的同名函数报
/// `invalid redefinition`（最小复现：只含这两行的 .ll 就失败，删掉 declare 即通过）。
/// 所以生成器**不发** `declare` —— LLVM 的符号在模块级解析，调用点在定义之前合法。
const RECORD_INTERPOLATION: &str = r#"record P {
    x: Integer
    s: Text
}

record Outer {
    i: P
    t: Text
}

fn main() {
    let p = P(x: 1, s: "hi")
    print("p={p}")
    let line = "q={p}"
    print(line)

    let o = Outer(i: p, t: "z")
    print("o={o}")

    print(p)
}"#;

#[test]
fn record_interpolation_runs_three_way() {
    let expected = henosis::eval::run(RECORD_INTERPOLATION).expect("解释器执行失败");
    assert_eq!(
        expected,
        "p=P { x: 1, s: hi }\nq=P { x: 1, s: hi }\no=Outer { i: P { x: 1, s: hi }, t: z }\nP { x: 1, s: hi }\n",
        "记录插值的解释器基准变了"
    );
    run_three_way("record-interpolation", RECORD_INTERPOLATION);
}
/// 文本的 `<` / `<=` / `>` / `>=` 必须按**字节序**比较，不能是指针地址比较。
///
/// C 侧曾经只有 `==` / `!=` 落 `strcmp`，其余四个直接发 `(a < b)`——比较两个
/// `const char*` 的**地址**。9 行矩阵里只有 `"zzz" < "aaa"` 露出破绽，前 8 行
/// 碰巧对（字符串字面量在 `.rodata` 里的布局刚好符合字典序）。
///
/// 这正是「用小样本验证会假绿」的典型：最初只用 `"a" < "b"` 探，通过了。
/// 所以这条用例刻意把能让字典序与地址序相反的样本放进去。
const TEXT_ORDERING_COMPARISON: &str = r#"fn main() {
    print("a" < "b")
    print("b" < "a")
    print("a" <= "a")
    print("a" > "b")
    print("abc" >= "abd")
    print("zzz" < "aaa")
    print("" < "a")
    print("a" == "a")
    print("a" != "b")

    let s = "abc"
    print(s.to(.upper) < "B")
}
"#;

#[test]
fn text_ordering_comparison_runs_three_way() {
    let expected = henosis::eval::run(TEXT_ORDERING_COMPARISON).expect("解释器执行失败");
    assert_eq!(
        expected,
        "true\nfalse\ntrue\nfalse\nfalse\nfalse\ntrue\ntrue\ntrue\ntrue\n",
        "文本序比较的解释器基准变了"
    );
    run_three_way("text-ordering", TEXT_ORDERING_COMPARISON);
}
/// Map 的 V 也可以是**下标读**：`{ "k": xs[0] }`。
///
/// 只覆盖**裸载荷**列表（`List<Integer>` 的 `%hi_ilist`、`List<Text>` 的
/// `%hi_slist`）。`List<Number>` / `List<Boolean>` 走的是 `%hi_vlist`：它的元素
/// 宽度按**字面量形态**注册（`List<Number>` 里的 `1` 注册成 `i64` 而不是 `double`），
/// 而静态类型只能给出 `double`——按 `double` 选打印器就会去读整数元素的 `f` 槽，
/// 产生 `{k: 0.0}` 这种**不报错的错误值**。所以那两类刻意保留明确报错。
const MAP_VALUE_FROM_INDEX: &str = r#"fn main() {
    let xs = [7, 8]
    let m = { "k": xs[0] }
    print(m)

    let ss = ["a", "b"]
    let n = { "k": ss[1] }
    print(n)
}"#;

#[test]
fn map_value_from_index_runs_three_way() {
    let expected = henosis::eval::run(MAP_VALUE_FROM_INDEX).expect("解释器执行失败");
    assert_eq!(expected, "{k: 7}\n{k: b}\n", "下标作 V 的解释器基准变了");
    run_three_way("map-value-from-index", MAP_VALUE_FROM_INDEX);
}
/// Map 的值类型 V 从**取值形态**推断：读槽 / 字段 / 用户函数调用 / 方法调用。
///
/// 这些形状的 Map 字面量在 C 侧一直能过，LLVM 侧曾经一律报
/// 「无法确定要打印的 Map 的值类型」；**顶层更糟**——`GlobalVar.ty` 被
/// `literal_init_ty` 补成 `Map(Text, Int)`，于是按 `i64` 读文本槽、静默印 `0`。
///
/// LLVM 的预扫描（`prepare_map_values`）在 `emit_module` 之前跑，那时发射期登记表
/// 全空，所以这类判据只能查**静态**表（`slot_mir_types` / `mir.types` /
/// `mir.functions[].ret` / `MethodDef.ret`）。
const MAP_VALUE_FROM_STATIC_SHAPES: &str = r#"record R {
    v: Text
}

fn pick() -> Integer {
    7
}

fn main() {
    let s = "x"
    let m1 = { "k": s }
    print(m1)

    let n = 9
    let m2 = { "k": n }
    print(m2)

    let r = R(v: "f")
    let m3 = { "k": r.v }
    print(m3)

    let m4 = { "k": pick() }
    print(m4)
}

// 顶层：曾是静默错值（{k: 0}）
let top = "t"
let mtop = { "k": top }
print(mtop)
"#;

#[test]
fn map_value_inferred_from_static_shapes_runs_three_way() {
    let expected = henosis::eval::run(MAP_VALUE_FROM_STATIC_SHAPES).expect("解释器执行失败");
    assert_eq!(
        expected,
        // 顶层语句先于 main 执行（脚本顺序），所以 mtop 的输出在最前。
        "{k: t}\n{k: x}\n{k: 9}\n{k: f}\n{k: 7}\n",
        "Map V 从取值形态推断的解释器基准变了"
    );
    run_three_way("map-value-static-shapes", MAP_VALUE_FROM_STATIC_SHAPES);
}
/// 无注解的 `Map<Text, Json>`：值类型 V 曾被 MIR 的粗兜底占住成整数。
///
/// `let m = { "k": Json.of(9) }` 的槽类型来自 `literal_init_ty`，它对
/// `Json.of(...)` 这种 Call 给不出元素类型，兜 `Int` → `Map<Text, Int>`。于是
/// 值槽打印器选了 `hi_print_int`，而 JSON 标签的 `v->i` 恒为 0：
/// `print(m)` 印 `{k: 0}`、`m.get()` 取到整数、`== Json.of(9)` 恒 false。
/// **装箱是对的（kind=6、指针也对），只是拆箱用错了类型。**
///
/// 两侧各按「发射期形态反超 MIR 粗兜底」修：判据都要求「已登记的是兜底值、
/// 初值是 Map 字面量、细形态给出别的类型、且没有写 V 注解」。用户真写矛盾注解
/// 会被 checker 先拒（本用例最后一条钉这个）。
const MAP_OF_JSON_WITHOUT_ANNOTATION: &str = r#"fn main() {
    let m = { "k": Json.of(9) }
    print(m)
    print(m.get(key: "k"))
    print(Json.stringify(m.get(key: "k")))
    print(m.get(key: "k") == Json.of(9))

    // 内联字面量（曾经只有这一种能过）
    print({ "k": Json.of(9) })

    // 回归：其它 V 不受影响
    print({ "k": "v" })
    print({ "k": 9 })

    // 写了注解：不反超
    let n: Map<Text, Json> = { "k": Json.of(1) }
    print(n)
}"#;

#[test]
fn map_of_json_without_annotation_runs_three_way() {
    let expected = henosis::eval::run(MAP_OF_JSON_WITHOUT_ANNOTATION).expect("解释器执行失败");
    assert_eq!(
        expected,
        "{k: 9}\n9\nOk(9)\ntrue\n{k: 9}\n{k: v}\n{k: 9}\n{k: 1}\n",
        "Map<Text, Json> 的解释器基准变了"
    );
    run_three_way("map-of-json", MAP_OF_JSON_WITHOUT_ANNOTATION);
}
/// `comptime` 的缓存单位 = **源码位置**（ADR 0036 D1）。
///
/// 两个方向都要钉：
/// - **宏展开出的副本共享**：同一个 `comptime` 被宏调用两次，只求值一次，
///   两个调用点读到同一个值（`1 / 1 / 1` 而不是 `1 / 2 / 2`）；
/// - **两处源码书写不共享**：即使文本逐字相同，也各求值一次。
///
/// 这条曾是「两个后端一起错」：`cache_id` 按遇到顺序自增，宏副本各得一个 id；
/// C 侧的槽还额外是语句表达式里的 `static`（每个出现位置一个对象），即使 id
/// 相同也是两个对象。两处都修完才有 `1 / 1 / 1`。
const COMPTIME_CACHE_UNIT: &str = r#"var n = 0

macro m() {
    comptime { n = n + 1; n }
}

fn f() -> Integer {
    comptime { n = n + 1; n }
}

print($$m()$$)
print($$m()$$)
for i, x in [1, 2] {
    print(comptime { n = n + 1; n })
}
print(f())
print(f())

// 两处源码书写：各求值一次，不共享
print(comptime { n = n + 1; n })
print(comptime { n = n + 1; n })
print(n)
"#;

#[test]
fn comptime_cache_unit_is_the_source_position() {
    let expected = henosis::eval::run(COMPTIME_CACHE_UNIT).expect("解释器执行失败");
    assert_eq!(
        expected,
        // 宏副本 1/1（n=1）；循环同一节点 2/2（n=2）；函数内同一节点 3/3（n=3）；
        // 两处独立书写 4/5（各求值一次，n=5）。
        "1\n1\n2\n2\n3\n3\n4\n5\n5\n",
        "comptime 缓存单位的解释器基准变了（宏副本/循环/函数调用共享，两处书写不共享）"
    );
    run_three_way("comptime-cache-unit", COMPTIME_CACHE_UNIT);
}
/// 顶层绑定的文本列表与容器槽的重新赋值。
///
/// 三处曾是 C 侧独有的硬编译错误（LLVM 一直能跑）：
/// - 顶层 `let xs = [s]` / `var xs = [s]`：生成 `hi_ilist xs = … hi_slist …`；
/// - `var xs = ["a"]` 之后 `xs = [s]`：声明对，但赋值把 `slot_types` 重写成
///   `hi_ilist`，打印选成 `hi_print_ilist`。
///
/// 两条规则：①容器槽的**存储类型**不被赋值改写（`slot_kinds` 管标量值语义，
/// 两者不是一回事）；②顶层没有注解时，`GlobalVar.ty` 已被 `lower` 用
/// `literal_init_ty` 补成 `List(Int)`，与用户真写 `List<Integer>` 同形——所以
/// 不能靠「ty 是不是 Unknown」判注解，改成「声明类型 vs 发射形态对账」，对不上
/// 才当它是补出来的。用户真写矛盾注解会被 checker 先拒（本用例第三条钉这个）。
const TOP_LEVEL_LIST_BINDING: &str = r#"
let s = "hi"
let xs = [s]
print(xs)
print(xs.length)

var t = "a"
var ys = [t]
print(ys)

let n = 2
let ints = [n]
print(ints)

let literals = ["a", "b"]
print(literals)
"#;

#[test]
fn top_level_list_binding_runs_three_way() {
    let expected = henosis::eval::run(TOP_LEVEL_LIST_BINDING).expect("解释器执行失败");
    assert_eq!(expected, "[hi]\n1\n[a]\n[2]\n[a, b]\n", "顶层列表绑定的解释器基准变了");
    run_three_way("top-level-list-binding", TOP_LEVEL_LIST_BINDING);
}

/// 容器槽的重新赋值不改变存储类型；标量槽的「当前值语义」照旧跟着赋值走。
const CONTAINER_SLOT_REASSIGN: &str = r#"fn main() {
    var xs = ["a"]
    let s = "hi"
    xs = [s]
    print(xs)
    print(xs.length)
    var ints = [1]
    ints = [2, 3]
    print(ints)
    var c = false
    c = 5
    print(c)
}"#;

#[test]
fn container_slot_reassignment_keeps_its_storage_type() {
    let expected = henosis::eval::run(CONTAINER_SLOT_REASSIGN).expect("解释器执行失败");
    assert_eq!(expected, "[hi]\n1\n[2, 3]\n5\n", "容器槽重新赋值的解释器基准变了");
    run_three_way("container-slot-reassign", CONTAINER_SLOT_REASSIGN);
}
/// `Json.of(列表)`：`%hi_ilist`（整数）与 `%hi_slist`（文本）两种列表转 JSON 数组。
///
/// 这是「文档承诺、C 能跑、LLVM 不行」清单上的最后一个成员。C 侧用
/// `hi_json_new_array(len)` + `for` 循环 `hi_json_array_set`；LLVM 侧原来在
/// `build_json_tree` 的 match 里**根本没有列表分支**，直接落到最后的 `other =>` 报错
/// ——所以「缺循环构树」这个说法指的是缺一段发循环的代码，不是难。
///
/// 只覆盖 C 侧也认的两种列表：`%hi_vlist` / `%hi_rlist` / `%hi_entries` 在 C 侧同样
/// 报错，LLVM 单方面接受会变成「C 编不过、LLVM 编得过」的三路分叉，比两边都不行更糟。
const JSON_OF_LIST: &str = r#"fn main() {
    print(Json.of([1, 2, 3]))
    print(Json.of([]))
    print(Json.of([1]))
    print(Json.of(["a", "b"]))
    print(Json.of([1, 2]) == Json.of([1, 2]))
    print(Json.of([1, 2]) == Json.of([2, 1]))
    print(Json.stringify(Json.of([1, 2])))
    print(Json.of(1))
    print(Json.of("x"))
    print(Json.of(null))
}
"#;

#[test]
fn json_of_list_runs_three_way() {
    let expected = henosis::eval::run(JSON_OF_LIST).expect("解释器执行失败");
    assert_eq!(
        expected,
        "[1, 2, 3]\n[]\n[1]\n[a, b]\ntrue\nfalse\nOk([1,2])\n1\nx\nnull\n",
        "Json.of(列表) 的解释器基准变了"
    );
    run_three_way("json-of-list", JSON_OF_LIST);
}

/// `Json == Json` / `!=` 是**深比较**，不是指针比较。
///
/// 解释器比的是 `Value::Json(Rc<Json>)` 的 `PartialEq`，`Rc` 比被指向的值——
/// 所以语言层语义就是「JSON 树相等」。这条用例的来历是一次**静默错值**：
/// C 后端把两个句柄按指针比，`Json.of(1) == Json.of(1)` 印 `false`
/// （能编译、值错），LLVM 则直接报 `不支持的类型转换：%hi_json* -> i64`。
///
/// 空指针两态必须分开钉：两侧都缺席 = 相等（`Value::Null == Value::Null`），
/// 一侧缺席 ≠ 相等。`rt_json_equal` 对空指针一律返回 0，只靠它会把
/// 「都缺席」错成 false——所以生成侧先用指针同一性短路。
const JSON_EQUALITY: &str = r##"record R {
    a: Integer
}

let p = Json.parse(r#"{"a":1}"#)
let q = Json.parse(r#"{"a":1}"#)
switch p {
    Ok(x) => {
        switch q {
            Ok(y) => {
                print(x == y)
                print(x != y)
                print(Json.equal(x, y))
            }
            Err(e) => print("bad")
        }
    }
    Err(e) => print("bad")
}
print(Json.of(1) == Json.of(1))
print(Json.of(1) == Json.of(2))
print(Json.of(1) != Json.of(2))
print(Json.of("a") == Json.of("a"))
print(Json.of(null) == Json.of(null))
print(Json.of(true) == Json.of(true))
print(Json.of(1) == 1)
"##;

#[test]
fn json_equality_is_deep_and_runs_three_way() {
    let expected = henosis::eval::run(JSON_EQUALITY).expect("解释器执行失败");
    assert_eq!(
        expected,
        "true\nfalse\ntrue\ntrue\nfalse\ntrue\ntrue\ntrue\ntrue\nfalse\n",
        "Json 相等的解释器基准变了（它必须与 Json.equal 一致）"
    );
    run_three_way("json-equality", JSON_EQUALITY);
}

/// `Json?` 的两个缺席判定：都缺席 = 相等，一侧缺席 ≠ 相等。
///
/// 单列一条是因为它不走 `hi_json_equal_value`（两侧都可能是空指针），
/// 而是靠生成侧的先短路：只把两侧的「真节点」交给运行时。
#[test]
fn nullable_json_equality_distinguishes_absence_from_a_null_node() {
    let src = r##"let r = Json.parse(r#"{"a":1,"n":null}"#)
switch r {
    Ok(t) => {
        let missing1 = t.at("/missing")
        let missing2 = t.at("/other")
        print(missing1 == missing2)
        let present1 = t.at("/a")
        let present2 = t.at("/a")
        print(present1 == present2)
        let node = t.at("/n")
        print(missing1 == node)
    }
    Err(e) => print("bad")
}
"##;
    let expected = henosis::eval::run(src).expect("解释器执行失败");
    assert_eq!(expected, "true\ntrue\nfalse\n", "Json? 相等的解释器基准变了");
    run_three_way("nullable-json-equality", src);
}

/// `Json` 值进字符串插值：三路一致。
///
/// 两侧的**分派形状不同**，这条用例同时钉住：C 有两张表（值位置 + print 位置），
/// 漏一张会掉进 `_ => hi_print_int` 印出指针低位；LLVM 只有一张 `fmt_append`，
/// 但它的 print 位置同样要求插值先求值成 `i8*`。两边都必须走
/// `hi_json_display_text`（与 `print(Json)` 共用 `rt_json_display`），
/// 否则会出现「能编译、文本不同」。
const JSON_INTERPOLATION: &str = r#"record R {
    a: Integer
}

let j = Json.of(42)
let t = Json.of("x")
let n = Json.of(null)
let r = Json.of(R(a: 1))

print("j={j} t={t} n={n}")
let s = "s={j}"
print(s)
print("r={r}")
print(j)
"#;

#[test]
fn json_interpolation_runs_three_way() {
    let expected = henosis::eval::run(JSON_INTERPOLATION).expect("解释器执行失败");
    assert_eq!(
        expected, "j=42 t=x n=null\ns=42\nr={a: 1}\n42\n",
        "Json 插值的解释器基准变了"
    );
    run_three_way("json-interpolation", JSON_INTERPOLATION);
}

/// 记录 / 列表主语的 `switch`：C 一直能跑，LLVM 的「被匹配值类型」白名单
/// 只认标量，于是同一份程序在 LLVM 侧报错。修法是让聚合主语走**落槽 + 整体
/// 绑定**的新路径（形状与 result / text 主语同一条），而不是扩白名单。
///
/// 覆盖四点：记录主语 `_`、记录主语绑定后取字段、列表主语绑定后取长度、
/// 表达式位置的列表主语（走 `emit_match_value` 而不是 `emit_switch`）。
const AGGREGATE_SUBJECT_SWITCH: &str = r#"record Point {
    x: Integer
    y: Integer
}

fn kind(p: Point) -> Text {
    switch p {
        _ => "any"
    }
}

fn getx(p: Point) -> Integer {
    switch p {
        q => q.x
    }
}

fn size(xs: List<Integer>) -> Integer {
    switch xs {
        ys => ys.length
    }
}

print(kind(Point(x: 1, y: 2)))
print(getx(Point(x: 5, y: 6)))
print(size([1, 2, 3]))
print(switch [9, 8] { zs => zs.length })
"#;

#[test]
fn aggregate_subject_switch_runs_three_way() {
    let expected = henosis::eval::run(AGGREGATE_SUBJECT_SWITCH).expect("解释器执行失败");
    assert_eq!(expected, "any\n5\n3\n2\n", "聚合主语的 switch 解释器基准变了");
    run_three_way("aggregate-subject-switch", AGGREGATE_SUBJECT_SWITCH);
}

/// `Json.of(null)` 与可空 `Json`（`j.at(path) -> Json?`）。
///
/// 两件事在同一份程序里钉，因为它们的**表示**互相依赖：
/// - `Literal(Null)` 在 MIR 里不带类型（`ir.rs` 的 `Literal::Null` 只是空变体），
///   `Json.of(null)` 靠**调用点特化**落到 `hi_json_null_value()`（真节点）；
/// - `Json?` 的缺席在原生侧用**空指针**承载，与那个真节点是两件事：
///   `t.at("/zz")`（不存在）`is null` 为真，`t.at("/n")`（JSON null 值）为假。
///
/// 两者打印都成 `null`——所以判据必须同时看 `is null` 的结果，只看 print
/// 会漏掉「把缺席与 JSON null 合并成一个表示」这类错。
const JSON_NULL_AND_OPTIONAL_AT: &str = r##"fn main() {
    print(Json.of(null))
    print(Json.stringify(Json.of(null)))
    print(Json.of(0))
    let r = Json.parse(r#"{"a":1,"b":{"c":2},"n":null,"list":[7,8]}"#)
    switch r {
        Ok(t) => {
            print(t.at("/a") ?? Json.Constants.Null)
            print(t.at("/b/c") ?? Json.Constants.Null)
            print(t.at("/zz") ?? Json.of("fallback"))
            print(t.at("/list/1") ?? Json.Constants.Null)
            print(t.at("/zz"))
            print(t.at("/n"))
            let x = t.at("/zz")
            if x is null { print("none") } else { print("some") }
            let y = t.at("/n")
            if y is null { print("none") } else { print("some") }
        }
        Err(e) => print("bad json")
    }
}
"##;

#[test]
fn json_null_and_optional_at_run_three_way() {
    let expected = henosis::eval::run(JSON_NULL_AND_OPTIONAL_AT).expect("解释器执行失败");
    assert_eq!(
        expected,
        "null\nOk(null)\n0\n1\n2\nfallback\n8\nnull\nnull\nnone\nsome\n",
        "Json.of(null) / j.at 的解释器基准变了"
    );
    run_three_way("json-null-and-at", JSON_NULL_AND_OPTIONAL_AT);
}

/// `Header.with` / `Header.set` 的头名按 0030 D4.2 存 ASCII 小写（解释器
/// `net.rs` 的 `to_ascii_lowercase`）；原生 `hi_header_make_entry` 曾把 `name`
/// 原样存下来，C / LLVM 的 `print(h.entries)` 打出大写，和解释器静默不一致
/// （parity 基线 `hdr/p4`、`hdr/p5`）。
///
/// 同一个用例还要钉住两条路径的语义差别：`with`/`set` 的入参头名归一为 ASCII
/// 小写；直接构造 `HeaderEntry(name: ...)` 不过 `with`/`set`，三路都保留调用者原样。
const HEADER_NAME_CASE: &str = r#"let h = Header().with("X-Mixed-Case", "1").with("Y", "2").with("x-MIXED-case", "3")
print(h)
print(h.entries)
print(h.length)
print(h.get("X-MIXED-CASE"))
print(h.getAll("x-Mixed-Case"))
let s = h.set("Y", "two")
print(s.entries)
let e = HeaderEntry(name: "X-Direct", value: "v")
print(e)
print(e.name)
print(Header(entries: [HeaderEntry(name: "X-Inline", value: "w")]))
"#;

#[test]
fn header_name_case_matches_interpreter_three_way() {
    let expected = henosis::eval::run(HEADER_NAME_CASE).expect("解释器执行失败");
    assert_eq!(
        expected,
        concat!(
            "Header { entries: [HeaderEntry { name: x-mixed-case, value: 1 }, HeaderEntry { name: y, value: 2 }, HeaderEntry { name: x-mixed-case, value: 3 }] }\n",
            "[HeaderEntry { name: x-mixed-case, value: 1 }, HeaderEntry { name: y, value: 2 }, HeaderEntry { name: x-mixed-case, value: 3 }]\n",
            "3\n",
            "1\n",
            "[1, 3]\n",
            "[HeaderEntry { name: x-mixed-case, value: 1 }, HeaderEntry { name: y, value: two }, HeaderEntry { name: x-mixed-case, value: 3 }]\n",
            "HeaderEntry { name: X-Direct, value: v }\n",
            "X-Direct\n",
            "Header { entries: [HeaderEntry { name: X-Inline, value: w }] }\n",
        ),
        "Header 头名大小写解释器基准变了"
    );
    run_three_way("header-name-case", HEADER_NAME_CASE);
}

/// 内建 net 记录构造器（Request / Response / Tls / NetError）的 **all-null** 三路验收
/// （#27 Option B；parity 基线 `hdr/q1`）。缺字段是语言层 null（解释器
/// `net::construct` 的 unwrap_or(Value::Null)），C / LLVM 用可空聚合逐字段表达。
const NET_CONSTRUCTORS_ALL_NULL: &str = r#"print(HeaderEntry())
print(HeaderEntry(name: "a"))
print(Header())
print(Tls())
print(Response())
print(Request())
print(NetError())
"#;

#[test]
fn net_record_constructors_all_null_run_three_way() {
    let expected = henosis::eval::run(NET_CONSTRUCTORS_ALL_NULL).expect("解释器执行失败");
    assert_eq!(
        expected,
        concat!(
            "HeaderEntry { name: null, value: null }\n",
            "HeaderEntry { name: a, value: null }\n",
            "Header { entries: [] }\n",
            "Tls { verify: null, roots: null, serverName: null }\n",
            "Response { status: null, headers: null, url: null, body: null, bodyBytes: null }\n",
            "Request { url: null, method: null, headers: null, body: null, bodyBytes: null, timeout: null, tls: null, followRedirects: null }\n",
            "NetError { kind: null, url: null, status: null, detail: null }\n",
        ),
        "内建 net 记录 all-null 的解释器基准变了"
    );
    run_three_way("net-constructors-all-null", NET_CONSTRUCTORS_ALL_NULL);
}

/// `Tls` 的合法非空字段、相等、判空与 `??`（0030 D6 / D8 的 P2 三路承诺）。
const NET_TLS_FIELDS: &str = r#"let t = Tls(verify: .system, roots: ["ca.pem", "extra.pem"], serverName: "example.com")
print(t)
print(t.verify)
print(t.roots)
print(t.serverName)
print(t == Tls(verify: .system, roots: ["ca.pem", "extra.pem"], serverName: "example.com"))
print(t == Tls())
print(Tls() == Tls())
print(Tls(roots: []))
let empty = Tls()
print(empty.serverName == null)
print(empty.verify is null)
let pinned = Tls(verify: .pinned)
let roots = pinned.roots ?? ["none"]
print(roots)
print(Tls(serverName: "example.com", verify: .system))
"#;

#[test]
fn net_tls_constructor_fields_run_three_way() {
    let expected = henosis::eval::run(NET_TLS_FIELDS).expect("解释器执行失败");
    assert_eq!(
        expected,
        concat!(
            "Tls { verify: system, roots: [ca.pem, extra.pem], serverName: example.com }\n",
            "system\n",
            "[ca.pem, extra.pem]\n",
            "example.com\n",
            "true\n",
            "false\n",
            "true\n",
            "Tls { verify: null, roots: [], serverName: null }\n",
            "true\n",
            "true\n",
            "[none]\n",
            "Tls { verify: system, roots: null, serverName: example.com }\n",
        ),
        "Tls 构造字段的解释器基准变了"
    );
    run_three_way("net-tls-fields", NET_TLS_FIELDS);
}

/// `Response` 的合法非空字段、字段读取、相等、判空与命名实参乱序。
const NET_RESPONSE_FIELDS: &str = r#"switch Url.parse("http://example.com/a?x=1") {
    Ok(u) => {
        let r = Response(status: 200, headers: Header().with("A", "b"), url: u, body: "ok", bodyBytes: [111, 107])
        print(r)
        print(r.status)
        print(r.headers)
        print(r.url)
        print(r.body)
        print(r.bodyBytes)
        print(r == Response(status: 200, headers: Header().with("A", "b"), url: u, body: "ok", bodyBytes: [111, 107]))
        print(r == Response())
        let empty = Response()
        print(empty.status == null)
        print(empty.headers == null)
        print(empty == Response())
        print(r.status ?? 0)
        print(Response(body: "teapot", status: 418))
    }
    Err(e) => print(e)
}
"#;

#[test]
fn net_response_constructor_fields_run_three_way() {
    let expected = henosis::eval::run(NET_RESPONSE_FIELDS).expect("解释器执行失败");
    assert_eq!(
        expected,
        concat!(
            "Response { status: 200, headers: Header { entries: [HeaderEntry { name: a, value: b }] }, url: Url { scheme: http, userinfo: null, host: example.com, port: null, path: /a, query: x=1, fragment: null }, body: ok, bodyBytes: [111, 107] }\n",
            "200\n",
            "Header { entries: [HeaderEntry { name: a, value: b }] }\n",
            "Url { scheme: http, userinfo: null, host: example.com, port: null, path: /a, query: x=1, fragment: null }\n",
            "ok\n",
            "[111, 107]\n",
            "true\n",
            "false\n",
            "true\n",
            "true\n",
            "true\n",
            "200\n",
            "Response { status: 418, headers: null, url: null, body: teapot, bodyBytes: null }\n",
        ),
        "Response 构造字段的解释器基准变了"
    );
    run_three_way("net-response-fields", NET_RESPONSE_FIELDS);
}

/// `Request` 的合法非空字段（含 `List<Byte>` / `Duration` / 嵌套 `Tls`）、
/// 字段读取、相等、判空，以及命名实参乱序。
const NET_REQUEST_FIELDS: &str = r#"switch Url.parse("http://example.com/a?x=1") {
    Ok(u) => {
        let req = Request(url: u, method: .post, headers: Header().with("Content-Type", "text/plain"), body: "hi", bodyBytes: [104, 105], timeout: Duration.seconds(5), tls: Tls(verify: .system, serverName: "example.com"), followRedirects: false)
        print(req)
        print(req.url)
        print(req.method)
        print(req.headers)
        print(req.body)
        print(req.bodyBytes)
        print(req.timeout)
        print(req.tls)
        print(req.followRedirects)
        print(req == Request(url: u, method: .post, headers: Header().with("Content-Type", "text/plain"), body: "hi", bodyBytes: [104, 105], timeout: Duration.seconds(5), tls: Tls(verify: .system, serverName: "example.com"), followRedirects: false))
        let empty = Request()
        print(empty == Request())
        print(empty.tls == null)
        print(empty.timeout == null)
        print(empty.followRedirects == null)
        print(Request(followRedirects: true, method: .delete, body: "bye", url: u))
    }
    Err(e) => print(e)
}
"#;

#[test]
fn net_request_constructor_fields_run_three_way() {
    let expected = henosis::eval::run(NET_REQUEST_FIELDS).expect("解释器执行失败");
    assert_eq!(
        expected,
        concat!(
            "Request { url: Url { scheme: http, userinfo: null, host: example.com, port: null, path: /a, query: x=1, fragment: null }, method: post, headers: Header { entries: [HeaderEntry { name: content-type, value: text/plain }] }, body: hi, bodyBytes: [104, 105], timeout: Duration { millis: 5000 }, tls: Tls { verify: system, roots: null, serverName: example.com }, followRedirects: false }\n",
            "Url { scheme: http, userinfo: null, host: example.com, port: null, path: /a, query: x=1, fragment: null }\n",
            "post\n",
            "Header { entries: [HeaderEntry { name: content-type, value: text/plain }] }\n",
            "hi\n",
            "[104, 105]\n",
            "Duration { millis: 5000 }\n",
            "Tls { verify: system, roots: null, serverName: example.com }\n",
            "false\n",
            "true\n",
            "true\n",
            "true\n",
            "true\n",
            "true\n",
            "Request { url: Url { scheme: http, userinfo: null, host: example.com, port: null, path: /a, query: x=1, fragment: null }, method: delete, headers: null, body: bye, bodyBytes: null, timeout: null, tls: null, followRedirects: true }\n",
        ),
        "Request 构造字段的解释器基准变了"
    );
    run_three_way("net-request-fields", NET_REQUEST_FIELDS);
}

/// `NetError(...)` 字面构造（#27 q1 的最后一行）：走既有 `hi_net_error*` 句柄。
const NET_ERROR_LITERAL: &str = r#"let e = NetError(kind: .dns, url: "u", status: 3, detail: "d")
print(e)
print(e.kind)
print(e.url)
print(e.status)
print(e.message())
print(NetError())
"#;

#[test]
fn net_error_literal_constructor_run_three_way() {
    let expected = henosis::eval::run(NET_ERROR_LITERAL).expect("解释器执行失败");
    assert_eq!(
        expected,
        concat!(
            "NetError { kind: dns, url: u, status: 3, detail: d }\n",
            "dns\n",
            "u\n",
            "3\n",
            "d\n",
            "NetError { kind: null, url: null, status: null, detail: null }\n",
        ),
        "NetError 字面构造的解释器基准变了"
    );
    run_three_way("net-error-literal", NET_ERROR_LITERAL);
}

/// 运行期 NULL 的 Text 装进 `T?` 必须仍是 null（net-review F1）：`HeaderEntry()`
/// 的 name/value 是 NULL，包 `hi_opt_str` 时 `has` 必须按指针判。
const NET_PRESENT_NULL_TEXT: &str = r#"let h = HeaderEntry()
let t = Tls(verify: h.name, serverName: h.value)
print(t)
print(t == Tls())
print(t.verify == null)
print(t.verify is null)
print(t.verify ?? "fallback")
let r = Request(body: h.name, method: h.value)
print(r)
print(r == Request())
print(r.body == null)
print(r.body ?? "fb")
let rt = Request(tls: Tls(verify: h.name, serverName: h.value))
print(rt.tls)
"#;

#[test]
fn net_present_null_text_stays_null_run_three_way() {
    let expected = henosis::eval::run(NET_PRESENT_NULL_TEXT).expect("解释器执行失败");
    assert_eq!(
        expected,
        concat!(
            "Tls { verify: null, roots: null, serverName: null }\n",
            "true\n",
            "true\n",
            "true\n",
            "fallback\n",
            "Request { url: null, method: null, headers: null, body: null, bodyBytes: null, timeout: null, tls: null, followRedirects: null }\n",
            "true\n",
            "true\n",
            "fb\n",
            "Tls { verify: null, roots: null, serverName: null }\n",
        ),
        "present-null Text 的解释器基准变了"
    );
    run_three_way("net-present-null-text", NET_PRESENT_NULL_TEXT);
}

/// 新四类可空聚合（url / header / tls / duration）的 `??` 与 `is null`
/// （net-review F2）。直接 print `??` 结果、也 print 绑定后的结果。
const NET_OPTIONAL_COALESCE_NEW: &str = r#"switch Url.parse("http://example.com/a?x=1") {
  Ok(u) => {
    let e = Request()
    let fu = e.url ?? u
    print(fu)
    let fh = e.headers ?? Header().with("A", "b")
    print(fh)
    let ft = e.tls ?? Tls(serverName: "x")
    print(ft)
    let fd = e.timeout ?? Duration.seconds(5)
    print(fd)
    let r = Request(url: u, headers: Header().with("A", "b"), timeout: Duration.seconds(2), tls: Tls(verify: .system))
    print(r.url ?? u)
    print(r.headers ?? Header())
    print(r.tls ?? Tls())
    print(r.timeout ?? Duration.seconds(9))
    print(e.url is null)
    print(e.headers is null)
    print(e.tls is null)
    print(e.timeout is null)
  }
  Err(err) => print(err)
}
"#;

#[test]
fn net_optional_coalesce_new_aggregates_run_three_way() {
    let expected = henosis::eval::run(NET_OPTIONAL_COALESCE_NEW).expect("解释器执行失败");
    assert_eq!(
        expected,
        concat!(
            "Url { scheme: http, userinfo: null, host: example.com, port: null, path: /a, query: x=1, fragment: null }\n",
            "Header { entries: [HeaderEntry { name: a, value: b }] }\n",
            "Tls { verify: null, roots: null, serverName: x }\n",
            "Duration { millis: 5000 }\n",
            "Url { scheme: http, userinfo: null, host: example.com, port: null, path: /a, query: x=1, fragment: null }\n",
            "Header { entries: [HeaderEntry { name: a, value: b }] }\n",
            "Tls { verify: system, roots: null, serverName: null }\n",
            "Duration { millis: 2000 }\n",
            "true\n",
            "true\n",
            "true\n",
            "true\n",
        ),
        "新可空聚合 ?? / is null 的解释器基准变了"
    );
    run_three_way("net-optional-coalesce-new", NET_OPTIONAL_COALESCE_NEW);
}

/// `NetError` 字面量的结构相等（net-review F3）：C 不能只比指针，LLVM 不能
/// 把 `%hi_net_error*` promote 成 i64。
const NET_ERROR_LITERAL_EQUALITY: &str = r#"let a = NetError(kind: .dns, url: "u", status: 3, detail: "d")
let b = NetError(kind: .dns, url: "u", status: 3, detail: "d")
print(a == a)
print(a == b)
print(NetError() == NetError())
print(a.detail)
print(NetError(kind: .dns).kind)
"#;

#[test]
fn net_error_literal_equality_run_three_way() {
    let expected = henosis::eval::run(NET_ERROR_LITERAL_EQUALITY).expect("解释器执行失败");
    assert_eq!(expected, "true\ntrue\ntrue\nd\ndns\n", "NetError 相等的解释器基准变了");
    run_three_way("net-error-equality", NET_ERROR_LITERAL_EQUALITY);
}

/// **只把内建 net 记录当类型用**（不构造）：C 不能静默降成 hi_int，LLVM 必须
/// 发出 `%Request` 定义（net-review F4）。
const NET_TYPE_ONLY_REQUEST: &str = r#"fn takes(r: Request) -> Integer => 1
print(1)
"#;

#[test]
fn net_type_only_request_run_three_way() {
    let expected = henosis::eval::run(NET_TYPE_ONLY_REQUEST).expect("解释器执行失败");
    assert_eq!(expected, "1\n", "仅类型使用 Request 的解释器基准变了");
    run_three_way("net-type-only-request", NET_TYPE_ONLY_REQUEST);
}

/// 构造器实参的边角语义：HeaderEntry 乱序、位置实参丢弃、重复命名取第一个、
/// 内建构造器优先于同名闭包（net-review F5 / 覆盖表）。
const NET_CONSTRUCTOR_ARGUMENT_EDGES: &str = r#"print(HeaderEntry(value: "v", name: "n"))
print(HeaderEntry(value: "v", name: "n") == HeaderEntry(name: "n", value: "v"))
print(Tls(.system))
print(HeaderEntry("a", "b"))
print(Tls(.pinned, serverName: "x"))
let Tls = (x) => x + 1
print(Tls(41))
let Request = (x) => x * 2
print(Request(21))
let HeaderEntry = (x) => x - 1
print(HeaderEntry(42))
"#;

#[test]
fn net_constructor_argument_edges_run_three_way() {
    let expected = henosis::eval::run(NET_CONSTRUCTOR_ARGUMENT_EDGES).expect("解释器执行失败");
    assert_eq!(
        expected,
        concat!(
            "HeaderEntry { name: n, value: v }\n",
            "true\n",
            "Tls { verify: null, roots: null, serverName: null }\n",
            "HeaderEntry { name: null, value: null }\n",
            "Tls { verify: null, roots: null, serverName: x }\n",
            "Tls { verify: null, roots: null, serverName: null }\n",
            "Request { url: null, method: null, headers: null, body: null, bodyBytes: null, timeout: null, tls: null, followRedirects: null }\n",
            "HeaderEntry { name: null, value: null }\n",
        ),
        "构造器实参边角语义的解释器基准变了"
    );
    run_three_way("net-constructor-argument-edges", NET_CONSTRUCTOR_ARGUMENT_EDGES);
}

/// 命名实参的**求值顺序**必须按源码文本顺序（ADR 0028；net-review B1）。
/// 字段序只决定装配顺序，不能把副作用顺序一起重排。
const NET_NAMED_ARGUMENT_EVALUATION_ORDER: &str = r#"var n = 0
fn next() -> Text {
  n += 1
  if n == 1 then "first" else "second"
}
print(Tls(serverName: next(), verify: next()))
print(n)
n = 0
print(HeaderEntry(value: next(), name: next()))
print(n)
"#;

#[test]
fn net_named_argument_evaluation_order_run_three_way() {
    let expected = henosis::eval::run(NET_NAMED_ARGUMENT_EVALUATION_ORDER).expect("解释器执行失败");
    assert_eq!(
        expected,
        concat!(
            "Tls { verify: second, roots: null, serverName: first }\n",
            "2\n",
            "HeaderEntry { name: second, value: first }\n",
            "2\n",
        ),
        "命名实参求值顺序的解释器基准变了"
    );
    run_three_way(
        "net-named-argument-order",
        NET_NAMED_ARGUMENT_EVALUATION_ORDER,
    );
}

/// 重复命名实参：**三路统一拒绝**（net-review B2），不再「全部求值取第一个」。
const NET_DUPLICATE_NAMED_ARGS: &str = r#"print(Tls(verify: .system, verify: .pinned))
print(HeaderEntry(name: "a", name: "b"))
"#;

#[test]
fn net_duplicate_named_args_rejected_everywhere() {
    let error = henosis::eval::run(NET_DUPLICATE_NAMED_ARGS).expect_err("解释器必须拒绝重复命名实参");
    assert!(
        error.message.contains("被赋值了两次"),
        "解释器拒绝理由不对：{}",
        error.message
    );
    for flavor in ["c", "llvm"] {
        let out_dir = common::ScratchDir::new("native-parity-net-dup");
        let src_path = out_dir.join(format!("net-dup-{flavor}.henosis"));
        fs::write(&src_path, NET_DUPLICATE_NAMED_ARGS).unwrap();
        let exe = out_dir.join(format!("net-dup-{flavor}{}", std::env::consts::EXE_SUFFIX));
        let mut command = Command::new(env!("CARGO_BIN_EXE_henosis"));
        command
            .arg("build")
            .arg(&src_path)
            .arg(format!("--out={}", exe.display()));
        if flavor == "llvm" {
            command.arg(format!(
                "--emit-llvm={}",
                out_dir.join("net-dup.ll").display()
            ));
        }
        let build = command.output().unwrap();
        assert!(
            !build.status.success(),
            "{flavor}: 重复命名实参本应在编译期拒绝，却构建成功"
        );
        let stderr = String::from_utf8_lossy(&build.stderr);
        assert!(
            stderr.contains("被赋值了两次"),
            "{flavor}: 拒绝理由没说到点上：{stderr}"
        );
    }
}

/// 用户 class 占用了 Header / Tls 名字时，内建 net 记录改用内部保留类型名，
/// 纯非 net 程序与 print(Request()) 都不能再触发未知/unsized 类型（net-review B3）。
const NET_USER_CLASS_NAME_COLLISION: &str = r#"class Header {
  fn label() -> Text => "ui"
}
class Tls {
  fn label() -> Text => "ui"
}
print(Header().label())
print(Tls().label())
print(Request())
"#;

#[test]
fn net_user_class_name_collision_run_three_way() {
    let expected = henosis::eval::run(NET_USER_CLASS_NAME_COLLISION).expect("解释器执行失败");
    assert_eq!(
        expected,
        concat!(
            "ui\n",
            "ui\n",
            "Request { url: null, method: null, headers: null, body: null, bodyBytes: null, timeout: null, tls: null, followRedirects: null }\n",
        ),
        "用户 class 同名场景的解释器基准变了"
    );
    run_three_way("net-user-class-name", NET_USER_CLASS_NAME_COLLISION);
}

/// 用户 interface 占用 Header 名字时同样不能与内建 net 类型撞名（net-review B3）。
const NET_USER_INTERFACE_NAME_COLLISION: &str = r#"interface Header {
  fn label() -> Text
}
class H implements Header {
  fn label() -> Text => "ui"
}
print(H().label())
print(Tls())
"#;

#[test]
fn net_user_interface_name_collision_run_three_way() {
    let expected = henosis::eval::run(NET_USER_INTERFACE_NAME_COLLISION).expect("解释器执行失败");
    assert_eq!(
        expected,
        concat!(
            "ui\n",
            "Tls { verify: null, roots: null, serverName: null }\n",
        ),
        "用户 interface 同名场景的解释器基准变了"
    );
    run_three_way(
        "net-user-interface-name",
        NET_USER_INTERFACE_NAME_COLLISION,
    );
}

/// 用户声明同名 **record** Header：内建 net 用保留类型名，Request()/Response() 的
/// headers 仍必须是 null（不能丢失可空性；net-review B4）。
const NET_USER_RECORD_HEADER_COLLISION: &str = r#"record Header {
  label: Text
}
print(Request())
print(Response())
let r = Request()
print(r.headers == null)
print(r == Request())
print(Header(label: "x"))
"#;

#[test]
fn net_user_record_header_collision_run_three_way() {
    let expected = henosis::eval::run(NET_USER_RECORD_HEADER_COLLISION).expect("解释器执行失败");
    assert_eq!(
        expected,
        concat!(
            "Request { url: null, method: null, headers: null, body: null, bodyBytes: null, timeout: null, tls: null, followRedirects: null }\n",
            "Response { status: null, headers: null, url: null, body: null, bodyBytes: null }\n",
            "true\n",
            "true\n",
            "Header { label: x }\n",
        ),
        "record Header 同名场景的解释器基准变了"
    );
    run_three_way(
        "net-user-record-header",
        NET_USER_RECORD_HEADER_COLLISION,
    );
}

/// 用户声明同名 **record** Tls：Request() 的 tls 仍是 null（net-review B4）。
const NET_USER_RECORD_TLS_COLLISION: &str = r#"record Tls {
  label: Text
}
print(Request())
print(Tls(label: "x"))
"#;

#[test]
fn net_user_record_tls_collision_run_three_way() {
    let expected = henosis::eval::run(NET_USER_RECORD_TLS_COLLISION).expect("解释器执行失败");
    assert_eq!(
        expected,
        concat!(
            "Request { url: null, method: null, headers: null, body: null, bodyBytes: null, timeout: null, tls: null, followRedirects: null }\n",
            "Tls { label: x }\n",
        ),
        "record Tls 同名场景的解释器基准变了"
    );
    run_three_way("net-user-record-tls", NET_USER_RECORD_TLS_COLLISION);
}

/// 内联列表字面量里的 `HeaderEntry(...)`（net-integration k2/p8 回归）：
/// 布局预扫描必须先于 list_kind 分类，否则列表会落到 ListKind::Ints → C 编译失败。
const NET_HEADER_INLINE_ENTRIES_LIST: &str = r#"let h = Header(entries: [HeaderEntry(name: "x", value: "1")])
print(h.entries)
print(h.length)
print(Header(entries: [HeaderEntry(name: "a", value: "b")]))
"#;

#[test]
fn net_header_inline_entries_list_run_three_way() {
    let expected = henosis::eval::run(NET_HEADER_INLINE_ENTRIES_LIST).expect("解释器执行失败");
    assert_eq!(
        expected,
        concat!(
            "[HeaderEntry { name: x, value: 1 }]\n",
            "1\n",
            "Header { entries: [HeaderEntry { name: a, value: b }] }\n",
        ),
        "内联 HeaderEntry 列表的解释器基准变了"
    );
    run_three_way(
        "net-header-inline-entries-list",
        NET_HEADER_INLINE_ENTRIES_LIST,
    );
}

/// `List<List<T>>`（parity 基线 `matrix/m03-list-of-lists`）的三路回归。
///
/// 背景：两个原生后端都没有「列表的列表」的表示，`[[1, 2], [3]]` 在 MIR 路径上
/// 各自停在第一处：C 报「还没有 `hi_int` 之外的运行期列表表示」（`list_kind` 把
/// 它判成整数列表），LLVM 报「不支持的类型转换：%hi_ilist -> i64」（列表兜底把
/// 元素按 `i64` 落）。解释器一直是完整的（长度 / 下标 / 双层下标 / 注解都对）。
///
/// 修法（PR1，不改运行时表示）：元素容器照样用 `hi_record_box(sizeof(T), &tmp)`
/// 装箱进 `hi_rlist` 的 `void **`，元素类型登记成 `hi_list#<容器>` 键。
/// 所以这条用例的第一要务是**钉住打印形状**：`[[1, 2], [3]]`（方括号与逗号
/// 都要与解释器逐字节一致），而不是「能编过」。
const NESTED_LIST_LITERAL: &str = r#"let xs = [[1, 2], [3]]
print(xs)
"#;

#[test]
fn nested_list_literal_three_way() {
    let expected = henosis::eval::run(NESTED_LIST_LITERAL).expect("解释器执行失败");
    assert_eq!(expected, "[[1, 2], [3]]\n", "嵌套列表打印的解释器基准变了");
    run_three_way("nested-list-literal", NESTED_LIST_LITERAL);
}

/// 嵌套列表的**取用面**：长度 / 单层下标 / 双层下标 / 带注解的别名。
///
/// 这一组各自走不同的生成路径：`.length` 是 `hi_rlist.len`、`xs[0]` 是
/// `hi_rlist_get` + 解引用回 `hi_ilist`、`xs[0][1]` 再走一次整数列表下标、
/// 带注解的 `let ys: List<List<Integer>> = xs` 走签名侧的 `list_ctype_of_ty`。
/// 任何一处漏了元素类型登记，症状都是**明确的**「无法确定元素类型」而不是错值。
const NESTED_LIST_OPS: &str = r#"let xs = [[1, 2], [3]]
print(xs.length)
print(xs[0])
print(xs[0][1])
let ys: List<List<Integer>> = xs
print(ys[1][0])
"#;

#[test]
fn nested_list_ops_three_way() {
    let expected = henosis::eval::run(NESTED_LIST_OPS).expect("解释器执行失败");
    assert_eq!(expected, "2\n[1, 2]\n2\n3\n", "嵌套列表取用的解释器基准变了");
    run_three_way("nested-list-ops", NESTED_LIST_OPS);
}

/// 嵌套列表的另外三种承载位置，以及**结构相等**。
///
/// - 记录字段（`Bag.xss`）：元素类型只写在字段声明上，取值 / 下标 / 长度三条路
///   都靠 `field_declared_ty` 反查；
/// - 函数形参（`width(g)`）：签名侧 `param_ctype` 必须把它判成 `hi_rlist`，
///   否则实参 `[[1, 2], [3]]` 与形参类型不符；
/// - 文本元素：内层是 `hi_slist` 的嵌套列表（`[[a], [b, c]]`）；
/// - 相等：`[[1], [2]] == [[1], [2]]`。这一条在本批从「明确拒绝」变成「按元素
///   结构比较」，与解释器的 `true` 对齐；**不相等**的那一条同时钉住「不是恒真」。
const NESTED_LIST_CONTAINERS: &str = r#"record Bag { xss: List<List<Integer>> }

fn width(g: List<List<Integer>>) -> Integer => g[0].length

let b = Bag(xss: [[1], [2]])
print(b.xss)
print(b.xss[1][0])
print(b.xss.length)
print(width([[1, 2], [3]]))
let t: List<List<Text>> = [["a"], ["b", "c"]]
print(t)
print(t[1][0])
print([[1], [2]] == [[1], [2]])
print([[1], [2]] == [[1], [3]])
"#;

#[test]
fn nested_list_containers_and_equality_three_way() {
    let expected = henosis::eval::run(NESTED_LIST_CONTAINERS).expect("解释器执行失败");
    assert_eq!(
        expected,
        concat!(
            "[[1], [2]]\n",
            "2\n",
            "2\n",
            "2\n",
            "[[a], [b, c]]\n",
            "b\n",
            "true\n",
            "false\n",
        ),
        "嵌套列表承载位置 / 相等的解释器基准变了"
    );
    run_three_way("nested-list-containers", NESTED_LIST_CONTAINERS);
}
/// `List<List<Number>>` 的**允许形态**：内层元素本身就是 Number（`[1.5]` / `[2.5]`），
/// 于是内层容器与声明一致（都是 `hi_vlist` / `%hi_vlist`）。
///
/// 对应的**拒绝形态**（`[[1], [2]]`：声明要 `hi_vlist`，字面量给 `hi_ilist`）钉在
/// `ir_path_parity` 的 `nested_list_container_mismatch_is_rejected_by_both_backends`：
/// 那种形状在修好之前是**静默错值**（C 印 `[[2], 6.95e-310]`），不能只靠这条正例。
/// 注意**不**覆盖 `xs[0][0]`：从 `hi_vlist` 形态的内层列表里取元素需要「元素 V 登记在
/// 声明处」，而 `xs[0]` 是**下标基座**——那是 `List<Number>` 元素的既有边界
/// （`let v: List<Number> = [1.5]; print(v[0])` 走槽基座是通的），与本批无关。
const NESTED_LIST_NUMBERS: &str = r#"let xs: List<List<Number>> = [[1.5], [2.5]]
print(xs)
print(xs.length)
"#;

#[test]
fn nested_list_number_annotation_three_way() {
    let expected = henosis::eval::run(NESTED_LIST_NUMBERS).expect("解释器执行失败");
    assert_eq!(expected, "[[1.5], [2.5]]\n2\n", "嵌套数值列表的解释器基准变了");
    run_three_way("nested-list-numbers", NESTED_LIST_NUMBERS);
}

/// 嵌套列表的**元素写**：`xs[1] = [3]` 要把新元素装箱进 `hi_rlist` 的 `void **`。
///
/// 修之前 C 生成 `xs.items[i] = (hi_ilist){ … }`——`assigning to 'void *' from
/// incompatible type 'hi_ilist'`（**非法 C**）。这条同时覆盖文本内层（`hi_slist`）。
const NESTED_LIST_ELEMENT_WRITE: &str = r#"let xs = [[1], [2]]
xs[1] = [3]
print(xs)
let ys = [["a"], ["b"]]
ys[0] = ["z", "w"]
print(ys)
var ns: List<List<Number>> = [[1.5]]
ns[0] = [1]
print(ns)
"#;

#[test]
fn nested_list_element_write_three_way() {
    let expected = henosis::eval::run(NESTED_LIST_ELEMENT_WRITE).expect("解释器执行失败");
    assert_eq!(
        expected,
        "[[1], [3]]\n[[z, w], [b]]\n[[1]]\n",
        "嵌套列表元素写的解释器基准变了"
    );
    run_three_way("nested-list-element-write", NESTED_LIST_ELEMENT_WRITE);
}

/// 同容器槽达 + `if` 表达式的**正向**用例（防闸门误杀）。
///
/// `let xs: List<List<Integer>> = a`（a 也是 `List<List<Integer>>`）必须继续三路
/// SAME：静态 Ty 的内层容器与声明一致（`hi_ilist`），不能因为「非字面量」就拒。
/// `if` 两支同容器同理；`xs == a` 钉住比较器也走同一个键。
const NESTED_LIST_SAME_CONTAINER_SLOT: &str = r#"let a: List<List<Integer>> = [[1]]
let xs: List<List<Integer>> = a
print(xs)
print(xs == a)
let b: List<List<Integer>> = if a.length == 1 then a else [[2]]
print(b)
"#;

#[test]
fn nested_list_same_container_slot_and_if_three_way() {
    let expected = henosis::eval::run(NESTED_LIST_SAME_CONTAINER_SLOT).expect("解释器执行失败");
    assert_eq!(expected, "[[1]]\ntrue\n[[1]]\n", "同容器槽达的解释器基准变了");
    run_three_way("nested-list-same-container-slot", NESTED_LIST_SAME_CONTAINER_SLOT);
}

/// 同容器的**字段链 / 类方法 / 闭包**（防闸门误杀）。
///
/// 三条都是「静态 Ty 的内层容器与声明一致」，必须三路 SAME：
/// - S1 的 `o.inner.xss`（基座不是槽 → 走 `place_static_ty` 递归取记录名）；
/// - S2 的 `b.get()`（类方法返回类型在 `ClassMethod.ret_ty` / `MethodPlan.ret`）；
/// - S3 的闭包返回（C 的闭包返回类型必须走 `param_ctype`，否则 `List<List<T>>`
///   落成 `hi_ilist`，连**同容器**都编译不过）。
const NESTED_LIST_SAME_CONTAINER_CALLEES: &str = r#"record Inner5 { xss: List<List<Integer>> }
record Outer5 { inner: Inner5 }
let o = Outer5(inner: Inner5(xss: [[1]]))
let a: List<List<Integer>> = o.inner.xss
print(a)
class Box5(let rows: List<List<Integer>>) {
    fn get() -> List<List<Integer>> => rows
}
let b = Box5(rows: [[1]])
let c: List<List<Integer>> = b.get()
print(c)
let f = () -> List<List<Integer>> => [[1]]
let d: List<List<Integer>> = f()
print(d)
"#;

#[test]
fn nested_list_same_container_field_method_closure_three_way() {
    let expected =
        henosis::eval::run(NESTED_LIST_SAME_CONTAINER_CALLEES).expect("解释器执行失败");
    assert_eq!(expected, "[[1]]\n[[1]]\n[[1]]\n", "同容器字段链/方法/闭包的基准变了");
    run_three_way("nested-list-same-container-callees", NESTED_LIST_SAME_CONTAINER_CALLEES);
}

/// n01（PR2）：**标量载荷的可空列表** `List<Integer>?` / `List<Text>?` 的三路回归。
///
/// 覆盖 null / 非空 / 打印 / 可空相等 / 混合相等 / `??` / 插值 / `.length`：
/// - 字段读取走 `hi_opt_ilist` / `hi_opt_slist`（`{ int has; <列表> value; }`）；
/// - `== null` 判 `has`，可空对可空与可空对非空都要按载荷结构比较；
/// - `.length` 在 `is not null` 的收敛分支里可用（null 接收者运行时失败，见负例）；
/// - 打印 / 插值 / 记录打印与记录插值都印 `null` 或缺省时的列表文本。
const OPTIONAL_SCALAR_LIST_FIELDS: &str = r#"record R { xs: List<Integer>? ys: List<Text>? }
let a = R(xs: null, ys: null)
let b = R(xs: [1, 2], ys: ["a", "b"])
print(a.xs)
print(b.xs)
print(a.ys)
print(b.ys)
print(a.xs == null)
print(b.xs != null)
print(a.ys == null)
print(b.ys != null)
print(a.xs == b.xs)
print(a.xs == a.xs)
print(b.xs == b.xs)
print(a.ys == b.ys)
print(b.ys == b.ys)
print(b.xs ?? [9])
print(a.xs ?? [9])
print(b.ys ?? ["z"])
print(a.ys ?? ["z"])
if b.xs is not null { print(b.xs.length) }
if a.xs is null { print("nil") }
print("xs={b.xs} ys={b.ys} axs={a.xs}")
print(b)
print("{b}")
print(b.xs == [1, 2])
print(b.ys == ["a", "b"])
"#;

#[test]
fn optional_scalar_list_fields_run_three_way() {
    let expected = henosis::eval::run(OPTIONAL_SCALAR_LIST_FIELDS).expect("解释器执行失败");
    assert_eq!(
        expected,
        "null\n[1, 2]\nnull\n[a, b]\ntrue\ntrue\ntrue\ntrue\nfalse\ntrue\ntrue\nfalse\ntrue\n[1, 2]\n[9]\n[a, b]\n[z]\n2\nnil\nxs=[1, 2] ys=[a, b] axs=null\nR { xs: [1, 2], ys: [a, b] }\nR { xs: [1, 2], ys: [a, b] }\ntrue\ntrue\n",
        "可空列表字段 / 打印 / 比较的解释器基准变了"
    );
    run_three_way("optional-scalar-list-fields", OPTIONAL_SCALAR_LIST_FIELDS);
}

/// n01：可空列表的**槽 / 形参 / 返回值 / 分支汇合 / 闭包 / 空列表换壳**。
///
/// - 顶层 `let g: List<Integer>? = null`：`fill_slot_types` 必须登记可空列表标签；
/// - `fn pick(...) -> List<Integer>?` / `fn measure(...) -> Integer?`：形参与返回值；
/// - `let z: List<Integer>? = if ... then [1, 2] else null`：分支按目标可空聚合汇合；
/// - `e: List<Text>? = []` 与 `e == []`：空列表字面量按载荷容器换壳 `%hi_slist`；
/// - 有返回标注的闭包 `(xs: List<Integer>?) -> List<Integer> => xs ?? [0]`。
const OPTIONAL_SCALAR_LIST_FORMS: &str = r#"let g: List<Integer>? = null
let h: List<Integer>? = [3]
let h2: List<Text>? = ["x"]
let e: List<Text>? = []
let e2: List<Integer>? = []
print(g)
print(h)
print(h2)
print(e)
print(e2)
print(h.length)
print(h2.length)
print(e.length)
print(g == null)
print(h != null)
print(e == [])
print(h == [3])
print(e2 == [])
fn show(xs: List<Integer>?) -> Text { return "xs={xs}" }
print(show(null))
print(show([1, 2]))
fn pick(xs: List<Integer>?) -> List<Integer>? { if xs is null { return null } return xs }
print(pick(null))
print(pick([7, 8]))
fn measure(xs: List<Integer>?) -> Integer? { if xs is null { return null } return xs.length }
print(measure(null))
print(measure([1, 2, 3]))
let z1: List<Integer>? = if true then [1, 2] else null
let z2: List<Integer>? = if false then [1, 2] else null
let z3: List<Text>? = if true then [] else null
print(z1)
print(z2)
print(z3)
let f = (xs: List<Integer>?) -> List<Integer> => xs ?? [0]
print(f(null))
print(f([4, 5]))
print(h ?? [9])
print(g ?? [9])
print(e ?? ["z"])
"#;

#[test]
fn optional_scalar_list_slots_returns_and_branches_run_three_way() {
    let expected = henosis::eval::run(OPTIONAL_SCALAR_LIST_FORMS).expect("解释器执行失败");
    assert_eq!(
        expected,
        "null\n[3]\n[x]\n[]\n[]\n1\n1\n0\ntrue\ntrue\ntrue\ntrue\ntrue\nxs=null\nxs=[1, 2]\nnull\n[7, 8]\nnull\n3\n[1, 2]\nnull\n[]\n[0]\n[4, 5]\n[3]\n[9]\n[]\n",
        "可空列表槽 / 返回值 / 分支汇合的解释器基准变了"
    );
    run_three_way("optional-scalar-list-forms", OPTIONAL_SCALAR_LIST_FORMS);
}
/// n01：空列表回退 / 可空变量重赋值 / 类字段方法，防「只修记录字段」的半开门。
/// - `e ?? []`（`List<Text>?` 空回退）要按载荷容器换壳成 `%hi_slist`；
/// - `var v: List<Integer>?` 的 `v = [1, 2]` 与 `v = null` 走同一落位；
/// - `class Box { let xs: List<Integer>? }` 的字段 + 方法内 `xs.length` / 插值。
const OPTIONAL_SCALAR_LIST_EMPTY_FALLBACK_AND_CLASS: &str = r#"let e: List<Text>? = null
print(e ?? [])
print(e ?? ["z"])
var v: List<Integer>? = null
print(v)
v = [1, 2]
print(v)
print(v == [1, 2])
v = null
print(v)
class Box { let xs: List<Integer>?
    fn n() -> Integer? { if xs is null { return null } return xs.length }
    fn show() -> Text { return "xs={xs}" }
}
let b1 = Box(xs: null)
let b2 = Box(xs: [4, 5])
print(b1.show())
print(b2.show())
print(b1.n())
print(b2.n())
"#;

#[test]
fn optional_scalar_list_empty_fallback_and_class_fields_run_three_way() {
    let expected = henosis::eval::run(OPTIONAL_SCALAR_LIST_EMPTY_FALLBACK_AND_CLASS)
        .expect("解释器执行失败");
    assert_eq!(
        expected,
        "[]\n[z]\nnull\n[1, 2]\ntrue\nnull\nxs=null\nxs=[4, 5]\nnull\n2\n",
        "可空列表空回退 / 重赋值 / 类字段的解释器基准变了"
    );
    run_three_way(
        "optional-scalar-list-empty-fallback-and-class",
        OPTIONAL_SCALAR_LIST_EMPTY_FALLBACK_AND_CLASS,
    );
}
/// n01 P3：`??` 必须短路——左值非空时 fallback（含可观察副作用）不执行。
///
/// 覆盖可空列表与可空标量：`g ?? noisy()` / `n ?? noisyn()` 在左值非空时
/// 不能先打印 `noise*`；左值为 null 时三路都必须打印 fallback 的副作用并取值。
const OPTIONAL_SCALAR_LIST_COALESCE_SHORT_CIRCUIT: &str = r#"fn noisy() -> List<Integer> {
    print("noise")
    return [1]
}
fn noisyn() -> Integer {
    print("noise-n")
    return 7
}
let g: List<Integer>? = [5]
print(g ?? noisy())
let h: List<Integer>? = null
print(h ?? noisy())
let n: Integer? = 5
print(n ?? noisyn())
let m: Integer? = null
print(m ?? noisyn())
"#;

#[test]
fn optional_scalar_list_coalesce_is_short_circuit_three_way() {
    let expected = henosis::eval::run(OPTIONAL_SCALAR_LIST_COALESCE_SHORT_CIRCUIT)
        .expect("解释器执行失败");
    assert_eq!(
        expected,
        "[5]\nnoise\n[1]\n5\nnoise-n\n7\n",
        "可空列表/标量 ?? 短路的解释器基准变了"
    );
    run_three_way(
        "optional-scalar-list-coalesce-short-circuit",
        OPTIONAL_SCALAR_LIST_COALESCE_SHORT_CIRCUIT,
    );
}

/// n01：**记录整体 `==`** 且字段里含可空标量列表（reviewer p08b）。
///
/// C 的 `hi_eqeq_R` 与 LLVM 的 `emit_record_equal` 都要按 `has + 载荷` 比较，
/// 不能比聚合内存或恒真；`a == c` / `a != c` 同时钉住不是恒真。
const OPTIONAL_SCALAR_LIST_RECORD_EQUALITY: &str = r#"record R { xs: List<Integer>? ys: List<Text>? }
let a = R(xs: null, ys: null)
let b = R(xs: null, ys: null)
let c = R(xs: [1], ys: ["x"])
print(a == b)
print(a == c)
print(a != c)
print(c == R(xs: [1], ys: ["x"]))
"#;

#[test]
fn optional_scalar_list_record_equality_run_three_way() {
    let expected = henosis::eval::run(OPTIONAL_SCALAR_LIST_RECORD_EQUALITY)
        .expect("解释器执行失败");
    assert_eq!(
        expected,
        "true\nfalse\ntrue\ntrue\n",
        "记录整体 == 的解释器基准变了"
    );
    run_three_way(
        "optional-scalar-list-record-equality",
        OPTIONAL_SCALAR_LIST_RECORD_EQUALITY,
    );
}

/// parity 基线 `matrix2/n08-record-opt-map` 的原文（3 行）。修正前 C / LLVM
/// 都在生成期报「不接受可空容器」；n08 之后三路都必须输出 `null`。
#[test]
fn optional_map_probe_runs_three_way() {
    let src = "record R { m: Map<Text, Integer>? }\nlet r = R(m: null)\nprint(r.m)\n";
    let expected = henosis::eval::run(src).expect("解释器执行失败");
    assert_eq!(expected, "null\n", "n08 探针的解释器基准变了");
    run_three_way("n08-record-opt-map", src);
}

/// n08：**已三路验证的可空 Map** `Map<Text, V>?`（V = Integer / Text / Boolean）
/// 的三路回归：null / 非空 / 打印 / 可空相等 / 混合相等 / `??` / `.length` /
/// 插值 / 记录打印与记录插值。
const OPTIONAL_MAP_FIELDS: &str = r#"record R { m: Map<Text, Integer>? s: Map<Text, Text>? b: Map<Text, Boolean>? }
let a = R(m: null, s: null, b: null)
let c = R(m: {"k": 3}, s: {"x": "y"}, b: {"t": true})
print(a.m)
print(c.m)
print(a.s)
print(c.s)
print(a.b)
print(c.b)
print(a.m == null)
print(c.m != null)
print(a.s == null)
print(c.b != null)
print(a.m == c.m)
print(a.m == a.m)
print(c.m == c.m)
print(c.s == c.s)
print(c.b == c.b)
print(c.m ?? {"z": 9})
print(a.m ?? {"z": 9})
print(c.s ?? {"z": "w"})
print(a.s ?? {"z": "w"})
print(c.b ?? {"z": false})
if c.m is not null { print(c.m.length) }
if a.m is null { print("nil") }
print("m={c.m} s={c.s} b={c.b} am={a.m}")
print(c)
print("{c}")
print(c.m == {"k": 3})
print(c.s == {"x": "y"})
print(a.m == {"k": 3})
"#;

#[test]
fn optional_map_fields_run_three_way() {
    let expected = henosis::eval::run(OPTIONAL_MAP_FIELDS).expect("解释器执行失败");
    assert_eq!(
        expected,
        "null\n{k: 3}\nnull\n{x: y}\nnull\n{t: true}\ntrue\ntrue\ntrue\ntrue\nfalse\ntrue\ntrue\ntrue\ntrue\n{k: 3}\n{z: 9}\n{x: y}\n{z: w}\n{t: true}\n1\nnil\nm={k: 3} s={x: y} b={t: true} am=null\nR { m: {k: 3}, s: {x: y}, b: {t: true} }\nR { m: {k: 3}, s: {x: y}, b: {t: true} }\ntrue\ntrue\nfalse\n",
        "可空 Map 字段 / 打印 / 比较的解释器基准变了"
    );
    run_three_way("optional-map-fields", OPTIONAL_MAP_FIELDS);
}

/// n08：可空 Map 的槽 / 形参 / 返回值 / 分支汇合 / 闭包 / 空 Map。
const OPTIONAL_MAP_FORMS: &str = r#"let g: Map<Text, Integer>? = null
let h: Map<Text, Integer>? = {"a": 1}
let h2: Map<Text, Text>? = {"x": "y"}
let e: Map<Text, Text>? = {}
let e2: Map<Text, Integer>? = {}
print(g)
print(h)
print(h2)
print(e)
print(e2)
print(h.length)
print(h2.length)
print(e.length)
print(g == null)
print(h != null)
print(h == {"a": 1})
print(e == {})
fn show(m: Map<Text, Integer>?) -> Text { return "m={m}" }
print(show(null))
print(show({"a": 1}))
fn pick(m: Map<Text, Integer>?) -> Map<Text, Integer>? { if m is null { return null } return m }
print(pick(null))
print(pick({"a": 1}))
fn measure(m: Map<Text, Integer>?) -> Integer? { if m is null { return null } return m.length }
print(measure(null))
print(measure({"a": 1, "b": 2}))
let z1: Map<Text, Integer>? = if true then {"a": 1, "b": 2} else null
let z2: Map<Text, Integer>? = if false then {"a": 1} else null
let z3: Map<Text, Text>? = if true then {} else null
print(z1)
print(z2)
print(z3)
let f = (m: Map<Text, Integer>?) -> Map<Text, Integer> => m ?? {"z": 0}
print(f(null))
print(f({"a": 4}))
print(h ?? {"z": 9})
print(g ?? {"z": 9})
print(e ?? {})
"#;

#[test]
fn optional_map_slots_returns_and_branches_run_three_way() {
    let expected = henosis::eval::run(OPTIONAL_MAP_FORMS).expect("解释器执行失败");
    assert_eq!(
        expected,
        "null\n{a: 1}\n{x: y}\n{}\n{}\n1\n1\n0\ntrue\ntrue\ntrue\ntrue\nm=null\nm={a: 1}\nnull\n{a: 1}\nnull\n2\n{a: 1, b: 2}\nnull\n{}\n{z: 0}\n{a: 4}\n{a: 1}\n{z: 9}\n{}\n",
        "可空 Map 槽 / 返回值 / 分支汇合的解释器基准变了"
    );
    run_three_way("optional-map-forms", OPTIONAL_MAP_FORMS);
}

/// n08：`??` 必须短路——左值非空时 fallback（含可观察副作用）不执行。
const OPTIONAL_MAP_COALESCE_SHORT_CIRCUIT: &str = r#"fn noisym() -> Map<Text, Integer> {
    print("noise")
    return {"z": 1}
}
let g: Map<Text, Integer>? = {"a": 5}
print(g ?? noisym())
let h: Map<Text, Integer>? = null
print(h ?? noisym())
"#;

#[test]
fn optional_map_coalesce_is_short_circuit_three_way() {
    let expected =
        henosis::eval::run(OPTIONAL_MAP_COALESCE_SHORT_CIRCUIT).expect("解释器执行失败");
    assert_eq!(
        expected,
        "{a: 5}\nnoise\n{z: 1}\n",
        "可空 Map ?? 短路的解释器基准变了"
    );
    run_three_way(
        "optional-map-coalesce-short-circuit",
        OPTIONAL_MAP_COALESCE_SHORT_CIRCUIT,
    );
}

/// R2（type-next3）：`??` 左侧**不是可选值**时退化成「直接取左」，右值不求值。
///
/// 以前 LLVM 侧对这种形状报「`??` 只支持可选值（左值的类型是 i64）」：C 侧走
/// `ir_to_c.rs` 的「非可选就取左」，同一行程序一条腿编不过、另一条腿正常。
/// 这里同时钉住语义（取左）与短路（`5 ?? noisy()` 不能打出 noise）。
const NON_OPTIONAL_LEFT_COALESCE: &str = r#"fn noisy() -> Integer? {
    print("noise")
    return null
}
let a: Integer? = 1
print(5 ?? a)
let b: Integer? = null
print(5 ?? b)
print(5 ?? noisy())
let c: Integer = 5 ?? a
print(c)
let t: Text? = "x"
print("v" ?? t)
"#;

#[test]
fn non_optional_left_coalesce_is_short_circuit_three_way() {
    let expected = henosis::eval::run(NON_OPTIONAL_LEFT_COALESCE).expect("解释器执行失败");
    assert_eq!(
        expected, "5\n5\n5\n5\nv\n",
        "非可选左值 `??`（取左、右值不求值）的解释器基准变了"
    );
    run_three_way("non-optional-left-coalesce", NON_OPTIONAL_LEFT_COALESCE);
}

/// n08：空 Map 回退 / 可空变量重赋值 / 类字段方法。
const OPTIONAL_MAP_EMPTY_FALLBACK_AND_CLASS: &str = r#"let e: Map<Text, Text>? = null
print(e ?? {})
print(e ?? {"z": "q"})
var v: Map<Text, Integer>? = null
print(v)
v = {"a": 1}
print(v)
print(v == {"a": 1})
v = null
print(v)
class Box { let m: Map<Text, Integer>?
    fn n() -> Integer? { if m is null { return null } return m.length }
    fn show() -> Text { return "m={m}" }
    fn dump() -> Text {
        print(m)
        return "ok"
    }
    fn get() -> Map<Text, Integer>? { return m }
}
let b1 = Box(m: null)
let b2 = Box(m: {"a": 4, "b": 5})
print(b1.show())
print(b2.show())
print(b1.n())
print(b2.n())
print(b1.dump())
print(b2.dump())
print(b1.get())
print(b2.get())
let g = b2.get()
print(g)
"#;

#[test]
fn optional_map_empty_fallback_and_class_fields_run_three_way() {
    let expected =
        henosis::eval::run(OPTIONAL_MAP_EMPTY_FALLBACK_AND_CLASS).expect("解释器执行失败");
    assert_eq!(
        expected,
        "{}\n{z: q}\nnull\n{a: 1}\ntrue\nnull\nm=null\nm={a: 4, b: 5}\nnull\n2\nnull\nok\n{a: 4, b: 5}\nok\nnull\n{a: 4, b: 5}\n{a: 4, b: 5}\n",
        "可空 Map 空回退 / 重赋值 / 类字段的解释器基准变了"
    );
    run_three_way(
        "optional-map-empty-fallback-and-class",
        OPTIONAL_MAP_EMPTY_FALLBACK_AND_CLASS,
    );
}

/// n08：记录整体 `==` 且字段含可空 Map（先比 has，再按 Map 结构逐位置比）。
const OPTIONAL_MAP_RECORD_EQUALITY: &str = r#"record R { m: Map<Text, Integer>? s: Map<Text, Text>? }
let a = R(m: null, s: null)
let b = R(m: null, s: null)
let c = R(m: {"a": 1}, s: {"x": "y"})
print(a == b)
print(a == c)
print(a != c)
print(c == R(m: {"a": 1}, s: {"x": "y"}))
print(c == R(m: {"a": 2}, s: {"x": "y"}))
"#;

#[test]
fn optional_map_record_equality_run_three_way() {
    let expected = henosis::eval::run(OPTIONAL_MAP_RECORD_EQUALITY).expect("解释器执行失败");
    assert_eq!(
        expected,
        "true\nfalse\ntrue\ntrue\nfalse\n",
        "记录整体 ==（可空 Map 字段）的解释器基准变了"
    );
    run_three_way(
        "optional-map-record-equality",
        OPTIONAL_MAP_RECORD_EQUALITY,
    );
}

/// n08 review P1 + 二轮阻塞：方法返回 Map / Map? 的**非槽接收者**（类构造表达式、
/// 返回类的函数调用、**列表元素下标 `bs[0]`**）——LLVM 侧接收者类型判定必须与
/// C 的 `value_ctype_opt` 同宽，否则同一程序 C 能编、LLVM 报「V 未登记」。
/// 同时覆盖可空 / 非可空 Map 两种返回、槽路径 `let g = bs[0].grab()` 与显式
/// `List<Box>` 标注，以及**方法链接收者**（`Box(...).inner().grab()`、`make().inner().grab()`、
/// 槽 `let b = Box(m: null).inner(); b.grab()`）。
const OPTIONAL_MAP_NONSLOT_RECEIVER_METHODS: &str = r#"class Box { let m: Map<Text, Text>?
    fn grab() -> Map<Text, Text>? { return m }
    fn inner() -> Box { return Box(m: {"k": "v"}) }
}
print(Box(m: {"x": "y"}).grab())
print(Box(m: null).grab())
class Plain { let m: Map<Text, Text>
    fn grab() -> Map<Text, Text> { return m }
}
print(Plain(m: {"p": "q"}).grab())
fn make() -> Box { return Box(m: {"k": "v"}) }
print(make().grab())
let bs = [Box(m: {"i": "j"})]
print(bs[0].grab())
let g = bs[0].grab()
print(g)
let ps = [Plain(m: {"p": "q"})]
print(ps[0].grab())
let bs2: List<Box> = [Box(m: {"d": "e"})]
print(bs2[0].grab())
print(Box(m: {"z": "w"}).inner().grab())
let g2 = make().inner().grab()
print(g2)
let b = Box(m: null).inner()
print(b.grab())
"#;

#[test]
fn optional_map_nonslot_receiver_methods_run_three_way() {
    let expected =
        henosis::eval::run(OPTIONAL_MAP_NONSLOT_RECEIVER_METHODS).expect("解释器执行失败");
    assert_eq!(
        expected,
        "{x: y}\nnull\n{p: q}\n{k: v}\n{i: j}\n{i: j}\n{p: q}\n{d: e}\n{k: v}\n{k: v}\n{k: v}\n",
        "非槽接收者方法返回 Map 的解释器基准变了"
    );
    run_three_way(
        "optional-map-nonslot-receiver-methods",
        OPTIONAL_MAP_NONSLOT_RECEIVER_METHODS,
    );
}

/// n10（parity 基线 `matrix2/n10-nested-map-value`）：Map 值 = Map 的原文。
/// 修正前两后端都在 `map_value_kind` 处报「暂不支持作为 Map 值的类型 hi_map」；
/// n10 之后三路都必须输出 `{a: {b: 1}}`。
#[test]
fn nested_map_probe_runs_three_way() {
    let src = "let m: Map<Text, Map<Text, Integer>> = { \"a\": { \"b\": 1 } }\nprint(m)\n";
    let expected = henosis::eval::run(src).expect("解释器执行失败");
    assert_eq!(expected, "{a: {b: 1}}\n", "n10 探针的解释器基准变了");
    run_three_way("n10-nested-map-value", src);
}

/// n10：嵌套 Map 值的打印 / `.length` / `.get` / `??` / 可选 `.get` 结果的
/// 相等与判空 / 插值——即设计报告 §1.4 的 `s4` 与 `nested_map_ops_three_way`。
const NESTED_MAP_OPS: &str = r#"let m: Map<Text, Map<Text, Integer>> = { "a": { "b": 1 }, "c": { "d": 2 } }
print(m)
print(m.length)
print(m.get(key: "a"))
print(m.get(key: "z"))
let inner = m.get(key: "a") ?? {}
print(inner)
print(m.get(key: "z") ?? {"c": 2})
let g = m.get(key: "c")
print(g)
if g is not null { print(g.length) }
print(g == null)
print(m.get(key: "a") == m.get(key: "a"))
print(m.get(key: "a") == m.get(key: "z"))
print(m.get(key: "a") != null)
print(m.get(key: "a") == {"b": 1})
print(m.get(key: "z") == {})
print("g={g}")
"#;

#[test]
fn nested_map_ops_run_three_way() {
    let expected = henosis::eval::run(NESTED_MAP_OPS).expect("解释器执行失败");
    assert_eq!(
        expected,
        "{a: {b: 1}, c: {d: 2}}\n2\n{b: 1}\nnull\n{b: 1}\n{c: 2}\n{d: 2}\n1\nfalse\ntrue\nfalse\ntrue\ntrue\nfalse\ng={d: 2}\n",
        "嵌套 Map 取值 / 相等 / 插值的解释器基准变了"
    );
    run_three_way("nested-map-ops", NESTED_MAP_OPS);
}

/// n10：记录字段 / 函数形参与返回 / `.set` / 叶子类型 Text 与 Boolean / 空外层 Map。
const NESTED_MAP_RECORDS_AND_FUNCTIONS: &str = r#"record R { m: Map<Text, Map<Text, Integer>> }
let r = R(m: {"a": {"b": 1}, "c": {"d": 2}})
print(r)
print(r.m)
print(r.m.get(key: "a"))
fn wrap() -> Map<Text, Map<Text, Integer>> { return {"x": {"y": 7}} }
print(wrap())
print(wrap().get(key: "x"))
fn getM(m: Map<Text, Map<Text, Integer>>) -> Map<Text, Map<Text, Integer>> { return m }
let mm = getM(r.m)
print(mm.get(key: "a"))
let m2 = r.m.set(key: "d", value: {"e": 5})
print(m2)
print(m2.get(key: "d") ?? {})
print(m2.length)
let t: Map<Text, Map<Text, Text>> = {"a": {"b": "hi"}}
print(t)
print(t.get(key: "a"))
let b: Map<Text, Map<Text, Boolean>> = {"a": {"b": true, "c": false}}
print(b)
print(b.get(key: "a"))
let e: Map<Text, Map<Text, Integer>> = {}
print(e)
"#;

#[test]
fn nested_map_records_and_functions_run_three_way() {
    let expected =
        henosis::eval::run(NESTED_MAP_RECORDS_AND_FUNCTIONS).expect("解释器执行失败");
    assert_eq!(
        expected,
        "R { m: {a: {b: 1}, c: {d: 2}} }\n{a: {b: 1}, c: {d: 2}}\n{b: 1}\n{x: {y: 7}}\n{y: 7}\n{b: 1}\n{a: {b: 1}, c: {d: 2}, d: {e: 5}}\n{e: 5}\n3\n{a: {b: hi}}\n{b: hi}\n{a: {b: true, c: false}}\n{b: true, c: false}\n{}\n",
        "嵌套 Map 记录字段 / 函数返回 / set 的解释器基准变了"
    );
    run_three_way(
        "nested-map-records-and-functions",
        NESTED_MAP_RECORDS_AND_FUNCTIONS,
    );
}

/// n10-review 次要项：显式标注的 `List<Map<Text, Map<Text, Integer>>>` 字面量
/// （元素是 Map 槽，不是映射字面量）——C 早就能跑，LLVM 曾在 `emit_list` 把
/// `%hi_map` 当 `i64` 报「不支持的类型转换」。同步补齐后三路一致，
/// 覆盖列表打印 / 长度 / 下标 / 下标元素上继续 `.get`。
const NESTED_MAP_LISTS: &str = r#"let m: Map<Text, Map<Text, Integer>> = {"a": {"b": 1}}
let xs: List<Map<Text, Map<Text, Integer>>> = [m]
print(xs)
print(xs.length)
print(xs[0])
print(xs[0].get(key: "a"))
let ys = [{"a": {"b": 2}}]
print(ys)
print(ys[0])
"#;

#[test]
fn nested_map_in_explicit_list_runs_three_way() {
    let expected = henosis::eval::run(NESTED_MAP_LISTS).expect("解释器执行失败");
    assert_eq!(
        expected,
        "[{a: {b: 1}}]\n1\n{a: {b: 1}}\n{b: 1}\n[{a: {b: 2}}]\n{a: {b: 2}}\n",
        "List<Map<…>> 的解释器基准变了"
    );
    run_three_way("nested-map-lists", NESTED_MAP_LISTS);
}

/// ADR 0041：`|>` 管道在三路（解释器 / C / LLVM）上逐字节一致。
///
/// 覆盖：副作用求值顺序（LHS 之后才求显式实参）、嵌套 RHS、链式、命名实参、
/// 标准库实例方法 / 静态函数、闭包绑定、用户类型实例方法。
/// （`?` 在实参位的传播不在三路语料内：C / LLVM 后端只支持语句级 `?`，是既有限制。）
const PIPE_THREE_WAY: &str = r#"fn add(a: Integer, b: Integer) -> Integer => a + b
fn twice(x: Integer) -> Integer {
    print("twice")
    x * 2
}
fn arg() -> Integer {
    print("arg")
    10
}
fn g(y: Integer) -> Integer {
    print("g")
    y + 1
}
fn lhs() -> Integer {
    print("lhs")
    5
}
print(5 |> twice |> add(arg()))
print(lhs() |> add(3 |> g))
let gtwice = twice
print(5 |> gtwice)
print([3, 1, 3, 2] |> List.distinct)
print([1, 2] |> List.get(0))
print(-7 |> Math.abs)
print(5 |> add(b: 2))
class Box(let v: Integer) {
    fn inc(k: Integer) -> Integer => v + k
}
let box = Box(v: 5)
print(box |> Box.inc(2))
fn maybe(flag: Boolean) -> Result<Integer, Text> {
    if flag then Ok(7) else Err("no")
}
fn bump(x: Integer) -> Result<Integer, Text> => Ok(x + 1)
fn go(flag: Boolean) -> Result<Integer, Text> {
    let r = maybe(flag)?
    let v = (r |> bump)?
    Ok(v)
}
print(go(true))
print(go(false))
macro plus3(e) {
    e |> add(3)
}
print($$plus3(4)$$)
macro distinctit(e) {
    e |> List.distinct
}
print($$distinctit([1, 2, 2])$$)
macro boxadd(e) {
    e |> Box.inc(2)
}
print($$boxadd(Box(v: 5))$$)
"#;

#[test]
fn pipe_runs_three_way() {
    let expected = henosis::eval::run(PIPE_THREE_WAY).expect("解释器执行失败");
    assert_eq!(
        expected,
        "twice\narg\n20\nlhs\ng\n9\ntwice\n10\n[3, 1, 2]\n1\n7\n7\n7\nOk(8)\nErr(no)\n7\n[1, 2]\n7\n",
        "管道的解释器基准变了"
    );
    run_three_way("pipe", PIPE_THREE_WAY);
}

/// ADR 0041 §5.1 / 复核 P0：实例管道的接收者必须先于显式实参求值。
///
/// `arg()` 会把 `xs` 换成 [3, 4]；管道的 LHS 必须取旧值 [1, 2]，第二行普通调用
/// 才能看到新值。三路必须都是 1 / 3（修前解释器是 3 / 3）。
const PIPE_RECEIVER_MUTATION: &str = r#"var xs = [1, 2]
fn arg() -> Integer {
    xs = [3, 4]
    0
}
print(xs |> List.get(arg()))
print(xs.get(arg()))
"#;

#[test]
fn pipe_receiver_is_evaluated_before_arguments_three_way() {
    let expected = henosis::eval::run(PIPE_RECEIVER_MUTATION).expect("解释器执行失败");
    assert_eq!(expected, "1\n3\n", "接收者必须先于实参求值");
    run_three_way("pipe-receiver-mutation", PIPE_RECEIVER_MUTATION);
}
