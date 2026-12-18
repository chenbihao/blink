import * as view from "./view.js";
import {editInline} from "./inline-edit.js";
import {action, control, option, text} from "./controls.js";
import {
    dockPlace, dropOutcome, firstFree, folderPlace, gridPlace, groupOf, isFolder, members, modeCandidate,
    previewCard, SINGLE,
} from "./layout.js";
import {placeLabel} from "./labels.js";
import {groupForm, placeForm} from "./place-form.js";
import {closePopover, keepClear, openPopover} from "./popover.js";
import {setLabel} from "./name-label.js";
import {eachLimit, needsMatch, suggestedChoice} from "./match.js";
import {tr} from "./strings.js";
import {sameTarget, targetLocation} from "./targets.js";
import {mountSearch} from "./search-picker.js";
import {chooseQuickPanelTarget, suggestQuickPanelTarget} from "../shared/api.js";

// The center modal is reserved for tasks that do not depend on the grid
// behind them: the search adder, trust reviews, reading a target and matching
// what cards without a binding here could open. Anything that previews a
// placement is an anchor popover instead.

// What a card shares, as the review of what it could be bound to names it.
const KIND = {file: "sharedFile", directory: "sharedFolder", application: "sharedApplication",
    shell_application: "sharedApplication", web: "sharedWebsite"};

const dialog = view.byId("dialog");
const form = view.byId("form");
const body = view.byId("dialog-body");
const actions = view.byId("dialog-actions");
const message = view.byId("dialog-message");
let submit;
let pending = false;
let cleanup = () => {};

function clearDialogContent() {
    cleanup();
    cleanup = () => {};
    view.clearPreview();
    view.resetCanvasExpansion();
}

form.addEventListener("submit", async event => {
    event.preventDefault();
    if (!submit || pending) return;
    pending = true;
    try { await submit(); } finally { pending = false; }
});
dialog.addEventListener("close", () => {
    if (!dialog.open) clearDialogContent();
});
dialog.addEventListener("cancel", event => {
    event.preventDefault();
    close();
});

export const isOpen = () => dialog.open;
export function close() {
    if (dialog.open) dialog.close();
    clearDialogContent();
}
export function error(value) {
    message.textContent = value;
}

const field = (label, node) => control(label, node, body);
const button = (label, run) => action(label, run, actions);
const paragraph = value => text(value, body);

function confirm(run, label = tr("confirm")) {
    submit = run;
    const element = view.button(label);
    element.type = "submit";
    element.classList.add("qp-primary");
    actions.append(element);
    return element;
}

function setup(label, {wide = false} = {}) {
    clearDialogContent();
    if (view.overflow.matches(":popover-open")) view.overflow.hidePopover();
    closePopover();
    view.byId("dialog-title").textContent = label;
    dialog.classList.toggle("qp-dialog-wide", wide);
    body.replaceChildren();
    actions.replaceChildren();
    message.textContent = "";
    submit = null;
    const cancel = button(tr("cancel"), close);
    if (!dialog.open) dialog.showModal();
    else cancel.focus();
}

export function confirmPanelAction(title, description, label, run, extra = null) {
    setup(title);
    paragraph(description);
    if (extra) {
        button(extra.label, async () => {
            if (await extra.run()) close();
        });
    }
    const current = () => dialog.open && submit === onConfirm;
    const onConfirm = async () => {
        if (await run(current) && current()) close();
    };
    confirm(onConfirm, label);
}

export function editSharedUrl(original, shared, run) {
    setup(tr("syncUrl"));
    paragraph(tr("syncUrlHint"));
    const input = document.createElement("input");
    Object.assign(input, {type: "text", inputMode: "url", required: true, maxLength: 8192});
    // Prefill only the public portion. Unsafe or unsupported URLs stay local.
    let suggestion = "";
    try {
        const url = new URL(original);
        if (["http:", "https:"].includes(url.protocol) && !url.username && !url.password) {
            url.search = url.hash = "";
            suggestion = url.href;
        }
    } catch { /* No usable local address. */ }
    input.value = shared ?? suggestion;
    field(tr("syncUrl"), input);
    if (shared) button(tr("syncUrlDisable"), () => run(null));
    confirm(() => run(input.value.trim()), tr("syncUrl"));
    input.focus();
    input.setSelectionRange(input.value.length, input.value.length);
    input.scrollLeft = input.scrollWidth;
}

export function createDialogs({state, commit, commitBatch, pick, isCurrent, busy, failed}) {
    const forms = {state, busy};
    // A card can be on show twice, in a folder and in its flyout: the one asked is the one with focus.
    const nodeOf = id => String(document.activeElement?.dataset?.object) === String(id)
        ? document.activeElement : document.querySelector(`[data-object="${id}"]`);

    function offerSelection(selection, {group = null, preferred = null, duplicate = false, at} = {}) {
        close();
        placeForm(forms, {
            group, preferred, title: tr("add"), span: SINGLE, itemName: selection.title, at,
            apply: (place, title) => commit({kind: "add", selection: selection.id, title, place, duplicate}),
        });
    }

    function choosePlace({group = null, title, span, card = null, preferred = null, itemName, apply, notice, at}) {
        placeForm(forms, {group, title, span, card, preferred, itemName, apply, notice, at});
    }

    function pickTarget({group = null, card = null, preferred = null, initial = "", at} = {}) {
        setup(tr(card ? "rebind" : "add"));
        if (card) paragraph(card.title);
        const start = state();
        // A picker result lands in the first free cell; in a folder, at the end of its list.
        const folder = groupOf(start.layout, group);
        const position = preferred ?? (isFolder(folder) ? folderPlace(start.layout, folder)
            : firstFree(start.layout, group, SINGLE, group == null ? view.viewport() : null));
        if (!card && position && previewCard(start.layout, position, SINGLE).valid) {
            paragraph(tr("searchPlacement", {place: placeLabel(start.layout, position)}));
            view.showPlace(start.layout, position, SINGLE, {valid: true});
        }
        const search = document.createElement("div");
        search.className = "qp-search-picker";
        body.append(search);
        const row = document.createElement("div");
        row.className = "qp-picker-options";
        row.setAttribute("aria-label", tr("choose"));
        body.append(row);
        let selecting = false;

        async function select(resolve, choosePosition) {
            if (selecting || busy()) return;
            const epoch = state().epoch;
            selecting = true;
            error("");
            try {
                const selection = await resolve(epoch);
                if (!selection || !isCurrent(epoch) || !dialog.open || !row.isConnected) return;
                const layout = state().layout;
                if (card) {
                    await commit({kind: "rebind", id: card.id, selection: selection.id});
                    return;
                }
                const existing = layout.cards.find(item => sameTarget(layout.bindings[item.id], selection.target));
                const proceed = duplicate => offerSelection(selection, {group, preferred, duplicate, at});
                if (existing) {
                    setup(tr("add"));
                    paragraph(selection.title);
                    paragraph(tr("duplicate"));
                    button(tr("addAgain"), () => proceed(true));
                    const choice = button(tr("showExisting"), () => { close(); view.focusObject(existing.id); });
                    choice.classList.add("qp-primary");
                    choice.focus();
                    return;
                }
                // A picker result lands in the first free cell just like a
                // search hit. Only an explicit position request opens the form.
                const landing = position && previewCard(layout, position, SINGLE).valid ? position : null;
                if (!choosePosition && landing) {
                    await commit({kind: "add", selection: selection.id, title: selection.title,
                        place: landing, duplicate: false});
                } else proceed(false);
            } catch {
                if (isCurrent(epoch) && row.isConnected) error(tr("invalidTarget"));
            } finally { selecting = false; }
        }

        // Picker results land without asking where; only the search field's
        // own "choose location" button asks.
        for (const kind of ["application", "file", "directory"]) {
            action(tr(kind), () => select(epoch => pick(epoch, kind)), row);
        }
        // A card this device has nothing to open opens on what it could be
        // bound to, its own name already in the field to search for.
        const lead = card && needsMatch(start.layout, failed(), card)
            ? suggestQuickPanelTarget(start.epoch, start.layout.revision, card.id).then(result => result.suggestions, () => [])
            : null;
        cleanup = mountSearch({
            container: search, epoch: start.epoch, initial: card && !initial ? card.title : initial, allowPlace: !card, lead,
            choose: (choice, choosePosition) => select(choice.kind === "selection"
                ? async () => ({id: choice.selection, title: choice.title})
                : epoch => chooseQuickPanelTarget(epoch, choice), choosePosition),
        });
    }

    /** Clean drops land at once. Anything that needs a choice opens at the pointer. */
    function settleDrop(plan, {point, apply}) {
        const {layout} = state();
        const outcome = dropOutcome(plan);
        if (outcome.kind === "direct") return apply(plan.rows.map((_, index) => index), false);
        if (outcome.kind === "rejected") {
            const status = {duplicate: "dropDuplicate", invalid_target: "dropInvalid", no_space: "dropNoSpace"};
            view.feedback(tr(status[outcome.status]), [], true);
            return Promise.resolve(false);
        }
        if (outcome.kind === "existing") {
            const [first] = plan.rows;
            const existing = plan.rows.find(row => row.existing != null)?.existing;
            openPopover({
                anchor: point, cancel: false,
                build({actions, message}) {
                    message.textContent = tr(plan.rows.length === 1 ? "dropDuplicateOne" : "dropDuplicates",
                        {title: first.title ?? first.source, count: plan.rows.length});
                    action(tr("addAgain"), () => apply([], true), actions);
                    const show = action(tr("showExisting"), () => { closePopover(); view.focusObject(existing); }, actions);
                    show.hidden = existing == null;
                    (show.hidden ? actions.firstElementChild : show).classList.add("qp-primary");
                },
            });
            return Promise.resolve(false);
        }
        const checks = new Map();
        const locations = new Map();
        const status = {duplicate: "dropDuplicate", invalid_target: "dropInvalid", no_space: "dropNoSpace"};
        openPopover({
            anchor: point, title: tr("confirmDrop"),
            onClose: () => view.clearPreview(),
            build({body, confirm}) {
                const list = document.createElement("ul");
                list.className = "qp-drop-list";
                for (const [index, row] of plan.rows.entries()) {
                    const entry = document.createElement("li");
                    const details = document.createElement("span");
                    details.className = "qp-drop-details";
                    const title = document.createElement("strong");
                    title.textContent = row.title ?? row.source;
                    setLabel(title, row.source);
                    const location = document.createElement("small");
                    location.textContent = row.status === "ready" ? placeLabel(layout, row.place) : tr(status[row.status]);
                    details.append(title, location);
                    if (row.status === "ready") {
                        const check = document.createElement("input");
                        check.type = "checkbox";
                        check.checked = true;
                        const label = document.createElement("label");
                        label.append(check, details);
                        entry.append(label);
                        checks.set(index, check);
                        locations.set(index, location);
                        check.addEventListener("change", update);
                    } else entry.append(details);
                    list.append(entry);
                }
                body.append(list);
                if (plan.omitted) text(tr("dropOmitted", {count: plan.omitted}), body);
                if (plan.suggestPaste) text(tr("dropPaste"), body);
                const choices = () => [...checks].filter(([, check]) => check.checked).map(([index]) => index);
                const save = checks.size ? confirm(() => apply(choices(), false), tr("addSelected")) : null;
                function update() {
                    const selected = choices();
                    if (save) save.disabled = !selected.length;
                    if (plan.anchor.kind === "dock") {
                        view.clearPreview();
                        if (selected.length) view.showPlace(layout, plan.anchor, SINGLE, {valid: true});
                        let index = plan.anchor.index;
                        for (const [row, location] of locations) {
                            location.textContent = checks.get(row).checked ? placeLabel(layout, dockPlace(index++)) : tr("dropSkipped");
                        }
                    } else {
                        for (const [index, location] of locations) {
                            location.textContent = checks.get(index).checked ? placeLabel(layout, plan.rows[index].place) : tr("dropSkipped");
                        }
                        view.showPlaces(layout, selected.map(index => plan.rows[index].place), SINGLE);
                    }
                    keepClear(view.previewNodes());
                }
                update();
            },
        });
        return Promise.resolve(false);
    }

    function rename(item) {
        const node = nodeOf(item.id);
        if (!node) return;
        const isGroup = state().layout?.groups.some(group => group.id === item.id) ?? false;
        // Dock icons have no visible text, so their input opens above the icon.
        // A group has its name as the whole heading (or label inside a compact
        // folder tile), so the input covers that and may be empty.
        const label = node.querySelector(".qp-card-name");
        const covers = label?.getClientRects().length ? label : node.querySelector(".qp-card-art") ?? node;
        const align = covers !== label ? node.classList.contains("qp-group-heading") ? "center" : "above" : "bottom";
        editInline({
            anchor: node, label: covers, align, value: item.title,
            save: title => commit({kind: "rename", id: item.id, title}),
            allowEmpty: isGroup,
        });
    }

    /** One tap resizes; sizes that do not fit where the card is stay disabled. */
    function resizeCard(card, at) {
        const node = nodeOf(card.id);
        openPopover({
            // Asked for from the keyboard with no card to anchor to: the toolbar's own button.
            anchor: at ?? (node && view.overflow.contains(node) ? view.more : node) ?? view.optionsButton,
            avoid: node ? [node] : [],
            cancel: false,
            build({body, message}) {
                const bar = document.createElement("div");
                bar.className = "qp-segmented";
                bar.setAttribute("role", "group");
                bar.setAttribute("aria-label", tr("resize"));
                let blocked = false;
                for (const span of [{w: 1, h: 1}, {w: 2, h: 1}, {w: 2, h: 2}]) {
                    const current = span.w === card.span.w && span.h === card.span.h;
                    const fits = card.place.kind === "dock" || previewCard(state().layout, card.place, span, card).valid;
                    const control = view.button(`${span.w} × ${span.h}`);
                    control.setAttribute("aria-pressed", String(current));
                    control.disabled = current || !fits;
                    control.addEventListener("click", () => commit({kind: "resize", id: card.id, span}));
                    bar.append(control);
                    blocked ||= !current && !fits;
                }
                body.append(bar);
                message.textContent = blocked ? tr("sizeHint") : "";
            },
        });
    }

    function groupRect(group, mode, at) {
        groupForm(forms, {group, mode, at,
            apply: rect => commit({kind: "set_group_rect", id: group.id, rect}),
        });
    }

    /** Move a group to another workspace: its members go with it, and it lands
     *  where that workspace has room for it. When multiple other workspaces
     *  exist, let the user pick one from an anchor popover. */
    function moveGroupWorkspace(group, at) {
        const {layout} = state();
        const others = (layout?.workspaces ?? []).filter(ws => ws.id !== group.workspace);
        if (others.length < 1) return Promise.resolve(false);
        if (others.length === 1) {
            return commit({kind: "move_group_workspace", id: group.id, workspace: others[0].id, rect: null},
                {focus: null});
        }
        const anchor = at ?? nodeOf(group.id) ?? view.optionsButton;
        openPopover({
            anchor,
            title: tr("chooseWorkspace"),
            cancel: false,
            build({body}) {
                const list = document.createElement("div");
                list.className = "qp-group-offer";
                for (const ws of others) {
                    const choice = document.createElement("button");
                    choice.type = "button";
                    choice.textContent = ws.title;
                    choice.addEventListener("click", () => {
                        closePopover();
                        void commit({kind: "move_group_workspace", id: group.id, workspace: ws.id, rect: null},
                            {focus: null});
                    });
                    list.append(choice);
                }
                body.append(list);
                list.firstElementChild?.focus();
            },
        });
        return Promise.resolve(false);
    }

    /** Give a group another shape where it stands; when it must move, preview
     *  and confirm before committing; when nothing fits, open the placement form. */
    function changeMode(group, mode, at, rect = null) {
        const snapshot = state();
        const {layout, epoch: originEpoch, activeWorkspaceId: originWorkspace} = snapshot;
        const target = rect ?? modeCandidate(layout, group, mode, view.viewport());
        if (target) {
            const inPlace = target.x === group.rect.x && target.y === group.rect.y;
            if (inPlace) {
                return commit({kind: "set_group_mode", id: group.id, mode, rect: target});
            }
            const originRevision = layout.revision;
            view.showRects([target], true);
            view.revealRect(target);
            openPopover({
                anchor: at ?? nodeOf(group.id) ?? view.optionsButton,
                avoid: view.previewNodes(),
                title: tr(mode === "expanded" ? "expandFolder" : mode === "large" ? "makeLarge" : "makeCompact"),
                onClose: () => { view.clearPreview(); },
                build({message, confirm}) {
                    message.textContent = tr("noShapeForMembers", {count: members(layout, group).length});
                    const save = confirm(async () => {
                        const latest = state();
                        if (latest.epoch !== originEpoch
                            || latest.activeWorkspaceId !== originWorkspace
                            || latest.layout?.revision !== originRevision) {
                            closePopover();
                            return;
                        }
                        closePopover();
                        await commit({kind: "set_group_mode", id: group.id, mode, rect: target});
                    }, tr("moveHere"));
                    save.focus();
                },
            });
            return Promise.resolve(false);
        }
        groupForm(forms, {
            group, mode: "mode", display: mode, at,
            title: tr(mode === "expanded" ? "expandFolder" : mode === "large" ? "makeLarge" : "makeCompact"),
            apply: place => commit({kind: "set_group_mode", id: group.id, mode, rect: place}),
        });
        return Promise.resolve(false);
    }

    /** Dissolve a group: the host places every member on the grid. */
    function dissolve(group, at) {
        return commit({kind: "dissolve", id: group.id}, {focus: null});
    }

    /**
     * One card of the review and what it is to be bound to: chosen from a list
     * of candidates, or looked up in a search of the row's own. Reports each
     * change through `onChange`; `takeManual` is told how to close the row's
     * search, so that only one is live at a time.
     */
    function matchRow(card, start, list, onChange, takeManual) {
        const entry = document.createElement("li");
        entry.className = "qp-match-row";
        const head = document.createElement("div");
        head.className = "qp-match-card";
        const title = document.createElement("strong");
        title.textContent = card.title;
        const where = document.createElement("small");
        const kind = start.layout.bindings[card.id]?.kind ?? start.layout.sync?.targets?.[card.id]?.shared.kind;
        where.textContent = [tr(KIND[kind] ?? "sharedFile"), placeLabel(start.layout, card.place)].join(" · ");
        head.append(title, where);
        const choice = document.createElement("div");
        choice.className = "qp-match-choice";
        const extra = document.createElement("div");
        extra.className = "qp-match-manual";
        extra.hidden = true;
        entry.append(head, choice, extra);
        list.append(entry);

        const status = document.createElement("span");
        status.className = "qp-match-status";
        status.setAttribute("role", "status");
        const path = document.createElement("small");
        path.className = "qp-match-path";
        let suggestions = null;
        let selected = -1;
        // What the row's own search or a file dialog chose, ahead of the list.
        let picked = null;
        let manual = null;
        let choosing = false;

        async function choose(resolve) {
            if (choosing || busy()) return;
            const epoch = state().epoch;
            choosing = true;
            error("");
            try {
                const selection = await resolve(epoch);
                if (!selection || !isCurrent(epoch) || !dialog.open || !entry.isConnected) return;
                picked = {
                    selection: selection.id,
                    title: selection.title,
                    location: targetLocation(selection.target),
                };
                closeManual();
                draw();
                onChange();
            } catch {
                if (isCurrent(epoch) && entry.isConnected) error(tr("invalidTarget"));
            } finally { choosing = false; }
        }

        function closeManual() {
            if (!manual) return;
            manual.cancel();
            manual = null;
        }

        function openManual() {
            takeManual(closeManual);
            const search = document.createElement("div");
            search.className = "qp-search-picker";
            const pickers = document.createElement("div");
            pickers.className = "qp-picker-options";
            pickers.setAttribute("aria-label", tr("choose"));
            extra.replaceChildren(search, pickers);
            extra.hidden = false;
            for (const kind of ["application", "file", "directory"]) {
                action(tr(kind), () => choose(epoch => pick(epoch, kind)), pickers);
            }
            const cancel = mountSearch({
                container: search, epoch: start.epoch, allowPlace: false,
                choose: (suggestion, choosePosition) =>
                    choose(epoch => chooseQuickPanelTarget(epoch, suggestion), choosePosition),
            });
            manual = {
                cancel: () => {
                    cancel();
                    extra.replaceChildren();
                    extra.hidden = true;
                },
            };
        }

        function draw() {
            choice.replaceChildren();
            const byHand = action(tr("matchManual"), () => (manual ? closeManual() : openManual()), choice);
            if (suggestions == null) {
                status.textContent = tr("matching");
                byHand.disabled = true;
                choice.append(status, byHand);
            } else if (picked) {
                const name = document.createElement("span");
                name.className = "qp-match-chosen";
                name.textContent = picked.title;
                path.textContent = picked.location;
                setLabel(path, picked.location);
                const again = action(tr("matchAgain"), () => { picked = null; draw(); onChange(); }, choice);
                choice.append(name, path, again, byHand);
            } else if (!suggestions.length) {
                status.textContent = tr("noMatch");
                choice.append(status, byHand);
            } else {
                // Every candidate is listed with where it is: candidates with one
                // name tell each other apart only by that. One with the card's
                // own name says so, since it is the one chosen for the user.
                const select = document.createElement("select");
                select.setAttribute("aria-label", card.title);
                select.append(option("", tr("matchSkip")));
                suggestions.forEach((suggestion, index) => {
                    const same = suggestion.confidence === "exact" ? ` · ${tr("matchExact")}` : "";
                    select.append(option(index, `${suggestion.title} — ${suggestion.location}${same}`));
                });
                select.value = selected < 0 ? "" : String(selected);
                const show = () => {
                    const chosen = selected < 0 ? undefined : suggestions[selected];
                    path.textContent = chosen?.location ?? "";
                    setLabel(path, chosen?.location ?? "");
                };
                select.addEventListener("change", () => {
                    // Skipping is the option without a value, which is not the first candidate.
                    selected = select.value === "" ? -1 : Number(select.value);
                    show();
                    onChange();
                });
                show();
                choice.append(select, path, byHand);
            }
        }

        draw();
        return {
            card,
            chosen: () => picked ?? suggestions?.[selected] ?? null,
            offer(list) {
                suggestions = list;
                selected = suggestedChoice(list);
                draw();
                onChange();
            },
            close: closeManual,
        };
    }

    /**
     * Review what each of these cards is to be bound to. Nothing is bound
     * until the list is confirmed, and then all of it in one commit.
     */
    function matchAll(cards) {
        const start = state();
        if (!cards.length || busy()) return;
        setup(tr("matchAllTitle", {count: cards.length}), {wide: true});
        paragraph(tr("matchAllHint"));
        const list = document.createElement("ul");
        list.className = "qp-match-list";
        body.append(list);
        const rows = new Map();
        const bindings = () => [...rows.values()].flatMap(row => {
            const chosen = row.chosen();
            return chosen ? [{id: row.card.id, selection: chosen.selection}] : [];
        });
        const save = confirm(() => {
            const chosen = bindings();
            return chosen.length ? commitBatch(chosen) : Promise.resolve(false);
        });
        function update() {
            save.textContent = tr("matchApply", {count: bindings().length});
            save.disabled = !bindings().length;
        }
        let open = null;
        for (const card of cards) {
            rows.set(card.id, matchRow(card, start, list, update, close => { open?.(); open = close; }));
        }
        // A row's search ends with the list.
        cleanup = () => open?.();
        update();
        void eachLimit(cards, 4, async card => {
            const suggestions = await suggestQuickPanelTarget(start.epoch, start.layout.revision, card.id)
                .then(result => result.suggestions, () => []);
            rows.get(card.id)?.offer(suggestions);
        });
    }

    function showSource(target) {
        setup(tr("source"));
        paragraph(targetLocation(target));
        actions.firstElementChild.focus();
    }

    return {pickTarget, offerSelection, settleDrop, choosePlace, rename, resizeCard, groupRect,
        moveGroupWorkspace, changeMode,
        dissolve, matchAll, showSource};
}
