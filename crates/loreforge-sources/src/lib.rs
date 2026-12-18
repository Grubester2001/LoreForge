//! Metadata download for LoreForge.
//!
//! Finds a book's metadata and cover on the web the way Calibre's "Download metadata" does:
//! every source is asked at once, each source's matches are ranked, matches for the same book
//! are merged field by field, and the books come back best first.
//!
//! * [`MetadataSource`] is the trait a source implements; [`google::Google`] (read as
//!   Calibre's "Google" source reads it) and [`openlibrary::OpenLibrary`] (metadata, and
//!   covers as Calibre's "Open Library" source fetches them) are built in.
//! * [`MetadataDownloader`] runs the sources and combines their answers.
//! * [`HttpClient`] fetches pages; [`ReqwestClient`] is the real one, and tests answer from
//!   recorded responses instead.
//!
//! The functions are `async`: run them on a Tokio runtime.

mod download;
mod error;
pub mod google;
mod http;
pub mod openlibrary;
mod query;
mod source;
pub mod text;

pub use download::{Candidate, DownloadOptions, Identified, MetadataDownloader};
pub use error::SourceError;
pub use http::{BoxFuture, HttpClient, REQUEST_TIMEOUT, ReqwestClient, Response, USER_AGENT};
pub use query::{Query, author_tokens, cleanup_title, title_tokens};
pub use source::{Field, MetadataSource, Record};
