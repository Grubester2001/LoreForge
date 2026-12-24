//! Reading a MOBI 6 book (an older MOBI file, without a KF8 part) into a [`Publication`].
//!
//! The text of a MOBI 6 book is one HTML document in Mobipocket's markup. Links within the book
//! are `<a filepos=N>`, where `N` is a byte offset into the text; pictures are
//! `<img recindex=N>`, the `N`th resource record (counted from 1); `<mbp:pagebreak/>` starts a
//! new page; and the `<head>` holds a `<guide>` whose references are positions too. Reading
//! splits the text into pages at its page breaks (merging those with nothing to show into the
//! page before), gives every place a position names an id (`fileposN`, as Calibre names them),
//! turns the links and pictures into ordinary ones, and makes each page well-formed XHTML.
//!
//! The table of contents comes from the book's NCX index, as in KF8 books (tag 1 is the
//! position, tag 3 the title); a book without one takes the links of the page its guide names
//! as the table of contents.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::sync::LazyLock;

use html5gum::{DefaultEmitter, Token, Tokenizer};
use rayon::prelude::*;
use regex::bytes::Regex;

use super::book::{Header, MOBI_START, read_u32};
use super::index::{Index, read_index};
use super::input::{
    Edit, FIRST_RESOURCE, Resources, apply_edits, calibre_uuid, collapsed, cover, element_start,
    existing_id, id_edits, page_path, resources, spine_of, toc_links,
};
use super::palmdoc::text_of;
use super::text::Codec;
use crate::convert::{GuideReference, Publication, Resource, TocLink, XHTML_END, push_xhtml_start};
use crate::markup::{Dialect, convert};
use crate::{FormatError, ReadContext};

/// Where record 0 holds the table of contents index's record number.
const NCX_INDEX: usize = 0xF4;

/// A page break.
static PAGE_BREAK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<mbp:pagebreak\b[^>]*>").expect("valid regular expression"));
/// A link's position.
static FILEPOS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\bfilepos\s*=\s*["']?([0-9]+)["']?"#).expect("valid regular expression")
});
/// A picture's resource record.
static RECINDEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(?:hi|lo)?recindex\s*=\s*["']?([0-9]+)["']?"#)
        .expect("valid regular expression")
});
/// The start of the body.
static BODY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<body\b[^>]*>").expect("valid regular expression"));
/// The end of the head.
static HEAD_END: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)</head\s*>").expect("valid regular expression"));

/// Read the MOBI 6 book whose records are `records` and whose record 0 is `header`.
///
/// # Errors
///
/// [`FormatError::Invalid`] if its text records are missing or its HUFF/CDIC dictionary is
/// damaged, and [`FormatError::Unsupported`] for an unknown text compression.
pub(super) fn read(
    records: &[&[u8]],
    header: &Header<'_>,
    context: &ReadContext,
) -> Result<Publication, FormatError> {
    let text = text_of(records, 0)?;
    let first_resource = read_u32(header.data, FIRST_RESOURCE).map_or(usize::MAX, |n| n as usize);
    let resources = resources(records, first_resource, records.len());
    let content_start = content_start(&text);
    let breaks: Vec<Range<usize>> = PAGE_BREAK
        .find_iter(&text)
        .map(|found| found.range())
        .collect();
    let pages = page_ranges(&text, content_start, &breaks);
    // Each page's links, found on every core: where each `filepos` attribute is in the page,
    // and the position it names.
    let links: Vec<Vec<(usize, usize, usize)>> = pages
        .par_iter()
        .map(|range| {
            FILEPOS
                .captures_iter(&text[range.clone()])
                .filter_map(|captures| {
                    let whole = captures.get(0)?;
                    Some((whole.start(), whole.end(), decimal(&captures[1])?))
                })
                .collect()
        })
        .collect();

    let mut targets = Targets {
        text: &text,
        content_start,
        breaks: &breaks,
        pages: &pages,
        by_position: HashMap::new(),
        to_insert: vec![BTreeMap::new(); pages.len()],
    };
    for &(_, _, position) in links.iter().flatten() {
        targets.resolve(position);
    }
    let (guide, toc_position) = guide(&text[..content_start], header.codec, &mut targets);
    let toc = match ncx(records, header) {
        Some(index) => toc_links(&index, |entry| targets.resolve(entry.value(1)? as usize)),
        None => toc_position.map_or_else(Vec::new, |position| {
            toc_page(position, header.codec, &mut targets)
        }),
    };

    let metadata = super::read::read(header, context);
    let title = metadata.title.as_deref().unwrap_or("Unknown");
    let page = Page {
        text: &text,
        links: &links,
        targets: &targets,
        resources: &resources,
        codec: header.codec,
        title,
    };
    let documents: Vec<Resource> = pages
        .par_iter()
        .enumerate()
        .map(|(number, range)| page.finished(number, range.clone()))
        .collect();
    let mut publication = Publication {
        unique_identifier: calibre_uuid(header),
        cover: cover(header, &resources),
        spine: spine_of(&documents),
        resources: documents,
        toc,
        guide,
        metadata,
    };
    publication
        .resources
        .extend(resources.into_values().map(|(resource, _)| resource));
    Ok(publication)
}

/// The number written in decimal in `digits`.
fn decimal(digits: &[u8]) -> Option<usize> {
    std::str::from_utf8(digits).ok()?.parse().ok()
}

/// Where the body's content starts in `text`: after `<body>`, else after `</head>`, else at the
/// start.
fn content_start(text: &[u8]) -> usize {
    BODY.find(text)
        .or_else(|| HEAD_END.find(text))
        .map_or(0, |found| found.end())
}

/// The book's pages: from the start, and from the end of each page break `breaks`, a page
/// with nothing to show (in its body) merged into the one before, or into the first with
/// something to show.
fn page_ranges(text: &[u8], content_start: usize, breaks: &[Range<usize>]) -> Vec<Range<usize>> {
    let starts: Vec<usize> = std::iter::once(0)
        .chain(breaks.iter().map(|page_break| page_break.end))
        .collect();
    let visible: Vec<bool> = starts
        .par_iter()
        .enumerate()
        .map(|(number, &start)| {
            let end = starts.get(number + 1).copied().unwrap_or(text.len());
            has_content(&text[start.max(content_start).min(end)..end])
        })
        .collect();
    let mut kept = vec![0];
    let mut seen_content = visible.first().copied().unwrap_or(false);
    for (&start, &shows) in starts.iter().zip(&visible).skip(1) {
        if shows {
            if seen_content {
                kept.push(start);
            }
            seen_content = true;
        }
    }
    kept.iter()
        .enumerate()
        .map(|(number, &start)| start..kept.get(number + 1).copied().unwrap_or(text.len()))
        .collect()
}

/// Whether the markup `html` shows anything: text other than white space, or a picture or rule.
fn has_content(html: &[u8]) -> bool {
    let mut in_tag = false;
    for (at, &byte) in html.iter().enumerate() {
        match byte {
            b'<' => {
                in_tag = true;
                let name = html.get(at + 1..at + 4).unwrap_or_default();
                if name.eq_ignore_ascii_case(b"img")
                    || name.eq_ignore_ascii_case(b"svg")
                    || name
                        .get(..2)
                        .is_some_and(|name| name.eq_ignore_ascii_case(b"hr"))
                {
                    return true;
                }
            }
            b'>' => in_tag = false,
            _ if !in_tag && !byte.is_ascii_whitespace() => return true,
            _ => {}
        }
    }
    false
}

/// The ids given to the places positions name.
#[derive(Debug)]
struct Targets<'a> {
    /// The book's text.
    text: &'a [u8],
    /// Where the body's content starts.
    content_start: usize,
    /// The page breaks.
    breaks: &'a [Range<usize>],
    /// The pages.
    pages: &'a [Range<usize>],
    /// Each position's page and id.
    by_position: HashMap<usize, (usize, String)>,
    /// The ids to add, by page, each at an offset into the page.
    to_insert: Vec<BTreeMap<usize, String>>,
}

impl Targets<'_> {
    /// The page `position` is on and where in the text it leads: a position before the body
    /// leads to its start, one inside a tag to the tag's start, and one at a page break to the
    /// page after it.
    fn locate(&self, position: usize) -> Option<(usize, usize)> {
        let mut at = element_start(self.text, position.max(self.content_start));
        let after = self
            .breaks
            .partition_point(|page_break| page_break.end <= at);
        if let Some(page_break) = self.breaks.get(after)
            && page_break.start <= at
        {
            at = page_break.end;
        }
        let page = self
            .pages
            .partition_point(|range| range.start <= at)
            .checked_sub(1)?;
        Some((page, at))
    }

    /// The page and id of `position` (see [`Targets::locate`]), giving the element there an id
    /// if it has none.
    fn resolve(&mut self, position: usize) -> Option<(usize, String)> {
        if let Some(found) = self.by_position.get(&position) {
            return Some(found.clone());
        }
        let (page, at) = self.locate(position)?;
        let start = self.pages[page].start;
        let id = existing_id(self.text, at).unwrap_or_else(|| {
            self.to_insert[page]
                .entry(at - start)
                .or_insert_with(|| format!("filepos{position}"))
                .clone()
        });
        let found = (page, id);
        self.by_position.insert(position, found.clone());
        Some(found)
    }
}

/// The guide references in the head `head` (each `<reference>`'s type, title and position),
/// and the position of the table of contents page if the guide names one.
fn guide(
    head: &[u8],
    codec: Codec,
    targets: &mut Targets<'_>,
) -> (Vec<GuideReference>, Option<usize>) {
    let head = codec.decode(head);
    let mut references = Vec::new();
    let mut toc = None;
    for Ok(token) in Tokenizer::new_with_emitter(head.as_str(), DefaultEmitter::default()) {
        let Token::StartTag(tag) = token else {
            continue;
        };
        if tag.name.as_slice() != b"reference" {
            continue;
        }
        let attribute = |name: &[u8]| {
            tag.attributes
                .get(name)
                .map(|value| String::from_utf8_lossy(&value.value).trim().to_owned())
        };
        let Some(position) = attribute(b"filepos").and_then(|position| position.parse().ok())
        else {
            continue;
        };
        let Some((page, id)) = targets.resolve(position) else {
            continue;
        };
        let kind = attribute(b"type").unwrap_or_default().to_ascii_lowercase();
        if kind == "toc" {
            toc.get_or_insert(position);
        }
        references.push(GuideReference {
            kind,
            title: attribute(b"title").unwrap_or_default(),
            path: page_path(page),
            fragment: Some(id),
        });
    }
    (references, toc)
}

/// The book's NCX index, if record 0 names one that can be read.
fn ncx(records: &[&[u8]], header: &Header<'_>) -> Option<Index> {
    // Older MOBI headers end before the field.
    if MOBI_START + header.mobi_length < NCX_INDEX + 4 {
        return None;
    }
    let number = read_u32(header.data, NCX_INDEX).filter(|&number| number != u32::MAX)?;
    read_index(records, number as usize).ok()
}

/// The table of contents of a book without an NCX index: the links of its table of contents
/// page, from `position` (where its guide says the page is) to the end of that page.
fn toc_page(position: usize, codec: Codec, targets: &mut Targets<'_>) -> Vec<TocLink> {
    let Some((page, at)) = targets.locate(position) else {
        return Vec::new();
    };
    let html = codec.decode(&targets.text[at..targets.pages[page].end]);
    let mut links = Vec::new();
    let mut open: Option<(usize, String)> = None;
    for Ok(token) in Tokenizer::new_with_emitter(html.as_str(), DefaultEmitter::default()) {
        match token {
            Token::StartTag(tag) if tag.name.as_slice() == b"a" => {
                open = tag
                    .attributes
                    .get(b"filepos".as_slice())
                    .and_then(|value| String::from_utf8_lossy(&value.value).trim().parse().ok())
                    .map(|position| (position, String::new()));
            }
            Token::String(text) => {
                if let Some((_, title)) = open.as_mut() {
                    title.push_str(&String::from_utf8_lossy(&text.value));
                }
            }
            Token::EndTag(tag) if tag.name.as_slice() == b"a" => {
                let Some((position, title)) = open.take() else {
                    continue;
                };
                let title = collapsed(&title);
                if let Some((page, id)) = targets.resolve(position).filter(|_| !title.is_empty()) {
                    links.push(TocLink {
                        title,
                        depth: 0,
                        path: page_path(page),
                        fragment: Some(id),
                    });
                }
            }
            _ => {}
        }
    }
    links
}

/// What finishing a page needs.
#[derive(Debug)]
struct Page<'a> {
    /// The book's text.
    text: &'a [u8],
    /// Each page's links: where each `filepos` attribute is in the page and the position it
    /// names.
    links: &'a [Vec<(usize, usize, usize)>],
    /// The ids of the places positions name.
    targets: &'a Targets<'a>,
    /// The pictures, by their `recindex`.
    resources: &'a Resources,
    /// The text's encoding.
    codec: Codec,
    /// The book's title, for each page's `<title>`.
    title: &'a str,
}

impl Page<'_> {
    /// Page `number`, the text `range`, as an XHTML document: its ids added, its links and
    /// pictures made ordinary links from its folder (every page and picture is one folder
    /// deep), and its markup made well-formed.
    fn finished(&self, number: usize, range: Range<usize>) -> Resource {
        let html = &self.text[range];
        let mut edits: Vec<Edit> = Vec::new();
        id_edits(html, &self.targets.to_insert[number], &mut edits);
        edits.extend(self.links[number].iter().map(|&(start, end, position)| {
            let with = self
                .targets
                .by_position
                .get(&position)
                .map_or_else(Vec::new, |(page, id)| {
                    format!("href=\"../{}#{id}\"", page_path(*page)).into_bytes()
                });
            (start, end, with)
        }));
        edits.extend(RECINDEX.captures_iter(html).filter_map(|captures| {
            let whole = captures.get(0)?;
            let with = decimal(&captures[1])
                .and_then(|number| self.resources.get(&number))
                .map_or_else(Vec::new, |(resource, _)| {
                    format!("src=\"../{}\"", resource.path).into_bytes()
                });
            Some((whole.start(), whole.end(), with))
        }));
        let html = self.codec.decode_owned(apply_edits(html, edits));
        // Room for the markup and some escapes, so the page is rarely moved as it grows.
        let mut page = String::with_capacity(html.len() + html.len() / 8 + 256);
        push_xhtml_start(&mut page, self.title);
        convert(&mut page, &html, Dialect::Mobi);
        page.push('\n');
        page.push_str(XHTML_END);
        Resource {
            path: page_path(number),
            media_type: "application/xhtml+xml".to_owned(),
            data: page.into_bytes(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The targets of `text` read as one book.
    fn targets_of<'a>(
        text: &'a [u8],
        breaks: &'a [Range<usize>],
        pages: &'a [Range<usize>],
    ) -> Targets<'a> {
        Targets {
            text,
            content_start: content_start(text),
            breaks,
            pages,
            by_position: HashMap::new(),
            to_insert: vec![BTreeMap::new(); pages.len()],
        }
    }

    #[test]
    fn pages_split_at_breaks_and_empty_ones_merge_into_the_one_before() {
        let text = b"<html><head><title>T</title></head><body><mbp:pagebreak/><p>One</p>\
            <mbp:pagebreak/><p>Two</p><mbp:pagebreak/> <a></a> <mbp:pagebreak/><img/>";
        let breaks: Vec<Range<usize>> = PAGE_BREAK
            .find_iter(text)
            .map(|found| found.range())
            .collect();

        let pages = page_ranges(text, content_start(text), &breaks);

        let shown: Vec<&str> = pages
            .iter()
            .map(|range| std::str::from_utf8(&text[range.clone()]).expect("ASCII"))
            .collect();
        assert_eq!(
            shown,
            [
                "<html><head><title>T</title></head><body><mbp:pagebreak/><p>One</p><mbp:pagebreak/>",
                "<p>Two</p><mbp:pagebreak/> <a></a> <mbp:pagebreak/>",
                "<img/>"
            ]
        );
    }

    #[test]
    fn positions_move_into_the_body_past_breaks_and_to_tag_starts() {
        let text = b"<head></head><body><p id=\"x\">A</p><mbp:pagebreak/><p>B <b>c</b></p>";
        let breaks: Vec<Range<usize>> = PAGE_BREAK
            .find_iter(text)
            .map(|found| found.range())
            .collect();
        let pages = page_ranges(text, content_start(text), &breaks);
        let mut targets = targets_of(text, &breaks, &pages);

        // Before the body, at the break, inside `<b>` and in text.
        let head = targets.resolve(2);
        let at_break = targets.resolve(35);
        let in_tag = targets.resolve(57);
        let in_text = targets.resolve(54);

        assert_eq!(head, Some((0, "x".to_owned())));
        assert_eq!(at_break, Some((1, "filepos35".to_owned())));
        assert_eq!(in_tag, Some((1, "filepos57".to_owned())));
        assert_eq!(in_text, Some((1, "filepos54".to_owned())));
        assert_eq!(
            targets.to_insert[1],
            BTreeMap::from([
                (0, "filepos35".to_owned()),
                (4, "filepos54".to_owned()),
                (5, "filepos57".to_owned())
            ])
        );
    }

    #[test]
    fn pages_with_nothing_to_show_are_found() {
        assert!(!has_content(b" <a></a>\n<p> </p>"));
        assert!(has_content(b"<p>x</p>"));
        assert!(has_content(b"<IMG recindex=1>"));
        assert!(has_content(b"<hr/>"));
        assert!(!has_content(b"<html>"));
    }
}
