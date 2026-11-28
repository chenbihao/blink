//! AI Tab 核心：init + config 加载 + UI 应用 + 事件绑定（0.14.6 §4.2 拆分）。
//!
//! 本模块是 AI Tab 的入口和协调层：
//! - initAITab() — 对外入口（由 ai.js re-export）
//! - loadAIConfig() — 从后端加载配置
//! - applyAIConfigToUI() — 将配置应用到 UI
//! - bindAIEvents() — 绑定所有 AI 相关事件（幂等）
//!
//! 依赖所有子模块：state / tier / provider / model-edit / skill

import {aiState, defaultAIConfig, queuedAIConfigSaves, saveAIConfig, snapshotLoadedAIConfig} from "./state.js";
import {renderAITierBanner, renderAITierSelects, renderMainWindowModelSelect, renderTitleModelSelect} from "./tier.js";
import {
    closeAIProviderModal,
    filterProviderModels,
    guessPresetForProvider,
    renderAIProviders,
    renderProviderModelTags,
    saveNewProviderFromModal,
    triggerProviderModelFetch,
    updateCompatDialectRowVisible
} from "./provider.js";
import {bindAIModelEditModalEvents, closeAIModelEditModal} from "./model-edit.js";
import {initSkillImportHandlers, loadSkillList, showSkillImportPanel} from "./skill.js";
import {clampAIHardTimeoutMs, effectiveAIHardTimeoutMs, memoryExpertVisibility,} from "./semantics.js";
import {confirmDialog, invoke, listen} from "../../../shared/tauri.js";
import {EVENTS} from "../../../shared/event-names.js";
import {onLangChange, t} from "../../../i18n/index.js";

// 0.17.8: AI 权限记忆配置的默认值
const defaultPermissionConfig = {memory_enabled: true, memory_days: 7};
// 运行时副本，事件回调中读写
let permissionConfig = {...defaultPermissionConfig};

/**
 * 初始化 AI Tab
 */
export function initAITab() {
    void reloadAIConfig();
    // 0.28.28：订阅 ai_config 配置广播（WebDAV 同步/其他窗口写入）→ 重读
    // 最新供应商/模型/档位与密钥状态；初始化与可重复刷新分离，事件处理
    // 读取当前配置（getter），不再依赖初始化时捕获的旧对象。
    listen(EVENTS.CONFIG_CHANGED, (event) => {
        if (event?.payload?.key === "ai_config") {
            void reloadAIConfig();
        }
    }).catch((error) => console.warn("[ai-tab] 配置广播监听不可用:", error));
    // 窗口重新激活时重读（同步在别的窗口完成、本页停留的场景）
    window.addEventListener("focus", () => {
        if (aiState.currentAIConfig) void reloadAIConfig();
    });
    onLangChange(() => {
        // 0.21.19: 语言切换时也需重算摘要提示文案
        const memCfg = aiState.currentAIConfig?.chat_config?.memory_config;
        updateMemoryBehaviorHint(memCfg?.summary_enabled === true);
    });
}

// 0.28.28：重读串行化 + 单飞——广播风暴/焦点抖动只触发一次实际重读；
// 读到中途有新请求则作废旧结果（旧结果不得覆盖新状态）。
let reloadRunning = null;
let reloadQueued = false;

export function reloadAIConfig() {
    if (reloadRunning) {
        reloadQueued = true;
        return reloadRunning;
    }
    reloadRunning = (async () => {
        try {
            await loadAIConfig();
        } finally {
            reloadRunning = null;
            if (reloadQueued) {
                reloadQueued = false;
                void reloadAIConfig();
            }
        }
    })();
    return reloadRunning;
}

/**
 * 加载 AI 配置
 */
async function loadAIConfig() {
    const saves = queuedAIConfigSaves();
    // 本页写入也会触发广播。等保存队列完成，避免重读替换队列里的编辑。
    await saves;
    let cfg;
    try {
        cfg = await invoke("get_config_section", {key: "app.ai"});
    } catch (e) {
        if (aiConfigReloadOutdated(saves)) return;
        // 0.28.28：读取失败保留现有内容（不写空配置），可恢复错误可见
        console.error("get_config_section app.ai failed:", e);
        showLoadError(e);
        if (!aiState.currentAIConfig) {
            aiState.currentAIConfig = defaultAIConfig();
            snapshotLoadedAIConfig(aiState.currentAIConfig);
        }
        if (document.getElementById("ai-providers")) {
            applyAIConfigToUI();
            bindAIEvents();
        }
        return;
    }
    if (aiConfigReloadOutdated(saves)) return;
    if (cfg && typeof cfg === "object") {
        normalizeAIConfig(cfg);
        aiState.currentAIConfig = cfg;
        snapshotLoadedAIConfig(cfg);
    } else if (!aiState.currentAIConfig) {
        aiState.currentAIConfig = defaultAIConfig();
        snapshotLoadedAIConfig(aiState.currentAIConfig);
    }
    // 密钥存在性 + 掩码提示并行查询
    aiState.hasSecretMap = new Map();
    aiState.secretHintMap = new Map();
    const providers = aiState.currentAIConfig.providers || [];
    await Promise.all(
        providers.map(async (p) => {
            try {
                const has = await invoke("has_ai_secret", {providerId: p.id});
                aiState.hasSecretMap.set(p.id, !!has);
                if (has) {
                    try {
                        const hint = await invoke("get_ai_secret_hint", {providerId: p.id});
                        aiState.secretHintMap.set(p.id, hint || null);
                    } catch {
                        aiState.secretHintMap.set(p.id, null);
                    }
                }
            } catch {
                aiState.hasSecretMap.set(p.id, false);
            }
        }),
    );
    // 0.17.8: 加载 AI 权限记忆配置（独立分片 app.ai_permission）
    try {
        const perm = await invoke("get_config_section", {key: "app.ai_permission"});
        permissionConfig = perm && typeof perm === "object" ? {...defaultPermissionConfig, ...perm} : {...defaultPermissionConfig};
    } catch (e) {
        console.warn("get_config_section app.ai_permission failed:", e);
        permissionConfig = {...defaultPermissionConfig};
    }

    if (aiConfigReloadOutdated(saves)) return;
    applyAIConfigToUI();
    bindAIEvents();
}

function aiConfigReloadOutdated(saves) {
    if (saves === queuedAIConfigSaves()) return false;
    reloadQueued = true;
    return true;
}

function normalizeAIConfig(cfg) {
    if (cfg.tier_ultra_light == null && cfg.tier_router != null) {
        cfg.tier_ultra_light = cfg.tier_router;
    }
    delete cfg.tier_router;
    cfg.chat_config = cfg.chat_config || {};
    if (!cfg.chat_config.agent_mode) {
        cfg.chat_config.agent_mode = cfg.chat_config.pure_chat ? "pure_chat" : "full";
    }
    delete cfg.chat_config.pure_chat;
    cfg.chat_config.main_window_model ||= "light";
    cfg.chat_config.title_model ||= "ultra_light";
    delete cfg.chat_config.title_tier;
}

/**
 * 应用 AI 配置到 UI
 */
function applyAIConfigToUI() {
    const c = aiState.currentAIConfig;
    const $ = (id) => document.getElementById(id);
    if ($("ai-enabled")) $("ai-enabled").checked = !!c.enabled;
    if ($("ai-min-query-len")) $("ai-min-query-len").value = c.min_query_len ?? 4;
    if ($("ai-timeout-ms")) $("ai-timeout-ms").value = effectiveAIHardTimeoutMs(c.slo_hard_timeout_ms);
    // 对话配置
    const chatCfg = c.chat_config || {agent_mode: "full", main_window_model: "light", auto_title: false};
    document.querySelectorAll('input[name="ai-agent-mode"]').forEach((input) => {
        input.checked = input.value === (chatCfg.agent_mode || "full");
    });
    if ($("ai-chat-auto-title")) $("ai-chat-auto-title").checked = !!chatCfg.auto_title;
    renderMainWindowModelSelect();
    renderTitleModelSelect();
    // 记忆策略配置
    const memCfg = chatCfg.memory_config || {
        mode: "token_aware",
        window_size: 20,
        trigger_ratio: 0.8,
        compress_ratio: 0.7,
        recall_enabled: true,
        recall_top_k: 3
    };
    if ($("ai-memory-mode")) $("ai-memory-mode").value = memCfg.mode || "token_aware";
    if ($("ai-memory-window-size")) $("ai-memory-window-size").value = memCfg.window_size ?? 20;
    if ($("ai-memory-trigger-ratio")) {
        $("ai-memory-trigger-ratio").value = Math.round((memCfg.trigger_ratio ?? 0.8) * 100);
    }
    if ($("ai-memory-compress-ratio")) {
        $("ai-memory-compress-ratio").value = Math.round((memCfg.compress_ratio ?? 0.7) * 100);
    }
    if ($("ai-memory-recall-enabled")) $("ai-memory-recall-enabled").checked = memCfg.recall_enabled !== false;
    if ($("ai-memory-summary-enabled")) $("ai-memory-summary-enabled").checked = memCfg.summary_enabled === true;
    updateMemoryBehaviorHint(memCfg.summary_enabled === true);
    if ($("ai-memory-recall-top-k")) $("ai-memory-recall-top-k").value = memCfg.recall_top_k ?? 3;
    // 0.21.20: 召回范围
    if ($("ai-memory-recall-scope")) $("ai-memory-recall-scope").value = memCfg.recall_scope || "this_conversation";
    updateMemoryConfigVisibility(memCfg.mode || "token_aware", memCfg.recall_enabled !== false);
    // Skill 配置
    const skillCfg = chatCfg.skill_config || {enabled: true};
    if ($("ai-skill-enabled")) $("ai-skill-enabled").checked = skillCfg.enabled !== false;
    loadSkillList();
    // 0.17.8: 权限记忆配置
    if ($("ai-perm-memory-enabled")) $("ai-perm-memory-enabled").checked = permissionConfig.memory_enabled !== false;
    if ($("ai-perm-memory-days")) $("ai-perm-memory-days").value = permissionConfig.memory_days ?? 7;

    renderAIProviders();
    renderAITierSelects();
    renderAITierBanner();
    loadSystemPromptInfo();
}

/**
 * 加载并展示 system prompt token 信息
 */
async function loadSystemPromptInfo() {
    const tokensEl = document.getElementById("ai-prompt-tokens");
    const metaEl = document.getElementById("ai-prompt-meta");
    if (!tokensEl || !metaEl) return;

    try {
        const info = await invoke("get_system_prompt_info");
        const tokens = info.tokens ?? 0;
        const threshold = info.threshold ?? 5000;
        const systemTokens = info.system_tokens ?? 0;
        const toolsTokens = info.tools_tokens ?? 0;
        const toolsCount = info.tools_count ?? 0;

        tokensEl.textContent = `${tokens} / ${threshold}`;
        if (tokens > threshold) {
            tokensEl.className = "ai-prompt-tokens ai-prompt-tokens--over";
        } else if (tokens > threshold * 0.8) {
            tokensEl.className = "ai-prompt-tokens ai-prompt-tokens--warn";
        } else {
            tokensEl.className = "ai-prompt-tokens";
        }
        metaEl.textContent = t("ai.tools.prompt_tokens.meta", {
            sys: systemTokens,
            tools: toolsTokens,
            count: toolsCount,
        });
    } catch (e) {
        tokensEl.textContent = "—";
        tokensEl.className = "ai-prompt-tokens";
        metaEl.textContent = "";
        console.warn("[ai] get_system_prompt_info failed:", e);
    }
}

// ── UI helpers ──────────────────────────────────────────────

/** 0.28.28：AI 配置读取失败的可恢复错误展示（保留现有内容，不写空配置）。 */
function showLoadError(error) {
    const host = document.getElementById("ai-providers");
    if (!host) return;
    let notice = document.getElementById("ai-config-load-error");
    if (!notice) {
        notice = document.createElement("p");
        notice.id = "ai-config-load-error";
        notice.className = "panel-hint";
        host.prepend(notice);
    }
    notice.textContent = t("ai.config.load_failed", {error: String(error?.message ?? error ?? "")});
}

/**
 * 0.21.19: 根据摘要开关翻转记忆策略区域的提示文案。
 * 摘要开启时强调"LLM 生成摘要"，关闭时恢复默认"裁剪归档"描述。
 * 同时翻转 trigger_ratio 的字段级 hint。
 */
function updateMemoryBehaviorHint(summaryEnabled) {
    // panel-hint：通过摘要开关行向上查找同级 extension-body 内的 panel-hint
    const summaryRow = document.getElementById("ai-memory-summary-row");
    const hintEl = summaryRow?.closest(".extension-body")?.querySelector(".panel-hint");
    if (hintEl) {
        const key = summaryEnabled
            ? "ai.memory.behavior_hint.summary_on"
            : "ai.memory.behavior_hint.summary_off";
        hintEl.textContent = t(key);
        // 更新 data-i18n 让语言切换时也能用正确的 key
        hintEl.setAttribute("data-i18n", key);
    }
    // trigger_ratio 字段级 hint 同理
    const triggerHint = document.querySelector("#ai-memory-trigger-row .field-hint-icon");
    if (triggerHint) {
        const key = summaryEnabled
            ? "ai.memory.trigger_ratio.hint.summary_on"
            : "ai.memory.trigger_ratio.hint.summary_off";
        triggerHint.setAttribute("title", t(key));
        triggerHint.setAttribute("data-i18n-title", key);
    }
}

function updateMemoryConfigVisibility(mode, recallEnabled = true) {
    const visibility = memoryExpertVisibility(mode, recallEnabled);
    document.getElementById("ai-memory-window-size-row")?.classList.toggle("hidden", !visibility.fixedCount);
    document.getElementById("ai-memory-trigger-row")?.classList.toggle("hidden", !visibility.tokenAware);
    document.getElementById("ai-memory-compress-row")?.classList.toggle("hidden", !visibility.tokenAware);
    document.getElementById("ai-memory-recall-top-k-row")?.classList.toggle("hidden", !visibility.recallTopK);
    // 0.21.20: 召回范围行——与召回 Top-K 同步显示/隐藏
    document.getElementById("ai-memory-recall-scope-row")?.classList.toggle("hidden", !visibility.recallTopK);
}

// ── Toast ───────────────────────────────────────────────────

function showAIEnableToast() {
    const toast = document.getElementById("ai-enable-toast");
    if (!toast) return;
    toast.classList.remove('hidden');
    clearTimeout(showAIEnableToast._t);
    showAIEnableToast._t = setTimeout(hideAIEnableToast, 8000);
}

function hideAIEnableToast() {
    const toast = document.getElementById("ai-enable-toast");
    if (!toast) return;
    toast.classList.add('hidden');
    clearTimeout(showAIEnableToast._t);
}

// ── 事件绑定（幂等）─────────────────────────────────────────

function bindAIEvents() {
    const root = document.getElementById("ai-providers");
    if (!root || root.dataset.eventsBound === "1") return;
    root.dataset.eventsBound = "1";

    const $ = (id) => document.getElementById(id);
    // 0.28.28：事件处理读取当前配置（getter）——重读替换对象后，旧捕获引用
    // 会把同步结果整份覆盖回去，这是"同步后供应商列表未出现/被覆盖"的根因之一。
    const cfg = () => aiState.currentAIConfig || {};

    $("ai-enabled")?.addEventListener("change", (e) => {
        cfg().enabled = e.target.checked;
        renderAITierBanner();
        saveAIConfig();
    });
    $("ai-min-query-len")?.addEventListener("change", (e) => {
        const v = parseInt(e.target.value, 10);
        cfg().min_query_len = isNaN(v) ? 4 : Math.max(1, Math.min(20, v));
        e.target.value = cfg().min_query_len;
        saveAIConfig();
    });
    document.querySelectorAll('input[name="ai-agent-mode"]').forEach((input) => input.addEventListener("change", (e) => {
        if (!e.target.checked) return;
        cfg().chat_config = cfg().chat_config || {};
        cfg().chat_config.agent_mode = e.target.value;
        saveAIConfig();
    }));
    $("ai-main-window-model-mode")?.addEventListener("change", (e) => {
        cfg().chat_config = cfg().chat_config || {};
        if (e.target.value === "custom") {
            const custom = $("ai-main-window-custom-model");
            cfg().chat_config.main_window_model = custom?.value || "light";
        } else {
            cfg().chat_config.main_window_model = e.target.value;
        }
        renderMainWindowModelSelect();
        saveAIConfig();
    });
    $("ai-main-window-custom-model")?.addEventListener("change", (e) => {
        cfg().chat_config = cfg().chat_config || {};
        cfg().chat_config.main_window_model = e.target.value || "light";
        saveAIConfig();
    });
    $("ai-chat-title-model-mode")?.addEventListener("change", (e) => {
        cfg().chat_config = cfg().chat_config || {};
        if (e.target.value === "custom") {
            const custom = $("ai-chat-title-custom-model");
            cfg().chat_config.title_model = custom?.value || "ultra_light";
        } else {
            cfg().chat_config.title_model = e.target.value;
        }
        renderTitleModelSelect();
        saveAIConfig();
    });
    $("ai-chat-title-custom-model")?.addEventListener("change", (e) => {
        cfg().chat_config = cfg().chat_config || {};
        cfg().chat_config.title_model = e.target.value || "ultra_light";
        saveAIConfig();
    });
    $("ai-chat-auto-title")?.addEventListener("change", (e) => {
        cfg.chat_config = cfg.chat_config || {auto_title: false};
        cfg().chat_config.auto_title = e.target.checked;
        saveAIConfig();
    });
    $("ai-memory-mode")?.addEventListener("change", (e) => {
        cfg().chat_config = cfg().chat_config || {};
        cfg.chat_config.memory_config = cfg.chat_config.memory_config || {};
        cfg().chat_config.memory_config.mode = e.target.value;
        updateMemoryConfigVisibility(
            e.target.value,
            cfg.chat_config.memory_config.recall_enabled !== false,
        );
        saveAIConfig();
    });
    $("ai-memory-window-size")?.addEventListener("change", (e) => {
        const v = parseInt(e.target.value, 10);
        cfg().chat_config = cfg().chat_config || {};
        cfg.chat_config.memory_config = cfg.chat_config.memory_config || {};
        cfg().chat_config.memory_config.window_size = isNaN(v) ? 20 : Math.max(5, Math.min(100, v));
        e.target.value = cfg.chat_config.memory_config.window_size;
        saveAIConfig();
    });
    $("ai-memory-trigger-ratio")?.addEventListener("change", (e) => {
        const v = parseInt(e.target.value, 10);
        const clamped = isNaN(v) ? 80 : Math.max(50, Math.min(95, v));
        e.target.value = clamped;
        cfg().chat_config = cfg().chat_config || {};
        cfg.chat_config.memory_config = cfg.chat_config.memory_config || {};
        cfg().chat_config.memory_config.trigger_ratio = clamped / 100;
        saveAIConfig();
    });
    $("ai-memory-compress-ratio")?.addEventListener("change", (e) => {
        const v = parseInt(e.target.value, 10);
        const clamped = isNaN(v) ? 70 : Math.max(30, Math.min(90, v));
        e.target.value = clamped;
        cfg().chat_config = cfg().chat_config || {};
        cfg.chat_config.memory_config = cfg.chat_config.memory_config || {};
        cfg().chat_config.memory_config.compress_ratio = clamped / 100;
        saveAIConfig();
    });
    $("ai-skill-enabled")?.addEventListener("change", async (e) => {
        cfg().chat_config = cfg().chat_config || {};
        cfg().chat_config.skill_config = cfg().chat_config.skill_config || {};
        cfg().chat_config.skill_config.enabled = e.target.checked;
        try {
            await saveAIConfig();
            await loadSkillList();
        } catch (error) {
            console.error("update skill runtime switch failed:", error);
        }
    });
    $("ai-skill-refresh")?.addEventListener("click", async () => {
        const btn = $("ai-skill-refresh");
        if (btn) {
            btn.disabled = true;
            btn.textContent = "...";
        }
        try {
            await invoke("refresh_skills");
            await loadSkillList();
            if (btn) btn.textContent = t("ai.skill.refresh") || "刷新";
        } catch (e) {
            console.error("refresh_skills failed:", e);
            if (btn) btn.textContent = t("ai.skill.refresh") || "刷新";
        }
        btn && (btn.disabled = false);
    });

    $("ai-skill-import-btn")?.addEventListener("click", () => showSkillImportPanel());
    initSkillImportHandlers();

    // Skill 编辑 modal 事件
    $("skill-edit-cancel")?.addEventListener("click", () => {
        const overlay = $("skill-edit-overlay");
        if (overlay) overlay.classList.add('hidden');
        const errorEl = $("skill-edit-error");
        if (errorEl) errorEl.textContent = "";
    });
    $("skill-edit-overlay")?.addEventListener("click", (e) => {
        if (e.target.id === "skill-edit-overlay") {
            e.target.classList.add('hidden');
        }
    });
    $("skill-edit-save")?.addEventListener("click", async () => {
        const overlay = $("skill-edit-overlay");
        if (!overlay) return;
        const content = $("skill-edit-textarea")?.value || "";
        const skillDir = overlay.dataset.skillDir;
        const errorEl = $("skill-edit-error");
        if (errorEl) errorEl.textContent = "";
        if (!skillDir) return;
        try {
            await invoke("save_skill_md", {skillDir, content});
            overlay.classList.add('hidden');
            await invoke("refresh_skills");
            await loadSkillList();
        } catch (e) {
            if (errorEl) errorEl.textContent = String(e);
            console.error("save_skill_md failed:", e);
        }
    });
    $("ai-memory-recall-enabled")?.addEventListener("change", (e) => {
        cfg().chat_config = cfg().chat_config || {};
        cfg.chat_config.memory_config = cfg.chat_config.memory_config || {};
        cfg().chat_config.memory_config.recall_enabled = e.target.checked;
        updateMemoryConfigVisibility(cfg.chat_config.memory_config.mode || "token_aware", e.target.checked);
        saveAIConfig();
    });
    // 0.21.19: LLM 摘要压缩开关
    $("ai-memory-summary-enabled")?.addEventListener("change", (e) => {
        cfg().chat_config = cfg().chat_config || {};
        cfg.chat_config.memory_config = cfg.chat_config.memory_config || {};
        cfg().chat_config.memory_config.summary_enabled = e.target.checked;
        updateMemoryBehaviorHint(e.target.checked);
        saveAIConfig();
    });
    // 0.21.20: 召回范围
    $("ai-memory-recall-scope")?.addEventListener("change", (e) => {
        cfg().chat_config = cfg().chat_config || {};
        cfg.chat_config.memory_config = cfg.chat_config.memory_config || {};
        cfg().chat_config.memory_config.recall_scope = e.target.value;
        saveAIConfig();
    });
    $("ai-memory-recall-top-k")?.addEventListener("change", (e) => {
        const v = parseInt(e.target.value, 10);
        cfg().chat_config = cfg().chat_config || {};
        cfg.chat_config.memory_config = cfg.chat_config.memory_config || {};
        cfg().chat_config.memory_config.recall_top_k = isNaN(v) ? 3 : Math.max(1, Math.min(10, v));
        e.target.value = cfg.chat_config.memory_config.recall_top_k;
        saveAIConfig();
    });
    $("ai-timeout-ms")?.addEventListener("change", (e) => {
        cfg().slo_hard_timeout_ms = clampAIHardTimeoutMs(e.target.value);
        e.target.value = effectiveAIHardTimeoutMs(cfg.slo_hard_timeout_ms);
        saveAIConfig();
    });

    ["ultra_light", "light", "main"].forEach((tier) => {
        $(`ai-tier-${tier.replace('_', '-')}`)?.addEventListener("change", (e) => {
            const val = e.target.value;
            if (!val) {
                cfg()[`tier_${tier}`] = null;
            } else {
                const sep = val.indexOf("::");
                const providerId = val.slice(0, sep);
                const modelId = val.slice(sep + 2);
                cfg()[`tier_${tier}`] = {provider_id: providerId, model_id: modelId};
            }
            // 重建选项以刷新各档位"未指派"内的降级提示
            renderAITierSelects();
            renderAITierBanner();
            saveAIConfig();
        });
    });

    // 0.17.8: 权限记忆配置事件
    $("ai-perm-memory-enabled")?.addEventListener("change", (e) => {
        permissionConfig.memory_enabled = e.target.checked;
        invoke("set_config", {key: "ai_permission", value: permissionConfig}).catch((e) =>
            console.error("set_config ai_permission failed:", e),
        );
    });
    $("ai-perm-memory-days")?.addEventListener("change", (e) => {
        const v = parseInt(e.target.value, 10);
        permissionConfig.memory_days = isNaN(v) ? 7 : Math.max(1, Math.min(180, v));
        e.target.value = permissionConfig.memory_days;
        invoke("set_config", {key: "ai_permission", value: permissionConfig}).catch((e) =>
            console.error("set_config ai_permission failed:", e),
        );
    });
    $("ai-perm-clear-memory")?.addEventListener("click", async () => {
        const btn = $("ai-perm-clear-memory");
        // 危险操作：二次确认（Tauri 下 window.confirm 是静默 no-op，走 confirmDialog）
        const ok = await confirmDialog(t("ai.permission.clear.confirm"), {
            title: t("common.confirm"),
            kind: "warning",
            okLabel: t("ai.permission.clear.btn"),
        });
        if (!ok) return;
        if (btn) {
            btn.disabled = true;
        }
        try {
            await invoke("clear_all_permission_memory");
        } catch (e) {
            console.error("clear_all_permission_memory failed:", e);
        } finally {
            if (btn) {
                btn.disabled = false;
            }
        }
    });

    // Provider modal 事件
    $("ai-modal-cancel")?.addEventListener("click", closeAIProviderModal);
    $("ai-modal-save")?.addEventListener("click", saveNewProviderFromModal);
    $("ai-modal-kind")?.addEventListener("change", () => {
        $("ai-modal-preset").value = "custom";
        // 0.27.14：兼容方言行仅 OpenAICompatible 显示（与 provider.js 共用实现）
        updateCompatDialectRowVisible();
    });
    $("ai-modal-base-url")?.addEventListener("input", () => {
        const bu = $("ai-modal-base-url").value.trim();
        const kind = $("ai-modal-kind").value;
        $("ai-modal-preset").value = guessPresetForProvider(kind, bu);
    });

    // 供应商 modal 模型多选
    $("ai-provider-model-input")?.addEventListener("focus", () => triggerProviderModelFetch());
    $("ai-provider-model-input")?.addEventListener("input", (e) => filterProviderModels(e.target.value));
    $("ai-provider-model-input")?.addEventListener("keydown", (e) => {
        if (e.key === "Enter") {
            e.preventDefault();
            const val = e.target.value.trim();
            if (val && !aiState._providerSelectedModels.includes(val)) {
                aiState._providerSelectedModels.push(val);
                renderProviderModelTags();
                e.target.value = "";
                filterProviderModels("");
            }
        }
    });
    $("ai-modal-overlay")?.addEventListener("click", (e) => {
        const dropdown = $("ai-provider-model-dropdown");
        if (!dropdown || dropdown.classList.contains('hidden')) return;
        if (e.target.closest("#ai-provider-model-select")) return;
        dropdown.classList.add('hidden');
    });
    document.addEventListener("keydown", (e) => {
        if (e.key !== "Escape" || e.defaultPrevented || e.isComposing || e.repeat) return;
        const modelOverlay = $("ai-model-edit-overlay");
        if (modelOverlay && !modelOverlay.classList.contains('hidden')) {
            e.preventDefault();
            closeAIModelEditModal();
            return;
        }
        const overlay = $("ai-modal-overlay");
        if (overlay && !overlay.classList.contains('hidden')) {
            e.preventDefault();
            closeAIProviderModal();
        }
    });

    $("ai-modal-test")?.addEventListener("click", async () => {
        const btn = $("ai-modal-test");
        const resultEl = $("ai-modal-test-result");
        const kind = $("ai-modal-kind").value;
        const baseUrl = $("ai-modal-base-url").value.trim() || null;
        const apiKey = $("ai-modal-api-key").value.trim();
        const overlay = $("ai-modal-overlay");
        const providerId = overlay.dataset.editProviderId || null;

        if (!apiKey && !providerId) {
            resultEl.textContent = t("ai.modal.test.empty_key");
            resultEl.className = "ai-test-result error";
            resultEl.classList.remove('hidden');
            return;
        }

        btn.classList.add("testing");
        btn.textContent = t("ai.modal.test.testing");
        resultEl.classList.add('hidden');
        try {
            const msg = await invoke("test_ai_provider", {
                kind, baseUrl, apiKey: apiKey || "", providerId: providerId || null,
            });
            resultEl.textContent = msg;
            resultEl.className = "ai-test-result success";
            resultEl.classList.remove('hidden');
        } catch (e) {
            resultEl.textContent = String(e);
            resultEl.className = "ai-test-result error";
            resultEl.classList.remove('hidden');
        } finally {
            btn.classList.remove("testing");
            btn.textContent = t("ai.modal.test");
        }
    });

    $("ai-toast-enable")?.addEventListener("click", () => {
        cfg().enabled = true;
        $("ai-enabled").checked = true;
        hideAIEnableToast();
        renderAITierBanner();
        saveAIConfig();
    });
    $("ai-toast-later")?.addEventListener("click", hideAIEnableToast);

    bindAIModelEditModalEvents();
}
