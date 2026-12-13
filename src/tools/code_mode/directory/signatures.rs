use std::collections::BTreeSet;
use std::fmt::Write as _;

use serde_json::Value;

use super::{Target, Tool, ToolOrigin, identifier};

const MAX_REFS: usize = 32;
const INPUT_CHARS: usize = 16_000;

pub(super) fn reference<'a>(root: &'a Value, schema: &Value) -> Option<&'a Value> {
    let pointer = schema.get("$ref")?.as_str()?.strip_prefix('#')?;
    if !pointer.contains('%') {
        return root.pointer(pointer);
    }
    // A URI fragment is percent-decoded before JSON Pointer unescaping.
    let mut bytes = Vec::new();
    let mut chars = pointer.bytes();
    while let Some(byte) = chars.next() {
        bytes.push(if byte == b'%' {
            let hi = char::from(chars.next()?).to_digit(16)?;
            let lo = char::from(chars.next()?).to_digit(16)?;
            u8::try_from(hi * 16 + lo).ok()?
        } else {
            byte
        });
    }
    root.pointer(std::str::from_utf8(&bytes).ok()?)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Detail {
    Full,
    Summary,
    Hit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Style {
    Full,
    Short,
    Outline,
    Declaration { tags: bool },
}

impl Style {
    fn is_declaration(self) -> bool {
        matches!(self, Self::Declaration { .. })
    }
}

#[derive(Clone, Default)]
pub(super) struct Types(Vec<(String, String)>);

impl Types {
    pub(super) fn declarations(self) -> impl Iterator<Item = String> {
        self.0
            .into_iter()
            .map(|(name, ty)| format!("type {name} = {ty};"))
    }

    fn render(&mut self, root: &Value, style: Style) -> String {
        Writer {
            types: self,
            root,
            style,
            references: Vec::new(),
            expansions: 0,
        }
        .ty(root, 0)
    }

    fn output(&mut self, tool: &Tool, style: Style) -> String {
        let structured = match &tool.target {
            Target::Lazy {
                snapshot, index, ..
            } => snapshot.discovery.tools[*index].output_schema.as_ref(),
            Target::Prepared(registration) => match &registration.definition.origin {
                ToolOrigin::Mcp { .. } => None,
                ToolOrigin::Builtin => {
                    if let Some(schema) = crate::tools::native::output_schema(&tool.name) {
                        return self.render(&schema, style);
                    }
                    return match tool.name.as_str() {
                        "read" => r#"string | { type: "image"; data: string; mimeType: string; note: string }"#,
                        "write" | "edit" | "grep" | "ls" | "find" => "string",
                        _ => "unknown",
                    }.into();
                }
                _ => return "unknown".into(),
            },
        };
        let content =
            structured.map_or_else(|| "unknown".into(), |schema| self.render(schema, style));
        format!("{{ content: unknown[]; isError?: boolean; structuredContent?: {content} }}")
    }

    pub(super) fn signature(&mut self, tool: &Tool, detail: Detail) -> String {
        let (description, schema) = tool.metadata();
        let description = description.trim();
        let full = detail == Detail::Full;
        let mut lines =
            if full || (detail == Detail::Hit && description.encode_utf16().count() <= 600) {
                description
                    .split(['\r', '\n', '\u{2028}', '\u{2029}'])
                    .filter(|line| !line.trim().is_empty())
                    .map(|line| format!("// {}", comment(line)))
                    .collect::<Vec<_>>()
            } else {
                let first = first_sentence(description);
                vec![format!(
                    "// {}{}",
                    comment(first),
                    if first.len() < description.len() {
                        " …"
                    } else {
                        ""
                    }
                )]
            };
        let input = self.render(schema, if full { Style::Full } else { Style::Short });
        let output = self.output(tool, if full { Style::Full } else { Style::Outline });
        lines.push(format!(
            "tools.{}(args: {input}): Promise<{output}>;",
            tool.id
        ));
        lines.join("\n")
    }
}

impl Tool {
    pub(super) fn sample(&self) -> String {
        let (description, schema) = self.metadata();
        let mut types = Types::default();
        let style = Style::Declaration { tags: true };
        let mut input = types.render(schema, style);
        if input.encode_utf16().count() > INPUT_CHARS {
            input = types.render(schema, Style::Declaration { tags: false });
            if input.encode_utf16().count() > INPUT_CHARS {
                input = "unknown".into();
            }
        }
        let output = types.output(self, style);
        format!(
            "{}\n\ncodemode tool declaration:\n```ts\ndeclare const tools: {{ {}(args: {input}): Promise<{output}>; }};\n```",
            description.trim(),
            self.id
        )
    }

    pub(super) fn brief(&self) -> String {
        let (description, schema) = self.metadata();
        let params = schema["properties"]
            .as_object()
            .into_iter()
            .flat_map(serde_json::Map::keys)
            .map(|name| format!("{name}{}", optional(schema, name)))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "{}({params}) — {}",
            self.id,
            first_sentence(description.trim())
        )
    }
}

fn first_sentence(description: &str) -> &str {
    let line = description.lines().next().unwrap_or_default();
    for (i, _) in line.match_indices('.') {
        if line[i + 1..].starts_with(char::is_whitespace) {
            return &line[..=i];
        }
    }
    line.trim()
}

fn comment(text: &str) -> String {
    text.replace("*/", "*\\/")
}

fn optional(schema: &Value, name: &str) -> &'static str {
    if schema["required"]
        .as_array()
        .is_some_and(|keys| keys.iter().any(|key| key == name))
    {
        ""
    } else {
        "?"
    }
}

fn union(parts: impl Iterator<Item = String>) -> String {
    let mut seen = BTreeSet::new();
    let mut types = Vec::new();
    for part in parts {
        if part == "unknown" {
            return part;
        }
        if seen.insert(part.clone()) {
            types.push(part);
        }
    }
    if types.is_empty() {
        "never".into()
    } else {
        types.join(" | ")
    }
}

struct Writer<'a, 'b> {
    types: &'b mut Types,
    root: &'a Value,
    style: Style,
    references: Vec<&'a str>,
    expansions: usize,
}

impl<'a> Writer<'a, '_> {
    fn ty(&mut self, schema: &'a Value, depth: usize) -> String {
        if schema == false {
            return "never".into();
        }
        if !schema.is_object() || depth > 96 {
            return "unknown".into();
        }
        if let Some(path) = schema["$ref"].as_str() {
            if self.expansions >= MAX_REFS || self.references.contains(&path) {
                return "unknown".into();
            }
            let Some(target) = reference(self.root, schema) else {
                return "unknown".into();
            };
            self.expansions += 1;
            self.references.push(path);
            let value = self.ty(target, depth);
            self.references.pop();
            return value;
        }
        if let Some(value) = schema.get("const") {
            return value.to_string();
        }
        if let Some(values) = schema["enum"].as_array() {
            return union(values.iter().map(Value::to_string));
        }
        if let Some(variants) = schema["anyOf"]
            .as_array()
            .or_else(|| schema["oneOf"].as_array())
        {
            return union(variants.iter().map(|variant| self.ty(variant, depth)));
        }
        if let Some(parts) = schema["allOf"].as_array() {
            let parts = parts
                .iter()
                .map(|part| self.ty(part, depth))
                .filter(|part| part != "unknown")
                .map(|part| {
                    if part.contains(" | ") {
                        format!("({part})")
                    } else {
                        part
                    }
                })
                .collect::<Vec<_>>();
            return if parts.is_empty() {
                "unknown".into()
            } else {
                parts.join(" & ")
            };
        }
        if let Some(variants) = schema["type"].as_array() {
            return union(
                variants
                    .iter()
                    .map(|kind| self.kind(schema, kind.as_str(), depth)),
            );
        }
        self.kind(schema, schema["type"].as_str(), depth)
    }

    fn kind(&mut self, schema: &'a Value, kind: Option<&str>, depth: usize) -> String {
        match kind {
            Some("string" | "boolean" | "null") => kind.unwrap().to_owned(),
            Some("number" | "integer") => "number".into(),
            Some("object") => self.object(schema, depth),
            None if schema.get("properties").is_some()
                || schema.get("additionalProperties").is_some()
                || schema.get("required").is_some() =>
            {
                self.object(schema, depth)
            }
            Some("array") | None
                if kind.is_some()
                    || schema.get("items").is_some()
                    || schema.get("prefixItems").is_some() =>
            {
                if let Some(tuple) = schema["prefixItems"]
                    .as_array()
                    .or_else(|| schema["items"].as_array())
                {
                    let items = tuple
                        .iter()
                        .map(|item| self.ty(item, depth + 1))
                        .collect::<Vec<_>>();
                    return format!("[{}]", items.join(", "));
                }
                let item = self.ty(&schema["items"], depth + 1);
                if self.style.is_declaration() && schema.get("items").is_some() {
                    format!("Array<{item}>")
                } else if !item.starts_with('{') && (item.contains(" | ") || item.contains(" & ")) {
                    format!("({item})[]")
                } else {
                    format!("{item}[]")
                }
            }
            _ => "unknown".into(),
        }
    }

    fn object(&mut self, schema: &'a Value, depth: usize) -> String {
        let mut properties = schema["properties"]
            .as_object()
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        let additional = schema.get("additionalProperties");
        if self.style.is_declaration() {
            properties.sort_by_key(|(name, _)| *name);
        } else if properties.is_empty() {
            if let Some(extra) = additional.filter(|extra| extra.is_object()) {
                return format!("Record<string, {}>", self.ty(extra, depth + 1));
            }
            return if schema["properties"].is_object() && schema["additionalProperties"] != true {
                "{}"
            } else {
                "object"
            }
            .into();
        } else if self.style == Style::Outline && depth >= 2 {
            return "{…}".into();
        }
        let mut members = Vec::new();
        for (name, property) in properties {
            let key = if identifier(name) == *name {
                name.clone()
            } else {
                Value::String(name.clone()).to_string()
            };
            let ty = self.ty(property, depth + 1);
            let mut member = format!("{key}{}: {ty}", optional(schema, name));
            let description = property["description"].as_str().unwrap_or_default();
            if let Style::Declaration { tags } = self.style {
                let mut lines = description
                    .split(['\n', '\r', '\u{2028}', '\u{2029}'])
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(|line| format!("// {line}"))
                    .collect::<Vec<_>>();
                if tags && let Some(tags) = constraints(property) {
                    lines.push(format!("// {tags}"));
                }
                member.push(';');
                lines.push(member);
                member = lines.join("\n");
            } else if self.style != Style::Outline && !description.trim().is_empty() {
                let note = description.split_whitespace().collect::<Vec<_>>().join(" ");
                let note = note.strip_suffix('.').unwrap_or(&note);
                let note = if self.style == Style::Short && note.chars().count() > 120 {
                    format!("{}…", note.chars().take(119).collect::<String>().trim_end())
                } else {
                    note.to_owned()
                };
                write!(member, " /* {} */", comment(&note)).expect("writing to String");
            }
            members.push(member);
        }
        if self.style.is_declaration() {
            if let Some(extra) = additional.filter(|extra| **extra != false) {
                members.push(format!("[key: string]: {};", self.ty(extra, depth + 1)));
            } else if additional.is_none() && members.is_empty() {
                members.push("[key: string]: unknown;".into());
            }
            return if members.is_empty() {
                "{}".into()
            } else if members.iter().any(|member| member.contains('\n')) {
                format!("{{\n  {}\n}}", members.join("\n").replace('\n', "\n  "))
            } else {
                format!("{{ {} }}", members.join(" "))
            };
        }
        let text = format!("{{ {} }}", members.join("; "));
        if depth > 0
            && self.style != Style::Outline
            && let Some(title) = schema["title"].as_str().filter(|s| identifier(s) == *s)
        {
            if let Some((_, previous)) = self.types.0.iter().find(|(name, _)| name == title) {
                if previous != &text {
                    return text;
                }
            } else {
                self.types.0.push((title.into(), text));
            }
            return title.into();
        }
        text
    }
}

fn constraints(schema: &Value) -> Option<String> {
    let mut tags = Vec::new();
    if schema["type"] == "integer" {
        tags.push("@integer".to_owned());
    }
    for key in [
        "minimum",
        "exclusiveMinimum",
        "maximum",
        "exclusiveMaximum",
        "multipleOf",
        "minLength",
        "maxLength",
        "pattern",
        "format",
        "minItems",
        "maxItems",
        "default",
    ] {
        let Some(value) = schema.get(key).filter(|v| !v.is_null()) else {
            continue;
        };
        let value = match value {
            Value::String(s) if key != "default" => s.clone(),
            _ => value.to_string(),
        };
        let tag = format!("@{key} {value}");
        if tag.chars().count() <= 80 {
            tags.push(tag.replace(['\n', '\r', '\u{2028}', '\u{2029}'], " "));
        }
    }
    for key in ["uniqueItems", "deprecated"] {
        if schema[key] == true {
            tags.push(format!("@{key}"));
        }
    }
    (!tags.is_empty()).then(|| tags.join(" "))
}
