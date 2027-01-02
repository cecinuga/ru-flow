//! SQLite backend, schema-compatible with MLflow 3.18.2.
//!
//! ## Why SQLite and why MLflow's exact schema
//! MLflow 3.x defaults to `sqlite:///mlflow.db`. Re-using its schema verbatim
//! means an `mlflow.db` written by Python MLflow can be opened by ru-flow and
//! vice-versa: no migration, no lock-in.
//!
//! ## Concurrency model
//! SQLite allows many readers and one writer. We enable WAL mode so readers
//! never block the writer, keep a tiny pool of connections (no connection is
//! opened until needed), and run every mutation inside one transaction. All
//! the work is synchronous; the HTTP server calls it from a blocking thread.

mod gc;
mod logged_models;
mod registry;
mod search_sql;
mod traces;
mod tracking;

use crate::options::{MlflowSchema, Notice, StoreOptions};
use ruflow_core::error::{MlflowError, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub(crate) const SCHEMA_SQL: &str = include_str!("../sql/schema_mlflow_3_18_2.sql");
pub const ALEMBIC_HEAD: &str = "f4a9b2c7d1e6";
pub const DEFAULT_WORKSPACE: &str = "default";

/// Convert rusqlite errors into MLflow errors.
pub(crate) trait DbExt<T> {
    fn db(self) -> Result<T>;
}

impl<T> DbExt<T> for rusqlite::Result<T> {
    fn db(self) -> Result<T> {
        self.map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => MlflowError::not_found("No rows returned"),
            rusqlite::Error::SqliteFailure(f, msg)
                if f.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                MlflowError::exists(msg.unwrap_or_else(|| "constraint violation".into()))
            }
            other => MlflowError::internal(format!("Database error: {other}")),
        })
    }
}

/// A minimal connection pool: idle connections are kept in a stack.
struct Pool {
    path: PathBuf,
    idle: Mutex<Vec<Connection>>,
    max_idle: usize,
}

pub(crate) struct Conn<'a> {
    pool: &'a Pool,
    conn: Option<Connection>,
}

impl Deref for Conn<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.conn.as_ref().unwrap()
    }
}

impl DerefMut for Conn<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        self.conn.as_mut().unwrap()
    }
}

impl Drop for Conn<'_> {
    fn drop(&mut self) {
        if let Some(c) = self.conn.take() {
            let mut idle = self.pool.idle.lock().unwrap();
            if idle.len() < self.pool.max_idle {
                idle.push(c);
            }
        }
    }
}

impl Pool {
    fn open_conn(path: &Path) -> Result<Connection> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .db()?;
        // Same pragmas MLflow sets (foreign keys, busy timeout, case-sensitive LIKE),
        // plus WAL for reader/writer concurrency and a small page cache.
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 20000;
             PRAGMA case_sensitive_like = true;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA cache_size = -2000;
             PRAGMA temp_store = MEMORY;",
        )
        .db()?;
        Ok(conn)
    }

    fn get(&self) -> Result<Conn<'_>> {
        let c = self.idle.lock().unwrap().pop();
        let conn = match c {
            Some(c) => c,
            None => Self::open_conn(&self.path)?,
        };
        Ok(Conn {
            pool: self,
            conn: Some(conn),
        })
    }
}

/// The SQLite-backed tracking + registry store.
pub struct SqliteStore {
    pool: Pool,
    pub(crate) default_artifact_root: String,
    pub(crate) workspace: String,
    notices: Vec<Notice>,
}

/// Parse `sqlite:///relative.db`, `sqlite:////abs.db` or a plain path.
pub fn sqlite_path_from_uri(uri: &str) -> Result<PathBuf> {
    if let Some(rest) = uri.strip_prefix("sqlite://") {
        // sqlite:///foo.db -> "/foo.db" -> relative "foo.db"; sqlite:////abs -> "//abs" -> "/abs"
        let rest = rest.strip_prefix('/').unwrap_or(rest);
        let rest = rest.split('?').next().unwrap_or(rest);
        if rest.is_empty() || rest == ":memory:" {
            return Err(MlflowError::invalid(
                "In-memory SQLite is not supported; use a file path",
            ));
        }
        Ok(PathBuf::from(rest))
    } else if uri.contains("://") {
        Err(MlflowError::invalid(format!(
            "Unsupported backend store URI '{uri}'. ru-flow supports sqlite:///<path>"
        )))
    } else {
        Ok(PathBuf::from(uri))
    }
}

impl SqliteStore {
    /// Open (and create/initialize if needed) a store from a `sqlite:///` URI or a path.
    pub fn open(uri: &str, default_artifact_root: &str) -> Result<Self> {
        Self::open_with(uri, default_artifact_root, StoreOptions::default())
    }

    /// [`open`](Self::open) with settings.
    pub fn open_with(
        uri: &str,
        default_artifact_root: &str,
        _options: StoreOptions,
    ) -> Result<Self> {
        // Absolute, so the store keeps using this file if the working folder changes later.
        let path = std::path::absolute(sqlite_path_from_uri(uri)?)?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let store = SqliteStore {
            pool: Pool {
                path,
                idle: Mutex::new(Vec::new()),
                max_idle: 4,
            },
            default_artifact_root: default_artifact_root.trim_end_matches('/').to_string(),
            workspace: DEFAULT_WORKSPACE.to_string(),
            notices: Vec::new(),
        };
        store.init_schema()?;
        Ok(store)
    }

    pub fn path(&self) -> &Path {
        &self.pool.path
    }

    /// What the user of this database should know, such as why it is read-only.
    pub fn notices(&self) -> &[Notice] {
        &self.notices
    }

    /// The schema of the open database, or `None` if ru-flow doesn't know it.
    pub fn schema(&self) -> Option<MlflowSchema> {
        None // not read yet, see issue #28
    }

    /// True if every write is refused, because the schema is unknown.
    pub fn is_read_only(&self) -> bool {
        false
    }

    pub fn default_artifact_root(&self) -> &str {
        &self.default_artifact_root
    }

    pub(crate) fn conn(&self) -> Result<Conn<'_>> {
        self.pool.get()
    }

    /// Run `f` inside an IMMEDIATE transaction (takes the write lock up front,
    /// avoiding deadlock-prone lock upgrades).
    pub(crate) fn write<T>(
        &self,
        f: impl FnOnce(&rusqlite::Transaction) -> Result<T>,
    ) -> Result<T> {
        let mut c = self.conn()?;
        let tx = c
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .db()?;
        let out = f(&tx)?;
        tx.commit().db()?;
        Ok(out)
    }

    /// Run `f` inside a read transaction for a consistent snapshot.
    pub(crate) fn read<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let mut c = self.conn()?;
        let tx = c
            .transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)
            .db()?;
        let out = f(&tx)?;
        tx.commit().db()?;
        Ok(out)
    }

    fn init_schema(&self) -> Result<()> {
        let c = self.conn()?;
        let has_tables: bool = c
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='experiments'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .db()?
            > 0;
        if has_tables {
            let ver: Option<String> = c
                .query_row("SELECT version_num FROM alembic_version", [], |r| r.get(0))
                .optional()
                .unwrap_or(None);
            if ver.as_deref() != Some(ALEMBIC_HEAD) {
                log::warn!(
                    "Database schema revision is {:?}, ru-flow targets MLflow 3.18.2 ({ALEMBIC_HEAD}). \
                     Run `mlflow db upgrade` with MLflow 3.18.2 if you see schema errors.",
                    ver
                );
            }
            return Ok(());
        }
        drop(c);
        let now = ruflow_core::util::now_ms();
        let root = self.default_artifact_root.clone();
        self.write(|tx| {
            tx.execute_batch(SCHEMA_SQL).db()?;
            tx.execute("INSERT INTO alembic_version (version_num) VALUES (?1)", [ALEMBIC_HEAD]).db()?;
            tx.execute(
                "INSERT INTO workspaces (name, description) VALUES (?1, 'Default workspace for legacy resources')",
                [DEFAULT_WORKSPACE],
            )
            .db()?;
            tx.execute(
                "INSERT INTO experiments (experiment_id, name, artifact_location, lifecycle_stage, creation_time, last_update_time, workspace)
                 VALUES (0, 'Default', ?1, 'active', ?2, ?2, ?3)",
                rusqlite::params![append_to_uri_path(&root, "0"), now, DEFAULT_WORKSPACE],
            )
            .db()?;
            Ok(())
        })
    }
}

/// Join a relative path onto a URI or filesystem path with exactly one `/`.
pub fn append_to_uri_path(base: &str, rel: &str) -> String {
    let rel = rel.trim_start_matches('/');
    if base.is_empty() {
        return rel.to_string();
    }
    if base.ends_with('/') {
        format!("{base}{rel}")
    } else {
        format!("{base}/{rel}")
    }
}

/// Placeholders `?,?,?` for an IN list.
pub(crate) fn placeholders(n: usize) -> String {
    let mut s = String::with_capacity(n * 2);
    for i in 0..n {
        if i > 0 {
            s.push(',');
        }
        s.push('?');
    }
    s
}

/// Parse an experiment id string into the integer primary key.
pub(crate) fn parse_exp_id(id: &str) -> Result<i64> {
    id.trim()
        .parse::<i64>()
        .map_err(|_| MlflowError::invalid(format!("Invalid experiment ID: '{id}'")))
}
