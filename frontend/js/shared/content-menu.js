//! 内容动作集的前端共享适配器（0.31.0）。
//!
//! 目录（标题 / 图标 / 分组 / 可用性）由后端按内容种类下发，前端不抄一份规则；
//! 这里只提供取菜单行与执行两个入口，并把结果策略分派给调用 surface 承接。
//! 主窗、快捷面板、贴图窗口各自把目录行映射成自己的菜单项形状。
import {copyToClipboard, getContentActions, runContentAction} from "./api.js";
import {t} from "../i18n/index.js";
import {normalizeError} from "./tauri.js";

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
 * - `handoff()`：结果在别的窗口或桌面（编辑器、对话窗、贴图），调用面让位；
 * - `done(message)`：完成即轻提示；
 * - `text({message, text, hint, editSource, copied})`：识别出的文本已写入剪贴板，
 *   带预览与“编辑”入口的提示；`copied=false` 表示没有识别到文字、未写剪贴板；
 * - `failed(error, fallback)`：执行或写剪贴板失败，`fallback` 为该场景的兜底文案；
 * - `cancelled()`（可选）：用户取消，没有结果反馈来接替——点击后挂了持续提示的
 *   surface 在这里收场。
 *
 * 用户取消（如关掉另存为对话框）不算失败。
 * @param {object} source 内容句柄
 * @param {string} actionId 目录条目 id
 * @param {object} surface 调用面的承接方式
 */
export async function runContentActionOn(source, actionId, surface) {
    let outcome;
    try {
        outcome = await runContentAction(source, actionId);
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
    if (!value.trim()) {
        return surface.text({message: t("content.no_text"), text: "", hint, editSource, copied: false});
    }
    try {
        await copyToClipboard(value);
    } catch (error) {
        return surface.failed(normalizeError(error), t("content.copy_failed"));
    }
    return surface.text({message, text: value, hint, editSource, copied: true});
}
