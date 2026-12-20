//! A PDF page's text, with where each character is drawn: the page is interpreted as for
//! drawing, but into a device that keeps the text of each glyph and its box instead of
//! painting it.
//!
//! Invisible text is kept too: it is how scanned pages carry the text recognised in them.

use hayro::hayro_interpret::font::{Glyph, GlyphRun};
use hayro::hayro_interpret::hayro_cmap::BfString;
use hayro::hayro_interpret::kurbo::{Affine, BezPath, Point, Rect};
use hayro::hayro_interpret::util::TransformExt as _;
use hayro::hayro_interpret::{
    BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps,
    InterpreterCache, InterpreterSettings, SoftMask, interpret_page,
};
use hayro::hayro_syntax::page::Page;

use super::cover::page_points;
use crate::text::{Bounds, FixedText};

/// Glyph space is a thousandth of an em. How far below the baseline, and above it, a glyph's box reaches, in glyph space units: about
/// the descent and ascent of a typical typeface.
const DESCENT: f64 = -220.0;
const ASCENT: f64 = 780.0;
/// The advance assumed for a glyph whose font gives none, in glyph space units.
const DEFAULT_ADVANCE: f32 = 500.0;

/// The text of `page`, each character with its box as fractions of the page as drawn.
pub(super) fn page_text(page: &Page<'_>) -> FixedText {
    let (width, height) = page_points(page);
    // From user space to fractions of the drawn page, its top left at 0, 0.
    let to_page = Affine::scale_non_uniform(1.0 / width, 1.0 / height)
        * page.initial_transform(true).to_kurbo();
    let cache = InterpreterCache::new();
    let mut context = Context::new(
        to_page,
        Rect::new(0.0, 0.0, 1.0, 1.0),
        &cache,
        page.xref(),
        InterpreterSettings::default(),
    );
    let mut collector = Collector {
        text: FixedText::default(),
        last_run: None,
    };
    interpret_page(page, &mut context, &mut collector);
    collector.text
}

/// A device that keeps the text drawn, and nothing else.
struct Collector {
    /// The text so far.
    text: FixedText,
    /// The length of the last run of glyphs kept and where its first glyph was drawn: text both
    /// filled and stroked is handed over twice, and kept once (as is text drawn twice in one
    /// place to look bold).
    last_run: Option<(usize, [f64; 6])>,
}

impl Collector {
    /// Keep the glyphs of `run`, drawn with `transform` from text space to the device's space,
    /// which here is fractions of the page (the interpreter starts from that transform).
    fn keep(&mut self, run: &GlyphRun<'_, '_>, transform: Affine) {
        let glyphs = run.glyphs();
        let Some(first) = glyphs.first() else {
            return;
        };
        let identity = (glyphs.len(), (transform * first.transform()).as_coeffs());
        if self.last_run == Some(identity) {
            return;
        }
        self.last_run = Some(identity);
        for (index, glyph) in glyphs.iter().enumerate() {
            let Some(unicode) = glyph.as_unicode() else {
                continue;
            };
            let advance = match &**glyph {
                Glyph::Outline(outline) => outline.advance_width(),
                Glyph::Type3(type3) => type3.advance_width(),
            }
            .unwrap_or(DEFAULT_ADVANCE);
            let place = transform * glyph.transform();
            // The glyph reaches as far as its advance, or to the next glyph's start if that
            // follows it sooner on the line (a font whose advances run wide); a gap after it is
            // kept, as that is how many PDFs space words.
            let mut bounds =
                place.transform_rect_bbox(Rect::new(0.0, DESCENT, f64::from(advance), ASCENT));
            if let Some(next) = glyphs.get(index + 1) {
                let start = transform * next.transform() * Point::ZERO;
                let origin = place * Point::ZERO;
                if start.x > origin.x
                    && start.x < bounds.x1
                    && (start.y - origin.y).abs() < bounds.height() / 2.0
                {
                    bounds.x1 = start.x;
                }
            }
            // Fractions of a page are small numbers.
            #[expect(clippy::cast_possible_truncation, reason = "see above")]
            let bounds = Bounds {
                left: bounds.x0 as f32,
                top: bounds.y0 as f32,
                right: bounds.x1 as f32,
                bottom: bounds.y1 as f32,
            };
            match unicode {
                BfString::Char(character) => {
                    self.text
                        .push_glyph(character.encode_utf8(&mut [0; 4]), bounds);
                }
                BfString::String(text) => self.text.push_glyph(&text, bounds),
            }
        }
    }
}

impl<'a> Device<'a> for Collector {
    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        self.keep(run, props.transform);
    }

    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<SoftMask<'a>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
    }
    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::super::cover::pdf_builder::one_page_pdf;
    use super::super::document::Document;
    use crate::paged::PagedBook;

    /// A US Letter page with "Hello world" set in 24-point Helvetica an inch in from the left
    /// and 92 points from the top, and "Second line" 50 points below it, shown with `mode`
    /// (the PDF text rendering mode: 0 fills, 2 fills and strokes, 3 is invisible).
    fn letter(mode: u8) -> Document {
        let content = format!(
            "BT {mode} Tr /F1 24 Tf 72 700 Td (Hello world) Tj 0 -50 Td (Second line) Tj ET"
        );
        Document::from_bytes(one_page_pdf("/MediaBox [0 0 612 792]", &content)).expect("parse")
    }

    /// The text of the page, as a search for all of it shows.
    fn whole_text(document: &mut Document) -> String {
        let text = document.page_text(0).expect("the page's text");
        text.hits("hello", 0)
            .first()
            .map_or_else(String::new, |hit| hit.snippet.clone())
    }

    #[test]
    fn words_and_lines_are_read_in_order_with_spaces_between() {
        assert_eq!(whole_text(&mut letter(0)), "Hello world Second line");
    }

    #[test]
    fn invisible_text_is_read_and_text_both_filled_and_stroked_once() {
        assert_eq!(whole_text(&mut letter(3)), "Hello world Second line");
        assert_eq!(whole_text(&mut letter(2)), "Hello world Second line");
    }

    #[test]
    fn characters_are_placed_where_they_are_drawn() {
        let text = letter(0).page_text(0).expect("the page's text");

        // The second line's baseline is 142 points down; its letters reach about 19 above it.
        let top = text.match_top("SECOND", 0).expect("found");
        assert!((top - (142.0 - 18.7) / 792.0).abs() < 0.005, "{top}");
        let selection = text
            .select([80.0, 85.0], [180.0, 85.0], [612.0, 792.0])
            .expect("text chosen");
        assert_eq!(selection.text, "Hello world");
        assert_eq!(
            (selection.start.as_str(), selection.end.as_str()),
            ("/0", "/11")
        );
        let [line] = selection.rects.as_slice() else {
            panic!("one line: {:?}", selection.rects);
        };
        assert!((line.left - 72.0).abs() < 1.0, "{line:?}");
        assert_eq!(
            text.outline("/0", "/22", [612.0, 792.0]).len(),
            2,
            "two lines"
        );
        assert_eq!(text.place_top("/12"), Some(top));
    }

    #[test]
    fn the_document_is_searched_page_by_page() {
        let mut document = letter(0);

        let hits = document.search("LINE").expect("searched");

        assert_eq!(hits.len(), 1);
        assert_eq!((hits[0].section, hits[0].occurrence), (0, 0));
        assert!(document.has_text());
    }
}
