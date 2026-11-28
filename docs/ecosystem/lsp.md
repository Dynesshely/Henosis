# 语言服务器契约

`henosis lsp --stdio` 已实现基础功能（诊断 / 格式化 / 文档符号 / 基础补全）。本文同时是**接口规格**与实现现状记录。

## 启动

```
henosis lsp --stdio
```

- 通信：LSP over stdio（`Content-Length` 分帧）。
- 不做 socket / 端口模式（避免防火墙与多实例问题）。
- 进程退出条件：`exit` 通知或 stdin 关闭。

## 位置编码

LSP 规定 `Position.character` 以 **UTF-16 code unit** 计。仓库内部所有位置都是**字节偏移**（`Node.start` 指向 token 下标，token 带字节区间）。

> 实现者必须在 server 内部完成 byte ↔ UTF-16 转换，**不要**让客户端做。含 emoji 或中文注释的行是必测项。

## 能力清单

| 能力 | LSP 方法 | 状态 | 说明 |
|---|---|---|---|
| 诊断 | `textDocument/publishDiagnostics` | ✅ 已实现 | 数据来自 `check`：实参数目、成员访问、`?` 传播、符号重复定义 |
| 语义高亮 | `textDocument/semanticTokens/full` | ✅ 已实现（17 类 token） | 映射见 [semantic-tokens.md](semantic-tokens.md) |
| 补全 | `textDocument/completion` | ✅ 基础版（声明 + 关键字） | 场景见 [completion.md](completion.md) |
| 悬停 | `textDocument/hover` | ✅ 已实现（符号 + 内置词法 + 多词固定搭配） | 详见下节「悬停的返回约定」 |
| 跳转定义 | `textDocument/definition` | ✅ 已实现（本地 + 单层导入模块） | 依赖 `symbols::resolve` 的结果 |
| 文档符号 | `textDocument/documentSymbol` | ✅ 已实现 | 模块 → 类型 → 方法三层 |
| 格式化 | `textDocument/formatting` | ✅ 已实现（整文件替换） | 复用 `fmt::format_source`，整文件替换 |
| 折叠 | `textDocument/foldingRange` | ✅ 已实现 |
| 代码操作 | `textDocument/codeAction` | ✅ 已实现 |
| 代码操作细节 | — | 已实现 | 未使用变量加下划线前缀、类型名改 PascalCase |
| 签名提示 | `textDocument/signatureHelp` | ✅ 已实现 | 见下节「签名提示的 activeParameter 约定」 |
| 引用查找 | `textDocument/references` | ✅ 已实现（单文件） | 跨文件见 `lsp-references-plan.md` Step 4 |
| 重命名 | `textDocument/rename` + `prepareRename` | ✅ 已实现（单文件，含自校验） | 见下节「重命名的自校验」 |

未列出的能力一律不声明（`capabilities` 里不出现），避免客户端期待落空。

**扩展侧不维护第二份清单**：`editors/vscode/src/capabilities.ts` 的 `CAPABILITY_PROVIDERS`
是唯一名单，`run-capabilities.mjs` 与 `lsp-smoke/run.mjs` 都从它派生。
`lsp-smoke` 另有「源码键集合 ↔ `initialize` 返回键集合」的双向对账，
所以「声明了但没返回」与「返回了但源码没有」都会红。

## 签名提示的 `activeParameter` 约定

**命名实参按「声明里那个形参的序号」对齐，不是实参在调用里排第几。**

依据是 LSP 3.16 对 `SignatureInformation.activeParameter` 的规范原文：

> *If `null`, no parameter of the signature is active (for example a named argument
> that does not match any declared parameters).*

这句话成立的唯一前提，就是匹配上的命名实参取的是**声明里的序号**；
否则「对不上就不激活」无从区分。`check::check_call` 校验具名实参时也是拿 `signature.names` 对名字，同一条语义。

| 光标位置 | `activeParameter` |
|---|---|
| 第 N 个位置实参 | N（截断到 `total - 1`） |
| 命名实参 `f(s: 3)` 且声明里有 `s` | 声明里 `s` 的序号 |
| 命名实参的名字声明里没有 | **不返回**（不伪造位置，也不退回位置序号） |
| 在被调名上（`fo|o(...)`） | 不返回（整条结果 `null`） |

重载选择会利用标签：优先保留「有这个形参名」的声明。

**未闭合括号的调用返回 `null`**——`parser` 遇未闭合括号会把整个 postfix 回退、
连 `Name` 节点都不留，因此复用不了 `symbols::resolve`。
这里选择返回 `null` 而不是自造第二套名字解析（那正是 0035/0037 反复警告的「同一语义四份实现」）。

## 引用查找与重命名的符号身份

`references` 与 `rename` 的**作用单元不同，这是刻意的**：

| 能力 | 在问什么 | 作用单元 |
|---|---|---|
| `references` | 「这个**符号**被谁用」 | 符号表下标（`Resolved.target`） |
| `rename` | 「这个**名字**要改叫什么」 | 同作用域 + 同名（函数走 `overload::same_fn_name` 的 0004 折叠） |

所以同名重载：`references` 只列绑定的那一条，`rename` 全改。

「同作用域」不是新发明的规则——既有用例 `same_name_in_another_function_is_a_different_symbol` 已钉住
「`fn f` 里的 `x` 与 `fn g` 里的 `x` 是遮蔽关系，不是一个名字」。

### 已知边界（都明确拒绝，不静默）

| 位置 | 行为 |
|---|---|
| 空白 / 注释 / 无符号处 | `prepareRename` 返回 `null`（客户端禁用 F2） |
| 成员名（`todo.title` 的 `title`） | `null` —— 语法树里是 `Member::text`，没有 `Name` 节点，改只会改声明、改不到使用处 |
| import 别名（`as math` 的 `math`） | `null`，指向 Step 4（跨文件） |
| 限定调用（`math.add(...)`） | `null` —— `resolve` 给不出，不猜 |
| 新名非法 / 与已有符号冲突 | `RequestFailed(-32803)` + 中文理由（编辑器会把 message 显示给用户） |

### 重命名的自校验

改完在**编辑后的文本**上重跑 `parse` + `collect`，逐条比较：

| 检查 | 拒绝条件 |
|---|---|
| 重复声明 | `after.duplicates.len() > before.duplicates.len()` |
| 诊断 | `after.diags.len() > before.diags.len()` |
| 同作用域遮蔽 | 新名在本作用域已存在（`duplicates` 不覆盖变量，变量允许重复声明） |

名字比较不在 LSP 里做——`duplicates` 由 `symbols::same_declaration` 判，其函数名比较走 `overload::same_fn_name`。
**这是三层里唯一「不依赖测试就能自证」的设计。**

### 一条与「计划」相反的实测结论

`docs/lsp-references-plan.md` §3.4 原说「map 字面量的键是 `Name` 节点，`resolve` 会把它当引用」是假阳性。

**实测不成立**：`{ id: 1 }` 的键是**表达式**——`let id = 5` 时 `henosis run` 输出 `{5: 1}`。
所以 `resolve` 把它算作引用是**正确的**，`rename` 也应该改它。

因此没有去改 `symbols::walk_resolve`——**按原计划改反而会让 map 键漏改、改坏代码**。

## 诊断

- 每条诊断必须有 `range`、`severity`、`message`、`source: "henosis"`。
- 严重级别：语法/检查错误 `Error`；已知欠账（如未解析的标准库名字）不出诊断。
- **一次解析产出全部诊断**，不要按需分次计算。
- 解析失败时：只报语法错误，且**清空**上一次的语义诊断（避免残留）。

## 悬停的返回约定

**内容**：Markdown。第一行是签名代码块（或 `**关键字** x` / `**固定搭配** a b` 这种标记），空行后是说明。
客户端**原样透传**，不做二次加工（扩展侧不解析、不改写）。

**覆盖范围**（三层，命中顺序：多词搭配 → 符号 → 单词词法）：

| 层 | 例 | 说明来源 |
|---|---|---|
| 多词固定搭配 | `filled with` / `by ref` / `by value` / `on fail` / `expect error` / `is not` / `with N parts` | `lsp.rs` 的 `MULTIWORD_HOVER` 表 |
| 用户符号 | 变量、函数、记录、类、字段、方法 | `symbols::collect` 的结果（含类型与签名） |
| 内置词法 | 关键字、控制字、内建类型、内建函数、日志级别档位 | `describe_json()` / `stdlib_members` / `log::LEVELS`（**不得手抄**） |

**多词搭配的硬性约定**：

1. 光标落在搭配的**任一实词**上，返回的都是**同一条**整词说明；
2. `range` 必须从首词起点覆盖到末词终点（编辑器下划线要盖住整条搭配）；
3. 通配槽（`with N parts` 的 `N`）不触发搭配 hover —— 那个位置仍然按变量给提示；
4. 搭配不成立时（`by reference`、裸 `filled`）**回落到单词说明**，不许硬套。

## 补全的返回约定

- `CompletionItem.kind` 必须区分：`Variable` / `Field` / `Method` / `Function` / `EnumMember`（union 变体）/ `Keyword` / `Module`。
- 需要排序时给 `sortText`：局部（`0`）< 模块级（`1`）< import（`2`）< 标准库（`3`）。
- 前导点补全（`.to(.|`）只返回该选项集的成员，**不要**混入普通成员。

## 配置（`workspace/configuration`）

| 键 | 类型 | 默认 | 含义 |
|---|---|---|---|
| `henosis.checkOnSave` | boolean | `true` | 保存时跑 `check` |
| `henosis.formatOnSave` | boolean | `false` | 保存时格式化 |
| `henosis.maxDiagnostics` | number | `200` | 单文件诊断上限 |

## 失败与降级

- 解析器目前**没有错误恢复**：语法错误后可能整文件退化。因此 server 必须在解析失败时仍返回空的补全/高亮结果，而不是断开连接。
- server 崩溃不应导致扩展失效：客户端负责重启，最多 3 次，之后提示用户检查 `henosis` 路径。

## 版本

- `initialize` 返回 `serverInfo: { name: "henosis", version: <cargo 版本> }`。
- 协议版本跟随 LSP 3.17。
- 本项目处于原型阶段，**不承诺** LSP 接口的向后兼容；破坏性变更会写进 `docs/decisions/`。