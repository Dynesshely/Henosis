# 交接说明：实现 VS Code 扩展

> 这份文档假设你（下一个会话）**没有**本仓库的任何上下文。读完它 + 链接的四份文档，就可以开工。
>
> **状态提示（2026-12-03）**：阶段一与阶段二**都已完成**，`editors/vscode/` 不是骨架，而是
> 0.4.3 的正式扩展（CI 在本仓库打包 vsix）。下面的「阶段一/阶段二」保留为历史落地记录；
> 新增工作请直接看 [extension.md](extension.md) 与 [lsp.md](lsp.md)。

## 任务

为一个叫 **Henosis** 的编程语言实现 VS Code 扩展。

- 语言仓库（只读参考）：<https://github.com/Dynesshely/Henosis>
- 本机克隆：`D:\Projects\Dynesshely\Henosis`
- 扩展**就在本仓库**：`editors/vscode/`，`package.json` 已是 **0.4.3**（publisher `Dynesshely`），
  CI 在 `.github/workflows/vscode-extension.yml` 里 `npm run compile` + `check:grammar` + `vsce package`，
  并上传 `dist/vscode-henosis.vsix` 产物。没有独立的发布仓库——
  不要再按「新建仓库、从骨架开始」理解本文；下面是**当初**的落地步骤，两阶段均已完成。

## 先读这四份（按顺序）

| 文档 | 为什么读 |
|---|---|
| [README.md](README.md) | 硬约束：扩展不实现语言逻辑 |
| [extension.md](extension.md) | 目录结构、package.json 要点、两阶段落地 |
| [textmate.md](textmate.md) | 41 个 scope 与**可直接加载的 grammar 骨架** |
| [completion.md](completion.md) / [semantic-tokens.md](semantic-tokens.md) | 阶段二要用的约定 |

`lsp.md` 记录服务端契约；阶段一不用读，阶段二对接时以此为准。

## 阶段一（现在就能做完）

1. ~~新建仓库~~（已不适用：扩展就在本仓库 `editors/vscode/`），按 [extension.md](extension.md) 的目录结构搭骨架。
2. `contributes.languages`：id `henosis`、扩展名 `.henosis`。
3. `contributes.grammars`：把 [textmate.md](textmate.md) 第 3 节的 JSON 存成 `syntaxes/henosis.tmLanguage.json`。
4. `language-configuration.json`：行注释 `//`、`()[]{}` 自动闭合、续行缩进。
5. 命令 `henosis.formatFile`：写临时文件 → 调 `henosis format --stdout <tmp>` → 整篇替换。
6. 图标可选；没有图标不阻塞。

**阶段一不写任何 LSP 代码。**

## 阶段二（服务端已就绪）

`henosis lsp --stdio` **已可用**（诊断 / 语义高亮 / 格式化 / 补全 / 悬停 / 跳转 / 折叠 / 修复）。接入方式：

- `vscode-languageclient`，documentSelector `{ language: 'henosis' }`
- 启动命令 `<henosis.executable> lsp --stdio`
- 失败降级为"仅语法高亮"，重启最多 3 次

## 你需要知道的语言事实（最小集）

| 项 | 值 |
|---|---|
| 文件后缀 | `.henosis` |
| 注释 | `//` 行注释（`/* */` 词法器支持但示例没用） |
| 字符串 | 只有 `"`；多行用 `"""`；插值 `{expr}`；转义 `\{` |
| 标识符 | **允许连字符**（`user-count`、`positive-only`），因此 `x-1` 是一个名字 |
| 命名约定 | 类型 PascalCase；方法 camelCase（首字母折叠后同一标识符）；常量放在 `Type.Constants` 下并用 PascalCase；私有成员 `prv_` 前缀；修饰器 kebab-case |
| 类型简写 | `Integer`/`int`、`Number`/`number`、`String`/`string`、`Boolean`/`bool`、`Decimal`/`decimal` |
| 运算符（易错） | `|>` `??` `?.` `=>` `->` `**` `..` `...` `+=` |
| 特殊语法 | 前导点隐式成员 `.to(.upper)`、修饰器 `int with 32b`、扁平循环 `for x in A for y in B { }`、分区 `for i, x in arr with 3 parts`、空槽列表 `[ , , ]` |
| 原始字符串 | `r"..."` / `r#"..."#`，用于 JSON 与正则（见 [0014](../decisions/0014-raw-strings.md)） |
| 模块 | `namespace a.b.c`（由文件结构决定）、`using a.b.c`、`import a.b.c as x show/hide`（见 [0021](../decisions/0021-module-system.md)） |
| 完整语法 | [`../decisions/0004-syntax-baseline.md`](../decisions/0004-syntax-baseline.md)（唯一事实源），另见 [roadmap](../roadmap.md) |

## 怎么验证

语言仓库里的可执行文件（如果本机已构建）：

```powershell
cd D:\Projects\Dynesshely\Henosis
pwsh -NoProfile -File .\scripts\cargo.ps1 build
.\target\debug\henosis.exe format --stdout examples\basic\02-arithmetic.henosis
```

> 为什么用封装脚本：本机某个 MSVC 工具集缺 `msvcrt.lib`，脚本会挑一个完整的。详见 [`../dev-environment.md`](../dev-environment.md)。

用于肉眼回归的示例（都在语言仓库 `examples/` 下）：

| 文件 | 看点 |
|---|---|
| `basic/02-arithmetic.henosis` | 数字分隔符、运算符、类型标注 |
| `basic/04-strings.henosis` | 插值、`\{` 转义、`"""` 多行、grapheme |
| `basic/13-numerics-and-decorators.henosis` | `with 32b, unsigned` 修饰器、`0xFFFF_FFFF` |
| `demos/01-prettier-loop.henosis` | `for(x) =>` 标记、字符串插值 |
| `demos/02-some-candies.henosis` | `for i, x in arr with 3 parts`、`[ , , ]` |
| `scenarios/01-web-api.henosis` | 长链式、`?.`、命名实参 |

## 已知坑（照抄即可，不必重新踩）

1. **TextMate 无法区分** `Attack =>`（switch 分支）与 `x =>`（lambda）——正则层面同形，交给阶段二的语义高亮，不要用更复杂的正则硬凑。
2. **`1...9`** 不能被吃成 `1.` + `..`：小数规则写 `\.[0-9]`。
3. **关键字边界**必须 `(?<![\w-])(?![\w-])`，否则 `not-zero` 里的 `not` 会误命中。
4. **行尾**：语言仓库强制 LF（`.gitattributes`）；扩展写临时文件时不要引入 CRLF，否则 `format` 会把整篇判定为"需要格式化"。
5. **不要在扩展里重写格式化规则**——规则在 `0004`，且随语言演进；扩展只调用 CLI。

## 交付物清单

- [ ] 仓库可 `F5` 启动 Extension Development Host
- [ ] `.henosis` 被识别，语法着色覆盖上述六个示例
- [ ] `Henosis: Format File` 与 `henosis format --stdout` 结果一致
- [ ] 语法错误时编辑器不崩溃、不刷屏
- [ ] `README.md` 写明安装方式与 `henosis.executable` 配置

## 遇到冲突怎么办

文档与语言仓库的实现冲突时，**以 `examples/` 与 `0004` 为准**，并在语言仓库开 issue 说明，不要在扩展里绕开——绕开会产生第二套"事实"。