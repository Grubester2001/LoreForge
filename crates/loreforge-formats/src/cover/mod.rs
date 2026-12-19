//! Cover images embedded in book files, found the way Calibre's `ebook-meta --get-cover` finds
//! them.
//!
//! Each format module has a `read_cover` function that returns the image bytes as stored, so a
//! cover can be shown or saved without loss. [`Cover::format`] tells what kind of image the
//! bytes hold, recognised as Calibre recognises images.

pub mod generate;
pub(crate) mod opf;
pub(crate) mod page;
#[cfg(feature = "render")]
pub(crate) mod render;

use std::borrow::Cow;
use std::io::Cursor;

use image::imageops::FilterType;
use image::{DynamicImage, ImageReader, Rgb, RgbImage};

use crate::FormatError;

/// How many leading bytes Calibre looks at to recognise an image.
const SNIFF_BYTES: usize = 120;
/// Calibre's default largest cover (its `maximum_cover_size` tweak), width by height.
const MAX_COVER_SIZE: (u32, u32) = (1650, 2200);
/// The JPEG quality Calibre saves covers with.
pub(crate) const JPEG_QUALITY: u8 = 90;

/// A cover image as stored in a book file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cover {
    /// The image file's bytes.
    data: Vec<u8>,
}

impl Cover {
    /// A cover holding `data`, the bytes of an image file.
    #[must_use]
    pub fn new(data: Vec<u8>) -> Self {
        Self { data }
    }

    /// The image file's bytes.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// The image file's bytes, taking them out of the cover.
    #[must_use]
    pub fn into_data(self) -> Vec<u8> {
        self.data
    }

    /// What kind of image the bytes hold, or `None` if they are not a recognised image.
    #[must_use]
    pub fn format(&self) -> Option<ImageFormat> {
        ImageFormat::sniff(&self.data)
    }

    /// The cover as a JPEG, ready to store as a library's `cover.jpg`, converted the way
    /// Calibre converts a new cover: a JPEG is kept as it is; any other image is put on white
    /// where transparent and saved as JPEG at quality 90, at its own size.
    ///
    /// # Errors
    ///
    /// [`FormatError::Image`] if the image cannot be decoded or encoded.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use loreforge_formats::epub;
    ///
    /// if let Some(cover) = epub::read_cover("book.epub".as_ref())? {
    ///     std::fs::write("cover.jpg", cover.to_jpeg()?)?;
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn to_jpeg(&self) -> Result<Vec<u8>, FormatError> {
        jpeg_within(self.data.clone(), (u32::MAX, u32::MAX), Resize::Smooth)
    }
}

/// The kinds of image Calibre recognises from their first bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImageFormat {
    /// JPEG.
    Jpeg,
    /// PNG.
    Png,
    /// GIF.
    Gif,
    /// TIFF.
    Tiff,
    /// JPEG XR.
    JpegXr,
    /// WebP.
    Webp,
    /// AVIF.
    Avif,
    /// JPEG XL.
    JpegXl,
    /// SGI image.
    Rgb,
    /// Portable bitmap.
    Pbm,
    /// Portable graymap.
    Pgm,
    /// Portable pixmap.
    Ppm,
    /// Sun raster image.
    SunRaster,
    /// X bitmap.
    Xbm,
    /// Windows bitmap.
    Bmp,
    /// Windows enhanced metafile.
    Emf,
    /// JPEG 2000.
    Jpeg2000,
    /// SVG (a vector image, not a raster one).
    Svg,
}

impl ImageFormat {
    /// The usual file extension, without a dot.
    #[must_use]
    pub fn extension(self) -> &'static str {
        match self {
            Self::Jpeg => "jpg",
            Self::Png => "png",
            Self::Gif => "gif",
            Self::Tiff => "tiff",
            Self::JpegXr => "jxr",
            Self::Webp => "webp",
            Self::Avif => "avif",
            Self::JpegXl => "jxl",
            Self::Rgb => "rgb",
            Self::Pbm => "pbm",
            Self::Pgm => "pgm",
            Self::Ppm => "ppm",
            Self::SunRaster => "ras",
            Self::Xbm => "xbm",
            Self::Bmp => "bmp",
            Self::Emf => "emf",
            Self::Jpeg2000 => "jp2",
            Self::Svg => "svg",
        }
    }

    /// Recognise an image from its first bytes, as Calibre's `imghdr.what` does: the first
    /// matching test wins, and data starting `FF D8` that matches nothing else is JPEG.
    ///
    /// # Arguments
    ///
    /// * `data` - The image file's bytes (only the first 120 are looked at).
    ///
    /// # Returns
    ///
    /// The format, or `None` for data that is not a recognised image.
    ///
    /// # Examples
    ///
    /// ```
    /// use loreforge_formats::cover::ImageFormat;
    ///
    /// assert_eq!(ImageFormat::sniff(b"\x89PNG\r\n\x1a\n...."), Some(ImageFormat::Png));
    /// assert_eq!(ImageFormat::sniff(b"plain text"), None);
    /// ```
    #[must_use]
    pub fn sniff(data: &[u8]) -> Option<Self> {
        let head = &data[..data.len().min(SNIFF_BYTES)];
        let at = |range: std::ops::Range<usize>| head.get(range);
        let starts = |prefix: &[u8]| head.starts_with(prefix);
        let netpbm = |kinds: &[u8]| {
            head.len() >= 3
                && head[0] == b'P'
                && kinds.contains(&head[1])
                && b" \t\n\r".contains(&head[2])
        };
        let found = if matches!(at(6..10), Some(b"JFIF" | b"Exif"))
            || (starts(b"\xff\xd8") && {
                let first = &head[..head.len().min(32)];
                memchr::memmem::find(first, b"JFIF").is_some()
                    || memchr::memmem::find(first, b"8BIM").is_some()
            }) {
            Self::Jpeg
        } else if starts(b"\x89PNG\r\n\x1a\n") {
            Self::Png
        } else if starts(b"GIF87a") || starts(b"GIF89a") {
            Self::Gif
        } else if starts(b"MM") || starts(b"II") {
            if at(2..4) == Some(b"\xbc\x01") {
                Self::JpegXr
            } else {
                Self::Tiff
            }
        } else if starts(b"RIFF") && at(8..12) == Some(b"WEBP") {
            Self::Webp
        } else if is_avif(head) {
            Self::Avif
        } else if starts(b"\xff\x0a") || starts(b"\x00\x00\x00\x0cJXL \x0d\x0a\x87\x0a") {
            Self::JpegXl
        } else if starts(b"\x01\xda") {
            Self::Rgb
        } else if netpbm(b"14") {
            Self::Pbm
        } else if netpbm(b"25") {
            Self::Pgm
        } else if netpbm(b"36") {
            Self::Ppm
        } else if starts(b"\x59\xa6\x6a\x95") {
            Self::SunRaster
        } else if starts(b"#define ") {
            Self::Xbm
        } else if starts(b"BM") {
            Self::Bmp
        } else if starts(b"\x01\0\0\0") && at(40..44) == Some(b" EMF") {
            Self::Emf
        } else if starts(b"\x00\x00\x00\x0cjP  \r\n\x87\n") {
            Self::Jpeg2000
        } else if starts(b"<svg")
            || (starts(b"<?")
                && at(2..5).is_some_and(|xml| xml.eq_ignore_ascii_case(b"xml"))
                && memchr::memmem::find(head, b"<svg").is_some())
        {
            Self::Svg
        } else if starts(b"\xff\xd8") {
            // JPEG data without the usual markers.
            Self::Jpeg
        } else {
            return None;
        };
        Some(found)
    }
}

/// Whether `head` starts an AVIF file: an ISO media `ftyp` box naming the `avif` or `avis`
/// brand as its major or a compatible brand.
fn is_avif(head: &[u8]) -> bool {
    if head.get(4..8) != Some(b"ftyp") {
        return false;
    }
    let size = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
    let end = (size as usize).min(head.len());
    let compatible = (16..end.saturating_sub(3))
        .step_by(4)
        .filter_map(|at| head.get(at..at + 4));
    std::iter::once(&head[8..12])
        .chain(compatible)
        .any(|brand| brand == b"avif" || brand == b"avis")
}

/// An image's width and height, as Calibre's `imghdr.identify` reads them: only for JPEG, PNG,
/// GIF, JPEG 2000, WebP, AVIF and JPEG XL, and `None` for other formats or damaged headers.
pub(crate) fn dimensions(data: &[u8]) -> Option<(u64, u64)> {
    match ImageFormat::sniff(data)? {
        ImageFormat::Jpeg
        | ImageFormat::Png
        | ImageFormat::Gif
        | ImageFormat::Jpeg2000
        | ImageFormat::Webp
        | ImageFormat::Avif
        | ImageFormat::JpegXl => {
            let size = imagesize::blob_size(data).ok()?;
            Some((size.width as u64, size.height as u64))
        }
        ImageFormat::Tiff
        | ImageFormat::JpegXr
        | ImageFormat::Rgb
        | ImageFormat::Pbm
        | ImageFormat::Pgm
        | ImageFormat::Ppm
        | ImageFormat::SunRaster
        | ImageFormat::Xbm
        | ImageFormat::Bmp
        | ImageFormat::Emf
        | ImageFormat::Svg => None,
    }
}

/// A cover as JPEG, the way Calibre's `save_cover_data_to` makes one with its defaults: a JPEG
/// no larger than Calibre's maximum cover size is kept as it is; anything else is shrunk to fit
/// (keeping its shape), put on white where transparent, and saved as JPEG at quality 90.
///
/// # Errors
///
/// [`FormatError::Image`] if the image cannot be decoded or encoded.
pub(crate) fn as_jpeg(data: Vec<u8>) -> Result<Vec<u8>, FormatError> {
    jpeg_within(data, MAX_COVER_SIZE, Resize::Smooth)
}

/// How an image is shrunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Resize {
    /// Bilinear filtering, as Calibre shrinks covers.
    Smooth,
    /// Area averaging, several times faster and as sharp when shrinking a lot (thumbnails).
    Fast,
}

/// `data` as a JPEG no larger than `bounds`: a JPEG that fits is kept as it is; anything else is
/// decoded, shrunk to fit (keeping its shape), put on white where transparent, and saved as JPEG
/// at quality 90.
///
/// # Errors
///
/// [`FormatError::Image`] if the image cannot be decoded or encoded.
pub(crate) fn jpeg_within(
    data: Vec<u8>,
    bounds: (u32, u32),
    resize: Resize,
) -> Result<Vec<u8>, FormatError> {
    // A JPEG has no transparency, so its header says whether it can be kept as it is.
    if ImageFormat::sniff(&data) == Some(ImageFormat::Jpeg)
        && let Ok(size) = imagesize::blob_size(&data)
        && let (Ok(width), Ok(height)) = (u32::try_from(size.width), u32::try_from(size.height))
        && fit(width, height, bounds) == (width, height)
    {
        return Ok(data);
    }
    let image = ImageReader::new(Cursor::new(&data))
        .with_guessed_format()?
        .decode()
        .map_err(|error| FormatError::Image(error.to_string()))?;
    let (width, height) = fit(image.width(), image.height(), bounds);
    let image = if (width, height) == (image.width(), image.height()) {
        image
    } else {
        match resize {
            Resize::Smooth => image.resize_exact(width, height, FilterType::Triangle),
            Resize::Fast => image.thumbnail_exact(width, height),
        }
    };
    encode_jpeg(&on_white(&image), JPEG_QUALITY)
}

/// `image` saved as JPEG at `quality` (1 to 100; Calibre saves covers at [`JPEG_QUALITY`]).
///
/// The encoder uses the processor's vector instructions where it has them (AVX2 on x86-64),
/// several times faster than the `image` crate's.
///
/// # Errors
///
/// [`FormatError::Image`] if the image is over 65,535 pixels on a side (JPEG's limit) or
/// encoding fails.
pub(crate) fn encode_jpeg(image: &RgbImage, quality: u8) -> Result<Vec<u8>, FormatError> {
    let too_large =
        |_| FormatError::Image(format!("{:?} is too large for JPEG", image.dimensions()));
    let width = u16::try_from(image.width()).map_err(too_large)?;
    let height = u16::try_from(image.height()).map_err(too_large)?;
    // About one byte per pixel at quality 90 is a generous first allocation.
    let mut out = Vec::with_capacity(image.as_raw().len() / 3);
    jpeg_encoder::Encoder::new(&mut out, quality)
        .encode(image.as_raw(), width, height, jpeg_encoder::ColorType::Rgb)
        .map_err(|error| FormatError::Image(error.to_string()))?;
    Ok(out)
}

/// The size an image of `width` by `height` is shrunk to so it fits in `bounds`, keeping its
/// shape (rounding down), as Calibre's `fit_image` computes it; images that fit keep their size.
fn fit(width: u32, height: u32, bounds: (u32, u32)) -> (u32, u32) {
    let (max_width, max_height) = bounds;
    let (mut width, mut height) = (f64::from(width), f64::from(height));
    let (max_width, max_height) = (f64::from(max_width), f64::from(max_height));
    if height > max_height {
        width = (width * max_height / height).floor();
        height = max_height;
    }
    if width > max_width {
        height = (height * max_width / width).floor();
        width = max_width;
    }
    if height > max_height {
        width = (width * max_height / height).floor();
        height = max_height;
    }
    // Both values are whole numbers no larger than the originals, so they fit in `u32`.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "whole numbers between 0 and the original u32 sizes"
    )]
    (width as u32, height as u32)
}

/// `image` with any transparency blended onto white.
fn on_white(image: &DynamicImage) -> RgbImage {
    let rgba = image.to_rgba8();
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [red, green, blue, alpha] = rgba.get_pixel(x, y).0;
        let blend = |channel: u8| {
            let alpha = u16::from(alpha);
            // Rounded (channel * alpha + 255 * (255 - alpha)) / 255; the result is at most 255.
            let value = (u16::from(channel) * alpha + 255 * (255 - alpha) + 127) / 255;
            u8::try_from(value).unwrap_or(u8::MAX)
        };
        Rgb([blend(red), blend(green), blend(blue)])
    })
}

/// `href` with `%XX` escapes decoded as UTF-8 (invalid sequences replaced), as Python's
/// `urllib.parse.unquote` decodes it.
pub(crate) fn unquote(href: &str) -> Cow<'_, str> {
    if !href.contains('%') {
        return Cow::Borrowed(href);
    }
    let bytes = href.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let escaped = (bytes[at] == b'%')
            .then(|| bytes.get(at + 1..at + 3))
            .flatten()
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        if let Some(byte) = escaped {
            decoded.push(byte);
            at += 3;
        } else {
            decoded.push(bytes[at]);
            at += 1;
        }
    }
    Cow::Owned(String::from_utf8_lossy(&decoded).into_owned())
}

/// The archive path `href` names, relative to the folder `base`, with `.` and `..` resolved as
/// Python's `posixpath.normpath` resolves them; `None` for an absolute `href` or one that climbs
/// out of the archive, which name no entry.
pub(crate) fn resolve(base: &str, href: &str) -> Option<String> {
    if href.starts_with('/') {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in base.split('/').chain(href.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// The folder part of an archive path: everything before the last `/`, or empty.
pub(crate) fn folder_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

#[cfg(test)]
mod tests;
