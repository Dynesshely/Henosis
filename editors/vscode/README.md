# Henosis for VS Code

<p align="center">
  <img src="icons/henosis-lockup.png" alt="Henosis" width="360">
</p>

VS Code 对 [Henosis](https://github.com/Dynesshely/Henosis) 语言的支持：语言注册、TextMate 语法着色、语言配置、**语言服务器（LSP）客户端**，以及 **CLI 格式化兜底**。

> 阶段二：扩展通过 `vscode-languageclient` 连接 `henosis lsp --stdio`，补全 / 诊断 / 语义高亮 / 文档符号 / 跳转 / 悬停 / 服务端格式化全部由**语言服务器**提供。扩展只做接线，**不实现任何语言规则**。语言服务器不可用时自动降级为「仅语法高亮 + CLI 格式化」（阶段一行为）。

## 功能

- **语言注册**：`.henosis` 自动识别为 Henosis（语言 id `henosis`），带 `light`/`dark` 两份单色语言图标。
- **语法着色**：TextMate grammar（`syntaxes/henosis.tmLanguage.json`，scope `source.henosis`）。
- **语言配置**：`//` 行注释、`()[]{}` 自动闭合与包裹、续行缩进、区域折叠（`language-configuration.json`）。
- **语言服务器**：`<henosis.executable> lsp --stdio`，提供补全、诊断、语义高亮、文档符号、跳转定义、悬停与服务端格式化（能力矩阵见下）。
- **格式化命令**：命令面板执行 `Henosis: Format File`（内部命令 `henosis.formatFile`）。LSP 可用时通过 `vscode.executeFormatDocumentProvider` 让服务端算编辑，否则用 CLI（stdin 管线）输出整篇替换文档。
- **标准格式化入口**：LSP 可用时由语言服务器注册 `DocumentFormattingEditProvider`；不可用时由本扩展注册 CLI 版本。两条路径**互斥**，不会一次格式化跑两遍。
- **保存时格式化**：设置项 `henosis.formatOnSave`（默认关闭），LSP / CLI 两条路径都生效。
- **安全兜底**：服务端崩溃重启（最多 3 次，1s / 2s / 4s），仍失败则降级并**只提示一次**；CLI 失败 / 超时 / 找不到时保留原文并提示；同一文档的并发 CLI 请求会去重。

## 前置条件：必须安装 henosis CLI

扩展不打包 `henosis` 二进制，也不会自己实现格式化规则。先在语言仓库构建：

```powershell
cd <Henosis 仓库根>
pwsh -NoProfile -File .\scripts\cargo.ps1 build
# 产物：<Henosis 仓库根>\target\debug\henosis.exe
```

然后二选一：

1. 把 `henosis`（Windows 上是 `henosis.exe`）放进 `PATH`；
2. 或设置 `henosis.executable` 指向可执行文件的绝对路径（推荐，最省事）。

## 配置

| 配置项 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `henosis.executable` | string | `henosis` | `henosis` 可执行文件的路径或命令名。相对路径按工作区根目录解析。**语言服务器与 CLI 共用这一个路径**。 |
| `henosis.formatOnSave` | boolean | `false` | 保存 `.henosis` 文件时自动格式化。`editor.formatOnSave` 为 `true` 时本项不再重复调用。 |
| `henosis.format.reindent` | boolean | `false` | 完整重排版：先 `normalize_spacing` + `reindent` 再 `format_source`，会重排缩进与运算符空格，**可能改变既有风格**；corpus 文件默认不参与。CLI 与语言服务器共用此开关。修改后需重载窗口。 |
| `henosis.lsp.enabled` | boolean | `true` | 启用语言服务器。关闭后完全不启动子进程，回到阶段一行为（仅语法高亮 + CLI 格式化）。修改后需重载窗口。 |
| `henosis.lsp.trace` | string | `off` | LSP 协议日志级别（`off` / `messages` / `verbose`），转给 `client.setTrace`，写入通道 `Henosis Language Server`。**立即生效**，不需要重载。 |

`henosis.executable` 支持三种写法：

- **绝对路径**：`C:\tools\henosis.exe`
- **相对路径**：相对工作区根目录（没有工作区时相对当前文档所在目录），如 `..\target\debug\henosis.exe`
- **PATH 上的命令名**：`henosis`

> 扩展直接用 `spawn(executable, args, { windowsHide: true })`，**不经过 shell**，所以路径含空格无需额外加引号。也正因如此，Windows 上 PATH 里的命令名必须是 `.exe`（`.cmd` / `.bat` 不能被直接 spawn）。

工作区设置（`.vscode/settings.json`）示例：

```jsonc
{
  "henosis.executable": "${workspaceFolder}\\target\\debug\\henosis.exe",
  "henosis.formatOnSave": true
}
```

`henosis.formatOnSave` 与 `editor.formatOnSave` 的关系（LSP / CLI 两条路径都成立）：

- `editor.formatOnSave: true` → VS Code 保存时调用当前生效的格式化 provider（LSP 可用时是语言服务器的，否则是本扩展的 CLI 版本），`henosis.formatOnSave` 不再额外触发。
- `editor.formatOnSave: false` + `henosis.formatOnSave: true` → 扩展在保存前自己请求编辑（LSP 可用时走 `vscode.executeFormatDocumentProvider`，否则 spawn 一次 CLI）。
- 两者都关闭 → 只用命令面板或 `Shift+Alt+F`。

## 语言服务器（阶段二）

扩展本身**不知道** Henosis 的补全 / 诊断 / 语义分类规则，它只是 `vscode-languageclient` 与 `henosis` 可执行文件之间的接线：

```
VS Code ── vscode-languageclient ── stdio(JSON-RPC) ── <henosis.exe> lsp --stdio
```

- **启动命令**：`<henosis.executable> lsp --stdio`，cwd 取工作区根（没有工作区时不传，子进程继承 VS Code 的 cwd）。
- **`documentSelector`**：`{ language: 'henosis' }`，另加 `{ scheme: 'file', pattern: '**/*.henosis' }` 兜底。
- **输出通道**：`Henosis Language Server`，服务端 stderr 与协议错误都在这里（命令面板 `Henosis: Show Language Server Log` 可直达）。

### 能力矩阵

| 能力 | LSP 方法 | 状态 | 说明 |
| --- | --- | --- | --- |
| 补全 | `textDocument/completion` | ✅ | 只跟随服务端 `initialize` 声明的 `triggerCharacters`（由服务端决定，客户端不增不减）；item 的 `detail` / `documentation` / `kind` 原样透传，客户端不加工；服务端没声明 `resolveProvider`，因此不开补全 resolve。 |
| 诊断 | `textDocument/publishDiagnostics` | ✅ | 来自服务端 `check`，`source: "henosis"`。 |
| 语义高亮 | `textDocument/semanticTokens/full` | ✅ | 17 类 token，legend 由服务端下发，客户端不参与映射。 |
| 悬停 | `textDocument/hover` | ✅ | 声明类型 + 标准库摘要（markdown）。 |
| 跳转定义 | `textDocument/definition` | ✅ | 符号表定位。 |
| 文档符号 | `textDocument/documentSymbol` | ✅ | 模块 → 类型 → 方法。 |
| 格式化 | `textDocument/formatting` | ✅ | 整文件替换。默认只做 `format_source`（空行 / 声明组对齐 / 结尾换行），与 CLI `format --stdin` 一致；`henosis.format.reindent` 开启后按 `normalize_spacing` + `reindent` 语义做完整重排版，与 CLI `format --stdin --reindent` 一致。 |
| 折叠 / 代码操作 | `textDocument/foldingRange`、`codeAction` | ✅（服务端实现即生效） | 客户端不做额外处理。 |

契约与实现现状见语言仓库 `docs/ecosystem/lsp.md`；语义分类见 `docs/ecosystem/semantic-tokens.md`。

### 降级与重启

- **启动失败**（ENOENT / 进程立刻退出 / `initialize` 失败）→ 立即降级：**仅语法高亮 + CLI 格式化**。
  - 弹一次错误提示，带「打开设置」与「查看日志」按钮，指向 `henosis.executable` 与输出通道；**每次故障周期只提示一次**，不会随重启次数刷屏。
  - 库自身会 `force` 弹窗的错误（`couldn't create connection` 等）被压成输出通道日志。
- **重启策略**：最多 3 次，间隔 1s / 2s / 4s；用尽后保持降级，等用户修正路径或重载窗口。
- **降级期间**：补全 / 诊断 / 语义高亮 / 跳转 / 悬停 / 服务端格式化全部不可用，格式化回落到 CLI `DocumentFormattingEditProvider`（与阶段一完全一致），编辑器不会卡。
- **修改 `henosis.lsp.enabled` 或 `henosis.executable`** 后会提示「重新加载窗口」（语言服务器进程在激活时定下，热改容易半新半旧）；`henosis.lsp.trace` 立即生效。

### 依赖的 CLI 版本

- 需要 `henosis` **0.0.1 或更新**（`henosis lsp --stdio` 首次可用版本；`serverInfo.version` 会显示在输出通道）。
- 更旧的 CLI 没有 `lsp` 子命令 → 进程立刻退出 → 走降级路径，扩展仍可用。
- 语言仓库处于原型阶段，**LSP 接口不承诺向后兼容**；能力变化以语言仓库 `docs/decisions/` 为准。

## 格式化是怎么做的

两条路径，同一套 EOL 安全策略（CRLF 文档不会被静默改成 LF）。

**A. 语言服务器可用（首选）**

1. `Henosis: Format File` / `Shift+Alt+F` / `henosis.formatOnSave` 统一通过 `vscode.executeFormatDocumentProvider` 请求服务端 `textDocument/formatting`。
2. 应用返回的 `TextEdit[]`；为空表示已是格式化状态。
3. 请求失败或服务端不可用 → **保留原文**并提示，绝不半改文档。

**B. 语言服务器不可用（兜底 = 阶段一行为）**

1. 取文档全文，**统一成 LF**（语言仓库强制 LF；CRLF 文本会被 CLI 判定为“需要格式化”）。
2. 执行 `henosis format --stdin`（开启 `henosis.format.reindent` 时追加 `--reindent`），把 LF 文本写进子进程 stdin。
3. 等子进程读完 stdin、结束（`end()`）后读回 stdout。
4. 用 stdout **整篇替换**文档内容，并按文档原 EOL 还原。

不再需要临时文件，因此也没有临时目录清理与路径转义问题。写入 stdin 时如果子进程提前退出（EPIPE），错误被吞掉，结果仍由退出码 / stdout 判定，不会让扩展崩溃或挂起。

**完整重排版（`henosis.format.reindent`，默认关闭）**

- `false`：只调 `format_source` —— 空行规范化、声明组对齐、结尾换行；**不动运算符空格、不重缩进**。与 CLI `--stdin` 一致。
- `true`：先 `normalize_spacing` + `reindent`，再 `format_source`；会重排缩进与运算符空格，**可能改变既有风格**（对齐策略与 corpus 不同），因此默认关闭、corpus 文件默认不参与。
- 两条路径语义完全一致：CLI `format --stdin --reindent` 与语言服务器 `textDocument/formatting`（客户端通过 `initializationOptions.format.reindent` 传递）产出相同结果。
- 该设置影响语言服务器启动参数，修改后需重载窗口；CLI 路径立即生效。

CLI 超时 10 秒；超时、非 0 退出、非空文档却输出为空，都会保留原文并弹出错误（stderr 折叠成单行并截断）。空文档本身没有可格式化的内容，CLI 输出空串按正常处理、不弹错。可执行文件不存在（ENOENT）只提示一次，并带“打开设置”按钮跳到 `henosis.executable`。

## 调试：F5 启动 Extension Development Host

1. 安装依赖（`node_modules` 不入库，首次需要执行；本机已装好可跳过）：

```powershell
cd editors\vscode
npm install
```

2. 用 VS Code 打开 `editors\vscode` 目录（或把它加进多根工作区）。
3. 按 `F5`。`.vscode/tasks.json` 里的 `npm: compile` 会先编译（preLaunchTask），随后弹出 Extension Development Host。
4. 在新窗口打开任意 `.henosis`，例如语言仓库的 `examples\basic\02-arithmetic.henosis`，验证着色与格式化。
5. 改代码后：`npm run watch` 持续编译，然后在开发宿主窗口按 `Ctrl+R` 重载。

`.vscode/launch.json` 固定 `--extensionDevelopmentPath=${workspaceFolder}`；若工作区根不是 `editors/vscode`，请把该目录作为文件夹打开，或把该项改成绝对路径。

## 安装/更新到本机 VS Code（默认 profile）

改完扩展后的固定收尾动作，一条命令完成「编译 → 打包 → 安装」：

```powershell
cd editors\vscode
pwsh -NoProfile -File .\scripts\install-local.ps1            # 编译 + 打包 + 安装
pwsh -NoProfile -File .\scripts\install-local.ps1 -WithChecks # 先跑离线校验，失败就不打包
```

脚本不带 `--profile`，因此装到 **默认 profile**；同版本重装会带 `--force`。装完**必须**在 VS Code 里
`Ctrl+Shift+P` → `Developer: Reload Window`（或重启）才会生效 —— 语言注册是窗口启动时建立的索引，
运行中的窗口不会因为磁盘上多了扩展而重新扫描。

`-WithChecks` 等于先执行 `npm run check`（语法断言 + 格式化逻辑），任一项失败即中止，不会装一个坏包。

## 打包：esbuild bundle + `--no-dependencies`

```powershell
cd editors\vscode
npm run package   # = ensure-dist → vsce package --no-dependencies --out dist/vscode-henosis.vsix
code --install-extension dist\vscode-henosis.vsix
```

**为什么选择打包（而不是 `vsce package --dependencies`）**：`vscode-languageclient` 是运行时依赖，
`--no-dependencies` 不会把 `node_modules` 放进 vsix。于是用 **esbuild** 把依赖内联进 `out/extension.js`：

- `node scripts/bundle.mjs`：`src/extension.ts` → `out/extension.js`（`--platform=node --format=cjs --external:vscode`），
  并**单独**打 `src/format.ts` → `out/format.js`（保持 CommonJS `module.exports` 形态，`tools/format-check/run.mjs` 直接 `require` 它）。
- `vscode:prepublish` = `npm run typecheck`（`tsc -p . --noEmit`）+ `npm run bundle`；`npm run compile` 同样走 typecheck + bundle。
- `npm run watch` = `node scripts/bundle.mjs --watch`，配合开发宿主 `Ctrl+R`。

体积代价：`out/extension.js` 约 **810 KB**（未压缩，含 `vscode-languageclient` 与 `vscode-languageserver-protocol`），
vsix 约 **142 KB**。这比「把依赖打进 vsix」小得多（后者会连带 `node_modules/vscode-languageclient` 的
`lib/`（browser + common + node 三套）与依赖树一起塞进包里，通常 1.5 MB 以上且仍要在运行时解析模块）。
内联后 `out/` 是自包含的，换机器无需 `npm install`。

`scripts/ensure-dist.mjs` 只是先建出 `dist/`（它被 `.gitignore` 忽略，干净检出时不存在，`vsce --out dist/...` 会 ENOENT）。

CI：仓库根的 `.github/workflows/vscode-extension.yml` 在 `editors/vscode/**` 变动时跑编译 + 语法校验 + 打包，并上传 vsix 产物。

## 边界声明：扩展不实现语言逻辑

- 语言知识（token、格式化规则、诊断、补全、语义分类）**只有一个来源**：`henosis` 可执行文件。
- 扩展只做四件事：词法着色（TextMate，纯正则）、LSP 接线（`vscode-languageclient`）、CLI 兜底调用、UI 入口。
- **不实现补全规则、诊断规则、语义分类规则**：补全 `detail` / `documentation` / `kind` 原样透传，token legend 由服务端下发，
  客户端不追加 `triggerCharacters`、不做 `resolveProvider`、不改写诊断。看到扩展里有这类逻辑就是 bug。
- 任何“语言规则”写进扩展的 TypeScript 都是错误——它会与语言仓库漂移。格式化规则的事实源是语言仓库 `docs/decisions/0004-syntax-baseline.md`。
- 发现格式化/解析行为不对，请在语言仓库开 issue，不要在扩展里绕开。

## 已知局限

- **TextMate 无法区分** `Attack =>`（switch 分支）与 `x =>`（lambda）——正则层面同形；语义高亮只在语言服务器可用时生效。
- **LSP 不可用时没有诊断 / 补全 / 跳转 / 语义高亮**（已降级为阶段一行为）。
- **格式化能力取决于两条路径，但语义已统一**：LSP 可用时是服务端 `textDocument/formatting`，
  降级时是 CLI `format --stdin`；两者默认都只做 `format_source`，开启 `henosis.format.reindent` 后都做完整重排版。
  扩展不会替任何一方补足规则。
- **只支持整篇格式化**：不提供 range formatting、多文件/工作区批量格式化。
- **没有工作区时**，`henosis.executable` 的相对路径按当前文档所在目录解析。
- Windows 上 PATH 命令名只支持 `.exe`（不使用 shell）。

## 语法着色自检（离线，不需要启动 VS Code）

```powershell
cd editors\vscode
npm run check:grammar   # = node tools/grammar-check/run.mjs
```

脚本用 `vscode-textmate` + `vscode-oniguruma` 直接加载 `syntaxes/henosis.tmLanguage.json`，把 `examples/` 下全部
`.henosis` 逐行 tokenize，并对照一张断言表（片段 → 期望 scope）。当前结果：**74 条断言 + 13 项结构自检全 PASS**，
设计表 41 个 scope 命中 40 个。每次运行会把明细写到 [`tools/grammar-check/report.md`](tools/grammar-check/report.md)
（含每个示例的 token 概况、未命中任何 scope 的 token 清单）。

## 验收自检

在 `editors\vscode` 下（全部离线，不需要启动 VS Code）：

```powershell
npm run compile              # 1. tsc --noEmit 无错误 + esbuild 打包
npm run check:grammar        # 2. TextMate 断言全 PASS（离线）
npm run check:format         # 3. 格式化纯逻辑校验（stdin / reindent / EPIPE），10 项全 PASS（需要 henosis 可执行文件）
npm run check:lsp            # 4. LSP 契约冒烟，10 项全 PASS（spawn henosis lsp --stdio）
npm run check:degradation    # 5. 降级 / 关闭 / LSP 优先三条路径，9 + 5 + 3 项全 PASS（vscode 替身）
npm run package              # 6. 能出 dist/vscode-henosis.vsix
npm run check                # = 1 + 2 + 3 + 4 + 5（整体回归）
```

`tools/lsp-smoke/run.mjs` 直接 spawn `<exe> lsp --stdio`，按 `Content-Length` 分帧，断言
`initialize` 的能力声明、`didOpen` 的 `publishDiagnostics`、`semanticTokens/full` 的非空 data、
`documentSymbol` / `formatting`（默认与 `format --stdin` 一致、`reindent=true` 与 `format --stdin --reindent` 一致）/ `definition`、语法错误诊断的 `range/severity/source`，以及 `shutdown`/`exit` 收尾。

`tools/degradation-check/` 下的三个脚本把 `require('vscode')` 重定向到一个极简替身
（`tools/degradation-check/vscode-stub/`），直接跑 bundle 后的 `out/extension.js`：

- `run.mjs`：可执行文件不存在 → 降级为 CLI 格式化、提示只发一次、重启严格是 1s / 2s / 4s 共 3 次、不刷屏。
- `run-disabled.mjs`：`henosis.lsp.enabled = false` → 完全不启动子进程、不报错、仍保留 CLI provider。
- `run-with-lsp.mjs`：语言服务器就绪 → CLI provider 被注销（不双跑）、`Henosis: Format File` 走 `vscode.executeFormatDocumentProvider` 并应用编辑。

手工验收：

1. `F5` 启动开发宿主，打开 `examples\basic\02-arithmetic.henosis`：后缀被识别、图标与着色正常。
2. 编辑器里停顿或输入 `.`：出现来自语言服务器的补全；故意写错实参数目：出现 `source: henosis` 的诊断。
3. 命令面板 `Henosis: Show Language Server Log`：输出通道里应出现 `语言服务器已就绪`。
4. 命令面板执行 `Henosis: Format File`，结果应是服务端格式化（运算符空格已归一）；`Shift+Alt+F` 结果一致。
5. 把 `henosis.executable` 改成不存在的路径 → 重载窗口：只弹一次带「打开设置」的错误，补全/诊断消失，
   格式化回落到 CLI，且与 `henosis format --stdin`（输入为当前文档）的 diff 为空（不刷屏、不卡编辑器）。
6. 写 `fn broken( {` 再格式化：不崩溃、不刷屏。
7. CRLF 文档格式化后仍是 CRLF。

## 目录结构

```text
editors/vscode/
├── package.json                 扩展清单
├── tsconfig.json                src → out，strict
├── language-configuration.json  括号/注释/缩进/折叠
├── syntaxes/
│   └── henosis.tmLanguage.json  TextMate grammar（scope source.henosis）
├── icons/
│   ├── henosis-light.svg        语言图标 · 浅色主题（派生自 assets/logo）
│   ├── henosis-dark.svg         语言图标 · 深色主题（派生自 assets/logo）
│   ├── icon.png                 市场图标 128×128（assets/logo/png/tile-128.png）
│   └── henosis-lockup.png       README 横幅（assets/logo/png/lockup-accent-1024.png）
├── src/
│   ├── extension.ts             activate/deactivate、命令、CLI 兜底 provider、保存钩子、格式化归属切换
│   ├── client.ts                LSP 客户端：启动 / 降级 / 重启 / trace / 输出通道
│   └── format.ts                与 VS Code 解耦的 CLI 调用层（可被 node 直接 import）
├── tools/
│   ├── format-check/run.mjs     纯 node 格式化校验（npm run check:format）
│   ├── lsp-smoke/run.mjs        LSP 契约冒烟（npm run check:lsp）
│   ├── degradation-check/
│   │   ├── run.mjs              降级路径校验（npm run check:degradation）
│   │   ├── run-disabled.mjs     henosis.lsp.enabled = false 路径校验
│   │   ├── run-with-lsp.mjs     LSP 优先路径校验（npm run check:degradation）
│   │   └── vscode-stub/         只实现所需 API 的 vscode 替身
│   └── grammar-check/
│       ├── run.mjs              TextMate 离线校验（npm run check:grammar）
│       └── report.md            校验报告（脚本生成，勿手改）
├── scripts/
│   ├── bundle.mjs               esbuild 打包（npm run bundle / watch）
│   └── ensure-dist.mjs          打包前创建 dist/
├── .vscode/                     F5 调试与编译任务
├── README.md
└── CHANGELOG.md
```

## 实现说明（给维护者）

- `src/client.ts` 是唯一接触 `vscode-languageclient` 的地方：每次尝试都新建 `QuietLanguageClient`（把库的 `force` 弹窗压成输出通道日志），
  故障时立刻销毁旧实例并清空 LSP provider，再按 1s / 2s / 4s 重建，最多 3 次；降级提示按「故障 → 恢复」周期计一次。
- `src/extension.ts` 只做编辑器接线：命令、格式化归属切换（LSP ⇄ CLI）、`onWillSaveTextDocument`；同一文档的进行中 CLI 请求复用同一个 Promise。
- `src/format.ts` 不 import `vscode`：解析可执行文件 → 把 LF 文本写 stdin → `spawn` `format --stdin [--reindent]` → 读 stdout → 归一化错误。永远返回结果对象，不抛异常；stdin 写入的 EPIPE 只忽略、不影响判定。
- 失败一律保留原文；非空文档的 stdout 为空视为失败，避免把文档清空（空文档除外）。
- 可执行文件缺失只提示一次；`henosis.executable` 变化后重置提示状态。

## 打包已知告警

`npx vsce package --no-dependencies` 目前会输出：

```text
 WARNING  LICENSE, LICENSE.md, or LICENSE.txt not found
```

`package.json` 的 `license` 是 `UNLICENSED`，仓库尚未提供 LICENSE 文件；上架 Marketplace 前需要补齐。