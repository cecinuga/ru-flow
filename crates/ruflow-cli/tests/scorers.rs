//! Scorers (judges) through the REST client, the server process and `ruflow gc`.

use ruflow_client::MlflowClient;
use ruflow_core::store::{ScorerScope, TrackingStore};
use ruflow_core::{ErrorCode, OnlineScoringConfig, ScorerVersion};
use ruflow_server::AppState;
use ruflow_store::SqliteStore;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;

const JUDGE: &str = r#"{"name": "correct", "instructions_judge_pydantic_data": {"instructions": "Is {{ outputs }} correct?", "model": "openai:/gpt-5"}}"#;

fn new_db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("mlflow.db");
    (dir, db)
}

fn open(db: &Path) -> SqliteStore {
    SqliteStore::open(db.to_str().unwrap(), "mlflow-artifacts:/").unwrap()
}

fn sql(db: &Path, sql: &str) {
    let c = rusqlite::Connection::open(db).unwrap();
    c.execute_batch(sql).unwrap();
}

/// A server for `store`, like the one of `ruflow ui --serve-port`.
fn serve(store: SqliteStore) -> String {
    let state = Arc::new(AppState::from_sqlite(Arc::new(store), None));
    let address = ruflow_server::spawn_background(state, "127.0.0.1", 0).unwrap();
    format!("http://{address}")
}

fn rest_client(url: &str) -> Arc<dyn TrackingStore> {
    MlflowClient::new(Some(url)).unwrap().tracking
}

/// Status and JSON of the call `/api/3.0/mlflow/scorers/<path>`.
fn send(url: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
    let request = ureq::request(method, &format!("{url}/api/3.0/mlflow/scorers/{path}"));
    let answer = if body.is_null() {
        request.call()
    } else {
        request.send_json(body)
    };
    let answer = match answer {
        Ok(answer) | Err(ureq::Error::Status(_, answer)) => answer,
        Err(error) => panic!("{method} {path}: {error}"),
    };
    (answer.status(), answer.into_json().unwrap())
}

/// `ruflow` in `dir`, with none of the variables that change what it does.
fn ruflow(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruflow"));
    for (name, _) in std::env::vars_os() {
        let name = name.to_string_lossy();
        if name.starts_with("MLFLOW_") || name.starts_with("RUFLOW_") || name == "RUST_LOG" {
            cmd.env_remove(&*name);
        }
    }
    cmd.args(args).current_dir(dir).stdin(Stdio::null());
    cmd
}

// ---------------------------------------------------------------------------
// the REST client
// ---------------------------------------------------------------------------

fn strings(all: &[&str]) -> Vec<String> {
    all.iter().map(|s| s.to_string()).collect()
}

fn tags(all: &[(&str, &str)]) -> BTreeMap<String, String> {
    let all = all.iter().map(|(k, v)| (k.to_string(), v.to_string()));
    all.collect()
}

/// Without what is different in each database: times, and ids (numbered by first use).
#[derive(Default)]
struct Plain(Vec<String>);

impl Plain {
    fn id(&mut self, id: &str) -> String {
        assert!(!id.is_empty());
        let known = self.0.iter().position(|known| known == id);
        let number = known.unwrap_or_else(|| {
            self.0.push(id.into());
            self.0.len() - 1
        });
        format!("id {number}")
    }

    fn scorer(&mut self, mut v: ScorerVersion) -> String {
        assert!(v.creation_time.take() > Some(1_600_000_000_000));
        v.scorer_id = self.id(&v.scorer_id);
        format!("{v:?}")
    }

    fn scorers(&mut self, all: Vec<ScorerVersion>) -> Vec<String> {
        all.into_iter().map(|v| self.scorer(v)).collect()
    }

    fn config(&mut self, mut c: OnlineScoringConfig) -> String {
        c.scorer_id = self.id(&c.scorer_id);
        c.online_scoring_config_id = self.id(&c.online_scoring_config_id);
        format!("{c:?}")
    }
}

/// What a store answers to a fixed list of calls. Those that should work have to.
fn story(s: &dyn TrackingStore) -> Vec<String> {
    let mut plain = Plain::default();
    let mut out = Vec::new();
    for name in ["one", "two", "gone"] {
        s.create_experiment(name, None, &[]).unwrap();
    }
    let gone = s.register_scorer("3", "a", JUDGE).unwrap();
    out.push(plain.scorer(gone));
    s.delete_experiment("3").unwrap();

    // Names that mean something in an address, in JSON, in SQL, or to a server that guesses types.
    let names = [
        " é judge ",
        "a&b=c",
        "a+b",
        "50%",
        "50%25",
        "#1?/../\\",
        "\"it's\"",
        "5",
        "null",
        "[\"a\"]",
        "日本\n語",
        "日本 語",
    ];
    let text = "{\"name\":  \"é & \\u00e9 + 50%\", \"z\": 1, \"a\": 1.50}\n";
    for name in names {
        for text in [text, JUDGE] {
            let new = s.register_scorer("1", name, text).unwrap();
            assert_eq!(new.scorer_name, name);
            assert_eq!(new.serialized_scorer, text);
            out.push(plain.scorer(new));
        }
        let some = tags(&[("a b/c", "é & \"+\"\n"), ("old", ""), (name.trim(), "x")]);
        // Not every name is a good key.
        out.push(format!("{:?}", s.update_scorer_tags("1", name, &some, &[])));
        let some = tags(&[("a b/c", "é & \"+\"\n"), ("old", "")]);
        s.update_scorer_tags("1", name, &some, &[]).unwrap();
        s.update_scorer_tags("1", name, &tags(&[("new", name)]), &strings(&["old"]))
            .unwrap();
        let first = s.get_scorer("1", name, Some(1)).unwrap();
        assert_eq!(first.tags["new"], name);
        assert_eq!(first.serialized_scorer, text);
        let id = first.scorer_id.clone();
        out.push(plain.scorer(first));
        out.push(plain.scorer(s.get_scorer("1", name, None).unwrap()));
        out.extend(plain.scorers(s.list_scorer_versions("1", name).unwrap()));

        for filter in [Some("tags.`a b` = 'é & +'"), Some(""), None] {
            let new = s.set_online_scoring_config("1", name, 0.0, filter).unwrap();
            assert_eq!(new.filter_string.as_deref(), filter);
            let found = s.get_online_scoring_configs(&[id.clone(), "x&".into()]);
            assert_eq!(found.unwrap(), std::slice::from_ref(&new));
            out.push(plain.config(new));
        }
    }
    s.register_scorer("2", "a", JUDGE).unwrap();

    let several = |ids: &[&str]| ScorerScope::Experiments(strings(ids));
    for (scope, count) in [
        (ScorerScope::AllActive, names.len() + 1),
        (ScorerScope::Experiment("1".into()), names.len()),
        (ScorerScope::Experiment("0".into()), 0),
        (several(&["2", "1", "2", "3", "99"]), names.len() + 1),
        (several(&["2"]), 1),
        (several(&["3"]), 0),
        // Not the same as no selector.
        (several(&[]), 0),
    ] {
        let found = s.list_scorers(&scope).unwrap();
        assert_eq!(found.len(), count, "{scope:?}");
        out.extend(plain.scorers(found));
    }
    assert_eq!(s.get_online_scoring_configs(&[]).unwrap(), []);

    // The messages too, because the app shows them.
    let (none, same) = (tags(&[]), tags(&[("k", "v")]));
    let keys = strings(&["k"]);
    for result in [
        s.list_scorers(&ScorerScope::Experiment("3".into()))
            .map(drop),
        s.list_scorers(&ScorerScope::Experiment("99".into()))
            .map(drop),
        s.register_scorer("3", "a", JUDGE).map(drop),
        s.register_scorer("1", "x", &JUDGE.replace("openai:/gpt-5", " "))
            .map(drop),
        s.register_scorer("1", "x", &JUDGE.replace("openai:/gpt-5", "gateway:/é &"))
            .map(drop),
        s.register_scorer("1", " \n", JUDGE).map(drop),
        s.list_scorer_versions("2", "A").map(drop),
        s.get_scorer("2", "a & b", None).map(drop),
        s.get_scorer("2", "a", Some(9)).map(drop),
        s.delete_scorer("2", "a", Some(9)),
        s.delete_scorer("2", "a & b", None),
        s.update_scorer_tags("2", "a & b", &same, &[]),
        s.update_scorer_tags("2", "a", &same, &keys),
        s.update_scorer_tags("2", "a", &tags(&[("$", "v")]), &[]),
        s.set_online_scoring_config("2", "a", 1.5, None).map(drop),
        s.set_online_scoring_config("2", "a", -1.0, None).map(drop),
        s.set_online_scoring_config("2", "a", 0.5, None).map(drop),
        s.set_online_scoring_config("2", "a", 0.0, Some("a b"))
            .map(drop),
        s.set_online_scoring_config("2", "b", 0.0, None).map(drop),
    ] {
        out.push(result.expect_err("was not refused").to_string());
    }
    let bad_ids = s.list_scorers(&several(&["1", "x"]));
    out.push(format!("{:?}", bad_ids.expect_err("was not refused").code));

    s.update_scorer_tags("2", "a", &none, &[]).unwrap();
    for name in names {
        s.delete_scorer("1", name, Some(1)).unwrap();
        out.extend(plain.scorers(s.list_scorer_versions("1", name).unwrap()));
        s.delete_scorer("1", name, None).unwrap();
    }
    out.extend(plain.scorers(s.list_scorers(&ScorerScope::AllActive).unwrap()));
    out
}

#[test]
fn rest_client_answers_like_the_local_store() {
    let (_dir, db) = new_db();
    let local = story(&open(&db));
    let (_dir, db) = new_db();
    let rest = story(&*rest_client(&serve(open(&db))));
    for (rest, local) in rest.iter().zip(&local) {
        assert_eq!(rest, local);
    }
    assert_eq!(rest.len(), local.len());
}

#[test]
fn rest_client_lists_thousands_of_experiments() {
    let (_dir, db) = new_db();
    let s = open(&db);
    for i in 1..=11 {
        let id = s.create_experiment(&format!("e{i}"), None, &[]).unwrap();
        s.register_scorer(&id, "a", JUDGE).unwrap();
    }
    let rest = rest_client(&serve(s));
    // Longer than an address can be. The ends are the same ones, also if it is sent in parts.
    let mut ids: Vec<String> = (2..6000).map(|i| i.to_string()).collect();
    ids.extend(strings(&["2", "1", "11"]));
    let found = rest.list_scorers(&ScorerScope::Experiments(ids.clone()));
    let found: Vec<_> = found
        .unwrap()
        .into_iter()
        .map(|v| v.experiment_id)
        .collect();
    let wanted: Vec<_> = (1..=11).map(|i| i.to_string()).collect();
    assert_eq!(found, wanted);
    ids.push("x".into());
    let refused = rest.list_scorers(&ScorerScope::Experiments(ids));
    assert_eq!(refused.unwrap_err().code, ErrorCode::InvalidParameterValue);
}

/// Answers `update-tags` like MLflow 3.18.2.
fn old_mlflow() -> String {
    const NOT_FOUND: &str = "<!doctype html>\n<html lang=en>\n<title>404 Not Found</title>\n<h1>Not Found</h1>\n<p>The requested URL was not found on the server. If you entered the URL manually please check your spelling and try again.</p>\n";
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = BufReader::new(stream.unwrap());
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") {
                if stream.read_line(&mut head).unwrap() == 0 {
                    break;
                }
            }
            let length = head.to_ascii_lowercase();
            let length = length
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"));
            let length = length.map_or(0, |l| l.trim().parse().unwrap());
            stream.read_exact(&mut vec![0; length]).unwrap();
            let (status, kind, body) = if head.starts_with("GET /version ") {
                ("200 OK", "text/html", "3.18.2")
            } else {
                ("404 Not Found", "text/html; charset=utf-8", NOT_FOUND)
            };
            let length = body.len();
            let _ = write!(
                stream.get_mut(),
                "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
            );
        }
    });
    url
}

#[test]
fn rest_client_says_that_an_old_server_has_no_scorer_tags() {
    let rest = rest_client(&old_mlflow());
    let result = rest.update_scorer_tags("1", "a", &tags(&[("k", "v")]), &[]);
    let message = result.unwrap_err().message;
    assert!(message.contains("server"), "{message}");
    assert!(message.contains("tags"), "{message}");
    assert!(!message.contains('<'), "{message}");
}

// ---------------------------------------------------------------------------
// over HTTP
// ---------------------------------------------------------------------------

#[test]
fn server_does_not_say_on_when_nothing_runs() {
    let (_dir, db) = new_db();
    let s = open(&db);
    sql(
        &db,
        "INSERT INTO endpoints (endpoint_id, name, created_at, last_updated_at, usage_tracking, workspace)
         VALUES ('e-1', 'first', 1, 1, 1, 'default')",
    );
    let judge = JUDGE.replace("openai:/gpt-5", "gateway:/first");
    let id = s.register_scorer("0", "a", &judge).unwrap().scorer_id;
    sql(
        &db,
        &format!(
            "INSERT INTO online_scoring_configs VALUES ('c-1', '{id}', 0.25, 0, 'status = ''OK''')"
        ),
    );
    let url = serve(s);
    let get = || {
        let path = format!("online-configs?scorer_ids={id}");
        let (status, answer) = send(&url, "GET", &path, Value::Null);
        assert_eq!(status, 200, "{answer}");
        answer["configs"].clone()
    };
    let of_mlflow = json!([{
        "online_scoring_config_id": "c-1", "scorer_id": id, "sample_rate": 0.25,
        "experiment_id": "0", "filter_string": "status = 'OK'",
    }]);
    assert_eq!(get(), of_mlflow);

    for rate in [json!(1), json!("0.5"), json!(0.000001)] {
        let body = json!({"experiment_id": "0", "name": "a", "sample_rate": rate});
        let (status, answer) = send(&url, "PUT", "online-config", body);
        assert_eq!(status, 501, "{rate}: {answer}");
        assert_eq!(answer["error_code"], "NOT_IMPLEMENTED", "{rate}");
        let message = answer["message"].as_str().unwrap();
        assert!(message.contains("ru-flow"), "{message}");
        assert!(message.contains("change"), "{message}");
        assert_eq!(get(), of_mlflow, "changed by {rate}");
    }
    let body = json!({"experiment_id": "0", "name": "a", "sample_rate": 0, "filter_string": null});
    let (status, answer) = send(&url, "PUT", "online-config", body);
    assert_eq!(status, 200, "{answer}");
    assert_eq!(get(), json!([answer["config"]]));
    assert_eq!(answer["config"].get("filter_string"), None, "{answer}");
}

#[test]
fn server_answers_writes_to_a_read_only_database_with_403() {
    let (_dir, db) = new_db();
    drop(open(&db));
    sql(
        &db,
        "INSERT INTO scorers VALUES (0, 'a', 'id-a');
         INSERT INTO scorer_versions VALUES ('id-a', 1, '{}', 1);
         UPDATE alembic_version SET version_num = '0123456789ab';
         PRAGMA journal_mode = DELETE;",
    );
    let url = serve(open(&db));
    let (status, answer) = send(&url, "GET", "list", Value::Null);
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["scorers"][0]["scorer_name"], "a");
    for (method, path, more) in [
        ("POST", "register", json!({"serialized_scorer": "{}"})),
        ("DELETE", "delete", json!({})),
        ("POST", "update-tags", json!({"tags": {"k": "v"}})),
        ("PUT", "online-config", json!({"sample_rate": 0})),
    ] {
        let mut body = more;
        body["experiment_id"] = json!("0");
        body["name"] = json!("a");
        let (status, answer) = send(&url, method, path, body);
        assert_eq!(status, 403, "{path}: {answer}");
        assert_eq!(answer["error_code"], "PERMISSION_DENIED", "{path}");
    }
}

// ---------------------------------------------------------------------------
// custom code
// ---------------------------------------------------------------------------

/// `ruflow server`, until it goes out of scope.
struct Server {
    process: Child,
    url: String,
}

impl Server {
    fn start(dir: &Path, allow_custom_code: Option<&str>) -> Server {
        let mut cmd = ruflow(dir, &["server", "--port", "0"]);
        if let Some(value) = allow_custom_code {
            cmd.env("MLFLOW_SERVER_ENABLE_CUSTOM_SCORERS", value);
        }
        let mut process = cmd
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut log = BufReader::new(process.stderr.take().unwrap());
        let mut server = Server {
            process,
            url: String::new(),
        };
        let mut line = String::new();
        while server.url.is_empty() {
            line.clear();
            let read = log.read_line(&mut line).unwrap();
            assert!(read > 0, "the server stopped before it listened");
            if let Some((_, rest)) = line.split_once("listening on ") {
                server.url = rest.split_whitespace().next().unwrap().into();
            }
        }
        // Somebody has to read the rest, or the server could block.
        std::thread::spawn(move || std::io::copy(&mut log, &mut std::io::sink()));
        server
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

#[test]
fn custom_code_is_refused_unless_the_variable_allows_it() {
    let code = |source: &str| {
        let scorer = json!({"name": "mine", "call_source": source, "call_signature": "(outputs)"});
        let ensemble = json!({"name": "all", "ensemble_scorer_data": {"scorers": [scorer]}});
        [scorer, ensemble].map(|s| s.to_string())
    };
    for (value, allowed) in [
        (None, false),
        (Some("false"), false),
        (Some("yes"), false), // an error in MLflow
        (Some("TRUE"), true),
        (Some("1"), true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let server = Server::start(dir.path(), value);
        let register = |scorer: &str| {
            let body = json!({"experiment_id": "0", "name": "mine", "serialized_scorer": scorer});
            send(&server.url, "POST", "register", body)
        };
        for scorer in code("return 1") {
            let (status, answer) = register(&scorer);
            assert_eq!(status == 200, allowed, "{value:?}: {answer}");
            if allowed {
                assert_eq!(answer["serialized_scorer"], scorer);
            }
        }
        // This could never run. MLflow's message names the scorer.
        for source in ["", " \n"] {
            for scorer in code(source) {
                let (status, answer) = register(&scorer);
                assert_eq!(status, 400, "{value:?} {scorer}: {answer}");
                let message = answer["message"].as_str().unwrap();
                let wanted = "Scorer 'mine' has no source code: ";
                assert_eq!(message.starts_with(wanted), allowed, "{message}");
            }
        }
        // Allowed code doesn't allow other things.
        let mut scorer: Value = serde_json::from_str(JUDGE).unwrap();
        scorer["call_source"] = json!("return 1");
        scorer["instructions_judge_pydantic_data"]["inference_params"] = json!({"base_url": "x"});
        let (status, answer) = register(&scorer.to_string());
        assert_eq!(status, 400, "{value:?}: {answer}");
    }
}

// ---------------------------------------------------------------------------
// ruflow gc
// ---------------------------------------------------------------------------

#[test]
fn gc_removes_the_scorers_of_a_purged_experiment() {
    let (dir, db) = new_db();
    let s = open(&db);
    for name in ["gone", "kept"] {
        let id = s.create_experiment(name, None, &[]).unwrap();
        for _ in 0..2 {
            s.register_scorer(&id, "a", JUDGE).unwrap();
        }
        s.update_scorer_tags(&id, "a", &tags(&[("k", "v")]), &[])
            .unwrap();
        s.set_online_scoring_config(&id, "a", 0.0, None).unwrap();
    }
    s.delete_experiment("1").unwrap();
    let kept = s.get_scorer("2", "a", None).unwrap();
    drop(s);

    let out = ruflow(dir.path(), &["gc"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{text}");
    let c = rusqlite::Connection::open(&db).unwrap();
    for (table, rows) in [
        ("scorers", 1),
        ("scorer_versions", 2),
        ("scorer_tags", 1),
        ("online_scoring_configs", 1),
    ] {
        let sql = format!("SELECT count(*), min(scorer_id), max(scorer_id) FROM {table}");
        let found: (i64, String, String) = c
            .query_row(&sql, [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap();
        let id = kept.scorer_id.clone();
        assert_eq!(found, (rows, id.clone(), id), "{table}");
    }
    let found = open(&db).list_scorers(&ScorerScope::AllActive).unwrap();
    assert_eq!(found, [kept]);
}
