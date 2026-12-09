//! Synthetic commit parts that several storage tests share: a committed
//! command result and an import receipt for staged evidence.
use currents_types::{
    evidence::{ContentReferenceV1, ImportReceiptV1, ImportResult, SourceIdentityV1},
    ids::{CommandId, Count, Digest, Id},
    records::AuthoritativeRecordV1,
    results::{CommandResultV1, CommandState, EffectsV1},
    time::SourceValue,
};
use sha2::{Digest as _, Sha256};

fn id<T: Id>(n: u128) -> T {
    T::new(uuid::Uuid::from_u128(n)).unwrap()
}
pub fn command(n: u128) -> CommandResultV1 {
    CommandResultV1 {
        command_id: id::<CommandId>(n),
        digest: Digest(Sha256::digest(n.to_be_bytes()).into()),
        state: CommandState::Committed,
        commit: None,
        effects: EffectsV1 {
            records: vec![],
            accounts: vec![],
            amounts: vec![],
            invalidations: vec![],
        },
        health: vec![],
        rule_runs: vec![],
    }
}
pub fn receipt(n: u128, digest: Digest, size: usize, complete: bool) -> AuthoritativeRecordV1 {
    AuthoritativeRecordV1::ImportReceipt(ImportReceiptV1 {
        id: id(n),
        source: SourceIdentityV1 {
            source: "synthetic".into(),
            connection_id: id(999),
            device_id: None,
        },
        adapter_version: "1".into(),
        parser_version: "1".into(),
        requested_coverage: vec![],
        reported_coverage: vec![],
        received_time: serde_json::from_str("\"2026-01-01T00:00:00Z\"").unwrap(),
        result: if complete {
            ImportResult::Complete
        } else {
            ImportResult::Truncated
        },
        cursor: SourceValue::Known(format!("cursor-{n}")),
        contents: vec![ContentReferenceV1 {
            digest,
            byte_count: Count(size as u64),
            media_type: "text/plain".into(),
        }],
    })
}
