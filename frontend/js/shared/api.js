//! 后端命令封装：把 Rust command 名/参数收敛到一处，业务模块只调语义化函数。
//! 新增 command 时只改这里，调用方无需关心字符串与参数名。

import {invoke} from "./tauri.js";

export {invoke};

/** 搜索应用（含计算结果），返回 AppEntry 数组。seq 为请求序号（后端 async 增量回带，前端校验）。 */
export function searchApps(query, seq) {
    return invoke("search_apps", {query, seq});
}

/**
 * 建议采纳遥测（0.24 §3.6 单向遥测，fire-and-forget）。
 * 前端 seq 本地校验通过并本地执行 action 后上报；失败静默（best-effort）。
 * @param {string} id 语义 slug（前端不解释、仅回传）
 * @param {string} slot "primary" | "secondary"
 * @param {number} revision 采纳时的 search seq（后端原样回填的 SuggestionSet.revision）
 */
export function reportSuggestionAdoption(id, slot, revision) {
    return invoke("report_suggestion_adoption", {id, slot, revision});
}

/**
 * 建议会话重置（0.24 §3.8 降频清零）：主窗口隐藏时调用——每次唤起是新会话。
 */
export function resetSuggestionSession() {
    return invoke("reset_suggestion_session");
}

/** 剪贴板模式直接搜索（bypass SearchService pipeline）。
 *  Alt+C 进入剪贴板模式后，前端输入直接调此命令，
 *  不经过 SearchService::search / IntentRouter / get_weights / Route 分派。
 *  @param {string} query 搜索词（用户原始输入，无需"剪贴板"前缀）
 *  @param {number} seq 请求序号
 *  @param {string} [kind] 0.25.23 类型筛选："text"/"image"，缺省 = 全部
 *  @param {{created_at: number, id: string}} [cursor] 0.25.29 流式游标
 *    （上一批末条位置，缺省 = 首批）
 *  @param {number} [batch] 0.25.29 本批条数（缺省 = 后端按一页 page_size 兜底）
 *  @returns {Promise<{entries: Array, next_cursor: ?{created_at: number, id: string},
 *    has_more: boolean, suggestion: *}>} */
export function searchClipboard(query, seq, kind, cursor = null, batch = null) {
    return invoke("search_clipboard", {query, seq, kind, cursor, batch});
}

/** 启动应用（打开 lnk）。 */
export function launchApp(lnkPath) {
    return invoke("launch_app", {lnkPath});
}

/** 运行内置动作（0.8.0 §1.3）——id 为动作注册表 key，arg 为可选参数。 */
/**
 * 0.27.9：为主窗「发送到聊天」流转签发文本附件 ref——后端按 awareness
 * 文件选中快照核验路径（前端传路径不是授权凭据），owner 为 chat_prefill
 * 临时归属，chat 前端采纳草稿时经 adopt_chat_attachments 转移。
 * @param {string[]} paths 建议携带的选中文件路径
 * @returns {Promise<Array<{display: string, ok: object|null, reason: string|null}>>}
 */
/**
 * 0.27.10：截图 overlay「问 AI」——选区 PNG 字节直接签发（跨窗口流转）。
 * @param {number[]|Uint8Array} pngBytes
 * @param {string|null} [display]
 * @returns {Promise<{kind: string, ref: string, display: string}>}
 */
export function signPngBytesAttachment(pngBytes, display = null) {
    const bytes = pngBytes instanceof Uint8Array ? Array.from(pngBytes) : pngBytes;
    return invoke("attachment_sign_png_bytes", {bytes, display});
}

export function signSelectionFiles(paths) {
    return invoke("attachment_sign_selection_files", {paths});
}

export function runBuiltinAction(id, arg) {
    return invoke("run_builtin_action", {id, arg: arg ?? null});
}

// ── 0.26.20 更新提醒 ────────────────────────────────────────────────────────

/** 记录版本提示已读屏蔽（建议槽 × 关闭与 Tab 采纳共用）：
 *  当前可用版本记入 dismissed_version，本版本不再出现、发布更新版本后恢复。 */
export function dismissUpdateVersion() {
    return invoke("dismiss_update_version");
}

/** 打开设置页并定位到指定 Tab（后端含 tab 白名单校验）。 */
export function openSettingsTab(tab) {
    return invoke("open_settings_tab", {tab});
}

// 0.17.6: trigger_ai / confirm_ai_action 已删除，主窗口 AI 改走 ChatService。
// 以下 chat_* 命令与对话窗口共用同一套 ChatService。

/** 0.17.6: 发送 AI 对话消息（主窗口 + 对话窗口共用）。
 *  主窗口传 targetWindow="main" + ephemeral=true，使用临时对话记忆。
 *  @param {string} conversationId 对话 ID（主窗口用 crypto.randomUUID() 生成）
 *  @param {string} message 用户消息
 *  @param {object} [opts] 可选参数
 *  @param {string} [opts.groupId] 分组 ID
 *  @param {string} [opts.targetWindow] 目标窗口（默认 "chat"，主窗口传 "main"）
 *  @param {boolean} [opts.ephemeral] 是否临时对话（默认 false）
 *  @param {boolean} [opts.thinkingEnabled] 是否启用深度思考（默认 false）
 *  @param {string|null} [opts.reasoningEffort] 思考强度线值（0.21.17；null = auto/不发送）
 *  @returns {Promise<number>} request_id */
export function chatPrompt(conversationId, message, opts = {}) {
    return invoke("chat_prompt", {
        conversationId,
        message,
        groupId: opts.groupId ?? null,
        targetWindow: opts.targetWindow ?? null,
        ephemeral: opts.ephemeral ?? null,
        thinkingEnabled: opts.thinkingEnabled ?? false,
        reasoningEffort: opts.reasoningEffort ?? null,
    });
}

/** 0.17.6: 中止 AI 对话请求。
 *  @param {number} requestId
 *  @returns {Promise<boolean>} */
export function chatAbort(requestId) {
    return invoke("chat_abort", {requestId});
}

/** 0.18.0: 清除主窗口 AI 活跃标志（exitAiMode 时调用）。
 *  @returns {Promise<void>} */
export function clearMainAiActive() {
    return invoke("clear_main_ai_active");
}

/** 0.17.6: 确认/拒绝危险操作（主窗口 + 对话窗口共用）。
 *  @param {number} confirmId
 *  @param {boolean} approved
 *  @returns {Promise<boolean>} */
export function confirmChatAction(confirmId, approved) {
    return invoke("confirm_chat_action", {confirmId, approved});
}

/** 0.17.6a: 将主窗口临时对话提升为持久对话。
 *  后端 abort 当前请求 -> 导出临时消息 -> 写入 SQLite -> 清空临时记忆 -> 打开对话窗口。
 *  主窗口前端调用后自行 exitAiMode。
 *  @param {string} conversationId 临时对话 ID
 *  @returns {Promise<void>} */
export function promoteEphemeralConversation(conversationId) {
    return invoke("promote_ephemeral_conversation", {conversationId});
}

/** 0.17.8: 清除所有 AI 权限记忆（ai_permission_memory 表全清）。
 *  @returns {Promise<void>} */
export function clearAllPermissionMemory() {
    return invoke("clear_all_permission_memory");
}

/** 0.17.9: 列出主窗口 AI（Ephemeral）可选的所有 Chat 能力模型。
 *  返回的列表中 is_selected=true 的项为当前选中模型。
 *  @returns {Promise<Array<{id: string, provider_name: string, model_name: string, is_main: boolean, is_light: boolean, is_selected: boolean}>>} */
export function getEphemeralModels() {
    return invoke("get_ephemeral_models");
}

/** 隐藏主窗口。 */
export function hideWindow(expectedRevision) {
    return expectedRevision === undefined ? invoke("hide_window") : invoke("hide_window", {expectedRevision});
}

/** 调整主窗口大小（弹性窗口）。 */
export function resizeWindow(width, height, layout) {
    return invoke("resize_window", {width, height, layout});
}

/** 打开文件/快捷方式所在文件夹（explorer 定位选中）。 */
export function openContainingFolder(path) {
    return invoke("open_containing_folder", {path});
}

/** 解析 .lnk 快捷方式目标，用 explorer /select 定位到目标文件。 */
export function openLnkTarget(lnkPath) {
    return invoke("open_lnk_target", {lnkPath});
}

/** 重置某项的历史记录权重（右键菜单用）。 */
export function resetItemHistory(lnkPath) {
    return invoke("reset_item_history", {lnkPath});
}

/** 将文本写入系统剪贴板（后端 Windows API，独立窗口中也可靠）。
 *  多选组合同走此路径入库（删旧留新去重，同组合只留一条顶置，0.25.27 定案）。 */
export function copyToClipboard(text) {
    return invoke("copy_to_clipboard", {text});
}

/** 0.21.x：剪贴板「上屏」——后端把文本注入唤起前的前台应用输入框。
 *  目标非输入框时后端回退为复制（文本写入系统剪贴板）。后端负责隐藏主窗口。 */
export function pasteToInput(text) {
    return invoke("paste_to_input", {text});
}

/** 删除指定剪贴板历史记录（右键菜单用）。id 为 clipboard_history 表主键。 */
export function deleteClipboardItem(id) {
    return invoke("delete_clipboard_item", {id});
}

/** 0.25.27：批量删除剪贴板文本历史记录（多选右键「删除选中的 N 条」）。
 *  ids 为 clipboard_history 表主键列表；后端单事务执行，任一失败整体回滚。 */
export function deleteClipboardItemsBatch(ids) {
    return invoke("delete_clipboard_items_batch", {ids});
}

/** 类型化批量操作；逐项返回结果，大图片内容不经过前端。 */
export function manageClipboardEntries(operation, entries) {
    return invoke("manage_clipboard_entries", {operation, entries});
}

/** 0.26.16：置顶/取消置顶剪贴板条目（列表管理操作，不隐藏主窗）。
 * operation: "pin"（需带 hours）/ "unpin"。 */
export function pinClipboardEntries(operation, entries, hours) {
    return invoke("pin_clipboard_entries", {operation, entries, hours});
}

/** 0.17.0：删除指定剪贴板图片条目。imageId 为 clipboard_images 表 id。 */
export function deleteClipboardImage(imageId) {
    return invoke("delete_clipboard_image", {imageId});
}

/** 0.17.0：清空所有剪贴板图片历史。 */
export function clearClipboardImages() {
    return invoke("clear_clipboard_images");
}

/** 0.17.0：手动优化存储（四库 VACUUM）。 */
export function optimizeStorage() {
    return invoke("optimize_storage");
}

/** 触发 Chord 动作（0.8.5 §六）——key 为字母（a/c），后端按 key 分派到 ChordRegistry。
 *  注意：Alt+Space 语音输入不走此路径，由 native hotkey hold 状态机直接处理。
 *  0.16.2：inputText 用于 requires_input=true 的 chord（如 chat），把主窗口输入框文本带入。 */
export function triggerChord(key, inputText, originRef) {
    return invoke("trigger_chord", {
        key,
        inputText: inputText ?? null,
        originRef: originRef ?? null,
    });
}

/** 列出已注册的 Chord 动作（0.8.5 §六 增强菜单渲染用）。每条：{ id, key, label, surface }。 */
export function listChordActions() {
    return invoke("list_chord_actions");
}

/** 0.16.9：获取当前 awareness 选区文本（chord E/S 空闲态上下文解析用）。 */
export function getAwarenessText() {
    return invoke("get_awareness_text");
}

// ── 输入状态 ──

/**
 * 注册主窗口输入视图，返回初始快照 + view_epoch。
 * 前端先注册 INPUT_STATE_CHANGED listener，再调用此 command。
 * @param {boolean} queryEmpty 当前搜索框是否为空
 * @param {boolean} aiMode 当前是否处于 AI 模式
 * @param {boolean} clipboardMode 当前是否处于剪贴板模式（0.20.8 新增）
 * @returns {Promise<{viewEpoch: number, state: {revision: number, altDown: boolean, windowVisible: boolean, exclusiveChordActive: boolean}}>}
 */
export function registerMainInputView(queryEmpty, aiMode, clipboardMode) {
    return invoke("register_main_input_view", {queryEmpty, aiMode, clipboardMode});
}

/**
 * 更新主窗口输入视图上下文（query 空/非空、AI mode 变化时调）。
 * 只在离散状态变化时调用，不逐字符发送。
 * @param {number} viewEpoch register_main_input_view 返回的 view_epoch
 * @param {number} revision 递增的 context revision
 * @param {boolean} queryEmpty
 * @param {boolean} aiMode
 * @param {boolean} clipboardMode 剪贴板模式是否活跃（0.20.8 新增）
 */
export function updateMainInputContext(viewEpoch, revision, queryEmpty, aiMode, clipboardMode) {
    return invoke("update_main_input_context", {viewEpoch, revision, queryEmpty, aiMode, clipboardMode});
}

/** 拉取剪贴板历史（Alt+C 面板渲染用）。 */
export function getClipboardHistory(limit) {
    return invoke("get_clipboard_history", {limit: limit ?? 20});
}

/** 记录剪贴板项命中（点选后调用，频率加权）。 */
export function recordClipboardHit(id) {
    return invoke("record_clipboard_hit", {id});
}

/** 按 id 拉取完整 text（延迟加载）。
 *  搜索路径只携带 id + preview（80 字符截断），用户选中某条历史时
 *  调此函数按需拉取完整 text。避免搜索路径预载 500 条完整 text 导致 MB 级 JSON。
 *  @param {string} id clipboard_history 表主键
 *  @returns {Promise<string|null>} 完整文本（未找到返回 null） */
export function getClipboardText(id) {
    return invoke("get_clipboard_text", {id});
}

/** 0.20.2：按 id 批量拉取完整 text（批量原子复制用）。
 *  @param {string[]} ids clipboard_history 表主键列表
 *  @returns {Promise<Array<{id: string, text: string|null}>>} 批量结果，顺序与输入一致 */
export function getClipboardTextBatch(ids) {
    return invoke("get_clipboard_text_batch", {ids});
}

/** 隐藏截图覆盖窗（ESC 取消调；无选区路径走这里）。 */
export function hideScreenshotOverlay() {
    return invoke("hide_screenshot_overlay");
}

/** 0.11.7-f：接收前端合成后的 PNG，写入剪贴板，结束截图会话。
 *  0.19.14 raw IPC：直接传 Uint8Array，避开 JSON 序列化大 PNG 的开销。 */
export function screenshotCopy(pngData) {
    return invoke("screenshot_copy", pngData);
}

/**
 * 0.11.7 快路径：跳过前端 PNG 编码 + 后端解码，直接从后端 SESSION 裁剪 BGRA
 * 写剪贴板。仅在无标注 + 有选区时可用；有标注时必须走 `screenshotCopy` 让前端
 * 合成 PNG 传入。坐标是物理像素、SESSION 坐标系。
 */
export function screenshotCopyRegion(x, y, w, h) {
    return invoke("screenshot_copy_region", {x, y, w, h});
}

/** P7：有标注 copy 直传 raw RGBA → 后端 swap 为 BGRA → 写剪贴板。
 *  消除前端 toBlob('image/png')（~160ms）+ 后端 PNG decode（~289ms）。
 *  raw IPC：RGBA 直接传 Uint8Array，w/h 走 headers。 */
export function screenshotCopyRgba(rgbaData, w, h) {
    return invoke("screenshot_copy_rgba", rgbaData, {
        headers: {
            "w": String(w),
            "h": String(h),
        },
    });
}

/** 0.11.7-f：取消截图，结束会话，不保存。 */
export function screenshotCancel() {
    return invoke("screenshot_cancel");
}

/** 0.11.7-f：钉图——接收前端合成后的 PNG + 选区屏幕坐标，创建钉图窗口。
 *  0.18.3：showTranslating=true 时在 pin 窗口中心显示「翻译中」指示器。
 *  0.19.14 raw IPC：PNG 直接传 Uint8Array，其余参数走 headers。 */
export function screenshotPin(pngData, screenX, screenY, showTranslating) {
    return invoke("screenshot_pin", pngData, {
        headers: {
            "screen-x": String(screenX),
            "screen-y": String(screenY),
            "show-translating": String(showTranslating ?? false),
        },
    });
}

/** 0.19.14 Pin 快路径：无标注时后端直接从 SESSION 裁剪 BGRA → 编码 PNG → show_pin。
 *  跳过前端 toBlob + IPC PNG 往返，全屏 pin 从 ~1280ms → ~40ms。 */
export function screenshotPinRegion(x, y, w, h, screenX, screenY) {
    return invoke("screenshot_pin_region", {x, y, w, h, screenX, screenY});
}

/** 0.31.15：截图选区直接暂存到工作台右栏——经目录条目 `image.stage_quick_panel`
 *  的截图入口（同一能力），成功后宿主结束截图会话。raw IPC：PNG 走 body。 */
export function screenshotStageToPanel(pngData) {
    return invoke("screenshot_stage_to_panel", pngData);
}

/** 0.31.15：工具栏「暂存到工作台」此刻是否出——工作台（Chord 总开关与工作台条目）
 *  开着才有去处，与桌面便签的「收纳进工作台」同一门禁。执行时宿主还会再核一次。 */
export const screenshotStageAvailable = () => invoke("screenshot_stage_available");

/** 0.18.3：原地刷新钉图窗口的图片（不重定位、不重置缩放）。
 *  showTranslating=false 时同时隐藏「翻译中」指示器。
 *  0.19.14 raw IPC：PNG 直接传 Uint8Array，showTranslating 走 headers。 */
export function screenshotPinRefresh(pngData, showTranslating) {
    return invoke("screenshot_pin_refresh", pngData, {
        headers: {"show-translating": String(showTranslating ?? false)},
    });
}

/** 0.23.12：按 label 原地刷新指定 pin 窗口的图片。
 *  供 pin 窗口自身「翻译覆盖/还原原图」使用——多 pin 下后端 LAST_PIN_LABEL
 *  可能指向其它窗口，必须由窗口自报 label 精确定位。
 *  raw IPC：PNG 直接传 Uint8Array，label/showTranslating 走 headers。 */
export function screenshotPinRefreshByLabel(pngData, label, showTranslating, expectedSeq) {
    return invoke("screenshot_pin_refresh_by_label", pngData, {
        headers: {
            "label": String(label ?? ""),
            "show-translating": String(showTranslating ?? false),
            ...(Number.isSafeInteger(expectedSeq) ? {"expected-seq": String(expectedSeq)} : {}),
        },
    });
}

/** 0.11.8：钉图窗口一次性设置位置+尺寸（物理像素，含 PIN_PAD）。
 *  多 Pin：label 为当前窗口 label。 */
export function screenshotPinTransform(label, winX, winY, winW, winH) {
    return invoke("screenshot_pin_transform", {label, winX, winY, winW, winH});
}

/** 0.19.4：钉图窗口仅移动位置（拖拽专用+尺寸专用，零 resize 开销）。
 *  多 Pin：label 为当前窗口 label。 */
export function screenshotPinMove(label, winX, winY) {
    return invoke("screenshot_pin_move", {label, winX, winY});
}

/** 获取 Pin 窗口的当前物理矩形和目标屏 DPR。
 *  用于 DPI reconcile：onScaleChanged 或拖动跨 DPI 边界后回读窗口实际物理位置。
 *  @param {string} label 窗口 label
 *  @returns {Promise<{x: number, y: number, w: number, h: number, dpr: number} | null>} */
export function screenshotPinGetRect(label) {
    return invoke("screenshot_pin_get_rect", {label});
}

/** 物理鼠标左键是否按下（Win32 GetAsyncKeyState 全局瞬时态）。
 *  Pin 模态拖动中收不到 pointerup，安全网以此判定拖动是否真正结束。 */
export function win32LeftButtonDown() {
    return invoke("win32_left_button_down");
}

/** 查询 pin 窗口所在显示器的工作区（物理像素，虚拟屏幕坐标系）。
 *  右键菜单临时扩窗时用于避让屏幕边缘。窗口不存在时返回 null。
 *  @param {string} label 窗口 label
 *  @returns {Promise<{x: number, y: number, w: number, h: number} | null>} */
export function pinWorkArea(label) {
    return invoke("pin_work_area", {label});
}

/** 0.11.7-f：保存截图选区为文件。path 可选，不传则弹出保存对话框。
 *  0.19.14 raw IPC：PNG 直接传 Uint8Array，path 走 headers。 */
export function screenshotSave(pngData, path) {
    const headers = {};
    if (path) headers["path"] = path;
    return invoke("screenshot_save", pngData, {headers});
}

/** 0.19.14 raw IPC：PNG 直接传 Uint8Array，避开 JSON 序列化开销。
 *  0.31.8：编辑器窗口的请求随带会话身份，宿主据此只承接当前会话的请求。 */
function imageEditorSessionHeaders(session) {
    if (!session?.sessionRef) return {};
    return {'session-ref': session.sessionRef, 'generation': String(session.generation)};
}

/** 图片编辑会话的显式输出：复制到剪贴板。成功即结束会话，失败保留编辑内容。 */
export function imageEditorCopy(pngData, session) {
    return invoke('image_editor_copy', pngData, {headers: imageEditorSessionHeaders(session)});
}

/** 图片编辑会话的显式输出：钉图。 */
export function imageEditorPin(pngData, showTranslating, session) {
    return invoke('image_editor_pin', pngData, {
        headers: {...imageEditorSessionHeaders(session), 'show-translating': String(showTranslating ?? false)},
    });
}

/** 图片编辑会话的显式输出：另存为。用户取消时拒绝，code 为 `cancelled`。 */
export function imageEditorSave(pngData, path, session) {
    const headers = imageEditorSessionHeaders(session);
    if (path) headers['path'] = path;
    return invoke('image_editor_save', pngData, {headers});
}

/** 图片编辑会话的确认（0.31.8）：把合成后的 PNG 提交到会话绑定的目标——
 *  复制到剪贴板、应用到贴图或更新面板图片，目标由宿主按会话保存。
 *  失败时后端保留会话，`stale_session` 表示这个窗口的会话已被替换或结束。 */
export function imageEditorCommit(pngData, session) {
    return invoke('image_editor_commit', pngData, {headers: imageEditorSessionHeaders(session)});
}

/** 取消图片编辑。带会话身份时只结束那一次会话；图片没能载入时没有身份可带。 */
export function imageEditorCancel(session) {
    if (!session?.sessionRef) return invoke('image_editor_cancel');
    return invoke('image_editor_cancel', {sessionRef: session.sessionRef, generation: session.generation});
}

// ── 多 Pin N+1 ──
// 贴图的编辑 / 保存到剪贴板 / 另存为自 0.31.3 起走内容动作集
// （shared/content-menu.js），不再有各自的命令封装。

/** 多 Pin N+1：前端 preheat init 完成后调用，将 spare 注册为可用。 */
export function pinSpareReady() {
    return invoke("pin_spare_ready");
}

/** 0.15.7-R4：把诊断回放文件写入 Blink 日志目录下的受控子目录。 */
export function screenshotSaveReplayFile(directoryName, fileName, data) {
    return invoke("screenshot_save_replay_file", {directoryName, fileName, data});
}

/** 0.11.7-f：通知后端标注模式状态。 */
export function screenshotSetAnnotationMode(active) {
    return invoke("screenshot_set_annotation_mode", {active});
}

/** 0.15.8：列出可吸附窗口（智能窗口吸附用）。返回 PickableWindow 数组。 */
export function screenshotWindowList() {
    return invoke("screenshot_window_list");
}

/** 0.18.x：流式收集控件 hints（每层 emit 一批，结束发 done）。
 *  hwnd 为目标窗口的 HWND（isize），后端校验后用于 UIA 遍历。 */
export function screenshotControlHints(hwnd, generation) {
    return invoke("screenshot_control_hints", {hwnd, generation});
}

/** 0.15.7：设置/清除 overlay 捕获排除（WDA_EXCLUDEFROMCAPTURE）。 */
export function screenshotSetCaptureExclusion(exclude, sessionToken = null, inputRegions = null) {
    return invoke("screenshot_set_capture_exclusion", {exclude, sessionToken, inputRegions});
}

/** 0.15.7：截取屏幕区域为 RGBA bytes（ArrayBuffer）。 */
export function screenshotCaptureBand(x, y, w, h) {
    return invoke("screenshot_capture_band", {x, y, w, h});
}

/** 0.15.7-R1：截取低分辨率灰度探针，供滚动稳定检测使用。 */
export function screenshotCaptureProbe(x, y, w, h) {
    return invoke("screenshot_capture_probe", {x, y, w, h});
}

/** 返回当前光标的物理屏幕坐标（虚拟屏幕坐标系），供取色器直接采样。 */
export function screenshotCursorPosition() {
    return invoke("screenshot_cursor_position");
}

/** 0.15.7：转发滚轮事件给目标窗口。 */
export function screenshotForwardWheel(
    hwnd,
    delta,
    screenX,
    screenY,
    passthroughMs = null,
    positionCursor = false,
    forceMessage = false,
    sessionToken = null,
) {
    return invoke("screenshot_forward_wheel", {
        hwnd, delta, screenX, screenY, passthroughMs, positionCursor, forceMessage, sessionToken,
    });
}

/** 列出系统已安装的字体名称列表。 */
export function listSystemFonts() {
    return invoke("list_system_fonts");
}

/** 0.11.7-c：OCR 识别图片中的文字，返回按 detail 投影的结果（0.27.2）。
 *  0.19.14 raw IPC：PNG 直接传 Uint8Array。
 *  0.22.4：可选 screenshotSession/screenshotRevision 参数，携带截图来源信息。
 *  0.22.4 Task 6：同步产生 requestId（UUID），立即暴露 cancel()。
 *  0.27.2：overlay 交互需行/词/字符级数据（word 拖选、翻译嵌图、pin 文本层），
 *  统一显式传 X-Ocr-Detail: full；AI/MCP 工具侧不经此封装，走 Capability 缺省 text。
 *  Task 11：cancel 幂等——多次调用安全，只发一次后端取消请求。
 *
 *  @returns {{ requestId: string, promise: Promise<{result: *, requestId: string}>, cancel: () => Promise<boolean> }} */
export function ocrImage(pngData, screenshotSession, screenshotRevision) {
    const headers = {'X-Ocr-Detail': 'full'};
    if (screenshotSession != null && screenshotRevision != null) {
        headers['X-Screenshot-Session'] = String(screenshotSession);
        headers['X-Screenshot-Revision'] = String(screenshotRevision);
    }
    // Task 6: 使用 crypto.randomUUID()，不用 4 hex 随机尾缀
    const requestId = (typeof crypto !== 'undefined' && crypto.randomUUID)
        ? crypto.randomUUID()
        : `ocr-${Date.now()}-${Math.random().toString(16).slice(2, 10)}`;
    headers['X-Request-Id'] = requestId;

    let cancelled = false;
    const promise = invoke("ocr_image", pngData, {headers}).then(result => ({result, requestId}));

    /** 立即可调用的 cancel——发送取消请求到后端。
     *  Task 11: 幂等——多次调用只发一次后端取消请求，返回同一个 Promise。 */
    const cancel = () => {
        if (cancelled) return Promise.resolve(false);
        cancelled = true;
        return cancelOcrRequest(requestId);
    };

    return {requestId, promise, cancel};
}

/** 0.22.4：取消在途的 OCR 请求。
 *  @param {string} requestId — ocrImage 返回的 requestId
 *  @returns {Promise<boolean>} 是否成功取消（false 表示请求已完成或不存在） */
export function cancelOcrRequest(requestId) {
    return invoke("cancel_ocr_request", {requestId});
}

/** 0.17.5：OCR 诊断——返回已安装语言列表、引擎语言、中文包状态。 */
export function ocrDiagnose() {
    return invoke("ocr_diagnose");
}

/** 通过 Win32 ShellExecuteW 打开 URL / 协议（比 window.open 更可靠，支持 ms-settings: 等）。 */
export function openUrl(url) {
    return invoke("open_url", {url});
}

/** 0.18.6：在外部终端中执行命令（wt.exe 优先，cmd.exe fallback）。 */
export function runInTerminal(command) {
    return invoke("run_in_terminal", {command});
}

/**
 * 0.11.9-d：翻译文本——直调 translate 插件的 tool（绕过 AI 路径）。
 * @param {string} text 待翻译文本
 * @param {string?} targetLang 目标语言代码(zh/en/ja/ko);省略走插件 setting 默认值
 * @returns {Promise<string>} 译文
 */
export function translateText(text, targetLang) {
    return invoke("translate_text", {text, targetLang: targetLang ?? null});
}

/**
 * 0.11.10-g:批量翻译多行文本。输入 `lines[i]` → 输出 `res.lines[i]`（保序）。
 * 部分行失败降级到原文并计入 `res.failed`；全部失败时 reject（错误信息含供应商原因）。
 * `res.engine` 为实际使用的翻译引擎（降级时带"已降级"标记）。
 * @returns {Promise<{lines: string[], engine: string?, failed: number, error: string?}>}
 */
export function translateLines(lines, targetLang) {
    return invoke("translate_lines", {lines, targetLang: targetLang ?? null});
}

// ── 0.23.1 内容编辑器（EditorSession 会话协议）──

/**
 * 打开内容编辑器：无活动会话则绑定并显示；同一持久来源激活现有窗口；
 * 不同来源 reject `{code:"editor_busy", ...}`（结构化 EditorError 投影）。
 * @param {*} request - { body, title?, source } source 为 SourceDescriptor（camelCase tagged）
 * @returns {Promise<{sessionRef, generation, title?, body, source, sourceRevision?, markdownPolicy}>}
 */
export function openContentEditor(request) {
    return invoke("open_content_editor", {request});
}

/** 前端绑定时拉取只读会话快照；无活动会话返回 null。仅 content-editor 窗口可调。 */
export function getEditorSession() {
    return invoke("get_content_editor_session");
}

/**
 * 提交正文：按来源推导的保存目标执行副作用（便签→原位更新，其余→剪贴板结果）。
 * @param {*} request - { sessionRef, generation, revision, body }
 * @returns {Promise<{sourceRevision?: number}>}
 */
export function commitEditorSession(request) {
    return invoke("commit_content_editor", {request});
}

/**
 * 结束会话并释放便签租约。request: { sessionRef, generation, reason: "saved"|"abandoned" }。
 * 仅 content-editor 窗口可调。
 */
export function endEditorSession(request) {
    return invoke("end_content_editor", {request});
}

/**
 * 应答退出确认（§3.5 主动退出一次汇总确认）。
 * @param {*} request - { requestId, confirmed }
 */
export function resolveEditorExit(request) {
    return invoke("resolve_editor_exit", {request});
}

// ── 0.23.3 编辑器连续听写（Editor VoiceSession）──

/**
 * 开始编辑器连续听写。sessionRef/generation 必须匹配活动会话。
 * @returns {Promise<{epoch: number}>} 本次听写 epoch（段事件携带同一 epoch）
 */
export function startEditorVoice(sessionRef, generation) {
    return invoke("start_editor_voice", {request: {sessionRef, generation}});
}

/** 暂停听写（音频丢弃不识别，confirmed 保持）。幂等。仅编辑器/浮窗窗口可调。 */
export function pauseEditorVoice() {
    return invoke("pause_editor_voice");
}

/** 继续听写。幂等。仅编辑器/浮窗窗口可调。 */
export function resumeEditorVoice() {
    return invoke("resume_editor_voice");
}

/** 结束听写：confirmed 保留、preview 丢弃。仅编辑器/浮窗窗口可调。 */
export function stopEditorVoice() {
    return invoke("stop_editor_voice");
}

/**
 * 拉取听写 confirmed 快照（缺号/窗口恢复/重新聚焦时补齐）。
 * @param {number} epoch 听写 epoch
 * @param {number} afterSeq 只返回 seq > afterSeq 的段
 * @returns {Promise<{epoch: number, segments: Array<{seq: number, text: string}>, truncated: number}|null>}
 */
export function getEditorVoiceSnapshot(epoch, afterSeq) {
    return invoke("get_editor_voice_snapshot", {epoch, afterSeq});
}

/** 唤起并聚焦编辑器窗口（浮窗"返回编辑器"按钮）。 */
export function focusContentEditor() {
    return invoke("focus_content_editor");
}

// ── 0.23.4 编辑器 AI 整理（Transform）──

/**
 * 发起编辑器整理（整理选中内容 / 整理本次听写）。
 * request: { sessionRef, generation, scope: "selection"|"dictation", text, revision, rangeHandle }
 * 全局单活跃：reject `{code:"ai_already_active", detail:{activeWindow}}`。
 * @returns {Promise<{requestId: number}>}
 */
export function startEditorTransform(request) {
    return invoke("start_editor_transform", {request});
}

/** 取消运行中整理请求（幂等；不匹配的 requestId 静默忽略）。 */
export function cancelEditorTransform(requestId) {
    return invoke("cancel_editor_transform", {requestId});
}

/** AI 状态（provider_configured 判定整理入口是否可见）。 */
export function getChatStatus() {
    return invoke("get_chat_status");
}

// ── 编辑器恢复草稿（与 Ctrl+S 分离的持久化通道）──

/**
 * 保存恢复草稿。同一会话身份下旧 revision 会被后端拒绝
 * （reject `{code:"stale_revision"}`），保证旧异步写入不覆盖新正文。
 * @param {*} request - { key, sessionRef, generation, revision, hash, body,
 *   baseDigest, baseRevision, sourceInstanceId, schemaVersion }
 * @returns {Promise<{storedRevision: number}>}
 */
export function saveEditorDraft(request) {
    return invoke("save_editor_draft", {request});
}

/**
 * 读取恢复草稿（会话绑定时探测崩溃残留）；无草稿返回 null。
 * @param {string} key 来源键（跨崩溃稳定）
 * @param {{sessionRef?: string, generation?: number}} [identity]
 * @returns {Promise<{key, revision, hash, body, updatedAtMs}|null>}
 */
export function loadEditorDraft(key, identity = {}) {
    return invoke("load_editor_draft", {
        key,
        sessionRef: identity.sessionRef ?? null,
        generation: identity.generation ?? null,
    });
}

/** 最近的恢复候选；临时来源只能由用户显式选择。 */
export function listEditorDrafts() {
    return invoke("list_editor_drafts");
}

/**
 * 清理恢复草稿（成功提交 / 放弃修改 / 会话结束）。幂等。
 * @param {*} request - { key, sessionRef, generation, expectedRevision, expectedHash }
 */
export function clearEditorDraft(request) {
    return invoke("clear_editor_draft", {request});
}

/** 标记来源失效后的草稿为 orphan 候选（带版本墙）。 */
export function orphanEditorDraft(request) {
    return invoke("orphan_editor_draft", {request});
}

/** 将精确匹配的旧候选迁移到独立 orphan 键；不匹配返回 null。 */
export function archiveEditorDraft(request) {
    return invoke("archive_editor_draft", {request});
}

// ── 0.16.4-0.16.5 剪贴板图片 ──

/** 0.16.4：将剪贴板图片写回系统剪贴板。imageId 为 clipboard_images 表 id。 */
export function copyClipboardImage(imageId) {
    return invoke("copy_clipboard_image", {imageId});
}

// ── 0.31.0 内容动作集 ──
// 目录（标题 / 图标 / 分组 / 可用性）由后端按内容种类下发；source 是内容句柄
// （只带身份，不带字节），surface 由后端按调用窗口派生。

/** 列出某内容在调用窗口上可用的动作：[{id, title, icon, group}]，已按分组排序。 */
export const getContentActions = source => invoke("content_actions", {source});

/**
 * 执行一条内容动作，返回结果投影：{kind:"handoff"} | {kind:"done", message} |
 * {kind:"text", text, message, hint?, edit_source}。
 */
export function runContentAction(source, actionId, mainHandoff) {
    if (!mainHandoff) return invoke("run_content_action", {source, actionId});
    const onHandoff = new window.__TAURI__.core.Channel(mainHandoff.confirm);
    return invoke("run_content_action", {source, actionId, onHandoff, mainRevision: mainHandoff.revision});
}

export const confirmContentHandoff = (ticket, current) =>
    invoke("confirm_content_handoff", {ticket, current});

/** 0.16.5：将剪贴板图片钉到桌面（pin 窗口）。imageId 为 clipboard_images 表 id。 */
export function pinClipboardImage(imageId) {
    return invoke("pin_clipboard_image", {imageId});
}

// ── 0.16.7-0.16.8 桌面便签（0.31.9 便签统一管理：关闭 = 保存并收起，回收站退役）──

/** 0.16.7：创建便签。返回 StickyNote（含 id）。前端拿到 id 后调 showStickyWindow 打开窗口。 */
export function createStickyNote(content, color) {
    return invoke("create_sticky_note", {content: content ?? "", color: color ?? null});
}

/** 0.16.7：获取单条便签。 */
export function getStickyNote(id) {
    return invoke("get_sticky_note", {id});
}

/** 0.16.7：更新便签内容（前端防抖 500ms 后调用）。
 *  0.20.7：返回新的 `updated_at`（Unix 秒），前端据此跟踪 revision。 */
export function updateStickyContent(id, content, expectedUpdatedAt) {
    return invoke("update_sticky_content", {id, content, expectedUpdatedAt: expectedUpdatedAt ?? null});
}

/** 0.16.7：更新便签外观（颜色 + 可选格式）。
 *  0.20.7：返回新的 `updated_at`。 */
export function updateStickyAppearance(id, color, format) {
    return invoke("update_sticky_appearance", {id, color, format: format ?? null});
}

/** 0.16.7：更新便签窗口几何（位置 + 尺寸，物理像素）。
 *  0.20.7：返回新的 `updated_at`。 */
export function updateStickyGeometry(id, x, y, width, height) {
    return invoke("update_sticky_geometry", {id, x, y, width, height});
}

/** 0.16.7：设置便签置顶。
 *  P0-1：返回新的 `updated_at`。 */
export function setStickyAlwaysOnTop(id, alwaysOnTop) {
    return invoke("set_sticky_always_on_top", {id, alwaysOnTop});
}

/** 0.16.8：显示便签窗口（后端创建/复用 Tauri 窗口）。
 *  0.18.4：可选 atCursor=true 时，新便签定位到鼠标处（标题栏中心对准光标）。 */
export function showStickyWindow(stickyId, atCursor = false) {
    return invoke("show_sticky_window_cmd", {stickyId, atCursor});
}

/** 0.31.9：打开便签管理——快捷面板的便签栏。托盘、主窗与桌面便签是同一个入口；
 *  桌面便签带上自己的 id，面板定位到那条便签。 */
export function openStickyManager(stickyId = null) {
    return invoke("open_sticky_manager", {stickyId});
}

/** 关闭桌面便签（`×` / `Esc` / 窗口关闭共用）：保存最后一版正文并收起。
 *  编辑器持有这条便签的编辑租约时窗口只读，后端只收起、不采用传来的正文。
 *  返回 { kind: "collapsed", updatedAt } 或 { kind: "discarded" }（空白草稿被丢弃）。
 *  失败时窗口不关闭，内容保留。 */
export function closeStickyNote(id, finalContent, expectedUpdatedAt) {
    return invoke("close_sticky_note", {id, finalContent, expectedUpdatedAt});
}

/** 0.31.11：永久移除便签（工作台便签栏与桌面标题栏 × 共用的宿主流程）。
 *  返回 `{kind: "removed"|"discarded"|"needs_reconfirm", revision?, summary?}`：
 *  `needs_reconfirm` 表示桌面正文刚保存落库或编辑器仍持有租约，须按返回的
 *  revision 与摘要重新确认后带 `reconfirmed` 再来。 */
export function removeStickyNote(id, expectedUpdatedAt, reconfirmed = false) {
    return invoke("remove_sticky_note", {id, expectedUpdatedAt, reconfirmed});
}

export const showQuickPanel = () => invoke("quick_panel_show");
export const quickPanelReady = () => invoke("quick_panel_ready");
export const quickPanelFocused = epoch => invoke("quick_panel_focused", {epoch});
export const hideQuickPanel = epoch => invoke("quick_panel_hide", {epoch});
export const resetQuickPanelSize = (epoch, density = null) => invoke("quick_panel_reset_size", {epoch, density});
export const getQuickPanel = (recover = false, epoch = null) => invoke("quick_panel_snapshot", {recover, epoch});
export const editQuickPanel = (epoch, revision, edit) => invoke("quick_panel_edit", {epoch, revision, edit});
export const undoQuickPanel = (epoch, revision) => invoke("quick_panel_undo", {epoch, revision});
export const pickQuickPanelTarget = (epoch, kind) => invoke("quick_panel_pick", {epoch, kind});
export function searchQuickPanel(epoch, seq, query, receive) {
    const batch = new window.__TAURI__.core.Channel(receive);
    return invoke("quick_panel_search", {epoch, seq, query, batch});
}
export const cancelQuickPanelSearch = (epoch, seq) => invoke("quick_panel_cancel_search", {epoch, seq});
export const chooseQuickPanelTarget = (epoch, choice) => invoke("quick_panel_choose", {epoch, choice});
export const updateQuickPanelViewport = (epoch, rect) => invoke("quick_panel_viewport", {epoch, rect});
export const pinQuickPanelResult = result => invoke("quick_panel_pin_result", {result});
export const showQuickPanelPin = ({id = null, result = null, duplicate = false}) =>
    invoke("quick_panel_show_pin", {id, result, duplicate});
export const receiveQuickPanelDrop = (epoch, enabled) => invoke("quick_panel_receive_drop", {epoch, enabled});
export const planQuickPanelDrop = (epoch, id, revision, viewport, anchor) =>
    invoke("quick_panel_plan_drop", {epoch, id, revision, viewport, anchor});
// `duplicates` adds rows already pinned, after the rows the user kept checked.
export const commitQuickPanelDrop = (epoch, id, selected, duplicates = false) =>
    invoke("quick_panel_commit_drop", {epoch, id, selected, duplicates});
// `intent` is what to do with the card's target: open it, show it in File Explorer,
// or show what it points to when it is a shortcut file (`open` / `reveal` / `reveal_target`).
export const openQuickPanelTarget = (epoch, revision, id, intent = "open") =>
    invoke("quick_panel_open", {epoch, revision, id, intent});
// Where a card's shortcut file points, read from the file. Null when it points to
// something that is not a path, such as a web address.
export const quickPanelShortcutTarget = (epoch, revision, id) =>
    invoke("quick_panel_shortcut_target", {epoch, revision, id});
export const setQuickPanelSortMode = (epoch, group, mode) =>
    invoke("quick_panel_set_sort_mode", {epoch, group, mode});
export const setQuickPanelActiveWorkspace = (epoch, workspace) =>
    invoke("quick_panel_set_active_workspace", {epoch, workspace});
export const setQuickPanelDensity = (epoch, density) =>
    invoke("quick_panel_set_density", {epoch, density});
export const approveQuickPanelTarget = (epoch, revision, id) =>
    invoke("quick_panel_approve_target", {epoch, revision, id});
// What this device could bind a card to. Each candidate comes with a selection
// a commit names it by.
export const suggestQuickPanelTarget = (epoch, revision, id) =>
    invoke("quick_panel_suggest", {epoch, revision, id});
// Bind cards in one commit: all of them or none.
export const rebindQuickPanelBatch = (epoch, revision, bindings) =>
    invoke("quick_panel_rebind_batch", {epoch, revision, bindings});
// From the settings page: open the panel on a review of its unbound cards.
export const matchQuickPanelTargets = () => invoke("quick_panel_match");
export const syncQuickPanel = request => invoke("quick_panel_sync", {request});
export const showQuickPanelMenu = (width, height, items, panelEpoch, anchor) =>
    invoke("show_context_menu", {width, height, items: JSON.stringify(items), panelEpoch, anchor});
export const hideQuickPanelMenu = menuId => invoke("hide_context_menu", {menuId});
export const stageQuickPanelImage = (version, x, y, widthDip) =>
    invoke("quick_panel_stage_image", {version, x, y, widthDip});
export const getQuickPanelImage = (epoch, {id, version}, thumbnail) =>
    invoke("quick_panel_image", {epoch, id, version, thumbnail});
export const actOnQuickPanelImage = (epoch, {id, version}, action) =>
    invoke("quick_panel_image_action", {epoch, id, version, action});
export const getQuickPanelSidebar = epoch => invoke("quick_panel_sidebar", {epoch});
export const editQuickPanelSidebar = (epoch, edit) => invoke("quick_panel_sidebar_edit", {epoch, edit});
/** 桌面便签窗口替它显示的那条便签提出的请求：`status`（收纳是否可用）/ `stash` / `hide_reply`。 */
export const quickPanelDesktopNote = (id, action) => invoke("quick_panel_desktop_note", {id, action});
