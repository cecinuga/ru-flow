//! SQLite backend, schema-compatible with MLflow 3.18.2 and 3.19.0.
//!
//! ## Why SQLite and why MLflow's exact schema
//! MLflow 3.x defaults to `sqlite:///mlflow.db`. Re-using its schema verbatim
//! means an `mlflow.db` written by Python MLflow can be opened by ru-flow and
//! vice-versa: no migration, no lock-in. A database with another schema opens
//! read-only, because a write could damage it.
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

use crate::options::{MlflowSchema, Notice, NoticeKind, StoreOptions};
use ruflow_core::error::{ErrorCode, MlflowError, Result};
use rusqlite::config::DbConfig;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const SCHEMA_3_18_2: &str = include_str!("../sql/schema_mlflow_3_18_2.sql");
/// Runs after [`SCHEMA_3_18_2`].
const CHANGES_3_19_0: &str = include_str!("../sql/changes_mlflow_3_19_0.sql");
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
    read_only: bool,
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
    /// Leaves the file as it is. [`set_access`](Self::set_access) has to follow.
    fn open_conn(path: &Path) -> Result<Connection> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .db()?;
        // Same pragmas MLflow sets (foreign keys, busy timeout, case-sensitive LIKE),
        // plus a small page cache.
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 20000;
             PRAGMA case_sensitive_like = true;
             PRAGMA synchronous = NORMAL;
             PRAGMA cache_size = -2000;
             PRAGMA temp_store = MEMORY;",
        )
        .db()?;
        Ok(conn)
    }

    /// Separate from [`open_conn`](Self::open_conn), because the journal mode is stored in
    /// the file, and the file of an unknown database must not change.
    fn set_access(conn: &Connection, read_only: bool) -> Result<()> {
        if read_only {
            // Closing the last connection would move a leftover `-wal` file into the database.
            conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
                .db()?;
            conn.execute_batch("PRAGMA query_only = ON;").db()
        } else {
            // WAL for reader/writer concurrency.
            conn.execute_batch("PRAGMA journal_mode = WAL;").db()
        }
    }

    fn get(&self) -> Result<Conn<'_>> {
        let c = self.idle.lock().unwrap().pop();
        let conn = match c {
            Some(c) => c,
            None => {
                let c = Self::open_conn(&self.path)?;
                Self::set_access(&c, self.read_only)?;
                c
            }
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
    /// `None` if the schema is unknown.
    schema: Option<MlflowSchema>,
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
        options: StoreOptions,
    ) -> Result<Self> {
        // Absolute, so the store keeps using this file if the working folder changes later.
        let path = std::path::absolute(sqlite_path_from_uri(uri)?)?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Pool::open_conn(&path)?;
        let (exists, revision) = read_revision(&conn)?;
        let schema = match &revision {
            _ if !exists => Some(options.new_db_schema),
            Some(r) => MlflowSchema::from_revision(r),
            None => None,
        };
        let mut notices = Vec::new();
        if schema.is_none() {
            notices.push(unknown_schema_notice(revision.as_deref(), &path));
        }
        Pool::set_access(&conn, schema.is_none())?;
        let store = SqliteStore {
            pool: Pool {
                path,
                idle: Mutex::new(vec![conn]),
                max_idle: 4,
                read_only: schema.is_none(),
            },
            default_artifact_root: default_artifact_root.trim_end_matches('/').to_string(),
            workspace: DEFAULT_WORKSPACE.to_string(),
            schema,
            notices,
        };
        if !exists {
            store.create_schema(options.new_db_schema)?;
        }
        for n in &store.notices {
            log::warn!("{}", n.message);
        }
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
        self.schema
    }

    /// True if every write is refused, because the schema is unknown.
    pub fn is_read_only(&self) -> bool {
        self.pool.read_only
    }

    /// An error if the database is read-only.
    pub fn check_writable(&self) -> Result<()> {
        if self.is_read_only() {
            return Err(MlflowError::new(
                ErrorCode::PermissionDenied,
                "This database is read-only, because ru-flow doesn't know its schema. Nothing was changed.",
            ));
        }
        Ok(())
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
        self.check_writable()?;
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

    fn create_schema(&self, schema: MlflowSchema) -> Result<()> {
        let now = ruflow_core::util::now_ms();
        let root = self.default_artifact_root.clone();
        self.write(|tx| {
            tx.execute_batch(SCHEMA_3_18_2).db()?;
            if schema == MlflowSchema::V3_19_0 {
                tx.execute_batch(CHANGES_3_19_0).db()?;
            }
            tx.execute("INSERT INTO alembic_version (version_num) VALUES (?1)", [schema.revision()]).db()?;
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

/// Whether MLflow's tables exist, and the revision that `alembic_version` holds.
fn read_revision(c: &Connection) -> Result<(bool, Option<String>)> {
    let mut st = c
        .prepare(
            "SELECT name FROM sqlite_master
             WHERE type = 'table' AND name IN ('experiments', 'alembic_version')",
        )
        .db()?;
    let tables: Vec<String> = st
        .query_map([], |r| r.get(0))
        .db()?
        .collect::<rusqlite::Result<_>>()
        .db()?;
    let has = |name: &str| tables.iter().any(|t| t == name);
    let revision = if has("alembic_version") {
        c.query_row("SELECT version_num FROM alembic_version", [], |r| r.get(0))
            .optional()
            .db()?
    } else {
        None
    };
    Ok((has("experiments"), revision))
}

fn unknown_schema_notice(revision: Option<&str>, path: &Path) -> Notice {
    let found = match revision {
        Some(r) => format!(
            "This database was made by a version of MLflow that ru-flow doesn't know (schema revision {r})."
        ),
        None => "This database doesn't say which version of MLflow made it (it has no schema revision).".into(),
    };
    Notice::new(
        NoticeKind::UnknownSchema,
        format!(
            "{found} ru-flow works with databases of MLflow {}, so it opened this one read-only: \
             you can look at your data, but not change it. \
             If the database is older, make a copy of it, then upgrade it with MLflow {}: \
             `mlflow db upgrade \"sqlite:///{}\"`. If it is newer, update ru-flow.",
            MlflowSchema::known_versions(),
            MlflowSchema::default(),
            path.display()
        ),
    )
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
