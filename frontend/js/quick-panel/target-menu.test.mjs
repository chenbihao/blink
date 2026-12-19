import assert from "node:assert/strict";
import {test} from "node:test";
import {installPanel} from "./panel-test-support.mjs";

// The rows a card's menu starts with, for each kind of thing a card can be
// bound to. They are built by the real module over the real strings. What a
// row does is recorded, not run: opening and copying belong to the entry module.
installPanel();
const {targetItems} = await import("./target-menu.js");
const {isShortcut} = await import("./targets.js");
const {setLang} = await import("../i18n/index.js");

const shortcut = {kind: "application", path: "C:\\Tools\\Tool.lnk"};
const program = {kind: "application", path: "C:\\Tools\\tool.exe"};
const file = {kind: "file", path: "C:\\Users\\me\\report.docx"};
const folder = {kind: "directory", path: "C:\\Users\\me\\projects"};
const packaged = {kind: "shell_application", app_id: "P_p!App"};
const web = {kind: "web", url: "https://example.com/"};

/** The rows for a card, with what each asks of the entry module when it is chosen, in order. */
function menu(options = {}) {
    const asked = [];
    const act = name => () => asked.push(name);
    const rows = targetItems(options, {
        open: intent => asked.push(`open:${intent}`),
        locate: act("locate"), rebind: act("rebind"), review: act("review"), showSource: act("showSource"),
        copyPath: act("copyPath"), copyTarget: act("copyTarget"),
    }).filter(row => !row.separator);
    return {
        labels: rows.map(row => row.label),
        /** What choosing each row in turn asks for. */
        runs: () => {
            const done = rows.map(row => {
                row.run();
                return asked.at(-1);
            });
            assert.equal(asked.length, rows.length, "each row asks for exactly one thing");
            return done;
        },
    };
}

test("only a shortcut file stands for something else", () => {
    assert.equal(isShortcut(shortcut), true);
    // A shortcut kept as a plain file is opened the same way, so it counts too.
    assert.equal(isShortcut({kind: "file", path: "C:\\old\\Tool.LNK"}), true);
    for (const target of [program, file, folder, packaged, web, undefined]) {
        assert.equal(isShortcut(target), false, JSON.stringify(target));
    }
});

test("a shortcut card shows and copies what it points to, as well as the file itself", () => {
    const card = menu({target: shortcut});
    assert.deepEqual(card.labels, [
        "打开", "打开所在位置", "打开目标所在位置", "重新定位", "复制快捷方式路径", "复制目标路径",
    ]);
    assert.deepEqual(card.runs(), [
        "open:open", "open:reveal", "open:reveal_target", "rebind", "copyPath", "copyTarget",
    ]);
});

test("cards that are not shortcuts keep the rows they had", () => {
    const withALocation = ["打开", "打开所在位置", "重新定位", "复制目标路径"];
    for (const target of [program, file, folder]) {
        const card = menu({target});
        assert.deepEqual(card.labels, withALocation, JSON.stringify(target));
        assert.deepEqual(card.runs(), ["open:open", "open:reveal", "rebind", "copyPath"]);
    }
    // A packaged app has no file to show, and a web card edits and copies its address.
    assert.deepEqual(menu({target: packaged}).labels, ["打开", "重新定位", "复制目标路径"]);
    assert.deepEqual(menu({target: web}).labels, ["打开", "编辑网址", "复制网址"]);
    assert.deepEqual(menu({target: web}).runs(), ["open:open", "rebind", "copyPath"]);
});

test("a card that failed to open is offered to try again, and can still be copied", () => {
    const card = menu({target: shortcut, failed: true});
    assert.deepEqual(card.labels, ["重试", "重新定位", "查看来源", "复制快捷方式路径", "复制目标路径"]);
    assert.deepEqual(card.runs(), ["open:open", "locate", "showSource", "copyPath", "copyTarget"]);
    // A card with nothing to open on this device is bound by a smart match.
    assert.deepEqual(menu({target: program, failed: true, locate: "smartMatch"}).labels,
        ["重试", "智能匹配", "查看来源", "复制目标路径"]);
    // It is bound afresh rather than edited, whatever kind of target it had.
    assert.deepEqual(menu({target: web, failed: true}).runs(), ["open:open", "locate", "showSource", "copyPath"]);
});

test("a card with nothing bound to it is offered one", () => {
    assert.deepEqual(menu({target: undefined}).labels, ["重新定位"]);
    // A shared target that waits for review comes first.
    assert.deepEqual(menu({target: undefined, pending: true}).labels, ["查看并确认共享目标", "重新定位"]);
});

test("the rows are said in English too", () => {
    setLang("en");
    try {
        assert.deepEqual(menu({target: shortcut}).labels, [
            "Open", "Show in File Explorer", "Show target in File Explorer", "Relocate",
            "Copy shortcut path", "Copy target path",
        ]);
        assert.deepEqual(menu({target: shortcut, failed: true}).labels,
            ["Retry", "Relocate", "View target path", "Copy shortcut path", "Copy target path"]);
        assert.deepEqual(menu({target: web}).labels, ["Open", "Edit URL", "Copy URL"]);
    } finally {
        setLang("zh");
    }
});
