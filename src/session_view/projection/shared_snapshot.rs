//! Internal copy-on-write domains. Published seeds share immutable values;
//! any mutable domain access detaches only that domain from issued snapshots.
use crate::model::session::SessionModelView;
use crate::observation::capability_source::CapabilityView;
use crate::observation::interaction::ViewInteractionHeader;
use crate::observation::resource_source::ViewResources;
use crate::observation::status::AgentStatusView;
use crate::observation::transcript::{
    ViewTranscriptCursor, ViewTranscriptEntry, ViewTranscriptPage,
};
use crate::runtime::identity::ConversationId;
use crate::session_view::snapshot::{
    InboundDiagnostics, RuntimeDurabilityFailure, ViewAgent, ViewContext, ViewJob,
    ViewMessageDescriptorHead, ViewModelStatus, ViewSnapshot,
};
use rustx_declarations::runtime::permission::mode::ExecutionPermissionMode as ApprovalMode;
use rustx_transcript::message::types::MessageBlock;
use rustx_transcript::tools::todo::TodoSnapshot;
use serde::{Serialize, Serializer};
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

#[derive(Debug)]
pub(crate) struct CowDomain<T>(Arc<T>);
impl<T> Clone for CowDomain<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}
impl<T> From<T> for CowDomain<T> {
    fn from(value: T) -> Self {
        Self(Arc::new(value))
    }
}
impl<T: Default> Default for CowDomain<T> {
    fn default() -> Self {
        T::default().into()
    }
}
impl<T> Deref for CowDomain<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}
impl<T: Clone> DerefMut for CowDomain<T> {
    fn deref_mut(&mut self) -> &mut T {
        Arc::make_mut(&mut self.0)
    }
}
impl<T> CowDomain<T> {
    pub(super) fn value(&self) -> &T {
        &self.0
    }
    pub(super) fn owner(&self) -> &Arc<T> {
        &self.0
    }
    pub(super) fn same_owner(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl<T: Clone> CowDomain<T> {
    pub(crate) fn owned(&self) -> T {
        self.0.as_ref().clone()
    }
    pub(super) fn replace_from(&mut self, value: &T) {
        *self = value.clone().into();
    }
}
impl<T: PartialEq> PartialEq for CowDomain<T> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
impl<T: PartialEq> PartialEq<T> for CowDomain<T> {
    fn eq(&self, other: &T) -> bool {
        self.0.as_ref() == other
    }
}
impl<T: Eq> Eq for CowDomain<T> {}
impl<T: Serialize> Serialize for CowDomain<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}
impl<T: schemars::JsonSchema> schemars::JsonSchema for CowDomain<T> {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        T::schema_name()
    }
    fn schema_id() -> std::borrow::Cow<'static, str> {
        T::schema_id()
    }
    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        T::json_schema(generator)
    }
}
impl<'a, T> IntoIterator for &'a CowDomain<T>
where
    &'a T: IntoIterator,
{
    type Item = <&'a T as IntoIterator>::Item;
    type IntoIter = <&'a T as IntoIterator>::IntoIter;
    fn into_iter(self) -> Self::IntoIter {
        self.value().into_iter()
    }
}
impl<'a, T: Clone> IntoIterator for &'a mut CowDomain<T>
where
    &'a mut T: IntoIterator,
{
    type Item = <&'a mut T as IntoIterator>::Item;
    type IntoIter = <&'a mut T as IntoIterator>::IntoIter;
    fn into_iter(self) -> Self::IntoIter {
        self.deref_mut().into_iter()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct SharedSnapshot {
    pub(crate) settings_evidence: super::super::settings::SettingsEvidence,
    pub(crate) effective_plugins: CowDomain<Option<super::super::settings::EffectivePlugins>>,
    pub(crate) workflows: Header<crate::runtime::workflow::read_model::WorkflowSnapshot>,
    pub(crate) conversation_id: ConversationId,
    pub(crate) shutting_down: bool,
    pub(crate) effective_approval_mode: ApprovalMode,
    pub(crate) durability_failure: CowDomain<Option<RuntimeDurabilityFailure>>,
    pub(crate) messages: CowDomain<Vec<MessageBlock>>,
    pub(crate) message_descriptors: CowDomain<ViewMessageDescriptorHead>,
    pub(crate) transcript: SharedTranscript,
    pub(crate) trace: SharedTrace,
    pub(crate) trace_updates: CowDomain<Vec<crate::observation::trace::TraceLifecycle>>,
    pub(crate) attempt: CowDomain<Option<super::shared_attempt::SharedAttempt>>,
    pub(crate) inbound: CowDomain<InboundDiagnostics>,
    pub(crate) pending_interactions: CowDomain<Vec<ViewInteractionHeader>>,
    pub(crate) jobs: CowDomain<Vec<ViewJob>>,
    pub(crate) agents: CowDomain<Vec<ViewAgent>>,
    pub(crate) statuses: CowDomain<Vec<AgentStatusView>>,
    pub(crate) context: CowDomain<ViewContext>,
    pub(crate) capabilities: CapabilityHeader,
    pub(crate) resources: CowDomain<ViewResources>,
    pub(crate) model: CowDomain<Option<SessionModelView>>,
    pub(crate) model_status: Option<ViewModelStatus>,
    pub(crate) todos: CowDomain<Option<TodoSnapshot>>,
    pub(crate) goal: CowDomain<Option<rustx_observation::goal::ViewGoal>>,
}
impl SharedSnapshot {
    #[cfg(test)]
    pub(crate) fn materialize(&self) -> ViewSnapshot {
        ViewSnapshot {
            settings_evidence: self.settings_evidence,
            effective_plugins: self.effective_plugins.owned(),
            workflows: (*self.workflows).clone(),
            conversation_id: self.conversation_id.clone(),
            shutting_down: self.shutting_down,
            effective_approval_mode: self.effective_approval_mode,
            durability_failure: self.durability_failure.owned(),
            messages: self.messages.owned(),
            message_descriptors: self.message_descriptors.iter().cloned().collect(),
            transcript: self.transcript.owned(),
            trace: self.trace.owned(),
            trace_updates: self.trace_updates.owned(),
            attempt: self.attempt.public(),
            inbound: self.inbound.owned(),
            pending_interactions: self.pending_interactions.owned(),
            jobs: self.jobs.owned(),
            agents: self.agents.owned(),
            statuses: self.statuses.owned(),
            context: self.context.owned(),
            capabilities: (*self.capabilities).clone(),
            resources: self.resources.owned(),
            model: self.model.owned(),
            model_status: self.model_status,
            todos: self.todos.owned(),
            goal: self.goal.owned(),
        }
    }
}
impl PartialEq<SharedSnapshot> for ViewSnapshot {
    fn eq(&self, other: &SharedSnapshot) -> bool {
        self.settings_evidence == other.settings_evidence
            && self.effective_plugins == *other.effective_plugins
            && self.workflows == *other.workflows
            && self.conversation_id == other.conversation_id
            && self.shutting_down == other.shutting_down
            && self.effective_approval_mode == other.effective_approval_mode
            && self.durability_failure == *other.durability_failure
            && self.messages == *other.messages
            && self
                .message_descriptors
                .iter()
                .eq(other.message_descriptors.iter())
            && other.transcript == self.transcript
            && other.trace == self.trace
            && self.trace_updates == *other.trace_updates
            && self.attempt == other.attempt.public()
            && self.inbound == *other.inbound
            && self.pending_interactions == *other.pending_interactions
            && self.jobs == *other.jobs
            && self.agents == *other.agents
            && self.statuses == *other.statuses
            && self.context == *other.context
            && self.capabilities == *other.capabilities
            && self.resources == *other.resources
            && self.model == *other.model
            && self.model_status == other.model_status
            && self.todos == *other.todos
            && self.goal == *other.goal
    }
}
impl PartialEq<ViewSnapshot> for SharedSnapshot {
    fn eq(&self, other: &ViewSnapshot) -> bool {
        other == self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct SharedTranscript {
    pub(crate) model_recovery: Option<Arc<crate::observation::model_recovery::ModelRecoveryView>>,
    pub(crate) source_cut: Option<rustx_session::observation::ObservationReadCut>,
    pub(crate) content: crate::observation::metadata::MetadataFragment<
        Vec<crate::observation::cut::ContentBinding>,
    >,
    pub(crate) collections: crate::observation::metadata::MetadataFragment<
        Vec<crate::observation::cut::CollectionFrontier>,
    >,
    pub(crate) deferred_entries: crate::observation::metadata::MetadataFragment<
        Vec<crate::observation::cut::CheckpointPageItem>,
    >,
    pub(crate) inherited_through: Option<ViewTranscriptCursor>,
    pub(crate) statistics:
        CowDomain<Option<crate::observation::statistics::ConversationStatistics>>,
    pub(crate) entries:
        crate::observation::metadata::MetadataFragment<Vec<Arc<ViewTranscriptEntry>>>,
    pub(crate) next_cursor: Option<ViewTranscriptCursor>,
}
impl From<ViewTranscriptPage> for SharedTranscript {
    fn from(value: ViewTranscriptPage) -> Self {
        let ViewTranscriptPage {
            model_recovery,
            source_cut,
            content,
            collections,
            deferred_entries,
            inherited_through,
            statistics,
            entries,
            next_cursor,
        } = value;
        Self {
            model_recovery,
            source_cut,
            content,
            collections,
            deferred_entries,
            inherited_through,
            statistics: statistics.into(),
            entries,
            next_cursor,
        }
    }
}
impl SharedTranscript {
    pub(super) fn install(&mut self, transcript: &ViewTranscriptPage) {
        self.model_recovery.clone_from(&transcript.model_recovery);
        self.source_cut.clone_from(&transcript.source_cut);
        if self.content != transcript.content {
            self.content.clone_from(&transcript.content);
        }
        if self.collections != transcript.collections {
            self.collections.clone_from(&transcript.collections);
        }
        // Nonempty payloads can contain ordered JSON or signed zero, so
        // PartialEq cannot authorize keeping their old immutable owners.
        if !self.deferred_entries.is_empty() || !transcript.deferred_entries.is_empty() {
            self.deferred_entries
                .clone_from(&transcript.deferred_entries);
        }
        self.inherited_through = transcript.inherited_through;
        if self.statistics.is_some() || transcript.statistics.is_some() {
            self.statistics.replace_from(&transcript.statistics);
        }
        if !self.entries.is_empty() || !transcript.entries.is_empty() {
            self.entries.clone_from(&transcript.entries);
        }
        self.next_cursor = transcript.next_cursor;
    }
    pub(crate) fn owned(&self) -> ViewTranscriptPage {
        ViewTranscriptPage {
            model_recovery: self.model_recovery.clone(),
            source_cut: self.source_cut.clone(),
            content: self.content.clone(),
            collections: self.collections.clone(),
            deferred_entries: self.deferred_entries.clone(),
            inherited_through: self.inherited_through,
            statistics: self.statistics.owned(),
            entries: self.entries.clone(),
            next_cursor: self.next_cursor,
        }
    }
}
impl PartialEq<ViewTranscriptPage> for SharedTranscript {
    fn eq(&self, other: &ViewTranscriptPage) -> bool {
        self.model_recovery == other.model_recovery
            && self.source_cut == other.source_cut
            && self.content == other.content
            && self.collections == other.collections
            && self.deferred_entries == other.deferred_entries
            && self.inherited_through == other.inherited_through
            && *self.statistics == other.statistics
            && self.entries == other.entries
            && self.next_cursor == other.next_cursor
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct SharedTrace {
    pub(crate) read_cut: Option<crate::observation::cut::ViewSources>,
    pub(crate) records: CowDomain<Vec<crate::observation::trace::TraceRecord>>,
    pub(crate) updates: CowDomain<Vec<crate::observation::trace::TraceLifecycle>>,
    pub(crate) next_cursor: Option<crate::observation::trace::TraceCursor>,
}
impl From<crate::observation::trace::TracePage> for SharedTrace {
    fn from(value: crate::observation::trace::TracePage) -> Self {
        let crate::observation::trace::TracePage {
            read_cut,
            records,
            updates,
            record_cuts: _,
            next_cursor,
        } = value;
        Self {
            read_cut,
            records: records.into(),
            updates: updates.into(),
            next_cursor,
        }
    }
}
impl SharedTrace {
    pub(super) fn install(&mut self, trace: &crate::observation::trace::TracePage) {
        self.read_cut.clone_from(&trace.read_cut);
        if !self.records.is_empty() || !trace.records.is_empty() {
            self.records.replace_from(&trace.records);
        }
        if !self.updates.is_empty() || !trace.updates.is_empty() {
            self.updates.replace_from(&trace.updates);
        }
        self.next_cursor.clone_from(&trace.next_cursor);
    }
    #[cfg(test)]
    pub(crate) fn owned(&self) -> crate::observation::trace::TracePage {
        crate::observation::trace::TracePage {
            read_cut: self.read_cut.clone(),
            records: self.records.owned(),
            updates: self.updates.owned(),
            record_cuts: std::collections::BTreeMap::default(),
            next_cursor: self.next_cursor.clone(),
        }
    }
}
impl PartialEq<crate::observation::trace::TracePage> for SharedTrace {
    fn eq(&self, other: &crate::observation::trace::TracePage) -> bool {
        self.read_cut == other.read_cut
            && *self.records == other.records
            && *self.updates == other.updates
            && self.next_cursor == other.next_cursor
    }
}

impl SharedTrace {
    pub(super) fn stamp_cut(&mut self, cut: &crate::observation::cut::ViewSources) {
        if self.read_cut.is_none() && (!self.records.is_empty() || !self.updates.is_empty()) {
            self.read_cut = Some(cut.clone());
        }
    }
}

type HeaderInit<T, M> = Box<dyn FnOnce() -> (T, M) + Send + Sync>;
type HeaderCell<T, M> = std::sync::LazyLock<(T, M), HeaderInit<T, M>>;

/// The body and paging evidence belong to one immutable publication.
#[derive(Clone, Debug)]
pub(crate) struct Header<T, M = Vec<crate::observation::cut::CollectionFrontier>>(
    Arc<HeaderCell<T, M>>,
);
impl<T, M> Header<T, M> {
    pub(super) fn new(init: impl FnOnce() -> (T, M) + Send + Sync + 'static) -> Self {
        Self(Arc::new(std::sync::LazyLock::new(Box::new(init))))
    }
    pub(super) fn metadata(&self) -> &M {
        &self.0.1
    }
    pub(super) fn same_owner(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl<T: Send + Sync + 'static, M: Default> From<T> for Header<T, M> {
    fn from(value: T) -> Self {
        Self::new(move || (value, M::default()))
    }
}
pub(crate) type CapabilityHeader =
    Header<Arc<CapabilityView>, crate::observation::capability_source::PreparedCapabilityHead>;
impl From<CapabilityView> for CapabilityHeader {
    fn from(value: CapabilityView) -> Self {
        Self::new(move || {
            let head = crate::observation::capability_source::PreparedCapabilityHead::new(
                &value,
                Vec::new(),
            );
            (Arc::new(value), head)
        })
    }
}
impl From<crate::observation::capability_source::CapabilityReadSource> for CapabilityHeader {
    fn from(source: crate::observation::capability_source::CapabilityReadSource) -> Self {
        Self::new(move || {
            let head = source.prepared_head().clone();
            (Arc::new(head.header()), head)
        })
    }
}
impl<T, M> Deref for Header<T, M> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0.0
    }
}
impl<T: PartialEq, M> PartialEq for Header<T, M> {
    fn eq(&self, other: &Self) -> bool {
        self.same_owner(other) || **self == **other
    }
}
impl<T: Serialize, M> Serialize for Header<T, M> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.deref().serialize(s)
    }
}
