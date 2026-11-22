# VS Code 扩展骨架

面向扩展作者：如何把 `henosis` 变成可用的编辑器体验。

## 仓库形态

建议**独立仓库** `Dynesshely/vscode-henosis`，不要放进语言仓库：

- 语言仓库只提供 `henosis` 可执行文件与规范；
- 扩展按版本依赖 CLI，两者发布节奏不同。

## 目录

```
vscode-henosis/
  package.json
  syntaxes/henosis.tmLanguage.json
  language-configuration.json
  src/extension.ts
  src/client.ts            LSP 客户端（阶段二）
  icons/henosis.svg
```

## package.json 要点

```jsonc
{
  "name": "vscode-henosis",
  "displayName": "Henosis",
  "engines": { "vscode": "^1.85.0" },
  "activationEvents": ["onLanguage:henosis"],
  "main": "./out/extension.js",
  "contributes": {
    "languages": [{
      "id": "henosis",
      "aliases": ["Henosis", "henosis"],
      "extensions": [".henosis"],
      "configuration": "./language-configuration.json",
      "icon": "./icons/henosis.svg"
    }],
    "grammars": [{
      "language": "henosis",
      "scopeName": "source.henosis",
      "path": "./syntaxes/henosis.tmLanguage.json"
    }],
    "commands": [
      { "command": "henosis.formatFile", "title": "Henosis: Format File" }
    ],
    "configuration": {
      "title": "Henosis",
      "properties": {
        "henosis.executable": { "type": "string", "default": "henosis" },
        "henosis.formatOnSave": { "type": "boolean", "default": false }
      }
    }
  }
}
```

`language-configuration.json` 至少包含：行注释 `//`、括号对、`(` `[` `{` 自动闭合、续行缩进规则。

## 阶段一：无协议实现

1. 语言注册 + TextMate 语法（[textmate.md](textmate.md)）。
2. `henosis.formatFile`：把当前文档写入临时文件 → 调 `henosis format --stdout <tmp>` → 用返回内容整篇替换。
   - 不要自己实现格式化；格式化规则在 [`0004`](../decisions/0004-syntax-baseline.md)。
   - 失败时保留原文并提示 stderr。
3. 可选：状态栏显示 `henosis stats` 的摘要（便于调试 corpus）。

## 阶段二：接 LSP

- 依赖 `vscode-languageclient`，documentSelector `{ language: 'henosis' }`。
- 启动命令：`<henosis.executable> lsp --stdio`，启动失败时降级为"仅语法高亮"，并给出一次性的提示。
- 语义高亮需要 `semanticTokens` 的 legend 与服务端一致（见 [semantic-tokens.md](semantic-tokens.md)）。
- 重启策略：最多 3 次，间隔 1s / 2s / 4s。

## 打包与发布

- `@vscode/vsce package`，产物 `.vsix`。
- 不需要在扩展里打包 `henosis` 二进制（体积与平台矩阵都不可控）；改为**检测 + 引导**：找不到可执行文件时提示安装并给出链接。
- Marketplace 发布前需要有 LICENSE 与图标；本项目尚无 LICENSE，发布前先与语言仓库对齐。

## 验收清单

- [ ] `.henosis` 文件被识别为 Henosis，图标正确。
- [ ] 打开 `examples/basic/02-arithmetic.henosis`，数字、注释、运算符、类型着色正确。
- [ ] 打开 `examples/basic/13-numerics-and-decorators.henosis`，`with 32b, unsigned` 的修饰器与数字后缀着色正确。
- [ ] 打开 `examples/demos/01-prettier-loop.henosis`，`for(x) =>` 标记与字符串插值着色正确。
- [ ] 命令面板执行 `Henosis: Format File`，格式化结果与 `henosis format --stdout` 一致。
- [ ] 故意制造语法错误，编辑器不崩溃、不刷屏。
