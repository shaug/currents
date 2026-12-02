//! Real C05 fixtures for C04 multi-operation closure qualification.
//!
//! Callers supply the actual empty native head, persist each returned batch with
//! its records and manifest, then advance from the resulting storage commit.
use currents_accounting::AccountingAdapter;
use currents_types::{
    accounting::{
        AccountingBatchV1, AccountingExpectationsV1, AccountingIndexV1, BookkeepingFallbackV1,
        DateConversionPolicyV1, DateConversionV1, FrozenNativeOperationV1,
    },
    amount::Amount,
    commands::{AccountingIntent, DomainCommitV1, MetadataDeclarationV1, NativeHead, NoEffectV1},
    ids::{AccountId, Count, Fraction, Id, RecognitionId, UnitId},
    ledger::{
        AccountClass, AccountComponentV1, CorrectionV1, Lifecycle, NormalSign, PostingV1,
        RecognitionKind, RecognitionV1, UnitCatalogV1, UnitDefinition, UnitKind,
    },
    policy::{DatePolicyReferenceV1, OwnershipV1},
    records::{AuthoritativeRecordV1, RevisionV1},
    state::DomainState,
    time::{DateBasis, DateScope, SourceValue, TemporalValue},
};

pub const RECOGNITION_COUNT: usize = 600;

/// Keep every fixture identifier away from the command and manifest identifiers
/// chosen by the integration test, and keep each record family disjoint.
pub fn id<T: Id>(n: u128) -> T {
    T::new(uuid::Uuid::from_u128(
        0xc007_0000_0000_0000_0000_0000_0000_0000 | n,
    ))
    .unwrap()
}

pub fn initial_state(empty_native_head: NativeHead) -> DomainState {
    DomainState::new(AccountingIndexV1::empty(empty_native_head))
}

fn date(text: &str) -> TemporalValue {
    serde_json::from_value(serde_json::json!({
        "kind": "Date", "civil": text, "original_text": text
    }))
    .unwrap()
}

fn policy() -> DateConversionPolicyV1 {
    DateConversionPolicyV1 {
        id: id(900),
        revision: RevisionV1 {
            identity: id(900),
            version: 1,
            prior: None,
        },
        conversion: DateConversionV1::CivilOnly,
        bookkeeping: BookkeepingFallbackV1::Explicit,
    }
}

fn account(n: u128, class: AccountClass) -> AccountComponentV1 {
    AccountComponentV1 {
        id: id(n + 100),
        account_id: id::<AccountId>(n),
        account_class: class,
        unit_id: id::<UnitId>(1),
        normal_sign: NormalSign::Debit,
        aliases: vec![],
        ownership: OwnershipV1 {
            account_id: id::<AccountId>(n),
            share: Fraction::ONE,
        },
        coverage: vec![],
        opening_boundary: SourceValue::Unknown,
        overlapping_components: vec![],
        lifecycle: Lifecycle::Open,
        display_name: format!("Synthetic closure {class:?}"),
    }
}

/// The date policy, unit catalog and account components are authority records,
/// not merely native declarations, so later recognition references resolve.
pub fn metadata(state: &DomainState) -> (AccountingBatchV1, Vec<AuthoritativeRecordV1>) {
    let unit = UnitDefinition {
        id: id::<UnitId>(1),
        exponent: 2,
        native_code: "USD".into(),
        kind: UnitKind::Currency,
    };
    let accounts = vec![
        account(2, AccountClass::Expense),
        account(3, AccountClass::Asset),
    ];
    let batch = AccountingAdapter::freeze(
        &AccountingIntent::MetadataDeclaration(MetadataDeclarationV1 {
            accounts: accounts.clone(),
            units: vec![unit.clone()],
        }),
        state,
    )
    .unwrap();
    let mut records = vec![
        AuthoritativeRecordV1::DateConversionPolicy(policy()),
        AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
            id: id(4),
            revision: RevisionV1::first(id(4)),
            units: vec![unit],
        }),
    ];
    records.extend(
        accounts
            .into_iter()
            .map(AuthoritativeRecordV1::AccountComponent),
    );
    (batch, records)
}

fn recognition(position: usize, replacement: bool) -> RecognitionV1 {
    let offset = position as u128;
    let recognition_base = if replacement { 0x2000 } else { 0x1000 };
    let posting_base = if replacement { 0x20000 } else { 0x10000 };
    let amount = if replacement { 200 } else { 100 } + position as i128;
    RecognitionV1 {
        id: id::<RecognitionId>(recognition_base + offset),
        lineage: id(0x3000 + offset),
        postings: vec![
            PostingV1 {
                id: id(posting_base + 2 * offset),
                account_id: id::<AccountId>(2),
                amount: Amount::new(amount, 2, id::<UnitId>(1)).unwrap(),
                effective: date("2024-06-30"),
                posting: date("2024-07-02"),
            },
            PostingV1 {
                id: id(posting_base + 2 * offset + 1),
                account_id: id::<AccountId>(3),
                amount: Amount::new(-amount, 2, id::<UnitId>(1)).unwrap(),
                effective: date("2024-06-30"),
                posting: date("2024-07-02"),
            },
        ],
        kind: if replacement {
            RecognitionKind::Replacement
        } else {
            RecognitionKind::Activity
        },
        evidence_allocations: vec![],
        leg_ids: vec![],
        scope: DateScope {
            start: None,
            end: None,
            basis: DateBasis::Effective,
        },
        bookkeeping_date: date("2024-07-02"),
        date_policy: DatePolicyReferenceV1 {
            identity: policy().id,
            version: 1,
        },
    }
}

/// Combine already-frozen C05 operations at their shared committed prefix and
/// bind their generated documents to the aggregate decision digest. This never
/// constructs native operations or modifies the replay index.
fn combine(state: &DomainState, operations: Vec<FrozenNativeOperationV1>) -> AccountingBatchV1 {
    let mut batch = AccountingAdapter::freeze(
        &AccountingIntent::NoEffect(NoEffectV1 {
            reason: "Synthetic closure composition".into(),
        }),
        state,
    )
    .unwrap();
    batch.operations = operations;
    batch.result_expectations = AccountingExpectationsV1 {
        native_operation_count: Count(batch.operations.len() as u64),
        financial_entry_count: Count(
            batch
                .operations
                .iter()
                .filter(|operation| matches!(operation, FrozenNativeOperationV1::Entry(_)))
                .count() as u64,
        ),
    };
    batch.decision_digest = AccountingAdapter::prebinding_digest(&batch).unwrap();
    for operation in &mut batch.operations {
        if let FrozenNativeOperationV1::Entry(entry) = operation {
            entry.generated_document = batch.decision_digest;
        }
    }
    AccountingAdapter::validate_limits(&batch).unwrap();
    batch
}

pub fn originals(state: &DomainState) -> (AccountingBatchV1, Vec<AuthoritativeRecordV1>) {
    let mut operations = Vec::with_capacity(RECOGNITION_COUNT);
    let mut records = Vec::with_capacity(RECOGNITION_COUNT);
    for position in 0..RECOGNITION_COUNT {
        let recognition = recognition(position, false);
        let batch = AccountingAdapter::freeze(
            &AccountingIntent::Recognitions(vec![recognition.clone()]),
            state,
        )
        .unwrap();
        operations.extend(batch.operations);
        records.push(AuthoritativeRecordV1::Recognition(recognition));
    }
    (combine(state, operations), records)
}

/// Freeze every correction against replayed originals, then order all reversals
/// before all replacements to exercise the 600-operation native chunk boundary.
pub fn correction(state: &DomainState) -> (AccountingBatchV1, Vec<AuthoritativeRecordV1>) {
    let mut reversals = Vec::with_capacity(RECOGNITION_COUNT);
    let mut replacements = Vec::with_capacity(RECOGNITION_COUNT);
    let mut records = Vec::with_capacity(RECOGNITION_COUNT);
    for position in 0..RECOGNITION_COUNT {
        let replacement = recognition(position, true);
        let batch = AccountingAdapter::freeze(
            &AccountingIntent::Corrections(vec![CorrectionV1 {
                active_recognition: recognition(position, false).id,
                replacement: vec![replacement.clone()],
                remapping: vec![],
                reason: format!("Synthetic closure correction {position}"),
            }]),
            state,
        )
        .unwrap();
        assert_eq!(batch.operations.len(), 2);
        for operation in batch.operations {
            match &operation {
                FrozenNativeOperationV1::Entry(entry) if entry.reverses.is_some() => {
                    reversals.push(operation);
                }
                FrozenNativeOperationV1::Entry(_) => replacements.push(operation),
                _ => panic!("correction must contain only financial entries"),
            }
        }
        records.push(AuthoritativeRecordV1::Recognition(replacement));
    }
    assert_eq!(reversals.len(), RECOGNITION_COUNT);
    assert_eq!(replacements.len(), RECOGNITION_COUNT);
    reversals.extend(replacements);
    (combine(state, reversals), records)
}

/// Advance only from the real commit returned by storage, then hold its
/// records. A fresh replay uses the persisted manifest's instruction bytes
/// with the same production API.
pub fn advance(state: &mut DomainState, committed: &DomainCommitV1, batch: &AccountingBatchV1) {
    AccountingAdapter::advance_index(
        state,
        committed,
        &AccountingAdapter::instruction_bytes(batch).unwrap(),
    )
    .unwrap();
    hold(state, committed);
}

/// Write the commit's records into `state`, as replay does, so a later batch
/// finds the date policy the metadata commit declares.
pub fn hold(state: &mut DomainState, committed: &DomainCommitV1) {
    for record in &committed.records {
        state.records_mut().insert(record.id(), record.clone());
    }
}

/// CUR015's approved public intent, not fixture-side concatenation of batches.
pub fn association_corrections(
    state: &DomainState,
) -> (AccountingBatchV1, Vec<AuthoritativeRecordV1>) {
    let mut corrections = Vec::new();
    let mut records = Vec::new();
    for position in 0..RECOGNITION_COUNT {
        let replacement = recognition(position, true);
        corrections.push(CorrectionV1 {
            active_recognition: recognition(position, false).id,
            replacement: vec![replacement.clone()],
            remapping: vec![],
            reason: "Synthetic explicit association remap".into(),
        });
        records.push(AuthoritativeRecordV1::Recognition(replacement));
    }
    let batch =
        AccountingAdapter::freeze(&AccountingIntent::Corrections(corrections), state).unwrap();
    (batch, records)
}

pub fn association_initial(state: &DomainState) -> (AccountingBatchV1, Vec<AuthoritativeRecordV1>) {
    let recognitions: Vec<_> = (0..1200)
        .map(|position| {
            let mut r = recognition(position, false);
            if position.is_multiple_of(2) {
                for posting in &mut r.postings {
                    posting.effective = date("2024-07-01");
                }
            }
            r
        })
        .collect();
    let batch =
        AccountingAdapter::freeze(&AccountingIntent::Recognitions(recognitions.clone()), state)
            .unwrap();
    (
        batch,
        recognitions
            .into_iter()
            .map(AuthoritativeRecordV1::Recognition)
            .collect(),
    )
}
