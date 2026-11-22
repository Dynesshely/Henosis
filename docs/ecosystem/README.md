# 生态：编辑器支持

本目录面向**实现者**：另一个会话会据此开发 VS Code 扩展。文档只描述约定与事实，不描述编辑器插件的内部实现。

## 文档地图

| 文档 | 内容 | 读者 |
|---|---|---|
| [textmate.md](textmate.md) | 语法高亮（TextMate grammar）的 scope 设计与可用骨架 | 扩展作者 |
| [semantic-tokens.md](semantic-tokens.md) | 语义高亮：类型/修饰符映射 | 扩展作者 + LSP 实现者 |
| [completion.md](completion.md) | 智能补全：触发场景、来源、优先级、边界 | 扩展作者 + LSP 实现者 |
| [lsp.md](lsp.md) | 语言服务器契约：能力、消息、位置与诊断格式 | LSP 实现者 |
| [extension.md](extension.md) | 扩展骨架：package.json、激活、启动 LSP、发布 | 扩展作者 |
| [HANDOFF.md](HANDOFF.md) | **交接说明**：给新会话的单一入口（任务、必读、坑、验收） | 新会话 |

## 一条硬约束：扩展不实现语言逻辑

- 语言知识（token、符号、诊断）**只有一个来源**：`henosis` 可执行文件。
- 扩展负责三件事：**词法着色**（TextMate，纯正则）、**LSP 客户端**、**UI 入口**。
- 任何"语言规则"写进扩展的 TypeScript 代码都是错误——它会与本仓库漂移。

## 现状与依赖

| 依赖 | 状态 |
|---|---|
| `henosis format` | ✅ 已实现 |
| `henosis parse` / `symbols` / `resolve` / `check` / `stats` | ✅ 已实现（调试用，非稳定接口） |
| `henosis lsp --stdio` | ❌ **未实现**，契约见 [lsp.md](lsp.md) |
| `.henosis` 文件关联与图标 | ❌ 未提供 |

因此扩展的第一阶段可以**不依赖 LSP** 就能上线：

1. 阶段一：语言注册 + TextMate 语法 + 文件图标 + 格式化命令（调用 `henosis format --stdout`）。**零协议代码**。
2. 阶段二：等 `henosis lsp` 就绪后接入诊断、补全、语义高亮、跳转。

## 语言 id 与文件

| 项 | 值 |
|---|---|
| 语言 id | `henosis` |
| 扩展名 | `.henosis` |
| 配置文件名 | `henosis.toml`（预留，尚未定义） |
| 格式化命令 | `henosis format --stdout <file>` |

## 与语言本身的边界

- 语法事实源：[`docs/decisions/0004-syntax-baseline.md`](../decisions/0004-syntax-baseline.md)。
- 标准库门面：[`docs/stdlib/`](../stdlib/README.md)。
- 若文档与实现冲突，**以 corpus（`examples/`）与 0004 为准**，并把冲突报回本仓库，不要在扩展里绕开。
