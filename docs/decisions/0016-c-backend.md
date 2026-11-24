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


## 补齐：标识符编码、入口签名、顶层变量（2026-11-24）

这一轮把 `examples/scenarios/algorithms/02-primes.henosis` 跑通，暴露了四个基础缺口，现已补上：

### 标识符编码（C / LLVM 共用）

Henosis 允许连字符标识符（`get-primes`、`is-composite`），而 C 与 LLVM IR 只接受
`[A-Za-z0-9_]`。编码规则集中在一个地方：[`crates/henosis/src/names.rs`](../../crates/henosis/src/names.rs)。

| 源字符 | 编码 |
|---|---|
| 字母 / 数字 | 原样 |
| `_` | `__` |
| `-` | `_` |

于是 `get-primes` → `get_primes`、`get_primes` → `get__primes`，两者不撞名；
LLVM 后端调用**同一个函数**，产物符号因此可以逐行对照。

编码在**解析之后、生成之前**对整棵树做一次（`names::encode_tree`），覆盖函数名、变量名、
形参名、记录字段名、成员名、类 / extend 方法名、类型名。生成器自己的临时符号（`hi_t3`）
不参与编码。

单射性只保证到「连字符与下划线不相邻」：`a-_b` / `a_-b` 与 `a_b` 会撞成同一个符号，
所以这两个后端直接报错（`标识符 a-_b 里连字符与下划线相邻……`），不静默生成撞名产物。

### 入口签名与 `main`

- 用户写 `main()`（没有 `->`）：产物里是 `int main(void)`，函数体**内联**进入口，
  末尾 `return 0;`；
- 用户写 `fn main() -> Integer`：函数体的值作**进程退出码**（`return (int)…`），
  与 LLVM 后端同一口径。解释器目前忽略这个返回值（`henosis run` 恒返回 0），
  这是三路里唯一的已知口径差；
- 省略 `fn` 关键字目前只对「无返回标注」的 main 生效（解析器既有规则），
  `main() -> Integer` 要写成 `fn main() -> Integer`。

### 顶层 `let` / `var` 提升为全局

解释器里顶层绑定在**全局作用域**，函数体能读能写。C 侧原来把它们生成成入口函数的局部
变量，于是 `fn get-primes` 里的 `primes[count]` 根本编译不过。

现在的口径：**被函数体（含类 / extend 方法）引用到的顶层变量**提升成文件作用域变量

```c
static hi_ilist primes;
```

初始化仍留在 `int main(void)` 里、按源序执行；没有被任何函数引用的顶层变量保持原来的
局部变量形态（产物不变，案例不受影响）。

### 其他两项

- `break` / `continue`：原来会被静默丢掉（生成空 `if` 体），现在按关键字生成
  `break;` / `continue;`，`break when cond` 由 `if` 包装；
- 表达式 `if`：`let v = if c then a else b` 用 GNU 语句表达式落地
  （`({ T t; if (c) { …; t = a; } else { …; t = b; } t; })`），分支里的临时语句不会
  被无条件执行；
- 方法调用的**接收者是调用表达式**时（`get-primes(n).take(count)`），先把接收者求值到
  临时变量再分派：内建方法会多次展开接收者（`take` 要 `.len` 与 `.items`），
  重复求值等于把副作用跑两遍；
- 列表下标**不做越界检查**（`xs.items[i]`），越界即未定义行为 —— LLVM 后端与此口径一致。

## 依赖

需要系统上有 C 编译器：`clang` 优先，其次 `gcc`，Windows 上 `cl`。用 `HENOSIS_CC` 环境变量可覆盖。找不到时报明确错误，不静默失败。

## 元编程的落地形状（2026-11-24 补齐）

`quote` 与 `comptime` 现在两个后端都支持（规则统一在 `meta.rs`）：

- `quote { ... }`：编译期直接落成 `const char*` 字符串常量，块内不编译、不参与名字解析；
- `comptime { ... }`：**函数内** `static int done; static T value;` 缓存，首次执行时求值（用函数内 static 而不是文件作用域，是为了缓存块能引用外层局部变量）；
- 块内 IO 在**生成期**静态拒绝。

`comptime` 刻意不做常量折叠：它保留副作用、只是「只算一次」，这样与解释器的 `comptime_cache` 口径一致。

## `return` 的落地形状（2026-11-24 补齐）

`return <expr>` 在解析器里是**一元形态**（`Unary("return")`，与 `assert` 同一分支），
作用对象是整个表达式。裸 `return`（后面直接换行 / `}`）解析成**没有操作数**的
`Unary("return")`，供 void 函数使用。

C 侧：

- 语句位置的 `return` 按**函数声明的返回类型**生成 `return <expr>;`：
  `Integer → hi_int`、`Number → hi_float`、`Text → const char*`、
  `record → 结构体值`（by value，与尾表达式的口径一致，不是指针）、
  `List<T> → hi_ilist / hi_slist / hi_rlist`、`Map → hi_map`；
- 裸 `return` → `return;`；非 void 函数里的裸 `return` 补该类型的零值，
  保持「所有控制路径都有返回值」；
- void 函数里带值的 `return <expr>`：只求值、丢弃值，生成 `(void)(expr); return;`；
- 出现在 `if` / `for` / `while` 体内时就是 C 的 `return`，天然跳出**整个函数**，
  不是只跳出循环；
- `return` 之后**同一层**的语句不可达，按普通语句生成，不再当作函数尾表达式
  （否则会生成「return 一个 void 表达式」这类非法 C）；
- 表达式位置的 `return`（`let x = return 1`）在解释器里是恒等，C 侧同样落成值；
- `comptime` 块内的 `return`：块值 = 该 `return` 的操作数（与解释器把
  `Flow::Return(v)` 当块值一致）。只有**块的最后一条语句**支持；块中间提前
  返回在原生后端明确报错，不静默生成错误语义。宏体的块值同口径（两者共用
  `emit_block_value`），报错只在宏体自己的 lambda / 函数里的 `return` 之外生效。

尾位置的一元运算判定顺带修正：C 后端原来把所有 `Unary` 都排除在尾表达式之外，
导致 `fn f() -> Integer { ... -1 }` 的 `-1` 被当成语句丢掉、函数落回零值。
现在只排除 `return`，`-x / not / ~x` 正常作为返回值。

已知缺口（都有明确报错或明确口径，不静默生成错误 C）：

- 函数外的**顶层 `return`**：C 报「return 出现在函数之外」（解释器把返回值当输出、
  LLVM 落成 `ret i32 0`，三路尚未对齐，见 roadmap 缺口表）；
- **非 void 函数的裸 `return`**：解释器返回 Unit（`print` 输出空），C 补该返回类型的
  零值。这是唯一有意保留的口径差，属于用户写法错误；
- `comptime` / 宏体块**中间**（非末位）的 `return`：解释器提前结束块并把值当块值，
  C 明确报错。

