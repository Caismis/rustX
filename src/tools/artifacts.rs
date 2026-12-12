//! Artifact storage lives in the durable crate.
pub use rustx_durable::artifacts::*;

/// Stream a semantic tool result into the Session. Only a sealed writer can
/// yield a reference, including when the source is a verified Hosted upload.
pub(crate) fn result_json(
    store: &ArtifactStore,
    name: &str,
    encode: impl FnOnce(&mut dyn std::io::Write) -> std::io::Result<()>,
) -> Result<crate::message::content::FileReference, String> {
    use std::io::{BufWriter, Write as _};
    let id = store.create_artifact().map_err(|error| error.to_string())?;
    let mut writer = store.open_writer(&id).map_err(|error| error.to_string())?;
    {
        let mut buffered = BufWriter::new(&mut writer);
        encode(&mut buffered)
            .and_then(|()| buffered.flush())
            .map_err(|error| error.to_string())?;
    }
    writer.finish().map_err(|error| error.to_string())?;
    Ok(crate::message::content::FileReference {
        artifact_id: id,
        name: Some(name.into()),
        mime_type: Some("application/json".into()),
        description: Some(
            "Preview only. Use Read with artifact_id for the complete ordered JSON result.".into(),
        ),
    })
}
