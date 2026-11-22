# iter

惰性、单遍的序列视图。`Iter<T>` 只描述"下一个是什么"，不持有元素，也不承诺有限。

## 入口

- `xs.iter()` —— 从 `List` 取得 `Iter`，是唯一的容器入口（不设 `Iter.from`）。
- `Iter.repeat(value)` —— 无限常量序列。
- 惰性变换 `map` / `filter` / `flatMap` 与 `list` 同名同义，只把求值推迟到消费时；终端 `fold` 也是同名同义。
- `for` 直接消费 `Iter`：边产边消费，循环退出后剩余部分不再产生。

## 函数表

| 名称 | 签名 | 说明 |
|---|---|---|
| `iter` | `xs.iter() -> Iter<T>` | List 到 Iter；不复制元素 |
| `repeat` | `Iter.repeat(value: T) -> Iter<T>` | 无限，必须经 `take` / `takeWhile` 收敛 |
| `take` | `it.take(n: Integer) -> Iter<T>` | 前 n 个；不足 n 不报错 |
| `takeWhile` | `it.takeWhile(p: (T) => Boolean) -> Iter<T>` | 首个不满足处停止 |
| `drop` | `it.drop(n: Integer) -> Iter<T>` | 跳过前 n 个 |
| `dropWhile` | `it.dropWhile(p: (T) => Boolean) -> Iter<T>` | 跳过开头连续满足者 |
| `zip` | `it.zip(other: Iter<U>) -> Iter<(T, U)>` | 以短者结束 |
| `chain` | `it.chain(other: Iter<T>) -> Iter<T>` | 先耗尽自身再接对方 |
| `chunk` | `it.chunk(n: Integer) -> Iter<List<T>>` | 每 n 个一块，末块可短 |
| `to` | `it.to(.list) -> List<T>` | 物化；对无限来源不终止 |
| `sum` | `it.sum() -> T` | 终结子；空集为 0（幺元） |
| `product` | `it.product() -> T` | 终结子；空集为 1（幺元） |
| `min` | `it.min() -> T?` | 终结子；空集为 null；`T` 需可比较 |
| `max` | `it.max() -> T?` | 同上 |
| `mean` | `it.mean() -> Decimal?` | 终结子；空集为 null |

## 示例

```henosis
let xs: List<Integer> = [1, 2, 3, 4, 5, 6]

let squares = xs.iter()
                .map(x => x * x)
                .filter(x => x % 2 == 0)
                .take(2)
                .to(.list)                  // [4, 16]

let head      = Iter.repeat(7).take(3).to(.list)   // [7, 7, 7]
let tailTotal = xs.iter().drop(3).fold(0, (acc, x) => acc + x)   // 15

for block in xs.iter().chunk(2) {
    print(block.length)                 // 2 2 2
}
```

## 边界（不做什么）

- **没有 `length` / `isEmpty` / `get`**：长度未知且不可随机访问；要长度先 `.to(.list)`，要计数用 `fold`。
- **没有 `sorted` / `distinct` / `contains`**：这些需要完整元素集或重新遍历，归 `list`；先物化再调用。
- **没有 `count()` 终端**：单遍且可能无限，零参计数会静默挂死；计数用 `fold` 或物化后 `.length`。
- **聚合只在这里定义**：`sum` / `product` / `min` / `max` / `mean` 是终结子，`list` 提供同名便捷形态，`math` 不重复提供。
- **不做区间构造**：`..` / `...` 是语言的字面量范围（0004），`Iter.range` 会是第二套区间 API。
- **不做缓存与重放**：`Iter` 是单遍视图，同一实例消费一次即失效；需要重放先 `.to(.list)`。
- **不做并行**：并行切分是 `for ... with N parts` 的职责，`iter` 保持顺序语义。
- **何时用哪个**：有限且需多次或随机访问 → `list`；一遍扫描、只取前缀、来源无限 → `iter`；已在 `List` 上时不要多写 `.iter()`，`xs.map(...)` 与 `xs.iter().map(...).to(.list)` 等价而更短。

## 待定

- 范围字面量能否直接取得 `Iter`（如 `0..n` 后接方法）：语法未覆盖，示例暂不使用范围。
- `zip` 产出的元组如何在 `for` 中解构：0004 只有 `switch` 的元组模式，此处待补。
- `chunk(n)` 在 `n <= 0` 时的行为（错误 / 空 / 故障）未定。
- `Iter` 的单遍契约是否改为可重放：会影响 `repeat` 与管道缓存的实现成本。
