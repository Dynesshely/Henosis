# 0044 — Bytes：不可变的原始字节序列

- 状态：**proposed**（待 owner 裁决；未 accepted，没有代码依赖）
- 日期：2026-12-21
- 相关：0004（类型 / 字面量）、0016 / 0019（双原生后端）、0023（原生值模型）、0024（类型系统）、0030 D5.3（`bodyBytes`）、0033（抽象 `Ty`）、0038（列表）、0040（值语义 / arena）、0043（FFI ABI，**本文不修改它**）、KitX Workflow W4 / W5（Bytes 与 BlobRef）
- 事实基线：`fs.rs:199-200` 明写「语言里没有 Byte 类型」，`readBytes` 返回 `List<Integer>`（`fs.rs:397-411`）；`net.rs:1205-1231` 明确拒绝 `List<Byte>` 请求体；两个后端的 `bodyBytes` 字段是 `List<Int>`（`ir_to_llvm.rs:1645`）。KitX 探针 #11：解释器得到 `Ok([59, 32, …])`，原生报「尚未支持内建调用 Fs.readBytes」。

## 一、问题与范围

当前「字节」只能退化为「每个元素一个整数的 List」：解释器每个元素是一个 48 字节 `Value`，
原生每个元素是 8 字节 `hi_int`。1 MiB 文件因此至少占 8 MiB（解释器 48 MiB），而且：

| 后果 | 证据 |
|---|---|
| 二进制请求体发不出去 | `net.rs:1224-1231` 直接返回 `Err(.protocol)` |
| 原生 `Fs.readBytes` 不可用 | KitX 探针 #11：build 报「尚未支持内建调用」 |
| `BlobRef` 只能存引用字符串 | Workflow 评估 W5：`{digest,size,mediaType}` record，字节外置 |

本文只定**语言值 + 三路表示 + 最小二进制 API + 外部边界**；流式与零拷贝明确不在本期（见 §十一）。

## 二、D1 语义

- `Bytes` 是 **0..N 个字节的不可变序列**，N 是字节数；没有编码、字符边界或 grapheme 概念。
  它不是 `Text` 的子类型，`Text` 也不是它的视图：`Text` 仍是 UTF-8 + grapheme 语义（`text.md`）。
- **不可变**：没有 `b[i] = x`、没有 builder、没有 `append` 原地写。所有变换返回新值。
- **共享句柄**：绑定、传参、返回、放进容器都共享同一块只读 buffer，不复制；`clone()` 对 `Bytes` 等价于身份复制（值不可变，无需深拷贝）。
- **相等**：`==` 按内容逐字节比较（与 `List` 的内容相等一致），不是指针比较。没有大小比较。
- **长度与索引**：`.length` 是字节数（`Countable` 属性）；`b[i]` 取第 i 个字节，返回 `Integer`（0–255），越界是**运行期错误**（带行号，同 `List`）；`b.get(i) -> Integer?` 越界为 `null`。
- **切片**：`b.slice(from, to) -> Bytes` 左闭右开，越界钳制（同 `List.slice` / `Text.slice`）；**复制一份**，不与源共享底层数组（零拷贝留待以后）。
- **打印**：`print(b)` 输出可回读的字面量形式 `b"..."`；可打印 ASCII（0x20–0x7E）原样，反斜杠、双引号、换行、回车、制表与 NUL 用字面量转义，其余字节一律 `\xNN`（小写两位十六进制）。空值打印 `b""`。
  这个形式是**唯一规范文本**，三路逐字节对拍以它为准。

## 三、D2 类型与字面量

- 类型拼写 `Bytes`，无简写；P0 支持 `Bytes?`、record 字段、函数参数 / 返回与 `Result<Bytes, E>`。`List<Bytes>` / `Map<Text, Bytes>` 的容器表示另立步骤（原生需要新的列表类型）；在此之前给明确诊断，不静默退化。
- **不新增 `Byte` 标量类型**：元素访问仍给 `Integer`，取值域由构造与下标保证。这样不牵动标量打印、FFI 与类型系统。
- 字面量 `b"..."`：
  - 只做**字节串**，不做插值：`{` 就是普通字节，`\{` 不需要。
  - 转义：`\\`、`\"`、`\n`、`\r`、`\t`、`\0`、`\xNN`（恰好一个字节）；其余 `\` 序列是编译期错误。
  - 非 ASCII 源码字符按其 **UTF-8 编码**进入字节串（源文件本身是 UTF-8，0004「源码编码」）；例如 `b"é"` 是两个字节 `c3 a9`。
  - 不支持多行 `b"""..."""`（要用就写多个字面量再 `concat`）。
- 构造 / 转换（均为普通静态成员，不是语法）：

| 成员 | 签名 | 说明 |
|---|---|---|
| `fromHex` | `Bytes.fromHex(s: Text) -> Result<Bytes, Text>` | 只接受偶数个十六进制数字；失败给可读原因 |
| `fromBase64` | `Bytes.fromBase64(s: Text) -> Result<Bytes, Text>` | RFC 4648 标准字母表，要求补位；不接受 URL-safe |
| `fromList` | `Bytes.fromList(xs: List<Integer>) -> Result<Bytes, Text>` | 逐个校验 0–255；迁移旧代码用 |
| `to(.hex)` | `b.to(.hex) -> Text` | 小写、无分隔、无前缀 |
| `to(.base64)` | `b.to(.base64) -> Text` | 标准字母表、带补位 |
| `toList` | `b.toList() -> List<Integer>` | 每个元素 0–255；显式、O(n) |
| `concat` | `b.concat(other: Bytes) -> Bytes` | 新 buffer，O(n) |
| `isEmpty` | `b.isEmpty() -> Boolean` | `Countable` 方法 |

`Text` ↔ `Bytes` 只走显式方法：`s.bytes() -> Bytes`（UTF-8 编码，全函数）与
`b.text() -> Result<Text, Text>`（**严格** UTF-8 解码；非法序列返回 Err，绝不做替换字符解码）。

## 四、D3 三路表示

| 层 | 表示 | 关键约束 |
|---|---|---|
| 解释器 | `Value::Bytes(Arc<[u8]>)` | `Arc` 克隆 O(1)；`Send + Sync` 保持（`value.rs:81-84`）；`deep_clone` 复用同一 `Arc` |
| MIR | `SigType::Bytes`（`Ty` 别名） | 与 `Text` / `List` 并列的抽象类型；`describe()` 输出 `Bytes`；所有穷尽匹配会编译期报错，逐个补 |
| C | `typedef struct { hi_int len; const unsigned char *data; } hi_bytes;` | 数据来自 `hi_run_alloc`（§五）或静态字面量；**不逐值 free**；运行时入口用 `(hi_int len, const unsigned char *data)` 两参数（沿用 `hi_print_slist_fields` 的 Windows x64 ABI 规避，`0019`） |
| LLVM | `%hi_bytes = type { i64, i8* }` | 与 C 逐字段一致，复用同一份运行时（`ir_to_llvm.rs:38-39` 的既有分工）；聚合按指针 / 槽传递，不按值跨 ABI |
| WASM | 复用 C 结构，指针为线性内存偏移 | **本期明确拒绝**：`--target=wasm` 遇到 Bytes 给 `E-BYTES-TARGET`（`wasm_unsupported` 加标记），不产出半坏的 wasm |

运行时最小入口（C 与 LLVM 同名，避免两套语义）：`hi_bytes_new(len)`、`hi_bytes_from_static(len, data)`、
`hi_bytes_slice(len, data, from, to)`、`hi_bytes_concat(...)`、`hi_bytes_equal(...)`、`hi_print_bytes(...)`。

`Result<Bytes, E>` 与 `Bytes?` 不套用只装 `hi_int` 的旧聚合：照 `0034` D8 / n01 新增 `hi_bytes_result` 与 `hi_opt_bytes`（`{ has, hi_bytes }`），运行时入口按拆字段形状提供。

## 五、D4 内存与所有权（0040）

- 解释器：`Arc<[u8]>` 引用计数；最后一个句柄释放时归还。与 0040 的「共享句柄」一致，不引入 GC 或借用检查。
- 原生：所有运行时构造的 buffer 从**当前运行边界 arena**（`hi_run_alloc`，`0040` P2 / `0043` D4 的 `hn_ctx`）分配，
  直到 `main` 末尾 / `hi_run_arena_release()` / `hn_ctx_free()` 一次性归还。**没有逐值释放，也不宣称 leak-free。**
  切片与 `concat` 也走 arena（各自新块），因此不存在子 buffer 的所有权问题。
- 传参 / 返回 / 字段只复制 `{len, data}` 两个机器字，不复制字节；不可变保证别名安全。
- 已知代价（必须写进文档，不掩盖）：长时间运行的进程反复读取大文件，arena 会持续增长到运行边界结束。
  这是 0040 现有模型的代价，不是 Bytes 独有；需要「读一块放一块」时等后续的流式 ADR（§十一 明确不在本期）。

## 六、D5 Fs / Net / Process

| 入口 | 本期签名 | 迁移 / 说明 |
|---|---|---|
| `Fs.readBytes` | `Fs.readBytes(path: Text) -> Result<Bytes, FsError>` | 由 `List<Integer>` 改为 `Bytes`；原始字节，不做解码 |
| `Fs.writeBytes` | `Fs.writeBytes(path: Text, content: Bytes) -> Result<None, FsError>` | 只收 `Bytes`；旧 `List<Integer>` 用 `Bytes.fromList` 迁移 |
| `Request.bodyBytes` | `bodyBytes: Bytes?` | 与 `body` 互斥；两者都非 `null` → `Err(.protocol)`；空 `Bytes` 表示零长度体，不是「无体」 |
| `Response.bodyBytes` | `bodyBytes: Bytes?` | `null` = 未读取 / 流式（本期不会出现）；空 `Bytes` = 服务端返回零长度 |
| `r.bytes()` | `r.bytes() -> Result<Bytes, NetError>` | P1 恒 `Ok`；非 UTF-8 不再有损解码，`r.text()` 返回 `Err(.protocol)` |
| `Net.post` 等旧别名 | 第三参数接受 `Bytes` | 旧 `List<Byte>` 写法移除；错误消息不再提 `List<Byte>` |
| `Exit` | 新增 `e.stdoutBytes() -> Bytes`、`e.stderrBytes() -> Bytes` | `stdout` / `stderr` 仍是严格 UTF-8 文本；二进制消费者显式取字节。`Process.run` 目前仅解释器，原生落地时同步 |
| `Child.write` | 新增 `c.writeBytes(b: Bytes) -> Result<None, ProcessError>` | 与 `write(Text)` 并列；`stdin` 必须是 `.pipe` |

`Fs.read` / `Fs.write` / `Response.text` 保持文本语义，**不做自动编码猜测**。

## 七、D6 Json / BlobRef 边界

- `Json` 的六个变体没有 Bytes。`Json.of(b)` 与 `Json.serialize(b)` 一律**明确失败**（运行期错误 / `Err`，消息说明先转 `to(.hex)` / `to(.base64)`），
  **绝不隐式 Base64**：隐式编码会让同一个字节串在不同序列化路径下得到不同文本，且调用方无法从 JSON 反推编码。
- `Json.parse` 的目标类型不能是 `Bytes`；要拿字节走 `Json.parse` 到 `Text` 再 `Bytes.fromBase64`。
- BlobRef 保持 Workflow 侧的一等**引用**：`record BlobRef { digest: Text, size: Integer, mediaType: Text? }`，不是 `Bytes` 的包装。
  规则：**BlobRef 进 IR 只存摘要，Bytes 不进 IR**（Workflow W5）。Henosis 核心不提供 Blob 存储 / 摘要算法；
  `BlobRef -> Bytes` 的物化由宿主显式调用（建议 `readBytes(ref) -> Result<Bytes, BlobError>`），并必须在物化前检查 `size` 上限。
- 任何「Bytes 自动变 BlobRef」或「BlobRef 自动变 Bytes」的隐式转换都不做；跨边界必须显式、可审计。

## 八、D7 错误与可空

| 情况 | 行为 |
|---|---|
| `b[i]` 越界 / 负数 | 运行期错误，带行号；不返回 0 |
| `b.get(i)` 越界 | `null` |
| `slice(from, to)` 越界 | 钳制到 `[0, length]`；`from > to` 得到空 |
| `b.text()` 非法 UTF-8 | `Err(Text)`；不产生替换字符 |
| `fromHex` / `fromBase64` / `fromList` 非法 | `Err(Text)`，说明第一个非法位置或原因 |
| 分配失败 / 超大 buffer | 运行时致命错误（原生 `exit(1)`，解释器报错）；**不返回截断值** |
| 空值 | 空 `Bytes` 合法且不等于 `null`；只有确实可能缺席的位置才用 `Bytes?` |

`Result` 的错误载荷暂用 `Text`（与 `Json.stringify` 的既有形状一致），不新增 `BytesError` record；
若后续需要 `kind` 分类，再以新 ADR 增补，不改变 `Ok` 侧类型。

## 九、D8 版本与迁移

- 这是 **0.x 的破坏性变更**：`Fs.readBytes` / `Fs.writeBytes`、`Request.bodyBytes` / `Response.bodyBytes`、`r.bytes()` 的字节表示从 `List<Integer>` 改为 `Bytes`。
- 不按返回类型重载（语言只按参数类型决议）；因此不保留同名的 `List<Integer>` 版本。迁移路径：
  `Fs.readBytes(p)?.toList()`、`Bytes.fromList(xs)?`、`r.bytes()?.toList()`。
- 文档同步：`docs/stdlib/std/fs.md` / `net.md` / `process.md` 中所有 `List<Byte>` 改为 `Bytes`；`docs/roadmap.md` 的缺口表补一行；
  `henosis describe --json` 的内建类型表新增 `Bytes`（Workflow 评估依赖这张表）。
- 工具链按 AGENTS.md 同步：解析器（`b"…"` 字面量）、LSP 语义高亮 / 补全、Linter（`Bytes` 与 `Text` 混用、`b[i]` 常量越界）、Formatter（`b` 与引号之间不得有空格，字面量转义保持原样）。
- 实现分两步：**P0**（本 ADR）= 类型 + 字面量 + 解释器 + `Fs` + 两个原生后端 + 打印 / 相等；**P1** = `Net` / `Process` / `describe` / WASM 拒绝诊断。FFI（0043）不在本期。

## 十、D9 最小验收测试

| # | 测试 | 通过判据 |
|---|---|---|
| 1 | 字面量与转义 | `b"\x00\xffA"` 长度 3，`b[0] == 0`，`b[2] == 65`；`b"é"` 长度 2；`b""` 长度 0；非法 `\q` 编译失败 |
| 2 | 打印 / 回读 | `print(b"\x00\xffA\n")` 输出 `b"\0\xffA\n"`；三路输出逐字节一致 |
| 3 | 文本边界 | `"héllo".bytes()` 长度 6 且 `.text()? == "héllo"`；`b"\xff".text()` 是 `Err` 而非替换字符 |
| 4 | 切片 / 相等 | `slice` 越界钳制、`from > to` 为空；`slice` 结果与源 `==`；`==` 按内容比较（不是指针） |
| 5 | Fs 往返 | 写入 0–255 全字节到临时文件，`readBytes` 读回 `==`；非法 UTF-8 文件 `read` 报 `.invalidEncoding`、`readBytes` 成功 |
| 6 | Net 二进制 | POST `b"\x00\x01\xff"`，服务端收到同样字节；响应非 UTF-8 时 `r.bytes()` 原样、`r.text()` 为 `Err` |
| 7 | 原生内存 / 生命周期 | 1 MiB `readBytes` 的 arena 峰值约为 1 MiB（不是 8 MiB / 48 MiB）；arena 释放后 live 块回 0；不逐值 free |
| 8 | 迁移 / 工具链 | 旧 `List<Integer>` 写法给明确诊断；`describe --json` 含 `Bytes`；`--target=wasm` 的 Bytes 程序给 `E-BYTES-TARGET` |

## 十一、明确不做

- 流式读写、`Iter<Bytes>`、`Bytes` 分块、背压、`Fs.open` 的二进制模式。
- `List<Bytes>` / `Map<Text, Bytes>` 的容器表示（原生需要新列表 / 值槽；先拒绝，不用 `List<Integer>` 兜底）。
- 零拷贝：不做 `(ptr, offset, len)` 视图、不做 mmap、不做「切片共享底层 buffer」；本期切片一律复制。
- 可变 Bytes / builder / 就地 `append`。
- `Byte` 标量类型、位运算专用类型、端序打包 / 解包（`Integer` 已有 `to(.hex)`，端序 API 另议）。
- 编码转换（UTF-16 / GBK / Latin-1）、压缩、哈希、加密、Base64 之外的文本编码。
- Json 原生 bytes 变体、BlobRef 内联到 IR、Blob 存储 / 摘要算法。
- FFI 的 Bytes 编组（0043 v1 闭集不含 Bytes；若需要，另立 0043 扩展或新 ADR）。

## 十二、待 owner 裁决

1. **不可变 + arena 生命周期**：接受原生侧「buffer 活到运行边界 / `hn_ctx_free`，不逐值释放」，而不是现在就给 Bytes 加引用计数？
2. **切片复制**：接受 `slice` 为 O(n) 复制（换来零所有权复杂度），把零拷贝视图留到流式阶段？
3. **不引入 `Byte` 标量**：接受 `b[i] -> Integer`，`fromList` 做 0–255 校验；而不是新增 `Byte` 类型？
4. **字面量**：接受 `b"..."`（非 ASCII 按 UTF-8、无插值、`\xNN` 单字节），以及打印用同一套转义作为规范文本？
5. **破坏性迁移**：接受 0.2 直接改返回类型、不保留 `List<Integer>` 同名重载（只给 `toList` / `fromList` 迁移口）？
6. **外部边界**：接受 Json 拒绝 Bytes（要求显式 Base64/Hex）、BlobRef 只作引用且物化由宿主显式调用？

## 十三、被 accepted 之后

按 §九 的两步排期实现；同步 `docs/stdlib`、`docs/roadmap.md` 与 `describe --json`；
在 `docs/open-questions.md` 记录「Bytes 流式 / 零拷贝 / FFI 编组」为后续项，不把它们混进本期。
