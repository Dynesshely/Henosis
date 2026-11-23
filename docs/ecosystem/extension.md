# VS Code 扩展实现

面向扩展维护者：把 `henosis` 变成编辑器体验的**全部约束**。

> 一句话定位：**扩展只是绑定层**。补全、诊断、语义高亮、格式化 100% 由 `henosis` 可执行文件提供；
> 扩展负责启动进程、说 JSON-RPC、渲染结果、定位二进制。唯一允许的正则层是 TextMate 语法着色。

## 仓库位置

扩展在**语言仓库内**：`editors/vscode/`（早期文档建议独立仓库，已废弃——扩展与 CLI 必须同步演进，
同仓能让「改了语法就同步 LSP/补全/lint/格式化」变成一次提交。）

## 目录

```text
editors/vscode/
  package.json                 清单：语言、语法、命令、配置、configurationDefaults
  language-configuration.json  注释、括号、缩进、折叠
  syntaxes/henosis.tmLanguage.json
  icons/                       语言图标（light/dark）、市场图标、横幅
  src/extension.ts             激活、命令、格式化归属切换
  src/client.ts                语言服务器生命周期（副本、重连、静默、能力快照）
  src/supervisor.ts            重连策略（退避、计数、稳定窗口）—— 纯逻辑、时钟可注入
  src/serverCopy.ts            可执行文件副本（mtime+size 指纹）
  src/toolchain.ts / toml.ts   可执行文件定位与 henosis.toml 解析（ADR 0029）
  src/capabilities.ts          服务端能力渲染与 API 门禁
  src/format.ts                CLI 格式化与路径解析（不 import vscode）
  src/logger.ts                输出通道 + 持久化日志
  tools/                       离线校验：语法 / 格式化 / LSP / 补全 / 降级 / 能力 / 漂移
```

## package.json 要点

```jsonc
{
  "engines": { "vscode": "^1.85.0" },
  "activationEvents": ["onLanguage:henosis"],
  "main": "./out/extension.js",
  "contributes": {
    "languages": [{
      "id": "henosis", "aliases": ["Henosis", "henosis"], "extensions": [".henosis"],
      "configuration": "./language-configuration.json",
      "icon": { "light": "./icons/henosis-light.svg", "dark": "./icons/henosis-dark.svg" }
    }],
    "grammars": [{ "language": "henosis", "scopeName": "source.henosis",
                   "path": "./syntaxes/henosis.tmLanguage.json" }],
    "configurationDefaults": { "[henosis]": { "editor.semanticHighlighting.enabled": true } },
    "commands": [
      { "command": "henosis.formatFile", "title": "Henosis: Format File" },
      { "command": "henosis.restartLanguageServer", "title": "Henosis: Restart Language Server" },
      { "command": "henosis.showLanguageServerLog", "title": "Henosis: Show Language Server Log" },
      { "command": "henosis.showServerCapabilities", "title": "Henosis: Server Capabilities" },
      { "command": "henosis.selectExecutable", "title": "Henosis: Select Executable…" }
    ]
  }
}
```

**`icon` 必须是 `{ light, dark }` 对象**。写成单个字符串时 VS Code 会判定整条 `languages` 贡献非法并丢弃——
表现为「语言没注册、grammar 报 unknown language」，而且只有重载后才看得到错误。

## 可执行文件定位（ADR 0029）

从**入口文件所在目录向上逐级查找** `henosis.toml`（取最近的一个），解析顺序**先到先得、不合并**：

1. 环境变量 `HENOSIS_EXE`
2. `[toolchain].executable`（相对路径相对 **toml 所在目录**）
3. 设置 `henosis.executable`（支持 `${workspaceFolder}` / `${env:NAME}`，由扩展展开）
4. `PATH` 上的 `henosis`

错误处理与 CLI 一致：文件不存在静默用默认；**TOML 语法错误报行号且不回退**；未知键警告、未知段忽略；
`executable` 指向不存在时列出尝试过的路径。

## 语言服务器

- 启动命令 `<exe> lsp --stdio`，documentSelector `{ language: 'henosis' }`。
- **从副本启动**：先把 exe 复制到扩展存储目录（副本名带 mtime+size 指纹），再 spawn 副本。
  这样别的进程 rebuild `target\debug\henosis.exe` 时不会被运行中的进程锁住；源文件变化会自动重新复制并重启。
- **退出是可恢复事件**：1s / 2s / 4s / 8s / 16s（上限 30s）退避重连，最多 10 次且累计满 5 分钟才降级；
  期间只在状态栏提示、不弹错误框；任意一次稳定存活 60s 即重置预算。
- **库的弹窗一律压进日志**：`vscode-languageclient` 在初始化失败、服务端 `window/showMessage`、retry 分支都会**绕过**
  被覆盖的 `error()` 直接调 `showErrorMessage`；扩展自己的提示走独立通道，保证「该提示时提示、崩溃时不刷屏」。
- 崩溃诊断写进 `%APPDATA%\Code\logs\<会话>\windowN\exthost\Dynesshely.vscode-henosis\henosis.log`：
  退出码（含 hex）、存活时长、服务端 stderr 末 50 行、实际 spawn 的副本与**源构建时间**。

## 能力协商与漂移

- 补全的 `triggerCharacters`、`resolveProvider`、`semanticTokens` legend、格式化/符号/悬停能力**全部由服务端声明**，扩展不硬编码。
- `henosis describe --json` 导出语言清单（关键字、类型、别名、运算符、修饰器…）。
  `tools/describe-drift` 用它比对 TextMate 的白名单：**describe 有而 grammar 没有 → 失败**（扩展落后）；
  grammar 有而 describe 没有 → 只提示（过渡期别名，如 String/Text 并存）。
- 服务端可选提供 `capabilities.experimental.henosis.api`（整数）。高于扩展支持上限时只警告一次并提示升级，不阻断。
- `Henosis: Server Capabilities` 输出服务端声明 + 实际运行的二进制（路径、构建时间、大小）+ 进程状态，
  用来区分「服务端没能力」「二进制旧」「客户端没接」三类问题。

## 格式化

- 服务端可用：走 `textDocument/formatting`；不可用：回退 `henosis format --stdin`（stdin 管线，不落临时文件）。
- 两种情况都**不实现格式化规则**；`henosis.format.reindent` 只决定是否追加 `--reindent` / 传给服务端。
- 送给格式化器的文本统一成 LF；写回按文档原 EOL 还原。

## 打包与发布

- esbuild 打包（`out/extension.js` 自包含，外部化 `vscode`），vsix 不依赖 `node_modules`。
- 不打包 `henosis` 二进制：改为「检测 + 引导」，缺失时提示安装并指向 `henosis.executable`。
- Marketplace 发布前需要 LICENSE；仓库目前没有，发布前先与语言仓库对齐。

## 验收

```powershell
cd editors/vscode
npm run check   # 类型检查 + 打包 + 全部离线校验（见 tools/）
npm run package # 产出 dist/vscode-henosis.vsix
```

- [ ] `.henosis` 识别为 Henosis，图标（light/dark）正确
- [ ] `02-arithmetic` / `13-numerics-and-decorators` / `demos/01` 着色正确
- [ ] 用户定义函数、成员、方法有语义高亮（全局关掉 `editor.semanticHighlighting.enabled` 时本语言仍生效）
- [ ] `todo.` / `Regex.` / `name.to(.` / `greet(` 补全符合 `completion.md`
- [ ] `Henosis: Format File` 与 `henosis format --stdin` 一致；`Shift+Alt+F` 一致
- [ ] 制造语法错误：不崩溃、不刷屏，诊断来自服务端
- [ ] 替换 `target\debug\henosis.exe` 后，扩展自动重连并运行新版本
