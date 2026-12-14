use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::signatures::{Detail, Types};
use super::{Catalog, Discovery, HostError, Lookup, Source, Tool, diagnostic, identifier};

const API_LIMIT: usize = 6;
const SEARCH_LIMIT: usize = 8;
const NAMESPACE_BUDGET: usize = 6000;

pub(super) enum Query<'a> {
    Api(Vec<Argument<'a>>),
    Search(Search<'a>),
    Tool(&'a str),
    Namespace(&'a str),
    All,
}

pub(super) enum Argument<'a> {
    Name(&'a str),
    Namespace(&'a str),
    Search(Search<'a>),
    Help,
}

pub(super) struct Search<'a> {
    text: &'a str,
    namespace: Option<&'a str>,
    limit: usize,
}

fn invalid(message: &str) -> HostError {
    diagnostic("invalid_arguments", message)
}

impl<'a> Query<'a> {
    pub(super) fn parse(method: Discovery, args: &'a [Value]) -> Result<Self, HostError> {
        let first = args.first().and_then(Value::as_str);
        Ok(match method {
            Discovery::AllTools => Self::All,
            Discovery::DescribeTool => {
                Self::Tool(first.ok_or_else(|| invalid("describeTool() expects a tool name"))?)
            }
            Discovery::DescribeNamespace => Self::Namespace(
                first.ok_or_else(|| invalid("describeNamespace() expects a namespace name"))?,
            ),
            Discovery::SearchTools => {
                let text = first.ok_or_else(|| invalid("searchTools() expects a query string"))?;
                let options = args.get(1).unwrap_or(&Value::Null);
                let namespace = match &options["namespace"] {
                    Value::Null => None,
                    Value::String(s) => Some(s.as_str()).filter(|s| !s.is_empty()),
                    _ => return Err(invalid("searchTools() namespace must be a string")),
                };
                let limit = if options["limit"].is_null() {
                    SEARCH_LIMIT
                } else {
                    positive_limit(&options["limit"], false)
                        .ok_or_else(|| invalid("searchTools() limit must be a positive integer"))?
                };
                Self::Search(Search {
                    text,
                    namespace,
                    limit,
                })
            }
            Discovery::Api => {
                let args = args.iter().flat_map(|arg| {
                    arg.as_array()
                        .map_or_else(|| std::slice::from_ref(arg), Vec::as_slice)
                });
                Self::Api(
                    args.map(|arg| {
                        if let Some(name) = arg.as_str() {
                            return Argument::Name(name);
                        }
                        let namespace = arg["namespace"].as_str();
                        if let Some(text) = arg["query"]
                            .as_str()
                            .map(str::trim)
                            .filter(|query| !query.is_empty())
                        {
                            let limit = positive_limit(&arg["limit"], true).unwrap_or(API_LIMIT);
                            Argument::Search(Search {
                                text,
                                namespace,
                                limit,
                            })
                        } else {
                            namespace.map_or(Argument::Help, Argument::Namespace)
                        }
                    })
                    .collect(),
                )
            }
        })
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn positive_limit(value: &Value, round_up: bool) -> Option<usize> {
    let limit = value.as_f64()?;
    (limit > 0.0 && (round_up || limit.fract() == 0.0)).then(|| limit.ceil() as usize)
}

impl<'a> Catalog<'a> {
    fn pending_tool(&self, name: &str) -> Result<Option<&'a Source>, HostError> {
        Ok(match self.lookup(name)? {
            Some(Lookup::Pending(source, _)) => Some(source),
            _ => None,
        })
    }

    pub(super) fn demand(&self, query: &Query<'_>) -> Result<Vec<&'a Source>, HostError> {
        let mut pending = BTreeMap::new();
        let mut add = |source: Option<&'a Source>| {
            if let Some(source) = source {
                pending.insert(&source.grant.id, source);
            }
        };
        let namespace = |name: &str| {
            Ok::<_, HostError>(
                self.namespace(name)?
                    .and_then(|key| self.namespaces[key].pending),
            )
        };
        match query {
            Query::Api(args) => {
                for arg in args {
                    match arg {
                        Argument::Name(name) => match self.namespace(name)? {
                            Some(key) => add(self.namespaces[key].pending),
                            None => add(self.pending_tool(name)?),
                        },
                        Argument::Namespace(name)
                        | Argument::Search(Search {
                            namespace: Some(name),
                            ..
                        }) => add(namespace(name)?),
                        _ => (),
                    }
                }
            }
            Query::Tool(name) => add(self.pending_tool(name)?),
            Query::Namespace(name)
            | Query::Search(Search {
                namespace: Some(name),
                ..
            }) => add(namespace(name)?),
            _ => (),
        }
        Ok(pending.into_values().collect())
    }

    fn tools_in(&self, key: &str) -> Vec<&'a Tool> {
        self.tools
            .iter()
            .copied()
            .filter(|tool| tool.namespace == key)
            .collect()
    }

    fn named(&self, name: &str) -> Result<Option<&'a Tool>, HostError> {
        match self.lookup(name)? {
            Some(Lookup::Known(tool)) => Ok(Some(tool)),
            _ => Ok(None),
        }
    }

    pub(super) fn answer(&self, query: Query<'_>) -> Result<Value, HostError> {
        match query {
            Query::All => self.entries(&self.tools),
            Query::Tool(name) => Ok(self
                .named(name)?
                .map_or(Value::Null, |tool| Value::String(tool.sample()))),
            Query::Namespace(name) => {
                let Some(key) = self.namespace(name)? else {
                    return Ok(Value::Null);
                };
                let tools = self.tools_in(key);
                self.check_ids(&tools)?;
                let mut result = json!({ "name": identifier(key), "tools": tools.iter().map(|tool| &tool.id).collect::<Vec<_>>() });
                if let Some(description) = self.namespaces[key].description {
                    result["description"] = description.into();
                }
                if let Some(instructions) = self.namespaces[key].instructions {
                    result["instructions"] = instructions.into();
                }
                Ok(result)
            }
            Query::Search(search) => {
                let within = match search.namespace {
                    Some(name) => match self.namespace(name)? {
                        Some(key) => Some(key),
                        None => return Ok(json!([])),
                    },
                    None => None,
                };
                self.entries(&self.rank(search.text, within, search.limit))
            }
            Query::Api(args) => {
                let mut answer = Answer {
                    catalog: self,
                    blocks: Vec::new(),
                    headers: BTreeSet::new(),
                    types: Types::default(),
                };
                if args.is_empty() {
                    answer.overview()?;
                }
                for arg in args {
                    match arg {
                        Argument::Name(name) => answer.name(name)?,
                        Argument::Namespace(name) => answer.namespace(name)?,
                        Argument::Search(search) => answer.search(&search)?,
                        Argument::Help => answer.blocks.push("// api() takes tool and namespace names, { query, namespace?, limit? } and { namespace }".into()),
                    }
                }
                Ok(Value::String(
                    answer
                        .types
                        .declarations()
                        .chain(answer.blocks)
                        .collect::<Vec<_>>()
                        .join("\n\n"),
                ))
            }
        }
    }

    fn entries(&self, tools: &[&Tool]) -> Result<Value, HostError> {
        self.check_ids(tools)?;
        Ok(Value::Array(
            tools
                .iter()
                .map(|tool| json!({"name": tool.id, "description": tool.sample()}))
                .collect(),
        ))
    }
}

struct Answer<'a, 'b> {
    catalog: &'b Catalog<'a>,
    blocks: Vec<String>,
    headers: BTreeSet<&'a str>,
    types: Types,
}

impl<'a> Answer<'a, '_> {
    fn overview(&mut self) -> Result<(), HostError> {
        let tools = self.catalog.tools_in("");
        self.catalog.check_ids(&tools)?;
        let mut names = tools.iter().map(|tool| tool.id.clone()).collect::<Vec<_>>();
        names.extend(self.catalog.namespaces.keys().map(|key| identifier(key)));
        self.blocks.push(format!(
            "// Tools and namespaces for api(): {}",
            names.join(", ")
        ));
        self.unsearched();
        Ok(())
    }

    fn unsearched(&mut self) {
        let names = self
            .catalog
            .namespaces
            .iter()
            .filter(|(_, ns)| ns.pending.is_some())
            .map(|(key, _)| identifier(key))
            .collect::<Vec<_>>();
        if !names.is_empty() {
            self.blocks.push(format!("// Pending namespaces not searched: {}. Use api(\"{}\") or call a tool by name to connect.", names.join(", "), names[0]));
        }
    }

    fn header_text(&self, key: &str) -> String {
        let name = identifier(key);
        let mut header = format!("// {name}");
        if let Some(text) = self.catalog.namespaces[key].instructions {
            if text.len() <= 512 {
                for line in text.split(['\n', '\r', '\u{2028}', '\u{2029}']) {
                    header.push_str("\n// ");
                    header.push_str(line);
                }
            } else {
                use std::fmt::Write as _;
                let _ = write!(
                    header,
                    "\n// Full server instructions: return await describeNamespace({name:?})"
                );
            }
        }
        header
    }

    fn header(&mut self, key: &'a str, lines: &mut Vec<String>) {
        if !key.is_empty() && self.headers.insert(key) {
            lines.push(self.header_text(key));
        }
    }

    fn name(&mut self, name: &str) -> Result<(), HostError> {
        if self.catalog.namespace(name)?.is_some() {
            return self.namespace(name);
        }
        if let Some(tool) = self.catalog.named(name)? {
            let mut lines = Vec::new();
            self.header(&tool.namespace, &mut lines);
            lines.push(self.types.signature(tool, Detail::Full));
            self.blocks.push(lines.join("\n"));
            return Ok(());
        }
        self.blocks.push(format!(
            "// no namespace or tool named {name:?}; searching instead"
        ));
        self.search(&Search {
            text: name,
            namespace: None,
            limit: API_LIMIT,
        })
    }

    fn namespace(&mut self, name: &str) -> Result<(), HostError> {
        let Some(key) = self.catalog.namespace(name)? else {
            self.blocks.push(format!("// no namespace named {name:?}"));
            return Ok(());
        };
        let tools = self.catalog.tools_in(key);
        self.catalog.check_ids(&tools)?;
        if self.fitting(key, &tools, Detail::Full) || self.fitting(key, &tools, Detail::Summary) {
            return Ok(());
        }
        let mut lines = Vec::new();
        self.header(key, &mut lines);
        let names = tools.iter().map(|tool| tool.local()).collect::<Vec<_>>();
        let examples = names
            .iter()
            .take(2)
            .map(|name| format!("{name:?}"))
            .collect::<Vec<_>>()
            .join(", ");
        let namespace = identifier(key);
        let called = if tools.iter().all(|tool| tool.name != tool.local()) {
            format!(", called as tools.{namespace}__<name>(args)")
        } else {
            String::new()
        };
        lines.push(format!("// {} tools{called}. Signatures, several names at once: api({examples}); search: api({{ query: \"what you want to do\", namespace: \"{namespace}\" }}).", tools.len()));
        lines.push(names.join(", "));
        self.blocks.push(lines.join("\n"));
        Ok(())
    }

    fn fitting(&mut self, key: &'a str, tools: &[&Tool], detail: Detail) -> bool {
        let mut types = self.types.clone();
        let mut lines = Vec::new();
        if !self.headers.contains(key) {
            lines.push(self.header_text(key));
        }
        let mut length = lines.first().map_or(0, |line| line.encode_utf16().count());
        for tool in tools {
            let signature = types.signature(tool, detail);
            length += usize::from(!lines.is_empty()) + signature.encode_utf16().count();
            if length > NAMESPACE_BUDGET {
                return false;
            }
            lines.push(signature);
        }
        self.headers.insert(key);
        self.types = types;
        self.blocks.push(lines.join("\n"));
        true
    }

    fn search(&mut self, search: &Search<'_>) -> Result<(), HostError> {
        let within = if let Some(name) = search.namespace {
            let Some(key) = self.catalog.namespace(name)? else {
                self.blocks.push(format!("// no namespace named {name:?}"));
                return Ok(());
            };
            let tools = self.catalog.tools_in(key);
            self.catalog.check_ids(&tools)?;
            if self.fitting(key, &tools, Detail::Full) {
                return Ok(());
            }
            Some(key)
        } else {
            None
        };
        let location = search
            .namespace
            .map_or_else(String::new, |name| format!(" in {name}"));
        let found = self.catalog.rank(search.text, within, search.limit);
        self.catalog.check_ids(&found)?;
        if found.is_empty() {
            self.blocks
                .push(format!("// nothing matches {:?}{location}", search.text));
        } else {
            let mut lines = vec![format!("// best matches for {:?}{location}", search.text)];
            for (index, tool) in found.iter().enumerate() {
                if index < 2 {
                    self.header(&tool.namespace, &mut lines);
                    lines.push(self.types.signature(tool, Detail::Hit));
                } else {
                    lines.push(tool.brief());
                }
            }
            if found.len() > 2 {
                lines.push("// full signatures: api(\"<name>\")".into());
            }
            self.blocks.push(lines.join("\n"));
        }
        if within.is_none() {
            self.unsearched();
        }
        Ok(())
    }
}
