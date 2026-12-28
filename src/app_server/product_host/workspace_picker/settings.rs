use super::{Failure, SourceMutation, Uuid, io};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::Mutex, time::Duration};
use tokio::time::Instant;

const CHUNK: usize = 64 * 1024;
const SCRATCH_BYTES: u64 = 6 * rustx_bounded_file::MAX_RESOURCE_BYTES + CHUNK as u64;
pub(super) const IDLE: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct Uploads(Mutex<HashMap<Uuid, Upload>>);

pub(super) struct Upload {
    workspace: Uuid,
    revision: String,
    length: usize,
    digest: String,
    bytes: Vec<u8>,
    expires: Instant,
}

fn invalid() -> Failure {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "invalid workspace settings upload",
    )
    .into()
}

impl Uploads {
    pub(super) fn expire(&self) {
        let now = Instant::now();
        self.0
            .lock()
            .expect("settings uploads")
            .retain(|_, upload| upload.expires > now);
    }

    pub(super) fn begin(
        &self,
        workspace: Uuid,
        revision: String,
        length: usize,
        digest: String,
    ) -> Result<Uuid, Failure> {
        if length == 0
            || length as u64 > SCRATCH_BYTES
            || revision.is_empty()
            || revision.len() > CHUNK
            || digest.len() != 64
            || !digest
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(invalid());
        }
        self.expire();
        let mut uploads = self.0.lock().expect("settings uploads");
        let reserved: u64 = uploads.values().map(|upload| upload.length as u64).sum();
        if uploads.len() >= super::MAX_PENDING || reserved + length as u64 > SCRATCH_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "workspace settings upload busy",
            )
            .into());
        }
        let id = Uuid::new_v4();
        uploads.insert(
            id,
            Upload {
                workspace,
                revision,
                length,
                digest,
                bytes: Vec::with_capacity(length),
                expires: Instant::now() + IDLE,
            },
        );
        Ok(id)
    }

    pub(super) fn write(&self, id: Uuid, offset: usize, data: &str) -> Result<(), Failure> {
        if data.len() > CHUNK.div_ceil(3) * 4 {
            return Err(invalid());
        }
        let bytes = STANDARD.decode(data).map_err(|_| invalid())?;
        let mut uploads = self.0.lock().expect("settings uploads");
        let upload = uploads.get_mut(&id).ok_or_else(invalid)?;
        if upload.expires <= Instant::now()
            || offset != upload.bytes.len()
            || bytes.is_empty()
            || bytes.len() > CHUNK
            || bytes.len() > upload.length - offset
        {
            return Err(invalid());
        }
        upload.bytes.extend_from_slice(&bytes);
        upload.expires = Instant::now() + IDLE;
        Ok(())
    }

    pub(super) fn abort(&self, id: Uuid) {
        self.0.lock().expect("settings uploads").remove(&id);
    }

    pub(super) fn take(&self, id: Uuid, workspace: Uuid) -> Result<Upload, Failure> {
        let upload = self
            .0
            .lock()
            .expect("settings uploads")
            .remove(&id)
            .ok_or_else(invalid)?;
        if upload.workspace != workspace
            || upload.expires <= Instant::now()
            || upload.bytes.len() != upload.length
        {
            return Err(invalid());
        }
        Ok(upload)
    }
}

impl Upload {
    pub(super) fn decode(
        self,
        resource_transfer: bool,
    ) -> Result<(String, SourceMutation), Failure> {
        if format!("{:x}", Sha256::digest(&self.bytes)) != self.digest {
            return Err(invalid());
        }
        // The browser sends the App Server wire representation, including
        // decimal strings for u64 fields such as model.context_window.
        let mut value = serde_json::from_slice(&self.bytes).map_err(|_| invalid())?;
        crate::observation::structural_json::codec::<SourceMutation>()
            .root()
            .convert_wire(&mut value, false)
            .map_err(|_| invalid())?;
        let mutation = serde_json::from_value(value).map_err(|_| invalid())?;
        if matches!(mutation, SourceMutation::ResourceTransfer { .. }) != resource_transfer {
            return Err(invalid());
        }
        Ok((self.revision, mutation))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(uploads: &Uploads, workspace: Uuid, bytes: &[u8]) -> Uuid {
        uploads
            .begin(
                workspace,
                "rev".into(),
                bytes.len(),
                format!("{:x}", Sha256::digest(bytes)),
            )
            .expect("admit upload")
    }

    #[test]
    fn chunks_are_ordered_bounded_and_consumed_exactly_once() {
        let uploads = Uploads::default();
        let workspace = Uuid::new_v4();
        let bytes = serde_json::to_vec(&serde_json::json!({
            "kind": "agent", "name": "boundary", "authored": {"description": "Boundary", "instructions": "\u{1}".repeat(CHUNK)}
        }))
        .unwrap();
        let id = start(&uploads, workspace, &bytes);
        assert!(uploads.write(id, 0, "").is_err());
        assert!(uploads.write(id, 0, "xxxx!").is_err());
        assert!(
            uploads
                .write(id, 0, &STANDARD.encode(&bytes[..=CHUNK]))
                .is_err()
        );
        assert!(uploads.write(id, 1, "YQ==").is_err());
        for (index, chunk) in bytes.chunks(CHUNK).enumerate() {
            let data = STANDARD.encode(chunk);
            assert!(uploads.write(id, index * CHUNK, &data).is_ok());
            assert!(uploads.write(id, index * CHUNK, &data).is_err());
        }
        let (revision, mutation) = uploads
            .take(id, workspace)
            .and_then(|upload| upload.decode(false))
            .expect("decode complete upload");
        assert_eq!(revision, "rev");
        let SourceMutation::Agent {
            authored: Some(profile),
            ..
        } = mutation
        else {
            panic!("expected agent")
        };
        assert_eq!(profile.instructions, "\u{1}".repeat(CHUNK));
        assert!(uploads.take(id, workspace).is_err());
    }

    #[test]
    fn abort_expiry_conflict_and_corruption_cannot_publish() {
        let uploads = Uploads::default();
        let workspace = Uuid::new_v4();
        let id = start(&uploads, workspace, b"{}");
        uploads.abort(id);
        assert!(uploads.write(id, 0, "e30=").is_err());
        let id = start(&uploads, workspace, b"{}");
        uploads.0.lock().unwrap().get_mut(&id).unwrap().expires = Instant::now();
        uploads.expire();
        assert!(uploads.write(id, 0, "e30=").is_err());
        let id = start(&uploads, workspace, b"{}");
        assert!(uploads.take(id, workspace).is_err());
        let bytes = br#"{"kind":"skill_delete","name":"one"}"#;
        for (target, data, transfer) in [
            (Uuid::new_v4(), bytes.as_slice(), false),
            (
                workspace,
                br#"{"kind":"skill_delete","name":"two"}"#.as_slice(),
                false,
            ),
            (workspace, bytes.as_slice(), true),
        ] {
            let id = start(&uploads, workspace, bytes);
            assert!(uploads.write(id, 0, &STANDARD.encode(data)).is_ok());
            assert!(
                uploads
                    .take(id, target)
                    .and_then(|upload| upload.decode(transfer))
                    .is_err()
            );
        }
        let id = start(&uploads, workspace, b"{}");
        assert!(uploads.write(id, 0, "e30=").is_ok());
        assert!(
            uploads
                .take(id, workspace)
                .and_then(|upload| upload.decode(false))
                .is_err()
        );
    }

    #[test]
    fn workspace_model_upload_decodes_context_window_from_wire() {
        let uploads = Uploads::default();
        let workspace = Uuid::new_v4();
        let data = br#"{"kind":"config","mutation":{"unit":"model","id":"example","authored":{
          "provider":"example","id":"flash","context_window":"128000","max_output_tokens":64000,
          "capabilities":{"input_modalities":["text"],"output_modalities":["text"]}
        }}}"#;
        let id = start(&uploads, workspace, data);
        uploads.write(id, 0, &STANDARD.encode(data)).unwrap();
        let (_, mutation) = uploads.take(id, workspace).unwrap().decode(false).unwrap();
        assert_eq!(
            serde_json::to_value(mutation).unwrap()["mutation"]["authored"]["context_window"],
            128000
        );
    }

    #[test]
    fn scratch_is_an_active_budget_released_by_abort() {
        let uploads = Uploads::default();
        let workspace = Uuid::new_v4();
        let begin = |length| uploads.begin(workspace, "revision".into(), length, "0".repeat(64));
        let maximum = usize::try_from(SCRATCH_BYTES).unwrap();
        assert_eq!(begin(0).unwrap_err().code, "invalid");
        assert_eq!(begin(maximum + 1).unwrap_err().code, "invalid");
        let id = begin(maximum).expect("full scratch budget");
        assert_eq!(begin(1).unwrap_err().code, "busy");
        uploads.abort(id);
        let ids: Vec<_> = (0..super::super::MAX_PENDING)
            .map(|_| begin(1).unwrap())
            .collect();
        assert_eq!(begin(1).unwrap_err().code, "busy");
        for id in ids {
            uploads.abort(id);
        }
        assert!(begin(maximum).is_ok());
    }
}
