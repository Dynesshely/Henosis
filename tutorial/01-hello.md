# 第 1 课：第一个程序

> 代码：[01-hello.henosis](01-hello.henosis)

## 跑起来

```powershell
.\target\debug\henosis.exe run tutorial\01-hello.henosis
```

```henosis
print("hello, world")
```

```
hello, world
```

就这一行。没有 `package`、没有 `import`、没有 `main` 包装——顶层语句就是程序入口。

## print 什么都能收

```henosis
print(42)          // 42
print(3.14)        // 3.14
print(true)        // true
```

它把值转成文本输出，末尾自动换行。**不需要先转成字符串。**

## 多行文本

三个双引号包起来的字符串可以跨行：

```henosis
print("""第一行
第二行""")
```

## 注释

`//` 之后到行尾是注释：

```henosis
// 这行不会执行
print("still here")   // 行尾注释也行
```

## 试一下

1. 把 `hello, world` 改成你自己的话，重跑。
2. 加一行 `print(1 + 1)`，看输出。
3. 故意把最后的 `)` 删掉——**看报错长什么样**。报错会告诉你行号和位置，那是它最有用的部分。

## 下一课

[第 2 课：变量与类型](02-values.md)
