//! Where an OPF package document says its cover is, following Calibre's two readers.
//!
//! Calibre reads EPUB 2 packages (and the packages of TXTZ and HTMLZ archives) with its
//! lenient OPF 2 reader, which matches element names by substring and in any case and
//! percent-decodes manifest and guide links. EPUB 3 packages go through its OPF 3 reader, which
//! matches names exactly in the OPF namespace and takes links as written.

use std::borrow::Cow;

use super::unquote;
use crate::tree::{Element, Root};

/// The OPF namespace.
const OPF_NS: &str = "http://www.idpf.org/2007/opf";
/// Media types the OPF 2 reader accepts for a guide's cover image.
const GUIDE_IMAGE_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/jpg", "image/gif"];
/// Media types of a first spine item the OPF 2 reader takes as an EPUB 3 cover.
const SPINE_IMAGE_TYPES_2: [&str; 4] = ["image/jpeg", "image/jpg", "image/png", "image/webp"];
/// Media types of a first spine item the OPF 3 reader takes as the cover (compared exactly).
const SPINE_IMAGE_TYPES_3: [&str; 3] = ["image/jpeg", "image/webp", "image/png"];

/// Whether `name` contains `part`, ignoring ASCII case, as Calibre's `re:match(name(), part,
/// "i")` tests it.
fn name_has(name: &str, part: &str) -> bool {
    name.len() >= part.len()
        && name
            .as_bytes()
            .windows(part.len())
            .any(|window| window.eq_ignore_ascii_case(part.as_bytes()))
}

/// Whether a manifest item's media type allows it as a raster cover: present, and naming
/// neither XML nor HTML.
fn raster_type(item: &Element) -> bool {
    item.attribute("media-type")
        .is_some_and(|kind| !kind.is_empty() && !kind.contains("xml") && !kind.contains("html"))
}

/// The major version of a package, as Calibre's `parse_opf_version` reads its `version`
/// attribute: the number before the first dot, 2 when that is not a number.
pub(crate) fn major_version(root: &Root) -> u32 {
    root.element
        .attribute("version")
        .and_then(|version| version.split('.').next()?.trim().parse().ok())
        .unwrap_or(2)
}

/// The elements below `element` (not `element` itself) in document order.
fn descendants(element: &Element) -> Vec<&Element> {
    let mut found = Vec::new();
    element.visit_descendants(&mut |child, _| found.push(child));
    found
}

/// A package read with Calibre's lenient OPF 2 rules.
#[derive(Debug)]
pub(crate) struct Lenient<'doc> {
    root: &'doc Element,
    /// The manifest items, links percent-decoded.
    items: Vec<Item<'doc>>,
}

/// A manifest item and its percent-decoded link.
#[derive(Debug)]
struct Item<'doc> {
    element: &'doc Element,
    href: Cow<'doc, str>,
}

impl<'doc> Lenient<'doc> {
    /// Read `root` with the OPF 2 rules.
    pub(crate) fn new(root: &'doc Root) -> Self {
        let root = &root.element;
        let items = children_of_named(root, "manifest", "item")
            .into_iter()
            // A missing link reads as empty, as Calibre rewrites it.
            .map(|element| Item {
                element,
                href: unquote(element.attribute("href").unwrap_or_default()),
            })
            .collect();
        Self { root, items }
    }

    /// The package's raster cover link (Calibre's `OPF.raster_cover`): the manifest item a
    /// `<meta name="cover">` names by id (or by link), else, in an OPF 3 package with no such
    /// meta, the item with the `cover-image` property or a first spine item that is an image.
    pub(crate) fn raster_cover(&self, version: u32) -> Option<&str> {
        let metadata = descendants(self.root)
            .into_iter()
            .find(|element| name_has(&element.name, "metadata"));
        let cover_meta = metadata.and_then(|metadata| {
            descendants(metadata).into_iter().find(|element| {
                name_has(&element.name, "meta")
                    && element
                        .attribute("name")
                        .is_some_and(|name| name_has(name, "cover"))
                    && element.attribute("content").is_some()
            })
        });
        if let Some(meta) = cover_meta {
            let wanted = meta.attribute("content").unwrap_or_default();
            let by_id = self.items.iter().find(|item| {
                item.element.attribute("id") == Some(wanted) && raster_type(item.element)
            });
            let by_href = || {
                self.items
                    .iter()
                    .find(|item| item.href == wanted && raster_type(item.element))
            };
            return by_id.or_else(by_href).map(|item| item.href.as_ref());
        }
        if version >= 3 {
            return self.epub3_raster_cover();
        }
        None
    }

    /// The OPF 2 reader's EPUB 3 cover: an item with the `cover-image` property, else the first
    /// spine item if it is a JPEG, PNG or WebP image.
    fn epub3_raster_cover(&self) -> Option<&str> {
        let with_property = self.items.iter().find(|item| {
            let properties = item.element.attribute("properties").unwrap_or_default();
            properties
                .to_lowercase()
                .split_whitespace()
                .any(|property| property == "cover-image")
                && raster_type(item.element)
        });
        if let Some(item) = with_property {
            return Some(&item.href);
        }
        let first = self.spine().into_iter().next()?;
        let idref = first.attribute("idref").unwrap_or_default();
        // Later items with the same id replace earlier ones, as in Calibre's id map.
        let item = self
            .items
            .iter()
            .rev()
            .find(|item| item.element.attribute("id").unwrap_or_default() == idref)?;
        let kind = item.element.attribute("media-type")?;
        SPINE_IMAGE_TYPES_2
            .contains(&kind.to_lowercase().as_str())
            .then_some(item.href.as_ref())
    }

    /// The spine's item references.
    fn spine(&self) -> Vec<&'doc Element> {
        children_of_named(self.root, "spine", "itemref")
    }

    /// The links (percent-decoded) of the spine's items in reading order, skipping references to
    /// items that are missing or have no link; the last manifest item with an id wins.
    #[cfg(feature = "render")]
    pub(crate) fn spine_links(&self) -> Vec<&str> {
        self.spine_entries()
            .into_iter()
            .map(|(href, _)| href)
            .collect()
    }

    /// The spine as [`Lenient::spine_links`] reads it, each link with whether its reference is
    /// linear (anything but `linear="no"`, in any case).
    pub(crate) fn spine_entries(&self) -> Vec<(&str, bool)> {
        self.spine()
            .into_iter()
            .filter_map(|reference| {
                let idref = reference.attribute("idref")?;
                let item = self
                    .items
                    .iter()
                    .rev()
                    .find(|item| item.element.attribute("id") == Some(idref))?;
                let linear = !reference
                    .attribute("linear")
                    .is_some_and(|linear| linear.trim().eq_ignore_ascii_case("no"));
                Some((item.href.as_ref(), linear))
            })
            .filter(|(href, _)| !href.is_empty())
            .collect()
    }

    /// The manifest items with a link, in order: each link (percent-decoded) with the item's
    /// media type, if it gives one.
    pub(crate) fn manifest(&self) -> impl Iterator<Item = (&str, Option<&str>)> {
        self.items
            .iter()
            .filter(|item| !item.href.is_empty())
            .map(|item| (item.href.as_ref(), item.element.attribute("media-type")))
    }

    /// The guide's references with a type and link, in order: each as `(type, title, link)`,
    /// the link percent-decoded and the title empty when missing.
    pub(crate) fn guide(&self) -> Vec<(&'doc str, &'doc str, Cow<'doc, str>)> {
        descendants(self.root)
            .into_iter()
            .filter(|element| element.local == "guide")
            .flat_map(Element::elements)
            .filter(|reference| reference.local == "reference")
            .filter_map(|reference| {
                let kind = reference
                    .attribute("type")
                    .filter(|kind| !kind.is_empty())?;
                let href = reference
                    .attribute("href")
                    .filter(|href| !href.is_empty())?;
                Some((
                    kind,
                    reference.attribute("title").unwrap_or_default(),
                    unquote(href),
                ))
            })
            .collect()
    }

    /// The link of the EPUB 3 navigation document: the manifest item with the `nav` property.
    pub(crate) fn nav_link(&self) -> Option<&str> {
        self.items
            .iter()
            .find(|item| {
                item.element
                    .attribute("properties")
                    .unwrap_or_default()
                    .split_whitespace()
                    .any(|property| property.eq_ignore_ascii_case("nav"))
            })
            .map(|item| item.href.as_ref())
            .filter(|href| !href.is_empty())
    }

    /// The link of the EPUB 2 table of contents (NCX): the manifest item the spine's `toc`
    /// attribute names, else the first item of the NCX media type.
    pub(crate) fn ncx_link(&self) -> Option<&str> {
        let named = descendants(self.root)
            .into_iter()
            .find(|element| name_has(&element.name, "spine"))
            .and_then(|spine| spine.attribute("toc"))
            .and_then(|id| {
                self.items
                    .iter()
                    .find(|item| item.element.attribute("id") == Some(id))
            });
        named
            .or_else(|| {
                self.items.iter().find(|item| {
                    item.element
                        .attribute("media-type")
                        .is_some_and(|kind| kind.eq_ignore_ascii_case("application/x-dtbncx+xml"))
                })
            })
            .map(|item| item.href.as_ref())
            .filter(|href| !href.is_empty())
    }

    /// The link of the first spine item (Calibre's `OPF.first_spine_item`), if its manifest
    /// item has one.
    pub(crate) fn first_spine_item(&self) -> Option<&str> {
        let first = self.spine().into_iter().next()?;
        let idref = first.attribute("idref").unwrap_or_default();
        self.items
            .iter()
            .find(|item| item.element.attribute("id") == Some(idref))
            .map(|item| item.href.as_ref())
            .filter(|href| !href.is_empty())
    }

    /// The links of the guide's cover references, percent-decoded, in order.
    pub(crate) fn guide_covers(&self) -> Vec<Cow<'doc, str>> {
        descendants(self.root)
            .into_iter()
            .filter(|element| element.local == "guide")
            .flat_map(Element::elements)
            .filter(|reference| {
                reference.local == "reference"
                    && reference
                        .attribute("type")
                        .is_some_and(|kind| name_has(kind, "cover"))
            })
            .filter_map(|reference| reference.attribute("href").map(unquote))
            .collect()
    }

    /// The link of the first guide cover whose manifest item is a PNG, JPEG or GIF image with an
    /// id (Calibre's `OPF.guide_raster_cover`).
    pub(crate) fn guide_raster_cover(&self) -> Option<&str> {
        self.guide_covers()
            .iter()
            .filter(|href| !href.is_empty())
            .find_map(|href| {
                // Calibre maps links to items; a later item with the same link wins.
                let item = self.items.iter().rev().find(|item| item.href == **href)?;
                let kind = item.element.attribute("media-type")?.to_lowercase();
                let has_id = item
                    .element
                    .attribute("id")
                    .is_some_and(|id| !id.is_empty());
                (has_id && GUIDE_IMAGE_TYPES.contains(&kind.as_str())).then_some(item.href.as_ref())
            })
    }

    /// The `content` of every `<meta name="cover">` anywhere in the document, in order.
    pub(crate) fn cover_meta_contents(&self) -> Vec<&'doc str> {
        descendants(self.root)
            .into_iter()
            .filter(|element| element.local == "meta" && element.attribute("name") == Some("cover"))
            .filter_map(|element| element.attribute("content"))
            .collect()
    }

    /// The text of the first `<cover-relpath-from-base>` (no namespace) that has some, as
    /// Calibre's TXTZ output names its cover.
    pub(crate) fn cover_relpath(&self) -> Option<String> {
        descendants(self.root)
            .into_iter()
            .filter(|element| {
                element.namespace.is_none() && element.local == "cover-relpath-from-base"
            })
            .find_map(|element| {
                let mut text = String::new();
                element.text_content(&mut text);
                (!text.is_empty()).then_some(text)
            })
    }
}

/// The children named like `child` of every element named like `parent` below `root`, in
/// document order, names matched as Calibre's OPF 2 reader matches them.
fn children_of_named<'doc>(root: &'doc Element, parent: &str, child: &str) -> Vec<&'doc Element> {
    descendants(root)
        .into_iter()
        .filter(|element| name_has(&element.name, parent))
        .flat_map(Element::elements)
        .filter(|element| name_has(&element.name, child))
        .collect()
}

/// The children of the package element in the OPF namespace named `parent`, and their children
/// in the OPF namespace named `child`.
fn opf_children<'doc>(root: &'doc Element, parent: &str, child: &str) -> Vec<&'doc Element> {
    root.elements()
        .filter(|element| element.is(OPF_NS, parent))
        .flat_map(Element::elements)
        .filter(|element| element.is(OPF_NS, child))
        .collect()
}

/// A manifest item's link if its media type allows a raster cover.
fn raster_href(item: &Element) -> Option<&str> {
    raster_type(item)
        .then(|| item.attribute("href"))
        .flatten()
        .filter(|href| !href.is_empty())
}

/// The raster cover link of an OPF 3 package (Calibre's `read_raster_cover`): the item with the
/// `cover-image` property, else the item a `<meta name="cover">` names, else the first spine
/// item if it is a JPEG, WebP or PNG image.
pub(crate) fn epub3_raster_cover(root: &Root) -> Option<&str> {
    let root = &root.element;
    let items = opf_children(root, "manifest", "item");
    let mut with_property = items.iter().copied().filter_map(|item| {
        let properties = item.attribute("properties")?.to_lowercase();
        properties
            .split_whitespace()
            .any(|property| property == "cover-image")
            .then(|| raster_href(item))
            .flatten()
    });
    if let Some(href) = with_property.next() {
        return Some(href);
    }
    // Only items with an id, link and media type are mapped; a later id replaces an earlier one.
    let by_id = |id: &str| {
        items.iter().rev().copied().find(|item| {
            item.attribute("id") == Some(id)
                && item.attribute("href").is_some()
                && item.attribute("media-type").is_some()
        })
    };
    let from_meta = opf_children(root, "metadata", "meta")
        .into_iter()
        .filter(|meta| meta.attribute("name") == Some("cover"))
        .filter_map(|meta| meta.attribute("content"))
        .find_map(|id| raster_href(by_id(id)?));
    if from_meta.is_some() {
        return from_meta;
    }
    let first = opf_children(root, "spine", "itemref").into_iter().next()?;
    let item = by_id(first.attribute("idref")?)?;
    let kind = item.attribute("media-type")?;
    SPINE_IMAGE_TYPES_3
        .contains(&kind)
        .then(|| raster_href(item))
        .flatten()
}

/// The link of the first spine item of an OPF 3 package (Calibre's OPF 3 `first_spine_item`):
/// the first item reference that names a manifest item decides, even if that item has no link.
pub(crate) fn epub3_first_spine_item(root: &Root) -> Option<&str> {
    let root = &root.element;
    let items = opf_children(root, "manifest", "item");
    opf_children(root, "spine", "itemref")
        .into_iter()
        .filter_map(|reference| reference.attribute("idref"))
        .find_map(|idref| {
            items
                .iter()
                .find(|item| item.attribute("id") == Some(idref))
        })
        .and_then(|item| item.attribute("href"))
        .filter(|href| !href.is_empty())
}
