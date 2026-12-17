/**
 * 便签窗口入口（0.16.8 / 0.18.3 IR 编辑）。
 *
 * 从 URL 参数读取 sticky_id，从后端拉取便签数据，初始化编辑/自动保存/颜色/生命周期。
 * 编辑逻辑在前端，后端只做数据持久化和窗口管理。
 *
 * 0.18.3：编辑器从纯文本 textarea 升级为 Tiptap IR（即时渲染）编辑器。
 * 输入 markdown 语法实时渲染（# → H1、**粗体** 等），存储仍为 markdown 文本。
 * 若 Tiptap 加载失败，降级为 textarea（降级方案 B 兜底）。
 *
 * 设计见 phases/0.16-clipboard-polish.md §5.9、phases/0.18-enhancement-chord.md §3.2。
 *
 * 0.31.9 便签统一管理：`Esc` 与窗口关闭 = 保存最后一版正文并收起，便签留在
 * 工作台的便签栏里等下次放出；回收站退役。
 *
 * 0.31.11 桌面便签收起与移除：标题栏 `×` 左侧常驻「收起到便签栏」（即旧的关闭
 * 语义，不随 Chord 开关）；`×` 改为「关闭并移除便签」——有正文先确认，然后经
 * 宿主 `remove_sticky_note` 永久移除，移除过的便签不再随迁移备份回来。右键与
 * 顶部「更多」共用同一组菜单：收起到便签栏（沿 Chord 门禁）、在编辑器中打开、
 * 在便签栏定位；改色用标题栏既有入口。
 */

import {applyThemeFromConfig} from "../shared/theme.js";
import {ensureSpriteLoaded} from "../shared/icon.js";
import {errorMessage, getCurrentWindow, invoke, listen, normalizeError} from "../shared/tauri.js";
import {EVENTS} from "../shared/event-names.js";
import {applyI18nFromConfig, onLangChange, t} from "../i18n/index.js";
import {bindMdToolbar, createMdToolbar, updateToolbarStates} from "../shared/md-toolbar.js";
import {
    closeStickyNote,
    getStickyNote,
    openContentEditor,
    openStickyManager,
    quickPanelDesktopNote,
    removeStickyNote,
    setStickyAlwaysOnTop,
    updateStickyAppearance,
    updateStickyContent,
    updateStickyGeometry,
} from "../shared/api.js";
import {tr as panelText} from "../quick-panel/strings.js";

// ── 状态 ──────────────────────────────────────────────

/** 当前便签 ID */
let stickyId = null;

/** 当前便签数据 */
let stickyNote = null;

/** 当前便签的 updated_at（Unix 秒），用于乐观并发校验（spec-backend §7.5）。
 *  每次成功保存后由后端返回新值更新；关闭时传给 close_sticky_note。
 *
 *  P0-1：revision 只允许单调递增——多个 mutation 的 IPC 响应可能乱序返回，
 *  用 max(newRev, stickyUpdatedAt) 防止迟到响应倒退 revision。 */
let stickyUpdatedAt = null;

/** 便签会话 generation（每次加载/复用时递增）。
 *  异步保存回流时校验，spare 窗口复用后旧便签的保存结果不得写入新便签。 */
let stickyGeneration = 0;

/** P0-1：便签 mutation 串行化队列。
 *  内容、几何、外观、可见性、置顶、关闭全部通过此队列执行，
 *  确保 IPC 响应严格按发起顺序处理，revision 不会被乱序响应倒退。
 *  close 也排在此前 mutation 之后，保证关闭前的写操作全部完成。 */
let mutationQueue = Promise.resolve();

/** P0-1：将一个 async 函数排入 mutation 队列串行执行。
 *  捕获 generation，回调中校验防止 spare 复用后旧结果写入新便签。
 *  @param {() => Promise<any>} fn — mutation 函数，返回值忽略
 *  @returns {Promise<any>} fn 的返回值（或 void） */
function enqueueMutation(fn) {
    const gen = stickyGeneration;
    const result = mutationQueue.then(() => fn(gen));
    // 无论成功失败，都把链推进；失败不阻断后续 mutation
    mutationQueue = result.catch(() => {
    });
    return result;
}

/** P0-1：单调递增更新 stickyUpdatedAt，防止乱序响应倒退 revision。 */
function applyRevision(newUpdatedAt) {
    if (newUpdatedAt != null && (stickyUpdatedAt == null || newUpdatedAt > stickyUpdatedAt)) {
        stickyUpdatedAt = newUpdatedAt;
    }
}

/** 防抖计时器与最新未确认写入的正文版本 */
let saveTimer = null;
let pendingContent = null;

/** 几何保存防抖计时器 */
let geometryTimer = null;

/** 防抖延迟（ms） */
const SAVE_DEBOUNCE_MS = 500;
const GEOMETRY_DEBOUNCE_MS = 300;

/** Tiptap IR 编辑器实例（null = 未初始化或降级 textarea 模式） */
let tiptapEditor = null;

/** 0.18.3 fix: 程序化设入内容时为 true，抑制 update 事件触发的防抖保存。
 *
 * 根因：Tiptap setContent(json, false) 的 emitUpdate=false 在 Markdown 扩展
 * parse→setContent 路径下仍可能触发 update 事件，导致 loadStickyData →
 * setContent → update → scheduleSave → 500ms 后保存 → emit
 * STICKY_CONTENT_CHANGED → 又触发 loadStickyData 的反馈循环。
 *
 * 通过 isLoading 标志在 setContent 期间屏蔽 scheduleSave，斩断循环。
 */
let isLoading = false;

// ── 0.18.3 fix: 预热窗口未初始化完即被借用的竞态防护 ──
//
// init() 前两个 await（ensureSpriteLoaded / applyThemeFromConfig）是异步 IPC，
// 后端可能在它们完成前就 eval __stickyReload。此时注册一个早期 stub，
// 暂存 pending id，init 完成后再处理。

/** init 是否完成（preheat 或 normal 路径都设为 true） */
let initReady = false;

/** init 完成前收到的 pending reload id */
let pendingStickyId = null;

/** 真正的 __stickyReload 实现（registerStickyReload 注册） */
let realStickyReload = null;

// ── DOM 引用 ──────────────────────────────────────────

const rootEl = document.getElementById("sticky-root");
const editorEl = document.getElementById("sticky-editor");
const fallbackEl = document.getElementById("sticky-fallback");
const textareaEl = document.getElementById("sticky-textarea");
const colorBtn = document.getElementById("btn-color");
const colorPalette = document.getElementById("color-palette");
const pinBtn = document.getElementById("btn-pin");
const moreBtn = document.getElementById("btn-more");
const moreMenu = document.getElementById("more-menu");
const moreCollapse = document.getElementById("more-collapse");
const moreOpenEditor = document.getElementById("more-open-editor");
const moreLocate = document.getElementById("more-locate");
const closeBtn = document.getElementById("btn-close");
const collapseBtn = document.getElementById("btn-collapse");
const confirmEl = document.getElementById("sticky-confirm");
const confirmText = document.getElementById("sticky-confirm-text");
const confirmOk = document.getElementById("sticky-confirm-ok");
const confirmCancel = document.getElementById("sticky-confirm-cancel");
const toolbarBtn = document.getElementById("btn-toolbar");
const mdToolbar = document.getElementById("md-toolbar");

// ── 初始化 ────────────────────────────────────────────

async function init() {
    // 0.18.3 fix: 立即注册早期 stub，在任何 await 之前。
    // 如果后端在 init 的异步步骤（ensureSpriteLoaded / applyThemeFromConfig）完成前
    // 就 eval __stickyReload，stub 会暂存 id，init 完成后处理。
    window.__stickyReload = function (id) {
        if (!initReady) {
            pendingStickyId = id;
            console.log("[sticky] __stickyReload 在 init 完成前被调用，已暂存:", id);
            return;
        }
        // init 完成后，交给真正的 registerStickyReload 注册的实现处理
        if (typeof realStickyReload === "function") {
            realStickyReload(id);
        }
    };

    // 主题 + 语言 + 图标
    await ensureSpriteLoaded();
    await applyThemeFromConfig();
    // 0.31.9：菜单与提示走 i18n。便签窗口此前没有应用语言，t() 与面板文案恒为中文。
    await applyI18nFromConfig();
    onLangChange(refreshLocalizedUi);

    // 0.18.3：预热模式——跳过完整初始化，等待 __stickyReload 唤醒
    const params = new URLSearchParams(window.location.search);
    const isPreheat = params.get("preheat") === "1";

    if (isPreheat) {
        // 预创建 Tiptap 编辑器（加载脚本 + 初始化），但不拉取便签数据
        initTiptapEditor();
        console.log("[sticky] 预热模式：Tiptap 已初始化，等待 __stickyReload 唤醒");
        window.__stickyPreheated = true;
        // 预热分支也注册 __stickyReload，否则后端 eval 调用时找不到函数
        registerStickyReload();

        // 0.18.3 fix: 标记 init 完成，处理可能在 await 期间收到的 pending reload
        initReady = true;
        if (pendingStickyId) {
            console.log("[sticky] 预热 init 完成，处理 pending reload:", pendingStickyId);
            const id = pendingStickyId;
            pendingStickyId = null;
            realStickyReload(id);
        }

        // 0.18.3 N+1: 通知后端 spare 已就绪，可被借用
        invoke("sticky_spare_ready").catch((e) => {
            const err = normalizeError(e);
            console.error(`[sticky] sticky_spare_ready 调用失败 [${err.code}]: ${err.message}`);
        });
        return;
    }

    // 从 URL 参数读取 sticky_id
    stickyId = params.get("id");

    if (!stickyId) {
        console.error("[sticky] 未提供 sticky_id");
        return;
    }

    // 初始化 Tiptap IR 编辑器（0.18.3）
    // 必须在 loadStickyData 之前，因为 loadStickyData 会 setContent
    initTiptapEditor();

    // 从后端拉取便签数据
    await loadStickyData();

    // 绑定事件
    bindEditing();
    bindColorPalette();
    bindToolbar();
    bindMoreMenu();
    bindWindowControls();
    // 宿主在页面加载前就把窗口摆好了；随后的 DPI 变更同样不是用户的位置
    markGeometryRestored();
    bindGeometryTracking();
    bindKeyboard();
    bindContextMenu();
    bindEditorLease();

    listenStickyEvents();

    // 注册窗口复用回调（正常路径也注册，与预热分支共享同一函数）
    registerStickyReload();

    // 0.18.3 fix: 标记 init 完成，处理可能在 await 期间收到的 pending reload
    initReady = true;
    if (pendingStickyId) {
        console.log("[sticky] 正常 init 完成，处理 pending reload:", pendingStickyId);
        const id = pendingStickyId;
        pendingStickyId = null;
        realStickyReload(id);
    }

    console.log("[sticky] init 完成");
}

/**
 * 便签相关的事件（正常 init 与预热首借两条路径各调用一次）。
 */
function listenStickyEvents() {
    // 内容变更：只在用户未在编辑时刷新，避免打断输入
    // 外部入口（内容编辑器 / Capability）的变更始终 reload；本窗口防抖写入才避开输入中刷新。
    listen(EVENTS.STICKY_CONTENT_CHANGED, (event) => {
        const payload = event.payload;
        if (payload && payload.stickyId === stickyId) {
            if (payload.source !== "sticky") {
                loadStickyData();
                return;
            }
            // sticky 来源：用户正在本窗口编辑时不 reload，避免反馈循环和光标跳动
            const activeEl = document.activeElement;
            const isEditing = tiptapEditor
                ? activeEl === editorEl || editorEl?.contains(activeEl)
                : activeEl === textareaEl;
            if (!isEditing) {
                loadStickyData();
            }
        }
    });

    // 外观变更：只刷新颜色，不 reload content
    listen(EVENTS.STICKY_APPEARANCE_CHANGED, (event) => {
        const payload = event.payload;
        if (payload && payload.stickyId === stickyId && payload.color) {
            applyColor(payload.color);
        }
    });

    // 便签被收起时桌面窗口同步隐藏。收起的入口（面板便签栏、收纳指令、
    // set_sticky_visibility 能力）都先让这里保存过正文，事件只负责收窗口。
    listen(EVENTS.STICKY_VISIBILITY_CHANGED, (event) => {
        const payload = event.payload;
        if (payload?.stickyId === stickyId && payload.visible === false) hideWindow();
    });

    // 设置里改了语言：重新应用文案
    listen(EVENTS.CONFIG_CHANGED, (event) => {
        if (!event.payload?.key || event.payload.key === "language") void applyI18nFromConfig();
    });
}

/** 收起这个窗口。隐藏失败只记日志：持久化状态由宿主负责，下次放出的窗口会重新显示。 */
function hideWindow() {
    const win = getCurrentWindow();
    if (win) win.hide().catch((e) => console.warn("[sticky] 隐藏窗口失败:", e));
}

// ── 0.23.1：编辑器租约——便签在独立编辑器中编辑期间进入只读 ──

/** 当前是否处于编辑租约（该便签正文由编辑器窗口负责） */
let editorLeaseActive = false;

/** 绑定编辑器会话事件（正常 init 与 preheat 首借两条路径各调用一次） */
function bindEditorLease() {
    listen(EVENTS.EDITOR_SESSION_CHANGED, (event) => {
        const payload = event.payload;
        if (!payload || !payload.stickyId || payload.stickyId !== stickyId) return;
        if (payload.kind === "bound") {
            enterEditorLease();
        } else if (payload.kind === "ended") {
            exitEditorLease();
        }
    });

    document.getElementById("sticky-lease-back")?.addEventListener("click", async () => {
        try {
            // 同源重复打开：后端激活现有编辑器窗口（不新建会话）
            await openContentEditor({
                title: t("sticky.editorTitle"),
                source: {kind: "sticky", stickyId},
            });
        } catch (e) {
            const err = normalizeError(e);
            console.warn(`[sticky] 返回编辑器失败 [${err.code}]: ${err.message}`);
        }
    });
}

/** 进入只读租约：编辑器不可写 + 显示横幅 */
function enterEditorLease() {
    if (editorLeaseActive) return;
    editorLeaseActive = true;
    if (tiptapEditor) tiptapEditor.setEditable(false);
    if (textareaEl) textareaEl.readOnly = true;
    document.getElementById("sticky-lease-banner")?.removeAttribute("hidden");
    console.log("[sticky] 编辑租约生效：只读");
}

/** 退出租约：恢复可编辑 */
function exitEditorLease() {
    if (!editorLeaseActive) return;
    editorLeaseActive = false;
    if (tiptapEditor) tiptapEditor.setEditable(true);
    if (textareaEl) textareaEl.readOnly = false;
    document.getElementById("sticky-lease-banner")?.setAttribute("hidden", "");
    console.log("[sticky] 编辑租约解除");
}

/**
 * 注册 __stickyReload 回调——预热和正常路径共享。
 * 预热分支也调用此函数，确保后端 eval 能找到 __stickyReload。
 */
function registerStickyReload() {
    // 真正的实现存入 realStickyReload，供早期 stub 转发
    realStickyReload = (id) => {
        // 宿主在调用这里之前已经把窗口摆到了新便签的几何上，那几次移动与缩放可能已经排了
        // 一次保存：先丢弃，再从现在开始留出稳定期。
        markGeometryRestored();

        // 窗口复用前先销毁旧编辑器实例，避免 DOM 争抢
        if (window.__stickyDestroyEditor) {
            window.__stickyDestroyEditor();
        }
        // 重新初始化 Tiptap（editorEl 已被 destroy 清理）
        initTiptapEditor();
        // 新便签不继承旧便签的编辑租约状态、开着的菜单与色板
        exitEditorLease();
        hideContextMenu();
        hideConfirm();
        moreMenu.hidden = true;
        colorPalette.hidden = true;

        // 0.18.3：首次从预热唤醒需绑定全部 DOM 事件；
        // recycled spare（非首次）只需重建 Tiptap 实例级监听
        const isFirstBorrow = window.__stickyPreheated;
        if (isFirstBorrow) {
            window.__stickyPreheated = false;
            bindColorPalette();
            bindToolbar();
            bindMoreMenu();
            bindWindowControls();
            bindGeometryTracking();
            bindKeyboard();
            bindContextMenu();

            listenStickyEvents();

            // bindEditing 单独调用（在 setContent 之前绑定 update 事件）
            bindEditing();
            bindEditorLease();
        } else {
            // 0.18.3：recycled spare — 编辑器已重建，需重新绑定 Tiptap 实例级事件
            bindEditing();
            // 重建 MD 工具栏（bindMdToolbar 闭包捕获旧 editor 引用，必须重建）
            if (mdToolbar) {
                mdToolbar.innerHTML = "";
                const toolbar = createMdToolbar("md-toolbar-inner");
                mdToolbar.appendChild(toolbar);
                bindMdToolbar(toolbar, tiptapEditor, {editorEl, autoHide: true, toggleBtn: toolbarBtn});
            }
            if (tiptapEditor) {
                tiptapEditor.on("selectionUpdate", () => updateToolbarStates(mdToolbar, tiptapEditor));
                tiptapEditor.on("transaction", () => updateToolbarStates(mdToolbar, tiptapEditor));
            }
        }

        stickyId = id;
        loadStickyData();
    };
}

/**
 * 从后端拉取便签数据并填充 UI。
 */
async function loadStickyData() {
    try {
        stickyNote = await getStickyNote(stickyId);
        if (!stickyNote) {
            console.error("[sticky] 便签不存在:", stickyId);
            return;
        }

        // 0.20.7：初始化 revision 和 generation（spec-backend §7.5）
        stickyUpdatedAt = stickyNote.updatedAt ?? null;
        stickyGeneration++;
        clearTimeout(saveTimer);
        saveTimer = null;
        pendingContent = null;

        // 填充编辑器
        setContent(stickyNote.content || "");

        // 应用颜色
        applyColor(stickyNote.color || "theme");

        // 应用置顶状态
        updatePinButton(stickyNote.alwaysOnTop);

        // 0.20.0：同步窗口标题（从内容派生）
        syncWindowTitle(stickyNote.content || "");

        // 聚焦编辑器
        focusEditor();
        // 收纳指令的可用性先取一次：「更多」菜单第一次打开就不必等宿主的答案。
        void refreshStashAvailability().then(syncStashEntries);
    } catch (e) {
        const err = normalizeError(e);
        console.error(`[sticky] 加载便签数据失败 [${err.code}]: ${err.message}`);
    }
}

/**
 * 0.20.0：从便签内容派生标题并设置到窗口。
 * 空内容时设置为"便签"（或 "Sticky"）。
 */
function syncWindowTitle(content) {
    const win = getCurrentWindow();
    if (!win) return;
    const isZh = document.documentElement?.lang?.startsWith("zh");
    const title = deriveTitle(content, isZh ? "zh" : "en");
    win.setTitle(title).catch((e) => {
        console.warn("[sticky] 设置窗口标题失败:", e);
    });
}

/**
 * 0.20.0：从便签内容派生标题（前端侧简化版，与后端 derive_sticky_title 同语义）。
 * 前端无法调 Rust 纯函数，此处实现一个等价的 JS 版本。
 */
function deriveTitle(content, locale) {
    // 取第一条非空行
    const lines = (content || "").split("\n");
    let firstLine = "";
    for (const line of lines) {
        const trimmed = line.trim();
        if (trimmed) {
            firstLine = trimmed;
            break;
        }
    }
    if (!firstLine) {
        return locale === "zh" ? "便签" : "Sticky";
    }
    // 剥离 Markdown 前缀和行内标记
    let cleaned = stripMarkdown(firstLine);
    // 截断到 48 字符
    cleaned = Array.from(cleaned).slice(0, 48).join("");
    return cleaned || (locale === "zh" ? "便签" : "Sticky");
}

/** 剥离 Markdown 标记 */
function stripMarkdown(s) {
    let r = s;
    // 标题前缀
    r = r.replace(/^#{1,6}\s*/, "");
    // 引用
    r = r.replace(/^>\s*/, "");
    // 任务列表
    r = r.replace(/^[-*+]\s*\[[ xX]\]\s*/, "");
    // 无序列表
    r = r.replace(/^[-*+]\s+/, "");
    // 有序列表
    r = r.replace(/^\d{1,3}[.)]\s+/, "");
    // 行内标记
    r = r.replace(/\*\*(.+?)\*\*/g, "$1");
    r = r.replace(/__(.+?)__/g, "$1");
    r = r.replace(/\*(.+?)\*/g, "$1");
    r = r.replace(/_(.+?)_/g, "$1");
    r = r.replace(/~~(.+?)~~/g, "$1");
    r = r.replace(/`(.+?)`/g, "$1");
    // 链接
    r = r.replace(/\[([^\]]*)\]\([^)]*\)/g, "$1");
    return r;
}

// ── Tiptap IR 编辑器初始化（0.18.3）──────────────────────────

/**
 * 初始化 Tiptap IR 编辑器。
 * 若 window.BlinkTiptap 不存在或初始化失败，降级为 textarea。
 */
function initTiptapEditor() {
    if (!window.BlinkTiptap) {
        console.warn("[sticky] BlinkTiptap 未加载，降级为 textarea");
        enableFallback();
        return;
    }

    try {
        const {Editor, StarterKit, Markdown, TaskList, TaskItem} = window.BlinkTiptap;
        tiptapEditor = new Editor({
            element: editorEl,
            extensions: [
                StarterKit,
                Markdown,
                TaskList,
                TaskItem,
            ],
            content: "",
            contentType: "markdown",
            editorProps: {
                attributes: {
                    class: "sticky-tiptap",
                    spellcheck: "false",
                },
                handlePaste: (view, event) => {
                    // 0.18.3：粘贴纯文本时走 Markdown 解析，使 - [ ] / **bold** 等语法实时生效
                    const text = event.clipboardData?.getData("text/plain");
                    if (!text || !tiptapEditor) return false;
                    try {
                        const json = tiptapEditor.markdown.parse(text);
                        tiptapEditor.commands.insertContent(json);
                        event.preventDefault();
                        return true;
                    } catch (e) {
                        console.warn("[sticky] paste markdown parse failed, fallback to default:", e);
                        return false;
                    }
                },
            },
        });
        console.log("[sticky] Tiptap IR 编辑器初始化成功");
    } catch (e) {
        console.error("[sticky] Tiptap 初始化失败，降级为 textarea:", e);
        tiptapEditor = null;
        enableFallback();
    }
}

/** 启用 textarea 降级模式 */
function enableFallback() {
    tiptapEditor = null;
    editorEl.hidden = true;
    if (fallbackEl) fallbackEl.hidden = false;
}

// ── 内容读写 ───────────────────────────────────────

/** 获取当前便签内容（markdown 文本） */
function getContent() {
    if (tiptapEditor) {
        return tiptapEditor.getMarkdown();
    }
    return textareaEl.value;
}

/** 设置便签内容（markdown 文本） */
function setContent(text) {
    if (tiptapEditor) {
        // 0.18.3 fix: isLoading 标志确保 setContent 期间不会触发防抖保存
        isLoading = true;
        try {
            // 通过 markdown.parse 将 markdown 文本转为 JSON，再 setContent
            const json = tiptapEditor.markdown.parse(text);
            tiptapEditor.commands.setContent(json, false);
        } catch (e) {
            console.error("[sticky] setContent 解析失败:", e);
            // 降级：直接设为纯文本 HTML
            tiptapEditor.commands.setContent(`<p>${escapeHtml(text)}</p>`, false);
        } finally {
            isLoading = false;
        }
    } else {
        textareaEl.value = text;
    }
}

/** 转义 HTML 特殊字符（降级路径用） */
function escapeHtml(s) {
    return s
        .replace(/&/g, "&amp;")
        .replace(/</g, "&lt;")
        .replace(/>/g, "&gt;");
}

/** 聚焦当前编辑器（Tiptap 或 textarea） */
function focusEditor() {
    if (tiptapEditor) {
        tiptapEditor.commands.focus();
    } else {
        textareaEl.focus();
    }
}

// ── 编辑与自动保存 ────────────────────────────────────

function bindEditing() {
    if (tiptapEditor) {
        // Tiptap 的 update 事件替代 textarea 的 input 事件
        tiptapEditor.on("update", () => {
            scheduleSave();
        });
    } else {
        textareaEl.addEventListener("input", () => {
            scheduleSave();
        });
    }
}

/** 安排防抖保存 */
function scheduleSave() {
    // 0.18.3 fix: 程序化设入内容时跳过，避免反馈循环
    if (isLoading) return;
    // 0.23.1：编辑租约期间该便签由编辑器负责保存，本窗口不再写库
    if (editorLeaseActive) return;
    pendingContent = Symbol();
    if (saveTimer) clearTimeout(saveTimer);
    saveTimer = setTimeout(() => {
        saveTimer = null;
        saveContent();
    }, SAVE_DEBOUNCE_MS);
}

/** 立即保存内容 */
async function saveContent() {
    if (!stickyId || editorLeaseActive) return false;
    const id = stickyId;
    const hadPending = pendingContent !== null;
    return enqueueMutation(async (gen) => {
        if (gen !== stickyGeneration || id !== stickyId || editorLeaseActive) return false;
        if (hadPending && pendingContent === null) return true;
        const pending = pendingContent;
        try {
            const content = getContent();
            const newUpdatedAt = await updateStickyContent(id, content, stickyUpdatedAt);
            if (gen !== stickyGeneration) {
                console.debug("[sticky] saveContent 回流时 generation 已变，丢弃结果");
                return false;
            }
            // P0-1：单调递增，防止乱序响应倒退 revision
            applyRevision(newUpdatedAt);
            if (pendingContent === pending) pendingContent = null;
            // 0.20.0：内容保存后同步窗口标题（从派生标题跟随内容变化）
            syncWindowTitle(content);
            return true;
        } catch (e) {
            // generation 变化后不再处理错误（窗口已复用）
            if (gen !== stickyGeneration) return false;
            const err = normalizeError(e);
            console.error(`[sticky] 保存内容失败 [${err.code}]: ${err.message}`);
            // 冲突时不动 stickyUpdatedAt——用户下次保存会再次冲突
            // 提示错误但不覆盖编辑器内容
            if (err.code === "conflict") {
                showError(panelText("noteChangedConflict"));
            } else showError(panelText("noteSaveFailed"));
            return false;
        }
    });
}

/** 强制 flush（失焦/隐藏前调用） */
async function flushSave() {
    clearTimeout(saveTimer);
    saveTimer = null;
    return pendingContent === null || (await saveContent() && pendingContent === null);
}

// ── 颜色面板 ──────────────────────────────────────────

function bindColorPalette() {
    // 切换面板显示
    colorBtn.addEventListener("click", (e) => {
        e.stopPropagation();
        moreMenu.hidden = true;
        colorPalette.hidden = !colorPalette.hidden;
    });

    // 选择颜色
    colorPalette.querySelectorAll(".color-swatch").forEach((swatch) => {
        swatch.addEventListener("click", async () => {
            const color = swatch.dataset.color;
            colorPalette.hidden = true;
            applyColor(color);
            enqueueMutation(async (gen) => {
                try {
                    const newUpdatedAt = await updateStickyAppearance(stickyId, color);
                    if (gen !== stickyGeneration) return;
                    applyRevision(newUpdatedAt);
                } catch (e) {
                    if (gen !== stickyGeneration) return;
                    const err = normalizeError(e);
                    console.error(`[sticky] 更新颜色失败 [${err.code}]: ${err.message}`);
                }
            });
        });
    });

    // 点击外部关闭面板
    document.addEventListener("click", () => {
        colorPalette.hidden = true;
        moreMenu.hidden = true;
    });
}

/** 应用颜色 class + 更新色板选中态 */
function applyColor(color) {
    rootEl.className = "sticky-root";
    rootEl.classList.add(`color-${color}`);
    // 更新色板选中指示
    colorPalette.querySelectorAll(".color-swatch").forEach((swatch) => {
        swatch.classList.toggle("selected", swatch.dataset.color === color);
    });
}

// ── MD 工具栏（0.18.3）──────────────────────────────────

function bindToolbar() {
    // 切换工具栏显示
    toolbarBtn.addEventListener("click", (e) => {
        e.stopPropagation();
        colorPalette.hidden = true;
        moreMenu.hidden = true;
        mdToolbar.hidden = !mdToolbar.hidden;
        // 工具栏激活态
        toolbarBtn.classList.toggle("active", !mdToolbar.hidden);
    });

    // 0.18.3：工具栏按钮事件 + autoHide 逻辑由共享模块 bindMdToolbar 处理
    bindMdToolbar(mdToolbar, tiptapEditor, {
        editorEl,
        autoHide: true,
        toggleBtn: toolbarBtn,
    });

    // 编辑器更新时刷新工具栏按钮激活态
    if (tiptapEditor) {
        tiptapEditor.on("selectionUpdate", () => updateToolbarStates(mdToolbar, tiptapEditor));
        tiptapEditor.on("transaction", () => updateToolbarStates(mdToolbar, tiptapEditor));
    }

    // Ctrl+滚轮缩放字体 + Ctrl+中键还原
    bindFontZoom();
}

// ── Ctrl+滚轮缩放字体（0.18.3）─────────────────────────

/** 当前字体缩放倍率（1.0 = 默认） */
let fontScale = 1.0;
const FONT_SCALE_MIN = 0.7;
const FONT_SCALE_MAX = 2.0;
const FONT_SCALE_STEP = 0.1;

function bindFontZoom() {
    editorEl.addEventListener("wheel", (e) => {
        if (!e.ctrlKey) return;
        e.preventDefault();
        if (e.deltaY < 0) {
            fontScale = Math.min(FONT_SCALE_MAX, fontScale + FONT_SCALE_STEP);
        } else {
            fontScale = Math.max(FONT_SCALE_MIN, fontScale - FONT_SCALE_STEP);
        }
        applyFontScale();
    });

    // Ctrl+中键还原
    editorEl.addEventListener("auxclick", (e) => {
        if (e.button === 1 && e.ctrlKey) {
            e.preventDefault();
            fontScale = 1.0;
            applyFontScale();
        }
    });
}

function applyFontScale() {
    const pm = editorEl.querySelector(".ProseMirror");
    if (pm) {
        pm.style.fontSize = `calc(var(--text-sm) * ${fontScale})`;
    }
}

// ── 更多菜单 ──────────────────────────────────────────

function bindMoreMenu() {
    moreBtn.addEventListener("click", (e) => {
        e.stopPropagation();
        colorPalette.hidden = true;
        moreMenu.hidden = !moreMenu.hidden;
        // 收起指令随 Chord 开关变化：每次打开菜单现查，关着就不出现这一项。
        if (!moreMenu.hidden) {
            moreCollapse.hidden = true;
            void refreshStashAvailability().then(available => {
                if (available !== null && !moreMenu.hidden) syncStashEntries();
            });
        }
    });

    // 顶部「更多」与右键菜单是同一组入口（0.31.11）：收起到便签栏、在编辑器中
    // 打开、在便签栏定位。
    moreCollapse.addEventListener("click", () => void stashFromMenu());
    moreOpenEditor.addEventListener("click", () => void openInEditor());
    moreLocate.addEventListener("click", () => void locateInNotes());
}

/** 语言切换后刷新由 JS 写入的文案（静态 data-i18n 文案由 i18n 模块负责）。 */
function refreshLocalizedUi() {
    moreCollapse.textContent = panelText("collapseNote");
    moreOpenEditor.textContent = panelText("openNoteEditor");
    moreLocate.textContent = panelText("locateNote");
    confirmOk.textContent = panelText("removeNoteAction");
    confirmCancel.textContent = panelText("cancel");
    syncWindowTitle(getContent());
}

/** 在独立编辑器中打开这条便签（顶部「更多」与右键菜单同一入口）。 */
async function openInEditor() {
    hideContextMenu();
    moreMenu.hidden = true;
    if (!await flushSave()) return;
    try {
        // 0.23.1：结构化来源；正文与 revision 由后端从 DB 读取
        await openContentEditor({
            title: t("sticky.editorTitle"),
            source: {kind: "sticky", stickyId},
        });
    } catch (e) {
        const err = normalizeError(e);
        // 0.23.1：编辑器已有异源任务——可见提示，正文不覆盖
        showError(err.code === "editor_busy" ? t("editor.busy") : (errorMessage(err) || panelText("noteActionFailed")));
    }
}

/** 在工作台便签栏定位这条便签（0.31.11，原「便签管理」；顶部「更多」与右键菜单同一入口）。 */
async function locateInNotes() {
    hideContextMenu();
    moreMenu.hidden = true;
    try {
        await openStickyManager(stickyId);
    } catch (e) {
        const err = normalizeError(e);
        console.error(`[sticky] 在便签栏定位失败 [${err.code}]: ${err.message}`);
        showError(errorMessage(err) || panelText("noteActionFailed"));
    }
}

// ── 收起到便签栏（0.31.9 收纳；0.31.11 沿用同一条宿主提交路径）────────

/** 「收起到便签栏」此刻是否可用：Chord 总开关与工作台条目都开着才有。
 *  菜单里的收起项沿这个门禁；标题栏的收起按钮与 Esc 不受它约束。 */
let stashAllowed = false;
let stashRequest = 0;

/**
 * 向宿主现查收纳指令是否可用，每次打开菜单都问——开关在菜单关着的时候变了，
 * 下次打开就是新的。窗口已经换给别的便签时，迟到的答案作废。
 * @returns {Promise<boolean|null>} null 表示请求已过期
 */
function refreshStashAvailability() {
    const id = stickyId;
    const generation = stickyGeneration;
    const request = ++stashRequest;
    stashAllowed = false;
    if (!id) return Promise.resolve(false);
    return quickPanelDesktopNote(id, {kind: "status"})
        .catch(() => null)
        .then(status => {
            if (request !== stashRequest || generation !== stickyGeneration || id !== stickyId) return null;
            stashAllowed = status?.stashable === true;
            return stashAllowed;
        });
}

/** 把最近一次的答案落到「更多」菜单上；右键菜单在创建时读的是同一个值。 */
function syncStashEntries() {
    moreCollapse.hidden = !stashAllowed;
    moreCollapse.disabled = panelHideBusy;
}

/**
 * 菜单里的「收起到便签栏」：顶部「更多」与右键菜单共用。可用性在菜单打开时
 * 问过宿主，这里不再问——宿主执行时会复核 Chord 开关和窗口身份，开关已经关了
 * 就回 `note_stash_unavailable`，照此提示。
 */
async function stashFromMenu(noteId = stickyId) {
    hideContextMenu();
    moreMenu.hidden = true;
    hideConfirm();
    if (!noteId || panelHideBusy) return;
    await stashInQuickPanel(noteId);
}

// ── 窗口控制 ──────────────────────────────────────────

function bindWindowControls() {
    // 收起到便签栏（0.31.11）：与 Esc、窗口关闭是同一条「保存并收起」路径。
    // 常驻入口：Chord 关闭时标题栏仍提供收起。
    collapseBtn.addEventListener("click", () => void closeSticky());

    // × = 关闭并移除（0.31.11）：空白正文交给宿主判定丢弃或移除。
    closeBtn.addEventListener("click", () => void removeSticky());

    bindConfirm();

    // 置顶切换
    pinBtn.addEventListener("click", async () => {
        const newState = !pinBtn.classList.contains("active");
        updatePinButton(newState);
        enqueueMutation(async (gen) => {
            try {
                const newUpdatedAt = await setStickyAlwaysOnTop(stickyId, newState);
                if (gen !== stickyGeneration) return;
                applyRevision(newUpdatedAt);
                const win = getCurrentWindow();
                if (win) win.setAlwaysOnTop(newState);
            } catch (e) {
                if (gen !== stickyGeneration) return;
                const err = normalizeError(e);
                console.error(`[sticky] 切换置顶失败 [${err.code}]: ${err.message}`);
                updatePinButton(!newState);
            }
        });
    });
}

/** 更新置顶按钮状态 */
function updatePinButton(active) {
    if (active) {
        pinBtn.classList.add("active");
    } else {
        pinBtn.classList.remove("active");
    }
}

// ── 键盘快捷键（0.16.11）──────────────────────────────

function bindKeyboard() {
    document.addEventListener("keydown", (e) => {
        // ESC：有菜单开着先关菜单；没有菜单才关闭便签窗口（保存并收起）
        if (e.key === "Escape") {
            e.preventDefault();
            if (hidePopups()) return;
            void closeSticky();
        }
    });
}

/** 正在进行的关闭：标题栏收起、`Esc` 与窗口关闭共用同一次。 */
let closeInFlight = null;

/**
 * 关闭便签窗口：保存最后一版正文并收起（0.31.9）。
 *
 * 标题栏收起、`Esc` 与窗口关闭（Alt+F4 / 任务栏）共用。窗口把最后一版正文和它手里的
 * revision 交给 `close_sticky_note`，后端在一次提交里校验 revision、保存并收起；
 * 本次新建且从未写过正文的空白草稿直接丢弃。编辑器持有编辑租约时窗口只读，
 * 宿主只收起不保存。成功后窗口收起（草稿被丢弃时窗口随之释放）；失败时窗口
 * 与内容都不动，并提示原因。
 *
 * 0.20.7：revision 做乐观并发校验，防止旧窗口无条件丢弃已被其他入口改写的便签
 * （spec-backend §7.5）。
 *
 * P0-1：close 排在 mutation 队列尾部，等此前发起的 saveContent / saveGeometry
 * 全部完成；revision 与正文到轮到它时才读，用的就是那些写入之后的值。
 *
 * @returns {Promise<"success"|"conflict"|"error"|"stale">}
 */
function closeSticky() {
    if (removeInFlight) {
        hideConfirm();
        const id = stickyId;
        return removeInFlight.then(() => id && id === stickyId ? closeSticky() : "stale");
    }
    if (!closeInFlight) {
        closeInFlight = closeStickyOnce().finally(() => {
            closeInFlight = null;
        });
    }
    return closeInFlight;
}

async function closeStickyOnce() {
    const id = stickyId;
    if (!id) {
        // 没有便签要保存（预热态，或空白草稿刚被丢弃）：只把窗口收起来。
        hideWindow();
        return "success";
    }
    // 防抖里的内容与位置都由这次关闭带走：定时器清掉，位置先入队。
    clearTimeout(saveTimer);
    saveTimer = null;
    clearTimeout(geometryTimer);
    geometryTimer = null;
    void saveGeometry();
    // 读走正文之前锁住编辑区：这之后的输入没有机会赶在窗口收起前落盘。
    const surface = tiptapEditor?.view.dom ?? textareaEl;
    if (surface) surface.inert = true;
    let outcome;
    try {
        outcome = await enqueueMutation(async (gen) => {
            if (gen !== stickyGeneration || id !== stickyId) return "stale";
            const expectedRev = stickyUpdatedAt;
            if (expectedRev == null) {
                showError(panelText("noteNotReady"));
                return "error";
            }
            const content = getContent();
            try {
                const result = await closeStickyNote(id, content, expectedRev);
                if (gen !== stickyGeneration) return "stale";
                if (result?.kind === "discarded") {
                    console.log("[sticky] 便签已关闭（空白草稿已丢弃）");
                    retireWindow();
                } else {
                    console.log("[sticky] 便签已关闭（已保存并收起）");
                    applyRevision(result?.updatedAt);
                    pendingContent = null;
                }
                return "success";
            } catch (e) {
                if (gen !== stickyGeneration) return "stale";
                // 失败：窗口与内容都不动，把原因告诉用户。
                const err = normalizeError(e);
                const savedRevision = err.detail?.updatedAt;
                if (err.code === "note_hide_failed" && Number.isSafeInteger(savedRevision)) {
                    applyRevision(savedRevision);
                    pendingContent = null;
                }
                console.error(`[sticky] 关闭便签失败 [${err.code}]: ${err.message}`);
                const text = hostErrorText(e);
                if (text) showError(text);
                return err.code === "conflict" ? "conflict" : "error";
            }
        });
    } finally {
        if (surface) surface.inert = false;
    }
    if (outcome !== "success" && outcome !== "stale" && pendingContent !== null && saveTimer === null) {
        scheduleSave();
    }
    // 编辑区被锁过一下，焦点掉了：便签还留在这个窗口里的话把它还回去。
    if (outcome !== "success" && outcome !== "stale" && stickyId === id) focusEditor();
    return outcome;
}

/**
 * 便签已被丢弃：窗口从现在起不代表任何便签，宿主稍后会释放它。
 * 迟到的保存与几何写入都因为没有 stickyId 而不再发出。
 */
function retireWindow() {
    stickyGeneration++;
    stickyId = null;
    stickyNote = null;
    stickyUpdatedAt = null;
    pendingContent = null;
    exitEditorLease();
    hideContextMenu();
    hideConfirm();
    hideWindow();
}

// ── 永久移除（0.31.11）────────────────────────────────

/** 正在进行的移除：× 的重复点击共用同一次。 */
let removeInFlight = null;

/**
 * 关闭并移除这条便签（×）。
 *
 * 有正文先确认——提示当前摘要与后果；空白正文由宿主判定丢弃或移除。
 * 宿主以确认时的便签 ID 和 revision 执行：
 * 桌面正文刚保存落库、或编辑器仍持有租约时回 `needs_reconfirm`（带最新
 * revision 与摘要），按最新状态重新确认后再来；版本已被别的入口改写按冲突
 * 报错。空白草稿由宿主直接丢弃。成功后便签不再存在：窗口退役，释放由宿主
 * 负责。
 */
function removeSticky() {
    if (closeInFlight || panelHideBusy) return;
    if (!removeInFlight) {
        const task = removeStickyOnce().finally(() => {
            if (removeInFlight === task) removeInFlight = null;
        });
        removeInFlight = task;
    }
    return removeInFlight;
}

async function removeStickyOnce() {
    const id = stickyId;
    const generation = stickyGeneration;
    const current = () => stickyId === id && stickyGeneration === generation;
    if (!id) {
        // 没有便签可移除（预热态，或上一条刚被移除）：只把窗口收起来。
        hideWindow();
        return;
    }
    hidePopups();
    // 移除期间锁住编辑区：这之后的输入没有机会赶在结果之前落盘。
    const surface = tiptapEditor?.view.dom ?? textareaEl;
    if (surface) surface.inert = true;
    try {
        const content = getContent();
        if (content.trim()) {
            const summary = deriveTitle(content, document.documentElement?.lang?.startsWith("zh") ? "zh" : "en");
            if (!await confirmRemoval(summary, "removeNoteConfirm")) return;
        }
        if (!current() || !await flushSave()) return;
        await mutationQueue;
        let revision = stickyUpdatedAt;
        let reconfirmed = false;
        for (;;) {
            if (!current()) return;
            let outcome;
            try {
                outcome = await removeStickyNote(id, revision, reconfirmed);
            } catch (e) {
                if (!current()) return;
                const err = normalizeError(e);
                console.error(`[sticky] 移除便签失败 [${err.code}]: ${err.message}`);
                const text = hostErrorText(e);
                if (text) showError(text);
                return;
            }
            if (!current()) return;
            if (outcome?.kind === "needs_reconfirm") {
                if (!await confirmRemoval(outcome.summary, "removeNoteReconfirm")) return;
                revision = outcome.revision;
                reconfirmed = true;
                continue;
            }
            console.log("[sticky] 便签已永久移除");
            retireWindow();
            return;
        }
    } finally {
        if (surface) surface.inert = false;
        if (current()) focusEditor();
    }
}

/** 永久移除确认：显示摘要与后果。确认返回 true；取消、Esc 与点背板返回 false。 */
function confirmRemoval(summary, key) {
    return new Promise(resolve => {
        confirmResolve = resolve;
        confirmEl.ariaLabel = panelText("removeNote");
        confirmText.textContent = panelText(key, {summary: summary || panelText("blankNote")});
        confirmEl.showModal();
        confirmCancel.focus();
    });
}

let confirmResolve = null;

function hideConfirm() {
    if (!confirmEl.open) return;
    confirmEl.close();
    const resolve = confirmResolve;
    confirmResolve = null;
    resolve?.(false);
}

function bindConfirm() {
    confirmOk.textContent = panelText("removeNoteAction");
    confirmCancel.textContent = panelText("cancel");
    confirmOk.addEventListener("click", () => {
        confirmEl.close();
        const resolve = confirmResolve;
        confirmResolve = null;
        resolve?.(true);
    });
    confirmCancel.addEventListener("click", hideConfirm);
    confirmEl.addEventListener("cancel", event => {
        event.preventDefault();
        hideConfirm();
    });
    // 点在背板上取消；点在卡片内不动。
    confirmEl.addEventListener("click", (e) => {
        if (e.target === confirmEl) hideConfirm();
    });
}

/** 便签宿主的稳定错误码 → 面板文案 key。 */
const NOTE_HOST_TEXT = {
    note_save_failed: "noteSaveFailed",
    note_hide_failed: "noteHideFailed",
    note_show_failed: "noteShowFailed",
    note_stash_unavailable: "noteStashUnavailable",
    conflict: "noteChangedConflict",
    not_found: "noteNotFound",
};

/** 请求已经过期的错误码：这条便签不再由本窗口负责，没有可提示的事。 */
const NOTE_HOST_SILENT = new Set(["old_session", "wrong_window"]);

/**
 * 便签宿主的错误码：便签栏与桌面指令命令回的是字符串错误，取其文本；
 * 走 CommandError 的命令回结构化错误，取 code。
 */
function hostErrorCode(error) {
    const err = normalizeError(error);
    return err.code === "unknown_error" ? err.message : err.code;
}

/**
 * 便签宿主报错时的提示；`null` 表示这条请求已经过期，不用提示。
 * 稳定错误码各有说法，其余结构化错误带着可行动的说明，照原样给出。
 *
 * 宿主的错误以字符串到达（命令回 `Result<_, String>`），取其文本；本窗口自己抛的
 * 也用同一个形状。
 */
function hostErrorText(error) {
    const err = normalizeError(error);
    const code = hostErrorCode(error);
    if (NOTE_HOST_SILENT.has(code)) return null;
    if (NOTE_HOST_TEXT[code]) return panelText(NOTE_HOST_TEXT[code]);
    return err.code === "unknown_error" ? panelText("noteActionFailed")
        : (errorMessage(err) || panelText("noteActionFailed"));
}

/**
 * 显示错误反馈（便签窗口内）。
 * 复用右键菜单区域的临时提示，避免引入额外的 DOM 结构。
 */
let stickyErrorTimer = 0;

function showError(message) {
    // 简单方案：在 closeBtn 旁边显示临时提示，3 秒后消失
    let errEl = document.getElementById("sticky-error-hint");
    if (!errEl) {
        errEl = document.createElement("div");
        errEl.id = "sticky-error-hint";
        errEl.className = "sticky-error-hint";
        rootEl.appendChild(errEl);
    }
    errEl.textContent = message;
    errEl.hidden = false;
    // 取消上一次的计时器，防止旧计时器提前隐藏新错误
    clearTimeout(stickyErrorTimer);
    stickyErrorTimer = setTimeout(() => {
        if (errEl) errEl.hidden = true;
        stickyErrorTimer = 0;
    }, 3000);
}

// ── 窗口几何追踪与持久化 ──────────────────────────────

/**
 * 0.31.15：到这个时刻为止，窗口的移动与缩放不算用户做的，由事件触发的几何保存不落库。
 *
 * 便签装载或被重新装载时，宿主刚把窗口摆回库里的几何，随后还可能有迟到的 DPI 变更改写
 * 尺寸；显示器没接回来时，宿主还会把便签钳到最近的屏。这些都不是用户的位置，写回库就把
 * 一次性的偏移固化了。主动保存（收起、收纳、关闭、退出前 flush）不受它影响。
 */
let geometrySettleUntil = 0;

/**
 * 装载后留给宿主摆放与 DPI 变更的时间（ms）。
 * 新便签出现在鼠标处就是为了马上拖走，所以不宜长。
 */
const GEOMETRY_SETTLE_MS = 500;

/** 便签装载或重新装载时调用：丢弃装载前挂着的保存，重新开始计。 */
function markGeometryRestored() {
    if (geometryTimer) clearTimeout(geometryTimer);
    geometryTimer = null;
    geometrySettleUntil = performance.now() + GEOMETRY_SETTLE_MS;
}

function bindGeometryTracking() {
    const win = getCurrentWindow();
    if (!win) return;

    // 监听窗口移动/缩放（Tauri 的 onMoved / onResized）
    if (win.onResized) {
        win.onResized(() => scheduleGeometrySave());
    }
    if (win.onMoved) {
        win.onMoved(() => scheduleGeometrySave());
    }
}

/** 安排几何保存防抖；装载后的稳定期内不安排 */
function scheduleGeometrySave() {
    if (performance.now() < geometrySettleUntil) return;
    if (geometryTimer) clearTimeout(geometryTimer);
    geometryTimer = setTimeout(() => {
        saveGeometry();
    }, GEOMETRY_DEBOUNCE_MS);
}

/** 保存窗口几何 */
async function saveGeometry() {
    if (!stickyId) return;
    const win = getCurrentWindow();
    if (!win) return;
    return enqueueMutation(async (gen) => {
        try {
            const pos = await win.outerPosition();
            const size = await win.outerSize();
            const newUpdatedAt = await updateStickyGeometry(
                stickyId,
                pos.x,
                pos.y,
                size.width,
                size.height,
            );
            if (gen !== stickyGeneration) return;
            applyRevision(newUpdatedAt);
        } catch (e) {
            if (gen !== stickyGeneration) return;
            const err = normalizeError(e);
            console.error(`[sticky] 保存几何失败 [${err.code}]: ${err.message}`);
        }
    });
}

// ── 右键菜单（0.17.7）──────────────────────────────

/** 当前右键菜单元素（null = 未显示） */
let contextMenuEl = null;

function bindContextMenu() {
    // 屏蔽原生右键菜单
    document.addEventListener("contextmenu", (e) => {
        e.preventDefault();
        showContextMenu(e.clientX, e.clientY);
    });

    // 点击外部 / ESC 关闭右键菜单
    document.addEventListener("click", (e) => {
        if (contextMenuEl && !contextMenuEl.contains(e.target)) {
            hideContextMenu();
        }
    });
    void listen(EVENTS.QUICK_PANEL_NOTE_HIDE, ({payload}) => {
        if (payload?.id === stickyId) void stashInQuickPanel(payload.id, payload.request, payload.saveOnly);
    }, {target: getCurrentWindow()?.label});
}

let panelHideBusy = false;

/**
 * 收进快捷面板：保存这里的最后一版正文，再请宿主收起（0.31.9）。
 *
 * `request` 为空是桌面便签自己的收纳指令：带着保存后的 revision 请求提交。不为空是
 * 面板便签栏的收起请求：保存的结果经回复命令交回，宿主据此提交。两条路最后落到
 * 宿主的同一次提交。保存不了就不提交——便签留在桌面上，内容不动。
 */
async function stashInQuickPanel(id, request = null, saveOnly = false) {
    const decline = () => (request === null ? null : quickPanelDesktopNote(id, {kind: "hide_reply", request, revision: null}).catch(() => {}));
    if (panelHideBusy || removeInFlight || closeInFlight || id !== stickyId) {
        await decline();
        return;
    }
    panelHideBusy = true;
    syncStashEntries();
    const generation = stickyGeneration;
    const surface = tiptapEditor?.view.dom ?? textareaEl;
    if (surface) surface.inert = true;
    clearTimeout(saveTimer);
    saveTimer = null;
    // 窗口此刻的位置也一并存下：之后放出回到的是这里，而不是上一次防抖落盘的地方。
    if (!saveOnly) {
        clearTimeout(geometryTimer);
        geometryTimer = null;
        void saveGeometry();
    }
    try {
        await enqueueMutation(async gen => {
            if (gen !== stickyGeneration || id !== stickyId) return;
            let revision = null;
            try {
                // 读不到便签就保存不了：按保存失败说。
                const note = await getStickyNote(id).catch(() => null);
                if (gen !== stickyGeneration || !note) throw "note_save_failed";
                const content = getContent();
                const pending = pendingContent;
                const sameContent = note.content === content;
                revision = editorLeaseActive || sameContent || (saveOnly && pending === null)
                    ? note.updatedAt
                    : await updateStickyContent(id, content, stickyUpdatedAt);
                if (gen !== stickyGeneration) return;
                if (!saveOnly || !editorLeaseActive && (pending !== null || sameContent)) applyRevision(revision);
                if (!editorLeaseActive && pendingContent === pending) pendingContent = null;
                syncWindowTitle(content);
            } catch (error) {
                await decline();
                if (gen === stickyGeneration) throw error;
                return;
            }
            const action = request === null ? {kind: "stash", revision} : {kind: "hide_reply", request, revision};
            const result = await quickPanelDesktopNote(id, action);
            if (!saveOnly && gen === stickyGeneration) applyRevision(result.revision);
        });
    } catch (error) {
        if (generation !== stickyGeneration) return;
        if (pendingContent !== null && saveTimer === null) scheduleSave();
        const text = hostErrorText(error);
        if (text) showError(text);
    } finally {
        panelHideBusy = false;
        if (surface) surface.inert = false;
        syncStashEntries();
    }
}

/** 关掉开着的菜单、色板与移除确认；有一个开着就返回 true。确认被关掉即取消。 */
function hidePopups() {
    const confirmOpen = confirmEl.open;
    if (confirmOpen) hideConfirm();
    const open = confirmOpen || !moreMenu.hidden || !colorPalette.hidden || contextMenuEl !== null;
    moreMenu.hidden = true;
    colorPalette.hidden = true;
    hideContextMenu();
    return open;
}

/** 右键菜单打开时的位置：收纳指令的答案到达后菜单可能变高，要按原位置重新贴边。 */
let contextMenuAt = {x: 0, y: 0};

function showContextMenu(x, y) {
    hideContextMenu();
    contextMenuAt = {x, y};

    const menu = document.createElement("div");
    menu.className = "sticky-context-menu";

    // 与顶部「更多」共用同一组菜单项、顺序与执行映射（0.31.11）：
    // 收起到便签栏 → 在编辑器中打开 → 分隔 → 在便签栏定位。改色用标题栏既有入口。
    const noteId = stickyId;
    const collapse = contextItem(panelText("collapseNote"), () => void stashFromMenu(noteId));
    collapse.hidden = true;
    collapse.disabled = panelHideBusy;
    menu.append(
        collapse,
        contextItem(panelText("openNoteEditor"), () => void openInEditor()),
        makeSeparator(),
        contextItem(panelText("locateNote"), () => void locateInNotes()),
    );

    rootEl.appendChild(menu);
    placeContextMenu(menu);
    contextMenuEl = menu;
    // 收起项沿用现有 Chord 门禁：本次门禁返回后展示，避免显示开关切换前或
    // 上一张便签的答案。
    void refreshStashAvailability().then(available => {
        if (available === null || contextMenuEl !== menu) return;
        collapse.hidden = !available;
        placeContextMenu(menu);
    });
}

/** 把右键菜单放在打开它的位置，越出便签窗口时挪回窗口内。 */
function placeContextMenu(menu) {
    const menuRect = menu.getBoundingClientRect();
    const winRect = rootEl.getBoundingClientRect();
    const mx = Math.min(contextMenuAt.x, winRect.width - menuRect.width - 2);
    const my = Math.min(contextMenuAt.y, winRect.height - menuRect.height - 2);
    menu.style.left = `${Math.max(0, mx)}px`;
    menu.style.top = `${Math.max(0, my)}px`;
}

function contextItem(text, run) {
    const item = document.createElement("button");
    item.className = "ctx-item";
    item.textContent = text;
    item.addEventListener("click", run);
    return item;
}

function hideContextMenu() {
    if (contextMenuEl) {
        contextMenuEl.remove();
        contextMenuEl = null;
    }
}

function makeSeparator() {
    const sep = document.createElement("div");
    sep.className = "ctx-separator";
    return sep;
}


// ── 退出前 flush（0.16.11）────────────────────────────

/**
 * 后端 CloseRequested（Alt+F4 / 任务栏关闭）调用的前端入口，与标题栏收起、`Esc` 是同一条路径：
 * 保留请求时的便签 ID，预热窗口复用后的旧请求直接丢弃。
 */
window.__stickyRequestClose = function (id) {
    if (id === stickyId) return closeSticky();
};

/**
 * 应用退出时后端 eval 调用此函数，立即保存未写入的内容和几何。
 * 防抖计时器内的内容最多 500ms 未保存，退出时强制 flush。
 *
 * P0-1：flush 也走 mutation 队列，确保内容保存和几何保存串行化。
 */
window.__stickyFlush = async function () {
    // 清除防抖计时器，直接保存
    if (saveTimer) {
        clearTimeout(saveTimer);
        saveTimer = null;
    }
    if (geometryTimer) {
        clearTimeout(geometryTimer);
        geometryTimer = null;
    }
    // flush 也走队列，确保内容保存和几何保存串行化
    await Promise.allSettled([saveContent(), saveGeometry()]);
    // 等待队列中所有 mutation 完成
    await mutationQueue.catch(() => {
    });
};

// ── Tiptap 编辑器销毁（窗口复用前清理）────────────────────

/**
 * 窗口复用（__stickyReload）前先销毁旧编辑器实例，
 * 避免多个 ProseMirror 实例争抢同一 DOM 节点。
 */
window.__stickyDestroyEditor = function () {
    if (tiptapEditor) {
        try {
            tiptapEditor.destroy();
        } catch (e) {
            console.error("[sticky] destroy editor failed:", e);
        }
        tiptapEditor = null;
    }
};

/**
 * 0.18.3 N+1：spare 回收时后端 eval 调用此函数，重置到预热态。
 * 销毁编辑器、清除计时器、重置 stickyId，然后通知后端已就绪。
 * initReady 保持 true——realStickyReload 已注册，下次 __stickyReload 可直接执行。
 *
 * 0.20.0：回收时重置窗口标题，防止下一张便签继承旧标题。
 */
window.__stickyReset = function () {
    if (window.__stickyDestroyEditor) {
        window.__stickyDestroyEditor();
    }
    stickyId = null;
    stickyNote = null;
    closeInFlight = null;
    removeInFlight = null;
    hideContextMenu();
    hideConfirm();
    // 0.20.7：递增 generation 使旧便签的迟到保存结果失效
    stickyGeneration++;
    stickyUpdatedAt = null;
    pendingContent = null;
    // P0-1：重置 mutation 队列，旧 mutation 的迟到响应不再干扰新便签
    mutationQueue = Promise.resolve();
    if (saveTimer) {
        clearTimeout(saveTimer);
        saveTimer = null;
    }
    if (geometryTimer) {
        clearTimeout(geometryTimer);
        geometryTimer = null;
    }
    // 0.20.0：重置窗口标题到本地化默认值
    const isZh = document.documentElement?.lang?.startsWith("zh");
    const win = getCurrentWindow();
    if (win) {
        win.setTitle(isZh ? "便签" : "Sticky").catch(() => {
        });
    }
    console.log("[sticky] spare 已回收，通知后端就绪");
    // 通知后端：回收完成，可被借用
    invoke("sticky_spare_ready").catch((e) => {
        const err = normalizeError(e);
        console.error(`[sticky] sticky_spare_ready (recycle) 调用失败 [${err.code}]: ${err.message}`);
    });
};

// ── 启动 ──────────────────────────────────────────────

init().catch((e) => console.error("[sticky] init 失败:", e));
