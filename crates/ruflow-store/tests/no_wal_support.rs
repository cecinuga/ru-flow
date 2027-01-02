//! A local drive where SQLite doesn't grant WAL. In a file of its own, because the switch
//! below counts for the whole process.
#![cfg(unix)]

use ruflow_core::store::*;
use ruflow_store::{DriveKind, SqliteStore, StoreOptions};
use rusqlite::ffi;

/// WAL needs shared memory. This is SQLite's own file layer without it.
fn use_a_file_layer_without_shared_memory() {
    // SAFETY: the name ends with a zero byte, and SQLite keeps its file layers forever.
    unsafe {
        let layer = ffi::sqlite3_vfs_find(c"unix-dotfile".as_ptr());
        assert!(!layer.is_null());
        assert_eq!(ffi::sqlite3_vfs_register(layer, 1), ffi::SQLITE_OK);
    }
}

// Guard: also passes before the fix.
#[test]
fn a_local_database_works_without_wal() {
    use_a_file_layer_without_shared_memory();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("mlflow.db");
    for name in ["first", "second"] {
        let store = SqliteStore::open_with(
            db.to_str().unwrap(),
            "mlflow-artifacts:/",
            StoreOptions::default().drive(DriveKind::Local),
        )
        .unwrap();
        assert!(store.notices().is_empty());
        store.create_experiment(name, None, &[]).unwrap();
        assert!(store.get_experiment_by_name("first").unwrap().is_some());
    }
    let header = std::fs::read(&db).unwrap();
    assert_eq!(header[18..20], [1, 1], "SQLite granted WAL after all");
}
