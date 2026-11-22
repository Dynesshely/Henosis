# integer

任意精度与定宽整数。自动长度由 `Integer` 承担，定宽与约束由修饰器表达。

## 入口

- `Integer` / `int` —— 自动长度整数，溢出自动提升。
- `int with 32b`、`int with 64b` —— 定宽。
- 修饰器：`signed` / `unsigned` / `positive-only` / `negative-only` / `not-zero` / `preferred-binary-format`。

## 函数表

| 名称 | 签名 | 说明 |
|---|---|---|
| `parse` | `Integer.parse(s: String) -> Result<Integer, ParseError>` | 十进制解析，允许前导 `+`/`-` |
| `tryParse` | `Integer.tryParse(s: String) -> Integer?` | 失败不报错，返回 null |
| `toString` | `n.to(.string) -> String` | 十进制 |
| `to` | `n.to(.hex)` / `.bin` / `.oct` | 进制转换，结果为 `String` |
| `abs` | `n.abs() -> Integer` | 无修饰器时为 `Integer` |
| `clamp` | `n.clamp(min: Integer, max: Integer) -> Integer` | 越界钳制 |
| `pow` | `n.pow(e: Integer) -> Integer` | 非负指数 |
| `gcd` | `a.gcd(b: Integer) -> Integer` | 最大公约数 |
| `isEven` | `n.isEven() -> Boolean` | |
| `isOdd` | `n.isOdd() -> Boolean` | |

常量：`Integer.MAX`、`Integer.MIN`（仅定宽类型有定义）。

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
- `Integer.parse` 是否接受下划线分隔符（`1_000`）。
