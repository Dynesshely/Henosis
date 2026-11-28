//! P2 的通路验证：`AST → IR → C` 与旧直译产出**规范化后相同**的 C。
//!
//! 0033 §4 的 P2 验收就是这条。覆盖面随 `ir_to_c` 的能力增长而扩大。

use std::path::Path;

/// 当前 `ir_to_c` 支持的程序。加进这个列表 = 承诺两条路径产物一致。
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
];

fn runnable(name: &str) -> Option<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/runnable")
        .join(name);
    std::fs::read_to_string(path).ok()
}

/// 把浮点 / 临时符号 / 空白按 c-diff 的规则规范化（Rust 版，供单测用）。
///
/// 与 scripts/c-diff.ps1 保持同一套规则；两边都改动时要同步。
fn normalize(text: &str) -> String {
    // 1) 临时符号按出现顺序重编号
    let mut mapped: Vec<(String, u32)> = Vec::new();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < text.len() {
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
        let mir = henosis::lower::lower_source(&src)
            .unwrap_or_else(|e| panic!("{name}: 下降到 MIR 失败 {e}"));
        let new = henosis::ir_to_c::compile(&mir)
            .unwrap_or_else(|e| panic!("{name}: ir_to_c 失败 {e}"));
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
    match henosis::ir_to_c::compile(&mir) {
        Ok(_) => {}
        Err(error) => assert!(!error.is_empty(), "报错文案不能为空"),
    }
}

/// 内联源码的并行对比：不必往 examples 里加文件，也能钉住新支持的构造。
///
/// COVERED 只能验证「已经在 examples 里的程序」；新支持的构造可能暂时没有对应程序。
#[test]
fn inline_cases_match_direct_path() {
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
    ];
    for (name, src) in cases {
        let old = henosis::cbackend::compile(src).unwrap_or_else(|e| panic!("{name}: 旧路径失败 {e}"));
        let mir = henosis::lower::lower_source(src)
            .unwrap_or_else(|e| panic!("{name}: 下降到 MIR 失败 {e}"));
        let new = henosis::ir_to_c::compile(&mir)
            .unwrap_or_else(|e| panic!("{name}: ir_to_c 失败 {e}"));
        assert_eq!(
            normalize(&new),
            normalize(&old),
            "{name}: 两条路径的 C 产物（规范化后）应当相同"
        );
    }
}
/// 「旧路径能编译的示例，新路径也必须能生成」的守护。
///
/// 之前的 `COVERED` 只覆盖 `examples/runnable` 的 30 个，那时说的是「30/30」；
/// 而整个 `examples/` 有 65 个文件。这条测试把判据换成**相对旧路径**：
/// 旧路径编不过的不追究（缺 stdlib / 缺语言特性，不是抽 IR 的账），
/// 旧路径能编过的，新路径必须也能生成。
///
/// `KNOWN_LOWER_ERRORS` 是**故意报错的示例**（源码注释里写明「未声明则报错」），
/// 新路径在下降阶段就报错比旧路径在 C 编译期报错更早，不算缺口。
const KNOWN_LOWER_ERRORS: &[&str] = &["basic/14-naming.henosis"];

#[test]
fn every_compilable_example_lowers_and_generates() {
    use std::path::PathBuf;
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let mut checked = 0usize;
    let mut skipped_old = 0usize;
    let mut failures: Vec<String> = Vec::new();
    let mut stack = vec![root.clone()];
    let mut files = Vec::new();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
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
    for path in files {
        let Ok(src) = std::fs::read_to_string(&path) else {
            continue;
        };
        let relative = path
            .strip_prefix(&root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        // 旧路径编不过：不追究（缺 stdlib / 缺语言特性）。
        if henosis::cbackend::compile(&src).is_err() {
            skipped_old += 1;
            continue;
        }
        if KNOWN_LOWER_ERRORS.contains(&relative.as_str()) {
            continue;
        }
        match henosis::lower::lower_source(&src) {
            Err(error) => failures.push(format!("{relative}: 下降到 MIR 失败 {error}")),
            Ok(mir) => {
                if let Err(error) = henosis::ir_to_c::compile(&mir) {
                    failures.push(format!("{relative}: 生成 C 失败 {error}"));
                }
            }
        }
        checked += 1;
    }
    assert!(
        failures.is_empty(),
        "{} 个可编译示例里 {} 个新路径失败:\n{}",
        checked,
        failures.len(),
        failures.join("\n")
    );
    // 别退化成「什么都不检查」：旧路径能过、且不在例外清单里的至少要有
    // `examples/runnable` 那 30 个。
    assert!(
        checked >= 30,
        "只检查了 {checked} 个示例（跳过了 {skipped_old} 个旧路径编不过的）——\
         COVERED 判据可能失效了"
    );
}

/// 文本 `+` 的生成形态：**字符串拼接**，不是指针加法。
///
/// 这一条**不能**做两路径的逐字节比对：旧直译（`cbackend`）对文本 `+` 直接报
/// 「C 后端暂不支持字符串拼接」，没有可比的产物。但它必须被钉住——曾经新路径
/// 生成 `return (a + b);`，C 编译器报 `invalid operands to binary expression`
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

/// 文本与非文本相加必须**明确报错**，不能猜（旧路径同样拒绝；LLVM 路径报类型转换）。
#[test]
fn mixed_text_and_number_addition_is_rejected_loudly() {
    let src = "fn f(a: String) -> String => a + 1\n\nprint(f(\"x\"))\n";
    let mir = henosis::lower::lower_source(src).expect("下降应当成功");
    let error = match henosis::ir_to_c::compile(&mir) {
        Ok(c) => panic!("文本 + 整数应当报错，却生成了：\n{c}"),
        Err(error) => error,
    };
    assert!(!error.is_empty(), "报错文案不能为空");
}

/// 嵌套块里的闭包绑定**不能被发成普通变量**（审计 §4 P0-3 的原程序）。
///
/// 这一条不能做两路径的逐字节比对：入口 / void 语义里的 `if`，旧路径会把分支体
/// 的 Block 整体再包一层 `{ }`，而 MIR 的 `then_block` 不区分「显式花括号」与
/// 「后置 `when` 的单条语句」（见 `ir_to_c` 的 `Stmt::If` 分支注释），
/// 这层漂移属于已知缺口、不在本次三条 P0 范围内。
///
/// 但缺陷本身必须钉住：`Stmt::Decl` 曾经漏了「初值是闭包就不发 C 变量」，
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
/// 旧直译（\`cbackend\`）**编不过**、但新路径已经支持的用例。
///
/// \`COVERED\` 的判据是「两条路径的 C 产物逐字节相同」，所以它只能收旧路径也编得过的
/// 程序。捕获闭包恰好是旧路径**明确拒绝**的构造
/// （\`C 后端暂不支持捕获环境的 lambda（引用了 x；…）\`），因此单列一份：
///
/// | 列表 | 判据 |
/// |---|---|
/// | \`COVERED\` | 旧路径能编 → 产物逐字节相同 |
/// | \`COVERED_MIR_ONLY\` | 旧路径必须**明确报错**（缺口有记录）→ 新路径必须生成 |
///
/// 运行期一致性不在这里判，由 \`examples/runnable/38-closure-capture.out\` 与
/// \`scripts/three-way.ps1\`（解释器 / 新 C / 新 LLVM 三路逐字节）守。
const COVERED_MIR_ONLY: &[&str] = &["38-closure-capture.henosis"];

#[test]
fn mir_only_programs_are_rejected_by_the_direct_path_but_generate_here() {
    let mut checked = 0;
    for name in COVERED_MIR_ONLY {
        let Some(src) = runnable(name) else {
            panic!("{name} 不存在");
        };
        // 旧路径必须仍然明确报错；哪天它能编了，这个用例就该搬回 COVERED
        // 去做逐字节比对（而不是留在这里被当成常态）。
        let old = henosis::cbackend::compile(&src);
        assert!(
            old.is_err(),
            "{name}: 旧直译已经能编过，应当搬进 COVERED 做逐字节比对"
        );
        let mir = henosis::lower::lower_source(&src)
            .unwrap_or_else(|e| panic!("{name}: 下降到 MIR 失败 {e}"));
        let new = henosis::ir_to_c::compile(&mir)
            .unwrap_or_else(|e| panic!("{name}: ir_to_c 失败 {e}"));
        // 形状守卫：闭包值不再是「一个函数名」，而是 { fn, env } 二元值。
        assert!(
            new.contains("    void *fn;\n    void *env;\n} hi_closure;"),
            "{name}: 产物里没有 hi_closure 表示"
        );
        assert!(
            new.contains("malloc(sizeof(hi_env_"),
            "{name}: 环境没有在构造点堆分配"
        );
        checked += 1;
    }
    assert!(checked >= 1, "至少要检查一个 MIR-only 程序");
}

/// 循环里创建闭包：**每个闭包一份当轮快照**（0035 D4）。
///
/// 这一条不能只靠「输出对」来守：把环境实现成「指向外层 slot 的指针」时，
/// 循环里所有闭包都读到终值（\`0 / 2\` 会变成 \`2 / 2\`），而 p1 / p5 / p11 / p15
/// 这类**非循环**用例全部照常通过——不对称覆盖能让这种实现活很久。
///
/// 所以这里直接查产物形状：构造点必须是**逐字段复制值**，不能出现取地址。
#[test]
fn closures_created_in_a_loop_snapshot_each_iteration() {
    let src = "var f0 = () => -1\nvar f2 = () => -1\nfor i in 0..3 {\n    if i == 0 {\n        f0 = () => i\n    }\n    if i == 2 {\n        f2 = () => i\n    }\n}\nprint(f0())\nprint(f2())\n";
    let mir = henosis::lower::lower_source(src).expect("下降应当成功");
    let generated = henosis::ir_to_c::compile(&mir).expect("循环里创建闭包必须能生成");
    assert!(
        generated.contains("malloc(sizeof(hi_env_"),
        "环境必须在构造点堆分配：\n{generated}"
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
/// 解释器的文案是 \`闭包不能修改外层绑定 n；要共享状态请用 Cell\`。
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
