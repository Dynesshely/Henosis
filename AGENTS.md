# AGENTS.md — 本仓库的协作约定

> 面向在本仓库工作的所有 agent / 会话。**这些是硬性约定，不是建议。**
> 与用户在该会话里的临时指令冲突时，先执行用户指令；其余情况一律按本文执行。

## 一、多会话并行：只提交自己的改动

本仓库经常有**多个会话同时在同一个工作树上工作**（用户会并行开多个 agent）。
这意味着：`git status` 里看到的改动**不一定是你自己的**。

### 一句话

> **提交前先看 `git diff --cached --stat`：规模对不上，就说明混进了别人的工作。**

### 硬性规则

1. **只提交自己产生的改动。** 不要提交你没写过的文件或 hunk。
2. **禁止 `git add -A` / `git add .` / `git commit -a`。** 这些会把别人的工作一起打包。
3. **`git add <路径>` 也不等于「提交我的改动」。**
   它暂存的是该路径的**当前文件状态**——如果该文件上有别人未提交的 hunk，会被一并提交。
4. **提交前必须核对暂存区**，见下文第二节。
5. **不要 checkout / restore / reset 别人正在改的文件**，即使你觉得它们「应该」是某个样子。

### 为什么（真实事故）

2026-11-23，一个会话为了改 `crates/henosis/src/lsp.rs` 的 3 行头注释，执行了：

```powershell
git add crates/henosis/src/lsp.rs
git commit -m "docs(lsp): ..."
```

结果提交的 diff 是 **176 insertions / 49 deletions** —— 把另一个会话尚未提交的 173 行工作一起提交了。
该会话随后 `reset --mixed` 再 `checkout --` 试图「恢复干净」，**直接丢弃了那 173 行**。
最后靠 `git checkout <commit> -- <path>` 才救回来。

完整复盘：`.meta/special/incidents/2026-11-23-henosis-committed-other-session-work.md`（工作区根目录的 `.meta/`）。

## 二、提交前必须做的核对

### 1. 看暂存区到底有什么

```powershell
git diff --cached --stat
```

**判断标准**：改动规模要与你的实际工作相符。

| 观察 | 含义 |
|---|---|
| 我只改了 3 行，stat 显示上百行 | 该文件上有别人的工作，**停下来** |
| 出现了我没碰过的文件 | 别人刚写的，**撤出暂存区** |
| 规模相符 | 可以提交 |

### 2. 逐块确认（推荐）

```powershell
git add -p crates/henosis/src/lsp.rs   # 逐 hunk 挑选，只接受自己的
```

### 3. 只暂存自己明确写过的文件

```powershell
git add crates/henosis/src/cbackend.rs docs/decisions/0016-c-backend.md
```

这是**当前唯一可接受的做法**：显式列出路径，且提交前用 `git diff --cached --stat` 复核。
路径里若含别人未提交的 hunk，仍需改用 `git add -p`。

## 三、误提交了怎么办

**顺序很重要，别跳步。**

| 步骤 | 命令 | 注意 |
|---|---|---|
| 1. 撤回提交但保留工作区 | `git reset --soft HEAD~1` | **不要**用 `--mixed` / `--hard` |
| 2. 把别人的文件撤出暂存区 | `git restore --staged <path>` | 文件内容仍在工作区 |
| 3. 只提交自己的 | `git commit -m ...` | 数量要对得上 |

### 常见误区

- ❌ `git reset --mixed HEAD~1` —— 会把别人的工作从暂存区也拿掉，后续极易误删。
- ❌ `git checkout -- <path>` —— **直接丢弃工作区内容**，别人未提交的工作就没了。
- ❌ `git show <commit>:<path> > <path>` —— PowerShell 的 `>` 会按 UTF-16LE 写，实测能写出 **0 字节文件**。
- ✅ `git checkout <commit> -- <path>` —— 二进制安全，恢复文件的正确方式。

## 四、不要碰的共享资源

| 资源 | 约定 |
|---|---|
| 别人的未提交改动 | 不 add、不 commit、不 checkout、不 restore |
| 别人正在编辑的源文件 | 改之前先看 `git status` 是否是 `M`；是则**不要动** |
| `editors/` 与 VS Code 扩展 | 由扩展仓库的维护者负责，不在本仓库讨论 |
| 远端 | **不要 push**。推不推、什么时候推，由仓库所有者决定 |

## 五、构建与测试

直接用默认的 `target/`：

```powershell
pwsh -NoProfile -File .\scripts\cargo.ps1 test
.\target\debug\henosis.exe format --check examples
```

- 早前有过「另一个会话的进程占用 `henosis.exe` 导致链接失败」的问题，现在已消失；
  `target-isolated/` 之类的隔离目录**不再需要**（仍留在 `.gitignore` 里，出现也不影响）。
- 如果再次遇到 `failed to remove file ...henosis.exe` / `os error 5`：先确认占用者的 PID 与可执行文件路径，
  **是本仓库的测试进程**才可终止；不确定就换个 `CARGO_TARGET_DIR`，不要去杀别人的进程。
- **改用 `CARGO_TARGET_DIR` 时要注意**：`tests/ir_to_llvm_coverage.rs` 里有几条测试会链接内嵌的
  `henosis-rt` 静态库，而那个库是按构建目录生成的。换了隔离目录后，用到原生运行时的用例
  （`16-regex-json` / `17-time` / `19-raw-strings`）会因「内嵌原生运行时不可用」而失败。
  **这不是代码问题**——用默认 `target/` 跑就全绿。真要隔离，先跑一次默认目录让 RT 生成出来。
## 六、提交本身

| 项 | 约定 |
|---|---|
| 签名 | 必须 GPG 签名，**不得** `--no-gpg-sign` 或改配置绕过；弹 pinentry 是正常路径 |
| 信息语言 | 简体中文；首行 `type(scope): 摘要` |
| type | `feat` / `fix` / `docs` / `test` / `chore` / `refactor` |
| 推送 | **不主动 push**，等仓库所有者决定 |

## 七、提交前自检清单

```powershell
# 1. 只看自己的文件进了暂存区，且规模相符
git diff --cached --name-status
git diff --cached --stat

# 2. 测试全绿
pwsh -NoProfile -File .\scripts\cargo.ps1 test

# 3. 格式化 0 违规
.\target\debug\henosis.exe format --check examples

# 4. lint **0 个 Error**（Warning 允许，见下）
.\target\debug\henosis.exe lint examples\runnable
```

四条全过再提交。任一条不确定，就先别提交，把情况报告给用户。

### 关于 lint 的 Warning

基线是 **0 Error + 3 Warning**（2026-12-04 起）。那 3 条来自
`comptime/cache-shared`（ADR 0036 D4），命中：

- `examples/runnable/27-metaprogramming.henosis:11`
- `examples/runnable/39-comptime-statement.henosis:7` 与 `:33`

这三个示例的 intent **就是**演示「同一个 `comptime` 只求值一次」，而那是 D4 陷阱
本身——要演示它就必须有可观察的副作用，就必须引用外层 `var`。所以警告是对的，
**不要把示例改掉来消警告**（那就删掉了教学点），也不要因此削规则。

`lint` 的退出码只看 Error（`main.rs:383`），所以这 3 条不阻断任何流程。

## 八、文档的单一事实源

| 想知道 | 看 |
|---|---|
| 做到哪、还剩什么、下一步 | [`docs/roadmap.md`](docs/roadmap.md) |
| 架构、管线、命令 | [`docs/architecture.md`](docs/architecture.md) |
| 语法为什么这样 | [`docs/decisions/`](docs/decisions/) |
| 还没定的事 | [`docs/open-questions.md`](docs/open-questions.md) |
| 工程方法 | [`docs/engineering-notes.md`](docs/engineering-notes.md) |

**不要新建平行的事实源。**现状变更请更新上述文档，而不是写进下一次对话。

标准库文档是**生成物的上游**：改了 `docs/stdlib/**/*.md` 必须重新生成：

```powershell
pwsh -NoProfile -File .\scripts\gen-stdlib-members.ps1
```

## 九、构建产物不要落在仓库根目录

`henosis build <file>` 不带 `--out` 时会在 **当前目录**生成 `.c` / `.exe`。仓库根目录出现 `01-hello.c`、`main.c`、`sw3.c` 之类就是踩了这个。

```powershell
.\target\debug\henosis.exe build examples\runnable\10-classes.henosis --out target\demo.exe
```

**一律显式给 `--out`，且落在 `target*/` 下。**

## 语法变更的工具链同步（硬性）

**任何语法上的变更，必须立刻同步到 LSP、智能补全、Linter、Formatter 上。**

"改完解析器就算完"是不允许的：语法是编辑器体验的唯一来源，解析器接受而 LSP 不认，等于让用户对着红波浪线写正确的代码。

同步清单（缺一不可）：

| 组件 | 位置 | 同步什么 |
|---|---|---|
| LSP | `src/lsp.rs` | 语义高亮、符号大纲、格式化能力、诊断范围 |
| 智能补全 | `src/completion.rs` | 新关键字、新上下文、新成员 |
| Linter | `src/lint.rs` | 新语法的误用检测与命名规则 |
| Formatter | `src/fmt.rs` | 新语法的空格/换行/缩进规则 |

而且这些能力**全部内建在 `henosis` 可执行文件里**（`henosis lsp` / `henosis format` / `henosis lint`，无独立进程或外部工具依赖）：

> `henosis.exe` 一更新，编辑器就立刻能用上最新的补全、Linter、Formatter。

推论：

- 不允许把 LSP 能力做成单独的可执行文件或 npm 包里的第二套实现；
- 不允许编辑器侧复制一份语法规则（那必然与解析器漂移）；
- 客户端（VS Code 扩展）只做绑定层：启动进程、说 JSON-RPC、渲染结果。
- 新增语法时，若 LSP/补全/Linter/Formatter 任一处未同步，视为**该语法变更未完成**。

