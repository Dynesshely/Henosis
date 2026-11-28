# L1 第三步施工计划：退役旧直译路径

> 2026-11-28 实地调研写成。前置条件已满足：默认路径已切到 MIR（`518b83b`），
> `native_parity` 双腿 33/33。

## 一、要删什么

| 文件 | 行数 | 处置 |
|---|---|---|
| `crates/henosis/src/llvm.rs` | **12010** | **整删**（只有 1 个 pub 接口 `compile`） |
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
`cbackend.rs` 现在只是同名转发。

所以退役动作是：

```
1. ir_to_c.rs:3684/3688/3692 从 crate::cbackend::* 改指 crate::runtime::*
2. 删掉 cbackend.rs 整个文件（8189 行）
3. 删掉 llvm.rs 整个文件（12010 行）
```

## 三、`src/` 的全部真依赖（实地核对，共 5 处）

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
| B | 改造成「C 产物与解释器输出逐字节一致」 | 与 `native_parity` 重叠，但保留了那 48 个程序的清单 |
| C | 保留为**黄金快照**测试：把当前产物存成基线，以后逐字节比对 | 产物一变就要更新基线，维护成本高 |

**倾向 B**：`ir_path_parity` 的 `COVERED` 已经覆盖 48 个可编译程序（比 `native_parity` 的 33 多），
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

### 一个更根本的认识

`ir_path_parity` 的绿**只证明「两条路径一致」，不证明「任意一条是对的」**。

实例：捕获闭包在两条 C 路径上**都**报错，所以这个测试一直是绿的——
而实际是「两条都不支持」，只有解释器和 `ir_to_llvm` 支持。

**真正的基准只有解释器。** 退役后 `ir_path_parity` 必须改成以解释器为准，
否则删掉旧路径只是把一个「双方一起缺」的问题变成「单方缺」，测试仍然绿。

## 六、顺序

**必须分四步，每步可独立回退**：

| 步 | 动作 | 判据 |
|---|---|---|
| 1 | `ir_to_c` 改指 `runtime.rs`；`cbackend.rs` 保留但已无人用 | 全量 test 绿 |
| 2 | 删 `tests/cbackend.rs` / `tests/llvm.rs`；其余 9 个测试文件改指新 API | 全量 test 绿 |
| 3 | `ir_path_parity` 改造成「与解释器一致」（方案 B） | 全量 test 绿 + `three-way.ps1` 37/37 |
| 4 | `main.rs` 删两个 `*_DIRECT` 分支；删 `cbackend.rs` + `llvm.rs` | 全量 test 绿，源码减 20000 行 |

**第 4 步是不可逆的**（代码没了）。所以前三步必须都绿才走它。

## 七、风险

| 风险 | 缓解 |
|---|---|
| 某个测试其实依赖旧路径的**特殊行为**（而非 API） | 第 2 步逐个改时，若某测试改完报错，**先查清是「测试该删」还是「新路径有缺口」** |
| `ir_path_parity` 的 48 个程序里有只有旧路径能过的 | 第 3 步改造时逐个跑，**过不了的单独列出** |
| 删了之后想对比「产物形状变化」 | 第 4 步前先存一份旧产物基线到 `target/`（不进仓库），必要时人工比对 |

## 八、这份计划的一个前提

**`native_parity` 只覆盖 33 个程序**。删掉 20000 行之前，
`ir_path_parity` 那 48 个程序的覆盖面是唯一的额外保险。
所以**第 3 步（改造 `ir_path_parity`）不能省**——它是删代码后的最后一道防线。