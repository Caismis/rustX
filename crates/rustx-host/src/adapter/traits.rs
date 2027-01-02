//! The runtime-owned model adapter interface.

use rustx_model::stream::{DeferredHandle, ModelStream};
use rustx_transcript::runtime::cancellation::CancellationSignal;
use {rustx_declarations::model::protocol::ModelProtocol, rustx_model::types::ModelRequest};

pub trait ModelAdapter: Send + Sync {
    /// The protocol this adapter speaks.
    fn protocol(&self) -> ModelProtocol;

    /// Executes one canonical model request as one provider-independent stream.
    ///
    /// The returned stream is the only channel of information about the
    /// invocation; the adapter retains no hidden state afterwards.
    fn stream(&self, request: ModelRequest, cancellation: CancellationSignal) -> ModelStream;

    fn fetch_deferred(
        &self,
        _handle: &DeferredHandle,
        _cancellation: CancellationSignal,
    ) -> Option<ModelStream> {
        None
    }

    fn cancel_deferred(
        &self,
        _handle: &DeferredHandle,
    ) -> Option<futures_util::future::BoxFuture<'static, ()>> {
        None
    }

    /// Dispatch an adapter-prepared immutable request after the execution
    /// owner's admission boundary. In-process adapters consume only the
    /// canonical input; native HTTP adapters use the prepared body.
    fn stream_prepared(
        &self,
        request: super::validation::PreparedModelRequest,
        cancellation: CancellationSignal,
    ) -> ModelStream {
        self.stream(std::sync::Arc::unwrap_or_clone(request.input), cancellation)
    }
}
