//! Native Structured Outputs limits at the official `OpenAI` endpoint.
use serde_json::Value;

use crate::model::structured::PreparedResponseSchema;

pub(super) fn validate(
    base: &str,
    output: Option<&PreparedResponseSchema>,
) -> Result<(), &'static str> {
    let Some(output) = output.filter(|output| output.is_native()) else {
        return Ok(());
    };
    if reqwest::Url::parse(base)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .as_deref()
        != Some("api.openai.com")
    {
        return Ok(());
    }
    visit(output.schema(), 0, &mut 1000, &mut 5000)
}

fn visit(
    schema: &Value,
    depth: usize,
    enums: &mut usize,
    properties: &mut usize,
) -> Result<(), &'static str> {
    if depth >= 10 && (schema.get("properties").is_some() || schema.get("items").is_some()) {
        return Err("OpenAI native schema exceeds 10 nesting levels");
    }
    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        *enums = enums
            .checked_sub(values.len())
            .ok_or("OpenAI native schema exceeds 1000 enum values")?;
        if values.len() > 250
            && values
                .iter()
                .filter_map(Value::as_str)
                .map(|text| text.chars().count())
                .sum::<usize>()
                > 15_000
        {
            return Err("OpenAI native string enum exceeds 15000 characters");
        }
    }
    if let Some(fields) = schema.get("properties").and_then(Value::as_object) {
        *properties = properties
            .checked_sub(fields.len())
            .ok_or("OpenAI native schema exceeds 5000 properties")?;
        for field in fields.values() {
            visit(field, depth + 1, enums, properties)?;
        }
    }
    if let Some(items) = schema.get("items") {
        visit(items, depth + 1, enums, properties)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn native_enums_count_characters_and_share_one_schema_budget() {
        let mut values = (0..300)
            .map(|i| format!("{i:03}{}", "界".repeat(47)))
            .collect::<Vec<_>>();
        assert!(visit(&json!({"enum":values}), 0, &mut 1000, &mut 5000).is_ok());
        values[0].push('界');
        assert!(visit(&json!({"enum":values}), 0, &mut 1000, &mut 5000).is_err());
        for n in [500, 501] {
            let schema = json!({"properties":{"a":{"enum": (0..500).collect::<Vec<_>>()},"b":{"items":{"enum":(0..n).collect::<Vec<_>>()}}}});
            assert_eq!(visit(&schema, 0, &mut 1000, &mut 5000).is_ok(), n == 500);
        }
    }
}
