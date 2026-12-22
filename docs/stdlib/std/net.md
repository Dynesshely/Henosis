# net

HTTP 客户端：DNS、URL、TLS、超时。一次 `fetch` 就是一次请求，结果一律是 `Result`。

> ⚠️ 本页是 **API 承诺**，不是当前实现。实现到哪一步、哪些行为与承诺不符，见下方「当前实现」一节；
> 设计决定与分阶段计划见 [0030](../decisions/0030-net-api.md)。

## 入口

- 门面 `Net` / 类型 `Url` / `Header` / `Request` / `Response`：**内建，不需要 `import`**。
  `import` 的花括号点名写法（点 `@std/net` 的 `fetch` / `Url`）当前**不生效**——解析通过、运行期不产生绑定；直接用 `Url.parse(...)` / `Net.get(...)` / `fetch(...)`。
- `Request` —— `url` / `method` / `headers` / `body` / `bodyBytes` / `timeout` / `tls` / `followRedirects`；缺字段为 null，缺省语义在 `fetch` 入口。
- `Response` —— `status`（Integer，属性不带括号）/ `headers` / `url` / `body` / `bodyBytes`。
- `Url` —— `scheme` / `userinfo` / `host` / `port` / `path` / `query` / `fragment`，字段是解析后的分量。
- `Header` —— `entries: List<HeaderEntry>`；`HeaderEntry` —— `name` / `value`。保序、保重复，名字存小写。
- `Tls` —— `verify` / `roots` / `serverName`；`roots` 是 `Path` 列表，由 `fs` 读取。
- `NetError implements Error` —— 带 `kind`（`.dns` / `.connect` / `.tls` / `.timeout` / `.protocol` / `.status`）、`url`、`status: Integer?` 与 `detail`（`message()` 返回它）。
- 闭合选项集：`net.method`（`.get` / `.head` / `.post` / `.put` / `.patch` / `.delete`）、`net.verify`（`.system` / `.pinned` / `.disabled`）。
- `body` 接受 `String`（UTF-8）；`bodyBytes` 接受 `Bytes`（原始字节）。二者互斥，同时给出返回 `Err(.protocol)`。

## 函数表

| 名称 | 签名 | 说明 |
|---|---|---|
| `fetch` | `net.fetch(req: Request) -> Result<Response, NetError>` | 唯一请求入口；默认跟随重定向，读全量响应头 |
| `resolve` | `net.resolve(host: String) -> Result<List<IpAddr>, NetError>` | DNS 解析；P3 落地，P1 未实现 |
| `Url.parse` | `Url.parse(s: String) -> Result<Url, NetError>` | 只接受绝对 URI；失败一律 Err，不抛 |
| `Url.join` | `Url.join(base: Url, ref: String) -> Result<Url, NetError>` | 按 RFC 3986 §5.2 strict 解析相对引用 |
| `Url.query` | `u.query(name: String) -> String?` | 查询参数；同名取第一个，缺席为 null |
| `Url.queryAll` | `u.queryAll(name: String) -> List<String>` | 同名参数的全部值，按线上顺序；缺席是空列表 |
| `Header.get` | `h.get(name: String) -> String?` | 名字大小写不敏感；重复头取第一条 |
| `Header.getAll` | `h.getAll(name: String) -> List<String>` | 全部同名值，保序（重复头必须用它） |
| `Header.with` | `h.with(name: String, value: String) -> Header` | 不可变**追加**一条（保留重复），可链式 |
| `Header.set` | `h.set(name: String, value: String) -> Header` | 不可变**替换**全部同名条目，可链式 |
| `Response.text` | `r.text() -> Result<String, NetError>` | 严格 UTF-8 解码；非 UTF-8 返回 Err |
| `Response.bytes` | `r.bytes() -> Result<Bytes, NetError>` | 原始响应体字节（P1 恒为 Ok） |
| `Response.isOk` | `r.isOk() -> Boolean` | 200..=299 的派生读法（属性写法 `r.status` 仍是唯一事实） |
| `Response.stream` | `r.stream() -> Iter<List<Byte>>` | 分块读；P3 落地，P1 未实现 |
| `NetError.message` | `e.message() -> String` | 返回 `detail`（面向人的说明） |

## 示例

```henosis
fn getText(url: Text) -> Result<Text, Error> {
    let target = Url.parse(url)?
    let req    = Request(
        url:     target,
        method:  .get,
        timeout: Duration.seconds(10),          // 整次请求的总时长，含 DNS 与 TLS
        tls:     Tls(verify: .system),
    )
    let res = fetch(req)?               // 4xx / 5xx 也是 Ok，用 res.status 判断
    res.text()
}

fn isHealthy(url: Text) -> Result<Boolean, Error> {
    let seed = Url.join(Url.parse(url)?, "/healthz")?
    let req  = Request(url: seed, method: .head)                    // HEAD 只探活，不读体
    let res  = fetch(req)?
    Ok(res.status >= 200 and res.status < 300)   // 声明了 Result，要自己包回 Ok
}

fn main() {
    switch getText("https://example.com/") {
        Ok(body) => print(body.split("<title>")[1].split("</title>")[0])
        Err(e)   => print("request failed: {e.message()}")
    }

    switch isHealthy("https://example.com") {
        Ok(ok) => print("healthy: {ok}")
        Err(e) => print("failed: {e.message()}")
    }
}
```

## 当前实现（2026-11-25）

> P1 已落地**解释器**实现（[0030](../decisions/0030-net-api.md) D1–D7）。两个原生后端的边界见本节末尾。

### P1 边界一览

| 能力 | P1 状态 |
|---|---|
| `Url` / `Header`（含 `HeaderEntry`）/ `Request` / `Response` / `NetError` | ✅ 解释器已落地，record 形状与上方承诺一致 |
| `Url.parse` / `Url.join` / `Url.query` / `Url.queryAll` | ✅ 自研 RFC 3986；`join` 按 §5.2 strict，§5.4 官方表 42 条全部通过 |
| `Header.get` / `getAll` / `with` / `set` | ✅ 保序、保重复；名字小写、查值大小写不敏感 |
| `fetch(Request)` | ✅ 唯一入口；4xx / 5xx 返回 `Ok(Response)` 并用 `status` 判断 |
| `Response.text` / `bytes` / `isOk` | ✅ 严格 UTF-8；原字节在 `bodyBytes` / `bytes()` |
| `NetError.message()` | ✅ 内建分派返回 `detail` |
| `Tls` | ✅ 只支持 `.system`（默认；内置根 + 校验主机名） |
| `Net.get` / `post` / `put` / `delete` / `urlEncode` | ✅ 过渡别名保留（**P2 删除**），内部转 `fetch` |
| `Tls(.pinned)` / `Tls(.disabled)` | ❌ P1 未落地：显式写会得到 `Err(kind: .protocol)` 并说明原因（**绝不静默关闭校验**；0030 D6 / P3） |
| `Response.stream()` / `resolve` / TLS 固定证书 | ❌ P2/P3，不在 P1 |
| `@std/net` 模块文件 | ❌ 仍不存在；**今天全部走内建分派**。`import` 花括号点名 `@std/net` 的写法只被解析（`ImportBinding` 归 `DeclOnly`），运行期不产生绑定 —— 写了也拿不到 `fetch` / `Url`，直接用内建名 |

### 修掉的三个静默错误（0030 §1.2）

| 旧行为（修前实测） | 现行为（修后） |
|---|---|
| `Net.post(url, {}, [65, 66, 67])` 以空体发出、且不带 `Content-Type` | `Err(kind: .protocol)`，`detail` 要求把字节改用 `Bytes` 放进 `bodyBytes`（旧 `List<Integer>` 写法不再被接受） |
| POST / PUT 的 `Content-Type` 被强制覆盖成 `application/json`（显式头无效） | 调用方给的 `Content-Type` 原样发出；缺省才补 `text/plain; charset=utf-8` |
| 非 UTF-8 响应体被有损解码成替换字符（`FF FE 00 41` → 4 个字符），原字节丢失 | `body` 为空串、`text()` 返回 `Err(.protocol)`、`bytes()` 与服务器字节完全一致 |

### 旧 API 的过渡形态（P2 删除）

| 当前 API | 返回 | 说明 |
|---|---|---|
| `Net.get(url, headers)` | `Result<Response, NetError>` | headers 接受 `Header`，也兼容旧的 `Map<String, String>` |
| `Net.post` / `Net.put` / `Net.delete` | 同上 | 内部转 `fetch(Request(...))`，与 `fetch` 同一个 `Response` |
| `Net.urlEncode(text)` | `String` | 严格值编码：空格 `%20`、`+` 编成 `%2B`，只保留 unreserved |

### 重定向与超时（0030 D7）

- `timeout` 是**整次请求的总预算**（DNS + 连接 + TLS + 发送 + 读完响应体），默认 30s；超时返回 `Err(kind: .timeout)`，不返回半截响应。
- 默认跟随重定向、上限 5 跳；301/302/303 把非 GET/HEAD 改成 GET 并丢 body；跨 origin 剥离 `Authorization` / `Cookie`。
  307/308 带 body 的请求当前不跟随（ureq 的边界，P2 补齐）。
- 不读 `HTTP_PROXY` 等系统代理环境变量（本机代理会劫持 `127.0.0.1`）。

### 已确认可用的底层行为

- **4xx / 5xx 不报错**：返回 `Ok(Response)`，`status` 是真实状态码、`isOk()` 为 `false`（0030 D1）。
- **证书校验默认开启**：自签 / 过期证书失败时映射成 `Err(kind: .tls)`，`detail` 保留底层原因（如 `UnknownIssuer`）。
- **不读系统代理环境变量**：设了 `HTTP_PROXY` / `HTTPS_PROXY` 仍直连。

### 原生后端边界

C / LLVM 没有 HTTP/TLS 运行时，因此 `fetch` / `Response.stream()` / `resolve` 属于对外的
**C 级**：在编译期明确报错，文案指向 [0030](../decisions/0030-net-api.md)，不生成网络调用、
不静默降级（0030 D8 的 C 级）。

`Request` / `Response` / `Tls` **构造器**不属于这个 C 边界：按 #27 Option B，它们是
**B 级的三路承诺**，并已由 `32f2d3e` 在解释器、C 与 LLVM 三路实现（含缺省 null 与字段读取）。
它们不再被原生后端拒绝，`hdr/q1` 也已从 BUILD_FAIL 转为 SAME。

**2026-12-21 现状**（`ae9ae27` 之后，#27 Option B 决定，`32f2d3e` 实现）——B 级已全部落地：

| 能力 | 解释器 | C | LLVM |
|---|---|---|---|
| `Result<记录>` 的载荷 | ✅ | ✅ | ✅ |
| `Url.parse` / `Url.join` / 七个字段 | ✅ | ✅ | ✅ |
| `NetError` 的 `kind` / `url` / `status` / `detail` / `message()` | ✅ | ✅ | ✅ |
| `Header()` 构造 / `entries` / `length` | ✅ | ✅ | ✅ |
| `Header.get` / `getAll` / `with` / `set` | ✅ | ✅ | ✅ |
| `Request` / `Response` / `Tls` 构造（B：P2 三路承诺，`32f2d3e` 已实现） | ✅ | ✅ | ✅ |
| `fetch`（C：不在三路承诺内；`resolve` / `Response.stream()` 仍留 P3） | ✅ | ❌ | ❌ |

原生侧现在分两套 ABI（**有意的**）：C 后端按值传 `hi_rlist` 结构体（同一翻译单元，
没有跨 ABI 问题）；LLVM 侧一律走 `_ptr` 出参（0019：Windows x64 上跨 ABI 的结构体
传参 / 返回不可靠）。所以运行时里有 `hi_header_get` 与 `hi_header_get_ptr` 两组入口。
**底层形状跟着各自调用方的 ABI 安全边界走，风格统一是次要的。**

原生侧现在**只**拒绝 `fetch` / `Response.stream()` / `resolve`（**C 级，不在三路承诺内**；
后两者仍留 P3）；`Request` / `Response` / `Tls` 构造已由 `32f2d3e` 实现，不再被拒绝。
**不要为了「三路一致」把 `fetch` 降级成返回字符串**——那会同时毁掉错误模型与 0013 的语义。

### 实测工具

探针与本地回显服务不入库（工作区 `.meta/dynesshely/henosis/probes/`）：200 / 404 / 302、双 `Set-Cookie`、
非 UTF-8 体、DNS 失败、自签 / 过期证书、重定向环、`HTTP_PROXY`。

## 边界（不做什么）

- 只做客户端：监听、路由、中间件归 `extra/server`，`net` 不提供任何服务端 API。
- 不解析 `JSON` / `XML` / `form` 体 —— 交给 `json` 与对应 `extra` 解码器；`net` 只给 `String` 或字节。
- 不落盘、不做断点续传：存文件由调用方把 `Response.stream` 接到 `fs` 的句柄上。
- 不做重试、退避、并发限流、代理池 —— 属策略层（`extra/retry`）；`fetch` 调用一次就是一次请求。
- 不做证书签发与密钥管理 —— 归 `extra/crypto`；`net` 只消费 `Tls` 配置。
- 不做 WebSocket / SSE 等长连接协议 —— 归 `extra/ws`，避免与请求/响应模型混在一条 API 上。

## 待定

- 取消与背压：`Response.stream` 中途停止时的语义（依赖 0004 的取消相关开放项）。
- 系统代理的默认行为（是否读 `HTTP_PROXY` / `NO_PROXY` 环境变量）。
- HTTP/2 与连接池是否属于标准库面，还是留给 `extra`。
- `timeout` 字段用 `Duration` 的构造以 `time` 模块为准（本文件按 `Duration.seconds` 书写）。
