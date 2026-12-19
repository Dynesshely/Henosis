# text

字符串与文本处理。`String` 是 UTF-8 存储、grapheme 感知索引的不可变序列。

## 入口

- `String` / `string`
- 插值 `"{name}"`；转义 `\{`；多行 `"""`
- 闭合选项集：`String.cases`（`.upper` / `.lower` / `.title`）、`String.units`（`.inGrapheme` / `.inByte` / `.inCodePoint`）

## 函数表

| 名称 | 签名 | 说明 |
|---|---|---|
| `count` | `s.count(.inGrapheme) -> Integer` | 按单位计数 |
| `grapheme` | `s.grapheme(i: Integer) -> String` | 第 i 个 grapheme；越界返回空串 |
| `slice` | `s.slice(from: Integer, to: Integer) -> String` | grapheme 下标，左闭右开 |
| `to` | `s.to(.upper) -> String` | 大小写转换 |
| `trim` | `s.trim() -> String` | 去首尾空白 |
| `split` | `s.split(sep: String) -> List<String>` | 不保留分隔符 |
| `join` | `List<String>.join(sep: String) -> String` | 归并（见 `list`） |
| `replace` | `s.replace(old: String, new: String) -> String` | 字面替换 |
| `startsWith` | `s.startsWith(p: String) -> Boolean` | |
| `endsWith` | `s.endsWith(p: String) -> Boolean` | |
| `contains` | `s.contains(p: String) -> Boolean` | 字面子串 |
| `indexOf` | `s.indexOf(p: String) -> Integer?` | grapheme 下标；找不到为 null |
| `padStart` | `s.padStart(n: Integer, fill: String = " ") -> String` | |
| `padEnd` | `s.padEnd(n: Integer, fill: String = " ") -> String` | |
| `format` | `value.format(pattern: String) -> String` | 数值/时间格式化 |

## 示例

```henosis
let name: String = "ada"
let greeting = "hello, {name}!"
let upper = name.to(.upper)                 // "ADA"
let n: Integer = "héllo".count(.inGrapheme) // 5
let parts = "a,b,c".split(",")              // ["a", "b", "c"]
```

## 边界（不做什么）

- 不做正则 —— 见 `regex`。
- 不做编码转换（UTF-16、GBK）—— 见 `unicode` 或按需加载。
- 不做模板引擎 —— `view` 仍是保留语法，尚未实现（issue #9）；当前没有结构化拼接的 view 语义。

## 待定

- `slice` 越界是报错还是钳制（当前：钳制）。
- 是否提供 `StringBuilder`：链式 `.append()` 在不可变字符串上语义不清。
