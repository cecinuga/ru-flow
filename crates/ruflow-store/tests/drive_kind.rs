//! Which kind of drive holds a file, as the operating system tells it.

use ruflow_store::{drive_kind, DriveKind};
use std::path::Path;

// Guard: also passes before the fix.
#[test]
fn a_temporary_folder_is_local() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mlflow.db");
    std::fs::write(&file, "").unwrap();
    // On Windows this one starts with `\\?\`, like a network path, but it's an ordinary disk.
    let canonical = file.canonicalize().unwrap();
    let missing = dir.path().join("not/made/yet/mlflow.db");
    for path in [dir.path(), &file, &canonical, &missing] {
        assert_eq!(drive_kind(path), DriveKind::Local, "{}", path.display());
    }
}

// Guard: also passes before the fix.
#[test]
fn a_relative_path_counts_from_the_current_folder() {
    let here = drive_kind(&std::env::current_dir().unwrap());
    // The first one is the default of `ruflow server`. Its parent is an empty path.
    for path in ["no-such-file.db", "no/such/folder/mlflow.db", "."] {
        assert_eq!(drive_kind(Path::new(path)), here, "{path}");
    }
}

// Guard: also passes before the fix.
#[cfg(target_os = "linux")]
#[test]
fn tmpfs_is_local() {
    let shm = Path::new("/dev/shm");
    if shm.is_dir() {
        assert_eq!(drive_kind(shm), DriveKind::Local);
    }
}

/// `/proc` stands for every type that ru-flow has never heard of: calling it local would be a guess.
#[cfg(target_os = "linux")]
#[test]
fn a_type_that_is_not_recognized_is_unknown() {
    let dir = tempfile::tempdir().unwrap();
    // The link is on a local disk, the file isn't.
    let link = dir.path().join("mlflow.db");
    std::os::unix::fs::symlink("/proc/version", &link).unwrap();
    for path in [
        Path::new("/proc"),
        // The nearest folder that exists is `/proc`, not `/`.
        Path::new("/proc/no/such/folder/mlflow.db"),
        &link,
    ] {
        assert_eq!(drive_kind(path), DriveKind::Unknown, "{}", path.display());
    }
}

#[cfg(windows)]
#[test]
fn unc_paths_are_network() {
    for path in [
        r"\\localhost\no-such-share\team\mlflow.db",
        r"\\?\UNC\localhost\no-such-share\mlflow.db",
        // How the path arrives from `sqlite://///localhost/no-such-share/mlflow.db`.
        "//localhost/no-such-share/mlflow.db",
    ] {
        assert_eq!(drive_kind(Path::new(path)), DriveKind::Network, "{path}");
    }
}
