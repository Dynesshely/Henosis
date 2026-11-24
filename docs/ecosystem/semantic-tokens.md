# 语义高亮（Semantic Tokens）

`henosis lsp` 的语义高亮契约：图例、映射、与 TextMate 的分工、返回形态。补全见 [completion.md](completion.md)，协议总览见 [lsp.md](lsp.md)。

只用 VS Code / LSP 的**标准** token type 与 modifier，不引入自定义类型——自定义类型在多数主题里没有颜色，等于没做。

## 1. Token types（图例，顺序即下标）

| # | type | 用于 | 默认发送 |
|---|---|---|---|
| 0 | `namespace` | 模块路径 `@std/web/server`；`import … as json` 的别名 | ✅ |
| 1 | `type` | `type Shape2D = …` 的别名；基础类型名 `String` / `Integer` / `List`（简写 `string` / `int` 同） | ✅ |
| 2 | `class` | `class TodoStore` 的声明与引用 | ✅ |
| 3 | `interface` | `interface Error` 的声明，以及 `implements Error` 里的引用 | ✅ |
| 4 | `struct` | `record Todo` 的声明与构造调用 | ✅ |
| 5 | `enumMember` | union 变体 `Attack` / `Circle`：声明、switch 模式、当值使用 | ✅ |
| 6 | `parameter` | 形参、lambda 形参、主构造参数、命名实参标签 | ✅ |
| 7 | `variable` | `let` / `var` / `const` 绑定、`for` 绑定、switch 模式绑定、import 的具名绑定 | ✅ |
| 8 | `property` | `record` / `class` 字段，`.title` / `?.title` 成员访问 | ✅ |
| 9 | `function` | 模块级 `fn` | ✅ |
| 10 | `method` | 类型体内的 `fn`，以及经类型或值访问的成员方法 | ✅ |
| 11 | `keyword` | 关键字，以及 `true` / `false` / `null` | ✅ |
| 12 | `string` | `"…"` / `"""…"""` | ❌（TextMate 负责） |
| 13 | `number` | `1_000_000`、`0xFFFF_FFFF`、反引号数字 `1,000,000` | ❌（同上） |
| 14 | `comment` | `// …` | ❌（同上） |
| 15 | `operator` | `+ - * / % mod **`、`and or not is`、`==`、`..`、`...`、`=>`、`->`、`\|>`、`??`、`=` | ✅ |
| 16 | `decorator` | `with` 后的修饰器名；`decoration-set` 体里的成员名 | ✅ |

- **record 用 `struct`**：`record` 是数据形状（0004 的 `record` + `view` 形态），与 `class` 的对象语义分开，主题才能分别着色。主题若没定义 `struct` 规则，接受与 `class` 同色，不为此加自定义类型。
- **union 变体用 `enumMember`**：语言的封闭集合是 union（`type Action = Attack | Defend`），没有 `enum` 关键字；变体在 `symbols.rs` 里登记为 `variant`，语义层据此发 `enumMember`。
- string / number / comment 留在图例里但默认不发送：它们与 TextMate 完全重叠，重复发送只会让主题选择变得不可预测（§4）。

## 2. Token modifiers

| 修饰符 | bit | 何时加 |
|---|---|---|
| `declaration` | 0 | 每个**声明名字**的 token：类 / 记录 / 接口 / 类型别名 / 函数 / 形参 / 绑定 / 字段 / 变体 / 修饰器 |
| `definition` | 1 | 声明同时给出实现或初值：函数有 `{ }` 或 `=>` 体、绑定有右值、字段有默认值（如 `createdAt: DateTime = DateTime.now()`） |
| `readonly` | 2 | 仅 `let` 与 `const`（0004：`let` 不可重赋值）；`var` 不标；字段的可写性未定，不标 |
| `static` | 3 | 接收者是类型名的成员：`Integer.parse`、`DateTime.now`、`Math.Constants.Pi`、`String.cases`。模块级 `fn` 不是类型成员，不标 |
| `defaultLibrary` | 4 | 标准库符号（`String`、`List`、`parse`、`upper`、`ISO_8601`）与语言内建 `print`；用户代码一律不标 |

- `declaration` / `definition` / `readonly` 只出现在**声明处**；引用处只保留 `static` 与 `defaultLibrary`，避免同一个名字在文件里反复高亮。
- `prv_` 不新增修饰符：VS Code 的 `modification` 语义不符，私有性由补全与诊断表达，色调由 TextMate 的名字前缀规则负责。

## 3. 映射规则

| 语法构造 | type | modifiers |
|---|---|---|
| `import @std/web/server` 的路径 | namespace | declaration |
| `import @std/data/json as json` 的 `json` | namespace | declaration, defaultLibrary |
| `import { App, Router } from …` 的每个绑定 | variable | declaration（模块索引就绪后按导出种类改） |
| `class TodoStore` | class | declaration, definition |
| `record Todo` | struct | declaration, definition |
| `interface Error` | interface | declaration, definition |
| `type Shape2D = Circle \| Square` 的 `Shape2D` | type | declaration, definition |
| union 变体 `Circle`（声明 / 模式 / 当值） | enumMember | declaration, definition（引用处去掉这两个） |
| 模块级 `fn todoFrom` | function | declaration, definition |
| 类型体内 `fn findAll()` | method | declaration, definition |
| 形参 `row`；lambda 的 `x`；主构造 `let detail` | parameter | declaration |
| 命名实参 `add(a: 1)` 的 `a` | parameter | —（引用） |
| `let name` / `const MAX_RETRIES` | variable | declaration, definition, readonly |
| `var total` | variable | declaration, definition |
| 内建 `builtIn`（`builtIn.modules`） | variable | defaultLibrary（与 TextMate 的 `support.variable` 对齐） |
| `for (index, value) in`；`switch` 模式 `Square(s)` 的 `s` | variable | declaration |
| 字段 `title: String` | property | declaration（带默认值再加 definition） |
| `scores.get(key: "ada")` 的 `get` | method | —（引用；接收者是类型名时再加 static） |
| `Integer.parse` 的 `parse` | method | static, defaultLibrary |
| `Integer.Constants.Max` / `Math.Constants.Pi` / `Time.Constants.Iso8601` | property | static, readonly, defaultLibrary |
| `Math` / `Time` / `Json` / `Regex` 等标准库门面（含 `Math.Constants.Pi` 的接收者） | type | defaultLibrary |
| `return 42`、裸 `return`、`assert cond` | keyword | —（一元运算符形态，但按关键字着色，与 TextMate 的 `keyword.control` / `keyword.other.test` 对齐） |
| 前导点隐式成员 `.upper` / `.inGrapheme` / `.list` | enumMember | defaultLibrary（与 TextMate 的 `variable.other.enummember` 对齐） |
| `with positive-only` | decorator | —（声明在 `decoration-set` 体内时 declaration） |
| 关键字与 `true` / `false` / `null` | keyword | — |
| 运算符（含词形 `and` / `or` / `not` / `is` / `mod`） | operator | — |

- 同一个名字的声明与引用用**同一 type**；只有修饰符不同。`32b` / `64b` 是数字单位后缀，TextMate 已用 `keyword.other.unit` 覆盖，语义层不发送。
- 接收者是类型名的成员（`Integer.parse`、`DateTime.now`）用 `static`；接收者是值的成员（`scores.get`、`name.to`）不带 `static`。语义层只按"接收者是不是模块级类型名"判定，不做类型推导。
- **`Math` / `Time` 用 `type`，不用 `namespace`**：`namespace` 在本语言专指模块路径 `@std/…` 与 `import … as x` 的别名（§1），而 `Math` / `Time` 是标准库门面、与 `Integer` / `List` 同类，成员（`Constants.Pi`）也是静态成员。统一发 `type` + `defaultLibrary` 后，"接收者是类型名 ⇒ 成员带 `static`"这条判定对门面与内建类型完全一致，不必为门面另开分支。
- 两级命名空间（`Math.Constants.Pi` 的 `Constants`）不是独立类型，成员表里以 `Constants.Pi` 这种带点名字登记；语义层取首段识别接收者，因此 `Constants` / `Pi` / `Iso8601` 都是 `property` + `static` + `readonly` + `defaultLibrary`。

## 4. 与 TextMate 的分工

TextMate 负责"立刻能用"的着色：纯正则与单行状态机，不需要符号表，打开文件即有颜色。语义高亮只负责**需要符号表才能判断**的部分。

| 内容 | TextMate | 语义高亮 |
|---|---|---|
| 注释 / 字符串 / 数字 / 运算符 / 关键字 | ✅ | 默认不发送 |
| 普通标识符 | ✅ 单色 | ✅ 区分 variable / property / parameter / function / method / class / struct / enumMember |
| `"""` 多行字符串 | ✅（状态机） | 不发送 |
| 字符串插值 `{expr}` | 整体按字符串着色 | 不发送：`Str` 未拆 token，定位不到插值内部（architecture.md 已知限制） |
| `Attack` 变体 vs `x =>` 的 `x` | ❌ 都是普通标识符 | ✅ enumMember vs parameter（`symbols.rs` 把变体登记为 `variant`） |
| `Todo` 声明 vs `Todo(...)` 构造 | ❌ | ✅ 同一 struct 着色 |
| 标准库名字 | ❌ | ✅ defaultLibrary |
| `with` 后的修饰器 | 正则只能按词形猜 | ✅ decorator（能查到 `decoration-set` 成员时） |

触发条件：

- 只有 `parse(src).diags.is_empty()` 时才发送语义 token；否则返回空 `data`，保留 TextMate 着色。解析器没有错误恢复（lsp.md），半解析得到的区间会错位。
- 不做 push；客户端请求 `semanticTokens/full` 时才计算。编辑过程中文本立刻由 TextMate 着色，语义层晚一帧刷新是预期行为。
- 每次全量计算，不做增量缓存（corpus 规模下耗时在毫秒级）。

## 5. 实现接口约定

`initialize` 只声明 legend 与 `full`，**不声明** `range` 与 `full/delta`（本期不实现）：

```json
{ "semanticTokensProvider": {
    "legend": {
      "tokenTypes": ["namespace", "type", "class", "interface", "struct", "enumMember",
                     "parameter", "variable", "property", "function", "method", "keyword",
                     "string", "number", "comment", "operator", "decorator"],
      "tokenModifiers": ["declaration", "definition", "readonly", "static", "defaultLibrary"]
    },
    "full": true
} }
```

- 请求 `textDocument/semanticTokens/full` → `{ "resultId": "<documentVersion>", "data": [ … ] }`。`resultId` 留给将来的 `full/delta`，本期客户端忽略。
- `data` 每 5 个整数一组：`[deltaLine, deltaStartChar, length, tokenType, tokenModifiers]`。`deltaLine` 是与上一条起始行的差（首条相对第 0 行）；`deltaStartChar` 在 `deltaLine > 0` 时是绝对列、为 0 时是与上一条起始列的差；`length` 以 UTF-16 code unit 计；`tokenType` 是图例下标；`tokenModifiers` 是位掩码（bit `i` 对应 `tokenModifiers[i]`）。
- 编码示例：`let name: String = "ada"`（第 0 行；字符串不发送）

| 名字 | 起始列 | length | 元组 |
|---|---|---|---|
| `let` | 0 | 3 | `(0, 0, 3, keyword, 0)` |
| `name` | 4 | 4 | `(0, 4, 4, variable, 7)` |
| `String` | 10 | 6 | `(0, 6, 6, type, 16)` |

掩码：`declaration = 1`、`definition = 2`、`readonly = 4`、`static = 8`、`defaultLibrary = 16`，所以 `name` 是 `1+2+4 = 7`，`String` 是 `16`。

- token 按 (line, start) 升序且互不重叠；跨行 token 必须按行拆分。本期不发送字符串与注释，因此没有跨行 token。
- 位置来源：`Token.start/end` 是 UTF-8 字节偏移，`Node.start/end` 是 token 下标；到 UTF-16 的换算在 server 内完成（lsp.md 的位置编码）。
- 降级：解析失败、请求超时、文档未打开 → 返回 `{ "data": [] }`，不返回错误、不断连接。
- 图例一致性：扩展不要硬编码下标，`vscode-languageclient` 会从 `initialize` 读取 legend（[extension.md](extension.md)）。