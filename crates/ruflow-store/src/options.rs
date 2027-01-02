//! How to open a database, and what its user should know about it.

use ruflow_core::error::MlflowError;
use std::fmt;
use std::str::FromStr;

/// An MLflow version whose database schema ru-flow reads and writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum MlflowSchema {
    /// MLflow 3.18.2. MLflow 3.19.0 converts such a database when it opens it.
    V3_18_2,
    /// MLflow 3.19.0. MLflow 3.18.2 refuses such a database.
    #[default]
    V3_19_0,
}

impl MlflowSchema {
    /// Every schema that this version of ru-flow knows, oldest first.
    pub const ALL: &'static [MlflowSchema] = &[MlflowSchema::V3_18_2, MlflowSchema::V3_19_0];

    /// The MLflow version, such as `3.19.0`.
    pub fn version(self) -> &'static str {
        match self {
            MlflowSchema::V3_18_2 => "3.18.2",
            MlflowSchema::V3_19_0 => "3.19.0",
        }
    }

    /// What MLflow writes into the table `alembic_version`.
    pub fn revision(self) -> &'static str {
        match self {
            MlflowSchema::V3_18_2 => "f4a9b2c7d1e6",
            MlflowSchema::V3_19_0 => "a8f7c2d654e9",
        }
    }

    /// The schema with this [`revision`](Self::revision), if ru-flow knows it.
    pub fn from_revision(revision: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|s| s.revision() == revision)
    }

    /// The versions of [`ALL`](Self::ALL) as text, such as `3.18.2 and 3.19.0`.
    pub fn known_versions() -> String {
        let known: Vec<_> = Self::ALL.iter().map(|s| s.version()).collect();
        known.join(" and ")
    }
}

impl fmt::Display for MlflowSchema {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.version())
    }
}

impl FromStr for MlflowSchema {
    type Err = MlflowError;

    fn from_str(s: &str) -> Result<Self, MlflowError> {
        Self::ALL
            .iter()
            .copied()
            .find(|v| v.version() == s)
            .ok_or_else(|| {
                MlflowError::invalid(format!(
                    "Unknown MLflow schema '{s}'. ru-flow knows {}",
                    Self::known_versions()
                ))
            })
    }
}

/// Where a database file lives, as far as the operating system can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DriveKind {
    /// In or on this computer.
    Local,
    /// Shared between computers, or reached through a network protocol.
    Network,
    /// The operating system doesn't say. ru-flow is as careful as with a network drive.
    Unknown,
}

/// Settings for [`SqliteStore::open_with`](crate::SqliteStore::open_with).
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct StoreOptions {
    /// The schema of a database that doesn't exist yet. Existing files are never converted.
    pub new_db_schema: MlflowSchema,
    /// Skips the detection of the drive that holds the file.
    pub drive: Option<DriveKind>,
}

impl StoreOptions {
    /// Set the schema of a database that doesn't exist yet.
    pub fn new_db_schema(mut self, schema: MlflowSchema) -> Self {
        self.new_db_schema = schema;
        self
    }

    /// Say what kind of drive holds the file, instead of asking the operating system.
    pub fn drive(mut self, drive: DriveKind) -> Self {
        self.drive = Some(drive);
        self
    }
}

/// What a [`Notice`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum NoticeKind {
    /// The schema isn't one of [`MlflowSchema::ALL`], so the database is read-only.
    UnknownSchema,
    /// The file is on a network drive, or may be.
    NetworkDrive,
}

/// Something that the user of a database should know. It goes to the log, and the desktop
/// app shows it for as long as the database is open.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Notice {
    /// What it is about, for programs.
    pub kind: NoticeKind,
    /// What was found and what to do, for people.
    pub message: String,
}

impl Notice {
    /// A notice with this text.
    pub fn new(kind: NoticeKind, message: impl Into<String>) -> Self {
        Notice {
            kind,
            message: message.into(),
        }
    }
}
