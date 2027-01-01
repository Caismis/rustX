//! Application model catalog, credential binding and per-session selection.

#[cfg(test)]
pub(crate) mod gateway_tests;

pub mod authoring;
pub mod catalog;
mod compat;
pub mod frozen;
pub mod invocation;
#[cfg(test)]
mod selected_input;
pub mod session;
pub mod snapshot;

pub use catalog::{
    CredentialSource, CredentialSourceView, ModelCatalog, ModelCatalogView, ModelDefinition,
    ModelProfile, ModelProfileView, ResolvedModelCatalog,
};
pub use frozen::{
    FrozenModelInvocation, FrozenModelSpec, FrozenProviderBinding, FrozenSummaryModel,
};
pub use invocation::{
    DEFAULT_RUNTIME_REASONING_BYTE_SHARE_DENOMINATOR,
    DEFAULT_RUNTIME_REASONING_BYTE_SHARE_NUMERATOR, ModelBindingRegistry, ModelInvocationError,
    ModelInvocationView, RUNTIME_GENERATED_BYTES_PER_OUTPUT_TOKEN, RUNTIME_MIN_GENERATED_BYTES,
    RequestKey, ResolvedModelInvocation, runtime_fallback_generation_safety_policy,
};
#[cfg(test)]
use rustx_declarations::model::protocol::ModelProtocol;
pub use session::{
    AttemptModelSnapshot, AttemptModelView, AttemptSummaryModel, AuxiliaryModelPolicy,
    AuxiliaryModelView, AuxiliaryProfileSelection, SessionModelConfig, SessionModelState,
    SessionModelView,
};
pub use snapshot::{RequestReconstructionError, RequestSnapshot};

#[cfg(test)]
#[must_use]
pub(crate) fn chat_protocol() -> ModelProtocol {
    rustx_declarations::model::protocol::ModelProtocol::OpenAiChatCompletions
}

#[cfg(test)]
mod images_tests;
pub(crate) mod media;

pub mod occurrence;
