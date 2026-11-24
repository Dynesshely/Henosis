# map

不可变的键值集合，键唯一、查找可缺席。`Map<K, V>` 与 `list` 的互转都走显式入口：出去用 `keys` / `values` / `entries`，回来用 `Map.from`。

## 入口

- `Map<K, V>` —— 不可变映射；字面量 `{ "a": 1 }`。
- `MapEntry<K, V>` —— 键值对记录，字段 `key` / `value`；`entries()` 与 `Map.from` 的元素类型。
- 键必须可哈希且可判等；顺序由映射实现定义，文档不承诺插入序。
  **当前实现里键限 `Text`**（`K` 只接受字符串）：原生后端把键存成 `const char*` 并逐字比较；
  非字符串键要先定「可哈希」的接口与比较规则，不在这一版里。
- 值可以是任意标量或记录：`Integer` / `Number` / `Boolean` / `Text` / 记录 / `Json`。
  原生后端用带标签的值槽装载，标签由**静态类型**决定，所以 `Map<Text, V>` 的 `V` 必须能静态
  确定——写上类型注解，或用值类型一致的映射字面量 / `m.entries()` 初始化。
- 更新一律返回新 `Map`，原值保持可用。

## 函数表

| 名称 | 签名 | 说明 |
|---|---|---|
| `length` | `m.length -> Integer` | `Countable` 属性 |
| `isEmpty` | `m.isEmpty() -> Boolean` | `Countable` 方法 |
| `get` | `m.get(key: K) -> V?` | 缺失为 null；兜底只用 `??` |
| `has` | `m.has(key: K) -> Boolean` | 只看键是否存在；`contains` 是保留的别名 |
| `set` | `m.set(key: K, value: V) -> Map<K, V>` | 返回新 Map；键已存在则覆盖 |
| `remove` | `m.remove(key: K) -> Map<K, V>` | 返回新 Map；键缺失不报错 |
| `keys` | `m.keys() -> List<K>` | 快照 |
| `values` | `m.values() -> List<V>` | 快照；原生后端对 `V` = Integer / Text / 记录 / Number / Boolean 提供 |
| `entries` | `m.entries() -> List<MapEntry<K, V>>` | Map 到 List 的唯一出口 |
| `mapValues` | `m.mapValues(f: (V) => V2) -> Map<K, V2>` | 键不变，避免重哈希；`f` 必须是非捕获 lambda |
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

## 当前实现

- 解释器对所有组合都成立；`keys` / `values` / `entries` 都返回快照，更新一律返回新 Map。
- `values()` 在原生后端按 `V` 分派：Integer / Text / 记录是强类型列表，**Number / Boolean 走
  值槽列表**（`%hi_vlist` / `hi_vlist`）—— 元素的标签仍由静态类型写入与读回，
  `Map<Text, Boolean>.values()` 因此打印成 `[true]` 而不是 `[1]`。
- 值槽列表的`length`、下标、`print` 都可用；元素类型从变量标注或 `m.values()` 的 `V` 反推，
  反推不出来时**编译期报错**（而不是猜一个类型）。

## 原生后端边界（C / LLVM）

解释器对所有组合都成立；两个原生产物受「值槽 + 静态类型」的限制，边界如下：

| 组合 | 状态 |
|---|---|
| `Map<Text, Integer / Number / Boolean / Text / 记录 / Json>` | 支持（打印、`??`、`entries()` 遍历、`Map.from` 往返） |
| `keys` / `has` / `set` / `remove` / `entries` / `length` / `isEmpty` | 支持，与值类型无关 |
| `values()` | Integer（`List<Integer>`）、Text（`List<Text>`）、记录（`List<记录>`）走各自的强类型列表；Number / Boolean 走**带标签的值槽列表**（`%hi_vlist`，元素是值槽，标签仍由静态类型决定）；Json 仍没有对应的列表类型，后端报编译错误 |
| `mapValues(f)` | `f` 必须是**非捕获 lambda**（与列表的 `map` / `filter` 同一条限制）；`v => v` 直接搬运值槽；返回类型可由 lambda 体静态判定 |
| 键类型 | 只支持 `Text`（见「入口」） |
| `m.get(key)` 缺失 + `V` 是记录 | 原生产出该记录的零值；解释器给 `null`。**需要 null 语义时一律写 `??`** |

## 待定

- 键的可哈希约束如何表达（接口名、检查发生在编译期还是运行期），目前只在文档层声明。
- 映射字面量 `{}` 与代码块的消歧规则（0004 S-08）未定，直接影响上面示例的合法性。
- `Map.from` 的"重复键后者胜"是否与字面量、`set` 链保持一致，需要一次定稿。
