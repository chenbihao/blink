/**
 * 0.22.13 首次启动引导窗口——分步向导。
 *
 * 4 步（步步可跳过/后退）：核心快捷键 → 常用开关 → 引擎增强 → 完成。
 * 第 1 步每个 Chord 快捷键右侧带开关，直接开启该动作的全局快捷键
 * （与设置页 chord tab 同一 chord_bindings.global 契约，保留已有自定义全局键）。
 * 任何退出路径（完成/跳过/关窗）都标记已完成当前版引导（onboarding_version）：
 * - 本页走 complete_onboarding 命令（版本常量唯一真源在后端）；
 * - 窗口 X 关闭由后端 CloseRequested 回调兜底。
 * 引导内容随版本更新：后端 ONBOARDING_VERSION 自增即会让老用户补看一次。
 *
 * 纯逻辑（步骤状态机/OCR 编排纯函数）在 ./welcome/wizard.js，本模块只做 DOM 与 invoke。
 */

import {commandErrorText, getCurrentWindow, invoke, listen} from "./shared/tauri.js";
import {applyI18n, getLang, onLangChange, setLang, t} from "./i18n/index.js";
import {normalizeCombo, renderCombo} from "./shared/kbd.js";
import {EVENTS} from "./shared/event-names.js";
import {canRetryGlobalHotkey, configuredGlobalHotkey, globalHotkeyStatusTextKey} from "./shared/global-hotkey.js";
import {applyTheme} from "./shared/theme.js";
import {affectsSharedConfig, connectConfigActivity, createConfigRefresher, withConfigActivity} from "./shared/config-sync.js";
import {createConfigLoadNotice} from "./shared/config-load-notice.js";
import {buildChordTogglesPayload, saveConfig} from "./shared/config-keys.js";
import {
    estimateEtaMs,
    etaTextKeyAndParams,
    formatBytes,
    progressPercent,
} from "./shared/download-progress.js";
import {
    activeOperationId,
    applyChordGlobalToBindings,
    canGoBack,
    clampStep,
    classifyInstallStage,
    installStageTextKey,
    isLastStep,
    isOcrReady,
    nextStep,
    OCR_ENGINE_ID,
    pickEngineStatus,
    prevStep,
    shouldAcceptInstallEvent,
    updateOcrDownloadProgress,
} from "./welcome/wizard.js";

// ── 快捷键数据（第 1 步）──────────────────────────────────────────────────────

// 主快捷键：全局热键，任何地方按下即可触发
const MAIN_SHORTCUT = {
    combo: "Alt+Space",
    labelKey: "welcome.shortcut.voice_input",
    hintKey: "welcome.main.hint",
};

// Chord 快捷键：仅在主窗口可见时按住 Alt + 字母键触发。
// id = 后端 chord 动作 id（chord_bindings 的 key），右侧开关写入其 global 字段
// 将组合键升级为全局快捷键；combo 为默认键位，自定义过触发键的按实际配置渲染。
const CHORD_SHORTCUTS = [
    {id: "chat", combo: "Alt+Q", labelKey: "welcome.shortcut.chat"},
    {id: "screenshot", combo: "Alt+A", labelKey: "welcome.shortcut.screenshot"},
    {id: "clipboard_history", combo: "Alt+C", labelKey: "welcome.shortcut.clipboard_history"},
    {id: "edit", combo: "Alt+E", labelKey: "welcome.shortcut.edit"},
    {id: "sticky", combo: "Alt+S", labelKey: "welcome.shortcut.sticky"},
];

// ── 第 2 步开关定义（0.22.13：悬浮球已随 0.11 划词 chord 移除，不再列入）────────

const TOGGLES = [
    {
        id: "auto_start",
        labelKey: "welcome.step2.auto_start",
        descKey: "welcome.step2.auto_start.desc",
    },
    {
        id: "chord_enabled",
        labelKey: "welcome.step2.chord",
        descKey: "welcome.step2.chord.desc",
    },
];

// ── 全局状态 ────────────────────────────────────────────────────────────────

let currentStep = 0;
/** 第 2 步开关当前值（get_config 一次性读入，改动即时 set_config 生效）。 */
let toggleValues = {auto_start: false, chord_enabled: true, chord_hint_visible: true};
/** Chord toggles 保存的 revision token：防止快速连续切换时旧请求覆盖新状态。 */
let chordToggleRevision = 0;
/** Chord toggles 最后一次后端已确认的值（用于失败回滚）。 */
let chordToggleConfirmed = {chord_enabled: false, chord_hint_visible: true};
/** chord_toggles shard 写入串行化链（promise chain）。
 *
 *  chord_toggles 是结构体分片（chordEnabled + chordHintVisible），
 *  并发 set_config 会导致 last-writer-wins 覆盖另一个字段的值。
 *  通过 promise chain 串行化所有 chord_toggles 写入，确保每次写入
 *  都基于最新的 toggleValues 构造 payload，不会丢失字段。 */
let chordTogglesWriteChain = Promise.resolve();
/** 第 1 步 chord 全局快捷键当前值（id → boolean；get_config 读入，改动即时 set_config 生效）。 */
let chordGlobalValues = {};
/** chord_bindings 快照（id → binding）：渲染实际触发键位 + 保存成功后同步。 */
let chordBindingsConfig = {};
/** chord_bindings 写入串行化链（promise chain）。
 *
 *  chord_bindings 是结构体分片（每个动作一个条目），并发 read-modify-write
 *  会 last-writer-wins 覆盖其他动作的 global/key 字段（与设置页 chord tab
 *  同一问题域），所有写入必须经此链串行执行。 */
let chordBindingsWriteChain = Promise.resolve();
/** 每个 chord 动作独立的保存 revision：旧请求迟到响应不得覆盖新状态。 */
const chordGlobalRevisions = new Map();
/** 最后一次后端已确认的全局快捷键状态（id → boolean），失败回滚真源
 *  （不重新 get_config，避免读到并发写入的中间态）。 */
const confirmedChordGlobal = new Map();
let globalHotkeyStatuses = new Map();
let globalStatusRevision = 0;
let disabledChordActions = new Set();
const globalRetries = new Set();
/** OCR 引导 UI 状态：idle | checking | not-installed | installing | ready | failed | unavailable。 */
let ocrState = "idle";
/** 最近一次 install-stage 的 stage wire 值（installing 态展示对应文案；渲染时翻译）。 */
let ocrStage = "";
/** 下载进度（installing 态非 null）：{ downloaded, total, asset, samples }。 */
let ocrProgress = null;
let ocrDownloadSize = null;
/** OCR 竞态防护代际：进入新检查/安装时自增，旧异步回调按代际失效。 */
let ocrGeneration = 0;
/** 当前安装操作的 operation_id（从后端状态真源获取，不允许首事件绑定）。
 *  install_local_engine 的终态返回值仅作完成时兜底。
 *  用于隔离不同安装操作的事件——旧操作的迟到事件不能覆盖新操作 UI。 */
let ocrOperationId = null;
let ocrListenersReady = null;

// ── 第 1 步：快捷键渲染 ──────────────────────────────────────────────────────

function renderShortcuts() {
    const container = document.getElementById("shortcut-list");
    if (!container) return;

    container.innerHTML = "";

    const mainSection = document.createElement("div");
    mainSection.className = "welcome-section welcome-section--main";

    const mainRow = document.createElement("div");
    mainRow.className = "welcome-shortcut-row welcome-shortcut-row--main";
    const mainLabel = document.createElement("span");
    mainLabel.className = "welcome-shortcut-label";
    mainLabel.textContent = t(MAIN_SHORTCUT.labelKey);
    const mainKeys = document.createElement("span");
    mainKeys.className = "welcome-shortcut-keys";
    mainKeys.appendChild(renderCombo(MAIN_SHORTCUT.combo));
    mainRow.appendChild(mainLabel);
    mainRow.appendChild(mainKeys);
    mainSection.appendChild(mainRow);

    const mainHint = document.createElement("p");
    mainHint.className = "welcome-section-hint";
    mainHint.textContent = t(MAIN_SHORTCUT.hintKey);
    mainSection.appendChild(mainHint);

    container.appendChild(mainSection);

    const chordSection = document.createElement("div");
    chordSection.className = "welcome-section welcome-section--chord";

    const chordTitle = document.createElement("div");
    chordTitle.className = "welcome-section-title";
    chordTitle.textContent = t("welcome.chord.title");
    chordSection.appendChild(chordTitle);

    const chordDesc = document.createElement("p");
    chordDesc.className = "welcome-section-desc";
    chordDesc.textContent = t("welcome.chord.desc");
    chordSection.appendChild(chordDesc);

    const chordList = document.createElement("div");
    chordList.className = "welcome-chord-list";
    for (const {id, combo, labelKey} of CHORD_SHORTCUTS) {
        const binding = chordBindingsConfig[id];
        // 自定义过触发键的按实际配置渲染；空 key = 未覆盖默认（后端按 default_key 解析）
        const comboStr = binding?.key
            ? normalizeCombo(binding.modifiers ?? ["alt"], binding.key)
            : combo;
        const isGlobal = chordGlobalValues[id] === true;

        const row = document.createElement("div");
        row.className = isGlobal ? "welcome-shortcut-row is-global" : "welcome-shortcut-row";
        const label = document.createElement("span");
        label.className = "welcome-shortcut-label";
        label.textContent = t(labelKey);

        const side = document.createElement("span");
        side.className = "welcome-shortcut-side";
        const keys = document.createElement("span");
        keys.className = "welcome-shortcut-keys";
        keys.appendChild(renderCombo(comboStr));
        side.appendChild(keys);

        // 状态标签：开关表示全局配置开/关，注册结果在下方单独展示。
        const mode = document.createElement("span");
        mode.className = isGlobal ? "welcome-shortcut-mode is-on" : "welcome-shortcut-mode";
        mode.textContent = t(isGlobal ? "welcome.shortcut.mode.global" : "welcome.shortcut.mode.window");
        side.appendChild(mode);

        // 全局快捷键开关：打开 = 组合键注册为系统级全局键（任意界面可触发）
        const wrap = document.createElement("label");
        wrap.className = "welcome-switch";
        const input = document.createElement("input");
        input.type = "checkbox";
        input.setAttribute("aria-label", `${t(labelKey)} · ${t("chord.global.title")}`);
        input.checked = isGlobal;
        input.addEventListener("change", () => {
            setGlobalRowVisual(row, input.checked);
            applyChordGlobal(id, input.checked);
        });
        const slider = document.createElement("span");
        slider.className = "welcome-switch-slider";
        wrap.appendChild(input);
        wrap.appendChild(slider);
        side.appendChild(wrap);

        row.appendChild(label);
        row.appendChild(side);
        const entry = document.createElement("div");
        entry.className = "welcome-shortcut-entry";
        entry.appendChild(row);
        const status = document.createElement("div");
        status.className = "welcome-global-status";
        status.dataset.id = id;
        status.setAttribute("aria-live", "polite");
        entry.appendChild(status);
        chordList.appendChild(entry);
    }
    chordSection.appendChild(chordList);

    const globalHint = document.createElement("p");
    globalHint.className = "welcome-section-hint";
    globalHint.textContent = t("welcome.chord.global_hint");
    chordSection.appendChild(globalHint);

    const settings = document.createElement("button");
    settings.type = "button";
    settings.className = "btn-link welcome-hotkey-settings";
    settings.textContent = t("welcome.chord.settings");
    settings.addEventListener("click", async () => {
        try {
            await invoke("open_settings_tab", {tab: "chord"});
        } catch (error) {
            showWelcomeError(commandErrorText(error, t("welcome.error.save_failed")));
        }
    });
    chordSection.appendChild(settings);

    container.appendChild(chordSection);
    updateGlobalHotkeyStatusDom();
}

/** 开关表示配置已开启，生效与否由系统注册结果独立显示。 */
function updateGlobalHotkeyStatusDom() {
    document.querySelectorAll(".welcome-global-status[data-id]").forEach((el) => {
        const id = el.dataset.id;
        el.replaceChildren();
        el.hidden = chordGlobalValues[id] !== true;
        if (el.hidden) return;
        const fallback = CHORD_SHORTCUTS.find((item) => item.id === id)?.combo.split("+").pop().toLowerCase();
        const combo = configuredGlobalHotkey(chordBindingsConfig[id], fallback);
        if (combo) {
            const label = document.createElement("span");
            label.textContent = `${t("chord.global.title")}：`;
            el.appendChild(label);
            el.appendChild(renderCombo(normalizeCombo(combo.modifiers, combo.key)));
        }
        const status = globalHotkeyStatuses.get(id);
        const pending = globalRetries.has(id);
        const text = document.createElement("span");
        text.className = status?.registered ? "is-ok" : status ? "is-warn" : "";
        text.textContent = t(disabledChordActions.has(id) ? "config.chord.disabled" : pending ? "chord.global.retrying" : globalHotkeyStatusTextKey(status));
        el.appendChild(text);
        if (!disabledChordActions.has(id) && canRetryGlobalHotkey(status)) {
            const retry = document.createElement("button");
            retry.type = "button";
            retry.className = "btn-small";
            retry.disabled = pending;
            retry.textContent = t(pending ? "chord.global.retrying" : "chord.global.retry");
            retry.addEventListener("click", () => retryGlobalHotkey(id));
            el.appendChild(retry);
        }
    });
}

async function retryGlobalHotkey(id) {
    if (globalRetries.has(id) || !canRetryGlobalHotkey(globalHotkeyStatuses.get(id))) return;
    const revision = chordGlobalRevisions.get(id);
    const statusRevision = globalStatusRevision;
    globalRetries.add(id);
    updateGlobalHotkeyStatusDom();
    try {
        const status = await invoke("retry_global_hotkey", {actionId: id});
        if (revision === chordGlobalRevisions.get(id) && statusRevision === globalStatusRevision) {
            globalHotkeyStatuses.set(id, status);
        }
    } catch (error) {
        if (revision === chordGlobalRevisions.get(id)) {
            showWelcomeError(commandErrorText(error, t("chord.global.retry_failed")));
        }
    } finally {
        globalRetries.delete(id);
        updateGlobalHotkeyStatusDom();
    }
}

// ── 步骤导航 ────────────────────────────────────────────────────────────────

function renderStepIndicator() {
    const container = document.getElementById("step-indicator");
    if (!container) return;
    container.innerHTML = "";
    for (let i = 0; i < 4; i++) {
        const dot = document.createElement("span");
        dot.className = i === currentStep ? "welcome-step-dot welcome-step-dot--active" : "welcome-step-dot";
        container.appendChild(dot);
    }
}

function goToStep(step) {
    currentStep = clampStep(step);
    for (let i = 0; i < 4; i++) {
        document.getElementById(`step-${i}`)?.classList.toggle("hidden", i !== currentStep);
    }
    renderStepIndicator();

    const backBtn = document.getElementById("back-btn");
    const nextBtn = document.getElementById("next-btn");
    const skipBtn = document.getElementById("skip-btn");
    if (backBtn) backBtn.disabled = !canGoBack(currentStep);
    if (nextBtn) {
        nextBtn.textContent = isLastStep(currentStep) ? t("welcome.nav.finish") : t("welcome.nav.next");
    }
    if (skipBtn) skipBtn.classList.toggle("hidden", isLastStep(currentStep));

    // 进入引擎步骤时懒探测 OCR 状态（一次性，失败不阻塞）
    if (currentStep === 2 && ocrState === "idle") {
        void loadOcrDownloadSize();
        checkOcr();
    }
}

// ── 第 2 步：常用开关 ────────────────────────────────────────────────────────

function renderToggles() {
    const container = document.getElementById("toggle-list");
    if (!container) return;
    container.innerHTML = "";

    for (const item of TOGGLES) {
        const row = document.createElement("div");
        row.className = "welcome-toggle-row";

        const text = document.createElement("div");
        text.className = "welcome-toggle-text";
        const label = document.createElement("span");
        label.className = "welcome-toggle-label";
        label.textContent = t(item.labelKey);
        const desc = document.createElement("span");
        desc.className = "welcome-toggle-desc";
        desc.textContent = t(item.id === "auto_start" && autoStartRegistrationSkipped ? "config.auto_start.debug" : item.descKey);
        text.appendChild(label);
        text.appendChild(desc);

        const wrap = document.createElement("label");
        wrap.className = "welcome-switch";
        const input = document.createElement("input");
        input.type = "checkbox";
        input.dataset.toggleId = item.id;
        input.checked = toggleValues[item.id] === true;
        if (item.id === "auto_start") {
            input.disabled = autoStartPending;
            if (autoStartPending) desc.textContent = t("config.auto_start.pending");
        }
        input.addEventListener("change", () => applyToggle(item.id, input.checked));
        const slider = document.createElement("span");
        slider.className = "welcome-switch-slider";
        wrap.appendChild(input);
        wrap.appendChild(slider);

        row.appendChild(text);
        row.appendChild(wrap);
        container.appendChild(row);
    }
}

/** 开关写入即生效（与设置页同一 set_config 通道）。
 *
 *  chord_toggles 写入通过 chordTogglesWriteChain 串行化，
 *  确保并发切换不会导致后端覆盖（last-writer-wins 数据丢失）。 */
async function applyToggle(id, enabled) {
    if (id === "auto_start" && autoStartPending) return;
    const prevValue = toggleValues[id];
    if (id === "auto_start") {
        autoStartPending = true;
        const input = document.querySelector('[data-toggle-id="auto_start"]');
        if (input) {
            input.disabled = true; input.setAttribute("aria-busy", "true");
            const desc = input.closest(".welcome-toggle-row")?.querySelector(".welcome-toggle-desc");
            if (desc) desc.textContent = t("config.auto_start.pending");
        }
    }
    toggleValues[id] = enabled;
    try {
        if (id === "auto_start") {
            await saveConfig("auto_start", enabled, {expected: prevValue === true});
        } else if (id === "chord_enabled") {
            // chord_toggles 是结构体分片：通过串行化链写入，
            // 每次都从最新 toggleValues 构造 payload，避免并发覆盖 chord_hint_visible
            const rev = ++chordToggleRevision;
            const payload = buildChordTogglesPayload(
                toggleValues.chord_enabled === true,
                toggleValues.chord_hint_visible === true,
            );
            await new Promise((resolve, reject) => {
                chordTogglesWriteChain = chordTogglesWriteChain.then(async () => {
                    try {
                        await saveConfig("chord_toggles", payload, {expected: buildChordTogglesPayload(chordToggleConfirmed.chord_enabled, chordToggleConfirmed.chord_hint_visible)});
                        resolve();
                    } catch (err) {
                        reject(err);
                    }
                });
            });
            // 串行写入一旦成功，payload 就是此刻真实的后端已确认状态。
            // 即使 UI 已有更新 revision，也必须推进 confirmed 快照，供后一笔失败回滚。
            chordToggleConfirmed = {
                chord_enabled: payload.chordEnabled,
                chord_hint_visible: payload.chordHintVisible,
            };
            // 旧请求的迟到响应不再更新 UI。
            if (rev !== chordToggleRevision) return;
        }
    } catch (e) {
        console.error(`welcome: set_config ${id} failed:`, e);
        // 回滚 checkbox 和内存中的 toggleValues
        toggleValues[id] = prevValue;
        if (id === "chord_enabled") {
            chordToggleRevision++; // 使任何在途请求失效
            toggleValues.chord_enabled = chordToggleConfirmed.chord_enabled;
            toggleValues.chord_hint_visible = chordToggleConfirmed.chord_hint_visible;
        }
        renderToggles();
        // 向用户显示可理解的错误
        showWelcomeError(commandErrorText(e, t("welcome.error.save_failed")));
    } finally {
        if (id === "auto_start") {
            autoStartPending = false;
            const input = document.querySelector('[data-toggle-id="auto_start"]');
            if (input) {
                input.disabled = false; input.removeAttribute("aria-busy");
                const desc = input.closest(".welcome-toggle-row")?.querySelector(".welcome-toggle-desc");
                if (desc) desc.textContent = t(autoStartRegistrationSkipped ? "config.auto_start.debug" : TOGGLES.find((item) => item.id === "auto_start").descKey);
            }
        }
    }
}

// ── 瞬时错误提示（第 1/2 步开关保存失败共用）────────────────────────────────

let welcomeErrorTimer = 0;

/** 底部居中显示一条错误提示，4 秒后自动隐藏；新消息覆盖旧消息与旧 timer。 */
function showWelcomeError(message) {
    const msgEl = document.getElementById("welcome-error");
    if (!msgEl) return;
    msgEl.textContent = message;
    msgEl.classList.remove("hidden");
    if (welcomeErrorTimer) clearTimeout(welcomeErrorTimer);
    welcomeErrorTimer = setTimeout(() => {
        msgEl.classList.add("hidden");
        welcomeErrorTimer = 0;
    }, 4000);
}

// ── 第 1 步：Chord 全局快捷键开关（复用设置页 chord tab 同一契约）────────────

/** 开关切换时原位更新行视觉（状态标签 + 键帽染色），不重建列表避免闪烁。
 *  乐观更新：保存失败由 applyChordGlobal 回滚 chordGlobalValues 后整体重渲染。 */
function setGlobalRowVisual(row, isOn) {
    row.classList.toggle("is-global", isOn);
    const mode = row.querySelector(".welcome-shortcut-mode");
    if (mode) {
        mode.classList.toggle("is-on", isOn);
        mode.textContent = t(isOn ? "welcome.shortcut.mode.global" : "welcome.shortcut.mode.window");
    }
}

/** 开关写入即生效（chord_bindings.global 字段级更新）。
 *
 *  开启保留已有 Custom，否则使用 `{mode:"follow_chord"}`；关闭删除 global 字段。
 *
 *  **串行化 + revision**：chord_bindings 是结构体分片，写入经 promise chain
 *  串行执行（并发 read-modify-write 会 last-writer-wins 丢其他动作的字段）；
 *  每个动作独立 revision，被新请求取代的旧响应不更新 UI。
 *  失败时从 confirmedChordGlobal 真源回滚，不重新 get_config。 */
function applyChordGlobal(id, enabled) {
    return withConfigActivity("chord_bindings", () => applyChordGlobalImpl(id, enabled));
}

async function applyChordGlobalImpl(id, enabled) {
    const rev = (chordGlobalRevisions.get(id) ?? 0) + 1;
    chordGlobalRevisions.set(id, rev);
    chordGlobalValues[id] = enabled;
    updateGlobalHotkeyStatusDom();

    let failure = null;
    const result = await new Promise((resolve) => {
        chordBindingsWriteChain = chordBindingsWriteChain.then(async () => {
            if (rev !== chordGlobalRevisions.get(id)) return resolve("superseded");
            try {
                const fullCfg = await invoke("get_config");
                if (rev !== chordGlobalRevisions.get(id)) return resolve("superseded");
                const next = applyChordGlobalToBindings(fullCfg?.chord_bindings, id, enabled);
                const expected = JSON.parse(JSON.stringify(fullCfg?.chord_bindings ?? {}));
                const visible = chordBindingsConfig[id]?.global;
                if (expected[id] && visible) expected[id].global = visible;
                else if (expected[id]) delete expected[id].global;
                else if (visible) expected[id] = {key: "", modifiers: ["alt"], global: visible};
                await saveConfig("chord_bindings", next, {expected});
                // 已落库的成功必须推进 confirmed，即使 UI revision 已更新。
                confirmedChordGlobal.set(id, enabled);
                chordBindingsConfig = next;
                if (rev !== chordGlobalRevisions.get(id)) return resolve("superseded");
                resolve("ok");
            } catch (err) {
                failure = err;
                console.error(`welcome: set chord global (${id}) failed:`, err);
                resolve("failed");
            }
        }).catch((err) => {
            // chain 内部不应抛出（已 try-catch），防御性兜底
            failure = err;
            console.error("welcome: chord bindings write chain error:", err);
            resolve("failed");
        });
    });
    if (result === "ok") updateGlobalHotkeyStatusDom();
    // 被取代时新请求负责最新状态
    if (result !== "failed") return;
    // 失败返回时已有更新的请求接管同一动作：回滚会覆盖新请求的 UI 状态，跳过
    if (rev !== chordGlobalRevisions.get(id)) return;

    chordGlobalValues[id] = confirmedChordGlobal.get(id) === true;
    renderShortcuts();
    showWelcomeError(commandErrorText(failure, t("welcome.error.save_failed")));
}

// ── 第 3 步：OCR 引导编排（复用引擎页同一条 install 命令与进度事件）────────────

/** installing 态的主文案：按当前阶段显示（下载中/校验中/…），未知阶段回退「准备中」。 */
function ocrStageText() {
    const stage = ocrStage || "preparing";
    const asset = ocrProgress?.asset;
    if (stage === "downloading" && asset) {
        const label = t("welcome.step3.ocr.downloading", {
            index: asset.index,
            count: asset.count,
            asset: t(`welcome.step3.ocr.asset.${asset.kind}`),
        });
        return asset.attempt > 1
            ? `${label} · ${t("welcome.step3.ocr.retrying_source", {attempt: asset.attempt})}`
            : label;
    }
    return t(installStageTextKey(stage));
}

async function loadOcrDownloadSize() {
    try {
        const catalog = await invoke("get_local_engine_catalog");
        const item = Array.isArray(catalog) ? catalog.find((entry) => entry.engine_id === OCR_ENGINE_ID) : null;
        ocrDownloadSize = item?.download_size_bytes ?? null;
        renderOcrStatus();
    } catch (error) {
        console.debug("welcome: OCR 下载大小暂不可用", error);
    }
}

/** 渲染下载进度区（仅 installing 且收到过进度事件时可见）。 */
function renderOcrProgress() {
    const wrap = document.getElementById("ocr-progress");
    const fill = document.getElementById("ocr-progress-fill");
    const textEl = document.getElementById("ocr-progress-text");
    if (!wrap || !fill || !textEl) return;

    const showProgress = ocrState === "installing" && ocrProgress !== null && ocrStage === "downloading";
    wrap.classList.toggle("hidden", !showProgress);
    if (!showProgress) return;

    const {downloaded, total, samples} = ocrProgress;
    const percent = progressPercent(downloaded, total);

    fill.classList.toggle("download-progress__fill--indeterminate", percent === null);
    fill.style.width = percent === null ? "" : `${percent}%`;

    const parts = [];
    if (percent !== null) {
        parts.push(t("local_engine.progress.bytes", {
            downloaded: formatBytes(downloaded),
            total: formatBytes(total),
            percent,
        }));
    } else {
        parts.push(t("local_engine.progress.unknown_total", {downloaded: formatBytes(downloaded)}));
    }
    const eta = etaTextKeyAndParams(estimateEtaMs(samples, total));
    if (eta) parts.push(t(eta.key, eta.params));
    textEl.textContent = parts.join(" · ");
}

function renderOcrStatus() {
    const statusEl = document.getElementById("ocr-status");
    const btn = document.getElementById("ocr-install-btn");
    if (!statusEl || !btn) return;

    const badge = document.getElementById("ocr-download-size");
    if (badge) {
        const showSize = ocrDownloadSize > 0 && ["not-installed", "failed"].includes(ocrState);
        badge.classList.toggle("hidden", !showSize);
        if (showSize) badge.textContent = t("welcome.step3.ocr.size", {size: formatBytes(ocrDownloadSize)});
    }

    statusEl.classList.remove("welcome-engine-status--ok");
    switch (ocrState) {
        case "checking":
            statusEl.textContent = t("welcome.step3.ocr.checking");
            btn.disabled = true;
            btn.classList.add("hidden");
            break;
        case "not-installed":
            statusEl.textContent = "";
            btn.disabled = false;
            btn.textContent = t("welcome.step3.ocr.action");
            btn.classList.remove("hidden");
            break;
        case "installing":
            statusEl.textContent = ocrStageText();
            btn.disabled = true;
            btn.classList.add("hidden");
            break;
        case "ready":
            statusEl.textContent = t("welcome.step3.ocr.ready");
            statusEl.classList.add("welcome-engine-status--ok");
            btn.classList.add("hidden");
            break;
        case "failed":
            statusEl.textContent = t("welcome.step3.ocr.failed");
            btn.disabled = false;
            btn.textContent = t("welcome.step3.ocr.retry");
            btn.classList.remove("hidden");
            break;
        case "unavailable":
        default:
            statusEl.textContent = t("welcome.step3.ocr.unavailable");
            btn.classList.add("hidden");
            break;
    }
    renderOcrProgress();
}

function setOcrState(state) {
    ocrState = state;
    if (state !== "installing") {
        ocrStage = "";
        ocrProgress = null;
        ocrOperationId = null;
    }
    renderOcrStatus();
}

/** 后端 CommandError 的 code 提取（非对象错误返回空串）。 */
function errorCodeOf(err) {
    return err && typeof err === "object" ? String(err.code ?? "") : "";
}

async function checkOcr() {
    const gen = ++ocrGeneration;
    setOcrState("checking");
    try {
        // 就绪判定用引擎级状态（ORT+模型联合提交，environment=ready 即可用）；
        // 模型目录 list_engine_models 只注册了 FunASR，OCR 查询恒为空。
        const list = await invoke("get_local_engine_status", {engineId: OCR_ENGINE_ID});
        if (gen !== ocrGeneration) return; // 旧代际结果丢弃
        const status = pickEngineStatus(list, OCR_ENGINE_ID);
        const activeOpId = activeOperationId(status);
        if (activeOpId) {
            ocrOperationId = activeOpId;
            ocrStage = status.status.operation.stage;
            setOcrState("installing");
            void bindOcrOperationFromStatus(gen);
        } else {
            setOcrState(isOcrReady(status) ? "ready" : "not-installed");
        }
    } catch (e) {
        console.error("welcome: get_local_engine_status failed:", e);
        if (gen !== ocrGeneration) return;
        setOcrState("unavailable");
    }
}

const OCR_OPERATION_BIND_INTERVAL_MS = 750;

/**
 * 安装命令本身直到终态才返回，因此安装进行中必须主动从状态真源取得
 * operation_id。在绑定完成前事件监听器保持 fail-closed。
 * 安装全程保持单飞轮询，覆盖慢探测超过两秒、错过阶段/终态事件和外部安装。
 */
async function bindOcrOperationFromStatus(gen) {
    while (gen === ocrGeneration && ocrState === "installing") {
        try {
            const list = await invoke("get_local_engine_status", {engineId: OCR_ENGINE_ID});
            if (gen !== ocrGeneration || ocrState !== "installing") return null;
            const status = pickEngineStatus(list, OCR_ENGINE_ID);
            const activeOpId = activeOperationId(status);
            if (activeOpId) {
                // 首次绑定时补回已错过的阶段；后续不让快照的粗粒度阶段
                // 覆盖 install-stage 事件里的 verifying/promoting 等细阶段。
                if (ocrOperationId !== activeOpId) {
                    ocrStage = status.status.operation.stage;
                    ocrProgress = null;
                } else if (!ocrStage || ["pending", "preparing"].includes(ocrStage)) {
                    ocrStage = status.status.operation.stage;
                }
                ocrOperationId = activeOpId;
                renderOcrStatus();
            } else if (ocrOperationId || isOcrReady(status)) {
                setOcrState(isOcrReady(status) ? "ready" : "failed");
                return null;
            }
        } catch (error) {
            console.debug("welcome: OCR 安装状态暂不可用", error);
        }
        await new Promise((resolve) => setTimeout(resolve, OCR_OPERATION_BIND_INTERVAL_MS));
    }
    return null;
}

/*
 * 安装命令是终态兜底；轮询不 await 命令，也不从未经校验的事件绑定身份。
 */
async function installOcr() {
    if (ocrState === "installing") return;
    const gen = ++ocrGeneration;
    ocrOperationId = null;
    ocrStage = "preparing";
    setOcrState("installing");
    try {
        await watchInstallEvents();
        if (gen !== ocrGeneration) return;
        const installPromise = invoke("install_local_engine", {
            engineId: OCR_ENGINE_ID,
            computePreference: null,
        });
        void bindOcrOperationFromStatus(gen);
        const result = await installPromise;
        if (gen !== ocrGeneration) return;
        if (result?.operation_id) ocrOperationId = result.operation_id;
        const list = await invoke("get_local_engine_status", {engineId: OCR_ENGINE_ID});
        if (gen !== ocrGeneration) return;
        setOcrState(isOcrReady(pickEngineStatus(list, OCR_ENGINE_ID)) ? "ready" : "failed");
    } catch (e) {
        if (gen !== ocrGeneration) return;
        if (errorCodeOf(e) === "already_running") {
            // 重新从真源接管；已有任务可能恰好在首次轮询前结束。
            await checkOcr();
            return;
        }
        console.error("welcome: OCR install failed:", e);
        setOcrState("failed");
    }
}

/** 监听引擎安装进度事件：接管「外部发起的安装」的进度展示与终态刷新。
 *
 *  **operation_id 隔离铁则**：
 *  - operation_id 从 get_local_engine_status 主动获取；命令终态返回值只作兜底，
 *    不允许从首事件绑定（首事件可能来自旧操作的迟到推送）。
 *  - 已绑定 operation_id 时，事件 operation_id 必须匹配才接受。
 *  - 未绑定 operation_id 时拒绝事件，避免旧操作迟到推送污染当前 UI。 */
function watchInstallEvents() {
    if (ocrListenersReady) return ocrListenersReady;
    const registrations = [];
    // 阶段事件：更新 installing 态的主文案（下载中/校验中/…）
    registrations.push(listen(EVENTS.LOCAL_ENGINE_INSTALL_STAGE, (ev) => {
        const p = ev?.payload;
        if (!p || p.engine_id !== OCR_ENGINE_ID) return;
        if (ocrState !== "installing") return;
        if (!shouldAcceptInstallEvent(ocrOperationId, p.operation_id).accept) return;
        const kind = classifyInstallStage(p.stage);
        if (kind === "active") {
            if (ocrState === "installing") {
                ocrStage = p.stage;
                renderOcrStatus();
            }
            return;
        }
        // 终态：稍候重查（给安装命令收尾提交状态留出时间）；已就绪则不折腾
        if (ocrState === "ready") return;
        // 终态事件到达时清理 operation 状态
        ocrOperationId = null;
        const gen = ocrGeneration;
        setTimeout(() => {
            if (gen === ocrGeneration && ocrState === "installing") checkOcr();
        }, 600);
    }));

    // 字节进度事件：更新下载进度条与 ETA（仅 installing 态消费）
    registrations.push(listen(EVENTS.LOCAL_ENGINE_INSTALL_PROGRESS, (ev) => {
        const p = ev?.payload;
        if (!p || p.engine_id !== OCR_ENGINE_ID) return;
        if (ocrState !== "installing") return;
        if (!shouldAcceptInstallEvent(ocrOperationId, p.operation_id).accept) return;
        const next = updateOcrDownloadProgress(ocrProgress, p, Date.now());
        if (next === ocrProgress) return;
        ocrProgress = next;
        // 补偿建立 operation_id 前丢失的下载阶段事件。
        if (["pending", "preparing", ""].includes(ocrStage)) ocrStage = "downloading";
        renderOcrStatus();
    }));
    ocrListenersReady = Promise.all(registrations).catch((error) => {
        // 状态轮询仍会接管终态与粗粒度阶段，监听失败不能成为永久等待。
        console.warn("welcome: OCR 进度监听失败，使用状态轮询", error);
    });
    return ocrListenersReady;
}

// ── 完成/退出 ───────────────────────────────────────────────────────────────

async function finish() {
    ++ocrGeneration;
    try {
        await invoke("complete_onboarding");
    } catch (e) {
        console.error("welcome: complete_onboarding failed:", e);
    }
    getCurrentWindow()?.close();
}

let autoStartPending = false;
let autoStartRegistrationSkipped = false;
let welcomeReady = false;
let welcomeConfigInitialized = false;
let welcomeConfigSnapshot = "";
let welcomeInitialization = null;
let welcomeListening = false;
const configLoadNotice = createConfigLoadNotice(document.querySelector(".welcome-body"), () => welcomeReady ? welcomeConfigRefresher.refresh() : init(), "welcome-btn");
const welcomeConfigRefresher = createConfigRefresher({
    read: () => invoke("get_config"),
    apply: applyWelcomeConfig,
    onError: (error) => { console.error("welcome config refresh failed:", error); configLoadNotice.show(error); },
});
connectConfigActivity(welcomeConfigRefresher);

function applyWelcomeConfig(cfg) {
    configLoadNotice.clear();
    MAIN_SHORTCUT.combo = cfg.hotkey?.display || "Alt+Space";
    toggleValues = {auto_start: cfg.auto_start === true, chord_enabled: cfg.chord_enabled === true, chord_hint_visible: cfg.chord_hint_visible !== false};
    autoStartRegistrationSkipped = cfg.auto_start_registration_skipped === true;
    chordToggleConfirmed = {chord_enabled: toggleValues.chord_enabled, chord_hint_visible: toggleValues.chord_hint_visible};
    chordBindingsConfig = cfg.chord_bindings ?? {};
    disabledChordActions = new Set(cfg.disabled_chord_actions ?? []);
    for (const {id} of CHORD_SHORTCUTS) {
        chordGlobalRevisions.set(id, (chordGlobalRevisions.get(id) ?? 0) + 1);
        const enabled = chordBindingsConfig[id]?.global != null;
        chordGlobalValues[id] = enabled;
        confirmedChordGlobal.set(id, enabled);
    }
    applyTheme(cfg.theme || "auto");
    if (!welcomeConfigInitialized || (cfg.language && cfg.language !== getLang())) {
        if (cfg.language) setLang(cfg.language);
        applyI18n();
    }
    welcomeConfigInitialized = true;
    const snapshot = JSON.stringify([MAIN_SHORTCUT.combo, toggleValues, chordBindingsConfig, cfg.disabled_chord_actions, autoStartRegistrationSkipped]);
    if (welcomeReady && snapshot !== welcomeConfigSnapshot) { renderShortcuts(); renderToggles(); }
    welcomeConfigSnapshot = snapshot;
}

// ── 初始化 ────────────────────────────────────────────────────────────────

function init() {
    if (welcomeReady) return Promise.resolve();
    if (!welcomeInitialization) welcomeInitialization = initializeWelcome()
        .catch((error) => { console.error("welcome init failed:", error); configLoadNotice.show(error); })
        .finally(() => { welcomeInitialization = null; });
    return welcomeInitialization;
}

async function initializeWelcome() {
    if (!welcomeListening) {
        await listen(EVENTS.CONFIG_CHANGED, (event) => {
            if (affectsSharedConfig(event.payload)) {
                if (!welcomeReady) init();
                welcomeConfigRefresher.refresh();
            }
        }).catch((error) => console.warn("welcome config listener unavailable; focus will reload:", error));
        welcomeListening = true;
    }
    welcomeConfigRefresher.refresh();
    await welcomeConfigRefresher.ready();

    await listen(EVENTS.GLOBAL_HOTKEY_STATUS, (event) => {
        ++globalStatusRevision;
        globalHotkeyStatuses = new Map((Array.isArray(event.payload) ? event.payload : []).map((s) => [s.actionId, s]));
        updateGlobalHotkeyStatusDom();
    }).catch((error) => console.error("welcome: listen global hotkey status failed:", error));

    try {
        const revision = globalStatusRevision;
        const statuses = await invoke("get_global_hotkey_statuses");
        if (revision === globalStatusRevision) {
            globalHotkeyStatuses = new Map((Array.isArray(statuses) ? statuses : []).map((s) => [s.actionId, s]));
        }
    } catch (error) {
        console.error("welcome: get global hotkey statuses failed:", error);
    }

    welcomeReady = true;
    renderShortcuts();
    renderToggles();
    renderOcrStatus();
    watchInstallEvents();
    onLangChange(() => {
        renderShortcuts();
        renderToggles();
        renderOcrStatus();
        goToStep(currentStep); // 刷新底部按钮文案
    });
}

/** 导航/退出不依赖配置读取成功；只绑定一次，重试不重复注册。 */
function initNavigation() {
    // 导航按钮
    document.getElementById("back-btn")?.addEventListener("click", () => goToStep(prevStep(currentStep)));
    document.getElementById("next-btn")?.addEventListener("click", () => {
        if (isLastStep(currentStep)) {
            finish();
        } else {
            goToStep(nextStep(currentStep));
        }
    });
    document.getElementById("skip-btn")?.addEventListener("click", finish);

    // 丝滑小妙招入口（0.25.28）：等同「开始使用」——先发 open_settings_tab（await 确保指令
    // 在关窗前送达后端），再 finish() 完成引导并关闭引导页
    document.getElementById("guide-btn")?.addEventListener("click", async () => {
        try {
            await invoke("open_settings_tab", {tab: "guide"});
        } catch (e) {
            console.error("welcome: open guide failed:", e);
        }
        finish();
    });

    // 第 3 步按钮
    document.getElementById("ocr-install-btn")?.addEventListener("click", installOcr);
    document.getElementById("voice-engines-btn")?.addEventListener("click", async () => {
        try {
            await invoke("open_settings_tab", {tab: "engines"});
        } catch (e) {
            console.error("welcome: open_settings_tab failed:", e);
        }
    });

    goToStep(currentStep);
}

initNavigation();
window.addEventListener("focus", () => welcomeReady ? welcomeConfigRefresher.refresh() : init());
init();
