//! Databases on network drives: no WAL, a notice for the user, and no lost data.
//!
//! The tests claim that a temporary folder is a network drive.

use ruflow_core::store::*;
use ruflow_core::{ErrorCode, Metric, Result};
use ruflow_store::{drive_kind, DriveKind, Notice, NoticeKind, SqliteStore, StoreOptions};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::sync::Barrier;
use std::time::{Duration, Instant};

const ROLLBACK: [u8; 2] = [1, 1];
const WAL: [u8; 2] = [2, 2];

fn open(db: &Path, drive: DriveKind) -> Result<SqliteStore> {
    SqliteStore::open_with(
        &format!("sqlite:///{}", db.display()),
        "mlflow-artifacts:/",
        StoreOptions::default().drive(drive),
    )
}

/// The journal mode that the file asks of every program that opens it.
fn mode(db: &Path) -> [u8; 2] {
    std::fs::read(db).unwrap()[18..20].try_into().unwrap()
}

/// The path of SQLite's `-wal` or `-shm` file.
fn beside(db: &Path, suffix: &str) -> PathBuf {
    let mut path = db.as_os_str().to_owned();
    path.push(suffix);
    path.into()
}

fn assert_no_wal(db: &Path) {
    assert_eq!(mode(db), ROLLBACK, "{} asks for WAL", db.display());
    for suffix in ["-wal", "-shm"] {
        assert!(!beside(db, suffix).exists(), "the {suffix} file is there");
    }
}

fn add_run(store: &SqliteStore, name: &str) -> String {
    let run = store.create_run("0", None, None, &[], Some(name)).unwrap();
    run.info.run_id
}

fn run_names(store: &SqliteStore) -> Vec<String> {
    let request = SearchRuns {
        experiment_ids: vec!["0".into()],
        ..Default::default()
    };
    let runs = store.search_runs(&request).unwrap().items;
    let mut names: Vec<_> = runs.into_iter().filter_map(|r| r.info.run_name).collect();
    names.sort();
    names
}

fn network_notice(store: &SqliteStore) -> &Notice {
    let [notice] = store.notices() else {
        panic!("expected one notice, got {:?}", store.notices());
    };
    assert_eq!(notice.kind, NoticeKind::NetworkDrive);
    notice
}

// Guard: also passes before the fix.
#[test]
fn a_local_database_still_uses_wal_without_a_notice() {
    let dir = tempfile::tempdir().unwrap();
    let detected = dir.path().join("detected.db");
    assert_eq!(drive_kind(&detected), DriveKind::Local);
    let uri = format!("sqlite:///{}", detected.display());
    let store = SqliteStore::open(&uri, "mlflow-artifacts:/").unwrap();
    assert!(store.notices().is_empty());
    assert_eq!(mode(&detected), WAL);

    let told = dir.path().join("told.db");
    let store = open(&told, DriveKind::Local).unwrap();
    assert!(store.notices().is_empty());
    assert_eq!(mode(&told), WAL);
}

#[test]
fn the_notice_tells_what_to_do_in_plain_words() {
    let dir = tempfile::tempdir().unwrap();
    let network = open(&dir.path().join("network.db"), DriveKind::Network).unwrap();
    let unknown = open(&dir.path().join("unknown.db"), DriveKind::Unknown).unwrap();
    let (network, unknown) = (network_notice(&network), network_notice(&unknown));
    for Notice { message, .. } in [network, unknown] {
        assert!(message.contains("network drive"), "{message}");
        assert!(message.contains("ruflow server"), "{message}");
        for jargon in ["WAL", "journal", "rollback", "synchronous", "PRAGMA"] {
            assert!(!message.contains(jargon), "{jargon} in: {message}");
        }
    }
    let mut words = unknown.message.split(|c: char| !c.is_alphabetic());
    assert!(words.any(|w| w == "may"), "{}", unknown.message);
    assert_ne!(network.message, unknown.message);
}

/// Two stores stand for two programs. Connections that are opened later, because several
/// threads need one at the same time, must not bring WAL back.
#[test]
fn threads_in_two_programs_write_at_the_same_time() {
    const THREADS: usize = 6;
    const RUNS: usize = 4;
    for drive in [DriveKind::Network, DriveKind::Unknown] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("mlflow.db");
        let stores = [open(&db, drive).unwrap(), open(&db, drive).unwrap()];
        assert_no_wal(&db);

        let start = Barrier::new(THREADS);
        std::thread::scope(|scope| {
            for t in 0..THREADS {
                let (store, start) = (&stores[t % 2], &start);
                scope.spawn(move || {
                    start.wait();
                    for r in 0..RUNS {
                        let id = add_run(store, &format!("run-{t}-{r}"));
                        let metrics = [Metric::new("loss", t as f64, 1, r as i64)];
                        store.log_batch(&id, &metrics, &[], &[]).unwrap();
                        let run = store.get_run(&id).unwrap();
                        assert_eq!(run.metric("loss").unwrap().value, t as f64);
                    }
                });
            }
        });

        for store in &stores {
            assert_eq!(run_names(store).len(), THREADS * RUNS);
            network_notice(store);
        }
        assert_no_wal(&db);
    }
}

/// A computer that crashed leaves a `-wal` file with data that isn't in the database yet.
#[test]
fn data_that_is_only_in_the_wal_file_survives() {
    for drive in [DriveKind::Network, DriveKind::Unknown] {
        let dir = tempfile::tempdir().unwrap();
        let (running, db) = (dir.path().join("running.db"), dir.path().join("mlflow.db"));
        let store = open(&running, DriveKind::Local).unwrap();
        add_run(&store, "only-in-the-wal");
        // Copied while it's open: closing it would move the data into the database.
        std::fs::copy(&running, &db).unwrap();
        std::fs::copy(beside(&running, "-wal"), beside(&db, "-wal")).unwrap();
        drop(store);
        let in_the_database = std::fs::read(&db).unwrap();
        assert!(!in_the_database
            .windows(15)
            .any(|part| part == b"only-in-the-wal"));

        let store = open(&db, drive).unwrap();
        assert_eq!(run_names(&store), ["only-in-the-wal"]);
        assert_eq!(mode(&db), ROLLBACK);
        drop(store);
        assert_no_wal(&db);

        // What MLflow finds when it opens the file next.
        let other = Connection::open(&db).unwrap();
        let ask = |sql| other.query_row(sql, [], |row| row.get::<_, String>(0));
        assert_eq!(ask("PRAGMA journal_mode").unwrap(), "delete");
        assert_eq!(ask("PRAGMA integrity_check").unwrap(), "ok");
        assert_eq!(ask("SELECT name FROM runs").unwrap(), "only-in-the-wal");
    }
}

/// The same file, opened by computers that see it on different drives.
#[test]
fn a_database_can_move_between_drives() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("mlflow.db");
    let moves = [
        ("a", DriveKind::Local, WAL),
        ("b", DriveKind::Network, ROLLBACK),
        ("c", DriveKind::Network, ROLLBACK),
        ("d", DriveKind::Local, WAL),
        ("e", DriveKind::Unknown, ROLLBACK),
    ];
    for (i, (name, drive, expected)) in moves.into_iter().enumerate() {
        let store = open(&db, drive).unwrap();
        assert_eq!(mode(&db), expected, "{drive:?}");
        assert_eq!(store.notices().is_empty(), drive == DriveKind::Local);
        add_run(&store, name);
        let names: Vec<_> = moves[..=i].iter().map(|m| m.0).collect();
        assert_eq!(run_names(&store), names);
        drop(store);
        assert_eq!(mode(&db), expected, "{drive:?}, closed");
        for suffix in ["-wal", "-shm"] {
            assert!(!beside(&db, suffix).exists(), "{drive:?} left {suffix}");
        }
    }
}

/// WAL can't be switched off while another program has the file open, whatever it's doing.
/// ru-flow must neither go on in WAL mode, nor harm the other program's data.
#[test]
fn a_file_that_another_program_keeps_in_wal_mode_is_refused() {
    let cases = [
        (DriveKind::Network, ""),
        (DriveKind::Unknown, "BEGIN; SELECT * FROM experiments"),
        (
            DriveKind::Network,
            "BEGIN IMMEDIATE; UPDATE experiments SET last_update_time = 7",
        ),
    ];
    // At the same time, because ru-flow may take a while before it gives up.
    std::thread::scope(|scope| {
        for (drive, doing) in cases {
            scope.spawn(move || refused_while_another_program(drive, doing));
        }
    });
}

fn refused_while_another_program(drive: DriveKind, doing: &str) {
    let rename = |other: &Connection, name: &str| {
        let sql = "UPDATE experiments SET name = ?1 WHERE experiment_id = 0";
        assert_eq!(other.execute(sql, [name]).unwrap(), 1);
    };
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("mlflow.db");
    add_run(&open(&db, DriveKind::Local).unwrap(), "before");
    let other = Connection::open(&db).unwrap();
    rename(&other, "written before");
    other.execute_batch(doing).unwrap();

    let start = Instant::now();
    let Err(error) = open(&db, drive) else {
        panic!("{drive:?}: opened in WAL mode, while another program did '{doing}'");
    };
    let took = start.elapsed();
    assert_eq!(error.code, ErrorCode::TemporarilyUnavailable, "{error}");
    assert!(error.message.contains("another program"), "{error}");
    assert!(took < Duration::from_secs(25), "gave up after {took:?}");

    let name = |store: &SqliteStore| store.get_experiment("0").unwrap().name;
    if !other.is_autocommit() {
        other.execute_batch("COMMIT").unwrap();
    }
    rename(&other, "written after");
    drop(other);
    let store = open(&db, drive).unwrap();
    assert_eq!(name(&store), "written after");
    assert_eq!(run_names(&store), ["before"]);
    drop(store);
    assert_no_wal(&db);
}
