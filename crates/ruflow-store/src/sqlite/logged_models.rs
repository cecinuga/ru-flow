// Contains material from MLflow 3.18.2, Copyright 2018 Databricks, Inc., licensed under Apache-2.0.
// Changed for ru-flow: see NOTICE at the root of the repository.

//! Logged models (MLflow 3): first-class model entities with their own
//! params, tags and metrics, linked to the runs that produced/consumed them.

use super::search_sql::{self, text, SqlExpr};
use super::{append_to_uri_path, parse_exp_id, placeholders, DbExt, SqliteStore};
use ruflow_core::entities::*;
use ruflow_core::error::{MlflowError, Result};
use ruflow_core::search::{self, Entity, Value};
use ruflow_core::store::*;
use ruflow_core::util::{new_id, now_ms, random_run_name};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use std::collections::HashMap;

const LM_COLS: &str = "m.model_id, m.experiment_id, m.name, m.artifact_location, m.creation_timestamp_ms, m.last_updated_timestamp_ms, m.status, m.model_type, m.source_run_id, m.status_message";

fn lm_from_row(r: &rusqlite::Row) -> rusqlite::Result<LoggedModel> {
    Ok(LoggedModel {
        info: LoggedModelInfo {
            model_id: r.get(0)?,
            experiment_id: r.get::<_, i64>(1)?.to_string(),
            name: r.get(2)?,
            artifact_uri: r.get(3)?,
            creation_timestamp_ms: r.get(4)?,
            last_updated_timestamp_ms: r.get(5)?,
            status: LoggedModelStatus::from_int(r.get(6)?)
                .as_proto()
                .to_string(),
            model_type: Some(r.get::<_, Option<String>>(7)?.unwrap_or_default()),
            source_run_id: r.get(8)?,
            status_message: r.get(9)?,
            ..Default::default()
        },
        data: LoggedModelData::default(),
    })
}

impl SqliteStore {
    fn lm_hydrate(&self, c: &Connection, models: &mut [LoggedModel]) -> Result<()> {
        if models.is_empty() {
            return Ok(());
        }
        let idx: HashMap<String, usize> = models
            .iter()
            .enumerate()
            .map(|(i, m)| (m.info.model_id.clone(), i))
            .collect();
        let ids: Vec<String> = models.iter().map(|m| m.info.model_id.clone()).collect();
        for chunk in ids.chunks(500) {
            let ph = placeholders(chunk.len());
            let mut st = c
                .prepare(&format!("SELECT model_id, tag_key, tag_value FROM logged_model_tags WHERE model_id IN ({ph}) ORDER BY tag_key"))
                .db()?;
            for row in st
                .query_map(params_from_iter(chunk.iter()), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .db()?
            {
                let (id, k, v) = row.db()?;
                models[idx[&id]].info.tags.push(KeyValue::new(k, v));
            }
            let mut st = c
                .prepare(&format!("SELECT model_id, param_key, param_value FROM logged_model_params WHERE model_id IN ({ph})"))
                .db()?;
            for row in st
                .query_map(params_from_iter(chunk.iter()), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .db()?
            {
                let (id, k, v) = row.db()?;
                models[idx[&id]].data.params.push(KeyValue::new(k, v));
            }
            let mut st = c
                .prepare(&format!(
                    "SELECT model_id, metric_name, metric_timestamp_ms, metric_step, metric_value, run_id, dataset_name, dataset_digest
                     FROM logged_model_metrics WHERE model_id IN ({ph}) ORDER BY metric_name, metric_step, metric_timestamp_ms"
                ))
                .db()?;
            for row in st
                .query_map(params_from_iter(chunk.iter()), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        Metric {
                            key: r.get(1)?,
                            timestamp: r.get(2)?,
                            step: r.get(3)?,
                            value: r.get::<_, Option<f64>>(4)?.unwrap_or(f64::NAN),
                            run_id: r.get(5)?,
                            dataset_name: r.get(6)?,
                            dataset_digest: r.get(7)?,
                            model_id: Some(r.get(0)?),
                        },
                    ))
                })
                .db()?
            {
                let (id, m) = row.db()?;
                models[idx[&id]].data.metrics.push(m);
            }
        }
        Ok(())
    }

    pub(crate) fn lm_load(&self, c: &Connection, model_id: &str) -> Result<LoggedModel> {
        let m = c
            .query_row(
                &format!("SELECT {LM_COLS} FROM logged_models m WHERE m.model_id = ?1 AND m.lifecycle_stage != 'deleted'"),
                [model_id],
                lm_from_row,
            )
            .optional()
            .db()?
            .ok_or_else(|| MlflowError::not_found(format!("Logged model with ID '{model_id}' not found.")))?;
        let mut v = vec![m];
        self.lm_hydrate(c, &mut v)?;
        Ok(v.pop().unwrap())
    }

    /// Mirror metrics logged with `model_id` into `logged_model_metrics`.
    pub(crate) fn lm_log_metrics(
        tx: &Connection,
        run_id: &str,
        exp_id: i64,
        metrics: &[Metric],
    ) -> Result<()> {
        let mut ins = tx
            .prepare_cached(
                "INSERT OR REPLACE INTO logged_model_metrics (model_id, metric_name, metric_timestamp_ms, metric_step, metric_value,
                    experiment_id, run_id, dataset_uuid, dataset_name, dataset_digest)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, ?8, ?9)",
            )
            .db()?;
        for m in metrics {
            if let Some(model_id) = m.model_id.as_deref().filter(|s| !s.is_empty()) {
                let v = if m.value.is_nan() {
                    None
                } else {
                    Some(m.value)
                };
                ins.execute(params![
                    model_id,
                    m.key,
                    m.timestamp,
                    m.step,
                    v,
                    exp_id,
                    run_id,
                    m.dataset_name,
                    m.dataset_digest
                ])
                .db()?;
            }
        }
        Ok(())
    }

    pub(crate) fn lm_create(&self, req: &CreateLoggedModel) -> Result<LoggedModel> {
        let exp_id = parse_exp_id(&req.experiment_id)?;
        let model_id = format!("m-{}", new_id());
        let now = now_ms();
        let name = req
            .name
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(random_run_name);
        self.write(|tx| {
            let exp = self.load_experiment(tx, exp_id)?;
            if exp.lifecycle_stage != LIFECYCLE_ACTIVE {
                return Err(MlflowError::invalid(format!(
                    "The experiment {exp_id} must be in the 'active' state. Current state is {}.",
                    exp.lifecycle_stage
                )));
            }
            let loc = append_to_uri_path(
                exp.artifact_location.as_deref().unwrap_or(""),
                &format!("models/{model_id}/artifacts"),
            );
            tx.execute(
                "INSERT INTO logged_models (model_id, experiment_id, name, artifact_location, creation_timestamp_ms,
                    last_updated_timestamp_ms, status, lifecycle_stage, model_type, source_run_id, status_message)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6, 'active', ?7, ?8, NULL)",
                params![
                    model_id,
                    exp_id,
                    name,
                    loc,
                    now,
                    LoggedModelStatus::Pending.as_int(),
                    req.model_type.clone().unwrap_or_default(),
                    req.source_run_id
                ],
            )
            .db()?;
            for t in &req.tags {
                tx.execute(
                    "INSERT OR REPLACE INTO logged_model_tags (model_id, experiment_id, tag_key, tag_value) VALUES (?1, ?2, ?3, ?4)",
                    params![model_id, exp_id, t.key, t.value],
                )
                .db()?;
            }
            for p in &req.params {
                tx.execute(
                    "INSERT OR REPLACE INTO logged_model_params (model_id, experiment_id, param_key, param_value) VALUES (?1, ?2, ?3, ?4)",
                    params![model_id, exp_id, p.key, p.value],
                )
                .db()?;
            }
            self.lm_load(tx, &model_id)
        })
    }

    pub(crate) fn lm_finalize(
        &self,
        model_id: &str,
        status: LoggedModelStatus,
    ) -> Result<LoggedModel> {
        self.write(|tx| {
            self.lm_load(tx, model_id)?;
            tx.execute(
                "UPDATE logged_models SET status = ?1, last_updated_timestamp_ms = ?2 WHERE model_id = ?3",
                params![status.as_int(), now_ms(), model_id],
            )
            .db()?;
            self.lm_load(tx, model_id)
        })
    }

    pub(crate) fn lm_delete(&self, model_id: &str) -> Result<()> {
        self.write(|tx| {
            self.lm_load(tx, model_id)?;
            tx.execute(
                "UPDATE logged_models SET lifecycle_stage = 'deleted', last_updated_timestamp_ms = ?1 WHERE model_id = ?2",
                params![now_ms(), model_id],
            )
            .db()?;
            Ok(())
        })
    }

    pub(crate) fn lm_set_tags(
        &self,
        model_id: &str,
        tags: &[LoggedModelTag],
    ) -> Result<LoggedModel> {
        self.write(|tx| {
            let m = self.lm_load(tx, model_id)?;
            let exp_id: i64 = m.info.experiment_id.parse().unwrap_or(0);
            for t in tags {
                tx.execute(
                    "INSERT OR REPLACE INTO logged_model_tags (model_id, experiment_id, tag_key, tag_value) VALUES (?1, ?2, ?3, ?4)",
                    params![model_id, exp_id, t.key, t.value],
                )
                .db()?;
            }
            tx.execute(
                "UPDATE logged_models SET last_updated_timestamp_ms = ?1 WHERE model_id = ?2",
                params![now_ms(), model_id],
            )
            .db()?;
            self.lm_load(tx, model_id)
        })
    }

    pub(crate) fn lm_delete_tag(&self, model_id: &str, key: &str) -> Result<()> {
        self.write(|tx| {
            self.lm_load(tx, model_id)?;
            let n = tx
                .execute(
                    "DELETE FROM logged_model_tags WHERE model_id = ?1 AND tag_key = ?2",
                    params![model_id, key],
                )
                .db()?;
            if n == 0 {
                return Err(MlflowError::not_found(format!(
                    "No tag with key '{key}' found for model '{model_id}'."
                )));
            }
            Ok(())
        })
    }

    pub(crate) fn lm_log_params(
        &self,
        model_id: &str,
        params_: &[LoggedModelParameter],
    ) -> Result<()> {
        self.write(|tx| {
            let m = self.lm_load(tx, model_id)?;
            let exp_id: i64 = m.info.experiment_id.parse().unwrap_or(0);
            for p in params_ {
                tx.execute(
                    "INSERT OR REPLACE INTO logged_model_params (model_id, experiment_id, param_key, param_value) VALUES (?1, ?2, ?3, ?4)",
                    params![model_id, exp_id, p.key, p.value],
                )
                .db()?;
            }
            Ok(())
        })
    }

    pub(crate) fn lm_search(&self, req: &SearchLoggedModels) -> Result<Page<LoggedModel>> {
        let max = req
            .max_results
            .unwrap_or(SEARCH_LOGGED_MODEL_MAX_RESULTS_DEFAULT);
        let offset = search::parse_page_token(req.page_token.as_deref())?;
        let exp_ids: Vec<i64> = req
            .experiment_ids
            .iter()
            .map(|s| parse_exp_id(s))
            .collect::<Result<_>>()?;
        if exp_ids.is_empty() {
            return Err(MlflowError::invalid(
                "At least one experiment ID must be specified.",
            ));
        }
        let clauses = search::parse_logged_model_filter(&req.filter)?;
        let mut e = SqlExpr::default();
        e.push(
            format!("m.experiment_id IN ({})", placeholders(exp_ids.len())),
            exp_ids.iter().map(|i| SqlValue::Integer(*i)),
        );
        e.push("m.lifecycle_stage = 'active'".into(), []);
        // Dataset filters scope metric comparisons.
        let mut ds_sql = String::new();
        let mut ds_params: Vec<SqlValue> = Vec::new();
        if !req.datasets.is_empty() {
            let parts: Vec<String> = req
                .datasets
                .iter()
                .map(|(n, d)| {
                    ds_params.push(text(n));
                    match d {
                        Some(d) => {
                            ds_params.push(text(d));
                            "(dataset_name = ? AND dataset_digest = ?)".to_string()
                        }
                        None => "(dataset_name = ?)".to_string(),
                    }
                })
                .collect();
            ds_sql = format!(" AND ({})", parts.join(" OR "));
        }
        for c in &clauses {
            let (sql, p) = match c.entity {
                Entity::Attribute => {
                    let (col, numeric) = match c.key.as_str() {
                        "name" => ("m.name", false),
                        "model_id" => ("m.model_id", false),
                        "model_type" => ("m.model_type", false),
                        "source_run_id" => ("m.source_run_id", false),
                        "status" => ("m.status", false),
                        "creation_timestamp" | "creation_time" => ("m.creation_timestamp_ms", true),
                        "last_updated_timestamp" => ("m.last_updated_timestamp_ms", true),
                        k => {
                            return Err(MlflowError::invalid(format!(
                                "Invalid attribute key '{k}'"
                            )))
                        }
                    };
                    if c.key == "status" {
                        // status filters use the short names: 'READY', 'PENDING', 'FAILED'
                        let map = |s: &str| LoggedModelStatus::parse(s).as_int();
                        let v = match &c.value {
                            Value::Str(s) => Value::Num(map(s) as f64),
                            Value::List(l) => {
                                Value::List(l.iter().map(|s| map(s).to_string()).collect())
                            }
                            other => other.clone(),
                        };
                        match v {
                            Value::Num(_) => search_sql::num_cmp(col, c.op, &v)?,
                            _ => search_sql::string_cmp(&format!("CAST({col} AS TEXT)"), c.op, &v)?,
                        }
                    } else if numeric {
                        search_sql::num_cmp(col, c.op, &c.value)?
                    } else {
                        search_sql::string_cmp(col, c.op, &c.value)?
                    }
                }
                Entity::Metric => {
                    let (cmp, p) = search_sql::num_cmp("metric_value", c.op, &c.value)?;
                    let mut params = vec![text(&c.key)];
                    params.extend(ds_params.iter().cloned());
                    params.extend(p);
                    (
                        format!("m.model_id IN (SELECT model_id FROM logged_model_metrics WHERE metric_name = ?{ds_sql} AND {cmp})"),
                        params,
                    )
                }
                Entity::Param => search_sql::kv_subquery(
                    "m.model_id",
                    "logged_model_params",
                    "model_id",
                    "param_key",
                    "param_value",
                    c,
                    "",
                )?,
                Entity::Tag => search_sql::kv_subquery(
                    "m.model_id",
                    "logged_model_tags",
                    "model_id",
                    "tag_key",
                    "tag_value",
                    c,
                    "",
                )?,
                Entity::Dataset => unreachable!(),
            };
            e.push(sql, p);
        }
        let mut joins = String::new();
        let mut join_params: Vec<SqlValue> = Vec::new();
        let mut order_sql = Vec::new();
        for (i, ob) in req.order_by.iter().enumerate() {
            let dir = if ob.ascending { "ASC" } else { "DESC" };
            if let Some(metric) = ob.field_name.strip_prefix("metrics.") {
                let mut cond = "metric_name = ?".to_string();
                join_params.push(text(metric));
                if let Some(d) = &ob.dataset_name {
                    cond.push_str(" AND dataset_name = ?");
                    join_params.push(text(d));
                }
                if let Some(d) = &ob.dataset_digest {
                    cond.push_str(" AND dataset_digest = ?");
                    join_params.push(text(d));
                }
                joins.push_str(&format!(
                    " LEFT JOIN (SELECT model_id, MAX(metric_value) AS v FROM logged_model_metrics WHERE {cond} GROUP BY model_id) o{i} ON o{i}.model_id = m.model_id"
                ));
                order_sql.push(format!("(o{i}.v IS NULL) ASC, o{i}.v {dir}"));
            } else {
                let col = match ob.field_name.as_str() {
                    "name" => "m.name",
                    "model_id" => "m.model_id",
                    "creation_timestamp" | "creation_time" | "creation_timestamp_ms" => {
                        "m.creation_timestamp_ms"
                    }
                    "last_updated_timestamp" | "last_updated_timestamp_ms" => {
                        "m.last_updated_timestamp_ms"
                    }
                    "status" => "m.status",
                    f => {
                        return Err(MlflowError::invalid(format!(
                            "Invalid order by field name: {f}"
                        )))
                    }
                };
                order_sql.push(format!("{col} {dir}"));
            }
        }
        order_sql.push("m.creation_timestamp_ms DESC".into());
        order_sql.push("m.model_id ASC".into());
        let sql = format!(
            "SELECT {LM_COLS} FROM logged_models m{joins} WHERE 1=1{} ORDER BY {} LIMIT ? OFFSET ?",
            e.where_clause(),
            order_sql.join(", ")
        );
        let mut params: Vec<SqlValue> = join_params;
        params.extend(e.params);
        params.push(SqlValue::Integer(max as i64));
        params.push(SqlValue::Integer(offset as i64));
        self.read(|c| {
            let mut st = c.prepare(&sql).db()?;
            let mut models: Vec<LoggedModel> = st
                .query_map(params_from_iter(params.iter()), lm_from_row)
                .db()?
                .collect::<rusqlite::Result<_>>()
                .db()?;
            self.lm_hydrate(c, &mut models)?;
            let next =
                (models.len() == max && max > 0).then(|| search::create_page_token(offset + max));
            Ok(Page::new(models, next))
        })
    }
}
