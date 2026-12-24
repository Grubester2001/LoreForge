//! HTML books, whose metadata Calibre reads from `<meta>` tags, `<title>`, and comments such as
//! `<!-- TITLE="..." AUTHOR="..." -->`.
//!
//! Reading follows Calibre's `ebook-meta`. A field named in a comment wins over the same field
//! in a `<meta>` tag (`dc.title`, `author`, `dc.creator`, `publisher`, `isbn`, `dc.language`,
//! `pubdate`, `series`, `seriesnumber`, `rating`, `comments`, `tags` and their variants), and
//! `<title>` is the fallback for the title. Identifiers come from `dc.identifier` tags with a
//! scheme. A series written `Name [2]` carries its index. Only the first 150,000 characters are
//! read, tokenized as a browser would, so script and style content is not mistaken for
//! markup. The encoding comes from a byte-order mark or a declaration (XML, `<meta charset>`
//! or `http-equiv`); without one, a file that is not UTF-8 is read as Windows-1252.
//!
//! Calibre does not write metadata into HTML files, and neither does LoreForge; HTMLZ archives
//! (see [`crate::extz`]) carry full metadata.

use std::borrow::Cow;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;

use encoding_rs::{Encoding, UTF_8, WINDOWS_1252};
use html5gum::{DefaultEmitter, Token, Tokenizer};
use regex::Regex;

use crate::entities::replace_entities;
use crate::values::{calibre_rating, collapse, language_code, split_authors};
use crate::{BookMetadata, FormatError, ReadContext, Series};
use loreforge_core::dates::parse_date;

mod input;

pub use input::{read_publication, read_publication_with};

/// How many characters Calibre reads.
const MAX_CHARS: usize = 150_000;
/// Enough bytes for [`MAX_CHARS`] characters in any encoding, and a byte-order mark.
const MAX_BYTES: u64 = 4 * 150_000 + 4;
/// How far into the file Calibre looks for an encoding declaration.
const DECLARATION_BYTES: usize = 50 * 1024;
/// Identifier schemes that name the file rather than the book, which LoreForge does not keep.
const FILE_SCHEMES: [&str; 2] = ["uuid", "calibre"];

/// The fields HTML metadata can name, in Calibre's terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Title,
    Authors,
    Publisher,
    Isbn,
    Languages,
    Pubdate,
    Series,
    SeriesIndex,
    Rating,
    Comments,
    Tags,
}

/// How many [`Field`]s there are.
const FIELD_COUNT: usize = 11;

/// The field a comment name (`TITLE="..."`) stands for. Timestamps are read by Calibre but
/// have no place in LoreForge's metadata.
fn comment_field(name: &str) -> Option<Field> {
    Some(match name {
        "TITLE" => Field::Title,
        "AUTHOR" => Field::Authors,
        "PUBLISHER" => Field::Publisher,
        "ISBN" => Field::Isbn,
        "LANGUAGE" => Field::Languages,
        "PUBDATE" => Field::Pubdate,
        "SERIES" => Field::Series,
        "SERIESNUMBER" => Field::SeriesIndex,
        "RATING" => Field::Rating,
        "COMMENTS" => Field::Comments,
        "TAGS" => Field::Tags,
        _ => return None,
    })
}

/// The field a `<meta name>` (lower case) stands for.
fn meta_field(name: &str) -> Option<Field> {
    Some(match name {
        "dc.title" | "dcterms.title" | "title" => Field::Title,
        "author" | "dc.creator.aut" | "dcterms.creator.aut" | "dc.creator" => Field::Authors,
        "publisher" | "dc.publisher" | "dcterms.publisher" => Field::Publisher,
        "isbn" => Field::Isbn,
        "dc.language" | "dcterms.language" => Field::Languages,
        "pubdate"
        | "date of publication"
        | "dc.date.published"
        | "dc.date.publication"
        | "dc.date.issued"
        | "dcterms.issued" => Field::Pubdate,
        "series" => Field::Series,
        "seriesnumber" | "series_index" | "series.index" => Field::SeriesIndex,
        "rating" => Field::Rating,
        "comments" | "dc.description" => Field::Comments,
        "tags" | "subject" => Field::Tags,
        _ => return None,
    })
}

/// `NAME="value"` or `NAME='value'` in a comment.
static COMMENT_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(\S+)\s*=\s*(?:'([^']+)'|"([^"]+)")"#).expect("valid regular expression")
});
/// A `<meta>` name for an identifier.
static IDENTIFIER_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:dc|dcterms)[.:]identifier(?:\.|$)").expect("valid regular expression")
});
/// A series name ending in its index, such as `Dune [2]`.
static SERIES_INDEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[([.0-9]+)\]$").expect("valid regular expression"));
/// Encoding declarations, in the order Calibre tries them: XML, `<meta charset>`, and
/// `http-equiv` content.
static DECLARATIONS: LazyLock<[regex::bytes::Regex; 3]> = LazyLock::new(|| {
    [
        r#"(?i)<\?[^<>]+encoding\s*=\s*['"](.*?)['"][^<>]*>"#,
        r#"(?i)<meta\s+charset=['"]([-_a-z0-9]+)['"][^<>]*>"#,
        r#"(?i)<meta\s+?[^<>]*?content\s*=\s*['"][^'"]*?charset=([-_a-z0-9]+)[^'"]*?['"][^<>]*>"#,
    ]
    .map(|pattern| regex::bytes::Regex::new(pattern).expect("valid regular expression"))
});

/// Read the metadata of the HTML file at `path`, with the system time zone for dates without
/// one.
///
/// # Arguments
///
/// * `path` - The `.html`, `.htm` or `.xhtml` file.
///
/// # Returns
///
/// The fields Calibre reads from the file's comments, `<meta>` tags and `<title>`.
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
/// let metadata = loreforge_formats::html::read_metadata(Path::new("book.html"))?;
/// println!("{:?} by {:?}", metadata.title, metadata.authors);
/// # Ok::<(), loreforge_formats::FormatError>(())
/// ```
pub fn read_metadata(path: &Path) -> Result<BookMetadata, FormatError> {
    read_metadata_with(path, &ReadContext::now())
}

/// [`read_metadata`] with an explicit [`ReadContext`] for dates.
///
/// # Errors
///
/// As [`read_metadata`].
pub fn read_metadata_with(path: &Path, context: &ReadContext) -> Result<BookMetadata, FormatError> {
    let mut bytes = Vec::new();
    File::open(path)?.take(MAX_BYTES).read_to_end(&mut bytes)?;
    Ok(read(&bytes, context))
}

/// The metadata of the HTML document `bytes`.
fn read(bytes: &[u8], context: &ReadContext) -> BookMetadata {
    let text = decode(bytes);
    let text = text
        .char_indices()
        .nth(MAX_CHARS)
        .map_or(&*text, |(end, _)| &text[..end]);
    Found::scan(text).metadata(context)
}

/// The text of an HTML document: decoded by its byte-order mark, else the encoding it
/// declares, else as [`decode_plain`] decodes it.
pub(crate) fn decode(bytes: &[u8]) -> Cow<'_, str> {
    if Encoding::for_bom(bytes).is_none() {
        let head = &bytes[..bytes.len().min(DECLARATION_BYTES)];
        let declared = DECLARATIONS.iter().find_map(|pattern| {
            let label = pattern.captures(head)?.get(1)?.as_bytes();
            Encoding::for_label(label).map(Encoding::output_encoding)
        });
        if let Some(encoding) = declared {
            return encoding.decode_without_bom_handling(bytes).0;
        }
    }
    decode_plain(bytes)
}

/// Text that declares no encoding: decoded by its byte-order mark, else as UTF-8 if it is
/// valid UTF-8 (a character cut off at the end aside) and as Windows-1252 if not.
pub(crate) fn decode_plain(bytes: &[u8]) -> Cow<'_, str> {
    if let Some((encoding, bom_length)) = Encoding::for_bom(bytes) {
        return encoding.decode_without_bom_handling(&bytes[bom_length..]).0;
    }
    // `error_len` is `None` when the only problem is a character cut off at the end.
    let encoding =
        if std::str::from_utf8(bytes).map_or_else(|error| error.error_len().is_none(), |_| true) {
            UTF_8
        } else {
            WINDOWS_1252
        };
    encoding.decode_without_bom_handling(bytes).0
}

/// What a scan of the document found, before Calibre's rules pick the values.
#[derive(Debug, Default)]
struct Found {
    /// Values from comments, by field.
    comments: [Vec<String>; FIELD_COUNT],
    /// Values from `<meta>` tags, by field.
    metas: [Vec<String>; FIELD_COUNT],
    /// Identifier values by scheme (lower case), in the order the schemes first appear.
    identifiers: Vec<(String, Vec<String>)>,
    /// The text of the first `<title>` that has some.
    title: Option<String>,
}

impl Found {
    /// Scan `text` for metadata, as Calibre's HTML5 parse does: comments outside the root
    /// element (before `<html>` or after `</html>`) do not count, nor does markup inside
    /// scripts, styles and titles.
    fn scan(text: &str) -> Self {
        let mut found = Self::default();
        let mut emitter = DefaultEmitter::default();
        // Switch to raw text after `<script>`, `<style>`, `<title>` and the like, as a browser's
        // tree builder would.
        emitter.naively_switch_states(true);
        // Whether the root element has started, and whether `</html>` has closed it since.
        let (mut in_root, mut after_root) = (false, false);
        // The text of the `<title>` being read, if one is open.
        let mut open_title: Option<String> = None;
        for Ok(token) in Tokenizer::new_with_emitter(text, emitter) {
            match token {
                Token::StartTag(tag) => {
                    (in_root, after_root) = (true, false);
                    if tag.name == b"title" {
                        open_title = Some(String::new());
                    } else if tag.name == b"meta" {
                        let attribute = |name: &[u8]| {
                            tag.attributes
                                .get(name)
                                .map(|value| String::from_utf8_lossy(&value.value).into_owned())
                                .filter(|value| !value.is_empty())
                        };
                        if let (Some(name), Some(content)) =
                            (attribute(b"name"), attribute(b"content"))
                        {
                            found.add_meta(&name, content, attribute(b"scheme"));
                        }
                    }
                }
                Token::EndTag(tag) => {
                    if tag.name == b"title" {
                        if let Some(title) = open_title.take()
                            && found.title.is_none()
                            && !title.is_empty()
                        {
                            found.title = Some(title);
                        }
                    } else if tag.name == b"html" && in_root {
                        after_root = true;
                    }
                }
                Token::String(text) => {
                    let text = String::from_utf8_lossy(&text.value);
                    if let Some(title) = &mut open_title {
                        title.push_str(&text);
                    } else if !text.trim().is_empty() {
                        (in_root, after_root) = (true, false);
                    }
                }
                Token::Comment(comment) => {
                    if in_root && !after_root {
                        found.add_comment(&String::from_utf8_lossy(&comment.value));
                    }
                }
                Token::Doctype(_) | Token::ProcessingInstruction(_) | Token::Error(_) => {}
            }
        }
        found
    }

    /// Record the `NAME="value"` pairs of a comment.
    fn add_comment(&mut self, comment: &str) {
        for pair in COMMENT_VALUE.captures_iter(comment) {
            let Some(field) = comment_field(&pair[1]) else {
                continue;
            };
            let value = pair
                .get(2)
                .or_else(|| pair.get(3))
                .map_or("", |value| value.as_str());
            self.comments[field as usize].push(replace_entities(value).into_owned());
        }
    }

    /// Record a `<meta name content>` tag, with its `scheme` attribute.
    fn add_meta(&mut self, name: &str, content: String, scheme: Option<String>) {
        if IDENTIFIER_NAME.is_match(name) {
            let parts: Vec<&str> = name.split(['.', ':']).collect();
            let scheme = if parts.len() == 2 {
                // `dc.identifier` itself: the scheme is an attribute.
                scheme
            } else if parts.len() == 3 && scheme.is_none() {
                // `dc.identifier.isbn`: the scheme is the last part of the name.
                Some(parts[2].trim().to_owned())
            } else {
                None
            };
            if let Some(scheme) = scheme.filter(|scheme| !scheme.is_empty()) {
                let scheme = scheme.to_lowercase();
                match self
                    .identifiers
                    .iter_mut()
                    .find(|(known, _)| *known == scheme)
                {
                    Some((_, values)) => values.push(content),
                    None => self.identifiers.push((scheme, vec![content])),
                }
            }
            return;
        }
        let lower = name.to_lowercase();
        let field = meta_field(&lower).or_else(|| meta_field(&lower.replace(':', ".")));
        if let Some(field) = field {
            self.metas[field as usize].push(content);
        }
    }

    /// The trimmed, non-empty values of `field`: from comments if any comment names it, else
    /// from `<meta>` tags.
    fn all(&self, field: Field) -> Vec<&str> {
        let index = field as usize;
        let values = if self.comments[index].is_empty() {
            &self.metas[index]
        } else {
            &self.comments[index]
        };
        values
            .iter()
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .collect()
    }

    /// The first value of `field`.
    fn first(&self, field: Field) -> Option<&str> {
        self.all(field).first().copied()
    }

    /// The metadata Calibre makes of what was found.
    fn metadata(&self, context: &ReadContext) -> BookMetadata {
        let title = self
            .first(Field::Title)
            .or_else(|| self.title.as_deref().map(str::trim))
            .map(collapse)
            .filter(|title| !title.is_empty());
        let mut metadata = BookMetadata {
            title,
            authors: self
                .all(Field::Authors)
                .into_iter()
                .flat_map(split_authors)
                .collect(),
            publisher: self
                .first(Field::Publisher)
                .map(collapse)
                .filter(|publisher| !publisher.is_empty()),
            languages: self
                .all(Field::Languages)
                .into_iter()
                .filter_map(language_code)
                .filter(|code| code != "und")
                .collect(),
            comments: self.first(Field::Comments).map(escape),
            published: self
                .first(Field::Pubdate)
                .and_then(|date| parse_date(date, &context.time_zone, context.today)),
            series: self.series(),
            rating: self.first(Field::Rating).and_then(rating),
            tags: self
                .all(Field::Tags)
                .into_iter()
                .flat_map(|tags| tags.split(','))
                .map(str::trim)
                .filter(|tag| !tag.is_empty())
                .map(str::to_owned)
                .collect(),
            ..BookMetadata::default()
        };
        if let Some(isbn) = self.first(Field::Isbn) {
            set_identifier(&mut metadata, "isbn", isbn);
        }
        for (scheme, values) in &self.identifiers {
            if let Some(value) = values
                .iter()
                .map(|value| value.trim())
                .find(|value| !value.is_empty())
            {
                set_identifier(&mut metadata, scheme, value);
            }
        }
        metadata
    }

    /// The series, with its index from a `[n]` suffix of the name, else from its own field.
    fn series(&self) -> Option<Series> {
        let mut name = self.first(Field::Series)?.to_owned();
        let mut index = None;
        if let Some(suffix) = SERIES_INDEX.captures(&name) {
            index = suffix[1].parse::<f64>().ok();
            // Calibre removes every occurrence of the suffix, not only the last.
            name = name.replace(&suffix[0], "");
        }
        if index.is_none() {
            index = self
                .first(Field::SeriesIndex)
                .and_then(|index| index.parse::<f64>().ok());
        }
        let name = collapse(&name);
        (!name.is_empty()).then(|| Series {
            name,
            index: index.unwrap_or(1.0),
        })
    }
}

/// A rating as Calibre reads it: negative values count as 0, values over 10 as 0 too.
fn rating(text: &str) -> Option<loreforge_core::library::model::Rating> {
    let value = text.parse::<f64>().ok()?.max(0.0);
    calibre_rating(if value > 10.0 { 0.0 } else { value })
}

/// Comments escaped as Calibre stores HTML comments: as text, not markup.
fn escape(comments: &str) -> String {
    comments
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Set an identifier the way Calibre cleans one: the scheme in lower case without colons or
/// commas, commas in the value as bars.
fn set_identifier(metadata: &mut BookMetadata, scheme: &str, value: &str) {
    let scheme = scheme.trim().to_lowercase().replace([':', ','], "");
    if scheme.is_empty() || FILE_SCHEMES.contains(&scheme.as_str()) {
        return;
    }
    metadata
        .identifiers
        .insert(scheme, value.trim().replace(',', "|"));
}

#[cfg(test)]
mod tests;
