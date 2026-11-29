# 0038 — 定长列表的段修饰符：`started with` / `filled with` / `ended with`

> 2026-11-29。用户提出的语法扩展。本文定义语义与边界，实现见后续提交。

## 一、语法

```henosis
let a = [ ... 5 ]                              // 零值填充（已有）
let b = [ ... 5 ] filled with 0                // 全部填 0（已有）
let c = [ ... 5 ] started with [1, 2, 3]       // 新增
let d = [ ... 5 ] ended with [3, 4, 5]         // 新增
let e = [ ... 7 ] filled with 0 started with [1, 2, 3] ended with [5, 6, 7]
// e == [1, 2, 3, 0, 5, 6, 7]
```

三个修饰符可任意组合，顺序**不影响语义**（实现上解析时按任意顺序接受，内部归一化）。

## 二、语义

`[ ... N ]` 中的 `N` 是**最终长度**。三个修饰符描述「哪些位置放什么」：

```
┌─────────────────────────────────────────────┐
│ started  │      filled 区段      │  ended  │
└─────────────────────────────────────────────┘
  长度 s          N - s - e          长度 e
```

| 修饰符 | 作用 |
|---|---|
| `started with [list]` | 从**索引 0** 开始依次放入 |
| `ended with [list]` | 从**索引 N-1** 向前依次放入（保持列表顺序） |
| `filled with v` | 填充 `started` 与 `ended` 之间的区段 |

### 与既有行为的关系

| 形态 | 语义 |
|---|---|
| `[ ... N ]` | 全部零值（不变） |
| `[ ... N ] filled with v` | 全部 `v`（不变；等价于 `started` 与 `ended` 都为空） |
| `[ ... N ] started with xs` | 前面 `xs`，其余**零值** |
| `[ ... N ] ended with xs` | 后面 `xs`，其余**零值** |

**关键**：未写 `filled with` 时中间区段填**零值**——与 `[ ... N ]` 一致，不是「填 `started` 的最后一个元素」。

## 三、边界（全部明确报错，不静默）

| 情况 | 行为 |
|---|---|
| `started.len + ended.len > N` | **报错**：段总长超过容量（不截断、不扩容） |
| `started.len + ended.len == N` 且写了 `filled with` | **报错**：没有可填充的区段（写了却不起作用 = 用户误以为它会生效） |
| `N` 不是整数 / 为负 | 报错（沿用既有的 `[ ... n ]` 检查） |
| `started with` 后面不是列表字面量 | **报错**（第一期只接受列表字面量；变量/表达式留待后续） |
| `started with []`（空列表） | 合法，等价于不写 |
| 三个修饰符都不写 | 等价于 `[ ... N ]` |
| 修饰符重复（两个 `started with`） | **报错** |

### 为什么「超出容量」报错而不扩容

`[ ... N ]` 的 `N` 是**用户声明的容量**。如果段超出就自动扩容，那 `N` 就不再是「最终长度」，
而是「下限」——这与 `[ ... N ]` 的既有语义（精确 N 个槽）冲突。

要更长就写更大的 `N`。**明确报错比静默扩容安全**——后者会让 `arr.length` 与源码里写的数字不一致。

## 四、类型

元素类型由**所有来源**统一确定：`started` 的元素、`ended` 的元素、`filled with` 的值、以及声明注解（若有）。

| 情况 | 结果 |
|---|---|
| 全部一致 | 该类型 |
| 不一致（`started` 是 Text、`filled` 是 Integer） | **报错** |
| 只有零值填充（无 `filled`） | 零值的类型（Integer） |
| 声明注解指定了类型 | 以注解为准，各来源必须匹配它 |

## 五、为什么不做成 LINQ

表面像 C# LINQ 的类 SQL，但**语义完全不同**：

| | LINQ | 本语法 |
|---|---|---|
| 结果 | 惰性查询，`ToList()` 才求值 | **立即构造定长列表** |
| 顺序 | `orderby` / `group` 等子句 | **只描述位置**，不排序不分组 |
| 容量 | 由数据决定 | **源码里写死的 `N`** |

**`[ ... N ]` 是「定长数组构造」**，不是查询。所以没有 `where` / `select` / `orderby`——
那些是 `List.filter` / `List.map` / `List.sorted` 的职责，不该进字面量。

## 六、工具链同步（AGENTS.md 硬性要求）

语法变更必须同步：

| 组件 | 同步什么 |
|---|---|
| 解析器 | `started` / `ended` 两个修饰符 |
| 解释器 | `eval.rs` 的 `ListFill` 分支 |
| 两个后端 | `ir_to_c` / `ir_to_llvm` 的 `ListInit` |
| LSP 语义高亮 | `started` / `ended` 与 `filled` 同色（关键字） |
| 补全 | 在 `[ ... N ]` 之后提示三个修饰符 |
| Linter | 重复修饰符、段超容量 |
| Formatter | 修饰符之间的空格规则（与 `filled with` 一致） |

## 七、实现形态（给实现者的建议）

**不要**为每个组合新增 `ListInit` 变体（会有 8 种）。

建议：

```rust
pub enum ListInit {
    Items(Vec<Value>),
    Sized(Box<Value>),
    Filled { len: Box<Value>, value: Box<Value> },
    // 新增：段修饰符，未写的段是 None
    Composed {
        len: Box<Value>,
        started: Option<Vec<Value>>,
        fill: Option<Box<Value>>,        // 复用 Filled 的语义
        ended: Option<Vec<Value>>,
    },
}
```

**但这是改 `ir.rs`**——按 `jsonpat` 建立的模式，**用两个提交**：
先加变体 + 全处占位分支（能编译），再接解释器与两个后端。

或者更省的形态：

**在 `lower` 阶段就把 `Composed` 展开成 `Items`**——如果 `N`、`started`、`ended`、`filled` 全是**编译期常量**。

| 情况 | 做法 |
|---|---|
| 全是常量 | `lower` 直接算出 `Items(vec![...])`，两个后端零改动 |
| 含运行时表达式（`[ ... n ]` 的 `n` 是变量） | 需要新变体，因为长度运行期才知道 |

**实测结论：`[ ... n ]` 的 `n` 允许运行时值。**

```henosis
let n = 4
let arr = [ ... n ] filled with 0    // 三路都 [0, 0, 0, 0]
```

**所以不能靠 lower 展开成 `Items`**——长度运行期才知道。必须新增变体。

### 由此带来的一个关键推论：边界检查是**运行期**的

「`started.len + ended.len > N`」里的 `N` 是运行期值，所以：

| 检查 | 时机 | 做法 |
|---|---|---|
| `started.len + ended.len > N` | **运行期** | 生成检查代码，超了走运行时报错（`hi_runtime_error` 一类，带行号） |
| `started.len + ended.len == N` 且有 `filled` | **编译期**（`started`/`ended` 的元素个数编译期已知） | 明确报错 |
| 修饰符重复 | **编译期** | 解析期报错 |
| `started` 不是列表字面量 | **编译期** | 解析期报错（第一期） |

**运行期报错必须带行号**——与 `clamp` 那次的教训一致（传 0 的话错误行号是错的）。

## 八、验收

| 项 | 要求 |
|---|---|
| 五种形态 | 三路一致 |
| 边界六种 | 全部明确报错（不是静默） |
| 工具链 | LSP / 补全 / Linter / Formatter 都同步 |
| `examples/runnable` | 新增用例 |
| 全量 test / three-way / format / lint | 全绿 |