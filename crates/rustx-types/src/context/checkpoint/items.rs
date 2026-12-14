//! Retain the leading summary and a small prefix. Each reader opens an independent
//! cursor on the immutable suffix, including during fork remapping and replay.
use super::{CheckpointError, CheckpointItem};
use serde::{Deserialize, Serialize, de, ser::SerializeSeq};
use std::{borrow::Cow, io::BufReader, sync::Arc};
use tempfile::NamedTempFile;

const INLINE: usize = 8;

#[derive(Clone, Debug, Default)]
pub struct CheckpointItems {
    prefix: Vec<CheckpointItem>,
    suffix: Option<Arc<NamedTempFile>>,
    len: usize,
}

impl CheckpointItems {
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    pub fn first(&self) -> Option<&CheckpointItem> {
        self.prefix.first()
    }
    pub fn first_mut(&mut self) -> Option<&mut CheckpointItem> {
        self.prefix.first_mut()
    }

    /// # Errors
    /// Fails if a suffix has already been shared or cannot be written.
    pub fn push(&mut self, item: CheckpointItem) -> Result<(), CheckpointError> {
        if self.len < INLINE {
            self.prefix.push(item);
        } else {
            if self.suffix.is_none() {
                self.suffix =
                    Some(Arc::new(NamedTempFile::new().map_err(|_| {
                        CheckpointError::Capacity("cannot spool checkpoint items")
                    })?));
            }
            let file = self
                .suffix
                .as_mut()
                .and_then(Arc::get_mut)
                .ok_or(CheckpointError::Capacity("shared checkpoint suffix"))?;
            let mut writer = std::io::BufWriter::new(file);
            serde_json::to_writer(&mut writer, &item)
                .map_err(|_| CheckpointError::Capacity("cannot encode checkpoint item"))?;
            std::io::Write::flush(&mut writer)
                .map_err(|_| CheckpointError::Capacity("cannot write checkpoint item"))?;
        }
        self.len += 1;
        Ok(())
    }

    pub fn iter(&self) -> impl Iterator<Item = Result<Cow<'_, CheckpointItem>, CheckpointError>> {
        let mut reader = self
            .suffix
            .as_ref()
            .and_then(|file| file.reopen().ok())
            .map(|file| {
                serde_json::Deserializer::from_reader(BufReader::new(file))
                    .into_iter::<CheckpointItem>()
            });
        self.prefix
            .iter()
            .map(|item| Ok(Cow::Borrowed(item)))
            .chain((self.prefix.len()..self.len).map(move |_| {
                reader
                    .as_mut()
                    .and_then(Iterator::next)
                    .and_then(Result::ok)
                    .map(Cow::Owned)
                    .ok_or(CheckpointError::Capacity(
                        "cannot read frozen checkpoint item",
                    ))
            }))
    }

    /// # Errors
    /// Leaves this stream unchanged on any read, transform or write failure.
    pub fn remap<E>(
        &mut self,
        mut transform: impl FnMut(&mut CheckpointItem) -> Result<(), E>,
        map: impl Fn(CheckpointError) -> E,
    ) -> Result<(), E> {
        let mut next = Self::default();
        for item in self.iter() {
            let mut item = item.map_err(&map)?.into_owned();
            transform(&mut item)?;
            next.push(item).map_err(&map)?;
        }
        *self = next;
        Ok(())
    }
}

impl PartialEq for CheckpointItems {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len
            && self
                .iter()
                .zip(other.iter())
                .all(|pair| matches!(pair,(Ok(a),Ok(b)) if a == b))
    }
}

impl Serialize for CheckpointItems {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.len))?;
        for item in self.iter() {
            seq.serialize_element(&item.map_err(serde::ser::Error::custom)?)?;
        }
        seq.end()
    }
}

impl<'de> Deserialize<'de> for CheckpointItems {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Items;
        impl<'de> de::Visitor<'de> for Items {
            type Value = CheckpointItems;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("checkpoint occurrences")
            }
            fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut items = CheckpointItems::default();
                while let Some(item) = seq.next_element()? {
                    items.push(item).map_err(de::Error::custom)?;
                }
                Ok(items)
            }
        }
        deserializer.deserialize_seq(Items)
    }
}

impl TryFrom<Vec<CheckpointItem>> for CheckpointItems {
    type Error = CheckpointError;
    fn try_from(items: Vec<CheckpointItem>) -> Result<Self, Self::Error> {
        let mut stream = Self::default();
        for item in items {
            stream.push(item)?;
        }
        Ok(stream)
    }
}

#[cfg(any(test, feature = "test-fixtures"))]
impl CheckpointItems {
    pub fn fixture_items(&self) -> Vec<CheckpointItem> {
        self.iter().map(|item| item.unwrap().into_owned()).collect()
    }
    pub fn edit_fixture(&mut self, edit: impl FnOnce(&mut Vec<CheckpointItem>)) {
        let mut items = self.fixture_items();
        edit(&mut items);
        *self = items.try_into().unwrap();
    }
}
