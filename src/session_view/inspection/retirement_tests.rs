use super::*;
use rustx_session::Session;

use crate::runtime::identity::ConversationId;
use crate::session_view::{RequestId, ViewCursor};

fn fixture() -> (Arc<Session>, ViewHost, Inspection) {
    let store = Arc::new(Session::in_memory(ConversationId::generate()).unwrap());
    store.initialize(&[]).unwrap();
    let host = ViewHost::new_durable(&store).unwrap();
    let endpoint = Inspection::open(&host).unwrap();
    (store, host, endpoint)
}

fn observe_request(id: u64, cursor: ViewCursor) -> InspectionQuery {
    InspectionQuery::ObserveView {
        id: RequestId::new(id),
        after_cursor: cursor,
    }
}

#[tokio::test]
async fn retirement_wakes_only_its_registered_wait_and_preserves_original_cut() {
    let (store, host, endpoint) = fixture();
    let other = Inspection::open(&host).unwrap();

    let before = host.checkpoint().unwrap();
    let source = store.observation_read_cut().unwrap();
    let observing = endpoint.answer(observe_request(3, before.cursor));
    let unrelated = other.answer(observe_request(4, before.cursor));
    tokio::pin!(observing, unrelated);
    assert!(futures_util::poll!(&mut observing).is_pending());
    assert!(futures_util::poll!(&mut unrelated).is_pending());
    endpoint.retirement().retire();
    let std::task::Poll::Ready(response) = futures_util::poll!(&mut observing) else {
        panic!("retirement immediately closes its installed native wait");
    };
    assert!(
        matches!(
            response.error,
            Some(ViewError::ObservationUnavailable { .. })
        ),
        "{response:?}"
    );
    assert!(
        futures_util::poll!(&mut unrelated).is_pending(),
        "another endpoint remains live"
    );
    other.retirement().retire();
    let std::task::Poll::Ready(response) = futures_util::poll!(&mut unrelated) else {
        panic!("retirement immediately closes the second native wait");
    };
    assert!(
        matches!(
            response.error,
            Some(ViewError::ObservationUnavailable { .. })
        ),
        "{response:?}"
    );
    assert_eq!(host.checkpoint().unwrap(), before);
    assert_eq!(store.observation_read_cut().unwrap(), source);
    assert_eq!(store.presentation_frontier().unwrap(), 0);
    assert_eq!(
        store.load_canonical().unwrap(),
        [] as [rustx_transcript::message::types::MessageBlock; 0]
    );
}

#[tokio::test]
async fn retirement_fences_a_previously_cloned_attachment_at_native_subscribe_admission() {
    let (store, host, endpoint) = fixture();
    let identity = endpoint.0.attachment_id().clone();
    let before = host.checkpoint().unwrap();
    let source = store.observation_read_cut().unwrap();
    let cloned = Inspection(Arc::clone(&endpoint.0));
    let retirement = endpoint.retirement();
    retirement.retire();
    retirement.retire();
    let response = cloned.answer(observe_request(2, before.cursor)).await;
    assert!(
        matches!(response.error, Some(ViewError::NotAttached)),
        "{response:?}"
    );
    assert!(matches!(
        host.inner.observe_view(&identity, before.cursor).await,
        Err(ViewError::NotAttached)
    ));
    assert!(matches!(
        host.inner.subscribe_view(&identity, before.cursor),
        Err(ViewError::NotAttached)
    ));
    let response = endpoint
        .answer(InspectionQuery::Identity {
            id: RequestId::new(3),
        })
        .await;
    assert!(matches!(response.error, Some(ViewError::NotAttached)));
    assert_eq!(host.checkpoint().unwrap(), before);
    assert_eq!(store.observation_read_cut().unwrap(), source);
    assert_eq!(store.presentation_frontier().unwrap(), 0);
}

#[test]
fn reconnect_has_a_fresh_identity_and_retirement_is_weak() {
    let (store, host, endpoint) = fixture();
    let first = endpoint.0.attachment_id().clone();
    let before = host.checkpoint().unwrap();
    drop(endpoint);
    let endpoint = Inspection::open(&host).unwrap();
    let second = endpoint.0.attachment_id().clone();
    assert_ne!(first, second);
    let retirement = endpoint.retirement();
    assert!(retirement.is_alive());
    drop(endpoint);
    assert!(!retirement.is_alive(), "the retirement handle is weak");
    retirement.retire();
    assert!(matches!(
        host.inner.subscribe_view(&second, before.cursor),
        Err(ViewError::NotAttached)
    ));
    assert_eq!(host.checkpoint().unwrap(), before);
    assert_eq!(store.presentation_frontier().unwrap(), 0);
}
