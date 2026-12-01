# 第 2 课：变量与类型

> 代码：[02-values.henosis](02-values.henosis)

## 两种绑定

```henosis
let name = "ada"            // 不可变
var count: Integer = 0      // 可变
```

- `let` 绑定的名字**不能再赋值**。想改就新建一个。
- `var` 绑定的可以改。

**默认用 `let`。** 只有确实要改的时候才用 `var`——不可变的东西读起来永远不用追「谁改过它」。

## 类型写不写都行

```henosis
let a = 42                  // 推断成 Integer
let b: Integer = 42         // 显式标注
```

两种写法等价。**函数形参必须写类型**（那是契约），变量可以省。

## 常用类型

| 类型 | 例子 | 说明 |
|---|---|---|
| `Integer` | `42` | 整数 |
| `Number` | `3.14` | 数字：整数或小数都算 |
| `Boolean` | `true` / `false` | 布尔 |
| `String` | `"hi"` | 文本。`Text` 是同一个类型的另一个名字 |

`Integer` 与 `Number` 的关系：**整数能用在要 Number 的地方**，反过来不行。

## 算术

```henosis
print(1 + 2)        // 3
print(10 - 4)       // 6
print(3 * 4)        // 12
print(7 / 2)        // 3     整数除法向下取整
print(7 mod 2)      // 1     取余
```

**取余是 `mod`，不是 `%`。** `%` 在这个语言里不是运算符。

小数除法保留小数：

```henosis
print(7.0 / 2.0)    // 3.5
```

优先级与数学一样（`*` / `/` 先于 `+` / `-`），括号可以改变它：

```henosis
print(2 + 3 * 4)    // 14
print((2 + 3) * 4)  // 20
```

## 比较与逻辑

```henosis
print(3 < 5)        // true
print(3 == 3)       // true
print(3 != 4)       // true
print(not true)     // false
```

**逻辑取反是 `not`，不是 `!`。**

## 一个坑：整数除法

```henosis
print(7 / 2)        // 3     不是 3.5
```

想要小数结果，至少一边要写成小数：`7.0 / 2`。

## 试一下

1. 把 `print(7 / 2)` 改成 `print(7.0 / 2)`，看输出变了没有。
2. 试着给 `let` 绑定的名字再赋值（`name = "bob"`），**看报错**。
3. 写 `print(10 / 0)`，看运行时报什么。

## 下一课

[第 3 课：字符串与插值](03-text.md)
