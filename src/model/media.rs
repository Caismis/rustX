//! Immutable request-preparation media resources. Pure materialization is shared
//! by hypothetical context prices and the final frozen provider-neutral request.
use super::images::ImageRequestBudget;
use crate::message::types::{MessageBlock, UserContentBlock};
use crate::model::uploads::{UploadProjection, UploadProjectionResolver};
use crate::model::{
    input::ModelInputMessage,
    projected::{ModelMessageView, SemanticTransformation},
};
use crate::runtime::{
    CancellationSignal,
    identity::{ArtifactId, ConversationId},
};
use crate::tools::artifacts::ArtifactStore;
#[cfg(test)]
use crate::tools::types::ToolResultContent;
use std::collections::{BTreeMap, BTreeSet};

/// Scoped to one logical generation (or idle compaction operation), never history.
#[derive(Clone, Debug, Default)]
pub(crate) struct MediaSnapshot {
    complete_over_budget: bool,
    uploads: UploadProjection,
    images: super::images::ResolvedImages,
    budget: Option<ImageRequestBudget>,
    conversation: Option<ConversationId>,
}

const UPLOAD_PAGE: usize = 64;
const UPLOAD_RENDER_BYTES: usize = 16 * 1024 * 1024;

pub(crate) fn check_cancelled(signal: &CancellationSignal) -> Result<(), String> {
    if signal.is_cancelled() {
        Err("media preparation cancelled".into())
    } else {
        Ok(())
    }
}
fn image_ids<'a>(
    messages: impl IntoIterator<Item = &'a ModelInputMessage>,
) -> BTreeSet<ArtifactId> {
    messages
        .into_iter()
        .flat_map(super::images::image_ids)
        .cloned()
        .collect()
}
type UploadFiles =
    BTreeMap<crate::message::content::UploadedFileRef, super::uploads::ResolvedUpload>;

impl MediaSnapshot {
    #[cfg(test)]
    pub(crate) fn capture<H, C>(
        previous: Option<&Self>,
        historical: H,
        complete: C,
        artifacts: Option<&ArtifactStore>,
        budget: Option<ImageRequestBudget>,
        owner: Option<&dyn UploadProjectionResolver>,
        signal: &CancellationSignal,
    ) -> Result<Self, String>
    where
        H: Clone + IntoIterator,
        C: Clone + IntoIterator,
        H::Item: std::ops::Deref<Target = ModelInputMessage>,
        C::Item: std::ops::Deref<Target = ModelInputMessage>,
        H::IntoIter: DoubleEndedIterator + Clone,
        C::IntoIter: DoubleEndedIterator + Clone,
    {
        Self::capture_media(
            previous,
            historical.into_iter().map(Ok),
            complete.into_iter().map(Ok),
            artifacts,
            budget,
            owner,
            signal,
        )
    }

    /// Keep each newest suffix and its first non-fitting candidate so pure
    /// suffix pricing can reproduce the precise omission reason without I/O.
    fn capture_media<H, C, M, N>(
        previous: Option<&Self>,
        historical: H,
        complete: C,
        artifacts: Option<&ArtifactStore>,
        budget: Option<ImageRequestBudget>,
        owner: Option<&dyn UploadProjectionResolver>,
        signal: &CancellationSignal,
    ) -> Result<Self, String>
    where
        H: Clone + IntoIterator<Item = std::io::Result<M>>,
        C: Clone + IntoIterator<Item = std::io::Result<N>>,
        M: std::ops::Deref<Target = ModelInputMessage>,
        N: std::ops::Deref<Target = ModelInputMessage>,
        H::IntoIter: DoubleEndedIterator,
        C::IntoIter: DoubleEndedIterator,
    {
        check_cancelled(signal)?;
        let conversation = artifacts.map(|store| store.conversation_id().clone());
        if previous.is_some_and(|p| p.conversation != conversation || p.budget != budget) {
            return Err("media snapshot ownership changed".into());
        }
        let mut snapshot = previous.cloned().unwrap_or_default();
        snapshot.budget = budget;
        snapshot.conversation = conversation;
        let mut available = std::mem::take(&mut snapshot.uploads.files)
            .into_iter()
            .map(|file| (file.file.clone(), file))
            .collect();
        let mut selected = BTreeMap::new();
        Self::capture_suffix(
            historical.clone(),
            &mut available,
            &mut selected,
            owner,
            signal,
        )?;
        snapshot.complete_over_budget = Self::capture_suffix(
            complete.clone(),
            &mut available,
            &mut selected,
            owner,
            signal,
        )?;
        snapshot.uploads.files = selected.into_values().collect();
        check_cancelled(signal)?;
        if let Some(budget) = budget {
            let mut required = BTreeSet::new();
            let mut lookup = |id: &ArtifactId| {
                check_cancelled(signal)?;
                required.insert(id.clone());
                if let Some(image) = snapshot.images.get(id) {
                    return Ok(image.clone());
                }
                #[cfg(test)]
                WORK.with(|work| {
                    let mut value = work.get();
                    value.reads += 1;
                    work.set(value);
                });
                let bytes = artifacts
                    .ok_or("image artifact owner unavailable")?
                    .read_bounded(id)
                    .map_err(|e| e.to_string())?;
                check_cancelled(signal)?;
                let image = super::images::FrozenImage::new(bytes)?;
                snapshot.images.insert(id.clone(), image.clone());
                Ok(image)
            };
            budget.select(historical, &mut lookup)?;
            budget.select(complete, &mut lookup)?;
            snapshot.images.retain(|id, _| required.contains(id));
        }
        check_cancelled(signal)?;
        Ok(snapshot)
    }

    pub(crate) fn requires_compaction(&self) -> bool {
        self.complete_over_budget
    }

    fn capture_suffix<I, M>(
        messages: I,
        available: &mut UploadFiles,
        selected: &mut UploadFiles,
        owner: Option<&dyn UploadProjectionResolver>,
        signal: &CancellationSignal,
    ) -> Result<bool, String>
    where
        I: IntoIterator<Item = std::io::Result<M>>,
        M: std::ops::Deref<Target = ModelInputMessage>,
        I::IntoIter: DoubleEndedIterator,
    {
        let mut remaining = UPLOAD_RENDER_BYTES;
        let mut newest = messages.into_iter().rev();
        loop {
            let mut batch = Vec::new();
            let mut page = Self::default();
            for message in newest.by_ref() {
                let message = message.map_err(|e| e.to_string())?;
                check_cancelled(signal)?;
                let ModelMessageView::User(content) = message.view() else {
                    continue;
                };
                if !content
                    .iter()
                    .any(|b| matches!(b, UserContentBlock::UploadedFile(_)))
                {
                    continue;
                }
                batch.push(message);
                if batch.len() == UPLOAD_PAGE {
                    break;
                }
            }
            if batch.is_empty() {
                break;
            }
            let view = batch.iter().map(|message| &**message);
            page.capture_uploads(view.clone(), owner, signal, |reference| {
                available
                    .remove(reference)
                    .or_else(|| selected.get(reference).cloned())
            })?;
            let fits = page.charge_render(view.map(Ok), &mut remaining)?;
            for file in page.uploads.files {
                selected.insert(file.file.clone(), file);
            }
            if !fits {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn capture_uploads<'a>(
        &mut self,
        messages: impl Clone + IntoIterator<Item = &'a ModelInputMessage>,
        owner: Option<&dyn UploadProjectionResolver>,
        signal: &CancellationSignal,
        mut frozen: impl FnMut(
            &crate::message::content::UploadedFileRef,
        ) -> Option<super::uploads::ResolvedUpload>,
    ) -> Result<(), String> {
        self.uploads.files.clear();
        let mut needed = BTreeSet::new();
        for message in messages.clone() {
            check_cancelled(signal)?;
            if let ModelMessageView::User(content) = message.view() {
                for block in content {
                    if let UserContentBlock::UploadedFile(file) = block {
                        needed.insert(file);
                    }
                }
            }
        }
        let mut missing = BTreeSet::new();
        for reference in needed {
            if let Some(file) = frozen(reference) {
                self.uploads.files.push(file);
            } else {
                missing.insert(reference.clone());
            }
        }
        if !missing.is_empty() {
            let owner = owner.ok_or("unresolved Session upload")?;
            // Pass only newly needed real references to the same Session owner.
            let mut input = Vec::new();
            let mut submitted = BTreeSet::new();
            for message in messages {
                check_cancelled(signal)?;
                if !matches!(message.view(), ModelMessageView::User(content)
                    if content.iter().any(|block| matches!(block, UserContentBlock::UploadedFile(file) if missing.contains(file))))
                {
                    continue;
                }
                let mut message = message.clone();
                let content = match &mut message {
                    ModelInputMessage::Canonical(MessageBlock::User(user)) => &mut user.content,
                    ModelInputMessage::Derived(d) => match &mut d.message {
                        super::projected::ProjectedMessage::User { content, .. } => content,
                        _ => continue,
                    },
                    _ => continue,
                };
                content.retain(|b| matches!(b, UserContentBlock::UploadedFile(f) if missing.contains(f) && submitted.insert(f.clone())));
                if !content.is_empty() {
                    input.push(message);
                }
            }
            check_cancelled(signal)?;
            #[cfg(test)]
            WORK.with(|work| {
                let mut value = work.get();
                value.resolutions += 1;
                work.set(value);
            });
            let resolved = owner.resolve(&input)?;
            check_cancelled(signal)?;
            let mut seen = BTreeSet::new();
            for file in resolved.files {
                if !missing.contains(&file.file) || !seen.insert(file.file.clone()) {
                    return Err("unexpected or duplicate upload resolution".into());
                }
                if file.path.as_ref().is_some_and(|path| {
                    !std::path::Path::new(path).is_absolute() || path.contains('\0')
                }) {
                    return Err("upload projection path must be a valid absolute path".into());
                }
                self.uploads.files.push(file);
            }
            if seen != missing {
                return Err("unresolved Session upload".into());
            }
        }
        Ok(())
    }

    fn validate_render_budget<'a>(
        &self,
        messages: impl IntoIterator<Item = &'a ModelInputMessage>,
    ) -> Result<(), String> {
        let mut remaining = UPLOAD_RENDER_BYTES;
        if !self.charge_render(messages.into_iter().map(Ok), &mut remaining)? {
            return Err("upload rendering exceeds byte budget".into());
        }
        Ok(())
    }

    /// Render retired sources one at a time, preserving the image frontier of
    /// the entire projection. Only upload references in this page need I/O.
    pub(crate) fn summary_renderer<'a>(
        &'a self,
        input: &'a super::SelectedModelInput,
        retired: usize,
        owner: Option<&'a dyn UploadProjectionResolver>,
        signal: &'a CancellationSignal,
    ) -> Result<
        impl FnMut(usize, &mut std::sync::Arc<ModelInputMessage>) -> Result<(), String> + 'a,
        String,
    > {
        let mut newer = 0;
        let selection = if let Some(budget) = self.budget {
            for rank in input.media_ranks() {
                check_cancelled(signal)?;
                let body = input.try_shared(rank).map_err(|e| e.to_string())?;
                newer += super::images::image_ids(&body).count();
            }
            Some(budget.select(
                input.media_ranks().map(|rank| input.try_shared(rank)),
                |id| {
                    self.images
                        .get(id)
                        .cloned()
                        .ok_or_else(|| "image is outside frozen media resources".to_owned())
                },
            )?)
        } else {
            None
        };
        let mut page = Self::default();
        let mut end = 0;
        Ok(
            move |index: usize, body: &mut std::sync::Arc<ModelInputMessage>| {
                check_cancelled(signal)?;
                if matches!(body.view(), ModelMessageView::User(c) if c.iter().any(|b| matches!(b, UserContentBlock::UploadedFile(_))))
                {
                    if index >= end {
                        end = retired.min(index + UPLOAD_PAGE);
                        let window = input.range(index..end);
                        let batch = window
                            .media_ranks()
                            .map(|i| window.try_shared(i))
                            .collect::<Result<Vec<_>, _>>()
                            .map_err(|e| e.to_string())?;
                        page.capture_uploads(
                            batch.iter().map(AsRef::as_ref),
                            owner,
                            signal,
                            |reference| {
                                let i = self
                                    .uploads
                                    .files
                                    .binary_search_by(|file| file.file.cmp(reference))
                                    .ok()?;
                                Some(self.uploads.files[i].clone())
                            },
                        )?;
                    }
                    page.validate_render_budget(std::iter::once(body.as_ref()))?;
                    page.uploads
                        .apply(std::slice::from_mut(std::sync::Arc::make_mut(body)))?;
                }
                if let Some(selection) = selection {
                    let count = super::images::image_ids(body).count();
                    newer -= count;
                    if count != 0 {
                        super::images::project_with_changes(
                            std::slice::from_mut(std::sync::Arc::make_mut(body)),
                            selection.before(newer),
                            |_, _| {},
                        );
                    }
                }
                Ok(())
            },
        )
    }

    fn charge_render<I, M>(&self, messages: I, budget: &mut usize) -> Result<bool, String>
    where
        I: IntoIterator<Item = std::io::Result<M>>,
        M: std::ops::Deref<Target = ModelInputMessage>,
    {
        let files: BTreeMap<_, _> = self
            .uploads
            .files
            .iter()
            .map(|file| (&file.file, file))
            .collect();
        for message in messages {
            let message = message.map_err(|e| e.to_string())?;
            if let ModelMessageView::User(content) = message.view()
                && content
                    .iter()
                    .any(|block| matches!(block, UserContentBlock::UploadedFile(_)))
            {
                for block in content {
                    let bytes = match block {
                        UserContentBlock::UploadedFile(reference) => {
                            let file = files.get(reference).ok_or("unresolved Session upload")?;
                            // Count the same XML escape mapping before allocating
                            // a rendered body; plain paths are not charged sixfold.
                            super::uploads::escaped_len(file.path.as_deref().unwrap_or_default())
                                .and_then(|n| {
                                    n.checked_add(super::uploads::escaped_len(&file.file.name)?)
                                })
                                .and_then(|n| n.checked_add(128))
                                .ok_or("upload rendering exceeds byte budget")?
                        }
                        UserContentBlock::Text(text) => text.text.len(),
                        _ => 0,
                    };
                    let Some(left) = budget.checked_sub(bytes) else {
                        return Ok(false);
                    };
                    *budget = left;
                }
            }
        }
        Ok(true)
    }

    /// Capture only actual media-bearing occurrences from the same immutable input.
    pub(crate) fn capture_selected(
        previous: Option<&Self>,
        historical: &super::SelectedModelInput,
        complete: &super::SelectedModelInput,
        artifacts: Option<&ArtifactStore>,
        budget: Option<ImageRequestBudget>,
        owner: Option<&dyn UploadProjectionResolver>,
        signal: &CancellationSignal,
    ) -> Result<Self, String> {
        check_cancelled(signal)?;
        Self::capture_media(
            previous,
            historical
                .media_ranks()
                .map(|index| historical.try_shared(index)),
            complete
                .media_ranks()
                .map(|index| complete.try_shared(index)),
            artifacts,
            budget,
            owner,
            signal,
        )
    }
    /// Materializes only the actual media items, preserving their original ranks.
    pub(crate) fn materialize_selected_with_changes(
        &self,
        messages: &mut super::SelectedModelInput,
        manifest: Option<&super::SelectedInputManifest>,
    ) -> Result<Vec<usize>, String> {
        if manifest.is_some_and(|manifest| manifest.len() != messages.len()) {
            return Err("media input manifest length changed".into());
        }
        let mut remaining = UPLOAD_RENDER_BYTES;
        if !self.charge_render(
            messages.media_ranks().rev().map(|i| messages.try_shared(i)),
            &mut remaining,
        )? {
            return Err("upload rendering exceeds byte budget".into());
        }
        let ranks = messages.media_indices();
        if ranks.is_empty() {
            return Ok(Vec::new());
        }
        let mut media: Vec<_> = ranks.iter().map(|index| messages[*index].clone()).collect();
        #[cfg(test)]
        count_copy(&media);
        let changed = self.materialize_indexed(&mut media, manifest, Some(&ranks))?;
        #[cfg(test)]
        if !changed.is_empty() {
            count_projection();
        }
        for index in &changed {
            #[cfg(test)]
            count_item_copy(&media[*index]);
            messages.replace(ranks[*index], media[*index].clone());
        }
        Ok(changed.into_iter().map(|index| ranks[index]).collect())
    }
    pub(crate) fn selected_images_input(
        &self,
        messages: &super::SelectedModelInput,
    ) -> Result<super::images::ResolvedImages, String> {
        let ranks = messages.media_indices();
        self.selected_bindings(ranks.iter().map(|index| &messages[*index]))
    }
    fn selected_bindings<'a, I>(&self, messages: I) -> Result<super::images::ResolvedImages, String>
    where
        I: Clone + IntoIterator<Item = &'a ModelInputMessage>,
        I::IntoIter: DoubleEndedIterator,
    {
        let images = image_ids(messages.clone())
            .into_iter()
            .map(|id| {
                self.images
                    .get(&id)
                    .cloned()
                    .map(|bytes| (id, bytes))
                    .ok_or_else(|| "image is outside frozen media resources".to_owned())
            })
            .collect::<Result<_, _>>()?;
        if let Some(budget) = self.budget {
            budget.validate(messages, &images)?;
        }
        Ok(images)
    }
    pub(crate) fn image_cost_input(&self, messages: &super::SelectedModelInput) -> u64 {
        if self.budget.is_none() {
            return 0;
        }
        image_cost_input(messages, |id| {
            self.images
                .get(id)
                .and_then(super::images::FrozenImage::input_tokens)
        })
    }
    /// Same provider-neutral content and scoped provenance as actual staging.
    #[cfg(test)]
    pub(crate) fn materialize(&self, messages: &mut [ModelInputMessage]) -> Result<(), String> {
        self.materialize_with_changes(messages, None).map(|_| ())
    }

    /// Transform only the actual selected items and retain their native input
    /// provenance. Unchanged message bodies are never copied or compared.
    #[cfg(test)]
    pub(crate) fn materialize_with_changes(
        &self,
        messages: &mut [ModelInputMessage],
        manifest: Option<&super::SelectedInputManifest>,
    ) -> Result<Vec<usize>, String> {
        self.materialize_indexed(messages, manifest, None)
    }
    fn materialize_indexed(
        &self,
        messages: &mut [ModelInputMessage],
        manifest: Option<&super::SelectedInputManifest>,
        ranks: Option<&[usize]>,
    ) -> Result<Vec<usize>, String> {
        if ranks.is_none() && manifest.is_some_and(|manifest| manifest.len() != messages.len()) {
            return Err("media input manifest length changed".into());
        }
        if ranks.is_none() {
            self.validate_render_budget(messages.iter())?;
        }
        let mut changed = BTreeSet::new();
        let mut originals = BTreeMap::new();
        let mut failure = None;
        self.uploads.apply_with_changes(messages, |index, before| {
            changed.insert(index);
            match self.original_source(ranks.map_or(index, |ranks| ranks[index]), before, manifest)
            {
                Ok(Some(source)) => {
                    originals.insert(index, source);
                }
                Ok(None) => {}
                Err(error) => failure = Some(error),
            }
        })?;
        if let Some(error) = failure.take() {
            return Err(error);
        }
        mark_transformed(messages, originals, SemanticTransformation::UploadRendering);
        let mut originals = BTreeMap::new();
        if let Some(budget) = self.budget {
            let selection = budget.select(messages.iter().map(Ok), |id| {
                self.images
                    .get(id)
                    .cloned()
                    .ok_or_else(|| "image is outside frozen media resources".to_owned())
            })?;
            super::images::project_with_changes(messages, selection, |index, before| {
                changed.insert(index);
                match self.original_source(
                    ranks.map_or(index, |ranks| ranks[index]),
                    before,
                    manifest,
                ) {
                    Ok(Some(source)) => {
                        originals.insert(index, source);
                    }
                    Ok(None) => {}
                    Err(error) => failure = Some(error),
                }
            });
        }
        if let Some(error) = failure {
            return Err(error);
        }
        mark_transformed(messages, originals, SemanticTransformation::ImageDowngrade);
        #[cfg(test)]
        WORK.with(|work| {
            let mut current = work.get();
            current.changed_items += changed.len();
            work.set(current);
        });
        Ok(changed.into_iter().collect())
    }

    fn original_source(
        &self,
        index: usize,
        message: &ModelInputMessage,
        manifest: Option<&super::SelectedInputManifest>,
    ) -> Result<Option<super::projected::CanonicalMessageRef>, String> {
        let (Some(conversation), Some(message)) = (&self.conversation, message.as_canonical())
        else {
            return Ok(None);
        };
        if let Some(manifest) = manifest {
            return match manifest.get(index) {
                Some(super::projected::FrozenModelInput::Original(source))
                    if &source.message_id == message.id() =>
                {
                    Ok(Some(source.clone()))
                }
                _ => Err("media input differs from its native Original selection".into()),
            };
        }
        #[cfg(test)]
        WORK.with(|work| {
            let mut current = work.get();
            current.original_hashes += 1;
            work.set(current);
        });
        Ok(Some(super::projected::CanonicalMessageRef::of(
            conversation,
            message,
        )))
    }
    #[cfg(test)]
    pub(crate) fn selected_images(
        &self,
        messages: &[ModelInputMessage],
    ) -> Result<super::images::ResolvedImages, String> {
        self.selected_bindings(messages)
    }
    #[cfg(test)]
    pub(crate) fn image_cost(&self, messages: &[ModelInputMessage]) -> u64 {
        if self.budget.is_none() {
            return 0;
        }
        image_cost(messages, |id| {
            self.images
                .get(id)
                .and_then(super::images::FrozenImage::input_tokens)
        })
    }
}
fn mark_transformed(
    messages: &mut [ModelInputMessage],
    originals: BTreeMap<usize, super::projected::CanonicalMessageRef>,
    transformation: SemanticTransformation,
) {
    #[cfg(test)]
    let mut counted_projection = false;
    for (index, source) in originals {
        if let ModelInputMessage::Canonical(message) = &messages[index] {
            #[cfg(test)]
            {
                if !counted_projection {
                    count_projection();
                    counted_projection = true;
                }
                count_item_copy(&messages[index]);
            }
            messages[index] = ModelInputMessage::Derived(super::projected::DerivedModelMessage {
                message: super::projected::ProjectedMessage::from(message),
                sources: [source].into(),
                checkpoint_sources: [].into(),
                transformations: vec![transformation],
            });
        }
    }
}

#[cfg(test)]
pub(crate) fn image_cost(
    messages: &[ModelInputMessage],
    cost: impl FnMut(&ArtifactId) -> Option<u64>,
) -> u64 {
    image_cost_iter(messages, cost)
}
pub(crate) fn image_cost_input(
    messages: &super::SelectedModelInput,
    cost: impl FnMut(&ArtifactId) -> Option<u64>,
) -> u64 {
    let ranks = messages.media_indices();
    image_cost_iter(ranks.iter().map(|index| &messages[*index]), cost)
}
fn image_cost_iter<'a>(
    messages: impl IntoIterator<Item = &'a ModelInputMessage>,
    mut cost: impl FnMut(&ArtifactId) -> Option<u64>,
) -> u64 {
    messages
        .into_iter()
        .flat_map(super::images::image_ids)
        .fold(0u64, |total, id| {
            total.saturating_add(cost(id).unwrap_or(u64::MAX))
        })
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Work {
    pub reads: usize,
    pub resolutions: usize,
    /// Copy passes over a selected input, rather than the number of items.
    pub projections: usize,
    /// Actual values copied by those passes (including replacement leaves).
    pub copied_items: usize,
    /// Logical serialized source bytes copied, not allocator/RSS measurements.
    pub copied_bytes: usize,
    pub original_hashes: usize,
    pub changed_items: usize,
}
#[cfg(test)]
thread_local! { static WORK: std::cell::Cell<Work> = const { std::cell::Cell::new(Work { reads: 0, resolutions: 0, projections: 0, copied_items: 0, copied_bytes: 0, original_hashes: 0, changed_items: 0 }) }; }
#[cfg(test)]
pub(crate) fn take_work() -> Work {
    WORK.with(|work| work.replace(Work::default()))
}
#[cfg(test)]
pub(crate) fn count_copy(messages: &[ModelInputMessage]) {
    if !messages.is_empty() {
        count_projection();
    }
    for message in messages {
        count_item_copy(message);
    }
}
#[cfg(test)]
fn count_projection() {
    WORK.with(|work| {
        let mut current = work.get();
        current.projections += 1;
        work.set(current);
    });
}
#[cfg(test)]
fn count_item_copy(message: &ModelInputMessage) {
    WORK.with(|work| {
        let mut current = work.get();
        current.copied_items += 1;
        current.copied_bytes += serde_json::to_vec(message).unwrap().len();
        work.set(current);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::durable::{CanonicalStore, ProjectionStore};
    mod selected_tests {
        use super::*;
        include!("media/selected_tests.rs");
    }
    use crate::context::{ContextConfig, ContextEngine, DefaultTokenEstimator, TokenEstimator};
    use crate::durable::SqliteConversationStore;
    use crate::message::{
        content::{ImageReference, TextBlock, UploadedFileRef},
        types::{InboundKind, UserMessageBlock, UserSource},
    };
    use crate::runtime::identity::MessageId;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    fn png() -> Vec<u8> {
        let mut bytes = Vec::new();
        png::Encoder::new(&mut bytes, 1, 1)
            .write_header()
            .unwrap()
            .write_image_data(&[0])
            .unwrap();
        bytes
    }
    fn user(n: usize, content: Vec<UserContentBlock>) -> ModelInputMessage {
        ModelInputMessage::Canonical(MessageBlock::User(UserMessageBlock {
            id: MessageId::new(format!("M{n}")),
            content,
            source: UserSource::Human,
            kind: InboundKind::Message,
            timestamp: None,
        }))
    }
    fn image(id: ArtifactId) -> UserContentBlock {
        UserContentBlock::Image(ImageReference {
            artifact_id: id,
            alt: None,
        })
    }
    #[derive(Debug)]
    struct Uploads {
        calls: Arc<AtomicUsize>,
        signal: Option<CancellationSignal>,
        path: String,
    }
    impl UploadProjectionResolver for Uploads {
        fn resolve(&self, messages: &[ModelInputMessage]) -> Result<UploadProjection, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(signal) = &self.signal {
                signal.cancel();
            }
            let mut seen = BTreeSet::new();
            Ok(UploadProjection {
                files: messages
                    .iter()
                    .filter_map(|m| match m.view() {
                        ModelMessageView::User(c) => Some(c),
                        _ => None,
                    })
                    .flat_map(|c| c.iter())
                    .filter_map(|b| match b {
                        UserContentBlock::UploadedFile(file) if seen.insert(file.clone()) => {
                            Some(super::super::uploads::ResolvedUpload {
                                file: file.clone(),
                                path: Some(self.path.clone()),
                            })
                        }
                        _ => None,
                    })
                    .collect(),
            })
        }
    }
    fn reference() -> UserContentBlock {
        UserContentBlock::UploadedFile(UploadedFileRef {
            batch_id: "batch".into(),
            name: "file&.txt".into(),
        })
    }
    #[test]
    fn large_upload_history_only_admits_the_selected_suffix() {
        let owner = Uploads {
            calls: Arc::new(AtomicUsize::new(0)),
            signal: None,
            path: format!("/{}", "&".repeat(4095)),
        };
        let history: crate::model::SelectedModelInput = (0..4097)
            .map(|n| {
                user(
                    n,
                    vec![UserContentBlock::UploadedFile(UploadedFileRef {
                        batch_id: format!("batch-{n}"),
                        name: "file.txt".into(),
                    })],
                )
            })
            .collect::<Vec<_>>()
            .into();
        let signal = CancellationSignal::new();
        let frozen = MediaSnapshot::capture_selected(
            None,
            &history,
            &history,
            None,
            None,
            Some(&owner),
            &signal,
        )
        .unwrap();
        assert!(frozen.requires_compaction());
        assert!(frozen.uploads.files.len() < history.len());
        let mut full = history.clone();
        assert!(
            frozen
                .materialize_selected_with_changes(&mut full, None)
                .is_err()
        );
        let mut suffix = history.range(4095..4097);
        frozen
            .materialize_selected_with_changes(&mut suffix, None)
            .unwrap();
        for message in &suffix {
            assert!(
                matches!(message.view(), ModelMessageView::User([UserContentBlock::Text(text)]) if text.text.contains(&"&amp;".repeat(4095)))
            );
        }
    }

    #[tokio::test]
    async fn upload_history_compacts_and_reopens_with_only_live_media() {
        use crate::context::{CompactionBudgets, CompactionConstraints, ContextRuntime};
        use crate::scripted_suites::support::context::{FakeContextSummarizer, FakeSummaryStep};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite");
        let id = ConversationId::generate();
        let store = SqliteConversationStore::open(id.clone(), &path).unwrap();
        let history = (0..257)
            .map(|n| {
                let blocks = (0..16)
                    .map(|i| {
                        UserContentBlock::UploadedFile(UploadedFileRef {
                            batch_id: format!("batch-{n}-{i}"),
                            name: "small.txt".into(),
                        })
                    })
                    .collect();
                user(n, blocks).as_canonical().unwrap().clone()
            })
            .collect::<Vec<_>>();
        store.initialize(&history).unwrap();
        let mut state = crate::conversation::ConversationState::from_messages(history).unwrap();
        let engine = || {
            ContextEngine::new(
                ContextConfig {
                    context_window_tokens: 10_000,
                    reserve_tokens: 0,
                    keep_recent_tokens: 0,
                },
                Arc::new(DefaultTokenEstimator),
            )
            .unwrap()
        };
        let mut initial = engine();
        initial.set_upload_resolver(Arc::new(Uploads {
            calls: Arc::default(),
            signal: None,
            path: format!("/{}", "a".repeat(4095)),
        }));
        let context = ContextRuntime::with_scripted_summarizer(
            initial,
            Arc::new(FakeContextSummarizer::new(
                (0..100)
                    .map(|_| FakeSummaryStep::Return("short summary".into()))
                    .collect(),
            )),
            None,
            CompactionBudgets::new(1, 1, 1_000_000),
        );
        let signal = CancellationSignal::new();
        crate::context::compaction::execute_compaction(
            &mut state,
            &context,
            &id,
            &store,
            &[],
            None,
            "",
            &CompactionConstraints::default(),
            &signal,
            crate::context::compaction::CompactionAttribution::default(),
        )
        .await
        .unwrap();
        store
            .append_canonical(user(300, vec![reference()]).as_canonical().unwrap())
            .unwrap();
        drop(store);
        let reopened = SqliteConversationStore::open(id, &path).unwrap();
        let history = reopened.projected_history().unwrap();
        assert_eq!(history.messages.len(), 2);
        let mut next = engine();
        let calls = Arc::new(AtomicUsize::new(0));
        next.set_upload_resolver(Arc::new(Uploads {
            calls: calls.clone(),
            signal: None,
            path: "/live/file.txt".into(),
        }));
        let mut request = history.messages;
        next.prepare_media(&request, &request, &signal)
            .await
            .unwrap();
        let (_, changed) = next
            .materialize_selected_media(&mut request, &history.input_manifest)
            .unwrap();
        assert_eq!(changed, [1]);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(
            matches!(request[1].view(), ModelMessageView::User([UserContentBlock::Text(text)]) if text.text.contains("/live/file.txt"))
        );
    }

    #[test]
    fn distinct_uploads_cross_1024_and_reuse_the_frozen_projection() {
        let owner = Uploads {
            calls: Arc::new(AtomicUsize::new(0)),
            signal: None,
            path: "/session/file.txt".into(),
        };
        let history: Vec<_> = (0..1025)
            .map(|n| {
                user(
                    n,
                    vec![UserContentBlock::UploadedFile(UploadedFileRef {
                        batch_id: format!("batch-{n}"),
                        name: "file.txt".into(),
                    })],
                )
            })
            .collect();
        let signal = CancellationSignal::new();
        let first =
            MediaSnapshot::capture(None, &history, &history, None, None, Some(&owner), &signal)
                .unwrap();
        assert_eq!(first.uploads.files.len(), 1025);
        let suffix = &history[1000..];
        let second =
            MediaSnapshot::capture(Some(&first), suffix, suffix, None, None, None, &signal)
                .unwrap();
        assert_eq!(second.uploads.files.len(), 25);
        assert_eq!(
            owner.calls.load(Ordering::SeqCst),
            1025usize.div_ceil(UPLOAD_PAGE)
        );
    }
    #[tokio::test]
    #[allow(
        clippy::too_many_lines,
        reason = "One controlled suffix oracle covers both image policies and accounting views"
    )]
    async fn frozen_mixed_media_suffix_prices_equal_exact_materialization_with_seventeen_images() {
        let root = tempfile::tempdir().unwrap();
        let artifacts = ArtifactStore::new(ConversationId::generate(), root.path()).unwrap();
        let mut history = Vec::new();
        for n in 0..17 {
            history.push(user(
                n,
                vec![
                    image(artifacts.put_bounded(&png()).unwrap()),
                    reference(),
                    UserContentBlock::Text(TextBlock {
                        text: format!("history {n}"),
                    }),
                ],
            ));
        }
        // Repeated artifact occurrences count independently; primary fixed
        // Context consumes image slots absent from keep-recent accounting.
        let repeated = match history[16].view() {
            ModelMessageView::User(c) => c[0].clone(),
            _ => unreachable!(),
        };
        let fixed = user(100, vec![repeated.clone(), repeated]);
        let mut complete = history.clone();
        complete.push(fixed.clone());
        let calls = Arc::new(AtomicUsize::new(0));
        let owner = Uploads {
            calls: calls.clone(),
            signal: None,
            path: "/session/file&.txt".into(),
        };
        for enabled in [true, false] {
            let budget = if enabled {
                ImageRequestBudget {
                    max_images: 17,
                    ..Default::default()
                }
            } else {
                ImageRequestBudget::TEXT_ONLY
            };
            take_work();
            let snapshot = MediaSnapshot::capture(
                None,
                &history,
                &complete,
                Some(&artifacts),
                Some(budget),
                Some(&owner),
                &CancellationSignal::new(),
            )
            .unwrap();
            let captured = take_work();
            assert_eq!(captured.reads, if enabled { 17 } else { 0 });
            assert_eq!(captured.resolutions, 1);
            let selected = crate::model::SelectedModelInput::from(complete.clone());
            let signal = CancellationSignal::new();
            let mut render = snapshot
                .summary_renderer(&selected, history.len(), None, &signal)
                .unwrap();
            let mut full = complete.clone();
            snapshot.materialize(&mut full).unwrap();
            for (index, expected) in full.iter().take(history.len()).enumerate() {
                let mut source = selected.shared(index);
                render(index, &mut source).unwrap();
                assert_eq!(
                    serde_json::to_value(source.view()).unwrap(),
                    serde_json::to_value(expected.view()).unwrap()
                );
            }
            signal.cancel();
            assert!(render(0, &mut selected.shared(0)).is_err());
            let frozen_calls = calls.load(Ordering::SeqCst);
            let mut previous = u64::MAX;
            for boundary in 0..=history.len() {
                for core in [false, true] {
                    let mut input = history[boundary..].to_vec();
                    if core {
                        input.push(fixed.clone());
                    }
                    let mut oracle = input.clone();
                    owner.resolve(&oracle).unwrap().apply(&mut oracle).unwrap();
                    let images =
                        super::super::images::resolve_and_project(&mut oracle, budget, |id| {
                            artifacts.read_bounded(id).map_err(|e| e.to_string())
                        })
                        .unwrap();
                    let costs: BTreeMap<_, _> = images
                        .iter()
                        .map(|(id, b)| {
                            (
                                id.clone(),
                                super::super::images::measure_png(b).unwrap().input_tokens(),
                            )
                        })
                        .collect();
                    let exact = DefaultTokenEstimator.estimate_input(&oracle, "system", &[])
                        + image_cost(&oracle, |id| costs.get(id).copied());
                    snapshot.materialize(&mut input).unwrap();
                    assert_eq!(
                        serde_json::to_value(
                            input
                                .iter()
                                .map(ModelInputMessage::view)
                                .collect::<Vec<_>>()
                        )
                        .unwrap(),
                        serde_json::to_value(
                            oracle
                                .iter()
                                .map(ModelInputMessage::view)
                                .collect::<Vec<_>>()
                        )
                        .unwrap()
                    );
                    assert_eq!(snapshot.selected_images(&input).unwrap(), images);
                    assert_eq!(
                        DefaultTokenEstimator.estimate_input(&input, "system", &[])
                            + snapshot.image_cost(&input),
                        exact
                    );
                    if core {
                        assert!(exact <= previous);
                        previous = exact;
                    }
                }
            }
            // Every additional resolver call above belongs only to independent
            // test oracle reads, never snapshot materialization.
            assert_eq!(calls.load(Ordering::SeqCst), frozen_calls + 36);
            assert_eq!(take_work().reads, 0);
            let renewed = MediaSnapshot::capture(
                Some(&snapshot),
                &history,
                &complete,
                Some(&artifacts),
                Some(budget),
                Some(&owner),
                &CancellationSignal::new(),
            )
            .unwrap();
            assert_eq!(renewed.images, snapshot.images);
            assert_eq!(take_work().reads, 0);
            assert_eq!(calls.load(Ordering::SeqCst), frozen_calls + 36);
        }
    }
    #[tokio::test]
    #[allow(
        clippy::too_many_lines,
        reason = "One SQLite-backed projection proves provenance and estimator isolation end to end"
    )]
    async fn derived_media_and_arbitrary_estimator_do_not_acquire_a_false_monotone_contract() {
        let root = tempfile::tempdir().unwrap();
        let conversation = ConversationId::generate();
        let artifacts = ArtifactStore::new(conversation.clone(), root.path()).unwrap();
        let original = user(
            1,
            vec![image(artifacts.put_bounded(&png()).unwrap()), reference()],
        );
        let ModelInputMessage::Canonical(source) = original else {
            unreachable!()
        };
        let derived = ModelInputMessage::Derived(crate::model::projected::DerivedModelMessage {
            message: crate::model::projected::ProjectedMessage::from(&source),
            sources: [crate::model::projected::CanonicalMessageRef::of(
                &conversation,
                &source,
            )]
            .into(),
            checkpoint_sources: [].into(),
            transformations: vec![SemanticTransformation::Summary],
        });
        let calls = Arc::new(AtomicUsize::new(0));
        let owner = Arc::new(Uploads {
            calls,
            signal: None,
            path: "/session/file.txt".into(),
        });
        let store = SqliteConversationStore::in_memory(conversation).unwrap();
        store.append_canonical(&source).unwrap();
        let ModelInputMessage::Derived(body) = derived else {
            unreachable!()
        };
        let cut = store.compaction_resource_cut().unwrap();
        let operation = crate::runtime::identity::CompactionOperationId::new("derived-media");
        store
            .commit_projection(crate::durable::projection::ProjectionCommitInput {
                direct: crate::durable::DirectDeclarations::default(),
                code_mode: None,
                prefix_proof: None,
                grant: CancellationSignal::new()
                    .authorize_compaction_commit(operation.clone())
                    .unwrap(),
                operation_id: operation,
                candidate: crate::context::checkpoint::CheckpointCandidate {
                    prefix_coverage: None,
                    checkpoint_id: crate::runtime::identity::CheckpointId::new("derived-media"),
                    expected_head: None,
                    base_frontier: cut.ledger,
                    read_cut: cut,
                    items: vec![crate::context::checkpoint::CheckpointItem {
                        message: crate::context::checkpoint::CheckpointMessage::Derived(Box::new(
                            body,
                        )),
                        call_sources: vec![],
                        result_call: None,
                    }]
                    .try_into()
                    .unwrap(),
                    summary_metadata: None,
                    summary_generation: None,
                },
                owner: store.projection_owner(None).unwrap(),
                tokens_before: crate::runtime::types::TokenMeasurement {
                    input_tokens: 100,
                    source: crate::runtime::types::TokenMeasurementSource::Estimated,
                },
                estimated_tokens_after: 10,
                occupancy: None,
                turn_id: None,
                timestamp: chrono::Utc::now(),
            })
            .unwrap();
        let input = store.projected_history().unwrap().messages;
        let mut engine = ContextEngine::new(
            ContextConfig {
                context_window_tokens: 100_000,
                reserve_tokens: 0,
                keep_recent_tokens: 0,
            },
            Arc::new(DefaultTokenEstimator),
        )
        .unwrap();
        engine.set_image_projection(artifacts.clone(), ImageRequestBudget::default());
        engine.set_upload_resolver(owner.clone());
        engine
            .prepare_media(&input, &input, &CancellationSignal::new())
            .await
            .unwrap();
        assert!(engine.supports_monotone_compaction(&input));
        let mut materialized = input.to_vec();
        let images = engine.materialize_media(&mut materialized).unwrap();
        let ModelInputMessage::Derived(d) = &materialized[0] else {
            panic!("Derived provenance lost")
        };
        assert!(!d.sources.is_empty());
        assert!(
            d.transformations
                .contains(&SemanticTransformation::UploadRendering)
        );
        assert_eq!(images.len(), 1);
        let mut arbitrary = ContextEngine::new(
            *engine.config(),
            Arc::new(crate::context::ClosureTokenEstimator::new(|m, _, _| {
                if m.len() % 2 == 0 { 0 } else { 100 }
            })),
        )
        .unwrap();
        arbitrary.set_image_projection(artifacts, ImageRequestBudget::default());
        arbitrary.set_upload_resolver(owner);
        arbitrary
            .prepare_media(&input, &input, &CancellationSignal::new())
            .await
            .unwrap();
        assert!(!arbitrary.supports_monotone_compaction(&input));
    }
    #[test]
    fn missing_corrupt_unresolved_and_relative_media_fail_before_materialization() {
        let root = tempfile::tempdir().unwrap();
        let artifacts = ArtifactStore::new(ConversationId::generate(), root.path()).unwrap();
        let missing = vec![user(1, vec![image(ArtifactId::new("artifact_999"))])];
        assert!(
            MediaSnapshot::capture(
                None,
                &missing,
                &missing,
                Some(&artifacts),
                Some(ImageRequestBudget::default()),
                None,
                &CancellationSignal::new()
            )
            .is_err()
        );
        let corrupt = vec![user(
            1,
            vec![image(artifacts.put_bounded(b"not a PNG").unwrap())],
        )];
        assert!(
            MediaSnapshot::capture(
                None,
                &corrupt,
                &corrupt,
                Some(&artifacts),
                Some(ImageRequestBudget::default()),
                None,
                &CancellationSignal::new()
            )
            .is_err()
        );
        let input = vec![user(1, vec![reference()])];
        assert!(
            MediaSnapshot::capture(
                None,
                &input,
                &input,
                Some(&artifacts),
                Some(ImageRequestBudget::default()),
                None,
                &CancellationSignal::new()
            )
            .is_err()
        );
        for path in ["relative".into(), "/invalid\0path".into()] {
            let owner = Uploads {
                calls: Arc::default(),
                signal: None,
                path,
            };
            let many = vec![input[0].clone(); 20];
            assert!(
                MediaSnapshot::capture(
                    None,
                    &many,
                    &many,
                    Some(&artifacts),
                    Some(ImageRequestBudget::default()),
                    Some(&owner),
                    &CancellationSignal::new()
                )
                .is_err()
            );
        }
    }
    #[test]
    fn cancellation_at_upload_resolution_prevents_the_first_image_read() {
        let root = tempfile::tempdir().unwrap();
        let artifacts = ArtifactStore::new(ConversationId::generate(), root.path()).unwrap();
        let signal = CancellationSignal::new();
        let input = vec![user(
            1,
            vec![reference(), image(artifacts.put_bounded(&png()).unwrap())],
        )];
        let owner = Uploads {
            calls: Arc::default(),
            signal: Some(signal.clone()),
            path: "/session/file.txt".into(),
        };
        take_work();
        assert_eq!(
            MediaSnapshot::capture(
                None,
                &input,
                &input,
                Some(&artifacts),
                Some(ImageRequestBudget::default()),
                Some(&owner),
                &signal
            )
            .unwrap_err(),
            "media preparation cancelled"
        );
        let work = take_work();
        assert_eq!(work.resolutions, 1);
        assert_eq!(work.reads, 0);
    }
    #[test]
    fn captured_image_bytes_survive_source_change_but_a_new_capture_revalidates() {
        let root = tempfile::tempdir().unwrap();
        let artifacts = ArtifactStore::new(ConversationId::generate(), root.path()).unwrap();
        let bytes = png();
        let id = artifacts.put_bounded(&bytes).unwrap();
        let input = vec![user(1, vec![image(id.clone())])];
        let snapshot = MediaSnapshot::capture(
            None,
            &input,
            &input,
            Some(&artifacts),
            Some(ImageRequestBudget::default()),
            None,
            &CancellationSignal::new(),
        )
        .unwrap();
        std::fs::write(
            artifacts.root().join(format!("{}.bin", id.as_str())),
            b"changed, corrupt resource",
        )
        .unwrap();
        let mut rendered = input.clone();
        snapshot.materialize(&mut rendered).unwrap();
        assert_eq!(
            snapshot.selected_images(&rendered).unwrap()[&id].as_bytes(),
            bytes
        );
        take_work();
        let extended = MediaSnapshot::capture(
            Some(&snapshot),
            &input,
            &input,
            Some(&artifacts),
            Some(ImageRequestBudget::default()),
            None,
            &CancellationSignal::new(),
        )
        .unwrap();
        assert_eq!(extended.images, snapshot.images);
        assert_eq!(take_work().reads, 0);
        assert!(
            MediaSnapshot::capture(
                None,
                &input,
                &input,
                Some(&artifacts),
                Some(ImageRequestBudget::default()),
                None,
                &CancellationSignal::new()
            )
            .is_err()
        );
        let foreign = ArtifactStore::new(ConversationId::generate(), root.path()).unwrap();
        take_work();
        assert_eq!(
            MediaSnapshot::capture(
                Some(&snapshot),
                &input,
                &input,
                Some(&foreign),
                Some(ImageRequestBudget::default()),
                None,
                &CancellationSignal::new()
            )
            .unwrap_err(),
            "media snapshot ownership changed"
        );
        assert_eq!(take_work().reads, 0);
    }
    #[test]
    fn bounded_tool_media_suffix_accounting_matches_exact_projection_and_is_monotone() {
        use crate::context::tokens::{DefaultTokenEstimator, TokenEstimator};
        use crate::message::types::{ContentBlockIndex, ToolCallOccurrenceRef, ToolMessageBlock};
        use crate::runtime::identity::{ToolCallId, ToolId};
        use crate::tools::types::{ToolExecutionStatus, ToolResultContent};
        let root = tempfile::tempdir().unwrap();
        let artifacts = ArtifactStore::new(ConversationId::generate(), root.path()).unwrap();
        let id = artifacts.put_bounded(&png()).unwrap();
        let history: Vec<_> = (0..20)
            .map(|n| {
                let mut result =
                    crate::scripted_suites::support::fake::success_result(&"text".repeat(10_000));
                result
                    .content
                    .push(ToolResultContent::Image(ImageReference {
                        artifact_id: id.clone(),
                        alt: None,
                    }));
                result.status = ToolExecutionStatus::Failed {
                    error: "visible status".into(),
                };
                ModelInputMessage::Canonical(MessageBlock::Tool(ToolMessageBlock {
                    id: MessageId::new(format!("tool-{n}")),
                    tool_call_id: ToolCallId::new(format!("call-{n}")),
                    occurrence: ToolCallOccurrenceRef::new(
                        MessageId::new(format!("assistant-{n}")),
                        ContentBlockIndex::new(0),
                    ),
                    tool_id: ToolId::new("tool"),
                    result: result.into(),
                }))
            })
            .collect();
        for enabled in [true, false] {
            let budget = if enabled {
                ImageRequestBudget {
                    max_images: 17,
                    ..Default::default()
                }
            } else {
                ImageRequestBudget::TEXT_ONLY
            };
            take_work();
            let snapshot = MediaSnapshot::capture(
                None,
                &history,
                &history,
                Some(&artifacts),
                Some(budget),
                None,
                &CancellationSignal::new(),
            )
            .unwrap();
            assert_eq!(take_work().reads, usize::from(enabled));
            let mut previous = u64::MAX;
            for boundary in 0..=history.len() {
                let mut oracle = history[boundary..].to_vec();
                let images = crate::model::images::resolve_and_project(&mut oracle, budget, |id| {
                    artifacts.read_bounded(id).map_err(|e| e.to_string())
                })
                .unwrap();
                let costs: BTreeMap<_, _> = images
                    .iter()
                    .map(|(id, bytes)| {
                        (
                            id.clone(),
                            crate::model::images::measure_png(bytes)
                                .unwrap()
                                .input_tokens(),
                        )
                    })
                    .collect();
                let exact = DefaultTokenEstimator.estimate_input(&oracle, "system", &[])
                    + image_cost(&oracle, |id| costs.get(id).copied());
                let mut actual = history[boundary..].to_vec();
                snapshot.materialize(&mut actual).unwrap();
                assert_eq!(
                    DefaultTokenEstimator.estimate_input(&actual, "system", &[])
                        + snapshot.image_cost(&actual),
                    exact
                );
                assert_eq!(snapshot.selected_images(&actual).unwrap(), images);
                assert!(
                    exact <= previous,
                    "prefix deletion must not increase the complete price"
                );
                previous = exact;
            }
            assert_eq!(take_work().reads, 0, "candidate queries never read media");
        }
    }
}
