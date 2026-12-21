//! Every typed read of a record set gives what a scan of every record
//! gives, through any sequence of writes.
#[path = "../../currents-domain/tests/support/refusal.rs"]
mod refusal;
use currents_types::{
    accounting::{AccountingIndex, IndexStep},
    errors::EngineError,
    evidence::{
        AddressedParseProductV1, ImportReceiptV1, ImportResult, ObservationKind,
        ObservationVersionV1, ParseProductV1, ReportedFieldV1, SourceIdentityV1,
    },
    ids::{
        AccountId, AssociationId, AssumptionId, CommitSeq, CommitmentId, Digest, FacetId, Id,
        LegId, ObservationId, RecognitionId, RecordId, ReviewId, UnitCatalogId,
    },
    ledger::{AccountingSegmentV1, FinancialEventV1, FinancialLegV1, RecognitionV1, UnitCatalogV1},
    planning::ForecastAssumptionV1,
    policy::{DatasetDefinitionV1, DatasetPolicyV1, GoverningPolicyV1, SetDatasetPolicyV1},
    recognition::ActivityAdoptionV1,
    records::{AuthoritativeRecordV1, ReviewDisposition, ReviewRecordV1, RevisionV1},
    results::{CommandResultV1, CommandState, DomainCommitV1, EffectsV1, NativeHead},
    state::{DomainState, Kind, KindId, RecordKind, Records, Revised},
    time::{SourceValue, TemporalValue},
};
use proptest::prelude::*;
use refusal::refuses;
use std::collections::BTreeSet;

fn uuid(n: u128) -> uuid::Uuid {
    uuid::Uuid::from_u128(n)
}
fn id<T: Id>(n: u128) -> T {
    T::new(uuid(n)).unwrap()
}

fn one() -> serde_json::Value {
    serde_json::json!("00000000-0000-0000-0000-000000000001")
}
fn amount() -> serde_json::Value {
    serde_json::json!({"coefficient": "1", "scale": 1, "unit_id": one()})
}
fn interpretation() -> serde_json::Value {
    serde_json::json!({"authority": "Owner", "evidence": [], "kind": "Interpretation", "reason": "synthetic"})
}
/// A binding of facet `2000 + facet`.
fn binding(facet: u128) -> serde_json::Value {
    serde_json::json!({"observation": one(), "parse_product": one(), "facet": uuid(2000 + facet), "amount": amount()})
}

/// An adoption under `n` that binds facet `2000 + facet`: a pending one
/// through its facets, or a posted one through its opening's inclusion map.
fn adoption(n: u128, opening: bool, facet: u128) -> AuthoritativeRecordV1 {
    let (status, facets) = if opening {
        let status = serde_json::json!({"kind": "Posted", "value": {
            "recognition": one(),
            "kind": {"kind": "Opening", "value": {
                "segment_id": one(),
                "component_id": one(),
                "amount": amount(),
                "cutoff": {"civil": "2026-11-09", "kind": "Date", "original_text": "synthetic"},
                "evidence": binding(9),
                "included_activity": [binding(facet)],
            }},
        }});
        (status, serde_json::json!([]))
    } else {
        let facets = serde_json::json!([{"leg_id": one(), "source": binding(facet)}]);
        (serde_json::json!({"kind": "Pending"}), facets)
    };
    serde_json::from_value(serde_json::json!({"kind": "ActivityAdoption", "value": {
        "event_id": one(),
        "facets": facets,
        "governing_policy": {"identity": one(), "version": 1},
        "id": uuid(n),
        "interpretation": interpretation(),
        "legs": [],
        "status": status,
    }}))
    .unwrap()
}

/// A recognition under `n` that allocates facet `2000 + facet` and lists
/// leg `1 + facet`.
fn recognition(n: u128, facet: u128) -> AuthoritativeRecordV1 {
    let day =
        serde_json::json!({"civil": "2026-11-09", "kind": "Date", "original_text": "synthetic"});
    serde_json::from_value(serde_json::json!({"kind": "Recognition", "value": {
        "id": uuid(n),
        "lineage": one(),
        "postings": [],
        "kind": "Activity",
        "evidence_allocations": [{"observation": one(), "facet": uuid(2000 + facet), "amount": amount()}],
        "leg_ids": [uuid(1 + facet)],
        "scope": {"start": null, "end": null, "basis": "Effective"},
        "bookkeeping_date": day,
        "date_policy": {"identity": one(), "version": 1},
    }}))
    .unwrap()
}

/// An association revision under `n` of the family whose identity is
/// `1 + facet`, at version `20 - n`, that allocates facet `2000 + facet`.
fn revision(n: u128, facet: u128) -> AuthoritativeRecordV1 {
    serde_json::from_value(serde_json::json!({"kind": "AssociationRevision", "value": {
        "id": uuid(n),
        "revision": {"identity": uuid(1 + facet), "version": 20 - u32::try_from(n).unwrap(), "prior": null},
        "kind": "Transfer",
        "legs": [],
        "allocations": [{"source": binding(facet), "leg": one(), "allocated": amount(), "mode": "Corroborating"}],
        "captured_allocations": [],
        "recognitions": [],
        "residuals": [],
        "superseded_adoptions": [],
        "survivor": null,
        "retired_recognitions": [],
        "interpretation": interpretation(),
        "governing_policy": {"identity": one(), "version": 1},
    }}))
    .unwrap()
}

/// A commitment revision under `n` of the commitment whose identity is
/// `1 + version`. Its version falls as `n` rises, so version order is not ID
/// order.
fn commitment(n: u128, version: u128) -> AuthoritativeRecordV1 {
    let records: Vec<AuthoritativeRecordV1> =
        serde_json::from_str(include_str!("../../../fixtures/contracts/v1/records.json")).unwrap();
    let mut c = records
        .into_iter()
        .find_map(|r| match r {
            AuthoritativeRecordV1::Commitment(c) => Some(c),
            _ => None,
        })
        .unwrap();
    c.id = id(n);
    c.revision.identity = id(1 + version);
    c.revision.version = 20 - u32::try_from(n).unwrap();
    AuthoritativeRecordV1::Commitment(c)
}

fn reported(name: &str, value: SourceValue<String>) -> ReportedFieldV1 {
    ReportedFieldV1 {
        name: name.into(),
        value,
    }
}

/// Source `n`: connection `3000 + n`.
fn source(n: u128) -> SourceIdentityV1 {
    SourceIdentityV1 {
        source: "synthetic".into(),
        connection_id: id(3000 + n),
        device_id: None,
    }
}

/// An observation version under `n` from source `version` that revises the
/// observation whose identity is `1 + version`, with the original IDs
/// `shared` and `id-{version}`. Its version falls as `n` rises. It reports
/// `kind` as `movement`, `row` as `row-{version}` and a missing `memo`.
fn observation(n: u128, version: u128) -> AuthoritativeRecordV1 {
    AuthoritativeRecordV1::ObservationVersion(ObservationVersionV1 {
        id: id(n),
        revision: RevisionV1 {
            identity: id(1 + version),
            version: 20 - u32::try_from(n).unwrap(),
            prior: Some(id(1 + version)),
        },
        source: source(version),
        original_ids: vec!["shared".into(), format!("id-{version}")],
        sanitized_representation: "synthetic".into(),
        reported_fields: vec![
            reported("kind", SourceValue::Known("movement".into())),
            reported("row", SourceValue::Known(format!("row-{version}"))),
            reported("memo", SourceValue::Missing),
        ],
        temporal: TemporalValue::Unknown {
            original_text: "synthetic".into(),
        },
        semantic_kind: ObservationKind::Movement,
        tombstone_of: None,
        content_digest: Digest([0; 32]),
    })
}

/// The fields of a leg under `n` on account `3000 + version` that allocates
/// observation `1 + version`.
fn leg_fields(n: u128, version: u128) -> serde_json::Value {
    let day = serde_json::json!({"kind": "Unknown", "original_text": "synthetic"});
    serde_json::json!({
        "id": uuid(n),
        "event_id": one(),
        "account_id": uuid(3000 + version),
        "movement": amount(),
        "allocations": [{"observation": uuid(1 + version), "facet": one(), "amount": amount()}],
        "effective": day,
        "posting": day,
    })
}

/// A leg under `n` on account `3000 + version` that allocates observation
/// `1 + version`.
fn leg(n: u128, version: u128) -> AuthoritativeRecordV1 {
    serde_json::from_value(
        serde_json::json!({"kind": "FinancialLeg", "value": leg_fields(n, version)}),
    )
    .unwrap()
}

/// A `T` decodes from `fields` and serializes back to exactly those fields,
/// and decoding fails when `fields` also holds any of `foreign`.
fn holds_only<T>(fields: serde_json::Value, foreign: &[(&str, serde_json::Value)])
where
    T: serde::Serialize + serde::de::DeserializeOwned + std::fmt::Debug,
{
    let record: T = serde_json::from_value(fields.clone()).unwrap();
    assert_eq!(serde_json::to_value(&record).unwrap(), fields);
    for (name, value) in foreign {
        let mut with = fields.clone();
        with.as_object_mut()
            .unwrap()
            .insert((*name).into(), value.clone());
        let error = serde_json::from_value::<T>(with).unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&format!("unknown field `{name}`")),
            "{name}: {error}"
        );
    }
}

#[test]
fn an_event_holds_only_its_id_and_legs() {
    let event = serde_json::json!({"id": one(), "legs": [one()]});
    let interpretation = serde_json::json!({"state": "Known", "value": interpretation()});
    holds_only::<FinancialEventV1>(event, &[("interpretation", interpretation)]);
}

#[test]
fn a_leg_holds_no_interpretation_or_residual() {
    let interpretation = serde_json::json!({"state": "Known", "value": interpretation()});
    let residual = serde_json::json!({"state": "Absent"});
    holds_only::<FinancialLegV1>(
        leg_fields(1, 0),
        &[
            ("interpretation", interpretation),
            ("unresolved_residual", residual),
        ],
    );
}

#[test]
fn a_segment_holds_no_residual_disposition() {
    let segment = serde_json::json!({
        "id": one(),
        "component": one(),
        "prior_segment": null,
        "opening": one(),
        "included_activity": [],
        "replacement_closure": [],
        "approved_accounts": [],
    });
    let disposition = serde_json::json!({"state": "Absent"});
    holds_only::<AccountingSegmentV1>(segment, &[("residual_disposition", disposition)]);
}

#[test]
fn a_dataset_holds_no_perimeter_commit_head_or_policy_versions() {
    let dataset = serde_json::json!({
        "id": one(),
        "household_timezone": {"state": "Known", "value": "Etc/UTC"},
        "household_calendar": {
            "timezone": "Etc/UTC",
            "timezone_data_version": "synthetic",
            "timezone_data": {"digest": "00".repeat(32), "byte_count": "1", "media_type": "application/tzif"},
        },
        "reporting_currency": one(),
        "unit_catalog": one(),
    });
    holds_only::<DatasetDefinitionV1>(
        dataset,
        &[
            ("ownership_perimeter", serde_json::json!([])),
            ("commit_head", serde_json::json!("1")),
            ("policy_versions", serde_json::json!({})),
        ],
    );
}

#[test]
fn a_dataset_policy_holds_only_its_id_and_revision() {
    let policy = serde_json::json!({
        "id": one(),
        "revision": {"identity": one(), "version": 1, "prior": null},
    });
    holds_only::<DatasetPolicyV1>(
        policy,
        &[
            ("policies", serde_json::json!({})),
            ("source_precedence", serde_json::json!([])),
            ("freshness_seconds", serde_json::json!("1")),
            ("opening_policy", one()),
            ("withholding_policy", one()),
        ],
    );
}

#[test]
fn a_policy_request_and_the_governing_policy_hold_no_timezone() {
    let request = serde_json::json!({
        "policy_id": one(),
        "prior_version": null,
        "effective_scope": {"start": null, "end": null, "basis": "Effective"},
        "ownership_perimeter": null,
        "source_priority": null,
        "freshness_thresholds": null,
        "reporting_currency": null,
    });
    holds_only::<SetDatasetPolicyV1>(request, &[("timezone", serde_json::Value::Null)]);
    let not_set = serde_json::json!({"state": "NotSet"});
    let governing = serde_json::json!({
        "ownership_perimeter": not_set,
        "source_priority": not_set,
        "freshness_thresholds": not_set,
        "reporting_currency": not_set,
    });
    holds_only::<GoverningPolicyV1>(governing, &[("timezone", not_set)]);
}

#[test]
fn no_record_has_the_ownership_perimeter_kind() {
    let perimeter = serde_json::json!({
        "kind": "OwnershipPerimeter",
        "value": {"id": one(), "ownership": []},
    });
    let error = serde_json::from_value::<AuthoritativeRecordV1>(perimeter).unwrap_err();
    assert!(error.to_string().contains("OwnershipPerimeter"), "{error}");
    let schema: serde_json::Value =
        serde_json::from_str(include_str!("../../../schemas/v1/contracts.json")).unwrap();
    let kinds: Vec<_> = schema["$defs"]["AuthoritativeRecordV1"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|variant| variant["properties"]["kind"]["const"].as_str().unwrap())
        .collect();
    assert!(kinds.contains(&"Dataset"), "{kinds:?}");
    assert!(!kinds.contains(&"OwnershipPerimeter"), "{kinds:?}");
}

/// An import receipt under `n` from source `version`.
fn receipt(n: u128, version: u128) -> AuthoritativeRecordV1 {
    AuthoritativeRecordV1::ImportReceipt(ImportReceiptV1 {
        id: id(n),
        source: source(version),
        adapter_version: "synthetic-file/1".into(),
        parser_version: "1".into(),
        requested_coverage: vec![],
        reported_coverage: vec![],
        received_time: serde_json::from_value(serde_json::json!("2026-12-01T00:00:00Z")).unwrap(),
        result: ImportResult::Complete,
        cursor: SourceValue::Absent,
        contents: vec![],
    })
}

/// A record of one of eleven kinds under `n`. A parse product reads
/// observation version `1000 + version`; an adoption, recognition or
/// association revision binds facet `2000 + version`; an observation version
/// or a receipt comes from source `version`; a leg is on account
/// `3000 + version`; a commitment, unit catalog, association revision or
/// observation version revises the record whose identity is `1 + version`, at
/// version `20 - n`.
fn record(n: u128, kind: u8, version: u128) -> AuthoritativeRecordV1 {
    match kind {
        10 => commitment(n, version),
        3 => adoption(n, false, version),
        4 => adoption(n, true, version),
        5 => recognition(n, version),
        6 => revision(n, version),
        7 => observation(n, version),
        8 => leg(n, version),
        9 => receipt(n, version),
        0 => AuthoritativeRecordV1::Review(ReviewRecordV1 {
            id: id(n),
            targets: vec![],
            disposition: ReviewDisposition::Reviewed,
            reason: "synthetic".into(),
        }),
        1 => AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
            id: id(n),
            revision: RevisionV1 {
                identity: id(1 + version),
                version: 20 - u32::try_from(n).unwrap(),
                prior: None,
            },
            units: vec![],
        }),
        _ => AuthoritativeRecordV1::AddressedParseProduct(AddressedParseProductV1 {
            id: id(n),
            product: ParseProductV1 {
                source_version_id: id(1000 + version),
                parser_id: "synthetic".into(),
                parser_version: "1".into(),
                facets: vec![],
            },
            balance_kinds: vec![],
        }),
    }
}

#[derive(Clone, Debug)]
enum Write {
    Insert(u128, u8, u128),
    Remove(u128),
    Change(u128, u8, u128),
    Retain(u128),
}
fn write() -> impl Strategy<Value = Write> {
    prop_oneof![
        (1..12u128, 0..11u8, 0..3u128).prop_map(|(n, k, v)| Write::Insert(n, k, v)),
        (1..12u128).prop_map(Write::Remove),
        (1..12u128, 0..11u8, 0..3u128).prop_map(|(n, k, v)| Write::Change(n, k, v)),
        (2..5u128).prop_map(Write::Retain),
    ]
}

fn scan<K: RecordKind>(records: &Records) -> Vec<&K> {
    records.values().filter_map(K::of).collect()
}
/// The revisions of the record `identity` names come by version, each with
/// the ID it is stored under, and its current revision is the latest one.
fn assert_revisions_match_scan<I: KindId>(records: &Records, identity: I)
where
    I::Record: Revised + PartialEq + std::fmt::Debug,
{
    let mut scanned: Vec<(RecordId, &I::Record)> = records
        .iter()
        .filter_map(|(id, record)| Some((*id, I::Record::of(record)?)))
        .filter(|(_, record)| record.revision().identity == identity)
        .collect();
    scanned.sort_by_key(|(_, record)| record.revision().version);
    let revisions: Vec<&I::Record> = scanned.iter().map(|(_, record)| *record).collect();
    assert_eq!(
        records.revision_entries(identity).collect::<Vec<_>>(),
        scanned
    );
    assert_eq!(records.revisions(identity).collect::<Vec<_>>(), revisions);
    assert_eq!(
        records.revisions(identity).rev().collect::<Vec<_>>(),
        revisions.iter().rev().copied().collect::<Vec<_>>()
    );
    assert_eq!(records.current(identity), revisions.last().copied());
}
/// Whether `record` binds `facet`, read from the record itself.
fn binds(record: &AuthoritativeRecordV1, facet: FacetId) -> bool {
    match record {
        AuthoritativeRecordV1::ActivityAdoption(a) => {
            a.facets.iter().any(|f| f.source.facet == facet)
                || a.opening()
                    .is_some_and(|o| o.included_activity.iter().any(|s| s.facet == facet))
        }
        AuthoritativeRecordV1::Recognition(r) => {
            r.evidence_allocations.iter().any(|e| e.facet == facet)
        }
        AuthoritativeRecordV1::AssociationRevision(r) => {
            r.allocations.iter().any(|e| e.source.facet == facet)
        }
        _ => false,
    }
}
fn assert_reads_match_scan(records: &Records) {
    assert_eq!(
        records.of::<ReviewRecordV1>().collect::<Vec<_>>(),
        scan(records)
    );
    assert_eq!(
        records.of::<UnitCatalogV1>().collect::<Vec<_>>(),
        scan(records)
    );
    assert_eq!(
        records.of::<AddressedParseProductV1>().collect::<Vec<_>>(),
        scan(records)
    );
    assert_eq!(
        records.of::<UnitCatalogV1>().rev().collect::<Vec<_>>(),
        scan::<UnitCatalogV1>(records)
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
    );
    assert_eq!(
        records.openings().collect::<Vec<_>>(),
        scan::<ActivityAdoptionV1>(records)
            .into_iter()
            .filter(|a| a.opening().is_some())
            .collect::<Vec<_>>()
    );
    // Every opening here posts recognition 1.
    let posted: RecognitionId = id(1);
    assert_eq!(
        records.owning(posted).collect::<Vec<_>>(),
        records
            .values()
            .filter(|record| matches!(record,
                AuthoritativeRecordV1::ActivityAdoption(a) if a.recognition() == Some(posted)))
            .collect::<Vec<_>>()
    );
    let kinds = [
        Kind::of::<ReviewRecordV1>(),
        Kind::of::<AddressedParseProductV1>(),
    ];
    assert_eq!(
        records.of_kinds(&kinds).collect::<Vec<_>>(),
        records
            .iter()
            .filter(|(_, record)| {
                ReviewRecordV1::of(record).is_some()
                    || AddressedParseProductV1::of(record).is_some()
            })
            .map(|(key, record)| (*key, record))
            .collect::<Vec<_>>()
    );
    for (key, review) in records.entries::<ReviewRecordV1>() {
        assert_eq!(
            records.get(&key),
            Some(&AuthoritativeRecordV1::Review(review.clone()))
        );
    }
    for version in 0..3 {
        let observation: ObservationId = id(1000 + version);
        let scanned: Vec<_> = scan::<AddressedParseProductV1>(records)
            .into_iter()
            .filter(|p| p.product.source_version_id == observation)
            .collect();
        assert_eq!(
            records.parse_products(observation).collect::<Vec<_>>(),
            scanned
        );
    }
    for n in 1..12 {
        let review: ReviewId = id(n);
        assert_eq!(
            records.find(review),
            records.get(&review.into()).and_then(ReviewRecordV1::of)
        );
    }
    // Records of several kinds may share an identity here.
    for n in 1..4 {
        assert_revisions_match_scan::<CommitmentId>(records, id(n));
        assert_revisions_match_scan::<UnitCatalogId>(records, id(n));
        assert_revisions_match_scan::<AssociationId>(records, id(n));
        assert_revisions_match_scan::<ObservationId>(records, id(n));
    }
    for n in 1..12 {
        let version: ObservationId = id(n);
        let leg: LegId = id(n);
        assert_eq!(
            records.listing(leg).collect::<Vec<_>>(),
            scan::<RecognitionV1>(records)
                .into_iter()
                .filter(|r| r.leg_ids.contains(&leg))
                .collect::<Vec<_>>()
        );
        let allocated = |l: &FinancialLegV1| l.allocations.iter().any(|a| a.observation == version);
        assert_eq!(
            records.allocating(version).collect::<Vec<_>>(),
            scan::<FinancialLegV1>(records)
                .into_iter()
                .filter(|l| allocated(l))
                .collect::<Vec<_>>()
        );
    }
    for n in 0..3 {
        let account: AccountId = id(3000 + n);
        assert_eq!(
            records.legs_on(account).collect::<Vec<_>>(),
            scan::<FinancialLegV1>(records)
                .into_iter()
                .filter(|l| l.account_id == account)
                .collect::<Vec<_>>()
        );
        for original_id in ["shared", "id-0", "id-1", "id-2"] {
            assert_eq!(
                records.aliased(&source(n), original_id).collect::<Vec<_>>(),
                scan::<ObservationVersionV1>(records)
                    .into_iter()
                    .filter(|o| o.source == source(n)
                        && o.original_ids.iter().any(|id| id == original_id))
                    .collect::<Vec<_>>()
            );
        }
        assert_eq!(
            records.receipts_from(&source(n)).collect::<Vec<_>>(),
            scan::<ImportReceiptV1>(records)
                .into_iter()
                .filter(|r| r.source == source(n))
                .collect::<Vec<_>>()
        );
    }
    // A field without a known value, like `memo`, and no fields match no
    // version.
    let kind = reported("kind", SourceValue::Known("movement".into()));
    let memo = reported("memo", SourceValue::Missing);
    for row in ["row-0", "row-1", "row-9"] {
        let row = reported("row", SourceValue::Known(row.into()));
        for fields in [
            vec![],
            vec![kind.clone()],
            vec![row.clone()],
            vec![kind.clone(), row.clone()],
            vec![row.clone(), kind.clone()],
            vec![row.clone(), memo.clone()],
        ] {
            let known = fields
                .iter()
                .all(|f| matches!(f.value, SourceValue::Known(_)));
            assert_eq!(
                records.reporting(&fields).collect::<Vec<_>>(),
                scan::<ObservationVersionV1>(records)
                    .into_iter()
                    .filter(|o| !fields.is_empty()
                        && known
                        && fields.iter().all(|f| o.reported_fields.contains(f)))
                    .collect::<Vec<_>>()
            );
        }
    }
    // An opening's own evidence, facet 2009, binds nothing here.
    for facet in [0, 1, 2, 9] {
        let facet: FacetId = id(2000 + facet);
        assert_eq!(
            records.binding(facet).collect::<Vec<_>>(),
            records
                .values()
                .filter(|record| binds(record, facet))
                .collect::<Vec<_>>()
        );
    }
}

proptest! {
    #[test]
    fn typed_reads_match_a_scan_of_every_record(writes in prop::collection::vec(write(), 0..40)) {
        let mut records = Records::default();
        for write in writes {
            match write {
                Write::Insert(n, kind, version) => {
                    records.insert(record(n, kind, version));
                }
                Write::Remove(n) => {
                    records.remove(&id(n));
                }
                Write::Change(n, kind, version) => {
                    if let Some(found) = records.get_mut(&id(n)) {
                        *found = record(n, kind, version);
                    }
                }
                Write::Retain(m) => records.retain(|key, _| key.uuid().as_u128() % m != 0),
            }
            assert_reads_match_scan(&records);
            let copy = records.clone();
            assert_reads_match_scan(&copy);
            assert_eq!(copy, records);
        }
    }

    #[test]
    fn each_record_is_keyed_by_its_own_id(
        writes in prop::collection::vec((1..12u128, 0..11u8, 0..3u128), 0..40),
    ) {
        let written: Vec<AuthoritativeRecordV1> = writes
            .iter()
            .map(|&(n, kind, version)| record(n, kind, version))
            .collect();
        let mut inserted = Records::default();
        for record in written.clone() {
            inserted.insert(record);
        }
        for (key, record) in &inserted {
            prop_assert_eq!(*key, record.id());
        }
        let collected: Records = written.into_iter().collect();
        prop_assert_eq!(collected, inserted);
    }
}

fn commit(
    seq: u64,
    records: Vec<AuthoritativeRecordV1>,
    invalidations: Vec<RecordId>,
) -> DomainCommitV1 {
    DomainCommitV1 {
        seq: CommitSeq(seq),
        previous_digest: Digest([0; 32]),
        records,
        decisions: vec![],
        native_head_after: NativeHead {
            checkpoint: Digest([0; 32]),
        },
        command_result: CommandResultV1 {
            command_id: id(9),
            digest: Digest([0; 32]),
            state: CommandState::Committed,
            commit: Some(CommitSeq(seq)),
            effects: EffectsV1 {
                records: vec![],
                accounts: vec![],
                amounts: vec![],
                invalidations,
            },
            health: vec![],
            rule_runs: vec![],
        },
        digest: Digest([seq as u8; 32]),
    }
}

/// Revision `version` of the forecast assumption whose identity is
/// `identity`, stored under `n`.
fn forecast_assumption(n: u128, identity: u128, version: u32) -> ForecastAssumptionV1 {
    let records: Vec<AuthoritativeRecordV1> =
        serde_json::from_str(include_str!("../../../fixtures/contracts/v1/records.json")).unwrap();
    let mut a = records
        .into_iter()
        .find_map(|r| match r {
            AuthoritativeRecordV1::ForecastAssumption(a) => Some(a),
            _ => None,
        })
        .unwrap();
    a.id = id(n);
    a.revision = RevisionV1 {
        identity: id(identity),
        version,
        prior: None,
    };
    a
}

// Every kind on the shared revision shape must be in the revision index, or
// `current` and `revisions` find none of its revisions.
#[test]
fn forecast_assumption_revisions_are_read_by_identity() {
    // Version order is not ID order here.
    let first = forecast_assumption(60, 60, 1);
    let second = forecast_assumption(50, 60, 2);
    let other = forecast_assumption(70, 70, 1);
    let records: Records = [&second, &other, &first]
        .into_iter()
        .map(|a| AuthoritativeRecordV1::ForecastAssumption(a.clone()))
        .collect();
    let identity: AssumptionId = id(60);
    assert_eq!(
        records.revisions(identity).collect::<Vec<_>>(),
        [&first, &second]
    );
    assert_eq!(records.current(identity), Some(&second));
    assert_eq!(records.current::<AssumptionId>(id(70)), Some(&other));
    assert_revisions_match_scan(&records, identity);
}

#[test]
fn a_state_starts_at_its_index_and_advances_past_each_commit() {
    let mut index = AccountingIndex::empty(NativeHead {
        checkpoint: Digest([0; 32]),
    });
    index.prefix.through = CommitSeq(4);
    index.prefix.domain_digest = Digest([4; 32]);
    let mut state = DomainState::new(index.clone());
    assert_eq!(
        (state.through(), state.domain_digest()),
        (CommitSeq(4), Digest([4; 32]))
    );
    assert_eq!(state.accounting().map(|i| &i.prefix), Some(&index.prefix));
    assert!(state.records().is_empty());

    let receipt = ImportReceiptV1 {
        id: id(20),
        source: SourceIdentityV1 {
            source: "synthetic".into(),
            connection_id: id(21),
            device_id: None,
        },
        adapter_version: "synthetic-file/1".into(),
        parser_version: "1".into(),
        requested_coverage: vec![],
        reported_coverage: vec![],
        received_time: serde_json::from_value(serde_json::json!("2026-12-01T00:00:00Z")).unwrap(),
        result: ImportResult::Complete,
        cursor: SourceValue::Absent,
        contents: vec![],
    };
    let recorded = vec![AuthoritativeRecordV1::ImportReceipt(receipt.clone())];
    let invalidated: RecordId = id(30);
    replay(&mut state, 5, recorded.clone(), vec![invalidated]);
    assert_eq!(
        (state.through(), state.domain_digest()),
        (CommitSeq(5), Digest([5; 32]))
    );
    assert_eq!(state.invalidated().get(&invalidated), Some(&CommitSeq(5)));
    assert_eq!(state.first_commit(receipt.id), Some(CommitSeq(5)));
    // A later commit that records the same receipt keeps the first.
    replay(&mut state, 6, recorded, vec![]);
    assert_eq!(state.first_commit(receipt.id), Some(CommitSeq(5)));
}

/// Move `state` past commit `seq` as replay does: apply the commit that
/// writes `records`, and then step the accounting index, which here adds no
/// keys.
fn replay(
    state: &mut DomainState,
    seq: u64,
    records: Vec<AuthoritativeRecordV1>,
    invalidations: Vec<RecordId>,
) {
    let commit = commit(seq, records, invalidations);
    state.apply(&commit, |_| Ok(())).unwrap();
    state
        .advance_accounting(|index, _| {
            let index = index.unwrap();
            index.steps.push(IndexStep::new(index.prefix.clone()));
            index.prefix.through = commit.seq;
            index.prefix.domain_digest = commit.digest;
            Ok(())
        })
        .unwrap();
}

#[test]
fn a_commit_whose_check_fails_leaves_the_state_as_it_was() {
    let mut state = empty_state();
    replay(&mut state, 1, vec![receipt(1, 0)], vec![]);
    let before = state.clone();
    let commit = commit(2, vec![receipt(1, 1), receipt(2, 0)], vec![id(1)]);
    let refused = state.apply(&commit, |transition| {
        assert!(!transition.fresh());
        assert_eq!(transition.after().records()[&id(1)], receipt(1, 1));
        assert_eq!(transition.after().through(), before.through());
        assert_eq!(transition.prior().records(), before.records());
        Err::<(), _>(EngineError::refused("synthetic"))
    });
    refuses(refused, "synthetic");
    assert_eq!(
        (state.through(), state.domain_digest()),
        (before.through(), before.domain_digest())
    );
    assert_eq!(state.records(), before.records());
    assert_eq!(state.invalidated(), before.invalidated());
    assert_eq!(state.first_commit(id::<RecordId>(2)), None);
}

#[test]
fn a_copy_assumes_records_over_its_own_at_the_same_head() {
    let mut state = empty_state();
    replay(&mut state, 1, vec![receipt(1, 0)], vec![]);
    let copy = state.assuming([receipt(1, 1), receipt(2, 0)]);
    assert_eq!(
        (copy.through(), copy.domain_digest()),
        (state.through(), state.domain_digest())
    );
    assert_eq!(copy.records()[&id(1)], receipt(1, 1));
    assert_eq!(copy.records()[&id(2)], receipt(2, 0));
    assert_eq!(state.records()[&id(1)], receipt(1, 0));
    assert!(!state.records().contains_key(&id(2)));
}

/// One commit's writes of records `(n, kind, version)` and the records `n`
/// it invalidates.
type Commit = (Vec<(u128, u8, u128)>, Vec<u128>);

/// A history of commits. Its writes may name an ID again; the test keeps
/// each ID's first write, since one commit writes each record ID.
fn history() -> impl Strategy<Value = Vec<Commit>> {
    let writes = prop::collection::vec((1..8u128, 0..10u8, 0..3u128), 0..4);
    let invalidations = prop::collection::vec(1..8u128, 0..2);
    prop::collection::vec((writes, invalidations), 0..6)
}

fn empty_state() -> DomainState {
    DomainState::new(AccountingIndex::empty(NativeHead {
        checkpoint: Digest([0; 32]),
    }))
}

proptest! {
    #[test]
    fn a_state_reads_as_it_was_at_each_earlier_commit(commits in history()) {
        let mut states = vec![empty_state()];
        let mut written = BTreeSet::new();
        for (seq, (writes, invalidations)) in commits.iter().enumerate() {
            let mut state = states.last().unwrap().clone();
            let records = writes
                .iter()
                .filter(|&&(n, _, _)| written.insert(n))
                .map(|&(n, kind, version)| record(n, kind, version));
            let invalidations = invalidations.iter().map(|&n| id(n)).collect();
            replay(&mut state, seq as u64 + 1, records.collect(), invalidations);
            states.push(state);
        }
        let head = states.last().unwrap();
        prop_assert!(head.at(CommitSeq(head.through().0 + 1)).is_none());
        for (through, expected) in states.iter().enumerate() {
            let at = head.at(CommitSeq(through as u64)).unwrap();
            prop_assert_eq!(at.through(), expected.through());
            prop_assert_eq!(at.domain_digest(), expected.domain_digest());
            prop_assert_eq!(at.records(), expected.records());
            prop_assert_eq!(at.invalidated(), expected.invalidated());
            prop_assert_eq!(
                at.accounting().map(|index| &index.prefix),
                expected.accounting().map(|index| &index.prefix)
            );
            for n in 1..8 {
                let record: RecordId = id(n);
                // Each record's first commit is the first that wrote it.
                let first = commits[..through]
                    .iter()
                    .position(|(writes, _)| writes.iter().any(|w| w.0 == n))
                    .map(|seq| CommitSeq(seq as u64 + 1));
                prop_assert_eq!(expected.first_commit(record), first);
                prop_assert_eq!(at.first_commit(record), first);
            }
        }
    }
}
