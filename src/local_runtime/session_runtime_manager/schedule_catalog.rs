//! The authenticated user's `ProductRoot` is the sole schedule catalog.
use super::{RuntimeManagerError, SessionRuntimeManager};
use crate::local_runtime::session::SessionId;
use crate::scheduler::ScheduleValue;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduleCatalogCursor {
    pub offset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ScheduleCatalogPage {
    pub entries: Vec<ScheduleValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<ScheduleCatalogCursor>,
}

impl SessionRuntimeManager {
    /// A Session filter selects definitions with that fixed target. Unfiltered
    /// pages also include independent per-occurrence targets and orphaned origins.
    /// # Errors
    /// Invalid page bounds and unreadable storage are returned to the caller.
    pub async fn schedule_catalog(
        &self,
        session: Option<&SessionId>,
        after: Option<&ScheduleCatalogCursor>,
        limit: u32,
        query: Option<&str>,
    ) -> Result<ScheduleCatalogPage, RuntimeManagerError> {
        let offset = after.map_or(0, |cursor| cursor.offset);
        let session = session.cloned();
        let query = query.map(str::to_owned);
        let page = self
            .product_schedule(move |store| {
                store.list(None, offset, limit, session.as_ref(), query.as_deref())
            })
            .await?;
        let offset = offset.saturating_add(u64::from(limit));
        Ok(ScheduleCatalogPage {
            entries: page.items,
            next: (offset < page.total).then_some(ScheduleCatalogCursor { offset }),
        })
    }

    pub(crate) async fn schedule_prompt_page(
        &self,
        id: crate::scheduler::ScheduleId,
        revision: u64,
        ordinal: u32,
    ) -> Result<Option<Vec<u8>>, RuntimeManagerError> {
        self.product_schedule(move |store| store.prompt_page(&id, revision, ordinal))
            .await
    }

    pub(crate) fn schedule_catalog_changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.schedule_catalog_changed.subscribe()
    }
}
