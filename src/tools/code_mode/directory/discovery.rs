use super::signatures::Types;
use super::{Catalog, HostError, diagnostic, identifier};
use serde_json::{Value, json};

const DESCRIPTOR_BYTES: usize = 16 * 1024;

fn invalid(message: &str) -> HostError {
    diagnostic("invalid_arguments", message)
}

impl super::Directory {
    pub(crate) fn correction(&self, name: &str) -> Option<String> {
        let catalog = self.catalog();
        let Some(super::Lookup::Known(tool)) = catalog.lookup(name).ok()? else {
            return None;
        };
        Some(format!(
            "No call was made. In codemode use return await tools.{}(args).",
            tool.id
        ))
    }

    pub(crate) async fn search(
        &self,
        args: &Value,
        cancellation: &crate::runtime::cancellation::ExecutionCancellation,
    ) -> Result<Value, HostError> {
        let field = |key: &str| {
            args.get(key)
                .map(|v| {
                    v.as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| invalid("Expected nonblank query or namespace"))
                })
                .transpose()
        };
        let query = field("query")?;
        let namespace = field("namespace")?;
        if query.is_none() && namespace.is_none() || query.is_some_and(|q| q.chars().count() > 512)
        {
            return Err(invalid(
                "Provide a query (up to 512 characters) or namespace",
            ));
        }
        let number = |key: &str, default| {
            args.get(key).map_or(Ok(default), |v| {
                v.as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or_else(|| invalid("Expected a nonnegative integer"))
            })
        };
        let offset = number("offset", 0)?;
        let limit = number("limit", if query.is_some() { 5 } else { 20 })?;
        if !(1..=20).contains(&limit) {
            return Err(invalid("limit must be between 1 and 20"));
        }
        if cancellation.is_cancelled() {
            return Err(super::cancelled());
        }
        let catalog = self.catalog();
        let within = if let Some(name) = namespace {
            let Some(key) = catalog.namespace(name)? else {
                return Ok(json!({"tools":[]}));
            };
            if let Some(source) = catalog.namespaces[key].pending
                && let Err(error) = self.bind(source, cancellation).await
            {
                if cancellation.is_cancelled() {
                    return Err(error);
                }
                return Ok(json!({"tools":[],"unavailable":[identifier(key)]}));
            }
            Some(key)
        } else {
            None
        };
        self.catalog().page(query, within, offset, limit)
    }
}

impl Catalog<'_> {
    fn page(
        &self,
        query: Option<&str>,
        within: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> Result<Value, HostError> {
        let matches = if let Some(query) = query {
            self.rank(query, within, usize::MAX)
        } else {
            let mut list = self
                .tools
                .iter()
                .copied()
                .filter(|t| Some(t.namespace.as_str()) == within)
                .collect::<Vec<_>>();
            list.sort_by_key(|tool| &tool.id);
            list
        };
        let page = matches.get(offset..).unwrap_or_default();
        let mut tools = Vec::new();
        let mut bytes = 0;
        let mut consumed = 0;
        let mut skipped = 0;
        for &tool in page.iter().take(limit) {
            self.check_ids(&[tool])?;
            let mut types = Types::default();
            let signature = types.signature(tool);
            let entry = json!({"name":tool.id,"signature":types.declarations().chain([signature]).collect::<Vec<_>>().join("\n")});
            let size = serde_json::to_vec(&entry).expect("JSON value").len();

            if size > DESCRIPTOR_BYTES {
                skipped += 1;
            } else if bytes + size > DESCRIPTOR_BYTES {
                break;
            } else {
                bytes += size;
                tools.push(entry);
            }
            consumed += 1;
        }
        let mut result = json!({"tools":tools});
        if consumed < page.len() {
            result["next_offset"] = json!(offset + consumed);
        }
        if skipped > 0 {
            result["oversized"] = json!(skipped);
        }
        if within.is_none() {
            for (name, entry) in &self.namespaces {
                if let Some(source) = entry.pending {
                    let state = match source.grant.runtime.connection().hot_catalog() {
                        Some(Ok(snapshot))
                            if source.grant.validate_selection(&snapshot).is_ok() =>
                        {
                            "pending"
                        }
                        Some(_) => "unavailable",
                        None => "pending",
                    };
                    let list = result
                        .as_object_mut()
                        .unwrap()
                        .entry(state)
                        .or_insert_with(|| json!([]))
                        .as_array_mut()
                        .unwrap();
                    if list.len() < 20 && name.len() <= 256 {
                        list.push(json!(identifier(name)));
                    }
                }
            }
        }
        Ok(result)
    }
}
