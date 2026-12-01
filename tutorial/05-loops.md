# 第 5 课：循环

> 代码：[05-loops.henosis](05-loops.henosis)

## for 遍历区间

```henosis
for i in 0..3 {
    print(i)                    // 0 1 2
}

for i in 0...3 {
    print(i)                    // 0 1 2 3
}
```

**两个点 vs 三个点**：

| 写法 | 范围 | 包含末尾 |
|---|---|---|
| `0..3` | 0, 1, 2 | **不含** 3 |
| `0...3` | 0, 1, 2, 3 | **含** 3 |

这个区分很容易记混。**记住两个点少一个数**就行。

## 累加

```henosis
var total = 0
for i in 1...10 {
    total += i
}
print(total)                    // 55
```

`+=` 是「加上并赋回」。`-=` / `*=` / `/=` 同理。

## while

```henosis
var n = 3
while n > 0 {
    print(n)                    // 3 2 1
    n -= 1
}
```

**别忘了改条件里的那个变量**，否则就是死循环。

## 提前跳过 / 提前退出

```henosis
for i in 0...6 {
    continue when i mod 2 == 0     // 偶数跳过
    print(i)                       // 1 3 5
}

for i in 0...10 {
    break when i == 3              // 到 3 就停
    print(i)                       // 0 1 2
}
```

`when` 跟在 `continue` / `break` 后面，比写 `if ... { continue }` 干净。

## 遍历集合

```henosis
let xs = [10, 20, 30]
for x in xs {
    print(x)
}
```

**需要下标时，按区间遍历再取元素**：

```henosis
let names = ["ada", "alan"]
for i in 0..names.length {
    print("{i}: {names[i]}")
}
```

## 试一下

1. 把 `1...10` 改成 `1..10`，看 `total` 变了多少（差 10）。
2. 用 `while` 写一个从 10 倒数到 1 的循环。
3. 把 `continue when` 改成 `break when`，看输出。

## 下一课

[第 6 课：集合](06-collections.md)
