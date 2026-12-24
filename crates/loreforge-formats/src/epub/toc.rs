//! An EPUB's table of contents: the EPUB 3 navigation document's `toc` list, or the EPUB 2 NCX
//! file's navigation map.

use std::io::{Read, Seek};

use zip::ZipArchive;

use super::entry_text;
use crate::cover::{folder_of, resolve, unquote};
use crate::toc::collapse_white_space;
use crate::tree::{Element, parse_root};

/// A table of contents entry as the book writes it, before its page is found in the spine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Link {
    /// The title, white space collapsed.
    pub(super) title: String,
    /// How deeply it is nested: 0 for the top level.
    pub(super) depth: usize,
    /// The archive name of the page it leads to.
    pub(super) page: String,
    /// The `#fragment` of the link, percent-decoded, if it has one.
    pub(super) fragment: Option<String>,
}

/// The table of contents of the EPUB `archive`: the entries of its navigation document at `nav`,
/// else (if it has none, or the list is empty) those of its NCX file at `ncx`. An unreadable
/// table of contents reads as empty, so the book can still be read.
pub(super) fn links<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    nav: Option<&str>,
    ncx: Option<&str>,
) -> Vec<Link> {
    let links = read_links(archive, nav, nav_links);
    if links.is_empty() {
        read_links(archive, ncx, ncx_links)
    } else {
        links
    }
}

/// The table of contents links in the archive entry at `path`, read by `parse`; none if there is
/// no such entry or it cannot be parsed.
fn read_links<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    path: Option<&str>,
    parse: fn(&Element, &str) -> Vec<Link>,
) -> Vec<Link> {
    let Some(path) = path else {
        return Vec::new();
    };
    entry_text(archive, path)
        .ok()
        .and_then(|text| parse_root(&text, "the table of contents").ok())
        .map_or_else(Vec::new, |root| parse(&root.element, path))
}

/// The entries of the navigation document `root`, stored in the archive at `path`: the list in
/// its `<nav epub:type="toc">` (or its first `<nav>`, if none is marked), with headings that are
/// not links left out but their entries kept at their depth.
fn nav_links(root: &Element, path: &str) -> Vec<Link> {
    let mut navs = Vec::new();
    find_all(root, "nav", &mut navs);
    let is_toc = |nav: &&&Element| {
        nav.attributes().iter().any(|(name, value)| {
            (name == "type" || name.ends_with(":type"))
                && value.split_whitespace().any(|kind| kind == "toc")
        })
    };
    let Some(nav) = navs.iter().find(is_toc).or_else(|| navs.first()) else {
        return Vec::new();
    };
    let mut links = Vec::new();
    if let Some(list) = first_named(nav, "ol") {
        walk_list(list, 0, folder_of(path), &mut links);
    }
    links
}

/// Add the entries of the navigation list `list` (`<ol>` of `<li>`) at `depth` to `links`.
fn walk_list(list: &Element, depth: usize, base: &str, links: &mut Vec<Link>) {
    for item in list
        .elements()
        .filter(|element| element.local_name() == "li")
    {
        let label = item
            .elements()
            .find(|element| matches!(element.local_name(), "a" | "span"));
        if let Some(label) = label
            && let Some(link) = label
                .attribute("href")
                .and_then(|href| link_to(&text_of(label), depth, base, href))
        {
            links.push(link);
        }
        for nested in item
            .elements()
            .filter(|element| element.local_name() == "ol")
        {
            walk_list(nested, depth + 1, base, links);
        }
    }
}

/// The entries of the NCX document `root`, stored in the archive at `path`: its `<navMap>`'s
/// `<navPoint>`s, each with the text of its `<navLabel>` and the `src` of its `<content>`.
fn ncx_links(root: &Element, path: &str) -> Vec<Link> {
    let mut links = Vec::new();
    if let Some(map) = first_named(root, "navMap") {
        walk_points(map, 0, folder_of(path), &mut links);
    }
    links
}

/// Add the `<navPoint>` children of `parent`, at `depth`, and theirs, to `links`.
fn walk_points(parent: &Element, depth: usize, base: &str, links: &mut Vec<Link>) {
    for point in parent
        .elements()
        .filter(|element| element.local_name() == "navPoint")
    {
        let title = point
            .elements()
            .find(|element| element.local_name() == "navLabel")
            .map_or_else(String::new, text_of);
        let source = point
            .elements()
            .find(|element| element.local_name() == "content")
            .and_then(|content| content.attribute("src"));
        if let Some(link) = source.and_then(|source| link_to(&title, depth, base, source)) {
            links.push(link);
        }
        walk_points(point, depth + 1, base, links);
    }
}

/// An entry titled `title` at `depth`, leading to `href` (relative to the folder `base`), or
/// `None` if the link leaves the book.
fn link_to(title: &str, depth: usize, base: &str, href: &str) -> Option<Link> {
    let (path, fragment) = href
        .split_once('#')
        .map_or((href, None), |(path, fragment)| (path, Some(fragment)));
    // A link with a scheme (`https:`, `mailto:`) leads outside the book.
    if path.contains(':') {
        return None;
    }
    Some(Link {
        title: title.to_owned(),
        depth,
        page: resolve(base, &unquote(path))?,
        fragment: fragment
            .filter(|fragment| !fragment.is_empty())
            .map(|fragment| unquote(fragment).into_owned()),
    })
}

/// The text inside `element`, white space collapsed.
fn text_of(element: &Element) -> String {
    let mut text = String::new();
    element.text_content(&mut text);
    collapse_white_space(&text)
}

/// The first element below `element` (depth first) with the local name `name`.
fn first_named<'a>(element: &'a Element, name: &str) -> Option<&'a Element> {
    element.elements().find_map(|child| {
        if child.local_name() == name {
            Some(child)
        } else {
            first_named(child, name)
        }
    })
}

/// Every element below `element` with the local name `name`, depth first, into `found`.
fn find_all<'a>(element: &'a Element, name: &str, found: &mut Vec<&'a Element>) {
    for child in element.elements() {
        if child.local_name() == name {
            found.push(child);
        }
        find_all(child, name, found);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `(title, depth, page, fragment)` of each link.
    fn summary(links: &[Link]) -> Vec<(&str, usize, &str, Option<&str>)> {
        links
            .iter()
            .map(|link| {
                (
                    link.title.as_str(),
                    link.depth,
                    link.page.as_str(),
                    link.fragment.as_deref(),
                )
            })
            .collect()
    }

    #[test]
    fn the_navigation_documents_toc_list_is_read() {
        let nav = parse_root(
            r#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
            <body>
              <nav epub:type="landmarks"><ol><li><a href="cover.xhtml">Cover</a></li></ol></nav>
              <nav epub:type="toc"><h1>Contents</h1><ol>
                <li><a href="text/one.xhtml">Chapter
                    One</a></li>
                <li><span>Part&nbsp;Two</span><ol>
                  <li><a href="text/two.xhtml#sec%201">Section 1</a></li>
                  <li><a href="https://example.com/">Elsewhere</a></li>
                </ol></li>
              </ol></nav>
            </body></html>"#,
            "the navigation document",
        )
        .expect("parse");

        let links = nav_links(&nav.element, "OEBPS/nav.xhtml");

        assert_eq!(
            summary(&links),
            [
                ("Chapter One", 0, "OEBPS/text/one.xhtml", None),
                ("Section 1", 1, "OEBPS/text/two.xhtml", Some("sec 1")),
            ]
        );
    }

    #[test]
    fn the_ncx_navigation_map_is_read() {
        let ncx = parse_root(
            r#"<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1"><navMap>
              <navPoint id="a"><navLabel><text>Book One</text></navLabel>
                <content src="../Text/part1.html"/>
                <navPoint id="b"><navLabel><text>  The Beginning </text></navLabel>
                  <content src="../Text/part1.html#start"/></navPoint>
              </navPoint>
              <navPoint id="c"><navLabel><text>Book Two</text></navLabel>
                <content src="../Text/part2.html"/></navPoint>
            </navMap></ncx>"#,
            "the NCX",
        )
        .expect("parse");

        let links = ncx_links(&ncx.element, "OEBPS/toc/toc.ncx");

        assert_eq!(
            summary(&links),
            [
                ("Book One", 0, "OEBPS/Text/part1.html", None),
                ("The Beginning", 1, "OEBPS/Text/part1.html", Some("start")),
                ("Book Two", 0, "OEBPS/Text/part2.html", None),
            ]
        );
    }
}
