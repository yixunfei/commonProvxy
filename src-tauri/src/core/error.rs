use crate::core::types::ApiError;
use serde_json::json;
use serde_json::Value;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("port is in use")]
    PortInUse,
    #[error("source fetch timeout")]
    SourceFetchTimeout,
    #[error("source rate limited")]
    SourceRateLimited,
    #[error("parse failed: {0}")]
    ParseFailed(String),
    #[error("no available node")]
    NoAvailableNode,
    #[error("auth failed")]
    AuthFailed,
    #[error("unsupported proxy type")]
    UnsupportedProxyType,
    #[error("rule invalid: {0}")]
    RuleInvalid(String),
    #[error("config invalid: {0}")]
    ConfigInvalid(String),
    #[error("runtime fatal: {0}")]
    RuntimeFatal(String),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

impl AppError {
    fn kind(&self) -> &'static str {
        match self {
            AppError::PortInUse => "PortInUse",
            AppError::SourceFetchTimeout => "SourceFetchTimeout",
            AppError::SourceRateLimited => "SourceRateLimited",
            AppError::ParseFailed(_) => "ParseFailed",
            AppError::NoAvailableNode => "NoAvailableNode",
            AppError::AuthFailed => "AuthFailed",
            AppError::UnsupportedProxyType => "UnsupportedProxyType",
            AppError::RuleInvalid(_) => "RuleInvalid",
            AppError::ConfigInvalid(_) => "ConfigInvalid",
            AppError::RuntimeFatal(_) => "RuntimeFatal",
            AppError::Other(_) => "Other",
        }
    }

    fn default_details(&self) -> Value {
        match self {
            AppError::ParseFailed(reason) => json!({
                "kind": self.kind(),
                "reason": reason
            }),
            AppError::RuleInvalid(reason) => json!({
                "kind": self.kind(),
                "reason": reason
            }),
            AppError::ConfigInvalid(reason) => json!({
                "kind": self.kind(),
                "reason": reason
            }),
            AppError::RuntimeFatal(context) => json!({
                "kind": self.kind(),
                "context": context
            }),
            AppError::Other(err) => json!({
                "kind": self.kind(),
                "debug": format!("{err:?}"),
                "chain": err.chain().map(|cause| cause.to_string()).collect::<Vec<_>>()
            }),
            _ => json!({
                "kind": self.kind()
            }),
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            AppError::PortInUse => "E_PORT_IN_USE",
            AppError::SourceFetchTimeout => "E_SOURCE_FETCH_TIMEOUT",
            AppError::SourceRateLimited => "E_SOURCE_RATE_LIMITED",
            AppError::ParseFailed(_) => "E_PARSE_FAILED",
            AppError::NoAvailableNode => "E_NO_AVAILABLE_NODE",
            AppError::AuthFailed => "E_AUTH_FAILED",
            AppError::UnsupportedProxyType => "E_UNSUPPORTED_PROXY_TYPE",
            AppError::RuleInvalid(_) => "E_RULE_INVALID",
            AppError::ConfigInvalid(_) => "E_CONFIG_INVALID",
            AppError::RuntimeFatal(_) => "E_RUNTIME_FATAL",
            AppError::Other(_) => "E_RUNTIME_FATAL",
        }
    }

    pub fn to_api_error(&self, details: Option<Value>) -> ApiError {
        ApiError {
            code: self.code().to_string(),
            message: self.to_string(),
            details: Some(details.unwrap_or_else(|| self.default_details())),
        }
    }
}
