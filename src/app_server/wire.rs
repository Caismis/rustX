//! App Server-only numeric codec. Native/local-stdio serde representations stay
//! unchanged. The same Rust-derived schemas drive the codec and code generation:
//! unbounded uint64 domains are exact text; explicitly bounded quantities and
//! platform-sized collection indices are safe JSON integers.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use {rustx_observation::structural_json::codec, rustx_observation::structural_json::plan::View};

const SAFE: u64 = 9_007_199_254_740_991;

fn exact(schema: &Value) -> bool {
    rustx_observation::structural_json::plan::unsigned(schema)
        == rustx_observation::structural_json::plan::Unsigned::Decimal
}

fn pattern() -> String {
    let max = u64::MAX.to_string();
    let mut alternatives = vec!["0".to_owned(), "[1-9][0-9]{0,18}".to_owned(), max.clone()];
    for (index, digit) in max.bytes().enumerate() {
        let low = if index == 0 { b'1' } else { b'0' };
        if digit > low {
            alternatives.push(format!(
                "{}[{}-{}][0-9]{{{}}}",
                &max[..index],
                char::from(low),
                char::from(digit - 1),
                max.len() - index - 1
            ));
        }
    }
    format!("^({})$(?![\\s\\S])", alternatives.join("|"))
}

/// Re-encodes schema `default` annotations into the domains they annotate.
///
/// Schemars copies a Rust `Default` verbatim, so an exact `u64` domain is
/// annotated with the JSON number `0` while its own type is canonical decimal
/// text. That default is then invalid against the very schema it documents, and
/// a client generator that infers a type from it produces an impossible one.
///
/// Encoding defaults through the same codec real values use keeps exactly one
/// rule for what an exact domain looks like. A default that does not match its
/// schema is left untouched rather than corrupted: `default` is an annotation,
/// and silently rewriting one we cannot interpret would be worse than leaving
/// the inconsistency visible.
fn encode_defaults(node: &mut Value, root: &Value) {
    match node {
        Value::Object(object) => {
            if let Some(mut default) = object.remove("default") {
                let subschema = Value::Object(object.clone());
                let plan = rustx_observation::structural_json::plan::Plan::new(&subschema, root);
                let _ = plan.root().convert_wire(&mut default, true);
                object.insert("default".to_owned(), default);
            }
            for value in object.values_mut() {
                encode_defaults(value, root);
            }
        }
        Value::Array(items) => {
            for item in items {
                encode_defaults(item, root);
            }
        }
        _ => {}
    }
}

pub(super) const SECONDS_PATTERN: &str = r"^(0|[1-9][0-9]{0,16})(\.[0-9]{0,2}[1-9])?$(?![\s\S])";

pub(super) fn schema(mut schema: Value) -> Value {
    fn transform(node: &mut Value, pattern: &str) {
        let seconds = node.get("format").is_some_and(|format| format == "seconds");
        let is_exact = exact(node);
        let Some(object) = node.as_object_mut() else {
            if let Some(items) = node.as_array_mut() {
                for item in items {
                    transform(item, pattern);
                }
            }
            return;
        };
        if is_exact || seconds {
            let nullable = object.get("type").is_some_and(Value::is_array);
            object.insert(
                "type".into(),
                if nullable {
                    serde_json::json!(["string", "null"])
                } else {
                    Value::from("string")
                },
            );
            let pattern = if seconds {
                object.remove("multipleOf");
                SECONDS_PATTERN
            } else {
                pattern
            };
            object.insert("pattern".into(), Value::from(pattern));
            object.remove("format");
            object.remove("minimum");
            object.remove("maximum");
        } else if let Some(format) = object.get("format").and_then(Value::as_str) {
            let bounds = match format {
                "uint" | "uint64" => Some((0_i64, SAFE)),
                "int64" | "int" => Some((-9_007_199_254_740_991, SAFE)),
                "uint32" => Some((0, u64::from(u32::MAX))),
                "uint16" => Some((0, u64::from(u16::MAX))),
                "uint8" => Some((0, u64::from(u8::MAX))),
                "int32" => Some((i64::from(i32::MIN), i32::MAX.cast_unsigned().into())),
                "int16" => Some((i64::from(i16::MIN), i16::MAX.cast_unsigned().into())),
                "int8" => Some((i64::from(i8::MIN), i8::MAX.cast_unsigned().into())),
                _ => None,
            };
            if let Some((min, max)) = bounds {
                object.entry("minimum").or_insert(Value::from(min));
                object.entry("maximum").or_insert(Value::from(max));
            }
        }
        for value in object.values_mut() {
            transform(value, pattern);
        }
    }
    let root = schema.clone();
    encode_defaults(&mut schema, &root);
    transform(&mut schema, &pattern());
    schema
}

#[cfg(test)]
fn convert(value: &mut Value, schema: &Value, root: &Value, encode: bool) -> Result<(), String> {
    if value.is_null() {
        return Ok(());
    }
    if let Some(reference) = schema["$ref"].as_str() {
        let target = root
            .pointer(
                reference
                    .strip_prefix('#')
                    .ok_or("non-local wire schema reference")?,
            )
            .ok_or("missing wire schema reference")?;
        return convert(value, target, root, encode);
    }
    // Tagged alternatives are selected by their Rust-derived discriminants,
    // never by a second list of protocol methods or semantic field names.
    if let Some(properties) = schema["properties"].as_object()
        && properties.iter().any(|(key, property)| {
            property
                .get("const")
                .is_some_and(|expected| value.get(key) != Some(expected))
        })
    {
        return Ok(());
    }
    if schema["format"] == "seconds" {
        return rustx_observation::structural_json::plan::convert_seconds(value, encode)
            .map_err(str::to_owned);
    }
    if schema["format"] == "uint64"
        && schema["maximum"]
            .as_f64()
            .is_none_or(|maximum| maximum > 9_007_199_254_740_991.0)
    {
        if encode {
            let number = value.as_u64().ok_or("exact domain requires native u64")?;
            *value = Value::from(number.to_string());
        } else {
            let text = value.as_str().ok_or("exact domain requires decimal text")?;
            let number = text
                .parse::<u64>()
                .map_err(|_| "invalid unsigned decimal domain")?;
            if number.to_string() != text {
                return Err("noncanonical unsigned decimal domain".into());
            }
            *value = Value::from(number);
        }
        return Ok(());
    }
    if value.is_number()
        && matches!(
            schema["format"].as_str(),
            Some("uint" | "uint64" | "int" | "int64")
        )
    {
        let number = value
            .as_i64()
            .ok_or("quantity must be a safe JSON integer")?;
        if number.unsigned_abs() > SAFE {
            return Err("quantity exceeds safe JSON integer range".into());
        }
    }
    if let (Some(object), Some(properties)) =
        (value.as_object_mut(), schema["properties"].as_object())
    {
        for (name, property) in properties {
            if let Some(field) = object.get_mut(name) {
                convert(field, property, root, encode).map_err(|error| {
                    if property["format"] == "seconds" {
                        format!("{name}: {error}")
                    } else {
                        error
                    }
                })?;
            }
        }
    }
    if let Some(object) = value.as_object_mut()
        && schema["additionalProperties"].is_object()
    {
        for (name, field) in object {
            if schema["properties"].get(name).is_none() {
                convert(field, &schema["additionalProperties"], root, encode)?;
            }
        }
    }
    if let Some(items) = value.as_array_mut()
        && schema["items"].is_object()
    {
        for item in items {
            convert(item, &schema["items"], root, encode)?;
        }
    }
    for keyword in ["oneOf", "anyOf", "allOf"] {
        if let Some(branches) = schema[keyword].as_array() {
            for branch in branches {
                convert(value, branch, root, encode)?;
            }
        }
    }
    Ok(())
}

struct StrictValue(Value);
impl<'de> Deserialize<'de> for StrictValue {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = StrictValue;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("JSON with unique object fields")
            }
            fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E> {
                Ok(StrictValue(v.into()))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
                Ok(StrictValue(v.into()))
            }
            fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
                Ok(StrictValue(v.into()))
            }
            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
                serde_json::Number::from_f64(v)
                    .map(|n| StrictValue(n.into()))
                    .ok_or_else(|| E::custom("non-finite JSON number"))
            }
            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
                Ok(StrictValue(v.into()))
            }
            fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
                Ok(StrictValue(v.into()))
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(StrictValue(Value::Null))
            }
            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(StrictValue(Value::Null))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                while let Some(StrictValue(value)) = seq.next_element()? {
                    values.push(value);
                }
                Ok(StrictValue(Value::Array(values)))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let mut values = serde_json::Map::new();
                while let Some((key, StrictValue(value))) =
                    map.next_entry::<String, StrictValue>()?
                {
                    if values.insert(key, value).is_some() {
                        return Err(serde::de::Error::custom("duplicate JSON field"));
                    }
                }
                Ok(StrictValue(Value::Object(values)))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

const REQUEST_PARAMS: [&str; 2] = ["request_params", "requestParams"];

pub(super) fn request_numbers_are_exact(json: &str) -> bool {
    let plan = <super::protocol::Request as Envelope>::codec();
    request_numbers_are_exact_in(json, plan.root())
}

fn request_numbers_are_exact_in(json: &str, schema: View<'_>) -> bool {
    enum Frame {
        Object {
            key: Option<(usize, usize)>,
            expect_key: bool,
        },
        Array {
            index: usize,
        },
    }
    let bytes = json.as_bytes();
    let mut stack = Vec::new();
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        match byte {
            b'"' => {
                let start = at;
                at += 1;
                while bytes.get(at).is_some_and(|&byte| byte != b'"') {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                at += 1;
                if let Some(Frame::Object {
                    key,
                    expect_key: expect @ true,
                }) = stack.last_mut()
                {
                    *key = Some((start, at));
                    *expect = false;
                }
                continue;
            }
            b'-' | b'0'..=b'9' => {
                let start = at;
                while bytes.get(at).is_some_and(|byte| {
                    matches!(byte, b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
                }) {
                    at += 1;
                }
                if !rustx_bounded_json::exact_json_number(&json[start..at]) {
                    let path = stack
                        .iter()
                        .map(|frame| match *frame {
                            Frame::Object { key, .. } => key
                                .and_then(|(start, end)| json.get(start..end))
                                .and_then(|token| serde_json::from_str(token).ok())
                                .map(Segment::Key),
                            Frame::Array { index } => Some(Segment::Index(index)),
                        })
                        .collect::<Option<Vec<_>>>();
                    if path.is_some_and(|path| requires_exact_number(schema, &path)) {
                        return false;
                    }
                }
                continue;
            }
            b'{' => stack.push(Frame::Object {
                key: None,
                expect_key: true,
            }),
            b'[' => stack.push(Frame::Array { index: 0 }),
            b'}' | b']' => {
                stack.pop();
            }
            b',' => match stack.last_mut() {
                Some(Frame::Object { expect_key, .. }) => *expect_key = true,
                Some(Frame::Array { index }) => *index += 1,
                None => {}
            },
            _ => {}
        }
        at += 1;
    }
    true
}

enum Segment {
    Key(String),
    Index(usize),
}

fn requires_exact_number(schema: View<'_>, path: &[Segment]) -> bool {
    for kind in 0..3 {
        let mut index = 0;
        while let Some(branch) = schema.branch(kind, index) {
            index += 1;
            if requires_exact_number(branch, path) {
                return true;
            }
        }
    }
    let Some((first, rest)) = path.split_first() else {
        return false;
    };
    match first {
        Segment::Key(key) => match schema.property_named(key) {
            Some(_)
                if REQUEST_PARAMS.contains(&key.as_str())
                    || (rest.is_empty() && key.ends_with("_seconds")) =>
            {
                true
            }
            Some(property) => requires_exact_number(property, rest),
            None => schema
                .additional()
                .is_some_and(|schema| requires_exact_number(schema, rest)),
        },
        Segment::Index(index) => schema
            .array_item(*index)
            .is_some_and(|schema| requires_exact_number(schema, rest)),
    }
}

pub(super) trait Envelope: schemars::JsonSchema + 'static {
    fn codec() -> &'static std::sync::Arc<rustx_observation::structural_json::plan::Plan>;
    fn serialize_native<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error>;
}

struct RecordBudget(usize);
impl std::io::Write for RecordBudget {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.checked_sub(bytes.len()).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::FileTooLarge,
                "native record exceeds limit",
            )
        })?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Native<'a, T>(&'a T);
impl<T: Envelope> Serialize for Native<'_, T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[cfg(test)]
        NATIVE_PASSES.with(|passes| passes.set(passes.get() + 1));
        self.0.serialize_native(serializer)
    }
}

pub(super) fn bounded_envelope<T: Envelope>(value: &T) -> impl Serialize + '_ {
    struct Wire<'a, T>(&'a T);
    impl<T: Envelope> Serialize for Wire<'_, T> {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let schema = T::codec();
            rustx_observation::structural_json::serialize_wire(&Native(self.0), schema, serializer)
        }
    }
    Wire(value)
}

pub(super) fn bounded_target(
    target: &super::protocol::AttachmentTarget,
) -> impl Serialize + '_ {
    struct Wire<'a>(&'a super::protocol::AttachmentTarget);
    impl Serialize for Wire<'_> {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            rustx_observation::structural_json::serialize_wire(
                self.0,
                attachment_target::codec(),
                serializer,
            )
        }
    }
    Wire(target)
}

pub(crate) fn encode_view_checkpoint(
    view: &crate::session_view::checkpoint::ViewCheckpoint,
) -> std::io::Result<std::sync::Arc<str>> {
    encode_wire_fragment(view, view_checkpoint::codec())
}

pub(crate) fn encode_view_delta(
    delta: &crate::session_view::delta::ViewDelta,
) -> std::io::Result<std::sync::Arc<str>> {
    encode_wire_fragment(delta, view_delta::codec())
}

fn encode_wire_fragment<T: Serialize>(
    value: &T,
    plan: &rustx_observation::structural_json::plan::Plan,
) -> std::io::Result<std::sync::Arc<str>> {
    struct Wire<'a, T>(&'a T, &'a rustx_observation::structural_json::plan::Plan);
    impl<T: Serialize> Serialize for Wire<'_, T> {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            rustx_observation::structural_json::serialize_wire(self.0, self.1, serializer)
        }
    }
    super::transport::serialize_record(&Wire(value, plan)).map(std::sync::Arc::from)
}

#[cfg(test)]
thread_local! { static NATIVE_PASSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
#[cfg(test)]
pub(super) fn take_native_passes() -> usize {
    NATIVE_PASSES.with(|passes| passes.replace(0))
}
pub(super) fn interaction_response_from_value(
    mut value: Value,
) -> Result<rustx_events::runtime::interaction::InteractionResponse, String> {
    codec::<rustx_events::runtime::interaction::InteractionResponse>()
        .root()
        .convert_wire(&mut value, false)?;
    serde_json::from_value(value).map_err(|error| error.to_string())
}

pub(crate) fn workflow_document_to_bytes(
    document: &crate::workflow_file::WorkflowFileDocument,
) -> Result<Vec<u8>, String> {
    document.validate().map_err(|error| error.reason)?;
    let mut value = serde_json::to_value(document).map_err(|error| error.to_string())?;
    let plan = codec::<crate::workflow_file::WorkflowFileDocument>();
    let schema = plan.root();
    schema.convert_wire(&mut value, true)?;
    let mut output = rustx_bounded_file::LimitedWriter::new(
        Vec::new(),
        super::workflow_documents::MAX_TRANSFER_BYTES,
    );
    serde_json::to_writer(&mut output, &value).map_err(|error| error.to_string())?;
    Ok(output.inner)
}

pub(crate) fn workflow_document_from_json(
    json: &str,
) -> Result<crate::workflow_file::WorkflowFileDocument, String> {
    let StrictValue(mut value) = serde_json::from_str(json).map_err(|error| error.to_string())?;
    let plan = codec::<crate::workflow_file::WorkflowFileDocument>();
    let schema = plan.root();
    if !request_numbers_are_exact_in(json, schema) {
        return Err("Workflow duration or request parameter number is not binary64-exact".into());
    }
    schema.convert_wire(&mut value, false)?;
    let document: crate::workflow_file::WorkflowFileDocument =
        serde_json::from_value(value).map_err(|error| error.to_string())?;
    document
        .check_json_seconds(json)
        .map_err(|error| error.to_string())?;
    Ok(document)
}

pub(crate) fn write_workflow_check_report(
    report: &crate::local_runtime::workflow_authoring::WorkflowCheckReport,
    writer: impl std::io::Write,
) -> Result<(), String> {
    let plan = codec::<crate::local_runtime::workflow_authoring::WorkflowCheckReport>();
    let schema = plan.root();
    let mut value = serde_json::to_value(report).map_err(|error| error.to_string())?;
    schema.convert_wire(&mut value, true)?;
    serde_json::to_writer(writer, &value).map_err(|error| error.to_string())
}

#[cfg(test)]
pub(crate) fn workflow_check_report_from_json(
    json: &str,
) -> Result<crate::local_runtime::workflow_authoring::WorkflowCheckReport, String> {
    let StrictValue(mut value) = serde_json::from_str(json).map_err(|error| error.to_string())?;
    let schema = serde_json::to_value(schemars::schema_for!(
        crate::local_runtime::workflow_authoring::WorkflowCheckReport
    ))
    .map_err(|error| error.to_string())?;
    convert(&mut value, &schema, &schema, false)?;
    serde_json::from_value(value).map_err(|error| error.to_string())
}

macro_rules! envelope {
    ($ty:ty, $name:ident) => {
        impl Envelope for $ty {
            fn codec() -> &'static std::sync::Arc<rustx_observation::structural_json::plan::Plan> {
                static PLAN: std::sync::OnceLock<
                    std::sync::Arc<rustx_observation::structural_json::plan::Plan>,
                > = std::sync::OnceLock::new();
                PLAN.get_or_init(|| {
                    rustx_observation::structural_json::codec_from_bytes::<$ty>(include_bytes!(
                        concat!("wire/codecs/", stringify!($name), ".mpk")
                    ))
                })
            }
            fn serialize_native<S: serde::Serializer>(
                &self,
                serializer: S,
            ) -> Result<S::Ok, S::Error> {
                <$ty>::serialize(self, serializer)
            }
        }
        impl Serialize for $ty {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serde_json::to_writer(
                    RecordBudget(super::transport::MAX_MESSAGE_BYTES),
                    &Native(self),
                )
                .map_err(|error| {
                    if error.io_error_kind() == Some(std::io::ErrorKind::FileTooLarge) {
                        serde::ser::Error::custom("native record exceeds limit")
                    } else {
                        serde::ser::Error::custom(error)
                    }
                })?;
                bounded_envelope(self).serialize(serializer)
            }
        }
        impl<'de> Deserialize<'de> for $ty {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let plan = <$ty as Envelope>::codec();
                let StrictValue(mut value) = StrictValue::deserialize(deserializer)?;
                plan.root()
                    .convert_wire(&mut value, false)
                    .map_err(serde::de::Error::custom)?;
                <$ty>::deserialize(value).map_err(serde::de::Error::custom)
            }
        }
        #[cfg(test)]
        mod $name {
            fn generated() -> Vec<u8> {
                let schema = serde_json::to_value(schemars::schema_for!($ty)).unwrap();
                rustx_observation::structural_json::plan::Plan::new(&schema, &schema).to_bytes()
            }
            #[test]
            fn descriptor_matches_rust_schema() {
                let generated = generated();
                assert_eq!(
                    generated.as_slice(),
                    include_bytes!(concat!("wire/codecs/", stringify!($name), ".mpk")),
                    "regenerate with cargo test --lib regenerate_native_numeric_codec -- --ignored"
                );
                assert_eq!(<$ty as super::Envelope>::codec().to_bytes(), generated);
                assert!(std::sync::Arc::ptr_eq(
                    <$ty as super::Envelope>::codec(),
                    &rustx_observation::structural_json::codec::<$ty>()
                ));
            }
            #[test]
            #[ignore = "updates generated codec assets"]
            fn regenerate_native_numeric_codec() {
                let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(concat!(
                    "src/app_server/wire/codecs/",
                    stringify!($name),
                    ".mpk"
                ));
                std::fs::write(path, generated()).unwrap();
            }
        }
    };
}
macro_rules! fragment_codec {
    ($ty:ty, $name:ident) => {
        mod $name {
            pub(super) fn codec() -> &'static std::sync::Arc<rustx_observation::structural_json::plan::Plan> {
                static PLAN: std::sync::OnceLock<
                    std::sync::Arc<rustx_observation::structural_json::plan::Plan>,
                > = std::sync::OnceLock::new();
                PLAN.get_or_init(|| {
                    rustx_observation::structural_json::codec_from_bytes::<$ty>(include_bytes!(
                        concat!("wire/codecs/", stringify!($name), ".mpk")
                    ))
                })
            }
            #[cfg(test)]
            fn generated() -> Vec<u8> {
                let schema = serde_json::to_value(schemars::schema_for!($ty)).unwrap();
                rustx_observation::structural_json::plan::Plan::new(&schema, &schema).to_bytes()
            }
            #[cfg(test)]
            #[test]
            fn descriptor_matches_rust_schema() {
                let generated = generated();
                assert_eq!(
                    generated.as_slice(),
                    include_bytes!(concat!("wire/codecs/", stringify!($name), ".mpk")),
                    "regenerate with cargo test --lib regenerate_native_numeric_codec -- --ignored"
                );
                assert_eq!(codec().to_bytes(), generated);
                assert!(std::sync::Arc::ptr_eq(
                    codec(),
                    &rustx_observation::structural_json::codec::<$ty>()
                ));
            }
            #[cfg(test)]
            #[test]
            #[ignore = "updates generated codec assets"]
            fn regenerate_native_numeric_codec() {
                let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(concat!(
                    "src/app_server/wire/codecs/",
                    stringify!($name),
                    ".mpk"
                ));
                std::fs::write(path, generated()).unwrap();
            }
        }
    };
}
envelope!(crate::app_server::protocol::Request, request);
envelope!(crate::app_server::protocol::Response, response);
envelope!(crate::app_server::protocol::Notification, notification);
envelope!(crate::app_server::protocol::ServerRequest, server_request);
envelope!(crate::app_server::product_host::FileRead, file_read);
fragment_codec!(crate::session_view::checkpoint::ViewCheckpoint, view_checkpoint);
fragment_codec!(crate::session_view::delta::ViewDelta, view_delta);
fragment_codec!(crate::app_server::protocol::AttachmentTarget, attachment_target);

pub(crate) fn numeric_codec_assets() -> Vec<(&'static str, Vec<u8>)> {
    fn bytes<T: schemars::JsonSchema>() -> Vec<u8> {
        let schema = serde_json::to_value(schemars::schema_for!(T)).unwrap();
        rustx_observation::structural_json::plan::Plan::new(&schema, &schema).to_bytes()
    }
    vec![
        ("request", bytes::<crate::app_server::protocol::Request>()),
        ("response", bytes::<crate::app_server::protocol::Response>()),
        (
            "notification",
            bytes::<crate::app_server::protocol::Notification>(),
        ),
        (
            "server_request",
            bytes::<crate::app_server::protocol::ServerRequest>(),
        ),
        (
            "file_read",
            bytes::<crate::app_server::product_host::FileRead>(),
        ),
        (
            "view_checkpoint",
            bytes::<crate::session_view::checkpoint::ViewCheckpoint>(),
        ),
        (
            "view_delta",
            bytes::<crate::session_view::delta::ViewDelta>(),
        ),
        (
            "attachment_target",
            bytes::<crate::app_server::protocol::AttachmentTarget>(),
        ),
    ]
}

pub(super) fn protocol_schema() -> Value {
    // DomainPage.value carries bounded display DTOs without an unbounded RPC
    // result variant. Export their Rust-owned shapes for generated consumers.
    let mut generator = schemars::SchemaGenerator::default();
    let _ = generator.subschema_for::<crate::workflow_file::WorkflowFileDocument>();
    let _ = generator.subschema_for::<crate::observation::trace::TraceDetail>();
    let _ = generator.subschema_for::<crate::session_view::trace::TraceInspectionHead>();
    let _ = generator.subschema_for::<rustx_session::observation::WorkflowTraceNode>();
    let _ = generator.subschema_for::<crate::session_view::ViewModelName>();
    let _ = generator.subschema_for::<rustx_events::runtime::interaction::RoutedInteraction>();
    let _ = generator.subschema_for::<rustx_events::runtime::interaction::InteractionResponse>();
    let _ = generator.subschema_for::<super::protocol::HostToolResponse>();
    let _ = generator.subschema_for::<super::protocol::ServerOutput>();
    let _ = generator.root_schema_for::<super::protocol::ProtocolMessage>();
    let _ =
        generator.subschema_for::<crate::local_runtime::workflow_authoring::WorkflowCheckReport>();
    schema(
        serde_json::to_value(generator.into_root_schema_for::<super::protocol::ProtocolMessage>())
            .expect("Rust schema"),
    )
}

#[cfg(test)]
mod direct_tests;
#[cfg(test)]
mod plan_contract_tests;

#[cfg(test)]
mod tests {

    #[test]
    fn claimed_review_reply_decodes_exact_native_identity_and_rejects_noncanonical_values() {
        use rustx_events::review::ReviewSpecification;
        use rustx_events::runtime::interaction::InteractionResponse;
        const EXACT: u64 = 9_007_199_254_740_993;
        let mut instance = rustx_transcript::runtime::workflow::test_instance("review", "human");
        instance.block.run.invocation = EXACT;
        instance.block.invocations = vec![u32::MAX];
        instance.visit = u32::MAX;
        let specification =
            ReviewSpecification::new(instance, "Ship it?".into(), ["Accept", "Revise"]);
        let response = InteractionResponse::Review {
            response: specification.choose(1),
        };
        let schema = serde_json::to_value(schemars::schema_for!(InteractionResponse)).unwrap();
        let mut wire = serde_json::to_value(&response).unwrap();
        super::convert(&mut wire, &schema, &schema, true).unwrap();
        assert_eq!(
            wire["response"]["instance"]["block"]["run"]["invocation"],
            EXACT.to_string()
        );
        assert_eq!(wire["response"]["instance"]["visit"], u32::MAX);
        assert_eq!(
            super::interaction_response_from_value(wire.clone()).unwrap(),
            response
        );
        for invalid in [
            serde_json::json!(EXACT),
            serde_json::json!("01"),
            serde_json::json!("18446744073709551616"),
        ] {
            let mut wire = wire.clone();
            wire["response"]["instance"]["block"]["run"]["invocation"] = invalid;
            assert!(super::interaction_response_from_value(wire).is_err());
        }
    }

    #[test]
    fn private_host_read_requires_exact_wire_identity() {
        use super::super::product_host::FileRead;
        let mut value = serde_json::json!({
            "target": {"session_id": "ses_00000000-0000-7000-8000-000000000001", "conversation_id": "conv_00000000-0000-7000-8000-000000000001",
                "node_id":"node_00000000-0000-7000-8000-000000000001","runtime_incarnation": "1", "attachment_id": "a"},
            "source": {"kind": "session_file", "locator": {"type":"by_message_id","message_id":"m"}, "delivery_index": 0}, "roots": ["/workspace"],
            "read": {"kind":"bytes","max_bytes":33_554_432}
        });
        let read: FileRead = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&read).unwrap(), value);
        let mut obsolete = value.clone();
        obsolete["source"]
            .as_object_mut()
            .unwrap()
            .remove("locator");
        obsolete["source"]["message_id"] = Value::from("m");
        assert!(serde_json::from_value::<FileRead>(obsolete).is_err());
        value["target"]["runtime_incarnation"] = Value::from(1);
        assert!(serde_json::from_value::<FileRead>(value).is_err());
    }

    #[test]
    fn referenced_and_nested_defaults_use_the_public_exact_domain() {
        let public = super::protocol_schema();
        assert_eq!(
            public["$defs"]["ViewResources"]["properties"]["revision"]["default"],
            "0"
        );
        assert_eq!(
            public["$defs"]["ViewSnapshot"]["properties"]["resources"]["default"]["revision"],
            "0"
        );
    }
    use super::*;

    #[test]
    fn every_exact_public_u64_leaf_is_lossless_and_every_quantity_is_safe() {
        fn audit(native: &Value, public: &Value, count: &mut usize) {
            if exact(native) {
                *count += 1;
                assert_eq!(
                    public["type"],
                    if native["type"].is_array() {
                        serde_json::json!(["string", "null"])
                    } else {
                        Value::from("string")
                    }
                );
                let validator = jsonschema::validator_for(public).unwrap();
                for number in [0, 9_007_199_254_740_993_u64, u64::MAX] {
                    let mut wire = serde_json::to_value(number).unwrap();
                    convert(&mut wire, native, native, true).unwrap();
                    assert_eq!(wire, number.to_string());
                    assert!(validator.is_valid(&wire));
                    convert(&mut wire, native, native, false).unwrap();
                    assert_eq!(serde_json::from_value::<u64>(wire).unwrap(), number);
                    assert!(!validator.is_valid(&Value::from(number)));
                }
                for invalid in [
                    "",
                    "00",
                    "01",
                    "+1",
                    "-1",
                    "1.0",
                    "1e3",
                    " 1",
                    "1\n",
                    "18446744073709551616",
                ] {
                    assert!(
                        !validator.is_valid(&Value::from(invalid)),
                        "accepted {invalid:?}"
                    );
                    assert!(convert(&mut Value::from(invalid), native, native, false).is_err());
                }
            } else if matches!(
                native["format"].as_str(),
                Some("uint" | "uint64" | "int" | "int64")
            ) {
                assert!(public["maximum"].as_f64().unwrap() <= 9_007_199_254_740_991.0);
                assert!(
                    convert(
                        &mut Value::from(9_007_199_254_740_993_u64),
                        native,
                        native,
                        true
                    )
                    .is_err()
                );
            }
            if let Some(object) = native.as_object() {
                for (key, value) in object {
                    audit(value, &public[key], count);
                }
            } else if let Some(array) = native.as_array() {
                for (index, value) in array.iter().enumerate() {
                    audit(value, &public[index], count);
                }
            }
        }
        let native = serde_json::to_value(schemars::schema_for!(
            super::super::protocol::ProtocolMessage
        ))
        .unwrap();
        let mut count = 0;
        audit(&native, &schema(native.clone()), &mut count);
        assert!(
            count >= 20,
            "the complete nested public surface was audited"
        );
        let types = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("protocol/app-server/v110.ts"),
        )
        .unwrap();
        for domain in [
            "RuntimeIncarnationId",
            "ViewCursor",
            "ViewTranscriptCursor",
            "SurfaceRevision",
            "RuntimeResourceRevision",
            "InboundSequence",
        ] {
            assert!(
                types.contains(&format!("export type {domain} = string;")),
                "{domain} must remain a distinct named string domain"
            );
        }
    }

    fn set_model(params: &str) -> String {
        format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"session/setModel","params":{{"target":{{"session_id":"s","conversation_id":"c","node_id":"node_00000000-0000-7000-8000-000000000001","runtime_incarnation":"1","attachment_id":"a"}},"config":{{"model":"p/m","requestParams":{params}}}}}}}"#
        )
    }

    #[test]
    fn hook_editor_preserves_fractional_deadlines_and_literal_mcp_arguments() {
        use crate::app_server::protocol::{Request, Response};
        let rule = serde_json::json!({
            "id":"audit","enabled":false,"phase":"stop","deadline_seconds":"1.125",
            "handler":{"type":"mcp_tool","server":"audit","tool":"record",
                "arguments":{"deadline_seconds":12,"value":"001"}}
        });
        let save = serde_json::json!({
            "jsonrpc":"2.0","id":"save","method":"hooks/write",
            "params":{"target":{"kind":"user"},"id":"audit","expected_revision":"",
                "action":{"kind":"save","rule":rule}}
        });
        let request: Request = serde_json::from_value(save.clone()).unwrap();
        assert_eq!(serde_json::to_value(request).unwrap(), save);
        let detail = serde_json::json!({
            "jsonrpc":"2.0","id":"read","result":{"type":"hook_detail",
                "rule":rule,"revision":"v1","grant":null}
        });
        let response: Response = serde_json::from_value(detail.clone()).unwrap();
        assert_eq!(serde_json::to_value(response).unwrap(), detail);
    }

    #[test]
    fn command_timeout_precision_is_checked_before_json_rounding() {
        let request = |value: &str| {
            format!(
                r#"{{"jsonrpc":"2.0","id":1,"method":"command/exec","params":{{"timeout_seconds":{value}}}}}"#
            )
        };
        assert!(request_numbers_are_exact(&request("1.001")));
        assert!(!request_numbers_are_exact(&request("1.00000000000000001")));
    }

    #[test]
    fn request_param_literals_are_judged_on_the_raw_text() {
        for literal in [
            "0.12345678901234567890",
            "-1.234567890123456789",
            "9007199254740993",
            "-9007199254740993",
            "1152921504606846976",
            "18446744073709551616",
            "1e400",
        ] {
            for params in [
                format!(r#"{{"t":{literal}}}"#),
                format!(r#"{{"a":[1,{{"b":[0.5,{{"c":[[{literal}]]}}]}}]}}"#),
                format!(r#"{{"温度 🔥":{literal}}}"#),
                format!(r#"{{"s":"x\"9\\","n":null,"k":[true,false],"z":{literal}}}"#),
            ] {
                assert!(!request_numbers_are_exact(&set_model(&params)), "{params}");
            }
            for params in [
                format!(r#"{{"t":"{literal}"}}"#),
                format!(r#"{{"{literal}":1}}"#),
                format!(r#"{{"q":"\"{literal}\\\"","r":"\u0022{literal}"}}"#),
            ] {
                assert!(request_numbers_are_exact(&set_model(&params)), "{params}");
            }
            let escaped = set_model(&format!(r#"{{"t":{literal}}}"#))
                .replace("requestParams", r"request\u0050arams");
            assert!(!request_numbers_are_exact(&escaped));
            let target = set_model("{}").replace(
                r#""attachment_id":"a""#,
                &format!(r#""attachment_id":"a","requestParams":{{"t":{literal}}}"#),
            );
            assert!(request_numbers_are_exact(&target));
            let list = format!(
                r#"{{"jsonrpc":"2.0","id":1,"method":"session/list","params":{{"offset":{literal},"limit":1}}}}"#
            );
            assert!(request_numbers_are_exact(&list));
        }
        for literal in [
            "0.1",
            "1.5",
            "1.50",
            "15e-1",
            "9007199254740992",
            "-9007199254740991",
            "1e20",
            "1e300",
            "5e-324",
            "-0",
            "0.0",
            "10000000000000000000",
            "5.357830195732913e-76",
        ] {
            let params =
                format!(r#"{{"t":{literal},"nested":{{"list":[{literal},{{"x":{literal}}}]}}}}"#);
            assert!(request_numbers_are_exact(&set_model(&params)), "{literal}");
        }
    }

    #[test]
    fn every_request_params_property_is_held_to_the_raw_numeric_domain() {
        let native =
            serde_json::to_value(schemars::schema_for!(super::super::protocol::Request)).unwrap();
        let mut owners = std::collections::BTreeSet::new();
        for (name, definition) in native["$defs"].as_object().unwrap() {
            let mut stack = vec![definition];
            while let Some(node) = stack.pop() {
                if let Some(object) = node.as_object() {
                    if let Some(properties) = object.get("properties").and_then(Value::as_object) {
                        for (key, property) in properties {
                            if REQUEST_PARAMS.contains(&key.as_str()) {
                                owners.insert(name.clone());
                                let text = property.to_string();
                                assert!(
                                    text.contains("#/$defs/RequestParams")
                                        || property["additionalProperties"] == true,
                                    "{name}.{key} is not an opaque parameter object"
                                );
                            } else {
                                assert!(
                                    !property.to_string().contains("\"#/$defs/RequestParams\""),
                                    "{name}.{key} carries parameters under another name"
                                );
                            }
                        }
                    }
                    stack.extend(object.values());
                } else if let Some(array) = node.as_array() {
                    stack.extend(array);
                }
            }
        }
        for owner in [
            "Model",
            "Profile",
            "ModelLayer",
            "AuxiliaryModelAuthoring",
            "SessionModelConfig",
            "AuxiliaryModelPolicy",
        ] {
            assert!(owners.contains(owner), "{owner} is not covered: {owners:?}");
        }
    }

    fn native_round_trip<T>(value: &T)
    where
        T: Serialize
            + serde::de::DeserializeOwned
            + schemars::JsonSchema
            + PartialEq
            + std::fmt::Debug,
    {
        let root = serde_json::to_value(schemars::schema_for!(T)).unwrap();
        let mut wire = serde_json::to_value(value).unwrap();
        convert(&mut wire, &root, &root, true).unwrap();
        assert!(
            jsonschema::validator_for(&schema(root.clone()))
                .unwrap()
                .is_valid(&wire)
        );
        assert!(wire.to_string().contains("\"9007199254740993\""));
        convert(&mut wire, &root, &root, false).unwrap();
        assert_eq!(&serde_json::from_value::<T>(wire).unwrap(), value);
    }

    #[test]
    fn nested_subagent_and_compaction_domains_round_trip() {
        const EXACT: u64 = 9_007_199_254_740_993;
        native_round_trip(&crate::runtime::subagent::SubagentObservation {
            revision: EXACT,
            ..Default::default()
        });
        native_round_trip(&crate::observation::head::ViewCompaction {
            operation_id: crate::runtime::identity::CompactionOperationId::new("summary-operation"),
            generation: EXACT,
            checkpoint_id: crate::runtime::identity::CheckpointId::new("summary"),
            activation_id: rustx_model::context::checkpoint::ProjectionActivationId(EXACT),
            tokens_before: rustx_transcript::runtime::types::TokenMeasurement {
                input_tokens: 100,
                source: rustx_transcript::runtime::types::TokenMeasurementSource::ProviderReported,
            },
            estimated_tokens_after: 50,
        });
    }

    #[test]
    fn todo_round_trips_with_numeric_counts_and_no_task_ids() {
        use rustx_transcript::tools::todo::{TodoSnapshot, TodoStatus, TodoTask};
        let snapshot = TodoSnapshot::new(vec![TodoTask {
            content: "fixture".into(),
            status: TodoStatus::InProgress,
        }])
        .unwrap();
        let root = serde_json::to_value(schemars::schema_for!(TodoSnapshot)).unwrap();
        let mut wire = serde_json::to_value(&snapshot).unwrap();
        convert(&mut wire, &root, &root, true).unwrap();
        assert_eq!(
            wire,
            serde_json::json!({
                "todos": [{"content":"fixture", "status":"in_progress"}],
                "counts": {"pending":0, "inProgress":1, "completed":0}
            })
        );
        convert(&mut wire, &root, &root, false).unwrap();
        assert_eq!(
            serde_json::from_value::<TodoSnapshot>(wire).unwrap(),
            snapshot
        );
    }

    #[test]
    fn independent_compaction_admission_generation_is_lossless() {
        native_round_trip(
            &rustx_events::context::operation::CompactionOperationStatus {
                operation_id: crate::runtime::identity::CompactionOperationId::new(
                    "summary-operation",
                ),
                admission_generation: 9_007_199_254_740_993,
                triggering_attempt_id: Some(crate::runtime::identity::AttemptId::new("trigger")),
                waiting_attempt_id: None,
                phase: rustx_events::context::operation::CompactionOperationPhase::Ready,
                accepted_fragments: 13,
                diagnostic: None,
            },
        );
    }
}
