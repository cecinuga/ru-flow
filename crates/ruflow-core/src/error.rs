// Contains material from MLflow 3.18.2, Copyright 2018 Databricks, Inc., licensed under Apache-2.0.
// Changed for ru-flow: see NOTICE at the root of the repository.

//! MLflow-compatible error model.
//!
//! MLflow's REST API reports failures as `{"error_code": "...", "message": "..."}`
//! with an HTTP status derived from the error code (see `mlflow/exceptions.py`).
//! We keep the exact same codes so Python clients raise the same exceptions.

use std::fmt;

/// Error codes from `databricks.proto` that MLflow actually uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    InternalError,
    InvalidState,
    NotImplemented,
    TemporarilyUnavailable,
    ResourceConflict,
    NotFound,
    EndpointNotFound,
    ResourceDoesNotExist,
    PermissionDenied,
    Unauthenticated,
    BadRequest,
    ResourceAlreadyExists,
    InvalidParameterValue,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        use ErrorCode::*;
        match self {
            InternalError => "INTERNAL_ERROR",
            InvalidState => "INVALID_STATE",
            NotImplemented => "NOT_IMPLEMENTED",
            TemporarilyUnavailable => "TEMPORARILY_UNAVAILABLE",
            ResourceConflict => "RESOURCE_CONFLICT",
            NotFound => "NOT_FOUND",
            EndpointNotFound => "ENDPOINT_NOT_FOUND",
            ResourceDoesNotExist => "RESOURCE_DOES_NOT_EXIST",
            PermissionDenied => "PERMISSION_DENIED",
            Unauthenticated => "UNAUTHENTICATED",
            BadRequest => "BAD_REQUEST",
            ResourceAlreadyExists => "RESOURCE_ALREADY_EXISTS",
            InvalidParameterValue => "INVALID_PARAMETER_VALUE",
        }
    }

    pub fn parse(s: &str) -> ErrorCode {
        use ErrorCode::*;
        match s {
            "INVALID_STATE" => InvalidState,
            "NOT_IMPLEMENTED" => NotImplemented,
            "TEMPORARILY_UNAVAILABLE" => TemporarilyUnavailable,
            "RESOURCE_CONFLICT" => ResourceConflict,
            "NOT_FOUND" => NotFound,
            "ENDPOINT_NOT_FOUND" => EndpointNotFound,
            "RESOURCE_DOES_NOT_EXIST" => ResourceDoesNotExist,
            "PERMISSION_DENIED" => PermissionDenied,
            "UNAUTHENTICATED" => Unauthenticated,
            "BAD_REQUEST" => BadRequest,
            "RESOURCE_ALREADY_EXISTS" => ResourceAlreadyExists,
            "INVALID_PARAMETER_VALUE" => InvalidParameterValue,
            _ => InternalError,
        }
    }

    /// Same mapping as `ERROR_CODE_TO_HTTP_STATUS` in MLflow.
    pub fn http_status(self) -> u16 {
        use ErrorCode::*;
        match self {
            InternalError | InvalidState => 500,
            NotImplemented => 501,
            TemporarilyUnavailable => 503,
            ResourceConflict => 409,
            NotFound | EndpointNotFound | ResourceDoesNotExist => 404,
            PermissionDenied => 403,
            Unauthenticated => 401,
            BadRequest | ResourceAlreadyExists | InvalidParameterValue => 400,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MlflowError {
    pub code: ErrorCode,
    pub message: String,
}

impl MlflowError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidParameterValue, message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::ResourceDoesNotExist, message)
    }
    pub fn exists(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::ResourceAlreadyExists, message)
    }
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InternalError, message)
    }
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::BadRequest, message)
    }
    pub fn not_implemented(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotImplemented, message)
    }

    /// The JSON body MLflow returns for errors.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({ "error_code": self.code.as_str(), "message": self.message })
    }
}

impl fmt::Display for MlflowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for MlflowError {}

impl From<std::io::Error> for MlflowError {
    fn from(e: std::io::Error) -> Self {
        match e.kind() {
            std::io::ErrorKind::NotFound => MlflowError::not_found(e.to_string()),
            _ => MlflowError::internal(e.to_string()),
        }
    }
}

impl From<serde_json::Error> for MlflowError {
    fn from(e: serde_json::Error) -> Self {
        MlflowError::bad_request(format!("Malformed JSON: {e}"))
    }
}

pub type Result<T> = std::result::Result<T, MlflowError>;
