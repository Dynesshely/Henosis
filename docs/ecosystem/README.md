# 生态：编辑器支持

本目录面向**实现者**：描述编辑器支持的全部约定与事实。扩展本身在 `editors/vscode/`，与 CLI 同仓演进；
`package.json` 当前版本 **0.4.3**，vsix 由本仓库的 `.github/workflows/vscode-extension.yml` 打包，
不存在独立的发布仓库。

## 文档地图

| 文档 | 内容 | 读者 |
|---|---|---|
| [textmate.md](textmate.md) | 语法高亮（TextMate grammar）的 scope 设计与可用骨架 | 扩展作者 |
| [semantic-tokens.md](semantic-tokens.md) | 语义高亮：类型/修饰符映射 | 扩展作者 + LSP 实现者 |
| [completion.md](completion.md) | 智能补全：触发场景、来源、优先级、边界 | 扩展作者 + LSP 实现者 |
| [lsp.md](lsp.md) | 语言服务器契约：能力、消息、位置与诊断格式 | LSP 实现者 |
| [extension.md](extension.md) | 扩展结构：package.json、激活、启动 LSP、发布（已落地为 0.4.3） | 扩展作者 |
| [HANDOFF.md](HANDOFF.md) | **实现记录**：VS Code 扩展第一阶段的交接与踩坑（历史文档） | 扩展维护者 |

## 一条硬约束：扩展不实现语言逻辑

- 语言知识（token、符号、诊断）**只有一个来源**：`henosis` 可执行文件。
- 扩展负责三件事：**词法着色**（TextMate，纯正则）、**LSP 客户端**、**UI 入口**。
- 任何"语言规则"写进扩展的 TypeScript 代码都是错误——它会与本仓库漂移。

## 现状与依赖

| 依赖 | 状态 |
|---|---|
| `henosis format`（含 `--stdin` / `--reindent`） | ✅ 已实现 |
| `henosis lint` / `parse` / `symbols` / `check` / `stats` | ✅ 已实现（`lint` 稳定，其余调试用） |
| `henosis lsp --stdio`（补全 / 诊断 / 语义高亮 / 符号 / 悬停 / 定义 / 格式化） | ✅ 已实现，契约见 [lsp.md](lsp.md) |
| `henosis describe --json` | ✅ 已实现（关键字 / 类型 / 别名 / 运算符 / 修饰器清单） |
| `.henosis` 文件关联与图标 | ✅ 已提供（`editors/vscode`） |

两个阶段都已完成：

1. 阶段一（无协议）：语言注册 + TextMate 语法 + 图标 + 格式化命令。
2. 阶段二（LSP）：补全、诊断、语义高亮、符号、悬停、定义、服务端格式化；服务端不可用时回退 CLI 格式化。

扩展侧现在只做绑定：可执行文件定位（ADR 0029）、进程生命周期、能力展示、UI 入口。
语言清单由 `henosis describe --json` 提供，`tools/describe-drift` 守护语法高亮表不落后。

## 语言 id 与文件

| 项 | 值 |
|---|---|
| 语言 id | `henosis` |
| 扩展名 | `.henosis` |
| 配置文件名 | `henosis.toml`（已定义，见 [ADR 0029](../decisions/0029-toolchain-config.md)） |
| 格式化命令 | `henosis format --stdin`（编辑器）/ `format --check`（CI） |

## 与语言本身的边界

- 语法事实源：[`docs/decisions/0004-syntax-baseline.md`](../decisions/0004-syntax-baseline.md)。
- 标准库门面：[`docs/stdlib/`](../stdlib/README.md)。
- 若文档与实现冲突，**以 corpus（`examples/`）与 0004 为准**，并把冲突报回本仓库，不要在扩展里绕开。