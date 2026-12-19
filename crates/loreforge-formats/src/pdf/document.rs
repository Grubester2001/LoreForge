//! A PDF opened for reading, its pages drawn one at a time by `hayro`.

use std::path::Path;

use hayro::RenderCache;
use hayro::hayro_syntax::Pdf;
use image::RgbImage;

use super::cover::{MAX_SIDE, draw, load, page_points};
use crate::FormatError;
use crate::paged::{PagedBook, no_such_page, scaled_height};

/// A PDF opened for reading.
pub struct Document {
    /// The parsed document.
    pdf: Pdf,
}

// Written by hand because `hayro`'s types do not implement `Debug`.
impl std::fmt::Debug for Document {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Document")
            .field("pages", &self.pdf.pages().len())
            .finish_non_exhaustive()
    }
}

impl Document {
    /// Open the PDF at `path`.
    ///
    /// # Errors
    ///
    /// [`FormatError::Io`] if the file cannot be read, [`FormatError::Encrypted`] if the PDF
    /// needs a password, and [`FormatError::Invalid`] if it cannot be parsed.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::path::Path;
    ///
    /// use loreforge_formats::paged::PagedBook;
    /// use loreforge_formats::pdf::Document;
    ///
    /// let mut document = Document::open(Path::new("manual.pdf"))?;
    /// let first = document.draw_page(0, 800)?;
    /// println!("{} pages; the first is {} pixels tall", document.page_count(), first.height());
    /// # Ok::<(), loreforge_formats::FormatError>(())
    /// ```
    pub fn open(path: &Path) -> Result<Self, FormatError> {
        Self::from_bytes(std::fs::read(path)?)
    }

    /// Open the PDF held in `data`.
    ///
    /// # Errors
    ///
    /// [`FormatError::Encrypted`] if the PDF needs a password, and [`FormatError::Invalid`] if
    /// it cannot be parsed.
    pub fn from_bytes(data: Vec<u8>) -> Result<Self, FormatError> {
        Ok(Self { pdf: load(data)? })
    }
}

impl PagedBook for Document {
    fn page_count(&self) -> usize {
        self.pdf.pages().len()
    }

    /// Draw the page's crop box (turned by its rotation) on white. Pictures are limited to
    /// 65,532 pixels a side; larger ones are shrunk to fit.
    fn draw_page(&mut self, index: usize, width: u32) -> Result<RgbImage, FormatError> {
        let page = self.pdf.pages().get(index).ok_or(no_such_page("PDF"))?;
        let (page_width, page_height) = page_points(page);
        let limit = u32::from(MAX_SIDE);
        let mut columns = width.clamp(1, limit);
        let mut rows = scaled_height(columns, page_width, page_height);
        if rows > limit {
            // A very tall page: shrink it until it fits.
            columns = scaled_height(limit, page_height, page_width).clamp(1, limit);
            rows = limit;
        }
        let scale = f64::from(columns) / page_width;
        // Both sides are at most `MAX_SIDE` by the clamps above.
        let side = |pixels: u32| u16::try_from(pixels).unwrap_or(MAX_SIDE);
        // The cache borrows from the document, so it cannot be kept beside it in `self`.
        draw(
            page,
            &RenderCache::new(),
            scale,
            (side(columns), side(rows)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::cover::pdf_builder::one_page_pdf;
    use super::*;

    #[test]
    fn pages_are_drawn_at_the_width_asked_keeping_their_shape() {
        let mut document =
            Document::from_bytes(one_page_pdf("/MediaBox [0 0 200 100]", "")).expect("parse");

        let page = document.draw_page(0, 400).expect("draw");

        assert_eq!(document.page_count(), 1);
        assert_eq!(page.dimensions(), (400, 200));
    }

    #[test]
    fn content_is_drawn_where_it_is_on_the_page() {
        // A black square over the lower left quarter of the page.
        let mut document = Document::from_bytes(one_page_pdf(
            "/MediaBox [0 0 72 72]",
            "0 0 0 rg 0 0 36 36 re f",
        ))
        .expect("parse");

        let page = document.draw_page(0, 100).expect("draw");

        assert!(page.get_pixel(20, 80).0[0] < 30, "lower left is black");
        assert!(page.get_pixel(80, 20).0[0] > 225, "upper right is white");
    }

    #[test]
    fn missing_pages_and_unreadable_documents_are_reported() {
        let mut document =
            Document::from_bytes(one_page_pdf("/MediaBox [0 0 72 72]", "")).expect("parse");
        assert!(matches!(
            document.draw_page(1, 100),
            Err(FormatError::Invalid { format: "PDF", .. })
        ));
        assert!(matches!(
            Document::from_bytes(b"%PDF-1.4\nnothing else".to_vec()),
            Err(FormatError::Invalid { format: "PDF", .. })
        ));
    }

    #[test]
    fn very_tall_pages_are_shrunk_to_fit() {
        let mut document =
            Document::from_bytes(one_page_pdf("/MediaBox [0 0 1 1000]", "")).expect("parse");

        let page = document.draw_page(0, 100).expect("draw");

        assert_eq!(page.dimensions(), (66, 65532));
    }
}
