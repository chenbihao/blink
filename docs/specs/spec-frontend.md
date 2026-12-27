# 前端实现规范

> **怎么做（HOW）**——前端代码的硬约束 / 铁则。写或改前端代码前先读本文。
>
> 信念层（为什么可辨识度优先、为什么最小操作路径）见 `../product.md §五`；本卷只留落地铁则。各版本落地细节见 `../phases/`。

---

## 第一层：架构与资产组织

### 1.1 无 bundler 铁则（强制）

> **绝对约束**。Blink 前端是纯静态 HTML/CSS/JS，**无 npm、无 bundler、无构建步骤**。

- **禁止**引入需要 build step 的方案（webpack/vite/Tailwind CLI/DaisyUI）
- **允许**：纯 CSS 变量方案（Open Props）、独立 SVG 文件、标准 ES module
- **理由**：保护冷启动 SLO；前端薄到只剩渲染层，业务逻辑全在 Rust
- **反例**：Tailwind 要加构建或撞冷启动 SLO；DaisyUI 同理（见 phases/0.9 §五 关键决策）

### 1.2 CSS 七层架构（强制）

**加载顺序铁则**：`reset → tokens → themes → base → components → views → entries`

| 层 | 目录/文件 | 职责 |
|---|---|---|
| `vendor/` | `open-props/` | Open Props 原始变量（**仅作数值源，非命名源**） |
| `tokens/` | 语义映射 | 组件只见 `var(--space-md)`，**不见** OP 原始 `--size-3`；去 OP 化成本为零（改 `tokens/` 映射即可） |
| `themes/` | `dark.css` / `light.css` / 各主题 | 主题色变量覆盖 |
| `base/` | reset / 基础元素 | |
| `components/` | 14 个跨窗口复用组件 | `.btn` / `.modal-search` / `.icon` 等跨窗口共用 |
| `views/` | 窗口级样式 | `chat.css` / `settings-*.css` 等按窗口拆 |
| `entries/` | 每个 HTML 一个 link | `main.css` / `settings.css` / `chord-screenshot.css`——每 HTML 单 link 入口 |

> 落地决策与 JS 拆分（settings.js 4169→2133 行）见 phases/0.9 §五。

### 1.3 Open Props = 数值源非命名源（强制）

- 业务代码只引用 `tokens/` 的语义变量，**禁止**直接引用 `--size-3` / `--blue-500` 这类 OP 原始命名
- 这样去掉 OP 只需改 `tokens/` 映射，业务代码零改动

### 1.4 窗口预热复用（强制）

> **铁则**：静态系统窗口在启动后异步预创建并隐藏（`visible:false`），首次 show 复用预创建的 webview；动态窗口遵循下述例外，不按数量全量预热。

- **预热范围**：`chord-screenshot` / `context-menu` / `voice-overlay` / `chord-pin` / `chat` / `settings` / `content-editor` / `quick-panel` — 8 个静态 label 窗口全部预热（便签管理在工作台的便签栏里，没有独立的 `sticky-manager` 窗口；名称见 §1.6）
- **例外**：动态便签窗口（`sticky-{id}`）和独立插件窗口按需创建、重复唤起复用，关闭先保存再收起（见 §5.4）；不随安装数量全量预热，不默认每插件独立 WebView2 环境。插件窗口须有数量/缓存预算，优先回收隐藏空闲窗，不抢关可见的未交付会话；唤起重置与草稿策略见 [0.28 §3.2](../phases/0.28-plugin-platform-and-tools.md)。single-flight、ready 交接和焦点要求仍适用
- **时序**：预热由 `preheat_secondary_windows` 在启动后延迟异步执行，不阻塞 Alt+Space 主链路
- **创建 single-flight**：同一 label 的预热与用户唤起必须共用统一的 `get_or_create` 入口，并按 label 串行化“二次检查 + build”；禁止各路径独立执行 `get_webview_window().is_none() → build()`。并发调用只能有一个创建者，其余调用等待后复用同一窗口；创建失败必须释放创建态，允许后续重试
- **锁粒度**：创建锁只覆盖同一 label 的“检查 + build”，不得跨 label 串行化全部窗口，也不得覆盖后续 `show` / `focus` / `emit`；预热不得持有 Alt+Space 主链路需要的全局锁
- **存在不等于就绪**：窗口对象已创建（native/webview created）与前端监听器已注册（frontend ready）是两种状态。`show` 可在创建完成后执行；依赖前端监听器的首次 payload/event 必须通过 pending state、前端主动 pull 或显式 ready handshake 兜底，禁止假设 `build()` 返回后事件一定可达
- **状态提交以成功为准**：窗口 Visible/Hidden 等权威状态只能在对应 `show()` / `hide()` 成功后更新；禁止忽略窗口操作错误后仍乐观写状态，否则 toggle 会与真实窗口失步。`focus()` 失败至少记录带上下文的 `warn!`，关键输入窗口还需提供重试或失败恢复
- **容错**：预热失败打 `warn!` 日志但不阻断，用户唤起仍通过同一 `get_or_create` 入口重试；等待创建、复用、失败与重试需有适量结构化日志
- **窗口级初始化只执行一次**：`on_window_event`、系统菜单拦截、圆角等初始化必须收敛到统一创建成功钩子，或使用幂等 `ensure_*`；不得依赖“必定由预热创建”或“必定由用户路径创建”的分支假设
- **settings 特殊初始化**：`strip_window_border` + `enable_rounded_corners` 必须纳入统一创建成功钩子或幂等 `ensure_*`，预热创建与用户 fallback 创建不得产生不同外观
- **内存预算**：8 个预热窗口 + 动态便签，常驻内存 < 300MB（WebView2 每窗口 ~10-20MB）
- **隐藏即挂起 WebView（0.31.27）**：窗口显隐一律经 `WindowVisibility` 的 `show_with_webview` / `hide_with_webview`，禁止直接调窗口的 `show()` / `hide()`——那只切原生窗口，WebView2 仍按前台页满帧率渲染，隐藏窗口里残留一个动画就持续占 GPU（`src/arch_guard.rs` 有源码守卫）。页面加载完成 1.5 秒后仍隐藏的窗口由宿主自动挂起 WebView：隐藏时页面 `visibilityState` 为 `hidden`，`requestAnimationFrame`、`ResizeObserver` 与渲染事件不再派发，定时器按后台页节流，Tauri 事件与 `eval` 不受影响。依赖前端监听器的流程不得假设隐藏窗口里 rAF 会执行；确需只动原生窗口的调用在行尾标注 `native-only visibility` 并写明原因。取舍见 [0.31 §5.27](../phases/0.31-content-actions.md)

**插件主题注入**：宿主提供完整 tokens → 有效主题 → 公共页面基础样式；`auto` 须解析为实际主题，资产缺失须有明确失败/主题回退，禁止输出不存在的 auto.css。开发与发布模式分别验证资产可达性；页面与桥接权限边界见 spec-architecture §A7.5。

**反例**：预热任务和 `show_chat_window` 分别先检查 `chat` 不存在、再各自 `build("chat")`。两次检查都可能通过，随后争用相同 label；若用户唤起还在串行热键 effect 循环中等待该建窗路径，后续 Alt+Space 会一起排队。

### 1.5 vendor 第三方库版本管理（强制）

> **铁则**：`frontend/vendor/` 下所有第三方库必须有可追溯的版本记录，不能只放文件不记版本。

- **版本清单**：`frontend/vendor/VERSIONS.md` 是 vendor 目录所有第三方库的版本真源。升级时必更新。格式：

  ```markdown
  | 文件 | 包名 | 版本 | 来源 | 打包方式 | 引入日期 | 引入 phase |
  |---|---|---|---|---|---|---|
  | cherry-markdown.stream.min.js | cherry-markdown | 0.11.9 | npm tgz | 官方 UMD 产物 | 0.17.6 | 0.17 §3.4 |
  | tiptap.bundle.min.js | @tiptap/core+pm+starter-kit+markdown | 3.29.2 | npm + esbuild | 自打包 IIFE | 0.18.3 | 0.18 §3.2 |
  ```

- **自打包产物**（如 Tiptap）：打包脚本归入 `xtask/scripts/`（如 `bundle-tiptap.js`），版本号硬编码为常量（如 `TIPTAP_VERSION = "3.29.2"`），`cargo xtask <name>` 执行。与 `cargo xtask icons`（Lucide 图标脚本生成 sprite）同性质--预处理产物，运行时零构建，不违反无 bundler 铁则。
- **产物头水印**：自打包脚本在产物头部注入版本注释（包名+版本+构建日期），便于二进制文件也能追溯版本。
- **官方 UMD 产物**（如 Cherry）：文件名可不含版本号（保持 `cherry-markdown.stream.min.js`），但 VERSIONS.md 必须记录。
- **升级流程**：① 改打包脚本的版本常量 / 下载新版官方产物 -> ② 重新生成 -> ③ 更新 VERSIONS.md -> ④ review diff（changelog 对比）

### 1.6 界面名称与代码标识（强制）

- **用户看到的名称只在文案层**：面板窗口对用户叫「工作台」（英文 `Workbench`），与工作区（`Workspace`，`Tab` 切换的单位）区分；`../product.md §2.9` 的「通用文本编辑工作台」指编辑器，是另一个窗口。名称住在 i18n 字典、`quick-panel/strings.js` 和 Rust 侧的 Chord 标签 / 托盘 / 内容动作目录 / 能力描述里，文档与指南用同一个名称
- **标识不随名称变**：`quick_panel` 能力 ID、窗口 label `quick-panel`、命令名、文件名、布局与同步的存储契约照旧。改显示名称只动文案，不迁移数据；反过来，也不为名称对齐去改标识——旧布局、Chord 绑定和 ACL 都按标识匹配
- **反例**：界面写「快捷面板」而新文案另起「面板」「钉图面板」；或把 label 改成 `workbench` 导致既有布局与同步快照失配

> 改名不改标识的定案与理由见 [0.31 §3.18](../phases/0.31-content-actions.md)。

---

## 第二层：设计 token 与主题

> **唯一真源**：`frontend/css/theme.css` 的 `:root` 区块（与各主题变量并列）。

### 2.1 分层心智

- **色彩层**（随主题切换）—— `--bg / --text / --accent / --surface / --shadow` 等，`dark|light|gruvbox|nvchad-*|genshin-*` 主题各自覆盖
- **形状与节奏层**（跨主题共享，不随主题变）—— `--radius-* / --transition-*`，固化「同一款 UI 在不同主题下形状一致，只换颜色」

### 2.2 圆角四档（强制）

| Token | 值 | 使用场景 |
|---|---|---|
| `--radius-sm` | 4px | tag/input 内嵌打勾等细节元素 |
| `--radius-md` | 6px | 按钮、卡片主流（15+ 处占比最高） |
| `--radius-lg` | 8px | 大面板/perf-section 类大卡片 |
| `--radius-xl` | 12px | 顶级容器（主窗输入框、模态外壳） |

### 2.3 过渡时长三档（强制）

| Token | 值 | 使用场景 |
|---|---|---|
| `--transition-fast` | 0.1s | 悬停/点击的即时反馈 |
| `--transition-base` | 0.15s | 状态切换默认（color/border 联动） |
| `--transition-slow` | 0.2s | 大幅度形变、淡入淡出、开关滑块 |

### 2.4 token 使用铁则

1. **新增 CSS 优先用 token，不 hardcode 数值**——出现新圆角/过渡值，先反思能否复用现有档；确实特殊（如 chord-ball 圆球 `border-radius: 50%`、结果 hover 超快 `0.08s`）才保留原写法
2. **低频/特例值保留原写法，不搞过度归一**——`border-radius: 10px / 9px / 5px / 2px / 24px` 这类**单次使用**的值继续 hardcode；强行加 `--radius-2xl` 反而稀释语义
3. **色彩绝不 hardcode**——任何颜色必须走主题变量（`var(--text)` 等），否则主题切换会瞎眼；圆角/过渡允许 hardcode 特例，颜色不允许

> 未迁移 token 的历史存量（间距 `--space-*`、阴影 `--elevation-*`）属工程债，按需收敛，不阻塞本铁则。

### 2.5 主题系统

- **选型**：Catppuccin（dark=Mocha / light=Latte）+ auto 跟随系统
- **配色全走 CSS 变量**，主题切换只改变量值
- 当前 82+ 套主题全保留（phases/0.9 §五）

---

## 第三层：视觉铁则（可辨识度）

> 信念层"UI 是功能面不是装饰面"见 `../product.md §五`。本节是它的落地铁则。

### 3.1 中文不用斜体（强制）

**规则**：UI 中的**中文文本**一律不用 `font-style: italic`。英文/代码/引用可保留斜体。

**替代方案**：

| 需求 | 做法 |
|---|---|
| 视觉弱化（次要文本/hint/subtitle） | `opacity: 0.6` |
| 强调 | `font-weight: 600` + 主题强调色 |
| 引用/代码 | `<code>` + 等宽字体 + 弱背景色 |

### 3.2 主题对比度（强制）

- 正文对比度 ≥ 4.5:1，大字 ≥ 3:1（WCAG AA 底线）
- 次要文本弱化只允许两条路径：① `opacity: 0.55~0.75`（保色相）② 主题预设的 `overlay0/1/2` / `subtext0/1`
- **禁止**新调低饱和度灰（如 `#888`）——不同主题下对比度不可控

### 3.3 稳定视觉重量（强制）

- 弱信号绝不撑布局：Ghost 行内叠加、Chord 提示条底部固定
- 首屏结果条数由屏幕高度决定（下限 4 上限 9），不随内容跳变
- 感知/推荐/AI 通道不加高首屏：Context 命中进首屏时替换低分候选，不追加到顶部

### 3.4 分数 DPI 下的透明背景 tile seam（强制）

> **跨版本重复踩坑**：0.12.8 对话窗口踩过，0.17.7 便签管理界面又踩——分数缩放（125%/150%）下透明背景窗口的 GPU 光栅化 tile 边界会产生斜线伪影，肉眼看着像 italic 但根因不是 `font-style`。

- **次级窗口 `background_color` 必须设不透明色**（`windows.rs` 的 `create_*_window` 已统一设置；新建窗口勿漏）
- **例外仅限需要透出系统磨砂层的窗口**（主窗口 `main`、右键菜单 `context-menu`、工作台 `quick-panel`）：建窗 `transparent(true)` + `shadow(false)`，页面背景保持透明、用 `var(--bg-glass)` 绘制底色。系统阴影会让无边框窗口的客户区内缩，玻璃层与页面内容错位。页面须显式声明 `--glass-opacity: 1`（token 层默认 0.85），由脚本按「磨砂质感」与窗口透明度写入。设置页、便签、对话窗等其他次级内容窗口仍须不透明
- **避免 `opacity:0` + `transform` 创建合成层**做显隐——用 `visibility:hidden` 或 `.hidden` class 替代
- **中文文本容器补 `font-style: normal` 作防御**——即便没显式写 italic，防止继承链意外触发
- 若怀疑出现斜线，先查窗口透明背景 + DPI 缩放，**别先归因为 italic**

### 3.5 用户可见日期与时间（强制）

- **统一格式**：日期使用 `YYYY-MM-DD`，时间使用 24 小时制 `HH:mm`，完整日期时间使用 `YYYY-MM-DD HH:mm`；同日且上下文明确时可只显示 `HH:mm`。秒仅在诊断、精确排序等有实际需要的场景显示，普通结果不附加毫秒。
- **按需展示**：时间直接影响用户判断时才显示，例如天气有效时间、历史记录时间和缓存获取时间。即时查询结果无需为每项重复展示完整日期；缓存时间保留原获取时间，同日可显示“缓存于 HH:mm”，跨日补完整日期。
- **时区有明确语义**：普通事件时间按用户本地时区展示，默认不附加偏移。天气等地点业务时间保留地点/来源时区，需要区分时明确标注“地点当地时间”或 `UTC+08:00`；禁止裸 `+8`、无说明的偏移以及静默改变业务日期。
- **原始值与展示分责**：协议/存储保留原始时间语义、时区与精度，展示层格式化为上述可读形式；ISO 8601 / RFC 3339 等机器格式不直接拼入普通界面，不因显示简化而丢失原始时间信息。无时区或无效值保留其已知语义，不猜测时区或伪造当前时间。

---

## 第四层：组件铁则

### 4.1 键盘提示样式统一（强制）

**唯一真源**：`frontend/css/components/kbd.css` + `frontend/js/shared/kbd.js`。修改键位视觉只改这两个文件，业务模块不允许再造轮子。

| 场景 | 生成路径 | 反面 |
|---|---|---|
| 单键 | `<kbd class="kbd">Enter</kbd>` 或 `renderKey("Enter")` | 直接写 `[Enter]` |
| 组合键 | `renderCombo("Alt+A")` → 自动嵌 `.kbd-plus` `+` 连接符 | `<kbd>Alt</kbd><kbd>A</kbd>` 无连接符 |
| 平台差异符号（`⌘`/`⌥`） | **不用**——坚持 `Alt`/`Ctrl` 文本 | `⌥A` / `⌘K` macOS 符号 |
| i18n 文案插键位 | `{{key:Tab}}` 模板 + `renderHint` 替换 | 硬编码字符串拼装 |
| 按住修饰键才显示的角标 | `renderKey("1")` 生成的键帽加 `kbd-hint`，定位在目标控件内；可见性只跟根元素的 `data-alt-down` / `data-ctrl-down` | 各窗口自写一套显隐样式，或常驻显示编号 |

**分隔符语义**：键与键之间（同组合）用 `+`（`kbd-plus`）；提示之间（不同操作/Chord）用竖线 `│`（`chord-sep`）；`·` 圆点保留给"参数分隔"语义。

**按住修饰键的角标**：根元素上的 `data-alt-down` / `data-ctrl-down` 统一由 `shared/key-hints.js` 的 `markHeldModifiers(target, root, {alt, ctrl, accept})` 按 keydown / keyup 维护，失焦自动清掉，界面隐藏时调用它返回的清理函数；不在各窗口另写按键跟踪。`Alt` 的 keydown 只在 `accept` 通过时才拦截——WebView2 会把单独按下的 `Alt` 交给窗口菜单并吞掉 keyup，但在输入框、IME 组字、对话框或浮层打开时必须原样放行，此时也不做标记。窗口内的 `Alt+数字` 快捷键只在同样的条件下生效。键是在别的窗口按下的（按住 `Alt+W` 打开工作台）时，页面见不到那次 keydown：由宿主在交接键盘时告知，页面用同一模块的 `reportHeldModifiers(root, {alt, ctrl})` 标记；此后 keyup 照常清除，任何不带该修饰键的按键事件也清除标记，免得键恰好在宿主读取与页面收到之间松开时留下假标记。现有用例是截图工具栏与工作台 Dock，落地见 [0.31 §3.19 / §5.25](../phases/0.31-content-actions.md)。

### 4.2 图标用包禁 emoji（强制）

**铁则**：UI 占位一律走 **Lucide sprite**，禁用 emoji 字符。这条是防回退铁则——图标包已落地，但需文档钉死防止新代码重新引入 emoji。

**API**（`frontend/js/shared/icon.js`）：
- `renderIcon(name, opts)` / `iconHTML(name)` / `ensureSpriteLoaded()`
- 样式（`frontend/css/components/icon.css`）：`.icon { width/height: 1em; stroke: currentColor; fill: none; stroke-width: 1.75 }`——尺寸跟 `font-size`、颜色跟主题 `currentColor`，零主题适配
- 引用：`<svg class="icon"><use href="#icon-{name}"/></svg>`
- 第三方 PNG 图标走 `.icon-mask`（CSS mask 上色）

**选型理由**：Lucide（`lucide.dev`，ISC 授权）——线性 1.5-2px stroke 与 Blink 极简暗色调一致；每图标独立 SVG 与"无 bundler"铁则契合；`stroke: currentColor` 主题色自动传导；~1600 图标覆盖当前 29 个占位有余量。对比排除 Tabler（偏工程化）/ Phosphor（多权重用不上）/ Remix（偏厚）。详见 phases/0.10 §11.2。

**操作手册**（加/换/升级图标，phases/0.10 §11.6）：

| 操作 | 步骤 |
|---|---|
| 换一个已在 sprite 里的图标 | HTML 改 `<use href="#icon-{name}"/>`；或 JS 改 `iconHTML("xxx")` / `BUILTIN_ACTION_ICONS` map 的 value。可用图标见 `frontend/assets/icons/manifest.json` |
| 新增图标（sprite 里没有） | ① [lucide.dev/icons](https://lucide.dev/icons) 取 kebab-case 名 → ② 追加到 `xtask/scripts/fetch-lucide-icons.py` 的 `ICON_LIST` → ③ 跑 `cargo xtask icons` 重新生成 sprite（本地打包，运行期零网络）→ ④ 引用 |
| 升级 Lucide 版本 | 改 `LUCIDE_VERSION` 常量重跑脚本。注意 1.x 起 tag 无 `v` 前缀；跨大版本可能有图标改名（如 `alert-triangle` → `triangle-alert`） |

**视觉配色**：所有 icon 走 `stroke: currentColor`，父容器 `color: var(--accent)` 让图标跟随主题主色自动变色。尺寸特例（chord-screenshot `.tool-btn .icon` 16px、ai-icon-badge 14px）按需 override，不破坏默认 1em。

### 4.3 名称提示统一走 name-label（强制）

**唯一真源**：`frontend/js/quick-panel/name-label.js` + `.qp-label`（`frontend/css/views/quick-panel.css`）。**工作台里不给元素写 `title`**：浏览器原生提示不跟主题、有延迟、样式突兀，一律由面板自己的名称提示代替。其他窗口若要接入，沿用这同一模块，不另写一套。0.31.13 落地，取舍见 [0.31 §5.14](../phases/0.31-content-actions.md)。

| 场景 | 做法 | 反面 |
|---|---|---|
| 给元素名称 | `setLabel(el, text)`；`view.js::button()` 已内置，没有可见文字的按钮自动带名称 | `el.title = …` |
| 位置 | 默认在目标下方居中，贴边内收，底部放不下翻到上方；Dock 的名称在图标上方 | 挂在卡片上的伪元素（被网格裁切），或普通定位层（被模态对话框盖住） |
| 时机（0.31.22 起） | 指针进入或键盘焦点为 `:focus-visible` 时立即显示。移出缓冲 80ms，换目标立即替换或清除。拖动、编辑、按下、滚动、缩放、收起时清除 | 为显示添加等待计时器，或让旧目标的关闭计时器误关新提示 |
| 可见卡名 | 名称或状态行截断时，在原文字位置显示完整内容。关闭提示时恢复原字 | 完整短名重复提示，或提示关闭后原字仍隐藏 |
| 已有悬停预览的列表 | 不设名称提示（右栏的钉图与便签卡片） | 再叠一层名称盖住相邻卡片 |

**实现约束**：名称节点是 `popover="manual"`，进顶层，不被任何容器裁切，也不参与自动关闭；`name-label.js` 不导入 `view.js`（后者导入它），避免循环导入。定位是纯函数 `placeLabel`，有单测。显隐用 popover 的开合，不做 `opacity` 过渡（§3.4）。

---

## 第五层：交互铁则

> 信念层"最小操作路径 / 永远留 escape hatch"见 `../product.md §五`。本节是前端代码里的落地铁则。

### 5.1 异步竞态防护（强制）

**铁则**：异步结果回流前**必校验版本/id 是否过期**，旧结果不得覆盖新结果。这是界面抖动、数据错位的主要根因。

| 场景 | 校验手段 |
|---|---|
| 搜索 `blink://results` | 后端带 query id / 前端比对当前 query，过期丢弃 |
| OCR / 翻译 / 截图识别 | 区域切换或重选时，旧任务回调检查 `cancelled` 标志 |
| 多源并发（sync+async 双 lane） | 每批结果带 epoch，前端只接受 ≥ 当前 epoch 的批次 |

**禁止**：不校验直接 `innerHTML = 新结果`——慢响应覆盖快响应、切换后旧内容闪回。

**搜索防抖**只延迟请求发送。输入或筛选变化时立即更新当前 query 并使旧请求失效；筛选重查读取输入框当前值，复用同一输入处理路径。

**跨窗口生命周期任务**（OCR / 翻译 / Pin 图 / 导出 / 长截图合成）还必须满足：

- 任务启动前取得完成任务所需的**自有数据快照**（bytes / `ImageBitmap` / 独立 Canvas 等），不得在窗口隐藏、复用或销毁后继续读取 DOM 中的可变 Canvas
- 每轮交互使用独立 epoch/session id；旧任务只能提交或清理所属会话，不能覆盖、清空新会话状态
- 合成前校验输入资源已就绪且宽高均大于 0；无效输入走可诊断错误/降级路径，禁止直接进入 `drawImage`

**invoke 与事件到达顺序不保证（强制）**：Tauri 的 `invoke()` 返回与 `emit` 事件推送之间没有先后保证——命令/插件足够快时，结果事件会先于 invoke 携带的占位批到达（0.25.20 实测：占位成为同 seq 无人清理的增量，结果与 loading 同屏；builtin 网络插件耗时长必先回 invoke，踩不到此窗口）。同一 seq/source 的状态提交必须幂等且可丢弃：追加占位等中间态前先检查是否已有真实结果，已有则丢弃占位；**「已有真实结果」只看本批之前已入列的条目——同批内先于占位处理的同 source 非占位项（如 args.hints 引导项）不算**（0.26.20 修订：0.26.17 引导项与插件占位同 source，旧判定把同批引导项当真实结果、误丢占位）。禁止假设「先 invoke 返回、后事件到达」的时序。

**慢 action 走 ReturnItems 通用协议（强制，0.26.20 修订）**：主窗内执行时间不可忽略的动作（网络检查等）由 descriptor 声明 `BuiltinResultAction::ReturnItems`（见 spec-backend 动作协议），前端**不得按 capability id 特判**。链路：`Action.awaitResult=true`（投影自 descriptor）→ Enter 先展示结果区独占占位行（`results.showActionPending`，主行文案 key 由 `Action.hint` 下发、副行固定 `t("action.please_wait")`，与插件占位同 spinner 视觉）→ `run_builtin_action` 返回 `{items}`（后端构造的标准条目数组，含本地化文案与 Lucide `icon` 字段）→ `results.settleActionItems` 零加工整体替换（条目走 createItem 常规渲染、自带 actions 可再次触发）；普通动作返回 `{done}`（后端已隐藏主窗），前端不追加反馈。等待/结果态不占 statusbar 提示栏、不用窗口底边 toast；invoke 抛错时以通用错误行收尾（占位不得悬挂）。占位被新搜索/窗口隐藏清掉后 settle 必须幂等 no-op（迟到结果不覆盖新内容）。毫秒级本地动作不声明 ReturnItems（闪烁比空白更差）。

**合成条目图标协议**：无 `lnk_path`/`icon_path` 可懒加载的后端合成条目（检查更新结果行等）用 `icon` 字段直给 Lucide 图标名，`createItem` 通用分支渲染——禁止为单个 source 加图标短路分支（weblinks/bookmarks 为历史存量，新条目一律走 `icon` 字段）。

### 5.2 窗体尺寸稳定（强制）

**铁则**：内容变化不得导致窗口反复 resize 抖动。

- **测高度必须 rAF 后测**：DOM 改完直接读 `offsetHeight` 会拿到旧 layout。参考 `window-size.js::syncWindowSize()`（`requestAnimationFrame` 回调内测量）
- **预留稳定槽位**：频繁变化的内容（如 statusbar 单/双行）用 `min-height` 预占高度
- **首屏结果条数固定**：由屏幕高度算一次，不随内容数量 resize

### 5.3 悬浮层留消失延迟（强制）

**铁则**：悬浮窗 / 浮动面板 / tooltip 关闭前留 **hover 缓冲期**——定时器触发关闭后，鼠标移入即取消关闭，防止鼠标移动路径上误关。

- 实现模式：`mouseleave` 启动关闭 timer → `mouseenter` clear timer。**不裸绑即时隐藏**
- 典型场景：截图工具栏、OCR 面板、钉图窗口、误点保护（点选区外 `setTimeout(…,0)` 延迟绑定关闭监听）
- 参考实现：`frontend/js/screenshot/index.js` 的 `singleClickTimeout` / `mouseleave` 状态清理模式

### 5.4 持久化窗口可靠性（强制）

> 便签的核心承诺是"放在那里就不会丢"--只靠用户点保存或退出时写库，覆盖不了崩溃和系统强制结束。0.16.7/0.16.11 摸出这套范式，未来笔记/Todo 等持久化窗口复用。

- **短防抖自动写库**：内容输入用短防抖落库，不能只靠手动保存
- **失焦 / 隐藏 / 关闭前强制 flush**：防抖中的未保存内容在这些节点必须强制落库
- **区分"用户关闭窗口"和"应用整体退出"**：用进程级 `IS_APP_EXITING: AtomicBool` 标志--退出时不 `prevent_close`、不改 `visible`；退出前 `flush_all_*_windows()` 确保防抖内容落库
- **启动恢复不阻塞主链路**：异步 spawn 读取持久化窗口，不抢 Alt+Space 的焦点；恢复循环加节流/验证
- **显示器变化钳制到可见工作区**：`clamp_*_geometry` 把离屏窗口拉回最近可见工作区
- **单条恢复失败只记日志跳过**：不阻断其他窗口和主窗口 P0 唤起
- **窗口外壳复用**：关闭=保存并收起（0.31.9，此前是单纯的 `prevent_close` + hide），物理销毁只在草稿被丢弃/退出时；动态数量窗口（如 `sticky-{id}`）按需创建但复用同一套机制
- **关闭前先保存再提交**（0.31.9）：`×`、`Esc` 与系统关闭请求是同一条路径——窗口先把此刻的几何落库，再把最后一版正文和手里的 revision 交给后端，一次提交完成校验、保存和收起，成功后才 hide；失败时窗口与内容都不动并提示原因。专属窗口与借出的预热窗口共用关闭请求-应答，前端超时没回应才按已落盘的数据收起。被别的入口收起时，窗口先保存并回报新的 revision，宿主再提交

### 5.5 输入状态：后端单一真源，前端只消费（强制）

> 0.18.7 收敛。此前前端 50ms 轮询 Alt 状态、`set_chord_mode` 反向控制后端、合成 keyup 时间窗猜测，多真源长期分叉导致安装后 Alt/Chord 行为混乱。

**铁则**：物理键状态（Alt 是否按下）、Chord 独占会话、主窗口可见性，**后端是唯一真源**。前端只消费后端推送的状态，不反向控制。

| 禁止 | 替代 |
|---|---|
| 前端定时轮询后端物理键状态做 UI 决策 | 监听后端 `INPUT_STATE_CHANGED` 事件 + 注册时拿快照，用 UI revision 去重/拒绝旧状态 |
| 前端通过 IPC 反向开关后端输入状态（如 `set_chord_mode`） | 后端状态机据 view context（ready/query_empty/ai_mode）自行决定 exclusive |
| 前端用时间窗猜测合成键事件（如 200ms synth keyup） | 后端用 Raw Input + Hook 双源校正，不猜 |

**防御式消费**：键盘事件处理用 `inputState.isAltDown() || e.altKey`--后端快照抵抗 WebView synthetic keyup，事件自带 `altKey` 覆盖状态事件尚未到达的即时边沿（§5.1 异步竞态防护在键盘事件上的具体表现）。不得只用 `e.altKey`。

**视图上下文上报**：前端只上报离散视图状态（`ready/query_empty/ai_mode`），不逐字符同步 query 文本给后端输入状态机；字段未变化不发送。

**适用范围**：这套真源管的是注册为输入视图的窗口，服务主窗的 Chord 独占判定。工作台不注册输入视图，也不订阅状态事件——宿主只在它显示、交接键盘的那一刻告知 `Alt` 是否仍按着（`showQuickPanel` 的第三个参数 `held`），此后 Dock 的 `Alt+1` ~ `Alt+9` 与按住 `Alt` 的角标只读自己页面的键盘事件，失焦即作废（§4.1，[0.31 §3.19](../phases/0.31-content-actions.md)）。

> 落地（InputUiState 协议、view epoch、register_main_input_view）见 [phases/0.18 §3.7 四类独立 ID / 配置快照 / 首次状态同步](../phases/0.18-enhancement-chord.md)。

### 5.6 混合 DPI 与跨屏浮层（强制）

> 0.19 多屏截图收敛出的通用契约。截图 overlay、选区、工具栏、控制点、菜单、Pin 图和其他跨屏浮层均适用。

**坐标空间必须显式区分**：

- 屏幕坐标与截图位图坐标使用**物理像素**
- DOM 布局、Pointer/Mouse 事件使用 **CSS 像素**
- CSS 与位图的权威换算比例来自实际渲染尺寸（在视觉 transform 之前测量）：

  ```text
  renderScaleX = canvas.width  / canvas.getBoundingClientRect().width
  renderScaleY = canvas.height / canvas.getBoundingClientRect().height
  ```

- `devicePixelRatio`、窗口 DPI、目标显示器 DPI 不得假设相等；它们只能用于目标显示器识别、视觉补偿或异常兜底，不能替代实际 `renderScale`

**几何与视觉缩放分离**：

- 跨多个显示器的同一个 HWND/WebView 只有一套 CSS 渲染比例；浮动 UI 在目标显示器上的视觉补偿为 `uiScale = targetMonitorDpr / renderScale`
- 选区、截图内容和 Canvas 等几何层保持真实坐标，禁止为“看起来大小一致”整体 transform；只缩放工具栏、控制点、菜单等 UI 壳层
- 放置、避让和边界判断必须使用缩放后的**视觉尺寸**，不得用未缩放的 `offsetWidth/offsetHeight` 直接钳制
- 图片、长截图等内容层允许受控地超出屏幕；关键控制面、关闭入口及最小可拖拽区域必须留在可见工作区，保证用户始终能找回和操作

### 5.7 设置页跨 Tab 深链（强制）

**唯一入口**：设置窗口内部的跨 Tab 跳转统一使用 `frontend/js/settings/navigation.js` 的 `navigateSettings()`；业务 Tab 不得自行拼装“点击 `.tab` + `setTimeout` + `scrollIntoView`”。

- 设置页所有 `.panel` 共用 `.content` 滚动容器。Tab 切换必须清除上一 panel 遗留的 `scrollTop`，避免新页面顶部被旧偏移裁切；手动点击、后端 `eval` 激活和内部深链都适用。
- 异步渲染目标通过 `prepare` + `waitForSettingsTarget()` 等待真实就绪，禁止用固定 `setTimeout(100)` 猜测 DOM 已完成。
- Tab 激活必须推进 navigation revision；异步准备或等待结束后校验 revision，过期深链不得滚动或聚焦用户已经切走的 panel。
- 定位由 helper 统一执行 `scrollIntoView`；需要聚焦时传 `focusTarget`，并使用 `focus({preventScroll:true})`，禁止聚焦引发第二次滚动。
- 深链目标应优先对齐语义 section 标题并配置 `scroll-margin-top`，不要默认把高卡片 `block:center` 后裁掉上下文；确需居中（如定位单行配置）才显式传 `block:"center"`。
- 仅切换 Tab 也使用同一入口并省略 `target`，避免业务模块再次直接查询并点击 `.tab[data-tab]`。

### 5.8 程序化写入输入框必须显式滚动跟随（强制）

> 0.25.12 实测锚定的 Chromium 硬约束：裸 `value=` 赋值会把 `scrollLeft` 重置为 0；程序化 `setSelectionRange` 即使有焦点也不触发滚动到光标。

**铁则**：所有程序化整串写入 `input`/`textarea` 的路径（事件回填、终稿上屏、粘贴、状态恢复），写入后必须显式「设光标到末尾 + 滚动到末尾」，不得假设浏览器会跟随光标。已有自带显式滚动的 rAF 跟随链路（如录音 partial 逐字上屏）不受影响；**新增写入路径一律补齐**。

### 5.9 Chord 动作展开体排序：设置功能在快捷键上方（强制）

`.chord-row-body`（chord 面板动作展开体）内部顺序固定为：**功能设置区块（`chord-clipboard-detail` / `chord-screenshot-detail` 等）→ 触发键绑定（`chord-field`，Alt+字母录制）→ 全局快捷键块（`chord-global-block`，RegisterHotKey 注册）**。触发键绑定与全局快捷键同属键绑定组，永远沉底。

- 依据常用度：动作的功能设置（剪贴板上限/截图预热线程等）是高频调整项；键绑定（触发键录制 + 全局键注册/重试）是低频项（0.25.29 用户裁决）。
- 新增动作的展开体配置区块按同一规则落位：改行为的在前、绑键的在后；侧栏 tab 分组与此约定无关，不因常用度调整分组。

### 5.10 主窗口列表导航统一（强制）

- 普通搜索和剪贴板共用 `app.search.wheel_mode`；设置归通用页，领域模块不得持有独立滚轮偏好。滚轮归一化、累积余量与上下文复位统一由 `main-window/list-navigation.js` 管理。
- 方向键固定逐条导航，跨视口边界平移一条；PageUp/PageDown 固定整屏，Alt+数字对应当前视口。滚轮偏好只影响滚轮。
- 查询/模式/窗口会话、滚轮偏好与页大小切换须作废旧余量；热切偏好保留视口、高亮、多选和已加载结果。整页模式同样累积小幅输入，禁止每个非零 delta 都翻页。
- 状态栏依据实际视口投影：页对齐显示页码，非对齐显示范围；流式结果尚有后续时展示已加载量与 `+`。AI 内容和命令视图保留自身滚动语义。

### 5.11 内容右键菜单：目录驱动与三段式（强制）

> 0.31 落地，覆盖主窗的文本 / 图片 / 文件条目、工作台右栏的图片卡片与预览窗格、贴图窗口。各 surface 的承接细节见 `phases/0.31-content-actions.md`。

- **内容动作的行不在前端手写**：出不出、文案、先后由后端 `content_actions` 下发，前端经 `shared/content-menu.js` 取菜单项并执行，只把目录行映射成自己的菜单项形状；不抄一份规则、不预读开关——禁用的动作不能借右键复活。相关的菜单与提示文案一律走 i18n，不硬编码中文。
- **菜单采用三段式**。依次为对象本地项、按组分隔的内容动作、管理项。仅在非空段之间显示分隔线，各窗口的菜单行均使用纯文本和单层布局。
- **目录异步更新**。本地项立即可用，内容段先出占位行，目录到达后原地更新（§5.1），加载失败换成失败态行。工作台重绘同一菜单时按稳定行标识恢复键盘焦点。贴图窗口还要校验请求代次与会话代次，迟到的结果随旧菜单丢弃。
- **预览上的菜单只锁菜单期间**：工作台从悬停预览（图片或便签）内发起的菜单把预览留在屏上，菜单结束（选中 / 关闭 / 被取代）即释放并恢复悬停关闭；点击打开的预览不受影响。相关的提示文案连同标点一律走 i18n 模板，不在拼接处写死全角符号。
- **执行统一走 `runContentActionOn`**。应用层负责主窗开窗前的让位和失败恢复，前端在取料后确认条目与选区，原生层核对窗口可见代次。点击后必然关闭的浮层只参与目录回流和点击时的校验。调用面按发起会话处理自己的收尾。共享层在复制与呈现文本前复核发起会话，复制失败时保留全文、编辑入口和重试入口，`cancelled` 走取消分支。贴图的「识别文字 / 翻译图片 / 暂存到工作台」由窗口本地执行，入口仍由目录提供。

---

## 第六层：工程债（收敛中）

### 6.1 inline style 限制

- **禁止**新增 `style.display = "none"/""` 显隐切换——改 `.hidden`/`.is-open` class + CSS
- HTML 内联 `style="` 尽量外提到 CSS（settings.html / chord-screenshot.html / pin.html 是历史存量，按需清理）

### 6.2 单文件行数阈值

- 目标：单文件不超过 **~1000 行**
- 0.14 已形成的拆分范式（见 `phases/0.14 §九`）：
  - 截图 overlay：`chord-screenshot.js` 作为入口，职责下沉到 `ss-*` 模块
  - AI 设置：`settings/tabs/ai.js` 作为入口，子域下沉到 `settings/tabs/ai/*`
  - 对话样式：`css/entries/chat.css` 作为入口，组件样式下沉到 `css/views/chat/*`
- 入口文件只负责装配、初始化与稳定导出；拆分时必须保留自定义协议、IPC、事件名和加载顺序，不得臆造新的后端 command
- 历史 `style.display` 存量尚未清零；拆分完成不等于样式债清零，后续按触达范围迁移为 class

#### 6.2.1 结构拆分护栏（强制）

> 0.14 §9.2 教训：截图 overlay 拆 `ss-*` 时，一度把取图自定义协议误改成不存在的 `screenshot_get_image` command，静态核对才发现。结构拆分是机械重构，但**外部契约不能动**。

拆分巨石文件（如 `chord-screenshot.js` → `ss-*`、`settings.js` → `settings/tabs/*`、`chat.css` → `views/chat/*`）时，必须逐项保持以下外部契约不变：

1. **Tauri command 契约**：`generate_handler!` 注册的 command 与前端所有 `invoke()` 字面量逐一核对（拆分后 invoke 仍命中后端注册，不能凭空造新 command）
2. **事件名契约**：Rust `blink://*` 事件常量与前端事件常量模块逐一核对（0.14.6 后两端已有集中清单）
3. **加载顺序与导出**：HTML/CSS/JS 入口的加载顺序、模块导出名、初始化时序（拆分后入口装配顺序必须复现原行为）
4. **自定义协议 vs IPC 边界**：如截图像素走 `blink-screenshot` 自定义协议读取，**不能因拆分臆造 `screenshot_get_image` command**——协议与 command 是不同链路

拆分完成后逐项静态核对上述四点，不能只靠"功能正常"冒烟判断。

### 6.3 落地检查清单（每次写前端代码自问）

- [ ] 新写 CSS 里有中文选择器叠 `font-style: italic`？→ ❌
- [ ] 新颜色走了主题变量？硬编码 `#xxx` → ❌
- [ ] 新圆角/过渡用了 token？特例 hardcode 是否真必要？
- [ ] 弱化文本用 `opacity`？新调低饱和度灰 → ❌
- [ ] dark/light 双主题都测过对比度？未测 → ❌
- [ ] 新元素出现/消失时布局有跳变？→ 改行内叠加或固定位置
- [ ] 键位提示走 `kbd.js::renderKey/renderCombo`？自己拼字符串 → ❌
- [ ] UI 占位走 Lucide sprite？塞 emoji → ❌
- [ ] 工作台里写了 `title`，或给已有悬停预览的列表又叠了名称提示？→ 改 `setLabel` / 去掉 ❌（§4.3）
- [ ] 异步回流校验了版本/id？裸 `innerHTML` → ❌
- [ ] 追加占位/中间态前检查同 seq 真结果是否已到达？假设 invoke 先于事件 → ❌（§5.1）
- [ ] 跨窗口异步任务持有自有数据快照与 epoch？窗口隐藏后还读 DOM Canvas → ❌
- [ ] Canvas 合成前校验资源 ready 且宽高 > 0？空 Canvas 直接 `drawImage` → ❌
- [ ] 悬浮层关闭留了 hover 缓冲期？裸即时隐藏 → ❌
- [ ] 程序化整串写入输入框后显式滚到末尾？假设浏览器跟随光标 → ❌（§5.8）
- [ ] 跨屏浮层明确区分物理像素与 CSS 像素，并从实际 Canvas/DOM 尺寸求 `renderScale`？直接套 `devicePixelRatio` → ❌
- [ ] 浮动 UI 的定位/钳制使用缩放后的视觉尺寸？内容可越界时仍保留可见控制面和拖拽入口？（§5.6）
- [ ] 新窗口 `background_color` 设了不透明色？透明背景 + 分数 DPI 缩放 → tile seam 斜线（磨砂窗口按 §3.4 例外处理）
- [ ] 显隐用 `opacity:0 + transform` 创建合成层？→ 改 `visibility:hidden` 或 `.hidden` class（§3.4）
- [ ] 屏蔽了不该出现的原生浏览器右键菜单？需要自定义右键时用 CSS 弹层 + `preventDefault`，不裸留原生菜单
- [ ] 内容右键的行取自目录（`content-menu.js`）？前端手写内容动作或硬编码菜单文案 → ❌（§5.11）
- [ ] 从浮层上发起的动作，让位 / 收尾判定有没有把“点击后必然关闭的浮层”算进去？为菜单加的锁有没有释放路径？→ ❌（§5.11）
- [ ] 持久化内容失焦/隐藏/关闭前 flush 了？退出与用户关窗口用 `IS_APP_EXITING` 区分了？（§5.4）
- [ ] 新窗口启动恢复逻辑异步化、不抢主窗口焦点？单条失败不阻断？（§5.4）
