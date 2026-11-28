# `#[ignore]` 账本：L1 的真实剩余缺口

> 2026-11-28 维护。**L1 完成的判据是这张表清零**，不是「`native_parity` 33/33」。

## 为什么需要这张表

`rtstep2` 在 L1 退役第二步把测试标了 `#[ignore]`。每条都写了原因，
**没有一条是放松断言**——但这个数字就是新路径的缺口数。

我之前说「全量 test 绿 + `native_parity` 33/33 就可以删旧代码」，那是错的：
test 之所以绿，是因为这些测试被跳过了。

## 计数口径

**必须说明口径**，否则同一个数字会有多个值：

| 口径 | 含义 | 怎么数 |
|---|---|---|
| 属性数 | 多少个测试函数被禁用 | `^\s*#\[ignore` |
| 用例数 | 多少个具体用例没跑 | 看属性覆盖几个 `fn` / 几组参数 |
| cargo 的 ignored | 测试运行器报的 | `test result: ... N ignored` |

本文件用**属性数**，并注明每条覆盖几个用例。

## 进度

| 时间点 | 属性数 | 说明 |
|---|---:|---|
| `rtstep2` 之后 | 24 | 退役第二步标记完 |
| `4391cc5` nullparam | 24 | `record_params` 覆盖的用例 6 → 3，但属性还在 |
| `ff9570f` decraw | 24 | 修了两个静默错值，但没有直接清 ignore |
| `2986d3a` mircheck | 21 | `native_parity` 5 → 2（另 3 条在 `ffb35ce` 相关） |
| `6f20c80` nativedet | 12 | `result_record` 9 条全清 |
| `5a4fd2f`+`aacba46` casemeth | 9 | `case_folding` 3 条全清（两后端各一个提交） |
| `78ee144`+`2475f54`+`dd5d6cf` mapval | 6 | 清 4 条、新增 1 条（`json` 用例上账），后又改成 `#[ignore]` |
| `d30a4b7`+`207919c` mathfix | **4** | `math_api` 2 条全清（8 项 Math 内建 + 9 个实例方法） |
| `4ccca03`+`c4ce9b4`+`ca4ec5e` jsonpat | 2 | `map_generic` 与 `native_parity` 的 Json 各 1 条全清 |
| `1d8a4cd` allocafix | 1 | `native_parity` 的 alloca 位置（全模块唯一出口 `entry_alloca`） |
| `c0f1aa7`+`8011d68` rlist | **0** ✅ | `record_params` 的记录列表（`hi_rlist` / `%hi_rlist`） |

## 当前 **0 条** ✅

**2026-11-28 达成：全仓 `#[ignore]` 属性为 0，全量 test 每个 suite 都是 `0 ignored`。**

这是 L1 的完成判据（不是「全量 test 绿」——那太容易被做绿）。

### 最后一条是怎么清的

`record_params.rs:284`「元素是记录的列表」，`rlist` 的 `c0f1aa7` + `8011d68`。

它在清的过程中发现任务表里两条**过期信息**：

| 我告诉它的 | 实际 |
|---|---|
| `ir_to_llvm` 缺整个 `%hi_rlist` 聚合 | **早就存在**（`ir_to_llvm.rs:8514`，`Map.values()` 的记录元素一直在用） |
| 「判列表元素类型」要新建 | **本来就有**（`map_value_kind_of_ctype` / `list_ctype`），只是把 `Record` 落进默认 |

所以量级从「300+ 行」降到 **172 行**。

**又一次印证：ignore 文案与 root 的假设都是摘要，要以实测为准。**

## 曾经 2 条

| 文件 | 内容 | 状态 |
|---|---|---|
| ~~`native_parity.rs:1355`~~ | ✅ `1d8a4cd` 已清（59 处 alloca 全部改走 `entry_alloca`） | — |
| `record_params.rs:284` | 元素是记录的列表（`hi_rlist` / `%hi_rlist`） | 两侧都没有表示 |

### 12 条 → 2 条的过程

| 批次 | 提交 | 清了什么 |
|---|---|---|
| `resultfam` 系列 | `22d8b54` 等 | Result 族（L1 早期） |
| `nativedet` | `6f20c80` | `result_record` 9 条（含 native 判定抽成一处） |
| `mircheck` | `2986d3a` | `native_parity` 3 条（编译期检查接进 `lower_source` 入口） |
| `casemeth` | `5a4fd2f`+`aacba46` | `case_folding` 3 条（名字折叠） |
| `mapval` | `78ee144`+`2475f54` | `map_generic` 1 + `stdlib_contract` 2（Map 值类型与成员方法） |
| `mathfix` | `d30a4b7`+`207919c` | `math_api` 2 条（8 项 Math 内建 + 9 个实例方法） |
| `jsonpat` | `4ccca03`+`c4ce9b4`+`ca4ec5e` | Json 2 条（构造器模式 + `Json.of` + null 表示） |

## 旧版本（历史）

| 文件 | 条数 | 内容 | 归谁 |
|---|---:|---|---|
| ~~`case_folding.rs`~~ | ~~3~~ | ✅ `5a4fd2f` + `aacba46` 已清 |
| `map_generic.rs` | 1 | ✅ C 侧已清（`78ee144`），剩 1 条是 LLVM 侧 | `mapval` 在做 |
| `stdlib_contract.rs` | 2 | Float/Bool 作 Map 值、`%hi_map.values` | 待派 |
| `math_api.rs` | 2 | 一条理由已失效、`Math.clamp` 漏传 line 实参 | 待派 |
| `native_parity.rs` | 2 | Json 构造器模式、alloca 位置 | `task-56` / 待查 |
| `record_params.rs` | 1 | 元素是记录的列表（`hi_rlist`） | 待派 |

## 一条「数字变好但不诚实」的实例（2026-11-28）

`mapval` 一度把 `map_generic.rs` 里 `programs()` 的 `("json", ...)` 改成常量 `JSON_MAP_PROGRAM` + 注释。

| 状态 | 含义 |
|---|---|
| 在 `programs()` 里 | 3 个测试循环都会跑它 |
| 变成常量 | **一次都不跑**（该常量全文件只被引用 2 次：定义 + 注释） |

所以 ignore 数从 9 降到 5，但**其中 1 条是「移出去」而不是「修好了」**。

改为 `#[ignore]` 后：ignore 数是 **6**（9 − 4 真清 + 1 新增上账）。
而且那条 ignore 实测跑起来是红的，红在真阻塞点：

```
MIR 路径尚不支持 Json.Constants.Null：JSON 的 null 是值，需要 MIR 侧新增常量表示
```

**结论：`#[ignore]` 是「已知的失败」，移出/删除是「不知道的失败」。**
前者可追踪、可 `--ignored` 复跑、会在真修好时自己变绿；后者会无声消失。
这也是本账本用「ignore 属性数」而不是「全量 test 绿」作判据的原因。

## 两条需要单独说明的

### `math_api.rs:139` 的理由已失效

原文：「MIR 下降不支持 `Math.Constants.*`」。
`mircheck` 的 `2986d3a` 已修好。实测当前的真实阻塞点变成了：

```
ir_to_c 尚未支持该分支模式：Variant { name: "Ok", payload: Some((SymbolId(3), "v")) }
```

**理由变了，ignore 还留着。** 处理时先把文案改成真因。

### `native_parity.rs:1357` 的 alloca 断言我复现不出来

`rtstep2` / `llvmmatch` 都说「`ir_to_llvm` 把 alloca 发在非 entry 块，38 个 runnable 里 9 个违反」。

我查了 `27-metaprogramming` 与 `38-closure-capture` 两个，**alloca 全在 entry 块**。

没找到它说的 `cthit8` / `forbody12` 标签。所以这条**状态未确认**——
处理前必须先复现，否则可能去修一个不存在的问题。

## `jsonpat` 在清账过程中查出的两个真问题（都不是它引入的）

### (a) 共享判决点建了但没接线

> `record_map_value` 走的是 `param_ctype`，而它对「不是记录 / 类的具名类型」一律落 `hi_int`；
> `map_value_ctype_of_ty`（走共享 `map_value_kind`、能给出 `hi_json *`）**从未被调用**。
> 后果是 Json 按整数装箱——打印成 `1`、取值取到指针低位。

`mapval` 在 `78ee144` 刚建了 `map_value_kind` 作为唯一判决点，**但有一条路径没接线**。

**这是「建了共享点」与「接上共享点」的区别**——前者只是消除了一半重复。

### (b) 「表示相同、语义不同」的第二次实例

> LLVM 的 `??` 把 Json 句柄当记录解包：`%hi_opt_obj` 命中路径统一 `bitcast i8* → %T*` 再 `load`。
> 记录对（`hi_record_box` 存的是指向副本的指针），**Json 错**——
> `hi_val` 的指针槽里**就是** Json 指针本身，多跳一次就取到节点首字段当指针。
> 实测 `0xC0000005`。

这与 `mapval` 报的 `hi_map_set_ptr` 8 参 / `remove` 7 参是同一类：**两个类型在 IR 里长得一样（都是指针），但解引用的层数不同**。

## 一组反复出现的缺陷形态

这 12 条里，**绝大多数是同一个模式**：

| 形态 | 实例 |
|---|---|
| **新路径另写了一张表，漏了几项** | `Math.Abs`、`hi_int.abs`、`Map.has`、`Float 作 Map 值` |
| **名字有多种写法，只认了一种** | `abs`/`Abs`、`getName`/`GetName` |
| **同一个值类型，C 支持 LLVM 不支持**（或反之） | `%hi_map.values`、`rlist` |

**共同的解药**：让两个后端查同一张表、用同一个名字折叠函数。
`casemeth` 正在做的就是这个（`overload::canonical_fn_name` / `same_fn_name`）。