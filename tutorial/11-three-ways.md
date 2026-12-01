# 第 11 课：同一段代码，三种执行

> 代码：[11-three-ways.henosis](11-three-ways.henosis)

Henosis 有三个执行体，**同一份源码，三种跑法**：

| 执行体 | 命令 | 特点 |
|---|---|---|
| **解释器** | `henosis run <文件>` | 立即可跑，是**语义基准** |
| **C 后端** | `henosis build <文件> --out a.exe` | 生成 C，编译成本地程序 |
| **LLVM 后端** | `henosis build <文件> --emit-llvm b.ll --out b.exe` | 生成 LLVM IR，编译成本地程序 |

```powershell
# 三路各跑一次
.\target\debug\henosis.exe run tutorial\11-three-ways.henosis

.\target\debug\henosis.exe build tutorial\11-three-ways.henosis --out target\demo-c.exe
.\target\debug\demo-c.exe

.\target\debug\henosis.exe build tutorial\11-three-ways.henosis --emit-llvm target\demo.ll --out target\demo-llvm.exe --opt=0
.\target\debug\demo-llvm.exe
```

## 三份输出逐字节相同

这不是巧合，是**设计约束**：

> 解释器是**语义基准**。两个原生后端必须与它完全一致——不一致就是缺陷，而不是「实现细节」。

为什么这件事重要？因为两个后端都编成机器码时，很容易出现「它们俩结果一样、但都跟解释器不一样」的情况——**两个错误互相印证**。所以基准必须是那个最容易验证、最容易读懂的实现：解释器。

## 为什么不只留一个后端

| 需要 | 只能靠 |
|---|---|
| 快速迭代、调试 | 解释器 |
| 部署到没有编译器的机器 | C 后端（到处都有 C 编译器） |
| 接进 LLVM 生态、做优化 | LLVM 后端 |

三个都要，那就必须三个都对。

## 一个真实的例子

某天发现 `switch` 匹配布尔值时，C 后端输出 `1`、LLVM 输出 `true`、解释器输出 `true`。

如果只有两个后端，你会看到「C 说 1、LLVM 说 true」，然后可能想「大概是打印格式的差异吧」——实际上 C 侧把布尔当整数打印了，是个真 bug。

**有解释器做基准，这件事立刻明确了：C 错了。**

## 这也是本教程的承诺

本目录下的**每一份 `.henosis`** 都在三路上逐字节一致。不是「大概能跑」，是**逐字节**。

所以你照着教程写的代码，换成任何一种执行方式，结果都一样。

## 试一下

1. 把三路都跑一遍，对比输出。
2. 在 `11-three-ways.henosis` 里加一行 `print(100 / 7)`，三路再跑——看是不是仍然一致。
3. 试试 `--opt=2` 而不是 `--opt=0`，输出变了吗？

## 下一课

[第 12 课：下一步](12-next-steps.md)
