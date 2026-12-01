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
