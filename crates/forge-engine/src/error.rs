//! The error type of the engine's operations.

use crate::questions::QuestionError;
use forge_pipeline::validate::Diagnostic;

#[derive(Debug)]
pub enum EngineError {
    NotFound(String),
    Invalid { message: String, diagnostics: Vec<Diagnostic> },
    Conflict(String),
    Internal(anyhow::Error),
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EngineError::NotFound(m) | EngineError::Conflict(m) => write!(f, "{m}"),
            EngineError::Invalid { message, .. } => write!(f, "{message}"),
            EngineError::Internal(e) => write!(f, "{e:#}"),
        }
    }
}

impl std::error::Error for EngineError {}

impl From<QuestionError> for EngineError {
    fn from(e: QuestionError) -> Self {
        match e {
            QuestionError::NotFound(m) => EngineError::NotFound(m),
            QuestionError::Closed(m) => EngineError::Conflict(m),
            QuestionError::Invalid(m) => invalid(m),
        }
    }
}

pub(crate) fn invalid(message: impl Into<String>) -> EngineError {
    EngineError::Invalid { message: message.into(), diagnostics: vec![] }
}

pub fn anyhow_not_found(what: &str) -> anyhow::Error {
    anyhow::anyhow!("{what} not found")
}
