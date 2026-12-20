//! Translate validated search clauses into parameterized SQL.
//!
//! Every user value is bound as a parameter (never interpolated), so filters
//! cannot inject SQL. Column/table names only come from fixed whitelists.

use ruflow_core::error::{MlflowError, Result};
use ruflow_core::search::{Clause, Op, Value};
use rusqlite::types::Value as SqlValue;

/// A SQL boolean expression plus its bound parameters.
#[derive(Default, Debug)]
pub(crate) struct SqlExpr {
    pub sql: Vec<String>,
    pub params: Vec<SqlValue>,
}

impl SqlExpr {
    pub fn push(&mut self, sql: String, params: impl IntoIterator<Item = SqlValue>) {
        self.sql.push(sql);
        self.params.extend(params);
    }
    pub fn where_clause(&self) -> String {
        if self.sql.is_empty() {
            String::new()
        } else {
            format!(" AND {}", self.sql.join(" AND "))
        }
    }
}

pub(crate) fn text(s: &str) -> SqlValue {
    SqlValue::Text(s.to_string())
}

/// `col <op> ?` for string comparisons, honoring ILIKE and IN lists.
pub(crate) fn string_cmp(col: &str, op: Op, value: &Value) -> Result<(String, Vec<SqlValue>)> {
    Ok(match (op, value) {
        (Op::In | Op::NotIn, Value::List(items)) => {
            if items.is_empty() {
                // `x IN ()` is false, `x NOT IN ()` is true
                return Ok((if op == Op::In { "0".into() } else { "1".into() }, vec![]));
            }
            let ph = super::placeholders(items.len());
            (
                format!("{col} {} ({ph})", op.sql()),
                items.iter().map(|s| text(s)).collect(),
            )
        }
        (Op::ILike, Value::Str(s)) => (format!("lower({col}) LIKE lower(?)"), vec![text(s)]),
        (Op::Eq | Op::Ne | Op::Like | Op::Lt | Op::Le | Op::Gt | Op::Ge, Value::Str(s)) => {
            (format!("{col} {} ?", op.sql()), vec![text(s)])
        }
        (Op::IsNull, _) => (format!("{col} IS NULL"), vec![]),
        (Op::IsNotNull, _) => (format!("{col} IS NOT NULL"), vec![]),
        _ => {
            return Err(MlflowError::invalid(format!(
                "Invalid comparison {} for value {value:?}",
                op.sql()
            )))
        }
    })
}

/// `col <op> ?` for numeric comparisons.
pub(crate) fn num_cmp(col: &str, op: Op, value: &Value) -> Result<(String, Vec<SqlValue>)> {
    let v = value
        .as_num()
        .ok_or_else(|| MlflowError::invalid(format!("Expected a numeric value, got {value:?}")))?;
    if !matches!(op, Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge) {
        return Err(MlflowError::invalid(format!(
            "Invalid numeric comparator {}",
            op.sql()
        )));
    }
    let p = if v.fract() == 0.0 && v.abs() < 9.0e15 {
        SqlValue::Integer(v as i64)
    } else {
        SqlValue::Real(v)
    };
    Ok((format!("{col} {} ?", op.sql()), vec![p]))
}

/// Key/value side table filter: `<id_col> IN (SELECT <fk> FROM <table> WHERE <key>=? AND <val> op ?)`.
/// `IS NULL` becomes "has no such key".
pub(crate) fn kv_subquery(
    id_col: &str,
    table: &str,
    fk: &str,
    key_col: &str,
    val_col: &str,
    clause: &Clause,
    extra_where: &str,
) -> Result<(String, Vec<SqlValue>)> {
    let mut params = vec![text(&clause.key)];
    let sql = match clause.op {
        Op::IsNull => {
            format!("{id_col} NOT IN (SELECT {fk} FROM {table} WHERE {key_col} = ?{extra_where})")
        }
        Op::IsNotNull => {
            format!("{id_col} IN (SELECT {fk} FROM {table} WHERE {key_col} = ?{extra_where})")
        }
        _ => {
            let (cmp, p) = if matches!(clause.value, Value::Num(_)) {
                num_cmp(val_col, clause.op, &clause.value)?
            } else {
                string_cmp(val_col, clause.op, &clause.value)?
            };
            params.extend(p);
            format!(
                "{id_col} IN (SELECT {fk} FROM {table} WHERE {key_col} = ?{extra_where} AND {cmp})"
            )
        }
    };
    Ok((sql, params))
}

/// Filters for `search_runs`, against `runs r`.
pub(crate) fn run_filter(clauses: &[Clause]) -> Result<SqlExpr> {
    use ruflow_core::search::Entity::*;
    let mut e = SqlExpr::default();
    for c in clauses {
        let (sql, params) = match c.entity {
            Metric => {
                // NaN metrics never satisfy a comparison (IEEE semantics)
                let (cmp, p) = num_cmp("value", c.op, &c.value)?;
                let mut params = vec![text(&c.key)];
                params.extend(p);
                (
                    format!(
                        "r.run_uuid IN (SELECT run_uuid FROM latest_metrics WHERE key = ? AND is_nan = 0 AND {cmp})"
                    ),
                    params,
                )
            }
            Param => kv_subquery("r.run_uuid", "params", "run_uuid", "key", "value", c, "")?,
            Tag => kv_subquery("r.run_uuid", "tags", "run_uuid", "key", "value", c, "")?,
            Attribute => {
                let col = match c.key.as_str() {
                    "run_id" => "r.run_uuid",
                    "run_name" => "r.name",
                    "user_id" => "r.user_id",
                    "status" => "r.status",
                    "artifact_uri" => "r.artifact_uri",
                    "start_time" => "r.start_time",
                    "end_time" => "r.end_time",
                    other => {
                        return Err(MlflowError::invalid(format!(
                            "Invalid attribute key '{other}'"
                        )))
                    }
                };
                if matches!(c.key.as_str(), "start_time" | "end_time") {
                    num_cmp(col, c.op, &c.value)?
                } else {
                    string_cmp(col, c.op, &c.value)?
                }
            }
            Dataset => {
                let (col, join) = match c.key.as_str() {
                    "name" => ("d.name", ""),
                    "digest" => ("d.digest", ""),
                    "context" => (
                        "it.value",
                        " JOIN input_tags it ON it.input_uuid = i.input_uuid AND it.name = 'mlflow.data.context'",
                    ),
                    other => return Err(MlflowError::invalid(format!("Invalid dataset key '{other}'"))),
                };
                let (cmp, p) = string_cmp(col, c.op, &c.value)?;
                (
                    format!(
                        "r.run_uuid IN (SELECT i.destination_id FROM inputs i JOIN datasets d ON d.dataset_uuid = i.source_id{join} \
                         WHERE i.source_type = 'DATASET' AND i.destination_type = 'RUN' AND {cmp})"
                    ),
                    p,
                )
            }
        };
        e.push(sql, params);
    }
    Ok(e)
}
