use std::io::Read;
use std::path::Path;

use rustx_execution_protocol::{SearchOutput, SearchSpec, save::SaveCode};
use rustx_execution_server::SearchResult;
use rustx_search::{Collector, Grep, Page};

use crate::tools::executor::ToolExecutionContext;
use crate::tools::native::support::{cancelled_result, failed_result};
use rustx_transcript::tools::types::ToolExecutionResult;

pub(in crate::tools::native) async fn published(
    context: &ToolExecutionContext<'_>,
    path: &Path,
    spec: &SearchSpec,
) -> Option<ToolExecutionResult> {
    let reader =
        match crate::tools::capture::open(context.artifacts, path, &context.cancellation).await {
            Ok(reader) => reader?,
            Err(error) => return Some(failed_result(error.to_string())),
        };
    let complete = reader.complete;
    let name = path.file_name()?.to_string_lossy().into_owned();
    let spec = spec.clone();
    let result = tokio::task::spawn_blocking(move || scan(reader, &name, &spec)).await;
    if context.cancellation.is_cancelled() {
        return Some(cancelled_result(context.cancellation.reason()));
    }
    let page = match result {
        Ok(Ok(page)) => page,
        Ok(Err(error)) => return Some(failed_result(error)),
        Err(error) => return Some(failed_result(error.to_string())),
    };
    let full_output = match page.spill {
        None => None,
        Some(Err(code)) => Some(SearchOutput::Unavailable(code)),
        Some(Ok((file, bytes))) => Some(match publish(context, file, bytes).await {
            Ok(path) => SearchOutput::Published {
                path,
                bytes: bytes.into(),
            },
            Err(_) => SearchOutput::Unavailable(SaveCode::StorageUnavailable),
        }),
    };
    if context.cancellation.is_cancelled() {
        return Some(cancelled_result(context.cancellation.reason()));
    }
    let result = super::GrepTool.project(SearchResult {
        body: page.body,
        matches: page.matches,
        hit_limit: page.hit_limit,
        byte_limit: page.byte_limit,
        short_lines: page.short_lines,
        full_output,
        incomplete: None,
    });
    Some(crate::tools::native::support::capture_result(
        result, complete,
    ))
}

fn scan(reader: impl Read, name: &str, spec: &SearchSpec) -> Result<Page, String> {
    let SearchSpec::Grep {
        pattern,
        literal,
        ignore_case,
        glob,
        context,
        ..
    } = spec
    else {
        unreachable!("grep input")
    };
    let mut page = Collector::new(spec.limit());
    let selected = if let Some(glob) = glob.as_deref().filter(|glob| !glob.is_empty()) {
        let pattern = glob
            .strip_prefix('!')
            .unwrap_or(glob)
            .trim_start_matches("./");
        globset::GlobBuilder::new(pattern)
            .literal_separator(true)
            .build()
            .map_err(|error| error.to_string())?
            .compile_matcher()
            .is_match(name)
            != glob.starts_with('!')
    } else {
        true
    };
    if selected {
        Grep::new(pattern, *literal, *ignore_case, *context)
            .map_err(|_| "invalid grep pattern")?
            .scan(reader, name, &mut page)
            .map_err(|error| format!("Cannot search sealed output: {error}"))?;
    }
    Ok(page.into_page())
}

async fn publish(
    context: &ToolExecutionContext<'_>,
    file: std::fs::File,
    bytes: u64,
) -> Result<std::path::PathBuf, String> {
    use tokio::io::AsyncReadExt as _;
    let mut writer = crate::tools::managed_import::Writer::new(context)?;
    let mut input = tokio::fs::File::from_std(file).take(bytes);
    let mut buf = vec![0; rustx_execution_protocol::MAX_RAW_CHUNK_BYTES];
    while input.limit() > 0 {
        let count = input
            .read(&mut buf)
            .await
            .map_err(|error| error.to_string())?;
        if count == 0 {
            return Err("Incomplete search output".into());
        }
        writer.append(&buf[..count]).await?;
    }
    writer.finish().await
}
