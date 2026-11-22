# 0016 — C 后端

- 状态：第一版已落地
- 日期：2026-11-23

## 目标

`henosis build <文件>` 产出**原生可执行文件**，且**运行输出与解释器逐字节一致**。

这是一条硬约束：两条执行路径必须给出相同结果，否则后端只是在制造第二套语义。

## 路线：先 C，后 LLVM

| 阶段 | 做法 | 收益 |
|---|---|---|
| 现在 | 生成 C 源码 → 调用系统 clang/gcc/cl | 最快拿到真原生产物；C 编译器负责寄存器分配与优化 |
| 之后 | 生成 LLVM IR | 更好的优化、更可控的 ABI、可做 JIT |

选 C 而不是直接 LLVM 的理由：**C 后端能在一周内跑通全部 20 个用例，LLVM 后端要先写一套 IR 构造与类型映射。**先用 C 验证"语义可移植"，再谈优化。

## 运行时

生成的 C 需要一点运行时支持（字符串、列表、映射、打印）。策略：

- **只生成自包含的 C 文件**，运行时也以 C 源码形式内联进去。
- 不链接外部库，不使用 `malloc` 之外的系统分配。
- 数值用 `long long`（对应当前解释器的 `i128` 近似），浮点用 `double`。

## 覆盖范围（第一版）

| 能力 | 状态 |
|---|---|
| 字面量 / 变量 / 赋值 | 做 |
| 算术 / 比较 / 逻辑 / `??` | 做 |
| `if` / `while` / `for`（区间与列表） | 做 |
| 函数 / 递归 / `return` | 做 |
| `print` / `write` | 做 |
| 字符串插值 | 做（转成多次输出） |
| `switch` + union 变体 | 做（变体编译为整数枚举） |
| `record` | 做（C struct + 专用打印函数） |
| `List`（整数元素）+ `for i, x in xs` | 做（静态数组 + 结构体） |
| 字符串插值 | 做（拆成字面段与表达式段逐段输出） |
| `Result<T, E>` + `?` 传播 + `Ok(v)`/`Err(e)` 模式 | 做（hi_result 结构体） |
| `class` / `interface` / `extend` | 做（静态分派：hi_cls_X_m / hi_ext_R_m） |
| `lambda`（非捕获） | 做：静态函数 + 函数指针，见 0023 |
| 字符串列表（`split` / `sorted` / `join` / `clone`） | 做：独立 `hi_slist`，见 0023 |
| `Map`（字符串键 → 整数） | 做：`hi_map` 线性查找，见 0023 |
| 迭代管道（`iter`/`take`/`drop`/`chunk`） | 做：急切展开，见 0023 |
| 标准库 | 不做（后端遇到直接报错） |

**遇到不支持的构造必须报错退出，不得生成错误的 C。**

## 验收

```
对 examples/runnable 下每个用例：
  henosis run <file>        → A
  henosis build <file> 并执行 → B
  断言 A == B
```

这条断言会进测试，成为 C 后端唯一的真理标准。

## 第一版结果

| 项 | 结果 |
|---|---|
| 可编译用例 | 20 / 26（hello、fib、sum、countdown、enumerate、collections、records、switch、**lambdas**、classes、result、interfaces、fill、alias、tests） |
| 输出一致性 | **20 / 20 逐字节一致** |
| 编译耗时 | 单文件 < 1s（clang -O2） |

两个测试守住这条线：`compiled_output_matches_interpreter`（一致性）与 `cbackend_coverage_baseline`（覆盖率不得下降）。

## 踩到的坑：Windows 换行

第一次对比全部“不一致”，差异只在行尾：解释器输出 `\n`，编译产物是 `\r\n`。

原因：Windows 上 C 的 stdout 默认文本模式，会把 `\n` 转成 `\r\n`。修法是在 `main` 里先调 `_setmode(_fileno(stdout), _O_BINARY)`。

**这条如果没有逐字节对比的断言，永远不会被发现**——肉眼看输出完全一样。

## 依赖

需要系统上有 C 编译器：`clang` 优先，其次 `gcc`，Windows 上 `cl`。用 `HENOSIS_CC` 环境变量可覆盖。找不到时报明确错误，不静默失败。
