use super::{ClientInner, ViewError};
use crate::runtime::{
    auxiliary::{
        delivery::ResultCopy,
        external::{
            AuxiliaryAdmission, AuxiliaryStatus, AuxiliarySubmissionLookup, ExternalAuxiliary,
        },
        submission::{BtwSubmission, ClassificationSubmission, CorrelationId, SubmissionPermit},
    },
    identity::AuxiliaryCallId,
};
use std::sync::Arc;
pub(crate) fn error(error: &rustx_model::context::error::ContextError) -> ViewError {
    use {
        crate::runtime::auxiliary::submission::AuxiliaryFailure,
        rustx_model::context::error::ContextErrorKind,
    };
    ViewError::Auxiliary {
        reason: match error.kind {
            ContextErrorKind::AuxiliaryBusy | ContextErrorKind::AuxiliaryLifecycleBusy => {
                AuxiliaryFailure::Busy
            }
            ContextErrorKind::CannotFit => AuxiliaryFailure::InputTooLarge,
            ContextErrorKind::AuxiliaryConflict => AuxiliaryFailure::Conflict,
            ContextErrorKind::AuxiliaryScopeClosed => AuxiliaryFailure::ScopeClosed,
            _ => AuxiliaryFailure::Unavailable,
        },
    }
}
impl ClientInner {
    fn auxiliary_runtime(&self) -> Result<Arc<ExternalAuxiliary>, ViewError> {
        self.runtime
            .as_ref()
            .map(crate::runtime::driver::SessionDriver::external_auxiliary)
            .ok_or(ViewError::Auxiliary {
                reason: crate::runtime::auxiliary::submission::AuxiliaryFailure::Unavailable,
            })
    }
    pub(crate) fn classify(
        &self,
        submission: ClassificationSubmission,
        permit: &SubmissionPermit,
    ) -> Result<AuxiliaryAdmission, ViewError> {
        self.auxiliary_runtime()?
            .classify(submission, permit)
            .map_err(|cause| error(&cause))
    }
    pub(crate) fn btw(
        &self,
        submission: BtwSubmission,
        permit: &SubmissionPermit,
    ) -> Result<AuxiliaryAdmission, ViewError> {
        self.auxiliary_runtime()?
            .btw(submission, permit)
            .map_err(|cause| error(&cause))
    }
    pub(crate) fn auxiliary_lookup(
        &self,
        correlation: &CorrelationId,
        scope: Option<&rustx_model::auxiliary::AuxiliaryAttribution>,
    ) -> Result<AuxiliarySubmissionLookup, ViewError> {
        Ok(self
            .auxiliary_runtime()?
            .auxiliary_lookup(correlation, scope))
    }
    pub(crate) fn auxiliary_status(
        &self,
        call: &AuxiliaryCallId,
    ) -> Result<AuxiliaryStatus, ViewError> {
        self.auxiliary_runtime()?
            .auxiliary_status(call)
            .map_err(|cause| error(&cause))
    }
    pub(crate) fn auxiliary_result(
        &self,
        call: &AuxiliaryCallId,
        page: u32,
    ) -> Result<Option<ResultCopy>, ViewError> {
        self.auxiliary_runtime()?
            .auxiliary_result(call, page)
            .map_err(|cause| error(&cause))
    }
    pub(crate) fn auxiliary_cancel(&self, call: &AuxiliaryCallId) -> Result<bool, ViewError> {
        Ok(self.auxiliary_runtime()?.auxiliary_cancel(call))
    }
    pub(crate) fn auxiliary_discard(&self, call: &AuxiliaryCallId) -> Result<bool, ViewError> {
        Ok(self.auxiliary_runtime()?.auxiliary_discard(call))
    }
}
