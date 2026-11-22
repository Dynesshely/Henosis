# 网络示例

这些用例需要外部服务，**不进入 `cargo test` 的端到端断言**。

## 运行本地回显服务

```powershell
node ..\..\target\echo-server.js    # 监听 127.0.0.1:56895
.\..\..\target\debug\henosis.exe run 19-net.henosis
```

或用环境变量指向任意服务：

```powershell
$env:HENOSIS_HTTP_BASE = 'https://example.com'
```
