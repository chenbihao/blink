//! Tauri 桥接：统一封装 invoke / event.listen / dialog.ask 的获取。
//! 兼容 withGlobalTauri 注入的全局对象，屏蔽 TAU.core.invoke ?? TAU.invoke 差异。

// 动态读取 window.__TAURI__，避免模块加载时一次性绑定后测试无法 mock
// 生产环境 __TAURI__ 在页面加载前已注入，性能无影响
function getTAU() {
    return window.__TAURI__;
}

// Tauri 2 + WebView2 下 window.alert/confirm/prompt 是**静默 no-op**——
// 前端代码里 `if (!confirm(...)) return` 会永远走到 return 之后（confirm 返回 undefined → falsy）
// 或永远不走到 return（某些版本返 true → truthy），两种都是隐患。
// 拦一层，任何遗漏调用直接抛错，逼开发者改走 confirmDialog / messageDialog。
// 生产也开——静默失效的 UI 保护比噪音更危险。
["alert", "confirm", "prompt"].forEach((name) => {
    window[name] = function blinkNativeDialogBanned() {
        const msg = `[tauri] window.${name}() 在 Tauri 2 WebView2 下是静默 no-op，请改用 js/tauri.js 里的 confirmDialog / messageDialog。`;
        console.error(msg);
        throw new Error(msg);
    };
});

/**
 * 调用 Rust command。
 *
 * 第三参 options 必须原样透传——raw IPC（Uint8Array body）靠它携带 headers
 * （如 screenshot_pin 的 screen-x/screen-y、ocr_image 的 X-Request-Id）。
 * 此前包装函数只声明 (cmd, args)，options 被静默丢弃，导致 0.22.6 起
 * 所有依赖 headers 的 raw IPC 命令（钉图/RGBA 复制/OCR 取消等）隐形回归。
 */
export function invoke(cmd, args, options) {
    const TAU = getTAU();
    const fn = TAU?.core?.invoke ?? TAU?.invoke;
    if (typeof fn !== "function") {
        return Promise.reject(new Error(`invoke 不可用：__TAURI__ 未注入（${cmd}）`));
    }
    return fn(cmd, args, options);
}

// ── IPC 错误归一化（0.14.7 W3）──────────────────────────────────────────────

/**
 * 将 invoke 抛出的错误归一化为结构化对象。
 *
 * 兼容两种形态：
 * - **结构化 CommandError**（0.14.7 W3 起）：`{ code, message, detail?, retryable }`
 * - **旧字符串错误**（尚未迁移的 command）：包装为 `{ code: "unknown_error", message, retryable: false }`
 *
 * 前端所有 invoke catch 块都应通过此函数归一化后再展示/日志，
 * 禁止直接把 catch 到的值当字符串拼接（会得到 `[object Object]`）。
 *
 * @param {string|object} err - invoke promise rejection 值
 * @returns {{ code: string, message: string, detail?: *, retryable: boolean }}
 */
export function normalizeError(err) {
    if (err && typeof err === "object" && typeof err.code === "string" && typeof err.message === "string") {
        return {
            code: err.code,
            message: err.message,
            detail: err.detail,
            retryable: !!err.retryable,
        };
    }
    // 旧字符串错误 → fallback
    const message = typeof err === "string" ? err : String(err ?? "");
    return {code: "unknown_error", message, retryable: false};
}

/**
 * 把 normalizeError 的结果转成 toast 可直接展示的用户文案。
 *
 * 后端 CommandError 的 message 本身是可行动说明（如「OCR ONNX 环境未安装，
 * 请在设置页「引擎」中安装 PaddleOCR 环境」），但 IPC 投影会加「状态错误: /
 * 数据无效: 」等类别前缀——展示时剥掉前缀只留行动指引；无有效 message 时
 * 退回调用方给的 generic 文案。
 *
 * @param {*} err - invoke rejection 原值或 normalizeError 结果（均可）
 * @param {string} [fallback='操作失败'] - 无可行动 message 时的兜底文案
 * @returns {string} `${fallback}：${message}` 或 fallback
 */
export function commandErrorText(err, fallback = '操作失败') {
    const actionable = errorMessage(err);
    if (!actionable || actionable === String(fallback)) return String(fallback);
    return `${fallback}：${actionable}`;
}

/**
 * 只取错误里可行动的说明（IPC 投影的类别前缀已剥掉），没有说明时为空串。
 * 提示空间有限、要自带兜底文案的调用方用：`errorMessage(err) || 自带文案`。
 * @param {*} err - invoke rejection 原值或 normalizeError 结果（均可）
 * @returns {string}
 */
export function errorMessage(err) {
    const raw = typeof err === "string" ? err : (typeof err?.message === "string" ? err.message : "");
    return raw.replace(/^(状态错误|数据无效|参数错误|内部错误|权限不足): /, "").trim();
}

/** 监听后端事件（返回 unlisten promise）。事件系统不可用时返回 no-op。 */
export function listen(event, handler, options) {
    const TAU = getTAU();
    if (TAU?.event?.listen) {
        return TAU.event.listen(event, handler, options);
    }
    return Promise.resolve(() => {
    });
}

// ── Tauri 原生 API 桥接（0.14.6 §3.4：收敛 __TAURI__ 绕过）────────────────────

/**
 * 打开保存文件对话框（Tauri `dialog.save()`）。
 * 返回选中的文件路径，用户取消时返回 null。
 */
export async function saveDialog(opts) {
    const TAU = getTAU();
    const save = TAU?.dialog?.save;
    if (typeof save !== "function") {
        throw new Error("保存对话框不可用");
    }
    return save(opts);
}

/**
 * 打开选择文件对话框（Tauri `dialog.open()`；0.28.4 词库数据包安装选择）。
 * 返回选中的文件路径，用户取消时返回 null。
 */
export async function openDialog(opts) {
    const TAU = getTAU();
    const open = TAU?.dialog?.open;
    if (typeof open !== "function") {
        throw new Error("文件选择对话框不可用");
    }
    return open(opts);
}

/**
 * 获取当前 Tauri 窗口对象（Tauri v2 `window.getCurrentWindow()`）。
 * 用于 minimize / maximize / close 等窗口操作。
 */
export function getCurrentWindow() {
    const TAU = getTAU();
    return TAU?.window?.getCurrentWindow?.();
}

/**
 * 获取当前 Tauri webview 对象（0.27.10 拖放事件用）。
 * `onDragDropEvent` 消费 `tauri://drag-*` 事件——Tauri 默认接管 OS 文件拖放
 * （DOM drop 不触发），事件监听经 core:default 的 core:event 权限，无新增 ACL。
 */
export function getCurrentWebview() {
    const TAU = getTAU();
    return TAU?.webview?.getCurrentWebview?.();
}

// ── 自定义弹窗（替代 Tauri dialog.ask / dialog.message）──────────────────────
// 系统原生弹框样式与应用主题不搭，改为自绘 HTML 弹框，统一视觉风格。
// 复用 .modal-overlay 基础样式 + .confirm-dialog 专属样式。

/** kind → 图标 SVG */
const DIALOG_ICONS = {
    warning: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M10.29 3.86 1.82 18a2 2 0 0 0 1.71 3h16.94a2 2 0 0 0 1.71-3L13.71 3.86a2 2 0 0 0-3.42 0z"/><line x1="12" y1="9" x2="12" y2="13"/><line x1="12" y1="17" x2="12.01" y2="17"/></svg>`,
    error: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><line x1="15" y1="9" x2="9" y2="15"/><line x1="9" y1="9" x2="15" y2="15"/></svg>`,
    info: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><line x1="12" y1="16" x2="12" y2="12"/><line x1="12" y1="8" x2="12.01" y2="8"/></svg>`,
};

/**
 * 创建并显示自定义弹框。
 * @param {{ title?: string, kind?: "info"|"warning"|"error", message: string,
 *           okLabel?: string, cancelLabel?: string|null, dismissable?: boolean,
 *           thirdAction?: { label: string, value?: string }|null }} opts
 * @returns {Promise<boolean|string>} 点击 OK → true；取消/Esc/点遮罩空白 → false；
 *           点击第三动作 → 其 value（缺省 "third"）。不传 thirdAction 时恒为 boolean。
 */
function showCustomDialog(opts) {
    return new Promise((resolve) => {
        const kind = opts.kind || "info";
        const icon = DIALOG_ICONS[kind] || DIALOG_ICONS.info;
        const title = opts.title || (kind === "error" ? "错误" : kind === "warning" ? "警告" : "提示");
        const okLabel = opts.okLabel || "确定";
        const hasCancel = opts.cancelLabel !== null;
        const cancelLabel = opts.cancelLabel || "取消";
        const dismissable = opts.dismissable !== false; // 默认可取消
        const thirdAction = opts.thirdAction || null;

        const overlay = document.createElement("div");
        overlay.className = "modal-overlay confirm-dialog-overlay";

        const card = document.createElement("div");
        card.className = `confirm-dialog confirm-dialog-${kind}`;

        const iconEl = document.createElement("div");
        iconEl.className = "confirm-dialog-icon";
        iconEl.innerHTML = icon;

        const contentEl = document.createElement("div");
        contentEl.className = "confirm-dialog-content";
        const titleEl = document.createElement("div");
        titleEl.className = "confirm-dialog-title";
        titleEl.textContent = title;
        const msgEl = document.createElement("div");
        msgEl.className = "confirm-dialog-message";
        msgEl.textContent = opts.message;
        contentEl.appendChild(titleEl);
        contentEl.appendChild(msgEl);

        const headerEl = document.createElement("div");
        headerEl.className = "confirm-dialog-header";
        headerEl.appendChild(iconEl);
        headerEl.appendChild(contentEl);

        const actionsEl = document.createElement("div");
        actionsEl.className = "confirm-dialog-actions";

        let resolved = false;

        // 幂等 cleanup：所有完成路径统一调此函数，确保 keydown 监听器不残留。
        // 连续打开和点击关闭多个弹窗后，document 上不得残留旧 handler。
        const cleanup = () => {
            document.removeEventListener("keydown", onKey, true);
        };

        const finish = (result) => {
            if (resolved) return;
            resolved = true;
            cleanup();
            overlay.classList.add("confirm-dialog-closing");
            setTimeout(() => overlay.remove(), 150);
            resolve(result);
        };

        if (hasCancel) {
            const cancelBtn = document.createElement("button");
            cancelBtn.className = "btn btn-small";
            cancelBtn.textContent = cancelLabel;
            cancelBtn.addEventListener("click", () => finish(false));
            actionsEl.appendChild(cancelBtn);
        }

        const okBtn = document.createElement("button");
        // 有第三动作时第三按钮成为视觉主出口（Enter 同步走它），ok 退居普通样式；
        // error/warning 下 ok 仍用 danger 配色标出破坏性（如编辑器的「放弃更改」）。
        okBtn.className = kind === "error" || kind === "warning" ? "btn btn-danger" : (thirdAction ? "btn" : "btn-primary");
        okBtn.textContent = okLabel;
        okBtn.addEventListener("click", () => finish(true));
        actionsEl.appendChild(okBtn);

        let primaryBtn = okBtn;
        if (thirdAction) {
            const thirdBtn = document.createElement("button");
            thirdBtn.className = "btn-primary";
            thirdBtn.textContent = thirdAction.label;
            const thirdValue = thirdAction.value || "third";
            thirdBtn.addEventListener("click", () => finish(thirdValue));
            actionsEl.appendChild(thirdBtn);
            primaryBtn = thirdBtn;
        }

        card.appendChild(headerEl);
        card.appendChild(actionsEl);
        overlay.appendChild(card);

        // 点击 overlay 空白处取消（仅 dismissable 时）
        if (dismissable && hasCancel) {
            overlay.addEventListener("click", (e) => {
                if (e.target === overlay) finish(false);
            });
        }

        // Escape 取消；Enter 走主出口（有第三动作时为第三动作，否则为 ok）。
        // onKey 的移除统一由 finish() → cleanup() 负责，此处不再手动 removeEventListener。
        const onKey = (e) => {
            if (e.key === "Escape") {
                e.preventDefault();
                e.stopPropagation();
                finish(hasCancel ? false : true);
            } else if (e.key === "Enter") {
                e.preventDefault();
                e.stopPropagation();
                finish(primaryBtn === okBtn ? true : thirdAction.value || "third");
            }
        };
        document.addEventListener("keydown", onKey, true);

        document.body.appendChild(overlay);
        // 聚焦主按钮，方便 Enter 确认
        requestAnimationFrame(() => primaryBtn.focus());
    });
}

/**
 * 二次确认对话框。
 *
 * 自绘 HTML 弹框，替代 Tauri `dialog.ask()` 系统原生弹框。
 *
 * **签名**：`confirmDialog(message, options?) → Promise<boolean>`
 * - `options.title`：标题；`options.kind`：`"info" | "warning" | "error"`；
 * - `options.okLabel` / `options.cancelLabel`：按钮文案。
 *
 * **兜底**：返回 `false`——**默认拒绝**是危险操作的正确 fallback。
 */
export async function confirmDialog(message, options = {}) {
    try {
        return await showCustomDialog({
            title: options.title,
            kind: options.kind,
            message,
            okLabel: options.okLabel,
            cancelLabel: options.cancelLabel,
        });
    } catch (e) {
        console.error("[tauri] confirmDialog threw:", e);
        return false;
    }
}

/**
 * 三选一对话框（confirmDialog 的三态扩展，0.22.11）。
 *
 * 用于关闭确认等需要第三个出口的决策场景（如内容编辑器的「保存并关闭」）。
 * 第三动作渲染为视觉主按钮并接管 Enter；Esc / 点遮罩空白仍走 cancel。
 * 不需要第三出口时用 confirmDialog，布尔契约不变。
 *
 * **签名**：`choiceDialog(message, options?) → Promise<"ok"|"cancel"|"third">`
 * - `options.thirdAction`：**必传** `{ label: string }`，第三动作按钮文案；
 * - 其余 options 同 confirmDialog。
 *
 * **兜底**：异常时返回 `"cancel"`——关闭确认场景下默认不销毁、不丢内容是正确 fallback。
 */
export async function choiceDialog(message, options = {}) {
    try {
        const result = await showCustomDialog({
            title: options.title,
            kind: options.kind,
            message,
            okLabel: options.okLabel,
            cancelLabel: options.cancelLabel,
            dismissable: options.dismissable,
            thirdAction: options.thirdAction,
        });
        if (result === true) return "ok";
        if (result === false) return "cancel";
        return "third";
    } catch (e) {
        console.error("[tauri] choiceDialog threw:", e);
        return "cancel";
    }
}

/**
 * 单按钮消息对话框（替代 `window.alert`）。
 *
 * 自绘 HTML 弹框，替代 Tauri `dialog.message()` 系统原生弹框。
 *
 * **签名**：`messageDialog(message, options?) → Promise<void>`
 * - `options.title` / `options.kind`（同 confirmDialog）/ `options.okLabel`。
 */
export async function messageDialog(message, options = {}) {
    try {
        await showCustomDialog({
            title: options.title,
            kind: options.kind,
            message,
            okLabel: options.okLabel,
            cancelLabel: null, // 无取消按钮
            dismissable: false,
        });
    } catch (e) {
        console.error("[tauri] messageDialog threw:", e);
    }
}
