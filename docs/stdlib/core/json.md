# json

JSON 的读写。`record` 是唯一对象模型，JSON 只是它的文本形态。

## 入口

- `Json` —— 封闭 union：`JsonNull` / `JsonBool` / `JsonNumber` / `JsonString` / `JsonArray` / `JsonObject`，用 `switch` 穷尽解构。
- `JsonError` —— 继承 `Error`；`ParseError`（带 `position`）与 `ShapeError`（带 `path`）是它的两个子类。
- 常量：`Json.Constants.Null` —— JSON 的 null 节点。刻意与语言层 `null` 不同拼写：语言 `null` 表示**缺席**（`T?`），JSON 的 null 是一个**值**。
- `record` 的字段名即键名，序列化保持声明顺序。

解构绑定的类型：

| 模式 | 载荷 |
|---|---|
| `JsonNull` | 无（裸模式） |
| `JsonBool(b)` | `Boolean` |
| `JsonNumber(n)` | `Decimal`（JSON 数字不区分整数与小数） |
| `JsonString(s)` | `String` |
| `JsonArray(items)` | 该数组**本身**（可 `items.length`） |
| `JsonObject(fields)` | 该对象**本身**（可 `fields.length`） |

容器载荷刻意绑定容器本身而不是独立的 `List` / `Map`：三个后端对列表元素类型
的表示不同（C 的列表只装整数），绑定容器才能保证解释器 / C / LLVM 输出一致。

## 常量

| 名称 | 类型 | 说明 |
|---|---|---|
| `Json.Constants.Null` | `Json` | JSON 的 null 节点（与语言层表示缺席的 `null` 不同） |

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
    Err(e)   => { Log.warn("{e.path}: {e.message()}"); "" }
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

print("{total} {shape} {Json.equal(tree, Json.of(order))}")
```

上面这段三个后端（解释器 / C / LLVM）输出逐字节一致。
`Json.serialize(order, indent: 2)` 的格式固定为：容器每层换行、每层两空格、
键与值之间 `: `，空容器仍写作 `[]` / `{}`。

## 带目标类型的 parse（仅解释器）

```henosis
// 反序列化：目标类型由标注给出，失败同样只有 switch 一条路
let loaded: Result<Order, JsonError> = Json.parse(wire)
let title = switch loaded {
    Ok(o)  => "{o.id} = {o.total}"
    Err(e) => "{e.path} {e.message()}"
}
print(title)
```

**目前只有解释器实现这一段。** 原生后端（C / LLVM）的 `Result` 载荷是整数 /
文本，没有记录载体（`Result<记录>` 本身也尚未在后端落地），因此对
`Result<记录, ...> = Json.parse(...)` 直接报编译错误。要用原生后端时，
按上面的示例把目标类型写成 `Json` 再用 `at(...)` 取字段。

## 原生后端（C / LLVM）边界

| 能力 | 解释器 | C / LLVM |
|---|---|---|
| `parse` → `Json` 树、`at` / `length` / `Constants.Null` / `equal` | ✅ | ✅ |
| `parse` → 目标记录（`Result<Order, ...>`） | ✅ | ❌ 编译错误（缺 `Result<记录>`） |
| `serialize` / `of`：基础类型与「字段都是基础类型」的 `record` | ✅ | ✅ |
| `serialize` / `of`：嵌套 `record` | ✅ | ❌ 编译错误（后端记录字段只支持基础类型） |
| `serialize` / `of`：`List` / `Map` | ✅ | C ✅；LLVM ❌（缺循环构树） |
| `print(Json 值)` 与字符串插值 | ✅ | ✅（同一 `rt_json_display`） |
| `e.path` / `e.position` | ✅ | ✅（`position` 缺失时为 `null`） |

原生后端对 `Regex`（C 还含共享单元）返回**运行时** `Err`，文案与解释器一致；
其余不支持的静态类型在编译期报错。嵌套 `record` 的失败来自后端既有的记录字段表示
（字段按 `i8*` 传递），不是 Json 模块另行限制。

## 边界（不做什么）

- 不做 schema 校验语言 —— 类型系统就是 schema：`parse` 只回答「能否无歧义地填进 `T`」；需要运行时 schema、版本迁移的放 `extra`。
- 不做其它格式（YAML / TOML / CSV / XML）—— 各自独立模块，`json` 不冒充「通用序列化」。
- 不做时间与二进制的专用编码 —— `DateTime` 走 ISO 文本，由 `time` 负责解析；二进制暂无内建表示（见「待定」）。
- 不做流式与增量解析 —— 一次性 `parse`；超大文档用 `std.fs` 分块加 `extra` 的流式解析器，避免 API 面翻倍。
- 不做第二套对象模型 —— 对象变体内部就是有序键值序列（`Map<String, Json>` 的薄载体），没有增删改 API；解构绑定的仍是该容器（可 `.length`）。已知结构一律用 `record`，`Json` 树只在结构未知时使用。
- 不做缩进风格协商 —— 只有一个 `indent` 参数；键序、空格、换行不开放。
- 不把语言 `null` 与 JSON null 混同 —— `T?` 的 null 是缺席，`Json.Constants.Null` 是值；两者不会互相隐式转换。

## 待定

- 字段重命名与缺省值：`@json-name("...")` 这类字段注解依赖 S-16（字段修饰语法），当前 record 字段名原样作键。
- 数字精度：JSON 数字不区分 `Integer` / `Number` / `Decimal`；无类型树里统一用
  `f64` 承载（超出 `f64` 精确范围的整数会丢精度），目标类型解析时再按字段类型落地。
  若要逐字保留原文，需要把 `JsonNumber` 改成「原文 + 解析值」双载体，目前不做。
- 重复键：对象解析时原样保留（`at` / `equal` 取第一次出现），是否改为报错。
- 键顺序：`serialize` 保持 record 声明顺序；`equal` 忽略顺序。
- 目标类型的 `parse` 目前在原生后端不可用（缺 `Result<记录>` 载体）；若要保留
  这一能力，先补齐 `Result<记录>`，而不是退回 `Json.parse(s, into: Order.schema)`。
- JSON 文本字面量里的 `{` 必须写作 `\{`，是否需要原始字符串（同 `regex`）。
- `j.length` 对字符串按 0 计（只有数组 / 对象算容器）；若要把字符串也算 `Countable`，
  需要与 `isEmpty()` 一起定。