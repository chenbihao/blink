import {isFolder} from "./layout.js";
import {tr} from "./strings.js";

export function placeLabel(layout, place) {
    if (place.kind === "dock") return tr("dockPlace", {index: place.index + 1});
    const area = layout.groups.find(group => group.id === place.group);
    if (isFolder(area)) return tr("folderPlace", {area: area.title, index: place.x + 1});
    return tr("gridPlace", {area: area?.title ?? tr("grid"), x: place.x + 1, y: place.y + 1});
}

const UNDO = {
    add: "undoAdd", drop: "undoDrop", remove: "undoRemove", dissolve: "undoDissolve",
    move: "undoMove", resize: "undoResize", rename: "undoRename", group: "undoGroup",
    folder: "undoFolder", mode: "undoMode", workspace: "undoWorkspace", rebind: "undoRebind",
    create_folder: "undoFolder", set_group_mode: "undoMode",
};

/** Name the edit `Ctrl+Z` would reverse, e.g. for a toast or menu item. */
export const undoLabel = info => tr(UNDO[info?.kind] ?? "undo", {count: info?.count});
