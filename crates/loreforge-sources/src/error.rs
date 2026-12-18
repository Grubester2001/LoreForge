//! Errors downloading metadata.

use thiserror::Error;

/// Why a metadata source could not answer.
#[derive(Debug, Error)]
pub enum SourceError {
    /// The request could not be sent or its answer not received (no connection, a timeout, a
    /// TLS failure).
    #[error("request to {url} failed: {reason}")]
    Network {
        /// The address asked.
        url: String,
        /// What went wrong, as the HTTP library described it.
        reason: String,
    },
    /// The server answered with an error status.
    #[error("{url} answered with HTTP status {status}")]
    Status {
        /// The address asked.
        url: String,
        /// The HTTP status code, e.g. 503.
        status: u16,
    },
    /// The answer could not be read as the source's format.
    #[error("{source_name} sent an answer LoreForge could not read: {reason}")]
    Parse {
        /// The source, e.g. "Google".
        source_name: &'static str,
        /// What was wrong with it.
        reason: String,
    },
    /// The HTTP client could not be set up (for example, no TLS certificates were found).
    #[error("the HTTP client could not be created: {0}")]
    Client(String),
}
