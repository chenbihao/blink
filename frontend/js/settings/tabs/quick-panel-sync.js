import {matchQuickPanelTargets, syncQuickPanel} from "../../shared/api.js";
import {t} from "../../i18n/index.js";
import {normalizeError} from "../../shared/tauri.js";
import {conflictCard, escapeHtml, pill, statusBanner, syncModule} from "./sync-shared.js";

// The Quick Panel layout is synced from a module card with the same shape as
// the one preferences are synced from (sync.js). Its preview leads with what
// would change; the full listing is folded away under it.

const state = {
    enabled: null, revision: null, busy: false, preview: null,
    status: null,
    // Cards a commit leaves for this device to find targets for.
    unbound: 0,
};
const label = (key, values) => t(`sync.panel.${key}`, values);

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
    host.innerHTML = syncModule({
        icon: "grid-3x3",
        title: label("title"),
        pills: statusPill(),
        desc: label("hint"),
        last: lastSynced(),
        head: head(),
        body: body(),
    });
    host.querySelectorAll("[data-panel-sync]").forEach((control) => {
        control.addEventListener(control.tagName === "INPUT" ? "change" : "click",
            () => interact(control, host));
    });
    if (focused && !state.busy) {
        [...host.querySelectorAll("[data-panel-sync]")].find(button => button.dataset.panelSync === focused)
            ?.focus({preventScroll: true});
    }
}

/** The module's status: what is waiting for the user, or how its last request went. */
function statusPill() {
    const preview = state.preview;
    if (state.enabled === null) return "";
    if (state.busy) return pill(label("busy"));
    if (!state.enabled) return pill(t("sync.state.disabled"));
    if (preview?.unchanged) return pill(t("sync.state.fresh"), "ok");
    if (preview?.conflicts?.length) return pill(t("sync.state.pending"), "warn");
    if (preview?.first) return pill(t("sync.state.first"), "warn");
    if (preview) {
        const diff = diffLayouts(preview.local, preview.result ?? preview.remote);
        return pill(t("sync.state.changes", {count: diff.added + diff.changed + diff.removed}), "warn");
    }
    if (state.revision != null) return pill(t("sync.state.synced", {revision: state.revision}), "ok");
    return pill(t("sync.state.never"));
}

function lastSynced() {
    if (!state.enabled) return "";
    return state.revision != null ? label("last", {revision: state.revision}) : t("sync.run.never");
}

/** The switch that turns syncing on, and the one action the module always has. */
function head() {
    const disabled = state.busy ? "disabled" : "";
    return `
        <label class="sync-toggle">
          <span>${label("enabled")}</span>
          <span class="switch">
            <input type="checkbox" data-panel-sync="enabled"
                ${state.enabled ? "checked" : ""} ${state.enabled === null ? "disabled" : disabled} />
            <span class="slider"></span>
          </span>
        </label>
        <div class="sync-actions">
          ${state.enabled ? `<button type="button" class="btn-small" data-panel-sync="preview" ${disabled}>${label("preview")}</button>` : ""}
        </div>`;
}

function body() {
    const disabled = state.busy ? "disabled" : "";
    const text = statusText();
    return `
        ${text ? statusBanner(text, state.status?.error ? "error" : state.status?.key === "done" ? "ok" : "") : ""}
        ${state.enabled === null && state.status?.error ? `
            <button type="button" class="btn-small" data-panel-sync="status" ${disabled}>${label("retry")}</button>` : ""}
        ${state.enabled && state.preview ? renderPreview(state.preview) : ""}
        ${state.status?.key === "done" && state.unbound > 0 ? `
            <div class="sync-actions">
              <button type="button" class="btn-primary" data-panel-sync="match" ${disabled}>${label("match", {count: state.unbound})}</button>
            </div>` : ""}`;
}

function statusText() {
    if (state.busy) return label("busy");
    if (!state.status) return "";
    const {key, message, revision} = state.status;
    if (key === "sync_not_configured") return t("sync.err.incomplete");
    const translated = label(key, {revision, message});
    return translated === `sync.panel.${key}` ? message : translated;
}

function renderPreview(preview) {
    const {local, remote, result, upload, conflicts} = preview;
    const disabled = state.busy ? "disabled" : "";
    const blocked = conflicts.some((conflict) => conflict.field === "geometry" && !conflict.local && !conflict.remote);
    return `
        <div class="sync-panel-preview">
          ${diffPills(local, result ?? remote ?? local)}
          ${preview.recovered ? `<p class="extension-desc">${label("recovered")}</p>` : ""}
          ${preview.recovery_review ? `<p class="extension-desc">${label("recovery_review")}</p>` : ""}
          ${preview.unchanged ? `<p class="extension-desc">${label("unchanged")}</p>` : ""}
          ${preview.first ? `<p class="extension-desc">${label(remote ? "first" : "empty_remote")}</p>` : ""}
          ${preview.first && remote ? `
              <div class="sync-actions">
                ${button("use_local", disabled, preview.direction === "local")}
                ${button("use_remote", disabled, preview.direction === "remote")}
              </div>` : ""}
          ${conflicts.length ? `<div class="sync-conflicts">${
              conflicts.map((conflict, index) => renderConflict(conflict, index, preview)).join("")}</div>` : ""}
          ${blocked ? statusBanner(label("geometry_no_space"), "warn")
              : conflicts.length ? `<div class="sync-actions">${button("resolve", disabled)}</div>` : ""}
          <div class="sync-actions">
            ${result && !preview.unchanged ? `
                <button type="button" class="btn-primary" data-panel-sync="commit" ${disabled}>
                  ${label(upload ? "upload_confirm" : "apply_confirm")}
                </button>` : ""}
            ${button("close", disabled)}
          </div>
          ${details(preview)}
        </div>`;
}

/** What the sync would change, before anything else: the counts of a card-level diff. */
function diffPills(local, result) {
    const diff = diffLayouts(local, result);
    const pills = [
        [diff.added, "added", "ok"], [diff.changed, "changed", ""], [diff.removed, "removed", "error"],
        [diff.review, "review", "warn"], [diff.other, "other", ""],
    ].filter(([count]) => count > 0).map(([count, key, kind]) => pill(t(`sync.diff.${key}`, {count}), kind));
    return `<div class="sync-pills" role="group" aria-label="${t("sync.diff.label")}">${
        pills.join("") || pill(t("sync.diff.none"))}</div>`;
}

/** Everything the preview knows, folded away: the three layouts and the targets to review. */
function details(preview) {
    const {local, remote, result, upload} = preview;
    const changedTargets = incomingTargets(local, result ?? remote);
    return `
        <details class="sync-details">
          <summary>${label("details")}</summary>
          ${layoutDetails("local", local)}
          ${remote ? layoutDetails("remote", remote, preview.remote_revision) : ""}
          ${upload ? layoutDetails("upload", upload)
              : result && !preview.unchanged ? layoutDetails("result", result) : ""}
          ${changedTargets.length ? `
              <h4>${label("changed_targets")}</h4>
              <ul class="sync-panel-list">${changedTargets.map(card =>
                  `<li>${escapeHtml(card.title)} <span>${escapeHtml(targetText(card.target))}</span></li>`).join("")}</ul>` : ""}
        </details>`;
}

function button(key, disabled, pressed) {
    const aria = pressed === undefined ? "" : `aria-pressed="${pressed}"`;
    return `<button type="button" class="btn-small" data-panel-sync="${key}" ${aria} ${disabled}>${label(key)}</button>`;
}

function layoutDetails(key, layout, revision) {
    const {groups, cards, dock} = layout;
    const cardValues = Object.values(cards);
    const groupValues = Object.values(groups);
    const count = label("counts", {groups: groupValues.length, cards: cardValues.length, dock: dock.length});
    const head = revision === undefined ? label(key) : label(key, {revision});
    const grid = cardValues.filter(card => card.place.kind === "grid");
    const rows = [...groupValues.map(group => [group.title, shapeText(group)]),
        ...grid.map(card => [card.title, cardText(card, layout)]),
        ...dock.map((id, index) => [cards[id]?.title ?? id, `Dock #${index + 1} · ${targetText(cards[id]?.target)}`])];
    return `
        <section class="sync-layout">
          <h4>${escapeHtml(head)} · ${escapeHtml(count)}</h4>
          <ul class="sync-panel-list">${rows.map(([name, detail]) =>
              `<li>${escapeHtml(name ?? "")} <span>${escapeHtml(detail ?? "")}</span></li>`).join("")}</ul>
        </section>`;
}

function incomingTargets(local, result) {
    return Object.entries(result?.cards ?? {}).filter(([id, card]) => {
        const before = local.cards[id]?.target;
        const after = card.target ?? {};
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

function renderConflict(conflict, index, preview) {
    const {field, title} = conflict;
    // A side with no room for the merged items cannot be taken.
    const side = (value, layout) => field === "geometry" && !value
        ? {text: label("geometry_unavailable"), unavailable: true}
        : {text: conflictText(field, value, layout)};
    return conflictCard({
        radio: `panel-sync-choice-${index}`,
        name: title || label("unnamed_group"),
        kind: label(field === "title" ? "title_conflict" : field),
        labels: [label("keep_local"), label("keep_remote")],
        local: side(conflict.local, preview.local),
        remote: side(conflict.remote, preview.remote),
    });
}

function conflictText(field, value, layout) {
    if (field === "geometry") return label("geometry_side");
    if (value === null) return label("deleted");
    switch (field) {
        case "title": return value === "" ? label("empty_title") : value;
        case "group": return `${value.title || label("unnamed_group")} · ${shapeText(value)}`;
        case "card": return `${value.title} · ${cardText(value, layout)}`;
        case "group_rect": return shapeText(value);
        case "place": return placeText(value, layout);
        case "span": return `${value.w}×${value.h}`;
        case "target": return targetText(value);
        case "dock": return value.map(id => layout.cards[id]?.title).filter(Boolean).join(" → ");
        default: return value;
    }
}

/**
 * What applying `result` in place of `local` changes: cards added, changed or
 * removed, the cards whose shared target is to be reviewed here, and how much
 * of the rest (groups, workspaces, the Dock) differs.
 */
export function diffLayouts(local, result) {
    const canonical = value => {
        if (Array.isArray(value)) return `[${value.map(canonical).join(",")}]`;
        if (value && typeof value === "object") {
            return `{${Object.keys(value).sort().map(key => `${JSON.stringify(key)}:${canonical(value[key])}`).join(",")}}`;
        }
        return JSON.stringify(value);
    };
    // The first workspace keeps its cards and groups at the top level; the others under their own entry.
    const of = (layout, kind) => new Map([
        ...Object.entries(layout?.[kind] ?? {}),
        ...(layout?.workspaces?.order ?? []).flatMap(id => Object.entries(layout.workspaces.items?.[id]?.[kind] ?? {})),
    ]);
    const changes = (before, after) => {
        let added = 0, changed = 0, removed = 0;
        for (const [id, item] of after) {
            if (!before.has(id)) added += 1;
            else if (canonical(before.get(id)) !== canonical(item)) changed += 1;
        }
        for (const id of before.keys()) if (!after.has(id)) removed += 1;
        return {added, changed, removed};
    };
    const entry = (layout, id) => layout?.workspaces?.items?.[id];
    // A workspace's titles, by identity: one that is renamed, added or gone counts once.
    const titlesOf = layout => new Map((layout?.workspaces?.order ?? [])
        .map(id => [id, entry(layout, id)?.title]));
    const orderOf = layout => layout?.workspaces?.order ?? [];
    const same = (a, b) => canonical(a) === canonical(b);
    const cards = changes(of(local, "cards"), of(result, "cards"));
    const groups = changes(of(local, "groups"), of(result, "groups"));
    const workspaces = changes(titlesOf(local), titlesOf(result));
    // A reordering says nothing once workspaces came or went.
    const reordered = !workspaces.added && !workspaces.removed && !same(orderOf(local), orderOf(result));
    return {
        ...cards,
        review: incomingTargets(local, result).length,
        other: groups.added + groups.changed + groups.removed
            + workspaces.added + workspaces.changed + workspaces.removed
            + Number(!same(local?.dock ?? [], result?.dock ?? []))
            + Number(reordered),
    };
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
        case "close":
            state.preview = null;
            state.status = null;
            renderQuickPanelSync();
            host.querySelector('[data-panel-sync="preview"]')?.focus();
            break;
        case "commit":
            void run({kind, token});
            break;
        case "match":
            void match(host);
            break;
        default:
            void run({kind});
    }
}

/** Open the panel on a review of what the cards a sync brought could open here. */
async function match(host) {
    state.busy = true;
    renderQuickPanelSync();
    try {
        if (!await matchQuickPanelTargets()) {
            state.unbound = 0;
            state.status = {key: "match_none"};
        }
    } catch (error) {
        state.unbound = 0;
        state.status = {key: "match_failed", message: normalizeError(error).message, error: true};
    } finally {
        state.busy = false;
        renderQuickPanelSync();
        host.querySelector('[data-panel-sync="match"]')?.focus({preventScroll: true});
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
                state.revision = result.revision;
                state.unbound = result.unbound ?? 0;
                state.status = {key: "done", revision: result.revision};
                break;
            case "preview":
            case "resolve":
                state.preview = result;
                break;
            default:
                state.enabled = result.enabled;
                // Only a status request says what was last synced; enabling does not.
                if (result.revision !== undefined) state.revision = result.revision;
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
