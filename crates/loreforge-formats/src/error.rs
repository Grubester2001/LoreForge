//! Errors reading or writing book files.

use thiserror::Error;

/// Why a book file could not be read or written.
#[derive(Debug, Error)]
pub enum FormatError {
    /// Reading or writing the file failed.
    #[error("file operation failed")]
    Io(#[from] std::io::Error),
    /// The file is not a valid ZIP archive, or an entry could not be read or written.
    #[error("invalid or unreadable ZIP archive")]
    Zip(#[from] zip::result::ZipError),
    /// An XML document inside the file is not well formed.
    #[error("malformed XML in {document}: {reason}")]
    Xml {
        /// Which document, e.g. "the OPF package".
        document: &'static str,
        /// The parser's description of the problem.
        reason: String,
    },
    /// The file is encrypted in a way that cannot be opened without a password, or with a
    /// security handler LoreForge does not implement.
    #[error("the file is encrypted: {reason}")]
    Encrypted {
        /// Why it cannot be opened.
        reason: &'static str,
    },
    /// The file uses a feature of its format that LoreForge cannot handle, e.g. a compressed
    /// RAR comment or writing to a RAR archive.
    #[error("unsupported {format} feature: {reason}")]
    Unsupported {
        /// The format, e.g. "CBR".
        format: &'static str,
        /// What is not supported.
        reason: &'static str,
    },
    /// An image (such as a cover) could not be decoded or encoded.
    #[error("image could not be processed: {0}")]
    Image(String),
    /// The file lacks a part the format requires, e.g. an EPUB without a package document.
    #[error("not a valid {format}: {reason}")]
    Invalid {
        /// The format expected, e.g. "EPUB".
        format: &'static str,
        /// What is missing or wrong.
        reason: &'static str,
    },
}
