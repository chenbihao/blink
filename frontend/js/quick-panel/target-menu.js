import {tr} from "./strings.js";
import {isShortcut} from "./targets.js";

/**
 * The rows of a card's menu that act on what the card opens, ahead of the rows
 * that change the card itself.
 *
 * `target` is what the card is bound to on this device. A card without a
 * binding is offered one, after a review when its shared target waits for one
 * (`pending`). A card that failed to open last time is offered to try again and
 * says where it points; what it is bound to can still be copied. `locate` names
 * the row that binds by hand a card that has nothing to open: a smart match, or
 * a plain relocation.
 *
 * `actions` are the entry module's: `open(intent)` opens the card, or shows it
 * or what it points to in File Explorer (`open` / `reveal` / `reveal_target`);
 * `locate` binds a card that has nothing to open, and `rebind` changes what a
 * working card is bound to; `review` and `showSource` open its dialogs;
 * `copyPath` copies where the card is bound, and `copyTarget` where its
 * shortcut points.
 */
export function targetItems({target, pending = false, failed = false, locate = "rebind"}, actions) {
    const row = (key, run) => ({label: tr(key), run});
    if (!target) {
        return [
            ...(pending ? [row("reviewShared", actions.review)] : []),
            row(locate, actions.locate),
        ];
    }
    // A shortcut file stands for something else. What it points to has its own
    // place to show and its own path to copy; the host reads both from the file.
    const shortcut = isShortcut(target);
    const web = target.kind === "web";
    const copyRows = [
        row(web ? "copyUrl" : shortcut ? "copyShortcut" : "copy", actions.copyPath),
        ...(shortcut ? [row("copy", actions.copyTarget)] : []),
    ];
    if (failed) {
        return [
            row("retry", () => actions.open("open")),
            row(locate, actions.locate),
            row("viewSource", actions.showSource),
            {separator: true},
            ...copyRows,
        ];
    }
    return [
        row("open", () => actions.open("open")),
        ...(target.path ? [
            row("reveal", () => actions.open("reveal")),
            ...(shortcut ? [row("revealTarget", () => actions.open("reveal_target"))] : []),
        ] : []),
        {separator: true},
        row(web ? "editUrl" : "rebind", actions.rebind),
        ...copyRows,
    ];
}
