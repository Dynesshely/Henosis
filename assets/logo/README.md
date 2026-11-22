# Henosis 视觉标识

![标识总览](<preview.png>)

Henosis（希腊语 *ἕνωσις*，"合一"）的标记只有一个动作：**把一个 H 的横杠，做成一片孔径**。
散落的光经透镜收束为一个焦点——这正是一门"把标准库当作语言本体"的语言想说的话。

---

## 一、标记

| 构成 | 含义 |
|---|---|
| **H** | Henosis 的首字母；两根竖杆 = 语言的两个端点（语法与运行时） |
| **横杠 → 孔径** | 横杠不是一根实心条，而是上下两条对称弧围出的杏仁形透镜 |
| **孔径内芯（Amber）** | 收束后的焦点；只在足够大的尺寸点亮，小尺寸退回纯墨色 |
| **圆头单线** | 与字标同一笔画口径，保证到 16px 与代码编辑器里不糊成一团 |

刻意避开的符号：齿轮、箭头、`{}` 方括号、折线上升图、"网络节点"。
这些是"工具/框架"的通用语汇，而 Henosis 要表达的是"收束"，不是"扩展"。

标记在视觉上同时读作两件事：一个**大写 H**，和一只**收拢的光圈**。

## 二、几何规格

所有坐标基于 **100 × 100** 单位网格（`henosis-mark.svg` 的 viewBox）。

| 元素 | 参数 |
|---|---|
| 竖杆 | `x = 25 / 75`，`y = 16 → 84`；笔画 **7.5**；圆头（`stroke-linecap="round"`） |
| 孔径弧 | `M25 50 Q50 32 75 50` 及其镜像；笔画 **6.4**（比竖杆细 15%，形成"精细横杠"的层次） |
| 孔径内芯 | 同上两弧围成的闭合路径；填充 **Amber #E5A33C** |
| 字标基线 | `y = 72`；x 高顶 `y = 22`；上伸顶 `y = 0` |
| 字标笔画 | 7.5，与标记同口径 |
| 字标字距 | 基础 11，并对圆字形（e / o / s）做 −0.5 ~ −1 的光学收紧 |
| 横向锁版 | 标记竖杆高 **64**（= 上伸高的 0.89）；标记与字标**基线对齐**；间距 26 |
| 纵向锁版 | 标记居中于字标上方；标记墨迹底与字标墨迹顶间隔 22 |

字标是自绘的单线几何小写（h e n o s i s），不是任何现成字体：
七个字形的拱、圆、S 与点的曲率半径取自同一族参数（x 高 50，笔画 7.5），
因此它和标记放在一起时，笔画粗细、圆头半径、曲率气质是同一套。

## 三、色彩

| 名称 | Hex | 用途 | 对比度 |
|---|---|---|---|
| **Ink** | `#16161A` | 主色：浅底上的标记、字标、正文 | 17.1:1 on Paper |
| **Paper** | `#FAF9F6` | 浅底、深底上的反白 | 17.1:1 on Ink |
| **Amber** | `#E5A33C` | 唯一强调色，只用于孔径内芯 | 8.3:1 on Ink / **2.07:1 on Paper** |
| **Muted** | `#8A8A93` | 说明文字、次要标签 | 3.25:1 on Paper |

Amber 在浅底上不满足正文对比度（2.07:1），因此它是**纯装饰的收束点**：
不承载语义、不做小字、不与 Ink 互换位置。

## 四、尺寸、留白与场合

| 场合 | 用什么 | 下限 |
|---|---|---|
| 深色界面 / 深底印刷 | `henosis-lockup-inverse-accent.svg`（宽 ≥ 96px）或 `-inverse.svg` | 宽度 160px |
| 浅色界面 / 文档 | `henosis-lockup.svg` / `-accent.svg` | 宽度 160px |
| 只有方形位置（头像、应用） | `henosis-tile.svg` | 64px |
| 16–48px 图标 | `henosis-tile-mini.svg`（骨架加粗：笔画 10.5 / 孔径 9） | 16px |
| favicon | `favicon.ico`（16 / 32 / 48 三档） | — |
| 纯文本环境 | `henosis-wordmark.svg` 或直接写 `Henosis` | — |

- **留白**：四周至少留出 **0.5 × 标记高度** 的空隙，任何文字、边框、图标不得侵入。
- **Amber 的启用线**：标记短边 ≥ 96px 才点亮孔径；更小时保留单色，避免内芯糊成一个点。
- **锁定比例**：只允许等比缩放。横向锁版宽高比约 5.27:1，纵向约 1.84:1。

## 五、不允许的做法

1. 拉伸、压扁、旋转、加透视。
2. 改色：除给定四色外不另取色；不加渐变、描边、投影、发光。
3. 把孔径单独拆出来当图标（方形成像请直接用 `henosis-tile.svg`）。
4. 深底用墨色版、浅底用反白版（对比度会掉到不可读）。
5. 在标记旁边再叠一个字母 H，或把字标改成别的字体排法。
6. 用 Amber 做正文或按钮底色。

## 六、文件

```text
assets/logo/
├─ svg/                          矢量源（唯一事实源）
│  ├─ henosis-mark.svg           标记（墨色）
│  ├─ henosis-mark-accent.svg    标记 + Amber 孔径
│  ├─ henosis-mark-inverse.svg   标记（反白）
│  ├─ henosis-wordmark.svg       字标
│  ├─ henosis-lockup.svg         横向锁版（墨色）
│  ├─ henosis-lockup-accent.svg  横向锁版 + Amber（推荐默认）
│  ├─ henosis-lockup-inverse.svg 横向锁版（反白）
│  ├─ henosis-lockup-inverse-accent.svg  反白 + Amber
│  ├─ henosis-lockup-stacked.svg 纵向锁版
│  ├─ henosis-tile.svg           应用图标 512（深底 + Amber）
│  ├─ henosis-tile-light.svg     应用图标 512（浅底 + Amber）
│  └─ henosis-tile-mini.svg      小尺寸图标（16–48px 用，骨架加粗）
├─ png/                          由 svg/ 导出的位图（勿手改）
├─ favicon.ico                   16 / 32 / 48
├─ preview.png                   标识总览（本文顶部）
├─ social-preview.png            GitHub 社交预览 1280×640
└─ build.ps1                     SVG → PNG / ICO 的重新导出脚本
```

## 七、重建位图

需要 Inkscape 1.x（默认 `C:\Program Files\Inkscape\bin\inkscape.com`，可用 `-Inkscape` 覆盖）：

```powershell
pwsh -NoProfile -File .\assets\logo\build.ps1
```

改标识时**只改 `svg/`**，再重跑一次脚本；`png/` 与 `favicon.ico` 是产物，不要手工编辑。

## 八、与编辑器图标的关系

`editors/vscode/icons/` 下的文件图标由编辑器侧维护，当前仍是占位图形。
本目录是标识的**唯一事实源**：需要文件图标时，从 `henosis-mark.svg` 派生 24×24 的单色版本
（不要直接把 512 的 tile 缩成文件图标——圆角底与 Amber 在 24px 会糊）。

---

*v1.0 · 2026-11-23*
