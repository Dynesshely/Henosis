# Changelog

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
