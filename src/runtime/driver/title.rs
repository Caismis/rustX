#[cfg(test)]
use std::sync::Arc;
#[cfg(test)]
use {
    crate::runtime::observation::ConversationObservation,
    rustx_transcript::message::types::MessageBlock,
};

use super::SessionDriver;

impl SessionDriver {
    #[cfg(test)]
    pub(crate) fn append_title_source_for_test(&self, message: &MessageBlock) {
        let receipt = self
            .inner
            .store
            .append_canonical(message)
            .expect("native fixture canonical commit");
        self.inner
            .observe(ConversationObservation::CanonicalCommitted {
                attempt_id: None,
                batch: receipt.observation.unwrap(),
            });
    }

    #[cfg(test)]
    pub(crate) fn title_metadata_for_test(
        &self,
    ) -> crate::runtime::observation::SessionObservationMetadata {
        self.inner
            .pending
            .get()
            .expect("fixture source installed")
            .session_metadata()
            .borrow()
            .clone()
    }

    #[cfg(test)]
    pub(crate) fn title_metadata_changes_for_test(
        &self,
    ) -> tokio::sync::watch::Receiver<crate::runtime::observation::SessionObservationMetadata> {
        self.inner.pending.get().unwrap().session_metadata()
    }

    #[cfg(test)]
    pub(crate) async fn stop_title_for_test(&self) {
        let task = self.inner.host_task.lock().unwrap().take();
        if let Some(task) = task {
            task.abort();
            let _ = task.await;
        }
    }

    #[cfg(test)]
    pub(crate) fn count_title_reads_for_test(&self) -> Arc<std::sync::atomic::AtomicUsize> {
        let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        self.inner
            .probe
            .lock()
            .unwrap()
            .get_or_insert_with(Default::default)
            .title_source_reads = Some(reads.clone());
        reads
    }

    #[cfg(test)]
    pub(crate) async fn join_title_for_test(&self) {
        let task = self
            .inner
            .host_task
            .lock()
            .expect("Session title owner")
            .take();
        if let Some(task) = task {
            task.await.expect("Title owner exits normally");
        }
    }
}
