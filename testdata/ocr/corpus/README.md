# OCR 字色估计评测语料

截图翻译图层「算法增强识别颜色」档的**字色估计**评测语料（0.29.5）。估计的难点是 Windows
ClearType 次像素抗锯齿：100% 缩放下 13px 字体的笔画只有约 1px 宽，没有任何像素是纯字色。
所以语料必须由系统真实的文字光栅器生成，并带上每种文字的颜色真值。

## 入库内容

| 路径 | 内容 |
|---|---|
| `generate_corpus.ps1` | 生成脚本：GDI 真实渲染 + 记录颜色真值（Windows / PowerShell 5.1） |
| `generated/gen-*.png` | 6 张语料图，全部程序化生成，不含私人截图或第三方素材 |
| `generated/manifest.json` | 类别、缩放、抗锯齿方式与逐行颜色真值 |
| `results/generated/*.ocr.json` | 上面 6 张图的 OCR 结果（评测用的字符框 / 词框） |
| `eval_ink_color.mjs` | 评测脚本：走生产路径的同一组函数逐行估计字色并比对真值 |

**只留本地、不入库**：本目录顶层的 8 张真实截图、它们在 `results/` 下的 OCR 结果、历史诊断
脚本（`analyze_overlay_color.mjs`、`diag_*.mjs`）及其产物。真实截图含私人内容与第三方素材，
`.gitignore` 把它们挡在外面；评测脚本遇到它们会一并跑，但没有真值，只列出结果供人眼核对。

## 语料类别

| 图片 | 类别 | 缩放 | 光栅化 | 覆盖场景 |
|---|---|---|---|---|
| `gen-dark-code.png` | `dark-code` | 1x | ClearType | 深色 IDE 代码：等宽 13px、六种语法色混排（主场景） |
| `gen-hidpi-code.png` | `dark-code` | 2x | ClearType | 高 DPI：笔画变粗，出现满覆盖像素 |
| `gen-light-ui.png` | `light-ui` | 1x | ClearType | 浅色应用界面：标题 / 正文 / 链接 / 状态文字 / 选中行 / 浅色代码块 |
| `gen-gray-aa.png` | `gray-aa` | 1x | 灰度抗锯齿 | 与浅色界面同一版式，关闭 ClearType 时的系统文字外观 |
| `gen-wallpaper.png` | `wallpaper-photo` | 1x | ClearType | 虚化照片底上带柔和投影的白色标签（桌面图标文字） |
| `gen-gradient.png` | `gradient` | 1x | ClearType | 渐变底：深色渐变上的浅色标题、亮色渐变上的深色文字 |

真值在 `manifest.json` 每行的 `ink` 里：`[{ink: 'rrggbb', chars: 非空白字符数}, …]`，按首次出现排序。

## 怎么跑

```bash
# 评测生成图并按真值断言（只需要 Node；不达标退出码非零）
node testdata/ocr/corpus/eval_ink_color.mjs gen- --check

# 全部图片（含本地真实截图）逐行表格 + 汇总
node testdata/ocr/corpus/eval_ink_color.mjs

# 追加人眼核对用的对比图（写到 results/ink-compare/，不入库）
node testdata/ocr/corpus/eval_ink_color.mjs --png

# 与旧实现并排对比（传入旧版的 overlay-ink-color.js 路径）
node testdata/ocr/corpus/eval_ink_color.mjs --baseline <旧版 overlay-ink-color.js>
```

参数可以给文件名片段做过滤（如 `dark-code hidpi`）。

**重新生成语料**（改了生成脚本或想换字体版本时）：

```bash
powershell -NoProfile -ExecutionPolicy Bypass -File testdata/ocr/corpus/generate_corpus.ps1
cargo test -p blink-infra ocr_corpus_color_probe -- --ignored --nocapture
```

第二条用本机的 PP-OCR 模型重新识别，刷新 `results/generated/*.ocr.json`。字形随系统字体版本变化，
换机器重新生成的图片和字符框可能与入库版本不同，重新生成后如有差异应一并提交。

## 判定口径

每项都是 ΔE76（RGB 空间欧氏距离，0–441），按类别取各行均值：

| 指标 | 含义 |
|---|---|
| 行级字色 | 估计出的行级字色，到该行主要颜色（占比 ≥ 15% 的真值色）的最近色差 |
| 真值漏检 | 占比 ≥ 25% 的真值颜色里，到调色板最近色差的最大值 |
| 多出颜色 | 调色板里归属字符数达到门槛的颜色，到真值最近色差的最大值 |
| 译文色 | 译文最终选用的颜色，到该行主要颜色的最近色差 |

当前实测（2026-11-26）与 `--check` 阈值（实测 / 阈值）：

| 类别 | 行级字色 | 真值漏检 | 多出颜色 | 译文色 |
|---|---|---|---|---|
| `dark-code` | 1.8 / 4 | 1.5 / 4 | 1.5 / 4 | 1.8 / 4 |
| `light-ui` | 0.3 / 3 | 5.9 / 8 | 0.3 / 3 | 0.3 / 3 |
| `gray-aa` | 0.4 / 2 | 0.5 / 2 | 0.5 / 2 | 0.4 / 2 |
| `wallpaper-photo` | 0.0 / 3 | 0.0 / 3 | 0.0 / 3 | 0.0 / 3 |
| `gradient` | 0.3 / 2 | 0.3 / 2 | 0.3 / 2 | 0.3 / 2 |

## 已知边界

- **浅色底上没有横笔画的字形**。GDI 在浅底深字方向会把笔画边缘推到越过字色，估计器靠
  "上下紧邻背景的横笔画"找回真实字色（`frontend/js/screenshot/overlay-ink-plateau.js`）。`n`、
  `t`、`l` 这类字形没有可用的横笔画，不保留自身估计，归入同行已印证的颜色。`gen-light-ui.png`
  里 `const` 的纯蓝（`0000ff`）因此被并进标识符的蓝（`001080`），是"真值漏检 5.9"的来源。
  一行里所有字形都没有横笔画时（纯数字、`vol` 之类）过冲无从印证，字色偏暗。
- **重平滑渲染**（没有满覆盖像素，如 5-tap FIR 滤波）：只能外推，行级字色 ΔE76 均值约 1.9（中性字）/
  3.9（彩色字），其它档不超过 1；由合成基准 `frontend/js/screenshot/overlay-ink-synthetic.test.mjs`
  的压力档按"优于整行旧路径、且不到其三分之一"约束。
- **图标与徽标**：被 OCR 误识成文字的图标（如 Pinterest 标）任何取色都没有意义。
