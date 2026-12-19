//! Finding books to add: scanning folders and reading metadata from file names.
//!
//! A book's metadata comes from its file name through a [`FileNamePattern`], a regular
//! expression with named groups, as Calibre reads file names (its "Read metadata from file
//! name" pattern). `loreforge_formats::import` adds the metadata stored inside the files.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use regex::{Captures, Regex};

use crate::dates::parse_only_date;
use crate::library::model::Rating;
use crate::text::{collapse, split_authors};

/// Calibre's default file name pattern: everything before the last `" - "` is the title, and
/// what follows (up to an underscore) the authors.
pub const DEFAULT_FILE_NAME_PATTERN: &str = r"(?P<title>.+) - (?P<author>[^_]+)";

/// The default pattern, compiled once on first use.
static DEFAULT_PATTERN: LazyLock<FileNamePattern> = LazyLock::new(FileNamePattern::default);

/// What Calibre tries when a name does not match the pattern: `Title - Author`, the authors
/// after the last `" - "`.
static FALLBACK_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?P<title>.+) - (?P<author>[^-]+)$").expect("the fallback pattern is valid")
});

/// File extensions (lower case) picked up when scanning a folder: Calibre's e-book formats plus
/// single-file audiobooks. Multi-part audiobooks (a folder of MP3s) arrive with audiobook
/// support, so loose audio files are not picked up yet.
pub const BOOK_EXTENSIONS: &[&str] = &[
    "azw", "azw1", "azw3", "azw4", "cb7", "cbc", "cbr", "cbz", "chm", "djv", "djvu", "doc", "docx",
    "epub", "fb2", "fbz", "htm", "html", "htmlz", "kepub", "kfx", "lit", "lrf", "m4b", "markdown",
    "md", "mobi", "odt", "oxps", "pdb", "pdf", "pml", "pmlz", "pobi", "prc", "rb", "rtf", "snb",
    "tcr", "textile", "txt", "txtz", "xhtml", "xps",
];

/// A book waiting to be added to a library.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NewBook {
    /// Title; blank becomes "Unknown".
    pub title: String,
    /// Sort form of the title; `None` derives it from the title.
    pub title_sort: Option<String>,
    /// Authors in display order; none becomes "Unknown".
    pub authors: Vec<String>,
    /// Combined author sort, e.g. "Herbert, Frank"; `None` derives it from the authors.
    pub author_sort: Option<String>,
    /// Tags, in order.
    pub tags: Vec<String>,
    /// ISO 639 language codes, primary first.
    pub languages: Vec<String>,
    /// Star rating.
    pub rating: Option<Rating>,
    /// Series name.
    pub series: Option<String>,
    /// Position in the series; 1 when not given.
    pub series_index: Option<f64>,
    /// Publisher name.
    pub publisher: Option<String>,
    /// Publication date.
    pub published: Option<Timestamp>,
    /// External identifiers by scheme, e.g. `"isbn" -> "9780441013593"`. An ISBN read from a
    /// file name is stored as given, as Calibre stores it.
    pub identifiers: BTreeMap<String, String>,
    /// Description, usually HTML.
    pub comments: Option<String>,
    /// The cover, as JPEG bytes.
    pub cover: Option<Vec<u8>>,
    /// The book's files, one per format. When two files share a format, the first is used.
    pub files: Vec<PathBuf>,
}

impl NewBook {
    /// A book made of `files`, with metadata read from the first file's name by Calibre's
    /// default pattern (see [`DEFAULT_FILE_NAME_PATTERN`]).
    ///
    /// # Arguments
    ///
    /// * `files` - The book's files, at least one, e.g. its EPUB and PDF.
    ///
    /// # Examples
    ///
    /// ```
    /// use loreforge_core::library::import::NewBook;
    ///
    /// let book = NewBook::from_files(vec!["Dune - Frank Herbert.epub".into()]);
    /// assert_eq!(book.title, "Dune");
    /// assert_eq!(book.authors, ["Frank Herbert"]);
    /// ```
    #[must_use]
    pub fn from_files(files: Vec<PathBuf>) -> Self {
        Self::from_files_with(files, &DEFAULT_PATTERN)
    }

    /// A book made of `files`, with metadata read from the first file's name by `pattern`.
    ///
    /// # Arguments
    ///
    /// * `files` - The book's files, at least one.
    /// * `pattern` - How to read the file name.
    #[must_use]
    pub fn from_files_with(files: Vec<PathBuf>, pattern: &FileNamePattern) -> Self {
        let book = files
            .first()
            .and_then(|file| file.file_stem())
            .map_or_else(NewBook::default, |stem| {
                pattern.read(&stem.to_string_lossy())
            });
        Self { files, ..book }
    }
}

/// A regular expression that reads metadata from file names, as Calibre's file name pattern
/// does.
///
/// Named groups pick out the fields: `title`, `author` (several names split as Calibre splits
/// author lists: on `&`, "and" and "with"), `series`, `series_index`, `isbn`, `publisher`,
/// `published` and `comments`. Other groups are ignored. Underscores in the name count as
/// spaces, and the pattern may match anywhere in the name. A name it does not match is read as
/// `Title - Author`, as Calibre does when adding books, and failing that is all title. The syntax is Rust's `regex` crate, which accepts Calibre's `(?P<name>...)` groups;
/// look-around and back-references are not supported.
#[derive(Debug, Clone)]
pub struct FileNamePattern {
    regex: Regex,
    swap_author_names: bool,
}

impl Default for FileNamePattern {
    /// Calibre's default pattern ([`DEFAULT_FILE_NAME_PATTERN`]), names as written.
    fn default() -> Self {
        Self {
            regex: Regex::new(DEFAULT_FILE_NAME_PATTERN).expect("the default pattern is valid"),
            swap_author_names: false,
        }
    }
}

impl PartialEq for FileNamePattern {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str() && self.swap_author_names == other.swap_author_names
    }
}

impl FileNamePattern {
    /// Compile a pattern.
    ///
    /// # Arguments
    ///
    /// * `pattern` - A regular expression with named groups, e.g.
    ///   `(?P<author>.+) - (?P<title>.+)`.
    ///
    /// # Errors
    ///
    /// Returns [`PatternError`] if `pattern` is not a valid regular expression.
    ///
    /// # Examples
    ///
    /// ```
    /// use loreforge_core::library::import::FileNamePattern;
    ///
    /// let pattern = FileNamePattern::new(r"(?P<series>.+) (?P<series_index>\d+) - (?P<title>.+)")?;
    /// let book = pattern.read("Dune 2 - Dune Messiah");
    /// assert_eq!(book.series.as_deref(), Some("Dune"));
    /// assert_eq!(book.series_index, Some(2.0));
    /// assert_eq!(book.title, "Dune Messiah");
    /// # Ok::<(), loreforge_core::library::import::PatternError>(())
    /// ```
    pub fn new(pattern: &str) -> Result<Self, PatternError> {
        Ok(Self {
            regex: Regex::new(pattern)?,
            swap_author_names: false,
        })
    }

    /// Read author names written surname first ("Herbert Frank", "Doe, John") and put them
    /// the usual way round, as Calibre's "Swap the firstname and lastname of the author" does:
    /// the part after the first comma, or else after the first space, moves to the front.
    #[must_use]
    pub const fn swap_author_names(mut self, swap: bool) -> Self {
        self.swap_author_names = swap;
        self
    }

    /// The regular expression, as written.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.regex.as_str()
    }

    /// Read a file name (without extension).
    ///
    /// # Arguments
    ///
    /// * `stem` - The file name without extension, e.g. `"Dune - Frank Herbert"`.
    ///
    /// # Returns
    ///
    /// The metadata the name gives, with no files. The title falls back to the whole name.
    #[must_use]
    pub fn read(&self, stem: &str) -> NewBook {
        let today = TimeZone::UTC.to_datetime(Timestamp::now()).date();
        let name = stem.replace('_', " ");
        let mut book = NewBook::default();
        let found = self
            .regex
            .captures(&name)
            .or_else(|| FALLBACK_PATTERN.captures(&name));
        if let Some(caps) = found {
            let group = |group: &str| text_of(&caps, group);
            book.title = group("title").unwrap_or_default();
            book.authors = caps
                .name("author")
                .map_or_else(Vec::new, |author| split_authors(author.as_str()));
            if self.swap_author_names {
                book.authors = book.authors.iter().map(|author| swapped(author)).collect();
            }
            book.series = group("series");
            book.series_index = group("series_index")
                .and_then(|index| index.parse::<f64>().ok())
                .filter(|index| index.is_finite());
            if let Some(isbn) = group("isbn") {
                book.identifiers.insert("isbn".to_owned(), isbn);
            }
            book.publisher = group("publisher");
            book.published = group("published").and_then(|date| parse_only_date(&date, today));
            book.comments = group("comments");
        }
        if book.title.is_empty() {
            name.trim().clone_into(&mut book.title);
        }
        book
    }
}

/// Why a file name pattern was refused.
#[derive(Debug, thiserror::Error)]
#[error("invalid file name pattern: {0}")]
pub struct PatternError(#[from] regex::Error);

/// The trimmed text of a named group, or `None` if the group is absent, did not take part in
/// the match, or is blank.
fn text_of(caps: &Captures<'_>, group: &str) -> Option<String> {
    caps.name(group)
        .map(|found| found.as_str().trim())
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// An author name with its last part moved to the front: the text after the first comma, or
/// else after the first space ("Herbert Frank" -> "Frank Herbert", "Doe, John" -> "John Doe").
fn swapped(author: &str) -> String {
    let parts = author
        .split_once(',')
        .or_else(|| author.split_once(char::is_whitespace));
    parts.map_or_else(
        || author.to_owned(),
        |(first, rest)| collapse(&format!("{rest} {first}")),
    )
}

/// Find the books in a folder.
///
/// Files with a [`BOOK_EXTENSIONS`] extension and the same name in the same folder become one
/// book with several formats (`Dune.epub` and `Dune.pdf`); every other file is ignored.
///
/// # Arguments
///
/// * `folder` - The folder to scan.
/// * `recursive` - Whether to scan subfolders too.
/// * `pattern` - How to read metadata from file names.
///
/// # Returns
///
/// The books found, ordered by path.
///
/// # Errors
///
/// Returns the I/O error if a folder cannot be listed.
pub fn scan_folder(
    folder: &Path,
    recursive: bool,
    pattern: &FileNamePattern,
) -> io::Result<Vec<NewBook>> {
    Ok(group_files(list_files(folder, recursive)?, pattern))
}

/// Group files into books: files with a [`BOOK_EXTENSIONS`] extension and the same name (in any
/// case) in the same folder become one book with several formats; other files are ignored.
///
/// # Arguments
///
/// * `files` - Paths of files, in any order.
/// * `pattern` - How to read metadata from file names.
///
/// # Returns
///
/// The books, ordered by folder and name, each with its files sorted.
///
/// # Examples
///
/// ```
/// use loreforge_core::library::import::{FileNamePattern, group_files};
///
/// let files = ["in/Dune.epub".into(), "in/dune.PDF".into(), "in/notes.tmp".into()];
/// let books = group_files(files, &FileNamePattern::default());
/// assert_eq!(books.len(), 1);
/// assert_eq!(books[0].files.len(), 2);
/// ```
pub fn group_files(
    files: impl IntoIterator<Item = PathBuf>,
    pattern: &FileNamePattern,
) -> Vec<NewBook> {
    group_paths(files)
        .into_iter()
        .map(|files| NewBook::from_files_with(files, pattern))
        .collect()
}

/// Group files into books as [`group_files`] does, without reading their names.
///
/// # Arguments
///
/// * `files` - Paths of files, in any order.
///
/// # Returns
///
/// Each book's files, sorted; the books ordered by folder and name.
pub fn group_paths(files: impl IntoIterator<Item = PathBuf>) -> Vec<Vec<PathBuf>> {
    // Keyed by (folder, lower-case name); a BTreeMap keeps the result in a stable, sorted order.
    let mut groups: BTreeMap<(PathBuf, String), Vec<PathBuf>> = BTreeMap::new();
    for path in files.into_iter().filter(|path| is_book_file(path)) {
        let folder = path.parent().map_or_else(PathBuf::new, Path::to_path_buf);
        let stem = path
            .file_stem()
            .map_or_else(String::new, |stem| stem.to_string_lossy().to_lowercase());
        groups.entry((folder, stem)).or_default().push(path);
    }
    groups
        .into_values()
        .map(|mut files| {
            files.sort();
            files
        })
        .collect()
}

/// List the files in `folder` (and its subfolders if `recursive`), in no particular order.
///
/// # Errors
///
/// Returns the I/O error if a folder cannot be listed.
pub fn list_files(folder: &Path, recursive: bool) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut pending = vec![folder.to_path_buf()];
    while let Some(current) = pending.pop() {
        for entry in std::fs::read_dir(&current)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                if recursive {
                    pending.push(entry.path());
                }
            } else if kind.is_file() {
                files.push(entry.path());
            }
        }
    }
    Ok(files)
}

/// Whether `path` has one of the [`BOOK_EXTENSIONS`].
pub(crate) fn is_book_file(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            BOOK_EXTENSIONS
                .binary_search(&extension.to_ascii_lowercase().as_str())
                .is_ok()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_are_sorted_for_binary_search() {
        assert!(BOOK_EXTENSIONS.windows(2).all(|pair| pair[0] < pair[1]));
    }

    /// Title and authors the default pattern reads from `stem`.
    fn default_read(stem: &str) -> (String, Vec<String>) {
        let book = FileNamePattern::default().read(stem);
        (book.title, book.authors)
    }

    #[test]
    fn file_names_parse_like_calibre() {
        // Expected authors from `calibredb add` on files named this way.
        let cases = [
            ("My Book - Jane Doe", "My Book", vec!["Jane Doe"]),
            ("A - B - Carl Ek", "A - B", vec!["Carl Ek"]),
            ("Under_score - Al_Bo", "Under score", vec!["Al Bo"]),
            (
                "Good Omens - Terry Pratchett & Neil Gaiman",
                "Good Omens",
                vec!["Terry Pratchett", "Neil Gaiman"],
            ),
            (
                "x - Doe, John with Jane Roe",
                "x",
                vec!["Doe, John", "Jane Roe"],
            ),
            ("Dune - Herbert && Co", "Dune", vec!["Herbert", "Co"]),
            ("Plain Name", "Plain Name", vec![]),
            (" - Nobody", "- Nobody", vec![]),
        ];
        for (stem, title, authors) in cases {
            let (parsed_title, parsed_authors) = default_read(stem);
            assert_eq!(parsed_title, title, "{stem}");
            assert_eq!(parsed_authors, authors, "{stem}");
        }
    }

    #[test]
    fn every_calibre_group_is_read() -> Result<(), PatternError> {
        let pattern = FileNamePattern::new(concat!(
            r"(?P<series>.+?) (?P<series_index>[\d.]+) - (?P<title>.+) \[(?P<isbn>[^]]+)\] ",
            r"(?P<published>\S+) (?P<publisher>[^-]+) - (?P<author>.+?)(?: \{(?P<comments>.+)\})?$",
        ))?;

        let book = pattern.read("Saga 2.5 - Dune_Messiah [978-0441013593] 1969-10 Putnam - F H");

        assert_eq!(book.title, "Dune Messiah");
        assert_eq!(book.authors, ["F H"]);
        assert_eq!(book.series.as_deref(), Some("Saga"));
        assert_eq!(book.series_index, Some(2.5));
        assert_eq!(book.identifiers["isbn"], "978-0441013593");
        assert_eq!(book.publisher.as_deref(), Some("Putnam"));
        assert_eq!(
            book.published.map(|date| date.to_string()).as_deref(),
            Some("1969-10-15T00:00:00Z")
        );
        assert_eq!(book.comments, None, "a group that took no part is absent");
        Ok(())
    }

    #[test]
    fn bad_values_are_skipped_and_title_falls_back() -> Result<(), PatternError> {
        let pattern = FileNamePattern::new(
            r"(?P<series>\S+) (?P<series_index>\S+) (?P<published>\S+) - (?P<title>.*)",
        )?;

        let book = pattern.read("S abc nodate - ");

        assert_eq!(book.series.as_deref(), Some("S"));
        assert_eq!(book.series_index, None);
        assert_eq!(book.published, None);
        assert_eq!(book.title, "S abc nodate -");
        Ok(())
    }

    #[test]
    fn author_names_can_be_swapped() -> Result<(), PatternError> {
        // Calibre gives "Guin Ursula K. Le": only the first word moves.
        let pattern =
            FileNamePattern::new(r"(?P<author>.+) - (?P<title>.+)")?.swap_author_names(true);
        let authors = |stem| pattern.read(stem).authors;

        assert_eq!(authors("Herbert Frank - Dune"), ["Frank Herbert"]);
        assert_eq!(authors("Doe, John - Dune"), ["John Doe"]);
        assert_eq!(authors("Le Guin Ursula K. - X"), ["Guin Ursula K. Le"]);
        assert_eq!(authors("Plato - Republic"), ["Plato"]);
        Ok(())
    }

    #[test]
    fn invalid_patterns_are_refused() {
        assert!(FileNamePattern::new("(?P<title>").is_err());
    }

    #[test]
    fn scan_groups_formats_and_skips_other_files() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let nested = folder.path().join("nested");
        std::fs::create_dir(&nested)?;
        for name in [
            "Dune - Frank Herbert.epub",
            "Dune - Frank Herbert.PDF",
            "notes.jpg",
        ] {
            std::fs::write(folder.path().join(name), b"x")?;
        }
        std::fs::write(nested.join("Emma.m4b"), b"x")?;

        let pattern = FileNamePattern::default();
        let shallow = scan_folder(folder.path(), false, &pattern)?;
        let deep = scan_folder(folder.path(), true, &pattern)?;

        assert_eq!(shallow.len(), 1);
        assert_eq!(shallow[0].title, "Dune");
        assert_eq!(shallow[0].files.len(), 2);
        assert_eq!(deep.len(), 2);
        assert_eq!(deep[1].title, "Emma");
        Ok(())
    }
}
