//! Databases with the schema of MLflow 3.18.2 and 3.19.0, and with one that ru-flow doesn't know.

use ruflow_core::store::*;
use ruflow_core::*;
use ruflow_store::{DriveKind, MlflowSchema, NoticeKind, SqliteStore, StoreOptions};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread::{self, ThreadId};
use MlflowSchema::{V3_18_2, V3_19_0};

fn new_db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("mlflow.db");
    (dir, db)
}

/// Names the kind of drive, so that the machine that runs the tests can't add a notice.
fn open(db: &Path, new_db_schema: MlflowSchema) -> SqliteStore {
    let options = StoreOptions::default()
        .drive(DriveKind::Local)
        .new_db_schema(new_db_schema);
    SqliteStore::open_with(db.to_str().unwrap(), "mlflow-artifacts:/", options).unwrap()
}

/// Change a closed database with `sql`, and leave it in the journal mode `journal`.
fn change(db: &Path, sql: &str, journal: &str) {
    let c = Connection::open(db).unwrap();
    c.execute_batch(sql).unwrap();
    let mode: String = c
        .query_row(&format!("PRAGMA journal_mode = {journal}"), [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(mode, journal);
}

// ---------------------------------------------------------------------------
// the schema on disk
// ---------------------------------------------------------------------------

/// The schema in the notation of `fixtures/mlflow_schemas.txt`.
fn describe(db: &Path) -> Vec<String> {
    let c = Connection::open(db).unwrap();
    let strings = |sql: &str, arg: &str| -> Vec<String> {
        let mut st = c.prepare(sql).unwrap();
        let rows = st.query_map([arg], |r| r.get(0)).unwrap();
        rows.collect::<rusqlite::Result<_>>().unwrap()
    };
    let mut out = Vec::new();
    for table in strings(
        "SELECT name FROM sqlite_master WHERE type = ?1 AND name NOT LIKE 'sqlite_%'",
        "table",
    ) {
        let mut lines = strings(
            "SELECT 'column ' || name || ' ' || type || iif(\"notnull\", ' not null', '')
                 || ifnull(' default ' || dflt_value, '') || iif(pk, ' key ' || pk, '')
             FROM pragma_table_info(?1)",
            &table,
        );
        // SQLite numbers the indexes of constraints, so those names mean nothing.
        lines.extend(strings(
            "SELECT CASE origin WHEN 'pk' THEN 'primary key' WHEN 'u' THEN 'unique'
                 ELSE 'index ' || name || iif(\"unique\", ' unique', '') END
                 || ' (' || (SELECT group_concat(ifnull(x.name, '?') || iif(x.\"desc\", ' desc', ''), ', ' ORDER BY x.seqno)
                             FROM pragma_index_xinfo(l.name) x WHERE x.key) || ')' || iif(partial, ' partial', '')
             FROM pragma_index_list(?1) l",
            &table,
        ));
        lines.extend(strings(
            "SELECT 'foreign key (' || group_concat(\"from\", ', ' ORDER BY seq) || ') to ' || \"table\"
                 || ' (' || group_concat(ifnull(\"to\", '?'), ', ' ORDER BY seq) || ') on update '
                 || lower(on_update) || ' on delete ' || lower(on_delete)
             FROM pragma_foreign_key_list(?1) GROUP BY id",
            &table,
        ));
        out.extend(lines.into_iter().map(|l| format!("{table} {l}")));
    }
    out.sort();
    out
}

fn revisions(db: &Path) -> Vec<String> {
    let c = Connection::open(db).unwrap();
    let mut st = c
        .prepare("SELECT version_num FROM alembic_version")
        .unwrap();
    let rows = st.query_map([], |r| r.get(0)).unwrap();
    rows.collect::<rusqlite::Result<_>>().unwrap()
}

/// Compare a database with one that MLflow made.
fn assert_made_like_mlflow(db: &Path, schema: MlflowSchema) {
    let wanted: Vec<&str> = include_str!("fixtures/mlflow_schemas.txt")
        .lines()
        .filter_map(|l| match (l.split_at_checked(2)?, schema) {
            (("  ", line), _) | (("+ ", line), V3_19_0) => Some(line),
            _ => None,
        })
        .collect();
    let found = describe(db);
    let missing: Vec<_> = wanted
        .iter()
        .filter(|l| !found.iter().any(|f| f == *l))
        .collect();
    let extra: Vec<_> = found
        .iter()
        .filter(|l| !wanted.contains(&l.as_str()))
        .collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "not the schema of MLflow {schema}\nmissing: {missing:#?}\nextra: {extra:#?}"
    );
    assert_eq!(found.len(), wanted.len(), "something is there twice");
    assert_eq!(revisions(db), [schema.revision()]);
}

// Guard: also passes before the fix.
#[test]
fn new_database_can_have_the_schema_of_3_18_2() {
    let (_dir, db) = new_db();
    open(&db, V3_18_2);
    assert_made_like_mlflow(&db, V3_18_2);
}

#[test]
fn new_database_has_the_schema_of_3_19_0_by_default() {
    let (_dir, db) = new_db();
    SqliteStore::open(db.to_str().unwrap(), "mlflow-artifacts:/").unwrap();
    assert_made_like_mlflow(&db, V3_19_0);
}

// ---------------------------------------------------------------------------
// something of everything that a store holds
// ---------------------------------------------------------------------------

struct Ids {
    experiment: String,
    run: String,
    deleted_experiment: String,
    deleted_run: String,
    logged_model: String,
    webhook: String,
}

fn tag(key: &str) -> KeyValue {
    KeyValue::new(key, "1")
}

fn span(trace_id: &str, span_id: &str) -> SpanRecord {
    SpanRecord {
        trace_id: trace_id.into(),
        span_id: span_id.into(),
        name: "f".into(),
        span_type: "UNKNOWN".into(),
        status: "OK".into(),
        start_time_unix_nano: 1,
        end_time_unix_nano: Some(2),
        content: "{}".into(),
        ..Default::default()
    }
}

fn trace(trace_id: &str, experiment: &str) -> TraceInfo {
    TraceInfo {
        trace_id: trace_id.into(),
        trace_location: TraceLocation::experiment(experiment),
        request_time: Some("2026-12-20T09:46:59.061Z".into()),
        execution_duration: Some("0.5s".into()),
        state: "OK".into(),
        tags: [("t".to_string(), "1".to_string())].into(),
        ..Default::default()
    }
}

fn dataset(name: &str) -> DatasetInput {
    DatasetInput {
        tags: vec![],
        dataset: Dataset {
            name: name.into(),
            digest: "abc".into(),
            source_type: "s3".into(),
            source: "{}".into(),
            ..Default::default()
        },
    }
}

fn version(name: &str) -> CreateModelVersion {
    CreateModelVersion {
        name: name.into(),
        source: "somewhere".into(),
        tags: vec![tag("t")],
        ..Default::default()
    }
}

fn webhook(name: &str) -> Webhook {
    Webhook {
        name: name.into(),
        url: "http://127.0.0.1/hook".into(),
        events: vec![WebhookEvent {
            entity: "REGISTERED_MODEL".into(),
            action: "CREATED".into(),
        }],
        ..Default::default()
    }
}

fn fill(s: &SqliteStore) -> Ids {
    let experiment = s.create_experiment("exp", None, &[tag("t")]).unwrap();
    let new_run = || {
        let run = s.create_run(&experiment, None, Some(1), &[tag("t")], None);
        run.unwrap().info.run_id
    };
    let (run, deleted_run) = (new_run(), new_run());
    s.log_batch(&run, &[Metric::new("m", 0.5, 1, 0)], &[tag("p")], &[])
        .unwrap();
    s.log_inputs(&run, &[dataset("train")], &[]).unwrap();
    s.delete_run(&deleted_run).unwrap();
    let deleted_experiment = s.create_experiment("gone", None, &[]).unwrap();
    s.delete_experiment(&deleted_experiment).unwrap();
    let logged_model = s
        .create_logged_model(&CreateLoggedModel {
            experiment_id: experiment.clone(),
            name: Some("lm".into()),
            tags: vec![tag("t")],
            ..Default::default()
        })
        .unwrap()
        .info
        .model_id;
    s.start_trace(&trace("tr-1", &experiment)).unwrap();
    s.log_spans(&experiment, &[span("tr-1", "s1")]).unwrap();
    s.create_registered_model("model", &[tag("t")], None)
        .unwrap();
    s.create_model_version(&version("model")).unwrap();
    s.set_registered_model_alias("model", "best", "1").unwrap();
    let webhook = s.create_webhook(&webhook("hook")).unwrap().webhook_id;
    Ids {
        experiment,
        run,
        deleted_experiment,
        deleted_run,
        logged_model,
        webhook,
    }
}

/// The answer to one question about each kind of thing. Fails if the store can't answer.
fn read_everything(s: &SqliteStore, ids: &Ids) -> Vec<String> {
    let in_exp = vec![ids.experiment.clone()];
    let runs = SearchRuns {
        experiment_ids: in_exp.clone(),
        view: ViewType::All,
        filter: "tags.t = '1'".into(),
        ..Default::default()
    };
    let models = SearchLoggedModels {
        experiment_ids: in_exp.clone(),
        ..Default::default()
    };
    let traces = SearchTraces {
        experiment_ids: in_exp.clone(),
        ..Default::default()
    };
    let all = SearchRegistry::default();
    vec![
        format!("{:?}", s.get_experiment(&ids.experiment).unwrap()),
        format!("{:?}", s.search_experiments(&Default::default()).unwrap()),
        format!("{:?}", s.get_run(&ids.run).unwrap()),
        format!("{:?}", s.search_runs(&runs).unwrap()),
        format!(
            "{:?}",
            s.get_metric_history(&ids.run, "m", None, None).unwrap()
        ),
        format!("{:?}", s.search_datasets(&in_exp).unwrap()),
        format!("{:?}", s.search_logged_models(&models).unwrap()),
        format!("{:?}", s.search_traces(&traces).unwrap()),
        format!("{:?}", s.get_trace("tr-1").unwrap()),
        format!("{:?}", s.search_registered_models(&all).unwrap()),
        format!("{:?}", s.search_model_versions(&all).unwrap()),
        format!(
            "{:?}",
            s.get_model_version_by_alias("model", "best").unwrap()
        ),
        format!("{:?}", s.list_webhooks(None, None).unwrap()),
    ]
}

/// Every write of the two traits, in an order in which all of them succeed after `fill`.
fn write_everything(s: &SqliteStore, ids: &Ids) -> Vec<(&'static str, Result<()>)> {
    let (exp, run, lm) = (&ids.experiment, &ids.run, &ids.logged_model);
    let (gone, old_run) = (&ids.deleted_experiment, &ids.deleted_run);
    let new_lm = CreateLoggedModel {
        experiment_id: exp.clone(),
        name: Some("lm2".into()),
        ..Default::default()
    };
    let output = ModelOutput {
        model_id: lm.clone(),
        step: 0,
    };
    let changed_webhook = Webhook {
        webhook_id: ids.webhook.clone(),
        description: Some("new".into()),
        ..Default::default()
    };
    let trace_ids = ["tr-1".to_string()];
    macro_rules! each {
        ($($method:ident($($arg:expr),*)),* $(,)?) => {
            vec![$((stringify!($method), s.$method($($arg),*).map(drop))),*]
        };
    }
    each![
        create_experiment("exp2", None, &[]),
        rename_experiment(exp, "exp3"),
        set_experiment_tag(exp, &tag("t")),
        delete_experiment_tag(exp, "t"),
        restore_experiment(gone),
        delete_experiment(gone),
        create_run(exp, None, None, &[], None),
        update_run_info(run, Some("FINISHED"), Some(2), None),
        restore_run(old_run),
        delete_run(old_run),
        log_batch(run, &[Metric::new("m", 0.25, 2, 1)], &[], &[]),
        log_metric(run, &Metric::new("m", 0.1, 3, 2)),
        log_param(run, &tag("p2")),
        set_tag(run, &tag("t")),
        delete_tag(run, "t"),
        log_inputs(run, &[dataset("test")], &[]),
        log_outputs(run, &[output]),
        create_logged_model(&new_lm),
        log_logged_model_params(lm, &[tag("p")]),
        set_logged_model_tags(lm, &[tag("t")]),
        delete_logged_model_tag(lm, "t"),
        finalize_logged_model(lm, LoggedModelStatus::Ready),
        delete_logged_model(lm),
        start_trace(&trace("tr-2", exp)),
        log_spans(exp, &[span("tr-1", "s2")]),
        set_trace_tag("tr-1", "t", "2"),
        delete_trace_tag("tr-1", "t"),
        link_traces_to_run(&trace_ids, run),
        delete_traces(exp, None, None, &trace_ids),
        create_registered_model("model2", &[], None),
        update_registered_model("model", Some("new")),
        set_registered_model_tag("model", &tag("t")),
        delete_registered_model_tag("model", "t"),
        create_model_version(&version("model")),
        update_model_version("model", "1", Some("new")),
        transition_model_version_stage("model", "1", "Staging", false),
        set_model_version_tag("model", "1", &tag("t")),
        delete_model_version_tag("model", "1", "t"),
        set_registered_model_alias("model", "best", "2"),
        delete_registered_model_alias("model", "best"),
        delete_model_version("model", "2"),
        rename_registered_model("model", "model3"),
        delete_registered_model("model2"),
        create_webhook(&webhook("hook2")),
        update_webhook(&changed_webhook),
        delete_webhook(&ids.webhook),
    ]
}

// ---------------------------------------------------------------------------
// the log
// ---------------------------------------------------------------------------

struct Recorder(Mutex<Vec<(ThreadId, log::Level, String)>>);

impl log::Log for Recorder {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, r: &log::Record) {
        let entry = (thread::current().id(), r.level(), r.args().to_string());
        self.0.lock().unwrap().push(entry);
    }
    fn flush(&self) {}
}

/// Tests run side by side, so each has to pick its own entries.
static LOG: Recorder = Recorder(Mutex::new(Vec::new()));

fn record_log() {
    let _ = log::set_logger(&LOG); // fails if another test was first
    log::set_max_level(log::LevelFilter::Trace);
}

// ---------------------------------------------------------------------------
// known and unknown databases
// ---------------------------------------------------------------------------

#[test]
fn known_databases_open_normally_and_are_never_converted() {
    record_log();
    for (made_as, asked_for) in [(V3_18_2, V3_19_0), (V3_19_0, V3_18_2)] {
        let (_dir, db) = new_db();
        let opens_normally = |new_db_schema| {
            let s = open(&db, new_db_schema);
            assert_eq!(s.schema(), Some(made_as));
            assert!(!s.is_read_only());
            assert_eq!(s.notices(), []);
            s
        };
        let s = opens_normally(made_as);
        let ids = fill(&s);
        let content = read_everything(&s, &ids);
        drop(s);

        let s = opens_normally(asked_for);
        assert_eq!(read_everything(&s, &ids), content);
        let mut failed = write_everything(&s, &ids);
        failed.retain(|(_, result)| result.is_err());
        assert!(failed.is_empty(), "MLflow {made_as}: {failed:#?}");
        assert_eq!(s.gc(None, &|_| ()).unwrap(), (1, 1));
        drop(s);
        assert_made_like_mlflow(&db, made_as);
    }
    let log = LOG.0.lock().unwrap();
    let warnings: Vec<_> = log
        .iter()
        .filter(|(t, level, _)| *t == thread::current().id() && *level <= log::Level::Warn)
        .collect();
    assert!(warnings.is_empty(), "{warnings:#?}");
}

const SET_REVISION: &str = "UPDATE alembic_version SET version_num = '0123456789ab'";
const ADD_EXPERIMENT: &str =
    "INSERT INTO experiments (name, lifecycle_stage, workspace) VALUES ('theirs', 'active', 'default')";

#[test]
fn unknown_database_opens_read_only_and_says_why() {
    for (sql, revision) in [
        (SET_REVISION, Some("0123456789ab")),
        ("DELETE FROM alembic_version", None),
        ("DROP TABLE alembic_version", None),
    ] {
        let (_dir, db) = new_db();
        open(&db, V3_19_0);
        change(&db, sql, "delete");

        let s = open(&db, V3_19_0);
        assert_eq!(s.schema(), None, "{sql}");
        assert!(s.is_read_only(), "{sql}");
        let messages: Vec<_> = s
            .notices()
            .iter()
            .filter(|n| n.kind == NoticeKind::UnknownSchema)
            .map(|n| n.message.as_str())
            .collect();
        let [message] = messages[..] else {
            panic!("{sql}: not exactly one notice: {messages:#?}");
        };
        for part in ["3.18.2", "3.19.0", "read-only", "mlflow db upgrade"]
            .into_iter()
            .chain(revision)
        {
            assert!(message.contains(part), "no '{part}' in: {message}");
        }
        // Rust's way to print an optional value is nothing for a user.
        for part in ["None", "Some("] {
            assert!(!message.contains(part), "'{part}' in: {message}");
        }
    }
}

#[test]
fn every_write_to_an_unknown_database_is_refused() {
    let (_dir, db) = new_db();
    let ids = fill(&open(&db, V3_19_0));
    change(&db, SET_REVISION, "delete");

    let s = open(&db, V3_19_0);
    let mut results = write_everything(&s, &ids);
    // The artifacts would be lost, even if the rows stay.
    let gc = s.gc(None, &|uri| panic!("gc deleted the artifacts in {uri}"));
    results.push(("gc", gc.map(drop)));
    results.retain(|(_, result)| {
        !matches!(result, Err(e) if e.code == ErrorCode::PermissionDenied && e.message.contains("read-only"))
    });
    assert!(results.is_empty(), "{results:#?}");
}

#[test]
fn unknown_database_file_does_not_change() {
    for journal in ["delete", "wal"] {
        // These characters mean something in a `file:` URI, which is one way to open a file read-only.
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("50% #1.db");
        let ids = fill(&open(&db, V3_19_0));
        change(&db, SET_REVISION, journal);
        let before = std::fs::read(&db).unwrap();

        let s = open(&db, V3_19_0);
        read_everything(&s, &ids);
        let _ = s.create_experiment("new", None, &[]); // refused, see the test above
        drop(s);
        // Not assert_eq, which would print both files.
        assert!(
            std::fs::read(&db).unwrap() == before,
            "the file changed (journal mode {journal})"
        );
    }
}

#[test]
fn log_left_by_a_crash_is_read_and_does_not_change() {
    let (_dir, db) = new_db();
    open(&db, V3_19_0);
    let other = Connection::open(&db).unwrap();
    other
        .execute_batch(&format!(
            "PRAGMA journal_mode = WAL; {SET_REVISION}; {ADD_EXPERIMENT}"
        ))
        .unwrap();
    // A program that closes the database cleans up. A copy made before that is like a crash.
    let (_dir, crashed) = new_db();
    let wal = |db: &Path| PathBuf::from(format!("{}-wal", db.display()));
    std::fs::copy(&db, &crashed).unwrap();
    std::fs::copy(wal(&db), wal(&crashed)).unwrap();
    let files = || [&crashed, &wal(&crashed)].map(|f| std::fs::read(f).ok());
    let before = files();

    let s = open(&crashed, V3_19_0);
    assert!(s.is_read_only(), "the revision is in the log");
    assert!(s.get_experiment_by_name("theirs").unwrap().is_some());
    drop(s);
    let [db_same, wal_same] = [0, 1].map(|i| files()[i] == before[i]);
    assert!(db_same, "the database changed");
    assert!(wal_same, "the log changed");
}

// Guard: also passes before the fix.
#[test]
fn unknown_database_can_be_read_while_another_program_writes() {
    for journal in ["delete", "wal"] {
        let (_dir, db) = new_db();
        let s = open(&db, V3_19_0);
        let ids = fill(&s);
        let content = read_everything(&s, &ids);
        drop(s);
        change(&db, SET_REVISION, journal);

        let s = open(&db, V3_19_0);
        assert_eq!(read_everything(&s, &ids), content);
        // In WAL mode, this experiment is only in the file next to the database.
        let other = Connection::open(&db).unwrap();
        other.execute(ADD_EXPERIMENT, []).unwrap();
        for s in [&s, &open(&db, V3_19_0)] {
            let found = s.get_experiment_by_name("theirs").unwrap();
            assert!(found.is_some(), "journal mode {journal}");
        }
    }
}

#[test]
fn each_notice_is_logged_once_per_opened_database() {
    record_log();
    for revision in ["0000000000aa", "0000000000bb"] {
        let (_dir, db) = new_db();
        open(&db, V3_19_0);
        let sql = format!("UPDATE alembic_version SET version_num = '{revision}'");
        change(&db, &sql, "delete");

        let s = open(&db, V3_19_0);
        // Reads at the same time need more connections than the first one.
        thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| (0..20).for_each(|_| drop(s.get_experiment("0").unwrap())));
            }
        });
        let _ = s.create_experiment("new", None, &[]);
        let message = &s.notices().first().expect("no notice").message;
        let log = LOG.0.lock().unwrap();
        let levels: Vec<_> = log
            .iter()
            .filter(|(_, _, text)| text.contains(message.as_str()))
            .map(|(_, level, _)| *level)
            .collect();
        assert_eq!(levels, [log::Level::Warn], "{message}");
    }
}
