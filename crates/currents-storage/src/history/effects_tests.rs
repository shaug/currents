//! Command-result references are authority even when no record was changed.
use super::definitions::PROBES_PER_QUERY;
use super::*;
use crate::EncryptedStore;
use currents_cipher::{CipherPool, CipherProfileV1, DatasetKey};
use currents_types::{
    amount::Amount, ids::AccountId, ids::Fraction, ids::Id, ids::RecordId, ids::Seconds,
    ids::UnitId, ledger::AccountClass, ledger::AccountComponentV1, ledger::AuthorityKind,
    ledger::DecisionKind, ledger::Lifecycle, ledger::NormalSign, ledger::UnitCatalogV1,
    ledger::UnitDefinition, ledger::UnitKind, policy::DatasetPolicyV1, policy::OwnershipV1,
    policy::PolicyReferenceV1, policy::PolicyVersionsV1, records::ReviewDisposition,
    records::ReviewRecordV1, records::RevisionV1, results::EffectsV1, time::SourceValue,
};
use std::path::Path;

fn id<T: Id>(n: u128) -> T {
    T::new(uuid::Uuid::from_u128(n)).unwrap()
}
async fn open(path: &Path) -> EncryptedStore {
    EncryptedStore::open(path, DatasetKey::new([0x47; 32]), CipherProfileV1)
        .await
        .unwrap()
}
fn empty_effects() -> EffectsV1 {
    EffectsV1 {
        records: vec![],
        accounts: vec![],
        amounts: vec![],
        invalidations: vec![],
    }
}
fn append_input(prior: u64, records: Vec<AuthoritativeRecordV1>) -> HistoryAppend {
    HistoryAppend {
        prior_head: CommitSeq(prior),
        records,
        decisions: vec![],
        result: CommandResultV1 {
            command_id: id::<CommandId>(u128::from(prior) + 100),
            digest: hash(&prior.to_be_bytes()),
            state: CommandState::Committed,
            commit: None,
            effects: empty_effects(),
            health: vec![],
        },
        staged: vec![],
    }
}
fn review(n: u128) -> AuthoritativeRecordV1 {
    AuthoritativeRecordV1::Review(ReviewRecordV1 {
        id: id(n),
        targets: vec![],
        disposition: ReviewDisposition::Reviewed,
        reason: "synthetic".into(),
    })
}
fn definitions(base: u128) -> Vec<AuthoritativeRecordV1> {
    let account = id::<AccountId>(base + 4);
    // The account's unit is defined later in this same commit.
    vec![
        AuthoritativeRecordV1::AccountComponent(AccountComponentV1 {
            id: id(base + 3),
            account_id: account,
            account_class: AccountClass::Asset,
            unit_id: id::<UnitId>(base + 2),
            normal_sign: NormalSign::Debit,
            aliases: vec![],
            ownership: OwnershipV1 {
                account_id: account,
                share: Fraction::ONE,
            },
            coverage: vec![],
            opening_boundary: SourceValue::Unknown,
            overlapping_components: vec![],
            lifecycle: Lifecycle::Open,
            display_name: "synthetic".into(),
        }),
        AuthoritativeRecordV1::UnitCatalog(UnitCatalogV1 {
            id: id(base + 1),
            revision: RevisionV1::first(id(base + 1)),
            units: vec![UnitDefinition {
                id: id::<UnitId>(base + 2),
                exponent: 2,
                native_code: "USD".into(),
                kind: UnitKind::Currency,
            }],
        }),
        review(base + 5),
    ]
}
#[derive(Clone, Copy, Debug)]
enum Role {
    Records,
    Accounts,
    Amounts,
    Invalidations,
}
impl Role {
    fn target(self, base: u128) -> RecordId {
        id(base
            + match self {
                Self::Records | Self::Invalidations => 5,
                Self::Accounts => 4,
                Self::Amounts => 2,
            })
    }
    fn wrong_kind(self) -> RecordId {
        id(match self {
            // Unit and Account are not generic authoritative record families.
            Self::Records => 1002,
            Self::Invalidations => 1004,
            Self::Accounts => 1003, // Component ID is not Account ID.
            Self::Amounts => 1001,  // Catalog ID is not Unit ID.
        })
    }
    fn set(self, effects: &mut EffectsV1, target: RecordId) {
        match self {
            Self::Records => effects.records = vec![target],
            Self::Accounts => effects.accounts = vec![AccountId::new(target.uuid()).unwrap()],
            Self::Amounts => {
                effects.amounts =
                    vec![Amount::new(125, 2, UnitId::new(target.uuid()).unwrap()).unwrap()]
            }
            Self::Invalidations => effects.invalidations = vec![target],
        }
    }
    fn ambiguous(self) -> bool {
        matches!(self, Self::Records | Self::Invalidations)
    }
}
fn all_effects(base: u128) -> EffectsV1 {
    let mut effects = empty_effects();
    for role in [
        Role::Records,
        Role::Accounts,
        Role::Amounts,
        Role::Invalidations,
    ] {
        role.set(&mut effects, role.target(base));
    }
    effects
}

#[tokio::test]
async fn command_effects_roundtrip_same_and_prior_prefix_families() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("effects.db");
    let store = open(&path).await;
    let mut input = append_input(0, definitions(1000));
    input.result.effects = all_effects(1000);
    input
        .result
        .effects
        .records
        .extend([id::<RecordId>(1001), id(1003)]);
    let first = store
        .writer()
        .synthetic_append_records(input)
        .await
        .unwrap();
    let mut pinned = store.history().stream_prefix(first.seq).await.unwrap();

    let mut later_definitions = definitions(1000);
    let AuthoritativeRecordV1::AccountComponent(component) = &mut later_definitions[0] else {
        unreachable!()
    };
    component.id = id(1006); // Another component defines the same Account family.
    let AuthoritativeRecordV1::UnitCatalog(catalog) = &mut later_definitions[1] else {
        unreachable!()
    };
    // A later revision of the catalog leaves its first revision one kind.
    catalog.id = id(1007);
    catalog.revision = RevisionV1 {
        identity: id(1001),
        version: 2,
        prior: Some(id(1001)),
    };
    later_definitions.pop();
    let mut input = append_input(1, later_definitions);
    input.result.effects = first.command_result.effects.clone();
    let second = store
        .writer()
        .synthetic_append_records(input)
        .await
        .unwrap();
    // Results may refer to prior families with no changed records or native effect.
    let mut input = append_input(2, vec![]);
    input.result.effects = first.command_result.effects.clone();
    let third = store
        .writer()
        .synthetic_append_records(input)
        .await
        .unwrap();
    assert_eq!(pinned.next().await.unwrap(), Some(first.clone()));
    assert!(pinned.next().await.unwrap().is_none());
    drop(pinned);
    let expected = vec![first, second, third];
    assert_eq!(
        store.history().read_prefix(CommitSeq(3)).await.unwrap(),
        expected
    );
    store.close().await.unwrap();
    let reopened = open(&path).await;
    assert_eq!(
        reopened.history().read_prefix(CommitSeq(3)).await.unwrap(),
        expected
    );

    // A later independent family can use the same typed UUID without changing
    // any earlier result. Every effect is resolved at its own commit, not at
    // the end of the requested stream.
    let fourth = reopened
        .writer()
        .synthetic_append_records(append_input(3, vec![review(1001)]))
        .await
        .unwrap();
    assert_eq!(fourth.seq, CommitSeq(4));
    let mut expected = expected;
    expected.push(fourth);
    assert_eq!(
        reopened.history().read_prefix(CommitSeq(4)).await.unwrap(),
        expected
    );
    assert_definition_lookup_plan(&reopened, &expected.first().unwrap().command_result.effects)
        .await;
    reopened.close().await.unwrap();
}

async fn assert_definition_lookup_plan(store: &EncryptedStore, effects: &EffectsV1) {
    let mut probes = Probes::default();
    for reference in crate::references::command_effects(effects) {
        probes.add(reference);
    }
    let chunk = probes.chunks().next().unwrap();
    // Follow the schema plan tests: only the fixed query text enters the SQL;
    // the populated fixture's actual probes and cutoff are bound normally.
    let explain = format!("EXPLAIN QUERY PLAN {DEFINITION_VERSIONS}");
    let rows = sqlx::query(sqlx::AssertSqlSafe(explain.as_str()))
        .bind(serde_json::to_string(chunk).unwrap())
        .bind(1_i64)
        .fetch_all(&store.history().pool)
        .await
        .unwrap();
    let details: Vec<String> = rows
        .into_iter()
        .map(|row| sqlx::Row::get(&row, "detail"))
        .collect();
    assert_eq!(
        details
            .iter()
            .filter(|detail| {
                detail.starts_with("SEARCH ")
                    && detail.contains("sqlite_autoindex_currents_definitions_1")
                    && detail.contains("(id=? AND kind=?)")
            })
            .count(),
        1,
        "{details:?}"
    );
    assert!(
        details.iter().all(|detail| {
            detail != "SCAN d"
                && !detail.starts_with("SCAN d ")
                && !detail.starts_with("SCAN currents_definitions")
        }),
        "{details:?}"
    );
}

// Removing any effect-role validation lets the corresponding counterexamples
// commit a real native operation. Each failure must leave both histories intact.
async fn rejects_invalid_effects_and_native_operation(role: Role) {
    let mut cases = vec![("missing", id(9999)), ("wrong kind", role.wrong_kind())];
    if role.ambiguous() {
        cases.push(("ambiguous", id(1001)));
    }
    let mut failures = vec![];
    for (case, target) in cases {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("rollback.db");
        let store = open(&path).await;
        let baseline = store
            .writer()
            .synthetic_append_records(append_input(0, vec![]))
            .await
            .unwrap();
        let mut records = definitions(1000);
        if case == "ambiguous" {
            records.push(review(1001)); // Same UUID is both Review and UnitCatalog.
        }
        let mut input = append_input(1, records);
        role.set(&mut input.result.effects, target);
        let rejected = store.writer().synthetic_append_native(input).await;
        if !matches!(&rejected, Err(CommitFailure::DefinitelyRolledBack(e)) if e.class == ErrorClass::InvalidReference)
        {
            failures.push(format!("{role:?} {case}: {rejected:?}"));
            store.close().await.unwrap();
            continue;
        }
        assert_eq!(
            store.history().read_prefix(CommitSeq(1)).await.unwrap(),
            vec![baseline.clone()]
        );
        assert!(store.history().stream_prefix(CommitSeq(2)).await.is_err());
        let probe = store
            .writer()
            .accounting
            .begin_authority(id::<CommandId>(500))
            .await
            .unwrap();
        assert_eq!(
            probe.native_head(),
            baseline.native_head_after,
            "{role:?} {case}"
        );
        probe.rollback().await.unwrap();

        // Same IDs and command can now commit: no definitions, authority row,
        // or native currency declaration survived the rejected transaction.
        let mut retry = append_input(1, definitions(1000));
        retry.result.effects = all_effects(1000);
        let committed = store.writer().synthetic_append_native(retry).await.unwrap();
        assert_ne!(committed.native_head_after, baseline.native_head_after);
        store.close().await.unwrap();
        let reopened = open(&path).await;
        assert_eq!(
            reopened.history().read_prefix(CommitSeq(2)).await.unwrap(),
            vec![baseline, committed]
        );
        reopened.close().await.unwrap();
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// Change only the result and chain digests, then restore the exact guard before
// reopen. Rejection must come from authority auditing, not schema attestation.
async fn rewrite_commits(pool: &CipherPool, commits: &mut [DomainCommitV1]) {
    let trigger: String =
        sqlx::query_scalar("SELECT sql FROM sqlite_schema WHERE name='currents_commits_no_update'")
            .fetch_one(pool.pool())
            .await
            .unwrap();
    sqlx::query("DROP TRIGGER currents_commits_no_update")
        .execute(pool.pool())
        .await
        .unwrap();
    let mut previous = Digest::default();
    for commit in commits {
        commit.previous_digest = previous;
        commit.digest = Digest::default();
        commit.digest = hash(&canonical(commit).unwrap());
        sqlx::query(
            "UPDATE currents_commits SET canonical=?,digest=?,previous_digest=? WHERE seq=?",
        )
        .bind(canonical(commit).unwrap())
        .bind(commit.digest.0.as_slice())
        .bind(previous.0.as_slice())
        .bind(seq(commit.seq).unwrap())
        .execute(pool.pool())
        .await
        .unwrap();
        previous = commit.digest;
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(trigger.as_str()))
        .execute(pool.pool())
        .await
        .unwrap();
    schema::attest(pool.pool()).await.unwrap();
}
async fn rejects_rehashed_effects_in_read_and_reopen(role: Role) {
    let mut cases = vec![
        ("missing", id(9999)),
        ("wrong kind", role.wrong_kind()),
        ("future", role.target(2000)),
    ];
    if role.ambiguous() {
        cases.push(("ambiguous", id(1001)));
    }
    let mut failures = vec![];
    for (case, target) in cases {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("rehashed.db");
        let store = open(&path).await;
        let mut records = definitions(1000);
        if case == "ambiguous" {
            records.push(review(1001));
        }
        let mut input = append_input(0, records);
        input.result.effects = all_effects(1000);
        let first = store
            .writer()
            .synthetic_append_records(input)
            .await
            .unwrap();
        let second = store
            .writer()
            .synthetic_append_records(append_input(1, definitions(2000)))
            .await
            .unwrap();
        let mut commits = vec![first, second];
        assert_eq!(
            store.history().read_prefix(CommitSeq(2)).await.unwrap(),
            commits
        );
        let mut pinned = store.history().stream_prefix(CommitSeq(2)).await.unwrap();
        let original = commits.clone();
        role.set(&mut commits[0].command_result.effects, target);
        let pool =
            currents_cipher::open_pool(&path, DatasetKey::new([0x47; 32]), CipherProfileV1, 1)
                .await
                .unwrap();
        rewrite_commits(&pool, &mut commits).await;
        // A previously pinned snapshot still sees the original, valid results.
        assert_eq!(pinned.next().await.unwrap(), Some(original[0].clone()));
        assert_eq!(pinned.next().await.unwrap(), Some(original[1].clone()));
        assert!(pinned.next().await.unwrap().is_none());
        drop(pinned);
        for through in [CommitSeq(1), CommitSeq(2)] {
            if store.history().read_prefix(through).await.is_ok() {
                failures.push(format!("{role:?} {case}: accepted prefix {through:?}"));
            }
        }
        pool.close().await;
        store.close().await.unwrap();
        match EncryptedStore::open(&path, DatasetKey::new([0x47; 32]), CipherProfileV1).await {
            Ok(reopened) => {
                failures.push(format!("{role:?} {case}: accepted reopen"));
                reopened.close().await.unwrap();
            }
            Err(error) => assert_eq!(error.class, ErrorClass::IntegrityFailure),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

macro_rules! role_tests {
    ($write:ident, $read:ident, $role:ident) => {
        #[tokio::test]
        async fn $write() {
            rejects_invalid_effects_and_native_operation(Role::$role).await;
        }
        #[tokio::test]
        async fn $read() {
            rejects_rehashed_effects_in_read_and_reopen(Role::$role).await;
        }
    };
}
role_tests!(
    command_effect_records_rollback,
    command_effect_records_audit,
    Records
);
role_tests!(
    command_effect_accounts_rollback,
    command_effect_accounts_audit,
    Accounts
);
role_tests!(
    command_effect_amounts_rollback,
    command_effect_amounts_audit,
    Amounts
);
role_tests!(
    command_effect_invalidations_rollback,
    command_effect_invalidations_audit,
    Invalidations
);

#[tokio::test]
async fn command_effects_cannot_resolve_another_dataset() {
    let directory = tempfile::tempdir().unwrap();
    let other = open(&directory.path().join("other.db")).await;
    other
        .writer()
        .synthetic_append_records(append_input(0, definitions(1000)))
        .await
        .unwrap();
    let mut failures = vec![];
    for role in [
        Role::Records,
        Role::Accounts,
        Role::Amounts,
        Role::Invalidations,
    ] {
        let local = open(&directory.path().join(format!("{role:?}.db"))).await;
        let mut input = append_input(0, vec![]);
        role.set(&mut input.result.effects, role.target(1000));
        if !matches!(
            local.writer().synthetic_append_records(input).await,
            Err(CommitFailure::DefinitelyRolledBack(_))
        ) {
            failures.push(format!("{role:?}"));
        }
        local.close().await.unwrap();
    }
    other.close().await.unwrap();
    assert!(
        failures.is_empty(),
        "accepted foreign-dataset targets: {failures:?}"
    );
}

// More record IDs, from item references and from effects, than one lookup
// statement holds. A bad effect in the last chunk still rejects on both paths.
#[tokio::test]
async fn lookups_beyond_one_chunk_keep_every_check() {
    let reviews: Vec<u128> = (5_000..).take(PROBES_PER_QUERY + 1).collect();
    let commit_input = |last: RecordId| {
        let mut records = definitions(1000);
        records.extend(reviews.iter().map(|n| review(*n)));
        records.push(AuthoritativeRecordV1::Review(ReviewRecordV1 {
            id: id(4_000),
            targets: reviews.iter().map(|n| id(*n)).collect(),
            disposition: ReviewDisposition::Reviewed,
            reason: "synthetic".into(),
        }));
        let mut input = append_input(0, records);
        input.result.effects = all_effects(1000);
        input
            .result
            .effects
            .records
            .extend(reviews.iter().map(|n| id::<RecordId>(*n)));
        input.result.effects.records.extend(std::iter::repeat_n(
            id::<RecordId>(reviews[0]),
            PROBES_PER_QUERY,
        ));
        *input.result.effects.records.last_mut().unwrap() = last;
        input
    };
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("chunks.db");
    let store = open(&path).await;
    let error = store
        .writer()
        .synthetic_append_records(commit_input(id(9999)))
        .await
        .unwrap_err();
    assert!(
        matches!(&error, CommitFailure::DefinitelyRolledBack(error) if error.class == ErrorClass::InvalidReference),
        "{error:?}"
    );
    assert!(store.history().stream_prefix(CommitSeq(1)).await.is_err());
    let first = store
        .writer()
        .synthetic_append_records(commit_input(id(*reviews.last().unwrap())))
        .await
        .unwrap();
    let mut commits = vec![first];
    assert_eq!(
        store.history().read_prefix(CommitSeq(1)).await.unwrap(),
        commits
    );
    *commits[0]
        .command_result
        .effects
        .records
        .last_mut()
        .unwrap() = id(9999);
    let pool = currents_cipher::open_pool(&path, DatasetKey::new([0x47; 32]), CipherProfileV1, 1)
        .await
        .unwrap();
    rewrite_commits(&pool, &mut commits).await;
    pool.close().await;
    let error = store.history().read_prefix(CommitSeq(1)).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::IntegrityFailure);
    store.close().await.unwrap();
    let error = EncryptedStore::open(&path, DatasetKey::new([0x47; 32]), CipherProfileV1)
        .await
        .err()
        .unwrap();
    assert_eq!(error.class, ErrorClass::IntegrityFailure);
}

/// A commit of `records` with one decision after them that adopts `adopted`.
/// The decision's policy is the dataset policy `500`, which the commit defines.
fn adopting(
    prior: u64,
    mut records: Vec<AuthoritativeRecordV1>,
    adopted: &[RecordId],
) -> HistoryAppend {
    records.push(AuthoritativeRecordV1::DatasetPolicy(DatasetPolicyV1 {
        id: id(500),
        revision: RevisionV1::first(id(500)),
        policies: PolicyVersionsV1 {
            selection: 1,
            recognition: 1,
            query: 1,
            calendar: 1,
            timezone_data: "synthetic".into(),
        },
        source_precedence: vec![],
        freshness_seconds: Seconds(1),
        opening_policy: id(500),
        withholding_policy: id(500),
    }));
    let mut input = append_input(prior, records);
    input.decisions.push(DecisionEnvelopeV1 {
        id: id(501),
        commit: CommitSeq(prior + 1),
        // The synthetic append adds its manifest after the records.
        item_position: u32::try_from(input.records.len() + 1).unwrap(),
        decision_type: DecisionKind::Review,
        schema_version: 1,
        actor: id(800),
        authority: AuthorityKind::Owner,
        grant_id: None,
        command_id: input.result.command_id,
        command_digest: input.result.digest,
        references: vec![],
        recorded_time: serde_json::from_str("\"2026-01-01T00:00:00Z\"").unwrap(),
        adopted_result: adopted.to_vec(),
        policy: PolicyReferenceV1 {
            identity: id(500),
            version: 1,
        },
        corrections: vec![],
        supersedes: vec![],
    });
    input
}

// A decision's adopted result names each record by ID alone. Storage finds
// each ID's kind with one record lookup and stores the same reference rows
// that a probe of every permitted kind finds.
#[tokio::test]
async fn kindless_references_take_one_lookup() {
    let adopted: Vec<RecordId> = (10_000..15_000).map(id).collect();
    let directory = tempfile::tempdir().unwrap();
    let store = open(&directory.path().join("kindless.db")).await;
    let records = (10_000..15_000).map(review).collect();
    let commit = store
        .writer()
        .synthetic_append_records(adopting(0, records, &adopted))
        .await
        .unwrap();
    assert_eq!(
        store.history().read_prefix(CommitSeq(1)).await.unwrap(),
        vec![commit.clone()]
    );
    let names: std::collections::BTreeSet<String> =
        adopted.iter().map(ToString::to_string).collect();
    let pool = &store.history().pool;

    let mut items = commit.records.clone();
    items.extend(
        commit
            .decisions
            .iter()
            .cloned()
            .map(AuthoritativeRecordV1::Decision),
    );
    let mut probes = Probes::default();
    let mut tx = pool.begin().await.unwrap();
    let described = describe(&mut tx, &items, 1, &mut probes, &mut BTreeMap::new()).await;
    tx.rollback().await.unwrap();
    assert!(described.iter().all(Result::is_ok));
    assert_eq!(
        probes.probed_ids().filter(|id| names.contains(*id)).count(),
        0
    );

    let mut stored: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT target_kind,target_id,target_version FROM currents_references WHERE seq=1 AND position=?",
    )
    .bind(i64::try_from(commit.records.len()).unwrap())
    .fetch_all(pool)
    .await
    .unwrap();
    stored.retain(|(_, id, _)| names.contains(id));
    stored.sort();
    // Probe every permitted kind of each ID, one statement per chunk.
    let probed: Vec<(&str, &String)> = names
        .iter()
        .flat_map(|id| {
            crate::references::RECORDS
                .iter()
                .map(move |kind| (*kind, id))
        })
        .collect();
    let mut versions: Vec<Option<i64>> = vec![];
    for chunk in probed.chunks(PROBES_PER_QUERY) {
        let json: Vec<(&str, &String, Option<i64>)> =
            chunk.iter().map(|(kind, id)| (*kind, *id, None)).collect();
        versions.extend(
            sqlx::query_scalar::<_, Option<i64>>(DEFINITION_VERSIONS)
                .bind(serde_json::to_string(&json).unwrap())
                .bind(1_i64)
                .fetch_all(pool)
                .await
                .unwrap(),
        );
    }
    let mut expected: Vec<(String, String, i64)> = probed
        .iter()
        .zip(&versions)
        .filter_map(|((kind, id), version)| Some(((*kind).to_owned(), (*id).clone(), (*version)?)))
        .collect();
    expected.sort();
    assert_eq!(expected.len(), adopted.len());
    assert_eq!(stored, expected);
    store.close().await.unwrap();
}

// An adopted ID that no kind defines, or that two kinds define, is refused on
// append and fails a read of a stored commit altered to name it.
#[tokio::test]
async fn kindless_reference_names_one_kind() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("one-kind.db");
    let store = open(&path).await;
    // The unit catalog and the review both define ID 1001.
    let records = || {
        let mut records = definitions(1000);
        records.push(review(1001));
        records
    };
    let mut failures = vec![];
    for (case, target) in [("missing", id(9999)), ("ambiguous", id(1001))] {
        let refused = store
            .writer()
            .synthetic_append_records(adopting(0, records(), &[target]))
            .await;
        if !matches!(&refused, Err(CommitFailure::DefinitelyRolledBack(e)) if e.class == ErrorClass::InvalidReference)
        {
            failures.push(format!("append {case}: {refused:?}"));
        }
    }
    let commit = store
        .writer()
        .synthetic_append_records(adopting(0, records(), &[id(1005)]))
        .await
        .unwrap();
    let pool = currents_cipher::open_pool(&path, DatasetKey::new([0x47; 32]), CipherProfileV1, 1)
        .await
        .unwrap();
    for (case, target) in [("missing", id(9999)), ("ambiguous", id(1001))] {
        let mut commits = vec![commit.clone()];
        commits[0].decisions[0].adopted_result = vec![target];
        rewrite_commits(&pool, &mut commits).await;
        match store.history().read_prefix(CommitSeq(1)).await {
            Err(error) if error.class == ErrorClass::IntegrityFailure => {}
            read => failures.push(format!("read {case}: {read:?}")),
        }
    }
    pool.close().await;
    store.close().await.unwrap();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
