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

/// Defines an error of one domain (projects, pages, chats): what went wrong in terms a caller
/// can map to its own statuses. `From<anyhow::Error>` keeps an error of this type that was
/// raised inside an `anyhow` chain, and otherwise calls it `Invalid`.
macro_rules! domain_error {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq)]
        pub enum $name {
            NotFound(String),
            Invalid(String),
            Conflict(String),
            Internal(String),
        }

        impl $name {
            /// What the caller shows.
            pub fn message(&self) -> &str {
                match self {
                    $name::NotFound(m) | $name::Invalid(m) | $name::Conflict(m) | $name::Internal(m) => m,
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.message())
            }
        }

        impl std::error::Error for $name {}

        impl From<anyhow::Error> for $name {
            fn from(e: anyhow::Error) -> Self {
                match e.downcast::<$name>() {
                    Ok(typed) => typed,
                    Err(e) => $name::Invalid(format!("{e:#}")),
                }
            }
        }
    };
}

domain_error! {
    /// A project operation was refused.
    ProjectError
}

domain_error! {
    /// A page operation was refused.
    PageError
}

domain_error! {
    /// A shared pipeline library operation was refused.
    LibraryError
}

domain_error! {
    /// A chat operation (Prime or the overseer) was refused.
    ChatError
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_errors_survive_anyhow_and_default_to_invalid() {
        let typed: anyhow::Error = PageError::NotFound("page `x` not found".into()).into();
        assert_eq!(PageError::from(typed), PageError::NotFound("page `x` not found".into()));
        assert_eq!(ProjectError::from(anyhow::anyhow!("nope")), ProjectError::Invalid("nope".into()));
        // An error of another domain is just a message.
        let other: anyhow::Error = PageError::NotFound("m".into()).into();
        assert_eq!(ChatError::from(other), ChatError::Invalid("m".into()));
    }
}
