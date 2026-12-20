//! Request decoding shared by all handlers.
//!
//! MLflow accepts the *same* message either as a JSON body (POST/PATCH/DELETE)
//! or as query-string arguments (GET). We normalize both into one JSON object,
//! then read fields with lenient helpers (numbers may arrive as strings, lists
//! may arrive as repeated query keys or as a single value).

use ruflow_core::error::{MlflowError, Result};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use std::collections::HashMap;

pub struct Req {
    pub body: Map<String, Value>,
    pub path: HashMap<String, String>,
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                    .ok()
                    .and_then(|h| u8::from_str_radix(h, 16).ok());
                match hex {
                    Some(b) => {
                        out.push(b);
                        i += 3;
                    }
                    None => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `a=1&b=2&b=3` → `{"a": "1", "b": ["2", "3"]}`.
pub fn query_to_json(q: &str) -> Map<String, Value> {
    let mut m: Map<String, Value> = Map::new();
    for pair in q.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let (k, v) = (percent_decode(k), percent_decode(v));
        // `a[]=x` style arrays
        let k = k.strip_suffix("[]").map(str::to_string).unwrap_or(k);
        match m.get_mut(&k) {
            None => {
                m.insert(k, Value::String(v));
            }
            Some(Value::Array(a)) => a.push(Value::String(v)),
            Some(other) => {
                let prev = other.take();
                *other = Value::Array(vec![prev, Value::String(v)]);
            }
        }
    }
    m
}

impl Req {
    pub fn new(query: Option<&str>, body: &[u8], path: HashMap<String, String>) -> Result<Req> {
        let mut map = Map::new();
        if let Some(q) = query {
            map = query_to_json(q);
        }
        let trimmed = body.iter().position(|b| !b.is_ascii_whitespace());
        if trimmed.is_some() {
            let v: Value = serde_json::from_slice(body)
                .map_err(|e| MlflowError::bad_request(format!("Malformed request body: {e}")))?;
            match v {
                Value::Object(o) => {
                    for (k, v) in o {
                        map.insert(k, v);
                    }
                }
                _ => {
                    return Err(MlflowError::bad_request(
                        "Request body must be a JSON object",
                    ))
                }
            }
        }
        Ok(Req { body: map, path })
    }

    /// String field (numbers are stringified; path params take precedence).
    pub fn s(&self, k: &str) -> Option<String> {
        if let Some(p) = self.path.get(k) {
            return Some(p.clone());
        }
        match self.body.get(k)? {
            Value::String(s) => Some(s.clone()),
            Value::Null => None,
            Value::Array(a) => a.first().and_then(|v| v.as_str().map(String::from)),
            other => Some(other.to_string()),
        }
    }

    pub fn req_s(&self, k: &str) -> Result<String> {
        self.s(k).ok_or_else(|| missing(k))
    }

    /// `run_id`, falling back to the legacy `run_uuid`.
    pub fn run_id(&self) -> Result<String> {
        self.s("run_id")
            .filter(|s| !s.is_empty())
            .or_else(|| self.s("run_uuid"))
            .ok_or_else(|| missing("run_id"))
    }

    pub fn i64(&self, k: &str) -> Result<Option<i64>> {
        match self.body.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Number(n)) => Ok(n.as_i64().or_else(|| n.as_f64().map(|f| f as i64))),
            Some(Value::String(s)) if s.is_empty() => Ok(None),
            Some(Value::String(s)) => s.parse::<i64>().map(Some).map_err(|_| {
                MlflowError::invalid(format!("Invalid value {s} for parameter '{k}' supplied."))
            }),
            Some(Value::Array(a)) if a.len() == 1 => {
                let one = Req {
                    body: Map::from_iter([(k.to_string(), a[0].clone())]),
                    path: HashMap::new(),
                };
                one.i64(k)
            }
            Some(v) => Err(MlflowError::invalid(format!(
                "Invalid value {v} for parameter '{k}' supplied."
            ))),
        }
    }

    pub fn usize(&self, k: &str) -> Result<Option<usize>> {
        Ok(self.i64(k)?.map(|v| v.max(0) as usize))
    }

    pub fn f64(&self, k: &str) -> Result<Option<f64>> {
        match self.body.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Number(n)) => Ok(n.as_f64()),
            Some(Value::String(s)) => match s.as_str() {
                "NaN" => Ok(Some(f64::NAN)),
                "Infinity" | "inf" => Ok(Some(f64::INFINITY)),
                "-Infinity" | "-inf" => Ok(Some(f64::NEG_INFINITY)),
                s => s.parse::<f64>().map(Some).map_err(|_| {
                    MlflowError::invalid(format!("Invalid value {s} for parameter '{k}' supplied."))
                }),
            },
            Some(v) => Err(MlflowError::invalid(format!(
                "Invalid value {v} for parameter '{k}' supplied."
            ))),
        }
    }

    pub fn bool(&self, k: &str) -> Option<bool> {
        match self.body.get(k)? {
            Value::Bool(b) => Some(*b),
            Value::String(s) => Some(matches!(s.to_ascii_lowercase().as_str(), "true" | "1")),
            Value::Number(n) => Some(n.as_i64() != Some(0)),
            _ => None,
        }
    }

    pub fn vec_s(&self, k: &str) -> Vec<String> {
        match self.body.get(k) {
            None | Some(Value::Null) => vec![],
            Some(Value::Array(a)) => a
                .iter()
                .filter(|v| !v.is_null())
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    o => o.to_string(),
                })
                .collect(),
            Some(Value::String(s)) => {
                // tolerate JSON-encoded lists in query strings: run_ids=["a","b"]
                if s.starts_with('[') {
                    serde_json::from_str::<Vec<String>>(s).unwrap_or_else(|_| vec![s.clone()])
                } else {
                    vec![s.clone()]
                }
            }
            Some(other) => vec![other.to_string()],
        }
    }

    pub fn get<T: DeserializeOwned>(&self, k: &str) -> Result<Option<T>> {
        match self.body.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => serde_json::from_value(v.clone()).map(Some).map_err(|e| {
                MlflowError::invalid(format!("Invalid value for parameter '{k}': {e}"))
            }),
        }
    }

    pub fn vec<T: DeserializeOwned>(&self, k: &str) -> Result<Vec<T>> {
        match self.body.get(k) {
            None | Some(Value::Null) => Ok(vec![]),
            Some(Value::String(s)) if s.starts_with('[') => serde_json::from_str(s).map_err(|e| {
                MlflowError::invalid(format!("Invalid value for parameter '{k}': {e}"))
            }),
            Some(v @ Value::Array(_)) => serde_json::from_value(v.clone()).map_err(|e| {
                MlflowError::invalid(format!("Invalid value for parameter '{k}': {e}"))
            }),
            Some(v) => serde_json::from_value::<T>(v.clone())
                .map(|one| vec![one])
                .map_err(|e| {
                    MlflowError::invalid(format!("Invalid value for parameter '{k}': {e}"))
                }),
        }
    }
}

pub fn missing(k: &str) -> MlflowError {
    MlflowError::invalid(format!(
        "Missing value for required parameter '{k}'. See the API docs for more information about request parameters."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_parsing() {
        let m = query_to_json("a=1&b=x%20y&b=z&c=%27q%25%27+w");
        assert_eq!(m["a"], "1");
        assert_eq!(m["b"], serde_json::json!(["x y", "z"]));
        assert_eq!(m["c"], "'q%' w");
        let r = Req::new(Some("max_results=5&run_ids=a"), b"", HashMap::new()).unwrap();
        assert_eq!(r.usize("max_results").unwrap(), Some(5));
        assert_eq!(r.vec_s("run_ids"), vec!["a".to_string()]);
    }

    #[test]
    fn body_and_lenient_numbers() {
        let r = Req::new(
            None,
            br#"{"step": "3", "value": "NaN", "run_uuid": "abc"}"#,
            HashMap::new(),
        )
        .unwrap();
        assert_eq!(r.i64("step").unwrap(), Some(3));
        assert!(r.f64("value").unwrap().unwrap().is_nan());
        assert_eq!(r.run_id().unwrap(), "abc");
    }
}
