//! 按住修饰键时在根元素上做标记，样式据此显示键位角标（`.kbd-hint`，见 components/kbd.css）。
//!
//! 截图工具栏（0.23.19）用它显示工具按钮的 Alt / Ctrl 编号，工作台右栏（0.31.10）用
//! 同一约定显示页签的 `Alt+1` / `Alt+2`：根元素带 `data-alt-down` / `data-ctrl-down`，
//! 从 keydown 到 keyup，失焦时清掉。
//!
//! Alt 的 keydown 会被拦下：WebView2 里单独按 Alt 会把键盘交给窗口菜单，keyup 随之
//! 丢失，角标就摘不掉。Ctrl 不拦，输入框里的原生操作照旧。

/**
 * Mark a held modifier on `root` for as long as it is held.
 *
 * `alt` / `ctrl` say which modifiers are marked. `accept(event)` says whether the
 * key is this surface's to act on now: a surface steps aside while the user is
 * typing, composing or answering a dialog, and then the key is left to whatever
 * has the keyboard and nothing is marked.
 *
 * Returns the function that clears the marks, for when the surface is hidden.
 */
export function markHeldModifiers(target, root, {alt = false, ctrl = false, accept = () => true} = {}) {
    const mark = {Alt: alt && "altDown", Control: ctrl && "ctrlDown"};
    const clear = () => {
        delete root.dataset.altDown;
        delete root.dataset.ctrlDown;
    };
    const update = (event, down) => {
        const field = mark[event.key];
        if (!field) return;
        // Not this surface's to act on now: the key is left exactly as it came.
        if (down && !accept(event)) return;
        // 抑制 WebView2 Alt 菜单激活，避免吞 keyup；Ctrl 保留原生输入行为。
        if (event.key === "Alt" && (down || root.dataset[field])) event.preventDefault();
        if (down) root.dataset[field] = "true";
        else delete root.dataset[field];
    };
    target.addEventListener("keydown", event => update(event, true));
    target.addEventListener("keyup", event => update(event, false));
    target.addEventListener("blur", clear);
    return clear;
}
