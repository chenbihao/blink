use std::{path::Path, sync::Arc};

use blink_domain::{
    quick_panel::{PinCandidate, Target, display_title},
    search::SearchService,
};
use serde::{Deserialize, Serialize};
use tauri::{Manager, WebviewWindow, ipc::Channel};
use tokio_util::sync::CancellationToken;

use super::{Selection, Stage, blocking, require_panel, resolve_path};

#[derive(Default)]
pub(super) struct PanelSearch {
    seq: u64,
    active: Option<ActiveSearch>,
}

#[derive(Default)]
struct ActiveSearch {
    cancel: CancellationToken,
    results: Vec<PinCandidate>,
}

impl PanelSearch {
    pub(super) fn cancel(&mut self, seq: u64) {
        if seq >= self.seq {
            self.seq = seq;
            if let Some(active) = self.active.take() {
                active.cancel.cancel();
            }
        }
    }

    fn begin(&mut self, seq: u64) -> Option<CancellationToken> {
        if seq <= self.seq {
            return None;
        }
        self.cancel(seq);
        let active = ActiveSearch::default();
        let cancel = active.cancel.clone();
        self.active = Some(active);
        Some(cancel)
    }

    fn active(&mut self, seq: u64) -> Option<&mut ActiveSearch> {
        (self.seq == seq).then_some(())?;
        self.active.as_mut()
    }
}

#[derive(Serialize)]
pub(crate) struct Batch {
    seq: u64,
    offset: usize,
    files: bool,
    results: Vec<PinCandidate>,
}

#[tauri::command]
pub async fn quick_panel_search(
    window: WebviewWindow,
    epoch: u64,
    seq: u64,
    query: String,
    batch: Channel<Batch>,
) -> Result<(), String> {
    let panel = require_panel(&window)?;
    if query.len() > 8192 {
        return Err("invalid_target".into());
    }
    let cancel = {
        let mut session = panel.session.lock().unwrap();
        if session.epoch != epoch || session.stage != Stage::Shown {
            return Err("old_session".into());
        }
        session.search.begin(seq).ok_or("old_session")?
    };
    let service = window.state::<Arc<SearchService>>().inner().clone();
    for files in [false, true] {
        let results = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(()),
            results = service.search_quick_panel(&query, files) => results,
        };
        let mut session = panel.session.lock().unwrap();
        if session.epoch != epoch || session.stage != Stage::Shown {
            return Ok(());
        }
        let Some(active) = session.search.active(seq) else {
            return Ok(());
        };
        let offset = active.results.len();
        active.results.extend(results.iter().cloned());
        if batch
            .send(Batch {
                seq,
                offset,
                files,
                results,
            })
            .is_err()
        {
            session.search.cancel(seq);
            return Ok(());
        }
    }
    Ok(())
}

#[tauri::command]
pub fn quick_panel_cancel_search(
    window: WebviewWindow,
    epoch: u64,
    seq: u64,
) -> Result<(), String> {
    let panel = require_panel(&window)?;
    let mut session = panel.session.lock().unwrap();
    if session.epoch == epoch {
        session.search.cancel(seq);
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum ChooseTarget {
    Text { value: String },
    Result { seq: u64, index: usize },
}

#[tauri::command]
pub async fn quick_panel_choose(
    window: WebviewWindow,
    epoch: u64,
    choice: ChooseTarget,
) -> Result<Selection, String> {
    let panel = require_panel(&window)?;
    if !panel.shown(epoch) {
        return Err("old_session".into());
    }
    let (target, title, query_seq) = match choice {
        ChooseTarget::Text { value } => {
            let (target, title) = blocking(move || resolve_text(&value)).await?;
            (target, title, None)
        }
        ChooseTarget::Result { seq, index } => {
            let candidate = {
                let mut session = panel.session.lock().unwrap();
                if session.epoch != epoch {
                    return Err("old_session".into());
                }
                session
                    .search
                    .active(seq)
                    .and_then(|active| active.results.get(index))
                    .cloned()
            }
            .ok_or("old_session")?;
            let target = blocking(move || {
                candidate
                    .resolve()
                    .map(|target| (target, candidate.title))
                    .map_err(|error| error.to_string())
            })
            .await?;
            (target.0, target.1, Some(seq))
        }
    };
    let mut session = panel.session.lock().unwrap();
    if session.epoch != epoch
        || session.stage != Stage::Shown
        || query_seq.is_some_and(|seq| session.search.active(seq).is_none())
    {
        return Err("old_session".into());
    }
    Ok(panel.select(&mut session, target, title))
}

pub(super) fn resolve_text(value: &str) -> Result<(Target, String), String> {
    let value = value.trim();
    if value.len() > 8192 {
        return Err("invalid_target".into());
    }
    let path = Path::new(
        value
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(value),
    );
    if path.is_absolute() {
        return resolve_path(path);
    }
    let target = Target::from_url(value).map_err(|error| error.to_string())?;
    Ok((target, display_title(value)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_is_scoped_and_closing_rejects_late_searches() {
        let mut panel = PanelSearch::default();
        let mut other = PanelSearch::default();
        let first = panel.begin(1).unwrap();
        let independent = other.begin(1).unwrap();
        let second = panel.begin(2).unwrap();
        assert!(first.is_cancelled());
        assert!(panel.active(1).is_none());
        panel.cancel(1);
        assert!(!second.is_cancelled());
        panel.cancel(3);
        assert!(second.is_cancelled());
        assert!(panel.begin(3).is_none());
        assert!(!independent.is_cancelled());
    }
}
