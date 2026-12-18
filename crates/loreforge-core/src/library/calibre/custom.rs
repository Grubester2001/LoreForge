//! Calibre custom columns: user-defined fields such as "Read", "My rating" or "Shelf".
//!
//! Each column is a row in `custom_columns`, and its values live in tables named after the
//! column id. Text, series, enumeration and rating columns are stored like tags: distinct values
//! in `custom_column_N` and links in `books_custom_column_N_link` (a series link also holds the
//! index in `extra`). Long text, numbers, yes/no and dates are one row per book in
//! `custom_column_N`. Composite columns are computed from a template and store nothing.
//!
//! Creating and deleting columns is left to Calibre for now; LoreForge reads and edits values.

use rusqlite::{Row, Transaction, params};
use serde_json::{Map, Value, json};

use super::write::{Folders, LinkSpec, replace_links, unique_names};
use super::{CalibreLibrary, LibraryError, format_timestamp, parse_timestamp};
use crate::library::ids::{BookId, CustomColumnId};
use crate::library::model::{CustomValue, Rating};

/// `rec_index` Calibre 9.20 gives the first custom column in its field list (the standard fields
/// come first); it appears in every backup.
const FIRST_CUSTOM_REC_INDEX: i64 = 23;

/// The type of a custom column, as Calibre names it in `custom_columns.datatype`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CustomDatatype {
    /// Short text, or a list of texts when the column holds several values.
    Text,
    /// Long text, usually HTML.
    Comments,
    /// A series name with an index.
    Series,
    /// One of a fixed list of choices.
    Enumeration,
    /// A whole number.
    Int,
    /// A decimal number.
    Float,
    /// Yes or no.
    Bool,
    /// A date and time.
    Datetime,
    /// A star rating.
    Rating,
    /// Computed from a template; read-only.
    Composite,
}

impl CustomDatatype {
    /// Parse Calibre's name for a type.
    ///
    /// # Returns
    ///
    /// `None` for a type this version of LoreForge does not know.
    #[must_use]
    pub fn from_calibre(name: &str) -> Option<Self> {
        Some(match name {
            "text" => Self::Text,
            "comments" => Self::Comments,
            "series" => Self::Series,
            "enumeration" => Self::Enumeration,
            "int" => Self::Int,
            "float" => Self::Float,
            "bool" => Self::Bool,
            "datetime" => Self::Datetime,
            "rating" => Self::Rating,
            "composite" => Self::Composite,
            _ => return None,
        })
    }

    /// Calibre's name for the type.
    #[must_use]
    pub const fn as_calibre(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Comments => "comments",
            Self::Series => "series",
            Self::Enumeration => "enumeration",
            Self::Int => "int",
            Self::Float => "float",
            Self::Bool => "bool",
            Self::Datetime => "datetime",
            Self::Rating => "rating",
            Self::Composite => "composite",
        }
    }

    /// Whether values are stored once in a value table and linked to books, like tags.
    const fn is_normalized(self) -> bool {
        matches!(
            self,
            Self::Text | Self::Series | Self::Enumeration | Self::Rating
        )
    }
}

/// The definition of one custom column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomColumn {
    /// Row id; the column's tables are named after it.
    pub id: CustomColumnId,
    /// Lookup name without the `#`, e.g. `read` for `#read`.
    pub label: String,
    /// Name shown in the interface, e.g. "Read".
    pub name: String,
    /// The type of the values.
    pub datatype: CustomDatatype,
    /// Whether a book can hold several values (only text columns).
    pub is_multiple: bool,
    /// Whether the user may edit values.
    pub editable: bool,
    /// Display settings as Calibre stores them (JSON), e.g. the choices of an enumeration.
    pub display: String,
}

impl CustomColumn {
    /// Whether a multi-value column holds people's names, separated by `&` like authors.
    #[must_use]
    pub fn is_names(&self) -> bool {
        self.display_settings()
            .get("is_names")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// The allowed values of an enumeration column; empty for other columns.
    #[must_use]
    pub fn enum_values(&self) -> Vec<String> {
        self.display_settings()
            .get("enum_values")
            .and_then(Value::as_array)
            .map_or_else(Vec::new, |values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
    }

    /// The display settings parsed, or an empty object if they are not valid JSON.
    fn display_settings(&self) -> Map<String, Value> {
        match serde_json::from_str(&self.display) {
            Ok(Value::Object(settings)) => settings,
            _ => Map::new(),
        }
    }

    fn value_table(&self) -> String {
        format!("custom_column_{}", self.id)
    }

    fn link_table(&self) -> String {
        format!("books_custom_column_{}_link", self.id)
    }

    /// How the reader selects this column's values: SQL whose first column is the book id, the
    /// column naming the book, and the order. `None` for composite columns, which store nothing.
    pub(super) fn select_sql(&self) -> Option<(String, &'static str, &'static str)> {
        let (value_table, link_table) = (self.value_table(), self.link_table());
        match self.datatype {
            CustomDatatype::Composite => None,
            datatype if datatype.is_normalized() => {
                let extra = if datatype == CustomDatatype::Series {
                    ", link.extra"
                } else {
                    ""
                };
                Some((
                    format!(
                        "SELECT link.book, value_row.value{extra} FROM {link_table} AS link \
                         JOIN {value_table} AS value_row ON value_row.id = link.value"
                    ),
                    "link.book",
                    "link.id",
                ))
            }
            _ => Some((format!("SELECT book, value FROM {value_table}"), "book", "")),
        }
    }

    /// Convert one row selected by [`Self::select_sql`]; `None` when it holds no usable value.
    pub(super) fn value_from_row(&self, row: &Row<'_>) -> rusqlite::Result<Option<CustomValue>> {
        Ok(match self.datatype {
            CustomDatatype::Text if self.is_multiple => Some(CustomValue::Texts(vec![row.get(1)?])),
            CustomDatatype::Text | CustomDatatype::Comments | CustomDatatype::Enumeration => {
                row.get::<_, Option<String>>(1)?.map(CustomValue::Text)
            }
            CustomDatatype::Series => Some(CustomValue::Series {
                name: row.get(1)?,
                index: row.get::<_, Option<f64>>(2)?.unwrap_or(1.0),
            }),
            CustomDatatype::Int => row.get::<_, Option<i64>>(1)?.map(CustomValue::Int),
            CustomDatatype::Float => row.get::<_, Option<f64>>(1)?.map(CustomValue::Float),
            CustomDatatype::Bool => row
                .get::<_, Option<i64>>(1)?
                .map(|flag| CustomValue::Bool(flag != 0)),
            CustomDatatype::Datetime => row
                .get::<_, Option<String>>(1)?
                .as_deref()
                .and_then(parse_timestamp)
                .map(CustomValue::Date),
            CustomDatatype::Rating => row
                .get::<_, Option<u8>>(1)?
                .filter(|half_stars| *half_stars > 0)
                .and_then(Rating::from_half_stars)
                .map(CustomValue::Rating),
            CustomDatatype::Composite => None,
        })
    }

    /// Check that `value` fits this column.
    fn validate(&self, value: Option<&CustomValue>) -> Result<(), LibraryError> {
        let invalid = |reason: &'static str| LibraryError::InvalidCustomValue {
            label: self.label.clone(),
            reason,
        };
        if self.datatype == CustomDatatype::Composite {
            return Err(invalid("the column is computed from a template"));
        }
        if !self.editable {
            return Err(invalid("the column is not editable"));
        }
        let Some(value) = value else {
            return Ok(());
        };
        let fits = match (self.datatype, value) {
            (CustomDatatype::Text, CustomValue::Texts(_)) => self.is_multiple,
            (CustomDatatype::Text, CustomValue::Text(_)) => !self.is_multiple,
            (CustomDatatype::Comments | CustomDatatype::Enumeration, CustomValue::Text(_))
            | (CustomDatatype::Series, CustomValue::Series { .. })
            | (CustomDatatype::Int, CustomValue::Int(_))
            | (CustomDatatype::Float, CustomValue::Float(_))
            | (CustomDatatype::Bool, CustomValue::Bool(_))
            | (CustomDatatype::Datetime, CustomValue::Date(_))
            | (CustomDatatype::Rating, CustomValue::Rating(_)) => true,
            _ => false,
        };
        if !fits {
            return Err(invalid("the value does not match the column's type"));
        }
        if let (CustomDatatype::Enumeration, CustomValue::Text(text)) = (self.datatype, value)
            && !text.is_empty()
            && !self.enum_values().contains(text)
        {
            return Err(invalid("the value is not one of the column's choices"));
        }
        Ok(())
    }

    /// Store `value` for `book`, replacing any previous value.
    fn write(
        &self,
        transaction: &Transaction<'_>,
        book: BookId,
        value: Option<&CustomValue>,
    ) -> rusqlite::Result<()> {
        if self.datatype.is_normalized() {
            return self.write_linked(transaction, book, value);
        }
        let value_table = self.value_table();
        transaction
            .prepare_cached(&format!("DELETE FROM {value_table} WHERE book = ?1"))?
            .execute([book])?;
        let mut insert = transaction.prepare_cached(&format!(
            "INSERT INTO {value_table}(book, value) VALUES (?1, ?2)"
        ))?;
        match value {
            Some(CustomValue::Text(text)) if !text.trim().is_empty() => {
                insert.execute(params![book, text])?;
            }
            Some(CustomValue::Int(number)) => {
                insert.execute(params![book, number])?;
            }
            Some(CustomValue::Float(number)) => {
                insert.execute(params![book, number])?;
            }
            Some(CustomValue::Bool(flag)) => {
                insert.execute(params![book, flag])?;
            }
            Some(CustomValue::Date(date)) => {
                insert.execute(params![book, format_timestamp(*date)])?;
            }
            Some(
                CustomValue::Text(_)
                | CustomValue::Texts(_)
                | CustomValue::Series { .. }
                | CustomValue::Rating(_),
            )
            | None => {}
        }
        Ok(())
    }

    /// Store a value of a tag-like column (see [`CustomDatatype::is_normalized`]).
    fn write_linked(
        &self,
        transaction: &Transaction<'_>,
        book: BookId,
        value: Option<&CustomValue>,
    ) -> rusqlite::Result<()> {
        let (value_table, link_table) = (self.value_table(), self.link_table());
        let spec = LinkSpec {
            link_table: &link_table,
            link_column: "value",
            value_table: &value_table,
            value_column: "value",
            ordered: false,
        };
        match value {
            Some(CustomValue::Rating(rating)) if rating.half_stars() > 0 => {
                replace_links(transaction, book, spec, &[rating.half_stars()])
            }
            Some(CustomValue::Texts(texts)) => {
                let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
                replace_links(transaction, book, spec, &unique_names(&texts))
            }
            Some(CustomValue::Text(text)) if !text.trim().is_empty() => {
                replace_links(transaction, book, spec, &[text.trim()])
            }
            Some(CustomValue::Series { name, index }) if !name.trim().is_empty() => {
                replace_links(transaction, book, spec, &[name.trim()])?;
                transaction
                    .prepare_cached(&format!(
                        "UPDATE {link_table} SET extra = ?1 WHERE book = ?2"
                    ))?
                    .execute(params![index, book])?;
                Ok(())
            }
            _ => replace_links::<&str>(transaction, book, spec, &[]),
        }
    }
}

impl CalibreLibrary {
    /// The library's custom columns, ordered by label. Columns Calibre has marked for deletion
    /// and columns of unknown types are left out.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::Database`] if the column list cannot be read.
    pub fn custom_columns(&self) -> Result<Vec<CustomColumn>, LibraryError> {
        let mut statement = self.conn.prepare_cached(
            "SELECT id, label, name, datatype, is_multiple, editable, display \
             FROM custom_columns WHERE NOT mark_for_delete ORDER BY label",
        )?;
        let mut rows = statement.query([])?;
        let mut columns = Vec::new();
        while let Some(row) = rows.next()? {
            let datatype_name: String = row.get(3)?;
            let Some(datatype) = CustomDatatype::from_calibre(&datatype_name) else {
                tracing::warn!(datatype = %datatype_name, "skipping custom column of unknown type");
                continue;
            };
            columns.push(CustomColumn {
                id: row.get(0)?,
                label: row.get(1)?,
                name: row.get(2)?,
                datatype,
                is_multiple: row.get(4)?,
                editable: row.get(5)?,
                display: row.get(6)?,
            });
        }
        Ok(columns)
    }

    /// Set or clear a book's value in a custom column.
    ///
    /// Text is trimmed and a blank text clears the value; list values are deduplicated like
    /// tags. Values no book uses any more are removed from tag-like columns.
    ///
    /// # Arguments
    ///
    /// * `book` - The book to change.
    /// * `label` - The column's lookup name, with or without the leading `#`.
    /// * `value` - The new value, or `None` to clear it. Its variant must fit the column type:
    ///   [`CustomValue::Texts`] for a multi-value text column, [`CustomValue::Text`] for text,
    ///   long text and enumerations (which must use one of their choices), and so on.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::UnknownColumn`] if there is no such column,
    /// [`LibraryError::InvalidCustomValue`] if the value does not fit it or the column cannot be
    /// edited, and the errors of the other setters ([`LibraryError::ReadOnly`],
    /// [`LibraryError::BookNotFound`], [`LibraryError::Database`]).
    pub fn set_custom(
        &mut self,
        book: BookId,
        label: &str,
        value: Option<&CustomValue>,
    ) -> Result<(), LibraryError> {
        let label = label.strip_prefix('#').unwrap_or(label);
        let column = self
            .custom_columns()?
            .into_iter()
            .find(|column| column.label == label)
            .ok_or_else(|| LibraryError::UnknownColumn {
                label: label.to_owned(),
            })?;
        column.validate(value)?;
        self.change_book(book, Folders::Keep, |transaction| {
            column.write(transaction, book, value)
        })
    }
}

/// The `calibre:user_metadata:#label` entries of a book's backup: for each column, its
/// definition and the book's value, as JSON in the layout Calibre 9.20 writes.
///
/// # Returns
///
/// `(label, JSON)` pairs in label order.
pub(super) fn user_metadata(
    columns: &[CustomColumn],
    values: &std::collections::BTreeMap<String, CustomValue>,
) -> Vec<(String, Value)> {
    let mut rec_index = FIRST_CUSTOM_REC_INDEX;
    columns
        .iter()
        .map(|column| {
            let entry = column_json(column, values.get(&column.label), rec_index);
            // A series column also takes a slot for its hidden index field.
            rec_index += if column.datatype == CustomDatatype::Series {
                2
            } else {
                1
            };
            (column.label.clone(), entry)
        })
        .collect()
}

/// One column's backup entry (see [`user_metadata`]).
fn column_json(column: &CustomColumn, value: Option<&CustomValue>, rec_index: i64) -> Value {
    let display = Value::Object(column.display_settings());
    let is_category = match column.datatype {
        CustomDatatype::Text
        | CustomDatatype::Enumeration
        | CustomDatatype::Series
        | CustomDatatype::Rating => true,
        CustomDatatype::Composite => display
            .get("make_category")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        CustomDatatype::Comments
        | CustomDatatype::Int
        | CustomDatatype::Float
        | CustomDatatype::Bool
        | CustomDatatype::Datetime => false,
    };
    let (is_multiple, is_multiple2) = if column.is_multiple {
        let (ui_to_list, list_to_ui) = if column.is_names() {
            ("&", " & ")
        } else {
            (",", ", ")
        };
        (
            json!("|"),
            json!({"cache_to_list": "|", "ui_to_list": ui_to_list, "list_to_ui": list_to_ui}),
        )
    } else {
        (Value::Null, json!({}))
    };
    let (stored, extra) = value_json(column, value);

    // Insertion order is the key order Calibre writes (serde_json's `preserve_order`).
    let mut entry = Map::new();
    entry.insert("table".into(), json!(column.value_table()));
    entry.insert("column".into(), json!("value"));
    entry.insert("datatype".into(), json!(column.datatype.as_calibre()));
    entry.insert("is_multiple".into(), is_multiple);
    entry.insert("kind".into(), json!("field"));
    entry.insert("name".into(), json!(column.name));
    entry.insert("search_terms".into(), json!([format!("#{}", column.label)]));
    entry.insert("label".into(), json!(column.label));
    entry.insert("colnum".into(), json!(column.id.get()));
    entry.insert("display".into(), display);
    entry.insert("is_custom".into(), json!(true));
    entry.insert("is_category".into(), json!(is_category));
    entry.insert("link_column".into(), json!("value"));
    entry.insert("category_sort".into(), json!("value"));
    entry.insert("is_csp".into(), json!(false));
    entry.insert("is_editable".into(), json!(column.editable));
    entry.insert("rec_index".into(), json!(rec_index));
    entry.insert("#value#".into(), stored);
    // Composite columns have no stored extra value, so Calibre leaves the key out.
    if column.datatype != CustomDatatype::Composite {
        entry.insert("#extra#".into(), extra);
    }
    entry.insert("is_multiple2".into(), is_multiple2);
    Value::Object(entry)
}

/// A book's value and extra value (the series index) as Calibre writes them in a backup.
fn value_json(column: &CustomColumn, value: Option<&CustomValue>) -> (Value, Value) {
    match value {
        Some(CustomValue::Text(text)) => (json!(text), Value::Null),
        Some(CustomValue::Texts(texts)) => (json!(texts), Value::Null),
        Some(CustomValue::Series { name, index }) => (json!(name), json!(index)),
        Some(CustomValue::Int(number)) => (json!(number), Value::Null),
        Some(CustomValue::Float(number)) => (json!(number), Value::Null),
        Some(CustomValue::Bool(flag)) => (json!(flag), Value::Null),
        Some(CustomValue::Rating(rating)) => (json!(rating.half_stars()), Value::Null),
        Some(CustomValue::Date(date)) => (
            json!({"__class__": "datetime.datetime", "__value__": super::opf::opf_date(*date)}),
            Value::Null,
        ),
        // LoreForge cannot evaluate Calibre templates; Calibre recomputes composite values and
        // ignores this one when restoring.
        None if column.datatype == CustomDatatype::Composite => (json!(""), Value::Null),
        None if column.is_multiple => (json!([]), Value::Null),
        None => (Value::Null, Value::Null),
    }
}

/// Add a loaded value to a book's custom values; list columns arrive one value per row.
pub(super) fn merge_value(
    values: &mut std::collections::BTreeMap<String, CustomValue>,
    label: &str,
    value: CustomValue,
) {
    match (values.get_mut(label), value) {
        (Some(CustomValue::Texts(existing)), CustomValue::Texts(more)) => existing.extend(more),
        (_, value) => {
            values.insert(label.to_owned(), value);
        }
    }
}

#[cfg(test)]
pub(super) mod test_support {
    use rusqlite::Connection;

    /// Create a custom column the way Calibre lays out its tables (without the triggers and
    /// views, which only Calibre's interface uses).
    pub fn create_column(
        conn: &Connection,
        id: i64,
        (label, name): (&str, &str),
        datatype: &str,
        is_multiple: bool,
        display: &str,
    ) {
        let normalized = matches!(datatype, "text" | "series" | "enumeration" | "rating");
        conn.execute(
            "INSERT INTO custom_columns(id, label, name, datatype, mark_for_delete, editable,
                                        display, is_multiple, normalized)
             VALUES (?1, ?2, ?3, ?4, 0, 1, ?5, ?6, ?7)",
            rusqlite::params![id, label, name, datatype, display, is_multiple, normalized],
        )
        .expect("insert column");
        let value_type = match datatype {
            "int" | "rating" => "INT",
            "float" => "REAL",
            "bool" => "BOOL",
            "datetime" => "timestamp",
            _ => "TEXT",
        };
        let sql = if datatype == "composite" {
            String::new()
        } else if normalized {
            let extra = if datatype == "series" {
                "extra REAL,"
            } else {
                ""
            };
            format!(
                "CREATE TABLE custom_column_{id}(id INTEGER PRIMARY KEY AUTOINCREMENT,
                     value {value_type} NOT NULL, link TEXT NOT NULL DEFAULT '', UNIQUE(value));
                 CREATE TABLE books_custom_column_{id}_link(id INTEGER PRIMARY KEY AUTOINCREMENT,
                     book INTEGER NOT NULL, value INTEGER NOT NULL, {extra}
                     UNIQUE(book, value));"
            )
        } else {
            format!(
                "CREATE TABLE custom_column_{id}(id INTEGER PRIMARY KEY AUTOINCREMENT,
                     book INTEGER, value {value_type} NOT NULL, UNIQUE(book));"
            )
        };
        conn.execute_batch(&sql).expect("create column tables");
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::create_column;
    use super::*;
    use crate::library::calibre::test_support::empty_library;

    const BOOK: BookId = BookId::new(1);

    /// A library with one book and one column of every type.
    fn library() -> CalibreLibrary {
        let library = empty_library();
        library
            .conn
            .execute(
                "INSERT INTO books(id, title, path) VALUES (1, 'Dune', 'x/Dune (1)')",
                [],
            )
            .expect("book");
        // The columns of the Calibre probe, with the same ids, names and settings.
        let columns = [
            (1, ("mytext", "My Text"), "text", false, "{}"),
            (2, ("mytags", "My Tags"), "text", true, "{}"),
            (3, ("mycomm", "My Comments"), "comments", false, "{}"),
            (4, ("myser", "My Series"), "series", false, "{}"),
            (
                5,
                ("myenum", "My Enum"),
                "enumeration",
                false,
                r#"{"enum_values": ["a", "b \u00e9"]}"#,
            ),
            (6, ("myint", "My Int"), "int", false, "{}"),
            (7, ("myfloat", "My Float"), "float", false, "{}"),
            (8, ("mybool", "My Bool"), "bool", false, "{}"),
            (9, ("mydate", "My Date"), "datetime", false, "{}"),
            (10, ("myrating", "My Rating"), "rating", false, "{}"),
            (
                11,
                ("mycomp", "My Comp"),
                "composite",
                false,
                r#"{"composite_template": "{title}!"}"#,
            ),
            (
                12,
                ("mynames", "My Names"),
                "text",
                true,
                r#"{"is_names": true}"#,
            ),
        ];
        for (id, label_and_name, datatype, multiple, display) in columns {
            create_column(
                &library.conn,
                id,
                label_and_name,
                datatype,
                multiple,
                display,
            );
        }
        library
    }

    fn date(text: &str) -> jiff::Timestamp {
        text.parse().expect("valid timestamp")
    }

    /// The values the Calibre probe set, as LoreForge values.
    fn probe_values() -> Vec<(&'static str, CustomValue)> {
        vec![
            ("mytext", CustomValue::Text("Hello & \"x\"".to_owned())),
            (
                "mytags",
                CustomValue::Texts(vec!["red".to_owned(), "blue é".to_owned()]),
            ),
            ("mycomm", CustomValue::Text("<p>Hi</p>".to_owned())),
            (
                "myser",
                CustomValue::Series {
                    name: "Saga".to_owned(),
                    index: 2.5,
                },
            ),
            ("myenum", CustomValue::Text("b é".to_owned())),
            ("myint", CustomValue::Int(42)),
            ("myfloat", CustomValue::Float(2.0)),
            ("mybool", CustomValue::Bool(true)),
            (
                "mydate",
                CustomValue::Date(date("2020-05-06 05:00:00.123456+00:00")),
            ),
            (
                "myrating",
                CustomValue::Rating(Rating::from_half_stars(4).expect("valid")),
            ),
            (
                "mynames",
                CustomValue::Texts(vec!["Ann B".to_owned(), "Cy D".to_owned()]),
            ),
        ]
    }

    #[test]
    fn columns_are_listed_by_label_with_types() -> Result<(), LibraryError> {
        let library = library();

        let columns = library.custom_columns()?;

        let labels: Vec<&str> = columns.iter().map(|column| column.label.as_str()).collect();
        assert_eq!(labels[..3], ["mybool", "mycomm", "mycomp"]);
        let names = columns.iter().find(|column| column.label == "mynames");
        assert!(names.is_some_and(CustomColumn::is_names));
        let choices = columns
            .iter()
            .find(|column| column.label == "myenum")
            .map(CustomColumn::enum_values);
        assert_eq!(choices, Some(vec!["a".to_owned(), "b é".to_owned()]));
        Ok(())
    }

    #[test]
    fn every_type_round_trips() -> Result<(), LibraryError> {
        let mut library = library();

        for (label, value) in probe_values() {
            library.set_custom(BOOK, label, Some(&value))?;
        }

        let custom = library.book(BOOK)?.custom;
        for (label, value) in probe_values() {
            assert_eq!(custom.get(label), Some(&value), "#{label}");
        }
        assert!(
            !custom.contains_key("mycomp"),
            "composite values are not stored"
        );
        assert_eq!(library.books()?[0].custom, custom, "bulk load agrees");
        Ok(())
    }

    #[test]
    fn clearing_removes_values_and_orphans() -> Result<(), LibraryError> {
        let mut library = library();
        for (label, value) in probe_values() {
            library.set_custom(BOOK, label, Some(&value))?;
        }

        for (label, _) in probe_values() {
            library.set_custom(BOOK, &format!("#{label}"), None)?;
        }

        assert!(library.book(BOOK)?.custom.is_empty());
        let leftover: i64 = library.conn.query_row(
            "SELECT (SELECT COUNT(*) FROM custom_column_1) + (SELECT COUNT(*) FROM custom_column_2)
                  + (SELECT COUNT(*) FROM custom_column_4) + (SELECT COUNT(*) FROM custom_column_6)",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(leftover, 0);
        Ok(())
    }

    #[test]
    fn invalid_values_are_refused() {
        let mut library = library();
        let refused = |result: Result<(), LibraryError>| {
            matches!(result, Err(LibraryError::InvalidCustomValue { .. }))
        };

        assert!(refused(library.set_custom(
            BOOK,
            "myint",
            Some(&CustomValue::Bool(true))
        )));
        assert!(refused(library.set_custom(
            BOOK,
            "myenum",
            Some(&CustomValue::Text("c".to_owned()))
        )));
        assert!(refused(library.set_custom(
            BOOK,
            "mytags",
            Some(&CustomValue::Text("red".to_owned()))
        )));
        assert!(refused(library.set_custom(BOOK, "mycomp", None)));
        assert!(matches!(
            library.set_custom(BOOK, "nope", None),
            Err(LibraryError::UnknownColumn { .. })
        ));
    }

    #[test]
    fn backup_entries_match_calibre() -> Result<(), LibraryError> {
        // The entries Calibre 9.20 wrote for the same columns and values.
        let calibre = include_str!("../../../tests/fixtures/calibre_user_metadata.txt");
        let mut library = library();
        for (label, value) in probe_values() {
            library.set_custom(BOOK, label, Some(&value))?;
        }
        let book = library.book(BOOK)?;

        let opf = super::super::opf::render(&book, &Vec::new(), &library.custom_columns()?, &[]);

        let ours: Vec<&str> = opf
            .lines()
            .filter(|line| line.contains("user_metadata"))
            .collect();
        // Calibre evaluates the composite template ("{title}!"); LoreForge cannot, and writes "".
        let calibre = calibre.replace("&quot;Dune!&quot;", "&quot;&quot;");
        let theirs: Vec<&str> = calibre.lines().collect();
        assert_eq!(ours.len(), theirs.len());
        for (ours, theirs) in ours.iter().zip(&theirs) {
            assert_eq!(ours, theirs);
        }
        Ok(())
    }

    #[test]
    fn rec_index_counts_series_twice() -> Result<(), LibraryError> {
        let library = library();
        let columns = library.custom_columns()?;

        let entries = user_metadata(&columns, &std::collections::BTreeMap::new());

        let index_of = |label: &str| {
            entries
                .iter()
                .find(|(entry_label, _)| entry_label == label)
                .and_then(|(_, entry)| entry["rec_index"].as_i64())
        };
        assert_eq!(index_of("mybool"), Some(23));
        assert_eq!(index_of("mynames"), Some(30));
        assert_eq!(index_of("myser"), Some(32));
        assert_eq!(index_of("mytags"), Some(34), "after the series index slot");
        Ok(())
    }
}
