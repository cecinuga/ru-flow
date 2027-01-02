// Contains material from MLflow 3.18.2 and 3.19.0, Copyright 2018 Databricks, Inc., licensed under Apache-2.0.
// Changed for ru-flow: see NOTICE at the root of the repository.

//! Input validation with MLflow's limits and messages (`mlflow/utils/validation.py`).

use crate::entities::{Metric, Param, RunTag};
use crate::error::{MlflowError, Result};
use crate::scorers::Json;
use std::collections::BTreeMap;

pub const MAX_PARAMS_TAGS_PER_BATCH: usize = 100;
pub const MAX_METRICS_PER_BATCH: usize = 1000;
pub const MAX_ENTITIES_PER_BATCH: usize = 1000;
pub const MAX_PARAM_VAL_LENGTH: usize = 6000;
pub const MAX_TAG_VAL_LENGTH: usize = 8000;
pub const MAX_EXPERIMENT_NAME_LENGTH: usize = 500;
pub const MAX_EXPERIMENT_TAG_KEY_LENGTH: usize = 250;
pub const MAX_EXPERIMENT_TAG_VAL_LENGTH: usize = 20_000;
pub const MAX_ENTITY_KEY_LENGTH: usize = 250;
pub const MAX_MODEL_REGISTRY_TAG_KEY_LENGTH: usize = 250;
pub const MAX_MODEL_REGISTRY_TAG_VALUE_LENGTH: usize = 100_000;
pub const MAX_REGISTERED_MODEL_ALIAS_LENGTH: usize = 255;
pub const MAX_DATASET_NAME_SIZE: usize = 500;
pub const MAX_DATASET_DIGEST_SIZE: usize = 36;
pub const MAX_INPUT_TAG_KEY_SIZE: usize = 255;
pub const MAX_INPUT_TAG_VALUE_SIZE: usize = 500;
pub const MAX_TRACE_TAG_KEY_LENGTH: usize = 250;
pub const MAX_TRACE_TAG_VAL_LENGTH: usize = 8000;

/// POSIX `normpath`, used to reject names like `a/../b` or `/abs`.
fn normpath(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let abs = p.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for c in p.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|l| *l != "..") {
                    parts.pop();
                } else if !abs {
                    parts.push("..");
                }
            }
            c => parts.push(c),
        }
    }
    let joined = parts.join("/");
    match (abs, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".into(),
        (false, false) => joined,
    }
}

pub fn path_not_unique(name: &str) -> bool {
    let n = normpath(name);
    n != name || n == "." || n.starts_with("..") || n.starts_with('/')
}

fn valid_chars(name: &str) -> bool {
    name.chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '/' | '_' | '.' | '-' | ' ' | ':'))
}

fn invalid_value(path: &str, value: &str, extra: &str) -> MlflowError {
    MlflowError::invalid(format!(
        "Invalid value {value:?} for parameter '{path}' supplied. {extra}"
    ))
}

const BAD_CHARS: &str = "Names may only contain alphanumerics, underscores (_), dashes (-), periods (.), spaces ( ), colon(:) and slashes (/).";

fn bad_path(name: &str) -> String {
    format!(
        "Names may be treated as files in certain cases, and must not resolve to other names when treated as such. This name would resolve to '{}'",
        normpath(name)
    )
}

/// Shared rule for metric/param/tag keys.
pub fn validate_key(kind: &str, name: &str, path: &str) -> Result<()> {
    if name.is_empty() && kind != "tag" {
        return Err(invalid_value(
            path,
            name,
            &format!("{kind} name cannot be empty."),
        ));
    }
    if !valid_chars(name) {
        return Err(invalid_value(path, name, BAD_CHARS));
    }
    if path_not_unique(name) {
        return Err(invalid_value(path, name, &bad_path(name)));
    }
    Ok(())
}

pub fn validate_length(entity: &str, limit: usize, value: &str) -> Result<()> {
    if value.chars().count() > limit {
        return Err(MlflowError::invalid(format!(
            "{entity} '{}...' had length {}, which exceeded length limit of {limit}",
            value.chars().take(250).collect::<String>(),
            value.chars().count()
        )));
    }
    Ok(())
}

pub fn validate_metric(m: &Metric) -> Result<()> {
    validate_key("Metric", &m.key, "name")?;
    validate_length("Metric name", MAX_ENTITY_KEY_LENGTH, &m.key)
}

pub fn validate_param(p: &Param) -> Result<()> {
    validate_key("Param", &p.key, "key")?;
    validate_length("Param key", MAX_ENTITY_KEY_LENGTH, &p.key)?;
    validate_length("Param value", MAX_PARAM_VAL_LENGTH, &p.value)
}

pub fn validate_tag(t: &RunTag) -> Result<()> {
    validate_key("tag", &t.key, "key")?;
    validate_length("Tag key", MAX_ENTITY_KEY_LENGTH, &t.key)?;
    validate_length("Tag value", MAX_TAG_VAL_LENGTH, &t.value)
}

pub fn validate_experiment_tag(t: &RunTag) -> Result<()> {
    validate_key("tag", &t.key, "key")?;
    validate_length("Tag key", MAX_EXPERIMENT_TAG_KEY_LENGTH, &t.key)?;
    validate_length("Tag value", MAX_EXPERIMENT_TAG_VAL_LENGTH, &t.value)
}

pub fn validate_registry_tag(t: &RunTag) -> Result<()> {
    validate_key("tag", &t.key, "key")?;
    validate_length("Tag key", MAX_MODEL_REGISTRY_TAG_KEY_LENGTH, &t.key)?;
    validate_length("Tag value", MAX_MODEL_REGISTRY_TAG_VALUE_LENGTH, &t.value)
}

/// Scorer tags follow the rules for tags of runs, with the newer messages of MLflow 3.19.0.
pub fn validate_scorer_tags(tags: &BTreeMap<String, String>, delete_keys: &[String]) -> Result<()> {
    let bad = |key: &str, why: &str| {
        let key = Json::Str(key.to_string());
        MlflowError::invalid(format!(
            "Invalid value {key} for parameter 'key' supplied: {why}"
        ))
    };
    for key in tags.keys().chain(delete_keys) {
        if !valid_chars(key) {
            return Err(bad(key, BAD_CHARS));
        }
        if path_not_unique(key) {
            return Err(bad(key, &bad_path(key)));
        }
        if key.chars().count() > MAX_ENTITY_KEY_LENGTH {
            return Err(MlflowError::invalid(format!(
                "'key' exceeds the maximum length of {MAX_ENTITY_KEY_LENGTH} characters"
            )));
        }
    }
    if delete_keys.iter().any(|k| tags.contains_key(k)) {
        return Err(MlflowError::invalid(
            "A scorer tag cannot be set and deleted in the same update.",
        ));
    }
    Ok(())
}

pub fn validate_batch(metrics: &[Metric], params: &[Param], tags: &[RunTag]) -> Result<()> {
    let lim = |name: &str, limit: usize, len: usize| -> Result<()> {
        if len > limit {
            return Err(MlflowError::invalid(format!(
                "A batch logging request can contain at most {limit} {name}. Got {len} {name}. Please split up {name} across multiple requests and try again."
            )));
        }
        Ok(())
    };
    lim("metrics", MAX_METRICS_PER_BATCH, metrics.len())?;
    lim("params", MAX_PARAMS_TAGS_PER_BATCH, params.len())?;
    lim("tags", MAX_PARAMS_TAGS_PER_BATCH, tags.len())?;
    let total = metrics.len() + params.len() + tags.len();
    if total > MAX_ENTITIES_PER_BATCH {
        return Err(MlflowError::invalid(format!(
            "A batch logging request can contain at most {MAX_ENTITIES_PER_BATCH} metrics, params, and tags in total. Got {total}."
        )));
    }
    let mut seen = std::collections::HashSet::new();
    let dupes: Vec<&str> = params
        .iter()
        .filter(|p| !seen.insert(p.key.as_str()))
        .map(|p| p.key.as_str())
        .collect();
    if !dupes.is_empty() {
        return Err(MlflowError::invalid(format!(
            "Duplicate parameter keys have been submitted: {dupes:?}. Please ensure the request contains only one param value per param key."
        )));
    }
    metrics.iter().try_for_each(validate_metric)?;
    params.iter().try_for_each(validate_param)?;
    tags.iter().try_for_each(validate_tag)
}

pub fn validate_experiment_name(name: &str) -> Result<()> {
    if name.trim().is_empty() {
        return Err(MlflowError::invalid(format!(
            "Invalid experiment name: '{name}'. Experiment name must be a non-empty string."
        )));
    }
    validate_length("Experiment name", MAX_EXPERIMENT_NAME_LENGTH, name)
}

pub fn validate_run_id(run_id: &str) -> Result<()> {
    let ok = !run_id.is_empty()
        && run_id.len() <= 256
        && run_id
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && run_id
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-');
    if ok {
        Ok(())
    } else {
        Err(invalid_value("run_id", run_id, ""))
    }
}

pub fn validate_experiment_id(id: &str) -> Result<()> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && id
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-');
    if ok {
        Ok(())
    } else {
        Err(MlflowError::invalid(format!(
            "Invalid experiment ID: '{id}'"
        )))
    }
}

/// An experiment id as the number that the database stores.
pub fn parse_experiment_id(id: &str) -> Result<i64> {
    id.trim().parse().map_err(|_| {
        MlflowError::invalid(format!(
            "Invalid experiment ID '{id}'. Experiment ID must be a valid integer."
        ))
    })
}

pub fn parse_experiment_ids(ids: &[String]) -> Result<Vec<i64>> {
    ids.iter().try_for_each(|id| validate_experiment_id(id))?;
    ids.iter().map(|id| parse_experiment_id(id)).collect()
}

pub fn validate_model_name(name: &str) -> Result<()> {
    if name.trim().is_empty() {
        return Err(MlflowError::invalid(
            "Registered model name cannot be empty.",
        ));
    }
    Ok(())
}

pub fn validate_model_alias(alias: &str) -> Result<()> {
    if alias.is_empty()
        || !alias
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
    {
        return Err(MlflowError::invalid(format!(
            "Invalid alias name: '{alias}'. Names may only contain alphanumerics, underscores (_), and dashes (-)."
        )));
    }
    validate_length(
        "Registered model alias name",
        MAX_REGISTERED_MODEL_ALIAS_LENGTH,
        alias,
    )?;
    let lower = alias.to_ascii_lowercase();
    if lower == "latest" {
        return Err(MlflowError::invalid(
            "'latest' alias name (case insensitive) is reserved.",
        ));
    }
    if (lower.starts_with('v')) && lower.len() > 1 && lower[1..].chars().all(|c| c.is_ascii_digit())
    {
        return Err(MlflowError::invalid(format!(
            "Version alias name '{alias}' is reserved."
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        assert!(validate_key("Param", "lr", "key").is_ok());
        assert!(validate_key("Param", "a/b c:d-e.f", "key").is_ok());
        assert!(validate_key("Param", "a/../b", "key").is_err());
        assert!(validate_key("Param", "/abs", "key").is_err());
        assert!(validate_key("Param", "a//b", "key").is_err());
        assert!(validate_key("Param", "bad$", "key").is_err());
    }

    #[test]
    fn aliases() {
        assert!(validate_model_alias("champion").is_ok());
        assert!(validate_model_alias("latest").is_err());
        assert!(validate_model_alias("v1").is_err());
        assert!(validate_model_alias("bad alias").is_err());
    }
}
