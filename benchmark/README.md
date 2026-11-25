# benchmark：欧拉筛横向性能评测

在同一个仓库、同一台机器上，把**同一份欧拉筛（linear sieve）**交给 8 个变体去跑，
测它们的耗时、内存与产出一致性。目的是回答三个问题：

1. 解释器 vs 原生后端差几个数量级？
2. `-O2` 对后端产物还有多少收益？
3. C 后端与 LLVM 后端哪个更快？C++ 手写对照处在什么位置？

---

## 目录结构

```text
benchmark/
  README.md                    本文件：怎么跑、怎么读、机器信息
  primes/
    euler-sieve.henosis        参数化欧拉筛（三个 Henosis 后端共用同一份源码）
    euler-sieve.cpp            手写 C++ 对照，同样是欧拉筛（不是埃氏筛）
  run-bench.ps1                一键复跑：编译 + 一致性闸门 + 采样 + 输出 CSV/Markdown
  results/                     结果（按日期时间命名，勿手改）
    euler-sieve-<时间戳>.csv
    euler-sieve-<时间戳>.md
    euler-sieve-<时间戳>.log    编译与运行日志
  target/                      所有编译产物（已在 .gitignore 里忽略）
    src/                       按规模生成的源码
    emit/                      生成的 .c / .ll
    bin/                       编出来的 .exe
    logs/                      每次 build 的 stdout/stderr
```

**结果与源码跟踪，编译产物不跟踪。** `.gitignore` 里有 `/benchmark/target/`。

---

## 怎么跑

```powershell
# 全量：5 档规模 × 8 个变体 × 5 次采样
pwsh -NoProfile -File benchmark/run-bench.ps1

# 快速冒烟：只跑 n=1000，2 次采样，内部窗口 100ms
pwsh -NoProfile -File benchmark/run-bench.ps1 -Scales 1000 -Samples 2 -TargetMs 100

# 只跑部分变体
pwsh -NoProfile -File benchmark/run-bench.ps1 -Only c-O2,llvm-opt2   # 逗号分隔，别加空格

# 追加更大的规模（默认真把 1e7 交给解释器是最慢的一档，可单独控制）
pwsh -NoProfile -File benchmark/run-bench.ps1 -Scales 1000,10000000 -InterpreterMaxScale 100000
```

脚本**没有任何人工步骤**：从建目录、生成源码、编译、闸门、采样到落盘全自动。
重复运行不会覆盖历史结果（文件名带时间戳）。

### 参数

| 参数 | 默认 | 说明 |
|---|---|---|
| `-Scales` | `1000,10000,100000,1000000,10000000` | 被测 `prv_n` 列表 |
| `-Samples` | `5` | 每个（变体 × 规模）的采样次数；报告 min / median / max |
| `-TargetMs` | `300` | 程序内计时窗口的目标长度（毫秒），用于压低毫秒时钟的量化误差 |
| `-Only` | 全跑 | 只跑指定变体名，如 `c-O2,llvm-opt2` |
| `-InterpreterMaxScale` | `1000000` | 解释器参与计时的最大规模，超过就记 SKIP |
| `-SkipInterpreterScale` | 空 | 额外声明解释器不测的规模 |
| `-TimeoutSec` | `1800` | 单次进程超时；超时记 FAILED，**不填估算值** |

退出码：`0` = 闸门通过且已出结果；`1` = 一致性闸门失败（结果已写盘，但耗时不可比）。

---

## 被测的 8 个变体

| 变体名 | 实现 | 编译 / 运行方式 |
|---|---|---|
| `interp-debug` | Henosis 解释器 | `target/debug/henosis.exe run <src>` |
| `interp-release` | Henosis 解释器 | `target/release/henosis.exe run <src>` |
| `c-O0` | Henosis C 后端 | `henosis build --emit-c` → `clang -O0` |
| `c-O2` | Henosis C 后端 | `henosis build --emit-c` → `clang -O2` |
| `llvm-opt0` | Henosis LLVM 后端 | `henosis build --emit-llvm --opt=0` → `clang -O0` |
| `llvm-opt2` | Henosis LLVM 后端 | `henosis build --emit-llvm --opt=2` → `clang -O2` |
| `cpp-O0` | C++ 手写对照 | `clang++ -O0` |
| `cpp-O2` | C++ 手写对照 | `clang++ -O2` |

注意 `--opt=N` 只影响 **Henosis 自己**生成的代码（例如是否做常量折叠 / 内联），
`clang -O N` 是随后对 `.c` / `.ll` 的编译优化；两者是独立的两级。

---

## 被测算法：为什么必须是欧拉筛

`primes/euler-sieve.henosis` 与 `primes/euler-sieve.cpp` 实现的是**同一套欧拉筛**：

```text
for i in 2..n:
    if not composite[i]: primes[count++] = i
    for j = 0; primes[j] * i <= n; j++:
        composite[primes[j] * i] = true
        if i % primes[j] == 0: break        // 每个合数只被最小质因子筛一次
```

**不是埃氏筛。** 两者结果相同，但内层循环次数差一个量级，混用会让所有数字不可比。

Henosis 版的写法与 `examples/scenarios/algorithms/02-primes.henosis` 逐行对应，
只把 `prv_n` / `prv_capacity` 参数化。

### 为什么 Henosis 版刻意不用某些语法

三个后端支持的语法**不是全集**，为了让「同一份源码横评三个后端」成立，模板只写交集：

| 语法 | 解释器 | C 后端 | LLVM 后端 | 模板里用了吗 |
|---|---|---|---|---|
| `and` / `or` | ✅ | ✅ | ❌ `LLVM 后端不支持运算符 and` | ❌ 用 `if` 嵌套代替 |
| `assert` | ✅ | ❌ `C 后端不支持一元运算符 assert` | — | ❌ 用 `if` + 打印 `ASSERT_FAILED` |
| 字符串 `+` 拼接 | ✅ | ❌ `C 后端暂不支持字符串拼接` | — | ❌ 只用 `{...}` 插值 |
| `t.unixMillis`（属性） | ✅ | ❌ `no member named 'unixMillis'` | — | ❌ 用 `t.unixMillis()` 方法 |

这些是**当前编译器实现的边界，不是基准本身的取舍**；等后端补齐后模板可以简化。

---

## 图表

`results/` 里的 `chart-*.png` 由 `plot-results.py` 生成（matplotlib，读同目录 CSV）：

```powershell
python benchmark/plot-results.py                       # 用首轮结果
python benchmark/plot-results.py <CSV 文件名>          # 用其它轮次
```

| 图 | 内容 |
|---|---|
| `chart-1-net-time.png` | 净算法耗时（自校准，排除启动）双对数 |
| `chart-2-wall-time.png` | 进程墙钟（含启动与分配）双对数 |
| `chart-3-peak-memory.png` | 峰值工作集 |
| `chart-4-o0-vs-o2.png` | 三组实现的 O0 vs O2 分组柱状 |
| `chart-5-relative-to-c-o2.png` | 相对「C 后端 -O2」的倍数（1.0 = 持平） |
## 指标口径（重要）

### 1. 耗时：进程总墙钟（`WallMs`）

从 `Process.Start()` 到进程退出，用 `System.Diagnostics.Stopwatch` 测。
**包含**进程启动、DLL 加载、源码解析（解释器）、分配、输出——即「用户真实等待的时间」。

脚本为每个（变体 × 规模）**额外编译一份单次版**（`*-oneshot.henosis`，内部窗口 = 0），
这个版本只跑一次筛法，用它测墙钟与内存。否则重复 R 次会把墙钟变成「R 次筛法的和」，
既掩盖启动开销、又把内存放大 R 倍。

### 2. 净耗时：程序内部自测（`NetNs`）

程序自己用 `DateTime.now().unixMillis()` 掐表，**自校准**重复次数 R：从 1 次起 ×4，
直到单次窗口 ≥ `-TargetMs`，然后报 `窗口毫秒 × 1e6 / R`。
这样把毫秒级时钟的量化误差压到约 `1e6/R` 纳秒。

**这是「只算筛法」的耗时**，不含启动、不含解析、不含输出。
C++ 对照用 `std::chrono::steady_clock`（纳秒精度）做同一件事，字段名与 `.henosis` 版逐字对齐。

> 两个数字**不要混用**：净耗时短不代表用户等得短（解释器的启动 + 解析可能比筛法本身还长）。

### 3. 内存：峰值工作集（`PeakWorkingSetSize`）

**指标 = `PROCESS_MEMORY_COUNTERS_EX.PeakWorkingSetSize`**，由脚本内嵌的 P/Invoke
（`kernel32!OpenProcess` + `psapi!GetProcessMemoryInfo`）在进程退出后读取。

它比「数组理论字节数」大得多，因为它**包含**：

- 程序自身的代码段、静态数据、C 运行时；
- 运行时库（Henosis 产物要链 `cbackend_runtime.c` 与 `henosis-rt` 静态库）；
- **allocator 的额外开销**（`calloc` 的页粒度、元数据、碎片）；
- 进程启动阶段的峰值（不是稳态占用）。

所以表里同时给出「理论数组字节」，作为下界参照。这个数**按变体口径分别计算**：
- **解释器**：每个元素是一个 `Value`，`size_of::<Value>() = 48` 字节 → `2 × capacity × 48`。
  这也解释了为什么解释器的峰值内存比原生后端高一个数量级（n=1e6 时 99 MB vs 13 MB）。
- **C / LLVM 后端**：两个数组都是 `hi_ilist`，元素是 `hi_int`（`long long`，8 字节）→ `2 × capacity × 8`。
- **C++ 对照**：刻意用同一套分配原语（`primes` 走 `calloc` 惰性零页、`composite` 走 `malloc` + 逐元素填充），
  元素宽度同为 8 字节 → `2 × capacity × 8`。不这么做的话，n=1e7 时单纯换个初始化方式就能差出 80 MB，
  测的就不是算法而是「谁先触碰了哪块页」。

> 内存只在**单次版**（`*-oneshot`）上测。Henosis 后端每次 `sieve` 都重新分配两个数组且不回收，
> 重复 R 次会把峰值工作集顶到 R 倍——那是「分配行为」的度量，不是「算一次筛法要多少内存」。

### 4. 产出一致性

每个变体都打印 `n` / `capacity` / `count` / `checksum` / `last5`（最后 5 个素数）。
脚本在 n = 最小规模上跑**一致性闸门**：所有变体的 `count` + `checksum` + `last5` 必须逐字一致，
否则**拒绝进入计时阶段**（退出码 1），失败项仍写进 CSV 并注明原因。

`checksum` 是所有素数的和（`long long` 足够：n=1e7 时为 3203324994356）。

---

## 怎么读结果

`results/euler-sieve-<时间戳>.csv` 每行一个（变体 × 规模），列名：

| 列 | 含义 |
|---|---|
| `变体` / `说明` | 变体名与一句人话描述 |
| `n` / `容量` | 被测规模与数组容量（容量 = n + 10，必须严格大于 n） |
| `采样次数` | 实际完成的采样次数 |
| `中位耗时ms` / `min耗时ms` / `max耗时ms` | 进程总墙钟的三统计量 |
| `中位净耗时ns` / `min净耗时ns` / `max净耗时ns` | 程序内「只算筛法」的三统计量 |
| `峰值内存MB` / `峰值内存minMB` / `峰值内存maxMB` | 峰值工作集的三统计量 |
| `理论数组字节` | `2 × 容量 × 8`，作为内存下界参照 |
| `结果校验` | `count=...; checksum=...; last5=...` |
| `状态` | `OK` / `PARTIAL`（采样没跑满）/ `FAILED` / `SKIP` |
| `备注` | 失败原因、SKIP 理由、或解释器步数上限说明 |

同名 `.md` 是同样内容的 Markdown 版（含机器信息与一致性表），`.log` 是编译日志。

### 三个容易读错的点

1. **墙钟包含启动**：解释器的墙钟里，解析 + 分配往往占大头。想看算法本身请看净耗时列。
2. **内存含 allocator**：4.7 MB 的进程跑 n=1000 时，两个数组理论上只要 16 KB——
   剩下的都是进程与运行时。比「谁内存小」时请横向比，不要拿绝对值去对理论值。
3. **抖动**：本机同时会跑别的 agent / 构建 / 浏览器。脚本每组采 5 次取中位数，
   但 min/max 之间的差距本身就是噪声的度量。**要在干净机器上复现，请先关掉后台负载。**

---

## 机器与工具链（本次测量环境）

| 项 | 值 |
|---|---|
| CPU | AMD Ryzen 9 9950X（16 核 / 32 线程） |
| 内存 | 125.7 GB |
| OS | Windows（64 位） |
| clang / clang++ | 22.1.4，MSYS2 UCRT64，`D:\Program Files\MSYS\msys2-x64-current\ucrt64\bin\clang.exe` |
| Henosis | `target/debug/henosis.exe` 与 `target/release/henosis.exe`，均为基准运行时的最新构建 |

脚本会自动探测这些并写进每次的 `.md` 里，所以历史结果自带环境快照。

---

## 已知限制（如实记录，不用估算值掩盖）

1. **解释器的步数上限**：默认 `HENOSIS_STEP_LIMIT = 5,000,000`，n=1e6 起会直接报
   `执行步数超限（疑似死循环）`。基准脚本会把它显式放宽到 `200000000000` 再测，
   并在 CSV 备注里写明——否则「解释器跑不动」会被误读成性能问题，实际是保护机制。
2. **解释器 n=1e7 默认不记入正式表**（`-InterpreterMaxScale 1000000`）：两个 1e7 元素数组
   在解释器里每个元素是一个 48 字节的 `Value`，开销远超原生后端。
   为了让「跳过」不等于「不知道」，做了一次性抽测（**单次运行，非 5 次采样，只作数量级参考**）：

   | 变体 | n | 墙钟 | 峰值工作集 |
   |---|---|---|---|
   | interp-release | 10000000 | ≈ 16.8 s | ≈ 921.6 MB |
   | interp-debug | 10000000 | ≈ 69.6 s | ≈ 923.1 MB |

   要正式纳入采样表，用 `-InterpreterMaxScale 10000000` 重跑（5 次采样约需数分钟）；
   不开则 CSV 里记 `SKIP` 并写明理由，**不填估算值**。
3. **毫秒时钟**：三个 Henosis 后端只暴露 `DateTime.unixMillis()`（ms 精度），没有单调时钟。
   净耗时靠自校准重复次数摊平，仍是**毫秒级时钟的间接测量**；C++ 对照有纳秒精度。
   两边都按同一套「窗口 ≥ TargetMs」规则校准，但精度上限不对等，比较净耗时请留意。
4. **Henosis 后端不回收数组**：每次 `sieve` 都新分配两个数组，所以内存测量必须在单次版上做
   （脚本已经这样处理）。这也意味着长时间重复跑的原生程序在本语言里目前会持续涨内存。
5. **不测编译耗时**：`henosis build` 自身的耗时受机器负载影响大，且不是本评测的目标；
   只有编译阶段的日志留在 `.log` 里备查。
6. **LLVM 后端 + `clang -O0` 在 n ≥ 1e6 时栈溢出**（实测，非估算）：
   进程以 `0xC00000FD`（STACK_OVERFLOW）退出。IR 里 `sieve` 的 `%j.slot = alloca i64` 落在
   内层 `while` 所在的 `fi135` 基本块，而不是函数入口块——`clang -O0` 会把它降级成
   **每次迭代 `__chkstk` + `sub %rax,%rsp` 的动态栈分配**，循环 n 次就把栈耗尽。
   证据链：同一份 `.ll` 用 `-O1`/`-O2` 编译正常；链接时加 `-Wl,--stack,16777216` 也正常
   （8 MB 失败 / 16 MB 通过）。属于后端/编译器的栈帧问题，基准不替它伪造数字，
   因此 CSV 里 `llvm-opt0` 的 n=1e6 与 n=1e7 两行状态为 `FAILED`，备注写明退出码。

---

## 复现检查清单

- [ ] `target/debug/henosis.exe` 与 `target/release/henosis.exe` 是最新构建（否则先 `cargo build`）；
- [ ] clang / clang++ 在 `D:\Program Files\MSYS\msys2-x64-current\ucrt64\bin\`，或用 `HENOSIS_CC` / `HENOSIS_CXX` 指定；
- [ ] 关掉后台重负载（本机常驻别的 agent 与浏览器，会让 min/max 明显变宽）；
- [ ] `pwsh -NoProfile -File benchmark/run-bench.ps1`；
- [ ] 看退出码：0 = 闸门通过；1 = 一致性失败，先修再比。