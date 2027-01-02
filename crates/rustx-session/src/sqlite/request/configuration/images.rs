use super::{Connection, StoreError, Transaction, invalid, storage};
use crate::sqlite::statements::FixedStatements;
use rusqlite::{OptionalExtension, params};
use rustx_identity::ArtifactId;
use rustx_model::images::{FrozenImage, MAX_REQUEST_PNG_BYTES, ResolvedImages};
use serde::Serialize;
use std::collections::BTreeMap;

pub(super) type ImageDigests = BTreeMap<ArtifactId, String>;
pub(super) type Images = BTreeMap<ArtifactId, Image>;

#[derive(Serialize)]
#[serde(transparent)]
pub(super) struct Image {
    digest: String,
    #[serde(skip)]
    png: FrozenImage,
    #[serde(skip)]
    json_bytes: usize,
}

impl Image {
    pub(super) fn capture(png: &FrozenImage) -> Result<Self, StoreError> {
        png.measurement().map_err(|error| invalid(&error))?;
        let (digest, json_bytes) = png.snapshot_encoding();
        Ok(Self {
            digest: digest.to_owned(),
            png: png.clone(),
            json_bytes,
        })
    }

    pub(super) fn overhead(&self) -> usize {
        self.json_bytes - 66 // Replace a quoted 64-character digest with the original array.
    }

    pub(super) fn persist(&self, transaction: &Transaction<'_>) -> Result<(), StoreError> {
        let inserted = transaction.execute_cached(
            "INSERT INTO request_images(digest,png,json_bytes) VALUES(?1,?2,?3) ON CONFLICT(digest) DO NOTHING",
            params![self.digest, self.png.as_bytes(), self.json_bytes],
        )
        .map_err(|error| storage(error.to_string()))?;
        if inserted == 0 && !self.matches(transaction)? {
            return Err(invalid("referenced image does not match its stored bytes"));
        }
        Ok(())
    }

    pub(super) fn matches(&self, connection: &Connection) -> Result<bool, StoreError> {
        connection.query_row_cached(
            "SELECT EXISTS(SELECT 1 FROM request_images WHERE digest=?1 AND png=?2 AND json_bytes=?3)",
            params![self.digest, self.png.as_bytes(), self.json_bytes], |row| row.get(0),
        )
        .map_err(|error| storage(error.to_string()))
    }
}

pub(super) fn restore(
    connection: &Connection,
    digests: ImageDigests,
    output: &mut ResolvedImages,
    mut remaining: usize,
) -> Result<Images, StoreError> {
    let mut images = Images::new();
    for (id, digest) in digests {
        let (bytes, size): (Option<Vec<u8>>, usize) = connection.query_row_cached(
            "SELECT CASE WHEN length(png)<=?2 AND json_bytes<=?3 THEN png END, json_bytes FROM request_images WHERE digest=?1",
            params![digest, MAX_REQUEST_PNG_BYTES, remaining + 66],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional().map_err(|error| storage(error.to_string()))?
        .ok_or_else(|| invalid("frozen request image is unavailable"))?;
        let bytes = bytes.ok_or_else(|| {
            crate::context_resources::bound(
                "historical frozen request exceeds materialization bound",
            )
        })?;
        let png = FrozenImage::from_png(bytes).map_err(|error| invalid(&error))?;
        let image = Image::capture(&png)?;
        if image.digest != digest || size != image.json_bytes {
            return Err(invalid("frozen request image integrity mismatch"));
        }
        remaining -= image.overhead();
        output.insert(id.clone(), png);
        images.insert(id, image);
    }
    Ok(images)
}
