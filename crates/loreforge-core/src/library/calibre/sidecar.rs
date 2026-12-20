//! LoreForge's own data for a library, kept in a separate `loreforge.db`.
//!
//! The file lives in LoreForge's per-user data folder, not in the library folder, because
//! Calibre's Check Library reports any unknown file there as a problem and offers to delete it.
//! It sits at `<data folder>/libraries/<library uuid>/loreforge.db`, where the data folder is
//! `%LOCALAPPDATA%\LoreForge` on Windows and `~/.local/share/LoreForge` on Linux, and the uuid
//! is the one Calibre stores in the library's `library_id` table. Calibre's database stays
//! exactly as Calibre expects, and deleting `loreforge.db` safely resets everything
//! LoreForge-only.
//!
//! The file is created on first use and upgraded with numbered migrations tracked in
//! `PRAGMA user_version`.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};

use super::files::{ContentHash, FileStamp};
use super::{CalibreLibrary, LibraryError};
use crate::library::ids::BookId;

/// File name of the sidecar database.
pub const SIDECAR_FILE: &str = "loreforge.db";

/// Name of LoreForge's folder inside the platform's per-user data folder.
const APP_FOLDER: &str = "LoreForge";

/// Schema changes in order; migration `n` (counting from 1) moves `user_version` from `n - 1`
/// to `n`. Never edit a released migration: append a new one.
const MIGRATIONS: &[&str] = &[
    // 1: content hashes of book files, for duplicate detection. A row is valid only while the
    // file still has the recorded size and modification time.
    "CREATE TABLE file_hashes (
         book        INTEGER NOT NULL,
         format      TEXT    NOT NULL COLLATE NOCASE,
         size        INTEGER NOT NULL,
         modified_ns INTEGER NOT NULL,
         hash        BLOB    NOT NULL,
         PRIMARY KEY (book, format)
     ) WITHOUT ROWID;",
    // 2: the reader's bookmarks, for each format of a book: a section (a chapter of an EPUB, a
    // page of a PDF) and a place in it, as the reader's anchors write it.
    "CREATE TABLE bookmarks (
         id      INTEGER PRIMARY KEY,
         book    INTEGER NOT NULL,
         format  TEXT    NOT NULL COLLATE NOCASE,
         section INTEGER NOT NULL,
         anchor  TEXT    NOT NULL,
         title   TEXT    NOT NULL
     );
     CREATE INDEX bookmarks_by_book ON bookmarks(book, format);",
    // 3: the reader's highlights, for each format of a book: a range of a section's text
    // between two places, the text itself, its colour and the reader's note on it.
    "CREATE TABLE highlights (
         id      INTEGER PRIMARY KEY,
         book    INTEGER NOT NULL,
         format  TEXT    NOT NULL COLLATE NOCASE,
         section INTEGER NOT NULL,
         start   TEXT    NOT NULL,
         end     TEXT    NOT NULL,
         text    TEXT    NOT NULL,
         colour  TEXT    NOT NULL,
         note    TEXT    NOT NULL DEFAULT ''
     );
     CREATE INDEX highlights_by_book ON highlights(book, format);",
    // 4: where the reader left each format of a book, how far through it that is (0 to 1) and
    // when it was saved (Unix milliseconds), so the latest across formats is the book's.
    "CREATE TABLE reading_positions (
         book     INTEGER NOT NULL,
         format   TEXT    NOT NULL COLLATE NOCASE,
         section  INTEGER NOT NULL,
         anchor   TEXT    NOT NULL,
         progress REAL    NOT NULL,
         updated  INTEGER NOT NULL,
         PRIMARY KEY (book, format)
     ) WITHOUT ROWID;",
];

/// The open sidecar database.
#[derive(Debug)]
pub(crate) struct Sidecar {
    /// The connection; other modules of the library keep their own tables' queries.
    pub(super) conn: Connection,
}

impl Sidecar {
    /// Open (creating if needed) the sidecar at `path`, or an in-memory one for `None`, and bring
    /// its schema up to date.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::SidecarTooNew`] if a newer LoreForge wrote the file, and
    /// [`LibraryError::Database`] if SQLite fails.
    pub(crate) fn open(path: Option<&Path>) -> Result<Self, LibraryError> {
        let mut conn = match path {
            Some(path) => Connection::open(path)?,
            None => Connection::open_in_memory()?,
        };
        conn.busy_timeout(super::BUSY_TIMEOUT)?;
        migrate(&mut conn)?;
        Ok(Self { conn })
    }

    /// The cached hash of a book file, if one was recorded for exactly this size and
    /// modification time.
    pub(crate) fn cached_hash(
        &self,
        book: BookId,
        format: &str,
        stamp: FileStamp,
    ) -> Result<Option<ContentHash>, LibraryError> {
        let hash: Option<Vec<u8>> = self
            .conn
            .prepare_cached(
                "SELECT hash FROM file_hashes \
                 WHERE book = ?1 AND format = ?2 AND size = ?3 AND modified_ns = ?4",
            )?
            .query_row(
                params![book, format, size_to_sql(stamp.size), stamp.modified_ns],
                |row| row.get(0),
            )
            .optional()?;
        // A blob of the wrong length is corrupt; treat it as missing so it gets recomputed.
        Ok(hash.and_then(|bytes| ContentHash::try_from(bytes).ok()))
    }

    /// Record the hash of a book file, replacing any earlier one.
    pub(crate) fn store_hash(
        &self,
        book: BookId,
        format: &str,
        stamp: FileStamp,
        hash: &ContentHash,
    ) -> Result<(), LibraryError> {
        self.conn
            .prepare_cached(
                "INSERT OR REPLACE INTO file_hashes(book, format, size, modified_ns, hash) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?
            .execute(params![
                book,
                format,
                size_to_sql(stamp.size),
                stamp.modified_ns,
                &hash[..]
            ])?;
        Ok(())
    }
}

impl CalibreLibrary {
    /// Keep LoreForge's own data for this library under `data_dir` instead of the per-user data
    /// folder, e.g. for a portable install or for tests.
    ///
    /// # Arguments
    ///
    /// * `data_dir` - The folder that takes the place of the LoreForge data folder.
    ///
    /// # Returns
    ///
    /// The library, for chaining after [`CalibreLibrary::open`].
    #[must_use]
    pub fn with_data_dir(mut self, data_dir: impl Into<PathBuf>) -> Self {
        self.data_dir = Some(data_dir.into());
        self.sidecar = None;
        self
    }

    /// Where this library's `loreforge.db` lives (see the module documentation).
    ///
    /// # Returns
    ///
    /// `None` when there is nowhere to keep it: an in-memory library, a library without a
    /// `library_id` row, or a system without a per-user data folder.
    ///
    /// # Errors
    ///
    /// Returns [`LibraryError::Database`] if the library id cannot be read.
    pub fn sidecar_path(&self) -> Result<Option<PathBuf>, LibraryError> {
        if self.conn.path().is_none_or(str::is_empty) {
            return Ok(None);
        }
        let library_uuid: Option<String> = self
            .conn
            .query_row("SELECT uuid FROM library_id LIMIT 1", [], |row| row.get(0))
            .optional()?;
        // Only a well-formed uuid becomes a folder name, so the path cannot escape the folder.
        let Some(library_uuid) = library_uuid.and_then(|text| uuid::Uuid::parse_str(&text).ok())
        else {
            return Ok(None);
        };
        let data_dir = self
            .data_dir
            .clone()
            .or_else(|| dirs::data_local_dir().map(|folder| folder.join(APP_FOLDER)));
        Ok(data_dir.map(|folder| {
            folder
                .join("libraries")
                .join(library_uuid.hyphenated().to_string())
                .join(SIDECAR_FILE)
        }))
    }

    /// The sidecar database, opened on first use. Without a place to keep it (see
    /// [`Self::sidecar_path`]) an in-memory one is used, so caching still works for the session.
    pub(super) fn sidecar(&mut self) -> Result<&Sidecar, LibraryError> {
        let sidecar = match self.sidecar.take() {
            Some(open) => open,
            None => self.open_sidecar()?,
        };
        // `Option::insert` stores the value and returns a reference to it.
        Ok(self.sidecar.insert(sidecar))
    }

    /// A new connection to the sidecar database, creating its folder and the file if needed;
    /// an in-memory one when there is nowhere to keep it (see [`Self::sidecar_path`]).
    pub(super) fn open_sidecar(&self) -> Result<Sidecar, LibraryError> {
        let path = self.sidecar_path()?;
        if let Some(folder) = path.as_deref().and_then(Path::parent) {
            std::fs::create_dir_all(folder)?;
        }
        Sidecar::open(path.as_deref())
    }
}

/// Apply every migration the database has not seen yet, each in its own transaction.
fn migrate(conn: &mut Connection) -> Result<(), LibraryError> {
    let version: i32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let known = i32::try_from(MIGRATIONS.len()).unwrap_or(i32::MAX);
    if version > known {
        return Err(LibraryError::SidecarTooNew { version });
    }
    let applied = usize::try_from(version).unwrap_or_default();
    for (number, migration) in MIGRATIONS.iter().enumerate().skip(applied) {
        let transaction = conn.transaction()?;
        transaction.execute_batch(migration)?;
        // PRAGMA values cannot be bound as parameters; `number` is our own integer.
        transaction.execute_batch(&format!("PRAGMA user_version = {}", number + 1))?;
        transaction.commit()?;
    }
    Ok(())
}

/// SQLite integers are signed 64-bit; file sizes never come near the limit.
fn size_to_sql(size: u64) -> i64 {
    i64::try_from(size).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAMP: FileStamp = FileStamp {
        size: 4,
        modified_ns: 1_000,
    };

    #[test]
    fn new_sidecar_is_fully_migrated() -> Result<(), LibraryError> {
        let sidecar = Sidecar::open(None)?;

        let version: i64 = sidecar
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))?;

        assert_eq!(usize::try_from(version).ok(), Some(MIGRATIONS.len()));
        Ok(())
    }

    #[test]
    fn reopening_keeps_data_and_newer_files_are_refused() -> Result<(), LibraryError> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join(SIDECAR_FILE);
        let hash = [7; blake3::OUT_LEN];
        Sidecar::open(Some(&path))?.store_hash(BookId::new(1), "EPUB", STAMP, &hash)?;

        let reopened = Sidecar::open(Some(&path))?;
        assert_eq!(
            reopened.cached_hash(BookId::new(1), "epub", STAMP)?,
            Some(hash)
        );
        reopened.conn.execute_batch("PRAGMA user_version = 99")?;
        drop(reopened);

        assert!(matches!(
            Sidecar::open(Some(&path)),
            Err(LibraryError::SidecarTooNew { version: 99 })
        ));
        Ok(())
    }

    #[test]
    fn sidecar_lives_in_data_folder_keyed_by_library_uuid() -> Result<(), LibraryError> {
        let library_folder = tempfile::tempdir()?;
        let data_folder = tempfile::tempdir()?;
        let uuid = "6d7fe6e3-ed52-4ca4-bfef-8942f46aacd0";
        let conn = Connection::open(library_folder.path().join(super::super::DATABASE_FILE))?;
        conn.execute_batch(super::super::test_support::CALIBRE_SCHEMA)?;
        conn.execute("INSERT INTO library_id(uuid) VALUES (?1)", [uuid])?;
        drop(conn);

        let mut library =
            CalibreLibrary::open(library_folder.path(), super::super::OpenMode::ReadWrite)?
                .with_data_dir(data_folder.path());
        library.sidecar()?;

        let expected = data_folder
            .path()
            .join("libraries")
            .join(uuid)
            .join(SIDECAR_FILE);
        assert_eq!(library.sidecar_path()?, Some(expected.clone()));
        assert!(expected.is_file(), "created on first use");
        assert_eq!(
            std::fs::read_dir(library_folder.path())?.count(),
            1,
            "nothing but metadata.db in the library folder"
        );
        Ok(())
    }

    #[test]
    fn in_memory_library_has_no_sidecar_path() -> Result<(), LibraryError> {
        let library = super::super::test_support::empty_library();

        assert_eq!(library.sidecar_path()?, None);
        Ok(())
    }

    #[test]
    fn changed_file_invalidates_cached_hash() -> Result<(), LibraryError> {
        let sidecar = Sidecar::open(None)?;
        sidecar.store_hash(BookId::new(1), "EPUB", STAMP, &[1; blake3::OUT_LEN])?;

        let touched = FileStamp {
            modified_ns: 2_000,
            ..STAMP
        };

        assert_eq!(sidecar.cached_hash(BookId::new(1), "EPUB", touched)?, None);
        Ok(())
    }
}
