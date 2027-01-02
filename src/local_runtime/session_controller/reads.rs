use super::super::session::DisplayPreviewSubject;
use super::{
    DisplayPreviewRepair, DisplayPreviewRepairReport, SessionController, SessionError, SessionId,
    SessionListPage, SessionNodeId, SessionSnapshot, SessionStatisticsReading, SessionSummary,
};

impl SessionController {
    pub(in crate::local_runtime) async fn cold_peer_answers(
        &self,
        target: &super::super::peer::Peer,
        entries: usize,
        bytes: usize,
    ) -> Result<Option<(bool, Vec<rustx_session::PeerAnswer>)>, String> {
        use super::super::peer::UNAVAILABLE;
        use rustx_session::Session;
        let access = self
            .acquire_read(&target.id, None)
            .await
            .map_err(|_| UNAVAILABLE)?;
        if access.conversation_id != target.conversation {
            return Err(UNAVAILABLE.into());
        }
        tokio::task::spawn_blocking(move || {
            let store = Session::open_existing(access.conversation_id, &access.database_path)?
                .with_lifecycle(access.allocation);
            let cut = store.conversation_read_cut()?;
            let working = store.peer_working()?;
            let answers = store.peer_answers(entries, bytes)?;
            Ok::<_, rustx_session::StoreError>(
                (cut == store.conversation_read_cut()?).then_some((working, answers)),
            )
        })
        .await
        .map_err(|_| UNAVAILABLE)?
        .map_err(|_| UNAVAILABLE.into())
    }

    pub(crate) async fn thread(
        &self,
        id: &crate::runtime::identity::ConversationId,
    ) -> Result<super::super::session::threads::Thread, SessionError> {
        self.catalog.lock().await.thread(id)
    }
    pub(crate) async fn threads(
        &self,
        offset: usize,
        limit: usize,
        archived: bool,
    ) -> Result<
        (
            Vec<super::super::session::threads::ThreadSummary>,
            Option<usize>,
        ),
        SessionError,
    > {
        self.catalog.lock().await.threads(offset, limit, archived)
    }
    pub(crate) async fn update_thread(
        &self,
        id: &crate::runtime::identity::ConversationId,
        update: super::super::session::threads::ThreadUpdate,
    ) -> Result<super::super::session::threads::Thread, SessionError> {
        self.catalog.lock().await.update_thread(id, update)
    }
    /// Prepare historical export through native authorities, without residency.
    /// # Errors
    /// Missing history, ownership conflicts and cancellation fail explicitly.
    pub async fn prepare_archive(
        &self,
        id: SessionId,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Result<
        crate::session_archive::SessionArchiveCut,
        crate::session_archive::SessionArchivePrepareError,
    > {
        let root = self.catalog.lock().await.controller()?.root().to_path_buf();
        tokio::task::spawn_blocking(move || {
            crate::session_archive::SessionArchiveProducer::prepare(&root, &id, &cancel)
        })
        .await
        .map_err(|_| crate::session_archive::SessionArchivePrepareError::Storage)?
    }

    /// # Errors
    /// Unknown identities are rejected without configuration resolution.
    pub async fn read_session(&self, id: &SessionId) -> Result<SessionSnapshot, SessionError> {
        self.catalog.lock().await.snapshot(id)
    }
    pub(crate) async fn read_history<T: Send + 'static>(
        &self,
        manager: Option<&crate::local_runtime::session_runtime_manager::SessionRuntimeManager>,
        reader: rustx_session::sqlite::HistoryReader,
        id: &SessionId,
        node: &SessionNodeId,
        read: impl FnOnce(&rustx_session::SessionReader) -> Result<T, rustx_session::StoreError>
        + Send
        + 'static,
    ) -> Result<(crate::runtime::identity::ConversationId, T), SessionError> {
        let access = self.acquire_read(id, Some(node)).await?;
        let resident = manager.and_then(|m| m.resident_reader(&access.conversation_id));
        tokio::task::spawn_blocking(move || {
            let _allocation = access.allocation;
            let result = if let Some(resident) = resident {
                read(&resident.reader)
            } else {
                let store = reader
                    .open(&access.conversation_id, &access.database_path)
                    .map_err(SessionError::Store)?;
                read(&store)
            };
            Ok((
                access.conversation_id,
                result.map_err(SessionError::Store)?,
            ))
        })
        .await
        .map_err(|error| SessionError::Catalog {
            detail: error.to_string(),
        })?
    }
    pub(crate) async fn read_statistics(
        &self,
        reader: rustx_session::sqlite::HistoryReader,
        id: &SessionId,
        node: Option<&SessionNodeId>,
    ) -> Result<Result<SessionStatisticsReading, crate::session_view::ViewError>, SessionError>
    {
        let access = self.acquire_read(id, node).await?;
        tokio::task::spawn_blocking(move || {
            let _allocation = access.allocation;
            let store = reader
                .open(&access.conversation_id, &access.database_path)
                .map_err(SessionError::Store)?;
            Ok(store
                .history_statistics()
                .map_err(crate::session_view::ViewError::observation_store_error))
        })
        .await
        .map_err(|error| SessionError::Catalog {
            detail: error.to_string(),
        })?
    }
    pub(crate) async fn read_trace<T: Send + 'static>(
        &self,
        id: &SessionId,
        node: Option<&SessionNodeId>,
        read: impl FnOnce(
            crate::session_view::trace::TraceProjection<'_>,
        ) -> Result<T, rustx_session::StoreError>
        + Send
        + 'static,
    ) -> Result<(crate::runtime::identity::ConversationId, T), SessionError> {
        let access = self.acquire_read(id, node).await?;
        tokio::task::spawn_blocking(move || {
            let _allocation = access.allocation;
            let store = rustx_session::SessionReader::open(
                access.conversation_id.clone(),
                &access.database_path,
            )
            .map_err(SessionError::Store)?;
            let projection = crate::session_view::trace::TraceProjection::new(&store)
                .map_err(SessionError::Store)?;
            let result = read(projection).map_err(SessionError::Store)?;
            Ok((access.conversation_id, result))
        })
        .await
        .map_err(|error| SessionError::Catalog {
            detail: error.to_string(),
        })?
    }
    pub(crate) async fn history_target(
        &self,
        id: &SessionId,
        node: Option<&SessionNodeId>,
    ) -> Result<(SessionNodeId, crate::runtime::identity::ConversationId), SessionError> {
        let catalog = self.catalog.lock().await;
        let (node, _) = catalog.selected_lineage(id, node)?;
        Ok((node.id.clone(), node.conversation_id.clone()))
    }

    pub(crate) async fn read_trace_observation<T: Send + 'static>(
        &self,
        reader: rustx_session::sqlite::HistoryReader,
        id: &SessionId,
        node: Option<&SessionNodeId>,
        needs_predecessor: bool,
        read: impl FnOnce(&rustx_session::SessionReader) -> Result<T, crate::session_view::ViewError>
        + Send
        + 'static,
    ) -> Result<
        (
            crate::runtime::identity::ConversationId,
            Result<T, crate::session_view::ViewError>,
        ),
        SessionError,
    > {
        let (access, inherited) = {
            let catalog = self.catalog.lock().await;
            let (selected, access) = catalog.acquire_node_read(id, node)?;
            (
                access,
                (needs_predecessor && selected.parent.is_some()).then(|| selected.id.clone()),
            )
        };
        let lineage_request = match inherited {
            Some(node) => self.lineage_predecessor(id, &node, false).await,
            None => None,
        };
        #[cfg(test)]
        let gate = self.trace_observation_read_gate.lock().unwrap().clone();
        tokio::task::spawn_blocking(move || {
            let _allocation = access.allocation;
            let store = reader
                .open(&access.conversation_id, &access.database_path)
                .map_err(SessionError::Store)?
                .with_lineage_request(lineage_request);
            #[cfg(test)]
            if let Some(gate) = gate {
                gate.enter();
            }
            let result = read(&store);
            Ok((access.conversation_id, result))
        })
        .await
        .map_err(|error| SessionError::Catalog {
            detail: error.to_string(),
        })?
    }
    /// Exact durable display metadata; does not resolve configuration or compose a runtime.
    /// # Errors
    /// Unknown/deleting identities are returned.
    pub async fn read_session_summary(
        &self,
        id: &SessionId,
    ) -> Result<SessionSummary, SessionError> {
        let snapshot = self.catalog.lock().await.clone();
        snapshot.summary(id)
    }
    /// # Errors
    /// Invalid pagination is rejected; the projection opens no conversation store.
    pub async fn list_sessions(
        &self,
        query: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> Result<SessionListPage, SessionError> {
        let snapshot = self.catalog.lock().await.clone();
        snapshot.list_page(query, offset, limit)
    }
    /// # Errors
    /// Unknown identity, invalid name and pre/post visibility failures are distinct.
    pub async fn rename_session(
        &self,
        id: &SessionId,
        name: &str,
    ) -> Result<SessionSnapshot, SessionError> {
        self.catalog.lock().await.rename(id, name)
    }
    /// Publishes the Session's derived display projection through the once-only
    /// catalog mutation. Returns `true` when this call committed the value,
    /// `false` when a projection was already present (no commit, no
    /// generation bump). `updated_at` is deliberately untouched, mirroring
    /// the `commit_uploads` precedent: the projection is derived display
    /// metadata, not a metadata publication.
    /// # Errors
    /// Unknown (e.g. deleted) identities and catalog commit failures are explicit.
    pub async fn publish_display_preview(
        &self,
        id: &SessionId,
        preview: &str,
    ) -> Result<bool, SessionError> {
        self.catalog
            .lock()
            .await
            .publish_display_preview(id, preview)
    }

    /// The one explicit, idempotent display-preview repair algorithm, run by
    /// the reopen/compose/recovery seams — never by listing or summary
    /// projection.
    ///
    /// Two phases keep the catalog mutex out of store I/O: under the lock the
    /// repair only checks the persisted projection (present means
    /// [`DisplayPreviewRepair::AlreadyPresent`]) and clones the catalog
    /// handle; the root conversation store is then opened outside the lock,
    /// and the once-only publish re-checks absence under the lock, so racing
    /// repairs converge instead of double-writing.
    ///
    /// A legitimate `None` — no ordinary user boundary yet, or a first
    /// boundary without renderable text — reports
    /// [`DisplayPreviewRepair::EmptySubject`] and writes nothing: repair must
    /// never manufacture rewrites or move the subject to a later message.
    /// # Errors
    /// Genuine store/catalog failures are explicit; a Session that vanished
    /// mid-repair is [`DisplayPreviewRepair::SessionGone`], not an error.
    pub async fn repair_display_preview(
        &self,
        id: &SessionId,
    ) -> Result<DisplayPreviewRepair, SessionError> {
        Ok(self.repair_display_preview_report(id).await?.repair)
    }
    pub(crate) async fn repair_display_preview_report(
        &self,
        id: &SessionId,
    ) -> Result<DisplayPreviewRepairReport, SessionError> {
        let report = |repair, subject| DisplayPreviewRepairReport { repair, subject };
        let snapshot = {
            let catalog = self.catalog.lock().await;
            match catalog.summary(id) {
                Ok(summary) if summary.preview.is_some() => {
                    return Ok(report(DisplayPreviewRepair::AlreadyPresent, None));
                }
                Ok(_) => {}
                Err(SessionError::UnknownSession { .. } | SessionError::DeletingSession { .. }) => {
                    return Ok(report(DisplayPreviewRepair::SessionGone, None));
                }
                Err(error) => return Err(error),
            }
            catalog.clone()
        };
        let subject = match snapshot.display_preview_subject(id) {
            Ok(subject) => subject,
            Err(SessionError::UnknownSession { .. }) => {
                return Ok(report(DisplayPreviewRepair::SessionGone, None));
            }
            Err(error) => return Err(error),
        };
        let DisplayPreviewSubject::Derived(preview) = &subject else {
            return Ok(report(DisplayPreviewRepair::EmptySubject, Some(subject)));
        };
        #[cfg(test)]
        super::super::session_display_projection::publication_test_support::park(id).await;
        match self.publish_display_preview(id, preview).await {
            Ok(true) => Ok(report(DisplayPreviewRepair::Published, Some(subject))),
            Ok(false) => Ok(report(DisplayPreviewRepair::AlreadyPresent, Some(subject))),
            Err(SessionError::UnknownSession { .. } | SessionError::DeletingSession { .. }) => {
                Ok(report(DisplayPreviewRepair::SessionGone, Some(subject)))
            }
            Err(error) => Err(error),
        }
    }
    pub(crate) async fn repair_activity(&self, id: &SessionId) -> Result<(), SessionError> {
        let snapshot = self.catalog.lock().await.clone();
        let target = id.clone();
        let time = tokio::task::spawn_blocking(move || snapshot.activity_subject(&target))
            .await
            .map_err(|error| SessionError::Catalog {
                detail: error.to_string(),
            })??;
        if let Some(time) = time {
            self.catalog.lock().await.publish_activity(id, time)?;
        }
        Ok(())
    }
}
