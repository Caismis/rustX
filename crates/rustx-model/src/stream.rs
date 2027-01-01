//! Provider-independent model stream item vocabulary.
//!
//! All three M2 protocols emit the same stream contract; the item types are
//! pure value vocabulary with no adapter or request ownership.

use std::pin::Pin;

use futures_util::Stream;

use crate::error::ModelError;
use crate::event::ModelEvent;

/// Ephemeral provider-derived progress that is not canonical model output.
///
/// Adapters use this only when provider activity cannot yet be represented by
/// a [`ModelEvent`]. The runtime consumes it for request-local deadline
/// semantics; it is never assembled, published, journaled, or persisted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelStreamProgress {
    /// The provider generated semantic model output that is not yet
    /// attributable to a canonical event.
    Generation,
    /// The opened provider stream is alive without proving generation began.
    Liveness,
}

/// The opaque job identifier accepted by the same model binding on fetch or cancellation.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "String")]
pub struct DeferredHandle(String);

impl std::fmt::Debug for DeferredHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DeferredHandle(..)")
    }
}

impl TryFrom<String> for DeferredHandle {
    type Error = &'static str;

    fn try_from(id: String) -> Result<Self, Self::Error> {
        if id.is_empty() || id.len() > 4096 {
            return Err("expected a deferred response id of 1 to 4096 bytes");
        }
        Ok(Self(id))
    }
}

impl DeferredHandle {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One item produced by a provider-independent model stream.
///
/// `Event` carries canonical model facts consumed by the Agent Loop or
/// summarizer. `Progress` is execution-only evidence from an adapter: it
/// drives request deadlines but cannot enter canonical assembly or any
/// durable/output plane.
#[derive(Debug, Clone, PartialEq)]
pub enum ModelStreamItem {
    /// Replaces this stream before Started. Fetch the result with the returned job id.
    Deferred {
        handle: DeferredHandle,
        poll_after_ms: Option<u64>,
    },
    /// A canonical normalized model event.
    Event(ModelEvent),
    /// Ephemeral provider-derived generation or liveness evidence.
    Progress(ModelStreamProgress),
}

/// A boxed provider-independent model stream.
pub type ModelStream = Pin<Box<dyn Stream<Item = ModelStreamItem> + Send + 'static>>;

/// A single-item stream that fails with the given normalized error, without
/// `Started` and without any provider request.
pub fn model_stream_of_failure(error: ModelError) -> ModelStream {
    Box::pin(futures_util::stream::once(async move {
        ModelStreamItem::Event(ModelEvent::Failed { error })
    }))
}
