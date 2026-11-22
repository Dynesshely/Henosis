# Henosis for VS Code

VS Code 对 [Henosis](https://github.com/Dynesshely/Henosis) 语言的支持：语言注册、TextMate 语法着色、语言配置，以及**调用 `henosis` CLI** 的格式化。

> 阶段一（运行时部分）**不包含任何 LSP 代码**。诊断、补全、跳转、语义高亮要等语言仓库实现 `henosis lsp --stdio` 后接入（阶段二）。

## 功能

- **语言注册**：`.henosis` 自动识别为 Henosis（语言 id `henosis`），带单色语言图标。
- **语法着色**：TextMate grammar（`syntaxes/henosis.tmLanguage.json`，scope `source.henosis`）。
- **语言配置**：`//` 行注释、`()[]{}` 自动闭合与包裹、续行缩进、区域折叠（`language-configuration.json`）。
- **格式化命令**：命令面板执行 `Henosis: Format File`（内部命令 `henosis.formatFile`），用 CLI 输出整篇替换文档。
- **标准格式化入口**：注册 `DocumentFormattingEditProvider`，因此 `Shift+Alt+F` 与 `editor.formatOnSave` 也能用。
- **保存时格式化**：设置项 `henosis.formatOnSave`（默认关闭）。
- **安全兜底**：CLI 失败 / 超时 / 找不到时保留原文并提示；同一文档的并发请求会去重。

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
| `henosis.executable` | string | `henosis` | `henosis` 可执行文件的路径或命令名。相对路径按工作区根目录解析。 |
| `henosis.formatOnSave` | boolean | `false` | 保存 `.henosis` 文件时自动格式化。`editor.formatOnSave` 为 `true` 时本项不再重复调用。 |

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

`henosis.formatOnSave` 与 `editor.formatOnSave` 的关系：

- `editor.formatOnSave: true` → VS Code 保存时调用本扩展的格式化 provider，`henosis.formatOnSave` 不再额外触发（一次保存只 spawn 一次 CLI）。
- `editor.formatOnSave: false` + `henosis.formatOnSave: true` → 扩展在保存前自己格式化。
- 两者都关闭 → 只用命令面板或 `Shift+Alt+F`。

## 格式化是怎么做的

1. 取文档全文，**统一成 LF**（语言仓库强制 LF；CRLF 文本会被 CLI 判定为“需要格式化”）。
2. 写入系统临时目录下的 `*.henosis` 临时文件。
3. 执行 `henosis format --stdout <临时文件>`，读回 stdout。
4. 用 stdout **整篇替换**文档内容，并按文档原 EOL 还原（CRLF 文档不会被静默改成 LF）。
5. 删除临时文件。

超时 10 秒；超时、非 0 退出、非空文档却输出为空，都会保留原文并弹出错误（stderr 折叠成单行并截断）。空文档本身没有可格式化的内容，CLI 输出空串按正常处理、不弹错。可执行文件不存在（ENOENT）只提示一次，并带“打开设置”按钮跳到 `henosis.executable`。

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

## 打包

```powershell
cd editors\vscode
npm run package   # = node scripts/ensure-dist.mjs && vsce package --no-dependencies --out dist/vscode-henosis.vsix
code --install-extension dist\vscode-henosis.vsix
```

`scripts/ensure-dist.mjs` 只是先建出 `dist/`（它被 `.gitignore` 忽略，干净检出时不存在，`vsce --out dist/...` 会 ENOENT）；`vscode:prepublish` 负责先 `npm run compile`。

CI：仓库根的 `.github/workflows/vscode-extension.yml` 在 `editors/vscode/**` 变动时跑编译 + 语法校验 + 打包，并上传 vsix 产物。

## 边界声明：扩展不实现语言逻辑

- 语言知识（token、格式化规则、诊断）**只有一个来源**：`henosis` 可执行文件。
- 扩展只做三件事：词法着色（TextMate，纯正则）、调用 CLI、UI 入口。
- 任何“语言规则”写进扩展的 TypeScript 都是错误——它会与语言仓库漂移。格式化规则的事实源是语言仓库 `docs/decisions/0004-syntax-baseline.md`。
- 发现格式化/解析行为不对，请在语言仓库开 issue，不要在扩展里绕开。

## 已知局限

- **TextMate 无法区分** `Attack =>`（switch 分支）与 `x =>`（lambda）——正则层面同形。留给阶段二的语义高亮。
- **没有诊断、补全、跳转、重命名、语义高亮**：它们依赖尚未实现的 `henosis lsp --stdio`（阶段二）。
- **格式化能力 = CLI 的能力**：当前 `henosis 0.0.1` 的 `format` 只做行尾/空白层面的规整，不重排代码；扩展不会替它补足。
- **只支持整篇格式化**：不提供 range formatting、多文件/工作区批量格式化（`--stdout` 只接受单个文件）。
- **没有工作区时**，`henosis.executable` 的相对路径按当前文档所在目录解析。
- Windows 上 PATH 命令名只支持 `.exe`（不使用 shell）。

## 语法着色自检（离线，不需要启动 VS Code）

```powershell
cd editors\vscode
npm run check:grammar   # = node tools/grammar-check/run.mjs
```

脚本用 `vscode-textmate` + `vscode-oniguruma` 直接加载 `syntaxes/henosis.tmLanguage.json`，把 `examples/` 下全部
`.henosis` 逐行 tokenize，并对照一张断言表（片段 → 期望 scope）。当前结果：**71 条断言 + 13 项结构自检全 PASS**，
设计表 41 个 scope 全部有覆盖。每次运行会把明细写到 [`tools/grammar-check/report.md`](tools/grammar-check/report.md)
（含每个示例的 token 概况、未命中任何 scope 的 token 清单）。

## 验收自检

在 `editors\vscode` 下：

```powershell
npm run compile          # 1. tsc 无错误（无输出即通过）
npm run check:grammar    # 2. TextMate 断言全 PASS
npm run check:format     # 3. 格式化纯逻辑校验，7 项全 PASS
npm run package          # 4. 能出 dist/vscode-henosis.vsix
npm run check            # = 1 + 2 + 3（整体回归）
```

手工验收：

1. `F5` 启动开发宿主，打开 `examples\basic\02-arithmetic.henosis`：后缀被识别、图标与着色正常。
2. 把文件故意改乱（加尾随空格 / 改成 CRLF），命令面板执行 `Henosis: Format File`，与直接跑 `henosis format --stdout <file>` 的 diff 为空。
3. `Shift+Alt+F` 与命令结果一致。
4. 打开 `examples\demos\02-some-candies.henosis`，`for i, x in arr with 3 parts`、`[ , , ]` 不会出现错误波浪线（阶段一没有诊断）。
5. 把 `henosis.executable` 改成不存在的路径，保存一次：只弹一次带“打开设置”的错误，不刷屏。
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
│   └── henosis.svg              单色语言图标（currentColor）
├── src/
│   ├── extension.ts             activate/deactivate、命令、格式化 provider、保存钩子
│   └── format.ts                与 VS Code 解耦的 CLI 调用层（可被 node 直接 import）
├── tools/
│   ├── format-check/run.mjs     纯 node 格式化校验（npm run check:format）
│   └── grammar-check/
│       ├── run.mjs              TextMate 离线校验（npm run check:grammar）
│       └── report.md            校验报告（脚本生成，勿手改）
├── scripts/
│   └── ensure-dist.mjs          打包前创建 dist/
├── .vscode/                     F5 调试与编译任务
├── README.md
└── CHANGELOG.md
```

## 实现说明（给维护者）

- `src/format.ts` 不 import `vscode`：解析可执行文件 → 写 LF 临时文件 → `spawn` → 读 stdout → 清理 → 归一化错误。永远返回结果对象，不抛异常。
- `src/extension.ts` 只做编辑器接线：命令、`DocumentFormattingEditProvider`、`onWillSaveTextDocument`；同一文档的进行中请求复用同一个 Promise。
- 失败一律保留原文；非空文档的 `--stdout` 输出为空视为失败，避免把文档清空（空文档除外）。
- 可执行文件缺失只提示一次；`henosis.executable` 变化后重置提示状态。

## 打包已知告警

`npx vsce package --no-dependencies` 目前会输出：

```text
 WARNING  LICENSE, LICENSE.md, or LICENSE.txt not found
```

`package.json` 的 `license` 是 `UNLICENSED`，仓库尚未提供 LICENSE 文件；上架 Marketplace 前需要补齐。