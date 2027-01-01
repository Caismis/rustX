use crate::observation::transcript::{ViewTranscriptEntry, ViewTranscriptItem};
use crate::session_view::projection::{ReadDomainValues, update_stored_tool_slots};

#[test]
fn stored_tool_update_detaches_only_matching_domains_and_keeps_old_seed() {
    let (projection, _, _, _) = native_running_tool_fixture();
    let mut source = projection.snapshot.clone();
    let slot = source.message_descriptors[0].tool_calls[0].clone();
    source.transcript.entries = vec![
        ViewTranscriptEntry {
            input_id: None,
            inbound: None,
            turn_process: None,
            response_pending: false,
            completed_response: None,
            tool_calls: vec![slot.clone()],
            cursor: ViewTranscriptCursor::new(1),
            item: ViewTranscriptItem::Message {
                message: compactable_user("shared-tool-entry"),
            },
        }
        .into(),
    ]
    .into();
    for (descriptor, transcript) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut current = source.clone();
        if !descriptor {
            Arc::make_mut(&mut current.message_descriptors[0]).tool_calls[0]
                .occurrence
                .block_index = ContentBlockIndex::new(99);
        }
        if !transcript {
            Arc::make_mut(&mut current.transcript.entries[0]).tool_calls[0]
                .occurrence
                .block_index = ContentBlockIndex::new(99);
        }
        let frozen = current.clone();
        let before = serde_json::to_vec(&frozen.materialize()).unwrap();
        let mut visits = Vec::new();
        update_stored_tool_slots(&mut current, &slot.occurrence, |tool| {
            visits.push(tool.name.clone());
            tool.name = format!("updated-{}", visits.len());
        });
        assert_eq!(
            visits.len(),
            usize::from(descriptor) + usize::from(transcript)
        );
        assert_eq!(
            current
                .message_descriptors
                .same_owner(&frozen.message_descriptors),
            !descriptor
        );
        assert_eq!(
            current
                .transcript
                .entries
                .same_owner(&frozen.transcript.entries),
            !transcript
        );
        if descriptor {
            assert_eq!(
                current.message_descriptors[0].tool_calls[0].name,
                "updated-1"
            );
        }
        if transcript {
            assert_eq!(
                Arc::make_mut(&mut current.transcript.entries[0]).tool_calls[0].name,
                format!("updated-{}", visits.len())
            );
        }
        assert_eq!(serde_json::to_vec(&frozen.materialize()).unwrap(), before);
    }
}

fn current_read_domains(projection: &LiveProjection) -> ReadDomainValues {
    ReadDomainValues {
        messages: None,
        projection_head: projection.snapshot.context.projection_head.clone(),
        transcript: projection.snapshot.transcript.owned(),
        transcript_rows: projection.transcript_head.clone(),
        occupancy: projection.snapshot.context.occupancy.clone(),
        trace: Some(projection.snapshot.trace.owned()),
        trace_total: projection.snapshot.trace.records.len() as u64,
    }
}

#[test]
fn read_domain_envelope_update_keeps_exact_empty_domain_owners() {
    let (mut projection, _) = initialized_source_projection();
    projection.snapshot.transcript.statistics = None.into();
    let previous = projection.capture_working_seed();
    let before = serde_json::to_vec(&previous.snapshot.materialize()).unwrap();
    let mut read = current_read_domains(&projection);
    read.transcript.next_cursor = Some(ViewTranscriptCursor::new(7));
    projection.read_demand.invalidate();
    assert!(projection.install_read_domains(&projection.read_domain_fence(), Ok(read), false));
    assert!(
        projection
            .snapshot
            .context
            .same_owner(&previous.snapshot.context)
    );
    assert!(
        projection
            .snapshot
            .transcript
            .content
            .same_owner(&previous.snapshot.transcript.content)
    );
    assert!(
        projection
            .snapshot
            .transcript
            .collections
            .same_owner(&previous.snapshot.transcript.collections)
    );
    assert!(
        projection
            .snapshot
            .transcript
            .deferred_entries
            .same_owner(&previous.snapshot.transcript.deferred_entries)
    );
    assert!(
        projection
            .snapshot
            .transcript
            .statistics
            .same_owner(&previous.snapshot.transcript.statistics)
    );
    assert!(
        projection
            .snapshot
            .transcript
            .entries
            .same_owner(&previous.snapshot.transcript.entries)
    );
    assert!(
        projection
            .snapshot
            .trace
            .records
            .same_owner(&previous.snapshot.trace.records)
    );
    assert!(
        projection
            .snapshot
            .trace
            .updates
            .same_owner(&previous.snapshot.trace.updates)
    );
    assert_eq!(
        projection.snapshot.transcript.next_cursor,
        Some(ViewTranscriptCursor::new(7))
    );
    assert_eq!(
        serde_json::to_vec(&previous.snapshot.materialize()).unwrap(),
        before
    );
}

#[test]
fn read_domain_mixed_update_keeps_signed_zero_and_json_order_changes() {
    let (mut projection, _) = initialized_source_projection();
    projection.snapshot.transcript.statistics =
        Some(crate::observation::statistics::ConversationStatistics {
            timing: Some(rustx_session::response::ConversationTiming {
                output_tokens_per_second: Some(0.0),
                ..Default::default()
            }),
            ..Default::default()
        })
        .into();
    projection.snapshot.transcript.deferred_entries =
        vec![crate::observation::cut::CheckpointPageItem {
            body_complete: None,
            key: None,
            offset: 1,
            identity: "ordered".into(),
            value: Some(serde_json::from_str(r#"{"first":0.0,"second":2}"#).unwrap()),
            content: Vec::new(),
            deferred: true,
        }]
        .into();
    let previous = projection.capture_working_seed();
    let before = serde_json::to_vec(&previous.snapshot.materialize()).unwrap();
    let mut read = current_read_domains(&projection);
    read.transcript
        .statistics
        .as_mut()
        .unwrap()
        .timing
        .as_mut()
        .unwrap()
        .output_tokens_per_second = Some(-0.0);
    read.transcript.deferred_entries[0].value =
        Some(serde_json::from_str(r#"{"second":2,"first":-0.0}"#).unwrap());
    assert!(
        projection.snapshot.transcript == read.transcript,
        "native equality misses both wire changes"
    );
    let expected = serde_json::to_vec(&read.transcript).unwrap();
    read.occupancy = Some(crate::observation::occupancy::ViewContextOccupancy {
        estimated: true,
        input_tokens: 1,
        context_window_tokens: 10,
        model: None,
        model_deferred: false,
        model_source: None,
        breakdown: rustx_transcript::context::occupancy::ContextBreakdown {
            system_tokens: 1,
            tool_tokens: 0,
            message_tokens: 0,
        },
    });
    projection.read_demand.invalidate();
    assert!(projection.install_read_domains(&projection.read_domain_fence(), Ok(read), false));
    assert_eq!(
        serde_json::to_vec(&projection.snapshot.transcript.owned()).unwrap(),
        expected
    );
    assert!(
        !projection
            .snapshot
            .context
            .same_owner(&previous.snapshot.context)
    );
    assert!(
        !projection
            .snapshot
            .transcript
            .statistics
            .same_owner(&previous.snapshot.transcript.statistics)
    );
    assert!(
        !projection
            .snapshot
            .transcript
            .deferred_entries
            .same_owner(&previous.snapshot.transcript.deferred_entries)
    );
    assert_eq!(
        serde_json::to_vec(&previous.snapshot.materialize()).unwrap(),
        before
    );
}

#[test]
fn descriptor_heads_share_unchanged_rows_and_keep_exact_old_versions() {
    let (mut projection, _, _, _) = native_running_tool_fixture();
    let original = projection.snapshot.message_descriptors.owned();
    let original_wire = serde_json::to_vec(&original).unwrap();
    let mut added = original[0].as_ref().clone();
    added.locator =
        rustx_observation::content::CanonicalContentLocator::ByLedgerPosition { position: 999 };
    let added = Arc::new(added);
    projection.install_canonical_descriptor(Arc::clone(&added));
    let appended = projection.snapshot.message_descriptors.owned();
    assert!(Arc::ptr_eq(appended.back().unwrap(), &added));
    for (old, current) in original.iter().zip(appended.iter()) {
        assert!(Arc::ptr_eq(old, current));
    }
    let frozen_wire = serde_json::to_vec(&appended).unwrap();
    let mut changed = original[0].as_ref().clone();
    changed.kind.push_str("-refined");
    projection.install_canonical_descriptor(Arc::new(changed));
    let refined = projection.snapshot.message_descriptors.owned();
    assert!(!Arc::ptr_eq(&original[0], &refined[0]));
    assert!(Arc::ptr_eq(
        appended.back().unwrap(),
        refined.back().unwrap()
    ));
    assert_eq!(serde_json::to_vec(&original).unwrap(), original_wire);
    assert_eq!(serde_json::to_vec(&appended).unwrap(), frozen_wire);
    let public: Vec<crate::observation::transcript::ViewMessageDescriptor> =
        serde_json::from_slice(&frozen_wire).unwrap();
    assert_eq!(
        public,
        appended
            .iter()
            .map(|row| row.as_ref().clone())
            .collect::<Vec<_>>()
    );
    assert_eq!(serde_json::to_vec(&public).unwrap(), frozen_wire);
}

#[test]
fn descriptor_tool_refinement_detaches_only_the_changed_row() {
    let (projection, _, _, _) = native_running_tool_fixture();
    let mut snapshot = projection.snapshot.clone();
    let occurrence = snapshot.message_descriptors[0].tool_calls[0]
        .occurrence
        .clone();
    let mut other = snapshot.message_descriptors[0].as_ref().clone();
    for slot in &mut other.tool_calls {
        slot.occurrence.block_index = ContentBlockIndex::new(99);
    }
    snapshot.message_descriptors.push_back(Arc::new(other));
    let frozen = snapshot.clone();
    let bytes = serde_json::to_vec(&frozen.message_descriptors).unwrap();
    update_stored_tool_slots(&mut snapshot, &occurrence, |slot| {
        slot.name.push_str("-changed");
    });
    assert!(!Arc::ptr_eq(
        &snapshot.message_descriptors[0],
        &frozen.message_descriptors[0]
    ));
    assert!(Arc::ptr_eq(
        snapshot.message_descriptors.back().unwrap(),
        frozen.message_descriptors.back().unwrap()
    ));
    assert_eq!(
        serde_json::to_vec(&frozen.message_descriptors).unwrap(),
        bytes
    );
}

#[test]
fn transcript_replay_pages_share_immutable_arrays_and_detach_on_mutation() {
    let (projection, _, _, _) = native_running_tool_fixture();
    let source = projection.snapshot.transcript.clone();
    let page = source.owned();
    let mut later = page.clone();
    assert!(page.content.same_owner(&source.content));
    assert!(page.collections.same_owner(&source.collections));
    assert!(page.deferred_entries.same_owner(&source.deferred_entries));
    assert!(page.entries.same_owner(&source.entries));
    let wire = serde_json::to_vec(&page).unwrap();
    later.entries.push(
        ViewTranscriptEntry {
            input_id: None,
            inbound: None,
            turn_process: None,
            response_pending: false,
            completed_response: None,
            tool_calls: vec![],
            cursor: ViewTranscriptCursor::new(999),
            item: ViewTranscriptItem::Message {
                message: compactable_user("new-shared-page"),
            },
        }
        .into(),
    );
    assert!(!later.entries.same_owner(&page.entries));
    assert!(later.content.same_owner(&page.content));
    assert!(later.collections.same_owner(&page.collections));
    assert!(later.deferred_entries.same_owner(&page.deferred_entries));
    assert_eq!(serde_json::to_vec(&page).unwrap(), wire);
    let decoded: crate::observation::transcript::ViewTranscriptPage =
        serde_json::from_slice(&wire).unwrap();
    assert_eq!(serde_json::to_vec(&decoded).unwrap(), wire);
    let installed: crate::session_view::projection::shared_snapshot::SharedTranscript =
        page.clone().into();
    assert!(installed.entries.same_owner(&page.entries));
}
