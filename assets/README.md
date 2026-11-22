# assets/

语言的可视资产。**文字进 `docs/`，图像进这里**，两者不互相复制。

```text
assets/
└─ logo/          标识系统：标记、字标、锁版、应用图标、favicon（见 logo/README.md）
```

## 约定

1. **SVG 是源，PNG 是产物。** 改形态改 `svg/`，位图由 `build.ps1` 重新导出，不手改 PNG。
2. **命名 kebab-case**，带场景后缀（`-inverse` / `-accent` / `-mini`），不写 `final`、`v2`、`new`。
3. **一个目录一份 README**，写清每个文件是什么、颜色与尺寸规范、如何重建。
4. **不把文字烧进图里**：能写成 README 表格的信息不要做成图；只有确需视觉呈现的才出图。
5. 后续若增加角色形象（mascot）、示意图（diagram）、截图（screenshot），按 `assets/<类型>/` 新建，并在本文件登记。
