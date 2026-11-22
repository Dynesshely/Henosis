# regex

正则表达式。`Regex` 是编译结果，`Match` 是一次匹配的视图；下标与 `text` 一样按 grapheme 计。

## 入口

- `Regex` —— 编译后的模式，可复用：`compile` 一次，`all` / `replace` 多次。
- `Match` —— 单次匹配：整体文本、分组、源串区间。
- `RegexError` —— 继承 `Error`，带模式内的偏移。
- 闭合选项集：`Regex.flags`（`.ignoreCase` / `.multiline` / `.dotAll` / `.unicode`）。
- 模式是普通字符串：字面 `{` 必须按插值规则写作 `\{`，量词 `a{2}` 因此写作 `"a\{2}"`（见「待定」）。

## 函数表

| 名称 | 签名 | 说明 |
|---|---|---|
| `compile` | `Regex.compile(pattern: String, flags: List<Regex.flags> = []) -> Result<Regex, RegexError>` | 编译一次；失败带模式内偏移 |
| `isMatch` | `r.isMatch(s: String) -> Boolean` | 是否存在匹配（不取内容） |
| `first` | `r.first(s: String) -> Match?` | 首个匹配；无匹配为 null |
| `all` | `r.all(s: String) -> List<Match>` | 全部非重叠匹配，从左到右 |
| `replace` | `r.replace(s: String, with: String) -> String` | 全量替换，模板用 `$1` / `$<name>` |
| `split` | `r.split(s: String) -> List<String>` | 按匹配切分，不保留分隔符 |
| `escape` | `Regex.escape(s: String) -> String` | 把字面量转成模式片段，供上面几个方法组合使用 |
| `value` | `m.value -> String` | 整体匹配到的文本 |
| `group` | `m.group(name: String) -> String?` | 命名分组；未参与匹配为 null |
| `groups` | `m.groups -> List<String?>` | 按序号取分组，`[0]` 是整体匹配 |
| `span` | `m.span -> (Integer, Integer)` | 源串中的 grapheme 区间，左闭右开 |

## 示例

```henosis
let assign = Regex.compile("(?<left>\\w+)\\s*=\\s*(?<right>\\w+)", flags: [.unicode])

let swapped = switch assign {
    Ok(r)  => r.replace("a = b, c = d", with: "$<right>=$<left>")   // "b=a, d=c"
    Err(e) => { log("pattern error: {e.message()}"); "" }
}

// 编译一次、多次复用：同一个 Regex 既做整体替换，也做批量取区间
let spans = switch assign {
    Ok(r)  => r.all("let total = price").map(m => m.span)
    Err(e) => { log("pattern error: {e.message()}"); [] }
}

print("{swapped} {spans}")
```

## 边界（不做什么）

- 不做字面匹配、字面替换、字面切分 —— `text` 的 `contains` / `replace` / `split` 负责字面；需要「字面但走正则」时用 `Regex.escape` 拼模式，不另开一套字面 API。
- 不做解析器 —— 只覆盖正则语言；嵌套结构（JSON、表达式、缩进语法）由专门解析器处理，不用正则层层堆叠。
- 不做隐式缓存 —— 编译结果由调用方持有并复用；模块不维护按模式字符串索引的全局缓存，避免内存驻留不可预测。
- 不做字面定位 —— 「第一次出现的位置」归 `text.indexOf`；`first` 只回答「有没有、是什么」。
- 不做本地化的大小写折叠（土耳其语 i 等）—— `.ignoreCase` 采用 Unicode 简单折叠，语言相关规则不提供。

## 待定

- 方言：ECMAScript 子集、RE2 风格（无回溯），还是 PCRE 子集；后向断言是否支持。
- ReDoS 防护：是否保证线性时间，或提供 `maxSteps` 之类的预算参数。
- `Match` 位置的单位：grapheme（与 `text` 对齐）还是字节（与引擎对齐），以及换算代价。
- 模式字面量：`{`、`}` 与反斜杠都要手工转义，是否需要原始字符串或 `regex` 字面量（新语法，需先定；示例因此写成 `\\w` 与 `\{`）。
- 替换模板语法 `$1` / `$<name>` 是否统一到其它工具链的写法。
