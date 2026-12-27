/**
 * 关于 Tab 模块
 * 包含：版本信息、许可、源码仓库、检查更新
 *
 * 0.9.5 拆分时误用 get_about_info（后端无此命令，报 not found）+ 字段名
 * (tauri_version/webview_version) 与后端 get_app_info 返回不匹配；0.9.5.1 还原原版。
 * 0.17.1：新增 release notes 展示（Markdown 渲染）
 * 0.25.10：新增一键更新（invoke install_update + UPDATE_INSTALL_PROGRESS 进度事件）
 * 0.25.19：更新日志多版本分组展示（跳版升级时从新到旧列出全部待更新版本）
 * 0.26.19：新增「开源与许可」声明入口（get_license_notices，含托管 Everything 官方 License.txt 全文）
 * 0.28.9：新增「更新日志」按钮（recent_updates 最近发布列表，随时可看不依赖有新版本）
 * 0.31.12：新增「检查预发布版」按钮——检查与安装预发布版；「更新日志」列出预发布版并打标签
 */
import {invoke, listen, normalizeError} from "../../shared/tauri.js";
import {EVENTS} from "../../shared/event-names.js";
import {initMarkdown, renderMarkdown} from "../../shared/markdown.js";
import {t} from "../../i18n/index.js";
import {navigateSettings} from "../navigation.js";
import {saveConfig} from "../../shared/config-keys.js";
import {initDeveloperMode} from '../developer-mode.js';
import {checkArgs, degradedHint, installArgs, statusLine} from "./about-update.js";

/**
 * 初始化关于 Tab
 */
export function initAboutTab() {
    const developerMode = initDeveloperMode();
    // 初始化 Markdown 渲染器（vendor 脚本在 settings.html 底部加载）
    initMarkdown();
    loadAboutInfo();
    initCheckUpdate(developerMode);
    initLicenseNotices();

    // 丝滑小妙招入口（0.25.28）：跨 tab 跳转统一走 navigation（spec-frontend §5.7）
    document.getElementById("about-guide-open")?.addEventListener("click", () => {
        navigateSettings({tabId: "guide"}).catch((e) => console.error("navigate to guide failed:", e));
    });
}

/**
 * 开源与许可声明（0.26.19）
 *
 * 托管 Everything 属随应用再分发，MIT 要求副本附许可声明。点击「查看声明」
 * 按需拉取后端聚合的声明列表（官方 License.txt 全文 + 落地路径），再点收起。
 * 数据静态且一次性渲染，无版本竞态；加载失败保持可重试。
 */
function initLicenseNotices() {
    const btn = document.getElementById("about-licenses-open");
    const panel = document.getElementById("about-licenses");
    if (!btn || !panel) return;

    btn.addEventListener("click", async () => {
        if (!panel.hidden) {
            panel.hidden = true;
            return;
        }
        if (!panel.dataset.loaded) {
            try {
                const notices = await invoke("get_license_notices");
                renderLicenseNotices(panel, notices);
                panel.dataset.loaded = "1";
            } catch (e) {
                console.error("get_license_notices failed:", e);
                panel.textContent = t("about.license.load_failed");
                // 不标记 loaded，下次点击自动重试
            }
        }
        panel.hidden = false;
    });
}

/**
 * 渲染声明条目列表。
 * 结构与后端 LicenseNotice 对齐；installed_path 为磁盘上的许可文件位置
 * （mono 展示合理），声明正文用 pre 保持原文排版、正文断行。
 */
function renderLicenseNotices(panel, notices) {
    panel.innerHTML = "";
    if (!Array.isArray(notices) || !notices.length) {
        panel.textContent = t("about.license.load_failed");
        return;
    }
    for (const n of notices) {
        const item = document.createElement("div");
        item.className = "about-license-item";

        const head = document.createElement("div");
        head.className = "about-license-head";
        const name = document.createElement("span");
        name.className = "about-license-name";
        name.textContent = n.name || n.id;
        head.appendChild(name);
        if (n.version) {
            const ver = document.createElement("span");
            ver.className = "about-license-version";
            ver.textContent = n.version;
            head.appendChild(ver);
        }
        const kind = document.createElement("span");
        kind.className = "about-license-kind";
        kind.textContent = n.license || "";
        head.appendChild(kind);
        if (n.homepage) {
            // .external-link + data-url 走统一外链委托（外部浏览器打开）
            const link = document.createElement("a");
            link.href = "#";
            link.className = "external-link about-license-homepage";
            link.dataset.url = n.homepage;
            link.textContent = t("about.license.homepage");
            head.appendChild(link);
        }
        item.appendChild(head);

        const path = document.createElement("div");
        path.className = "about-license-path";
        if (n.installed_path) {
            const label = document.createElement("span");
            label.className = "about-license-path-label";
            label.textContent = t("about.license.installed_at");
            const code = document.createElement("code");
            code.textContent = n.installed_path;
            path.appendChild(label);
            path.appendChild(code);
        } else {
            path.textContent = t("about.license.not_installed");
        }
        item.appendChild(path);

        const body = document.createElement("pre");
        body.className = "about-license-body";
        body.textContent = n.body || "";
        item.appendChild(body);

        panel.appendChild(item);
    }
}

/**
 * 加载关于信息（版本 / 许可 / 仓库）
 */
async function loadAboutInfo() {
    try {
        const info = await invoke("get_app_info");
        const versionEl = document.getElementById("about-version");
        if (versionEl) versionEl.textContent = info.version || "—";
        const licenseEl = document.getElementById("about-license");
        if (licenseEl) licenseEl.textContent = info.license || "—";
        const repoEl = document.getElementById("about-repository");
        if (repoEl) {
            const url = info.repository || "";
            repoEl.textContent = url || "—";
            // 用 data-url 而非 href，走统一的 .external-link 事件委托（外部浏览器打开）
            if (url) repoEl.dataset.url = url;
        }
    } catch (e) {
        console.error("loadAboutInfo failed:", e);
    }
}

/**
 * 检查更新按钮 + 一键更新 + 打开即自动检查 + 自动检查开关（0.26.20）
 *
 * 三条链路：
 * - 手动检查：点击按钮 → invoke check_update → 展示新版本 / notes / 「一键更新」入口
 * - 自动检查（0.26.20）：关于 tab 每次激活静默执行一次（≥60s 节流防快速切换
 *   tab 反复打 GitHub 匿名限流；「自动检查更新」关闭时不自动跑），结果渲染
 *   与手动按钮共用同一函数
 * - 安装：invoke install_update 立即返回 started，之后进度只走
 *   UPDATE_INSTALL_PROGRESS 事件（connecting → downloading → verifying → installing → 应用被
 *   安装器接管自动重启，即成功终点）；检查阶段失败走 invoke 错误，
 *   下载阶段失败走 failed 事件。
 *
 * 0.28.9 新增「更新日志」按钮：随时展开最近发布条目（含当前版本），
 * 数据来自同一次 check_update 的 recent_updates，无额外请求。
 *
 * 0.31.12 新增「检查预发布版」：与「检查更新」共用 check_update，只是把预发布版
 * 纳入候选（checkArgs）。选中预发布版时「一键更新」带上目标版本（installArgs），
 * 后端按 tag 取清单。本次运行内的自动检查与「更新日志」补查沿用最近一次检查的
 * 范围；各路检查以序号定序，过期响应丢弃（spec-frontend §5.1）。
 */
function initCheckUpdate(developerMode) {
    const btn = document.getElementById("about-check-update");
    const preBtn = document.getElementById("about-check-prerelease");
    const updateEl = document.getElementById("about-update");
    const notesEl = document.getElementById("about-release-notes");
    const notesBtn = document.getElementById("about-view-notes");
    const installBtn = document.getElementById("about-install-update");
    const progressEl = document.getElementById("about-update-progress");
    const progressBar = document.getElementById("about-update-progress-bar");
    if (!btn || !updateEl) return;

    const sourceEl = document.getElementById("about-update-source");
    const rateEl = document.getElementById("about-update-rate");

    function setInstalling(active) {
        installing = active;
        btn.disabled = active;
        if (preBtn) preBtn.disabled = active;
        installBtn.disabled = active;
    }

    function failInstall(error, manualUrl) {
        setInstalling(false);
        progressEl.hidden = true;
        updateEl.textContent = /响应体中断|error decoding response body/i.test(error)
            ? t("about.update.interrupted") : friendlyUpdateError(error, "更新失败");
        appendReleaseLink(updateEl, manualUrl || lastCheckResult?.manual_url || lastCheckResult?.release_url,
            t("about.update.manual"));
        installBtn.hidden = !lastCheckResult?.has_update;
    }

    // 先注册再发命令。started 可能晚于首个进度甚至失败事件，不再用它重置进度条。
    const listening = listen(EVENTS.UPDATE_INSTALL_PROGRESS, (event) => {
        if (!installing) return;
        const p = event?.payload || {};
        if (p.stage === "failed") {
            failInstall(p.error, p.manual_url);
            return;
        }
        progressEl.hidden = false;
        if (p.stage === "verifying" || p.stage === "installing") {
            progressBar.style.width = "100%";
            progressBar.classList.remove("about-update-progress-indeterminate");
            updateEl.textContent = t(p.stage === "verifying" ? "about.update.verifying" : "about.update.installing");
            rateEl.textContent = "";
            return;
        }
        sourceEl.textContent = p.source
            ? t("about.update.source", {host: p.source, index: p.attempt, count: p.attempts}) : "";
        if (p.stage === "connecting") {
            updateEl.textContent = t(p.attempt > 1 ? "about.update.switching" : "about.update.connecting");
            rateEl.textContent = "";
            progressBar.classList.remove("about-update-progress-indeterminate");
            progressBar.style.width = "0%";
            return;
        }
        const downloaded = formatBytes(p.downloaded);
        const size = p.total ? downloaded + " / " + formatBytes(p.total) : "";
        const speed = p.bytes_per_second != null
            ? t("about.update.speed", {speed: formatBytes(p.bytes_per_second)}) : "";
        rateEl.textContent = [size, speed].filter(Boolean).join(" · ");
        progressBar.classList.toggle("about-update-progress-indeterminate", !p.total);
        if (p.total) {
            const pct = Math.min(100, Math.round((p.downloaded / p.total) * 100));
            progressBar.style.width = pct + "%";
            updateEl.textContent = t("about.update.downloading", {percent: pct});
        } else {
            progressBar.style.width = "100%";
            updateEl.textContent = t("about.update.downloading_no_size", {downloaded});
        }
    });

    // 关闭调试入口时丢弃预发布结果和在途检查，后续自动检查恢复正式版范围。
    document.getElementById("developer-mode-hide")?.addEventListener("click", () => {
        if (!lastCheckInclusive) return;
        ++checkSeq;
        lastCheckInclusive = false;
        lastCheckResult = null;
        notesMode = null;
        if (notesEl) notesEl.hidden = true;
        if (installBtn) installBtn.hidden = true;
        if (!installing) updateEl.hidden = true;
    });

    /**
     * 执行一次检查并渲染结果（手动按钮与 tab 激活自动检查共用渲染函数
     * `renderCheckResult`；此处负责按钮态与区域重置）。
     * @param {{includePrerelease?: boolean}} [opts]
     * @returns {Promise<boolean>} 结果是否已落地；被后发起的检查取代时为 false
     */
    async function runCheck({includePrerelease = false} = {}) {
        if (installing || (includePrerelease && !developerMode?.enabled)) return false;
        const seq = ++checkSeq;
        lastCheckInclusive = includePrerelease;
        updateEl.hidden = false;
        updateEl.textContent = "…";
        notesMode = null;
        if (notesEl) {
            notesEl.hidden = true;
            notesEl.innerHTML = "";
        }
        if (installBtn) installBtn.hidden = true;
        if (progressEl) progressEl.hidden = true;
        try {
            const r = await invoke("check_update", checkArgs(includePrerelease));
            if (seq !== checkSeq) return false;
            renderCheckResult(r);
        } catch (e) {
            if (seq !== checkSeq) return false;
            updateEl.textContent = "检查失败";
            console.error("check_update failed:", e);
        }
        return true;
    }

    btn.addEventListener("click", async () => {
        btn.disabled = true;
        try {
            await runCheck();
        } finally {
            btn.disabled = installing;
        }
    });

    // 「检查预发布版」（0.31.12）：把预发布版纳入候选，找到更高的预发布版时
    // 「一键更新」安装的就是这里展示的那一版
    preBtn?.addEventListener("click", async () => {
        preBtn.disabled = true;
        try {
            await runCheck({includePrerelease: true});
        } finally {
            preBtn.disabled = installing;
        }
    });

    // 「更新日志」入口（0.28.9）：展开/收起最近发布列表。本会话还没查过或
    // 上次结果无可用数据时先补一次检查（与手动检查共用 runCheck），
    // 其余情况零请求直接渲染 recent_updates。
    notesBtn?.addEventListener("click", async () => {
        if (notesMode === "recent" && notesEl && !notesEl.hidden) {
            notesMode = null;
            notesEl.hidden = true;
            return;
        }
        notesBtn.disabled = true;
        try {
            // 本会话还没查过才补查（沿用最近一次检查的范围）；已有结果（含失败）
            // 直接如实展示，不重复打 API。补查被后发起的检查取代时不渲染
            if (!lastCheckResult && !await runCheck({includePrerelease: lastCheckInclusive})) return;
            if (notesEl) renderRecentNotes(notesEl, lastCheckResult);
            notesMode = "recent";
        } finally {
            notesBtn.disabled = false;
        }
    });

    if (installBtn) {
        installBtn.addEventListener("click", async () => {
            if (installing || !lastCheckResult?.has_update) return;
            const selected = lastCheckResult;
            ++checkSeq;
            setInstalling(true);
            updateEl.hidden = false;
            updateEl.textContent = t("about.update.preparing");
            progressEl.hidden = true;
            try {
                await listening;
                const r = await invoke("install_update", installArgs(selected));
                if (r.status === "no_update") {
                    setInstalling(false);
                    updateEl.textContent = t("about.update.latest");
                    installBtn.hidden = true;
                }
            } catch (e) {
                failInstall(normalizeError(e).message, selected.manual_url || selected.release_url);
                console.error("install_update failed:", e);
            }
        });
    }

    initAutoCheckToggle();
}

// ── 0.26.20：关于 tab 激活自动检查 + 「自动检查更新」开关 ──────────────────

/** tab 激活自动检查的最小间隔（防快速切换反复打 GitHub 匿名限流）。 */
const AUTO_CHECK_MIN_INTERVAL_MS = 60 * 1000;
let lastAutoCheckAt = 0;

/** 最近一次 check_update 原始结果（null = 本会话还没查过；供「更新日志」复用）。 */
let lastCheckResult = null;

/**
 * 本会话最近一次检查是否包含预发布版（0.31.12）：tab 激活自动检查与「更新日志」
 * 补查沿用这个范围，点过「检查预发布版」后切回关于页不会回落成「已是最新」。
 */
let lastCheckInclusive = false;

/**
 * 检查序号（0.31.12）：两个检查按钮、tab 激活自动检查与「更新日志」补查可能并发，
 * 而两种范围的结果不同，只接受最新一次发起的响应。
 */
let checkSeq = 0;
let installing = false;

/**
 * 日志区当前展示模式：null = 收起；"pending" = 检查发现更新后的待更新版本
 * 分组；"recent" = 「更新日志」按钮展开的最近发布列表。
 */
let notesMode = null;

/**
 * 关于 tab 激活钩子（settings/index.js tab 切换回调；设置页窗口预热后 init
 * 也会执行，故不能在 initAboutTab 里直接检查——那等于应用启动即查）。
 * 「自动检查更新」关闭时不自动跑（用户仍可点手动按钮）。
 * 范围沿用本会话最近一次检查（0.31.12）；迟到的响应按序号丢弃。
 */
export function onAboutTabActivated() {
    if (installing) return;
    const toggle = document.getElementById("about-auto-check");
    if (toggle && !toggle.checked) return;
    const now = Date.now();
    if (now - lastAutoCheckAt < AUTO_CHECK_MIN_INTERVAL_MS) return;
    lastAutoCheckAt = now;
    const includePrerelease = lastCheckInclusive;
    const seq = ++checkSeq;
    invoke("check_update", checkArgs(includePrerelease)).then((r) => {
        if (seq !== checkSeq) return;
        renderCheckResult(r, {includePrerelease});
    }).catch((e) => {
        // 静默自动检查失败不打扰（与手动按钮的显式错误展示区分）
        console.debug("about tab auto check failed:", e);
    });
}

/**
 * 把 check_update 结果渲染到关于 tab（手动按钮与 tab 激活自动检查共用）。
 * 手动路径的按钮禁用/区域重置由各自调用方处理，此处只渲染结果；
 * 非新版路径收起 release notes（防上次检查的旧内容残留）。
 * @param {object} r check_update 结果
 * @param {{includePrerelease?: boolean}} [opts] 本次检查的范围，决定状态行的标注
 */
function renderCheckResult(r, {includePrerelease = lastCheckInclusive} = {}) {
    const updateEl = document.getElementById("about-update");
    const notesEl = document.getElementById("about-release-notes");
    const installBtn = document.getElementById("about-install-update");
    const progressEl = document.getElementById("about-update-progress");
    if (!updateEl) return;
    lastCheckResult = r;
    updateEl.hidden = false;
    if (r.error) {
        updateEl.textContent = friendlyUpdateError(r.error);
        notesMode = null;
    } else {
        const {text, url} = statusLine(r, {includePrerelease});
        // 状态行按 DOM 构建：版本号等后端字段只进文本节点，不经 innerHTML 拼接
        // （0.31.26：检查结果可能来自经第三方代理转发的数据）
        updateEl.textContent = text;
        if (r.has_update) {
            // .external-link + data-url 走统一外链委托（外部浏览器打开）；
            // .about-update-link 套用项目统一超链样式（accent 色）
            appendReleaseLink(updateEl, url, "查看");
            if (installBtn) installBtn.hidden = false;
            renderUpdateNotes(notesEl, r);
            notesMode = "pending";
        } else {
            notesMode = null;
        }
    }
    if (!r.has_update) {
        if (notesEl) notesEl.hidden = true;
        if (installBtn) installBtn.hidden = true;
    }
    if (progressEl) progressEl.hidden = true;
}

/**
 * 「自动检查更新」开关（0.26.20）：读 app.update 分片回填，change 走
 * saveConfig("auto_check_update")（后端联动后台任务/建议槽/托盘提示与托盘重建）。
 */
function initAutoCheckToggle() {
    const toggle = document.getElementById("about-auto-check");
    if (!toggle) return;
    invoke("get_config_section", {key: "app.update"}).then((cfg) => {
        // 缺省（分片未写或后端 None）= 默认开
        toggle.checked = cfg?.auto_check_enabled !== false;
    }).catch((e) => console.error("read app.update failed:", e));

    toggle.addEventListener("change", async () => {
        const desired = toggle.checked;
        toggle.disabled = true;
        try {
            await saveConfig("auto_check_update", desired);
        } catch (err) {
            toggle.checked = !desired;
            console.error("set auto_check_update failed:", err);
        } finally {
            toggle.disabled = false;
        }
    });
}

/**
 * 渲染更新日志区（0.25.19 多版本分组）。
 *
 * r.updates 是后端筛好的待更新版本（从新到旧，已滤掉 release 模板段）：
 * - 单版本：维持 0.17.1 形态只渲染正文，版本号不重复展示（上方
 *   「新版本 x 可用」一行已示）
 * - 多版本（跳版升级）：每版一个分组——版本号标签 + 各自「查看」链接 + 正文
 * updates 缺失/为空时兜底单条 release_notes，再退到 no_notes 文案。
 */
function renderUpdateNotes(notesEl, r) {
    if (!notesEl) return;
    const updates = Array.isArray(r.updates) && r.updates.length
        ? r.updates
        : (r.release_notes || "").trim()
            ? [{version: r.latest_version, notes: r.release_notes, release_url: r.release_url,
                prerelease: !!r.latest_is_prerelease}]
            : [];
    if (!updates.length) {
        // 降级时说明是「拿不到」而不是「这一版没写」，不能落到 no_notes 误导
        notesEl.textContent = r.degraded
            ? t("about.update.notes_unavailable_hint")
            : t("about.update.no_notes");
        notesEl.hidden = false;
        return;
    }
    notesEl.innerHTML = "";
    const multi = updates.length > 1;
    for (const u of updates) {
        appendNotesSection(notesEl, u, {showTag: multi});
    }
    notesEl.hidden = false;
}

/**
 * 「更新日志」视图（0.28.9）：渲染最近发布条目列表。
 * 数据源 recent_updates（含当前版本、更早版本与预发布）；旧响应兜底 pending updates /
 * 单条 release_notes。每版都带版本号标签（与 pending 视图不同——此处没有
 * 「新版本 x 可用」的上下文，版本号必须自含），当前版本追加「（当前）」，
 * 预发布版带「预发布」标签。
 */
function renderRecentNotes(notesEl, r) {
    if (!notesEl) return;
    notesEl.innerHTML = "";
    if (!r) {
        // invoke 本身抛错（罕见；命令侧错误通常走 r.error）——如实报检查失败
        notesEl.textContent = t("about.update.failed");
        notesEl.hidden = false;
        return;
    }
    if (r.error) {
        notesEl.textContent = friendlyUpdateError(r.error);
        notesEl.hidden = false;
        return;
    }
    const recent = recentEntries(r);
    if (!recent.length) {
        notesEl.textContent = r.degraded ? degradedHint(r) : t("about.update.no_notes");
        notesEl.hidden = false;
        return;
    }
    for (const u of recent) {
        appendNotesSection(notesEl, u, {showTag: true, currentVersion: r.current_version});
    }
    notesEl.hidden = false;
}

/** recent 视图的数据源：recent_updates → pending updates → 单条 release_notes。 */
function recentEntries(r) {
    if (Array.isArray(r.recent_updates) && r.recent_updates.length) return r.recent_updates;
    if (Array.isArray(r.updates) && r.updates.length) return r.updates;
    if ((r.release_notes || "").trim()) {
        return [{version: r.latest_version, notes: r.release_notes, release_url: r.release_url,
            prerelease: !!r.latest_is_prerelease}];
    }
    return [];
}

/**
 * 追加单个版本的日志分组（两个视图共用）。
 * @param {object} opts
 * @param {boolean} opts.showTag - 展示版本号标签行（recent 视图恒真）
 * @param {string} [opts.currentVersion] - 命中时标签追加「（当前）」
 */
function appendNotesSection(notesEl, u, {showTag, currentVersion} = {}) {
    const section = document.createElement("div");
    section.className = "release-notes-version";
    if (showTag) {
        const head = document.createElement("div");
        head.className = "release-notes-version-head";
        const tag = document.createElement("span");
        tag.className = "release-notes-version-tag";
        const isCurrent = currentVersion && u.version === currentVersion;
        tag.textContent = isCurrent ? `v${u.version}${t("about.update.current_tag")}` : `v${u.version}`;
        if (isCurrent) tag.classList.add("release-notes-version-tag-current");
        head.appendChild(tag);
        if (u.prerelease) {
            const badge = document.createElement("span");
            badge.className = "release-notes-version-tag-prerelease";
            badge.textContent = t("about.update.prerelease_badge");
            head.appendChild(badge);
        }
        if (u.release_url) {
            // .external-link + data-url 走统一外链委托（外部浏览器打开）
            const link = document.createElement("a");
            link.href = "#";
            link.className = "external-link about-update-link";
            link.dataset.url = u.release_url;
            link.textContent = "查看";
            head.appendChild(link);
        }
        section.appendChild(head);
    }
    const body = document.createElement("div");
    section.appendChild(body);
    renderMarkdown(u.notes || "", {container: body});
    notesEl.appendChild(section);
}

function appendReleaseLink(container, url, label) {
    if (!url) return;
    const link = document.createElement("a");
    link.href = "#";
    link.className = "external-link about-update-link";
    link.dataset.url = url;
    link.textContent = label;
    container.append(" · ", link);
}

/** 下载量与每秒速率共用单位。 */
function formatBytes(bytes) {
    const n = Number(bytes) || 0;
    if (n >= 1048576) return `${(n / 1048576).toFixed(1)} MB`;
    if (n >= 1024) return `${(n / 1024).toFixed(1)} KB`;
    return `${n} B`;
}

/**
 * 把后端 check_update / install_update 的原始 error 字符串转成一句用户能理解的话。
 *
 * 后端返回形如：
 *   "GitHub API 返回 403 Forbidden"   —— 匿名限流（每小时 60 次）
 *   "GitHub API 返回 429 Too Many Requests"
 *   "网络请求失败: ..."                 —— 代理/断网/DNS
 *   "响应解析失败"                      —— 返回体不是 JSON
 *
 * 不识别的错误原样展示——后端措辞已经够清晰，遮遮掩掩反而难排查。
 * action 为动作前缀（检查失败 / 更新失败），随调用链路变化。
 */
function friendlyUpdateError(raw, action = "检查失败") {
    const s = String(raw || "");
    if (/403/.test(s)) return `${action}：GitHub 限流，请稍后重试`;
    if (/429/.test(s)) return `${action}：请求过于频繁，请稍后重试`;
    if (/网络/.test(s) || /Network|timeout|Timeout/i.test(s)) {
        return `${action}：网络异常，请检查代理或连接`;
    }
    if (/signature|Signature/.test(s)) return `${action}：更新包签名校验未通过，请重新检查或稍后重试`;
    return `${action}：${s}`;
}
