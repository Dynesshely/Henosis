# 0021 — 模块系统

- 状态：第一版落地
- 日期：2026-11-23

## 综合两条路线

| 来源 | 取什么 | 不取什么 |
|---|---|---|
| **C# 命名空间** | 点分层的**逻辑名**（`app.models.user`），与物理路径解耦 | 显式的 `namespace { }` 块——多一层缩进，且允许一个文件塞多个命名空间 |
| **Dart 模块** | **一个文件就是一个模块**，顶层声明自动成为成员；`import ... as` 别名；`show` / `hide` 组合子 | `part` / `part of`——它把文件拆成碎片，与"文件即模块"冲突 |

结论：

> **命名空间由文件结构决定，模块边界就是文件边界。**

```henosis
namespace app.models.user

using app.core

import ./helper as helper show add
import @std/collections/list as list

record User {
    id: String
    name: String
}
```

## 三个概念的分工

| 概念 | 回答的问题 | 形态 |
|---|---|---|
| **命名空间** | 这个名字属于哪个逻辑家族？ | `namespace a.b.c`，一条语句，作用于整个文件 |
| **模块** | 代码从哪个文件来？ | 文件路径，由 `import` 指定 |
| **导入别名** | 在本文里我叫它什么？ | `import ./helper as helper` |

三者正交：一个命名空间可以横跨多个文件；一个文件只属于一个命名空间。

文件路径 `<root>/a/b/c.henosis` 的命名空间**就是** `a.b.c`。`namespace` 声明不是自由标签，而是**对路径的复述**——写错了会被拒绝：加载器校验，不符直接报错。

这条约束是刻意的：**命名空间一旦可以任意声明，它就和目录结构漂移**，最终变成一组靠人肉维护的标签。锁定到路径之后，"`app.models` 在哪" 永远有唯一答案。

好处同时体现在导入上——`import app.models.user` 不需要任何配置就能解析成 `<root>/app/models/user.henosis`。

## 三种 import 形态

| 形态 | 解析方式 | 用途 |
|---|---|---|
| `import ./helper` | 相对当前文件 | 同目录/相邻目录 |
| `import app.models.user` | 按命名空间解析到 `<root>/app/models/user.henosis` | **主要形式** |
| `import @std/io` | 标准库根 | 标准库 |

## 全名

每个顶层声明有**全名** = 命名空间 + 声明名：

```
namespace app.models.user
record User { }        →  app.models.user.User
```

没有 `namespace` 声明时，文件属于**全局命名空间**，全名就是声明名本身。这条保证了向后兼容：已有的 22 个示例不用改。

## `using` 与 `import` 的分工

| 语句 | 作用 | 引入的名字 |
|---|---|---|
| `using app.core` | 把某个命名空间下的**公开声明**加入当前文件的可见集合 | 全部（或 `show` / `hide` 筛选） |
| `import ./helper as h` | 把某个**模块**绑定成一个别名，用 `h.name` 访问 | 一个别名 |

`using` 是"我信任这个命名空间"；`import ... as` 是"我需要精确指明来源"。前者方便，后者无歧义——两者都要有。

## `show` / `hide`

```henosis
import ./helper as h show add, sub
import ./helper as h hide internal
```

两者不能同时出现。这是 Dart 的做法，好处是**导入的可见面写在 import 行上**，不用翻模块源码。

## 解析规则（与 0008 的关系）

`0008` 定义的是**模块路径**怎么找到文件；本文定义的是**名字**怎么找到声明。两层分开：

```
import ./helper    →  0008 解析成 examples/modules/helper.henosis
                          ↓
                     读取该文件的 namespace：app.helpers
                          ↓
                     h.add 的全名是 app.helpers.add
```

## 编译策略

沿用 `0020` 的"依赖图 + 拓扑序合并"。命名空间在**编译期**被抹掉（mangling 到唯一名字），运行时没有命名空间概念。

这意味着：

- 解释器与原生后端对命名空间的处理**完全一致**（都只是名字前缀）；
- 不需要运行时查表；
- 代价是没有"运行时反射命名空间"的能力，将来若需要再单独设计。

## 未做（本版）

- **私有性**：`prv_` 前缀目前只是命名约定，`using` 不会真的隐藏它们。
- **嵌套命名空间**：`namespace a.b.c` 是扁平字符串，没有父子继承语义。
- **源码根的确定**：目前以入口文件所在目录为根；多根工作区尚未设计。
- **别名冲突检测**：两个 `using` 引入同名声明时的消歧规则未定。

## 包管理（远期，本版不实现）

设计意图已定，记录在此以免将来走偏：

| 项 | 决定 |
|---|---|
| 包标识 | `<user>/<package>`，`<user>` 可以是个人或组织 |
| 为什么不是单键 | 单键命名空间会被抢占，`<user>/<package>` 天然分域 |
| 托管 | **不建自有平台**，直接用 GitHub 仓库作为包存储 |
| 索引 | 单独一个仓库放索引（届时再设计） |
| 引入形态 | 预计为 `import @<user>/<package>` 或 `import gh:<user>/<package>@<tag>` |

现在只保留 `@std/...` 与相对路径两种导入（见 `0008`），因为包系统在命名空间稳定之前不该动工。
