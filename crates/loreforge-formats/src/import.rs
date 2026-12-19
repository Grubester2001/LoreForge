//! Reading the metadata of books about to be added: the metadata stored inside each file,
//! over what the file name gives, as Calibre reads books it adds.
//!
//! Every file of a book is read, in Calibre's order of format priority (an EPUB's metadata
//! wins over a PDF's, which wins over an FB2's, and formats without a priority come first).
//! Each file's metadata starts from what its name gives (see [`FileNamePattern`]) and the
//! fields the file holds replace those. A sibling `.opf` file with the same name that Calibre
//! wrote (one with a `calibre` identifier) stands for the whole book instead: its metadata and
//! the cover it names are taken as they are, and no later file is read. The files are then
//! combined the same way, field by field:
//!
//! * title (with its sort), authors (with their sort), series, publisher, date, rating,
//!   languages and description: a later value replaces an earlier one; "Unknown" titles and
//!   authors, and the `und` language, never replace anything;
//! * tags: added, and a tag already present in another case takes the later spelling;
//! * identifiers: added, a later value replacing an earlier one of the same scheme;
//! * cover: the larger picture wins.
//!
//! Plain text and FB2 books without a title take the whole file name (underscores kept) as
//! their title, as Calibre's readers do; other formats leave the title to the file name.

use std::path::{Path, PathBuf};

use loreforge_core::library::import::{FileNamePattern, NewBook, group_paths, list_files};
use rayon::prelude::*;

use crate::cover::Cover;
use crate::cover::opf::Lenient;
use crate::tree::{Element, parse_root};
use crate::{
    BookMetadata, FormatError, ReadContext, comic, docx, epub, extz, fb2, html, mobi, opf, pdf, txt,
};

/// The title and author Calibre uses for "not known".
const UNKNOWN: &str = "Unknown";

/// Formats in Calibre's order of metadata priority, lowest first; any other format ranks below
/// all of these.
const PRIORITIES: [&str; 20] = [
    "html", "htm", "xhtml", "xhtm", "rtf", "fb2", "pdf", "prc", "odt", "epub", "lit", "lrx", "lrf",
    "mobi", "azw", "azw3", "azw1", "rb", "imp", "snb",
];

/// What is known about a book while its files are read.
#[derive(Debug, Default)]
struct Known {
    metadata: BookMetadata,
    cover: Option<Cover>,
}

impl Known {
    /// The metadata a file name gives.
    fn from_name(book: NewBook) -> Self {
        let metadata = BookMetadata {
            title: Some(book.title).filter(|title| !title.is_empty()),
            authors: book.authors,
            series: book.series.map(|name| crate::Series {
                name,
                index: book.series_index.unwrap_or(1.0),
            }),
            publisher: book.publisher,
            published: book.published,
            identifiers: book.identifiers,
            comments: book.comments,
            ..BookMetadata::default()
        };
        Self {
            metadata,
            cover: None,
        }
    }

    /// Take what `other` knows over what is known, by Calibre's rules (see the module notes).
    fn update(&mut self, other: Self) {
        let mine = &mut self.metadata;
        let theirs = other.metadata;
        if let Some(title) = theirs
            .title
            .filter(|title| !title.is_empty() && title != UNKNOWN)
        {
            mine.title = Some(title);
            mine.title_sort = theirs.title_sort;
        }
        if theirs.authors.first().is_some_and(|first| first != UNKNOWN) {
            mine.authors = theirs.authors;
            mine.author_sort = theirs.author_sort;
        }
        for tag in theirs.tags {
            let lower = tag.to_lowercase();
            match mine
                .tags
                .iter_mut()
                .find(|known| known.to_lowercase() == lower)
            {
                Some(known) => *known = tag,
                None => mine.tags.push(tag),
            }
        }
        if theirs.series.is_some() {
            mine.series = theirs.series;
        }
        if theirs.publisher.is_some() {
            mine.publisher = theirs.publisher;
        }
        if theirs.published.is_some() {
            mine.published = theirs.published;
        }
        if theirs.rating.is_some() {
            mine.rating = theirs.rating;
        }
        if !theirs.languages.is_empty() && theirs.languages != ["und"] {
            mine.languages = theirs.languages;
        }
        mine.identifiers.extend(theirs.identifiers);
        if theirs
            .comments
            .as_deref()
            .is_some_and(|text| !text.is_empty())
        {
            mine.comments = theirs.comments;
        }
        let size = |cover: &Option<Cover>| cover.as_ref().map_or(0, |cover| cover.data().len());
        if size(&other.cover) > size(&self.cover) {
            self.cover = other.cover;
        }
    }

    /// The book to add, made of `files`.
    fn into_new_book(self, files: Vec<PathBuf>) -> NewBook {
        let metadata = self.metadata;
        let (series, series_index) = metadata.series.map_or((None, None), |series| {
            (Some(series.name), Some(series.index))
        });
        NewBook {
            title: metadata.title.unwrap_or_else(|| UNKNOWN.to_owned()),
            title_sort: metadata.title_sort,
            authors: metadata.authors,
            // Calibre counts an "Unknown" author sort as none.
            author_sort: metadata.author_sort.filter(|sort| sort != UNKNOWN),
            tags: metadata.tags,
            languages: metadata.languages,
            rating: metadata.rating,
            series,
            series_index,
            publisher: metadata.publisher,
            published: metadata.published,
            identifiers: metadata.identifiers,
            comments: metadata.comments,
            cover: self.cover.and_then(|cover| match cover.to_jpeg() {
                Ok(jpeg) => Some(jpeg),
                Err(error) => {
                    tracing::warn!(%error, "ignoring a cover that cannot be converted to JPEG");
                    None
                }
            }),
            files,
        }
    }
}

/// Read the book made of `files` as Calibre does when adding it.
///
/// # Arguments
///
/// * `files` - The book's files, one per format.
/// * `pattern` - How to read metadata from file names.
/// * `context` - The time zone and date that dates without one are read with.
///
/// # Returns
///
/// The book, ready for [`CalibreLibrary::add_books`]. A file that cannot be read contributes
/// only what its name gives, as in Calibre.
///
/// [`CalibreLibrary::add_books`]: loreforge_core::library::calibre::CalibreLibrary::add_books
///
/// # Examples
///
/// ```no_run
/// use loreforge_core::library::import::FileNamePattern;
/// use loreforge_formats::ReadContext;
/// use loreforge_formats::import::read_book;
///
/// let book = read_book(
///     vec!["Dune.epub".into(), "Dune.pdf".into()],
///     &FileNamePattern::default(),
///     &ReadContext::now(),
/// );
/// println!("{} by {:?}", book.title, book.authors);
/// ```
#[must_use]
pub fn read_book(files: Vec<PathBuf>, pattern: &FileNamePattern, context: &ReadContext) -> NewBook {
    let mut order: Vec<&PathBuf> = files.iter().collect();
    // A stable sort keeps the given order among formats of the same priority.
    order.sort_by_key(|path| priority(&extension(path)));
    let mut known = Known::default();
    for path in order {
        match calibre_opf(path, context) {
            Some(opf) => {
                known.update(opf);
                break;
            }
            None => known.update(read_file(path, pattern, context)),
        }
    }
    known.into_new_book(files)
}

/// Read many books as [`read_book`] does, in parallel.
///
/// # Arguments
///
/// * `books` - Each book's files, e.g. from [`group_paths`].
/// * `pattern` - How to read metadata from file names.
/// * `context` - The time zone and date that dates without one are read with.
///
/// # Returns
///
/// The books, in the order given.
#[must_use]
pub fn read_books(
    books: Vec<Vec<PathBuf>>,
    pattern: &FileNamePattern,
    context: &ReadContext,
) -> Vec<NewBook> {
    // `into_par_iter` spreads the books over every core (rayon) and keeps their order.
    books
        .into_par_iter()
        .map(|files| read_book(files, pattern, context))
        .collect()
}

/// Find the books in a folder and read them as [`read_book`] does.
///
/// # Arguments
///
/// * `folder` - The folder to scan.
/// * `recursive` - Whether to scan subfolders too.
/// * `pattern` - How to read metadata from file names.
/// * `context` - The time zone and date that dates without one are read with.
///
/// # Errors
///
/// Returns [`FormatError::Io`] if a folder cannot be listed.
pub fn scan_folder(
    folder: &Path,
    recursive: bool,
    pattern: &FileNamePattern,
    context: &ReadContext,
) -> Result<Vec<NewBook>, FormatError> {
    let files = list_files(folder, recursive)?;
    Ok(read_books(group_paths(files), pattern, context))
}

/// The lower-case extension of `path`.
fn extension(path: &Path) -> String {
    path.extension().map_or_else(String::new, |extension| {
        extension.to_string_lossy().to_lowercase()
    })
}

/// A format's metadata priority: higher wins.
fn priority(extension: &str) -> usize {
    PRIORITIES
        .iter()
        .position(|format| *format == extension)
        .map_or(0, |position| position + 1)
}

/// What one file gives: its name's metadata, then the file's own.
fn read_file(path: &Path, pattern: &FileNamePattern, context: &ReadContext) -> Known {
    let stem = path
        .file_stem()
        .map_or_else(String::new, |stem| stem.to_string_lossy().into_owned());
    let mut known = Known::from_name(pattern.read(&stem));
    let extension = extension(path);
    let read = read_metadata(path, &extension, context).and_then(|mut metadata| {
        if metadata.title.is_none() && matches!(extension.as_str(), "txt" | "fb2" | "fbz") {
            metadata.title = Some(stem.clone());
        }
        let cover = read_cover(path, &extension)?;
        Ok(Known { metadata, cover })
    });
    match read {
        Ok(file) => known.update(file),
        Err(error) => tracing::warn!(path = %path.display(), %error, "could not read the book"),
    }
    known
}

/// The metadata of the `.opf` file beside `path`, if there is one that Calibre wrote, with the
/// cover its guide names (read from beside the OPF file), as Calibre's `opf_metadata` reads it.
fn calibre_opf(path: &Path, context: &ReadContext) -> Option<Known> {
    let sibling = path.with_extension("opf");
    let text = std::fs::read_to_string(&sibling).ok()?;
    let root = parse_root(&text, "the OPF file").ok()?;
    if !written_by_calibre(&root.element) {
        return None;
    }
    let metadata = match opf::read_metadata(&text, context) {
        Ok(metadata) => metadata,
        Err(error) => {
            tracing::warn!(path = %sibling.display(), %error, "could not read the OPF file");
            return None;
        }
    };
    let folder = sibling.parent().unwrap_or_else(|| Path::new(""));
    let cover = Lenient::new(&root)
        .guide_covers()
        .first()
        .and_then(|link| std::fs::read(folder.join(link.as_ref())).ok())
        .map(Cover::new);
    Some(Known { metadata, cover })
}

/// Whether a package has an identifier in Calibre's own scheme (`calibre`, or the older
/// `libprs500`), Calibre's sign of an OPF file it wrote.
fn written_by_calibre(package: &Element) -> bool {
    let mut found = false;
    package.visit_descendants(&mut |element, _| {
        let is_identifier = element.local_name().to_lowercase().contains("identifier");
        let scheme = element
            .attributes()
            .iter()
            .find(|(name, _)| name == "scheme" || name.ends_with(":scheme"))
            .map(|(_, value)| value.to_lowercase());
        found |= is_identifier
            && scheme
                .is_some_and(|scheme| scheme.contains("calibre") || scheme.contains("libprs500"));
    });
    found
}

/// The metadata stored in the file at `path`, a book in format `extension`; empty for formats
/// LoreForge does not read.
fn read_metadata(
    path: &Path,
    extension: &str,
    context: &ReadContext,
) -> Result<BookMetadata, FormatError> {
    match extension {
        "epub" | "kepub" => epub::read_metadata_with(path, context),
        "pdf" => pdf::read_metadata_with(path, context),
        "mobi" | "prc" | "azw" | "azw3" => mobi::read_metadata_with(path, context),
        "cbz" | "cbr" | "cb7" => comic::read_metadata(path),
        "fb2" | "fbz" => fb2::read_metadata_with(path, context),
        "docx" => docx::read_metadata(path),
        "txt" => txt::read_metadata(path),
        "html" | "htm" | "xhtml" | "xhtm" => html::read_metadata_with(path, context),
        "txtz" | "htmlz" => extz::read_metadata_with(path, context),
        _ => Ok(BookMetadata::default()),
    }
}

/// The cover stored in the file at `path`, a book in format `extension`.
fn read_cover(path: &Path, extension: &str) -> Result<Option<Cover>, FormatError> {
    match extension {
        "epub" | "kepub" => epub::read_cover(path),
        "pdf" => pdf::read_cover(path),
        "mobi" | "prc" | "azw" | "azw3" => mobi::read_cover(path),
        "cbz" | "cbr" | "cb7" => comic::read_cover(path),
        "fb2" | "fbz" => fb2::read_cover(path),
        "docx" => docx::read_cover(path),
        "txtz" | "htmlz" => extz::read_cover(path),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(title: &str, authors: &[&str]) -> Known {
        Known {
            metadata: BookMetadata {
                title: Some(title.to_owned()),
                authors: authors.iter().map(|&author| author.to_owned()).collect(),
                ..BookMetadata::default()
            },
            cover: None,
        }
    }

    #[test]
    fn priorities_follow_calibre() {
        let mut formats = ["epub", "txt", "pdf", "fb2", "mobi", "html"];
        formats.sort_by_key(|format| priority(format));
        assert_eq!(formats, ["txt", "html", "fb2", "pdf", "epub", "mobi"]);
    }

    #[test]
    fn updates_follow_calibre() {
        // Each case is what Calibre's `Metadata.smart_update` gave for the same values.
        let mut known = named("Real", &["Al"]);
        known.metadata.tags = vec!["b".into(), "A".into(), "c".into()];
        known.metadata.comments = Some("long long long".into());
        known.metadata.languages = vec!["fra".into()];
        known.metadata.identifiers = [("isbn".into(), "1".into()), ("x".into(), "2".into())].into();
        known.metadata.title_sort = Some("Zort".into());
        known.cover = Some(Cover::new(vec![1; 100]));

        let mut other = named("New", &[UNKNOWN]);
        other.metadata.tags = vec!["a".into(), "D".into()];
        other.metadata.comments = Some("short".into());
        other.metadata.languages = vec!["und".into()];
        other.metadata.identifiers = [("isbn".into(), "3".into()), ("y".into(), "4".into())].into();
        other.cover = Some(Cover::new(vec![2; 10]));
        known.update(other);

        let metadata = &known.metadata;
        assert_eq!(metadata.title.as_deref(), Some("New"));
        assert_eq!(metadata.title_sort, None, "a new title brings its own sort");
        assert_eq!(metadata.authors, ["Al"], "Unknown authors replace nothing");
        assert_eq!(metadata.tags, ["b", "a", "c", "D"]);
        assert_eq!(metadata.comments.as_deref(), Some("short"));
        assert_eq!(metadata.languages, ["fra"]);
        assert_eq!(
            metadata.identifiers,
            [
                ("isbn".into(), "3".into()),
                ("x".into(), "2".into()),
                ("y".into(), "4".into())
            ]
            .into()
        );
        assert_eq!(known.cover.map(|cover| cover.data().len()), Some(100));
    }

    #[test]
    fn unknown_title_keeps_the_name() {
        let mut known = Known::from_name(FileNamePattern::default().read("Dune - Frank Herbert"));
        known.update(named(UNKNOWN, &[]));
        let book = known.into_new_book(Vec::new());
        assert_eq!(
            (book.title.as_str(), book.authors.as_slice()),
            ("Dune", &["Frank Herbert".to_owned()][..])
        );
        assert!(book.identifiers.is_empty());
    }

    #[test]
    fn unreadable_files_give_their_name() {
        let folder = tempfile::tempdir().expect("temp dir");
        let path = folder.path().join("Dune - Frank Herbert.epub");
        std::fs::write(&path, b"not a zip").expect("write file");

        let book = read_book(vec![path], &FileNamePattern::default(), &ReadContext::now());

        assert_eq!(book.title, "Dune");
        assert_eq!(book.authors, ["Frank Herbert"]);
    }

    #[test]
    fn plain_text_without_title_takes_the_whole_name() {
        let folder = tempfile::tempdir().expect("temp dir");
        let path = folder.path().join("My_Story - Ann Writer.txt");
        std::fs::write(&path, b"Once upon a time.\n").expect("write file");

        let book = read_book(vec![path], &FileNamePattern::default(), &ReadContext::now());

        assert_eq!(book.title, "My_Story - Ann Writer");
        assert_eq!(book.authors, ["Ann Writer"]);
    }

    #[test]
    fn books_are_read_in_parallel_in_order() {
        let folder = tempfile::tempdir().expect("temp dir");
        let groups: Vec<Vec<PathBuf>> = (0..8)
            .map(|number| {
                let path = folder
                    .path()
                    .join(format!("Book {number} - Author {number}.txt"));
                std::fs::write(&path, b"x").expect("write file");
                vec![path]
            })
            .collect();

        let books = read_books(groups, &FileNamePattern::default(), &ReadContext::now());

        let authors: Vec<String> = books.into_iter().flat_map(|book| book.authors).collect();
        let expected: Vec<String> = (0..8).map(|number| format!("Author {number}")).collect();
        assert_eq!(authors, expected);
    }
}
