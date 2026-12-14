use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde_json::Value;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

use super::{Catalog, Tool, signatures::reference};

const STOP_WORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "in", "is", "it", "of", "on",
    "or", "that", "the", "this", "to", "with",
];

fn stem(mut word: String) -> String {
    if !word.is_ascii() {
        return word;
    }
    if word.len() > 4 && word.ends_with("ies") {
        word.truncate(word.len() - 3);
        word.push('y');
    } else if word.len() > 4
        && ["ches", "shes", "sses", "xes", "zes"]
            .iter()
            .any(|suffix| word.ends_with(suffix))
    {
        word.truncate(word.len() - 2);
    } else if word.len() > 3 && word.ends_with('s') && !word.ends_with("ss") {
        word.pop();
    }
    word
}

fn tokenize(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut flush = |word: &mut String| {
        if word.is_empty() || STOP_WORDS.contains(&word.as_str()) {
            word.clear();
        } else {
            words.push(stem(std::mem::take(word)));
        }
    };
    let mut previous = ' ';
    let mut chars = text.nfc().peekable();
    while let Some(ch) = chars.next() {
        let camel = ch.is_ascii_uppercase()
            && (previous.is_ascii_lowercase()
                || previous.is_ascii_digit()
                || previous.is_ascii_uppercase()
                    && chars.peek().is_some_and(char::is_ascii_lowercase));
        let letter = ch.is_alphanumeric() || is_combining_mark(ch);
        let ideograph = matches!(ch, '\u{3400}'..='\u{9fff}' | '\u{20000}'..='\u{323af}');
        if !letter || camel || ideograph {
            flush(&mut word);
        }
        if letter {
            word.extend(ch.to_lowercase());
        }
        if ideograph {
            flush(&mut word);
        }
        previous = ch;
    }
    flush(&mut word);
    words
}

fn schema_text(root: &Value, text: &mut String) {
    // Local $ref chains can be much deeper than the JSON document itself.
    let mut pending = vec![root];
    let mut seen = HashSet::new();
    while let Some(schema) = pending.pop() {
        if !schema.is_object() || !seen.insert(std::ptr::from_ref(schema)) {
            continue;
        }
        if let Some(target) = reference(root, schema) {
            pending.push(target);
        }
        if let Some(description) = schema["description"].as_str() {
            text.push(' ');
            text.push_str(description);
        }
        if let Some(properties) = schema["properties"].as_object() {
            for (key, property) in properties {
                text.push(' ');
                text.push_str(key);
                pending.push(property);
            }
        }
        if let Some(items) = schema.get("items") {
            pending.push(items);
        }
        for key in ["oneOf", "anyOf", "allOf"] {
            if let Some(variants) = schema[key].as_array() {
                pending.extend(variants);
            }
        }
    }
}

struct Document<'a, 'n> {
    tool: &'a Tool,
    name: BTreeSet<String>,
    namespace: &'n BTreeSet<String>,
    counts: BTreeMap<String, f64>,
    length: f64,
}

impl<'a, 'n> Document<'a, 'n> {
    fn new(tool: &'a Tool, namespace: &'n BTreeSet<String>) -> Self {
        let (description, schema) = tool.metadata();
        let mut text = description.into_owned();
        schema_text(schema, &mut text);
        let mut counts = BTreeMap::new();
        for term in tokenize(&text) {
            *counts.entry(term).or_default() += 1.0;
        }
        Self {
            tool,
            name: tokenize(&tool.id).into_iter().collect(),
            namespace,
            length: counts.values().sum(),
            counts,
        }
    }

    fn matches(&self, term: &str) -> bool {
        self.name.contains(term) || self.namespace.contains(term) || self.counts.contains_key(term)
    }
}

impl<'a> Catalog<'a> {
    #[allow(clippy::cast_precision_loss)]
    pub(super) fn rank(&self, query: &str, within: Option<&str>, limit: usize) -> Vec<&'a Tool> {
        const K1: f64 = 1.2;
        const B: f64 = 0.75;
        let terms: BTreeSet<_> = tokenize(query).into_iter().collect();
        if terms.is_empty() || limit == 0 {
            return Vec::new();
        }
        let empty = BTreeSet::new();
        let mut namespaces = BTreeMap::new();
        if within.is_none() {
            for (&name, metadata) in &self.namespaces {
                let tokens = [Some(name), metadata.description, metadata.instructions]
                    .into_iter()
                    .flatten()
                    .flat_map(tokenize)
                    .filter(|term| terms.contains(term))
                    .collect();
                namespaces.insert(name, tokens);
            }
        }
        let documents: Vec<_> = self
            .tools
            .iter()
            .copied()
            .filter(|tool| within.is_none_or(|key| key == tool.namespace))
            .map(|tool| {
                Document::new(
                    tool,
                    namespaces.get(tool.namespace.as_str()).unwrap_or(&empty),
                )
            })
            .collect();
        if documents.is_empty() {
            return Vec::new();
        }
        let size = documents.len() as f64;
        let mut average = documents.iter().map(|doc| doc.length).sum::<f64>() / size;
        if average == 0.0 {
            average = 1.0;
        }
        let idf: Vec<_> = terms
            .iter()
            .map(|term| {
                let count = documents.iter().filter(|doc| doc.matches(term)).count() as f64;
                (term, (1.0 + (size - count + 0.5) / (count + 0.5)).ln())
            })
            .collect();
        let bonus = idf.iter().map(|(_, weight)| weight).sum::<f64>();
        let query = query.trim().to_ascii_lowercase().replace(
            |c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '$'),
            "_",
        );
        let suffix = format!("__{query}");
        let mut matches = Vec::new();
        for doc in documents {
            let norm = K1 * (1.0 - B + B * doc.length / average);
            let mut score = 0.0;
            let mut covered = 0;
            for &(term, frequency) in &idf {
                let count = doc.counts.get(term).copied().unwrap_or_default();
                let name_weight = if doc.name.contains(term) { 3.0 } else { 0.0 };
                let namespace_weight = if doc.namespace.contains(term) {
                    0.5
                } else {
                    0.0
                };
                let weight = name_weight + namespace_weight + count * (K1 + 1.0) / (count + norm);
                if weight > 0.0 {
                    covered += 1;
                }
                score += frequency * weight;
            }
            if covered == 0 {
                continue;
            }
            let name = &doc.tool.id;
            let local = tokenize(name.rsplit("__").next().unwrap_or_default());
            if !local.is_empty() && local.iter().all(|word| terms.contains(word)) {
                score += bonus;
            }
            let normalized = name.to_ascii_lowercase();
            let exact = normalized == query || normalized.ends_with(&suffix);
            matches.push((exact, covered, score, doc.tool));
        }
        matches.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| b.2.total_cmp(&a.2))
                .then_with(|| a.3.id.cmp(&b.3.id))
        });
        matches
            .into_iter()
            .take(limit)
            .map(|(_, _, _, tool)| tool)
            .collect()
    }
}
