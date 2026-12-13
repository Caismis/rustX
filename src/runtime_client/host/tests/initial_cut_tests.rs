// Genuine pre-activation checkpoint evidence and immutable capability reads.
use super::*;

fn read_profile(
    inner: &super::super::ClientInner,
    cut: &crate::observation::cut::CheckpointReadCut,
    profile_domain: &str,
) -> crate::runtime::capability_inspection::AgentInspection {
    use base64::Engine as _;
    let mut bytes = Vec::new();
    loop {
        let chunk = inner
            .checkpoint_value_read(cut, profile_domain, 0, &[], bytes.len() as u64, 1024)
            .unwrap();
        bytes.extend(
            base64::engine::general_purpose::STANDARD
                .decode(chunk.bytes_base64)
                .unwrap(),
        );
        if chunk.next_offset.is_none() {
            break;
        }
        assert_eq!(chunk.next_offset, Some(bytes.len() as u64));
    }
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn t08_t14_t20_initial_checkpoint_pages_survive_activation() {
    let (_adapter, fixture) = host_fixture_before_activation(
        Vec::new(),
        ToolRegistry::new(),
        status_engine(),
        true,
        None,
        None,
    )
    .await;
    let initial = fixture.host.checkpoint().unwrap();
    assert_eq!(initial.cursor.get(), 0);
    let inner = fixture.host.weak_inner().upgrade().unwrap();
    let domain = "capabilities.available_tools";
    let before = inner
        .checkpoint_page(&initial.read_cut, domain, 0, 32)
        .unwrap();
    assert!(before.total > 0);

    // The activation's own frozen profile is one row even when the profile
    // has many fields or its route evidence has to be read in chunks.
    let profile_domain = "resources.inspection.main";
    let inspection = inner
        .checkpoint_page(&initial.read_cut, "resources.inspection", 0, 1)
        .unwrap();
    assert!(
        inspection
            .collections
            .iter()
            .any(|frontier| frontier.domain == profile_domain && frontier.total == 1)
    );
    let profile_page = inner
        .checkpoint_page(&initial.read_cut, profile_domain, 0, 1)
        .unwrap();
    assert_eq!(profile_page.total, 1);
    assert_eq!(profile_page.items.len(), 1);
    let profile = read_profile(&inner, &initial.read_cut, profile_domain);
    assert_eq!(
        Some(&profile),
        fixture
            .runtime
            .runtime_resources()
            .inspection()
            .main
            .as_ref()
    );
    assert!(!profile.routes.native.is_empty());

    fixture.runtime.activate();
    await_fixture_activation(&fixture.host).await;
    inner.park_projection_worker();
    let published = fixture.host.checkpoint().unwrap();
    assert_eq!(
        published.read_cut.domain_revisions.get("capabilities"),
        initial.read_cut.domain_revisions.get("capabilities")
    );
    assert_eq!(
        inner
            .checkpoint_page(&initial.read_cut, domain, 0, 32)
            .unwrap(),
        before
    );
    assert_eq!(fixture.host.checkpoint().unwrap(), published);

    let mut wrong_scope = initial.read_cut.clone();
    wrong_scope.activation_id = Some(crate::runtime::identity::SubagentId::for_conversation(
        &initial.read_cut.conversation_id,
        1,
    ));
    assert!(matches!(
        inner.checkpoint_page(&wrong_scope, domain, 0, 32),
        Err(RuntimeClientError::ReadCutExpired)
    ));

    assert!(matches!(
        inner.checkpoint_page(&wrong_scope, profile_domain, 0, 1),
        Err(RuntimeClientError::ReadCutExpired)
    ));
    fixture
        .host
        .model_set(marked_model_config(&fixture.runtime, "changed-model"))
        .unwrap();
    let changed = fixture.host.checkpoint().unwrap();
    assert_ne!(
        changed.read_cut.domain_revisions.get("model"),
        initial.read_cut.domain_revisions.get("model")
    );
    assert_eq!(
        changed.read_cut.domain_revisions.get("capabilities"),
        initial.read_cut.domain_revisions.get("capabilities")
    );
    assert_eq!(
        inner
            .checkpoint_page(&initial.read_cut, domain, 0, 32)
            .unwrap(),
        before
    );
    assert!(matches!(
        inner.checkpoint_page(&initial.read_cut, "model", 0, 1),
        Err(RuntimeClientError::ReadCutExpired)
    ));
    inner.unpark_projection_worker();
    fixture.runtime.shutdown().await.unwrap();
}
