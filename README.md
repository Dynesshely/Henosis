# Henosis

> 一门把「标准库」当作语言本体来设计的编程语言。

**Henosis**（希腊语 *ἕνωσις*，"合一"）是一个处于**前端原型阶段**的编程语言项目。它的取舍不在语法糖，而在于一个刻意的选择：

> 传统语言把"标准库"当作语言附带的一小堆基础设施，其余交给第三方生态；
> Henosis 把"标准库"当作语言的一部分来设计——凡是通用领域的能力，都应当开箱即得、口径一致、随语言版本一同演进。

## 现状

| 层 | 状态 |
|---|---|
| 语法设计 | 基线已定（[0004](docs/decisions/0004-syntax-baseline.md)） |
| 示例 corpus | 21 个 `.henosis`（17 基础 / 3 场景 / 1 专题） |
| 词法器 | ✅ 无损词法 |
| 解析器 | ✅ 语句 + 表达式（Pratt） |
| 格式化器 | ✅ 幂等、内容保持 |
| 解释器 | ✅ 子集可运行（`henosis run`） |
| 语义层 | 部分：符号 / 名字解析 / 基础检查 |

**32 个测试全绿**（22 单元 + 10 corpus）。

## 快速开始

```powershell
pwsh -NoProfile -File .\scripts\cargo.ps1 test
pwsh -NoProfile -File .\scripts\cargo.ps1 run -- format --check examples
pwsh -NoProfile -File .\scripts\cargo.ps1 run -- parse examples\demos\01-prettier-loop.henosis
pwsh -NoProfile -File .\scripts\cargo.ps1 run -- stats examples
pwsh -NoProfile -File .\scripts\cargo.ps1 run -- run examples\runnable\02-fib.henosis
```

> 为什么要用封装脚本：本机 VS 的某个 MSVC 工具集缺少 `msvcrt.lib`，脚本会挑一个完整的。详见 [dev-environment.md](docs/dev-environment.md)。

## 看几个例子

| 文件 | 展示什么 |
|---|---|
| [01-hello-world](examples/basic/01-hello-world.henosis) | 入口约定 |
| [08-chain-and-pipeline](examples/basic/08-chain-and-pipeline.henosis) | 链式 / 管道 / `record` / `view` |
| [09-error-handling](examples/basic/09-error-handling.henosis) | `Result` + `?` + 可空值，没有 `unwrap` |
| [13-numerics-and-decorators](examples/basic/13-numerics-and-decorators.henosis) | 数值双模式与修饰器 |
| [demos/01-prettier-loop](examples/demos/01-prettier-loop.henosis) | 扁平化嵌套循环与 `for(x)` 标记 |
| [scenarios/01-web-api](examples/scenarios/01-web-api.henosis) | 真实场景：路由、校验、持久化、测试 |

## 目录

| 路径 | 内容 |
|---|---|
| `docs/` | [语言导览](docs/tour.md)、[架构总览](docs/architecture.md)、[工程笔记](docs/engineering-notes.md)、[决策记录](docs/decisions/) |
| `crates/henosis` | 前端原型：词法、解析、格式化、CLI |
| `examples/` | 语法样本（**示例即规范**） |
| `scripts/cargo.ps1` | 构建封装 |

## 设计原则

1. **标准库即语言本体**——三层：`core` / `std` / `extra`，随 SDK 预编译分发。
2. **链式 + 声明式为主**——`a.b().c()`、`|>`、`record`、`view`。
3. **数据与处理分离**——复制/移动只属于数据；函数是不可变代码对象。
4. **可机器验证**——强制格式化、结构化诊断、示例即测试。

## 命名

`Henosis` 取自希腊语"合一"。选它是因为这个项目的核心主张是"收束为一"，而不是"自给自足"或"拒绝外部"——后者会把语言做成一种防御姿态。

---

English: **Henosis** is a programming language in which the standard library is designed as part of the language itself, not as an optional attached ecosystem. Currently in front-end prototype stage: lexer, parser and formatter are implemented and covered by a corpus of 21 example programs.
