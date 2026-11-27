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

**只留本地、不入库**：本目录顶层的真实截图（现有 10 张，含为图标过滤回归放的 `图标置信度.png`）、
它们在 `results/` 下的 OCR 结果、历史诊断脚本（`analyze_overlay_color.mjs`、`diag_*.mjs`）及其产物。
真实截图含私人内容与第三方素材，`.gitignore` 把它们挡在外面；评测脚本遇到它们会一并跑，但没有真值，
只列出结果供人眼核对。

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

第二条用本机的 PP-OCR 模型重新识别，刷新 `results/generated/*.ocr.json`。识别结果会经过低置信度
区域过滤（0.29.6，见下节）。这条命令会用 LF 重写全部 6 个夹具，提交时 git 会统一成 LF，内容没变的
直接 `git checkout --` 还原即可。字形随系统字体版本变化，换机器重新生成的图片和字符框可能与入库版本
不同，重新生成后如有差异应一并提交。

## 图标过滤回归（0.29.6）

OCR 把界面图标误识成文字时，区域通常只有 0–1 个字符，行级置信度明显偏低。管线在映射前按置信度
丢弃这类区域（多字符行 < 0.5、单字符行 < 0.8，缺省值只有 `ConfidenceFilter::default()` 一处）。
`图标置信度.png` 就是这条规则的回归对照：文件树、工具栏、桌面图标、文件夹图标与正文混在一起。

重新识别后核对：

| 图片 | 预期 |
|---|---|
| `图标置信度.png` | 28 行，无空行。单独成框的图标只剩 `RD`（Rider 徽标，置信度 0.996）；`习` `7` `口` `A` 不再出现 |
| `桌面图标.png` | 6 行，首行不再是图标的 `7` |
| `generated/gen-dark-code.png`、`gen-hidpi-code.png` | 各 10 行（行号 `6` 误读的 `L0`、`}` 误读的 `子`、2x 的行号 `1` 被丢弃） |

图标与文字框在同一行的（`器Cargo.lock`、`≡ LICENSE`）不在过滤范围内，照旧整行保留。
置信度很高的图标（Getty 徽标 `g`、"+"按钮读成的 `十`）也仍在结果里。

## 判定口径

每项都是 ΔE76（RGB 空间欧氏距离，0–441），按类别取各行均值：

| 指标 | 含义 |
|---|---|
| 行级字色 | 估计出的行级字色，到该行主要颜色（占比 ≥ 15% 的真值色）的最近色差 |
| 真值漏检 | 占比 ≥ 25% 的真值颜色里，到调色板最近色差的最大值 |
| 多出颜色 | 调色板里归属字符数达到门槛的颜色，到真值最近色差的最大值 |
| 译文色 | 译文最终选用的颜色，到该行主要颜色的最近色差 |

当前实测（2026-11-27）与 `--check` 阈值（实测 / 阈值）：

| 类别 | 行级字色 | 真值漏检 | 多出颜色 | 译文色 |
|---|---|---|---|---|
| `dark-code` | 1.6 / 4 | 1.3 / 4 | 1.6 / 4 | 1.6 / 4 |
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
- **图标与徽标**：被 OCR 误识成文字的图标（如 Pinterest 标）任何取色都没有意义。0.29.6 起
  置信度偏低的图标误识在 OCR 映射处就被丢弃，不再进入结果；置信度很高的（Getty 徽标读成的 `g`）
  和与文字框在同一行的（`器Cargo.lock`）仍会进来，这类行的取色同样没有意义。
