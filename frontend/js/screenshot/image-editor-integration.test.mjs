import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';

const indexSource = await readFile(new URL('./index.js', import.meta.url), 'utf8');
const outputSource = await readFile(new URL('./ss-output.js', import.meta.url), 'utf8');
const html = await readFile(new URL('../../chord-screenshot.html', import.meta.url), 'utf8');
const toolbarSource = await readFile(new URL('./ss-toolbar.js', import.meta.url), 'utf8');

assert.match(indexSource, /blink-screenshot\.localhost\/editor/,
    '通用图片必须从独立 editor 载荷路径读取');
assert.ok(
    (indexSource.match(/!ss\.screenshot && !ss\.editorSession\.canvasBacked/g) || []).length >= 3,
    'mousedown/mousemove/mouseup/dblclick 不能再把通用图片挡在截图对象门禁外',
);
assert.match(indexSource, /scrollButton\.hidden = source === IMAGE_SOURCE\.CLIPBOARD/,
    '剪贴板编辑必须隐藏截图专属长截图入口');
assert.match(outputSource, /ss\.editorSession\.canUseCaptureCropFastPath/,
    'SESSION 裁剪快路径必须只由截图来源启用');
assert.match(outputSource, /IMAGE_SOURCE\.SCREENSHOT/, 'SCREENSHOT 来源走截图适配器');
assert.match(outputSource, /IMAGE_SOURCE\.LONG_SCREENSHOT/, 'LONG_SCREENSHOT 来源走截图适配器');
assert.match(outputSource, /imageEditorPin\(pngBytes, showTranslating, session\)/,
    '其余来源走通用 image-editor 适配器，并带上会话身份');

// 0.31.8：宿主随初始化脚本下发会话身份与提交目标，页面只回传身份。
assert.match(indexSource, /loadEditorImage\(source\?\.kind \|\| IMAGE_SOURCE\.CLIPBOARD, source\)/,
    '宿主下发的会话身份与提交目标原样交给编辑器入口');
assert.match(indexSource, /ss\.editorSession\.beginCanvasSource\(source, baseCanvas, \{binding\}\)/,
    '会话进入图片编辑会话时带上宿主下发的身份');
assert.match(indexSource, /pinButton\.hidden = writesBackInPlace\(ss\.editorSession\.commitTarget\)/,
    '确认写回原处时隐藏「钉图」，免得造出第二份');
assert.match(indexSource, /syncCommitControls\(ss\.editorSession\.commitTarget\)/,
    '确认文案与显式复制入口随提交目标');
assert.match(indexSource, /onLangChange\(\(\) => syncCommitControls\(ss\.editorSession\.commitTarget\)\)/,
    '切换语言后确认文案跟着提交目标走');

assert.match(outputSource, /if \(ss\.editorSession\.commitTarget\) return commitEditorSession\(\)/,
    '图片编辑会话的确认提交到会话绑定的目标');
assert.match(outputSource, /imageEditorCommit\(pngBytes, session\.binding\)/,
    '提交只带会话身份与 PNG，目标由宿主按会话保存');
assert.match(outputSource, /imageEditorCopy\(pngBytes, session\)/, '显式复制带上会话身份');
assert.match(outputSource, /const binding = ss\.editorSession\.binding;[\s\S]*?imageEditorCancel\(binding\)/,
    '通用编辑取消不得借用 screenshot_cancel，且只结束带身份的那次会话');
assert.match(toolbarSource, /'copy-clipboard': doCopyToClipboard/,
    '显式「复制到剪贴板」入口接的是编辑器的复制，不是截图复制');

const copyAt = html.indexOf('id="btn-copy-clipboard"'), confirmAt = html.indexOf('id="btn-copy"');
assert.ok(copyAt > 0 && copyAt < confirmAt, '显式复制入口紧挨在确认按钮之前');
assert.match(html, /<button class="tool-btn" id="btn-copy-clipboard" hidden\b/,
    '显式复制入口默认收起：只有宿主绑定了写回原处的目标才出现');

console.log('image editor integration contract tests passed');
