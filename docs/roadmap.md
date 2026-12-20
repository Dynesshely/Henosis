# 路线图与现状

> 本文是**单一事实源**：现在做到哪、还剩什么、下一步先做什么。
> 每完成一个里程碑就更新这里，而不是散落在各轮对话里。

## 2026-12-19 决定记录

| Issue | 主题 | 决定 |
|---|---|---|
| #13 | 贡献许可路径 | **搁置**：维持 AGPL-3.0-only + DCO；外部贡献不自动并入商业许可，等商业化或重要外部贡献临近再议 |
| #14 | 0.2 类型系统范围 | **Option A 增量**：保留当前 checker，补高价值漏报、加测试；完整统一是长期目标，排在包生态 / 稳定 API 之前 |
| #15 | 内存与生命周期 | **Option A**：值语义 + 引用计数 + 可选 arena；无 tracing GC、无借用检查；见 [0040](decisions/0040-memory-lifetime.md)，目前不宣称 leak-free |
| #16 | 原生后端范围 | **Option A parity-first**：下一里程碑按下面 parity 门先关可修缺口，维护成本压过语言工作时再评估 Option B |
| #17 | 包管理 | **Option A 本地 path 包**（含 `henosis new`）**已实现（#25，见 0032 §9.1）**；无 registry / 网络依赖；完整 P2 更晚 |
| #18 | 官方平台支持 | **Option A**：Windows、Ubuntu、macOS 三平台同为正式支持，均有必需 CI |
| #19 | 合并治理 | **搁置**：维持现状（admin bypass、1 个 approving review、DCO、CI）；第二位常规维护者出现再议 |
| #20 | 旧历史与签名 | **Option A 接受**：701 个旧 GPG 签名失效不再处理、不重签；新提交继续签名 |

这些决定只确定方向；具体实施项的验收与状态见对应 ADR / 本文，未完成前不要把“已决定”写成“已实现”。

## 现在能做什么

```powershell
# 解释执行
.\target\debug\henosis.exe run examples\runnable\10-classes.henosis

# 编译为原生可执行（C 后端）
.\target\debug\henosis.exe build examples\runnable\10-classes.henosis --out target\app.exe

# 编译为原生可执行（LLVM 后端）
# 注意 `--emit-llvm` 是**开关**：不给值就用默认命名；要指定 .ll 路径必须写 `--emit-llvm=<路径>`（等号）。
# 老写法 `--emit-llvm target\app.ll --out ...` 已失效（`--emit-llvm` 不再无条件吞下一个参数）。
.\target\debug\henosis.exe build examples\runnable\10-classes.henosis --emit-llvm --out target\app.exe
.\target\debug\henosis.exe build examples\runnable\10-classes.henosis --emit-llvm=target\app.ll --out target\app.exe

# 跑测试块（test / property / snapshot）
.\target\debug\henosis.exe test examples\runnable

# 编辑器诊断
.\target\debug\henosis.exe lint examples\runnable
```

## 里程碑

| # | 里程碑 | 状态 | 事实源 |
|---|---|---|---|
| M1 | 语法基线 | ✅ | [0004](decisions/0004-syntax-baseline.md) |
| M2 | 词法 / 语法 / 格式化 / CST | ✅ | [0005](decisions/0005-frontend-plan.md) · [0007](decisions/0007-lossless-cst.md) |
| M3 | 语义层（符号 / 名字 / 检查 / 重载决议） | ✅ 子集 | [0006](decisions/0006-interpreter-plan.md) |
| M4 | 解释器 | ✅ 66 / 66 用例（`examples/runnable`） | [0006](decisions/0006-interpreter-plan.md) |
| M5 | 标准库 15 模块 | 🟡 `docs/stdlib` 共 16 篇文档，其中 `net` / `process` / `test` 仍标 🟡、`fs` 有部分成员未实现 | [0009](decisions/0009-stdlib-implementation.md) · [stdlib/](stdlib/README.md) |
| M6 | 惰性迭代器 | ✅ | [0017](decisions/0017-lazy-iter.md) |
| M7 | 模块系统（命名空间绑定文件结构） | ✅ | [0020](decisions/0020-cross-file-compilation.md) · [0021](decisions/0021-module-system.md) |
| M8 | property / snapshot 测试 | ✅ | [0018](decisions/0018-property-and-snapshot.md) |
| M9 | C 后端 | ✅ 由 MIR 生成，运行输出与解释器逐字节一致（`tests/ir_path_parity.rs`） | [0016](decisions/0016-c-backend.md) · [0033](decisions/0033-ir.md) |
| M10 | LLVM 后端 | ✅ 由 MIR 生成，运行输出与 C 后端逐字节一致（`tests/ir_to_llvm_coverage.rs`） | [0019](decisions/0019-llvm-backend.md) · [0033](decisions/0033-ir.md) |
| M11 | LSP | ✅ 15 类能力（诊断 / 高亮 / 补全 / 悬停 / 推断类型灰字 / 跳转 / 类型定义 / 文档内高亮 / 格式化 / 折叠 / 修复 / 签名 / 引用 / 重命名） | [ecosystem/lsp.md](ecosystem/lsp.md) |
| M12 | 元编程（`comptime` / `macro`） | 🟡 `quote` / `comptime` / 语法宏（`$...$`）三路可用；语法树 API 未做 | [0026](decisions/0026-metaprogramming-stage-one.md) · [0027](decisions/0027-macro-expansion.md) |
| M13 | 抽 IR（HIR + MIR） | ✅ P1–P4 全部完成：`AST → MIR` 全量下降，`MIR → C` / `MIR → LLVM` 生成，旧直译后端已退役（`fbb2e99`） | [0033](decisions/0033-ir.md) |

## 规模

| 项 | 数量 |
|---|---|
| `.henosis` 示例 | **101**（17 basic / 5 scenarios / 2 demos / **66 runnable** / 8 bench / 1 network / 2 modules） |
| 可运行用例 | **66**，每个都有对应的 `.out` 期望输出 |
| 测试 | **1261**（`src/` 内嵌 962 + `tests/` 集成 299；`#[ignore]` 为 0） |
| Rust 源码 | **75,145 行**，`crates/henosis/src` 下 37 个 `.rs` |
| ADR | **40 份** |
| 标准库模块 | **15 个**（core 11 + std 4），文档共 16 篇 |

## 三个后端的分工

```
             ┌── 解释器（语义权威）  66 / 66
源码 ────────┼── C 后端             见 tests/ir_path_parity.rs ┐
             └── LLVM 后端          见 tests/ir_to_llvm_coverage.rs ┴ 输出与解释器逐字节一致
```

**逐字节一致由测试强制**，不是文档承诺：

- `tests/ir_path_parity.rs`：`ir_path_matches_the_interpreter_on_covered_programs`（C 产物运行输出 == 解释器）
- `tests/ir_to_llvm_coverage.rs`：`covered_programs_generate_llvm_clang_accepts` + `ir_to_llvm_runs_match_c_backend`
- `tests/runnable.rs`：66 个可运行用例的期望输出
- `tests/native_parity.rs`：本轮新补的表达力回归（连字符标识符、顶层变量被函数引用、
  表达式 `if`、`break` / `continue`、`return` 语句、LLVM 下标读写与同名局部变量），
  同样三路逐字节比

`examples/scenarios/algorithms/02-primes.henosis`（容量 10,000,010 的两个整数列表）现在
**三路都跑通且输出逐字节一致**；它不在 `examples/runnable` 的计数里，属于场景示例。

`examples/runnable` 现在有 **66** 个用例、66 个 `.out`；`ir_path_parity` 的覆盖面（含内联与跨语料程序）
比逐个列出用例名更准，**以上面的测试为唯一事实源**，本文不再手抄清单一遍——手抄过一次，立刻与语料漂移。

## 下一里程碑：parity-first 门（#16）

**2026-12-19 决定（#16 Option A）：下一里程碑 parity-first。** 三路仍是一等公民。

**当前基线（2026-12-20 重跑，112 个探针，冻结 exe 快照 `e76b0b04…41ec5c` 的 `results.json`）：**

| 四类 | 计数 |
|---|---:|
| SAME | 108 |
| BUILD_FAIL | 3 |
| VALUE_DIFF | 0 |
| ASYMMETRY | 1 |
| **合计** | **112** |

其中 `interpreter_failed = 3`：解释器自身 exit=1、同时两个后端也构建失败，不是有效的三路基准。

- 非 SAME 共 **4** 项 = **0 个可修** + **0 个 accepted-gap 候选** + **4 个撤下 / 改写（无效探针）**。
  - **已关闭 7**：`hdr/p4`、`hdr/p5`（`7ed4ccf`：原生的 `with` / `set` 把 Header 名折成 ASCII 小写，与解释器和 `net.md` 一致）、`matrix/m03-list-of-lists`（`b772ad2`：`List<List<T>>` 的嵌套列表表示）、`matrix2/n01-opt-container`（`0da8768`：可空标量列表 `List<T>?`）、`matrix2/n08-record-opt-map`（`4713166`：可空 Map `Map<K,V>?`）、`matrix2/n10-nested-map-value`（`22ff8ec`：嵌套 Map 值 `Map<Text, Map<…>>` 的值槽）、`hdr/q1`（`32f2d3e`：#27 选 Option B 后实现的 `Request` / `Response` / `Tls` 构造，BUILD_FAIL → SAME）。
  - **剩余非 SAME 4 项，全是无效 / 待改写探针（不是有效 parity 缺口）**：`hdr/h1-with`（BUILD_FAIL；文档只承诺实例方法 `h.with(...)`，没有静态 `Header.with(...)`）、`hdr/q4`（**ASYMMETRY**：解释器仍在 `4: 未实现的成员 .value` 处 exit=1，两后端已 build / run exit=0——它们接受了未文档化的 `Result.value`，属内部实现差异；探针本身无效，改写为 `switch Ok(u)` 后重测）、`hdr/q5`（BUILD_FAIL；`Tls.verify: 1`、`roots: [1, 2]`、`Request.method: "post"`、`NetError.kind: "dns"` 等不符合 0030 D5.1 / D6 的类型契约，不能算 accepted）、`matrix3/p08-map-iter`（BUILD_FAIL；`map.md` 明确 Map 不可直接迭代，要经 `entries()`；解释器自身也失败）。这 4 项是「解释器本来就失败 / 文档本来不承诺」，**不是漏修，不是有效缺口**；`hdr/q4` 的 `ASYMMETRY` 同样不计入有效缺口。
- **旧「9」不可再用**：issue #16 的 9 个 id 来自更早的 runner；`scripts/three-way.ps1:94` / `scripts/sweep.ps1:82` 用 PowerShell `-eq` 比较输出，而 `-eq` 默认大小写不敏感，把 `hdr/p4` / `hdr/p5`（小写 `x`/`y` vs 大写 `X`/`Y`）误判成 SAME；按大小写不敏感重算旧结果恰好得 `103 SAME + 9 BUILD_FAIL`。它既漏了这 2 个 `VALUE_DIFF`，又混进了上面 4 个无效 / 类型不合法探针。口径修正后的基线是 `101 / 9 / 2`，p4、p5、m03、n01、n08、n10、q1 关闭后为 `108 / 3 / 0 / 1`。
- **门：条件已满足，已解除（lifted，2026-12-20）。** #16 的门条件是「所有有效缺口关闭，或写下逐项 accepted-gap」——现在 6 个可修缺口 + `hdr/q1` 全部关闭（`32f2d3e`），**有效 parity 缺口为 0**，已接受清单仍为空（没有需要接受的项），因此门解除，不再以 parity 为由限制新增语言特性。剩余 4 个非 SAME 都是无效 / 待改写探针（见上），不算缺口，也不阻塞门；清理 / 改写它们是独立的家务事项。
- **已接受清单：当前为空。** #27 已选 Option B，`hdr/q1` 已作为真实缺口由 `32f2d3e` 修好并转为 SAME，目前没有 accepted-gap 候选。`剩余缺口` 表是现状记录，不是豁免。
- **解除条件**：矩阵零缺口（有效缺口口径），或在本文写下逐项 accepted-gap（含理由与复审条件）。**本条件已满足**（有效缺口清零）。若之后后端维护开始阻塞语言工作，再评估 #16 Option B。
- 关联：#27 已选 Option B（`Request` / `Response` / `Tls` 构造是 P2 三路承诺，已由 `32f2d3e` 实现；`fetch` / `resolve` / `stream` 仍是 C 级）；#21 的 `|>` 实现是新的语言特性，原先排在 parity 门之后——**门已解除**；#22 的 `view` 契约等有明确消费方再启动。
- 证据与复核：112 项逐条结果、独立重算 112 行、11 项 triage、旧 runner 大小写实测，以及「冻结 exe 只锁住解释器与 C 路、LLVM 路仍链接工作树里的 `cbackend_native.c`」这一可复现性限制，记录在工作区 `.meta` 下的 `parity-baseline/` 与 `parity-review/` 报告（不入库）。上表是 p4 / p5 / m03 / n01 / n08 / n10 / q1 关闭后的重跑结果；关闭前的 `101 / 9 / 2` 与 11 项 triage 留在同一份报告的历史记录里。

## 抽 IR 的进度（[0033](decisions/0033-ir.md)）

抽 IR 分两层：**HIR**（AST 之上的视图，不复制树）+ **MIR**（三地址式，供后端共用）。
目标不是「换个架构」，而是**让两个原生后端不再各自解释一遍 AST**——
今天它们分头从 AST 推类型、推提升、推临时量，一致性靠测试兜着。

| 阶段 | 内容 | 状态 |
|---|---|---|
| P1 | `AST → MIR`（`src/lower.rs`） | ✅ `examples/runnable` 全部可下降（`tests/lower_coverage.rs` 用 `KNOWN_GAPS` 为空表 + 全量扫描守护，不手抄总数） |
| P2 | `MIR → C`（`src/ir_to_c.rs`） | ✅ 已接管默认路径，旧直译随后退役；今天的判据是「产物运行输出 == 解释器」，`tests/ir_path_parity.rs` 守护 |
| P3 | `MIR → LLVM`（`src/ir_to_llvm.rs`） | ✅ 产物与 C 后端运行输出逐字节一致的范围由 `tests/ir_to_llvm_coverage.rs` 的用例清单界定（闭包曾是最长的一段缺口，现由 `38-closure-capture` / `40-closure-alias` 覆盖）；**本文不手抄分子分母，以该测试的运行为准** |
| P4 | 旧直译路径退役 | ✅ `fbb2e99` 删除 `cbackend.rs` + `llvm.rs`（20229 行，源码 74105 → 53876，-27.3%）。这两个行数是**删除当时**的快照；之后源码继续增长，现状为上表「规模」里的 75,145 行 / 37 个文件 |

P2 的判据原本是「两条路径的 `.c` 规范化后逐字节相同」（工具 `scripts/c-diff.ps1`）。
**旧路径删除后这个判据已不存在**：第 3 步（`6668706`）把参照物换成了**解释器**——
比对的是「CLI 构建产物的运行输出 == 解释器输出」，`normalize()` 的三条规则全删了，
原因见 [l1-retirement-plan.md](l1-retirement-plan.md) §六之二。

P2 期间在下降阶段补上的真实缺口（都不是「生成器写法问题」）：

- **class 头部构造字段**在 AST 里没有子节点，TypeLayout.fields 恒为空；
- **class 方法体**从未被下降（`TypeLayout` 只有字段没有方法表）；
- **`extend` 落在 DeclOnly 里被整个跳过**，extend 方法根本不在 MIR 中；
- **`[ ... n ]` 被误当成「`filled with` 的初值」**，整条语义错位；
- **`[ , , ]` 空槽列表**的判据写成 `children.is_empty()`，而实际 children 是 `Hole` 节点
  ——那段分支从未被走到（与上一条同一形态的错，第二次）；
- **`**` 幂运算**没进 `BinOp`；**无花括号循环体**被判成「缺少循环体」；
- **`then` 右侧的赋值**被表达式层的规则拒绝；
- **`ctype` 不认 `List` / `Map` / `Named`**，函数返回 `List<int>` 退化成 `hi_int`；
- **重载名编码**要在下降阶段做（三边共用 `overload::mangled_name`），
  否则每个后端各拼一遍后缀、迟早漂移。

**P2 的副产物是一份「旧路径隐式约定」清单**——缩进宽度、循环体双括号、函数后空行、
打印器首个字段前的空格、`hi_result` 的 Err 三字段、闭包兜底 return 的判据……
这些从未被写下过，只存在于已删除的旧 C 后端代码里。

## P3 的前置：三处类型推断收成一处

动手写 `MIR → LLVM` 之前先做了一次审计，发现的问题比「缺一个后端」更根本：

| 后端 | 类型推断实现 | 行数 | 输出形态 |
|---|---|---|---|
| ~~C~~ | ~~`cbackend::expr_ctype`~~ | 648 | 已随 `fbb2e99` 删除 |
| ~~LLVM~~ | ~~`llvm::expr_type_of`~~ | 464 | 已随 `fbb2e99` 删除 |
| （`ir_to_c`） | 自己又一套 | — | `hi_int` |

> 前两行是**审计当时的快照**：两个函数、两份实现都已不存在。今天类型推断的入口是 MIR 的
> `Mir::slot_types` + `src/stdlib_types.rs` 的共享表（`ir_to_llvm` 侧收敛成 `Generator::llvm_type`），
> 现行事实源见 [0033](decisions/0033-ir.md)。**不要再按这两条路径去改代码。**

抽 IR 的目的之一是消掉这份重复。**直接写第三个 `ir_to_llvm`，只会让重复从两份变三份。**

已做的三刀：

1. **槽类型搬进 MIR**（`Mir::slot_types`）：下降阶段填「确定能确定」的部分
   （字面量 / 列表 / Map / 构造调用），生成器优先查表、查不到才退回自己的推断。
   当时的比例是 54 / 98 个槽由 MIR 提供（55%；**这是快照，现值不手抄**）。刻意没填满——`Ty` 槽位里四成是 `Unknown`，
   多填反而危险：填错会生成错误的后端类型，而这里没有校验环节。
2. **内建返回类型收成共享事实源**（`src/stdlib_types.rs`）：权威来源是
   `docs/stdlib` 的签名（`Integer.parse(s: String) -> Result<Integer, ParseError>`），
   原先两个后端各自手写一份从这些签名推出来的表。132 个成员签名全部可解析。
3. **LLVM 侧接入共享表**：43 项里 38 项不再查手写表，手写表删掉 24 行死代码。

两条判据都是「宁可少填」：

- `Result` 落 `Ty::Unknown`（`Ty` 表达不了 `hi_result` / `hi_dt_result` / `hi_regex_result`
  的区别，载荷类型要靠它区分 `switch Ok(t)`）；
- 翻译层说不清就返回 `None`：**不许猜**。第一版在未知类型上兜底返回 `"i64"`，
  `21-iter` 立刻挂掉——`i64` 是个看起来确定的值，调用方无法区分「已知是整数」与「不知道」。

### 期间发现的真实缺陷

**`Fs.` 的 14 个成员静默丢失。** `std/fs` 的门面在 `STD_NAMES` 里是 `[File, Fs]`，
生成器把模块级函数（`fs.read`）归给 `facades[0]` 也就是 `File`；而 `File` 是文档声明的
文件句柄类型，不是模块门面。于是整个 `fs.md` 的 14 个函数全挂在 `File` 名下，
**而 `required_facades_have_members` 断言 `File` 有成员——它过了。**
断言是对的，成员是错的：生成表与被验证的解析逻辑来自同一处，所以它们一致地错。

**「静默丢弃」现在会报错。** 生成表的解析器对看不懂的行原先一律 `continue`——
文档写错了没有反馈，只有「补全缺一项」这种谁都发现不了的症状（`Fs.` 的 14 个成员
就这样丢了很久）。现在 `no_member_row_is_silently_dropped` 扫所有文档的所有函数表行，
任何「有签名却归不到 owner」的都报出来；`resolve_receiver` 也不再无条件兜底。
配一条 `habitual_receivers_are_all_actually_used` 防止白名单烂成死条目——
**它第一次跑就抓出 19 个我凭想象列的、从没被用过的接收者**。

**`BACKEND_ONLY` 清单**：后端支持、但 `docs/stdlib` 没记录的那些项（当时是 16 项：文档缺口 + 命名不同），
配一条测试——某项一旦补进文档就变红要求删掉。清单只会变短，不会变成永久豁免。

> **该清单现已清空**（`src/stdlib_types.rs` 的 `BACKEND_ONLY` 是空表 `&[]`），
> 那是它设计上允许的终点；**16 这个数字别再当现状引用**。

**边界写进了 [0034](decisions/0034-result-representation.md)**：语言层的 `Result<T, E>`
在 C 侧对应 **7 种**聚合，载荷字段名都不同（`hi_json_str_result` 的字段叫 `text`），
抽象类型不足以区分。结论是「共享输入，不共享表示」——文档签名共享，
各家聚合自己映射并在测试里钉住。同一份记录还定了 `DateTime` / `Duration` 的命名分歧走
「文档补一行便捷形态」，而不是改语言。

### P3 起步时覆盖的 8 个用例（历史快照）

`01-hello` / `02-fib` / `03-sum` / `04-countdown` / `13-tests` / `22-property` /
`28-macros` / `30-overloads`——产物与 C 后端**运行输出逐字节一致**（不只是能编译）。

> 这是 P3 **刚起步**的 8 个，不是现状。当前覆盖面以 `tests/ir_to_llvm_coverage.rs`
> 的用例清单为准——**要数字去看测试跑出来的结果，不要从本节抄。**

已支持的构造：入口（含纯模块的空 `main`）、四种字面量、`print` 多类型、
`Decl` / `Assign` / 复合赋值、用户函数定义与调用、`if` / `else`、`while`、
`for`（区间）、二元运算与比较、类型提升、`Value::Sequence`、模块级槽、
`Callee::Method`、列表字面量与下标读写、`.length`、`TypeLayout`（记录 / 类）、
`Place::Field`、`Callee::Construct`、`TypeLayout::methods`（类方法 / extend / 接口默认）、
`Stmt::Switch` + `Value::VariantValue`、`Value::Interpolate`、`for x in xs`（整数列表）、
`Value::Map`（`%hi_map` + `%hi_val` 值槽）、`%hi_opt_int`（可空）、`%hi_cell*`、
16 个内建成员（Log / Cell / Math / Integer / Process / Fs）。

**（历史快照）当时剩 9 个用例卡在哪**（都不是分派缺口，是表示缺口。
其中闭包与 `comptime` 两条今天已通，回归用例是 `38-closure-capture` 与 `39-comptime-statement`）：

- `Result<…>` 一族聚合（8 项内建）：唯一消费者是**带载荷的 `switch`**
  （`Pattern::Variant` 绑定），那一刀没落地前建了也是死代码；
- `Time.parse` / `Time.duration`：需要 `%hi_dt_result` / `%hi_duration` + 时间库，同上；
- `Callee::Closure`（09-lambdas、21-iter）：闭包表 + 捕获快照；
- `Value::Comptime`（27-metaprogramming）：静态缓存槽 + 首次求值标志。

**类型映射收口成 `Generator::llvm_type` 一个入口**（基元 → `ir_type_of`，具名 → 布局表），
槽 / 签名 / 字段 / 方法 self 全走它。这是为了让「读写同一宽度」成为结构上的保证，
而不是靠人记得——旧 LLVM 后端正是在这里分了两条路，才有布尔槽那个缺陷。

### 旧 LLVM 后端的两条真实缺陷（P3 期间发现，实现已随 `fbb2e99` 删除）

这两条与 `ir_to_llvm` 无关，是旧直译后端自己的问题，记下来因为它们是
「22 条 `native_parity` 全绿却不代表正确」的直接证据（`llvm.rs` 已在 `fbb2e99` 整体删除，
下面是历史记录，文中路径都已不存在）：

| 缺陷 | 表现 |
|---|---|
| 布尔槽「写 4 字节、读 8 字节」 | `let a = 1 < 2; print(a)` 在 `-O0` 下输出 `4294967297`；`-O2` 靠常量折叠**碰巧对**，把问题掩盖了 |
| `**` 在函数体中间插 `declare` | clang 报 `expected instruction opcode`，任何用 `**` 的程序在 LLVM 后端都编不出来 |

第一条的根因值得记：`emit_decl` 按表达式类型建槽（比较结果 = `i32`），而
`emit_expr` 的 `Name` 分支没有 boolean 变量集合、落到兜底 `i64`。
opaque pointer 下 clang 不校验 pointee，所以**能编译**。

**两条判据分开**（这是 P3 与 P2 最大的不同）：

| 判据 | 工具 |
|---|---|
| 生成的 IR 被 clang 接受 | `covered_programs_generate_llvm_clang_accepts` |
| **运行输出与 C 后端一致** | `ir_to_llvm_runs_match_c_backend` |

第二条不可省。`ir_to_llvm` 的第一版把块尾表达式漏成「求值后丢弃」，`fib` 输出 `0`
而不是 `55`——**IR 完全合法，clang 一声不响**。同类问题还有「漏调 `hi_init()` 导致
换行多一个 `\r`」：IR 合法、算得对，只有逐字节比对才看得见。

## 剩余缺口

`examples/runnable` 的 **66** 个用例（66 个 `.out`）都有三路覆盖的用例；实际通过数不要从本文抄——
以 `tests/ir_path_parity.rs` 与 `tests/ir_to_llvm_coverage.rs` 的运行为准（本批未编译，未实测）。
元编程这块（`quote` / `comptime` / 语法宏）已经可用，细节见 [0026](decisions/0026-metaprogramming-stage-one.md)。

仍存在的**非用例级**缺口：

> 2026-11-24 起，标准库缺口曾由 `crates/henosis/tests/stdlib_contract.rs` 的 17 条 `#[ignore]` 契约钉住
> （当时已完成 9 条，剩 8 条：Log 4、Net 2、IANA 时区 2）。
> **这份清单现已清零：全仓 `#[ignore]` 为 0**（`src/` 962 内嵌 + `tests/` 299 集成）。
> 那些缺口最终是补完了还是换了表达方式，以 `stdlib_contract.rs` 的现行内容为准，不要再按「17 条 / 剩 8 条」理解。

| 类别 | 缺什么 |
|---|---|
| **内存生命周期** | 模型已在 #15 / [0040](decisions/0040-memory-lifetime.md) 定为值语义 + 引用计数 + 可选 arena；解释器的 `Arc` 句柄与原生手写 C 的释放契约尚未统一，0035 的闭包捕获环境仍是每份 malloc 不释放；**还没有原生泄漏验收，不得宣称 leak-free** |
| **管道：`\|>`** | ✅ 已实现（2026-12-20，owner 确认 D1–D6，[0041](decisions/0041-pipeline.md) accepted）：共享前端 `pipe.rs` 糖化成普通 `Call`；data-first，实例成员走接收者；`x \|> f()` 与 `x \|> f` 等价；RHS 非调用目标报 `E-PIPE-TARGET`；lint 新增仅 Warning 的 `pipe/empty-parens`；`E-RESERVED` 仅剩 `view`；示例 `66-pipeline.henosis` 三路覆盖 |
| **保留语法：`view`** | 2026-12-19 决定（issue #9）：保留为 reserved syntax，**尚未实现**；没有执行/渲染语义。解析器仍接受 `view` 声明；`check` / `run` / `build` 现在报 `E-RESERVED`，**不再静默跳过**。渲染契约留待未来 ADR |
| 顶层 `return` | 函数外的 `return` 三路未对齐：解释器把返回值当输出、C 明确报错、LLVM 落成 `ret i32 0` |
| `return` 的边缘形状 | 非 void 函数的裸 `return`：解释器给 Unit、原生后端补零值；`comptime` / 宏体块中间的 `return` 原生后端明确报错 |
| 块尾无值 | `comptime { let x = 1 }` 这类块尾不产生值，后端明确报错 |
| 类字段名 / union 别名 | 未参与标识符编码（记录字段已覆盖） |
| `Unit` 作为值 | `(print("x") then 5)` 这类左侧为 Unit 的表达式在原生后端不可用 |
| **容器的可空表示** | `List<Integer>?` / `Map<Text, Integer>?`：解释器给 `null`，两个后端**明确拒绝**（「还没有 hi_ilist 的可空表示」）。今天只有标量四种（`Integer?` / `Text?` / `Number?` / `Boolean?`）有可空聚合 |
| ~~容器的 Result 载荷~~ | ✅ **`List<Integer>` / `List<Number>` / `List<Boolean>` / `List<记录>` 全部落地**（2026-12-07 / 12-18）：`hi_ilist_result` / `hi_vlist_result` / `hi_rlist_result`，打印与相等都按载荷形态走（记录列表用元素回调）。`Result<List<Map<…>>, _>` 仍未覆盖，落 `hi_result` 并在构造处**明确报错** |
| **嵌套 Map 的值类型** | `Map<Text, Map<Text, Integer>>`：`hi_val` 装不下 `hi_map`（24 字节聚合），两后端明确拒绝 |

> 2026-12-07：上面三条是同一批「矩阵探针」扫出来的（`target/probe-matrix2` 的 n01 / n07 / n08 / n10）。
> 共同点是**解释器接受、两个后端明确拒绝**——按「后端真理标准」，它们是真实缺口，
> 但都需要**新的运行时表示**（新的可空聚合 / 新的结果载荷通路 / 新的容器值槽），
> 属于**结构性决策**，不是补一条分支能解决的。**先记在这里，等 ADR。**

| ~~聚合类型的 `==`~~ | ✅ **记录 / 标量列表 / 记录列表 / Map 全部落地**（2026-12-07）：`record P { … }`、`[1,2] == [1,2]`、`[Inner(v:1)] == [Inner(v:1)]`、`{"a":1} == {"a":1}` 两后端都与解释器一致。**值类型是记录的 Map 仍明确拒绝**——值槽里是装箱指针，直接比指针会静默给错值，要按 V 生成值比较器 |

> 2026-12-07：`==` 那条是第三批矩阵（`target/probe-matrix3` 的 p09 / p10）扫出来的。
> 它比上面三条**容易**：不需要新的运行时表示，只需要生成「逐字段 / 逐元素」的比较，
> 判据在解释器那边已经写得很清楚（`value.rs:183`）。但它是**基础操作**，
> 一旦做就要覆盖记录 / 列表 / Map / 可选四族，否则会造出「列表能比、记录不能比」的新分歧。
>
> 参考：这份矩阵方法（按「字段类型 × 容器 × 嵌套 × 可选」枚举组合、三路对拍）
> 一次就找出 6 条缺口。**继续扩大矩阵是有效的找缺口手段**，
> 但它找出的大多需要 ADR，小的那类已经基本扫干净了。
## 下一步候选

> parity 门（#16）已解除（见上文「下一里程碑：parity-first 门」）；下表是接下来的候选。
> 分层目标与进入条件见 [长期发展目标方案](long-term-plan.md)。
> 下面这张表是**近期**候选，方案里是**分层判据**。

| 选项 | 内容 | 前置 |
|---|---|---|
| A | lambda / Map 的运行时表示 | 先出 ADR |
| B | 元编程（`comptime` / `macro`） | 语法块从未实现 |
| ~~C~~ | 本地 path 包 + `henosis new`（#17 Option A） | ✅ 已实现（#25，见 [0032](decisions/0032-package-and-build.md) §9）；远程 registry 仍属后续 P2 |
| ~~D~~ | 优化验证（`-O0` vs `-O2`） | ✅ 已测，见 [0025](decisions/0025-optimization-evidence.md) |

## 工程约束

| 项 | 约定 |
|---|---|
| 后端真理标准 | 编译产物输出与解释器**逐字节一致** |
| 示例即规范 | 语法改动必须让 corpus 全绿 |
| 格式化 | 幂等，`format --check` 是 CI 的一部分 |
| 命名空间 | 由文件结构决定，写错直接报错 |
| 兜底 | 四项兜底计数必须为 0 |
| 提交 | 必须 GPG 签名；推送由项目所有者决定 |
