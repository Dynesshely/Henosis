# 四层目标收官（2026-11-28 ~ 29）

> `docs/long-term-plan.md` 的 L1–L4 全部达成。这份文件记录**判据、证据、以及过程中的方法论**。

## 一、四层的最终状态

| 层 | 判据 | 状态 | 关键提交 |
|---|---|---|---|
| L1 | 新路径 `native_parity` 33/33；直译函数删除；`three-way.ps1` 38/38 | ✅ | `fbb2e99`（删 20229 行） |
| L2 | 闭包捕获 + `comptime` 三路一致 | ✅ | `0f74bf7` + `9f7d888` |
| L3 | `references` / `rename` / `signatureHelp` 可用 | ✅ | `504a559` + `ff85ae4` + `6dbb65e` |
| L4 | WASM 能让 `01-hello` 跑在浏览器里 | ✅ | `1c8d1cf` + `d12e9a0` |

> **2026-12-04 标注**：本表与下面第二、三节的数字都是**收官当时（2026-11-28/29）的快照**。
> 直译函数确实已删（`cbackend.rs` / `llvm.rs` 都不存在了），但语料、测试数与源码行数此后都变了：
> 现状是 `examples/runnable` 65 个、`src` 37 文件 75,145 行、962 内嵌 + 299 集成测试、`#[ignore]` 为 0。
> **要判据现状请看 [roadmap.md](roadmap.md)，不要从本文抄数字。**

**「性能」不在判据里**——`0025` 已定「优化留给 1.0 之后」，这条不变。

## 二、最终验证（全部自己跑过）

| 项 | 结果（2026-11-28 当时） |
|---|---|
| 全量 `cargo test` | EXIT=0，25 个测试二进制，**911 passed / 0 failed / 0 ignored** |
| `three-way.ps1` | **40 / 40** 三路一致 |
| `henosis format --check examples` | 0 违规 |
| `henosis lint examples/runnable` | 0 条诊断 |
| `#[ignore]` 属性 | **0** |
| `editors/vscode` `lsp-smoke` | 32 / 32 |
| `editors/vscode` `run-capabilities` | 24 / 24 |
| wasm 浏览器 | headless Chrome 断言输出 |

## 三、数字

| 项 | 起点 | 终点（2026-11-28 快照） |
|---|---|---|
| `native_parity` 失败数 | 19 | **0** |
| `#[ignore]` | 24 | **0** |
| 执行体 | 5 | **3**（解释器 + `ir_to_c` + `ir_to_llvm`） |
| src 行数 | 74105（L1 起点） | **56334**（快照；今日 75,145 行 / 37 文件） |
| `three-way.ps1` | 37 | **40** |
| 提交数（两天） | — | **116** |

## 四、这个过程里最有价值的东西

### 1. 「静默假象」出现了五次，每次都被拆掉一层

| 假象 | 看起来 | 实际 | 拆法 |
|---|---|---|---|
| 全量 test 绿 | 代码没问题 | 24 条被 `#[ignore]` 跳过 | 看 ignore 数 |
| ignore 数 9 → 5 | 缺口减少 | 1 条是被移出 `programs()`（用例死了） | 看那条测试 `--ignored` 跑起来绿不绿 |
| `three-way.ps1` 38/38 | 全覆盖 | `-Files` 对非 `runnable` 路径**静默 `continue`** | 传一个不存在的文件，看 exit code |
| `runnable` 全绿 | examples 都对 | 另外 35 个 examples **从没跑过** | 把 73 个全跑一遍 |
| 两条 C 路径产物相同 | 语义一致 | **两边都错**（捕获闭包、`if-else` 尾表达式） | 换成以解释器为基准 |

**共同结构**：把「可观测的信号」当成「状态的证明」，而信号的缺失/变化有别的解释。

**通用规则**：任何「数字变好了」都要问一句——它是真的变好了，还是只是不再被观测了？

### 2. 执行者六次推翻 root 的判断

| 谁 | 推翻了什么 |
|---|---|
| `comptime-adr` | 「comptime 只有解释器支持」 |
| `cfour` | 「`ir_to_llvm` 的 `Value::Match` 已实现」（实际零次） |
| `nullparam` | 「`param_ctype` 没走到 `ctype`」 |
| `jsonpat` | 「加一个 `Value` 变体是局部改动」（实际要动 4 处穷尽匹配） |
| `rlist` | 「`%hi_rlist` 缺整个聚合」（`ir_to_llvm.rs:8514` 早就有。**行号是当时的**：该文件此后长到 13,241 行，8514 已不是那条代码——用 `grep hi_rlist` 定位） |
| `lsprename` | 「map 字面量的键是 `Name` 节点」（实际是表达式，按原计划改会改坏代码） |

**共同点**：root 给的是「凭印象的判断」，执行者给的是「实测的数据」。

**所以派活时强制「先实测再动手」，比 root 自己多想一步更可靠。**

### 3. 六处「同一件事两处实现」被消除

| 处 | 做法 |
|---|---|
| native 模块判定 | `rt::needs_native_*` 单一份 |
| 名字折叠 | `canonical_fn_name` / `same_fn_name` |
| Map 值类型 | `map_value_kind` 唯一判决点 |
| switch 比较 | `emit_switch_test` 共用 |
| Json 种类 | `JsonKind` + `json_kind_of` |
| LSP 能力名单 | `CAPABILITY_PROVIDERS` 单一名单 |

**但「建了共享点」不等于「接上共享点」**——`jsonpat` 查出 `mapval` 建的 `map_value_kind`
有一条路径（`record_map_value`）从没调用过，Json 被按整数装箱印成 `1`。

### 4. 负向实测成了标准动作

从 `extcap` 开始，每个 agent 都被要求「故意改坏，确认测试会红」：

| 谁 | 负向实测 |
|---|---|
| `extcap` | 删 mock 一个字段 → 23/24 |
| `smokecap` | 删 `lsp.rs` 一个声明 → 24/26 |
| `lsprefs` | 改成按名字匹配 → `f=3 g=3`（应 `f=2 g=2`） |
| `lsprename` | 改成字符串替换 → 5 条红（注释/字符串被改） |
| `wasmbrowser` | MIME 设错 → 页面必须报错 |

**不做负向实测的断言可能是假绿。**

### 5. 明确报错 > 静默错值

发现的静默错值（很多是「能编译、能跑、答案错」）：

| 缺陷 | 现象 |
|---|---|
| `Math.abs(-7.5)` | 印 `7` |
| `Math.sign(0.5)` | 印 `0` |
| `if n < 2 then n else fib(...)` 作尾表达式 | else 整段丢掉，`fib(10)` 印 `0` |
| `Map<Text, Json>` | Json 按整数装箱 |
| `??` 把 Json 句柄当记录解包 | `0xC0000005` |
| alloca 在循环体内 | 跑 300 万次必崩（栈溢出） |

**这些全都是「能跑但不正确」，比「跑不了」危险得多。**

## 五、下一步（不在本次目标内）

| 项 | 现状 |
|---|---|
| WASM 第二期 | 列表 / Map / 记录 / 闭包 / Option / Result |
| 跨文件 references / rename | `lsp-references-plan.md` Step 4 |
| 14 个语言未实现 | `examples-coverage-audit.md` 有完整清单 |
| 极端量级的浮点最短表示 | 需 bignum（Ryu/Clinger） |