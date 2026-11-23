# Changelog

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