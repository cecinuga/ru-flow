// Contains material from MLflow 3.18.2, Copyright 2018 Databricks, Inc., licensed under Apache-2.0.
// Changed for ru-flow: see NOTICE at the root of the repository.

//! Model registry: registered models, versions, stages, aliases, tags, webhooks.
//! Prompts are registered models tagged `mlflow.prompt.is_prompt = true` and
//! are hidden from normal model searches (same rule as MLflow).

use super::search_sql::{self, text, SqlExpr};
use super::{placeholders, DbExt, SqliteStore};
use ruflow_core::entities::*;
use ruflow_core::error::{MlflowError, Result};
use ruflow_core::search::{self, Clause, Entity, Op, Value};
use ruflow_core::store::*;
use ruflow_core::util::{new_id, now_ms};
use ruflow_core::{tags as T, validation as V};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use std::collections::HashMap;

/// Stage MLflow uses to soft-delete model versions.
#[allow(dead_code)]
pub const STAGE_DELETED_INTERNAL: &str = "Deleted_Internal";
const ACTIVE_STAGES: &[&str] = &["Staging", "Production"];

fn parse_version(v: &str) -> Result<i64> {
    v.trim().parse::<i64>().map_err(|_| {
        MlflowError::invalid(format!(
            "Parameter 'version' must be an integer, got '{v}'."
        ))
    })
}

fn rm_from_row(r: &rusqlite::Row) -> rusqlite::Result<RegisteredModel> {
    Ok(RegisteredModel {
        name: r.get(0)?,
        creation_timestamp: r.get(1)?,
        last_updated_timestamp: r.get(2)?,
        description: r.get(3)?,
        ..Default::default()
    })
}

const MV_COLS: &str = "v.name, v.version, v.creation_time, v.last_updated_time, v.description, v.user_id, v.current_stage, v.source, v.run_id, v.status, v.status_message, v.run_link, v.storage_location";

fn mv_from_row(r: &rusqlite::Row) -> rusqlite::Result<ModelVersion> {
    Ok(ModelVersion {
        name: r.get(0)?,
        version: r.get::<_, i64>(1)?.to_string(),
        creation_timestamp: r.get(2)?,
        last_updated_timestamp: r.get(3)?,
        description: Some(r.get::<_, Option<String>>(4)?.unwrap_or_default()),
        user_id: r.get(5)?,
        current_stage: Some(
            r.get::<_, Option<String>>(6)?
                .unwrap_or_else(|| STAGE_NONE.into()),
        ),
        source: r.get(7)?,
        run_id: Some(r.get::<_, Option<String>>(8)?.unwrap_or_default()),
        status: Some(
            r.get::<_, Option<String>>(9)?
                .unwrap_or_else(|| "READY".into()),
        ),
        status_message: r.get(10)?,
        run_link: Some(r.get::<_, Option<String>>(11)?.unwrap_or_default()),
        model_id: r.get::<_, Option<String>>(7)?.and_then(|s| {
            s.strip_prefix("models:/m-")
                .map(|id| format!("m-{}", id.split('/').next().unwrap_or(id)))
        }),
        ..Default::default()
    })
}

/// Is this a search *for prompts* (vs. the default "models only")?
fn querying_prompts(clauses: &[Clause]) -> bool {
    clauses.iter().any(|c| {
        c.entity == Entity::Tag
            && c.key == T::PROMPT_IS_PROMPT
            && matches!((&c.op, &c.value), (Op::Eq, Value::Str(v)) if v.eq_ignore_ascii_case("true"))
            || c.entity == Entity::Tag
                && c.key == T::PROMPT_IS_PROMPT
                && matches!((&c.op, &c.value), (Op::Ne, Value::Str(v)) if v.eq_ignore_ascii_case("false"))
    })
}

impl SqliteStore {
    fn rm_load(&self, c: &Connection, name: &str) -> Result<RegisteredModel> {
        let rm = c
            .query_row(
                "SELECT name, creation_time, last_updated_time, description FROM registered_models WHERE name = ?1 AND workspace = ?2",
                params![name, self.workspace],
                rm_from_row,
            )
            .optional()
            .db()?
            .ok_or_else(|| MlflowError::not_found(format!("Registered Model with name={name} not found")))?;
        let mut v = vec![rm];
        self.rm_hydrate(c, &mut v)?;
        Ok(v.pop().unwrap())
    }

    fn rm_hydrate(&self, c: &Connection, models: &mut [RegisteredModel]) -> Result<()> {
        if models.is_empty() {
            return Ok(());
        }
        let idx: HashMap<String, usize> = models
            .iter()
            .enumerate()
            .map(|(i, m)| (m.name.clone(), i))
            .collect();
        let names: Vec<String> = models.iter().map(|m| m.name.clone()).collect();
        for chunk in names.chunks(400) {
            let ph = placeholders(chunk.len());
            let mut p: Vec<SqlValue> = vec![text(&self.workspace)];
            p.extend(chunk.iter().map(|s| text(s)));
            let mut st = c
                .prepare(&format!(
                    "SELECT name, key, value FROM registered_model_tags WHERE workspace = ? AND name IN ({ph}) ORDER BY key"
                ))
                .db()?;
            for row in st
                .query_map(params_from_iter(p.iter()), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                })
                .db()?
            {
                let (n, k, v) = row.db()?;
                models[idx[&n]]
                    .tags
                    .push(KeyValue::new(k, v.unwrap_or_default()));
            }
            let mut st = c
                .prepare(&format!(
                    "SELECT name, alias, version FROM registered_model_aliases WHERE workspace = ? AND name IN ({ph}) ORDER BY alias"
                ))
                .db()?;
            for row in st
                .query_map(params_from_iter(p.iter()), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                })
                .db()?
            {
                let (n, a, v) = row.db()?;
                models[idx[&n]].aliases.push(RegisteredModelAlias {
                    alias: a,
                    version: v.to_string(),
                });
            }
            // latest version per stage
            let mut st = c
                .prepare(&format!(
                    "SELECT {MV_COLS} FROM model_versions v
                     JOIN (SELECT name, current_stage, MAX(version) AS mx FROM model_versions
                           WHERE workspace = ? AND name IN ({ph}) AND current_stage != 'Deleted_Internal'
                           GROUP BY name, current_stage) l
                       ON l.name = v.name AND l.mx = v.version
                     WHERE v.workspace = ?
                     ORDER BY v.version"
                ))
                .db()?;
            let mut p2 = p.clone();
            p2.push(text(&self.workspace));
            let mut versions: Vec<ModelVersion> = st
                .query_map(params_from_iter(p2.iter()), mv_from_row)
                .db()?
                .collect::<rusqlite::Result<_>>()
                .db()?;
            self.mv_hydrate(c, &mut versions)?;
            for v in versions {
                let i = idx[&v.name];
                models[i].latest_versions.push(v);
            }
        }
        Ok(())
    }

    fn mv_load(&self, c: &Connection, name: &str, version: &str) -> Result<ModelVersion> {
        let ver = parse_version(version)?;
        let mv = c
            .query_row(
                &format!(
                    "SELECT {MV_COLS} FROM model_versions v WHERE v.workspace = ?1 AND v.name = ?2 AND v.version = ?3 AND v.current_stage != 'Deleted_Internal'"
                ),
                params![self.workspace, name, ver],
                mv_from_row,
            )
            .optional()
            .db()?
            .ok_or_else(|| MlflowError::not_found(format!("Model Version (name={name}, version={version}) not found")))?;
        let mut v = vec![mv];
        self.mv_hydrate(c, &mut v)?;
        Ok(v.pop().unwrap())
    }

    fn mv_hydrate(&self, c: &Connection, versions: &mut [ModelVersion]) -> Result<()> {
        if versions.is_empty() {
            return Ok(());
        }
        let idx: HashMap<(String, String), usize> = versions
            .iter()
            .enumerate()
            .map(|(i, v)| ((v.name.clone(), v.version.clone()), i))
            .collect();
        let mut names: Vec<&str> = versions.iter().map(|v| v.name.as_str()).collect();
        names.sort();
        names.dedup();
        let names: Vec<String> = names.into_iter().map(String::from).collect();
        for chunk in names.chunks(400) {
            let ph = placeholders(chunk.len());
            let mut p: Vec<SqlValue> = vec![text(&self.workspace)];
            p.extend(chunk.iter().map(|s| text(s)));
            let mut st = c
                .prepare(&format!(
                    "SELECT name, version, key, value FROM model_version_tags WHERE workspace = ? AND name IN ({ph}) ORDER BY key"
                ))
                .db()?;
            for row in st
                .query_map(params_from_iter(p.iter()), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<String>>(3)?,
                    ))
                })
                .db()?
            {
                let (n, ver, k, v) = row.db()?;
                if let Some(&i) = idx.get(&(n, ver.to_string())) {
                    versions[i]
                        .tags
                        .push(KeyValue::new(k, v.unwrap_or_default()));
                }
            }
            let mut st = c
                .prepare(&format!(
                    "SELECT name, version, alias FROM registered_model_aliases WHERE workspace = ? AND name IN ({ph}) ORDER BY alias"
                ))
                .db()?;
            for row in st
                .query_map(params_from_iter(p.iter()), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .db()?
            {
                let (n, ver, a) = row.db()?;
                if let Some(&i) = idx.get(&(n, ver.to_string())) {
                    versions[i].aliases.push(a);
                }
            }
        }
        Ok(())
    }

    fn touch_rm(&self, tx: &Connection, name: &str, now: i64) -> Result<()> {
        tx.execute(
            "UPDATE registered_models SET last_updated_time = ?1 WHERE workspace = ?2 AND name = ?3",
            params![now, self.workspace, name],
        )
        .db()?;
        Ok(())
    }

    /// Build WHERE for registered-model / model-version searches.
    fn registry_filter(
        &self,
        clauses: &[Clause],
        prefix: &str,
        tag_table: &str,
        versions: bool,
    ) -> Result<SqlExpr> {
        let mut e = SqlExpr::default();
        e.push(format!("{prefix}.workspace = ?"), [text(&self.workspace)]);
        let prompts = querying_prompts(clauses);
        let id_expr = if versions {
            format!("({prefix}.name || char(1) || {prefix}.version)")
        } else {
            format!("{prefix}.name")
        };
        let tag_id = if versions {
            "(name || char(1) || version)"
        } else {
            "name"
        };
        for c in clauses {
            if c.entity == Entity::Tag && c.key == T::PROMPT_IS_PROMPT && !prompts {
                continue; // replaced by the prompt anti-join below
            }
            let (sql, p) = match c.entity {
                Entity::Attribute => match c.key.as_str() {
                    "name" => search_sql::string_cmp(&format!("{prefix}.name"), c.op, &c.value)?,
                    "run_id" => {
                        search_sql::string_cmp(&format!("{prefix}.run_id"), c.op, &c.value)?
                    }
                    "source_path" => {
                        search_sql::string_cmp(&format!("{prefix}.source"), c.op, &c.value)?
                    }
                    "version_number" => {
                        search_sql::num_cmp(&format!("{prefix}.version"), c.op, &c.value)?
                    }
                    k => return Err(MlflowError::invalid(format!("Invalid attribute name: {k}"))),
                },
                Entity::Tag => {
                    if !matches!(c.op, Op::Eq | Op::Ne | Op::Like | Op::ILike) {
                        return Err(MlflowError::invalid(format!(
                            "Invalid comparator for tag: {}",
                            c.op.sql()
                        )));
                    }
                    search_sql::kv_subquery(
                        &id_expr,
                        tag_table,
                        tag_id,
                        "key",
                        "value",
                        c,
                        " AND workspace = ?",
                    )
                    .map(|(s, mut p)| {
                        // `kv_subquery` params are [key, value...]; add the workspace right after key.
                        p.insert(1, text(&self.workspace));
                        (s, p)
                    })?
                }
                other => {
                    return Err(MlflowError::invalid(format!(
                        "Invalid token type: {}",
                        other.name()
                    )))
                }
            };
            e.push(sql, p);
        }
        let prompt_tbl = if versions {
            "registered_model_tags"
        } else {
            tag_table
        };
        let anti = format!(
            "{prefix}.name {} (SELECT name FROM {prompt_tbl} WHERE workspace = ? AND key = '{}' AND value = 'true')",
            if prompts { "IN" } else { "NOT IN" },
            T::PROMPT_IS_PROMPT
        );
        e.push(anti, [text(&self.workspace)]);
        Ok(e)
    }
}

impl RegistryStore for SqliteStore {
    fn create_registered_model(
        &self,
        name: &str,
        tags: &[RegisteredModelTag],
        description: Option<&str>,
    ) -> Result<RegisteredModel> {
        V::validate_model_name(name)?;
        tags.iter().try_for_each(V::validate_registry_tag)?;
        let now = now_ms();
        self.write(|tx| {
            let exists: bool = tx
                .query_row(
                    "SELECT 1 FROM registered_models WHERE workspace = ?1 AND name = ?2",
                    params![self.workspace, name],
                    |_| Ok(()),
                )
                .optional()
                .db()?
                .is_some();
            if exists {
                return Err(MlflowError::exists(format!("Registered Model (name={name}) already exists.")));
            }
            tx.execute(
                "INSERT INTO registered_models (name, creation_time, last_updated_time, description, workspace) VALUES (?1, ?2, ?2, ?3, ?4)",
                params![name, now, description, self.workspace],
            )
            .db()?;
            for t in tags {
                tx.execute(
                    "INSERT OR REPLACE INTO registered_model_tags (key, value, name, workspace) VALUES (?1, ?2, ?3, ?4)",
                    params![t.key, t.value, name, self.workspace],
                )
                .db()?;
            }
            self.rm_load(tx, name)
        })
    }

    fn rename_registered_model(&self, name: &str, new_name: &str) -> Result<RegisteredModel> {
        V::validate_model_name(new_name)?;
        let now = now_ms();
        self.write(|tx| {
            self.rm_load(tx, name)?;
            let clash = tx
                .query_row(
                    "SELECT 1 FROM registered_models WHERE workspace = ?1 AND name = ?2",
                    params![self.workspace, new_name],
                    |_| Ok(()),
                )
                .optional()
                .db()?
                .is_some();
            if clash {
                return Err(MlflowError::exists(format!("Registered Model (name={new_name}) already exists.")));
            }
            // FKs cascade the rename to versions/tags/aliases (ON UPDATE CASCADE).
            tx.execute(
                "UPDATE registered_models SET name = ?1, last_updated_time = ?2 WHERE workspace = ?3 AND name = ?4",
                params![new_name, now, self.workspace, name],
            )
            .db()?;
            tx.execute(
                "UPDATE model_versions SET last_updated_time = ?1 WHERE workspace = ?2 AND name = ?3",
                params![now, self.workspace, new_name],
            )
            .db()?;
            self.rm_load(tx, new_name)
        })
    }

    fn update_registered_model(
        &self,
        name: &str,
        description: Option<&str>,
    ) -> Result<RegisteredModel> {
        let now = now_ms();
        self.write(|tx| {
            self.rm_load(tx, name)?;
            tx.execute(
                "UPDATE registered_models SET description = ?1, last_updated_time = ?2 WHERE workspace = ?3 AND name = ?4",
                params![description, now, self.workspace, name],
            )
            .db()?;
            self.rm_load(tx, name)
        })
    }

    fn delete_registered_model(&self, name: &str) -> Result<()> {
        self.write(|tx| {
            self.rm_load(tx, name)?;
            for table in [
                "model_version_tags",
                "registered_model_aliases",
                "model_versions",
                "registered_model_tags",
            ] {
                tx.execute(
                    &format!("DELETE FROM {table} WHERE workspace = ?1 AND name = ?2"),
                    params![self.workspace, name],
                )
                .db()?;
            }
            tx.execute(
                "DELETE FROM registered_models WHERE workspace = ?1 AND name = ?2",
                params![self.workspace, name],
            )
            .db()?;
            Ok(())
        })
    }

    fn get_registered_model(&self, name: &str) -> Result<RegisteredModel> {
        self.read(|c| self.rm_load(c, name))
    }

    fn search_registered_models(&self, req: &SearchRegistry) -> Result<Page<RegisteredModel>> {
        let max = req
            .max_results
            .unwrap_or(SEARCH_REGISTERED_MODEL_MAX_RESULTS_DEFAULT);
        if max > 1000 {
            return Err(MlflowError::invalid(format!(
                "Invalid value for request parameter max_results. It must be at most 1000, but got value {max}"
            )));
        }
        let clauses = search::parse_registered_model_filter(&req.filter)?;
        let order = search::parse_attr_order_by(
            &req.order_by,
            &[
                "name",
                "creation_timestamp",
                "last_updated_timestamp",
                "timestamp",
            ],
        )?;
        let offset = search::parse_page_token(req.page_token.as_deref())?;
        let e = self.registry_filter(&clauses, "m", "registered_model_tags", false)?;
        let mut order_sql: Vec<String> = order
            .iter()
            .map(|o| {
                let col = match o.key.as_str() {
                    "name" => "m.name",
                    "creation_timestamp" => "m.creation_time",
                    _ => "m.last_updated_time",
                };
                format!("{col} {}", if o.ascending { "ASC" } else { "DESC" })
            })
            .collect();
        if !order.iter().any(|o| o.key == "name") {
            order_sql.push("m.name ASC".into());
        }
        let sql = format!(
            "SELECT m.name, m.creation_time, m.last_updated_time, m.description FROM registered_models m WHERE 1=1{} ORDER BY {} LIMIT ? OFFSET ?",
            e.where_clause(),
            order_sql.join(", ")
        );
        let mut p = e.params;
        p.push(SqlValue::Integer(max as i64));
        p.push(SqlValue::Integer(offset as i64));
        self.read(|c| {
            let mut st = c.prepare(&sql).db()?;
            let mut models: Vec<RegisteredModel> = st
                .query_map(params_from_iter(p.iter()), rm_from_row)
                .db()?
                .collect::<rusqlite::Result<_>>()
                .db()?;
            self.rm_hydrate(c, &mut models)?;
            let next =
                (models.len() == max && max > 0).then(|| search::create_page_token(offset + max));
            Ok(Page::new(models, next))
        })
    }

    fn get_latest_versions(&self, name: &str, stages: &[String]) -> Result<Vec<ModelVersion>> {
        let wanted: Vec<&'static str> = if stages.is_empty() {
            STAGES.to_vec()
        } else {
            stages
                .iter()
                .map(|s| {
                    canonical_stage(s).ok_or_else(|| {
                        MlflowError::invalid(format!("Invalid Model Version stage: {s}"))
                    })
                })
                .collect::<Result<_>>()?
        };
        self.read(|c| {
            let rm = self.rm_load(c, name)?;
            let mut out: Vec<ModelVersion> = rm
                .latest_versions
                .into_iter()
                .filter(|v| {
                    v.current_stage
                        .as_deref()
                        .is_some_and(|s| wanted.contains(&s))
                })
                .collect();
            out.sort_by_key(|v| v.version.parse::<i64>().unwrap_or(0));
            Ok(out)
        })
    }

    fn set_registered_model_tag(&self, name: &str, tag: &RegisteredModelTag) -> Result<()> {
        V::validate_registry_tag(tag)?;
        self.write(|tx| {
            self.rm_load(tx, name)?;
            tx.execute(
                "INSERT OR REPLACE INTO registered_model_tags (key, value, name, workspace) VALUES (?1, ?2, ?3, ?4)",
                params![tag.key, tag.value, name, self.workspace],
            )
            .db()?;
            Ok(())
        })
    }

    fn delete_registered_model_tag(&self, name: &str, key: &str) -> Result<()> {
        self.write(|tx| {
            self.rm_load(tx, name)?;
            tx.execute(
                "DELETE FROM registered_model_tags WHERE workspace = ?1 AND name = ?2 AND key = ?3",
                params![self.workspace, name, key],
            )
            .db()?;
            Ok(())
        })
    }

    fn create_model_version(&self, req: &CreateModelVersion) -> Result<ModelVersion> {
        V::validate_model_name(&req.name)?;
        req.tags.iter().try_for_each(V::validate_registry_tag)?;
        let now = now_ms();
        self.write(|tx| {
            self.rm_load(tx, &req.name)?;
            // `models:/m-<id>` sources resolve to the logged model's artifact location.
            let mut storage = req.source.clone();
            let mut run_id = req.run_id.clone().filter(|s| !s.is_empty());
            let model_id = req.model_id.clone().or_else(|| {
                req.source.strip_prefix("models:/").filter(|s| s.starts_with("m-")).map(|s| s.split('/').next().unwrap().to_string())
            });
            if let Some(mid) = &model_id {
                if let Ok(lm) = self.lm_load(tx, mid) {
                    if req.source.starts_with("models:/") {
                        storage = lm.info.artifact_uri.clone();
                    }
                    if run_id.is_none() {
                        run_id = lm.info.source_run_id.clone();
                    }
                }
            }
            let max: Option<i64> = tx
                .query_row(
                    "SELECT MAX(version) FROM model_versions WHERE workspace = ?1 AND name = ?2",
                    params![self.workspace, req.name],
                    |r| r.get(0),
                )
                .db()?;
            let version = max.unwrap_or(0) + 1;
            tx.execute(
                "INSERT INTO model_versions (name, version, creation_time, last_updated_time, description, user_id, current_stage,
                    source, run_id, status, status_message, run_link, storage_location, workspace)
                 VALUES (?1, ?2, ?3, ?3, ?4, NULL, 'None', ?5, ?6, 'READY', NULL, ?7, ?8, ?9)",
                params![req.name, version, now, req.description, req.source, run_id, req.run_link, storage, self.workspace],
            )
            .db()?;
            for t in &req.tags {
                tx.execute(
                    "INSERT OR REPLACE INTO model_version_tags (key, value, name, version, workspace) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![t.key, t.value, req.name, version, self.workspace],
                )
                .db()?;
            }
            self.touch_rm(tx, &req.name, now)?;
            self.mv_load(tx, &req.name, &version.to_string())
        })
    }

    fn update_model_version(
        &self,
        name: &str,
        version: &str,
        description: Option<&str>,
    ) -> Result<ModelVersion> {
        let now = now_ms();
        self.write(|tx| {
            self.mv_load(tx, name, version)?;
            tx.execute(
                "UPDATE model_versions SET description = ?1, last_updated_time = ?2 WHERE workspace = ?3 AND name = ?4 AND version = ?5",
                params![description, now, self.workspace, name, parse_version(version)?],
            )
            .db()?;
            self.mv_load(tx, name, version)
        })
    }

    fn transition_model_version_stage(
        &self,
        name: &str,
        version: &str,
        stage: &str,
        archive_existing_versions: bool,
    ) -> Result<ModelVersion> {
        let stage = canonical_stage(stage).ok_or_else(|| {
            MlflowError::invalid(format!(
                "Invalid Model Version stage: {stage}. Value must be one of {STAGES:?}."
            ))
        })?;
        if archive_existing_versions && !ACTIVE_STAGES.contains(&stage) {
            return Err(MlflowError::invalid(format!(
                "Model version transition cannot archive existing model versions because '{stage}' is not an Active stage. Valid stages are {ACTIVE_STAGES:?}"
            )));
        }
        let ver = parse_version(version)?;
        let now = now_ms();
        self.write(|tx| {
            self.mv_load(tx, name, version)?;
            if archive_existing_versions {
                tx.execute(
                    "UPDATE model_versions SET current_stage = 'Archived', last_updated_time = ?1
                     WHERE workspace = ?2 AND name = ?3 AND version != ?4 AND current_stage = ?5",
                    params![now, self.workspace, name, ver, stage],
                )
                .db()?;
            }
            tx.execute(
                "UPDATE model_versions SET current_stage = ?1, last_updated_time = ?2 WHERE workspace = ?3 AND name = ?4 AND version = ?5",
                params![stage, now, self.workspace, name, ver],
            )
            .db()?;
            self.touch_rm(tx, name, now)?;
            self.mv_load(tx, name, version)
        })
    }

    fn delete_model_version(&self, name: &str, version: &str) -> Result<()> {
        let ver = parse_version(version)?;
        let now = now_ms();
        self.write(|tx| {
            self.mv_load(tx, name, version)?;
            tx.execute(
                "DELETE FROM registered_model_aliases WHERE workspace = ?1 AND name = ?2 AND version = ?3",
                params![self.workspace, name, ver],
            )
            .db()?;
            // Soft delete with redaction, exactly like MLflow (keeps version numbers monotonic).
            tx.execute(
                "UPDATE model_versions SET current_stage = 'Deleted_Internal', last_updated_time = ?1, description = NULL,
                    user_id = NULL, source = 'REDACTED-SOURCE-PATH', run_id = 'REDACTED-RUN-ID',
                    run_link = 'REDACTED-RUN-LINK', status_message = NULL
                 WHERE workspace = ?2 AND name = ?3 AND version = ?4",
                params![now, self.workspace, name, ver],
            )
            .db()?;
            self.touch_rm(tx, name, now)
        })
    }

    fn get_model_version(&self, name: &str, version: &str) -> Result<ModelVersion> {
        self.read(|c| self.mv_load(c, name, version))
    }

    fn get_model_version_download_uri(&self, name: &str, version: &str) -> Result<String> {
        let ver = parse_version(version)?;
        self.read(|c| {
            self.mv_load(c, name, version)?;
            let (storage, source): (Option<String>, Option<String>) = c
                .query_row(
                    "SELECT storage_location, source FROM model_versions WHERE workspace = ?1 AND name = ?2 AND version = ?3",
                    params![self.workspace, name, ver],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .db()?;
            Ok(storage.filter(|s| !s.is_empty()).or(source).unwrap_or_default())
        })
    }

    fn search_model_versions(&self, req: &SearchRegistry) -> Result<Page<ModelVersion>> {
        let max = req
            .max_results
            .unwrap_or(SEARCH_MODEL_VERSION_MAX_RESULTS_DEFAULT);
        if max > 200_000 {
            return Err(MlflowError::invalid(format!(
                "max_results must be at most 200000, got {max}"
            )));
        }
        let clauses = search::parse_model_version_filter(&req.filter)?;
        let order = search::parse_attr_order_by(
            &req.order_by,
            &[
                "name",
                "version_number",
                "creation_timestamp",
                "last_updated_timestamp",
                "timestamp",
            ],
        )?;
        let offset = search::parse_page_token(req.page_token.as_deref())?;
        let mut e = self.registry_filter(&clauses, "v", "model_version_tags", true)?;
        e.push("v.current_stage != 'Deleted_Internal'".into(), []);
        let mut order_sql: Vec<String> = order
            .iter()
            .map(|o| {
                let col = match o.key.as_str() {
                    "name" => "v.name",
                    "version_number" => "v.version",
                    "creation_timestamp" => "v.creation_time",
                    _ => "v.last_updated_time",
                };
                format!("{col} {}", if o.ascending { "ASC" } else { "DESC" })
            })
            .collect();
        if order.is_empty() {
            order_sql.push("v.last_updated_time DESC".into());
        }
        order_sql.push("v.name ASC".into());
        order_sql.push("v.version DESC".into());
        let sql = format!(
            "SELECT {MV_COLS} FROM model_versions v WHERE 1=1{} ORDER BY {} LIMIT ? OFFSET ?",
            e.where_clause(),
            order_sql.join(", ")
        );
        let mut p = e.params;
        p.push(SqlValue::Integer(max as i64));
        p.push(SqlValue::Integer(offset as i64));
        self.read(|c| {
            let mut st = c.prepare(&sql).db()?;
            let mut versions: Vec<ModelVersion> = st
                .query_map(params_from_iter(p.iter()), mv_from_row)
                .db()?
                .collect::<rusqlite::Result<_>>()
                .db()?;
            self.mv_hydrate(c, &mut versions)?;
            let next =
                (versions.len() == max && max > 0).then(|| search::create_page_token(offset + max));
            Ok(Page::new(versions, next))
        })
    }

    fn set_model_version_tag(
        &self,
        name: &str,
        version: &str,
        tag: &ModelVersionTag,
    ) -> Result<()> {
        V::validate_registry_tag(tag)?;
        let ver = parse_version(version)?;
        self.write(|tx| {
            self.mv_load(tx, name, version)?;
            tx.execute(
                "INSERT OR REPLACE INTO model_version_tags (key, value, name, version, workspace) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![tag.key, tag.value, name, ver, self.workspace],
            )
            .db()?;
            Ok(())
        })
    }

    fn delete_model_version_tag(&self, name: &str, version: &str, key: &str) -> Result<()> {
        let ver = parse_version(version)?;
        self.write(|tx| {
            self.mv_load(tx, name, version)?;
            tx.execute(
                "DELETE FROM model_version_tags WHERE workspace = ?1 AND name = ?2 AND version = ?3 AND key = ?4",
                params![self.workspace, name, ver, key],
            )
            .db()?;
            Ok(())
        })
    }

    fn set_registered_model_alias(&self, name: &str, alias: &str, version: &str) -> Result<()> {
        V::validate_model_alias(alias)?;
        let ver = parse_version(version)?;
        self.write(|tx| {
            self.mv_load(tx, name, version)?;
            tx.execute(
                "INSERT OR REPLACE INTO registered_model_aliases (alias, version, name, workspace) VALUES (?1, ?2, ?3, ?4)",
                params![alias, ver, name, self.workspace],
            )
            .db()?;
            self.touch_rm(tx, name, now_ms())
        })
    }

    fn delete_registered_model_alias(&self, name: &str, alias: &str) -> Result<()> {
        self.write(|tx| {
            self.rm_load(tx, name)?;
            tx.execute(
                "DELETE FROM registered_model_aliases WHERE workspace = ?1 AND name = ?2 AND alias = ?3",
                params![self.workspace, name, alias],
            )
            .db()?;
            self.touch_rm(tx, name, now_ms())
        })
    }

    fn get_model_version_by_alias(&self, name: &str, alias: &str) -> Result<ModelVersion> {
        self.read(|c| {
            self.rm_load(c, name)?;
            let ver: Option<i64> = c
                .query_row(
                    "SELECT version FROM registered_model_aliases WHERE workspace = ?1 AND name = ?2 AND alias = ?3",
                    params![self.workspace, name, alias],
                    |r| r.get(0),
                )
                .optional()
                .db()?;
            let ver = ver.ok_or_else(|| {
                MlflowError::not_found(format!("Registered model alias {alias} not found."))
            })?;
            self.mv_load(c, name, &ver.to_string())
        })
    }

    // ------------------------------------------------------------------
    // webhooks
    // ------------------------------------------------------------------

    fn create_webhook(&self, w: &Webhook) -> Result<Webhook> {
        if w.name.trim().is_empty() {
            return Err(MlflowError::invalid("Webhook name cannot be empty"));
        }
        if !(w.url.starts_with("http://") || w.url.starts_with("https://")) {
            return Err(MlflowError::invalid(format!(
                "Invalid webhook URL: '{}'",
                w.url
            )));
        }
        if w.events.is_empty() {
            return Err(MlflowError::invalid("Webhook events cannot be empty"));
        }
        let id = new_id();
        let now = now_ms();
        self.write(|tx| {
            tx.execute(
                "INSERT INTO webhooks (webhook_id, name, description, url, status, secret, creation_timestamp, last_updated_timestamp, workspace)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8)",
                params![
                    id,
                    w.name,
                    w.description,
                    w.url,
                    if w.status.is_empty() { "ACTIVE" } else { w.status.as_str() },
                    w.secret,
                    now,
                    self.workspace
                ],
            )
            .db()?;
            for ev in &w.events {
                tx.execute(
                    "INSERT OR IGNORE INTO webhook_events (webhook_id, entity, action) VALUES (?1, ?2, ?3)",
                    params![id, ev.entity, ev.action],
                )
                .db()?;
            }
            self.webhook_load(tx, &id)
        })
    }

    fn get_webhook(&self, id: &str) -> Result<Webhook> {
        self.read(|c| self.webhook_load(c, id))
    }

    fn list_webhooks(
        &self,
        max_results: Option<usize>,
        page_token: Option<&str>,
    ) -> Result<Page<Webhook>> {
        let max = max_results.unwrap_or(100);
        let offset = search::parse_page_token(page_token)?;
        self.read(|c| {
            let mut st = c
                .prepare(
                    "SELECT webhook_id FROM webhooks WHERE workspace = ?1 AND deleted_timestamp IS NULL
                     ORDER BY creation_timestamp DESC LIMIT ?2 OFFSET ?3",
                )
                .db()?;
            let ids: Vec<String> = st
                .query_map(params![self.workspace, max as i64, offset as i64], |r| r.get(0))
                .db()?
                .collect::<rusqlite::Result<_>>()
                .db()?;
            let items: Vec<Webhook> = ids.iter().map(|id| self.webhook_load(c, id)).collect::<Result<_>>()?;
            let next = (items.len() == max).then(|| search::create_page_token(offset + max));
            Ok(Page::new(items, next))
        })
    }

    fn update_webhook(&self, w: &Webhook) -> Result<Webhook> {
        self.write(|tx| {
            let cur = self.webhook_load(tx, &w.webhook_id)?;
            let pick = |new: &str, old: &str| if new.is_empty() { old.to_string() } else { new.to_string() };
            tx.execute(
                "UPDATE webhooks SET name = ?1, description = ?2, url = ?3, status = ?4, last_updated_timestamp = ?5,
                    secret = COALESCE(?6, secret) WHERE webhook_id = ?7",
                params![
                    pick(&w.name, &cur.name),
                    w.description.clone().or(cur.description.clone()),
                    pick(&w.url, &cur.url),
                    pick(&w.status, &cur.status),
                    now_ms(),
                    w.secret,
                    w.webhook_id
                ],
            )
            .db()?;
            if !w.events.is_empty() {
                tx.execute("DELETE FROM webhook_events WHERE webhook_id = ?1", [&w.webhook_id]).db()?;
                for ev in &w.events {
                    tx.execute(
                        "INSERT OR IGNORE INTO webhook_events (webhook_id, entity, action) VALUES (?1, ?2, ?3)",
                        params![w.webhook_id, ev.entity, ev.action],
                    )
                    .db()?;
                }
            }
            self.webhook_load(tx, &w.webhook_id)
        })
    }

    fn delete_webhook(&self, id: &str) -> Result<()> {
        self.write(|tx| {
            self.webhook_load(tx, id)?;
            tx.execute(
                "UPDATE webhooks SET deleted_timestamp = ?1 WHERE webhook_id = ?2",
                params![now_ms(), id],
            )
            .db()?;
            Ok(())
        })
    }
}

impl SqliteStore {
    fn webhook_load(&self, c: &Connection, id: &str) -> Result<Webhook> {
        let mut w = c
            .query_row(
                "SELECT webhook_id, name, description, url, status, creation_timestamp, last_updated_timestamp, workspace, secret
                 FROM webhooks WHERE webhook_id = ?1 AND deleted_timestamp IS NULL",
                [id],
                |r| {
                    Ok(Webhook {
                        webhook_id: r.get(0)?,
                        name: r.get(1)?,
                        description: r.get(2)?,
                        url: r.get(3)?,
                        status: r.get(4)?,
                        creation_timestamp: r.get(5)?,
                        last_updated_timestamp: r.get(6)?,
                        workspace: r.get(7)?,
                        secret: r.get(8)?,
                        events: vec![],
                    })
                },
            )
            .optional()
            .db()?
            .ok_or_else(|| MlflowError::not_found(format!("Webhook with ID {id} not found")))?;
        let mut st = c
            .prepare_cached("SELECT entity, action FROM webhook_events WHERE webhook_id = ?1")
            .db()?;
        w.events = st
            .query_map([id], |r| {
                Ok(WebhookEvent {
                    entity: r.get(0)?,
                    action: r.get(1)?,
                })
            })
            .db()?
            .collect::<rusqlite::Result<_>>()
            .db()?;
        Ok(w)
    }

    /// Active webhooks subscribed to `entity.action` (used by the server to dispatch events).
    pub fn webhooks_for_event(&self, entity: &str, action: &str) -> Result<Vec<Webhook>> {
        self.read(|c| {
            let mut st = c
                .prepare_cached(
                    "SELECT w.webhook_id FROM webhooks w JOIN webhook_events e ON e.webhook_id = w.webhook_id
                     WHERE w.workspace = ?1 AND w.deleted_timestamp IS NULL AND w.status = 'ACTIVE' AND e.entity = ?2 AND e.action = ?3",
                )
                .db()?;
            let ids: Vec<String> = st
                .query_map(params![self.workspace, entity, action], |r| r.get(0))
                .db()?
                .collect::<rusqlite::Result<_>>()
                .db()?;
            ids.iter().map(|id| self.webhook_load(c, id)).collect()
        })
    }
}
