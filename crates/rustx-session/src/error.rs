use rustx_identity::{ConversationId, MessageId, RequestId};

/// A `crate::Session` contract violation or storage failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    /// A formerly valid mutable observation cut can no longer be reconstructed.
    ObservationCutExpired,
    /// Finite observation output exceeds its admitted encoded-byte target.
    ObservationCapacityExceeded,
    /// The per-conversation inbound sequence space is exhausted.
    SequenceExhausted,
    /// A producer-supplied message identity is already committed to the
    /// durable pending/canonical domain.
    DuplicateMessageId(MessageId),
    /// The acceptance owner requires non-empty inbound content.
    EmptyContent,
    /// The durable database is bound to a different [`ConversationId`] than
    /// the one the caller requested (Issue #63 store identity). The durable
    /// authority enforces its own identity, so a database created for one
    /// conversation cannot be reopened as another.
    ConversationIdMismatch {
        /// The conversation the database is bound to.
        stored: ConversationId,
        /// The conversation the caller requested.
        requested: ConversationId,
    },
    /// A producer retried an existing correlation with a conflicting
    /// semantic payload. Reusing an idempotency key to mask a producer bug
    /// is rejected rather than silently returning the original acceptance.
    CorrelationConflict {
        /// The correlation whose payload conflicts with its committed one.
        correlation: String,
    },
    /// The re-supplied bootstrap initial messages do not equal the
    /// immutable bootstrap initial-history identity this conversation was
    /// first seeded with (Issue #63 bootstrap identity). The identity is an
    /// explicit durable record (message count + content digest), never
    /// inferred from the current Ledger: neither a shorter prefix nor an
    /// empty replacement of a non-empty bootstrap is accepted.
    InitialHistoryMismatch,
    /// A durable reference points at a fact that is not present.
    InvalidReference(String),
    /// A valid competing activation replaced the expected Projection Head.
    ProjectionHeadChanged,
    /// A byte range exceeds the protocol limit or retained readable prefix.
    InvalidContentRange,
    /// A finite source or snapshot exceeds an explicit logical materialization budget.
    ResourceBoundExceeded(String),
    /// A requested immutable Request Snapshot does not exist.
    RequestNotFound(RequestId),
    /// A lifecycle event violates terminal uniqueness or terminal ordering.
    TerminalViolation(String),
    /// A publication-plane transition violates the `C => U => P` ordering,
    /// the single-settlement rule, or the tool-proposal execution ban
    /// (Issue #108). The durable store — not only Agent Loop control flow —
    /// rejects impossible publication state combinations.
    PublicationViolation(String),
    /// Child activation lifetime ended before model admission.
    ActivationExpired,
    /// No logical model decisions remain for the child.
    ActivationExhausted,
    /// A cancellable Store scope stopped its operation.
    OperationCancelled,
    /// The owning transaction cannot safely continue, including failed savepoint cleanup.
    TransactionInvalid(String),
    /// The underlying storage rejected the operation.
    Storage(String),
    UnsupportedFormat(String),
}

impl From<rustx_model::context::checkpoint::CheckpointError> for StoreError {
    fn from(error: rustx_model::context::checkpoint::CheckpointError) -> Self {
        match error {
            rustx_model::context::checkpoint::CheckpointError::Capacity(message) => {
                Self::ResourceBoundExceeded(message.into())
            }
            rustx_model::context::checkpoint::CheckpointError::Invalid(message) => {
                Self::InvalidReference(message)
            }
        }
    }
}

impl core::fmt::Display for StoreError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::ObservationCutExpired => write!(f, "the observation source cut expired"),
            Self::ObservationCapacityExceeded => {
                write!(f, "the observation output exceeds capacity")
            }
            Self::SequenceExhausted => write!(f, "the inbound sequence space is exhausted"),
            Self::DuplicateMessageId(id) => {
                write!(
                    f,
                    "message {id} is already committed to the durable inbound domain"
                )
            }
            Self::EmptyContent => write!(f, "inbound content must not be empty"),
            Self::ConversationIdMismatch { stored, requested } => write!(
                f,
                "the durable session is bound to conversation {stored}, not {requested}"
            ),
            Self::CorrelationConflict { correlation } => write!(
                f,
                "correlation {correlation} was retried with a conflicting semantic payload"
            ),
            Self::InitialHistoryMismatch => write!(
                f,
                "the re-supplied initial canonical messages do not equal the durable bootstrap initial-history identity"
            ),
            Self::InvalidReference(message) => write!(f, "invalid durable reference: {message}"),
            Self::ProjectionHeadChanged => write!(f, "the expected projection head was replaced"),
            Self::InvalidContentRange => write!(f, "invalid content byte range"),
            Self::ResourceBoundExceeded(message) => {
                write!(f, "resource materialization bound: {message}")
            }
            Self::RequestNotFound(request_id) => {
                write!(f, "request snapshot {request_id} is not present")
            }
            Self::TerminalViolation(message) => {
                write!(f, "invalid terminal lifecycle event: {message}")
            }
            Self::PublicationViolation(message) => {
                write!(f, "invalid publication transition: {message}")
            }
            Self::ActivationExpired => write!(f, "the activation deadline expired"),
            Self::ActivationExhausted => write!(f, "the activation model call budget is exhausted"),
            Self::OperationCancelled => write!(f, "the Store operation was cancelled"),
            Self::TransactionInvalid(message) => write!(f, "invalid Store transaction: {message}"),
            Self::Storage(message) | Self::UnsupportedFormat(message) => {
                write!(f, "durable session failed: {message}")
            }
        }
    }
}

impl std::error::Error for StoreError {}
