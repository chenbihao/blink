/** 工具组随 Alt、操作组随 Ctrl 显示；失焦/会话切换清理残留。标记方式与工作台右栏共用 shared/key-hints.js。 */
import {markHeldModifiers} from "../shared/key-hints.js";

export function bindShortcutHints(target, body) {
    return markHeldModifiers(target, body, {alt: true, ctrl: true});
}
