//! 句柄解析（0.31.0 图片；0.31.1 文本与文件；0.31.2 音频；0.31.3 贴图）：内容句柄
//! → 内容种类与取料材料。
//!
//! 只传身份不传字节。解析器按句柄从所属存储取料：剪贴板条目读四库，面板图片
//! 读右栏，贴图读窗口会话（连同一并取会话代次，供编辑器绑定写回目标），文件按路径
//! 读磁盘——与文件预览同一套受限路径防御、
//! 有界 I/O 通道与 magic 白名单，不另开裸读文件的口子。列菜单只取判定种类所需
//! 的轻量内容（条目原文、路径、文件头、贴图版本）；图片字节在执行具体动作时才
//! 读取，签成只授予该动作所需 `ResourceUse` 的 ResourceStore 引用，能力返回即
//! 撤销——留给对话窗的附件（问 AI）要等草稿交接成功才解除守卫（见 [`prepare`]）。
//!
//! 音频只来自文件，引用是本地文件腿：列菜单时按引用签发的同一份校验前检
//! （文件已删、超过上限就不出转写），并读 WAV 头过转写解码器的同一份头部校验，
//! 执行时才签发——转写用一次性授权，发送到 AI 聊天用留给对话窗的音频附件。
//! 文本文件的“问 AI”同理：大小与开头的内容过聊天附件签发的同一份判定，超限、
//! 二进制、非 UTF-8 不出这条动作（0.31.5）。两处前检都只读文件开头，走有界
//! I/O 通道；读法与各自的执行路径一致（音频用资源库打开本地文件的规则，文本
//! 附件与聊天附件签发一样不设受限路径防御）。

use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use blink_domain::ai::attachment::check_text_attachment;
use blink_domain::clipboard::history::ClipboardEntryKind;
use crate::app::image_editor::{CommitTarget, EditorSource};
use blink_domain::content_action::{
    BoundContent, BoundFile, BoundImage, ContentActionDef, ContentInput, ContentKind,
    ContentSource, FileType, HeaderSniff, TextForm, file_type_of, refine_file_type, text_form_of,
};
use blink_infra::data::DbPools;
use blink_infra::data::clipboard_files::{self as clipboard_files, FilePreviewError, ImageHeader};

use crate::app::audio_transcription_service::{
    TranscriptionConfig, wav_head_transcribable,
};
use crate::app::command_error::CommandError;
// “问 AI”附件引用的临时 owner 与 TTL 真源在 attachments.rs：内容动作与聊天
// 附件走同一条签发路径，owner 由对话窗 `adopt_chat_attachments` 转移到会话名下。
use crate::app::commands::{ATTACHMENT_TTL, PREFILL_OWNER};
use crate::domain::resource::{
    DefaultResourceStore, ResourceError, ResourceErrorKind, ResourceGrantSpec, ResourceRef,
    ResourceStoreConfig, ResourceUse, ReusePolicy, open_local_file_for_precheck,
};

/// 其余内容动作引用的 owner（能力返回即撤销，正常情况下不残留）。
const TRANSIENT_OWNER: &str = "content_action";

/// 文件头读取上限：覆盖 RIFF 头、`fmt` 与常见的 LIST / JUNK 前置块、`data`
/// 块头；也是文本附件探测的采样长度（与 `classify_text_probe` 同口径）。
const HEAD_BYTES: u64 = 8 * 1024;

/// 句柄解析失败（结构化：前端按 code / reason 区分“内容没了”“内容变了”
/// “文件读不了”）。
#[derive(Debug)]
pub(crate) enum ResolveError {
    /// 条目已被删除，或贴图窗口已关闭 / 回收。
    Missing,
    /// 会话型来源（面板图片、贴图）版本已变：不作用于新内容。
    Changed,
    /// 内容所在存储读不出来（数据库 / 面板 `images/` / 贴图编码失败）。
    Storage(String),
    /// 文件内容读取失败（受限路径、超限、解码失败等）。
    File(FilePreviewError),
    /// 种类闸已过但来源形态与动作期待不符：目录 / 调用方错误，按参数错误返回。
    Shape {
        expected: &'static str,
        got: &'static str,
    },
}

impl ResolveError {
    pub(crate) fn into_command_error(self) -> CommandError {
        match self {
            Self::Missing => CommandError::with_detail(
                "not_found",
                "内容不存在或已删除",
                false,
                serde_json::json!({ "reason": "content_missing" }),
            ),
            Self::Changed => CommandError::with_detail(
                "conflict",
                "内容已变化，未执行",
                true,
                serde_json::json!({ "reason": "content_changed" }),
            ),
            Self::Storage(detail) => {
                CommandError::new("internal_error", format!("读取内容失败: {detail}"), true)
            }
            Self::File(error) => file_command_error(&error),
            Self::Shape { expected, got } => CommandError::new(
                "invalid_args",
                format!("内容动作与内容形态不符：期待{expected}，得到{got}"),
                false,
            ),
        }
    }
}

/// 文件读取失败的 IPC 投影：`reason` 与文件预览同一套稳定原因码（不含路径
/// 原文），忙 / 超时标记可重试。
fn file_command_error(error: &FilePreviewError) -> CommandError {
    use FilePreviewError as E;
    let structured = |message: String, retryable| {
        CommandError::with_detail(
            "invalid_state",
            message,
            retryable,
            serde_json::json!({ "reason": error.reason() }),
        )
    };
    match error {
        E::Busy => structured("文件读取繁忙，请稍后再试".into(), true),
        E::Timeout => structured("文件读取超时，请稍后再试".into(), true),
        E::Denied(_) => structured(
            format!("受限来源（{}），未读取文件内容", error.reason()),
            false,
        ),
        E::NotImage => structured("不是受支持的图片文件（PNG、JPEG、WebP）".into(), false),
        E::PreviewOnly => structured("动图仅支持预览，不能按静态图片处理".into(), false),
        E::PixelBudget => structured("图片展开后超过 256MiB 处理上限".into(), false),
        E::AnimationBudget => structured("动画帧数超过预览上限".into(), false),
        E::TooLarge => structured("文件超过 32MiB 上限".into(), false),
        // 按路径读取不会产出 `EntryMissing`（条目存在性由解析器先行判定）；
        // 分支只为穷尽匹配。
        E::EntryMissing => ResolveError::Missing.into_command_error(),
        E::Decode(_) => structured("图片解码失败".into(), false),
    }
}

/// 贴图窗口的身份：会话代次（窗口自打开起不变，回收复用标签后是新会话）与它
/// 当前显示的图片版本。编辑器带着两者打开，确认时才知道原窗口是否还是那一张。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PinIdentity {
    pub(crate) session: u64,
    pub(crate) version: u64,
}

/// 解析句柄所需的存储访问：四库 + 快捷面板右栏。命令传 Tauri 实现，单测传
/// 内存库。
#[async_trait::async_trait]
pub(crate) trait ContentStore: Send + Sync {
    fn pools(&self) -> &DbPools;

    /// 本地文件腿的单项大小上限：音频前检与引用签发必须用同一个数（生产实现直接问
    /// ResourceStore，不另抄一份默认配置）。
    fn local_file_limit(&self) -> u64 {
        ResourceStoreConfig::production().local.max_single_bytes
    }

    /// 嗅探文件头——与文件预览同一套受限路径防御、有界 I/O 通道与 magic 白名单。
    async fn sniff(&self, path: &str) -> HeaderSniff {
        sniff_path(path).await
    }

    /// 音频的签发前检连同 WAV 头检查——与音频引用签发同一份校验、同一个上限，
    /// 头部校验与转写解码同一份，经文件预览的有界 I/O 通道。
    async fn probe_audio(&self, path: &str) -> HeaderSniff {
        probe_audio_path(path, self.local_file_limit()).await
    }

    /// 文本附件的前检——与聊天附件签发同一个判定，探测采样取文件开头。
    async fn probe_text(&self, path: &str) -> HeaderSniff {
        probe_text_path(path).await
    }

    /// 快捷面板右栏图片（会话型来源，按版本复核）。
    async fn panel_png(&self, id: u64, version: u64) -> Result<Vec<u8>, ResolveError>;

    /// 贴图窗口当前的身份：会话代次与图片版本（会话型来源，按版本复核）；窗口
    /// 已关或已回收为 `None`。
    async fn pin_identity(&self, label: &str) -> Option<PinIdentity>;

    /// 贴图窗口当前显示的图片（按版本复核）；BGRA 快路径的贴图编码为 PNG。
    async fn pin_png(&self, label: &str, version: u64) -> Result<Vec<u8>, ResolveError>;
}

/// 真实嗅探的结论归类：I/O 通道忙 / 等待超时是“此刻没读到”，归 `Unknown`
/// 由调用方回退扩展名判定；其余失败（受限路径、文件已删、非图片）归
/// `NotReadable`。
pub(super) async fn sniff_path(path: &str) -> HeaderSniff {
    match clipboard_files::sniff_image_header(path).await {
        Ok(ImageHeader::Static) => HeaderSniff::Static,
        Ok(ImageHeader::Animated) => HeaderSniff::Animated,
        Err(FilePreviewError::Busy | FilePreviewError::Timeout) => HeaderSniff::Unknown,
        Err(_) => HeaderSniff::NotReadable,
    }
}

/// 音频前检的结论归类：此刻能签发引用，且 WAV 头过了转写解码器的头部校验
/// （采样格式、位深、帧对齐）、在时长与样本预算内，才算 `Audio`——改了扩展名
/// 的非 WAV、压缩 WAV、超长录音不出转写与“发送到 AI 聊天”。过不了签发校验
/// （文件已删、不是常规文件、超过 `max_single_bytes` 上限——调用方传入，与引用
/// 签发同源）与头部校验不过都归 `NotReadable`；I/O 通道忙 / 等待超时，或文件头
/// 里还看不到 `fmt` / `data` 块，归 `Unknown` 由调用方回退扩展名判定，真实性
/// 留给执行时的完整解码。
pub(super) async fn probe_audio_path(path: &str, max_single_bytes: u64) -> HeaderSniff {
    let path = path.to_string();
    match clipboard_files::bounded_file_check(move || {
        transcribable_now(Path::new(&path), max_single_bytes)
    })
    .await
    {
        Ok(Transcribable::Yes) => HeaderSniff::Audio,
        Ok(Transcribable::No) => HeaderSniff::NotReadable,
        Ok(Transcribable::Unknown) | Err(_) => HeaderSniff::Unknown,
    }
}

enum Transcribable {
    Yes,
    No,
    Unknown,
}

/// 一次同步检查（调用方放在有界 I/O 通道上）：用签发前检打开的同一个只读句柄
/// 读文件头，与签发路径同一套打开规则。
fn transcribable_now(path: &Path, max_single_bytes: u64) -> Transcribable {
    let Ok((file, identity)) = open_local_file_for_precheck(path, max_single_bytes) else {
        return Transcribable::No;
    };
    let mut head = Vec::new();
    if file.take(HEAD_BYTES).read_to_end(&mut head).is_err() {
        return Transcribable::No;
    }
    match wav_head_transcribable(&head, identity.size as usize, &TranscriptionConfig::default()) {
        Some(true) => Transcribable::Yes,
        Some(false) => Transcribable::No,
        None => Transcribable::Unknown,
    }
}

/// 文本附件前检的结论归类：与聊天附件签发同一个判定（`check_text_attachment`），
/// 探测采样取文件开头。超限、含 NUL、非 UTF-8 归 `NotReadable`——只凭扩展名出
/// “问 AI”会让点击注定失败；文件已删、读不出同样归 `NotReadable`。I/O 通道
/// 忙 / 等待超时归 `Unknown`，由调用方回退扩展名判定。
pub(super) async fn probe_text_path(path: &str) -> HeaderSniff {
    let path = path.to_string();
    match clipboard_files::bounded_file_check(move || attachable_now(Path::new(&path))).await {
        Ok(sniff) => sniff,
        Err(_) => HeaderSniff::Unknown,
    }
}

/// 一次同步检查（调用方放在有界 I/O 通道上）：读法与 `sign_text_file` 一致
/// （打开、取属性、读开头一段）。
fn attachable_now(path: &Path) -> HeaderSniff {
    let Ok(file) = std::fs::File::open(path) else {
        return HeaderSniff::NotReadable;
    };
    let Ok(len) = file.metadata().map(|metadata| metadata.len()) else {
        return HeaderSniff::NotReadable;
    };
    let mut head = Vec::new();
    if file.take(HEAD_BYTES).read_to_end(&mut head).is_err() {
        return HeaderSniff::NotReadable;
    }
    if check_text_attachment(len, &head).is_ok() {
        HeaderSniff::Text
    } else {
        HeaderSniff::NotReadable
    }
}

/// 已签发引用的撤销材料：引用以 token 记，与能力收到的参数同形；撤销时还原。
pub(super) type RefToRevoke = (Arc<DefaultResourceStore>, String);

/// 已签发引用并完成绑参的待执行输入；析构时撤销签出的引用，不留给别处的引用
/// 留在资源库。留给对话窗的附件（问 AI）例外：草稿交接成功后由执行器调用
/// [`PreparedAction::hand_off`] 解除守卫，交接失败则照常撤销。
pub(crate) struct PreparedAction {
    pub(crate) bound: BoundContent,
    /// 签出引用的撤销材料；不签引用的动作（文本、路径、打开与定位）为 `None`。
    revoke_on_drop: Option<RefToRevoke>,
}

impl PreparedAction {
    /// 引用已随草稿交给别的窗口接管（对话窗采纳后转移归属）：解除守卫。
    pub(crate) fn hand_off(&mut self) {
        self.revoke_on_drop = None;
    }

    /// 调用方自己带来图片字节的条目（截图 overlay 的「暂存到工作台」）：引用已按
    /// 条目的用途签出，守卫与 [`prepare`] 签出的一样。
    pub(super) fn image(image_ref: String, display: &str, revoke_on_drop: RefToRevoke) -> Self {
        Self {
            bound: BoundContent::Image(BoundImage {
                image_ref,
                display: display.to_string(),
            }),
            revoke_on_drop: Some(revoke_on_drop),
        }
    }
}

impl Drop for PreparedAction {
    fn drop(&mut self) {
        if let Some((store, token)) = self.revoke_on_drop.take() {
            store.revoke(&ResourceRef::from_token(token.as_str()));
        }
    }
}

/// 解析结果：种类、菜单摘要与执行时取料的材料——由解析器一次产出、保持
/// 自洽（种类与材料形态一一对应，绑参不再判形态）。
pub(crate) struct Resolved {
    kind: ContentKind,
    /// 打开类动作行附带的目标原文（链接 / 路径）；菜单协议里只出现有界摘要。
    target: Option<String>,
    /// 执行时取料的材料（同模块的取料函数与执行器据此读取）。
    pub(super) material: Material,
    /// 剪贴板条目 id——编辑器的来源描述符用它记录这段文本的出处。
    item_ref: Option<String>,
}

/// 执行时取料的材料：图片按需读取，文本与路径在解析时已取到。
#[derive(Debug)]
pub(super) enum Material {
    ClipboardImage { id: String },
    PanelImage { id: u64, version: u64 },
    /// 桌面贴图窗口当前显示的图片：按窗口 label、会话代次与图片版本定位。
    PinImage {
        label: String,
        session: u64,
        version: u64,
    },
    FilePath { path: String, display: String },
    Text(String),
    Paths(Vec<String>),
}

impl Material {
    /// 材料形态名：种类闸已过但材料不符时用于结构化报错。
    pub(super) fn shape(&self) -> &'static str {
        match self {
            Self::ClipboardImage { .. } | Self::PanelImage { .. } | Self::PinImage { .. } => {
                "image"
            }
            Self::Text(_) => "text",
            Self::FilePath { .. } => "file",
            Self::Paths(_) => "paths",
        }
    }
}

/// 内容动作与解析结果形态不符（种类闸已过、来源形态却不是该动作期待的那一种）。
/// 属目录 / 调用方错误，按结构化参数错误返回，不 panic——命令里的 panic 会让前端的
/// 调用永远挂起。
pub(super) fn shape_error(expected: &str, material: &Material) -> CommandError {
    CommandError::new(
        "invalid_args",
        format!(
            "内容动作与内容形态不符：期待{expected}，得到{}",
            material.shape()
        ),
        false,
    )
}

impl Resolved {
    fn build(
        kind: ContentKind,
        target: Option<String>,
        material: Material,
        item_ref: Option<String>,
    ) -> Self {
        Self {
            kind,
            target,
            material,
            item_ref,
        }
    }

    fn image(material: Material, item_ref: Option<String>) -> Self {
        Self::build(ContentKind::Image, None, material, item_ref)
    }

    /// 构造一份已解析内容（单测用）：种类与材料形态须匹配。
    #[cfg(test)]
    pub(super) fn synthetic(kind: ContentKind, material: Material) -> Self {
        Self::build(kind, None, material, None)
    }

    pub(super) fn kind(&self) -> ContentKind {
        self.kind
    }

    /// 打开类动作行附带的摘要原文。
    pub(super) fn target(&self) -> Option<&str> {
        self.target.as_deref()
    }

    /// 剪贴板条目 id——编辑器的来源描述符用它记录这段文本的出处。
    pub(super) fn item_ref(&self) -> Option<&str> {
        self.item_ref.as_deref()
    }

    /// 条目原文（完整、不 trim）；材料形态不符为 `None`，调用方按参数错误处理。
    pub(super) fn text(&self) -> Option<&str> {
        match &self.material {
            Material::Text(text) => Some(text),
            _ => None,
        }
    }

    fn single_file(&self) -> Option<(&str, &str)> {
        match &self.material {
            Material::FilePath { path, display } => Some((path, display)),
            _ => None,
        }
    }

    fn paths(&self) -> Option<&[String]> {
        match &self.material {
            Material::Paths(paths) => Some(paths),
            _ => None,
        }
    }

    /// 打开图片编辑器的来源说明与提交目标（0.31.8）：目标按材料的来源绑定——
    /// 贴图原位替换、面板条目原位更新，其余（剪贴板历史、图片文件）复制到
    /// 剪贴板。材料不是图片时按参数错误返回，不 panic。
    pub(super) fn editor_target(&self) -> Result<(EditorSource<'_>, CommitTarget), CommandError> {
        let material = &self.material;
        match material {
            Material::ClipboardImage { .. } | Material::FilePath { .. } => {
                Ok((EditorSource::Stored, CommitTarget::Clipboard))
            }
            Material::PanelImage { id, version } => Ok((
                EditorSource::Stored,
                CommitTarget::PanelImage {
                    id: *id,
                    version: *version,
                },
            )),
            Material::PinImage {
                label,
                session,
                version,
            } => Ok((
                EditorSource::Pin(label),
                CommitTarget::Pin {
                    label: label.clone(),
                    session: *session,
                    version: *version,
                },
            )),
            Material::Text(_) | Material::Paths(_) => Err(shape_error("图片", material)),
        }
    }
}

/// 把内容句柄解析成种类与取料材料。
pub(crate) async fn resolve(
    store: &dyn ContentStore,
    source: &ContentSource,
) -> Result<Resolved, ResolveError> {
    match source {
        ContentSource::Clipboard { entry } => {
            let item_ref = Some(entry.id.clone());
            match entry.kind {
                ClipboardEntryKind::Image => Ok(Resolved::image(
                    Material::ClipboardImage {
                        id: entry.id.clone(),
                    },
                    item_ref,
                )),
                ClipboardEntryKind::Text => {
                    let text = blink_infra::data::clipboard::get_text_by_id(
                        &store.pools().history,
                        &entry.id,
                    )
                    .await
                    .ok_or(ResolveError::Missing)?;
                    let form = text_form_of(&text);
                    Ok(Resolved::build(
                        ContentKind::Text(form),
                        // 只有打开类动作附摘要；普通文本不是要打开的目标。
                        matches!(form, TextForm::Url | TextForm::FilePath)
                            .then(|| text.trim().to_string()),
                        Material::Text(text),
                        item_ref,
                    ))
                }
                ClipboardEntryKind::File => {
                    let item = clipboard_files::get_paths_by_id(&store.pools().history, &entry.id)
                        .await
                        .ok_or(ResolveError::Missing)?;
                    resolve_paths(store, item.paths, item_ref).await
                }
            }
        }
        ContentSource::PanelImage { id, version } => Ok(Resolved::image(
            Material::PanelImage {
                id: *id,
                version: *version,
            },
            None,
        )),
        ContentSource::Pin { label, version } => {
            match store.pin_identity(label).await {
                Some(PinIdentity {
                    session,
                    version: current,
                }) if current == *version => Ok(Resolved::image(
                    Material::PinImage {
                        label: label.clone(),
                        session,
                        version: *version,
                    },
                    None,
                )),
                // 同一窗口已装载别的图（翻译覆盖、编辑器写回，或回收后被借用）：
                // 动作不作用于新内容。
                Some(_) => Err(ResolveError::Changed),
                None => Err(ResolveError::Missing),
            }
        }
        ContentSource::Path { path } => resolve_paths(store, vec![path.clone()], None).await,
        ContentSource::Paths { paths } => resolve_paths(store, paths.clone(), None).await,
    }
}

/// 路径列表 → 文件种类：单路径按类型细化并继承对应动作集，多路径只有整体动作。
async fn resolve_paths(
    store: &dyn ContentStore,
    paths: Vec<String>,
    item_ref: Option<String>,
) -> Result<Resolved, ResolveError> {
    match paths.as_slice() {
        // 空路径列表不成条目：按内容不存在处理。
        [] => Err(ResolveError::Missing),
        [path] => {
            let by_extension = file_type_of(path);
            let file_type = match by_extension {
                // 扩展名像图片才读文件头：确认内容此刻可读，并识别扩展名看不出的动图。
                FileType::Image | FileType::AnimatedImage => {
                    refine_file_type(by_extension, store.sniff(path).await)
                }
                // 音频：签发前检加 WAV 头——改了扩展名的非 WAV、压缩 WAV 不出转写。
                FileType::Audio => refine_file_type(by_extension, store.probe_audio(path).await),
                // 文本文件：“问 AI”按聊天附件的签发判定前检，超限 / 非 UTF-8 不出。
                FileType::Text => refine_file_type(by_extension, store.probe_text(path).await),
                _ => by_extension,
            };
            Ok(Resolved::build(
                ContentKind::File(file_type),
                Some(path.trim().to_string()),
                Material::FilePath {
                    path: path.clone(),
                    display: file_display_name(path),
                },
                item_ref,
            ))
        }
        _ => Ok(Resolved::build(
            ContentKind::Files,
            None,
            Material::Paths(paths),
            item_ref,
        )),
    }
}

/// 附件 / 菜单用的文件名；取不到文件名（路径以分隔符结尾等）时用原路径。
fn file_display_name(path: &str) -> String {
    blink_infra::platform::clipboard::dropfiles::first_file_name(path)
        .map(str::to_string)
        .unwrap_or_else(|| path.to_string())
}

/// 读出图片句柄指向的原始 PNG 与展示名——字节直接进 ResourceStore，不回到前端。
pub(super) async fn load_image(
    store: &dyn ContentStore,
    material: &Material,
) -> Result<(Vec<u8>, String), ResolveError> {
    match material {
        Material::ClipboardImage { id } => {
            let png = blink_infra::data::clipboard_images::get_png_by_id(&store.pools().cache, id)
                .await
                .ok_or(ResolveError::Missing)?;
            let short_id: String = id.chars().take(8).collect();
            Ok((png, format!("截图-{short_id}.png")))
        }
        Material::PanelImage { id, version } => store
            .panel_png(*id, *version)
            .await
            .map(|png| (png, format!("工作台图片-{id}.png"))),
        Material::PinImage { label, version, .. } => store
            .pin_png(label, *version)
            .await
            .map(|png| (png, format!("贴图-{version}.png"))),
        // 文件条目：转存语义读取（受限路径防御 + 有界 I/O + 解码为 PNG）。
        Material::FilePath { path, display } => {
            let decoded = clipboard_files::read_file_image_path(path)
                .await
                .map_err(|error| {
                    tracing::debug!(reason = error.reason(), "内容动作读取文件图片失败");
                    ResolveError::File(error)
                })?;
            Ok((decoded.png, display.clone()))
        }
        // 种类闸已过但材料形态不符属目录 / 调用方错误：按参数错误返回，不 panic
        // ——命令里的 panic 会让前端的调用永远挂起。
        Material::Text(_) | Material::Paths(_) => Err(ResolveError::Shape {
            expected: "图片",
            got: material.shape(),
        }),
    }
}

/// 把图片字节签成为该动作定制的引用：只授予条目声明的唯一用途；问 AI 的
/// 附件引用额外带展示名与 TTL，签给 `chat_prefill`。两种引用都带回撤销材料，
/// 是否留给对话窗由执行器按交接结果决定。
pub(super) fn issue_image_ref(
    store: &Arc<DefaultResourceStore>,
    action: &'static ContentActionDef,
    png: Vec<u8>,
    display: &str,
) -> Result<(String, RefToRevoke), CommandError> {
    if png.is_empty() {
        return Err(CommandError::new("invalid_state", "图片数据为空", false));
    }
    let Some(use_) = action.resource_use else {
        return Err(CommandError::new(
            "internal_error",
            "内容动作目录条目必须声明所需用途",
            false,
        ));
    };
    let mut spec = ResourceGrantSpec::new(use_, ReusePolicy::Reusable, TRANSIENT_OWNER);
    if action.keeps_ref {
        // 与聊天图片附件同一上限：发送侧归一化前只拦明显超限。
        if png.len() as u64 > crate::domain::ai::vision::MAX_ENCODED_BYTES_PER_IMAGE {
            return Err(CommandError::new(
                "image_too_large",
                format!(
                    "图片 {:.1} MiB 超过单图 {} MiB 上限",
                    png.len() as f64 / (1024.0 * 1024.0),
                    crate::domain::ai::vision::MAX_ENCODED_BYTES_PER_IMAGE / 1024 / 1024
                ),
                false,
            ));
        }
        spec = ResourceGrantSpec::new(use_, ReusePolicy::Reusable, PREFILL_OWNER)
            .with_ttl(ATTACHMENT_TTL)
            .with_label(display.to_string());
    }
    let reference = store
        .issue_memory(bytes::Bytes::from(png), "image/png", spec)
        .map_err(|error| {
            tracing::warn!(action = action.id, %error, "内容动作引用签发失败");
            // 只有超预算是用户内容的问题；其余签发失败（如 CSPRNG 不可用）属
            // 内部错误，不冒充“图片过大”误导用户。
            match error.kind {
                ResourceErrorKind::ResourceBudgetExceeded => {
                    CommandError::new("image_too_large", "图片过大，无法执行该动作", false)
                }
                _ => CommandError::new("internal_error", "图片引用签发失败", false),
            }
        })?;

    Ok((
        reference.as_str().to_string(),
        (store.clone(), reference.as_str().to_string()),
    ))
}

/// 按条目声明的输入形态取料并绑参。
///
/// 图片此时才读取字节并签发引用；文本文件的“问 AI”走聊天附件的签发路径
/// （预检 ≤256 KiB、UTF-8、非目录），引用签给 `chat_prefill`；音频走本地文件腿
/// ——一次性转写引用或留给对话窗的音频附件（见 [`sign_audio`]）。签出的引用
/// 都带回撤销材料：能力返回即撤销，留给对话窗的附件在草稿交接成功后才解除。
pub(crate) async fn prepare(
    store: &dyn ContentStore,
    resources: &Arc<DefaultResourceStore>,
    action: &'static ContentActionDef,
    resolved: &Resolved,
) -> Result<PreparedAction, CommandError> {
    let (bound, revoke_on_drop) = match action.input {
        ContentInput::Image => {
            let (png, display) = load_image(store, &resolved.material)
                .await
                .map_err(ResolveError::into_command_error)?;
            let (image_ref, revoke_on_drop) = issue_image_ref(resources, action, png, &display)?;
            (
                BoundContent::Image(BoundImage { image_ref, display }),
                Some(revoke_on_drop),
            )
        }
        ContentInput::Text => (
            BoundContent::Text(
                resolved
                    .text()
                    .ok_or_else(|| shape_error("文本", &resolved.material))?
                    .to_string(),
            ),
            None,
        ),
        ContentInput::File => {
            let (path, display) = resolved
                .single_file()
                .ok_or_else(|| shape_error("单文件", &resolved.material))?;
            // 引用按条目声明的用途签发；无需引用的动作（打开、定位）只带路径。
            let (file_ref, revoke_on_drop) = match action.resource_use {
                None => (None, None),
                Some(ResourceUse::AttachmentText) => {
                    let (reference, revoke_on_drop) =
                        sign_text_attachment(resources, path).await?;
                    (Some(reference), Some(revoke_on_drop))
                }
                Some(ResourceUse::TranscribeAudio) => {
                    let (reference, revoke_on_drop) =
                        sign_audio(resources, action, path).await?;
                    (Some(reference), Some(revoke_on_drop))
                }
                Some(_) => {
                    return Err(CommandError::new(
                        "internal_error",
                        format!("内容动作 {} 的文件输入不支持所声明的用途", action.id),
                        false,
                    ));
                }
            };
            (
                BoundContent::File(BoundFile {
                    path: path.to_string(),
                    display: display.to_string(),
                    file_ref,
                }),
                revoke_on_drop,
            )
        }
        ContentInput::Paths => (
            BoundContent::Paths(
                resolved
                    .paths()
                    .ok_or_else(|| shape_error("路径列表", &resolved.material))?
                    .to_vec(),
            ),
            None,
        ),
    };
    Ok(PreparedAction {
        bound,
        revoke_on_drop,
    })
}

/// 文本文件的“问 AI”：复用聊天附件的可信入口签发路径，引用随草稿流进对话窗；
/// 交接不上时由守卫撤销。
async fn sign_text_attachment(
    resources: &Arc<DefaultResourceStore>,
    path: &str,
) -> Result<(String, RefToRevoke), CommandError> {
    let reference = crate::app::commands::sign_text_file(
        resources,
        std::path::Path::new(path),
        PREFILL_OWNER,
    )
    .await
    .map_err(|reason| CommandError::new("invalid_state", reason, false))?
    .attachment
    .r#ref;
    Ok((reference.clone(), (resources.clone(), reference)))
}

/// 在 blocking pool 里签发本地文件引用：签发要同步打开文件取身份，不能在异步
/// 工作线程上裸跑（慢盘、断连的网络路径会拖住调度器）。
async fn issue_off_runtime<T: Send + 'static>(
    what: &'static str,
    issue: impl FnOnce() -> Result<T, ResourceError> + Send + 'static,
) -> Result<T, CommandError> {
    tokio::task::spawn_blocking(issue)
        .await
        .map_err(|error| {
            CommandError::new("internal_error", format!("{what}任务失败: {error}"), true)
        })?
        .map_err(|error| audio_ref_error(&error))
}

/// 签发音频文件引用，按条目声明的消费方分两种（用途恒为 `TranscribeAudio`）：
/// - **即时转写**（`keeps_ref = false`）：`OneShot` 的一次性授权，签给临时 owner，
///   转写消费后即失效；能力没消费就失败时由守卫撤销。
/// - **发送到 AI 聊天**（`keeps_ref = true`）：`Reusable` 的音频附件，签给
///   `chat_prefill` 并带 TTL，由对话窗采纳后转移归属——与对话窗的音频选择器
///   同一条签发路径（转写重试不烧引用）；草稿交接成功才解除守卫。
///
/// 两种引用都带回撤销材料。
async fn sign_audio(
    resources: &Arc<DefaultResourceStore>,
    action: &'static ContentActionDef,
    path: &str,
    ) -> Result<(String, RefToRevoke), CommandError> {
        let revoke = |reference: &str| (resources.clone(), reference.to_string());
        if action.keeps_ref {
            let store = resources.clone();
            let path = path.to_string();
            let reference = issue_off_runtime("音频附件签发", move || {
                crate::app::commands::sign_chat_audio_attachment(
                    &store,
                    Path::new(&path),
                    PREFILL_OWNER,
                )
                .map(|signed| signed.audio_ref)
            })
            .await?;
            return Ok((reference.clone(), revoke(&reference)));
        }
        let store = resources.clone();
        let path = path.to_string();
        let spec = ResourceGrantSpec::new(
            ResourceUse::TranscribeAudio,
            ReusePolicy::OneShot,
            TRANSIENT_OWNER,
        );
        let reference = issue_off_runtime("音频引用签发", move || {
            store.issue_local_file(Path::new(&path), spec)
        })
        .await?;
        Ok((reference.as_str().to_string(), revoke(reference.as_str())))
    }

/// 音频引用签发失败的 IPC 投影：原因码沿用 `ResourceError` 的稳定 kind（不含
/// 路径原文）。列菜单时的前检用的是同一份校验，走到这里说明文件在菜单打开后
/// 变了（被删、被替换、变大）。
fn audio_ref_error(error: &ResourceError) -> CommandError {
    let message = match error.kind {
        ResourceErrorKind::ResourceBudgetExceeded => "音频文件超过大小上限，无法使用",
        _ => "音频文件不存在或不可访问，无法使用",
    };
    CommandError::new(error.kind.as_str(), message, false)
}
