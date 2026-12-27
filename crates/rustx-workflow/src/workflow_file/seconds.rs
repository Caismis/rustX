//! Revisit only duration scalars after bounded decoding resolves tool selectors.
//! YAML mapping order is arbitrary, so arguments may precede the selector.
use crate::definition::{WorkflowBlock, WorkflowNodeDefinition as Node};
use crate::selections::WorkflowToolSelector;
use serde::Deserialize;
use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, Visitor};

#[derive(Clone, Copy)]
enum Field<'a> {
    Root(&'a WorkflowBlock),
    Block(&'a WorkflowBlock),
    Nodes(&'a WorkflowBlock),
    Node(&'a Node),
    Retry,
    Arguments,
    LiteralObject,
    Fields,
    Literal,
    Duration(&'static str),
}
impl Field<'_> {
    fn child(self, key: &str) -> Option<Self> {
        match (self, key) {
            (Self::Root(block), "block") => Some(Self::Block(block)),
            (Self::Block(block), "nodes") => Some(Self::Nodes(block)),
            (Self::Nodes(block), name) => block.nodes.get(name).map(Self::Node),
            (Self::Node(Node::Loop { body, .. } | Node::Iteration { body, .. }), "body") => {
                Some(Self::Block(body))
            }
            (
                Self::Root(_) | Self::Node(Node::Review { .. }) | Self::LiteralObject,
                "timeout_seconds",
            )
            | (Self::Literal, "value") => Some(Self::Duration("timeout_seconds")),
            (Self::Node(_), "retry") => Some(Self::Retry),
            (Self::Retry, "interval_seconds") => Some(Self::Duration("interval_seconds")),
            (
                Self::Node(Node::Tool {
                    selector: WorkflowToolSelector::Builtin { name },
                    ..
                }),
                "arguments",
            ) if matches!(name.as_str(), "bash" | "job_output" | "wait_agent") => {
                Some(Self::Arguments)
            }
            (Self::Arguments, "fields") => Some(Self::Fields),
            (Self::Arguments, "value") => Some(Self::LiteralObject),
            (Self::Fields, "timeout_seconds") => Some(Self::Literal),
            _ => None,
        }
    }
}

struct Check<'a> {
    field: Field<'a>,
    json: bool,
}

impl<'de> DeserializeSeed<'de> for Check<'_> {
    type Value = ();
    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        if let Field::Duration(name) = self.field {
            if self.json {
                let raw = <&serde_json::value::RawValue>::deserialize(deserializer)?;
                let text = raw.get();
                if !text.starts_with('"')
                    && text.parse::<u64>().is_err()
                    && !rustx_bounded_json::exact_json_number(text)
                {
                    return Err(serde::de::Error::custom(format!(
                        "{name} must be exactly representable"
                    )));
                }
                return Ok(());
            }
            let scalar = String::deserialize(deserializer)?;
            let text = scalar.strip_prefix('+').unwrap_or(&scalar);
            if let Ok(value) = text.parse::<f64>()
                && !rustx_bounded_json::decimal_round_trips(text, value)
            {
                return Err(serde::de::Error::custom(format!(
                    "{name} must be exactly representable with millisecond precision"
                )));
            }
            return Ok(());
        }
        deserializer.deserialize_any(self)
    }
}
impl<'de> Visitor<'de> for Check<'_> {
    type Value = ();
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a Workflow mapping")
    }
    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            if let Some(field) = self.field.child(&key) {
                map.next_value_seed(Self {
                    field,
                    json: self.json,
                })?;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(())
    }
}

pub(super) fn check<'de, D: serde::Deserializer<'de>>(
    block: &WorkflowBlock,
    decoder: D,
) -> Result<(), D::Error> {
    Check {
        field: Field::Root(block),
        json: false,
    }
    .deserialize(decoder)
}

pub(super) fn check_json(block: &WorkflowBlock, json: &str) -> Result<(), serde_json::Error> {
    Check {
        field: Field::Root(block),
        json: true,
    }
    .deserialize(&mut serde_json::Deserializer::from_str(json))
}

#[cfg(test)]
mod tests {
    use crate::workflow_file::WorkflowFileDocument;
    fn validate(yaml: &str) -> Result<(), serde_yaml_ng::Error> {
        let bytes = yaml.as_bytes();
        serde_yaml_ng::from_slice::<crate::workflow_file::YamlExpansion>(bytes)?;
        let doc: WorkflowFileDocument = serde_yaml_ng::from_slice(bytes)?;
        doc.check_seconds(serde_yaml_ng::Deserializer::from_slice(bytes))
    }
    #[test]
    fn exact_duration_scope_follows_the_resolved_selector() {
        for args in [
            "{type: literal, value: {command: true_cmd, timeout_seconds: 0.5}}",
            "{type: object, fields: {command: {type: literal, value: true_cmd}, timeout_seconds: {type: literal, value: 0.5}}}",
        ] {
            let yaml = format!(
                "description: test\nblock:\n  nodes:\n    shell:\n      type: tool\n      arguments: {args}\n      selector: {{origin: builtin, name: bash}}\n      result: {{type: text}}"
            );
            validate(&yaml).unwrap();
            let signed = format!("timeout_seconds: +0.5\n{}", yaml.replace("0.5", "+0.5"));
            validate(&signed).unwrap();
            let doc: WorkflowFileDocument = serde_yaml_ng::from_str(&signed).unwrap();
            assert_eq!(doc.definition.timeout_seconds.as_millis(), 500);
            let rounded = yaml.replace("0.5", "0.50000000000000000001");
            assert!(
                validate(&rounded)
                    .unwrap_err()
                    .to_string()
                    .contains("timeout_seconds")
            );
            validate(&rounded.replace("origin: builtin", "origin: source, source_id: external"))
                .unwrap();
            assert!(
                validate(&format!("timeout_seconds: 0.50000000000000000001\n{yaml}"))
                    .unwrap_err()
                    .to_string()
                    .contains("timeout_seconds")
            );
            assert!(
                validate(&format!(
                    "{yaml}\n      retry: {{max_retries: 2, interval_seconds: 0.50000000000000000001}}"
                ))
                .unwrap_err()
                .to_string()
                .contains("interval_seconds")
            );
        }
    }
}
