//! Immutable scheduler content. `ProductRoot` dispatches share the published pages.
//! Each accepted Workflow start owns a copy until its payload is pruned.
use super::SchedulerStoreError;
use crate::workflow::scheduled::{MAX_SCHEDULED_WORKFLOW_CONTRACT_BYTES, PinnedScheduledWorkflow};
use rusqlite::{Connection, params};
use rustx_types::runtime::workflow::WorkflowToolIdentity;
use serde::{Deserialize, Serialize};

const PAGE: usize = 64 * 1024;
type Result<T> = std::result::Result<T, SchedulerStoreError>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduleContentRef {
    pub bytes: u64,
    pub blake3: String,
}

impl ScheduleContentRef {
    fn new(bytes: &[u8]) -> Self {
        Self {
            bytes: bytes.len() as u64,
            blake3: blake3::hash(bytes).to_string(),
        }
    }

    pub(super) fn publish(tx: &Connection, owner: &str, bytes: &[u8]) -> Result<Self> {
        let reference = Self::new(bytes);
        let mut insert = tx.prepare_cached("INSERT INTO scheduler_pages(owner,digest,ordinal,body) VALUES(?1,?2,?3,?4) ON CONFLICT DO NOTHING")?;
        for (ordinal, page) in bytes.chunks(PAGE).enumerate() {
            if insert.execute(params![owner, reference.blake3, ordinal, page])? == 0 {
                let same: bool = tx.query_row("SELECT body=?4 FROM scheduler_pages WHERE owner=?1 AND digest=?2 AND ordinal=?3", params![owner,reference.blake3,ordinal,page], |row| row.get(0))?;
                if !same {
                    return Err(SchedulerStoreError::CorruptContent);
                }
            }
        }
        Ok(reference)
    }

    pub(super) fn prompt_page(&self, tx: &Connection, ordinal: u32) -> Result<Vec<u8>> {
        let offset = u64::from(ordinal) * PAGE as u64;
        if offset >= self.bytes {
            return Err(SchedulerStoreError::Invalid("Invalid prompt page".into()));
        }
        let expected = (self.bytes - offset).min(PAGE as u64);
        Ok(tx.query_row(
            "SELECT body FROM scheduler_pages WHERE owner='prompt' AND digest=?1 AND ordinal=?2 AND length(body)=?3",
            params![self.blake3, ordinal, expected],
            |row| row.get(0),
        )?)
    }

    pub(super) fn read(&self, tx: &Connection, owner: &str) -> Result<Vec<u8>> {
        let mut select = tx.prepare_cached("SELECT ordinal,body FROM scheduler_pages WHERE owner=?1 AND digest=?2 ORDER BY ordinal")?;
        let mut rows = select.query(params![owner, self.blake3])?;
        let mut bytes = Vec::new();
        while let Some(row) = rows.next()? {
            let ordinal: usize = row.get(0)?;
            let page: Vec<u8> = row.get(1)?;
            let remaining = self.bytes.saturating_sub(bytes.len() as u64);
            if ordinal != bytes.len() / PAGE
                || page.len() as u64 != remaining.min(PAGE as u64)
                || remaining == 0
            {
                return Err(SchedulerStoreError::CorruptContent);
            }
            bytes.extend_from_slice(&page);
        }
        if bytes.len() as u64 != self.bytes || blake3::hash(&bytes).to_hex().as_str() != self.blake3
        {
            return Err(SchedulerStoreError::CorruptContent);
        }
        Ok(bytes)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkflowDescriptor {
    pub definition: WorkflowToolIdentity,
    manifest: ScheduleContentRef,
}

impl WorkflowDescriptor {
    pub(super) fn publish(
        tx: &Connection,
        owner: &str,
        pin: &PinnedScheduledWorkflow,
    ) -> Result<Self> {
        let manifest = ScheduleContentRef::publish(tx, owner, &serde_json::to_vec(pin)?)?;
        Self::new(pin, manifest)
    }

    pub(crate) fn freeze(pin: &PinnedScheduledWorkflow) -> Result<(Self, String)> {
        let text = serde_json::to_string(pin)?;
        Ok((
            Self::new(pin, ScheduleContentRef::new(text.as_bytes()))?,
            text,
        ))
    }

    fn new(pin: &PinnedScheduledWorkflow, manifest: ScheduleContentRef) -> Result<Self> {
        let descriptor = Self {
            definition: pin.definition.clone(),
            manifest,
        };
        descriptor.validate()?;
        Ok(descriptor)
    }

    fn validate(&self) -> Result<()> {
        if serde_json::to_vec(self)?.len() > MAX_SCHEDULED_WORKFLOW_CONTRACT_BYTES {
            return Err(SchedulerStoreError::Invalid(
                "Scheduled Workflow descriptor too large".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn load(&self, tx: &Connection, owner: &str) -> Result<PinnedScheduledWorkflow> {
        self.decode(&self.manifest.read(tx, owner)?)
    }

    pub(crate) fn verify(&self, text: &str) -> Result<PinnedScheduledWorkflow> {
        if ScheduleContentRef::new(text.as_bytes()) != self.manifest {
            return Err(SchedulerStoreError::CorruptContent);
        }
        self.decode(text.as_bytes())
    }

    fn decode(&self, bytes: &[u8]) -> Result<PinnedScheduledWorkflow> {
        #[derive(Deserialize)]
        struct Header {
            compiler_contract: u32,
        }
        self.validate()?;
        if serde_json::from_slice::<Header>(bytes)?.compiler_contract
            != crate::workflow::scheduled::SCHEDULED_WORKFLOW_COMPILER_CONTRACT
        {
            return Err(SchedulerStoreError::UnsupportedWorkflow);
        }
        let pin: PinnedScheduledWorkflow = serde_json::from_slice(bytes)?;
        if pin.definition != self.definition {
            return Err(SchedulerStoreError::CorruptContent);
        }
        Ok(pin)
    }
}
