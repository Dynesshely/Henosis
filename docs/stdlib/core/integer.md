# integer

任意精度与定宽整数。自动长度由 `Integer` 承担，定宽与约束由修饰器表达。

## 入口

- `Integer` / `int` —— 自动长度整数，溢出自动提升。
- `int with 32b`、`int with 64b` —— 定宽。
- 修饰器：`signed` / `unsigned` / `positive-only` / `negative-only` / `not-zero` / `preferred-binary-format`。
- `Integer.Constants` —— 只读常量命名空间，只承载 `Max` / `Min`。它不能再往下挂别的成员，
  也不能整体取值：`Integer.Constants` 单独出现是错误，必须写到常量名。

## 常量

| 名称 | 类型 | 说明 |
|---|---|---|
| `Integer.Constants.Max` | `Integer` | `9223372036854775807`，`i64` 上界 |
| `Integer.Constants.Min` | `Integer` | `-9223372036854775808`，`i64` 下界 |

**宽度**：与原生后端的 `i64` 对齐（两个后端的 `hi_int` 就是 `i64`），不随解释器内部的
`i128` 放大——否则同一个常量在三条执行路径上会给出不同的值。解释器仍能算出超出
`i64` 的中间结果，但那不是这两个常量的含义。

## 函数表

| 名称 | 签名 | 说明 |
|---|---|---|
| `parse` | `Integer.parse(s: String) -> Result<Integer, ParseError>` | 十进制解析，允许前导 `+`/`-` |
| `tryParse` | `Integer.tryParse(s: String) -> Integer?` | 失败不报错，返回 null |
| `toString` | `n.to(.string) -> String` | 十进制 |
| `to` | `n.to(.hex)` / `.bin` / `.oct` | 进制转换，结果为 `String` |
| `abs` | `n.abs() -> Integer` | 绝对值；等价于 `Math.abs(n)` |
| `sign` | `n.sign() -> Integer` | 负数 -1，零 0，正数 1；等价于 `Math.sign(n)` |
| `clamp` | `n.clamp(min: Integer, max: Integer) -> Integer` | 钳制到 `[min, max]`；`min > max` 是运行时错误 |
| `pow` | `n.pow(e: Integer) -> Integer` | 非负指数；负指数是运行时错误，结果超出 `i64` 也报错 |
| `gcd` | `n.gcd(m: Integer) -> Integer` | 最大公约数；等价于 `Math.gcd(n, m)` |
| `lcm` | `n.lcm(m: Integer) -> Integer` | 最小公倍数；等价于 `Math.lcm(n, m)` |
| `isEven` | `n.isEven() -> Boolean` | 偶数判定 |
| `isOdd` | `n.isOdd() -> Boolean` | 奇数判定 |

## 示例

```henosis
let age: Integer = 30
let limit: int with positive-only = 200

let parsed = Integer.parse("42")          // Result<Integer, ParseError>
let fallback = Integer.tryParse("x") ?? 0 // 0

print(age.to(.hex))                       // "1e"
```

## 边界（不做什么）

- 不做十进制运算 —— 那是 `decimal` 的职责，避免"两种小数"。
- 不做大整数的专用算法（模幂、素性）—— 放 `math`。
- 不做格式化（千分位、补零）—— 放 `text`。

## 待定

- 定宽溢出策略（trap / wrap / saturate）由修饰器选择还是由全局配置决定。
- `int with 32b` 这类定宽类型的上下界是否也走 `Integer.Constants`（以及如何区分）未定；
  当前 `Integer.Constants.Max` / `.Min` 固定是默认 `Integer` 的 `i64` 边界。
- `Integer.parse` 是否接受下划线分隔符（`1_000`）。
