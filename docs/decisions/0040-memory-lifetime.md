# 0040 — 内存与生命周期：值语义、引用计数与可选 arena

- 状态：**模型已采纳**（2026-12-19，issue #15）；实现分阶段，**目前没有 leak-free 保证**
- 关联：0002 OPEN-02、0023 native 值模型、0031 并发模型、0035 闭包捕获、0036 comptime 缓存

## 决定

采纳 0002 OPEN-02 推荐的方向，不再把选择留空：

1. **值语义**：标量、记录、元组和 `Result` 按值复制；显式 clone 产生独立值。
2. **引用计数**：`List` / `Cell` 这类可共享、可变的句柄用引用计数共享同一份存储；
   别名共享，不靠 GC 决定存活期。
3. **可选 arena**：请求 / 批处理 / FFI 这类有明确边界的工作可以放进 arena，
   由边界统一释放；arena 不是语言值的默认分配器。

明确**不采纳** tracing GC，也不引入所有权 / 借用检查器。

> 引用计数不等于无泄漏：循环引用需要额外规则。没有循环收集器时，
> 环内对象只能在进程结束时归还；这类情况必须作为契约例外记录，不能宣称 leak-free。

## 统一生命周期契约（目标）

解释器、C 后端、LLVM 后端和未来 FFI 共用同一套语言级生命周期契约，
而不是各自靠实现细节解释。下面这张表是实现必须满足的目标。

| 值类别 | 复制语义 | 共享 | 何时释放 |
|---|---|---|---|
| 标量 / 记录 / 元组 / `Result` | 值复制 | 不共享 | 所有值副本离开作用域时 |
| `List` / `Cell` 句柄 | 复制句柄 | 引用计数共享可变存储 | 最后一个句柄释放时；环需显式破环或 arena |
| 闭包 / 捕获环境 | 捕获按值或共享句柄 | 由闭包值拥有 | 最后一个闭包值释放时；**当前原生后端尚未实现** |
| 原生聚合句柄（URL / JSON / Header 等） | 由生成代码明确拷贝或转移 | 按句柄协议 | 句柄最后一次使用 / 值作用域结束时 |
| FFI 边界值 | 按 ABI 约定 | 由边界两侧共同约定 | 归还给 owner 时；不得由两侧各自默认释放 |
| `arena` 分配 | 不单独释放 | arena 内共享 | arena 边界统一释放 |

### 已知现状（不得掩盖）

- 解释器：`List` 是 `Arc<Mutex<Vec<Value>>>`，`Cell` 是 `Arc<Mutex<Value>>`，
  依赖 Rust 的 `Arc` 引用计数归还句柄；`Value` 的显式 clone / deep_clone 语义已有实现。
- 解释器运行时注册表：`closures` / `regexes` / `iters` 只增不减（直到 `Interp` drop），
  `Value::Closure` / `Value::Regex` / `Value::Iter` 只是下标，丢弃值句柄不会回收表项；
  这是 P1 判据要求显式列出的缺口。
- 原生后端：手写 C 运行时，生成代码与运行时共享 ABI。原生句柄**不是**按作用域释放：
  `hi_native_mark` / `hi_native_release` 目前没有调用者；已登记句柄与句柄登记表自
  P2 第五步（memory-s5）起在 `main` 末尾由生成代码发 `hi_native_release_all()` 归还，
  `atexit` 仍是兜底（覆盖裸 `return` / `exit(1)`）。它仍**不是**按作用域释放，
  也**不**等于 leak-free。Header 的条目物化（`cbackend_native.c` 的
  `hi_header_get_all` / `hi_header_copy_items` / `hi_header_lower_name` /
  `hi_header_make_entry`）自 P2 第四步起改由运行边界 arena 分配、`main` 末尾 / `atexit`
  统一归还——它仍**不是**按作用域释放，也**不**等于 leak-free。
- 原生解析错误文本（`cbackend_runtime.c` 的 `hi_parse_error_text`，即 `Integer.parse` /
  `Number.parse` 的失败载荷）自 P2 第六步（memory-s6）起改由运行边界 arena 分配
  （`hi_run_alloc`）、`main` 末尾 / `atexit` 统一归还——它仍**不是**按作用域释放，
  也**不**等于 leak-free。
- 闭包捕获环境自 memory-s1（P2 第一步）起由运行边界 arena 分配（`hi_run_alloc`），
  `main` 末尾 / `atexit` 统一归还；它仍是**每个构造一块、活到程序结束**，不是按作用域
  释放，也**不**等于 leak-free。0035 记录的是 S1 之前的行为。
- 解释器与两个原生后端还没有共享的生命周期验收；**docs 不得宣称 leak-free**。

## 实现计划

| 阶段 | 内容 | 退出判据 |
|---|---|---|
| P0（本 ADR） | 写清契约；把值句柄的释放基线接入 `cargo test`（因此进入三平台 CI）；不改变运行时分配器 | `cargo test --test memory_lifecycle` 通过；文档标注仍未 leak-free |
| P1 | 解释器：逐类记录/收集泄漏根因（闭包环境、runtime registry、环）；建立可重复的泄漏报告 | 每个已修问题有回归；未修项在 ADR 里显式列为缺口 |
| P2 | 原生：闭包捕获环境按引用计数释放；统一次级句柄（JSON / URL / Header / Result 载荷）的释放契约 | 同一 workload 三路内存行为一致；泄漏测试通过 |
| P3 | FFI 与 arena：边界所有权、跨语言释放规则、可选 arena 生命周期 | 需要 FFI 的示例通过；arena 不越界；文档写明例外 |

P1 / P2 的实现规模与去重见后续跟踪 issue；本 ADR 只定模型与验收，不假装运行时已经完成。

## 泄漏验收（CI）

1. **已有基线**：`crates/henosis/tests/memory_lifecycle.rs` 检查解释器 `Value` 的
   `List` / `Cell` 句柄在别名释放、嵌套容器释放后 `Arc::strong_count` 回到 1；
   它在 `cargo test` 中运行，所以三平台 CI 都会跑。
2. **原生侧必须新增**（P1/P2 的完成定义）：编译同一 workload 到 C 与 LLVM，
   通过可重复的分配/释放计数或平台无关的等价探针，检查退出前没有未归还的
   owned 句柄；不能只靠 RSS 波动判定。
3. **循环引用**：引用计数不收集环；涉及环的用例必须明确是支持（有显式破环 / arena）
   还是拒绝。没有决定前不能声称无泄漏。
4. 新规则上线前，不把“没有发现泄漏”写成“leak-free”；公开文案只能复述
   `docs/roadmap.md` 与 ADR 的当前状态。

## 与其它决定的关系

- #14 类型系统增量：不改变本模型的类型边界；完整类型系统在包生态之前。
- #17 包管理：本地 path 包排在类型与内存工作之后，避免把不稳定 ABI 固化进生态。
- #16 parity-first：新语言特性受 parity 门限制；内存工作属于已有语义的实现与验收。
