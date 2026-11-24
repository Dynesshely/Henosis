# json

JSON 的读写。`record` 是唯一对象模型，JSON 只是它的文本形态。

## 入口

- `Json` —— 封闭 union：`JsonNull` / `JsonBool` / `JsonNumber` / `JsonString` / `JsonArray` / `JsonObject`，用 `switch` 穷尽解构。
- `JsonError` —— 继承 `Error`；`ParseError`（带 `position`）与 `ShapeError`（带 `path`）是它的两个子类。
- 常量：`Json.Constants.Null` —— JSON 的 null 节点。刻意与语言层 `null` 不同拼写：语言 `null` 表示**缺席**（`T?`），JSON 的 null 是一个**值**。
- `record` 的字段名即键名，序列化保持声明顺序。

## 函数表

| 名称 | 签名 | 说明 |
|---|---|---|
| `serialize` | `Json.serialize(v: T, indent: Integer = 0) -> Result<String, JsonError>` | 值 → 文本；`indent: 0` 紧凑，`2` 两空格 |
| `parse` | `Json.parse(s: String) -> Result<T, JsonError>` | 文本 → `T`；`T` 由接收端标注给出，写 `Json` 得到无类型树 |
| `of` | `Json.of(v: T) -> Json` | record / 基础类型 / `List` / `Map` → `Json` 树，规则与 `serialize` 一致 |
| `at` | `j.at(path: String) -> Json?` | JSON Pointer（`/items/0/id`）；不存在为 null，不是错误 |
| `length` | `j.length -> Integer` | 元素数；与 `isEmpty()` 同属 `Countable`，非容器为 `0` |
| `equal` | `Json.equal(a: Json, b: Json) -> Boolean` | 深比较；对象键顺序不参与 |
| `path` | `e.path -> String` | `ShapeError` 中出错字段的 JSON Pointer，`""` 表示根 |
| `position` | `e.position -> Integer?` | `ParseError` 的字符偏移；形状错误为 null |

## 示例

```henosis
record Order {
    id:    String
    total: Decimal
}

let order: Order = Order(id: "A-1", total: 12.50)

// 序列化：失败只会是 Result，不是异常也不是空值
let wire = switch Json.serialize(order, indent: 2) {
    Ok(text) => text
    Err(e)   => { log("{e.path}: {e.message()}"); "" }
}

// 反序列化：目标类型由标注给出，失败同样只有 switch 一条路
let loaded: Result<Order, JsonError> = Json.parse(wire)
let title = switch loaded {
    Ok(o)  => "{o.id} = {o.total}"
    Err(e) => "{e.path} {e.message()}"
}

// 结构未知时目标类型写 Json：得到封闭 union，用 switch 穷尽
let tree: Json = switch Json.parse(wire) {
    Ok(j)  => j
    Err(e) => Json.of(order)
}
let total = tree.at("/total") ?? Json.Constants.Null

// 判别也走 switch：不额外提供 kind 之类的判别函数
let shape = switch tree {
    JsonObject(fields) => "{fields.length} keys"
    JsonArray(items)   => "{items.length} items"
    _                  => "scalar"
}

print("{title} {total} {shape}")
```

## 边界（不做什么）

- 不做 schema 校验语言 —— 类型系统就是 schema：`parse` 只回答「能否无歧义地填进 `T`」；需要运行时 schema、版本迁移的放 `extra`。
- 不做其它格式（YAML / TOML / CSV / XML）—— 各自独立模块，`json` 不冒充「通用序列化」。
- 不做时间与二进制的专用编码 —— `DateTime` 走 ISO 文本，由 `time` 负责解析；二进制暂无内建表示（见「待定」）。
- 不做流式与增量解析 —— 一次性 `parse`；超大文档用 `std.fs` 分块加 `extra` 的流式解析器，避免 API 面翻倍。
- 不做第二套对象模型 —— 对象变体只是 `Map<String, Json>` 的薄载体，没有增删改 API；已知结构一律用 `record`，`Json` 树只在结构未知时使用。
- 不做缩进风格协商 —— 只有一个 `indent` 参数；键序、空格、换行不开放。
- 不把语言 `null` 与 JSON null 混同 —— `T?` 的 null 是缺席，`Json.Constants.Null` 是值；两者不会互相隐式转换。

## 待定

- 字段重命名与缺省值：`@json-name("...")` 这类字段注解依赖 S-16（字段修饰语法），当前 record 字段名原样作键。
- 数字精度：JSON 数字不区分 `Integer` / `Number` / `Decimal`，当前按目标类型解析；无类型树里保留原文文本以免精度损失。
- 重复键：对象解析时后者覆盖（当前），是否改为报错。
- 键顺序：`serialize` 是否保证与 record 声明顺序一致；`equal` 已忽略顺序。
- `parse` 依赖接收端类型推导；若该推导不被采纳，退回显式 `Json.parse(s, into: Order.schema)`。
- JSON 文本字面量里的 `{` 必须写作 `\{`，是否需要原始字符串（同 `regex`）。