# 第 7 课：函数与 lambda

> 代码：[07-functions.henosis](07-functions.henosis)

## 两种函数体

**表达式体**——`=>` 后面直接是结果：

```henosis
fn square(n: Integer) -> Integer => n * n
print(square(5))                // 25
```

**块体**——最后一条表达式的值就是返回值（不用写 `return`）：

```henosis
fn fib(n: Integer) -> Integer {
    if n < 2 {
        n
    } else {
        fib(n - 1) + fib(n - 2)
    }
}
print(fib(10))                  // 55
```

**形参必须写类型**，返回类型也必须写（除了不返回值的函数）。

## 默认参数

```henosis
fn greet(name: String, punct: String = "!") -> String => "hi {name}{punct}"

print(greet("ada"))             // hi ada!
print(greet("bob", "?"))        // hi bob?
```

## 命名实参

按**名字**传，顺序随意：

```henosis
print(greet(punct: "?", name: "bob"))   // hi bob?
```

参数一多，命名实参能省掉「第 3 个参数是什么来着」的查找。

## lambda：没有名字的小函数

```henosis
let xs = [1, 2, 3, 4]

print(xs.map(x => x * 2))               // [2, 4, 6, 8]
print(xs.filter(x => x % 2 == 0))       // [2, 4]
print(xs.fold(0, (acc, x) => acc + x))  // 10
```

- `map`：每个元素变一次
- `filter`：留下满足条件的
- `fold`：从一个初值开始逐步累计

这三个是处理列表的主力，值得先练熟。

带类型标注的 lambda：

```henosis
let add = (a: Integer, b: Integer) -> Integer { a + b }
print(add(2, 3))                // 5
```

## 把 lambda 绑到名字上

同一个映射用两次时，命名比重复写 lambda 清楚：

```henosis
let double = (x: Integer) => x * 2
print([1, 2, 3].map(double))    // [2, 4, 6]
```

`filter` / `fold` 同理。

## 一个当前的限制：`map` 的返回值必须是 Integer

```henosis
print(xs.map(x => x * 2))       // 可以
print(xs.map(x => x > 1))       // 报错：U 是 Boolean
```

**报错是一件好事**。在还没支持的时候，另一个选择是「悄悄把 `true` 当成 `1`」，
那会让你的程序算出看起来正常、实际错误的结果——比报错糟得多。

`filter` 不受影响（它的返回值固定是 `Boolean`，结果列表元素类型不变）。

## 函数是一等公民

函数能绑定到变量、按名调用：

```henosis
let op = square
print(op(6))                    // 36
```

## 试一下

1. 写一个 `fn isEven(n: Integer) -> Boolean => n mod 2 == 0`，然后用它 `filter` 一个列表。
2. 给 `greet` 加第三个默认参数，只传前两个，看输出。
3. 把 `fib(10)` 改成 `fib(20)`——注意它变慢了多少（递归没有记忆化）。

## 下一课

[第 8 课：可空与错误](08-errors.md)
