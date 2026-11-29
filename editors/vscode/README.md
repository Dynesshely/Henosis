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
| 推断类型 | **语言服务器**（hover / inlayHint） | 变量后灰字 + 状态栏显示光标处的类型；扩展只解析服务端 hover 里的「推断类型」行 |
| 类型定义 | **语言服务器**（typeDefinition） | 光标处表达式的类型声明在语言仓库里时，`F12` 跳到它（内建类型没有声明可跳，返回空） |
| 文档内高亮 | **语言服务器**（documentHighlight） | 光标停在符号上时高亮同文件的所有引用（含声明本身），VS Code 自动触发 |
| 格式化 | **语言服务器**（回退 CLI） | 服务端走 CST 管线；服务端不可用时回退 `henosis format --stdin` |
| 文件图标 | 扩展 | 派生自语言仓库 `assets/logo/`（唯一事实源） |

> **边界**：补全规则、诊断规则、语义分类、格式化规则都不在这个仓库里，扩展只做接线。
> 发现语言行为不对，请到[语言仓库](https://github.com/Dynesshely/Henosis)开 issue，不要在这里绕开 —— 绕开会产生第二套"事实"。

## 扩展只是绑定层

这个扩展**不含任何语言规则**。它只做四件事：

1. 启动语言服务器（`henosis lsp --stdio`）；
2. 原样透传 LSP（补全 / 诊断 / 语义高亮 / 悬停 / 定义 / 类型定义 / 文档内高亮 / 文档符号 / 服务端格式化）；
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
| Henosis: Run File | `henosis.runFile` | 在终端里跑 `<exe> run <当前文件>`（见「运行与构建」） |
| Henosis: Build File | `henosis.buildFile` | 构建到 `target/henosis-build/`，完成后可一键运行（见「运行与构建」） |
| Henosis: Run Tests | `henosis.runTests` | 对当前文件执行 `henosis test`，输出进独立通道 `Henosis Tests` |
| Henosis: Show Type at Cursor | `henosis.showTypeAtCursor` | 把光标处的完整 hover Markdown 开成只读虚拟文档（见「推断类型」） |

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
| `henosis.lsp.followActiveProject` | `true` | 切换项目时自动重解析工具链并按需重启语言服务器（见「切换项目」）；关闭后回到"只在激活时定位一次"。立即生效 |
| `henosis.inlayHints.enabled` | `true` | 变量 / 形参后的推断类型灰字（inlayHint）。关闭后客户端**不再发** `textDocument/inlayHint` 请求（不是先请求再过滤）。立即生效 |
| `henosis.statusBar.showType` | `true` | 状态栏显示光标处的推断类型（见「推断类型」）。关闭后不再发 `textDocument/hover` 请求。立即生效 |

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

## 运行与构建

| 命令 | id | 在终端里执行 |
|---|---|---|
| Henosis: Run File | `henosis.runFile` | `<exe> run <当前文件>` |
| Henosis: Build File | `henosis.buildFile` | `<exe> build <当前文件> --out <产物>` |
| Henosis: Run Tests | `henosis.runTests` | `<exe> test <当前文件>`（输出进独立通道 `Henosis Tests`） |

三条命令都只出现在命令面板的 `editorLangId == henosis` 下（`menus.commandPalette` 的 `when`）。

- **`<exe>` 是 `resolveToolchain` 的结果**（`HENOSIS_EXE` > `henosis.toml` > 设置 > `PATH`，见「可执行文件定位」），
  与语言服务器同一套定位；**不**直接拿 `henosis.executable` 拼命令。
- **终端复用**：同一目录复用一个名为 `Henosis` 的终端（`cwd` = 文件所在工作区根；没有工作区时用文件所在目录），
  跑多少次都不会堆出一排终端；终端被关掉后下次自动重建。
- **构建产物必须落在 `target/` 下**（语言仓库 AGENTS.md 第九条：绝不能落在仓库根）：
  - 有工作区：`<workspace>/target/henosis-build/<文件名去扩展名><平台后缀>`（Windows 为 `.exe`）；
  - 没有工作区：系统临时目录下的 `henosis-build/`；
  - 目录先 `mkdir -p` 建好。扩展只决定 `--out` 落在哪里，编译参数与语义都归可执行文件。
- **构建完成后**提示产物路径，并给一个「运行」按钮（在同一个终端里执行该产物）；
  180 秒内没看到产物只提示「请查看终端输出」，**不猜测**编译失败的原因。
- **没有活动 `.henosis` 文档**（或文档尚未保存）：只给一条信息提示，不报错、不启动终端。

> 「构建成功」的判据是**产物落地**（文件存在且 mtime 属于本次构建）。命令跑在终端里（这样编译告警你看得见），
> 扩展拿不到它的退出码，因此**不解析终端输出** —— 那不属于绑定层。

**测试**（`henosis.runTests`）与上面两条复用同一套参数组织：`activeDocument` / `resolveSettings` /
`ensureExecutable` / `workingDirectory` / `terminalCommand`，只有「输出去哪」不同：

- 只跑**当前文件**的 `test` / `property` / `snapshot` 块：`<exe> test <当前文件>`，cwd 与 Run / Build 相同；
- 跑在**子进程**里（不是终端）：这样才能拿到退出码与 CLI 的汇总行 `N passed, M failed`；
- stdout / stderr 全部进**独立输出通道 `Henosis Tests`**，**不混进** LSP 日志（`Henosis Language Server`）；
- 退出码 0 → 一条信息提示「测试通过（N passed, M failed）」；非 0 → 错误提示带退出码与汇总，
  按钮「查看输出」跳到通道；spawn 失败（ENOENT 等）只报一次，不重复报 close 的尾巴；
- 同一时间只跑一份：运行中再执行只提示「已经在运行」。

## 推断类型（状态栏 / 灰字 / 预览）

推断类型完全由语言服务器计算（hover 与 inlayHint 同源，见语言仓库 `check::type_at`），扩展只负责显示：

| 入口 | 行为 |
|---|---|
| 编辑器内灰字（inlayHint） | 无注解的绑定 / 形参后面显示 `: User`；已注解的不重复、推不出的不显示。由 `henosis.inlayHints.enabled` 控制 |
| 状态栏 | 光标处的推断类型，文案 `$(symbol-class) User`，**点击执行 `henosis.showTypeAtCursor`** |
| 命令 `henosis.showTypeAtCursor` | 把 hover 返回的**完整 Markdown** 开成只读虚拟文档（键盘可达） |

**状态栏的三个取舍**：

- **去抖 150ms**：跟随 `onDidChangeTextEditorSelection` / `onDidChangeActiveTextEditor`，
  连按方向键只在安静 150ms 后发**一次** `textDocument/hover`；请求发出后光标又动了，过期结果直接丢弃；
- **推不出类型就隐藏**：不显示「未知」，也不留上一处的旧类型；切到非 `.henosis` 文件立即隐藏；
- **关掉就不请求**：`henosis.statusBar.showType = false` 时连 hover 请求都不发（不是请求了再过滤），
  改设置立即生效、不需要重载窗口。

**「关掉就不请求」怎么做**（`henosis.inlayHints.enabled = false`）：`vscode-languageclient` 没有
「禁用某个能力」的公开开关 —— 服务端一声明 `inlayHintProvider`，库就会注册 provider 并把每次
`provideInlayHints` 转发成 JSON-RPC。唯一拦截点是 **middleware**：`clientOptions.middleware.provideInlayHints`
在开关关闭时**不调用 `next`**（`next` 才是发请求的那一步），直接返回空数组。开关在每次调用时重读，立即生效。

> ⚠️ **解析的是自己服务端的输出**：状态栏的类型是从 hover Markdown 里「推断类型：`X`」那一行提取的。
> 服务端改了这段 Markdown，提取就会**静默失效**——所以 `tools/ux-check/run-typeui.mjs` 用服务端的实际格式钉住它
> （负向实测：改坏正则，这条测试立刻转红）。要彻底摆脱这层解析，得让服务端返回结构化数据（需要改协议，不在本阶段）。

**预览为什么用虚拟文档**：`showInformationMessage` 有长度限制且代码块渲染差；untitled 文档可编辑、
会留脏标记。只读虚拟文档（`TextDocumentContentProvider` + `henosis-hover-type:` scheme）能原样显示完整
Markdown，又改不坏。

## 切换项目

`henosis.lsp.followActiveProject`（默认 `true`）：切换项目时自动重解析工具链。

- 观察 `onDidChangeActiveTextEditor` 与 `onDidOpenTextDocument`，只看**已保存**的 `.henosis` 文档；
- 用**该文档所在目录**向上找最近的 `henosis.toml` 重新解析（ADR 0029，与启动时同一套逻辑）；
- 解析出的可执行文件与当前运行的**不同** → **防抖 400ms** 后自动重启语言服务器，日志写一行
  `项目切换：可执行文件 <路径>（来源 <env/toml/setting/path>，henosis.toml：<路径>），重启语言服务器。`；
- 可执行文件**相同** → 什么都不做（在同一个项目里来回切文件不会重启）；
- 新项目的 `henosis.toml` **有错误** → **不重启**（继续用当前可用的服务器），只写日志 + 状态栏提示一次，
  同一份错误不重复提示；
- 关掉这一项就回到 0.3.0 的行为（只在激活时定位一次）；开关**立即生效**，不需要重载窗口；
- 重启后已打开的文档由 vscode-languageclient 重新 `didOpen`（它按 `documentSelector` 接管所有已打开文档），
  **诊断不会因为这次重启而丢失**。

## 能力查看与版本门禁

命令面板：**`Henosis: Server Capabilities`**（`henosis.showServerCapabilities`）。

它把语言服务器 `initialize` 的 result 渲染成一份 Markdown 文档（新标签页，**不弹模态框**）：

- `serverInfo.name` / `serverInfo.version`；
- 服务端 API 版本与扩展支持的上限；
- **实际运行的可执行文件**：路径、命中来源（env / toml / setting / path）、所用 `henosis.toml` 路径、是副本还是源文件、源构建时间、大小；
- 配置有问题时，多一节「工具链配置诊断」：**带行号**的错误与警告（ADR 0029）；
- 启动时间、是否降级、启动次数（含重启次数）、日志路径；
- 能力摘要表：按 `src/capabilities.ts` 的 `CAPABILITY_PROVIDERS` 顺序逐项列出（当前 13 项），**不在文档里再枚举一份**。
  每项的状态与细节都取自服务端 `initialize` 的声明：服务端还没声明的项（如 `referencesProvider` / `renameProvider`）如实显示「未声明」，扩展不补也不猜。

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
- 因此按 1s / 2s / 4s / 8s / 16s 退避重连（上限 30s），最多 10 次、累计满 5 分钟才降级；期间状态栏显示「重连中（n / m）」，**不弹错误框**。
- 任意一次稳定存活 60 秒即重置预算。
- 可执行文件被重建后，扩展会**自动重启**语言服务器，不需要重载窗口。
- 真的降级了：命令面板执行 **`Henosis: Restart Language Server`**。

**日志**（排查问题的第一站）：

- 输出通道 `Henosis Language Server`（命令面板：`Henosis: Show Language Server Log`）；
- 持久化副本：`%APPDATA%\Code\logs\<会话>\windowN\exthost\Dynesshely.vscode-henosis\henosis.log`
  —— 包含读到的配置、实际 spawn 的路径、崩溃时的退出码（含 hex）、存活时长、服务端 stderr 末 50 行。

**为什么从副本启动**（`henosis.lsp.copyExecutable`）：直接 spawn `target\debug\henosis.exe` 会让扩展锁住该文件，别的会话 `cargo build` 覆盖失败就会去结束进程。改为先复制到扩展存储目录再启动，源文件可自由重建；副本名带 mtime+size 指纹，源文件变化时自动重换。

> 实测（服务端运行期间）：`target\debug\henosis.exe` 可以被独占打开、改名、覆盖写入 —— 也就是说别的会话的 `cargo build` 不会再因为扩展锁文件而失败。只有在复制失败回退到源路径时才会短暂锁定，日志里会明确写出这一点。

## 状态栏

状态栏有**两个**状态项：

1. **常驻的服务器状态项**（本节主角）：只在当前活动编辑器是 `.henosis` 时出现（切到别的文件立即隐藏），
   让你不用开日志就能判断「扩展 / 语言服务器到底加载到哪一步了」。它只反映扩展自己知道的事实，
   不推断任何语言语义；
2. **光标处的推断类型项**（`$(symbol-class) User`，见「推断类型」）：只在能取到类型时出现，
   点击打开完整 hover 预览。

| 状态 | 文案 | 点击行为 |
|---|---|---|
| 启动中（正在拉起进程 / 等待 initialize） | `$(sync~spin) Henosis 启动中` | 重启语言服务器（`henosis.restartLanguageServer`） |
| 就绪 | `$(check) Henosis 就绪` | 打开服务端能力文档（`henosis.showServerCapabilities`） |
| 降级（服务器不可用 / 已放弃自动重连） | `$(warning) Henosis 已降级` | 重启语言服务器 |
| 设置里关掉了 `henosis.lsp.enabled` | `$(circle-slash) Henosis 已关闭` | 打开设置 `henosis.lsp.enabled` |
| 崩溃后的退避重连中 | `$(sync~spin) Henosis 重连中（n / m）` | 重启语言服务器 |

- **可见性**：监听 `onDidChangeActiveTextEditor` 与 `onDidOpenTextDocument`；窗口重新获得焦点时也会刷新一次。
- **不抖动**：状态变化就地改 `text` / `tooltip`，全扩展只创建一次 `StatusBarItem`，不会 dispose → create 循环。
- **tooltip**：可执行文件来源（env / toml / setting / path）、命中的 `henosis.toml` 路径、
  服务端 API 版本（含扩展支持上限）与已运行时长 —— 取数复用能力文档那一份快照逻辑，不另做一套推导。
- 状态推导在 `src/status.ts`（纯逻辑，不 import `vscode`），状态项归属 `src/statusBar.ts`，
  语言服务器客户端只通过 `StatusReporter` 上报阶段。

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
npm run check              # 类型检查 + 打包 + 全部离线校验（grammar / format / lsp / completion / describe / degradation / ux）
npm run check:grammar      # TextMate：96 条断言 + 15 项结构自检
npm run check:format       # 格式化：11 项（逐字节一致、幂等、CRLF、EPIPE…）
npm run check:lsp          # 语言服务器冒烟：35 项（含 7 类新语法语义 token 审计、对着真服务端逐项断言 initialize 的能力声明，
                           #   以及「hover 的推断类型行仍能被扩展的正则提取」这条跨端格式守卫）
npm run check:completion   # 补全回归：25 个场景（真实 stdio，包含式断言；全部为正式断言，无告警放行）
npm run check:describe     # describe 漂移：3 项（关键字 / 内建类型 / 类型别名）
npm run check:degradation  # 降级/重连/命令/能力/工具链定位：9 + 5 + 3 + 4 + 16 + 9 + 24 + 25 项
npm run check:words        # 词选中：21 项（连字符标识符、a - b 分开、数字 1-2 不合并…）
npm run check:tasks        # 运行 / 构建：22 项（产物落点、终端复用、「运行」按钮、无文档只提示…）
npm run check:follow       # 切换项目：12 项（该重启 / 不该重启 / 清单有错 / 关掉开关）
npm run check:status       # 状态栏状态项（真实重连路径）：11 项（command、tooltip、就绪后常驻）
npm run check:statusbar    # 状态栏控制器（纯离线）：19 项（可见性 / 四种状态 / 重连次数 / 不重建 item / tooltip）
npm run check:typeui       # 推断类型（纯离线）：41 项（markdown 提取 / 150ms 去抖 / inlayHint「关掉就不请求」/ 虚拟文档 / runTests）
npm run check:manifest     # 清单与文档：18 项（版本 / 命令 / when / 设置 / configurationDefaults / README / CHANGELOG）
npm run check:ux           # 上面 7 个 ux 校验一起跑
npm run package            # 打包 vsix
pwsh -NoProfile -File .\scripts\install-local.ps1   # 编译 + 打包 + 装默认 profile
```

这些脚本**不需要启动 VS Code**：语法用 `vscode-textmate` + `vscode-oniguruma` 离线分词；降级与重连路径用 `tools/degradation-check/vscode-stub` 跑真实的 bundle 产物；补全回归直接 spawn `henosis lsp --stdio` 走真实 JSON-RPC（`--exe` / `HENOSIS_EXE` 可指定可执行文件，默认 `target/debug/henosis(.exe)`）。

`check:completion` 的 25 个场景（**包含式断言**：服务端新增成员不算失败，缺了或退化了才失败）。
0.4.3 之前有 3 个场景带 `knownGap` 标记（服务端还没提供候选，只打 `WARN` 不计失败）；
服务端补上 'return' / 'break' / 表达式位置 'quote' 之后，标记已全部删除，25 个场景都是正式断言。

| 场景 | 断言 |
|---|---|
| `record Todo { id, title, done }` 后 `todo.` | 含 `id` / `title` / `done`，且不含关键字 |
| `Regex.` | 含 `compile` / `isMatch` / `replace` |
| `name.to(.` | 含 `upper` / `lower` / `title`，且不含 `hex` |
| `greet(` | 含命名实参 `name` / `punct`，且 insertText 以 `": "` 结尾 |
| `let a: int with ` | 含 6 个修饰器与 `32b` / `64b` |
| `import @std/` | 含 `core` / `web` / `text` |
| `pri` | 含 `print` |
| `let a = 1 th` | 含 `then ...`（表达式层 `then`） |
| `break wh` | 含 `when condition`（`break when`） |
| `com`（语句起始） | 含 `comptime` |
| `quo`（语句起始） | 含 `quote` |
| `Math.Constants.` / `Time.Constants.` | 含 `Pi` / `E` / `Iso8601` |
| `ret` / `bre` | 已知缺口：服务端没有 `return` / `break` 候选 |
| `let q = quo` | 已知缺口：表达式位置没有 `quote`（关键字补全只认语句起始） |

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
│   ├── client.ts                语言服务器生命周期（重连、静默、API 门禁、能力快照、状态上报）
│   ├── capabilities.ts          服务端能力快照 → Markdown（纯逻辑，不 import vscode）
│   ├── status.ts                状态栏状态模型：文案 / 点击 / tooltip（纯逻辑，不 import vscode）
│   ├── statusBar.ts             状态栏控制器：唯一的 StatusBarItem、可见性、就地更新
│   ├── toolchain.ts             向上找 henosis.toml + 解析优先级（ADR 0029，纯逻辑）
│   ├── toml.ts                  极简 TOML 解析器（只做语法，错误带行号）
│   ├── executableScan.ts        构建产物扫描与排序（纯逻辑，不 import vscode）
│   ├── tasks.ts                 运行 / 构建 / 测试命令（产物落点、终端池、等产物、独立测试通道）
│   ├── typeAtCursor.ts          状态栏推断类型（150ms 去抖）+ 只读虚拟文档预览
│   ├── follow.ts                切换项目时重解析工具链（防抖、该不该重启）
│   ├── supervisor.ts            重连策略（退避、计数、稳定窗口）—— 纯逻辑、可注入时钟
│   ├── serverCopy.ts            可执行文件副本（mtime+size 指纹）
│   ├── format.ts                CLI 格式化与可执行文件解析（不依赖 vscode）
│   ├── humanize.ts              时间 / 字节格式化
│   └── logger.ts                输出通道 + 持久化日志
├── tools/                       离线校验：grammar / format / lsp / completion / describe / degradation / ux（20 个脚本）
└── scripts/                     打包与本地安装
```

## 相关文档

- 语言仓库：[docs/ecosystem/](https://github.com/Dynesshely/Henosis/tree/main/docs/ecosystem) —— 语法、语义高亮、补全、LSP 契约
- 语法事实源：[docs/decisions/0004-syntax-baseline.md](https://github.com/Dynesshely/Henosis/blob/main/docs/decisions/0004-syntax-baseline.md)
- 标准库门面：[docs/stdlib/](https://github.com/Dynesshely/Henosis/tree/main/docs/stdlib)
