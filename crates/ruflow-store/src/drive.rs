//! Asks the operating system what kind of drive a file is on.

use crate::options::DriveKind;
use std::path::Path;

/// The kind of drive that holds `path`, or would hold it if it doesn't exist yet.
pub fn drive_kind(_path: &Path) -> DriveKind {
    DriveKind::Local // not detected yet, see issue #29
}
