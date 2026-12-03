# 长期发展目标方案

> 2026-11-28 依据 HEAD `c6c2ce1` 写成。
> 这份方案回答三件事：**现在的真实瓶颈、目标分几层、每层的进入条件**。
> 它不是愿望清单——每条都标注了事实来源。

## 一、现状诊断：四份执行器是最大的结构性负担

### 1.1 规模

> **状态（2026-12-04 补注）：本节是 HEAD `c6c2ce1` 时的历史口径。** `cbackend.rs` 与 `llvm.rs`
> 已在 `fbb2e99` **整体删除**（-20229 行），下表这两行只剩下「当时为什么是负担」的证据价值；
> 现行管线是 `lower.rs` → `ir.rs` → `ir_to_c.rs` / `ir_to_llvm.rs`。数字未改动，因为改数字会让
> 「四份实现」这个判断失真。

| 组件 | 行数 | 角色 |
|---|---|---|
| `eval.rs` | 6189 | 解释器（语义基准） |
| `cbackend.rs` | 8223 | C 直译（AST → C）——**已删除** |
| `llvm.rs` | **12000** | LLVM 直译（AST → IR）——**已删除** |
| `ir_to_c.rs` | 3036 | MIR → C（新路径） |
| `ir_to_llvm.rs` | 3227 | MIR → LLVM（新路径） |
| `lower.rs` + `ir.rs` | 3838 | AST → MIR |
| **合计** | **36513** | 占全部源码（61855 行）的 **59%** |

代码量本身不是问题。问题是**同一份语义被实现了四遍**，而这四遍并不总能对齐。

### 1.2 一轮工作的直接证据

2026-11-27 至 11-28 的 8 个提交，全部是「修语义不一致」。它们在源文件上的分布：

| 提交 | 源文件数 | 文件 |
|---|---:|---|
| `3754d41` 布尔槽宽度 | 1 | `llvm.rs` |
| `15b870e` 布尔打印 | 2 | `cbackend.rs` `ir_to_c.rs` |
| `a51414a` 布尔赋值 | 1 | `llvm.rs` |
| `a8301f7` 顶层变量提升 | 3 | `cbackend.rs` `llvm.rs` `lower.rs` |
| `976f409` extend 被丢弃 | 2 | `cbackend.rs` `llvm.rs` |
| `bb910bf` void 尾表达式 | 2 | `cbackend.rs` `llvm.rs` |
| `8883c97` 函数原型 | 2 | `cbackend.rs` `ir_to_c.rs` |
| `c6c2ce1` 名字编码 | 3 | `ir_to_c.rs` `ir_to_llvm.rs` `lower.rs` |

**8 个提交里 5 个必须同时改 2–3 个源文件**，每次都要重新验证另外两条路径没被破坏。

> **状态（2026-12-04 补注）**：上表点名的 `cbackend.rs` / `llvm.rs` 已随 `fbb2e99` 删除。
> 这张表仍是有效教训（「一处语义要改 2–3 个文件」是当时的真实成本），但**不要照着它去找文件**——
> 现在要改语义，落点在 `lower.rs` / `ir.rs` / `ir_to_c.rs` / `ir_to_llvm.rs` 四者之内。

这条链的形状值得注意——**每修一层就暴露下一层**：

```
布尔打印 → 布尔槽宽 → 布尔赋值 → 函数引用顶层变量
         → extend 被丢弃 → 前向调用 → Unit/连字符 → 布尔返回值
```

八个环节，每环都是「前一个修好后，程序往前跑一步，撞到下一个坑」。
**这说明旧后端从未被这类程序真正跑过**：32 个用例全绿，但覆盖不到这些组合。

### 1.3 覆盖矩阵（当前真实状态）

| 路径 | `examples/runnable` | 判据 |
|---|---|---|
| 解释器 | 32 / 32 | 语义基准 |
| C 直译 + `ir_to_c` | 32 / 32 | 两条 C 路径产物**逐字节相同** |
| LLVM 直译 | 32 / 32 | 与解释器输出逐字节一致 |
| `ir_to_llvm`（新） | **23 / 32** | 与 C 后端输出一致（含 `-O0`） |

三个执行体（解释器 / C / LLVM）在全部 32 个用例上**输出一致**。这是当前最硬的质量指标。

### 1.4 用例看不见的能力缺口

| 能力 | 解释器 | C 直译 | LLVM 直译 | 新 IR 路径 |
|---|---|---|---|---|
| `Net.*`（HTTP/TLS） | 有 | 无 | 无 | 无 |
| `comptime` | 有 | **有** | **有** | 无 |
| 闭包捕获 | 有 | 无 | 无 | 无 |

> **勘误（2026-11-28）**：这份矩阵初稿把 `comptime` 写成「只有解释器」，
> 是实测方法有误——我第一次测的是裸表达式 `comptime { 3*4 }`（在那里两个原生后端
> 确实失败），而 `let t = comptime { 3*4 }` 三路都能跑出 `12`。
> 由 `comptime-adr` 校正，见 [0036](decisions/0036-comptime-caching.md)。
> 真正的缺口在 **MIR 路径**：`ir_to_llvm` 无 `Value::Comptime` 分支；
> `ir_to_c` 有实现但值槽类型写死 `hi_int`（非整数 comptime 会生成非法 C）。

这三条是**用例层面看不见的债**——`native_parity` 31 条全绿，因为它们都不碰这三样。

## 二、根本问题：先追平，再收敛

直觉的结论会是「立刻退役旧路径」。**这个结论是错的**：

- 旧路径覆盖 32 / 32，新路径 23 / 32；
- 旧路径支持的能力（闭包、comptime）新路径还不支持；
- 旧路径是**唯一**在 32 个用例上验证过的实现。

立刻退役等于把覆盖率从 32 砍到 23，并让 `comptime` / 闭包不可用。

但「五份执行器并存」比现在更糟：每改一处语义要动 5 个地方。**这段时期必须有时限。**

```
现在:  解释器 + 2 旧直译 + 2 新IR          （5 份，新IR 只有 23/32）
  ↓  新 IR 追平
过渡:  解释器 + 2 旧直译 + 2 新IR          （5 份，全部 32/32）
  ↓  退役旧直译
目标:  解释器 + 2 新IR                     （3 份，全部 32/32）
  ↓  补能力缺口
理想:  解释器 + 2 新IR + 将来 WASM          （3–4 份，全部能力）
```

**过渡期不可避免**。第一个目标就是把它的时长压到最短。

## 三、长期目标：四层

### L1 — 收敛到三份执行器（当前优先级最高）

**目标**：`ir_to_llvm` 在 `native_parity` 上覆盖 33 / 33，然后删掉 `cbackend.rs` 与 `llvm.rs` 的直译路径。
**（已于 `fbb2e99` 完成，两个文件不复存在；本条保留为 L1 的完成定义。）**

#### L1 的事实源：新路径在 `native_parity` 上失败的 19 个用例

**`examples/runnable` 的 33/33 不等于新路径追平。** `native_parity` 那 33 个用例覆盖了
更多构造（裸 `return`、`Partition`、`Literal(Null)`、`DateTime.fromUnix`、字符串 `switch` 等），
新的 MIR 路径在它上面只有 **14 / 33**（2026-11-28 实测，root 记录在 `target/np-fails.txt`）：

| # | 失败的用例 |
|---:|---|
| 1 | `boolean_assignment_switches_between_bool_and_int_run_three_way` |
| 2 | `boolean_prints_run_three_way` |
| 3 | `boolean_value_interpolation_runs_three_way` |
| 4 | `dot_name_patterns_run_three_way` |
| 5 | `duplicate_loop_binding_names_run_three_way` |
| 6 | `expression_if_and_continue_run_three_way` |
| 7 | `many_time_error_texts_survive_three_way` |
| 8 | `methods_referencing_top_level_variables_run_three_way` |
| 9 | `mutual_recursion_runs_three_way` |
| 10 | `partition_boundary_matrix_runs_three_way` |
| 11 | `partition_continue_runs_three_way` |
| 12 | `partition_official_sum_example_runs_three_way` |
| 13 | `partition_part_number_runs_three_way` |
| 14 | `primes_like_program_run_three_way` |
| 15 | `return_statement_runs_three_way` |
| 16 | `return_values_run_three_way` |
| 17 | `stdlib_time_regex_run_three_way` |
| 18 | `unannotated_forward_chain_runs_three_way` |
| 19 | `void_tail_expression_runs_three_way` |

**这 19 项已于 2026-11-28 全部清零**（七批修复，见下方「清零过程」）。

## 清零过程（19 → 0）

| 提交 | 修了什么 | 剩余红 |
|---|---|---|
| （切默认路径时） | — | 19 |
| `f74445c` | 用户 `main` 内联进入口 | 15 |
| `ab0f765` | lower 四条：全局槽类型 / comptime 末位 / 分支位 return / 无标注返回结算 | 13 |
| `6e5daae` | LLVM 四条：i64 条件 / Wildcard switch / `Stmt::Block` / 时间内建 | 11 |
| `4ff0883` | `ir_to_c` 十项：布尔语义 / `Value::If` / 文本列表 / 区间分区 / 零值 / 返回类型推断等 | 7 |
| `17f674c` | LLVM 六条：布尔值语义登记 / `Value::If` / 文本 switch | 1 |
| `a2fdb15` | lower 三处：`encode` 枚举补齐 13 个变体 / `class` 头部字段 / `GlobalVar` 统计 | 1 |
| `e00fe16` | `static` 声明提到方法之前 + 删掉连字符名的生成侧兜底 | **0** |

验证矩阵（`518b83b` 切默认后实测）：

| 组合 | 结果 |
|---|---|
| 双开关（两条原生腿都走 MIR） | 33 / 33 |
| 仅 LLVM 走 MIR | 33 / 33 |
| 仅 C 走 MIR | 33 / 33 |
| 旧直译（`HENOSIS_*_DIRECT=1`） | 33 / 33 |

### 开关的当前语义（2026-11-28 起）——**已失效，见本节末的更新**

> **_Direct 开关与旧直译已于 `fbb2e99` 一并删除，下面的命令不会再退回任何旧路径_
> （现在只有 MIR 一条原生腿）。保留原文只是为了记住「曾经有逃生开关」这件事。

**默认就走 MIR 路径**；设 `HENOSIS_LLVM_DIRECT=1` / `HENOSIS_C_DIRECT=1` 退回旧直译。
`HENOSIS_*_VIA_IR` 这两个旧开关**已不存在**。

```powershell
# 默认 = 新 MIR 路径
pwsh -NoProfile -File .\scripts\cargo.ps1 test
# 退回旧直译（退出前的逃生开关，下一步删代码时会一并消失）
$env:HENOSIS_LLVM_DIRECT = '1'; $env:HENOSIS_C_DIRECT = '1'
```

> **2026-11-28 更新**：旧直译已删除（`fbb2e99`），`-Direct` 开关与 `llvm-diff.ps1` 一并移除。
> 现在只有一条原生路径，对比基准是解释器。

> **历史教训（保留）**：第一次切默认（`9f69795`）失败，因为依据只有 `examples/runnable`
> 的 33/33。那次之后主分支常驻 19 红，每次改动都分不清「我引入的失败」和「既有失败」。
> 所以判据改成了「**`native_parity` 双腿全绿**」——不是 `runnable` 又一次 33/33。
> 详见 [loop-checklist.md](loop-checklist.md) 的「判据必须用最宽的测试集」。

**剩余 9 个用例的缺口**（都是表示缺口，不是分派缺口；**这批缺口已随 L2 达成关闭**，
见 §六「判断标准」的 L2 行——本节留作当时的缺口清单）：

| 缺口 | 阻塞的用例 | 成本 |
|---|---|---|
| `Result<…>` 一族聚合 | 8 项内建 | 中——7 种聚合，唯一消费者是带载荷的 `switch` |
| 带载荷的 `Stmt::Switch` | 11-result / 15–19 | 中 |
| `Callee::Closure` | 09-lambdas / 21-iter | **高**——闭包表 + 捕获快照 |
| `Value::Comptime` | 27-metaprogramming | 中——静态缓存槽 + 首次求值标志 |

**进入条件**：无。这条现在就该做。

**完成判据**：`ir_to_llvm` 过 `native_parity` 33/33（**不是**只看 `examples/runnable`）
且 `three-way.ps1` 报 35/35；然后直译函数被删除，最后才把默认切到 MIR
（切默认为什么要放在最后一步，见下面「L1 的事实源」）。

> **状态（2026-12-04 补注）**：下面三小节是**执行前**的退役方案，`fbb2e99` 已按它执行完毕，
> 因此 `cbackend.rs` / `llvm.rs` 都不存在了；本节现在的用途只是记录「为什么当时的处置是
> 抽 `runtime.rs` 而不是直接整删」。现行承接物：`runtime.rs:21`（`runtime_prelude`）、
> `runtime.rs:26`（`time_prelude`）、`runtime.rs:31`（`native_runtime`）。

**退役的精确边界**（已核对）——`cbackend.rs` **不能整删**：

| 接口 | 处置 |
|---|---|
| `compile(src)` | 删（`ir_to_c` 取代） |
| `runtime_prelude()` / `time_prelude()` / `native_runtime()` | **保留** |

后三个是 `include_str!` 的薄包装（3 个函数、共 12 行），新路径也要用它们。
所以退役的实际动作是：**新建 `runtime.rs` 承接这三个函数，然后整个删除
`cbackend.rs`（8223 行，骨架留在新模块）**。`llvm.rs` 只有一个 `compile`，可整删。

**精确依赖清单**（2026-11-28 核对，退役时照着改；**该清单已于 `fbb2e99` 执行完毕，
表中的 `main.rs:758` / `main.rs:844` 分支与 `ir_to_c.rs` 的 `cbackend::` 引用都已不存在**）：

| 位置 | 依赖 | 处置 |
|---|---|---|
| `main.rs:758` | `llvm::compile` | 删分支，默认走 `ir_to_llvm` |
| `main.rs:844` | `cbackend::compile` | 删分支，默认走 `ir_to_c` |
| `ir_to_c.rs:3114/3118/3122` | `cbackend::{runtime_prelude,time_prelude,native_runtime}` | 改指新 `runtime.rs` |
| `ir_to_c.rs:6/714/3025` 等 5 处 | **只是注释引用** | 改注释文案 |

**唯一真正需要搬运的是那三个 prelude 函数**；其余都是注释或删除分支。
`main.rs:735` 那条 `HENOSIS_LLVM_VIA_IR` 开关也一并删掉——它的存在目的就是「对比两条路径」，
旧路径没了它就没意义。

**预期收益**：源码减约 **20000 行（32%）**；每处语义改动从「改 3–5 处」变成「改 1–2 处」。

### L2 — 补齐三个执行体的能力缺口

退役旧路径会**让能力缺口暴露出来**：`comptime` 与闭包捕获目前只有解释器支持。

| 能力 | 目标 | 说明 |
|---|---|---|
| 闭包捕获 | 三路一致 | L1 的 `Callee::Closure` 已把 LLVM 侧做完；C 侧要对齐 |
| `comptime` | 三路一致 | 静态缓存槽；语义是「同一次运行内只求值一次」 |
| `Net.*` | **保持只有解释器** | 见「明确不做」 |

**进入条件**：L1 完成。闭包与 comptime 的表示要在单一路径上做一次，而不是四处。

### L3 — 扩展侧补齐三项高频能力

LSP 已实现 12 个方法，缺三个：

| 缺失 | 影响 |
|---|---|
| `textDocument/references` | 「这个函数在哪被调用」——重构的前提 |
| `textDocument/rename` | 安全重命名 |
| `textDocument/signatureHelp` | 写调用时看形参 |

按仓库硬约定（`AGENTS.md`「语法变更的工具链同步」），语法改动必须同步 LSP / 补全 /
Linter / Formatter。这三项不属语法变更，但属「越来越智能、提供更多信息」这条长期要求。

**进入条件**：**Step 0 完成**（名字解析收敛成一处）。

> **勘误（2026-11-28）**：初稿把进入条件写成「L1 完成（MIR 才唯一语义）」，
> 这是错的。`references` / `rename` 依赖的是**前端**（`parser` / `symbols` / `check`），
> L1 剩余项只是删后端，**不动前端**——两者没有依赖关系。
> 由 `lsp-plan` 校正，见 [lsp-references-plan.md](lsp-references-plan.md)。

Step 0 具体是四件事（详见那份方案 §3）：
① 修 UTF-16 偏移不一致（会改坏源码）；② `resolve` 改成 call-aware；
③ 给 `Resolved` 加位置；④ 抽掉两份重复的「跳过声明关键字取名字」。

**顺序**：`signatureHelp` → `references` → `rename`（单文件）→ 跨文件。
三者不是并列：references 是 rename 的前置，单文件是跨文件的前置。

### L4 — 第二个目标平台（WASM）与性能

**WASM** 是 0033 抽 IR 时就写进设计的目的之一：

> WASM 控制流也是结构化的（`block` / `loop` / `if` / `br`，没有任意跳转）。
> 若 MIR 是扁平基本块图，将来 WASM 后端就要做 CFG → 结构化重建。

MIR 现在是**结构化**的（0033 D2），这条一直为 WASM 留着。

**性能**：`0025` 已测过 `-O0` vs `-O2`，结论是优化留给 1.0 之后。**这条不变**。

**进入条件**：L1 + L2 完成，且有真实用户在写程序。
理由：WASM 的价值取决于「有多少程序要跑在浏览器里」，而语言本身还在收敛。

## 四、明确不做

| 项 | 理由 |
|---|---|
| **`Net.*` 进原生后端** | 需要 HTTP/TLS 运行时。0030 已裁决「只在解释器」，这个边界是对的 |
| **立刻退役旧路径** | 覆盖率会从 32 掉到 23。见 §2 |
| **为性能做妥协** | 0025 已定；编译器未稳定前谈性能是浪费 |
| **把 `Ty` 改成独立富类型** | 0033 D4/D5：「`SigType` 是规范、不造第二套」 |
| **统一 7 种 `Result` 聚合的字段名** | 0034 D8：那会动运行时 ABI |
| **并发 P2/P3** | P1（顺序执行）已够用；真并发要等单线程路径稳定 |

## 五、风险：过渡期会变得更糟

**必须诚实说明**：L1 前半段（新路径追平旧路径）会经历「五份执行器并存」的时期，
「改一处要动 3–5 个地方」在那时更严重。

| 手段 | 说明 |
|---|---|
| 判据先行 | `three-way.ps1` / `c-diff.ps1` 已在跑，不一致立刻可见 |
| 只加不改 | 追平阶段对旧路径只做 bug 修复，不做重构 |
| 用例先行 | 每个新构造先加进 `COVERED`，再实现 |
| 一次一刀 | 本轮 8 个提交都是单一主题，每个都能独立回退 |

## 六、判断标准：什么时候算到了下一层

不设日期，设**可验证的判据**——这个项目一直是这样做的。

| 层 | 完成判据 | 当前 |
|---|---|---|
| L1 | 新路径 `native_parity` 33/33；直译函数删除；`three-way.ps1` 38/38 | ✅ **已达成**（`fbb2e99` 删除 20229 行，执行体由三个收敛为两个） |
| L2 | 闭包捕获 + `comptime` 三路一致 | ✅ **已达成**（`0f74bf7` + `9f7d888`，`three-way.ps1` 40/40） |
| L3 | `references` / `rename` / `signatureHelp` 可用 | ✅ **已达成**（`504a559` + `ff85ae4` + `6dbb65e`，均含真 stdio 验证与负向实测） |
| L4 | WASM 能让 `01-hello` 跑在浏览器里 | ✅ **已达成**（`1c8d1cf` + `d12e9a0`，555 字节 wasm，headless Chrome 断言输出） |

## 七、这份方案的最大不确定性

**L1 的剩余 9 个用例里，`Callee::Closure` 是唯一的「高」成本项。**

难度不在 IR 生成，而在**捕获语义**：捕获的是值还是引用、发生在定义时还是调用时、
与 `comptime` 的缓存如何交互。这些问题目前没有 ADR。

如果推进到 21-iter / 09-lambdas 时发现捕获语义有分歧，**应当先写 ADR 再实现**。
本轮已经证明：同一语义四份实现时，**任何没写进文档的语义都会被实现成四种样子**。
