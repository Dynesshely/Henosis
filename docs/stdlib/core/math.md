# math

纯数值算法：阶乘、素性、模幂、整数平方根。`Math` 是不构造实例的命名空间。

**集合聚合不在这里**——`sum` / `mean` / `min` / `max` 是 `iter` 的终结子（`List` 同名可用），以免同一件事有两种写法。

## 入口

- `Math` —— 静态命名空间；成员写作 `Math.factorial(n)`，可接入管道：`n |> Math.isqrt`。
- `MathError` —— 继承 `Error`，用 `e.message()` 读取原因。
- 常量：`Math.PI`、`Math.E`（`Number` 语境，精度见待定）。
- 判定规则：输入违反定义域是**错误**，返回 `Result<T, MathError>`；没有"空集合"这种情形（聚合已移出）。

## 函数表

| 名称 | 签名 | 说明 |
|---|---|---|
| `isqrt` | `Math.isqrt(n: Integer) -> Result<Integer, MathError>` | 整数平方根，向下取整；负数报错 |
| `factorial` | `Math.factorial(n: Integer) -> Result<Integer, MathError>` | 任意精度阶乘；负数报错 |
| `binomial` | `Math.binomial(n: Integer, k: Integer) -> Result<Integer, MathError>` | 组合数；`n < 0` 报错，`k` 越界为 0 |
| `powMod` | `Math.powMod(base: Integer, exp: Integer, modulus: Integer) -> Result<Integer, MathError>` | 模幂；`modulus` 为 0 报错 |
| `isPrime` | `Math.isPrime(n: Integer) -> Boolean` | `n < 2` 为 false |
| `primes` | `Math.primes(limit: Integer) -> Iter<Integer>` | 小于 `limit` 的素数，惰性产出 |

## 示例

```henosis
let xs: List<Integer> = [3, 1, 4, 1, 5]

let total: Integer   = xs.sum()        // 14   （终结子在 iter，List 同名可用）
let top: Integer?    = xs.max()        // 5

switch Math.factorial(5) {
    Ok(v)  => print(v)                          // 120
    Err(e) => print(e.message())
}

for p in Math.primes(30) {
    print("{p}")                                // 2 3 5 7 11 13 17 19 23 29
}

let modexp = Math.powMod(2, 100, 1_000_000_007) // Result<Integer, MathError>
```

## 边界（不做什么）

- **不做单值算术**：`abs` / `gcd` / `pow` / `clamp` 归 `integer`，幂运算 `**` 是语言运算符；不提供 `Math.pow`。
- **不做十进制内核**：精度、表示与舍入归 `decimal`（0003：定点、固定精度）；`mean` 只做累加与除法，不另立十进制实现。
- **不做浮点超越函数**：`sin` / `cos` / `ln` / `exp` 依赖宿主数学库、无法跨平台复现，归 `std` / `extra`。
- **不做格式化**：千分位、有效位、单位归 `text`；`Math` 只返回数值。
- **不做随机**：随机数需要独立的 `random` 模块（未排期），`Math` 保持纯函数。
- **不做容器变换**：`List` / `Iter` 的变换归 `list` / `iter`；`Math.primes` 只借用 `Iter` 作为产出形态。
- **不做矩阵与统计推断**：协方差、回归、线性代数属 `extra`，不进 `core`。

## 待定

- `isPrime` 对大整数是确定性判定还是概率判定，阈值与轮数未定（影响可复现性）。
- `Math.PI` / `Math.E` 的类型（`Number` 还是 `Decimal`）与有效位数未定。
- `primes(limit)` 对超大 `limit` 的内存上限与分段策略未定。
