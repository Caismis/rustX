use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::Mutex;

use tempfile::{SpooledTempFile, spooled_tempfile};

use super::{ContextError, ContextErrorKind, Source, failure};

// A spill threshold for each file, independent of the request window.
const BUFFER_BYTES: usize = 8 * 1024;

pub(super) struct SourceIndex {
    files: Mutex<Files>,
    len: usize,
}

struct Files {
    offsets: SpooledTempFile,
    records: SpooledTempFile,
}

fn index_error(_: impl std::error::Error) -> ContextError {
    failure(
        ContextErrorKind::Internal,
        "cannot access frozen source index",
    )
}

impl SourceIndex {
    pub(super) fn new() -> Self {
        Self {
            files: Mutex::new(Files {
                offsets: spooled_tempfile(BUFFER_BYTES),
                records: spooled_tempfile(BUFFER_BYTES),
            }),
            len: 0,
        }
    }

    pub(super) fn push(&mut self, source: &Source) -> Result<(), ContextError> {
        let files = self.files.get_mut().expect("source index");
        if self.len == 0 {
            files
                .offsets
                .write_all(&0_u64.to_le_bytes())
                .map_err(index_error)?;
        }
        let record = serde_json::to_vec(source).map_err(index_error)?;
        files.records.write_all(&record).map_err(index_error)?;
        let end = files.records.stream_position().map_err(index_error)?;
        files
            .offsets
            .write_all(&end.to_le_bytes())
            .map_err(index_error)?;
        self.len += 1;
        Ok(())
    }

    pub(super) fn len(&self) -> usize {
        self.len
    }

    pub(super) fn get(&self, index: usize) -> Result<Source, ContextError> {
        let mut files = self.files.lock().expect("source index");
        // Adjacent exclusive ends delimit one record. The first starts at zero.
        let mut bounds = [0; 16];
        let position = index as u64 * 8;
        files
            .offsets
            .seek(SeekFrom::Start(position))
            .map_err(index_error)?;
        files.offsets.read_exact(&mut bounds).map_err(index_error)?;
        let start = u64::from_le_bytes(bounds[..8].try_into().expect("start offset"));
        let end = u64::from_le_bytes(bounds[8..].try_into().expect("end offset"));
        let len = usize::try_from(end - start).map_err(index_error)?;
        files
            .records
            .seek(SeekFrom::Start(start))
            .map_err(index_error)?;
        let mut record = vec![0; len];
        files.records.read_exact(&mut record).map_err(index_error)?;
        serde_json::from_slice(&record).map_err(index_error)
    }

    pub(super) fn partition_point(
        &self,
        mut low: usize,
        window_end: u64,
    ) -> Result<usize, ContextError> {
        let mut high = self.len;
        while low < high {
            let middle = low + (high - low) / 2;
            let source = self.get(middle)?;
            if source.offset + source.len as u64 <= window_end {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        Ok(low)
    }

    #[cfg(test)]
    pub(super) fn spilled(&self) -> (bool, bool) {
        let files = self.files.lock().unwrap();
        (files.offsets.is_rolled(), files.records.is_rolled())
    }
}
