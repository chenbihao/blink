//! 内容动作应用层单测：句柄解析、取料签发、求值执行与 Interaction 启动。
//!
//! 全部用内存库与临时目录，不触碰真实剪贴板历史与系统剪贴板（目标能力由
//! 记录桩顶替；音频的引擎就绪由记录桩顶替，不启动真实引擎）。

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use blink_domain::clipboard::history::{ClipboardEntryKind, ClipboardEntryRef};
use blink_domain::content_action::{
    BoundContent, ContentActionGroup, ContentActionOutcome, ContentKind, ContentSource,
    ContentSurface, FileType, HeaderSniff, PluginContentAction, PreconditionSnapshot, TextForm,
    actions_from_manifest, find_action, find_plugin_action,
};
use blink_domain::plugin::{PluginEngine, PluginHandle, PluginManifest, PluginSettingResolver};
use blink_domain::editor::{OpenEditorRequest, SourceDescriptor};
use blink_infra::data::DbPools;
use blink_infra::platform::fs_guard::DenyReason;
use sqlx::sqlite::SqlitePoolOptions;

use super::CALLER_WINDOW;
use super::execute::{
    ActionConfirmer, ConfirmPrompt, ContentEditorLauncher, Evaluator, Executor, PinWindowHost,
    SttPrimer,
};
use super::yield_surface::MainWindowLifecycle;
use super::resolve::{Material, PinIdentity, ResolveError, prepare, resolve};
use crate::app::command_error::CommandError;
use crate::app::domain_env::test_support::FakeDomainEnv;
use crate::app::image_editor::{CommitTarget, EditorSource, ImageEditorLauncher};
use crate::domain::capability::policy::{
    CaptureCleansePlan, CaptureFn, CaptureResult, EditorSourceRef, SurfaceError, SurfacePort,
    WindowActionResult,
};
use crate::domain::capability::{
    AiDefault, Capability, CapabilityError, CapabilityPolicy, CapabilityRegistry, CapabilityResult,
    CapabilitySchema, ConfirmationPolicy, DangerClass, InvocationOrigin, InvokeContext,
    McpDefault, OriginSet,
};
use crate::domain::chord::{ChordRegistry, build_default_registry};
use crate::domain::resource::{DefaultResourceStore, ResourceRef, ResourceUse};
use blink_infra::data::clipboard_files::FilePreviewError;
use serde_json::{Value, json};

// ── 测试替身 ─────────────────────────────────────────────────────────────────

/// 内存四库 + 可控的文件头结论、音频前检结论、文本前检结论、面板图片与贴图窗口。
struct FakeStore {
    pools: DbPools,
    /// `Some` 强制文件头结论（不读磁盘）；`None` 走真实嗅探。
    sniff: Mutex<Option<HeaderSniff>>,
    /// `Some` 强制音频前检结论；`None` 走真实的签发前检与 WAV 头检查。
    audio_probe: Mutex<Option<HeaderSniff>>,
    /// `Some` 强制文本附件前检结论；`None` 走真实探测。
    text_probe: Mutex<Option<HeaderSniff>>,
    panel_png: Mutex<Option<Vec<u8>>>,
    /// 贴图窗口当前的会话代次、图片版本与字节；`None` = 窗口已关闭或已回收。
    pin: Mutex<Option<(PinIdentity, Vec<u8>)>>,
}

/// 真实文件 I/O 通道的串行锁：通道只有 2 个额度且不排队，并行用例互相挤占会让
/// “读图 / 嗅探”随机报忙。走真实通道的路径经它排队，结论只取决于用例自身。
static FILE_IO: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn file_channel() -> tokio::sync::MutexGuard<'static, ()> {
    FILE_IO.lock().await
}

impl FakeStore {
    async fn new() -> Self {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        blink_infra::data::clipboard::init_db(&pool).await.unwrap();
        blink_infra::data::clipboard_files::init_db(&pool)
            .await
            .unwrap();
        blink_infra::data::clipboard_images::init_db(&pool)
            .await
            .unwrap();
        Self {
            pools: DbPools {
                config: pool.clone(),
                history: pool.clone(),
                ai: pool.clone(),
                cache: pool,
            },
            sniff: Mutex::new(None),
            audio_probe: Mutex::new(None),
            text_probe: Mutex::new(None),
            panel_png: Mutex::new(None),
            pin: Mutex::new(None),
        }
    }

    fn forcing(self, sniff: HeaderSniff) -> Self {
        *self.sniff.lock().unwrap() = Some(sniff);
        self
    }

    fn forcing_audio(self, probe: HeaderSniff) -> Self {
        *self.audio_probe.lock().unwrap() = Some(probe);
        self
    }

    fn forcing_text(self, probe: HeaderSniff) -> Self {
        *self.text_probe.lock().unwrap() = Some(probe);
        self
    }

    fn with_panel_png(self, png: Vec<u8>) -> Self {
        self.set_panel_png(png);
        self
    }

    /// 让右栏图片读出 `png`（夹具不区分条目与版本，由解析器按句柄参数取）。
    fn set_panel_png(&self, png: Vec<u8>) {
        *self.panel_png.lock().unwrap() = Some(png);
    }

    /// 让贴图窗口 `label` 在会话 `session` 里显示 `version` 版本的 `png`。
    fn show_pin(&self, session: u64, version: u64, png: Vec<u8>) {
        *self.pin.lock().unwrap() = Some((PinIdentity { session, version }, png));
    }

    async fn save_text(&self, id: &str, text: &str) {
        blink_infra::data::clipboard::save_item(
            &self.pools.history,
            &blink_infra::data::clipboard::ClipboardItem {
                id: id.into(),
                text: text.into(),
                preview: String::new(),
                created_at: 1,
                source_app: None,
                hit_count: 0,
                pinned_until: 0,
            },
        )
        .await
        .unwrap();
    }

    async fn save_files(&self, id: &str, paths: &[&str]) {
        blink_infra::data::clipboard_files::save_file(
            &self.pools.history,
            &blink_infra::data::clipboard_files::ClipboardFileItem {
                id: id.into(),
                paths: paths.iter().map(|path| (*path).to_string()).collect(),
                created_at: 1,
                source_app: None,
            },
        )
        .await
        .unwrap();
    }

    async fn save_image(&self, id: &str, png: &[u8]) {
        blink_infra::data::clipboard_images::save_image(
            &self.pools.cache,
            &blink_infra::data::clipboard_images::ClipboardImage {
                id: id.into(),
                png_blob: png.to_vec(),
                thumb_blob: png.to_vec(),
                width: 1,
                height: 1,
                sha256: id.into(),
                created_at: 1,
                source_app: None,
                source_path: None,
                pinned_until: 0,
            },
        )
        .await
        .unwrap();
    }
}

#[async_trait::async_trait]
impl super::resolve::ContentStore for FakeStore {
    fn pools(&self) -> &DbPools {
        &self.pools
    }

    async fn sniff(&self, path: &str) -> HeaderSniff {
        let forced = *self.sniff.lock().unwrap();
        match forced {
            Some(sniff) => sniff,
            None => {
                let _io = file_channel().await;
                super::resolve::sniff_path(path).await
            }
        }
    }

    async fn probe_audio(&self, path: &str) -> HeaderSniff {
        let forced = *self.audio_probe.lock().unwrap();
        match forced {
            Some(probe) => probe,
            None => {
                let _io = file_channel().await;
                super::resolve::probe_audio_path(path, self.local_file_limit()).await
            }
        }
    }

    async fn probe_text(&self, path: &str) -> HeaderSniff {
        let forced = *self.text_probe.lock().unwrap();
        match forced {
            Some(probe) => probe,
            None => {
                let _io = file_channel().await;
                super::resolve::probe_text_path(path).await
            }
        }
    }

    async fn panel_png(&self, _id: u64, _version: u64) -> Result<Vec<u8>, ResolveError> {
        self.panel_png
            .lock()
            .unwrap()
            .clone()
            .ok_or(ResolveError::Missing)
    }

    async fn pin_identity(&self, _label: &str) -> Option<PinIdentity> {
        self.pin.lock().unwrap().as_ref().map(|(pin, _)| *pin)
    }

    async fn pin_png(&self, _label: &str, version: u64) -> Result<Vec<u8>, ResolveError> {
        match self.pin.lock().unwrap().clone() {
            Some((pin, png)) if pin.version == version => Ok(png),
            Some(_) => Err(ResolveError::Changed),
            None => Err(ResolveError::Missing),
        }
    }
}

/// 贴图窗口宿主桩：记下贴出的翻译贴图，按预设结果返回。
#[derive(Default)]
struct RecordingPinHost {
    translated: Mutex<Vec<Vec<u8>>>,
    error: Mutex<Option<CommandError>>,
}

#[async_trait::async_trait]
impl PinWindowHost for RecordingPinHost {
    async fn open_translated_pin(&self, png: Vec<u8>) -> Result<(), CommandError> {
        self.translated.lock().unwrap().push(png);
        match self.error.lock().unwrap().clone() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

/// 图片编辑服务桩：记下带提交目标打开的每一次编辑——目标、来源说明（种类与
/// 贴图标签）和交给它的图片字节；按预设结果返回。
#[derive(Default)]
struct RecordingImageEditor {
    opened: Mutex<Vec<(CommitTarget, &'static str, Option<String>, usize)>>,
    error: Mutex<Option<CommandError>>,
}

#[async_trait::async_trait]
impl ImageEditorLauncher for RecordingImageEditor {
    async fn launch(
        &self,
        png: Vec<u8>,
        source: EditorSource<'_>,
        target: CommitTarget,
    ) -> Result<(), CommandError> {
        let label = match source {
            EditorSource::Pin(label) => Some(label.to_string()),
            _ => None,
        };
        self.opened
            .lock()
            .unwrap()
            .push((target, source.kind(), label, png.len()));
        match self.error.lock().unwrap().clone() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

/// 每个用例独占的临时目录；析构时清理。
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "blink-content-action-{tag}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, name: &str, bytes: &[u8]) -> String {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).unwrap();
        path.to_string_lossy().into_owned()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn png_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(width, height, image::Rgba([9, 90, 160, 255]))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

/// 合法的单声道 WAV（16kHz，0.1 秒静音）：转写链路可解的音频文件。
fn wav_bytes() -> Vec<u8> {
    crate::domain::stt::wav::pcm_to_wav(&vec![0.0f32; 1600], 16000, 1)
}

/// 顶替目录里目标能力的假能力：执行期间按声明的用途打开引用（证明签发
/// 授予正确），记下最终参数。
struct RecordingCapability {
    id: &'static str,
    use_: ResourceUse,
    result: fn() -> CapabilityResult,
    store: Arc<DefaultResourceStore>,
    calls: Arc<Mutex<Vec<(String, Value)>>>,
}

#[async_trait::async_trait]
impl Capability for RecordingCapability {
    fn id(&self) -> &str {
        self.id
    }
    fn schema(&self) -> CapabilitySchema {
        CapabilitySchema {
            name: self.id.into(),
            ..Default::default()
        }
    }
    fn policy(&self) -> CapabilityPolicy {
        CapabilityPolicy {
            allowed_origins: OriginSet::ALL_LOCAL,
            danger: DangerClass::Safe,
            ai_default: AiDefault::On,
            mcp_default: McpDefault::Forbidden,
            confirmation: ConfirmationPolicy::safe(),
            ..Default::default()
        }
    }
    async fn invoke(
        &self,
        args: Value,
        ctx: &InvokeContext<'_>,
    ) -> Result<CapabilityResult, CapabilityError> {
        // 顶替 `open_chat` 时照真实能力的方式做：开窗前自己隐藏主窗（GUI starter
        // 的惯例），再经端口打开对话窗，端口拒绝就如实失败。主窗让位只属于发起
        // 会话、交接不上不留附件，都靠它验证。
        if self.id == "open_chat" {
            let surface = ctx.runtime.surface.ok_or_else(|| CapabilityError::Unsupported {
                required: "GUI_SURFACE".into(),
                actual: "NONE".into(),
            })?;
            surface.hide_main_window(self.id);
            surface
                .open_chat(&Default::default())
                .map_err(|error| CapabilityError::Internal {
                    detail: error.to_string(),
                })?;
        }
        // 图片 / 附件 / 音频动作只带引用；文本、路径动作带取料结果本身。
        if let Some(token) = args["image_ref"]
            .as_str()
            .or_else(|| args["attachments"][0]["ref"].as_str())
            .or_else(|| args["audio_ref"].as_str())
        {
            self.store
                .open(&ResourceRef::from_token(token), self.use_)
                .map_err(|error| CapabilityError::Internal {
                    detail: format!("引用无法以 {:?} 打开: {error:?}", self.use_),
                })?;
        }
        self.calls.lock().unwrap().push((self.id.to_string(), args));
        Ok((self.result)())
    }
}

/// 不消费引用、直接失败的假能力：证明能力没走到消费那一步时守卫仍会撤销引用，
/// 以及失败如何投影给调用面。
struct RefusingCapability {
    id: &'static str,
    error: CapabilityError,
}

#[async_trait::async_trait]
impl Capability for RefusingCapability {
    fn id(&self) -> &str {
        self.id
    }
    fn schema(&self) -> CapabilitySchema {
        CapabilitySchema {
            name: self.id.into(),
            ..Default::default()
        }
    }
    fn policy(&self) -> CapabilityPolicy {
        CapabilityPolicy {
            allowed_origins: OriginSet::ALL_LOCAL,
            danger: DangerClass::Safe,
            ai_default: AiDefault::On,
            mcp_default: McpDefault::Forbidden,
            confirmation: ConfirmationPolicy::safe(),
            ..Default::default()
        }
    }
    async fn invoke(
        &self,
        _args: Value,
        _ctx: &InvokeContext<'_>,
    ) -> Result<CapabilityResult, CapabilityError> {
        Err(self.error.clone())
    }
}

/// 引擎就绪桩：记下每次前置调用发生时能力已被调用的次数——证明“先就绪、
/// 后调用”；按预设结果返回。
struct RecordingPrimer {
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    events: Mutex<Vec<(&'static str, usize)>>,
    error: Mutex<Option<CommandError>>,
}

#[async_trait::async_trait]
impl SttPrimer for RecordingPrimer {
    async fn ensure_ready(&self) -> Result<(), CommandError> {
        let called = self.calls.lock().unwrap().len();
        self.events.lock().unwrap().push(("ensure", called));
        match self.error.lock().unwrap().clone() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn prewarm(&self) {
        let called = self.calls.lock().unwrap().len();
        self.events.lock().unwrap().push(("prewarm", called));
    }
}

fn done() -> CapabilityResult {
    CapabilityResult::Done {
        summary: "ok".into(),
    }
}

fn ocr_text() -> CapabilityResult {
    CapabilityResult::Text {
        content: json!({ "text": "识别出的文字" }).to_string(),
        desc: None,
    }
}

fn plain_text(content: &str) -> CapabilityResult {
    CapabilityResult::Text {
        content: content.into(),
        desc: None,
    }
}

/// 插件 tool 桩的文本结果（零参形态，供 fn 指针传递）。
fn plugin_text_result() -> CapabilityResult {
    plain_text("插件给出的文本")
}

/// 主窗显隐记录桩：Interaction 启动的窗口次序（先隐藏、失败恢复）靠它断言。
#[derive(Default)]
struct WindowLog {
    hides: Mutex<Vec<String>>,
    shows: Mutex<u32>,
    revision: Mutex<u64>,
}

struct RecordingSurface {
    log: Arc<WindowLog>,
    /// 置位后对话窗打不开（`open_chat` 返回创建失败）。
    fail_chat: std::sync::atomic::AtomicBool,
}

#[tokio::test]
async fn handoff_confirmations_keep_overlapping_tickets_independent() {
    let confirmation = super::HandoffConfirmation::default();
    let (send, mut tickets) = tokio::sync::mpsc::unbounded_channel();
    let channel = tauri::ipc::Channel::new(move |body| {
        send.send(body.deserialize::<u64>().unwrap()).unwrap();
        Ok(())
    });
    let (old, current, ()) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        tokio::join!(
            confirmation.request(&channel),
            confirmation.request(&channel),
            async {
                let old_ticket = tickets.recv().await.unwrap();
                let current_ticket = tickets.recv().await.unwrap();
                assert_ne!(old_ticket, current_ticket);
                confirmation.resolve(current_ticket, true);
                confirmation.resolve(old_ticket, false);
            }
        )
    }).await.unwrap();
    assert!(!old.unwrap());
    assert!(current.unwrap());
}

#[tokio::test]
async fn an_old_handoff_cannot_hide_or_restore_a_new_main_window_session() {
    use super::yield_surface::YieldSurface;

    let log = Arc::new(WindowLog::default());
    let surface = RecordingSurface { log: log.clone(), fail_chat: Default::default() };
    let late = YieldSurface::new(&surface, Some((&surface, 0)));
    // 用户在取料期间关闭并重新唤起主窗。
    *log.revision.lock().unwrap() = 2;
    assert_eq!(late.yield_for_handoff("old").await.unwrap_err().code, "cancelled");
    assert!(log.hides.lock().unwrap().is_empty());

    let current = YieldSurface::new(&surface, Some((&surface, 2)));
    current.yield_for_handoff("current").await.unwrap();
    assert_eq!(*log.hides.lock().unwrap(), ["current"]);
    // 这次让位确实成功，但失败回流前又发生了两次显隐切换。
    *log.revision.lock().unwrap() = 5;
    let mut failed: Result<(), CommandError> = Err(CommandError::new("test", "开窗失败", false));
    current.settle(&mut failed).await;
    assert_eq!(*log.shows.lock().unwrap(), 0);
    assert!(failed.unwrap_err().detail.is_none());
}

#[async_trait::async_trait]
impl super::yield_surface::MainWindowLifecycle for RecordingSurface {
    async fn hide_if_current(&self, expected: u64, reason: &str) -> Result<Option<u64>, CommandError> {
        let mut revision = self.log.revision.lock().unwrap();
        if *revision != expected {
            return Err(CapabilityError::Cancelled.into());
        }
        self.hide_main_window(reason);
        *revision += 1;
        Ok(Some(*revision))
    }

    async fn restore_if_current(&self, expected: u64) -> Result<Option<u64>, String> {
        let mut revision = self.log.revision.lock().unwrap();
        if *revision == expected {
            self.show_main_window()?;
            *revision += 1;
            return Ok(Some(*revision));
        }
        Ok(None)
    }
}

#[async_trait::async_trait]
impl SurfacePort for RecordingSurface {
    fn open_settings(&self) -> Result<(), SurfaceError> {
        Ok(())
    }
    fn open_sticky_manager(&self, _: Option<&str>) -> Result<(), SurfaceError> {
        Ok(())
    }
    fn open_chat(
        &self,
        _: &crate::domain::ai::attachment::OpenChatDraft,
    ) -> Result<(), SurfaceError> {
        use std::sync::atomic::Ordering;
        if self.fail_chat.load(Ordering::SeqCst) {
            return Err(SurfaceError::CreateFailed {
                detail: "对话窗口打不开".into(),
            });
        }
        Ok(())
    }
    fn open_clipboard_mode(&self) -> Result<(), SurfaceError> {
        Ok(())
    }
    fn open_gif_editor(&self) -> Result<(), SurfaceError> {
        Ok(())
    }
    async fn start_region_capture(&self, _: bool) -> Result<(), SurfaceError> {
        Ok(())
    }
    async fn start_image_editor(&self, _: EditorSourceRef) -> Result<bool, SurfaceError> {
        Ok(true)
    }
    fn start_content_editor(&self, _: OpenEditorRequest) -> Result<(), SurfaceError> {
        Ok(())
    }
    async fn save_image_as_dialog(
        &self,
        _: (&str, &str),
    ) -> Result<Option<String>, SurfaceError> {
        Ok(None)
    }
    fn hide_main_window(&self, reason: &str) {
        self.log.hides.lock().unwrap().push(reason.to_string());
    }
    fn show_main_window(&self) -> Result<(), String> {
        *self.log.shows.lock().unwrap() += 1;
        Ok(())
    }
    fn exit_app(&self) {}
    fn validate_window_ref(&self, _ref_id: &str) -> Result<isize, SurfaceError> {
        Err(SurfaceError::Unavailable {
            detail: "RecordingSurface 不支持 window_ref 校验".into(),
        })
    }
    fn is_blink_hwnd(&self, _hwnd: isize) -> bool {
        false
    }
    async fn capture_with_cleanse(
        &self,
        _plan: CaptureCleansePlan,
        _target_hwnd: Option<isize>,
        capture_fn: CaptureFn,
        _verify_window_ref: Option<String>,
    ) -> Result<CaptureResult, SurfaceError> {
        let image = capture_fn().map_err(|detail| SurfaceError::CreateFailed { detail })?;
        Ok(CaptureResult { image })
    }
    async fn manage_window_action(
        &self,
        _ref_id: &str,
        _action: &str,
    ) -> Result<WindowActionResult, SurfaceError> {
        Err(SurfaceError::Unavailable {
            detail: "RecordingSurface 不支持窗口操作".into(),
        })
    }
}

/// 编辑器启动桩：记下请求，按预设结果返回。
struct RecordingEditor {
    requests: Mutex<Vec<OpenEditorRequest>>,
    error: Option<CommandError>,
}

impl RecordingEditor {
    fn new(error: Option<CommandError>) -> Self {
        Self {
            requests: Mutex::new(Vec::new()),
            error,
        }
    }

    fn requests(&self) -> Vec<OpenEditorRequest> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl ContentEditorLauncher for RecordingEditor {
    async fn launch(&self, request: OpenEditorRequest) -> Result<(), CommandError> {
        self.requests.lock().unwrap().push(request);
        match &self.error {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }
}

/// 启动桩以 trait 对象身份传给执行器。
fn as_editor(editor: &RecordingEditor) -> Option<&dyn ContentEditorLauncher> {
    Some(editor)
}

/// 只注册指定目标能力的运行时——目录里其余动作因目标未注册而不可用。
struct Harness {
    store: Arc<DefaultResourceStore>,
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    registry: Arc<CapabilityRegistry>,
    chords: Arc<ChordRegistry>,
    content: FakeStore,
    surface: RecordingSurface,
    windows: Arc<WindowLog>,
    primer: RecordingPrimer,
    pins: RecordingPinHost,
    image_editors: RecordingImageEditor,
}

impl Harness {
    async fn new(caps: Vec<(&'static str, ResourceUse, fn() -> CapabilityResult)>) -> Self {
        let store = Arc::new(DefaultResourceStore::default());
        let calls = Arc::new(Mutex::new(Vec::new()));
        let entries = caps
            .into_iter()
            .map(|(id, use_, result)| {
                Arc::new(RecordingCapability {
                    id,
                    use_,
                    result,
                    store: store.clone(),
                    calls: calls.clone(),
                }) as Arc<dyn Capability>
            })
            // “编辑图片”是带能力关联的 Interaction（0.31.8）：条目受归属能力的注册与
            // 禁用开关约束，这里给它一个占位能力；编辑器本身不会调到它。
            .chain(std::iter::once(
                Arc::new(RecordingCapability {
                    id: "edit_clipboard_image",
                    use_: ResourceUse::DecodeImage,
                    result: done,
                    store: store.clone(),
                    calls: calls.clone(),
                }) as Arc<dyn Capability>,
            ))
            .collect();
        Self::assemble(entries, store, calls).await
    }

    async fn with_capabilities(entries: Vec<Arc<dyn Capability>>) -> Self {
        Self::assemble(
            entries,
            Arc::new(DefaultResourceStore::default()),
            Arc::new(Mutex::new(Vec::new())),
        )
        .await
    }

    /// 资源库与调用日志先建好再注入——能力桩与夹具必须看到同一份。
    async fn assemble(
        entries: Vec<Arc<dyn Capability>>,
        store: Arc<DefaultResourceStore>,
        calls: Arc<Mutex<Vec<(String, Value)>>>,
    ) -> Self {
        let windows = Arc::new(WindowLog::default());
        Self {
            store,
            calls: calls.clone(),
            registry: Arc::new(CapabilityRegistry::try_from_entries(entries).unwrap()),
            chords: Arc::new(build_default_registry()),
            content: FakeStore::new().await,
            surface: RecordingSurface {
                log: windows.clone(),
                fail_chat: Default::default(),
            },
            windows,
            primer: RecordingPrimer {
                calls,
                events: Mutex::new(Vec::new()),
                error: Mutex::new(None),
            },
            pins: RecordingPinHost::default(),
            image_editors: RecordingImageEditor::default(),
        }
    }

    fn calls(&self) -> Vec<(String, Value)> {
        self.calls.lock().unwrap().clone()
    }

    fn refs(&self) -> usize {
        self.store.stats().memory_entries
    }

    /// 主窗隐藏请求的原因码，按先后。
    fn hides(&self) -> Vec<String> {
        self.windows.hides.lock().unwrap().clone()
    }

    /// 主窗被重新显示的次数。
    fn shows(&self) -> u32 {
        *self.windows.shows.lock().unwrap()
    }

    /// 置位后对话窗打不开：`open_chat` 端口返回创建失败。
    fn fail_chat(&self, fail: bool) {
        use std::sync::atomic::Ordering;
        self.surface.fail_chat.store(fail, Ordering::SeqCst);
    }

    /// 本地文件腿的残留引用数（文本附件、音频）。
    fn local_refs(&self) -> usize {
        self.store.stats().local_entries
    }

    /// 引擎前置调用：`(方式, 调用时能力已被调用的次数)`。
    fn primed(&self) -> Vec<(&'static str, usize)> {
        self.primer.events.lock().unwrap().clone()
    }

    /// 带提交目标打开的图片编辑器：`(目标, 来源种类, 贴图标签, 图片字节数)`。
    fn opened_editors(&self) -> Vec<(CommitTarget, &'static str, Option<String>, usize)> {
        self.image_editors.opened.lock().unwrap().clone()
    }

    /// 贴出的翻译贴图字节。
    fn translated_pins(&self) -> Vec<Vec<u8>> {
        self.pins.translated.lock().unwrap().clone()
    }

    async fn run(
        &self,
        action_id: &str,
        resolved: &super::resolve::Resolved,
        snapshot: &PreconditionSnapshot,
        editor: Option<&dyn ContentEditorLauncher>,
    ) -> Result<ContentActionOutcome, CommandError> {
        self.run_on(
            action_id,
            resolved,
            ContentSurface::Main,
            snapshot,
            editor,
            Some(&self.pins),
        )
        .await
    }

    /// 在指定 surface 上执行，可撤掉贴图窗口宿主（无桌面宿主的运行时）。
    async fn run_on(
        &self,
        action_id: &str,
        resolved: &super::resolve::Resolved,
        surface: ContentSurface,
        snapshot: &PreconditionSnapshot,
        editor: Option<&dyn ContentEditorLauncher>,
        pin_host: Option<&dyn PinWindowHost>,
    ) -> Result<ContentActionOutcome, CommandError> {
        self.execute(
            action_id,
            resolved,
            surface,
            snapshot,
            Some(&self.surface),
            editor,
            Some(&self.image_editors),
            pin_host,
        )
        .await
    }

    /// 撤掉图片编辑服务（没有这个服务的运行时）：Interaction 启动型按“目标
    /// 不可用”处理。
    async fn run_without_image_editor(
        &self,
        action_id: &str,
        resolved: &super::resolve::Resolved,
        surface: ContentSurface,
        snapshot: &PreconditionSnapshot,
    ) -> Result<ContentActionOutcome, CommandError> {
        self.execute(
            action_id,
            resolved,
            surface,
            snapshot,
            Some(&self.surface),
            None,
            None,
            Some(&self.pins),
        )
        .await
    }

    /// 调用方自带图片字节的条目（0.31.15 截图 overlay 的「暂存到工作台」）：字节
    /// 直接进执行器，不经句柄解析。
    async fn run_bytes(
        &self,
        action_id: &str,
        png: Vec<u8>,
        display: &str,
    ) -> Result<ContentActionOutcome, CommandError> {
        let _io = file_channel().await;
        let env = FakeDomainEnv::in_memory(Some(self.store.clone())).await;
        let evaluator = Evaluator {
            registry: &self.registry,
            chords: &self.chords,
            plugins: &[],
            plugin_settings: None,
        };
        Executor {
            evaluator,
            env: &env,
            surface: Some(&self.surface),
            main_window: None,
            editor: None,
            image_editor: None,
            stt: None,
            pin_host: None,
            confirmer: None,
        }
        .run_image_bytes(find_action(action_id).unwrap(), png, display, "zh")
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute(
        &self,
        action_id: &str,
        resolved: &super::resolve::Resolved,
        surface: ContentSurface,
        snapshot: &PreconditionSnapshot,
        surface_port: Option<&RecordingSurface>,
        editor: Option<&dyn ContentEditorLauncher>,
        image_editor: Option<&dyn ImageEditorLauncher>,
        pin_host: Option<&dyn PinWindowHost>,
    ) -> Result<ContentActionOutcome, CommandError> {
        // 执行期间会走真实文件通道（读图、签发本地文件引用）：与其他用例排队。
        let _io = file_channel().await;
        let env = FakeDomainEnv::in_memory(Some(self.store.clone())).await;
        let evaluator = Evaluator {
            registry: &self.registry,
            chords: &self.chords,
            plugins: &[],
            plugin_settings: None,
        };
        let revision = *self.windows.revision.lock().unwrap();
        Executor {
            evaluator,
            env: &env,
            surface: surface_port.map(|port| port as &dyn SurfacePort),
            main_window: surface_port.map(|port| (port as &dyn MainWindowLifecycle, revision)),
            editor,
            image_editor,
            stt: Some(&self.primer),
            pin_host,
            confirmer: None,
        }
        .run(
            find_action(action_id).unwrap(),
            resolved,
            surface,
            snapshot,
            "zh",
            &self.content,
        )
        .await
    }
}

fn clipboard(kind: ClipboardEntryKind, id: &str) -> ContentSource {
    ContentSource::Clipboard {
        entry: ClipboardEntryRef {
            kind,
            id: id.into(),
        },
    }
}

async fn resolve_entry(
    store: &FakeStore,
    kind: ClipboardEntryKind,
    id: &str,
) -> Result<super::resolve::Resolved, ResolveError> {
    resolve(store, &clipboard(kind, id)).await
}

const AI_ON: PreconditionSnapshot = PreconditionSnapshot {
    disabled_builtin_actions: Vec::new(),
    disabled_chord_actions: Vec::new(),
    ai_enabled: true,
    stt_enabled: false,
    local_stt_selected: false,
};

/// AI、STT 与本地模型齐备——音频动作集全部可用的开关快照。
const STT_ON: PreconditionSnapshot = PreconditionSnapshot {
    disabled_builtin_actions: Vec::new(),
    disabled_chord_actions: Vec::new(),
    ai_enabled: true,
    stt_enabled: true,
    local_stt_selected: true,
};

// ── 解析器 ───────────────────────────────────────────────────────────────────

#[tokio::test]
async fn text_entries_resolve_to_their_form_with_an_open_target() {
    let store = FakeStore::new().await;
    store.save_text("url", "  https://example.com/page  ").await;
    store.save_text("path", r"C:\Users\docs").await;
    store.save_text("plain", "hello world").await;

    let url = resolve_entry(&store, ClipboardEntryKind::Text, "url")
        .await
        .unwrap();
    assert_eq!(url.kind(), ContentKind::Text(TextForm::Url));
    assert_eq!(url.target(), Some("https://example.com/page"));
    assert_eq!(url.item_ref(), Some("url"));
    assert_eq!(
        url.text().unwrap(),
        "  https://example.com/page  ",
        "取料保留完整原文"
    );

    let path = resolve_entry(&store, ClipboardEntryKind::Text, "path")
        .await
        .unwrap();
    assert_eq!(path.kind(), ContentKind::Text(TextForm::FilePath));
    assert_eq!(path.target(), Some(r"C:\Users\docs"));

    let plain = resolve_entry(&store, ClipboardEntryKind::Text, "plain")
        .await
        .unwrap();
    assert_eq!(plain.kind(), ContentKind::Text(TextForm::Plain));
    assert_eq!(plain.target(), None, "普通文本不是要打开的目标");

    assert!(matches!(
        resolve_entry(&store, ClipboardEntryKind::Text, "missing").await,
        Err(ResolveError::Missing)
    ));
}

#[tokio::test]
async fn file_entries_refine_the_extension_by_the_header_sniff() {
    let photo = r"C:\pics\a.png";
    let store = FakeStore::new().await.forcing(HeaderSniff::Static);
    store.save_files("photo", &[photo]).await;
    store.save_files("dir", &[r"C:\Users\docs"]).await;
    store.save_files("multi", &[r"C:\a.txt", r"C:\b.txt"]).await;

    let resolved = resolve_entry(&store, ClipboardEntryKind::File, "photo")
        .await
        .unwrap();
    assert_eq!(resolved.kind(), ContentKind::File(FileType::Image));
    assert_eq!(resolved.target(), Some(photo));

    // 非图片扩展名不读文件头：目录条目照常按路径处理。
    let dir = resolve_entry(&store, ClipboardEntryKind::File, "dir")
        .await
        .unwrap();
    assert_eq!(dir.kind(), ContentKind::File(FileType::Other));
    assert_eq!(dir.target(), Some(r"C:\Users\docs"));

    let multi = resolve_entry(&store, ClipboardEntryKind::File, "multi")
        .await
        .unwrap();
    assert_eq!(multi.kind(), ContentKind::Files);
    assert_eq!(multi.target(), None, "多路径不派生单目标动作");

    assert!(matches!(
        resolve_entry(&store, ClipboardEntryKind::File, "missing").await,
        Err(ResolveError::Missing)
    ));

    // 同一张 .png：动图、读不出、瞬时忙三种结论下的种类。
    for (sniff, expected) in [
        (HeaderSniff::Animated, FileType::AnimatedImage),
        (HeaderSniff::NotReadable, FileType::Other),
        (HeaderSniff::Unknown, FileType::Image),
    ] {
        *store.sniff.lock().unwrap() = Some(sniff);
        let resolved = resolve_entry(&store, ClipboardEntryKind::File, "photo")
            .await
            .unwrap();
        assert_eq!(resolved.kind(), ContentKind::File(expected), "{sniff:?}");
    }
}

#[tokio::test]
async fn path_handles_share_file_resolution_and_other_handles_classify() {
    let dir = TempDir::new("path-handles");
    let png = dir.write("photo.png", &png_bytes(6, 4));
    let gone = dir.write("gone.png", &png_bytes(2, 2));
    std::fs::remove_file(&gone).unwrap();
    let store = FakeStore::new().await;

    let path = ContentSource::Path { path: png.clone() };
    let resolved = resolve(&store, &path).await.unwrap();
    assert_eq!(resolved.kind(), ContentKind::File(FileType::Image));
    assert_eq!(resolved.target(), Some(png.as_str()));
    assert_eq!(resolved.item_ref(), None, "直接给出的路径没有条目出处");
    let prepared = prepare(
        &store,
        &Arc::new(DefaultResourceStore::default()),
        find_action("image.ocr").unwrap(),
        &resolved,
    )
    .await
    .unwrap();
    let image = prepared.bound.image();
    assert!(image.image_ref.starts_with("rref_"));
    assert_eq!(image.display, "photo.png", "文件按文件名展示");

    // 文件已不在：读不出内容就不给图片动作。
    let deleted = resolve(&store, &ContentSource::Path { path: gone.clone() })
        .await
        .unwrap();
    assert_eq!(deleted.kind(), ContentKind::File(FileType::Other));

    let paths = resolve(
        &store,
        &ContentSource::Paths {
            paths: vec![png.clone(), gone.clone()],
        },
    )
    .await
    .unwrap();
    assert_eq!(paths.kind(), ContentKind::Files);

    let panel = resolve(&store, &ContentSource::PanelImage { id: 7, version: 3 })
        .await
        .unwrap();
    assert_eq!(panel.kind(), ContentKind::Image);
}

#[test]
fn resolve_errors_carry_stable_codes_and_reasons() {
    let missing = ResolveError::Missing.into_command_error();
    assert_eq!(missing.code, "not_found");
    assert_eq!(missing.detail.unwrap()["reason"], "content_missing");
    let changed = ResolveError::Changed.into_command_error();
    assert_eq!(changed.code, "conflict");
    assert_eq!(changed.detail.unwrap()["reason"], "content_changed");
    assert!(changed.retryable);
    assert_eq!(
        ResolveError::Storage("io".into()).into_command_error().code,
        "internal_error"
    );
}

// ── 贴图句柄 ─────────────────────────────────────────────────────────────────

/// 贴图窗口自打开起的会话代次（夹具用）；回收后标签借给下一张贴图时加一。
const PIN_SESSION: u64 = 11;

fn pin_source(version: u64) -> ContentSource {
    ContentSource::Pin {
        label: "pin-1".into(),
        version,
    }
}

fn pin_target(session: u64, version: u64) -> CommitTarget {
    CommitTarget::Pin {
        label: "pin-1".into(),
        session,
        version,
    }
}

/// 贴图句柄按窗口 label 与图片版本解析：版本相符即图片；窗口已装载别的图是
/// “内容已变化”，窗口已关是“内容不存在”——都不作用于新内容。
#[tokio::test]
async fn pin_handles_resolve_against_the_window_and_its_image_version() {
    let store = FakeStore::new().await;
    let png = png_bytes(3, 2);
    store.show_pin(PIN_SESSION, 4, png.clone());

    let resolved = resolve(&store, &pin_source(4)).await.unwrap();
    assert_eq!(resolved.kind(), ContentKind::Image);
    assert_eq!(resolved.target(), None);
    assert_eq!(resolved.item_ref(), None, "贴图不是剪贴板条目");
    let prepared = prepare(
        &store,
        &Arc::new(DefaultResourceStore::default()),
        find_action("image.ask_ai").unwrap(),
        &resolved,
    )
    .await
    .unwrap();
    // 取图按版本复核，展示名带版本；字节进 ResourceStore，不回到前端。
    assert_eq!(prepared.bound.image().display, "贴图-4.png");
    assert!(prepared.bound.image().image_ref.starts_with("rref_"));

    assert!(matches!(
        resolve(&store, &pin_source(3)).await,
        Err(ResolveError::Changed)
    ));
    *store.pin.lock().unwrap() = None;
    assert!(matches!(
        resolve(&store, &pin_source(4)).await,
        Err(ResolveError::Missing)
    ));
}

/// 打开编辑器的提交目标按材料来源绑定（0.31.8）：贴图带原窗口的会话代次与
/// 图片版本，面板图片带条目版本，剪贴板历史与图片文件复制到剪贴板。
#[tokio::test]
async fn editor_targets_follow_the_material_origin() {
    let store = FakeStore::new().await.with_panel_png(png_bytes(2, 2));
    store.save_image("img1", &png_bytes(2, 2)).await;
    store.show_pin(PIN_SESSION, 4, png_bytes(3, 3));

    let pin = resolve(&store, &pin_source(4)).await.unwrap();
    assert_eq!(
        pin.editor_target().unwrap(),
        (EditorSource::Pin("pin-1"), pin_target(PIN_SESSION, 4))
    );
    // 窗口被回收后标签借给下一张贴图：句柄解析到的是新的会话代次，旧目标认不出它。
    store.show_pin(PIN_SESSION + 1, 4, png_bytes(3, 3));
    let reused = resolve(&store, &pin_source(4)).await.unwrap();
    assert_eq!(
        reused.editor_target().unwrap(),
        (EditorSource::Pin("pin-1"), pin_target(PIN_SESSION + 1, 4))
    );

    let panel = resolve(
        &store,
        &ContentSource::PanelImage { id: 3, version: 6 },
    )
    .await
    .unwrap();
    assert_eq!(
        panel.editor_target().unwrap(),
        (
            EditorSource::Stored,
            CommitTarget::PanelImage { id: 3, version: 6 }
        )
    );
    let history = resolve_entry(&store, ClipboardEntryKind::Image, "img1")
        .await
        .unwrap();
    assert_eq!(
        history.editor_target().unwrap(),
        (EditorSource::Stored, CommitTarget::Clipboard)
    );
}

/// 文件读取失败的结构化投影：原因码与文件预览同一套，忙 / 超时可重试。
#[test]
fn file_read_failures_carry_preview_reason_codes() {
    let busy = ResolveError::File(FilePreviewError::Busy).into_command_error();
    assert_eq!(busy.code, "invalid_state");
    assert_eq!(busy.detail.unwrap()["reason"], "busy");
    assert!(busy.retryable);
    let denied = ResolveError::File(FilePreviewError::Denied(DenyReason::Unc)).into_command_error();
    assert_eq!(denied.detail.unwrap()["reason"], "unc");
    assert!(denied.message.contains("unc"), "{}", denied.message);
    assert!(!denied.retryable);
    for (error, reason) in [
        (FilePreviewError::NotImage, "not_image"),
        (FilePreviewError::PreviewOnly, "preview_only"),
        (FilePreviewError::TooLarge, "too_large"),
        (FilePreviewError::Decode("bad".into()), "decode_failed"),
    ] {
        let projected = ResolveError::File(error).into_command_error();
        assert_eq!(projected.detail.unwrap()["reason"], reason);
        assert!(!projected.retryable, "{reason}");
    }
}

// ── 取料与签发 ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn prepare_binds_text_and_paths_without_issuing_refs() {
    let store = FakeStore::new().await;
    let resources = Arc::new(DefaultResourceStore::default());
    let text = super::resolve::Resolved::synthetic(
        ContentKind::Text(TextForm::Plain),
        Material::Text("  hi  ".into()),
    );
    let prepared = prepare(&store, &resources, find_action("text.copy").unwrap(), &text)
        .await
        .unwrap();
    assert_eq!(prepared.bound, BoundContent::Text("  hi  ".into()));
    assert_eq!(resources.stats().memory_entries, 0);

    let paths = super::resolve::Resolved::synthetic(
        ContentKind::Files,
        Material::Paths(vec![r"C:\a.txt".into(), r"C:\b.txt".into()]),
    );
    let prepared = prepare(
        &store,
        &resources,
        find_action("file.copy_paths").unwrap(),
        &paths,
    )
    .await
    .unwrap();
    assert_eq!(
        prepared.bound,
        BoundContent::Paths(vec![r"C:\a.txt".into(), r"C:\b.txt".into()])
    );

    // 打开、定位只带路径，不签附件引用。
    let file = super::resolve::Resolved::synthetic(
        ContentKind::File(FileType::Text),
        Material::FilePath {
            path: r"C:\notes.md".into(),
            display: "notes.md".into(),
        },
    );
    let prepared = prepare(&store, &resources, find_action("file.open").unwrap(), &file)
        .await
        .unwrap();
    let bound = prepared.bound.file();
    assert_eq!(bound.path, r"C:\notes.md");
    assert_eq!(bound.file_ref, None);
    assert_eq!(resources.stats().memory_entries, 0);
}

#[tokio::test]
async fn prepare_reads_images_on_demand_into_scoped_refs() {
    let store = FakeStore::new().await;
    store.save_image("img1", &png_bytes(2, 2)).await;
    let resources = Arc::new(DefaultResourceStore::default());
    let resolved = resolve_entry(&store, ClipboardEntryKind::Image, "img1")
        .await
        .unwrap();
    let prepared = prepare(
        &store,
        &resources,
        find_action("image.save_to_clipboard").unwrap(),
        &resolved,
    )
    .await
    .unwrap();
    let image = prepared.bound.image();
    assert!(image.image_ref.starts_with("rref_"));
    assert_eq!(image.display, "截图-img1.png");
    drop(prepared);
    assert_eq!(resources.stats().memory_entries, 0, "临时引用随守卫撤销");

    // 面板图片已不在右栏：执行时如实报告内容不存在。
    let gone = resolve(&store, &ContentSource::PanelImage { id: 9, version: 1 })
        .await
        .unwrap();
    let missing = prepare(
        &store,
        &resources,
        find_action("image.save_to_clipboard").unwrap(),
        &gone,
    )
    .await
    .err()
    .expect("面板图片不存在应报错");
    assert_eq!(missing.code, "not_found");

    // 条目在列菜单后被删：执行时如实报告内容不存在。
    blink_infra::data::clipboard_images::delete_image(&store.pools.cache, "img1")
        .await
        .unwrap();
    let missing = prepare(
        &store,
        &resources,
        find_action("image.save_to_clipboard").unwrap(),
        &resolved,
    )
    .await
    .err()
    .expect("条目已删应报错");
    assert_eq!(missing.code, "not_found");
    assert_eq!(resources.stats().memory_entries, 0);
}

/// 签发前置：空图直接拒绝；问 AI 沿用附件的单图上限。
#[tokio::test]
async fn prepare_rejects_empty_and_oversized_images() {
    let store = FakeStore::new().await;
    store.save_image("empty", &[]).await;
    let resources = Arc::new(DefaultResourceStore::default());
    let resolved = resolve_entry(&store, ClipboardEntryKind::Image, "empty")
        .await
        .unwrap();
    let empty = prepare(
        &store,
        &resources,
        find_action("image.save_to_clipboard").unwrap(),
        &resolved,
    )
    .await
    .err()
    .expect("空图应被拒绝");
    assert_eq!(empty.code, "invalid_state");

    let oversized = super::resolve::Resolved::synthetic(
        ContentKind::Image,
        Material::PanelImage { id: 5, version: 1 },
    );
    let too_large_store = FakeStore::new().await.with_panel_png(vec![
        0u8;
        crate::domain::ai::vision::MAX_ENCODED_BYTES_PER_IMAGE
            as usize
            + 1
    ]);
    let oversize = prepare(
        &too_large_store,
        &resources,
        find_action("image.ask_ai").unwrap(),
        &oversized,
    )
    .await
    .err()
    .expect("超限图片应被拒绝");
    assert_eq!(oversize.code, "image_too_large");
    assert_eq!(resources.stats().memory_entries, 0);
}

// ── 执行器 ───────────────────────────────────────────────────────────────────

/// “保存到剪贴板”：引用只授 `DecodeImage`，绑参只带引用，能力返回后即撤销。
#[tokio::test]
async fn transient_ref_carries_only_its_use_and_is_revoked_after_the_run() {
    let harness = Harness::new(vec![("write_clipboard", ResourceUse::DecodeImage, done)]).await;
    harness.content.save_image("img1", &png_bytes(2, 2)).await;
    let resolved = resolve_entry(&harness.content, ClipboardEntryKind::Image, "img1")
        .await
        .unwrap();
    let outcome = harness
        .run(
            "image.save_to_clipboard",
            &resolved,
            &PreconditionSnapshot::default(),
            None,
        )
        .await
        .unwrap();

    assert_eq!(
        outcome,
        ContentActionOutcome::Done {
            message: "已保存到剪贴板".into()
        }
    );
    let calls = harness.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "write_clipboard");
    let args = &calls[0].1;
    assert!(
        args["image_ref"]
            .as_str()
            .is_some_and(|r| r.starts_with("rref_")),
        "绑参只带引用，不带图片字节: {args}"
    );
    assert_eq!(args.as_object().map(|map| map.len()), Some(1));
    assert_eq!(harness.refs(), 0, "能力返回后引用必须撤销");
}

/// 截图 overlay 的「暂存到工作台」（0.31.15）：合成好的 PNG 字节直接进执行器。
/// 引用只授 `DecodeImage`，绑参只带引用，能力返回后撤销——与右键菜单里
/// 同一条目的句柄路径是同一段，不另立一套。
#[tokio::test]
async fn screenshot_bytes_stage_through_the_same_catalog_entry() {
    let harness =
        Harness::new(vec![("stage_quick_panel_image", ResourceUse::DecodeImage, done)]).await;
    let outcome = harness
        .run_bytes("image.stage_quick_panel", png_bytes(2, 2), "截图.png")
        .await
        .unwrap();
    assert_eq!(
        outcome,
        ContentActionOutcome::Done {
            message: "已暂存到工作台".into()
        }
    );
    let calls = harness.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "stage_quick_panel_image");
    let args = &calls[0].1;
    assert!(
        args["image_ref"].as_str().is_some_and(|r| r.starts_with("rref_")),
        "绑参只带引用，不带图片字节: {args}"
    );
    assert_eq!(args.as_object().map(|map| map.len()), Some(1));
    assert_eq!(harness.refs(), 0, "能力返回后引用必须撤销");
}

/// “问 AI”：附件引用签给 `chat_prefill`、带展示名，执行后留给对话窗采纳。
#[tokio::test]
async fn ask_ai_ref_survives_for_the_chat_window() {
    let harness = Harness::new(vec![("open_chat", ResourceUse::VisionImage, done)]).await;
    *harness.content.panel_png.lock().unwrap() = Some(png_bytes(2, 2));
    let resolved = resolve(
        &harness.content,
        &ContentSource::PanelImage { id: 7, version: 3 },
    )
    .await
    .unwrap();
    harness
        .run("image.ask_ai", &resolved, &AI_ON, None)
        .await
        .unwrap();

    let calls = harness.calls();
    let reference = calls[0].1["attachments"][0]["ref"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        calls[0].1,
        json!({
            "prefill": "",
            "attachments": [{"kind": "image", "ref": reference, "display": "工作台图片-7.png"}],
        })
    );
    assert_eq!(harness.refs(), 1, "附件引用不在本次执行后撤销");
    assert_eq!(harness.store.list_by_owner("chat_prefill").len(), 1);
    assert!(harness.store.list_by_owner("content_action").is_empty());
}

/// 草稿交接不上（对话窗打不开）：附件引用随这次失败的执行撤销，不在资源库里留
/// 到 TTL——图片、文本文件与音频附件一样。守卫只在交接成功后才解除。
#[tokio::test]
async fn ask_ai_refs_are_revoked_when_the_chat_window_cannot_open() {
    let harness = Harness::new(vec![("open_chat", ResourceUse::VisionImage, done)]).await;
    harness.fail_chat(true);

    *harness.content.panel_png.lock().unwrap() = Some(png_bytes(2, 2));
    let image = resolve(
        &harness.content,
        &ContentSource::PanelImage { id: 7, version: 3 },
    )
    .await
    .unwrap();
    let error = harness
        .run("image.ask_ai", &image, &AI_ON, None)
        .await
        .err()
        .expect("对话窗打不开应报错");
    assert_eq!(error.code, "internal_error");
    assert_eq!(harness.refs(), 0, "图片附件引用随失败的执行撤销");
    assert!(harness.store.list_by_owner("chat_prefill").is_empty());

    let dir = TempDir::new("ask-ai-revoked");
    let notes = dir.write("notes.md", "# 标题\n正文".as_bytes());
    harness.content.save_files("f1", &[&notes]).await;
    let file = resolve_entry(&harness.content, ClipboardEntryKind::File, "f1")
        .await
        .unwrap();
    assert_eq!(
        harness
            .run("file.ask_ai", &file, &AI_ON, None)
            .await
            .err()
            .expect("对话窗打不开应报错")
            .code,
        "internal_error"
    );
    assert_eq!(harness.local_refs(), 0, "文本附件引用随失败的执行撤销");

    let wav = dir.write("note.wav", &wav_bytes());
    harness.content.save_files("f2", &[&wav]).await;
    let audio = resolve_entry(&harness.content, ClipboardEntryKind::File, "f2")
        .await
        .unwrap();
    assert_eq!(
        harness
            .run("audio.ask_ai", &audio, &STT_ON, None)
            .await
            .err()
            .expect("对话窗打不开应报错")
            .code,
        "internal_error"
    );
    assert_eq!(harness.local_refs(), 0, "音频附件引用随失败的执行撤销");
    assert!(harness.store.list_by_owner("chat_prefill").is_empty());
}

/// 图片文件继承图片动作：执行时才读文件并转成 PNG 引用，展示名用文件名。
#[tokio::test]
async fn image_files_inherit_image_actions_and_read_on_demand() {
    let harness = Harness::new(vec![("pin_image", ResourceUse::PinImage, done)]).await;
    let dir = TempDir::new("image-file");
    let photo = dir.write("photo.png", &png_bytes(5, 3));
    harness.content.save_files("f1", &[&photo]).await;
    *harness.content.sniff.lock().unwrap() = Some(HeaderSniff::Static);
    let resolved = resolve_entry(&harness.content, ClipboardEntryKind::File, "f1")
        .await
        .unwrap();
    assert_eq!(resolved.kind(), ContentKind::File(FileType::Image));

    assert_eq!(
        harness
            .run(
                "image.pin",
                &resolved,
                &PreconditionSnapshot::default(),
                None
            )
            .await
            .unwrap(),
        ContentActionOutcome::Handoff
    );
    let calls = harness.calls();
    assert_eq!(calls[0].0, "pin_image");
    assert!(
        calls[0].1["image_ref"]
            .as_str()
            .is_some_and(|r| r.starts_with("rref_"))
    );
    assert_eq!(harness.refs(), 0);

    // 读不出图片内容（文件已被替换成文本）：执行时如实报告，不调能力。
    std::fs::write(&photo, b"plain text bytes").unwrap();
    let error = harness
        .run(
            "image.pin",
            &resolved,
            &PreconditionSnapshot::default(),
            None,
        )
        .await
        .err()
        .expect("非图片内容应失败");
    assert_eq!(error.detail.unwrap()["reason"], "not_image");
    assert_eq!(harness.calls().len(), 1);
}

/// “复制”：交出完整原文（不 trim），调用面让位；不签任何引用。
#[tokio::test]
async fn text_copy_hands_off_with_the_full_text() {
    let harness = Harness::new(vec![("write_clipboard", ResourceUse::DecodeImage, done)]).await;
    harness.content.save_text("t1", "  hello  ").await;
    let resolved = resolve_entry(&harness.content, ClipboardEntryKind::Text, "t1")
        .await
        .unwrap();
    assert_eq!(
        harness
            .run(
                "text.copy",
                &resolved,
                &PreconditionSnapshot::default(),
                None
            )
            .await
            .unwrap(),
        ContentActionOutcome::Handoff
    );
    assert_eq!(
        harness.calls(),
        vec![("write_clipboard".to_string(), json!({"text": "  hello  "}))]
    );
    assert_eq!(harness.refs(), 0);
}

/// 复制路径 / 复制文件：整组路径作为一元列表绑参；复制路径完成即轻提示。
#[tokio::test]
async fn copy_paths_and_copy_file_bind_the_whole_path_list() {
    let harness = Harness::new(vec![
        ("copy_clipboard_file_paths", ResourceUse::DecodeImage, done),
        ("copy_clipboard_files", ResourceUse::DecodeImage, done),
    ])
    .await;
    let resolved = super::resolve::Resolved::synthetic(
        ContentKind::Files,
        Material::Paths(vec![r"C:\a.txt".into(), r"C:\b.txt".into()]),
    );
    assert_eq!(
        harness
            .run(
                "file.copy_paths",
                &resolved,
                &PreconditionSnapshot::default(),
                None
            )
            .await
            .unwrap(),
        ContentActionOutcome::Done {
            message: "已复制路径".into()
        }
    );
    assert_eq!(
        harness
            .run(
                "file.copy",
                &resolved,
                &PreconditionSnapshot::default(),
                None
            )
            .await
            .unwrap(),
        ContentActionOutcome::Handoff
    );
    let paths = json!({"paths": [r"C:\a.txt", r"C:\b.txt"]});
    assert_eq!(
        harness.calls(),
        vec![
            ("copy_clipboard_file_paths".to_string(), paths.clone()),
            ("copy_clipboard_files".to_string(), paths),
        ]
    );
}

/// 翻译：结果按整段正文投影（译文形如 JSON 也不拆字段），出处记目标能力。
#[tokio::test]
async fn translate_projects_the_whole_text_result() {
    fn translated() -> CapabilityResult {
        plain_text("{\"note\": \"你好\"}")
    }
    let harness = Harness::new(vec![(
        "builtin_translate_translate",
        ResourceUse::DecodeImage,
        translated,
    )])
    .await;
    harness.content.save_text("t1", "hello").await;
    let resolved = resolve_entry(&harness.content, ClipboardEntryKind::Text, "t1")
        .await
        .unwrap();
    assert_eq!(
        harness
            .run("text.translate", &resolved, &AI_ON, None)
            .await
            .unwrap(),
        ContentActionOutcome::Text {
            text: "{\"note\": \"你好\"}".into(),
            message: "已翻译并复制".into(),
            hint: None,
            edit_source: SourceDescriptor::CapabilityResult {
                capability_id: "builtin_translate_translate".into(),
            },
        }
    );
    assert_eq!(harness.calls()[0].1, json!({"text": "hello"}));
}

/// 文本文件的“问 AI”：按聊天附件签发文本引用，留给对话窗采纳。
#[tokio::test]
async fn file_ask_ai_keeps_a_text_attachment_for_the_chat_window() {
    let harness = Harness::new(vec![("open_chat", ResourceUse::AttachmentText, done)]).await;
    let dir = TempDir::new("file-ask-ai");
    let notes = dir.write("notes.md", "# 标题\n正文".as_bytes());
    harness.content.save_files("f1", &[&notes]).await;
    let resolved = resolve_entry(&harness.content, ClipboardEntryKind::File, "f1")
        .await
        .unwrap();
    assert_eq!(resolved.kind(), ContentKind::File(FileType::Text));
    assert_eq!(
        harness
            .run("file.ask_ai", &resolved, &AI_ON, None)
            .await
            .unwrap(),
        ContentActionOutcome::Handoff
    );
    let calls = harness.calls();
    let reference = calls[0].1["attachments"][0]["ref"].as_str().unwrap();
    assert!(reference.starts_with("rref_"), "{}", calls[0].1);
    assert_eq!(
        calls[0].1,
        json!({
            "prefill": "",
            "attachments": [{"kind": "text_file", "ref": reference, "display": "notes.md"}],
        })
    );
    assert_eq!(harness.store.list_by_owner("chat_prefill").len(), 1);
    assert_eq!(
        harness.store.stats().local_entries,
        1,
        "文本附件是本地文件引用"
    );

    // 不是文本内容（含 NUL）：列菜单时的前检就判为不可附加，条目只出通用文件
    // 动作；硬要点“问 AI”被种类闸拦下，不再等到签发时才失败。
    let binary = dir.write("data.md", b"\x00\x01binary");
    let resolved = resolve(
        &harness.content,
        &ContentSource::Path {
            path: binary.clone(),
        },
    )
    .await
    .unwrap();
    assert_eq!(resolved.kind(), ContentKind::File(FileType::Other));
    let error = harness
        .run("file.ask_ai", &resolved, &AI_ON, None)
        .await
        .err()
        .expect("二进制内容不能按文本附加");
    assert_eq!(error.code, "action_unavailable");
    assert_eq!(error.detail.unwrap()["reason"], "kind_mismatch");
    assert_eq!(harness.calls().len(), 1);
}

/// 文本附件前检（0.31.5）：只凭扩展名出“问 AI”会让点击注定失败——超限、含 NUL、
/// 非 UTF-8 的文件在列菜单时就判为不可附加，只出通用文件动作。判定与聊天附件
/// 签发是同一个函数（`check_text_attachment`），正常文本照常。
#[tokio::test]
async fn text_files_resolve_by_the_attachment_precheck() {
    let dir = TempDir::new("text-precheck");
    let notes = dir.write("notes.md", "# 标题\n正文".as_bytes());
    let binary = dir.write("data.csv", b"id,name\n1,\x00\x01");
    // “你好”的 GBK 编码：不是 UTF-8。
    let gbk = dir.write("gbk.txt", &[0xC4, 0xE3, 0xBA, 0xC3]);
    let oversized = dir.write("big.log", &vec![b'a'; 256 * 1024 + 1]);
    let at_limit = dir.write("edge.log", &vec![b'a'; 256 * 1024]);
    let empty = dir.write("empty.ini", b"");
    let gone = dir.write("gone.txt", b"x");
    std::fs::remove_file(&gone).unwrap();
    let store = FakeStore::new().await;
    for (id, path) in [
        ("notes", &notes),
        ("binary", &binary),
        ("gbk", &gbk),
        ("big", &oversized),
        ("edge", &at_limit),
        ("empty", &empty),
        ("gone", &gone),
    ] {
        store.save_files(id, &[path]).await;
    }

    for id in ["binary", "gbk", "big", "gone"] {
        let resolved = resolve_entry(&store, ClipboardEntryKind::File, id)
            .await
            .unwrap();
        assert_eq!(
            resolved.kind(),
            ContentKind::File(FileType::Other),
            "{id}: 不可附加的文件不出“问 AI”"
        );
    }
    for id in ["notes", "edge", "empty"] {
        let resolved = resolve_entry(&store, ClipboardEntryKind::File, id)
            .await
            .unwrap();
        assert_eq!(resolved.kind(), ContentKind::File(FileType::Text), "{id}");
    }

    // 前检结论到种类的映射：瞬时忙 / 超时回退扩展名，真实性留给签发时重检。
    for (probe, expected) in [
        (HeaderSniff::Text, FileType::Text),
        (HeaderSniff::NotReadable, FileType::Other),
        (HeaderSniff::Unknown, FileType::Text),
    ] {
        let forcing = FakeStore::new().await.forcing_text(probe);
        forcing.save_files("f1", &[r"C:\notes\a.md"]).await;
        let resolved = resolve_entry(&forcing, ClipboardEntryKind::File, "f1")
            .await
            .unwrap();
        assert_eq!(resolved.kind(), ContentKind::File(expected), "{probe:?}");
    }
}

/// `text.edit`：带条目出处打开编辑器；主窗让位由执行器统一负责，原因码是动作 id。
#[tokio::test]
async fn edit_opens_the_editor_with_the_entry_source() {
    let harness = Harness::new(vec![]).await;
    harness.content.save_text("t1", "hello").await;
    let resolved = resolve_entry(&harness.content, ClipboardEntryKind::Text, "t1")
        .await
        .unwrap();
    let editor = RecordingEditor::new(None);
    assert_eq!(
        harness
            .run(
                "text.edit",
                &resolved,
                &PreconditionSnapshot::default(),
                as_editor(&editor)
            )
            .await
            .unwrap(),
        ContentActionOutcome::Handoff
    );
    let requests = editor.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].body, "hello");
    assert_eq!(requests[0].title.as_deref(), Some("编辑剪贴板内容"));
    assert_eq!(
        requests[0].source,
        SourceDescriptor::ClipboardItem {
            item_ref: Some("t1".into())
        }
    );
    assert_eq!(harness.hides(), vec!["text.edit".to_string()]);
    assert_eq!(harness.shows(), 0);
    assert_eq!(harness.refs(), 0);
}

/// 启动失败（如已有异源编辑任务）：恢复主窗，结构化错误码原样透出。
#[tokio::test]
async fn edit_failure_restores_the_main_window_and_keeps_the_error_code() {
    let harness = Harness::new(vec![]).await;
    let resolved = super::resolve::Resolved::synthetic(
        ContentKind::Text(TextForm::Plain),
        Material::Text("hello".into()),
    );
    let editor = RecordingEditor::new(Some(CommandError::new(
        "editor_busy",
        "已有编辑任务进行中",
        false,
    )));
    let error = harness
        .run(
            "text.edit",
            &resolved,
            &PreconditionSnapshot::default(),
            as_editor(&editor),
        )
        .await
        .err()
        .expect("启动失败应报错");
    assert_eq!(error.code, "editor_busy");
    assert_eq!(harness.shows(), 1, "失败后恢复主窗");
    assert_eq!(error.detail.unwrap()["restored_main_revision"], 2);
}

/// 没有编辑器服务的运行时：按目标不可用处理，不动主窗。
#[tokio::test]
async fn edit_without_an_editor_service_is_unavailable() {
    let harness = Harness::new(vec![]).await;
    let resolved = super::resolve::Resolved::synthetic(
        ContentKind::Text(TextForm::Plain),
        Material::Text("hello".into()),
    );
    let error = harness
        .run(
            "text.edit",
            &resolved,
            &PreconditionSnapshot::default(),
            None,
        )
        .await
        .err()
        .expect("无编辑器服务应报错");
    assert_eq!(error.code, "action_unavailable");
    assert_eq!(error.detail.unwrap()["reason"], "capability_unavailable");
    assert!(harness.hides().is_empty());
}

/// 主窗让位只有一处控制（0.31.5）：从主窗发起的让位动作由执行器先隐藏主窗，能力
/// 自带的隐藏不重复执行；对话窗打不开时恢复主窗，错误留在主窗提示。
#[tokio::test]
async fn handoff_from_the_main_window_hides_once_and_restores_on_failure() {
    let harness = Harness::new(vec![
        ("open_chat", ResourceUse::AttachmentText, done),
        ("write_clipboard", ResourceUse::DecodeImage, done),
    ])
    .await;
    harness.content.save_text("t1", "hello").await;
    let text = resolve_entry(&harness.content, ClipboardEntryKind::Text, "t1")
        .await
        .unwrap();

    harness
        .run("text.ask_ai", &text, &AI_ON, None)
        .await
        .unwrap();
    assert_eq!(
        harness.hides(),
        vec!["text.ask_ai".to_string()],
        "执行器让位在前，能力自己的 open_chat 隐藏不重复"
    );
    assert_eq!(harness.shows(), 0, "交接成功不恢复");

    // 非让位结果的动作不动主窗。
    harness
        .run("text.copy", &text, &PreconditionSnapshot::default(), None)
        .await
        .unwrap();
    assert_eq!(harness.hides().len(), 2, "“复制”同样让位");
    let error = harness
        .run("text.open_url", &text, &PreconditionSnapshot::default(), None)
        .await
        .err()
        .expect("普通文本不是链接");
    assert_eq!(error.detail.unwrap()["reason"], "kind_mismatch");
    assert_eq!(harness.hides().len(), 2, "复核不过不让位");

    // 对话窗打不开：恢复主窗，错误留给调用面。
    harness.fail_chat(true);
    let error = harness
        .run("text.ask_ai", &text, &AI_ON, None)
        .await
        .err()
        .expect("对话窗打不开应报错");
    assert_eq!(error.code, "internal_error");
    assert_eq!(harness.hides().len(), 3);
    assert_eq!(harness.shows(), 1, "失败后恢复主窗");
}

/// 从快捷面板、贴图窗口发起：主窗不是发起方，能力自带的隐藏请求一律不动主窗；
/// 开窗失败时主窗本来就没隐藏，也不多余地显示它。
#[tokio::test]
async fn handoff_from_other_surfaces_leaves_the_main_window_alone() {
    let harness = Harness::new(vec![("open_chat", ResourceUse::AttachmentText, done)]).await;
    harness.content.save_text("t1", "hello").await;
    let text = resolve_entry(&harness.content, ClipboardEntryKind::Text, "t1")
        .await
        .unwrap();

    harness
        .run_on(
            "text.ask_ai",
            &text,
            ContentSurface::QuickPanel,
            &AI_ON,
            None,
            Some(&harness.pins),
        )
        .await
        .unwrap();
    assert!(
        harness.hides().is_empty(),
        "快捷面板发起，能力自己请求隐藏主窗也不该生效"
    );

    harness.fail_chat(true);
    let error = harness
        .run_on(
            "text.ask_ai",
            &text,
            ContentSurface::QuickPanel,
            &AI_ON,
            None,
            Some(&harness.pins),
        )
        .await
        .err()
        .expect("对话窗打不开应报错");
    assert_eq!(error.code, "internal_error");
    assert!(harness.hides().is_empty());
    assert_eq!(harness.shows(), 0, "没隐藏过主窗，失败时无从恢复");
}

/// 执行前复核：目标被用户禁用 → 结构化不可用错误，不调能力、不留引用。
#[tokio::test]
async fn recheck_reports_unavailable_without_touching_the_capability() {
    let harness = Harness::new(vec![("write_clipboard", ResourceUse::DecodeImage, done)]).await;
    harness.content.save_image("img1", &png_bytes(2, 2)).await;
    let resolved = resolve_entry(&harness.content, ClipboardEntryKind::Image, "img1")
        .await
        .unwrap();
    let snapshot = PreconditionSnapshot {
        disabled_builtin_actions: vec!["write_clipboard".into()],
        ..Default::default()
    };
    let error = harness
        .run("image.save_to_clipboard", &resolved, &snapshot, None)
        .await
        .err()
        .expect("禁用后应报不可用");

    assert_eq!(error.code, "action_unavailable");
    assert_eq!(error.message, "保存到剪贴板当前不可用");
    assert_eq!(
        error.detail,
        Some(json!({ "reason": "disabled_by_user", "action": "image.save_to_clipboard" }))
    );
    assert!(harness.calls().is_empty());
    assert_eq!(harness.refs(), 0);
}

/// 识别文字：结果投影为 `Text`（正文 + 提示），引用用 `OcrImage` 打开并在结束后撤销。
#[tokio::test]
async fn ocr_result_is_projected_to_text_and_its_ref_revoked() {
    let harness = Harness::new(vec![("ocr_image", ResourceUse::OcrImage, ocr_text)]).await;
    harness.content.save_image("img1", &png_bytes(2, 2)).await;
    let resolved = resolve_entry(&harness.content, ClipboardEntryKind::Image, "img1")
        .await
        .unwrap();
    let outcome = harness
        .run(
            "image.ocr",
            &resolved,
            &PreconditionSnapshot::default(),
            None,
        )
        .await
        .unwrap();

    assert_eq!(
        outcome,
        ContentActionOutcome::Text {
            text: "识别出的文字".into(),
            message: "已识别文字并复制".into(),
            hint: None,
            edit_source: SourceDescriptor::CapabilityResult {
                capability_id: "ocr_image".into(),
            },
        }
    );
    assert_eq!(harness.refs(), 0);
}

/// 列表与执行同源：目标未注册的动作不出现；打开类动作行带目标摘要。
#[tokio::test]
async fn listing_shares_the_gates_with_the_recheck() {
    let harness = Harness::new(vec![("open_url", ResourceUse::DecodeImage, done)]).await;
    harness
        .content
        .save_text("url", "https://example.com/page")
        .await;
    let resolved = resolve_entry(&harness.content, ClipboardEntryKind::Text, "url")
        .await
        .unwrap();
    let evaluator = Evaluator {
        registry: &harness.registry,
        chords: &harness.chords,
        plugins: &[],
        plugin_settings: None,
    };
    let listed = evaluator.list(&resolved, ContentSurface::Main, &AI_ON, "en");
    // “编辑”是 Interaction 启动型：不查能力注册表，编辑器服务由执行器启动时复核。
    assert_eq!(
        listed.iter().map(|action| action.id.clone()).collect::<Vec<_>>(),
        vec!["text.open_url", "text.edit"],
        "目标能力未注册的动作不出现"
    );
    assert_eq!(listed[0].title, "Open URL");
    assert_eq!(
        listed[0].target.as_deref(),
        Some("https://example.com/page")
    );
    assert_eq!(listed[1].target, None, "只有打开类动作附目标摘要");

    let mut snapshot = AI_ON.clone();
    snapshot.disabled_builtin_actions = vec!["open_url".into()];
    let remaining: Vec<_> = evaluator
        .list(&resolved, ContentSurface::Main, &snapshot, "en")
        .into_iter()
        .map(|action| action.id)
        .collect();
    assert_eq!(remaining, vec!["text.edit"], "禁用的目标能力从列表消失");
    let error = evaluator
        .check(
            find_action("text.open_url").unwrap(),
            &resolved,
            ContentSurface::Main,
            &snapshot,
            "en",
        )
        .unwrap_err();
    assert_eq!(error.detail.unwrap()["reason"], "disabled_by_user");
}

/// 调用窗口标签只在一次执行的作用域内可见。
#[tokio::test]
async fn caller_window_is_scoped_to_a_single_run() {
    assert!(CALLER_WINDOW.try_with(Clone::clone).is_err());
    let seen = CALLER_WINDOW
        .scope("quick-panel".to_string(), async {
            CALLER_WINDOW.try_with(Clone::clone)
        })
        .await;
    assert_eq!(seen.unwrap(), "quick-panel");
    assert!(CALLER_WINDOW.try_with(Clone::clone).is_err());
}

// ── 音频（0.31.2）────────────────────────────────────────────────────────────

/// 音频条目按引用签发的校验前检：文件还在才继承音频动作；已删、不是常规文件的
/// 路径过不了签发校验，不按音频判定。
#[tokio::test]
async fn audio_entries_resolve_by_the_issuance_precheck() {
    let dir = TempDir::new("audio-resolve");
    let wav = dir.write("note.wav", &wav_bytes());
    let gone = dir.write("gone.wav", &wav_bytes());
    std::fs::remove_file(&gone).unwrap();
    let store = FakeStore::new().await;
    store.save_files("note", &[&wav]).await;
    store.save_files("gone", &[&gone]).await;
    store.save_files("dir", &[&dir.0.to_string_lossy()]).await;
    store.save_files("mp3", &[r"C:\music\song.mp3"]).await;

    let note = resolve_entry(&store, ClipboardEntryKind::File, "note")
        .await
        .unwrap();
    assert_eq!(note.kind(), ContentKind::File(FileType::Audio));
    assert_eq!(note.target(), Some(wav.as_str()));

    for id in ["gone", "dir"] {
        let unreadable = resolve_entry(&store, ClipboardEntryKind::File, id)
            .await
            .unwrap();
        assert_eq!(
            unreadable.kind(),
            ContentKind::File(FileType::Other),
            "{id}: 文件已删或是目录，不给转写与发送到 AI 聊天"
        );
    }

    // 压缩音频不在转写链路里：按扩展名就是“其他”，不做前检。
    let forcing = FakeStore::new().await.forcing_audio(HeaderSniff::Audio);
    forcing.save_files("mp3", &[r"C:\music\song.mp3"]).await;
    let mp3 = resolve_entry(&forcing, ClipboardEntryKind::File, "mp3")
        .await
        .unwrap();
    assert_eq!(mp3.kind(), ContentKind::File(FileType::Other));
}

/// 列菜单时前检的三种结论：能签发 → 音频；过不了校验 → 其他（不给必然失败的
/// 动作）；通道忙 / 超时 → 回退扩展名，真实性留给执行时的签发重检。
#[tokio::test]
async fn audio_precheck_conclusions_map_onto_the_file_type() {
    for (probe, expected) in [
        (HeaderSniff::Audio, FileType::Audio),
        (HeaderSniff::NotReadable, FileType::Other),
        (HeaderSniff::Unknown, FileType::Audio),
    ] {
        let store = FakeStore::new().await.forcing_audio(probe);
        store.save_files("f1", &[r"C:\recordings\note.wav"]).await;
        let resolved = resolve_entry(&store, ClipboardEntryKind::File, "f1")
            .await
            .unwrap();
        assert_eq!(resolved.kind(), ContentKind::File(expected), "{probe:?}");
    }
}

/// 不支持的扩展名不出转写：MP3 等压缩音频不在转写链路里，即便 STT 齐备、目标
/// 能力已注册，菜单里也没有转写——同一份目录下只有 WAV 出。
#[tokio::test]
async fn unsupported_audio_extensions_list_no_audio_actions() {
    let harness = Harness::new(vec![(
        "transcribe_audio",
        ResourceUse::TranscribeAudio,
        transcribed,
    )])
    .await;
    *harness.content.audio_probe.lock().unwrap() = Some(HeaderSniff::Audio);
    harness.content.save_files("mp3", &[r"C:\music\song.mp3"]).await;
    harness
        .content
        .save_files("flac", &[r"C:\music\album.FLAC"])
        .await;
    harness
        .content
        .save_files("wav", &[r"C:\recordings\note.wav"])
        .await;
    let evaluator = Evaluator {
        registry: &harness.registry,
        chords: &harness.chords,
        plugins: &[],
        plugin_settings: None,
    };
    let mut listed: Vec<Vec<String>> = Vec::new();
    for id in ["mp3", "flac", "wav"] {
        let resolved = resolve_entry(&harness.content, ClipboardEntryKind::File, id)
            .await
            .unwrap();
        listed.push(
            evaluator
                .list(&resolved, ContentSurface::Main, &STT_ON, "zh")
                .into_iter()
                .map(|action| action.id)
                .collect(),
        );
    }
    // 运行时只注册了转写能力：MP3 / FLAC 条目什么都不出，WAV 条目出转写。
    assert_eq!(listed, [vec![], vec![], vec!["audio.transcribe"]]);
}

/// WAV 头前检（0.31.5）：只认扩展名不够——改了扩展名的非 WAV、转写解码器不认的
/// 采样格式（μ-law 压缩）都不按音频判定，菜单不出注定失败的转写；头部校验与
/// 执行时的完整解码是同一份规则。
#[tokio::test]
async fn audio_precheck_reads_the_wav_head_with_the_decoder_rules() {
    let dir = TempDir::new("audio-head");
    let renamed = dir.write("renamed.wav", b"ID3\x03\x00\x00\x00\x00\x00\x00rest-of-mp3");
    // 合法 WAV 的 format tag（偏移 20）改成 μ-law（0x0007）。
    let mut mulaw = wav_bytes();
    mulaw[20..22].copy_from_slice(&0x0007u16.to_le_bytes());
    let compressed = dir.write("mulaw.wav", &mulaw);
    let note = dir.write("note.wav", &wav_bytes());
    let store = FakeStore::new().await;
    store.save_files("renamed", &[&renamed]).await;
    store.save_files("mulaw", &[&compressed]).await;
    store.save_files("note", &[&note]).await;

    for id in ["renamed", "mulaw"] {
        let resolved = resolve_entry(&store, ClipboardEntryKind::File, id)
            .await
            .unwrap();
        assert_eq!(
            resolved.kind(),
            ContentKind::File(FileType::Other),
            "{id}: 不是转写链路能解的 WAV"
        );
    }
    let ok = resolve_entry(&store, ClipboardEntryKind::File, "note")
        .await
        .unwrap();
    assert_eq!(ok.kind(), ContentKind::File(FileType::Audio));
}

/// 头部合法但时长或样本数超预算：前检同样判定不可转写，与解码后的校验同一个
/// 判定；文件头里还没走到 fmt / data 时不下结论。
#[test]
fn wav_head_precheck_shares_the_decode_budgets() {
    use crate::app::audio_transcription_service::{TranscriptionConfig, wav_head_transcribable};
    let config = TranscriptionConfig {
        sample_budget: 50_000_000,
        max_duration_secs: 0.5,
    };
    let short = wav_bytes();
    assert_eq!(
        wav_head_transcribable(&short, short.len(), &config),
        Some(true)
    );
    let long = crate::domain::stt::wav::pcm_to_wav(&vec![0.0f32; 16000], 16000, 1);
    assert_eq!(
        wav_head_transcribable(&long, long.len(), &config),
        Some(false),
        "1 秒超过 0.5 秒的时长预算"
    );
    let tight = TranscriptionConfig {
        sample_budget: 100,
        ..config
    };
    assert_eq!(
        wav_head_transcribable(&short, short.len(), &tight),
        Some(false),
        "样本数超过预算"
    );
    assert_eq!(
        wav_head_transcribable(&short[..30], short.len(), &config),
        None,
        "开头一段把 fmt 截断：判断不了"
    );
}

/// `transcribe_audio` 的返回形态：单项 Items，正文在 `data.text`。
fn transcribed() -> CapabilityResult {
    CapabilityResult::Items {
        items: vec![crate::domain::capability::ItemResult {
            data: json!({
                "text": "转写出的第一句。\n第二句。",
                "duration_ms": 1800,
                "engine_id": "funasr",
                "no_speech": false,
            }),
            desc: None,
            actions: Vec::new(),
        }],
    }
}

async fn audio_entry(harness: &Harness, dir: &TempDir) -> super::resolve::Resolved {
    let wav = dir.write("note.wav", &wav_bytes());
    harness.content.save_files("f1", &[&wav]).await;
    let resolved = resolve_entry(&harness.content, ClipboardEntryKind::File, "f1")
        .await
        .unwrap();
    assert_eq!(resolved.kind(), ContentKind::File(FileType::Audio));
    resolved
}

/// “转写为文字”：先确保引擎就绪，再签发一次性本地文件引用调 `transcribe_audio`；
/// 结果投影为文本，引用只授 `TranscribeAudio`、用后即失效。
#[tokio::test]
async fn transcribe_primes_the_engine_then_consumes_a_one_shot_ref() {
    let harness = Harness::new(vec![(
        "transcribe_audio",
        ResourceUse::TranscribeAudio,
        transcribed,
    )])
    .await;
    let dir = TempDir::new("audio-transcribe");
    let resolved = audio_entry(&harness, &dir).await;

    assert_eq!(
        harness
            .run("audio.transcribe", &resolved, &STT_ON, None)
            .await
            .unwrap(),
        ContentActionOutcome::Text {
            text: "转写出的第一句。\n第二句。".into(),
            message: "已转写并复制".into(),
            hint: None,
            edit_source: SourceDescriptor::CapabilityResult {
                capability_id: "transcribe_audio".into(),
            },
        }
    );

    // 先就绪、后调用；绑参只带引用，不带路径。
    assert_eq!(harness.primed(), vec![("ensure", 0)]);
    let calls = harness.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "transcribe_audio");
    let reference = calls[0].1["audio_ref"].as_str().unwrap().to_string();
    assert!(reference.starts_with("rref_"), "{}", calls[0].1);
    assert_eq!(calls[0].1.as_object().map(|map| map.len()), Some(1));
    // 本地文件腿的一次性授权：转写已消费，执行后不残留。
    assert_eq!(harness.local_refs(), 0);
    assert!(harness.store.list_by_owner("content_action").is_empty());
    assert!(
        harness
            .store
            .open(&ResourceRef::from_token(reference), ResourceUse::TranscribeAudio)
            .is_err(),
        "一次性引用用后不能再次打开"
    );
}

/// 能力没走到消费就失败：守卫照样撤销一次性引用，不留到 TTL。
#[tokio::test]
async fn unconsumed_transcribe_ref_is_revoked_when_the_capability_fails() {
    let harness = Harness::with_capabilities(vec![Arc::new(RefusingCapability {
        id: "transcribe_audio",
        error: CapabilityError::Internal {
            detail: "boom".into(),
        },
    })])
    .await;
    let dir = TempDir::new("audio-refuse");
    let resolved = audio_entry(&harness, &dir).await;

    let error = harness
        .run("audio.transcribe", &resolved, &STT_ON, None)
        .await
        .err()
        .expect("能力失败应报错");
    assert_eq!(error.code, "internal_error");
    assert_eq!(harness.primed(), vec![("ensure", 0)]);
    assert_eq!(harness.local_refs(), 0);
}

/// 引擎起不来（模型未安装、启动失败等）：不签引用、不调能力，原因原样透出。
#[tokio::test]
async fn transcribe_stops_when_the_engine_cannot_be_ready() {
    let harness = Harness::new(vec![(
        "transcribe_audio",
        ResourceUse::TranscribeAudio,
        transcribed,
    )])
    .await;
    let dir = TempDir::new("audio-engine");
    let resolved = audio_entry(&harness, &dir).await;
    *harness.primer.error.lock().unwrap() = Some(CommandError::new(
        "model_not_available",
        "所选语音模型未安装，请先在设置页的引擎页下载",
        false,
    ));

    let error = harness
        .run("audio.transcribe", &resolved, &STT_ON, None)
        .await
        .err()
        .expect("引擎未就绪应报错");
    assert_eq!(error.code, "model_not_available");
    assert_eq!(harness.primed(), vec![("ensure", 0)]);
    assert!(harness.calls().is_empty(), "引擎没就绪就不调转写能力");
    assert_eq!(harness.local_refs(), 0);
}

/// “发送到 AI 聊天”：音频附件引用留给对话窗采纳（Reusable、带 TTL、只授转写
/// 用途），引擎只后台预热——转写发生在对话里，不在这里等。
#[tokio::test]
async fn audio_ask_ai_keeps_an_audio_attachment_and_only_prewarms() {
    let harness = Harness::new(vec![("open_chat", ResourceUse::TranscribeAudio, done)]).await;
    let dir = TempDir::new("audio-ask-ai");
    let resolved = audio_entry(&harness, &dir).await;

    assert_eq!(
        harness
            .run("audio.ask_ai", &resolved, &STT_ON, None)
            .await
            .unwrap(),
        ContentActionOutcome::Handoff
    );
    assert_eq!(harness.primed(), vec![("prewarm", 0)]);
    let calls = harness.calls();
    let reference = calls[0].1["attachments"][0]["ref"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        calls[0].1,
        json!({
            "prefill": "",
            "attachments": [{"kind": "audio", "ref": reference, "display": "note.wav"}],
        })
    );

    let kept = harness.store.list_by_owner("chat_prefill");
    assert_eq!(kept.len(), 1, "附件引用不在本次执行后撤销");
    assert_eq!(kept[0].uses, vec!["transcribe_audio".to_string()]);
    assert_eq!(kept[0].label.as_deref(), Some("note.wav"));
    assert!(
        kept[0].expires_in_seconds > 5 * 60,
        "带 TTL：对齐对话窗音频附件的 30 分钟，而不是本地腿默认的 5 分钟"
    );
    assert!(
        harness
            .store
            .open(&ResourceRef::from_token(reference.clone()), ResourceUse::PreviewAudio)
            .is_err(),
        "只授予转写用途"
    );
    for _ in 0..2 {
        harness
            .store
            .open(&ResourceRef::from_token(reference.clone()), ResourceUse::TranscribeAudio)
            .expect("Reusable：转写重试不烧引用");
    }
}

/// 执行前复核与列表同源：菜单打开后关掉 STT、切到云端或取消选择模型，迟到的
/// 点击被结构化错误拒绝，不启动引擎、不调能力。
#[tokio::test]
async fn audio_recheck_rejects_late_clicks_without_priming() {
    let harness = Harness::new(vec![(
        "transcribe_audio",
        ResourceUse::TranscribeAudio,
        transcribed,
    )])
    .await;
    let dir = TempDir::new("audio-recheck");
    let resolved = audio_entry(&harness, &dir).await;

    for (snapshot, reason) in [
        (
            PreconditionSnapshot {
                stt_enabled: false,
                ..STT_ON
            },
            "stt_disabled",
        ),
        (
            PreconditionSnapshot {
                local_stt_selected: false,
                ..STT_ON
            },
            "local_stt_not_selected",
        ),
    ] {
        let error = harness
            .run("audio.transcribe", &resolved, &snapshot, None)
            .await
            .err()
            .expect("不可用应报错");
        assert_eq!(error.code, "action_unavailable");
        assert_eq!(error.detail.unwrap()["reason"], reason);
    }
    assert!(harness.primed().is_empty());
    assert!(harness.calls().is_empty());
    assert_eq!(harness.local_refs(), 0);
}

/// 转写失败按稳定分类换成能据以行动的说明：错误码沿用服务侧分类——前端会给
/// `invalid_data` / `conflict` 这类通用码套固定前缀（“数据无效：”“内容已变更，
/// 请重试：”），对转写失败是错位的。没列到的分类保持通用投影。
#[tokio::test]
async fn transcribe_failures_are_explained_in_user_terms() {
    let dir = TempDir::new("audio-failures");
    let wav = dir.write("note.wav", &wav_bytes());
    let cases = vec![
        (
            CapabilityError::InvalidData {
                reason: "unsupported_audio_format".into(),
                detail: "not a valid RIFF/WAVE file".into(),
            },
            "unsupported_audio_format",
            "不是受支持的 WAV 音频",
            false,
        ),
        (
            CapabilityError::InvalidData {
                reason: "malformed_audio".into(),
                detail: "malformed WAV structure".into(),
            },
            "malformed_audio",
            "不是受支持的 WAV 音频",
            false,
        ),
        (
            CapabilityError::InvalidData {
                reason: "audio_budget_exceeded".into(),
                detail: "duration 1800.0s exceeds max 600s".into(),
            },
            "audio_budget_exceeded",
            "音频时长或大小超过上限",
            false,
        ),
        (
            CapabilityError::InvalidData {
                reason: "stale_audio_ref".into(),
                detail: "audio reference expired".into(),
            },
            "stale_audio_ref",
            "音频文件已变化或不可用，请重试",
            true,
        ),
        (
            CapabilityError::InvalidState {
                detail: "stt not configured".into(),
            },
            "stt_not_configured",
            "语音输入未配置本地模型",
            false,
        ),
        (
            CapabilityError::Backend {
                category: "stt_backend_unavailable".into(),
                message: "local STT engine not running".into(),
                detail: None,
                retryable: true,
            },
            "stt_backend_unavailable",
            "语音识别引擎未就绪，请稍后重试",
            true,
        ),
        (
            CapabilityError::Conflict {
                detail: "stt engine busy".into(),
            },
            "stt_busy",
            "语音识别引擎忙，请稍后重试",
            true,
        ),
    ];
    for (error, code, message, retryable) in cases {
        let harness = Harness::with_capabilities(vec![Arc::new(RefusingCapability {
            id: "transcribe_audio",
            error,
        })])
        .await;
        harness.content.save_files("f1", &[&wav]).await;
        let resolved = resolve_entry(&harness.content, ClipboardEntryKind::File, "f1")
            .await
            .unwrap();
        let projected = harness
            .run("audio.transcribe", &resolved, &STT_ON, None)
            .await
            .err()
            .expect("转写失败应报错");
        assert_eq!(projected.code, code);
        assert_eq!(projected.retryable, retryable);
        assert_eq!(projected.detail.unwrap()["category"], code);
        assert!(
            projected.message.contains(message),
            "{} 应包含 {message:?}",
            projected.message
        );
        assert_eq!(harness.local_refs(), 0);
    }

    // 没列到的分类保持通用投影：结构化字段原样保留。
    let novel = CapabilityError::InvalidData {
        reason: "something_new".into(),
        detail: "raw detail".into(),
    };
    let generic: CommandError = novel.clone().into();
    let harness = Harness::with_capabilities(vec![Arc::new(RefusingCapability {
        id: "transcribe_audio",
        error: novel,
    })])
    .await;
    harness.content.save_files("f1", &[&wav]).await;
    let resolved = resolve_entry(&harness.content, ClipboardEntryKind::File, "f1")
        .await
        .unwrap();
    assert_eq!(
        harness
            .run("audio.transcribe", &resolved, &STT_ON, None)
            .await
            .err()
            .unwrap(),
        generic
    );
}

// ── 图片编辑、贴图窗口与翻译贴图（0.31.3 / 0.31.8）───────────────────────────

/// `pin.edit`：贴图窗口的“编辑图片”带着原窗口的会话代次与图片版本打开编辑器，
/// 确认时才认得出原窗口还是不是那一张。不签引用、不调能力。它只属于贴图窗口：
/// 别的 surface 上迟到的点击被拒绝。
#[tokio::test]
async fn pin_edit_opens_the_editor_bound_to_the_pin_window() {
    let harness = Harness::new(vec![]).await;
    let png = png_bytes(3, 2);
    harness.content.show_pin(PIN_SESSION, 4, png.clone());
    let resolved = resolve(&harness.content, &pin_source(4))
        .await
        .unwrap();
    let snapshot = PreconditionSnapshot::default();

    assert_eq!(
        harness
            .run_on(
                "pin.edit",
                &resolved,
                ContentSurface::Pin,
                &snapshot,
                None,
                Some(&harness.pins),
            )
            .await
            .unwrap(),
        ContentActionOutcome::Handoff
    );
    assert_eq!(
        harness.opened_editors(),
        vec![(
            pin_target(PIN_SESSION, 4),
            "pin",
            Some("pin-1".into()),
            png.len()
        )]
    );
    assert!(harness.calls().is_empty(), "编辑器由应用层启动，不调能力");
    assert_eq!(harness.refs(), 0, "图片字节直接交给编辑服务，不签引用");

    let error = harness
        .run_on(
            "pin.edit",
            &resolved,
            ContentSurface::Main,
            &snapshot,
            None,
            Some(&harness.pins),
        )
        .await
        .err()
        .expect("贴图窗口之外不应执行");
    assert_eq!(error.code, "action_unavailable");
    assert_eq!(error.detail.unwrap()["reason"], "surface_excluded");
    assert_eq!(harness.opened_editors().len(), 1, "被拒绝的点击不启动编辑器");
}

/// `image.edit`（0.31.8）：提交目标随句柄的来源绑定——剪贴板历史图片与静态
/// 图片文件复制到剪贴板，快捷面板图片原位更新同一条目。图片取料后直接交给
/// 编辑服务，不签引用。
#[tokio::test]
async fn image_edit_binds_the_commit_target_to_the_source() {
    let harness = Harness::new(vec![]).await;
    let snapshot = PreconditionSnapshot::default();
    let (small, wide, tall) = (png_bytes(2, 2), png_bytes(4, 3), png_bytes(5, 1));

    harness.content.save_image("img1", &small).await;
    let history = resolve_entry(&harness.content, ClipboardEntryKind::Image, "img1")
        .await
        .unwrap();
    harness
        .run("image.edit", &history, &snapshot, None)
        .await
        .unwrap();

    let dir = TempDir::new("image-edit");
    let path = dir.write("photo.png", &wide);
    let file = resolve(&harness.content, &ContentSource::Path { path })
        .await
        .unwrap();
    harness
        .run("image.edit", &file, &snapshot, None)
        .await
        .unwrap();

    harness.content.set_panel_png(tall.clone());
    let panel = resolve(
        &harness.content,
        &ContentSource::PanelImage { id: 3, version: 6 },
    )
    .await
    .unwrap();
    harness
        .run_on(
            "image.edit",
            &panel,
            ContentSurface::QuickPanel,
            &snapshot,
            None,
            Some(&harness.pins),
        )
        .await
        .unwrap();

    assert_eq!(
        harness.opened_editors(),
        vec![
            (CommitTarget::Clipboard, "history", None, small.len()),
            (CommitTarget::Clipboard, "history", None, wide.len()),
            (
                CommitTarget::PanelImage { id: 3, version: 6 },
                "history",
                None,
                tall.len()
            ),
        ]
    );
    assert!(harness.calls().is_empty(), "编辑器由应用层启动，不调能力");
    assert_eq!(harness.refs(), 0, "图片字节直接交给编辑服务，不签引用");

    // 菜单打开后用户禁用了“编辑图片”：迟到的点击被拒绝，不开编辑器。
    let mut disabled = snapshot.clone();
    disabled.disabled_builtin_actions = vec!["edit_clipboard_image".into()];
    let error = harness
        .run("image.edit", &history, &disabled, None)
        .await
        .err()
        .expect("禁用后应拒绝");
    assert_eq!(error.code, "action_unavailable");
    assert_eq!(error.detail.unwrap()["reason"], "disabled_by_user");
    assert_eq!(harness.opened_editors().len(), 3);
}

/// 从主窗发起：取料后先让位再开编辑器，编辑器接手后主窗不弹回；开窗失败恢复
/// 主窗，错误码原样留给主窗提示。从快捷面板发起不动主窗。
#[tokio::test]
async fn image_edit_yields_the_main_window_and_restores_it_on_failure() {
    let harness = Harness::new(vec![]).await;
    harness.content.save_image("img1", &png_bytes(2, 2)).await;
    let resolved = resolve_entry(&harness.content, ClipboardEntryKind::Image, "img1")
        .await
        .unwrap();
    let snapshot = PreconditionSnapshot::default();

    harness
        .run("image.edit", &resolved, &snapshot, None)
        .await
        .unwrap();
    assert_eq!(harness.hides(), ["image.edit"], "主窗让位一次");
    assert_eq!(harness.shows(), 0, "编辑器接手后主窗不弹回");

    let failure = CommandError::new("recording_overlay", "当前正在录制，已返回录制控制栏", true);
    *harness.image_editors.error.lock().unwrap() = Some(failure.clone());
    let error = harness
        .run("image.edit", &resolved, &snapshot, None)
        .await
        .err()
        .expect("开编辑器失败应报错");
    assert_eq!(error.code, "recording_overlay");
    assert_eq!(error.message, failure.message);
    assert_eq!(harness.hides().len(), 2);
    assert_eq!(harness.shows(), 1, "失败后恢复主窗");
    assert_eq!(error.detail.unwrap()["restored_main_revision"], 3);

    harness
        .run_on(
            "image.edit",
            &resolved,
            ContentSurface::QuickPanel,
            &snapshot,
            None,
            Some(&harness.pins),
        )
        .await
        .err()
        .expect("编辑服务仍会失败");
    assert_eq!(harness.hides().len(), 2, "快捷面板发起不动主窗");
    assert_eq!(harness.shows(), 1);
}

/// 没有图片编辑服务的运行时：“编辑图片”按目标不可用处理。
#[tokio::test]
async fn image_edit_without_an_editor_service_is_unavailable() {
    let harness = Harness::new(vec![]).await;
    harness.content.show_pin(PIN_SESSION, 4, png_bytes(2, 2));
    let resolved = resolve(&harness.content, &pin_source(4))
        .await
        .unwrap();
    let error = harness
        .run_without_image_editor(
            "pin.edit",
            &resolved,
            ContentSurface::Pin,
            &PreconditionSnapshot::default(),
        )
        .await
        .err()
        .expect("没有编辑服务应拒绝");
    assert_eq!(
        error,
        CommandError::with_detail(
            "action_unavailable",
            "编辑图片当前不可用",
            false,
            json!({ "reason": "capability_unavailable", "action": "pin.edit" }),
        )
    );
    assert!(harness.opened_editors().is_empty());
}

/// `image.translate`：图片字节直接交给宿主贴出（剪贴板图片与贴图来源同一途径），
/// 不签引用、不调能力——翻译在贴图窗口的会话里进行，这里只确认已贴出。
#[tokio::test]
async fn translate_image_hands_the_bytes_to_a_translated_pin() {
    let harness = Harness::new(vec![(
        "builtin_translate_translate",
        ResourceUse::DecodeImage,
        done,
    )])
    .await;
    let png = png_bytes(5, 4);
    harness.content.save_image("img1", &png).await;
    let resolved = resolve_entry(&harness.content, ClipboardEntryKind::Image, "img1")
        .await
        .unwrap();
    assert_eq!(
        harness
            .run("image.translate", &resolved, &PreconditionSnapshot::default(), None)
            .await
            .unwrap(),
        ContentActionOutcome::Handoff
    );

    harness.content.show_pin(PIN_SESSION, 7, png_bytes(2, 2));
    let from_pin = resolve(&harness.content, &pin_source(7))
        .await
        .unwrap();
    assert_eq!(
        harness
            .run("image.translate", &from_pin, &PreconditionSnapshot::default(), None)
            .await
            .unwrap(),
        ContentActionOutcome::Handoff
    );
    assert_eq!(harness.translated_pins(), vec![png, png_bytes(2, 2)]);
    assert!(
        harness.calls().is_empty(),
        "翻译由贴图窗口完成，不在这里调能力"
    );
    assert_eq!(harness.refs(), 0);
}

/// 翻译插件未启用时不出“翻译图片”：迟到的点击被结构化错误拒绝，不贴图。
#[tokio::test]
async fn translate_image_needs_the_plugin_at_execution_time() {
    let harness = Harness::new(vec![]).await;
    harness.content.save_image("img1", &png_bytes(2, 2)).await;
    let resolved = resolve_entry(&harness.content, ClipboardEntryKind::Image, "img1")
        .await
        .unwrap();

    let error = harness
        .run(
            "image.translate",
            &resolved,
            &PreconditionSnapshot::default(),
            None,
        )
        .await
        .err()
        .expect("插件未启用应拒绝");
    assert_eq!(error.code, "action_unavailable");
    assert_eq!(error.detail.unwrap()["reason"], "plugin_unavailable");
    assert!(harness.translated_pins().is_empty());
}

/// 列菜单后贴图装载了别的图（翻译覆盖、编辑器写回）：执行时按版本复核，报
/// “内容已变化”，不把新内容当成用户选的那张贴出去。
#[tokio::test]
async fn translate_pin_rechecks_the_pin_version_before_staging() {
    let harness = Harness::new(vec![(
        "builtin_translate_translate",
        ResourceUse::DecodeImage,
        done,
    )])
    .await;
    harness.content.show_pin(PIN_SESSION, 4, png_bytes(3, 3));
    let resolved = resolve(&harness.content, &pin_source(4))
        .await
        .unwrap();
    harness.content.show_pin(PIN_SESSION, 5, png_bytes(9, 9));

    let error = harness
        .run("image.translate", &resolved, &PreconditionSnapshot::default(), None)
        .await
        .err()
        .expect("版本已变应拒绝");
    assert_eq!(error.code, "conflict");
    assert_eq!(error.detail.unwrap()["reason"], "content_changed");
    assert!(error.retryable);
    assert!(harness.translated_pins().is_empty());
}

/// 宿主启动失败如实返回原因，不假报让位；没有宿主的运行时按“目标不可用”处理。
#[tokio::test]
async fn pin_interactions_report_host_failures_and_missing_hosts() {
    let harness = Harness::new(vec![(
        "builtin_translate_translate",
        ResourceUse::DecodeImage,
        done,
    )])
    .await;
    harness.content.show_pin(PIN_SESSION, 4, png_bytes(2, 2));
    let resolved = resolve(&harness.content, &pin_source(4))
        .await
        .unwrap();
    let snapshot = PreconditionSnapshot::default();

    let failure = CommandError::new("internal_error", "显示编辑窗口失败", false);
    *harness.image_editors.error.lock().unwrap() = Some(failure.clone());
    assert_eq!(
        harness
            .run_on(
                "pin.edit",
                &resolved,
                ContentSurface::Pin,
                &snapshot,
                None,
                Some(&harness.pins),
            )
            .await,
        Err(failure)
    );
    assert_eq!(
        harness
            .run_on("image.translate", &resolved, ContentSurface::Pin, &snapshot, None, None)
            .await
            .err()
            .expect("没有宿主应拒绝"),
        CommandError::with_detail(
            "action_unavailable",
            "翻译图片当前不可用",
            false,
            json!({ "reason": "capability_unavailable", "action": "image.translate" }),
        )
    );
}

/// 材料不是图片时按结构化参数错误拒绝，不惊动编辑服务——不以 panic 让前端的
/// 调用永远挂起。
#[tokio::test]
async fn image_edit_on_a_non_image_material_is_a_structured_invalid_args_error() {
    let harness = Harness::new(vec![]).await;
    let resolved = super::resolve::Resolved::synthetic(
        ContentKind::Image,
        Material::Text("不是图片".into()),
    );
    let error = harness
        .run(
            "image.edit",
            &resolved,
            &PreconditionSnapshot::default(),
            None,
        )
        .await
        .err()
        .expect("形态不符应报参数错误");
    assert_eq!(error.code, "invalid_args");
    assert_eq!(
        error.message,
        "内容动作与内容形态不符：期待图片，得到text"
    );
    assert!(
        harness.opened_editors().is_empty(),
        "编辑服务不应被形态不符的调用惊动"
    );
}

// ── 插件贡献的内容动作（0.31.3）──────────────────────────────────────────────

/// 与 `PluginCapabilityAdapter::policy` 同构：危险 / 敏感由 manifest 的 tool 声明
/// 投影而来。
fn plugin_policy(dangerous: bool, sensitive: bool) -> CapabilityPolicy {
    CapabilityPolicy {
        danger: if dangerous {
            DangerClass::Dangerous
        } else {
            DangerClass::Safe
        },
        sensitive,
        confirmation: if dangerous {
            ConfirmationPolicy::dangerous(true)
        } else if sensitive {
            ConfirmationPolicy::sensitive()
        } else {
            ConfirmationPolicy::safe()
        },
        ..Default::default()
    }
}

/// 顶替插件 tool 能力的假能力：按声明的危险 / 敏感给 policy，按声明的结果形态
/// 返回，记下最终参数。
struct PluginToolStub {
    id: &'static str,
    policy: CapabilityPolicy,
    result: fn() -> CapabilityResult,
    calls: Arc<Mutex<Vec<(String, Value)>>>,
}

#[async_trait::async_trait]
impl Capability for PluginToolStub {
    fn id(&self) -> &str {
        self.id
    }
    fn schema(&self) -> CapabilitySchema {
        CapabilitySchema {
            name: self.id.into(),
            ..Default::default()
        }
    }
    fn policy(&self) -> CapabilityPolicy {
        self.policy.clone()
    }
    async fn invoke(
        &self,
        args: Value,
        ctx: &InvokeContext<'_>,
    ) -> Result<CapabilityResult, CapabilityError> {
        // 内容动作从本地 surface 发起：origin 如实随调用下发，插件能力据此放行。
        assert!(matches!(ctx.origin, InvocationOrigin::LocalSurface));
        self.calls.lock().unwrap().push((self.id.to_string(), args));
        Ok((self.result)())
    }
}

fn plugin_tool(
    id: &'static str,
    policy: CapabilityPolicy,
    result: fn() -> CapabilityResult,
    calls: &Arc<Mutex<Vec<(String, Value)>>>,
) -> Arc<dyn Capability> {
    Arc::new(PluginToolStub {
        id,
        policy,
        result,
        calls: calls.clone(),
    })
}

/// 插件启用态与设置的桩。
#[derive(Default)]
struct FakePluginSettings {
    disabled: Mutex<Vec<String>>,
    settings: Mutex<Vec<(String, String, Value)>>,
}

impl FakePluginSettings {
    fn disable(&self, plugin_id: &str) {
        self.disabled.lock().unwrap().push(plugin_id.to_string());
    }

    fn set(&self, plugin_id: &str, key: &str, value: &str) {
        self.set_value(plugin_id, key, Value::String(value.to_string()));
    }

    fn set_value(&self, plugin_id: &str, key: &str, value: Value) {
        self.settings
            .lock()
            .unwrap()
            .push((plugin_id.to_string(), key.to_string(), value));
    }
}

impl PluginSettingResolver for FakePluginSettings {
    fn get_string(&self, plugin_id: &str, key: &str) -> Option<String> {
        self.get_value(plugin_id, key).and_then(|value| value.as_str().map(str::to_string))
    }

    fn get_value(&self, plugin_id: &str, key: &str) -> Option<Value> {
        // 同一项设置多次赋值以最后一次为准。
        self.settings
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(plugin, setting, _)| plugin == plugin_id && setting == key)
            .map(|(_, _, value)| value.clone())
    }

    fn is_enabled(&self, plugin_id: &str) -> bool {
        !self.disabled.lock().unwrap().iter().any(|id| id == plugin_id)
    }
}

/// 确认桩：记下每次提示 `(标题, 正文, 确认按钮, 取消按钮)`，按预设答复返回。
struct RecordingConfirmer {
    prompts: Mutex<Vec<(String, String, String, String)>>,
    approved: bool,
}

#[async_trait::async_trait]
impl ActionConfirmer for RecordingConfirmer {
    async fn confirm(&self, prompt: ConfirmPrompt) -> bool {
        self.prompts.lock().unwrap().push((
            prompt.title,
            prompt.message,
            prompt.confirm,
            prompt.cancel,
        ));
        self.approved
    }
}

/// 迟到确认桩：对话框开着的时候插件被禁用——同意前翻转同一份启用态再放行。
struct DisablingConfirmer {
    settings: Arc<FakePluginSettings>,
}

#[async_trait::async_trait]
impl ActionConfirmer for DisablingConfirmer {
    async fn confirm(&self, _prompt: ConfirmPrompt) -> bool {
        self.settings.disable("acme.tools");
        true
    }
}

/// 一个声明了三个 tool 的插件：`summarize`（text 结果，安全）、`publish`
///（done 结果，危险）、`peek`（text 结果，敏感）。挂哪几条内容动作由用例给。
fn plugin_manifest(content_actions: Value) -> PluginManifest {
    let tool = |name: &str, shape: &str, extra: Value| {
        let mut tool = json!({
            "name": name, "projection": {"result_shape": shape},
            "parameters": {"type": "object", "properties": {"text": {"type": "string"}},
                           "required": ["text"]}
        });
        for (key, value) in extra.as_object().unwrap() {
            tool[key] = value.clone();
        }
        tool
    };
    serde_json::from_value(json!({
        "schema_version": 1, "id": "acme.tools",
        "name": {"zh": "Acme 工具", "en": "Acme Tools"}, "version": "1.0.0",
        "tools": [
            tool("summarize", "text", json!({})),
            tool("publish", "done", json!({"danger_class": "Dangerous"})),
            tool("peek", "text", json!({"sensitive": true})),
        ],
        "content_actions": content_actions,
    }))
    .unwrap()
}

/// 一条声明：正文交给 `text` 参数，标题随 id 给（中英各异，供断言解析结果）。
fn decl(id: &str, when: &str, tool: &str) -> Value {
    json!({
        "id": id, "title": {"zh": format!("动作-{id}"), "en": format!("Action {id}")},
        "icon": "sparkles", "when": when, "tool": tool, "input": "text",
    })
}

const EVERY_ACTION: [&str; 3] = ["summarize", "publish", "peek"];

/// 已注册插件 tool 能力的运行时，连同插件条目、设置桩与确认桩。
struct PluginHarness {
    base: Harness,
    plugins: Vec<PluginContentAction>,
    /// Arc 共享：迟到确认桩要在对话框开着的时候翻转同一份启用态。
    settings: Arc<FakePluginSettings>,
    confirmer: RecordingConfirmer,
}

/// 桩的默认返回结果按 manifest 声明的形态给：`publish` 声明 done → `Done`，
/// 其余按文本结果投影（与 `plugin_manifest` 的声明保持一致）。
fn tool_stub_result(tool: &str) -> fn() -> CapabilityResult {
    if tool == "publish" {
        done
    } else {
        plugin_text_result
    }
}

impl PluginHarness {
    /// `tools` 是要顶替注册的 tool 名（`summarize` / `publish` / `peek`）；
    /// 桩按声明的结果形态返回。
    async fn new(
        content_actions: Value,
        tools: &'static [&'static str],
        calls: &Arc<Mutex<Vec<(String, Value)>>>,
    ) -> Self {
        let tools = tools
            .iter()
            .map(|tool| (*tool, tool_stub_result(tool)))
            .collect::<Vec<_>>();
        Self::with_tool_results(content_actions, &tools, calls).await
    }

    /// 与 [`Self::new`] 相同，但逐 tool 指定桩的返回结果——供“done 声明的 tool
    /// 返回非 Done 结果”这类形态不符的反例用。
    async fn with_tool_results(
        content_actions: Value,
        tools: &[(&'static str, fn() -> CapabilityResult)],
        calls: &Arc<Mutex<Vec<(String, Value)>>>,
    ) -> Self {
        Self::from_manifest(plugin_manifest(content_actions), tools, calls).await
    }

    /// 整份 manifest 交由用例给——要改 tool 的参数与设置绑定时用。
    async fn from_manifest(
        manifest: PluginManifest,
        tools: &[(&'static str, fn() -> CapabilityResult)],
        calls: &Arc<Mutex<Vec<(String, Value)>>>,
    ) -> Self {
        let entries = tools
            .iter()
            .map(|(tool, result)| {
                let id: &'static str = match *tool {
                    "summarize" => "acme_tools_summarize",
                    "publish" => "acme_tools_publish",
                    "peek" => "acme_tools_peek",
                    other => panic!("未知测试 tool: {other}"),
                };
                let policy = plugin_policy(*tool == "publish", *tool == "peek");
                plugin_tool(id, policy, *result, calls)
            })
            .collect();
        Self {
            base: Harness::with_capabilities(entries).await,
            plugins: actions_from_manifest(&manifest),
            settings: Arc::new(FakePluginSettings::default()),
            confirmer: RecordingConfirmer {
                prompts: Mutex::new(Vec::new()),
                approved: false,
            },
        }
    }

    fn evaluator(&self) -> Evaluator<'_> {
        Evaluator {
            registry: &self.base.registry,
            chords: &self.base.chords,
            plugins: &self.plugins,
            plugin_settings: Some(self.settings.as_ref() as &dyn PluginSettingResolver),
        }
    }

    /// 执行一条插件条目；`confirmer=None` 模拟没有桌面宿主的运行时。
    async fn run(
        &self,
        id: &str,
        resolved: &super::resolve::Resolved,
        snapshot: &PreconditionSnapshot,
        confirmer: Option<&dyn ActionConfirmer>,
    ) -> Result<ContentActionOutcome, CommandError> {
        let env = FakeDomainEnv::in_memory(Some(self.base.store.clone())).await;
        let executor = Executor {
            evaluator: self.evaluator(),
            env: &env,
            surface: Some(&self.base.surface),
            main_window: None,
            editor: None,
            image_editor: None,
            stt: Some(&self.base.primer),
            pin_host: None,
            confirmer,
        };
        let action = find_plugin_action(&self.plugins, id).unwrap();
        executor
            .run_plugin(
                (action, self.base.registry.get(&action.capability_id)),
                resolved,
                ContentSurface::Main,
                snapshot,
                "zh",
            )
            .await
    }

    fn listed(
        &self,
        resolved: &super::resolve::Resolved,
        snapshot: &PreconditionSnapshot,
        language: &str,
    ) -> Vec<String> {
        self.evaluator()
            .list(resolved, ContentSurface::Main, snapshot, language)
            .into_iter()
            .map(|row| row.id)
            .collect()
    }

    fn prompts(&self) -> Vec<(String, String, String, String)> {
        self.confirmer.prompts.lock().unwrap().clone()
    }
}

fn plugin_text(text: &str) -> super::resolve::Resolved {
    super::resolve::Resolved::synthetic(
        ContentKind::Text(TextForm::Plain),
        Material::Text(text.to_string()),
    )
}

fn every_action_decl() -> Value {
    Value::Array(
        EVERY_ACTION
            .iter()
            .map(|tool| decl(tool, "selection_non_empty", tool))
            .collect(),
    )
}

/// 插件条目排在菜单末尾：只出启用插件、目标能力仍注册、未被用户按能力禁用的
/// 条目；图片内容不出。
#[tokio::test]
async fn plugin_actions_list_after_builtin_rows_only_while_applicable() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let harness = PluginHarness::new(every_action_decl(), &EVERY_ACTION, &calls).await;
    let snapshot = PreconditionSnapshot::default();
    let text = plugin_text("hello world");

    let rows = harness
        .evaluator()
        .list(&text, ContentSurface::Main, &snapshot, "en");
    let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "text.edit",
            "plugin.acme.tools.summarize",
            "plugin.acme.tools.publish",
            "plugin.acme.tools.peek"
        ],
        "插件分组排在内置条目之后，保持声明先后"
    );
    assert_eq!(
        (rows[1].title.as_str(), rows[1].icon, rows[1].group),
        ("Action summarize", "sparkles", ContentActionGroup::Plugins)
    );
    // `selection_non_empty` 对链接与路径形态同样成立。
    for (form, text) in [
        (TextForm::Url, "https://example.com"),
        (TextForm::FilePath, r"C:\Users\docs"),
    ] {
        let listed = harness.listed(
            &super::resolve::Resolved::synthetic(
                ContentKind::Text(form),
                Material::Text(text.into()),
            ),
            &snapshot,
            "en",
        );
        assert_eq!(
            listed[1..],
            [
                "plugin.acme.tools.summarize",
                "plugin.acme.tools.publish",
                "plugin.acme.tools.peek"
            ],
            "{form:?}"
        );
    }

    // 插件被禁用后不出——即使能力还没来得及撤销。
    harness.settings.disable("acme.tools");
    assert_eq!(harness.listed(&text, &snapshot, "en"), ["text.edit"]);
    harness.settings.disabled.lock().unwrap().clear();

    // 用户按目标能力禁用只收掉那一条。
    let mut snapshot = snapshot.clone();
    snapshot.disabled_builtin_actions = vec!["acme_tools_publish".into()];
    assert_eq!(
        harness.listed(&text, &snapshot, "en"),
        ["text.edit", "plugin.acme.tools.summarize", "plugin.acme.tools.peek"]
    );

    // 图片内容不出插件条目（没有图片能力注册，内置行也为空）。
    let image = super::resolve::Resolved::synthetic(
        ContentKind::Image,
        Material::ClipboardImage { id: "img-1".into() },
    );
    assert!(harness
        .listed(&image, &PreconditionSnapshot::default(), "en")
        .is_empty());
}

/// 插件动作把正文绑到声明的参数、经 Registry 调用，结果按声明的形态投影；不签
/// 引用，资源库无残留。
#[tokio::test]
async fn plugin_actions_bind_the_text_and_project_the_result() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let harness = PluginHarness::new(every_action_decl(), &EVERY_ACTION, &calls).await;
    let snapshot = PreconditionSnapshot::default();

    let outcome = harness
        .run(
            "plugin.acme.tools.summarize",
            &plugin_text("  hello world  "),
            &snapshot,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        outcome,
        ContentActionOutcome::Text {
            text: "插件给出的文本".into(),
            message: "已复制结果".into(),
            hint: None,
            edit_source: SourceDescriptor::CapabilityResult {
                capability_id: "acme_tools_summarize".into(),
            },
        }
    );
    assert_eq!(
        *calls.lock().unwrap(),
        [(
            "acme_tools_summarize".to_string(),
            json!({"text": "  hello world  "})
        )],
        "正文原样交给声明的参数，不带别的参数"
    );
    assert_eq!(harness.base.refs(), 0);
    assert!(harness.prompts().is_empty(), "安全的能力不确认");
}

/// 危险与敏感的插件动作先确认：拒绝即取消、不调用能力；没有确认入口按不可用
/// 处理，不静默放行；同意后照常执行。
#[tokio::test]
async fn dangerous_and_sensitive_plugin_actions_ask_before_running() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let harness = PluginHarness::new(every_action_decl(), &EVERY_ACTION, &calls).await;
    let text = plugin_text("hello world");
    let snapshot = PreconditionSnapshot::default();

    // 没有确认入口的运行时：该确认的动作按不可用处理。
    let error = harness
        .run("plugin.acme.tools.publish", &text, &snapshot, None)
        .await
        .unwrap_err();
    assert_eq!(
        error,
        CommandError::with_detail(
            "action_unavailable",
            "动作-publish当前不可用",
            false,
            json!({ "reason": "capability_unavailable", "action": "plugin.acme.tools.publish" }),
        )
    );
    assert!(calls.lock().unwrap().is_empty());

    // 拒绝：取消，不调用能力；提示点明内容交给哪个插件的哪条动作。
    for (id, title) in [
        ("plugin.acme.tools.publish", "动作-publish"),
        ("plugin.acme.tools.peek", "动作-peek"),
    ] {
        let error = harness
            .run(id, &text, &snapshot, Some(&harness.confirmer))
            .await
            .unwrap_err();
        assert_eq!(error, CommandError::new("cancelled", "操作已取消", false));
        assert_eq!(
            harness.prompts().last().map(|prompt| prompt.0.as_str()),
            Some(title)
        );
    }
    assert_eq!(
        harness.prompts()[1].1,
        "将把这段内容交给插件「Acme 工具」执行“动作-peek”，是否继续？"
    );
    assert_eq!(
        (harness.prompts()[0].2.as_str(), harness.prompts()[0].3.as_str()),
        ("继续", "取消")
    );
    assert!(calls.lock().unwrap().is_empty(), "拒绝后能力未被调用");

    // 同意：done 结果按能力自己的 summary 提示，text 结果进剪贴板提示。
    let approving = RecordingConfirmer {
        prompts: Mutex::new(Vec::new()),
        approved: true,
    };
    assert_eq!(
        harness
            .run("plugin.acme.tools.publish", &text, &snapshot, Some(&approving))
            .await
            .unwrap(),
        ContentActionOutcome::Done {
            message: "ok".into()
        }
    );
    assert_eq!(
        harness
            .run("plugin.acme.tools.peek", &text, &snapshot, Some(&approving))
            .await
            .unwrap(),
        ContentActionOutcome::Text {
            text: "插件给出的文本".into(),
            message: "已复制结果".into(),
            hint: None,
            edit_source: SourceDescriptor::CapabilityResult {
                capability_id: "acme_tools_peek".into(),
            },
        }
    );
    let called: Vec<String> = calls
        .lock()
        .unwrap()
        .iter()
        .map(|(id, _)| id.clone())
        .collect();
    assert_eq!(called, ["acme_tools_publish", "acme_tools_peek"]);

    // done 声明的 tool 返回非 Done 结果：形态偏离声明，按内部错误处理，
    // 不再假报“完成”。
    let mismatch_calls = Arc::new(Mutex::new(Vec::new()));
    let mismatched = PluginHarness::with_tool_results(
        json!([decl("publish", "selection_non_empty", "publish")]),
        &[("publish", plugin_text_result)],
        &mismatch_calls,
    )
    .await;
    let error = mismatched
        .run(
            "plugin.acme.tools.publish",
            &text,
            &snapshot,
            Some(&approving),
        )
        .await
        .unwrap_err();
    assert_eq!(
        error,
        CommandError::new(
            "internal_error",
            "内部错误: 内容动作 plugin.acme.tools.publish 返回了非完成结果",
            false,
        )
    );
    assert_eq!(
        mismatch_calls
            .lock()
            .unwrap()
            .iter()
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>(),
        ["acme_tools_publish"],
        "失败发生在结果投影，不在调用前"
    );
}

/// 执行时复核与列表同源：能力已撤销（插件禁用 / 卸载）、被用户按能力禁用、
/// 插件刚被禁用而能力尚未撤销，都报“动作不可用”并带稳定原因码。
#[tokio::test]
async fn plugin_actions_recheck_at_execution_time() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let decls = every_action_decl();
    let snapshot = PreconditionSnapshot::default();
    let text = plugin_text("hello world");

    let revoked = PluginHarness::new(decls.clone(), &[], &calls).await;
    assert_eq!(
        revoked
            .run("plugin.acme.tools.summarize", &text, &snapshot, None)
            .await
            .unwrap_err(),
        CommandError::with_detail(
            "action_unavailable",
            "动作-summarize当前不可用",
            false,
            json!({
                "reason": "plugin_unavailable",
                "action": "plugin.acme.tools.summarize",
            }),
        ),
        "认得出这条动作，只是插件不可用——不是未知动作"
    );

    let harness = PluginHarness::new(decls, &EVERY_ACTION, &calls).await;
    let mut snapshot = snapshot.clone();
    snapshot.disabled_builtin_actions = vec!["acme_tools_summarize".into()];
    assert_eq!(
        harness
            .run("plugin.acme.tools.summarize", &text, &snapshot, None)
            .await
            .unwrap_err()
            .detail
            .unwrap()["reason"],
        "disabled_by_user"
    );
    harness.settings.disable("acme.tools");
    let error = harness
        .run("plugin.acme.tools.summarize", &text, &PreconditionSnapshot::default(), None)
        .await
        .unwrap_err();
    assert_eq!(error.detail.unwrap()["reason"], "plugin_unavailable");
    assert!(calls.lock().unwrap().is_empty());
}

/// 迟到确认执行前重新复核：对话框开着的时候插件被禁用，同意后按结构化的
/// “插件不可用”拒绝，能力不被调用——不让 Registry 报“能力不存在”。
#[tokio::test]
async fn late_confirmation_rechecks_the_plugin_before_invoking() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let harness = PluginHarness::new(every_action_decl(), &EVERY_ACTION, &calls).await;
    let text = plugin_text("hello world");
    let snapshot = PreconditionSnapshot::default();
    let confirmer = DisablingConfirmer {
        settings: harness.settings.clone(),
    };

    // 确认前条目还在（对话框因此弹出）；确认同意时插件被禁用，执行前复核拦下。
    let error = harness
        .run("plugin.acme.tools.publish", &text, &snapshot, Some(&confirmer))
        .await
        .unwrap_err();
    assert_eq!(error.code, "action_unavailable");
    assert_eq!(error.detail.unwrap()["reason"], "plugin_unavailable");
    assert!(calls.lock().unwrap().is_empty(), "复核不过就不调用能力");
}

/// 确认期间换实现的桩：对话框开着的时候插件的能力被撤销又以同 id 重新发布
/// （禁用后重新启用），同意前换上新实例再放行——与插件发布器的次序一致。
struct ReplacingConfirmer {
    registry: Arc<CapabilityRegistry>,
    owner: &'static str,
    replacement: Arc<dyn Capability>,
}

#[async_trait::async_trait]
impl ActionConfirmer for ReplacingConfirmer {
    async fn confirm(&self, _prompt: ConfirmPrompt) -> bool {
        self.registry.revoke_owner(self.owner);
        self.registry
            .register_owned(self.owner, self.replacement.clone())
            .unwrap();
        true
    }
}

/// 替代实例的结果：与原桩的 summary 不同，分辨最终执行的是谁。
fn replaced_result() -> CapabilityResult {
    CapabilityResult::Done {
        summary: "新实现的结果".into(),
    }
}

/// 确认与执行绑定同一个能力实例（0.31.5）：对话框开着的时候插件被禁用又启用，
/// 同 id 注册的是新实现——用户同意的不是它。不拿旧确认调用新实现，按“插件不可
/// 用”要求重新发起；重新发起的那一次经同一道确认，执行新实现。
#[tokio::test]
async fn confirmation_binds_the_capability_instance_it_asked_about() {
    const OWNER: &str = "plugin:acme.tools";
    let calls = Arc::new(Mutex::new(Vec::new()));
    let manifest = plugin_manifest(json!([decl("publish", "selection_non_empty", "publish")]));
    let harness = PluginHarness::from_manifest(manifest, &[], &calls).await;
    let registry = harness.base.registry.clone();
    registry
        .register_owned(
            OWNER,
            plugin_tool("acme_tools_publish", plugin_policy(true, false), done, &calls),
        )
        .unwrap();
    let text = plugin_text("hello");
    let snapshot = PreconditionSnapshot::default();
    let confirmer = ReplacingConfirmer {
        registry: registry.clone(),
        owner: OWNER,
        replacement: plugin_tool(
            "acme_tools_publish",
            plugin_policy(true, false),
            replaced_result,
            &calls,
        ),
    };

    let error = harness
        .run(
            "plugin.acme.tools.publish",
            &text,
            &snapshot,
            Some(&confirmer),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, "action_unavailable");
    assert_eq!(error.detail.unwrap()["reason"], "plugin_unavailable");
    assert!(
        calls.lock().unwrap().is_empty(),
        "旧实例与顶替它的新实例都不被这次确认调用"
    );

    let approving = RecordingConfirmer {
        prompts: Mutex::new(Vec::new()),
        approved: true,
    };
    assert_eq!(
        harness
            .run(
                "plugin.acme.tools.publish",
                &text,
                &snapshot,
                Some(&approving),
            )
            .await
            .unwrap(),
        ContentActionOutcome::Done {
            message: "新实现的结果".into()
        },
        "重新发起：新实现经自己的那道确认后执行"
    );
}

/// 设置绑定的参数随调用交给插件（0.31.5）：目录校验允许用设置补齐必填参数，
/// 调用就得真的带上。必填参数没有可用设置的条目不出菜单，执行按结构化原因拒绝。
#[tokio::test]
async fn setting_bound_parameters_carry_their_setting_value_to_the_plugin() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let mut manifest =
        plugin_manifest(json!([decl("shout", "selection_non_empty", "summarize")]));
    let tool = &mut manifest.tools[0];
    tool.parameters["properties"] = json!({
        "text": {"type": "string"},
        "channel": {"type": "string"},
        "tone": {"type": "integer"},
    });
    tool.parameters["required"] = json!(["text", "channel"]);
    tool.setting_bindings = Some(
        [
            ("channel", "sync_channel"),
            ("tone", "formality"),
            ("text", "default_text"),
        ]
        .into_iter()
        .map(|(param, setting)| (param.to_string(), setting.to_string()))
        .collect(),
    );
    let harness = PluginHarness::from_manifest(
        manifest,
        &[("summarize", plugin_text_result)],
        &calls,
    )
    .await;
    let text = plugin_text("hello");
    let snapshot = PreconditionSnapshot::default();

    // 必填参数绑定的设置没有值（含空串 / null）：条目不出菜单，执行同样拦下。
    assert_eq!(harness.listed(&text, &snapshot, "zh"), ["text.edit"]);
    let error = harness
        .run("plugin.acme.tools.shout", &text, &snapshot, None)
        .await
        .unwrap_err();
    assert_eq!(error.code, "action_unavailable");
    assert_eq!(error.detail.unwrap()["reason"], "plugin_setting_missing");
    for empty in [json!(""), Value::Null] {
        harness
            .settings
            .set_value("acme.tools", "sync_channel", empty);
        assert_eq!(harness.listed(&text, &snapshot, "zh"), ["text.edit"]);
    }
    assert!(calls.lock().unwrap().is_empty());

    // 配置之后：条目出菜单，调用带上设置值；未配置的可选参数不发送。
    harness.settings.set("acme.tools", "sync_channel", "#general");
    assert_eq!(
        harness.listed(&text, &snapshot, "zh"),
        ["text.edit", "plugin.acme.tools.shout"]
    );
    harness
        .run("plugin.acme.tools.shout", &text, &snapshot, None)
        .await
        .unwrap();
    assert_eq!(
        *calls.lock().unwrap(),
        [(
            "acme_tools_summarize".to_string(),
            json!({"text": "hello", "channel": "#general"})
        )],
        "必填参数由设置补齐；可选参数没配置就不发"
    );

    // 可选参数绑定的非字符串设置原样带上，正文不被同名设置覆盖。
    harness.settings.set("acme.tools", "default_text", "ignored");
    harness
        .settings
        .set_value("acme.tools", "formality", json!(2));
    harness
        .run("plugin.acme.tools.shout", &text, &snapshot, None)
        .await
        .unwrap();
    assert_eq!(
        calls.lock().unwrap()[1].1,
        json!({"text": "hello", "channel": "#general", "tone": 2})
    );
}

/// `text_is_non_target_lang` 的目标语言与 Context 触发规则同一解析：先看插件
/// 设置，`auto` / 缺省回退应用语言；已是目标语言的文本不出这条，执行同样拦下。
#[tokio::test]
async fn language_condition_follows_the_plugin_target_setting() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let harness = PluginHarness::new(
        json!([decl("translate", "text_is_non_target_lang", "summarize")]),
        &["summarize"],
        &calls,
    )
    .await;
    let snapshot = PreconditionSnapshot::default();
    let english = plugin_text("this is a longer english sentence");
    let chinese = plugin_text("这是一段中文文本");

    // 没有设置：回退应用语言（界面语言中文），英文文本值得翻译。
    assert_eq!(
        harness.listed(&english, &snapshot, "zh"),
        ["text.edit", "plugin.acme.tools.translate"]
    );
    assert_eq!(harness.listed(&chinese, &snapshot, "zh"), ["text.edit"]);

    // 插件设置目标语言为英文：英文文本已是目标语言，换成中文文本值得翻译。
    harness.settings.set("acme.tools", "target_lang", "en");
    assert_eq!(harness.listed(&english, &snapshot, "zh"), ["text.edit"]);
    assert_eq!(
        harness.listed(&chinese, &snapshot, "zh"),
        ["text.edit", "plugin.acme.tools.translate"]
    );
    assert_eq!(
        harness
            .run("plugin.acme.tools.translate", &english, &snapshot, None)
            .await
            .unwrap_err()
            .detail
            .unwrap()["reason"],
        "kind_mismatch"
    );
    assert!(calls.lock().unwrap().is_empty());
}

/// 命令层每次请求现取条目：已加载插件的声明都收，不分启用态——执行时要能认出
/// 被禁用插件的条目并报“插件不可用”；不合规的声明跳过，没有插件引擎的运行时
/// 没有条目。
#[tokio::test]
async fn plugin_actions_come_from_every_loaded_plugin() {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    // 句柄懒启动：这里不拉起插件进程，也不读取用户配置。
    let plugin = Arc::new(PluginHandle::new(
        Arc::new(plugin_manifest(json!([
            decl("summarize", "selection_non_empty", "summarize"),
            decl("broken", "selection_non_empty", "no-such-tool"),
        ]))),
        PathBuf::new(),
        None,
    ));
    let engine = Arc::new(PluginEngine::new(vec![plugin], pool, None));
    let actions = super::plugin_actions(Some(&engine));
    assert_eq!(
        actions.iter().map(|action| action.id.as_str()).collect::<Vec<_>>(),
        ["plugin.acme.tools.summarize"]
    );
    assert!(super::plugin_actions(None).is_empty());
}

#[tokio::test]
async fn plugin_invocation_rejects_a_new_adapter_while_the_old_manifest_is_current() {
    use crate::domain::plugin::PluginCapabilityAdapter;

    let pool = SqlitePoolOptions::new().connect("sqlite::memory:").await.unwrap();
    let handle = |version: &str| {
        let mut manifest = plugin_manifest(json!([
            decl("summarize", "selection_non_empty", "summarize"),
        ]));
        manifest.version = version.into();
        Arc::new(PluginHandle::new(Arc::new(manifest), PathBuf::new(), None))
    };
    let old = handle("1.0.0");
    let new = handle("2.0.0");
    let engine = PluginEngine::new(vec![old], pool, None);
    let registry = CapabilityRegistry::default();
    let tool = new.manifest().tools.iter().find(|tool| tool.name == "summarize").unwrap();
    registry.register(Arc::new(PluginCapabilityAdapter::new(new.clone(), tool))).unwrap();

    let id = "plugin.acme.tools.summarize";
    let (_, mismatched) = super::plugin_invocation(&engine, &registry, id).unwrap();
    assert!(mismatched.is_none());
    engine.replace_plugins(vec![new]);
    let (_, matched) = super::plugin_invocation(&engine, &registry, id).unwrap();
    assert!(matched.is_some());
}

/// 功能目录投影（0.31.3）：插件贡献的内容动作与内置条目一样，按目标能力挂到
/// 目录项上，只读展示它出现在哪些内容右键里。
#[tokio::test]
async fn plugin_content_actions_show_in_the_feature_catalog() {
    use crate::domain::feature_catalog::{FeatureCatalogAggregator, FeatureSource};
    use std::collections::HashSet;

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    let plugin = Arc::new(PluginHandle::new(
        Arc::new(plugin_manifest(every_action_decl())),
        PathBuf::new(),
        None,
    ));
    let engine = Arc::new(PluginEngine::new(vec![plugin], pool, None));
    let registry = CapabilityRegistry::default();
    // 只给 summarize 注册顶替能力：publish / peek 没有目录项，投影也就不出现。
    let calls = Arc::new(Mutex::new(Vec::new()));
    registry
        .register(plugin_tool(
            "acme_tools_summarize",
            plugin_policy(false, false),
            plugin_text_result,
            &calls,
        ))
        .unwrap();

    let items = FeatureCatalogAggregator::aggregate(
        &[],
        &[],
        &[],
        "zh",
        &registry,
        &ChordRegistry::default(),
        Some(&engine),
        None,
        &HashSet::new(),
    );
    let menu_of = |capability_id: &str| {
        items
            .iter()
            .find(|item| item.capability_id.as_deref() == Some(capability_id))
            .unwrap_or_else(|| panic!("目录里应有 {capability_id}"))
            .content_actions
            .iter()
            .map(|action| (action.id.as_str(), action.title.as_str()))
            .collect::<Vec<_>>()
    };
    let summarize = items
        .iter()
        .find(|item| item.capability_id.as_deref() == Some("acme_tools_summarize"))
        .unwrap();
    assert_eq!(summarize.source, FeatureSource::Plugin);
    assert_eq!(
        menu_of("acme_tools_summarize"),
        [("plugin.acme.tools.summarize", "动作-summarize")]
    );
    // 能力已不在注册表里的 tool 没有目录项，投影随之不出现。
    assert!(
        items
            .iter()
            .all(|item| item.capability_id.as_deref() != Some("acme_tools_publish"))
    );
    assert_eq!(menu_of("ocr_image"), [("image.ocr", "识别文字")]);
}
