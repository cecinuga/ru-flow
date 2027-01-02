//! What a client says about the schema of the database that it opened.

use ruflow_client::{DriveKind, MlflowClient, MlflowSchema, NoticeKind, StoreOptions};
use ruflow_core::ErrorCode;
use ruflow_store::SqliteStore;
use std::path::{Path, PathBuf};

fn new_db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("mlflow.db");
    (dir, db)
}

/// Names the kind of drive, so that the machine that runs the tests can't add a notice.
fn options() -> StoreOptions {
    StoreOptions::default().drive(DriveKind::Local)
}

fn open(db: &Path, options: StoreOptions) -> MlflowClient {
    MlflowClient::new_with(Some(&format!("sqlite:///{}", db.display())), options).unwrap()
}

#[test]
fn client_knows_the_schema_of_a_local_database() {
    for &schema in MlflowSchema::ALL {
        let (_dir, db) = new_db();
        let created = open(&db, options().new_db_schema(schema));
        // The second client asks for the default, but the file stays what it is.
        for client in [created, open(&db, options())] {
            assert_eq!(client.database_schema(), Some(schema));
            assert_eq!(client.notices(), []);
        }
    }
}

#[test]
fn client_has_the_notices_of_a_local_database() {
    let (_dir, db) = new_db();
    drop(open(&db, options()));
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "UPDATE alembic_version SET version_num = '0123456789ab'",
            [],
        )
        .unwrap();

    let client = open(&db, options());
    assert_eq!(client.database_schema(), None);
    assert_eq!(client.notices().len(), 1, "{:?}", client.notices());
    assert_eq!(client.notices()[0].kind, NoticeKind::UnknownSchema);
    let store = SqliteStore::open_with(db.to_str().unwrap(), "mlruns", options()).unwrap();
    assert_eq!(client.notices(), store.notices());
    let refused = client.tracking.create_experiment("new", None, &[]);
    assert_eq!(refused.unwrap_err().code, ErrorCode::PermissionDenied);
}

// Guard: also passes before the fix.
#[test]
fn client_of_a_server_knows_no_schema_and_has_no_notices() {
    let client = MlflowClient::new_with(Some("http://127.0.0.1:9"), options()).unwrap();
    assert_eq!(client.database_schema(), None);
    assert_eq!(client.notices(), []);
}
