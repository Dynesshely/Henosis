# 为 Henosis 贡献

感谢参与。Henosis 目前是**原型**：语言、标准库和 ABI 都还不稳定。小而有测试的改动最容易评审。

英文版见 [CONTRIBUTING.md](CONTRIBUTING.md)；本文只补充中文入口，细节以英文版为准。

## 从哪里开始

- 文档、示例、诊断信息和测试都非常有用。
- 找带 `good first issue` / `help wanted` 标签的 issue。
- 语法/语义改动先开 issue，并阅读 `docs/decisions/` 中相关 ADR。
- 第一次 PR 不要做大规模重构或新语法；那需要 ADR 和协调。

## 环境与构建

需要 **Rust 1.85+** 和 C 编译器（`clang` 或 `cc`；可用 `HENOSIS_CC` 指定）。原生后端需要 C 编译器，解释器不需要。

```bash
cargo build
cargo test
cargo run --quiet -- format --check examples
cargo run --quiet -- lint examples/runnable
```

Windows 上如果默认 MSVC 工具集缺少 `msvcrt.lib`，用仓库包装脚本：

```powershell
pwsh -NoProfile -File .\scripts\cargo.ps1 build
pwsh -NoProfile -File .\scripts\cargo.ps1 test
```

**Windows、Ubuntu 和 macOS 都是正式支持的平台**；三平台都跑必需的 CI（构建、测试、格式、lint、DCO），原生后端问题按正常优先级处理。

## PR 自检

- [ ] 改动聚焦，PR 描述写清动机。
- [ ] `cargo test` 通过。
- [ ] `cargo run --quiet -- format --check examples` 通过。
- [ ] `cargo run --quiet -- lint examples/runnable` 没有 Error（Warning 允许）。
- [ ] 行为/语法改动同步了文档或 ADR。
- [ ] 没有密钥、私有路径、token 或客户数据。
- [ ] 每个提交都有 `Signed-off-by`。

提交信息用 `type(scope): 摘要`，中英文都可以。

## 许可与 DCO

项目以 **AGPL-3.0-only** 发布（见 `LICENSE`）。提交贡献即表示你同意 **Developer Certificate of Origin 1.1**（见 `DCO`），并按 AGPL-3.0-only 授权你的贡献。

每个提交加签名：

```bash
git commit -s -m "docs: 说明……"
```

README 里的 additional commercial licensing 只覆盖项目所有者持有的版权；外部贡献不会自动并入。若你的贡献需要单独商业授权，请先联系维护者。

贡献许可路径目前**搁置**（2026-12-19，issue #13）：现行 AGPL-3.0-only + DCO 政策不变。

## 沟通

设计文档以中文为主；英文 issue/PR 也欢迎。当前是单维护者项目，评审按尽力而为处理。

安全问题**不要开公开 issue**，见 [SECURITY.md](SECURITY.md)。
