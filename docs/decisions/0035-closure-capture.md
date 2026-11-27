# 0035 — 闭包捕获：定义时的按值快照

> 状态：**提议**（2026-11-28）。这份记录不改任何已实现行为，它把「`Callee::Closure`
> 的捕获语义」先钉成可执行的裁决，再写清三个后端各自要落到什么形状。
>
> 触发原因：`docs/long-term-plan.md` §7 把 `Callee::Closure` 列为 L1 唯一的「高」成本项，
> 并指出难度不在 IR 生成而在捕获语义。本轮已修的三条缺陷（布尔打印、顶层变量提升、
> extend 丢弃）同属一个成因：**同一语义四份实现时，任何没写进文档的语义都会被实现成四种样子。**
>
> 语义基准：`crates/henosis/src/eval.rs`（解释器）。下面所有裁决都以它的实测输出为准，
> 不以 C / LLVM 的现有行为为准——它们现在**都还不支持捕获**，不存在「谁对」的问题。

## 0. 一句话结论

| 问题 | 裁决 |
|---|---|
| 捕获的是值还是引用 | **按值**：捕获的是 `Value` 的一次 `clone`（浅复制）。容器句柄（`List` / `Cell`）共享，值类型（`Map` / 元组 / 记录字段）复制 |
| 发生在定义时还是调用时 | **定义时**：`let f = () => x` 这条语句求值时冻结；此后改 `x` 对 `f` 无效 |
| 能否写回被捕获变量 | **不能重新绑定**（明确报错并指向 `Cell`）；**可以写它指向的容器**（`xs[0] = 5`） |
| 循环里创建多个闭包 | **每次构造各自一份快照**，各读当轮值；不是「都读最后一个」 |
| 嵌套闭包 | 内层捕获的是**外层快照里的值**（不会穿透到活的外层绑定） |
| 与 `comptime` | `comptime` 缓存的是**闭包值本身**，所以捕获环境在**首次求值**处冻结 |

后端的等价表述：**闭包环境在构造点按值复制，并且必须堆分配**（闭包可以逃逸出定义它的函数）。

## 1. 事实：实测证据

探针全部是 `.henosis` 程序，放在 `target/probe-closure/`，用
`henosis.exe run <file>` 跑解释器。下面每条给出程序与实测输出（`[exit=N]` 是退出码）。
**探针已在写完后删除**，程序文本以本文为准。

### 1.1 捕获发生在定义时（p1 / p8）

```henosis
// p1
var x = 1
let f = () => x
print(x)
x = 2
print(f())
print(x)
```

```text
1
1
2
[exit=0]
```

```henosis
// p8：两个闭包各冻结各的定义点
var v = 1
let a = () => v
v = 5
let b = () => v
print(a())
print(b())
```

```text
1
5
[exit=0]
```

**结论**：`f` 在 `x = 2` 之后仍读到 `1`——捕获在定义时，不在调用时。`a` / `b` 分别冻结
`1` / `5`，证明每个 lambda **字面量的求值**各自产生一份快照。

### 1.2 「按值」是 `Value::clone`：句柄共享、值复制（p2a / p2b）

```henosis
// p2a：捕获列表后改元素
var xs = [1, 2]
let g = () => xs
xs[0] = 99
print(g())
print(xs)
```

```text
[99, 2]
[99, 2]
[exit=0]
```

```henosis
// p2b：捕获列表后重绑定
var xs = [1, 2]
let g = () => xs
xs = xs.concat([3])
print(g())
print(xs)
```

```text
[1, 2]
[1, 2, 3]
[exit=0]
```

**结论**：快照复制的是 `Value::List(Rc<RefCell<Vec<_>>>)` 这个**句柄**（`eval.rs:24-28` 的
`env: self.scopes.clone()` 走 `Binding: Clone` → `Value: Clone`），因此元素写入对闭包可见，
重绑定不可见。这与 0031 D8.3 的「快照复制的是引用，不是副本」一致。
`Map` 是 `Value::Map(Vec<(Value, Value)>)`（`value.rs:19`），没有内部可变句柄，
快照就是结构复制；`Cell` 是 `Rc<RefCell<Value>>`（`value.rs:32`），与 `List` 同为共享句柄。
**记录字段没有可写通路**（实测 `p.x = 42` 直接报「赋值目标只能是变量或列表元素」），
所以字段写入不构成捕获可见性的一条路。

### 1.3 循环变量：每次构造独立快照（p3b / p3d）

```henosis
// p3b：两个闭包在不同迭代里被赋值，循环结束后调用
var f0 = () => -1
var f2 = () => -1
for i in 0..3 {
    if i == 0 {
        f0 = () => i
    }
    if i == 2 {
        f2 = () => i
    }
}
print(f0())
print(f2())
```

```text
0
2
[exit=0]
```

```henosis
// p3d：每轮就地构造 + 调用
for i in 0..3 {
    let f = () => i
    print(f())
}
```

```text
0
1
2
[exit=0]
```

**结论**：`for i in 0..n` 在解释器里只有**一个绑定点**，每轮被重新写入
（`eval.rs:1668-1681`：进入循环前 push 一次作用域，每轮 `scope.insert(i, 当轮值)`）。
但闭包在**构造点**把整个作用域栈 `clone` 一份，所以每个闭包拿的是当轮拷贝。
这正是「按值快照」与「按引用捕获」的分水岭：若按槽取地址，两个闭包都会读到 `2`。

### 1.4 不能写回绑定，但可以写容器（p4 / p17 / p6）

```henosis
// p4
var n = 0
let inc = () => {
    n = n + 1
}
inc()
print(n)
```

```text
4: 闭包不能修改外层绑定 n；要共享状态请用 Cell
[exit=1]
```

```henosis
// p17：写被捕获列表的元素——允许
var xs = [1, 2]
let f = () => {
    xs[0] = 5
}
f()
print(xs)
```

```text
[5, 2]
[exit=0]
```

```henosis
// p6：Cell 是唯一共享可变的通路
let c = Cell(0)
let adv = () => c.advance(.after)
print(adv())
print(adv())
print(c.value)
```

```text
0
1
2
[exit=0]
```

**结论**：被禁止的是**重新绑定**（写槽），不是**写容器内容**。规则只在
`assign`（`eval.rs:1126-1146`）里对槽生效；下标写走的是容器句柄，不经过这条检查。
错误文案固定为 `闭包不能修改外层绑定 <名>；要共享状态请用 Cell`。

### 1.5 嵌套与逃逸（p5 / p11 / p15 / p19）

```henosis
// p5：内层捕获「外层闭包快照里的」base
var base = 10
let make = (a: Integer) -> Integer {
    let inner = (b: Integer) -> Integer { base + a + b }
    inner(3)
}
base = 20
print(make(1))
```

```text
14
[exit=0]
```

```henosis
// p11：内层闭包作为返回值逃出外层
let make = (a: Integer) -> Integer {
    let inner = (b: Integer) -> Integer { a + b }
    inner
}
let f = make(1)
print(f(2))
```

```text
3
[exit=0]
```

```henosis
// p15：捕获函数形参
fn makeAdder(a: Integer) -> Integer {
    let g = (b: Integer) -> Integer { a + b }
    g
}
let add5 = makeAdder(5)
print(add5(1))
```

```text
6
[exit=0]
```

```henosis
// p19：捕获块作用域的绑定
var f = () => -1
if 1 < 2 {
    let inner = 9
    f = () => inner
}
print(f())
```

```text
9
[exit=0]
```

**结论**：`14` 只能由「`make` 在定义时捕获了 `base = 10`，`inner` 再捕获 `make` 快照里的
`base` 与形参 `a = 1`」解释——内层不会读活的 `base`（那时已是 `20`）。
逃逸闭包可用（`3` / `6`），因此环境必须比定义帧活得久：**堆分配，不能是栈帧指针**。
块作用域的绑定也能被捕获（`9`）。

### 1.6 只看定义点之前声明的名字；形参与遮蔽（p13 / p14 / p18）

```henosis
// p13：闭包看不见之后才声明的变量
let f = () => y
let y = 1
print(f())
```

```text
2: 未定义的变量 y
[exit=1]
```

```henosis
// p14：var a 重声明 = 同一个绑定改值；闭包读快照
var a = 1
let f = () => a
var a = 2
print(f())
print(a)
```

```text
1
2
[exit=0]
```

```henosis
// p18：形参遮蔽被捕获变量
var x = 1
let f = (x: Integer) -> Integer { x + 1 }
print(f(10))
print(x)
```

```text
11
1
[exit=0]
```

**结论**：闭包捕获的是**定义点可见的那一组绑定**（整个作用域栈的快照），之后新增的名字
不可见（`未定义的变量`）。同作用域的 `var a` 重声明在解释器里命中同一个条目
（`Scope::insert` 覆盖，`eval.rs:122-133`），所以 `f` 读到 `1` 而不是 `2`。
形参遮蔽捕获变量是正常的词法遮蔽（`11`，外层 `x` 不变）。

### 1.7 与 `comptime` 的交互（p7b / p22）

```henosis
// p7b：comptime 块里的闭包只构造一次
var x = 1
var f = () => 0
for i in 0..2 {
    f = comptime { () => x }
    x = x + 1
}
print(f())
print(x)
```

```text
1
3
[exit=0]
```

```henosis
// p22：comptime 里只创建闭包不调用，体内 IO 不触发；捕获在首次求值处冻结
var x = 1
let f = comptime { () => {
    print("from closure")
    x
} }
x = 2
print(f())
```

```text
from closure
1
[exit=0]
```

**结论**：`comptime` 的缓存键是节点起点（`eval.rs:1240-1261`），缓存的是**求值结果
`Value::Closure(index)`**。循环第二轮直接返回缓存值，不会重新构造闭包，所以环境仍是
首次构造时的 `x = 1`；`print(x) = 3` 说明外层照常推进。闭包体内的 `print` 在**调用**
时才执行——`comptime` 的「禁止 IO」只约束块内求值，不约束闭包体。

### 1.8 四个执行体今天怎么回答同一批程序

采集方式（探针目录已删，命令保留以备复现）：

```powershell
# 解释器
.\target\debug\henosis.exe run <探针>.henosis
# C 直译
.\target\debug\henosis.exe build <探针>.henosis --emit-c=<out>.c --out=<out>.exe
# LLVM 直译
.\target\debug\henosis.exe build <探针>.henosis --emit-llvm=<out>.ll --out=<out>.exe
# LLVM MIR 路径
$env:HENOSIS_LLVM_VIA_IR='1'; .\target\debug\henosis.exe build <探针>.henosis --emit-llvm=<out>.ll --out=<out>.exe
```

| 探针 | 解释器 | C 直译 | LLVM 直译 | `ir_to_llvm`（MIR 路径） |
|---|---|---|---|---|
| p1 捕获 `x` | `1 1 2` | `编译失败: C 后端暂不支持捕获环境的 lambda（引用了 x；需要先有类型系统，见 0023）` | `LLVM 代码生成失败: LLVM 后端暂不支持捕获环境的 lambda（引用了 x；见 0023）` | `ir_to_llvm 尚未支持的值：Closure { id: ClosureId(0), captured: [SymbolId(0)], … }` |
| p5 嵌套捕获 `base` | `14` | `编译失败: C 后端暂不支持捕获环境的 lambda（引用了 base；…）` | `LLVM 代码生成失败: LLVM 后端暂不支持捕获环境的 lambda（引用了 base；见 0023）` | `ir_to_llvm 尚未支持的值：Closure { id: ClosureId(1), captured: [], … }`——**外层闭包 `captured` 是空的**，见 D5 |
| p3b 循环 | `0 2` | `编译失败: C 后端暂不支持捕获环境的 lambda（引用了 i；…）` | `LLVM 代码生成失败: LLVM 后端未知变量 f0` | `ir_to_llvm` 未跑到闭包（同类错误） |
| p23 `let g = f` 别名 | `2` | `编译失败: C 后端未知函数 g` | `LLVM 代码生成失败: LLVM 后端未知变量 f` | 下降阶段会落成普通函数调用（据 `lower.rs:1683-1690`，未实测） |
| p24 lambda 体内的局部变量 `v` | `[4, 6]` | `…引用了 v…`（**误判**：`v` 是 lambda 自己的局部变量） | 同左（`引用了 v`） | `ir_to_llvm 尚未支持 %hi_ilist 上的方法 map`（尚未走到闭包） |

`ir_to_c` 目前只在测试里跑（`tests/ir_path_parity.rs`），对捕获闭包返回
`ir_to_c 尚未支持捕获变量的闭包（hi_lam_N 捕获 K 个）`（`ir_to_c.rs:402-407`）。

**分布的含义**：这不是「三路分歧」，是「三路都还没做」。捕获语义目前**只有解释器一个实现**，
所以这份 ADR 不是在对齐，而是在给第一份原生实现定形。

> 采集时用的是 2026-11-27 23:43 构建的 `target/debug/henosis.exe`。`ir_to_llvm` 一侧正在
> 并行开发，上表这一列会随时间过期；把它当作「截至该构建的事实」，不要当作长期结论。

### 1.9 探测过程中查出的四条实现缺陷（必须在下一次动这块代码前修）

| 编号 | 现象 | 位置 | 影响 |
|---|---|---|---|
| **F-1** | 调用过一次闭包之后，**闭包外面**的普通赋值被误判成「闭包修改外层绑定」 | `eval.rs:3091` 把 `previous_depth` 取出后**从未恢复**（全仓只有这一处引用） | 语义基准自身漂移：`var n = 0; let f = () => 1; print(f()); n = n + 1` 直接报错（p3c）；函数内定义闭包后改本函数局部变量也报错（p3g） |
| **F-2** | 旧 C / LLVM 后端的捕获检查是**文本级**的：把 lambda 体内的局部变量也当成捕获 | `cbackend.rs:5266-5285`、`llvm.rs:3794-3814` 用 `collect_referenced_names` | `x => { let v = x + 1; v * 2 }` 在解释器里正确（`[4, 6]`），两个原生后端却报「捕获了 v」（p24） |
| **F-3** | 闭包值的**别名**不被识别为闭包 | `lower.rs:702-706` 只在 `Decl` 初值**直接是 lambda 字面量**时登记 `closure_slots` | `let f = …; let g = f; g(1)` 解释器输出 `2`，C 后端报「未知函数 g」（p23）；MIR 路径同形 |
| **F-4** | `hi_lam_N` 有两个命名口径 | `ir_to_c.rs:1510-1517` 按 `id.0` 命名调用；`ir_to_c.rs:1158-1163` 按 `closure_names`（源码顺序 rank，`85-118`）命名定义 | 当 `mir.closures` 的下标顺序与源码顺序不一致时，调用与定义会指向不同函数。**未构造出触发用例**，属代码推断，但两条口径必须合一 |

F-1 之外的 F-2 / F-3 / F-4 都属于「旧路径要被退役、新路径还没写」的中间态：**修 F-2 优先于
给它补功能**，因为退役后这段文本检查会被整段删除，补出来的语义只会多一份要删的东西。
F-1 则必须修——解释器是语义基准，基准自己和不成立会让后来者把 bug 当规范。

### 1.10 其它已实测的边角（后端要一并对齐）

| 行为 | 实测（探针） |
|---|---|
| 闭包实参个数不匹配 | `lambda 需要 2 个实参，实际 1`（p20） |
| 打印闭包值 | `<lambda>`（p21） |
| 闭包可作实参传给普通函数并在函数内按名调用 | `apply(double, 3) = 6`（p9） |
| 立即调用表达式 `((a) => …)(10)` | 解释器报「目前只支持按名调用」（p10）——**lambda 只能按名字调用**，不能从列表 / 元组 / 调用结果直接调 |
| 闭包体里的局部变量每次调用重新初始化 | `1 1`（p12） |
| 闭包体里的 `return` | 与普通函数同口径：`Flow::Return` 结束本次调用（`eval.rs:3096-3102`） |

「只能按名调用」这一条对后端是**已存在的语言限制**，不是捕获语义的一部分；但它决定
`Callee::Closure` 只需要处理「某个槽里存着闭包」这一种形态。

## 2. 裁决

### D1 — 捕获时机：定义时；语义：按值

`() => …` 这个**表达式被求值**的那一刻，把当时作用域里可见的绑定各复制一份作为环境。
lambda 字面量出现在循环体内就每轮求值一次，因而每轮一份环境（p3d）。
闭包体内对任何名字的查找只在这个冻结环境 + 自己的形参/局部里进行（p13）。

后端等价表述：环境在**构造点**生成（`Value::Closure` 求值处），不是在函数入口、不是调用点。

### D2 — 「值」的边界：`Value` 的浅复制

捕获复制的是 `Value`，不是语言层「数据」的深拷贝：

- 共享句柄：`List`（`Rc<RefCell<Vec<_>>>`）、`Cell`（`Rc<RefCell<Value>>`）、`Regex` / `Iter`
  （运行期表下标）、`Json`（`Rc`）——捕获后对**同一对象**的修改双向可见；
- 值类型：`Int` / `Float` / `Bool` / `String` / `Map` / `Tuple` / `Record(Vec<(String, Value)>)`——
  复制即独立；`Map` 里嵌套的 `List` 仍是共享句柄。

推论：`clone()` 的深拷贝语义（0022）与捕获无关；捕获**从不**插入深拷贝。

### D3 — 写回：禁止重绑定，允许写容器

对「捕获环境里的槽」的赋值（`Slot(捕获槽)`）必须报
`闭包不能修改外层绑定 <名>；要共享状态请用 Cell`；对**自己形参 / 自己局部**的赋值正常。
对捕获到的容器做元素 / 成员写是允许的，走容器句柄，不触发该错误（p17）。
唯一获得跨闭包可变状态的通路是 `Cell`（p6 / 0028）。

后端实现要求：`Stmt::Assign` 的目标是捕获槽时在**下降期或生成期**拒绝；不要试图生成对
环境里副本的写入（静默无效），也不要让它在运行时"看起来成功了"。

### D4 — 循环：每个闭包一份当轮快照

判定只有一条：**环境在构造点复制当前槽值**。不得把捕获实现成「环境里存指向外层槽的指针」，
否则 `for` 循环里所有闭包都会读到最后一个值（p3b 的 `0 / 2` 会变成 `2 / 2`）。
这条对 `for i in 0..n` 尤其危险：解释器的 `i` 就是同一个绑定点被反复写入
（`eval.rs:1668-1681`），slot id 在整段循环里只有一个——**slot 是同一个，值不是**。

### D5 — 嵌套：捕获必须可传递，且以内层构造点可见的那份为准

内层闭包需要的名字若在**外层闭包的捕获环境**里，就从外层环境里再复制一份到内层
（p5 的 `base`、p15 的 `a`）。这要求 `Closure.captured` 是**传递闭包**：

> 一个槽若属于某个外层作用域，则它必须出现在**从该槽所在作用域到使用点之间每一层
> lambda** 的 `captured` 列表里。

**现状不满足**：`lower.rs:728-747` 只把捕获记进 `captures.last_mut()`（最内层 lambda）。
于是 p5 里 `inner.captured=[base, a]`，而 `make.captured=[]`——生成 `make` 时根本拿不到
`base`，内层构造时无从复制。解释器不受影响，因为它快照的是**整个作用域栈**。

这不是推断，MIR 报错本身就带着它（§1.8 的 p5 行）：

```text
ir_to_llvm 尚未支持的值：Closure { id: ClosureId(1), captured: [], … }
```

`captured: []` 的那个 `Closure` 正是 `make`（即使用了 `base` 的那层的外层）。
**这条必须在写 `ir_to_llvm` 的捕获之前修 `lower.rs`**（或改成环境链：闭包持有定义点所在
帧的指针，但那与 D6 的「逃逸」冲突，等于要走完整 `{fn, env, parent}` 链）。

### D6 — 逃逸：环境堆分配

闭包可以作为返回值逃出定义它的函数（p11 / p15），所以环境不能是定义帧的栈指针。
解释器的环境是 `Rc` 结构、闭包表只增不减（`eval.rs:156 / 2217-2222`）；原生侧取同等做法即可：
**每次构造 malloc 一份环境，不释放**。这与解释器同为「泄漏」，是已知且可接受的第一版代价
（要回收得先有所有权/GC 设计，不在本 ADR 范围内）。写进这里是为了避免后端各自发明规则。

### D7 — `comptime`：缓存闭包值，环境在首次求值处冻结

`comptime` 的语义是「同一次运行内只求值一次」（0026）。由于缓存的是 `Value::Closure`，
闭包的环境也就在首次求值处定下来（p7b / p22）。原生侧对应 0026 已规划的形状：
**静态缓存槽 + 首次求值标志**——标志只需覆盖「构造闭包」这一次，环境生成后不再触碰。
`comptime` 的禁止 IO 只作用于块内求值，闭包体内 IO 在调用时才发生（p22），
因此「comptime 里创建带 IO 的闭包」合法，后端不得在构造点执行闭包体。

### D8 — 一致性的表述方式

同一个程序在三路执行体上的**标准输出必须逐字节相同**（0031 的四条判据之一）。
对捕获语义，这意味着下面这些都必须一致：

1. p1 / p8 / p3b / p3d 的输出（值、循环快照、定义点冻结）；
2. p2a / p2b / p17 的「句柄共享、绑定隔离」；
3. p4 / p20 的错误**文案**（原生侧不得换成另一句话）；
4. p7b / p22 的 comptime 冻结行为。

## 3. 各后端怎么实现（现状 + 落点）

### 3.1 解释器（`eval.rs`）——语义基准

| 环节 | 位置 | 做法 |
|---|---|---|
| 构造 | `eval.rs:2206-2223` | `Lambda` 求值时 `self.scopes.clone()` 整个作用域栈进 `ClosureDef.env`；闭包值只是 `closures` 表的下标（`Value::Closure(usize)`），环境由这张表持有 |
| 调用 | `eval.rs:3075-3103` | 保存当前 `scopes` → 换上 env → push 一层放形参 → 执行体 → 还原 `scopes` |
| 读 | `eval.rs:1084-1091` | 由内向外线性扫 env，取 `Binding.value.clone()` |
| 写 | `eval.rs:1126-1146` | 命中槽的下标 `< closure_env_depth` 时拒绝（即「捕获环境里的槽」） |
| 循环 | `eval.rs:1626-1700` | 循环变量是同一个槽反复写入；快照靠 `Scope::clone`（`eval.rs:97-103`）在构造点取值 |
| comptime | `eval.rs:1240-1261` | 按 `node.start` 缓存 `Value`（含闭包下标） |

**已知缺陷 F-1**：`eval.rs:3091` 的 `previous_depth` 没恢复，导致 `closure_env_depth` 在
首次调用之后永久生效。修法（留给实现者）：`call_closure` 结束时
`self.closure_env_depth = previous_depth;`。修完后 p3c / p3g 应变成「正常输出」，
p4 仍必须报错——**两条探针要同时进测试**，否则很容易「修掉泄漏」的同时把 D3 一起修没了。

### 3.2 C 直译（`cbackend.rs`）——今天不支持捕获

- `emit_lambda_with`（`cbackend.rs:5253-5400`）：每个 lambda 落成静态函数
  `hi_lam_N`（`lambda_defs`），求值结果就是函数名（C 函数指针），没有环境结构；
- 捕获检查（`cbackend.rs:5266-5285`）：文本级拒绝（F-2），报
  `C 后端暂不支持捕获环境的 lambda（引用了 X；需要先有类型系统，见 0023）`；
- 要支持捕获需引入：每闭包一个 `struct hi_env_N { … }`（或统一 `hi_env` 的按字段布局）+
  函数首参 `hi_env_N *env` + 构造点 `malloc` 并逐字段复制。
  `Value::Closure` 的表示要从「函数名」升级成「`{fn, env}` 二元组」。
  这个「闭包就是函数名」的假设不只在本文件：`ir_to_c.rs:664`（初值是闭包的变量不生成 C 变量）、
  `ir_to_c.rs:1510-1517`（调用点形状）都建立在它上面——**退役旧路径时不要顺手把它带进新路径**。

### 3.3 LLVM 直译（`llvm.rs`）——今天不支持捕获

与 3.2 同构：`emit_lambda_typed`（`llvm.rs:3780-3916`）落成全局函数 `hi_lam_N`，
捕获检查文本级（`llvm.rs:3794-3814`）拒绝。区别只是错误前缀
`LLVM 后端暂不支持捕获环境的 lambda（引用了 X；见 0023）`。这条路径按 L1 计划会被删除，
**不建议在它上面继续投入**。

### 3.4 `ir_to_c`——有闭包、无捕获

- 闭包体按源码顺序编号成 `hi_lam_<rank>`（`ir_to_c.rs:85-118`）；
- `Closure` 值在 C 里就是函数名（`ir_to_c.rs:1158-1163`），调用落成 `hi_lam_N(...)`
  （`ir_to_c.rs:1510-1517`）；
- `captured` 非空直接报错（`ir_to_c.rs:402-407`）；
- F-3（别名）与 F-4（两套命名口径）在它身上都存在。

### 3.5 `ir_to_llvm`——捕获语义的落地形状（本 ADR 的落点）

`Value::Closure` 与 `Callee::Closure` 在 IR 里已经齐全（`ir.rs:74-89`、`162-167`、
`Callee::Closure`），缺的是生成期的表示。建议按下面的形状做，逐条对应上面的裁决：

1. **每个闭包一个字面量类型**：`%env_N = type { <captured 各槽的 llvm 类型> }`。
   `captured` 的顺序即字段顺序（`Closure.captured` 已是稳定列表）。
2. **函数签名**：`define <ret> @hi_lam_N(%env_N* %env, <形参…>)`。环境放首参，
   避免与形参位置混淆，也让函数指针类型只依赖「有无环境」。
3. **构造**（`Value::Closure { id, captured }`）：`malloc` 一份 `%env_N`，把
   **当前各捕获槽的值 `load` 出来逐字段 `store`** —— 这就是 D4 的关键：
   复制值，不保存 `alloca` 指针。环境由谁持有：第一版就是泄漏（D6）。
4. **调用**（`Callee::Closure(id)`）：函数名与构造用的命名取**同一个来源**
   （见 F-4，别用两套 rank）。
5. **体内读捕获槽**：捕获槽的 `Place::Slot` 在闭包体内必须改写成
   `load <env 字段>`；形参与局部仍走自己的 `alloca`。这需要生成器区分
   「当前帧的槽」与「当前闭包的捕获槽」——在 `lower` 侧若能给捕获槽打标记会更省事。
6. **传递捕获（D5）**：先修 `lower.rs:728-747` 让捕获沿 lambda 栈逐层登记，
   否则第 5 步在嵌套闭包里找不到字段。
7. **禁止写回**：`Assign` 目标落到捕获槽时报 D3 的文案。

**最容易踩的坑（我认为只有一个真正会静默出错）**：
**把环境实现成「指向外层 slot 的指针」而不是「构造点复制的值」。** 它会让
`for i in 0..3 { fs = fs + [() => i] }` 这类代码把所有闭包都读成 `2`，
而 p1 / p5 / p11 / p15（非循环用例）**全部照常通过**——不对称的测试覆盖会让它活很久。
写实现时把 p3b / p3d 作为回归用例钉住。

第二容易踩的是 D5 的传递捕获（会直接编译失败或读到未初始化值，但至少不容易静默）。
两者之外还有两个已记录的中间态坑：F-3（别名不被识别成闭包调用）与 F-4（两套 `hi_lam` 命名）。

### 3.6 实现完成后的验收清单

- [ ] 把 p1 / p3b / p3d / p4 / p5 / p11 / p15 / p7b 收进 `examples/runnable`（或在
      `native_parity` 里各加一条），三路输出逐字节一致；
- [ ] `three-way.ps1` 在 09-lambdas / 21-iter 上仍全绿；
- [ ] 修 F-1 后 p3c / p3g 由「报错」变「正常」，p4 仍报错——两条同时进 `eval.rs` 的测试；
- [ ] 关闭 `open-questions.md` 的 SYN-27（表示形式已定）与 SEM-13 的前置条件（真惰性只需闭包环境）；
- [ ] 若 `Closure.captured` 的传递性改了 `lower.rs`，同步 `docs/decisions/0033-ir.md` 的
      `captured` 说明（现在只写「按值捕获的槽列表」，没写传递闭包）。

## 4. 与既有决定的关系

| 文档 | 关系 |
|---|---|
| 0023 | 「非捕获 lambda = 函数指针」仍然成立；本文补的是「捕获 lambda 的环境」这一层 |
| 0028 | `Cell` 仍是唯一共享可变通路（D3），本文不新增机制 |
| 0031 | D8.3 的「快照 + Cell」被完整继承；本文把「快照」的操作性定义（构造点复制 `Value`）写实，并补上循环 / 嵌套 / comptime 三个此前没写的地方 |
| 0033 | `Closure.captured` 的语义由本文补全（传递闭包、构造点复制），IR 结构本身不改 |
| 0026 | `comptime` 的缓存语义与闭包相交处由 D7 定 |
| long-term-plan L1 / L2 | 本文是 `Callee::Closure` 实现前的前置；实现顺序建议先修 F-1 与 `lower.rs` 的传递捕获，再写 `ir_to_llvm` |
