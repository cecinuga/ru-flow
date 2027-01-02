//! Scorers (judges) in databases with the schema of MLflow 3.18.2 and 3.19.0, and in read-only ones.

use ruflow_core::store::*;
use ruflow_core::*;
use ruflow_store::{DriveKind, MlflowSchema, SqliteStore, StoreOptions};
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::fmt::Debug;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use MlflowSchema::{V3_18_2, V3_19_0};

/// As the Python client writes it.
const JUDGE: &str = r#"{"name": "correct", "instructions_judge_pydantic_data": {"instructions": "Is {{ outputs }} correct?", "model": "openai:/gpt-5"}}"#;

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

/// What another program does to the same database.
fn sql(db: &Path, sql: &str) {
    Connection::open(db).unwrap().execute_batch(sql).unwrap();
}

/// The first column of all rows, as text.
fn rows(db: &Path, sql: &str) -> Vec<String> {
    let c = Connection::open(db).unwrap();
    let mut st = c.prepare(sql).unwrap();
    let rows = st.query_map([], |r| r.get(0)).unwrap();
    rows.collect::<rusqlite::Result<_>>().unwrap()
}

/// The code and the message of an error. Fails if the call worked.
fn error<T: Debug>(result: Result<T>) -> (ErrorCode, String) {
    let e = result.expect_err("was not refused");
    (e.code, e.message)
}

fn strings(all: &[&str]) -> Vec<String> {
    all.iter().map(|s| s.to_string()).collect()
}

fn tags(all: &[(&str, &str)]) -> BTreeMap<String, String> {
    let all = all.iter().map(|(k, v)| (k.to_string(), v.to_string()));
    all.collect()
}

fn in_experiment(id: &str) -> ScorerScope {
    ScorerScope::Experiment(id.into())
}

/// Experiment, name and version of each scorer in the list.
fn list(s: &SqliteStore, scope: &ScorerScope) -> Vec<(String, String, i64)> {
    let all = s.list_scorers(scope).unwrap().into_iter();
    all.map(|v| (v.experiment_id, v.scorer_name, v.scorer_version))
        .collect()
}

// ---------------------------------------------------------------------------
// versions
// ---------------------------------------------------------------------------

#[test]
fn version_numbers_go_on_from_the_highest_and_start_again_without_any() {
    for schema in [V3_19_0, V3_18_2] {
        let (_dir, db) = new_db();
        let s = open(&db, schema);
        let register = || s.register_scorer("0", "a", JUDGE).unwrap();
        let first = register();
        assert_eq!([register(), register()].map(|v| v.scorer_version), [2, 3]);
        s.delete_scorer("0", "a", Some(1)).unwrap();
        // Counting the versions would give 3 again.
        assert_eq!(register().scorer_version, 4);
        s.delete_scorer("0", "a", Some(4)).unwrap();
        assert_eq!(s.get_scorer("0", "a", None).unwrap().scorer_version, 3);
        assert_eq!(register().scorer_version, 4);
        let all = s.list_scorer_versions("0", "a").unwrap();
        let numbers: Vec<_> = all.iter().map(|v| v.scorer_version).collect();
        assert_eq!(numbers, [2, 3, 4]);

        if schema == V3_19_0 {
            let some = tags(&[("team", "qa")]);
            s.update_scorer_tags("0", "a", &some, &[]).unwrap();
        }
        for number in numbers {
            s.delete_scorer("0", "a", Some(number)).unwrap();
        }
        // The row of the scorer is still there, but nobody may see it.
        assert_eq!(list(&s, &in_experiment("0")), []);
        for (what, result) in [
            ("get", s.get_scorer("0", "a", None).map(drop)),
            ("versions", s.list_scorer_versions("0", "a").map(drop)),
            ("delete", s.delete_scorer("0", "a", None)),
            (
                "tags",
                s.update_scorer_tags("0", "a", &BTreeMap::new(), &[]),
            ),
        ] {
            let message = "Scorer with name 'a' not found for experiment 0.";
            let wanted = (ErrorCode::ResourceDoesNotExist, message.to_string());
            assert_eq!(error(result), wanted, "{what}, MLflow {schema}");
        }
        // Only its online settings can be changed, like in MLflow.
        let config = s.set_online_scoring_config("0", "a", 0.0, None).unwrap();
        assert_eq!(config.scorer_id, first.scorer_id);

        let again = register();
        assert_eq!(again.scorer_version, 1);
        assert_eq!(again.scorer_id, first.scorer_id);
        assert_eq!(s.get_scorer("0", "a", None).unwrap().tags, tags(&[]));
    }
}

#[test]
fn deleting_a_scorer_removes_its_rows_and_no_others() {
    let (_dir, db) = new_db();
    let s = open(&db, V3_19_0);
    add_endpoint(&db, "e-1", "first");
    let scorer = with_model("gateway:/first");
    let [a, b] = ["a", "b"].map(|name| {
        s.register_scorer("0", name, &scorer).unwrap();
        s.update_scorer_tags("0", name, &tags(&[("k", "v")]), &[])
            .unwrap();
        s.set_online_scoring_config("0", name, 0.0, None).unwrap();
        s.register_scorer("0", name, &scorer).unwrap().scorer_id
    });
    // Something else that happens to have the same id.
    let binding = format!(
        "INSERT INTO endpoint_bindings (endpoint_id, resource_type, resource_id, created_at, last_updated_at)
         VALUES ('e-1', 'other', '{a}', 1, 1)"
    );
    sql(&db, &binding);

    s.delete_scorer("0", "a", None).unwrap();
    for table in [
        "scorers",
        "scorer_versions",
        "scorer_tags",
        "online_scoring_configs",
    ] {
        let left = rows(&db, &format!("SELECT DISTINCT scorer_id FROM {table}"));
        assert_eq!(left, [&*b], "{table}");
    }
    let left = rows(
        &db,
        "SELECT resource_type || ' ' || resource_id FROM endpoint_bindings ORDER BY 1",
    );
    assert_eq!(left, [format!("other {a}"), format!("scorer {b}")]);
    assert_ne!(s.register_scorer("0", "a", JUDGE).unwrap().scorer_id, a);
}

#[test]
fn registrations_at_the_same_time_get_different_numbers() {
    let (_dir, db) = new_db();
    // Like a server and an app that have the same database open.
    let stores = [open(&db, V3_19_0), open(&db, V3_19_0)];
    let mut all: Vec<ScorerVersion> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|i| {
                let s = &stores[i % 2];
                scope.spawn(move || {
                    let register = |_| s.register_scorer("0", "a", JUDGE).unwrap();
                    (0..10).map(register).collect::<Vec<_>>()
                })
            })
            .collect();
        let versions = threads.into_iter().flat_map(|t| t.join().unwrap());
        versions.collect()
    });
    all.sort_by_key(|v| v.scorer_version);
    let numbers: Vec<_> = all.iter().map(|v| v.scorer_version).collect();
    assert_eq!(numbers, (1..=80).collect::<Vec<_>>());
    all.dedup_by_key(|v| v.scorer_id.clone());
    assert_eq!(all.len(), 1, "the name belongs to several scorers");
    // No constraint in the database prevents a second one.
    assert_eq!(rows(&db, "SELECT scorer_name FROM scorers"), ["a"]);
}

// ---------------------------------------------------------------------------
// names and text
// ---------------------------------------------------------------------------

#[test]
fn names_are_kept_as_they_are_and_sorted_by_their_bytes() {
    let (_dir, db) = new_db();
    let s = open(&db, V3_19_0);
    let sorted = [
        " a ", "%", "5", "A", "A_B", "AxB", "a", "a'b", "a_b", "axb", "b", "É", "é", "日本",
    ];
    for name in sorted.iter().rev() {
        let text = format!("{{\"name\": \"{name}\"}}");
        let new = s.register_scorer("0", name, &text).unwrap();
        assert_eq!((new.scorer_name.as_str(), new.scorer_version), (*name, 1));
    }
    let listed = s.list_scorers(&in_experiment("0")).unwrap();
    let names: Vec<_> = listed.iter().map(|v| v.scorer_name.as_str()).collect();
    assert_eq!(names, sorted);
    for name in sorted {
        let found = s.get_scorer("0", name, None).unwrap();
        let text = format!("{{\"name\": \"{name}\"}}");
        assert_eq!(found.serialized_scorer, text);
    }
    for blank in ["", "  ", "\t\n", "\u{3000}"] {
        let (code, message) = error(s.register_scorer("0", blank, JUDGE));
        assert_eq!(code, ErrorCode::InvalidParameterValue, "{blank:?}");
        let wanted = "Scorer name cannot be empty or contain only whitespace.";
        assert_eq!(message, wanted, "{blank:?}");
    }
    assert_eq!(list(&s, &in_experiment("0")).len(), sorted.len());
}

#[test]
fn text_comes_back_exactly_as_it_came() {
    let (_dir, db) = new_db();
    let s = open(&db, V3_19_0);
    // Each would change if it was read and written again. The model inside an ensemble isn't the
    // model of the scorer, so nobody looks for its endpoint.
    let texts = [
        " {\"z\":1,  \"a\" : 1.50, \"a\": 1e2, \"n\": 123456789012345678901234567890}\n",
        "{\"name\": \"é\\u00e9 \\/ 😀\\ud83d\\ude00\", \"instructions_judge_pydantic_data\": {}}",
        "{\"ensemble_scorer_data\":{\"scorers\":[{\"instructions_judge_pydantic_data\":{\"model\":\"gateway:/nope\"}}]}}",
        "{ }",
    ];
    for text in texts {
        let new = s.register_scorer("0", "a", text).unwrap();
        assert_eq!(new.serialized_scorer, text);
        let latest = s.get_scorer("0", "a", None).unwrap();
        // Also the time of creation, and everything else.
        assert_eq!(latest, new);
        assert_eq!(s.list_scorers(&in_experiment("0")).unwrap(), [new]);
    }
    let versions = s.list_scorer_versions("0", "a").unwrap();
    let found: Vec<_> = versions.iter().map(|v| &v.serialized_scorer).collect();
    assert_eq!(found, texts.iter().collect::<Vec<_>>());
    let stored = "SELECT serialized_scorer FROM scorer_versions ORDER BY scorer_version";
    assert_eq!(rows(&db, stored), texts);
    for version in versions {
        let age = util::now_ms() - version.creation_time.expect("no time");
        assert!((0..600_000).contains(&age), "{age} ms ago");
    }
}

// ---------------------------------------------------------------------------
// experiments
// ---------------------------------------------------------------------------

#[test]
fn every_call_needs_an_active_experiment() {
    let (_dir, db) = new_db();
    let s = open(&db, V3_19_0);
    let id = s.create_experiment("gone", None, &[]).unwrap();
    s.register_scorer(&id, "a", JUDGE).unwrap();
    s.delete_experiment(&id).unwrap();
    let all_calls = |id: &str| {
        let none = BTreeMap::new();
        vec![
            ("register", s.register_scorer(id, "a", JUDGE).map(drop)),
            ("list", s.list_scorers(&in_experiment(id)).map(drop)),
            ("versions", s.list_scorer_versions(id, "a").map(drop)),
            ("get", s.get_scorer(id, "a", None).map(drop)),
            ("get 1", s.get_scorer(id, "a", Some(1)).map(drop)),
            ("delete", s.delete_scorer(id, "a", None)),
            ("delete 1", s.delete_scorer(id, "a", Some(1))),
            ("tags", s.update_scorer_tags(id, "a", &none, &[])),
            (
                "online",
                s.set_online_scoring_config(id, "a", 0.0, None).map(drop),
            ),
        ]
    };
    let deleted = "The experiment 1 must be in the 'active' state. Current state is deleted.";
    for (id, code, message) in [
        ("1", ErrorCode::InvalidParameterValue, deleted),
        (
            "99",
            ErrorCode::ResourceDoesNotExist,
            "No Experiment with id=99 exists",
        ),
    ] {
        for (call, result) in all_calls(id) {
            assert_eq!(error(result), (code, message.into()), "{call}");
        }
    }
    for (call, result) in all_calls("x") {
        assert_eq!(error(result).0, ErrorCode::InvalidParameterValue, "{call}");
    }
    assert_eq!(list(&s, &ScorerScope::AllActive), []);
    s.restore_experiment(&id).unwrap();
    assert_eq!(list(&s, &ScorerScope::AllActive), [(id, "a".into(), 1)]);
}

#[test]
fn list_takes_many_ids_and_sorts_them_as_numbers() {
    let (_dir, db) = new_db();
    let s = open(&db, V3_19_0);
    for i in 1..=11 {
        let id = s.create_experiment(&format!("e{i}"), None, &[]).unwrap();
        s.register_scorer(&id, "b", JUDGE).unwrap();
        s.register_scorer(&id, "a", JUDGE).unwrap();
    }
    s.delete_experiment("3").unwrap();
    let scorers_of = |ids: &[i32]| -> Vec<(String, String, i64)> {
        let each = |i: &i32| ["a", "b"].map(|name| (i.to_string(), name.to_string(), 1));
        ids.iter().flat_map(each).collect()
    };
    let several = |ids: &[&str]| list(&s, &ScorerScope::Experiments(strings(ids)));
    assert_eq!(several(&["10", "3", "2", "99", "10"]), scorers_of(&[2, 10]));
    assert_eq!(several(&["3"]), []);
    // Nothing was asked for. That isn't the same as everything.
    assert_eq!(several(&[]), []);
    let active = scorers_of(&[1, 2, 4, 5, 6, 7, 8, 9, 10, 11]);
    assert_eq!(list(&s, &ScorerScope::AllActive), active);

    // More than SQLite takes as parameters of one query. The ends are the same ones.
    let mut many: Vec<String> = (2..40_000).map(|i| i.to_string()).collect();
    many.extend(strings(&["2", "1", "11"]));
    let scope = ScorerScope::Experiments(many.clone());
    assert_eq!(list(&s, &scope), active);
    for bad in ["x", "", "1.5", "1 OR 1=1"] {
        many.push(bad.into());
        let result = s.list_scorers(&ScorerScope::Experiments(many.clone()));
        assert_eq!(error(result).0, ErrorCode::InvalidParameterValue, "{bad:?}");
        many.pop();
    }
}

#[test]
fn list_is_fast_with_many_versions() {
    let (_dir, db) = new_db();
    let s = open(&db, V3_19_0);
    sql(
        &db,
        "WITH n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2000)
         INSERT INTO scorers SELECT 0, printf('s%04d', i), printf('id-%d', i) FROM n;
         WITH n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 20)
         INSERT INTO scorer_versions
         SELECT scorer_id, i, json_object('text', hex(zeroblob(1000))), 1 FROM scorers, n;
         INSERT INTO scorer_tags SELECT scorer_id, 'name', scorer_name FROM scorers;",
    );
    let start = Instant::now();
    let all = s.list_scorers(&ScorerScope::AllActive).unwrap();
    let time = start.elapsed();
    assert_eq!(all.len(), 2000);
    for (i, v) in all.iter().enumerate() {
        // Version 20, although "9" is the last one as text.
        assert_eq!(v.scorer_version, 20);
        assert_eq!(v.scorer_name, format!("s{:04}", i + 1));
        assert_eq!(v.tags["name"], v.scorer_name);
    }
    // It should be far under 100 ms. This is a slow build on a busy machine.
    assert!(time < Duration::from_secs(1), "{time:?}");
}

// ---------------------------------------------------------------------------
// tags
// ---------------------------------------------------------------------------

#[test]
fn tags_change_completely_or_not_at_all() {
    let (_dir, db) = new_db();
    let s = open(&db, V3_19_0);
    for name in ["a", "a", "other"] {
        s.register_scorer("0", name, JUDGE).unwrap();
    }
    let update = |set: &[(&str, &str)], delete: &[&str]| {
        s.update_scorer_tags("0", "a", &tags(set), &strings(delete))
    };
    update(&[("keep", "1"), ("old", "2"), ("Old", "3")], &[]).unwrap();
    // As long as MLflow allows, with characters of two bytes.
    let (key, value) = ("é".repeat(250), "ü".repeat(8001));
    let long = [("keep", "é\n"), (&key, &value), ("empty", "")];
    update(&long, &["old", "old", "not there"]).unwrap();
    let wanted = tags(&[
        ("keep", "é\n"),
        ("Old", "3"),
        ("empty", ""),
        (&key, &"ü".repeat(8000)),
    ]);
    let check = |what: &str| {
        for version in s.list_scorer_versions("0", "a").unwrap() {
            assert!(version.tags == wanted, "{what}: version {version:?}");
        }
        let listed = s.list_scorers(&in_experiment("0")).unwrap();
        assert!(listed[0].tags == wanted, "{what}: {listed:?}");
        assert_eq!(listed[1].tags, tags(&[]), "{what}");
    };
    check("after the update");

    // In the order of the map, "$" comes before "new", and "z$" after it.
    let too_long = "k".repeat(251);
    for (what, set, delete) in [
        ("a bad key", &[("new", "x"), ("z$", "x")][..], &["keep"][..]),
        ("a bad first key", &[("$", "x"), ("new", "x")], &["keep"]),
        ("a long key", &[("new", "x"), (&too_long, "x")], &["keep"]),
        ("no key", &[("", "x"), ("new", "x")], &["keep"]),
        ("a bad key to delete", &[("new", "x")], &["keep", "z$"]),
        (
            "a long key to delete",
            &[("new", "x")],
            &["keep", &too_long],
        ),
        (
            "the same key",
            &[("keep", "x"), ("new", "x")],
            &["Old", "keep"],
        ),
    ] {
        let (code, message) = error(update(set, delete));
        assert_eq!(code, ErrorCode::InvalidParameterValue, "{what}: {message}");
        check(what);
    }
}

#[test]
fn scorers_work_without_tags_in_3_18_2() {
    let (_dir, db) = new_db();
    let s = open(&db, V3_18_2);
    s.register_scorer("0", "a", JUDGE).unwrap();
    s.register_scorer("0", "a", JUDGE).unwrap();
    for (set, delete) in [(&[("k", "v")][..], &[][..]), (&[], &["k"])] {
        let result = s.update_scorer_tags("0", "a", &tags(set), &strings(delete));
        let (code, message) = error(result);
        assert_eq!(code, ErrorCode::InvalidParameterValue, "{message}");
        for version in ["3.18.2", "3.19.0"] {
            assert!(message.contains(version), "{message}");
        }
    }
    s.update_scorer_tags("0", "a", &tags(&[]), &[]).unwrap();

    let found = s.list_scorers(&ScorerScope::AllActive).unwrap();
    assert_eq!(found[0].tags, tags(&[]));
    assert_eq!(s.get_scorer("0", "a", Some(1)).unwrap().tags, tags(&[]));
    assert_eq!(s.list_scorer_versions("0", "a").unwrap().len(), 2);
    s.set_online_scoring_config("0", "a", 0.0, None).unwrap();
    s.delete_scorer("0", "a", Some(1)).unwrap();
    s.delete_scorer("0", "a", None).unwrap();
    assert_eq!(list(&s, &ScorerScope::AllActive), []);
    let table = "SELECT name FROM sqlite_master WHERE name = 'scorer_tags'";
    assert!(rows(&db, table).is_empty(), "the schema was changed");
}

// ---------------------------------------------------------------------------
// gateway models
// ---------------------------------------------------------------------------

/// What MLflow writes for `create_gateway_endpoint`, without the model behind it.
fn add_endpoint(db: &Path, id: &str, name: &str) {
    let columns = "endpoint_id, name, created_at, last_updated_at, usage_tracking, workspace";
    sql(
        db,
        &format!("INSERT INTO endpoints ({columns}) VALUES ('{id}', '{name}', 1, 1, 1, 'default')"),
    );
}

/// What MLflow writes for a new scorer with one version.
fn add_scorer(db: &Path, name: &str, id: &str, text: &str) {
    let text = text.replace('\'', "''");
    sql(
        db,
        &format!(
            "INSERT INTO scorers (experiment_id, scorer_name, scorer_id) VALUES (0, '{name}', '{id}');
             INSERT INTO scorer_versions (scorer_id, scorer_version, serialized_scorer, creation_time)
             VALUES ('{id}', 1, '{text}', 1798897397843);"
        ),
    );
}

fn with_model(model: &str) -> String {
    JUDGE.replace("openai:/gpt-5", model)
}

#[test]
fn gateway_models_are_stored_by_id_and_shown_by_name() {
    let (_dir, db) = new_db();
    let s = open(&db, V3_19_0);
    add_endpoint(&db, "e-1", "first");
    add_endpoint(&db, "e-2", "second");

    // How `make_judge` writes it, with what a JSON library likes to change: order, numbers, escapes.
    let python = |model: &str| {
        format!(
            r#"{{"name": "j", "aggregations": [], "call_source": null, "instructions_judge_pydantic_data": {{"instructions": "{{{{ outputs }}}} \u00e9 \ud83d\ude00 \"/\\\n\t", "model": "{model}", "inference_params": {{"top_p": 1.0, "temperature": 1e-05, "seed": 12345678901234567890}}}}, "ensemble_scorer_data": null, "a": {{}}}}"#
        )
    };
    let new = s
        .register_scorer("0", "a", &python("gateway:/first"))
        .unwrap();
    assert_eq!(new.serialized_scorer, python("gateway:/first"));
    let stored = "SELECT serialized_scorer FROM scorer_versions ORDER BY rowid DESC LIMIT 1";
    assert_eq!(rows(&db, stored), [python("gateway:/e-1")]);
    assert_eq!(s.get_scorer("0", "a", None).unwrap(), new);

    // Another program writes it without spaces. MLflow's answer to this is in `wanted`.
    let compact = r#"{"z":1,"instructions_judge_pydantic_data":{"model":"gateway:/second","instructions":"é😀"},"b":[1,2],"t":1.50}"#;
    let wanted = r#"{"z": 1, "instructions_judge_pydantic_data": {"model": "gateway:/second", "instructions": "\u00e9\ud83d\ude00"}, "b": [1, 2], "t": 1.5}"#;
    let second = s.register_scorer("0", "a", compact).unwrap();
    assert_eq!(second.serialized_scorer, wanted);
    let by_id = wanted.replace("gateway:/second", "gateway:/e-2");
    assert_eq!(rows(&db, stored), [by_id]);

    // Only the endpoint of the last registration is linked.
    let binding = rows(
        &db,
        "SELECT endpoint_id || ' ' || resource_type || ' ' || resource_id || ' ' || display_name
         FROM endpoint_bindings",
    );
    assert_eq!(binding, [format!("e-2 scorer {} a", new.scorer_id)]);

    // The name of today, and no model if the endpoint is gone.
    sql(
        &db,
        "UPDATE endpoints SET name = 'new é' WHERE endpoint_id = 'e-1';
         PRAGMA foreign_keys = ON;
         DELETE FROM endpoints WHERE endpoint_id = 'e-2';",
    );
    let versions = s.list_scorer_versions("0", "a").unwrap();
    let found: Vec<_> = versions.iter().map(|v| &*v.serialized_scorer).collect();
    let today = python(r"gateway:/new \u00e9");
    let gone = wanted.replace("\"gateway:/second\"", "null");
    assert_eq!(found, [&today, &gone]);
    assert_eq!(s.get_scorer("0", "a", Some(1)).unwrap(), versions[0]);
    assert_eq!(s.get_scorer("0", "a", None).unwrap(), versions[1]);
    assert_eq!(s.list_scorers(&in_experiment("0")).unwrap(), versions[1..]);
}

#[test]
fn gateway_models_are_found_in_every_kind_of_scorer() {
    let (_dir, db) = new_db();
    let s = open(&db, V3_19_0);
    add_endpoint(&db, "e-1", "first");
    for (name, text) in [
        (
            "built-in",
            r#"{"builtin_scorer_pydantic_data": {"name": "safety", "model": "MODEL"}}"#,
        ),
        (
            "memory",
            r#"{"memory_augmented_judge_data": {"base_judge": {"instructions_judge_pydantic_data": {"model": "MODEL"}}, "k": 1}}"#,
        ),
        (
            "library",
            r#"{"third_party_scorer_data": {"kwargs": {"model": "x"}, "model": "MODEL"}}"#,
        ),
        // The Python client writes the other kinds as null.
        (
            "nulls",
            r#"{"instructions_judge_pydantic_data": null, "builtin_scorer_pydantic_data": {"model": "MODEL"}}"#,
        ),
    ] {
        let by_name = text.replace("MODEL", "gateway:/first");
        let new = s.register_scorer("0", name, &by_name).unwrap();
        assert_eq!(new.serialized_scorer, by_name);
        let sql = format!(
            "SELECT serialized_scorer FROM scorer_versions WHERE scorer_id = '{}'",
            new.scorer_id
        );
        assert_eq!(rows(&db, &sql), [text.replace("MODEL", "gateway:/e-1")]);
        assert_eq!(s.get_scorer("0", name, None).unwrap(), new);

        let unknown = text.replace("MODEL", "gateway:/nope");
        let message = "GatewayEndpoint not found (name='nope')".to_string();
        let wanted = (ErrorCode::ResourceDoesNotExist, message);
        assert_eq!(error(s.register_scorer("0", "new", &unknown)), wanted);
        // The id isn't a name.
        let by_id = text.replace("MODEL", "gateway:/e-1");
        let code = error(s.register_scorer("0", "new", &by_id)).0;
        assert_eq!(code, ErrorCode::ResourceDoesNotExist);
        let blank = text.replace("MODEL", " ");
        let code = error(s.register_scorer("0", "new", &blank)).0;
        assert_eq!(code, ErrorCode::InvalidParameterValue);
    }
    let left = "SELECT scorer_name FROM scorers WHERE scorer_name = 'new'";
    assert!(
        rows(&db, left).is_empty(),
        "a refused scorer left something"
    );
}

// ---------------------------------------------------------------------------
// online settings
// ---------------------------------------------------------------------------

#[test]
fn online_settings_are_replaced_and_survive_a_refused_call() {
    for schema in [V3_19_0, V3_18_2] {
        let (_dir, db) = new_db();
        let s = open(&db, schema);
        add_endpoint(&db, "e-1", "first");
        add_scorer(&db, "a", "id-a", &with_model("gateway:/e-1"));
        add_scorer(&db, "b", "id-b", JUDGE);
        // MLflow can have turned it on.
        sql(
            &db,
            "INSERT INTO online_scoring_configs VALUES ('c-1', 'id-a', 0.25, 0, 'status = ''OK''')",
        );
        let ids = strings(&["id-b", "x", "id-a"]);
        let get = || s.get_online_scoring_configs(&ids).unwrap();
        let of_mlflow = OnlineScoringConfig {
            online_scoring_config_id: "c-1".into(),
            scorer_id: "id-a".into(),
            sample_rate: 0.25,
            experiment_id: "0".into(),
            filter_string: Some("status = 'OK'".into()),
        };
        assert_eq!(get(), std::slice::from_ref(&of_mlflow));
        assert_eq!(s.get_online_scoring_configs(&[]).unwrap(), []);

        let set = |name, rate, filter| s.set_online_scoring_config("0", name, rate, filter);
        // All is fine, but ru-flow can't do it.
        let (code, message) = error(set("a", 0.5, None));
        assert_eq!(code, ErrorCode::NotImplemented, "{message}");
        for word in ["ru-flow", "change"] {
            assert!(message.contains(word), "no '{word}' in: {message}");
        }
        for (rate, filter) in [
            (1.5, None),
            (-0.1, None),
            (f64::NAN, None),
            (f64::INFINITY, None),
            (0.0, Some("nope nope")),
            (0.0, Some("nope = 'x'")), // the grammar is fine, the word isn't
        ] {
            let code = error(set("a", rate, filter)).0;
            assert_eq!(code, ErrorCode::InvalidParameterValue, "{rate} {filter:?}");
        }
        let message = "Scorer 'b' does not use a gateway model. Automatic evaluation is only supported for scorers that use gateway models.";
        let wanted = (ErrorCode::InvalidParameterValue, message.to_string());
        assert_eq!(error(set("b", 1.0, None)), wanted);
        assert_eq!(get(), [of_mlflow], "a refused call changed something");

        // Turning it off always works. Nothing of the old settings stays.
        for filter in [Some("tags.a = 'b'"), Some(""), None] {
            let new = set("a", 0.0, filter).unwrap();
            assert_eq!(new.filter_string.as_deref(), filter);
            assert_eq!((new.sample_rate, &*new.experiment_id), (0.0, "0"));
            assert_eq!(get(), [new]);
        }
        set("b", 0.0, None).unwrap();
        assert_eq!(get().len(), 2);
    }
}

const EXPECTS: &str = r#"{"name": "j", "instructions_judge_pydantic_data": {"instructions": "Is {{ outputs }} {{expectations}}?", "model": "gateway:/e-1"}}"#;

#[test]
fn turning_a_scorer_on_is_checked_as_in_mlflow() {
    let (_dir, db) = new_db();
    let s = open(&db, V3_19_0);
    add_endpoint(&db, "e-1", "first");
    // Older versions of MLflow stored options that are refused today.
    let options = |model: &str, options: &str| {
        let params = format!("\"inference_params\": {options}, \"model\": \"{model}\"");
        with_model(model).replace(&format!("\"model\": \"{model}\""), &params)
    };
    let region = options("openai:/x", r#"{"aws_region_name": "SECRET.example"}"#);
    let base = options("gateway:/e-1", r#"{"api_base": "http://SECRET"}"#);
    let credentials = options(
        "gateway:/e-1",
        r#"{"vertex_credentials": {"type": "SECRET"}}"#,
    );
    for (name, text, parts) in [
        (
            "region",
            region.as_str(),
            &["Scorer 'region' cannot be used for automatic evaluation: ", "'aws_region_name'"][..],
        ),
        (
            "base",
            &base,
            &["Scorer 'base' cannot be used for automatic evaluation: ", "'api_base'"],
        ),
        (
            "key",
            &credentials,
            &["Scorer 'key' cannot be used for automatic evaluation: ", "'vertex_credentials'"],
        ),
        (
            "expects",
            EXPECTS,
            &["Scorer 'expects' requires expectations, but scorers with expectations are not currently supported for automatic evaluation."],
        ),
        (
            "code",
            r#"{"name": "mine", "call_source": "return 1"}"#,
            &["Scorer 'code' does not use a gateway model."],
        ),
    ] {
        add_scorer(&db, name, name, text);
        let (code, message) = error(s.set_online_scoring_config("0", name, 0.5, None));
        assert_eq!(code, ErrorCode::InvalidParameterValue, "{message}");
        for part in parts {
            assert!(message.contains(part), "no \"{part}\" in: {message}");
        }
        assert!(!message.contains("SECRET"), "{message}");
        // Off works for all of them.
        s.set_online_scoring_config("0", name, 0.0, None).unwrap();
    }
    // The latest version counts.
    s.register_scorer("0", "code", &with_model("gateway:/first"))
        .unwrap();
    let code = error(s.set_online_scoring_config("0", "code", 0.5, None)).0;
    assert_eq!(code, ErrorCode::NotImplemented);
}

// ---------------------------------------------------------------------------
// read-only databases
// ---------------------------------------------------------------------------

#[test]
fn unknown_databases_show_their_scorers_and_do_not_change() {
    // The last one is like an older database, which has no table for tags.
    for (schema, journal) in [(V3_19_0, "delete"), (V3_19_0, "wal"), (V3_18_2, "delete")] {
        let (dir, db) = new_db();
        open(&db, schema);
        add_endpoint(&db, "e-1", "first");
        add_scorer(&db, "a", "id-a", &with_model("gateway:/e-1"));
        if schema == V3_19_0 {
            sql(&db, "INSERT INTO scorer_tags VALUES ('id-a', 'k', 'v')");
        }
        sql(
            &db,
            &format!(
                "INSERT INTO online_scoring_configs VALUES ('c-1', 'id-a', 0.25, 0, NULL);
                 UPDATE alembic_version SET version_num = '0123456789ab';
                 PRAGMA journal_mode = {journal};"
            ),
        );
        let before = std::fs::read(&db).unwrap();

        let s = open(&db, V3_19_0);
        assert!(s.is_read_only());
        let found = s.get_scorer("0", "a", None).unwrap();
        assert_eq!(found.serialized_scorer, with_model("gateway:/first"));
        let some = tags(&[("k", "v")]);
        let wanted = if schema == V3_19_0 { &some } else { &tags(&[]) };
        assert_eq!(&found.tags, wanted);
        for scope in [ScorerScope::AllActive, in_experiment("0")] {
            let all = s.list_scorers(&scope).unwrap();
            assert_eq!(all, std::slice::from_ref(&found));
        }
        assert_eq!(s.list_scorer_versions("0", "a").unwrap(), [found]);
        let configs = s.get_online_scoring_configs(&strings(&["id-a"])).unwrap();
        assert_eq!(configs[0].sample_rate, 0.25);

        let key = strings(&["k"]);
        for (what, result) in [
            ("register", s.register_scorer("0", "a", JUDGE).map(drop)),
            ("register new", s.register_scorer("0", "b", JUDGE).map(drop)),
            ("delete", s.delete_scorer("0", "a", None)),
            ("delete 1", s.delete_scorer("0", "a", Some(1))),
            ("set tag", s.update_scorer_tags("0", "a", &some, &[])),
            (
                "delete tag",
                s.update_scorer_tags("0", "a", &tags(&[]), &key),
            ),
            (
                "online",
                s.set_online_scoring_config("0", "a", 0.0, None).map(drop),
            ),
        ] {
            let (code, message) = error(result);
            assert_eq!(code, ErrorCode::PermissionDenied, "{what}: {message}");
            assert!(message.contains("read-only"), "{what}: {message}");
        }
        drop(s);
        // Not assert_eq, which would print both files.
        let same = std::fs::read(&db).unwrap() == before;
        assert!(same, "the file changed (journal mode {journal})");
        if journal == "delete" {
            let files = std::fs::read_dir(dir.path()).unwrap().count();
            assert_eq!(files, 1, "there are new files");
        }
    }
}
