//! The calls for scorers, compared with what MLflow 3.19.0 answered to the same requests.

use ruflow_server::AppState;
use ruflow_store::SqliteStore;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;

fn serve() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("mlflow.db");
    let store = SqliteStore::open(db.to_str().unwrap(), "mlflow-artifacts:/").unwrap();
    let state = Arc::new(AppState::from_sqlite(Arc::new(store), None));
    let address = ruflow_server::spawn_background(state, "127.0.0.1", 0).unwrap();
    (dir, format!("http://{address}"))
}

fn encode(text: &str) -> String {
    text.bytes().map(|b| format!("%{b:02X}")).collect()
}

/// `{"a": "1", "b": ["2", "3"]}` as `a=1&b=2&b=3`.
fn query(body: &Value) -> String {
    let mut parts = Vec::new();
    for (key, value) in body.as_object().into_iter().flatten() {
        let values = match value {
            Value::Array(all) => all.iter().collect(),
            one => vec![one],
        };
        for value in values {
            let text = value.as_str().map_or(value.to_string(), String::from);
            parts.push(format!("{key}={}", encode(&text)));
        }
    }
    parts.join("&")
}

/// Status and JSON. What isn't JSON comes back as text.
fn send(method: &str, url: &str, body: &str) -> (u16, Value) {
    let request = ureq::request(method, url);
    let answer = if body.is_empty() {
        request.call()
    } else {
        request
            .set("Content-Type", "application/json")
            .send_string(body)
    };
    let answer = match answer {
        Ok(answer) | Err(ureq::Error::Status(_, answer)) => answer,
        Err(error) => panic!("{method} {url}: {error}"),
    };
    let status = answer.status();
    let text = answer.into_string().unwrap();
    (
        status,
        serde_json::from_str(&text).unwrap_or(Value::String(text)),
    )
}

// ---------------------------------------------------------------------------
// the recording
// ---------------------------------------------------------------------------

/// What the short forms in the recording stand for.
#[derive(Default)]
struct Names {
    texts: HashMap<String, String>,
    ids: HashMap<String, String>,
}

impl Names {
    fn long(&self, short: &str) -> String {
        if let Some(text) = short.strip_prefix('$') {
            return self.texts[text].clone();
        }
        if let Some((times, letter)) = short
            .strip_prefix('<')
            .and_then(|s| s.strip_suffix('>')?.split_once(" x "))
        {
            return letter.repeat(times.parse().unwrap());
        }
        self.ids.get(short).cloned().unwrap_or(short.into())
    }

    fn expand(&self, value: &Value) -> Value {
        match value {
            Value::String(s) => json!(self.long(s)),
            Value::Array(all) => all.iter().map(|v| self.expand(v)).collect(),
            Value::Object(all) => all
                .iter()
                .map(|(k, v)| (self.long(k), self.expand(v)))
                .collect::<Map<_, _>>()
                .into(),
            other => other.clone(),
        }
    }

    /// Also learns the ids that it sees for the first time.
    fn matches(&mut self, wanted: &Value, found: &Value) -> bool {
        match (wanted, found) {
            (Value::String(w), _) if w == "<time>" => found
                .as_i64()
                .is_some_and(|t| (1_600_000_000_000..10_000_000_000_000).contains(&t)),
            (Value::String(w), Value::String(f)) if w.starts_with("<id") => {
                let new = !self.ids.contains_key(w) && !self.ids.values().any(|id| id == f);
                if new {
                    self.ids.insert(w.clone(), f.clone());
                }
                self.ids.get(w) == Some(f)
            }
            (Value::String(w), Value::String(f)) => self.long(w) == *f,
            (Value::Number(w), Value::Number(f)) => w.as_f64() == f.as_f64(),
            (Value::Array(w), Value::Array(f)) => {
                w.len() == f.len() && w.iter().zip(f).all(|(w, f)| self.matches(w, f))
            }
            (Value::Object(w), Value::Object(f)) => {
                w.len() == f.len()
                    && w.iter().all(|(key, w)| {
                        f.get(&self.long(key))
                            .is_some_and(|found| self.matches(w, found))
                    })
            }
            _ => wanted == found,
        }
    }
}

#[test]
fn answers_are_those_of_mlflow() {
    let recording = include_str!("fixtures/mlflow_scorers.txt");
    for prefix in ["api", "ajax-api"] {
        let mut names = Names::default();
        let mut wrong = Vec::new();
        let mut count = 0;
        let mut server = serve();
        let mut note = "";
        let mut lines = recording.lines();
        while let Some(line) = lines.next() {
            if let Some((name, text)) = line.strip_prefix('$').and_then(|l| l.split_once(" = ")) {
                // A scorer as it is, other text as JSON.
                let text = serde_json::from_str::<String>(text).unwrap_or(text.into());
                names.texts.insert(name.into(), text);
            } else if line.starts_with("===") {
                server = serve();
                names.ids.clear();
            } else if let Some(text) = line.strip_prefix("# ") {
                note = text;
            } else if !line.is_empty() {
                let mut parts = line.splitn(3, ' ');
                let (method, path) = (parts.next().unwrap(), parts.next().unwrap());
                let short = parts.next().unwrap_or_default();
                let sent = serde_json::from_str(short).map(|v| names.expand(&v));
                if let Ok(Some(scorer)) = sent.as_ref().map(|v| v["serialized_scorer"].as_str()) {
                    names.texts.insert("sent".into(), scorer.into());
                }
                let version = if path.starts_with("scorers/") {
                    "3.0"
                } else {
                    "2.0"
                };
                let url = format!("{}/{prefix}/{version}/mlflow/{path}", server.1);
                let (status, mut answer) = match (method, &sent) {
                    ("GET", Ok(body)) => send(method, &format!("{url}?{}", query(body)), ""),
                    (_, Ok(body)) => send(method, &url, &body.to_string()),
                    (_, Err(_)) => send(method, &url, short), // isn't JSON, on purpose
                };
                // MLflow also sends "error_class" and "sqlstate".
                if let (true, Some(error)) = (status != 200, answer.as_object_mut()) {
                    error.retain(|key, _| key == "error_code" || key == "message");
                }

                let wanted = lines.next().unwrap();
                let (code, body) = wanted.split_once(' ').unwrap();
                let body = serde_json::from_str(body).unwrap();
                if code != status.to_string() || !names.matches(&body, &answer) {
                    wrong.push(format!(
                        "# {note}\n{line}\nMLflow:  {wanted}\nru-flow: {status} {answer}\n"
                    ));
                }
                count += 1;
            }
        }
        assert!(count > 100, "the recording was not read: {count} requests");
        let some = wrong.iter().take(10).cloned().collect::<Vec<_>>();
        assert!(
            wrong.is_empty(),
            "/{prefix}: {} of {count} answers are different, the first ones are\n\n{}",
            wrong.len(),
            some.join("\n")
        );
    }
}

// ---------------------------------------------------------------------------
// where ru-flow is different on purpose
// ---------------------------------------------------------------------------

/// MLflow answers 500 to these.
#[test]
fn json_of_the_wrong_type_is_the_error_of_who_sent_it() {
    let (_dir, url) = serve();
    let url = format!("{url}/api/3.0/mlflow/scorers");
    let register = |scorer: &str| {
        let body = json!({"experiment_id": "0", "name": "x", "serialized_scorer": scorer});
        send("POST", &format!("{url}/register"), &body.to_string())
    };
    let set_rate = |rate: Value| {
        let body = json!({"experiment_id": "0", "name": "x", "sample_rate": rate});
        send("PUT", &format!("{url}/online-config"), &body.to_string())
    };
    let refused = |what: &str, (status, answer): (u16, Value), word: &str| {
        assert_eq!(status, 400, "{what}: {answer}");
        assert_eq!(answer["error_code"], "INVALID_PARAMETER_VALUE", "{what}");
        let message = answer["message"].as_str().unwrap();
        assert!(message.contains(word), "{what}: {message}");
    };
    for scorer in ["[]", "1", "null", "true", r#""text""#, r#"[{"name": "x"}]"#] {
        refused(scorer, register(scorer), "object");
    }
    let list = format!("{url}/list?experiment_id=0");
    assert_eq!(send("GET", &list, ""), (200, json!({})));

    assert_eq!(register("{}").0, 200);
    for rate in [json!("x"), json!(""), json!([0]), json!({}), json!("nan")] {
        refused(&rate.to_string(), set_rate(rate.clone()), "sample_rate");
    }
}
