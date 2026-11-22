# Changelog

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
  `documentSelector` 为 `{ language: 'henosis' }` 加 `{ scheme: 'file', pattern: '**/*.henosis' }`。
- 输出通道 **`Henosis Language Server`**：服务端 stderr、协议错误、客户端生命周期日志都在这里；命令 `Henosis: Show Language Server Log` 直达。
- 设置项 `henosis.lsp.enabled`（默认 `true`）：关闭后完全不启动子进程，回到 0.1.0 行为。
- 设置项 `henosis.lsp.trace`（`off` / `messages` / `verbose`，默认 `off`）：转给 `client.setTrace`，改配置立即生效。
- 补全 / 诊断 / 语义高亮 / 悬停 / 跳转定义 / 文档符号 / 服务端格式化全部由语言服务器提供；客户端原样透传
  `detail` / `documentation` / `kind`，只跟随服务端 `initialize` 声明的 `triggerCharacters`（客户端不增不减），不做 `resolveProvider`。

### 变化

- **格式化归属**：LSP 可用时**不再注册** CLI 的 `DocumentFormattingEditProvider`，改由服务端 `textDocument/formatting` 负责
  （CST + 运算符空格归一，比 CLI 的 `format --stdout` 强）。LSP 不可用时仍走原来的 CLI provider，代码未改。
- `Henosis: Format File`：LSP 可用时通过 `vscode.executeFormatDocumentProvider` 取编辑并应用；否则走 CLI。失败一律保留原文 + 提示。
- `henosis.formatOnSave` 与 `editor.formatOnSave` 的不双跑逻辑在 LSP / CLI 两条路径上都成立。
- 打包改为 **esbuild bundle**：`npm run bundle` 把 `src/extension.ts` 打成 `out/extension.js`，并单独打 `src/format.ts` → `out/format.js`；
  `vscode:prepublish` = `tsc -p . --noEmit` + bundle。`vscode-languageclient` 因此可以继续用 `vsce package --no-dependencies`。
- `npm run compile` 仍可用（typecheck + bundle）；`npm run watch` 改为 esbuild watch。
- 版本升到 `0.2.0`；运行时依赖 `vscode-languageclient@^9.0.1`（与 `engines.vscode: ^1.85.0` 兼容）。

### 降级与重启

- 启动失败（找不到可执行文件 / 进程立刻退出 / `initialize` 失败）→ 降级为「仅语法高亮 + CLI 格式化」，
  弹一次带「打开设置」「查看日志」的提示；每次「故障 → 恢复」周期只提示一次，**不刷屏**。
- 重启最多 3 次，间隔 1s / 2s / 4s；用尽后保持降级，等用户修正 `henosis.executable` 或重载窗口。
- `vscode-languageclient` 自身的 `force` 级通知被压成输出通道日志（`QuietLanguageClient`），避免与降级提示重复弹窗。
- 修改 `henosis.lsp.enabled` / `henosis.executable` 后提示重载窗口。

### 测试

- `tools/lsp-smoke/run.mjs`（`npm run check:lsp`）：纯 Node spawn `<exe> lsp --stdio`，按 `Content-Length` 分帧，
  断言 `initialize` 的 capabilities、`publishDiagnostics`、`semanticTokens/full` 非空、`documentSymbol` / `formatting` / `definition`、
  语法错误的诊断形状，以及 `shutdown` / `exit` 收尾。**不依赖 VS Code**。
- `tools/degradation-check/`（`npm run check:degradation`）：用极简 `vscode` 替身直接跑 `out/extension.js`，
  验证降级路径（只提示一次、CLI provider 保留、重启严格 1s/2s/4s 共 3 次）、`henosis.lsp.enabled = false` 路径
  （不启动子进程、不报错）与 LSP 优先路径（CLI provider 注销、命令走服务端）。
- `npm run check` = compile + grammar + format + lsp + degradation。
- 原有 `tools/format-check/run.mjs` 仍 7/7 全 PASS。

## 0.1.0

### 新增

- 语言注册：`.henosis` → 语言 id `henosis`，含单色语言图标 `icons/henosis.svg`。
- 语言配置：`//` 行注释、`()[]{}` 自动闭合与包裹、续行缩进、区域折叠。
- TextMate 语法着色（`syntaxes/henosis.tmLanguage.json`，scope `source.henosis`）。
- 命令 `Henosis: Format File`（`henosis.formatFile`）：调用 `henosis format --stdout` 并用输出整篇替换文档。
- `DocumentFormattingEditProvider`：支持 `Shift+Alt+F` 与 `editor.formatOnSave`。
- 设置项 `henosis.executable` / `henosis.formatOnSave`（保存前格式化）。
- 失败兜底：CLI 非 0 退出 / 超时 / 输出为空时保留原文；可执行文件缺失只提示一次并可跳转设置。
- 行尾安全：送给 CLI 的永远是 LF，写回时按文档原 EOL 还原。
- 并发去重：同一文档的格式化请求复用同一次 CLI 调用。
- `tools/format-check/run.mjs`：纯 Node 校验（与 CLI 逐字节一致、幂等、CRLF、缺失可执行文件、语法错误、含空格路径、超时）。

### 说明

- 本版本是阶段一：**不包含任何 LSP 代码**，没有诊断、补全、跳转与语义高亮。
- 扩展不实现语言逻辑，格式化规则完全来自 `henosis` 可执行文件。