//! OTLP/HTTP trace ingestion (`POST /v1/traces`, protobuf).
//!
//! MLflow 3 clients export spans with the standard OpenTelemetry exporter.
//! We decode the protobuf with hand-written `prost` messages (only the fields
//! we need, no codegen step) and convert every span into MLflow's stored form:
//! the `spans` table row + the JSON `content` MLflow writes (`Span.to_dict()`).

use base64::Engine;
use prost::Message;
use ruflow_core::entities::SpanRecord;
use serde_json::{json, Map, Value};

#[derive(Clone, PartialEq, Message)]
pub struct ExportTraceServiceRequest {
    #[prost(message, repeated, tag = "1")]
    pub resource_spans: Vec<ResourceSpans>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ResourceSpans {
    #[prost(message, optional, tag = "1")]
    pub resource: Option<Resource>,
    #[prost(message, repeated, tag = "2")]
    pub scope_spans: Vec<ScopeSpans>,
}

#[derive(Clone, PartialEq, Message)]
pub struct Resource {
    #[prost(message, repeated, tag = "1")]
    pub attributes: Vec<KeyValue>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ScopeSpans {
    #[prost(message, repeated, tag = "2")]
    pub spans: Vec<Span>,
}

#[derive(Clone, PartialEq, Message)]
pub struct Span {
    #[prost(bytes = "vec", tag = "1")]
    pub trace_id: Vec<u8>,
    #[prost(bytes = "vec", tag = "2")]
    pub span_id: Vec<u8>,
    #[prost(string, tag = "3")]
    pub trace_state: String,
    #[prost(bytes = "vec", tag = "4")]
    pub parent_span_id: Vec<u8>,
    #[prost(string, tag = "5")]
    pub name: String,
    #[prost(int32, tag = "6")]
    pub kind: i32,
    #[prost(fixed64, tag = "7")]
    pub start_time_unix_nano: u64,
    #[prost(fixed64, tag = "8")]
    pub end_time_unix_nano: u64,
    #[prost(message, repeated, tag = "9")]
    pub attributes: Vec<KeyValue>,
    #[prost(message, repeated, tag = "11")]
    pub events: Vec<Event>,
    #[prost(message, optional, tag = "15")]
    pub status: Option<Status>,
}

#[derive(Clone, PartialEq, Message)]
pub struct Event {
    #[prost(fixed64, tag = "1")]
    pub time_unix_nano: u64,
    #[prost(string, tag = "2")]
    pub name: String,
    #[prost(message, repeated, tag = "3")]
    pub attributes: Vec<KeyValue>,
}

#[derive(Clone, PartialEq, Message)]
pub struct Status {
    #[prost(string, tag = "2")]
    pub message: String,
    #[prost(int32, tag = "3")]
    pub code: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct KeyValue {
    #[prost(string, tag = "1")]
    pub key: String,
    #[prost(message, optional, tag = "2")]
    pub value: Option<AnyValue>,
}

#[derive(Clone, PartialEq, Message)]
pub struct AnyValue {
    #[prost(oneof = "any_value::Value", tags = "1, 2, 3, 4, 5, 6, 7")]
    pub value: Option<any_value::Value>,
}

pub mod any_value {
    #[derive(Clone, PartialEq, prost::Oneof)]
    pub enum Value {
        #[prost(string, tag = "1")]
        StringValue(String),
        #[prost(bool, tag = "2")]
        BoolValue(bool),
        #[prost(int64, tag = "3")]
        IntValue(i64),
        #[prost(double, tag = "4")]
        DoubleValue(f64),
        #[prost(message, tag = "5")]
        ArrayValue(super::ArrayValue),
        #[prost(message, tag = "6")]
        KvlistValue(super::KeyValueList),
        #[prost(bytes = "vec", tag = "7")]
        BytesValue(Vec<u8>),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct ArrayValue {
    #[prost(message, repeated, tag = "1")]
    pub values: Vec<AnyValue>,
}

#[derive(Clone, PartialEq, Message)]
pub struct KeyValueList {
    #[prost(message, repeated, tag = "1")]
    pub values: Vec<KeyValue>,
}

fn any_to_json(v: &AnyValue) -> Value {
    use any_value::Value as V;
    match &v.value {
        None => Value::Null,
        Some(V::StringValue(s)) => Value::String(s.clone()),
        Some(V::BoolValue(b)) => Value::Bool(*b),
        Some(V::IntValue(i)) => json!(i),
        Some(V::DoubleValue(d)) => json!(d),
        Some(V::ArrayValue(a)) => Value::Array(a.values.iter().map(any_to_json).collect()),
        Some(V::KvlistValue(l)) => Value::Object(
            l.values
                .iter()
                .map(|kv| {
                    (
                        kv.key.clone(),
                        kv.value.as_ref().map(any_to_json).unwrap_or(Value::Null),
                    )
                })
                .collect(),
        ),
        Some(V::BytesValue(b)) => {
            Value::String(base64::engine::general_purpose::STANDARD.encode(b))
        }
    }
}

/// MLflow stores attribute values JSON-encoded as strings. OTel string values
/// set by MLflow are already JSON (`"\"x\""`); other producers send raw
/// strings, which we encode once (MLflow's `strip_otlp_double_encoding` dual).
fn attr_to_mlflow(v: &AnyValue) -> String {
    match &v.value {
        Some(any_value::Value::StringValue(s)) => {
            if serde_json::from_str::<Value>(s).is_ok() {
                s.clone()
            } else {
                Value::String(s.clone()).to_string()
            }
        }
        _ => any_to_json(v).to_string(),
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

const KINDS: &[&str] = &[
    "SPAN_KIND_UNSPECIFIED",
    "SPAN_KIND_INTERNAL",
    "SPAN_KIND_SERVER",
    "SPAN_KIND_CLIENT",
    "SPAN_KIND_PRODUCER",
    "SPAN_KIND_CONSUMER",
];

/// Decode an OTLP request into MLflow span rows.
pub fn decode(body: &[u8]) -> Result<Vec<SpanRecord>, String> {
    let req = ExportTraceServiceRequest::decode(body)
        .map_err(|e| format!("Invalid OpenTelemetry protobuf: {e}"))?;
    let b64 = base64::engine::general_purpose::STANDARD;
    let mut out = Vec::new();
    for rs in &req.resource_spans {
        let service = rs.resource.as_ref().and_then(|r| {
            r.attributes
                .iter()
                .find(|a| a.key == "service.name")
                .and_then(|a| a.value.as_ref())
                .map(attr_to_mlflow)
        });
        for ss in &rs.scope_spans {
            for sp in &ss.spans {
                let mut attrs = Map::new();
                for kv in &sp.attributes {
                    if let Some(v) = &kv.value {
                        attrs.insert(kv.key.clone(), Value::String(attr_to_mlflow(v)));
                    }
                }
                let parent = (!sp.parent_span_id.is_empty()).then(|| hex(&sp.parent_span_id));
                if parent.is_none() {
                    if let Some(s) = &service {
                        attrs
                            .entry("service.name")
                            .or_insert(Value::String(s.clone()));
                    }
                }
                // MLflow's trace id lives in `mlflow.traceRequestId`; else derive "tr-<hex>".
                let trace_id = attrs
                    .get("mlflow.traceRequestId")
                    .and_then(|v| v.as_str())
                    .and_then(|s| serde_json::from_str::<String>(s).ok())
                    .unwrap_or_else(|| format!("tr-{}", hex(&sp.trace_id)));
                let span_type = attrs
                    .get("mlflow.spanType")
                    .and_then(|v| v.as_str())
                    .and_then(|s| serde_json::from_str::<String>(s).ok())
                    .unwrap_or_else(|| "UNKNOWN".into());
                let code = sp.status.as_ref().map(|s| s.code).unwrap_or(0);
                let (status, code_name) = match code {
                    1 => ("OK", "STATUS_CODE_OK"),
                    2 => ("ERROR", "STATUS_CODE_ERROR"),
                    _ => ("UNSET", "STATUS_CODE_UNSET"),
                };
                let events: Vec<Value> = sp
                    .events
                    .iter()
                    .map(|e| {
                        json!({
                            "time_unix_nano": e.time_unix_nano,
                            "name": e.name,
                            "attributes": e.attributes.iter().map(|kv| (kv.key.clone(), kv.value.as_ref().map(any_to_json).unwrap_or(Value::Null))).collect::<Map<_,_>>(),
                        })
                    })
                    .collect();
                let end = (sp.end_time_unix_nano > 0).then_some(sp.end_time_unix_nano as i64);
                let content = json!({
                    "trace_id": b64.encode(&sp.trace_id),
                    "span_id": b64.encode(&sp.span_id),
                    "parent_span_id": (!sp.parent_span_id.is_empty()).then(|| b64.encode(&sp.parent_span_id)),
                    "name": sp.name,
                    "kind": KINDS.get(sp.kind as usize).copied().unwrap_or("SPAN_KIND_INTERNAL"),
                    "start_time_unix_nano": sp.start_time_unix_nano,
                    "end_time_unix_nano": end,
                    "events": events,
                    "status": {"code": code_name, "message": sp.status.as_ref().map(|s| s.message.clone()).unwrap_or_default()},
                    "attributes": attrs,
                    "links": [],
                });
                out.push(SpanRecord {
                    trace_id,
                    span_id: hex(&sp.span_id),
                    parent_span_id: parent,
                    name: sp.name.clone(),
                    span_type,
                    status: status.into(),
                    start_time_unix_nano: sp.start_time_unix_nano as i64,
                    end_time_unix_nano: end,
                    content: content.to_string(),
                });
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_span() {
        let req = ExportTraceServiceRequest {
            resource_spans: vec![ResourceSpans {
                resource: None,
                scope_spans: vec![ScopeSpans {
                    spans: vec![Span {
                        trace_id: vec![1; 16],
                        span_id: vec![2; 8],
                        name: "f".into(),
                        kind: 1,
                        start_time_unix_nano: 10,
                        end_time_unix_nano: 20,
                        attributes: vec![KeyValue {
                            key: "mlflow.traceRequestId".into(),
                            value: Some(AnyValue {
                                value: Some(any_value::Value::StringValue("\"tr-abc\"".into())),
                            }),
                        }],
                        status: Some(Status {
                            code: 1,
                            message: String::new(),
                        }),
                        ..Default::default()
                    }],
                }],
            }],
        };
        let spans = decode(&req.encode_to_vec()).unwrap();
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].trace_id, "tr-abc");
        assert_eq!(spans[0].span_id, "0202020202020202");
        assert_eq!(spans[0].status, "OK");
        assert!(spans[0].content.contains("SPAN_KIND_INTERNAL"));
    }
}
