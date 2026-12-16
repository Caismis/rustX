//! Shared allocation-capped JSON encoding for bounded native values.

// Workspace-internal crates: error and panic conditions are documented in
// prose rather than `# Errors`/`# Panics` sections, and blanket must_use on
// internal APIs adds noise without callers.
#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::must_use_candidate
)]

use serde::Serialize;

struct Buffer {
    bytes: Vec<u8>,
    limit: usize,
}
impl std::io::Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
            return Err(std::io::Error::other("bounded JSON encoding"));
        }
        let required = self.bytes.len() + bytes.len();
        if required > self.bytes.capacity() {
            let capacity = self
                .bytes
                .capacity()
                .max(8)
                .saturating_mul(2)
                .max(required)
                .min(self.limit);
            self.bytes.reserve_exact(capacity - self.bytes.len());
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
/// Exact JSON encoding with a hard byte and buffer-capacity limit.
pub fn encode_capped_bytes<T: Serialize + ?Sized>(
    value: &T,
    limit: usize,
) -> serde_json::Result<Vec<u8>> {
    let mut buffer = Buffer {
        bytes: Vec::new(),
        limit,
    };
    serde_json::to_writer(&mut buffer, value)?;
    Ok(buffer.bytes)
}

/// Whether one JSON number literal means the same value at every hop.
///
/// Authored request parameters travel through rustX, through binary64 JSON
/// clients such as the browser, and back into native sources. Following the
/// I-JSON interoperability rule (RFC 7493 §2.2), a number is accepted only when
/// the value rustX holds and emits is the value its binary64 reading prints:
/// `9007199254740993` (above 2^53), `2^60` and a decimal with more significant
/// digits than binary64 carries are refused instead of being silently rounded
/// by some later hop. The decision compares exact decimal values, so spelling
/// (`1.50`, `15e-1`, `1.5`) is irrelevant.
#[must_use]
pub fn exact_json_number(literal: &str) -> bool {
    // What rustX holds and emits for this literal.
    let Ok(number) = serde_json::from_str::<serde_json::Number>(literal) else {
        return false;
    };
    let emitted = number.to_string();
    // What a binary64 reader holds, printed as its shortest round trip.
    let Ok(binary) = emitted.parse::<f64>() else {
        return false;
    };
    let value = decimal_value(literal);
    value == decimal_value(&emitted) && decimal_round_trips(literal, binary)
}

/// Compare a parsed float with its original decimal digits, including YAML forms.
#[must_use]
pub fn decimal_round_trips(literal: &str, binary: f64) -> bool {
    binary.is_finite()
        && decimal_value(literal)
            .is_some_and(|value| Some(value) == decimal_value(&format!("{binary:e}")))
}

/// The exact value of a decimal literal as `(negative, significant digits,
/// exponent)`, with zero normalized to one value.
fn decimal_value(literal: &str) -> Option<(bool, String, i64)> {
    let (negative, unsigned) = literal
        .strip_prefix('-')
        .map_or((false, literal), |rest| (true, rest));
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, exponent.parse::<i64>().ok()?),
        None => (unsigned, 0),
    };
    let (integer, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{integer}{fraction}");
    let leading = digits.trim_start_matches('0');
    let significant = leading.trim_end_matches('0');
    if significant.is_empty() {
        return Some((false, String::new(), 0));
    }
    let exponent = exponent
        .checked_sub(i64::try_from(fraction.len()).ok()?)?
        .checked_add(i64::try_from(leading.len() - significant.len()).ok()?)?;
    Some((negative, significant.to_owned(), exponent))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn large_value_obeys_its_physical_byte_budget() {
        let value = serde_json::json!({
            "body": "x".repeat(600_000),
            "items": (0..30_000).collect::<Vec<u32>>(),
            "escaped": "\n\"\\\t水",
        });
        let mut buffer = Buffer {
            bytes: Vec::new(),
            limit: 786_432,
        };
        serde_json::to_writer(&mut buffer, &value).unwrap();
        assert_eq!(buffer.bytes, serde_json::to_vec(&value).unwrap());
        assert!(buffer.bytes.len() < buffer.limit);
        assert!(buffer.bytes.capacity() <= buffer.limit);
        let remaining = buffer.limit - buffer.bytes.len();
        buffer.write_all(&vec![b' '; remaining]).unwrap();
        let capacity = buffer.bytes.capacity();
        assert_eq!(buffer.bytes.len(), buffer.limit);
        assert!(capacity <= buffer.limit);
        assert!(buffer.write_all(b" ").is_err());
        assert_eq!(buffer.bytes.len(), buffer.limit);
        assert_eq!(buffer.bytes.capacity(), capacity);
    }

    #[test]
    fn small_limits_bound_allocation_and_reject_the_next_byte() {
        for limit in [0, 1, 7, 17] {
            let mut buffer = Buffer {
                bytes: Vec::new(),
                limit,
            };
            for _ in 0..limit {
                buffer.write_all(b"x").unwrap();
                assert!(buffer.bytes.capacity() <= limit);
            }
            let capacity = buffer.bytes.capacity();
            assert!(buffer.write_all(b"x").is_err());
            assert_eq!(buffer.bytes.len(), limit);
            assert_eq!(buffer.bytes.capacity(), capacity);
        }
    }
}
