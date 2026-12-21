//! C 后端的**语义**验收：产物跑起来的输出必须与**解释器**逐字节一致。
//!
//! 这条测试的历史值得记住：它原本比的是「两条 C 路径（旧直译 `cbackend` 与
//! `ir_to_c`）的产物逐字节相同」。那个判据**只证明两条路径一致，不证明任意一条是对的**
//! ——「捕获闭包在两条 C 路径上都报错」的时期，测试一直是绿的，而真相是两条都不支持，
//! 只有解释器与 `ir_to_llvm` 支持。旧直译退役后连第二份 C 实现都没有了，所以基准换成
//! 唯一可信的东西：**解释器**（ADR 0033 §4 的 P2 验收）。
//!
//! 判据现在与 `native_parity` 同源（都是「产物输出 == 解释器」），但**覆盖集不同**，
//! 重复是有意的：
//!
//! | 测试 | 运行对拍的程序 |
//! |---|---|
//! | 本文件 | `examples/runnable` 全部 38 个 + 16 个内联用例 + 跨语料程序若干 |
//! | `native_parity` | 21 个内联程序（三路：解释器 / C / LLVM） |
//!
//! 两边都保留：`native_parity` 管 LLVM 与三路一致，本文件管 C 产物在**样例语料**上的语义。
//! 合并会丢掉其中一边的覆盖面（见 `docs/l1-retirement-plan.md` §5）。

mod common;

use henosis::parser::{Node, NodeKind};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// `examples/runnable` 下的全部程序：C 产物跑出来的 stdout 必须与解释器相同。
///
/// 退役前这份清单的定义是「两条 C 路径产物逐字节相同」，因此只能收旧路径也编得过的
/// 程序——捕获闭包（`38-closure-capture`）被挤到单独的 `COVERED_MIR_ONLY`，用
/// 「旧路径必须仍报错」当判据。旧直译退役后那个判据失去意义，两份清单已合并：
/// 现在全部 44 个程序走同一个判据（产物运行结果 == 解释器）。
///
/// 下面的 `compared >= 38` 是**防止清单被悄悄删短**的下限阈值，不是条数（清单实为 44 条）。
const COVERED: &[&str] = &[
    "01-hello.henosis",
    "02-fib.henosis",
    "03-sum.henosis",
    "04-countdown.henosis",
    "05-enumerate.henosis",
    "06-collections.henosis",
    "07-records.henosis",
    "08-switch.henosis",
    "09-lambdas.henosis",
    "10-classes.henosis",
    "11-result.henosis",
    "12-interfaces.henosis",
    "13-tests.henosis",
    "14-maps.henosis",
    "15-stdlib.henosis",
    "16-regex-json.henosis",
    "17-time.henosis",
    "18-fs.henosis",
    "19-raw-strings.henosis",
    "20-log.henosis",
    "21-iter.henosis",
    "22-property.henosis",
    "23-fill.henosis",
    "24-alias.henosis",
    "25-slist.henosis",
    "26-maps-null.henosis",
    "27-metaprogramming.henosis",
    "28-macros.henosis",
    "29-cells.henosis",
    "30-overloads.henosis",
    "31-globals-shared.henosis",
    "32-hyphen-and-none.henosis",
    // 顶层闭包被普通函数调用：闭包定义统一排在用户函数之后，调用点在函数体里
    // —— 闭包（`hi_lam_N`）没有前置声明时就是「call to undeclared function」。
    "33-closure-from-function.henosis",
    // 函数返回 Map 后直接打印：打印回调（hi_valprint_N）的选择依据是 V 的静态类型。
    // 旧路径按 AST 反推、新路径直接读 MIR 的 Ty::Map，两边都要拿到同一个 V。
    "34-map-return.henosis",
    // 函数体内打印 Map：值打印器（hi_valprint_N）的定义排在所有函数之后，
    // 调用点却在函数体里 —— 没有前置声明就是「use of undeclared identifier」。
    "35-map-in-function.henosis",
    // 用户写的 `main` 就是入口（函数体内联）：MIR 路径此前把它当普通函数发射，
    // 与入口撞名（C: conflicting types for 'main' / LLVM: invalid redefinition）。
    "36-main-function.henosis",
    // break / continue / 分区循环：`runnable` 集长期缺这三类构造，
    // 于是「35/35」掩盖了它们在原生后端上的缺口。
    "37-loop-control.henosis",
    // 捕获闭包：旧直译**明确拒绝**（`C 后端暂不支持捕获环境的 lambda`），
    // 所以旧判据下它只能待在 `COVERED_MIR_ONLY` 里「断言旧路径报错 + 新路径生成」。
    // 现在基准是解释器：C 产物必须把 `0 / 2` 这两个快照值印出来。
    "38-closure-capture.henosis",
    // `comptime` 出现在**语句位置**（不是 let 初值）：`is_expression_kind` 以前只认
    // `MacroCall`、不认 `Macro`，语句位置的 `comptime { … }` 落进兜底报错，
    // 而解释器照常跑。同一轮还把「块尾赋值」统一成 `Value::Assign`——否则
    // 「前导有副作用 + 尾值另有表达式」的块两个后端各自猜错（42 / 1 / 1）。
    "39-comptime-statement.henosis",
    // 闭包别名（F-3）：`let g = f` 是**值拷贝**。下降侧按「同一个 id、不同槽」登记，
    // MIR 的 `Callee::Closure { id, slot }` 把调用点的槽带下来——按 id 反查槽会读到
    // 原始绑定，`f` 重新赋值后 `g(1)` 就调错实例（2026-11-28 的三路实测）。
    "40-closure-alias.henosis",
    // 内联聚合表达式直接打印：`print` 的形状分派只认 `Load(槽)`，列表字面量 /
    // 记录构造落进兜底报「尚未支持打印该表达式」——变量能打、内联不能
    // （`ir_to_c::list_kind` 那一轮修的就是它，见 `tests/native_parity.rs` 的三路用例）。
    "46-print-inline-aggregates.henosis",
    // switch 模式常量：布尔字面量以前在 C 里是未声明标识符、在 LLVM 里被编成
    // union 变体编号（true → 0、false → 1），而布尔的表示是 0 / 1 ——
    // `let b = true` 的 switch 因此静默走了 `false` 分支（解释器说 yes）。
    "47-switch-patterns.henosis",
    // 语句位置的 switch / if 后还有代码：两个后端以前都把分支体发成 return，
    // 后面的语句全成死代码，而 C 侧对**块形态**的分支尾又反向丢掉值（印 0）。
    // 这条是「只在特定形态下才错」的那一类：runnable 里原有的语句 switch
    // 恰好都在函数体最后一条，两种发法结果相同，所以一直没暴露。
    "64-switch-statement-position.henosis",
    // switch 模式位置上的裸名字绑定（`x => …`）：`x` 与 `_` 的匹配范围相同，
    // 只是多了一次「把被匹配值绑到槽」。C 侧原先在这里报「尚未支持该分支模式」，
    // 而解释器一直在跑——同一份程序两条腿两种行为。
    "65-bare-name-bind.henosis",
    "66-pipeline.henosis",
];

fn runnable(name: &str) -> Option<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/runnable")
        .join(name);
    fs::read_to_string(path).ok()
}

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

/// 本次调用独占的临时目录（目录名含 pid + 计数器，见 `tests/common/mod.rs`）。
///
/// **每次调用都是新目录**：需要「构建与运行指向同一处」时，先取一次再复用。
fn work_dir() -> common::ScratchDir {
    common::ScratchDir::new("ir-path-parity")
}

/// 走真实 CLI 生成 C 产物并运行，返回 stdout。
///
/// 与 `native_parity` 同一个理由走 `CARGO_BIN_EXE_henosis` 而不是手搓 clang：手搓时只把
/// `cbackend_runtime.c` 当第二个翻译单元参与链接，**不链 henosis-rt 静态库**，于是
/// `18-fs` / `16-regex-json` / `17-time` 这些调 `rt_*` 的程序会「undefined reference」。
/// 那样这条测试就覆盖不到标准库——而标准库正是三个后端重复实现最多的区域。
///
/// `HENOSIS_C_DIRECT` 显式清掉：旧直译已经退役，这个开关只可能从外部环境漏进来，
/// 不能让它把测试悄悄指回一条「已经不存在的路径」还看起来是绿的。
fn c_stdout(name: &str, src: &str) -> String {
    let dir = work_dir();
    let src_path = dir.join(format!("{name}.henosis"));
    fs::write(&src_path, src).unwrap();
    let exe = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let build = Command::new(env!("CARGO_BIN_EXE_henosis"))
        .env_remove("HENOSIS_C_DIRECT")
        .arg("build")
        .arg(&src_path)
        .arg(format!("--out={}", exe.display()))
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{name}: C 后端构建失败\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&exe).output().unwrap();
    assert!(
        run.status.success(),
        "{name}: C 产物运行失败（退出码 {:?}）\n{}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
    String::from_utf8_lossy(&run.stdout).into_owned()
}

/// 判据本体：解释器是基准，C 产物必须逐字节复述它。
///
/// `slug` 只用于临时文件名：用例名里有中文与空格，而 msys 的 clang 在非 ASCII
/// 中间产物名上会「cannot find ...o」（实测对内联用例名直接失败），所以文件名一律 ASCII。
fn assert_matches_the_interpreter(name: &str, slug: &str, src: &str) -> String {
    let expected = henosis::eval::run(src).unwrap_or_else(|e| {
        panic!(
            "{name}: 解释器失败（基准本身跑不起来）{}: {}",
            e.line, e.message
        )
    });
    let actual = c_stdout(slug, src);
    assert_eq!(
        actual, expected,
        "{name}: C 产物输出与解释器不一致（解释器是唯一基准）"
    );
    expected
}

/// `examples/runnable` 的全部程序：C 路径跑出来的输出必须与解释器一致。
#[test]
fn ir_path_matches_the_interpreter_on_covered_programs() {
    if !have_compiler() {
        eprintln!("跳过：找不到 C 编译器（可用 HENOSIS_CC 指定）");
        return;
    }
    let mut compared = 0;
    for name in COVERED {
        let Some(src) = runnable(name) else {
            panic!("{name} 不存在");
        };
        let stem = name.trim_end_matches(".henosis");
        assert_matches_the_interpreter(stem, stem, &src);
        compared += 1;
    }
    assert!(
        compared >= 38,
        "只对拍了 {compared} 个程序 —— COVERED 覆盖面退化"
    );
}

/// 不支持的构造必须**明确报错**，不能静默产出编译不过或语义错误的 C。
///
/// 旧版这条测试形同虚设：`Ok(_) => {}` 与 `Err => 文案非空` 两条分支都放行，等于
/// 「既不要求成功，也不要求报错」。判据改成单向的：**必须**返回 Err，且文案说清是
/// 「不支持」。
///
/// 用例选「嵌套列表」而不是随便挑一个：解释器**能**运行它（`[[1], [2]]` 印得出来），
/// 所以这是 C 后端的能力缺口，不是输入非法——正是「明确报错而不是硬编」该管的情形。
/// 哪天 `ir_to_c` 支持了 `List<List<T>>`，这条测试会红，那时应当把它改成
/// 「生成 + 与解释器对拍」而不是删掉。
///
/// **2026-12-19 换过一次用例**（容器 PR1 / parity 基线 `matrix/m03-list-of-lists`）：
/// `List<List<T>>` 已经落地，上面那句约定按时兑现——嵌套列表改为
/// `nested_lists_generate_and_match_the_interpreter` 的「生成 + 对拍」。
/// 「必须明确报错」这条判据本身没有删，而是钉在**还没有表示**的同类形态上：
/// `for row in xs`（`xs: List<List<Integer>>` 的元素迭代）。
///
/// **2026-12-21 又换过一次**（`8a7e3d5`）：嵌套列表的元素迭代也落地了，
/// `for row in xs` 现在两个后端都能生成、且与解释器逐字节一致（`[1, 2]` / `[3]`）。
/// 按同一句约定，它迁进 `nested_lists_generate_and_match_the_interpreter` 做对拍，
/// 判据改钉在**Map 的值槽放下列表**（`Map<Text, List<Integer>>`）：解释器能跑
/// （`m.length` 印 `1`），而两个原生后端都没有列表值的表示。选它是因为
/// 它背后只有**一个**判决点（`ir_to_c::map_value_kind`，两侧共用），
/// 不会再出现「某一侧偷偷落地、这条测试还在假装有缺口」。
#[test]
fn unsupported_construct_is_rejected_loudly() {
    let src = "let m: Map<String, List<Integer>> = { \"a\": [1, 2] }\nprint(m.length)\n";
    let expected = henosis::eval::run(src).expect("解释器应当能跑「Map 的值槽里放列表」");
    assert_eq!(expected, "1\n", "解释器对「Map 的值槽放列表」的输出变了");
    let mir = henosis::lower::lower_source(src).expect("下降应当成功");
    match henosis::ir_to_c::compile(&mir) {
        Ok(c) => panic!("Map 的值槽放列表在 C 路径上还没有表示，却生成了产物：\n{c}"),
        Err(error) => assert!(
            error.contains("尚未支持") || error.contains("不支持"),
            "报错没有说清是「不支持」：{error}"
        ),
    }
}

/// `List<List<T>>` 的 C 产物必须逐字节复述解释器（原「明确拒绝」那条的兑现）。
///
/// 2026-12-21（`8a7e3d5`）补上第二个用例：**元素迭代**（`for row in xs`）
/// 原本被钉在 `unsupported_construct_is_rejected_loudly` 的「必须拒绝」那一侧，
/// 现在 C 侧也能生成、且与解释器一致，于是按当时的约定迁到这里做对拍。
#[test]
fn nested_lists_generate_and_match_the_interpreter() {
    let src = "let xs = [[1], [2]]\nprint(xs)\n";
    assert_eq!(
        assert_matches_the_interpreter("嵌套列表", "nested-list", src),
        "[[1], [2]]\n"
    );
    let iter = "let xs = [[1, 2], [3]]\nfor row in xs {\n    print(row)\n}\n";
    assert_eq!(
        assert_matches_the_interpreter("嵌套列表元素迭代", "nested-list-iter", iter),
        "[1, 2]\n[3]\n",
        "C 路径的嵌套列表元素迭代与解释器不一致"
    );
}
/// 两个原生后端都**必须明确拒绝**同一段源码，且文案里带上指定的关键词。
///
/// 与 `unsupported_construct_is_rejected_loudly` 的分工：那条钉「C 侧单独拒绝」，
/// 这条钉「**两个后端**对同一段程序给出同一条理由」——嵌套列表的容器一致性闸门
/// 正是这样一族的判据（静默错值比拒绝严重得多）。
fn assert_both_backends_reject(name: &str, src: &str, needle: &str) {
    let mir = henosis::lower::lower_source(src).expect("下降应当成功");
    match henosis::ir_to_c::compile(&mir) {
        Ok(_) => panic!("{name}: C 后端应当明确拒绝，却生成了产物"),
        Err(error) => assert!(
            error.contains(needle),
            "{name}: C 侧的文案不含 {needle:?}：{error}"
        ),
    }
    match henosis::ir_to_llvm::compile(&mir) {
        Ok(_) => panic!("{name}: LLVM 后端应当明确拒绝，却生成了产物"),
        Err(error) => assert!(
            error.contains(needle),
            "{name}: LLVM 侧的文案不含 {needle:?}：{error}"
        ),
    }
}

/// 声明 `List<List<Number>>` 而字面量的内层列表是整数容器（`hi_ilist` ≠ `hi_vlist`）。
///
/// 修之前这是**静默错值**：C 印 `[[2], 6.95148441688727e-310]`、
/// `print(xs == xs)` 什么都不输出；LLVM 在参数 / 字段 / 返回三处同样错值。
/// 现在两个后端都在生成期拒绝（逐元素核容器，再核是否等于声明）。
#[test]
fn nested_list_container_mismatch_is_rejected_by_both_backends() {
    // 首现即声明（顶层 `let` 在 MIR 里是 `Assign`）。
    assert_both_backends_reject(
        "嵌套列表：整数内层落在数值声明下",
        "let xs: List<List<Number>> = [[1], [2]]\nprint(xs)\n",
        "拒绝生成这个嵌套列表",
    );
    // 槽达当元素。
    assert_both_backends_reject(
        "嵌套列表：槽达作内层",
        "let a = [1]\nlet xs: List<List<Number>> = [a]\nprint(xs)\n",
        "拒绝生成这个嵌套列表",
    );
    // 形参位置。
    assert_both_backends_reject(
        "嵌套列表：形参契约",
        "fn show(g: List<List<Number>>) {\n    print(g)\n}\nshow([[1], [2]])\n",
        "拒绝生成这个嵌套列表",
    );
    // 记录字段的构造。
    assert_both_backends_reject(
        "嵌套列表：记录字段构造",
        "record R { xs: List<List<Number>> }\nlet r = R(xs: [[1], [2]])\nprint(r.xs)\n",
        "拒绝生成这个嵌套列表",
    );
    // 返回值。
    assert_both_backends_reject(
        "嵌套列表：返回值",
        "fn mk() -> List<List<Number>> {\n    [[1], [2]]\n}\nprint(mk())\n",
        "拒绝生成这个嵌套列表",
    );
}

/// **P0-R**：闸门必须取**值的静态 Ty**，不能只在「值是列表字面量」时核对。
///
/// `List<List<Integer>>` 的槽达 / 调用 / 形参 / 字段 / 返回值 / 重赋值 / `if` 两支
/// 落到 `List<List<Number>>` 上时，`hi_rlist` 的元素仍是按 `hi_ilist` 装箱的副本，
/// 而打印器按声明的 `hi_vlist` 解释它——**静默错值**。修之前 C 印指针、LLVM 印
/// `[[0]]`，而这些程序在基线 `1dc2edfa` 上两后端都是明确拒绝的。
#[test]
fn nested_list_non_literal_widening_is_rejected_by_both_backends() {
    // 1. 读槽
    assert_both_backends_reject(
        "P0-R：槽达加宽",
        "let a: List<List<Integer>> = [[1]]\nlet xs: List<List<Number>> = a\nprint(xs)\n",
        "拒绝生成这个嵌套列表",
    );
    // 2. 函数调用返回
    assert_both_backends_reject(
        "P0-R：调用返回加宽",
        "fn g() -> List<List<Integer>> => [[1]]\nlet xs: List<List<Number>> = g()\nprint(xs)\n",
        "拒绝生成这个嵌套列表",
    );
    // 3. 形参
    assert_both_backends_reject(
        "P0-R：形参加宽",
        "fn f(xs: List<List<Number>>) -> Integer => xs.length\nlet a: List<List<Integer>> = [[1]]\nprint(f(a))\n",
        "拒绝生成这个嵌套列表",
    );
    // 4. 记录字段构造
    assert_both_backends_reject(
        "P0-R：字段构造加宽",
        "record Bag4 { xs: List<List<Number>> }\nlet a: List<List<Integer>> = [[1]]\nlet b = Bag4(xs: a)\nprint(b.xs)\n",
        "拒绝生成这个嵌套列表",
    );
    // 5. return
    assert_both_backends_reject(
        "P0-R：返回值加宽",
        "fn h() -> List<List<Number>> {\n    let a: List<List<Integer>> = [[1]]\n    return a\n}\nprint(h().length)\n",
        "拒绝生成这个嵌套列表",
    );
    // 6. 重赋值
    assert_both_backends_reject(
        "P0-R：重赋值加宽",
        "var xs: List<List<Number>> = [[1.5]]\nlet a: List<List<Integer>> = [[1]]\nxs = a\nprint(xs)\n",
        "拒绝生成这个嵌套列表",
    );
    // 7. if 表达式（一支槽达、一支字面量）
    assert_both_backends_reject(
        "P0-R：if 表达式加宽",
        "let a: List<List<Integer>> = [[1]]\nlet b: List<List<Number>> = if a.length == 1 then a else [[1.5]]\nprint(b)\n",
        "拒绝生成这个嵌套列表",
    );
    // 8. if 表达式（两支都是字面量）
    assert_both_backends_reject(
        "P0-R：if 两支都是字面量",
        "let c = 1 < 2\nlet xs: List<List<Number>> = if c then [[1]] else [[9]]\nprint(xs)\n",
        "拒绝生成这个嵌套列表",
    );
}

/// **P0-S1 / S2 / S3**：值的静态 Ty 还要跟得上**字段链 / 方法 / 闭包**三种来源。
///
/// - S1：`field_declared_ty` / `field_static_ty` 以前要求基座是槽，`o.inner.xss`（基座是
///   另一个字段）取不到 Ty → 闸门放行 → 加宽落位按错容器读；
/// - S2：`value_static_ty` 缺 `Callee::Method`，`b.get()` 同理；
/// - S3：闭包返回嵌套列表——C 的 `closure_ret_ctype` 用 `Self::ctype` 生成 `hi_ilist`
///   返回类型（**非法 C**），无标注的闭包更是 `hi_int`。
#[test]
fn nested_list_field_chain_and_callee_returns_are_rejected_by_both_backends() {
    // S1：嵌套字段链（基座非槽）
    assert_both_backends_reject(
        "P0-S1：嵌套字段链",
        "record Inner3 { xss: List<List<Integer>> }\nrecord Outer3 { inner: Inner3 }\nlet o = Outer3(inner: Inner3(xss: [[1]]))\nlet xs: List<List<Number>> = o.inner.xss\nprint(xs)\n",
        "拒绝生成这个嵌套列表",
    );
    // S1 + 函数返回的字段（`mk8().xss`）
    assert_both_backends_reject(
        "P0-S1：函数返回值的字段",
        "record Bag8 { xss: List<List<Integer>> }\nfn mk8() -> Bag8 => Bag8(xss: [[1]])\nlet xs: List<List<Number>> = mk8().xss\nprint(xs)\n",
        "拒绝生成这个嵌套列表",
    );
    // S2：类方法返回
    assert_both_backends_reject(
        "P0-S2：类方法返回",
        "class Box3(let rows: List<List<Integer>>) {\n    fn get() -> List<List<Integer>> => rows\n}\nlet b = Box3(rows: [[1]])\nlet xs: List<List<Number>> = b.get()\nprint(xs)\n",
        "拒绝生成这个嵌套列表",
    );
    // S3：闭包（有标注）返回
    assert_both_backends_reject(
        "P0-S3：闭包标注返回",
        "let f = () -> List<List<Integer>> => [[1]]\nlet xs: List<List<Number>> = f()\nprint(xs)\n",
        "拒绝生成这个嵌套列表",
    );
    // S3：闭包（未标注）返回 —— 明确拒绝并要求补标注
    assert_both_backends_reject(
        "P0-S3：闭包未标注返回",
        "let f = () => [[1]]\nlet xs: List<List<Integer>> = f()\nprint(xs)\n",
        "必须标注返回类型",
    );
}

/// 同一个嵌套列表里**内层容器不一致**（`[[1.5], [2]]`）：两个后端都必须明确拒绝。
///
/// 修之前 LLVM **构建成功并静默印错值**（`[[1.5], [0.0]]`，反向 `[[2], [1.5]]` 给
/// `[[2], [2]]`）——`list_literal_container` 只看首个内层列表。
#[test]
fn nested_list_mixed_inner_containers_are_rejected_by_both_backends() {
    assert_both_backends_reject(
        "嵌套列表：混合内层（首浮点）",
        "let xs: List<List<Number>> = [[1.5], [2]]\nprint(xs)\n",
        "内层列表容器不一致",
    );
    assert_both_backends_reject(
        "嵌套列表：混合内层（首整数）",
        "let xs: List<List<Number>> = [[2], [1.5]]\nprint(xs)\n",
        "内层列表容器不一致",
    );
}

/// **三层**嵌套（`[[a]]`，a: List<Integer>）：内层是记录 / 列表容器，打印需要递归键。
///
/// 修之前 LLVM 静默把指针当整数印（`[[2891827543072]]`）——`list_literal_container`
/// 对「内层字面量里又是列表」兜了 `%hi_ilist`，永远走不到 `%hi_rlist` 的明确拒绝。
#[test]
fn nested_list_three_levels_are_rejected_by_both_backends() {
    assert_both_backends_reject(
        "三层嵌套",
        "let a = [1]\nprint([[a]])\n",
        "还不能打印元素是",
    );
}

/// 内联源码的并行对拍：不必往 examples 里加文件，也能钉住新支持的构造。
///
/// COVERED 只能验证「已经在 examples 里的程序」；新支持的构造可能暂时没有对应程序。
/// 每个用例都是「C 产物输出 == 解释器」，注释里记的是它当年钉住的缺陷，不要删。
#[test]
fn inline_cases_match_the_interpreter() {
    if !have_compiler() {
        eprintln!("跳过：找不到 C 编译器（可用 HENOSIS_CC 指定）");
        return;
    }
    let cases: Vec<(&str, &str)> = vec![
        (
            "for 单绑定 + 列表字面量",
            "let xs = [10, 20, 30]\nvar total = 0\nfor x in xs {\n    total += x\n}\nprint(total)\n",
        ),
        (
            "for 双绑定",
            "let xs = [1, 2, 3]\nfor i, x in xs {\n    print(i)\n    print(x)\n}\n",
        ),
        (
            "插值：两个变量",
            "let i = 3\nlet x = \"abc\"\nprint(\"{i}: {x}\")\n",
        ),
        // 布尔变量：两条 C 路径都必须走 hi_print_bool / hi_fmt_bool，而不是
        // hi_print_int / hi_fmt_int。旧路径曾在登记层把 Boolean 并进 ints 集合，
        // 于是「表达式位置 true、变量位置 1」（0034 §6.1 第五例）。
        (
            "布尔变量：直接打印与插值",
            "let a = 1 < 2\nlet b = 1 > 2\nprint(a)\nprint(b)\nprint(\"{a} and {b}\")\n",
        ),
        (
            "布尔变量：赋值收窄",
            "var c = false\nlet a = 2 > 1\nc = a\nprint(c)\n",
        ),
        // 布尔槽收整数 / 整数槽收布尔：打印分派要跟着**当前**值语义走，
        // 不能只看声明时的 C 类型（`hi_int` 的槽里放布尔时也得印 true）。
        (
            "布尔↔整数：赋值后打印语义跟着换",
            "var n = 0\nn = 1 < 2\nprint(n)\nprint(\"{n}\")\n",
        ),
        // 表达式位置的 if：GNU 语句表达式 + 输出槽（分支里的临时语句进各自块）。
        (
            "表达式 if",
            "let mode = 3\nlet v = if mode > 0 then \"yes\" else \"no\"\nprint(v)\n",
        ),
        // 文本列表：稀疏列表 hi_slist（元素是指针数组），值由 hi_slist_from 拼。
        (
            "文本列表字面量",
            "let parts = [\"ge\", \"t\"]\nprint(parts.join(\"\"))\n",
        ),
        // 记录返回值：`return <记录>` 的零值必须是复合字面量，返回类型也必须认得。
        (
            "记录返回值",
            "record P {\n    a: Integer\n}\nfn mk(x: Integer) -> P {\n    return P(a: x)\n}\nlet p = mk(3)\nprint(p.a)\n",
        ),
        // 区间分区：`0..7 with 3 parts` 的元素不是列表元素，按「下界 + 偏移」算。
        (
            "区间分区循环",
            "main() {\n    for i, x in 0..7 with 3 parts { print(\"{i}={x}\") }\n}\n",
        ),
        // 文本相等：两侧都是**函数调用**，形态里没有「Text」这个词。
        // `ir_to_c::value_is_text` 曾对 `Callee::Function` 返回 false（`_ => false`），
        // 于是 `==` 退化成指针比较，静默印 false（解释器 / LLVM / 旧 C 路径都是 true）。
        (
            "文本相等：函数调用返回的文本",
            "fn cat(a: String, b: String) -> String => \"{a}{b}\"\n\nprint(cat(\"a\", \"b\") == cat(\"a\", \"b\"))\n",
        ),
        // `T?` 的返回类型：`ctype` 的 `_ => "hi_int"` 曾把 `String?` 声明成 `hi_int f()`，
        // `option_ctype` 的 `_ => "hi_opt_int"` 又把 `??` 的临时量声明成 `hi_opt_int`。
        // 两条必须一起改，只改一条仍然报同一个 C 错误。
        (
            "可空返回类型与 ??",
            "fn f() -> String? {\n    \"x\"\n}\n\nprint(f() ?? \"none\")\n",
        ),
        // 函数体里的闭包绑定：`Stmt::Decl` 曾漏了「初值是闭包就不发 C 变量」这条
        // （`Stmt::Assign` 早就有了），生成 `hi_int f = hi_lam_0;`。
        (
            "函数体内闭包绑定",
            "fn g() -> Integer {\n    let f = (x: Integer) => x + 1\n    f(1)\n}\n\nprint(g())\n",
        ),
        // 递归 + 表达式 if 作为函数体的尾表达式（`examples/bench/light/01-fib.henosis` 的最小形状）。
        //
        // 根因在**下降阶段**，两个后端只是忠实照 MIR 办事：`lower_if` 原先只挑 Block 子节点
        // 当分支，表达式 if 的两个分支于是被降成语句——else 整段丢掉、then 的值降成一句
        // `Stmt::Expr`，函数体尾值为空。产物里是 `if (n < 2) { return n; } return 0;`，
        // `fib(10)` 静默印 0（解释器 55，LLVM 0）。
        //
        (
            "递归 + 表达式 if 尾表达式",
            "fn fib(n: Integer) -> Integer {\n    if n < 2 then n else fib(n - 1) + fib(n - 2)\n}\nprint(fib(10))\n",
        ),
        // 索引里的 `then` 副作用（`examples/scenarios/algorithms/02-primes` 的最小形状）：
        // `then` 的临时槽初值是一次 `Load(Slot(count))`，C 生成侧 `Value::Sequence` 那条
        // prelude Decl 的类型推断原先只认字面量 / 列表 / 映射，读槽落进 `hi_result` 兜底，
        // 于是 `hi_result $then = count;` 与使用侧 `hi_int hi_t2 = $then;` 打架——clang 直接拒绝，
        // 而同一程序走 LLVM 能构建、输出与解释器一致（2026-11-28 实测）。
        (
            "索引里带 then 的副作用",
            "var xs = [ ... 8 ]\nvar count = 0\nfn fill(n: Integer) -> Integer {\n    for i in 1...n {\n        xs[count then count += 1] = i * 10\n    }\n    count\n}\nprint(fill(3))\nprint(xs)\n",
        ),
        // 赋值**当值**（`if c then x else x = …`）：赋值是表达式，值是赋进去的值。
        // MIR 的 `Value` 以前没有赋值变体，分支里的赋值只能当语句、值当场丢掉：
        // `find` 在非根结点返回默认 0 → 并查集树写坏 → 最后那句 `when` 永不成立，
        // 而 C 产物照样构建成功、退出码 0（`scenarios/algorithms/01-unite.henosis`，
        // 2026-11-28 实测）。
        (
            "赋值当值：分支尾返回赋进去的值",
            "let parent = [ ... 5 ]\n\nfn find(x: Integer) -> Integer {\n    if parent[x] == x then x else parent[x] = find(parent[x])\n}\n\nmain() {\n    for i in 0..5 { parent[i] = i }\n    parent[1] = 0\n    print(find(1))\n    print(parent)\n}\n",
        ),
        // 链式赋值：右结合，值从内层往外传（`print(p = q = 3)` 印 3）。
        // 这一条钉住「赋值表达式可以嵌套」——折成「语句 + 读回」的实现会在这里露馅。
        (
            "链式赋值当值",
            "var p = 0\nvar q = 0\nprint(p = q = 3)\nprint(p)\nprint(q)\n",
        ),
        // 内联列表字面量直接打印：打印分派原先按**值的形状**选打印器，而形状里
        // 没有「列表字面量」这一支（只有 `Load(槽)` 查得到 `hi_ilist`），于是
        // `let a = [1, 2, 3]` + `print(a)` 能跑、`print([1, 2, 3])` 报
        // 「ir_to_c 尚未支持打印该表达式」。文本列表与段修饰符各自是另一条产物
        // （`hi_slist` / 全零数组 + 写入），所以一并钉住。
        (
            "内联列表字面量直接打印",
            "print([1, 2, 3])\nprint([ ... 3 ] filled with 0)\nprint([ ... 5 ] started with [1, 2, 3] started with [4, 5])\nprint([\"a\", \"b\"])\nprint([])\n",
        ),
        // 记录构造与值位置 switch 同样是「内联聚合」：`Callee::Construct` 与
        // `Match` 的整数分支都不在打印分派的形状表里（后者报「hi_int 还没有打印器」）。
        (
            "内联记录构造与 switch 直接打印",
            "record P {\n    a: Integer\n}\n\nlet j = 2\nprint(P(a: 3))\nprint(switch j {\n    1 => 10\n    2 => 20\n    _ => 30\n})\n",
        ),
    ];
    for (index, (name, src)) in cases.iter().enumerate() {
        assert_matches_the_interpreter(name, &format!("inline-{index:02}"), src);
    }
}

/// 全语料（`examples/` 下全部 `.henosis`）的**生成守卫 + 跨语料运行验证**。
///
/// 旧版这条测试的判据是「旧直译能编过、新路径也必须能生成」——用旧路径当筛子。
/// 旧路径退役后筛子没了，于是判据换成三份**显式的缺口账本**：
///
/// | 账本 | 含义 |
/// |---|---|
/// | `KNOWN_LOWER_GAPS` | 下降阶段就不行（不是 C 后端的账；旧直译同样编不过） |
/// | `KNOWN_GENERATION_GAPS` | 下降成功、C 生成失败的已知缺口 |
/// | `KNOWN_RUNTIME_GAPS` | 下降 + 生成都成功，但产物构建失败或输出与解释器不一致 |
///
/// 三份账本都是**严格集合**：账本外的失败算回归，账本里已经不再失败的算「该销账了」。
/// 这样缺口不会烂在测试里变成噪音，也不会被悄悄当成常态。
///
/// 运行验证只对「解释器能跑出确定输出」的程序做（同一个程序跑两遍、必须逐字节相同），
/// 这正是旧版缺的那一环：`basic/16-testing` 之类的程序以前只验过「生成得出来」，
/// 从没验过「跑得对」。
/// 检查阶段就被拒的语料（`check::check` 或解析诊断非空）。
///
/// 2026-11-30 新增这本账：`build` / `run` 在此之前都先跑完整 `check::check`
/// （`main.rs` 的 `reject_static_errors`），于是「`lower_source` 能过」不再等于
/// 「`henosis build` 能过」——两者之间多了一道静态门，这条测试只测前者。
///
/// **这不是「放宽测试」**：单列一本账比塞进 `KNOWN_LOWER_GAPS`（语义是「下降失败」）
/// 或 `KNOWN_RUNTIME_GAPS`（语义是「产物跑不对」）更准确，也更容易在修好时被发现。
///
/// 两条都是**真错误**，与解释器逐字一致：
/// - `16-testing`:17 `未定义的变量 order`
/// - `17-metaprogramming`:11 `未定义的变量 fnDef`
/// 它们以前能「生成成功」只是因为 `build` 不跑 check——那时候的放过才是缺陷。
const KNOWN_CHECK_GAPS: &[&str] = &[
    "basic/16-testing.henosis",
    "basic/17-metaprogramming.henosis",
];

/// 用了**语言尚未实现**的语法的设计样本——不要求能构建。
///
/// 与另外四本账的区别：那四本是「实现有缺口，应当修」；这本是「语法还没实现，
/// 用例只是在展示设计意图」。依据是 `examples/README.md:3`：
///
/// > 本目录存放**语法设计样本**（design samples）。除 `runnable/` 外，
/// > 这些文件**只保证可解析、可格式化、可检查**——解释器目前只覆盖语言子集，
/// > 不要用 `henosis test` 跑它们。
///
/// **判据是客观的，不是文件名**：进这本账的前提是 `unimplemented_payload_pattern`
/// 在这份源码的 AST 上真的找到「类名并集 + 载荷解构」的 switch 模式——
/// 那种模式解释器**永不命中**（见 `unimplemented_payload_pattern` 的注释）。
/// 有这种模式却不在账本里 → 报错；账本里有但找不到这种模式 → 也报错（销账）。
const KNOWN_UNIMPLEMENTED_SYNTAX: &[&str] = &[
    // `type Shape2D = Circle | Square` + `switch shape { Circle(c) => c.radius … }`：
    // 语言目前的 union 是**无载荷变体**的封闭集合（`type Action = Attack | Defend`），
    // 「类名并集 + 载荷解构」还没有被实现。
    "basic/10-inheritance.henosis",
];

const KNOWN_LOWER_GAPS: &[&str] = &[
    "basic/08-chain-and-pipeline.henosis",
    "basic/09-error-handling.henosis",
    "basic/12-data-and-processing.henosis",
    "basic/14-naming.henosis",
    "basic/15-modules.henosis",
    "demos/01-prettier-loop.henosis",
    "scenarios/01-web-api.henosis",
    "scenarios/02-cli-tool.henosis",
    "scenarios/03-little-game.henosis",
];

const KNOWN_GENERATION_GAPS: &[&str] = &[
    // `.get()` 的返回类型判不出来（决定比较 / 拼接是否按文本处理）
    "basic/03-bindings.henosis",
    // 插值里判不出值的类型（槽类型 hi_ilist）
    "basic/05-collections.henosis",
    // `hi_cell *` 上还没有 `get`
    "basic/07-closures.henosis",
    // 设计样本：`extend User` 的目标类型与 `Connection(url)` 都没有在本文件里声明，
    // 生成侧落到「未知函数 Connection」。下降本身已经通过（`this.<字段>` 已落地）
    "basic/11-composition-and-extension.henosis",
    // 跨模块调用：未知函数 add（模块解析不在 C 生成侧）
    "modules/main.henosis",
    // `Net.get` / `Net.post` 不在原生后端范围（'Net' 在两个后端里都还没有实现）；
    // 空 Map 字面量本身已支持（见 lower 的 map_literal_value_type_comes_from_entries）
    "network/19-net.henosis",
];

/// 下降 + 生成都成功、但产物构建失败或输出与解释器不一致的语料。
///
/// **判据仍然成立**：「跑不对比编不过更危险」，下一个静默错值应当记在这里，
/// 而不是放宽测试。
///
/// - `scenarios/algorithms/01-unite.henosis`（「赋值当值」在 MIR 里没有表示，
///   `find` 在非根结点静默返回 0）已随 `Value::Assign` 落地销账（2026-11-28）。
///
/// 曾经在这本账上的一条，现已销账（2026-11-29）：
///
/// - `basic/06-functions.henosis`：`Integer add2(a: Integer, b: Integer) => a + b`
///   （**返回类型前置**的写法）的返回类型没有进 AST——`parse_block_stmt` 把它当成
///   声明关键字 `pos += 1` 吃掉了，`Fn` 节点里既没有 `text` 也没有 `Type` 子节点，
///   于是 `settle_unannotated_returns` 把它当无标注函数结算成 `Text`（C 里
///   `const char*`），函数体却返回整数：
///   `incompatible integer to pointer conversion returning hi_int from const char*`。
///   以前这条用例在**解释器就失败**（`greet(name: "ada")` 报「需要 2 个实参」），
///   于是走 `skipped_nondeterministic` 被跳过、从未进到 C 构建那一步；默认值打通之后
///   它才第一次被真的编译。现在前置类型与 `-> T` 一样落成 `Type` 子节点，三路输出一致。
/// 曾经在这本账上的一条，现已挪去 `KNOWN_UNIMPLEMENTED_SYNTAX`（2026-12-01）：
/// `basic/10-inheritance.henosis` 的 C 编译失败不是类型推断缺口，而是它用了
/// 尚未实现的「类名并集 + 载荷解构」——见那本账的注释。
const KNOWN_RUNTIME_GAPS: &[&str] = &[];

/// 未实现的**载荷解构模式**：`switch shape { Circle(c) => … }`，返回第一处给人看。
///
/// 解释器的 `match_pattern` 对 `NodeKind::Call` 模式只认 `Ok` / `Err` / `Json*`
/// 这几种带载荷的构造，其余一律 `return Ok(None)`——**永不命中**。
/// 语言目前的 union 是**无载荷变体**的封闭集合（`type Action = Attack | Defend`），
/// 「类名并集 + 载荷解构」还没有被实现。
///
/// 这条判据是**客观的**（看 AST，不看文件名），所以账本不会变成「谁先加谁说了算」。
fn unimplemented_payload_pattern(root: &Node) -> Option<String> {
    // 与 `eval::match_pattern` 的 `NodeKind::Call` 分支一一对应。
    const IMPLEMENTED: &[&str] = &[
        "Ok",
        "Err",
        "JsonBool",
        "JsonNumber",
        "JsonString",
        "JsonObject",
        "JsonArray",
    ];
    fn walk(node: &Node, found: &mut Option<String>) {
        if found.is_some() {
            return;
        }
        if node.kind == NodeKind::Pattern {
            if let Some(inner) = node.children.first() {
                if inner.kind == NodeKind::Call {
                    if let Some(name) = inner.children.first().and_then(|c| c.text.clone()) {
                        if !IMPLEMENTED.contains(&name.as_str()) {
                            *found = Some(format!("{name}(…)"));
                            return;
                        }
                    }
                }
            }
        }
        for child in &node.children {
            walk(child, found);
        }
    }
    let mut found = None;
    walk(root, &mut found);
    found
}

fn walk_examples() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let mut stack = vec![root];
    let mut files = Vec::new();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "henosis") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

/// 这条集成测试逐个跑 `examples` 里解释器输出确定的样例，其中
/// `bench/heavy/01-fib` 的 `fib(32)` 在解释器里是 32 层深的大帧递归。
/// 测试线程默认栈只有 2 MiB，macOS(aarch64) 的帧更大时会刚好溢出
/// （CI 的 "has overflowed its stack"）。这里显式给一个 32 MiB 的测试线程：
/// **不改被测语义**，只是把「测试线程默认栈」这个与语言无关的默认值
/// 从判据里拿掉；生产路径（CLI 主线程）不受影响。
#[test]
fn every_lowerable_example_generates_and_the_deterministic_ones_run() {
    let handle = std::thread::Builder::new()
        .name("examples-parity".to_string())
        .stack_size(32 * 1024 * 1024)
        .spawn(run_all_lowerable_examples)
        .expect("无法创建遍历 examples 的测试线程");
    handle.join().expect("遍历 examples 的测试线程 panic");
}

fn run_all_lowerable_examples() {
    if !have_compiler() {
        eprintln!("跳过：找不到 C 编译器（可用 HENOSIS_CC 指定）");
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let mut generated = 0usize;
    let mut ran_here = 0usize;
    let mut skipped_nondeterministic: Vec<String> = Vec::new();
    let mut failures: Vec<String> = Vec::new();
    let mut observed_unimplemented: Vec<String> = Vec::new();
    let mut observed_check: Vec<String> = Vec::new();
    let mut observed_lower: Vec<String> = Vec::new();
    let mut observed_generation: Vec<String> = Vec::new();
    let mut observed_runtime: Vec<String> = Vec::new();

    for path in walk_examples() {
        let Ok(src) = fs::read_to_string(&path) else {
            continue;
        };
        let relative = path
            .strip_prefix(&root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        // 用了**语言尚未实现**的语法（类名并集 + 载荷解构）——设计样本允许，
        // 依据 `examples/README.md:3`。判据看 AST，不看文件名。
        {
            let parsed = henosis::parser::parse(&src);
            if let Some(what) = unimplemented_payload_pattern(&parsed.root) {
                observed_unimplemented.push(relative.clone());
                if !KNOWN_UNIMPLEMENTED_SYNTAX.contains(&relative.as_str()) {
                    failures.push(format!(
                        "{relative}: 用了尚未实现的载荷解构模式 {what}（union 目前只支持无载荷变体）"
                    ));
                }
                continue;
            }
        }
        let mir = match henosis::lower::lower_source(&src) {
            Err(error) => {
                observed_lower.push(relative.clone());
                if !KNOWN_LOWER_GAPS.contains(&relative.as_str()) {
                    failures.push(format!("{relative}: 下降到 MIR 失败 {error}"));
                }
                continue;
            }
            Ok(mir) => mir,
        };
        if let Err(error) = henosis::ir_to_c::compile(&mir) {
            observed_generation.push(relative.clone());
            if !KNOWN_GENERATION_GAPS.contains(&relative.as_str()) {
                failures.push(format!("{relative}: 生成 C 失败 {error}"));
            }
            continue;
        }
        generated += 1;

        // 静态门：`henosis build` / `run` 都会先跑这一套（`main.rs::reject_static_errors`），
        // 所以「能下降、能生成」不等于「build 会接受」。这里用同一批公开 API 复刻判据——
        // `first_parse_gap` 与 `check::check` 都是公开的，不另写规则。
        //
        // 位置在 `lower_source` / `ir_to_c::compile` **之后**：那两本账的语义是「下降 / 生成不行」，
        // 而这一本只收「前两者都行、但静态检查不过」的——放前面会把三本账全吃空。
        {
            let parsed = henosis::parser::parse(&src);
            let table = henosis::symbols::collect(&parsed.root);
            let errors = henosis::check::check(&parsed.root, &table);
            if !parsed.diags.is_empty()
                || henosis::parser::first_parse_gap(&src, &parsed).is_some()
                || !errors.is_empty()
            {
                observed_check.push(relative.clone());
                if !KNOWN_CHECK_GAPS.contains(&relative.as_str()) {
                    failures.push(format!(
                        "{relative}: 检查阶段就拒绝（`build` / `run` 会先拒，见 main.rs::reject_static_errors）"
                    ));
                }
                continue;
            }
        }

        // `examples/runnable` 的 38 个由上面那条测试逐个对拍，这里不重复跑（省一轮 clang）。
        if relative.starts_with("runnable/") {
            continue;
        }
        // 解释器跑不出「确定」输出（阶跃上限 / 不确定）就无法逐字节对拍，跳过。
        let (Ok(first), Ok(second)) = (henosis::eval::run(&src), henosis::eval::run(&src)) else {
            skipped_nondeterministic.push(relative.clone());
            continue;
        };
        if first != second {
            skipped_nondeterministic.push(relative.clone());
            continue;
        }
        let stem = relative.replace(['/', '.'], "_");
        // 产物路径只算一次：work_dir() 每次调用都给**新**目录，中途再取就找不到刚编出来的 exe。
        let dir = work_dir();
        let exe = dir.join(format!("{stem}{}", std::env::consts::EXE_SUFFIX));
        let verdict = Command::new(env!("CARGO_BIN_EXE_henosis"))
            .env_remove("HENOSIS_C_DIRECT")
            .arg("build")
            .arg(&path)
            .arg(format!("--out={}", exe.display()))
            .output()
            .map_err(|e| format!("无法启动构建：{e}"))
            .and_then(|build| {
                if !build.status.success() {
                    return Err(format!("构建失败（退出码 {:?}）", build.status.code()));
                }
                let run = Command::new(&exe)
                    .output()
                    .map_err(|e| format!("无法运行产物：{e}"))?;
                let actual = String::from_utf8_lossy(&run.stdout).into_owned();
                if actual == first {
                    Ok(())
                } else {
                    Err(format!(
                        "输出不一致\n--- 解释器 ---\n{first}--- C 产物 ---\n{actual}"
                    ))
                }
            });
        match verdict {
            Ok(()) => {
                ran_here += 1;
                if KNOWN_RUNTIME_GAPS.contains(&relative.as_str()) {
                    failures.push(format!(
                        "{relative}: 与解释器已经一致，请把它从 KNOWN_RUNTIME_GAPS 移除"
                    ));
                }
            }
            Err(reason) => {
                observed_runtime.push(relative.clone());
                if !KNOWN_RUNTIME_GAPS.contains(&relative.as_str()) {
                    failures.push(format!("{relative}: {reason}"));
                }
            }
        }
    }

    // 缺口账本必须与实测严格相等：没有「僵尸条目」，也没有账本外的新缺口。
    let check_ledger =
        |name: &str, known: &[&str], observed: &[String], failures: &mut Vec<String>| {
            let mut wanted: Vec<String> = known.iter().map(|s| s.to_string()).collect();
            let mut seen = observed.to_vec();
            wanted.sort();
            seen.sort();
            if wanted != seen {
                failures.push(format!(
                    "{name} 与实测不符：\n  账本里多出（已修复？）: {wanted:?}\n  实测: {seen:?}"
                ));
            }
        };
    check_ledger(
        "KNOWN_UNIMPLEMENTED_SYNTAX",
        KNOWN_UNIMPLEMENTED_SYNTAX,
        &observed_unimplemented,
        &mut failures,
    );
    check_ledger(
        "KNOWN_CHECK_GAPS",
        KNOWN_CHECK_GAPS,
        &observed_check,
        &mut failures,
    );
    check_ledger(
        "KNOWN_LOWER_GAPS",
        KNOWN_LOWER_GAPS,
        &observed_lower,
        &mut failures,
    );
    check_ledger(
        "KNOWN_GENERATION_GAPS",
        KNOWN_GENERATION_GAPS,
        &observed_generation,
        &mut failures,
    );
    check_ledger(
        "KNOWN_RUNTIME_GAPS",
        KNOWN_RUNTIME_GAPS,
        &observed_runtime,
        &mut failures,
    );

    assert!(
        failures.is_empty(),
        "{} 条问题：\n{}",
        failures.len(),
        failures.join("\n")
    );
    // 覆盖面地板：生成成功的程序数量不能掉，跨语料运行验证的数量也不能掉。
    assert!(
        generated >= 54,
        "只有 {generated} 个语料生成成功（此前是 54）——账本可能掩盖了回归"
    );
    assert!(
        ran_here >= 12,
        "只在 {ran_here} 个跨语料程序上做了运行验证（此前是 12；2026-11-28 把
         primes / unite 从那一轮运行时账本里销账后按实测上调）；         跳过的不可对拍程序：{skipped_nondeterministic:?}"
    );
}

/// 文本 `+` 的生成形态：**字符串拼接**，不是指针加法。
///
/// 这一条不看运行结果（运行结果由内联用例覆盖），而是钉住**产物形状**：
/// 曾经新路径生成 `return (a + b);`，C 编译器报 `invalid operands to binary expression`
/// （两个 `const char *` 相加），而解释器算出来是拼接。
#[test]
fn text_concat_is_generated_as_format_pool_concat() {
    let src = "fn cat(a: String, b: String) -> String => a + b\n\nprint(cat(\"a\", \"b\") == cat(\"a\", \"b\"))\n";
    let mir = henosis::lower::lower_source(src).expect("下降应当成功");
    let generated = henosis::ir_to_c::compile(&mir).expect("文本拼接必须能在 C 路径上生成");
    // 拼接走的是与插值同一块 fmt 池（运行时已有，不需要新函数）。
    assert!(
        generated.contains("hi_fmt_str("),
        "文本拼接应当落成 hi_fmt_str 追加，实际产物：\n{generated}"
    );
    // 绝不能退化成两个 const char* 相加。
    assert!(
        !generated.contains("(a + b)") && !generated.contains("(a+b)"),
        "文本拼接退化成了指针加法：\n{generated}"
    );
    // 比较仍然要走 strcmp（文本相等按内容比）。
    assert!(
        generated.contains("strcmp("),
        "文本相等应当落成 strcmp，实际产物：\n{generated}"
    );
}

/// `Json` 值进字符串插值：C 侧必须与解释器逐字节一致。
///
/// 运行时入口 `hi_json_display_text` 一直存在（`cbackend_native.c`），但没有
/// 生成器调用方；插值分派的两张类型表（值位置 `fmt_append_code`、print 位置
/// 的槽表与表达式表）都没有 Json 这一格，于是报「插值里无法判断值的类型」。
#[test]
fn json_interpolation_matches_the_interpreter() {
    if !have_compiler() {
        eprintln!("跳过：找不到 C 编译器（可用 HENOSIS_CC 指定）");
        return;
    }
    let src = r#"record R {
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
    let expected = assert_matches_the_interpreter("json-interpolation", "json-interp", src);
    assert_eq!(
        expected,
        "j=42 t=x n=null\ns=42\nr={a: 1}\n42\n",
        "Json 插值的解释器基准变了"
    );
}

/// 插值里的 Json 段**不能**退化成 `hi_print_int`（那会把指针低位印成数字）。
///
/// 这是本改动最容易变成「静默错值」的一格：print 位置的表达式表以
/// `_ => hi_print_int` 兜底，漏登记不会报错，只会印错。
#[test]
fn json_interpolation_does_not_fall_back_to_the_int_printer() {
    let src = "let j = Json.of(42)\nprint(\"v={j}\")\n";
    let mir = henosis::lower::lower_source(src).expect("下降应当成功");
    let generated = henosis::ir_to_c::compile(&mir).expect("Json 插值必须能在 C 路径上生成");
    assert!(
        generated.contains("hi_print_json_value"),
        "插值里的 Json 段应当走 hi_print_json_value，实际产物：\n{generated}"
    );
    assert!(
        !generated.contains("hi_print_int(({ hi_json"),
        "Json 段退化成了 hi_print_int（指针低位会印成数字）：\n{generated}"
    );
}

/// 记录值进字符串插值：C 侧必须与解释器一致。
///
/// `print(p)` 一直是好的（有生成的 `hi_print_<Record>`），只有**插值**没有：
/// C 侧插值有两条路径、两张表，记录都不在其中；而运行时没有「记录 → fmt 池」
/// 的入口（`hi_fmt_*` 全家没有记录版）。修法是按需生成写池版打印器
/// `hi_fmtprint_N`，与 `hi_print_<Record>` 逐字段同源。
///
/// 只覆盖 C 侧：LLVM 的记录插值仍未支持（明确报错），所以不能写三路用例。
#[test]
fn record_in_string_interpolation_matches_the_interpreter() {
    if !have_compiler() {
        eprintln!("跳过：找不到 C 编译器（可用 HENOSIS_CC 指定）");
        return;
    }
    let src = r#"record P {
    x: Integer
    s: Text
}

let p = P(x: 1, s: "hi")
print("p={p}")
let line = "q={p}"
print(line)
print("mix={p} {1 + 1} {p}")
print(p)
"#;
    let expected = assert_matches_the_interpreter("record-interpolation", "record-interp", src);
    assert_eq!(
        expected,
        "p=P { x: 1, s: hi }\nq=P { x: 1, s: hi }\nmix=P { x: 1, s: hi } 2 P { x: 1, s: hi }\nP { x: 1, s: hi }\n",
        "记录插值的解释器基准变了"
    );
}
/// 直接打印拼接结果：`print(a + b)` 必须选 `hi_print_str`。
///
/// 打印分派曾经只在「是否浮点」之间二选一，于是文本拼接的结果落到
/// `hi_print_int`，C 侧报「incompatible pointer to integer conversion
/// passing 'char *'」。
#[test]
fn printing_text_concat_selects_the_string_printer() {
    let src = "print(\"a\" + \"b\")\n";
    let mir = henosis::lower::lower_source(src).expect("下降应当成功");
    let generated = henosis::ir_to_c::compile(&mir).expect("打印文本拼接必须能生成");
    assert!(
        generated.contains("hi_print_str(({ char *hi_t"),
        "文本拼接的打印应当走 hi_print_str，实际产物：\n{generated}"
    );
    assert!(
        !generated.contains("hi_print_int(({ char *"),
        "文本拼接的打印退化成了 hi_print_int：\n{generated}"
    );
}

/// 混排（`Text + Integer`）按解释器的 Display 口径拼，**不再拒绝**。
///
/// 缺陷背景：解释器的 `add` 从第一天起就是「任一边是 Str 就 `format!("{a}{b}")`」，
/// 而两个后端各自报错——同一行程序 `run` 印 `n=5`、`build` 编不过。现在数值侧走
/// `hi_fmt_int` 追加，与插值（`"{n}"`）同一套运行时。
#[test]
fn mixed_text_and_number_addition_concatenates_by_display() {
    let src = "fn f(a: String, n: Integer) -> String => a + n\n\nprint(f(\"n=\", 5))\n";
    let mir = henosis::lower::lower_source(src).expect("下降应当成功");
    let generated = henosis::ir_to_c::compile(&mir).expect("文本 + 整数必须能在 C 路径上生成");
    assert!(
        generated.contains("hi_fmt_str("),
        "文本侧应当落成 hi_fmt_str 追加，实际产物：\n{generated}"
    );
    assert!(
        generated.contains("hi_fmt_int("),
        "整数侧应当落成 hi_fmt_int 追加，实际产物：\n{generated}"
    );
    // 绝不能退化成指针加法 / 类型转换。
    assert!(
        !generated.contains("(a + n)") && !generated.contains("(a+n)"),
        "混排拼接退化成了算术：\n{generated}"
    );
}

/// 文本复合赋值 `s += v` 走与 `+` **同一条**拼接路径，不生成 `(s += "b")`。
///
/// C 里 `const char* += char[2]` 直接编译不过；`s += 1` 更糟——那是**指针前移**，
/// C 认为合法、值是错的（解释器给 `a1`）。
#[test]
fn text_compound_assignment_uses_the_concat_path() {
    let src = "fn main() {\n    var s = \"a\"\n    s += \"b\"\n    s += 1\n    print(s)\n}\n";
    let mir = henosis::lower::lower_source(src).expect("下降应当成功");
    let generated = henosis::ir_to_c::compile(&mir).expect("文本 += 必须能在 C 路径上生成");
    assert!(
        generated.contains("hi_fmt_str(") && generated.contains("hi_fmt_int("),
        "文本 += 应当落成 fmt 池追加，实际产物：\n{generated}"
    );
    // 绝不能落成 C 的复合赋值：文本侧编译不过、数值侧是错值。
    assert!(
        !generated.contains("s += \"b\"") && !generated.contains("s += 1"),
        "文本 += 退化成了 C 的复合赋值：\n{generated}"
    );
}
/// 没有追加器的类型（容器 / 记录）必须**明确报错**，不能猜。
///
/// 这是「放开混排」的边界，与字符串插值**完全相同**：运行时的 `hi_fmt_*` 只有
/// Text / Integer / Number / Boolean / 可选值，容器没有对应的追加器。
#[test]
fn text_concat_with_container_is_rejected_loudly() {
    let src = "let xs = [1, 2]\nprint(\"x=\" + xs)\n";
    let mir = henosis::lower::lower_source(src).expect("下降应当成功");
    let error = match henosis::ir_to_c::compile(&mir) {
        Ok(c) => panic!("文本 + 列表应当报错，却生成了：\n{c}"),
        Err(error) => error,
    };
    assert!(
        error.contains("文本拼接 / 插值不支持"),
        "报错没有指对地方：{error}"
    );
}

/// 嵌套块里的闭包绑定**不能被发成普通变量**（审计 §4 P0-3 的原程序）。
///
/// 这一条不看运行结果而看产物形状：`Stmt::Decl` 曾经漏了「初值是闭包就不发 C 变量」，
/// 生成 `hi_int f = hi_lam_0;`，C 侧报
/// 「incompatible pointer to integer conversion initializing 'hi_int' with an
/// expression of type 'hi_int (hi_int)'」。
#[test]
fn closure_bound_in_nested_block_is_not_emitted_as_a_variable() {
    let src = "if true {\n    let f = (x: Integer) => x + 1\n    print(f(1))\n}\n";
    let mir = henosis::lower::lower_source(src).expect("下降应当成功");
    let generated = henosis::ir_to_c::compile(&mir).expect("块内闭包必须能在 C 路径上生成");
    assert!(
        !generated.contains("hi_int f = "),
        "闭包绑定的槽被发成了整数变量：\n{generated}"
    );
    assert!(
        generated.contains("hi_lam_0(1)"),
        "闭包调用应当直接落成 hi_lam_N(...)，实际产物：\n{generated}"
    );
}

/// 循环里创建闭包：**每个闭包一份当轮快照**（0035 D4）。
///
/// 这一条不能只靠「输出对」来守：把环境实现成「指向外层 slot 的指针」时，
/// 循环里所有闭包都读到终值（`0 / 2` 会变成 `2 / 2`），而 p1 / p5 / p11 / p15
/// 这类**非循环**用例全部照常通过——不对称覆盖能让这种实现活很久。
///
/// 所以这里直接查产物形状：构造点必须是**逐字段复制值**，不能出现取地址。
/// 闭包值必须落成 `{ fn, env }` 二元值、环境在构造点堆分配——这两条断言是从
/// 已删除的 `mir_only_programs_are_rejected_by_the_direct_path_but_generate_here`
/// 迁移过来的（那条测试的「旧路径必须报错」判据随旧直译一起退役）。
#[test]
fn closures_created_in_a_loop_snapshot_each_iteration() {
    let src = "var f0 = () => -1\nvar f2 = () => -1\nfor i in 0..3 {\n    if i == 0 {\n        f0 = () => i\n    }\n    if i == 2 {\n        f2 = () => i\n    }\n}\nprint(f0())\nprint(f2())\n";
    let mir = henosis::lower::lower_source(src).expect("下降应当成功");
    let generated = henosis::ir_to_c::compile(&mir).expect("循环里创建闭包必须能生成");
    assert!(
        generated.contains("    void *fn;\n    void *env;\n} hi_closure;"),
        "产物里没有 hi_closure 表示：\n{generated}"
    );
    assert!(
        // 构造点用运行边界 arena 的 `hi_run_alloc`（ADR 0040 P2）。**不能**写成
        // `malloc(sizeof(hi_env_`：运行时的 arena 实现里那句
        // `malloc(sizeof(hi_run_block) + ...)` 不含 `hi_env_`，但写成 `malloc(sizeof(hi_env_`
        // 这种「只查 malloc」的断言会随表示变化而恒真/恒假，等于什么都没守。
        generated.contains("hi_run_alloc(sizeof(hi_env_"),
        "环境必须在构造点从运行边界 arena 分配：\n{generated}"
    );
    // 捕获的循环变量按**值**写进字段——「读外层槽 → 写环境字段」就是 D4 的全部实现。
    assert!(
        generated.contains("->f0 = i;"),
        "捕获的循环变量必须按值复制进环境：\n{generated}"
    );
    // 「存地址」会让所有闭包读到终值：这种形状一个都不许出现。
    assert!(
        !generated.contains("&i)"),
        "捕获被实现成了取地址（循环里会读到终值）：\n{generated}"
    );
}

/// 闭包写回外层绑定必须**报错**（0035 D3），不能静默写一份局部副本。
///
/// 解释器的文案是 `闭包不能修改外层绑定 n；要共享状态请用 Cell`。
/// 生成期这里是**合法**的 C（错误在运行到那条语句时才发生），所以判据是
/// 「产物里带着这句运行时错误」，而不是「生成失败」。
#[test]
fn writing_a_captured_binding_reports_the_interpreter_message() {
    let src = "var n = 0\nlet inc = () => {\n    n = n + 1\n}\ninc()\nprint(n)\n";
    let mir = henosis::lower::lower_source(src).expect("下降应当成功");
    let generated = henosis::ir_to_c::compile(&mir).expect("应当生成产物（错误发生在运行时）");
    assert!(
        generated.contains("hi_runtime_error(")
            && generated.contains("闭包不能修改外层绑定 n；要共享状态请用 Cell"),
        "写回捕获槽没有落成解释器同一条错误：\n{generated}"
    );
}
/// n01（PR2）的负例：**未收进本批的可空容器载荷，两个后端都必须明确拒绝**。
///
/// 只收 `List<Integer>?` / `List<Text>?`（标量载荷）。其余可空列表
/// （Number / Boolean / 记录 / 嵌套列表，含 `List<List<T>>?`）与可空 Map（n08）
/// 在生成前统一拒绝——不能让可空标签被静默剥掉后走到半开门的非空路径。
#[test]
fn optional_scalar_list_unsupported_payloads_are_rejected_by_both_backends() {
    let needle = "不接受可空容器";
    for (name, src) in [
        (
            "List<List<Integer>>? 的 null",
            "record R { xss: List<List<Integer>>? }\nlet r = R(xss: null)\nprint(r.xss)\n",
        ),
        (
            "List<List<Integer>>? 的非空嵌套列表",
            "record R { xss: List<List<Integer>>? }\nlet r = R(xss: [[1, 2], [3]])\nprint(r.xss)\n",
        ),
        (
            "List<Number>? 的 null",
            "record R { xs: List<Number>? }\nlet r = R(xs: null)\nprint(r.xs)\n",
        ),
        (
            "List<Boolean>? 的非空值",
            "record R { xs: List<Boolean>? }\nlet r = R(xs: [true])\nprint(r.xs)\n",
        ),
        (
            "List<记录>? 的 null",
            "record P { v: Integer }\nrecord R { xs: List<P>? }\nlet r = R(xs: null)\nprint(r.xs)\n",
        ),
        // Reviewer P1：真正的**函数体内**局部声明（不是顶层 `let` / GlobalVar）。
        (
            "fn 内 List<Boolean>? = [true]",
            "fn t() {\n    let xs: List<Boolean>? = [true]\n    print(xs)\n}\nt()\n",
        ),
        (
            "fn 内 List<List<Integer>>? = [[1, 2]]",
            "fn t() {\n    let xs: List<List<Integer>>? = [[1, 2]]\n    print(xs)\n}\nt()\n",
        ),
        (
            "fn 内 List<Number>? = null",
            "fn t() {\n    let xs: List<Number>? = null\n    print(xs)\n}\nt()\n",
        ),
        (
            "方法内 List<Boolean>? = [true]",
            "class Box {\n    fn t() {\n        let xs: List<Boolean>? = [true]\n        print(xs)\n    }\n}\nBox().t()\n",
        ),
        (
            "闭包内 List<Boolean>? = [true]",
            "let f = () -> None => {\n    let xs: List<Boolean>? = [true]\n    print(xs)\n}\nf()\n",
        ),
        (
            "嵌套 if 内 List<Boolean>? = [true]",
            "fn t() {\n    if true {\n        let xs: List<Boolean>? = [true]\n        print(xs)\n    }\n}\nt()\n",
        ),
        (
            "元素位置的可空列表（List<List<Integer>?>）",
            "let xs: List<List<Integer>?> = [[1], null]\nprint(xs)\n",
        ),
    ] {
        assert_both_backends_reject(name, src, needle);
    }
}

/// n10-review 阻塞项：嵌套 Map 的 **V 必须逐项一致**。
///
/// 值槽标签按实际写入类型打，打印 / 拆箱按声明的 V 读——混合叶子会在 C / LLVM
/// 上印出错值（实测 C `{a: 0, c: 0}` / `{a: {b: 1}, c: {d: 0}}`，
/// LLVM `{a: {b: hi}, c: {d: }}`）。修法是在 C / LLVM 的 `emit_map` 与
/// `.set` 装箱前核对「实际 V 键 == 期望 V 键（首个 entry / 接收者）」，
/// 不等即生成期拒绝。这里钉住混合字面量与 `.set` 错配两组。
#[test]
fn nested_map_mixed_leaf_values_are_rejected_by_both_backends() {
    for (name, src, needle) in [
        (
            "未标注字面量：Integer 内层 + Number 内层",
            "let m = {\"a\": {\"b\": 1}, \"c\": {\"d\": 2.5}}\nprint(m)\n",
            "拒绝生成嵌套 Map",
        ),
        (
            "标注 Integer：混入 Number 内层",
            "let m: Map<Text, Map<Text, Integer>> = {\"a\": {\"b\": 1}, \"c\": {\"d\": 2.5}}\nprint(m)\n",
            "拒绝生成嵌套 Map",
        ),
        (
            "Map<Text, Map<Text, Text>>：混入 Integer 内层",
            "let m: Map<Text, Map<Text, Text>> = {\"a\": {\"b\": \"hi\"}, \"c\": {\"d\": 1}}\nprint(m)\n",
            "各值槽的 V 必须一致",
        ),
        (
            "Map<Text, Map<Text, Boolean>>：混入 Integer 内层",
            "let m: Map<Text, Map<Text, Boolean>> = {\"a\": {\"b\": true}, \"c\": {\"d\": 1}}\nprint(m)\n",
            "各值槽的 V 必须一致",
        ),
        (
            "首个 entry 是标量、后续 entry 是 Map",
            "let m = {\"a\": 1, \"b\": {\"c\": 2}}\nprint(m)\n",
            "各值槽的 V 必须一致",
        ),
    ] {
        assert_both_backends_reject(name, src, needle);
    }
}

/// n10-review 阻塞项：`.set(key, value)` 的实参 V 必须等于接收者的 V。
#[test]
fn nested_map_set_value_mismatch_is_rejected_by_both_backends() {
    for (name, src, needle) in [
        (
            "Integer 嵌套 Map 上 set 浮点 Map",
            "let m: Map<Text, Map<Text, Integer>> = {\"a\": {\"b\": 1}}\nprint(m.set(key: \"z\", value: {\"e\": 2.5}))\n",
            "拒绝生成嵌套 Map",
        ),
        (
            "Integer 嵌套 Map 上 set Text Map",
            "let m: Map<Text, Map<Text, Integer>> = {\"a\": {\"b\": 1}}\nprint(m.set(key: \"z\", value: {\"e\": \"hi\"}))\n",
            "各值槽的 V 必须一致",
        ),
        (
            "Integer 嵌套 Map 上 set 内部混型的 Map 字面量",
            "let m: Map<Text, Map<Text, Integer>> = {\"a\": {\"b\": 1}}\nprint(m.set(key: \"z\", value: {\"e\": 5, \"f\": 2.5}))\n",
            "拒绝生成嵌套 Map",
        ),
    ] {
        assert_both_backends_reject(name, src, needle);
    }
}
/// n01 P2：`List<T>? ?? null` 本轮不做可空结果类型，两后端必须明确拒绝，
/// 不能把 `null` 当载荷塞进 `hi_ilist` / `%hi_ilist`（那会生成非法 C / 非法 IR）。
#[test]
fn optional_scalar_list_coalesce_null_is_rejected_by_both_backends() {
    let needle = "右侧为 null";
    for (name, src) in [
        (
            "List<Integer>? ?? null（槽）",
            "let xs: List<Integer>? = null\nprint(xs ?? null)\n",
        ),
        (
            "List<Text>? ?? null（字段）",
            "record R { ys: List<Text>? }\nlet r = R(ys: null)\nprint(r.ys ?? null)\n",
        ),
    ] {
        assert_both_backends_reject(name, src, needle);
    }
}
/// n01 的第二个负例：**可空列表为 null 时取 `.length` 必须失败，不能静默给 0**。
///
/// 解释器对 null 接收者的 `.length` 报错（`未实现的成员 .length`）。两个原生
/// 后端共用 `hi_opt_list_length_fields(has, len)`：has==0 时运行时失败，退出码 1、
/// stdout 为空。这里钉「两个后端都失败且报错文本一致」，避免把缺失载荷读成 0。
#[test]
fn optional_scalar_list_null_length_fails_loudly_in_both_backends() {
    if !have_compiler() {
        eprintln!("跳过：找不到 C 编译器（可用 HENOSIS_CC 指定）");
        return;
    }
    let src = "let xs: List<Integer>? = null\nprint(xs.length)\n";
    assert!(henosis::eval::run(src).is_err(), "解释器必须拒绝 null 的 .length");
    let dir = work_dir();
    let src_path = dir.join("optional-list-null-length.henosis");
    fs::write(&src_path, src).unwrap();
    let mut stderrs: Vec<String> = Vec::new();
    for (tag, llvm) in [("c", false), ("llvm", true)] {
        let exe = dir.join(format!("optional-list-null-length-{tag}{}", std::env::consts::EXE_SUFFIX));
        let mut build = Command::new(env!("CARGO_BIN_EXE_henosis"));
        build.arg("build").arg(&src_path).arg(format!("--out={}", exe.display()));
        if llvm {
            build.arg(format!("--emit-llvm={}", dir.join("optional-list-null-length.ll").display()));
        }
        let output = build.output().unwrap();
        assert!(
            output.status.success(),
            "n01 null .length（{tag}）应当构建成功、到运行时才失败：\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let run = Command::new(&exe).output().unwrap();
        assert_eq!(run.status.code(), Some(1), "n01 null .length（{tag}）应当以 1 退出");
        assert!(run.stdout.is_empty(), "n01 null .length（{tag}）不应该印出任何值");
        let stderr = String::from_utf8_lossy(&run.stderr).into_owned();
        assert!(
            stderr.contains("对 null 的列表取 .length"),
            "n01 null .length（{tag}）的报错没有说清是 null：{stderr}"
        );
        stderrs.push(stderr);
    }
    assert_eq!(stderrs[0], stderrs[1], "n01 null .length 的 C / LLVM 报错文本必须一致");
}

/// n08 的负例：**未收进本批的可空 Map 载荷 / 嵌套**，两个后端都必须明确拒绝。
///
/// n08 只放行已三路验证的 `Map<Text, V>?`（Integer / Text / Boolean）；Number 因
/// 非可空 Map 的既有整数字面量宽度缺陷也保持拒绝。
/// 记录 / Json / 嵌套容器值、作为元素或 Result 载荷的可空 Map 都在生成前
/// 统一拒绝——不能让可空标签被静默剥掉后半开门的路径编出产物。
#[test]
fn optional_map_unsupported_payloads_are_rejected_by_both_backends() {
    let needle = "不接受可空容器";
    for (name, src) in [
        (
            "Map<Text, Number>?（既有 Number 字面量宽度缺陷，n08 不放行）",
            "record R { m: Map<Text, Number>? }\nlet r = R(m: null)\nprint(r.m)\n",
        ),
        (
            "Map<Text, 记录>? 的 null",
            "record P { v: Integer }\nrecord R { m: Map<Text, P>? }\nlet r = R(m: null)\nprint(r.m)\n",
        ),
        (
            "Map<Text, Json>? 的 null",
            "record R { m: Map<Text, Json>? }\nlet r = R(m: null)\nprint(r.m)\n",
        ),
        (
            "Map<Text, Map<Text, Integer>>? 的 null",
            "record R { m: Map<Text, Map<Text, Integer>>? }\nlet r = R(m: null)\nprint(r.m)\n",
        ),
        (
            "Map<Text, List<Integer>>? 的 null",
            "record R { m: Map<Text, List<Integer>>? }\nlet r = R(m: null)\nprint(r.m)\n",
        ),
        (
            "可空 Map 作为列表元素（List<Map<Text, Integer>?>）",
            "let xs: List<Map<Text, Integer>?> = [null]\nprint(xs)\n",
        ),
        (
            "Result 载荷里的可空 Map",
            "record R { r: Result<Map<Text, Integer>?, Text> }\nlet x = R(r: Ok(null))\nprint(x.r)\n",
        ),
        (
            "fn 内 Map<Text, Json>? = null",
            "fn t() {\n    let m: Map<Text, Json>? = null\n    print(m)\n}\nt()\n",
        ),
        (
            "fn 内 Map<Text, 记录>? = null",
            "record P { v: Integer }\nfn t() {\n    let m: Map<Text, P>? = null\n    print(m)\n}\nt()\n",
        ),
        (
            "Map<Text, Integer?>?（值本身可空）",
            "record R { m: Map<Text, Integer?>? }\nlet r = R(m: null)\nprint(r.m)\n",
        ),
    ] {
        assert_both_backends_reject(name, src, needle);
    }
}

/// n08：`Map<Text, V>? ?? null` 同样不做成可空结果类型，两后端必须明确拒绝，
/// 不能把 null 当载荷塞进 `hi_opt_map` / `%hi_opt_map`。
#[test]
fn optional_map_coalesce_null_is_rejected_by_both_backends() {
    let needle = "右侧为 null";
    for (name, src) in [
        (
            "Map<Text, Integer>? ?? null（槽）",
            "let m: Map<Text, Integer>? = null\nprint(m ?? null)\n",
        ),
        (
            "Map<Text, Text>? ?? null（字段）",
            "record R { m: Map<Text, Text>? }\nlet r = R(m: null)\nprint(r.m ?? null)\n",
        ),
    ] {
        assert_both_backends_reject(name, src, needle);
    }
}

/// n08 review P4：可空 Map 上的 `.get` 不在本批范围，两后端生成期都必须明确拒绝
/// （解释器能跑；不静默生成半开门）。
#[test]
fn optional_map_method_get_is_rejected_by_both_backends() {
    let src = "let m: Map<Text, Integer>? = {\"a\": 1}\nif m is not null { print(m.get(key: \"a\")) }\n";
    assert_both_backends_reject("可空 Map 上的 .get", src, "hi_opt_map");
}

/// n08 review P4：`a ?? b`（两侧都可空）解释器能跑，两后端都拒绝；**两后端文案
/// 不一致**（C 类型不符 / LLVM 类型转换）——同族既有边界，这里分别钉住各自的拒绝，
/// 避免日后误以为两边是同一句话。
#[test]
fn optional_map_nullable_coalesce_fallback_is_rejected_by_both_backends() {
    let src = "let a: Map<Text, Integer>? = null\nlet b: Map<Text, Integer>? = {\"k\": 1}\nprint(a ?? b)\n";
    assert!(
        henosis::eval::run(src).is_ok(),
        "解释器应能运行两可空 Map 的 ??"
    );
    let mir = henosis::lower::lower_source(src).expect("下降应当成功");
    let c_err = henosis::ir_to_c::compile(&mir).expect_err("C 后端应拒绝两可空 ??");
    assert!(
        c_err.contains("不是可空类型"),
        "C 侧两可空 ?? 的拒绝文案变了：{c_err}"
    );
    let llvm_err = henosis::ir_to_llvm::compile(&mir).expect_err("LLVM 后端应拒绝两可空 ??");
    assert!(
        llvm_err.contains("不支持的类型转换"),
        "LLVM 侧两可空 ?? 的拒绝文案变了：{llvm_err}"
    );
}

/// n08 的运行期负例：**可空 Map 为 null 时取 `.length` 必须失败，不能静默给 0**。
/// 两个原生后端共用 `hi_opt_map_length_fields(has, len)`：has==0 时退出 1、stdout 为空，
/// 报错文本逐字相同。解释器的失败文案是 `未实现的成员 .length`（成员解析层面，不是
/// 同一 null 守卫）——这里单独断言它，不把它算成三路语义一致。
#[test]
fn optional_map_null_length_fails_loudly_in_both_backends() {
    if !have_compiler() {
        eprintln!("跳过：找不到 C 编译器（可用 HENOSIS_CC 指定）");
        return;
    }
    let src = "let m: Map<Text, Integer>? = null\nprint(m.length)\n";
    let interp_err = henosis::eval::run(src).expect_err("解释器必须拒绝 null 的 .length");
    assert!(
        interp_err.message.contains("未实现的成员 .length"),
        "解释器的失败应是成员解析（既有边界），不是 null 守卫：{}",
        interp_err.message
    );
    let dir = work_dir();
    let src_path = dir.join("optional-map-null-length.henosis");
    fs::write(&src_path, src).unwrap();
    let mut stderrs: Vec<String> = Vec::new();
    for (tag, llvm) in [("c", false), ("llvm", true)] {
        let exe = dir.join(format!(
            "optional-map-null-length-{tag}{}",
            std::env::consts::EXE_SUFFIX
        ));
        let mut build = Command::new(env!("CARGO_BIN_EXE_henosis"));
        build.arg("build").arg(&src_path).arg(format!("--out={}", exe.display()));
        if llvm {
            build.arg(format!(
                "--emit-llvm={}",
                dir.join("optional-map-null-length.ll").display()
            ));
        }
        let output = build.output().unwrap();
        assert!(
            output.status.success(),
            "n08 null .length（{tag}）应当构建成功、到运行时才失败：\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let run = Command::new(&exe).output().unwrap();
        assert_eq!(run.status.code(), Some(1), "n08 null .length（{tag}）应当以 1 退出");
        assert!(run.stdout.is_empty(), "n08 null .length（{tag}）不应该印出任何值");
        let stderr = String::from_utf8_lossy(&run.stderr).into_owned();
        assert!(
            stderr.contains("对 null 的 Map 取 .length"),
            "n08 null .length（{tag}）的报错没有说清是 null：{stderr}"
        );
        stderrs.push(stderr);
    }
    assert_eq!(stderrs[0], stderrs[1], "n08 null .length 的 C / LLVM 报错文本必须一致");
}

/// n10：Map 值 = Map 的 `==` 必须**两后端明确拒绝**。
///
/// 值槽里是「指向 hi_map 拷贝的装箱指针 + 标签 5」，直接走 hi_map_equal →
/// hi_val_slot_equal 的 default 分支只会比指针，给出静默错值；逐 V 比较器不在
/// 本批。两条后端都必须报「还不能比较值类型为 Map」。
#[test]
fn nested_map_equality_is_rejected_by_both_backends() {
    let src = "let m: Map<Text, Map<Text, Integer>> = {\"a\": {\"b\": 1}}\nlet n: Map<Text, Map<Text, Integer>> = {\"a\": {\"b\": 1}}\nprint(m == n)\n";
    assert_both_backends_reject("嵌套 Map 相等", src, "还不能比较值类型为 Map");
}

/// n10：**未覆盖的嵌套形态必须 fail-loud**（两后端都生成期拒绝，不交给 clang）。
///
/// - 内层叶子不是 Integer / Text / Boolean（Number / 记录 / Json）；
/// - 嵌套超过一层（Map<Text, Map<Text, Map<…>>>）；
/// - 内层空 Map 字面量（`{"a": {}}`：本批的 V 推导只从内层字面量首值取，取不到就拒绝）；
/// - 可空嵌套 Map `Map<Text, Map<Text, Integer>>?` 仍由 n08 闸门拒绝；
/// - `.values()` / `.entries()` / `.mapValues()`（Map 值的列表 / 条目 / 桥接本批未覆盖）。
#[test]
fn nested_map_uncovered_shapes_are_rejected_by_both_backends() {
    for (name, src, needle) in [
        (
            "Map<Text, Map<Text, Number>>",
            "let m: Map<Text, Map<Text, Number>> = {\"a\": {\"b\": 1.5}}\nprint(m)\n",
            "拒绝生成嵌套 Map",
        ),
        (
            "Map<Text, Map<Text, Map<Text, Integer>>>（两层嵌套）",
            "let m: Map<Text, Map<Text, Map<Text, Integer>>> = {\"a\": {\"b\": {\"c\": 1}}}\nprint(m)\n",
            "拒绝生成嵌套 Map",
        ),
        (
            "Map<Text, Map<Text, 记录>>",
            "record P { v: Integer }\nlet m: Map<Text, Map<Text, P>> = {\"a\": {\"b\": P(v: 1)}}\nprint(m)\n",
            "拒绝生成嵌套 Map",
        ),
        (
            "Map<Text, Map<Text, Json>>",
            "let m: Map<Text, Map<Text, Json>> = {\"a\": {\"b\": Json.of(1)}}\nprint(m)\n",
            "拒绝生成嵌套 Map",
        ),
        (
            "Map<Text, Map<Text, Integer>> 的内层空 Map 字面量",
            "let m: Map<Text, Map<Text, Integer>> = {\"a\": {}}\nprint(m)\n",
            "拒绝生成嵌套 Map",
        ),
        (
            "可空嵌套 Map（n08 闸门保持拒绝）",
            "record R { m: Map<Text, Map<Text, Integer>>? }\nlet r = R(m: null)\nprint(r.m)\n",
            "不接受可空容器",
        ),
        (
            "Map<Text, Map<Text, Integer>>.values()",
            "let m: Map<Text, Map<Text, Integer>> = {\"a\": {\"b\": 1}}\nprint(m.values())\n",
            "尚未支持",
        ),
        (
            "Map<Text, Map<Text, Integer>>.entries()",
            "let m: Map<Text, Map<Text, Integer>> = {\"a\": {\"b\": 1}}\nprint(m.entries())\n",
            "尚未支持",
        ),
        (
            "Map<Text, Map<Text, Integer>>.mapValues(...)",
            "let m: Map<Text, Map<Text, Integer>> = {\"a\": {\"b\": 1}}\nprint(m.mapValues(v => v))\n",
            "尚未支持",
        ),
    ] {
        assert_both_backends_reject(name, src, needle);
    }
}
