//! Private immutable page file. A page boundary is also a stable comparison
//! index, even when two native paths have the same lossy display spelling.
use super::{ChangedFile, ChangesSummary, FileSource};
use rustx_execution_protocol::changes::{CHANGE_PAGE_BYTES, CHANGE_PAGE_FILES};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
    sync::Mutex,
};

struct Page {
    offset: usize,
    start: u64,
    len: usize,
    source_len: usize,
}

pub(super) struct Manifest {
    file: Mutex<File>,
    pages: Vec<Page>,
}

impl Manifest {
    pub(super) fn write(
        directory: &Path,
        mut rows: Vec<(ChangedFile, FileSource)>,
    ) -> Result<Self, String> {
        // The input is in native path order, which breaks display ties.
        rows.sort_by(|(left, _), (right, _)| left.display.cmp(&right.display));
        let total = rows.len();
        let added = rows.iter().map(|(file, _)| file.added).sum();
        let deleted = rows.iter().map(|(file, _)| file.deleted).sum();
        let mut file = tempfile::tempfile_in(directory).map_err(|e| e.to_string())?;
        let mut pages: Vec<Page> = Vec::new();
        let mut loaded = 0;
        let mut rows = rows.into_iter().peekable();
        while rows.peek().is_some() {
            let offset = loaded;
            let mut sources = Vec::new();
            let mut page = ChangesSummary {
                offset,
                previous_offset: pages.last().map(|p| p.offset),
                next_offset: None,
                total,
                added,
                deleted,
                files: Vec::new(),
            };
            // Measure actual escaped row bytes. The empty array's brackets
            // stay in the header, and `null` is replaced by the next offset.
            let mut bytes = serde_json::to_vec(&page).map_err(|e| e.to_string())?.len() - 4;
            while let Some((row, _)) = rows.peek() {
                let end = loaded + 1;
                let next = (end < total).then_some(end);
                let row_bytes = serde_json::to_vec(row).map_err(|e| e.to_string())?.len()
                    + usize::from(!page.files.is_empty());
                let next_bytes = next.map_or(4, |n| n.to_string().len());
                if bytes + row_bytes + next_bytes > CHANGE_PAGE_BYTES {
                    if page.files.is_empty() {
                        return Err("changed file exceeds summary page budget".into());
                    }
                    break;
                }
                bytes += row_bytes;
                let (row, source) = rows.next().expect("peeked row");
                sources.push((row.binary, source));
                loaded = end;
                page.files.push(row);
                page.next_offset = next;
                if page.files.len() == CHANGE_PAGE_FILES {
                    break;
                }
            }
            let encoded = serde_json::to_vec(&page).map_err(|e| e.to_string())?;
            let start = file.stream_position().map_err(|e| e.to_string())?;
            file.write_all(&encoded).map_err(|e| e.to_string())?;
            let sources = serde_json::to_vec(&sources).map_err(|e| e.to_string())?;
            file.write_all(&sources).map_err(|e| e.to_string())?;
            pages.push(Page {
                offset,
                start,
                len: encoded.len(),
                source_len: sources.len(),
            });
        }
        Ok(Self {
            file: Mutex::new(file),
            pages,
        })
    }

    pub(super) fn page(&self, offset: usize) -> Result<ChangesSummary, String> {
        let index = self
            .pages
            .binary_search_by_key(&offset, |page| page.offset)
            .map_err(|_| "invalid changes page offset")?;
        let page = &self.pages[index];
        self.read(page.start, page.len)
    }

    fn read<T: serde::de::DeserializeOwned>(&self, start: u64, len: usize) -> Result<T, String> {
        let mut bytes = vec![0; len];
        let mut file = self.file.lock().expect("workspace manifest");
        file.seek(SeekFrom::Start(start))
            .map_err(|e| e.to_string())?;
        file.read_exact(&mut bytes).map_err(|e| e.to_string())?;
        drop(file);
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())
    }

    pub(super) fn source(&self, index: usize) -> Result<(bool, FileSource), String> {
        let position = self.pages.partition_point(|page| page.offset <= index);
        let page = self
            .pages
            .get(position.saturating_sub(1))
            .ok_or("empty manifest")?;
        let sources: Vec<(bool, FileSource)> =
            self.read(page.start + page.len as u64, page.source_len)?;
        sources
            .into_iter()
            .nth(index - page.offset)
            .ok_or_else(|| "invalid changed file index".into())
    }
}
