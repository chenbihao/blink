//! 事件名常量清单（0.21.14 从 domain 下沉到 infra）。
//!
//! 所有 `blink://*` 事件名的 single source of truth。
//! 后端 emit / 前端 listen 都从此处取常量，消除字面量散落、拼错无编译期保护的问题。
//!
//! 放在 infra 层（0.21.14 下沉）：infra 层的窗口 primitive 需要 emit `SHOWN`/`HIDDEN`
//! 等事件，而 `infra 不 use domain`（spec-architecture §A1）。domain 层通过向下依赖
//! 引用 `infra::event_names::EventNames`（`domain/event_names.rs` 已改为重导出）。
//!
//! 前端对应文件：`frontend/js/shared/event-names.js`（手动同步，后续可考虑 codegen）。

/// 所有 `blink://*` 事件名常量。
///
/// 使用方式：`app.emit(EventNames::RESULTS, payload)` 替代 `app.emit("blink://results", payload)`。
pub struct EventNames;

impl EventNames {
    // ── 窗口生命周期 ──
    pub const SHOWN: &str = "blink://shown";
    pub const QUICK_PANEL_OPEN_FAILED: &str = "blink://quick-panel-open-failed";
    pub const QUICK_PANEL_DROP: &str = "blink://quick-panel-drop";
    pub const QUICK_PANEL_SIDEBAR_CHANGED: &str = "blink://quick-panel-sidebar-changed";
    pub const QUICK_PANEL_LAYOUT_CHANGED: &str = "blink://quick-panel-layout-changed";
    pub const QUICK_PANEL_NOTE_HIDE: &str = "blink://quick-panel-note-hide";
    pub const PIN_WINDOW_CLOSED: &str = "blink://pin-window-closed";
    pub const HIDDEN: &str = "blink://hidden";

    // ── 输入状态 ──
    /// 后端输入 UI 状态变化。payload: `InputUiState { revision, altDown, windowVisible, exclusiveChordActive }`。
    /// 前端以 `revision` 去重/拒绝旧状态，投影 `alt-active` / `chord-visible`。
    pub const INPUT_STATE_CHANGED: &str = "blink://input-state-changed";
    /// 快捷键 recorder 已完成后端 armed。payload: `{ requestId }`。
    pub const HOTKEY_RECORDING_READY: &str = "blink://hotkey-recording-ready";

    // ── 搜索 ──
    pub const RESULTS: &str = "blink://results";

    // ── Chord ──
    /// Chord 触发后要求前端进入独占模式。
    /// payload: `{ mode: "clipboard", preserveQuery?: boolean }`。
    /// 前端据此切换模式状态机，不走 search pipeline。
    pub const CHORD_ENTER_MODE: &str = "blink://chord-enter-mode";
    /// 跟随 Chord 的 RegisterHotKey 在主窗可见时命中。payload:
    /// `{ actionId, key }`。主窗据此复用前端 Chord 上下文解析，避免丢失 query/item。
    pub const CHORD_FOLLOW_TRIGGERED: &str = "blink://chord-follow-triggered";
    /// 0.22.12：chord 全局快捷键注册状态（重注册完成后去重广播）。
    /// payload: `[{ actionId, followChord, modifiers, key, registered, reason? }]`。
    /// `reason`: `occupied`（被其他程序占用）/ `invalid`（组合键不受支持）/ `error`。
    pub const GLOBAL_HOTKEY_STATUS: &str = "blink://global-hotkey-status";

    // ── Chat ──
    pub const CHAT_STREAM: &str = "blink://chat-stream";
    pub const CHAT_CONFIRM_ACTION: &str = "blink://chat-confirm-action";
    pub const CHAT_SKILL_ACTIVATED: &str = "blink://chat-skill-activated";
    pub const CHAT_CONTEXT_STATUS: &str = "blink://chat-context-status";
    pub const CHAT_TITLE_UPDATED: &str = "blink://chat-title-updated";
    /// 0.16.2：chord Alt+Q 带文本触发时，把初始文本推给 chat 窗口前端填充输入框。
    pub const CHAT_PREFILL: &str = "blink://chat-prefill";
    /// 0.17.6a: promote 临时对话后，通知 chat 窗口切换到该 conversation。payload: conversation_id
    pub const CHAT_LOAD_CONVERSATION: &str = "blink://chat-load-conversation";
    /// 0.27.8: 手动压缩（/compact 与 80% 告警按钮）任务状态。payload:
    /// `{ job_id, conversation_id, status: "running"|"succeeded"|"no_op"|"failed"
    ///    |"cancelled", error?, covered_count?, kept_turns? }`。前端按
    /// job_id/conversation_id 消费，不用超时猜成功（phase §3.8/§5.8.3）。
    pub const CHAT_COMPACT_JOB: &str = "blink://chat-compact-job";

    // ── 语音 ──
    pub const VOICE_RECORDING_START: &str = "blink://voice-recording-start";
    pub const VOICE_RECORDING_END: &str = "blink://voice-recording-end";
    pub const VOICE_LEVEL: &str = "blink://voice-level";
    pub const VOICE_PARTIAL: &str = "blink://voice-partial";
    /// 语音识别终稿统一交付通道（0.25.13 起，接替原 G1 专用 chord-fill-query）。
    /// payload: `{ text, target }`——是否触发后续动作（搜索/发送）由前端
    /// 对应输入面的听写 sink 自决，后端只负责投递。
    pub const VOICE_FINAL: &str = "blink://voice-final";
    pub const VOICE_ERROR: &str = "blink://voice-error";
    /// 0.23.14 G2 注入交付确认。payload: `{ target: "g2", epoch, confirmed }`。
    /// 注入 worker 成功 ack 后下发；`confirmed` 为 ack 后剩余的待交付文本
    /// （浮窗据此清退已上屏段；deferred/失败不发本事件，段保持可见）。
    pub const VOICE_G2_DELIVERY: &str = "blink://voice-g2-delivery";

    /// 编辑器连续听写 confirmed 段（0.23.3 §3.6）。payload:
    /// `{ sessionRef, generation, epoch, seq, text }`。
    /// 前端按 sessionRef + generation + epoch 过滤、seq 去重，缺号拉快照补齐。
    pub const EDITOR_VOICE_SEGMENT: &str = "blink://editor-voice-segment";
    /// 编辑器连续听写状态（0.23.3 §3.6）。payload:
    /// `{ sessionRef, generation, epoch, phase: "recording"|"paused"|"finalizing"|"ended"|"error",
    ///    seq, preview?, message? }`。preview 只进装饰层，不进正文。
    pub const EDITOR_VOICE_STATUS: &str = "blink://editor-voice-status";
    /// 编辑器 AI 整理完成（0.23.4 §3.7，只产候选不改正文）。payload:
    /// `{ sessionRef, generation, requestId, scope, revisedText, revision, rangeHandle }`。
    /// `revision/rangeHandle` 为请求冻结值回显；前端按身份 + requestId 过滤，
    /// 并对 `revision` 与当前 content_revision 比对判 stale。
    pub const EDITOR_TRANSFORM_COMPLETED: &str = "blink://editor-transform-completed";
    /// 编辑器 AI 整理失败/取消（0.23.4 §3.9）。payload:
    /// `{ sessionRef, generation, requestId, code }`；
    /// `code`: `cancelled` / `length` / `content_filter` / `empty` / `timeout` /
    /// `provider` / `network` / `not_configured`。不含正文与 AI 输出。
    pub const EDITOR_TRANSFORM_FAILED: &str = "blink://editor-transform-failed";

    // ── 配置 ──
    pub const CONFIG_CHANGED: &str = "blink://config-changed";
    /// 主窗口启动磨砂已提交，payload 为可直接绘制的底色不透明度。
    pub const MAIN_WINDOW_GLASS_READY: &str = "blink://main-window-glass-ready";

    // ── 提示词库（0.27.5）──
    /// payload 含 scope，设置页/Chat/Editor 按需刷新缓存。
    pub const PROMPT_LIBRARY_CHANGED: &str = "blink://prompt-library-changed";
    /// 0.28.6：手动配置同步完成（载荷仅 revision/changed，无敏感内容）。
    pub const CONFIG_SYNC_DONE: &str = "blink://config-sync-done";

    // ── 上下文感知 ──
    pub const AWARENESS_UPDATED: &str = "blink://awareness-updated";
    pub const CONTEXT_MENU_ACTION: &str = "blink://context-menu-action";
    pub const CONTEXT_MENU_CLOSED: &str = "blink://context-menu-closed";

    // ── 音频测试 ──
    pub const AUDIO_TEST_LEVEL: &str = "blink://audio-test-level";

    // ── 本地引擎（0.22.3）──
    /// 通用引擎状态快照。payload: `EngineStatusDto`。
    ///
    /// ```json
    /// {
    ///   "engine_id": "funasr",
    ///   "service_epoch": "epoch-0016a3f4...",
    ///   "revision": "3",
    ///   "status": {
    ///     "desired": "running",
    ///     "operation": {
    ///       "kind": "installing",
    ///       "operation_id": "op-abc123",
    ///       "stage": "downloading",
    ///       "cancellable": true
    ///     },
    ///     "environment": "ready",
    ///     "process": { "state": "running", "pid": 1234 },
    ///     "service": "healthy",
    ///     "model": "ready",
    ///     "backend": { ... },
    ///     "last_error": null
    ///   }
    /// }
    /// ```
    ///
    /// 前端去重：`engine_id + service_epoch + revision`。
    /// `operation.kind` wire 值见 `OperationKind`（idle/installing/.../cleaning）。
    /// `operation.stage` wire 值见 `OperationStage`（pending/preparing/.../failed）。
    /// i18n key：`local_engine.operation.{kind}` / `local_engine.operation.stage.{stage}`。
    pub const LOCAL_ENGINE_STATUS: &str = "blink://local-engine-status";

    /// 设置页 WAV 伪流式诊断回放进度。payload: { runId, phase, fedMs, durationMs }。
    pub const STT_VAD_DEBUG_PROGRESS: &str = "blink://stt-vad-debug-progress";

    /// 通用引擎日志条目。payload: `EngineLogDto`。
    ///
    /// **运行时日志**（instance_id 隔离）：
    /// ```json
    /// {
    ///   "engine_id": "funasr",
    ///   "instance_id": "inst-abc123",
    ///   "operation_id": null,
    ///   "seq": "42",
    ///   "timestamp": "2026-01-15T10:30:00+00:00",
    ///   "level": "info",
    ///   "text": "server ready on port 10021"
    /// }
    /// ```
    ///
    /// **安装日志**（operation_id 隔离）：
    /// ```json
    /// {
    ///   "engine_id": "funasr",
    ///   "instance_id": "",
    ///   "operation_id": "op-abc123",
    ///   "seq": "5",
    ///   "timestamp": "2026-01-15T10:31:00+00:00",
    ///   "level": "info",
    ///   "text": "downloading onnxruntime 1.19.2 (sha256 ok)"
    /// }
    /// ```
    ///
    /// 前端去重：`engine_id + (instance_id 或 operation_id) + seq`。
    /// `seq` 为字符串（避免 JS u64 精度丢失）。
    /// 安装日志通过 `operation_id` 过滤；运行时日志通过 `instance_id` 过滤。
    pub const LOCAL_ENGINE_LOG: &str = "blink://local-engine-log";

    /// 安装阶段变更事件（0.22.6 H4）。
    ///
    /// 当 `InstallTransaction` 内部阶段切换时（preparing→downloading→verifying→
    /// promoting→switching→validating→completed），通过此事件实时广播给前端。
    /// 前端可据此显示安装进度条/阶段文本，不等 `LOCAL_ENGINE_STATUS` 的
    /// `revision` 变化。
    ///
    /// payload:
    /// ```json
    /// {
    ///   "engine_id": "funasr",
    ///   "operation_id": "op-abc123",
    ///   "stage": "downloading"
    /// }
    /// ```
    ///
    /// `stage` 值与 `OperationStage` 的 wire 格式一致（snake_case）。
    pub const LOCAL_ENGINE_INSTALL_STAGE: &str = "blink://local-engine-install-stage";

    /// 安装下载字节进度事件（0.22.14）。
    ///
    /// 引擎安装下载期间（stage=downloading）实时广播字节进度，供前端显示
    /// 百分比与剩余时间估计。与 `LOCAL_ENGINE_INSTALL_STAGE` 分开——
    /// 进度高频（后端已节流至 ≥200ms/条），阶段低频，语义不同不混用事件；
    /// 前端用 stage 事件维护阶段文案，用本事件只更新进度数值。
    ///
    /// payload:
    /// ```json
    /// {
    ///   "engine_id": "paddleocr",
    ///   "operation_id": "op-abc123",
    ///   "downloaded": 1048576,
    ///   "total": 1780590
    /// }
    /// ```
    ///
    /// `downloaded`/`total` 均为当前下载文件（单文件）内计数——多文件
    /// 安装（如 PP-OCR 的 ORT zip + 3 个模型）逐文件重置，前端按文件
    /// 显示各自进度。`total` 为 `null` 表示总大小未知（无 Content-Length
    /// 且 asset-lock 未锁大小），前端退化为已下载字节数展示。
    pub const LOCAL_ENGINE_INSTALL_PROGRESS: &str = "blink://local-engine-install-progress";

    // ── 脚本解释器（0.25.20）──
    /// 托管脚本解释器安装进度。payload:
    /// `{ kind: "python"|"node", stage: "downloading"|"extracting"|"verifying"
    ///    |"promoting"|"done"|"failed", downloaded?, total?, message? }`
    ///
    /// `downloaded/total` 仅 `downloading` 阶段携带（单 zip 文件内计数，
    /// 后端按 chunk 节流上报）；`failed` 携带 `message`（错误摘要）。
    pub const SCRIPT_INTERPRETER_INSTALL: &str = "blink://script-interpreter-install";

    /// 托管外部运行时（0.26.14 Everything）安装进度。payload 与脚本解释器
    /// 同构：`{ kind: "everything", stage, downloaded?, total?, message? }`。
    pub const MANAGED_RUNTIME_INSTALL: &str = "blink://managed-runtime-install";

    // ── 便签（0.16.7-0.16.10）──
    /// 便签被创建。payload: `{ stickyId }`
    pub const STICKY_CREATED: &str = "blink://sticky-created";
    /// 便签被删除（0.31.9 起只有空白草稿被丢弃时发出）。payload: `{ stickyId }`
    pub const STICKY_DELETED: &str = "blink://sticky-deleted";
    /// 便签可见性变化：放到桌面或收起。payload: `{ stickyId, visible }`
    pub const STICKY_VISIBILITY_CHANGED: &str = "blink://sticky-visibility-changed";
    /// 便签外观变化（颜色）。payload: `{ stickyId, color }`
    pub const STICKY_APPEARANCE_CHANGED: &str = "blink://sticky-appearance-changed";
    /// 便签内容变化。payload: `{ stickyId, source, updatedAt }`；source 为
    /// `content-editor | sticky | capability`。
    pub const STICKY_CONTENT_CHANGED: &str = "blink://sticky-content-changed";
    // 回收站事件（`sticky-trashed` / `sticky-restored`）已随删除回收功能退役（0.31.9）：
    // 关闭与收纳都只改可见性，走 `STICKY_VISIBILITY_CHANGED`。

    /// P0-2：便签关闭 ack（Alt+F4/系统关闭路径）。
    /// payload: `{ requestId, outcome: "success"|"conflict"|"error", message? }`
    /// 前端 closeSticky() 完成后 invoke 此命令通知后端取消超时降级。
    /// P0-2 修订：实际 ack 信号通过全局 channel 注册表传递（AppHandle 不支持
    /// listen/unlisten），此常量保留作文档和未来事件系统迁移的参考。
    #[allow(dead_code)]
    pub const STICKY_CLOSE_ACK: &str = "blink://sticky-close-ack";

    // ── 内容编辑器会话（0.23.1）──
    /// 编辑器会话变更。payload: `{ kind: "bound"|"ended", sessionRef?, generation?,
    /// stickyId? }`。编辑器窗口在 `bound` 且 sessionRef 变化时 reset 并拉取快照；
    /// 便签窗口按 `stickyId` 进入/退出编辑租约（只读）。
    pub const EDITOR_SESSION_CHANGED: &str = "blink://editor-session-changed";
    /// 编辑器退出确认请求（0.23.2 §3.5：主动退出一次汇总确认，请求-应答协议）。
    pub const EDITOR_EXIT_REQUEST: &str = "blink://editor-exit-request";

    // ── 截图（0.18.x）──
    /// 截图控件吸附 hints 流式推送（0.18.x）。
    /// payload: `ControlHintsEvent { generation, kind: "batch"|"done", depth, hints, ... }`
    pub const SCREENSHOT_CONTROL_HINTS: &str = "blink://screenshot-control-hints";

    // ── 应用更新（0.25.10）──
    /// 应用内一键更新（tauri-plugin-updater）安装进度。payload:
    /// 除 stage、downloaded、total、error 外，带 source（仅主机名）、attempt、
    /// attempts、bytes_per_second 和 manual_url（本仓库版本页）。
    /// - connecting：正尝试连接一个新来源，计数及速度重置。
    /// - verifying：正在校验签名。
    ///
    /// - `stage: "downloading"`：下载中，`downloaded`/`total` 为字节计数
    ///   （`total` 为 null 表示大小未知；进度已节流 ≥200ms/条）。
    /// - `stage: "installing"`：下载完成，安装器已启动，应用即将退出并由
    ///   NSIS 以 passive 模式完成安装后自动重启。
    /// - `stage: "failed"`：检查/下载/验签/启动安装器任一环节失败，
    ///   `error` 为用户可读的原因。
    ///
    /// 发送方是 `install_update` command 的后台任务；应用退出后本事件
    /// 不再产生，前端以「应用自动重启」作为成功终点。
    pub const UPDATE_INSTALL_PROGRESS: &str = "blink://update-install-progress";

    // ── 插件独立窗口（0.28.2）──
    /// 复用插件窗口再次唤起时的新载荷推送（定向 emit 到该窗口）。
    /// 初始 payload 不走事件——由 `plugin_page_ready` 握手返回（ready/pull）。
    pub const PLUGIN_PAGE_PAYLOAD: &str = "blink://plugin-page-payload";

    // ── 官方插件中心（0.28.5）──
    /// 插件/数据包从官方目录下载安装的进度。payload:
    /// `{ kind: "plugin"|"dataset", id, phase: "downloading"|"installing"|"done"|"failed",
    ///    received, total, error? }`。
    ///
    /// - `received/total`：downloading 阶段的字节计数（total 用目录条目声明值
    ///   做分母）；进度节流 ≥512KB/条。
    /// - `phase: "installing"`：下载完成进入本地校验/提交（install.rs 状态机）。
    /// - `phase: "done"`：安装提交完成（前端随后拉取状态刷新列表）；
    ///   `failed` 附用户可读 `error`。
    pub const PLUGIN_CENTER_PROGRESS: &str = "blink://plugin-center-progress";

    // ── 数据集自举（0.28.13）──
    /// 自举操作状态变化：payload 为 OpSnapshot
    /// `{ opId, pluginId, datasetId, phase: {kind, ...}, cancellable, trigger }`。
    /// phase.kind ∈ starting / fetching_resource（真实字节 received/total）/
    /// plugin_stage（building 等）/ mounting / mounted / succeeded / failed /
    /// cancelled——真实阶段，不伪造构建百分比。前端轮询兜底，不依赖事件。
    pub const PLUGIN_BOOTSTRAP_PROGRESS: &str = "blink://plugin-bootstrap-progress";

    // ── GIF 短演示录制（0.28.7）──
    /// 录制状态广播（倒计时/录制中/暂停/停止）：payload
    /// `{ phase: "countdown"|"recording"|"paused"|"stopping"|"idle",
    ///    sessionId?, countdownMs?, elapsedMs?, frames?, paused }`。
    /// 控制条窗口与服务层共用；250ms 节流。
    pub const GIF_RECORDER_STATE: &str = "blink://gif-recorder-state";
    /// GIF 导出进度：payload `{ sessionId, stage: "encoding"|"done"|"failed"|"cancelled",
    ///    framesDone, framesTotal, error?, stats? }`。
    pub const GIF_EXPORT_PROGRESS: &str = "blink://gif-export-progress";
    /// 复用 GIF 编辑器窗口时定向推送要打开的会话。初始会话由页面加载后
    /// `gif_editor_current` 拉取（ready/pull 模式）。
    pub const GIF_EDITOR_SESSION: &str = "blink://gif-editor-session";
    /// 录制区域变化（新录制定位 / 拖动柄移动）：payload
    /// `{ x, y, w, h, vx, vy, vw, vh }`（虚拟屏物理像素，已钳制）。
    /// 拖动柄窗口复用时无 URL 重载——以此事件同步最新区域与边界。
    pub const GIF_REGION_UPDATED: &str = "blink://gif-region-updated";
}
