use std::error::Error;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyError {
    /// The upstream answered with an error status.
    Upstream { status: u16, body: String },
    /// The upstream could not be reached, or the connection broke.
    Transport(String),
    /// A change the user asked for cannot be made. The message is meant for them.
    Rejected(String),
    /// Anything else, such as a missing login.
    Internal(String),
}

impl fmt::Display for ProxyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Upstream { status, .. } => write!(f, "Upstream returned {status}."),
            Self::Transport(message) | Self::Rejected(message) | Self::Internal(message) => f.write_str(message),
        }
    }
}

impl Error for ProxyError {}

impl From<reqwest::Error> for ProxyError {
    /// `reqwest` keeps the useful part ("connection refused") in the error's sources.
    fn from(error: reqwest::Error) -> Self {
        let error = error.without_url();
        let mut message = error.to_string();
        let mut source = error.source();
        while let Some(cause) = source {
            message = format!("{message}: {cause}");
            source = cause.source();
        }
        Self::Transport(message)
    }
}

pub fn internal(message: impl Into<String>) -> ProxyError {
    ProxyError::Internal(message.into())
}
