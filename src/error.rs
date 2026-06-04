use thiserror::Error;

#[derive(Debug, Error)]
pub enum RecineError {
    #[error("config error: {0}")]
    Config(String),

    #[error("template error: {0}")]
    Template(String),

    #[error("model error: {0}")]
    Model(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("yaml error: {0}")]
    Yaml(#[from] serde_yaml::Error),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("regex error: {0}")]
    Regex(#[from] regex::Error),

    #[error("interrupted by user")]
    Interrupted,
}

pub type Result<T> = std::result::Result<T, RecineError>;

/// Raised when the assistant emits more than one bash block in a single turn.
/// Zero blocks is *not* a format error — it is allowed (commentary-only turn).
#[derive(Debug, Clone)]
pub struct FormatError {
    pub message: String,
    pub n_actions: usize,
}
