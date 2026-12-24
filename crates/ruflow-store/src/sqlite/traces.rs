// Contains material from MLflow 3.18.2, Copyright 2018 Databricks, Inc., licensed under Apache-2.0.
// Changed for ru-flow: see NOTICE at the root of the repository.

//! Traces (MLflow 3 "V3" trace info + spans stored in the tracking store).
//!
//! A trace = one `trace_info` row + tags + request metadata + N `spans` rows.
//! Spans arrive through the OTLP endpoint (`/v1/traces`) and the trace info
//! through `/api/3.0/mlflow/traces`; they can arrive in either order, so both
//! paths upsert.

use super::search_sql::{self, text, SqlExpr};
use super::{append_to_uri_path, parse_exp_id, placeholders, DbExt, SqliteStore};
use ruflow_core::entities::*;
use ruflow_core::error::{MlflowError, Result};
use ruflow_core::search;
use ruflow_core::store::*;
use ruflow_core::util::{format_duration_ms, format_rfc3339_ms, new_id, now_ms};
use ruflow_core::{tags as T, validation as V};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use std::collections::{BTreeMap, HashMap};

const TRACE_COLS: &str = "t.request_id, t.experiment_id, t.timestamp_ms, t.execution_time_ms, t.status, t.client_request_id, t.request_preview, t.response_preview";

fn trace_from_row(r: &rusqlite::Row) -> rusqlite::Result<TraceInfo> {
    let ts: i64 = r.get(2)?;
    let exec: Option<i64> = r.get(3)?;
    Ok(TraceInfo {
        trace_id: r.get(0)?,
        trace_location: TraceLocation::experiment(&r.get::<_, i64>(1)?.to_string()),
        request_time: Some(format_rfc3339_ms(ts)),
        execution_duration: exec.map(format_duration_ms),
        state: r.get(4)?,
        client_request_id: r.get(5)?,
        request_preview: r.get(6)?,
        response_preview: r.get(7)?,
        ..Default::default()
    })
}

/// Trace attribute search key -> SQL column.
fn trace_attr_col(key: &str) -> Option<(&'static str, bool)> {
    Some(match key {
        "request_id" | "trace_id" => ("t.request_id", false),
        "timestamp" | "timestamp_ms" => ("t.timestamp_ms", true),
        "execution_time" | "execution_time_ms" => ("t.execution_time_ms", true),
        "end_time" | "end_time_ms" => ("(t.timestamp_ms + COALESCE(t.execution_time_ms, 0))", true),
        "status" | "state" => ("t.status", false),
        "client_request_id" => ("t.client_request_id", false),
        "name" => ("t.trace_name", false),
        "experiment_id" => ("t.experiment_id", true),
        _ => return None,
    })
}

impl SqliteStore {
    pub(crate) fn tr_load(&self, c: &Connection, trace_id: &str) -> Result<TraceInfo> {
        let info = c
            .query_row(
                &format!("SELECT {TRACE_COLS} FROM trace_info t WHERE t.request_id = ?1"),
                [trace_id],
                trace_from_row,
            )
            .optional()
            .db()?
            .ok_or_else(|| {
                MlflowError::not_found(format!("Trace with ID {trace_id} is not found."))
            })?;
        let mut v = vec![info];
        self.tr_hydrate(c, &mut v)?;
        Ok(v.pop().unwrap())
    }

    fn tr_hydrate(&self, c: &Connection, infos: &mut [TraceInfo]) -> Result<()> {
        if infos.is_empty() {
            return Ok(());
        }
        let idx: HashMap<String, usize> = infos
            .iter()
            .enumerate()
            .map(|(i, t)| (t.trace_id.clone(), i))
            .collect();
        let ids: Vec<String> = infos.iter().map(|t| t.trace_id.clone()).collect();
        for chunk in ids.chunks(500) {
            let ph = placeholders(chunk.len());
            for (table, is_tag) in [("trace_tags", true), ("trace_request_metadata", false)] {
                let mut st = c
                    .prepare(&format!(
                        "SELECT request_id, key, value FROM {table} WHERE request_id IN ({ph})"
                    ))
                    .db()?;
                let rows = st
                    .query_map(params_from_iter(chunk.iter()), |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<String>>(2)?,
                        ))
                    })
                    .db()?;
                for row in rows {
                    let (id, k, v) = row.db()?;
                    let t = &mut infos[idx[&id]];
                    if is_tag {
                        t.tags.insert(k, v.unwrap_or_default());
                    } else {
                        t.trace_metadata.insert(k, v.unwrap_or_default());
                    }
                }
            }
            let mut st = c
                .prepare(&format!("SELECT request_id, trace_name FROM trace_info WHERE request_id IN ({ph}) AND trace_name IS NOT NULL"))
                .db()?;
            let rows = st
                .query_map(params_from_iter(chunk.iter()), |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .db()?;
            for row in rows {
                let (id, name) = row.db()?;
                infos[idx[&id]].tags.insert(T::TRACE_NAME.to_string(), name);
            }
            // assessments are returned with trace infos
            let mut st = c
                .prepare(&format!(
                    "SELECT trace_id, assessment_id, name, assessment_type, value, error, created_timestamp, last_updated_timestamp,
                            source_type, source_id, run_id, span_id, rationale, overrides, valid, assessment_metadata
                     FROM assessments WHERE trace_id IN ({ph})"
                ))
                .db()?;
            let rows = st
                .query_map(params_from_iter(chunk.iter()), |r| {
                    let kind: String = r.get(3)?;
                    let value: String = r.get(4)?;
                    let parsed: serde_json::Value = serde_json::from_str(&value).unwrap_or(serde_json::Value::String(value));
                    let mut a = serde_json::json!({
                        "assessment_id": r.get::<_, String>(1)?,
                        "assessment_name": r.get::<_, String>(2)?,
                        "trace_id": r.get::<_, String>(0)?,
                        "source": {"source_type": r.get::<_, String>(8)?, "source_id": r.get::<_, Option<String>>(9)?},
                        "create_time": format_rfc3339_ms(r.get(6)?),
                        "last_update_time": format_rfc3339_ms(r.get(7)?),
                        "valid": r.get::<_, bool>(14)?,
                    });
                    let key = if kind == "expectation" { "expectation" } else { "feedback" };
                    a[key] = serde_json::json!({ "value": parsed });
                    if let Some(rat) = r.get::<_, Option<String>>(12)? {
                        a["rationale"] = rat.into();
                    }
                    if let Some(s) = r.get::<_, Option<String>>(11)? {
                        a["span_id"] = s.into();
                    }
                    if let Some(s) = r.get::<_, Option<String>>(10)? {
                        a["run_id"] = s.into();
                    }
                    Ok((r.get::<_, String>(0)?, a))
                })
                .db()?;
            for row in rows {
                let (id, a) = row.db()?;
                infos[idx[&id]].assessments.push(a);
            }
        }
        Ok(())
    }

    fn tr_upsert_info(&self, tx: &Connection, info: &TraceInfo, exp: &Experiment) -> Result<()> {
        let ts = info.request_time_ms().unwrap_or_else(now_ms);
        let exec = info.execution_ms();
        let name = info.tags.get(T::TRACE_NAME).cloned();
        let session = info.trace_metadata.get("mlflow.trace.session").cloned();
        let exp_id: i64 = exp.experiment_id.parse().unwrap_or(0);
        tx.execute(
            "INSERT INTO trace_info (request_id, experiment_id, timestamp_ms, execution_time_ms, status, client_request_id,
                                     request_preview, response_preview, trace_name, session_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(request_id) DO UPDATE SET timestamp_ms = excluded.timestamp_ms,
                execution_time_ms = COALESCE(excluded.execution_time_ms, execution_time_ms),
                status = excluded.status,
                client_request_id = COALESCE(excluded.client_request_id, client_request_id),
                request_preview = COALESCE(excluded.request_preview, request_preview),
                response_preview = COALESCE(excluded.response_preview, response_preview),
                trace_name = COALESCE(excluded.trace_name, trace_name),
                session_id = COALESCE(excluded.session_id, session_id)",
            params![
                info.trace_id,
                exp_id,
                ts,
                exec,
                if info.state.is_empty() { "OK" } else { info.state.as_str() },
                info.client_request_id,
                info.request_preview,
                info.response_preview,
                name,
                session
            ],
        )
        .db()?;
        let mut tag = tx
            .prepare_cached(
                "INSERT OR REPLACE INTO trace_tags (key, value, request_id) VALUES (?1, ?2, ?3)",
            )
            .db()?;
        // As in MLflow, the trace name lives only in `trace_info.trace_name`.
        for (k, v) in info
            .tags
            .iter()
            .filter(|(k, _)| k.as_str() != T::TRACE_NAME)
        {
            tag.execute(params![k, v, info.trace_id]).db()?;
        }
        let loc = append_to_uri_path(
            exp.artifact_location.as_deref().unwrap_or(""),
            &format!("traces/{}/artifacts", info.trace_id),
        );
        tag.execute(params![T::ARTIFACT_LOCATION, loc, info.trace_id])
            .db()?;
        let mut md = tx
            .prepare_cached("INSERT OR REPLACE INTO trace_request_metadata (key, value, request_id) VALUES (?1, ?2, ?3)")
            .db()?;
        for (k, v) in &info.trace_metadata {
            md.execute(params![k, v, info.trace_id]).db()?;
        }
        Ok(())
    }

    pub(crate) fn tr_start(&self, info: &TraceInfo) -> Result<TraceInfo> {
        let exp_id = info.trace_location.experiment_id().ok_or_else(|| {
            MlflowError::invalid("trace_location.mlflow_experiment.experiment_id is required")
        })?;
        let exp_id = parse_exp_id(exp_id)?;
        if info.trace_id.is_empty() {
            return Err(MlflowError::invalid("trace_id is required"));
        }
        self.write(|tx| {
            let exp = self.load_experiment(tx, exp_id)?;
            let other: Option<i64> = tx
                .query_row("SELECT experiment_id FROM trace_info WHERE request_id = ?1", [&info.trace_id], |r| r.get(0))
                .optional()
                .db()?;
            if matches!(other, Some(o) if o != exp_id) {
                return Err(MlflowError::exists(format!(
                    "Trace with ID '{}' already exists in another experiment.",
                    info.trace_id
                )));
            }
            self.tr_upsert_info(tx, info, &exp)?;
            // Like MLflow: start_trace() is authoritative for timestamp/duration, so later
            // log_spans() calls must not overwrite them.
            tx.execute(
                "INSERT OR REPLACE INTO trace_request_metadata (key, value, request_id) VALUES ('mlflow.trace.infoFinalized', 'true', ?1)",
                [&info.trace_id],
            )
            .db()?;
            self.tr_load(tx, &info.trace_id)
        })
    }

    pub(crate) fn tr_set_tag(&self, trace_id: &str, key: &str, value: &str) -> Result<()> {
        V::validate_length("Trace tag key", V::MAX_TRACE_TAG_KEY_LENGTH, key)?;
        V::validate_length("Trace tag value", V::MAX_TRACE_TAG_VAL_LENGTH, value)?;
        self.write(|tx| {
            self.tr_load(tx, trace_id)?;
            if key == T::TRACE_NAME {
                tx.execute("UPDATE trace_info SET trace_name = ?1 WHERE request_id = ?2", params![value, trace_id])
                    .db()?;
            } else {
                tx.execute(
                    "INSERT OR REPLACE INTO trace_tags (key, value, request_id) VALUES (?1, ?2, ?3)",
                    params![key, value, trace_id],
                )
                .db()?;
            }
            Ok(())
        })
    }

    pub(crate) fn tr_delete_tag(&self, trace_id: &str, key: &str) -> Result<()> {
        self.write(|tx| {
            self.tr_load(tx, trace_id)?;
            let n = if key == T::TRACE_NAME {
                tx.execute(
                    "UPDATE trace_info SET trace_name = NULL WHERE request_id = ?1 AND trace_name IS NOT NULL",
                    params![trace_id],
                )
                .db()?
            } else {
                tx.execute("DELETE FROM trace_tags WHERE request_id = ?1 AND key = ?2", params![trace_id, key]).db()?
            };
            if n == 0 {
                return Err(MlflowError::not_found(format!(
                    "No trace tag with key '{key}' for trace with ID '{trace_id}'"
                )));
            }
            Ok(())
        })
    }

    pub(crate) fn tr_search(&self, req: &SearchTraces) -> Result<Page<TraceInfo>> {
        let max = req.max_results.unwrap_or(SEARCH_TRACES_DEFAULT_MAX_RESULTS);
        let offset = search::parse_page_token(req.page_token.as_deref())?;
        let exp_ids: Vec<i64> = req
            .experiment_ids
            .iter()
            .map(|s| parse_exp_id(s))
            .collect::<Result<_>>()?;
        if exp_ids.is_empty() {
            return Err(MlflowError::invalid(
                "At least one experiment ID must be specified to search traces.",
            ));
        }
        let mut e = SqlExpr::default();
        e.push(
            format!("t.experiment_id IN ({})", placeholders(exp_ids.len())),
            exp_ids.iter().map(|i| SqlValue::Integer(*i)),
        );
        if !req.filter.trim().is_empty() {
            for raw in search::parse_raw(&req.filter)? {
                let prefix = raw.prefix.as_deref().unwrap_or("attributes");
                let (sql, p) = match prefix {
                    "attribute" | "attributes" | "attr" | "trace" | "info" => {
                        let key = raw.key.as_str();
                        if key == "run_id" {
                            let c = search::Clause {
                                entity: search::Entity::Tag,
                                key: "mlflow.sourceRun".into(),
                                op: raw.op,
                                value: raw.value.clone(),
                            };
                            search_sql::kv_subquery(
                                "t.request_id",
                                "trace_request_metadata",
                                "request_id",
                                "key",
                                "value",
                                &c,
                                "",
                            )?
                        } else {
                            let (col, numeric) = trace_attr_col(key).ok_or_else(|| {
                                MlflowError::invalid(format!("Invalid attribute key '{key}' specified."))
                            })?;
                            if numeric {
                                search_sql::num_cmp(col, raw.op, &raw.value)?
                            } else {
                                search_sql::string_cmp(col, raw.op, &raw.value)?
                            }
                        }
                    }
                    "tag" | "tags" if raw.key == T::TRACE_NAME => search_sql::string_cmp("t.trace_name", raw.op, &raw.value)?,
                    "tag" | "tags" | "metadata" | "request_metadata" => {
                        let table = if prefix.starts_with("tag") { "trace_tags" } else { "trace_request_metadata" };
                        let c = search::Clause {
                            entity: search::Entity::Tag,
                            key: raw.key.clone(),
                            op: raw.op,
                            value: raw.value.clone(),
                        };
                        search_sql::kv_subquery("t.request_id", table, "request_id", "key", "value", &c, "")?
                    }
                    other => {
                        return Err(MlflowError::invalid(format!(
                            "Invalid entity type '{other}'. Valid values are ['tag', 'attribute', 'request_metadata']"
                        )))
                    }
                };
                e.push(sql, p);
            }
        }
        let mut order_sql = Vec::new();
        for ob in &req.order_by {
            let parsed = search::parse_raw(&format!(
                "{} = 'x'",
                ob.split_whitespace().next().unwrap_or("")
            ))
            .ok()
            .and_then(|v| v.into_iter().next());
            let asc = !ob.to_ascii_uppercase().ends_with(" DESC");
            match parsed {
                Some(raw)
                    if raw
                        .prefix
                        .as_deref()
                        .is_none_or(|p| p.starts_with("attr") || p == "trace") =>
                {
                    let (col, _) = trace_attr_col(&raw.key).ok_or_else(|| {
                        MlflowError::invalid(format!("Invalid order_by key '{}'", raw.key))
                    })?;
                    order_sql.push(format!("{col} {}", if asc { "ASC" } else { "DESC" }));
                }
                _ => {
                    return Err(MlflowError::invalid(format!(
                        "Invalid order_by clause '{ob}'"
                    )))
                }
            }
        }
        if order_sql.is_empty() {
            order_sql.push("t.timestamp_ms DESC".into());
        }
        order_sql.push("t.request_id ASC".into());
        let sql = format!(
            "SELECT {TRACE_COLS} FROM trace_info t WHERE 1=1{} ORDER BY {} LIMIT ? OFFSET ?",
            e.where_clause(),
            order_sql.join(", ")
        );
        let mut params = e.params;
        params.push(SqlValue::Integer(max as i64));
        params.push(SqlValue::Integer(offset as i64));
        self.read(|c| {
            let mut st = c.prepare(&sql).db()?;
            let mut infos: Vec<TraceInfo> = st
                .query_map(params_from_iter(params.iter()), trace_from_row)
                .db()?
                .collect::<rusqlite::Result<_>>()
                .db()?;
            self.tr_hydrate(c, &mut infos)?;
            let next =
                (infos.len() == max && max > 0).then(|| search::create_page_token(offset + max));
            Ok(Page::new(infos, next))
        })
    }

    pub(crate) fn tr_delete(
        &self,
        experiment_id: &str,
        max_timestamp_millis: Option<i64>,
        max_traces: Option<usize>,
        trace_ids: &[String],
    ) -> Result<usize> {
        let exp_id = parse_exp_id(experiment_id)?;
        if max_timestamp_millis.is_none() && trace_ids.is_empty() {
            return Err(MlflowError::invalid(
                "Either `max_timestamp_millis` or `trace_ids` must be specified.",
            ));
        }
        if max_timestamp_millis.is_some() && !trace_ids.is_empty() {
            return Err(MlflowError::invalid(
                "Only one of `max_timestamp_millis` and `trace_ids` can be specified.",
            ));
        }
        self.write(|tx| {
            let ids: Vec<String> = if let Some(ts) = max_timestamp_millis {
                let mut st = tx
                    .prepare(
                        "SELECT request_id FROM trace_info WHERE experiment_id = ?1 AND timestamp_ms <= ?2
                         ORDER BY timestamp_ms ASC LIMIT ?3",
                    )
                    .db()?;
                let rows = st
                    .query_map(params![exp_id, ts, max_traces.map(|m| m as i64).unwrap_or(-1)], |r| r.get(0))
                    .db()?;
                rows.collect::<rusqlite::Result<_>>().db()?
            } else {
                trace_ids.to_vec()
            };
            let mut n = 0;
            for chunk in ids.chunks(500) {
                let ph = placeholders(chunk.len());
                let mut p: Vec<SqlValue> = vec![SqlValue::Integer(exp_id)];
                p.extend(chunk.iter().map(|s| text(s)));
                n += tx
                    .execute(
                        &format!("DELETE FROM trace_info WHERE experiment_id = ? AND request_id IN ({ph})"),
                        params_from_iter(p.iter()),
                    )
                    .db()?;
            }
            Ok(n)
        })
    }

    pub(crate) fn tr_log_spans(&self, experiment_id: &str, spans: &[SpanRecord]) -> Result<()> {
        let exp_id = parse_exp_id(experiment_id)?;
        self.write(|tx| {
            let exp = self.load_experiment(tx, exp_id)?;
            // Group by trace to create/refresh the parent trace_info rows.
            let mut by_trace: BTreeMap<&str, Vec<&SpanRecord>> = BTreeMap::new();
            for s in spans {
                by_trace.entry(s.trace_id.as_str()).or_default().push(s);
            }
            for (trace_id, spans) in by_trace {
                let exists: bool = tx
                    .query_row("SELECT 1 FROM trace_info WHERE request_id = ?1", [trace_id], |_| Ok(()))
                    .optional()
                    .db()?
                    .is_some();
                let start = spans.iter().map(|s| s.start_time_unix_nano).min().unwrap_or(0);
                let end = spans.iter().filter_map(|s| s.end_time_unix_nano).max();
                let root = spans.iter().find(|s| s.parent_span_id.is_none());
                if !exists {
                    let mut info = TraceInfo {
                        trace_id: trace_id.to_string(),
                        trace_location: TraceLocation::experiment(&exp.experiment_id),
                        request_time: Some(format_rfc3339_ms(start / 1_000_000)),
                        execution_duration: end.map(|e| format_duration_ms((e - start) / 1_000_000)),
                        state: root.map(|r| r.status.clone()).unwrap_or_else(|| "IN_PROGRESS".into()),
                        ..Default::default()
                    };
                    if let Some(r) = root {
                        info.tags.insert(T::TRACE_NAME.into(), r.name.clone());
                    }
                    self.tr_upsert_info(tx, &info, &exp)?;
                } else if let Some(r) = root {
                    if let Some(e) = r.end_time_unix_nano {
                        tx.execute(
                            "UPDATE trace_info SET execution_time_ms = ?1, status = ?2 WHERE request_id = ?3 AND execution_time_ms IS NULL",
                            params![(e - r.start_time_unix_nano) / 1_000_000, r.status, trace_id],
                        )
                        .db()?;
                    }
                }
                let mut ins = tx
                    .prepare_cached(
                        "INSERT OR REPLACE INTO spans (trace_id, experiment_id, span_id, parent_span_id, name, type, status,
                                                       start_time_unix_nano, end_time_unix_nano, content)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    )
                    .db()?;
                for s in spans {
                    ins.execute(params![
                        s.trace_id,
                        exp_id,
                        s.span_id,
                        s.parent_span_id,
                        s.name,
                        s.span_type,
                        s.status,
                        s.start_time_unix_nano,
                        s.end_time_unix_nano,
                        s.content
                    ])
                    .db()?;
                }
                tx.execute(
                    "INSERT OR REPLACE INTO trace_tags (key, value, request_id) VALUES (?1, 'TRACKING_STORE', ?2)",
                    params![T::SPANS_LOCATION, trace_id],
                )
                .db()?;
            }
            Ok(())
        })
    }

    pub(crate) fn tr_get(&self, trace_id: &str) -> Result<Trace> {
        self.read(|c| {
            let info = self.tr_load(c, trace_id)?;
            let mut st = c
                .prepare_cached(
                    "SELECT trace_id, span_id, parent_span_id, name, type, status, start_time_unix_nano, end_time_unix_nano, content
                     FROM spans WHERE trace_id = ?1 ORDER BY start_time_unix_nano",
                )
                .db()?;
            let spans = st
                .query_map([trace_id], |r| {
                    Ok(SpanRecord {
                        trace_id: r.get(0)?,
                        span_id: r.get(1)?,
                        parent_span_id: r.get(2)?,
                        name: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                        span_type: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                        status: r.get(5)?,
                        start_time_unix_nano: r.get(6)?,
                        end_time_unix_nano: r.get(7)?,
                        content: r.get(8)?,
                    })
                })
                .db()?
                .collect::<rusqlite::Result<Vec<_>>>()
                .db()?;
            Ok(Trace { trace_info: info, spans })
        })
    }

    pub(crate) fn tr_link_to_run(&self, trace_ids: &[String], run_id: &str) -> Result<()> {
        if trace_ids.len() > 100 {
            return Err(MlflowError::invalid(format!(
                "Cannot link more than 100 traces to a run in a single request. Provided {} traces.",
                trace_ids.len()
            )));
        }
        let now = now_ms();
        self.write(|tx| {
            self.load_run_info(tx, run_id)?;
            for t in trace_ids {
                tx.execute(
                    "INSERT OR IGNORE INTO entity_associations (association_id, source_type, source_id, destination_type, destination_id, created_time)
                     VALUES (?1, 'TRACE', ?2, 'RUN', ?3, ?4)",
                    params![new_id(), t, run_id, now],
                )
                .db()?;
            }
            Ok(())
        })
    }
}
