//! 图片编辑会话核心的行为测试：宿主用记录桩，覆盖目标绑定、同源聚焦、重复确认、
//! 提交失败重试、显式输出、取消、迟到的旧会话请求与提交/取消串行（phase 0.31 §6.1）。

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::{
    CommitTarget, EditorSource, ImageEditorError, OpenImageEditorError, OpenOutcome,
    OutputError, SessionKey, session,
};
use crate::app::command_error::CommandError;

const PNG: &[u8] = &[0x89, 0x50, 0x4E, 0x47, 1, 2, 3];

fn clipboard() -> CommitTarget {
    CommitTarget::Clipboard
}

fn pin(version: u64) -> CommitTarget {
    CommitTarget::Pin {
        label: "pin-1".into(),
        session: 7,
        version,
    }
}

fn panel(version: u64) -> CommitTarget {
    CommitTarget::PanelImage { id: 3, version }
}

fn key(ref_: &str, generation: u64) -> SessionKey {
    SessionKey {
        session_ref: ref_.into(),
        generation,
    }
}

/// 记录桩：记下宿主被要求做的事，按预设让某一步失败或停在半途。
struct RecordingHost {
    shown: Mutex<Vec<(SessionKey, CommitTarget, &'static str, Option<String>)>>,
    commits: Mutex<Vec<(CommitTarget, usize)>>,
    finished: AtomicUsize,
    focused: AtomicUsize,
    payload_alive: AtomicBool,
    fail_show: AtomicBool,
    fail_commit: Mutex<Option<ImageEditorError>>,
    /// 提交在这里等放行（零额度）：用来把一次提交停在半途。
    commit_permits: tokio::sync::Semaphore,
}

impl RecordingHost {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            shown: Mutex::new(Vec::new()),
            commits: Mutex::new(Vec::new()),
            finished: AtomicUsize::new(0),
            focused: AtomicUsize::new(0),
            payload_alive: AtomicBool::new(true),
            fail_show: AtomicBool::new(false),
            fail_commit: Mutex::new(None),
            commit_permits: tokio::sync::Semaphore::new(0),
        })
    }

    fn current(&self) -> Option<SessionKey> {
        self.shown
            .lock()
            .unwrap()
            .last()
            .map(|(key, _, _, _)| key.clone())
    }

    fn finish_count(&self) -> usize {
        self.finished.load(Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl session::ImageEditorHost for RecordingHost {
    async fn commit(&self, target: &CommitTarget, png: Vec<u8>) -> Result<(), ImageEditorError> {
        // 先记下这次尝试：停在半途的提交也算“到了宿主”。
        self.commits
            .lock()
            .unwrap()
            .push((target.clone(), png.len()));
        self.commit_permits.acquire().await.unwrap().forget();
        match self.fail_commit.lock().unwrap().clone() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn show(
        &self,
        _png: Vec<u8>,
        session: &SessionKey,
        target: &CommitTarget,
        source: EditorSource<'_>,
    ) -> Result<(), OpenImageEditorError> {
        if self.fail_show.load(Ordering::SeqCst) {
            return Err(OpenImageEditorError::Show("窗口打不开".into()));
        }
        let pin_label = match source {
            EditorSource::Pin(label) => Some(label.to_string()),
            _ => None,
        };
        self.shown.lock().unwrap().push((
            session.clone(),
            target.clone(),
            source.kind(),
            pin_label,
        ));
        self.payload_alive.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn focus(&self) {
        self.focused.fetch_add(1, Ordering::SeqCst);
    }

    fn payload_alive(&self) -> bool {
        self.payload_alive.load(Ordering::SeqCst)
    }

    async fn finish(&self) {
        self.finished.fetch_add(1, Ordering::SeqCst);
    }
}

/// 每个用例的有界等待：卡住即失败，不把超时当成功。
async fn bounded<F: std::future::Future>(future: F) -> F::Output {
    tokio::time::timeout(std::time::Duration::from_secs(5), future)
        .await
        .expect("会话操作应在限时内完成")
}

#[tokio::test]
async fn opening_binds_a_session_with_its_commit_target() {
    let sessions = session::ImageEditorSessions::default();
    let host = RecordingHost::new();
    assert!(!sessions.is_active());

    let first = bounded(sessions.open(PNG.to_vec(), EditorSource::Stored, panel(4), &*host))
        .await
        .unwrap();
    assert_eq!(first, OpenOutcome::Started);
    assert!(sessions.is_active());
    // 克隆出来再断言：守卫若借给长命变量，后面宿主再记一笔就会在同一把锁上卡死。
    let bound = host.shown.lock().unwrap()[0].clone();
    assert_eq!(bound.1, panel(4), "提交目标随会话由宿主保存");
    assert_eq!(bound.2, "history", "面板图片是已存储的图片");
    assert_eq!(bound.3, None);
    assert!(bound.0.session_ref.starts_with("ie_"));
    assert_eq!(bound.0.generation, 1);

    // 会话标识随编辑器窗口复用而更新：下一次打开是新身份。
    sessions.cancel(&bound.0, &*host).await;
    bounded(sessions.open(PNG.to_vec(), EditorSource::Clipboard, clipboard(), &*host)).await.unwrap();
    let again = host.shown.lock().unwrap()[1].clone();
    assert_eq!(again.0.generation, 2);
    assert_ne!(again.0.session_ref, bound.0.session_ref);
    assert_eq!((again.2, again.3.clone()), ("clipboard", None));

    sessions.cancel(&again.0, &*host).await;
    bounded(sessions.open(PNG.to_vec(), EditorSource::Pin("pin-1"), pin(9), &*host)).await.unwrap();
    let from_pin = host.shown.lock().unwrap()[2].clone();
    assert_eq!((from_pin.2, from_pin.3.clone()), ("pin", Some("pin-1".into())));
    assert_eq!(from_pin.1, pin(9));
}

#[test]
fn open_decides_by_source_identity_and_version() {
    use session::{OpenDecision, decide_open};
    assert_eq!(decide_open(None, &clipboard()), OpenDecision::Create);
    assert_eq!(decide_open(Some(&pin(4)), &pin(4)), OpenDecision::Activate);
    assert_eq!(decide_open(Some(&panel(4)), &panel(4)), OpenDecision::Activate);
    // 同一条目换了版本，或换了条目：都是别的来源，不替换正在编辑的内容。
    assert_eq!(decide_open(Some(&panel(4)), &panel(5)), OpenDecision::Keep);
    assert_eq!(decide_open(Some(&panel(4)), &clipboard()), OpenDecision::Keep);
    // 贴图换了图片版本或窗口会话（回收后复用的标签）：别的来源。
    assert_eq!(decide_open(Some(&pin(4)), &pin(5)), OpenDecision::Keep);
    let reused = CommitTarget::Pin {
        label: "pin-1".into(),
        session: 8,
        version: 4,
    };
    assert_eq!(decide_open(Some(&pin(4)), &reused), OpenDecision::Keep);
    // 剪贴板与图片文件是一次性任务，没有稳定身份：再次打开不当作同一来源。
    assert_eq!(decide_open(Some(&clipboard()), &clipboard()), OpenDecision::Keep);
}

#[tokio::test]
async fn the_same_source_focuses_the_editor_and_other_sources_keep_the_editing() {
    let sessions = session::ImageEditorSessions::default();
    let host = RecordingHost::new();
    bounded(sessions.open(PNG.to_vec(), EditorSource::Pin("pin-1"), pin(4), &*host))
        .await
        .unwrap();

    let again = bounded(sessions.open(PNG.to_vec(), EditorSource::Pin("pin-1"), pin(4), &*host))
        .await
        .unwrap();
    assert_eq!(again, OpenOutcome::Reactivated);
    assert_eq!(host.focused.load(Ordering::SeqCst), 1);

    let other = bounded(sessions.open(PNG.to_vec(), EditorSource::Stored, panel(1), &*host))
        .await
        .unwrap();
    assert_eq!(other, OpenOutcome::Kept);
    assert_eq!(host.focused.load(Ordering::SeqCst), 2, "两种结果都把现有编辑器带到前台");
    assert_eq!(host.shown.lock().unwrap().len(), 1, "没有新建会话");

    // 正在编辑的那一次仍可提交：它的内容和目标都没被后来的请求替换。
    let editing = host.current().unwrap();
    host.commit_permits.add_permits(1);
    bounded(sessions.commit(&editing, PNG.to_vec(), &*host)).await.unwrap();
    assert_eq!(
        host.commits.lock().unwrap().as_slice(),
        [(pin(4), PNG.len())]
    );
}

#[tokio::test]
async fn a_failed_open_leaves_no_session_behind() {
    let sessions = session::ImageEditorSessions::default();
    let host = RecordingHost::new();
    host.fail_show.store(true, Ordering::SeqCst);
    let error = bounded(sessions.open(PNG.to_vec(), EditorSource::Stored, clipboard(), &*host))
        .await
        .unwrap_err();
    assert!(matches!(error, OpenImageEditorError::Show(_)));
    assert!(!sessions.is_active(), "开窗失败的会话已回滚");
    assert_eq!(host.finish_count(), 0);

    host.fail_show.store(false, Ordering::SeqCst);
    assert_eq!(
        bounded(sessions.open(PNG.to_vec(), EditorSource::Stored, clipboard(), &*host))
            .await
            .unwrap(),
        OpenOutcome::Started
    );
}

#[tokio::test]
async fn confirm_writes_to_the_bound_target_and_ends_the_session() {
    for (target, source_kind) in [(clipboard(), "history"), (pin(4), "pin"), (panel(4), "history")] {
        let sessions = session::ImageEditorSessions::default();
        let host = RecordingHost::new();
        let source = match source_kind {
            "pin" => EditorSource::Pin("pin-1"),
            _ => EditorSource::Stored,
        };
        bounded(sessions.open(PNG.to_vec(), source, target.clone(), &*host))
            .await
            .unwrap();
        let editing = host.current().unwrap();
        host.commit_permits.add_permits(1);
        bounded(sessions.commit(&editing, PNG.to_vec(), &*host))
            .await
            .unwrap();
        assert_eq!(
            host.commits.lock().unwrap().as_slice(),
            [(target, PNG.len())]
        );
        assert_eq!(host.finish_count(), 1, "确认后编辑器窗口收尾");
        assert!(!sessions.is_active());
    }
}

#[tokio::test]
async fn a_repeated_confirmation_writes_at_most_once() {
    let sessions = session::ImageEditorSessions::default();
    let host = RecordingHost::new();
    bounded(sessions.open(PNG.to_vec(), EditorSource::Stored, panel(4), &*host))
        .await
        .unwrap();
    let editing = host.current().unwrap();
    host.commit_permits.add_permits(1);
    bounded(sessions.commit(&editing, PNG.to_vec(), &*host))
        .await
        .unwrap();

    // 双击、或响应丢失后的重试：同一会话再次确认不再写入，也不报失效。
    // （不放行写入：重复确认根本到不了宿主。）
    bounded(sessions.commit(&editing, PNG.to_vec(), &*host))
        .await
        .unwrap();
    assert_eq!(host.commits.lock().unwrap().len(), 1);
    assert_eq!(host.finish_count(), 1, "收尾只做一次");

    // 别的会话不能借这次幂等：认不出的一律是失效会话。
    assert_eq!(
        bounded(sessions.commit(&key("ie_old", 0), PNG.to_vec(), &*host))
            .await
            .unwrap_err(),
        ImageEditorError::StaleSession
    );
}

#[tokio::test]
async fn a_failed_confirm_keeps_the_editing_for_a_retry() {
    let sessions = session::ImageEditorSessions::default();
    let host = RecordingHost::new();
    bounded(sessions.open(PNG.to_vec(), EditorSource::Stored, panel(4), &*host))
        .await
        .unwrap();
    let editing = host.current().unwrap();

    // 侧栏写盘失败：可重试的失败。
    *host.fail_commit.lock().unwrap() = Some(ImageEditorError::Storage("disk full".into()));
    host.commit_permits.add_permits(1);
    let error = bounded(sessions.commit(&editing, PNG.to_vec(), &*host))
        .await
        .unwrap_err();
    assert_eq!(error, ImageEditorError::Storage("disk full".into()));
    assert!(sessions.is_active(), "提交失败保留会话与编辑内容");
    assert_eq!(host.finish_count(), 0, "窗口不收尾");

    // 条目在编辑期间被改动：冲突同样保留编辑内容，之后仍可显式输出。
    *host.fail_commit.lock().unwrap() = Some(ImageEditorError::Conflict {
        target: "panel_image",
        reason: "entry_changed",
    });
    host.commit_permits.add_permits(1);
    assert!(matches!(
        bounded(sessions.commit(&editing, PNG.to_vec(), &*host)).await.unwrap_err(),
        ImageEditorError::Conflict { .. }
    ));
    assert!(sessions.is_active());

    // 可恢复的失败重试即成功，之后正常结束。
    *host.fail_commit.lock().unwrap() = None;
    host.commit_permits.add_permits(1);
    bounded(sessions.commit(&editing, PNG.to_vec(), &*host))
        .await
        .unwrap();
    assert_eq!(host.commits.lock().unwrap().len(), 3);
    assert!(!sessions.is_active());
    assert_eq!(host.finish_count(), 1);
}

#[tokio::test]
async fn requests_from_an_ended_or_replaced_session_are_rejected() {
    let sessions = session::ImageEditorSessions::default();
    let host = RecordingHost::new();
    bounded(sessions.open(PNG.to_vec(), EditorSource::Pin("pin-1"), pin(4), &*host))
        .await
        .unwrap();
    let first = host.current().unwrap();
    bounded(sessions.cancel(&first, &*host)).await;

    // 旧窗口的确认晚到：会话已结束。
    assert_eq!(
        bounded(sessions.commit(&first, PNG.to_vec(), &*host))
            .await
            .unwrap_err(),
        ImageEditorError::StaleSession
    );
    assert!(host.commits.lock().unwrap().is_empty());

    // 编辑器窗口被复用给新的会话后，旧会话的请求仍然只属于旧会话。
    bounded(sessions.open(PNG.to_vec(), EditorSource::Stored, panel(2), &*host))
        .await
        .unwrap();
    let second = host.current().unwrap();
    assert_ne!(first, second);
    assert_eq!(
        bounded(sessions.commit(&first, PNG.to_vec(), &*host))
            .await
            .unwrap_err(),
        ImageEditorError::StaleSession
    );
    let ran = AtomicBool::new(false);
    let stale = bounded(sessions.output(&first, &*host, async {
        ran.store(true, Ordering::SeqCst);
        Ok::<(), std::convert::Infallible>(())
    }))
    .await;
    assert_eq!(stale, Err(OutputError::Stale));
    assert!(!ran.load(Ordering::SeqCst), "失效会话的输出不执行");
    assert!(sessions.is_active(), "新会话不受旧请求影响");
    assert_eq!(host.finish_count(), 1);
}

#[tokio::test]
async fn explicit_outputs_end_the_session_only_once_they_complete() {
    let sessions = session::ImageEditorSessions::default();
    let host = RecordingHost::new();
    bounded(sessions.open(PNG.to_vec(), EditorSource::Stored, clipboard(), &*host))
        .await
        .unwrap();
    let editing = host.current().unwrap();

    // 用户在另存为对话框里按了取消：什么都没发生，编辑内容仍在。
    let cancelled = bounded(sessions.output(&editing, &*host, async {
        Err::<(), _>("用户取消了保存")
    }))
    .await;
    assert_eq!(cancelled, Err(OutputError::Failed("用户取消了保存")));
    assert!(sessions.is_active());
    assert_eq!(host.finish_count(), 0);

    // 写盘失败同样保留会话，可以再试或改用复制。
    let failed = bounded(sessions.output(&editing, &*host, async {
        Err::<String, _>("disk full".to_string())
    }))
    .await;
    assert_eq!(failed, Err(OutputError::Failed("disk full".to_string())));
    assert!(sessions.is_active());

    let saved = bounded(sessions.output(&editing, &*host, async {
        Ok::<_, std::convert::Infallible>(r"D:\pics\a.png".to_string())
    }))
    .await;
    assert_eq!(saved, Ok(r"D:\pics\a.png".to_string()));
    assert!(!sessions.is_active());
    assert_eq!(host.finish_count(), 1);
}

#[tokio::test]
async fn a_late_cancel_does_not_close_a_newer_session() {
    let sessions = session::ImageEditorSessions::default();
    let host = RecordingHost::new();
    bounded(sessions.open(PNG.to_vec(), EditorSource::Pin("pin-1"), pin(4), &*host))
        .await
        .unwrap();
    let first = host.current().unwrap();
    bounded(sessions.cancel(&first, &*host)).await;
    assert_eq!(host.finish_count(), 1);

    bounded(sessions.open(PNG.to_vec(), EditorSource::Stored, panel(2), &*host))
        .await
        .unwrap();
    // 旧会话的取消晚到：窗口里现在是新的编辑，不能被它关掉。
    bounded(sessions.cancel(&first, &*host)).await;
    assert!(sessions.is_active());
    assert_eq!(host.finish_count(), 1);

    let current = host.current().unwrap();
    bounded(sessions.cancel(&current, &*host)).await;
    assert!(!sessions.is_active());
    assert_eq!(host.finish_count(), 2);
    // 已经没有会话时再取消：幂等。
    bounded(sessions.cancel(&current, &*host)).await;
    assert_eq!(host.finish_count(), 2);
}

#[tokio::test]
async fn a_session_whose_window_was_closed_elsewhere_does_not_block_the_next_open() {
    let sessions = session::ImageEditorSessions::default();
    let host = RecordingHost::new();
    bounded(sessions.open(PNG.to_vec(), EditorSource::Stored, panel(4), &*host))
        .await
        .unwrap();
    // 看门狗等收尾路径关掉了窗口、释放了载荷，会话槽还留着。
    let orphan = host.current().unwrap();
    host.payload_alive.store(false, Ordering::SeqCst);
    assert!(sessions.is_active());
    assert!(matches!(
        bounded(sessions.commit(&orphan, PNG.to_vec(), &*host)).await,
        Err(ImageEditorError::StaleSession)
    ));
    let output = bounded(sessions.output(&orphan, &*host, async {
        panic!("遗留会话不能再写出图片");
        #[allow(unreachable_code)]
        Ok::<(), ()>(())
    })).await;
    assert_eq!(output, Err(OutputError::Stale));
    bounded(sessions.cancel(&orphan, &*host)).await;

    let outcome = bounded(sessions.open(PNG.to_vec(), EditorSource::Stored, clipboard(), &*host))
        .await
        .unwrap();
    assert_eq!(outcome, OpenOutcome::Started, "遗留的会话不把新的打开判成已有会话");
    assert_eq!(host.finish_count(), 0, "遗留会话不能隐藏复用窗口");
    assert_eq!(host.shown.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn commit_and_cancel_are_serialized() {
    let sessions = Arc::new(session::ImageEditorSessions::default());
    let host = RecordingHost::new();
    bounded(sessions.open(PNG.to_vec(), EditorSource::Stored, clipboard(), &*host))
        .await
        .unwrap();
    let editing = host.current().unwrap();

    // 一次提交停在宿主的写入里；此时到达的取消必须等它结束。
    let committing = tokio::spawn({
        let (sessions, host, editing) = (sessions.clone(), host.clone(), editing.clone());
        async move { bounded(sessions.commit(&editing, PNG.to_vec(), &*host)).await }
    });
    let cancelling = tokio::spawn({
        let (sessions, host, editing) = (sessions.clone(), host.clone(), editing.clone());
        async move { bounded(sessions.cancel(&editing, &*host)).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert!(!cancelling.is_finished(), "提交在途时取消不能先清掉会话");
    assert!(!committing.is_finished());
    assert_eq!(host.finish_count(), 0);

    host.commit_permits.add_permits(1);
    committing.await.unwrap().unwrap();
    cancelling.await.unwrap();
    assert_eq!(host.commits.lock().unwrap().len(), 1);
    assert_eq!(host.finish_count(), 1, "提交收尾一次；随后的取消发现会话已结束，不再收尾");
    assert!(!sessions.is_active());
}

#[test]
fn the_target_kind_reaches_the_frontend_as_a_stable_tag() {
    for (target, kind) in [
        (clipboard(), "clipboard"),
        (pin(4), "pin"),
        (panel(4), "panel_image"),
    ] {
        assert_eq!(target.kind(), kind);
        assert_eq!(
            serde_json::to_value(&target).unwrap()["kind"],
            kind,
            "wire 标签与交给前端的种类一致"
        );
    }
    // 目标身份留在宿主：wire 上带的是完整的条目与版本。
    assert_eq!(
        serde_json::to_value(panel(4)).unwrap(),
        serde_json::json!({"kind": "panel_image", "id": 3, "version": 4})
    );
}

#[test]
fn errors_reach_the_frontend_as_codes_it_can_act_on() {
    let stale = ImageEditorError::StaleSession.into_command_error();
    assert_eq!(stale.code, "stale_session");
    assert!(!stale.retryable);

    let conflict = ImageEditorError::Conflict {
        target: "pin",
        reason: "image_changed",
    }
    .into_command_error();
    assert_eq!(conflict.code, "conflict");
    assert_eq!(
        conflict.detail,
        Some(serde_json::json!({"target": "pin", "reason": "image_changed"}))
    );
    assert!(!conflict.retryable, "内容变了不是重试能解决的");

    let storage = ImageEditorError::Storage("disk full".into()).into_command_error();
    assert!(storage.retryable, "写盘失败可重试");
    let clipboard = ImageEditorError::Clipboard("busy".into()).into_command_error();
    assert_eq!(clipboard.code, "clipboard_error");
    assert!(clipboard.retryable);

    // 打开失败的错误码与 0.20.4 起一致。
    let recording = OpenImageEditorError::Recording.into_command_error();
    assert_eq!(recording.code, "recording_overlay");
    let begin = OpenImageEditorError::Begin("too large".into()).into_command_error();
    assert_eq!(begin.code, "internal_error");
    let show: CommandError = OpenImageEditorError::Show("hwnd".into()).into_command_error();
    assert_eq!(show.code, "internal_error");
}

#[tokio::test]
async fn session_refs_are_opaque_and_unique() {
    let sessions = session::ImageEditorSessions::default();
    let host = RecordingHost::new();
    let mut keys = Vec::new();
    for _ in 0..3 {
        bounded(sessions.open(PNG.to_vec(), EditorSource::Stored, clipboard(), &*host))
            .await
            .unwrap();
        let key = host.current().unwrap();
        sessions.cancel(&key, &*host).await;
        keys.push(key);
    }
    let refs: std::collections::HashSet<String> =
        keys.iter().map(|key| key.session_ref.clone()).collect();
    assert_eq!(refs.len(), keys.len());
    for (index, key) in keys.iter().enumerate() {
        assert!(
            key.session_ref.starts_with("ie_")
                && key.session_ref.len() == "ie_".len() + 16 + 4
                && key.session_ref["ie_".len()..]
                    .chars()
                    .all(|c| c.is_ascii_hexdigit()),
            "会话引用不含目标身份，也不可猜测: {}",
            key.session_ref
        );
        assert_eq!(key.generation, index as u64 + 1, "generation 随窗口复用单调前移");
    }
}
