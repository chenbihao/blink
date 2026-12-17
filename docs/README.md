# Blink 文档 

> Blink 所有设计决策与架构留档。**改核心前先读本文件，再按需深入。**
>
> 📖 **入口**：[product.md](./product.md)（产品是什么、为什么）→ [specs/](./specs/)（怎么做）→ [phases/](./phases/)（各版做了什么）。

---

## 一、三层文档，各司其职

| 层 | 文件 | 回答 | 性质 |
|---|---|---|---|
| **产品决策** | [`product.md`](./product.md) | **为什么**这么设计（定位/交互/扩展/感知/原则） | 决策争议回溯处 |
| **使用指南** | [`guide.md`](./guide.md)（英文版 [`guide.en.md`](./guide.en.md)，允许滞后） | **怎么用得顺**（常用操作、入口、快捷键、隐藏技巧；应用内同名 tab 内嵌同一真源） | 简洁的用户操作真源；收录与更新标准见 [AGENTS.md §6](../AGENTS.md#6-文档变更回写约定) |
| **横切规范** | [`specs/`](./specs/) | **怎么做**（HOW 的硬约束 / 铁则，跨版本通用） | 改代码前必读 |
| **版本档案** | [`phases/`](./phases/) | **这版做了什么**（架构设计 + 实现总结 + 已知问题） | 改核心前读对应版 |

**正交关系**：product 讲信念层"为什么"，specs 讲落地"怎么做的铁则"，phases 讲"某版实际做了什么"。同一主题在这三层各有侧重，不重复堆砌——通用铁则在 specs，单版细节在 phases。

---

## 二、横切规范（specs/）

| Spec | 管 | 何时读 |
|---|---|---|
| [spec-architecture.md](./specs/spec-architecture.md) | 分层 / 四域 / Capability 唯一原子执行 / Interaction·ResultAction 边界 / 内容动作目录 / 协议 / 信任边界 / AI 接入 / 护城河 | 改架构、做重构、定位代码归属 |
| [spec-frontend.md](./specs/spec-frontend.md) | CSS 七层 / token / 主题 / 图标 / 视觉铁则 / 交互铁则 / 工程债 | 写或改前端 |
| [spec-backend.md](./specs/spec-backend.md) | 编码约定 / 测试 / 日志 / 错误处理 / 事件名 / invoke / 存储 / 审计日志 | 写或改后端 |
| [spec-phase.md](./specs/spec-phase.md) | Phase 文档的结构模板 / 子版本切分 / 进度状态机 / 完成后精简规则 | 新建或维护 phase |

> specs 写作约定见 [§5.2 spec 写作约定](#52-新增产品决策时)。

---

## 三、版本档案（phases/）

| 阶段 | 文档 | 核心内容 | 状态 |
|---|---|---|---|
| **0.1** | [0.1-base.md](./phases/0.1-base.md) | P0 基础交互 + 热键/窗口/焦点/IME + 搜索 + 配置 | ✅ |
| **0.2** | [0.2-core-plugin-design.md](./phases/0.2-core-plugin-design.md) | Service 骨架 + SearchEngine trait + 双 lane 搜索 + 图标懒加载 | ✅ |
| **0.3** | [0.3-plugin-skeleton.md](./phases/0.3-plugin-skeleton.md) | 插件系统骨架(独立进程+stdio JSON)+ 热键物理态重构 | ✅ |
| **0.4** | [0.4-intent-router.md](./phases/0.4-intent-router.md) | 意图引擎 RuleRouter + Context 层 | ✅ |
| **0.5** | [0.5-config-search-extension.md](./phases/0.5-config-search-extension.md) | 配置架构统一 KV + Everything 文件搜索 + 右键菜单 + 主题 | ✅ |
| **0.6** | [0.6-plugin-packaging-scripting.md](./phases/0.6-plugin-packaging-scripting.md) | 插件打包 + Python/Node.js 脚本 + 统一错误处理 | ✅ |
| **0.7** | [0.7-plugin-ecosystem-local-search.md](./phases/0.7-plugin-ecosystem-local-search.md) | 插件生态(翻译/剪贴板历史)+ 本地搜索 Fallback | ✅ |
| **0.8** | [0.8-context-interaction.md](./phases/0.8-context-interaction.md) | UIA 划词 + 内置动作抽象 + Autosuggestion + 四域架构 + Chord + Alt+A 截图 | ✅ |
| **0.9** | [0.9-ai-layer.md](./phases/0.9-ai-layer.md) | Agent 地基(rig-core + 统一 tool + Provider + 文本闭环 + Capability 协议层) | ✅ |
| **0.10** | [0.10-voice-agent.md](./phases/0.10-voice-agent.md) | 语音输入(STT + 语音打字 + 伪流式 VAD + FunASR 本地化) | ✅ |
| **0.11** | [0.11-plugin-ai-toolchain.md](./phases/0.11-plugin-ai-toolchain.md) | 插件通信契约重设计 + AI toolchain + 截图标注 + OCR word 级 + 图上翻译 | ✅ |
| **0.12** | [0.12-ai-ecosystem.md](./phases/0.12-ai-ecosystem.md) | AI 能力架构(对话窗口 + Alt+Q + DB 四层 + Provider 统一 + 多对话 + 分组) | ✅ |
| **0.13** | [0.13-ai-capability-expansion.md](./phases/0.13-ai-capability-expansion.md) | 能力扩展(MCP 双向 + CLI + token 压缩 + 记忆 FTS5 + Skill) | ✅ |
| **0.14** | [0.14-capability-protocol-refactor.md](./phases/0.14-capability-protocol-refactor.md) | 能力协议与架构收敛（删除 ActionTool + Cap 协议/投影 + 分层清理；当时保留的本地 Action 双轨由 0.21 承接） | ✅ |
| **0.15** | [0.15-screenshot-redesign.md](./phases/0.15-screenshot-redesign.md) | 截图体验重做（标注工具 + 长截图闭环采集 + 窗口吸附与像素检查） | ✅ |
| **0.16** | [0.16-clipboard-polish.md](./phases/0.16-clipboard-polish.md) | 感知交互清爽化 + chord requires_input 架构 + 剪贴板增强 + actions 数组 + 共享 Markdown + 通用编辑器基础 + 图片/pin + 杂项打磨 + 内容流转 + chord-E/chord-S + 持久化桌面便签 + 管理与恢复 | ✅ |
| **0.17** | [0.17-enhancement-polish.md](./phases/0.17-enhancement-polish.md) | 增强与打磨（存量修复 / 窗口预热 / 托盘增强 / 搜索增强 / OCR 优化 / Cherry Markdown / 主窗口 AI 统一 / 便签深化 / Live Preview / AI 权限记忆 / 剪贴板来源增强 / Capability 投影层收敛重构（projection 移出 invoke 回归展示出口 / ip + weather 插件对齐 / weather 多天预报） | ✅ |
| **0.18** | [0.18-enhancement-chord.md](./phases/0.18-enhancement-chord.md) | 增强与 Chord 体验（存量修复 / 截图 / 便签 IR / 托盘 / 命令执行 / 输入状态流转重构 / 截图多屏 DPI 收敛） | ✅ |
| **0.19** | [0.19-capability-closure.md](./phases/0.19-capability-closure.md) | 能力闭环（便签/文本真实闭环 / 行为一致性 / 图片编辑解耦 / 自然语言设置 / AI 设置与纯对话 / MCP 生命周期） | ✅ |
| **0.20** | [0.20-content-visual-workflow.md](./phases/0.20-content-visual-workflow.md) | 高频内容与视觉工作流（便签可靠性 / 剪贴板多选 / 颜色 / 图片编辑 / 截图性能与精调） | ✅ |
| **0.21** | [0.21-capability-unification-feature-catalog.md](./phases/0.21-capability-unification-feature-catalog.md) | Capability 唯一执行入口、Action 全量分流、功能目录及 AI/MCP 出口策略 | ✅ |
| **0.22** | [0.22-local-model-runtime-ppocrv6.md](./phases/0.22-local-model-runtime-ppocrv6.md) | 本地模型运行时、PP-OCRv6、OCR ONNX、Nano GGUF、implementation 拓扑与 ASR ONNX 退役；0.22.11~0.22.13 交互收尾（设置页关闭/编辑器三态确认、chord 全局快捷键、首启向导分步化） | ✅ |
| **0.23** | [0.23-editor-voice-ai-workflow.md](./phases/0.23-editor-voice-ai-workflow.md) | 单会话文本工作台、Preview/Draft 双层识别、AI 确认与主链路稳定性收口；0.23.12 统一资源 ref 层、0.23.14 VAD/Preview-Draft 收尾、0.23.15 截图实线选区拖动流畅度、0.23.16 双层识别体验收口（组合预览反回退、Draft 在途不停摆、目标窗口默认开启、渐进上屏保留窗口配置化、设置页体验收口）；0.23.17~0.23.19 实机反馈打磨（AI 整理替换语义、截图/pin 视觉与交互收口、下载源降级 + 自定义 tooltip + 编辑器一次 ESC 退出等修复合集）均已完成 | ✅ |
| **0.24** | [0.24-smart-tab-suggestion-system.md](./phases/0.24-smart-tab-suggestion-system.md) | Smart Tab 与统一建议系统（双槽位仲裁、Query/Awareness 评分、主窗口提示 UI 收敛、Needle 路由 Spike、0.24.10 长截图拼接算法加固与体验打磨） | ✅ |
| **0.25** | [0.25-domain-crate-split.md](./phases/0.25-domain-crate-split.md) | domain 拆 crate、快捷键设置、跨窗口配置同步、应用内一键更新、密钥命名重构与插件密钥接入、AI 代码块适配、编辑器 MD 根治、版本更新提示优化、脚本解释器托管分发；0.25.21–0.25.25 剪贴板管理器治理（上屏注入策略/类型筛选/批量上屏/唤起定位）；0.25.26 长图 pin 双击消失与拖动 DPI 修复；实机验收待验项见 phase 文档 §6.3 | 🚧 0.25.1–0.25.26 已实现 · 实机待验 |
| **0.26** | [0.26-plugin-system-upgrade.md](./phases/0.26-plugin-system-upgrade.md) | 插件系统升级：天气/IP 与公共交互、剪贴板文件与预览、超链/书签与浏览器导入、托管 Everything、更新提醒；0.26.22 长截图连续采集重构与技术债清理 | ✅ 0.26.0–0.26.23 本版范围收尾；长截图用户实测流畅，未覆盖的实机验证边界见 phase §六 |
| **0.27** | [0.27-ai-interaction-enhancement.md](./phases/0.27-ai-interaction-enhancement.md) | AI 交互增强（提示词库、编辑器预设、斜杠命令、附件/Vision、文件感知、代理与路由、IME 隔离）；补充 rig 0.45 升级、方言适配与跨 Provider 思考语义 | 🚧 0.27.1–0.27.15 实现完成（13/14/15 自动化回归通过，真实厂商实发/GUI 待手动）；收尾清单见 phase §六 |
| **0.28** | [0.28-plugin-platform-and-tools.md](./phases/0.28-plugin-platform-and-tools.md) | 官方插件/语言工具与同步、GIF/MP4；截图/录制增强；下载治理、主窗口 AI 交互与供应商同步修复；0.28.29 Alt+Space 菜单误触发治理 | ✅ 0.28.1–0.28.29 全部收口 |
| **0.29** | [0.29-cloud-stt-and-detail-polish.md](./phases/0.29-cloud-stt-and-detail-polish.md) | 云端 STT 流式识别与回退、截图翻译与 OCR、系统入口排序、混合 DPI、贴图、录制光标、AI 设置与主窗口、右键菜单磨砂、应用搜索纳入桌面快捷方式 | ✅ 0.29.1–0.29.10 完成 |
| **0.30** | [0.30-quick-panel.md](./phases/0.30-quick-panel.md) | 快捷面板（0.31.10 起对用户称「工作台」）、网格分组与 Dock、本机绑定、搜索、暂存、可选同步、预热与磨砂；0.30.5 多屏混合 DPI 首次截图缩放错位修复；0.30.6 多屏 DPI 与焦点唤起定位共性抽离；0.30.7 交互减负、三类浮层定位与通用撤销底座；0.30.8 文件夹组重构、本机频次排序与同步 v2 兼容底座；0.30.9 多工作区与 Tab 快速切换；0.30.10 图标与网格大中小密度档位；0.30.11 跨机同步智能匹配与 WebDAV 同步设置页重构；0.30.12 审查修复 | 🚧 0.30.0–0.30.12 完成（0.30.6–0.30.12 待实机复验） |
| **0.31** | [0.31-content-actions.md](./phases/0.31-content-actions.md) | 图片、文本、文件与音频的统一内容动作，覆盖剪贴板、工作台（原快捷面板）、贴图与插件。补充工作台交互、设置默认值与首启 PP-OCR 下载；工作台命名与托盘单入口、右栏快捷键与预览；桌面便签收起与移除；关于页预发布版更新检查；工作台样式与交互优化；工作台快捷方式目标核对与目标级菜单；便签在混合 DPI 多屏上的恢复定位、移除确认危险色与手动升级时保留桌面快捷方式（0.31.15） | 🚧 0.31.0–0.31.14 已交付，0.31.15 已实现、待实机复验（0.31.8–0.31.14 待实机复验） |

> **非版本档案**：[roadmap.md](./roadmap.md)（近期优先、条件候选与远期观察；不预占版本号）；ADR-001（Agent 后端策略）已并入 [spec-architecture §A10](./specs/spec-architecture.md)。

> 新建 phase 的结构模板与生命周期规则见 [specs/spec-phase.md](./specs/spec-phase.md)。

---

## 四、版本里程碑速览

| 版本 | 核心特性 | 状态 |
|---|---|---|
| 0.1 ~ 0.7 | 基础交互 → 插件生态 → 剪贴板历史 → 性能统计 | ✅ 全部完成 |
| 0.8.x | UIA 划词 + Context 路由 + Autosuggestion + 四域架构 + Chord + 截图 | ✅ |
| 0.9.x | Agent 地基(rig + Provider + 文本闭环 + Capability 协议层) | ✅ |
| 0.10.x | 语音输入(STT + 语音打字 + FunASR + 伪流式) | ✅ |
| 0.11.x | 插件 AI toolchain + 截图标注 + OCR + 图上翻译 | ✅ |
| 0.12.x | AI 能力架构(对话窗口 + DB 四层 + 多对话 + 分组) | ✅ |
| 0.13.x | 能力扩展(MCP 双向 + CLI + 记忆召回 + Skill) | ✅ |
| 0.14.x | 能力协议重构（删除 ActionTool + Cap 协议分层 + 投影收敛）+ 架构清理；本地 Action 双轨为历史阶段 | 🚧 0.14.7 |
| 0.15.x | 截图体验重做（标注工具 + 长截图闭环采集 + 窗口吸附与像素检查） | ✅ |
| 0.16.x | 感知交互清爽化 + chord requires_input 架构 + 剪贴板增强 + actions 数组 + 共享 Markdown + 通用编辑器基础 + 图片/pin + 杂项打磨 + 内容流转 + chord-E/chord-S + 持久化桌面便签 + 管理与恢复 | ✅ |
| 0.17.x | 增强与打磨（存量修复 + 窗口预热 + 托盘 + 搜索增强 + OCR + Cherry Markdown + 主窗口AI统一 + 便签深化 + Live Preview + 权限记忆 + 剪贴板来源增强） | ✅ |
| 0.18.x | 增强与 Chord 体验（0.18.0～0.18.6 已完成；0.18.7 收敛 Alt/Chord 输入状态流转；0.18.8 截图多屏混合 DPI 坐标收敛） | 🚧 0.18.0~0.18.8 完成 |
| 0.19.x | 能力闭环（基础感知执行 + 便签/文本闭环 + 行为收敛 + 图片编辑解耦 + 自然语言设置 + AI 设置与纯对话 + MCP 生命周期） | 🚧 0.19.1~0.19.4 完成；0.19.5~0.19.11 已规划 |
| 0.20.x | 高频内容与视觉工作流（便签 / 剪贴板 / 颜色 / 图片编辑 / 截图性能与精调） | 📋 规划中 |
| 0.21.x | Capability 唯一原子执行入口、Action 全量分流删除、功能目录与 AI/MCP 授权、AI 对话预算、摘要与记忆链路 | ✅ 0.21.0~0.21.23 完成 |
| 0.22.x | 本地模型运行时、FunASR 生命周期与模型资产迁移、PP-OCRv6/WinRT、OCR ONNX、Nano GGUF 与 ASR ONNX 退役 | ✅ 0.22.0~0.22.10 完成 |
| 0.22.11 ~ 0.22.13 | 交互修复（设置页关闭按钮 / 编辑器三态确认）、chord 全局快捷键（RegisterHotKey + 双层冲突探测）、首次引导向导（开关配置 + 引擎下载引导） | ✅ 完成（档案已并入 0.22） |
| 0.23.x | 单会话编辑底座、连续听写、Preview/Draft 双层识别、显式 AI 整理与主链路稳定性收口；0.23.15 截图实线选区拖动流畅度专项；0.23.16 VAD 双层识别体验收口；0.23.17~0.23.19 实机反馈打磨（AI 整理替换语义 / 截图与 pin 视觉交互收口 / 下载源降级与截图修复合集） | ✅ 0.23.0~0.23.19 完成 |
| 0.24.x | Smart Tab、SuggestionSet/Coordinator、Query/Awareness 简单评分、主窗口提示 UI 收敛、Needle Spike、长截图拼接算法加固与体验打磨（0.24.10） | ✅ 0.24.0~0.24.10 完成 |
| 0.25.x | domain 拆 crate、快捷键设置与欢迎页优化、跨窗口配置同步、应用内一键更新、密钥命名重构与插件密钥接入、AI 代码块适配、编辑器 MD 根治、版本更新提示优化、脚本解释器托管分发；0.25.21 起剪贴板管理器治理（门控常量修复/一律 Ctrl+V 上屏/Tab 类型筛选/批量上屏/定位钳制） | 🚧 0.25.1–0.25.26 已实现（真实粘贴/类型筛选/批量上屏/鼠标兜底定位/全量验证优化/长图 pin 修复）（决策见 [phase 文档 §3.13](phases/0.25-domain-crate-split.md)），实机验收待验项见 [phase 文档 §6.3](phases/0.25-domain-crate-split.md) |
| 0.26.x | 插件系统与公共交互升级；0.26.22 长截图连续采集重构与技术债清理 | ✅ 0.26.0–0.26.23 本版范围收尾；长截图用户实测流畅，未覆盖的实机验证边界见 phase §六（见 [phase 文档](phases/0.26-plugin-system-upgrade.md)） |
| 0.27.x | AI 交互增强；0.27.13 rig 0.45 升级、0.27.14 方言接线、0.27.15 跨 Provider 思考语义 | 🚧 0.27.1–0.27.15 已实现并过自动化回归；真实厂商实发、GUI 复验、完整 IME/资源矩阵与文档收尾待做（见 [phase 文档 §六](phases/0.27-ai-interaction-enhancement.md)） |
| 0.28 | 插件/语言工具、同步与 GIF/MP4；截图/录制增强；下载治理、主窗口 AI 交互与供应商同步修复 | ✅ 0.28.1–0.28.29 完成 |
| 0.29.x | 云端 STT Realtime WS 与 sensevoice-server 调优，截图和数位笔交互，译文配色与 OCR 过滤，系统入口排序，多屏 DPI、贴图与录制鼠标，AI 供应商与模型编辑，主窗口与右键菜单磨砂，应用搜索纳入桌面快捷方式 | ✅ 0.29.1–0.29.10 完成（[验收结论与边界](phases/0.29-cloud-stt-and-detail-polish.md#六验收结论与边界)） |
| 0.30.x | 工作台（原「快捷面板」）Chord、独立窗口、系统选择器、分组与 Dock、本机布局、搜索添加与重绑、主窗固定、外部拖入、钉图暂存与便签、WebDAV 布局同步、预热与磨砂；0.30.5 多屏异 DPI 首次截图缩放错位修复；0.30.6 多屏选屏/DPI 与跨屏两步定位共性抽离；0.30.7 交互减负、三类浮层定位与通用撤销底座；0.30.8 文件夹组重构、本机频次排序与同步 v2 兼容底座；0.30.9 多工作区与 Tab 快速切换；0.30.10 图标与网格大中小密度档位；0.30.11 跨机同步智能匹配与 WebDAV 同步设置页重构；0.30.12 审查修复 | 🚧 0.30.0–0.30.12 完成（0.30.6–0.30.12 待实机复验；[验收结论与边界](phases/0.30-quick-panel.md#六验收结论与边界)） |
| 0.31.x | 统一内容目录、可用性与结果承接，支持图片、文本、文件、WAV 和插件文本动作。工作台共享图片查看器并收口暂存与焦点，调整通用与截图默认值，修复首启 PP-OCR 下载；便签统一管理并入工作台便签栏，收起与放出，退役回收站；快捷面板对用户改称「工作台」，托盘单入口，右栏 `Alt+1` / `Alt+2` 与图片、便签预览；桌面便签支持保存收起与永久移除；关于页可检查并安装预发布版，更新日志列出预发布；工作台唤起位置略低于正中、卡片名称不再随档位放大、统一的名称提示与右栏深色配色，移除工具栏「添加」；工作台 `.lnk` 卡片打开前核对目标并增加目标级菜单；修正便签在混合 DPI 多屏上的恢复定位与移除确认的危险色，手动运行安装包升级时桌面快捷方式留在原地（0.31.15） | 🚧 0.31.0–0.31.14 已交付，0.31.15 已实现、待实机复验（图片编辑写回、便签管理、工作台右栏、便签移除、预发布更新检查、工作台样式优化、快捷方式目标核对、便签多屏定位、危险色与升级默认项待 Windows 实机复验；[验收项与边界](phases/0.31-content-actions.md)） |
| 未立项 | 见 roadmap：subagent / proactivity / 词汇学习（记忆曲线与四六级等词包）/ 多类型 API（生图/TTS）/ 远期向量与 RAG 观察 | 🔮 候选池 |

---

## 五、运作规则

### 5.1 改核心前读什么

1. 本 README（知道有什么、在哪）
2. [product.md](./product.md)（产品决策与信念层）
3. 对应 [specs/](./specs/)（落地铁则：改前端读 spec-frontend、改后端读 spec-backend、改架构读 spec-architecture）
4. 相关 [phases/](./phases/)（实现细节与已知问题）

### 5.2 新增产品决策时

判断属于哪层：
- **跨版本铁则**（怎么做）→ 对应 spec（`specs/spec-*.md`）
- **产品决策**（为什么）→ `product.md`
- **单版实现**（做了什么）→ `phases/{version}-*.md`

**spec 写作约定**（spec ≠ 教程）：

| 写什么 | 例子 |
|---|---|
| **铁则** | "必须 / 禁止"的可执行规则，配反面案例。如"中文 UI 禁用 `font-style: italic`" / "domain 不 `use tauri::`" |
| **唯一真源** | 标明某约定只在此处定义，别处只指针不复制。如"事件名常量唯一真源 = `event_names.rs`" |
| **为什么（最小）** | 铁则附 1-2 句理由即可，深度论证在 `product.md` |
| **落地指针** | 具体实现细节指向 phases 或代码路径 |

**禁止**：把"为什么"写成产品哲学长文（那是 product.md 的事）；把单版实现细节写进 spec（那是 phases 的事）；同一铁则在多处各写一份（违反单一真源）。

**留档原则**：
- 只保留**最新最终决策**，不保留版本演进注脚（"0.3 时"、"0.4 起"）
- 反面案例、踩坑记录沉淀到 `phases/`，specs/product 只留铁则/决策
- 交叉引用可以短（`见 spec-architecture §A4`），不需要重复内容

### 5.3 phase 生命周期

见 [specs/spec-phase.md](./specs/spec-phase.md)。要点：
- 新建 phase 用模板（8 个结构块），复制骨架；里程碑总览紧随开头引用块，先展示子版本状态、内容与依赖
- 完成后精简：跨版本铁则**迁出**到 specs，phase 只留单版实现细节 + 教训 + 已知问题
- 通用约定不重复写进每个 phase——那是 specs 的事

### 5.4 文档间引用

- **纯文件名 + §号**（如 `spec-architecture.md §A2`、`0.2-core-plugin-design.md §3`）
- **改文件名/移动时**，全局搜旧引用并同步更新（AGENTS.md、src 代码注释、文档间都会引用）

### 5.5 与代码的关系

- `AGENTS.md` = **给智能体的工作流路由**（改什么先看什么）
- 本目录 = **设计留档**（为什么这么设计、怎么做、做了什么）
- 代码注释里"见 spec-architecture.md §A2 / phases/0.8 §五"即指回此目录

### 5.6 变更回写约定

**任何文档变更回写需用户确认（除了单纯的状态更新）。** 文档是决策的 single source of truth，改动影响后续所有人，不能静默修改。

---

## 六、演进约定

每个大版本完成后：

1. 在 `phases/` 新增/更新 `{version}-{topic}.md` 做实现总结（按 spec-phase 模板）
2. 跨版本通用的铁则**迁出**到对应 spec，phase 改指针（避免铁则在 N 个 phase 各写一遍）
3. 产品决策沉淀进 `product.md`（只留最终决策，不留演进注脚）
4. 里程碑级变化更新本 README §四 里程碑速览
