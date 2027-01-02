// Contains material from MLflow 3.19.0, Copyright 2018 Databricks, Inc., licensed under Apache-2.0.
// Changed for ru-flow: see NOTICE at the root of the repository.

//! Scorers (judges): `/api/3.0/mlflow/scorers/*`. MLflow checks the types of these parameters
//! more strictly than those of older calls, so they have their own way to read a request.

use crate::api::{ok, to, Handler, M};
use crate::req::{missing, query_to_json, Req};
use crate::AppState;
use ruflow_core::error::{MlflowError, Result};
use ruflow_core::scorers::{validate_scorer_payload, Json};
use ruflow_core::ScorerScope;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

pub fn routes() -> Vec<(M, &'static str, Handler)> {
    use M::*;
    vec![
        (Post, "/scorers/register", register),
        (Get, "/scorers/list", list),
        (Get, "/scorers/versions", versions),
        (Get, "/scorers/get", get),
        (Delete, "/scorers/delete", delete),
        (Post, "/scorers/update-tags", update_tags),
        (Get, "/scorers/online-configs", online_configs),
        (Put, "/scorers/online-config", set_online_config),
    ]
}

pub fn read_request(
    query: Option<&str>,
    body: &[u8],
    path: HashMap<String, String>,
) -> Result<Req> {
    let mut req =
        Req::new(None, body, path).map_err(|_| MlflowError::invalid("Expected a JSON object."))?;
    for (k, v) in query_to_json(query.unwrap_or_default()) {
        let is_list = ["experiment_ids", "scorer_ids"].contains(&k.as_str());
        let v = match v {
            Value::String(_) if is_list => Value::Array(vec![v]),
            Value::Array(mut all) if !is_list => all.swap_remove(0),
            v => v,
        };
        req.body.entry(k).or_insert(v);
    }
    Ok(req)
}

fn python_type(v: &Value) -> &'static str {
    serde_json::from_value(v.clone()).map_or("object", |j: Json| j.type_name())
}

fn wrong_type(k: &str, v: &Value) -> MlflowError {
    MlflowError::invalid(format!(
        "Invalid value {v} for parameter '{k}' supplied:  Hint: Value was of type '{}'. See the API docs for more \
         information about request parameters.",
        python_type(v)
    ))
}

fn text<'a>(r: &'a Req, k: &str) -> Result<Option<&'a str>> {
    match r.body.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s).filter(|s| !s.is_empty()).map(String::as_str)),
        Some(v) => Err(wrong_type(k, v)),
    }
}

fn required<'a>(r: &'a Req, k: &str) -> Result<&'a str> {
    text(r, k)?.ok_or_else(|| missing(k))
}

fn texts(r: &Req, k: &str) -> Result<Option<Vec<String>>> {
    let Some(v) = r.body.get(k) else {
        return Ok(None);
    };
    serde_json::from_value(v.clone())
        .map(Some)
        .map_err(|_| wrong_type(k, v))
}

fn version(r: &Req) -> Result<Option<i64>> {
    let number = match r.body.get("version") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(s)) => s.parse().ok(),
        Some(v) => v.as_i64(),
    };
    number
        .map(Some)
        .ok_or_else(|| wrong_type("version", &r.body["version"]))
}

fn register(st: &AppState, r: &Req) -> Result<Value> {
    let (experiment_id, name) = (required(r, "experiment_id")?, required(r, "name")?);
    let serialized_scorer = required(r, "serialized_scorer")?;
    let allow_custom_code = std::env::var("MLFLOW_SERVER_ENABLE_CUSTOM_SCORERS")
        .is_ok_and(|v| matches!(v.to_ascii_lowercase().as_str(), "true" | "1"));
    validate_scorer_payload(serialized_scorer, allow_custom_code)?;
    let s = st
        .tracking
        .register_scorer(experiment_id, name, serialized_scorer)?;
    Ok(json!({
        "version": s.scorer_version,
        "scorer_id": s.scorer_id,
        "experiment_id": s.experiment_id,
        "name": s.scorer_name,
        "serialized_scorer": s.serialized_scorer,
        "creation_time": s.creation_time,
    }))
}

fn list(st: &AppState, r: &Req) -> Result<Value> {
    let scope =
        match (text(r, "experiment_id")?, texts(r, "experiment_ids")?) {
            (Some(_), Some(_)) => return Err(MlflowError::invalid(
                "Cannot specify both 'experiment_id' and 'experiment_ids'. Use 'experiment_ids' \
                 to scope the query to multiple experiments, or 'experiment_id' to scope it to a \
                 single experiment.",
            )),
            (Some(id), None) => ScorerScope::Experiment(id.to_string()),
            (None, Some(ids)) => ScorerScope::Experiments(ids),
            (None, None) => ScorerScope::AllActive,
        };
    let scorers = st.tracking.list_scorers(&scope)?;
    if scorers.is_empty() {
        return ok();
    }
    Ok(json!({ "scorers": to(scorers) }))
}

fn versions(st: &AppState, r: &Req) -> Result<Value> {
    let scorers = st
        .tracking
        .list_scorer_versions(required(r, "experiment_id")?, required(r, "name")?)?;
    Ok(json!({ "scorers": to(scorers) }))
}

fn get(st: &AppState, r: &Req) -> Result<Value> {
    let (experiment_id, name) = (required(r, "experiment_id")?, required(r, "name")?);
    let scorer = st.tracking.get_scorer(experiment_id, name, version(r)?)?;
    Ok(json!({ "scorer": to(scorer) }))
}

fn delete(st: &AppState, r: &Req) -> Result<Value> {
    let (experiment_id, name) = (required(r, "experiment_id")?, required(r, "name")?);
    st.tracking
        .delete_scorer(experiment_id, name, version(r)?)?;
    ok()
}

fn update_tags(st: &AppState, r: &Req) -> Result<Value> {
    let (experiment_id, name) = (required(r, "experiment_id")?, required(r, "name")?);
    let tags = match r.body.get("tags") {
        None => None,
        Some(Value::Object(tags)) => Some(tags),
        Some(v) => return Err(wrong_type("tags", v)),
    };
    let delete_keys = texts(r, "delete_keys")?.unwrap_or_default();
    let tags: BTreeMap<String, String> = tags
        .into_iter()
        .flatten()
        .map(|(k, v)| match v {
            Value::String(s) => Ok((k.clone(), s.clone())),
            _ => Err(MlflowError::invalid("Scorer tag values must be strings.")),
        })
        .collect::<Result<_>>()?;
    st.tracking
        .update_scorer_tags(experiment_id, name, &tags, &delete_keys)?;
    ok()
}

fn online_configs(st: &AppState, r: &Req) -> Result<Value> {
    let ids = texts(r, "scorer_ids")?.ok_or_else(|| missing("scorer_ids"))?;
    Ok(json!({ "configs": to(st.tracking.get_online_scoring_configs(&ids)?) }))
}

fn set_online_config(st: &AppState, r: &Req) -> Result<Value> {
    let (experiment_id, name) = (required(r, "experiment_id")?, required(r, "name")?);
    let sample_rate = match r.body.get("sample_rate") {
        None | Some(Value::Null) => return Err(missing("sample_rate")),
        Some(Value::String(s)) if s.is_empty() => return Err(missing("sample_rate")),
        Some(Value::String(s)) => s.trim().parse().ok(),
        Some(v) => v.as_f64(),
    }
    .ok_or_else(|| {
        MlflowError::invalid(format!(
            "sample_rate must be a number, got {}",
            r.body["sample_rate"]
        ))
    })?;
    let filter_string = match r.body.get("filter_string") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(v) => {
            return Err(MlflowError::invalid(format!(
                "Invalid value {v} for parameter 'filter_string' supplied: Value was of type '{}'. \
                 Expected type 'str' or None.",
                python_type(v)
            )));
        }
    };
    let config =
        st.tracking
            .set_online_scoring_config(experiment_id, name, sample_rate, filter_string)?;
    Ok(json!({ "config": to(config) }))
}
