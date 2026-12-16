use std::{fmt, str::FromStr, time::Duration};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

/// A wire duration in seconds, backed by an integral number of milliseconds.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Hash)]
pub struct Seconds(Duration);

impl Seconds {
    /// # Errors
    /// Rejects JSON literals that lose precision before duration validation.
    pub fn deserialize_json<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<serde_json::value::RawValue>::deserialize(deserializer)?;
        if !rustx_bounded_json::exact_json_number(raw.get()) {
            return Err(de::Error::custom(INVALID));
        }
        serde_json::from_str(raw.get()).map_err(de::Error::custom)
    }

    #[must_use]
    pub const fn from_millis(ms: u64) -> Self {
        Self(Duration::from_millis(ms))
    }

    /// # Panics
    /// Panics if the constant exceeds the millisecond domain.
    #[must_use]
    pub const fn from_secs(seconds: u64) -> Self {
        Self::from_millis(seconds.checked_mul(1000).expect("seconds out of range"))
    }

    #[must_use]
    pub const fn duration(self) -> Duration {
        self.0
    }

    #[must_use]
    pub fn as_millis(self) -> u64 {
        self.0.as_secs() * 1000 + u64::from(self.0.subsec_millis())
    }
}

impl fmt::Display for Seconds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.as_secs())?;
        let ms = self.0.subsec_millis();
        if ms != 0 {
            write!(f, ".{}", format!("{ms:03}").trim_end_matches('0'))?;
        }
        Ok(())
    }
}

const INVALID: &str =
    "expected nonnegative seconds with millisecond precision within the u64 millisecond range";

impl FromStr for Seconds {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
        if fraction.len() > 3 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
            return Err(INVALID);
        }
        let ms = fraction
            .bytes()
            .zip([100, 10, 1])
            .map(|(digit, weight)| u64::from(digit - b'0') * weight)
            .sum::<u64>();
        let value = whole
            .parse::<u64>()
            .ok()
            .and_then(|s| s.checked_mul(1000))
            .and_then(|s| s.checked_add(ms))
            .ok_or(INVALID)?;
        let seconds = Self::from_millis(value);
        (seconds.to_string() == text)
            .then_some(seconds)
            .ok_or(INVALID)
    }
}

impl Serialize for Seconds {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.0.subsec_millis() == 0 {
            return serializer.serialize_u64(self.0.as_secs());
        }
        let text = self.to_string();
        let value = text.parse::<f64>().map_err(serde::ser::Error::custom)?;
        if value.to_string() != text {
            return Err(serde::ser::Error::custom(INVALID));
        }
        serializer.serialize_f64(value)
    }
}

impl<'de> Deserialize<'de> for Seconds {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl de::Visitor<'_> for Visitor {
            type Value = Seconds;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("seconds with millisecond precision")
            }
            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Seconds, E> {
                value
                    .checked_mul(1000)
                    .map(Seconds::from_millis)
                    .ok_or_else(|| E::custom(INVALID))
            }
            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Seconds, E> {
                self.visit_u64(value.try_into().map_err(|_| E::custom(INVALID))?)
            }
            fn visit_f64<E: de::Error>(self, value: f64) -> Result<Seconds, E> {
                value.to_string().parse().map_err(E::custom)
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

impl schemars::JsonSchema for Seconds {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Seconds".into()
    }
    fn inline_schema() -> bool {
        true
    }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({"type":"number","format":"seconds","minimum":0,"multipleOf":0.001})
    }
}

#[cfg(test)]
mod tests {
    use super::Seconds;
    #[test]
    fn numeric_seconds_round_trip() {
        for (text, millis) in [
            ("0", 0),
            ("0.001", 1),
            ("0.5", 500),
            ("1.001", 1001),
            ("30", 30000),
            ("86400", 86_400_000),
            ("18446744073709551", 18_446_744_073_709_551_000),
        ] {
            let value: Seconds = serde_json::from_str(text).unwrap();
            assert_eq!(value.as_millis(), millis);
            assert_eq!(serde_json::to_string(&value).unwrap(), text);
        }
        for text in [
            "-1",
            "0.0001",
            "0.4999",
            "18446744073709552",
            "1e100",
            "null",
            r#""1""#,
        ] {
            assert!(serde_json::from_str::<Seconds>(text).is_err(), "{text}");
        }
        assert_eq!(
            "18446744073709551.615"
                .parse::<Seconds>()
                .unwrap()
                .as_millis(),
            u64::MAX
        );
        assert!("18446744073709551.616".parse::<Seconds>().is_err());
    }
}
