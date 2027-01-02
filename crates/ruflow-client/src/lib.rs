//! Log machine learning runs from Rust, to an MLflow-compatible server or to a local database.
//!
//! One [`MlflowClient`] type covers both deployment shapes MLflow supports:
//! * `http(s)://host:port` — a tracking server (ru-flow's or Python's), via [`RestStore`];
//! * `sqlite:///path/to/mlflow.db` — direct database access, via [`SqliteStore`].
//!
//! ```no_run
//! use ruflow_client::{MlflowClient, Result};
//!
//! fn main() -> Result<()> {
//!     let client = MlflowClient::new(Some("http://127.0.0.1:5000"))?;
//!     let experiment = client.get_or_create_experiment("demo")?;
//!     let run = client.start_run(&experiment, Some("first-run"))?;
//!     run.log_param("lr", 0.01)?;
//!     run.log_metric("loss", 0.3, Some(1))?;
//!     run.end("FINISHED")?;
//!     Ok(())
//! }
//! ```
//!
//! Both are hidden behind the same [`TrackingStore`], [`RegistryStore`] and [`ArtifactRepo`]
//! traits, which is exactly what ru-flow's desktop app uses too. They can do more than the
//! shortcuts of [`MlflowClient`] and [`ActiveRun`], such as searching runs:
//!
//! ```no_run
//! use ruflow_client::ruflow_core::SearchRuns;
//! # use ruflow_client::{MlflowClient, Result};
//! # fn example(client: MlflowClient) -> Result<()> {
//! let good = client.tracking.search_runs(&SearchRuns {
//!     experiment_ids: vec!["0".into()],
//!     filter: "metrics.loss < 0.5 and params.lr = '0.01'".into(),
//!     ..Default::default()
//! })?;
//! for run in &good.items {
//!     println!("{} {:?}", run.display_name(), run.metric("loss"));
//! }
//! # Ok(())
//! # }
//! ```
//!
//! Their types come from [`ruflow_core`], which this crate re-exports, so that your project
//! needs no second dependency with a matching version.

#![warn(missing_docs)]

pub mod artifacts;
pub mod rest;

pub use artifacts::ClientArtifactRepo;
pub use rest::RestStore;
/// The crate with the types, the errors and the store traits.
pub use ruflow_core;
pub use ruflow_core::{MlflowError, Result};
pub use ruflow_store::{DriveKind, MlflowSchema, Notice, NoticeKind, SqliteStore, StoreOptions};

use ruflow_core::entities::*;
use ruflow_core::store::{ArtifactRepo, RegistryStore, TrackingStore};
use ruflow_core::{tags, util};
use std::path::Path;
use std::sync::Arc;

/// Default tracking URI, same as MLflow 3.x.
pub const DEFAULT_TRACKING_URI: &str = "sqlite:///mlflow.db";

/// The address of the database at the absolute `path`, which was opened as `uri`.
fn absolute_uri(path: &Path, uri: &str) -> String {
    let path = path.to_string_lossy();
    // `\\?\` paths can't stay, because a `?` ends the path in an address.
    #[cfg(windows)]
    let path = path
        .replace(r"\\?\UNC\", r"\\")
        .replace(r"\\?\", "")
        .replace('\\', "/");
    // ru-flow ignores settings such as `?timeout=60`, but MLflow reads them.
    let settings = uri
        .strip_prefix("sqlite://")
        .and_then(|u| u.find('?').map(|i| &u[i..]))
        .unwrap_or_default();
    format!("sqlite:///{path}{settings}")
}

// Compiles the example in the README with the tests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

/// A connection to a tracking server or to a local database. Cloning it is cheap, and the
/// clones share the connection.
#[derive(Clone)]
pub struct MlflowClient {
    /// Experiments, runs, metrics, datasets, logged models and traces.
    pub tracking: Arc<dyn TrackingStore>,
    /// Registered models and their versions.
    pub registry: Arc<dyn RegistryStore>,
    /// The files of runs and models.
    pub artifacts: Arc<dyn ArtifactRepo>,
    /// The server as it was given, or the absolute address of the local database, so that it
    /// also works in a program that runs in another folder.
    pub tracking_uri: String,
    /// Present for remote backends (gives access to raw endpoints such as `/get-artifact`).
    pub rest: Option<RestStore>,
    /// The local database, if this isn't a server.
    store: Option<Arc<SqliteStore>>,
}

impl MlflowClient {
    /// Resolve the URI like MLflow: explicit arg, then `MLFLOW_TRACKING_URI`, then `sqlite:///mlflow.db`.
    pub fn new(tracking_uri: Option<&str>) -> Result<Self> {
        Self::new_with(tracking_uri, StoreOptions::default())
    }

    /// [`new`](Self::new) with settings for a local database. A server ignores them.
    pub fn new_with(tracking_uri: Option<&str>, options: StoreOptions) -> Result<Self> {
        let uri = tracking_uri
            .map(String::from)
            .or_else(|| std::env::var("MLFLOW_TRACKING_URI").ok())
            .unwrap_or_else(|| DEFAULT_TRACKING_URI.to_string());
        if uri.starts_with("http://") || uri.starts_with("https://") {
            Ok(Self::remote(&uri))
        } else if uri.starts_with("sqlite:") {
            let root = std::env::var("MLFLOW_DEFAULT_ARTIFACT_ROOT").ok();
            Self::local_with(&uri, root.as_deref(), options)
        } else {
            Err(MlflowError::invalid(format!(
                "Unsupported tracking URI '{uri}'. ru-flow supports http(s):// servers and sqlite:/// databases."
            )))
        }
    }

    /// Connect to a server, such as `http://127.0.0.1:5000`. Nothing is sent yet, so a wrong
    /// address shows up with the first request.
    pub fn remote(url: &str) -> Self {
        let rest = RestStore::new(url);
        MlflowClient {
            tracking: Arc::new(rest.clone()),
            registry: Arc::new(rest.clone()),
            artifacts: Arc::new(ClientArtifactRepo::new(Some(rest.clone()), None)),
            tracking_uri: url.to_string(),
            rest: Some(rest),
            store: None,
        }
    }

    /// Open (and create/initialise if needed) a local MLflow SQLite database.
    /// Artifacts default to `./mlruns` (absolute), as in MLflow.
    pub fn local(sqlite_uri: &str, default_artifact_root: Option<&str>) -> Result<Self> {
        Self::local_with(sqlite_uri, default_artifact_root, StoreOptions::default())
    }

    /// [`local`](Self::local) with settings.
    pub fn local_with(
        sqlite_uri: &str,
        default_artifact_root: Option<&str>,
        options: StoreOptions,
    ) -> Result<Self> {
        let root = match default_artifact_root {
            Some(r) => r.to_string(),
            None => ruflow_store::default_artifact_root()?,
        };
        let store = Arc::new(SqliteStore::open_with(sqlite_uri, &root, options)?);
        Ok(Self::from_sqlite(store, sqlite_uri))
    }

    /// Use a database that is already open. `uri` is the address that it was opened with.
    pub fn from_sqlite(store: Arc<SqliteStore>, uri: &str) -> Self {
        // `mlflow-artifacts:/` roots: use MLFLOW_ARTIFACTS_DESTINATION, else ./mlartifacts next to the DB.
        let proxied = std::env::var_os("MLFLOW_ARTIFACTS_DESTINATION")
            .map(std::path::PathBuf::from)
            .or_else(|| store.path().parent().map(|d| d.join("mlartifacts")))
            .and_then(|p| std::path::absolute(p).ok());
        let tracking_uri = absolute_uri(store.path(), uri);
        MlflowClient {
            tracking: store.clone(),
            registry: store.clone(),
            artifacts: Arc::new(ClientArtifactRepo::of_store(store.clone(), proxied)),
            tracking_uri,
            rest: None,
            store: Some(store),
        }
    }

    /// True for a server, false for a local database.
    pub fn is_remote(&self) -> bool {
        self.rest.is_some()
    }

    /// The local database, or `None` if this is a server.
    pub fn sqlite(&self) -> Option<&Arc<SqliteStore>> {
        self.store.as_ref()
    }

    /// What the user of a local database should know. Empty for a server.
    pub fn notices(&self) -> &[Notice] {
        self.store.as_deref().map_or(&[], SqliteStore::notices)
    }

    /// The schema of a local database, or `None` if it is unknown or this is a server.
    pub fn database_schema(&self) -> Option<MlflowSchema> {
        self.store.as_deref().and_then(SqliteStore::schema)
    }

    // ---------------- experiments ----------------

    /// Return the id of experiment `name`, creating it if needed (restores nothing: a
    /// deleted experiment with that name is an error, as in MLflow).
    pub fn get_or_create_experiment(&self, name: &str) -> Result<String> {
        match self.tracking.get_experiment_by_name(name)? {
            Some(e) if e.lifecycle_stage == LIFECYCLE_DELETED => Err(MlflowError::invalid(format!(
                "Cannot set a deleted experiment '{name}' as the active experiment. You can restore the experiment, or permanently delete the experiment to create a new one."
            ))),
            Some(e) => Ok(e.experiment_id),
            None => self.tracking.create_experiment(name, None, &[]),
        }
    }

    // ---------------- runs ----------------

    /// Start a run with MLflow's standard system tags (user, source name/type).
    pub fn start_run(&self, experiment_id: &str, run_name: Option<&str>) -> Result<ActiveRun> {
        self.start_run_with(experiment_id, run_name, None, &[])
    }

    /// [`start_run`](Self::start_run) inside a parent run and with more tags, which can also
    /// replace the standard ones.
    pub fn start_run_with(
        &self,
        experiment_id: &str,
        run_name: Option<&str>,
        parent_run_id: Option<&str>,
        extra_tags: &[RunTag],
    ) -> Result<ActiveRun> {
        let user = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_else(|_| "unknown".into());
        let source = std::env::args().next().unwrap_or_default();
        let mut tags = vec![
            RunTag::new(tags::USER, &user),
            RunTag::new(tags::SOURCE_NAME, source),
            RunTag::new(tags::SOURCE_TYPE, "LOCAL"),
        ];
        if let Some(p) = parent_run_id {
            tags.push(RunTag::new(tags::PARENT_RUN_ID, p));
        }
        for t in extra_tags {
            tags.retain(|x| x.key != t.key);
            tags.push(t.clone());
        }
        let run = self.tracking.create_run(
            experiment_id,
            Some(&user),
            Some(util::now_ms()),
            &tags,
            run_name,
        )?;
        Ok(ActiveRun {
            client: self.clone(),
            info: run.info,
            ended: false,
        })
    }

    // ---------------- artifacts ----------------

    /// The address where a run keeps its artifacts.
    pub fn run_artifact_root(&self, run_id: &str) -> Result<String> {
        self.tracking
            .get_run(run_id)?
            .info
            .artifact_uri
            .ok_or_else(|| MlflowError::internal(format!("Run '{run_id}' has no artifact URI")))
    }

    /// The files and folders directly in the folder `path` of a run's artifacts, or in their
    /// root. The paths in the answer start at the root.
    pub fn list_artifacts(&self, run_id: &str, path: Option<&str>) -> Result<Vec<FileInfo>> {
        let root = self.run_artifact_root(run_id)?;
        match self.artifacts.list(&root, path) {
            // A remote server without the artifact proxy stores artifacts on its own disk.
            Err(_) if self.rest.is_some() && artifacts::proxied_prefix(&root).is_none() => {
                self.rest.as_ref().unwrap().list_run_artifacts(run_id, path)
            }
            r => r,
        }
    }

    /// Read one artifact of a run into memory.
    pub fn download_artifact(&self, run_id: &str, path: &str) -> Result<Vec<u8>> {
        let root = self.run_artifact_root(run_id)?;
        match self.artifacts.read(&root, path) {
            Err(_) if self.rest.is_some() && artifacts::proxied_prefix(&root).is_none() => self
                .rest
                .as_ref()
                .unwrap()
                .run_artifact_download(run_id, path),
            r => r,
        }
    }

    /// Upload a local file or directory (recursively) under `artifact_path`.
    pub fn log_artifacts_at(
        &self,
        root_uri: &str,
        local: &Path,
        artifact_path: Option<&str>,
    ) -> Result<()> {
        let base = artifact_path.unwrap_or("").trim_matches('/').to_string();
        if local.is_dir() {
            let mut stack = vec![(local.to_path_buf(), base)];
            while let Some((dir, rel)) = stack.pop() {
                for entry in std::fs::read_dir(&dir)? {
                    let entry = entry?;
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let child_rel = if rel.is_empty() {
                        name
                    } else {
                        format!("{rel}/{name}")
                    };
                    if entry.file_type()?.is_dir() {
                        stack.push((entry.path(), child_rel));
                    } else {
                        let data = std::fs::read(entry.path())?;
                        self.artifacts.write(root_uri, &child_rel, &data)?;
                    }
                }
            }
            Ok(())
        } else {
            let name = local
                .file_name()
                .ok_or_else(|| MlflowError::invalid(format!("Not a file: {}", local.display())))?
                .to_string_lossy()
                .into_owned();
            let rel = if base.is_empty() {
                name
            } else {
                format!("{base}/{name}")
            };
            let data = std::fs::read(local)?;
            self.artifacts.write(root_uri, &rel, &data)
        }
    }
}

/// A run being logged to. Ends itself (FINISHED, or FAILED while panicking) when dropped,
/// mirroring Python's `with mlflow.start_run():` block.
pub struct ActiveRun {
    client: MlflowClient,
    /// The run as it was when it started.
    pub info: RunInfo,
    ended: bool,
}

impl ActiveRun {
    /// The id of the run.
    pub fn id(&self) -> &str {
        &self.info.run_id
    }

    /// The address where the run keeps its artifacts.
    pub fn artifact_root(&self) -> &str {
        self.info.artifact_uri.as_deref().unwrap_or("")
    }

    /// Log one parameter. Its value can't change afterwards.
    pub fn log_param(&self, key: &str, value: impl ToString) -> Result<()> {
        self.client
            .tracking
            .log_param(self.id(), &Param::new(key, value.to_string()))
    }

    /// Log several parameters in one request.
    pub fn log_params<K: AsRef<str>, V: ToString>(
        &self,
        params: impl IntoIterator<Item = (K, V)>,
    ) -> Result<()> {
        let ps: Vec<Param> = params
            .into_iter()
            .map(|(k, v)| Param::new(k.as_ref(), v.to_string()))
            .collect();
        self.client.tracking.log_batch(self.id(), &[], &ps, &[])
    }

    /// Add a value to the history of a metric. Without a step, it's step 0.
    pub fn log_metric(&self, key: &str, value: f64, step: Option<i64>) -> Result<()> {
        self.client.tracking.log_metric(
            self.id(),
            &Metric::new(key, value, util::now_ms(), step.unwrap_or(0)),
        )
    }

    /// Log several metrics of the same step in one request.
    pub fn log_metrics<K: AsRef<str>>(
        &self,
        metrics: impl IntoIterator<Item = (K, f64)>,
        step: Option<i64>,
    ) -> Result<()> {
        let ts = util::now_ms();
        let ms: Vec<Metric> = metrics
            .into_iter()
            .map(|(k, v)| Metric::new(k.as_ref(), v, ts, step.unwrap_or(0)))
            .collect();
        self.client.tracking.log_batch(self.id(), &ms, &[], &[])
    }

    /// Set a tag, or replace its value.
    pub fn set_tag(&self, key: &str, value: impl ToString) -> Result<()> {
        self.client
            .tracking
            .set_tag(self.id(), &RunTag::new(key, value.to_string()))
    }

    /// Set the description at the top of the run's page. It can contain Markdown.
    pub fn set_description(&self, text: &str) -> Result<()> {
        self.set_tag(tags::NOTE, text)
    }

    /// Save `text` as the artifact `artifact_file`, such as `notes/readme.txt`.
    pub fn log_text(&self, text: &str, artifact_file: &str) -> Result<()> {
        self.client
            .artifacts
            .write(self.artifact_root(), artifact_file, text.as_bytes())
    }

    /// Save `value` as the JSON artifact `artifact_file`.
    pub fn log_dict(&self, value: &serde_json::Value, artifact_file: &str) -> Result<()> {
        let s = serde_json::to_string_pretty(value)?;
        self.log_text(&s, artifact_file)
    }

    /// Upload a local file, or everything in a local folder, into the folder `artifact_path`
    /// of the artifacts, or into their root.
    pub fn log_artifact(&self, local: &Path, artifact_path: Option<&str>) -> Result<()> {
        self.client
            .log_artifacts_at(self.artifact_root(), local, artifact_path)
    }

    /// Note that the run used a dataset. `context` says what for, such as `training`.
    pub fn log_input(&self, dataset: Dataset, context: Option<&str>) -> Result<()> {
        let tags = context
            .map(|c| {
                vec![InputTag {
                    key: tags::DATASET_CONTEXT.into(),
                    value: c.into(),
                }]
            })
            .unwrap_or_default();
        self.client
            .tracking
            .log_inputs(self.id(), &[DatasetInput { tags, dataset }], &[])
    }

    /// End the run with the given status (FINISHED / FAILED / KILLED).
    pub fn end(mut self, status: &str) -> Result<RunInfo> {
        self.ended = true;
        self.client.tracking.update_run_info(
            &self.info.run_id,
            Some(status),
            Some(util::now_ms()),
            None,
        )
    }
}

impl Drop for ActiveRun {
    fn drop(&mut self) {
        if !self.ended {
            let status = if std::thread::panicking() {
                "FAILED"
            } else {
                "FINISHED"
            };
            if let Err(e) = self.client.tracking.update_run_info(
                &self.info.run_id,
                Some(status),
                Some(util::now_ms()),
                None,
            ) {
                log::warn!("failed to end run {}: {e}", self.info.run_id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_fluent_flow() {
        let dir = tempfile::tempdir().unwrap();
        let db = format!("sqlite:///{}", dir.path().join("mlflow.db").display());
        let root = dir.path().join("mlruns");
        let c = MlflowClient::local(&db, Some(root.to_str().unwrap())).unwrap();
        let exp = c.get_or_create_experiment("demo").unwrap();
        assert_eq!(exp, c.get_or_create_experiment("demo").unwrap());
        let run_id = {
            let run = c.start_run(&exp, Some("first")).unwrap();
            run.log_param("lr", 0.01).unwrap();
            for s in 0..5 {
                run.log_metric("loss", 1.0 / (s as f64 + 1.0), Some(s))
                    .unwrap();
            }
            run.log_text("hello", "notes/readme.txt").unwrap();
            run.id().to_string()
        };
        let r = c.tracking.get_run(&run_id).unwrap();
        assert_eq!(r.info.status, "FINISHED");
        assert_eq!(r.param("lr"), Some("0.01"));
        assert_eq!(
            c.download_artifact(&run_id, "notes/readme.txt").unwrap(),
            b"hello"
        );
        let files = c.list_artifacts(&run_id, None).unwrap();
        assert_eq!(files[0].path, "notes");
        assert!(files[0].is_dir);
    }
}
