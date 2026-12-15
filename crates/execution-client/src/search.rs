//! Descriptor-relative Client search. A query selects records exactly once,
//! independently of the size of their display preview.

mod ignores;
mod traversal;

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::Instant;

use rustx_confined_fs::{FileMetadata, PackageDirectory};
use rustx_execution_protocol::{
    ClientReply, ReadError, SearchIncomplete, SearchSpec, SearchStop,
    transport::PAGE_REQUEST_TIMEOUT,
};

use crate::{read_error, relative_entry};
use rustx_search::{Collector, Grep};
use traversal::Filter;

// Leave time inside the exchange deadline to verify and send partial results.
pub(super) fn deadline() -> Instant {
    Instant::now() + PAGE_REQUEST_TIMEOUT.mul_f32(0.9)
}

fn check_deadline(deadline: Instant) -> Result<(), ReadError> {
    if Instant::now() >= deadline {
        Err(ReadError::Unavailable)
    } else {
        Ok(())
    }
}

/// A reader that refuses every physical read past `deadline`. It bounds
/// the work *between* kernel calls — a read already blocked inside the
/// kernel is not claimed to be interruptible.
struct DeadlineReader<R> {
    inner: R,
    deadline: Instant,
}

impl<R: Read> Read for DeadlineReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if Instant::now() >= self.deadline {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "search deadline elapsed",
            ));
        }
        self.inner.read(buf)
    }
}

/// Verified records plus the reason for any interruption before publication.
pub(super) struct Selection {
    page: Collector,
    incomplete: Option<SearchIncomplete>,
}

/// Saved outputs are searched under their owner's lock. Settle the new
/// publication only after that read (and its lock) have been released.
pub(super) fn reply(
    selection: Result<Selection, ReadError>,
    spec: &SearchSpec,
    saves: &std::sync::Mutex<crate::saves::Saves>,
    arbitration: &crate::mutation::Arbitration,
) -> ClientReply {
    let selection = match selection {
        Ok(selection) => selection,
        Err(kind) => return ClientReply::Error { kind },
    };
    selection.page.finish(selection.incomplete, |file, bytes| {
        saves.lock().expect("managed output").publish_search(
            spec.conversation(),
            file,
            bytes,
            selection.incomplete.is_some(),
            arbitration,
        )
    })
}

#[derive(Clone, Copy)]
pub(super) enum Source<'a> {
    Managed(Option<&'a str>),
    Ordinary {
        target: &'a Path,
        temporary: Option<&'a Path>,
    },
}

pub(super) fn search(
    root: &PackageDirectory,
    relative_root: &Path,
    source: Source<'_>,
    spec: &SearchSpec,
) -> Result<Selection, ReadError> {
    let cutoff = deadline();
    run(root, relative_root, source, spec, cutoff, |_| cutoff)
}

fn run(
    root: &PackageDirectory,
    relative_root: &Path,
    source: Source<'_>,
    spec: &SearchSpec,
    deadline: Instant,
    mut file_deadline: impl FnMut(&Path) -> Instant,
) -> Result<Selection, ReadError> {
    let relative = relative_entry(relative_root)?;
    if !spec.is_valid() {
        return Err(ReadError::Invalid);
    }
    let filter = Filter::new(spec)?;
    let mut grep = match spec {
        SearchSpec::Grep {
            pattern,
            literal,
            ignore_case,
            context,
            ..
        } => Some(Grep::new(pattern, *literal, *ignore_case, *context)?),
        SearchSpec::Find { .. } | SearchSpec::Ls { .. } => None,
    };
    let metadata = root
        .entry_metadata(relative)
        .map_err(|error| read_error(&error))?;
    if metadata.is_symlink {
        return Err(ReadError::Denied);
    }
    let mut page = Collector::new(spec.limit());
    let mut completed = 0u64;
    let mut cutoff = deadline;
    let mut visit =
        |suffix: &Path, display: &str, stamp: &FileMetadata| -> Result<bool, ReadError> {
            cutoff = deadline.min(file_deadline(suffix));
            check_deadline(cutoff)?;
            // Apply the direct-file boundary before either opening a grep
            // candidate or recording a name in Find or Ls.
            if let Source::Ordinary { target, temporary } = source
                && suffix.extension().is_some_and(|ext| ext == "output")
            {
                let candidate = if metadata.is_file {
                    target.to_owned()
                } else {
                    target.join(suffix)
                };
                if crate::bash_capture::private_log(&candidate, temporary) {
                    return Ok(true);
                }
            }
            if let Some(engine) = &mut grep {
                let real = if metadata.is_file {
                    relative.to_owned()
                } else {
                    relative.join(suffix)
                };
                let checkpoint = page.selected;
                if let Err(error) =
                    search_file(engine, root, &real, display, stamp, &mut page, cutoff)
                {
                    page.rollback(checkpoint);
                    return Err(error);
                }
            } else if !page.entry(display, stamp.is_directory) {
                return Ok(false);
            }
            completed += 1;
            Ok(!page.selected.hit_limit)
        };
    let outcome = if metadata.is_file {
        if !matches!(spec, SearchSpec::Grep { .. }) {
            return Err(ReadError::SearchNeedsDirectory);
        }
        let name = relative.file_name().ok_or(ReadError::Invalid)?;
        let default = name.to_string_lossy();
        let display = match source {
            Source::Managed(Some(name)) => name,
            _ => &default,
        };
        if filter.matches(display) {
            visit(Path::new(name), display, &metadata).map(|_| ())
        } else {
            Ok(())
        }
    } else if metadata.is_directory {
        traversal::walk(
            root,
            relative,
            metadata.revision.clone(),
            &filter,
            deadline,
            visit,
        )
    } else {
        return Err(ReadError::NotFound);
    };
    let incomplete = outcome.err().map(|error| SearchIncomplete {
        files: completed.into(),
        reason: match error {
            ReadError::Conflict | ReadError::NotFound => SearchStop::Changed,
            ReadError::Denied => SearchStop::Denied,
            ReadError::SearchBudgetExceeded => SearchStop::WorkingBudget,
            ReadError::Unavailable if Instant::now() >= cutoff => SearchStop::Deadline,
            _ => SearchStop::Unavailable,
        },
    });
    Ok(Selection { page, incomplete })
}

fn search_file(
    engine: &mut Grep,
    root: &PackageDirectory,
    real: &Path,
    display: &str,
    stamp: &FileMetadata,
    collector: &mut Collector,
    deadline: Instant,
) -> Result<(), ReadError> {
    let handle = root.file(real).map_err(|error| read_error(&error))?;
    let before = FileMetadata::of(&handle).map_err(|_| ReadError::Unavailable)?;
    if before != *stamp {
        return Err(ReadError::Conflict);
    }
    let validating = DeadlineReader {
        inner: (&handle).take(before.size),
        deadline,
    };
    match rustx_confined_fs::validate_utf8(validating) {
        Ok(observed) if observed == before.size => {}
        Ok(_) => return Err(ReadError::Conflict),
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
            return recheck(root, &handle, &before, real);
        }
        Err(error) => return Err(read_error(&error)),
    }
    // The same descriptor rewinds: the match reads the bytes the
    // validation pass proved, bounded again at the stamped size.
    (&handle)
        .seek(SeekFrom::Start(0))
        .map_err(|error| read_error(&error))?;
    let matching = DeadlineReader {
        inner: (&handle).take(before.size),
        deadline,
    };
    engine.scan(matching, display, collector).map_err(|error| {
        // A deadline refusal surfaces as its own kind; the searcher
        // routes its own internal failures — a line the heap bound
        // cannot stage, a pattern budget the match engine exceeds —
        // through the sink error without an OS cause; the wire
        // reports them as the typed budget refusal they are.
        if error.kind() == std::io::ErrorKind::TimedOut {
            ReadError::Unavailable
        } else if error.raw_os_error().is_none() {
            ReadError::SearchBudgetExceeded
        } else {
            read_error(&error)
        }
    })?;
    recheck(root, &handle, &before, real)
}

/// The descriptor and named-reopen stamp recheck every selected file —
/// searched or skipped — answers to before its records publish.
fn recheck(
    root: &PackageDirectory,
    handle: &std::fs::File,
    before: &FileMetadata,
    relative: &Path,
) -> Result<(), ReadError> {
    let unchanged = FileMetadata::of(handle).is_ok_and(|after| after == *before)
        && root
            .file(relative)
            .and_then(|reopened| FileMetadata::of(&reopened))
            .is_ok_and(|reopened| reopened == *before);
    if unchanged {
        Ok(())
    } else {
        Err(ReadError::Conflict)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use rustx_execution_protocol::{
        DecimalU64, MAX_SEARCH_BUFFER_BYTES, MAX_TEXT_BYTES, SearchOutput,
        save::{ConversationId, SaveCode},
    };
    use std::os::unix::ffi::OsStrExt;

    fn ordinary(target: &Path) -> Source<'_> {
        Source::Ordinary {
            target,
            temporary: None,
        }
    }

    fn conversation() -> ConversationId {
        ConversationId::parse("conv-1").unwrap()
    }

    fn without_storage(selection: Selection) -> ClientReply {
        selection.page.finish(selection.incomplete, |_, _| {
            Err(SaveCode::StorageUnavailable)
        })
    }

    fn search(
        root: &PackageDirectory,
        path: &Path,
        spec: &SearchSpec,
        deadline: Instant,
    ) -> ClientReply {
        run(root, path, ordinary(path), spec, deadline, |_| deadline)
            .map_or_else(|kind| ClientReply::Error { kind }, without_storage)
    }

    fn workspace() -> (tempfile::TempDir, PackageDirectory) {
        let dir = tempfile::tempdir().expect("temp workspace");
        let root = PackageDirectory::open(dir.path()).expect("workspace opens");
        (dir, root)
    }

    fn later() -> Instant {
        Instant::now() + std::time::Duration::from_secs(60)
    }

    fn page(reply: ClientReply) -> (String, u64, bool, bool, bool) {
        let ClientReply::SearchPage {
            body,
            matches,
            hit_limit,
            byte_limit,
            short_lines,
            incomplete: None,
            ..
        } = reply
        else {
            panic!("expected a search page: {reply:?}");
        };
        (body, matches.get(), hit_limit, byte_limit, short_lines)
    }

    fn find_spec(pattern: &str, limit: u64) -> SearchSpec {
        SearchSpec::Find {
            conversation: conversation(),
            pattern: pattern.to_owned(),
            limit: DecimalU64::new(limit),
        }
    }

    fn grep_spec(pattern: &str, limit: u64) -> SearchSpec {
        SearchSpec::Grep {
            conversation: conversation(),
            pattern: pattern.to_owned(),
            glob: None,
            literal: false,
            ignore_case: false,
            context: 0,
            limit: DecimalU64::new(limit),
        }
    }

    #[test]
    fn ignore_precedence_hidden_entries_and_repository_boundaries_apply_to_both_searches() {
        let (dir, root) = workspace();
        for path in [".git/info", "nested/.git", "nested/sub", "src"] {
            std::fs::create_dir_all(dir.path().join(path)).unwrap();
        }
        for (path, contents) in [
            (".gitignore", "*.tmp\n*.log\n"),
            (".git/info/exclude", "excluded.txt\n"),
            (".ignore", "!keep.tmp\nblocked.txt\n"),
            (".fdignore", "finder.txt\n"),
            (".rgignore", "grep.txt\n"),
            ("nested/.gitignore", "sub/*.log\n"),
        ] {
            std::fs::write(dir.path().join(path), contents).unwrap();
        }
        for path in [
            ".hidden.txt",
            "keep.tmp",
            "nested/keep.log",
            "nested/sub/skip.log",
            "src/skip.log",
            "src/blocked.txt",
            "src/excluded.txt",
            "src/finder.txt",
            "src/grep.txt",
        ] {
            std::fs::write(dir.path().join(path), "needle").unwrap();
        }
        let body = page(search(
            &root,
            Path::new(""),
            &find_spec("*.{tmp,log,txt}", 100),
            later(),
        ))
        .0;
        assert_eq!(body, ".hidden.txt\nkeep.tmp\nnested/keep.log\nsrc/grep.txt");
        let body = page(search(
            &root,
            Path::new(""),
            &grep_spec("needle", 100),
            later(),
        ))
        .0;
        assert_eq!(
            body,
            ".hidden.txt:1: needle\nkeep.tmp:1: needle\nnested/keep.log:1: needle\nsrc/finder.txt:1: needle"
        );
        // An explicit subdirectory root still inherits ancestor ignore files.
        let body = page(search(
            &root,
            Path::new("src"),
            &find_spec("*", 100),
            later(),
        ))
        .0;
        assert_eq!(body, "grep.txt");
    }

    #[test]
    fn find_smart_case_basename_anchoring_and_directory_suffix() {
        let (dir, root) = workspace();
        for path in ["Src", "pkg/src"] {
            std::fs::create_dir_all(dir.path().join(path)).unwrap();
        }
        std::fs::write(dir.path().join("Src/Example.TS"), "hit").unwrap();
        std::fs::write(dir.path().join("pkg/src/other.ts"), "hit").unwrap();
        let find = |pattern| {
            page(search(
                &root,
                Path::new(""),
                &find_spec(pattern, 1000),
                later(),
            ))
            .0
        };
        assert_eq!(find("*.ts"), "Src/Example.TS\npkg/src/other.ts");
        assert_eq!(find("*.TS"), "Src/Example.TS");
        assert_eq!(find("././src/*.ts"), "Src/Example.TS");
        assert_eq!(find("src/**"), "Src/Example.TS");
        assert_eq!(find("src"), "Src/\npkg/src/");
        assert_eq!(find("**/src/*.ts"), find("*.ts"));
        let mut spec = grep_spec("hit", 10);
        let SearchSpec::Grep { glob, .. } = &mut spec else {
            unreachable!()
        };
        *glob = Some("!./pkg/**".into());
        assert_eq!(
            page(search(&root, Path::new(""), &spec, later())).0,
            "Src/Example.TS:1: hit"
        );
    }

    #[test]
    fn ls_is_nonrecursive_case_folded_and_includes_ignored_entries() {
        let (dir, root) = workspace();
        std::fs::create_dir(dir.path().join("Beta")).unwrap();
        for name in ["Beta/nested", ".hidden", "alpha", "zulu"] {
            std::fs::write(dir.path().join(name), "").unwrap();
        }
        std::fs::write(dir.path().join(".ignore"), "alpha\n").unwrap();
        let spec = SearchSpec::Ls {
            conversation: conversation(),
            limit: 500.into(),
        };
        let (body, count, hit, ..) = page(search(&root, Path::new(""), &spec, later()));
        assert_eq!(body, ".hidden\n.ignore\nalpha\nBeta/\nzulu");
        assert_eq!((count, hit), (5, false));
    }

    #[test]
    fn clipped_find_and_ls_publish_every_selected_entry_and_no_extra_entry() {
        let (dir, root) = workspace();
        let mut names = Vec::new();
        for index in 0..=240 {
            let name = format!("{index:03}-{}", "n".repeat(220));
            let path = dir.path().join(&name);
            if index == 239 {
                std::fs::create_dir(path).unwrap();
                names.push(format!("{name}/"));
            } else {
                std::fs::write(path, "").unwrap();
                names.push(name);
            }
        }
        let selected = names[..240].join("\n");
        assert!(selected.len() > MAX_TEXT_BYTES);
        for spec in [
            find_spec("*", 240),
            SearchSpec::Ls {
                conversation: conversation(),
                limit: 240.into(),
            },
        ] {
            let selection =
                super::search(&root, Path::new(""), ordinary(Path::new("")), &spec).unwrap();
            let mut saved = String::new();
            let reply = selection.page.finish(selection.incomplete, |file, bytes| {
                file.take(bytes).read_to_string(&mut saved).unwrap();
                Ok("/client/output".into())
            });
            let (preview, count, hit, clipped, short) = page(reply);
            assert_eq!((count, hit, clipped, short), (240, true, true, false));
            assert!(selected.starts_with(&preview) && preview.len() <= MAX_TEXT_BYTES);
            assert_eq!(saved, selected);
        }
    }

    #[test]
    fn a_failed_file_cannot_extend_a_previous_spill_or_prove_an_extra_hit() {
        let mut page = Collector::new(2);
        let long = "n".repeat(550);
        page.push("first:1: ", &long, true);
        let verified = page.selected;
        page.push("second:1: ", "unverified", true);
        page.selected.hit_limit = true;
        page.rollback(verified);
        let stop = SearchIncomplete {
            files: 1.into(),
            reason: SearchStop::Changed,
        };
        let reply = page.finish(Some(stop), |file, bytes| {
            let mut saved = String::new();
            file.take(bytes).read_to_string(&mut saved).unwrap();
            assert_eq!(saved, format!("first:1: {long}"));
            Ok("/client/output".into())
        });
        assert!(matches!(reply, ClientReply::SearchPage {
            body, matches, hit_limit: false, short_lines: true,
            full_output: Some(SearchOutput::Published { .. }), incomplete: Some(coverage), ..
        } if !body.contains("second") && matches.get() == 1 && coverage == stop));
    }

    #[test]
    fn defaults_require_one_more_primary_result_for_a_limit_notice() {
        let (dir, root) = workspace();
        let here = Path::new("");
        let check = |spec: &SearchSpec, more| {
            let (_, count, hit, ..) = page(search(&root, here, spec, later()));
            assert_eq!((count, hit), (spec.limit(), more));
        };
        let grep = grep_spec("hit", 100);
        let listing = SearchSpec::Ls {
            conversation: conversation(),
            limit: 500.into(),
        };
        let find = find_spec("*", 1000);
        std::fs::write(dir.path().join("0"), "hit\n".repeat(100)).unwrap();
        check(&grep, false);
        std::fs::write(dir.path().join("0"), "hit\n".repeat(101)).unwrap();
        check(&grep, true);
        for i in 1..=1000 {
            std::fs::write(dir.path().join(i.to_string()), "").unwrap();
            match i {
                499 => check(&listing, false),
                500 => check(&listing, true),
                999 => check(&find, false),
                1000 => check(&find, true),
                _ => {}
            }
        }
    }

    #[test]
    fn overlapping_matches_after_limit_are_only_context_within_the_same_file() {
        let (dir, root) = workspace();
        std::fs::write(
            dir.path().join("a"),
            "before\r\nhit\r\nhit\r\nafter\r\noutside\n",
        )
        .unwrap();
        let mut spec = grep_spec("hit", 1);
        let SearchSpec::Grep { context, .. } = &mut spec else {
            unreachable!()
        };
        *context = 2;
        let (body, count, hit, ..) = page(search(&root, Path::new(""), &spec, later()));
        assert_eq!(body, "a-1- before\na:2: hit\na-3- hit\na-4- after");
        assert_eq!((count, hit), (1, true));
        std::fs::write(dir.path().join("a"), "hit\nafter\n").unwrap();
        std::fs::write(dir.path().join("b"), "before\nhit\n").unwrap();
        let (body, count, hit, ..) = page(search(&root, Path::new(""), &spec, later()));
        assert_eq!(body, "a:1: hit\na-2- after");
        assert_eq!((count, hit), (1, true));
    }

    #[test]
    fn find_enumerates_the_shared_universe_in_component_order() {
        let (dir, root) = workspace();
        std::fs::create_dir_all(dir.path().join("z/sub")).unwrap();
        std::fs::write(dir.path().join("z/sub/b.txt"), "b").unwrap();
        std::fs::write(dir.path().join("a.txt"), "a").unwrap();
        std::fs::write(dir.path().join(".hidden.txt"), "h").unwrap();
        let (body, matches, hit, byte, short) = page(search(
            &root,
            Path::new(""),
            &find_spec("**/*.txt", 100),
            later(),
        ));
        assert_eq!(body, ".hidden.txt\na.txt\nz/sub/b.txt");
        assert_eq!((matches, hit, byte, short), (3, false, false, false));
    }

    #[test]
    fn find_under_a_subdirectory_root_reports_root_relative_names() {
        let (dir, root) = workspace();
        std::fs::create_dir_all(dir.path().join("inside/nested")).unwrap();
        std::fs::write(dir.path().join("inside/inside.txt"), "i").unwrap();
        std::fs::write(dir.path().join("inside/nested/deep.txt"), "d").unwrap();
        std::fs::write(dir.path().join("outside.txt"), "o").unwrap();
        let (body, ..) = page(search(
            &root,
            Path::new("inside"),
            &find_spec("**/*.txt", 100),
            later(),
        ));
        assert_eq!(body, "inside.txt\nnested/deep.txt");
    }

    #[test]
    fn grep_under_a_subdirectory_root_reports_root_relative_lines() {
        let (dir, root) = workspace();
        std::fs::create_dir_all(dir.path().join("inside")).unwrap();
        std::fs::write(dir.path().join("inside/a.txt"), "hit\n").unwrap();
        std::fs::write(dir.path().join("other.txt"), "hit\n").unwrap();
        let (body, ..) = page(search(
            &root,
            Path::new("inside"),
            &grep_spec("hit", 10),
            later(),
        ));
        assert_eq!(body, "a.txt:1: hit");
    }

    #[test]
    fn find_never_follows_symlinks() {
        let (dir, root) = workspace();
        let outside = tempfile::tempdir().expect("outside");
        std::fs::write(outside.path().join("escape.txt"), "escape").unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("escape.txt"),
            dir.path().join("linked.txt"),
        )
        .unwrap();
        std::fs::write(dir.path().join("real.txt"), "r").unwrap();
        let (body, ..) = page(search(
            &root,
            Path::new(""),
            &find_spec("**/*.txt", 100),
            later(),
        ));
        assert_eq!(body, "linked.txt\nreal.txt");
    }

    #[test]
    fn a_symlinked_search_root_is_refused() {
        let (dir, root) = workspace();
        let outside = tempfile::tempdir().expect("outside");
        std::fs::create_dir_all(dir.path().join("real")).unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
        let reply = search(&root, Path::new("link"), &find_spec("*", 10), later());
        assert_eq!(
            reply,
            ClientReply::Error {
                kind: ReadError::Denied
            }
        );
    }

    #[test]
    fn find_on_a_file_root_needs_a_directory() {
        let (dir, root) = workspace();
        std::fs::write(dir.path().join("one.txt"), "one").unwrap();
        let reply = search(&root, Path::new("one.txt"), &find_spec("*", 10), later());
        assert_eq!(
            reply,
            ClientReply::Error {
                kind: ReadError::SearchNeedsDirectory
            }
        );
    }

    #[test]
    fn a_missing_root_is_not_found() {
        let (_dir, root) = workspace();
        let reply = search(&root, Path::new("missing"), &grep_spec("x", 10), later());
        assert_eq!(
            reply,
            ClientReply::Error {
                kind: ReadError::NotFound
            }
        );
    }

    #[test]
    fn grep_matches_with_context_and_limit_proof() {
        let (dir, root) = workspace();
        std::fs::write(dir.path().join("a.txt"), "before\nhit\nafter\n").unwrap();
        std::fs::write(dir.path().join("b.txt"), "hit\n").unwrap();
        let spec = SearchSpec::Grep {
            conversation: conversation(),
            pattern: "hit".to_owned(),
            glob: None,
            literal: false,
            ignore_case: false,
            context: 1,
            limit: DecimalU64::new(1),
        };
        let (body, matches, hit, byte, _short) = page(search(&root, Path::new(""), &spec, later()));
        // The limit is a proof: one further match was seen and excluded.
        assert!(body.contains("a.txt-1- before"));
        assert!(body.contains("a.txt:2: hit"));
        assert!(body.contains("a.txt-3- after"));
        assert!(!body.contains("b.txt"));
        assert_eq!(matches, 1);
        assert!(hit);
        assert!(!byte);
    }

    #[test]
    fn a_single_file_root_is_the_whole_grep_universe() {
        let (dir, root) = workspace();
        std::fs::write(dir.path().join("one.txt"), "needle\n").unwrap();
        std::fs::write(dir.path().join("two.txt"), "needle\n").unwrap();
        let (body, ..) = page(search(
            &root,
            Path::new("one.txt"),
            &grep_spec("needle", 10),
            later(),
        ));
        assert_eq!(body, "one.txt:1: needle");
    }

    #[test]
    fn an_invalid_utf8_tail_excludes_the_whole_file() {
        let (dir, root) = workspace();
        // The invalid byte sits after an apparent early match: the file
        // still contributes nothing.
        std::fs::write(dir.path().join("tail.bin"), b"hit\nvalid\n\xff\xfe").unwrap();
        std::fs::write(dir.path().join("clean.txt"), "hit\n").unwrap();
        let (body, ..) = page(search(&root, Path::new(""), &grep_spec("hit", 10), later()));
        assert_eq!(body, "clean.txt:1: hit");
    }

    #[test]
    fn an_unreadable_selected_file_fails_explicitly() {
        let (dir, root) = workspace();
        let file = dir.path().join("gone.txt");
        std::fs::write(&file, "hit\n").unwrap();
        let spec = grep_spec("hit", 10);
        std::fs::remove_file(&file).unwrap();
        let reply = search(&root, Path::new("gone.txt"), &spec, later());
        assert!(matches!(reply, ClientReply::Error { .. }));
    }

    #[test]
    fn grep_short_lines_report_truncation() {
        let (dir, root) = workspace();
        std::fs::write(
            dir.path().join("long.txt"),
            format!("{}hit{}", "a".repeat(600), "b".repeat(600)),
        )
        .unwrap();
        let (body, _, _, _, short) =
            page(search(&root, Path::new(""), &grep_spec("hit", 10), later()));
        assert!(body.contains("... [truncated]"));
        assert!(short);
    }

    #[test]
    fn before_context_can_overflow_the_body_with_zero_shown_matches() {
        // Deterministic: a ~600-byte display name prefixes 20 context
        // rows of 500 four-byte scalars each — the context alone crosses
        // MAX_TEXT_BYTES, so the matching line's own record never fits.
        // The primary record is still selected even when only context fits.
        let (dir, root) = workspace();
        let nested = dir.path().join("x".repeat(250)).join("y".repeat(250));
        std::fs::create_dir_all(&nested).unwrap();
        let long_line = "\u{1F600}".repeat(500);
        let mut file = String::new();
        for _ in 0..20 {
            file.push_str(&long_line);
            file.push('\n');
        }
        file.push_str("needle\n");
        std::fs::write(nested.join(format!("{}.txt", "z".repeat(80))), file).unwrap();
        let spec = SearchSpec::Grep {
            conversation: conversation(),
            pattern: "needle".to_owned(),
            glob: None,
            literal: false,
            ignore_case: false,
            context: 20,
            limit: DecimalU64::new(100),
        };
        let reply = search(&root, Path::new(""), &spec, later());
        let (body, matches, hit, byte, _short) = page(reply);
        assert!(!body.contains(":21: needle"));
        assert_ne!(body, "");
        assert!(body.len() <= MAX_TEXT_BYTES);
        assert!(body.contains('-'), "context rows use the path-line- form");
        assert_eq!(matches, 1);
        assert!(!hit);
        assert!(byte);
    }

    #[test]
    fn trailing_context_is_selected_even_when_publication_fails() {
        let (dir, root) = workspace();
        let line = "🦀".repeat(500);
        std::fs::write(
            dir.path().join("a"),
            format!("hit\n{}", format!("{line}\n").repeat(30)),
        )
        .unwrap();
        let mut spec = grep_spec("hit", 1);
        let SearchSpec::Grep { context, .. } = &mut spec else {
            unreachable!()
        };
        *context = 30;
        let reply = search(&root, Path::new(""), &spec, later());
        assert!(matches!(
            reply,
            ClientReply::SearchPage {
                full_output: Some(SearchOutput::Unavailable(SaveCode::StorageUnavailable)),
                ..
            }
        ));
        let (body, matches, _, byte, short) = page(reply);
        assert_eq!((matches, byte, short), (1, true, false));
        assert!(body.starts_with("a:1: hit"));
        assert!(body.len() <= MAX_TEXT_BYTES);
    }

    #[test]
    fn find_parser_budget_is_independent_of_grep_context_and_regex() {
        let (dir, root) = workspace();
        let max = rustx_execution_protocol::MAX_SEARCH_GLOB_BYTES;
        let big = "x".repeat(max + 1);
        assert!(find_spec(&big[..max], 10).is_valid());
        assert_eq!(
            search(&root, Path::new(""), &find_spec(&big, 10), later()),
            ClientReply::Error {
                kind: ReadError::Invalid
            }
        );
        let mut spec = grep_spec(&big, 10);
        let SearchSpec::Grep { context, .. } = &mut spec else {
            unreachable!()
        };
        *context = 21;
        std::fs::write(
            dir.path().join("f"),
            format!("{}{big}", "before\n".repeat(21)),
        )
        .unwrap();
        let (body, matches, _, _, short) = page(search(&root, Path::new(""), &spec, later()));
        assert_eq!(body.lines().count(), 22);
        assert_eq!(matches, 1);
        assert!(short);
    }

    #[test]
    fn large_selections_cross_name_windows_without_gaps() {
        let (dir, root) = workspace();
        for index in (0..4097).rev() {
            std::fs::write(
                dir.path().join(format!("{index:04}")),
                if index == 4096 { "needle" } else { "" },
            )
            .unwrap();
        }
        let spec = find_spec("*", 4097);
        let (body, count, hit, ..) = page(search(&root, Path::new(""), &spec, later()));
        assert_eq!((count, hit), (4097, false));
        for (index, name) in body.lines().enumerate() {
            assert_eq!(name, format!("{index:04}"));
        }
        assert_eq!(
            page(search(
                &root,
                Path::new(""),
                &grep_spec("needle", 10),
                later()
            ))
            .0,
            "4096:1: needle"
        );
    }

    #[test]
    fn narrow_prefix_skips_more_than_65536_unrelated_entries_and_descends_past_64() {
        let (dir, root) = workspace();
        let unrelated = dir.path().join("other".repeat(16));
        std::fs::create_dir(&unrelated).unwrap();
        // Separate link sources keep the fixture below filesystem link limits.
        for group in 0..65 {
            let sub = unrelated.join(group.to_string());
            std::fs::create_dir(&sub).unwrap();
            let source = sub.join("source");
            std::fs::write(&source, "needle").unwrap();
            for index in 0..1024 {
                std::fs::hard_link(&source, sub.join(index.to_string())).unwrap();
            }
        }
        let nested = format!("src/{}", "d/".repeat(65));
        std::fs::create_dir_all(dir.path().join(&nested)).unwrap();
        let target = format!("{nested}hit.txt");
        std::fs::write(dir.path().join(&target), "needle").unwrap();
        let pattern = "src/**/*.txt";
        let mut grep = grep_spec("needle", 10);
        let SearchSpec::Grep { glob, .. } = &mut grep else {
            unreachable!()
        };
        *glob = Some(pattern.to_owned());
        assert_eq!(
            page(search(
                &root,
                Path::new(""),
                &find_spec(pattern, 10),
                later()
            ))
            .0,
            target
        );
        assert_eq!(
            page(search(&root, Path::new(""), &grep, later())).0,
            format!("{target}:1: needle")
        );
        assert_eq!(
            page(search(
                &root,
                Path::new(""),
                &find_spec("**/hit.txt", 1),
                later()
            ))
            .0,
            target
        );
        let filter = Filter::new(&find_spec(pattern, 10)).unwrap();
        let revision = root.entry_metadata(Path::new("")).unwrap().revision;
        traversal::walk(
            &root,
            Path::new(""),
            revision,
            &filter,
            later(),
            |path, _, _| {
                assert!(path.starts_with("src"), "unexpected descent: {path:?}");
                Ok(true)
            },
        )
        .unwrap();
    }

    #[test]
    fn non_recursive_globs_do_not_open_directories_below_the_last_component() {
        let (dir, root) = workspace();
        std::fs::create_dir_all(dir.path().join("src/nested.rs/deeper")).unwrap();
        std::fs::write(dir.path().join("src/file.rs"), "hit").unwrap();
        std::fs::write(dir.path().join("src/nested.rs/deeper/file.rs"), "hit").unwrap();
        let filter = Filter::new(&find_spec("src/*.rs", 10)).unwrap();
        let revision = root.entry_metadata(Path::new("")).unwrap().revision;
        let mut paths = Vec::new();
        traversal::walk(
            &root,
            Path::new(""),
            revision,
            &filter,
            later(),
            |_, display, _| {
                paths.push(display.to_owned());
                Ok(true)
            },
        )
        .unwrap();
        assert_eq!(paths, ["src/file.rs", "src/nested.rs"]);
    }

    #[test]
    fn raw_component_order_survives_lossy_name_collisions() {
        use std::ffi::OsStr;
        let (dir, root) = workspace();
        std::fs::create_dir(dir.path().join("a")).unwrap();
        for (name, text) in [
            (b"a/b".as_slice(), "hit0"),
            (b"a.txt", "hit1"),
            (b"\xfe", "hit2"),
            (b"\xff", "hit3"),
        ] {
            std::fs::write(dir.path().join(OsStr::from_bytes(name)), text).unwrap();
        }
        let result = page(search(&root, Path::new(""), &grep_spec("hit", 4), later()));
        assert_eq!(result.0, "a/b:1: hit0\na.txt:1: hit1\n�:1: hit2\n�:1: hit3");
        assert!(!result.2);
    }

    #[test]
    fn deadline_and_replacement_before_or_after_first_hit_never_claim_completion() {
        for target in ["a", "b"] {
            for expired in [false, true] {
                let (dir, root) = workspace();
                for name in ["a", "b"] {
                    std::fs::write(dir.path().join(name), "hit").unwrap();
                }
                let spec = grep_spec("hit", 10);
                let reply = run(
                    &root,
                    Path::new(""),
                    ordinary(Path::new("")),
                    &spec,
                    later(),
                    |path| {
                        if path == Path::new(target) {
                            if expired {
                                return Instant::now();
                            }
                            std::fs::remove_file(dir.path().join(path)).unwrap();
                        }
                        later()
                    },
                )
                .unwrap();
                let reply = without_storage(reply);
                let ClientReply::SearchPage {
                    ref body,
                    matches,
                    incomplete: Some(stop),
                    ..
                } = reply
                else {
                    panic!("{reply:?}")
                };
                assert_eq!(
                    stop.reason,
                    if expired {
                        SearchStop::Deadline
                    } else {
                        SearchStop::Changed
                    }
                );
                assert_eq!(stop.files.get(), u64::from(target == "b"));
                assert_eq!(matches.get(), stop.files.get());
                assert_eq!(body, if target == "a" { "" } else { "a:1: hit" });
            }
        }
    }

    #[test]
    fn a_deadline_after_a_quiet_file_reports_verified_coverage() {
        let (dir, root) = workspace();
        std::fs::write(dir.path().join("a"), "quiet").unwrap();
        std::fs::write(dir.path().join("b"), "hit").unwrap();
        let spec = grep_spec("hit", 1);
        let reply = run(
            &root,
            Path::new(""),
            ordinary(Path::new("")),
            &spec,
            later(),
            |path| {
                if path == Path::new("b") {
                    Instant::now()
                } else {
                    later()
                }
            },
        )
        .unwrap();
        assert!(matches!(without_storage(reply), ClientReply::SearchPage {
            body, matches, incomplete: Some(SearchIncomplete { reason: SearchStop::Deadline, files }), ..
        } if body.is_empty() && matches.get() == 0 && files.get() == 1));
    }

    #[test]
    fn a_line_beyond_the_working_buffer_is_a_budget_error_not_an_oom() {
        let (dir, root) = workspace();
        // A single line larger than the grep working buffer: the typed
        // budget refusal, never an allocation explosion.
        let mut file = Vec::with_capacity(MAX_SEARCH_BUFFER_BYTES + 16);
        file.extend_from_slice(&vec![b'x'; MAX_SEARCH_BUFFER_BYTES + 8]);
        file.extend_from_slice(b"needle\n");
        std::fs::write(dir.path().join("huge.txt"), file).unwrap();
        let reply = search(&root, Path::new(""), &grep_spec("needle", 10), later());
        assert!(matches!(reply, ClientReply::SearchPage {
            incomplete: Some(SearchIncomplete { reason: SearchStop::WorkingBudget, files }),
            matches, full_output: None, ..
        } if files.get() == 0 && matches.get() == 0));
    }

    #[test]
    fn ordinary_search_excludes_private_logs_but_keeps_workspace_names() {
        let (dir, root) = workspace();
        let base = dir.path().canonicalize().unwrap();
        let temporary = base.join("temp");
        let name = "rx-aaaaaaaaaaaaaaaa/e-bbbbbbbbbbbbbbbb.output";
        for parent in [&temporary, &base.join("workspace")] {
            let path = parent.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "needle").unwrap();
        }
        let query = |relative: &str, spec: &SearchSpec| {
            let target = base.join(relative);
            let source = Source::Ordinary {
                target: &target,
                temporary: Some(&temporary),
            };
            page(without_storage(
                run(&root, Path::new(relative), source, spec, later(), |_| {
                    later()
                })
                .unwrap(),
            ))
        };
        for spec in [find_spec("*.output", 10), grep_spec("needle", 10)] {
            let (body, count, ..) = query("", &spec);
            assert_eq!(count, 1, "{body}");
            assert!(body.contains(&format!("workspace/{name}")), "{body}");
        }
        let ls = SearchSpec::Ls {
            conversation: conversation(),
            limit: 10.into(),
        };
        assert_eq!(query("temp/rx-aaaaaaaaaaaaaaaa", &ls).1, 0);
        assert_eq!(query("workspace/rx-aaaaaaaaaaaaaaaa", &ls).1, 1);
    }
}
