//! The book library: typed identifiers, the [`Book`](model::Book) record, Calibre-compatible
//! sorting rules, access to Calibre `metadata.db` libraries, and finding books to add.

pub mod calibre;
pub mod ids;
pub mod import;
pub mod model;
pub mod sort;
