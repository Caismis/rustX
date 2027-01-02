mod auxiliary;
mod binding;
mod conformance;

mod host;
mod model;
mod protocol;
mod session_model;

use rustx::session_view::{
    ViewAttemptPhase, ViewDelivery, ViewSubscription, checkpoint::ViewCheckpoint,
};
use std::sync::Arc;

fn is_settled(view: &ViewCheckpoint) -> bool {
    matches!(
        view.snapshot.attempt.as_ref().map(|attempt| &attempt.phase),
        Some(ViewAttemptPhase::Settled { .. })
    )
}
async fn current_view(
    subscription: &ViewSubscription,
    mut matches: impl FnMut(&ViewCheckpoint) -> bool,
) -> Arc<ViewCheckpoint> {
    tokio::time::timeout(std::time::Duration::from_mins(2), async {
        loop {
            let delivery = subscription.next().await;
            let (ViewDelivery::View { view, .. } | ViewDelivery::Delta { view, .. }) = delivery
            else {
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
