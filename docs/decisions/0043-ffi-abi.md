# 0043 — 链接期 C ABI：extern / export、值编组与边界 arena

- 状态：**proposed**（待 owner 裁决；未 accepted，没有代码依赖）
- 日期：2026-12-21
- 相关：0002 OPEN-11（只承诺 C ABI）、0016 / 0019（双原生后端）、0023（原生值模型）、0033（抽象 Ty 与后端分界）、0034 D8（Result 的 7 种内部聚合）、0040（生命周期 / arena）、0042（标注契约）
- 事实：0.1.0 的 `extern fn` / `export fn` 落到解析兜底（`henosis 0.1.0` 实测：`ExprStmt` 不透明区间、`exprstmt_fallback=2`）；证据 `.meta/dynesshely/henosis/dsl-suitability/report.md` §2.7。本 ADR 只定**链接期** C ABI，不做动态加载 / 插件。

## 一、最小语法与命名（D1）

```henosis
record Point {
    x: Integer
    y: Integer
}

extern fn host_bias() -> Integer
export fn shifted(p: Point) -> Point => Point(x: p.x + 7, y: p.y)
```

- 语法：顶层 `extern fn name(p: T, ...) -> R`（**无函数体**）与 `export fn name(...) -> R { ... }`；`fn` 可换 `function`。`extern` / `export` 只在声明首作修饰符，其余位置仍是普通标识符（不新增保留字）。
- 边界声明一律写后置返回类型并显式写 `-> None`（Unit）；**每个参数和返回值都必须显式标注**。不接受推断、前缀返回类型、泛型参数、`by ref`、默认值 / 命名实参差异。
- 允许的边界类型是闭集：`Integer` / `Number` / `Text` / `Boolean` / `None`（仅返回值）、非泛型 `record`、`List<T>`、`Result<T, E>`、`T?`，递归套用；`Map` / `Cell` / 类 / 接口 / union / 函数值 / 闭包不在内。
- 边界函数名必须是 C 标识符 `[A-Za-z_][A-Za-z0-9_]*`（不得 kebab、反引号或连字符）；**不参与函数名的大小写折叠**，调用与导出都用原拼写。同名 export、同名 extern 在一个程序里重复即报错；边界函数也不得再被普通 `fn` 重名。
- `export fn` 在 Henosis 内就是普通函数，可正常调用；`extern fn` 没有函数体，不能当函数值传。
- 诊断（实现期命名，定为稳定码）：`E-FFI-SIGNATURE` / `E-FFI-TYPE` / `E-FFI-NAME` / `E-FFI-DUP` / `E-FFI-BODY` / `E-FFI-TARGET`；必须是指到声明行的 error，不许落回不透明区间。

## 二、符号与版本（D2）

- **extern** 的 C 符号 = 源码里的名字（原样，不加前缀）。宿主负责提供；C++ 宿主的 `extern "C"` 自己写。
- **export** 的 C 符号 = `hn_v1_<name>`。`hn_` 是公共 ABI 命名空间（现有生成代码只占 `hi_` / `rt_`，无冲突）；`v1_` 是 ABI 主版本。
- 每个 `--lib` 产物导出 `uint32_t hn_abi_version(void)`，返回 `HN_ABI_VERSION = 0x00010000`（major / minor 各 16 位）。同 major 内只增不改：不改已有函数签名 / `hn_val` 布局；破坏性变更把前缀升为 `hn_v2_` 并改头文件版本——不要求两个 major 同进程共存。
- 公共头是**入库手写**的 `include/henosis/ffi.h`（不是编译器生成物），两边都包含它；值布局以它为准。
- 默认平台 C 调用约定（C ABI）；v1 不提供 `stdcall` 等选择，不做 C++ ABI / 名称修饰。只承诺同平台 / 同指针宽度下重编兼容，不承诺跨平台二进制兼容。

## 三、调用形状与类型映射（D3）

每个边界函数的 C 形状统一为（`export` 用 `hn_v1_` 前缀符号；`extern` 是宿主按同一形状实现）：

```c
hn_status hn_v1_<name>(hn_ctx *cx, <T1> p1, ..., <Tn> pn, <R> *out);
```

| Henosis | 入参 C 类型 | 出参（`out` 指向） |
|---|---|---|
| Integer | `int64_t` | `int64_t` |
| Number | `double`（IEEE-754 binary64） | `double` |
| Boolean | `uint8_t`（只许 0 / 1） | `uint8_t` |
| Text | `const hn_text *` | `hn_text` |
| record / List / Result / T? | `const hn_val *` | `hn_val` |
| None（Unit） | 不允许作参数 / 字段 / 泛型实参 | 无 out 参数（函数仅返回 `hn_status`） |

- `hn_status` 是 `int32_t`：`HN_OK = 0`、`HN_EINVAL = 1`（入参不是声明类型的合法 ABI 值）。**`hn_status` 不是业务错误通道**；`Result<T,E>` 原样作为 `hn_val`（`HN_RESULT`）返回。
- 没有无 `cx` 的第二形状：`cx` 是每调用的结果 arena 与错误消息通道，首参必填。
- `Boolean` 的值只许 0 / 1；入参字节或 `hn_val` 的布尔位是其他值 → `HN_EINVAL`。

- `hn_text { const uint8_t *ptr; size_t len; }`：UTF-8 字节视图，不要求 NUL 结尾；v1 拒绝含 NUL 的 Text（`HN_EINVAL`），因为内部仍是 C 串。空文本允许 `ptr == NULL, len == 0` 或任意指针。
- `hn_val` 是**按值读、按指针传**的固定标签结构（普通 C struct，不是 opaque handle）：

```c
typedef enum hn_kind {
    HN_NULL = 0, HN_BOOL = 1, HN_INT = 2, HN_NUM = 3,
    HN_TEXT = 4, HN_RECORD = 5, HN_LIST = 6, HN_RESULT = 7
} hn_kind;

typedef struct hn_text { const uint8_t *ptr; size_t len; } hn_text;
typedef struct hn_val hn_val;
typedef struct { uint32_t field_count; const hn_val *fields; } hn_record;
typedef struct { size_t len; const hn_val *items; } hn_list;
typedef struct { uint8_t is_err; const hn_val *payload; } hn_result;

struct hn_val {
    uint32_t kind;      /* hn_kind；0..7 为 ABI 固定值 */
    uint32_t reserved;  /* 写 0；v1 不读 */
    union { uint8_t boolean; int64_t integer; double number; hn_text text;
            hn_record record; hn_list list; hn_result result; } as;
};
```

- 映射细则：`T?` 空 = `HN_NULL`，非空直接用 `T` 的标签（不套第二层）；`List<T>` / `record` 的每一元 / 字段都是 `hn_val`，record 字段按**声明顺序**，按结构相等而非名义类型身份；`Result<T,E>` 的 `payload` 指向 `Ok(T)` 或 `Err(E)` 的 `hn_val`（`is_err != 0` 时是 Err）；`Integer` 固定为与 `hi_int` 同宽的 `int64_t`（解释器 i128 超出 i64 的部分不在 ABI 内）。
- **边界校验**：wrapper 在进入函数体前按声明类型递归检查 `hn_val` 的 kind / 字段数 / result 分支，不合 → `HN_EINVAL` 且不执行函数体；合法后转成内部值（深拷贝）。只检查结构，不信任无效指针（UB）。
- 备选（未取）：给每个 record / List / Result 生成专属 C struct → 需要 per-type 头或手工镜像布局，且 0034 D8 的 7 种内部 Result 聚合会泄漏进 ABI；统一成 `hn_val` 标签树，宿主只依赖一份头。

## 四、所有权与 0040 arena（D4）

| 对象 | 所有者 | 寿命 / 释放 |
|---|---|---|
| 入参的 `hn_text` 字节、`hn_val` 图 | 宿主 | 只在本次调用期间借用；wrapper 入口复制 / 转成内部值，返回后宿主即可改动或释放 |
| `hn_ctx` 及其中所有分配 | 宿主创建 | `hn_ctx_new()` 到 `hn_ctx_free(cx)`；**`hn_ctx_free` 是唯一释放** |
| 出参的 Text 字节、list / record / result 的 `hn_val` 图、`hn_ctx_message` 文本 | `hn_ctx` | 到 `hn_ctx_free(cx)`；不许 `free()`、不许逐值释放；free 后所有出参立即悬空 |
| 标量出参（`int64_t *out` 等） | 宿主提供的槽 | 宿主决定；库只写一次 |

- 头文件最小入口：`hn_ctx *hn_ctx_new(void)`、`void hn_ctx_free(hn_ctx *cx)`、`void *hn_ctx_alloc(hn_ctx *cx, size_t n)`、`hn_text hn_ctx_message(hn_ctx *cx)`、`uint32_t hn_abi_version(void)`。
- 每个 `hn_ctx` 是一次导出调用（或一批调用）的**边界 arena**；`hn_ctx_alloc(cx, n)` 返回零初始化、8 字节对齐的块；跨界结果都由它分配。`hn_ctx_message(cx)` 返回 `hn_text`。ctx 之间独立，但**同一进程内调用必须串行**（现有运行时还有全局状态；v1 不承诺线程安全，也不支持重入 / 回调）。
- 与 0040 的协调：`hi_run_alloc` 的“当前运行边界 arena”由进程全局改为**可切换**：进入导出函数时切到 `cx`、返回时恢复；这次调用里的 List / 闭包环境 / record box / 临时字符串都从 `cx` 分配，`hn_ctx_free` 一次归还。`main` 的进程级 arena 与 `hi_init` / `atexit` 现有行为不变（只服务 exe）；**不要**把导出结果留在 `main` 的 arena（它只在进程结束时释放，宿主反复调用会一直涨）。
- 不采用逐值 free / 引用计数跨界 / 跨语言 GC。环引用于 0040 一视同仁：arena 内同批归还，不宣称一般意义 leak-free；ctx 释放后全部失效，这就是 0040 的“归还给 owner”。
- `--lib` 无 `main`：首次进入任一导出函数时幂等执行顶层初始化（与 main 同一套前段语句）；不调用 `hi_init()`（它会改宿主的 stdio 文本模式）。从 `main` 调用 extern 时用入口自建的默认 ctx（退出释放）；导出函数中调用 extern 传**同一个 `cx`**。
- extern 实现写出的聚合 / 文本在本次调用返回前有效即可（通常用 `hn_ctx_alloc` 分配，或用静态存储）；wrapper 返回前已复制成内部值。

## 五、错误与异常（D5）

- 运输层：导出函数返回 `hn_status`；`hn_ctx_message(cx)` 给出最近一次非 `HN_OK` 的 UTF-8 消息（到下一次调用 / free），`HN_OK` 时长度 0。宿主必须先看 status 再用 `out`（非 `HN_OK` 时 `out` 内容未定义）。
- 业务层：`Result<T,E>` 是普通返回值（`HN_RESULT`），宿主自己解包；不要折成 status。
- **不捕获运行期错误**：v1 不引入 `setjmp/longjmp`。除零、显式 `hi_runtime_error`、OOM 按现有路径打印并以 `exit(1)` 终止**宿主进程**；越界等未定义行为一如 0016 是 UB，不保证任何结果。要隔离就把调用放子进程；不要期待异常穿越 ABI。
- extern 方向：宿主实现返回非 `HN_OK` 视为契约违例 → Henosis 在该调用处按运行期错误终止；业务失败请用 `Result` 值。C++ 异常不得跨过 ABI 帧。

## 六、构建：--link、--lib 与 manifest（D6）

- `henosis build ... --link=<path>` 可重复；只收文件路径：`.c`（用同一 C 编译器编）、`.o` / `.obj`、`.a` / `.lib`；其他后缀或 `-l…` / 裸链接器参数 = error（不做任意旗标注入）。CLI 的 `--link` 相对当前目录。
- `henosis build ... --lib`：产静态链接归档（扩展名随平台工具链；`--out=` 可覆盖，默认 `<产物目录>/<名字>.*`），**不生成 `main`**，源码含 `main` 即错。`--lib` 与 `--link` 可同用；两者都仅 `--target=native` 有效。
- `henosis.toml` 的 `[build]` 新增 `link = ["native/host.c", "native/support.o"]`（字符串数组，路径相对清单目录，绝对路径 = error）。**CLI 一旦给出任何 `--link`，它整体取代清单的 `link` 数组**（沿用 0032 D6-3：CLI > 清单，不隐式合并）。除这一键外不改清单（不新增 `[ffi]` 段；`--lib` 只从 CLI 选）。
- 同步：manifest 已知键表 / 扩展 `toolchain.ts` 的已知键，`henosis describe` 与 LSP / formatter / lint 一如 0032 的纪律；`build --help` 补两行。

## 七、后端、解释器、WASM（D7）

- **C 与 LLVM 两个原生后端都必须实现同一 ABI**（同一映射表、同一 `ffi.h`、同一套宿主测试）；不允许“只有 C 后端能 extern”的静默缺口——不支持就报 `E-FFI-TARGET`。
- 解释器：`export fn` 当普通函数运行；一旦模块出现 `extern` 声明，`henosis run` 在运行前明确失败（提示仅原生链接构建可用）。`henosis check` 照常接受合法边界声明。
- **WASM：v1 一律拒绝**。`--target=wasm` 遇到任何 `extern` / `export` 声明或 `--link` 都在生成前报 `E-FFI-TARGET`，不产出 wasm。WASM 的线性内存 / import 名 / 分配器 ABI 另立 ADR。

## 八、安全边界

- 信任边界在**构建期**：程序能调用的宿主符号就是源码里 `extern fn` 声明的那些，全部经链接器解析；没有字符串查找 / 运行时注入，可用链接命令与符号表审计。没有沙箱：被链接代码与宿主同地址空间同权限；导出函数照常可用该后端支持的标准库读写文件 / 网络，`print` 直接写宿主 stdout / stderr。
- `hn_val` 形状校验只挡住按契约传错的标签；无效指针、`hn_ctx_free` 后的悬空指针、跨线程并发、重入都是 UB，宿主是可信调用方。
- 不装信号 / 异常屏障：运行期错误可让宿主进程退出（见 D5）；C++ 异常 / 宿主 `longjmp` 不得穿过 ABI 帧。需要隔离就不要同进程链接，改用子进程。
- `--link` 只接受文件路径并检查后缀，不接受以 `-` 开头的链接器选项（防参数注入、保持清单可移植）。

## 九、最小端到端示例

```c
/* host.c */
#include "henosis/ffi.h"
hn_ctx *cx = hn_ctx_new();
hn_val fields[2] = {{HN_INT, 0, {.integer = 3}}, {HN_INT, 0, {.integer = 4}}};
hn_val p = {HN_RECORD, 0, {.record = {2, fields}}};
hn_val out;
hn_status st = hn_v1_shifted(cx, &p, &out);  /* out.as.record.fields[0].as.integer == 10 */
hn_ctx_free(cx);
```

构建：`henosis build lib.henosis --lib --out=target/libcalc.a`；宿主 `clang -Iinclude host.c target/libcalc.a -o target/host`。反向（Henosis→宿主）：`extern fn host_bias() -> Integer`，宿主写 `hn_status host_bias(hn_ctx *cx, int64_t *out) { *out = 7; return HN_OK; }`，`henosis build app.henosis --link=host.c --out=target/app.exe`。

## 十、验收（实现必须带的测试）

1. **语法 / 诊断**：覆盖支持类型的正例无 fallback 且 format 幂等；缺标注、闭集外类型、`by ref`、kebab 名、重名、extern 带体 / export 缺体、`--lib` 里有 `main`、wasm 上 extern/export 都给非零退出 + 指名诊断；LSP 补全 / 大纲 / 语义高亮同步。
2. **export 全类型过宿主（C + LLVM 各一遍）**：Integer / Number / Boolean / Text（含空串与多字节）/ record（含嵌套）/ List / Result 的 Ok+Err / 可空 null+非空 / None / 空列表；宿主按 `hn_val` 读回并与期望逐项比较。
3. **extern**：宿主 C 实现被 `--link` 链接，`henosis build` 出的程序输出与解释器跑的“无 extern 版本”一致；`extern` 名按原名解析（不加 `hn_v1_`）。
4. **所有权探针**：同一 ctx 连续调用 N 次；`hn_ctx_free` 后探针显示 ctx 分配的 live 块回 0；跨 ctx 的返回指针互不影响；宿主释放入参后出参仍有效到 free；坏形状（kind 错 / 字段数错 / bool=2 / Text 含 NUL）返回 HN_EINVAL、函数体不执行、消息非空，随后正常调用仍 OK。
5. **错误契约**：导出函数里的 `Err(...)` 原样成为 `HN_RESULT`；除零触发既有进程退出（文档化，不要求可恢复）；extern 返回非 OK 让宿主进程按运行期错误退出。
6. **ABI 稳定**：`clang` 用 `ffi.h` 编宿主 + 两后端产物；`hn_abi_version() == 0x00010000`；`--link` 整体取代清单列表有单测；已有测试 / 三路对拍 / format / lint 基线不回归。

## 十一、明确不做

- 动态加载 / 插件：`dlopen` / `dlsym` / `LoadLibrary`、运行时注册表、字符串按名调用、宿主函数注入注册；extern 变量 / 常量（v1 只支持函数）。
- 自动头文件生成（无 per-project 头；只有固定 `include/henosis/ffi.h`）、C++ 绑定生成。
- 跨语言 GC、引用计数跨界、逐值 free、异常 / panic 捕获、回调 / 函数值 / 闭包跨边界。
- Map / Cell / class / interface / union / 泛型 / by-ref / varargs / 线程 / async / 模块级 ABI（ABI-01..05 仍不在此文）；WASM FFI。

## 十二、待 owner 裁决

1. **所有权**：接受“一 `hn_ctx` = 一边界 arena，`hn_ctx_free` 一次释放，出参不得逐值 free”（而不是逐值 release 或引用计数）？
2. **运行期错误**：接受 v1 中导出调用里的除零 / OOM / 显式 runtime error 按现有路径终止宿主进程，越界等 UB 维持 0016 口径（不引入 setjmp / 信号捕获）？
3. **语法 / 类型闭集**：接受 `extern` / `export` 名称必须 C 标识符（不折叠大小写）、边界只覆盖上述闭集、record 按声明顺序结构化？
4. **命名 / 构建**：`hn_v1_<name>` + `hn_abi_version()` + `--lib` 静态库 + `[build].link` 数组（CLI 整体覆盖）？
5. **解释器与 WASM**：接受含 extern 的程序不能 `run`、WASM 一律拒绝 FFI？

## 十三、被 accepted 之后

同步 `docs/architecture.md` 的 CLI / 后端说明；在 `docs/open-questions.md` 的 ABI 表把 ABI-01 拆出并标注本文范围；0040 P3 的“FFI 与 arena”引用本文的 ctx 契约；实现单独排期（本 ADR 不授权改码）。
