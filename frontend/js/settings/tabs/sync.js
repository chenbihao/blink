/**
 * 配置同步（0.28.6：固定范围 WebDAV 同步；0.28.8：同步+动态流程合并单卡状态机；
 * 0.28.9：从独立 tab 合入存储页；0.30.11：连接折叠为一行摘要，两项同步各成一张模块卡）
 *
 * 交互流：
 * - 连接：未配置时展开三项表单（地址/用户名/密码）与「保存并测试」；已配置后折叠为一行
 *   摘要（主机名 + 账号 + 状态），可测试连接或展开编辑。密码只存本机凭据管理器，回显掩码；
 * - 「通用配置」模块卡：idle（立即同步）/ 首次初始化 / 冲突裁决 / 同步报告。
 *   首次与冲突进行中主按钮让位给该轮流程操作（可取消回 idle）；
 *   报告态可收起，「立即同步」常驻可连续操作；
 * - 「快捷面板布局」模块卡由 quick-panel-sync.js 画成同一结构。
 */

import {confirmDialog, invoke, normalizeError} from "../../shared/tauri.js";
import {onLangChange, t} from "../../i18n/index.js";
import {iconHTML} from "../../shared/icon.js";
import {initQuickPanelSync, invalidateQuickPanelSync, renderQuickPanelSync} from "./quick-panel-sync.js";
import {conflictCard, escapeHtml, pill, statusBanner, syncModule} from "./sync-shared.js";

/** 未读取到设置、或尚未保存过连接时的空连接。 */
const NO_CONNECTION = {url: "", username: "", has_password: false, password_hint: "", is_http: false};

const CONNECTION_ACTIONS = ["save-conn", "test-conn", "clear-password", "test-saved", "toggle-conn"];

/** 模块状态（语言切换重渲染用） */
const state = {
    settings: null, // get_sync_settings 结果
    lastView: null, // 最近一次 run_sync 视图（needs_init/plan/report）
    busy: false, // 同步进行中（按钮禁用）
    connecting: false, // 连接请求进行中：只原地禁用，不重画表单
    draft: null, // 未提交表单只留在当前页面内存；重绘不回填旧配置
    editing: null, // 连接表单是否展开；null 时未配置则展开、已配置则折叠
    testing: false, // 正在测试已保存的连接
    tested: null, // 本次打开页面后对已保存连接的测试结果："ok" / "error"
};

export function initSyncTab() {
    reloadSettings();
    initQuickPanelSync();
    onLangChange(() => render());
}

async function reloadSettings() {
    try {
        state.settings = await invoke("get_sync_settings");
    } catch (e) {
        state.settings = null;
        console.error("load sync settings failed:", e);
    }
    state.lastView = null;
    render();
}

function render() {
    const container = document.getElementById("sync-container");
    if (!container) return;
    container.innerHTML = renderAll();
    if (state.draft) {
        for (const [key, value] of Object.entries(state.draft)) {
            const input = container.querySelector(`.plugin-field[data-key="${key}"]`);
            if (input) input.value = value;
        }
    }
    container.querySelectorAll(".plugin-field").forEach((input) => { input.readOnly = state.busy || state.connecting; });
    bindEvents(container);
    renderQuickPanelSync();
}

// ── 渲染 ─────────────────────────────────────────────────────────────────────

function renderAll() {
    return renderConnection() + renderConfigModule() + `<section id="quick-panel-sync"></section>`;
}

/**
 * A saved connection as host and account. The host leaves out the path, which
 * can name a private folder, and whatever credentials the address may carry.
 */
export function connectionSummary(url, username = "") {
    const value = (url ?? "").trim();
    let host = "";
    if (value) {
        try {
            host = new URL(value).host;
        } catch {
            // No address the browser can parse: the host is what comes before the first path,
            // query or fragment, without whatever account the address carries.
            const scheme = value.indexOf("//");
            const rest = scheme < 0 ? value : value.slice(scheme + 2);
            host = rest.split(/[\\/?#]/)[0].split("@").pop();
        }
    }
    return [host, username].filter(Boolean).join(" · ");
}

/** Whether the connection form is showing: expanded by the user, or by default until one is saved. */
const connectionOpen = () => state.editing ?? !state.settings?.url;

/**
 * 连接卡：已配置时折叠为一行摘要，未配置或点「编辑」时展开表单。
 * 状态只说明本次打开页面后测过的结果：没测过就是「未验证」。
 */
function renderConnection() {
    const s = state.settings || NO_CONNECTION;
    const open = connectionOpen();
    const saved = !!s.url;
    const status = state.testing ? pill(t("sync.conn.testing"))
        : state.tested === "ok" ? pill(t("sync.conn.state.ok"), "ok")
            : state.tested === "error" ? pill(t("sync.conn.state.error"), "error")
                : saved ? pill(t("sync.conn.state.untested")) : "";
    const http = s.is_http ? pill(t("sync.conn.state.http"), "warn") : "";
    const summary = connectionSummary(s.url, s.username) || t("sync.conn.unset");
    return `
    <div class="extension-card sync-connection">
      <div class="extension-header">
        <div class="extension-icon">${iconHTML("server")}</div>
        <div class="extension-info">
          <h3>${t("sync.conn.title")}${status}${http}</h3>
          <p class="extension-desc">${escapeHtml(summary)}</p>
          <p class="sync-status hidden" id="sync-conn-status" role="status"></p>
        </div>
        ${saved ? `
        <div class="sync-actions">
          <button class="btn-small" data-action="test-saved">${t("sync.conn.test_saved")}</button>
          <button class="btn-small" data-action="toggle-conn" aria-expanded="${open}">${open ? t("sync.conn.collapse") : t("sync.conn.edit")}</button>
        </div>` : ""}
      </div>
      ${open ? `
      <div class="extension-body">
        <p class="extension-desc">${t("sync.conn.desc")}</p>
        <div class="setting-row">
          <label class="setting-label">${t("sync.conn.url")}</label>
          <input type="text" class="input-wide plugin-field" data-key="sync_url"
                 placeholder="${t("sync.conn.url.ph")}" value="${escapeAttr(s.url)}" />
        </div>
        <div class="setting-row">
          <label class="setting-label">${t("sync.conn.user")}</label>
          <input type="text" class="input-wide plugin-field" data-key="sync_username"
                 placeholder="${t("sync.conn.user.ph")}" value="${escapeAttr(s.username)}" />
        </div>
        <div class="setting-row">
          <label class="setting-label">${t("sync.conn.password")}</label>
          <input type="password" class="input-wide plugin-field" data-key="sync_password"
                 placeholder="${s.has_password ? t("sync.conn.password.saved", {hint: s.password_hint}) : t("sync.conn.password.ph")}" />
        </div>
        <div class="sync-actions">
          <button class="btn-primary" data-action="test-conn">${t("sync.conn.test")}</button>
          ${saved ? `<button class="btn-small" data-action="save-conn">${t("sync.conn.save")}</button>` : ""}
          ${s.has_password ? `<button class="btn-small btn-danger" data-action="clear-password">${t("sync.conn.clear_password")}</button>` : ""}
        </div>
        ${s.is_http ? `<p class="extension-desc sync-http-warning">${iconHTML("triangle-alert")} ${t("sync.conn.http_warning")}</p>` : ""}
        <details class="sync-scope">
          <summary>${t("sync.conn.scope")}</summary>
          <p class="extension-desc">${t("sync.conn.scope_note")}</p>
        </details>
      </div>` : ""}
    </div>`;
}

/** The module's status: how its last request went, or what is waiting for the user. */
function configStatus() {
    const view = state.lastView;
    if (state.busy) return pill(t("sync.run.busy"));
    if (view?.outcome === "needs_init") return pill(t("sync.state.first"), "warn");
    if (view?.outcome === "awaiting_resolution") return pill(t("sync.state.pending"), "warn");
    if (view?.outcome === "done") return pill(t("sync.state.done"), "ok");
    const last = state.settings?.last_sync;
    if (state.settings?.has_pending_conflicts) return pill(t("sync.state.pending"), "warn");
    if (last?.outcome === "error") return pill(t("sync.state.failed"), "error");
    if (last) return pill(t("sync.state.fresh"), "ok");
    return pill(t("sync.state.never"));
}

/**
 * 「通用配置」模块卡。卡内是同步状态机（idle（立即同步）/ 首次初始化 / 冲突裁决 / 同步报告）；
 * 首次/冲突进行中主按钮让位给该轮流程；报告态报告与「立即同步」并存，可收起可连续同步。
 */
function renderConfigModule() {
    const s = state.settings || NO_CONNECTION;
    const overrides = s.overrides || 0;
    const view = state.lastView;
    const inFlow = view?.outcome === "needs_init" || view?.outcome === "awaiting_resolution";
    const disabled = state.busy ? "disabled" : "";

    let flow = "";
    if (view?.outcome === "needs_init") flow = renderInitBody(view);
    else if (view?.outcome === "awaiting_resolution") flow = renderConflictBody(view.plan);
    else if (view?.outcome === "done") flow = renderReportBody(view.report);

    const actions = inFlow ? "" : `
          <button class="btn-primary" data-action="run-sync" ${disabled}>${t("sync.run.now")}</button>
          ${overrides > 0 ? `<button class="btn-small" data-action="reset-overrides" ${disabled}>${t("sync.run.reset_overrides")}</button>` : ""}`;

    return syncModule({
        icon: "settings",
        title: t("sync.module.config"),
        pills: configStatus(),
        desc: t("sync.card.desc"),
        last: s.last_sync ? renderLastSync(s.last_sync) : t("sync.run.never"),
        actions,
        body: `
          ${s.has_pending_conflicts && !inFlow ? statusBanner(t("sync.run.pending_hint"), "warn") : ""}
          ${flow}
          ${inFlow ? "" : statusBanner("", "", {id: "sync-run-status", hidden: true})}`,
    });
}

function renderLastSync(last) {
    const outcomeText = {
        up_to_date: t("sync.outcome.up_to_date"),
        done: t("sync.outcome.done"),
        awaiting_resolution: t("sync.outcome.awaiting"),
        error: t("sync.outcome.error"),
    }[last.outcome] || last.outcome;
    return t("sync.run.last", {
        time: formatSyncTime(last.at),
        revision: last.revision,
        outcome: outcomeText,
    });
}

/** 首次初始化（needs_init）：远端状态 + 方向选择，取消回 idle。 */
function renderInitBody(view) {
    const disabled = state.busy ? "disabled" : "";
    const remote = view.remote_revision != null
        ? t("sync.init.remote_found", {
            revision: view.remote_revision,
            time: formatSyncTime(view.remote_updated_at || 0),
            device: view.remote_device || "?",
        })
        : t("sync.init.remote_empty");
    return `
        <p class="extension-desc"><strong>${t("sync.init.title")}</strong> — ${t("sync.init.desc")}</p>
        <p class="extension-desc">${remote}</p>
        <p class="extension-desc">${t("sync.init.local_items", {count: view.local_items})}</p>
        <div class="sync-actions">
          <button class="btn-primary" data-action="init-upload" ${disabled}>${t("sync.init.upload")}</button>
          <button class="btn-small" data-action="init-download" ${disabled || view.remote_revision == null ? "disabled" : ""}>${t("sync.init.download")}</button>
          <button class="btn-small" data-action="cancel-flow" ${disabled}>${t("sync.flow.cancel")}</button>
        </div>
        <p class="extension-desc">${t("sync.init.confirm_note")}</p>`;
}

/** 冲突裁决（awaiting_resolution）：逐项/批量选择 + 提交，取消回 idle。 */
function renderConflictBody(plan) {
    const disabled = state.busy ? "disabled" : "";
    const kinds = {
        value: t("sync.conflict.kind.value"),
        delete_vs_modify: t("sync.conflict.kind.delete"),
        order: t("sync.conflict.kind.order"),
        reference: t("sync.conflict.kind.reference"),
    };
    const cards = plan.conflicts.map((c, i) => conflictCard({
        radio: `conflict-${i}`,
        name: shortItem(c.key),
        kind: kinds[c.kind] || c.kind,
        hint: c.hint,
        labels: [t("sync.conflict.local"), t("sync.conflict.remote")],
        local: {text: summarizeValue(c.local)},
        remote: {text: summarizeValue(c.remote)},
    })).join("");
    return `
        <p class="extension-desc"><strong>${t("sync.conflict.title", {count: plan.conflicts.length})}</strong> — ${t("sync.conflict.desc")}</p>
        <div class="sync-conflicts">${cards}</div>
        <div class="sync-actions">
          <button class="btn-small" data-action="conflict-all-local">${t("sync.conflict.all_local")}</button>
          <button class="btn-small" data-action="conflict-all-remote">${t("sync.conflict.all_remote")}</button>
          <button class="btn-primary" data-action="conflict-commit" ${disabled}>${t("sync.conflict.commit")}</button>
          <button class="btn-small" data-action="cancel-flow" ${disabled}>${t("sync.flow.cancel")}</button>
        </div>`;
}

/** 同步报告（done）：明细 + 收起；下方常驻「立即同步」可连续操作。 */
function renderReportBody(report) {
    const counts = countSummary(report.summary || []);
    const entries = (report.summary || []).map((e) => {
        const row = (icon, label, detail, cls) => `
          <div class="sync-report-row ${cls || ""}">
            <span class="sync-report-icon">${iconHTML(icon)}</span>
            <span class="sync-report-label">${escapeHtml(label)}</span>
            <span class="sync-report-detail">${escapeHtml(detail)}</span>
          </div>`;
        switch (e.kind) {
            case "applied":
                return row(
                    "check",
                    t("sync.report.applied"),
                    `${shortItem(e.item)} · ${e.from === "remote" ? t("sync.report.from_remote") : t("sync.report.from_local")}`,
                );
            case "overridden":
                return row("triangle-alert", t("sync.report.overridden"), `${shortItem(e.item)} · ${e.reason}`, "sync-report-warn");
            case "pending_plugin":
                return row("download", t("sync.report.pending_plugin"), e.plugin_id);
            case "pending_secret":
                return row("shield", t("sync.report.pending_secret"), e.provider_id);
            case "preserved_unknown":
                return row("shield", t("sync.report.preserved"), shortItem(e.item));
            default:
                return "";
        }
    }).join("");
    return `
        ${report.degraded_cas ? `<p class="extension-desc sync-http-warning">${iconHTML("triangle-alert")} ${t("sync.report.degraded")}</p>` : ""}
        <p class="extension-desc"><strong>${t("sync.report.title", {revision: report.revision})}</strong> · ${t("sync.report.counts", {
            remote: counts.appliedRemote, local: counts.appliedLocal, overridden: counts.overridden,
            plugins: counts.pendingPlugins, secrets: counts.pendingSecrets, unknown: counts.preservedUnknown,
        })}</p>
        ${entries || `<p class="extension-desc">${t("sync.report.empty")}</p>`}
        <div class="sync-actions">
          <button class="btn-small" data-action="dismiss-report">${t("sync.report.dismiss")}</button>
        </div>
        ${report.backup ? `<p class="extension-desc sync-backup-note">${t("sync.report.backup", {file: report.backup})}</p>` : ""}`;
}

// ── 事件 ─────────────────────────────────────────────────────────────────────

function bindEvents(container) {
    const readDraft = () => Object.fromEntries(["sync_url", "sync_username", "sync_password"].map((key) => [
        key, container.querySelector(`.plugin-field[data-key="${key}"]`)?.value || "",
    ]));
    container.querySelectorAll(".plugin-field").forEach((input) => {
        input.addEventListener("input", () => { state.draft = readDraft(); });
    });
    // kind："ok"=成功 / true=失败 / 其他=中性（进行中、已保存等）
    const status = (id, message, kind) => {
        const el = container.querySelector(id);
        if (!el) return;
        el.classList.toggle("hidden", !message);
        el.textContent = message;
        el.dataset.kind = kind === true ? "error" : kind === "ok" ? "ok" : "";
    };

    const field = (key) => container.querySelector(`.plugin-field[data-key="${key}"]`)?.value?.trim() || "";
    const setBusy = (busy) => {
        state.busy = busy;
        render();
        // 重渲染后恢复状态行
        if (busy) status("#sync-run-status", t("sync.run.busy"), false);
    };
    // 连接请求只原地禁用：重建表单会丢草稿与焦点。请求期间若重画过，新画的按钮
    // 只保留自己本就禁用的（带 disabled 属性），其余随请求结束恢复。
    const setConnectionBusy = (busy) => {
        state.connecting = busy;
        container.querySelectorAll("button[data-action]").forEach((button) => {
            button.disabled = busy || button.hasAttribute("disabled");
        });
        container.querySelectorAll(".plugin-field").forEach((input) => { input.readOnly = busy; });
    };
    const connecting = () => {
        state.draft = readDraft();
        setConnectionBusy(true);
    };
    container.querySelectorAll("button[data-action]").forEach((btn) => {
        btn.addEventListener("click", async () => {
            const action = btn.dataset.action;
            if (state.busy || state.connecting) return;
            const connectionAction = CONNECTION_ACTIONS.includes(action);
            try {
                if (connectionAction) connecting();
                switch (action) {
                    case "toggle-conn": {
                        // 收起即放弃未保存的改动：摘要说明的是已保存的连接。
                        state.draft = null;
                        state.editing = !connectionOpen();
                        render();
                        if (state.editing) container.querySelector('.plugin-field[data-key="sync_url"]')?.focus();
                        else container.querySelector('[data-action="toggle-conn"]')?.focus();
                        return;
                    }
                    case "test-saved": {
                        state.testing = true;
                        state.tested = null;
                        render();
                        let outcome = "ok";
                        let message;
                        try {
                            const result = await invoke("test_sync_connection");
                            message = result.status === "ok"
                                ? t("sync.conn.ok", {revision: result.head_revision ?? 0})
                                : t("sync.conn.empty_server");
                        } catch (e) {
                            outcome = "error";
                            message = normalizeError(e).message;
                        }
                        state.testing = false;
                        state.tested = outcome;
                        render();
                        status("#sync-conn-status", message, outcome === "ok" ? "ok" : true);
                        return;
                    }
                    case "save-conn":
                    case "test-conn": {
                        const url = field("sync_url");
                        const username = field("sync_username");
                        const password = container.querySelector('.plugin-field[data-key="sync_password"]')?.value || "";
                        if (!url || !username) {
                            status("#sync-conn-status", t("sync.err.incomplete"), true);
                            return;
                        }
                        state.settings = await invoke("save_sync_settings", {
                            url, username,
                            password: password || null,
                        });
                        // 换连接后旧初始化/冲突计划不再适用于当前连接。
                        state.lastView = null;
                        invalidateQuickPanelSync();
                        // 保存后表单先留在这里：连接还没测通，或用户还没说改完了。
                        state.editing = true;
                        if (action === "test-conn") {
                            status("#sync-conn-status", t("sync.conn.testing"), false);
                            // 刚保存的连接还没测过，上一条测通了也不算。
                            state.tested = null;
                            let result;
                            try {
                                result = await invoke("test_sync_connection");
                            } catch (e) {
                                state.tested = "error";
                                render();
                                throw e;
                            }
                            state.tested = "ok";
                            state.editing = null;
                            state.draft = null;
                            render();
                            status("#sync-conn-status", result.status === "ok"
                                ? t("sync.conn.ok", {revision: result.head_revision ?? 0})
                                : t("sync.conn.empty_server"), "ok");
                        } else {
                            state.tested = null;
                            state.editing = null;
                            state.draft = null;
                            render();
                            status("#sync-conn-status", t("sync.conn.saved"), false);
                        }
                        break;
                    }
                    case "clear-password":
                        state.settings = await invoke("clear_sync_password");
                        invalidateQuickPanelSync();
                        if (state.draft) state.draft.sync_password = "";
                        state.editing = true;
                        render();
                        status("#sync-conn-status", t("sync.conn.password.cleared"), false);
                        break;
                    case "run-sync":
                    case "conflict-commit": {
                        const resolutions = action === "conflict-commit" ? collectResolutions(container) : [];
                        if (action === "conflict-commit" && resolutions == null) {
                            status("#sync-run-status", t("sync.conflict.incomplete"), true);
                            return;
                        }
                        setBusy(true);
                        try {
                            const planId = action === "conflict-commit" ? state.lastView?.plan?.plan_id : null;
                            state.lastView = await invoke("run_sync", {
                                resolutions,
                                planId: planId || null,
                            });
                        } finally {
                            setBusy(false);
                        }
                        await refreshSettingsQuiet();
                        if (state.lastView?.outcome === "up_to_date") {
                            status("#sync-run-status", t("sync.outcome.up_to_date"), false);
                        }
                        break;
                    }
                    case "conflict-all-local":
                    case "conflict-all-remote": {
                        const value = action.endsWith("local") ? "local" : "remote";
                        container.querySelectorAll("input[type=radio][name^=conflict-]").forEach((r) => {
                            r.checked = value === r.value;
                        });
                        return;
                    }
                    case "init-upload":
                    case "init-download": {
                        const directionKey = action === "init-upload" ? "upload" : "download";
                        const ok = await confirmDialog(t("sync.init.confirm", {direction: t(`sync.init.${directionKey}`)}));
                        if (!ok) return;
                        setBusy(true);
                        try {
                            const report = await invoke("sync_initialize", {
                                direction: action === "init-upload" ? "upload" : "download",
                            });
                            state.lastView = {outcome: "done", report};
                        } finally {
                            setBusy(false);
                        }
                        await refreshSettingsQuiet();
                        break;
                    }
                    case "cancel-flow":
                    case "dismiss-report": {
                        // 放弃本轮首次/冲突流程（回 idle）或收起报告
                        state.lastView = null;
                        render();
                        return;
                    }
                    case "reset-overrides": {
                        await invoke("reset_sync_overrides");
                        await reloadSettings();
                        return;
                    }
                    default:
                        return;
                }
            } catch (e) {
                console.error("sync action failed:", e);
                const err = normalizeError(e);
                const message = err.code === "sync_needs_init"
                    ? t("sync.err.needs_init")
                    : err.code === "sync_stale_plan"
                        ? t("sync.err.stale_plan")
                        : err.code === "sync_schema_too_new"
                            ? t("sync.err.schema_too_new")
                            : err.message;
                // 连接操作回连接摘要，其余（同步/首次/冲突/报告）回通用配置模块内的状态行
                const target = connectionAction ? "#sync-conn-status" : "#sync-run-status";
                status(target, message, true);
            } finally {
                if (connectionAction) setConnectionBusy(false);
            }
        });
    });
}

async function refreshSettingsQuiet() {
    try {
        state.settings = await invoke("get_sync_settings");
    } catch (e) {
        console.error("refresh sync settings failed:", e);
    }
    render();
}

/** 收集冲突裁决；未全部选择时返回 null */
function collectResolutions(container) {
    const plan = state.lastView?.plan;
    if (!plan) return [];
    const resolutions = [];
    for (let i = 0; i < plan.conflicts.length; i += 1) {
        const choice = container.querySelector(`input[type=radio][name="conflict-${i}"]:checked`)?.value;
        if (!choice) return null;
        resolutions.push({key: plan.conflicts[i].key, choice});
    }
    return resolutions;
}

// ── 纯工具（node --test 覆盖）────────────────────────────────────────────────

/** 计数摘要（报告头）。 */
export function countSummary(summary) {
    const counts = {appliedRemote: 0, appliedLocal: 0, overridden: 0, pendingPlugins: 0, pendingSecrets: 0, preservedUnknown: 0};
    for (const entry of summary) {
        switch (entry.kind) {
            case "applied":
                if (entry.from === "remote") counts.appliedRemote += 1;
                else counts.appliedLocal += 1;
                break;
            case "overridden": counts.overridden += 1; break;
            case "pending_plugin": counts.pendingPlugins += 1; break;
            case "pending_secret": counts.pendingSecrets += 1; break;
            case "preserved_unknown": counts.preservedUnknown += 1; break;
            default: break;
        }
    }
    return counts;
}

/** 冲突值的人读摘要：长字符串截断、对象紧凑化。 */
export function summarizeValue(value) {
    if (value === null || value === undefined) return "∅";
    let text;
    if (typeof value === "string") {
        text = value;
    } else {
        try {
            text = JSON.stringify(value);
        } catch {
            text = String(value);
        }
    }
    if (text.length > 80) {
        return `${text.slice(0, 77)}…`;
    }
    return text || '""';
}

/** item key 的短展示（去掉分片前缀，保留可读段）。 */
export function shortItem(item) {
    const hash = item.indexOf("#");
    return hash >= 0 ? item.slice(hash + 1) : item;
}

/** Unix 秒 → 本地时间文本（无效返回 "-"）。 */
export function formatSyncTime(unixSeconds) {
    if (!unixSeconds) return "-";
    const date = new Date(unixSeconds * 1000);
    const pad = (n) => String(n).padStart(2, "0");
    return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

function escapeAttr(str) {
    return String(str).replace(/"/g, "&quot;").replace(/'/g, "&#39;");
}
