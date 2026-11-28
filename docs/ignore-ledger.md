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
| `78ee144` mapval（C 侧） | **8** | `map_generic` 2 → 1、`stdlib_contract` 部分的 Map 值类型 |

## 当前 12 条

| 文件 | 条数 | 内容 | 归谁 |
|---|---:|---|---|
| ~~`case_folding.rs`~~ | ~~3~~ | ✅ `5a4fd2f` + `aacba46` 已清 |
| `map_generic.rs` | 1 | ✅ C 侧已清（`78ee144`），剩 1 条是 LLVM 侧 | `mapval` 在做 |
| `stdlib_contract.rs` | 2 | Float/Bool 作 Map 值、`%hi_map.values` | 待派 |
| `math_api.rs` | 2 | 一条理由已失效、`Math.clamp` 漏传 line 实参 | 待派 |
| `native_parity.rs` | 2 | Json 构造器模式、alloca 位置 | `task-56` / 待查 |
| `record_params.rs` | 1 | 元素是记录的列表（`hi_rlist`） | 待派 |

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

## 一组反复出现的缺陷形态

这 12 条里，**绝大多数是同一个模式**：

| 形态 | 实例 |
|---|---|
| **新路径另写了一张表，漏了几项** | `Math.Abs`、`hi_int.abs`、`Map.has`、`Float 作 Map 值` |
| **名字有多种写法，只认了一种** | `abs`/`Abs`、`getName`/`GetName` |
| **同一个值类型，C 支持 LLVM 不支持**（或反之） | `%hi_map.values`、`rlist` |

**共同的解药**：让两个后端查同一张表、用同一个名字折叠函数。
`casemeth` 正在做的就是这个（`overload::canonical_fn_name` / `same_fn_name`）。