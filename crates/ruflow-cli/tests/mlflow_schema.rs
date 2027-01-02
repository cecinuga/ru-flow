//! The command line and the server with databases of MLflow 3.18.2, 3.19.0 and unknown versions.

use ruflow_core::store::{ArtifactRepo, TrackingStore};
use ruflow_core::{ErrorCode, KeyValue};
use ruflow_server::{AppState, ServerConfig};
use ruflow_store::{LocalArtifactRepo, MlflowSchema, NoticeKind, SqliteStore};
use serde_json::{json, Value};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Runs `ruflow` in `dir`, where `mlflow.db` is the default database. `env` is all that it
/// sees of the variables that change what it does.
fn ruflow(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruflow"));
    for (name, _) in std::env::vars_os() {
        let name = name.to_string_lossy();
        if name.starts_with("MLFLOW_") || name.starts_with("RUFLOW_") || name == "RUST_LOG" {
            cmd.env_remove(&*name);
        }
    }
    let mut child = cmd
        .args(args)
        .envs(env.iter().copied())
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(20) {
            child.kill().unwrap();
            let out = child.wait_with_output().unwrap();
            panic!("{args:?} is still running\n{}", text(&out.stderr));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    child.wait_with_output().unwrap()
}

/// With the white space of one line, because the log may break and indent a long message.
fn text(output: &[u8]) -> String {
    one_line(&String::from_utf8_lossy(output))
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---------------------------------------------------------------------------
// --mlflow-schema
// ---------------------------------------------------------------------------

/// Something from every command that can create a database. `server` and `ui` get a port that
/// is taken: they open the database first, then they fail. So no window opens.
fn commands(taken_port: &str) -> Vec<Vec<&str>> {
    let mut all = vec![
        vec!["server", "--port", taken_port],
        vec!["experiments", "create", "-n", "x"],
        vec!["experiments", "search"],
        vec!["runs", "list", "--experiment-id", "0"],
        vec!["artifacts", "list", "--run-id", "x"],
        vec!["gc"],
    ];
    if cfg!(feature = "ui") {
        all.push(vec!["ui", "--serve-port", taken_port]);
    }
    all
}

#[test]
fn every_command_creates_the_database_that_was_asked_for() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    for command in commands(&port) {
        let revision = |option: &[&str], env: &[(&str, &str)]| -> String {
            let dir = tempfile::tempdir().unwrap();
            let out = ruflow(dir.path(), &[&command, option].concat(), env);
            rusqlite::Connection::open(dir.path().join("mlflow.db"))
                .unwrap()
                .query_row("SELECT version_num FROM alembic_version", [], |r| r.get(0))
                .unwrap_or_else(|e| panic!("{command:?}: {e}\n{}", text(&out.stderr)))
        };
        let old = ["--mlflow-schema", "3.18.2"];
        assert_eq!(
            [
                revision(&[], &[]),
                revision(&old, &[]),
                revision(&[], &[("RUFLOW_MLFLOW_SCHEMA", "3.18.2")]),
                // A command line option wins over its variable, as for the other options.
                revision(&old, &[("RUFLOW_MLFLOW_SCHEMA", "3.19.0")]),
            ],
            [
                MlflowSchema::V3_19_0.revision(),
                MlflowSchema::V3_18_2.revision(),
                MlflowSchema::V3_18_2.revision(),
                MlflowSchema::V3_18_2.revision(),
            ],
            "{command:?}"
        );
    }
}

#[test]
fn other_schema_versions_are_usage_errors() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    for command in commands(&port) {
        let option = [&command[..], &["--mlflow-schema", "3.17.0"]].concat();
        for (args, env) in [
            (&option, &[][..]),
            (&command, &[("RUFLOW_MLFLOW_SCHEMA", "3.19")][..]),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let out = ruflow(dir.path(), args, env);
            let err = text(&out.stderr);
            assert_eq!(out.status.code(), Some(2), "{args:?} {env:?}\n{err}");
            assert!(
                err.contains("3.18.2") && err.contains("3.19.0"),
                "{args:?} {env:?}\n{err}"
            );
            assert!(!dir.path().join("mlflow.db").exists(), "{args:?} {env:?}");
        }
    }
}

// ---------------------------------------------------------------------------
// unknown databases
// ---------------------------------------------------------------------------

struct Unknown {
    dir: tempfile::TempDir,
    run: String,
    deleted_run: String,
}

impl Unknown {
    fn store(&self) -> SqliteStore {
        let db = self.dir.path().join("mlflow.db");
        SqliteStore::open(db.to_str().unwrap(), "mlruns").unwrap()
    }

    fn message(&self) -> String {
        let store = self.store();
        let mut all = store.notices().iter();
        let notice = all.find(|n| n.kind == NoticeKind::UnknownSchema);
        one_line(&notice.expect("no notice").message)
    }
}

/// Experiment 1 with a run that has an artifact and a deleted run, and experiment 2, deleted.
fn unknown_db() -> Unknown {
    // A notice may name the file. On a Mac, the temporary folder is behind a link, but a program
    // sees the real path of the folder it runs in. On Windows, the real path starts with `\\?\`.
    let mut temp = std::env::temp_dir();
    if cfg!(not(windows)) {
        temp = temp.canonicalize().unwrap();
    }
    let dir = tempfile::tempdir_in(temp).unwrap();
    let db = dir.path().join("mlflow.db");
    let root = dir.path().join("artifacts");
    let s = SqliteStore::open(db.to_str().unwrap(), root.to_str().unwrap()).unwrap();
    s.create_experiment("exp", None, &[]).unwrap();
    s.create_experiment("gone", None, &[]).unwrap();
    s.delete_experiment("2").unwrap();
    let new_run = || {
        let tags = [KeyValue::new("t", "1")];
        s.create_run("1", None, Some(1), &tags, None).unwrap().info
    };
    let (run, deleted_run) = (new_run(), new_run().run_id);
    s.delete_run(&deleted_run).unwrap();
    LocalArtifactRepo::new(None)
        .write(&run.artifact_uri.unwrap(), "model.txt", b"hi")
        .unwrap();
    drop(s);
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(
            "UPDATE alembic_version SET version_num = '0123456789ab'; PRAGMA journal_mode = DELETE;",
        )
        .unwrap();
    Unknown {
        dir,
        run: run.run_id,
        deleted_run,
    }
}

#[test]
fn server_does_not_start_with_an_unknown_database() {
    let u = unknown_db();
    let out = ruflow(u.dir.path(), &["server", "--port", "0"], &[]);
    let err = text(&out.stderr);
    assert!(!out.status.success(), "{err}");
    assert!(!err.contains("listening on"), "{err}");
    assert!(err.contains(&u.message()), "{err}");
}

#[test]
fn build_state_refuses_an_unknown_database() {
    let u = unknown_db();
    let config = ServerConfig {
        backend_store_uri: u.dir.path().join("mlflow.db").to_str().unwrap().into(),
        artifacts_destination: u.dir.path().join("mlartifacts"),
        ..Default::default()
    };
    let error = ruflow_server::build_state(&config).err();
    assert_eq!(error.map(|e| e.code), Some(ErrorCode::PermissionDenied));
}

#[test]
fn commands_that_write_refuse_an_unknown_database() {
    let u = unknown_db();
    std::fs::write(u.dir.path().join("new.txt"), "hi").unwrap();
    for args in [
        &["experiments", "create", "-n", "new"][..],
        &["experiments", "delete", "-x", "1"],
        &["experiments", "restore", "-x", "2"],
        &["experiments", "rename", "-x", "1", "--new-name", "new"],
        &["runs", "delete", "--run-id", &u.run],
        &["runs", "restore", "--run-id", &u.deleted_run],
        &["gc"],
        &[
            "artifacts",
            "log-artifact",
            "--run-id",
            &u.run,
            "--local-file",
            "new.txt",
        ],
    ] {
        // Without the log, which says read-only too.
        let out = ruflow(u.dir.path(), args, &[("RUST_LOG", "off")]);
        let err = text(&out.stderr);
        assert!(!out.status.success(), "{args:?} worked");
        assert!(err.contains("read-only"), "{args:?}\n{err}");
    }
}

// Guard: also passes before the fix.
#[test]
fn commands_that_read_work_with_an_unknown_database() {
    let u = unknown_db();
    let run = |args: &[&str]| {
        let out = ruflow(u.dir.path(), args, &[]);
        assert!(out.status.success(), "{args:?}\n{}", text(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    };
    assert!(run(&["experiments", "search"]).contains("exp"));
    assert!(run(&["experiments", "csv", "-x", "1"]).contains(&u.run));
    assert!(run(&["runs", "list", "--experiment-id", "1"]).contains(&u.run));
    // Scripts parse this, so nothing else may be in the standard output.
    let described: Value = serde_json::from_str(&run(&["runs", "describe", "--run-id", &u.run]))
        .expect("not only JSON");
    assert_eq!(described["info"]["run_id"], json!(u.run));
    assert!(run(&["artifacts", "list", "-r", &u.run]).contains("model.txt"));
    run(&["artifacts", "download", "-r", &u.run, "-a", "model.txt"]);
    let downloaded = std::fs::read(u.dir.path().join("model.txt")).unwrap();
    assert_eq!(downloaded, b"hi");
}

#[test]
fn a_command_prints_the_notice_once() {
    let u = unknown_db();
    let out = ruflow(u.dir.path(), &["experiments", "search"], &[]);
    let err = text(&out.stderr);
    assert_eq!(err.matches(&u.message()).count(), 1, "{err}");
}

// Guard: also passes before the fix.
#[cfg(feature = "ui")]
#[test]
fn app_opens_an_unknown_database() {
    let u = unknown_db();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let args = ["ui", "--serve-port", &port];
    let out = ruflow(u.dir.path(), &args, &[("RUST_LOG", "off")]);
    // It got as far as the port, which is taken, so that no window opens.
    let err = text(&out.stderr);
    assert!(!out.status.success());
    assert!(!err.contains("read-only"), "{err}");
}

/// What `ruflow ui --serve-port` serves.
fn serve(store: SqliteStore) -> String {
    let state = Arc::new(AppState::from_sqlite(Arc::new(store), None));
    let address = ruflow_server::spawn_background(state, "127.0.0.1", 0).unwrap();
    format!("http://{address}")
}

#[test]
fn rest_api_of_the_app_answers_writes_with_403() {
    let u = unknown_db();
    let url = serve(u.store());
    let get = ureq::get(&format!(
        "{url}/api/2.0/mlflow/runs/get?run_id={run}",
        run = u.run
    ));
    assert_eq!(get.call().unwrap().status(), 200);
    for (path, body) in [
        ("2.0/mlflow/experiments/create", json!({"name": "new"})),
        ("2.0/mlflow/runs/create", json!({"experiment_id": "1"})),
        (
            "2.0/mlflow/runs/log-metric",
            json!({"run_id": u.run, "key": "m", "value": 1.0, "timestamp": 1, "step": 0}),
        ),
        (
            "2.0/mlflow/registered-models/create",
            json!({"name": "new"}),
        ),
    ] {
        let Err(ureq::Error::Status(status, answer)) =
            ureq::post(&format!("{url}/api/{path}")).send_json(body)
        else {
            panic!("{path} was not refused");
        };
        let answer: Value = answer.into_json().unwrap();
        assert_eq!(status, 403, "{path}: {answer}");
        assert_eq!(answer["error_code"], "PERMISSION_DENIED", "{path}");
        let message = answer["message"].as_str().unwrap();
        assert!(message.contains("read-only"), "{path}: {message}");
    }
}

// ---------------------------------------------------------------------------
// the version
// ---------------------------------------------------------------------------

#[test]
fn server_reports_mlflow_3_19_0() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("mlflow.db");
    let url = serve(SqliteStore::open(db.to_str().unwrap(), "mlruns").unwrap());
    let version = ureq::get(&format!("{url}/version")).call().unwrap();
    assert_eq!(version.into_string().unwrap(), "3.19.0");
    assert_eq!(ruflow_core::MLFLOW_COMPAT_VERSION, "3.19.0");
}
