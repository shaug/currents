//! Every posting view of the accounting index gives what a walk of its
//! entries gives, through any sequence of writes.
use currents_types::{
    accounting::{
        AccountingIndexV1, BookkeepingFallbackV1, DateConversionPolicyV1, DateConversionV1,
        FrozenEntryV1, FrozenPostingV1,
    },
    amount::Amount,
    commands::NativeHead,
    ids::{AccountId, Digest, Id, PostingId, RecognitionId},
    ledger::{PostingV1, UnitDefinition, UnitKind},
    records::RevisionV1,
    time::TemporalValue,
};
use proptest::prelude::*;

fn id<T: Id>(n: u128) -> T {
    T::new(uuid::Uuid::from_u128(n)).unwrap()
}

/// The entry of recognition `n` with one posting per `(posting, account)`
/// pair: posting ID `100 + posting` to account `200 + account`.
fn entry(n: u128, postings: &[(u128, u128)]) -> FrozenEntryV1 {
    let day: TemporalValue = serde_json::from_value(
        serde_json::json!({"kind": "Date", "civil": "2026-11-09", "original_text": "synthetic"}),
    )
    .unwrap();
    let unit = UnitDefinition {
        id: id(1),
        exponent: 0,
        native_code: "USD".into(),
        kind: UnitKind::Currency,
    };
    FrozenEntryV1 {
        recognition_id: id(n),
        key: format!("synthetic/{n}"),
        booking_date: "2026-11-09".into(),
        value_date: "2026-11-09".into(),
        postings: postings
            .iter()
            .map(|(posting, account)| FrozenPostingV1 {
                original: PostingV1 {
                    id: id(100 + posting),
                    account_id: id(200 + account),
                    amount: Amount::new(1, 0, unit.id).unwrap(),
                    effective: day.clone(),
                    posting: day.clone(),
                },
                native_coefficient: "1".into(),
                path: format!("synthetic/{account}"),
                unit: unit.clone(),
            })
            .collect(),
        date_policy: DateConversionPolicyV1 {
            id: id(1),
            revision: RevisionV1 {
                identity: id(1),
                version: 1,
                prior: None,
            },
            conversion: DateConversionV1::CivilOnly,
            bookkeeping: BookkeepingFallbackV1::Effective,
        },
        generated_document: Digest([0; 32]),
        reverses: None,
    }
}

#[derive(Clone, Debug)]
enum Write {
    Record(u128, Vec<(u128, u128)>),
    Remove(u128),
    Reverse(u128),
    Restore(u128),
}
fn write() -> impl Strategy<Value = Write> {
    prop_oneof![
        (1..8u128, prop::collection::vec((0..12u128, 0..4u128), 0..4))
            .prop_map(|(n, postings)| Write::Record(n, postings)),
        (1..8u128).prop_map(Write::Remove),
        (1..8u128).prop_map(Write::Reverse),
        (1..8u128).prop_map(Write::Restore),
    ]
}

/// Each recognition's postings to `account`, by a walk of every entry.
fn walk(
    index: &AccountingIndexV1,
    account: AccountId,
    live: bool,
) -> Vec<(RecognitionId, &PostingV1)> {
    let mut found = vec![];
    for (id, entries) in &index.recognitions {
        if live && index.reversed.contains(id) {
            continue;
        }
        for posting in entries.iter().flat_map(|e| &e.postings) {
            if posting.original.account_id == account {
                found.push((*id, &posting.original));
            }
        }
    }
    found
}

fn assert_views_match_a_walk(index: &AccountingIndexV1) {
    for account in 0..5 {
        let account: AccountId = id(200 + account);
        assert_eq!(
            index.recognitions.posting_to(account).collect::<Vec<_>>(),
            walk(index, account, false)
        );
        assert_eq!(
            index.live_postings(account).collect::<Vec<_>>(),
            walk(index, account, true)
        );
    }
    for posting in 0..13 {
        let posting: PostingId = id(100 + posting);
        assert_eq!(
            index.recognitions.holds_posting(posting),
            index
                .recognitions
                .values()
                .flatten()
                .flat_map(|e| &e.postings)
                .any(|p| p.original.id == posting)
        );
    }
}

proptest! {
    #[test]
    fn posting_views_match_a_walk_of_every_entry(writes in prop::collection::vec(write(), 0..40)) {
        let mut index = AccountingIndexV1::empty(NativeHead {
            semantics_version: 1,
            checkpoint: Digest([0; 32]),
        });
        for write in writes {
            match write {
                Write::Record(n, postings) => {
                    let entry = entry(n, &postings);
                    let ids: Vec<_> = entry.postings.iter().map(|p| p.original.id).collect();
                    let fresh = !index.recognitions.contains_key(&id(n))
                        && ids.iter().enumerate().all(|(i, posting)| {
                            !ids[..i].contains(posting) && !index.recognitions.holds_posting(*posting)
                        });
                    let before = index.recognitions.clone();
                    prop_assert_eq!(index.recognitions.record(entry), fresh);
                    if !fresh {
                        prop_assert_eq!(&index.recognitions, &before);
                    }
                }
                Write::Remove(n) => {
                    index.recognitions.remove(&id(n));
                }
                Write::Reverse(n) => {
                    index.reversed.insert(id(n));
                }
                Write::Restore(n) => {
                    index.reversed.remove(&id(n));
                }
            }
            assert_views_match_a_walk(&index);
            assert_views_match_a_walk(&index.clone());
        }
    }
}
