use thiserror::Error;

/// Unified error type for `symphony-core` operations.
#[derive(Debug, Error)]
pub enum SymphonyError {
    #[error("validation error: {0}")]
    Validation(String),

    #[error("invalid lifecycle state transition from {from} to {to}")]
    InvalidStateTransition { from: String, to: String },

    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),

    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    #[error("certificate generation error: {0}")]
    CertGen(#[from] rcgen::Error),

    #[error("TLS configuration error: {0}")]
    Tls(#[from] rustls::Error),

    #[error("cryptographic signature error: {0}")]
    Crypto(String),

    #[error("pairing error: {0}")]
    Pairing(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("network error: {0}")]
    Network(String),

    #[error("inference error: {0}")]
    Inference(String),

    #[error("code execution error: {0}")]
    Exec(String),

    #[error("orchestration error: {0}")]
    Orchestration(String),

    #[error("worker preempted ({reason})")]
    Preempted { reason: String },

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, SymphonyError>;
