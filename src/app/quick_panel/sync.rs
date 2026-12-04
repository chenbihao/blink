//! Settings surface for the independent Quick Panel WebDAV namespace.

mod transaction;

use std::{collections::BTreeMap, path::Path, sync::Mutex};

use blink_domain::{
    config_sync::{SyncError, WebDavClient, model::snapshot_digest},
    quick_panel::{
        LayoutError,
        sync::{Choice, Conflict, FORMAT_VERSION, Merge, PortableLayout, merge, readable_version},
    },
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use thiserror::Error;

use super::{
    Commit, blocking, layout_error, panel, require_panel,
    store::{StoreError, write_json},
};
use crate::app::{command_error::CommandError, config_sync_service};
use crate::domain::event_names::EventNames;
use transaction::{Context, Session, read, work};

#[derive(Debug, Error)]
enum Error {
    #[error(transparent)]
    Remote(#[from] SyncError),
    #[error("panel_sync_disabled")]
    Disabled,
    #[error("panel_sync_stale")]
    Stale,
    #[error("panel_sync_remote_invalid")]
    RemoteInvalid,
    #[error("panel_sync_storage")]
    Storage,
    #[error("panel_sync_recovery")]
    Recoverable,
    #[error("panel_sync_conditional_write")]
    ConditionalWrite,
    #[error("panel_sync_too_large")]
    TooLarge,
    #[error("panel_sync_choices")]
    InvalidChoice,
    #[error("panel_sync_layout_recovery")]
    LayoutRecovery,
}

type Result<T> = std::result::Result<T, Error>;

impl From<LayoutError> for Error {
    fn from(error: LayoutError) -> Self {
        match error {
            LayoutError::Conflict => Self::Stale,
            _ => Self::Storage,
        }
    }
}

impl From<StoreError> for Error {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::Layout(error) => error.into(),
            StoreError::RecoveryRequired => Self::LayoutRecovery,
            _ => Self::Storage,
        }
    }
}

impl From<Error> for CommandError {
    fn from(error: Error) -> Self {
        if let Error::Remote(error) = error {
            tracing::debug!(code = error.code(), "quick panel WebDAV operation failed");
            return match error {
                SyncError::SchemaTooNew { .. } => {
                    CommandError::new("panel_sync_upgrade", "panel_sync_upgrade", false)
                }
                _ => CommandError::new(error.code(), error.message(), error.retryable()),
            };
        }
        let code = error.to_string();
        if matches!(
            error,
            Error::Storage | Error::Recoverable | Error::RemoteInvalid | Error::ConditionalWrite
        ) {
            tracing::warn!(%code, "quick panel sync stopped");
        }
        CommandError::new(
            &code,
            &code,
            matches!(error, Error::Stale | Error::Storage | Error::Recoverable),
        )
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    format_version: u32,
    enabled: bool,
    device: String,
}

impl Options {
    fn load(path: &Path) -> Result<Option<Self>> {
        let result = read::<Self>(path)?;
        if result.as_ref().is_some_and(|options| {
            !readable_version(options.format_version)
                || options.device.len() != 32
                || !options
                    .device
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        }) {
            return Err(Error::Storage);
        }
        // Options kept by an earlier build are saved again in the current format.
        Ok(result.map(|mut options| {
            options.format_version = FORMAT_VERSION;
            options
        }))
    }
}

fn new_id() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| Error::Storage)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[derive(Default)]
pub(super) struct Controller {
    plan: Mutex<Option<Plan>>,
}

impl Controller {
    fn take(&self, token: &str) -> Result<Plan> {
        let mut stored = self.plan.lock().unwrap();
        if stored.as_ref().is_none_or(|plan| plan.token != token) {
            return Err(Error::Stale);
        }
        stored.take().ok_or(Error::Stale)
    }
}

struct Plan {
    token: String,
    connection: String,
    context: Context,
    direction: Option<Choice>,
    choices: BTreeMap<String, Choice>,
    allowed_choices: Vec<String>,
    candidate: Option<PortableLayout>,
}

impl Plan {
    fn build(&mut self) -> Preview<'_> {
        let remote = self.context.remote.as_ref();
        let (candidate, conflicts) =
            if let (Some(base), Some(remote)) = (&self.context.base, remote) {
                let Merge { layout, conflicts } =
                    merge(base, &self.context.local, &remote.layout, &self.choices);
                (layout, conflicts)
            } else {
                let layout = match self.direction {
                    // Taking the local layout replaces what this device shows.
                    // A section only a newer build writes is not part of that
                    // and stays as the remote has it.
                    Some(Choice::Local) => Some(PortableLayout {
                        workspaces: remote
                            .map(|remote| remote.layout.workspaces.clone())
                            .unwrap_or_default(),
                        ..self.context.local.clone()
                    }),
                    Some(Choice::Remote) => remote.map(|remote| remote.layout.clone()),
                    None => None,
                };
                (layout, Vec::new())
            };
        self.allowed_choices = conflicts
            .iter()
            .map(|conflict| conflict.key.clone())
            .collect();
        self.candidate = candidate;
        let unchanged = self.context.base.is_some()
            && self.candidate.as_ref().is_some_and(|candidate| {
                self.context.base.as_ref() == Some(candidate)
                    && *candidate == self.context.local
                    && remote.is_some_and(|remote| *candidate == remote.layout)
                    && !self.context.needs_recovery_review
            });
        Preview {
            token: &self.token,
            first: self.context.base.is_none(),
            direction: self.direction,
            remote_revision: remote.map(|remote| remote.revision()),
            local: &self.context.local,
            remote: remote.map(|remote| &remote.layout),
            upload: self
                .candidate
                .as_ref()
                .filter(|candidate| remote.is_none_or(|r| r.layout != **candidate)),
            result: self.candidate.as_ref(),
            conflicts,
            unchanged,
            recovered: self.context.recovered,
            recovery_review: self.context.needs_recovery_review,
        }
    }
}

#[derive(Serialize)]
struct Preview<'a> {
    token: &'a str,
    first: bool,
    direction: Option<Choice>,
    remote_revision: Option<u64>,
    local: &'a PortableLayout,
    remote: Option<&'a PortableLayout>,
    upload: Option<&'a PortableLayout>,
    result: Option<&'a PortableLayout>,
    conflicts: Vec<Conflict>,
    unchanged: bool,
    recovered: bool,
    recovery_review: bool,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Request {
    Status,
    SetEnabled {
        enabled: bool,
    },
    Preview,
    Resolve {
        token: String,
        direction: Option<Choice>,
        #[serde(default)]
        choices: BTreeMap<String, Choice>,
    },
    Commit {
        token: String,
    },
}

fn preview_json(plan: &mut Plan) -> Result<serde_json::Value> {
    serde_json::to_value(plan.build()).map_err(|_| Error::Storage)
}

#[tauri::command]
pub async fn quick_panel_sync(
    window: WebviewWindow,
    request: Request,
) -> std::result::Result<serde_json::Value, CommandError> {
    if window.label() != "settings" {
        return Err(CommandError::new("wrong_window", "wrong_window", false));
    }
    let notify = matches!(request, Request::Preview | Request::Commit { .. });
    let result = run(&window, request).await;
    if notify {
        // The layout may have committed even when the journal's final write
        // failed. Notify in both cases and let the panel read its revision.
        let _ =
            window
                .app_handle()
                .emit_to(super::LABEL, EventNames::QUICK_PANEL_LAYOUT_CHANGED, ());
    }
    Ok(result?)
}

async fn run(window: &WebviewWindow, request: Request) -> Result<serde_json::Value> {
    let app = window.app_handle();
    let panel = panel(app);
    let directory = panel.store.sync_directory();
    let options_path = directory.join("options.json");
    if matches!(request, Request::Status) {
        let options = work(move || Ok(Options::load(&options_path)?)).await?;
        let enabled = options.is_some_and(|options| options.enabled);
        let revision = if enabled {
            synced_revision(app, &directory).await
        } else {
            None
        };
        return Ok(serde_json::json!({ "enabled": enabled, "revision": revision }));
    }
    // Serialize against connection changes and every in-flight panel operation.
    let _gate = config_sync_service::SYNC_RUN_LOCK.lock().await;
    if let Request::SetEnabled { enabled } = request {
        work(move || {
            let mut options = match Options::load(&options_path)? {
                Some(options) => options,
                None if !enabled => return Ok(()),
                None => Options {
                    format_version: FORMAT_VERSION,
                    enabled,
                    device: new_id()?,
                },
            };
            options.enabled = enabled;
            Ok(write_json(&options_path, &options)?)
        })
        .await?;
        panel.sync.plan.lock().unwrap().take();
        return Ok(serde_json::json!({ "enabled": enabled }));
    }

    let options = work(move || Options::load(&options_path))
        .await?
        .filter(|options| options.enabled)
        .ok_or(Error::Disabled)?;
    if let Request::Resolve {
        token,
        direction,
        choices,
    } = request
    {
        let mut plan = panel.sync.take(&token)?;
        if direction.is_some()
            && (plan.context.base.is_some()
                || matches!(direction, Some(Choice::Remote)) && plan.context.remote.is_none())
            || choices
                .keys()
                .any(|key| !plan.allowed_choices.contains(key))
        {
            return Err(Error::InvalidChoice);
        }
        if direction.is_some() {
            plan.direction = direction;
        }
        plan.choices.extend(choices);
        plan.token = new_id()?;
        let (plan, value) = work(move || {
            let value = preview_json(&mut plan)?;
            Ok((plan, value))
        })
        .await?;
        panel.sync.plan.lock().unwrap().replace(plan);
        return Ok(value);
    }
    let pools = app.state::<blink_infra::data::DbPools>();
    let config = config_sync_service::connection_config(&pools.config).await?;
    let (scope, connection) = connection_keys(&config)?;
    let client = WebDavClient::for_quick_panel(config)?;
    let session = Session {
        device: options.device,
        journal: directory.join(format!("{scope}.json")),
        store: panel.store.clone(),
    };
    match request {
        Request::Preview => {
            panel.sync.plan.lock().unwrap().take();
            let context = transaction::inspect(&session, &client).await?;
            let (plan, value) = work(move || {
                let direction = context.remote.is_none().then_some(Choice::Local);
                let mut plan = Plan {
                    token: new_id()?,
                    connection,
                    context,
                    direction,
                    choices: BTreeMap::new(),
                    allowed_choices: Vec::new(),
                    candidate: None,
                };
                let value = preview_json(&mut plan)?;
                Ok((plan, value))
            })
            .await?;
            panel.sync.plan.lock().unwrap().replace(plan);
            Ok(value)
        }
        Request::Commit { token } => {
            let mut plan = panel.sync.take(&token)?;
            if plan.connection != connection {
                return Err(Error::Stale);
            }
            let candidate = plan.candidate.take().ok_or(Error::InvalidChoice)?;
            let revision = transaction::commit(&session, &client, &plan.context, candidate).await?;
            // Cards this device now has nothing to open. The settings page
            // offers to review them while the user is looking at the result.
            let store = session.store.clone();
            let unbound = work(move || Ok(store.writable_layout()?.unbound().count())).await?;
            Ok(serde_json::json!({ "revision": revision, "unbound": unbound }))
        }
        _ => unreachable!("status, enablement and resolution handled above"),
    }
}

fn connection_keys(config: &blink_domain::config_sync::WebDavConfig) -> Result<(String, String)> {
    let account =
        serde_json::to_vec(&(&config.root, &config.username)).map_err(|_| Error::Storage)?;
    let current = serde_json::to_vec(config).map_err(|_| Error::Storage)?;
    Ok((snapshot_digest(&account), snapshot_digest(&current)))
}

/// The revision this device last synced the panel at, for the connection that
/// is saved now. `None` without a saved connection or a first sync.
async fn synced_revision(app: &AppHandle, directory: &Path) -> Option<u64> {
    let pools = app.state::<blink_infra::data::DbPools>();
    let config = config_sync_service::connection_config(&pools.config)
        .await
        .ok()?;
    let (scope, _) = connection_keys(&config).ok()?;
    let path = directory.join(format!("{scope}.json"));
    work(move || Ok(transaction::synced_revision(&path)))
        .await
        .ok()
        .flatten()
}

#[tauri::command]
pub async fn quick_panel_approve_target(
    window: WebviewWindow,
    epoch: u64,
    revision: u64,
    id: u32,
) -> std::result::Result<Commit, String> {
    let state = require_panel(&window)?;
    blocking(move || {
        if !state.shown(epoch) {
            return Err("old_session".into());
        }
        let layout = state.store.writable_layout().map_err(layout_error)?;
        if layout.revision != revision {
            return Err("layout_conflict".into());
        }
        let target = layout.sync.pending_target(id).ok_or("invalid_target")?;
        let application = if matches!(
            target,
            blink_domain::quick_panel::sync::SharedTarget::Application { app_id: Some(_) }
        ) {
            let installed = blink_infra::platform::shell::scan_uwp_apps();
            target.resolve_application(installed.iter().map(|(_, path)| path.as_str()))
        } else {
            None
        };
        if !state.shown(epoch) {
            return Err("old_session".into());
        }
        let layout = state
            .store
            .replace_layout(revision, |layout| {
                layout.approve_shared_target(id, application)
            })
            .map_err(layout_error)?;
        // Approving re-decides a binding, which leaves nothing to undo.
        Ok(Commit {
            layout,
            focus: Some(id),
            undo: None,
            reverted: None,
        })
    })
    .await
}
