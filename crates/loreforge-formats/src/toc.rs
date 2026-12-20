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
    /// A place in the section's text, as an EPUB CFI path within it (such as `/4/2/1:10`), which
    /// survives laying the text out again (see `LaidOutPage::place_at` in the `render` module).
    Text(String),
}

impl Anchor {
    /// The anchor written as text, for saving: empty for the top, `#id` for a fragment, `@0.25`
    /// for a fraction, and the CFI path (which starts with `/`) for a place in the text.
    ///
    /// # Examples
    ///
    /// ```
    /// use loreforge_formats::toc::Anchor;
    ///
    /// let anchor = Anchor::Text("/4/2/1:10".to_owned());
    /// assert_eq!(Anchor::decode(&anchor.encode()), anchor);
    /// assert_eq!(Anchor::Fraction(0.5).encode(), "@0.5");
    /// ```
    #[must_use]
    pub fn encode(&self) -> String {
        match self {
            Self::Top => String::new(),
            Self::Fragment(id) => format!("#{id}"),
            Self::Fraction(fraction) => format!("@{fraction}"),
            Self::Text(path) => path.clone(),
        }
    }

    /// The anchor `text` (as [`Self::encode`] writes it) stands for; text it cannot read stands
    /// for the top.
    #[must_use]
    pub fn decode(text: &str) -> Self {
        if let Some(id) = text.strip_prefix('#') {
            Self::Fragment(id.to_owned())
        } else if let Some(fraction) = text.strip_prefix('@') {
            fraction
                .parse()
                .ok()
                .filter(|fraction: &f32| fraction.is_finite())
                .map_or(Self::Top, Self::Fraction)
        } else if text.starts_with('/') {
            Self::Text(text.to_owned())
        } else {
            Self::Top
        }
    }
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
    fn anchors_survive_being_written_as_text() {
        for anchor in [
            Anchor::Top,
            Anchor::Fragment("ch1".to_owned()),
            Anchor::Fraction(0.125),
            Anchor::Text("/4/2[a]/3:7".to_owned()),
        ] {
            assert_eq!(Anchor::decode(&anchor.encode()), anchor);
        }
        assert_eq!(Anchor::decode("@nan"), Anchor::Top);
        assert_eq!(Anchor::decode("@x"), Anchor::Top);
        assert_eq!(Anchor::decode("junk"), Anchor::Top);
    }

    #[test]
    fn white_space_in_titles_is_collapsed() {
        assert_eq!(collapse_white_space("  Chapter\n\t One  "), "Chapter One");
        assert_eq!(collapse_white_space(""), "");
    }
}
