# Henosis

> 一个把标准库当作语言本体来设计的编程语言。

**Henosis**（希腊语 *ἕνωσις*，"合一"）是一个尚在设计阶段的编程语言项目。它与其他语言的分野不在语法糖，而在于一个刻意的取舍：

> 传统语言把"标准库"当作语言附带的一小撮基础设施，其余交给第三方生态；
> Henosis 把"标准库"当作语言的一部分来设计——凡是通用领域的能力，都应当开箱即得、口径一致、随语言版本一同演进。

## 状态

设计阶段（design phase）。仓库当前只有定位与决策记录，尚未有可运行的实现。

## 目录

| 路径 | 内容 |
|---|---|
| `docs/decisions/` | 架构与设计决策记录（ADR），按序号累加，只追加不覆写 |
| `docs/` | 语言规范、标准库设计、路线图（逐步补齐） |
| `crates/henosis` | 前端原型：扫描器、格式化器、CLI（阶段 0） |
| `scripts/cargo.ps1` | 构建封装（按本机 MSVC 情况设置 `LIB`） |

## 决策记录

- [0001 — 项目代号：Henosis](docs/decisions/0001-codename-henosis.md)

## 命名

`Henosis` 取自希腊语"合一"。选它是因为这个项目的核心主张是"收束为一"，而不是"自给自足"或"拒绝外部"——后者会把语言做成一种防御姿态，前者才是设计目标。

---

English: **Henosis** is a programming language in which the standard library is designed as part of the language itself, not as an optional attached ecosystem.
