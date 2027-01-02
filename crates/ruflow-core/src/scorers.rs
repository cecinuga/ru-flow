// Contains material from MLflow 3.19.0, Copyright 2018 Databricks, Inc., licensed under Apache-2.0.
// Changed for ru-flow: see NOTICE at the root of the repository.

//! What is inside a stored scorer: its model, and the checks MLflow runs before it stores one
//! (`mlflow/genai/scorers/scorer_utils.py`, `mlflow/utils/validation.py`).

use crate::error::{MlflowError, Result};
use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use std::collections::{BTreeSet, HashMap};
use std::fmt::{self, Write};

/// Why tags can't be changed in a database of MLflow 3.18.2.
pub const NO_SCORER_TAGS: &str =
    "This database has the schema of MLflow 3.18.2. Scorer tags need the schema of MLflow 3.19.0.";

const JUDGE: &str = "instructions_judge_pydantic_data";
const BUILTIN: &str = "builtin_scorer_pydantic_data";
const MEMORY: &str = "memory_augmented_judge_data";
const THIRD_PARTY: &str = "third_party_scorer_data";

/// Options that choose where an LLM client sends its requests.
const DESTINATION_KEYS: [&str; 10] = [
    "api_base",
    "base_url",
    "model_list",
    "fallbacks",
    "custom_llm_provider",
    "aws_bedrock_runtime_endpoint",
    "aws_sts_endpoint",
    "sagemaker_base_url",
    "gigachat_auth_url",
    "oauth_token_url",
];
/// Options that become part of a host name.
const REGION_KEYS: [&str; 3] = ["aws_region_name", "vertex_location", "vertex_ai_location"];
const VERTEX_KEYS: [&str; 2] = ["vertex_credentials", "vertex_ai_credentials"];

/// JSON that keeps the order of its keys and prints like Python's `json.dumps`. MLflow writes a
/// scorer again when it changes the model, and the result has to be the same.
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Int(i128),
    Float(f64),
    Str(String),
    List(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    pub fn parse(text: &str) -> Result<Json> {
        serde_json::from_str(text)
            .map_err(|_| MlflowError::invalid("serialized_scorer must be valid JSON"))
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn get_mut(&mut self, key: &str) -> Option<&mut Json> {
        match self {
            Json::Object(fields) => fields.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }

    /// The name of the type in Python, for messages.
    pub fn type_name(&self) -> &'static str {
        match self {
            Json::Null => "NoneType",
            Json::Bool(_) => "bool",
            Json::Int(_) => "int",
            Json::Float(_) => "float",
            Json::Str(_) => "str",
            Json::List(_) => "list",
            Json::Object(_) => "dict",
        }
    }

    fn is_truthy(&self) -> bool {
        match self {
            Json::Null => false,
            Json::Bool(b) => *b,
            Json::Int(n) => *n != 0,
            Json::Float(n) => *n != 0.0,
            Json::Str(s) => !s.is_empty(),
            Json::List(l) => !l.is_empty(),
            Json::Object(o) => !o.is_empty(),
        }
    }

    /// Call `f` for this value and every one inside it.
    fn walk<'a>(&'a self, f: &mut dyn FnMut(&'a Json) -> Result<()>) -> Result<()> {
        f(self)?;
        match self {
            Json::List(l) => l.iter().try_for_each(|v| v.walk(f)),
            Json::Object(o) => o.iter().try_for_each(|(_, v)| v.walk(f)),
            _ => Ok(()),
        }
    }
}

impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Json, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Json;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("JSON")
            }
            fn visit_unit<E>(self) -> std::result::Result<Json, E> {
                Ok(Json::Null)
            }
            fn visit_bool<E>(self, v: bool) -> std::result::Result<Json, E> {
                Ok(Json::Bool(v))
            }
            fn visit_i64<E>(self, v: i64) -> std::result::Result<Json, E> {
                Ok(Json::Int(v.into()))
            }
            fn visit_u64<E>(self, v: u64) -> std::result::Result<Json, E> {
                Ok(Json::Int(v.into()))
            }
            fn visit_f64<E>(self, v: f64) -> std::result::Result<Json, E> {
                Ok(Json::Float(v))
            }
            fn visit_str<E>(self, v: &str) -> std::result::Result<Json, E> {
                Ok(Json::Str(v.to_string()))
            }
            fn visit_string<E>(self, v: String) -> std::result::Result<Json, E> {
                Ok(Json::Str(v))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> std::result::Result<Json, A::Error> {
                let mut out = Vec::new();
                while let Some(v) = a.next_element()? {
                    out.push(v);
                }
                Ok(Json::List(out))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> std::result::Result<Json, A::Error> {
                // A repeated key keeps its first place and gets the last value, like in Python.
                let mut out: Vec<(String, Json)> = Vec::new();
                let mut places: HashMap<String, usize> = HashMap::new();
                while let Some((k, v)) = a.next_entry::<String, Json>()? {
                    if let Some(&i) = places.get(&k) {
                        out[i].1 = v;
                    } else {
                        places.insert(k.clone(), out.len());
                        out.push((k, v));
                    }
                }
                Ok(Json::Object(out))
            }
        }
        d.deserialize_any(V)
    }
}

impl fmt::Display for Json {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Json::Null => f.write_str("null"),
            Json::Bool(b) => write!(f, "{b}"),
            Json::Int(n) => write!(f, "{n}"),
            Json::Float(n) => f.write_str(&python_float(*n)),
            Json::Str(s) => write_str(f, s),
            Json::List(l) => {
                f.write_char('[')?;
                for (i, v) in l.iter().enumerate() {
                    f.write_str(if i > 0 { ", " } else { "" })?;
                    write!(f, "{v}")?;
                }
                f.write_char(']')
            }
            Json::Object(o) => {
                f.write_char('{')?;
                for (i, (k, v)) in o.iter().enumerate() {
                    f.write_str(if i > 0 { ", " } else { "" })?;
                    write_str(f, k)?;
                    write!(f, ": {v}")?;
                }
                f.write_char('}')
            }
        }
    }
}

fn write_str(f: &mut fmt::Formatter<'_>, s: &str) -> fmt::Result {
    f.write_char('"')?;
    for c in s.chars() {
        match c {
            '"' => f.write_str("\\\"")?,
            '\\' => f.write_str("\\\\")?,
            '\n' => f.write_str("\\n")?,
            '\r' => f.write_str("\\r")?,
            '\t' => f.write_str("\\t")?,
            '\u{8}' => f.write_str("\\b")?,
            '\u{c}' => f.write_str("\\f")?,
            ' '..='~' => f.write_char(c)?,
            c => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    write!(f, "\\u{unit:04x}")?;
                }
            }
        }
    }
    f.write_char('"')
}

/// A float as Python prints it: `1e-05`, `1e+16`, `nan`.
pub fn python_float(n: f64) -> String {
    if n.is_nan() {
        return "nan".into();
    }
    let text = format!("{n:?}");
    match text.split_once('e') {
        None => text,
        Some((digits, exp)) => {
            let (sign, exp) = match exp.strip_prefix('-') {
                Some(exp) => ('-', exp),
                None => ('+', exp),
            };
            format!("{}e{sign}{exp:0>2}", digits.trim_end_matches(".0"))
        }
    }
}

impl Json {
    /// The value as Python's `repr` prints it.
    fn repr(&self) -> String {
        match self {
            Json::Null => "None".into(),
            Json::Bool(true) => "True".into(),
            Json::Bool(false) => "False".into(),
            Json::Str(s) => repr(s),
            Json::List(l) => {
                let items: Vec<String> = l.iter().map(Json::repr).collect();
                format!("[{}]", items.join(", "))
            }
            Json::Object(o) => {
                let items: Vec<String> = o
                    .iter()
                    .map(|(k, v)| format!("{}: {}", repr(k), v.repr()))
                    .collect();
                format!("{{{}}}", items.join(", "))
            }
            number => number.to_string(),
        }
    }
}

/// Text as Python's `repr` prints it.
fn repr(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::from(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => out.extend(['\\', c]),
            c if c.is_control() => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

// ---------------------------------------------------------------------------
// The model
// ---------------------------------------------------------------------------

impl Json {
    /// The place of this scorer's model, if it has one.
    pub fn model_mut(&mut self) -> Result<Option<&mut Json>> {
        self.model_in("serialized_scorer")
    }

    fn model_in(&mut self, what: &str) -> Result<Option<&mut Json>> {
        if !matches!(self, Json::Object(_)) {
            return Err(not_an_object(what, self));
        }
        let kind = [JUDGE, BUILTIN, MEMORY, THIRD_PARTY]
            .into_iter()
            .find(|k| self.get(k).is_some_and(Json::is_truthy));
        let Some((kind, data)) = kind.and_then(|k| Some((k, self.get_mut(k)?))) else {
            return Ok(None);
        };
        if !matches!(data, Json::Object(_)) {
            return Err(not_an_object(kind, data));
        }
        if kind == MEMORY {
            return match data.get_mut("base_judge") {
                Some(judge) => judge.model_in("memory_augmented_judge_data.base_judge"),
                None => Ok(None),
            };
        }
        Ok(data.get_mut("model").filter(|m| **m != Json::Null))
    }

    /// Whether a judge needs expectations, which traces that come in by themselves don't have.
    pub fn uses_expectations(&self) -> bool {
        let instructions = self.get(JUDGE).and_then(|d| d.get("instructions"));
        let text = instructions.and_then(Json::as_str).unwrap_or_default();
        let closed = text.matches("}}").count();
        text.split("}}").take(closed).any(|part| {
            part.rsplit_once("{{")
                .is_some_and(|(_, name)| name.trim() == "expectations")
        })
    }
}

fn not_an_object(what: &str, value: &Json) -> MlflowError {
    MlflowError::invalid(format!(
        "{what} must be a JSON object, got {}.",
        value.type_name()
    ))
}

/// The endpoint that a model like `gateway:/my-endpoint` names.
pub fn gateway_endpoint(model: &str) -> Option<&str> {
    let name = model.strip_prefix("gateway:/")?.trim_start_matches('/');
    (!name.is_empty()).then_some(name)
}

pub fn gateway_model(endpoint: &str) -> Json {
    Json::Str(format!("gateway:/{endpoint}"))
}

pub fn validate_scorer_name(name: &str) -> Result<()> {
    if name.trim().is_empty() {
        return Err(MlflowError::invalid(
            "Scorer name cannot be empty or contain only whitespace.",
        ));
    }
    Ok(())
}

pub fn validate_scorer_model(model: &Json) -> Result<()> {
    match model {
        Json::Str(s) if s.trim().is_empty() => Err(MlflowError::invalid(
            "Scorer model cannot be empty or contain only whitespace.",
        )),
        Json::Str(_) => Ok(()),
        other => Err(MlflowError::invalid(format!(
            "Scorer model must be a string, got {}.",
            other.type_name()
        ))),
    }
}

// ---------------------------------------------------------------------------
// What a server refuses
// ---------------------------------------------------------------------------

/// Check a scorer that came over the network.
pub fn validate_scorer_payload(serialized_scorer: &str, allow_custom_code: bool) -> Result<()> {
    let scorer = Json::parse(serialized_scorer)?;
    if !allow_custom_code {
        scorer.walk(&mut |v| match v.get("call_source") {
            None | Some(Json::Null) => Ok(()),
            Some(_) => Err(MlflowError::invalid(CUSTOM_CODE_DISABLED)),
        })?;
    }
    scorer.walk(&mut |v| match v.get("call_source") {
        Some(Json::Str(code)) if code.trim().is_empty() => {
            let name = ["name", "original_func_name"]
                .into_iter()
                .filter_map(|k| v.get(k)?.as_str())
                .find(|n| !n.is_empty());
            Err(MlflowError::invalid(format!(
                "Scorer '{}' has no source code: {NO_SOURCE_CODE}",
                name.unwrap_or("<unnamed>")
            )))
        }
        _ => Ok(()),
    })?;
    validate_scorer_options(&scorer, true)
}

const CUSTOM_CODE_DISABLED: &str =
    "Custom scorer registration (using @scorer decorator) is disabled by default \
     outside of Databricks tracking environments due to security concerns. \
     Custom scorers require arbitrary code execution during deserialization.\n\n\
     To use custom scorers:\n\
     1. Configure MLflow to use a Databricks tracking URI, or\n\
     2. Manage your custom scorer code in a source code repository \
     (e.g., GitHub) and import it directly, or\n\
     3. On a self-managed MLflow server (or local environment) that you trust to run the \
     scorer's code, set the MLFLOW_SERVER_ENABLE_CUSTOM_SCORERS environment variable to true, or\n\
     4. Use built-in scorers or make_judge() scorers instead.";

const NO_SOURCE_CODE: &str = "the body of its function is empty \
     or could not be read. Common causes: a lambda (use `def` instead), a body with only a \
     docstring (add the scoring code), an `async def` function (not supported), or a \
     function defined with `exec`, in a REPL, or in a file that changed after it was \
     imported (define it in a file or notebook cell, and register it before you change \
     the file).";

/// Refuse options that choose where the scorer's LLM client sends its requests. Without
/// `show_values`, refused values stay out of the message.
pub fn validate_scorer_options(scorer: &Json, show_values: bool) -> Result<()> {
    scorer.walk(&mut |v| {
        let Some(data @ Json::Object(_)) = v.get(THIRD_PARTY) else {
            return Ok(());
        };
        let source = format!("{THIRD_PARTY}.kwargs");
        check_options(data.get("kwargs"), &source, "scorer", show_values)
    })?;
    scorer.walk(&mut |v| {
        for kind in [JUDGE, BUILTIN] {
            if let Some(data @ Json::Object(_)) = v.get(kind) {
                let source = format!("{kind}.inference_params");
                check_options(data.get("inference_params"), &source, "judge", show_values)?;
            }
        }
        Ok(())
    })
}

fn check_options(options: Option<&Json>, source: &str, whose: &str, show: bool) -> Result<()> {
    let Some(options) = options.filter(|o| **o != Json::Null) else {
        return Ok(());
    };
    let Json::Object(top) = options else {
        return Err(not_an_object(source, options));
    };
    let mut all = Vec::new();
    options.walk(&mut |v| {
        collect_options(v, &mut all);
        Ok(())
    })?;
    let found: BTreeSet<&str> = all.iter().map(|(k, _)| *k).collect();
    let found: Vec<String> = found
        .into_iter()
        .filter(|k| DESTINATION_KEYS.contains(k))
        .map(|k| format!("'{k}'"))
        .collect();
    if !found.is_empty() {
        return Err(MlflowError::invalid(format!(
            "{source} must not contain {}: these options choose where the {whose}'s LLM client \
             sends requests. Configure the judge endpoint on the server instead, for example \
             through a gateway endpoint ('gateway:/<name>') or the provider's environment \
             variables.",
            found.join(", ")
        )));
    }
    // MLflow looks for these at any depth for libraries, and only at the top for judges.
    if whose == "judge" {
        all = top.iter().map(|(k, v)| (k.as_str(), v)).collect();
        all.sort_by_key(|(k, _)| *k);
    }
    for (key, value) in all.iter().filter(|(k, _)| REGION_KEYS.contains(k)) {
        check_region(value, &format!("{source} '{key}'"), show)?;
    }
    for (key, value) in all.iter().filter(|(k, _)| VERTEX_KEYS.contains(k)) {
        if value.is_truthy() {
            check_vertex_key(value, &format!("{source} '{key}'"))?;
        }
    }
    Ok(())
}

/// The options right inside `v`. A list of two-item lists counts too, because Python's `dict()`
/// makes options of it.
fn collect_options<'a>(v: &'a Json, out: &mut Vec<(&'a str, &'a Json)>) {
    match v {
        Json::Object(o) => out.extend(o.iter().map(|(k, v)| (k.as_str(), v))),
        Json::List(l) => out.extend(l.iter().filter_map(|pair| match pair {
            Json::List(p) if p.len() == 2 => Some((p[0].as_str()?, &p[1])),
            _ => None,
        })),
        _ => {}
    }
}

fn check_region(value: &Json, field: &str, show: bool) -> Result<()> {
    let got = match value {
        Json::Null => return Ok(()),
        Json::Str(s)
            if s.bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-')) =>
        {
            return Ok(())
        }
        other => other.repr(),
    };
    let got = if show {
        format!("; got {got}")
    } else {
        String::new()
    };
    Err(MlflowError::invalid(format!(
        "{field} must contain only lowercase letters, digits, and hyphens{got}"
    )))
}

/// A Google service account key whose addresses all belong to Google. The messages never show
/// values, because the key holds a private key.
fn check_vertex_key(value: &Json, field: &str) -> Result<()> {
    let parsed;
    let info = match value {
        Json::Str(text) => {
            parsed = Json::parse(text).map_err(|_| {
                MlflowError::invalid(format!(
                    "{field} must contain the service account key JSON itself, not a file path"
                ))
            })?;
            &parsed
        }
        other => other,
    };
    let text = |k: &str| info.get(k).and_then(Json::as_str);
    if text("type") != Some("service_account") {
        return Err(MlflowError::invalid(format!(
            "{field} must be a service account key: a JSON object with \"type\": \
             \"service_account\""
        )));
    }
    if !text("token_uri").is_some_and(is_google_token_url) {
        return Err(MlflowError::invalid(format!(
            "{field} field 'token_uri' must be a Google OAuth token endpoint, such as \
             https://oauth2.googleapis.com/token"
        )));
    }
    let Json::Object(fields) = info else {
        return Ok(());
    };
    let bad = fields
        .iter()
        .filter(|(k, _)| k.ends_with("_uri") || k.ends_with("_url"))
        .filter(|(_, v)| !v.as_str().is_some_and(is_google_auth_url))
        .map(|(k, _)| k)
        .min();
    match bad {
        Some(key) => Err(MlflowError::invalid(format!(
            "{field} field {} must be an https URL on accounts.google.com or *.googleapis.com",
            repr(key)
        ))),
        None => Ok(()),
    }
}

fn is_google_token_url(url: &str) -> bool {
    match url.strip_prefix("https://") {
        Some(
            "oauth2.googleapis.com/token"
            | "oauth2.mtls.googleapis.com/token"
            | "accounts.google.com/o/oauth2/token",
        ) => true,
        Some(rest) => rest
            .strip_prefix("oauth2-")
            .and_then(|r| r.strip_suffix(".p.googleapis.com/token"))
            .is_some_and(|name| {
                !name.is_empty()
                    && name
                        .bytes()
                        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
            }),
        None => false,
    }
}

fn is_google_auth_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let server = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let (host, port) = server.split_once(':').unwrap_or((server, ""));
    let host = host.to_ascii_lowercase();
    (port.is_empty() || !port.starts_with('+') && port.parse::<u16>().is_ok())
        && host
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-'))
        && (host == "accounts.google.com" || host.ends_with(".googleapis.com"))
}
