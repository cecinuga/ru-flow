// Contains material from MLflow 3.18.2, Copyright 2018 Databricks, Inc., licensed under Apache-2.0.
// Changed for ru-flow: see NOTICE at the root of the repository.

//! Experiments, runs, metrics, params, tags and dataset inputs.

use super::search_sql::{self, text, SqlExpr};
use super::{append_to_uri_path, parse_exp_id, placeholders, DbExt, SqliteStore};
use ruflow_core::entities::*;
use ruflow_core::error::{MlflowError, Result};
use ruflow_core::search::{self, Entity};
use ruflow_core::store::*;
use ruflow_core::util::{new_id, now_ms, random_run_name};
use ruflow_core::{tags as T, validation as V};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use std::collections::{BTreeMap, HashMap};

/// Max ids per `IN (...)` list (SQLite's default variable limit is 32766; stay far below).
const CHUNK: usize = 500;

/// NaN is stored as 0 + is_nan, infinities as +/- f64::MAX (exactly like MLflow).
pub(crate) fn sanitize_metric(v: f64) -> (bool, f64) {
    if v.is_nan() {
        (true, 0.0)
    } else if v.is_infinite() {
        (false, if v > 0.0 { f64::MAX } else { f64::MIN })
    } else {
        (false, v)
    }
}

pub(crate) fn restore_metric(v: f64, is_nan: bool) -> f64 {
    if is_nan {
        f64::NAN
    } else if v == f64::MAX {
        f64::INFINITY
    } else if v == f64::MIN {
        f64::NEG_INFINITY
    } else {
        v
    }
}

impl SqliteStore {
    // ------------------------------------------------------------------
    // experiment helpers
    // ------------------------------------------------------------------

    pub(crate) fn load_experiment(&self, c: &Connection, id: i64) -> Result<Experiment> {
        let exp = c
            .query_row(
                "SELECT experiment_id, name, artifact_location, lifecycle_stage, creation_time, last_update_time, workspace
                 FROM experiments WHERE experiment_id = ?1 AND workspace = ?2",
                params![id, self.workspace],
                exp_from_row,
            )
            .optional()
            .db()?
            .ok_or_else(|| MlflowError::not_found(format!("No Experiment with id={id} exists")))?;
        let mut exps = vec![exp];
        self.attach_experiment_tags(c, &mut exps)?;
        Ok(exps.pop().unwrap())
    }

    fn attach_experiment_tags(&self, c: &Connection, exps: &mut [Experiment]) -> Result<()> {
        if exps.is_empty() {
            return Ok(());
        }
        let mut idx: HashMap<String, usize> = HashMap::new();
        for (i, e) in exps.iter().enumerate() {
            idx.insert(e.experiment_id.clone(), i);
        }
        let ids: Vec<i64> = exps
            .iter()
            .filter_map(|e| e.experiment_id.parse().ok())
            .collect();
        for chunk in ids.chunks(CHUNK) {
            let sql = format!(
                "SELECT experiment_id, key, value FROM experiment_tags WHERE experiment_id IN ({}) ORDER BY key",
                placeholders(chunk.len())
            );
            let mut st = c.prepare_cached(&sql).db()?;
            let rows = st
                .query_map(params_from_iter(chunk.iter()), |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                })
                .db()?;
            for row in rows {
                let (id, k, v) = row.db()?;
                if let Some(&i) = idx.get(&id.to_string()) {
                    exps[i].tags.push(KeyValue::new(k, v.unwrap_or_default()));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn check_experiment_active(exp: &Experiment) -> Result<()> {
        if exp.lifecycle_stage != LIFECYCLE_ACTIVE {
            return Err(MlflowError::invalid(format!(
                "The experiment {} must be in the 'active' state. Current state is {}.",
                exp.experiment_id, exp.lifecycle_stage
            )));
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // run helpers
    // ------------------------------------------------------------------

    pub(crate) fn load_run_info(&self, c: &Connection, run_id: &str) -> Result<RunInfo> {
        c.query_row(
            &format!("SELECT {RUN_COLS} FROM runs r JOIN experiments e ON e.experiment_id = r.experiment_id WHERE r.run_uuid = ?1 AND e.workspace = ?2"),
            params![run_id, self.workspace],
            run_info_from_row,
        )
        .optional()
        .db()?
        .ok_or_else(|| MlflowError::not_found(format!("Run with id={run_id} not found")))
    }

    fn check_run_active(info: &RunInfo) -> Result<()> {
        if info.lifecycle_stage != LIFECYCLE_ACTIVE {
            return Err(MlflowError::invalid(format!(
                "The run {} must be in the 'active' state. Current state is {}.",
                info.run_id, info.lifecycle_stage
            )));
        }
        Ok(())
    }

    /// Load data/inputs/outputs for many runs with one query per table (no N+1).
    pub(crate) fn hydrate_runs(&self, c: &Connection, infos: Vec<RunInfo>) -> Result<Vec<Run>> {
        let mut runs: Vec<Run> = infos
            .into_iter()
            .map(|info| Run {
                info,
                ..Default::default()
            })
            .collect();
        if runs.is_empty() {
            return Ok(runs);
        }
        let idx: HashMap<String, usize> = runs
            .iter()
            .enumerate()
            .map(|(i, r)| (r.info.run_id.clone(), i))
            .collect();
        let ids: Vec<String> = runs.iter().map(|r| r.info.run_id.clone()).collect();
        for chunk in ids.chunks(CHUNK) {
            let ph = placeholders(chunk.len());
            // latest metrics
            let mut st = c
                .prepare(&format!(
                    "SELECT run_uuid, key, value, timestamp, step, is_nan FROM latest_metrics WHERE run_uuid IN ({ph})"
                ))
                .db()?;
            let rows = st
                .query_map(params_from_iter(chunk.iter()), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        Metric {
                            key: r.get(1)?,
                            value: restore_metric(r.get(2)?, r.get::<_, bool>(5)?),
                            timestamp: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                            step: r.get(4)?,
                            ..Default::default()
                        },
                    ))
                })
                .db()?;
            for row in rows {
                let (id, m) = row.db()?;
                runs[idx[&id]].data.metrics.push(m);
            }
            // params
            let mut st = c
                .prepare(&format!(
                    "SELECT run_uuid, key, value FROM params WHERE run_uuid IN ({ph})"
                ))
                .db()?;
            let rows = st
                .query_map(params_from_iter(chunk.iter()), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        KeyValue::new(r.get::<_, String>(1)?, r.get::<_, String>(2)?),
                    ))
                })
                .db()?;
            for row in rows {
                let (id, p) = row.db()?;
                runs[idx[&id]].data.params.push(p);
            }
            // tags
            let mut st = c
                .prepare(&format!(
                    "SELECT run_uuid, key, value FROM tags WHERE run_uuid IN ({ph})"
                ))
                .db()?;
            let rows = st
                .query_map(params_from_iter(chunk.iter()), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        KeyValue::new(
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        ),
                    ))
                })
                .db()?;
            for row in rows {
                let (id, t) = row.db()?;
                runs[idx[&id]].data.tags.push(t);
            }
            // dataset inputs
            let mut st = c
                .prepare(&format!(
                    "SELECT i.destination_id, i.input_uuid, d.name, d.digest, d.dataset_source_type, d.dataset_source, d.dataset_schema, d.dataset_profile
                     FROM inputs i JOIN datasets d ON d.dataset_uuid = i.source_id
                     WHERE i.source_type = 'DATASET' AND i.destination_type = 'RUN' AND i.destination_id IN ({ph})"
                ))
                .db()?;
            let rows = st
                .query_map(params_from_iter(chunk.iter()), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        Dataset {
                            name: r.get(2)?,
                            digest: r.get(3)?,
                            source_type: r.get(4)?,
                            source: r.get(5)?,
                            schema: r.get(6)?,
                            profile: r.get(7)?,
                        },
                    ))
                })
                .db()?;
            let mut input_pos: HashMap<String, (usize, usize)> = HashMap::new();
            for row in rows {
                let (rid, input_uuid, dataset) = row.db()?;
                let ri = idx[&rid];
                runs[ri].inputs.dataset_inputs.push(DatasetInput {
                    tags: vec![],
                    dataset,
                });
                input_pos.insert(input_uuid, (ri, runs[ri].inputs.dataset_inputs.len() - 1));
            }
            if !input_pos.is_empty() {
                let uuids: Vec<&String> = input_pos.keys().collect();
                for uchunk in uuids.chunks(CHUNK) {
                    let mut st = c
                        .prepare(&format!(
                            "SELECT input_uuid, name, value FROM input_tags WHERE input_uuid IN ({})",
                            placeholders(uchunk.len())
                        ))
                        .db()?;
                    let rows = st
                        .query_map(params_from_iter(uchunk.iter()), |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                            ))
                        })
                        .db()?;
                    for row in rows {
                        let (u, k, v) = row.db()?;
                        if let Some(&(ri, di)) = input_pos.get(&u) {
                            runs[ri].inputs.dataset_inputs[di]
                                .tags
                                .push(InputTag { key: k, value: v });
                        }
                    }
                }
            }
            // model inputs / outputs
            let mut st = c
                .prepare(&format!(
                    "SELECT source_id, source_type, destination_id, step FROM inputs
                     WHERE source_type IN ('RUN_INPUT', 'RUN_OUTPUT') AND source_id IN ({ph})"
                ))
                .db()?;
            let rows = st
                .query_map(params_from_iter(chunk.iter()), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                })
                .db()?;
            for row in rows {
                let (rid, kind, model_id, step) = row.db()?;
                let ri = idx[&rid];
                if kind == "RUN_INPUT" {
                    runs[ri].inputs.model_inputs.push(ModelInput { model_id });
                } else {
                    runs[ri]
                        .outputs
                        .model_outputs
                        .push(ModelOutput { model_id, step });
                }
            }
        }
        Ok(runs)
    }

    fn write_tags(tx: &Connection, run_id: &str, tags: &[RunTag]) -> Result<()> {
        let mut st = tx
            .prepare_cached("INSERT INTO tags (key, value, run_uuid) VALUES (?1, ?2, ?3) ON CONFLICT(key, run_uuid) DO UPDATE SET value = excluded.value")
            .db()?;
        for t in tags {
            st.execute(params![t.key, t.value, run_id]).db()?;
            if t.key == T::RUN_NAME {
                tx.execute(
                    "UPDATE runs SET name = ?1 WHERE run_uuid = ?2",
                    params![t.value, run_id],
                )
                .db()?;
            }
        }
        Ok(())
    }

    fn write_params(tx: &Connection, run_id: &str, params_: &[Param]) -> Result<()> {
        let mut get = tx
            .prepare_cached("SELECT value FROM params WHERE run_uuid = ?1 AND key = ?2")
            .db()?;
        let mut ins = tx
            .prepare_cached("INSERT INTO params (key, value, run_uuid) VALUES (?1, ?2, ?3)")
            .db()?;
        for p in params_ {
            let existing: Option<String> = get
                .query_row(params![run_id, p.key], |r| r.get(0))
                .optional()
                .db()?;
            match existing {
                Some(old) if old != p.value => {
                    return Err(MlflowError::invalid(format!(
                        "Changing param values is not allowed. Param with key='{}' was already logged with value='{}' for run ID='{}'. Attempted logging new value '{}'.",
                        p.key, old, run_id, p.value
                    )))
                }
                Some(_) => {}
                None => {
                    ins.execute(params![p.key, p.value, run_id]).db()?;
                }
            }
        }
        Ok(())
    }

    fn write_metrics(tx: &Connection, run_id: &str, metrics: &[Metric]) -> Result<()> {
        if metrics.is_empty() {
            return Ok(());
        }
        let mut ins = tx
            .prepare_cached(
                "INSERT OR IGNORE INTO metrics (key, value, timestamp, run_uuid, step, is_nan) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )
            .db()?;
        // Keep, per key, the "latest" metric = max (step, timestamp, value) like MLflow.
        let mut latest: HashMap<&str, (i64, i64, f64, bool)> = HashMap::new();
        for m in metrics {
            let (is_nan, v) = sanitize_metric(m.value);
            ins.execute(params![m.key, v, m.timestamp, run_id, m.step, is_nan])
                .db()?;
            let cand = (m.step, m.timestamp, v, is_nan);
            latest
                .entry(m.key.as_str())
                .and_modify(|cur| {
                    if (cand.0, cand.1, cand.2) > (cur.0, cur.1, cur.2) {
                        *cur = cand;
                    }
                })
                .or_insert(cand);
        }
        let mut get = tx
            .prepare_cached("SELECT step, timestamp, value FROM latest_metrics WHERE run_uuid = ?1 AND key = ?2")
            .db()?;
        let mut up = tx
            .prepare_cached(
                "INSERT INTO latest_metrics (key, value, timestamp, step, is_nan, run_uuid) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(key, run_uuid) DO UPDATE SET value = excluded.value, timestamp = excluded.timestamp,
                 step = excluded.step, is_nan = excluded.is_nan",
            )
            .db()?;
        for (key, (step, ts, v, is_nan)) in latest {
            let cur: Option<(i64, i64, f64)> = get
                .query_row(params![run_id, key], |r| {
                    Ok((
                        r.get(0)?,
                        r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                        r.get(2)?,
                    ))
                })
                .optional()
                .db()?;
            let newer = match cur {
                None => true,
                Some(c) => (step, ts, v) > c,
            };
            if newer {
                up.execute(params![key, v, ts, step, is_nan, run_id]).db()?;
            }
        }
        Ok(())
    }
}

const RUN_COLS: &str = "r.run_uuid, r.experiment_id, r.name, r.user_id, r.status, r.start_time, r.end_time, r.artifact_uri, r.lifecycle_stage";

fn run_info_from_row(r: &rusqlite::Row) -> rusqlite::Result<RunInfo> {
    let id: String = r.get(0)?;
    Ok(RunInfo {
        run_uuid: id.clone(),
        run_id: id,
        experiment_id: r.get::<_, i64>(1)?.to_string(),
        run_name: r.get(2)?,
        user_id: r.get(3)?,
        status: r
            .get::<_, Option<String>>(4)?
            .unwrap_or_else(|| "RUNNING".into()),
        start_time: r.get(5)?,
        end_time: r.get(6)?,
        artifact_uri: r.get(7)?,
        lifecycle_stage: r
            .get::<_, Option<String>>(8)?
            .unwrap_or_else(|| LIFECYCLE_ACTIVE.into()),
    })
}

fn exp_from_row(r: &rusqlite::Row) -> rusqlite::Result<Experiment> {
    Ok(Experiment {
        experiment_id: r.get::<_, i64>(0)?.to_string(),
        name: r.get(1)?,
        artifact_location: r.get(2)?,
        lifecycle_stage: r
            .get::<_, Option<String>>(3)?
            .unwrap_or_else(|| LIFECYCLE_ACTIVE.into()),
        creation_time: r.get(4)?,
        last_update_time: r.get(5)?,
        tags: vec![],
        workspace: r.get(6)?,
    })
}

impl TrackingStore for SqliteStore {
    // ==================================================================
    // experiments
    // ==================================================================

    fn create_experiment(
        &self,
        name: &str,
        artifact_location: Option<&str>,
        tags: &[ExperimentTag],
    ) -> Result<String> {
        V::validate_experiment_name(name)?;
        tags.iter().try_for_each(V::validate_experiment_tag)?;
        let now = now_ms();
        self.write(|tx| {
            let exists: Option<i64> = tx
                .query_row(
                    "SELECT experiment_id FROM experiments WHERE name = ?1 AND workspace = ?2",
                    params![name, self.workspace],
                    |r| r.get(0),
                )
                .optional()
                .db()?;
            if exists.is_some() {
                return Err(MlflowError::exists(format!("Experiment(name={name}) already exists.")));
            }
            tx.execute(
                "INSERT INTO experiments (name, artifact_location, lifecycle_stage, creation_time, last_update_time, workspace)
                 VALUES (?1, ?2, 'active', ?3, ?3, ?4)",
                params![name, artifact_location.filter(|s| !s.is_empty()), now, self.workspace],
            )
            .db()?;
            let id = tx.last_insert_rowid();
            if artifact_location.is_none_or(|s| s.is_empty()) {
                let loc = append_to_uri_path(&self.default_artifact_root, &id.to_string());
                tx.execute("UPDATE experiments SET artifact_location = ?1 WHERE experiment_id = ?2", params![loc, id])
                    .db()?;
            }
            let mut st = tx
                .prepare_cached("INSERT OR REPLACE INTO experiment_tags (key, value, experiment_id) VALUES (?1, ?2, ?3)")
                .db()?;
            for t in tags {
                st.execute(params![t.key, t.value, id]).db()?;
            }
            Ok(id.to_string())
        })
    }

    fn get_experiment(&self, experiment_id: &str) -> Result<Experiment> {
        let id = parse_exp_id(experiment_id)?;
        self.read(|c| self.load_experiment(c, id))
    }

    fn get_experiment_by_name(&self, name: &str) -> Result<Option<Experiment>> {
        self.read(|c| {
            let id: Option<i64> = c
                .query_row(
                    "SELECT experiment_id FROM experiments WHERE name = ?1 AND workspace = ?2",
                    params![name, self.workspace],
                    |r| r.get(0),
                )
                .optional()
                .db()?;
            id.map(|id| self.load_experiment(c, id)).transpose()
        })
    }

    fn search_experiments(&self, req: &SearchExperiments) -> Result<Page<Experiment>> {
        let max = req.max_results.unwrap_or(SEARCH_MAX_RESULTS_DEFAULT);
        if max > 50_000 {
            return Err(MlflowError::invalid(format!(
                "Invalid value {max} for parameter 'max_results' supplied. It must be at most 50000"
            )));
        }
        let clauses = search::parse_experiment_filter(&req.filter)?;
        let order = search::parse_attr_order_by(
            &req.order_by,
            &["name", "experiment_id", "creation_time", "last_update_time"],
        )?;
        let offset = search::parse_page_token(req.page_token.as_deref())?;
        let stages = req.view.stages();
        let mut e = SqlExpr::default();
        e.push(
            format!("e.lifecycle_stage IN ({})", placeholders(stages.len())),
            stages.iter().map(|s| text(s)),
        );
        e.push("e.workspace = ?".into(), [text(&self.workspace)]);
        for c in &clauses {
            let (sql, p) = match c.entity {
                Entity::Attribute => match c.key.as_str() {
                    "name" => search_sql::string_cmp("e.name", c.op, &c.value)?,
                    "experiment_id" => {
                        search_sql::string_cmp("CAST(e.experiment_id AS TEXT)", c.op, &c.value)?
                    }
                    "creation_time" => search_sql::num_cmp("e.creation_time", c.op, &c.value)?,
                    "last_update_time" => {
                        search_sql::num_cmp("e.last_update_time", c.op, &c.value)?
                    }
                    k => return Err(MlflowError::invalid(format!("Invalid attribute key '{k}'"))),
                },
                Entity::Tag => search_sql::kv_subquery(
                    "e.experiment_id",
                    "experiment_tags",
                    "experiment_id",
                    "key",
                    "value",
                    c,
                    "",
                )?,
                _ => unreachable!("validated"),
            };
            e.push(sql, p);
        }
        let mut order_sql: Vec<String> = order
            .iter()
            .map(|o| format!("e.{} {}", o.key, if o.ascending { "ASC" } else { "DESC" }))
            .collect();
        if !order.iter().any(|o| o.key == "creation_time") {
            order_sql.push("e.creation_time DESC".into());
        }
        if !order.iter().any(|o| o.key == "experiment_id") {
            order_sql.push("e.experiment_id ASC".into());
        }
        let sql = format!(
            "SELECT e.experiment_id, e.name, e.artifact_location, e.lifecycle_stage, e.creation_time, e.last_update_time, e.workspace
             FROM experiments e WHERE 1=1{} ORDER BY {} LIMIT ? OFFSET ?",
            e.where_clause(),
            order_sql.join(", ")
        );
        let mut params = e.params;
        params.push(SqlValue::Integer(max as i64));
        params.push(SqlValue::Integer(offset as i64));
        self.read(|c| {
            let mut st = c.prepare(&sql).db()?;
            let mut exps: Vec<Experiment> = st
                .query_map(params_from_iter(params.iter()), exp_from_row)
                .db()?
                .collect::<rusqlite::Result<_>>()
                .db()?;
            self.attach_experiment_tags(c, &mut exps)?;
            let next =
                (exps.len() == max && max > 0).then(|| search::create_page_token(offset + max));
            Ok(Page::new(exps, next))
        })
    }

    fn delete_experiment(&self, experiment_id: &str) -> Result<()> {
        let id = parse_exp_id(experiment_id)?;
        let now = now_ms();
        self.write(|tx| {
            self.load_experiment(tx, id)?;
            tx.execute(
                "UPDATE experiments SET lifecycle_stage = 'deleted', last_update_time = ?1 WHERE experiment_id = ?2",
                params![now, id],
            )
            .db()?;
            tx.execute(
                "UPDATE runs SET lifecycle_stage = 'deleted', deleted_time = ?1 WHERE experiment_id = ?2 AND lifecycle_stage = 'active'",
                params![now, id],
            )
            .db()?;
            Ok(())
        })
    }

    fn restore_experiment(&self, experiment_id: &str) -> Result<()> {
        let id = parse_exp_id(experiment_id)?;
        let now = now_ms();
        self.write(|tx| {
            let exp = self.load_experiment(tx, id)?;
            if exp.lifecycle_stage != LIFECYCLE_DELETED {
                return Err(MlflowError::invalid(format!(
                    "Cannot restore an active experiment. Experiment {id} is in the active state."
                )));
            }
            tx.execute(
                "UPDATE experiments SET lifecycle_stage = 'active', last_update_time = ?1 WHERE experiment_id = ?2",
                params![now, id],
            )
            .db()?;
            tx.execute(
                "UPDATE runs SET lifecycle_stage = 'active', deleted_time = NULL WHERE experiment_id = ?1 AND lifecycle_stage = 'deleted'",
                params![id],
            )
            .db()?;
            Ok(())
        })
    }

    fn rename_experiment(&self, experiment_id: &str, new_name: &str) -> Result<()> {
        V::validate_experiment_name(new_name)?;
        let id = parse_exp_id(experiment_id)?;
        let now = now_ms();
        self.write(|tx| {
            let exp = self.load_experiment(tx, id)?;
            if exp.lifecycle_stage != LIFECYCLE_ACTIVE {
                return Err(MlflowError::invalid("Cannot rename a non-active experiment."));
            }
            let clash: Option<i64> = tx
                .query_row(
                    "SELECT experiment_id FROM experiments WHERE name = ?1 AND workspace = ?2 AND experiment_id != ?3",
                    params![new_name, self.workspace, id],
                    |r| r.get(0),
                )
                .optional()
                .db()?;
            if clash.is_some() {
                return Err(MlflowError::exists(format!("Experiment(name={new_name}) already exists.")));
            }
            tx.execute(
                "UPDATE experiments SET name = ?1, last_update_time = ?2 WHERE experiment_id = ?3",
                params![new_name, now, id],
            )
            .db()?;
            Ok(())
        })
    }

    fn set_experiment_tag(&self, experiment_id: &str, tag: &ExperimentTag) -> Result<()> {
        V::validate_experiment_tag(tag)?;
        let id = parse_exp_id(experiment_id)?;
        self.write(|tx| {
            let exp = self.load_experiment(tx, id)?;
            Self::check_experiment_active(&exp)?;
            tx.execute(
                "INSERT INTO experiment_tags (key, value, experiment_id) VALUES (?1, ?2, ?3)
                 ON CONFLICT(key, experiment_id) DO UPDATE SET value = excluded.value",
                params![tag.key, tag.value, id],
            )
            .db()?;
            tx.execute(
                "UPDATE experiments SET last_update_time = ?1 WHERE experiment_id = ?2",
                params![now_ms(), id],
            )
            .db()?;
            Ok(())
        })
    }

    fn delete_experiment_tag(&self, experiment_id: &str, key: &str) -> Result<()> {
        let id = parse_exp_id(experiment_id)?;
        self.write(|tx| {
            let exp = self.load_experiment(tx, id)?;
            Self::check_experiment_active(&exp)?;
            let n = tx
                .execute(
                    "DELETE FROM experiment_tags WHERE experiment_id = ?1 AND key = ?2",
                    params![id, key],
                )
                .db()?;
            if n == 0 {
                return Err(MlflowError::not_found(format!(
                    "No tag with name: {key} in experiment with id {id}"
                )));
            }
            Ok(())
        })
    }

    // ==================================================================
    // runs
    // ==================================================================

    fn create_run(
        &self,
        experiment_id: &str,
        user_id: Option<&str>,
        start_time: Option<i64>,
        tags: &[RunTag],
        run_name: Option<&str>,
    ) -> Result<Run> {
        let exp_id = parse_exp_id(experiment_id)?;
        tags.iter().try_for_each(V::validate_tag)?;
        let tag_name = tags
            .iter()
            .find(|t| t.key == T::RUN_NAME)
            .map(|t| t.value.as_str());
        let run_name = match (run_name.filter(|s| !s.is_empty()), tag_name) {
            (Some(a), Some(b)) if a != b => {
                return Err(MlflowError::invalid(format!(
                    "Both 'run_name' argument and 'mlflow.runName' tag are specified, but with different values (run_name='{a}', mlflow.runName='{b}')."
                )))
            }
            (Some(a), _) => a.to_string(),
            (None, Some(b)) if !b.is_empty() => b.to_string(),
            _ => random_run_name(),
        };
        let run_id = new_id();
        let start = start_time.unwrap_or_else(now_ms);
        self.write(|tx| {
            let exp = self.load_experiment(tx, exp_id)?;
            Self::check_experiment_active(&exp)?;
            let artifact_uri =
                append_to_uri_path(exp.artifact_location.as_deref().unwrap_or(""), &format!("{run_id}/artifacts"));
            tx.execute(
                "INSERT INTO runs (run_uuid, name, source_type, source_name, entry_point_name, user_id, status, start_time,
                                   end_time, source_version, lifecycle_stage, artifact_uri, experiment_id)
                 VALUES (?1, ?2, 'UNKNOWN', '', '', ?3, 'RUNNING', ?4, NULL, '', 'active', ?5, ?6)",
                params![run_id, run_name, user_id, start, artifact_uri, exp_id],
            )
            .db()?;
            let mut all_tags: Vec<RunTag> = tags.iter().filter(|t| t.key != T::RUN_NAME).cloned().collect();
            all_tags.push(KeyValue::new(T::RUN_NAME, run_name.clone()));
            Self::write_tags(tx, &run_id, &all_tags)?;
            let info = self.load_run_info(tx, &run_id)?;
            Ok(self.hydrate_runs(tx, vec![info])?.pop().unwrap())
        })
    }

    fn get_run(&self, run_id: &str) -> Result<Run> {
        V::validate_run_id(run_id)?;
        self.read(|c| {
            let info = self.load_run_info(c, run_id)?;
            Ok(self.hydrate_runs(c, vec![info])?.pop().unwrap())
        })
    }

    fn update_run_info(
        &self,
        run_id: &str,
        status: Option<&str>,
        end_time: Option<i64>,
        run_name: Option<&str>,
    ) -> Result<RunInfo> {
        if let Some(s) = status {
            if !RUN_STATUSES.contains(&s) {
                return Err(MlflowError::invalid(format!("Invalid run status '{s}'")));
            }
        }
        self.write(|tx| {
            let info = self.load_run_info(tx, run_id)?;
            Self::check_run_active(&info)?;
            if let Some(s) = status {
                tx.execute(
                    "UPDATE runs SET status = ?1 WHERE run_uuid = ?2",
                    params![s, run_id],
                )
                .db()?;
            }
            if let Some(t) = end_time {
                tx.execute(
                    "UPDATE runs SET end_time = ?1 WHERE run_uuid = ?2",
                    params![t, run_id],
                )
                .db()?;
            }
            if let Some(n) = run_name.filter(|n| !n.is_empty()) {
                Self::write_tags(tx, run_id, &[KeyValue::new(T::RUN_NAME, n)])?;
            }
            self.load_run_info(tx, run_id)
        })
    }

    fn delete_run(&self, run_id: &str) -> Result<()> {
        self.write(|tx| {
            self.load_run_info(tx, run_id)?;
            tx.execute(
                "UPDATE runs SET lifecycle_stage = 'deleted', deleted_time = ?1 WHERE run_uuid = ?2",
                params![now_ms(), run_id],
            )
            .db()?;
            Ok(())
        })
    }

    fn restore_run(&self, run_id: &str) -> Result<()> {
        self.write(|tx| {
            self.load_run_info(tx, run_id)?;
            tx.execute(
                "UPDATE runs SET lifecycle_stage = 'active', deleted_time = NULL WHERE run_uuid = ?1",
                params![run_id],
            )
            .db()?;
            Ok(())
        })
    }

    fn log_batch(
        &self,
        run_id: &str,
        metrics: &[Metric],
        params_: &[Param],
        tags: &[RunTag],
    ) -> Result<()> {
        V::validate_batch(metrics, params_, tags)?;
        self.write(|tx| {
            let info = self.load_run_info(tx, run_id)?;
            Self::check_run_active(&info)?;
            Self::write_params(tx, run_id, params_)?;
            Self::write_metrics(tx, run_id, metrics)?;
            Self::lm_log_metrics(tx, run_id, info.experiment_id.parse().unwrap_or(0), metrics)?;
            Self::write_tags(tx, run_id, tags)?;
            Ok(())
        })
    }

    fn delete_tag(&self, run_id: &str, key: &str) -> Result<()> {
        self.write(|tx| {
            let info = self.load_run_info(tx, run_id)?;
            Self::check_run_active(&info)?;
            let n = tx
                .execute(
                    "DELETE FROM tags WHERE run_uuid = ?1 AND key = ?2",
                    params![run_id, key],
                )
                .db()?;
            if n == 0 {
                return Err(MlflowError::not_found(format!(
                    "No tag with name: {key} in run with id {run_id}"
                )));
            }
            Ok(())
        })
    }

    fn get_metric_history(
        &self,
        run_id: &str,
        key: &str,
        max_results: Option<usize>,
        page_token: Option<&str>,
    ) -> Result<Page<Metric>> {
        let offset = search::parse_page_token(page_token)?;
        let limit = max_results.unwrap_or(GET_METRIC_HISTORY_MAX_RESULTS);
        self.read(|c| {
            self.load_run_info(c, run_id)?;
            let mut st = c
                .prepare_cached(
                    "SELECT key, value, timestamp, step, is_nan FROM metrics WHERE run_uuid = ?1 AND key = ?2
                     ORDER BY step, timestamp, value, is_nan LIMIT ?3 OFFSET ?4",
                )
                .db()?;
            let items: Vec<Metric> = st
                .query_map(params![run_id, key, limit as i64, offset as i64], |r| {
                    Ok(Metric {
                        key: r.get(0)?,
                        value: restore_metric(r.get(1)?, r.get(4)?),
                        timestamp: r.get(2)?,
                        step: r.get(3)?,
                        ..Default::default()
                    })
                })
                .db()?
                .collect::<rusqlite::Result<_>>()
                .db()?;
            let next = (max_results.is_some() && items.len() == limit).then(|| search::create_page_token(offset + limit));
            Ok(Page::new(items, next))
        })
    }

    fn get_metric_history_bulk_interval(
        &self,
        run_ids: &[String],
        key: &str,
        start_step: Option<i64>,
        end_step: Option<i64>,
        max_results: Option<usize>,
    ) -> Result<Vec<MetricWithRunId>> {
        if start_step.is_some() != end_step.is_some() {
            return Err(MlflowError::invalid(
                "If either start step or end step are specified, both must be specified.",
            ));
        }
        if let (Some(s), Some(e)) = (start_step, end_step) {
            if s > e {
                return Err(MlflowError::invalid(format!(
                    "end_step must be greater than start_step. Found start_step={s} and end_step={e}."
                )));
            }
        }
        let max = max_results.unwrap_or(2500).max(1);
        let (lo, hi) = (start_step.unwrap_or(i64::MIN), end_step.unwrap_or(i64::MAX));
        self.read(|c| {
            let mut out = Vec::new();
            for run_id in run_ids {
                self.load_run_info(c, run_id)?;
                let count: i64 = c
                    .query_row(
                        "SELECT COUNT(*) FROM metrics WHERE run_uuid = ?1 AND key = ?2 AND step BETWEEN ?3 AND ?4",
                        params![run_id, key, lo, hi],
                        |r| r.get(0),
                    )
                    .db()?;
                if count == 0 {
                    continue;
                }
                // Evenly sample row indices, always keeping first and last (MLflow semantics).
                let picks: Vec<i64> = if count as usize <= max {
                    (0..count).collect()
                } else if max == 1 {
                    vec![count - 1]
                } else {
                    let mut v: Vec<i64> = (0..max as i64)
                        .map(|i| ((i as f64) * ((count - 1) as f64) / ((max - 1) as f64)).round() as i64)
                        .collect();
                    v.dedup();
                    v
                };
                let picks_json = serde_json::to_string(&picks).unwrap();
                let mut st = c
                    .prepare_cached(
                        "SELECT key, value, timestamp, step, is_nan FROM (
                            SELECT key, value, timestamp, step, is_nan,
                                   ROW_NUMBER() OVER (ORDER BY step, timestamp, value) - 1 AS rn
                            FROM metrics WHERE run_uuid = ?1 AND key = ?2 AND step BETWEEN ?3 AND ?4)
                         WHERE rn IN (SELECT value FROM json_each(?5)) ORDER BY rn",
                    )
                    .db()?;
                let rows = st
                    .query_map(params![run_id, key, lo, hi, picks_json], |r| {
                        Ok(MetricWithRunId {
                            key: r.get(0)?,
                            value: restore_metric(r.get(1)?, r.get(4)?),
                            timestamp: r.get(2)?,
                            step: r.get(3)?,
                            run_id: run_id.clone(),
                        })
                    })
                    .db()?;
                for row in rows {
                    out.push(row.db()?);
                }
            }
            Ok(out)
        })
    }

    fn search_runs(&self, req: &SearchRuns) -> Result<Page<Run>> {
        let max = req.max_results.unwrap_or(SEARCH_MAX_RESULTS_DEFAULT);
        if max > SEARCH_MAX_RESULTS_THRESHOLD {
            return Err(MlflowError::invalid(format!(
                "Invalid value {max} for parameter 'max_results' supplied. It must be at most {SEARCH_MAX_RESULTS_THRESHOLD}"
            )));
        }
        let clauses = search::parse_run_filter(&req.filter)?;
        let order = search::parse_run_order_by(&req.order_by)?;
        let offset = search::parse_page_token(req.page_token.as_deref())?;
        let exp_ids: Vec<i64> = req
            .experiment_ids
            .iter()
            .map(|s| parse_exp_id(s))
            .collect::<Result<_>>()?;
        if exp_ids.is_empty() {
            return Ok(Page::default());
        }

        let mut joins = String::new();
        let mut join_params: Vec<SqlValue> = Vec::new();
        let mut order_sql: Vec<String> = Vec::new();
        for (i, o) in order.iter().enumerate() {
            let dir = if o.ascending { "ASC" } else { "DESC" };
            match o.entity {
                Entity::Attribute => {
                    let col = match o.key.as_str() {
                        "run_id" => "r.run_uuid",
                        "run_name" => "r.name",
                        "experiment_id" => "r.experiment_id",
                        "user_id" => "r.user_id",
                        "status" => "r.status",
                        "artifact_uri" => "r.artifact_uri",
                        "start_time" => "r.start_time",
                        "end_time" => "r.end_time",
                        k => {
                            return Err(MlflowError::invalid(format!(
                                "Invalid attribute key '{k}'"
                            )))
                        }
                    };
                    order_sql.push(format!("({col} IS NULL) ASC, {col} {dir}"));
                }
                Entity::Metric => {
                    joins.push_str(&format!(
                        " LEFT JOIN latest_metrics o{i} ON o{i}.run_uuid = r.run_uuid AND o{i}.key = ?"
                    ));
                    join_params.push(text(&o.key));
                    order_sql.push(format!(
                        "(CASE WHEN o{i}.is_nan = 1 THEN 1 WHEN o{i}.value IS NULL THEN 2 ELSE 0 END) ASC, o{i}.value {dir}"
                    ));
                }
                Entity::Param | Entity::Tag => {
                    let table = if o.entity == Entity::Param {
                        "params"
                    } else {
                        "tags"
                    };
                    joins.push_str(&format!(
                        " LEFT JOIN {table} o{i} ON o{i}.run_uuid = r.run_uuid AND o{i}.key = ?"
                    ));
                    join_params.push(text(&o.key));
                    order_sql.push(format!("(o{i}.value IS NULL) ASC, o{i}.value {dir}"));
                }
                Entity::Dataset => unreachable!("validated"),
            }
        }
        if !order
            .iter()
            .any(|o| o.entity == Entity::Attribute && o.key == "start_time")
        {
            order_sql.push("r.start_time DESC".into());
        }
        order_sql.push("r.run_uuid ASC".into());

        let filt = search_sql::run_filter(&clauses)?;
        let stages = req.view.stages();
        let sql = format!(
            "SELECT {RUN_COLS} FROM runs r{joins}
             WHERE r.experiment_id IN ({}) AND r.lifecycle_stage IN ({}){}
             ORDER BY {} LIMIT ? OFFSET ?",
            placeholders(exp_ids.len()),
            placeholders(stages.len()),
            filt.where_clause(),
            order_sql.join(", ")
        );
        let mut params: Vec<SqlValue> = join_params;
        params.extend(exp_ids.iter().map(|i| SqlValue::Integer(*i)));
        params.extend(stages.iter().map(|s| text(s)));
        params.extend(filt.params);
        params.push(SqlValue::Integer(max as i64));
        params.push(SqlValue::Integer(offset as i64));
        self.read(|c| {
            let mut st = c.prepare(&sql).db()?;
            let infos: Vec<RunInfo> = st
                .query_map(params_from_iter(params.iter()), run_info_from_row)
                .db()?
                .collect::<rusqlite::Result<_>>()
                .db()?;
            let n = infos.len();
            let runs = self.hydrate_runs(c, infos)?;
            let next = (n == max && max > 0).then(|| search::create_page_token(offset + max));
            Ok(Page::new(runs, next))
        })
    }

    fn log_inputs(
        &self,
        run_id: &str,
        datasets: &[DatasetInput],
        models: &[ModelInput],
    ) -> Result<()> {
        for d in datasets {
            V::validate_length("Dataset name", V::MAX_DATASET_NAME_SIZE, &d.dataset.name)?;
            V::validate_length(
                "Dataset digest",
                V::MAX_DATASET_DIGEST_SIZE,
                &d.dataset.digest,
            )?;
            for t in &d.tags {
                V::validate_length("Input tag key", V::MAX_INPUT_TAG_KEY_SIZE, &t.key)?;
                V::validate_length("Input tag value", V::MAX_INPUT_TAG_VALUE_SIZE, &t.value)?;
            }
        }
        self.write(|tx| {
            let info = self.load_run_info(tx, run_id)?;
            Self::check_run_active(&info)?;
            let exp_id: i64 = info.experiment_id.parse().unwrap_or(0);
            for d in datasets {
                let ds = &d.dataset;
                let existing: Option<String> = tx
                    .query_row(
                        "SELECT dataset_uuid FROM datasets WHERE experiment_id = ?1 AND name = ?2 AND digest = ?3",
                        params![exp_id, ds.name, ds.digest],
                        |r| r.get(0),
                    )
                    .optional()
                    .db()?;
                let dataset_uuid = match existing {
                    Some(u) => u,
                    None => {
                        let u = new_id();
                        tx.execute(
                            "INSERT INTO datasets (dataset_uuid, experiment_id, name, digest, dataset_source_type, dataset_source, dataset_schema, dataset_profile)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                            params![u, exp_id, ds.name, ds.digest, ds.source_type, ds.source, ds.schema, ds.profile],
                        )
                        .db()?;
                        u
                    }
                };
                let existing_input: Option<String> = tx
                    .query_row(
                        "SELECT input_uuid FROM inputs WHERE source_type = 'DATASET' AND source_id = ?1 AND destination_type = 'RUN' AND destination_id = ?2",
                        params![dataset_uuid, run_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .db()?;
                if existing_input.is_none() {
                    let input_uuid = new_id();
                    tx.execute(
                        "INSERT INTO inputs (input_uuid, source_type, source_id, destination_type, destination_id, step)
                         VALUES (?1, 'DATASET', ?2, 'RUN', ?3, 0)",
                        params![input_uuid, dataset_uuid, run_id],
                    )
                    .db()?;
                    for t in &d.tags {
                        tx.execute(
                            "INSERT OR REPLACE INTO input_tags (input_uuid, name, value) VALUES (?1, ?2, ?3)",
                            params![input_uuid, t.key, t.value],
                        )
                        .db()?;
                    }
                }
            }
            for m in models {
                tx.execute(
                    "INSERT OR REPLACE INTO inputs (input_uuid, source_type, source_id, destination_type, destination_id, step)
                     VALUES (?1, 'RUN_INPUT', ?2, 'MODEL_INPUT', ?3, 0)",
                    params![new_id(), run_id, m.model_id],
                )
                .db()?;
            }
            Ok(())
        })
    }

    fn log_outputs(&self, run_id: &str, models: &[ModelOutput]) -> Result<()> {
        self.write(|tx| {
            let info = self.load_run_info(tx, run_id)?;
            Self::check_run_active(&info)?;
            for m in models {
                tx.execute(
                    "INSERT OR REPLACE INTO inputs (input_uuid, source_type, source_id, destination_type, destination_id, step)
                     VALUES (?1, 'RUN_OUTPUT', ?2, 'MODEL_OUTPUT', ?3, ?4)",
                    params![new_id(), run_id, m.model_id, m.step],
                )
                .db()?;
            }
            Ok(())
        })
    }

    fn search_datasets(&self, experiment_ids: &[String]) -> Result<Vec<DatasetSummary>> {
        let ids: Vec<i64> = experiment_ids
            .iter()
            .map(|s| parse_exp_id(s))
            .collect::<Result<_>>()?;
        if ids.is_empty() {
            return Ok(vec![]);
        }
        let sql = format!(
            "SELECT DISTINCT d.experiment_id, d.name, d.digest, it.value
             FROM datasets d
             JOIN inputs i ON i.source_id = d.dataset_uuid AND i.source_type = 'DATASET'
             LEFT JOIN input_tags it ON it.input_uuid = i.input_uuid AND it.name = 'mlflow.data.context'
             WHERE d.experiment_id IN ({}) ORDER BY d.name, d.digest LIMIT 1000",
            placeholders(ids.len())
        );
        self.read(|c| {
            let mut st = c.prepare(&sql).db()?;
            let rows = st
                .query_map(params_from_iter(ids.iter()), |r| {
                    Ok(DatasetSummary {
                        experiment_id: r.get::<_, i64>(0)?.to_string(),
                        name: r.get(1)?,
                        digest: r.get(2)?,
                        context: r.get(3)?,
                    })
                })
                .db()?;
            rows.collect::<rusqlite::Result<_>>().db()
        })
    }

    // logged models and traces live in their own modules
    fn create_logged_model(&self, req: &CreateLoggedModel) -> Result<LoggedModel> {
        self.lm_create(req)
    }
    fn get_logged_model(&self, model_id: &str) -> Result<LoggedModel> {
        self.read(|c| self.lm_load(c, model_id))
    }
    fn finalize_logged_model(
        &self,
        model_id: &str,
        status: LoggedModelStatus,
    ) -> Result<LoggedModel> {
        self.lm_finalize(model_id, status)
    }
    fn delete_logged_model(&self, model_id: &str) -> Result<()> {
        self.lm_delete(model_id)
    }
    fn set_logged_model_tags(
        &self,
        model_id: &str,
        tags: &[LoggedModelTag],
    ) -> Result<LoggedModel> {
        self.lm_set_tags(model_id, tags)
    }
    fn delete_logged_model_tag(&self, model_id: &str, key: &str) -> Result<()> {
        self.lm_delete_tag(model_id, key)
    }
    fn log_logged_model_params(
        &self,
        model_id: &str,
        params: &[LoggedModelParameter],
    ) -> Result<()> {
        self.lm_log_params(model_id, params)
    }
    fn search_logged_models(&self, req: &SearchLoggedModels) -> Result<Page<LoggedModel>> {
        self.lm_search(req)
    }

    fn start_trace(&self, info: &TraceInfo) -> Result<TraceInfo> {
        self.tr_start(info)
    }
    fn get_trace_info(&self, trace_id: &str) -> Result<TraceInfo> {
        self.read(|c| self.tr_load(c, trace_id))
    }
    fn search_traces(&self, req: &SearchTraces) -> Result<Page<TraceInfo>> {
        self.tr_search(req)
    }
    fn set_trace_tag(&self, trace_id: &str, key: &str, value: &str) -> Result<()> {
        self.tr_set_tag(trace_id, key, value)
    }
    fn delete_trace_tag(&self, trace_id: &str, key: &str) -> Result<()> {
        self.tr_delete_tag(trace_id, key)
    }
    fn delete_traces(
        &self,
        experiment_id: &str,
        max_timestamp_millis: Option<i64>,
        max_traces: Option<usize>,
        trace_ids: &[String],
    ) -> Result<usize> {
        self.tr_delete(experiment_id, max_timestamp_millis, max_traces, trace_ids)
    }
    fn log_spans(&self, experiment_id: &str, spans: &[SpanRecord]) -> Result<()> {
        self.tr_log_spans(experiment_id, spans)
    }
    fn get_trace(&self, trace_id: &str) -> Result<Trace> {
        self.tr_get(trace_id)
    }
    fn link_traces_to_run(&self, trace_ids: &[String], run_id: &str) -> Result<()> {
        self.tr_link_to_run(trace_ids, run_id)
    }

    fn register_scorer(
        &self,
        experiment_id: &str,
        name: &str,
        serialized_scorer: &str,
    ) -> Result<ScorerVersion> {
        self.sc_register(experiment_id, name, serialized_scorer)
    }
    fn list_scorers(&self, scope: &ScorerScope) -> Result<Vec<ScorerVersion>> {
        self.sc_list(scope)
    }
    fn list_scorer_versions(&self, experiment_id: &str, name: &str) -> Result<Vec<ScorerVersion>> {
        self.sc_versions(experiment_id, name)
    }
    fn get_scorer(
        &self,
        experiment_id: &str,
        name: &str,
        version: Option<i64>,
    ) -> Result<ScorerVersion> {
        self.sc_get(experiment_id, name, version)
    }
    fn delete_scorer(&self, experiment_id: &str, name: &str, version: Option<i64>) -> Result<()> {
        self.sc_delete(experiment_id, name, version)
    }
    fn update_scorer_tags(
        &self,
        experiment_id: &str,
        name: &str,
        tags: &BTreeMap<String, String>,
        delete_keys: &[String],
    ) -> Result<()> {
        self.sc_update_tags(experiment_id, name, tags, delete_keys)
    }
    fn get_online_scoring_configs(
        &self,
        scorer_ids: &[String],
    ) -> Result<Vec<OnlineScoringConfig>> {
        self.sc_online_configs(scorer_ids)
    }
    fn set_online_scoring_config(
        &self,
        experiment_id: &str,
        name: &str,
        sample_rate: f64,
        filter_string: Option<&str>,
    ) -> Result<OnlineScoringConfig> {
        self.sc_set_online(experiment_id, name, sample_rate, filter_string)
    }
}
