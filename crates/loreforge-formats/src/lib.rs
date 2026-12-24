//! E-book file formats for LoreForge.
//!
//! Reads and writes the metadata embedded in book files the way Calibre does, so a file
//! LoreForge edits shows the same title, authors and other fields in Calibre and other readers.
//! Supported so far: EPUB 2 and EPUB 3 ([`epub`]), through their OPF package document
//! ([`opf`]), PDF ([`pdf`]), MOBI, AZW and AZW3 ([`mobi`]), comic archives (CBZ, CBR, CB7;
//! [`comic`]), `FictionBook` (FB2, also zipped; [`fb2`]), Word documents (DOCX; [`docx`]),
//! TXTZ and HTMLZ archives ([`extz`]), and, read only as in Calibre, plain text ([`txt`]) and
//! HTML ([`html`]).
//!
//! Adding books: [`import`] reads every file of a book the way Calibre does when adding it,
//! combining what the files hold with what their names give.
//!
//! Covers: each format's `read_cover` finds the cover Calibre would, [`cover::generate`] draws a
//! cover for a book without one, and [`thumbnail`] keeps a folder of small copies for browsing.
//!
//! Conversion: [`convert::Publication`] is the form a book takes between formats; EPUBs are
//! read into one and written from one ([`epub::read_publication`], [`epub::write_publication`]).

mod archive;
pub mod comic;
mod context;
pub mod convert;
pub mod cover;
pub mod docx;
pub mod entities;
pub mod epub;
mod error;
pub mod extz;
pub mod fb2;
pub mod html;
pub mod import;
mod markup;
mod metadata;
pub mod mobi;
pub mod opf;
pub mod paged;
pub mod pdf;
#[cfg(feature = "render")]
pub mod render;
mod replace;
pub mod text;
pub mod thumbnail;
pub mod toc;
pub mod tree;
pub mod txt;
pub mod values;
mod xml;

pub use context::ReadContext;
pub use error::FormatError;
pub use metadata::{BookMetadata, Series};
