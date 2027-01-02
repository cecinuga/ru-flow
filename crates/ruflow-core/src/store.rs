//! Store interfaces: the seam between "what MLflow does" and "where data lives".
//!
//! This mirrors MLflow's Python design (`AbstractStore` with `SqlAlchemyStore`
//! and `RestStore` implementations). In ru-flow:
//! * `ruflow-store` implements these traits on SQLite (+ local filesystem artifacts);
//! * `ruflow-client` implements them over HTTP against any MLflow-compatible server.
//!
//! The desktop UI and the CLI only see `dyn TrackingStore` / `dyn RegistryStore`,
//! so they work identically on a local `mlflow.db` file or on a remote server.

use crate::entities::*;
use crate::error::{MlflowError, Result};
use std::collections::BTreeMap;

pub const SEARCH_MAX_RESULTS_DEFAULT: usize = 1000;
pub const SEARCH_MAX_RESULTS_THRESHOLD: usize = 50_000;
pub const GET_METRIC_HISTORY_MAX_RESULTS: usize = 25_000;
pub const SEARCH_TRACES_DEFAULT_MAX_RESULTS: usize = 100;
pub const SEARCH_LOGGED_MODEL_MAX_RESULTS_DEFAULT: usize = 100;
pub const SEARCH_REGISTERED_MODEL_MAX_RESULTS_DEFAULT: usize = 100;
pub const SEARCH_MODEL_VERSION_MAX_RESULTS_DEFAULT: usize = 10_000;

#[derive(Debug, Clone, Default)]
pub struct SearchRuns {
    pub experiment_ids: Vec<String>,
    pub filter: String,
    pub view: ViewType,
    pub max_results: Option<usize>,
    pub order_by: Vec<String>,
    pub page_token: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct SearchExperiments {
    pub view: ViewType,
    pub max_results: Option<usize>,
    pub filter: String,
    pub order_by: Vec<String>,
    pub page_token: Option<String>,
}

/// Which scorers to list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScorerScope {
    /// One experiment. An error if it doesn't exist or is deleted.
    Experiment(String),
    /// Several experiments, without those that don't exist or are deleted.
    Experiments(Vec<String>),
    /// All experiments that aren't deleted.
    AllActive,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LoggedModelOrderBy {
    pub field_name: String,
    pub ascending: bool,
    pub dataset_name: Option<String>,
    pub dataset_digest: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct SearchLoggedModels {
    pub experiment_ids: Vec<String>,
    pub filter: String,
    /// (dataset_name, dataset_digest) filters applied to metric comparisons.
    pub datasets: Vec<(String, Option<String>)>,
    pub max_results: Option<usize>,
    pub order_by: Vec<LoggedModelOrderBy>,
    pub page_token: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct CreateLoggedModel {
    pub experiment_id: String,
    pub name: Option<String>,
    pub model_type: Option<String>,
    pub source_run_id: Option<String>,
    pub params: Vec<LoggedModelParameter>,
    pub tags: Vec<LoggedModelTag>,
}

#[derive(Debug, Clone, Default)]
pub struct SearchTraces {
    pub experiment_ids: Vec<String>,
    pub filter: String,
    pub max_results: Option<usize>,
    pub order_by: Vec<String>,
    pub page_token: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct CreateModelVersion {
    pub name: String,
    pub source: String,
    pub run_id: Option<String>,
    pub tags: Vec<ModelVersionTag>,
    pub run_link: Option<String>,
    pub description: Option<String>,
    pub model_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct SearchRegistry {
    pub filter: String,
    pub max_results: Option<usize>,
    pub order_by: Vec<String>,
    pub page_token: Option<String>,
}

/// Tracking: experiments, runs, metrics, datasets, logged models, traces.
pub trait TrackingStore: Send + Sync {
    // ----- experiments -----
    fn create_experiment(
        &self,
        name: &str,
        artifact_location: Option<&str>,
        tags: &[ExperimentTag],
    ) -> Result<String>;
    fn get_experiment(&self, experiment_id: &str) -> Result<Experiment>;
    fn get_experiment_by_name(&self, name: &str) -> Result<Option<Experiment>>;
    fn search_experiments(&self, req: &SearchExperiments) -> Result<Page<Experiment>>;
    fn delete_experiment(&self, experiment_id: &str) -> Result<()>;
    fn restore_experiment(&self, experiment_id: &str) -> Result<()>;
    fn rename_experiment(&self, experiment_id: &str, new_name: &str) -> Result<()>;
    fn set_experiment_tag(&self, experiment_id: &str, tag: &ExperimentTag) -> Result<()>;
    fn delete_experiment_tag(&self, experiment_id: &str, key: &str) -> Result<()>;

    // ----- runs -----
    fn create_run(
        &self,
        experiment_id: &str,
        user_id: Option<&str>,
        start_time: Option<i64>,
        tags: &[RunTag],
        run_name: Option<&str>,
    ) -> Result<Run>;
    fn get_run(&self, run_id: &str) -> Result<Run>;
    fn update_run_info(
        &self,
        run_id: &str,
        status: Option<&str>,
        end_time: Option<i64>,
        run_name: Option<&str>,
    ) -> Result<RunInfo>;
    fn delete_run(&self, run_id: &str) -> Result<()>;
    fn restore_run(&self, run_id: &str) -> Result<()>;
    fn log_batch(
        &self,
        run_id: &str,
        metrics: &[Metric],
        params: &[Param],
        tags: &[RunTag],
    ) -> Result<()>;
    fn delete_tag(&self, run_id: &str, key: &str) -> Result<()>;
    fn get_metric_history(
        &self,
        run_id: &str,
        key: &str,
        max_results: Option<usize>,
        page_token: Option<&str>,
    ) -> Result<Page<Metric>>;
    fn get_metric_history_bulk_interval(
        &self,
        run_ids: &[String],
        key: &str,
        start_step: Option<i64>,
        end_step: Option<i64>,
        max_results: Option<usize>,
    ) -> Result<Vec<MetricWithRunId>>;
    fn search_runs(&self, req: &SearchRuns) -> Result<Page<Run>>;
    fn log_inputs(
        &self,
        run_id: &str,
        datasets: &[DatasetInput],
        models: &[ModelInput],
    ) -> Result<()>;
    fn log_outputs(&self, run_id: &str, models: &[ModelOutput]) -> Result<()>;
    fn search_datasets(&self, experiment_ids: &[String]) -> Result<Vec<DatasetSummary>>;

    fn log_metric(&self, run_id: &str, metric: &Metric) -> Result<()> {
        self.log_batch(run_id, std::slice::from_ref(metric), &[], &[])
    }
    fn log_param(&self, run_id: &str, param: &Param) -> Result<()> {
        self.log_batch(run_id, &[], std::slice::from_ref(param), &[])
    }
    fn set_tag(&self, run_id: &str, tag: &RunTag) -> Result<()> {
        self.log_batch(run_id, &[], &[], std::slice::from_ref(tag))
    }

    // ----- logged models (MLflow 3) -----
    fn create_logged_model(&self, req: &CreateLoggedModel) -> Result<LoggedModel>;
    fn get_logged_model(&self, model_id: &str) -> Result<LoggedModel>;
    fn finalize_logged_model(
        &self,
        model_id: &str,
        status: LoggedModelStatus,
    ) -> Result<LoggedModel>;
    fn delete_logged_model(&self, model_id: &str) -> Result<()>;
    fn set_logged_model_tags(&self, model_id: &str, tags: &[LoggedModelTag])
        -> Result<LoggedModel>;
    fn delete_logged_model_tag(&self, model_id: &str, key: &str) -> Result<()>;
    fn log_logged_model_params(
        &self,
        model_id: &str,
        params: &[LoggedModelParameter],
    ) -> Result<()>;
    fn search_logged_models(&self, req: &SearchLoggedModels) -> Result<Page<LoggedModel>>;

    // ----- traces (MLflow 3) -----
    fn start_trace(&self, info: &TraceInfo) -> Result<TraceInfo>;
    fn get_trace_info(&self, trace_id: &str) -> Result<TraceInfo>;
    fn search_traces(&self, req: &SearchTraces) -> Result<Page<TraceInfo>>;
    fn set_trace_tag(&self, trace_id: &str, key: &str, value: &str) -> Result<()>;
    fn delete_trace_tag(&self, trace_id: &str, key: &str) -> Result<()>;
    fn delete_traces(
        &self,
        experiment_id: &str,
        max_timestamp_millis: Option<i64>,
        max_traces: Option<usize>,
        trace_ids: &[String],
    ) -> Result<usize>;
    fn log_spans(&self, experiment_id: &str, spans: &[SpanRecord]) -> Result<()>;
    fn get_trace(&self, trace_id: &str) -> Result<Trace>;
    fn link_traces_to_run(&self, _trace_ids: &[String], _run_id: &str) -> Result<()> {
        Err(MlflowError::not_implemented("link_traces_to_run"))
    }

    // ----- scorers (judges) -----
    /// Adds a version, and the scorer itself if it is new.
    fn register_scorer(
        &self,
        _experiment_id: &str,
        _name: &str,
        _serialized_scorer: &str,
    ) -> Result<ScorerVersion> {
        Err(MlflowError::not_implemented("register_scorer"))
    }
    /// The latest version of each scorer, by experiment and name.
    fn list_scorers(&self, _scope: &ScorerScope) -> Result<Vec<ScorerVersion>> {
        Err(MlflowError::not_implemented("list_scorers"))
    }
    /// All versions, the oldest first.
    fn list_scorer_versions(
        &self,
        _experiment_id: &str,
        _name: &str,
    ) -> Result<Vec<ScorerVersion>> {
        Err(MlflowError::not_implemented("list_scorer_versions"))
    }
    /// The latest version if `version` is `None`.
    fn get_scorer(
        &self,
        _experiment_id: &str,
        _name: &str,
        _version: Option<i64>,
    ) -> Result<ScorerVersion> {
        Err(MlflowError::not_implemented("get_scorer"))
    }
    /// The whole scorer if `version` is `None`.
    fn delete_scorer(
        &self,
        _experiment_id: &str,
        _name: &str,
        _version: Option<i64>,
    ) -> Result<()> {
        Err(MlflowError::not_implemented("delete_scorer"))
    }
    /// Sets and deletes tags in one step: either all of it happens or nothing.
    fn update_scorer_tags(
        &self,
        _experiment_id: &str,
        _name: &str,
        _tags: &BTreeMap<String, String>,
        _delete_keys: &[String],
    ) -> Result<()> {
        Err(MlflowError::not_implemented("update_scorer_tags"))
    }
    /// The settings of those scorers that have any.
    fn get_online_scoring_configs(
        &self,
        _scorer_ids: &[String],
    ) -> Result<Vec<OnlineScoringConfig>> {
        Err(MlflowError::not_implemented("get_online_scoring_configs"))
    }
    /// Replaces the scorer's settings.
    fn set_online_scoring_config(
        &self,
        _experiment_id: &str,
        _name: &str,
        _sample_rate: f64,
        _filter_string: Option<&str>,
    ) -> Result<OnlineScoringConfig> {
        Err(MlflowError::not_implemented("set_online_scoring_config"))
    }
}

/// Model registry: registered models, versions, stages, aliases, tags, webhooks.
pub trait RegistryStore: Send + Sync {
    fn create_registered_model(
        &self,
        name: &str,
        tags: &[RegisteredModelTag],
        description: Option<&str>,
    ) -> Result<RegisteredModel>;
    fn rename_registered_model(&self, name: &str, new_name: &str) -> Result<RegisteredModel>;
    fn update_registered_model(
        &self,
        name: &str,
        description: Option<&str>,
    ) -> Result<RegisteredModel>;
    fn delete_registered_model(&self, name: &str) -> Result<()>;
    fn get_registered_model(&self, name: &str) -> Result<RegisteredModel>;
    fn search_registered_models(&self, req: &SearchRegistry) -> Result<Page<RegisteredModel>>;
    fn get_latest_versions(&self, name: &str, stages: &[String]) -> Result<Vec<ModelVersion>>;
    fn set_registered_model_tag(&self, name: &str, tag: &RegisteredModelTag) -> Result<()>;
    fn delete_registered_model_tag(&self, name: &str, key: &str) -> Result<()>;

    fn create_model_version(&self, req: &CreateModelVersion) -> Result<ModelVersion>;
    fn update_model_version(
        &self,
        name: &str,
        version: &str,
        description: Option<&str>,
    ) -> Result<ModelVersion>;
    fn transition_model_version_stage(
        &self,
        name: &str,
        version: &str,
        stage: &str,
        archive_existing_versions: bool,
    ) -> Result<ModelVersion>;
    fn delete_model_version(&self, name: &str, version: &str) -> Result<()>;
    fn get_model_version(&self, name: &str, version: &str) -> Result<ModelVersion>;
    fn get_model_version_download_uri(&self, name: &str, version: &str) -> Result<String>;
    fn search_model_versions(&self, req: &SearchRegistry) -> Result<Page<ModelVersion>>;
    fn set_model_version_tag(&self, name: &str, version: &str, tag: &ModelVersionTag)
        -> Result<()>;
    fn delete_model_version_tag(&self, name: &str, version: &str, key: &str) -> Result<()>;

    fn set_registered_model_alias(&self, name: &str, alias: &str, version: &str) -> Result<()>;
    fn delete_registered_model_alias(&self, name: &str, alias: &str) -> Result<()>;
    fn get_model_version_by_alias(&self, name: &str, alias: &str) -> Result<ModelVersion>;

    // ----- webhooks -----
    fn create_webhook(&self, _w: &Webhook) -> Result<Webhook> {
        Err(MlflowError::not_implemented("webhooks"))
    }
    fn get_webhook(&self, _id: &str) -> Result<Webhook> {
        Err(MlflowError::not_implemented("webhooks"))
    }
    fn list_webhooks(
        &self,
        _max_results: Option<usize>,
        _page_token: Option<&str>,
    ) -> Result<Page<Webhook>> {
        Err(MlflowError::not_implemented("webhooks"))
    }
    fn update_webhook(&self, _w: &Webhook) -> Result<Webhook> {
        Err(MlflowError::not_implemented("webhooks"))
    }
    fn delete_webhook(&self, _id: &str) -> Result<()> {
        Err(MlflowError::not_implemented("webhooks"))
    }
}

/// Artifact storage addressed by an artifact root URI plus a relative path.
pub trait ArtifactRepo: Send + Sync {
    /// List the direct children of `path` (or of the root when `None`).
    fn list(&self, root_uri: &str, path: Option<&str>) -> Result<Vec<FileInfo>>;
    /// Read a whole file (callers should bound sizes; the server streams instead).
    fn read(&self, root_uri: &str, path: &str) -> Result<Vec<u8>>;
    /// Write a file, creating parent directories.
    fn write(&self, root_uri: &str, path: &str, data: &[u8]) -> Result<()>;
    /// Delete a file or directory (or the whole root when `None`).
    fn delete(&self, root_uri: &str, path: Option<&str>) -> Result<()>;
}
