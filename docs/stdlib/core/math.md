# math

标量数值函数与整数数论算法。`Math` 是不构造实例的命名空间；常量收在只读的二级命名空间 `Math.Constants` 里。

**集合聚合不在这里**——`sum` / `mean` / `min` / `max` 是 `iter` 的终结子（`List` 同名可用），以免同一件事有两种写法。

## 入口

- `Math` —— 静态命名空间；成员写作 `Math.factorial(n)`。管道仍是保留语法，尚未实现（issue #9）。
- `Math.Constants` —— 只读常量命名空间，只承载 `Pi` / `E`。它不能再往下挂别的成员，也不能整体取值：`Math.Constants` 单独出现是错误，必须写到常量名（`Math.Constants.Pi`）。
- `MathError` —— 继承 `Error`，用 `e.message()` 读取原因。
- 判定规则：定义域违规是**错误**，返回 `Result<T, MathError>`；签名不是 `Result` 的 API（`clamp`、实例 `pow`）把参数非法当**运行时错误**。

## 常量

| 名称 | 类型 | 说明 |
|---|---|---|
| `Math.Constants.Pi` | `Number` | 圆周率 π ≈ 3.141592653589793 |
| `Math.Constants.E` | `Number` | 自然常数 e ≈ 2.718281828459045 |

常量与函数一样可参与表达式：`let turn = 2.0 * Math.Constants.Pi`。

## 函数表

`T` 表示「`Integer` 或 `Number`」：入参是 `Integer` 就返回 `Integer`，是 `Number` 就返回 `Number`；混合实参一律提升成 `Number`。

| 名称 | 签名 | 说明 |
|---|---|---|
| `abs` | `Math.abs(x: T) -> T` | 绝对值；不改变数值类别 |
| `sign` | `Math.sign(x: T) -> Integer` | 符号：负数 -1，零 0，正数 1 |
| `min` | `Math.min(a: T, b: T) -> T` | 两个标量取小；混合类型返回 `Number` |
| `max` | `Math.max(a: T, b: T) -> T` | 两个标量取大；混合类型返回 `Number` |
| `clamp` | `Math.clamp(x: T, lo: T, hi: T) -> T` | 钳制到 `[lo, hi]`；`lo > hi` 是运行时错误 |
| `floor` | `Math.floor(x: T) -> Integer` | 向下取整；`Integer` 原样返回 |
| `ceil` | `Math.ceil(x: T) -> Integer` | 向上取整；`Integer` 原样返回 |
| `round` | `Math.round(x: T) -> Integer` | 四舍五入，**远离零**（`-2.5 -> -3`）|
| `trunc` | `Math.trunc(x: T) -> Integer` | 向零截断 |
| `sqrt` | `Math.sqrt(x: Number) -> Result<Number, MathError>` | 平方根；负数报错 |
| `pow` | `Math.pow(base: Number, exp: Number) -> Number` | 幂，与 C `pow` 同义，**恒返回 `Number`** |
| `isqrt` | `Math.isqrt(n: Integer) -> Result<Integer, MathError>` | 整数平方根，向下取整；负数报错 |
| `gcd` | `Math.gcd(a: Integer, b: Integer) -> Integer` | 最大公约数；负数取绝对值，`gcd(0, 0) = 0` |
| `lcm` | `Math.lcm(a: Integer, b: Integer) -> Integer` | 最小公倍数；负数取绝对值，`lcm(0, 0) = 0` |
| `factorial` | `Math.factorial(n: Integer) -> Result<Integer, MathError>` | 阶乘；负数或结果超出 `i64` 报错 |
| `binomial` | `Math.binomial(n: Integer, k: Integer) -> Result<Integer, MathError>` | 组合数；`n < 0` 报错，`k` 越界为 0 |
| `powMod` | `Math.powMod(base: Integer, exp: Integer, modulus: Integer) -> Result<Integer, MathError>` | 模幂；模数为 0 或指数为负报错 |
| `isPrime` | `Math.isPrime(n: Integer) -> Boolean` | 素性判定；`n < 2` 为 false |
| `primes` | `Math.primes(limit: Integer) -> Iter<Integer>` | 小于 `limit` 的素数；可 `for` 遍历，后端用整数列表承载（与 `Iter` 的既有后端表示一致）|

## 示例

```henosis
let xs: List<Integer> = [3, 1, 4, 1, 5]

let total: Integer   = xs.sum()        // 14   （终结子在 iter，List 同名可用）
let top: Integer?    = xs.max()        // 5

print(Math.abs(-7))                    // 7
print(Math.sign(-3))                   // -1
print(Math.min(3, 9))                  // 3
print(Math.clamp(5, 1, 3))             // 3
print(Math.floor(2.6))                 // 2
print(Math.round(-2.5))                // -3
print(Math.trunc(-2.5))                // -2
print(Math.pow(2, 10))                 // 1024.0
print(Math.gcd(12, 18))                // 6
print(Math.isPrime(7))                 // true
print(Math.Constants.Pi)               // 3.141592653589793

switch Math.factorial(5) {
    Ok(v)  => print(v)                          // 120
    Err(e) => print(e.message())
}

switch Math.sqrt(-1.0) {
    Ok(v)  => print(v)
    Err(e) => print(e.message())                // Math.sqrt 的参数不能为负
}

for p in Math.primes(30) {
    print("{p}")                                // 2 3 5 7 11 13 17 19 23 29
}

let modexp = Math.powMod(2, 100, 1_000_000_007) // Result<Integer, MathError>
let n = -7
print(n.abs())                          // 7  实例方法只是静态形式的等价写法
print(n.sign())                         // -1
print(n.gcd(21))                        // 7
print(n.lcm(21))                        // 21
print(n.pow(3))                         // -343
```

## 边界（不做什么）

- **不做十进制内核**：精度、表示与舍入归 `decimal`（0003：定点、固定精度）；`mean` 只做累加与除法，不另立十进制实现。
- **不做浮点超越函数**：`sin` / `cos` / `ln` / `exp` 依赖宿主数学库、无法跨平台复现，归 `std` / `extra`。
- **不做格式化**：千分位、有效位、单位归 `text`；`Math` 只返回数值。
- **不做随机**：随机数需要独立的 `random` 模块（未排期），`Math` 保持纯函数。
- **不做容器变换**：`List` / `Iter` 的变换归 `list` / `iter`；`Math.primes` 只借用 `Iter` 作为产出形态，不提供 map / filter。
- **不做矩阵与统计推断**：协方差、回归、线性代数属 `extra`，不进 `core`。
- **实例方法不分叉**：`n.abs()` 与 `Math.abs(n)` 是同一个实现，语义、错误与返回类别完全一致；不允许只在一侧加能力。

## 待定

- 整数结果的上限对齐两个后端的 `i64`：`factorial` / `binomial` / `lcm` / 实例 `pow` 超出 `i64` 时报错，而不是像解释器的 `i128` 那样继续算。是否把 `Integer` 全线上限写进类型系统未定。
- `isPrime` 对大整数是确定性判定还是概率判定，阈值与轮数未定（影响可复现性）。
- `Math.Constants.Pi` / `Math.Constants.E` 的精度承诺（`f64` 最短往返）是否够用，还是需要 `Decimal` 版本，未定。
- `primes(limit)` 对超大 `limit` 的内存上限与分段策略未定；当前实现是「先算完再交给 `Iter`」，不是流式筛法。
- `Iter<Integer>` 在解释器里是 `Value::Iter`，两个后端沿用既有的 `hi_ilist` 表示：直接打印 `Math.primes(n)` 时解释器打印 `<iter #N>`、后端打印列表。遍历（`for`）结果一致，这属于 `Iter` 在后端的既有偏差。
