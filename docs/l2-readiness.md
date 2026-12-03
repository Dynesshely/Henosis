# L2 摸底：闭包捕获与 comptime 在三个执行体的真实一致度

> 状态：**调研报告**（2026-11-28）。只记录实测，不改代码。
>
> **⚠️ 2026-12-04 标注：全文的「旧 C 直译 / 旧 LLVM 直译」两行对照已失效。**
> 那两个后端连同 `HENOSIS_C_DIRECT` / `HENOSIS_LLVM_DIRECT` 开关，已在 `fbb2e99` 整体删除
> （`src/cbackend.rs` `src/llvm.rs` `tests/cbackend.rs` `tests/llvm.rs` 均不存在）。
> 因此：
>
> - 文中「旧直译仍是 X / 旧直译已删除 Y」这类**现状判断**一律过时，只当作当时证据；
> - 只涉及**新 C / 新 LLVM / 解释器**三路的结论仍然有效（那两个生成器还在，
>   现在是 `ir_to_c` / `ir_to_llvm`，入口符号与 `captured_now` / `check_captured_write` 都还在）；
> - 「新 C 一处捕获都没有」也已过时，见 §1.2 的标注与 `38-closure-capture`。
>
> 现行事实源：[roadmap.md](roadmap.md)、[0033](decisions/0033-ir.md)。
>
> ---
>
> 结论一句话（**当日**）：**L2 的两项能力现在都不是「三路都缺」，而是「缺在两个不同的地方」**——
> 闭包捕获缺在**新 C**（`ir_to_c` 一处都还没有）、`comptime` 缺在**语句位置**与**宏副本共享**（
> 三路都受影响，新 C 还多几处生成缺陷）。两份 ADR 的「语义裁决」仍然有效，
> 但「三路都不支持」/「ir_to_llvm 卡在 Quote 与 Comptime」这类**现状描述已大面积过时**。

## 0. 采集条件（本轮全部数字都来自这里）

| 项 | 值 |
|---|---|
| 仓库 HEAD | `d9d7618`（docs: 审计报告 + L1 退役施工计划）；本轮开始时 HEAD 是 `11daa49`，采集期间另一个会话把 `ir_to_c.rs` 的一批改动提交为 `73dbac8` |
| 被测二进制 | `target/debug/henosis.exe`，25,269,760 字节，2026-11-28 13:40:38 |
| 二进制与源码的关系 | `ir_to_c.rs` 的 mtime 是 13:40:21，**早于**二进制的 13:40:38，即那批改动当时已在二进制里；采集结束后在 HEAD `d9d7618` 上跑 `scripts/cargo.ps1 build`，cargo 判定 **无需重建**（`Finished in 0.10s`），所以本报告的实测对应当前 HEAD |
| 工作区改动 | 采集期间 `crates/henosis/src/ir_to_c.rs` 属另一个会话在改（本轮**未碰**）；本报告只新增 `docs/l2-readiness.md` |
| 探针位置 | `target/l2-probe/`（**已随本文删除**），源码见 §5 |
| 默认路径 | `build` → `ir_to_c`（新 C）；`build --emit-llvm` → `ir_to_llvm`（新 LLVM） |
| 旧直译对照 | `HENOSIS_C_DIRECT=1` / `HENOSIS_LLVM_DIRECT=1`（语义是「设了就回退」，不要求 `=1`）——**⚠️ 已失效**：这两个开关随 `cbackend.rs` / `llvm.rs` 在 `fbb2e99` 一起删除，今天设了毫无作用，也没有旧直译可对照 |

四条命令（本轮每一格都是这四条之一跑出来的）：

```powershell
.\target\debug\henosis.exe run  <probe>.henosis                                        # 解释器
.\target\debug\henosis.exe build <probe>.henosis --out=...\x.exe                       # 新 C（默认）
.\target\debug\henosis.exe build <probe>.henosis --emit-llvm=...\x.ll --out=...\y.exe --opt=0  # 新 LLVM
# ⚠️ 下面两行是历史写法，开关已随旧直译后端删除（fbb2e99），今天不再有任何效果：
$env:HENOSIS_C_DIRECT='1';    ... build ...                                              # 旧 C 直译（对照，已失效）
$env:HENOSIS_LLVM_DIRECT='1'; ... build --emit-llvm ...                                  # 旧 LLVM 直译（对照，已失效）
```

**方法约定**：先跑探针、再下结论。本文出现的每一个「已过时」都附一条实测输出，
没有一条是从代码推断的；确实只能由代码判断的（F-4）在正文里明确标成「未构造出触发用例」。

## 1. L2 三项能力的真实一致度

### 1.1 总表

「一致」指**标准输出逐字节相同**（含退出码）；「报错一致」指报错**文案**相同。
`部分` = 一部分用例通过、失败原因是别的缺口（不是本项能力缺口）。

| 能力（细分） | 解释器 | 新 C `ir_to_c` | 新 LLVM `ir_to_llvm` | 一致度 |
|---|---|---|---|---|
| 闭包捕获：基本标量（定义时快照） | 有 | **无**（`尚未支持捕获变量的闭包`） | **有** | 2/3 |
| 闭包捕获：循环每轮一份 | 有 | 无 | **有**（`0 / 2`、`0 / 1 / 2`） | 2/3 |
| 闭包捕获：嵌套 / 块作用域 / 逃逸 | 有 | 无 | 部分（嵌套、块作用域有；逃逸撞 F-3） | 2/3 |
| 闭包捕获：容器句柄（List / Cell） | 有 | 无 | 部分（`xs[0]` 可读；打印列表 / 方法 / Cell 撞别的缺口） | 2/3 |
| 写回捕获槽：拒绝 + 文案（D3） | 运行期拒绝 | 无（先撞捕获） | **生成期拒绝，文案相同** | 部分 |
| 闭包值经变量传递（别名 `let g = f`） | 有 | **无**（`未知函数 g`） | **无**（`未知函数 g`） | **1/3** |
| 闭包值作参数 / 返回值（类型层） | 部分（语言本身限制） | 无 | 无（`%hi_closure -> i64`） | 1/3 |
| `comptime`：`let v = comptime { … }` 初值位置 | 有 | **有** | **有** | **3/3** |
| `comptime`：语句位置 / 函数块尾 | 有 | **无** | **无**（下降到 MIR 失败） | **1/3** |
| `comptime`：宏展开副本共享 | 共享（1/1/1） | 编译错误 | **不共享（1/2/2）** | 0/3 |
| `comptime`：非整数槽（Text） | 有 | **C 编译错误**（槽写死 `hi_int`） | 有 | 2/3 |
| `comptime`：嵌套 comptime | 有 | 生成期错误 | 有 | 2/3 |
| `comptime`：表达式实参位置 | 有 | 打印不支持 | 有 | 2/3 |
| `comptime`：表达式位置的求值惰性 | 有 | 同左 | 有 | 3/3 |
| `comptime`：跨模块键不碰撞 | **碰撞（静默错值）** | — | — | 基准缺陷 |
| `comptime`：`test` 块之间隔离 | **泄漏（FAIL）** | — | — | 基准缺陷 |
| `Net.*` | 有 | 无（生成期拒绝） | 无（生成期拒绝） | 符合 L2 目标；仅文案不同 |

### 1.2 闭包捕获：新 LLVM 已有、新 C 一处都没有（**⚠️ 2026-12-04 已过时**）

> 本节记的是 2026-11-28 的实测。**新 C（`ir_to_c`）后来补上了捕获闭包**，
> 回归用例是 `examples/runnable/38-closure-capture.henosis`（以及 `40-closure-alias.henosis`），
> 由 `tests/ir_path_parity.rs` 的 `COVERED` 收录。下面的三路输出快照因此只作历史记录，
> 不要再据此判断「新 C 不支持捕获」。

```henosis
// cl01
var x = 1
let f = () => x
print(x)
x = 2
print(f())
print(x)
```

```text
解释器      1 / 1 / 2   [exit=0]
新 C        编译失败（MIR 路径）: ir_to_c 尚未支持捕获变量的闭包（hi_lam_0 捕获 1 个）
新 LLVM     1 / 1 / 2   [exit=0]
旧 C 直译   编译失败: C 后端暂不支持捕获环境的 lambda（引用了 x；需要先有类型系统，见 0023）  ← 该后端已删除（fbb2e99）
旧 LLVM 直译  LLVM 代码生成失败（旧直译）: LLVM 后端暂不支持捕获环境的 lambda（引用了 x；见 0023）  ← 该后端已删除（fbb2e99）
```

这条与 0035 §1.8 的整列结论相反：**`ir_to_llvm` 已经按 0035 §3.5 的形状实现了捕获**
（`%env_N` + `%hi_closure = { i8* 函数, i8* 环境 }` + 传递捕获 + 写回拒绝，
见 `ir_to_llvm.rs` 头部表与 `captured_now` / `check_captured_write`）。
`lower` 侧的传递闭包也已经够用——cl10（嵌套 `base`）在新 LLVM 上就是 `14`，与解释器一致：

```henosis
// cl10
var base = 10
let make = (a: Integer) -> Integer {
    let inner = (b: Integer) -> Integer { base + a + b }
    inner(3)
}
base = 20
print(make(1))
```
```text
解释器 14 / 新 C 失败（捕获）/ 新 LLVM 14
```

新 LLVM 上闭包捕获的失败**几乎都不是捕获本身**，而是相邻缺口（逐条实测见 §3.1）：

| 探针 | 新 LLVM 的报错 | 缺的是什么 |
|---|---|---|
| cl03 `print(g())`（捕获列表后打印） | `不支持的类型转换：%hi_ilist -> i64` | 列表值的打印/装箱 |
| cl04 `xs.concat([3])` | `尚未支持 %hi_ilist 上的方法 concat` | 列表方法 |
| cl09 `Cell(0)` 进闭包 | `查不到模块级槽 0 的类型（GlobalVar.ty 与 slot_types 都是 Unknown）` | 全局槽类型推断（无捕获的 Cell 正常，cl36 OK） |
| cl11 逃逸（`let f = make(1)`） | `未知函数 f` | F-3（闭包值经变量传递） |
| cl12 闭包作返回值 | `不支持的类型转换：%hi_closure -> i64` | 闭包值参与返回类型 |
| cl19 `let g = f` | `未知函数 g` | F-3 |
| cl20 `xs.map((x) => x)` | `%hi_ilist -> i64` | 列表/回调类型 |

### 1.3 comptime：`let` 形式三路全绿，语句位置只有解释器

```henosis
// ct02
var runs = 0
fn f() -> Integer {
    let v = comptime { runs = runs + 1 }
    v
}
print(f())
print(f())
print(f())
print(runs)
```
```text
解释器 1 / 1 / 1 / 1     新 C 1 / 1 / 1 / 1     新 LLVM 1 / 1 / 1 / 1
```

`ct01`（循环）、`ct03`（递归 5 层）、`ct04`（两个位置 1/2/2）、`ct05`（同文本 3）
在**三路上全部逐字节一致**。这是 0036 的核心语义，目前是**真的三路一致**。

但`comptime` 一旦离开 `let` 初值，新路径就**在下降期直接失败**，而且报错文案误导成 `Macro`：

```henosis
// ct09_block_tail —— 0036 §3.5 的验收判据之一
fn f2() -> Integer {
    comptime { 40 + 2 }
}
print(f2())
```
```text
解释器      42        [exit=0]
新 C        下降到 MIR 失败: 25..44: 此构造尚未下降到 MIR：Macro
新 LLVM     下降到 MIR 失败: 25..44: 此构造尚未下降到 MIR：Macro
旧 C 直译   0         [exit=0]      ← 0036 §1.4-c「块尾丢值」，仍在旧路径
旧 LLVM 直译 0        [exit=0]
```

根因（**先有实测再看代码**）：`lower.rs` 的 `lower_value` 里有 `NodeKind::Macro` 分支
（`lower.rs:1907-1968`，`comptime` 的 AST 就是 `Macro > Block`），但 `lower_stmt` 的
`is_expression_kind`（`lower.rs:1260-1282`）**不含 `NodeKind::Macro`**，于是裸 `comptime`
作为语句落到 `unsupported`（`lower.rs:1294` → `此构造尚未下降到 MIR：{}`）。
同一个`comptime` 放在 `let` 初值（`lower_decl` 走 `lower_value`）就正常，
放在 `print(...)` 实参（cl15）也正常——**只有语句位置不行**。这是新缺陷，
两份 ADR 都没有记录，而且它正好卡住 0036 §3.5 自己写下的验收判据 2。

### 1.4 comptime：宏展开副本不共享（新 LLVM 违反 0036 D1）

```henosis
// ct10
var runs = 0
macro bump() {
    let v = comptime { runs = runs + 1 }
    v
}
print($$bump()$$)
print($$bump()$$)
print(runs)
```
```text
解释器      1 / 1 / 1
新 C        C 编译失败: initializing 'hi_result' with an expression of incompatible type 'hi_int'
新 LLVM     1 / 2 / 2      ← 每次展开各得一个新 cache_id
旧 C 直译   1 / 2 / 2
旧 LLVM 直译 1 / 2 / 2
```

解释器按「定义处节点」共享（两次展开的节点 `start` 相同）；新 LLVM 每次展开各得一个静态槽。
原因就是 0036 §3.4 指出了但**没修**的那行：`lower.rs:1961` 仍是 `self.comptime_seq += 1`，
`cache_id` 按「遇到顺序」分配，不是按 `(单元, 源码位置)` 查表。
所以 0036 §3.4 那条「`ir.rs` 注释里『同一个节点每次下降都得到同一个 id』不成立」**仍然成立**。

### 1.5 Net.*：符合「只有解释器」，但新路径的拒绝文案变了

```henosis
// cl35
print(Net.urlEncode("a b&c"))
```
```text
解释器      a%20b%26c
新 C        编译失败（MIR 路径）: ir_to_c 尚未支持内建调用 `Net.urlEncode`
新 LLVM     LLVM 代码生成失败（MIR 路径）: ir_to_llvm 尚未支持内建 Net.urlEncode
旧两条      后端不支持 Net.urlEncode：网络 API 只在解释器实现（P1）… 请用解释器运行（henosis run）… 见 0030 D8
```

L2 对 `Net.*` 的目标是「保持只有解释器」，**已经满足**；只是新路径把它归到「尚未支持」的
通用缺口里，丢掉了 0030 D8 那句可操作的指引。属于体验项，不是能力缺口。

## 2. 两份 ADR 哪些结论已过时

### 2.1 `0035-closure-capture.md`

| ADR 位置 | 原结论 | 现在的实测 | 判定 |
|---|---|---|---|
| §0 / §1.8 | 「三路都还没做」捕获 | 新 LLVM **已支持**（cl01/cl02/cl05/cl06/cl08/cl10/cl13/cl15/cl17/cl34 与解释器逐字节一致） | **过时** |
| §1.8 表 | `ir_to_llvm` 列全是「尚未支持的值：Closure」 | 现在能编能跑；报错换成列表/别名/类型转换等相邻缺口 | **整列过时** |
| §3.4 | `ir_to_c` 有闭包（无捕获） | 仍成立：`emit_closure` 遇 `captured` 非空即报 `ir_to_c 尚未支持捕获变量的闭包（hi_lam_N 捕获 K 个）` | 仍成立 |
| §1.9 F-1 | 解释器 `previous_depth` 未恢复，调用过闭包后外部赋值误报 | **已修**：`eval.rs:3106-3110` 保存并恢复 `closure_env_depth`；`eval.rs:6222` 有回归注释。实测 cl21（`f()` 之后 `n = n + 1`）与 cl22（函数内定义闭包后改局部）**三路都输出 1** | **已修** |
| §1.9 F-2 | 旧 C / LLVM 的捕获检查是文本级的，把 lambda 局部变量当捕获 | **旧直译仍存在**（cl28 `v`、cl27 `c` 被拒）；**新路径已不存在**（cl28 三路都输出 4，新 C 走的是 `lower` 的 `captured`） | 旧路径仍在（随退役消失） |
| §1.9 F-3 | `closure_slots` 只在初值直接是 lambda 时登记，别名不被识别 | **仍存在**：cl29 `let g = f` → 新 C `ir_to_c 未知函数 g`、新 LLVM `ir_to_llvm 未知函数 g`；cl11/cl30 同源。代码位置仍是 `lower.rs:836-840`（`if let Value::Closure`） | 仍存在 |
| §1.9 F-4 | `hi_lam_N` 两套命名口径 | **代码上仍存在**：定义名走 `closure_names`（按 `origin.span.start` 排的 rank，`ir_to_c.rs:128-136`、`385-387`），调用点走 `id.0`（`ir_to_c.rs:2021`），而 `Value::Closure` 走 rank（`ir_to_c.rs:1585-1588`）。**本轮没能构造出触发用例**（cl31 方法链 + 后面的按名闭包，三路都对），所以维持「代码推断、未实测触发」 | 仍存在（未触发） |
| §1.10 p9 | `apply(double, 3) = 6` | 我的复刻用了函数类型形参 `(Integer) -> Integer`，**三者都在语法层拒绝**（`元组类型 (A, B) 尚未支持`）。高阶用法当前可用的形态是 `map/filter/fold` 的内联 lambda（cl32 三路一致） | 表述需限定用法 |
| §1.10 p10 IIFE | 只支持按名调用 | 仍成立，且**三路文案不同**：解释器 `1: 目前只支持按名调用`、新路径 `此调用形态尚未下降到 MIR：Lambda`、旧路径 `C/LLVM 后端只支持按名调用` | 仍成立，文案未对齐 |
| §3.5 | 实现形状建议（`%env_N` + 首参 + 构造点复制 + 传递捕获 + 禁止写回） | `ir_to_llvm` 已经**按此实现完毕**；写回拒绝的文案与解释器完全一致（cl07：`闭包不能修改外层绑定 n；要共享状态请用 Cell`） | 已被实现落地 |
| §3.6 验收清单 | 收 p1/p3b/p3d/p4/p5/p11/p15/p7b 进用例 | 尚无对应用例：`examples/runnable/09-lambdas.henosis` 全是无捕获 lambda；`examples/runnable` 里没有任何捕获闭包 | 未做 |

### 2.2 `0036-comptime-caching.md`

| ADR 位置 | 原结论 | 现在的实测 | 判定 |
|---|---|---|---|
| §1.5 | `ir_to_llvm` 卡在 `Quote`，紧随其后是 `Comptime` | `ct11`（Text 值）、`ct14`（嵌套 comptime）、`ct15`（实参位置）在新 LLVM 上**都能编能跑** | **过时** |
| §1.5 / §4 | 「真正缺的是 MIR 路径的 `Value::Comptime` 分支」 | 新 LLVM 已补齐 `let` 形式；**缺的是语句位置**（§1.3） | 过时（改成「语句位置」） |
| §1.4-c 第 1 行 | 宏展开副本不共享，MIR 路径要按 D1 做对 | 新 LLVM **没做对**：ct10 = `1 / 2 / 2`；新 C 生成非法 C | **未完成** |
| §1.4-c 第 2 行 | 块尾丢值（C 直译 `return 0`） | 旧直的译仍是 `0`；新路径**不丢值而是编译失败**（`此构造尚未下降到 MIR：Macro`）。0036 的「MIR 路径从构造上不会踩」**不成立** | **过时/未完成** |
| §1.4-c 第 3 行 | 死分支 IO：解释器正常、原生生成期拒 | 仍如此（ct12：解释器 `0`，新旧原生都 `comptime 块内不能执行 IO：print`） | 仍成立（D8 允许） |
| §3.3 | `ir_to_c` 的值槽写死 `hi_int` | **仍在**：ct11 `let s = comptime { "hi" }` → C 编译错误（`assigning to 'hi_int' from 'char[3]'`）；新 LLVM 正常 `hi` | 仍存在 |
| §3.4 | `cache_id` 用自增计数，应按 `(单元, span)` 查表 | **仍在**：`lower.rs:1961` 仍是 `self.comptime_seq += 1`（ct10 的 1/2/2 就是它） | 仍存在 |
| §1.4-a C-1 | 跨模块键碰撞（键是裸 token 下标） | **仍存在**，本轮复现：`comptime_cache: HashMap<usize, Value>`（`eval.rs:182`），键 `node.start`（`eval.rs:1242/1259`）。实测见 §3.3 | 仍存在 |
| §1.4-b C-2 | 跨 `test` 块泄漏 | **仍存在**：`comptime_cache` 在 `run_tests_units` 里没被重置。实测见 §3.4 | 仍存在 |
| §1.3 问题 4 / p5、p8 | 首次执行处冻结、实参不进键 | 仍成立（解释器）；新 LLVM 的 `let` 形式亦然；**语句位置不可测**（编译失败） | 仍成立 |
| §2 对 0026 的更正 | 「对外表现为程序启动时求值」应改为「首次执行到它时」 | 与解释器实测一致（ct07 惰性） | 仍成立 |

## 3. 已知缺陷现状（逐条实测）

### 3.1 闭包捕获在各后端的具体卡点

| 探针 | 解释器 | 新 C | 新 LLVM |
|---|---|---|---|
| cl28 lambda 局部变量（F-2 的标量版） | `4` | `4` | `4` |
| cl27 闭包体内局部变量每次调用重初始化 | `1 / 1` | `1 / 1` | `1 / 1` |
| cl29 `let g = f; g(1)`（F-3） | `1` | `ir_to_c 未知函数 \`g\`` | `ir_to_llvm 未知函数 \`g\`` |
| cl11 逃逸（F-3 变体） | `3` | 先撞捕获 | `ir_to_llvm 未知函数 \`f\`` |
| cl23 实参个数不足 | `2: lambda 需要 2 个实参，实际 1` | clang：`too few arguments to function call` | `ir_to_llvm 的闭包 hi_lam_0 需要 2 个实参，实际 1` |
| cl24 打印闭包值 | `<lambda>` | clang：`use of undeclared identifier 'f'` | `<lambda>` |
| cl26 IIFE | `1: 目前只支持按名调用` | 下降到 MIR 失败：`此调用形态尚未下降到 MIR：Lambda` | 同左 |
| cl14 未定义变量（闭包看不见后声明的名字） | `1: 未定义的变量 y` | `下降到 MIR 失败: 14..15: 未定义的变量 y` | 同左 |
| cl18 comptime 内闭包体含 IO | `from closure / 1`（合法） | `comptime 块内不能执行 IO：print（见 0026）` | 同左 |
| cl34 捕获列表 + 索引 | `1` | 撞捕获 | `1` |

- **F-2 判定**：旧直译**仍在**（cl28/cl27 被拒，报「引用了 v / c」）；新路径**不存在**，
  所以「修 F-2」这件事只属于旧路径，随退役一起消失——与 0035 的处置建议一致。
- **F-3 判定**：**仍存在且是新路径的主要拦路石之一**。代码位置 `lower.rs:836-840`：
  `note_closure_binding` 只认 `Value::Closure` 的直接初值；`let g = f` 的初值是
  `Value::Load{slot}`，于是 `g` 没进 `closure_slots`，调用 `g(1)` 走普通函数决议 → 未知函数。
- **F-4 判定**：仍存在两套口径，但**本轮未构造出触发用例**（cl31 的三路输出都是 `[4, 6] / 5`）。
  要触发需要「按名调用的闭包」的 `ClosureId` 与 span-rank 不一致；我试过「方法链 lambda +
  后面的按名闭包」，下降顺序恰好与源码顺序一致。**建议把它作为 ir_to_c 捕获实现的
  前置清理项，而不是独立的 bug 单**（改错代价是静默调错函数，改对的代价是删一个 `id.0`）。

### 3.2 ir_to_c / ir_to_llvm 是否支持捕获闭包

| 问题 | 结论 | 证据 |
|---|---|---|
| `ir_to_c` 支持捕获吗 | **完全不支持**（`emit_closure` 一处 `captured.is_empty()` 断言，`ir_to_c.rs:650-655`，报错在 652 行） | cl01/cl02/cl05/cl06/cl08/cl10/cl13/cl15/cl17/cl34 全部 `ir_to_c 尚未支持捕获变量的闭包` |
| `ir_to_llvm` 支持捕获吗 | **支持**，且与 0035 §3.5 的形状一致 | cl01/=1/1/2、cl05/`0 2`、cl06/`0 1 2`、cl10/`14`、cl13/`9`、cl17/`1 3`、cl34/`1` 全部与解释器一致 |
| 默认 `build` 路径 | 就是 `ir_to_c`，所以**带捕获的闭包程序在默认路径上 100% 编不过** | 同一批探针的「新 C」列 |

这就是为什么「L1 今天从 19 红补到 0 红」与「捕获仍然不可用」并不矛盾：
`examples/runnable` 与 parity 用例里**没有一条捕获闭包**（09-lambdas 全是 `x => x * 2` 这类无捕获）。

### 3.3 C-1 跨模块 comptime 碰撞（已复现）

结构（入口 + 一个依赖模块，`probe/dep.henosis`，命名空间 `probe.dep`）：

```henosis
// main.henosis
using probe.dep
import probe.dep as dep show helper

let e = comptime { 111 }
print(e)
print(helper())
```

`helper()` 里是 `let v = comptime { 222 }`。在依赖模块的 `comptime` 之前插入 `k` 条
单 token 语句（`0`）来平移它的 token 下标：

```text
k=0 => 111 / 222      ← 下标不同，正确
k=1 => 111 / 111      ← 下标相同，依赖模块拿到入口的缓存值（静默错值）
k=2..10 => 111 / 222
```

`k=1` 就是碰撞。根因仍是 0036 §1.4-a 说的：`run_modules` 复用一个 `Interp`
（`eval.rs:492-502`），而键是各文件**各自从 0 数**的裸 token 下标，没有单元标识。
一个 token 的位移就能撞上，工程上极容易发生。

### 3.4 C-2 跨 test 块泄漏（已复现）

```henosis
fn f(x: Integer) -> Integer {
    comptime { x }
}

test "first"  { assert f(1) == 1 }
test "second" { assert f(2) == 2 }
```
```text
PASS ct16_test_leak.henosis / first
FAIL ct16_test_leak.henosis / second —— 第 6 行: 断言失败
1 passed, 1 failed            [exit=1]
```

`run_tests_units` 每块重置 `scopes` / `early_return` / `out`，但没重置 `comptime_cache`。

### 3.5 新发现（两份 ADR 都没有记录）

| 编号 | 现象 | 位置（实测反推） | 影响 |
|---|---|---|---|
| **N-1** | `comptime` 在**语句位置**（函数块尾、裸语句）下降到 MIR 直接失败，报文是 `此构造尚未下降到 MIR：Macro` | `lower.rs:1260-1282` 的 `is_expression_kind` 不含 `NodeKind::Macro`；`lower.rs:1294` | 三路里两路编不过；0036 §3.5 的验收判据「块尾 42」正好被它卡住 |
| **N-2** | `ir_to_c` 在「comptime 的前导语句里有 Decl」时报 `comptime 的前导语句里出现了意外形态：Decl { … }` | ct14（嵌套 comptime） | 新 C 编不过，新 LLVM 正常 |
| **N-3** | `ir_to_c` 打印 `Value::Comptime` / 列表等表达式时 `尚未支持打印该表达式` | ct15、cl33 | 新 C 的打印覆盖面仍是缺口 |
| **N-4** | 宏 + comptime 在 `ir_to_c` 生成非法 C（`hi_result` ← `hi_int`） | ct10 | 新 C 在宏展开后的类型结算有问题 |
| **N-5** | 同一语义的报错文案在三路各不相同（arity、未定义变量、IIFE、Net.*） | cl23/cl14/cl26/cl35 | 0035 D8.3 要求「错误文案一致」，未达成 |

## 4. L2 的最小可行步骤

排序原则：**先让语义基准可信 → 再修三路共用的 `lower` → 再补单后端的生成**。
每一步都给可验证判据（全部可用 §5 的探针直接跑）。

### 第 0 步（可并行、成本最低）：修语义基准的两条泄漏

| 做什么 | 判据 |
|---|---|
| C-2：`run_tests_units` 每块跟着 `out.clear()` 一起 `comptime_cache.clear()` | `ct16_test_leak` 两个 test 都 PASS，`henosis test` 退出码 0 |
| C-1：`comptime_cache` 键加单元标识（`(unit, node.start)` 或 `(unit, span)`） | `collide` 在 `k=1` 时输出 `111 / 222`；`k=0..10` 全部 `111 / 222` |

为什么排最前：解释器是 0035/0036 共同的语义基准。基准自己会静默错值（C-1）和
顺序依赖（C-2）时，后面所有的「三路对齐」都以它为参照，错一处就是系统性偏移。
两条都是小改动（C-2 是一行；C-1 是键类型 + `prepare` 里分配单元号）。

### 第 1 步：闭包值表示升级（F-3 + F-4 + `ir_to_c` 捕获）——L2 的主线

这三件事其实是同一件事：**闭包值不再是「一个函数名」，而是「{fn, env}」**。
`ir_to_llvm` 已经按 0035 §3.5 落地了，`ir_to_c` 照搬即可；而 `closure_slots`
（F-3）与 `hi_lam_N` 的两套口径（F-4）都是「闭包值 == 函数名」这个假设的残余。

| 子步骤 | 判据 |
|---|---|
| 1a. `lower`：`closure_slots` 认「槽里存的是闭包」而不只是「初值字面量是 lambda」（至少 `let g = f`、函数返回值、`Decl` 的间接初值） | cl29 三路都 `1`；cl11 在解释器/新 LLVM 都 `3` |
| 1b. `ir_to_c`：`captured` 非空时按 `%env_N` 形状生成（`struct hi_env_N` + 首参 + 构造点复制 + 捕获槽读取改写） | cl01、cl05、cl06、cl10、cl13、cl17、cl34 在新 C 上与解释器逐字节一致 |
| 1c. 名口径合一：调用点也用 `closure_names` | cl31 仍 `[4, 6] / 5`；并且 `ir_to_c` 里不再出现 `id.0` 直接拼名字 |
| 1d. D3 写回拒绝在 `ir_to_c` 生成期落地 | cl07 在新 C 上报**与解释器相同的文案** |

为什么这是 L2 的第一优先：**默认 `build` 走 `ir_to_c`**。当前只要闭包捕获了任何变量，
默认路径就 100% 编不过；而 `ir_to_llvm` 已经有一个能跑的参考实现，实现风险最低。

### 第 2 步：`comptime` 的语句位置（N-1）

| 做什么 | 判据 |
|---|---|
| `lower_stmt` / `is_expression_kind` 接受 `NodeKind::Macro`（且 `text` 为空才算 comptime） | ct06/ct07/ct08/ct09/ct13 在**新 LLVM**上全部与解释器一致（ct09 = `42`） |

成本：一个 match 分支；收益：立刻解锁 5 条探针 + 0036 §3.5 自定的验收判据。

### 第 3 步：`comptime` 的 `cache_id` 按 `(单元, 源码位置)` 分配（0036 §3.4）

| 做什么 | 判据 |
|---|---|
| `lower` 用 `HashMap<(UnitId, span.start), u32>` 查表分配 `cache_id`，删掉 `comptime_seq` 自增 | ct10 在新 LLVM 上 `1 / 1 / 1`（与解释器一致） |

依赖第 0 步（单元号要先有）。这是 D1「宏副本共享」的唯一实现方式。

### 第 4 步：`ir_to_c` 的 comptime 生成缺口（N-2/N-3/N-4 + 0036 §3.3）

| 做什么 | 判据 |
|---|---|
| 值槽类型用 `infer_value_ctype` 而不是写死 `hi_int` | ct11 新 C 输出 `hi` |
| 前导语句含 `Decl` 时能生成 | ct14 新 C 输出 `2 / 1` |
| 打印 `Comptime` / 列表表达式 | ct15、cl33 新 C 与解释器一致 |
| 宏展开后的类型结算 | ct10 新 C `1 / 1 / 1` |

### 第 5 步：错误文案对齐 + 用例入库

| 做什么 | 判据 |
|---|---|
| 把 §3.1 的 cl23/cl14/cl26/cl35 四类文案统一到解释器口径 | 四条探针三路**输出文本**一致 |
| `examples/runnable` 增加捕获闭包与 comptime 语句位置用例（或进 `native_parity`） | `scripts/three-way.ps1` 或 `native_parity` 覆盖 cl01/cl05/cl06/cl07/cl10/cl13/cl17/cl34 + ct09/ct10 |

### 明确的取舍

- **不修 F-2**（文本级捕获检查）：旧直译退役时整段删除，现在补等于多写一份要删的东西。0035 已如此裁决。
  ——✅ 已兑现：旧直译在 `fbb2e99` 整删，这段结论因此不需要再改，它已经是**已完成**的裁决。
- **不把 `Net.*` 进原生后端**：0030 D8 的边界是对的；L2 只需把拒绝文案改成可操作的那句。
- **F-4 不单独排期**：并入第 1 步 1c（改错代价是静默调错函数，所以要在写捕获之前顺手清掉）。
- **列表方法 / 列表打印 / 全局槽类型**（cl03/cl04/cl09/cl20）不属于 L2 的三项能力，
  但它们是「闭包捕获 + 容器」这条组合路径上的直接拦路石；建议在 L2 收尾时单列，
  不要混进捕获的实现里。

## 5. 附录：探针清单（已删除，源码以本文为准）

运行方式见 §0 的四条命令；下文每条都是完整源码。文件名即探针名。

### 5.1 闭包（cl*）

```henosis
// cl01_capture_def_time
var x = 1
let f = () => x
print(x)
x = 2
print(f())
print(x)
```
```henosis
// cl02_two_closures
var v = 1
let a = () => v
v = 5
let b = () => v
print(a())
print(b())
```
```henosis
// cl03_list_handle
var xs = [1, 2]
let g = () => xs
xs[0] = 99
print(g())
print(xs)
```
```henosis
// cl04_list_rebind
var xs = [1, 2]
let g = () => xs
xs = xs.concat([3])
print(g())
print(xs)
```
```henosis
// cl05_loop_assign
var f0 = () => -1
var f2 = () => -1
for i in 0..3 {
    if i == 0 {
        f0 = () => i
    }
    if i == 2 {
        f2 = () => i
    }
}
print(f0())
print(f2())
```
```henosis
// cl06_loop_inline
for i in 0..3 {
    let f = () => i
    print(f())
}
```
```henosis
// cl07_forbid_write
var n = 0
let inc = () => {
    n = n + 1
}
inc()
print(n)
```
```henosis
// cl08_write_elem
var xs = [1, 2]
let f = () => {
    xs[0] = 5
}
f()
print(xs)
```
```henosis
// cl09_cell
let c = Cell(0)
let adv = () => c.advance(.after)
print(adv())
print(adv())
print(c.value)
```
```henosis
// cl10_nested
var base = 10
let make = (a: Integer) -> Integer {
    let inner = (b: Integer) -> Integer { base + a + b }
    inner(3)
}
base = 20
print(make(1))
```
```henosis
// cl11_escape
let make = (a: Integer) -> Integer {
    let inner = (b: Integer) -> Integer { a + b }
    inner
}
let f = make(1)
print(f(2))
```
```henosis
// cl12_fn_param
fn makeAdder(a: Integer) -> Integer {
    let g = (b: Integer) -> Integer { a + b }
    g
}
let add5 = makeAdder(5)
print(add5(1))
```
```henosis
// cl13_block_scope
var f = () => -1
if 1 < 2 {
    let inner = 9
    f = () => inner
}
print(f())
```
```henosis
// cl14_after_decl
let f = () => y
let y = 1
print(f())
```
```henosis
// cl15_var_redecl
var a = 1
let f = () => a
var a = 2
print(f())
print(a)
```
```henosis
// cl16_shadow_param
var x = 1
let f = (x: Integer) -> Integer { x + 1 }
print(f(10))
print(x)
```
```henosis
// cl17_comptime_closure
var x = 1
var f = () => 0
for i in 0..2 {
    f = comptime { () => x }
    x = x + 1
}
print(f())
print(x)
```
```henosis
// cl18_comptime_closure_io
var x = 1
let f = comptime { () => {
    print("from closure")
    x
} }
x = 2
print(f())
```
```henosis
// cl19_alias
var k = 2
let f = (n: Integer) -> Integer { n + k }
let g = f
print(g(1))
```
```henosis
// cl20_lambda_local
var xs = [4, 6]
let m = () => {
    let v = xs.map((x: Integer) -> Integer { x })
    v
}
print(m())
```
```henosis
// cl21_after_call_assign      （F-1 回归：调用过闭包后外部赋值仍可写）
var n = 0
let f = () => 1
print(f())
n = n + 1
print(n)
```
```henosis
// cl22_in_fn_closure          （F-1 回归：函数内定义闭包后改局部）
fn h() -> Integer {
    var acc = 0
    let f = () => 1
    acc = acc + f()
    acc
}
print(h())
```
```henosis
// cl23_arity
let f = (a: Integer, b: Integer) -> Integer { a + b }
print(f(1))
```
```henosis
// cl24_print_lambda
let f = () => 1
print(f)
```
```henosis
// cl25_closure_arg            （函数类型形参，语法层不支持）
fn apply(f: (Integer) -> Integer, v: Integer) -> Integer {
    f(v)
}
let double = (x: Integer) -> Integer { x * 2 }
print(apply(double, 3))
```
```henosis
// cl26_iife
let y = ((a: Integer) -> Integer { a + 1 })(10)
print(y)
```
```henosis
// cl27_local_reset
let f = () -> Integer {
    var c = 0
    c = c + 1
    c
}
print(f())
print(f())
```
```henosis
// cl28_scalar_local           （F-2 的标量版：v 是 lambda 自己的局部变量）
let f = (x: Integer) -> Integer {
    let v = x + 1
    v * 2
}
print(f(1))
```
```henosis
// cl29_alias_nocap            （F-3 最小复现）
let f = (n: Integer) -> Integer { n }
let g = f
print(g(1))
```
```henosis
// cl30_hi_lam_order
fn outer() -> Integer {
    let inner = () -> 1
    inner()
}
let top = () -> 2
print(outer())
print(top())
```
```henosis
// cl31_f4_order               （F-4 尝试：方法链 + 按名闭包）
let xs = [1, 2, 3]
let add = (a: Integer, b: Integer) -> Integer { a + b }
let doubled = xs.map(y => y * 2).filter(z => z > 2)
print(doubled)
print(add(2, 3))
```
```henosis
// cl32_higher_order
let xs = [1, 2, 3, 4]
let doubled = xs.map(x => x * 2)
print(doubled)
let evens = xs.filter(x => x % 2 == 0)
print(evens)
let total = xs.fold(0, (acc, x) => acc + x)
print(total)
```
```henosis
// cl33_list_nocap
let xs = [1, 2]
print(xs[0])
print(xs)
```
```henosis
// cl34_capture_list_index
let xs = [1, 2]
let f = () => xs[0]
print(f())
```
```henosis
// cl35_net_urlncode
print(Net.urlEncode("a b&c"))
```
```henosis
// cl36_cell_nocap
let c = Cell(0)
print(c.value)
c.advance(.after)
print(c.value)
```

### 5.2 comptime（ct*）

```henosis
// ct01_global_loop
var n = 0
for i in 0..3 {
    let v = comptime { n = n + 1 }
    print(v)
}
print(n)
```
```henosis
// ct02_fn_calls
var runs = 0
fn f() -> Integer {
    let v = comptime { runs = runs + 1 }
    v
}
print(f())
print(f())
print(f())
print(runs)
```
```henosis
// ct03_recursion
var runs = 0
fn fact(n: Integer) -> Integer {
    let marker = comptime { runs = runs + 1 }
    if n <= 1 { 1 } else { n * fact(n - 1) }
}
print(fact(5))
print(runs)
```
```henosis
// ct04_two_sites
var runs = 0
let a = comptime { runs = runs + 1 }
let b = comptime { runs = runs + 1 }
print(a)
print(b)
print(runs)
```
```henosis
// ct05_same_text
var runs = 0
let a = comptime { runs = runs + 1 }
let b = comptime { runs = runs + 1 }
let c = comptime { runs = runs + 1 }
print(runs)
```
```henosis
// ct06_external_value
var x = 1
fn f() -> Integer {
    comptime { x }
}
print(f())
x = 2
print(f())
print(comptime { x })
```
```henosis
// ct07_lazy
var runs = 0
fn g() -> Integer {
    comptime { runs = runs + 1 }
}
print(runs)
print(g())
print(g())
print(runs)
```
```henosis
// ct08_capture_arg
fn h(x: Integer) -> Integer {
    comptime { x * 10 }
}
print(h(1))
print(h(2))
print(h(3))
```
```henosis
// ct09_block_tail
fn f2() -> Integer {
    comptime { 40 + 2 }
}
print(f2())
```
```henosis
// ct10_macro
var runs = 0
macro bump() {
    let v = comptime { runs = runs + 1 }
    v
}
print($$bump()$$)
print($$bump()$$)
print(runs)
```
```henosis
// ct11_text_value
let s = comptime { "hi" }
print(s)
```
```henosis
// ct12_dead_branch
fn unreachable() -> Integer {
    if 1 > 2 {
        let v = comptime { print(1) }
    }
    0
}
print(unreachable())
```
```henosis
// ct13_statements_twice
var runs = 0
fn f3() -> Integer {
    comptime { 3 * 4 }
}
print(f3())
print(f3())
print(runs)
```
```henosis
// ct14_comptime_nested
var n = 0
let v = comptime {
    let inner = comptime { n = n + 1 }
    inner + 1
}
print(v)
print(n)
```
```henosis
// ct15_comptime_expr_arg
let v = 3
print(comptime { v + 1 })
```
```henosis
// ct16_test_leak
fn f(x: Integer) -> Integer {
    comptime { x }
}

test "first"  { assert f(1) == 1 }
test "second" { assert f(2) == 2 }
```

### 5.3 跨模块碰撞（C-1）

```henosis
// collide/main.henosis
using probe.dep
import probe.dep as dep show helper

let e = comptime { 111 }
print(e)
print(helper())
```

```henosis
// collide/probe/dep.henosis（k=1：在 comptime 前多一行单 token 语句 `0`）
namespace probe.dep
fn helper() -> Integer {
    0
    let v = comptime { 222 }
    v
}
```

### 5.4 三路对照总表（本轮的机器可读结论）

```text
cl01  interp[1 / 1 / 2]        c[FAIL 捕获]                  llvm[1 / 1 / 2]
cl02  interp[1 / 5]            c[FAIL 捕获]                  llvm[1 / 5]
cl03  interp[[99, 2] / [99, 2]] c[FAIL 捕获]                 llvm[ilist -> i64]
cl04  interp[[1, 2] / [1, 2, 3]] c[FAIL 捕获]                llvm[concat 未支持]
cl05  interp[0 / 2]            c[FAIL 捕获]                  llvm[0 / 2]
cl06  interp[0 / 1 / 2]        c[FAIL 捕获]                  llvm[0 / 1 / 2]
cl07  interp[拒绝, 文案 A]      c[FAIL 捕获]                  llvm[同文案, 生成期]
cl08  interp[[5, 2]]           c[FAIL 捕获]                  llvm[[5, 2]]
cl09  interp[0 / 1 / 2]        c[FAIL 捕获]                  llvm[全局槽类型 Unknown]
cl10  interp[14]               c[FAIL 捕获]                  llvm[14]
cl11  interp[3]                c[FAIL 捕获]                  llvm[未知函数 f]
cl12  interp[6]                c[FAIL 捕获]                  llvm[%hi_closure -> i64]
cl13  interp[9]                c[FAIL 捕获]                  llvm[9]
cl14  interp[未定义变量 y]      c[下降到 MIR 失败：未定义 y]    llvm[同左]
cl15  interp[1 / 2]            c[FAIL 捕获]                  llvm[1 / 2]
cl16  interp[11 / 1]           c[11 / 1]                     llvm[11 / 1]
cl17  interp[1 / 3]            c[FAIL 捕获]                  llvm[1 / 3]
cl18  interp[from closure / 1] c[comptime 内 IO 拒绝]         llvm[同左]
cl19  interp[3]                c[FAIL 捕获]                  llvm[未知函数 g]
cl20  interp[[4, 6]]           c[FAIL 捕获]                  llvm[ilist -> i64]
cl21  interp[1 / 1]            c[1 / 1]                      llvm[1 / 1]
cl22  interp[1]                c[1]                          llvm[1]
cl23  interp[实参不足]          c[clang 报错]                 llvm[实参不足, 带前缀]
cl24  interp[<lambda>]         c[clang: undeclared f]        llvm[<lambda>]
cl25  interp[语法: 元组类型]    c[下降失败: 未定义 v]          llvm[同左]
cl26  interp[只支持按名调用]    c[下降失败: Lambda]            llvm[下降失败: Lambda]
cl27  interp[1 / 1]            c[1 / 1]                      llvm[1 / 1]
cl28  interp[4]                c[4]                          llvm[4]
cl29  interp[1]                c[未知函数 g]                 llvm[未知函数 g]
cl30  interp[空] (*)           c[未知函数 inner]             llvm[未知函数 inner]
cl31  interp[[4, 6] / 5]       c[[4, 6] / 5]                 llvm[[4, 6] / 5]
cl32  interp[[2, 4, 6, 8] / [2, 4] / 10]  c[同]               llvm[同]
cl33  interp[1 / [1, 2]]       c[尚未支持打印该表达式]        llvm[1 / [1, 2]]
cl34  interp[1]                c[FAIL 捕获]                  llvm[1]
cl35  interp[a%20b%26c]        c[Net 未支持]                 llvm[Net 未支持]
cl36  interp[0 / 1]            c[0 / 1]                      llvm[0 / 1]
ct01  interp[1 / 1 / 1 / 1]    c[同]                         llvm[同]
ct02  interp[1 / 1 / 1 / 1]    c[同]                         llvm[同]
ct03  interp[120 / 1]          c[同]                         llvm[同]
ct04  interp[1 / 2 / 2]        c[同]                         llvm[同]
ct05  interp[3]                c[同]                         llvm[同]
ct06  interp[1 / 1 / 2]        c[下降失败: Macro]             llvm[下降失败: Macro]
ct07  interp[0 / 1 / 1 / 1]    c[下降失败: Macro]             llvm[下降失败: Macro]
ct08  interp[10 / 10 / 10]     c[下降失败: Macro]             llvm[下降失败: Macro]
ct09  interp[42]               c[下降失败: Macro]             llvm[下降失败: Macro]
ct10  interp[1 / 1 / 1]        c[C 编译失败 hi_result ← hi_int] llvm[1 / 2 / 2]
ct11  interp[hi]               c[C 编译失败 hi_int ← char[3]]  llvm[hi]
ct12  interp[0]                c[comptime 内 IO 拒绝]         llvm[同左]
ct13  interp[12 / 12 / 0]      c[下降失败: Macro]             llvm[下降失败: Macro]
ct14  interp[2 / 1]            c[前导语句含 Decl 报错]         llvm[2 / 1]
ct15  interp[4]                c[尚未支持打印该表达式]         llvm[4]
ct16  interp[test: 1 pass 1 fail]（C/L 不适用）
```

（`cl30` (*)：解释器上 exit=0 但无输出——这条探针的入口形态在解释器里不产生输出，
它的价值只在 C / LLVM 两列的报错（`未知函数 inner`，F-3 的另一个变体）。

`cl36` 不属于 L2 三项能力，只用来把 `cl09` 的 `Cell` 失败与「无捕获的 Cell」区分开：
无捕获的 `Cell` 在新 C 与 LLVM 上都正常 `0 / 1`，所以 `cl09` 的失败是「捕获槽类型」的问题，
不是 `Cell` 本身不支持。）
