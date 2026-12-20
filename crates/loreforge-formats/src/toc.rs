//! A book's table of contents, as a reader shows it: titles, indented by depth, each leading to
//! a place in the book.

/// One line of a table of contents.
#[derive(Debug, Clone, PartialEq)]
pub struct TocEntry {
    /// The title shown, with runs of white space collapsed to single spaces.
    pub title: String,
    /// How deeply the entry is nested: 0 for the top level.
    pub depth: usize,
    /// Where it leads.
    pub location: Location,
}

/// A place in a book.
#[derive(Debug, Clone, PartialEq)]
pub struct Location {
    /// The section: a page of the EPUB's spine, or a page of a PDF, counting from 0.
    pub section: usize,
    /// Where in the section.
    pub anchor: Anchor,
}

/// Where in a section a location is.
#[derive(Debug, Clone, PartialEq)]
pub enum Anchor {
    /// The top.
    Top,
    /// The element with this id (an EPUB link's `#fragment`).
    Fragment(String),
    /// This far down the section, from 0 at the top to 1 at the bottom (a PDF destination).
    Fraction(f32),
}

/// `text` with leading and trailing white space removed and inner runs collapsed to one space,
/// as titles are shown.
pub(crate) fn collapse_white_space(text: &str) -> String {
    let mut collapsed = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !collapsed.is_empty() {
            collapsed.push(' ');
        }
        collapsed.push_str(word);
    }
    collapsed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn white_space_in_titles_is_collapsed() {
        assert_eq!(collapse_white_space("  Chapter\n\t One  "), "Chapter One");
        assert_eq!(collapse_white_space(""), "");
    }
}
