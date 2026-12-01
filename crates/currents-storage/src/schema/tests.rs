//! Synthetic opened-schema evidence and the exact history-reader query plans.
use super::*;
use crate::{EncryptedStore, history};
use currents_accounting::AtomicStore;
use currents_cipher::{CipherPool, CipherProfileV1, DatasetKey, open_pool};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
struct SchemaInventory {
    schema_sha256: String,
    objects: Vec<[String; 4]>,
}

async fn initialized_pool() -> (tempfile::TempDir, CipherPool) {
    let directory = tempfile::tempdir().unwrap();
    let pool = open_pool(
        &directory.path().join("schema.db"),
        DatasetKey::new([0x68; 32]),
        CipherProfileV1,
        1,
    )
    .await
    .unwrap();
    AtomicStore::from_initialized_pool(pool.pool().clone(), true)
        .await
        .unwrap();
    initialize_authority(pool.pool()).await.unwrap();
    (directory, pool)
}

#[tokio::test]
async fn reviewed_inventory_matches_opened_schema() {
    let (directory, pool) = initialized_pool().await;
    let objects: Vec<[String; 4]> = sqlx::query(
        "SELECT type, name, tbl_name, coalesce(sql,'') AS definition FROM sqlite_schema ORDER BY type, name",
    )
    .fetch_all(pool.pool())
    .await
    .unwrap()
    .into_iter()
    .map(|row| {
        ["type", "name", "tbl_name", "definition"]
            .map(|field| row.get::<String, _>(field))
    })
    .collect();
    let mut digest = Sha256::new();
    for object in &objects {
        for field in object {
            digest.update((field.len() as u64).to_be_bytes());
            digest.update(field.as_bytes());
        }
    }
    let actual = SchemaInventory {
        schema_sha256: hex(&digest.finalize()),
        objects,
    };
    // An explicit output path regenerates evidence for review. It never skips
    // comparison with the compiled-in fixture or the runtime attestation.
    if let Some(path) = std::env::var_os("CURRENTS_SCHEMA_INVENTORY_OUTPUT") {
        std::fs::write(
            path,
            format!("{}\n", serde_json::to_string_pretty(&actual).unwrap()),
        )
        .unwrap();
    }
    let reviewed: SchemaInventory =
        serde_json::from_str(include_str!("../../../../fixtures/storage/schema-v1.json")).unwrap();
    assert_eq!(
        actual.schema_sha256, reviewed.schema_sha256,
        "reviewed schema fingerprint drifted"
    );
    assert_eq!(
        actual.objects, reviewed.objects,
        "reviewed schema objects drifted"
    );
    let attestation = attest(pool.pool()).await.unwrap();
    assert_eq!(actual.schema_sha256, attestation.schema_sha256);
    pool.close().await;
    let reopened = EncryptedStore::open(
        &directory.path().join("schema.db"),
        DatasetKey::new([0x68; 32]),
        CipherProfileV1,
    )
    .await
    .unwrap();
    assert_eq!(actual.schema_sha256, reopened.attestation().schema_sha256);
    reopened.close().await.unwrap();
}

#[tokio::test]
async fn history_commit_queries_search_by_commit() {
    let (_directory, pool) = initialized_pool().await;
    // Each statement reads one table's rows for one commit through an index on
    // `seq`, in position order for items, so no plan scans or sorts.
    let queries = [
        (
            history::COMMIT_ITEMS,
            "SEARCH currents_items USING INDEX sqlite_autoindex_currents_items_1 (seq=?)",
        ),
        (
            history::COMMIT_REFERENCES,
            "SEARCH currents_references USING COVERING INDEX currents_references_by_item (seq=?)",
        ),
        (
            history::COMMIT_DEFINITIONS,
            "SEARCH currents_definitions USING COVERING INDEX currents_definitions_by_item (seq=?)",
        ),
        (
            history::COMMIT_CONTENTS,
            "SEARCH currents_content_refs USING COVERING INDEX currents_content_refs_by_item (seq=?)",
        ),
    ];
    let mut failures = Vec::new();
    for (sql, expected) in queries {
        let explain = format!("EXPLAIN QUERY PLAN {sql}");
        // EXPLAIN checks the actual statement without reading financial values.
        let plan = sqlx::query(sqlx::AssertSqlSafe(explain.as_str()))
            .bind(1_i64)
            .fetch_all(pool.pool())
            .await
            .unwrap();
        let details: Vec<String> = plan.iter().map(|row| row.get("detail")).collect();
        if details != [expected] {
            failures.push(format!("{sql}: {details:?}"));
        }
    }
    pool.close().await;
    assert!(failures.is_empty(), "history commit reads: {failures:#?}");
}

#[tokio::test]
async fn history_effect_records_search_by_id() {
    let (_directory, pool) = initialized_pool().await;
    // A record or invalidation effect names a record by ID alone. Each ID is
    // one search of the definitions' primary key, which leads with the ID; the
    // permitted kinds only filter that ID's rows, so they add no searches.
    let explain = format!("EXPLAIN QUERY PLAN {}", history::DEFINITION_KIND_COUNTS);
    let plan = sqlx::query(sqlx::AssertSqlSafe(explain.as_str()))
        .bind(r#"["00000000-0000-0000-0000-000000000001"]"#)
        .bind(serde_json::to_string(&*crate::references::RECORDS).unwrap())
        .bind(1_i64)
        .fetch_all(pool.pool())
        .await
        .unwrap();
    let details: Vec<String> = plan.iter().map(|row| row.get("detail")).collect();
    pool.close().await;
    assert_eq!(
        details,
        [
            "SCAN p VIRTUAL TABLE INDEX 1:",
            "CORRELATED SCALAR SUBQUERY 2",
            "SEARCH d USING INDEX sqlite_autoindex_currents_definitions_1 (id=?)",
            "LIST SUBQUERY 1",
            "SCAN json_each VIRTUAL TABLE INDEX 1:",
            "CREATE BLOOM FILTER",
            "USE TEMP B-TREE FOR ORDER BY",
        ],
        "effect record lookup"
    );
    // The writer runs the same statement inside its authority transaction.
    assert!(
        include_str!("../../../../vendor/doubleentry/src/store/sql/write/authority.rs")
            .contains(history::DEFINITION_KIND_COUNTS)
    );
}
