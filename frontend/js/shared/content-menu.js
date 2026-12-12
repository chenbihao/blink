//! 内容动作集的前端共享适配器（0.31.0）。
//!
//! 目录（标题 / 图标 / 分组 / 可用性）由后端按内容种类下发，前端不抄一份规则；
//! 这里只提供取菜单行与执行两个入口，并把结果策略分派给调用 surface 承接。
//! 主窗、快捷面板、贴图窗口各自把目录行映射成自己的菜单项形状。
import {copyToClipboard, getContentActions, runContentAction} from "./api.js";
import {t} from "../i18n/index.js";
import {normalizeError} from "./tauri.js";

/** 目录条目 id——真源是后端目录（crates/blink-domain/src/content_action/catalog/mod.rs）。
 *  前端需要按 id 分派或叠加状态的几项集中在这里，不在各窗口各写一遍字面量；
 *  与后端是否一致由 content-action-ids.test.mjs 对着 wire fixture 守。 */
export const CONTENT_ACTION = Object.freeze({
    ocr: "image.ocr",
    translate: "image.translate",
    stageQuickPanel: "image.stage_quick_panel",
    pinEdit: "pin.edit",
    textCopy: "text.copy",
    saveToClipboard: "image.save_to_clipboard",
    copyPaths: "file.copy_paths",
    transcribe: "audio.transcribe",
});

/** 剪贴板历史条目句柄：复用类型化条目引用，只带身份不带字节。 */
export function clipboardContent(ref) {
    return {kind: "clipboard", entry: ref};
}

/** 快捷面板右栏图片句柄：会话型来源，执行时后端按版本复核。 */
export function panelImageContent(image) {
    return {kind: "panel_image", id: image.id, version: image.version};
}

/** 贴图窗口当前图片句柄：会话型来源，执行时后端按窗口与图片版本复核。 */
export function pinContent(label, version) {
    return {kind: "pin", label, version};
}

/**
 * 目录行 → 菜单行：组间插分隔线，组内保持目录先后。
 * 非数组输入（后端异常返回）按空目录处理，不抛到菜单构建。
 * @param {Array<{id: string, title: string, icon: string, group: string}>} actions
 * @returns {Array<{action: object}|{separator: true}>}
 */
export function contentMenuRows(actions) {
    const rows = [];
    let group;
    for (const action of Array.isArray(actions) ? actions : []) {
        if (group !== undefined && action.group !== group) rows.push({separator: true});
        group = action.group;
        rows.push({action});
    }
    return rows;
}

/** 目录加载中的占位文案（各 surface 映射为自己的不可点击项）。 */
export function contentLoadingLabel() {
    return t("content.loading");
}

/** 目录加载失败的占位文案。 */
export function contentFailedLabel() {
    return t("content.failed");
}

/**
 * 执行一条内容动作，按结果策略交给调用 surface 承接：
 * - `handoff()`：结果在别的窗口或桌面（编辑器、对话窗、贴图）。主窗的让位（开窗前
 *   隐藏、开窗失败恢复）由后端执行器统一完成，调用面不各自隐藏主窗；这里只做调用
 *   面自己的收场（快捷面板自己收起、收掉没有结果提示接替的持续提示、清掉发起时
 *   那张图上的图层）；
 * - `done(message)`：完成即轻提示；
 * - `text({message, text, hint, editSource, copied, retryCopy})`：文本结果与剪贴板
 *   状态。写入失败时保留全文和编辑来源，`retryCopy` 只重试写入。
 * - `failed(error)`：内容动作执行失败；
 * - `cancelled()`（可选）：用户取消，没有结果反馈来接替——点击后挂了持续提示的
 *   surface 在这里收场。
 *
 * 用户取消（如关掉另存为对话框）不算失败。
 *
 * 结果属于发起它的那一次打开：它可能迟于菜单关闭、面板重开或贴图换图到达。调用面
 * 在回调里只操作发起时的那一份内容（会话 / 图片版本），不重新读取“当前”是哪一条。
 * @param {object} source 内容句柄
 * @param {string} actionId 目录条目 id
 * @param {object} surface 调用面的承接方式
 */
export async function runContentActionOn(source, actionId, surface) {
    let outcome;
    try {
        outcome = await runContentAction(source, actionId, surface.mainHandoff);
    } catch (error) {
        const failure = normalizeError(error);
        if (failure.code === "cancelled") return surface.cancelled?.();
        return surface.failed(failure);
    }
    if (outcome?.kind === "handoff") return surface.handoff();
    if (outcome?.kind === "text") return presentText(outcome, surface);
    return surface.done(String(outcome?.message ?? ""));
}

async function presentText({text, message, hint, edit_source: editSource}, surface) {
    const value = String(text ?? "");
    const current = surface.textIsCurrent ?? (() => true);
    if (!current()) return;
    if (!value.trim()) {
        return surface.text({message: t("content.no_text"), text: "", hint, editSource, copied: false});
    }

    let copying = false;
    async function copy() {
        if (copying || !current()) return;
        copying = true;
        let copied = false;
        try {
            await copyToClipboard(value);
            copied = true;
        } catch {
            // 保留结果，用户可编辑全文或直接重试这一次写入。
        } finally {
            copying = false;
        }
        if (!current()) return;
        const retryCopy = copied ? undefined : copy;
        return surface.text({message: copied ? message : t("content.copy_failed"),
            text: value, hint, editSource, copied, retryCopy});
    }
    return copy();
}

/** 提示里的一段文本单行：折叠空白，超过 `max` 截断并加省略号。 */
export function oneLine(text, max) {
    const flat = String(text ?? "").replace(/\s+/g, " ").trim();
    return flat.length > max ? flat.slice(0, max) + "…" : flat;
}

/** 识别 / 翻译 / 转写出的文本已进剪贴板时的提示文案。标点在模板里、随界面语言变化；
 *  后端只提供 `message` 与可选的引擎 `hint`。 */
export function recognizedNotice(message, hint, shown) {
    return hint ? t("content.recognized_hint", {message, hint, text: shown})
        : t("content.recognized", {message, text: shown});
}
