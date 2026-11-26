# 智能补全

面向 `henosis lsp` 的实现者。补全的语言知识只有一个来源：`henosis` 前端（`lexer` / `parser` / `symbols`）。扩展不写任何补全规则（硬约束见 [README.md](README.md)）。

## 1. 补全来源与优先级

同一名字出现在多层时只保留最内层——语言规定后声明取代前值（0004），补全与 `symbols::resolve` 用同一条规则。

| 序 | 来源 | 数据来源 | 例子 |
|---|---|---|---|
| 1 | 局部变量 | 光标所在函数作用域内的 `binding`：`let` / `var` / `const` / `for` 绑定 / `switch` 模式绑定 | `doubled` |
| 2 | 形参 | 同一作用域内的 `param` | `row`、`title` |
| 3 | 外部层绑定 | 沿 `SymbolTable.scopes` 父链向外找到的函数体绑定 | lambda 里的外层变量 |
| 4 | 模块级声明 | 作用域 0 的 `fn` / `class` / `record` / `interface` / `type` / `view` / `macro` / `variant` / 顶层绑定 | `Todo`、`todoFrom` |
| 5 | import 绑定 | `ImportBinding`：`import { … } from`、`import … as x`、隐式最后一段 | `json`、`App` |
| 6 | 标准库 | `docs/stdlib` 门面表（尚未进符号表，见 §5） | `String`、`Integer`、`.to(.upper)` |

- 作用域粒度：`symbols.rs` 只为 `Fn` 与类型体（`text = "type-body"`）新建作用域，普通 `{ }` 不建、`Lambda` 也不建。所以"外部层"实际是**外层函数的绑定**，不是任意嵌套块。
- 标准库是一层"门面已知的名字"，不挂在任何模块绑定下：`import @core/json as json` 的 `json` 属于第 5 层，但 `json.parse` 目前没有候选（没有模块解析）。

## 2. 触发场景

`▮` 表示光标；片段摘自 corpus 与 `docs/stdlib`。

### S1 成员补全 `user.▮`

光标紧跟 `.` 或 `?.`（`Member` 的成员名位置）。接收者是类型名 → 静态成员；接收者有类型注解 → 按注解名查类型体（**查表，不是推导**）；没有注解 → 只能猜（§5）。

```henosis
fn completeMe(todo: Todo) -> String {
    todo.▮
}
```

期望 `id` `title` `createdAt` `done` `completionTime`；`Integer.▮` → `parse` `tryParse`；经接收者访问时 `prv_` 成员不出现。

### S2 前导点隐式成员 `name.to(.▮`

光标在实参起点、前一个 token 是 `.`，且该形参的类型是**闭合选项集**；只补该集合的成员，不混普通成员（[lsp.md](lsp.md) 已约定）。片段 `let upper = name.to(.▮)` → 只有 `upper` `lower` `title`（`String.cases`），不含 `hex` / `list` / `milliseconds`。

方法名 → 闭集的表来自门面签名：`String.count` → `String.units`，`String.to` → `String.cases`，`Integer.to` → `.hex` / `.bin` / `.oct`，`Iter.to` → `.list`，`Duration.to` → `Time.units`，`DateTime.part` / `truncate` → `Time.fields` / `Time.units`。`to` 有四个宿主，按接收者的类型注解择一；注解缺失时给并集并标 `guess`。

### S3 命名实参 `f(▮)`

光标在 `Call` 实参起点（前一个 token 是 `(` 或 `,`），callee 解析到本模块 `fn`。片段 `function greet(name: string, punct: string = "!") -> String => "hello, {name}{punct}"` 下的 `greet(▮)` → `name: ` `punct: `（插入文本带冒号与空格），`punct` 标注默认值 `"!"`。已写过的标签不重复：`greet(name: "ada", ▮)` 只剩 `punct: `。位置实参仍合法，标签候选排在同来源之前。

### S4 修饰器 `let a: int with ▮`

光标在类型注解的 `with` 之后（`DecoratedType` 的 `Decorator` 位置）。片段 `let a: int with ▮` → `positive-only` `negative-only` `signed` `unsigned` `not-zero` `preferred-binary-format`（`@decorations/numbers` 的成员，见 `13-numerics-and-decorators.henosis`），加类型自身暴露的定宽修饰器 `32b` / `64b`。已写过的修饰器不重复。

### S5 import 路径 `import @std/▮`

光标在 `import` 语句内、`@` 之后的路径段上，**只做段前缀补全**，不做存在性校验。

段名不手抄：全部派生自内建模块表 `STD_MODULES`（`crates/henosis/src/stdlib_members.rs`，
由 `scripts/gen-stdlib-members.ps1` 从 `docs/stdlib/**/*.md` 生成，守护测试
`generated_module_table_matches_docs`）——把表里每条 `@a/b` 按段拆开，得到「前缀 → 下一段」的字典，
再按前缀过滤、字典序输出。因此补全建议的**每一个** import 路径都真实存在（0032 D4：层名即第一段）。

| 片段 | 候选 |
|---|---|
| `import @▮` | `core` `std`（层名） |
| `import @std/▮` | `fs` `net` `process` `test` |
| `import @core/▮` | `integer` `iter` `json` `list` `log` `map` `math` `number` `regex` `text` `time` |
| `import @st▮` | `std`（前缀过滤） |
| `import @std/core/▮` | 空：`@std/core/*` 不是模块（core 是**层名**，即 `@core/*`） |
| `@app/` / `@mystd/` | 空：需要工程内模块索引，索引不存在时返回空，不猜 |

改文档时不用改补全：`docs/stdlib/**` 增删一篇模块文档 → 重跑生成脚本 → 表变了，候选跟着变；`completion.rs` 里没有任何一处需要同步。

### S6 record 构造 `Todo(▮)`

`Call` 的 callee 是模块级 `record`（或 `class` 主构造）名字，光标在实参起点。片段 `Todo(▮)`（`fn todoFrom` 体内）→ `id` `title` `createdAt` `done` `completionTime`，其中 `createdAt` / `completionTime` 有默认值、标为可选。与 S3 的差别：字段用 `Field` 而不是 `Parameter`，插入文本相同。

## 3. 上下文判断规则

从光标向左看 `ParseResult.tokens`（注释与空白已被 `parse` 过滤），按表从上到下，**第一个命中即生效**：

| 序 | 光标上下文 | 判定 |
|---|---|---|
| 1 | 落在 `Str` / `Comment` token 内部 | 不补全 |
| 2 | `import` 语句内、`@` 之后的路径段 | 模块路径（S5） |
| 3 | `.` / `?.` 之后，且该点已是 `Member` 的成员名位置 | 成员（S1） |
| 4 | `.` 开启 `DotName`（前一个 token 是 `(`、`,` 或 `:`） | 隐式成员（S2） |
| 5 | `with` 之后，且当前节点是 `DecoratedType` | 修饰器（S4） |
| 6 | `Call` 实参起点，callee 是 `record` / `class` | record 字段（S6） |
| 7 | `Call` 实参起点，callee 是 `fn` | 命名实参（S3） |
| 8 | 其它位置 | 标识符（§1 六层） |

- 3 与 4 靠节点区分，不靠字符：`Member` 的成员名位置是 3，新开一个 `DotName`（`parser::primary` 的 `"."` 分支）是 4。
- 关键字结构与 `is` 判定没有单独一行：它们汇入第 8 行的标识符层，按 `sortText` 与标识符统一排序。语句结构（`if` / `for` / `fn` / `return` / `break` / `continue` …）只在语句起始出现；`quote` / `comptime` 同时是表达式，因此在 `=`、运算符等表达式起始处也给候选。
- `with` 有三义：`for … with N parts`（分区数，不补）、`with expr { }`（语句，不补）、类型注解后的修饰器（S4）。前两者不在 `DecoratedType` 里，直接排除。
- `?.` 在词法是单 token（`lexer.rs` 最长匹配），不会与 `?` + `.` 混淆。
- `.` 之前必须是表达式结束的 token（`Name` / `)` / `]` / 字符串）；数字后的点按字面量处理，不触发成员补全。
- 光标落在标识符中间时，前缀 = 该 token 从起点到光标的文本。

## 4. 排序与过滤

- 前缀：向左取当前标识符片段。`x-1` 是**一个** token（LEX-01 名称优先），所以 `user-c▮` 不按减号拆；反引号名字按内部文本匹配，插入时不带反引号（0004：包裹与否等价）。
- 大小写折叠：只对函数与方法生效（0004 的首字母折叠）。输入 `get` 时同时匹配 `GetName`，输入 `Get` 时同时匹配 `getName`；两者是同一符号，**只出一条**。字段、类型、变量不折叠。
- 排序键依次比较：① 来源（局部 `00` < 形参 `01` < 外层 `02` < 模块级 `10` < import `20` < 标准库 `30`，首位与 lsp.md 的 `0/1/2/3` 一致）② 前缀质量（大小写完全一致 > 折叠命中）③ 同层内后声明者取代先声明者，只保留一条 ④ 同一来源内保持声明顺序；标准库按字典序。
- 过滤：
  - 同名不同源 → 只留优先级最高的一条。
  - `prv_`：经接收者访问且在声明类型体之外 → 不出现；类型体内直接写 `prv_conn` → 正常出现。
  - 空前缀：成员、字段、闭集给全量；标识符只给 `00` / `01` 两层，不倾倒标准库。
  - 已写过的命名实参、已写过的修饰器不重复。
- `CompletionItem`：`kind` 按 lsp.md（形参标签用 `Parameter`，record 字段用 `Field`，变体用 `EnumMember`，import 段用 `Module`；关键字本身不出现在标识符层，只以关键字结构 snippet 出现），`detail` 放签名或类型，`documentation` 取 `docs/stdlib` 对应表格行的说明。

## 5. 已知边界

**目前没有类型推导。** `check.rs` 的最小骨架（注解 / 构造名 / 返回类型三个来源）只服务于成员存在性检查，不足以支撑补全，补全不复用它。

| 现在能做（符号表 + 语法结构） | 要等类型检查 |
|---|---|
| 六层名字、`prv_` 过滤、前缀与折叠排序 | 表达式结果的接收者（`xs.map(...)` 之后） |
| 类型名的静态成员、注解直取的字段与方法 | 泛型实参（`List<Integer>`、`map` 回调参数） |
| 闭集静态表命中的前导点成员 | `?` 传播与 `?.` 之后的类型 |
| record 字段、命名实参、修饰器、import 段 | 继承而来的成员（`extends` / `implements` 闭包）、重载与默认值筛选 |

- `x.▮`（`x` 无注解）只能猜：先试"同名类型"（`todo` → `Todo`，按首字母大写与 `-` / `_` 归一比较），再退化为全模块成员并集，标 `guess`。编辑器可以弱化显示，但不要静默丢弃。
- 字符串插值 `{expr}` 仍是 `Str` token 的一部分（architecture.md 已知限制）→ 插值内部不补全。
- 位置换算：`Node.start/end` 是 **token 下标**，`Token.start/end` 才是字节偏移。补全位置两者都要用；到 UTF-16 的换算由 server 负责（[lsp.md](lsp.md)）。
- 标准库尚未进符号表：候选来自 `docs/stdlib` 门面表（结构由 `tests/stdlib_docs.rs` 守着）。闭集声明语法未定（SYN-10），`String.cases` 与 `implements @decorations/numbers` 目前只有文档，没有代码侧声明。
- 无模块解析：`import { fetch, Url } from @std/net` 的 `Url` 只作为一条 import 绑定，`Url.▮` 没有候选。
- 无增量：每次请求全量 `lex + parse + collect + resolve`（corpus 21 个文件的规模下可接受）。

## 6. 验收清单

把光标放在 `▮` 处，肉眼核对下拉列表；负例（不该出现的）同样是验收项。

| # | 片段 | 期望 |
|---|---|---|
| S1 | `record Todo` + `fn f(todo: Todo) { todo.▮ }`（`examples/scenarios/01-web-api.henosis`） | `id` `title` `createdAt` `done` `completionTime`；`todo.prv_▮` 为空 |
| S2 | `let name: String = "ada"` / `name.to(.▮)`（`docs/stdlib/core/text.md`） | `upper` `lower` `title`；不出现 `hex` / `list` / `milliseconds` |
| S3 | `greet(▮)`（`examples/basic/06-functions.henosis`） | `name: ` `punct: `（`punct` 标默认值 `"!"`） |
| S4 | `let b: int with ▮`（`examples/basic/13-numerics-and-decorators.henosis`） | `positive-only` `negative-only` `signed` `unsigned` `not-zero` `preferred-binary-format` `32b` `64b` |
| S5 | `import @std/▮`（`examples/basic/15-modules.henosis`） | `fs` `net` `process` `test`；`import @▮` → `core` `std`；`import @std/core/▮` 与 `@app/▮` 为空 |
| S6 | `fn todoFrom(row: db.Row) -> Todo { Todo(▮) }`（同 S1） | `id` `title` `createdAt` `done` `completionTime`，后两者标可选 |
