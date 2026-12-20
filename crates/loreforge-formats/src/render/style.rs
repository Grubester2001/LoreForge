//! How the reader wants a book's pages shown, over the book's own styles: its font, line
//! spacing, side margins and colours.
//!
//! The choices become a user-agent stylesheet whose rules are all `!important`. In CSS's
//! cascade an important user-agent rule outranks every rule of the book, so a choice always
//! takes effect, while whatever is left as the book's own keeps the book's styles.

use std::fmt::Write as _;

use blitz_dom::UserAgentStylesheet;

/// A typeface family for the text of a book.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Font {
    /// The book's own fonts.
    #[default]
    Book,
    /// The computer's serif typeface.
    Serif,
    /// The computer's sans-serif typeface.
    SansSerif,
    /// The computer's fixed-width typeface.
    Monospace,
}

impl Font {
    /// Every choice, in menu order.
    pub const ALL: [Self; 4] = [Self::Book, Self::Serif, Self::SansSerif, Self::Monospace];

    /// The choice's name, for menus.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Book => "The book's own",
            Self::Serif => "Serif",
            Self::SansSerif => "Sans-serif",
            Self::Monospace => "Monospace",
        }
    }

    /// The CSS generic family, or `None` for the book's own fonts.
    const fn family(self) -> Option<&'static str> {
        match self {
            Self::Book => None,
            Self::Serif => Some("serif"),
            Self::SansSerif => Some("sans-serif"),
            Self::Monospace => Some("monospace"),
        }
    }
}

/// Colours to show every page in, in place of the book's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Colours {
    /// The text, as red, green and blue.
    pub text: [u8; 3],
    /// The page behind it.
    pub background: [u8; 3],
    /// Links.
    pub link: [u8; 3],
}

/// How the reader wants pages shown. The default shows each page as the book styles it.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PageStyle {
    /// The typeface of the text (code keeps the book's own).
    pub font: Font,
    /// The height of each line of text as a multiple of the text's size, or `None` for the
    /// book's own spacing. Values that are not positive and finite are ignored.
    pub line_spacing: Option<f32>,
    /// Space added at the left and right of the page, in CSS pixels.
    pub margin: u16,
    /// Colours in place of the book's own, or `None` to keep the book's.
    pub colours: Option<Colours>,
}

impl PageStyle {
    /// The stylesheet that shows a page this way, or `None` if it is shown as the book styles
    /// it.
    ///
    /// # Examples
    ///
    /// ```
    /// use loreforge_formats::render::{Font, PageStyle};
    ///
    /// assert_eq!(PageStyle::default().css(), None);
    /// let serif = PageStyle { font: Font::Serif, ..PageStyle::default() };
    /// assert!(serif.css().is_some_and(|css| css.contains("serif")));
    /// ```
    #[must_use]
    pub fn css(&self) -> Option<String> {
        let mut css = String::new();
        // `write!` to a `String` cannot fail, so its result is ignored throughout.
        if let Some(family) = self.font.family() {
            // Code and its contents keep their fixed-width face.
            let _ = writeln!(
                css,
                "body, body :not(pre, code, kbd, samp, tt, pre *, code *, kbd *, samp *, tt *) \
                 {{ font-family: {family} !important }}"
            );
        }
        if let Some(spacing) = self
            .line_spacing
            .filter(|spacing| spacing.is_finite() && *spacing > 0.0)
        {
            let _ = writeln!(css, "body, body * {{ line-height: {spacing} !important }}");
        }
        if self.margin > 0 {
            let margin = self.margin;
            let _ = writeln!(
                css,
                "html {{ padding-left: {margin}px !important; padding-right: {margin}px !important }}"
            );
        }
        if let Some(Colours {
            text,
            background,
            link,
        }) = self.colours
        {
            // A type selector outranks the universal one, so the page keeps its background.
            let _ = writeln!(
                css,
                "html {{ background-color: {} !important }}\n\
                 body, body * {{ color: {} !important; background-color: transparent !important; \
                 border-color: currentColor !important }}\n\
                 body a[href], body a[href] * {{ color: {} !important }}",
                hex(background),
                hex(text),
                hex(link),
            );
        }
        (!css.is_empty()).then_some(css)
    }

    /// The stylesheet for the engine, or `None` if the page is shown as the book styles it.
    pub(super) fn sheet(&self) -> Option<UserAgentStylesheet> {
        self.css().map(|css| UserAgentStylesheet::parse(&css))
    }
}

/// `colour` as a CSS hex colour, such as `#1a2b3c`.
fn hex([red, green, blue]: [u8; 3]) -> String {
    format!("#{red:02x}{green:02x}{blue:02x}")
}
