use super::shared_snapshot::CowDomain;
use crate::model::session::AttemptModelView;
use crate::observation::tool::ForegroundToolExecution;
use crate::runtime::identity::AttemptId;
use crate::session_view::settings::AdmittedSettings;
use crate::session_view::snapshot::{InFlightAssistantMessage, ViewAttempt, ViewAttemptPhase};
use rustx_model::types::ModelUsage;
use serde::Serialize;

#[derive(Clone, Debug, Default)]
pub(crate) struct ModelPage {
    pub(super) deferred: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct SharedAttempt {
    pub attempt_id: Option<AttemptId>,
    pub attempt_id_source: Option<crate::observation::turn::AttemptIdentitySource>,
    pub phase: ViewAttemptPhase,
    pub turn: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_usage: Option<ModelUsage>,
    #[serde(skip_serializing_if = "CowDomain::is_none")]
    pub in_flight: CowDomain<Option<SharedInFlight>>,
    pub foreground: CowDomain<Vec<ForegroundToolExecution>>,
    pub model: super::shared_snapshot::Header<Option<Box<AttemptModelView>>, ModelPage>,
    pub execution_settings: CowDomain<Option<AdmittedSettings>>,
}
impl From<ViewAttempt> for SharedAttempt {
    fn from(value: ViewAttempt) -> Self {
        let ViewAttempt {
            attempt_id,
            attempt_id_source,
            phase,
            turn,
            last_usage,
            in_flight,
            foreground,
            model,
            execution_settings,
        } = value;
        Self {
            attempt_id,
            attempt_id_source,
            phase,
            turn,
            last_usage,
            in_flight: in_flight.into(),
            foreground: foreground.into(),
            model: model.into(),
            execution_settings: execution_settings.into(),
        }
    }
}
impl SharedAttempt {
    pub(crate) fn owned(&self) -> ViewAttempt {
        ViewAttempt {
            attempt_id: self.attempt_id.clone(),
            attempt_id_source: self.attempt_id_source.clone(),
            phase: self.phase.clone(),
            turn: self.turn,
            last_usage: self.last_usage.clone(),
            in_flight: self.in_flight.as_ref().map(SharedInFlight::owned),
            foreground: self.foreground.owned(),
            model: (*self.model).clone(),
            execution_settings: self.execution_settings.owned(),
        }
    }
}
impl From<Option<ViewAttempt>> for CowDomain<Option<SharedAttempt>> {
    fn from(value: Option<ViewAttempt>) -> Self {
        value.map(SharedAttempt::from).into()
    }
}
impl CowDomain<Option<SharedAttempt>> {
    pub(crate) fn public(&self) -> Option<ViewAttempt> {
        self.as_ref().map(SharedAttempt::owned)
    }
}
impl<T> CowDomain<Option<T>> {
    pub(super) fn is_none(&self) -> bool {
        self.value().is_none()
    }
}

#[cfg(test)]
impl PartialEq<Option<ViewAttempt>> for CowDomain<Option<SharedAttempt>> {
    fn eq(&self, other: &Option<ViewAttempt>) -> bool {
        &self.public() == other
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct SharedInFlight {
    pub request_id: Option<crate::runtime::identity::RequestId>,
    pub message_id: crate::runtime::identity::MessageId,
    pub blocks: SharedBlocks,
}
impl From<InFlightAssistantMessage> for SharedInFlight {
    fn from(value: InFlightAssistantMessage) -> Self {
        Self {
            request_id: value.request_id,
            message_id: value.message_id,
            blocks: SharedBlocks(value.blocks.into_iter().map(Into::into).collect()),
        }
    }
}
impl SharedInFlight {
    pub(super) fn owned(&self) -> InFlightAssistantMessage {
        InFlightAssistantMessage {
            request_id: self.request_id.clone(),
            message_id: self.message_id.clone(),
            blocks: self.blocks.iter().cloned().collect(),
        }
    }
}
impl From<Option<InFlightAssistantMessage>> for CowDomain<Option<SharedInFlight>> {
    fn from(value: Option<InFlightAssistantMessage>) -> Self {
        value.map(SharedInFlight::from).into()
    }
}
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(transparent)]
pub(crate) struct SharedBlocks(Vec<CowDomain<crate::session_view::snapshot::InFlightBlock>>);
impl SharedBlocks {
    pub(super) fn iter(
        &self,
    ) -> impl ExactSizeIterator<Item = &crate::session_view::snapshot::InFlightBlock> + Clone {
        self.0.iter().map(CowDomain::value)
    }
    pub(super) fn push(&mut self, block: crate::session_view::snapshot::InFlightBlock) {
        self.0.push(block.into());
    }
    pub(super) fn get(
        &self,
        index: usize,
    ) -> Option<&crate::session_view::snapshot::InFlightBlock> {
        self.0.get(index).map(CowDomain::value)
    }
    #[cfg(test)]
    pub(super) fn truncate(&mut self, length: usize) {
        self.0.truncate(length);
    }
    #[cfg(test)]
    pub(super) fn swap(&mut self, a: usize, b: usize) {
        self.0.swap(a, b);
    }
    pub(super) fn same_block(&self, other: &Self, index: usize) -> bool {
        self.0
            .get(index)
            .zip(other.0.get(index))
            .is_some_and(|(left, right)| left.same_owner(right))
    }
}
impl std::ops::Index<usize> for SharedBlocks {
    type Output = crate::session_view::snapshot::InFlightBlock;
    fn index(&self, index: usize) -> &Self::Output {
        &self.0[index]
    }
}
impl std::ops::IndexMut<usize> for SharedBlocks {
    fn index_mut(&mut self, index: usize) -> &mut Self::Output {
        &mut self.0[index]
    }
}
