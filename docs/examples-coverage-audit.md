# examples 覆盖盘点（2026-11-28）

> **2026-11-29 更正：这份盘点的分类是错的。**
>
> `examples/README.md` 写明：
>
> > 除 `runnable/` 外，这些文件只保证**可解析、可格式化、可检查**——
> > 解释器目前只覆盖语言子集，**不要用 `henosis test examples` 去跑设计样本**。
> > **可运行性不作要求：可以是片段，可以是伪代码，可以缺省实现。**
>
> 所以下面 19 个「解释器失败」里的**大部分不是缺陷**，而是设计样本本来就不该跑通。
> 重分类：
>
> | 原分类 | 实际性质 |
> |---|---|
> | `basic/` 10 个失败 | **设计样本，不要求可运行**（`06-functions` 的 `add` 其实有定义，失败在「函数当值传递」这个真缺口） |
> | `scenarios/` 3 个 | **设计样本**（用了未实现的标准库模块） |
> | `demos/` 1 个 | **设计样本** |
> | `bench/` 5 个 | **真问题**（解释器 CLI 栈 1 MiB）+ 步数限制 |
>
> **只有「违反『可解析』承诺」的才是缺陷**——即 `13-numerics` 的 `0xFFFF_FFFF` 无法解析。
> 其余「下降到 MIR 失败」不违反承诺（承诺里没有「可下降」）。
>
> 但这不意味着那些缺口不值得补——它们是**真的语言功能缺失**（函数一等公民、`super`、`.get` 等），
> 只是不该记在「examples 缺陷」这个账上。

---


> 背景：`L1` 的验收一直只用 `examples/runnable` 的 38 个文件。
> 全仓 `examples` 有 **73 个** `.henosis`，其余 35 个**从来没被跑过**。
> 这份盘点把它们逐个跑了一遍（解释器 + 新 C 路径对拍）。
>
> **⚠️ 数字已过期（2026-12-04 标注）**：以上 38 / 73 / 35 都是**当时**的口径。
> 现状是 `examples/` 共 **100** 个 `.henosis`，其中 `examples/runnable` **65** 个（各带 `.out`）。
> 本文的**分类结论与 5 个后端缺陷记录仍然有效**（它们记的是缺陷本身），
> 但「各分类数量」与「某文件是否仍失败」请以现行语料和测试运行为准。
> 下文的 `cbackend` 已不存在（`fbb2e99` 整删），现行 C 路径是 `ir_to_c`。

## 为什么这份盘点重要

`ifelse` 修的 `01-fib` 缺陷（`if-else` 作尾表达式时 else 整段丢掉）就藏在 `examples/bench/`，
它是这个语言最经典的示例，却因为不在 `runnable` 里而从未被验证。

**所以「runnable 全绿」不等于「examples 全对」。**

## 结果总览

| 分类 | 数量 | 性质 |
|---|---:|---|
| 通过（解释器 + C 对拍一致） | 10 | — |
| **真正的后端缺陷** | **5** | 解释器 OK、后端错 → **该修** |
| 语言/标准库未实现 | 14 | 解释器就失败，不是后端问题 |
| bench 跑不动（栈/步数限制） | 5 | 程序本身很重，不是缺陷 |
| 模块找不到 | 1 | 同上（未实现的标准库模块） |

## 真正的后端缺陷（5 个，按严重度）

| 文件 | 现象 | 类别 |
|---|---|---|
| `bench/light/01-fib.henosis` | `if n < 2 then n else …` 作尾表达式时 else 丢掉，印 `0` 而非 `17711` | ✅ **已修**（`1a630d7`） |
| `scenarios/algorithms/01-unite.henosis` | 能构建、退出码 0，但什么都不印 | ✅ **已修**（`a1895ab`+`402d748`，`Value::Assign`） |
| `scenarios/algorithms/02-primes.henosis` | C 产物编译失败（`Value::Sequence` prelude 的类型推断只认 Literal/List/Map） | ✅ **已修**（`c4bb932`） |
| `basic/04-strings.henosis` | `ir_to_c 尚未支持 const char* 上的方法 count` | 缺能力 |
| `basic/11-composition-and-extension.henosis` | `下降到 MIR 失败: 未定义的变量 this` | lower 缺口 |
| `basic/13-numerics-and-decorators.henosis` | `无法解析的字面量 0xFFFF_FFFF` | lower 缺口 |
| `network/19-net.henosis` | `ir_to_c 尚未支持空的 Map 字面量（值类型 V 无从确定）` | 缺能力（Net 本就不在原生后端范围） |

## 语言/标准库未实现（14 个，不是后端问题）

这些**解释器自己就跑不过**，所以不能拿来当后端基准：

| 文件 | 解释器报错 |
|---|---|
| `basic/03-bindings` | 未实现的方法 `.get` |
| `basic/05-collections` | 未实现的方法 `.to` |
| `basic/06-functions` | 未定义的变量 `add` |
| `basic/07-closures` | 未实现的方法 `.get` |
| `basic/08-chain-and-pipeline` | 未定义的变量 `users` |
| `basic/09-error-handling` | 未定义的函数 `read` |
| `basic/10-inheritance` | 未定义的变量 `super` |
| `basic/12-data-and-processing` | 未实现的方法 `.clone` |
| `basic/14-naming` | 未定义的变量 `x-1` |
| `basic/15-modules` | 找不到模块 `@std/core/io` |
| `scenarios/01-web-api` | 找不到模块 `@std/web/server` |
| `scenarios/02-cli-tool` | 找不到模块 `@std/cli` |
| `scenarios/03-little-game` | 找不到模块 `@std/random` |
| `demos/01-prettier-loop` | 未定义的变量 `bubbleSort` |

**这是一份「语言还没实现什么」的清单**——它比任何 TODO 都准，因为每条都是实测。

## bench 类（5 个，跑不动）

| 文件 | 现象 |
|---|---|
| `bench/heavy/01-fib` / `bench/light/01-fib` | **解释器 CLI 栈溢出**（1 MiB 主线程栈） |
| `bench/heavy/02-loop` / `03-list` / `bench/light/02-loop` | 执行步数超限（疑似死循环） |

### 一个真问题：解释器 CLI 的栈太小

同一份 `01-fib`：

- `henosis run`（CLI，1 MiB 主线程栈）→ `0xC00000FD`；
- `eval::run`（进程内，8 MiB 测试线程）→ 正常给出 `17711`。

**所以 `three-way.ps1` 用 CLI 当参照时，深递归的 bench 类程序会被栈限制挡住。**
这不影响 `runnable`（都是浅递归），但意味着「bench 类语料无法用 CLI 做基准」。

## 修复进度（2026-11-28）

| 缺陷 | 状态 |
|---|---|
| `01-fib` if-else 尾表达式 | ✅ `1a630d7`（`lower_if` 按 `branches` 口径取分支） |
| `01-unite` 赋值当值 | ✅ `a1895ab`+`402d748`（新增 `Value::Assign`，`target` 复用 `Place`） |
| `02-primes` Sequence 类型推断 | ✅ `c4bb932`（读槽初值按被读槽类型） |
| `04-strings` / `19-net` | ⬜ 缺能力（明确报错，不危险） |
| `11-composition` / `13-numerics` | ⬜ lower 缺口（明确报错） |

**`Value::Assign` 的设计要点**（`algofix` 的取舍）：

- **没有折成「赋值语句 + 读回」**，因为赋值能出现在任意值位置（分支尾、实参、链式 `p = q = 3`）；
  折语句会丢「表达式位置」、改求值顺序、嵌套赋值无法表达；读回还会让下标/字段二次求值。
- 复合赋值在值位置仍**明确报错**（值语义是「算完的新值」，两后端只实现语句形态）——报错而非静默降级。

## 对 L1 的影响

**不影响。** L1 的判据是 `runnable` 38 个 + `native_parity` 22 个 + `ir_path_parity` 60 个程序，
全部以解释器为基准且全绿。上面这 5 个后端缺陷都在 `runnable` 之外。

> 三个数字是**当时**口径；今日 `runnable` 是 65 个，两个测试各自的覆盖面见文件里的数组。
> 本条结论（缺陷都在 `runnable` 语料之外）不变。

**但它意味着删掉旧路径之后，这些缺陷会浮上来**——因为它们此前靠「旧路径也做不到所以没人比」而隐形。

## 建议的后续顺序

| 优先级 | 项 | 理由 |
|---|---|---|
| ~~1~~ | ~~`01-unite` 的「赋值当值」~~ | ✅ 已修 |
| ~~2~~ | ~~`02-primes` 的 `Value::Sequence` 类型推断~~ | ✅ 已修 |
| 3 | `04-strings` / `19-net` 的缺能力 | 明确报错，不危险 |
| 4 | `11-composition` / `13-numerics` 的 lower 缺口 | 明确报错 |
| 5 | 解释器 CLI 栈 1 MiB | 影响 bench 类验证，但不影响语言正确性 |