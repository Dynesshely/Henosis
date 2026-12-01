# 第 6 课：集合

> 代码：[06-collections.henosis](06-collections.henosis)

## 列表

```henosis
let xs = [3, 1, 2]
print(xs)                       // [3, 1, 2]
print(xs.length)                // 3
print(xs[0])                    // 3
```

下标从 **0** 开始。

## 常用方法

```henosis
print(xs.sorted())              // [1, 2, 3]
print(xs.sum())                 // 6
print(xs.join(", "))            // 3, 1, 2
```

这些都能链起来：`xs.sorted().join(" | ")`。

## 一个必须知道的坑：列表是共享引用

```henosis
let xs = [3, 1, 2]
let alias = xs                  // 不是拷贝，是同一份数据
alias[0] = 9
print(xs)                       // [9, 1, 2]   ← 原列表也变了
```

**`let` 只保证「名字不被重新绑定」，不保证「它指向的数据不变」。**

要独立副本，必须显式克隆：

```henosis
let copy = xs.clone()           // 深拷贝
copy[1] = 7
print(xs)                       // [9, 1, 2]   原列表没变
print(copy)                     // [9, 7, 2]
```

`clone` 是**深度克隆**——嵌套的列表、Map、记录都会复制。这是语言给的保证。

## Map：键值对

```henosis
let ages = {
    "ada": 36
    "alan": 41
}

print(ages.length)              // 2
print(ages.get("ada"))          // 36
print(ages.get("nobody"))       // null
print(ages.get("nobody") ?? 0)  // 0      ?? 提供兜底
print(ages.keys().sorted())     // [ada, alan]
```

**`get` 返回的是可空值**——键可能不存在，语言不让你假装它一定在。要么用 `??` 给兜底，要么用 `switch` 分开处理（见第 8 课）。

注意 Map 字面量里**没有逗号**，一行一个 `"键": 值`。

## 文本列表

```henosis
let names = ["ada", "alan"]
print(names.join(" & "))        // ada & alan
```

文本列表能 `join` / `sorted` / `length` / 下标 / `clone`，也能 `for` 遍历：

```henosis
let parts = "delta,alpha".split(",")
for p in parts {
    print(p)
}
```

> **但 `map` / `filter` / `fold` 目前只支持整数列表。** 对文本列表用它们会得到一句明确的
> 「尚未支持 `hi_slist` 上的方法 `map`」——不是算错，是明确拒绝。
> 需要变换文本列表时，用 `for` 自己收集，或者先转成别的表示。

## 试一下

1. 给 `ages` 加一个键，看 `length` 和 `keys()` 怎么变。
2. 把 `alias[0] = 9` 那段的 `let alias = xs` 改成 `let alias = xs.clone()`，对比 `print(xs)`。
3. 试着读 `xs[100]`，**看报错**。

## 下一课

[第 7 课：函数与 lambda](07-functions.md)
