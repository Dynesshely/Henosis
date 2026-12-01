# 第 4 课：条件分支

> 代码：[04-branches.henosis](04-branches.henosis)

## if 是表达式

在 Henosis 里，`if` **产出一个值**。单行形式用 `then` / `else`：

```henosis
let n = 7
let size = if n > 5 then "big" else "small"
print(size)                     // big
```

这跟「先声明变量、再在 if 里赋值」相比少了一个可变量——**能算出来就别先占个位置**。

多路选择可以连写：

```henosis
let sign = if n < 0 then "负数" else if n == 0 then "零" else "正数"
print(sign)                     // 正数
```

## 块形态

要做多件事，用大括号。`else if` 直接连写，不必嵌套：

```henosis
if n < 0 {
    print("负数")
} else if n == 0 {
    print("零")
} else {
    print("正数")
}
```

**`else if` 会保持你写的样子。** 格式化不会把它改写成嵌套的 `else { if ... }`——那会让缩进越缩越深。

## switch：按值分派

```henosis
let cmd = "start"
switch cmd {
    "start" => print("启动")
    "stop" => print("停止")
    _ => print("未知命令")
}
```

每个分支是「模式 `=>` 结果」。`_` 是兜底（匹配任何值）。

**switch 也是表达式**，能直接产出值：

```henosis
let level = switch n {
    0 => "零"
    1 => "一"
    _ => "很多"
}
print(level)                    // 很多
```

这比一串 `if` 更好读——值的分派就写成值的样子。

## switch 与 if 怎么选

| 情况 | 用 |
|---|---|
| 两个分支、条件是个判断 | `if ... then ... else ...` |
| 按某个值分几种情况 | `switch` |
| 要执行多步、不关心返回值 | 块形态 `if` |

## 试一下

1. 把 `n` 改成 `-3`，看每个分支走哪条。
2. 在 `switch cmd` 里加一个 `"pause" => print("暂停")`。
3. 把 `_` 分支删掉，看会发生什么——**看报错**。

## 下一课

[第 5 课：循环](05-loops.md)
