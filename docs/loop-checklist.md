# 每轮循环的检查清单（lead 用）

> 这是 `docs/long-term-plan.md` 的执行手册。每派一轮任务、每收一轮结果，照着走。
> 依据是 2026-11-27~28 那轮的实际教训。

## 派发前

| 检查 | 为什么 |
|---|---|
| **写作用域是否重叠** | 两个 agent 改同一个文件必然互相覆盖。本轮 `tyunit` 失败后我接手时踩到过 |
| **前置是否就绪** | 闭包没 ADR 就实现 = 照着猜的语义写。ADR 0035/0036 就是这个前置 |
| **是否有可验证判据** | 「覆盖率 N/32」比「实现了 X」可靠 |
| 是否要先修基准 | 解释器是语义基准；它错了，照它对齐的新实现也错（F-1 实例） |

## 任务描述里必须写的

| 项 | 反例 |
|---|---|
| 目标文件范围 | 「不要碰 `ir_to_llvm.rs`」 |
| 参考实现的位置 | 「`llvm.rs:8005-8036` 可直接平移」 |
| 已知的坑 | 「形参 Ty 只在 function.params」 |
| 验收命令 | 「`--test ir_to_llvm_coverage` + `three-way.ps1`」 |
| **谁是对的** | ✗ 我写过「C 的 `1` 是正确」，实际解释器输出 `true` 才是基准 |
| 数据形状的断言 | ✗ 我写过「`lower` 存的 `quote` text 已剥壳」，实际是含外壳的整段 |

## 收结果时

| 检查 | 说明 |
|---|---|
| 独立复现它的声称 | 不看报告，自己跑一遍。本轮每次都这么做 |
| `git diff --cached --stat` 对规模 | 中途接手时尤其重要 |
| 它报的「遗留」要复核 | `closure-adr` 报的 6 条里，F-1 最要紧——已验证 |
| 它纠正我的话要当真 | `comptime-adr` 指出我方案里的能力矩阵写错了（`comptime` 两个原生后端都支持）；`metair` 指出我关于 `quote` text 形状的描述错了 |

**这一条已经出现两次以上**：我凭印象写的「数据形状」断言，两次都是错的。
对策：写任务描述时，凡是「X 是 Y 形状」这类断言，先去代码里看一眼再写，
或者明说「我印象中是 X，请以代码为准」。

## 报错位置不等于根因位置（今天出现 8 次）

2026-11-28 这一天里，我（和子智能体）对同一条缺陷的根因判断错了 8 次：

| # | 看到的 | 以为的根因 | 实际根因 |
|---|---|---|---|
| 1 | 两个原生后端都不支持 comptime | 缺实现 | 支持，我测的是裸表达式的边缘形态 |
| 2 | `print(make())` 输出 `{a: null}` | 返回值丢了载荷 | 载荷没丢，是打印回调选不出来 |
| 3 | `ir_to_llvm` 33/33 | 可以切默认 | 那是窄口径，真实 14/33 |
| 4 | 全局列表槽退化 `hi_int` | `slot_types` 推断失败 | `GlobalVar.ty` 留在 `Unknown` |
| 5 | `not 1` 报「条件类型不支持 i64」 | `not` 的实现问题 | `branch_flag` 缺 i64 分支 |
| 6 | `extend` 类方法解析不到字段 | `extend` 没登记 `field_refs` | `class C(let value)` 的头部字段不在 AST 子节点里 |
| 7 | `Stmt` 有 11 个变体 | 数错了 | 实际 13 个（漏了 `Break`/`Continue`） |
| 8 | `error().message` 缺 | 两条路径都缺 | LLVM 侧早有，只有 C 侧缺 |

**共同点：都是「从一个可见现象推断根因」，而现象与根因之间隔着至少一层。**

### 第 9、10 次：数错了（同一天）

| # | 我说 | 实际 | 怎么错的 |
|---|---|---|---|
| 9 | `src/` 的真依赖共 5 处 | **17 处** | 只 grep 了 `ir_to_c` 链，漏了 `llvm.rs` 的 12 处 |
| 10 | `#[ignore]` 共 30 条 | **24 条** | grep 的 `#\[ignore` 把文档正文里的文字提及也算进去了 |

**两次都是 grep 口径错，不是判断错。**

对策：

1. 数「真依赖」时，grep **整个 crate** 而不是一个文件或一条链；
2. 数「属性」时锚定行首（`^#\[ignore`），别把注释里的提及算进来；
3. **任何数字报出去之前，用第二种方法复核一次**。

### 对策

写任务描述、改代码之前，**先写探针把实际数据打出来**：

```rust
// 不要推断「MIR 里名字编码了没有」，直接打：
for f in &mir.functions { println!("{:?}", f.name); }
```

今天真正查清根因的几次，都是先打了探针：
`GlobalVar.ty`（探针打出 `Unknown` 才发现）、`is-odd`（探针打出原始名）、
`slot_kinds`（`cfour` 打出声明类型与运行期语义不符）。

## 用「看起来合理的信号」替代验证（今天出现三次）

`mapval` 在事故案例里点出一条很准的自我观察：

> 我把「空 stdout」当成了「还没执行到那里」，而真相是缓冲区丢了——
> 这和「把移出 `programs()` 当成清账」是同一类错误：**拿一个看起来合理的信号替代了验证**。

今天这个模式出现了三次：

| # | 信号 | 看起来合理 | 实际 |
|---|---|---|---|
| 1 | 全量 test 绿 | 代码没问题 | 24 条被 `#[ignore]` 跳过 |
| 2 | ignore 数 9 → 5 | 缺口减少了 | 其中 1 条是被移出 `programs()`（用例死了） |
| 3 | stdout 为空 | 早早就崩了 | stdio 缓冲随崩溃丢失 |

**共同结构**：把「可观测的信号」当成「状态的证明」，而信号的缺失/变化有别的解释。

### 对策

| 场景 | 要验证的 | 而不是看 |
|---|---|---|
| 测试套件是否可信 | `#[ignore]` 数 + `--ignored` 能跑 | 「全绿」 |
| ignore 是否真清了 | 那条测试 `--ignored` 跑起来是绿还是红 | 「属性数减少」 |
| 程序崩在哪 | 拆单语句 + 读退出码 | stdout 内容 |

**通用规则：任何「数字变好了」都要问一句——它是真的变好了，还是只是不再被观测了？**

## 三个反复出现的缺陷类型

### 1. 同一逻辑抄多份，每份各自漏一点

实例：名字统计在 `cbackend.rs` 与 `llvm.rs` 各一份，都漏了「调用实参包在 `Param` 里」。
**对策**：发现第二份实现就合并（`lower::names_used_in_functions`）。

### 2. 兜底成默认值

实例：`promote()` 返回原值、`slot_ir_type()` 兜底 `i64`、extend 被丢后接口默认方法顶包。
**对策**：说不清就 `Err` / `None`，不猜。

### 3. 只在默认优化级别下验证

实例：布尔槽写 4 读 8，`-O2` 靠常量折叠碰巧对。
**对策**：`-O0` 测试已是常设（`ir_to_llvm_runs_match_c_backend_without_optimization`）。

## 判据必须用「最宽的测试集」，不能用最窄的那个

2026-11-28 我差点用窄口径给自己一个虚假的完成信号：

| 我看到 | 我推出的结论 | 实际 |
|---|---|---|
| `ir_to_llvm_coverage` 33/33 | 「新路径全覆盖了，可以切默认」 | 那只是 `examples/runnable` 的 33 个 |

切成默认后 `native_parity` 只有 **14 / 33** —— 19 个用例红。主分支从全绿掉到带 19 红。

**两个测试集覆盖的构造不同**：

| 测试集 | 覆盖面 |
|---|---|
| `examples/runnable`（33） | 语言特性演示，每个文件一个主题 |
| `native_parity`（33） | 边界构造：裸 `return`、`Partition`、`Literal(Null)`、字符串 `switch`、`DateTime.fromUnix`… |

新路径在窄集上 33/33、在宽集上 14/33。**窄集的绿灯说明不了什么。**

**规则**：判断「某条路径能不能接管」时，用**所有**测试集的最差那个数，
而不是挑一个好看的。具体到本项目：

```
native_parity 全员绿  +  ir_to_llvm_coverage 全绿  +  three-way.ps1 全绿
```

三条同时绿，才算「可以切默认」。少一条都不算。

## 判据必须用「解释器」而不是「另一个后端」

这是本轮最重要的一条。两个原生后端可以一起错——
`print(1 < 2)` 三路都是 `true`，`let a = 1 < 2; print(a)` 只有解释器对。

`scripts/three-way.ps1` 就是为此写的：**以解释器为基准报差异**。

## 并行 agent 的提交纪律（**本轮出过一次事故**）

2026-11-28：`rt-extract` 用宽范围 `git add` 提交时，把 `resolvefix` 正在改的三个文件
（`check.rs` / `lsp.rs` / `symbols.rs`）一并提交进了它自己那条 `cbackend` 重构提交里。

**没有丢工作**（内容是对的），但提交归属错了、历史难读。

这是 `AGENTS.md` §一 明令禁止的情况。派发时必须把这条写进任务描述：

> **禁止 `git add -A` / `git add .` / `git add crates/` / `git commit -a`。**
> 只能 `git add <你自己的确切文件路径>`，提交前用 `git diff --cached --name-status` 核对。

而且要注意：即使 `git add <单个路径>` 也不安全——如果那个文件上有别人的未提交 hunk，
一样会被带走。**多个 agent 并行时，写作用域不重叠是最根本的防护**；
一旦重叠，就必须用 `git add -p` 逐 hunk 挑。

### 最严重的一条：`git commit --amend` / `git reset` 在多 agent 下会吞掉别人的提交

2026-11-28 下午，`reflog` 实证的事故：

```
ba0534c  commit: refactor(rt): native 模块判定抽到 henosis::rt   ← A 的提交
54fb496  commit (amend): fix(lower): ...                          ← B amend 掉了它
feda033  reset: moving to HEAD~1                                  ← B 再 reset
feda033  commit: fix(lower): ...                                  ← B 重提交
2986d3a  commit (amend): fix(lower): ...                          ← B 又 amend
6f20c80  commit: refactor(rt): ...                                ← A 重新提交
```

**A 的提交一度从历史上消失。它靠「改动还在索引里」才重新提交回来——那是运气，不是设计。**

为什么致命：`--amend` 替换的是**当前 HEAD**，而多 agent 并行时 HEAD 可能不是你刚提交的那个。
**amend 别人的提交 = 用你的内容覆盖它的历史位置。**

**硬规则**：

| 禁止 | 原因 |
|---|---|
| `git commit --amend` | 覆盖 HEAD，而 HEAD 不一定是你提交的 |
| `git reset` | 移动分支指针，会把别人的提交甩掉 |
| `git rebase` | 重写历史 |

**唯一允许的提交方式**：`git commit <确切路径> -m "..."`，每次都**新增**提交。
要改已提交的内容？**再提交一个修正提交**，不要 amend。

提交前加一步：`git log -1 --format="%h %s"` —— 确认 HEAD 是不是你自己的。

### 更隐蔽的一条：`git commit -m` 提交的是**整个暂存区**

同一天我自己又犯了一次：只 `git add docs/loop-checklist.md`，然后 `git commit -m`，
结果把另一个 agent 早已 `git add` 进暂存区的三个源文件一起提交了。

**`git add` 只是往暂存区加，`git commit` 提交的是暂存区里的全部内容。**
别人的 `git add` 你看不见（除非主动查），所以「我只 add 了自己的文件」这个推理不成立。

**并行工作时的安全写法**：

```powershell
git commit <确切路径> -m "..."   # 带路径的 commit，只提交指定路径
```

或者提交前先看 `git diff --cached --name-status`，确认暂存区里只有自己的文件。
**养成习惯：每次 commit 前查一次暂存区，不只查 `--stat`。**

## 提交前四件

```powershell
git diff --cached --name-status      # 只有自己的文件
pwsh -NoProfile -File .\scripts\cargo.ps1 test
.\target\debug\henosis.exe format --check examples
.\target\debug\henosis.exe lint examples\runnable
```

再加两条本仓库特有的：
- `three-way.ps1` 必须三路一致；
- `llvm-diff.ps1` 必须「不同 0」。
