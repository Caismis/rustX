        let rt = fixture.manager.configuration_runtime(&session_id).unwrap();
        let store = rt.store();
        let item = store.accept_inbound(crate::durable::InboundDraft {
            message_id: None, source: crate::message::types::UserSource::Human,
            kind: crate::message::types::InboundKind::QueuedMessage,
            content: super::input("withdrawn"), timestamp: chrono::Utc::now(), correlation: None,
        }).unwrap();
        store.remove_pending(&crate::durable::PendingInboundRef { sequence: item.sequence, revision: 0 }).unwrap();
        assert!(store.observation_read_cut().unwrap().read.mutation_revision > page.read_cut.source_cut.as_ref().unwrap().read.mutation_revision);
        let rejected = crate::runtime_client::trace_observation::history_page(store.as_ref(), &page.read_cut, "inbound.pending", 0, 1).unwrap_err();
        eprintln!("pending rejected {rejected:?}, reading immutable content");
        let MethodResult::ContentChunk { chunk } = call(&connection, 46800, Method::SessionTraceContentRead {
            session_id, node_id: None, cut: page.read_cut, content_ref: reference, offset: 0, max_bytes: 64,
        }).await else { panic!("missing immutable bytes") };
        let got = base64::engine::general_purpose::STANDARD.decode(chunk.data_base64).unwrap();
        assert_eq!(got, &text.as_bytes()[..64]);
        fixture.gates[0].release();
        fixture.close().await;
    }).await;
}
