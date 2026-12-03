# L1 第三步施工计划：退役旧直译路径

> **状态：已完成（2026-12-03 标注）。** 四步全部落地，旧直译路径已在 `fbb2e99` 删除
> （-20229 行）。**本文提到的 `cbackend.rs` / `llvm.rs` / `tests/cbackend.rs` / `tests/llvm.rs`
> 现在都不存在**（glob 确认），下面保留为施工记录：文中的行号、路径、依赖清单都是**删之前**的快照。
> 现行事实源见 [0033](decisions/0033-ir.md) 与 [roadmap.md](roadmap.md)。
>
> **读法**：第 1–5 节（要删什么 / 真依赖清单 / 测试影响面）是**快照**，其中的行号、
> 路径、符号名今日全部无效；**不要照着这些行号去改代码**。第六节之后的顺序与判据已经是历史，
> 现行判据是「CLI 构建产物的运行输出 == 解释器」，由 `tests/ir_path_parity.rs` 守。

> 2026-11-28 实地调研写成。前置条件已满足：默认路径已切到 MIR（`518b83b`），
> `native_parity` 双腿 33/33。

## 一、要删什么

| 文件 | 行数 | 处置 |
|---|---|---|
| `crates/henosis/src/llvm.rs` | **12010** | **整删**（只有 1 个 pub 接口 `compile`）——✅ 已删（`fbb2e99`） |
| `crates/henosis/src/cbackend.rs` | **8189** | **几乎整删**，保留 3 个 prelude 转发（见下） |
| `crates/henosis/tests/llvm.rs` | 396 | 整删 |
| `crates/henosis/tests/cbackend.rs` | 146 | 整删 |
| **合计** | **约 20741** | 占源码 61855 行的 **33%** |

## 二、`cbackend.rs` 不能整删的部分

它有三个 `include_str!` 包装，新路径也要用：

```rust
pub fn runtime_prelude() -> &'static str   // RUNTIME
pub fn time_prelude() -> &'static str      // TIME_PRELUDE
pub fn native_runtime() -> &'static str    // NATIVE_RUNTIME
```

**好消息：这些已经搬好了。** `448d6f1` 新建了 `crates/henosis/src/runtime.rs` 承接三个常量，
`cbackend.rs` 当时只是同名转发。

所以退役动作是（**⚠️ 这四步已全部执行完毕，下面是当初的工单，不要再照做**）：

```
1. ir_to_c.rs:3684/3688/3692 从 crate::cbackend::* 改指 crate::runtime::*   [已完成]
2. 删掉 cbackend.rs 整个文件（8189 行）                                      [已完成 fbb2e99]
3. 删掉 llvm.rs 整个文件（12010 行）                                        [已完成 fbb2e99]
```

> 今天这三个函数就在 `crates/henosis/src/runtime.rs`（`pub fn`，第 21 / 26 / 31 行）；
> 调用点搬到了 `crates/henosis/src/ir_to_c.rs` 的 10732 / 10736 / 10740 行。
> 原文的 `ir_to_c.rs:3684/3688/3692` 早已失效——**别按旧行号定位，用 `grep runtime_prelude`**。

## 三、`src/` 的全部真依赖（实地核对，共 5 处）

> **历史快照**：下表五处依赖今天一处都不存在了（`cbackend.rs` / `llvm.rs` 已整删，
> 两个 `*_DIRECT` 分支也已从 `main.rs` 移除）。这里的 `ir_to_c.rs:3684`、`main.rs:749`、
> `main.rs:857` 行号全部失效，**不要拿去定位或照改**。

| 位置 | 依赖 | 处置 |
|---|---|---|
| `ir_to_c.rs:3684` | `crate::cbackend::runtime_prelude` | 改指 `crate::runtime::runtime_prelude` |
| `ir_to_c.rs:3688` | `crate::cbackend::time_prelude` | 同上 |
| `ir_to_c.rs:3692` | `crate::cbackend::native_runtime` | 同上 |
| `main.rs:749` | `henosis::llvm::compile` | 删（`HENOSIS_LLVM_DIRECT` 分支） |
| `main.rs:857` | `henosis::cbackend::compile` | 删（`HENOSIS_C_DIRECT` 分支） |

**注意**：`ir.rs` / `lower.rs` / `stdlib_types.rs` 里的 `cbackend::` 引用**全是注释**，只改文案。

### 勘误（2026-11-28，`rtstep1` 实地核对）

上面说「真依赖共 5 处」是**错的**。实际是 **17 处**——漏了 `llvm.rs` 的 12 处。

`llvm.rs` 依赖 `cbackend.rs` 的 4 个 `pub(crate)` 助手：

| 助手（`cbackend.rs`） | `llvm.rs` 里的用处 | 次数 |
|---|---|---|
| `unsupported_log_api`（:7564） | `Log.bind` / `Log.attach` 的报错文案 | 4 |
| `unescape_interpolation`（:7597） | 插值解转义 | 6 |
| `switch_binding_name`（:7716） | switch 绑定名 | 1 |
| `switch_arm_value`（:7748） | switch 分支值 | 2 |

**三个后果**：

1. 「改完后 `cbackend.rs` 就无人引用」这个说法**只对 `ir_to_c` 链成立**，对全 crate 不成立。
2. **第四步两个文件必须同一次提交删掉**——删一个留一个必然编译失败。
   所以第四步在 `cargo build` 层面**天然不可分割**，没有「先删一半试试」的余地。
3. 那 4 个助手是纯字符串/Node 处理工具（不用 `Backend` 状态、没有 `&self`），
   理论上可拆成独立小模块；但既然 `llvm.rs` 一起删，**不必拆**，直接同删。

## 四、`tests/` 的影响面（11 个文件、约 47 处）

> **历史快照**：这一节的 11 个文件名与处数都是删之前点的。今天 `tests/` 下是 24 个 `.rs`
> （后来陆续加了 `lower_coverage.rs` / `result_record_llvm.rs` / `wasm_target.rs` 等），
> 前两行的 `tests/cbackend.rs` / `tests/llvm.rs` 已整删。**照这一节去改测试会改错。**

| 文件 | 处数 | 处置 |
|---|---:|---|
| `tests/cbackend.rs` | 8 | **整删**（146 行） |
| `tests/llvm.rs` | 7 | **整删**（396 行） |
| `tests/native_parity.rs` | 19 | **改造成只走 CLI**（它已有 5 处用 `CARGO_BIN_EXE_henosis`） |
| `tests/ir_path_parity.rs` | 3 | **判据要重设计**（见下） |
| `tests/ir_to_llvm_coverage.rs` | 1 | 改指新 API 或删 |
| `tests/case_folding.rs` | 2 | 改指新 API |
| `tests/map_generic.rs` | 2 | 同上 |
| `tests/math_api.rs` | 2 | 同上 |
| `tests/record_params.rs` | 2 | 同上 |
| `tests/result_record.rs` | 2 | 同上 |
| `tests/stdlib_contract.rs` | 2 | 同上 |

## 五、`ir_path_parity` 是最大的设计问题

它的判据是：**两条 C 路径产物逐字节相同**（`cbackend` vs `ir_to_c`）。
旧路径删了，这个判据就失去意义——**没有第二份实现可以比了**。

三条可选路径：

| 方案 | 内容 | 代价 |
|---|---|---|
| A | **整删** `ir_path_parity.rs` | 损失「C 产物形状被双重验证」这个强判据 |
| B | 改造成「C 产物与解释器输出逐字节一致」 | 与 `native_parity` 重叠，但保留了那 38 个程序的清单 |
| C | 保留为**黄金快照**测试：把当前产物存成基线，以后逐字节比对 | 产物一变就要更新基线，维护成本高 |

**倾向 B**：`ir_path_parity` 的 `COVERED` 覆盖 38 个可编译程序（比 `native_parity` 的 22 个多），
改造成「与解释器输出一致」能保住这个更宽的覆盖面，而 `native_parity` 管三路对拍。

### 但实际推进时已经撞到了这个问题

`eb948c0`（`ir_to_c` 支持捕获闭包）暴露了这个判据的**根本缺陷**：

> `38-closure-capture` 无法进 `ir_path_parity` 的 `COVERED`——那条列表的定义就是
> 「两条路径产物逐字节相同」，而参照物 `cbackend` **拒绝捕获**。

也就是说：**当旧路径明确报错、新路径正确生成时，这个判据无法表达「新路径是对的」。**

`clocapture` 的处理是新增 `COVERED_MIR_ONLY`：断言「旧路径必须仍明确报错 + 新路径必须生成
 + 形状守卫」，运行期一致性交给 `.out` 与 `three-way`。这是对的做法，但它是一个**临时补丁**。

**退役后应该做的**：`COVERED_MIR_ONLY` 与 `COVERED` 合并成一份「新路径必须生成且与解释器一致」
的清单——那时候没有旧路径可报错，`MIR_ONLY` 这个名字就失去意义了。

> **✅ 已做**：`tests/ir_path_parity.rs` 里现在只有一份 `COVERED`（`COVERED_MIR_ONLY` 已并入），
> 判据统一为「C 产物运行输出 == 解释器」。本文提到的「38 个程序」「60 个程序」都是当时的快照，
> 现值以该文件里 `COVERED` 数组的实际长度为准，**不要从本文抄**。

### 一个更根本的认识

`ir_path_parity` 的绿**只证明「两条路径一致」，不证明「任意一条是对的」**。

实例：捕获闭包在两条 C 路径上**都**报错，所以这个测试一直是绿的——
而实际是「两条都不支持」，只有解释器和 `ir_to_llvm` 支持。

**真正的基准只有解释器。** 退役后 `ir_path_parity` 必须改成以解释器为准，
否则删掉旧路径只是把一个「双方一起缺」的问题变成「单方缺」，测试仍然绿。

## 六、顺序

**必须分四步，每步可独立回退**：

| 步 | 动作 | 判据 | 状态 |
|---|---|---|---|
| 1 | `ir_to_c` 改指 `runtime.rs`；`cbackend.rs` 保留但已无人用 | 全量 test 绿 | ✅ 已完成 |
| 2 | 删 `tests/cbackend.rs` / `tests/llvm.rs`；其余 9 个测试文件改指新 API | 全量 test 绿 | ✅ 已完成 |
| 3 | `ir_path_parity` 改造成「与解释器一致」（方案 B） | 全量 test 绿 + `three-way.ps1` 37/37 | ✅ 已完成（`6668706`，见 §六之二） |
| 4 | `main.rs` 删两个 `*_DIRECT` 分支；删 `cbackend.rs` + `llvm.rs` | 全量 test 绿，源码减 20000 行 | ✅ 已完成（`fbb2e99`） |

**第 4 步是不可逆的**（代码没了）。所以前三步必须都绿才走它——**如今它已经走过了**，
本表只作流程记录；要回退只能 revert 提交，不要在树里找「删一半」的中间态。

> 判据里的 `three-way.ps1` 37/37 是当时的口径，那个脚本与测试清单此后都变过；
> 现行判据是 `tests/ir_path_parity.rs`（C 产物运行输出 == 解释器）与 `tests/native_parity.rs`（三路对拍）。

## 六之二、第 3 步已完成的记录（2026-11-28）

`6668706` 把 `ir_path_parity` 的参照从旧路径改成了**解释器**：

| 原判据 | 新判据 |
|---|---|
| `ir_to_c` 产物 == `cbackend` 产物（逐字节） | 真实 CLI 构建产物运行结果 == `henosis::eval::run` |

**`normalize()` 三条规则全删了**，因为不再比 C 文本：

| 原规则 | 为什么删 |
|---|---|
| 临时符号重编号 | 不再比 C 文本；对 stdout 无意义 |
| 去行尾空白 | **会掩盖「输出行尾多了空格」** |
| 连续空行压成一行 | **会掩盖「多印/少印一个空行」** |

实证：60 个程序在**零规范化**下原始输出逐字节一致——保留规则反而是把判据改弱。

### 覆盖数字（本工作树实测，纠正了本文档早期的错误）

| | 程序数 |
|---|---|
| `ir_path_parity`（改造后） | **60**（38 样例 + 13 内联 + 9 跨语料） |
| `native_parity` | **22**（21 个三路对拍 + 1 个四优化级别） |
| 重叠 | **0**（按程序身份，两边源码完全不同） |

**所以不合并**——不是包含关系，合并只会丢覆盖。

> 早期本文档写的是「48 个」与「33 个」，两个数字都错。
> 33 大概是 `three-way.ps1` 当时的通过数，被误记成了 `native_parity` 的程序数。

### 这次改造顺带撞出的三个 C 后端缺口

扩展覆盖面到全语料后，发现了 `runnable` 之外的真实缺陷：

| 文件 | 现象 | 性质 |
|---|---|---|
| `examples/bench/light/01-fib.henosis` | `if n < 2 then n else fib(n-1)+fib(n-2)` 作尾表达式时 **else 整段丢掉**，`fib(10)` 印 `0` | **静默错值** |
| `examples/scenarios/algorithms/01-unite.henosis` | 能构建、退出码 0，但什么都不印 | 输出全丢 |
| `examples/scenarios/algorithms/02-primes.henosis` | `primes[count then count += 1] = i` 的 `then` 结果槽是 `hi_result` 当 `hi_int` 用 | 编译失败 |

**第一条是最危险的一类**：不报错、能编译、两个后端一起错。
它能活到现在，正是因为三层验证都没覆盖「表达式 if 在函数尾位置」这个形态。

## 七、风险

| 风险 | 缓解 |
|---|---|
| ~~某个测试其实依赖旧路径的特殊行为~~（已过：旧路径已删，测试全绿） | 第 2 步逐个改时，若某测试改完报错，**先查清是「测试该删」还是「新路径有缺口」** |
| `ir_path_parity` 的 38 个程序里有只有旧路径能过的 | 第 3 步改造时逐个跑，**过不了的单独列出**（✅ 已处理：改造后 60 个程序零规范化全过） |
| 删了之后想对比「产物形状变化」 | 第 4 步前先存一份旧产物基线到 `target/`（不进仓库），必要时人工比对（⚠️ 已过：第 4 步已执行，这份基线只在当时有用；今天要比对只能 revert 提交重建） |

## 八、这份计划的一个前提

**`native_parity` 只覆盖 22 个程序**（当时口径）。删掉 20000 行之前，
`ir_path_parity` 那 38 个程序的覆盖面是唯一的额外保险。
所以**第 3 步（改造 `ir_path_parity`）不能省**——它是删代码后的最后一道防线。

> **✅ 已执行**：第 3 步在 `6668706` 落地，第 4 步在 `fbb2e99` 落地。
> 上面两个数字（22 / 38）是**施工时**的口径；两边的 `COVERED` 清单此后都扩过，
> 现值以两个测试文件里的数组为准。