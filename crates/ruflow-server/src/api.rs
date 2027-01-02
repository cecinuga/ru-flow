// Contains material from MLflow 3.18.2, Copyright 2018 Databricks, Inc., licensed under Apache-2.0.
// Changed for ru-flow: see NOTICE at the root of the repository.

//! The MLflow REST API: one small function per endpoint.
//!
//! Each handler receives the normalized [`Req`] and returns the response JSON.
//! Handlers are plain synchronous functions (the store is synchronous); the
//! router runs them on tokio's blocking pool.

use crate::req::{missing, Req};
use crate::webhooks::Event;
use crate::AppState;
use ruflow_core::entities::*;
use ruflow_core::error::{MlflowError, Result};
use ruflow_core::store::*;
use serde_json::{json, Map, Value};

pub type Handler = fn(&AppState, &Req) -> Result<Value>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum M {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

/// `(method, path-under-/mlflow, handler)`. Paths use axum `{param}` syntax.
pub fn routes_v2() -> Vec<(M, &'static str, Handler)> {
    use M::*;
    vec![
        // experiments
        (Post, "/experiments/create", create_experiment),
        (Get, "/experiments/search", search_experiments),
        (Post, "/experiments/search", search_experiments),
        (Get, "/experiments/get", get_experiment),
        (Get, "/experiments/get-by-name", get_experiment_by_name),
        (Post, "/experiments/delete", delete_experiment),
        (Post, "/experiments/restore", restore_experiment),
        (Post, "/experiments/update", update_experiment),
        (Post, "/experiments/set-experiment-tag", set_experiment_tag),
        (
            Post,
            "/experiments/delete-experiment-tag",
            delete_experiment_tag,
        ),
        (Post, "/experiments/search-datasets", search_datasets),
        // runs
        (Post, "/runs/create", create_run),
        (Post, "/runs/update", update_run),
        (Post, "/runs/delete", delete_run),
        (Post, "/runs/restore", restore_run),
        (Post, "/runs/log-metric", log_metric),
        (Post, "/runs/log-parameter", log_param),
        (Post, "/runs/set-tag", set_tag),
        (Post, "/runs/delete-tag", delete_tag),
        (Get, "/runs/get", get_run),
        (Post, "/runs/search", search_runs),
        (Get, "/runs/search", search_runs),
        (Post, "/runs/log-batch", log_batch),
        (Post, "/runs/log-inputs", log_inputs),
        (Post, "/runs/outputs", log_outputs),
        (Post, "/runs/log-model", log_model),
        (Get, "/artifacts/list", list_artifacts),
        (Get, "/metrics/get-history", get_metric_history),
        (Get, "/metrics/get-history-bulk", get_metric_history_bulk),
        (
            Get,
            "/metrics/get-history-bulk-interval",
            get_metric_history_bulk_interval,
        ),
        // logged models
        (Post, "/logged-models", create_logged_model),
        (Post, "/logged-models/search", search_logged_models),
        (Get, "/logged-models/{model_id}", get_logged_model),
        (Patch, "/logged-models/{model_id}", finalize_logged_model),
        (Delete, "/logged-models/{model_id}", delete_logged_model),
        (
            Patch,
            "/logged-models/{model_id}/tags",
            set_logged_model_tags,
        ),
        (
            Delete,
            "/logged-models/{model_id}/tags/{tag_key}",
            delete_logged_model_tag,
        ),
        (
            Post,
            "/logged-models/{model_id}/params",
            log_logged_model_params,
        ),
        (
            Get,
            "/logged-models/{model_id}/artifacts/directories",
            list_logged_model_artifacts,
        ),
        // model registry
        (Post, "/registered-models/create", create_registered_model),
        (Post, "/registered-models/rename", rename_registered_model),
        (Patch, "/registered-models/update", update_registered_model),
        (Delete, "/registered-models/delete", delete_registered_model),
        (Get, "/registered-models/get", get_registered_model),
        (Get, "/registered-models/search", search_registered_models),
        (
            Post,
            "/registered-models/get-latest-versions",
            get_latest_versions,
        ),
        (
            Get,
            "/registered-models/get-latest-versions",
            get_latest_versions,
        ),
        (Post, "/registered-models/set-tag", set_registered_model_tag),
        (
            Delete,
            "/registered-models/delete-tag",
            delete_registered_model_tag,
        ),
        (Post, "/registered-models/alias", set_alias),
        (Delete, "/registered-models/alias", delete_alias),
        (Get, "/registered-models/alias", get_by_alias),
        (Post, "/model-versions/create", create_model_version),
        (Patch, "/model-versions/update", update_model_version),
        (Post, "/model-versions/transition-stage", transition_stage),
        (Delete, "/model-versions/delete", delete_model_version),
        (Get, "/model-versions/get", get_model_version),
        (Get, "/model-versions/search", search_model_versions),
        (Get, "/model-versions/get-download-uri", get_download_uri),
        (Post, "/model-versions/set-tag", set_model_version_tag),
        (
            Delete,
            "/model-versions/delete-tag",
            delete_model_version_tag,
        ),
        // webhooks
        (Post, "/webhooks", create_webhook),
        (Get, "/webhooks", list_webhooks),
        (Get, "/webhooks/{webhook_id}", get_webhook),
        (Patch, "/webhooks/{webhook_id}", update_webhook),
        (Delete, "/webhooks/{webhook_id}", delete_webhook),
        (Post, "/webhooks/{webhook_id}/test", test_webhook),
        // traces (v2 paths still used by some clients)
        (Patch, "/traces/{trace_id}/tags", set_trace_tag),
        (Delete, "/traces/{trace_id}/tags", delete_trace_tag),
        (Post, "/traces/link-to-run", link_traces_to_run),
    ]
}

/// Endpoints under `/api/3.0/mlflow`.
pub fn routes_v3() -> Vec<(M, &'static str, Handler)> {
    use M::*;
    vec![
        (Post, "/traces", start_trace_v3),
        (Post, "/traces/search", search_traces_v3),
        (Get, "/traces/get", get_trace_v3),
        (Get, "/traces/batchGet", batch_get_traces),
        (Get, "/traces/batchGetInfos", batch_get_trace_infos),
        (Post, "/traces/delete-traces", delete_traces),
        (Post, "/traces/link-to-run", link_traces_to_run),
        (Get, "/traces/{trace_id}", get_trace_info_v3),
        (Patch, "/traces/{trace_id}/tags", set_trace_tag),
        (Delete, "/traces/{trace_id}/tags", delete_trace_tag),
        (Get, "/server-info", server_info),
    ]
}

/// `GET /api/3.0/mlflow/server-info`: capabilities the Python client probes at startup.
/// We advertise only what ru-flow implements, so clients pick the plain proxy paths.
fn server_info(st: &AppState, _r: &Req) -> Result<Value> {
    Ok(json!({
        "store_type": "SqlStore",
        "workspaces_enabled": false,
        "trace_archival_enabled": false,
        "multipart_uploads_enabled": false,
        "multipart_downloads_enabled": false,
        "artifact_serving_enabled": st.artifacts_destination.is_some(),
        "presigned_upload_run_id_supported": false,
        "presigned_upload_model_id_supported": false,
        "model_artifact_presigned_downloads_supported": false,
        "features_enabled": {"gateway": false, "scheduled_issue_detection": false},
        "tracking_auth": "",
        "artifacts_presigned_only": false
    }))
}

fn page_json(key: &str, items: Value, next: Option<String>) -> Value {
    let mut m = Map::new();
    if items.as_array().is_some_and(|a| !a.is_empty()) {
        m.insert(key.into(), items);
    }
    if let Some(t) = next {
        m.insert("next_page_token".into(), Value::String(t));
    }
    Value::Object(m)
}

pub(crate) fn to(v: impl serde::Serialize) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

pub(crate) fn ok() -> Result<Value> {
    Ok(json!({}))
}

// ---------------------------------------------------------------------------
// experiments
// ---------------------------------------------------------------------------

fn create_experiment(st: &AppState, r: &Req) -> Result<Value> {
    let name = r.req_s("name")?;
    let tags: Vec<ExperimentTag> = r.vec("tags")?;
    let id = st
        .tracking
        .create_experiment(&name, r.s("artifact_location").as_deref(), &tags)?;
    Ok(json!({ "experiment_id": id }))
}

fn search_experiments(st: &AppState, r: &Req) -> Result<Value> {
    let req = SearchExperiments {
        view: ViewType::parse(r.s("view_type").as_deref()),
        max_results: r.usize("max_results")?,
        filter: r.s("filter").unwrap_or_default(),
        order_by: r.vec_s("order_by"),
        page_token: r.s("page_token"),
    };
    let p = st.tracking.search_experiments(&req)?;
    Ok(page_json("experiments", to(&p.items), p.next_page_token))
}

fn get_experiment(st: &AppState, r: &Req) -> Result<Value> {
    let e = st.tracking.get_experiment(&r.req_s("experiment_id")?)?;
    Ok(json!({ "experiment": e }))
}

fn get_experiment_by_name(st: &AppState, r: &Req) -> Result<Value> {
    let name = r.req_s("experiment_name")?;
    match st.tracking.get_experiment_by_name(&name)? {
        Some(e) => Ok(json!({ "experiment": e })),
        None => Err(MlflowError::not_found(format!(
            "Could not find experiment with name '{name}'"
        ))),
    }
}

fn delete_experiment(st: &AppState, r: &Req) -> Result<Value> {
    st.tracking.delete_experiment(&r.req_s("experiment_id")?)?;
    ok()
}

fn restore_experiment(st: &AppState, r: &Req) -> Result<Value> {
    st.tracking.restore_experiment(&r.req_s("experiment_id")?)?;
    ok()
}

fn update_experiment(st: &AppState, r: &Req) -> Result<Value> {
    let id = r.req_s("experiment_id")?;
    if let Some(n) = r.s("new_name").filter(|s| !s.is_empty()) {
        st.tracking.rename_experiment(&id, &n)?;
    }
    ok()
}

fn set_experiment_tag(st: &AppState, r: &Req) -> Result<Value> {
    let tag = KeyValue::new(r.req_s("key")?, r.s("value").unwrap_or_default());
    st.tracking
        .set_experiment_tag(&r.req_s("experiment_id")?, &tag)?;
    ok()
}

fn delete_experiment_tag(st: &AppState, r: &Req) -> Result<Value> {
    st.tracking
        .delete_experiment_tag(&r.req_s("experiment_id")?, &r.req_s("key")?)?;
    ok()
}

fn search_datasets(st: &AppState, r: &Req) -> Result<Value> {
    let s = st.tracking.search_datasets(&r.vec_s("experiment_ids"))?;
    Ok(page_json("dataset_summaries", to(&s), None))
}

// ---------------------------------------------------------------------------
// runs
// ---------------------------------------------------------------------------

fn create_run(st: &AppState, r: &Req) -> Result<Value> {
    let exp = r.s("experiment_id").unwrap_or_else(|| "0".into());
    let tags: Vec<RunTag> = r.vec("tags")?;
    let run = st.tracking.create_run(
        &exp,
        r.s("user_id").as_deref(),
        r.i64("start_time")?,
        &tags,
        r.s("run_name").as_deref(),
    )?;
    Ok(json!({ "run": run }))
}

fn update_run(st: &AppState, r: &Req) -> Result<Value> {
    let info = st.tracking.update_run_info(
        &r.run_id()?,
        r.s("status").as_deref(),
        r.i64("end_time")?,
        r.s("run_name").as_deref(),
    )?;
    Ok(json!({ "run_info": info }))
}

fn delete_run(st: &AppState, r: &Req) -> Result<Value> {
    st.tracking.delete_run(&r.run_id()?)?;
    ok()
}

fn restore_run(st: &AppState, r: &Req) -> Result<Value> {
    st.tracking.restore_run(&r.run_id()?)?;
    ok()
}

fn log_metric(st: &AppState, r: &Req) -> Result<Value> {
    let m = Metric {
        key: r.req_s("key")?,
        value: r.f64("value")?.ok_or_else(|| missing("value"))?,
        timestamp: r.i64("timestamp")?.ok_or_else(|| missing("timestamp"))?,
        step: r.i64("step")?.unwrap_or(0),
        model_id: r.s("model_id"),
        dataset_name: r.s("dataset_name"),
        dataset_digest: r.s("dataset_digest"),
        run_id: None,
    };
    st.tracking.log_metric(&r.run_id()?, &m)?;
    ok()
}

fn log_param(st: &AppState, r: &Req) -> Result<Value> {
    let p = KeyValue::new(
        r.req_s("key")?,
        r.s("value").ok_or_else(|| missing("value"))?,
    );
    st.tracking.log_param(&r.run_id()?, &p)?;
    ok()
}

fn set_tag(st: &AppState, r: &Req) -> Result<Value> {
    let t = KeyValue::new(r.req_s("key")?, r.s("value").unwrap_or_default());
    st.tracking.set_tag(&r.run_id()?, &t)?;
    ok()
}

fn delete_tag(st: &AppState, r: &Req) -> Result<Value> {
    st.tracking.delete_tag(&r.run_id()?, &r.req_s("key")?)?;
    ok()
}

fn get_run(st: &AppState, r: &Req) -> Result<Value> {
    let run = st.tracking.get_run(&r.run_id()?)?;
    Ok(json!({ "run": run }))
}

fn search_runs(st: &AppState, r: &Req) -> Result<Value> {
    let req = SearchRuns {
        experiment_ids: r.vec_s("experiment_ids"),
        filter: r.s("filter").unwrap_or_default(),
        view: ViewType::parse(r.s("run_view_type").as_deref()),
        max_results: r.usize("max_results")?,
        order_by: r.vec_s("order_by"),
        page_token: r.s("page_token"),
    };
    let p = st.tracking.search_runs(&req)?;
    Ok(page_json("runs", to(&p.items), p.next_page_token))
}

fn log_batch(st: &AppState, r: &Req) -> Result<Value> {
    let metrics: Vec<Metric> = r.vec("metrics")?;
    let params: Vec<Param> = r.vec("params")?;
    let tags: Vec<RunTag> = r.vec("tags")?;
    st.tracking
        .log_batch(&r.run_id()?, &metrics, &params, &tags)?;
    ok()
}

fn log_inputs(st: &AppState, r: &Req) -> Result<Value> {
    let ds: Vec<DatasetInput> = r.vec("datasets")?;
    let models: Vec<ModelInput> = r.vec("models")?;
    st.tracking.log_inputs(&r.run_id()?, &ds, &models)?;
    ok()
}

fn log_outputs(st: &AppState, r: &Req) -> Result<Value> {
    let models: Vec<ModelOutput> = r.vec("models")?;
    st.tracking.log_outputs(&r.run_id()?, &models)?;
    ok()
}

/// Legacy `log_model`: append the MLmodel JSON to the `mlflow.log-model.history` tag.
fn log_model(st: &AppState, r: &Req) -> Result<Value> {
    let run_id = r.run_id()?;
    let model_json = r.req_s("model_json")?;
    let model: Value = serde_json::from_str(&model_json)
        .map_err(|e| MlflowError::invalid(format!("Malformed model info. {e}")))?;
    let run = st.tracking.get_run(&run_id)?;
    let mut history: Vec<Value> = run
        .tag(ruflow_core::tags::LOGGED_MODELS)
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    history.push(model);
    let tag = KeyValue::new(
        ruflow_core::tags::LOGGED_MODELS,
        serde_json::to_string(&history)?,
    );
    st.tracking.set_tag(&run_id, &tag)?;
    ok()
}

fn list_artifacts(st: &AppState, r: &Req) -> Result<Value> {
    let run = st.tracking.get_run(&r.run_id()?)?;
    let root = run.info.artifact_uri.clone().unwrap_or_default();
    let path = r.s("path").filter(|p| !p.is_empty());
    let files = st.artifacts.list(&root, path.as_deref())?;
    let mut out = Map::new();
    out.insert("root_uri".into(), Value::String(root));
    if !files.is_empty() {
        out.insert("files".into(), to(&files));
    }
    Ok(Value::Object(out))
}

fn get_metric_history(st: &AppState, r: &Req) -> Result<Value> {
    let key = r.req_s("metric_key")?;
    let p = st.tracking.get_metric_history(
        &r.run_id()?,
        &key,
        r.usize("max_results")?,
        r.s("page_token").as_deref(),
    )?;
    Ok(page_json("metrics", to(&p.items), p.next_page_token))
}

fn get_metric_history_bulk(st: &AppState, r: &Req) -> Result<Value> {
    let key = r.req_s("metric_key")?;
    let ids = r.vec_s("run_id");
    if ids.is_empty() {
        return Err(missing("run_id"));
    }
    if ids.len() > 100 {
        return Err(MlflowError::invalid(
            "GetMetricHistoryBulk request cannot specify more than 100 run_ids.",
        ));
    }
    let mut out = Vec::new();
    for id in ids {
        let p = st.tracking.get_metric_history(&id, &key, None, None)?;
        out.extend(p.items.into_iter().map(|m| MetricWithRunId {
            key: m.key,
            value: m.value,
            timestamp: m.timestamp,
            step: m.step,
            run_id: id.clone(),
        }));
    }
    Ok(page_json("metrics", to(&out), None))
}

fn get_metric_history_bulk_interval(st: &AppState, r: &Req) -> Result<Value> {
    let ids = r.vec_s("run_ids");
    if ids.is_empty() {
        return Err(missing("run_ids"));
    }
    if ids.len() > 100 {
        return Err(MlflowError::invalid(format!(
            "GetMetricHistoryBulkInterval request must specify at most 100 run_ids. Received {} run_ids.",
            ids.len()
        )));
    }
    let max = r.usize("max_results")?;
    if let Some(m) = max {
        if !(1..=2500).contains(&m) {
            return Err(MlflowError::invalid(
                "max_results must be between 1 and 2500.",
            ));
        }
    }
    let out = st.tracking.get_metric_history_bulk_interval(
        &ids,
        &r.req_s("metric_key")?,
        r.i64("start_step")?,
        r.i64("end_step")?,
        max,
    )?;
    Ok(page_json("metrics", to(&out), None))
}

// ---------------------------------------------------------------------------
// logged models
// ---------------------------------------------------------------------------

fn create_logged_model(st: &AppState, r: &Req) -> Result<Value> {
    let req = CreateLoggedModel {
        experiment_id: r.req_s("experiment_id")?,
        name: r.s("name"),
        model_type: r.s("model_type"),
        source_run_id: r.s("source_run_id"),
        params: r.vec("params")?,
        tags: r.vec("tags")?,
    };
    Ok(json!({ "model": st.tracking.create_logged_model(&req)? }))
}

fn search_logged_models(st: &AppState, r: &Req) -> Result<Value> {
    #[derive(serde::Deserialize)]
    struct Ds {
        dataset_name: String,
        dataset_digest: Option<String>,
    }
    #[derive(serde::Deserialize)]
    struct Ob {
        field_name: String,
        #[serde(default = "yes")]
        ascending: bool,
        dataset_name: Option<String>,
        dataset_digest: Option<String>,
    }
    fn yes() -> bool {
        true
    }
    let ds: Vec<Ds> = r.vec("datasets")?;
    let ob: Vec<Ob> = r.vec("order_by")?;
    let req = SearchLoggedModels {
        experiment_ids: r.vec_s("experiment_ids"),
        filter: r.s("filter").unwrap_or_default(),
        datasets: ds
            .into_iter()
            .map(|d| (d.dataset_name, d.dataset_digest))
            .collect(),
        max_results: r.usize("max_results")?,
        order_by: ob
            .into_iter()
            .map(|o| LoggedModelOrderBy {
                field_name: o.field_name,
                ascending: o.ascending,
                dataset_name: o.dataset_name,
                dataset_digest: o.dataset_digest,
            })
            .collect(),
        page_token: r.s("page_token"),
    };
    let p = st.tracking.search_logged_models(&req)?;
    Ok(page_json("models", to(&p.items), p.next_page_token))
}

fn get_logged_model(st: &AppState, r: &Req) -> Result<Value> {
    Ok(json!({ "model": st.tracking.get_logged_model(&r.req_s("model_id")?)? }))
}

fn finalize_logged_model(st: &AppState, r: &Req) -> Result<Value> {
    let status = LoggedModelStatus::parse(&r.req_s("status")?);
    Ok(json!({ "model": st.tracking.finalize_logged_model(&r.req_s("model_id")?, status)? }))
}

fn delete_logged_model(st: &AppState, r: &Req) -> Result<Value> {
    st.tracking.delete_logged_model(&r.req_s("model_id")?)?;
    ok()
}

fn set_logged_model_tags(st: &AppState, r: &Req) -> Result<Value> {
    let tags: Vec<LoggedModelTag> = r.vec("tags")?;
    Ok(json!({ "model": st.tracking.set_logged_model_tags(&r.req_s("model_id")?, &tags)? }))
}

fn delete_logged_model_tag(st: &AppState, r: &Req) -> Result<Value> {
    st.tracking
        .delete_logged_model_tag(&r.req_s("model_id")?, &r.req_s("tag_key")?)?;
    ok()
}

fn log_logged_model_params(st: &AppState, r: &Req) -> Result<Value> {
    let params: Vec<LoggedModelParameter> = r.vec("params")?;
    st.tracking
        .log_logged_model_params(&r.req_s("model_id")?, &params)?;
    ok()
}

fn list_logged_model_artifacts(st: &AppState, r: &Req) -> Result<Value> {
    let m = st.tracking.get_logged_model(&r.req_s("model_id")?)?;
    let path = r.s("artifact_directory_path").filter(|p| !p.is_empty());
    let files = st.artifacts.list(&m.info.artifact_uri, path.as_deref())?;
    let mut out = Map::new();
    out.insert("root_uri".into(), Value::String(m.info.artifact_uri));
    if !files.is_empty() {
        out.insert("files".into(), to(&files));
    }
    Ok(Value::Object(out))
}

// ---------------------------------------------------------------------------
// registry
// ---------------------------------------------------------------------------

fn create_registered_model(st: &AppState, r: &Req) -> Result<Value> {
    let tags: Vec<RegisteredModelTag> = r.vec("tags")?;
    let rm = st.registry.create_registered_model(
        &r.req_s("name")?,
        &tags,
        r.s("description").as_deref(),
    )?;
    st.emit(if rm.is_prompt() { Event::PromptCreated } else { Event::RegisteredModelCreated }, json!({
        "name": rm.name, "tags": rm.tags.iter().map(|t| (t.key.clone(), Value::String(t.value.clone()))).collect::<Map<_,_>>(),
        "description": rm.description,
    }));
    Ok(json!({ "registered_model": rm }))
}

fn rename_registered_model(st: &AppState, r: &Req) -> Result<Value> {
    let rm = st
        .registry
        .rename_registered_model(&r.req_s("name")?, &r.req_s("new_name")?)?;
    Ok(json!({ "registered_model": rm }))
}

fn update_registered_model(st: &AppState, r: &Req) -> Result<Value> {
    let rm = st
        .registry
        .update_registered_model(&r.req_s("name")?, r.s("description").as_deref())?;
    Ok(json!({ "registered_model": rm }))
}

fn delete_registered_model(st: &AppState, r: &Req) -> Result<Value> {
    st.registry.delete_registered_model(&r.req_s("name")?)?;
    ok()
}

fn get_registered_model(st: &AppState, r: &Req) -> Result<Value> {
    Ok(json!({ "registered_model": st.registry.get_registered_model(&r.req_s("name")?)? }))
}

fn search_registered_models(st: &AppState, r: &Req) -> Result<Value> {
    let req = SearchRegistry {
        filter: r.s("filter").unwrap_or_default(),
        max_results: r.usize("max_results")?,
        order_by: r.vec_s("order_by"),
        page_token: r.s("page_token"),
    };
    let p = st.registry.search_registered_models(&req)?;
    Ok(page_json(
        "registered_models",
        to(&p.items),
        p.next_page_token,
    ))
}

fn get_latest_versions(st: &AppState, r: &Req) -> Result<Value> {
    let v = st
        .registry
        .get_latest_versions(&r.req_s("name")?, &r.vec_s("stages"))?;
    Ok(page_json("model_versions", to(&v), None))
}

fn set_registered_model_tag(st: &AppState, r: &Req) -> Result<Value> {
    let tag = KeyValue::new(r.req_s("key")?, r.s("value").unwrap_or_default());
    st.registry
        .set_registered_model_tag(&r.req_s("name")?, &tag)?;
    ok()
}

fn delete_registered_model_tag(st: &AppState, r: &Req) -> Result<Value> {
    st.registry
        .delete_registered_model_tag(&r.req_s("name")?, &r.req_s("key")?)?;
    ok()
}

fn set_alias(st: &AppState, r: &Req) -> Result<Value> {
    let (name, alias, version) = (r.req_s("name")?, r.req_s("alias")?, r.req_s("version")?);
    st.registry
        .set_registered_model_alias(&name, &alias, &version)?;
    st.emit(
        Event::ModelVersionAliasCreated,
        json!({ "name": name, "alias": alias, "version": version }),
    );
    ok()
}

fn delete_alias(st: &AppState, r: &Req) -> Result<Value> {
    let (name, alias) = (r.req_s("name")?, r.req_s("alias")?);
    st.registry.delete_registered_model_alias(&name, &alias)?;
    st.emit(
        Event::ModelVersionAliasDeleted,
        json!({ "name": name, "alias": alias }),
    );
    ok()
}

fn get_by_alias(st: &AppState, r: &Req) -> Result<Value> {
    Ok(
        json!({ "model_version": st.registry.get_model_version_by_alias(&r.req_s("name")?, &r.req_s("alias")?)? }),
    )
}

fn create_model_version(st: &AppState, r: &Req) -> Result<Value> {
    let req = CreateModelVersion {
        name: r.req_s("name")?,
        source: r.req_s("source")?,
        run_id: r.s("run_id"),
        tags: r.vec("tags")?,
        run_link: r.s("run_link"),
        description: r.s("description"),
        model_id: r.s("model_id"),
    };
    let mv = st.registry.create_model_version(&req)?;
    st.emit(Event::ModelVersionCreated, json!({
        "name": mv.name, "version": mv.version, "source": mv.source, "run_id": mv.run_id,
        "tags": mv.tags.iter().map(|t| (t.key.clone(), Value::String(t.value.clone()))).collect::<Map<_,_>>(),
        "description": mv.description,
    }));
    Ok(json!({ "model_version": mv }))
}

fn update_model_version(st: &AppState, r: &Req) -> Result<Value> {
    let mv = st.registry.update_model_version(
        &r.req_s("name")?,
        &r.req_s("version")?,
        r.s("description").as_deref(),
    )?;
    Ok(json!({ "model_version": mv }))
}

fn transition_stage(st: &AppState, r: &Req) -> Result<Value> {
    let mv = st.registry.transition_model_version_stage(
        &r.req_s("name")?,
        &r.req_s("version")?,
        &r.req_s("stage")?,
        r.bool("archive_existing_versions").unwrap_or(false),
    )?;
    Ok(json!({ "model_version": mv }))
}

fn delete_model_version(st: &AppState, r: &Req) -> Result<Value> {
    st.registry
        .delete_model_version(&r.req_s("name")?, &r.req_s("version")?)?;
    ok()
}

fn get_model_version(st: &AppState, r: &Req) -> Result<Value> {
    Ok(
        json!({ "model_version": st.registry.get_model_version(&r.req_s("name")?, &r.req_s("version")?)? }),
    )
}

fn search_model_versions(st: &AppState, r: &Req) -> Result<Value> {
    let req = SearchRegistry {
        filter: r.s("filter").unwrap_or_default(),
        max_results: r.usize("max_results")?,
        order_by: r.vec_s("order_by"),
        page_token: r.s("page_token"),
    };
    let p = st.registry.search_model_versions(&req)?;
    Ok(page_json("model_versions", to(&p.items), p.next_page_token))
}

fn get_download_uri(st: &AppState, r: &Req) -> Result<Value> {
    Ok(
        json!({ "artifact_uri": st.registry.get_model_version_download_uri(&r.req_s("name")?, &r.req_s("version")?)? }),
    )
}

fn set_model_version_tag(st: &AppState, r: &Req) -> Result<Value> {
    let (name, version) = (r.req_s("name")?, r.req_s("version")?);
    let tag = KeyValue::new(r.req_s("key")?, r.s("value").unwrap_or_default());
    st.registry.set_model_version_tag(&name, &version, &tag)?;
    st.emit(
        Event::ModelVersionTagSet,
        json!({ "name": name, "version": version, "key": tag.key, "value": tag.value }),
    );
    ok()
}

fn delete_model_version_tag(st: &AppState, r: &Req) -> Result<Value> {
    let (name, version, key) = (r.req_s("name")?, r.req_s("version")?, r.req_s("key")?);
    st.registry
        .delete_model_version_tag(&name, &version, &key)?;
    st.emit(
        Event::ModelVersionTagDeleted,
        json!({ "name": name, "version": version, "key": key }),
    );
    ok()
}

// ---------------------------------------------------------------------------
// webhooks
// ---------------------------------------------------------------------------

fn webhook_from_req(r: &Req, id: String) -> Result<Webhook> {
    Ok(Webhook {
        webhook_id: id,
        name: r.s("name").unwrap_or_default(),
        description: r.s("description"),
        url: r.s("url").unwrap_or_default(),
        events: r.vec("events")?,
        status: r.s("status").unwrap_or_default(),
        secret: r.s("secret").filter(|s| !s.is_empty()),
        ..Default::default()
    })
}

fn create_webhook(st: &AppState, r: &Req) -> Result<Value> {
    let w = webhook_from_req(r, String::new())?;
    Ok(json!({ "webhook": st.registry.create_webhook(&w)? }))
}

fn list_webhooks(st: &AppState, r: &Req) -> Result<Value> {
    let p = st
        .registry
        .list_webhooks(r.usize("max_results")?, r.s("page_token").as_deref())?;
    Ok(page_json("webhooks", to(&p.items), p.next_page_token))
}

fn get_webhook(st: &AppState, r: &Req) -> Result<Value> {
    Ok(json!({ "webhook": st.registry.get_webhook(&r.req_s("webhook_id")?)? }))
}

fn update_webhook(st: &AppState, r: &Req) -> Result<Value> {
    let w = webhook_from_req(r, r.req_s("webhook_id")?)?;
    Ok(json!({ "webhook": st.registry.update_webhook(&w)? }))
}

fn delete_webhook(st: &AppState, r: &Req) -> Result<Value> {
    st.registry.delete_webhook(&r.req_s("webhook_id")?)?;
    ok()
}

fn test_webhook(st: &AppState, r: &Req) -> Result<Value> {
    let w = st.registry.get_webhook(&r.req_s("webhook_id")?)?;
    let ev = w.events.first().cloned().unwrap_or(WebhookEvent {
        entity: "registered_model".into(),
        action: "created".into(),
    });
    let res = crate::webhooks::deliver(
        &w,
        &ev.entity,
        &ev.action,
        json!({"name": "example_model", "test": true}),
    );
    Ok(json!({ "result": res }))
}

// ---------------------------------------------------------------------------
// traces
// ---------------------------------------------------------------------------

fn start_trace_v3(st: &AppState, r: &Req) -> Result<Value> {
    #[derive(serde::Deserialize)]
    struct T {
        trace_info: TraceInfo,
    }
    let t: T = r.get("trace")?.ok_or_else(|| missing("trace"))?;
    let info = st.tracking.start_trace(&t.trace_info)?;
    Ok(json!({ "trace": { "trace_info": info } }))
}

fn get_trace_info_v3(st: &AppState, r: &Req) -> Result<Value> {
    Ok(json!({ "trace": { "trace_info": st.tracking.get_trace_info(&r.req_s("trace_id")?)? } }))
}

fn search_traces_v3(st: &AppState, r: &Req) -> Result<Value> {
    let mut exp_ids = Vec::new();
    for loc in r.vec::<TraceLocation>("locations")? {
        if let Some(id) = loc.experiment_id() {
            exp_ids.push(id.to_string());
        }
    }
    exp_ids.extend(r.vec_s("experiment_ids"));
    let req = SearchTraces {
        experiment_ids: exp_ids,
        filter: r.s("filter").unwrap_or_default(),
        max_results: r.usize("max_results")?,
        order_by: r.vec_s("order_by"),
        page_token: r.s("page_token"),
    };
    let p = st.tracking.search_traces(&req)?;
    Ok(page_json("traces", to(&p.items), p.next_page_token))
}

/// Convert a stored MLflow span (`content` JSON) into OTLP-proto JSON for `Trace.spans`.
pub fn span_to_otel_json(s: &SpanRecord) -> Value {
    let mut v: Value = serde_json::from_str(&s.content).unwrap_or_else(|_| json!({}));
    if let Some(Value::Object(attrs)) = v.get("attributes").cloned() {
        let list: Vec<Value> = attrs
            .into_iter()
            .map(|(k, val)| {
                let sv = match val {
                    Value::String(s) => s,
                    other => other.to_string(),
                };
                json!({ "key": k, "value": { "string_value": sv } })
            })
            .collect();
        v["attributes"] = Value::Array(list);
    }
    v
}

fn trace_json(t: &Trace) -> Value {
    json!({ "trace_info": t.trace_info, "spans": t.spans.iter().map(span_to_otel_json).collect::<Vec<_>>() })
}

fn get_trace_v3(st: &AppState, r: &Req) -> Result<Value> {
    let t = st.tracking.get_trace(&r.req_s("trace_id")?)?;
    Ok(json!({ "trace": trace_json(&t) }))
}

fn batch_get_traces(st: &AppState, r: &Req) -> Result<Value> {
    let mut out = Vec::new();
    for id in r.vec_s("trace_ids") {
        if let Ok(t) = st.tracking.get_trace(&id) {
            out.push(trace_json(&t));
        }
    }
    Ok(page_json("traces", Value::Array(out), None))
}

fn batch_get_trace_infos(st: &AppState, r: &Req) -> Result<Value> {
    let mut out = Vec::new();
    for id in r.vec_s("trace_ids") {
        if let Ok(t) = st.tracking.get_trace_info(&id) {
            out.push(to(&t));
        }
    }
    Ok(page_json("trace_infos", Value::Array(out), None))
}

fn delete_traces(st: &AppState, r: &Req) -> Result<Value> {
    let mut ids = r.vec_s("trace_ids");
    ids.extend(r.vec_s("request_ids"));
    let n = st.tracking.delete_traces(
        &r.req_s("experiment_id")?,
        r.i64("max_timestamp_millis")?,
        r.usize("max_traces")?,
        &ids,
    )?;
    Ok(json!({ "traces_deleted": n }))
}

fn set_trace_tag(st: &AppState, r: &Req) -> Result<Value> {
    let id = r
        .s("trace_id")
        .or_else(|| r.s("request_id"))
        .ok_or_else(|| missing("trace_id"))?;
    st.tracking
        .set_trace_tag(&id, &r.req_s("key")?, &r.s("value").unwrap_or_default())?;
    ok()
}

fn delete_trace_tag(st: &AppState, r: &Req) -> Result<Value> {
    let id = r
        .s("trace_id")
        .or_else(|| r.s("request_id"))
        .ok_or_else(|| missing("trace_id"))?;
    st.tracking.delete_trace_tag(&id, &r.req_s("key")?)?;
    ok()
}

fn link_traces_to_run(st: &AppState, r: &Req) -> Result<Value> {
    st.tracking
        .link_traces_to_run(&r.vec_s("trace_ids"), &r.run_id()?)?;
    ok()
}
