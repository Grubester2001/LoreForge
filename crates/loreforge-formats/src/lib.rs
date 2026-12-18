//! E-book file formats for LoreForge.
//!
//! Reads and writes the metadata embedded in book files the way Calibre does, so a file
//! LoreForge edits shows the same title, authors and other fields in Calibre and other readers.
//! Supported so far: EPUB 2 and EPUB 3 ([`epub`]), through their OPF package document
//! ([`opf`]), and PDF ([`pdf`]).

mod context;
mod dates;
pub mod epub;
mod error;
mod metadata;
pub mod opf;
pub mod pdf;
mod values;
mod xml;

pub use context::ReadContext;
pub use error::FormatError;
pub use metadata::{BookMetadata, Series};
