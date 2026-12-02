# 第 10 课：链式与声明式

> 代码：[10-chains.henosis](10-chains.henosis)

这一课讲这个语言的**风格**：描述你要什么，而不是写怎么一步步做。

## 链式调用

```henosis
let nums = [5, 3, 8, 1, 9, 2]

print(nums.sorted())                    // [1, 2, 3, 5, 8, 9]
print(nums.sorted().take(3))            // [1, 2, 3]
print(nums.filter(n => n > 3))          // [5, 8, 9]
print(nums.filter(n => n > 3).sum())    // 22
print(nums.map(n => n * n))             // [25, 9, 64, 1, 81, 4]
```

每一步的结果直接接下一步，中间不落临时变量。

对比一下「命令式」写法：

```henosis
// 命令式：怎么说
var total = 0
for n in nums {
    if n > 3 {
        total += n
    }
}
print(total)

// 声明式：要什么
print(nums.filter(n => n > 3).sum())
```

两段结果一样。**后者更短、更难写错、也更容易看出意图。** 能用链式的地方就用链式。

## `iter()`：把管道写得更明确

```henosis
print(nums.iter().take(2).to(.list))              // [5, 3]
print(nums.iter().takeWhile(n => n > 3).to(.list))
print(nums.iter().chunk(2).to(.list))             // [[5, 3], [8, 1], [9, 2]]
```

`iter()` 在语义上声明「接下来是一条管道」，`.to(.list)` 是终点（把结果物化回列表）。
`takeWhile` 是「一直取到第一个不满足为止」，`chunk(2)` 是「每 2 个切一块」。

> **一个当前的实现细节**：两个原生后端把 `iter()` 处理成**恒等**，
> 所以整条管道是**急切求值**的——结果与惰性版本相同，
> 但 `map(f).take(1)` 仍然会把整个列表的 `f` 都算完。
> 这条限制记录在 `docs/decisions/0023`。

## 文本处理

```henosis
let words = "delta,alpha,charlie".split(",")
print(words.sorted().join(" | "))       // alpha | charlie | delta
```

拆分 → 排序 → 拼回，一行。

## 定长列表

`[ ... n ]` 声明长度 `n` 的列表，元素初始化为零值：

```henosis
var slots = [ ... 3 ]
print(slots)                            // [0, 0, 0]
```

`n` 可以是运行期求出的值。

## 段修饰符

定长列表后面可以跟修饰符，按书写顺序依次执行：

```henosis
// filled with：整个填成同一个值
let filled = [ ... 4 ] filled with 9
print(filled)                           // [9, 9, 9, 9]

// started with / ended with：首尾覆盖
let mixed = [ ... 5 ] filled with 0 started with [ 1, 2 ]
print(mixed)                            // [1, 2, 0, 0, 0]

let tail = [ ... 5 ] filled with 0 ended with [ 8, 9 ]
print(tail)                             // [0, 0, 0, 8, 9]
```

**关键规则：按书写顺序执行，后面的覆盖前面的。** 所以

```henosis
[ ... 5 ] started with [ 1, 2 ] filled with 0    // 全 0（filled 在后，覆盖了前面）
[ ... 5 ] filled with 0 started with [ 1, 2 ]    // [1, 2, 0, 0, 0]
```

这跟「一连串赋值」的直觉一致——不用记特殊优先级。

## 试一下

1. 把 `nums.filter(n => n > 3).sum()` 换成 `for` 循环写一遍，对比长度。
2. 写 `[ ... 6 ] filled with 1 ended with [ 7, 8 ]`，猜结果再看输出。
3. 把两个修饰符顺序对调，看输出怎么变。

## 下一课

[第 11 课：三种执行方式](11-three-ways.md)
