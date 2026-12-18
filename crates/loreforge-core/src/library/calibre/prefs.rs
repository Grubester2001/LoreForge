//! Library preferences Calibre keeps as JSON in the `preferences` table: saved searches, virtual
//! libraries and user categories.
//!
//! Values are written the way `calibredb saved_searches add` writes them (two-space indentation,
//! non-ASCII characters escaped), so Calibre reads them back unchanged. Each change reads and
//! rewrites its preference inside one write transaction, so a change Calibre makes at the same
//! time is never lost.

use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use serde_json::{Map, Value};

use super::{CalibreLibrary, LibraryError, pyjson};
use crate::library::model::{CategoryItem, UserCategory};
use crate::library::search::SearchDefinitions;

/// Preference key of the saved searches: `{name: query}`.
const SAVED_SEARCHES: &str = "saved_searches";
/// Preference key of the virtual libraries: `{name: query}`.
const VIRTUAL_LIBRARIES: &str = "virtual_libraries";
/// Preference key of the user categories: `{name: [[value, field, 0], ...]}`.
const USER_CATEGORIES: &str = "user_categories";

impl CalibreLibrary {
    /// The library's saved searches, by name.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::InvalidPreference`] if the stored value is malformed and
    /// [`LibraryError::Database`] if it cannot be read.
    pub fn saved_searches(&self) -> Result<BTreeMap<String, String>, LibraryError> {
        named_queries(&self.conn, SAVED_SEARCHES)
    }

    /// Add, replace or (with `query` set to `None`) remove a saved search.
    ///
    /// # Arguments
    ///
    /// * `name` - The saved search's name; `search:name` finds it, ignoring case.
    /// * `query` - Its query, or `None` to remove it. The query is stored as given and checked
    ///   only when used, as Calibre does.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::ReadOnly`] for a read-only library,
    /// [`LibraryError::InvalidPreference`] if the stored saved searches are malformed and
    /// [`LibraryError::Database`] if they cannot be written.
    pub fn set_saved_search(
        &mut self,
        name: &str,
        query: Option<&str>,
    ) -> Result<(), LibraryError> {
        self.set_named_query(SAVED_SEARCHES, name, query)
    }

    /// The library's virtual libraries, by name.
    ///
    /// # Errors
    ///
    /// As [`Self::saved_searches`].
    pub fn virtual_libraries(&self) -> Result<BTreeMap<String, String>, LibraryError> {
        named_queries(&self.conn, VIRTUAL_LIBRARIES)
    }

    /// Add, replace or (with `query` set to `None`) remove a virtual library.
    ///
    /// # Arguments
    ///
    /// * `name` - The virtual library's name; `vl:name` finds it, matching case.
    /// * `query` - The search that selects its books, or `None` to remove it.
    ///
    /// # Errors
    ///
    /// As [`Self::set_saved_search`].
    pub fn set_virtual_library(
        &mut self,
        name: &str,
        query: Option<&str>,
    ) -> Result<(), LibraryError> {
        self.set_named_query(VIRTUAL_LIBRARIES, name, query)
    }

    /// The library's user categories, in their stored order.
    ///
    /// # Errors
    ///
    /// As [`Self::saved_searches`].
    pub fn user_categories(&self) -> Result<Vec<UserCategory>, LibraryError> {
        let invalid = || LibraryError::InvalidPreference {
            key: USER_CATEGORIES,
        };
        let categories = match read(&self.conn, USER_CATEGORIES)? {
            None | Some(Value::Null) => return Ok(Vec::new()),
            Some(Value::Object(categories)) => categories,
            Some(_) => return Err(invalid()),
        };
        categories
            .into_iter()
            .map(|(name, items)| {
                let Value::Array(items) = items else {
                    return Err(invalid());
                };
                let items = items
                    .iter()
                    .map(|item| match item.as_array().map(Vec::as_slice) {
                        Some([Value::String(value), Value::String(field), ..]) => {
                            Ok(CategoryItem {
                                value: value.clone(),
                                field: field.clone(),
                            })
                        }
                        _ => Err(invalid()),
                    })
                    .collect::<Result<_, _>>()?;
                Ok(UserCategory { name, items })
            })
            .collect()
    }

    /// Replace all user categories.
    ///
    /// Category names should be unique; for a repeated name the last items win.
    ///
    /// # Arguments
    ///
    /// * `categories` - The categories in the order to store them.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::ReadOnly`] for a read-only library and [`LibraryError::Database`]
    /// if the categories cannot be written.
    pub fn set_user_categories(&mut self, categories: &[UserCategory]) -> Result<(), LibraryError> {
        self.ensure_writable()?;
        // `Map` keeps insertion order (serde_json's `preserve_order` feature).
        let value: Map<String, Value> = categories
            .iter()
            .map(|category| {
                let items = category
                    .items
                    .iter()
                    .map(|item| {
                        // Calibre stores a third element, always 0 in the libraries probed.
                        Value::Array(vec![
                            Value::String(item.value.clone()),
                            Value::String(item.field.clone()),
                            Value::from(0),
                        ])
                    })
                    .collect();
                (category.name.clone(), Value::Array(items))
            })
            .collect();
        write(&self.conn, USER_CATEGORIES, &Value::Object(value))
    }

    /// Everything a query may refer to by name, for
    /// [`Query::parse_with`](crate::library::search::Query::parse_with).
    ///
    /// # Errors
    ///
    /// As [`Self::saved_searches`].
    pub fn search_definitions(&self) -> Result<SearchDefinitions, LibraryError> {
        Ok(SearchDefinitions {
            saved_searches: self.saved_searches()?,
            virtual_libraries: self.virtual_libraries()?,
            user_categories: self.user_categories()?,
        })
    }

    /// Change one entry of a `{name: query}` preference.
    fn set_named_query(
        &mut self,
        key: &'static str,
        name: &str,
        query: Option<&str>,
    ) -> Result<(), LibraryError> {
        self.ensure_writable()?;
        // IMMEDIATE takes the write lock before reading, so nothing changes in between.
        let transaction = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut queries = named_queries(&transaction, key)?;
        match query {
            Some(query) => queries.insert(name.to_owned(), query.to_owned()),
            None => queries.remove(name),
        };
        // A `BTreeMap` iterates in sorted key order, which is how Calibre stores these.
        let value = queries
            .into_iter()
            .map(|(name, query)| (name, Value::String(query)))
            .collect();
        write(&transaction, key, &Value::Object(value))?;
        transaction.commit()?;
        Ok(())
    }
}

/// Read a `{name: query}` preference; a missing one is empty.
fn named_queries(
    conn: &Connection,
    key: &'static str,
) -> Result<BTreeMap<String, String>, LibraryError> {
    match read(conn, key)? {
        None | Some(Value::Null) => Ok(BTreeMap::new()),
        Some(Value::Object(entries)) => entries
            .into_iter()
            .map(|(name, query)| match query {
                Value::String(query) => Ok((name, query)),
                _ => Err(LibraryError::InvalidPreference { key }),
            })
            .collect(),
        Some(_) => Err(LibraryError::InvalidPreference { key }),
    }
}

/// The parsed value of preference `key`, or `None` if it is not set.
///
/// `&Connection` also accepts a `&Transaction`, which dereferences to the connection.
fn read(conn: &Connection, key: &'static str) -> Result<Option<Value>, LibraryError> {
    let text: Option<String> = conn
        .prepare_cached("SELECT val FROM preferences WHERE key = ?1")?
        .query_row([key], |row| row.get(0))
        .optional()?;
    text.map(|text| {
        serde_json::from_str(&text).map_err(|_| LibraryError::InvalidPreference { key })
    })
    .transpose()
}

/// Store preference `key`.
fn write(conn: &Connection, key: &str, value: &Value) -> Result<(), LibraryError> {
    conn.prepare_cached(
        "INSERT INTO preferences(key, val) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET val = excluded.val",
    )?
    .execute([key, &pyjson::to_pref_string(value)])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::calibre::OpenMode;
    use crate::library::calibre::test_support::empty_library;

    fn stored(library: &CalibreLibrary, key: &str) -> String {
        library
            .conn
            .query_row("SELECT val FROM preferences WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .expect("preference stored")
    }

    #[test]
    fn saved_searches_are_stored_like_calibre() -> Result<(), LibraryError> {
        let mut library = empty_library();

        library.set_saved_search("Fant", Some("fantasy"))?;
        library.set_saved_search("Ärger", Some("dune"))?;
        library.set_saved_search("Classics", Some("tags:classic"))?;
        library.set_saved_search("aaa", Some("title:hob"))?;

        // Written by `calibredb saved_searches add` for the same four searches.
        assert_eq!(
            stored(&library, SAVED_SEARCHES),
            "{\n  \"Classics\": \"tags:classic\",\n  \"Fant\": \"fantasy\",\n  \
             \"aaa\": \"title:hob\",\n  \"\\u00c4rger\": \"dune\"\n}"
        );
        assert_eq!(library.saved_searches()?.len(), 4);
        Ok(())
    }

    #[test]
    fn saved_searches_can_be_replaced_and_removed() -> Result<(), LibraryError> {
        let mut library = empty_library();
        library.set_saved_search("Classics", Some("tags:classic"))?;

        library.set_saved_search("Classics", Some("tags:old"))?;
        library.set_saved_search("Gone", None)?;
        let replaced = library.saved_searches()?;
        library.set_saved_search("Classics", None)?;

        assert_eq!(replaced["Classics"], "tags:old");
        assert!(library.saved_searches()?.is_empty());
        assert_eq!(stored(&library, SAVED_SEARCHES), "{}");
        Ok(())
    }

    #[test]
    fn virtual_libraries_round_trip() -> Result<(), LibraryError> {
        let mut library = empty_library();

        library.set_virtual_library("SF", Some("tags:sf"))?;

        assert_eq!(
            library.virtual_libraries()?,
            BTreeMap::from([("SF".to_owned(), "tags:sf".to_owned())])
        );
        Ok(())
    }

    #[test]
    fn user_categories_keep_their_order_and_items() -> Result<(), LibraryError> {
        let mut library = empty_library();
        let categories = vec![
            UserCategory {
                name: "Zed".to_owned(),
                items: vec![CategoryItem {
                    value: "Frank Herbert".to_owned(),
                    field: "authors".to_owned(),
                }],
            },
            UserCategory {
                name: "Alpha".to_owned(),
                items: Vec::new(),
            },
        ];

        library.set_user_categories(&categories)?;

        assert_eq!(library.user_categories()?, categories);
        assert_eq!(
            stored(&library, USER_CATEGORIES),
            "{\n  \"Zed\": [\n    [\n      \"Frank Herbert\",\n      \"authors\",\n      0\n    \
             ]\n  ],\n  \"Alpha\": []\n}"
        );
        Ok(())
    }

    #[test]
    fn categories_written_by_calibre_are_read() -> Result<(), LibraryError> {
        let library = empty_library();
        library.conn.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('user_categories', ?1)",
            [r#"{"Fav": [["Frank Herbert", "authors", 0], ["sf", "tags", 0]], "Empty": []}"#],
        )?;

        let definitions = library.search_definitions()?;

        assert_eq!(definitions.user_categories.len(), 2);
        assert_eq!(definitions.user_categories[0].items[1].field, "tags");
        assert!(definitions.saved_searches.is_empty());
        Ok(())
    }

    #[test]
    fn malformed_preferences_are_reported_not_overwritten() -> Result<(), LibraryError> {
        let mut library = empty_library();
        library.conn.execute(
            "INSERT OR REPLACE INTO preferences(key, val) VALUES ('saved_searches', '[1]')",
            [],
        )?;

        let result = library.set_saved_search("New", Some("x"));

        assert!(matches!(
            result,
            Err(LibraryError::InvalidPreference {
                key: SAVED_SEARCHES
            })
        ));
        assert_eq!(stored(&library, SAVED_SEARCHES), "[1]");
        Ok(())
    }

    #[test]
    fn read_only_library_refuses_changes() -> Result<(), LibraryError> {
        let library = empty_library();
        let mut library = CalibreLibrary::from_connection(
            library.conn,
            library.root,
            library.files,
            OpenMode::ReadOnly,
        )?;

        assert!(matches!(
            library.set_saved_search("x", Some("y")),
            Err(LibraryError::ReadOnly)
        ));
        assert!(matches!(
            library.set_user_categories(&[]),
            Err(LibraryError::ReadOnly)
        ));
        Ok(())
    }
}
