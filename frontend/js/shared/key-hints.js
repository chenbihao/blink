//! 按住修饰键时在根元素上做标记，样式据此显示键位角标（`.kbd-hint`，见 components/kbd.css）。
//!
//! 截图工具栏（0.23.19）用它显示工具按钮的 Alt / Ctrl 编号，工作台 Dock（0.31.24）用
//! 同一约定显示图标的 `Alt+1` ~ `Alt+9`：根元素带 `data-alt-down` / `data-ctrl-down`，
//! 从 keydown 到 keyup，失焦时清掉。
//!
//! Alt 的 keydown 会被拦下：WebView2 里单独按 Alt 会把键盘交给窗口菜单，keyup 随之
//! 丢失，角标就摘不掉。Ctrl 不拦，输入框里的原生操作照旧。
//!
//! 键是在别的窗口按下时（按住 `Alt+W` 打开工作台），页面见不到那次 keydown：宿主在
//! 交接键盘时告知哪些修饰键仍按着，`reportHeldModifiers` 照着标记。此后 keyup 照常
//! 清掉；任何不带该修饰键的按键事件也会清掉，免得键恰好在宿主读取与页面收到之间
//! 松开时留下假标记。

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
        if (field) {
            // Not this surface's to act on now: the key is left exactly as it came.
            if (down && !accept(event)) return;
            // 抑制 WebView2 Alt 菜单激活，避免吞 keyup；Ctrl 保留原生输入行为。
            if (event.key === "Alt" && (down || root.dataset[field])) event.preventDefault();
            if (down) root.dataset[field] = "true";
            else delete root.dataset[field];
            return;
        }
        // Any key event says which modifiers are down. One that comes without a modifier
        // marked here means the key is up already, and the mark must not outlive it.
        if (root.dataset.altDown && !event.altKey) delete root.dataset.altDown;
        if (root.dataset.ctrlDown && !event.ctrlKey) delete root.dataset.ctrlDown;
    };
    target.addEventListener("keydown", event => update(event, true));
    target.addEventListener("keyup", event => update(event, false));
    target.addEventListener("blur", clear);
    return clear;
}

/**
 * Mark the modifiers the host reports as already held as the surface appears.
 *
 * The key went down in another window — Alt held through `Alt+W`, which opens
 * the Workbench — and this page never sees that keydown: the host, which follows
 * the physical key, says what is down as it hands the keyboard over. From then
 * on the mark is as if the page had seen the keydown. It is for a page that has
 * the keyboard: the keyup only ever reaches the page that has it.
 */
export function reportHeldModifiers(root, {alt = false, ctrl = false} = {}) {
    if (alt) root.dataset.altDown = "true";
    if (ctrl) root.dataset.ctrlDown = "true";
}
