# Changelog

## 0.4.3

对齐语言侧近期语法（0028 的 `then` 序列 / 连字符标识符 / `filled with` /
`break when` / 可读数字 / `quote`·`comptime`·`$$...$$` / `Math.Constants.Pi`）的编辑器支持：
TextMate 补 3 处漏染，语义高亮与补全各加一套审计。**服务端缺口只记录、不在本仓库修**（`crates/` 不属于扩展）。

### 修复（TextMate）

- **可读数字字面量 `` `10,000,010` `` 整段是 `constant.numeric`**：此前反引号一律按
  `string.unquoted.backtick` 处理，数字没有任何数字着色，`` `1,000,000` `` 与 `` `10,000,010` ``
  看起来和 `` `type` `` 一样。现在反引号内整段匹配 `\d[\d,_]*` 形态时整体染 `constant.numeric`，
  定界符仍保留反引号 scope；不会被切成 `10` + `,000`，而 `x-1` 这类非数字逃逸不受影响。
- **`$$twice(3)$$` 整段落在 `meta.macro-call`**：此前 `$$...$$` 与宏名完全没有 scope。
  新增 `#macro-call`（begin/end 都是 `$$`）：定界符 `punctuation.definition.macro.begin/end`、
  宏名 `entity.name.function.macro`，括号与实参也带 macro scope。
- **`Math.Constants.Pi` 的 `Constants` 不再是「变量成员」**：`.Constants.` 这一截单独染
  `entity.name.namespace`；`Pi` / `Iso8601` 仍是 `variable.other.member`（TextMate 判断不了
  哪个成员是常量，宁可不猜）。普通成员如 `Math.pi` 完全不受影响。

### 审计结论（本来就正确，这次用断言钉住）

- 表达式层的 `then` 与 `if … then` 同 scope：`keyword.control`；
- `get-primes` / `is-composite` / `x-1` 整段一个标识符，真正的减法 `a - b` 仍是运算符；
- `filled` / `with` 都是 `keyword.other.contextual`，`break` / `when` / `return` 都是 `keyword.control`；
- `quote { … }` / `comptime { … }` 的关键字是 `storage.type.meta`。

### 测试

- `tools/grammar-check`：79 → **96 条断言**、14 → **15 项结构自检**（新增 `#macro-call` 的
  定界符与顺序断言），7 类语法逐条钉住 scope；`tools/grammar-check/report.md` 同步重新生成。
- `tools/lsp-smoke`：10 → **12 项**。新增合成文档（7 类语法各一处）走 `semanticTokens/full`：
  `then` / `filled` / `with` / `break` / `when` / `quote` / `comptime` 必须是 `keyword`，
  连字符标识符不被拆开，`Constants` / `Pi` / `Iso8601` 是 `property`（不是 `variable`），
  宏名是 `function`，反引号数字不被标成 `variable`。
- `tools/lsp-smoke`：**26 项**（此前 15 项），补上「真服务端的 `initialize` 只断言过 3 项」这个盲区。
  能力名单**不在脚本里手写第二份**：期望项派生自 `src/capabilities.ts` 的 `CAPABILITY_PROVIDERS`，
  键集合再与 `crates/henosis/src/lsp.rs` 的声明双向对账（源码有而返回缺 / 返回有而源码无都算红），
  `experimental.henosis.api` 与 `textDocumentSync` 也一并钉住；
  `completionProvider` / `semanticTokensProvider` / `codeActionProvider` / `signatureHelpProvider` 断言形状，
  其余 Provider 断言 `=== true`；`diagnosticProvider` / `referencesProvider` / `renameProvider`
  显式登记为「服务端暂不声明」并打印 SKIP（服务端真声明了会提示把登记项删掉）。
  **负向实测**（两次，都恢复后复跑 26/26）：① 临时副本里从 `crates/henosis/src/lsp.rs` 删掉
  `foldingRangeProvider` 声明再构建 → 24/26，`1.`（键集合对不上）与 `1h`（未声明）变红；
  ② 不动源码，只把真服务端返回里的该键改掉一个字符 → 同样 24/26。
- `tools/completion-smoke`：16 → **25 个场景**，新增表达式 `then`、`break when`、`comptime`、
  `quote`、`Math.Constants.` / `Time.Constants.` 前缀。

### 服务端缺口已全部补齐（原 6 条，现已转成正式断言）

语言侧在同一天补齐了这 6 条，`knownGap` 逃生口已删除：

| 位置 | 修前 | 修后 |
|---|---|---|
| `return 42` / 裸 `return` / `assert` | `variable` / `function` | `keyword` |
| `Math` / `Time` 接收者 | `variable` | `type` + `defaultLibrary` |
| `Constants` / `Pi` / `Iso8601` | `property` + 无修饰符 | `property` + `static` + `readonly` + `defaultLibrary` |
| `macro twice(...)` 的声明名 | `function` + 无修饰符 | `function` + `declaration` + `definition` |
| 补全 `ret` / `bre` | 0 候选 | `return` / `break` / `continue` 候选 |
| 补全 `let q = quo` | 0 候选 | 表达式位置给 `quote` / `comptime` |

## 0.4.2
### 修复

- `[henosis]` 增加 `editor.wordSeparators`（去掉 `-`）：此前 `get-primes` 这类连字符标识符在
  「更改所有匹配项」里只识别到 `primes`。语言层的 `wordPattern` 本来是对的，是 VS Code 的词分隔符
  默认把 `-` 当分隔符；语言级覆盖只影响 `.henosis` 文件。

### 说明

- 若你的窗口仍按旧分隔符工作，改完后需要重载窗口。


## 0.4.1

状态栏从「事件驱动的临时提示」改成**常驻状态项**，但只在 `.henosis` 文件里出现 ——
开发者一眼就能看到扩展 / 语言服务器是否加载完毕。定位不变：扩展仍然只是绑定层，
状态只来自「扩展自己知道的事实」（服务器是否就绪、是否降级、配置来源、API 版本），
不推断任何语言语义。

### 变化

- **常驻状态栏状态项**（全扩展只有**一个** item，状态变化就地改 `text` / `command` / `tooltip`，
  不 dispose → create，底栏不会闪烁）：

  | 状态 | 文案 | 点击行为 |
  |---|---|---|
  | 启动中 | `$(sync~spin) Henosis 启动中` | `henosis.restartLanguageServer` |
  | 就绪 | `$(check) Henosis 就绪` | `henosis.showServerCapabilities` |
  | 降级（服务器不可用 / 放弃重连） | `$(warning) Henosis 已降级` | `henosis.restartLanguageServer` |
  | 设置里关掉 `henosis.lsp.enabled` | `$(circle-slash) Henosis 已关闭` | 打开设置 `henosis.lsp.enabled` |
  | 重连中 | `$(sync~spin) Henosis 重连中（n / m）` | `henosis.restartLanguageServer` |

- **可见性**：只在当前活动编辑器是 `henosis` 语言时显示，切到别的文件立即隐藏；
  监听 `onDidChangeActiveTextEditor`、`onDidOpenTextDocument`，以及窗口重新获得焦点
  （`onDidChangeWindowState`）时刷新。
- **tooltip**：可执行文件来源（env / toml / setting / path）+ 命中的 `henosis.toml` 路径 +
  服务端 API 版本（含扩展支持上限）+ 已运行时长。取数复用 `capabilities.ts` 的同一份快照
  （`readServerApi` / `describeExecutableSource` / `currentCapabilitySnapshot`），
  **没有第二套状态推导**。
- **去掉 0.4.0 的「就绪闪 2 秒」**：常驻项已经在同一位置说清就绪，两套状态只会互相顶掉。
  删除 `READY_FLASH_MS` / `describeStatusTooltip` 与 client 内的 `StatusBarItem` 归属。
- **统一控制器**：`client.ts` 不再持有状态项，改为通过 `StatusReporter` 上报阶段；
  UI 归 `src/statusBar.ts`，文案 / 点击行为归纯逻辑的 `src/status.ts`（不 import `vscode`）。
- 启动重试次数用尽（放弃启动）时也切到「已降级」—— 0.4.0 里这种情况只会停在「重连中」后静默。
- 不新增设置、不改 `package.json` 的 commands 列表（复用 `henosis.restartLanguageServer` /
  `henosis.showServerCapabilities` 与内置的 `workbench.action.openSettings`）。

### 测试

- 新增 `tools/ux-check/run-statusbar.mjs`（19 项）：活动编辑器切换 / 打开文档 / 窗口焦点三条
  可见性路径，四种状态的 `text` 与 `command` 对应关系，重连中带次数，tooltip 含来源、
  `henosis.toml` 路径、API 版本与固定时钟下的运行时长，`createStatusBarItem` 只调用一次，
  dispose 后事件不再改动状态项。
- `vscode-stub` 补 `window.onDidChangeWindowState` / `window.state`（非函数 listener 直接抛错，
  不比真实 VS Code 宽松）。
- `run-status.mjs` 保留全部既有断言，只把「就绪 2 秒后收起」改成「2 秒后仍可见且文案为
  `$(check) Henosis 就绪`」（行为按需求变更，不是削弱）。
- `run-manifest.mjs` 版本号与 CHANGELOG 断言升到 0.4.1，并新增 README「状态栏」小节与
  `check:statusbar` 接线两条断言（共 18 项）。

### 验证

- `npm run check` 全绿；`npm run package` 产出 `dist/vscode-henosis.vsix`。

## 0.4.0

定位不变：**扩展只是绑定层** —— 补全 / 诊断 / 格式化 / 语义高亮 100% 来自 `henosis` 可执行文件，
TextMate 仍然只是语法着色。本次五个改动都落在「编辑器体验」这一层：连字符标识符的词选中、
两条把 CLI 原样跑起来的命令、切项目自动重解析工具链、可点击的状态栏、语言级编辑器默认值。

### 新增

- **命令 `Henosis: Run File`（`henosis.runFile`）/ `Henosis: Build File`（`henosis.buildFile`）**：
  在终端里执行 `<exe> run <当前文件>` 与 `<exe> build <当前文件> --out <产物>`。
  `<exe>` 来自 `resolveToolchain`（与语言服务器同一套 ADR 0029 定位），**不是**直接读设置；
  同一目录复用名为 `Henosis` 的终端（`cwd` = 工作区根，无工作区时用文件所在目录）；
  产物固定落在 `<workspace>/target/henosis-build/<stem><平台后缀>`（无工作区时系统临时目录），
  目录先 `mkdir -p`；构建完成后提示产物路径并提供「运行」按钮；
  没有活动 `.henosis` 文档（或文档未保存）时只给信息提示，不报错、不起终端。
  两条命令在命令面板里只在 `editorLangId == henosis` 时出现。
- **设置 `henosis.lsp.followActiveProject`（默认 `true`）**：切换项目时用新文档所在目录重新解析工具链。
  可执行文件不同 → 400ms 防抖后自动重启语言服务器（日志写「项目切换」+ 新来源 + 新 `henosis.toml` 路径）；
  相同 → 不重启；新项目的 `henosis.toml` 有错误 → 不重启（沿用当前可用的服务器），
  只写日志 + 状态栏提示一次。改动**立即生效**，无需重载窗口。
- **状态栏状态项可点击**：重连中的状态项点击执行 `henosis.restartLanguageServer`；
  tooltip 写明当前可执行文件来源（env / toml / setting / path）与命中的 `henosis.toml` 路径；
  就绪瞬间显示 2 秒 `$(check) Henosis`（点击 → `henosis.showServerCapabilities`），随后自动收起 —— 就绪不做常驻占位。
- **`configurationDefaults` 的 `[henosis]` 补齐编辑器默认值**：`editor.insertSpaces: true`、
  `editor.tabSize: 4`（与格式化器 reindent 的 4 空格一致）、`editor.detectIndentation: false`
  （避免打开 2 空格的旧文件后缩进与格式化打架），保留 `editor.semanticHighlighting.enabled: true`；
  **不**默认打开 `editor.formatOnSave`（那是用户自己的选择）。VS Code 的 defaults 不覆盖用户显式设置。
- **词选中支持连字符标识符**：`language-configuration.json` 的 `wordPattern` 现在让
  `foo-bar` / `x-1` / `_tmp-2` 整体成一个词（与 `lexer.rs:294-297` 的「连字符后紧跟字母 / 数字 / 下划线才并入」一致），
  `a - b`（两侧有空格）仍然分别选中；数字 `1-2` **不**合并成整体 —— 词法器里它是
  `Number(1)` + `Punct(-)` + `Number(2)`，选词跟着词法走。

### 变化

- 状态栏「就绪」不再一声不响：就绪瞬间有 2 秒 `$(check) Henosis`（可点击），之后照旧收起。
- `LspLaunchOptions` 增加 `tomlPath`：状态栏 tooltip、能力文档与跟随项目共用同一份定位结果。
- `resolveToolchain` 的结果现在同时喂给：语言服务器、CLI 格式化、运行 / 构建命令、跟随项目 —— 仍是**一处实现**。

### 测试

- 新增 `tools/ux-check/run-words.mjs`（21 项）：直接读 `language-configuration.json` 的正则做分词断言 ——
  `foo-bar` / `parent-count` / `x-1` / `_tmp-2` / `a-b-c` / `preferred-binary-format` 整体，
  `a - b` 与 `1-2` 分开，`1.5` 仍是整体，`foo-` / `a--b` 不并入，另含双击位置（`wordAt`）语义。
- 新增 `tools/ux-check/run-tasks.mjs`（22 项）：产物路径（工作区 → `target/henosis-build/`，无工作区 → 临时目录，
  非 Windows 无后缀、绝不落仓库根）、命令行引号与 PowerShell `&` 调用运算符、终端复用（1 个终端、cwd 正确、
  两次 `sendText`）、构建提示带「运行」按钮且点击后在同一终端执行产物、无活动文档 / 未保存文档只提示、
  等产物时旧产物不算成功。
- 新增 `tools/ux-check/run-follow.mjs`（12 项）：真的起两个假语言服务器 —— 同项目不重启、切到不同可执行文件
  重启一次（防抖只 1 次）、日志含「项目切换」+ 来源 + 新 toml 路径、清单有错不重启且只提示一次、
  关掉开关不重启、重新打开开关恢复。
- 新增 `tools/ux-check/run-status.mjs`（11 项）：重连中状态项的 `command` 与 tooltip（来源 + toml 路径）、
  就绪状态项的 `command` 与 2 秒后自动收起。
- 新增 `tools/ux-check/run-manifest.mjs`（16 项）：版本 0.4.0、两条命令与 `when`、`followActiveProject` 设置、
  `configurationDefaults` 四项取值（并断言没有 `editor.formatOnSave`、没有多余键）、npm 脚本接线、
  README 两节与 CHANGELOG 0.4.0。
- `vscode-stub` 补齐 `window.createTerminal` / `Terminal.sendText` / `window.onDidCloseTerminal` /
  `createStatusBarItem`（记录 `text` / `command` / `tooltip` / `visible`）/
  `workspace.getWorkspaceFolder`（按前缀匹配，多根取最深的）/`Uri.joinPath`（真的拼接）/
  `onDidOpenTextDocument` 与 `onDidChangeActiveTextEditor` 事件；语义按真实契约实现
  （`sendText` 不追加换行、`dispose()` 才触发 `onDidCloseTerminal`），**没有**比真实 VS Code 更宽松。
- 既有 14 组断言**一条未改、一条未削弱**：grammar 79 + 14、format 11、lsp 10、completion 7、describe 3、
  degradation 9 + 5 + 3 + 4 + 16 + 9 + 24 + 25。
- `npm run check` 全绿（19 组）；`npm run package` 产出 `dist/vscode-henosis.vsix`。

## 0.3.0

定位不变、更明确：**扩展只是绑定层**——补全 / 诊断 / 格式化 / 语义高亮 100% 来自 `henosis` 可执行文件，
TextMate 语法着色是唯一允许的正则层。本次把「服务端能力变化」做成可自动感知、可诊断、可回归，
并按 **ADR 0029** 重写了工具链定位。

### 新增

- **命令 `Henosis: Server Capabilities`**（`henosis.showServerCapabilities`）：把 `initialize` 的 result 渲染成一份
  Markdown 文档（新标签页，**不弹模态框**）。包含 `serverInfo`、服务端 API 版本与扩展支持上限、
  实际运行的可执行文件（路径 / 命中来源 / **所用 henosis.toml** / 是否副本 / 源构建时间 / 大小）、启动时间、
  是否降级、启动次数、日志路径，以及 7 项能力摘要：`completionProvider`（`triggerCharacters`、
`resolveProvider`）、`semanticTokensProvider`（full / range / delta）、`documentFormattingProvider`、
`documentSymbolProvider`、`hoverProvider`、`definitionProvider`、`diagnosticProvider`。
  未就绪时输出「语言服务器未就绪」+ 日志路径，不抛错；配置有问题时多一节**带行号**的「工具链配置诊断」。
- **服务端 API 版本门禁（只警告、不阻断）**：读 `initializeResult.capabilities.experimental.henosis.api`
  （缺失 / 非整数按 1 处理），扩展内置 `SUPPORTED_SERVER_API = 1`。服务端更高时日志写一条并弹一次
  「服务端 API vN 高于扩展支持的 vM，部分功能可能不可用；请升级扩展」（按钮「查看能力」），
  **每个故障周期之内只提示一次**（周期边界：手动重启 / 稳定存活 60 秒 / 激活）；等于、低于、缺失、类型不对一律不提示。
- **命令 `Henosis: Select Executable`**（`henosis.selectExecutable`）：扫 `target/{debug,release}` 与
  每个 `target-` 前缀目录的 `debug`/`release` 下的 `henosis(.exe)`，加上当前**生效**的那个，
  按**构建时间倒序**列进 QuickPick（label = 相对工作区根，description = 构建时间 + 大小，detail = 绝对路径）；
  选中后写**工作区**配置 `henosis.executable`（工作区内用相对路径），随后走既有的「需要重载窗口」提示；
  扫不到候选时只给一条信息提示。
- **可执行文件定位按 ADR 0029 重写**（`src/toolchain.ts` + `src/toml.ts`，都不 import vscode）：
  - **查找**：从**入口文件所在目录**（活动 `.henosis` 文档所在目录；没有则工作区根）向上逐级找 `henosis.toml`，取最近的一个，不做合并；
  - **优先级**：`HENOSIS_EXE`（存在才用）> `[toolchain].executable` > 设置 `henosis.executable` > `PATH`；
  - **路径语义**：`[toolchain].executable` 的相对路径**相对 henosis.toml 所在目录**（上一版按工作区根解析，指错位置）；
  - **错误处理与 CLI 一致**：文件不存在静默；**TOML 语法错误报错并带行号、不回退**（语言服务器拒绝启动，弹一条错误 + 日志）；
    未知键只警告；未知段忽略；`executable` 指向不存在时报错并给出**尝试过的绝对路径**；
  - 读取范围：`[toolchain].executable` 与 `[project].entry`（后者暂未使用）；
    `[build]` / `lint` / `format` / `dependencies` 预留段整段忽略。
- **补全回归脚本 `tools/completion-smoke/run.mjs`**（`npm run check:completion`）：真实 stdio 对
  `henosis lsp --stdio` 发 `initialize` / `didOpen` / `didChange` / `textDocument/completion`，覆盖 7 个场景
  （record 成员、`Regex.`、`name.to(.` 闭集、命名实参、修饰器、`import @std/`、`pri`），
  **包含式断言**：服务端新增成员不算失败，缺了或退化了才失败。已接入 `npm run check`。

### 变化

- 扩展在激活 / 重启时解析一次可执行文件，向下（LSP / CLI）传的都是同一个绝对路径；`formatText` 只解析「设置」这一层，
  不碰 `HENOSIS_EXE` / `henosis.toml`（否则「设置指向缺失文件」会被环境变量静默掩盖）。
- 激活日志新增一行 `[client] 可执行文件：<路径> ← <命中来源>（henosis.toml：<路径>）`；启动日志带 `可执行文件来源`。
- `henosis.executable` 是纯命令名且 `PATH` 命中时，现在返回**绝对路径**（于是文件监视生效，重建即自动重启）。
- 配置写错（语法错误 / 类型错误）时**不再静默降级**：不启动语言服务器、格式化保留原文并提示原因，修好后
  执行 `Henosis: Restart Language Server` 即可（无需重载窗口）。

### 测试

- 新增 `tools/degradation-check/run-capabilities.mjs`（24 项）：两个命令在 manifest 与运行时都注册；
  能力文档包含 `serverInfo` 与 7 项能力摘要、打开的是 Markdown 文档而非模态框、写出所用 `henosis.toml` 路径；
  配置写错时文档列出带行号的诊断、只弹一条错误、重启命令不会拿回退值启动；API 高于上限时警告恰好 1 条、
  同周期崩溃重连不再提示、新周期允许再提示；等于上限 / 缺失 / 类型不对时 0 条；未就绪文档与 `readServerApi` 的边界。
- 新增 `tools/degradation-check/run-executable-sources.mjs`（25 项，按 ADR 0029）：向上查找取最近一份、
  相对路径按 **toml 所在目录** 解析、env > toml > setting > path 两两组合、语法错误带行号且**不回退**、
  未闭合字符串同样带行号、未知键只警告 / 未知段静默、`[project].entry` 被读出、`executable` 指向不存在时
  错误里含**尝试过的绝对路径**；候选扫描的目录覆盖 / 倒序 / 相对 label / 去重；`Select Executable` 的 QuickPick 与写配置。
- `tools/degradation-check/lib.mjs` 的假服务端支持 `plan.initializeResult`（协议级注入点）与
  `plan.crashAfterReadyMs`（就绪后再崩）；`vscode-stub` 补齐 `openTextDocument` / `showTextDocument` /
  `showQuickPick` / `showWarningMessage` / `ConfigurationTarget` / `WorkspaceConfiguration.update`，
  且 `update` 与真实 VS Code 一样只接受相对键（传全键直接抛错）。
- 既有脚本全部保持全绿：grammar 76 + 14、format 11、lsp 10、degradation 9 + 5 + 3 + 4 + 16 + 9。
- `npm run check` 全绿；`npm run package` 产出 `dist/vscode-henosis.vsix`。

## 0.2.8

### 改进

- **复制服务端可执行文件时先写临时文件再改名，并最多重试 3 次**：复制失败通常只发生在「构建正在写源文件」的一瞬间。仍失败才回退为直接运行源文件，并在日志里明确写出「源文件在服务端存活期间会被锁定」，让根因可见。

### 说明

- 只要副本策略生效（默认 `henosis.lsp.copyExecutable: true`），扩展**不会锁住** `target\debug\henosis.exe`：实测服务端运行期间该文件可被独占打开、改名、覆盖写入。


## 0.2.7

### 改进

- 副本日志带上**源构建时间与大小**：`已准备服务端副本：<路径>（源构建时间 2026-11-23 06:41:27，10272256 字节）`。判断「跑的是哪次构建」不再需要解码文件名里的 36 进制指纹。
- README 故障排查补一条：多会话并行时 `target\debug` 可能停留在旧版本（各会话用自己的 `CARGO_TARGET_DIR`），需用默认 target 重建或把 `henosis.executable` 指向那一份。


## 0.2.6

### 新增

- 为 `[henosis]` 语言默认开启 `editor.semanticHighlighting.enabled`（`configurationDefaults`）。此前若全局关掉了语义高亮，用户定义的函数、成员、方法都不会着色——服务端一直在发这些 token，只是 VS Code 丢弃了。
- TextMate 新增 `main` 声明规则：`main() {}` 省略 `fn` 时，`main` 也染成函数名（0004 规定只有 main 允许省关键字）。

### 测试

- grammar-check 增至 76 条断言 + 14 项结构自检（新增 `main()` 与 `mainValue` 两条）。


## 0.2.5

### 修复

- **内建函数补不到**：`print` / `write` 既不在用户声明里、也不在 `docs/stdlib` 函数表里，补全候选从未包含它们（`pri` 补不出 `print`）。现由服务端列出内建函数。
- **标准库门面成员补不到**：`Regex.` / `Integer.` / `List.` 等只查用户类型体，没有类型体就一条候选都没有。现由 `docs/stdlib` 函数表生成的成员表提供。
- **改完语言仓库后扩展不感知**：`target\debug\henosis.exe` 被重建后仍运行旧进程（必须手动重启）。现监视可执行文件，变化后自动重启。


## 0.2.4

崩溃可诊断 + 幂等重连。起因：本仓库里 `target\debug\henosis.exe` 会被别的会话反复重建，
运行中的 exe 被锁 → 构建失败 → 构建者直接结束进程，所以「服务端意外退出」是**常态**而不是异常，
而旧版「3 次重启失败就永久降级、只能重载窗口」在这种环境下不可用。

### 修复

- **服务端退出不再等于降级**：按 1s / 2s / 4s / 8s / 16s（上限 30s）指数退避**最多重连 10 次**；
  期间**不弹任何错误**，只在输出通道写一行 `第 N / 10 次重连：X ms 后重试`、状态栏显示
  `$(sync~spin) Henosis: 语言服务器重连中…（第 N / 10 次）`，恢复后状态栏短暂显示「已重新连接」。
- **降级条件收紧**：连续失败达到上限（10 次）**且**累计 ≥ 5 分钟才降级并提示一次，文案写明
  「自动重连已放弃」并带最后一次退出码（含 hex）。1s+2s+4s+8s+16s+5×30s 只有 181 秒，所以用尽
  10 次快速重连后会在 30s 上限继续重试到累计满 5 分钟（否则「5 分钟」这条永远不成立）。
- **重启预算自动恢复**：任意一次成功就绪后开始计「稳定存活」，存活 ≥ 60 秒即清零重连计数与退避，
  回到「一次崩溃立刻重试」的初始状态；同一故障周期仍只提示一次。
- **新增命令 `Henosis: Restart Language Server`**（`henosis.restartLanguageServer`）：重新读设置、
  清零退避并立即重连，**不需要重载窗口**；降级提示里的按钮指向同一条命令。旧版用尽 3 次重启后
  只能重载窗口的问题至此消失。
- **启动失败**（进程压根没起来：ENOENT / 权限 / 建连失败）仍沿用旧预算 1s / 2s / 4s 共 3 次再降级——
  这类是配置/环境问题，快速重试没有意义。

### 新增：崩溃可诊断

- **服务端 stderr 环形缓冲（最后 50 行）**：进程退出时把退出码、signal、存活时长与 stderr 末 50 行
  一并写进输出通道与持久化日志：
  ```text
  [client] 服务端退出：code=4294967295（hex 0xFFFFFFFF），signal=null，存活 14.2s（启动 …，退出 …）
  [client] —— 服务端 stderr 末 50 行 ——
  …
  ```
  stderr 为空时明确写「（服务端 stderr 无输出）」；没有换行结尾的半行也会被收进来。
- **退出码带 hex**：Windows 上被强制结束常见 `4294967295` / `0xFFFFFFFF`，只帖十进制很难与
  `-1` 对上；降级弹窗文案也带上退出码（含 hex）。
- **每次启动 / 退出都记时间戳与存活时长**，据此区分「启动即崩」与「跑了一阵后被外部杀掉」。
- **从副本启动**（`henosis.lsp.copyExecutable`，默认 `true`）：启动前把可执行文件复制到
  `<globalStorage>/server/henosis-<mtime>-<size><ext>` 再从副本 spawn。这样构建者可以自由覆盖
  `target\debug\henosis.exe`，不会因我们锁文件而失败，也就不会来杀我们；即使对方按进程名杀
  `henosis.exe`，副本名不同也可能幸免。源文件 mtime/size 变化时自动重新复制，复制失败回退源路径并记日志。

### 实现

- 新增 `src/supervisor.ts`（纯逻辑，不 import `vscode`）：退避表 / 上限 / 稳定窗口 / 计数状态机、
  stderr 环形缓冲、崩溃日志格式。时钟可注入，因此能离线断言。
- 新增 `src/serverCopy.ts`（纯 Node）：按 mtime + size 指纹复制可执行文件，复制失败回退。
- `src/client.ts` 改为**自己 spawn** 子进程（返回 `ChildProcessInfo` 给 `vscode-languageclient`，
  库照常接管 stdio 做 JSON-RPC）——只有这样才拿得到 `exit` 事件与 stderr 原始 chunk。
- `src/extension.ts` 注册新命令并传入 `context.globalStorageUri`；新增设置 `henosis.lsp.copyExecutable`。
- `package.json` 版本 0.2.4，新增命令与设置声明。

### 测试

- 新增 `tools/degradation-check/run-crash.mjs`（16 项）：真 spawn 假语言服务器（`process.execPath` 副本 +
  `lsp` 脚本）+ 注入时钟，断言连续 3 次崩溃不弹窗且第 4 次就绪、崩溃日志带 hex 与 stderr 末 50 行、
  副本启动与 mtime 变化后重新复制、稳定 60s 清零、10 次 + 5 分钟才降级且提示 1 条、手动重连生效、
  崩溃诊断落进持久化日志文件。
- 新增 `tools/degradation-check/run-command.mjs`（8 项）：命令在 `package.json` 里真实声明；启动失败
  1s/2s/4s 三次后降级；降级后执行命令**无需重载窗口**即可就绪，降级提示仍只有 1 条。
- `npm run check` 全绿：grammar / format 11 / lsp 10 / degradation 9 + 5 + 3 + 4 + 16 + 8。

## 0.2.3

### 修复

- **设置全部读不到**：`getConfiguration('henosis').get('henosis.executable')` 传了全键，而 VS Code 只接受相对键（`'executable'`）。结果是 `henosis.executable` / `henosis.lsp.*` / `henosis.format.reindent` 全部静默回落默认值，语言服务器读了空配置并以 `spawn henosis ENOENT` 失败。现已改为相对键。
- 离线测试的 vscode stub 之前会替全键去前缀，正好掩盖了这个 bug；现已改成与真实 VS Code 一致，并在传全键时直接抛错。
- 激活时把读到的配置写进持久化日志，便于下次直接看到实际生效值。


## 0.2.2

### 修复

- `henosis.executable` 中的 `${workspaceFolder}` / `${workspaceRoot}` / `${env:NAME}` 现在由扩展展开（VS Code 不会替扩展设置做变量替换），修复「语言服务器不可用，已降级」的启动失败。
- 降级提示里带上实际启动命令与原因，定位路径写错不再需要翻日志。


## 0.2.1

格式化增强：CLI 调用改走 **stdin 管线**，并把「完整重排版（reindent）」变成可选的、CLI 与 LSP 行为一致的能力。

### 新增

- 设置项 `henosis.format.reindent`（boolean，默认 `false`）：开启后在常规格式化前先 `normalize_spacing` + `reindent`，
  会重排缩进与运算符空格、**可能改变既有风格**；corpus 文件默认不参与。
  - CLI 路径：追加 `--reindent`，即 `henosis format --stdin --reindent`。
  - LSP 路径：通过 `initializationOptions.format.reindent` 传给服务端，由服务端 `textDocument/formatting` 按同一语义实现。
  - 修改后提示重载窗口（与 `henosis.lsp.*` 一致）。
- 语言仓库 `crates/henosis/src/lsp.rs`：initialize 记录 `initializationOptions.format.reindent`（存进 `docs` 旁边的新状态结构 `ServerState`，不用全局 static）；
  `textDocument/formatting` 默认 `format_source(src)`，开启后 `format_source(&normalize_spacing(&reindent(src)))`，与 CLI 完全一致。
- 新增 Rust 单测：同一输入在 `reindent=false` / `true` 下结果不同，且 true 时等于 `normalize_spacing(reindent(..))`、一元符号 `= -a` 不被破坏。
- `tools/format-check` 新增 stdin / `--reindent` / 子进程提前退出（EPIPE）/ 空文档断言；原「临时文件路径含空格」改为等价的「可执行文件路径含空格（stdin 模式）」。
- `tools/lsp-smoke`：默认格式化必须与 CLI `format --stdin` 逐字一致；`reindent=true` 必须与 `format --stdin --reindent` 逐字一致且确实发生重排版。

### 变化

- `src/format.ts` 不再写临时文件：文本统一成 LF 后写进 `spawn(exe, ['format', '--stdin', ...])` 的 stdin，读 stdout；
  Windows 上写完 `end()`，并吞掉子进程提前退出导致的 EPIPE。超时、stderr、非 0 退出、ENOENT、输出过大、空文档、按原 EOL 写回等行为保持不变。
- `FormatFailure.code` 取值集合不变（`temporary-file` 仅为兼容保留，stdin 管线不再产生它）。
- 默认格式化行为与之前一致（只做 `format_source`）；此前服务端 `textDocument/formatting` 无条件重排版，
  现在改为由 `henosis.format.reindent` 控制，默认值与 CLI `--stdin` 对齐。
- 版本升到 `0.2.1`。

### 测试

- `cargo test --lib lsp`：8 项全通过。
- `npm run typecheck`：无错误。
- `node tools/format-check/run.mjs`：10 / 10 PASS。
- `node tools/lsp-smoke/run.mjs`：10 / 10 PASS。
- `npm run package`：能产出 `dist/vscode-henosis.vsix`。

## 0.2.0

阶段二：接入语言服务器（`henosis lsp --stdio`）。扩展仍然**不实现任何语言规则**，只做 LSP 接线 + CLI 兜底。

### 新增

- `src/client.ts`：`vscode-languageclient` 客户端。启动命令 `<henosis.executable> lsp --stdio`，cwd 取工作区根（没有则不传），