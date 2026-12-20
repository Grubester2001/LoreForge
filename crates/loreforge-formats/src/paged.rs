//! Books of fixed pages, such as PDFs and comics, read a page at a time.
//!
//! Unlike an EPUB, whose text flows to fit the window, these pages have a fixed shape: the reader
//! draws each one at the width it needs and scrolls down it.

use image::RgbImage;

use crate::FormatError;
use crate::text::{FixedText, SearchHit};
use crate::toc::TocEntry;

/// A book of fixed pages that can be drawn one at a time.
///
/// (A trait is Rust's version of an abstract base class: [`crate::pdf::Document`] and
/// [`crate::comic::Comic`] both implement it, so a reader can hold either as a
/// `Box<dyn PagedBook>`.)
pub trait PagedBook {
    /// How many pages the book has.
    fn page_count(&self) -> usize;

    /// Draw the page at `index` (counting from 0) `width` pixels wide, keeping its shape.
    ///
    /// # Arguments
    ///
    /// * `index` - The page, below [`Self::page_count`].
    /// * `width` - The width of the picture in pixels, at least 1.
    ///
    /// # Errors
    ///
    /// [`FormatError::Invalid`] if there is no such page, and a format's own errors if the
    /// page cannot be read or drawn.
    fn draw_page(&mut self, index: usize, width: u32) -> Result<RgbImage, FormatError>;

    /// Whether the book's pages may carry text to search and mark (a PDF's may; a comic's are
    /// pictures).
    fn has_text(&self) -> bool {
        false
    }

    /// The text of the page at `index`, each character with its box; empty unless the format
    /// carries text.
    ///
    /// # Errors
    ///
    /// [`FormatError::Invalid`] if there is no such page.
    fn page_text(&mut self, index: usize) -> Result<FixedText, FormatError> {
        let _ = index;
        Ok(FixedText::default())
    }

    /// The matches of `query` in the book, in reading order (see [`FixedText::hits`]); none
    /// unless the format carries text.
    ///
    /// # Errors
    ///
    /// A format's own errors if its pages cannot be read.
    fn search(&mut self, query: &str) -> Result<Vec<SearchHit>, FormatError> {
        let _ = query;
        Ok(Vec::new())
    }

    /// The book's table of contents, in reading order; none unless the format has one.
    fn table_of_contents(&self) -> Vec<TocEntry> {
        Vec::new()
    }
}

/// The height, in whole pixels of at least 1, of a picture `width` pixels wide of a page
/// `page_width` by `page_height` (in any unit), rounded to the nearest pixel.
pub(crate) fn scaled_height(width: u32, page_width: f64, page_height: f64) -> u32 {
    // The result is a small positive number of pixels, so the conversion cannot truncate.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "see above"
    )]
    let height = (f64::from(width) * page_height / page_width)
        .round()
        .clamp(1.0, f64::from(u32::MAX)) as u32;
    height
}

/// The error for asking `format` for a page it does not have.
pub(crate) const fn no_such_page(format: &'static str) -> FormatError {
    FormatError::Invalid {
        format,
        reason: "there is no such page",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heights_keep_the_pages_shape() {
        assert_eq!(scaled_height(600, 612.0, 792.0), 776);
        assert_eq!(scaled_height(100, 300.0, 100.0), 33);
        assert_eq!(scaled_height(10, 1000.0, 1.0), 1, "never less than a pixel");
    }
}
