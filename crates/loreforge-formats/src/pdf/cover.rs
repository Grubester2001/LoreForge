//! A PDF's cover: its first page drawn as a picture, as Calibre draws it with Poppler's
//! `pdftoppm -cropbox -jpeg -f 1 -l 1`: the page's crop box (within its media box, turned by
//! its rotation) at 150 dots per inch, on white, saved as JPEG.
//!
//! Pages are drawn by `hayro`, a PDF renderer written in Rust, so the pictures match Calibre's
//! in size and content, though not byte for byte.

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_interpret::util::TransformExt as _;
use hayro::hayro_syntax::page::{Page, Rotation};
use hayro::hayro_syntax::{LoadPdfError, Pdf};
use hayro::kurbo::Affine;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
use hayro::{RenderCache, RenderSettings};
use image::RgbImage;

use crate::FormatError;
use crate::cover::{Cover, encode_jpeg};

/// Dots per inch `pdftoppm` draws at unless told otherwise.
const DOTS_PER_INCH: f64 = 150.0;
/// PDF user space units (points) per inch.
const POINTS_PER_INCH: f64 = 72.0;
/// The longest side a picture is drawn with: below `u16::MAX`, where the rasterizer panics when
/// drawing at the picture's edge, and a whole number of its 4-pixel tiles.
pub(super) const MAX_SIDE: u16 = 65_532;
/// The JPEG quality `pdftoppm` saves at (libjpeg's default).
const JPEG_QUALITY: u8 = 75;

/// The first page of the PDF in `data`, drawn and saved as `pdftoppm` does, or `None` for a
/// document without pages.
///
/// # Errors
///
/// [`FormatError::Encrypted`] if the PDF needs a password, [`FormatError::Invalid`] if it
/// cannot be parsed, and [`FormatError::Image`] if the picture cannot be encoded.
pub(super) fn first_page(data: Vec<u8>) -> Result<Option<Cover>, FormatError> {
    let pdf = load(data)?;
    let Some(page) = pdf.pages().first() else {
        return Ok(None);
    };
    // `pdftoppm` covers a fraction of a pixel with a whole one: a page 612 points wide is 1275
    // pixels, one 100.3 points wide is 209. Multiplying before dividing keeps whole results
    // exact. Pictures are limited to `MAX_SIDE` pixels a side; larger pages are shrunk to fit.
    let (width, height) = page_points(page);
    let pixels = |points: f64| (points * DOTS_PER_INCH / POINTS_PER_INCH).ceil();
    let shrink = (f64::from(MAX_SIDE) / pixels(width).max(pixels(height))).min(1.0);
    let side = |points: f64| {
        // The value is between 1 and `MAX_SIDE`, so the conversion cannot truncate.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let pixels = (pixels(points) * shrink).clamp(1.0, f64::from(MAX_SIDE)) as u16;
        pixels
    };
    let image = draw(
        page,
        &RenderCache::new(),
        DOTS_PER_INCH / POINTS_PER_INCH * shrink,
        (side(width), side(height)),
    )?;
    Ok(Some(Cover::new(encode_jpeg(&image, JPEG_QUALITY)?)))
}

/// Parse the PDF in `data`.
///
/// # Errors
///
/// [`FormatError::Encrypted`] if the PDF needs a password, [`FormatError::Invalid`] if it
/// cannot be parsed.
pub(super) fn load(data: Vec<u8>) -> Result<Pdf, FormatError> {
    Pdf::new(data).map_err(|error| match error {
        LoadPdfError::Decryption(_) => FormatError::Encrypted {
            reason: "the PDF needs a password",
        },
        LoadPdfError::Invalid => FormatError::Invalid {
            format: "PDF",
            reason: "the document cannot be parsed",
        },
    })
}

/// Draw `page` on white into a picture `columns` by `rows` pixels, `scale` pixels to the point.
///
/// # Errors
///
/// [`FormatError::Image`] if the drawn picture has the wrong size (which would be a bug).
pub(super) fn draw<'pdf>(
    page: &'pdf Page<'pdf>,
    cache: &RenderCache<'pdf>,
    scale: f64,
    (columns, rows): (u16, u16),
) -> Result<RgbImage, FormatError> {
    let transform = Affine::scale(scale) * page.initial_transform(true).to_kurbo();
    let mut context = RenderContext::new(columns, rows);
    hayro::render_into(
        page,
        cache,
        &InterpreterSettings::default(),
        &RenderSettings::default(),
        &mut context,
        transform,
    );
    context.flush();
    let mut pixmap = Pixmap::new(columns, rows);
    context.render_with(
        &mut pixmap,
        &mut Resources::default(),
        RasterizerSettings {
            target_init: TargetInit::Clear(WHITE),
            ..RasterizerSettings::default()
        },
    );
    // The page is drawn on opaque white, so every pixel's colour is final; the alpha byte of
    // each RGBA pixel is dropped.
    let rgb: Vec<u8> = pixmap
        .data_as_u8_slice()
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|&[red, green, blue, _]| [red, green, blue])
        .collect();
    RgbImage::from_raw(u32::from(columns), u32::from(rows), rgb)
        .ok_or_else(|| FormatError::Image("the drawn page has the wrong size".to_owned()))
}

/// The width and height, in points, of `page` as drawn: its crop box within its media box,
/// turned by its rotation, from the numbers as the file writes them.
pub(super) fn page_points(page: &Page<'_>) -> (f64, f64) {
    let crop = page.intersected_crop_box();
    let width = as_written(crop.x1) - as_written(crop.x0);
    let height = as_written(crop.y1) - as_written(crop.y0);
    if width <= 0.0 || height <= 0.0 {
        // `hayro` draws a page without area as A4.
        let (width, height) = page.render_dimensions();
        return (f64::from(width), f64::from(height));
    }
    match page.rotation() {
        Rotation::None | Rotation::Flipped => (width, height),
        Rotation::Horizontal | Rotation::FlippedHorizontal => (height, width),
    }
}

/// The number the file wrote, read as Poppler reads it (a 64-bit float), from `value`, which
/// `hayro` read as a 32-bit float: the shortest decimal giving back the same 32-bit float is
/// the number as written, for numbers of up to seven digits. The difference matters at whole
/// pixels: 100.8 points is exactly 210 pixels, but 100.8 as a 32-bit float is a little more,
/// which would round up to 211.
fn as_written(value: f64) -> f64 {
    // `value` came from an `f32`, so converting back loses nothing.
    #[allow(clippy::cast_possible_truncation)]
    let single = value as f32;
    single.to_string().parse().unwrap_or(value)
}

// The PDF builder shared with the Calibre comparison tests. (Declared here rather than inside
// `tests`, whose path would pass through a folder that does not exist, which Linux refuses.)
#[cfg(test)]
#[path = "../../tests/common/pdf.rs"]
pub(super) mod pdf_builder;

#[cfg(test)]
mod tests {
    use super::*;

    /// The width and height of the drawn first page of a PDF whose page holds `page`.
    fn drawn_size(page: &str, content: &str) -> (u32, u32) {
        let cover = first_page(pdf_builder::one_page_pdf(page, content))
            .expect("the page is drawn")
            .expect("the PDF has a page");
        let image = image::load_from_memory(cover.data()).expect("a readable JPEG");
        (image.width(), image.height())
    }

    #[test]
    fn pages_are_drawn_at_150_dpi_rounding_up() {
        assert_eq!(drawn_size("/MediaBox [0 0 612 792]", ""), (1275, 1650));
        assert_eq!(drawn_size("/MediaBox [0 0 100.3 200.7]", ""), (209, 419));
        assert_eq!(drawn_size("/MediaBox [0 0 100.8 200.2]", ""), (210, 418));
    }

    #[test]
    fn the_crop_box_within_the_media_box_is_drawn_turned() {
        assert_eq!(
            drawn_size("/MediaBox [0 0 300 400] /CropBox [50 60 250 360]", ""),
            (417, 625)
        );
        assert_eq!(
            drawn_size("/MediaBox [0 0 300 400] /CropBox [200 300 500 600]", ""),
            (209, 209)
        );
        assert_eq!(
            drawn_size("/MediaBox [0 0 300 400] /Rotate 90", ""),
            (834, 625)
        );
    }

    #[test]
    fn content_is_drawn_on_white() {
        // A black square over the lower left quarter of the page.
        let cover = first_page(pdf_builder::one_page_pdf(
            "/MediaBox [0 0 72 72]",
            "0 0 0 rg 0 0 36 36 re f",
        ))
        .expect("the page is drawn")
        .expect("the PDF has a page");
        assert_eq!(cover.format(), Some(crate::cover::ImageFormat::Jpeg));
        let image = image::load_from_memory(cover.data())
            .expect("a readable JPEG")
            .to_luma8();
        assert_eq!(image.dimensions(), (150, 150));
        assert!(image.get_pixel(20, 130).0[0] < 30, "lower left is black");
        assert!(image.get_pixel(130, 20).0[0] > 225, "upper right is white");
    }

    #[test]
    fn unreadable_documents_are_reported() {
        assert!(matches!(
            first_page(b"%PDF-1.4\nnothing else".to_vec()),
            Err(FormatError::Invalid { format: "PDF", .. })
        ));
    }
}
