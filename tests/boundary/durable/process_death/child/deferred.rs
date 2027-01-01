use super::{Child, ModelEvent, ModelFinishReason, ModelProtocol, note, park_owning};
use rustx_host::adapter::ModelAdapter;
use rustx_model::stream::{DeferredHandle, ModelStream, ModelStreamItem};
use rustx_transcript::runtime::cancellation::CancellationSignal;
use std::io::Write;
use std::path::{Path, PathBuf};

static FETCHED: tokio::sync::Notify = tokio::sync::Notify::const_new();

pub(crate) const START: &str = "deferred_start";
pub(crate) const AGAIN: &str = "deferred_again";
pub(crate) const FETCH: &str = "deferred_fetch";
pub(crate) const FINISH: &str = "deferred_finish";
pub(crate) const FAIL: &str = "deferred_fail";
pub(crate) const CANCEL: &str = "deferred_cancel";
pub(crate) const STOP: &str = "deferred_stop";
pub(crate) const GONE: &str = "deferred_unavailable";

pub(super) struct Provider {
    pub(super) path: PathBuf,
    pub(super) scenario: String,
}

fn record(path: &Path, call: &str) {
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path.join("deferred-calls"))
        .unwrap();
    writeln!(log, "{call}").unwrap();
}

fn later(job: &str) -> ModelStream {
    Box::pin(futures_util::stream::iter([ModelStreamItem::Deferred {
        handle: job.to_string().try_into().unwrap(),
        poll_after_ms: Some(25),
    }]))
}

impl ModelAdapter for Provider {
    fn protocol(&self) -> ModelProtocol {
        ModelProtocol::OpenAiChatCompletions
    }

    fn stream(&self, _: rustx_model::types::ModelRequest, _: CancellationSignal) -> ModelStream {
        record(&self.path, "submit");
        assert_eq!(self.scenario, START);
        later("a")
    }

    fn fetch_deferred(
        &self,
        handle: &DeferredHandle,
        _: CancellationSignal,
    ) -> Option<ModelStream> {
        record(&self.path, &format!("fetch {}", handle.as_str()));
        Some(match self.scenario.as_str() {
            AGAIN => later("b"),
            FETCH | STOP => {
                FETCHED.notify_one();
                note("fetching");
                Box::pin(futures_util::stream::pending())
            }
            FAIL => {
                let mut error = rustx_model::error::ModelError::timeout(
                    rustx_model::deadline::ModelTimeoutPhase::ResponseStart,
                );
                error.retry_after_ms = Some(20);
                rustx_model::stream::model_stream_of_failure(error)
            }
            FINISH => Box::pin(futures_util::stream::iter(
                [
                    ModelEvent::Started,
                    ModelEvent::TextDelta {
                        block_index: super::ContentBlockIndex::new(0),
                        text: "deferred answer".into(),
                    },
                    ModelEvent::Completed {
                        finish_reason: ModelFinishReason::Stop,
                        usage: None,
                    },
                ]
                .map(ModelStreamItem::Event),
            )),
            other => panic!("unexpected deferred fetch in {other}"),
        })
    }

    fn cancel_deferred(
        &self,
        handle: &DeferredHandle,
    ) -> Option<futures_util::future::BoxFuture<'static, ()>> {
        let path = self.path.clone();
        let call = format!("cancel {}", handle.as_str());
        let interrupted = self.scenario == CANCEL;
        Some(Box::pin(async move {
            record(&path, &call);
            if interrupted {
                note("cancelling");
                std::future::pending::<()>().await;
            }
        }))
    }
}

pub(super) async fn run(root: &Path, scenario: &str) {
    let child = Child::require(root, vec![], false, true).await;
    if scenario == GONE {
        let driver = child.runtime();
        assert!(driver.model_state_for_test().unavailable().is_some());
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while driver.store().dispatch_state(None).unwrap().task.is_some() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("user cancellation must settle without a model");
        assert_eq!(
            driver
                .store()
                .request_snapshot_body_reads
                .load(std::sync::atomic::Ordering::SeqCst),
            0
        );
        note("deferred-settled");
        park_owning(child).await;
    }
    if scenario == START {
        child.submit("deferred");
    }
    if scenario == STOP {
        FETCHED.notified().await;
        child.runtime().cancel_active_attempt().unwrap();
    }
    child.runtime().attempt_settlement(0).await;
    assert_eq!(
        child
            .runtime()
            .store()
            .request_snapshot_body_reads
            .load(std::sync::atomic::Ordering::SeqCst),
        1,
        "reopening a generation loads its selected request once",
    );
    note("deferred-settled");
    park_owning(child).await;
}
