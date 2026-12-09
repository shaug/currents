//! Checks on a dataset's history shared by the tests that replay it.
use currents_cipher::{CipherProfileV1, DatasetKey};
use currents_types::{ids::CommitSeq, state::DomainState};

/// Checks that `decoded` holds every field of `replayed`: the head, each
/// record and the commit that first wrote it, the invalidations and each
/// part of the accounting index, its steps included.
pub(super) fn assert_same_state(decoded: &DomainState, replayed: &DomainState) {
    assert_eq!(
        (decoded.through(), decoded.domain_digest()),
        (replayed.through(), replayed.domain_digest())
    );
    assert_eq!(decoded.records(), replayed.records());
    for id in replayed
        .records()
        .keys()
        .chain(replayed.invalidated().keys())
    {
        assert_eq!(decoded.first_commit(*id), replayed.first_commit(*id));
    }
    assert_eq!(decoded.invalidated(), replayed.invalidated());
    let (index, expected) = (
        decoded.accounting().unwrap(),
        replayed.accounting().unwrap(),
    );
    assert_eq!(index.prefix, expected.prefix);
    assert_eq!(index.calendar_declared, expected.calendar_declared);
    assert_eq!(index.units, expected.units);
    assert_eq!(index.accounts, expected.accounts);
    assert_eq!(index.recognitions, expected.recognitions);
    assert_eq!(index.reversed, expected.reversed);
    assert_eq!(index.lineages, expected.lineages);
    assert_eq!(index.steps.len(), expected.steps.len());
    for (step, expected) in index.steps.iter().zip(&expected.steps) {
        assert_eq!(step.prior, expected.prior);
        assert_eq!(step.calendar, expected.calendar);
        assert_eq!(step.units, expected.units);
        assert_eq!(step.accounts, expected.accounts);
        assert_eq!(step.recognitions, expected.recognitions);
        assert_eq!(step.reversed, expected.reversed);
        assert_eq!(step.lineages, expected.lineages);
    }
}

/// Damages the link from the commit after `through` to the one before it
/// in the closed store at `path`.
pub(super) async fn damage_link(path: &std::path::Path, after: CommitSeq) {
    let pool = currents_cipher::open_pool(path, DatasetKey::new([0x10; 32]), CipherProfileV1, 1)
        .await
        .unwrap();
    let triggers: Vec<(String, String)> = sqlx::query_as(
        "SELECT name,sql FROM sqlite_schema WHERE type='trigger' AND tbl_name='currents_commits'",
    )
    .fetch_all(pool.pool())
    .await
    .unwrap();
    for (name, _) in &triggers {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP TRIGGER \"{name}\"")))
            .execute(pool.pool())
            .await
            .unwrap();
    }
    let changed = sqlx::query("UPDATE currents_commits SET previous_digest=? WHERE seq=?")
        .bind([7u8; 32].as_slice())
        .bind(i64::try_from(after.0 + 1).unwrap())
        .execute(pool.pool())
        .await
        .unwrap();
    assert_eq!(changed.rows_affected(), 1);
    for (_, sql) in triggers {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(pool.pool())
            .await
            .unwrap();
    }
    pool.close().await;
}
