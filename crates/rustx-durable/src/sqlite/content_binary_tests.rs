use super::*;
use crate::SqliteConversationStore;
use crate::artifacts::ArtifactStore;
use crate::{CanonicalStore, ObservationStore};
use rustx_types::message::content::FileReference;
use rustx_types::message::types::{
    ContentBlockIndex, InboundKind, UserContentBlock, UserMessageBlock, UserSource,
};
use rustx_types::runtime::identity::MessageId;
use std::io::{Seek as _, Write as _};

impl BinaryFixture {
    fn new(length: usize) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let conversation = ConversationId::generate();
        let artifacts = ArtifactStore::new(conversation.clone(), directory.path()).unwrap();
        let artifact = artifacts.create_artifact().unwrap();
        let bytes = (0..length)
            .map(|index| u8::try_from(index % 251).unwrap())
            .collect::<Vec<_>>();
        let mut writer = artifacts.open_writer(&artifact).unwrap();
        writer.write_all(&bytes).unwrap();
        writer.finish().unwrap();
        let store =
            SqliteConversationStore::open(conversation, &directory.path().join("binary.sqlite"))
                .unwrap();
        store
            .initialize(&[MessageBlock::User(UserMessageBlock {
                id: MessageId::new("binary-integrity-owner"),
                content: vec![UserContentBlock::File(FileReference {
                    artifact_id: artifact.clone(),
                    name: None,
                    mime_type: None,
                    description: None,
                })],
                source: UserSource::Human,
                kind: InboundKind::Message,
                timestamp: None,
            })])
            .unwrap();
        let reference = store
            .content_descriptor(
                &Source::CanonicalMessageBlock {
                    component: CanonicalContentComponent::Payload,
                    locator: CanonicalContentLocator::ByLedgerPosition { position: 1 },
                    block_index: ContentBlockIndex::new(0),
                },
                Rep::BinaryBytes,
            )
            .unwrap()
            .unwrap();
        Self {
            directory,
            store,
            reference,
            artifact,
            bytes,
        }
    }

    fn overwrite(&self, offset: u64, bytes: &[u8]) {
        let path = self
            .directory
            .path()
            .join(format!("{}.bin", self.artifact.as_str()));
        let mut file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.seek(std::io::SeekFrom::Start(offset)).unwrap();
        file.write_all(bytes).unwrap();
        file.sync_all().unwrap();
        assert_eq!(file.metadata().unwrap().len(), self.reference.readable_end);
    }
}

#[test]
fn binary_content_reference_rejects_same_length_external_modification_after_reopen() {
    let fixture = BinaryFixture::new(3 * 65_536 + 17);
    let chunk = fixture
        .store
        .content_read(&fixture.reference, 65_536 + 7, 5)
        .unwrap();
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(chunk.data_base64)
            .unwrap(),
        fixture.bytes[65_536 + 7..65_536 + 12]
    );
    fixture.overwrite(65_536 + 7, b"other");
    assert!(
        fixture
            .store
            .content_read(&fixture.reference, 65_536 + 7, 5)
            .is_err(),
        "same ContentRef must never return externally replaced bytes"
    );
    let reopened = SqliteConversationStore::open(
        fixture.reference.conversation_id.clone(),
        &fixture.directory.path().join("binary.sqlite"),
    )
    .unwrap();
    assert!(
        reopened
            .content_read(&fixture.reference, 65_536 + 7, 5)
            .is_err()
    );
}

#[test]
fn binary_range_checks_only_intersecting_sealed_blocks() {
    let fixture = BinaryFixture::new(3 * 65_536 + 17);
    let read = |offset, max| fixture.store.content_read(&fixture.reference, offset, max);
    for offset in [0, 1, 65_535, fixture.bytes.len() - 1, fixture.bytes.len()] {
        let chunk = read(offset as u64, 16).unwrap();
        let end = (offset + 16).min(fixture.bytes.len());
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(chunk.data_base64)
                .unwrap(),
            fixture.bytes[offset..end]
        );
    }
    fixture.overwrite(2 * 65_536, b"external bytes");
    read(0, 16).unwrap();
    read(fixture.reference.readable_end, 16).unwrap();
    assert!(read(2 * 65_536 - 1, 2).is_err());
}

#[test]
fn binary_export_reads_each_aligned_body_block_once() {
    use crate::artifacts::RANGE_BODY_BYTES;
    let fixture = BinaryFixture::new(8 * 1024 * 1024);
    RANGE_BODY_BYTES.set(0);
    let mut offset = 0;
    for page in fixture.bytes.chunks(65_536) {
        let chunk = fixture
            .store
            .content_read(&fixture.reference, offset, CONTENT_READ_MAX_BYTES)
            .unwrap();
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(chunk.data_base64)
                .unwrap(),
            page
        );
        offset = chunk.end_offset;
        assert_eq!(RANGE_BODY_BYTES.get() as u64, offset);
        assert_eq!(chunk.complete, offset == fixture.reference.readable_end);
    }
    assert_eq!(offset, fixture.reference.readable_end);
}

#[test]
fn binary_empty_value_and_invalid_ranges_preserve_content_contract() {
    let fixture = BinaryFixture::new(0);
    let chunk = fixture
        .store
        .content_read(&fixture.reference, 0, 65_536)
        .unwrap();
    assert_eq!(chunk.data_base64, "");
    assert!(chunk.next_offset.is_none());
    for (offset, maximum) in [(1, 1), (0, 0), (0, 65_537)] {
        assert!(matches!(
            fixture
                .store
                .content_read(&fixture.reference, offset, maximum),
            Err(ConversationStoreError::InvalidContentRange)
        ));
    }
}

struct BinaryFixture {
    directory: tempfile::TempDir,
    store: SqliteConversationStore,
    reference: ContentRef,
    artifact: ArtifactId,
    bytes: Vec<u8>,
}
