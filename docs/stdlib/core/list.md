# list

不可变的有限序列：承载数据、随机访问、链式变换。`List<T>` 是容器本体，不承担惰性。

## 入口

- `List<T>` —— 不可变序列；字面量 `[1, 2, 3]`，空槽规则见 0004。
- 下标语法 `xs[i]`：仅在下标已证明有效时使用，越界是运行时故障。
- 安全取值 `xs.get(i)`：越界返回 null，与 `Map.get` 同形。
- 变换方法在 `List` 上**立即求值**并返回 `List`；`iter` 提供同名同义的惰性形态。

## 函数表

| 名称 | 签名 | 说明 |
|---|---|---|
| `length` | `xs.length -> Integer` | `Countable` 属性，不带括号 |
| `isEmpty` | `xs.isEmpty() -> Boolean` | `Countable` 方法，带括号 |
| `get` | `xs.get(i: Integer) -> T?` | 越界为 null |
| `map` | `xs.map(f: (T) => U) -> List<U>` | 一一映射，保序 |
| `filter` | `xs.filter(p: (T) => Boolean) -> List<T>` | 保序 |
| `flatMap` | `xs.flatMap(f: (T) => List<U>) -> List<U>` | 映射后展平一层 |
| `fold` | `xs.fold(init: U, f: (U, T) => U) -> U` | 左折叠；归约只有这一个入口 |
| `slice` | `xs.slice(from: Integer, to: Integer) -> List<T>` | 左闭右开，越界钳制 |
| `concat` | `xs.concat(other: List<T>) -> List<T>` | 拼接，两侧都不修改 |
| `sorted` | `xs.sorted(by: (T, T) => Integer = natural) -> List<T>` | 稳定排序；`T` 需可比较 |
| `distinct` | `xs.distinct() -> List<T>` | 按首次出现保序 |
| `contains` | `xs.contains(x: T) -> Boolean` | 按元素相等判定 |
| `join` | `xs.join(sep: String) -> String` | 仅 `List<Integer>` 目前；字符串归并属未来扩展 |
| `sum` | `xs.sum() -> Number` | 求和；空表为 0 |
| `product` | `xs.product() -> Number` | 求积；空表为 1 |
| `mean` | `xs.mean() -> Number?` | 算术平均；空表为 null |
| `min` | `xs.min() -> T?` | 最小元素；空表为 null |
| `max` | `xs.max() -> T?` | 最大元素；空表为 null |
| `iter` | `xs.iter() -> Iter<T>` | 转为惰性迭代器，见 [iter](iter.md) |

## 示例

```henosis
let words: List<String> = ["ada", "grace", "alan", "ada"]

let names = words
                .filter(w => w.count(.inGrapheme) >= 3)
                .map(w => w.to(.upper))
                .distinct()
                .sorted()                       // ["ADA", "ALAN", "GRACE"]

print(names.join(", "))                     // "ADA, ALAN, GRACE"

let first  = words.get(0) ?? "none"         // "ada"
let absent = words.get(9) is null           // true

let total = [1, 2, 3, 4].fold(0, (acc, x) => acc + x)   // 10
```

## 边界（不做什么）

- **不做惰性**：`map` / `filter` / `flatMap` 立即遍历并返回新 `List`；无限来源与单遍管道归 `iter`。
- **不做流式取用**：`take` / `drop` / `chunk` / `zip` / `chain` 只在 `iter`；有限区间用 `slice`，拼接用 `concat`。
- **聚合是终结子，不是独立模块**：`sum` / `product` / `min` / `max` / `mean` / `fold` 定义在 `iter` 的终结操作上，`List` 直接提供同名终结子（内部走 `iter`）；`math` 只收纯算法（阶乘、素性、模幂）。
- **不做字符串格式化**：`join` 只负责插入分隔符；大小写、补零、千分位归 `text`。
- **不提供第二套兜底**：安全取值只有 `get` 加上 `??`；没有 `getOrElse`，也没有强制取值。
- **不做可变写入**：所有变换返回新列表；就地修改与共享状态归 `cell` 或平台层。

## 待定

- 元素相等与可比较的依据（`Equals` / `Comparable` 接口）尚未定义，`contains` / `distinct` / `sorted` 等它定稿。
- 默认比较器 `natural` 的写法是否改为 `sorted()` 与 `sorted(by: ...)` 两个重载（当前只保留一个签名）。
- 是否补 `reverse`：现有 API 无法表达，但会增加表行；`shuffle` 则等 `random` 模块。
- 聚合终结子对空集合的语义：`sum` 为 0、`product` 为 1（幺元），`min` / `max` / `mean` 返回 `T?`。
