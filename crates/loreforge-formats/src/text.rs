//! What finding and marking text in a book's pages share, whether the text flows (EPUB, see
//! [`crate::render`]) or sits on fixed pages (PDF): search matches, rectangles of marked text,
//! chosen text, the order of places in the text, and case-blind matching.

use std::cmp::Ordering;

/// Characters of context shown on each side of a match.
const CONTEXT: usize = 40;

/// A match of a search in a book.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    /// The section (a page of the spine, or a page of a PDF) it is in.
    pub section: usize,
    /// Which match in the section it is, counting from 0.
    pub occurrence: usize,
    /// The match with some text either side, `...` marking where the context was cut.
    pub snippet: String,
}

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

/// Text chosen in a page.
#[derive(Debug, Clone, PartialEq)]
pub struct Selection {
    /// Where it starts, as a place in the text.
    pub start: String,
    /// Where it ends, as a place in the text.
    pub end: String,
    /// The text chosen, blocks separated by spaces.
    pub text: String,
    /// Its outline: a rectangle for each line of it.
    pub rects: Vec<TextRect>,
}

/// The order of two places in the text of a page: earlier places first. A place is a path of
/// numbers, such as an EPUB CFI's `/4/2/1:9` or a PDF page's character `/12`.
///
/// # Examples
///
/// ```
/// use std::cmp::Ordering;
/// use loreforge_formats::text::compare_places;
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

/// `query` as matched: white space collapsed and trimmed, each character in lower case.
pub(crate) fn fold(query: &str) -> Vec<char> {
    let mut folded: Vec<char> = Vec::with_capacity(query.len());
    for word in query.split_whitespace() {
        if !folded.is_empty() {
            folded.push(' ');
        }
        folded.extend(word.chars().map(fold_char));
    }
    folded
}

/// `character` in lower case, as one character (the first, for the few that lower to several,
/// so positions in the folded text match the original's).
pub(crate) fn fold_char(character: char) -> char {
    character.to_lowercase().next().unwrap_or(character)
}

/// Where each match of `query` starts in `folded`, in order, not overlapping; both are folded
/// (see [`fold`]).
pub(crate) fn find(folded: &[char], query: &[char]) -> Vec<usize> {
    let mut found = Vec::new();
    if query.is_empty() {
        return found;
    }
    let mut index = 0;
    while index + query.len() <= folded.len() {
        if folded[index..index + query.len()] == *query {
            found.push(index);
            index += query.len();
        } else {
            index += 1;
        }
    }
    found
}

/// The match of `length` characters at `start` of `chars`, with [`CONTEXT`] characters either
/// side.
fn snippet(chars: &[char], start: usize, length: usize) -> String {
    let from = start.saturating_sub(CONTEXT);
    let to = (start + length + CONTEXT).min(chars.len());
    let mut snippet = String::with_capacity(to - from + 6);
    if from > 0 {
        snippet.push_str("...");
    }
    snippet.extend(chars[from..to].iter());
    if to < chars.len() {
        snippet.push_str("...");
    }
    snippet.trim().to_owned()
}

/// The matches of `query` (already folded) in `chars`, whose folded form is `folded`, as hits
/// in `section`.
pub(crate) fn hits(
    chars: &[char],
    folded: &[char],
    query: &[char],
    section: usize,
) -> Vec<SearchHit> {
    find(folded, query)
        .into_iter()
        .enumerate()
        .map(|(occurrence, start)| SearchHit {
            section,
            occurrence,
            snippet: snippet(chars, start, query.len()),
        })
        .collect()
}

/// A box on a fixed page, as fractions of the page's width and height from its top left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Bounds {
    /// The left edge.
    pub(crate) left: f32,
    /// The top edge.
    pub(crate) top: f32,
    /// The right edge.
    pub(crate) right: f32,
    /// The bottom edge.
    pub(crate) bottom: f32,
}

impl Bounds {
    /// The height.
    fn height(self) -> f32 {
        self.bottom - self.top
    }

    /// Whether `other` sits on the same line: its middle is within this box's height.
    fn same_line(self, other: Self) -> bool {
        let middle = f32::midpoint(other.top, other.bottom);
        (self.top..=self.bottom).contains(&middle)
    }
}

/// The text of a fixed page (a PDF page), each character with its box on the page, so it can
/// be searched, chosen and outlined at any size the page is drawn.
///
/// A place in it is `/` and the index of a character, such as `/12`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FixedText {
    /// The text, a space between words and lines.
    chars: Vec<char>,
    /// The same text with each character in lower case, for matching.
    folded: Vec<char>,
    /// Each character's box; `None` for the spaces put between words and lines.
    boxes: Vec<Option<Bounds>>,
}

impl FixedText {
    /// Whether the page has no text (a scanned page without a text layer, or a picture).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    /// Add a glyph drawn with the text `text` in the box `bounds`, after a space if it starts
    /// a new word or line (a gap wider than a sixth of its height, or a different line).
    pub(crate) fn push_glyph(&mut self, text: &str, bounds: Bounds) {
        let count = text
            .chars()
            .filter(|character| !character.is_whitespace())
            .count();
        if count == 0 {
            self.push_space();
            return;
        }
        if let Some(last) = self.boxes.iter().rev().flatten().next().copied() {
            let gap = bounds.left - last.right;
            if !last.same_line(bounds) || gap > last.height().max(bounds.height()) / 6.0 {
                self.push_space();
            }
        }
        // Several characters from one glyph (a ligature such as "fi") share its width.
        // Counts of characters in a glyph are tiny.
        #[expect(clippy::cast_precision_loss, reason = "see above")]
        let share = (bounds.right - bounds.left) / count as f32;
        let mut left = bounds.left;
        for character in text.chars().filter(|character| !character.is_whitespace()) {
            self.chars.push(character);
            self.folded.push(fold_char(character));
            self.boxes.push(Some(Bounds {
                left,
                right: left + share,
                ..bounds
            }));
            left += share;
        }
    }

    /// Add a space, unless the text is empty or already ends with one.
    pub(crate) fn push_space(&mut self) {
        if self.chars.last().is_some_and(|&last| last != ' ') {
            self.chars.push(' ');
            self.folded.push(' ');
            self.boxes.push(None);
        }
    }

    /// The matches of `query` on the page, as hits in `section`: case is ignored, and white
    /// space in the query matches any run of white space.
    #[must_use]
    pub fn hits(&self, query: &str, section: usize) -> Vec<SearchHit> {
        hits(&self.chars, &self.folded, &fold(query), section)
    }

    /// How far down the page, from 0 at its top to 1 at its bottom, the line holding the start
    /// of match number `occurrence` (from 0) of `query` is.
    #[must_use]
    pub fn match_top(&self, query: &str, occurrence: usize) -> Option<f32> {
        let start = *find(&self.folded, &fold(query)).get(occurrence)?;
        self.top_from(start)
    }

    /// How far down the page, from 0 to 1, the line holding the place `place` is.
    #[must_use]
    pub fn place_top(&self, place: &str) -> Option<f32> {
        self.top_from(index_of(place)?)
    }

    /// The top of the first character with a box at or after `index`.
    fn top_from(&self, index: usize) -> Option<f32> {
        self.boxes
            .get(index..)?
            .iter()
            .flatten()
            .next()
            .map(|bounds| bounds.top)
    }

    /// The text between the points `from` and `to`, in pixels from the top left of the page
    /// drawn `size` (width and height) pixels: from the character nearest one to the character
    /// nearest the other, whichever comes first. A point off the text takes the nearest line.
    #[must_use]
    pub fn select(&self, from: [f32; 2], to: [f32; 2], size: [f32; 2]) -> Option<Selection> {
        let (first, second) = (self.nearest(from, size)?, self.nearest(to, size)?);
        let (start, last) = (first.min(second), first.max(second));
        let text: String = self.chars[start..=last].iter().collect();
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        Some(Selection {
            start: format!("/{start}"),
            end: format!("/{}", last + 1),
            text: text.to_owned(),
            rects: self.rects(start..last + 1, size),
        })
    }

    /// The outline of the text from the place `start` to the place `end`, on the page drawn
    /// `size` pixels: a rectangle for each line of it.
    #[must_use]
    pub fn outline(&self, start: &str, end: &str, size: [f32; 2]) -> Vec<TextRect> {
        match (index_of(start), index_of(end)) {
            (Some(start), Some(end)) => self.rects(start..end.min(self.chars.len()), size),
            _ => Vec::new(),
        }
    }

    /// The character with a box nearest `point`, in pixels on the page drawn `size` pixels:
    /// the nearest line first, then the nearest on it.
    fn nearest(&self, [x, y]: [f32; 2], [width, height]: [f32; 2]) -> Option<usize> {
        let away = |near: f32, far: f32, at: f32| (near - at).max(at - far).max(0.0);
        self.boxes
            .iter()
            .enumerate()
            .filter_map(|(index, bounds)| {
                let bounds = (*bounds)?;
                let across = away(bounds.left * width, bounds.right * width, x);
                let down = away(bounds.top * height, bounds.bottom * height, y);
                Some((down, across, index))
            })
            // `total_cmp` orders floats fully, so they can be compared like numbers in Python.
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)))
            .map(|(_, _, index)| index)
    }

    /// The outline of the characters `range`, on the page drawn `size` pixels: their boxes
    /// joined along each line.
    fn rects(&self, range: std::ops::Range<usize>, [width, height]: [f32; 2]) -> Vec<TextRect> {
        let mut lines: Vec<Bounds> = Vec::new();
        for bounds in self.boxes.get(range).unwrap_or_default().iter().flatten() {
            match lines.last_mut() {
                Some(line) if line.same_line(*bounds) => {
                    line.left = line.left.min(bounds.left);
                    line.right = line.right.max(bounds.right);
                    line.top = line.top.min(bounds.top);
                    line.bottom = line.bottom.max(bounds.bottom);
                }
                _ => lines.push(*bounds),
            }
        }
        lines
            .into_iter()
            .map(|line| TextRect {
                left: line.left * width,
                top: line.top * height,
                width: (line.right - line.left) * width,
                height: line.height() * height,
            })
            .collect()
    }
}

/// The character index a place on a fixed page names (see [`FixedText`]).
fn index_of(place: &str) -> Option<usize> {
    place.strip_prefix('/')?.parse().ok()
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
        assert_eq!(
            compare_places("/12", "/9"),
            Ordering::Greater,
            "PDF characters"
        );
    }

    #[test]
    fn matches_do_not_overlap_and_carry_their_context() {
        let chars: Vec<char> = "aaaa then The end".chars().collect();
        let folded: Vec<char> = chars.iter().copied().map(fold_char).collect();

        assert_eq!(find(&folded, &fold("aa")), [0, 2]);
        let found = hits(&chars, &folded, &fold("  THE   end "), 3);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].section, 3);
        assert_eq!(found[0].snippet, "aaaa then The end");
    }
}
