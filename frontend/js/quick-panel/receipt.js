import {invoke, quickPanelReceiptAction, quickPanelReceiptReady} from "../shared/api.js";
import {applyI18nFromConfigData} from "../i18n/index.js";
import {applyThemeFromConfig} from "../shared/theme.js";
import {ensureSpriteLoaded, renderIcon} from "../shared/icon.js";
import {tr} from "./strings.js";

const message = document.getElementById("receipt-status");
const view = document.getElementById("receipt-view");
const restore = document.getElementById("receipt-restore");
const dismiss = document.getElementById("receipt-dismiss");
let current = null;
let pending = false;
let timer;

function expire() {
    clearTimeout(timer);
    if (current && !pending) timer = setTimeout(() => void act("dismiss"), 9000);
}

async function act(action) {
    if (!current || pending) return;
    const receipt = current;
    pending = true;
    clearTimeout(timer);
    try {
        await quickPanelReceiptAction(receipt.version, action);
        if (current === receipt) current = null;
    } catch {
        if (current === receipt) message.textContent = tr("restoreImageFailed");
    } finally {
        if (current === receipt || !current) pending = false;
    }
}

window.showStageReceipt = receipt => {
    current = receipt;
    pending = false;
    message.textContent = tr("imageStaged");
    view.textContent = tr("viewInPanel");
    restore.textContent = tr("showDesktopImage");
    dismiss.setAttribute("aria-label", tr("close"));
    expire();
};
view.addEventListener("click", () => void act("view"));
restore.addEventListener("click", () => void act("restore"));
dismiss.addEventListener("click", () => void act("dismiss"));
document.addEventListener("keydown", event => {
    if (event.key === "Escape") void act("dismiss");
});
document.body.addEventListener("pointerenter", () => clearTimeout(timer));
document.body.addEventListener("pointerleave", expire);
document.body.addEventListener("focusin", () => clearTimeout(timer));
document.body.addEventListener("focusout", event => {
    if (!document.body.contains(event.relatedTarget)) expire();
});

await Promise.all([
    ensureSpriteLoaded().catch(() => {}),
    invoke("get_config").then(applyI18nFromConfigData).catch(() => {}),
    applyThemeFromConfig(),
]);
dismiss.append(renderIcon("x"));
await quickPanelReceiptReady();
