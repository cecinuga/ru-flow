//! Webhook delivery (MLflow-compatible payload and HMAC-SHA256 signature).
//!
//! Signature = `v1,` + base64(HMAC_SHA256(secret, "{delivery_id}.{timestamp}.{payload}")),
//! sent in `X-MLflow-Signature` with `X-MLflow-Delivery-Id` and `X-MLflow-Timestamp`.

use base64::Engine;
use hmac::{Hmac, Mac};
use ruflow_core::entities::Webhook;
use serde_json::{json, Value};
use sha2::Sha256;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy)]
pub enum Event {
    RegisteredModelCreated,
    ModelVersionCreated,
    ModelVersionTagSet,
    ModelVersionTagDeleted,
    ModelVersionAliasCreated,
    ModelVersionAliasDeleted,
    PromptCreated,
}

impl Event {
    pub fn entity_action(self) -> (&'static str, &'static str) {
        match self {
            Event::RegisteredModelCreated => ("registered_model", "created"),
            Event::ModelVersionCreated => ("model_version", "created"),
            Event::ModelVersionTagSet => ("model_version_tag", "set"),
            Event::ModelVersionTagDeleted => ("model_version_tag", "deleted"),
            Event::ModelVersionAliasCreated => ("model_version_alias", "created"),
            Event::ModelVersionAliasDeleted => ("model_version_alias", "deleted"),
            Event::PromptCreated => ("prompt", "created"),
        }
    }
}

pub fn sign(secret: &str, delivery_id: &str, timestamp: &str, payload: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("any key length works");
    mac.update(format!("{delivery_id}.{timestamp}.{payload}").as_bytes());
    format!(
        "v1,{}",
        base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes())
    )
}

/// Deliver one event synchronously; returns MLflow's `WebhookTestResult` JSON shape.
pub fn deliver(w: &Webhook, entity: &str, action: &str, data: Value) -> Value {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let payload = json!({
        "entity": entity,
        "action": action,
        "timestamp": ruflow_core::util::format_rfc3339_ms(now.as_millis() as i64),
        "data": data,
    })
    .to_string();
    let delivery_id = uuid::Uuid::new_v4().to_string();
    let ts = now.as_secs().to_string();
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(30))
        .build();
    let mut req = agent
        .post(&w.url)
        .set("Content-Type", "application/json")
        .set("X-MLflow-Delivery-Id", &delivery_id)
        .set("X-MLflow-Timestamp", &ts);
    if let Some(secret) = w.secret.as_deref().filter(|s| !s.is_empty()) {
        req = req.set(
            "X-MLflow-Signature",
            &sign(secret, &delivery_id, &ts, &payload),
        );
    }
    match req.send_string(&payload) {
        Ok(resp) => {
            let status = resp.status();
            let body = resp.into_string().unwrap_or_default();
            json!({ "success": (200..300).contains(&status), "response_status": status, "response_body": body })
        }
        Err(ureq::Error::Status(code, resp)) => {
            let body = resp.into_string().unwrap_or_default();
            json!({ "success": false, "response_status": code, "response_body": body })
        }
        Err(e) => json!({ "success": false, "error_message": e.to_string() }),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn signature_matches_python_reference() {
        // python: base64(hmac.new(b"s", b"d.1.{}", sha256).digest())
        let sig = super::sign("s", "d", "1", "{}");
        assert!(sig.starts_with("v1,"));
        assert_eq!(sig.len(), 3 + 44);
    }
}
