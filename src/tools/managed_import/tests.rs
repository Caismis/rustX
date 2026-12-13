use super::*;
use crate::{
    session_execution_support::ExecutionFixture,
    tools::{
        environment::ToolEnvironment, executor::ProgressReporter,
        managed_output::ManagedToolOutput, types::ToolProgress, workspace::Workspace,
    },
};

struct NoProgress;
impl ProgressReporter for NoProgress {
    fn report(&self, _: ToolProgress) {}
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn selected_text_and_verified_artifacts_are_ordinary_client_files() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let execution = ExecutionFixture::new(workspace.path());
    let workspace = Workspace::for_session(workspace.path(), execution.scope.clone()).unwrap();
    let owner = ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let artifacts = ArtifactStore::new(owner.clone(), dir.path().join("artifacts")).unwrap();
    let output = ManagedToolOutput::new(owner.clone(), dir.path().join("output")).unwrap();
    let environment = ToolEnvironment::new();
    let cancellation = ExecutionCancellation::detached(
        CancellationSignal::new(),
        CancellationReason::UserRequested,
    );
    let context = ToolExecutionContext::new(
        &owner,
        None,
        cancellation.clone(),
        &workspace,
        &NoProgress,
        &artifacts,
        &output,
        &environment,
    );

    // The scalar crosses a transport boundary. No invisible delimiter or
    // preview marker may be inserted into the selected text.
    let text = format!("{}🦀\nlast", "a".repeat(MAX_RAW_CHUNK_BYTES - 1));
    let path = publish_text(&context, &text).await.unwrap();
    assert!(path.is_absolute() && !path.starts_with(dir.path()));
    assert!(locator_at(&path).is_some());
    let page = execution
        .scope
        .read_page(&path, 2, Some(1), false, &cancellation)
        .await
        .unwrap();
    assert_eq!(page.text, "last");
    assert_eq!(std::fs::read(&path).unwrap(), text.as_bytes());

    assert!(output.ensure_model_mutation_allowed(&path).is_err());
    let mut writer = Writer::new(&context).unwrap();
    writer.append(&[255, 0, 128]).await.unwrap();
    let prefix = writer
        .finish_with_extent(SaveExtent::ContiguousPrefix)
        .await
        .unwrap();
    assert_eq!(std::fs::read(&prefix).unwrap(), [255, 0, 128]);
    assert!(
        Writer::new(&context)
            .unwrap()
            .finish_with_extent(SaveExtent::ContiguousPrefix)
            .await
            .is_err()
    );
    let empty = publish_bytes(&context, &[]).await.unwrap();
    assert_eq!(std::fs::metadata(&empty).unwrap().len(), 0);

    let bytes = [0, 255, 128, 13, 10].repeat(MAX_RAW_CHUNK_BYTES / 2);
    let reference = FileReference {
        artifact_id: artifacts.put_bounded(&bytes).unwrap(),
        name: Some("../../untrusted.png".to_owned()),
        mime_type: Some("application/pdf; version=1.7".to_owned()),
        description: None,
    };
    let file = publish_artifact(&context, &reference).await.unwrap();
    assert_eq!(file.extension().unwrap(), "pdf");
    assert!(
        locator_at(&file).is_none(),
        "use the Client document decoder"
    );
    let locator = Locator::parse(file.to_str().unwrap()).unwrap();
    let conversation =
        rustx_execution_protocol::save::ConversationId::parse(owner.as_str()).unwrap();
    let mut received = Vec::new();
    loop {
        let page = execution
            .scope
            .read_saved_output_range(
                locator.clone(),
                conversation.clone(),
                received.len() as u64,
                &cancellation,
            )
            .await
            .unwrap();
        received.extend_from_slice(&page.bytes);
        if page.next_offset.is_none() {
            break;
        }
    }
    assert_eq!(received, bytes);
    let source = artifacts
        .root()
        .join(format!("{}.bin", reference.artifact_id.as_str()));
    std::fs::write(source, vec![0; bytes.len()]).unwrap();
    assert!(publish_artifact(&context, &reference).await.is_err());
    assert_eq!(std::fs::read(&file).unwrap(), bytes);
    execution.settle().await;
    assert!(!path.exists() && !file.exists() && !prefix.exists() && !empty.exists());
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "opt-in bwrap proof with RUSTX_MOUNT_VIEW_PROOF"]
async fn saved_path_exists_only_on_the_admitted_client_mount() {
    assert!(std::env::var_os("RUSTX_MOUNT_VIEW_PROOF").is_some());
    let logical = tempfile::tempdir().unwrap();
    let physical = tempfile::tempdir().unwrap();
    let execution = ExecutionFixture::with_mount_view(logical.path(), Some(physical.path()));
    let owner = ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let cancellation = ExecutionCancellation::detached(
        CancellationSignal::new(),
        CancellationReason::UserRequested,
    );
    let mut writer = Writer::start(
        Some(&execution.scope),
        &owner,
        &cancellation,
        ContentFormat::NormalizedUtf8V1,
    )
    .unwrap();
    writer.append(b"client only").await.unwrap();
    let path = writer.finish().await.unwrap();
    assert!(path.starts_with(execution.mount_scratch().unwrap()));
    assert!(!path.exists(), "the Server cannot open the Client's file");
    let page = execution
        .scope
        .read_page(&path, 1, None, false, &cancellation)
        .await
        .unwrap();
    assert_eq!(page.text, "client only");
    execution.settle().await;
}

#[tokio::test]
async fn absent_client_is_terminal_at_the_crossing_and_cancellation_prevents_selection() {
    let owner = ConversationId::new("conv_36524fd8-f674-7fc2-8125-06d01fee0e18");
    let signal = CancellationSignal::new();
    let cancellation =
        ExecutionCancellation::detached(signal.clone(), CancellationReason::UserRequested);
    let mut import = Import::Prefix {
        scope: None,
        conversation: owner.clone(),
        cancellation: cancellation.clone(),
        prefix: Vec::new(),
    };
    import.push(&"x".repeat(FOREGROUND_TOOL_RESULT_PREVIEW_BYTES));
    assert!(matches!(import, Import::Prefix { .. }));
    import.push("!");
    import.push("more");
    assert_eq!(import.finish().await, Some(Err(NO_CLIENT.into())));
    signal.cancel();
    assert_eq!(
        Writer::start(None, &owner, &cancellation, ContentFormat::Bytes)
            .err()
            .as_deref(),
        Some(CANCELLED)
    );
}
