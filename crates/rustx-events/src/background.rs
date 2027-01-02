use rustx_transcript::tools::background::BackgroundExecutionSnapshot;
/// The read-only observation seam of the background registry.
///
/// A state observer receives the authoritative snapshot of one background
/// execution after every published registry transition (dispatch commit,
/// start, progress, cancellation request, and terminal settlement). The
/// callback fires while the registry synchronization boundary is held, so
/// the observed order is exactly the registry linearization order. An
/// observer must never call back into the registry; the session view
/// projection (Issue #37) treats each callback as one projection fold
/// under its own synchronization boundary.
pub trait BackgroundObserver: Send + Sync {
    /// Observes one authoritative registry transition snapshot.
    fn on_snapshot(
        &self,
        snapshot: &BackgroundExecutionSnapshot,
        cut: rustx_identity::ObservationCollectionCut,
        ordinal: Option<u64>,
    );
    /// Publishes installed native state together with its exact durable receipt.
    fn on_committed(
        &self,
        snapshot: &BackgroundExecutionSnapshot,
        _committed: &crate::types::RuntimeEventEnvelope,
        cut: rustx_identity::ObservationCollectionCut,
        ordinal: Option<u64>,
    ) {
        self.on_snapshot(snapshot, cut, ordinal);
    }
}
