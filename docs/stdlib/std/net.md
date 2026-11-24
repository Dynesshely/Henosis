# net

HTTP 客户端：DNS、URL、TLS、超时。一次 `fetch` 就是一次请求，结果一律是 `Result`。

> ⚠️ 本页是 **API 承诺**，不是当前实现。实现到哪一步、哪些行为与承诺不符，见下方「当前实现」一节；
> 设计决定与分阶段计划见 [0030](../decisions/0030-net-api.md)。

## 入口

- `@std/net`（`import { fetch, Url } from @std/net`）。
- `Request` —— `url` / `method` / `headers` / `body` / `timeout` / `tls` / `followRedirects`。
- `Response` —— `status`（Integer，属性不带括号）/ `headers` / `url`。
- `Tls` —— `verify` / `roots` / `serverName`；`roots` 是 `Path` 列表，由 `fs` 读取。
- `NetError implements Error` —— 带 `kind`（`.dns` / `.connect` / `.tls` / `.timeout` / `.protocol` / `.status`）与 `url`。
- 闭合选项集：`net.method`（`.get` / `.head` / `.post` / `.put` / `.patch` / `.delete`）、`net.verify`（`.system` / `.pinned` / `.disabled`）。
- `body` 只接受 `String`（UTF-8）与 `List<Byte>`。

## 函数表

| 名称 | 签名 | 说明 |
|---|---|---|
| `fetch` | `net.fetch(req: Request) -> Result<Response, NetError>` | 唯一请求入口；默认跟随重定向，读全量响应头 |
| `resolve` | `net.resolve(host: String) -> Result<List<IpAddr>, NetError>` | DNS 解析；不缓存，不做负载均衡 |
| `Url.parse` | `Url.parse(s: String) -> Result<Url, NetError>` | 只接受绝对 URL，相对引用用 `Url.join` |
| `Url.join` | `Url.join(base: Url, ref: String) -> Result<Url, NetError>` | 按 RFC 3986 解析相对引用 |
| `Url.query` | `u.query(name: String) -> String?` | 查询参数；同名取第一个，缺席为 null |
| `Header.get` | `h.get(name: String) -> String?` | 名字大小写不敏感 |
| `Header.with` | `h.with(name: String, value: String) -> Header` | 不可变添加或覆盖，可链式 |
| `Response.text` | `r.text() -> Result<String, NetError>` | 依 `Content-Type` 的 charset 解码，缺省 UTF-8 |
| `Response.bytes` | `r.bytes() -> Result<List<Byte>, NetError>` | 原始响应体 |
| `Response.stream` | `r.stream() -> Iter<List<Byte>>` | 分块读；响应体只能消费一次 |

## 示例

```henosis
import { fetch, Url } from @std/net

fn getText(url: String) -> Result<String, Error> {
    let target = Url.parse(url)?
    let req    = Request(
        url: target,
        method: .get,
        timeout: Duration.seconds(10),          // 整次请求的总时长，含 DNS 与 TLS
        tls: Tls(verify: .system),
    )
    fetch(req)?.text()
}

fn isHealthy(url: String) -> Result<Boolean, Error> {
    let seed = Url.join(Url.parse(url)?, "/healthz")?
    let res  = fetch(Request(url: seed, method: .head))?   // HEAD 只探活，不读体
    res.status >= 200 and res.status < 300
}

fn main() {
    switch getText("https://example.com/items") {
        Ok(body) => print(body)
        Err(e)   => print("request failed: {e.message()}")
    }
}
```

## 当前实现（2026-11-24 实测）

> 本页的承诺保留不动。这里是「实现到哪一步」与「哪些行为与承诺不符」，按 `henosis run` 探针实测（本地回显服务，无外网）。

### 已可用（API 形态与上表不同）

| 当前 API | 返回 | 说明 |
|---|---|---|
| `Net.get(url, headers)` | `Result<HttpResponse, String>` | headers 是 `Map<String, String>`，键需小写 |
| `Net.post` / `Net.put` / `Net.delete` | 同上 | 无 `PATCH` / `HEAD`；`Net.patch(...)` 报未定义 |
| `Net.urlEncode(text)` | `String` | 严格值编码：空格 `%20`，只保留 `-._~` 与字母数字 |
| `HttpResponse` 字段 | `status` / `headers` / `body` | 无 `url` 字段；`isOk()` 可用 |

### 与承诺不符的行为（按严重度）

1. **入口不存在**：`fetch` / `Request` / `Response` / `Tls` / `Header` / `Url` / `resolve` 全部未定义；
   `NetError` 不存在，错误是单条 `String`（`e.message()` 恒等返回文本，没有 `kind` / `url` / `status`）。
2. **`import { ... } from @std/net` 不可用**：没有 `lib/std/net.henosis`，`@std/*` 一律报找不到模块；
   文档里的 import 行是「模块系统落地后」的形态。今天所有 std 能力都是内建分派。
3. **重复头丢值**：`headers` 是 `Map`。两条 `Set-Cookie` 变成两个同名键，`get("set-cookie")` 只拿到第一条，
   第二条值不可达；`values()` 里两条都显示第一条的值。
4. **头名大小写敏感**：存储时名字已小写，但 `get("Content-Type")` 得到 `null`（与承诺相反）。
5. **POST 强制 JSON**：`Net.post` / `Net.put` 收到 `String` 体时**覆盖**用户给的 `Content-Type` 为
   `application/json`；显式头不生效。
6. **`List<Byte>` 请求体被静默丢弃**：`Net.post(url, {}, [65, 66])` 以空体发出、且不带 `Content-Type`（不报错）。
7. **非 UTF-8 响应有损**：`body` 用有损 UTF-8 解码（`0xFF 0xFE 0x00 0x41` → 替换字符）；
   没有 `bytes()` 可取原字节。
8. **超时不可配**：写死连接 10s、读取 30s（`crates/henosis/src/net.rs`）；`Request.timeout` 无对应字段。
9. **响应无 `url`**：跟随重定向后拿不到最终地址；`r.url` 报「没有字段 url」。
10. **方法集缺 `PATCH` / `HEAD`**：上表承诺 7 种，实现只有 GET/POST/PUT/DELETE。
11. **TLS 开关不存在**：`Tls` 类型未实现；传输层默认校验证书（自签 / 过期证书都失败），
    但失败原因只能从字符串里读，没有 `kind = .tls`。

### 已确认可用的底层行为

- **默认跟随重定向**，上限 5 跳；超过返回错误（`Too Many Redirects`）。
- **4xx / 5xx 不报错**：返回 `Ok`，`status` 是真实状态码、`isOk()` 为 `false`
  （按 0013 的口径；与本页错误模型的冲突由 [0030](../decisions/0030-net-api.md) D1 裁决）。
- **证书校验默认开启**：`https://self-signed.badssl.com/` → `UnknownIssuer`；
  `https://expired.badssl.com/` → `certificate expired`。两者都只有字符串，没有 `kind`。
- **不读系统代理环境变量**：设了 `HTTP_PROXY` / `HTTPS_PROXY` 仍直连（「待定」里此项仍未定）。

### 语言侧前置依赖

[0030](../decisions/0030-net-api.md) 的设计要求以下几项语言能力，今天还缺：

- 封闭选项集成员未登记时，`switch .dns { .dns => … .tls => … }` 会走**最后一条**分支（`.dns` 被当成绑定名）；
- 记录载荷上 `e.message()` 报「未实现的方法 .message」；
- 记录体内联方法不生效（`extend` + 隐式字段可用）；
- 带载荷的 union（`TextBody(String)`）不能构造；
- `Map<String, List<String>>` 的 `>>` 解析失败。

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
