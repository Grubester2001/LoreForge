//! A PDF opened for reading, its pages drawn one at a time by `hayro`.

use std::path::Path;

use hayro::RenderCache;
use hayro::hayro_syntax::Pdf;
use image::RgbImage;
use rayon::prelude::*;

use super::cover::{MAX_SIDE, draw, load, page_points};
use super::{glyphs, outline};
use crate::FormatError;
use crate::paged::{PagedBook, no_such_page, scaled_height};
use crate::text::{FixedText, SearchHit};
use crate::toc::TocEntry;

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

    fn has_text(&self) -> bool {
        true
    }

    /// The text of the page, as drawn: its crop box, turned by its rotation.
    fn page_text(&mut self, index: usize) -> Result<FixedText, FormatError> {
        let page = self.pdf.pages().get(index).ok_or(no_such_page("PDF"))?;
        Ok(glyphs::page_text(page))
    }

    /// The matches of `query` in the document's text, its pages read on every core.
    fn search(&mut self, query: &str) -> Result<Vec<SearchHit>, FormatError> {
        // `par_iter` spreads the pages over rayon's threads; `collect` keeps their order.
        Ok(self
            .pdf
            .pages()
            .par_iter()
            .enumerate()
            .flat_map_iter(|(section, page)| glyphs::page_text(page).hits(query, section))
            .collect())
    }

    /// The document's outline (its bookmarks), in reading order. Each entry leads to its page
    /// and, if the destination gives one, how far down the page the view starts. Entries
    /// leading outside the document are left out; a document without an outline, or with one
    /// that cannot be read, has none.
    fn table_of_contents(&self) -> Vec<TocEntry> {
        outline::read(&self.pdf)
    }
}

#[cfg(test)]
mod tests {
    use super::super::cover::pdf_builder::{one_page_pdf, pdf_from_objects};
    use super::*;
    use crate::toc::{Anchor, Location};

    #[test]
    fn the_outline_is_read_as_the_table_of_contents() {
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R /Outlines 5 0 R \
             /Names << /Dests << /Kids [9 0 R] >> >> >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 200] >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 200] >>",
            "<< /Type /Outlines /First 6 0 R /Last 8 0 R >>",
            "<< /Title (Part One) /Dest [3 0 R /XYZ 0 150 0] /First 7 0 R /Next 8 0 R >>",
            // UTF-16 with a byte order mark: "Ch 1", by a named destination.
            "<< /Title <FEFF0043006800200031> /A << /S /GoTo /D (intro) >> >>",
            // Its `/Next` loops back to the first entry, which is not read again.
            "<< /Title (Part   Two) /Dest [4 0 R /FitH 50] /Next 6 0 R >>",
            "<< /Limits [(a) (z)] /Names [(intro) [4 0 R /Fit] (other) [3 0 R /Fit]] >>",
        ]
        .map(str::to_owned);
        let document = Document::from_bytes(pdf_from_objects(&objects)).expect("parse");

        let entries = document.table_of_contents();

        let summary: Vec<(&str, usize, usize, Anchor)> = entries
            .iter()
            .map(|entry| {
                let Location { section, anchor } = entry.location.clone();
                (entry.title.as_str(), entry.depth, section, anchor)
            })
            .collect();
        assert_eq!(
            summary,
            [
                ("Part One", 0, 0, Anchor::Fraction(0.25)),
                ("Ch 1", 1, 1, Anchor::Top),
                ("Part Two", 0, 1, Anchor::Fraction(0.75)),
            ]
        );
    }

    #[test]
    fn documents_without_an_outline_have_no_table_of_contents() {
        let document =
            Document::from_bytes(one_page_pdf("/MediaBox [0 0 72 72]", "")).expect("parse");
        assert_eq!(document.table_of_contents(), []);
    }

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
