use crate::app_server::protocol::{AttachmentTarget, Method};

#[derive(Clone, Copy)]
pub(super) enum Family<'a> {
    Connection,
    Environment,
    Delivery,
    Attachment,
    Catalog,
    History,
    Configuration,
    Scheduler,
    Runtime(&'a AttachmentTarget),
}

impl Family<'_> {
    #[allow(clippy::too_many_lines)]
    pub(super) fn of(method: &Method) -> Family<'_> {
        match method {
            Method::CommandExec(..)
            | Method::CommandWrite(..)
            | Method::CommandResize { .. }
            | Method::CommandTerminate { .. }
            | Method::FsReadFile { .. }
            | Method::FsReadToolFile { .. }
            | Method::FsWriteFile { .. }
            | Method::FsReadDirectory { .. }
            | Method::FsGetMetadata { .. }
            | Method::FsCreateDirectory { .. }
            | Method::FsRemove { .. }
            | Method::FsCopy { .. }
            | Method::FsMove { .. }
            | Method::FsWatch { .. }
            | Method::FsUnwatch { .. } => Family::Environment,
            Method::ConfigurationGet { target, .. }
            | Method::ConfigurationValueRead { target, .. }
            | Method::ConfigurationPage { target, .. }
            | Method::ModelGet { target, .. }
            | Method::ModelCatalog { target, .. }
            | Method::ModelSet { target, .. }
            | Method::ModelSelect { target, .. }
            | Method::Capability { target, .. }
            | Method::AgentArtifactRead { target, .. }
            | Method::ArtifactRead { target, .. }
            | Method::SessionUploadPrepare { target, .. }
            | Method::SessionUploadStatus { target, .. }
            | Method::Trace { target, .. }
            | Method::Projections { target, .. }
            | Method::TraceDetail { target, .. }
            | Method::TraceLive { target, .. }
            | Method::TraceLocateTool { target, .. }
            | Method::TraceLocateWorkflow { target, .. }
            | Method::AgentTraceLocateWorkflow { target, .. }
            | Method::Goal { target, .. }
            | Method::SupervisedJobs { target, .. }
            | Method::JobOutput { target, .. }
            | Method::JobKill { target, .. }
            | Method::JobStatus { target, .. }
            | Method::JobList { target, .. }
            | Method::JobWait { target, .. }
            | Method::JobCancel { target, .. }
            | Method::AgentAnswer { target, .. }
            | Method::AgentStatus { target, .. }
            | Method::AgentList { target, .. }
            | Method::AgentObserve { target, .. }
            | Method::AgentStatistics { target, .. }
            | Method::AgentSendMessage { target, .. }
            | Method::AgentWait { target, .. }
            | Method::AgentInterrupt { target, .. }
            | Method::AgentTrace { target, .. }
            | Method::AgentTraceDetail { target, .. }
            | Method::AgentTraceLocateTool { target, .. }
            | Method::AgentTranscript { target, .. }
            | Method::AgentTurns { target, .. }
            | Method::CompactContext { target, .. }
            | Method::SessionBoundaries { target, .. }
            | Method::SessionCheckpoint { target, .. }
            | Method::ConversationContentRead { target, .. }
            | Method::ConversationChanges { target, .. }
            | Method::ConversationChangeDiff { target, .. }
            | Method::ConversationCheckpointPage { target, .. }
            | Method::InteractionValueRead { target, .. }
            | Method::ConversationCheckpointValueRead { target, .. }
            | Method::ConversationWorkflowRunSnapshotHeader { target, .. }
            | Method::ConversationWorkflowRunSnapshotChunk { target, .. }
            | Method::ConversationWorkflowTraceNode { target, .. }
            | Method::SessionSubscribe { target, .. }
            | Method::InboundEdit { target, .. }
            | Method::InboundRemove { target, .. }
            | Method::InboundSteer { target, .. }
            | Method::TurnCancel { target, .. } => Family::Runtime(target),
            Method::WorkflowScheduledRecovery { .. }
            | Method::WorkflowScheduledCancel { .. }
            | Method::WorkflowScheduledReconcile { .. }
            | Method::ScheduleList { .. }
            | Method::SchedulePromptPage { .. }
            | Method::ScheduleCatalog { .. }
            | Method::ScheduleGet { .. }
            | Method::ScheduleCommand { .. } => Family::Scheduler,
            Method::Initialize(_)
            | Method::ServerInfo { .. }
            | Method::ServerDiagnostics { .. }
            | Method::AgentObserveCancel { .. }
            | Method::DeliveryCancel { .. } => Family::Connection,
            Method::AuxiliaryClassify { .. }
            | Method::AuxiliaryBtw { .. }
            | Method::AuxiliaryStatus { .. }
            | Method::AuxiliaryResult { .. }
            | Method::AuxiliaryCancel { .. }
            | Method::AuxiliaryDiscard { .. }
            | Method::AuxiliarySubmissionLookup { .. }
            | Method::AgentDeliveryRead { .. }
            | Method::AgentDeliveryLocate { .. }
            | Method::DeliveryRange { .. }
            | Method::DeliveryRead { .. }
            | Method::DeliveryLocate { .. } => Family::Delivery,
            Method::SessionAttach { .. }
            | Method::SessionRetryInitialization { .. }
            | Method::SessionDetach { .. }
            | Method::SessionAttachmentStatus { .. } => Family::Attachment,
            Method::ThreadToolsRead { .. }
            | Method::ThreadToolsProvide { .. }
            | Method::ThreadToolsStage { .. }
            | Method::ThreadToolsAbort { .. }
            | Method::ThreadRead { .. }
            | Method::ThreadList { .. }
            | Method::ThreadStatusRead { .. }
            | Method::ThreadLoadedList { .. }
            | Method::ThreadName { .. }
            | Method::ThreadArchive { .. }
            | Method::ThreadUnarchive { .. }
            | Method::SessionExportPrepare { .. }
            | Method::FleetReceipt { .. }
            | Method::FleetResources { .. }
            | Method::FleetCleanupSession { .. }
            | Method::FleetList { .. }
            | Method::FleetBoard { .. }
            | Method::FleetTask { .. }
            | Method::FleetCard { .. }
            | Method::PeerStatus { .. }
            | Method::PeerSetInbox { .. }
            | Method::PeerReply { .. }
            | Method::FleetCommand { .. }
            | Method::SessionSearchMessages(..)
            | Method::SessionList { .. }
            | Method::SessionCreate { .. }
            | Method::SessionRead { .. }
            | Method::SessionSummary { .. }
            | Method::SessionName { .. }
            | Method::SessionNode { .. }
            | Method::SessionNodeValueRead { .. }
            | Method::SessionTree { .. }
            | Method::SessionFork { .. }
            | Method::SessionForkProjection { .. }
            | Method::TurnStart { .. }
            | Method::TurnSteer { .. }
            | Method::InboundQueue { .. }
            | Method::InboundSubmissionLookup { .. }
            | Method::SessionSubmitBranch { .. }
            | Method::SessionForkReceipt { .. }
            | Method::SessionBranchReceipt { .. }
            | Method::SessionBranch { .. }
            | Method::SessionSwitchNode { .. }
            | Method::SessionDeletePreview { .. }
            | Method::SessionDelete { .. }
            | Method::SessionRecoverDeletion { .. } => Family::Catalog,
            Method::SessionHistory { .. }
            | Method::ConversationTurns { .. }
            | Method::SessionMessageVersions { .. }
            | Method::SessionNodeOriginHistory { .. }
            | Method::SessionTraceHistory { .. }
            | Method::SessionTraceSearch { .. }
            | Method::SessionTraceHistoryLocateTool { .. }
            | Method::SessionTraceHistoryDetail { .. }
            | Method::SessionTracePage { .. }
            | Method::SessionTraceValueRead { .. }
            | Method::SessionTraceContentRead { .. }
            | Method::SessionWorkflowRunSnapshotHeader { .. }
            | Method::SessionWorkflowRunSnapshotChunk { .. }
            | Method::SessionWorkflowTraceNode { .. }
            | Method::SessionHistoryContentRead { .. }
            | Method::SessionHistoryPage { .. }
            | Method::SessionHistoryValueRead { .. }
            | Method::SessionStatistics { .. }
            | Method::SessionEditorRead { .. } => Family::History,
            Method::McpCatalog { .. }
            | Method::PluginList(_)
            | Method::PluginRefresh(_)
            | Method::SkillsList { .. }
            | Method::SkillsRead { .. }
            | Method::SourcesRead { .. }
            | Method::HooksList { .. }
            | Method::HooksRead { .. }
            | Method::HooksWrite { .. }
            | Method::McpSourceRead { .. }
            | Method::McpOauth { .. }
            | Method::PythonWorkbench { .. }
            | Method::McpProbe { .. }
            | Method::ModelProbe { .. }
            | Method::SourcesPage { .. }
            | Method::SourcesValueRead { .. }
            | Method::SourcesWrite { .. }
            | Method::WorkflowList { .. }
            | Method::WorkflowRead { .. }
            | Method::WorkflowDocumentBegin { .. }
            | Method::WorkflowDocumentWrite { .. }
            | Method::WorkflowDocumentFinish { .. }
            | Method::WorkflowDocumentRead { .. }
            | Method::WorkflowDocumentRelease { .. }
            | Method::WorkflowCheckReportRead { .. }
            | Method::WorkflowCheckReportRelease { .. }
            | Method::WorkflowModelChoices { .. }
            | Method::WorkflowToolCatalog { .. }
            | Method::WorkflowCheck { .. }
            | Method::WorkflowAnalyze { .. }
            | Method::SettingsRead { .. }
            | Method::ResourceUpload(_)
            | Method::SessionInputsWrite { .. }
            | Method::SettingsValueRead { .. }
            | Method::ConfigurationReconcile { .. }
            | Method::SessionApplicationValueRead { .. }
            | Method::SessionConfiguration { .. } => Family::Configuration,
        }
    }
}
