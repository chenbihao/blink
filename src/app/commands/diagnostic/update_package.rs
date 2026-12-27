//! 一键更新的安装包传输。检查清单与传输安装包有各自的超时策略。
use std::path::Path;
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use minisign_verify::{PublicKey, Signature};
use tauri::Emitter;
use tokio::time::Instant;

use crate::infra::net::{self, RequestCategory};
use crate::infra::utils::download::{self, AttemptError, StreamLimits};
use crate::infra::utils::mirrors::{self, DownloadCandidate};

const REPO: &str = env!("CARGO_PKG_REPOSITORY");

/// 手动下载固定指向本仓库对应的 tag，不取镜像返回的外链或会漂移的 latest。
pub(super) fn release_url(version: &str) -> Option<String> {
    let version = semver::Version::parse(version).ok()?;
    Some(format!(
        "{}/releases/tag/v{version}",
        REPO.trim_end_matches('/')
    ))
}

#[derive(Clone, Default, serde::Serialize)]
pub(super) struct Progress {
    stage: &'static str,
    source: Option<String>,
    attempt: usize,
    attempts: usize,
    downloaded: u64,
    total: Option<u64>,
    bytes_per_second: Option<u64>,
    manual_url: Option<String>,
    error: Option<String>,
}

impl Progress {
    fn emit(&self, app: &tauri::AppHandle) {
        if let Err(e) = app.emit(
            crate::infra::event_names::EventNames::UPDATE_INSTALL_PROGRESS,
            self,
        ) {
            tracing::debug!(%e, stage = self.stage, "推送更新进度失败");
        }
    }

    pub(super) fn failed(&mut self, app: &tauri::AppHandle, error: String) {
        tracing::warn!(%error, source = ?self.source, "install_update: 下载或安装失败");
        self.stage = "failed";
        self.error = Some(error);
        self.emit(app);
    }

    pub(super) async fn download_and_install(
        &mut self,
        app: &tauri::AppHandle,
        update: tauri_plugin_updater::Update,
    ) -> Result<(), String> {
        self.manual_url = release_url(&update.version);
        // xtask 只发布本仓库的版本化资产。显示和记录的候选仅含本地规划的主机名。
        let prefix = format!(
            "{}/releases/download/v{}/",
            REPO.trim_end_matches('/'),
            update.version
        );
        if !update.download_url.as_str().starts_with(&prefix)
            || update.download_url.query().is_some()
            || update.download_url.fragment().is_some()
        {
            return Err("更新包地址无效".into());
        }
        let candidates = mirrors::download_candidates_with_preference(
            update.download_url.as_str(),
            mirrors::prefer_cn_mirror(),
        );
        let path = std::env::temp_dir().join(format!("blink-updater-{}.part", std::process::id()));
        let result = self.download(&candidates, &path, |p| p.emit(app)).await;
        let _ = tokio::fs::remove_file(&path).await;
        let bytes = result?;

        // updater 2.13 的验签位于 Update::download，单独调用 install 不会再验。
        // 只校验和安装内存里的同一份字节，绝不重新读取可被替换的暂存文件。
        self.stage = "verifying";
        self.emit(app);
        let config: tauri_plugin_updater::Config = app
            .config()
            .plugins
            .0
            .get("updater")
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .ok_or("更新签名配置无效")?;
        let signature = update.signature.clone();
        let version = update.version.clone();
        let bytes = tokio::task::spawn_blocking(move || {
            verify_package(&bytes, &signature, &config, &version).map(|()| bytes)
        })
        .await
        .map_err(|_| "更新包校验任务失败")??;

        self.stage = "installing";
        self.emit(app);
        tokio::task::spawn_blocking(move || update.install(bytes))
            .await
            .map_err(|_| "启动安装器失败")?
            .map_err(|e| format!("安装失败: {e}"))
    }

    async fn download(
        &mut self,
        candidates: &[DownloadCandidate],
        path: &Path,
        mut notify: impl FnMut(&Self) + Send,
    ) -> Result<Vec<u8>, String> {
        // Update 客户端的 10s 总时限只适合元数据，会截断仍在流动的安装包。
        let client = net::client(RequestCategory::Download);
        let limits = StreamLimits {
            request_timeout: Duration::from_secs(60),
            stall_timeout: Duration::from_secs(60),
            max_bytes: Some(download::UPDATE_PACKAGE_MAX_BYTES),
            deadline: None,
        };
        let mut last_error = String::from("无可用下载源");
        self.attempts = candidates.len();
        for (index, candidate) in candidates.iter().enumerate() {
            self.attempt = index + 1;
            self.source = reqwest::Url::parse(&candidate.url)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned));
            self.stage = "connecting";
            self.downloaded = 0;
            self.total = None;
            self.bytes_per_second = None;
            notify(self);
            tracing::debug!(source = ?self.source, attempt = self.attempt, "连接更新下载源");
            let mut bytes = Vec::new();
            let mut last_emit = None;
            let started = Instant::now();
            let mut sample = (started, 0);
            let result = download::stream_to_file(
                &client,
                &candidate.url,
                path,
                &limits,
                None,
                |written, total| {
                    self.downloaded = written;
                    self.total = total;
                    let now = Instant::now();
                    if written == 0 {
                        sample = (now, 0);
                        return;
                    }
                    if last_emit
                        .is_some_and(|last| now.duration_since(last) < Duration::from_millis(200))
                    {
                        return;
                    }
                    let elapsed = now.duration_since(sample.0);
                    if elapsed >= Duration::from_secs(1) {
                        self.bytes_per_second =
                            Some(((written - sample.1) as f64 / elapsed.as_secs_f64()) as u64);
                        sample = (now, written);
                    }
                    last_emit = Some(now);
                    self.stage = "downloading";
                    notify(self);
                },
                |chunk| bytes.extend_from_slice(chunk),
            )
            .await;
            match result {
                Ok(outcome) => {
                    tracing::info!(source = ?self.source, bytes = outcome.bytes,
                        speed = %download::format_speed(outcome.bytes, outcome.elapsed), "更新安装包下载完成");
                    return Ok(bytes);
                }
                Err(AttemptError::Retryable { reason }) => {
                    tracing::warn!(source = ?self.source, downloaded = self.downloaded,
                        elapsed = ?started.elapsed(), error = %reason, "更新安装包下载失败");
                    last_error = reason;
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        Err(last_error)
    }
}

fn verify_package(
    bytes: &[u8],
    signature: &str,
    config: &tauri_plugin_updater::Config,
    version: &str,
) -> Result<(), &'static str> {
    let decode = |s: &str| {
        STANDARD
            .decode(s.trim())
            .ok()
            .and_then(|v| String::from_utf8(v).ok())
    };
    let key = decode(&config.pubkey)
        .and_then(|s| PublicKey::decode(&s).ok())
        .ok_or("更新签名公钥无效")?;
    let signature = decode(signature)
        .and_then(|s| Signature::decode(&s).ok())
        .ok_or("更新包签名格式无效")?;
    key.verify(bytes, &signature, true)
        .map_err(|_| "更新包签名校验未通过")?;
    let signed = signature
        .trusted_comment()
        .split('\t')
        .find_map(|s| s.strip_prefix("version:"));
    match signed {
        Some(value) if value.trim_start_matches('v') != version => Err("更新包签名版本不匹配"),
        None if config.require_signed_version => Err("更新包签名缺少版本"),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infra::utils::mirrors::CandidateKind;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn manual_page_pins_official_release_including_prerelease() {
        assert_eq!(
            release_url("0.31.28-beta.1").unwrap(),
            format!("{REPO}/releases/tag/v0.31.28-beta.1")
        );
        assert!(release_url("../unexpected").is_none());
    }

    #[test]
    fn signature_covers_bytes_and_announced_version() {
        // 使用一次性测试密钥由 tauri signer sign --app-version 1.2.3 生成。
        let config: tauri_plugin_updater::Config = serde_json::from_value(serde_json::json!({
            "pubkey": "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDJBQUZCMTA5ODQ0NjQ0MTQKUldRVVJFYUVDYkd2S21qY0l1L1UrMThObFAxL3hIMFdwajk1VElrSVhhQW51eVc0ZUJONyt3M2gK",
            "requireSignedVersion": true
        })).unwrap();
        let sig = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVRVVJFYUVDYkd2S24yNURBRGw5RjgzbUpiZEJVdCtWaGhZQ1hlcU5lTEs5NDZtdTA4YkJpMlNjYkgzV0Q5R0todHNZMHhGYlpGQ2Y4eXlRbkhuY2FaQTl3Z1NrQWVlNlFvPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk4Mzg1NjYzCWZpbGU6c2FtcGxlLmJpbgl2ZXJzaW9uOjEuMi4zClZTajlUSHhPbVNjR1Y5QkFVeFI1VHBPS1dkRm5lQ3FVb3MraENRZ29rY1RKNTR5bnBzRFJpSlV6dmRiUFcvRDhWa0ZqTXoydTdicDdJaEpMZHNDYUJBPT0K";
        let bytes = b"blink test package";
        verify_package(bytes, sig, &config, "1.2.3").unwrap();
        assert!(verify_package(b"changed", sig, &config, "1.2.3").is_err());
        assert!(verify_package(bytes, sig, &config, "1.2.4").is_err());
        assert!(verify_package(bytes, "invalid", &config, "1.2.3").is_err());
    }

    #[test]
    #[ignore = "需本机 cargo xtask release 生成的已签名安装包与 latest.json"]
    fn verify_local_release_without_installing() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let bundle = root.join("target/release/bundle");
        let read_json = |path| {
            serde_json::from_slice::<serde_json::Value>(&std::fs::read(path).unwrap()).unwrap()
        };
        let app = read_json(root.join("tauri.conf.json"));
        let config = serde_json::from_value(app["plugins"]["updater"].clone()).unwrap();
        let manifest = read_json(bundle.join("latest.json"));
        let version = semver::Version::parse(manifest["version"].as_str().unwrap())
            .unwrap()
            .to_string();
        let asset = &manifest["platforms"]["windows-x86_64"];
        let name = format!("Blink_{version}_x64-setup.exe");
        assert_eq!(
            asset["url"],
            format!("{REPO}/releases/download/v{version}/{name}")
        );
        let bytes = std::fs::read(bundle.join("nsis").join(name)).unwrap();
        verify_package(
            &bytes,
            asset["signature"].as_str().unwrap(),
            &config,
            &version,
        )
        .unwrap();
    }

    #[tokio::test]
    async fn interrupted_source_resets_progress_and_next_body_can_exceed_ten_seconds() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let candidate = DownloadCandidate {
            url: format!(
                "http://{}/test?private=token",
                listener.local_addr().unwrap()
            ),
            kind: CandidateKind::Official,
        };
        let candidates = [candidate.clone(), candidate];
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("package.part");
        let received = tokio::sync::Notify::new();
        let server = async {
            for first in [true, false] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = [0; 2048];
                socket.read(&mut buf).await.unwrap();
                socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 1103\r\nConnection: close\r\n\r\n",
                    )
                    .await
                    .unwrap();
                if first {
                    socket.write_all(b"bad").await.unwrap();
                    continue;
                }
                socket.write_all(b"abc").await.unwrap();
                received.notified().await;
                // 收到首块后推进虚拟时钟；此时客户端总超时已经开始计时。
                tokio::time::pause();
                tokio::time::advance(Duration::from_secs(11)).await;
                tokio::time::resume();
                socket.write_all(&[42; 1100]).await.unwrap();
            }
        };
        let mut events = Vec::new();
        let mut progress = Progress::default();
        let download = progress.download(&candidates, &path, |p| {
            if p.attempt == 2 && p.downloaded == 3 {
                received.notify_one();
            }
            events.push(serde_json::to_value(p).unwrap());
        });
        let ((), result) = tokio::time::timeout(Duration::from_secs(20), async {
            tokio::join!(server, download)
        })
        .await
        .unwrap();
        let expected = [b"abc".as_slice(), &[42; 1100]].concat();
        assert_eq!(result.unwrap(), expected);
        assert_eq!(std::fs::read(path).unwrap(), expected);
        assert_eq!(events[0]["stage"], "connecting");
        assert!(
            events
                .iter()
                .all(|e| e["source"] == "127.0.0.1" && e["attempts"] == 2)
        );
        let second = events.iter().find(|e| e["attempt"] == 2).unwrap();
        assert_eq!(second["stage"], "connecting");
        assert_eq!(second["downloaded"], 0);
        assert!(second["total"].is_null() && second["bytes_per_second"].is_null());
        let last = events.last().unwrap();
        assert_eq!(last["stage"], "downloading");
        assert_eq!(last["downloaded"], 1103);
        assert!(last["bytes_per_second"].as_u64().unwrap() > 0);
    }
}
