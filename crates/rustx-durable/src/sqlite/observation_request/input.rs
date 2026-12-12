use super::provenance::Raw;
use crate::observation::trace::{TraceContentBlock, TraceFieldSource, TraceMessageRole};
use rustx_types::context::checkpoint::RequestMessageOccurrence;
use rustx_types::runtime::identity::MessageId;
use serde::Serialize;

#[derive(Serialize)]
pub(super) struct FrozenMessage<'a> {
    pub request_occurrence: &'a RequestMessageOccurrence,
    pub provenance: Raw<'a>,
    pub provenance_source: &'a Option<TraceFieldSource>,
    pub role: &'a TraceMessageRole,
    pub message_id: Option<&'a MessageId>,
    pub source: &'a Option<String>,
    pub blocks: &'a [TraceContentBlock],
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub compaction_summary: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub input_unavailable: bool,
    pub truncated: bool,
}
