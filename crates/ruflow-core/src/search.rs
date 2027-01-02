// Contains material from MLflow 3.18.2 and 3.19.0, Copyright 2018 Databricks, Inc., licensed under Apache-2.0.
// Changed for ru-flow: see NOTICE at the root of the repository.

//! MLflow's search mini-language: filters, `order_by` clauses and page tokens.
//!
//! MLflow parses filters with `sqlparse` and then validates them per entity
//! (runs, experiments, models...). We do the same in two layers:
//! 1. a tiny hand-written lexer + recursive-descent parser that turns
//!    `metrics.loss < 0.5 AND tags."my tag" LIKE 'a%'` into [`Clause`]s;
//! 2. per-entity validators ([`parse_run_filter`], [`parse_experiment_filter`], ...)
//!    that enforce the same rules (allowed keys, comparators, value types)
//!    and error messages as MLflow.
//!
//! The SQL store then translates validated clauses to parameterized SQL.

use crate::error::{MlflowError, Result};
use base64::Engine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Entity {
    Metric,
    Param,
    Tag,
    Attribute,
    Dataset,
}

impl Entity {
    pub fn name(self) -> &'static str {
        match self {
            Entity::Metric => "metric",
            Entity::Param => "parameter",
            Entity::Tag => "tag",
            Entity::Attribute => "attribute",
            Entity::Dataset => "dataset",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Like,
    ILike,
    In,
    NotIn,
    IsNull,
    IsNotNull,
}

impl Op {
    pub fn sql(self) -> &'static str {
        match self {
            Op::Eq => "=",
            Op::Ne => "!=",
            Op::Lt => "<",
            Op::Le => "<=",
            Op::Gt => ">",
            Op::Ge => ">=",
            Op::Like => "LIKE",
            Op::ILike => "ILIKE",
            Op::In => "IN",
            Op::NotIn => "NOT IN",
            Op::IsNull => "IS NULL",
            Op::IsNotNull => "IS NOT NULL",
        }
    }
    fn is_numeric(self) -> bool {
        matches!(self, Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Str(String),
    Num(f64),
    List(Vec<String>),
    Null,
}

impl Value {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_num(&self) -> Option<f64> {
        match self {
            Value::Num(n) => Some(*n),
            _ => None,
        }
    }
}

/// One `<entity>.<key> <op> <value>` comparison. Filters are AND-ed lists.
#[derive(Debug, Clone, PartialEq)]
pub struct Clause {
    pub entity: Entity,
    pub key: String,
    pub op: Op,
    pub value: Value,
}

// ---------------------------------------------------------------------------
// Lexer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    /// `prefix.key` or bare `key`; `quoted` tells whether the key was quoted.
    Ident {
        prefix: Option<String>,
        key: String,
    },
    Str(String),
    Num(f64),
    Op(Op),
    And,
    Or,
    Not,
    Is,
    Null,
    In,
    LParen,
    RParen,
    Comma,
}

fn read_quoted(chars: &[char], i: &mut usize, q: char) -> Result<String> {
    // assumes chars[*i] == q
    *i += 1;
    let mut out = String::new();
    while *i < chars.len() {
        let c = chars[*i];
        if c == '\\' && *i + 1 < chars.len() {
            out.push(chars[*i + 1]);
            *i += 2;
            continue;
        }
        if c == q {
            if *i + 1 < chars.len() && chars[*i + 1] == q && q != '`' {
                out.push(q); // SQL-style doubled quote
                *i += 2;
                continue;
            }
            *i += 1;
            return Ok(out);
        }
        out.push(c);
        *i += 1;
    }
    Err(MlflowError::invalid(format!(
        "Unterminated quoted string starting with {q}"
    )))
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-' || c == '/' || c == ':'
}

fn lex(input: &str) -> Result<Vec<Tok>> {
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '(' => {
                out.push(Tok::LParen);
                i += 1;
            }
            ')' => {
                out.push(Tok::RParen);
                i += 1;
            }
            ',' => {
                out.push(Tok::Comma);
                i += 1;
            }
            '=' => {
                i += if chars.get(i + 1) == Some(&'=') { 2 } else { 1 };
                out.push(Tok::Op(Op::Eq));
            }
            '!' if chars.get(i + 1) == Some(&'=') => {
                out.push(Tok::Op(Op::Ne));
                i += 2;
            }
            '<' => {
                if chars.get(i + 1) == Some(&'=') {
                    out.push(Tok::Op(Op::Le));
                    i += 2;
                } else if chars.get(i + 1) == Some(&'>') {
                    out.push(Tok::Op(Op::Ne));
                    i += 2;
                } else {
                    out.push(Tok::Op(Op::Lt));
                    i += 1;
                }
            }
            '>' => {
                if chars.get(i + 1) == Some(&'=') {
                    out.push(Tok::Op(Op::Ge));
                    i += 2;
                } else {
                    out.push(Tok::Op(Op::Gt));
                    i += 1;
                }
            }
            '\'' | '"' => {
                let s = read_quoted(&chars, &mut i, c)?;
                out.push(Tok::Str(s));
            }
            '`' => {
                // backtick-quoted identifier, possibly `tags.x` as a whole
                let s = read_quoted(&chars, &mut i, '`')?;
                out.push(split_ident(&s));
            }
            c if c.is_ascii_digit()
                || ((c == '-' || c == '+' || c == '.')
                    && chars
                        .get(i + 1)
                        .is_some_and(|d| d.is_ascii_digit() || *d == '.')) =>
            {
                let start = i;
                i += 1;
                while i < chars.len() {
                    let d = chars[i];
                    if d.is_ascii_digit() || d == '.' {
                        i += 1;
                    } else if (d == 'e' || d == 'E') && i + 1 < chars.len() {
                        i += 1;
                        if chars[i] == '+' || chars[i] == '-' {
                            i += 1;
                        }
                    } else {
                        break;
                    }
                }
                let text: String = chars[start..i].iter().collect();
                let n = text
                    .parse::<f64>()
                    .map_err(|_| MlflowError::invalid(format!("Invalid number '{text}'")))?;
                out.push(Tok::Num(n));
            }
            c if is_ident_start(c) => {
                let start = i;
                while i < chars.len() && is_ident_char(chars[i]) {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                // `prefix.` followed by more identifier text or a quoted key
                if i < chars.len() && chars[i] == '.' {
                    i += 1;
                    let key = match chars.get(i) {
                        Some(&q) if q == '"' || q == '\'' || q == '`' => {
                            read_quoted(&chars, &mut i, q)?
                        }
                        _ => {
                            let ks = i;
                            while i < chars.len() && (is_ident_char(chars[i]) || chars[i] == '.') {
                                i += 1;
                            }
                            chars[ks..i].iter().collect()
                        }
                    };
                    if key.is_empty() {
                        return Err(MlflowError::invalid(format!(
                            "Invalid identifier '{word}.'"
                        )));
                    }
                    out.push(Tok::Ident {
                        prefix: Some(word),
                        key,
                    });
                    continue;
                }
                match word.to_ascii_uppercase().as_str() {
                    "AND" => out.push(Tok::And),
                    "OR" => out.push(Tok::Or),
                    "NOT" => out.push(Tok::Not),
                    "IS" => out.push(Tok::Is),
                    "NULL" => out.push(Tok::Null),
                    "IN" => out.push(Tok::In),
                    "LIKE" => out.push(Tok::Op(Op::Like)),
                    "ILIKE" => out.push(Tok::Op(Op::ILike)),
                    _ => out.push(Tok::Ident {
                        prefix: None,
                        key: word,
                    }),
                }
            }
            _ => {
                return Err(MlflowError::invalid(format!(
                    "Invalid character '{c}' in search filter"
                )))
            }
        }
    }
    Ok(out)
}

fn split_ident(s: &str) -> Tok {
    match s.split_once('.') {
        Some((p, k)) if !p.is_empty() && !k.is_empty() => {
            let k = k.trim_matches(|c| c == '"' || c == '`' || c == '\'');
            Tok::Ident {
                prefix: Some(p.to_string()),
                key: k.to_string(),
            }
        }
        _ => Tok::Ident {
            prefix: None,
            key: s.to_string(),
        },
    }
}

// ---------------------------------------------------------------------------
// Parser (untyped)
// ---------------------------------------------------------------------------

/// A raw comparison before entity validation.
#[derive(Debug, Clone, PartialEq)]
pub struct RawClause {
    pub prefix: Option<String>,
    pub key: String,
    pub op: Op,
    pub value: Value,
}

/// Parse `a op b AND c op d ...`. OR is rejected like in MLflow.
pub fn parse_raw(filter: &str) -> Result<Vec<RawClause>> {
    parse_tokens(filter, &lex(filter)?)
}

fn parse_tokens(filter: &str, toks: &[Tok]) -> Result<Vec<RawClause>> {
    let mut out = Vec::new();
    let mut i = 0;
    let err = |m: &str| MlflowError::invalid(format!("Error on parsing filter '{filter}': {m}"));
    while i < toks.len() {
        let (prefix, key) = match &toks[i] {
            Tok::Ident { prefix, key } => (prefix.clone(), key.clone()),
            other => return Err(err(&format!("expected an identifier, found {other:?}"))),
        };
        i += 1;
        let (op, value) = match toks.get(i) {
            Some(Tok::Op(op)) => {
                i += 1;
                let v = match toks.get(i) {
                    Some(Tok::Str(s)) => Value::Str(s.clone()),
                    Some(Tok::Num(n)) => Value::Num(*n),
                    Some(Tok::Ident { prefix: None, key }) => Value::Str(key.clone()),
                    Some(Tok::LParen) => {
                        return Err(err("comparison with a list requires IN or NOT IN"));
                    }
                    _ => return Err(err("expected a value")),
                };
                i += 1;
                (*op, v)
            }
            Some(Tok::Is) => {
                i += 1;
                let not = if toks.get(i) == Some(&Tok::Not) {
                    i += 1;
                    true
                } else {
                    false
                };
                if toks.get(i) != Some(&Tok::Null) {
                    return Err(err("expected NULL after IS"));
                }
                i += 1;
                (if not { Op::IsNotNull } else { Op::IsNull }, Value::Null)
            }
            Some(Tok::In) | Some(Tok::Not) => {
                let not = toks[i] == Tok::Not;
                i += 1;
                if not {
                    if toks.get(i) != Some(&Tok::In) {
                        return Err(err("expected IN after NOT"));
                    }
                    i += 1;
                }
                if toks.get(i) != Some(&Tok::LParen) {
                    return Err(err("expected '(' after IN"));
                }
                i += 1;
                let mut items = Vec::new();
                loop {
                    match toks.get(i) {
                        Some(Tok::Str(s)) => items.push(s.clone()),
                        Some(Tok::Num(n)) => items.push(fmt_num(*n)),
                        Some(Tok::RParen) if items.is_empty() => break,
                        _ => return Err(err("expected a quoted string inside the list")),
                    }
                    i += 1;
                    match toks.get(i) {
                        Some(Tok::Comma) => i += 1,
                        Some(Tok::RParen) => break,
                        _ => return Err(err("expected ',' or ')' in list")),
                    }
                }
                i += 1; // ')'
                (if not { Op::NotIn } else { Op::In }, Value::List(items))
            }
            _ => return Err(err("expected a comparison operator")),
        };
        out.push(RawClause {
            prefix,
            key,
            op,
            value,
        });
        match toks.get(i) {
            None => break,
            Some(Tok::And) => {
                i += 1;
                if i >= toks.len() {
                    return Err(err("dangling AND"));
                }
            }
            Some(Tok::Or) => {
                return Err(MlflowError::invalid(
                    "Invalid clause(s) in filter string: 'OR'. Search filters only support AND.",
                ))
            }
            Some(_) => return Err(err("expected AND between comparisons")),
        }
    }
    Ok(out)
}

fn fmt_num(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        n.to_string()
    }
}

// ---------------------------------------------------------------------------
// Entity validation
// ---------------------------------------------------------------------------

fn entity_of(prefix: Option<&str>) -> Result<Entity> {
    let p = match prefix {
        None => return Ok(Entity::Attribute),
        Some(p) => p,
    };
    Ok(match p {
        "metric" | "metrics" => Entity::Metric,
        "param" | "params" | "parameter" | "parameters" => Entity::Param,
        "tag" | "tags" => Entity::Tag,
        "attribute" | "attributes" | "attr" | "run" => Entity::Attribute,
        "dataset" | "datasets" => Entity::Dataset,
        other => {
            return Err(MlflowError::invalid(format!(
                "Invalid entity type '{other}'. Valid values are ['metric', 'parameter', 'tag', 'attribute', 'dataset']"
            )))
        }
    })
}

/// Normalize the aliases MLflow accepts for run attributes.
pub fn translate_run_attr(key: &str) -> &str {
    match key {
        "created" | "Created" => "start_time",
        "run name" | "Run name" | "Run Name" => "run_name",
        other => other,
    }
}

const RUN_STRING_ATTRS: &[&str] = &["run_id", "run_name", "user_id", "status", "artifact_uri"];
const RUN_NUMERIC_ATTRS: &[&str] = &["start_time", "end_time"];

fn check_ops(entity: &str, op: Op, allowed: &[Op]) -> Result<()> {
    if allowed.contains(&op) {
        Ok(())
    } else {
        let names: Vec<&str> = allowed.iter().map(|o| o.sql()).collect();
        Err(MlflowError::invalid(format!(
            "Invalid comparator '{}' not one of '{names:?}' for {entity}",
            op.sql()
        )))
    }
}

const NUMERIC_OPS: &[Op] = &[Op::Eq, Op::Ne, Op::Lt, Op::Le, Op::Gt, Op::Ge];
const STRING_OPS: &[Op] = &[
    Op::Eq,
    Op::Ne,
    Op::Like,
    Op::ILike,
    Op::IsNull,
    Op::IsNotNull,
];
const STRING_ATTR_OPS: &[Op] = &[Op::Eq, Op::Ne, Op::Like, Op::ILike, Op::In, Op::NotIn];

fn need_str(v: &Value, what: &str) -> Result<()> {
    match v {
        Value::Str(_) | Value::Null | Value::List(_) => Ok(()),
        Value::Num(n) => Err(MlflowError::invalid(format!(
            "Expected a quoted string value for {what} (e.g. 'my-value'). Got value {n}"
        ))),
    }
}

fn need_num(v: &Value, what: &str) -> Result<()> {
    match v {
        Value::Num(_) => Ok(()),
        Value::Str(s) => Err(MlflowError::invalid(format!(
            "Expected numeric value type for {what}. Found {s}"
        ))),
        _ => Err(MlflowError::invalid(format!(
            "Expected numeric value type for {what}."
        ))),
    }
}

/// Validate a `search_runs` filter.
pub fn parse_run_filter(filter: &str) -> Result<Vec<Clause>> {
    if filter.trim().is_empty() {
        return Ok(vec![]);
    }
    let mut out = Vec::new();
    for raw in parse_raw(filter)? {
        let entity = entity_of(raw.prefix.as_deref())?;
        let mut key = raw.key.clone();
        match entity {
            Entity::Metric => {
                check_ops("metrics", raw.op, NUMERIC_OPS)?;
                need_num(&raw.value, "metric")?;
            }
            Entity::Param | Entity::Tag => {
                check_ops(entity.name(), raw.op, STRING_OPS)?;
                need_str(&raw.value, entity.name())?;
            }
            Entity::Attribute => {
                key = translate_run_attr(&key).to_string();
                if RUN_NUMERIC_ATTRS.contains(&key.as_str()) {
                    check_ops("numeric attributes", raw.op, NUMERIC_OPS)?;
                    need_num(&raw.value, &format!("numeric attribute: {key}"))?;
                } else if RUN_STRING_ATTRS.contains(&key.as_str()) {
                    check_ops("string attributes", raw.op, STRING_ATTR_OPS)?;
                    need_str(&raw.value, "attributes")?;
                } else {
                    return Err(MlflowError::invalid(format!(
                        "Invalid attribute key '{key}' specified. Valid keys are '{:?}'",
                        [RUN_STRING_ATTRS, RUN_NUMERIC_ATTRS].concat()
                    )));
                }
            }
            Entity::Dataset => {
                if !["name", "digest", "context"].contains(&key.as_str()) {
                    return Err(MlflowError::invalid(format!(
                        "Invalid dataset key '{key}' specified. Valid keys are '{{'name', 'digest', 'context'}}'"
                    )));
                }
                check_ops("datasets", raw.op, STRING_ATTR_OPS)?;
                need_str(&raw.value, "dataset attributes")?;
            }
        }
        out.push(Clause {
            entity,
            key,
            op: raw.op,
            value: raw.value,
        });
    }
    Ok(out)
}

/// Check a trace filter that is stored for later, with the rules MLflow has at that point.
pub fn validate_trace_filter(filter: &str) -> Result<()> {
    let bad = || MlflowError::invalid(format!("Invalid clause(s) in filter string: '{filter}'"));
    let mut toks = lex(filter).map_err(|_| bad())?;
    for t in &mut toks {
        // ru-flow can't search with RLIKE, but the filter is valid in MLflow.
        if matches!(t, Tok::Ident { prefix: None, key } if key.eq_ignore_ascii_case("rlike")) {
            *t = Tok::Op(Op::Like);
        }
    }
    let unquoted = toks.windows(2).any(|w| {
        matches!(
            w,
            [Tok::Op(_), Tok::Ident { .. }] | [Tok::LParen | Tok::Comma, Tok::Num(_)]
        )
    });
    if toks.is_empty() && !filter.is_empty() {
        return Err(bad());
    }
    if unquoted {
        return Err(MlflowError::invalid(format!(
            "Expected quoted string values, use either single or double quotes: '{filter}'"
        )));
    }
    for c in parse_tokens(filter, &toks).map_err(|_| bad())? {
        check_trace_clause(&c)?;
    }
    Ok(())
}

fn check_trace_clause(c: &RawClause) -> Result<()> {
    let key = c.key.as_str();
    let refuse = |what: &str| {
        Err(MlflowError::invalid(format!(
            "Invalid value or comparator for '{key}' in filter string. Expected {what}."
        )))
    };
    let is_num = matches!(c.value, Value::Num(_));
    let is_list = matches!(c.value, Value::List(_));
    if c.value == Value::List(vec![]) {
        return refuse("at least one value in the list");
    }
    match c.prefix.as_deref().unwrap_or("attribute") {
        "attribute" | "attributes" | "trace" => {
            let numeric = TRACE_NUMERIC_ATTRS.contains(&key);
            let listable = TRACE_LIST_ATTRS.contains(&key);
            if !numeric && !listable && !["prompt", "text"].contains(&key) {
                return Err(MlflowError::invalid(format!(
                    "Invalid attribute key '{key}' specified. Valid keys are '{:?}'",
                    [TRACE_LIST_ATTRS, TRACE_NUMERIC_ATTRS, &["prompt", "text"]].concat()
                )));
            }
            if is_num && !numeric {
                return refuse("a quoted string value");
            }
            if is_list && !listable {
                return refuse("a single value");
            }
        }
        "tag" | "tags" if is_list => {
            if !key.eq_ignore_ascii_case("name") && key != crate::tags::TRACE_NAME {
                return refuse("a single value");
            }
        }
        "tag" | "tags" if is_num => return refuse("a quoted string value"),
        "tag" | "tags" => {}
        "metadata" | "request_metadata" | "issue" => {
            if is_num || is_list {
                return refuse("a quoted string value");
            }
        }
        "span" => {
            let pattern = matches!(c.op, Op::Like | Op::ILike);
            let known = ["name", "type", "status"].contains(&key)
                || pattern && key == "content"
                || pattern
                    && key
                        .strip_prefix("attributes.")
                        .is_some_and(|k| !k.is_empty());
            let compares = matches!(c.op, Op::Eq | Op::Ne | Op::In | Op::NotIn) || pattern;
            if c.value != Value::Null && (is_num || !known || !compares) {
                return refuse(
                    "span.name, span.type or span.status with a quoted string, or \
                     span.content or span.attributes.<key> with LIKE or ILIKE",
                );
            }
        }
        "feedback" | "expectation" => {
            let ordered = matches!(c.op, Op::Lt | Op::Le | Op::Gt | Op::Ge);
            if is_list || c.value != Value::Null && is_num != ordered {
                return refuse("a number after <, <=, > and >=, else a quoted string value");
            }
        }
        other => {
            return Err(MlflowError::invalid(format!(
                "Invalid entity type '{other}'. Valid values are ['attribute', 'tag', \
                 'metadata', 'span', 'feedback', 'expectation', 'issue']"
            )))
        }
    }
    Ok(())
}

const TRACE_LIST_ATTRS: &[&str] = &[
    "name",
    "status",
    "request_id",
    "run_id",
    "client_request_id",
];
const TRACE_NUMERIC_ATTRS: &[&str] = &[
    "timestamp",
    "timestamp_ms",
    "execution_time",
    "execution_time_ms",
    "end_time",
    "end_time_ms",
];

/// Validate a `search_experiments` filter (attributes name/creation_time/last_update_time + tags).
pub fn parse_experiment_filter(filter: &str) -> Result<Vec<Clause>> {
    generic_filter(
        filter,
        &["name", "experiment_id"],
        &["creation_time", "last_update_time"],
        true,
        false,
    )
}

/// Validate a `search_registered_models` filter.
pub fn parse_registered_model_filter(filter: &str) -> Result<Vec<Clause>> {
    generic_filter(filter, &["name"], &[], true, false)
}

/// Validate a `search_model_versions` filter.
pub fn parse_model_version_filter(filter: &str) -> Result<Vec<Clause>> {
    let mut clauses = generic_filter(
        filter,
        &["name", "run_id", "source_path"],
        &["version_number"],
        true,
        false,
    )?;
    // MLflow allows `version_number = 1` but users often quote it.
    for c in &mut clauses {
        if c.key == "version_number" {
            if let Value::Str(s) = &c.value {
                if let Ok(n) = s.parse::<f64>() {
                    c.value = Value::Num(n);
                }
            }
        }
    }
    Ok(clauses)
}

/// Validate a `search_logged_models` filter.
pub fn parse_logged_model_filter(filter: &str) -> Result<Vec<Clause>> {
    generic_filter(
        filter,
        &["name", "model_id", "model_type", "status", "source_run_id"],
        &[
            "creation_timestamp",
            "creation_time",
            "last_updated_timestamp",
        ],
        true,
        true,
    )
}

fn generic_filter(
    filter: &str,
    string_attrs: &[&str],
    numeric_attrs: &[&str],
    allow_tags: bool,
    allow_metrics_params: bool,
) -> Result<Vec<Clause>> {
    if filter.trim().is_empty() {
        return Ok(vec![]);
    }
    let mut out = Vec::new();
    for raw in parse_raw(filter)? {
        let entity = entity_of(raw.prefix.as_deref())?;
        match entity {
            Entity::Attribute => {
                if numeric_attrs.contains(&raw.key.as_str()) {
                    check_ops("numeric attributes", raw.op, NUMERIC_OPS)?;
                    if raw.key != "version_number" {
                        need_num(&raw.value, &format!("numeric attribute: {}", raw.key))?;
                    }
                } else if string_attrs.contains(&raw.key.as_str()) {
                    check_ops("string attributes", raw.op, STRING_ATTR_OPS)?;
                    need_str(&raw.value, "attributes")?;
                } else {
                    let mut valid: Vec<&str> = string_attrs.to_vec();
                    valid.extend_from_slice(numeric_attrs);
                    return Err(MlflowError::invalid(format!(
                        "Invalid attribute key '{}' specified. Valid keys are '{valid:?}'",
                        raw.key
                    )));
                }
            }
            Entity::Tag if allow_tags => {
                check_ops("tags", raw.op, STRING_OPS)?;
                need_str(&raw.value, "tag")?;
            }
            Entity::Metric if allow_metrics_params => {
                check_ops("metrics", raw.op, NUMERIC_OPS)?;
                need_num(&raw.value, "metric")?;
            }
            Entity::Param if allow_metrics_params => {
                check_ops("params", raw.op, STRING_OPS)?;
                need_str(&raw.value, "parameter")?;
            }
            other => {
                return Err(MlflowError::invalid(format!(
                    "Invalid entity type '{}' in this search filter",
                    other.name()
                )))
            }
        }
        out.push(Clause {
            entity,
            key: raw.key,
            op: raw.op,
            value: raw.value,
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// ORDER BY
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderBy {
    pub entity: Entity,
    pub key: String,
    pub ascending: bool,
}

/// Parse `"metrics.loss DESC"`, `"name"`, `` "`tags.my tag` ASC" ``...
pub fn parse_order_by(clause: &str) -> Result<OrderBy> {
    let toks = lex(clause)?;
    let (prefix, key, rest) = match toks.as_slice() {
        [Tok::Ident { prefix, key }, rest @ ..] => (prefix.clone(), key.clone(), rest),
        _ => {
            return Err(MlflowError::invalid(format!(
                "Invalid order_by clause '{clause}'"
            )))
        }
    };
    let ascending = match rest {
        [] => true,
        [Tok::Ident { prefix: None, key }] if key.eq_ignore_ascii_case("asc") => true,
        [Tok::Ident { prefix: None, key }] if key.eq_ignore_ascii_case("desc") => false,
        _ => {
            return Err(MlflowError::invalid(format!(
                "Invalid ordering key in order_by clause '{clause}'."
            )))
        }
    };
    let entity = entity_of(prefix.as_deref())?;
    let key = if entity == Entity::Attribute {
        translate_run_attr(&key).to_string()
    } else {
        key
    };
    Ok(OrderBy {
        entity,
        key,
        ascending,
    })
}

/// Validate run `order_by` clauses (attributes, metrics, params, tags) and reject duplicates.
pub fn parse_run_order_by(list: &[String]) -> Result<Vec<OrderBy>> {
    let mut out: Vec<OrderBy> = Vec::new();
    for s in list {
        let ob = parse_order_by(s)?;
        if ob.entity == Entity::Dataset {
            return Err(MlflowError::invalid(format!(
                "Invalid order_by entity type 'dataset' in '{s}'"
            )));
        }
        if ob.entity == Entity::Attribute
            && !RUN_STRING_ATTRS.contains(&ob.key.as_str())
            && !RUN_NUMERIC_ATTRS.contains(&ob.key.as_str())
            && ob.key != "experiment_id"
        {
            return Err(MlflowError::invalid(format!(
                "Invalid attribute key '{}' specified. Valid keys are '{:?}'",
                ob.key,
                [RUN_STRING_ATTRS, RUN_NUMERIC_ATTRS].concat()
            )));
        }
        if out.iter().any(|o| o.entity == ob.entity && o.key == ob.key) {
            return Err(MlflowError::invalid(format!(
                "`order_by` contains duplicate fields: {list:?}"
            )));
        }
        out.push(ob);
    }
    Ok(out)
}

/// Validate attribute-only `order_by` lists (experiments, registered models...).
pub fn parse_attr_order_by(list: &[String], valid: &[&str]) -> Result<Vec<OrderBy>> {
    let mut out: Vec<OrderBy> = Vec::new();
    for s in list {
        let ob = parse_order_by(s)?;
        if ob.entity != Entity::Attribute || !valid.contains(&ob.key.as_str()) {
            return Err(MlflowError::invalid(format!(
                "Invalid order by key '{}' specified. Valid keys are {valid:?}",
                ob.key
            )));
        }
        if out.iter().any(|o| o.key == ob.key) {
            return Err(MlflowError::invalid(format!(
                "`order_by` contains duplicate fields: {list:?}"
            )));
        }
        out.push(ob);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Page tokens
// ---------------------------------------------------------------------------

/// MLflow page tokens are `base64(json({"offset": N}))`.
pub fn create_page_token(offset: usize) -> String {
    let js = format!("{{\"offset\": {offset}}}");
    base64::engine::general_purpose::STANDARD.encode(js)
}

pub fn parse_page_token(token: Option<&str>) -> Result<usize> {
    let t = match token {
        None | Some("") => return Ok(0),
        Some(t) => t,
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(t)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(t))
        .map_err(|_| MlflowError::invalid("Invalid page token, could not base64-decode"))?;
    let v: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|_| MlflowError::invalid("Invalid page token, decoded value is not valid JSON"))?;
    let off = v.get("offset").ok_or_else(|| {
        MlflowError::invalid("Invalid page token, parsed value missing 'offset' field")
    })?;
    let off = off
        .as_i64()
        .ok_or_else(|| MlflowError::invalid("Invalid page token, offset must be an integer"))?;
    if off < 0 {
        return Err(MlflowError::invalid(
            "Invalid page token, offset must be a positive integer",
        ));
    }
    Ok(off as usize)
}

/// Apply SQL LIKE semantics (`%`, `_`) in memory. Used for non-SQL backends.
pub fn like_match(value: &str, pattern: &str, case_insensitive: bool) -> bool {
    let (v, p): (Vec<char>, Vec<char>) = if case_insensitive {
        (
            value.to_lowercase().chars().collect(),
            pattern.to_lowercase().chars().collect(),
        )
    } else {
        (value.chars().collect(), pattern.chars().collect())
    };
    // classic DP wildcard match
    let (n, m) = (v.len(), p.len());
    let mut dp = vec![vec![false; m + 1]; n + 1];
    dp[0][0] = true;
    for j in 1..=m {
        dp[0][j] = dp[0][j - 1] && p[j - 1] == '%';
    }
    for i in 1..=n {
        for j in 1..=m {
            dp[i][j] = match p[j - 1] {
                '%' => dp[i][j - 1] || dp[i - 1][j],
                '_' => dp[i - 1][j - 1],
                c => dp[i - 1][j - 1] && c == v[i - 1],
            };
        }
    }
    dp[n][m]
}

/// Evaluate a string comparison in memory (same semantics as SQL backends).
pub fn compare_str(actual: Option<&str>, op: Op, value: &Value) -> bool {
    match (op, actual) {
        (Op::IsNull, a) => a.is_none(),
        (Op::IsNotNull, a) => a.is_some(),
        (_, None) => false,
        (Op::In, Some(a)) => matches!(value, Value::List(l) if l.iter().any(|x| x == a)),
        (Op::NotIn, Some(a)) => matches!(value, Value::List(l) if !l.iter().any(|x| x == a)),
        (op, Some(a)) => {
            let v = match value {
                Value::Str(s) => s.as_str(),
                _ => return false,
            };
            match op {
                Op::Eq => a == v,
                Op::Ne => a != v,
                Op::Like => like_match(a, v, false),
                Op::ILike => like_match(a, v, true),
                Op::Lt => a < v,
                Op::Le => a <= v,
                Op::Gt => a > v,
                Op::Ge => a >= v,
                _ => false,
            }
        }
    }
}

/// Evaluate a numeric comparison in memory.
pub fn compare_num(actual: Option<f64>, op: Op, value: &Value) -> bool {
    let (a, v) = match (actual, value.as_num()) {
        (Some(a), Some(v)) => (a, v),
        _ => return false,
    };
    debug_assert!(op.is_numeric());
    match op {
        Op::Eq => a == v,
        Op::Ne => a != v,
        Op::Lt => a < v,
        Op::Le => a <= v,
        Op::Gt => a > v,
        Op::Ge => a >= v,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mlflow_examples() {
        let c = parse_run_filter("metrics.loss < 0.6 and params.opt = 'adam'").unwrap();
        assert_eq!(c.len(), 2);
        assert_eq!(
            c[0],
            Clause {
                entity: Entity::Metric,
                key: "loss".into(),
                op: Op::Lt,
                value: Value::Num(0.6)
            }
        );
        assert_eq!(c[1].value, Value::Str("adam".into()));

        let c = parse_run_filter("tags.\"mlflow.source.name\" LIKE '%train%'").unwrap();
        assert_eq!(c[0].key, "mlflow.source.name");
        assert_eq!(c[0].op, Op::Like);

        let c = parse_run_filter(
            "tags.`my tag` != 'x' AND attributes.status IN ('FINISHED', 'FAILED')",
        )
        .unwrap();
        assert_eq!(c[0].key, "my tag");
        assert_eq!(
            c[1].value,
            Value::List(vec!["FINISHED".into(), "FAILED".into()])
        );

        let c = parse_run_filter("`Run Name` ILIKE 'abc%' and created > 5").unwrap();
        assert_eq!(c[0].key, "run_name");
        assert_eq!(c[1].key, "start_time");

        let c = parse_run_filter("params.p IS NULL AND tags.t IS NOT NULL").unwrap();
        assert_eq!(c[0].op, Op::IsNull);
        assert_eq!(c[1].op, Op::IsNotNull);

        let c =
            parse_run_filter("datasets.name NOT IN ('a') and metrics.`val-loss` >= -1e-3").unwrap();
        assert_eq!(c[0].op, Op::NotIn);
        assert_eq!(c[1].value, Value::Num(-1e-3));
    }

    #[test]
    fn rejects_bad_filters() {
        assert!(parse_run_filter("metrics.loss = 'a'").is_err());
        assert!(parse_run_filter("params.x > 'a'").is_err());
        assert!(parse_run_filter("foo.x = 'a'").is_err());
        assert!(parse_run_filter("attributes.nope = 'a'").is_err());
        assert!(parse_run_filter("metrics.a > 1 OR metrics.b > 1").is_err());
        assert!(parse_run_filter("metrics.a > 1 AND").is_err());
        assert!(parse_run_filter("params.a = 'unterminated").is_err());
    }

    #[test]
    fn order_by() {
        let o = parse_run_order_by(&["metrics.loss DESC".into(), "start_time".into()]).unwrap();
        assert_eq!(
            o[0],
            OrderBy {
                entity: Entity::Metric,
                key: "loss".into(),
                ascending: false
            }
        );
        assert_eq!(o[1].key, "start_time");
        assert!(parse_run_order_by(&["metrics.a".into(), "metrics.a desc".into()]).is_err());
        let o = parse_order_by("`params.batch size` asc").unwrap();
        assert_eq!(o.key, "batch size");
    }

    #[test]
    fn page_tokens() {
        let t = create_page_token(25);
        assert_eq!(parse_page_token(Some(&t)).unwrap(), 25);
        assert!(parse_page_token(Some("!!!")).is_err());
    }

    #[test]
    fn like() {
        assert!(like_match("my-model", "my%", false));
        assert!(!like_match("My-model", "my%", false));
        assert!(like_match("My-model", "my%", true));
        assert!(like_match("abc", "a_c", false));
    }
}
