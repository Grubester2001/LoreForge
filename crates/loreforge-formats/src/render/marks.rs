//! Marking text in a laid-out page: choosing text with the pointer, and the outline of a range
//! of text, as selections and highlights are shown.
//!
//! The ends of a range are places in the text (see [`super::position`]), so a highlight saved
//! at one window or text size is outlined again at another.

use std::cmp::Ordering;

use blitz_dom::NodeId;
use parley::{Cursor, Selection as TextRange};
use parley_web::Affinity;

use super::LaidOutPage;
use super::position::{path_of, resolve};

/// A rectangle of marked text, in device pixels from the top left of the page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextRect {
    /// The left edge.
    pub left: f32,
    /// The top edge.
    pub top: f32,
    /// The width.
    pub width: f32,
    /// The height.
    pub height: f32,
}

/// Text chosen in a page, as [`LaidOutPage::select`] finds it.
#[derive(Debug, Clone, PartialEq)]
pub struct Selection {
    /// Where it starts, as a place in the text (see [`super::Place`]).
    pub start: String,
    /// Where it ends, as a place in the text.
    pub end: String,
    /// The text chosen, blocks separated by spaces.
    pub text: String,
    /// Its outline: a rectangle for each line of it.
    pub rects: Vec<TextRect>,
}

/// A point in laid-out text: an inline formatting context and a byte offset into its text.
type LayoutPoint = (NodeId, usize);

impl LaidOutPage {
    /// The text between two points of the page, as a reader chooses it by dragging from `from`
    /// to `to`, in either direction.
    ///
    /// # Arguments
    ///
    /// * `from` - Where the drag started, `[x, y]` in device pixels from the page's top left.
    /// * `to` - Where it is now, likewise.
    ///
    /// # Returns
    ///
    /// The text chosen, or `None` if either point is not over text or no text lies between.
    pub fn select(&mut self, from: [f32; 2], to: [f32; 2]) -> Option<Selection> {
        let anchor = self.text_point_at(from)?;
        let focus = self.text_point_at(to)?;
        self.document
            .set_text_selection(anchor.0, anchor.1, focus.0, focus.1);
        let ranges = self.document.get_text_selection_ranges();
        let text = self.document.get_selected_text();
        // The engine would draw its own selection over the page; this one is drawn by the caller.
        self.document.clear_text_selection();
        let (&(first, start, _), &(last, _, end)) = (ranges.first()?, ranges.last()?);
        Some(Selection {
            start: self.path_at((first, start), Affinity::Downstream)?,
            end: self.path_at((last, end), Affinity::Upstream)?,
            text: text?,
            rects: self.outline(&ranges),
        })
    }

    /// The outline of the text from place `start` to place `end` (as [`Self::select`] gives
    /// them): a rectangle for each line of it.
    ///
    /// # Returns
    ///
    /// The rectangles, none if either place is not in the page.
    pub fn outline_range(&mut self, start: &str, end: &str) -> Vec<TextRect> {
        let (Some(anchor), Some(focus)) = (self.layout_point(start), self.layout_point(end)) else {
            return Vec::new();
        };
        self.document
            .set_text_selection(anchor.0, anchor.1, focus.0, focus.1);
        let ranges = self.document.get_text_selection_ranges();
        self.document.clear_text_selection();
        self.outline(&ranges)
    }

    /// The laid-out text under `point`, `[x, y]` in device pixels from the page's top left; off
    /// the text (in a margin, or between paragraphs) the nearest line's, as a text editor
    /// chooses text dragged past.
    fn text_point_at(&self, point: [f32; 2]) -> Option<LayoutPoint> {
        let scale = f64::from(self.window.scale);
        let (x, y) = (f64::from(point[0]) / scale, f64::from(point[1]) / scale);
        let scroll = self.document.viewport_scroll().y;
        // The engine hit-tests in CSS pixels relative to the window; points are a few thousand
        // pixels at most, well within f32.
        #[expect(clippy::cast_possible_truncation, reason = "see above")]
        if let Some(found) = self
            .document
            .find_text_position(x as f32, (y - scroll) as f32)
        {
            return Some(found);
        }
        let distance = |top: f64, bottom: f64| {
            if y < top {
                top - y
            } else {
                (y - bottom).max(0.0)
            }
        };
        let line = self.lines().min_by(|first, second| {
            distance(first.top, first.bottom).total_cmp(&distance(second.top, second.bottom))
        })?;
        let (left, top) = self.content_origin(line.root, line.layout)?;
        // The engine measures from the content box, before the lines' own offset.
        let within = line.top.midpoint(line.bottom) - top + f64::from(line.layout.block_offset);
        #[expect(clippy::cast_possible_truncation, reason = "see above")]
        let offset = self
            .document
            .get_node(line.root)?
            .text_offset_at_point((x - left) as f32, within as f32)?;
        Some((line.root, offset))
    }

    /// Where in laid-out text the place `path` is.
    fn layout_point(&self, path: &str) -> Option<LayoutPoint> {
        let (node, offset) = resolve(&self.document, path)?;
        let (root, layout) = self.inline_root_of(node)?;
        Some((
            root,
            layout.offset_map.layout_offset(node.as_u64(), offset)?,
        ))
    }

    /// The place in the text of a point in laid-out text; `affinity` chooses between the
    /// places either side of a boundary (the end of one text node or the start of the next).
    fn path_at(&self, (root, offset): LayoutPoint, affinity: Affinity) -> Option<String> {
        let layout = self
            .document
            .get_node(root)?
            .element_data()?
            .inline_layout_data
            .as_deref()?;
        let (node, offset) = layout.offset_map.source_position(offset, affinity)?;
        path_of(&self.document, NodeId::from_u64(node), offset)
    }

    /// The rectangles of `ranges`, each a byte range of an inline formatting context's text.
    fn outline(&self, ranges: &[(NodeId, usize, usize)]) -> Vec<TextRect> {
        let scale = f64::from(self.window.scale);
        let mut rects = Vec::new();
        for &(root, start, end) in ranges {
            let Some(layout) = self
                .document
                .get_node(root)
                .and_then(|node| node.element_data()?.inline_layout_data.as_deref())
            else {
                continue;
            };
            let Some((left, top)) = self.content_origin(root, layout) else {
                continue;
            };
            let text = &layout.layout;
            let range = TextRange::new(
                Cursor::from_byte_index(text, start, parley::Affinity::Downstream),
                Cursor::from_byte_index(text, end, parley::Affinity::Downstream),
            );
            // The text is laid out in its own units: CSS pixels times its scale.
            let units = f64::from(text.scale());
            // Rectangles are a few thousand pixels at most, well within f32.
            #[expect(clippy::cast_possible_truncation, reason = "see above")]
            rects.extend(
                range
                    .geometry(text)
                    .into_iter()
                    .map(|(bounds, _)| TextRect {
                        left: ((left + bounds.x0 / units) * scale) as f32,
                        top: ((top + bounds.y0 / units) * scale) as f32,
                        width: ((bounds.x1 - bounds.x0) / units * scale) as f32,
                        height: ((bounds.y1 - bounds.y0) / units * scale) as f32,
                    }),
            );
        }
        rects
    }
}

/// The order of two places in the text of a page (see [`super::Place`]): earlier places first.
///
/// # Examples
///
/// ```
/// use std::cmp::Ordering;
/// use loreforge_formats::render::compare_places;
///
/// assert_eq!(compare_places("/4/2/1:9", "/4/10/1:0"), Ordering::Less);
/// assert_eq!(compare_places("/4/3:7", "/4/3:12"), Ordering::Less);
/// ```
#[must_use]
pub fn compare_places(first: &str, second: &str) -> Ordering {
    // Steps and the offset are numbers compared in turn; an assertion in brackets is ignored.
    let numbers = |path: &str| -> Vec<u64> {
        path.split(['/', ':'])
            .filter(|step| !step.is_empty())
            .map(|step| {
                step.split('[')
                    .next()
                    .and_then(|number| number.parse().ok())
                    .unwrap_or_default()
            })
            .collect()
    };
    numbers(first).cmp(&numbers(second))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_are_ordered_as_in_the_text() {
        assert_eq!(compare_places("/4/2", "/4/2/1:0"), Ordering::Less);
        assert_eq!(
            compare_places("/4/1:5", "/4/2"),
            Ordering::Less,
            "text before an element"
        );
        assert_eq!(
            compare_places("/4/12/1:0", "/4/9:0"),
            Ordering::Greater,
            "numbers, not text"
        );
        assert_eq!(compare_places("/4[b]/3:7", "/4/3:7"), Ordering::Equal);
    }
}
