/**
 * 事件名常量清单。
 *
 * 所有 blink:// 事件名的 single source of truth（前端侧）。
 * 后端对应文件：src/infra/event_names.rs（手动同步，后续可考虑 codegen）。
 *
 * 使用方式：
 *   import { EVENTS } from './event-names.js';
 *   listen(EVENTS.RESULTS, (event) => { ... });
 *   TAU.event.emit(EVENTS.CONFIG_CHANGED, { key: 'app.hotkey' });
 */
export const EVENTS = Object.freeze({
    // ── 窗口生命周期 ──
    SHOWN: 'blink://shown',
    HIDDEN: 'blink://hidden',

    // ── 输入状态 ──
    /** 后端输入 UI 状态变化。payload: { revision, altDown, windowVisible, exclusiveChordActive }。 */
    INPUT_STATE_CHANGED: 'blink://input-state-changed',
    /** 快捷键 recorder 已完成后端 armed。payload: { requestId }。 */
    HOTKEY_RECORDING_READY: 'blink://hotkey-recording-ready',

    // ── 搜索 ──
    RESULTS: 'blink://results',

    // ── Chord ──
    /** Chord 触发后要求前端进入独占模式。payload: { mode: "clipboard", preserveQuery?: boolean }。 */
    CHORD_ENTER_MODE: 'blink://chord-enter-mode',
    /** 跟随 Chord 的全局快捷键在主窗可见时命中。payload: { actionId, key }。 */
    CHORD_FOLLOW_TRIGGERED: 'blink://chord-follow-triggered',
    /** 0.22.12：chord 全局快捷键注册状态。payload: [{ actionId, followChord, modifiers, key, registered, reason? }]。 */
    GLOBAL_HOTKEY_STATUS: 'blink://global-hotkey-status',

    // ── Chat ──
    CHAT_STREAM: 'blink://chat-stream',
    CHAT_CONFIRM_ACTION: 'blink://chat-confirm-action',
    CHAT_SKILL_ACTIVATED: 'blink://chat-skill-activated',
    CHAT_CONTEXT_STATUS: 'blink://chat-context-status',
    CHAT_TITLE_UPDATED: 'blink://chat-title-updated',
    CHAT_PREFILL: 'blink://chat-prefill',
    CHAT_LOAD_CONVERSATION: 'blink://chat-load-conversation',
    /**
     * 0.27.8 手动压缩（/compact 与告警按钮）任务状态：
     * { job_id, conversation_id, status: "running"|"succeeded"|"no_op"|"failed"|"cancelled",
     *   error?, covered_count?, kept_turns? }
     * 前端按 job_id/conversation_id 消费，不用超时猜成功。
     */
    CHAT_COMPACT_JOB: 'blink://chat-compact-job',

    // ── 语音 ──
    VOICE_RECORDING_START: 'blink://voice-recording-start',
    VOICE_RECORDING_END: 'blink://voice-recording-end',
    VOICE_LEVEL: 'blink://voice-level',
    VOICE_PARTIAL: 'blink://voice-partial',
    /** 语音终稿统一交付（0.25.13，接替 chord-fill-query）。payload: { text, target }。 */
    VOICE_FINAL: 'blink://voice-final',
    VOICE_STATUS: 'blink://voice-status',
    VOICE_ERROR: 'blink://voice-error',
    /**
     * 0.23.14 G2 注入交付确认：{ target: "g2", epoch, confirmed }。
     * 注入 worker 成功 ack 后下发；confirmed 为 ack 后剩余的待交付文本。
     * deferred/失败不发本事件（待交付段保持可见）。
     */
    VOICE_G2_DELIVERY: 'blink://voice-g2-delivery',
    /** 设置页 WAV 伪流式诊断进度：{ runId, phase, fedMs, durationMs }。 */
    STT_VAD_DEBUG_PROGRESS: 'blink://stt-vad-debug-progress',

    /**
     * 编辑器连续听写 confirmed 段（0.23.3）。
     * payload: { sessionRef, generation, epoch, seq, text }
     * 前端按 sessionRef + generation + epoch 过滤、seq 去重，缺号拉快照补齐。
     */
    EDITOR_VOICE_SEGMENT: 'blink://editor-voice-segment',
    /**
     * 编辑器连续听写状态（0.23.3）。
     * payload: { sessionRef, generation, epoch, phase, seq, preview?, message? }
     * phase: "recording" | "paused" | "finalizing" | "ended" | "error"
     * preview 只进装饰层，不进正文、dirty、undo、保存或 AI。
     */
    EDITOR_VOICE_STATUS: 'blink://editor-voice-status',
    /**
     * 编辑器 AI 整理完成（0.23.4，只产候选不改正文）。
     * payload: { sessionRef, generation, requestId, scope, revisedText, revision, rangeHandle }
     * revision/rangeHandle 为请求冻结值回显；前端按身份 + requestId 过滤，
     * 并对 revision 与当前 content_revision 比对判 stale。
     */
    EDITOR_TRANSFORM_COMPLETED: 'blink://editor-transform-completed',
    /**
     * 编辑器 AI 整理失败/取消（0.23.4）。
     * payload: { sessionRef, generation, requestId, code }
     * code: cancelled / length / content_filter / empty / timeout / provider /
     * network / not_configured。不含正文与 AI 输出。
     */
    EDITOR_TRANSFORM_FAILED: 'blink://editor-transform-failed',

    // ── 录制（gif-*；窗口 label 与 IPC 历史名保留）──
    /** 录制状态（phase/sessionId/elapsedMs/frames/paused）；payload 见后端 RecorderStatePayload。 */
    GIF_RECORDER_STATE: 'blink://gif-recorder-state',
    /** 导出进度；payload 见 media_service JobSnapshot。 */
    GIF_EXPORT_PROGRESS: 'blink://gif-export-progress',
    /** 编辑器会话切换（sessionId；null = 最近录制首页）。 */
    GIF_EDITOR_SESSION: 'blink://gif-editor-session',
    /** 录制区域变化（x/y/w/h + 虚拟屏边界；物理像素）。 */
    GIF_REGION_UPDATED: 'blink://gif-region-updated',

    // ── 配置 ──
    CONFIG_CHANGED: 'blink://config-changed',
    MAIN_WINDOW_GLASS_READY: 'blink://main-window-glass-ready',
    PROMPT_LIBRARY_CHANGED: 'blink://prompt-library-changed',
    CONFIG_SYNC_DONE: 'blink://config-sync-done',

    // ── 上下文感知 ──
    AWARENESS_UPDATED: 'blink://awareness-updated',
    CONTEXT_MENU_ACTION: 'blink://context-menu-action',
    QUICK_PANEL_OPEN_FAILED: 'blink://quick-panel-open-failed',
    QUICK_PANEL_DROP: 'blink://quick-panel-drop',
    QUICK_PANEL_SIDEBAR_CHANGED: 'blink://quick-panel-sidebar-changed',
    QUICK_PANEL_LAYOUT_CHANGED: 'blink://quick-panel-layout-changed',
    QUICK_PANEL_NOTE_HIDE: 'blink://quick-panel-note-hide',
    PIN_WINDOW_CLOSED: 'blink://pin-window-closed',
    CONTEXT_MENU_CLOSED: 'blink://context-menu-closed',

    // ── 音频测试 ──
    AUDIO_TEST_LEVEL: 'blink://audio-test-level',

    // ── 本地引擎（0.22.3）──
    /**
     * 通用引擎状态快照。payload: EngineStatusDto
     *
     * shape:
     * { engine_id, service_epoch, revision,
     *   status: { desired, operation: { kind, operation_id, stage, cancellable },
     *             environment, process: { state, pid?, reason? },
     *             service, model, backend, last_error? } }
     *
     * 前端去重：engine_id + service_epoch + revision。
     * operation.kind wire 值：idle/installing/updating/repairing/migrating/rolling_back/cleaning
     * operation.stage wire 值：pending/preparing/downloading/verifying/promoting/switching/validating/completed/cancelled/failed
     * i18n key：local_engine.operation.{kind} / local_engine.operation.stage.{stage}
     */
    LOCAL_ENGINE_STATUS: 'blink://local-engine-status',

    /**
     * 通用引擎日志条目。payload: EngineLogDto
     *
     * 运行时日志（instance_id 隔离）:
     * { engine_id, instance_id, operation_id: null, seq, timestamp, level, text }
     *
     * 安装日志（operation_id 隔离）:
     * { engine_id, instance_id: "", operation_id: "op-xxx", seq, timestamp, level, text }
     *
     * 前端去重：engine_id + (instance_id 或 operation_id) + seq。
     * seq 为字符串（避免 JS u64 精度丢失）。
     * 安装日志通过 operation_id 过滤；运行时日志通过 instance_id 过滤。
     */
    LOCAL_ENGINE_LOG: 'blink://local-engine-log',

    /**
     * 安装阶段变更事件（0.22.6 H4）。
     *
     * 当 InstallTransaction 内部阶段切换时实时广播：
     * preparing → downloading → verifying → promoting → switching → validating → completed
     *
     * payload:
     * { engine_id, operation_id, stage }
     *
     * stage 值与 LOCAL_ENGINE_STATUS 的 operation.stage 一致（snake_case）。
     * 前端可据此实时显示安装进度，不等 LOCAL_ENGINE_STATUS 的 revision 变化。
     */
    LOCAL_ENGINE_INSTALL_STAGE: 'blink://local-engine-install-stage',

    /**
     * 安装下载字节进度事件（0.22.14）。
     *
     * 引擎安装下载期间实时广播字节进度（后端节流 ≥200ms/条），供前端
     * 显示百分比与剩余时间估计。与 LOCAL_ENGINE_INSTALL_STAGE 分开：
     * 进度高频、阶段低频，语义不同不混用事件；前端用 stage 事件维护
     * 阶段文案，用本事件只更新进度数值。
     *
     * payload:
     * { engine_id, operation_id, downloaded, total }
     *
     * downloaded/total 均为当前下载文件（单文件）内计数——多文件安装
     * （如 PP-OCR 的 ORT zip + 3 个模型）逐文件重置。total 为 null 表示
     * 总大小未知，前端退化为已下载字节数展示。
     */
    LOCAL_ENGINE_INSTALL_PROGRESS: 'blink://local-engine-install-progress',

    // ── 脚本解释器（0.25.20）──
    /**
     * 托管脚本解释器安装进度。payload:
     * { kind: "python"|"node", stage: "downloading"|"extracting"|"verifying"|
     *   "promoting"|"done"|"failed", downloaded?, total?, message? }
     */
    SCRIPT_INTERPRETER_INSTALL: 'blink://script-interpreter-install',
    MANAGED_RUNTIME_INSTALL: 'blink://managed-runtime-install',

    // ── 便签（0.16.7）──
    STICKY_CREATED: 'blink://sticky-created',
    // 0.31.9 起只有空白草稿被丢弃时发出。
    STICKY_DELETED: 'blink://sticky-deleted',
    // 放到桌面或收起。回收站事件已随删除回收功能退役（0.31.9）。
    STICKY_VISIBILITY_CHANGED: 'blink://sticky-visibility-changed',
    STICKY_APPEARANCE_CHANGED: 'blink://sticky-appearance-changed',
    STICKY_CONTENT_CHANGED: 'blink://sticky-content-changed',

    // ── 内容编辑器会话（0.23.1）──
    /**
     * 编辑器会话变更。payload:
     * { kind: "bound"|"ended", sessionRef?, generation?, stickyId? }
     * 编辑器窗口在 bound 且 sessionRef 变化时 reset 并拉取快照；
     * 便签窗口按 stickyId 进入/退出编辑租约（只读）。
     */
    EDITOR_SESSION_CHANGED: 'blink://editor-session-changed',
    EDITOR_EXIT_REQUEST: 'blink://editor-exit-request',

    // ── 截图（0.18.x）──
    /** 截图控件吸附 hints 流式推送 */
    SCREENSHOT_CONTROL_HINTS: 'blink://screenshot-control-hints',

    // ── 应用更新（0.25.10）──
    /**
     * 应用内一键更新（tauri-plugin-updater）安装进度。
     * payload: { stage, downloaded, total, error, source, attempt, attempts, bytes_per_second, manual_url }
     * stage: "connecting"（开始尝试新来源）| "verifying"（验签中）
     *      | "downloading"（下载中，字节进度已节流 ≥200ms/条）
     *      | "installing"（安装器已启动，应用即将退出并自动重启）
     *      | "failed"（任一环节失败，error 为用户可读原因）。
     * 应用退出后事件不再产生，以「应用自动重启」作为成功终点。
     */
    UPDATE_INSTALL_PROGRESS: 'blink://update-install-progress',

    /**
     * 官方插件中心下载安装进度（0.28.5）。
     * payload: { kind: "plugin"|"dataset", id, phase: "downloading"|"installing"|"done"|"failed",
     *            received?, total?, error? }
     */
    PLUGIN_CENTER_PROGRESS: 'blink://plugin-center-progress',

    /**
     * 数据集自举进度（0.28.13）：payload 为 OpSnapshot
     * { opId, pluginId, datasetId, phase: {kind, ...}, cancellable, trigger }。
     * phase.kind ∈ starting / fetching_resource / plugin_stage / mounting /
     * mounted / succeeded / failed / cancelled（真实阶段，无伪造百分比）。
     */
    PLUGIN_BOOTSTRAP_PROGRESS: 'blink://plugin-bootstrap-progress',
});
