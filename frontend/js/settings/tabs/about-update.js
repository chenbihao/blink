/**
 * 关于页更新检查的纯逻辑（0.31.12）：检查请求参数、版本行文案、安装参数。
 *
 * 不触达 DOM 与 Tauri，由 about.js 接线；本模块供单测直接覆盖。
 * 「检查更新」只看正式版，「检查预发布版」把预发布版纳入候选，两者共用
 * check_update / install_update，差别只在入参。
 */
import {t} from "../../i18n/index.js";

/**
 * check_update 的入参。
 * @param {boolean} includePrerelease 是否把预发布版纳入候选
 * @returns {{includePrerelease: boolean}}
 */
export function checkArgs(includePrerelease) {
    return {includePrerelease};
}

/**
 * install_update 的入参：上次检查选中的是预发布版时带上目标版本，后端按 tag
 * 取该版本的清单（releases/latest 不会指向预发布版）；正式版不传，沿用 latest
 * 清单。镜像降级的结果只代表正式版，不会命中预发布分支。
 * @param {object|null} result 最近一次 check_update 结果
 * @returns {{targetVersion: string}|undefined}
 */
export function installArgs(result) {
    return result?.latest_is_prerelease ? {targetVersion: result.latest_version} : undefined;
}

/**
 * 版本行的检查结果文案。
 * @param {object} r check_update 结果（无 error）
 * @param {object} [opts]
 * @param {boolean} [opts.includePrerelease] 本次检查是否包含预发布——无更新时标注
 *   「含预发布」；主站不可达时说明预发布部分未能检查
 * @returns {{text: string, url: string}} url 为空表示不带「查看」链接
 */
export function statusLine(r, {includePrerelease = false} = {}) {
    // 镜像清单只代表正式版：包含预发布的检查降级后要如实说明预发布部分没查到
    const hints = (r.degraded ? degradedHint(r) : "")
        + (r.degraded && includePrerelease ? t("about.update.prerelease_unchecked") : "");
    if (r.has_update) {
        // 间距跟着标签词条走：中文全角括号后不留空，英文词条首尾带空格；
        // 没有标签时用一个空格隔开版本号与「可用」（正式版文案保持原样）
        const tag = r.latest_is_prerelease ? t("about.update.prerelease_tag") : " ";
        return {text: `新版本 ${r.latest_version}${tag}可用${hints}`, url: r.release_url || ""};
    }
    const scope = includePrerelease ? t("about.update.inclusive_tag") : "";
    return {text: `已是最新版本（${r.current_version}${scope}）${hints}`, url: ""};
}

/**
 * 降级提示：按后端报出的原因与来源组合（0.31.26）。限流、接口异常不再一律说成
 * 「主站不可达」；清单由官方地址应答时不说「经镜像检查」。缺字段的旧结果按最初
 * 的语义兜底（主站不可达、经镜像检查）。
 * @param {object} r check_update 结果（degraded 为 true）；`degraded_cause` 取
 *   unreachable / rate_limited / http / parse，`degraded_via` 取 official / proxy
 * @returns {string}
 */
export function degradedHint(r) {
    const cause = r.degraded_cause === "rate_limited" ? "rate_limited"
        : ["http", "parse"].includes(r.degraded_cause) ? "error"
        : "unreachable";
    const via = r.degraded_via === "official" ? "manifest" : "mirror";
    return t("about.update.degraded", {
        cause: t(`about.update.degraded.${cause}`),
        via: t(`about.update.via.${via}`),
    });
}
