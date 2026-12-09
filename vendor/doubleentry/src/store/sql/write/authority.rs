//! Currents-only named authority composition. Never exposes SQL or a transaction.
use super::*;
use crate::store::Sqlite;
use crate::{
    log::{TreeHead, nodes::RootPlan},
    transparency::{Checkpoint, KeyName},
};

/// Private Currents authority transaction with fixed named persistence operations.
pub struct CurrentsAuthorityTransaction<'a> {
    session: Session<'a, Sqlite>,
    checkpoint: String,
    native_failed: bool,
    authority_started: bool,
}
impl SqlStore<Sqlite, 18> {
    /// Open one native-owned transaction; at most one prepared operation in CUR008.
    pub async fn currents_begin_authority(
        &self,
        op: Option<&Op<18>>,
    ) -> Result<CurrentsAuthorityTransaction<'_>, StoreError> {
        let mut session = self.session(Mode::Write, "currents_authority").await?;
        let prepared = async {
            let ledger = self.ledger(&mut session).await?;
            session
                .lock(ledger.key)
                .await
                .map_err(|e| e.unwrap_or_else(|| StoreError::unavailable("currents_authority")))?;
            let size = session.size().await?;
            let plan =
                RootPlan::new(size).map_err(|_| integrity("native root size", Some(size)))?;
            let hashes = nodes(&mut session, plan.ids(), &mut BTreeMap::new()).await?;
            let root = plan
                .assemble(&hashes)
                .map_err(|_| integrity("native root", Some(size)))?;
            let checkpoint =
                Checkpoint::new(KeyName::from(&ledger.id), TreeHead { size, root }).text();
            Ok::<_, StoreError>(checkpoint)
        }
        .await;
        match prepared {
            Ok(checkpoint) => {
                let mut tx = CurrentsAuthorityTransaction {
                    session,
                    checkpoint,
                    native_failed: false,
                    authority_started: false,
                };
                if let Some(op) = op {
                    if let Err(error) = tx.apply_native(op).await {
                        tx.rollback().await.map_err(StoreError::outcome_unknown)?;
                        return Err(error);
                    }
                }
                Ok(tx)
            }
            Err(error) => {
                session
                    .rollback()
                    .await
                    .map_err(StoreError::outcome_unknown)?;
                Err(error)
            }
        }
    }
}
impl CurrentsAuthorityTransaction<'_> {
    /// Apply one native operation to the existing authority transaction.
    /// Every invocation reloads all metadata and facts from preceding uncommitted writes.
    /// No transaction boundary or caller-provided SQL is accepted.
    ///
    /// # Errors
    /// Native rejection or persistence failure requires the owner to roll back.
    pub async fn apply_native(&mut self, op: &Op<18>) -> Result<(), StoreError> {
        if self.native_failed || self.authority_started {
            return Err(StoreError::backend_message(
                "currents_authority",
                "native execution is closed",
            ));
        }
        self.native_failed = true;
        let session = &mut self.session;
        let info = existing::<Sqlite, 18>(session).await?;
        let mut header = header::<Sqlite, 18>(session, info.ledger.clone()).await?;
        let (decision, _, _) = plan_loop::<Sqlite, 18>(session, header.clone(), op).await?;
        let mut known = Known::default();
        match decision {
            Ok(Outcome::Unchanged(done)) if !matches!(done, Done::BatchRejected { .. }) => {}
            Ok(Outcome::Append(write)) => persist(session, &header, &write, &mut known).await?,
            Ok(Outcome::Batch { writes, done }) if !matches!(done, Done::BatchRejected { .. }) => {
                for write in &writes {
                    persist(session, &header, write, &mut known).await?;
                    header.size = header.size.saturating_add(1);
                    if matches!(write.record, Record::Entry(_)) {
                        header.entries = header.entries.saturating_add(1);
                    }
                }
            }
            _ => {
                return Err(StoreError::backend_message(
                    "currents_authority",
                    "native operation rejected",
                ));
            }
        }
        let size = session.size().await?;
        let plan = RootPlan::new(size).map_err(|_| integrity("native root size", Some(size)))?;
        let hashes = nodes(session, plan.ids(), &mut BTreeMap::new()).await?;
        let root = plan
            .assemble(&hashes)
            .map_err(|_| integrity("native root", Some(size)))?;
        self.checkpoint =
            Checkpoint::new(KeyName::from(&info.ledger), TreeHead { size, root }).text();
        self.native_failed = false;
        Ok(())
    }
    /// Find a prior command in this writer transaction before any replay or stale-head check.
    ///
    /// # Errors
    /// Returns a database error without treating absence as proof of settled noncommit.
    pub async fn command(&mut self, command: &[u8]) -> Result<Option<Vec<u8>>, StoreError> {
        sqlx::query_scalar("SELECT canonical FROM currents_commits WHERE command_id=?")
            .bind(command)
            .fetch_optional(&mut *self.session.tx)
            .await
            .map_err(|e| self.session.fail(e))
    }
    /// Fixed synthetic database-size exhaustion on this transaction's pager.
    /// Not compiled into production. Accepts neither SQL nor caller parameters.
    ///
    /// # Errors
    /// Returns the underlying SQLite fault.
    #[cfg(feature = "testing")]
    pub async fn test_exhaust_pages(&mut self) -> Result<(), StoreError> {
        let pages: i64 = sqlx::query_scalar("PRAGMA page_count")
            .fetch_one(&mut *self.session.tx)
            .await
            .map_err(|e| self.session.fail(e))?;
        sqlx::query(sqlx::AssertSqlSafe(format!("PRAGMA max_page_count={pages}")))
            .execute(&mut *self.session.tx)
            .await
            .map_err(|e| self.session.fail(e))?;
        Ok(())
    }
    /// Checkpoint.
    ///
    /// # Errors
    /// Returns the underlying transaction failure without exposing arbitrary SQL.
    pub fn checkpoint(&self) -> &str {
        &self.checkpoint
    }
    /// Tip.
    ///
    /// # Errors
    /// Returns the underlying transaction failure without exposing arbitrary SQL.
    pub async fn tip(&mut self) -> Result<Option<Vec<u8>>, StoreError> {
        sqlx::query_scalar("SELECT canonical FROM currents_commits ORDER BY seq DESC LIMIT 1")
            .fetch_optional(&mut *self.session.tx)
            .await
            .map_err(|e| self.session.fail(e))
    }
    /// Insert commit.
    ///
    /// # Errors
    /// Returns the underlying transaction failure without exposing arbitrary SQL.
    pub async fn insert_commit(
        &mut self,
        seq: i64,
        previous: &[u8],
        digest: &[u8],
        canonical: &[u8],
        command: &[u8],
    ) -> Result<(), StoreError> {
        self.authority_started = true;
        sqlx::query("INSERT INTO currents_commits(seq,previous_digest,digest,canonical,checkpoint,command_id) VALUES(?,?,?,?,?,?)").bind(seq).bind(previous).bind(digest).bind(canonical).bind(&self.checkpoint).bind(command).execute(&mut *self.session.tx).await.map_err(|e|self.session.fail(e))?;
        Ok(())
    }
    /// Insert item.
    ///
    /// # Errors
    /// Returns the underlying transaction failure without exposing arbitrary SQL.
    pub async fn insert_item(
        &mut self,
        seq: i64,
        position: i64,
        kind: &str,
        digest: &[u8],
    ) -> Result<(), StoreError> {
        sqlx::query("INSERT INTO currents_items(seq,position,kind,digest) VALUES(?,?,?,?)")
            .bind(seq)
            .bind(position)
            .bind(kind)
            .bind(digest)
            .execute(&mut *self.session.tx)
            .await
            .map_err(|e| self.session.fail(e))?;
        Ok(())
    }
    /// Insert definition.
    ///
    /// # Errors
    /// Returns the underlying transaction failure without exposing arbitrary SQL.
    pub async fn insert_definition(
        &mut self,
        kind: &str,
        id: &str,
        version: i64,
        seq: i64,
        position: i64,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO currents_definitions(kind,id,version,seq,position) VALUES(?,?,?,?,?)",
        )
        .bind(kind)
        .bind(id)
        .bind(version)
        .bind(seq)
        .bind(position)
        .execute(&mut *self.session.tx)
        .await
        .map_err(|e| self.session.fail(e))?;
        Ok(())
    }
    /// Definition.
    ///
    /// # Errors
    /// Returns the underlying transaction failure without exposing arbitrary SQL.
    pub async fn definition(
        &mut self,
        kind: &str,
        id: &str,
        version: Option<i64>,
    ) -> Result<Option<i64>, StoreError> {
        sqlx::query_scalar("SELECT version FROM currents_definitions WHERE kind=? AND id=? AND (? IS NULL OR version=?) ORDER BY version LIMIT 1").bind(kind).bind(id).bind(version).bind(version).fetch_optional(&mut *self.session.tx).await.map_err(|e|self.session.fail(e))
    }
    /// Answer many `definition` lookups in one statement. The result holds, for
    /// each `(kind, id, version)` probe in order, what `definition` returns.
    /// The probes are bound as one JSON value; no caller text reaches the SQL.
    ///
    /// # Errors
    /// Returns the underlying transaction failure without exposing arbitrary SQL.
    pub async fn definitions(
        &mut self,
        probes: &[(&str, &str, Option<i64>)],
    ) -> Result<Vec<Option<i64>>, StoreError> {
        let mut json = String::from("[");
        for (index, (kind, id, version)) in probes.iter().enumerate() {
            if index > 0 {
                json.push(',');
            }
            json.push('[');
            json_string(&mut json, kind);
            json.push(',');
            json_string(&mut json, id);
            json.push(',');
            match version {
                Some(version) => json.push_str(&version.to_string()),
                None => json.push_str("null"),
            }
            json.push(']');
        }
        json.push(']');
        let found: Vec<Option<i64>> = sqlx::query_scalar(
            "SELECT (SELECT d.version FROM currents_definitions AS d WHERE d.kind=json_extract(p.value,'$[0]') AND d.id=json_extract(p.value,'$[1]') AND (json_extract(p.value,'$[2]') IS NULL OR d.version=json_extract(p.value,'$[2]')) ORDER BY d.version LIMIT 1) FROM json_each(?) AS p ORDER BY p.key",
        )
        .bind(json)
        .fetch_all(&mut *self.session.tx)
        .await
        .map_err(|e| self.session.fail(e))?;
        if found.len() != probes.len() {
            return Err(integrity("definition lookup count", None));
        }
        Ok(found)
    }
    /// For each ID in order: how many of `kinds` define it at or before
    /// commit `through`, the least of those kinds and the lowest version
    /// among them. The definitions' primary key leads with the ID, so each ID
    /// is one search; the unary `+` keeps the kinds a filter rather than one
    /// search each. Both lists are bound as JSON values; no caller text
    /// reaches the SQL.
    ///
    /// # Errors
    /// Returns the underlying transaction failure without exposing arbitrary SQL.
    pub async fn record_definitions(
        &mut self,
        ids: &[&str],
        kinds: &[&str],
        through: i64,
    ) -> Result<Vec<(i64, Option<String>, Option<i64>)>, StoreError> {
        let found: Vec<(i64, Option<String>, Option<i64>)> = sqlx::query_as(
            "SELECT count(DISTINCT d.kind), min(d.kind), min(d.version) FROM json_each(?1) AS p LEFT JOIN currents_definitions AS d ON d.id=p.value AND d.seq<=?3 AND +d.kind IN (SELECT value FROM json_each(?2)) GROUP BY p.key ORDER BY p.key",
        )
        .bind(json_strings(ids))
        .bind(json_strings(kinds))
        .bind(through)
        .fetch_all(&mut *self.session.tx)
        .await
        .map_err(|e| self.session.fail(e))?;
        if found.len() != ids.len() {
            return Err(integrity("record definition lookup count", None));
        }
        Ok(found)
    }
    /// Read the canonical commit that declares a dataset, and the
    /// declaration's position in it, inside this transaction.
    ///
    /// # Errors
    /// Returns a database failure without exposing arbitrary SQL.
    pub async fn dataset_commit(&mut self, id: &str) -> Result<Option<(Vec<u8>, i64)>, StoreError> {
        sqlx::query_as("SELECT c.canonical, d.position FROM currents_definitions d JOIN currents_commits c ON c.seq=d.seq WHERE d.kind='Dataset' AND d.id=? AND d.version=0").bind(id).fetch_optional(&mut *self.session.tx).await.map_err(|e|self.session.fail(e))
    }
    /// Insert every reference of commit `seq` in one statement, in order.
    /// Each row is `(position, kind, id, version)`. The rows are bound as one
    /// JSON value; no caller text reaches the SQL.
    ///
    /// # Errors
    /// Returns the underlying transaction failure without exposing arbitrary SQL.
    pub async fn insert_references(
        &mut self,
        seq: i64,
        rows: &[(i64, &str, &str, i64)],
    ) -> Result<(), StoreError> {
        let mut json = String::from("[");
        for (index, (position, kind, id, version)) in rows.iter().enumerate() {
            if index > 0 {
                json.push(',');
            }
            json.push('[');
            json.push_str(&position.to_string());
            json.push(',');
            json_string(&mut json, kind);
            json.push(',');
            json_string(&mut json, id);
            json.push(',');
            json.push_str(&version.to_string());
            json.push(']');
        }
        json.push(']');
        sqlx::query(
            "INSERT INTO currents_references(seq,position,target_kind,target_id,target_version) SELECT ?1,json_extract(p.value,'$[0]'),json_extract(p.value,'$[1]'),json_extract(p.value,'$[2]'),json_extract(p.value,'$[3]') FROM json_each(?2) AS p ORDER BY p.key",
        )
        .bind(seq)
        .bind(json)
        .execute(&mut *self.session.tx)
        .await
        .map_err(|e| self.session.fail(e))?;
        Ok(())
    }
    /// Promote content.
    ///
    /// # Errors
    /// Returns the underlying transaction failure without exposing arbitrary SQL.
    pub async fn promote_content(
        &mut self,
        token: &[u8],
        digest: &[u8],
        size: i64,
        seq: i64,
    ) -> Result<(), StoreError> {
        let valid: Option<i64> = sqlx::query_scalar(
            "SELECT byte_count FROM currents_staging WHERE token=? AND digest=? AND byte_count=?",
        )
        .bind(token)
        .bind(digest)
        .bind(size)
        .fetch_optional(&mut *self.session.tx)
        .await
        .map_err(|e| self.session.fail(e))?;
        if valid.is_none() {
            return Err(integrity("staged content absent", None));
        }
        let inserted=sqlx::query("INSERT INTO currents_blobs(digest,byte_count,first_seq) VALUES(?,?,?) ON CONFLICT(digest) DO NOTHING").bind(digest).bind(size).bind(seq).execute(&mut *self.session.tx).await.map_err(|e|self.session.fail(e))?.rows_affected();
        if inserted > 0 {
            sqlx::query("INSERT INTO currents_chunks(digest,position,bytes,chunk_digest) SELECT ?,position,bytes,chunk_digest FROM currents_staging_chunks WHERE token=? ORDER BY position").bind(digest).bind(token).execute(&mut *self.session.tx).await.map_err(|e|self.session.fail(e))?;
        }
        Ok(())
    }
    /// Content size.
    ///
    /// # Errors
    /// Returns the underlying transaction failure without exposing arbitrary SQL.
    pub async fn content_size(&mut self, digest: &[u8]) -> Result<Option<i64>, StoreError> {
        sqlx::query_scalar("SELECT byte_count FROM currents_blobs WHERE digest=?")
            .bind(digest)
            .fetch_optional(&mut *self.session.tx)
            .await
            .map_err(|e| self.session.fail(e))
    }
    /// Insert content reference.
    ///
    /// # Errors
    /// Returns the underlying transaction failure without exposing arbitrary SQL.
    pub async fn insert_content_reference(
        &mut self,
        seq: i64,
        position: i64,
        digest: &[u8],
    ) -> Result<(), StoreError> {
        sqlx::query("INSERT INTO currents_content_refs(seq,position,digest) VALUES(?,?,?)")
            .bind(seq)
            .bind(position)
            .bind(digest)
            .execute(&mut *self.session.tx)
            .await
            .map_err(|e| self.session.fail(e))?;
        Ok(())
    }
    /// Commit.
    ///
    /// # Errors
    /// Returns the underlying transaction failure without exposing arbitrary SQL.
    pub async fn commit(self) -> Result<(), StoreError> {
        if self.native_failed {
            self.session
                .rollback()
                .await
                .map_err(StoreError::outcome_unknown)?;
            return Err(StoreError::backend_message(
                "currents_authority",
                "native operation rejected",
            ));
        }
        self.session
            .commit()
            .await
            .map_err(StoreError::outcome_unknown)
    }
    /// Rollback.
    ///
    /// # Errors
    /// Returns the underlying transaction failure without exposing arbitrary SQL.
    pub async fn rollback(self) -> Result<(), StoreError> {
        self.session
            .rollback()
            .await
            .map_err(StoreError::outcome_unknown)
    }
}
/// `values` as a JSON array of strings, each escaped by `json_string`.
fn json_strings(values: &[&str]) -> String {
    let mut json = String::from("[");
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            json.push(',');
        }
        json_string(&mut json, value);
    }
    json.push(']');
    json
}
/// Append `value` as a JSON string: quote, backslash and control characters escaped.
fn json_string(out: &mut String, value: &str) {
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
}
