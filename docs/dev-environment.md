# 开发环境

## 构建

```powershell
pwsh -NoProfile -File .\scripts\cargo.ps1 build
pwsh -NoProfile -File .\scripts\cargo.ps1 test
pwsh -NoProfile -File .\scripts\cargo.ps1 run -- format --check examples
```

## 本机已知问题：LNK1104 无法打开 msvcrt.lib

**现象**：`cargo build` 在链接阶段失败，`link.exe` 报 `LNK1104: 无法打开文件"msvcrt.lib"`。

**根因**：本机 VS 18 Enterprise 下存在多个 MSVC 工具集：

| 工具集 | lib\x64 中是否有 msvcrt.lib |
|---|---|
| 14.44.35207 | 有 |
| 14.52.37025（rustc 自动选中的） | **无**（安装不完整） |

rustc 挑选了最新的工具集，而它缺少 CRT 导入库，于是链接失败。

**绕过方式**：`scripts/cargo.ps1` 会扫描所有 MSVC 工具集，只挑**确实含有 `msvcrt.lib`** 的那个，并补上 Windows SDK 的 `ucrt\x64` 与 `um\x64` 到 `LIB`，然后调用 cargo。

**彻底修复**（需要用户操作）：在 Visual Studio Installer 里修复/补装「使用 C++ 的桌面开发」中对应版本的 MSVC 生成工具，使 14.52 工具集的 `lib\x64` 完整。

## 校验 corpus

```
crates/henosis/tests/corpus.rs
```

四条测试对应 `0005` 的验收标准：文件存在、格式化幂等、内容保持、corpus 本身即格式化结果。
