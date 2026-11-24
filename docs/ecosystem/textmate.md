# TextMate 语法高亮

面向 VS Code 扩展作者。语法事实源是 [0004](../decisions/0004-syntax-baseline.md)，token 边界以 [lexer.rs](../../crates/henosis/src/lexer.rs) 为准：本文只回答「这一段看起来是什么」，不回答「它在语义上是什么」（后者见 [semantic-tokens.md](semantic-tokens.md)）。

## 1. 文件类型与语言 id

| 项 | 值 |
|---|---|
| 扩展名 | `.henosis`（与 [extension.md](extension.md) 的 `contributes.languages` 一致） |
| 语言 id | `henosis` |
| 语法 scopeName | `source.henosis` |
| 语法文件 | `syntaxes/henosis.tmLanguage.json` |
| 注释 | 行注释 `//`；块注释 `/* */` 词法器支持、corpus 未使用 |
| 字符串定界 | 只有 `"`；没有单引号字符串，也没有字符字面量 |

## 2. scope 设计表

共 **45** 个 scope。示例列括号里是文件号（`02` 即 `examples/basic/02-arithmetic.henosis`；`demos/`、`01-web-api`、`03-little-game` 前缀已在编号里）。

| 类别 | TextMate scope | 真实示例 | 注意 |
|---|---|---|---|
| 绑定声明 | `storage.type.henosis` | `let a: Integer = 1 + 1`（02）、`var total: Integer = 0`（03）、`const MAX_RETRIES = 3`（14） | `var`/`const` 同 scope；同作用域重复声明合法（0004） |
| 函数声明 | `storage.type.function.henosis`、`entity.name.function.henosis` | `fn add(a: Integer, b: Integer) -> Integer {`（06）、`function greet(...)`（06） | `main` 不是关键字（01）；两个关键字等价 |
| 类型声明 | `storage.type.class.henosis` | `class Circle(let radius: Number)`（10）、`record Order {`（12）、`interface Shape`（10）、`type Shape2D = Circle \| Square`（10）、`view ReportPage(report: Report)`（08）、`decoration-set @decorations/numbers`（13） | `type` 只在后接 PascalCase 时匹配，否则 `let type2 = type` 会被误染 |
| 元编程 | `storage.type.meta.henosis` | `macro unless(condition: Expression, body: Block)`（17）、`comptime fn loadSchema()`（17）、`quote {`（17） | `quote` 也是块起始，靠括号配对收尾 |
| 修饰词 | `storage.modifier.henosis` | `implements Shape`（10）、`extends Circle(radius)`（10）、`extend User {`（11）、`override fn describe()`（10） | 0004 关键字表只写 `extend`，正文与示例另有 `extends`，两个都收 |
| 控制流 | `keyword.control.henosis` | `if y < x then "\t" else "\n"`（demos/01）、`for n in 1...10`（03）、`while heroHp > 0`（03）、`minIndex = j when ...`（demos/01）、`transaction {`（09） | `return`/`continue` 在 0004 但 corpus 没有 → 设计样本 |
| 测试 | `keyword.other.test.henosis` | `test "adds" {`（16）、`snapshot "rendered report" {`（16）、`assert add(1, 1) == 2`（16）、`property(...)`（16） | `test` 后可跟字符串与 `for [...]` |
| 多词关键字 | `keyword.control.henosis` | `on fail (e) => {`（09）、`expect error { User(age: -1) }`（16）、`swap(...) by ref`（demos/01） | 必须整体匹配，否则 `on`/`fail` 被拆开；`by ref`/`by value` 同组 |
| 模块导入 | `keyword.control.import.henosis` | `import { read, write, exists } from @std/core/io`（15）、`import @std/web/http as http`（15） | `from`/`as` 只在此语境 |
| 上下文关键字 | `keyword.other.contextual.henosis` | `int with 32b`（13）、`for i, x in arr with 3 parts`（demos/02）、`with builtIn.modules.replaced(...)`（16） | `with` 一词三语境；不要把 `value` 收进来——`for (index, value)`（05）是变量 |
| 词运算符与字面量 | `keyword.operator.word.henosis`、`constant.language.boolean.henosis`、`constant.language.null.henosis` | `1 < 2 and 2 <= 2`（02）、`10 mod 3`（02）、`checked.completionTime is not null`（01-web-api）、`true`（14）、`null`（09） | `is not` 与 `not` 一并匹配 |
| 内置类型 | `support.type.primitive.henosis`、`support.type.henosis` | `int`/`number`/`string`/`bool`/`decimal`（14）；`Integer`、`List<String>`、`Result<T, E>`、`None`、`DateTime`（09/12/16） | 全名只能白名单；小写全名 `integer` 也出现在 13 |
| 用户类型 | `entity.name.type.henosis` | `Todo`、`Hero`、`Report`、`Action`（01-web-api/03/08） | 构造器 `Hero(name: "ada")` 会被同一规则命中，TextMate 无法区分 |
| 数字 | `constant.numeric.henosis`、`constant.numeric.hex.henosis`、`keyword.other.unit.henosis` | `1_000_000`、`1.5`、`1e-5`、`2_147_483_647`（02/13）、`0xFFFF_FFFF`、`32b`（13） | 后缀用捕获组单独染色；`1...9` 不能吃成小数 |
| 字符串 | `string.quoted.double.henosis`、`string.quoted.triple.henosis` | `"hello, {name}!"`、`"brace: \{ not interpolation }"`（04）、`"""` 块（04） | 单引号不是定界符；`"""` 规则排在 `"` 之前 |
| 插值与转义 | `meta.interpolation.henosis`、`constant.character.escape.henosis` | `"{x} x {y} = {x * y}"`（demos/01）、`\{`（04）、`"\t"`（demos/01） | 转义规则必须排在插值之前 |
| 反引号 | `string.unquoted.backtick.henosis`、`constant.numeric.henosis` | `` `1,000,000` ``（02）、`` `type` ``（14） | 反引号内是数字时整段 `constant.numeric`（定界符仍是 `string.unquoted.backtick`），非数字仍是逃逸标识符 |
| 注释 | `comment.line.double-slash.henosis`、`punctuation.definition.comment.henosis`、`keyword.other.header-tag.henosis`、`comment.block.henosis` | `// intent: ...`（全部示例）、`// shows:`/`// open:`/`// compare:`；块注释无示例 | `/* */` 词法器支持（lexer.rs:106），corpus 未使用 |
| 运算符 | `keyword.operator.henosis`、`keyword.operator.null-coalescing.henosis`、`keyword.operator.null-conditional.henosis` | `\|>`（08）、`=>`（06）、`->`（06）、`**`（02）、`...`/`..`（03）、`+=`（03）、`port ?? 8080`、`config.host?.to(.upper)`（09） | `...` 排在 `..` 前；`??`/`?.` 排在通用运算符前 |
| 前导点隐式成员 | `variable.other.enummember.henosis` | `.inGrapheme`（04）、`.to(.upper)`（04）、`.to(.list)`（05） | 只在 `(`/`,`/`:` 之后成立 |
| 普通成员 | `variable.other.member.henosis` | `.filter(u => ...)`、`.map(u => ...)`（08）、`?.text()`（15） | 行首链式换行（08）也属于这一档 |
| 修饰器名 | `entity.name.tag.decorator.henosis` | `positive-only`、`signed`、`not-zero`、`preferred-binary-format`（13） | 白名单；`32b` 归数字后缀 |
| 标记 | `keyword.control.marker.loop.henosis`、`variable.parameter.loop.henosis` | `for(i) => var minIndex = i`（demos/01） | `for (index, value) in ...`（05）不是标记，靠 `)=>` 区分 |
| 模块路径与注解 | `entity.name.namespace.henosis`、`storage.modifier.annotation.henosis` | `@std/core/io`（15）、`@app/models/user`（15）、`@decorations/numbers`（13）、`@shared prv_pool`（12） | 路径必须含 `/`，`@shared` 不含 |
| 语言变量 | `variable.language.henosis`、`variable.language.wildcard.henosis`、`support.variable.henosis` | `this.name`（11）、`super.describe()`（10）、`_ => null`（03）、`builtIn.modules`（15） | `_` 只匹配独立下划线 |

文件头注释约定：corpus 每个 `.henosis` 首行都是 `// intent: …`，随后 `// shows: …`，可选 `// open:` / `// compare:`。这只是示例约定，0004 未规定，扩展不要据此做语义判断。

## 3. grammar 骨架

存为 `syntaxes/henosis.tmLanguage.json` 即可被 VS Code 加载。为省行数，较长的规则数组按两条一行排布，`beginCaptures` 只保留注释起始符；`repository` 的关键 pattern 全部在内。

```json
{
  "name": "Henosis",
  "scopeName": "source.henosis",
  "fileTypes": ["henosis"],
  "patterns": [
    {"include":"#comment"}, {"include":"#string"}, {"include":"#backtick"}, {"include":"#namespace"},
    {"include":"#marker"}, {"include":"#macro-call"}, {"include":"#number"}, {"include":"#function-name"}, {"include":"#keyword-pair"},
    {"include":"#keyword"}, {"include":"#builtin-type"}, {"include":"#type-name"}, {"include":"#member"},
    {"include":"#decorator"}, {"include":"#language-var"}, {"include":"#operator"}, {"include":"#ident"}
  ],
  "repository": {
    "comment": { "patterns": [
      {"name":"comment.line.double-slash.henosis","begin":"//","end":"$","beginCaptures":{"0":{"name":"punctuation.definition.comment.henosis"}},"patterns":[{"include":"#header-tag"}]}, {"name":"comment.block.henosis","begin":"/\\*","end":"\\*/"}
    ] },
    "header-tag": {"name":"keyword.other.header-tag.henosis","match":"(?<![\\w-])(?:intent|shows|open|compare):"},
    "string": { "patterns": [
      {"name":"string.quoted.triple.henosis","begin":"\"\"\"","end":"\"\"\"","patterns":[{"include":"#escape"},{"include":"#interpolation"}]}, {"name":"string.quoted.double.henosis","begin":"\"","end":"\"","patterns":[{"include":"#escape"},{"include":"#interpolation"}]}
    ] },
    "escape": { "patterns": [{"name":"constant.character.escape.henosis","match":"\\\\(?:[{}\"ntr]|\\\\)"}] },
    "interpolation": {"name":"meta.interpolation.henosis","begin":"\\{","end":"\\}","patterns":[{"include":"#number"},{"include":"#keyword"},{"include":"#operator"},{"include":"#ident"}]},
    "backtick": {"patterns":[{"match":"`(0[xX][0-9a-fA-F_]+|\\d[\\d,_]*(?:\\.[0-9][\\d_]*)?(?:[eE][+-]?\\d+)?)`","captures":{"0":{"name":"string.unquoted.backtick.henosis"},"1":{"name":"constant.numeric.henosis"}}},{"name":"string.unquoted.backtick.henosis","begin":"`","end":"`","patterns":[{"name":"constant.character.escape.henosis","match":"\\\\."}]}]},
    "macro-call": {"name":"meta.macro-call.henosis","begin":"\\$\\$","end":"\\$\\$","beginCaptures":{"0":{"name":"punctuation.definition.macro.begin.henosis"}},"endCaptures":{"0":{"name":"punctuation.definition.macro.end.henosis"}},"patterns":[{"match":"([A-Za-z_][\\w-]*)(?=\\s*\\()","captures":{"1":{"name":"entity.name.function.macro.henosis"}}},{"include":"#ident"}]},
    "namespace": { "patterns": [
      {"name":"entity.name.namespace.henosis","match":"@[A-Za-z][\\w-]*(?:/[\\w-]+)+"}, {"name":"storage.modifier.annotation.henosis","match":"@[A-Za-z][\\w-]*"}
    ] },
    "marker": {"match":"(\\bfor)(\\s*\\()(\\s*[A-Za-z_]\\w*)(\\s*\\))(\\s*=>)","captures":{"1":{"name":"keyword.control.marker.loop.henosis"},"3":{"name":"variable.parameter.loop.henosis"},"5":{"name":"keyword.operator.henosis"}}},
    "number": { "patterns": [
      {"name":"constant.numeric.hex.henosis","match":"\\b0[xX][0-9a-fA-F_]+\\b"}, {"match":"\\b(\\d[\\d_]*)(?![eE][+-]?\\d)([A-Za-z]+)\\b","captures":{"1":{"name":"constant.numeric.henosis"},"2":{"name":"keyword.other.unit.henosis"}}},
      {"name":"constant.numeric.henosis","match":"\\b\\d[\\d_]*(?:\\.[0-9][\\d_]*)?(?:[eE][+-]?\\d+)?\\b"}
    ] },
    "keyword-pair": {"name":"keyword.control.henosis","match":"(?<![\\w-])(?:on\\s+fail|expect\\s+error|by\\s+(?:ref|value))(?![\\w-])"},
    "keyword": { "patterns": [
      {"name":"storage.type.henosis","match":"(?<![\\w-])(?:let|var|const)(?![\\w-])"}, {"name":"storage.type.function.henosis","match":"(?<![\\w-])(?:fn|function)(?![\\w-])"},
      {"name":"storage.type.class.henosis","match":"(?<![\\w-])(?:class|record|interface|view|decoration-set)(?![\\w-])"}, {"name":"storage.type.class.henosis","match":"(?<![\\w-])type(?=\\s+[A-Z][A-Za-z0-9_]*)(?![\\w-])"},
      {"name":"storage.type.meta.henosis","match":"(?<![\\w-])(?:macro|comptime|quote)(?![\\w-])"}, {"name":"storage.modifier.henosis","match":"(?<![\\w-])(?:extends|extend|implements|override)(?![\\w-])"},
      {"name":"keyword.control.henosis","match":"(?<![\\w-])(?:if|then|else|for|in|while|switch|when|return|break|continue|transaction)(?![\\w-])"}, {"name":"keyword.other.test.henosis","match":"(?<![\\w-])(?:test|snapshot|assert|property)(?![\\w-])"},
      {"name":"keyword.control.import.henosis","match":"(?<![\\w-])(?:import|as|from)(?![\\w-])"}, {"name":"keyword.other.contextual.henosis","match":"(?<![\\w-])(?:with|parts)(?![\\w-])"},
      {"name":"keyword.operator.word.henosis","match":"(?<![\\w-])(?:and|or|not|mod|is)(?![\\w-])"}, {"name":"constant.language.boolean.henosis","match":"(?<![\\w-])(?:true|false)(?![\\w-])"},
      {"name":"constant.language.null.henosis","match":"(?<![\\w-])null(?![\\w-])"}
    ] },
    "builtin-type": { "patterns": [
      {"name":"support.type.primitive.henosis","match":"(?<![\\w-])(?:int|integer|number|string|bool|decimal)(?![\\w-])"}, {"name":"support.type.henosis","match":"(?<![\\w-])(?:Integer|String|Boolean|Number|Decimal|List|Map|Result|None|DateTime|Error|Function|Schema|Expression|Syntax|Block)(?![\\w-])"}
    ] },
    "type-name": {"name":"entity.name.type.henosis","match":"(?<![\\w-])[A-Z][A-Za-z0-9_]*(?![\\w-])"},
    "function-name": {"match":"(?<![\\w-])(fn|function)(\\s+)([A-Za-z_][\\w-]*)","captures":{"1":{"name":"storage.type.function.henosis"},"3":{"name":"entity.name.function.henosis"}}},
    "member": { "patterns": [
      {"match":"(\\()(\\s*)(\\.)([A-Za-z][\\w-]*)","captures":{"4":{"name":"variable.other.enummember.henosis"}}}, {"match":"(,)(\\s*)(\\.)([A-Za-z][\\w-]*)","captures":{"4":{"name":"variable.other.enummember.henosis"}}},
      {"match":"(:)(\\s*)(\\.)([A-Za-z][\\w-]*)","captures":{"4":{"name":"variable.other.enummember.henosis"}}}, {"match":"(\\??\\.)(\\s*)([A-Za-z_][\\w-]*)","captures":{"3":{"name":"variable.other.member.henosis"}}}
    ] },
    "decorator": {"name":"entity.name.tag.decorator.henosis","match":"(?<![\\w-])(?:positive-only|negative-only|not-zero|signed|unsigned|preferred-binary-format)(?![\\w-])"},
    "language-var": { "patterns": [
      {"name":"support.variable.henosis","match":"(?<![\\w-])builtIn(?![\\w-])"}, {"name":"variable.language.henosis","match":"(?<![\\w-])(?:this|super)(?![\\w-])"},
      {"name":"variable.language.wildcard.henosis","match":"(?<![\\w-])_(?![\\w-])"}
    ] },
    "operator": { "patterns": [
      {"name":"keyword.operator.null-coalescing.henosis","match":"\\?\\?"}, {"name":"keyword.operator.null-conditional.henosis","match":"\\?\\."},
      {"name":"keyword.operator.henosis","match":"\\|>|=>|->|\\*\\*|\\.\\.\\.|\\.\\.|==|!=|<=|>=|\\+=|-=|\\*=|/=|%=|::|&&|\\|\\||<-|[+*/%=<>!?-]"}
    ] },
    "ident": {"match":"[A-Za-z_][A-Za-z0-9_]*(?:-[A-Za-z0-9_]+)*"}
  }
}
```

## 4. 正则里的坑

1. `1...9`：数字的小数点必须写成 `\.[0-9]`，否则会被读成 `1.` + `..` + `9`；`...` 也要排在 `..` 之前（lexer.rs:217 的注释就是为此）。
2. `x-1`：kebab 名字把连字符和数字都算进标识符（lexer.rs:242-254）。必须有一条不带 scope 的兜底规则整体吃掉 `x-1`，否则 `1` 会被数字规则染色，看起来像减法；真正的减法是 `x - 1`（14-naming 两行对照）。
3. 关键字边界用 `(?<![\w-])` / `(?![\w-])`，不要只用 `\b`：`not-zero` 里的 `not`、`user-count` 里的 `count` 都会误命中。
4. 字符串里的 `{`：`\{` 是转义，转义规则必须排在插值规则之前；否则 `"\{ not interpolation }"` 会开启插值区域。
5. `"""` 必须排在 `"` 之前，否则多行字符串会被拆成三个空串。
6. `?` 有三义：`Integer?`、`read(path)?`、`?.`。前两者正则同形，统一给 `keyword.operator.henosis`；`?.`/`??` 单独排在前面。
7. `@` 有两义：模块路径必须含 `/`，注解是 `@shared`；靠"是否含 `/`"区分，路径规则在前。
8. 行首的 `.filter`（08 的链式换行）不是前导点；前导点只能靠 `(`、`,`、`:` 的捕获分组识别，不要按"行首点"判断。
9. `32b`：词法器把单位后缀并进 Number（lexer.rs:236），只能用捕获组把后缀单独染色，不要把它当标识符。
10. 引擎是 Oniguruma：只支持固定长度 lookbehind，别写 `(?<=with\s+)` 这类变长断言；跨行交给 `begin`/`end`，不要用 `\n` 硬拼。

## 5. 已知局限：交给语义高亮

| TextMate 看起来相同 | 实际是两种东西 | 例子 | TextMate 的处理 |
|---|---|---|---|
| `x => x * 2` / `Attack =>` | lambda / switch 模式 | 06-functions / 03-little-game:44 | `=>` 统一 `keyword.operator.henosis`，不猜 |
| `Ok(Todo(...))` / `Todo` | 构造器 / 类型注解 | 01-web-api / 10-inheritance | PascalCase 一律 `entity.name.type.henosis` |
| `x-1` / `x - 1` | 名字 / 减法 | 14-naming | 按词法处理，不「修好」 |
| `Integer?` / `read(path)?` | 可空类型 / `?` 传播 | 09-error-handling | 都用通用运算符 scope |
| `with 32b` / `with 3 parts` / `with builtIn.modules` | 修饰器 / forparts / 测试替身 | 13 / demos/02 / 16 | 都算上下文关键字 |
| `.to(.upper)` / `input.trim()` | 闭合选项集 / 普通成员 | 04-strings / 03-little-game | 位置规则只覆盖调用实参位置 |

这些区分交给 `textDocument/semanticTokens/full`：映射见 [semantic-tokens.md](semantic-tokens.md)，协议见 [lsp.md](lsp.md)。原则是拿不准就给中性 scope——宁可不染色，不可染错。

## 6. 验收清单（肉眼回归）

- [ ] [02-arithmetic](../../examples/basic/02-arithmetic.henosis)：`1_000_000`、`` `1,000,000` ``、`2 ** 10`、`10 mod 3`、`1 < 2 and 2 <= 2`。
- [ ] [04-strings](../../examples/basic/04-strings.henosis)：`{name}` 插值、`\{` 不开启插值、`"""` 多行、`.count(.inGrapheme)`、`.to(.upper)`。
- [ ] [06-functions](../../examples/basic/06-functions.henosis)：`fn`/`function`、`->` 与 `=>`、四种 lambda。
- [ ] [08-chain-and-pipeline](../../examples/basic/08-chain-and-pipeline.henosis)：行首 `.filter`/`.map`、`|>`、`record`/`view`。
- [ ] [13-numerics-and-decorators](../../examples/basic/13-numerics-and-decorators.henosis)：`int with 32b`、`positive-only`、`0xFFFF_FFFF`、`decoration-set`。
- [ ] [14-naming](../../examples/basic/14-naming.henosis)：`x - 1` 与 `x-1` 必须不同、`` `type` ``、`const MAX_RETRIES`。
- [ ] [15-modules](../../examples/basic/15-modules.henosis)：`@std/core/io`、`as http`、`?.text()`。
- [ ] [demos/01-prettier-loop](../../examples/demos/01-prettier-loop.henosis)：`for(i) =>` 标记、`by ref when`、`1...9`；注释里的 `for(x) =>` 不应被当成标记。
- [ ] [03-little-game](../../examples/scenarios/03-little-game.henosis)：`Attack =>` 与 `x =>` 同色属预期；`(false, true) =>` 元组模式不报错。

跨行结构只看首行是否开启、末行是否关闭；行内 token 逐个对照第 2 节。
## 7. 实现现状：与本文骨架的差异

`editors/vscode/syntaxes/henosis.tmLanguage.json` 按第 3 节骨架实现，下面几处**有意偏离骨架**（每处都有断言钉住，见 `editors/vscode/tools/grammar-check/run.mjs`）：

1. **`"""` 内不挂 escape / interpolation**：词法器的 triple 分支逐字符扫描、不认反斜杠；挂了会让 `\"""` 的收尾位置与词法不一致。
2. **`?.` 拆成独立的 member 规则**：骨架里它排在 operator 之前，`keyword.operator.null-conditional` 实际产不出来。
3. **`is` / `not` 拆成两个 token（同 scope）**：整段匹配会漏染单用的 `is`（`x is null`）。
4. **marker 用 `(?<![\w-])for` 而不是 `\bfor`**：`\b` 会命中 `not-for(i) =>` 这类 kebab 名。
5. **转义集合回到骨架的 `[{}\@ntr]`**：不为未定义的转义发明 scope。

骨架之外**新增**的规则（语言演进带来）：

- `main` 声明：`0004` 允许只有 `main` 省略 `fn`；
- `namespace` / `using` / `xor` / `filled` 与位运算词形 `bitand` / `bitor` / `bitxor` / `bitshl` / `bitshr` / `bitnot`；
- `Text` 与 `float`（`describe --json` 的新内建类型名与别名，过渡期与 `String` / `decimal` 并存）。

清单以 **`henosis describe --json`** 为准：`tools/describe-drift` 做单向比对——
describe 里有而 grammar 里没有 → 失败（扩展落后）；grammar 有而 describe 没有 → 只提示（过渡期别名）。
因此语言仓库新增关键字时，扩展 CI 会立刻报出「高亮表落后」。

当前规模：**96 条断言 + 15 项结构自检**，语料覆盖 65 个 `.henosis`。
