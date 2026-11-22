# net

HTTP 客户端：DNS、URL、TLS、超时。一次 `fetch` 就是一次请求，结果一律是 `Result`。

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
