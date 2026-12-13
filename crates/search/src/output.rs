//! Select records independently of preview size. The first clipped row starts
//! an anonymous file seeded with the still complete preview. Subsequent rows
//! stream straight to disk, including any context beyond the display budget.

use std::fs::File;
use std::io::{BufWriter, Seek, Write};
use std::path::PathBuf;

use rustx_execution_protocol::{
    ClientReply, MAX_TEXT_BYTES, SEARCH_PREVIEW_SCALARS, SearchIncomplete, SearchOutput,
    save::SaveCode,
};

#[derive(Clone, Copy, Default)]
pub struct Checkpoint {
    preview: usize,
    bytes: u64,
    pub matches: u64,
    pub hit_limit: bool,
    byte_limit: bool,
    short_lines: bool,
}

pub struct Page {
    pub body: String,
    pub matches: u64,
    pub hit_limit: bool,
    pub byte_limit: bool,
    pub short_lines: bool,
    pub spill: Option<Result<(File, u64), SaveCode>>,
}

pub struct Collector {
    body: String,
    pub limit: u64,
    pub selected: Checkpoint,
    spill: Option<Result<BufWriter<File>, SaveCode>>,
}

impl Collector {
    #[must_use]
    pub fn new(limit: u64) -> Self {
        Self {
            body: String::new(),
            limit,
            selected: Checkpoint::default(),
            spill: None,
        }
    }

    /// A failed grep file is always terminal. Publish at most the verified
    /// prefix length, even if additional records reached the scratch file.
    pub fn rollback(&mut self, checkpoint: Checkpoint) {
        self.body.truncate(checkpoint.preview);
        self.selected = checkpoint;
    }

    pub fn entry(&mut self, display: &str, directory: bool) -> bool {
        if self.selected.matches == self.limit {
            self.selected.hit_limit = true;
            return false;
        }
        self.push(display, if directory { "/" } else { "" }, true);
        true
    }

    pub fn push(&mut self, prefix: &str, text: &str, matched: bool) {
        let separator = if self.selected.bytes == 0 { "" } else { "\n" };
        let cutoff = text
            .char_indices()
            .nth(SEARCH_PREVIEW_SCALARS)
            .map(|(offset, _)| offset);
        let (preview, marker) = match cutoff {
            Some(offset) => (&text[..offset], "... [truncated]"),
            None => (text, ""),
        };
        let shown = [separator, prefix, preview, marker];
        let full = [separator, prefix, text];
        self.selected.byte_limit |=
            self.body.len() + shown.iter().map(|s| s.len()).sum::<usize>() > MAX_TEXT_BYTES;
        self.selected.short_lines |= cutoff.is_some();
        if self.selected.short_lines || self.selected.byte_limit {
            let output = self.spill.get_or_insert_with(|| {
                let mut writer =
                    BufWriter::new(tempfile::tempfile().map_err(|_| SaveCode::StorageUnavailable)?);
                writer
                    .write_all(self.body.as_bytes())
                    .map_err(|_| SaveCode::StorageUnavailable)?;
                Ok(writer)
            });
            if let Ok(writer) = output {
                for part in full {
                    if writer.write_all(part.as_bytes()).is_err() {
                        *output = Err(SaveCode::StorageUnavailable);
                        break;
                    }
                }
            }
        }
        if !self.selected.byte_limit {
            for part in shown {
                self.body.push_str(part);
            }
        }
        self.selected.preview = self.body.len();
        self.selected.bytes += full.iter().map(|s| s.len() as u64).sum::<u64>();
        self.selected.matches += u64::from(matched);
    }

    #[must_use]
    pub fn into_page(self) -> Page {
        let selected = self.selected;
        let spill = (selected.byte_limit || selected.short_lines).then(|| {
            let writer = self.spill.ok_or(SaveCode::StorageUnavailable)??;
            let mut file = writer
                .into_inner()
                .map_err(|_| SaveCode::StorageUnavailable)?;
            file.rewind().map_err(|_| SaveCode::StorageUnavailable)?;
            Ok((file, selected.bytes))
        });
        Page {
            body: self.body,
            matches: selected.matches,
            hit_limit: selected.hit_limit,
            byte_limit: selected.byte_limit,
            short_lines: selected.short_lines,
            spill,
        }
    }

    #[must_use]
    pub fn finish(
        self,
        incomplete: Option<SearchIncomplete>,
        publish: impl FnOnce(File, u64) -> Result<PathBuf, SaveCode>,
    ) -> ClientReply {
        let page = self.into_page();
        let full_output = page.spill.map(|result| {
            result
                .and_then(|(file, bytes)| {
                    publish(file, bytes).map(|path| SearchOutput::Published {
                        path,
                        bytes: bytes.into(),
                    })
                })
                .unwrap_or_else(SearchOutput::Unavailable)
        });
        ClientReply::SearchPage {
            body: page.body,
            matches: page.matches.into(),
            hit_limit: page.hit_limit,
            byte_limit: page.byte_limit,
            short_lines: page.short_lines,
            full_output,
            incomplete,
        }
    }
}
