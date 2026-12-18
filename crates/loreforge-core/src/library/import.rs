//! Finding books to add: scanning folders and guessing metadata from file names.
//!
//! Reading metadata from inside files (EPUB, PDF and so on) arrives with the format readers;
//! until then a book's title and authors come from its file name, as Calibre does when a file
//! carries no metadata.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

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
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewBook {
    /// Title; blank becomes "Unknown".
    pub title: String,
    /// Authors in display order; none becomes "Unknown".
    pub authors: Vec<String>,
    /// The book's files, one per format. When two files share a format, the first is used.
    pub files: Vec<PathBuf>,
}

impl NewBook {
    /// A book made of `files`, with title and authors guessed from the first file's name (see
    /// [`guess_from_file_name`]).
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
        let stem = files
            .first()
            .and_then(|file| file.file_stem())
            .map_or_else(Default::default, |stem| stem.to_string_lossy());
        let (title, authors) = guess_from_file_name(&stem);
        Self {
            title,
            authors,
            files,
        }
    }
}

/// Guess title and authors from a file name without its extension, using Calibre's default
/// pattern `Title - Author`.
///
/// Underscores count as spaces. The split is at the last `" - "`, so titles may contain the
/// separator; several authors are separated by `&`. A name without the separator is all title.
///
/// # Arguments
///
/// * `stem` - The file name without extension, e.g. `"Dune - Frank Herbert"`.
///
/// # Returns
///
/// The title and the authors (empty when the name names none).
#[must_use]
pub fn guess_from_file_name(stem: &str) -> (String, Vec<String>) {
    let name = stem.replace('_', " ");
    if let Some((title, authors)) = name.rsplit_once(" - ") {
        let title = title.trim();
        let authors: Vec<String> = authors
            .split('&')
            .map(str::trim)
            .filter(|author| !author.is_empty())
            .map(str::to_owned)
            .collect();
        if !title.is_empty() && !authors.is_empty() {
            return (title.to_owned(), authors);
        }
    }
    (name.trim().to_owned(), Vec::new())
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
///
/// # Returns
///
/// The books found, ordered by path.
///
/// # Errors
///
/// Returns the I/O error if a folder cannot be listed.
pub fn scan_folder(folder: &Path, recursive: bool) -> io::Result<Vec<NewBook>> {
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
    Ok(group_files(files))
}

/// Group files into books: files with a [`BOOK_EXTENSIONS`] extension and the same name (in any
/// case) in the same folder become one book with several formats; other files are ignored.
///
/// # Arguments
///
/// * `files` - Paths of files, in any order.
///
/// # Returns
///
/// The books, ordered by folder and name, each with its files sorted.
///
/// # Examples
///
/// ```
/// use loreforge_core::library::import::group_files;
///
/// let books = group_files(["in/Dune.epub".into(), "in/dune.PDF".into(), "in/notes.tmp".into()]);
/// assert_eq!(books.len(), 1);
/// assert_eq!(books[0].files.len(), 2);
/// ```
pub fn group_files(files: impl IntoIterator<Item = PathBuf>) -> Vec<NewBook> {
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
            NewBook::from_files(files)
        })
        .collect()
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
            ("Plain Name", "Plain Name", vec![]),
            (" - Nobody", "- Nobody", vec![]),
        ];
        for (stem, title, authors) in cases {
            let (parsed_title, parsed_authors) = guess_from_file_name(stem);
            assert_eq!(parsed_title, title, "{stem}");
            assert_eq!(parsed_authors, authors, "{stem}");
        }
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

        let shallow = scan_folder(folder.path(), false)?;
        let deep = scan_folder(folder.path(), true)?;

        assert_eq!(shallow.len(), 1);
        assert_eq!(shallow[0].title, "Dune");
        assert_eq!(shallow[0].files.len(), 2);
        assert_eq!(deep.len(), 2);
        assert_eq!(deep[1].title, "Emma");
        Ok(())
    }
}
