use super::{
    CheckpointCandidate, CheckpointItem, Connection, ConversationId, ConversationStoreError,
    Stored, de,
};
use crate::projection::CheckpointEvidence;
use rustx_types::context::checkpoint::{CheckpointCompiler, CheckpointMessage, CompiledCheckpoint};
use serde::de::{DeserializeSeed, Error, MapAccess, Visitor};

struct Candidate<'a> {
    connection: &'a Connection,
    stored: &'a Stored,
    scope: &'a ConversationId,
}

struct Items<'a, 'b> {
    connection: &'a Connection,
    candidate: &'a CheckpointCandidate,
    evidence: &'a mut CheckpointEvidence,
    compiler: &'a mut CheckpointCompiler<'b>,
}

impl<'de> DeserializeSeed<'de> for Items<'_, '_> {
    type Value = usize;
    fn deserialize<D: de::Deserializer<'de>>(self, deserializer: D) -> Result<usize, D::Error> {
        deserializer.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for Items<'_, '_> {
    type Value = usize;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("checkpoint occurrences")
    }
    fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<usize, A::Error> {
        let mut count = 0;
        let mut last = None;
        let mut trailing = 0;
        let cut = &self.candidate.read_cut;
        let mut resolve = crate::sqlite::compaction_resources::dependencies(
            self.connection,
            &cut.conversation_id,
            cut,
        );
        while let Some(item) = seq.next_element::<CheckpointItem>()? {
            super::super::validate_item_dependencies(
                self.connection,
                &cut.conversation_id,
                self.candidate,
                &item,
            )
            .map_err(A::Error::custom)?;
            let mut original = None;
            self.compiler
                .push(&item, |source, body| {
                    let fact = resolve(source, body)?;
                    if matches!(&item.message, CheckpointMessage::Original(reference) if source == reference) {
                        original = Some(fact.frontier.0);
                    }
                    Ok::<_, ConversationStoreError>(fact)
                })
                .map_err(A::Error::custom)?;
            trailing = match original {
                Some(n) if last == n.checked_sub(1) => trailing + 1,
                Some(_) => 1,
                None => 0,
            };
            last = original;
            if !item.call_sources.is_empty() || item.result_call.is_some() {
                self.evidence
                    .coordinates
                    .insert(count, (item.call_sources, item.result_call));
            }
            count += 1;
        }
        if last == Some(self.candidate.base_frontier.0) {
            self.evidence.trailing_originals = trailing;
        }
        Ok(count)
    }
}

fn field<'de, A: MapAccess<'de>>(map: &mut A, key: &str) -> Result<(), A::Error> {
    if map.next_key::<String>()?.as_deref() != Some(key) {
        return Err(A::Error::custom(format!("expected checkpoint field {key}")));
    }
    Ok(())
}

impl<'de> Visitor<'de> for Candidate<'_> {
    type Value = (CompiledCheckpoint, CheckpointEvidence);
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("canonical checkpoint")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        field(&mut map, "checkpoint_id")?;
        let checkpoint_id = map.next_value()?;
        field(&mut map, "expected_head")?;
        let expected_head = map.next_value()?;
        field(&mut map, "read_cut")?;
        let read_cut = map.next_value()?;
        field(&mut map, "base_frontier")?;
        let base_frontier = map.next_value()?;
        let mut candidate = CheckpointCandidate {
            checkpoint_id,
            expected_head,
            read_cut,
            base_frontier,
            items: rustx_types::context::checkpoint::CheckpointItems::default(),
            prefix_coverage: None,
            summary_metadata: None,
            summary_generation: None,
        };
        if candidate.read_cut.conversation_id != *self.scope {
            return Err(A::Error::custom("foreign checkpoint"));
        }
        field(&mut map, "items")?;
        let mut compiler =
            CheckpointCompiler::new(&candidate, Some(self.stored.fingerprint.clone()))
                .map_err(A::Error::custom)?;
        let mut evidence = CheckpointEvidence {
            checkpoint_id: candidate.checkpoint_id.clone(),
            fingerprint: self.stored.fingerprint.clone(),
            prefix_coverage: None,
            summary_metadata: None,
            trailing_originals: 0,
            coordinates: std::collections::BTreeMap::new(),
        };
        let count = map.next_value_seed(Items {
            evidence: &mut evidence,
            connection: self.connection,
            candidate: &candidate,
            compiler: &mut compiler,
        })?;
        self.stored
            .check(
                &candidate.checkpoint_id,
                candidate.expected_head.as_ref(),
                &candidate.read_cut,
                base_frontier,
                count,
            )
            .map_err(A::Error::custom)?;
        let projection = compiler.finish().map_err(A::Error::custom)?;
        field(&mut map, "prefix_coverage")?;
        candidate.prefix_coverage = map.next_value()?;
        field(&mut map, "summary_metadata")?;
        evidence.summary_metadata = map.next_value()?;
        field(&mut map, "summary_generation")?;
        candidate.summary_generation = map.next_value()?;
        if map.next_key::<de::IgnoredAny>()?.is_some() {
            return Err(A::Error::custom("unexpected checkpoint field"));
        }
        candidate.validate_budget().map_err(A::Error::custom)?;
        crate::sqlite::auxiliary_lineage::validate_installed_reference(
            self.connection,
            self.scope,
            &candidate,
        )
        .map_err(A::Error::custom)?;
        evidence.prefix_coverage = candidate.prefix_coverage;
        Ok((projection, evidence))
    }
}

impl Stored {
    pub(in crate::sqlite::projection) fn compile(
        &self,
        connection: &Connection,
        scope: &ConversationId,
    ) -> Result<(CompiledCheckpoint, CheckpointEvidence), ConversationStoreError> {
        use serde::Deserializer;
        self.read_with(connection, |reader| {
            let mut decoder = serde_json::Deserializer::from_reader(reader);
            let compiled = decoder.deserialize_map(Candidate {
                connection,
                stored: self,
                scope,
            })?;
            decoder.end()?;
            Ok(compiled)
        })
    }
}
