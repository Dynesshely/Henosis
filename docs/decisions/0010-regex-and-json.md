# 0010 — 正则与 JSON

- 状态：已落地
- 日期：2026-11-23

## 正则：绑定 Rust 的 `regex`

决定引入 `regex` crate，而不是自己写引擎。

理由：

1. 正则引擎的正确性（回溯、Unicode 类、量词）**不是这个项目的差异化所在**。自己写只会得到一个更慢、更容易出错的实现。
2. `regex` 是纯 Rust、无 C 依赖、无 unsafe 运行时依赖——不破坏"发布的二进制是自包含的"这条。
3. 语言侧的 API 面仍是自研的：`Regex.compile` / `isMatch` / `find` / `findAll` / `replace` / `split`，与 docs/stdlib/core/regex.md 一致。**外部库是实现，不是接口。**

这是一个明确的取舍：**标准库的"标准"体现在 API 面与行为约定，不体现在"每一行都自己写"。**

## JSON：自研

JSON 的语法足够小，且已经有一个为 LSP 写的最小实现（`json.rs`）。直接复用它做 `Json.parse` / `Json.stringify`，不引入 `serde_json`。

映射规则：

| JSON | 运行时值 |
|---|---|
| `null` | `null` |
| 数字（无小数） | `Integer` |
| 数字（有小数） | `Number` |
| 字符串 | `String` |
| 数组 | `List` |
| 对象 | `Map<String, _>` |

反向序列化时，`Ok` / `Err` 编码为 `{ "ok": ... }` / `{ "err": ... }`，`record` 带上 `__type` 字段。

## 一个语法陷阱

字符串插值用 `{ }`，所以 JSON 文本里的花括号必须转义：

```henosis
let wire = "\{\"name\":\"ada\"}"   // 正确
let bad  = "{\"name\":\"ada\"}"    // 被当成插值，解析失败
```

这是 `LEX-08` 的延伸：**插值与 JSON 语法在同一层冲突**。长期方案是引入 raw string，需要单独定语法。
