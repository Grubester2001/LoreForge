//! A PDF's outline (its bookmarks, which readers show as the table of contents), read from the
//! document catalog's `/Outlines` tree.

use std::collections::{HashMap, HashSet};

use hayro::hayro_syntax::Pdf;
use hayro::hayro_syntax::object::{
    Array, Dict, Name, Object, ObjectIdentifier, String as PdfString,
};

use super::text::decode;
use crate::toc::{Anchor, Location, TocEntry, collapse_white_space};

/// Most outline entries read, so a damaged file whose entries loop cannot run forever.
const MAX_ENTRIES: usize = 100_000;
/// Deepest name tree searched for a named destination.
const MAX_NAME_TREE_DEPTH: usize = 32;

/// The outline of `pdf`, in reading order, skipping entries that lead nowhere in the document.
/// A document without an outline, or with one that cannot be read, has none.
pub(super) fn read(pdf: &Pdf) -> Vec<TocEntry> {
    let xref = pdf.xref();
    let Some(catalog) = xref.get::<Dict<'_>>(xref.root_id()) else {
        return Vec::new();
    };
    let pages: HashMap<ObjectIdentifier, usize> = pdf
        .pages()
        .iter()
        .enumerate()
        .filter_map(|(index, page)| Some((page.raw().obj_id()?, index)))
        .collect();
    let Some(first) = catalog
        .get::<Dict<'_>>("Outlines")
        .and_then(|outlines| outlines.get::<Dict<'_>>("First"))
    else {
        return Vec::new();
    };
    let destinations = Destinations {
        catalog: &catalog,
        pages: &pages,
        pdf,
    };
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    // Depth-first, as the outline is shown: an entry, its children, then its next sibling. The
    // stack holds the next entry to visit at each depth.
    let mut stack = vec![(first, 0)];
    while let Some((item, depth)) = stack.pop() {
        // An entry seen before means the file's links loop: stop following them.
        if entries.len() >= MAX_ENTRIES || item.obj_id().is_some_and(|id| !seen.insert(id)) {
            continue;
        }
        if let Some(next) = item.get::<Dict<'_>>("Next") {
            stack.push((next, depth));
        }
        if let Some(child) = item.get::<Dict<'_>>("First") {
            stack.push((child, depth + 1));
        }
        let title = item
            .get::<PdfString<'_>>("Title")
            .map_or_else(String::new, |title| {
                collapse_white_space(&decode(title.as_bytes()))
            });
        if let Some(location) = destinations.of_item(&item) {
            entries.push(TocEntry {
                title,
                depth,
                location,
            });
        }
    }
    entries
}

/// What is needed to find where a destination leads.
struct Destinations<'a> {
    /// The document catalog, holding named destinations.
    catalog: &'a Dict<'a>,
    /// Each page's object, and its index.
    pages: &'a HashMap<ObjectIdentifier, usize>,
    /// The document.
    pdf: &'a Pdf,
}

impl Destinations<'_> {
    /// Where the outline entry `item` leads: its `/Dest`, or the destination of its `/GoTo`
    /// action.
    fn of_item(&self, item: &Dict<'_>) -> Option<Location> {
        if let Some(destination) = item.get::<Object<'_>>("Dest") {
            return self.of_destination(&destination);
        }
        let action = item.get::<Dict<'_>>("A")?;
        let kind = action.get::<Name<'_>>("S")?;
        (kind.as_str() == "GoTo")
            .then(|| action.get::<Object<'_>>("D"))
            .flatten()
            .and_then(|destination| self.of_destination(&destination))
    }

    /// Where `destination` leads: an explicit destination array, or the name of one.
    fn of_destination(&self, destination: &Object<'_>) -> Option<Location> {
        match destination {
            Object::Array(array) => self.of_array(array),
            Object::Name(name) => self.of_array(&self.named(name.as_str().as_bytes())?),
            Object::String(name) => self.of_array(&self.named(name.as_bytes())?),
            // A named destination's value may be a dictionary holding the array as `/D`.
            Object::Dict(dict) => self.of_array(&dict.get::<Array<'_>>("D")?),
            _ => None,
        }
    }

    /// Where an explicit destination `[page /XYZ left top zoom]` (or `/FitH top`, `/FitBH top`,
    /// `/FitR left bottom right top`, `/Fit`...) leads: the page, and the top of the view as a
    /// fraction of the page's height.
    fn of_array(&self, array: &Array<'_>) -> Option<Location> {
        let page = array.iter::<Dict<'_>>().next()?;
        let section = *self.pages.get(&page.obj_id()?)?;
        let mut items = array.iter::<Object<'_>>().skip(1);
        let kind = match items.next() {
            Some(Object::Name(name)) => name.as_str().to_owned(),
            _ => String::new(),
        };
        let numbers: Vec<Option<f64>> = items
            .map(|item| match item {
                Object::Number(number) => Some(number.as_f64()),
                _ => None,
            })
            .collect();
        let top = match kind.as_str() {
            "XYZ" => numbers.get(1).copied().flatten(),
            "FitH" | "FitBH" => numbers.first().copied().flatten(),
            "FitR" => numbers.get(3).copied().flatten(),
            _ => None,
        };
        let anchor = top.map_or(Anchor::Top, |top| {
            let page = &self.pdf.pages()[section];
            let crop = page.intersected_crop_box();
            let height = crop.y1 - crop.y0;
            if height <= 0.0 {
                return Anchor::Top;
            }
            // PDF heights count up from the bottom; the reader's count down from the top.
            // A fraction of a page needs no more precision than an f32 has.
            #[expect(clippy::cast_possible_truncation, reason = "see above")]
            let fraction = ((crop.y1 - top) / height).clamp(0.0, 1.0) as f32;
            Anchor::Fraction(fraction)
        });
        Some(Location { section, anchor })
    }

    /// The explicit destination named `name`: in the catalog's `/Dests` dictionary (PDF 1.1), or
    /// its `/Names` dictionary's `/Dests` name tree (PDF 1.2 and later).
    fn named(&self, name: &[u8]) -> Option<Array<'_>> {
        let value = self
            .catalog
            .get::<Dict<'_>>("Dests")
            .and_then(|dests| dests.get::<Object<'_>>(name))
            .or_else(|| {
                let tree = self
                    .catalog
                    .get::<Dict<'_>>("Names")?
                    .get::<Dict<'_>>("Dests")?;
                find_in_name_tree(&tree, name, 0)
            })?;
        match value {
            Object::Array(array) => Some(array),
            Object::Dict(dict) => dict.get::<Array<'_>>("D"),
            _ => None,
        }
    }
}

/// The value named `name` in the name tree whose node is `node`: its `/Names` array holds keys
/// and values in turn, and its `/Kids` its subtrees, each covering the keys between its
/// `/Limits`.
fn find_in_name_tree<'a>(node: &Dict<'a>, name: &[u8], depth: usize) -> Option<Object<'a>> {
    if depth > MAX_NAME_TREE_DEPTH {
        return None;
    }
    if let Some(names) = node.get::<Array<'a>>("Names") {
        let mut items = names.iter::<Object<'a>>();
        while let (Some(key), Some(value)) = (items.next(), items.next()) {
            if matches!(&key, Object::String(key) if key.as_bytes() == name) {
                return Some(value);
            }
        }
    }
    node.get::<Array<'a>>("Kids")?
        .iter::<Dict<'a>>()
        .filter(|kid| covers(kid, name))
        .find_map(|kid| find_in_name_tree(&kid, name, depth + 1))
}

/// Whether the name tree node `kid` may hold `name`: it has no `/Limits`, or `name` falls
/// between them.
fn covers(kid: &Dict<'_>, name: &[u8]) -> bool {
    let Some(limits) = kid.get::<Array<'_>>("Limits") else {
        return true;
    };
    let limits: Vec<PdfString<'_>> = limits.iter::<PdfString<'_>>().collect();
    match limits.as_slice() {
        [low, high] => low.as_bytes() <= name && name <= high.as_bytes(),
        _ => true,
    }
}
