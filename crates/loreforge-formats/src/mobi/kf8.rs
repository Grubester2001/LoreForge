//! Reading a KF8 book (AZW3, or the KF8 half of a joint MOBI/KF8 file) into a [`Publication`].
//!
//! The text of a KF8 book is split into flows by its `FDST` record: flow 0 is the HTML of every
//! page, the others are stylesheets and SVG pictures. Each page is a skeleton (the outline of
//! its document) followed in the text by fragments, which the fragment index says where to
//! insert into the skeleton. Links within the book are `kindle:pos:fid:XXXX:off:YYYYYYYYYY`
//! (a fragment and an offset into it, in base 32), pictures and fonts are
//! `kindle:embed:XXXX` (a resource record, counted from 1) and stylesheets are
//! `kindle:flow:XXXX`. Reading puts every page back together, turns these links into ordinary
//! ones (giving their targets `id`s) and takes the table of contents and guide from their
//! indexes.

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use memchr::memmem;
use rayon::prelude::*;
use regex::bytes::{Captures, Regex};

use super::book::{Header, read_u32};
use super::index::{Entry, Index, read_index};
use super::input::{
    Edit, FIRST_RESOURCE, Resources, apply_edits, calibre_uuid, cover, element_start, existing_id,
    id_edits, page_path, resources, spine_of, toc_links,
};
use super::palmdoc::text_of;
use crate::convert::{GuideReference, Publication, Resource};
use crate::{FormatError, ReadContext};

/// Where the KF8 header holds the `FDST` record's number.
const FDST: usize = 0xC0;
/// Where the KF8 header holds the table of contents index's record number.
const NCX_INDEX: usize = 0xF4;
/// Where the KF8 header holds the fragment index's record number.
const FRAGMENT_INDEX: usize = 0xF8;
/// Where the KF8 header holds the skeleton index's record number.
const SKELETON_INDEX: usize = 0xFC;
/// Where the KF8 header holds the guide index's record number.
const GUIDE_INDEX: usize = 0x104;
/// Links to places in the book.
static POSITION_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"kindle:pos:fid:([0-9A-Va-v]{4}):off:([0-9A-Va-v]{10})")
        .expect("valid regular expression")
});
/// Links to resources and flows, with an optional `?mime=...` query.
static RESOURCE_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"kindle:(embed|flow):([0-9A-Va-v]{4})(?:\?mime=[A-Za-z0-9+./-]*)?")
        .expect("valid regular expression")
});
/// Read the KF8 part of the book whose records are `records` and whose record 0 is `header`;
/// its KF8 header is record `base` (0 in an AZW3 file).
///
/// # Errors
///
/// [`FormatError::Invalid`] if the book's structure is damaged and [`FormatError::Unsupported`]
/// for an unknown text compression.
pub(super) fn read(
    records: &[&[u8]],
    header: &Header<'_>,
    base: usize,
    context: &ReadContext,
) -> Result<Publication, FormatError> {
    let kf8 = *records.get(base).ok_or_else(damaged)?;
    let book = Kf8 {
        records,
        base,
        header: kf8,
        resource_base: read_u32(header.data, FIRST_RESOURCE).map_or(usize::MAX, |n| n as usize),
    };

    let text = text_of(records, base)?;
    let flows = book.flows(&text);
    let (pages, fragments) = book.pages(flows.first().map_or(&text[..], |flow| flow))?;
    let resources = book.resources();
    let toc_index = book.index(NCX_INDEX)?;
    let guide_index = book.index(GUIDE_INDEX)?;

    // Every place a link, the table of contents or the guide leads to gets an id. The links
    // are found on every core; `collect` keeps them in page order, which decides the ids.
    let positions: Vec<Position> = pages
        .par_iter()
        .flat_map_iter(|page| {
            POSITION_LINK
                .captures_iter(&page.text)
                .filter_map(|captures| position_of(&captures))
        })
        .collect();
    let mut targets = Targets::default();
    for position in positions {
        targets.resolve(position, &fragments, &pages);
    }
    let toc = toc_index.as_ref().map_or_else(Vec::new, |index| {
        toc_links(index, |entry| {
            place(entry, &mut targets, &fragments, &pages)
        })
    });
    let guide = guide_index.as_ref().map_or_else(Vec::new, |index| {
        guide_references(index, &mut targets, &fragments, &pages)
    });

    let flow_files: HashMap<usize, (String, &str)> = flows
        .iter()
        .enumerate()
        .skip(1)
        .map(|(number, flow)| (number, flow_file(number, flow)))
        .collect();
    let mut publication = Publication {
        metadata: super::read::read(header, context),
        unique_identifier: calibre_uuid(header),
        cover: cover(header, &resources),
        toc,
        guide,
        ..Publication::default()
    };
    let links = Links {
        targets: &targets,
        resources: &resources,
        flow_files: &flow_files,
    };
    publication.resources = finished_documents(pages, &flows, &links);
    publication.spine = spine_of(&publication.resources);
    publication
        .resources
        .extend(resources.into_values().map(|(resource, _)| resource));
    Ok(publication)
}

/// The book's pages, then its other flows, each finished on its own core.
fn finished_documents(pages: Vec<Page>, flows: &[&[u8]], links: &Links<'_>) -> Vec<Resource> {
    let mut documents: Vec<Resource> = pages
        .into_par_iter()
        .enumerate()
        .map(|(number, page)| Resource {
            path: page_path(number),
            media_type: "application/xhtml+xml".to_owned(),
            data: finish(&page.text, links.targets.to_insert.get(&number), links),
        })
        .collect();
    let others: Vec<Resource> = flows
        .par_iter()
        .enumerate()
        .skip(1)
        .filter_map(|(number, flow)| {
            let (path, media_type) = links.flow_files.get(&number)?;
            Some(Resource {
                path: path.clone(),
                media_type: (*media_type).to_owned(),
                data: finish(flow, None, links),
            })
        })
        .collect();
    documents.extend(others);
    documents
}

/// The error for a book whose structure is damaged.
fn damaged() -> FormatError {
    FormatError::Invalid {
        format: "MOBI",
        reason: "the book's KF8 structure is damaged",
    }
}

/// The KF8 part of a book.
#[derive(Debug)]
struct Kf8<'a> {
    /// Every record of the file.
    records: &'a [&'a [u8]],
    /// The number of the KF8 header record; the KF8 header's record numbers count from it.
    base: usize,
    /// The KF8 header record.
    header: &'a [u8],
    /// The number of the first resource record, counted from the start of the file (in a joint
    /// file the KF8 part uses the resources of the MOBI part).
    resource_base: usize,
}

impl Kf8<'_> {
    /// The record the KF8 header names at `offset`, counted from the KF8 header; `None` for
    /// "none" (0xFFFFFFFF).
    fn record_number(&self, offset: usize) -> Option<usize> {
        read_u32(self.header, offset)
            .filter(|&number| number != u32::MAX)
            .map(|number| self.base + number as usize)
    }

    /// The text's flows, as the `FDST` record divides it; the whole text if there is none.
    fn flows<'text>(&self, text: &'text [u8]) -> Vec<&'text [u8]> {
        let fdst = self
            .record_number(FDST)
            .and_then(|number| self.records.get(number))
            .filter(|record| record.starts_with(b"FDST"));
        let Some(fdst) = fdst else {
            return vec![text];
        };
        let table = read_u32(fdst, 4).unwrap_or(12) as usize;
        let count = read_u32(fdst, 8).unwrap_or(0) as usize;
        // Walk the (start, end) pairs the record holds, never more than it claims: a damaged
        // count must not loop billions of times. A bad range gives an empty flow, so the flows
        // after it keep the numbers `kindle:flow` links use.
        let (pairs, _) = fdst.get(table..).unwrap_or_default().as_chunks::<8>();
        pairs
            .iter()
            .take(count)
            .map(|pair| {
                let start = read_u32(pair, 0).unwrap_or_default() as usize;
                let end = read_u32(pair, 4).unwrap_or_default() as usize;
                text.get(start..end.min(text.len())).unwrap_or_default()
            })
            .collect()
    }

    /// The index the KF8 header names at `offset`, if it names one.
    fn index(&self, offset: usize) -> Result<Option<Index>, FormatError> {
        self.record_number(offset)
            .map(|number| read_index(self.records, number))
            .transpose()
    }

    /// The pages of the book, put together from the HTML flow `html`, and where each fragment
    /// was inserted.
    fn pages(&self, html: &[u8]) -> Result<(Vec<Page>, Vec<Fragment>), FormatError> {
        let (Some(skeletons), Some(fragment_index)) =
            (self.index(SKELETON_INDEX)?, self.index(FRAGMENT_INDEX)?)
        else {
            // A book without the indexes is one page.
            return Ok((
                vec![Page {
                    text: html.to_vec(),
                }],
                Vec::new(),
            ));
        };
        // First, in order (each skeleton takes the next fragments, which follow it in the
        // text), where each page's skeleton and fragments lie.
        let mut layouts = Vec::with_capacity(skeletons.entries.len());
        let mut remaining = fragment_index.entries.iter();
        for skeleton in &skeletons.entries {
            let count = skeleton.value(1).unwrap_or(0) as usize;
            let (start, length) = match skeleton.values(6) {
                [start, length, ..] => (*start as usize, *length as usize),
                _ => return Err(damaged()),
            };
            let base = html.get(start..start + length).ok_or_else(damaged)?;
            let mut next = start + length;
            let mut pieces = Vec::with_capacity(count);
            for entry in remaining.by_ref().take(count) {
                let insert = decimal(&entry.name)
                    .and_then(|position| position.checked_sub(start))
                    .ok_or_else(damaged)?;
                let length = entry.values(6).get(1).copied().unwrap_or(0) as usize;
                pieces.push((insert, html.get(next..next + length).ok_or_else(damaged)?));
                next += length;
            }
            layouts.push((base, pieces));
        }
        // Then each page is put together on its own core.
        let assembled: Vec<(Page, Vec<usize>)> = layouts
            .par_iter()
            .map(|(base, pieces)| {
                let size = base.len() + pieces.iter().map(|(_, piece)| piece.len()).sum::<usize>();
                let mut text = Vec::with_capacity(size);
                text.extend_from_slice(base);
                let inserts = pieces
                    .iter()
                    .map(|&(insert, piece)| {
                        let insert = insert.min(text.len());
                        // `splice` replaces the empty range at `insert` with the fragment.
                        text.splice(insert..insert, piece.iter().copied());
                        insert
                    })
                    .collect();
                (Page { text }, inserts)
            })
            .collect();
        let mut pages = Vec::with_capacity(assembled.len());
        let mut fragments = Vec::with_capacity(fragment_index.entries.len());
        for (page, inserts) in assembled {
            fragments.extend(inserts.into_iter().map(|insert| Fragment {
                page: pages.len(),
                insert,
            }));
            pages.push(page);
        }
        Ok((pages, fragments))
    }

    /// The pictures and fonts among the resource records, by their number in `kindle:embed`
    /// links (counted from 1), each with its offset among the resource records.
    fn resources(&self) -> Resources {
        // In a joint file the resources end where the KF8 part starts.
        let end = if self.base > 0 {
            self.base
        } else {
            self.records.len()
        };
        resources(self.records, self.resource_base, end)
    }
}

/// A page put back together.
#[derive(Debug)]
struct Page {
    /// Its XHTML.
    text: Vec<u8>,
}

/// Where a fragment went.
#[derive(Debug, Clone, Copy)]
struct Fragment {
    /// The page it is part of.
    page: usize,
    /// Where it starts in the page.
    insert: usize,
}

/// The path and media type of flow `number` (from 1), whose text is `flow`: an SVG picture or
/// a style sheet.
fn flow_file(number: usize, flow: &[u8]) -> (String, &'static str) {
    let start = flow.trim_ascii_start();
    if start.starts_with(b"<svg") || start.starts_with(b"<?xml") {
        (format!("images/flow{number:04}.svg"), "image/svg+xml")
    } else {
        (format!("styles/flow{number:04}.css"), "text/css")
    }
}

/// The number written in decimal in `digits`.
fn decimal(digits: &[u8]) -> Option<usize> {
    std::str::from_utf8(digits).ok()?.parse().ok()
}

/// The number written in base 32 (`0`-`9`, `A`-`V`, either case) in `digits`.
fn base32(digits: &[u8]) -> Option<usize> {
    std::str::from_utf8(digits)
        .ok()
        .and_then(|text| usize::from_str_radix(text, 32).ok())
}

/// A place in the book a link names: a fragment and an offset into it.
type Position = (usize, usize);

/// The fragment and offset of a `kindle:pos` link's captures.
fn position_of(captures: &Captures<'_>) -> Option<Position> {
    Some((base32(&captures[1])?, base32(&captures[2])?))
}

/// The ids given to the places links lead to.
#[derive(Debug, Default)]
struct Targets {
    /// Each position's page and id.
    by_position: HashMap<Position, (usize, String)>,
    /// The ids to add, by page, each at an offset into the page.
    to_insert: BTreeMap<usize, BTreeMap<usize, String>>,
}

impl Targets {
    /// The page and id of `position`, giving the element there an id if it has none.
    fn resolve(
        &mut self,
        position: Position,
        fragments: &[Fragment],
        pages: &[Page],
    ) -> Option<(usize, String)> {
        if let Some(found) = self.by_position.get(&position) {
            return Some(found.clone());
        }
        let (fragment, offset) = position;
        let fragment = fragments.get(fragment)?;
        let page = pages.get(fragment.page)?;
        let at = element_start(&page.text, fragment.insert + offset);
        let id = existing_id(&page.text, at).unwrap_or_else(|| {
            let ids = self.to_insert.entry(fragment.page).or_default();
            ids.entry(at)
                .or_insert_with(|| format!("kf8pos{}_{at}", fragment.page))
                .clone()
        });
        let found = (fragment.page, id);
        self.by_position.insert(position, found.clone());
        Some(found)
    }
}

/// Where the links in a book's pages and flows lead.
#[derive(Debug)]
struct Links<'a> {
    /// The ids of the places `kindle:pos` links lead to.
    targets: &'a Targets,
    /// The pictures and fonts, by their number in `kindle:embed` links.
    resources: &'a Resources,
    /// The paths and media types of the flows after the first, by their number in
    /// `kindle:flow` links.
    flow_files: &'a HashMap<usize, (String, &'static str)>,
}

/// `text` (a page or another flow) finished in one pass, since every pass copies the whole book:
/// given the ids `ids` (by offset), its `kindle:` links made into ordinary links from its folder
/// (every page, style sheet and picture is one folder deep), and without the `aid` attributes
/// KF8 adds to elements so its fragments can find them.
fn finish(text: &[u8], ids: Option<&BTreeMap<usize, String>>, links: &Links<'_>) -> Vec<u8> {
    let mut edits = Vec::new();
    if let Some(ids) = ids {
        id_edits(text, ids, &mut edits);
    }
    link_edits(text, links, &mut edits);
    aid_edits(text, &mut edits);
    apply_edits(text, edits)
}

/// Add to `edits` the ordinary links that replace the `kindle:` links in `text`; a link to a
/// place or resource the book lacks becomes empty.
fn link_edits(text: &[u8], links: &Links<'_>, edits: &mut Vec<Edit>) {
    for captures in POSITION_LINK.captures_iter(text) {
        let whole = captures.get(0).expect("a match has a whole capture");
        let with = position_of(&captures)
            .and_then(|position| links.targets.by_position.get(&position))
            .map_or_else(Vec::new, |(page, id)| {
                format!("../{}#{id}", page_path(*page)).into_bytes()
            });
        edits.push((whole.start(), whole.end(), with));
    }
    for captures in RESOURCE_LINK.captures_iter(text) {
        let whole = captures.get(0).expect("a match has a whole capture");
        let number = base32(&captures[2]).unwrap_or(0);
        let path = if &captures[1] == b"embed" {
            links
                .resources
                .get(&number)
                .map(|(resource, _)| &resource.path)
        } else {
            links.flow_files.get(&number).map(|(path, _)| path)
        };
        let with = path.map_or_else(Vec::new, |path| format!("../{path}").into_bytes());
        edits.push((whole.start(), whole.end(), with));
    }
}

/// Add to `edits` the removal of each ` aid="..."` (or single-quoted) attribute in `text`, the
/// white space before it included. A search for the literal `aid=` is much faster than a pattern
/// starting with white space, which every space in the prose would set off.
fn aid_edits(text: &[u8], edits: &mut Vec<Edit>) {
    for found in memmem::find_iter(text, b"aid=") {
        let Some(&quote @ (b'"' | b'\'')) = text.get(found + 4) else {
            continue;
        };
        let start = text[..found]
            .iter()
            .rposition(|byte| !byte.is_ascii_whitespace())
            .map_or(0, |last| last + 1);
        // Without white space before, it is part of a longer name, such as `data-aid`.
        if start == found {
            continue;
        }
        if let Some(length) = memchr::memchr(quote, &text[found + 5..]) {
            edits.push((start, found + 5 + length + 1, Vec::new()));
        }
    }
}

/// The page and id of the place an index entry's tag 6 (fragment and offset) names.
fn place(
    entry: &Entry,
    targets: &mut Targets,
    fragments: &[Fragment],
    pages: &[Page],
) -> Option<(usize, String)> {
    let &[fragment, offset, ..] = entry.values(6) else {
        return None;
    };
    targets.resolve((fragment as usize, offset as usize), fragments, pages)
}

/// The guide in the index `index`: each entry's name is the landmark's kind, tag 1 its title
/// (a `CNCX` string) and tag 6 its place.
fn guide_references(
    index: &Index,
    targets: &mut Targets,
    fragments: &[Fragment],
    pages: &[Page],
) -> Vec<GuideReference> {
    index
        .entries
        .iter()
        .filter_map(|entry| {
            let (page, id) = place(entry, targets, fragments, pages)?;
            Some(GuideReference {
                kind: String::from_utf8_lossy(&entry.name).into_owned(),
                title: entry
                    .value(1)
                    .and_then(|address| index.strings.get(&address))
                    .cloned()
                    .unwrap_or_default(),
                path: page_path(page),
                fragment: Some(id),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobi::input::pictures;

    #[test]
    fn numbers_are_read_in_decimal_and_base_32() {
        assert_eq!(decimal(b"0000000442"), Some(442));
        assert_eq!(base32(b"000V"), Some(31));
        assert_eq!(base32(b"0010"), Some(32));
        assert_eq!(base32(b"00a1"), Some(321));
        assert_eq!(base32(b"00W1"), None);
    }

    /// Links that know `targets` and, if given, the pictures `pictures`.
    fn links<'a>(targets: &'a Targets, pictures: Option<&'a Resources>) -> Links<'a> {
        static NONE: LazyLock<Resources> = LazyLock::new(BTreeMap::new);
        static NO_FLOWS: LazyLock<HashMap<usize, (String, &str)>> = LazyLock::new(HashMap::new);
        Links {
            targets,
            resources: pictures.unwrap_or(&NONE),
            flow_files: &NO_FLOWS,
        }
    }

    #[test]
    fn finishing_adds_ids_rewrites_links_and_drops_aids_in_one_pass() {
        let pages = vec![Page {
            text: concat!(
                r#"<p aid="3" class="x">See <a href="kindle:pos:fid:0000:off:0000000000">it</a>"#,
                r#"<img data-aid='k' src="kindle:embed:0001?mime=image/jpeg"/>"#,
                r#"<a href="kindle:pos:fid:0009:off:0000000000">gone</a></p>"#
            )
            .as_bytes()
            .to_vec(),
        }];
        let fragments = [Fragment { page: 0, insert: 0 }];
        let mut targets = Targets::default();
        targets.resolve((0, 0), &fragments, &pages);
        let pictures = pictures(&["images/image0001.jpg"]);

        let ids = targets.to_insert.get(&0);
        let text = finish(&pages[0].text, ids, &links(&targets, Some(&pictures)));

        assert_eq!(
            String::from_utf8_lossy(&text),
            concat!(
                r#"<p id="kf8pos0_0" class="x">See <a href="../text/part0000.xhtml#kf8pos0_0">"#,
                r#"it</a><img data-aid='k' src="../images/image0001.jpg"/><a href="">gone</a></p>"#
            )
        );
    }

    #[test]
    fn targets_reuse_ids_and_add_them_where_missing() {
        let pages = vec![Page {
            text: b"<body><p id='first'>A</p><p>B</p>text</body>".to_vec(),
        }];
        let fragments = [Fragment { page: 0, insert: 6 }];
        let mut targets = Targets::default();

        let first = targets.resolve((0, 0), &fragments, &pages);
        let second = targets.resolve((0, 19), &fragments, &pages);
        let third = targets.resolve((0, 27), &fragments, &pages);
        let text = finish(
            &pages[0].text,
            targets.to_insert.get(&0),
            &links(&targets, None),
        );

        assert_eq!(first, Some((0, "first".to_owned())));
        assert_eq!(second, Some((0, "kf8pos0_25".to_owned())));
        assert_eq!(third, Some((0, "kf8pos0_33".to_owned())));
        assert_eq!(
            String::from_utf8_lossy(&text),
            "<body><p id='first'>A</p><p id=\"kf8pos0_25\">B</p><a id=\"kf8pos0_33\"></a>text</body>"
        );
    }
}
