//! 图片编辑会话的确认去向（0.31.8）。
//!
//! 确认按钮的文案、显式「复制到剪贴板」入口的显隐，以及提交 / 输出失败的提示，
//! 都由宿主随会话下发的提交目标决定（见 image-editor-session.js）。目标的身份
//! 留在宿主，这里只认识目标的种类。

import {t} from '../i18n/index.js';
import {normalizeError} from '../shared/tauri.js';
import {COMMIT_TARGET} from './image-editor-session.js';

/** 各提交目标的确认按钮文案。 */
const CONFIRM_LABEL = Object.freeze({
    [COMMIT_TARGET.CLIPBOARD]: 'ss.editor.confirm.clipboard',
    [COMMIT_TARGET.PIN]: 'ss.editor.confirm.pin',
    [COMMIT_TARGET.PANEL_IMAGE]: 'ss.editor.confirm.panel_image',
});

/** 各提交目标的冲突提示：原处的内容在编辑期间变了，没有覆盖它。 */
const CONFLICT_LABEL = Object.freeze({
    [COMMIT_TARGET.PIN]: 'ss.editor.conflict.pin',
    [COMMIT_TARGET.PANEL_IMAGE]: 'ss.editor.conflict.panel_image',
});

/** 截图会话的确认文案：提示模块初始化时把 title 迁进了 data-tip。 */
let screenshotConfirmTip;

/** 把确认按钮和显式「复制到剪贴板」入口对到一次会话的提交目标上。
 *
 * 没有目标（截图会话）时还原截图的确认文案，并收起显式复制入口——那里确认
 * 按钮本身就是复制。
 * @param {HTMLElement} confirm 确认按钮
 * @param {HTMLElement} copyClipboard 显式复制入口
 * @param {string|null} target 提交目标种类（COMMIT_TARGET），截图会话为 null
 */
export function applyCommitTarget(confirm, copyClipboard, target) {
    screenshotConfirmTip ??= confirm.dataset.tip || confirm.title;
    const label = target && CONFIRM_LABEL[target];
    const tip = label ? t(label) : screenshotConfirmTip;
    // 提示模块会把 title 迁到 data-tip：只在文案变化时写回，不无故触发它的监听。
    if ((confirm.dataset.tip || confirm.title) !== tip) confirm.title = tip;
    if (label) confirm.setAttribute('aria-label', tip);
    else confirm.removeAttribute('aria-label');
    const copyTip = t('ss.editor.copy_clipboard');
    if ((copyClipboard.dataset.tip || copyClipboard.title) !== copyTip) copyClipboard.title = copyTip;
    copyClipboard.setAttribute('aria-label', copyTip);
    copyClipboard.hidden = !target || target === COMMIT_TARGET.CLIPBOARD;
}

/** 确认区的两个按钮对到当前会话的提交目标；`target` 为 null 时还原截图会话的样子。 */
export function syncCommitControls(target) {
    applyCommitTarget(
        document.getElementById('btn-copy'),
        document.getElementById('btn-copy-clipboard'),
        target);
}

/** 提交失败的提示。会话已被替换或结束时不提示——这个窗口不再承接它；原处的
 *  内容变了按目标说明；其余带上原因。后端都保留了编辑内容，可重试或改用显式
 *  输出。 */
export function commitFailureText(error) {
    const code = normalizeError(error);
    if (code.code === 'stale_session') return null;
    if (code.code === 'conflict' && CONFLICT_LABEL[code.detail?.target]) {
        return t(CONFLICT_LABEL[code.detail.target]);
    }
    return t('ss.editor.failed', {message: code.message});
}

/** 显式输出（复制 / 钉图 / 另存为）失败的提示。用户在另存为对话框里取消、
 *  会话已被替换或结束，都不是失败。 */
export function outputFailureText(error) {
    const code = normalizeError(error);
    if (code.code === 'cancelled' || code.code === 'stale_session'
        || code.message === '用户取消了保存') return null;
    return t('ss.editor.output_failed', {message: code.message});
}
