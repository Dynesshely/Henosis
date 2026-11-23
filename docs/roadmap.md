# 路线图与现状

> 本文是**单一事实源**：现在做到哪、还剩什么、下一步先做什么。
> 每完成一个里程碑就更新这里，而不是散落在各轮对话里。

## 现在能做什么

```powershell
# 解释执行
.\target\debug\henosis.exe run examples\runnable\10-classes.henosis

# 编译为原生可执行（C 后端）
.\target\debug\henosis.exe build examples\runnable\10-classes.henosis --out target\app.exe

# 编译为原生可执行（LLVM 后端）
.\target\debug\henosis.exe build examples\runnable\10-classes.henosis --emit-llvm target\app.ll --out target\app.exe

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
| M3 | 语义层（符号 / 名字 / 检查） | ✅ 子集 | [0006](decisions/0006-interpreter-plan.md) |
| M4 | 解释器 | ✅ 22 / 22 用例 | [0006](decisions/0006-interpreter-plan.md) |
| M5 | 标准库 14 模块 | ✅ 全部落地 | [0009](decisions/0009-stdlib-implementation.md) · [stdlib/](stdlib/README.md) |
| M6 | 惰性迭代器 | ✅ | [0017](decisions/0017-lazy-iter.md) |
| M7 | 模块系统（命名空间绑定文件结构） | ✅ | [0020](decisions/0020-cross-file-compilation.md) · [0021](decisions/0021-module-system.md) |
| M8 | property / snapshot 测试 | ✅ | [0018](decisions/0018-property-and-snapshot.md) |
| M9 | C 后端 | ✅ 10 / 22，输出逐字节一致 | [0016](decisions/0016-c-backend.md) |
| M10 | LLVM 后端 | ✅ 10 / 22，输出逐字节一致 | [0019](decisions/0019-llvm-backend.md) |
| M11 | LSP | ✅ 八类能力 | [ecosystem/](ecosystem/README.md) |
| M12 | 元编程（`comptime` / `macro`） | 🟡 `quote` / `comptime` / 语法宏（`$$...$$`）可用；语法树 API 未做 | [0026](decisions/0026-metaprogramming-stage-one.md) · [0027](decisions/0027-macro-expansion.md) |

## 规模

| 项 | 数量 |
|---|---|
| `.henosis` 示例 | 62（17 basic / 4 scenarios / 2 demos / 28 runnable / 8 bench / 1 network / 2 modules） |
| 可运行用例 | 28，全部有期望输出断言 |
| 测试 | 266 个 |
| Rust 源码 | 约 1.9 万行，26 个文件 |
| ADR | 27 份 |
| 标准库模块 | 14 个 |

## 三个后端的分工

```
             ┌── 解释器（语义权威）  26 / 26
源码 ────────┼── C 后端             20 / 26 ┐
             └── LLVM 后端          20 / 26 ┴ 输出与解释器逐字节一致
```

**逐字节一致由测试强制**，不是文档承诺：

- `tests/cbackend.rs`：`compiled_output_matches_interpreter` + `cbackend_coverage_baseline`
- `tests/llvm.rs`：`llvm_output_matches_interpreter` + `llvm_coverage_baseline`
- `tests/runnable.rs`：22 个可运行用例的期望输出

两个原生后端覆盖**完全相同**的 10 个用例：
`hello` `fib` `sum` `countdown` `enumerate` `records` `switch` `classes` `result` `interfaces`

## 剩余缺口（12 / 22）

| 类别 | 用例 | 缺什么 | 该不该做 |
|---|---|---|---|
| lambda / 闭包 / 链式 | 06 09 21 | 环境结构 + 函数指针，或全程序内联；链式内层方法需要按表达式类型分派 | **需要先设计运行时表示** |
| `Map` / 字符串列表 | 14 06 | 哈希或用线性查找委托；`hi_ilist` 只承载整数，字符串列表需独立表示 | **需要扩展类型系统** |
| 标准库 | 15–20 | 用 C 和 LLVM 各重写 Regex/Json/Time/Fs/Net/Log | **不做**：会得到两套独立实现 |
| `test` | 13 22 | 测试框架不进编译产物 | **不做**：这是正确行为 |

结论：**覆盖率扩张已经收口**。剩下的每一条都需要先做设计决策，而不是继续写代码。

## 下一步候选

| 选项 | 内容 | 前置 |
|---|---|---|
| A | lambda / Map 的运行时表示 | 先出 ADR |
| B | 元编程（`comptime` / `macro`） | 语法块从未实现 |
| C | 包管理（`<user>/<package>` + GitHub 托管） | 命名空间已稳定，见 [0021](decisions/0021-module-system.md) |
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
