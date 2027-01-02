//! # ruflow-server
//!
//! An MLflow-compatible tracking server. Point the official Python client at it
//! (`MLFLOW_TRACKING_URI=http://host:5000`) and it behaves like `mlflow server`:
//! same endpoints, same JSON, same error codes, same artifact proxy, same OTLP
//! trace ingestion. The difference is the footprint: a single native binary,
//! a few MB of RSS at idle, no Python, no web UI bundle (the UI is native).
//!
//! ## Request flow
//! ```text
//! HTTP ─▶ axum router ─▶ dispatch() ─▶ spawn_blocking ─▶ handler(&AppState, &Req)
//!                                                         └─▶ dyn TrackingStore / RegistryStore
//! ```
//! Handlers are synchronous because SQLite is; they run on tokio's bounded
//! blocking pool so slow queries never stall the async I/O threads.

pub mod api;
pub mod otlp;
pub mod req;
pub mod scorers;
pub mod webhooks;

use axum::body::{Body, Bytes};
use axum::extract::{RawPathParams, RawQuery, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put, MethodRouter};
use axum::Router;
use futures_util::StreamExt;
use ruflow_core::error::{ErrorCode, MlflowError, Result};
use ruflow_core::store::{RegistryStore, TrackingStore};
use ruflow_store::artifacts::{list_dir, safe_rel_path};
use ruflow_store::{LocalArtifactRepo, SqliteStore, StoreOptions};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use tokio::io::AsyncWriteExt;

/// Everything a handler needs.
pub struct AppState {
    pub tracking: Arc<dyn TrackingStore>,
    pub registry: Arc<dyn RegistryStore>,
    /// Resolves local paths and `mlflow-artifacts:/` URIs.
    pub artifacts: LocalArtifactRepo,
    /// `--artifacts-destination` when artifact serving is on.
    pub artifacts_destination: Option<PathBuf>,
    /// Concrete store, used for webhook subscriber lookup.
    pub sqlite: Option<Arc<SqliteStore>>,
}

impl AppState {
    pub fn from_sqlite(store: Arc<SqliteStore>, artifacts_destination: Option<PathBuf>) -> Self {
        AppState {
            tracking: store.clone(),
            registry: store.clone(),
            artifacts: LocalArtifactRepo::new(artifacts_destination.clone()),
            artifacts_destination,
            sqlite: Some(store),
        }
    }

    /// Fire-and-forget webhook delivery for a registry event.
    pub fn emit(&self, ev: webhooks::Event, data: Value) {
        let Some(store) = self.sqlite.clone() else {
            return;
        };
        let (entity, action) = ev.entity_action();
        let subs = match store.webhooks_for_event(entity, action) {
            Ok(s) if !s.is_empty() => s,
            _ => return,
        };
        std::thread::spawn(move || {
            for w in subs {
                let res = webhooks::deliver(&w, entity, action, data.clone());
                log::info!("webhook {} {entity}.{action}: {res}", w.webhook_id);
            }
        });
    }
}

type St = State<Arc<AppState>>;

// ---------------------------------------------------------------------------
// responses
// ---------------------------------------------------------------------------

fn json_response(status: StatusCode, v: &Value) -> Response {
    let body = serde_json::to_vec(v).unwrap_or_default();
    (
        status,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        )],
        body,
    )
        .into_response()
}

fn error_response(e: &MlflowError) -> Response {
    let status =
        StatusCode::from_u16(e.code.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    if status.is_server_error() {
        log::error!("{e}");
    }
    json_response(status, &e.to_json())
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| MlflowError::internal(format!("worker failed: {e}")))?
}

type ReadRequest = fn(Option<&str>, &[u8], HashMap<String, String>) -> Result<req::Req>;

async fn dispatch(
    st: Arc<AppState>,
    h: api::Handler,
    read_request: ReadRequest,
    path: HashMap<String, String>,
    q: Option<String>,
    body: Bytes,
) -> Response {
    let res = blocking(move || {
        let req = read_request(q.as_deref(), &body, path)?;
        h(&st, &req)
    })
    .await;
    match res {
        Ok(v) => json_response(StatusCode::OK, &v),
        Err(e) => error_response(&e),
    }
}

fn method_router(
    m: api::M,
    h: api::Handler,
    read_request: ReadRequest,
) -> MethodRouter<Arc<AppState>> {
    let f = move |State(st): St, params: RawPathParams, RawQuery(q): RawQuery, body: Bytes| async move {
        let path: HashMap<String, String> = params
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        dispatch(st, h, read_request, path, q, body).await
    };
    match m {
        api::M::Get => get(f),
        api::M::Post => post(f),
        api::M::Put => put(f),
        api::M::Patch => patch(f),
        api::M::Delete => delete(f),
    }
}

// ---------------------------------------------------------------------------
// artifacts (streaming, never buffered whole in memory)
// ---------------------------------------------------------------------------

fn content_type_for(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "json" => "application/json",
        "txt" | "log" | "py" | "yaml" | "yml" | "md" | "csv" | "tsv" | "mlmodel" | "toml"
        | "ini" | "cfg" | "rs" => "text/plain; charset=utf-8",
        "html" | "htm" => "text/html; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        _ if path.ends_with("MLmodel") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

async fn stream_file(p: PathBuf, name: String) -> Response {
    match tokio::fs::File::open(&p).await {
        Ok(f) => {
            if p.is_dir() {
                return error_response(&MlflowError::invalid(format!("'{name}' is a directory")));
            }
            let len = f.metadata().await.map(|m| m.len()).ok();
            let stream = tokio_util::io::ReaderStream::with_capacity(f, 64 * 1024);
            let mut resp = Response::new(Body::from_stream(stream));
            let h = resp.headers_mut();
            h.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static(content_type_for(&name)),
            );
            if let Some(l) = len {
                h.insert(header::CONTENT_LENGTH, HeaderValue::from(l));
            }
            let fname = name.rsplit('/').next().unwrap_or(&name).replace('"', "");
            if let Ok(v) = HeaderValue::from_str(&format!("inline; filename=\"{fname}\"")) {
                h.insert(header::CONTENT_DISPOSITION, v);
            }
            resp
        }
        Err(_) => error_response(&MlflowError::not_found(format!(
            "File '{name}' does not exist"
        ))),
    }
}

fn serve_root(st: &AppState) -> Result<PathBuf> {
    st.artifacts_destination.clone().ok_or_else(|| {
        MlflowError::new(
            ErrorCode::ResourceDoesNotExist,
            "Artifact serving is disabled (--no-serve-artifacts)",
        )
    })
}

async fn mlflow_artifacts_list(State(st): St, RawQuery(q): RawQuery) -> Response {
    let res = (|| {
        let root = serve_root(&st)?;
        let r = req::Req::new(q.as_deref(), b"", HashMap::new())?;
        let rel = match r.s("path").filter(|p| !p.is_empty()) {
            Some(p) => safe_rel_path(&p)?,
            None => PathBuf::new(),
        };
        let dir = root.join(&rel);
        let files: Vec<Value> = list_dir(&dir, &dir)?
            .into_iter()
            .map(|f| serde_json::to_value(f).unwrap())
            .collect();
        Ok::<_, MlflowError>(if files.is_empty() {
            json!({})
        } else {
            json!({ "files": files })
        })
    })();
    match res {
        Ok(v) => json_response(StatusCode::OK, &v),
        Err(e) => error_response(&e),
    }
}

async fn mlflow_artifacts_download(State(st): St, params: RawPathParams) -> Response {
    let path = params
        .iter()
        .find(|(k, _)| *k == "path")
        .map(|(_, v)| v.to_string())
        .unwrap_or_default();
    let full = match serve_root(&st).and_then(|r| Ok(r.join(safe_rel_path(&path)?))) {
        Ok(p) => p,
        Err(e) => return error_response(&e),
    };
    stream_file(full, path).await
}

async fn mlflow_artifacts_upload(State(st): St, params: RawPathParams, body: Body) -> Response {
    let path = params
        .iter()
        .find(|(k, _)| *k == "path")
        .map(|(_, v)| v.to_string())
        .unwrap_or_default();
    let full = match serve_root(&st).and_then(|r| Ok(r.join(safe_rel_path(&path)?))) {
        Ok(p) => p,
        Err(e) => return error_response(&e),
    };
    let res: std::result::Result<(), String> = async {
        if let Some(parent) = full.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| e.to_string())?;
        }
        let tmp = full.with_file_name(format!(
            ".{}.{}.part",
            full.file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("artifact"),
            uuid::Uuid::new_v4().simple()
        ));
        let mut f = tokio::fs::File::create(&tmp)
            .await
            .map_err(|e| e.to_string())?;
        let mut stream = body.into_data_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| e.to_string())?;
            f.write_all(&chunk).await.map_err(|e| e.to_string())?;
        }
        f.flush().await.map_err(|e| e.to_string())?;
        drop(f);
        tokio::fs::rename(&tmp, &full)
            .await
            .map_err(|e| e.to_string())
    }
    .await;
    match res {
        Ok(()) => json_response(StatusCode::OK, &json!({})),
        Err(e) => error_response(&MlflowError::internal(e)),
    }
}

async fn mlflow_artifacts_delete(State(st): St, params: RawPathParams) -> Response {
    let path = params
        .iter()
        .find(|(k, _)| *k == "path")
        .map(|(_, v)| v.to_string())
        .unwrap_or_default();
    let res = blocking(move || {
        let full = serve_root(&st)?.join(safe_rel_path(&path)?);
        if full.is_dir() {
            std::fs::remove_dir_all(&full)?;
        } else if full.exists() {
            std::fs::remove_file(&full)?;
        }
        Ok(())
    })
    .await;
    match res {
        Ok(()) => json_response(StatusCode::OK, &json!({})),
        Err(e) => error_response(&e),
    }
}

/// Resolve `runs:/<id>/<path>` and `models:/m-<id>/<path>` to a concrete artifact URI.
pub fn resolve_uri(st: &AppState, uri: &str) -> Result<String> {
    if let Some(rest) = uri.strip_prefix("runs:/") {
        let (run_id, sub) = rest
            .trim_start_matches('/')
            .split_once('/')
            .unwrap_or((rest, ""));
        let run = st.tracking.get_run(run_id)?;
        return Ok(ruflow_store::append_to_uri_path(
            run.info.artifact_uri.as_deref().unwrap_or(""),
            sub,
        ));
    }
    if let Some(rest) = uri.strip_prefix("models:/") {
        let (id, sub) = rest.split_once('/').unwrap_or((rest, ""));
        if id.starts_with("m-") {
            let m = st.tracking.get_logged_model(id)?;
            return Ok(ruflow_store::append_to_uri_path(&m.info.artifact_uri, sub));
        }
    }
    Ok(uri.to_string())
}

/// `GET /get-artifact?path=..&run_uuid=..` (download a run artifact, used by UIs).
async fn get_artifact(State(st): St, RawQuery(q): RawQuery) -> Response {
    let res = blocking(move || {
        let r = req::Req::new(q.as_deref(), b"", HashMap::new())?;
        let path = r.req_s("path")?;
        let run = st.tracking.get_run(&r.run_id()?)?;
        let root = run.info.artifact_uri.unwrap_or_default();
        Ok((st.artifacts.resolve(&root, Some(&path))?, path))
    })
    .await;
    match res {
        Ok((p, name)) => stream_file(p, name).await,
        Err(e) => error_response(&e),
    }
}

/// `GET /model-versions/get-artifact?path=..&name=..&version=..`.
async fn get_model_version_artifact(State(st): St, RawQuery(q): RawQuery) -> Response {
    let res = blocking(move || {
        let r = req::Req::new(q.as_deref(), b"", HashMap::new())?;
        let path = r.req_s("path")?;
        let uri = st
            .registry
            .get_model_version_download_uri(&r.req_s("name")?, &r.req_s("version")?)?;
        let uri = resolve_uri(&st, &uri)?;
        Ok((st.artifacts.resolve(&uri, Some(&path))?, path))
    })
    .await;
    match res {
        Ok((p, name)) => stream_file(p, name).await,
        Err(e) => error_response(&e),
    }
}

// ---------------------------------------------------------------------------
// OTLP traces
// ---------------------------------------------------------------------------

async fn otlp_traces(State(st): St, headers: HeaderMap, body: Bytes) -> Response {
    let exp = headers
        .get("x-mlflow-experiment-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let Some(exp) = exp else {
        return error_response(&MlflowError::invalid(
            "Missing required header x-mlflow-experiment-id",
        ));
    };
    if !ct.starts_with("application/x-protobuf") {
        return (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            format!("Invalid Content-Type: {ct}. Expected application/x-protobuf"),
        )
            .into_response();
    }
    let res = blocking(move || {
        let spans = otlp::decode(&body).map_err(MlflowError::bad_request)?;
        if !spans.is_empty() {
            st.tracking.log_spans(&exp, &spans)?;
        }
        Ok(())
    })
    .await;
    match res {
        // empty ExportTraceServiceResponse
        Ok(()) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/x-protobuf")],
            Vec::<u8>::new(),
        )
            .into_response(),
        Err(e) => error_response(&e),
    }
}

// ---------------------------------------------------------------------------
// router
// ---------------------------------------------------------------------------

async fn access_log(req: Request, next: Next) -> Response {
    let (m, p) = (req.method().clone(), req.uri().path().to_string());
    let t = Instant::now();
    let resp = next.run(req).await;
    log::info!(
        "{m} {p} {} {:.1}ms",
        resp.status().as_u16(),
        t.elapsed().as_secs_f64() * 1000.0
    );
    resp
}

async fn not_found(method: Method, uri: axum::http::Uri) -> Response {
    error_response(&MlflowError::new(
        ErrorCode::EndpointNotFound,
        format!(
            "No endpoint {method} {} in ru-flow (MLflow {} API)",
            uri.path(),
            ruflow_core::MLFLOW_COMPAT_VERSION
        ),
    ))
}

pub fn router(state: Arc<AppState>) -> Router {
    let mut r: Router<Arc<AppState>> = Router::new();
    for prefix in ["/api/2.0/mlflow", "/ajax-api/2.0/mlflow"] {
        for (m, path, h) in api::routes_v2() {
            r = r.route(
                &format!("{prefix}{path}"),
                method_router(m, h, req::Req::new),
            );
        }
    }
    for prefix in ["/api/3.0/mlflow", "/ajax-api/3.0/mlflow"] {
        for (m, path, h) in api::routes_v3() {
            r = r.route(
                &format!("{prefix}{path}"),
                method_router(m, h, req::Req::new),
            );
        }
        for (m, path, h) in scorers::routes() {
            r = r.route(
                &format!("{prefix}{path}"),
                method_router(m, h, scorers::read_request),
            );
        }
    }
    for prefix in [
        "/api/2.0/mlflow-artifacts",
        "/ajax-api/2.0/mlflow-artifacts",
    ] {
        r = r
            .route(&format!("{prefix}/artifacts"), get(mlflow_artifacts_list))
            .route(
                &format!("{prefix}/artifacts/{{*path}}"),
                get(mlflow_artifacts_download)
                    .put(mlflow_artifacts_upload)
                    .delete(mlflow_artifacts_delete),
            );
    }
    r.route("/get-artifact", get(get_artifact))
        .route("/model-versions/get-artifact", get(get_model_version_artifact))
        .route("/v1/traces", post(otlp_traces))
        .route("/health", get(|| async { "OK" }))
        .route("/version", get(|| async { ruflow_core::MLFLOW_COMPAT_VERSION }))
        .route(
            "/ruflow/info",
            get(|| async {
                axum::Json(json!({"ruflow_version": ruflow_core::VERSION, "mlflow_api_version": ruflow_core::MLFLOW_COMPAT_VERSION}))
            }),
        )
        .route("/", get(|| async {
            "ru-flow tracking server is running. The UI is a native desktop app: run `ruflow ui --tracking-uri http://<this-host>`."
        }))
        .route("/", put(not_found))
        .fallback(not_found)
        .layer(middleware::from_fn(access_log))
        .with_state(state)
}

// ---------------------------------------------------------------------------
// entrypoint
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub backend_store_uri: String,
    pub default_artifact_root: Option<String>,
    pub serve_artifacts: bool,
    pub artifacts_destination: PathBuf,
    pub workers: usize,
    pub store: StoreOptions,
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig {
            host: "127.0.0.1".into(),
            port: 5000,
            backend_store_uri: "sqlite:///mlflow.db".into(),
            default_artifact_root: None,
            serve_artifacts: true,
            artifacts_destination: PathBuf::from("./mlartifacts"),
            workers: 2,
            store: StoreOptions::default(),
        }
    }
}

impl ServerConfig {
    /// Same defaulting rules as `mlflow server`.
    pub fn resolved_artifact_root(&self) -> String {
        match &self.default_artifact_root {
            Some(r) => r.clone(),
            None if self.serve_artifacts => "mlflow-artifacts:/".into(),
            None => ruflow_store::default_artifact_root().unwrap_or_else(|_| "./mlruns".into()),
        }
    }
}

/// Build the shared state for a config (opens/creates the database). A read-only database is
/// an error: clients would find out only when their first run fails.
pub fn build_state(cfg: &ServerConfig) -> Result<Arc<AppState>> {
    let store = Arc::new(SqliteStore::open_with(
        &cfg.backend_store_uri,
        &cfg.resolved_artifact_root(),
        cfg.store.clone(),
    )?);
    if store.is_read_only() {
        let why: Vec<_> = store.notices().iter().map(|n| n.message.as_str()).collect();
        return Err(MlflowError::new(
            ErrorCode::PermissionDenied,
            format!(
                "The server needs a database that it can write to. {}",
                why.join(" ")
            ),
        ));
    }
    let dest = if cfg.serve_artifacts {
        let d = std::path::absolute(&cfg.artifacts_destination)
            .unwrap_or(cfg.artifacts_destination.clone());
        std::fs::create_dir_all(&d)?;
        Some(d)
    } else {
        None
    };
    Ok(Arc::new(AppState::from_sqlite(store, dest)))
}

/// Run the server until Ctrl-C. Uses a small, bounded thread pool.
pub fn run(cfg: ServerConfig) -> std::io::Result<()> {
    let state = build_state(&cfg).map_err(|e| std::io::Error::other(e.to_string()))?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(cfg.workers.max(1))
        .max_blocking_threads((cfg.workers * 4).max(4))
        .thread_stack_size(1024 * 1024)
        .thread_name("ruflow")
        .enable_all()
        .build()?;
    rt.block_on(async move {
        let listener = tokio::net::TcpListener::bind((cfg.host.as_str(), cfg.port)).await?;
        let addr = listener.local_addr()?;
        log::info!(
            "ru-flow server (MLflow {} API) listening on http://{addr} | backend={} | artifact root={} | serving artifacts from {:?}",
            ruflow_core::MLFLOW_COMPAT_VERSION,
            cfg.backend_store_uri,
            cfg.resolved_artifact_root(),
            state.artifacts_destination
        );
        axum::serve(listener, router(state))
            .with_graceful_shutdown(async {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await
    })
}

/// Start a server on a background thread that shares `state` (e.g. with the desktop UI),
/// so Python/Rust clients can log while the app is open. Returns the bound address.
pub fn spawn_background(
    state: Arc<AppState>,
    host: &str,
    port: u16,
) -> std::io::Result<SocketAddr> {
    let std_listener = std::net::TcpListener::bind((host, port))?;
    std_listener.set_nonblocking(true)?;
    let addr = std_listener.local_addr()?;
    std::thread::Builder::new()
        .name("ruflow-server".into())
        .stack_size(1024 * 1024)
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .max_blocking_threads(4)
                .thread_stack_size(1024 * 1024)
                .thread_name("ruflow-srv")
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    log::error!("cannot start server runtime: {e}");
                    return;
                }
            };
            rt.block_on(async move {
                match tokio::net::TcpListener::from_std(std_listener) {
                    Ok(l) => {
                        if let Err(e) = axum::serve(l, router(state)).await {
                            log::error!("server stopped: {e}");
                        }
                    }
                    Err(e) => log::error!("cannot listen: {e}"),
                }
            });
        })?;
    Ok(addr)
}
