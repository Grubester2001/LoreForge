//! Plain text books (TXT), whose only metadata is an optional header that Calibre recognises:
//! a title line, two blank lines, and a line of comma-separated authors.
//!
//! Reading follows Calibre's `ebook-meta`: only the first four lines (at most 1,024
//! characters, read as UTF-8) are looked at, and they must be exactly the title, the blank
//! lines and the authors. Calibre does not write metadata into plain text files, and neither
//! does LoreForge; TXTZ archives (see [`crate::extz`]) carry full metadata.
//!
//! For conversion, [`read_publication`] turns a plain text or Markdown book into XHTML pages.

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::values::{collapse, split_authors};
use crate::{BookMetadata, FormatError};

mod input;
mod markup;

pub use input::{Formatting, Paragraphs, TextOptions, read_publication, read_publication_from};

/// How many characters of the first lines Calibre looks at.
const HEADER_CHARS: usize = 1024;
/// Enough bytes for [`HEADER_CHARS`] characters of UTF-8, which take at most four bytes each.
const HEADER_BYTES: u64 = 4 * 1024 + 4;
/// How many lines Calibre reads.
const HEADER_LINES: usize = 4;

/// Calibre's header pattern. Its Python `$` also matches before a final line break, hence the
/// `\n?` before the end.
static HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^ *(?P<title>.+) *(?:\n{3}|(?:\r\n){3}|\r{3}) *(?P<author>.+) *(?:\n|\r\n|\r)\n?\z",
    )
    .expect("valid regular expression")
});

/// Read the metadata of the plain text book at `path`.
///
/// # Arguments
///
/// * `path` - The `.txt` file.
///
/// # Returns
///
/// The title and authors of the file's header, if it has one Calibre recognises; empty
/// metadata otherwise.
///
/// # Errors
///
/// [`FormatError::Io`] if the file cannot be read.
///
/// # Examples
///
/// ```no_run
/// use std::path::Path;
///
/// let metadata = loreforge_formats::txt::read_metadata(Path::new("story.txt"))?;
/// println!("{:?} by {:?}", metadata.title, metadata.authors);
/// # Ok::<(), loreforge_formats::FormatError>(())
/// ```
pub fn read_metadata(path: &Path) -> Result<BookMetadata, FormatError> {
    let mut start = Vec::new();
    File::open(path)?
        .take(HEADER_BYTES)
        .read_to_end(&mut start)?;
    Ok(read(&start))
}

/// The metadata of a book that starts with `start`.
fn read(start: &[u8]) -> BookMetadata {
    // The first four lines, each with its line feed, as Python's `readline` splits them.
    let lines_end = memchr::memchr_iter(b'\n', start)
        .nth(HEADER_LINES - 1)
        .map_or(start.len(), |at| at + 1);
    let text = String::from_utf8_lossy(&start[..lines_end]);
    let text = text
        .char_indices()
        .nth(HEADER_CHARS)
        .map_or(&*text, |(end, _)| &text[..end]);
    let Some(header) = HEADER.captures(text) else {
        return BookMetadata::default();
    };
    let title = collapse(&header["title"]);
    BookMetadata {
        title: (!title.is_empty()).then_some(title),
        authors: header["author"]
            .split(',')
            .flat_map(split_authors)
            .collect(),
        ..BookMetadata::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Title and authors of a book starting with `text`.
    fn header(text: &str) -> (Option<String>, Vec<String>) {
        let metadata = read(text.as_bytes());
        (metadata.title, metadata.authors)
    }

    #[test]
    fn headers_are_read_like_calibre() {
        assert_eq!(
            header("The  Title \n\n\n Ann Lee, Bob and Carl \nBody text\n"),
            (
                Some("The Title".to_owned()),
                vec!["Ann Lee".to_owned(), "Bob".to_owned(), "Carl".to_owned()]
            )
        );
        assert_eq!(
            header("CR Title\r\n\r\n\r\nCR Author\r\nrest"),
            (Some("CR Title".to_owned()), vec!["CR Author".to_owned()])
        );
        // Only four lines are read, so a fifth does not spoil the header.
        assert_eq!(
            header("Title\n\n\nAuthor\nmore\n"),
            (Some("Title".to_owned()), vec!["Author".to_owned()])
        );
    }

    #[test]
    fn other_starts_give_nothing() {
        assert_eq!(header("Title\n\nAuthor\n"), (None, Vec::new()));
        assert_eq!(header("Just a paragraph of text.\n"), (None, Vec::new()));
        assert_eq!(header(""), (None, Vec::new()));
        // A header longer than Calibre looks at is cut before the authors.
        let long = format!("{}\n\n\nAuthor\n", "x".repeat(2000));
        assert_eq!(header(&long), (None, Vec::new()));
    }
}
