//! Drawing a book page as a cover picture, as Calibre draws an EPUB's first page when the book
//! has no cover image.
//!
//! Calibre opens the page in a browser engine whose window is an A4 sheet (210 by 297 mm at 96
//! CSS pixels to the inch) drawn 1240 pixels wide, and saves the window's first screen as a
//! JPEG; anything below it is cut off. LoreForge draws the page the same way with
//! [`crate::render`]. One difference is kept on purpose: Calibre takes its picture of a raster
//! image file before the browser has drawn the image, so the picture is the image viewer's dark
//! background alone, and LoreForge draws the same.

use crate::FormatError;
use crate::cover::{JPEG_QUALITY, encode_jpeg};
use crate::render::{LaidOutPage, PageKind, PageStyle, Window};

/// The size of the picture, in pixels.
pub(crate) const PAGE_SIZE: (u32, u32) = (1240, 1752);
/// Calibre's window for drawing pages: [`PAGE_SIZE`] at an A4 sheet's width, 210 mm at 96 CSS
/// pixels to the inch.
#[expect(clippy::cast_precision_loss, reason = "1240 is exact in an f32")]
const PAGE_WINDOW: Window = Window {
    width: PAGE_SIZE.0,
    height: PAGE_SIZE.1,
    scale: PAGE_SIZE.0 as f32 / (210.0 / 25.4 * 96.0),
};

/// What Calibre's picture of a raster image file shows: the browser's dark image viewer, before
/// the image is drawn in it.
const IMAGE_VIEW: &[u8] = b"<html><body style=\"background: rgb(14, 14, 14)\"></body></html>";

/// The page `page`, the entry `name` of a book, drawn as a JPEG of [`PAGE_SIZE`]; `load` gives
/// the bytes of another entry of the book by name, or `None` if it has none.
///
/// # Errors
///
/// Whatever `load` returns, and [`FormatError::Image`] if the picture cannot be encoded.
pub(crate) fn render_page(
    page: &[u8],
    name: &str,
    load: impl FnMut(&str) -> Result<Option<Vec<u8>>, FormatError>,
) -> Result<Vec<u8>, FormatError> {
    let mut laid_out = if PageKind::of(name) == PageKind::Image {
        LaidOutPage::new(
            IMAGE_VIEW,
            "view.html",
            PAGE_WINDOW,
            &PageStyle::default(),
            load,
        )?
    } else {
        LaidOutPage::new(page, name, PAGE_WINDOW, &PageStyle::default(), load)?
    };
    encode_jpeg(&laid_out.draw(0), JPEG_QUALITY)
}

#[cfg(test)]
mod tests {
    use image::{Rgb, RgbImage};

    use super::*;

    /// The page `markup` named `name` drawn as a cover with `entries` as the rest of the book.
    fn draw(markup: &str, name: &str, entries: &[(&str, Vec<u8>)]) -> RgbImage {
        let jpeg = render_page(markup.as_bytes(), name, |entry| {
            Ok(entries
                .iter()
                .find(|(name, _)| *name == entry)
                .map(|(_, data)| data.clone()))
        })
        .expect("the page draws");
        image::load_from_memory(&jpeg).expect("a JPEG").to_rgb8()
    }

    /// Whether `colour` is within JPEG's error of `expected`.
    fn near(colour: Rgb<u8>, expected: [u8; 3]) -> bool {
        colour
            .0
            .iter()
            .zip(expected)
            .all(|(channel, expected)| channel.abs_diff(expected) <= 12)
    }

    #[test]
    fn an_empty_page_is_a_white_picture_of_calibres_size() {
        let picture = draw("<html><body></body></html>", "p.html", &[]);
        assert_eq!(picture.dimensions(), PAGE_SIZE);
        assert!(picture.pixels().all(|pixel| near(*pixel, [255, 255, 255])));
    }

    #[test]
    fn the_window_is_an_a4_sheet_of_css_pixels() {
        // 793.7 CSS pixels wide: a block 397 CSS pixels wide reaches the middle of the picture.
        let page = r#"<body style="margin: 0"><div style="width: 397px; height: 100px; background: #f00"></div></body>"#;
        let picture = draw(page, "p.html", &[]);
        assert!(near(*picture.get_pixel(615, 50), [255, 0, 0]));
        assert!(near(*picture.get_pixel(625, 50), [255, 255, 255]));
    }

    #[test]
    fn image_files_are_an_empty_dark_picture_as_calibre_draws_them() {
        let mut png = Vec::new();
        RgbImage::from_pixel(100, 100, Rgb([255, 0, 0]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("PNG");
        let picture = draw("", "OEBPS/cover.png", &[("OEBPS/cover.png", png)]);
        assert!(picture.pixels().all(|pixel| near(*pixel, [14, 14, 14])));
    }
}
