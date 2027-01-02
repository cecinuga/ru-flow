//! The working folder belongs to the whole process, so this file has only one test.

use ruflow_client::MlflowClient;
use ruflow_store::SqliteStore;
use std::env::{current_dir, set_current_dir};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[test]
fn an_open_database_stays_the_same_after_a_change_of_folder() {
    let start = current_dir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();

    set_current_dir(&first).unwrap();
    let client = MlflowClient::new(Some("sqlite:///mlflow.db")).unwrap();
    client
        .tracking
        .create_experiment("mine", None, &[])
        .unwrap();
    let store = SqliteStore::open("sqlite:///store.db", "mlflow-artifacts:/").unwrap();
    let store_path = current_dir().unwrap().join("store.db");

    set_current_dir(&second).unwrap();
    // One call at a time would reuse the connection from before the change. Calls at the same
    // time need new ones.
    let end = Instant::now() + Duration::from_millis(300);
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                while Instant::now() < end {
                    let found = client.tracking.get_experiment_by_name("mine").unwrap();
                    assert!(found.is_some());
                }
            });
        }
    });

    // The address is that of the open file, not of a file with that name in the new folder.
    let wrapped = MlflowClient::from_sqlite(Arc::new(store), "sqlite:///store.db");
    let store_path = store_path.to_str().unwrap();
    let expected = if cfg!(windows) {
        store_path.replace('\\', "/")
    } else {
        store_path.to_string()
    };
    assert_eq!(wrapped.tracking_uri, format!("sqlite:///{expected}"));

    assert_eq!(std::fs::read_dir(&second).unwrap().count(), 0);
    // Windows can't delete the working folder.
    set_current_dir(start).unwrap();
}
