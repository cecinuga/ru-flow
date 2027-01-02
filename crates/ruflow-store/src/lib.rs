//! # ruflow-store
//!
//! Persistent backends for ru-flow:
//! * [`SqliteStore`] — tracking + model registry on SQLite, using MLflow 3.18.2's
//!   exact schema so databases are interchangeable with Python MLflow;
//! * [`LocalArtifactRepo`] — artifacts on the local filesystem.

pub mod artifacts;
mod drive;
mod options;
pub mod sqlite;

pub use artifacts::{default_artifact_root, LocalArtifactRepo};
pub use drive::drive_kind;
pub use options::{DriveKind, MlflowSchema, Notice, NoticeKind, StoreOptions};
pub use sqlite::{append_to_uri_path, sqlite_path_from_uri, SqliteStore};
