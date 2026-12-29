#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn external_lock() {
    for poison in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let script = vec![
            test_support::FakeStep::Emit(crate::model::event::ModelEvent::Started),
            test_support::FakeStep::ParkUntilCancelled,
        ];
        let (runtime, model) = test_support::headless_runtime(&dir, vec![script], None, None).await;
        runtime.activate();
        runtime.submit_inbound(test_support::text_content("park")).await.unwrap();
        model.parks().wait_for(|n| *n == 1).await.unwrap();
        if poison {
            let inner = runtime.inner.clone();
            let fault = std::thread::spawn(move || {
                let _guard = inner.state.lock().unwrap();
                panic!("injected coordinator panic");
            });
            assert_eq!(fault.join().unwrap_err().downcast_ref::<&str>(), Some(&"injected coordinator panic"));
            assert!(runtime.submit_inbound(test_support::text_content("blocked")).await.is_err());
        }
        match runtime.cancel_active_attempt() {
            Err(attempt::CancelAttemptError::NoCurrentAttempt) if poison => {
                panic!("OWNERSHIP lock parked cancellation=NoCurrentAttempt");
            }
            result => { result.unwrap(); }
        }
        let settled = runtime.attempt_settlement(0).await;
        assert!(matches!(settled.outcome, attempt::NativeAttemptOutcome::Cancelled | attempt::NativeAttemptOutcome::ModelFailed));
        let _ = runtime.shutdown().await;
        eprintln!("OWNERSHIP lock poison={poison} cancellation=accepted settled");
    }
}
