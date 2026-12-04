// What the two sync modules of the storage page share: the card each is drawn
// as, a status pill, the line that says how a request went, and the card a
// conflict is settled in.

import {t} from "../../i18n/index.js";
import {iconHTML} from "../../shared/icon.js";

export const escapeHtml = value => String(value).replace(/[&<>"']/g, character =>
    ({"&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;"})[character]);

/** A short status. `kind` is `ok`, `warn`, `error` or nothing for a neutral one. */
export function pill(text, kind = "") {
    return `<span class="sync-pill"${kind ? ` data-kind="${kind}"` : ""}>${escapeHtml(text)}</span>`;
}

/** A line inside a module saying how its last request went, with `kind` as for a pill. */
export function statusBanner(text, kind = "", {id = "", hidden = false} = {}) {
    return `<p class="sync-status${hidden ? " hidden" : ""}"${kind ? ` data-kind="${kind}"` : ""}${id ? ` id="${id}"` : ""} role="status">${escapeHtml(text)}</p>`;
}

/**
 * A sync module as the storage page draws both of them: an icon, a title with
 * its status, what it does, when it last synced and what can be done with it.
 * `head` stands in for the action buttons, for a switch.
 */
export function syncModule({icon, title, pills = "", desc, last = "", actions = "", head = "", body = ""}) {
    return `
    <div class="extension-card sync-module">
      <div class="extension-header sync-module-head">
        <div class="extension-icon">${iconHTML(icon)}</div>
        <div class="extension-info">
          <h3>${escapeHtml(title)}${pills}</h3>
          <p class="extension-desc">${escapeHtml(desc)}</p>
        </div>
        <div class="sync-module-side">
          ${last ? `<p class="sync-last">${escapeHtml(last)}</p>` : ""}
          ${head || (actions ? `<div class="sync-actions">${actions}</div>` : "")}
        </div>
      </div>
      <div class="extension-body">${body}</div>
    </div>`;
}

/**
 * One conflict for the user to settle: the item it is about, and its two
 * sides, each a card that is chosen by clicking it. `local` and `remote` are
 * `{text, unavailable}`, where an unavailable side cannot be taken.
 */
export function conflictCard({radio, name, kind, hint = "", labels, local, remote, disabled = false}) {
    const side = (value, label, {text, unavailable = false}) => `
      <label class="sync-conflict-side${unavailable ? " is-unavailable" : ""}">
        <input type="radio" name="${radio}" value="${value}" ${disabled || unavailable ? "disabled" : ""} />
        <span class="sync-conflict-side-head"><span class="sync-conflict-mark"></span>${escapeHtml(label)}</span>
        <span class="sync-conflict-value">${escapeHtml(unavailable ? "—" : text)}</span>
        ${unavailable ? `<span class="sync-conflict-note">${escapeHtml(text)}</span>` : ""}
      </label>`;
    return `
      <div class="sync-conflict-card">
        <div class="sync-conflict-head">
          ${name ? `<span class="sync-conflict-name">${escapeHtml(name)}</span>` : ""}
          <span class="sync-conflict-kind">${escapeHtml(kind)}</span>
        </div>
        ${hint ? `<p class="sync-conflict-hint">${escapeHtml(hint)}</p>` : ""}
        <div class="sync-conflict-sides">
          ${side("local", labels[0], local)}
          ${side("remote", labels[1], remote)}
        </div>
      </div>`;
}
