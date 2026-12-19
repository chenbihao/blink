<h1 align="center">Blink</h1>

<p align="center">
  <strong>搜索只是开始。</strong>
</p>

<p align="center">
  Windows 丝滑启动器，让搜索、Chord、AI 与丰富的本地能力触手可及。
</p>

<p align="center">
  <a href="README_EN.md">English</a> · <a href="README.md">中文</a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/platform-Windows%2010%2F11-blue?style=flat-square" alt="Platform"/>
  <img src="https://img.shields.io/badge/rust-2024-orange?style=flat-square&logo=rust" alt="Rust"/>
  <img src="https://img.shields.io/badge/tauri-2-blue?style=flat-square&logo=tauri" alt="Tauri 2"/>
  <img src="https://img.shields.io/badge/license-MIT-green?style=flat-square" alt="License"/>
</p>

<p align="center">
  <img src="docs/images/blink-rust.png" width="680" alt="Blink Demo"/>
</p>

---

## 一个入口，完成更多操作

Blink 是一款 Windows 启动器，也是一套由 Chord 快捷动作、上下文感知和可组合能力构成的效率工具。

按下 `Alt + Space`，你可以搜索应用和文件，也可以直接处理眼前的内容：翻译选中文字、打开剪贴板链接、截图并 OCR，或通过 Chord 快速调用语音、便签和 AI。

这些功能并非彼此孤立。**截图、剪贴板、便签、OCR、翻译**和**插件**共享同一套能力底座，因此一个场景中的内容可以直接交给另一个能力继续处理，无需反复切换软件、保存文件或复制粘贴。

Blink 内置 AI 可以调用这些能力；经用户授权后，也可以通过 MCP Server 将它们提供给其他 Agent。

---

## 极速入口

<p align="center">
  <img src="docs/images/feature-search.gif" width="680" alt="极速搜索"/>
</p>

- **应用搜索** — 模糊匹配 + 拼音首字母 + 全拼（`wx` → 微信、`dksz` → 打开设置）
- **文件搜索** — 通过 Everything 搜索全盘文件，可一键安装托管引擎
- **网页与书签** — 关键词直达网站或搜索网页，`bm` 搜索浏览器书签
- **实时计算** — 计算公式回车即复制
- **剪贴板历史** — 后台记录，支持模糊搜索
- **Smart Tab** — `Tab` / `Shift+Tab` 采纳主次建议，补全关键词或调用上下文动作
- **极速响应** — 唤起 < 50ms，首个结果 < 20ms

---

## 智能感知

<p align="center">
  <img src="docs/images/feature-context.gif" width="680" alt="上下文感知"/>
</p>

Blink 会在后台静默感知你的上下文，但不会打扰你——看到就用，看不到不碍事。

- **划词感知** — 在其他应用选中文本，唤起 Blink 后自动抓取，一键翻译或搜索（有些应用未实现 UIA 文本接口，划词可能无法感知，可手动 `Ctrl+C` 复制后唤起，Blink 会自动读取剪贴板内容）
- **剪贴板感知** — 复制了 URL？自动推荐打开链接。复制了英文？自动推荐通过插件翻译
- **Ghost Text 补全** — 输入 `fy`，灰色提示 `fanyi `，按 Tab 快速采纳，直接开始输入要翻译的内容
- **逐项可控** — 每种感知都可以在设置里单独关闭

---

## 插件生态

<p align="center">
  <img src="docs/images/feature-plugin.gif" width="680" alt="插件生态"/>
</p>

插件运行在独立进程，崩溃不影响 Blink 核心。支持 Python、Node.js、Rust 或任何可执行文件。

- **插件中心** — 在设置中浏览、安装和更新官方插件
- **翻译** — 多引擎快译与独立翻译窗口，中英自动互换
- **离线词典** — 英汉查词、中文反查、词形与短语；双击英文单词弹出速查卡
- **天气查询** — 简洁的天气卡片
- **IP 查询** — 快速查看当前网络信息
- **更多可能** — 用你熟悉的语言写插件，JSONL 协议通信，几行代码就能接入

---

## Chord 增强

主窗口打开时，按住 `Alt` 查看当前可用的快捷动作，再按提示中的字母键即可触发。

| 组合 | 作用 |
|---|---|
| `Alt + W` | 打开工作台 |
| `Alt + A` | 区域截图 |
| `Alt + Q` | 打开 AI 对话窗口 |
| `Alt + Space`（按住） | 在主窗口或当前应用中语音输入 |
| `Alt + C` | 打开剪贴板历史 |
| `Alt + E` | 编辑当前内容，无上下文时打开空白编辑器 |
| `Alt + S` | 将输入框中的文字创建为便签，输入框为空时创建空白便签 |
| `Alt + 1~9` | 快速触发对应位置的结果 |

### 工作台

在主窗口按 `Alt + W`，或从托盘选择「打开工作台」。

<p align="center">
  <img src="docs/images/feature-chord-workspace.png" width="680" alt="工作台中的开发分组、工作区页签、底部 Dock 和右侧钉图与便签栏"/>
</p>

- **按项目整理** — 把常用应用、文件夹和网址固定到不同工作区，拖进分组。每个项目都用的工具放在共享 Dock。
- **随时接着用** — 把截图暂存到工作台，或把桌面便签收起来。在工作台按 `Alt + 1` 查看钉图，按 `Alt + 2` 查看便签。

[查看工作台的整理技巧与快捷键](docs/guide.md#3-工作台)

### 截图功能

<p align="center">
  <img src="docs/images/feature-chord-screenshot.gif" width="680" alt="截图功能"/>
</p>

截图后支持标注（矩形、箭头、文字、画笔、模糊、马赛克等）、OCR 文字识别、图上翻译、钉图置顶等。OCR 默认使用 Windows 内置引擎，无需额外安装；也可按需下载 PP-OCRv6，在本地获得更高质量的文字识别。

#### 长截图与 GIF 录制

截图框选区域后，可在工具栏继续：

- **长截图** — 滚动页面连续拼接，也可开启自动滚动；完成后继续标注、复制或保存。
- **录制（GIF / MP4）** — 调整帧率与光标选项后开始，支持暂停、继续；停止后修剪首尾、删帧、调速度和帧停留时间，再导出 GIF 或 MP4 操作演示。MP4 使用可选媒体引擎，首次可从导出窗口跳转安装；成品为无声视频。

### AI 对话

<p align="center">
  <img src="docs/images/feature-chord-ai.gif" width="680" alt="AI 对话"/>
</p>

### 语音输入

<p align="center">
  <img src="docs/images/feature-chord-voice.gif" width="680" alt="语音输入"/>
</p>

按住 `Alt + Space` 可以语音输入，支持云端（OpenAI / Groq）和本地（FunASR）双引擎，边说边出字，VAD 自动切句。

### 其他功能

<p align="center">
  <img src="docs/images/feature-chord-other.gif" width="680" alt="其他功能"/>
</p>

---

## AI、Skill 与 MCP 就绪

能力原子化：
<p align="center">
  <img src="docs/images/feature-capability.png" width="680" alt="Chord 模式"/>
</p>

能力调用：
<p align="center">
  <img src="docs/images/feature-ai-cap.gif" width="680" alt="Chord 模式"/>
</p>

MCP Server：
<p align="center">
  <img src="docs/images/feature-ai-mcps.gif" width="680" alt="Chord 模式"/>
</p>


Blink 中可复用的业务能力可以被 AI 调用，也可以通过开放协议连接外部工具：

- **内置能力调用** — AI 可以调用搜索、应用、窗口、图片、剪贴板、便签等能力
- **插件调用** — 已安装插件会进入统一的 AI 工具池
- **Skill 支持** — 支持通过 `SKILL.md` 为 AI 注入工作流程与专业知识
- **MCP Client** — Blink 可以连接外部 MCP Server，在对话中使用外部工具
- **MCP Server** — Blink 也可以把用户选择的本地能力提供给其他 Agent
- **独立授权** — 在功能目录中分别管理 AI 与 MCP 可以调用的能力，本地功能开关与外部授权互不混淆
- **供应商支持** — 内置 OpenAI、DeepSeek 等预设，可配置任何兼容协议的供应商或本地大模型（Ollama / LM Studio）
- **对话与附件** — 独立 Agent 窗口，支持图片、文本文件和音频附件；`/` 打开命令面板，`@` 选择附件
- **提示词与编辑器** — 保存常用提示词，连续听写后用 AI 整理、精简或互译，确认后应用

---

## 配置同步

在「设置 → 存储 → 配置同步」连接 WebDAV，在多台电脑间手动同步常用设置、快捷键与提示词库。也可单独同步工作台布局。本机路径、密钥、钉图和便签保留在各自设备上。

---

## 持续改进

- **主链路可靠性** — 持续保护唤起、焦点、输入和首个结果速度
- **能力底座收敛** — 以 Capability 统一原子执行，持续交互留在 Interaction，并让本地、AI 与 MCP 在授权边界内复用同一实现
- **能力可发现性** — 让用户和 AI 更容易看到、理解并调用已有能力

后续方向见 [Roadmap](docs/roadmap.md)。

---

## 安装

从 [Releases](../../releases) 下载最新安装包。

---

## 使用

1. 启动后 Blink 常驻系统托盘
2. `Alt + Space` 唤起输入框
3. 输入应用名（拼音首字母/全拼皆可）、算式、或插件触发词
4. `↑` `↓` 选择，`Enter` 或 `Alt + 1~9` 快速触发
5. 主窗口打开时按住 `Alt` 可以看到 Chord 快捷动作
6. `Esc` 或失焦隐藏

### 快捷键速查

| 操作 | 说明 |
|---|---|
| `Alt + Space` | 唤起 / 隐藏 |
| `↑` `↓` | 上下选择 |
| `Tab` | 采纳补全建议（如 `fy` → `fanyi `）或上下文推荐 |
| `Shift + Tab` | 采纳次建议 |
| `Enter` | 启动 / 复制结果 |
| `Alt + Q` | AI 对话窗口 |
| `Alt + A` | 区域截图 |
| `Alt + C` | 剪贴板历史 |
| `Alt + E` | 编辑当前内容；无上下文时打开空白编辑器 |
| `Alt + S` | 将当前内容创建为便签；无上下文时创建空白便签 |
| `Alt + W` | 打开工作台 |
| `Alt + 1~9` | 快速触发对应位置的结果 |
| `Alt + Space`（按住） | 语音输入 |
| `Esc` | 隐藏 |

完整功能清单与隐藏技巧见[《丝滑小妙招》使用指南](docs/guide.md)（应用内：设置 → 感知与交互 → 丝滑小妙招）。

English edition: [Tips & Tricks](docs/guide.en.md)（英文版可能滞后于中文版）。

---

## 开发

### 环境要求

- [Rust](https://www.rust-lang.org/tools/install)（版本以 [rust-toolchain.toml](rust-toolchain.toml) 为准）
- [tauri-cli](https://v2.tauri.app/start/prerequisites/)（`cargo tauri dev` / `cargo tauri build` 的 cargo 子命令：`cargo install tauri-cli --locked`）
- [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/)（MSVC C++ 工作负载；另需在「单个组件」中勾选**适用于 Windows 的 C++ CMake 工具**，用于构建 GGUF STT worker）
- [WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/)（Windows 10/11 通常已预装）

### 构建运行

```bash
# 首次开发前置：一键生成 dev 缺失的两类构建产物（均不入 Git，新克隆必须先跑；产物已就绪自动跳过）
# GGUF worker → resources/bin/funasr-worker/（tauri 构建脚本要求存在）；
# 插件 debug 编译 → target/debug/（dev 模式加载位置）。
# 强制重建 worker: cargo xtask funasr-worker
cargo xtask prebuild

# 开发模式
cargo tauri dev

# 打包发布（含 worker 与插件编译，自动覆盖前置内容，无需单独执行）
cargo xtask release

# 运行测试
cargo xtask test
```

### 架构概览

```
┌─────────────────────────────────────────────────────┐
│  Frontend (WebView2)                                │
│  纯 HTML/CSS/JS，无构建步骤                          │
└──────────────────────┬──────────────────────────────┘
                       │ invoke / event
┌──────────────────────┴──────────────────────────────┐
│  Tauri Commands Layer                               │
│  IPC 入口，连接前端与后端                              │
└──────────────────────┬──────────────────────────────┘
                       │
┌──────────────────────┴──────────────────────────────┐
│  Domain Layer (四域架构)                             │
│                                                     │
│  Awareness    ── 感知上下文（剪贴板/划词/前台应用）     │
│  Suggestion   ── 生产建议（Ghost Text / 智能推荐）     │
│  Routing      ── 路由决策（Query → 最佳动作）          │
│  Execution    ── 执行动作（统一入口，显式触发）         │
│                                                     │
│  SearchEngine ── 搜索引擎（应用/文件/计算器/剪贴板）   │
│  Capability   ── 能力层（截图/OCR/翻译/插件……）       │
│  AI Provider  ── AI 接口（rig-core，可切换供应商）     │
└──────────────────────┬──────────────────────────────┘
                       │
┌──────────────────────┴──────────────────────────────┐
│  Infrastructure Layer                               │
│  SQLite / Win32 API / 平台抽象 / 插件进程管理         │
└─────────────────────────────────────────────────────┘
```

### 想深入？

- [`docs/README.md`](docs/README.md) — 文档体系总览（产品愿景、里程碑、文档导航）
- [`docs/product.md`](docs/product.md) — 产品决策（为什么这么设计）
- [`docs/specs/`](docs/specs/) — 横切规范（怎么做·铁则）
- [`docs/phases/`](docs/phases/) — 各版本设计决策与踩坑记录

---

## 致谢

- [Wox](https://github.com/Wox-launcher/Wox) — Windows 上的先驱 Launcher
- [Alfred](https://www.alfredapp.com/) — 证明了全局输入框可以成为人机交互的第一入口
- [Lertaro](https://github.com/Lertaro/Lertaro) — Windows 上的开源文件搜索与效率启动器
- [Raycast](https://www.raycast.com/) — 现代化 Launcher 体验，插件生态的标杆
- [Flow Launcher](https://www.flowlauncher.com/) — Windows 上的开源 Launcher，社区驱动的典范
- [uTools](https://u.tools/) — 国产效率工具，本地化体验的参考
- [Quicker](https://getquicker.net/) — 功能集大成者的灵感来源
- [Everything](https://www.voidtools.com/) — 极速文件搜索，Blink 文件搜索的集成方案
- [Ditto](https://github.com/sabrogden/Ditto) — 超好用的剪贴板管理工具
- [QuickLook](https://github.com/QL-Win/QuickLook) — 文件快捷预览
- [PixPin](https://pixpin.com/) — 我愿称为最强截图应用
- [ScreenToGif](https://github.com/NickeManarin/ScreenToGif) — GIF 区域录制与轻量编辑体验的参考
 

---

## 许可

[MIT](LICENSE)
