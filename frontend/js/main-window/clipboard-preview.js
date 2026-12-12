import {invoke} from "../shared/tauri.js";
import {t} from "../i18n/index.js";
import {formatBytes} from "../shared/download-progress.js";
import {createImageViewer} from "../shared/image-viewer.js";

let panel;
let anchor;
let revision = 0;
let showTimer;
let hideTimer;
let previewImage;
let imageViewer;
// The file size under the image on show, once it has been read; it is not in the way of the first paint.
let imageSize;
let draggingImage = false;
let pendingAnchor;
let panelHovered = false;
let anchorHovered = false;
let selectingText = false;
let menuHold;

const SHOW_DELAY = 350;
const HIDE_DELAY = 150;

export function hideClipboardPreview() {
    cancelShow();
    closePanel();
}

function cancelShow() {
    clearTimeout(showTimer);
    showTimer = undefined;
    pendingAnchor = null;
}

function cancelHide() {
    clearTimeout(hideTimer);
    hideTimer = undefined;
}

function closePanel() {
    revision++;
    cancelHide();
    imageViewer?.dispose(); // Releasing capture may schedule an exit buffer; cancel it below.
    imageViewer = null;
    imageSize = null;
    draggingImage = false;
    cancelHide();
    anchor?.removeAttribute("aria-describedby");
    anchor = null;
    menuHold = null;
    anchorHovered = panelHovered = selectingText = false;
    if (previewImage) {
        previewImage.onload = null;
        previewImage.onerror = null;
        previewImage.removeAttribute("src");
        previewImage = null;
    }
    if (panel) {
        if (document.activeElement === panel) document.getElementById("query")?.focus({preventScroll: true});
        panel.classList.add("hidden");
        panel.textContent = "";
        delete panel.dataset.errorText;
        panel.classList.remove("is-image-preview");
    }
}

function scheduleHide() {
    if (menuHold || selectingText || draggingImage || hideTimer !== undefined) return;
    // Closing the visible panel must not cancel another row's pending hover.
    hideTimer = setTimeout(closePanel, HIDE_DELAY);
}

/** Capture ownership and selection before the popup window can take focus. */
export function getClipboardPreviewContext(target) {
    if (!panel || !anchor?.isConnected || panel.classList.contains("hidden")
        || target.closest?.(".clipboard-text-preview") !== panel) return null;
    const owner = anchor, token = revision;
    const selection = window.getSelection();
    const selectedText = !previewImage && selection?.rangeCount && !selection.isCollapsed
        && panel.contains(selection.anchorNode) && panel.contains(selection.focusNode)
        ? selection.toString() : "";
    return {anchor: owner, selectedText,
        isCurrent: () => revision === token && anchor === owner && owner.isConnected};
}

/** Only the matching menu session may release the preview it retained. */
export function holdClipboardPreview(context) {
    if (!context?.isCurrent()) return () => {};
    const hold = {};
    menuHold = hold;
    selectingText = false;
    cancelHide();
    cancelShow();
    return () => {
        if (menuHold !== hold) return;
        menuHold = null;
        if (!panelHovered && !anchorHovered) scheduleHide();
    };
}

function ensurePanel() {
    if (panel) return panel;
    panel = document.createElement("div");
    panel.id = "clipboard-text-preview";
    panel.className = "clipboard-text-preview hidden";
    panel.setAttribute("role", "tooltip");
    panel.tabIndex = -1;
    panel.addEventListener("pointerenter", () => {
        panelHovered = true;
        cancelHide();
        cancelShow();
    });
    panel.addEventListener("pointerleave", () => {
        panelHovered = false;
        scheduleHide();
    });
    panel.addEventListener("pointerdown", event => {
        if (event.button !== 0) return;
        cancelHide();
        cancelShow();
        selectingText = true;
        panel.focus({preventScroll: true});
    });
    panel.addEventListener("keydown", event => {
        // Native selection/copy belongs to this panel, not clipboard row shortcuts.
        if (["Control", "Shift", "Alt", "Meta", "ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End", "PageUp", "PageDown"].includes(event.key)
            || ((event.ctrlKey || event.metaKey) && ["a", "c"].includes(event.key.toLowerCase()))) {
            event.stopPropagation();
            if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "a") {
                event.preventDefault();
                window.getSelection()?.selectAllChildren(panel);
            }
        } else if (event.key === "Escape") {
            if (menuHold) return; // The menu owns the first Escape.
            event.preventDefault();
            event.stopPropagation();
            hideClipboardPreview();
        }
    });
    panel.addEventListener("wheel", event => event.stopPropagation());
    document.body.appendChild(panel);
    window.addEventListener("blur", () => {
        if (menuHold) { panelHovered = anchorHovered = false; return; }
        hideClipboardPreview();
    });
    document.addEventListener("keydown", () => { if (!menuHold) hideClipboardPreview(); });
    const finishSelection = () => {
        if (!selectingText) return;
        selectingText = false;
        if (!panelHovered && !anchorHovered) scheduleHide();
    };
    document.addEventListener("pointerup", finishSelection);
    document.addEventListener("pointercancel", finishSelection);
    return panel;
}

function placePanel() {
    if (!anchor?.isConnected || !panel) return;
    const rect = anchor.getBoundingClientRect();
    const width = Math.max(1, Math.min(rect.width, window.innerWidth - 16));
    panel.style.width = `${width}px`;
    const maxHeight = previewHeight(window.innerHeight, panel.classList.contains("is-image-preview"));
    panel.style.maxHeight = `${maxHeight}px`;
    panel.style.left = `${Math.max(8, Math.min(rect.left, window.innerWidth - width - 8))}px`;
    const height = panel.getBoundingClientRect().height;
    const below = rect.bottom + 6;
    const top = below + height <= window.innerHeight - 8 ? below : rect.top - height - 6;
    panel.style.top = `${Math.max(8, Math.min(top, window.innerHeight - height - 8))}px`;
}

/** Image previews use more of the viewport; text keeps its compact scrolling panel. */
export function previewHeight(viewportHeight, image = false) {
    return Math.max(1, Math.min(viewportHeight - 16, image ? Math.max(260, Math.round(viewportHeight * 0.75)) : 260));
}

/** Fetch full text only after hover; stale responses never replace another entry's preview. */
export function bindClipboardPreview(li, ref) {
    if (ref?.kind === "text") bindPreview(li, {loadText: () => invoke("get_clipboard_text", {id: ref.id})});
    else if (ref?.kind === "image") bindPreview(li, {imageId: ref.id});
    else if (ref?.kind === "file") bindPreview(li, {fileEntryId: ref.id});
}

/** Errors reuse the bounded, scrollable preview without any additional IPC. */
export function bindErrorPreview(li, text) {
    bindPreview(li, {loadText: () => text, isError: true});
}

/**
 * 0.26.13：静态文本预览（书签条目等非剪贴板来源）——内容在结果数据里已有，
 * 不发起 IPC；复用文本面板的停留/离开/钳制行为。
 * @param {HTMLLIElement} li 结果行
 * @param {() => string} loadText 返回完整文本（同步）
 */
export function bindTextPreview(li, loadText) {
    bindPreview(li, {loadText});
}

function bindPreview(li, {loadText, isError = false, imageId, fileEntryId}) {
    const leaveTrigger = () => {
        if (pendingAnchor === li) cancelShow();
        if (anchor !== li) return;
        anchorHovered = false;
        scheduleHide();
    };
    const onPointer = event => {
        if (menuHold || selectingText || draggingImage) return;
        // 文本与图片统一左侧三分之一触发，右侧保留给点击/拖选等列表操作。
        const rect = li.getBoundingClientRect();
        const inTrigger = Number.isFinite(event.clientX) && event.clientX >= rect.left
            && event.clientX <= rect.left + rect.width / 3;
        if (!inTrigger) {
            leaveTrigger();
            return;
        }
        // Dragging or selecting rows should never open a preview.
        if (event.buttons) { if (anchor === li) hideClipboardPreview(); return; }
        if (anchor === li) {
            anchorHovered = true;
            cancelHide();
            cancelShow();
            return;
        }
        if (pendingAnchor === li) return;
        cancelShow();
        pendingAnchor = li;
        if (anchor) scheduleHide();
        showTimer = setTimeout(async () => {
            if (pendingAnchor !== li || !li.isConnected) return;
            cancelShow();
            closePanel();
            anchor = li;
            anchorHovered = true;
            const token = revision;
            const view = ensurePanel();
            view.textContent = t(imageId || fileEntryId ? "clipboard.preview_image_loading" : "clipboard.preview_loading");
            view.scrollTop = 0;
            view.classList.remove("hidden");
            li.setAttribute("aria-describedby", view.id);
            placePanel();
            if (imageId) {
                const image = document.createElement("img");
                previewImage = image;
                image.alt = li.querySelector("img.clip-thumb")?.alt || "";
                image.decoding = "async";
                image.onload = () => {
                    if (token !== revision || anchor !== li || !li.isConnected) return;
                    showImage(view, image);
                };
                image.onerror = () => {
                    if (token !== revision || anchor !== li || !li.isConnected) return;
                    view.textContent = t("clipboard.preview_missing");
                    placePanel();
                };
                // 隔离旧缩小图与旧像素预算拒绝响应的缓存。
                image.src = "http://blink-clipimg.localhost/preview/" + encodeURIComponent(imageId) + "?v=native";
                return;
            }
            if (fileEntryId) {
                // 0.26.9：文件条目——查库取路径列表；单路径尝试 /file-preview 图片，
                // 失败/多文件回落为路径列表文本（多文件不逐个读取文件）。
                try {
                    const entry = await invoke("get_clipboard_file_entry", {id: fileEntryId});
                    if (token !== revision || anchor !== li || !li.isConnected) return;
                    const paths = Array.isArray(entry?.paths) ? entry.paths.filter(p => typeof p === "string") : null;
                    if (!paths || !paths.length) {
                        view.textContent = t("clipboard.preview_missing");
                        placePanel();
                        return;
                    }
                    if (paths.length === 1) {
                        const image = document.createElement("img");
                        previewImage = image;
                        image.alt = paths[0];
                        image.decoding = "async";
                        image.onload = () => {
                            if (token !== revision || anchor !== li || !li.isConnected) return;
                            showImage(view, image);
                            // Size is lazy and does not delay the image's first paint or enter search.
                            const viewer = imageViewer;
                            invoke("get_clipboard_file_entry", {id: fileEntryId, includeMetadata: true})
                                .then(metadata => {
                                    if (token !== revision || anchor !== li || !li.isConnected) return;
                                    if (Number.isFinite(metadata?.size_bytes)) {
                                        imageSize = metadata.size_bytes;
                                        viewer.render();
                                    }
                                }).catch(() => {});
                        };
                        image.onerror = () => {
                            if (token !== revision || anchor !== li || !li.isConnected) return;
                            showFileFallback(view, paths, fileEntryId, token, li);
                        };
                        image.src = "http://blink-clipimg.localhost/file-preview/" + encodeURIComponent(fileEntryId) + "?v=native";
                        return;
                    }
                    view.textContent = paths.join("\n");
                    placePanel();
                } catch {
                    if (token !== revision || anchor !== li || !li.isConnected) return;
                    view.textContent = t("clipboard.preview_missing");
                    placePanel();
                }
                return;
            }
            try {
                const text = await loadText();
                if (token !== revision || anchor !== li || !li.isConnected) return;
                view.textContent = typeof text === "string" ? text : t("clipboard.preview_missing");
                if (isError && typeof text === "string") view.dataset.errorText = text;
                else delete view.dataset.errorText;
                placePanel();
            } catch {
                if (token !== revision || anchor !== li || !li.isConnected) return;
                view.textContent = t("clipboard.preview_missing");
                placePanel();
            }
        }, SHOW_DELAY);
    };
    li.addEventListener("pointerenter", onPointer);
    li.addEventListener("pointermove", onPointer);
    li.addEventListener("pointerdown", hideClipboardPreview);
    li.addEventListener("wheel", hideClipboardPreview);
    li.addEventListener("pointerleave", leaveTrigger);
}

function showImage(view, image) {
    view.classList.add("is-image-preview");
    const width = Math.max(1, Math.min(anchor.getBoundingClientRect().width, window.innerWidth - 16) - 26);
    imageSize = null;
    imageViewer = createImageViewer(image, {
        width, maxHeight: Math.max(1, previewHeight(window.innerHeight, true) - 52),
        describe: scale => [
            Number.isFinite(imageSize) ? t("clipboard.preview_file_size", {size: formatBytes(imageSize)}) : "",
            `${Math.round(scale * 100)}%`, t("clipboard.preview_image_controls"),
        ],
        onDragStart() {draggingImage = true; cancelShow(); cancelHide(); view.focus({preventScroll: true});},
        onDragEnd() {draggingImage = false; if (!panelHovered && !anchorHovered) scheduleHide();},
    });
    view.replaceChildren(imageViewer.root);
    placePanel();
}

/** 0.26.9：单文件图片预览失败的回落——取原因码分类提示 + 路径列表。 */
async function showFileFallback(view, paths, entryId, token, li) {
    view.classList.remove("is-image-preview");
    let reason = "preview_unavailable";
    try {
        reason = await invoke("get_clipboard_file_preview_status", {id: entryId}) || reason;
        if (reason === "ok") reason = "decode_failed"; // 文件头通过但 WebView 拒绝像素数据。
    } catch { /* 保留通用提示 */ }
    if (token !== revision || anchor !== li || !li.isConnected) return;
    // 普通文件只展示路径；不把「没有图片预览能力」当作文件错误。
    if (reason === "not_image") {
        view.textContent = paths.join("\n");
        placePanel();
        return;
    }
    const hint = t(`clipboard.file_preview_${reason}`);
    // 未知原因码回落通用文案（i18n 缺 key 时 t 返回 key 本身，检测前缀）
    const hintText = hint.startsWith("clipboard.") ? t("clipboard.file_preview_preview_unavailable") : hint;
    view.textContent = paths.join("\n") + "\n\n" + hintText;
    placePanel();
}
