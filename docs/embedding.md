# 嵌入 Henosis：宿主 API

> 读者：宿主作者（编辑器宿主、构建脚本、服务端执行器，以及将来的 C / JS 绑定）。
> 契约原文是 [`crates/henosis/src/api.rs`](../crates/henosis/src/api.rs) 的模块文档；本文是它的展开版：可复制示例、逐项限制，以及**宿主必须自己兜的那部分**。
> 语汇（三条执行路径、MIR、诊断）先看 [architecture.md](architecture.md)。

## 一句话

宿主只 `use henosis::api`：**六个入口、两类错误、一份 `API_VERSION`**。crate 里其余 `pub mod` 是编译器的内部结构，不是契约。

## 1. 什么算承诺

| 面 | 内容 | 稳定性 |
|---|---|---|
| `henosis::api` | `Engine`、六个自由函数、`Diagnostic` / `Diagnostics` / `ApiError`、`RunOptions` / `OutputPolicy`、`RunOutput`、`ModuleUnit`、`CTranslationUnit` / `LlvmModule`、`API_VERSION` 与 `CODE_*` 常量 | **契约**：0.x 的同一 MINOR 内只增不改不删（§8） |
| 其余 `pub mod` | `parser` / `check` / `eval` / `lower` / `ir_to_c` / `ir_to_llvm` / `modules` / `lsp` …… | 内部结构，随实现演进。CLI、测试、LSP 直接用它们属于**同仓消费者**，与外部宿主的稳定面不是一回事 |
| CLI 文本 | `henosis run` 往终端打的 `行: 文案` | 不对齐。API 给结构化诊断；文案同源，形状不同 |

本文里的「等价 CLI」一律指：**判据与顺序**相同，不是输出文案相同。

## 2. API 概览

### 2.1 六个自由函数

| 入口 | 输入 | 成功 | 失败 | 等价 CLI | 备注 |
|---|---|---|---|---|---|
| `parse(source)` | `&str` | `SourceSummary` | `Diagnostics` | `henosis parse` | 只拒**解析诊断**；解析兜底不拒，计数留在 `fallbacks` |
| `check(source)` | `&str` | `SourceSummary` | `Diagnostics` | `henosis check` | 语法门（诊断 + 兜底）过了才跑 `check::check` |
| `run(source, &RunOptions)` | `&str` + 选项 | `RunOutput` | `ApiError` | `henosis run` | 语法门 → 静态检查（可关）→ 步数预算 → 解释器 |
| `run_modules(&[ModuleUnit], &RunOptions)` | 模块清单 + 选项 | `RunOutput` | `ApiError` | `henosis run`（多文件） | **最后一个单元是入口**；空清单给空输出 |
| `export_c_source(source)` | `&str` | `CTranslationUnit` | `ApiError` | `henosis build` 的 C 腿 | 到 C 源码为止，**不调 clang** |
| `export_llvm_source(source)` | `&str` | `LlvmModule` | `ApiError` | `henosis build --emit-llvm` 的 IR 腿 | 到 IR 文本为止，**不调 clang** |

两处不对称，宿主必须记住：

- `parse` / `check` 的错误类型是 `Diagnostics`，**不是** `ApiError`——它们没有「选项」可谈。
- `export_*` 只吃源码：`RunOptions` 的 `args` / `jobs` / `output` / `step_budget` 对它们没有意义。签名上就没有这个参数，因此不会静默生效。

### 2.2 `Engine`

`Engine` 只是「带一份默认 `RunOptions` 的转发层」，**没有内部可变状态**。方法名与自由函数一一对应，`*_with` 系列接受显式选项。

| 方法 | 等价于 |
|---|---|
| `Engine::new()` / `Engine::with_defaults(RunOptions)` | 构造（默认：串行、捕获输出、跑静态检查） |
| `defaults() -> &RunOptions` | 读默认选项 |
| `parse(&self, source)` | `parse(source)` |
| `check(&self, source)` | `check(source)` |
| `run(&self, source)` | `run(source, defaults)` |
| `run_with(&self, source, &options)` | `run(source, options)` |
| `run_modules(&self, &units)` | `run_modules(units, defaults)` |
| `run_modules_with(&self, &units, &options)` | `run_modules(units, options)` |
| `export_c_source(&self, source)` | `export_c_source(source)` |
| `export_llvm_source(&self, source)` | `export_llvm_source(source)` |

### 2.3 数据型

| 类型 | 字段 / 方法 | 说明 |
|---|---|---|
| `SourceSummary` | `tokens` / `top_level_items` / `fallbacks` | 只透出三个数，**不暴露 AST** |
| `FallbackStats` | `decl` / `expression_statement` / `for_header` / `type_annotation` / `total()` | 四类解析兜底的计数 |
| `RunOutput` | `stdout` / `stderr` / `exit_code` | 后两个本轮恒为空 / 恒 0（§9） |
| `ModuleUnit` | `ModuleUnit::new(path, source)`；字段 `path` / `source` | `path` 只用于错误上下文 |
| `CTranslationUnit` | `code` / `needs_native_runtime` | `code` 是**自包含**翻译单元（§7.1） |
| `LlvmModule` | `code` / `needs_native_runtime` / `needs_native_adapters` | IR **不**内嵌 C 运行时（§7.2） |
| `OutputPolicy` | `Captured`（默认）/ `MirrorToHost` | 见 §5.4 |

`tokens` 是词法记号总数，**含空白与注释**（词法器无损）；`top_level_items` 是顶层条目数；`fallbacks.type_annotation` **不**参与任何拒绝判据——标注解析不出来时丢的是标注本身，声明结构仍成立。

## 3. 快速开始

```toml
[dependencies]
henosis = { path = "../Henosis/crates/henosis" }
```

> 该 crate 只产出 `rlib` 与 `henosis` 可执行文件，**没有 `cdylib`**：本轮无法从 C / Python / Node 直接 `dlopen` 它（§9.4）。

### 3.1 解析与检查

```rust
use henosis::api::Engine;

let engine = Engine::new();

// parse：兜底不算失败，计数留在 summary.fallbacks 里
if let Ok(summary) = engine.parse("print(\"hi\")") {
    println!("tokens={} items={}", summary.tokens, summary.top_level_items);
}

// check：同一份源码的更严口径（解析兜底也会拒）
match engine.check("let x: Integer =") {
    Ok(_) => println!("通过"),
    Err(diagnostics) => {
        for d in diagnostics.iter() {
            println!("{:?}/{}: {} ({}..{})", d.phase, d.code, d.message, d.start, d.end);
        }
    }
}
```

### 3.2 运行

```rust
use henosis::api::{OutputPolicy, RunOptions};

let options = RunOptions::default()
    .with_args(vec!["a".to_string(), "b".to_string()])
    .with_jobs(2)
    .with_output(OutputPolicy::MirrorToHost);

match henosis::api::run("print(Process.args())", &options) {
    Ok(output) => print!("{}", output.stdout), // MirrorToHost 时宿主 stdout 也会收到一份
    Err(error) => eprintln!("[{}] {}", error.code(), error.message()),
}
```

### 3.3 多模块

```rust
use henosis::api::{ModuleUnit, RunOptions};

// 最后一个单元是入口；前面的只跑声明。
let units = vec![
    ModuleUnit::new("util.henosis", "fn twice(x: Integer) -> Integer { x * 2 }"),
    ModuleUnit::new("main.henosis", "print(1)"),
];
let output = henosis::api::run_modules(&units, &RunOptions::default())?;
```

本层**不做**模块解析：`import` / `using` 的加载与拼接在 `modules` 模块，由 CLI 的多文件路径负责（[0021](decisions/0021-module-system.md)）。

### 3.4 导出 C / LLVM

```rust
let c = henosis::api::export_c_source("print(\"hi\")")?;
println!("{} bytes, needs_native_runtime={}", c.code.len(), c.needs_native_runtime);

let ir = henosis::api::export_llvm_source("print(\"hi\")")?;
println!("{} bytes, adapters={}", ir.code.len(), ir.needs_native_adapters);
```

产物怎么变成可执行文件见 §7。

## 4. 错误模型

### 4.1 `Diagnostic`

| 字段 | 类型 | 语义 |
|---|---|---|
| `severity` | `Severity` | 本轮恒为 `Error`；`Warning` 只给 lint 接入预留，**尚未产生** |
| `phase` | `Phase` | `Syntax` / `StaticCheck` / `Runtime` / `Lower` / `Codegen` |
| `code` | `&'static str` | 稳定短名（§4.4）。改名等同破坏性变更 |
| `message` | `String` | 给用户看的文案，与 CLI 同一份来源 |
| `line` / `column` | `u32` | 1-based。**列按字符计，不按字节**。`line == 0` 表示无位置 |
| `start` / `end` | `usize` | UTF-8 字节区间，0-based，`end` 不含；无位置时为 0 |

辅助方法：`has_position()`（`line > 0`）、`is_error()`。

位置只有三种形态，宿主按形态决定怎么高亮：

| 形态 | `line` | `column` | `start` / `end` | 出现的场景 |
|---|---|---|---|---|
| 精确区间 | ≥1 | ≥1 | 真实字节偏移 | 语法（诊断与兜底）、语义检查、下降 |
| 整行 | ≥1 | 1 | 该行行首到行尾（不含换行） | 运行期：`eval::RuntimeError` 只带行号，不带列与区间 |
| 无位置 | 0 | 0 | 0 / 0 | 运行期致命错误（步数超限、分区超时）、C / LLVM 代码生成整体失败 |

要把运行期诊断精确到列，得先在解释器侧带上 span——本轮没有，宿主别指望。

### 4.2 `Diagnostics`

- 空集表示该阶段通过。
- `Deref<Target = [Diagnostic]>`：`is_empty` / `len` / `iter` / `first` 直接可用；另有 `as_slice()` / `into_vec()` / `codes()`。
- 顺序与 CLI 打印顺序一致：先解析诊断，再语义检查；同一来源内按 `check::check` 的输出顺序。
- `Display` 每条一行、换行分隔，格式 `行:列: 文案`（无位置时只打文案）。

### 4.3 `ApiError`

```rust
pub enum ApiError {
    Diagnostics(Diagnostics),
    UnsupportedOption { option: &'static str, message: String },
}
```

第二种单列，是为了让「宿主要求了、当前实现做不到」永远**显式暴露**，而不是默默按默认行为跑完。它只有一种来源：`RunOptions::step_budget` 换了预算（§5.2）。

| 方法 | 行为 |
|---|---|
| `diagnostics() -> &[Diagnostic]` | `UnsupportedOption` 时为空切片 |
| `first() -> Option<&Diagnostic>` | 最靠前的一条 |
| `code() -> &'static str` | 首条诊断的 `code`；选项类错误是 `E-UNSUPPORTED-OPTION` |
| `message() -> &str` | 首条诊断文案，或选项不可用的说明 |
| `into_diagnostics() -> Diagnostics` | 取走诊断集（选项类错误给空集） |

`Display` 只列首条，多于一条时补一句「（共 N 条诊断，此处只列首条）」。要完整列表请自己遍历 `diagnostics()`。

### 4.4 `code` 一览

| code | 阶段 | 谁产生 | 备注 |
|---|---|---|---|
| `E-SYNTAX` | `Syntax` | 解析器 diagnostics（`CODE_SYNTAX`） | 语法错误 |
| `E-DECL-INITIALIZER` / `E-STMT-UNSUPPORTED` / `E-FOR-HEADER` | `Syntax` | 解析兜底（`parse_gaps` 的具体码） | 与 CLI / lint 印的是同一个字符串 |
| `E-SYNTAX-FALLBACK` | — | 无人产生（`CODE_SYNTAX_FALLBACK`） | 保留给宿主做「是不是语法兜底」的粗判，**不会**出现在 `Diagnostic::code` 里 |
| `E-MEMBER` / `E-ARITY` / `E-RETURN-TYPE` / `E-UNDEFINED` …… | `StaticCheck` | **直接复用** `check::CheckCode` 的短名 | 这里不另造映射表 |
| `E-RUNTIME` | `Runtime` | `eval::RuntimeError` | 运行期失败 |
| `E-LOWER` | `Lower` | `lower::lower_source` | AST → MIR 失败，带 span |
| `E-CODEGEN` | `Codegen` | `ir_to_c` / `ir_to_llvm` | 无位置；文案以「C 代码生成失败: 」/「LLVM IR 生成失败: 」开头 |
| `E-UNSUPPORTED-OPTION` | — | `ApiError::UnsupportedOption` | 选项无法兑现 |

`check::CheckCode` 的完整清单以 `crates/henosis/src/check.rs` 的 `as_str` 为准（`E-MEMBER`、`E-ARITY`、`E-QUESTION-NOT-RESULT`、`E-PARTITION-TIMEOUT`、`E-FFI-NAME` ……），本文不复述。

### 4.5 严格度阶梯（宿主最常踩的一处）

| 入口 | 解析诊断 | 解析兜底 | `check::check` | 下降 | 代码生成 |
|---|---|---|---|---|---|
| `parse` | 拒 | **不拒**（只计数） | 不跑 | — | — |
| `check` | 拒 | 拒 | 跑 | — | — |
| `run` | 拒 | 拒 | 默认跑（`static_checks: false` 可关） | — | — |
| `run_modules` | 只对**入口源码** | 只对入口源码 | 只对入口源码 | — | — |
| `export_c_source` | 拒 | 拒 | 跑 | 跑 | 跑 |
| `export_llvm_source` | 拒 | 拒 | 跑 | 跑 | 跑 |

「兜底」是解析器的既有设计：解析失败就退化为不透明区间并计数，不报错。所以 `parse` 通过**不等于** `check` 通过。需要与 `henosis check` 一致的口径就用 `check`。

`run_modules` 的其余单元不过本层的门：它们的语法/语义由解释器自行处理，本模块**不保证**其错误以 `Phase::Syntax` / `Phase::StaticCheck` 报出。

## 5. `RunOptions`

用 `Default` + 链式 `with_*` 构造（不要字面量构造：将来加字段会破坏它）。

| 字段 | 默认 | 构建方法 | 一句话 |
|---|---|---|---|
| `args: Vec<String>` | 空 | `with_args(Vec<String>)` | 程序看到的 `Process.args()` |
| `step_budget: Option<u64>` | `None` | `with_step_budget(u64)` | 解释器步数上限 |
| `jobs: usize` | `1` | `with_jobs(usize)` | 分区循环并行度；`0` 与 `1` 等价 |
| `output: OutputPolicy` | `Captured` | `with_output(OutputPolicy)` | 只收集 / 同时镜像到宿主 stdio |
| `static_checks: bool` | `true` | `without_static_checks()` | 是否跑完整的 `check::check` |

### 5.1 `args`

- 运行期间被装进 `process` 模块的**进程级**参数槽；运行结束——**含失败路径与 panic 展开**——恢复成运行前的值（守卫式安装/恢复）。
- 空列表表示「程序没有参数」，**不会**回退到宿主进程 argv。要透传宿主参数请显式填 `std::env::args().skip(1).collect()`。
- 槽必须是进程级而不是线程局部量：解释器的分区循环会把段循环放进线程池，段线程里的用户代码同样可能调 `Process.args()`。
- 因此**同一时刻只应有一次带参数的运行**；并发跑不同参数的程序需要分进程（§6）。

### 5.2 `step_budget`

- 对应解释器的环境变量 `HENOSIS_STEP_LIMIT`；`None` 表示用解释器内置默认值。
- 解释器用 `OnceLock` **只读一次**环境变量。本模块在第一次运行前写进去并记住写入值；同一进程内再要求**不同**预算会显式失败（`ApiError::UnsupportedOption { option: "step_budget" }`），而不是静默无操作。
- 若宿主在本进程内**已经先跑过解释器**（CLI 路径或更低的 `eval::*` 直调），`OnceLock` 可能早已定型，此时预算请求不保证生效——本模块只能保证「自己写过的那次」。
- 结论：一次性、可预测的预算请在启动时确定，不要每次运行都换。

### 5.3 `jobs`

- `jobs > 1` 时**只有** `with N parts` 那一类分区循环走有界线程池（`eval::run_with_jobs`）；其余部分仍是单线程。
- `0` 被 `max(1)` 归一为 `1`，与串行等价。
- 并行度不进语法、不改语义；它只影响执行方式。

### 5.4 `output`

| 取值 | 行为 |
|---|---|
| `Captured`（默认） | 只收集到 `RunOutput.stdout`，宿主自己决定怎么显示 |
| `MirrorToHost` | 收集的同时原样写到宿主 stdout（锁定后 `write_all` + `flush`） |

`MirrorToHost` **不是流式**：程序跑完才写出，失败时一行都不写出（`eval::run*` 的 `Err` 路径本来就看不见已完成的输出，与 CLI 的「半截输出到不了 stdout」同口径）。

### 5.5 `static_checks`

- `true`（默认）：与 `henosis run` 完全同口径，语法门之后跑完整 `check::check`。
- `false`：**只**跳过语义检查，语法门（含解析兜底）仍然生效。给 REPL 一类快速迭代的宿主用；此时行为**不再**与 `henosis run` 一致，报告问题时要说明这一点。

## 6. 线程与并发

### 6.1 可以共享的

`Engine` 只持有 `RunOptions`（全 owned），是 `Send + Sync`，可被多处共享；需要不同选项的线程各自 `clone()` 一份即可。`RunOutput` / `Diagnostics` / 诊断本身也都是纯数据。

### 6.2 进程级可变状态（并发前必须读这张表）

| 状态 | 位置 | 影响 |
|---|---|---|
| 程序参数槽 | `process::PROGRAM_ARGS`（`RwLock<Option<Vec<String>>>`） | 运行期间临时改写、结束即恢复；两次并发运行会互相覆盖 |
| 步数预算记录 | `api::APPLIED_STEP_BUDGET`（`Mutex<Option<u64>>`） | 只影响「同一进程内换预算」的错误判定 |
| 日志级别 | `log::LEVEL`（进程级 `AtomicU8`） | 程序里改 `Log` 级别会**跨运行**留存，影响之后的每一次运行 |
| 真实环境变量 | `std::env` | `Process.set` 真的写宿主进程环境；`Process.get` 真的读它 |
| 文件 / 网络 / 子进程 | `Fs` / `Net` / `Process.run` | 直接作用宿主环境，见 §9.1 |

### 6.3 并发规则

| 场景 | 是否安全 |
|---|---|
| 多个线程各自 `run` 一份**不带 `args`** 的程序 | 安全（步数预算记录只做相等判断；除日志级别与步数上限外，解释器没有跨运行的进程级状态） |
| 并发 `run` 且 `args` 不同 | **不安全**，会互相覆盖。要么串行，要么分进程 |
| 并发 `run` 且分别要求不同 `step_budget` | 后到者得到 `E-UNSUPPORTED-OPTION`，不是数据竞争 |
| 并发 `parse` / `check` / `export_*` | 安全（不读进程级槽，也不写全局状态） |
| `jobs > 1` | 解释器内部起线程；宿主不需要额外同步，返回值不跨调用共享 |

### 6.4 panic 不被兜住

`api` 模块**没有** `catch_unwind`：解释器若 panic，会照常向宿主线程展开。本轮不承诺「API 永不 panic」；需要隔离的宿主请把执行放进独立线程或独立进程。

（计划中的 C ABI 边界才要求 `catch_unwind` 后返回 `HI_PANIC`，那是下一轮的事，§9.4。）

## 7. C / LLVM 产物怎么链接

`export_*` 只给文本。把它们变成可执行文件的那一步**留在宿主**（CLI 里是 `henosis build`，它额外处理目标 ABI 探测、`HENOSIS_CC`、内嵌静态库与 MSVC/gnu 的拒绝逻辑）。

### 7.1 C：`CTranslationUnit`

`code` 是**自包含的翻译单元**：运行时前缀（`cbackend_runtime.c`）已内嵌，时间库（`time_prelude`）与 native 适配层（`cbackend_native.c`）按需内嵌。**不需要**再单独编译仓库里的其它 `.c`，也不需要额外 include 路径。

| 情形 | 要做什么 |
|---|---|
| 永远 | 把 `code` 落盘，交给 C 编译器 |
| `needs_native_runtime == true` | 追加 `rt::link_support(编译器)?.args`（内嵌 `henosis-rt` 静态库 + 平台系统库） |
| 非 Windows | 追加 `-lm`（`floor` / `ceil` / `round` / `sqrt` 在 libm） |

命令形状（与 CLI 的 C 腿一致）：

```text
<cc> -O<opt> -o <exe> <file.c> [-lm] <link_support 的 args>
```

```rust
use henosis::api::export_c_source;

fn build_c(source: &str, exe: &str) -> Result<(), String> {
    let unit = export_c_source(source).map_err(|e| e.to_string())?;
    std::fs::write("target/app.c", &unit.code).map_err(|e| e.to_string())?;

    // 只有产物真的引用 rt_* 符号时才需要碰 henosis-rt。
    let native = if unit.needs_native_runtime {
        Some(henosis::rt::link_support("clang")?)
    } else {
        None
    };

    let mut command = std::process::Command::new("clang");
    command.args(["-O2", "-o", exe, "target/app.c"]);
    if !cfg!(windows) {
        command.arg("-lm");
    }
    if let Some(native) = &native {
        command.args(&native.args);
    }
    let output = command.output().map_err(|e| format!("无法调用 clang: {e}"))?;
    drop(native); // 必须在读完输出之后：NativeLib 的 Drop 会删掉解出来的 .a
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    Ok(())
}
```

### 7.2 LLVM：`LlvmModule`

`code` 是 LLVM IR 文本。与 C 路线不同，IR **不内嵌** C 运行时，也没把适配层拼进产物，所以宿主必须自己把几个翻译单元加进链接：

| 判据 | 要追加的东西 | 漏了会怎样 |
|---|---|---|
| 永远 | `runtime::runtime_prelude()`（`cbackend_runtime.c` 全文），落盘后作为 C 源一起编译 | `undefined reference`（`hi_print_*` 等） |
| `needs_native_adapters` | `runtime::native_runtime()`（`cbackend_native.c`），落盘后一起编译 | `undefined reference`：`hi_regex_*` / `hi_json_*` / `hi_native_*` / `hi_header_*` / `hi_result_record_box` / `hi_print_json_value` / `hi_url_*` / `hi_net_error_*` / `hi_print_net_error` |
| `needs_native_runtime` **或** `needs_native_adapters` | `rt::link_support(编译器)?.args` | 适配层自己引用 `rt_*` 符号（CLI 的判据就是这两项的「或」） |
| 非 Windows | `-lm` | libm 未链接 |

命令形状（与 CLI 的 LLVM 腿一致；`.ll` 先单独 `-c`，避免 `-x c` 之类作用到 IR 上）：

```text
<cc> -O<opt> -c <file.ll> -o <file.o>
<cc> -O<opt> -o <exe> <file.o> <runtime.c> [<native.c>] -lm <link_support 的 args>
```

```rust
use henosis::api::export_llvm_source;
use henosis::{rt, runtime};

fn build_llvm(source: &str, dir: &str, exe: &str) -> Result<(), String> {
    let module = export_llvm_source(source).map_err(|e| e.to_string())?;
    let ll = format!("{dir}/app.ll");
    let obj = format!("{dir}/app.o");
    std::fs::write(&ll, &module.code).map_err(|e| e.to_string())?;

    // IR 不内嵌 C 运行时：这两个翻译单元要自己落盘。
    let runtime_c = format!("{dir}/cbackend_runtime.c");
    std::fs::write(&runtime_c, runtime::runtime_prelude()).map_err(|e| e.to_string())?;
    let native_c = format!("{dir}/cbackend_native.c");
    if module.needs_native_adapters {
        std::fs::write(&native_c, runtime::native_runtime()).map_err(|e| e.to_string())?;
    }

    let needs_lib = module.needs_native_runtime || module.needs_native_adapters;
    let native = if needs_lib { Some(rt::link_support("clang")?) } else { None };

    let status = std::process::Command::new("clang")
        .args(["-O2", "-c", &ll, "-o", &obj])
        .status()
        .map_err(|e| format!("无法调用 clang: {e}"))?;
    if !status.success() {
        return Err("clang 编译 IR 失败".to_string());
    }

    let mut link = std::process::Command::new("clang");
    link.args(["-O2", "-o", exe, &obj, &runtime_c]);
    if module.needs_native_adapters {
        link.arg(&native_c);
    }
    link.arg("-lm");
    if let Some(native) = &native {
        link.args(&native.args);
    }
    let output = link.output().map_err(|e| format!("无法调用 clang: {e}"))?;
    drop(native);
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    Ok(())
}
```

`-lm` 在 Windows 上也是安全的：CLI 的 LLVM 腿**无条件**带上它，gnu 目标的 clang 接受。

### 7.3 原生运行时：`rt::link_support`

`link_support(compiler)` 把内嵌的 `henosis-rt` 静态库解到系统临时目录，返回 `NativeLib { args }`；`Drop` 时整个目录删除。因此：

- **必须让 `NativeLib` 活到链接命令执行完、输出读完之后**，否则 `.a` 可能在链接中途消失。
- 每次调用生成独立临时目录（PID + 进程内序号 + 时间戳），并发链接是安全的。
- `Err(String)` 里是给**最终用户**看的说明，建议原样透出。

| 失败情形 | 错误大意 | 宿主的处理 |
|---|---|---|
| 构建没有内嵌 `henosis-rt` | 提示 `rustup target add <triple>`，或改用 `henosis run` 走解释器 | 原样透出 |
| Windows 上编译器是 MSVC 目标 | 内嵌库按 gnu 目标编译，与 MSVC 不能混链；建议把 `HENOSIS_CC` 指向 gnu 工具链 | 原样透出，或自建 gnu 工具链命令 |
| 无法判定 C 编译器 ABI | 打印 `-dumpmachine` 的结果 | 原样透出 |

### 7.4 本层故意不做的事

`export_*` 不复制 CLI 的策略，这些仍在 CLI（或宿主）：

| 事项 | 现在在哪里 |
|---|---|
| `HENOSIS_CC` / 默认编译器选择 | `main.rs` |
| 目标 ABI 探测 | `rt::link_support` 内部（只服务于内嵌库能否混链） |
| `--link` 附加目标、`--lib` 静态库归档、`HENOSIS_AR` | `main.rs` |
| WASM 目标（`_start` 包装、加载器、`index.html`） | `main.rs` + [l4-wasm-plan.md](l4-wasm-plan.md) |
| 链接期 C ABI（`extern fn` / `export fn`） | C 与 LLVM 两个原生后端均实现，见 [0043](decisions/0043-ffi-abi.md) |

## 8. 版本策略：`API_VERSION`

`API_VERSION` 是**本模块对外契约的版本号**，与 crate 版本同步（当前两者都是 `0.1.0`）。0.x 阶段按 SemVer 的 0.x 规则：

| 变更 | 版本动作 |
|---|---|
| 同 MINOR 内新增 | 补丁或同 MINOR 发布，**保证**源码兼容：只增不改不删 |
| 删除 / 改名 / 改语义 | 必须伴随一次 MINOR 提升，**可能**不兼容 |
| 1.0 之后 | 破坏性变更只能伴随 MAJOR |

两条具体约束：

- **`code` 短名是契约**：`E-SYNTAX` / `E-RUNTIME` / `E-LOWER` / `E-CODEGEN` / `E-UNSUPPORTED-OPTION` 与 `check::CheckCode` 的短名都算。改名等同破坏性变更。
- 会增长的枚举标了 `#[non_exhaustive]`：`Severity`、`Phase`、`ApiError`、`OutputPolicy`。宿主 `match` 必须带兜底臂。

已知权衡：数据型结构（`Diagnostic` / `RunOptions` / `RunOutput` / `SourceSummary` / `FallbackStats` / `CTranslationUnit` / `LlvmModule` / `ModuleUnit`）本轮**未**标 `#[non_exhaustive]`，允许宿主用字面量构造（便于写测试）；将来加字段会破坏字面量构造，届时以 MINOR 处理。因此用 `Default` + `with_*` 构造 `RunOptions`，不要写字段字面量。

一致性提醒：`API_VERSION` 是**手写常量**，目前没有测试强制它与 `crates/henosis/Cargo.toml` 的 `version` 相等。升级 crate 版本时记得同步它。

## 9. 当前未做项（宿主必须自己兜）

| 项 | 现状 | 影响 | 替代方案 |
|---|---|---|---|
| 沙箱 | **不提供**。`Fs` / `Net` / `Process` 直接作用于宿主环境，本模块不做任何隔离承诺 | 跑不可信源码等于把宿主环境交出去：`Process.run` 可起任意程序、`Process.set` 改真实环境变量、`Fs` 可读写宿主文件 | 进程外 OS 级沙箱（容器 / job object / seccomp / seatbelt / 低权限用户） |
| `stderr` | `RunOutput::stderr` **恒为空** | `Log.*` / `Log.write` 是**直写宿主 stderr** 的，捕获不到；`MirrorToHost` 也不会镜像它（字段本来就是空的） | 宿主自建 stderr 捕获通道，或接受日志直接落到宿主 stderr |
| 退出码 | `RunOutput::exit_code` **恒为 0** | `Process.exit(code)` 只在解释器内部造一个 `__exit` 标记记录，退出码没有被带出来 | 不要把 `exit_code` 当可信信号；需要退出语义就在程序里 `print` 或返回 `Result` 由宿主约定 |
| C ABI 动态加载 | 本轮**不导出任何 C 符号**，crate 没有 `cdylib` | 无法 `dlopen` / FFI 直连 | 跨进程调用 CLI，或用 Rust 静态链接 |

### 9.1 沙箱与「不终止宿主」

- 本模块**没有取消 / 中断入口**：跑起来的程序只能等它结束（自行中止的只有步数预算与分区超时），或由宿主把执行放进独立线程/进程后自己放弃它。
- `Process.exit` 不会终止宿主进程，只是跑到解释器的标记。

### 9.2 `stderr` 与日志

`Log` 的输出目的地是标准错误，这是语言层的设计（`print` 是程序输出，`Log` 是诊断流），不是本模块的临时缺口。要做结构化日志采集，只能在进程边界上做。

### 9.3 退出码

要区分「正常结束 / 程序请求退出 N」，只能靠程序自己约定输出，或等将来把退出码带回宿主。

### 9.4 C ABI 与动态加载（下一轮）

为了让下一轮加 `#[repr(C)]` 边界时不必推翻现有形状，本模块的公开数据已经约束成纯数据：无泛型、无内部 AST 类型、无 trait object；`Diagnostic` 的字段全是 Copy 标量（`&'static str` 例外，可映射成静态 `const char *`）。

计划中的 C 形状（字段顺序与宽度都只是**计划**，本轮不实现，名字未定型）：

```text
struct hi_diagnostic {
    uint32_t severity;      /* 0 = error, 1 = warning */
    uint32_t phase;         /* 与 Phase 的判别值一致 */
    const char *code;       /* 静态 UTF-8、NUL 结尾，库不释放 */
    const char *message;    /* 库分配，配合 message_len */
    uint64_t message_len;
    uint32_t line;          /* 0 表示无位置 */
    uint32_t column;
    uint64_t start;         /* UTF-8 字节偏移 */
    uint64_t end;
};
struct hi_diagnostics { const hi_diagnostic *items; uint64_t len; };
struct hi_run_output { const char *stdout_ptr; uint64_t stdout_len;
                       const char *stderr_ptr; uint64_t stderr_len;
                       int32_t exit_code; int32_t reserved; };
```

配套约定：`hi_*_free` 只接受本库返回的指针、不得二次释放；`ApiError` 的判别值映射为返回码，panic 一律在边界 `catch_unwind` 后返回 `HI_PANIC`，不允许 unwind 穿过 FFI；`start` / `end` 现在是 `usize`（64 位宿主正好映射 `uint64_t`，32 位宿主需降为 `uint32_t`）。

**不要与 [0043](decisions/0043-ffi-abi.md) 混淆**：0043 是「Henosis 源码 ↔ 外部 C 符号」的**链接期** ABI（`extern fn` / `export fn` / `--link` / `--lib`）；本节是「宿主 ↔ libhenosis」的**嵌入** ABI。两件事，互不复用。

## 10. 自测与相邻文档

本模块当前的自动化覆盖**只有 doctest**（没有 `tests/api*.rs` 集成套件）；验证时至少跑：

```powershell
cargo test -j 4 --doc -p henosis
```

要加重任务验证，按仓库约定限流：`cargo test -j 4 -- --test-threads=4`（见 `AGENTS.md`）。本模块的行为与 CLI 共用同一批判据，因此 `tests/runnable.rs`（解释器）与三路对拍套件也是有效的回归面。

| 想知道 | 看 |
|---|---|
| 三条执行路径、CLI 全貌 | [architecture.md](architecture.md) |
| AST → MIR → C / LLVM 的分工 | [0033](decisions/0033-ir.md) |
| C 后端与 LLVM 后端 | [0016](decisions/0016-c-backend.md) · [0019](decisions/0019-llvm-backend.md) |
| 语言侧 C ABI（`extern` / `export`） | [0043](decisions/0043-ffi-abi.md) |
| 模块解析规则 | [0021](decisions/0021-module-system.md) |
| 语法变更的现状与下一步 | [roadmap.md](roadmap.md) |
| 标准库门面（`Process` / `Fs` / `Log`） | [stdlib/](stdlib/README.md) |

