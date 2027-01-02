use super::*;

#[test]
fn incompatible_catalog_reports_how_to_reopen_the_original_without_rewriting_it() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("sessions");
    std::fs::create_dir(&directory).unwrap();
    let file = directory.join("catalog.json");
    let original = br#"{"private_sessions":[]}"#;
    std::fs::write(&file, original).unwrap();

    let Err(SessionError::Catalog { detail }) = SessionCatalog::open_existing(root.path()) else {
        panic!("an incompatible catalog must not open as an empty runtime");
    };
    assert!(detail.contains("incompatible Session catalog"));
    assert!(detail.contains("another rustX build"));
    assert!(detail.contains("new runtime root"));
    assert_eq!(std::fs::read(file).unwrap(), original);
}

#[test]
fn accepted_model_configuration_is_catalog_metadata_for_runtime_replacement() {
    let (directory, mut catalog, _config) = open_catalog();
    let mut model = config().initial_model().clone().clone();
    model.model =
        serde_json::from_value(serde_json::json!("provider/next-model")).expect("model reference");
    catalog
        .persist_model(&first_session(&catalog), model.clone())
        .expect("persist model metadata");

    let reopened = reopen_catalog(directory.path());
    let (_, _, reopened_state) = reopened
        .lineage(&first_session(&catalog), None)
        .map(|(node, state)| (first_session(&catalog), node, state))
        .expect("active lineage");
    assert_eq!(reopened_state.model, Some(model));
}

#[test]
fn resume_keeps_explicit_session_model_but_new_catalog_uses_current_default() {
    let directory = tempfile::tempdir().expect("temporary root");
    let first = config().initial_model().clone();
    let mut explicit = first.clone();
    explicit.model = serde_json::from_value(serde_json::json!("provider/explicit"))
        .expect("explicit model reference");
    let mut current = first.clone();
    current.model = serde_json::from_value(serde_json::json!("provider/current"))
        .expect("current model reference");

    let mut catalog = SessionCatalog::create(
        directory.path(),
        &SessionPersistentState {
            session_config: None,
            session_resources: None,
            model: Some(first.clone()),
            ..SessionPersistentState::from_input(&crate::local_runtime::SessionConfigInput::new(
                std::path::PathBuf::from("/"),
            ))
        },
    )
    .expect("catalog");
    catalog
        .persist_model(&first_session(&catalog), explicit.clone())
        .expect("persist explicit Session model");
    let reopened = reopen_catalog(directory.path());
    let (_, _, resumed) = reopened
        .lineage(&first_session(&catalog), None)
        .map(|(node, state)| (first_session(&catalog), node, state))
        .expect("resumed lineage");
    assert_eq!(resumed.model, Some(explicit));

    let new_directory = tempfile::tempdir().expect("new Session root");
    let fresh = SessionCatalog::create(
        new_directory.path(),
        &SessionPersistentState {
            session_config: None,
            session_resources: None,
            model: Some(current.clone()),
            ..SessionPersistentState::from_input(&crate::local_runtime::SessionConfigInput::new(
                std::path::PathBuf::from("/"),
            ))
        },
    )
    .expect("new catalog");
    let (_, _, fresh_state) = fresh
        .lineage(&first_session(&fresh), None)
        .map(|(node, state)| (first_session(&fresh), node, state))
        .expect("fresh lineage");
    assert_eq!(fresh_state.model, Some(current));
}

#[test]
fn catalog_serialization_contains_no_current_runtime_configuration() {
    let directory = tempfile::tempdir().expect("temporary root");
    let state = state();
    let catalog = SessionCatalog::create(directory.path(), &state).expect("catalog");
    let bytes = fs::read(&catalog.path).expect("catalog bytes");
    let json = String::from_utf8(bytes).expect("catalog UTF-8");
    assert!(json.contains("\"state\""));
    assert!(json.contains("\"model\""));
    for forbidden in [
        "agent_id",
        "timezone",
        "context",
        "mcp_servers",
        "native_tools",
        "approval_mode",
        "approvalMode",
        "environment",
        "agent.tools",
    ] {
        assert!(
            !json.contains(forbidden),
            "durable Session state must not persist current runtime field {forbidden:?}"
        );
    }
}

#[test]
fn catalog_creation_persists_only_the_supplied_session_state() {
    let directory = tempfile::tempdir().expect("temporary root");
    let state = state();
    let catalog = SessionCatalog::create(directory.path(), &state).expect("catalog");

    let (_, _, persisted) = catalog
        .lineage(&first_session(&catalog), None)
        .map(|(node, state)| (first_session(&catalog), node, state))
        .expect("active lineage");
    assert_eq!(persisted, state);
}

#[test]
fn catalog_fault_before_rename_keeps_memory_and_file_on_old_document() {
    let (directory, mut catalog, _config) = open_catalog();
    let before = catalog
        .snapshot(&first_session(&catalog))
        .expect("initial snapshot");

    catalog.arm_write_fault_before_rename();
    let error = catalog
        .rename(&before.id, "not published")
        .expect_err("the deterministic pre-rename fault must fail");
    assert!(matches!(
        error,
        SessionError::CatalogCommit {
            error: CatalogCommitError::NotCommitted { .. }
        }
    ));
    assert_eq!(
        catalog
            .snapshot(&first_session(&catalog))
            .expect("in-memory snapshot"),
        before,
        "a pre-commit failure leaves the in-process document unchanged"
    );
    let reopened = reopen_catalog(directory.path());
    assert_eq!(
        reopened
            .snapshot(&first_session(&catalog))
            .expect("reopened snapshot"),
        before
    );

    let retried = catalog
        .rename(&before.id, "published after retry")
        .expect("ordinary metadata remains usable after pre-commit failure");
    assert_eq!(retried.name.as_deref(), Some("published after retry"));
}

#[test]
fn catalog_fault_after_rename_keeps_memory_coherent_and_reports_uncertain_durability() {
    let (directory, mut catalog, _config) = open_catalog();
    let before = catalog
        .snapshot(&first_session(&catalog))
        .expect("initial snapshot");

    catalog.arm_write_fault_after_rename();
    let error = catalog
        .rename(&before.id, "visible but uncertain")
        .expect_err("the deterministic post-rename fault must fail");
    assert!(matches!(
        error,
        SessionError::CatalogCommit {
            error: CatalogCommitError::CommittedButDurabilityUncertain { .. }
        }
    ));
    let in_memory = catalog
        .snapshot(&first_session(&catalog))
        .expect("committed in-memory snapshot");
    assert_eq!(in_memory.name.as_deref(), Some("visible but uncertain"));
    let reopened = reopen_catalog(directory.path());
    assert_eq!(
        reopened
            .snapshot(&first_session(&catalog))
            .expect("reopened snapshot")
            .name
            .as_deref(),
        Some("visible but uncertain"),
        "the file crossed the visibility commit point even though durability was uncertain"
    );
}

#[test]
fn projection_invalidation_follows_visibility_not_the_durability_barrier() {
    let (_directory, mut catalog, _config) = open_catalog();
    let id = first_session(&catalog);
    let invalidations = catalog.summary_invalidations();
    let recorded = invalidations.recorded();

    catalog.arm_write_fault_before_rename();
    assert!(
        catalog
            .publish_display_preview(&id, "never became visible")
            .is_err()
    );
    assert_eq!(
        invalidations.recorded(),
        recorded,
        "a pre-visibility failure announces no metadata change"
    );
    assert_eq!(catalog.summary(&id).expect("summary").preview, None);

    catalog.arm_write_fault_after_rename();
    let error = catalog
        .publish_display_preview(&id, "visible but uncertain")
        .expect_err("the deterministic post-rename fault must fail");
    assert!(
        error.committed(),
        "the projection crossed the visibility commit point"
    );
    assert_eq!(
        catalog.summary(&id).expect("summary").preview.as_deref(),
        Some("visible but uncertain")
    );
    assert_eq!(
        invalidations.recorded(),
        recorded + 1,
        "a visible metadata change is announced even when durability is uncertain"
    );
}

#[test]
fn issue419_creation_invalidation_tracks_visibility_even_with_durability_diagnostic() {
    let (_directory, mut catalog, _config) = open_catalog();
    let log = catalog.summary_invalidations();
    let frontier = log.frontier();
    let prepared = catalog.prepare_session(&state(), &[]).unwrap();
    catalog.arm_write_fault_before_rename();
    assert!(
        catalog
            .publish_session(&prepared, SessionNodeOrigin::New)
            .is_err()
    );
    assert_eq!(log.next_after(frontier), None);
    let prepared = catalog.prepare_session(&state(), &[]).unwrap();
    catalog.arm_write_fault_after_rename();
    assert!(
        catalog
            .publish_session(&prepared, SessionNodeOrigin::New)
            .unwrap_err()
            .committed()
    );
    assert_eq!(log.next_after(frontier).unwrap().1, prepared.session_id);
    assert!(log.next_after(frontier).unwrap().2);
}

#[test]
fn invalid_settings_cannot_poison_reopen() {
    let (directory, mut catalog, _) = open_catalog();
    let id = first_session(&catalog);
    let (_, mut settings) = catalog.lineage(&id, None).unwrap();
    let original = settings.cwd.clone();
    settings.cwd = std::path::PathBuf::from("relative");
    let before = fs::read(&catalog.path).unwrap();
    assert!(
        catalog
            .replace_settings(&id, catalog.settings_revision(&id).unwrap(), settings)
            .is_err()
    );
    assert_eq!(fs::read(&catalog.path).unwrap(), before);
    assert_eq!(
        reopen_catalog(directory.path())
            .lineage(&id, None)
            .unwrap()
            .1
            .cwd,
        original
    );
}

#[test]
fn stale_directory_cannot_republish_old_thread_or_reuse_its_ordinal() {
    let (directory, mut catalog, _) = open_catalog();
    let id = first_session(&catalog);
    let current = catalog.snapshot(&id).unwrap();
    let mut stale = catalog.clone();
    let unused = stale.prepare_session(&state(), &[]).unwrap();
    let plan = stale.plan_session(&unused, SessionNodeOrigin::New).unwrap();
    let db = catalog.database_path(&id);
    catalog
        .update_thread(
            &current.active_conversation_id,
            super::super::threads::ThreadUpdate::Name(Some("committed".into())),
        )
        .unwrap();
    assert!(stale.rename(&id, "stale").is_err());
    assert!(catalog.commit_planned(plan).is_err());
    assert!(
        stale
            .update_thread(
                &current.active_conversation_id,
                super::super::threads::ThreadUpdate::Name(Some("stale".into()))
            )
            .is_err()
    );
    stale.discard_prepared_session(&unused).unwrap();
    let reopened = reopen_catalog(directory.path());
    assert_eq!(reopened.database_path(&id), db);
    assert_eq!(
        reopened
            .thread(&current.active_conversation_id)
            .unwrap()
            .name
            .as_deref(),
        Some("committed")
    );
}
