import {getLang} from "../i18n/index.js";

const labels = {
    title: ["快捷面板", "Quick Panel"], add: ["添加", "Add"], newGroup: ["新建分组", "New group"],
    lock: ["锁定布局", "Lock layout"], unlock: ["解锁布局", "Unlock layout"], close: ["关闭", "Close"],
    more: ["更多", "More"], grid: ["未分组网格", "Ungrouped grid"], dock: ["Dock", "Dock"],
    application: ["应用快捷方式", "App shortcut"], file: ["文件", "File"], directory: ["文件夹", "Folder"],
    open: ["打开", "Open"], retry: ["重试", "Retry"], reveal: ["打开所在位置", "Show in File Explorer"],
    copy: ["复制目标路径", "Copy target path"], rebind: ["重新定位", "Relocate"], rename: ["重命名", "Rename"],
    resize: ["调整大小", "Resize"], move: ["移动到", "Move to"], remove: ["移除快捷方式", "Remove shortcut"],
    reset: ["重置窗口大小", "Reset window size"], addToGroup: ["向组内添加", "Add to group"],
    moveGroup: ["移动分组", "Move group"], dissolve: ["解散分组", "Dissolve group"], undo: ["撤销", "Undo"],
    removed: ["已移除快捷方式", "Shortcut removed"], placed: ["已放到 {place}", "Placed in {place}"],
    copied: ["已复制目标路径", "Target path copied"], copyFailed: ["复制失败，请重试", "Copy failed. Try again."],
    targetMissing: ["目标不可用", "Unavailable"], source: ["目标路径", "Target path"], viewSource: ["查看来源", "View target path"],
    place: ["位置", "Location"], column: ["列", "Column"], row: ["行", "Row"],
    width: ["宽（格）", "Width (cells)"], height: ["高（格）", "Height (cells)"], span: ["大小", "Size"],
    position: ["插入位置", "Insert position"], name: ["名称", "Name"], cancel: ["取消", "Cancel"],
    confirm: ["确认", "Confirm"], choose: ["选择目标", "Choose a target"], pickAgain: ["另选目标", "Choose another"],
    duplicate: ["这个目标已在面板上。", "This target is already on the panel."],
    showExisting: ["查看已有卡片", "Show existing shortcut"], addAgain: ["仍然添加", "Add anyway"],
    expand: ["向下扩展网格", "Extend grid down"], expandRight: ["向右扩展网格", "Extend grid right"],
    noSpace: ["此处无法放置，请选择其他位置。", "Choose another position. This one does not fit."],
    restorePosition: ["原位置已被占用，请为快捷方式选择位置。", "The original position is occupied. Choose another."],
    dissolveCount: ["将 {count} 个快捷方式移到未分组网格。", "Move {count} shortcuts to the ungrouped grid."],
    dissolveSpace: ["请为每张卡片选择无冲突的位置。", "Choose a free position for each shortcut."],
    recovery: ["布局读取失败。可查看上一版布局并恢复备份。", "Layout could not be read. You can view and restore the previous layout."],
    unreadable: ["无法读取布局。请检查快捷面板数据后重启 Blink。", "The layout is unreadable. Check the Quick Panel data and restart Blink."],
    newer: ["此布局需要更新版本的 Blink。", "This layout requires a newer version of Blink."],
    restore: ["恢复备份", "Restore backup"], loadFailed: ["读取面板失败，请重试。", "Could not load the panel. Try again."],
    saveFailed: ["保存布局失败，请重试。", "Could not save the layout. Try again."],
    stale: ["布局已更新，请重试。", "The layout has changed. Try again."],
    locked: ["布局已锁定。", "The layout is locked."],
    openFailed: ["系统未能打开目标。", "Windows could not open this target."],
    invalidTarget: ["目标已移动或暂时无法访问。", "The target moved or is temporarily unavailable."],
    invalidLayout: ["布局无效，请检查名称和位置。", "Check the name and position."],
    dockPlace: ["Dock · 第 {index} 格", "Dock · slot {index}"],
    gridPlace: ["{area} · 第 {x} 列，第 {y} 行", "{area} · column {x}, row {y}"],
};

export function tr(key, args = {}) {
    const pair = labels[key];
    const text = pair?.[getLang() === "zh" ? 0 : 1] ?? key;
    return text.replace(/\{(\w+)\}/g, (_, name) => String(args[name] ?? ""));
}
