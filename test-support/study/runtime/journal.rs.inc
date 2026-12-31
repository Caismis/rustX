        let reasons: Vec<_> = journal(&child.store).into_iter().filter_map(|event| {
            match event {
                RuntimeEvent::AttemptCancelled { reason, .. } => Some(reason),
                _ => None,
            }
        }).collect();
        eprintln!("parent={expected_detail} child={reasons:?}");
        let winner = if user_first {
            CancellationReason::UserRequested
        } else {
            CancellationReason::RuntimeShutdown
        };
        assert_eq!(reasons, vec![winner], "journal provenance violation");
        child.runtime.shutdown().await.unwrap();
    }
}
