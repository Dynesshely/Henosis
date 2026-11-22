# map

不可变的键值集合，键唯一、查找可缺席。`Map<K, V>` 与 `list` 的互转都走显式入口：出去用 `keys` / `values` / `entries`，回来用 `Map.from`。

## 入口

- `Map<K, V>` —— 不可变映射；字面量 `{ "a": 1 }`。
- `MapEntry<K, V>` —— 键值对记录，字段 `key` / `value`；`entries()` 与 `Map.from` 的元素类型。
- 键必须可哈希且可判等；顺序由映射实现定义，文档不承诺插入序。
- 更新一律返回新 `Map`，原值保持可用。

## 函数表

| 名称 | 签名 | 说明 |
|---|---|---|
| `length` | `m.length -> Integer` | `Countable` 属性 |
| `isEmpty` | `m.isEmpty() -> Boolean` | `Countable` 方法 |
| `get` | `m.get(key: K) -> V?` | 缺失为 null；兜底只用 `??` |
| `has` | `m.has(key: K) -> Boolean` | 只看键是否存在 |
| `set` | `m.set(key: K, value: V) -> Map<K, V>` | 返回新 Map；键已存在则覆盖 |
| `remove` | `m.remove(key: K) -> Map<K, V>` | 返回新 Map；键缺失不报错 |
| `keys` | `m.keys() -> List<K>` | 快照 |
| `values` | `m.values() -> List<V>` | 快照 |
| `entries` | `m.entries() -> List<MapEntry<K, V>>` | Map 到 List 的唯一出口 |
| `mapValues` | `m.mapValues(f: (V) => V2) -> Map<K, V2>` | 键不变，避免重哈希 |
| `from` | `Map.from(entries: List<MapEntry<K, V>>) -> Map<K, V>` | List 到 Map 的唯一入口；重复键后者胜 |

## 示例

open: 映射字面量 `{}` 与代码块的消歧未定（0004 S-08）。

```henosis
let scores: Map<String, Integer> = { "ada": 36, "grace": 42 }

let ada     = scores.get(key: "ada") ?? 0      // 36
let missing = scores.get(key: "bob") ?? 0      // 0
let known   = scores.has(key: "grace")         // true

let next  = scores.set(key: "bob", value: 7)   // 新 Map，scores 仍是 2 项
let names = next.keys().sorted()               // ["ada", "bob", "grace"]

let total = next.values().fold(0, (acc, v) => acc + v)   // 85

for entry in next.entries() {
    print("{entry.key} = {entry.value}")
}

let rebuilt = Map.from(next.entries())         // 往返等价
```

## 边界（不做什么）

- **不提供第二套兜底**：没有 `getOrElse`；缺失一律 `??`，判空一律 `is` / `is not`。
- **不把 Map 变成可迭代对象**：遍历一律经 `entries()`，避免"直接遍历顺序"与"快照顺序"两套语义。
- **不做列表化的第二条路**：没有 `.to(.list)`；`keys` / `values` / `entries` 就是全部出口。
- **不做多值映射**：一键多值用 `Map<K, List<V>>` 显式表达，不提供 `add` 或 `MultiMap`。
- **不做排序**：顺序不属于 Map 契约；按键排序写 `m.entries().sorted(by: ...)`。
- **不做可变写入与嵌套路径语法**：更新返回新 Map；多层查找逐层 `get`，不引入 `path` / `query` 一类 DSL。

## 待定

- 键的可哈希约束如何表达（接口名、检查发生在编译期还是运行期），目前只在文档层声明。
- 映射字面量 `{}` 与代码块的消歧规则（0004 S-08）未定，直接影响上面示例的合法性。
- `Map.from` 的"重复键后者胜"是否与字面量、`set` 链保持一致，需要一次定稿。
