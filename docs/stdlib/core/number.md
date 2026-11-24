# number

双精度浮点（`f64`），类型名 `Number`，简写 `number`。精度承诺与十进制内核归 `decimal`，这里只描述浮点实例方法。

## 入口

- `Number` / `number` —— 双精度浮点；整数字面量与 `Integer` 参与算术时按需提升成 `Number`。
- `Number.parse` / `Number.tryParse` —— 文本转浮点，见函数表。

## 函数表

实例方法都是 `Math.*` 静态形式的**等价写法**，语义与错误完全一致（见 `math`）。

| 名称 | 签名 | 说明 |
|---|---|---|
| `parse` | `Number.parse(s: String) -> Result<Number, ParseError>` | 十进制解析 |
| `tryParse` | `Number.tryParse(s: String) -> Number?` | 失败不报错，返回 null |
| `abs` | `x.abs() -> Number` | 绝对值；等价于 `Math.abs(x)` |
| `floor` | `x.floor() -> Integer` | 向下取整 |
| `ceil` | `x.ceil() -> Integer` | 向上取整 |
| `round` | `x.round() -> Integer` | 四舍五入，**远离零**（`-2.5 -> -3`）|
| `trunc` | `x.trunc() -> Integer` | 向零截断 |
| `sqrt` | `x.sqrt() -> Result<Number, MathError>` | 平方根；负数报错 |

## 示例

```henosis
let x: Number = 2.6

print(x.abs())              // 2.6
print(x.floor())            // 2
print(x.ceil())             // 3
print(x.round())            // 3
print(x.trunc())            // 2
print((-2.5).round())       // -3   （远离零）

switch (-1.0).sqrt() {
    Ok(v)  => print(v)
    Err(e) => print(e.message())   // Math.sqrt 的参数不能为负
}

let parsed = Number.parse("1.5")   // Result<Number, ParseError>
let fallback = Number.tryParse("x") ?? 0.0
print(fallback)                    // 0.0
```

## 边界（不做什么）

- 不做十进制精确运算 —— 那是 `decimal` 的职责，避免"两种小数"。
- 不做超越函数 —— `sin` / `cos` / `ln` / `exp` 依赖宿主数学库，归 `std` / `extra`；`sqrt` 是唯一例外，因为它有跨平台一致的 IEEE 结果。
- 不做格式化 —— 千分位、有效位归 `text`。
- 不提供隐式截断 —— 浮点转整数必须显式调用取整方法。

## 待定

- `Number` 是否引入 `NaN` / `Infinity` 的字面量与判定 API 未定；当前 `sign` 对它们按比较结果归类（`NaN` 归 0）。
- `Number.parse` 是否接受 `1_000.5` 这类分隔符未定。
- 浮点与 `Decimal` 的互转时机未定。
