//! Reading a plain text book into a [`Publication`] for conversion, as Calibre's TXT input
//! does: the text is decoded, its paragraphs are found the way the book marks them, and it is
//! formatted with Calibre's heuristics (or as Markdown) into XHTML pages, a new page at each
//! chapter heading.

use std::path::Path;

use rayon::prelude::*;

use super::markup::{Block, looks_like_markdown, markdown_blocks, paragraph_blocks};
use crate::convert::{Publication, Resource, SpineItem, TocLink};
use crate::html::decode_plain;
use crate::xml::push_text;
use crate::{BookMetadata, FormatError};

/// The most XHTML a page holds before the next block starts a new one, in bytes; readers lay
/// out smaller pages faster.
const PAGE_BYTES: usize = 128 * 1024;
/// The share of lines (from 0 to 1) that must be close to the text's width for it to count as
/// wrapped by hand.
const WRAPPED_SHARE: f64 = 0.55;
/// How close to the text's width a line must be to count as wrapped: this share of the width.
const NEAR_WIDTH: f64 = 0.75;
/// The widest text, in characters, that is taken as wrapped by hand.
const WIDEST_WRAPPED: usize = 120;
/// About how many lines each core reads at a time when finding paragraphs.
const CHUNK_LINES: usize = 4096;
/// The range of shares of indented (or blank) lines that marks paragraphs by indents (or blank
/// lines) in wrapped text.
const MARKED_SHARES: std::ops::RangeInclusive<f64> = 0.15..=0.75;

/// How a plain text book marks its paragraphs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Paragraphs {
    /// Found from the text, as Calibre finds it.
    #[default]
    Auto,
    /// Blank lines separate paragraphs; the lines between them are joined.
    Block,
    /// Every line is a paragraph.
    Single,
    /// An indented line starts a paragraph, as in printed books.
    Print,
    /// The lines are wrapped by hand with nothing marking paragraphs; lines are joined until one
    /// ends with closing punctuation where the next line's first word would have fitted.
    Unformatted,
}

/// How a plain text book is formatted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Formatting {
    /// Markdown if the text has enough Markdown marks, else heuristic, as Calibre decides.
    #[default]
    Auto,
    /// Paragraphs only, the text as written.
    Plain,
    /// Calibre's heuristics: chapter headings, scene breaks, italics and typographic
    /// punctuation.
    Heuristic,
    /// `CommonMark` Markdown, with tables and strikethrough.
    Markdown,
}

/// How to read a plain text book.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TextOptions {
    /// How its paragraphs are marked.
    pub paragraphs: Paragraphs,
    /// How it is formatted.
    pub formatting: Formatting,
}

/// Read the plain text book at `path` into a [`Publication`].
///
/// A book without a title in its header takes its file name as the title, as in Calibre.
/// Files named `.md` or `.markdown` are read as Markdown unless `options` say otherwise.
///
/// # Errors
///
/// [`FormatError::Io`] if the file cannot be read.
///
/// # Examples
///
/// ```no_run
/// use loreforge_formats::epub::write_publication;
/// use loreforge_formats::txt::{TextOptions, read_publication};
///
/// let book = read_publication("story.txt".as_ref(), &TextOptions::default())?;
/// write_publication(&book, "story.epub".as_ref())?;
/// # Ok::<(), loreforge_formats::FormatError>(())
/// ```
pub fn read_publication(path: &Path, options: &TextOptions) -> Result<Publication, FormatError> {
    let bytes = std::fs::read(path)?;
    let is_markdown = path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("md") || extension.eq_ignore_ascii_case("markdown")
    });
    let options = TextOptions {
        formatting: match options.formatting {
            Formatting::Auto if is_markdown => Formatting::Markdown,
            other => other,
        },
        ..*options
    };
    let mut publication = read_publication_from(&bytes, &options);
    if publication.metadata.title.is_none() {
        publication.metadata.title = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned());
    }
    Ok(publication)
}

/// Read the plain text book whose bytes are `bytes` into a [`Publication`].
///
/// The text is decoded by its byte-order mark, else as UTF-8 if it is valid UTF-8, else as
/// Windows-1252. Its metadata is what its header gives (see [`super::read_metadata`]).
#[must_use]
pub fn read_publication_from(bytes: &[u8], options: &TextOptions) -> Publication {
    let metadata = super::read(bytes);
    let decoded = decode_plain(bytes);
    // Every line break becomes `\n`; `replace` only copies when there is a `\r`.
    let text = if decoded.contains('\r') {
        decoded.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        decoded.into_owned()
    };
    let formatting = match options.formatting {
        Formatting::Auto if looks_like_markdown(&text) => Formatting::Markdown,
        Formatting::Auto => Formatting::Heuristic,
        other => other,
    };
    let blocks = if formatting == Formatting::Markdown {
        markdown_blocks(&text)
    } else {
        let lines: Vec<&str> = text.lines().collect();
        let kind = match options.paragraphs {
            Paragraphs::Auto => detect_paragraphs(&lines),
            other => other,
        };
        paragraph_blocks(
            &paragraphs(&lines, kind),
            formatting == Formatting::Heuristic,
        )
    };
    assemble(metadata, blocks)
}

/// The length of `line` in characters, trailing white space left out.
fn length(line: &str) -> usize {
    line.trim_end().chars().count()
}

/// Whether `line` holds nothing but white space.
fn is_blank(line: &str) -> bool {
    line.trim().is_empty()
}

/// The width the text is wrapped at, if it is wrapped by hand: the length that 95% of its
/// lines with text stay within, when enough lines come close to it.
fn wrapped_width(lines: &[&str]) -> Option<usize> {
    let mut lengths: Vec<usize> = lines
        .par_iter()
        .filter(|line| !is_blank(line))
        .map(|line| length(line))
        .collect();
    if lengths.len() < 5 {
        return None;
    }
    // `select_nth_unstable` puts the length at that rank in its place without sorting the rest.
    let rank = (lengths.len() * 95 / 100).min(lengths.len() - 1);
    let width = *lengths.select_nth_unstable(rank).1;
    // Lengths are far below 2^52, so the conversions to `f64` are exact.
    #[allow(clippy::cast_precision_loss)]
    let (near, total) = (
        lengths
            .iter()
            .filter(|&&length| length as f64 >= width as f64 * NEAR_WIDTH)
            .count() as f64,
        lengths.len() as f64,
    );
    (width <= WIDEST_WRAPPED && near >= total * WRAPPED_SHARE).then_some(width)
}

/// How the text of `lines` marks its paragraphs, as Calibre detects it: text that is not
/// wrapped by hand has a paragraph per line; wrapped text marks them by indents or blank lines
/// when enough lines (but not most) are indented or blank, and is unformatted otherwise.
fn detect_paragraphs(lines: &[&str]) -> Paragraphs {
    if wrapped_width(lines).is_none() {
        return Paragraphs::Single;
    }
    let with_text = lines.iter().filter(|line| !is_blank(line)).count();
    let indented = lines
        .iter()
        .filter(|line| !is_blank(line) && (line.starts_with('\t') || line.starts_with("  ")))
        .count();
    // Blank lines before the first and after the last line of text do not mark anything.
    let first = lines.iter().position(|line| !is_blank(line)).unwrap_or(0);
    let last = lines.iter().rposition(|line| !is_blank(line)).unwrap_or(0);
    let blank = lines.get(first..=last).map_or(0, |inner| {
        inner.iter().filter(|line| is_blank(line)).count()
    });
    // Line counts are far below 2^52, so the conversions to `f64` are exact.
    #[allow(clippy::cast_precision_loss)]
    let (indented_share, blank_share) = (
        indented as f64 / with_text as f64,
        blank as f64 / with_text as f64,
    );
    if indented_share >= blank_share && MARKED_SHARES.contains(&indented_share) {
        Paragraphs::Print
    } else if MARKED_SHARES.contains(&blank_share) {
        Paragraphs::Block
    } else {
        Paragraphs::Unformatted
    }
}

/// Whether `line` ends a paragraph of hand-wrapped text with no other marks: it ends with
/// closing punctuation, and either the first word of the `next` line would have fitted on it
/// within the `width` (so the line was broken on purpose) or there is no next line.
fn ends_paragraph(line: &str, next: Option<&str>, width: usize) -> bool {
    let trimmed = line.trim_end();
    let closes = trimmed.ends_with([
        '.', '!', '?', '"', '\'', ')', ':', '\u{201d}', '\u{2019}', '\u{2026}',
    ]);
    let next_word = next.map_or(0, |next| {
        next.split_whitespace()
            .next()
            .map_or(0, |word| word.chars().count())
    });
    closes && length(trimmed) + 1 + next_word <= width
}

/// The paragraphs of `lines`, marked as `kind` says (never [`Paragraphs::Auto`]), each line
/// trimmed and the lines of a paragraph joined by spaces.
fn paragraphs(lines: &[&str], kind: Paragraphs) -> Vec<String> {
    let width = if kind == Paragraphs::Unformatted {
        wrapped_width(lines).unwrap_or(WIDEST_WRAPPED)
    } else {
        0
    };
    // Every kind ends a paragraph at a blank line, so the text is cut into chunks at blank lines
    // about `CHUNK_LINES` apart and the chunks are read on every core, in order.
    let mut cuts = vec![0];
    let mut next = CHUNK_LINES;
    while let Some(blank) = lines
        .get(next..)
        .and_then(|rest| rest.iter().position(|line| is_blank(line)))
    {
        cuts.push(next + blank);
        next += blank + CHUNK_LINES;
    }
    cuts.push(lines.len());
    cuts.par_windows(2)
        .flat_map_iter(|cut| paragraphs_in(&lines[cut[0]..cut[1]], kind, width))
        .collect()
}

/// The paragraphs of `lines`, as [`paragraphs`] reads them, for hand-wrapped text at `width`.
fn paragraphs_in(lines: &[&str], kind: Paragraphs, width: usize) -> Vec<String> {
    let mut paragraphs = Vec::new();
    let mut current = String::new();
    let mut finish = |current: &mut String| {
        if !current.is_empty() {
            paragraphs.push(std::mem::take(current));
        }
    };
    for (index, line) in lines.iter().enumerate() {
        if is_blank(line) {
            finish(&mut current);
            continue;
        }
        let starts = match kind {
            Paragraphs::Single => true,
            Paragraphs::Print => line.starts_with('\t') || line.starts_with("  "),
            Paragraphs::Auto | Paragraphs::Block | Paragraphs::Unformatted => false,
        };
        if starts {
            finish(&mut current);
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(line.trim());
        if kind == Paragraphs::Unformatted
            && ends_paragraph(line, lines.get(index + 1).copied(), width)
        {
            finish(&mut current);
        }
    }
    finish(&mut current);
    paragraphs
}

/// The publication of a book with `metadata` whose body is `blocks`: the blocks are put on
/// pages of at most about [`PAGE_BYTES`], each heading starting a new page.
fn assemble(metadata: BookMetadata, blocks: Vec<Block>) -> Publication {
    let mut pages: Vec<Vec<Block>> = vec![Vec::new()];
    let mut page_bytes = 0;
    for block in blocks {
        let starts_page = block.heading.is_some() || page_bytes + block.html.len() > PAGE_BYTES;
        if starts_page && pages.last().is_some_and(|page| !page.is_empty()) {
            pages.push(Vec::new());
            page_bytes = 0;
        }
        page_bytes += block.html.len();
        if let Some(page) = pages.last_mut() {
            page.push(block);
        }
    }

    // The pages are written on every core; `collect` keeps them in order.
    let title = metadata.title.as_deref().unwrap_or("Unknown");
    let written: Vec<(Resource, Vec<TocLink>)> = pages
        .into_par_iter()
        .enumerate()
        .map(|(number, page)| xhtml_page(format!("text/part{:04}.xhtml", number + 1), title, page))
        .collect();
    let mut publication = Publication {
        metadata,
        ..Publication::default()
    };
    for (resource, links) in written {
        publication.spine.push(SpineItem {
            path: resource.path.clone(),
            linear: true,
        });
        publication.toc.extend(links);
        publication.resources.push(resource);
    }
    publication
}

/// The XHTML page at `path` titled `title` whose body is `blocks`, and the table of contents
/// entries of its headings.
fn xhtml_page(path: String, title: &str, blocks: Vec<Block>) -> (Resource, Vec<TocLink>) {
    let body_bytes: usize = blocks.iter().map(|block| block.html.len() + 1).sum();
    let mut page = String::with_capacity(body_bytes + 256);
    page.push_str(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<html \
         xmlns=\"http://www.w3.org/1999/xhtml\">\n<head>\n<title>",
    );
    push_text(&mut page, title);
    page.push_str("</title>\n</head>\n<body>\n");
    let mut links = Vec::new();
    for block in blocks {
        page.push_str(&block.html);
        page.push('\n');
        if let Some(heading) = block.heading {
            links.push(TocLink {
                title: heading.title,
                depth: heading.depth,
                path: path.clone(),
                fragment: Some(heading.id),
            });
        }
    }
    page.push_str("</body>\n</html>\n");
    let resource = Resource {
        path,
        media_type: "application/xhtml+xml".to_owned(),
        data: page.into_bytes(),
    };
    (resource, links)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Forty paragraphs of about 30 to 90 words, each ending on a short line when wrapped (a
    /// paragraph whose last line is full cannot be told apart from the next without marks).
    fn paragraph_texts() -> Vec<String> {
        let words = [
            "the", "river", "ran", "past", "old", "stones", "while", "birds",
        ];
        (0..40)
            .map(|number| {
                let mut count = 30 + (number * 7) % 60;
                loop {
                    let text: Vec<&str> = (0..count)
                        .map(|index| words[(index * 3 + number) % words.len()])
                        .collect();
                    let text = format!("{}.", text.join(" "));
                    if wrap(&text).last().is_some_and(|line| line.len() <= 50) {
                        return text;
                    }
                    count -= 1;
                }
            })
            .collect()
    }

    /// `text` wrapped at 70 characters.
    fn wrap(text: &str) -> Vec<String> {
        let mut lines = vec![String::new()];
        for word in text.split(' ') {
            let line = lines.last_mut().expect("a line");
            if !line.is_empty() && line.len() + 1 + word.len() > 70 {
                lines.push(word.to_owned());
            } else {
                if !line.is_empty() {
                    line.push(' ');
                }
                line.push_str(word);
            }
        }
        lines
    }

    fn sample(kind: Paragraphs) -> String {
        let texts = paragraph_texts();
        let pieces: Vec<String> = texts
            .iter()
            .map(|text| match kind {
                Paragraphs::Single => text.clone(),
                Paragraphs::Block => wrap(text).join("\n") + "\n",
                Paragraphs::Print => format!("    {}", wrap(text).join("\n")),
                Paragraphs::Auto | Paragraphs::Unformatted => wrap(text).join("\n"),
            })
            .collect();
        pieces.join("\n") + "\n"
    }

    #[test]
    fn paragraph_marks_are_detected_as_calibre_detects_them() {
        for kind in [
            Paragraphs::Block,
            Paragraphs::Single,
            Paragraphs::Print,
            Paragraphs::Unformatted,
        ] {
            let text = sample(kind);
            let lines: Vec<&str> = text.lines().collect();
            assert_eq!(detect_paragraphs(&lines), kind);
        }
        // Long paragraphs on single lines with blank lines between them are single, too.
        let spaced = paragraph_texts().join("\n\n");
        let lines: Vec<&str> = spaced.lines().collect();
        assert_eq!(detect_paragraphs(&lines), Paragraphs::Single);
    }

    #[test]
    fn every_kind_of_text_gives_back_its_paragraphs() {
        for kind in [
            Paragraphs::Block,
            Paragraphs::Single,
            Paragraphs::Print,
            Paragraphs::Unformatted,
        ] {
            let text = sample(kind);
            let lines: Vec<&str> = text.lines().collect();
            assert_eq!(paragraphs(&lines, kind), paragraph_texts(), "{kind:?}");
        }
    }

    #[test]
    fn a_book_becomes_pages_split_at_headings_with_a_table_of_contents() {
        let text = "My Book\n\n\nAnn Lee\n\nChapter 1\n\nIt began.\n\nChapter 2\n\nIt ended.\n";

        let publication = read_publication_from(text.as_bytes(), &TextOptions::default());

        assert_eq!(publication.metadata.title.as_deref(), Some("My Book"));
        assert_eq!(publication.metadata.authors, ["Ann Lee"]);
        let paths: Vec<&str> = publication
            .spine
            .iter()
            .map(|item| item.path.as_str())
            .collect();
        assert_eq!(
            paths,
            [
                "text/part0001.xhtml",
                "text/part0002.xhtml",
                "text/part0003.xhtml"
            ]
        );
        let titles: Vec<(&str, &str)> = publication
            .toc
            .iter()
            .map(|link| (link.title.as_str(), link.path.as_str()))
            .collect();
        assert_eq!(
            titles,
            [
                ("Chapter 1", "text/part0002.xhtml"),
                ("Chapter 2", "text/part0003.xhtml")
            ]
        );
        let first = String::from_utf8_lossy(&publication.resources[0].data).into_owned();
        assert!(first.contains("<title>My Book</title>"));
        assert!(first.contains("<p>My Book</p>\n<p>Ann Lee</p>"));
    }

    #[test]
    fn long_books_are_split_into_pages_of_bounded_size() {
        let paragraph = "word ".repeat(200);
        let text = format!("{paragraph}\n").repeat(400);

        let publication = read_publication_from(text.as_bytes(), &TextOptions::default());

        assert!(publication.resources.len() > 2);
        assert!(
            publication
                .resources
                .iter()
                .all(|page| page.data.len() < PAGE_BYTES + 2048)
        );
    }

    #[test]
    fn text_is_decoded_and_line_breaks_normalized() {
        // Windows-1252 curly quotes and old Mac line breaks.
        let bytes = b"\x93Quoted\x94 line\rnext line\r";
        let options = TextOptions {
            paragraphs: Paragraphs::Single,
            formatting: Formatting::Plain,
        };

        let publication = read_publication_from(bytes, &options);

        let page = String::from_utf8_lossy(&publication.resources[0].data).into_owned();
        assert!(page.contains("<p>\u{201c}Quoted\u{201d} line</p>\n<p>next line</p>"));
    }

    #[test]
    fn markdown_is_found_and_its_headings_fill_the_table_of_contents() {
        let text = "# One\n\nSee [a](x).\n\n## Two\n\nSee [b](y) [c](z).\n";

        let publication = read_publication_from(text.as_bytes(), &TextOptions::default());

        let toc: Vec<(&str, usize)> = publication
            .toc
            .iter()
            .map(|link| (link.title.as_str(), link.depth))
            .collect();
        assert_eq!(toc, [("One", 0), ("Two", 1)]);
        let page = String::from_utf8_lossy(&publication.resources[0].data).into_owned();
        assert!(page.contains("<a href=\"x\">a</a>"));
    }
}
