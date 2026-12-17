/**
 * 通用设置 Tab 模块
 * 包含：主题、语言、自动启动、搜索历史、结果数等
 */

import {applyTheme} from "../../shared/theme.js";
import {applyI18n, setLang, t} from "../../i18n/index.js";
import {buildChordTogglesPayload, saveConfig} from "../../shared/config-keys.js";
import {commandErrorText, invoke, listen} from "../../shared/tauri.js";
import {EVENTS} from "../../shared/event-names.js";
import {withConfigActivity} from "../../shared/config-sync.js";
import {createWheelModeWriter} from "./list-navigation.js";
import {getCurrentConfig} from "../shared/state.js";

const wheelModeWriter = createWheelModeWriter({
    onSaved: value => { const cfg = getCurrentConfig(); if (cfg) cfg.wheel_mode = value; },
    onError: error => {
        const el = document.getElementById("wheel-mode-status");
        if (!el) return;
        el.textContent = error ? commandErrorText(error, t("config.save_failed")) : "";
        el.classList.toggle("hidden", !error);
    },
});

// ── 优先使用国内镜像下载（network 分片本机偏好）──────────────────────────
// 只发送自己负责的字段（{preferCnMirror}，后端字段补丁），与网络页代理表单
// 互不覆盖；失败回滚控件并显示错误；订阅 network 广播保持多端一致。
let mirrorPreferenceValue = true;

async function applyMirrorPreference(checked) {
    const checkbox = document.getElementById("prefer-cn-mirror");
    const statusEl = document.getElementById("prefer-cn-mirror-status");
    if (!checkbox || checkbox.disabled) return;
    checkbox.disabled = true;
    try {
        await withConfigActivity("network", () =>
            invoke("set_config", {key: "network", value: {preferCnMirror: checked}}));
        mirrorPreferenceValue = checked;
        if (statusEl) {
            statusEl.textContent = "";
            statusEl.classList.add("hidden");
        }
    } catch (err) {
        checkbox.checked = mirrorPreferenceValue;
        if (statusEl) {
            statusEl.textContent = commandErrorText(err, t("config.save_failed"));
            statusEl.classList.remove("hidden");
        }
        console.error("set prefer_cn_mirror failed:", err);
    } finally {
        checkbox.disabled = false;
    }
}

/** 读取 network 分片并回填镜像开关（初始化与 network 广播共用）。 */
async function refreshMirrorPreference() {
    const checkbox = document.getElementById("prefer-cn-mirror");
    if (!checkbox || checkbox.disabled) return;
    try {
        const network = await invoke("get_config_section", {key: "network"});
        // network 分片落库为 snake_case（NetworkConfig 无 camelCase rename，与
        // about.js 读 app.update 的 auto_check_enabled 同约定），读错键名会导致
        // 每次重启后开关显示回退（0.28.27 遗留 bug，实际持久化一直是好的）。
        mirrorPreferenceValue = network?.prefer_cn_mirror !== false;
        checkbox.checked = mirrorPreferenceValue;
    } catch (err) {
        // 读取失败保留现有内容，不打断页面。
        console.warn("load network config failed:", err);
    }
}

/**
 * 初始化通用设置 Tab
 * @param {Object} cfg - 初始配置
 */
export function initGeneralTab(cfg) {
    // 配置回填到表单（0.9.5 拆分时丢失的 applyConfigToUI 链路，0.9.5.1 补回）
    applyGeneralConfig(cfg);

    // 0.28.27：镜像优先开关（初始化读取 + network 广播同步；写入走字段补丁）
    const mirrorCheckbox = document.getElementById("prefer-cn-mirror");
    if (mirrorCheckbox && !mirrorCheckbox.dataset.bound) {
        mirrorCheckbox.dataset.bound = "1";
        mirrorCheckbox.addEventListener("change", (e) => {
            void applyMirrorPreference(e.target.checked);
        });
        listen(EVENTS.CONFIG_CHANGED, (event) => {
            if (event?.payload?.key === "network") {
                void refreshMirrorPreference();
            }
        }).catch((error) => console.warn("mirror preference listener unavailable:", error));
        void refreshMirrorPreference();
    }

    // 自动启动
    const autoStartCheckbox = document.getElementById("auto-start");
    if (autoStartCheckbox) {
        autoStartCheckbox.addEventListener("change", async (e) => {
            const desired = e.target.checked;
            const expected = getCurrentConfig()?.auto_start === true;
            autoStartCheckbox.disabled = true;
            autoStartCheckbox.setAttribute("aria-busy", "true");
            showAutoStartStatus(t("config.auto_start.pending"));
            try {
                await saveConfig("auto_start", desired, {expected});
                const currentConfig = getCurrentConfig();
                if (currentConfig) currentConfig.auto_start = desired;
                showAutoStartStatus(currentConfig?.auto_start_registration_skipped ? t("config.auto_start.debug") : "");
            } catch (err) {
                autoStartCheckbox.checked = expected;
                showAutoStartStatus(commandErrorText(err, t("config.save_failed")), true);
                console.error("update_auto_start failed:", err);
            } finally {
                autoStartCheckbox.disabled = false;
                autoStartCheckbox.removeAttribute("aria-busy");
            }
        });
    }

    // 语言切换
    const languageSelect = document.getElementById("language");
    if (languageSelect) {
        languageSelect.addEventListener("change", async (e) => {
            const lang = e.target.value;
            try {
                await saveConfig("language", lang);
                const currentConfig = getCurrentConfig();
                if (currentConfig) currentConfig.language = lang;
                // 即时切换整页语言
                setLang(lang);
                applyI18n();
                // JS 动态生成的本地化文本（如 engines 状态徽章）由各 tab 通过
                // i18n.onLangChange 自行订阅刷新，无需在此跨 tab 调用。
            } catch (err) {
                console.error("update_language failed:", err);
            }
        });
    }

    // 主题切换
    const themeSelect = document.getElementById("theme");
    if (themeSelect) {
        const supportsOpen = globalThis.CSS?.supports("selector(:open)");
        themeSelect.addEventListener("change", async (e) => {
            const mode = e.target.value;
            applyTheme(mode); // 即时预览
            try {
                const g = readGeneral();
                await saveConfig("general_config", g);
                const currentConfig = getCurrentConfig();
                if (currentConfig) currentConfig.theme = mode;
            } catch (err) {
                console.error("update_general_config (theme) failed:", err);
            }
        });

        // 收起时滚轮切换主题，展开时交给列表滚动。
        themeSelect.addEventListener("wheel", (e) => {
            if (supportsOpen && themeSelect.matches(":open")) return;
            e.preventDefault();
            const options = themeSelect.options;
            const currentIndex = themeSelect.selectedIndex;
            let newIndex;

            if (e.deltaY > 0) {
                newIndex = Math.min(currentIndex + 1, options.length - 1);
            } else {
                newIndex = Math.max(currentIndex - 1, 0);
            }

            if (newIndex === currentIndex) return;
            themeSelect.selectedIndex = newIndex;
            themeSelect.dispatchEvent(new Event("change"));
        }, {passive: false});
    }

    // 窗口透明度
    const opacitySlider = document.getElementById("window-opacity");
    const opacityValue = document.getElementById("window-opacity-value");
    if (opacitySlider) {
        opacitySlider.addEventListener("input", (e) => {
            // 实时更新显示值
            if (opacityValue) opacityValue.textContent = `${e.target.value}%`;
        });
        opacitySlider.addEventListener("change", async (e) => {
            const opacity = parseInt(e.target.value, 10) / 100;
            try {
                await saveConfig("window_opacity", opacity);
                const currentConfig = getCurrentConfig();
                if (currentConfig) currentConfig.window_opacity = opacity;
            } catch (err) {
                console.error("update_window_opacity failed:", err);
            }
        });
    }

    const acrylicCheckbox = document.getElementById("window-acrylic");
    if (acrylicCheckbox) {
        const status = document.getElementById("window-acrylic-status");
        acrylicCheckbox.addEventListener("change", async () => {
            const enabled = acrylicCheckbox.checked;
            const expected = getCurrentConfig()?.window_acrylic === true;
            acrylicCheckbox.disabled = true;
            status.classList.add("hidden");
            try {
                await saveConfig("window_acrylic", enabled, {expected});
                const currentConfig = getCurrentConfig();
                if (currentConfig) currentConfig.window_acrylic = enabled;
            } catch (error) {
                acrylicCheckbox.checked = expected;
                status.textContent = commandErrorText(error, t("config.save_failed"));
                status.classList.remove("hidden");
                console.error("update_window_acrylic failed:", error);
            } finally {
                acrylicCheckbox.disabled = false;
            }
        });
    }

    // 搜索历史开关
    const shEnabledCheckbox = document.getElementById("search-history-enabled");
    if (shEnabledCheckbox) {
        shEnabledCheckbox.addEventListener("change", async (e) => {
            try {
                const g = readGeneral();
                await saveConfig("general_config", g);
                const currentConfig = getCurrentConfig();
                if (currentConfig) currentConfig.search_history_enabled = e.target.checked;
            } catch (err) {
                console.error("update_general_config (history enabled) failed:", err);
            }
        });
    }

    // 搜索历史天数
    const shDaysInput = document.getElementById("search-history-days");
    if (shDaysInput) {
        shDaysInput.addEventListener("change", async () => {
            try {
                const g = readGeneral();
                await saveConfig("general_config", g);
                const currentConfig = getCurrentConfig();
                if (currentConfig) currentConfig.search_history_days = g.search_history_days;
            } catch (err) {
                console.error("update_general_config (history days) failed:", err);
            }
        });
    }

    // 最大结果数
    const maxResultsInput = document.getElementById("max-results");
    if (maxResultsInput) {
        maxResultsInput.addEventListener("change", async () => {
            try {
                const g = readGeneral();
                await saveConfig("general_config", g);
                const currentConfig = getCurrentConfig();
                if (currentConfig) currentConfig.max_results = g.max_results;
            } catch (err) {
                console.error("update_general_config (max results) failed:", err);
            }
        });
    }

    // 每页结果数
    const pageSizeInput = document.getElementById("page-size");
    if (pageSizeInput) {
        pageSizeInput.addEventListener("change", async () => {
            try {
                const g = readGeneral();
                await saveConfig("general_config", g);
                const currentConfig = getCurrentConfig();
                if (currentConfig) currentConfig.page_size = g.page_size;
            } catch (err) {
                console.error("update_general_config (page size) failed:", err);
            }
        });
    }

    document.getElementById("wheel-mode")?.addEventListener("change", e => {
        void wheelModeWriter.save(e.target.value);
    });

    // Autosuggestion
    initAutosuggestion();

    // Chord 总控
    initChordToggles();
}

/**
 * 读取通用配置字段
 * @returns {Object} 通用配置对象
 */
function readGeneral() {
    const val = (id, fb) => (document.getElementById(id)?.value ?? fb);
    const checked = (id, fb) => (document.getElementById(id)?.checked ?? fb);
    return {
        theme: val("theme", "auto"),
        search_history_enabled: checked("search-history-enabled", true),
        search_history_days: parseInt(val("search-history-days", "30"), 10) || 0,
        max_results: parseInt(val("max-results", "50"), 10) || 50,
        page_size: parseInt(val("page-size", "9"), 10) || 9,
    };
}

/**
 * 初始化 Autosuggestion 设置（0.24.5 扩为 Smart Tab 建议区：总开关 + 展示策略
 * 开关组 + 降频 + 模糊阈值 + 接受键，saveConfig("autosuggest") 单命令全量保存）
 */
function initAutosuggestion() {
    const TOGGLE_IDS = [
        "suggestion-completion-enabled",
        "suggestion-context-enabled",
        "suggestion-ai-enabled",
        "suggestion-secondary-enabled",
        "suggestion-suppress-repeated",
    ];

    async function saveAutosuggest() {
        const enabled = document.getElementById("autosuggest-enabled")?.checked !== false;
        const scoreRaw = document.getElementById("autosuggest-min-score")?.value ?? "0.7";
        const minScore = Math.min(0.95, Math.max(0.5, parseFloat(scoreRaw) || 0.7));
        const tabKey = document.getElementById("autosuggest-tab-key")?.value || "Tab";
        // 0.24.5 展示策略开关组 + 降频（缺失防御：undefined → 后端 serde 默认 true 不误关）
        const toggles = {};
        for (const id of TOGGLE_IDS) {
            const el = document.getElementById(id);
            if (el) toggles[id] = el.checked !== false;
        }
        try {
            await saveConfig("autosuggest", {
                enabled,
                minScore,
                tabKey,
                completionEnabled: toggles["suggestion-completion-enabled"],
                contextSuggestionEnabled: toggles["suggestion-context-enabled"],
                aiSuggestionEnabled: toggles["suggestion-ai-enabled"],
                secondaryEnabled: toggles["suggestion-secondary-enabled"],
                suppressRepeated: toggles["suggestion-suppress-repeated"],
            });
            const currentConfig = getCurrentConfig();
            if (currentConfig) {
                currentConfig.autosuggest_enabled = enabled;
                currentConfig.autosuggest_min_score = minScore;
                currentConfig.autosuggest_tab_key = tabKey;
                currentConfig.completion_enabled = toggles["suggestion-completion-enabled"] !== false;
                currentConfig.context_suggestion_enabled = toggles["suggestion-context-enabled"] !== false;
                currentConfig.ai_suggestion_enabled = toggles["suggestion-ai-enabled"] !== false;
                currentConfig.secondary_enabled = toggles["suggestion-secondary-enabled"] !== false;
                currentConfig.suppress_repeated = toggles["suggestion-suppress-repeated"] !== false;
            }
        } catch (err) {
            // 回滚控件到最后一次后端已确认状态（与 saveChordToggles 同范式），
            // 避免保存失败时 checkbox 显示与持久化配置失步
            const last = getCurrentConfig();
            const rollback = (id, value) => {
                const el = document.getElementById(id);
                if (!el || value === undefined) return;
                if (el.type === "checkbox") el.checked = value !== false;
                else el.value = value;
            };
            rollback("autosuggest-enabled", last?.autosuggest_enabled);
            rollback("autosuggest-min-score", last?.autosuggest_min_score);
            rollback("autosuggest-tab-key", last?.autosuggest_tab_key);
            rollback("suggestion-completion-enabled", last?.completion_enabled);
            rollback("suggestion-context-enabled", last?.context_suggestion_enabled);
            rollback("suggestion-ai-enabled", last?.ai_suggestion_enabled);
            rollback("suggestion-secondary-enabled", last?.secondary_enabled);
            rollback("suggestion-suppress-repeated", last?.suppress_repeated);
            console.error("update_autosuggest_config failed:", err);
        }
    }

    const autosuggestEnabledEl = document.getElementById("autosuggest-enabled");
    if (autosuggestEnabledEl) autosuggestEnabledEl.addEventListener("change", saveAutosuggest);
    const autosuggestMinScoreEl = document.getElementById("autosuggest-min-score");
    if (autosuggestMinScoreEl) autosuggestMinScoreEl.addEventListener("change", saveAutosuggest);
    const autosuggestTabKeyEl = document.getElementById("autosuggest-tab-key");
    if (autosuggestTabKeyEl) autosuggestTabKeyEl.addEventListener("change", saveAutosuggest);
    for (const id of TOGGLE_IDS) {
        const el = document.getElementById(id);
        if (el) el.addEventListener("change", saveAutosuggest);
    }
}

/**
 * 初始化 Chord 总控设置
 */
function initChordToggles() {
    let writeChain = Promise.resolve();
    let revision = 0;
    function saveChordToggles() {
        const currentRevision = ++revision;
        const chordEnabled = document.getElementById("chord-enabled")?.checked === true;
        const chordHintVisible = document.getElementById("chord-hint-visible")?.checked === true;
        // 排队期间也保护本地意图；下一笔 CAS 使用上一笔已确认的基线。
        return withConfigActivity("chord_toggles", () => {
            writeChain = writeChain.then(async () => {
                try {
                    const last = getCurrentConfig();
                    await saveConfig("chord_toggles", buildChordTogglesPayload(chordEnabled, chordHintVisible), {expected: buildChordTogglesPayload(last?.chord_enabled, last?.chord_hint_visible !== false)});
                    const currentConfig = getCurrentConfig();
                    if (currentConfig) {
                        currentConfig.chord_enabled = chordEnabled;
                        currentConfig.chord_hint_visible = chordHintVisible;
                    }
                    if (currentRevision === revision) showChordToggleStatus("");
                } catch (err) {
                    console.error("update_chord_toggles failed:", err);
                    if (currentRevision !== revision) return;
                    // 回滚 checkbox 到最后一次后端已确认状态。
                    const currentConfig = getCurrentConfig();
                    const ce = document.getElementById("chord-enabled");
                    const ch = document.getElementById("chord-hint-visible");
                    if (ce) ce.checked = currentConfig?.chord_enabled === true;
                    if (ch) ch.checked = currentConfig?.chord_hint_visible !== false;
                    showChordToggleStatus(commandErrorText(err, t("config.save_failed")));
                }
            });
            return writeChain;
        });
    }

    async function saveClipboardEnabled() {
        const enabled = document.getElementById("clipboard-enabled")?.checked !== false;
        try {
            await saveConfig("clipboard_enabled", enabled);
            const currentConfig = getCurrentConfig();
            if (currentConfig?.clipboard) {
                currentConfig.clipboard.enabled = enabled;
            }
        } catch (err) {
            console.error("update_clipboard_enabled failed:", err);
        }
    }

    const chordEnabledEl = document.getElementById("chord-enabled");
    if (chordEnabledEl) chordEnabledEl.addEventListener("change", saveChordToggles);
    const chordHintVisibleEl = document.getElementById("chord-hint-visible");
    if (chordHintVisibleEl) chordHintVisibleEl.addEventListener("change", saveChordToggles);
    // 0.31.17：工作台失焦隐藏开关已迁入 chord 设置页 quick_panel 动作展开体
    // （renderWorkbenchDetail + saveWorkbenchDetail），此处不再维护。
}

// 〔日志设置归 debug.js、存储设置归 storage.js。此 4 函数原为 0.9.5 拆分时误塞进
//   general.js，且引用了未 import 的 invoke/confirmDialog，导致 initGeneralTab 抛
//   ReferenceError、中断 index.js init() 后续所有 tab 初始化（hotkey/engines/plugins/
//   network/context/storage/debug/about/ai/chord 全部没跑，插件页空/CHORD 空/AI 坏/
//   调试坏/文件搜索坏的共同根因）。0.9.5.1 移除，由各自归属 tab 承接。〕

/**
 * 把后端配置回填到通用设置表单
 * （拆自原 settings.js applyConfigToUI 的 general 字段段；setLang/applyTheme 由 index.js 统一处理）
 * @param {Object} cfg - get_config 返回的配置对象
 */
export function applyGeneralConfig(cfg) {
    if (!cfg) return;

    // 主题 / 语言 / 日志级别
    const themeSel = document.getElementById("theme");
    if (themeSel && cfg.theme) themeSel.value = cfg.theme;
    const languageSel = document.getElementById("language");
    if (languageSel && cfg.language) languageSel.value = cfg.language;
    const logLevel = document.getElementById("log-level");
    if (logLevel && cfg.log_level) logLevel.value = cfg.log_level;

    // 自动启动（false 也是有效值，用 !== undefined 守卫）
    const autoStart = document.getElementById("auto-start");
    if (autoStart && cfg.auto_start !== undefined) autoStart.checked = cfg.auto_start;

    if (cfg.auto_start_registration_skipped && !autoStart?.disabled && document.getElementById("auto-start-status")?.dataset?.failed !== "true") showAutoStartStatus(t("config.auto_start.debug"));

    // 搜索历史
    const shEnabled = document.getElementById("search-history-enabled");
    if (shEnabled && cfg.search_history_enabled !== undefined) shEnabled.checked = cfg.search_history_enabled;
    const shDays = document.getElementById("search-history-days");
    if (shDays && cfg.search_history_days !== undefined) shDays.value = cfg.search_history_days;

    // 结果数
    const maxResults = document.getElementById("max-results");
    if (maxResults && cfg.max_results !== undefined) maxResults.value = cfg.max_results;
    const pageSize = document.getElementById("page-size");
    if (pageSize && cfg.page_size !== undefined) pageSize.value = cfg.page_size;

    wheelModeWriter.setConfirmed(cfg.wheel_mode);
    const wheelMode = document.getElementById("wheel-mode");
    if (wheelMode) wheelMode.value = cfg.wheel_mode === "page" ? "page" : "step";

    // 窗口透明度
    const opacitySlider = document.getElementById("window-opacity");
    const opacityValue = document.getElementById("window-opacity-value");
    if (opacitySlider && cfg.window_opacity !== undefined) {
        const percent = Math.round(cfg.window_opacity * 100);
        opacitySlider.value = percent;
        if (opacityValue) opacityValue.textContent = `${percent}%`;
    }
    const acrylicCheckbox = document.getElementById("window-acrylic");
    if (acrylicCheckbox) acrylicCheckbox.checked = cfg.window_acrylic === true;

    // Autosuggestion（默认开：!== false）
    const autoEnabled = document.getElementById("autosuggest-enabled");
    if (autoEnabled) autoEnabled.checked = cfg.autosuggest_enabled !== false;
    const autoScore = document.getElementById("autosuggest-min-score");
    if (autoScore && typeof cfg.autosuggest_min_score === "number") {
        autoScore.value = cfg.autosuggest_min_score.toFixed(2);
    }
    const autoTabKey = document.getElementById("autosuggest-tab-key");
    if (autoTabKey && typeof cfg.autosuggest_tab_key === "string") autoTabKey.value = cfg.autosuggest_tab_key;

    // 0.24.5 Smart Tab 建议区开关组（默认全开：!== false）
    const suggestionToggles = {
        "suggestion-completion-enabled": cfg.completion_enabled,
        "suggestion-context-enabled": cfg.context_suggestion_enabled,
        "suggestion-ai-enabled": cfg.ai_suggestion_enabled,
        "suggestion-secondary-enabled": cfg.secondary_enabled,
        "suggestion-suppress-repeated": cfg.suppress_repeated,
    };
    for (const [id, val] of Object.entries(suggestionToggles)) {
        const el = document.getElementById(id);
        if (el) el.checked = val !== false;
    }

    // Chord（默认关：=== true；hint 默认开：!== false）
    const chordEnabled = document.getElementById("chord-enabled");
    if (chordEnabled) chordEnabled.checked = cfg.chord_enabled === true;
    const chordHint = document.getElementById("chord-hint-visible");
    if (chordHint) chordHint.checked = cfg.chord_hint_visible !== false;
    // 0.31.17：工作台失焦隐藏已迁入 chord 设置页 quick_panel 动作展开体，此处不再回填
}

function showAutoStartStatus(message, error = false) {
    showSettingStatus("auto-start", "auto-start-status", message, error);
}

function showChordToggleStatus(message) {
    showSettingStatus("chord-enabled", "chord-toggle-status", message, !!message);
}

function showSettingStatus(controlId, statusId, message, error) {
    const checkbox = document.getElementById(controlId);
    if (!checkbox) return;
    let status = document.getElementById(statusId);
    if (!status) {
        status = document.createElement("div");
        status.id = statusId;
        status.className = "setting-hint";
        status.setAttribute("role", "status");
        checkbox.closest(".setting-row")?.after(status);
    }
    status.textContent = message;
    status.dataset.failed = String(error);
    status.hidden = !message;
    status.classList.toggle("is-error", error);
}
