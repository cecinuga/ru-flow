//! The working folder belongs to the whole process, so this file has only one test.

use ruflow_client::{MlflowClient, StoreOptions};
use ruflow_core::error::Result;
use ruflow_store::SqliteStore;
use std::env::{current_dir, set_current_dir};
use std::sync::Arc;

/// The address of a file in the working folder.
fn address_here(file: &str) -> String {
    let path = current_dir().unwrap().join(file);
    let path = path.to_str().unwrap();
    if cfg!(windows) {
        format!("sqlite:///{}", path.replace('\\', "/"))
    } else {
        format!("sqlite:///{path}")
    }
}

type Open = fn() -> Result<MlflowClient>;

const OPENERS: &[(&str, Open)] = &[
    ("mlflow.db", || MlflowClient::new(None)),
    ("new.db", || MlflowClient::new(Some("sqlite:///new.db"))),
    ("new_with.db", || {
        MlflowClient::new_with(Some("sqlite:///new_with.db"), StoreOptions::default())
    }),
    ("data/local.db", || {
        MlflowClient::local("sqlite:///data/local.db", None)
    }),
    ("local_with.db", || {
        MlflowClient::local_with("sqlite:///local_with.db", None, StoreOptions::default())
    }),
    ("from_sqlite.db", || {
        let uri = "sqlite:///from_sqlite.db";
        let store = SqliteStore::open(uri, "mlflow-artifacts:/")?;
        Ok(MlflowClient::from_sqlite(Arc::new(store), uri))
    }),
    ("path.db", || MlflowClient::local("path.db", None)),
    // MLflow reads the settings, so they stay behind the path.
    ("settings.db?timeout=60", || {
        MlflowClient::new(Some("sqlite:///settings.db?timeout=60"))
    }),
    #[cfg(unix)]
    ("link/linked.db", || {
        MlflowClient::new(Some("sqlite:///link/linked.db"))
    }),
    #[cfg(windows)]
    ("data/backslash.db", || {
        MlflowClient::new(Some("sqlite:///data\\backslash.db"))
    }),
    // Without a drive letter, the path still depends on the working folder.
    #[cfg(windows)]
    ("rooted.db", || {
        let here = address_here("rooted.db");
        let (_, rooted) = here.rsplit_once(':').unwrap();
        MlflowClient::new(Some(&format!("sqlite:///{rooted}")))
    }),
];

#[test]
fn relative_addresses_become_absolute_and_lead_back() {
    std::env::remove_var("MLFLOW_TRACKING_URI");
    let start = current_dir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join(if cfg!(windows) {
        "Ada's déjà vu 100%20"
    } else {
        r#"Ada's "déjà" \ vu 100%20"#
    });
    let elsewhere = dir.path().join("elsewhere");
    std::fs::create_dir(&home).unwrap();
    std::fs::create_dir(&elsewhere).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&elsewhere, home.join("link")).unwrap();

    set_current_dir(&home).unwrap();
    let mut expected = Vec::new();
    let mut addresses = Vec::new();
    for (file, open) in OPENERS {
        let client = open().unwrap();
        client.tracking.create_experiment(file, None, &[]).unwrap();
        expected.push(address_here(file));
        addresses.push(client.tracking_uri);
    }
    assert_eq!(addresses, expected);

    // As another program would do it, started in another folder.
    set_current_dir(dir.path()).unwrap();
    for ((file, _), uri) in OPENERS.iter().zip(&addresses) {
        let client = MlflowClient::new(Some(uri)).unwrap();
        let found = client.tracking.get_experiment_by_name(file).unwrap();
        assert!(found.is_some(), "{uri} is another database");
        assert_eq!(&client.tracking_uri, uri);
    }
    // Windows can't delete the working folder.
    set_current_dir(start).unwrap();
}
