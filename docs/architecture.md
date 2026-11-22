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
| 语法设计 | 基线已定（`0004`），仍有少量开放项（`open-questions.md`） |
| 示例 corpus | 21 个 `.henosis`：17 基础 / 3 场景 / 1 专题 |
| 词法器 | ✅ 无损词法，含反引号、kebab、最长匹配 |
| 解析器 | ✅ 语句 + 表达式（Pratt），三项兜底计数全为 0 |
| 格式化器 | ✅ 行级三遍对齐，幂等 |
| 语义层 | 部分：符号收集、名字解析、实参数目、成员访问、`?` 传播 |
| 解释器 | ✅ 子集可运行（表达式 / 控制流 / 函数 / print），见 [0006](decisions/0006-interpreter-plan.md) |
| 后端 | ❌ 未开始 |

## 仓库结构

```
Cargo.toml               workspace
crates/henosis/          前端原型（单 crate，后续可拆）
  src/lexer.rs           词法：无损 token 流
  src/parser.rs          解析：Node 树 + 三项兜底计数
  src/fmt.rs             格式化：声明组 / 字段组 / 注释列
  src/symbols.rs         符号收集与名字解析
  src/cst.rs             无损 CST（含 trivia，往返可验证）
  src/lint.rs            编辑器诊断聚合
  src/lsp.rs             LSP 服务（stdio JSON-RPC）
  src/json.rs            最小 JSON（LSP 用）
  src/check.rs           检查骨架（实参数目 + 成员访问 + ? 传播）
  src/value.rs           运行时值（近似模型，见 0006）
  src/eval.rs            树遍历解释器
  src/scan.rs            引号感知的扫描工具
  tests/corpus.rs        corpus 测试（示例即规范）
examples/                语法样本与场景示例
docs/decisions/          架构决策记录（ADR）
scripts/cargo.ps1        构建封装（本机 MSVC 环境适配）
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
| `henosis stats <路径>` | 汇总四项兜底、解析计数与错误数 |
| `henosis run <文件>` | 运行程序（解释器子集） |

## 示例即规范

没有单独的语法规范文本。"是什么"由 corpus 表达，"为什么"由 ADR 记录。任何语法改动必须让 corpus 继续全绿。

`crates/henosis/tests/corpus.rs` 的 10 条测试对应这一约定：文件存在、词法往返、格式化幂等、内容保持、corpus 即格式化结果、解析零诊断、解析有产出、三项兜底为 0。

工程方法（歧义消解、兜底计数、基线）见 [engineering-notes.md](engineering-notes.md)。

## 决策记录

| 编号 | 内容 |
|---|---|
| [0001](decisions/0001-codename-henosis.md) | 项目代号：Henosis |
| [0002](decisions/0002-tech-stack.md) | 技术栈与工程边界（Rust + LLVM + 自研绑定生成器） |
| [0003](decisions/0003-core-model.md) | 核心模型：继承/复制/命名/数值/字符串 |
| [0004](decisions/0004-syntax-baseline.md) | 语法基线：类型、控制流、格式化规则 |
| [0005](decisions/0005-frontend-plan.md) | 前端计划与各里程碑结论 |

## 已知限制

- 字符串插值 `{expr}` 仍是 `Str` token 的一部分，未拆成片段。
- 语法树**不含空白与注释**（不是无损 CST）；格式化因此按行而非按树。
- 类型注解与 `switch` 模式保留为原文区间，未结构化。
- `x-1` 的延迟消歧只在词法层按"名称"处理，尚未实现真正的两遍消歧。
- `->` 不是二元运算符（仅出现在类型位置与 `view` 的列声明里）。
- 没有名字解析、类型检查、错误恢复策略（只有跳过与诊断）。

## 构建与验证

```powershell
pwsh -NoProfile -File .\scripts\cargo.ps1 test
pwsh -NoProfile -File .\scripts\cargo.ps1 run -- format --check examples
pwsh -NoProfile -File .\scripts\cargo.ps1 run -- parse examples\scenarios\01-web-api.henosis
```

构建封装存在的原因见 [dev-environment.md](dev-environment.md)（本机 MSVC 工具集不完整）。
