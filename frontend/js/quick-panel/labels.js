import {isFolder} from "./layout.js";
import {tr} from "./strings.js";

/** A group's title as it says something, or the name the panel gives an
 *  unnamed one so that lists, flyouts and feedback can tell groups apart:
 *  where it stands, as row and column. The fallback is display only — it is
 *  never stored, never synced and never typed into the rename field. */
export function groupName(layout, group) {
    if (!group) return "";
    const groups = layout?.groups ?? [];
    const others = groups.filter(item => item.id !== group.id && item.title === group.title).length;
    if (group.title) {
        return others ? tr("namedGroupAt", {title: group.title, row: group.rect.y + 1, column: group.rect.x + 1})
            : group.title;
    }
    return tr("unnamedGroupAt", {
        row: group.rect.y + 1, column: group.rect.x + 1,
        more: others > 0 ? tr("unnamedGroupMore", {count: others}) : "",
    });
}

export function placeLabel(layout, place) {
    if (place.kind === "dock") return tr("dockPlace", {index: place.index + 1});
    const area = layout.groups.find(group => group.id === place.group);
    const areaName = area ? groupName(layout, area) : tr("grid");
    if (isFolder(area)) return tr("folderPlace", {area: areaName, index: place.x + 1});
    return tr("gridPlace", {area: areaName, x: place.x + 1, y: place.y + 1});
}

const UNDO = {
    add: "undoAdd", drop: "undoDrop", remove: "undoRemove", dissolve: "undoDissolve",
    move: "undoMove", resize: "undoResize", rename: "undoRename", group: "undoGroup",
    folder: "undoFolder", fold: "undoFold", expand: "undoExpand", mode: "undoMode",
    workspace: "undoWorkspace", rebind: "undoRebind",
    create_folder: "undoFolder", set_group_mode: "undoMode",
    fold_group: "undoFold", expand_group: "undoExpand",
};

/** Name the edit `Ctrl+Z` would reverse, e.g. for a toast or menu item. */
export const undoLabel = info => tr(UNDO[info?.kind] ?? "undo", {count: info?.count});
