//! `ruflow gc`: permanently delete runs and experiments in the `deleted` stage.
//!
//! MLflow does this with hand-written per-table deletes. We instead *ask SQLite*
//! which tables point at the row being removed (`pragma_foreign_key_list`) and
//! delete children before parents, recursively. New tables added by future schema
//! versions are therefore handled automatically.

use super::{DbExt, SqliteStore};
use ruflow_core::error::Result;
use rusqlite::Transaction;

struct Fk {
    child: String,
    child_cols: Vec<String>,
    parent_cols: Vec<String>,
    on_delete: String,
}

fn quote(id: &str) -> String {
    format!("\"{}\"", id.replace('"', "\"\""))
}

fn foreign_keys_to(tx: &Transaction, parent: &str) -> Result<Vec<Fk>> {
    let mut tables = tx
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .db()?;
    let names: Vec<String> = tables
        .query_map([], |r| r.get(0))
        .db()?
        .collect::<rusqlite::Result<_>>()
        .db()?;
    let mut out = Vec::new();
    for t in names {
        let mut st = tx
            .prepare(r#"SELECT id, "table", "from", "to", on_delete FROM pragma_foreign_key_list(?1) ORDER BY id, seq"#)
            .db()?;
        let rows: Vec<(i64, String, String, Option<String>, String)> = st
            .query_map([&t], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .db()?
            .collect::<rusqlite::Result<_>>()
            .db()?;
        let mut cur: Option<(i64, Fk)> = None;
        for (id, ptable, from, to, on_delete) in rows {
            if ptable != parent {
                continue;
            }
            match &mut cur {
                Some((cid, fk)) if *cid == id => {
                    fk.child_cols.push(from);
                    fk.parent_cols.push(to.unwrap_or_default());
                }
                _ => {
                    if let Some((_, fk)) = cur.take() {
                        out.push(fk);
                    }
                    cur = Some((
                        id,
                        Fk {
                            child: t.clone(),
                            child_cols: vec![from],
                            parent_cols: vec![to.unwrap_or_default()],
                            on_delete,
                        },
                    ));
                }
            }
        }
        if let Some((_, fk)) = cur {
            out.push(fk);
        }
    }
    Ok(out)
}

/// Delete rows of `table` matching `where_sql` (with one bound `?1`), children first.
fn purge(
    tx: &Transaction,
    table: &str,
    where_sql: &str,
    arg: &rusqlite::types::Value,
    depth: usize,
) -> Result<usize> {
    if depth < 8 {
        for fk in foreign_keys_to(tx, table)? {
            let action = fk.on_delete.to_ascii_uppercase();
            if fk.child == table || action == "SET NULL" || action == "SET DEFAULT" {
                continue; // SQLite applies these itself
            }
            let cols = |v: &[String]| v.iter().map(|c| quote(c)).collect::<Vec<_>>().join(", ");
            let child_where = format!(
                "({}) IN (SELECT {} FROM {} WHERE {})",
                cols(&fk.child_cols),
                cols(&fk.parent_cols),
                quote(table),
                where_sql
            );
            purge(tx, &fk.child, &child_where, arg, depth + 1)?;
        }
    }
    tx.execute(
        &format!("DELETE FROM {} WHERE {}", quote(table), where_sql),
        [arg],
    )
    .db()
}

impl SqliteStore {
    /// Hard-delete runs deleted before `deleted_before_ms` (all if `None`) and deleted
    /// experiments last updated before it. `delete_artifacts` is called with each
    /// purged run's artifact URI first, so artifacts never outlive their metadata.
    /// Returns `(runs, experiments)` removed.
    pub fn gc(
        &self,
        deleted_before_ms: Option<i64>,
        delete_artifacts: &dyn Fn(&str),
    ) -> Result<(usize, usize)> {
        let threshold = deleted_before_ms.unwrap_or(i64::MAX);
        self.write(|tx| {
            let runs: Vec<(String, String)> = {
                let mut st = tx
                    .prepare(
                        "SELECT run_uuid, artifact_uri FROM runs WHERE (lifecycle_stage = 'deleted' AND COALESCE(deleted_time, 0) <= ?1)
                         OR experiment_id IN (SELECT experiment_id FROM experiments WHERE lifecycle_stage = 'deleted' AND COALESCE(last_update_time, 0) <= ?1)",
                    )
                    .db()?;
                let rows = st.query_map([threshold], |r| Ok((r.get(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default()))).db()?;
                rows.collect::<rusqlite::Result<_>>().db()?
            };
            for (run_id, uri) in &runs {
                delete_artifacts(uri);
                purge(tx, "runs", "run_uuid = ?1", &rusqlite::types::Value::Text(run_id.clone()), 0)?;
            }
            let exps: Vec<i64> = {
                let mut st = tx
                    .prepare("SELECT experiment_id FROM experiments WHERE lifecycle_stage = 'deleted' AND COALESCE(last_update_time, 0) <= ?1")
                    .db()?;
                let rows = st.query_map([threshold], |r| r.get(0)).db()?;
                rows.collect::<rusqlite::Result<_>>().db()?
            };
            for id in &exps {
                purge(tx, "experiments", "experiment_id = ?1", &rusqlite::types::Value::Integer(*id), 0)?;
            }
            Ok((runs.len(), exps.len()))
        })
    }
}
