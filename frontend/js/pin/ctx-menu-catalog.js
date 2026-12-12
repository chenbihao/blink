/**
 * 一次右键打开，从首屏到目录行（0.31.3）：本地行立即出现；内容动作目录从后端读取，
 * 到达后原地更新同一个菜单。
 *
 * 目录是异步到的，所以每一步续体都先经 `current()` 校验这次打开的票据：菜单已被关闭、
 * 被下一次右键取代，或贴图换了图（会话代次变了），迟到的目录一律丢弃，不重开已关闭的菜单。
 *
 * @param {object} flow
 * @param {() => Promise<void>} flow.layout 量尺寸、必要时扩窗并定位菜单
 * @param {() => boolean} flow.current 这次打开是否仍是当前显示的那一次
 * @param {() => Promise<object[]>} flow.load 读取目录行
 * @param {(actions: object[] | undefined, failed: boolean) => void} flow.render 渲染本地项与目录行
 * @param {(error: unknown) => void} flow.onError 目录读取失败的报告
 */
export async function fillFromCatalog({layout, current, load, render, onError}) {
    await layout();
    if (!current()) return;
    let actions;
    let failed = false;
    try {
        actions = await load();
    } catch (error) {
        failed = true;
        onError(error);
    }
    if (!current()) return;
    render(actions, failed);
    await layout();
}
