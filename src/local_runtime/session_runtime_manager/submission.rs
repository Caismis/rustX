use super::{
    RuntimeManagerError, SessionController, SessionId, SessionNodeId, SessionRuntimeManager,
};
use crate::local_runtime::composition::SubmissionIntent;
use crate::local_runtime::session::{SessionError, SessionInputTarget, uploads::UserInputBlock};
use crate::session_view::{
    ViewError,
    host::{InputMode, InputReceipt},
};

#[derive(Debug)]
pub(crate) enum SubmissionError {
    InvalidInputId,
    StaleSelection,
    Session(SessionError),
    Runtime(RuntimeManagerError),
}

impl From<RuntimeManagerError> for SubmissionError {
    fn from(error: RuntimeManagerError) -> Self {
        Self::Runtime(error)
    }
}

impl SessionRuntimeManager {
    pub(crate) async fn register_submission(
        &self,
        session: &SessionId,
        node: &SessionNodeId,
        received: SubmissionIntent,
    ) -> Result<Option<std::sync::Arc<super::ManagedRuntime>>, RuntimeManagerError> {
        let receipt = self.accept_submission_intent(session, node, received)?;
        self.record_submission_intent(receipt).await
    }

    pub(crate) async fn submit_input(
        &self,
        target: SessionInputTarget,
        content: Vec<UserInputBlock>,
        input_id: String,
        mode: InputMode,
    ) -> Result<InputReceipt, SubmissionError> {
        let received = SubmissionIntent::now();
        let correlation = rustx_session::inbox::input_correlation(&input_id)
            .ok_or(SubmissionError::InvalidInputId)?;
        validate_selection(&self.sessions, &target).await?;
        let canonical = input_content(&self.sessions, &target, content).await?;
        let runtime = match self
            .register_submission(&target.session_id, &target.node_id, received)
            .await?
        {
            Some(runtime) => runtime,
            None => self.load(&target.session_id, Some(&target.node_id)).await?,
        };
        let sessions = self.sessions.clone();
        runtime
            .client()
            .start_operation(move |lease| {
                let owner = lease.input_owner();
                async move {
                    let owner = owner?;
                    // Loading the runtime may have yielded to a selection change.
                    validate_selection(&sessions, &target).await?;
                    Ok(owner
                        .submit_input(canonical, correlation, mode)
                        .await
                        .map_err(RuntimeManagerError::Client)?)
                }
            })?
            .await
            .map_err(|_| RuntimeManagerError::Client(ViewError::OutcomeUnknown))?
    }
}

async fn input_content(
    sessions: &SessionController,
    target: &SessionInputTarget,
    content: Vec<UserInputBlock>,
) -> Result<Vec<rustx_transcript::message::types::UserContentBlock>, SubmissionError> {
    let receipts: Vec<_> = content
        .iter()
        .filter_map(|block| match block {
            UserInputBlock::Upload(receipt) => Some(receipt.clone()),
            UserInputBlock::Text(_) => None,
        })
        .collect();
    let mut uploads = if receipts.is_empty() {
        Vec::new()
    } else {
        sessions
            .uploaded_content(&target.session_id, &receipts)
            .await
            .map_err(SubmissionError::Session)?
    }
    .into_iter();
    let mut canonical = Vec::with_capacity(content.len());
    for block in content {
        match block {
            UserInputBlock::Text(text) => {
                canonical.push(rustx_transcript::message::types::UserContentBlock::Text(
                    text,
                ));
            }
            UserInputBlock::Upload(_) => {
                canonical.push(uploads.next().expect("validated receipt collection"));
            }
        }
    }

    Ok(canonical)
}

async fn validate_selection(
    sessions: &SessionController,
    target: &SessionInputTarget,
) -> Result<(), SubmissionError> {
    let node = sessions
        .resolve_session_target(&target.session_id, None)
        .await
        .map_err(SubmissionError::Session)?;
    if node.id != target.node_id || node.conversation_id != target.conversation_id {
        return Err(SubmissionError::StaleSelection);
    }
    Ok(())
}
