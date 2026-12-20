# 0032 — 包管理与构建系统：构建单位、清单、依赖与 `@std` 的形态

- 状态：设计已定；**P1 已落地**（落地记录见 §8；设计时的现状与差距见 §1）；**2026-12-21：本地 path 包 + `henosis new` 已落地（§9.1，issue #25）**；完整 P2 仍在后面
- 日期：2026-11-25（P1 落地记录：2026-11-26）

> **历史注记（2026-12-04 补注）**：本文写于 2026-11-25。文中 `cbackend.rs` / `llvm.rs` 的行号
> 引用已在 `fbb2e99` **失效**（两个文件整体删除，`tests/cbackend.rs` / `tests/llvm.rs` 同批删除）；
> 现行实现是 `lower.rs` → `ir.rs` → `ir_to_c.rs` / `ir_to_llvm.rs`。结论不受影响，行号别照着用。

本文裁决四件互相咬合的事：**构建的最小单位**、**清单长什么样**、**依赖怎么表达**、**标准库以什么形态被 import**。

它接手了三份文档留下的空位：

| 空位 | 出处 | 本文怎么接 |
|---|---|---|
| 「包管理与构建系统（另行设计）」 | [0002](0002-tech-stack.md):14、:28、[0003](0003-core-model.md):92 | §3 D1–D3、§4 分阶段 |
| 「包管理（远期，本版不实现）」的一段意图 | [0021](0021-module-system.md):113-125 | §3 D4 落成可执行的命名空间规则 |
| `henosis.toml` 的 `[dependencies]` / `[build]` 预留段 | [0029](0029-toolchain-config.md):61-65 | §3 D2、D6 |

不取代 [0020](0020-cross-file-compilation.md)：**依赖图 + 拓扑序拼接仍是 P1 的实现基础**，本文只是在它上面补"图从哪来、根在哪、产物去哪"。

---

## 1. 现状：约定 vs 实测（2026-11-25）

### 1.1 探针方法

只读实测：用 `target/debug/henosis.exe`（`henosis 0.0.1`，2026-11-25 14:25 构建）跑下列命令，探针文件放在工作区 `.meta/dynesshely/henosis/probes/`（`g01`–`g22`，不进仓库，与 [0030](0030-net-api.md):14 同一做法）。

每条结论后面都跟**原始输出摘录**。凡是"看起来能跑"的地方都跑了 `run` 与 `build` 两条路，因为这三条路今天并不等价（§1.3-2）。

探针里有两条是刻意构造的反例：`HENOSIS_LIB` 指向的假 lib（证明 `@std/net` 加载不到的**真实原因**），以及把 lib 放进/放出入口目录树（证明命名空间校验的**两种失效方式**）。

### 1.2 差距表

| 项 | 文档/约定的承诺 | 实测 | 证据 |
|---|---|---|---|
| 构建单位 | 0002:14「推迟」；实际只有"一个文件" | `build`/`run` 只收文件；传目录直接读失败 | g21a/g21b：`读取失败 …\examples\modules: 拒绝访问。 (os error 5)` |
| 多文件编译能跑 | 0020:8-24「已落地」 | **真能跑**：C 与 LLVM 后端都把依赖图 join 后编译，输出正确 | g00/g02：`lib 根: …\examples\modules` / `demo.math -> …\demo\math.henosis`；`build --emit-llvm` 后 exe 输出 `5`、`16` |
| 多文件**执行** | 0020:19「解释器 `eval::run_modules`」 | **解释器不调 `main`**：两文件 + `fn main()` → 空输出、退出码 0（静默"成功"）；单文件则正常 | g11a `in main` / g11b（无输出，`exit=0`）/ g11c 同一入口 build 后 `in main with import` |
| 跨文件测试 | 0021、0018 未区分 | `test` 逐文件独立解释，import 不生效 | g15c：`FAIL t3.henosis / imported add —— 第 4 行: 未定义的变量 a` |
| `henosis.toml` 被编译器读取 | 0029:20-56（查找、`[toolchain]`、`[project].entry`） | **编译器完全不读**：`crates/henosis/src/*.rs` 里没有 `henosis.toml` 这个字符串；只有 VS Code 扩展读（`editors/vscode/src/toolchain.ts`） | g13a–g13d：清单存在、`executable` 指向不存在、甚至清单语法坏掉，`build` 行为**完全不变**，且 `build` 无文件参数时只打 usage |
| `[project].entry` | 0029:46-56 | 死配置：没有任何命令会用它 | g13a |
| `[dependencies]` | 0029:65（预留，忽略不报错） | 不存在；也不存在任何依赖获取 | — |
| `@std/net` 可 import | `docs/stdlib/std/net.md:10`、0030:40/415 | `找不到模块 @std/net（查找 …\probes\std/net.henosis）` | g03/g04/g05/g06 |
| `@std/*` 的实际解析 | 0008:11-13：`@a/b/c` → `<lib>/a/b/c.henosis` | 正确，但 **lib 根按"导入者目录"重算**（`modules.rs:298`），所以默认永远指向源码旁边的 `std/` | g03：`lib 根: …\probes` |
| 缺失 std 模块的诊断 | 0008:25「`@std/`/`@extra/` 缺失记为 warning」 | 实现里是**硬错误**（`load_graph` 直接失败），且文案把磁盘布局 `std/net.henosis` 漏给用户 | g22a |
| 标准库可零 import 使用 | 0009/0012 的"内建分派" | **成立**：`Math.abs(-7)`、`[1,2,3].map(x => x*2)`、`"abc".count(.inGrapheme)`、`Integer.parse("42")` 零 import 可用 | g15a：`7` / `[2, 4, 6]` / `3` / `Ok(42)` |
| `henosis new` / `init` | 多处提到"项目根" | 都不存在 | g21c：`未知子命令: new` |
| 构建产物位置 | 无约定 | `--out` 只挪 exe；`.c` / `.ll` 仍写到**源码目录** | g02：`（C 源码 …\examples\modules\main.c）` |
| `henosis check` 的解析范围 | 与 `lint` 并列 | `check` **不解析 import**（缺失模块也退出 0），`lint` 才报 `module-not-found`；两者都不查函数体内的未定义调用 | g22c/g22d：`check-exit=0` vs `lint-exit=1` |
| `@std` 下的模块名 | 0030 / `net.md` 用 `@std/net` | `completion.rs:97-109` 另有一份 `@std` 顶层段清单（`cli/collections/core/data/db/log/random/term/text/web`），**与 `docs/stdlib` 的 `std/net`、`std/fs` 互相冲突** | `completion.rs:97-109` vs `completion.rs:113-135` |

### 1.3 这些差距的性质

三类，**不要混为一谈**：

1. **根本没有这一层**：构建单位、清单消费、依赖、锁、`new`。这些不是 bug，是 0002:14 主动推迟后留下的空洞。
2. **能跑但三条路不一致**（最危险的一类，因为它"看着是绿的"）：
   - 多文件 + `fn main()`：解释器 **不执行**、退出码 0；`build` 出的 exe 执行。（`eval.rs:395-438` 的 `run_modules` 没有 `run_entry_main()`，而单文件的 `run` 在 `eval.rs:480` 调了）
   - `check` 不解析 import、`lint` 解析：同一个文件两条命令两个答案。
   - 依赖模块顶层语句：0020:43 已知（解释器不跑、编译进去了）。
3. **机制在、位置没定**：`@std/net` 不是"编译器不支持 `@` 模块"，而是**没有任何人把文件放进那个目录**。把 `std/net.henosis` 放到 `<exe>/../lib/` 下，import 立刻成功：

```text
===== g16c: 安装形态 <exe>/../lib（SDK 布局） =====
lib 根: D:\…\Henosis\target\debug\../lib
  @std/net -> D:\…\Henosis\target\debug/../lib\std/net.henosis
from SDK lib
run-exit=0
```

这条决定了 §3 D5 的写法：**问题不是"要不要支持模块文件"，而是"std 该不该变成模块文件"。**

---

## 2. 前置依赖（实测，决定 P1/P2 能走到哪）

| # | 依赖 | 实测现象 | 对本文的影响 |
|---|---|---|---|
| B1 | `run_modules` 必须调 `main` | 两文件 + `fn main()` → 空输出、`exit=0`（g11b）；单文件正常（g11a） | 「包」一旦多文件，解释器路径就**静默不执行**。P1 必须修，否则"能构建"是假的 |
| B2 | `import … as 别名` 的成员访问 | `import ./helper as h` + `h.add(1,2)` → `未定义的变量 h`；C 后端 `未知的静态方法 h.add`（g18a） | 0021:71 承诺的 `h.name` **未实现**。没有它就没有包级命名空间隔离 |
| B3 | `using 命名空间` | `using demo.helper` + `add(5,6)` → `未定义的函数 add`（g18c） | 0021:70 承诺的 `using` 未实现；P1 的包只能用 `import <mod> [show …]` + 裸名字 |
| B4 | `@` 的 lib 根 | 按**导入者目录**重算（`modules.rs:298`），不是按项目/包根 | 项目树内的第三方包被命名空间校验拒绝（g16a）；树外的包又完全跳过校验（g08a/g16c）——两个极端都不对 |
| B5 | 命名空间 = 路径 的校验根 | 相对**入口文件所在目录**（`modules.rs:262-282`）；lib 在树外时 `expected=None` → 校验被静默跳过 | 包内 `namespace` 无法校验，冲突无从检测 |
| B6 | 扁平顶层命名空间 | 两个包都导出 `twice()`，裸名字调用 → `二义重载：实参类型 (Integer) 同时匹配 twice(Integer)、twice(Integer)`（g19a），C 后端同一条错 | 单版本解析 + 限定导入是硬需求，不是品味 |
| B7 | 内建 std 与模块同名 | lib 里 `fn fetch(url) -> String` 导入后，`fetch("x")` 输出 `MINE: x`（g20a）；不导入时才是内建 `Err(NetError { kind: protocol, … "fetch 需要 Request 记录" })`（g20b） | std 若落成文件，**用户默认就能覆盖 std**，且没有任何优先级规则 |
| B8 | `test` 走依赖图 | 含 import 的测试文件 → `未定义的变量 a`（g15c） | 包级测试不可用 |
| B9 | 点分命名空间的解析根 | 从 `src/app/models/user.henosis` 出发 `import app.util` → 查 `src/app/models/app/util.henosis`（g12b）→ 失败 | 任何超过一层的项目今天都会碎；根必须是显式的 |

**B1/B7 是本文最在意的两条**：一条让"多文件"在解释器上静默失效，一条让"std 落成文件"变成"用户可覆盖 std"。

---

## 3. 决定

| 编号 | 一句话决定 |
|---|---|
| D1 | 构建单位是**包**：一份 `henosis.toml` + 一棵源码树；单文件仍合法（无清单即匿名包） |
| D2 | 清单就是 `henosis.toml`，扩展 `[project]` / `[build]` / `[dependencies]`；不新造文件 |
| D3 | 只做源码依赖；版本「精确或区间」，不用 `^`/`~`；**单版本解析**；锁 + 缓存 + 离线优先 |
| D4 | `@core`/`@std`/`@extra` 保留，第三方 `@<owner>/<pkg>`；冲突检测三层 |
| D5 | `core`/`std` **继续内建分派**，`@std/*` 是编译期模块表（不是磁盘文件）；`extra` 走包 |
| D6 | `build`/`run`/`test` 接受目录或无参；清单给默认、CLI 覆盖；`[toolchain]` 与构建解耦 |
| D7 | 包管理是纯前端，但**内建进 `henosis` 可执行文件**，不做第二个进程 |

### D1 — 构建单位是「包」：一份清单 + 一棵源码树

**决定**：构建的最小单位是**包（package）**——含 `henosis.toml` 的目录树的根，加上清单里 `[project].source` 指定的源码根。

- 从入口文件所在目录**向上取最近的 `henosis.toml`**，其目录即包根（沿用 [0029](0029-toolchain-config.md):20 已定的查找规则，不另造）。
- 源码根默认 = 入口文件所在目录（**与今天逐字节等价**），显式写 `source` 时按清单目录解析。
- 没有清单时退化为"匿名包"：包根 = 源码根 = 入口文件目录，行为与今天一致，22 个示例不用改。

**为什么不是"单文件"**：因为 0021:41 把命名空间钉在**路径**上，路径必须相对于某个根，而今天这个根是"入口文件所在目录"（`modules.rs:298` 的 `Resolver::new(path.parent())`）。于是 `src/app/models/user.henosis` 里的 `import app.util` 去查 `src/app/models/app/util.henosis`（B9，实测 g12b）。**任何超过一层的项目今天都会碎**——这不是自由度，是缺一个根。

**为什么不是"多文件（一组文件）"**：一组文件没有名字。锁文件放哪、依赖挂谁、产物叫什么、`@` 的 lib 根取谁——全都没有宿主。B4 就是这个症状：lib 根跟着**导入者**走，同一个 `@std/x` 在不同文件里有不同答案。

**一个包一个根，这条根同时是**：命名空间的根、`@` 的根、产物的根、锁文件的落点、诊断里"这是哪个包"的身份。四个根今天各是各的，这才是包管理真正的起点。

### D2 — 清单就是 `henosis.toml`，不新造文件

**决定**：不引入 `Henosis.package.toml` / `package.henosis` / `Pkgfile`。扩展 [0029](0029-toolchain-config.md) 已定义的文件：

```toml
[project]
name = "app"                     # 包名；被依赖时必需，P1 可省
version = "0.1.0"                # SemVer；被依赖时必需，P1 可省
entry = "src/main.henosis"       # 入口，相对清单
source = "src"                   # 源码根；省略 = 入口文件所在目录

[build]
out = "target"                   # 产物目录；省略 = "target"
opt = 2                          # 0..3；CLI --opt= 覆盖
backend = "c"                    # "c" | "llvm"；CLI --emit-llvm 覆盖

[dependencies]
util = "1.2.3"                   # 字符串形式：无 owner，走默认源（P2）

[dependencies.bar]               # 表形式：有 owner 时必须写子表
owner = "acme"
git = "https://…/bar.git"
tag = "v1.0.0"

[dependencies.local]
owner = "me"
path = "../local"
```

规则：

| 键 | 必需 | 缺省 | 说明 |
|---|---|---|---|
| `[project].name` | 被依赖时 | 入口文件 stem | 字符集 `[a-z0-9][a-z0-9-]*[a-z0-9]`；它就是 `@<owner>/<name>` 的第二段 |
| `[project].version` | 被依赖时 | 无 | SemVer 2.0.0 字面量；**不参与解析**（单版本解析靠锁，见 D3） |
| `[project].entry` | 否 | 命令行给的路径 | 0029:46-56 已定，今天**没人读**（g13a） |
| `[project].source` | 否 | 入口文件目录 | 命名空间的根；写错 = 一堆命名空间报错，所以给默认值而不是猜 |
| `[build].out` | 否 | `target` | 相对清单目录；**所有**产物落这里，包括 `.c` / `.ll` |
| `[dependencies].<name>` | — | — | 字符串 = 默认源的版本约束；子表 = `owner` + `version`/`git`/`tag`/`rev`/`path` 之一。**依赖名不能含 `/`**，owner 是独立字段（见下） |

**为什么不是新文件**（决定性，按顺序）：

1. 0029 已经把这份 TOML 定义为**项目配置**，用户已经在写它。再开一份 = 项目有两个身份文件，第一个问题就是"哪个说了算"，与 0029:23「一份项目一个清单，不做多文件合并」正面冲突。
2. 扩展侧已有解析器与错误契约（`editors/vscode/src/toml.ts:1-19` 的语法子集、`toolchain.ts:46-53` 的已知键表）。新文件要把"带行号、语法错不回退"这套重写一遍。
3. 依赖是**项目**的属性，不是"另一个东西"的属性。分成两份之后，`[project].entry` 与 `[dependencies]` 分居两地，而它们回答的是同一个问题："这个包是什么、由什么构成"。

**兼容性约束**（实现时必须遵守）：清单必须落在 `toml.ts` 支持的子集里——段名可点分（`TABLE_NAME` 允许，`toml.ts:52`），但**不支持点分键 `a.b = 1`、数组表 `[[...]]`、以及带引号的键**（`toml.ts:14-15`、`toml.ts:279-283`）。

其中「带引号的键不受支持」这一条**直接决定了依赖声明的形状**：

- `"acme/bar" = …` 这种带引号的键**解析不了**——所以 `/` 不能出现在依赖名里；
- 于是包标识拆成两段：**键 = 包名，`owner` = 组织**。这正是把 `@<owner>/<pkg>` 拆成两个字段，而不是一个带斜杠的字符串。

`henosis.lock` 由 `henosis` 独占，扩展不读它，因此可以用 `[[package]]`。

### D3 — 依赖只有源码依赖；版本「精确或区间」；单版本解析

**决定 1：只做源码依赖，二进制包不做。** 理由不是"以后可能做"，而是三条前置全部不成立：

| 前置 | 现状 | 出处 |
|---|---|---|
| 稳定的模块 ABI | 只承诺 C ABI | [0002](0002-tech-stack.md):74（OPEN-11） |
| 模块分发格式 | `ABI-02` OPEN、`ABI-01`/`ABI-03` DEFERRED | [open-questions](../open-questions.md):79-81 |
| 平台矩阵 | 未锁定 | [0002](0002-tech-stack.md):76（OPEN-13） |

而且**没有现实压力**：0002:46 规定 `extra` 层"随 SDK 捆绑、版本可独立提升"——需要预编译的那一层本来就不走包管理。包管理服务的是"用户之间共享源码"。

**决定 2：版本约束语法只有两种写法。**

```toml
util = "1.2.3"                  # 精确：就是 1.2.3
util = ">=1.2.0, <2.0.0"        # 区间：逗号分隔，全部满足
```

**不使用 `^` / `~`。** `^0.3.1` 的"0.x 特例"是这一行里最容易误解的一个字符，而本项目的既有风格是把选择写显式（0008:15 拒绝裸模块名、0029:44 拒绝工具链合并、0029:23 拒绝配置合并）。区间一行就够，且可审计。

**决定 3：单版本解析。** 同一个 `@<owner>/<pkg>` 在整个依赖图里**只能有一个版本**；两个不交叠的区间 → 报错，列出两条依赖路径。

理由不是偏好，是命名空间的直接后果：**import 写的是 `@acme/bar`，不带版本**（0021:123 就是这个形态）。名字里没有版本位，两个版本就无法区分。要支持多版本共存，得先让 import 能写版本（`@acme/bar@1.2`），那会把版本号带进语言语法——在 edition 机制（OPEN-16）定下来之前不做。

**决定 4：锁文件 + 缓存 + 离线优先。**

```toml
# henosis.lock —— 由 henosis 生成，不要手改
version = 1

[[package]]
name = "acme/bar"
version = "1.2.0"
source = "git+https://…/bar.git#<rev>"
sha256 = "…"
dependencies = ["util"]
```

- 缓存目录 `$HENOSIS_HOME/cache`（默认 `%LOCALAPPDATA%\henosis\cache` / `~/.cache/henosis`），按 `sha256` 寻址。
- `--offline`：不发网络请求，缺什么就报什么（列出包名 + 缺少的摘要）。
- `--locked`：锁与清单不一致时**报错**，不改锁。改锁只能 `--update-lock`。
- **默认行为是"干净构建必须能离线复现"**：先试缓存，命中即不联网。
- 获取 git 依赖允许调用系统 `git`（缓存/代理/认证这些事不值得自研，0002:13「复用不自研」）；`--offline` / `--locked` 下不调用。

### D4 — 命名空间：`@<layer>` 保留，第三方 `@<owner>/<pkg>`，冲突检测三层

**决定 1：模块路径全集 = 四种，没有第五种。**

| 形态 | 解析到 | 例 |
|---|---|---|
| `./x` / `../x` | 相对当前文件 | 包内私有拆分 |
| `a.b.c`（点分） | `<源码根>/a/b/c.henosis` | 包内主要形式（0021:52） |
| `@core/…` `@std/…` `@extra/…` | **内建模块表**优先，其次 `<lib 根>/…` | 标准库（D5） |
| `@<owner>/<pkg>` | 依赖图里已解析的那个包 | `@acme/bar` |

- `@core` / `@std` / `@extra` 与 [stdlib/README.md](../stdlib/README.md):9-11 的三层一一对应，**层名即第一段**。于是 `docs/stdlib` 的路径直接变成模块路径：`core/text` → `@core/text`，`std/net` → `@std/net`，`extra/retry` → `@extra/retry`（0030:434、`net.md:134` 已经在用 `extra/retry` 这个名字）。
- `std` / `core` / `extra` **不能**作为 `<owner>`。
- `@app/…` **不是**合法形态：0008:19 把它与 `@std` 并列举例，但 0021 落地后项目内模块走点分命名空间，`@app` 不再是解析路径的一种（见 §5）。
- 清单里的对应关系：`[dependencies.<pkg>]` 的**键是 `<pkg>`**、`owner` 字段是 `<owner>`（D2 的兼容性约束决定它不能写成一个带斜杠的键）；被依赖包的 `[project].name` 必须等于那个键，否则装载失败。
- owner 与包名一律小写；大小写差异不作等价处理（避免"看起来同名其实不同"）。

**决定 2：冲突检测三层，缺一层都不算"检测过"。**

| 层 | 何时 | 判据 | 今天的状况 |
|---|---|---|---|
| 声明层 | 解析 import 时 | `@<owner>/<pkg>` 必须出现在清单 `[dependencies]` 或传递依赖里；否则 `module-not-found` + "未声明依赖" | 无（会直接去磁盘找） |
| 装载层 | 读文件后 | 包内每个文件声明的 `namespace` 必须等于 `<owner>.<pkg>.<包内目录路径>` | **两种失效**：树内的包把包名多算一层（g16a 期望 `lib.pkgA.app.util`）；树外的包整个跳过校验（g08a/g16c） |
| 链接层 | 生成代码前 | 未限定且二义的裸名字 → 报错并列出两个来源包；限定后（`bar.twice()`）按别名解析 | 只有"二义重载"（g19a），没有来源信息，也没有限定手段（B2） |

装载层这条是"把 0021:41 的规则从『入口目录』搬到『包源码根』"——不是新规则，只是把根换对。今天两个极端（多算一层 / 完全跳过）都说明根没定。

### D5 — 标准库：`core`/`std` 继续内建分派，`@std/*` 是编译期模块表，**不是磁盘文件**

**决定**：

1. `core` 与 `std` 两层保持**内建分派**，不落成 `.henosis` 源码文件。
2. `@core/*`、`@std/*` 由 `henosis` 内建的**模块表**解析，**优先于磁盘**；磁盘路径只承载 `@extra/*` 与本地实验包（0008:13 的前两级 `HENOSIS_LIB` → `<exe>/../lib` 不变，第三级「项目根」换成 **D1 的包根**）。
3. 模块表与现有的 `STD_MEMBERS` **同一个生成器**产出（`crates/henosis/src/stdlib_members.rs:1-7` 的注释已经写明"由 `scripts/gen-stdlib-members.ps1` 从 `docs/stdlib/**/*.md` 生成，不要手改"），模块名 = 文档相对路径去扩展名。
4. `extra` 层以第三方包形态存在（`@extra/<name>`），**不是**建进 SDK 的源码目录。

**理由（按决定性排序）**：

**① 值模型今天表达不了 std 的调用形态。** 实测零 import 即可用：

```text
===== g15a =====
7
[2, 4, 6]
3
Ok(42)
```

对应源码是 `Math.abs(-7)` / `[1,2,3].map(x => x*2)` / `"abc".count(.inGrapheme)` / `Integer.parse("42")`。这些不是自由函数，是**对值的接收者分派 + 对类型的静态门面分派**。要让它们变成 `.henosis` 文件里的普通 `fn`，先得有"用户可声明接收者方法 + 绑定到原生实现"的语法；而 0030:56（L3）已实测 record 内联方法不生效。**结论不是"暂时麻烦"，而是"今天不存在能表达它的语法"。**

**② std 已经是一张编译期表，且三路共用。** `stdlib_members.rs:1-7` 是生成物，消费方是 `check.rs:1688`、`completion.rs:1050`、`lsp.rs:838`、`semantic.rs:263`，以及**两个原生后端**（~~`cbackend.rs:5548`、`llvm.rs:8880`~~——两个文件已随 `fbb2e99` 删除；现行消费方在 `ir_to_c.rs` / `ir_to_llvm.rs` 内，具体行号需现查）。拆成"文件 + 普通函数"意味着五个消费方各自再实现一遍分派——正是这张表要消掉的东西。

**③ 构建时间与体积。** 0020:24 的构建是"依赖图拓扑序 join 源码后整体编译"，0020:44 明确**没有增量**。std 若是源码文件，每个包每次构建都要 parse 并拼接 15 个模块的全文，而用户从不修改它们。0002:36 已经要求"std 以预编译形式随 SDK 分发，用户不重编标准库"——**把它落成源码文件直接违反 0002:36**。

**④ 覆盖风险会从"不可能"变成"取决于加载顺序"。** 实测 g20a：lib 里的 `std/net.henosis` 定义 `fn fetch(url: String) -> String => "MINE: " + url`，导入后调用输出 `MINE: x`；不导入时才走内建（g20b 的 `Err(NetError { kind: protocol, … })`）。也就是说**模块文件里的同名函数会覆盖内建**，而今天没有任何优先级规则。std 若以文件出现，"用户能不能重定义 std"就成了默认打开的门。

**⑤ 可替换的不是 std，是实现。** 0002:50 要的是"底层实现可替换、API 面不许两条路"——内建分派 → Rust 实现已经满足；0002:14/37 的供应链要求（上游版本、许可证、CVE 独立修复）靠**绑定登记**满足，与"接口是不是 .henosis 文件"无关。

**那 `@std/net` 加载不到怎么收？**（0030:59 的 L6，本节直接回答）

- `import { fetch, Url } from @std/net` 在 P1 就**解析成功**：`@std/net` 命中内建模块表，不碰磁盘。
- 模块表由 `docs/stdlib/**` 生成 → "文档里有这个模块"与"能 import 它"永远同步，不会再有"文件不存在"这种把存储布局漏给用户的报错。
- 符号层面：`fetch` / `Url` 是否存在由 `check` 按模块表判定；未实现时给**"未实现，见 0030"**，而不是"未定义"。这与 0030:415 的口径一致（P1 走内建分派，import 行是将来形态）。
- `import @std/nosuch` → `module-not-found`，文案**不含磁盘路径**（B 级证据 g22a 今天会打印 `…\std/nosuch.henosis`）。
- 0008:25「`@std/`/`@extra/` 缺失记 warning」这条口径**作废**：既然缺失只可能是拼错，就必须是 error。warning 会让 `@std/nett` 安静地什么都不加载。

**`@std` 下的命名以本文为准**：`completion.rs` 曾有一份手抄的 `STD_SEGMENTS`（`cli` / `collections` / `data` / `db` / `random` / `term` / `web`），与 `docs/stdlib` 的 `core/text`、`std/net`、`std/fs` 冲突。**该常量已删除**：P1 之后补全的段与子段候选全部由 `stdlib_members.rs::STD_MODULES` 推导（`completion.rs::module_segments`），不再有手抄清单。

### D6 — 与 `henosis build` 的关系：目录/无参成为一等形态，清单给默认、CLI 覆盖

**决定 1：`henosis` 自己读 `henosis.toml`。** 今天它零支持（§1.2 那一行），而 0029 全文假设它会读。

**决定 2：命令面收敛成"可选路径 + 项目根"。**

| 命令 | P1 形态 | 与今天的关系 |
|---|---|---|
| `henosis build [<路径>] [--out=…] [--opt=…] [--emit-c[=…]] [--emit-llvm[=…]]` | `<路径>` 可为文件或包目录；省略时用 `[project].entry` | 现在必须给文件（g21a/g13a）；其余选项不变 |
| `henosis run [<路径>]` | 同上；**必须走依赖图且调 `main`** | 现在多文件静默不执行（g11b） |
| `henosis test [<路径>] [--update]` | 同上；测试文件也走依赖图 | 现在逐文件、import 失效（g15c） |
| `henosis new [<目录>]` | 生成清单 + `src/main.henosis`（非空目录只加清单） | 不存在（g21c） |
| `henosis add <pkg>[@<ver>]` / `remove` | P2：改清单 + 改锁 | 不存在 |

**不并列 `init`**：一个命令就够。`new` 在空目录建骨架、在已有源码目录只补清单——两件事的分支判据是"目录里有没有源码"，不需要用户再记一个动词。

**决定 3：优先级 = CLI 显式值 > 清单 `[build]` > 内建默认。** 这条解掉 0029:62 记录的阻塞项（"是否允许项目级覆盖 CLI"）：清单提供**默认值**，命令行提供**这一次**的选择。两者都不隐式合并（0029:44 的同一条纪律）。

**决定 4：产物与中间件全部落 `[build].out`（默认 `target/`）。**

| 路径 | 内容 |
|---|---|
| `<out>/<name>.exe` | 可执行文件；`<name>` = `[project].name`，缺省 = 入口文件 stem |
| `<out>/<name>.c` / `.ll` / `.ll.o` | 中间产物（`--emit-*` 的默认落点） |
| `henosis.lock` | 锁（清单同级） |
| `<out>/cache/` | 可选的项目级依赖副本 |

今天 `--out` 只挪 exe、`.c` 仍写源码旁（g02 输出 `C 源码 …\examples\modules\main.c`）。这条已在 AGENTS.md §九 造成过"仓库根堆 .c"的事故，本次一并收进清单。

**决定 5：`[toolchain]` 与构建解耦。** [0029](0029-toolchain-config.md):37-44 的四级解析顺序**不变**，但要补一条今天含糊的边界：

> `[toolchain].executable` 回答"**编辑器/外部脚本**该用哪个 `henosis`"，**不回答"构建这个包用哪个 `henosis`"**。

所以 `henosis build` 读清单时**忽略 `[toolchain]`**。否则 `henosis` 会去执行另一个版本的自己：既无版本协商（0029:100 明确不写版本约束），又会让"同一份源码两次构建结果不同"变成可能。构建用的就是**当前正在跑的这个可执行文件**——这也正好是"能力全部内建在 henosis 里"的必然推论。

### D7 — 包管理是纯前端，但内建进 `henosis` 可执行文件

**决定 1：纯前端，后端契约不动。** 解析 → 依赖图 → 拓扑序拼接（0020 不变）→ 交给 C/LLVM。**没有"包级链接"**：`build` 拿到的仍是单一源码单元，0016/0019 不需要知道"包"存在。

**决定 2：不做独立进程，不做第二个二进制。** 不做 `henosis-pkg`、不做 npm 包、不在 CI 里装第二套工具。理由与 AGENTS.md 的「LSP/Lint/Formatter 全部内建」同构：**一个 `henosis.exe` 更新，构建、检查、补全、包解析一起更新**；散成两个进程就必然出现"包解析器版本 ≠ 编译器版本"这类无法定位的问题。

**决定 3：网络获取在进程内发起，git 走系统 `git`。** 自研 git 协议客户端不值当（0002:13「复用不自研」），代理与凭据交给成熟实现；`--offline`/`--locked` 下不调用。

---

## 4. 分阶段计划

### P1 — 能在目录里组织多文件并构建（无依赖）

| 交付 | 内容 |
|---|---|
| 清单读取 | `[project].entry/source`、`[build].out/opt/backend`；未知键 warning、语法错误带行号、**不回退默认值**（沿用 0029:70-78） |
| 统一的根 | 包根 / 源码根由清单决定；`@` 的 lib 根、命名空间校验根、产物根全部改成它（B4/B5/B9） |
| `@` 内建模块表 | `@core/*` / `@std/*` 由生成表解析，优先于磁盘；`@extra/*` 走磁盘（D5） |
| 命令面 | `build` / `run` / `test` 接受目录或无参（D6） |
| 解释器一致性 | `run_modules` 补 `run_entry_main`（B1） |
| 测试 | `test` 走依赖图（B8） |
| 产物 | 全部落 `[build].out` |
| `henosis new` | 生成清单 + `src/main.henosis` |

**P1 验收**（每条都能在单机、无网络下复现）：

1. 干净目录里有 `henosis.toml`（`entry = "src/main.henosis"`, `source = "src"`）、`src/main.henosis`、`src/app/util.henosis`（`namespace app.util`）：`henosis build` 一条命令产出 `target/main.exe`，且 `git status --porcelain` 在 `src/` 下**没有任何新增文件**。
2. 同一目录 `henosis run`，`fn main()` 形态下输出非空、退出码 0，且与第 1 条 exe 的输出**逐字节一致**。（今天 g11b 是空输出 + 0）
3. `henosis test` 能跑一个 `import ./util` 后调用的测试文件并通过。（今天 g15c 失败）
4. `import { fetch, Url } from @std/net` 在 `run`/`build`/`check` 三条路上都不再报 `module-not-found`；`import @std/nosuch` 报 `module-not-found` 且**文案不含磁盘路径**。（今天 g22a 会打印 `…\std/nosuch.henosis`）
5. 从 `src/app/models/user.henosis` 出发的 `import app.util` 能解析（相对**源码根**，不是导入者目录）。（今天 g12b 失败）
6. 清单写坏（未闭合的 `[toolchain` 表头）时 `henosis build` 报错并给行号，**不回退默认值**。
7. `[build]` 里拼错的键（`optimise`）给 warning 并继续构建；未知段静默忽略。
8. `@core/*` / `@std/*` 的模块名与 `docs/stdlib/**` 路径一一对应；`completion.rs` 的段/子段候选**全部读 `STD_MODULES`**（`module_segments`），与生成表结构性同步，由 `generated_module_table_matches_docs` 与补全的单测共同守住。

### P2 — 依赖声明与获取

| 交付 | 内容 |
|---|---|
| 清单依赖 | `[dependencies]` 字符串形式 + `[dependencies.<name>]` 子表（`owner` / `version` / `git` / `path`） |
| 版本 | 精确 + 区间；**单版本解析**（D3） |
| 锁与缓存 | `henosis.lock`、内容摘要、`--offline` / `--locked` / `--update-lock` |
| 冲突检测 | D4 的三层；装载层把校验根换成包源码根 |
| 模块语义 | `import … as 别名` 的成员访问（B2）、`using`（B3）、限定解析（B6） |
| 命令 | `henosis add` / `remove` |
| 图 | 传递依赖 + 环检测（今天 `HashSet` 只去重，不报环，`modules.rs:291-293`） |

**P2 验收**：

1. 两个包都导出 `twice()`：未限定时报错并列出 `@acme/a v1.2.0` 与 `@acme/b v0.9.0` 两条来源；`import @acme/a as a` 后 `a.twice(2)` 可用。（今天 g18a/g19a 都失败）
2. 同一 `@owner/pkg` 出现两个不交叠区间 → 报"单版本解析"错误并列出两条依赖路径；锁**不被自动改写**。
3. 清空缓存后 `--offline` 失败并列出缺失包与摘要；恢复缓存后 `--offline` 成功，产物与联网构建**逐字节一致**。
4. `henosis.lock` 在两次干净构建间**字节不变**；清单与锁不一致时默认报错，只有 `--update-lock` 改写。
5. 环（A→B→A）报出完整环路径，而不是加载到一半停住。
6. `path` 依赖在联网状态下也**不访问网络**（本地路径不发请求）。
7. 包内 `namespace` 与 `<owner>.<pkg>.<路径>` 不符时报错，错误里同时给出"声明的"与"按路径应为的"两个值（沿用 `modules.rs:276-279` 的文案形状）。

### P3 — registry / 锁定可复现

| 交付 | 内容 |
|---|---|
| 索引 | 沿 0021:121 的意图：包 = `<owner>/<pkg>` 的 git 仓库 + 自己的 `henosis.toml`；索引是**一份仓库**，不是自建服务 |
| 完整性 | 内容摘要校验；许可证与上游登记（对齐 0002:37 的供应链条款与 OPEN-15） |
| 可复现 | `--frozen`（锁 + 工具链版本 + 平台三固定）；构建报告记录每步的输入摘要 |
| 镜像 | 索引可离线镜像（目录即可），不定义协议 |
| 二进制包 | **仍不做**（D3） |

**P3 验收**：

1. 两个平台 / 两个时间点用同一份锁构建，`--frozen` 报告里的产物摘要一致（不一致必须能解释到具体输入）。
2. 指向离线镜像目录时，registry 依赖可解析且构建成功（全程无网络）。
3. 依赖缺许可证字段时构建失败（白名单制，对齐 OPEN-15 的 GPL/AGPL 排除）。
4. 索引不可达 + 缓存命中 + `--offline` → 构建成功；索引不可达 + 未命中 → 明确报"缺哪个包的第几个摘要"。

---

## 5. 与既有文档的差异索引

| 文档:行 | 现有表述 | 本文裁决 |
|---|---|---|
| [0002](0002-tech-stack.md):14、:28 | 「包管理与构建系统（另行设计）」 | 本文即那份设计；实现分 P1–P3 |
| [0002](0002-tech-stack.md):36 | std 以预编译形式随 SDK 分发 | D5 与之一致（std 不落成源码文件） |
| [0002](0002-tech-stack.md):46 | `extra` 随 SDK 捆绑、版本可独立提升 | P3 起 `extra` 以 `@extra/<name>` 走包；捆绑与否由发布决策另定 |
| [0002](0002-tech-stack.md):74、:76 | OPEN-11 仅 C ABI；OPEN-13 平台矩阵未锁 | D3 二进制包不做的直接依据 |
| [0003](0003-core-model.md):92 | 包管理（含依赖模型）单独设计 | 本文 |
| [0005](0005-frontend-plan.md):28、:235 | 依赖仅标准库；包管理未做 | P1 仍只有标准库；第三方从 P2 起 |
| [0008](0008-module-resolution.md):11-13 | `@a/b/c` → `<lib 根>/a/b/c.henosis`；lib 根顺序 | 保留；`@` 前插"内建模块表"，且 lib 根改由**包根**决定（不再按导入者目录） |
| [0008](0008-module-resolution.md):19 | 「`@std/…` 与 `@app/…` 用同一个 `@` 前缀」 | `@app` **不再存在**；保留 `@core`/`@std`/`@extra` + `@<owner>/<pkg>` |
| [0008](0008-module-resolution.md):25 | `@std/`/`@extra/` 缺失记 warning | **改为 error**（D5；缺失只可能是模块名写错） |
| [0021](0021-module-system.md):70-71 | `using` / `import … as h` 的 `h.name` | 目标不变，但**实测未实现**（B2/B3）；P2 前置，P1 期间包只能"裸名字导入" |
| [0021](0021-module-system.md):113-125 | 包管理意图：`<user>/<package>`、不自建平台、GitHub 托管 | 采纳；`<user>` 改称 `<owner>`（覆盖组织）；`import @<user>/<package>` 落成 `@<owner>/<pkg>` |
| [0021](0021-module-system.md):110 | 「源码根的确定：目前以入口文件所在目录为根」 | 由 `[project].source` 决定；无清单时保持入口目录 |
| [0029](0029-toolchain-config.md):61-65 | `[build]` / `[dependencies]` 是预留段 | 升级为已定；`[lint]` / `[format]` 仍是预留 |
| [0029](0029-toolchain-config.md):62 | 「需要决定是否允许项目级覆盖 CLI」 | D6：清单给默认、CLI 覆盖 |
| [0029](0029-toolchain-config.md):97 | 「依赖锁定文件」不做（包管理未定） | 做 `henosis.lock`；理由已消失 |
| [0029](0029-toolchain-config.md):100 | 「版本约束」不写（无版本协商） | **工具链**版本仍不写；**依赖**可以有约束（D3） |
| [0029](0029-toolchain-config.md):37-44 | 可执行文件的四级解析顺序 | 不变；补一句"只回答编辑器用哪个 henosis，不参与构建"（D6-5） |
| [0030](0030-net-api.md):40、:59、:415 | `@std/net` 找不到模块（L6）；P1 走内建分派，import 是将来形态 | D5：P1 起 import **成功**；符号缺实现时报"未实现，见 0030" |
| [0030](0030-net-api.md):434、`net.md:134` | 重试/退避归 `extra/retry` | 保留；`extra` 从 P3 起是真实的第三方包（`@extra/retry`） |
| [stdlib/README.md](../stdlib/README.md):9-11 | 三层 `core` / `std` / `extra` | D4：层名即模块路径第一段 |
| [architecture.md](../architecture.md):101-102 | `run/build <文件>` | P1 起接受文件或包目录，可省略 |
| [extension.md](../ecosystem/extension.md) 与 `toolchain.ts:46-53` | `[dependencies]` 属 `RESERVED_SECTIONS`，键一律忽略 | 需要同步：`[dependencies]` 移入已知段、`[build]` 的键纳入"未知键警告" |
| [ecosystem/README.md](../ecosystem/README.md):46 | 链到 `0029-henosis.toml.md` | 该文件不存在，应指 `0029-toolchain-config.md`（顺手记，不在本文改） |
| [lsp.md](../ecosystem/lsp.md):29 | 定义跳转支持"本地 + 单层导入模块" | P2 后应为"按包根解析的完整图"；P1 只要求 `@std/*` 能跳 |

---

## 6. 不做什么

| 项 | 原因 |
|---|---|
| monorepo 工作区（多包共享一份锁、路径提升、统一版本） | 一份清单一个包。嵌套目录里的清单对父包**不可见**；要引用就显式写 `path` 依赖。理由与 0029:23 同款：不要"哪个值生效"的推理负担 |
| vendoring（`vendor/` + 依赖源码进版本库） | 与"锁 + 内容寻址缓存"功能重复，且把第三方代码混进本仓库历史。离线需求由 `--offline` + 缓存解决 |
| 私有 registry 协议 | P3 只用 git + 一份索引仓库；不自建服务、不定义协议 |
| 二进制包 / 预编译模块 | D3：OPEN-11 只承诺 C ABI，ABI-01..03 全 DEFERRED，平台矩阵未锁 |
| `^` / `~` 版本简写 | D3：`^0.x` 的特例是误解源；区间已经够用且可审计 |
| 多方版本共存（同一包多版本） | D3：import 名字里没有版本位，多版本不可区分 |
| 自动版本选择（自动挑满足所有区间的最高版） | 单版本解析 + 显式报错；自动选择留到有真实需求时再定，且必须先有"为什么选它"的可解释规则 |
| 依赖覆盖 / 补丁（`[patch]` / `override`） | 需要 fork 的真实场景出现前不做 |
| 包内构建脚本 / 生命周期钩子 | 构建必须可审计：产物只由源码 + 清单 + 锁决定 |
| 包签名 / 发布者身份 | OPEN-15 未定；签名体系属 P3 之后 |
| 构建缓存 / 增量编译 | 0020:44 明确没有；包管理不负责这一层 |
| 解析并执行 `[toolchain]` 来选编译器 | D6-5：会执行另一个版本的自己，与可复现冲突 |

---

## 7. 验收（本文生效的条件）

- P1 的 8 条全部可复现，全部单机可跑（不需要网络、不需要 registry）；
- 与 0029 / 0008 / 0021 的四条口径变更（`[build]` 升级、`@app` 取消、`@std` 缺失改为 error、`[toolchain]` 与构建解耦）已在 §5 逐条写明方向；
- 本文**不改 `crates/**`**；B1–B9 作为 P1/P2 的阻塞项记录，不在这里假装已解决；
- `docs/stdlib/**` 的路径是 `@` 模块表的**唯一来源**（生成器 + `tests/stdlib_members.rs` 守护）；
- 探针留在工作区 `.meta/dynesshely/henosis/probes/`（`g01`–`g22`），不进仓库。

---

## 8. P1 落地记录（2026-11-26）

### 8.1 交付对照

| P1 交付 | 落点 | 状态 |
|---|---|---|
| 清单读取 | `crates/henosis/src/manifest.rs`（新文件）；`[project]` / `[build]` / `[toolchain]` / `[dependencies]` | ✅ |
| 统一的根 | `modules::GraphOptions` + `load_graph_with`：包根 / 源码根由清单决定 | ✅ |
| `@` 内建模块表 | `stdlib_members::STD_MODULES`（与 `STD_MEMBERS` 同一个生成器产出） | ✅ |
| 命令面 | `build` / `run` / `test` 接受文件 / 包目录 / 省略 | ✅ |
| 解释器一致性 | `run_modules` 补 `run_entry_main` | ✅（0e034c4） |
| 测试 | `test` 走依赖图 | ✅（0e034c4） |
| 产物 | 全部落 `[build].out`（含 `.c` / `.ll` / `.ll.o`） | ✅ |
| `henosis new` | — | ✅ P1 后补（2026-12-21，#25，见 §9.1） |

### 8.2 清单键的处理方式

| 段 / 键 | 处理 | 缺省 |
|---|---|---|
| `[project].name` | 生效：产物名 + 包身份；字符集 `[a-z0-9][a-z0-9-]*[a-z0-9]`，不合法是 error | 入口文件 stem |
| `[project].version` | 只校验 SemVer 2.0.0 形状，**不参与解析**（D3：单版本靠锁） | 无 |
| `[project].entry` | 生效：目录 / 省略参数时的入口；必须是相对清单目录的路径 | 命令行给的路径 |
| `[project].source` | 生效：点分 import 与命名空间校验的根 | 入口文件所在目录 |
| `[build].out` | 生效：**所有**产物（exe / .c / .ll / .ll.o）的目录 | `<包根>/target` |
| `[build].opt` | 生效：0..=3，CLI `--opt=` 覆盖 | 2 |
| `[build].backend` | 生效：`c` / `llvm`；CLI `--emit-llvm` / `--emit-c` 覆盖 | `c` |
| `[toolchain].executable` | **只解析、不消费、不校验路径存在**（D6-5） | — |
| `[dependencies]` / `[dependencies.<name>]` | P1 只解析与校验；§9 起本地 `path` 依赖会加载（名字、版本约束形状、source 三选一仍校验） | — |
| 未知段 | 静默忽略（0029:77） | — |
| 未知键 | **warning 后继续**，不中断构建（0029:76、P1 验收 7） | — |
| 语法错误 | **error + 行号，不回退默认值**（0029:75） | — |

两条形状约束是 D2 兼容性约束的直接推论，实现里都是硬报错：

- **依赖名不能含 `/`**（带引号的键解析不了），owner 是独立字段；
- **表头也不能带引号**（`[dependencies."acme/bar"]` 会被判为表头语法错误）；
- `[dependencies]` 写 `"^1.2.3"` / `"~1.2"` 是 error（D3：不用 `^` / `~`）；
- `[dependencies.<name>]` 必须恰好给出 `version` / `git` / `path` 之一；
- `[project].entry / source` 与 `[build].out` 写绝对路径是 error（它们相对清单目录）。

### 8.3 三种入口的实现

`build` / `run` / `test` 共用 `main.rs` 的 `resolve_target`：

| 命令行 | 入口 | 源码根 | 产物目录 |
|---|---|---|---|
| `<文件.henosis>` | 该文件（**CLI 覆盖** `[project].entry`） | 清单的 `source`，否则该文件目录 | 清单的 `out`，否则该文件目录（匿名包与今天逐字节等价） |
| `<包目录>` | `[project].entry` | 同上 | 清单的 `out`，否则 `<包根>/target` |
| 省略 | 从当前目录向上取**最近的** `henosis.toml`（0029:20），用它的 `entry` | 同上 | 同上 |

目录 / 省略但清单里没写 `entry` 时的默认规则（**不四处搜索**）：

1. `<目录>/src/main.henosis`；
2. `<目录>/main.henosis`；
3. 递归找到**恰好一个** `.henosis` 就用它；
4. 0 个或多个 → 报错并列出候选，要求给出文件路径或补 `[project].entry`。

优先级一律 **CLI > 清单 > 内建默认**（D6-3，解掉 0029:62 的阻塞项）。省略参数但当前目录链上没有清单时**报错并给建议**，不静默改用别的路径。

`test` 的一个历史行为被保留：**不在包内**省略参数时仍默认跑 `examples/runnable`。

### 8.4 `@std` 模块表的产出方式

`STD_MODULES` 与 `STD_MEMBERS` 由**同一个生成器**产出：

- 生成逻辑在 `crates/henosis/tests/stdlib_members.rs`（`module_docs()` 扫 `docs/stdlib/**/*.md`，模块名 = 相对路径去扩展名、前面补上 `@`，例如 `std/net` 变成 `@std/net`）；
- 产物并入 `crates/henosis/src/stdlib_members.rs`，由 `scripts/gen-stdlib-members.ps1` 重跑生成，**不手改**；
- 守护测试 `generated_module_table_matches_docs`：生成物里的模块列表必须逐条等于 docs 的路径集合，docs 增删文档却忘记重新生成立刻红。

解析顺序（D5）：`@core/*` / `@std/*` 命中模块表 → **不碰磁盘**；`@extra/*` 与实验包走 `<lib 根>`（`HENOSIS_LIB` → `<exe>/../lib` → 包源码根）。层名合法但模块不存在 → `module-not-found`，**文案不含磁盘路径**；0008:25「记 warning」作废，改为 error。

`@std` 的模块名与磁盘文件彻底解耦：`henosis modules` 会显示 `@std/net -> @std/net（内建模块，见 docs/stdlib）`，`lint` 不再把它当 `module-not-found`。

### 8.5 仍未做

| 项 | 原因 |
|---|---|
| `henosis new` | ✅ 已由 §9.1（#25）补上 |
| `[dependencies]` 的获取 / 锁 / 缓存 / 冲突三层检测 | P2（本地 `path` 加载见 §9.1；registry / git / 锁 / 缓存仍未做） |
| `import … as` 的成员访问、`using`、限定解析（B2/B3/B6） | P2 |
| 环检测（`modules.rs` 只去重不报环） | P2；包级 `path` 依赖环已在 §9.1 报错，模块级 import 环仍只去重 |

`completion.rs` 的段与子段候选已改为读 `STD_MODULES`（`module_segments` 建「前缀 → 下一段」字典并缓存）：`import @` 出 `core`/`std`、`import @std/` 出 `fs`/`net`/`process`/`test`、`import @core/` 出十一个模块、`import @app/` 为空（表里没有就不猜）。**`@std/core/` 明确为空**——`core` 是层名不是模块，补出 `@std/core/io` 那种路径会被解析器直接拒绝（这正是 D5 要消灭的漂移）。新增模块时以 `STD_MODULES` 为准。

## 9. 2026-12-19 决定：先做本地 path 包（Option A，issue #17）

包管理方向确定为**先本地、不联网**：

- 下一阶段实现 `path` 依赖和 `henosis new`（本地包脚手架）；不新增 registry、git 依赖、版本求解、锁文件、下载/缓存或网络供应链策略。
- 时间顺序：排在 **#14 类型系统增量**与 **#15 内存 / 生命周期**之后；避免把未稳定的 API/ABI 固化进外部包。
- 现有 P1（清单、目录构建、入口、产物目录、`@std` 模块表）保留为地基，不重做。
- 完整 P2（git/registry、版本、lockfile、安全策略）等 API 稳定和安全审查后再启动；长期不保持封闭。

### 验收

- 一个本地 `path` 依赖能被 `build` / `run` / `test` 解析、编译并运行；离线环境同样通过。
- `henosis new <dir>` 生成最小包，开箱即可 `henosis build`。
- 不引入网络请求；`[dependencies].git` 等远程来源继续明确拒绝，并说明是后续 P2。
- README / CONTRIBUTING 对“今天的包 = P1 清单与目录构建 + 本地 `path` 依赖与 `henosis new`，远程来源属于后续 P2”的说明一致。

### 9.1 落地记录（2026-12-21，issue #25）

| 项 | 落点 |
|---|---|
| 本地 `path` 包图 | `manifest.rs` 的 `PackageGraph::load`：从根清单加载全部（传递）`path` 依赖，只读本地磁盘 |
| 依赖声明规则 | `path` 相对声明它的清单目录解析；必须写 `owner`；被依赖包的 `[project].name` 必须等于依赖名（D4）；`version` / `git` 等非 path 来源明确报“后续 P2” |
| 导入 | `@<owner>/<pkg>` → 该依赖清单的 `[project].entry`；`@<owner>/<pkg>/<模块>`（也接受 `a.b`）→ 该依赖源码根下的模块文件 |
| 包内解析 | 依赖包里的点分 import 与命名空间校验相对**该依赖自己的源码根**，不是根包源码根 |
| 错误 | 缺失清单、`name` 不一致、缺少 `owner`、未声明依赖、同一 `@owner/name` 指向两个不同目录、包级依赖环都有明确报错（环会列出链路） |
| 命令接入 | `build` / `run` / `test` 都加载包图；`modules` 与 lint / LSP 的模块查找也接同一个 `Resolver`（无清单时退化旧行为） |
| `henosis new <dir>` | 目标不存在时才生成 `henosis.toml` + `src/main.henosis`；包名由目录名清理为合法 `[a-z0-9][a-z0-9-]*[a-z0-9]`；生成文件用 `create_new`，不覆盖任何已有路径（含空目录、文件、符号链接），开箱可 `run` / `build` |
| 测试 | `tests/package_build.rs`：传递 path 依赖的离线 `run` / `test` / `build`、错误路径 / name 不一致 / 缺 owner / 未声明导入、包级环、远程来源拒绝、`henosis new` 生成与不覆盖 |

边界（**不宣称完整 P2**）：没有 registry、git 依赖获取、网络请求、下载 / 缓存、版本求解或 lockfile；`[project].version` 仍只校验形状、不参与解析。模块级 import 环仍按 P1 去重而不是报错；命名空间校验沿用 P1 的后缀容忍规则，未实现 D4 的三层冲突检测。菱形重复依赖（同一目录、同一 `@owner/name`）只加载一次；同名不同目录明确报错，不做来源选择。

与 D6 早期设想（“非空目录只加清单”）不同，本阶段 `<dir>` 已存在时一律拒绝，不往任何已有目录里写文件（#25 的路径安全约定）。
