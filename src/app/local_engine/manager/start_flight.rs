//! 同一引擎的启动共享结果，变更操作的互斥仍由进程级协调器负责。

use std::future::Future;
use std::sync::{Arc, Mutex};

use tokio::sync::watch;

use super::{ErrorPhase, LocalEngineError, LocalEngineErrorCode};

type StartResult = Result<(), LocalEngineError>;
type PendingStart = watch::Receiver<Option<StartResult>>;

#[derive(Default)]
pub(super) struct StartFlight {
    pending: Mutex<Option<PendingStart>>,
}

impl StartFlight {
    pub(super) async fn run(
        self: &Arc<Self>,
        start: impl Future<Output = StartResult> + Send + 'static,
    ) -> StartResult {
        let receiver = {
            let mut pending = self.pending.lock().unwrap();
            if let Some(receiver) = pending.as_ref().filter(|receiver| receiver.has_changed().is_ok()) {
                receiver.clone()
            } else {
                let (sender, receiver) = watch::channel(None);
                *pending = Some(receiver.clone());
                // Dropping an IPC waiter must not cancel the startup or skip engine rollback.
                let flight = Arc::clone(self);
                tokio::spawn(async move {
                    let result = start.await;
                    let mut pending = flight.pending.lock().unwrap();
                    sender.send_replace(Some(result));
                    *pending = None;
                });
                receiver
            }
        };
        Self::wait(receiver).await
    }

    pub(super) async fn join(&self) -> Option<StartResult> {
        let pending = self.pending.lock().unwrap().as_ref()
            .filter(|receiver| receiver.has_changed().is_ok()).cloned();
        Some(Self::wait(pending?).await)
    }

    async fn wait(mut receiver: PendingStart) -> StartResult {
        loop {
            if let Some(result) = receiver.borrow_and_update().clone() {
                return result;
            }
            receiver.changed().await.map_err(|_| {
                LocalEngineError::with_detail(
                    LocalEngineErrorCode::Internal,
                    ErrorPhase::Start,
                    "引擎启动任务异常退出",
                    "启动结果通道提前关闭",
                )
            })?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn explicit_start_and_transcription_share_the_result_even_if_first_waiter_leaves() {
        let flight = Arc::new(StartFlight::default());
        let (entered, started) = oneshot::channel();
        let (finish, blocked) = oneshot::channel::<StartResult>();
        let initial = tokio::spawn({
            let flight = Arc::clone(&flight);
            async move {
                flight.run(async move {
                    entered.send(()).unwrap();
                    blocked.await.unwrap()
                }).await
            }
        });
        started.await.unwrap();
        initial.abort();

        let joining = flight.join();
        tokio::pin!(joining);
        assert!(std::future::poll_fn(|cx| {
            std::task::Poll::Ready(joining.as_mut().poll(cx).is_pending())
        }).await);

        finish.send(Err(LocalEngineError::with_detail(
            LocalEngineErrorCode::Timeout, ErrorPhase::Start, "握手超时", "test",
        ))).unwrap();
        assert_eq!(joining.await.unwrap().unwrap_err().code, LocalEngineErrorCode::Timeout);
        assert!(flight.join().await.is_none());
        flight.run(async { Ok(()) }).await.unwrap();
    }
}
