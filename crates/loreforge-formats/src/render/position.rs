//! Places in a page's text that survive laying the page out again, as at another window size or
//! text size: bookmarks are kept as these.
//!
//! A place is written as the in-document part of an EPUB Canonical Fragment Identifier (CFI),
//! the standard way to point into an EPUB's text: a path of steps from the root element down to
//! a run of text, and a character offset into that run. In `/4/2/1:10` the even steps choose
//! element children (`/4` is the second element child, the `<body>`; `/2` its first element
//! child) and the odd last step chooses the run of text after that many elements (`/1` is the
//! text before the first one); `:10` is ten characters in, counted in UTF-16 units as the
//! standard says. Assertions in brackets (`/4[body01]`) are accepted and ignored.
//!
//! The text laid out on screen is not the page's text verbatim (white space is collapsed, case
//! may be transformed), so places are moved between the two through the engine's own map
//! between them, and a place shown is the start of the line holding it.

use blitz_dom::node::TextLayout;
use blitz_dom::{BaseDocument, Node, NodeId};
use parley_web::Affinity;

use super::LaidOutPage;

/// Most characters of a line kept as the excerpt of a place.
const EXCERPT_CHARS: usize = 80;

/// A place at the top of the window, as [`LaidOutPage::place_at`] finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// The place, as a CFI path within the page (see the module documentation).
    pub path: String,
    /// The start of the text there, white space collapsed, for naming the place.
    pub excerpt: String,
}

/// A line of laid-out text, in CSS pixels from the top of the page.
pub(super) struct Line<'page> {
    /// The top of the line box.
    pub(super) top: f64,
    /// The bottom of the line box.
    pub(super) bottom: f64,
    /// The inline formatting context the line belongs to.
    pub(super) root: NodeId,
    /// Its text layout.
    pub(super) layout: &'page TextLayout,
    /// Where the line's text starts and ends in `layout.text`, in bytes.
    text: std::ops::Range<usize>,
}

impl LaidOutPage {
    /// The place at the top of the window scrolled down `scroll` device pixels: the start of the
    /// first line of text at least half of which is below the window's top.
    ///
    /// # Arguments
    ///
    /// * `scroll` - How far the window is scrolled, in device pixels.
    ///
    /// # Returns
    ///
    /// The place and an excerpt of the text there, or `None` if no text is shown at or below
    /// that point (a page of pictures, or past the last line).
    #[must_use]
    pub fn place_at(&self, scroll: u32) -> Option<Place> {
        let top = f64::from(scroll) / f64::from(self.window.scale);
        // Going by the middle of each line, a line less than half shown is scrolled past, and
        // line boxes that overlap a little (a superscript enlarges one) do not count as shown.
        // The line nearest the top wins; side by side lines (columns) are rare in books.
        let line = self
            .lines()
            .filter(|line| line.top.midpoint(line.bottom) > top)
            .min_by(|first, second| first.top.total_cmp(&second.top))?;
        let (node, offset) = line
            .layout
            .offset_map
            .source_position(line.text.start, Affinity::Downstream)?;
        let path = path_of(&self.document, NodeId::from_u64(node), offset)?;
        let excerpt = line
            .layout
            .text
            .get(line.text.clone())
            .map_or_else(String::new, excerpt);
        Some(Place { path, excerpt })
    }

    /// Where the place `path` (a CFI path within the page, see the module documentation) is
    /// shown: the top of the line holding it, in device pixels from the top of the page.
    ///
    /// # Arguments
    ///
    /// * `path` - The place, as [`Self::place_at`] gives it.
    ///
    /// # Returns
    ///
    /// The offset, or `None` if the page has no such place (the book changed, or the path is
    /// malformed).
    #[must_use]
    pub fn place_offset(&self, path: &str) -> Option<u32> {
        let (node, offset) = resolve(&self.document, path)?;
        self.point_offset(node, offset)
    }

    /// The top of the line holding byte `offset` of the text node `node`, in device pixels from
    /// the top of the page; for an element, the top of its box.
    pub(super) fn point_offset(&self, node: NodeId, offset: usize) -> Option<u32> {
        let Some((root, layout)) = self.inline_root_of(node) else {
            // An element, or text the engine did not lay out: its box stands in.
            return self.offset_of(node);
        };
        let at = layout.offset_map.layout_offset(node.as_u64(), offset)?;
        let (_, origin) = self.content_origin(root, layout)?;
        let scale = f64::from(layout.layout.scale());
        // The last line starting at or before the offset holds it.
        let line_top = layout
            .layout
            .lines()
            .take_while(|line| line.text_range().start <= at)
            .last()
            .map_or(0.0, |line| {
                f64::from(line.metrics().block_min_coord) / scale
            });
        Some(self.to_device(origin + line_top))
    }

    /// Every line of laid-out text in the page, in no particular order.
    pub(super) fn lines(&self) -> impl Iterator<Item = Line<'_>> {
        self.document
            .tree()
            .iter()
            .filter_map(|(id, node)| {
                let layout = node.element_data()?.inline_layout_data.as_deref()?;
                Some((id, self.content_origin(id, layout)?.1, layout))
            })
            .flat_map(|(root, origin, layout)| {
                let scale = f64::from(layout.layout.scale());
                // `move` copies `origin` and `scale` into the closure, which outlives this call.
                layout.layout.lines().map(move |line| {
                    let metrics = line.metrics();
                    Line {
                        top: origin + f64::from(metrics.block_min_coord) / scale,
                        bottom: origin + f64::from(metrics.block_max_coord) / scale,
                        root,
                        layout,
                        text: line.text_range(),
                    }
                })
            })
    }

    /// Where the lines of the inline formatting context `root` (whose text layout is `layout`)
    /// are measured from: the left and top, in CSS pixels from the top left of the page; `None`
    /// if it has no box.
    pub(super) fn content_origin(&self, root: NodeId, layout: &TextLayout) -> Option<(f64, f64)> {
        let rect = self
            .document
            .get_client_bounding_rect(root)
            .filter(|rect| rect.width > 0.0 || rect.height > 0.0)?;
        let node = self.document.get_node(root)?;
        let border_box = node.final_layout();
        let left = border_box.border.left + border_box.padding.left;
        let top = border_box.border.top + border_box.padding.top + layout.block_offset;
        // The rectangle is relative to the current scroll position.
        let scroll = self.document.viewport_scroll();
        Some((
            rect.x + scroll.x + f64::from(left),
            rect.y + scroll.y + f64::from(top),
        ))
    }

    /// The inline formatting context that laid out `node` (a text node, or an element laid out
    /// within a line of text, such as a picture or a line break), and its text layout.
    pub(super) fn inline_root_of(&self, node: NodeId) -> Option<(NodeId, &TextLayout)> {
        let key = node.as_u64();
        let mut current = self.document.get_node(node)?;
        loop {
            // Text in a block beside other blocks is laid out by an anonymous block, which is
            // the text's layout parent but not its parent in the document.
            let next = current.layout_parent.get().or(current.parent)?;
            current = self.document.get_node(next)?;
            let layout = current
                .element_data()
                .and_then(|element| element.inline_layout_data.as_deref());
            if let Some(layout) =
                layout.filter(|layout| layout.offset_map.layout_range(key).is_some())
            {
                return Some((current.id, layout));
            }
        }
    }
}

/// The start of `line`, white space collapsed, at most [`EXCERPT_CHARS`] characters, with `...`
/// where it was cut.
fn excerpt(line: &str) -> String {
    let collapsed = crate::toc::collapse_white_space(line);
    match collapsed.char_indices().nth(EXCERPT_CHARS) {
        Some((cut, _)) => format!("{}...", collapsed[..cut].trim_end()),
        None => collapsed,
    }
}

/// Whether `node` is an element (and so counted by the even steps of a path).
fn is_element(document: &BaseDocument, node: NodeId) -> bool {
    document
        .get_node(node)
        .is_some_and(|node| node.element_data().is_some())
}

/// The CFI path within the page of byte `offset` of the text node `node`, or of the element
/// `node`; `None` if `node` is not below the root element or `offset` is not in its text.
pub(super) fn path_of(document: &BaseDocument, node: NodeId, offset: usize) -> Option<String> {
    let root = document.root_element().id;
    let target = document.get_node(node)?;
    let (mut current, tail) = match target.text_data() {
        Some(text) => {
            let parent = document.get_node(target.parent?)?;
            let before = parent.children.iter().take_while(|&&child| child != node);
            // Elements before the text, and the text of the run before it.
            let (mut elements, mut units) = (0, 0);
            for &sibling in before {
                if is_element(document, sibling) {
                    elements += 1;
                    units = 0;
                } else if let Some(text) = document.get_node(sibling).and_then(Node::text_data) {
                    units += text.content.encode_utf16().count();
                }
            }
            units += text.content.get(..offset)?.encode_utf16().count();
            (parent.id, format!("/{}:{units}", 2 * elements + 1))
        }
        None => (node, String::new()),
    };
    let mut steps = Vec::new();
    while current != root {
        let parent = document.get_node(document.get_node(current)?.parent?)?;
        let index = parent
            .children
            .iter()
            .filter(|&&child| is_element(document, child))
            .position(|&child| child == current)?;
        steps.push(2 * (index + 1));
        current = parent.id;
    }
    let mut path = String::with_capacity(steps.len() * 3 + tail.len());
    for step in steps.iter().rev() {
        path.push('/');
        path.push_str(&step.to_string());
    }
    path.push_str(&tail);
    Some(path)
}

/// The text node and byte offset into its text that the CFI path `path` names, or the element
/// it names (with offset 0) when it ends at an element or at a run with no text.
pub(super) fn resolve(document: &BaseDocument, path: &str) -> Option<(NodeId, usize)> {
    let (steps, units) = match path.rsplit_once(':') {
        Some((steps, units)) => (steps, units.parse::<usize>().ok()?),
        None => (path, 0),
    };
    let mut current = document.root_element();
    let mut steps = steps.strip_prefix('/')?.split('/').peekable();
    while let Some(step) = steps.next() {
        // A step may carry an assertion, `4[id]`, which is not needed to find the node.
        let number: usize = step.split('[').next()?.parse().ok()?;
        let elements = current
            .children
            .iter()
            .filter(|&&child| is_element(document, child));
        if number.is_multiple_of(2) {
            let child = elements.copied().nth((number / 2).checked_sub(1)?)?;
            current = document.get_node(child)?;
            continue;
        }
        // A run of text ends a path.
        if steps.peek().is_some() {
            return None;
        }
        return Some(text_in_run(document, current, number / 2, units));
    }
    Some((current.id, 0))
}

/// The text node and byte offset `units` UTF-16 units into the run of text after the first
/// `elements` element children of `parent`; the end of the run if it is shorter, and `parent`
/// itself if the run has no text.
fn text_in_run(
    document: &BaseDocument,
    parent: &Node,
    elements: usize,
    mut units: usize,
) -> (NodeId, usize) {
    let mut seen = 0;
    let mut last = None;
    for &child in &parent.children {
        if is_element(document, child) {
            seen += 1;
            if seen > elements {
                break;
            }
            continue;
        }
        let Some(text) = document.get_node(child).and_then(Node::text_data) else {
            continue;
        };
        if seen < elements {
            continue;
        }
        let mut counted = 0;
        for (byte, character) in text.content.char_indices() {
            if counted >= units {
                return (child, byte);
            }
            counted += character.len_utf16();
        }
        if counted >= units {
            return (child, text.content.len());
        }
        units -= counted;
        last = Some((child, text.content.len()));
    }
    last.unwrap_or((parent.id, 0))
}

#[cfg(test)]
mod tests {
    use blitz_dom::DocumentConfig;

    use super::*;

    /// The document of the XHTML page with this `<body>`.
    fn document(body: &str) -> BaseDocument {
        let page = format!(
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>T</title></head><body>{body}</body></html>"#
        );
        super::super::parse(page.as_bytes(), "c.xhtml", DocumentConfig::default())
    }

    /// The text node whose text is `content`.
    fn text_node(document: &BaseDocument, content: &str) -> NodeId {
        document
            .tree()
            .iter()
            .find(|(_, node)| node.text_data().is_some_and(|text| text.content == content))
            .map(|(id, _)| id)
            .expect("the text node is in the page")
    }

    #[test]
    fn a_point_in_text_is_written_as_a_cfi_path() {
        let page = document("<p>One</p><p>Two <b>bold</b> three</p>");
        let three = text_node(&page, " three");
        // body is /4; the second <p> is /4; " three" is the run after its one element, /3;
        // "Two " counts toward the run only before <b>, so the offset starts at " three".
        assert_eq!(path_of(&page, three, 3), Some("/4/4/3:3".to_owned()));
        let one = text_node(&page, "One");
        assert_eq!(path_of(&page, one, 0), Some("/4/2/1:0".to_owned()));
    }

    #[test]
    fn a_path_leads_back_to_its_point() {
        let page = document("<p>One</p><p>Two <b>bold</b> three</p>");
        let three = text_node(&page, " three");
        assert_eq!(resolve(&page, "/4/4/3:3"), Some((three, 3)));
        assert_eq!(
            resolve(&page, "/4[body]/4/3:3"),
            Some((three, 3)),
            "assertions ignored"
        );
        let path = path_of(&page, three, 4).expect("a path");
        assert_eq!(resolve(&page, &path), Some((three, 4)));
    }

    #[test]
    fn offsets_count_utf16_units() {
        let page = document("<p>\u{1F600}ab</p>");
        let text = text_node(&page, "\u{1F600}ab");
        // The emoji is 4 bytes in UTF-8 and 2 units in UTF-16.
        assert_eq!(path_of(&page, text, 5), Some("/4/2/1:3".to_owned()));
        assert_eq!(resolve(&page, "/4/2/1:3"), Some((text, 5)));
    }

    #[test]
    fn paths_to_elements_and_past_the_end_still_resolve() {
        let page = document("<p>One</p><p>Two</p>");
        let second = resolve(&page, "/4/4").expect("an element");
        assert!(is_element(&page, second.0));
        let two = text_node(&page, "Two");
        assert_eq!(
            resolve(&page, "/4/4/1:99"),
            Some((two, 3)),
            "clamped to the end"
        );
    }

    #[test]
    fn malformed_or_missing_paths_resolve_to_nothing() {
        let page = document("<p>One</p>");
        assert_eq!(resolve(&page, ""), None);
        assert_eq!(resolve(&page, "/4/x"), None);
        assert_eq!(resolve(&page, "/4/20/1:0"), None, "no 10th element");
        assert_eq!(resolve(&page, "/4/1:0/2"), None, "text must end a path");
        assert_eq!(resolve(&page, "/0"), None);
    }

    #[test]
    fn long_excerpts_are_cut_at_a_character_boundary() {
        let line = "\u{e9}".repeat(100);
        let cut = excerpt(&line);
        assert!(cut.ends_with("..."));
        assert_eq!(cut.chars().count(), EXCERPT_CHARS + 3);
        assert_eq!(excerpt("  short\n line "), "short line");
    }
}
