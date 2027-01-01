use super::*;
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn clients_cannot_manufacture_canonical_upload_facts() {
    bounded(async {
        let f = Fixture::with_session_count(None, 1).await;
        let managed = f.load(0).await.unwrap().unwrap();
        let reference = rustx_transcript::message::content::UploadedFileRef {
            batch_id: "forged".into(),
            name: "file.txt".into(),
        };
        assert!(
            managed
                .client()
                .submit_inbound(vec![UserContentBlock::UploadedFile(reference)])
                .await
                .is_err()
        );
        assert_eq!(f.provider.request_bodies(), [] as [std::string::String; 0]);
        f.close().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn host_admits_exact_lineage_without_an_attachment_and_returns_durable_receipts() {
    use super::super::submission::SubmissionError;
    use crate::local_runtime::session::{SessionInputTarget, uploads::UserInputBlock};
    use crate::local_runtime::session_runtime_manager::RuntimeManagerError;
    use crate::session_view::{
        ViewError,
        host::{InputMode, InputReceipt},
    };

    bounded(async {
        let f = Fixture::new().await;
        let session = &f.sessions[0];
        let target = SessionInputTarget {
            session_id: session.id.clone(),
            node_id: session.active_node.clone(),
            conversation_id: session.active_conversation_id.clone(),
        };
        let content = || {
            vec![UserInputBlock::Text(
                rustx_transcript::message::content::TextBlock {
                    text: "hello".into(),
                },
            )]
        };
        let mut stale = target.clone();
        stale.conversation_id = f.sessions[1].active_conversation_id.clone();
        assert!(matches!(
            f.manager
                .submit_input(stale, content(), "first".into(), InputMode::Start)
                .await,
            Err(SubmissionError::StaleSelection)
        ));
        let InputReceipt::Turn {
            accepted,
            turn_id,
            started: true,
        } = f
            .manager
            .submit_input(target.clone(), content(), "first".into(), InputMode::Start)
            .await
            .unwrap()
        else {
            panic!("first input must start a turn")
        };
        f.gates[0].wait_entered().await;
        let InputReceipt::Turn {
            accepted: steer,
            turn_id: steered,
            started: false,
        } = f
            .manager
            .submit_input(
                target.clone(),
                content(),
                "steer".into(),
                InputMode::Steer(turn_id.clone()),
            )
            .await
            .unwrap()
        else {
            panic!("second input must steer")
        };
        assert_eq!(steered, turn_id);
        let InputReceipt::Queued(queued) = f
            .manager
            .submit_input(target.clone(), content(), "queue".into(), InputMode::Queue)
            .await
            .unwrap()
        else {
            panic!("expected queue receipt")
        };
        for (id, mode) in [
            ("first", InputMode::Start),
            ("steer", InputMode::Steer(turn_id.clone())),
            ("queue", InputMode::Queue),
            ("queue", InputMode::Steer(turn_id.clone())),
            ("steer", InputMode::Queue),
        ] {
            assert!(matches!(
                f.manager.submit_input(target.clone(), content(), id.into(), mode).await,
                Err(SubmissionError::Runtime(RuntimeManagerError::Client(
                    ViewError::InvalidState{message}
                ))) if message.contains("inbound/submissionLookup")
            ));
        }
        let runtime = f.load(0).await.unwrap().unwrap().inspect_runtime().unwrap();
        for (id, receipt) in [("first", accepted), ("steer", steer), ("queue", queued)] {
            let durable = runtime.lookup_input(id).unwrap().unwrap();
            assert_eq!(durable.message_id, receipt.message_id);
            assert_eq!(durable.inbound_sequence, receipt.inbound_sequence);
        }
        drop(runtime);
        f.close().await;
    })
    .await;
}
