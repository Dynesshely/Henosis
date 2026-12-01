# 第 12 课：下一步

走完前 11 课，你已经能用这门语言写实用程序了。下面是继续深入的方向。

## 先练手

**[examples/runnable/](../examples/runnable/)** —— 59 个按主题分的可运行程序，每个都三路一致。

建议的顺序：

| 想练什么 | 看哪几个 |
|---|---|
| 基本数据处理 | `06-collections` `09-lambdas` `14-maps` |
| 错误处理 | `11-result` `15-stdlib` |
| 文本处理 | `16-regex-json` `52-text-trim-replace` `53-escapes` |
| 类与接口 | `10-classes` `12-interfaces` |
| 元编程 | `27-metaprogramming` `28-macros` `39-comptime-statement` |

跑任意一个：

```powershell
.\target\debug\henosis.exe run examples\runnable\14-maps.henosis
```

## 学语言的完整定义

| 想知道 | 看 |
|---|---|
| 语法基线（哪个语法是权威的） | [docs/decisions/0004-syntax-baseline.md](../docs/decisions/0004-syntax-baseline.md) |
| 为什么语法是这样 | [docs/decisions/](../docs/decisions/) —— 每条决策一篇，带理由与反例 |
| 标准库有什么 | [docs/stdlib/](../docs/stdlib/) |
| 架构、管线、命令 | [docs/architecture.md](../docs/architecture.md) |
| 还没定的事 | [docs/open-questions.md](../docs/open-questions.md) |

**读 `docs/decisions/` 是理解这个语言最快的方式** —— 它不只说「是什么」，还说「为什么不是另一种写法」。

## 编辑器里写

语言自带 LSP、补全、Linter、Formatter，全部内建在 `henosis` 可执行文件里：

```powershell
henosis lsp        # 语言服务器（编辑器会自己起）
henosis format --write <文件>    # 格式化
henosis lint <路径>              # 静态检查
```

## 几个值得早点养成的习惯

1. **默认用 `let`，确实要改才用 `var`。**
2. **列表赋值是共享引用** —— 要副本就显式 `clone()`。
3. **能用链式就别写循环。** `xs.filter(f).sum()` 比手写累加短且难错。
4. **处理 Result 时不要「忽略错误」** —— 语言没有给你那条路，那是故意的。
5. **写完之后跑一遍 `format --write`** —— 风格统一了，diff 才看得清。

## 一个建议

**别只看，一定要改。** 每课的 `.henosis` 都在 `tutorial/` 下，直接改、直接跑。

改坏了也不要紧——这些文件都在版本控制里，`git checkout tutorial/` 就能还原。

---

回到 [教程目录](README.md)。
