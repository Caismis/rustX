use super::{FrozenImage, ImageMeasurement, ResolvedImages, image_ids};
use crate::model::{input::ModelInputMessage, types::ModelRequest};
use rustx_identity::ArtifactId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ImageRequestBudget {
    pub max_images: usize,
    pub max_base64_bytes: usize,
    pub max_pixels: u64,
    pub max_tokens: u64,
}

#[cfg(verus_only)]
use vstd::prelude::*;

#[cfg(verus_only)]
verus! {
    #[verifier::external_type_specification]
    pub struct VImageRequestBudget(ImageRequestBudget);
}

impl Default for ImageRequestBudget {
    fn default() -> Self {
        Self {
            max_images: 50,
            max_base64_bytes: 20 * 1024 * 1024,
            max_pixels: 64 * 1024 * 1024,
            max_tokens: 320 * 1024,
        }
    }
}

impl ImageRequestBudget {
    pub const TEXT_ONLY: Self = Self {
        max_images: 0,
        max_base64_bytes: 0,
        max_pixels: 0,
        max_tokens: 0,
    };

    #[must_use]
    #[cfg_attr(verus_only, verus_spec(r => ensures
        r.max_images == (if self.max_images <= other.max_images { self.max_images } else { other.max_images }),
        r.max_base64_bytes == (if self.max_base64_bytes <= other.max_base64_bytes { self.max_base64_bytes } else { other.max_base64_bytes }),
        r.max_pixels == (if self.max_pixels <= other.max_pixels { self.max_pixels } else { other.max_pixels }),
        r.max_tokens == (if self.max_tokens <= other.max_tokens { self.max_tokens } else { other.max_tokens }),
    ))]
    pub fn intersect(self, other: Self) -> Self {
        Self {
            max_images: self.max_images.min(other.max_images),
            max_base64_bytes: self.max_base64_bytes.min(other.max_base64_bytes),
            max_pixels: self.max_pixels.min(other.max_pixels),
            max_tokens: self.max_tokens.min(other.max_tokens),
        }
    }

    #[cfg_attr(verus_only, verus_spec(r =>
        requires self.max_images > 0, bytes <= self.max_base64_bytes, pixels <= self.max_pixels, tokens <= self.max_tokens,
        ensures r.max_images + 1 == self.max_images,
            r.max_base64_bytes + bytes == self.max_base64_bytes,
            r.max_pixels + pixels == self.max_pixels,
            r.max_tokens + tokens == self.max_tokens,
    ))]
    fn debit(self, bytes: usize, pixels: u64, tokens: u64) -> Self {
        Self {
            max_images: self.max_images - 1,
            max_base64_bytes: self.max_base64_bytes - bytes,
            max_pixels: self.max_pixels - pixels,
            max_tokens: self.max_tokens - tokens,
        }
    }

    /// Visit a contiguous newest suffix. Once an occurrence cannot fit, no
    /// older occurrence can displace it. Prefix removal therefore never needs
    /// a previously unread artifact, even for repeated identities.
    /// # Errors
    /// A missing or invalid candidate fails admission before transport.
    pub fn select<I, M>(
        mut self,
        messages: I,
        mut lookup: impl FnMut(&ArtifactId) -> Result<FrozenImage, String>,
    ) -> Result<ImageSelection, String>
    where
        I: IntoIterator<Item = std::io::Result<M>>,
        M: std::ops::Deref<Target = ModelInputMessage>,
        I::IntoIter: DoubleEndedIterator,
    {
        if self == Self::TEXT_ONLY {
            return Ok(ImageSelection::TEXT_ONLY);
        }
        let minimum_tokens = ImageMeasurement {
            width: 1,
            height: 1,
        }
        .input_tokens();
        let mut selected = ImageSelection {
            keep: 0,
            reason: Omission::Count,
        };
        for message in messages.into_iter().rev() {
            let message = message.map_err(|e| e.to_string())?;
            for id in image_ids(&message).rev() {
                let reason = if self.max_images == 0 {
                    Omission::Count
                } else if self.max_tokens < minimum_tokens {
                    Omission::Tokens
                } else if self.max_pixels == 0 {
                    Omission::Pixels
                } else if self.max_base64_bytes == 0 {
                    Omission::Bytes
                } else {
                    let image = lookup(id)?;
                    let size = image.measurement()?;
                    let bytes = image.len().div_ceil(3) * 4;
                    let pixels = u64::from(size.width) * u64::from(size.height);
                    let tokens = size.input_tokens();
                    if bytes > self.max_base64_bytes {
                        Omission::Bytes
                    } else if pixels > self.max_pixels {
                        Omission::Pixels
                    } else if tokens > self.max_tokens {
                        Omission::Tokens
                    } else {
                        self = self.debit(bytes, pixels, tokens);
                        selected.keep += 1;
                        continue;
                    }
                };
                selected.reason = reason;
                return Ok(selected);
            }
        }
        Ok(selected)
    }

    /// Validate actual transport occurrences and their exact set of owners.
    /// # Errors
    /// Rejects unresolved, extraneous, invalid or over-budget image bindings.
    pub fn validate<'a, I>(self, messages: I, images: &ResolvedImages) -> Result<(), String>
    where
        I: IntoIterator<Item = &'a ModelInputMessage> + Clone,
        I::IntoIter: DoubleEndedIterator,
    {
        let mut used = BTreeSet::new();
        let selection = self.select(messages.clone().into_iter().map(Ok), |id| {
            used.insert(id.clone());
            images
                .get(id)
                .cloned()
                .ok_or_else(|| "unresolved image artifact".into())
        })?;
        if selection.keep != super::image_count(messages) {
            return Err(format!(
                "request exceeds image route budget ({})",
                selection.reason.label()
            ));
        }
        if used.len() != images.len() {
            return Err("unreferenced image in request".into());
        }
        Ok(())
    }
}

/// # Errors
/// Applies the same frozen policy at adapter admission and durable capture.
pub fn validate_request_images(request: &ModelRequest) -> Result<(), String> {
    let ranks = request.messages.media_indices();
    request
        .invocation
        .capabilities
        .request_image_budget()
        .validate(
            ranks.iter().map(|index| &request.messages[*index]),
            &request.images,
        )
}

#[derive(Debug, Clone, Copy)]
pub struct ImageSelection {
    pub(super) keep: usize,
    pub(super) reason: Omission,
}
impl ImageSelection {
    /// Restrict the newest suffix to a page with `newer` subsequent images.
    #[must_use]
    pub fn before(self, newer: usize) -> Self {
        Self {
            keep: self.keep.saturating_sub(newer),
            ..self
        }
    }

    pub(super) const TEXT_ONLY: Self = Self {
        keep: 0,
        reason: Omission::Unsupported,
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Omission {
    Unsupported,
    Count,
    Bytes,
    Pixels,
    Tokens,
}
impl Omission {
    pub(super) const ALL: [Self; 5] = [
        Self::Unsupported,
        Self::Count,
        Self::Bytes,
        Self::Pixels,
        Self::Tokens,
    ];
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Unsupported => "route does not support image input",
            Self::Count => "image count budget",
            Self::Bytes => "image base64 byte budget",
            Self::Pixels => "image pixel budget",
            Self::Tokens => "image token budget",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ImageRequestBudget;
    use proptest::prelude::*;

    fn budget() -> impl Strategy<Value = ImageRequestBudget> {
        (any::<usize>(), any::<usize>(), any::<u64>(), any::<u64>()).prop_map(
            |(max_images, max_base64_bytes, max_pixels, max_tokens)| ImageRequestBudget {
                max_images,
                max_base64_bytes,
                max_pixels,
                max_tokens,
            },
        )
    }

    proptest! {
        #[test]
        fn intersection_takes_each_tighter_limit(left in budget(), right in budget()) {
            let actual = left.intersect(right);
            prop_assert_eq!(actual, right.intersect(left));
            prop_assert_eq!(actual.max_images, left.max_images.min(right.max_images));
            prop_assert_eq!(actual.max_base64_bytes, left.max_base64_bytes.min(right.max_base64_bytes));
            prop_assert_eq!(actual.max_pixels, left.max_pixels.min(right.max_pixels));
            prop_assert_eq!(actual.max_tokens, left.max_tokens.min(right.max_tokens));
            prop_assert_eq!(actual.intersect(ImageRequestBudget::TEXT_ONLY), ImageRequestBudget::TEXT_ONLY);
        }
    }
}
