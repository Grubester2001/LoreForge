//! The book library: typed identifiers, the [`Book`](model::Book) record, Calibre-compatible
//! sorting rules, access to Calibre `metadata.db` libraries, finding books to add, and search.

pub mod calibre;
pub mod ids;
pub mod import;
pub mod model;
pub mod search;
pub mod sort;
