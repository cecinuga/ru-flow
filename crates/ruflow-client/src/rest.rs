//! `RestStore`: the store traits implemented over MLflow's REST API.
//!
//! Works against ru-flow's server *and* the original Python `mlflow server`
//! (same wire protocol). Auth follows MLflow's env vars:
//! `MLFLOW_TRACKING_TOKEN` (bearer) or `MLFLOW_TRACKING_USERNAME`/`PASSWORD` (basic).

use base64::Engine;
use ruflow_core::entities::*;
use ruflow_core::error::{ErrorCode, MlflowError, Result};
use ruflow_core::scorers::validate_scorer_name;
use ruflow_core::store::*;
use ruflow_core::validation::{parse_experiment_id, parse_experiment_ids};
use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// Ids go into the URL, and servers limit its length.
const IDS_PER_REQUEST: usize = 500;

/// A tracking server, reached over HTTP. Most programs use it through
/// [`MlflowClient`](crate::MlflowClient).
#[derive(Clone)]
pub struct RestStore {
    base: String,
    agent: ureq::Agent,
    auth: Option<String>,
}

fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Percent-encode a path but keep `/` separators.
pub fn enc_path(p: &str) -> String {
    p.split('/').map(enc).collect::<Vec<_>>().join("/")
}

fn to_query(body: &Value) -> String {
    let mut parts = Vec::new();
    if let Value::Object(m) = body {
        for (k, v) in m {
            let mut push = |v: &Value| match v {
                Value::Null => {}
                Value::String(s) => parts.push(format!("{}={}", enc(k), enc(s))),
                other => parts.push(format!("{}={}", enc(k), enc(&other.to_string()))),
            };
            match v {
                Value::Array(a) => a.iter().for_each(&mut push),
                v => push(v),
            }
        }
    }
    parts.join("&")
}

fn strip_nulls(v: Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.into_iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k, strip_nulls(v)))
                .collect(),
        ),
        other => other,
    }
}

fn field<T: DeserializeOwned + Default>(v: &Value, k: &str) -> Result<T> {
    match v.get(k) {
        None | Some(Value::Null) => Ok(T::default()),
        Some(x) => serde_json::from_value(x.clone())
            .map_err(|e| MlflowError::internal(format!("bad '{k}' in response: {e}"))),
    }
}

fn req_field<T: DeserializeOwned>(v: &Value, k: &str) -> Result<T> {
    match v.get(k) {
        None | Some(Value::Null) => {
            Err(MlflowError::internal(format!("response is missing '{k}'")))
        }
        Some(x) => serde_json::from_value(x.clone())
            .map_err(|e| MlflowError::internal(format!("bad '{k}' in response: {e}"))),
    }
}

/// Pick the proxy for `base` from HTTP(S)_PROXY / ALL_PROXY, honouring NO_PROXY
/// (like Python `requests`, which is what the mlflow client uses). Loopback
/// hosts never go through a proxy.
fn env_proxy(base: &str) -> Option<ureq::Proxy> {
    let (scheme, rest) = base.split_once("://")?;
    let authority = rest.split('/').next()?.rsplit('@').next()?;
    let host = if let Some(v6) = authority.strip_prefix('[') {
        v6.split(']').next()?
    } else {
        authority.split(':').next()?
    }
    .to_ascii_lowercase();
    if no_proxy_matches(
        &host,
        &env_any(&["NO_PROXY", "no_proxy"]).unwrap_or_default(),
    ) {
        return None;
    }
    let keys: &[&str] = if scheme.eq_ignore_ascii_case("https") {
        &["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
    } else {
        &["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"]
    };
    ureq::Proxy::new(env_any(keys)?).ok()
}

fn env_any(keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
}

fn no_proxy_matches(host: &str, no_proxy: &str) -> bool {
    if host == "localhost" || host == "::1" || host.starts_with("127.") {
        return true;
    }
    no_proxy.split(',').map(str::trim).any(|p| {
        let p = p
            .trim_start_matches("*.")
            .trim_start_matches('.')
            .to_ascii_lowercase();
        p == "*" || (!p.is_empty() && (host == p || host.ends_with(&format!(".{p}"))))
    })
}

fn next_token(v: &Value) -> Option<String> {
    v.get("next_page_token")
        .and_then(|t| t.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from)
}

impl RestStore {
    /// Connect to the server at `base`, such as `http://127.0.0.1:5000`. Reads the login and the
    /// proxy from the environment, but sends nothing yet.
    pub fn new(base: &str) -> Self {
        let auth = if let Ok(t) = std::env::var("MLFLOW_TRACKING_TOKEN") {
            Some(format!("Bearer {t}"))
        } else if let (Ok(u), Ok(p)) = (
            std::env::var("MLFLOW_TRACKING_USERNAME"),
            std::env::var("MLFLOW_TRACKING_PASSWORD"),
        ) {
            Some(format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(format!("{u}:{p}"))
            ))
        } else {
            None
        };
        let mut builder = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout(Duration::from_secs(120));
        if let Some(proxy) = env_proxy(base) {
            builder = builder.proxy(proxy);
        }
        let agent = builder.build();
        RestStore {
            base: base.trim_end_matches('/').to_string(),
            agent,
            auth,
        }
    }

    /// The address of the server, without a `/` at the end.
    pub fn base_url(&self) -> &str {
        &self.base
    }

    fn request(&self, method: &str, url: &str) -> ureq::Request {
        let mut r = self
            .agent
            .request(method, url)
            .set("User-Agent", concat!("ruflow/", env!("CARGO_PKG_VERSION")));
        if let Some(a) = &self.auth {
            r = r.set("Authorization", a);
        }
        r
    }

    fn handle(res: std::result::Result<ureq::Response, ureq::Error>) -> Result<ureq::Response> {
        match res {
            Ok(r) => Ok(r),
            Err(ureq::Error::Status(code, resp)) => {
                let text = resp.into_string().unwrap_or_default();
                let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                let ec = v
                    .get("error_code")
                    .and_then(|c| c.as_str())
                    .map(ErrorCode::parse)
                    .unwrap_or(match code {
                        // MLflow explains what it doesn't find, so the address is unknown.
                        404 => ErrorCode::EndpointNotFound,
                        400 => ErrorCode::InvalidParameterValue,
                        401 => ErrorCode::Unauthenticated,
                        403 => ErrorCode::PermissionDenied,
                        _ => ErrorCode::InternalError,
                    });
                let msg = v
                    .get("message")
                    .and_then(|m| m.as_str())
                    .map(String::from)
                    .unwrap_or(text);
                Err(MlflowError::new(ec, msg))
            }
            Err(e) => Err(MlflowError::new(
                ErrorCode::TemporarilyUnavailable,
                format!("Request failed: {e}"),
            )),
        }
    }

    /// Call `/api/<ver>/mlflow<path>`; GET/DELETE-without-body send the body as query args.
    pub fn call(&self, method: &str, path: &str, body: Value) -> Result<Value> {
        self.call_v("2.0", method, path, body)
    }

    /// [`call`](Self::call) for another version of the API, such as `3.0`.
    pub fn call_v(&self, ver: &str, method: &str, path: &str, body: Value) -> Result<Value> {
        let body = strip_nulls(body);
        let url = format!("{}/api/{ver}/mlflow{path}", self.base);
        let res = if method == "GET" {
            let q = to_query(&body);
            let url = if q.is_empty() {
                url
            } else {
                format!("{url}?{q}")
            };
            self.request("GET", &url).call()
        } else {
            self.request(method, &url).send_json(body)
        };
        let resp = Self::handle(res)?;
        let text = resp
            .into_string()
            .map_err(|e| MlflowError::internal(e.to_string()))?;
        if text.trim().is_empty() {
            return Ok(json!({}));
        }
        serde_json::from_str(&text)
            .map_err(|e| MlflowError::internal(format!("Invalid JSON response: {e}")))
    }

    // ---- mlflow-artifacts proxy ----

    /// List a folder of the server's artifact storage. The names are relative to that folder.
    pub fn artifacts_list(&self, path: &str) -> Result<Vec<FileInfo>> {
        let url = format!(
            "{}/api/2.0/mlflow-artifacts/artifacts?path={}",
            self.base,
            enc(path)
        );
        let v: Value = Self::handle(self.request("GET", &url).call())?
            .into_json()
            .map_err(|e| MlflowError::internal(e.to_string()))?;
        field(&v, "files")
    }

    /// Read a file from the server's artifact storage.
    pub fn artifacts_download(&self, path: &str) -> Result<Vec<u8>> {
        let url = format!(
            "{}/api/2.0/mlflow-artifacts/artifacts/{}",
            self.base,
            enc_path(path)
        );
        let resp = Self::handle(self.request("GET", &url).call())?;
        let mut buf = Vec::new();
        std::io::Read::read_to_end(&mut resp.into_reader(), &mut buf)?;
        Ok(buf)
    }

    /// Write a file to the server's artifact storage.
    pub fn artifacts_upload(&self, path: &str, data: &[u8]) -> Result<()> {
        let url = format!(
            "{}/api/2.0/mlflow-artifacts/artifacts/{}",
            self.base,
            enc_path(path)
        );
        Self::handle(self.request("PUT", &url).send_bytes(data))?;
        Ok(())
    }

    /// Delete a file or folder from the server's artifact storage.
    pub fn artifacts_delete(&self, path: &str) -> Result<()> {
        let url = format!(
            "{}/api/2.0/mlflow-artifacts/artifacts/{}",
            self.base,
            enc_path(path)
        );
        Self::handle(self.request("DELETE", &url).call())?;
        Ok(())
    }

    /// `GET /get-artifact` for runs whose artifacts live server-side (local paths on the server).
    pub fn run_artifact_download(&self, run_id: &str, path: &str) -> Result<Vec<u8>> {
        let url = format!(
            "{}/get-artifact?path={}&run_uuid={}",
            self.base,
            enc(path),
            enc(run_id)
        );
        let resp = Self::handle(self.request("GET", &url).call())?;
        let mut buf = Vec::new();
        std::io::Read::read_to_end(&mut resp.into_reader(), &mut buf)?;
        Ok(buf)
    }

    /// `GET /artifacts/list`: the server finds the run's artifacts itself, wherever they are.
    pub fn list_run_artifacts(&self, run_id: &str, path: Option<&str>) -> Result<Vec<FileInfo>> {
        let v = self.call(
            "GET",
            "/artifacts/list",
            json!({"run_id": run_id, "path": path}),
        )?;
        field(&v, "files")
    }
}

impl TrackingStore for RestStore {
    fn create_experiment(
        &self,
        name: &str,
        artifact_location: Option<&str>,
        tags: &[ExperimentTag],
    ) -> Result<String> {
        let v = self.call(
            "POST",
            "/experiments/create",
            json!({"name": name, "artifact_location": artifact_location, "tags": tags}),
        )?;
        req_field(&v, "experiment_id")
    }
    fn get_experiment(&self, id: &str) -> Result<Experiment> {
        req_field(
            &self.call("GET", "/experiments/get", json!({"experiment_id": id}))?,
            "experiment",
        )
    }
    fn get_experiment_by_name(&self, name: &str) -> Result<Option<Experiment>> {
        match self.call(
            "GET",
            "/experiments/get-by-name",
            json!({"experiment_name": name}),
        ) {
            Ok(v) => Ok(Some(req_field(&v, "experiment")?)),
            Err(e) if e.code == ErrorCode::ResourceDoesNotExist => Ok(None),
            Err(e) => Err(e),
        }
    }
    fn search_experiments(&self, r: &SearchExperiments) -> Result<Page<Experiment>> {
        let v = self.call(
            "POST",
            "/experiments/search",
            json!({"view_type": r.view.as_str(), "max_results": r.max_results, "filter": r.filter, "order_by": r.order_by, "page_token": r.page_token}),
        )?;
        Ok(Page::new(field(&v, "experiments")?, next_token(&v)))
    }
    fn delete_experiment(&self, id: &str) -> Result<()> {
        self.call("POST", "/experiments/delete", json!({"experiment_id": id}))
            .map(|_| ())
    }
    fn restore_experiment(&self, id: &str) -> Result<()> {
        self.call("POST", "/experiments/restore", json!({"experiment_id": id}))
            .map(|_| ())
    }
    fn rename_experiment(&self, id: &str, new_name: &str) -> Result<()> {
        self.call(
            "POST",
            "/experiments/update",
            json!({"experiment_id": id, "new_name": new_name}),
        )
        .map(|_| ())
    }
    fn set_experiment_tag(&self, id: &str, tag: &ExperimentTag) -> Result<()> {
        self.call(
            "POST",
            "/experiments/set-experiment-tag",
            json!({"experiment_id": id, "key": tag.key, "value": tag.value}),
        )
        .map(|_| ())
    }
    fn delete_experiment_tag(&self, id: &str, key: &str) -> Result<()> {
        self.call(
            "POST",
            "/experiments/delete-experiment-tag",
            json!({"experiment_id": id, "key": key}),
        )
        .map(|_| ())
    }
    fn create_run(
        &self,
        experiment_id: &str,
        user_id: Option<&str>,
        start_time: Option<i64>,
        tags: &[RunTag],
        run_name: Option<&str>,
    ) -> Result<Run> {
        let v = self.call(
            "POST",
            "/runs/create",
            json!({"experiment_id": experiment_id, "user_id": user_id, "start_time": start_time, "tags": tags, "run_name": run_name}),
        )?;
        req_field(&v, "run")
    }
    fn get_run(&self, run_id: &str) -> Result<Run> {
        req_field(
            &self.call("GET", "/runs/get", json!({"run_id": run_id}))?,
            "run",
        )
    }
    fn update_run_info(
        &self,
        run_id: &str,
        status: Option<&str>,
        end_time: Option<i64>,
        run_name: Option<&str>,
    ) -> Result<RunInfo> {
        let v = self.call(
            "POST",
            "/runs/update",
            json!({"run_id": run_id, "status": status, "end_time": end_time, "run_name": run_name}),
        )?;
        req_field(&v, "run_info")
    }
    fn delete_run(&self, run_id: &str) -> Result<()> {
        self.call("POST", "/runs/delete", json!({"run_id": run_id}))
            .map(|_| ())
    }
    fn restore_run(&self, run_id: &str) -> Result<()> {
        self.call("POST", "/runs/restore", json!({"run_id": run_id}))
            .map(|_| ())
    }
    fn log_batch(
        &self,
        run_id: &str,
        metrics: &[Metric],
        params: &[Param],
        tags: &[RunTag],
    ) -> Result<()> {
        // Respect server batch limits by chunking (1000 metrics / 100 params+tags per call).
        for c in metrics.chunks(1000) {
            self.call(
                "POST",
                "/runs/log-batch",
                json!({"run_id": run_id, "metrics": c}),
            )?;
        }
        for c in params.chunks(100) {
            self.call(
                "POST",
                "/runs/log-batch",
                json!({"run_id": run_id, "params": c}),
            )?;
        }
        for c in tags.chunks(100) {
            self.call(
                "POST",
                "/runs/log-batch",
                json!({"run_id": run_id, "tags": c}),
            )?;
        }
        Ok(())
    }
    fn delete_tag(&self, run_id: &str, key: &str) -> Result<()> {
        self.call(
            "POST",
            "/runs/delete-tag",
            json!({"run_id": run_id, "key": key}),
        )
        .map(|_| ())
    }
    fn get_metric_history(
        &self,
        run_id: &str,
        key: &str,
        max_results: Option<usize>,
        page_token: Option<&str>,
    ) -> Result<Page<Metric>> {
        let v = self.call(
            "GET",
            "/metrics/get-history",
            json!({"run_id": run_id, "metric_key": key, "max_results": max_results, "page_token": page_token}),
        )?;
        Ok(Page::new(field(&v, "metrics")?, next_token(&v)))
    }
    fn get_metric_history_bulk_interval(
        &self,
        run_ids: &[String],
        key: &str,
        start_step: Option<i64>,
        end_step: Option<i64>,
        max_results: Option<usize>,
    ) -> Result<Vec<MetricWithRunId>> {
        let v = self.call(
            "GET",
            "/metrics/get-history-bulk-interval",
            json!({"run_ids": run_ids, "metric_key": key, "start_step": start_step, "end_step": end_step, "max_results": max_results}),
        )?;
        field(&v, "metrics")
    }
    fn search_runs(&self, r: &SearchRuns) -> Result<Page<Run>> {
        let v = self.call(
            "POST",
            "/runs/search",
            json!({"experiment_ids": r.experiment_ids, "filter": r.filter, "run_view_type": r.view.as_str(),
                   "max_results": r.max_results, "order_by": r.order_by, "page_token": r.page_token}),
        )?;
        Ok(Page::new(field(&v, "runs")?, next_token(&v)))
    }
    fn log_inputs(
        &self,
        run_id: &str,
        datasets: &[DatasetInput],
        models: &[ModelInput],
    ) -> Result<()> {
        self.call(
            "POST",
            "/runs/log-inputs",
            json!({"run_id": run_id, "datasets": datasets, "models": models}),
        )
        .map(|_| ())
    }
    fn log_outputs(&self, run_id: &str, models: &[ModelOutput]) -> Result<()> {
        self.call(
            "POST",
            "/runs/outputs",
            json!({"run_id": run_id, "models": models}),
        )
        .map(|_| ())
    }
    fn search_datasets(&self, experiment_ids: &[String]) -> Result<Vec<DatasetSummary>> {
        field(
            &self.call(
                "POST",
                "/experiments/search-datasets",
                json!({"experiment_ids": experiment_ids}),
            )?,
            "dataset_summaries",
        )
    }
    fn create_logged_model(&self, r: &CreateLoggedModel) -> Result<LoggedModel> {
        let v = self.call(
            "POST",
            "/logged-models",
            json!({"experiment_id": r.experiment_id, "name": r.name, "model_type": r.model_type,
                   "source_run_id": r.source_run_id, "params": r.params, "tags": r.tags}),
        )?;
        req_field(&v, "model")
    }
    fn get_logged_model(&self, id: &str) -> Result<LoggedModel> {
        req_field(
            &self.call("GET", &format!("/logged-models/{}", enc(id)), json!({}))?,
            "model",
        )
    }
    fn finalize_logged_model(&self, id: &str, status: LoggedModelStatus) -> Result<LoggedModel> {
        req_field(
            &self.call(
                "PATCH",
                &format!("/logged-models/{}", enc(id)),
                json!({"model_id": id, "status": status.as_proto()}),
            )?,
            "model",
        )
    }
    fn delete_logged_model(&self, id: &str) -> Result<()> {
        self.call("DELETE", &format!("/logged-models/{}", enc(id)), json!({}))
            .map(|_| ())
    }
    fn set_logged_model_tags(&self, id: &str, tags: &[LoggedModelTag]) -> Result<LoggedModel> {
        req_field(
            &self.call(
                "PATCH",
                &format!("/logged-models/{}/tags", enc(id)),
                json!({"tags": tags}),
            )?,
            "model",
        )
    }
    fn delete_logged_model_tag(&self, id: &str, key: &str) -> Result<()> {
        self.call(
            "DELETE",
            &format!("/logged-models/{}/tags/{}", enc(id), enc(key)),
            json!({}),
        )
        .map(|_| ())
    }
    fn log_logged_model_params(&self, id: &str, params: &[LoggedModelParameter]) -> Result<()> {
        self.call(
            "POST",
            &format!("/logged-models/{}/params", enc(id)),
            json!({"model_id": id, "params": params}),
        )
        .map(|_| ())
    }
    fn search_logged_models(&self, r: &SearchLoggedModels) -> Result<Page<LoggedModel>> {
        let ds: Vec<Value> = r
            .datasets
            .iter()
            .map(|(n, d)| json!({"dataset_name": n, "dataset_digest": d}))
            .collect();
        let ob: Vec<Value> = r
            .order_by
            .iter()
            .map(|o| json!({"field_name": o.field_name, "ascending": o.ascending, "dataset_name": o.dataset_name, "dataset_digest": o.dataset_digest}))
            .collect();
        let v = self.call(
            "POST",
            "/logged-models/search",
            json!({"experiment_ids": r.experiment_ids, "filter": r.filter, "datasets": ds, "max_results": r.max_results, "order_by": ob, "page_token": r.page_token}),
        )?;
        Ok(Page::new(field(&v, "models")?, next_token(&v)))
    }
    fn start_trace(&self, info: &TraceInfo) -> Result<TraceInfo> {
        let v = self.call_v(
            "3.0",
            "POST",
            "/traces",
            json!({"trace": {"trace_info": info}}),
        )?;
        v.get("trace")
            .map(|t| req_field(t, "trace_info"))
            .unwrap_or_else(|| Err(MlflowError::internal("missing trace")))
    }
    fn get_trace_info(&self, id: &str) -> Result<TraceInfo> {
        let v = self.call_v("3.0", "GET", &format!("/traces/{}", enc(id)), json!({}))?;
        v.get("trace")
            .map(|t| req_field(t, "trace_info"))
            .unwrap_or_else(|| Err(MlflowError::internal("missing trace")))
    }
    fn search_traces(&self, r: &SearchTraces) -> Result<Page<TraceInfo>> {
        let locs: Vec<TraceLocation> = r
            .experiment_ids
            .iter()
            .map(|e| TraceLocation::experiment(e))
            .collect();
        let v = self.call_v(
            "3.0",
            "POST",
            "/traces/search",
            json!({"locations": locs, "filter": r.filter, "max_results": r.max_results, "order_by": r.order_by, "page_token": r.page_token}),
        )?;
        Ok(Page::new(field(&v, "traces")?, next_token(&v)))
    }
    fn set_trace_tag(&self, id: &str, key: &str, value: &str) -> Result<()> {
        self.call_v(
            "3.0",
            "PATCH",
            &format!("/traces/{}/tags", enc(id)),
            json!({"key": key, "value": value}),
        )
        .map(|_| ())
    }
    fn delete_trace_tag(&self, id: &str, key: &str) -> Result<()> {
        let url = format!(
            "{}/api/3.0/mlflow/traces/{}/tags?key={}",
            self.base,
            enc(id),
            enc(key)
        );
        Self::handle(self.request("DELETE", &url).call()).map(|_| ())
    }
    fn delete_traces(
        &self,
        experiment_id: &str,
        max_ts: Option<i64>,
        max_traces: Option<usize>,
        ids: &[String],
    ) -> Result<usize> {
        let v = self.call_v(
            "3.0",
            "POST",
            "/traces/delete-traces",
            json!({"experiment_id": experiment_id, "max_timestamp_millis": max_ts, "max_traces": max_traces,
                   "request_ids": if ids.is_empty() { Value::Null } else { json!(ids) }}),
        )?;
        Ok(v.get("traces_deleted")
            .and_then(|n| n.as_u64())
            .unwrap_or(0) as usize)
    }
    fn log_spans(&self, _experiment_id: &str, _spans: &[SpanRecord]) -> Result<()> {
        Err(MlflowError::not_implemented(
            "Spans are exported to the server via OTLP (/v1/traces)",
        ))
    }
    fn get_trace(&self, id: &str) -> Result<Trace> {
        let v = self.call_v("3.0", "GET", "/traces/get", json!({"trace_id": id}))?;
        let t = v
            .get("trace")
            .ok_or_else(|| MlflowError::internal("missing trace"))?;
        let info: TraceInfo = req_field(t, "trace_info")?;
        let spans = t
            .get("spans")
            .and_then(|s| s.as_array())
            .map(|a| {
                a.iter()
                    .map(|s| otel_json_to_span(&info.trace_id, s))
                    .collect()
            })
            .unwrap_or_default();
        Ok(Trace {
            trace_info: info,
            spans,
        })
    }
    fn link_traces_to_run(&self, ids: &[String], run_id: &str) -> Result<()> {
        self.call_v(
            "3.0",
            "POST",
            "/traces/link-to-run",
            json!({"trace_ids": ids, "run_id": run_id}),
        )
        .map(|_| ())
    }

    fn register_scorer(
        &self,
        experiment_id: &str,
        name: &str,
        serialized_scorer: &str,
    ) -> Result<ScorerVersion> {
        // A server says that an empty name is missing.
        validate_scorer_name(name)?;
        let v = self.call_v(
            "3.0",
            "POST",
            "/scorers/register",
            json!({"experiment_id": experiment_id, "name": name, "serialized_scorer": serialized_scorer}),
        )?;
        let registered = ScorerVersion {
            experiment_id: experiment_id.to_string(),
            scorer_name: name.to_string(),
            scorer_version: req_field(&v, "version")?,
            serialized_scorer: req_field(&v, "serialized_scorer")?,
            creation_time: field(&v, "creation_time")?,
            scorer_id: req_field(&v, "scorer_id")?,
            tags: BTreeMap::new(),
        };
        // The answer has no tags. Without them it is still registered, so that is no error.
        Ok(self
            .get_scorer(experiment_id, name, Some(registered.scorer_version))
            .unwrap_or(registered))
    }
    fn list_scorers(&self, scope: &ScorerScope) -> Result<Vec<ScorerVersion>> {
        let list = |selector: Value| -> Result<Vec<ScorerVersion>> {
            field(
                &self.call_v("3.0", "GET", "/scorers/list", selector)?,
                "scorers",
            )
        };
        match scope {
            ScorerScope::AllActive => list(json!({})),
            ScorerScope::Experiment(id) => {
                // With an empty id, a server would list all experiments.
                parse_experiment_id(id)?;
                list(json!({"experiment_id": id}))
            }
            ScorerScope::Experiments(ids) => {
                // Sorted, so that the answers are in order one after the other.
                let ids: BTreeSet<i64> = parse_experiment_ids(ids)?.into_iter().collect();
                let ids: Vec<i64> = ids.into_iter().collect();
                let mut out = Vec::new();
                for ids in ids.chunks(IDS_PER_REQUEST) {
                    out.extend(list(json!({"experiment_ids": ids}))?);
                }
                Ok(out)
            }
        }
    }
    fn list_scorer_versions(&self, experiment_id: &str, name: &str) -> Result<Vec<ScorerVersion>> {
        let v = self.call_v(
            "3.0",
            "GET",
            "/scorers/versions",
            json!({"experiment_id": experiment_id, "name": name}),
        )?;
        field(&v, "scorers")
    }
    fn get_scorer(
        &self,
        experiment_id: &str,
        name: &str,
        version: Option<i64>,
    ) -> Result<ScorerVersion> {
        let v = self.call_v(
            "3.0",
            "GET",
            "/scorers/get",
            json!({"experiment_id": experiment_id, "name": name, "version": version}),
        )?;
        req_field(&v, "scorer")
    }
    fn delete_scorer(&self, experiment_id: &str, name: &str, version: Option<i64>) -> Result<()> {
        self.call_v(
            "3.0",
            "DELETE",
            "/scorers/delete",
            json!({"experiment_id": experiment_id, "name": name, "version": version}),
        )
        .map(|_| ())
    }
    fn update_scorer_tags(
        &self,
        experiment_id: &str,
        name: &str,
        tags: &BTreeMap<String, String>,
        delete_keys: &[String],
    ) -> Result<()> {
        self.call_v(
            "3.0",
            "POST",
            "/scorers/update-tags",
            json!({"experiment_id": experiment_id, "name": name, "tags": tags, "delete_keys": delete_keys}),
        )
        .map(|_| ())
        .map_err(|e| match e.code {
            ErrorCode::EndpointNotFound => MlflowError::not_implemented(
                "This server doesn't know scorer tags. They need MLflow 3.19.0.",
            ),
            _ => e,
        })
    }
    fn get_online_scoring_configs(
        &self,
        scorer_ids: &[String],
    ) -> Result<Vec<OnlineScoringConfig>> {
        let ids: BTreeSet<&String> = scorer_ids.iter().collect();
        let ids: Vec<&String> = ids.into_iter().collect();
        let mut out: Vec<OnlineScoringConfig> = Vec::new();
        for ids in ids.chunks(IDS_PER_REQUEST) {
            let v = self.call_v(
                "3.0",
                "GET",
                "/scorers/online-configs",
                json!({"scorer_ids": ids}),
            )?;
            out.extend(field::<Vec<_>>(&v, "configs")?);
        }
        Ok(out)
    }
    fn set_online_scoring_config(
        &self,
        experiment_id: &str,
        name: &str,
        sample_rate: f64,
        filter_string: Option<&str>,
    ) -> Result<OnlineScoringConfig> {
        let v = self.call_v(
            "3.0",
            "PUT",
            "/scorers/online-config",
            json!({"experiment_id": experiment_id, "name": name, "sample_rate": sample_rate, "filter_string": filter_string}),
        )?;
        req_field(&v, "config")
    }
}

/// Convert OTLP-proto JSON (as returned by `/traces/get`) back into a stored span.
fn otel_json_to_span(trace_id: &str, s: &Value) -> SpanRecord {
    let b64 = base64::engine::general_purpose::STANDARD;
    let hex = |v: Option<&Value>| -> Option<String> {
        let s = v?.as_str()?;
        let bytes = b64.decode(s).ok()?;
        Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
    };
    let mut attrs = Map::new();
    if let Some(list) = s.get("attributes").and_then(|a| a.as_array()) {
        for kv in list {
            if let (Some(k), Some(v)) = (kv.get("key").and_then(|k| k.as_str()), kv.get("value")) {
                let sv = v
                    .get("string_value")
                    .or_else(|| v.get("stringValue"))
                    .and_then(|x| x.as_str())
                    .map(String::from)
                    .unwrap_or_else(|| v.to_string());
                attrs.insert(k.to_string(), Value::String(sv));
            }
        }
    }
    let mut content = s.clone();
    content["attributes"] = Value::Object(attrs.clone());
    let num = |k: &str| {
        s.get(k).and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|x| x.parse().ok()))
        })
    };
    let code = s
        .pointer("/status/code")
        .and_then(|c| c.as_str())
        .unwrap_or("");
    SpanRecord {
        trace_id: trace_id.to_string(),
        span_id: hex(s.get("span_id")).unwrap_or_default(),
        parent_span_id: hex(s.get("parent_span_id")),
        name: s
            .get("name")
            .and_then(|n| n.as_str())
            .unwrap_or_default()
            .to_string(),
        span_type: attrs
            .get("mlflow.spanType")
            .and_then(|v| v.as_str())
            .and_then(|v| serde_json::from_str::<String>(v).ok())
            .unwrap_or_else(|| "UNKNOWN".into()),
        status: if code.contains("ERROR") {
            "ERROR"
        } else if code.contains("OK") {
            "OK"
        } else {
            "UNSET"
        }
        .into(),
        start_time_unix_nano: num("start_time_unix_nano").unwrap_or(0),
        end_time_unix_nano: num("end_time_unix_nano"),
        content: content.to_string(),
    }
}

impl RegistryStore for RestStore {
    fn create_registered_model(
        &self,
        name: &str,
        tags: &[RegisteredModelTag],
        description: Option<&str>,
    ) -> Result<RegisteredModel> {
        req_field(
            &self.call(
                "POST",
                "/registered-models/create",
                json!({"name": name, "tags": tags, "description": description}),
            )?,
            "registered_model",
        )
    }
    fn rename_registered_model(&self, name: &str, new_name: &str) -> Result<RegisteredModel> {
        req_field(
            &self.call(
                "POST",
                "/registered-models/rename",
                json!({"name": name, "new_name": new_name}),
            )?,
            "registered_model",
        )
    }
    fn update_registered_model(
        &self,
        name: &str,
        description: Option<&str>,
    ) -> Result<RegisteredModel> {
        req_field(
            &self.call(
                "PATCH",
                "/registered-models/update",
                json!({"name": name, "description": description}),
            )?,
            "registered_model",
        )
    }
    fn delete_registered_model(&self, name: &str) -> Result<()> {
        self.call("DELETE", "/registered-models/delete", json!({"name": name}))
            .map(|_| ())
    }
    fn get_registered_model(&self, name: &str) -> Result<RegisteredModel> {
        req_field(
            &self.call("GET", "/registered-models/get", json!({"name": name}))?,
            "registered_model",
        )
    }
    fn search_registered_models(&self, r: &SearchRegistry) -> Result<Page<RegisteredModel>> {
        let v = self.call(
            "GET",
            "/registered-models/search",
            json!({"filter": r.filter, "max_results": r.max_results, "order_by": r.order_by, "page_token": r.page_token}),
        )?;
        Ok(Page::new(field(&v, "registered_models")?, next_token(&v)))
    }
    fn get_latest_versions(&self, name: &str, stages: &[String]) -> Result<Vec<ModelVersion>> {
        field(
            &self.call(
                "POST",
                "/registered-models/get-latest-versions",
                json!({"name": name, "stages": stages}),
            )?,
            "model_versions",
        )
    }
    fn set_registered_model_tag(&self, name: &str, tag: &RegisteredModelTag) -> Result<()> {
        self.call(
            "POST",
            "/registered-models/set-tag",
            json!({"name": name, "key": tag.key, "value": tag.value}),
        )
        .map(|_| ())
    }
    fn delete_registered_model_tag(&self, name: &str, key: &str) -> Result<()> {
        self.call(
            "DELETE",
            "/registered-models/delete-tag",
            json!({"name": name, "key": key}),
        )
        .map(|_| ())
    }
    fn create_model_version(&self, r: &CreateModelVersion) -> Result<ModelVersion> {
        let v = self.call(
            "POST",
            "/model-versions/create",
            json!({"name": r.name, "source": r.source, "run_id": r.run_id, "tags": r.tags, "run_link": r.run_link,
                   "description": r.description, "model_id": r.model_id}),
        )?;
        req_field(&v, "model_version")
    }
    fn update_model_version(
        &self,
        name: &str,
        version: &str,
        description: Option<&str>,
    ) -> Result<ModelVersion> {
        req_field(
            &self.call(
                "PATCH",
                "/model-versions/update",
                json!({"name": name, "version": version, "description": description}),
            )?,
            "model_version",
        )
    }
    fn transition_model_version_stage(
        &self,
        name: &str,
        version: &str,
        stage: &str,
        archive: bool,
    ) -> Result<ModelVersion> {
        req_field(
            &self.call("POST", "/model-versions/transition-stage", json!({"name": name, "version": version, "stage": stage, "archive_existing_versions": archive}))?,
            "model_version",
        )
    }
    fn delete_model_version(&self, name: &str, version: &str) -> Result<()> {
        self.call(
            "DELETE",
            "/model-versions/delete",
            json!({"name": name, "version": version}),
        )
        .map(|_| ())
    }
    fn get_model_version(&self, name: &str, version: &str) -> Result<ModelVersion> {
        req_field(
            &self.call(
                "GET",
                "/model-versions/get",
                json!({"name": name, "version": version}),
            )?,
            "model_version",
        )
    }
    fn get_model_version_download_uri(&self, name: &str, version: &str) -> Result<String> {
        req_field(
            &self.call(
                "GET",
                "/model-versions/get-download-uri",
                json!({"name": name, "version": version}),
            )?,
            "artifact_uri",
        )
    }
    fn search_model_versions(&self, r: &SearchRegistry) -> Result<Page<ModelVersion>> {
        let v = self.call(
            "GET",
            "/model-versions/search",
            json!({"filter": r.filter, "max_results": r.max_results, "order_by": r.order_by, "page_token": r.page_token}),
        )?;
        Ok(Page::new(field(&v, "model_versions")?, next_token(&v)))
    }
    fn set_model_version_tag(
        &self,
        name: &str,
        version: &str,
        tag: &ModelVersionTag,
    ) -> Result<()> {
        self.call(
            "POST",
            "/model-versions/set-tag",
            json!({"name": name, "version": version, "key": tag.key, "value": tag.value}),
        )
        .map(|_| ())
    }
    fn delete_model_version_tag(&self, name: &str, version: &str, key: &str) -> Result<()> {
        self.call(
            "DELETE",
            "/model-versions/delete-tag",
            json!({"name": name, "version": version, "key": key}),
        )
        .map(|_| ())
    }
    fn set_registered_model_alias(&self, name: &str, alias: &str, version: &str) -> Result<()> {
        self.call(
            "POST",
            "/registered-models/alias",
            json!({"name": name, "alias": alias, "version": version}),
        )
        .map(|_| ())
    }
    fn delete_registered_model_alias(&self, name: &str, alias: &str) -> Result<()> {
        self.call(
            "DELETE",
            "/registered-models/alias",
            json!({"name": name, "alias": alias}),
        )
        .map(|_| ())
    }
    fn get_model_version_by_alias(&self, name: &str, alias: &str) -> Result<ModelVersion> {
        req_field(
            &self.call(
                "GET",
                "/registered-models/alias",
                json!({"name": name, "alias": alias}),
            )?,
            "model_version",
        )
    }
    fn create_webhook(&self, w: &Webhook) -> Result<Webhook> {
        req_field(
            &self.call("POST", "/webhooks", json!({"name": w.name, "description": w.description, "url": w.url, "events": w.events, "secret": w.secret, "status": if w.status.is_empty() { None } else { Some(&w.status) }}))?,
            "webhook",
        )
    }
    fn get_webhook(&self, id: &str) -> Result<Webhook> {
        req_field(
            &self.call("GET", &format!("/webhooks/{}", enc(id)), json!({}))?,
            "webhook",
        )
    }
    fn list_webhooks(
        &self,
        max_results: Option<usize>,
        page_token: Option<&str>,
    ) -> Result<Page<Webhook>> {
        let v = self.call(
            "GET",
            "/webhooks",
            json!({"max_results": max_results, "page_token": page_token}),
        )?;
        Ok(Page::new(field(&v, "webhooks")?, next_token(&v)))
    }
    fn update_webhook(&self, w: &Webhook) -> Result<Webhook> {
        req_field(
            &self.call(
                "PATCH",
                &format!("/webhooks/{}", enc(&w.webhook_id)),
                json!({"name": w.name, "description": w.description, "url": w.url, "events": w.events, "status": w.status, "secret": w.secret}),
            )?,
            "webhook",
        )
    }
    fn delete_webhook(&self, id: &str) -> Result<()> {
        self.call("DELETE", &format!("/webhooks/{}", enc(id)), json!({}))
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn no_proxy_rules() {
        use super::no_proxy_matches as m;
        assert!(m("localhost", ""));
        assert!(m("127.0.0.1", ""));
        assert!(m("mlflow.corp.example", ".example"));
        assert!(m("mlflow.corp.example", "*.corp.example"));
        assert!(m("pypi.org", "a.com, pypi.org"));
        assert!(m("anything", "*"));
        assert!(!m("mlflow.example", "other.example"));
        assert!(!m("notexample", "example"));
    }

    use super::*;

    #[test]
    fn query_encoding() {
        let q = to_query(&json!({"a": "x y", "ids": ["1", "2"], "n": 5, "skip": null}));
        assert!(q.contains("a=x%20y"));
        assert!(q.contains("ids=1&ids=2"));
        assert!(q.contains("n=5"));
        assert!(!q.contains("skip"));
        assert_eq!(
            enc_path("1/abc/artifacts/a b.txt"),
            "1/abc/artifacts/a%20b.txt"
        );
    }
}
