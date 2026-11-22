# 0013 — 网络：`ureq` + 只有客户端

- 状态：已落地
- 日期：2026-11-23

## 决定

绑 `ureq`（含 `rustls` TLS），语言侧 API 面自研：

| 函数 | 返回 |
|---|---|
| `Net.get(url, headers)` | `Result<HttpResponse, String>` |
| `Net.post(url, headers, body)` | 同上 |
| `Net.put` / `Net.delete` | 同上 |
| `Net.urlEncode(text)` | `String` |

`HttpResponse { status, headers, body }` 是 `record`（与 0011 的 DateTime 同一思路），带 `isOk()`。

## 为什么绑第三方

沿用 0010 的原则：**标准库的"标准"体现在 API 面与行为约定，不体现在"每一行都自己写"**。

HTTP 的复杂度集中在三处——TLS、连接复用、分块传输。自己写会得到三个都不完整的实现，且几乎必然在边界情况（重定向、超时、非法响应）上出错。

## 代价：标准库不再是零依赖

| 项 | 变化 |
|---|---|
| 依赖树 | `regex` + `ureq` + `rustls` + `ring` 等 |
| 构建时间 | 首次 40s 左右（CI 有缓存后会降下来） |
| 产物体积 | 增加约 3–4 MB |
| 平台矩阵 | `rustls` 纯 Rust，不引入 OpenSSL，跨平台一致 |

`rustls` 是这条链上唯一可接受的 TLS 实现：纯 Rust、无 C 依赖、无系统证书商店依赖（用内置根证书），因此**发布出去仍是自包含二进制**。

## 与 `extra` 层的分工

- 只有**客户端**。服务端（监听、路由、中间件）属于 `extra`，不在 `std`。
- 不解析 JSON / form —— 用 `Json.parse` 处理响应体。
- 不做重试、代理池、限流 —— 那是策略层（`extra`）。

## 已知限制

- **超时是固定的**：连接 10s、读取 30s，不可按请求配置。
- 状态码 4xx/5xx **不算 Err**：返回 `Ok(HttpResponse)`，用 `status` / `isOk()` 判断。这与"网络请求成功但服务端拒绝"的真实语义一致。
- 示例不进端到端测试：`examples/network/` 需要外部服务，手工运行。
