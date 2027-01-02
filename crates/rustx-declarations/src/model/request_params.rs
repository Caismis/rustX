//! Opaque provider request parameters and their exact-number validation.

use serde::{Deserialize, Serialize};
use std::fmt;

/// An opaque provider request-parameter object.
///
/// Values are preserved exactly as parsed; rustX never rewrites, coerces, or
/// interprets them.
pub type RequestParams = serde_json::Map<String, serde_json::Value>;

/// Which configuration layer a set of request parameters came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestParamsLayer {
    /// The native parameters of a Model without profiles.
    ModelParams,
    /// A declared Model Profile's parameters.
    ModelProfile,
    /// The session's request-parameter overrides.
    SessionOverrides,
    /// Shared auxiliary model request-parameter overrides.
    AuxiliaryOverrides,
    /// The effective parameters at final wire construction.
    EffectiveRequest,
}

impl fmt::Display for RequestParamsLayer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ModelParams => "model request parameters",
            Self::ModelProfile => "model profile request parameters",
            Self::SessionOverrides => "session request-parameter overrides",
            Self::AuxiliaryOverrides => "auxiliary request-parameter overrides",
            Self::EffectiveRequest => "effective request parameters",
        })
    }
}

/// One configured collision with a runtime-owned protected wire key.
///
/// One configured request-parameter number that does not survive a binary64
/// round trip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InexactNumber {
    /// The configuration layer that declared it.
    pub layer: RequestParamsLayer,
}

impl fmt::Display for InexactNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} carry a JSON number that is not exactly representable as an IEEE 754 binary64 value",
            self.layer
        )
    }
}

impl std::error::Error for InexactNumber {}

use rustx_bounded_json::exact_json_number;

/// Validates that every number of one configuration layer, at any depth, is
/// an [`exact_json_number`].
///
/// # Errors
///
/// Returns [`InexactNumber`] naming the layer; never the value or its key.
pub fn validate_request_params_numbers(
    params: &RequestParams,
    layer: RequestParamsLayer,
) -> Result<(), InexactNumber> {
    if numbers_are_exact(params) {
        Ok(())
    } else {
        Err(InexactNumber { layer })
    }
}

/// Whether every number of `params`, at any depth, is an
/// [`exact_json_number`].
#[must_use]
pub fn numbers_are_exact(params: &RequestParams) -> bool {
    fn exact(value: &serde_json::Value) -> bool {
        match value {
            serde_json::Value::Number(number) => exact_json_number(&number.to_string()),
            serde_json::Value::Array(values) => values.iter().all(exact),
            serde_json::Value::Object(map) => map.values().all(exact),
            _ => true,
        }
    }
    params.values().all(exact)
}

/// Applies one top-level shallow overlay.
///
/// A nested object or array value replaces the previous value atomically;
/// rustX never deep-merges configuration.
pub fn overlay_shallow(base: &mut RequestParams, overlay: &RequestParams) {
    for (key, value) in overlay {
        base.insert(key.clone(), value.clone());
    }
}
