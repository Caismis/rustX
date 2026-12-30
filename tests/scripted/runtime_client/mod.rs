mod auxiliary;
mod binding;
mod conformance;
mod endpoint;
mod host;
mod model;
mod protocol;
mod session_model;
mod stdio_transport;

use rustx::runtime_client::{
    RuntimeClientAttemptPhase, ViewDelivery, ViewSubscription, checkpoint::RuntimeClientCheckpoint,
};
use std::sync::Arc;

fn is_settled(view: &RuntimeClientCheckpoint) -> bool {
    matches!(
        view.snapshot.attempt.as_ref().map(|attempt| &attempt.phase),
        Some(RuntimeClientAttemptPhase::Settled { .. })
    )
}
async fn current_view(
    subscription: &ViewSubscription,
    mut matches: impl FnMut(&RuntimeClientCheckpoint) -> bool,
) -> Arc<RuntimeClientCheckpoint> {
    tokio::time::timeout(std::time::Duration::from_mins(2), async {
        loop {
            let delivery = subscription.next().await;
            let ViewDelivery::View(view) = delivery else {
                panic!("expected current view, got {delivery:?}")
            };
            if matches(&view) {
                return view;
            }
        }
    })
    .await
    .expect("the observation stream must advance")
}
