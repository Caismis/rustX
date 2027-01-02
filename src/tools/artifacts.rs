//! Artifact storage lives in the durable crate.
pub use rustx_session::artifacts::*;

pub(crate) fn result_json(
    store: &ArtifactStore,
    name: &str,
    encode: impl FnOnce(&mut dyn std::io::Write) -> std::io::Result<()>,
) -> Result<rustx_transcript::message::content::FileReference, String> {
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
    Ok(rustx_transcript::message::content::FileReference {
        artifact_id: id,
        name: Some(name.into()),
        mime_type: Some("application/json".into()),
        description: None,
    })
}
