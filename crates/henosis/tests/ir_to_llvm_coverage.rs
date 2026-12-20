//! `ir_to_llvm` 的覆盖率守卫（0033 P3）。
//!
//! 与 `tests/ir_path_parity.rs` 同一角色，但判据不同——那里是「产物逐字节相同」，
//! 这里只能做到「**生成的 IR 被 clang 接受**」：
//!
//! - `ir_path_parity` 与旧 C 直译对比，有明确的参照物；
//! - LLVM 侧的旧实现（`llvm.rs`）生成的是不同形状的 IR（命名、临时量、基本块标签都不同），
//!   逐字节对比没有意义。**能编译**才是硬判据。
//!
//! 于是这份测试守两件事：
//!
//! 1. `COVERED` 里的用例，`ir_to_llvm` 必须生成**clang 接受**的 IR；
//! 2. 不在 `COVERED` 里的用例，必须**明确报错**（不许静默生成半成品）。

use std::path::{Path, PathBuf};
use std::process::Command;

/// 已覆盖的 `examples/runnable` 用例。
///
/// **`COVERED` 只证明「生成且被 clang 接受」**，不证明「运行结果正确」。
/// 后者由 `ir_to_llvm_runs_match_c_backend` 守（需要真的跑二进制）。
///
/// 每补一个构造就往这里加名字；配合下面那条「未覆盖的必须报错」，
/// 这份清单既是进度表，也是「不许偷偷降级」的约束。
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
    "12-interfaces.henosis",
    "13-tests.henosis",
    "14-maps.henosis",
    "20-log.henosis",
    "21-iter.henosis",
    "22-property.henosis",
    "23-fill.henosis",
    "24-alias.henosis",
    "25-slist.henosis",
    "26-maps-null.henosis",
    "28-macros.henosis",
    "29-cells.henosis",
    "30-overloads.henosis",
    "31-globals-shared.henosis",
    "32-hyphen-and-none.henosis",
    // 闭包（0035）：09 / 21 里的 lambda 都不捕获环境；33 是「顶层闭包被普通函数
    // 按名调用」（86aeb43 新增，C 侧靠前置声明解决，这里靠间接调用 + 全局槽）。
    "33-closure-from-function.henosis",
    // 打印整个 Map（`9f69795` 把默认路径切到 MIR 后暴露的缺口，不是回归）：
    // 值槽打印器 `hi_valprint_N` 由 MIR 的 `Ty::Map(K, V)` 直接定，
    // 覆盖「函数返回 Map 后打印」与「函数体内打印」两条路。
    "34-map-return.henosis",
    "35-map-in-function.henosis",
    // 用户 `main` 当入口（体被内联，不单独发射）：与 C 侧 `36` 同一条缺陷。
    "36-main-function.henosis",
    // 捕获闭包（0035 §3.5）：环境在**构造点**按值复制，循环里每个闭包各拿当轮值。
    // 与 C 侧 `38` 同一份程序：`ir_to_llvm` 先实现、`ir_to_c` 照它的形状翻译。
    "38-closure-capture.henosis",
    // break / continue / 分区循环的入口级对拍（`main()` 里的真实跳转）。
    "37-loop-control.henosis",
    // Result 族（0034 §1）：Ok/Err 构造、带载荷的 switch、? 传播，
    // 以及返回 Result 的内建（Regex / Json / Time / Fs / Integer.parse）。
    "11-result.henosis",
    "15-stdlib.henosis",
    "16-regex-json.henosis",
    "17-time.henosis",
    "18-fs.henosis",
    "19-raw-strings.henosis",
    // 元编程（0026）：quote 产出块内源码文本、comptime 的「一次运行只求值一次」
    // 靠模块级 done / value 双 global 承载（循环里写一次也只跑一次）。
    "27-metaprogramming.henosis",
    // `comptime` 出现在**语句位置**：`is_expression_kind` 以前只认 `MacroCall`、
    // 不认 `Macro`，语句位置的块落进兜底报错。这条用例同时钉住「块尾赋值统一成
    // `Value::Assign`」——否则「前导有副作用 + 尾值另有表达式」的块三路分裂。
    "39-comptime-statement.henosis",
    // 闭包别名（F-3）：别名槽必须登记成 `%hi_closure`（16 字节聚合），
    // 否则按 `Unknown → i64` 落成 8 字节槽，IR 合法但运行读到垃圾。
    "40-closure-alias.henosis",
    // 函数当值（`let f = add`，路线 A：零捕获包装闭包）。包装闭包的形参 / 返回
    // 类型取自声明，`%hi_closure` 间接调用按这份形状拼函数指针——形状错了 clang
    // 会直接拒绝，所以这条用例同时守「类型没被写死成 i64」。
    "41-function-values.henosis",
    // 文本拼接（`Text + Text`）：`+` 对两个 `i8*` 是**字符串拼接**，走 fmt 池。
    // 这条用例补的是「40 个用例里没有一个用文本拼接」的盲区——`fn greet(name: Text)
    // -> Text => "hi " + name` 曾经在 LLVM 路径上报 `i8* -> i64`。
    "42-text-concat.henosis",
    // 混排拼接（Text + Integer / Number / Boolean、可选值）：两侧走与**插值**同一套
    // hi_fmt_* 追加分派。解释器从第一天起就按 Display 拼，两个后端以前拒绝，
    // 于是同一行程序 run 印 n=5、build 编不过。
    "43-text-concat-mixed.henosis",
    // 文本复合赋值（s += v / items[i] += v）：C 侧以前直接拼 +=，生成非法 C
    // （const char* + char[2]）；s += 1 更糟——那是合法的**指针前移**，值是错的。
    "44-text-concat-assign.henosis",
    // 段修饰符（0038）：`[ ... n ] started with / ended with` 走 `ListInit::Segmented`。
    // N 可以是运行期值，所以段总长检查必须生成**运行期**分支（带源码行号），
    // 而不是在生成期折掉；这条用例同时被 native_parity 按三路输出对拍。
    "45-list-segments.henosis",
    // 内联聚合表达式直接打印：LLVM 侧本来就按**值类型**分派打印器（不受 AST 形状影响），
    // 所以它一直是 C 侧的对照片；这条用例把它钉在「生成且被 clang 接受」这一层。
    "46-print-inline-aggregates.henosis",
    // switch 模式常量：布尔字面量以前在 C 里是未声明标识符、在 LLVM 里被编成
    // union 变体编号（true → 0、false → 1），而布尔的表示是 0 / 1 ——
    // let b = true 的 switch 因此静默走了 false 分支。
    "47-switch-patterns.henosis",
    // union 变体名只匹配 union 主语：整数 / 浮点 / 布尔主语上的变体名恒不命中。
    // 守的是「两个后端把 union 与整数当成同一个东西」那处静默错值——
    // 判据要靠 MIR 的 `Ty::Named`，而 `Mir::all_slot_types` 必须把形参也算进来。
    "48-union-switch-strictness.henosis",
    // `==` / `!=` 是严格相等：跨族落常量（两个操作数照常求值），同族走原生比较。
    // 这条同时守 LLVM 侧「布尔值之间的比较要提升到 i64 再 `icmp`」那一处非法 IR。
    "49-equality-strictness.henosis",
    // class 头部构造字段的类型判据（`Text` / `List<Integer>`）：类头字段只有源码
    // 文本，曾经与 record 走两张不同的类型表，`Text` 字段被当成整数。
    "50-class-field-types.henosis",
    // switch 模式在 MIR 里三种语义分开：文本主语上的裸名字（`Value::Variant`）
    // 恒不命中，字面量与 `.name` 才按内容比较。
    "51-switch-text-subject.henosis",
    // `String.trim` / `String.replace`：文档早已登记（`docs/stdlib/core/text.md`），
    // 两个后端原先明确报错。运行时与解释器的 `str::trim` / `str::replace` 同语义。
    "52-text-trim-replace.henosis",
    // 字符串转义（\\{ \\} \\" \\n \\t \\r \\\\、未定义转义 \\q、多行字符串、
    // 模式位置的文本常量）：\\\\t 曾在解释器里是制表符、在两个后端里是字面反斜杠 + t——
    // 同一个字面量两种字节数。转义表现在只有一份（lexer::escape_char）。
    "53-escapes.henosis",
    // 形参默认值：调用点补齐（省略的形参在下降期就变成普通实参），
    // 所以两个原生后端都不需要认识 DefaultValue——覆盖它就等于覆盖了这条路径。
    "54-default-params.henosis",
    // `then` 的临时槽：每条 `then` 各有一个槽名（固定名会让同一条 C 函数体里两次
    // 定义同名变量），打印器按值的类型选（记录 / 文本列表 / 整数列表 / 文本 / 整数）。
    // 这条钉住 LLVM 侧要继续接受它——它一直是 C 侧的对照片。
    "55-then-temporaries.henosis",
    // 表达式位置取字段 / 下标：基座是构造或调用结果时，读路径先把它落进临时槽
    // （`Value::Sequence` + `Decl`），写路径仍然只认左值。这条钉住 LLVM 侧继续接受它。
    "56-expr-read.henosis",
    // 读路径的结果**进复合表达式**：`f().x + 1` / `f().x == 7` / `"x=" + f().x`。
    // 这条钉住「临时槽的类型在复合表达式里也不能丢」——一度只有 C 腿丢：
    // 判决发生在 `emit_value` 之前，而临时槽类型要到发射时才登记。
    // 另外覆盖嵌套记录（`record Outer { i: Inner }`）的读路径与递归打印器。
    "57-expr-compound.henosis",
    // `List<T>` 形参的容器表示由**元素类型**决定：Number / Boolean → `%hi_vlist`、
    // Text → `%hi_slist`、记录 → `%hi_rlist`、MapEntry → `%hi_entries`、其余 → `%hi_ilist`。
    // 这条守的是「形参 / 返回值曾经走 `ctype`」那个洞——局部的对、形参的错，
    // 差别正是「有没有经过 `param_ctype` / `ir_type_of`」。空列表一并覆盖：
    // 字面量里没有元素可判类别，落位要按**目标容器**重发。
    "58-list-param-kinds.henosis",
    // `List<Integer>` 当 `List<Number>` 用：拓宽成 `%hi_vlist` 时逐元素包装、
    // 下标读写、打印都走一遍。守的是 `hi_val` 的两个类型来源**可以不一致**——
    // 容器元素 V 是静态声明（Number），元素 `kind` 标签是运行时真实类型（1 是 INT）。
    // 取值按 V 宽读、打印按 kind 精确印；错在任一侧都是静默错值
    // （按 V 硬读 double 会把整数读成 0，把整数重包成 float 会把 `1` 印成 `1.0`）。
    // 混合列表 `[1.5, 2]` 也要覆盖：判据按**首元素类别**，不是「全部都是浮点字面量」——
    // 后者让 `[1.5, 2]` 降成 `%hi_ilist`，`1.5` 被截断成 `1`。
    "59-list-widen.henosis",
    // `if` / `switch` 作值且括号类型可空：分支汇合处必须拿到**落位目标**再各自包装，
    // 否则两支先在 i64 汇合，`else null` 静默变成 0。
    // 守的是「`Value::If` 的分支汇合绕过了落位收口」—— 同一类绕过今天出现过四次
    // （下标赋值 / promote 七处 / emit_construct / 分支汇合）。
    // 同时覆盖闭包形参可空（`(v: Integer?) => v ?? 9`）：它的类型注解曾在 parser 层
    // 就被丢掉（lambda 形参走的是另一份简化解析器）。
    "60-if-branch-nullable.henosis",
    // `if cond then <语句> else <语句>`：分支是**语句**不是值（解释器的 `exec_if` 走 `exec_stmt`，
    // 值是 Unit）。形状本身不难，难点是它暴露的两处「块尾被当成值返回点」：
    // C 生成 `(void)(stmt; stmt;)` 不是合法表达式；LLVM 在 void 函数里把分支块尾当
    // `ret void`，于是分支之后的语句全成死代码。后者只在**函数内**出现、
    // 脚本级不出现 —— 又一个「换个位置就换个行为」的样本。
    "61-if-statement-branch.henosis",
    // `Result<Number, E>` 的 Ok / Err 打印（C 聚合 `hi_fresult`）。
    // 这条本来 LLVM 就是通的——它守的是「C 侧补两处表漏项时别把 LLVM 带红」，
    // 同时把三种落位形态（内联 / 读槽 / 失败路径）固定在覆盖清单里。
    "62-fresult-print.henosis",
    // `print(Json)`：C 后端里 Json 是运行时句柄 `hi_json *`，打印器一直是
    // `hi_print_json_value`，坏的是**分派表**。两张表各漏一格——
    // 内建调用表一直有，用户函数返回表与读槽表都没有：
    // `print(f("1"))` 报「还不能直接打印 f 的返回值」、`let v = f("1"); print(v)`
    // 报「无法判断要打印的值的类型」。「内联能跑、先绑定不能跑」与
    // 「先绑定能跑、内联不能跑」两种怪相其实是同一次漏登记的两张脸。
    // 这条同时钉住四种落位形态，并守 LLVM 侧继续一致（它一直是通的）。
    "63-json-print-forms.henosis",
    // 语句位置的 switch / if 不把分支体发成 return。
    //
    // C 与 LLVM 各有一份「块尾表达式是不是返回值」的判据，方向相反、都是错的：
    // C 的 emit_block 没有 last_is_value（从不返回，函数尾块形态的值被丢掉），
    // LLVM 的有（总是返回，中段 switch / if 的分支体把函数提前返回）。
    // 一直没被发现，是因为 examples/runnable 里语句位置的 switch 恰好都写在
    // 函数体最后一条 —— 那种情况下两种发法结果相同。这条专门钉住
    // 「语句 switch / if 之后还有代码」，同时守住函数尾值位置那一侧不退步。
    "64-switch-statement-position.henosis",
    // switch 模式位置上的**裸名字绑定**（`x => …`）：语义是「匹配任何值 + 绑到 x」，
    // 与 `_ => { let x = <被匹配值>; … }` 等价。MIR 早就下降出 Pattern::Bind，
    // 两个后端的模式判定却各缺一条，同一行程序解释器印 got、C / LLVM 报
    // 「尚未支持该分支模式：Bind(SymbolId(1), "x")」。这条把七种被匹配值
    // （整数 / 文本 / 浮点 / Boolean / union / Result / Json）与值 / 语句两个位置
    // 一起固定在覆盖清单里。
    "65-bare-name-bind.henosis",
    "66-pipeline.henosis",
];

/// 本次测试进程专属的临时目录。
///
/// 只用固定名字会让**两个测试进程互相踩**：`cargo test` 与 `cargo test --test <某一条>`
/// 同时跑时两边都写同一个 `probe.ll` / `probe.exe`，报出来的「输出不一致」其实是
/// 对方刚覆盖掉的文件——那是一次假失败，而它看起来像后端算错了。
fn scratch_dir(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("{name}-{}", std::process::id()))
}

fn runnable_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/runnable")
}

/// 本机的 clang 路径；没有就返回 `None`（测试跳过，不 panic）。
fn clang() -> Option<PathBuf> {
    let output = Command::new("clang").arg("--version").output().ok()?;
    output.status.success().then(|| PathBuf::from("clang"))
}

/// 把 IR 交给 clang 做语法校验；返回 Err 里带 clang 的报错原文。
fn clang_accepts(ir: &str, label: &str) -> Result<(), String> {
    let Some(clang) = clang() else {
        return Ok(());
    };
    let directory = scratch_dir("henosis-ir-to-llvm-guard");
    std::fs::create_dir_all(&directory).map_err(|e| format!("建不了临时目录：{e}"))?;
    let path = directory.join("probe.ll");
    std::fs::write(&path, ir).map_err(|e| format!("写不了 .ll：{e}"))?;
    let output = Command::new(&clang)
        .args(["-x", "ir", "-c"])
        .arg(&path)
        .arg("-o")
        .arg(directory.join("probe.o"))
        .output()
        .map_err(|e| format!("跑不了 clang：{e}"))?;
    if output.status.success() {
        return Ok(());
    }
    Err(format!(
        "{label} 生成的 IR 被 clang 拒绝:\n{}\n--- IR ---\n{ir}",
        String::from_utf8_lossy(&output.stderr)
    ))
}

#[test]
fn covered_programs_generate_llvm_clang_accepts() {
    let mut failures = Vec::new();
    let mut checked = 0usize;
    for name in COVERED {
        let path = runnable_dir().join(name);
        let src = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("读不到 {}: {e}", path.display()));
        let mir = match henosis::lower::lower_source(&src) {
            Ok(mir) => mir,
            Err(error) => {
                failures.push(format!("{name}: 下降到 MIR 失败 {error}"));
                continue;
            }
        };
        match henosis::ir_to_llvm::compile(&mir) {
            Ok(ir) => {
                if let Err(error) = clang_accepts(&ir, name) {
                    failures.push(error);
                }
                checked += 1;
            }
            Err(error) => failures.push(format!("{name}: 生成失败 {error}")),
        }
    }
    assert!(
        failures.is_empty(),
        "{} / {} 个已覆盖用例失败:\n{}",
        failures.len(),
        COVERED.len(),
        failures.join("\n")
    );
    assert!(checked > 0, "COVERED 为空，这条测试失去了作用");
}

/// 未覆盖的用例必须**明确报错**，不许静默生成半成品。
///
/// 这条与 `ir_to_c` 那边的「尚未支持 X」是同一条原则：宁可编译报错，
/// 也不要静默降级。生成出半成品 IR 的危害是它可能仍然能编译通过，
/// 但运行结果错——那种错最难查。
#[test]
fn uncovered_programs_are_rejected_loudly() {
    let Ok(entries) = std::fs::read_dir(runnable_dir()) else {
        return;
    };
    let mut silent = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.ends_with(".henosis") || COVERED.contains(&name) {
            continue;
        }
        let Ok(src) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(mir) = henosis::lower::lower_source(&src) else {
            // 下降阶段就失败的，不属于这条测试的范围。
            continue;
        };
        if let Ok(ir) = henosis::ir_to_llvm::compile(&mir) {
            // 生成了却没登记进 COVERED —— 要么补登记，要么说明它其实不该通过。
            silent.push(format!("{name} 能生成 IR 但不在 COVERED 里（IR {} 字节）", ir.len()));
        }
    }
    assert!(
        silent.is_empty(),
        "{} 个用例生成了 IR 却没登记（补进 COVERED，或让它报错）:\n{}",
        silent.len(),
        silent.join("\n")
    );
}

/// 用 clang 把若干输入文件链接成可执行文件；失败时把 stderr 原文带回来。
fn clang_link(
    clang: &Path,
    optimization: Option<&str>,
    exe: &Path,
    inputs: &[PathBuf],
    extra_args: &[String],
) -> Result<(), String> {
    let mut command = Command::new(clang);
    if let Some(opt) = optimization {
        command.arg(opt);
    }
    for input in inputs {
        command.arg(input);
    }
    command.arg("-o").arg(exe);
    command.args(extra_args);
    let output = command.output().map_err(|e| format!("跑不了 clang：{e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).to_string())
    }
}

/// 跑一条用例：IR 产物与 C 产物的输出必须**逐字节一致**。
///
/// 两条守卫测试（默认优化级别 / `-O0`）共用这一个比较器——判据只此一份，
/// 两边不会各自漂。`optimization` 为 `None` 表示用 clang 的默认级别。
///
/// **链接口径必须与 `henosis build` 一致**：用到正则 / JSON 就补
/// `cbackend_native.c`，引用 `rt_*` 就补内嵌静态库。少了这两样，那几个用例会
/// 在「链接失败」处被静默跳过——守卫看着是绿的，其实一条都没验证。
fn compare_with_c_backend(
    name: &str,
    optimization: Option<&str>,
    directory: &Path,
) -> Result<(), String> {
    let clang = clang().expect("clang 已确认可用");
    let path = runnable_dir().join(name);
    let src = std::fs::read_to_string(&path).map_err(|e| format!("读不到 {name}：{e}"))?;
    // 下降 / 生成失败不在这里报错：那是 `covered_programs_generate_llvm_clang_accepts`
    // 的职责，这条只判「算得对不对」。
    let Ok(mir) = henosis::lower::lower_source(&src) else {
        return Ok(());
    };
    let Ok(ir) = henosis::ir_to_llvm::compile(&mir) else {
        return Ok(());
    };
    let label = optimization.unwrap_or("default");
    let ll = directory.join(format!("{name}-{label}.ll"));
    let exe = directory.join(format!("{name}-{label}{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&ll, &ir).map_err(|e| format!("写不了 .ll：{e}"))?;
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut inputs = vec![ll.clone(), manifest.join("src/cbackend_runtime.c")];
    if henosis::rt::needs_native_module(&ir) {
        inputs.push(manifest.join("src/cbackend_native.c"));
    }
    let native = match native_lib(&ir, name)? {
        Some(lib) => Some(lib),
        None => None,
    };
    let extra = native.as_ref().map(|lib| lib.args.clone()).unwrap_or_default();
    clang_link(&clang, optimization, &exe, &inputs, &extra)
        .map_err(|stderr| format!("{name}: clang 链接失败\n{stderr}"))?;
    let output = Command::new(&exe)
        .output()
        .map_err(|e| format!("跑不了产物：{e}"))?;
    let produced = String::from_utf8_lossy(&output.stdout).to_string();
    // C 路径做参照：同一份 MIR 交给 `ir_to_c` 生成 C，再用同一个 clang 编译。
    let Ok(c_source) = henosis::ir_to_c::compile(&mir) else {
        return Ok(());
    };
    let c_path = directory.join(format!("{name}-{label}.c"));
    let c_exe = directory.join(format!(
        "{name}-{label}-c{}",
        std::env::consts::EXE_SUFFIX
    ));
    std::fs::write(&c_path, &c_source).map_err(|e| format!("写不了 .c：{e}"))?;
    let native_c = native_lib(&c_source, name)?;
    let extra_c = native_c
        .as_ref()
        .map(|lib| lib.args.clone())
        .unwrap_or_default();
    clang_link(&clang, optimization, &c_exe, &[c_path], &extra_c)
        .map_err(|stderr| format!("{name}: C 参照链接失败\n{stderr}"))?;
    let reference = Command::new(&c_exe)
        .output()
        .map_err(|e| format!("跑不了 C 产物：{e}"))?;
    let expected = String::from_utf8_lossy(&reference.stdout).to_string();
    if produced != expected {
        return Err(format!(
            "{name}: 输出不一致（优化级别 {label}）\n  IR 路径: {produced:?}\n  C  路径: {expected:?}"
        ));
    }
    Ok(())
}

/// 需要内嵌原生运行时时准备好它；环境不具备时返回 `None`（跳过而不是红）。
///
/// 「跳过」与「失败」要分清：没有 gnu 目标的 Rust 标准库是**环境事实**，
/// 与后端算错不是一回事。CLI 在同样情况下会明确报错并建议走解释器。
fn native_lib(code: &str, name: &str) -> Result<Option<henosis::rt::NativeLib>, String> {
    // **两个判据都要看**：IR 本身只引用 `@hi_regex_*` 这类适配层符号，`rt_*` 是
    // 由 `cbackend_native.c` 引出来的；只按 `rt_*` 判会漏掉「适配层参与链接」
    // 这条，链接时就是一堆 `undefined reference to rt_json_*`。
    // 与 `main.rs` 的 `needs_native_lib(ir) || needs_native_module(ir)` 同口径——
    // 两个判据都只有 `henosis::rt` 一份，测试里不再自建。
    if !henosis::rt::needs_native_lib(code) && !henosis::rt::needs_native_module(code) {
        return Ok(None);
    }
    match henosis::rt::link_support("clang") {
        Ok(lib) => Ok(Some(lib)),
        Err(message) => {
            eprintln!("跳过 {name}：内嵌原生运行时不可用（{message}）");
            Ok(None)
        }
    }
}

/// **运行输出必须与 C 后端一致。**
///
/// `covered_programs_generate_llvm_clang_accepts` 只证明「IR 能被编译」，
/// 不证明「程序算得对」。这条补上：生成 → clang 链接 → 跑 → 与 C 路径比输出。
///
/// 为什么必须有一条这样的测试：`ir_to_llvm` 第一版把块尾表达式漏成「求值后丢弃」，
/// `fib` 输出 `0` 而不是 `55`——**IR 完全合法、clang 一声不响**。
/// 只有真的跑起来比对才能发现。
///
/// clang 不可用时跳过。
#[test]
fn ir_to_llvm_runs_match_c_backend() {
    if clang().is_none() {
        return;
    }
    let directory = scratch_dir("henosis-ir-to-llvm-run");
    std::fs::create_dir_all(&directory).expect("建不了临时目录");
    let mut failures = Vec::new();
    for name in COVERED {
        if let Err(error) = compare_with_c_backend(name, None, &directory) {
            failures.push(error);
        }
    }
    assert!(
        failures.is_empty(),
        "{} 个用例运行结果不一致:\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

/// **`-O0` 下的运行结果也必须与 C 后端一致。**
///
/// 这条不是重复上面那条，而是补它的盲区。`ir_to_llvm_runs_match_c_backend` 用 clang
/// 的默认优化级别；而默认优化级别会**掩盖**某些缺陷：
///
/// 旧 LLVM 后端有个真实例子——布尔槽写 4 字节、读 8 字节。`-O2` 的常量折叠从 4 字节
/// 的 alloca 直接推出正确值，输出完全正确；`-O0` 才暴露（输出 `4294967297`）。
/// **只在默认优化级别下测，等于让编译器替你把 bug 藏起来。**
///
/// clang 不可用时跳过。
#[test]
fn ir_to_llvm_runs_match_c_backend_without_optimization() {
    if clang().is_none() {
        return;
    }
    let directory = scratch_dir("henosis-ir-to-llvm-run-o0");
    std::fs::create_dir_all(&directory).expect("建不了临时目录");
    let mut failures = Vec::new();
    for name in COVERED {
        if let Err(error) = compare_with_c_backend(name, Some("-O0"), &directory) {
            failures.push(error);
        }
    }
    assert!(
        failures.is_empty(),
        "{} 个用例在 -O0 下运行结果不一致:\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

// ---- 闭包捕获（0035 D4）的回归守卫 ----

/// 把一段源码走完「下降 → 生成 → clang 链接 → 运行」，返回 stdout。
///
/// 与 `compare_with_c_backend` 的区别只有参照物：C 后端对**捕获环境的**闭包直接报错
/// （`ir_to_c` / `cbackend` 都还没有环境结构），所以这里不能拿 C 产物当参照，
/// 只能拿解释器（`eval::run`，0035 指定的语义基准）与 ADR 里实测的期望值。
fn run_ir_source(src: &str, label: &str, directory: &Path) -> Result<String, String> {
    let clang = clang().expect("clang 已确认可用");
    let mir = henosis::lower::lower_source(src)
        .map_err(|error| format!("{label}: 下降到 MIR 失败 {error}"))?;
    let ir =
        henosis::ir_to_llvm::compile(&mir).map_err(|error| format!("{label}: 生成失败 {error}"))?;
    let ll = directory.join(format!("{label}.ll"));
    let exe = directory.join(format!("{label}{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&ll, &ir).map_err(|error| format!("写不了 .ll：{error}"))?;
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut inputs = vec![ll, manifest.join("src/cbackend_runtime.c")];
    if henosis::rt::needs_native_module(&ir) {
        inputs.push(manifest.join("src/cbackend_native.c"));
    }
    let native = native_lib(&ir, label)?;
    let extra = native
        .as_ref()
        .map(|lib| lib.args.clone())
        .unwrap_or_default();
    clang_link(&clang, None, &exe, &inputs, &extra)
        .map_err(|stderr| format!("{label}: clang 链接失败\n{stderr}"))?;
    let output = Command::new(&exe)
        .output()
        .map_err(|error| format!("跑不了产物：{error}"))?;
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

/// **循环里构造的闭包，各自读到当轮的值**（0035 D4）。
///
/// 这是这一刀里唯一会「测试全绿但实现是错的」的地方：把闭包环境做成
/// 「指向外层 slot 的指针」而不是「构造点复制的值」，`for i in 0..3 { f = () => i }`
/// 会让所有闭包读到终值（`2` / `2` 而不是 `0` / `2`），而 p1 / p5 / p11 / p15
/// 这类**非循环用例全部照常通过**。`09-lambdas` 与 `21-iter` 里的 lambda 都不捕获
/// 任何东西，也覆盖不到这个组合——所以必须单独钉住。
///
/// 两个程序就是 0035 §1.3 的 p3b / p3d，期望值来自那里的解释器实测。
/// 同时也与解释器现跑一遍比对：硬编码那份防「解释器漂了」，现跑那份防「两边一起漂」。
#[test]
fn closures_created_in_a_loop_snapshot_each_iteration() {
    if clang().is_none() {
        return;
    }
    let directory = scratch_dir("henosis-ir-to-llvm-closure-loop");
    std::fs::create_dir_all(&directory).expect("建不了临时目录");
    // p3b：两个闭包在不同迭代里被赋值，循环结束后才调用。
    let p3b = "var f0 = () => -1\n\
var f2 = () => -1\n\
for i in 0..3 {\n\
    if i == 0 {\n\
        f0 = () => i\n\
    }\n\
    if i == 2 {\n\
        f2 = () => i\n\
    }\n\
}\n\
print(f0())\n\
print(f2())\n";
    // p3d：每轮就地构造 + 调用。
    let p3d = "for i in 0..3 {\n\
    let f = () => i\n\
    print(f())\n\
}\n";
    let cases: &[(&str, &str, &str)] = &[
        ("closure-loop-p3b", p3b, "0\n2\n"),
        ("closure-loop-p3d", p3d, "0\n1\n2\n"),
    ];
    let mut failures = Vec::new();
    for (label, src, expected) in cases {
        let reference = match henosis::eval::run(src) {
            Ok(text) => text,
            Err(error) => {
                failures.push(format!("{label}: 解释器跑不动（{}）", error.message));
                continue;
            }
        };
        if &reference != expected {
            failures.push(format!(
                "{label}: 解释器输出与 0035 §1.3 的实测不符（期望 {expected:?}，实际 {reference:?}）"
            ));
        }
        match run_ir_source(src, label, &directory) {
            Ok(produced) => {
                if &produced != expected || produced != reference {
                    failures.push(format!(
                        "{label}: 循环里的闭包没有按「每轮快照」实现\n  IR 路径: {produced:?}\n  解释器: {reference:?}\n  期望: {expected:?}"
                    ));
                }
            }
            Err(error) => failures.push(error),
        }
    }
    assert!(
        failures.is_empty(),
        "闭包捕获的循环快照回归失败:\n{}",
        failures.join("\n\n")
    );
}


// ---- 分区循环（0031 D7.1）与循环控制（0031 D7.2）的回归守卫 ----

/// 把一段源码走完「下降 → ir_to_c → clang → 运行」，返回 stdout。
///
/// 与 `run_ir_source`（LLVM 侧）配对：分区与 break/continue 都是**两条新路径
/// 共享**的语义，任何一条算错都是「产物合法、结果不对」，必须真的跑起来比对。
fn run_ir_c_source(src: &str, label: &str, directory: &Path) -> Result<String, String> {
    let clang = clang().expect("clang 已确认可用");
    let mir = henosis::lower::lower_source(src)
        .map_err(|error| format!("{label}: 下降到 MIR 失败 {error}"))?;
    let code = henosis::ir_to_c::compile(&mir)
        .map_err(|error| format!("{label}: C 侧生成失败 {error}"))?;
    let path = directory.join(format!("{label}-irc.c"));
    let exe = directory.join(format!("{label}-irc{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&path, &code).map_err(|error| format!("写不了 .c：{error}"))?;
    // `ir_to_c` 的产物自带 RUNTIME 前缀（见 `ir_to_c::finish`），所以只编这一个文件；
    // 用到原生模块（时间 / 正则 / JSON）时才补内嵌静态库，与 `henosis build` 同口径。
    let native = native_lib(&code, label)?;
    let extra = native
        .as_ref()
        .map(|lib| lib.args.clone())
        .unwrap_or_default();
    clang_link(&clang, None, &exe, &[path], &extra)
        .map_err(|stderr| format!("{label}: C 侧 clang 链接失败\n{stderr}"))?;
    let output = Command::new(&exe)
        .output()
        .map_err(|error| format!("跑不了产物：{error}"))?;
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

/// 一条用例在三处（解释器 / 新 LLVM 路径 / 新 C 路径）必须给出**同一份**字节。
///
/// 期望值同时硬编码一份：硬编码那份防「解释器漂了」，现跑那份防「三处一起漂」。
fn check_three_way(
    label: &str,
    src: &str,
    expected: &str,
    directory: &Path,
    failures: &mut Vec<String>,
) {
    let reference = match henosis::eval::run(src) {
        Ok(text) => text,
        Err(error) => {
            failures.push(format!("{label}: 解释器跑不动（{}）", error.message));
            return;
        }
    };
    if reference != expected {
        failures.push(format!(
            "{label}: 解释器输出与期望不符（期望 {expected:?}，实际 {reference:?}）"
        ));
    }
    match run_ir_source(src, label, directory) {
        Ok(produced) => {
            if produced != expected || produced != reference {
                failures.push(format!(
                    "{label}: 新 LLVM 路径与解释器不一致\n  IR 路径: {produced:?}\n  解释器: {reference:?}"
                ));
            }
        }
        Err(error) => failures.push(error),
    }
    match run_ir_c_source(src, label, directory) {
        Ok(produced) => {
            if produced != expected || produced != reference {
                failures.push(format!(
                    "{label}: 新 C 路径与解释器不一致\n  C 路径: {produced:?}\n  解释器: {reference:?}"
                ));
            }
        }
        Err(error) => failures.push(error),
    }
}

/// **`break` / `continue` 必须是真的跳转。**
///
/// 缺陷原貌（2026-11-28 实测）：`parse` 把关键字落成「text = 关键字、无子节点」的
/// `ExprStmt`，`lower` 的兜底把它降成 `Stmt::Expr(Literal(Null))`——关键字变成空语句。
/// 于是 `for i in 0...10 { if i == 3 { break } … }` 在新路径上输出 **55** 而不是 **3**，
/// `continue` 同病（输出 **21** 而不是 **9**）。产物完全合法、编译器一声不响，
/// 只有真的跑起来比对才能发现——所以这条测试必须走「下降 → 生成 → 链接 → 运行」。
///
/// `examples/runnable` 33 个用例里**一条都没有**用过 break/continue（grep 为 0），
/// 这正是这个缺陷能活到现在的原因。
#[test]
fn break_and_continue_lower_to_real_jumps() {
    if clang().is_none() {
        return;
    }
    let directory = scratch_dir("henosis-loop-control");
    std::fs::create_dir_all(&directory).expect("建不了临时目录");
    // break：0 + 1 + 2 = 3
    let break_for = r#"var total = 0
for i in 0...10 {
    if i == 3 {
        break
    }
    total = total + i
}
print(total)
"#;
    // continue：跳过偶数 → 1 + 3 + 5 = 9
    let continue_for = r#"var total = 0
for i in 0...6 {
    if i mod 2 == 0 {
        continue
    }
    total = total + i
}
print(total)
"#;
    // break 在 while 里：跳的是**最近一层**
    let break_while = r#"var n = 0
while true {
    n = n + 1
    if n == 4 {
        break
    }
}
print(n)
"#;
    // continue 在 while 里：回到条件；递增写在前面，所以不会原地打转
    let continue_while = r#"var n = 0
var total = 0
while n < 6 {
    n = n + 1
    if n mod 2 == 1 {
        continue
    }
    total = total + n
}
print(total)
"#;
    // 嵌套循环：内层 break 只跳内层（0...3 是 0..3 四个值 × 2 = 8）
    let break_nested = r#"var count = 0
for i in 0...3 {
    for j in 0...10 {
        if j == 2 {
            break
        }
        count = count + 1
    }
}
print(count)
"#;
    // 列表迭代里的 continue（与区间循环共用同一套步进标签）
    let continue_list = r#"let xs = [1, 2, 3, 4, 5]
var total = 0
for x in xs {
    if x mod 2 == 0 {
        continue
    }
    total = total + x
}
print(total)
"#;
    let cases: &[(&str, &str, &str)] = &[
        ("break-for", break_for, "3\n"),
        ("continue-for", continue_for, "9\n"),
        ("break-while", break_while, "4\n"),
        ("continue-while", continue_while, "12\n"),
        ("break-nested", break_nested, "8\n"),
        ("continue-list", continue_list, "9\n"),
    ];
    let mut failures = Vec::new();
    for (label, src, expected) in cases {
        check_three_way(label, src, expected, &directory, &mut failures);
    }
    assert!(
        failures.is_empty(),
        "break / continue 的语义守卫失败:\n{}",
        failures.join("\n\n")
    );
}

/// **分区循环必须与解释器的 `partition_bounds` 逐字节一致。**
///
/// 段长 `len / N + (p < len % N ? 1 : 0)`、余数归靠前的段、`i` 是段号不是元素下标、
/// 空段一次都不执行——四条都在这里钉住。此外还有三种迭代源：列表、
/// 空列表 / `N > len` 的边界、**区间源**（`0..7 with 3 parts`，含闭区间 `0...6`）。
///
/// 区间源只出现在 LLVM 侧：`ir_to_c` 把区间当列表值求值（生成 `hi_ilist hi_t = (0 < 7)`），
/// 那是本任务之前就存在的缺陷，不在这一刀的范围内——所以区间那两条只跑解释器 / LLVM 两处。
#[test]
fn partition_matches_interpreter() {
    if clang().is_none() {
        return;
    }
    let directory = scratch_dir("henosis-partition");
    std::fs::create_dir_all(&directory).expect("建不了临时目录");
    // 7 个元素切 3 段 → 3 / 2 / 2；`i` 是段号
    let parts = r#"let xs = [10, 20, 30, 40, 50, 60, 70]
for i, x in xs with 3 parts {
    print("{i}={x}")
}
"#;
    // 单绑定形式：只有元素，没有段号
    let single = r#"let xs = [1, 2, 3]
for x in xs with 2 parts {
    print(x)
}
"#;
    // 空列表：任何段都不执行
    let empty = r#"let empty = [ ... 0 ]
for i, x in empty with 3 parts {
    print("never {i}")
}
print("done")
"#;
    // N > len：只有前面的段非空
    let more_parts = r#"let one = [42]
for i, x in one with 4 parts {
    print("{i}={x}")
}
"#;
    // 官方示例（0005:85）：以分区序号索引的容器带出结果
    let sum = r#"let arr = [1, 2, 3, 4, 5, 6, 7, 8, 9]
let sum = [ , , ]
for i, x in arr with 3 parts {
    sum[i] += x
}
print(sum)
"#;
    // continue 在分区体内合法：`i` / `x` 的绑定是唯一可依赖的东西
    let keep_odd = r#"let xs = [1, 2, 3, 4, 5, 6]
for i, x in xs with 3 parts {
    continue when x mod 2 == 0
    print("{i}:{x}")
}
"#;
    let cases: &[(&str, &str, &str)] = &[
        (
            "partition-parts",
            parts,
            "0=10\n0=20\n0=30\n1=40\n1=50\n2=60\n2=70\n",
        ),
        ("partition-single-binding", single, "1\n2\n3\n"),
        ("partition-empty", empty, "done\n"),
        ("partition-more-parts-than-items", more_parts, "0=42\n"),
        ("partition-sum", sum, "[6, 15, 24]\n"),
        ("partition-continue", keep_odd, "0:1\n1:3\n2:5\n"),
    ];
    let mut failures = Vec::new();
    for (label, src, expected) in cases {
        check_three_way(label, src, expected, &directory, &mut failures);
    }

    // 区间源：只有解释器 + 新 LLVM 路径（C 侧区间分区是既有缺陷，见上面的说明）。
    let range_cases: &[(&str, &str, &str)] = &[
        (
            "partition-range",
            r#"for i, x in 0..7 with 3 parts {
    print("{i}={x}")
}
"#,
            "0=0\n0=1\n0=2\n1=3\n1=4\n2=5\n2=6\n",
        ),
        (
            "partition-range-inclusive",
            r#"for i, x in 0...6 with 3 parts {
    print("{i}={x}")
}
"#,
            "0=0\n0=1\n0=2\n1=3\n1=4\n2=5\n2=6\n",
        ),
    ];
    for (label, src, expected) in range_cases {
        let reference = match henosis::eval::run(src) {
            Ok(text) => text,
            Err(error) => {
                failures.push(format!("{label}: 解释器跑不动（{}）", error.message));
                continue;
            }
        };
        if reference != *expected {
            failures.push(format!(
                "{label}: 解释器输出与期望不符（期望 {expected:?}，实际 {reference:?}）"
            ));
        }
        match run_ir_source(src, label, &directory) {
            Ok(produced) => {
                if produced != *expected || produced != reference {
                    failures.push(format!(
                        "{label}: 区间分区的 LLVM 输出与解释器不一致\n  IR 路径: {produced:?}\n  解释器: {reference:?}"
                    ));
                }
            }
            Err(error) => failures.push(error),
        }
    }

    assert!(
        failures.is_empty(),
        "分区循环的语义守卫失败:\n{}",
        failures.join("\n\n")
    );
}

// ---- native_parity 四条缺口的回归守卫（2026-11-28）----

/// 这四条的共同特征：**产物合法、报错很晚**，单看 examples/runnable 全绿。
///
/// 修点都在 `ir_to_llvm`：
///
/// 1. `branch_flag` 只认 `i32` / `i1`，而 `%hi_ilist` 的元素恒为 `i64`，
///    于是 `not is-composite[i]` 这类「布尔装在整数数组里」的条件直接报
///    「条件类型不支持：i64」；
/// 2. 标量 `switch` 的 `_` 走 `pattern_constant`（只认常量模式），报
///    「尚未支持该 switch 模式：Wildcard」——而 `emit_result_switch` 早就支持了；
/// 3. `DateTime.fromUnix` 与 `DateTime.part(.field)` 两个内建没接线；
/// 4. `Stmt::Block`（`var j = 0 then while …` 展开出的独立块）不在 `emit_stmt` 里。
///
/// 判据与其它几条一致：解释器是语义基准，LLVM 路径的产物必须逐字节相同。
/// C 侧（`ir_to_c`）当前另有缺口，所以这里只对解释器，不比较 C 产物。
#[test]
fn native_parity_gaps_stay_closed() {
    if clang().is_none() {
        return;
    }
    let directory = scratch_dir("henosis-native-parity-gaps");
    std::fs::create_dir_all(&directory).expect("建不了临时目录");
    // 1：布尔元素从整数数组里读出来是 i64，`not` 与 `if` 都得接受它。
    let integer_array_condition = r#"var flags = [ ... 3 ] filled with false
flags[1] = true
print(not flags[0])
print(not flags[1])
if not flags[1] {
    print("not-set")
}
for i in 0...2 {
    if not flags[i] {
        print(i)
    }
}
"#;
    // 2：标量 switch 的 `_`（通配无条件命中，与 emit_result_switch 同一判据）。
    let wildcard_switch = r#"type Kind = A | B

fn pick(k: Kind) -> Integer {
    switch k {
        A => 10
        _ => 20
    }
}

fn wide(k: Kind) -> Integer {
    switch k {
        _ => 99
    }
}

print(pick(A))
print(pick(B))
print(wide(B))
"#;
    // 3：`then` 展开出的独立语句块（Decl + While 包在 Stmt::Block 里）。
    // `j` 的作用域就是这个块（`then` 是块级作用域），循环外读它不合法。
    let then_block = r#"fn drain(n: Integer) -> Integer {
    var total = 0
    var j = 0 then while j < n {
        total += j
        j += 1
    }
    total
}

main() {
    print(drain(4))
}
"#;
    // 4：时间内建（要链 henosis-rt，走 run_ir_source 的原生库那一档）。
    let time_builtins = r#"let t0 = DateTime.fromUnix(0)
let t1 = DateTime.fromUnix(86400)
print(t0.toIso())
print(t1.toIso())
print(t0.part(.year))
print(t1.part(.day))
"#;
    let cases: &[(&str, &str)] = &[
        ("gap-i64-condition", integer_array_condition),
        ("gap-wildcard-switch", wildcard_switch),
        ("gap-then-block", then_block),
        ("gap-time-builtins", time_builtins),
    ];
    let mut failures = Vec::new();
    for (label, src) in cases {
        let reference = match henosis::eval::run(src) {
            Ok(text) => text,
            Err(error) => {
                failures.push(format!("{label}: 解释器跑不动（{}）", error.message));
                continue;
            }
        };
        match run_ir_source(src, label, &directory) {
            Ok(produced) => {
                if produced != reference {
                    failures.push(format!(
                        "{label}: LLVM 路径与解释器不一致\n  IR 路径: {produced:?}\n  解释器: {reference:?}"
                    ));
                }
            }
            Err(error) => failures.push(error),
        }
    }
    assert!(
        failures.is_empty(),
        "native_parity 四条缺口的回归守卫失败:\n{}",
        failures.join("\n\n")
    );
}

// ---- native_parity 剩余三条缺口的回归守卫（2026-11-28）----

/// 布尔语义 / 表达式 if / 文本 switch 三条的共同特征：**IR 合法、输出不对**。
///
/// 1. `value_kinds`：`slot_llvm_types` 是**声明**的槽宽，语言层的变量却是动态类型。
///    `var n = 0` 之后 `n = 1 < 2`，槽仍是 i64；打印 / 插值若不查「此刻装的是什么」，
///    `print(n)` 印 1 而解释器说 true——同一份语义两种结果（0034 §6.1 第五例）。
/// 2. `Value::If`：以前落「尚未支持的值：If」。对照物只有解释器（C 侧另有实现）。
/// 3. 文本 switch：`icmp eq i8*` 比的是**地址**，运行期 `join` 出来的字符串永远不等，
///    所有分支静默走 `_`；必须 `strcmp`。
///
/// 判据与其它几条一致：解释器是语义基准，LLVM 路径逐字节相同。
#[test]
fn native_parity_boolean_if_text_switch_stay_closed() {
    if clang().is_none() {
        return;
    }
    let directory = scratch_dir("henosis-native-parity-tail");
    std::fs::create_dir_all(&directory).expect("建不了临时目录");
    // 两个方向都要钉住：布尔槽收整数、整数槽收布尔；插值两条路径（print / 值位置）。
    let boolean_kinds = r#"var c = false
c = 5
print(c)
print("c={c}")
var n = 0
n = 1 < 2
print(n)
print("n={n}")
var flip = false
flip = 7
print(flip)
flip = true
print(flip)
"#;
    // 表达式 if：文本与整数两种结果类型，外加分支里的块尾表达式。
    let expression_if = r#"let mode = "odd"

fn tag(n: Integer) -> Text {
    if n mod 2 == 0 {
        "even"
    } else {
        "odd"
    }
}

main() {
    let label = if mode == "odd" then "奇" else "偶"
    print(label)
    let n = if 2 > 1 then 7 else 9
    print(n)
    print(tag(4))
}
"#;
    // 文本 switch：`.name` 常量模式 + 运行期拼出来的字符串（后者比指针必失配）。
    let text_switch = r#"fn classify(m: Text) -> Text {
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
    let cases: &[(&str, &str, &str)] = &[
        (
            "tail-boolean-kinds",
            boolean_kinds,
            "5\nc=5\ntrue\nn=true\n7\ntrue\n",
        ),
        (
            "tail-expression-if",
            expression_if,
            "奇\n7\neven\n",
        ),
        (
            "tail-text-switch",
            text_switch,
            "get\npost\nother\nget\n",
        ),
    ];
    let mut failures = Vec::new();
    for (label, src, expected) in cases {
        let reference = match henosis::eval::run(src) {
            Ok(text) => text,
            Err(error) => {
                failures.push(format!("{label}: 解释器跑不动（{}）", error.message));
                continue;
            }
        };
        if reference != *expected {
            failures.push(format!(
                "{label}: 解释器输出与期望不符（期望 {expected:?}，实际 {reference:?}）"
            ));
        }
        match run_ir_source(src, label, &directory) {
            Ok(produced) => {
                if produced != *expected || produced != reference {
                    failures.push(format!(
                        "{label}: LLVM 路径与解释器不一致\n  IR 路径: {produced:?}\n  解释器: {reference:?}"
                    ));
                }
            }
            Err(error) => failures.push(error),
        }
    }
    assert!(
        failures.is_empty(),
        "布尔语义 / 表达式 if / 文本 switch 的回归守卫失败:\n{}",
        failures.join("\n\n")
    );
}

// ---- 文本拼接（`Text + Text`）的回归守卫（2026-11-29）----

/// 文本 `+` 在 LLVM 路径上必须落成 **fmt 池拼接**，而不是算术。
///
/// 缺陷背景：`fn greet(name: Text) -> Text => "hi " + name` 曾经报
/// `ir_to_llvm 不支持的类型转换：i8* -> i64`——文本一路落进整数分支，
/// 报出与事实无关的类型转换错误。C 后端一直是**对的**（它在 `emit_value` 里有一条
/// `text_concat` 分支，落 `hi_fmt_begin` / `hi_fmt_str`），所以这条差异纯在
/// `emit_binary_codes` 缺分支，不在 lower。
///
/// 三件事一起钉：
///
/// 1. 产物形状是 `@hi_fmt_begin` + 两次 `@hi_fmt_str`（与 C 侧同一套运行时）；
/// 2. IR 被 clang 接受（形状错了会把 `i8*` 喂给 `add`，当场拒绝）；
/// 3. 运行输出与解释器（语义基准）逐字节一致——`i8*` 一旦被当成 i64，
///    IR 仍可能编译通过，只有跑起来才看得见。
#[test]
fn text_concat_generates_format_pool_concat_and_runs() {
    let source = r#"fn greet(name: Text) -> Text => "hi " + name

fn tag(prefix: Text, value: Text) -> Text => prefix + ":" + value

main() {
    let name: Text = "ada"
    print(greet(name))
    print("a" + "b" + "c")
    print(tag("id", "42"))
    let joined: Text = name + "!"
    print(joined)
    print(joined == "ada!")
    var acc: Text = ""
    for i in 0..3 {
        acc = acc + "x"
    }
    print(acc)
    let items: List<Text> = ["p", "q"]
    print("[" + items[0] + "]")
    print("{items[0]}{items[1]} and {joined}")
}
"#;
    let expected = "hi ada\nabc\nid:42\nada!\ntrue\nxxx\n[p]\npq and ada!\n";
    let mir = henosis::lower::lower_source(source).expect("下降应当成功");
    let ir = henosis::ir_to_llvm::compile(&mir).expect("文本拼接必须能在 LLVM 路径上生成");
    assert!(
        ir.contains("call i8* @hi_fmt_begin()"),
        "文本拼接应当落成 fmt 池拼接，实际的 IR：\n{ir}"
    );
    assert!(
        ir.contains("@hi_fmt_str"),
        "文本拼接应当用 hi_fmt_str 追加操作数，实际的 IR：\n{ir}"
    );
    // 绝不能退化成「把指针当整数加」——那正是缺陷的原始形态。
    assert!(
        !ir.contains("不支持的类型转换"),
        "文本拼接退化成了类型转换：\n{ir}"
    );
    // 解释器是语义基准：先确认期望值本身是对的（防硬编码那份过时）。
    let reference = henosis::eval::run(source).expect("解释器应当能跑");
    assert_eq!(reference, expected, "解释器输出与期望不符");
    if clang().is_none() {
        return;
    }
    let directory = scratch_dir("henosis-ir-to-llvm-text-concat");
    std::fs::create_dir_all(&directory).expect("建不了临时目录");
    let produced =
        run_ir_source(source, "text-concat", &directory).expect("文本拼接必须能链接并运行");
    assert_eq!(
        produced, expected,
        "LLVM 路径的文本拼接输出与解释器不一致"
    );
}

/// 混排拼接（`Text + Integer / Number / Boolean`）走与插值**同一套**追加分派，
/// 运行输出与解释器（语义基准）逐字节一致。
///
/// 缺陷背景：解释器的 `add` 从第一天起就是「任一边是 Str 就按 Display 拼」，
/// 两个后端却各自拒绝——同一行程序 `run` 印 `n=5`、`build` 编不过。
#[test]
fn mixed_text_and_number_addition_uses_the_format_pool_and_runs() {
    let source = r#"fn label(n: Integer, price: Number, ok: Boolean) -> Text {
    "n=" + n + ", p=" + price + ", ok=" + ok
}

fn main() {
    print(label(3, 2.5, true))
    var s = "a"
    s += "b"
    print(s)
}
"#;
    let expected = "n=3, p=2.5, ok=true\nab\n";
    let mir = henosis::lower::lower_source(source).expect("下降应当成功");
    let ir = henosis::ir_to_llvm::compile(&mir).expect("混排拼接必须能在 LLVM 路径上生成");
    for append in ["@hi_fmt_int", "@hi_fmt_float", "@hi_fmt_bool"] {
        assert!(
            ir.contains(append),
            "混排拼接应当落成 {append} 追加，实际的 IR：\n{ir}"
        );
    }
    // 绝不能退化：指针当整数加会报「不支持的类型转换」。
    assert!(
        !ir.contains("不支持的类型转换"),
        "混排拼接退化成了类型转换：\n{ir}"
    );
    let reference = henosis::eval::run(source).expect("解释器应当能跑");
    assert_eq!(reference, expected, "解释器输出与期望不符");
    if clang().is_none() {
        return;
    }
    let directory = scratch_dir("henosis-ir-to-llvm-mixed-concat");
    std::fs::create_dir_all(&directory).expect("建不了临时目录");
    let produced =
        run_ir_source(source, "mixed-concat", &directory).expect("混排拼接必须能链接并运行");
    assert_eq!(produced, expected, "LLVM 路径的混排拼接输出与解释器不一致");
}

/// 没有追加器的类型（容器）必须**明确报错**，不能退回按整数追加。
///
/// 这是「放开混排」的边界，与字符串插值完全相同。
#[test]
fn text_concat_with_container_is_rejected_loudly() {
    let source = "let xs = [1, 2]\nprint(\"x=\" + xs)\n";
    let mir = henosis::lower::lower_source(source).expect("下降应当成功");
    let error = match henosis::ir_to_llvm::compile(&mir) {
        Ok(ir) => panic!("文本 + 列表应当报错，却生成了 IR：\n{ir}"),
        Err(error) => error,
    };
    assert!(
        error.contains("文本拼接 / 插值不支持"),
        "报错没有指对地方：{error}"
    );
}



