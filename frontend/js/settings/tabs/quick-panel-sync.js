import {t} from "../../i18n/index.js";
import {syncQuickPanel} from "../../shared/api.js";
import {normalizeError} from "../../shared/tauri.js";

const state = {enabled: null, busy: false, preview: null, status: null};
const label = (key, values) => t(`sync.panel.${key}`, values);
const html = value => String(value).replace(/[&<>"']/g, character =>
    ({"&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;"})[character]);

export function initQuickPanelSync() {
    void run({kind: "status"});
}

export function invalidateQuickPanelSync() {
    if (!state.preview) return;
    state.preview = null;
    state.status = {key: "panel_sync_stale", error: true};
    renderQuickPanelSync();
}

export function renderQuickPanelSync() {
    const host = document.getElementById("quick-panel-sync");
    if (!host) return;
    const focused = document.activeElement?.dataset?.panelSync;
    const disabled = state.busy ? "disabled" : "";
    const preview = state.preview;
    host.innerHTML = `
        <div class="sync-subhead">${label("title")}</div>
        <p class="extension-desc">${label("hint")}</p>
        <label class="sync-panel-toggle">
            <input type="checkbox" data-panel-sync="enabled"
                ${state.enabled ? "checked" : ""} ${state.enabled === null ? "disabled" : disabled}>
            ${label("enabled")}
        </label>
        ${state.enabled ? `
            ${preview ? renderPreview(preview, disabled) : ""}
            <div class="sync-actions">
                <button type="button" class="btn-small" data-panel-sync="preview" ${disabled}>${label("preview")}</button>
                ${preview ? `<button type="button" class="btn-small" data-panel-sync="cancel" ${disabled}>${label("close")}</button>` : ""}
            </div>` : ""}
        ${state.enabled === null && state.status?.error ? `
            <button type="button" class="btn-small" data-panel-sync="status" ${disabled}>${label("retry")}</button>` : ""}
        <p class="network-status ${state.status?.error ? "network-status-error" : ""}" aria-live="polite"
            ${!state.busy && !state.status ? "hidden" : ""}>${statusText()}</p>`;
    host.querySelectorAll("[data-panel-sync]").forEach(control => {
        control.addEventListener(control.tagName === "INPUT" ? "change" : "click",
            () => interact(control, host));
    });
    if (focused && !state.busy) {
        [...host.querySelectorAll("[data-panel-sync]")].find(button => button.dataset.panelSync === focused)
            ?.focus({preventScroll: true});
    }
}

function statusText() {
    if (state.busy) return label("busy");
    if (!state.status) return "";
    const {key, message, revision} = state.status;
    if (key === "sync_not_configured") return t("sync.err.incomplete");
    const translated = label(key, {revision});
    return html(translated === `sync.panel.${key}` ? message : translated);
}

function renderPreview(preview, disabled) {
    const {local, remote, result, upload, conflicts} = preview;
    const changedTargets = incomingTargets(local, result ?? remote);
    const blocked = conflicts.some(conflict => conflict.field === "geometry" && !conflict.local && !conflict.remote);
    return `
        <div class="sync-panel-preview">
            ${preview.recovered ? `<p class="extension-desc">${label("recovered")}</p>` : ""}
            ${preview.recovery_review ? `<p class="extension-desc">${label("recovery_review")}</p>` : ""}
            ${preview.unchanged ? `<p>${label("unchanged")}</p>` : ""}
            ${preview.first ? `<p>${label(remote ? "first" : "empty_remote")}</p>` : ""}
            ${layoutDetails("local", local)}
            ${remote ? layoutDetails("remote", remote, preview.remote_revision) : ""}
            ${preview.first && remote ? `
                <div class="sync-actions">
                    ${button("use_local", disabled, preview.direction === "local")}
                    ${button("use_remote", disabled, preview.direction === "remote")}
                </div>` : ""}
            ${conflicts.map((conflict, index) => renderConflict(conflict, index, preview, disabled)).join("")}
            ${blocked ? `<p role="status">${label("geometry_no_space")}</p>`
                : conflicts.length ? button("resolve", disabled) : ""}
            ${upload ? layoutDetails("upload", upload, undefined, true)
                : result && !preview.unchanged ? layoutDetails("result", result, undefined, true) : ""}
            ${changedTargets.length ? `
                <h4>${label("changed_targets")}</h4>
                <ul class="sync-panel-list">${changedTargets.map(card =>
                    `<li>${html(card.title)} <span>${html(targetText(card.target))}</span></li>`).join("")}</ul>` : ""}
            ${result && !preview.unchanged ? `
                <div class="sync-actions">
                    <button type="button" class="btn-primary" data-panel-sync="commit" ${disabled}>
                        ${label(upload ? "upload_confirm" : "apply_confirm")}
                    </button>
                </div>` : ""}
        </div>`;
}

function button(key, disabled, pressed) {
    const aria = pressed === undefined ? "" : `aria-pressed="${pressed}"`;
    return `<button type="button" class="btn-small" data-panel-sync="${key}" ${aria} ${disabled}>${label(key)}</button>`;
}

function layoutDetails(key, layout, revision, open = false) {
    const {groups, cards, dock} = layout;
    const cardValues = Object.values(cards);
    const groupValues = Object.values(groups);
    const count = label("counts", {groups: groupValues.length, cards: cardValues.length, dock: dock.length});
    const head = revision === undefined ? label(key) : label(key, {revision});
    const grid = cardValues.filter(card => card.place.kind === "grid");
    const rows = [...groupValues.map(group => [group.title, shapeText(group)]),
        ...grid.map(card => [card.title, cardText(card, layout)]),
        ...dock.map((id, index) => [cards[id].title, `Dock #${index + 1} · ${targetText(cards[id].target)}`])];
    return `
        <details ${open ? "open" : ""}>
            <summary>${head} · ${count}</summary>
            <ul class="sync-panel-list">${rows.map(([name, detail]) =>
                `<li>${html(name)} <span>${html(detail)}</span></li>`).join("")}</ul>
        </details>`;
}

function incomingTargets(local, result) {
    return Object.entries(result?.cards ?? {}).filter(([id, card]) => {
        const before = local.cards[id]?.target;
        const after = card.target;
        return before ? before.kind !== after.kind || before.url !== after.url || before.app_id !== after.app_id
            : !!(after.url || after.app_id);
    }).map(([, card]) => card);
}

function targetText(target) {
    const identity = target.url ?? target.app_id;
    return [label(target.kind), identity].filter(Boolean).join(" · ");
}

// A group's shape is its rect and, since format 2, whether it is a folder.
// Snapshots saved before that still come through as a bare rect.
function shapeText(shape) {
    const rect = shape.rect ?? shape;
    const mode = shape.display_mode;
    return [rectText(rect), mode && mode !== "expanded" ? label(`mode_${mode}`) : ""].filter(Boolean).join(" · ");
}

function placeText(place, layout) {
    if (place.kind === "dock") return "Dock";
    const group = layout?.groups[place.group];
    const title = group?.title;
    // A folder holds a list: a member has a position in it, not a cell.
    if (group?.display_mode && group.display_mode !== "expanded") {
        return [title, label("folder_position", {index: place.x + 1})].filter(Boolean).join(" · ");
    }
    return [title, label("position", {x: place.x + 1, y: place.y + 1})].filter(Boolean).join(" · ");
}

function rectText(rect) {
    return `${label("position", {x: rect.x + 1, y: rect.y + 1})} · ${rect.w}×${rect.h}`;
}

function cardText(card, layout) {
    return `${placeText(card.place, layout)} · ${card.span.w}×${card.span.h} · ${targetText(card.target)}`;
}

function renderConflict(conflict, index, preview, disabled) {
    const {field, title} = conflict;
    return `
        <fieldset class="sync-conflict-row">
            <legend>${title ? html(title) + " · " : ""}${label(field === "title" ? "title_conflict" : field)}</legend>
            <div class="sync-panel-choices">
                ${["local", "remote"].map(side => `
                    <label><input type="radio" name="panel-sync-choice-${index}" value="${side}"
                        ${field === "geometry" && !conflict[side] ? "disabled" : disabled}>
                        ${label(side === "local" ? "keep_local" : "keep_remote")}
                        <span>${html(conflictText(field, conflict[side], preview[side]))}</span>
                    </label>`).join("")}
            </div>
        </fieldset>`;
}

function conflictText(field, value, layout) {
    if (field === "geometry") return label(value ? "geometry_side" : "geometry_unavailable");
    if (value === null) return label("deleted");
    switch (field) {
        case "group": return `${value.title} · ${shapeText(value)}`;
        case "card": return `${value.title} · ${cardText(value, layout)}`;
        case "group_rect": return shapeText(value);
        case "place": return placeText(value, layout);
        case "span": return `${value.w}×${value.h}`;
        case "target": return targetText(value);
        case "dock": return value.map(id => layout.cards[id]?.title).filter(Boolean).join(" → ");
        default: return value;
    }
}

function interact(control, host) {
    if (state.busy) return;
    const kind = control.dataset.panelSync;
    const token = state.preview?.token;
    switch (kind) {
        case "enabled":
            void run({kind: "set_enabled", enabled: control.checked});
            break;
        case "use_local":
        case "use_remote":
            void run({kind: "resolve", token, direction: kind === "use_local" ? "local" : "remote"});
            break;
        case "resolve": {
            const choices = {};
            for (const [index, conflict] of state.preview.conflicts.entries()) {
                const chosen = host.querySelector(`[name="panel-sync-choice-${index}"]:checked`)?.value;
                if (!chosen) {
                    host.querySelector(`[name="panel-sync-choice-${index}"]`)?.focus();
                    return;
                }
                choices[conflict.key] = chosen;
            }
            // The backend recomputes the result before the final confirmation.
            void run({kind, token, choices});
            break;
        }
        case "cancel":
            state.preview = null;
            state.status = null;
            renderQuickPanelSync();
            host.querySelector('[data-panel-sync="preview"]')?.focus();
            break;
        case "commit":
            void run({kind, token});
            break;
        default:
            void run({kind});
    }
}

async function run(request) {
    const host = document.getElementById("quick-panel-sync");
    const restoreFocus = host?.contains(document.activeElement);
    state.busy = true;
    state.status = null;
    renderQuickPanelSync();
    try {
        const result = await syncQuickPanel(request);
        switch (request.kind) {
            case "commit":
                state.preview = null;
                state.status = {key: "done", revision: result.revision};
                break;
            case "preview":
            case "resolve":
                state.preview = result;
                break;
            default:
                state.enabled = result.enabled;
                state.preview = null;
        }
    } catch (error) {
        const {code, message} = normalizeError(error);
        state.preview = null;
        state.status = {key: code, message, error: true};
    } finally {
        state.busy = false;
        renderQuickPanelSync();
        if (restoreFocus && document.activeElement === document.body) focusNext(request.kind);
    }
}

function focusNext(kind) {
    const host = document.getElementById("quick-panel-sync");
    if (!host?.getClientRects().length) return;
    const preview = state.preview;
    const action = kind === "set_enabled" ? "enabled"
        : preview?.first && !preview.direction ? "use_remote"
            : host.querySelector('[data-panel-sync="commit"]') ? "commit" : "preview";
    const control = host.querySelector('input[name="panel-sync-choice-0"]:enabled')
        ?? host.querySelector(`[data-panel-sync="${action}"]`);
    control?.focus({preventScroll: true});
}
