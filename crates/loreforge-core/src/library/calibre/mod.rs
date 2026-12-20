//! Read and write Calibre libraries (a folder holding `metadata.db` plus one folder per book).
//!
//! LoreForge works on the library in place, following Calibre's own conventions so that Calibre
//! can keep using it:
//!
//! * The journal mode is never changed. Calibre libraries use SQLite's rollback journal, and
//!   switching to WAL would leave `-wal`/`-shm` files Calibre does not expect on network drives.
//! * Calibre's database triggers call custom SQL functions (`title_sort`, `uuid4`). They are
//!   registered on every connection with Calibre-compatible behaviour.
//! * Every metadata change records the book in `metadata_dirtied` and bumps `last_modified`, which
//!   is how Calibre knows to rewrite the book's `metadata.opf` backup. LoreForge then writes that
//!   backup itself, in Calibre's format, and clears the mark (see [`CalibreLibrary::backup_metadata`]).
//! * A library whose schema is newer than LoreForge knows is opened read-only.
//! * Changing a title or first author renames the book's folder and files the way Calibre would
//!   (see [`layout`]).

mod add;
mod annotations;
mod auto_add;
mod backup;
mod bulk;
mod cover;
mod custom;
mod edit;
mod files;
pub mod layout;
mod opf;
mod prefs;
mod pyjson;
mod read;
mod relocate;
mod search_replace;
mod sidecar;
mod write;

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, OpenFlags};
use thiserror::Error;

pub use self::add::{AddOutcome, DuplicateReason, Duplicates};
pub use self::annotations::{
    Annotations, Bookmark, BookmarkId, Highlight, HighlightColour, HighlightId, NewHighlight,
    ReadingPosition,
};
pub use self::auto_add::{AutoAddOptions, AutoAdded};
use self::backup::BackupWriter;
pub use self::backup::{BackupSummary, OPF_FILE};
pub use self::bulk::{BulkEdit, CaseChange, FieldChange, SeriesChange, SeriesNumbering};
pub use self::cover::COVER_FILE;
pub use self::custom::{CustomColumn, CustomDatatype};
pub use self::edit::BookEdit;
use self::files::{LibraryFiles, OsFiles};
pub use self::search_replace::{
    SearchField, SearchReplace, SearchReplaceBuilder, SearchReplaceError, WriteMode,
};
pub use self::sidecar::SIDECAR_FILE;
use self::sidecar::Sidecar;
use crate::library::ids::BookId;
use crate::library::sort::title_sort;

/// File name of the library database inside a library folder.
pub const DATABASE_FILE: &str = "metadata.db";

/// Newest `PRAGMA user_version` LoreForge has been verified against (Calibre 9.20).
pub const NEWEST_KNOWN_SCHEMA: i32 = 28;

/// How long to wait for a lock held by another program (such as a running Calibre) before failing.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Calibre's placeholder for "no date": any year at or before this is treated as unset.
const UNDEFINED_DATE_YEAR: i16 = 101;

/// How Calibre stores an unset date.
const UNDEFINED_DATE_TEXT: &str = "0101-01-01 00:00:00+00:00";

/// How a library should be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OpenMode {
    /// Allow metadata changes.
    #[default]
    ReadWrite,
    /// Never modify the library.
    ReadOnly,
}

/// Errors from opening, reading or changing a Calibre library.
#[derive(Debug, Error)]
pub enum LibraryError {
    /// The folder has no `metadata.db`, or the database has no `books` table.
    #[error("{path} is not a Calibre library")]
    NotALibrary {
        /// The folder or database that was checked.
        path: PathBuf,
    },
    /// A change was requested on a library opened read-only.
    #[error("the library is open read-only")]
    ReadOnly,
    /// The book id does not exist.
    #[error("book {0} does not exist")]
    BookNotFound(BookId),
    /// Another folder already has the name a book's folder must be renamed to.
    #[error("cannot move the book folder: {path} already exists")]
    PathConflict {
        /// The folder in the way.
        path: PathBuf,
    },
    /// No custom column has this label.
    #[error("there is no custom column #{label}")]
    UnknownColumn {
        /// The label that was asked for.
        label: String,
    },
    /// A custom column value does not fit the column, or the column cannot be edited.
    #[error("cannot set #{label}: {reason}")]
    InvalidCustomValue {
        /// The column's label.
        label: String,
        /// Why the value was refused.
        reason: &'static str,
    },
    /// A cover to store is not a JPEG image; Calibre keeps every cover as `cover.jpg`.
    #[error("the cover is not a JPEG image")]
    NotJpeg,
    /// A book to add has no files.
    #[error("the book has no files to add")]
    NoFiles,
    /// A library preference (such as the saved searches) holds JSON of an unexpected shape.
    /// LoreForge leaves it untouched rather than overwrite it.
    #[error("the library preference {key} is malformed")]
    InvalidPreference {
        /// The preference's key in Calibre's `preferences` table.
        key: &'static str,
    },
    /// `loreforge.db` was written by a newer LoreForge.
    #[error("loreforge.db has schema version {version}, newer than this LoreForge understands")]
    SidecarTooNew {
        /// The version found in the file.
        version: i32,
    },
    /// Moving, renaming or writing a file in the library folder failed.
    #[error("file operation in the library folder failed")]
    Io(#[from] std::io::Error),
    /// The underlying database reported an error.
    #[error("library database error")]
    Database(#[from] rusqlite::Error),
    /// A bulk edit's search and replace failed for a book.
    #[error("search and replace failed")]
    SearchReplace(#[from] SearchReplaceError),
}

/// An open Calibre library.
#[derive(Debug)]
pub struct CalibreLibrary {
    root: PathBuf,
    conn: Connection,
    /// `Arc<dyn Trait>`: a shared pointer to any type implementing the trait (here the real file
    /// system, or an in-memory fake in tests), chosen at runtime.
    files: Arc<dyn LibraryFiles>,
    /// LoreForge's own data (`loreforge.db`, see [`sidecar`]), opened on first use so that reading
    /// a library never creates it.
    sidecar: Option<Sidecar>,
    /// Replaces the per-user data folder when set (see [`Self::with_data_dir`]).
    data_dir: Option<PathBuf>,
    mode: OpenMode,
    schema_version: i32,
    /// Writes `metadata.opf` backups in the background (see [`backup`]).
    backups: BackupWriter,
}

/// Dropping a library waits for its backups to reach the disk and clears their marks.
impl Drop for CalibreLibrary {
    fn drop(&mut self) {
        if let Err(error) = self.finish_backups(true) {
            tracing::warn!(%error, "could not clear the marks of written backups");
        }
    }
}

impl CalibreLibrary {
    /// Open the Calibre library stored in `root`.
    ///
    /// Opening never modifies the library. A library whose schema is newer than
    /// [`NEWEST_KNOWN_SCHEMA`] is opened read-only even if `mode` asks for read-write; check
    /// [`Self::mode`].
    ///
    /// # Arguments
    ///
    /// * `root` - The library folder, the one that contains `metadata.db`.
    /// * `mode` - Whether changes will be made.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::NotALibrary`] if `root` holds no Calibre database, and
    /// [`LibraryError::Database`] if SQLite cannot open or read it.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use loreforge_core::library::calibre::{CalibreLibrary, OpenMode};
    ///
    /// let library = CalibreLibrary::open("C:/Books/Calibre Library", OpenMode::ReadOnly)?;
    /// println!("{} books", library.books()?.len());
    /// # Ok::<(), loreforge_core::library::calibre::LibraryError>(())
    /// ```
    pub fn open(root: impl AsRef<Path>, mode: OpenMode) -> Result<Self, LibraryError> {
        let root = root.as_ref();
        let database = root.join(DATABASE_FILE);
        if !database.is_file() {
            return Err(LibraryError::NotALibrary { path: database });
        }
        // `|` combines bit flags. Without SQLITE_OPEN_CREATE a missing file is an error.
        let flags = match mode {
            OpenMode::ReadWrite => OpenFlags::SQLITE_OPEN_READ_WRITE,
            OpenMode::ReadOnly => OpenFlags::SQLITE_OPEN_READ_ONLY,
        } | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(&database, flags)?;
        Self::from_connection(conn, root.to_path_buf(), Arc::new(OsFiles), mode)
    }

    /// Wrap an already open connection. Used by [`Self::open`] and by tests on in-memory databases.
    fn from_connection(
        conn: Connection,
        root: PathBuf,
        files: Arc<dyn LibraryFiles>,
        requested: OpenMode,
    ) -> Result<Self, LibraryError> {
        conn.busy_timeout(BUSY_TIMEOUT)?;
        register_sql_functions(&conn)?;

        let has_books: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'books')",
            [],
            |row| row.get(0),
        )?;
        if !has_books {
            return Err(LibraryError::NotALibrary { path: root });
        }

        let schema_version: i32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        let mode = if schema_version > NEWEST_KNOWN_SCHEMA {
            tracing::warn!(
                schema_version,
                newest_known = NEWEST_KNOWN_SCHEMA,
                "library was written by a newer Calibre; opening read-only"
            );
            OpenMode::ReadOnly
        } else {
            requested
        };

        Ok(Self {
            root,
            conn,
            files,
            sidecar: None,
            data_dir: None,
            mode,
            schema_version,
            backups: BackupWriter::default(),
        })
    }

    /// The library folder.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where `book`'s file in `format` is stored, or `None` if the book has no file in that
    /// format.
    ///
    /// # Arguments
    ///
    /// * `book` - A book loaded from this library.
    /// * `format` - A format name in any case, e.g. "EPUB" or "epub".
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::path::Path;
    ///
    /// use loreforge_core::library::calibre::{CalibreLibrary, OpenMode};
    ///
    /// let library = CalibreLibrary::open(Path::new("Calibre Library"), OpenMode::ReadOnly)?;
    /// for book in library.books()? {
    ///     if let Some(path) = library.file_path(&book, "epub") {
    ///         println!("{}", path.display());
    ///     }
    /// }
    /// # Ok::<(), loreforge_core::library::calibre::LibraryError>(())
    /// ```
    #[must_use]
    pub fn file_path(&self, book: &crate::library::model::Book, format: &str) -> Option<PathBuf> {
        let file = book
            .files
            .iter()
            .find(|file| file.format.eq_ignore_ascii_case(format))?;
        // Calibre names files by the lower-case format: `Title - Author.epub`.
        let name = format!("{}.{}", file.file_stem, file.format.to_ascii_lowercase());
        Some(self.root.join(&book.path).join(name))
    }

    /// The mode the library is actually open in (see [`Self::open`]).
    #[must_use]
    pub const fn mode(&self) -> OpenMode {
        self.mode
    }

    /// The database schema version (`PRAGMA user_version`).
    #[must_use]
    pub const fn schema_version(&self) -> i32 {
        self.schema_version
    }

    /// Fail with [`LibraryError::ReadOnly`] unless changes are allowed.
    const fn ensure_writable(&self) -> Result<(), LibraryError> {
        match self.mode {
            OpenMode::ReadWrite => Ok(()),
            OpenMode::ReadOnly => Err(LibraryError::ReadOnly),
        }
    }
}

/// Register the custom SQL functions that Calibre's triggers call.
fn register_sql_functions(conn: &Connection) -> rusqlite::Result<()> {
    let deterministic = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    conn.create_scalar_function("title_sort", 1, deterministic, |context| {
        let title: Option<String> = context.get(0)?;
        Ok(title.map(|title| title_sort(&title).into_owned()))
    })?;
    conn.create_scalar_function("uuid4", 0, FunctionFlags::SQLITE_UTF8, |_context| {
        Ok(uuid::Uuid::new_v4().to_string())
    })
}

/// Calibre stores a comma inside an author name as `|`, because it uses commas to separate
/// names in its interface. Convert a display name to the stored form.
fn author_name_to_db(name: &str) -> Cow<'_, str> {
    if name.contains(',') {
        Cow::Owned(name.replace(',', "|"))
    } else {
        Cow::Borrowed(name)
    }
}

/// Convert a stored author name back to its display form (see [`author_name_to_db`]).
fn author_name_from_db(name: String) -> String {
    if name.contains('|') {
        name.replace('|', ",")
    } else {
        name
    }
}

/// Parse a timestamp as Calibre stores it, e.g. `2026-12-18 01:01:11.616909+00:00`.
///
/// Returns `None` for unparseable text and for Calibre's "undefined date" placeholder (year 101).
fn parse_timestamp(text: &str) -> Option<Timestamp> {
    let timestamp: Timestamp = text.parse().ok()?;
    let year = timestamp.to_zoned_datetime(jiff::tz::TimeZone::UTC).year();
    (year > UNDEFINED_DATE_YEAR).then_some(timestamp)
}

/// Format a timestamp the way Calibre stores it: UTC with a `+00:00` offset, and microseconds
/// only when they are not zero (as Python's `isoformat` does).
fn format_timestamp(timestamp: Timestamp) -> String {
    let format = if timestamp.subsec_nanosecond() / 1_000 == 0 {
        "%Y-%m-%d %H:%M:%S+00:00"
    } else {
        "%Y-%m-%d %H:%M:%S.%6f+00:00"
    };
    timestamp.strftime(format).to_string()
}

#[cfg(test)]
pub(crate) mod test_support {
    pub use super::files::memory::MemoryFiles;
    use super::*;

    /// Core tables and triggers of a real Calibre 9.20 library.
    pub const CALIBRE_SCHEMA: &str =
        include_str!("../../../tests/fixtures/calibre_core_schema.sql");

    /// `library`, opened read-only from now on.
    pub fn read_only(mut library: CalibreLibrary) -> CalibreLibrary {
        library.mode = OpenMode::ReadOnly;
        library
    }

    /// An empty in-memory library with Calibre's schema.
    pub fn empty_library() -> CalibreLibrary {
        empty_library_with_files().0
    }

    /// An empty in-memory library plus the in-memory file system it uses.
    pub fn empty_library_with_files() -> (CalibreLibrary, Arc<MemoryFiles>) {
        let conn = Connection::open_in_memory().expect("in-memory database opens");
        conn.execute_batch(CALIBRE_SCHEMA)
            .expect("fixture schema is valid SQL");
        let files = Arc::new(MemoryFiles::default());
        let library = CalibreLibrary::from_connection(
            conn,
            PathBuf::from("library"),
            files.clone(),
            OpenMode::ReadWrite,
        )
        .expect("fixture schema is a library");
        (library, files)
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{CALIBRE_SCHEMA, empty_library};
    use super::*;

    #[test]
    fn file_paths_follow_calibres_names() -> Result<(), LibraryError> {
        let library = empty_library();
        library.conn.execute_batch(
            "INSERT INTO books(id, title, path) VALUES (1, 'Dune', 'Frank Herbert/Dune (1)');
             INSERT INTO data(book, format, uncompressed_size, name)
                 VALUES (1, 'EPUB', 10, 'Dune - Frank Herbert');",
        )?;
        let book = library.book(BookId::new(1))?;

        assert_eq!(
            library.file_path(&book, "epub"),
            Some(
                library
                    .root()
                    .join("Frank Herbert/Dune (1)")
                    .join("Dune - Frank Herbert.epub")
            )
        );
        assert_eq!(library.file_path(&book, "PDF"), None);
        Ok(())
    }

    #[test]
    fn missing_database_is_not_a_library() {
        let folder = tempfile::tempdir().expect("temp dir");

        let result = CalibreLibrary::open(folder.path(), OpenMode::ReadOnly);

        assert!(matches!(result, Err(LibraryError::NotALibrary { .. })));
    }

    #[test]
    fn database_without_books_table_is_not_a_library() -> Result<(), LibraryError> {
        let conn = Connection::open_in_memory()?;

        let result = CalibreLibrary::from_connection(
            conn,
            PathBuf::new(),
            Arc::new(OsFiles),
            OpenMode::ReadWrite,
        );

        assert!(matches!(result, Err(LibraryError::NotALibrary { .. })));
        Ok(())
    }

    #[test]
    fn known_schema_opens_as_requested() {
        let library = empty_library();

        assert_eq!(library.mode(), OpenMode::ReadWrite);
        assert_eq!(library.schema_version(), NEWEST_KNOWN_SCHEMA);
    }

    #[test]
    fn newer_schema_falls_back_to_read_only() -> Result<(), LibraryError> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(CALIBRE_SCHEMA)?;
        conn.execute_batch(&format!(
            "PRAGMA user_version = {};",
            NEWEST_KNOWN_SCHEMA + 1
        ))?;

        let library = CalibreLibrary::from_connection(
            conn,
            PathBuf::new(),
            Arc::new(OsFiles),
            OpenMode::ReadWrite,
        )?;

        assert_eq!(library.mode(), OpenMode::ReadOnly);
        Ok(())
    }

    #[test]
    fn insert_trigger_uses_registered_functions() -> Result<(), LibraryError> {
        let library = empty_library();

        library
            .conn
            .execute("INSERT INTO books(title) VALUES ('The Hobbit')", [])?;
        let (sort, uuid): (String, String) =
            library
                .conn
                .query_row("SELECT sort, uuid FROM books", [], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?;

        assert_eq!(sort, "Hobbit, The");
        assert!(uuid::Uuid::parse_str(&uuid).is_ok(), "{uuid}");
        Ok(())
    }

    #[test]
    fn author_commas_are_stored_as_pipes() {
        assert_eq!(author_name_to_db("Smith, John"), "Smith| John");
        assert_eq!(author_name_from_db("Smith| John".to_owned()), "Smith, John");
        assert!(matches!(author_name_to_db("John Smith"), Cow::Borrowed(_)));
    }

    #[test]
    fn timestamps_round_trip_in_calibre_format() {
        let text = "2026-12-18 01:01:11.616909+00:00";

        let parsed = parse_timestamp(text).expect("valid timestamp");

        assert_eq!(format_timestamp(parsed), text);
    }

    #[test]
    fn whole_second_timestamps_have_no_fraction() {
        let text = "1965-08-02 00:00:00+00:00";

        let parsed = parse_timestamp(text).expect("valid timestamp");

        assert_eq!(format_timestamp(parsed), text);
    }

    #[test]
    fn undefined_date_placeholder_is_none() {
        assert_eq!(parse_timestamp(UNDEFINED_DATE_TEXT), None);
        assert_eq!(parse_timestamp("not a date"), None);
    }
}
