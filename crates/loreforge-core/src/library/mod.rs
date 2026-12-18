//! The book library: typed identifiers, the [`Book`](model::Book) record, Calibre-compatible
//! sorting rules, and access to Calibre `metadata.db` libraries.

pub mod calibre;
pub mod ids;
pub mod model;
pub mod sort;
