//! Allocation-free YAML expansion preflight. `serde_yaml_ng` owns syntax, alias
//! repetition and recursion. Count the expanded JSON footprint before typed
//! aliases can allocate copies. The exact normalized-document policy is 16 MiB.
use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};

// The extra share accommodates defaults and omitted presentation fields.
const EXPANDED_BYTES: usize = 2 * super::MAX_WORKFLOW_DOCUMENT_BYTES;
const ERROR: &str = "Workflow YAML expansion exceeds the 32 MiB decoder bound";

struct Budget {
    remaining: std::cell::Cell<usize>,
    invalid: std::cell::Cell<Option<&'static str>>,
}
impl Budget {
    fn charge<E: serde::de::Error>(&self, bytes: usize) -> Result<(), E> {
        let Some(remaining) = self.remaining.get().checked_sub(bytes) else {
            self.invalid.set(Some(ERROR));
            return Err(E::custom(ERROR));
        };
        self.remaining.set(remaining);
        Ok(())
    }
}
impl std::io::Write for &Budget {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.charge::<serde_json::Error>(bytes.len())
            .map_err(std::io::Error::other)?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
#[derive(Clone, Copy)]
enum Position {
    Document,
    Block,
    Nodes,
    Node,
    Retry,
    Duration(&'static str),
    Other,
}
impl Position {
    fn child(self, key: &str) -> Self {
        match (self, key) {
            (Self::Document, "block") | (Self::Node, "body") => Self::Block,
            (Self::Block, "nodes") => Self::Nodes,
            (Self::Nodes, _) => Self::Node,
            (Self::Node, "retry") => Self::Retry,
            (Self::Document | Self::Node, "timeout_seconds") => Self::Duration("timeout_seconds"),
            (Self::Retry, "interval_seconds") => Self::Duration("interval_seconds"),
            _ => Self::Other,
        }
    }
}
#[derive(Clone, Copy)]
struct Count<'a>(&'a Budget, Position);
impl Count<'_> {
    fn scalar<E: serde::de::Error>(self, value: &impl serde::Serialize) -> Result<Position, E> {
        serde_json::to_writer(self.0, value).map_err(E::custom)?;
        Ok(Position::Other)
    }
}
impl<'de> DeserializeSeed<'de> for Count<'_> {
    type Value = Position;
    fn deserialize<D: serde::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Position, D::Error> {
        if matches!(self.1, Position::Duration(_)) {
            deserializer.deserialize_str(self)
        } else {
            deserializer.deserialize_any(self)
        }
    }
}
impl<'de> Visitor<'de> for Count<'_> {
    type Value = Position;
    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a bounded Workflow YAML expansion")
    }
    fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Position, E> {
        self.scalar(&value)?;
        if let Position::Duration(field) = self.1
            && let Ok(number) = value.parse::<f64>()
            && !rustx_bounded_json::decimal_round_trips(value, number)
        {
            self.0.invalid.set(Some(field));
            return Err(E::custom(field));
        }
        Ok(self.1.child(value))
    }
    fn visit_string<E: serde::de::Error>(self, value: String) -> Result<Position, E> {
        self.visit_str(&value)
    }
    fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<Position, E> {
        self.scalar(&value)
    }
    fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Position, E> {
        self.scalar(&value)
    }
    fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Position, E> {
        self.scalar(&value)
    }
    fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<Position, E> {
        self.scalar(&value)
    }
    fn visit_unit<E: serde::de::Error>(self) -> Result<Position, E> {
        self.scalar(&())
    }
    fn visit_none<E: serde::de::Error>(self) -> Result<Position, E> {
        self.visit_unit()
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Position, A::Error> {
        self.0.charge(2)?;
        while sequence
            .next_element_seed(Count(self.0, Position::Other))?
            .is_some()
        {
            self.0.charge(1)?;
        }
        Ok(Position::Other)
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Position, A::Error> {
        self.0.charge(2)?;
        while let Some(child) = map.next_key_seed(self)? {
            self.0.charge(2)?;
            map.next_value_seed(Count(self.0, child))?;
        }
        Ok(Position::Other)
    }
    fn visit_enum<A: serde::de::EnumAccess<'de>>(self, data: A) -> Result<Position, A::Error> {
        use serde::de::VariantAccess;
        let (_, variant) = data.variant::<IgnoredAny>()?;
        variant.newtype_variant_seed(Count(self.0, Position::Other))
    }
}

pub(super) fn check(bytes: &[u8]) -> Result<(), &'static str> {
    let budget = Budget {
        remaining: std::cell::Cell::new(EXPANDED_BYTES),
        invalid: std::cell::Cell::new(None),
    };
    let _ = Count(&budget, Position::Document)
        .deserialize(serde_yaml_ng::Deserializer::from_slice(bytes));
    budget.invalid.get().map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::check;
    #[test]
    fn check_authored_seconds_before_yaml_rounding() {
        assert_eq!(
            check(b"timeout_seconds: 0.50000000000000000001"),
            Err("timeout_seconds")
        );
        assert_eq!(check(b"block: {nodes: {x: {body: {nodes: {y: {retry: {interval_seconds: 1.00100000000000001}}}}}}}"), Err("interval_seconds"));
        check(b"timeout_seconds: .5\nblock: {nodes: {x: {arguments: {timeout_seconds: 0.50000000000000000001}}}}").unwrap();
    }
}
