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
| M3 | 语义层（符号 / 名字 / 检查 / 重载决议） | ✅ 子集 | [0006](decisions/0006-interpreter-plan.md) |
| M4 | 解释器 | ✅ 22 / 22 用例 | [0006](decisions/0006-interpreter-plan.md) |
| M5 | 标准库 14 模块 | ✅ 全部落地 | [0009](decisions/0009-stdlib-implementation.md) · [stdlib/](stdlib/README.md) |
| M6 | 惰性迭代器 | ✅ | [0017](decisions/0017-lazy-iter.md) |
| M7 | 模块系统（命名空间绑定文件结构） | ✅ | [0020](decisions/0020-cross-file-compilation.md) · [0021](decisions/0021-module-system.md) |
| M8 | property / snapshot 测试 | ✅ | [0018](decisions/0018-property-and-snapshot.md) |
| M9 | C 后端 | ✅ 30 / 30，输出逐字节一致 | [0016](decisions/0016-c-backend.md) |
| M10 | LLVM 后端 | ✅ 30 / 30，输出逐字节一致 | [0019](decisions/0019-llvm-backend.md) |
| M11 | LSP | ✅ 八类能力 | [ecosystem/](ecosystem/README.md) |
| M12 | 元编程（`comptime` / `macro`） | 🟡 `quote` / `comptime` / 语法宏（`$...$`）三路可用；语法树 API 未做 | [0026](decisions/0026-metaprogramming-stage-one.md) · [0027](decisions/0027-macro-expansion.md) |

## 规模

| 项 | 数量 |
|---|---|
| `.henosis` 示例 | 64（17 basic / 5 scenarios / 2 demos / 29 runnable / 8 bench / 1 network / 2 modules） |
| 可运行用例 | 29，全部有期望输出断言 |
| 测试 | 268 个（库）+ 34 个集成用例 |
| Rust 源码 | 约 1.9 万行，26 个文件 |
| ADR | 27 份 |
| 标准库模块 | 14 个 |

## 三个后端的分工

```
             ┌── 解释器（语义权威）  29 / 29
源码 ────────┼── C 后端             29 / 29 ┐
             └── LLVM 后端          29 / 29 ┴ 输出与解释器逐字节一致
```

**逐字节一致由测试强制**，不是文档承诺：

- `tests/cbackend.rs`：`compiled_output_matches_interpreter` + `cbackend_coverage_baseline`
- `tests/llvm.rs`：`llvm_output_matches_interpreter` + `llvm_coverage_baseline`
- `tests/runnable.rs`：22 个可运行用例的期望输出
- `tests/native_parity.rs`：本轮新补的表达力回归（连字符标识符、顶层变量被函数引用、
  表达式 `if`、`break` / `continue`、`return` 语句、LLVM 下标读写与同名局部变量），
  同样三路逐字节比

`examples/scenarios/algorithms/02-primes.henosis`（容量 10,000,010 的两个整数列表）现在
**三路都跑通且输出逐字节一致**；它不在 `examples/runnable` 的计数里，属于场景示例。

两个原生后端覆盖**完全相同**的 30 个用例（即 `examples/runnable` 全部）：
`hello` `fib` `sum` `countdown` `enumerate` `collections` `records` `switch` `lambdas` `classes`
`result` `interfaces` `tests` `maps` `iter` `property` `fill` `alias` `slist` `maps-null` `cells` `stdlib` `fs` `log` `time` `regex-json` `raw-strings` `overloads` `metaprogramming` `macros`

## 剩余缺口（0 / 29）

`examples/runnable` 的 30 个用例现在**三路全通**，两个原生后端不再有「语法上不支持」的用例。
元编程这块（`quote` / `comptime` / 语法宏）在 30/30 里已经可用，细节见 [0026](decisions/0026-metaprogramming-stage-one.md)。

仍存在的**非用例级**缺口（不影响 30/30，但值得排期）：

> 2026-11-24 起，标准库缺口由 `crates/henosis/tests/stdlib_contract.rs` 的 17 条 `#[ignore]` 契约钉住；
> 已完成 9 条（Time/Duration/Text/Map），剩 8 条（Log 4、Net 2、IANA 时区 2）。

| 类别 | 缺什么 |
|---|---|
| 顶层 `return` | 函数外的 `return` 三路未对齐：解释器把返回值当输出、C 明确报错、LLVM 落成 `ret i32 0` |
| `return` 的边缘形状 | 非 void 函数的裸 `return`：解释器给 Unit、原生后端补零值；`comptime` / 宏体块中间的 `return` 原生后端明确报错 |
| 块尾无值 | `comptime { let x = 1 }` 这类块尾不产生值，后端明确报错 |
| 类字段名 / union 别名 | 未参与标识符编码（记录字段已覆盖） |
| `Unit` 作为值 | `(print("x") then 5)` 这类左侧为 Unit 的表达式在原生后端不可用 |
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