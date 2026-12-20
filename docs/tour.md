# Henosis 语言导览

Henosis 是一门把**标准库当作语言本体**的编程语言：通用能力全部内置，而不是交给第三方生态（见 [architecture.md](architecture.md)）。它围绕四条原则设计——标准库即语言本体（`core` / `std` / `extra` 三层）、链式 + 声明式优先、数据与处理分离、可机器验证。语法基线见 [0004-syntax-baseline.md](decisions/0004-syntax-baseline.md)；需要先说明，下面的示例是**语法设计样本**，不是可运行程序。

## 1. 从 hello world 开始

[01-hello-world.henosis](../examples/basic/01-hello-world.henosis) 给出入口约定。函数声明关键字只有 `fn` 与 `function`，省略关键字的特权留给 `main`：

```henosis
main() {
    let message: string = "hello, world"
    print(message)
}
```

## 2. 变量与类型

[02-arithmetic.henosis](../examples/basic/02-arithmetic.henosis) 展示 `Integer` / `Number` 及简写、整数除法与可读分隔符（千分位数字要用反引号包住，如 `` `1,000,000` ``）：

```henosis
let a: Integer   = 1 + 1                        // 与 int 等价
let b: Number    = 1.5                          // 与 number 等价
let c            = 2 * 3 + 4                    // 14
let d            = (2 + 3) * 4                  // 20
let e            = 7 / 2                        // Integer 除法 → 3
```

`let` 不可变、`var` 可变；区间 `..` 左闭右开，`...` 左闭右闭（[03-bindings.henosis](../examples/basic/03-bindings.henosis)）：

```henosis
let name:  String  = "ada"              // 不可变
var total: Integer = 0                  // 可变（局部）

for n in 1...10 {                       // 1..10 左闭右开，1...10 左闭右闭
    total += n
}
```

## 3. 函数与 lambda

[06-functions.henosis](../examples/basic/06-functions.henosis)：`fn` / `function`、前后置返回类型、`=>` 表达式体；lambda 从 `x => x * 2` 到 `(x: Integer) -> Integer { x * 2 }` 共四种形态。闭包捕获不可变快照，可变状态必须显式用 `Cell`（[07-closures.henosis](../examples/basic/07-closures.henosis)）。

```henosis
fn add(a: Integer, b: Integer) -> Integer {             // 声明关键字仅 fn 与 function；省略只允许 main
    a + b                                               // 末尾表达式即返回值
}

fn square(n: int) -> int => n * n                           // 表达式体只用 =>
```

## 4. 记录与类

数据形状用 `record`，深克隆是显式操作（[12-data-and-processing.henosis](../examples/basic/12-data-and-processing.henosis)）：

```henosis
record Order {
    id:    String
    items: List<OrderItem>
    total: Decimal
}
```

开放集合用 `interface` + `class`，主构造参数内联在类名后（[10-inheritance.henosis](../examples/basic/10-inheritance.henosis)）：

```henosis
class Circle(let radius: Number) implements Shape {
    fn name() -> String => "circle"
    fn area() -> Number => 3.14159 * radius * radius
}
```

封闭集合反过来用 union + 穷尽 `switch`：`type Shape2D = Circle | Square`。新增一种形状时，匹配它的 `switch` 立刻变成非穷尽，这是继承给不了的保障。

## 5. 链式、管道与声明式 view

> 2026-12-20：`|>` 管道已按 [0041](decisions/0041-pipeline.md) 实现（`x |> f`、`x |> f(a)`、`x |> List.distinct`，空括号可省略）；下面涉及 `view` 的片段仍是设计示意，`view` 依然报 `E-RESERVED`（issue #9）。

定长空列表用 `...` 声明长度，运行期求值，元素初始化为零值（[0004](decisions/0004-syntax-baseline.md)）：

```henosis
var n = 5
let xs = [ ... n ]        // 相当于 C++ 的 int xs[n] = {}

for i in 0..n {
    xs[i] = i * i         // 索引赋值只改元素，不动绑定
}
print(xs)                 // [0, 1, 4, 9, 16]
```

后置 `when` 是单语句 `if` 的糖：`stmt when cond` 在条件成立时执行一次。

赋值**是表达式**，值是写进去的那个值（[0022](decisions/0022-assignment-value.md)）：

```henosis
var a = 0
print(a = 5)          // 5
print(a += 1)         // 6

let xs = [0, 0]
print(xs[1] = 9)      // 9
```

所以路径压缩能写成一行——`else` 分支的赋值表达式就是函数的返回值：

```henosis
fn find(x: int) -> int {
    if parent[x] == x then x else parent[x] = find(parent[x])
}
```

`let` 约束的是**绑定与引用**，不是内容：`let xs = [...]` 之后 `xs[i] = v` 可以，`xs = [...]` 报错。

列表是**共享引用**——赋值不复制，要独立副本必须显式 `clone()`（[0022](decisions/0022-assignment-value.md)）：

```henosis
let r = [1, 2]
let alias = r
alias[0] = 9
print(r)              // [9, 2] —— 别名共享

let copy = r.clone()
copy[1] = 7
print(r)              // [9, 2] —— 不受影响
```



链式调用是标准库的主入口，`|>` 把链的结果送进类型命名空间下的函数（[08-chain-and-pipeline.henosis](../examples/basic/08-chain-and-pipeline.henosis)）：

```henosis
let adultNames: List<String> = users
                                   .filter(u => u.age >= 18)
                                   .map(u => u.name)
                                   .sorted()
                                   |> List.distinct       // 实例成员走接收者：等价于 .distinct()
```

集合操作统一收尾为 `.to(.list)`，不提供 `.toList()`（[05-collections.henosis](../examples/basic/05-collections.henosis)）。当目标是“描述界面”时，改用 `record` + `view`；体内是“关键字 + 参数”的嵌套行式声明，构建器链仍合法但只算命令式构造：

```henosis
view ReportPage(report: Report) {
    heading report.title
    table(report.items) {
        column "name" -> item.name
        column "total" -> item.total.format("0.00")
    }
}
```

## 6. 错误与可空值

错误模型是 `Result` 值 + `?` 短路；取出值只能靠穷尽 `switch`，没有 `unwrap`（[09-error-handling.henosis](../examples/basic/09-error-handling.henosis)）：

```henosis
fn loadConfig(path: string) -> ConfigResult {
    let text   = read(path)?                // Result<String, IoError> → 向上转为 Error
    let parsed = parse(text)?
    parsed.validate()?
}
```

可空值有且只有三条路：`??` 兜底（`let actualPort     = port ?? 8080`）、`?.` 安全访问（`let host           = config.host?.to(.upper)`）、判空后的流敏感收敛（`if port is not null {` 之内自动视为非空）。`==` / `!=` 不能用于可空值。

## 7. 循环与分区

除了一般的 `for` / `while`，还有 `for … with N parts`：把一次遍历连续切成 N 段，`i` 是分区序号、`x` 仍是元素（[02-some-candies.henosis](../examples/demos/02-some-candies.henosis)）：

```henosis
let arr = [1, 2, 3, 4, 5, 6, 7, 8, 9]
let sum = [ , , ]

// i 是分区序号，x 是当前元素：三段分别是 (1,2,3) (4,5,6) (7,8,9)
for i, x in arr with 3 parts {
    sum[i] += x
}
```

## 8. 这个语言特有之处

**扁平的 for 与 `for(x)` 标记。** 嵌套循环不靠花括号分层，而靠 `for(i)` 标记划分首段 / 尾段。[01-prettier-loop.henosis](../examples/demos/01-prettier-loop.henosis) 的选择排序：

```henosis
    for i in 0..(arr.length - 1) for j in (i + 1)..arr.length {
        for(i) => var minIndex = i                              // 首段：声明属于 i 的体，内层可见
        minIndex = j when arr[j] < arr[minIndex]                // 内层体
        for(i) => swap(arr[i], arr[minIndex]) by ref            // 尾段：内层结束后执行
    }
```

- **`for … with N parts`**：见第 7 节；各分段的执行顺序不作保证（允许并行），循环体不应依赖跨段共享状态。
- **空槽列表**：`[ , , ]` 是 N 个零值槽（Integer→0、String→""、可空类型→null），上面 `sum` 的三个槽就是三个分区的累加起点。
- **修饰器 `with`**：由类型作者暴露，与泛型相互独立（[13-numerics-and-decorators.henosis](../examples/basic/13-numerics-and-decorators.henosis)），如 `with positive-only`、`with 32b, unsigned`。
- **前导点隐式成员**：参数为闭合选项集时写 `.to(.upper)` 或 `count(.inGrapheme)`，标准库禁止 `.toXxx()`（[04-strings.henosis](../examples/basic/04-strings.henosis)）。

## 9. 尚未实现的

[architecture.md 的“已知限制”](architecture.md#已知限制)列出前端目前缺的东西：

- 字符串插值 `{expr}` 仍是单个 `Str` token；语法树不含空白与注释（不是无损 CST），格式化因此按行而非按树。
- 类型注解与 `switch` 模式保留为原文区间；`x-1` 只在词法层按“名称”处理，尚未实现真正的两遍消歧。
- `->` 仅出现在类型位置与 `view` 的列声明里；没有名字解析、类型检查、错误恢复策略（只有跳过与诊断）。
## 元编程：`quote` 与 `comptime`（第一阶段）

`quote { ... }` 把一段语法变成值，`comptime` 在启动时求值一次：

```henosis
let snippet = quote { a + b }
print(snippet)               // a + b

let table = comptime { 3 * 4 }
print(table)                 // 12
```

`comptime` 块里**不能执行 IO**（`print` / `fs` / `net` / `process`），否则报错——
编译期跑 IO 会让构建结果依赖环境。

宏展开（`macro` 的调用点替换）**尚未实现**，见 [0026](decisions/0026-metaprogramming-stage-one.md)。