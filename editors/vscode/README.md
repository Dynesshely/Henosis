# Henosis for VS Code

<p align="center">
  <img src="icons/henosis-banner.png" alt="Henosis — the standard library is the language" width="720">
</p>

<p align="center">
  Henosis 语言的 VS Code 支持：语法高亮、上下文感知补全、诊断、语义高亮、跳转与格式化。<br>
  语言知识全部来自 <a href="https://github.com/Dynesshely/Henosis"><code>henosis</code></a> 可执行文件 —— 扩展本身 <strong>不实现任何语言逻辑</strong>。
</p>

---

## 能力一览

| 能力 | 实现者 | 说明 |
|---|---|---|
| 语法高亮 | TextMate（正则） | 41 个 scope，打开文件即生效，不依赖语言服务器 |
| 语言配置 | 扩展 | `//` 与 `/* */` 注释、括号自动闭合、续行缩进、区域折叠 |
| 补全 | **语言服务器** | 上下文感知：成员、前置点闭集、命名实参、修饰器、import 段、record 字段、局部/形参/模块符号、标准库成员与内建函数 |
| 诊断 | **语言服务器** | 解析与 lint 问题，走 VS Code 原生 Problems 面板 |
| 语义高亮 | **语言服务器** | 在 TextMate 之上细化 `function / method / property / parameter / enumMember / decorator / namespace` |
| 悬停 / 定义 / 文档符号 | **语言服务器** | `F12`、`Ctrl+Shift+O` 可用 |
| 格式化 | **语言服务器**（回退 CLI） | 服务端走 CST 管线；服务端不可用时回退 `henosis format --stdin` |
| 文件图标 | 扩展 | 派生自语言仓库 `assets/logo/`（唯一事实源） |

> **边界**：补全规则、诊断规则、语义分类、格式化规则都不在这个仓库里，扩展只做接线。
> 发现语言行为不对，请到[语言仓库](https://github.com/Dynesshely/Henosis)开 issue，不要在这里绕开 —— 绕开会产生第二套"事实"。

## 扩展只是绑定层

这个扩展**不含任何语言规则**。它只做四件事：

1. 启动语言服务器（`henosis lsp --stdio`）；
2. 原样透传 LSP（补全 / 诊断 / 语义高亮 / 悬停 / 定义 / 文档符号 / 服务端格式化）；
3. 提供 UI 入口（命令、输出通道、状态栏、能力文档）；
4. 定位 `henosis` 可执行文件（环境变量 / `henosis.toml` / 设置 / `PATH`）。

| 能力 | 谁实现 | 扩展里有没有第二套实现 |
|---|---|---|
| 补全 | `henosis` 可执行文件 | 没有：不注册 middleware，不改 `kind` / `detail` / `insertText`，不自行追加 `triggerCharacters` |
| 诊断 | `henosis` 可执行文件 | 没有：只把服务端推送的诊断交给 VS Code |
| 格式化 | `henosis` 可执行文件 | 没有：服务端不可用时回退 `henosis format --stdin`，调的还是同一个可执行文件 |
| 语义高亮 | `henosis` 可执行文件 | 没有：不追加 legend、不改 token |
| 语法着色 | TextMate（正则） | **唯一**允许的正则层：`syntaxes/henosis.tmLanguage.json` |

判据很简单：**如果某条语言行为只能在扩展里改，那它一定放错了地方** —— 请改语言仓库。
服务端能力变化由 `npm run check:completion`（补全回归）与 API 版本门禁自动发现，而不是靠人肉发现"编辑器里的补全坏了"。

## 命令

| 命令 | id | 作用 |
|---|---|---|
| Henosis: Format File | `henosis.formatFile` | 整篇格式化：LSP 可用走服务端，否则 CLI |
| Henosis: Show Language Server Log | `henosis.showLanguageServerLog` | 打开输出通道 |
| Henosis: Restart Language Server | `henosis.restartLanguageServer` | 清零重连预算并立即重连（不需重载窗口） |
| Henosis: Server Capabilities | `henosis.showServerCapabilities` | 打开能力文档（见下文） |
| Henosis: Select Executable | `henosis.selectExecutable` | 扫描构建产物并写工作区设置（见下文） |

## 前置条件：需要 `henosis` 可执行文件

扩展不打包二进制（体积与平台矩阵都不可控）。先在语言仓库构建：

```powershell
pwsh -NoProfile -File .\scripts\cargo.ps1 build
# 产物：target\debug\henosis.exe
```

然后二选一：

1. 把它加进 `PATH`；
2. 或设置 `henosis.executable` 指向它（推荐）。

## 安装

**方式 A：装 vsix**

```powershell
npm run package        # 产出 dist\vscode-henosis.vsix
code --install-extension dist\vscode-henosis.vsix --force
```

**方式 B：开发调试（F5）** —— 用 VS Code 打开 `editors/vscode`，按 `F5` 启动 Extension Development Host。

**工作区设置**（`.vscode/settings.json`）：

```jsonc
{
  "henosis.executable": "${workspaceFolder}\\target\\debug\\henosis.exe"
}
```

> VS Code **不会**替扩展设置展开变量：`${workspaceFolder}` 与 `${env:NAME}` 由扩展自己展开；解析不出来的占位符会原样出现在报错里，便于定位。

## 配置项

| 配置 | 默认 | 说明 |
|---|---|---|
| `henosis.executable` | `henosis` | 可执行文件路径、相对工作区根的路径，或 `PATH` 上的命令名。**优先级低于** `HENOSIS_EXE` 与最近的 `henosis.toml`（见「可执行文件定位（ADR 0029）」） |
| `henosis.formatOnSave` | `false` | 保存时格式化。与 `editor.formatOnSave` 不双跑：后者为 true 时本项不再触发 |
| `henosis.format.reindent` | `false` | 完整重排版（重排缩进与运算符空格）。**会改变既有风格**，corpus 文件默认不参与；改后需重载 |
| `henosis.lsp.enabled` | `true` | 关闭后回到"仅语法高亮 + CLI 格式化" |
| `henosis.lsp.copyExecutable` | `true` | 先把 exe 复制到扩展存储目录再启动（见下文"为什么从副本启动"） |
| `henosis.lsp.trace` | `off` | LSP 协议日志（`off / messages / verbose`），立即生效 |

## 补全能补什么

补全由语言服务器计算，扩展只透传。几个代表性场景：

| 光标位置 | 期望结果 |
|---|---|
| `todo.`（`todo: Todo`） | 该 record 的字段与方法；`prv_` 成员在类型体外不出现 |
| `Regex.` / `Integer.` / `List.` | 标准库门面成员（由 `docs/stdlib` 函数表生成，含静态与实例） |
| `name.to(.` | 闭合选项集：`upper / lower / title`（不混入 `hex / list`） |
| `greet(` | 命名实参 `name: ` / `punct: `，已写的标签不重复 |
| `let a: int with ` | `positive-only / signed / unsigned / 32b / 64b` 等 |
| `import @std/` | 顶层段；`@std/core/` → `io` |
| `pri` | 内建函数 `print`（`write` 同理） |

两处刻意的取舍：

- **空前缀只给局部变量与形参**，不倾倒整库候选，避免一敲空格就弹出几百项；
- 名字大小写折叠只对函数生效（`getName` ↔ `GetName`），字段与类型不折叠。

## 格式化

- 服务端可用：走 `textDocument/formatting`（CST 管线，比 CLI 的 `format --stdout` 更强）；
- 服务端不可用：回退 `henosis format --stdin`（写 stdin、读 stdout，不落临时文件）；
- 两种模式下送给格式化器的文本都先统一成 **LF**，写回时按文档原 EOL 还原，CRLF 文件不会被静默改写；
- 失败（超时 / 非 0 退出 / 输出为空）一律**保留原文**并提示，不会写坏文件。

**关于 `reindent`**：默认关闭。开启后会在常规格式化前做 `normalize_spacing` + `reindent`，对乱写的代码效果显著，但对齐策略与 corpus 现有风格不同（实测 42 个示例里 18 个会被改动），所以不设为默认。

## 能力查看与版本门禁

命令面板：**`Henosis: Server Capabilities`**（`henosis.showServerCapabilities`）。

它把语言服务器 `initialize` 的 result 渲染成一份 Markdown 文档（新标签页，**不弹模态框**）：

- `serverInfo.name` / `serverInfo.version`；
- 服务端 API 版本与扩展支持的上限；
- **实际运行的可执行文件**：路径、命中来源（env / toml / setting / path）、所用 `henosis.toml` 路径、是副本还是源文件、源构建时间、大小；
- 配置有问题时，多一节「工具链配置诊断」：**带行号**的错误与警告（ADR 0029）；
- 启动时间、是否降级、启动次数（含重启次数）、日志路径；
- 能力摘要表：`completionProvider`（`triggerCharacters`、`resolveProvider`）、`semanticTokensProvider`（full / range / delta）、`documentFormattingProvider`、`documentSymbolProvider`、`hoverProvider`、`definitionProvider`、`diagnosticProvider`。

还没就绪时它输出「语言服务器未就绪」+ 当前日志路径，**不会抛错**（这正是最需要这份文档的时刻）。

**服务端 API 版本门禁（只警告、不阻断）**

约定：服务端在 `initializeResult.capabilities.experimental.henosis.api` 里给一个整数，扩展内置 `SUPPORTED_SERVER_API = 1`。

| 情况 | 行为 |
|---|---|
| 服务端 > 上限 | 日志写一条 + 弹一次警告「服务端 API vN 高于扩展支持的 vM，部分功能可能不可用；请升级扩展」，按钮「查看能力」跳到上面的文档 |
| 每周期次数 | **每个故障周期之内只提示一次**（周期边界：手动重启 / 稳定存活 60 秒 / 激活） |
| 服务端 = 上限 / 低于 / 字段缺失 / 类型不对（如字符串） | **完全不提示**（缺失按 v1 处理） |

无论提不提示，扩展都**不改变**任何行为：服务端返回什么就用什么。这条可以离线校验：假服务端的 `initializeResult` 就是注入点（`tools/degradation-check/lib.mjs` 的 `plan.initializeResult`）。

## 可执行文件定位（ADR 0029）

实现分两层，都可离线单测：`src/toolchain.ts`（查找 + 解析 `henosis.toml`）与 `src/toml.ts`（只做语法）。

**怎么找**：从**入口文件所在目录**向上逐级查找 `henosis.toml`，取**最近的一个**。

- 编辑器里「入口文件」= 当前活动 `.henosis` 文档所在目录；没有活动文档时退化为工作区根；
- 找不到就用默认值，**静默、不报错**；
- 不做多文件合并（一份项目一个清单）。

**优先级**（先到先得，不合并）：

| # | 来源 | 规则 |
|---|---|---|
| 1 | 环境变量 `HENOSIS_EXE` | 绝对路径，或相对**工作区根**的路径；**文件存在才用** |
| 2 | 最近的 `henosis.toml` 的 `[toolchain].executable` | 相对路径**相对 henosis.toml 所在目录**解析（不是工作区根） |
| 3 | 设置 `henosis.executable` | 展开 `${workspaceFolder}` / `${env:NAME}` 后按路径解析；相对路径以工作区根为基准 |
| 4 | `PATH` 上的 `henosis` | 命中后返回绝对路径（于是文件监视生效：重建即自动重启） |
| 5 | 都没有 | 保留命令名 `henosis`，交给 spawn 报 ENOENT（错误信息里能直接看到） |

**读哪些键**：`[toolchain].executable` 与 `[project].entry`（后者暂未使用，留给后续命令）。
`[build]` / `lint` / `format` / `dependencies` 是预留段，键**一律忽略、不报错**；其它未知段同样忽略。

**错误处理**（与 CLI 一致，故意「吵」）：

| 情况 | 行为 |
|---|---|
| 文件不存在 | 用默认值，静默 |
| TOML 语法错误 | **报错并指出行号**，弹一条错误 + 写日志，**不回退**设置 / `PATH`，语言服务器**不启动**（修好后执行 `Henosis: Restart Language Server`） |
| 未知的键 | 警告（写日志），继续 |
| 未知的段 | 忽略（视为预留段） |
| `executable` 指向不存在 | 报错并说明**尝试过的绝对路径**，同样不回退 |

> Windows 路径请用**单引号字面字符串**或正斜杠：`executable = 'C:\tools\henosis.exe'`。
> TOML 的基本字符串（双引号）会把 `\` 当转义，`\U` 之类会直接报语法错误 —— 这是 ADR 0029 要的行为，不是扩展的怪脾气。

命中来源（`env` / `toml` / `setting` / `path` / `default`）与**所用 `henosis.toml` 的路径**会写进输出通道、持久化日志与能力文档（含「工具链配置诊断」小节），「到底跑的是哪一个、为什么」不用猜。

**命令 `Henosis: Select Executable`**（`henosis.selectExecutable`）

- 候选：`target/debug`、`target/release`，以及每个 `target-` 前缀目录（`target-lead` / `target-isolated` …）下的 `debug` / `release` 里的 `henosis` / `henosis.exe`，再加上当前**生效**的那个（可能来自 `henosis.toml` / `HENOSIS_EXE` / 设置 / `PATH`）；
- QuickPick：label = 相对工作区根的路径，description = 构建时间 + 大小（当前生效的那个带「当前生效」），detail = 绝对路径；**按构建时间倒序**，最新的排最上；
- 选中后写**工作区**设置 `henosis.executable`（工作区内用相对路径，工作区外用绝对路径），随后照常走既有的「配置已修改，需要重载窗口」提示；
- 一个候选都没有时只给一条信息提示，**不报错**。

## 语言服务器：状态、日志、重连

- 语言服务器进程退出属于**可恢复事件** —— 这个仓库会被别的会话反复重建 `henosis.exe`，运行中的进程被杀是常态。
- 因此按 1s / 2s / 4s / 8s / 16s 退避重连（上限 30s），最多 10 次、累计满 5 分钟才降级；期间只在状态栏显示"重连中"，**不弹错误框**。
- 任意一次稳定存活 60 秒即重置预算。
- 可执行文件被重建后，扩展会**自动重启**语言服务器，不需要重载窗口。
- 真的降级了：命令面板执行 **`Henosis: Restart Language Server`**。

**日志**（排查问题的第一站）：

- 输出通道 `Henosis Language Server`（命令面板：`Henosis: Show Language Server Log`）；
- 持久化副本：`%APPDATA%\Code\logs\<会话>\windowN\exthost\Dynesshely.vscode-henosis\henosis.log`
  —— 包含读到的配置、实际 spawn 的路径、崩溃时的退出码（含 hex）、存活时长、服务端 stderr 末 50 行。

**为什么从副本启动**（`henosis.lsp.copyExecutable`）：直接 spawn `target\debug\henosis.exe` 会让扩展锁住该文件，别的会话 `cargo build` 覆盖失败就会去结束进程。改为先复制到扩展存储目录再启动，源文件可自由重建；副本名带 mtime+size 指纹，源文件变化时自动重换。

> 实测（服务端运行期间）：`target\debug\henosis.exe` 可以被独占打开、改名、覆盖写入 —— 也就是说别的会话的 `cargo build` 不会再因为扩展锁文件而失败。只有在复制失败回退到源路径时才会短暂锁定，日志里会明确写出这一点。

## 故障排查

| 现象 | 先看什么 |
|---|---|
| 没有高亮 | 语言是否为 Henosis（状态栏右下角）；扩展是否已在当前 profile 启用 |
| 没有补全 / 诊断 | 日志里是否有"语言服务器已就绪"；`henosis.executable` 是否指向真实文件 |
| 补全内容像是旧版本 | 日志里"已准备服务端副本"那行括号内的**源构建时间**；对照 `target\debug\henosis.exe` 的时间戳 |
| 语言仓库已修好，编辑器里还报错 | 大概率 `target\debug\henosis.exe` 没重建：本仓库多会话并行时，各会话会用自己的 `CARGO_TARGET_DIR`（`target-isolated` / `target-lead`），`target\debug` 可能停留在旧版本。用默认 target 重建一次，或把 `henosis.executable` 指向那一份 |
| 保存时格式化没反应 | `henosis.formatOnSave` 与 `editor.formatOnSave` 的关系；日志里的失败原因 |
| 补全 / 诊断突然全没了 | 先看有没有「henosis.toml 配置有误」的弹窗或日志（语法错误**不会**回退默认值，语言服务器会拒绝启动）；修好后执行 `Henosis: Restart Language Server` |
| 用的不是我以为的那个 henosis | 输出通道第一行 `[client] 可执行文件：… ← <来源>（henosis.toml：…）`；或执行 `Henosis: Server Capabilities` |

## 开发与校验

```powershell
npm run check              # 类型检查 + 打包 + 全部离线校验（grammar / format / lsp / completion / degradation）
npm run check:grammar      # TextMate：76 条断言 + 14 项结构自检
npm run check:format       # 格式化：11 项（逐字节一致、幂等、CRLF、EPIPE…）
npm run check:lsp          # 语言服务器冒烟：10 项
npm run check:completion   # 补全回归：7 个场景（真实 stdio，包含式断言）
npm run check:degradation  # 降级/重连/命令/能力/工具链定位：9 + 5 + 3 + 4 + 16 + 9 + 24 + 25 项
npm run package            # 打包 vsix
pwsh -NoProfile -File .\scripts\install-local.ps1   # 编译 + 打包 + 装默认 profile
```

这些脚本**不需要启动 VS Code**：语法用 `vscode-textmate` + `vscode-oniguruma` 离线分词；降级与重连路径用 `tools/degradation-check/vscode-stub` 跑真实的 bundle 产物；补全回归直接 spawn `henosis lsp --stdio` 走真实 JSON-RPC（`--exe` / `HENOSIS_EXE` 可指定可执行文件，默认 `target/debug/henosis(.exe)`）。

`check:completion` 的 7 个场景（**包含式断言**：服务端新增成员不算失败，缺了或退化了才失败）：

| 场景 | 断言 |
|---|---|
| `record Todo { id, title, done }` 后 `todo.` | 含 `id` / `title` / `done`，且不含关键字 |
| `Regex.` | 含 `compile` / `isMatch` / `replace` |
| `name.to(.` | 含 `upper` / `lower` / `title`，且不含 `hex` |
| `greet(` | 含命名实参 `name` / `punct`，且 insertText 以 `": "` 结尾 |
| `let a: int with ` | 含 6 个修饰器与 `32b` / `64b` |
| `import @std/` | 含 `core` / `web` / `text` |
| `pri` | 含 `print` |

## 已知限制

- **TextMate 无法区分语义上同形的构造**：`Attack =>`（switch 分支）与 `x =>`（lambda）都是普通标识符，交给语义高亮；
- **没有类型推导**：`xs.map(...).` 这类表达式结果的成员只能猜；继承与泛型成员不参与补全；
- **格式化以语言为准**：`reindent` 默认关闭，因为对齐策略与 corpus 尚未统一；
- **`Result.` 暂无成员**：`docs/stdlib` 里 Result 是 union，没有函数表 —— 补全不臆造；
- 语言仓库处于活跃开发，**服务端能力会变**：扩展只接线，不做兼容性兜底；变化由 `npm run check:completion` 与 API 版本门禁自动发现。
- `henosis.toml` 按 [ADR 0029](https://github.com/Dynesshely/Henosis/blob/main/docs/decisions/0029-toolchain-config.md) 实现：`[toolchain].executable` 已定；`[project].entry` 会被读出但**暂未使用**；预留段（`[build]` / `[lint]` / `[format]` / `[dependencies]`）整段忽略。

## 目录结构

```text
editors/vscode/
├── package.json                 扩展清单（命令 / 配置 / 语言与语法贡献）
├── language-configuration.json  括号、注释、缩进、折叠
├── syntaxes/henosis.tmLanguage.json
├── icons/                       语言图标（light/dark）、市场图标、横幅
├── src/
│   ├── extension.ts             激活、命令、格式化归属切换、配置
│   ├── client.ts                语言服务器生命周期（重连、静默、API 门禁、能力快照）
│   ├── capabilities.ts          服务端能力快照 → Markdown（纯逻辑，不 import vscode）
│   ├── toolchain.ts             向上找 henosis.toml + 解析优先级（ADR 0029，纯逻辑）
│   ├── toml.ts                  极简 TOML 解析器（只做语法，错误带行号）
│   ├── executableScan.ts        构建产物扫描与排序（纯逻辑，不 import vscode）
│   ├── supervisor.ts            重连策略（退避、计数、稳定窗口）—— 纯逻辑、可注入时钟
│   ├── serverCopy.ts            可执行文件副本（mtime+size 指纹）
│   ├── format.ts                CLI 格式化与可执行文件解析（不依赖 vscode）
│   ├── humanize.ts              时间 / 字节格式化
│   └── logger.ts                输出通道 + 持久化日志
├── tools/                       离线校验：grammar / format / lsp / completion / degradation（内含 8 个脚本）
└── scripts/                     打包与本地安装
```

## 相关文档

- 语言仓库：[docs/ecosystem/](https://github.com/Dynesshely/Henosis/tree/main/docs/ecosystem) —— 语法、语义高亮、补全、LSP 契约
- 语法事实源：[docs/decisions/0004-syntax-baseline.md](https://github.com/Dynesshely/Henosis/blob/main/docs/decisions/0004-syntax-baseline.md)
- 标准库门面：[docs/stdlib/](https://github.com/Dynesshely/Henosis/tree/main/docs/stdlib)
