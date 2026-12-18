//! Typed row identifiers.
//!
//! Each table gets its own id type so that, for example, an [`AuthorId`] can never be passed
//! where a [`BookId`] is expected. This is the "newtype" pattern: a one-field struct that costs
//! nothing at runtime but is a distinct type to the compiler.

use std::fmt;

use rusqlite::ToSql;
use rusqlite::types::{Assign, FromSql, FromSqlResult, ValueRef};

/// Define one id newtype per `(doc, Name)` pair, with SQL conversions and `Display`.
///
/// `macro_rules!` generates code at compile time, much like a template.
macro_rules! define_ids {
    ($($(#[$doc:meta])* $name:ident;)+) => {$(
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(i64);

        impl $name {
            /// Wrap a raw database row id.
            #[must_use]
            pub const fn new(raw: i64) -> Self {
                Self(raw)
            }

            /// The raw database row id.
            #[must_use]
            pub const fn get(self) -> i64 {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(formatter)
            }
        }

        impl ToSql for $name {
            fn to_sql(&self, assign: Assign<'_>) -> rusqlite::Result<()> {
                self.0.to_sql(assign)
            }
        }

        impl FromSql for $name {
            fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
                i64::column_result(value).map(Self)
            }
        }
    )+};
}

define_ids! {
    /// Identifies a row in `books`. Matches the number Calibre shows in folder names, e.g. `(42)`.
    BookId;
    /// Identifies a row in `authors`.
    AuthorId;
    /// Identifies a row in `series`.
    SeriesId;
    /// Identifies a custom column (a row in `custom_columns`); its tables are named after it,
    /// e.g. `custom_column_3`.
    CustomColumnId;
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::*;

    #[test]
    fn round_trips_through_sql() -> rusqlite::Result<()> {
        let conn = Connection::open_in_memory()?;

        let id: BookId = conn.query_row("SELECT ?1", [BookId::new(42)], |row| row.get(0))?;

        assert_eq!(id, BookId::new(42));
        assert_eq!(id.get(), 42);
        Ok(())
    }

    #[test]
    fn displays_as_the_raw_number() {
        assert_eq!(AuthorId::new(7).to_string(), "7");
    }
}
