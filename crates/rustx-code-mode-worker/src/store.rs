//! Invocation-local JSON snapshots. Loads always materialize a fresh JS value.
//! Only the host's canonical commit can install the returned per-key changes.

use std::collections::{BTreeMap, BTreeSet};

use rustx_code_mode_protocol::{
    MAX_STORE_CHARS, MAX_STORE_VALUE_CHARS, StoreChanges, VM_HEAP_BYTES,
};
use serde_json::Value;

#[derive(Default)]
pub(crate) struct Store {
    values: BTreeMap<String, (Value, usize)>,
    written: BTreeSet<String>,
    chars: usize,
    write_bytes: usize,
}

impl Store {
    pub(crate) fn new(snapshot: BTreeMap<String, Value>) -> Result<Self, &'static str> {
        let mut store = Self::default();
        for (key, value) in snapshot {
            let size = store.entry_size(&key, &value)?;
            store.chars += size;
            store.values.insert(key, (value, size));
        }
        Ok(store)
    }

    fn entry_size(&self, key: &str, value: &Value) -> Result<usize, &'static str> {
        let chars = value.to_string().encode_utf16().count();
        if chars > MAX_STORE_VALUE_CHARS {
            return Err("store value exceeds 262144 JSON characters");
        }
        let size = key.encode_utf16().count() + chars;
        let previous = self.values.get(key).map_or(0, |(_, size)| *size);
        if self.chars - previous + size > MAX_STORE_CHARS {
            return Err(
                "store is full (1048576 characters), delete keys with store(key, undefined)",
            );
        }
        Ok(size)
    }

    pub(crate) fn load(&self, key: &str) -> Option<Value> {
        self.values.get(key).map(|(value, _)| value.clone())
    }

    pub(crate) fn write(&mut self, key: String, value: Option<Value>) -> Result<(), &'static str> {
        let next = value
            .map(|value| self.entry_size(&key, &value).map(|size| (value, size)))
            .transpose()?;
        // Deleting even an absent key is significant if another concurrent
        // script commits it first. Account for those native tombstones too.
        if !self.written.contains(&key) {
            let bytes = self.write_bytes + size_of::<String>() + key.len();
            if bytes > VM_HEAP_BYTES {
                return Err("store changes exceed the worker memory budget");
            }
            self.written.insert(key.clone());
            self.write_bytes = bytes;
        }
        if let Some((_, size)) = self.values.remove(&key) {
            self.chars -= size;
        }
        if let Some((value, size)) = next {
            self.values.insert(key, (value, size));
            self.chars += size;
        }
        Ok(())
    }

    pub(crate) fn changes(mut self) -> StoreChanges {
        let mut changes = StoreChanges::default();
        for key in self.written {
            if let Some((value, _)) = self.values.remove(&key) {
                changes.set.insert(key, value);
            } else {
                changes.delete.insert(key);
            }
        }
        changes
    }
}
