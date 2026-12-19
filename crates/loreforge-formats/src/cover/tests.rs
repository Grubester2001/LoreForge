//! Unit tests for cover images: recognising formats, Calibre's JPEG conversion, and links.

use image::codecs::jpeg::JpegEncoder;
use image::{ImageFormat as Encoding, Rgba, RgbaImage};

use super::*;

/// An encoded `width` by `height` image in `encoding`, half transparent.
fn encoded(width: u32, height: u32, encoding: Encoding) -> Vec<u8> {
    let image = RgbaImage::from_pixel(width, height, Rgba([200, 10, 10, 128]));
    let mut out = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(image)
        .write_to(&mut out, encoding)
        .expect("encodes");
    out.into_inner()
}

#[test]
fn formats_are_recognised_like_calibre() {
    let cases: [(&[u8], Option<ImageFormat>); 12] = [
        (b"\xff\xd8\xff\xe0\0\x10JFIF\0", Some(ImageFormat::Jpeg)),
        (b"\xff\xd8\xff\xdb\0\x43", Some(ImageFormat::Jpeg)),
        (b"\x89PNG\r\n\x1a\n", Some(ImageFormat::Png)),
        (b"GIF89a", Some(ImageFormat::Gif)),
        (b"RIFF\0\0\0\0WEBPVP8 ", Some(ImageFormat::Webp)),
        (b"BM\0\0", Some(ImageFormat::Bmp)),
        (b"II*\0", Some(ImageFormat::Tiff)),
        (
            b"\0\0\0\x1cftypheic\0\0\0\0mif1avif",
            Some(ImageFormat::Avif),
        ),
        (b"<?xml version='1.0'?><svg>", Some(ImageFormat::Svg)),
        (b"<svg xmlns='x'>", Some(ImageFormat::Svg)),
        (b"<html>", None),
        (b"", None),
    ];
    for (data, expected) in cases {
        assert_eq!(ImageFormat::sniff(data), expected, "{data:?}");
    }
}

#[test]
fn dimensions_are_read_only_where_calibre_reads_them() {
    assert_eq!(dimensions(&encoded(30, 40, Encoding::Png)), Some((30, 40)));
    assert_eq!(dimensions(&encoded(30, 40, Encoding::Gif)), Some((30, 40)));
    assert_eq!(dimensions(&encoded(30, 40, Encoding::Bmp)), None);
    assert_eq!(dimensions(b"not an image"), None);
}

#[test]
fn small_jpegs_are_kept_and_others_converted() -> Result<(), FormatError> {
    let jpeg = {
        let image = RgbImage::from_pixel(20, 30, Rgb([1, 2, 3]));
        let mut out = Vec::new();
        image
            .write_with_encoder(JpegEncoder::new_with_quality(&mut out, 80))
            .expect("encodes");
        out
    };
    assert_eq!(as_jpeg(jpeg.clone())?, jpeg);

    let converted = as_jpeg(encoded(20, 30, Encoding::Png))?;
    assert_eq!(ImageFormat::sniff(&converted), Some(ImageFormat::Jpeg));
    assert_eq!(dimensions(&converted), Some((20, 30)));

    let large = as_jpeg(encoded(3300, 2200, Encoding::Png))?;
    assert_eq!(dimensions(&large), Some((1650, 1100)));
    Ok(())
}

#[test]
fn fitting_matches_calibre() {
    assert_eq!(fit(1000, 1000, (1650, 2200)), (1000, 1000));
    assert_eq!(fit(1000, 3000, (1650, 2200)), (733, 2200));
    assert_eq!(fit(4000, 3000, (1650, 2200)), (1650, 1237));
}

#[test]
fn transparency_goes_on_white() {
    let image = DynamicImage::ImageRgba8(RgbaImage::from_pixel(1, 1, Rgba([0, 0, 0, 0])));
    assert_eq!(on_white(&image).get_pixel(0, 0).0, [255, 255, 255]);
}

#[test]
fn links_are_decoded_and_resolved() {
    assert_eq!(unquote("a%20b%C3%A9.jpg"), "a b\u{e9}.jpg");
    assert_eq!(unquote("100%"), "100%");
    assert_eq!(
        resolve("OEBPS/text", "../images/c.jpg").as_deref(),
        Some("OEBPS/images/c.jpg")
    );
    assert_eq!(resolve("", "./c.jpg").as_deref(), Some("c.jpg"));
    assert_eq!(resolve("OEBPS", "../../c.jpg"), None);
    assert_eq!(resolve("OEBPS", "/c.jpg"), None);
    assert_eq!(folder_of("OEBPS/content.opf"), "OEBPS");
    assert_eq!(folder_of("content.opf"), "");
}
