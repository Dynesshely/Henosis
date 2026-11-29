# 架构总览

面向读者的入口：这是什么东西、为什么这么设计、代码怎么组织、哪些还没做。

## 一句话

**Henosis** 是一门把「标准库」当作语言本体来设计的编程语言——通用能力全部内置，而不是交给第三方生态。

## 设计原则

| 原则 | 含义 | 落点 |
|---|---|---|
| 标准库即语言本体 | 安装 SDK 即覆盖主流场景 | 标准库分三层：`core` / `std` / `extra` |
| 链式 + 声明式为主 | 表达"要什么"而不是"怎么做" | `a.b().c()`、`\|>`、`record` / `view` |
| 数据与处理分离 | 复制/移动只属于数据，处理没有 | `record` 可克隆；函数是不可变代码对象 |
| 可机器验证 | 语法要能被工具稳定解析 | 强制格式化、无分号、结构化诊断 |

## 当前状态

| 层 | 状态 |
|---|---|
| 语法设计 | 基线已定（`0004`），开放项见 `open-questions.md` |
| 示例 corpus | 61 个 `.henosis`：17 basic / 4 scenarios / 2 demos / **27 runnable** / 8 bench / 1 network / 2 modules |
| 词法器 | ✅ 无损词法，含反引号、kebab、原始字符串、最长匹配 |
| 解析器 | ✅ 语句 + 表达式（Pratt），四项兜底计数全为 0 |
| 格式化器 | ✅ 行级三遍对齐，幂等 |
| 语义层 | ✅ 符号收集、名字解析、实参数目、成员访问、`?` 传播、命名空间校验 |
| 解释器 | ✅ **28 / 28 可运行用例** |，语义权威（[0006](decisions/0006-interpreter-plan.md)） |
| C 后端 | ✅ **20 / 26**，输出与解释器逐字节一致（[0016](decisions/0016-c-backend.md)） |
| LLVM 后端 | ✅ **20 / 26**，输出与解释器逐字节一致（[0019](decisions/0019-llvm-backend.md)） |
| 标准库 | ✅ **14 个模块**全部落地（[stdlib/](stdlib/README.md)） |
| LSP | ✅ 诊断 / 语义高亮 / 格式化 / 补全 / 悬停（含推断类型）/ 推断类型灰字 / 跳转（含类型定义）/ 文档内高亮 / 折叠 / 修复 |
| 模块系统 | ✅ 命名空间绑定文件结构，`import` / `using`（[0021](decisions/0021-module-system.md)） |
| 测试 | **268 个**，源码约 1.8 万行 |
## 仓库结构

```
Cargo.toml               workspace
crates/henosis/          单 crate：前端 + 解释器 + 双后端 + LSP
  src/lexer.rs           词法：无损 token 流
  src/parser.rs          解析：Node 树 + 四项兜底计数
  src/fmt.rs             格式化：声明组 / 字段组 / 注释列
  src/symbols.rs         符号收集与名字解析
  src/cst.rs             无损 CST（含 trivia，往返可验证）
  src/lint.rs            编辑器诊断聚合
  src/lsp.rs             LSP 服务（stdio JSON-RPC）
  src/json.rs            最小 JSON（LSP 用）
  src/check.rs           检查骨架（实参数目 + 成员访问 + ? 传播）
  src/value.rs           运行时值（近似模型，见 0006）
  src/eval.rs            树遍历解释器 + 标准库内建
  src/iter.rs            惰性迭代器（源 + 步骤链，见 0017）
  src/cbackend.rs        C 后端（+ cbackend_runtime.c）
  src/llvm.rs            LLVM IR 后端（见 0019）
  src/modules.rs         模块解析、命名空间、依赖图（见 0020/0021）
  src/fs.rs   net.rs  process.rs  log.rs  time.rs    标准库 std 层
  src/semantic.rs        语义高亮的 token 分类
  src/completion.rs      补全候选
  src/scan.rs            引号感知的扫描工具
  tests/corpus.rs        corpus 测试（示例即规范）
  tests/runnable.rs      26 个可运行用例的期望输出
  tests/cbackend.rs      C 后端一致性 + 覆盖率基线
  tests/llvm.rs          LLVM 后端一致性 + 覆盖率基线
examples/                语法样本与场景示例
docs/decisions/          架构决策记录（ADR）
scripts/cargo.ps1        构建封装（本机 MSVC 环境适配）
scripts/bench.ps1        后端耗时对照（见 0025）
examples/bench/          微基准（light 三后端可比，heavy 只比原生）
```

## 前端管线

```
源码 ──lexer──▶ Token 流（含空白/注释，可无损拼回）
                   │
                   ├──parser──▶ Node 树（kind / 区间 / text / 子节点）
                   │
                   └──fmt─────▶ 对齐后的源码（按行，不依赖 AST）
```

三层各自的关键约束：

**词法**：所有 token 的原文拼接必须等于源文件（`lex_roundtrip` 测试）。反引号是词法逃逸；`x-1` 是一个标识符，`x - 1` 是减法；`1...9` 不能被吃成 `1.` + `..`。

**解析**：`Node { kind, start, end, text, children }`，`start/end` 指向剔除空白后的 token 下标。解析失败时**回退为不透明区间**并计数——兜底保证 corpus 不红，计数保证覆盖率不会悄悄退化。

**格式化**：三遍处理（声明组 → 字段组 → 注释列），完全行级。规则本身是"列对齐"，不需要 AST；这也是它能在解析器完成之前就先跑起来的原因。

## 命令行

| 命令 | 作用 |
|---|---|
| `henosis format [--check\|--write\|--stdout] <路径>` | 按 `0004` 的对齐规则格式化 |
| `henosis lex <文件>` | 打印 token 流 |
| `henosis parse [--fallbacks] <文件>` | 打印语法树 / 兜底语句 |
| `henosis symbols <文件>` | 符号表（含重复定义检查） |
| `henosis resolve <文件>` | 名字解析结果与新统计 |
| `henosis check <文件>` | 检查（实参数目、成员访问、`?` 传播） |
| `henosis cst <文件>` | 打印无损 CST |
| `henosis modules <文件>` | 打印模块依赖图与命名空间 |
| `henosis stats <路径>` | 汇总四项兜底、解析计数与错误数 |
| `henosis run <文件>` | 解释执行（支持多模块） |
| `henosis build <文件> [--out <exe>]` | 编译为原生可执行（C 后端） |
| `henosis build <文件> --emit-llvm <ll> --out <exe>` | 编译为原生可执行（LLVM 后端） |
| `henosis test [--update] [路径...]` | 跑 `test` / `property` / `snapshot` 块 |
| `henosis lint <路径>` | 诊断汇总（编辑器用） |
| `henosis lsp --stdio` | 启动语言服务器 |
## 三条执行路径

同一份源码有三种执行方式，**输出必须逐字节一致**——这是后端的唯一真理标准。

```
             ┌── 解释器（语义权威）
源码 ────────┼── C 后端    → clang → 可执行
             └── LLVM 后端 → clang → 可执行
```

| 路径 | 定位 | 覆盖 |
|---|---|---|
| 解释器 | 语义定义 | 28 / 28 |
| C 后端 | 证明「语义可移植」 | 20 / 26 |
| LLVM 后端 | 优化路线 | 20 / 26 |

两个原生后端覆盖**完全相同的 20 个用例**，输出逐字节一致。剩余 6 个全部依赖标准库运行时（见 [0023](decisions/0023-native-value-model.md)）。
剩余缺口集中在 lambda / Map / 标准库——属于运行时特性而非语义核心。

验收由 `tests/cbackend.rs` 与 `tests/llvm.rs` 强制：编译产物输出必须与解释器逐字节相同，且覆盖率有基线守卫。

## 示例即规范

没有单独的语法规范文本。"是什么"由 corpus 表达，"为什么"由 ADR 记录。任何语法改动必须让 corpus 继续全绿。

`crates/henosis/tests/corpus.rs` 的 **16 条测试**对应这一约定，覆盖：文件存在、词法往返、格式化幂等与稳定、内容保持、corpus 即格式化结果、解析零诊断、解析有产出、四项兜底为 0、类型/声明/`for` 头部全部解析、无重复定义、名字解析快照、CST 往返无损。

工程方法（歧义消解、兜底计数、基线）见 [engineering-notes.md](engineering-notes.md)。

## 决策记录

| 编号 | 内容 |
|---|---|
| [0001](decisions/0001-codename-henosis.md) | 项目代号：Henosis |
| [0002](decisions/0002-tech-stack.md) | 技术栈与工程边界（Rust + LLVM + 自研绑定生成器） |
| [0003](decisions/0003-core-model.md) | 核心模型：继承/复制/命名/数值/字符串 |
| [0004](decisions/0004-syntax-baseline.md) | 语法基线：类型、控制流、格式化规则 |
| [0005](decisions/0005-frontend-plan.md) | 前端计划与各里程碑结论 |
| [0006](decisions/0006-interpreter-plan.md) | 解释器计划与求值模型 |
| [0007](decisions/0007-lossless-cst.md) | 无损 CST：不变量、字节偏移、重排缩进 |
| [0008](decisions/0008-module-resolution.md) | 模块解析规则与限制 |
| [0009](decisions/0009-stdlib-implementation.md) | 标准库落地进度 |
| [0010](decisions/0010-regex-and-json.md) | 正则与 JSON 的落地与取舍 |
| [0011](decisions/0011-datetime-as-record.md) | DateTime 的表示与理由 |
| [0012](decisions/0012-stdlib-std-layer.md) | std 层落地 |
| [0013](decisions/0013-network.md) | 网络层的取舍 |
| [0014](decisions/0014-raw-strings.md) | 原始字符串语法 |
| [0015](decisions/0015-log.md) | 日志模块 |
| [0016](decisions/0016-c-backend.md) | C 后端：覆盖范围与验收 |
| [0017](decisions/0017-lazy-iter.md) | 惰性迭代器：源 + 步骤链 |
| [0018](decisions/0018-property-and-snapshot.md) | 属性测试与快照测试 |
| [0019](decisions/0019-llvm-backend.md) | LLVM 后端：直接生成 IR 文本 |
| [0020](decisions/0020-cross-file-compilation.md) | 跨文件编译：依赖图 + 拓扑序合并 |
| [0021](decisions/0021-module-system.md) | 模块系统：命名空间绑定文件结构 |

## 已知限制

- 字符串插值 `{expr}` 在词法层属于 `Str` token，由使用者按 `{` 切分；没有独立的片段节点。
- 语法树（`Node`）不含空白与注释；无损 CST 由 `src/cst.rs` 单独提供，格式化重排缩进时用 CST。
- `switch` 模式已结构化为 `NodeKind::Pattern`，但部分修饰器组合仍退化为原文区间。
- `x-1` 的延迟消歧只在词法层按"名称"处理，尚未实现真正的两遍消歧。
- `->` 不是二元运算符（仅出现在类型位置与 `view` 的列声明里）。
- 类型检查目前只覆盖实参数目、成员访问与 `?` 传播；完整的类型系统尚未开始。
- 错误恢复策略只有跳过节与诊断，没有自动修复。

## 构建与验证

```powershell
pwsh -NoProfile -File .\scripts\cargo.ps1 test
pwsh -NoProfile -File .\scripts\cargo.ps1 run -- format --check examples
pwsh -NoProfile -File .\scripts\cargo.ps1 run -- parse examples\scenarios\01-web-api.henosis
```

构建封装存在的原因见 [dev-environment.md](dev-environment.md)（本机 MSVC 工具集不完整）。
