# Henosis 新手教程

从零开始，12 课走完整门语言。每课一个可运行的 `.henosis` 文件，配一份说明。

## 怎么用

先确保能跑起来：

```powershell
# 构建编译器（第一次需要，之后不用）
pwsh -NoProfile -File .\scripts\cargo.ps1 build

# 跑任意一课
.\target\debug\henosis.exe run tutorial\01-hello.henosis
```

**边读边改。** 每份 `.henosis` 都能直接跑，改一个数字、加一行 `print`，看输出怎么变——这是学得最快的方式。

## 课程表

| 课 | 主题 | 代码 | 你会学到 |
|---|---|---|---|
| 1 | 第一个程序 | [01-hello.henosis](01-hello.henosis) | `print`、程序从哪开始 |
| 2 | 变量与类型 | [02-values.henosis](02-values.henosis) | `let` / `var`、整数与小数、算术 |
| 3 | 字符串与插值 | [03-text.henosis](03-text.henosis) | `"{表达式}"`、常用文本方法 |
| 4 | 条件分支 | [04-branches.henosis](04-branches.henosis) | `if` 是表达式、`switch` |
| 5 | 循环 | [05-loops.henosis](05-loops.henosis) | `for`、`while`、`break when` |
| 6 | 集合 | [06-collections.henosis](06-collections.henosis) | 列表、Map、引用与 `clone` |
| 7 | 函数与 lambda | [07-functions.henosis](07-functions.henosis) | `fn`、默认参数、`map`/`filter`/`fold` |
| 8 | 可空与错误 | [08-errors.henosis](08-errors.henosis) | `??`、`Result`、`?` 传播 |
| 9 | 记录与类 | [09-records-classes.henosis](09-records-classes.henosis) | `record`、`class`、`interface`、`extend` |
| 10 | 链式与声明式 | [10-chains.henosis](10-chains.henosis) | 链式调用、定长列表、段修饰符 |
| 11 | 三种执行方式 | [11-three-ways.henosis](11-three-ways.henosis) | 解释器 / C / LLVM 三路一致 |
| 12 | 下一步 | — | 去哪学更多 |

上课正文在 `NN-*.md`，代码在 `NN-*.henosis`。

## 一个承诺

**本目录下的每一份 `.henosis` 都在三个执行体上逐字节一致**：解释器、C 后端、LLVM 后端。

```powershell
# 三路各跑一次，输出应该完全相同
.\target\debug\henosis.exe run             tutorial\06-collections.henosis
.\target\debug\henosis.exe build           tutorial\06-collections.henosis --out target\a.exe
.\target\debug\henosis.exe build           tutorial\06-collections.henosis --emit-llvm target\b.ll --out target\b.exe --opt=0
```

这不是巧合。解释器是**语义基准**，两个原生后端必须与它完全一致——不一致就是缺陷，不是「实现细节」。

第 11 课专门演示这件事。

## 如果卡住了

| 现象 | 看 |
|---|---|
| `找不到 henosis.exe` | 先跑一次 `pwsh -NoProfile -File .\scripts\cargo.ps1 build` |
| 报错信息看不懂 | 先看报错里的**行号**，再对照那一课的源码 |
| 想知道某条语法完整定义 | [docs/decisions/0004-syntax-baseline.md](../docs/decisions/0004-syntax-baseline.md) |

更多示例见 [examples/runnable/](../examples/runnable/)——那里有 59 个按主题分的可运行程序。
