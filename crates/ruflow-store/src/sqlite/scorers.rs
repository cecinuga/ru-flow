// Contains material from MLflow 3.19.0, Copyright 2018 Databricks, Inc., licensed under Apache-2.0.
// Changed for ru-flow: see NOTICE at the root of the repository.

//! Scorers (judges): versions, tags and online settings.

use super::{DbExt, SqliteStore};
use crate::options::MlflowSchema;
use ruflow_core::entities::{OnlineScoringConfig, ScorerVersion};
use ruflow_core::error::{MlflowError, Result};
use ruflow_core::scorers::{self as S, Json};
use ruflow_core::store::ScorerScope;
use ruflow_core::util::{new_id, now_ms};
use ruflow_core::{search, validation as V};
use rusqlite::{params, Connection, OptionalExtension, Params};
use std::collections::{BTreeMap, HashMap};

const LATEST: &str = "v.scorer_version =
    (SELECT MAX(scorer_version) FROM scorer_versions WHERE scorer_id = s.scorer_id)";

fn not_found(experiment_id: i64, name: &str, version: Option<i64>) -> MlflowError {
    let version = version.map_or(String::new(), |v| format!(" and version {v}"));
    MlflowError::not_found(format!(
        "Scorer with name '{name}'{version} not found for experiment {experiment_id}."
    ))
}

/// For `IN (SELECT value FROM json_each(?))`, which has no limit on the number of ids.
fn json_list(ids: &[impl serde::Serialize]) -> Result<String> {
    Ok(serde_json::to_string(ids)?)
}

impl SqliteStore {
    fn active_experiment(&self, c: &Connection, experiment_id: &str) -> Result<i64> {
        let id = V::parse_experiment_id(experiment_id)?;
        Self::check_experiment_active(&self.load_experiment(c, id)?)?;
        Ok(id)
    }

    fn scorer_id(&self, c: &Connection, experiment_id: i64, name: &str) -> Result<Option<String>> {
        c.query_row(
            "SELECT scorer_id FROM scorers WHERE experiment_id = ?1 AND scorer_name = ?2",
            params![experiment_id, name],
            |r| r.get(0),
        )
        .optional()
        .db()
    }

    /// An unknown database may have tags or not.
    fn has_scorer_tags(&self, c: &Connection) -> Result<bool> {
        match self.schema() {
            Some(MlflowSchema::V3_18_2) => Ok(false),
            Some(MlflowSchema::V3_19_0) => Ok(true),
            None => c
                .prepare(
                    "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'scorer_tags'",
                )
                .and_then(|mut st| st.exists([]))
                .db(),
        }
    }

    /// The versions that `filter` selects, as MLflow shows them: with the tags of their scorer,
    /// and with the names of gateway endpoints instead of their ids.
    fn load_scorers(
        &self,
        c: &Connection,
        filter: &str,
        params: impl Params,
    ) -> Result<Vec<ScorerVersion>> {
        let mut st = c
            .prepare_cached(&format!(
                "SELECT s.experiment_id, s.scorer_name, v.scorer_version, v.serialized_scorer,
                        v.creation_time, s.scorer_id
                 FROM scorers s JOIN scorer_versions v ON v.scorer_id = s.scorer_id
                 WHERE {filter}
                 ORDER BY s.experiment_id, s.scorer_name, v.scorer_version"
            ))
            .db()?;
        let mut out: Vec<ScorerVersion> = st
            .query_map(params, |r| {
                Ok(ScorerVersion {
                    experiment_id: r.get::<_, i64>(0)?.to_string(),
                    scorer_name: r.get(1)?,
                    scorer_version: r.get(2)?,
                    serialized_scorer: r.get(3)?,
                    creation_time: r.get(4)?,
                    scorer_id: r.get(5)?,
                    tags: BTreeMap::new(),
                })
            })
            .db()?
            .collect::<rusqlite::Result<_>>()
            .db()?;
        self.attach_scorer_tags(c, &mut out)?;
        self.name_endpoints(c, &mut out)?;
        Ok(out)
    }

    fn attach_scorer_tags(&self, c: &Connection, scorers: &mut [ScorerVersion]) -> Result<()> {
        if scorers.is_empty() || !self.has_scorer_tags(c)? {
            return Ok(());
        }
        let mut ids: Vec<&str> = scorers.iter().map(|s| s.scorer_id.as_str()).collect();
        ids.dedup();
        let mut tags: HashMap<String, BTreeMap<String, String>> = HashMap::new();
        let mut st = c
            .prepare_cached(
                "SELECT scorer_id, key, value FROM scorer_tags
                 WHERE scorer_id IN (SELECT value FROM json_each(?1))",
            )
            .db()?;
        let mut rows = st.query([json_list(&ids)?]).db()?;
        while let Some(r) = rows.next().db()? {
            let (id, key, value): (_, _, Option<String>) = r.try_into().db()?;
            let of_scorer = tags.entry(id).or_default();
            of_scorer.insert(key, value.unwrap_or_default());
        }
        for s in scorers {
            if let Some(t) = tags.get(&s.scorer_id) {
                s.tags = t.clone();
            }
        }
        Ok(())
    }

    fn name_endpoints(&self, c: &Connection, scorers: &mut [ScorerVersion]) -> Result<()> {
        let mut found: Vec<(&mut String, Json, String)> = Vec::new();
        for s in scorers {
            // Most scorers don't use the gateway and don't have to be parsed.
            if !s.serialized_scorer.contains("gateway:/") {
                continue;
            }
            let Ok(mut json) = Json::parse(&s.serialized_scorer) else {
                continue;
            };
            let model = json.model_mut().ok().flatten();
            let id = model.and_then(|m| S::gateway_endpoint(m.as_str()?).map(str::to_string));
            if let Some(id) = id {
                found.push((&mut s.serialized_scorer, json, id));
            }
        }
        if found.is_empty() {
            return Ok(());
        }
        let ids: Vec<&str> = found.iter().map(|(_, _, id)| id.as_str()).collect();
        let names: HashMap<String, String> = c
            .prepare_cached(
                "SELECT endpoint_id, name FROM endpoints
                 WHERE workspace = ?1 AND endpoint_id IN (SELECT value FROM json_each(?2))",
            )
            .db()?
            .query_map(params![self.workspace, json_list(&ids)?], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .db()?
            .collect::<rusqlite::Result<_>>()
            .db()?;
        for (text, mut json, id) in found {
            if let Some(model) = json.model_mut()? {
                *model = names.get(&id).map_or(Json::Null, |n| S::gateway_model(n));
            }
            *text = json.to_string();
        }
        Ok(())
    }

    fn load_scorer(
        &self,
        c: &Connection,
        experiment_id: i64,
        name: &str,
        version: Option<i64>,
    ) -> Result<ScorerVersion> {
        let which = version.map_or(LATEST, |_| "v.scorer_version = ?3");
        let filter = format!("s.experiment_id = ?1 AND s.scorer_name = ?2 AND {which}");
        let mut found = match version {
            Some(v) => self.load_scorers(c, &filter, params![experiment_id, name, v])?,
            None => self.load_scorers(c, &filter, params![experiment_id, name])?,
        };
        match found.pop() {
            Some(s) => Ok(s),
            None => {
                let known = self.scorer_id(c, experiment_id, name)?.is_some();
                Err(not_found(experiment_id, name, version.filter(|_| known)))
            }
        }
    }

    pub(crate) fn sc_register(
        &self,
        experiment_id: &str,
        name: &str,
        serialized_scorer: &str,
    ) -> Result<ScorerVersion> {
        S::validate_scorer_name(name)?;
        self.write(|tx| {
            let exp = self.active_experiment(tx, experiment_id)?;
            let mut json = Json::parse(serialized_scorer)?;
            let mut endpoint: Option<String> = None;
            if let Some(model) = json.model_mut()? {
                S::validate_scorer_model(model)?;
                if let Some(wanted) = model.as_str().and_then(S::gateway_endpoint) {
                    // An endpoint can get a new name, so its id is stored.
                    let id: String = tx
                        .query_row(
                            "SELECT endpoint_id FROM endpoints WHERE workspace = ?1 AND name = ?2",
                            params![self.workspace, wanted],
                            |r| r.get(0),
                        )
                        .optional()
                        .db()?
                        .ok_or_else(|| {
                            MlflowError::not_found(format!(
                                "GatewayEndpoint not found (name='{wanted}')"
                            ))
                        })?;
                    *model = S::gateway_model(&id);
                    endpoint = Some(id);
                }
            }
            let now = now_ms();
            let scorer_id = match self.scorer_id(tx, exp, name)? {
                Some(id) => id,
                None => {
                    let id = uuid::Uuid::new_v4().to_string();
                    tx.execute(
                        "INSERT INTO scorers (experiment_id, scorer_name, scorer_id)
                         VALUES (?1, ?2, ?3)",
                        params![exp, name, id],
                    )
                    .db()?;
                    id
                }
            };
            let text = match &endpoint {
                Some(_) => json.to_string(),
                None => serialized_scorer.to_string(),
            };
            tx.execute(
                "INSERT INTO scorer_versions
                     (scorer_id, scorer_version, serialized_scorer, creation_time)
                 SELECT ?1, COALESCE(MAX(scorer_version), 0) + 1, ?2, ?3
                 FROM scorer_versions WHERE scorer_id = ?1",
                params![scorer_id, text, now],
            )
            .db()?;
            if let Some(endpoint) = endpoint {
                delete_bindings(tx, &scorer_id)?;
                tx.execute(
                    "INSERT INTO endpoint_bindings (endpoint_id, resource_type, resource_id,
                         display_name, created_at, last_updated_at)
                     VALUES (?1, 'scorer', ?2, ?3, ?4, ?4)",
                    params![endpoint, scorer_id, name, now],
                )
                .db()?;
            }
            self.load_scorer(tx, exp, name, None)
        })
    }

    pub(crate) fn sc_list(&self, scope: &ScorerScope) -> Result<Vec<ScorerVersion>> {
        let ids = match scope {
            ScorerScope::Experiment(id) => Some(vec![V::parse_experiment_id(id)?]),
            ScorerScope::Experiments(ids) => Some(V::parse_experiment_ids(ids)?),
            ScorerScope::AllActive => None,
        };
        let ids = ids.map(|ids| json_list(&ids)).transpose()?;
        self.read(|c| {
            if let ScorerScope::Experiment(id) = scope {
                self.active_experiment(c, id)?;
            }
            let filter = format!(
                "s.experiment_id IN (
                     SELECT experiment_id FROM experiments
                     WHERE lifecycle_stage = 'active' AND workspace = ?1
                       AND (?2 IS NULL OR experiment_id IN (SELECT value FROM json_each(?2))))
                 AND {LATEST}"
            );
            self.load_scorers(c, &filter, params![self.workspace, ids])
        })
    }

    pub(crate) fn sc_versions(
        &self,
        experiment_id: &str,
        name: &str,
    ) -> Result<Vec<ScorerVersion>> {
        self.read(|c| {
            let exp = self.active_experiment(c, experiment_id)?;
            let filter = "s.experiment_id = ?1 AND s.scorer_name = ?2";
            let found = self.load_scorers(c, filter, params![exp, name])?;
            if found.is_empty() {
                return Err(not_found(exp, name, None));
            }
            Ok(found)
        })
    }

    pub(crate) fn sc_get(
        &self,
        experiment_id: &str,
        name: &str,
        version: Option<i64>,
    ) -> Result<ScorerVersion> {
        self.read(|c| {
            let exp = self.active_experiment(c, experiment_id)?;
            self.load_scorer(c, exp, name, version)
        })
    }

    pub(crate) fn sc_delete(
        &self,
        experiment_id: &str,
        name: &str,
        version: Option<i64>,
    ) -> Result<()> {
        self.write(|tx| {
            let exp = self.active_experiment(tx, experiment_id)?;
            let id = self
                .scorer_id(tx, exp, name)?
                .ok_or_else(|| not_found(exp, name, None))?;
            let deleted = tx
                .execute(
                    "DELETE FROM scorer_versions
                     WHERE scorer_id = ?1 AND (?2 IS NULL OR scorer_version = ?2)",
                    params![id, version],
                )
                .map_err(|e| match e.sqlite_error_code() {
                    Some(rusqlite::ErrorCode::ConstraintViolation) => {
                        MlflowError::invalid(format!(
                            "Scorer '{name}' can't be deleted, because a guardrail of MLflow's AI \
                         Gateway uses it."
                        ))
                    }
                    _ => MlflowError::internal(format!("Database error: {e}")),
                })?;
            if deleted == 0 {
                return Err(not_found(exp, name, version));
            }
            if version.is_none() {
                // Tags and online settings go with the scorer (ON DELETE CASCADE).
                delete_bindings(tx, &id)?;
                tx.execute("DELETE FROM scorers WHERE scorer_id = ?1", [&id])
                    .db()?;
            } else if self.has_scorer_tags(tx)? {
                tx.execute(
                    "DELETE FROM scorer_tags WHERE scorer_id = ?1
                     AND NOT EXISTS (SELECT 1 FROM scorer_versions WHERE scorer_id = ?1)",
                    [&id],
                )
                .db()?;
            }
            Ok(())
        })
    }

    pub(crate) fn sc_update_tags(
        &self,
        experiment_id: &str,
        name: &str,
        tags: &BTreeMap<String, String>,
        delete_keys: &[String],
    ) -> Result<()> {
        V::validate_scorer_tags(tags, delete_keys)?;
        self.write(|tx| {
            let exp = self.active_experiment(tx, experiment_id)?;
            let id = self.load_scorer(tx, exp, name, None)?.scorer_id;
            if tags.is_empty() && delete_keys.is_empty() {
                return Ok(());
            }
            if !self.has_scorer_tags(tx)? {
                return Err(MlflowError::invalid(S::NO_SCORER_TAGS));
            }
            for (key, value) in tags {
                let value: String = value.chars().take(V::MAX_TAG_VAL_LENGTH).collect();
                tx.execute(
                    "INSERT OR REPLACE INTO scorer_tags (scorer_id, key, value)
                     VALUES (?1, ?2, ?3)",
                    params![id, key, value],
                )
                .db()?;
            }
            tx.execute(
                "DELETE FROM scorer_tags
                 WHERE scorer_id = ?1 AND key IN (SELECT value FROM json_each(?2))",
                params![id, json_list(delete_keys)?],
            )
            .db()?;
            Ok(())
        })
    }

    pub(crate) fn sc_online_configs(
        &self,
        scorer_ids: &[String],
    ) -> Result<Vec<OnlineScoringConfig>> {
        self.read(|c| {
            c.prepare_cached(
                "SELECT online_scoring_config_id, scorer_id, sample_rate, experiment_id,
                        filter_string
                 FROM online_scoring_configs
                 WHERE scorer_id IN (SELECT value FROM json_each(?1))",
            )
            .db()?
            .query_map([json_list(scorer_ids)?], |r| {
                Ok(OnlineScoringConfig {
                    online_scoring_config_id: r.get(0)?,
                    scorer_id: r.get(1)?,
                    sample_rate: r.get(2)?,
                    experiment_id: r.get::<_, i64>(3)?.to_string(),
                    filter_string: r.get(4)?,
                })
            })
            .db()?
            .collect::<rusqlite::Result<_>>()
            .db()
        })
    }

    pub(crate) fn sc_set_online(
        &self,
        experiment_id: &str,
        name: &str,
        sample_rate: f64,
        filter_string: Option<&str>,
    ) -> Result<OnlineScoringConfig> {
        if !(0.0..=1.0).contains(&sample_rate) {
            return Err(MlflowError::invalid(format!(
                "sample_rate must be between 0.0 and 1.0, got {}",
                S::python_float(sample_rate)
            )));
        }
        search::validate_trace_filter(filter_string.unwrap_or_default())?;
        self.write(|tx| {
            let exp = self.active_experiment(tx, experiment_id)?;
            let scorer_id = self
                .scorer_id(tx, exp, name)?
                .ok_or_else(|| not_found(exp, name, None))?;
            if sample_rate > 0.0 {
                let latest: Option<String> = tx
                    .query_row(
                        "SELECT serialized_scorer FROM scorer_versions WHERE scorer_id = ?1
                         ORDER BY scorer_version DESC LIMIT 1",
                        [&scorer_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .db()?;
                if let Some(text) = latest {
                    check_runs_online(name, &text)?;
                }
                return Err(MlflowError::not_implemented(format!(
                    "ru-flow can't run scorers by itself yet, so automatic evaluation can't be \
                     turned on. The settings of scorer '{name}' weren't changed."
                )));
            }
            let config = OnlineScoringConfig {
                online_scoring_config_id: new_id(),
                scorer_id,
                sample_rate,
                experiment_id: exp.to_string(),
                filter_string: filter_string.map(str::to_string),
            };
            tx.execute(
                "DELETE FROM online_scoring_configs WHERE scorer_id = ?1",
                [&config.scorer_id],
            )
            .db()?;
            tx.execute(
                "INSERT INTO online_scoring_configs (online_scoring_config_id, scorer_id,
                     sample_rate, experiment_id, filter_string)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    config.online_scoring_config_id,
                    config.scorer_id,
                    sample_rate,
                    exp,
                    filter_string
                ],
            )
            .db()?;
            Ok(config)
        })
    }
}

fn delete_bindings(c: &Connection, scorer_id: &str) -> Result<()> {
    c.execute(
        "DELETE FROM endpoint_bindings WHERE resource_type = 'scorer' AND resource_id = ?1",
        [scorer_id],
    )
    .db()?;
    Ok(())
}

/// What MLflow asks of a scorer that it runs by itself.
fn check_runs_online(name: &str, serialized_scorer: &str) -> Result<()> {
    let mut json = Json::parse(serialized_scorer)?;
    S::validate_scorer_options(&json, false).map_err(|e| {
        MlflowError::invalid(format!(
            "Scorer '{name}' cannot be used for automatic evaluation: {} Register a new version \
             of the scorer without these options.",
            e.message
        ))
    })?;
    let needs_expectations = json.uses_expectations();
    let model = json.model_mut()?.and_then(|m| m.as_str());
    if model.and_then(S::gateway_endpoint).is_none() {
        return Err(MlflowError::invalid(format!(
            "Scorer '{name}' does not use a gateway model. Automatic evaluation is only \
             supported for scorers that use gateway models."
        )));
    }
    if needs_expectations {
        return Err(MlflowError::invalid(format!(
            "Scorer '{name}' requires expectations, but scorers with expectations are not \
             currently supported for automatic evaluation."
        )));
    }
    Ok(())
}
