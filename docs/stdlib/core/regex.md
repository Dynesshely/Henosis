# regex

正则表达式。`Regex` 是编译结果，可复用：`compile` 一次，`find` / `findAll` / `replace` / `split` 多次。

匹配结果**直接是文本**：`find` 给 `String?`、`findAll` 给 `List<String>`。
设计稿里的 `Match` 类型（整体文本 / 分组 / 位置）**尚未实现**，所以目前取不到分组与位置——见「当前实现」。

## 入口

- `Regex` —— 编译后的模式，可复用：`compile` 一次，多个方法复用。
- `RegexError` —— 编译失败的载荷：`Err` 侧是 `regex` crate 的报错文本，用 `e.message()` 取出（**目前就是 `String`，没有独立的 `RegexError` 类型**，见「当前实现」）。
- 闭合选项集：`Regex.flags`（`.ignoreCase` / `.multiline` / `.dotAll` / `.unicode`）——**设计承诺，尚未实现**；大小写、多行等开关只能内联进模式，写作 `(?i)` / `(?m)` / `(?s)` / `(?u)`。
- 模式是普通字符串：字面 `{` 必须按插值规则写作 `\{`，量词 `a{2}` 因此写作 `"a\{2}"`（见「待定」）。

## 函数表

| 名称 | 签名 | 说明 |
|---|---|---|
| `compile` | `Regex.compile(pattern: String) -> Result<Regex, RegexError>` | 编译一次；失败时 `Err` 里是模式报错文本（**没有 flags 参数**，见「当前实现」） |
| `isMatch` | `r.isMatch(s: String) -> Boolean` | 是否存在匹配（不取内容） |
| `find` | `r.find(s: String) -> String?` | 首个匹配的文本；无匹配为 `null` |
| `findAll` | `r.findAll(s: String) -> List<String>` | 全部非重叠匹配的文本，从左到右；无匹配为 `[]` |
| `replace` | `r.replace(s: String, with: String) -> String` | 全量替换；模板用 `$1` / `${name}` |
| `split` | `r.split(s: String) -> List<String>` | 按匹配切分，不保留分隔符；无匹配时整串是唯一元素 |
| `escape` | `Regex.escape(s: String) -> String` | 把字面量转成模式片段，供 `compile` 复用 |

`find` / `findAll` / `replace` / `split` 的文本实参必须是 `String`，传别的会报「正则方法需要字符串实参」。

**替换模板**：`$1` 取第 1 个捕获组，`${name}`（或 `$name`）取命名组。
`regex` crate 只认这两种写法，**`$<name>` 不被支持**——写 `$<right>` 会原样输出。
模板里要送出字面花括号时，`{` 必须写作 `\{`：所以 `${name}` 在源码里写成 `"$\{name}"`。
漏写转义会被字符串插值吃掉——`"${right}"` 实际是「`$` + 变量 `right`」，编译期就会报「未定义的变量」。

## 示例

```henosis
// 编译一次，多个方法复用
let assign = Regex.compile("(?<left>\\w+)\\s*=\\s*(?<right>\\w+)")

// replace：模板里的 { 必须转义成 \{，否则会被字符串插值吃掉
let swapped = switch assign {
    Ok(r)  => r.replace("a = b, c = d", "$\{right}=$\{left}")
    Err(e) => { log("pattern error: {e.message()}"); "" }
}

// findAll：返回 List<String>，只有匹配文本，没有分组信息
let pairs = switch assign {
    Ok(r)  => r.findAll("a = b, c = d")
    Err(e) => []
}

print("{swapped}")      // b=a, d=c
print("{pairs}")        // [a = b, c = d]
```

`find` 的缺席值是 `null`（不是空串），用 `is null` 判定：

```henosis
switch Regex.compile("\\d+") {
    Ok(r) => {
        let hit = r.find("abc 123")
        let miss = r.find("abc")
        print("{hit} | {miss}")      // 123 | null
        if miss is null {
            print("no hit")
        }
    }
    Err(e) => print("bad pattern: {e.message()}")
}
```

## 当前实现（2026-12-02）

> 上面「入口」「函数表」与下面 ✅ 的行是实跑过的现状；标 `open:` 的行是设计承诺，**写了会直接报错**。

| 成员 | 状态 |
|---|---|
| `Regex.compile(pattern)` / `r.isMatch(s)` / `r.find(s)` / `r.findAll(s)` / `r.replace(s, with)` / `r.split(s)` / `Regex.escape(s)` | ✅ 见上表（含上面的两段示例） |
| `Match` 类型 | ❌ open: **类型整个不存在**。`find` 返回 `String?`、`findAll` 返回 `List<String>`，只有整体匹配文本；设计稿里它们本该给带分组的 `Match` |
| `m.value` | ❌ open: 没有 `Match`。`r.find(s).value` 报「未实现的成员 .value」（`find` 给的是 `String`，`String` 没有 `.value`） |
| `m.group(name)` | ❌ open: 没有 `Match`。`r.find(s).group("w")` 报「未实现的方法 .group」。**命名分组目前取不出来**——只能靠 `replace` 的 `${name}` 模板间接使用，或对 `find` 的返回值自己切分 |
| `m.groups` | ❌ open: 没有 `Match`。`r.find(s).groups` 报「未实现的成员 .groups」 |
| `m.span` | ❌ open: 没有 `Match`。`r.find(s).span` 报「未实现的成员 .span」；`find` / `findAll` 不返回位置，匹配位置拿不到 |
| `Regex.flags`（`.ignoreCase` / `.multiline` / `.dotAll` / `.unicode`） | ❌ open: **`compile` 只吃一个 pattern**。`Regex.compile("a+", flags: [.ignoreCase])` 不报错，但 `flags` 被**静默丢弃**（与不传完全一致：`r.find("AA")` 仍是 `null`）；多余的位置实参同样被丢弃。大小写 / 多行只能内联成 `(?i)` / `(?m)` |
| `RegexError` 类型 | ❌ open: 没有这个类型；`Err` 侧就是 `String`，`e.message()` 恒等返回报错文本 |

## 边界（不做什么）

- 不做字面匹配、字面替换、字面切分 —— `text` 的 `contains` / `replace` / `split` 负责字面；需要「字面但走正则」时用 `Regex.escape` 拼模式，不另开一套字面 API。
- 不做解析器 —— 只覆盖正则语言；嵌套结构（JSON、表达式、缩进语法）由专门解析器处理，不用正则层层堆叠。
- 不做隐式缓存 —— 编译结果由调用方持有并复用；模块不维护按模式字符串索引的全局缓存，避免内存驻留不可预测。
- 不做字面定位 —— 「第一次出现的位置」归 `text.indexOf`；`find` 只回答「有没有、是什么」，不给位置。
- 不做本地化的大小写折叠（土耳其语 `i` 等）—— 走 `regex` crate 的 Unicode 简单折叠，语言相关规则不提供。

## 待定

- 方言：ECMAScript 子集、RE2 风格（无回溯），还是 PCRE 子集；后向断言是否支持。（现状：`regex` crate 不支持反向引用与后向断言。）
- ReDoS 防护：`regex` crate 本身保证线性时间，是否还需要 `maxSteps` 之类的预算参数。
- `Match` 与分组：补 `Match` 类型（`value` / `group` / `groups` / `span`），还是长期保持「只返回文本」；若要补，位置单位用 grapheme（与 `text` 对齐）还是字节（与引擎对齐），换算代价多大。
- 模式字面量：`{`、`}` 与反斜杠都要手工转义，是否需要原始字符串或 `regex` 字面量（新语法，需先定；示例因此写成 `\\w` 与 `\{`）。
- 替换模板：是否接受 `$<name>`（.NET 风格）做别名——现状只认 `regex` crate 的 `$1` / `${name}`。
- `Regex.flags` 是否落地成真正的选项集（`compile(pattern, flags)`），还是长期只提供内联开关 `(?i)`。
- `RegexError` 是否补成独立错误类型（现状 `Err` 里是裸 `String`）。
- 是否有 `r.findFrom(s, index)` 一类的续查：`find` 只给首个匹配，逐个取位置目前没有 API。
