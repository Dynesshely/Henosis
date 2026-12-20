# 0030 — Net：URL、Header、请求/响应模型与三路边界

- 状态：设计已定（P1 未实现；现状与差距见 §1）
- 日期：2026-11-24

本文件取代 [0013](0013-network.md) 中**语言侧 API 面**的那一半（`Net.get` / `Net.post` / `Net.put` / `Net.delete` / `HttpResponse`），
保留 0013 的实现取舍（绑 `ureq` + `rustls`、只有客户端、4xx/5xx 不算错误、不解析 JSON）。
`docs/stdlib/std/net.md` 是 API 承诺，本文说明它怎么落、落到什么程度、以及哪些承诺今天兑现不了。

## 1. 现状：文档承诺 vs 实测（2026-11-24）

### 1.1 探针方法

只读实测：`henosis run` 跑下列探针，配一个本地回显服务（`127.0.0.1:56895`，Node `http`，提供 200 / 404 / 302 / 重定向环 / 双 `Set-Cookie` / 非 UTF-8 体）。
探针与回显服务放在工作区 `.meta/dynesshely/henosis/probes/`，不进仓库。以下「证据」列是探针编号与实测输出摘录。

### 1.2 差距表

| API / 行为 | `net.md` 的承诺 | 实测 | 证据 |
|---|---|---|---|
| 入口 `fetch(Request)` | 唯一请求入口 | `fetch` / `Request` / `Response` / `Tls` / `Header` / `Url` 全部未定义 | p09 `未定义的变量 Url`；p10/p11/p12 |
| 实际入口 | — | `Net.get(url, headers)` / `post` / `put` / `delete` / `urlEncode`，即 0013 的旧面 | eval.rs:2802-2820 |
| `Url.parse` / `Url.join` | `Result<Url, NetError>`，RFC 3986 | 不存在；无法构造 `Url` | p09 |
| `Url.query(name)` | 同名取第一个 | 不存在 | p09 |
| `Header.get` 大小写不敏感 | 承诺 | 响应头是 `Map<String, String>`，键已小写；`get("Content-Type")` 得 `null` | r03 |
| 重复头（`Set-Cookie`） | 可读全部 | Map 里放两条同名键；`length`=7、`get` 只拿到第一份、第二份值不可达 | s01/s02：`values()` 两个 `a=1; Path=/` |
| `Request` 字段（timeout / tls / followRedirects） | 有 | 无此类型；超时写死（connect 10s / read 30s） | net.rs:70-73 |
| `Response` 字段 `url` | 有 | `HttpResponse` 只有 `status` / `headers` / `body`，`r.url` 报 `没有字段 url` | net.rs:24-33；z03 |
| `Response.text()` / `bytes()` / `stream()` | 有 | 不存在；只能读 `body` 字符串 | q01 |
| `Tls`（默认安全） | `verify` 默认安全 | 类型不存在；但传输层默认**校验证书**（自签 / 过期证书均失败） | p11；w02/w03 |
| `NetError` + `kind` / `url` / `message()` | 结构化错误 | 错误是单条 `Text`（含英文底层报错），无 `kind`，`e.message()` 恒等取文本 | p07/p08/s05 |
| 4xx / 5xx | net.md 的错误模型暗示可失败 | 返回 `Ok(HttpResponse)`，`status`=404、`isOk()`=false | p02 |
| `body: List<Byte>` | 接受 | 被**静默丢弃**，请求以空体发出且无 `Content-Type` | z01 |
| POST 的 `Content-Type` | 调用方指定 | 强制覆盖成 `application/json`（用户传 `text/plain` 也无效） | net.rs:84-86；q02 |
| 非 UTF-8 响应体 | `bytes()` 保原样 | 解码成替换字符进 `body`，原始字节丢失 | p06 |
| 超时 | 每个请求可配 | 固定 10s / 30s，不可配 | net.rs:70-73 |
| 重定向 | 默认跟随 | 跟随，上限 5；超限 `Too Many Redirects` | p03；w01 |
| 方法集 | 7 个 | 只有 get/post/put/delete；`Net.patch` 未定义 | z02 |
| `resolve` | DNS 解析 | 不存在 | — |
| `import { fetch, Url } from @std/net` | 模块入口 | `@std/net` 找不到模块（`lib/std/net.henosis` 不存在）；std 全部是内建分派 | v02 |

### 1.3 这些差距的性质

三类，**不要混为一谈**：

1. **没写**：`Url` / `Header` / `Request` / `Tls` / `NetError` 这一整套结构化 API（工作量在解释器侧，见 P1）。
2. **写错**：POST 强制 JSON、`List<Byte>` 静默丢弃、重复头丢值、非 UTF-8 有损解码——**静默的错误行为**，比「没写」更危险。
3. **语言侧挡路**：下面 §2 的七条前置依赖，其中「`.dns` 在 `switch` 里是万能绑定」会让错误处理**看起来正确但走错分支**。

## 2. 语言侧前置依赖（实测，决定 Net 能做到哪一步）

| # | 依赖 | 实测现象 | 对 Net 的影响 |
|---|---|---|---|
| L1 | ~~封闭选项集成员要登记为变体~~ **已解决（2026-11-24）** | 原现象：`switch .get { .get => … .post => … }` 走 `.post` 分支（`bb03`）、`.dns` 走最后一条（`aa04`）。根因是**两个缺陷叠加**：`postfix()` 允许后缀链跨换行续接，把下一分支吃成 `"get".post` 使该分支模式退化成空 `Pattern`（万能匹配）；且三处都不认 `DotName` 模式。现已在解析器加 `no_newline_chain` 闸门、三路补 DotName 常量模式（按文本比较，不绑定、不需要登记），见 [0004](0004-syntax-baseline.md)「模式位置的选项集成员」 | `NetError.kind` 的 `switch` 现在可以直接用 `.timeout` / `.dns` / `.tls`，无需登记 |
| L2 | 错误载荷上的 `message()` | `Err(NetError(kind: …, message: …))` 的 `e.message()` 报 `未实现的方法 .message`（u01/u02） | 需像 `is_response` / `JsonError` 一样加内建分派（eval.rs:3591、3988） |
| L3 | record 内联方法 | `record Res { fn isOk() … }` 不生效（t08/dd02）；`extend Res { fn isOk() { status >= 200 } }` 的隐式字段写法可用（dd01） | `Response` 的取值方法走**内建分派**，不依赖 record 方法 |
| L4 | 带载荷的 union | `type Body = TextBody(String) \| …` 构造 `TextBody("hi")` → `未定义的函数 TextBody`（ee01） | 请求体不能设计成 `Text \| List<Byte>` 联合，只能分阶段 |
| L5 | ~~嵌套泛型的收尾尖括号~~ **已解决（2026-11-30）** | 原现象：`Map<String, List<String>>` 报 `这里还不支持的语法 … >>`（x02/x03）。根因是**词法器把 `>>` 切成一个 token**，而 `parse_type_primary` 只认单字符 `>` 收尾——所以嵌套泛型的第二个 `>` 拿不到，标注在解析阶段就断，check 拿到 `Unknown` 一律放行。现已在**类型语法上下文里**拆 `>>`（`Parser::type_gt_split` 借走标记），表达式里的 `a >> 2` 不受影响，见 `a09e33d` | 多值头仍按 `List<HeaderEntry>` 设计（保序、保重复），但**不再是因为语法不支持** |
| L6 | `@std/net` 模块文件 | import 报找不到 `std/net.henosis`（v02） | P1 继续走内建分派，import 行是「将来形态」 |
| L7 | 后端记录载荷 | 返回位置 `Result<记录>` 未覆盖；记录的可空 / 嵌套 / 容器字段未覆盖（`2a4dd24` 已知边界） | 决定 §3 的分级：P2 才能把纯计算部分带到原生后端 |

**L1 已被 0004 的新规则取代（2026-11-24 修复）。** 现在的口径是：模式位置的 `.name` 一律当**常量模式**，
与 `DotName` 表达式的值（去点文本）比较；**不绑定、不需要登记**，未登记的成员按常量处理。
所以 Net 的三个选项集（`net.method` / `net.verify` / `net.error`）**不需要**预先登记为变体，
`switch .get { .get => … .post => … }` 现在三路都正确（解释器 / C / LLVM 逐字节一致）。

仍与「变体登记」有关、但用途不同的另一件事：`Json` 的六个变体名在 `prepare` 里登记（eval.rs:798-807）
是为了 `JsonObject(fields)` 这类**构造器模式**按种类编号分派，与选项集常量模式是两条路，不要混用。

## 3. 决定

### D1 — 门面：`fetch` 是唯一入口，`Net.*` 降为过渡别名

```henosis
net.fetch(req: Request) -> Result<Response, NetError>
```

- `fetch` 同步阻塞，一次调用一次请求；不重试、不并发、不池化（沿用 net.md「边界」）。
- 0013 的 `Net.get/post/put/delete` 保留为**过渡别名**（`examples/network/19-net.henosis` 还在用）：
  内部转成 `fetch(Request(...))`，返回**同一个** `Response`。P2 时删除并在 CHANGELOG 说明。
- `Net.urlEncode(text)` 保留，语义收紧为「严格的值编码」（见 D3.5）。
- 状态码不是错误：4xx / 5xx 返回 `Ok(Response)`，用 `status` 判断（与 0013 一致；net.md 的错误模型按此裁决）。
  `net.error` 里的 `.status` 成员**保留但 v1 不产生**，避免同一个事实有两种表达。

### D2 — 错误模型：`NetError` 是带字段的记录，`message()` 由内建分派提供

| 字段 | 类型 | 含义 |
|---|---|---|
| `kind` | `net.error` | 闭合选项集：`.dns` / `.connect` / `.tls` / `.timeout` / `.protocol` / `.status`（保留） |
| `url` | `String` | 出错时请求的 URL（经 `Url` 规范化后的字符串；解析失败时是输入原文） |
| `status` | `Integer?` | 仅在拿到状态行后有意义；DNS / 连接 / TLS 失败为 `null` |
| `detail` | `String` | 面向人的说明；`e.message()` 返回它（字段名不叫 `message`，避免字段与方法同名） |

- `NetError` 用普通 `record` 表示（`Err(NetError(...))` 可构造，便于测试），
  `message()` 由内建分派按记录名 `NetError` 提供——与 `HttpResponse.isOk()` 同一机制（eval.rs:3591），
  不新增 `Value` 变体，也不依赖 record 内联方法（L3）。
- 映射表（实现按 ureq 2 的错误分类做，**解释器与后端共用一份**）：

| 来源 | 现象 | kind |
|---|---|---|
| DNS 解析失败 | `Dns Failed: …` | `.dns` |
| TCP / 代理连接失败 | `Connection Failed` | `.connect` |
| 证书 / 握手失败 | `tls connection init failed` | `.tls` |
| 超时 | 总预算耗尽 | `.timeout` |
| 重定向超限、状态行 / 头部畸形、响应体解码失败、请求体来源冲突 | 其余 | `.protocol` |
| 4xx / 5xx | 有状态行 | 不是错误 → `Ok(Response)` |

- `.protocol` 的语义明确为「协议或调用契约层面不成立」，不是「服务器不高兴」；
  调用方用 `switch` 时必须穷尽六种并带 `_`（登记见 L1）。
- 不提供 `unwrap` / `try` / 异常抛出。`Url.parse` 失败也是 `Err`，**不抛**。

### D3 — `Url`：自研 RFC 3986 子集，`parse` 用 `Result`，`join` 按 §5.2

#### D3.1 表示

```henosis
record Url {
    scheme: String
    userinfo: String?
    host: String
    port: Integer?
    path: String
    query: String
    fragment: String
}
```

字段是**解析后的分量**（不是原始串），序列化回字符串时按分量重新拼装；
`Url` 是值语义（`==` 按字段比较）。不做「不透明句柄」：URL 没有资源，只有数据。

#### D3.2 成败信号

- `Url.parse(s) -> Result<Url, NetError>`：**只接受绝对 URI**。相对引用一律 `Err(kind: .protocol, url: 原文)`，
  要解析相对引用用 `Url.join(base, ref)`。空串、缺 scheme、`http:` 后无 `//` 的写法按 RFC 各自判定。
- 失败不抛异常、不返回 `null`：与全库「失败用 `Result`」一致，且 `?` 可直接传播。
- 只做语法与规范化：不判可达性、不查 DNS、不补全 `https://`。
- scheme 大小写不敏感并规范化为小写；host 规范化为小写（RFC 3986 §6.2.2.1）；路径保留大小写；
  空路径对 `http(s)` 规范化为 `/`。
- 不做 WHATWG 归一化：不把反斜杠当 `/`、不补默认端口为显式端口、不做 IDNA/punycode（非 ASCII host 原样保留，P3 再定）。

#### D3.3 `join` 的 RFC 3986 语义

`Url.join(base: Url, ref: String) -> Result<Url, NetError>` 按 RFC 3986 §5.2 的 strict 模式实现，
即 `remove_dot_segments` 与「ref 各分量优先级」完整落地。回归用例直接用规范 §5.4 的原文表（base = `http://a/b/c/d;p?q`），
包括 `"http:g"` → `"http:g"`（strict，不合并成 `http://a/b/c/g`）：

| ref | 结果 | ref | 结果 |
|---|---|---|---|
| `g:h` | `g:h` | `g` | `http://a/b/c/g` |
| `./g` | `http://a/b/c/g` | `g/` | `http://a/b/c/g/` |
| `/g` | `http://a/g` | `//g` | `http://g` |
| `?y` | `http://a/b/c/d;p?y` | `g?y` | `http://a/b/c/g?y` |
| `#s` | `http://a/b/c/d;p?q#s` | `g#s` | `http://a/b/c/g#s` |
| `;x` | `http://a/b/c/;x` | `g;x` | `http://a/b/c/g;x` |
| ``（空） | `http://a/b/c/d;p?q` | `.` | `http://a/b/c/` |
| `..` | `http://a/b/` | `../g` | `http://a/b/g` |
| `../../g` | `http://a/g` | `../../../g` | `http://a/g` |
| `/./g` | `http://a/g` | `/../g` | `http://a/g` |
| `g.` | `http://a/b/c/g.` | `..g` | `http://a/b/c/..g` |
| `g/./h` | `http://a/b/c/g/h` | `g/../h` | `http://a/b/c/h` |
| `g;x=1/../y` | `http://a/b/c/y` | `g?y/./x` | `http://a/b/c/g?y/./x` |

实现方式：**自己写**，不引 `url` crate。理由：`url` crate 是 WHATWG URL，`join` 的语义与 RFC 3986 有可观察差异
（反斜杠、`http:g` 的处理、默认端口规范化），而 net.md 承诺的是 RFC 3986。
URL 语法小、有官方用例表，属于 0010 里「JSON 自己写」那一类，而不是 `regex` 那一类。

#### D3.4 `query` 与重复键

- `u.query(name) -> String?`：同名出现多次时取**第一个**；缺席是 `null`；
  出现但无值（`?a` 或 `?a=`）是 `""`——缺席与空值必须区分。
- `u.queryAll(name) -> List<String>`：**新增**，按线上顺序返回全部同名值（空列表表示缺席）。
  理由：重复键在真实 query 里合法（`?tag=a&tag=b`），只给「取第一个」会让调用方无法读取其余值；
  同一功能给完整视图，不算第二条 API。
- 解码按 `application/x-www-form-urlencoded`：`+` 视为空格、`%XX` 解码（非法 `%ZZ` 原样保留，不报错）；
  `Url.parse` / `join` 不解码（保留原始 query 串，读取时按参数解码）。
- `Url` 不提供「增删改 query」的 API（P1）：需要拼 URL 时用 `Net.urlEncode` 拼值再 `Url.parse`；
  链式 `withQuery` 留到有真实需求再加，避免 API 面翻倍。

#### D3.5 百分号编码：按分量各自的字符集

不提供通用的「编码任意分量」公开 API（那是拼 URL 的漏洞来源），只在内部按分量编码；对外只留 `Net.urlEncode`。
表里的「保留」表示**不编码**；其余一律 `%XX`（大写十六进制，按 UTF-8 字节编码）。

| 分量 | 允许原样 | 必须编码（举例） |
|---|---|---|
| unreserved（基准） | `A-Z a-z 0-9 - . _ ~` | — |
| `scheme` | `ALPHA DIGIT + - .` | 其余 |
| `userinfo` | unreserved + sub-delims（`! $ & ' ( ) * + , ; =`）+ `:` | `@` `/` `?` `#` `[` `]` 及非 ASCII |
| `host`（reg-name） | unreserved + sub-delims | 其余；IPv6 字面量用 `[ ]` 包裹并保留 `:` |
| `path` | unreserved + sub-delims + `:` `@`，分隔符 `/` 原样 | `?` `#` 及非 ASCII；单个片段内的 `/` 必须编码 |
| `query` | unreserved + sub-delims + `:` `@` `/` `?` | `&` `=` `#` 必须编码；`+` 编成 `%2B`（否则会被当成空格） |
| `fragment` | unreserved + sub-delims + `:` `@` `/` `?` | `#` 必须编码 |

空格一律 `%20`（不用 `+`；`+` 只在 query 解码时按表单兼容当作空格）。
`Net.urlEncode` 是「严格值编码」：只保留 unreserved，其余全编码（与现有实现一致，net.rs:130-142；已有测试 `urlencode_escapes_reserved`）。

### D4 — `Header` 不是 `Map`：有序列表 + 大小写不敏感

#### D4.1 表示

```henosis
record HeaderEntry {
    name: String
    value: String
}

record Header {
    entries: List<HeaderEntry>
}
```

用 `List<HeaderEntry>` 而不是 `Map<String, String>`，也不是 `Map<String, List<String>>`：

| 方案 | 问题 |
|---|---|
| `Map<String, String>` | 重复头无处安放（实测：两条 `Set-Cookie` 变同名键，`get` 只取第一条，第二条值不可达） |
| `Map<String, List<String>>` | ~~当前语法解析失败（`>>`，L5）~~ **已可解析（2026-11-30，见 L5）**；仍不选它是因为「同键多值」在 Map 上没有顺序与重复语义 |
| `List<HeaderEntry>` | 保序、保重复、可遍历；名字统一小写后判等即可大小写不敏感 |

#### D4.2 语义

- **名字**：存入时统一小写（`Set-Cookie` → `set-cookie`），按 RFC 7230 token 校验；
  非法名不在此处报错（`with` 不返回 `Result`），而是**发送时**由 `fetch` 返回 `Err(kind: .protocol)`。
- **大小写不敏感**：`get("Content-Type")` 与 `get("content-type")` 等价（先小写再查）。
- **重复头**：保留全部、保序。`get(name)` 取第一条；`getAll(name) -> List<String>` 取全部（`Set-Cookie` 必须用它）。
  响应头里的重复顺序与线上顺序一致。
- **不可变**：
  - `h.with(name, value) -> Header`：**追加**一条（保留重复）；
  - `h.set(name, value) -> Header`：**替换**全部同名条目（新增，解决 net.md 把两件事塞进 `with` 的问题）；
  - 二者都返回新 `Header`，可链式。
- 空 `Header()` 是合法值；`Request` 省略 headers 等价于空集（见 D5.1）。
- 遍历用 `h.entries`（`List<HeaderEntry>`）或 `.length`；不提供 `.keys()`（键可以重复，语义是「条目的名字」）。

### D5 — `Request` / `Response`：record，不是不透明句柄；body 分三阶段

#### D5.1 `Request`

```henosis
record Request {
    url: Url
    method: net.method
    headers: Header
    body: String
    bodyBytes: List<Byte>?
    timeout: Duration
    tls: Tls
    followRedirects: Boolean?
}
```

`record` 构造**不能拒绝缺字段**（0006：未提供的字段为 `null`），所以缺省语义放在 `fetch` 入口：
`null` 表示「取默认」——`method` = `.get`、`headers` = 空 `Header`、`body` = `""`、`timeout` = 30s、
`tls` = `Tls(verify: .system)`、`followRedirects` = `true`。语言没有 record 默认值参数，别指望构造器补。

- `url` 为 `null` → `Err(kind: .protocol)`（调用契约不成立），不 panic。
- `body` 与 `bodyBytes` 同时非空 → `Err(kind: .protocol)`；两者都空就是无体请求（GET/HEAD 的常态）。

#### D5.2 `Response`

```henosis
record Response {
    status: Integer
    headers: Header
    url: Url
    body: String
    bodyBytes: List<Byte>
}
```

- 字段都在**内存里已缓冲**（P1 不做流式），所以 `text()` / `bytes()` 可重复调用且幂等：
  `r.text() -> Result<String, NetError>` 由 `bodyBytes` 严格 UTF-8 解码；失败返回 `Err(kind: .protocol)`，
  **不再做有损替换**（实测 p06 现在的实现会把 `FF FE 00 41` 变成替换字符）。
  `r.bytes() -> List<Byte>` 返回原样。`r.body` 是解码后的便捷字段（严格解码失败时为空串，必须用 `text()` 判断）。
- `Response.isOk() -> Boolean`（`200..=299`）保留：`examples/network/19-net.henosis` 在用，且它是 `status` 的派生读法，不算第二条 API。
  实现继续走内建分派（记录名 `Response` / 兼容 `HttpResponse`）。
- `url` 是**最终** URL（跟随重定向后），不是请求里的 URL。
- `stream()` 不在 P1：`Response` 是缓冲值。P3 引入流式时，`Request` 增加 `stream: Boolean = false`；
  `stream: true` 时 `Response.body` / `bodyBytes` 为 `null`（P3 起这两个字段改为可空），只能用
  `r.stream() -> Iter<List<Byte>>`，且**只能消费一次**，二次调用返回空迭代并在 `detail` 里说明。这条写进 P3 的验收。

#### D5.3 body 的形态（为什么分三阶段）

| 阶段 | 请求体 | 响应体 | 理由 |
|---|---|---|---|
| P1 | `String`（严格 UTF-8） | 缓冲 `String` + `List<Byte>` | 覆盖 JSON / 表单 / 文本 API；二进制上传不承诺 |
| P2 | 增加 `bodyBytes: List<Byte>` | 同 P1 | 语言已能表达 `List<Byte>`（探针 t06），只需在两个后端把 `List` 字段带进记录（见 D8 的 B 级） |
| P3 | 流式（`Iter<List<Byte>>` 作为输入需要新的运行时协议） | `stream()` 一次性 | 与 `Response.stream` 同一套背压语义 |

net.md 写的「body 只接受 `String` 与 `List<Byte>`」在 P1 只兑现文本体与**响应**字节；
同时 P1 必须修掉「传 `List<Byte>` 被静默丢弃」这个错误行为（改为 `Err(.protocol)`）。

### D6 — `Tls`：安全默认，不能在全局关掉

```henosis
record Tls {
    verify: net.verify
    roots: List<Path>?
    serverName: String?
}
```

| 项 | 决定 |
|---|---|
| 默认值 | `.system`（校验证书与主机名）。缺省、遗漏、`null` 都是 `.system` |
| `.system` 的根 | 内置根（`webpki-roots`，随 0013 的 `ureq` `tls` 特性一起编进二进制），**不读系统证书商店**，保持自包含 |
| `.pinned` | 用 `roots` 里的 PEM 作为唯一信任根；`roots` 为空 → `Err(.protocol)`；P3 落地（需要直接依赖 `rustls` 构造 `ClientConfig`） |
| `.disabled` | 显式写才生效；`lint` 给出警告；不允许通过环境变量 / 全局配置 / 默认值达成 |
| `serverName` | 仅覆盖 SNI 与证书名校验；P3 |
| 失败暴露 | 握手 / 证书失败 → `Err(NetError(kind: .tls, url, status: null, detail))`，`detail` 保留底层原因（如 `certificate expired` / `UnknownIssuer`） |
| 不做什么 | 不做证书签发、不做信任协商、不做 `--insecure` 之类的工具开关 |

「必须安全默认」是硬约束：任何让「不校验」成为默认或隐式结果的路径都不接受（包括读 `HTTP_PROXY` 之类的环境变量去改 TLS 行为）。

### D7 — 超时与重定向

- `Request.timeout: Duration` 是**整次请求的总预算**：DNS + 连接 + TLS + 发送 + 首字节 + 读完响应体。
  默认 30s。超时 → `Err(kind: .timeout)`，**不**返回半截 `Response`。
  这取代 0013 的「连接 10s / 读取 30s 固定」，也取代 net.md 里「timeout 含 DNS 与 TLS」的模糊说法——预算就是总时长。
- 不做按阶段拆分超时（connect / read / idle）的 API：P1 只给总预算，P3 若确有需求再加字段，且必须保持「总预算」语义不变（子预算只能更小）。
- 重定向：`followRedirects` 默认 `true`，最多 5 跳；超限 → `Err(kind: .protocol)`。
  策略固定为：301/302/303 把非 GET/HEAD 请求改为 GET 且丢弃 body；307/308 保留方法与 body；
  跨 origin 时剥离 `Authorization` / `Cookie` / `Proxy-Authorization`。这三条是**实现要求 + 回归测试**，不依赖上游默认值。
- 不读系统代理环境变量（`HTTP_PROXY` 等）：实测设置了也会照常直连（见 §1.2 最后一条探针）。
  代理是 P3 的可选 `Request.proxy`，默认无；「是否读环境变量」仍列 net.md「待定」。
- 不做自动重试、退避、并发限流（策略层，`extra/retry`）。

### D8 — 三路可行性分级

依据：解释器已有 record / `Result<记录>` / `switch` 解构 / `?`（探针 t01–t05、cc01 全绿）；
两个原生后端只有「记录载荷在 `let` 标注处」这一条通路，返回位置与嵌套字段都未覆盖（`2a4dd24`、json.md「原生后端边界」）。

| 能力 | 解释器 | C | LLVM | 级别 | 卡点 |
|---|---|---|---|---|---|
| **`Result<记录, JsonError>` 的载荷绑定**（任何 ADR 的返回位置记录） | ✅ | ✅ `07a073e` | ✅ `07a073e` | **B ✅ 已落地** | 曾经两后端都把载荷兜成 `hi_int`。根因是「登记表只覆盖一种输入」：`slot_record_result` 只在 `Json.parse` 带类型标注时写，于是**内联被匹配值与普通函数返回的槽都落空**。修法：两条路都回退到声明类型（C 的 `value_mir_ty` / LLVM 的 `record_ok_name`），不另立判据 |
| **记录持有列表**（`record R { xs: List<记录> }`） | ✅ | ✅ `3fcab4b` | ✅ `3fcab4b` | **B ✅ 已落地** | 元素键原本只**按槽**登记（`rlist_printers_keys` / `rlist_printers`），记录**字段**里的 `hi_rlist` 没有槽。修法：字段那条按 `record_declared` / `mir.types[].fields` 的声明类型推，判据仍是既有的 `rlist_printer_key_of_ty` |
| **`Url.parse` / `join` / 七个字段** | ✅ | ✅ `5a81ae7` | ✅ `5a81ae7` | **B ✅ 已落地** | 走 `hi_url` 不透明句柄（`rt_url_*`，照 `rt_json_*` 的堆对象 + `free` 协议）。`Option` 字段用**返回值表达「有没有」**：`rt_url_str_field` 缺席返 -1、`Some("")` 返 0——二者二进制不同（`http://a.com/x` 与 `http://a.com/x?` 因此可分）。顺带修了解释器侧 `Url::to_value` 把 `query` / `fragment` 编码成 `Value::Str` 的**既有一处歧义** |
| **`Header` 构造 / `entries` / `length` / `get` / `getAll` / `with` / `set`** | ✅ | ✅ `a8f912d` | ✅ `ae9ae27` | **B ✅ 已落地** | 两处根因：① `Header()` 走 `Callee::Function`（不在 `lower::type_names` 里），到不了 `Construct` 分支；② 布局不在 `mir.types`（解释器用 `Value::Record` 的动态字段表），按需合成。**原生侧两套 ABI 并存是故意的**：C 按值传 `hi_rlist`（同一翻译单元），LLVM 走 `_ptr` 出参（0019）。`get` 必须返回 `hi_opt_str` 聚合——裸 `const char*` 会让 `print(null)` 走 `fputs(NULL)`，输出空而不是 `null` |
| `NetError` 记录构造 + 五个字段 / `message()` | ✅ | ✅ `5a81ae7` | ✅ `5a81ae7` | **B ✅ 已落地** | `kind` / `url` / `detail` / `status` / `message()`。补掉三处「声明了但没实现 / 判型有但生成没有」：`hi_net_error_str_field` 只在 LLVM 侧 `declare` 过；`field_ctype` 缺分支（且判据要认带星号的 `hi_net_error *`）；`emit_place` 缺字段生成，曾发 `hi_print_int((*e).kind)` |
| `Request` / `Response` / `Tls` 构造 | ✅ | ❌ | ❌ | **B（未做；P2 三路承诺）** | #27 Option B：三个构造器都要在两个原生后端实现，不能因 `fetch` 缺 HTTP/TLS 运行时一起豁免；剩余卡点是 `Tls` 等记录的布局/构造与 `List<Byte>` 字段表示 |
| `fetch` / `resolve` / `stream` | P1/P3 可做 | ❌ | ❌ | **C** | 后端没有 HTTP/TLS 运行时，也不生成网络调用（实测 `C 后端未知的静态方法 Net.get`） |
| `Net.get` 等过渡别名 | P1 保留 | ❌ | ❌ | **C** | 实测 `C 后端未知的静态方法 Net.get`（y02 构建） |

> **2026-12-20 注记（#27 Option B 决定）**：除 `Request` / `Response` / `Tls` 构造
> 仍为 **B（未做）**外，其余 B 级已落地——`Result<记录>` 载荷、记录持有列表、`Url.*`、
> `Header.*`、`NetError` 的五个读法在两个原生后端都与解释器逐字节一致。
> 这三个构造器是 **P2 的三路承诺**：两个原生后端都要实现记录布局与构造；实现前它们仍在
> `Tls` 布局/构造处编译期显式拒绝，这是待实现缺口，不是承诺外行为。
> `fetch` / `resolve` / `stream` 仍属 **C 级**，不在三路承诺内；不要把它们与构造器绑成一组后
> 把这三个构造器也划出承诺。
>
> 进程中的三条教训，留给后来者：
> 1. **同一判据往往有多种输入**（槽 / 字段 / 内联调用 / 形参）。修一处就以为完事的，
>    通常还剩至少一处——`s38` 探针就是这么暴露的。
> 2. **C 侧全绿 ≠ LLVM 侧能跑**。两份运行时在 C 后端是**同一个翻译单元**，在 LLVM 路线是
>    **分别编译再链接**：`static` 函数在那边是 `undefined reference`，`hi_rlist` 这类类型
>    在 `#ifndef HI_RUNTIME_TYPES` 块里缺一行就是 `unknown type name`。
> 3. **签名不匹配不报编译错，而是运行时 `0xC0000005`**。C 侧收结构体、LLVM 侧发拆开的
>    标量时，链接是通的、程序静默崩溃、stdout 一个字都没有。

分级口径：

- **A**：不改运行时、不改值模型即可三路逐字节一致；
- **B**：只改「记录与载荷」的后端表示（0023 / json.md 那条线的延伸），不引入网络栈；
- **C**：需要新的运行时能力（HTTP 客户端 / TLS / 流），在原生后端只能**编译期显式报错**并指向本文。

结论：**P1 的目标是解释器完整；P2 只把 A 与 B 带到两个后端，`fetch` 永远不在 P1/P2 的三路承诺里。**
不要为了「三路一致」把 `fetch` 降级成「返回字符串」——那会同时毁掉错误模型与 0013 的语义。

## 4. 分阶段计划

### P1 — 纯解释器（目标：net.md 的主干可跑）

| 交付 | 内容 |
|---|---|
| L1 | 把 `net.method` / `net.verify` / `net.error` 的成员名登记为变体（照 `Json` 六变体的做法） |
| `Url` | 自研解析 / join / query / queryAll + 分量编码；RFC §5.4 用例表作为单元测试 |
| `Header` | `HeaderEntry` + 有序条目 + 小写名 + `get` / `getAll` / `with` / `set` |
| `Request`/`Response` | record 形状 + `fetch` 缺省语义 + 严格 UTF-8 `text()` + `bytes()` + `isOk()` |
| `NetError` | 六种 kind 的映射 + `message()` 内建分派 |
| `Tls` | `.system`（默认）与 `.disabled`（显式）；`.pinned` 留 P3 |
| 修错 | POST 不再强制 `application/json`（显式头优先，文本体缺省 `text/plain; charset=utf-8`）；`List<Byte>` 请求体由静默丢弃改为 `Err(.protocol)`；非 UTF-8 不再有损解码 |
| 兼容 | `Net.get/post/put/delete` 转成 `fetch` 别名，`examples/network/19-net.henosis` 不改也能跑 |

P1 验收：

1. RFC 3986 §5.4 表里的全部用例逐字节通过（含 `http:g` 的 strict 判定）。
2. `Url.parse("相对/引用")` → `Err(.protocol)`，`?` 能把它传播出函数（不 panic、不返回空 `Url`）。
3. 本地回显服务返回两条 `Set-Cookie`：`getAll("set-cookie").length == 2` 且两条值都在；`get("Content-Type")` 与 `get("content-type")` 结果相同。
4. 404 → `Ok(Response)` 且 `status == 404`、`isOk() == false`；`.status` 这个 kind 在整个测试集里不出现。
5. DNS 失败 → `.dns`；自签 / 过期证书 → `.tls`；对 2s 延迟端点用 `timeout: Duration.seconds(1)` → `.timeout`；重定向环 → `.protocol`。四者都能 `switch` 到正确分支（依赖 L1）。
6. 非 UTF-8 响应：`text()` → `Err(.protocol)`，`bytes()` 与服务器发送的字节完全一致。
7. POST 传 `Content-Type: text/plain` 时服务端收到的就是 `text/plain`；`List<Byte>` 体返回 `.protocol`。
8. 错误分支的 `e.message()`、`e.url`、`e.status` 可读，且 `e.kind` 在四个分支上都命中预期（而不是「最后一条」）。

### P2 — 把纯计算带到两个原生后端

| 交付 | 内容 |
|---|---|
| 后端记录载荷 | 返回位置 `Result<记录>`；记录字段支持 `String` / `Integer?` / `List<HeaderEntry>` / `List<Byte>`（记录载荷既有边界的延伸） |
| A/B 级同步 | `Url` / `Header` / `NetError` 三路逐字节一致；测试形态沿用 `tests/result_record.rs` |
| C 级显式失败 | `fetch` / `resolve` 在 C 与 LLVM 上给出**编译期**错误，文案指向 0030，不生成错误代码、不静默跳过 |
| 清理 | 删除 `Net.get/post/put/delete` 与 `HttpResponse`，`examples/network` 迁到 `fetch` |

P2 验收：

1. `examples/runnable` 增一个只用 `Url` / `Header` 的用例，三路输出 SHA 一致。
2. 用 `fetch` 的用例在两个后端上构建失败，且错误文案含「0030」与「只在解释器」。
3. 后端记录载荷的扩展不降低既有覆盖基线（C / LLVM 的通过数只增不减）。
4. 前置依赖的改动需要动 0016 / 0019 的记录，那部分由对应 ADR 负责，本文只约定接口与验收。

### P3 — TLS 细节与流式

| 交付 | 内容 |
|---|---|
| `Tls(.pinned)` | `roots` 读 PEM 作为唯一信任根；空 / 读不到 → `.protocol`；证书不匹配 → `.tls` |
| `Tls.serverName` | SNI 与证书名校验覆盖 |
| `Response.stream()` | `Request.stream = true` 时不缓冲；`stream()` 只能消费一次，块序与总字节与 `bytes()` 一致 |
| `resolve` | `List<IpAddr>`（`IpAddr` 的表示需单独立项；P3 先用 `String` 列表并标注） |
| 取消 / 背压 | 仍依赖 0004 的取消开放项；未定时**不实现**，并在 net.md「待定」保留 |

P3 验收：

1. 自签证书 + 对应根 PEM 的 `pinned` 成功；用另一套根失败并给 `.tls`；`.system` 对该证书失败。
2. 1 MB 响应的 `stream()` 分块拼接与 `bytes()` 完全一致；第二次 `stream()` 不重复读网络。
3. 超时覆盖流式读取的整段时间（读一半超时 → `.timeout`，不返回半截流）。

## 5. 与 `docs/stdlib/std/net.md` 的差异索引

net.md 的承诺**不删**，在「当前实现」一节标注差距。对应关系：

| net.md 小节 / 条目 | 差距 | 本文裁决 |
|---|---|---|
| 入口的 `import { fetch, Url } from @std/net` | 模块文件不存在（L6） | P1 走内建分派；import 是模块系统落地后的形态 |
| 入口的 `Request` 字段 / `Response` 字段 | 类型不存在 | D5（`body` 增补 `bodyBytes`；`Response` 增 `bodyBytes`） |
| 入口的 `Tls` | 不存在 | D6（`roots` / `serverName` 延到 P3） |
| 入口的 `NetError` | 错误是单串 | D2（六 kind；`message()` 内建；`.status` 保留不用） |
| 函数表的 `fetch` / `resolve` | 不存在 | D1 / P3 |
| 函数表的 `Url.parse` / `join` / `query` | 不存在 | D3（新增 `queryAll`） |
| 函数表的 `Header.get` / `with` | 不存在；实际响应头查值是大小写敏感 Map | D4（`with` 改为追加，新增 `set` / `getAll`） |
| 函数表的 `Response.text` / `bytes` / `stream` | 不存在 | D5（P1 text/bytes；stream 在 P3） |
| 函数表 `fetch` 的「默认跟随重定向」 | 现状已跟随（上限 5） | D7（固定策略，跨 origin 剥敏感头） |
| 示例里的 `timeout: Duration.seconds(10)` | 不可配 | D7（总预算） |
| 示例里的 `e.message()` | 记录错误上未实现 | L2（P1 内建分派） |
| 待定：系统代理 | 现状不读 `HTTP_PROXY`（实测） | D7（默认不读；P3 才谈代理字段） |

## 6. 不做什么

| 项 | 原因 |
|---|---|
| 服务端 API | 只有客户端（0013 不变；监听 / 路由归 `extra/server`） |
| 解析 JSON / form / XML 体 | `net` 只给 `String` 与字节（0013 不变） |
| 自动重试 / 退避 / 限流 / 代理池 | 策略层（`extra/retry`） |
| 连接池 / HTTP/2 / WebSocket / SSE | 标准库面只承诺单个请求；长连接归 `extra/ws` |
| 异步 / 并发 | 语言没有 async；`fetch` 是同步调用，并发由调用方用 `extra` 编排 |
| 全局关闭证书校验 | 安全默认是硬约束（D6） |
| Cookie 罐 / 重定向历史 | 不是请求/响应模型的一部分；需要就用 `Header` 自己管 |
| 证书签发 / 密钥管理 | `extra/crypto` |

## 7. 验收（本文生效的条件）

- `docs/stdlib/std/net.md` 的承诺与本文件的决定不矛盾；矛盾处已在该文件的「当前实现」写明；
- P1 的 8 条验收全部可复现（本地回显服务即可，不需要外网）；
- 三路分级的 A/B/C 与 0016 / 0019 的既有口径一致（不支持就报错，不静默降级）；
- 本文不改 `crates/**`；语言侧前置依赖（L1–L7）作为 P1/P2 的阻塞项记录，不在这里假装已解决。
  （2026-11-24 更新：L1 已解决——模式位置的 `.name` 现在是常量模式，见 [0004](0004-syntax-baseline.md)。）
