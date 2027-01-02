//! # ruflow-core
//!
//! The pure, I/O-free heart of ru-flow:
//! * [`entities`] – MLflow data model with wire-compatible JSON;
//! * [`error`] – MLflow error codes and HTTP status mapping;
//! * [`search`] – the filter / order-by / pagination mini-language;
//! * [`validation`] – MLflow's limits and naming rules;
//! * [`scorers`] – what is inside a stored scorer, and what MLflow refuses in one;
//! * [`store`] – the traits every backend (SQLite, REST) implements.

pub mod entities;
pub mod error;
pub mod names;
pub mod scorers;
pub mod search;
pub mod store;
pub mod util;
pub mod validation;

pub use entities::*;
pub use error::{ErrorCode, MlflowError, Result};
pub use store::*;

/// MLflow version whose API and schema ru-flow reproduces.
pub const MLFLOW_COMPAT_VERSION: &str = "3.19.0";
/// ru-flow's own version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Reserved tag keys (`mlflow/utils/mlflow_tags.py`).
pub mod tags {
    pub const RUN_NAME: &str = "mlflow.runName";
    pub const USER: &str = "mlflow.user";
    pub const SOURCE_NAME: &str = "mlflow.source.name";
    pub const SOURCE_TYPE: &str = "mlflow.source.type";
    pub const SOURCE_GIT_COMMIT: &str = "mlflow.source.git.commit";
    pub const PARENT_RUN_ID: &str = "mlflow.parentRunId";
    pub const NOTE: &str = "mlflow.note.content";
    pub const LOGGED_MODELS: &str = "mlflow.log-model.history";
    pub const DATASET_CONTEXT: &str = "mlflow.data.context";
    pub const PROMPT_IS_PROMPT: &str = "mlflow.prompt.is_prompt";
    pub const TRACE_NAME: &str = "mlflow.traceName";
    pub const ARTIFACT_LOCATION: &str = "mlflow.artifactLocation";
    pub const SPANS_LOCATION: &str = "mlflow.trace.spansLocation";
    pub const EXPERIMENT_TYPE: &str = "mlflow.experimentKind";
}
