# 0023 — 原生后端的值模型：lambda 与字符串列表

- 状态：lambda 与字符串列表均已落地（2026-11-23）
- 日期：2026-11-23

## 问题

两个原生后端当前能表达的类型只有：`hi_int` / `hi_float` / `const char*` / `hi_list`（**元素只能是整数**）/ `hi_result` / record / class。

这挡住了 4 个可运行用例：

| 用例 | 卡在哪 |
|---|---|
| 06-collections | `"a,b,c".split(",")` 返回**字符串列表** |
| 09-lambdas | lambda 作为一等值 + 高阶方法 |
| 14-maps | Map 的键是字符串 |
| 21-iter | lambda + 惰性迭代器 |

## lambda：函数指针 + 明确的捕获限制

### 表示

**非捕获 lambda 就是 C 函数指针。** 每个 lambda 字面量生成一个静态函数，求值结果是它的地址。

```c
static hi_int hi_lam_1(hi_int x) { return (x * 2); }
// 调用点直接传函数指针
hi_list_map_fields(xs.len, xs.items, hi_lam_1)
```

高阶方法在运行时实现（`hi_list_map_fields` 等），签名里带函数指针。

### 为什么不做捕获

捕获需要**环境结构**：`{ fn_ptr, env }` 二元组，而且每个 lambda 的 env 布局不同，要按 lambda 生成专属 struct 与包装函数。

那是“在 C 里实现闭包”的完整工程，代价远大于收益：

- 语料里所有 lambda 都是非捕获的（`x => x * 2`、`(acc, x) => acc + x`）；
- 真要做，正确做法是**先有类型系统**，再由它决定 env 结构，而不是在 codegen 里瞎猜。

### 现在明确拒绝的情况

lambda 体内引用了外部变量时，C 后端报错：

```
C 后端暂不支持捕获环境的 lambda（需要先有类型系统，见 0023）
```

**报错比默默生成错误的闭包好。** 这条与 0016 的“不支持的构造直接报错，绝不生成错误的 C”一致。

### 命名 lambda

`let add = (a, b) -> Integer { a + b }` 之后 `add(2, 3)` —— 绑定的名字当作函数别名，
直接生成静态函数并在调用点解析。**不支持把 `add` 当值传来传去**（那需要真正的函数值类型）。

## 字符串列表：独立类型（已定，走了方案 A）

### 决定

新增 `hi_slist { hi_int len; const char **items; }`，**与 `hi_ilist` 并列**，元素是 `const char*`，不做任何强转。

### 为什么没走标签化元素（方案 B）

`0023` 初稿倾向 B（`hi_value { tag, num, str }` 统一表示），理由是“一次到位、没有两套类型”。实际动工时判断反过来了：

| 对 B 的顾虑 | 实际影响 |
|---|---|
| 「所有列表代码都要改」 | 已有 17 个用例依赖 `hi_ilist` 装整数，改一处要重跑一遍 |
| 「要重跑全部用例验证」 | 是的，而且中间态必然长期红 |
| 「A 是两套类型，长期负担」 | 负担真实存在，但**是局部的**：字符串列表的方法只有 4 个 |

**可回退性比架构优雅更重要**：A 的每一步都能跑测试，B 的中间态有一段时间是红。
将来如果引入真正的类型系统，两套列表可以在那时统一——而那时会有语言级别的依据，不是现在的猜测。

### 落地形态

| 能力 | C | LLVM |
|---|---|---|
| 字面量 `["a", "b"]` | ✅ 静态 `hi_sarr_*` 数组 | ✅ `@.sarr.*` 全局 |
| `s.split(sep)` | ✅ `hi_str_split_fields` | ✅ `hi_str_split_ptr` |
| `sorted()` | ✅ `hi_slist_sorted_fields` | ✅ `hi_slist_sorted` |
| `join(sep)` | ✅ `hi_slist_join_fields` | ✅ `hi_slist_join` |
| `clone()` | ✅ `hi_slist_clone_fields` | ✅ `hi_slist_clone` |
| `.length` | ✅ | ✅ |
| `print` | ✅ `hi_print_slist` | ✅ `hi_print_slist_fields` |

字符串的 `to(.upper)` / `to(.lower)` 两个后端也补齐了。

## 落地情况## 落地情况

| 项 | C 后端 | LLVM 后端 |
|---|---|---|
| 非捕获 lambda | ✅ 静态函数 + 函数指针 | ✅ 全局函数 |
| `map` / `filter` / `fold` | ✅ `hi_list_*_fields` | ✅ `hi_list_map` / `filter` / `fold` |
| 命名 lambda 调用 | ✅ 绑定名作函数别名 | ✅ 同 |
| 捕获 lambda | ❌ 明确报错 | ❌ 明确报错 |
| 字符串列表 | ✅ `hi_slist` | ✅ `%hi_slist` |
| 字符串键映射 | ✅ `hi_map`（线性查找） | ✅ `%hi_map` |
| `??` 区分缺失与 0 | ✅ `hi_map_try_get` | ✅ `hi_map_try_get_ptr` |
| 迭代管道 `iter`/`take`/`drop`/`chunk` | ✅ 急切展开 | ✅ 急切展开 + 切片 |
| `Test` 块 | 跳过 | 跳过 |

两个后端现均为 **20 / 26**，覆盖率完全对齐。

## 迭代管道：急切展开，语义有偏差（已知限制）

解释器里的 `xs.iter().map(f).filter(g).take(n)` 是**惰性**的：`take(n)` 取够 n 个就停。

两个原生后端把它展开成**急切**求值：`map`/`filter` 立刻产出完整的新列表，`take`/`drop` 再切片。

| 场景 | 是否等价 |
|---|---|
| `f`/`g` 无副作用 | ✅ 结果相同 |
| `f`/`g` 有副作用（如 `print`） | ❌ 执行次数不同 |
| 无限源 + `take` | ✅ 只有 `Iter.repeat(v).take(n)` 这种写法，直接生成定长列表 |

**这是已知限制，不是等价实现。** 记录在此，而不是假装没有。

正确的做法是真正的惰性管道（每个算子一个状态机节点 + 拉取协议），
但那要先把闭包环境做出来——而 `SYN-27` 说了那要等类型系统。

`chunk` 的处理：每块是源列表的**连续切片**，C 侧复制一份，LLVM 侧直接取指针（不复制）。

## 验收

与 0016 / 0019 同一条真理标准：**编译产物输出与解释器逐字节一致**。

覆盖率基线只增不减（当前 C 12 / LLVM 12）。
