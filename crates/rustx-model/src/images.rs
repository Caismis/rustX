//! Provider-neutral image ingestion and immutable, bounded PNG request variants.
//! Durable messages retain artifact references; encoded payloads never enter Trace.
use rustx_identity::ArtifactId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

mod budget;
use budget::Omission;
pub use budget::{ImageRequestBudget, ImageSelection, validate_request_images};
mod source;
pub use source::{MAX_IMAGE_SOURCE_BYTES, PreparedImage, prepare_image};

/// A request variant must fit the one-shot managed image carrier. These guards
/// also apply when restoring snapshots, independently of source admission.
pub const MAX_REQUEST_PNG_BYTES: usize = 256 * 1024;
const MAX_EDGE: u32 = 4096;
const MAX_PIXELS: u64 = 4_194_304;
const MAX_DECODE: usize = 16 * 1024 * 1024;
const MAX_DECODER_INTERNAL: usize = 32 * 1024 * 1024;

/// Request image owners keyed by the canonical managed artifact identity.
pub type ResolvedImages = BTreeMap<ArtifactId, FrozenImage>;

/// Bind each artifact to the exact provider PNG without hashing its decimal JSON on every retry.
#[must_use]
pub fn image_digests(images: &ResolvedImages) -> BTreeMap<&ArtifactId, &str> {
    images
        .iter()
        .map(|(id, image)| (id, image.snapshot_encoding().0))
        .collect()
}

/// Immutable encoded PNG bytes and their owner-scoped validation result.
/// Historical reads restore bytes without restoring any in-memory proof.
#[derive(Debug, Clone)]
pub struct FrozenImage(Arc<ImageBytes>);

#[derive(Debug)]
struct ImageBytes {
    bytes: Vec<u8>,
    measurement: OnceLock<Result<ImageMeasurement, String>>,
    snapshot_encoding: OnceLock<(String, usize)>,
}

/// Existing image bindings must keep their owner. A new key cannot resolve an
/// image in the preceding input that previously had no binding.
#[must_use]
pub fn preserves_frozen_bindings(
    previous: &ResolvedImages,
    current: &ResolvedImages,
    preceding: Option<&super::selected_input::InputNode>,
) -> bool {
    use super::projected::ModelMessageView;
    use rustx_transcript::message::types::AssistantContentBlock;
    use rustx_transcript::message::types::UserContentBlock;
    use rustx_transcript::tools::types::ToolResultContent;

    if !previous.iter().all(|(id, image)| {
        current
            .get(id)
            .is_some_and(|other| image.shares_owner(other))
    }) {
        return false;
    }
    if current.len() == previous.len() {
        return true;
    }
    let unchanged = |id: &ArtifactId| previous.contains_key(id) || !current.contains_key(id);
    preceding.is_none_or(|root| {
        root.cached_metrics_confirm_all_media(&|message| {
            match message.view() {
        ModelMessageView::User(content) => content.iter().all(|block| {
            !matches!(block, UserContentBlock::Image(image) if !unchanged(&image.artifact_id))
        }),
        ModelMessageView::Assistant(content) => content.iter().all(|block| {
            !matches!(block, AssistantContentBlock::Image(image) if !unchanged(&image.artifact_id))
        }),
        ModelMessageView::Tool(_, result) => result.content.iter().all(|block| {
            !matches!(block, ToolResultContent::Image(image) if !unchanged(&image.artifact_id))
        }),
        ModelMessageView::RequestOnly(_) => true,
    }
        })
    })
}

impl FrozenImage {
    /// Freeze just the provider representation of a managed image. The artifact
    /// owner retains the source. Restored snapshots never repeat conversion.
    /// # Errors
    /// Rejects unsupported, corrupt, animated or oversized sources.
    pub fn new(bytes: Vec<u8>) -> Result<Self, String> {
        Ok(prepare_image(bytes, None)?.image)
    }

    /// Restore the exact provider PNG without converting it again.
    /// # Errors
    /// Rejects invalid or oversized frozen PNGs.
    pub fn from_png(bytes: Vec<u8>) -> Result<Self, String> {
        let measurement = measure_png(&bytes)?;
        Ok(Self(Arc::new(ImageBytes {
            bytes,
            snapshot_encoding: OnceLock::new(),
            measurement: OnceLock::from(Ok(measurement)),
        })))
    }

    #[must_use]
    pub fn shares_owner(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// The exact frozen bytes, including for historical serialization.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0.bytes
    }

    /// SHA-256 of the exact PNG and its flat snapshot JSON byte count.
    /// Retries share this calculation with the immutable image owner.
    #[must_use]
    pub fn snapshot_encoding(&self) -> (&str, usize) {
        use sha2::{Digest, Sha256};

        let (digest, size) = self.0.snapshot_encoding.get_or_init(|| {
            let digest = format!("{:x}", Sha256::digest(self.as_bytes()));
            // Each decimal byte has a separator, plus the closing bracket.
            let size = 1 + self
                .iter()
                .map(|&b| 2 + usize::from(b >= 10) + usize::from(b >= 100))
                .sum::<usize>();
            (digest, size)
        });
        (digest, *size)
    }

    /// Validates restored bytes on first semantic use. A fresh capture and
    /// every clone of the same owner use the one existing proof.
    /// # Errors
    /// Rejects invalid restored image bytes before budgeting or transport.
    pub fn measurement(&self) -> Result<ImageMeasurement, String> {
        self.0
            .measurement
            .get_or_init(|| measure_png(self.as_bytes()))
            .clone()
    }

    pub fn input_tokens(&self) -> Option<u64> {
        self.measurement().ok().map(ImageMeasurement::input_tokens)
    }
}

impl std::ops::Deref for FrozenImage {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.as_bytes()
    }
}

impl PartialEq for FrozenImage {
    fn eq(&self, other: &Self) -> bool {
        self.shares_owner(other) || self.as_bytes() == other.as_bytes()
    }
}
impl Eq for FrozenImage {}

impl Serialize for FrozenImage {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.bytes.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for FrozenImage {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self(Arc::new(ImageBytes {
            bytes: Vec::deserialize(deserializer)?,
            snapshot_encoding: OnceLock::new(),
            measurement: OnceLock::new(),
        })))
    }
}

#[cfg(any(test, feature = "test-fixtures"))]
thread_local! {
    static DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(any(test, feature = "test-fixtures"))]
pub fn take_decodes() -> usize {
    DECODES.with(|count| count.replace(0))
}

/// Validate a complete static PNG snapshot without unbounded decoding.
/// # Errors
/// Rejects unsupported, corrupt, animated, or oversized images.
pub fn validate_png(bytes: &[u8]) -> Result<(), String> {
    measure_png(bytes).map(|_| ())
}

/// Immutable provider-neutral measurement of a validated static PNG.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageMeasurement {
    pub width: u32,
    pub height: u32,
}
impl ImageMeasurement {
    fn fits_request(self) -> bool {
        self.width <= MAX_EDGE
            && self.height <= MAX_EDGE
            && u64::from(self.width) * u64::from(self.height) <= MAX_PIXELS
    }

    /// Conservative runtime fit charge, not provider billing.
    #[must_use]
    pub fn input_tokens(self) -> u64 {
        1024 + (u64::from(self.width) * u64::from(self.height)).div_ceil(256)
    }
}

/// Validate before deriving immutable dimensions.
/// # Errors
/// Rejects the same unsupported/corrupt/oversized inputs as `validate_png`.
pub fn measure_png(bytes: &[u8]) -> Result<ImageMeasurement, String> {
    if bytes.len() > MAX_REQUEST_PNG_BYTES {
        return Err("image exceeds the 256 KiB byte limit".into());
    }
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(
            "image bytes are not PNG (extension/content mismatch or unsupported format)".into(),
        );
    }
    let mut decoder = png::Decoder::new_with_limits(
        std::io::Cursor::new(bytes),
        png::Limits {
            bytes: MAX_DECODER_INTERNAL,
        },
    );
    let header = decoder
        .read_header_info()
        .map_err(|_| "invalid or truncated PNG header")?;
    let measurement = ImageMeasurement {
        width: header.width,
        height: header.height,
    };
    if !measurement.fits_request() {
        return Err("image exceeds dimension or pixel limits".into());
    }
    let mut reader = decoder
        .read_info()
        .map_err(|_| "invalid or truncated PNG metadata")?;
    if reader.info().animation_control.is_some() {
        return Err("animated PNG is unsupported".into());
    }
    let len = reader
        .output_buffer_size()
        .filter(|size| *size <= MAX_DECODE)
        .ok_or("image exceeds decoded allocation limit")?;
    #[cfg(any(test, feature = "test-fixtures"))]
    DECODES.with(|count| count.set(count.get() + 1));
    let mut pixels = vec![0; len];
    reader
        .next_frame(&mut pixels)
        .map_err(|_| "invalid or truncated PNG image")?;
    reader
        .finish()
        .map_err(|_| "invalid or truncated PNG end")?;
    Ok(measurement)
}

/// Project image-bearing history for a text-only request without changing its Ledger.
pub fn omit_images(messages: &mut [crate::input::ModelInputMessage]) {
    project_with_changes(messages, ImageSelection::TEXT_ONLY, |_, _| {});
}

/// Apply a measured occurrence suffix without changing canonical history.
/// Report the exact downgraded messages before mutating their request copies.
pub fn project_with_changes(
    messages: &mut [crate::input::ModelInputMessage],
    selection: ImageSelection,
    mut changed: impl FnMut(usize, &crate::input::ModelInputMessage),
) {
    use rustx_transcript::message::content::TextBlock;
    use rustx_transcript::message::types::{AssistantContentBlock, MessageBlock, UserContentBlock};
    use rustx_transcript::tools::types::ToolResultContent;
    let text = || TextBlock {
        text: omission_text(selection.reason),
    };
    let image_input = selection.reason != Omission::Unsupported;
    let mut remaining = selection.keep;
    for (index, message) in messages.iter_mut().enumerate().rev() {
        let (count, requires_projection) =
            image_projection_requirement(message, image_input, remaining);
        if !requires_projection {
            remaining -= count;
            continue;
        }
        changed(index, message);
        let Some(message) = (match message {
            crate::input::ModelInputMessage::Canonical(message) => Some(message),
            crate::input::ModelInputMessage::RequestOnly(_) => None,
            crate::input::ModelInputMessage::Derived(derived) => {
                project_derived_images(&mut derived.message, selection.reason, &mut remaining);
                if !derived
                    .transformations
                    .contains(&crate::projected::SemanticTransformation::ImageDowngrade)
                {
                    derived
                        .transformations
                        .push(crate::projected::SemanticTransformation::ImageDowngrade);
                }
                None
            }
        }) else {
            continue;
        };
        match message {
            MessageBlock::Tool(tool) => {
                for block in Arc::make_mut(&mut tool.result).content.iter_mut().rev() {
                    if let ToolResultContent::Image(_) = block {
                        if remaining > 0 {
                            remaining -= 1;
                        } else {
                            *block = ToolResultContent::Text(text());
                        }
                    }
                }
            }
            MessageBlock::User(user) => {
                for block in user.content.iter_mut().rev() {
                    if let UserContentBlock::Image(_) = block {
                        if remaining > 0 {
                            remaining -= 1;
                        } else {
                            *block = UserContentBlock::Text(text());
                        }
                    }
                }
            }
            MessageBlock::Assistant(assistant) => {
                for block in &mut assistant.content {
                    if let AssistantContentBlock::Image(_) = block
                        && !image_input
                    {
                        *block = AssistantContentBlock::Text(text());
                    }
                }
            }
        }
    }
}

fn image_projection_requirement(
    message: &crate::input::ModelInputMessage,
    enabled: bool,
    remaining: usize,
) -> (usize, bool) {
    use crate::projected::ModelMessageView;
    use rustx_transcript::message::types::{AssistantContentBlock, UserContentBlock};
    use rustx_transcript::tools::types::ToolResultContent;
    let count = match message.view() {
        ModelMessageView::User(content) => content
            .iter()
            .filter(|block| matches!(block, UserContentBlock::Image(_)))
            .take(remaining + 1)
            .count(),
        ModelMessageView::Tool(_, result) => result
            .content
            .iter()
            .filter(|block| matches!(block, ToolResultContent::Image(_)))
            .take(remaining + 1)
            .count(),
        ModelMessageView::Assistant(content) => {
            return (
                0,
                !enabled
                    && content
                        .iter()
                        .any(|block| matches!(block, AssistantContentBlock::Image(_))),
            );
        }
        ModelMessageView::RequestOnly(_) => 0,
    };
    (count, count > remaining)
}

fn project_derived_images(
    message: &mut crate::projected::ProjectedMessage,
    reason: Omission,
    remaining: &mut usize,
) {
    use crate::projected::ProjectedMessage;
    use rustx_transcript::message::content::TextBlock;
    use rustx_transcript::message::types::{AssistantContentBlock, UserContentBlock};
    use rustx_transcript::tools::types::ToolResultContent;
    let text = || TextBlock {
        text: omission_text(reason),
    };
    match message {
        ProjectedMessage::User { content, .. } => {
            for block in content.iter_mut().rev() {
                if let UserContentBlock::Image(_) = block {
                    if *remaining > 0 {
                        *remaining -= 1;
                    } else {
                        *block = UserContentBlock::Text(text());
                    }
                }
            }
        }
        ProjectedMessage::Tool { result, .. } => {
            for block in result.content.iter_mut().rev() {
                if let ToolResultContent::Image(_) = block {
                    if *remaining > 0 {
                        *remaining -= 1;
                    } else {
                        *block = ToolResultContent::Text(text());
                    }
                }
            }
        }
        ProjectedMessage::Assistant { content } => {
            for block in content {
                if let AssistantContentBlock::Image(_) = block
                    && reason == Omission::Unsupported
                {
                    *block = AssistantContentBlock::Text(text());
                }
            }
        }
    }
}

/// User and Tool image occurrences in provider order, including duplicates.
pub fn image_ids(
    message: &super::input::ModelInputMessage,
) -> impl DoubleEndedIterator<Item = &ArtifactId> {
    use crate::projected::ModelMessageView;
    use rustx_transcript::message::types::UserContentBlock;
    use rustx_transcript::tools::types::ToolResultContent;
    let (user, tool): (&[UserContentBlock], &[ToolResultContent]) = match message.view() {
        ModelMessageView::User(content) => (content, &[]),
        ModelMessageView::Tool(_, result) => (&[], &result.content),
        _ => (&[], &[]),
    };
    user.iter()
        .filter_map(|block| match block {
            UserContentBlock::Image(image) => Some(&image.artifact_id),
            _ => None,
        })
        .chain(tool.iter().filter_map(|block| match block {
            ToolResultContent::Image(image) => Some(&image.artifact_id),
            _ => None,
        }))
}

pub fn image_count<'a>(
    messages: impl IntoIterator<Item = &'a super::input::ModelInputMessage>,
) -> usize {
    messages.into_iter().flat_map(image_ids).count()
}

/// Resolve and project one view, retaining only the selected bindings.
/// # Errors
/// Missing or invalid candidates fail before transport.
pub fn resolve_and_project(
    messages: &mut [super::input::ModelInputMessage],
    budget: ImageRequestBudget,
    mut read: impl FnMut(&ArtifactId) -> Result<Vec<u8>, String>,
) -> Result<ResolvedImages, String> {
    let mut images = ResolvedImages::new();
    let selection = budget.select(messages.iter().map(Ok), |id| {
        if let Some(image) = images.get(id) {
            return Ok(image.clone());
        }
        let image = FrozenImage::new(read(id)?)?;
        images.insert(id.clone(), image.clone());
        Ok(image)
    })?;
    project_with_changes(messages, selection, |_, _| {});
    let used: std::collections::BTreeSet<_> = messages.iter().flat_map(image_ids).collect();
    images.retain(|id, _| used.contains(id));
    Ok(images)
}

fn omission_text(reason: Omission) -> String {
    format!("[image omitted from this request: {}]", reason.label())
}

pub(crate) fn is_omission_text(text: &str) -> bool {
    Omission::ALL
        .into_iter()
        .any(|reason| text == omission_text(reason))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let encoder = png::Encoder::new(&mut bytes, width, height);
            let mut writer = encoder.write_header().unwrap();
            writer
                .write_image_data(&vec![0; width as usize * height as usize])
                .unwrap();
        }
        bytes
    }
    #[test]
    fn frozen_owner_reuses_validation_and_restores_only_encoded_bytes() {
        let bytes = png(2, 3);
        let json = serde_json::to_vec(&bytes).unwrap();
        let allocation = bytes.as_ptr();
        take_decodes();
        let captured = FrozenImage::new(bytes).unwrap();
        let peer = captured.clone();
        assert_eq!(captured.as_ptr(), allocation);
        assert_eq!(peer.as_ptr(), allocation);
        assert_eq!(captured.input_tokens(), peer.input_tokens());
        assert_eq!(take_decodes(), 1);
        assert_eq!(serde_json::to_vec(&peer).unwrap(), json);

        let restored: FrozenImage = serde_json::from_slice(&json).unwrap();
        assert_eq!(restored, peer);
        assert_eq!(take_decodes(), 0);
        assert_eq!(
            restored.measurement().unwrap(),
            ImageMeasurement {
                width: 2,
                height: 3
            }
        );
        assert_eq!(restored.clone().input_tokens(), peer.input_tokens());
        assert_eq!(take_decodes(), 1);
        let restored_bad: FrozenImage = serde_json::from_str("[1,2,3]").unwrap();
        assert!(restored_bad.measurement().is_err());

        let owner = Arc::downgrade(&captured.0);
        drop(captured);
        assert_eq!(owner.strong_count(), 1);
        drop(peer);
        assert_eq!(owner.strong_count(), 0);
    }

    #[test]
    fn validates_complete_snapshot_and_rejects_corruption_truncation_and_limits() {
        let valid = png(1, 1);
        validate_png(&valid).unwrap();
        for end in 0..valid.len() {
            assert!(validate_png(&valid[..end]).is_err(), "truncated at {end}");
        }
        let mut corrupt = valid.clone();
        corrupt[45] ^= 1;
        assert!(validate_png(&corrupt).is_err());
        assert!(validate_png(b"GIF89a").is_err());
        assert!(
            validate_png(&vec![0; 256 * 1024 + 1])
                .unwrap_err()
                .contains("byte limit")
        );
        assert!(
            validate_png(&png(4097, 1))
                .unwrap_err()
                .contains("dimension")
        );
        assert!(
            validate_png(&png(2049, 2048))
                .unwrap_err()
                .contains("pixel")
        );
    }
    #[test]
    fn rejects_decoded_allocation_before_creating_output_buffer() {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 2048, 2048);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Sixteen);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&vec![0; 2048 * 2048 * 8]).unwrap();
        }
        assert!(bytes.len() < 256 * 1024);
        assert!(
            validate_png(&bytes)
                .unwrap_err()
                .contains("decoded allocation")
        );
    }
    #[test]
    fn rejects_animation() {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
            encoder.set_animated(1, 0).unwrap();
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[0]).unwrap();
        }
        assert!(validate_png(&bytes).unwrap_err().contains("animated"));
    }
}
