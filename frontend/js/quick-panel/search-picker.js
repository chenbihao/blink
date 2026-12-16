import {cancelQuickPanelSearch, searchQuickPanel} from "../shared/api.js";
import {renderIcon} from "../shared/icon.js";
import {iconUrl} from "./targets.js";
import {button} from "./view.js";
import {setLabel} from "./name-label.js";
import {tr} from "./strings.js";

let generation = 0;
let mounted = 0;

/**
 * A field to search what can be pinned, with its results under it.
 *
 * `lead` is a promise of candidates the host suggests for what is being looked
 * for. They are listed ahead of the results, with how sure a match each is,
 * and choosing one calls `choose` with a selection rather than a search result.
 * A field that starts with a name looks the name up at once.
 */
export function mountSearch({container, epoch, choose, initial = "", allowPlace = true, lead = null}) {
    let seq = 0;
    let timer;
    let pending = false;
    // What is listed: the suggested candidates, then the search's results.
    let items = [];
    let selected = 0;
    const field = document.createElement("input");
    const list = document.createElement("div");
    const hint = document.createElement("p");
    const commands = document.createElement("div");
    const useText = button(tr("useTarget"), "plus");
    const place = button(tr("choosePosition"));
    const direct = () => /^(?:https?:|["]?(?:[A-Za-z]:[\\/]|[\\/]{2}))/i.test(field.value.trim());
    list.className = "qp-search-results";
    list.id = `qp-search-results-${++mounted}`;
    list.setAttribute("role", "listbox");
    list.setAttribute("aria-label", tr("searchResults"));
    hint.className = "qp-search-status";
    hint.setAttribute("role", "status");
    commands.className = "qp-picker-options";
    commands.append(useText, place);
    Object.assign(field, {type: "search", value: initial, placeholder: tr("searchPlaceholder"),
        maxLength: 8192, autocomplete: "off", spellcheck: false});
    field.setAttribute("role", "combobox");
    field.setAttribute("aria-label", tr("searchPlaceholder"));
    field.setAttribute("aria-autocomplete", "list");
    field.setAttribute("aria-controls", list.id);
    container.append(field, list, hint, commands);

    function selection(scroll = false) {
        const rows = Array.from(list.children);
        rows.forEach((row, index) => row.setAttribute("aria-selected", String(index === selected)));
        const picked = rows[selected];
        if (picked) {
            field.setAttribute("aria-activedescendant", picked.id);
            if (scroll) picked.scrollIntoView({block: "nearest"});
        } else field.removeAttribute("aria-activedescendant");
        useText.hidden = !direct();
        place.hidden = !allowPlace || (!direct() && !picked);
    }

    function render() {
        list.hidden = !items.length;
        field.setAttribute("aria-expanded", String(!list.hidden));
        list.replaceChildren(...items.map((item, index) => {
            const row = document.createElement("div");
            row.id = `qp-search-option-${item.selection == null ? item.index : `s${item.selection}`}`;
            row.className = "qp-search-result";
            row.setAttribute("role", "option");
            const icon = renderIcon(item.location.startsWith("http") ? "globe" : "file-text");
            const art = document.createElement("span");
            art.className = "qp-search-icon";
            art.append(icon);
            if (item.iconPath) {
                const img = new Image();
                img.alt = "";
                img.loading = "lazy";
                img.onload = () => icon.remove();
                img.onerror = () => img.remove();
                img.src = iconUrl(item.iconPath);
                art.append(img);
            }
            const content = document.createElement("span");
            const title = document.createElement("strong");
            const location = document.createElement("small");
            title.textContent = item.title;
            location.textContent = item.location;
            // Cut to the row's width; the label has the whole path.
            setLabel(location, item.location);
            content.append(title, location);
            row.append(art, content);
            // How sure a suggested candidate is says why it is listed first.
            const level = item.confidence === "exact" ? "matchExact" : item.confidence === "likely" ? "matchLikely" : "";
            if (level) {
                const badge = document.createElement("span");
                badge.className = "qp-candidate-level";
                badge.dataset.level = item.confidence;
                badge.textContent = tr(level);
                row.append(badge);
            }
            row.addEventListener("mousedown", event => event.preventDefault());
            row.addEventListener("click", () => {
                selected = index;
                selection();
                void accept(false, false);
            });
            return row;
        }));
        selection();
    }

    /** List `arrived`, ahead of what is listed or after it, each target once. */
    function merge(arrived, ahead) {
        // Suggestions take the place of results; results leave suggestions be.
        const seen = new Set(ahead ? [] : items.map(item => item.location));
        const fresh = arrived.filter(item => !seen.has(item.location) && seen.add(item.location));
        const lead = new Set(fresh.map(item => item.location));
        items = ahead ? [...fresh, ...items.filter(item => !lead.has(item.location))] : [...items, ...fresh];
        // What leads is the nearest match, so it is where the keyboard starts.
        if (ahead && fresh.length) {
            selected = 0;
            if (hint.textContent === tr("noResults")) hint.textContent = "";
        }
        render();
    }

    async function accept(choosePlace, useDirect = direct()) {
        if (pending) return;
        const item = items[selected];
        const choice = useDirect ? {kind: "text", value: field.value}
            : item?.selection != null ? {kind: "selection", selection: item.selection, title: item.title}
            : item && {kind: "result", seq, index: item.index};
        if (!choice) return;
        pending = true;
        field.readOnly = true;
        try { await choose(choice, choosePlace); }
        finally { pending = false; field.readOnly = false; }
    }

    function cancel() {
        clearTimeout(timer);
        seq = ++generation;
        void cancelQuickPanelSearch(epoch, seq).catch(() => {});
    }

    function search() {
        cancel();
        // A candidate was suggested for the card, not for what is typed: it stays listed.
        items = items.filter(item => item.selection != null);
        selected = 0;
        render();
        const query = field.value.trim();
        hint.textContent = query && !direct() ? tr("searching") : "";
        if (!query || direct()) return;
        const request = seq = ++generation;
        timer = setTimeout(() => {
            searchQuickPanel(epoch, request, query, batch => {
                if (request !== seq || batch.seq !== seq || !field.isConnected) return;
                merge(batch.results.map((item, index) => ({...item, index: batch.offset + index})), false);
                hint.textContent = batch.files ? (items.length ? "" : tr("noResults")) : tr("searchingFiles");
            }).catch(() => {
                if (request === seq && field.isConnected) hint.textContent = tr("searchFailed");
            });
        }, 80);
    }

    field.addEventListener("input", event => { if (!event.isComposing) search(); });
    field.addEventListener("compositionend", search);
    field.addEventListener("keydown", event => {
        if (event.isComposing || event.keyCode === 229) return;
        if (event.key === "Enter") {
            event.preventDefault();
            void accept(false);
        } else if (items.length && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
            event.preventDefault();
            selected = (selected + (event.key === "ArrowDown" ? 1 : items.length - 1)) % items.length;
            selection(true);
        }
    });
    useText.addEventListener("click", () => void accept(false, true));
    place.addEventListener("click", () => void accept(true));
    field.focus();
    if (initial) field.select();
    render();
    if (initial && !direct()) search();
    lead?.then(suggestions => { if (field.isConnected && suggestions.length) merge(suggestions, true); });
    return cancel;
}
