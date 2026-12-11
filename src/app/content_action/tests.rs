//! 内容动作应用层单测：句柄解析、取料签发、求值执行与 Interaction 启动。
//!
//! 全部用内存库与临时目录，不触碰真实剪贴板历史与系统剪贴板（目标能力由
//! 记录桩顶替；音频的引擎就绪由记录桩顶替，不启动真实引擎）。

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use blink_domain::clipboard::history::{ClipboardEntryKind, ClipboardEntryRef};
use blink_domain::content_action::{
    BoundContent, ContentActionOutcome, ContentKind, ContentSource, ContentSurface, FileType,
    HeaderSniff, PreconditionSnapshot, TextForm, find_action,
};
use blink_domain::editor::{OpenEditorRequest, SourceDescriptor};
use blink_infra::data::DbPools;
use blink_infra::platform::fs_guard::DenyReason;
use sqlx::sqlite::SqlitePoolOptions;

use super::CALLER_WINDOW;
use super::execute::{ContentEditorLauncher, Evaluator, Executor, SttPrimer};
use super::resolve::{Material, ResolveError, prepare, resolve};
use crate::app::command_error::CommandError;
use crate::app::domain_env::test_support::FakeDomainEnv;
use crate::domain::capability::policy::{
    CaptureCleansePlan, CaptureFn, CaptureResult, EditorSourceRef, SurfaceError, SurfacePort,
    WindowActionResult,
};
use crate::domain::capability::{
    AiDefault, Capability, CapabilityError, CapabilityPolicy, CapabilityRegistry, CapabilityResult,
    CapabilitySchema, ConfirmationPolicy, DangerClass, InvokeContext, McpDefault, OriginSet,
};
use crate::domain::chord::{ChordRegistry, build_default_registry};
use crate::domain::resource::{DefaultResourceStore, ResourceRef, ResourceUse};
use blink_infra::data::clipboard_files::FilePreviewError;
use serde_json::{Value, json};

// ── 测试替身 ─────────────────────────────────────────────────────────────────

/// 内存四库 + 可控的文件头结论、音频前检结论与面板图片。
struct FakeStore {
    pools: DbPools,
    /// `Some` 强制文件头结论（不读磁盘）；`None` 走真实嗅探。
    sniff: Mutex<Option<HeaderSniff>>,
    /// `Some` 强制音频前检结论；`None` 走真实的签发前检。
    audio_probe: Mutex<Option<HeaderSniff>>,
    panel_png: Mutex<Option<Vec<u8>>>,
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
            panel_png: Mutex::new(None),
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

    fn with_panel_png(self, png: Vec<u8>) -> Self {
        *self.panel_png.lock().unwrap() = Some(png);
        self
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
            None => super::resolve::sniff_path(path).await,
        }
    }

    async fn probe_audio(&self, path: &str) -> HeaderSniff {
        let forced = *self.audio_probe.lock().unwrap();
        match forced {
            Some(probe) => probe,
            None => super::resolve::probe_audio_path(path).await,
        }
    }

    async fn panel_png(&self, _id: u64, _version: u64) -> Result<Vec<u8>, ResolveError> {
        self.panel_png
            .lock()
            .unwrap()
            .clone()
            .ok_or(ResolveError::Missing)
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
        _ctx: &InvokeContext<'_>,
    ) -> Result<CapabilityResult, CapabilityError> {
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

/// 主窗显隐记录桩：Interaction 启动的窗口次序（先隐藏、失败恢复）靠它断言。
#[derive(Default)]
struct WindowLog {
    hides: Mutex<Vec<String>>,
    shows: Mutex<u32>,
}

struct RecordingSurface {
    log: Arc<WindowLog>,
}

#[async_trait::async_trait]
impl SurfacePort for RecordingSurface {
    fn open_settings(&self) -> Result<(), SurfaceError> {
        Ok(())
    }
    fn open_sticky_manager(&self) -> Result<(), SurfaceError> {
        Ok(())
    }
    fn open_chat(
        &self,
        _: &crate::domain::ai::attachment::OpenChatDraft,
    ) -> Result<(), SurfaceError> {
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
    fn start_image_editor(&self, _: EditorSourceRef) -> Result<bool, SurfaceError> {
        Ok(true)
    }
    fn start_content_editor(&self, _: OpenEditorRequest) -> Result<(), SurfaceError> {
        Ok(())
    }
    async fn save_image_as_dialog(&self, _: &str) -> Result<Option<String>, SurfaceError> {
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
            },
            windows,
            primer: RecordingPrimer {
                calls,
                events: Mutex::new(Vec::new()),
                error: Mutex::new(None),
            },
        }
    }

    fn calls(&self) -> Vec<(String, Value)> {
        self.calls.lock().unwrap().clone()
    }

    fn refs(&self) -> usize {
        self.store.stats().memory_entries
    }

    /// 本地文件腿的残留引用数（文本附件、音频）。
    fn local_refs(&self) -> usize {
        self.store.stats().local_entries
    }

    /// 引擎前置调用：`(方式, 调用时能力已被调用的次数)`。
    fn primed(&self) -> Vec<(&'static str, usize)> {
        self.primer.events.lock().unwrap().clone()
    }

    async fn run(
        &self,
        action_id: &str,
        resolved: &super::resolve::Resolved,
        snapshot: &PreconditionSnapshot,
        editor: Option<&dyn ContentEditorLauncher>,
    ) -> Result<ContentActionOutcome, CommandError> {
        let env = FakeDomainEnv::in_memory(Some(self.store.clone())).await;
        let evaluator = Evaluator {
            registry: &self.registry,
            chords: &self.chords,
        };
        Executor {
            evaluator,
            env: &env,
            surface: Some(&self.surface),
            editor,
            stt: Some(&self.primer),
        }
        .run(
            find_action(action_id).unwrap(),
            resolved,
            ContentSurface::Main,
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
        url.text(),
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

    assert!(matches!(
        resolve(
            &store,
            &ContentSource::Pin {
                label: "pin-1".into(),
                version: 2
            }
        )
        .await,
        Err(ResolveError::Unsupported)
    ));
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
        ResolveError::Unsupported.into_command_error().code,
        "invalid_args"
    );
    assert_eq!(
        ResolveError::Storage("io".into()).into_command_error().code,
        "internal_error"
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
            "attachments": [{"kind": "image", "ref": reference, "display": "面板图片-7.png"}],
        })
    );
    assert_eq!(harness.refs(), 1, "附件引用不在本次执行后撤销");
    assert_eq!(harness.store.list_by_owner("chat_prefill").len(), 1);
    assert!(harness.store.list_by_owner("content_action").is_empty());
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

    // 不是文本内容（含 NUL）按附件预检拒绝，不打开对话窗。
    let binary = dir.write("data.md", b"\x00\x01binary");
    let resolved = resolve(
        &harness.content,
        &ContentSource::Path {
            path: binary.clone(),
        },
    )
    .await
    .unwrap();
    let error = harness
        .run("file.ask_ai", &resolved, &AI_ON, None)
        .await
        .err()
        .expect("二进制内容不能按文本附加");
    assert_eq!(error.code, "invalid_state");
    assert!(error.message.contains("二进制"), "{}", error.message);
    assert_eq!(harness.calls().len(), 1);
}

/// `text.edit`：带条目出处打开编辑器，先隐藏主窗再启动。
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
    assert_eq!(
        *harness.windows.hides.lock().unwrap(),
        vec!["start_content_editor".to_string()]
    );
    assert_eq!(*harness.windows.shows.lock().unwrap(), 0);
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
    assert_eq!(*harness.windows.shows.lock().unwrap(), 1, "失败后恢复主窗");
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
    assert!(harness.windows.hides.lock().unwrap().is_empty());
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
    };
    let listed = evaluator.list(&resolved, ContentSurface::Main, &AI_ON, "en");
    // “编辑”是 Interaction 启动型：不查能力注册表，编辑器服务由执行器启动时复核。
    assert_eq!(
        listed.iter().map(|action| action.id).collect::<Vec<_>>(),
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
    };
    let mut listed: Vec<Vec<&str>> = Vec::new();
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
