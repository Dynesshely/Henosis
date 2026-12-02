# process

子进程与当前进程的环境：启动、等待、退出码、标准流。argv 是列表，不经过 shell。

## 入口

- 门面 `Process`：**内建，不需要 `import`**。`import` 的花括号点名写法（点 `@std/process` 的 `process` / `Command`）当前**不生效**——解析通过、运行期不产生绑定；直接用 `Process.run(...)` / `Process.get(...)`。
- 解释器里 `Process.run` 的形态是 `Process.run(program: Text, args: List<Text>)`（**不是** `Command` 记录）；`Command` 记录尚未落地，见「当前实现」。
- `Command` —— `program` / `args` / `env` / `cwd` / `stdin` / `stdout` / `stderr`。
- `Child` —— `pid`、三路流句柄、`wait()`、`kill()`。
- `Exit` —— `code`（Integer）/ `signal`（`process.signal?`，正常退出时为空）/ `stdout` / `stderr`。
- `ProcessError implements Error` —— 带 `kind`（`.notFound` / `.denied` / `.exited` / `.io`）与 `program`。
- 闭合选项集：`process.stdio`（`.inherit` / `.pipe` / `.discard`）、`process.signal`（`.term` / `.kill` / `.interrupt`）。
- 当前进程的入口：`process.env`、`process.cwd`、`process.args`（只读 `List<String>`）。

## 函数表

| 名称 | 签名 | 说明 |
|---|---|---|
| `run` | `process.run(cmd: Command) -> Result<Exit, ProcessError>` | 同步等完；stdout/stderr 默认 `.pipe` 并全量收进 `Exit` |
| `spawn` | `process.spawn(cmd: Command) -> Result<Child, ProcessError>` | 立即返回句柄，不等待 |
| `wait` | `c.wait() -> Result<Exit, ProcessError>` | 等待结束；可重复调用，返回同一结果 |
| `kill` | `c.kill(sig: process.signal = .term) -> Result<None, ProcessError>` | 只向直接子进程发信号，不波及进程组 |
| `write` | `c.write(text: String) -> Result<None, ProcessError>` | 写子进程 stdin；要求该路为 `.pipe` |
| `endInput` | `c.endInput() -> Result<None, ProcessError>` | 关闭 stdin，让子进程读到 EOF |
| `Process.get` | `Process.get(name: String) -> String?` | 读环境变量；缺席为 null，名字大小写按平台 |
| `Process.platform` | `Process.platform() -> String` | 运行时平台名：`windows` / `macos` / `linux` |
| `Process.architecture` | `Process.architecture() -> String` | 编译期常量：`x86_64` / `aarch64` 这类目标架构名 |
| `env.set` | `process.env.set(name: String, value: String?) -> None` | 传 null 即删除；只影响之后启动的子进程 |
| `env.all` | `process.env.all() -> Map<String, String>` | 当前环境快照，可遍历 |
| `cwd` | `process.cwd() -> Path` | 当前工作目录 |
| `chdir` | `process.chdir(path: Path) -> Result<None, ProcessError>` | 改变当前工作目录 |
| `exit` | `process.exit(code: Integer) -> None` | 立即结束当前进程，不执行 `transaction` 的回滚 |
| `ok` | `e.ok() -> Boolean` | 退出码为 0 且非信号终止 |

## 示例

```henosis
fn version(program: Text, args: List<Text>) -> Result<Integer, Error> {
    let exit = Process.run(program, args)?              // argv 列表，不经过 shell
    print(exit.stdout.trim())
    Ok(exit.code)                            // 声明了 Result，要自己包回 Ok
}

fn main() {
    switch version("cargo", ["--version"]) {
        Ok(0)    => print("exit ok")
        Ok(code) => print("exit {code}")
        Err(e)   => print(e.message())
    }

    let port = Process.get("PORT") ?? "8080"            // 缺席为 null，用 ?? 给缺省
    print("port {port}")

    Process.set("HENOSIS_DEMO", "1")         // 只影响之后启动的子进程
    print(Process.get("HENOSIS_DEMO"))

    // 环境里没有这个程序：Err 是常态路径，不是异常
    switch Process.run("definitely-not-a-program", []) {
        Ok(exit) => print("unexpected: {exit.code}")
        Err(e)   => print("spawn failed: {e.message()}")
    }

    print(Process.platform())
    print(Process.architecture())
}
```

## 当前实现（2026-12-02）

> 上半部分是 **API 承诺**；下面才是真正分派的名字。**示例只写实测能跑的形态。**
> 「三路」= 解释器 / C 后端 / LLVM 后端。

| 能力 | 状态 |
|---|---|
| `Process.get` / `platform` / `architecture` | ✅ **三路一致**；`get` 缺席返回 `null`，平台名 `windows` / `macos` / `linux` |
| `Process.run(program: Text, args: List<Text>)` | ✅ **仅解释器**；同步等完，返回 `Result<Exit, Error>`，`exit.code` / `exit.stdout` / `exit.stderr` 可读。C / LLVM 后端没有分派 |
| `Process.set` / `environment` / `args` / `exit` | ✅ **仅解释器**；`environment()` 返回环境快照 `Map<String, String>`，`args()` 是当前进程 argv |
| `import` 花括号点名 `@std/process` 的成员 | ❌ 运行期不产生绑定（`ImportBinding` 归 `DeclOnly`） |
| `Command` 记录（`program` / `args` / `env` / `cwd` / 三路 `stdio`） | ❌ open: 尚未落地；`Process.run` 目前只吃 `(program, args)` 两个位置参数 |
| `spawn` / `Child` / `wait` / `kill` / `write` / `endInput` | ❌ open: 三路都没有分派。异步子进程与三路流句柄未实现 |
| `Exit.ok()` | ❌ open: 未实现；用 `exit.code == 0` 判断 |
| `process.cwd()` / `process.chdir()` | ❌ open: 未实现；当前工作目录用 `Fs.currentDirectory()` 读 |
| `process.env.get` / `env.set` / `env.all`（`env.*` 命名空间写法） | ❌ open: 只有设计与文档。可执行名字是平铺的 `Process.get` / `set` / `environment` |

## 边界（不做什么）

- 不做 shell 解析：`Command` 只有 argv 列表，不认 `|`、`>`、引号与变量展开；需要 shell 语法就显式启动 `sh` / `cmd` 并把脚本作为参数传入。
- 不做守护与进程管理（重拉、看护、端口分配）—— 归 `extra/service`，否则退出码语义会被两层解释。
- 不做 PTY 与终端仿真 —— 归 `extra/pty`；`process` 只有三路字节流。
- 不做文件重定向（`< file`）—— 用 `fs.open` 得到 `File` 后挂到 `stdin` / `stdout`。
- 不做 `.env` 文件加载 —— 归 `extra/config`；`env` 只读写进程自身的环境表。
- 不解释退出码含义（`128+n`、`-1` 的约定）—— 由调用方或上层工具决定。

## 待定

- Windows 下 argv 引号与 `CreateProcess` 转义的统一规则。
- 子进程默认继承哪些句柄；`.inherit` 在无控制台宿主下的行为。
- 超时：`run` 是否需要内建 `timeout` 字段，还是由调用方 `kill` 组合。
- `env.set` 对已运行子进程的影响（当前：不影响，仅后续 `spawn` 生效）。
- **`process.env.*` 与 `process.*` 两套入口并存**：`env.get` / `env.set` / `env.all` 是
  环境变量的命名空间写法，`get` / `set` / `args` / `architecture` 是进程门面的平铺写法。
  解释器与两个原生后端真正实现的是平铺的那套（`Process.get/set/environment/args/platform/architecture`），
  `env.*` 只有设计与文档。两者该留哪一套、还是让 `env` 成为 `process` 下的只读视图，
  是 0012 之后未定的事；当前两行都写在表里，**不要**在两个名字之外再造第三个。
- **`cwd` / `chdir` 与后端的对应关系**：文档写 `process.cwd()`，两个原生后端与解释器
  实现的名字是 `Fs.currentDirectory`（见 [fs.md](fs.md) 的 `currentDirectory` 行）；
  `chdir` 三路都还没有实现。统一命名（`process.cwd` 还是 `fs.currentDirectory`）随 0012 复审。
- 模块门面名的写法：本文与 [fs.md](fs.md) 一致用**小写**门面（`process.run` / `fs.read`），
  而可执行代码里内建分派用的是 PascalCase（`Process.run` / `Fs.read`）。
  这是全库既有约定（0004 的命名规则只约束类型 PascalCase、方法 camelCase，没约束模块门面），
  在统一之前照着本文件的小写写法读，照着可执行名字写代码。
