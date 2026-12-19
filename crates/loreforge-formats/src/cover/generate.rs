//! Covers drawn from a book's title, authors and series, for books that have none.
//!
//! A cover is a plain background with a band across it holding the title, the series line under
//! the band and the authors near the foot. Each text is set as large as fits its area, wrapped
//! between words (and inside a word too long for a line), and centred. The typeface is Ubuntu
//! Light, the font LoreForge's interface uses, so no font has to be installed; it covers Latin,
//! Greek and Cyrillic scripts.

use std::sync::LazyLock;

use ab_glyph::{Font, FontRef, GlyphId, PxScale, ScaleFont, point};
use image::{Rgb, RgbImage};

use super::{Cover, JPEG_QUALITY, encode_jpeg};
use crate::FormatError;

/// Calibre's default size for generated covers, width by height in pixels.
const DEFAULT_SIZE: (u32, u32) = (600, 800);
/// The smallest cover side that leaves room for legible text.
const MIN_SIDE: u32 = 64;
/// Title used when a book's title is blank, as Calibre does.
const UNKNOWN: &str = "Unknown";
/// Marks text cut short because it does not fit even at the smallest size.
const ELLIPSIS: char = '\u{2026}';

/// The typeface every cover is set in, parsed once on first use.
///
/// `LazyLock` runs the closure the first time the value is used, from whichever thread gets
/// there first, and shares the result; like a module-level constant in Python that is built
/// lazily.
static FONT: LazyLock<FontRef<'static>> = LazyLock::new(|| {
    FontRef::try_from_slice(epaint_default_fonts::UBUNTU_LIGHT)
        .expect("the bundled Ubuntu Light font is a valid TrueType font")
});

/// The colours of a generated cover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Theme {
    /// Parchment band on deep blue-grey.
    Ink,
    /// Pale green band on dark green.
    Moss,
    /// Deep blue band on pale blue.
    Tide,
    /// Brick red band on cream.
    Ember,
}

impl Theme {
    /// Every theme, in the order a title picks from.
    pub const ALL: [Self; 4] = [Self::Ink, Self::Moss, Self::Tide, Self::Ember];

    /// The theme a title gets when none is chosen: always the same one for the same title, so a
    /// regenerated cover looks the same.
    #[must_use]
    pub fn for_title(title: &str) -> Self {
        // FNV-1a: a tiny, stable hash (std's `DefaultHasher` may change between Rust releases).
        let hash = title.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        });
        // The remainder is below 4, so it always indexes the array.
        Self::ALL[usize::try_from(hash % 4).unwrap_or_default()]
    }

    /// Background, band, text on the background, and text on the band.
    const fn colors(self) -> Palette {
        let (background, band, on_background, on_band) = match self {
            Self::Ink => (
                [0x1f, 0x2a, 0x36],
                [0xd9, 0xc9, 0xa3],
                [0xe8, 0xe2, 0xd4],
                [0x1f, 0x2a, 0x36],
            ),
            Self::Moss => (
                [0x2f, 0x3d, 0x2c],
                [0xc9, 0xd6, 0xb0],
                [0xee, 0xf0, 0xe2],
                [0x23, 0x30, 0x1f],
            ),
            Self::Tide => (
                [0xe6, 0xee, 0xf2],
                [0x1d, 0x4e, 0x6b],
                [0x1d, 0x34, 0x42],
                [0xf2, 0xf7, 0xfa],
            ),
            Self::Ember => (
                [0xf3, 0xe7, 0xda],
                [0x8c, 0x2f, 0x24],
                [0x4a, 0x1d, 0x17],
                [0xfb, 0xef, 0xe6],
            ),
        };
        Palette {
            background: Rgb(background),
            band: Rgb(band),
            on_background: Rgb(on_background),
            on_band: Rgb(on_band),
        }
    }
}

/// The four colours of a theme.
#[derive(Debug, Clone, Copy)]
struct Palette {
    background: Rgb<u8>,
    band: Rgb<u8>,
    on_background: Rgb<u8>,
    on_band: Rgb<u8>,
}

/// What a generated cover shows and how it looks; build it, then call [`Self::render`].
///
/// # Examples
///
/// ```
/// use loreforge_formats::cover::generate::{CoverDesign, Theme};
///
/// let cover = CoverDesign::new("Dune")
///     .authors(&["Frank Herbert"])
///     .series("Dune Chronicles", 1.0)
///     .theme(Theme::Ember)
///     .render()?;
/// assert_eq!(cover.format(), Some(loreforge_formats::cover::ImageFormat::Jpeg));
/// # Ok::<(), loreforge_formats::FormatError>(())
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct CoverDesign<'text> {
    title: &'text str,
    authors: &'text [&'text str],
    series: Option<(&'text str, f64)>,
    size: (u32, u32),
    theme: Option<Theme>,
}

impl<'text> CoverDesign<'text> {
    /// A 600 by 800 cover for `title` (blank becomes "Unknown"), in the title's own theme.
    #[must_use]
    pub const fn new(title: &'text str) -> Self {
        Self {
            title,
            authors: &[],
            series: None,
            size: DEFAULT_SIZE,
            theme: None,
        }
    }

    /// Show `authors`, joined with " & " as Calibre joins them.
    #[must_use]
    pub const fn authors(mut self, authors: &'text [&'text str]) -> Self {
        self.authors = authors;
        self
    }

    /// Show the book's place in a series, as "Book 2 of The Expanse".
    #[must_use]
    pub const fn series(mut self, name: &'text str, index: f64) -> Self {
        self.series = Some((name, index));
        self
    }

    /// Draw the cover `width` by `height` pixels.
    #[must_use]
    pub const fn size(mut self, width: u32, height: u32) -> Self {
        self.size = (width, height);
        self
    }

    /// Use `theme` instead of the title's own (see [`Theme::for_title`]).
    #[must_use]
    pub const fn theme(mut self, theme: Theme) -> Self {
        self.theme = Some(theme);
        self
    }

    /// Draw the cover and save it as a JPEG at quality 90.
    ///
    /// # Errors
    ///
    /// [`FormatError::Image`] if either side is under 64 pixels, or encoding fails.
    pub fn render(&self) -> Result<Cover, FormatError> {
        let (width, height) = self.size;
        if width < MIN_SIDE || height < MIN_SIDE {
            return Err(FormatError::Image(format!(
                "a generated cover needs {MIN_SIDE} pixels each way, not {width}x{height}"
            )));
        }
        let title = match self.title.trim() {
            "" => UNKNOWN,
            title => title,
        };
        let palette = self
            .theme
            .unwrap_or_else(|| Theme::for_title(title))
            .colors();
        let (width_f, height_f) = (f32_of(width), f32_of(height));
        let margin = width_f * 0.08;
        let text_width = width_f - 2.0 * margin;
        let band = (height_f * 0.16, height_f * 0.62);

        let mut canvas = RgbImage::from_fn(width, height, |_x, y| {
            let y = f32_of(y);
            if (band.0..band.1).contains(&y) {
                palette.band
            } else {
                palette.background
            }
        });
        // Fine rules just inside the band frame the title.
        let rule = (height_f * 0.006).max(1.0);
        for top in [band.0 + height_f * 0.025, band.1 - height_f * 0.025 - rule] {
            let area = Area::new(margin, top, text_width, rule);
            fill(&mut canvas, area, palette.on_band);
        }

        let title_area = Area::new(
            margin,
            band.0 + height_f * 0.05,
            text_width,
            (band.1 - band.0) - height_f * 0.1,
        );
        draw_block(
            &mut canvas,
            title,
            title_area,
            (height_f / 9.0, height_f / 30.0),
            palette.on_band,
        );
        if let Some((name, index)) = self.series
            && !name.trim().is_empty()
        {
            let line = format!("Book {} of {}", series_number(index), name.trim());
            let area = Area::new(margin, band.1 + height_f * 0.03, text_width, height_f * 0.1);
            draw_block(
                &mut canvas,
                &line,
                area,
                (height_f / 22.0, height_f / 40.0),
                palette.on_background,
            );
        }
        let authors = self
            .authors
            .iter()
            .map(|author| author.trim())
            .filter(|author| !author.is_empty())
            .collect::<Vec<_>>()
            .join(" & ");
        if !authors.is_empty() {
            let area = Area::new(margin, height_f * 0.78, text_width, height_f * 0.15);
            draw_block(
                &mut canvas,
                &authors,
                area,
                (height_f / 16.0, height_f / 40.0),
                palette.on_background,
            );
        }
        encode_jpeg(&canvas, JPEG_QUALITY).map(Cover::new)
    }
}

/// A series index as Calibre shows it: whole numbers without decimals, others with up to two.
fn series_number(index: f64) -> String {
    let text = format!("{index:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// A rectangle on the canvas, in pixels.
#[derive(Debug, Clone, Copy)]
struct Area {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl Area {
    const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// Paint `area` in `color`.
fn fill(canvas: &mut RgbImage, area: Area, color: Rgb<u8>) {
    let columns = pixel(area.x)..pixel(area.x + area.width);
    for y in pixel(area.y)..pixel(area.y + area.height) {
        for x in columns.clone() {
            put(canvas, x, y, color, 1.0);
        }
    }
}

/// Set `text` as large as fits `area` (between `sizes.0` and `sizes.1` pixels), wrapped and
/// centred; text that does not fit even at the smallest size is cut short with an ellipsis.
fn draw_block(canvas: &mut RgbImage, text: &str, area: Area, sizes: (f32, f32), color: Rgb<u8>) {
    let (largest, smallest) = (pixel(sizes.0).max(1), pixel(sizes.1).max(1));
    let fits = |size: i64| {
        let size = f32_of_pixel(size);
        f32_of_count(wrap(text, size, area.width).len()) * line_height(size) <= area.height
    };
    // Prefer a size at which no word has to be split across lines.
    let fits_whole = |size: i64| {
        fits(size)
            && text
                .split_whitespace()
                .all(|word| text_width(word, f32_of_pixel(size)) <= area.width)
    };
    let low = if fits_whole(smallest) {
        largest_fitting(smallest, largest, fits_whole)
    } else {
        largest_fitting(smallest, largest, fits)
    };
    let size = f32_of_pixel(low);
    let mut lines = wrap(text, size, area.width);
    let room = pixel(area.height / line_height(size)).max(1);
    let room = usize::try_from(room).unwrap_or(1);
    if lines.len() > room {
        lines.truncate(room);
        if let Some(last) = lines.last_mut() {
            ellipsize(last, size, area.width);
        }
    }

    let scaled = FONT.as_scaled(PxScale::from(size));
    let top = area.y + (area.height - f32_of_count(lines.len()) * line_height(size)) / 2.0;
    for (row, line) in lines.iter().enumerate() {
        let baseline = top + f32_of_count(row) * line_height(size) + scaled.ascent();
        let left = area.x + (area.width - text_width(line, size)) / 2.0;
        draw_line(canvas, line, size, (left, baseline), color);
    }
}

/// The largest size from `smallest` to `largest` for which `fits` holds, or `smallest` if none.
///
/// A binary search: smaller text never needs more room, so the sizes that fit form a range
/// starting at `smallest`.
fn largest_fitting(smallest: i64, largest: i64, fits: impl Fn(i64) -> bool) -> i64 {
    let (mut low, mut high) = (smallest, largest.max(smallest));
    while low < high {
        let middle = low + (high - low + 1) / 2;
        if fits(middle) {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    low
}

/// The distance from one baseline to the next at `size` pixels.
fn line_height(size: f32) -> f32 {
    let scaled = FONT.as_scaled(PxScale::from(size));
    scaled.height() + scaled.line_gap()
}

/// Break `text` into lines no wider than `width` at `size` pixels: between words where
/// possible, inside a word that is too wide on its own.
fn wrap(text: &str, size: f32, width: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let candidate = if line.is_empty() {
            word.to_owned()
        } else {
            format!("{line} {word}")
        };
        if text_width(&candidate, size) <= width {
            line = candidate;
            continue;
        }
        if !line.is_empty() {
            lines.push(std::mem::take(&mut line));
        }
        for character in word.chars() {
            line.push(character);
            if text_width(&line, size) > width && line.chars().nth(1).is_some() {
                line.pop();
                lines.push(std::mem::take(&mut line));
                line.push(character);
            }
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// Shorten `line` until it fits `width` with an ellipsis after it, and add the ellipsis.
fn ellipsize(line: &mut String, size: f32, width: f32) {
    loop {
        let candidate = format!("{}{ELLIPSIS}", line.trim_end());
        if text_width(&candidate, size) <= width || line.pop().is_none() {
            *line = candidate;
            return;
        }
    }
}

/// How wide `text` is at `size` pixels.
fn text_width(text: &str, size: f32) -> f32 {
    walk(text, size, |_glyph, _x| {})
}

/// Visit each glyph of `text` at `size` pixels with its offset from the line's start, applying
/// kerning, and return the line's width.
fn walk(text: &str, size: f32, mut visit: impl FnMut(GlyphId, f32)) -> f32 {
    let scaled = FONT.as_scaled(PxScale::from(size));
    let mut caret = 0.0;
    let mut previous = None;
    for character in text.chars() {
        let glyph = FONT.glyph_id(character);
        if let Some(previous) = previous {
            caret += scaled.kern(previous, glyph);
        }
        visit(glyph, caret);
        caret += scaled.h_advance(glyph);
        previous = Some(glyph);
    }
    caret
}

/// Draw `text` at `size` pixels with its baseline starting at `origin`, anti-aliased.
fn draw_line(canvas: &mut RgbImage, text: &str, size: f32, origin: (f32, f32), color: Rgb<u8>) {
    let (left, baseline) = origin;
    walk(text, size, |glyph, offset| {
        let positioned = glyph.with_scale_and_position(size, point(left + offset, baseline));
        if let Some(outline) = FONT.outline_glyph(positioned) {
            let bounds = outline.px_bounds();
            let (origin_x, origin_y) = (pixel(bounds.min.x), pixel(bounds.min.y));
            outline.draw(|x, y, coverage| {
                put(
                    canvas,
                    origin_x + i64::from(x),
                    origin_y + i64::from(y),
                    color,
                    coverage,
                );
            });
        }
    });
}

/// Blend `color` over the pixel at (`x`, `y`) with `coverage` from 0 to 1; pixels off the
/// canvas are ignored.
fn put(canvas: &mut RgbImage, x: i64, y: i64, color: Rgb<u8>, coverage: f32) {
    let (Ok(x), Ok(y)) = (u32::try_from(x), u32::try_from(y)) else {
        return;
    };
    if let Some(under) = canvas.get_pixel_mut_checked(x, y) {
        let coverage = coverage.clamp(0.0, 1.0);
        for (channel, over) in under.0.iter_mut().zip(color.0) {
            let (from, to) = (f32::from(*channel), f32::from(over));
            *channel = channel_value(from + (to - from) * coverage);
        }
    }
}

/// `value` rounded down to a whole pixel position.
#[expect(
    clippy::cast_possible_truncation,
    reason = "cover coordinates are a few thousand pixels at most, far inside i64"
)]
fn pixel(value: f32) -> i64 {
    value.floor() as i64
}

/// A colour channel from a blended value between 0 and 255.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is clamped to 0..=255 first"
)]
fn channel_value(value: f32) -> u8 {
    value.round().clamp(0.0, 255.0) as u8
}

/// A pixel count as a float; covers are far smaller than the 2^24 pixels `f32` holds exactly.
#[expect(
    clippy::cast_precision_loss,
    reason = "cover sides are far below 2^24 pixels"
)]
fn f32_of(value: u32) -> f32 {
    value as f32
}

/// A pixel position as a float (see [`f32_of`]).
#[expect(
    clippy::cast_precision_loss,
    reason = "cover sizes are far below 2^24 pixels"
)]
fn f32_of_pixel(value: i64) -> f32 {
    value as f32
}

/// A small count (lines of text) as a float.
#[expect(
    clippy::cast_precision_loss,
    reason = "a cover holds a few dozen lines at most"
)]
fn f32_of_count(value: usize) -> f32 {
    value as f32
}

#[cfg(test)]
mod tests {
    use image::GenericImageView;

    use super::*;
    use crate::cover::ImageFormat;

    fn decode(cover: &Cover) -> image::DynamicImage {
        image::load_from_memory(cover.data()).expect("generated covers decode")
    }

    #[test]
    fn covers_are_jpegs_of_the_requested_size() -> Result<(), FormatError> {
        let cover = CoverDesign::new("Dune")
            .authors(&["Frank Herbert"])
            .size(300, 450)
            .render()?;

        assert_eq!(cover.format(), Some(ImageFormat::Jpeg));
        assert_eq!(decode(&cover).dimensions(), (300, 450));
        Ok(())
    }

    #[test]
    fn the_default_size_is_calibres() -> Result<(), FormatError> {
        let cover = CoverDesign::new("Dune").render()?;

        assert_eq!(decode(&cover).dimensions(), DEFAULT_SIZE);
        Ok(())
    }

    #[test]
    fn the_same_book_gives_the_same_cover() -> Result<(), FormatError> {
        let design = CoverDesign::new("Leviathan Wakes")
            .authors(&["James S. A. Corey"])
            .series("The Expanse", 1.0);

        assert_eq!(design.render()?, design.render()?);
        Ok(())
    }

    #[test]
    fn text_is_drawn_in_the_band() -> Result<(), FormatError> {
        let blank = decode(&CoverDesign::new(" ").theme(Theme::Ink).render()?).to_rgb8();
        let titled = decode(&CoverDesign::new("Dune").theme(Theme::Ink).render()?).to_rgb8();

        let differing = blank
            .pixels()
            .zip(titled.pixels())
            .filter(|(left, right)| left != right)
            .count();
        // "Unknown" and "Dune" differ in the band and nowhere else.
        assert!(differing > 1000, "{differing} pixels differ");
        let band_middle = DEFAULT_SIZE.1 * 39 / 100;
        let changed_rows = (0..DEFAULT_SIZE.1).filter(|&y| {
            (0..DEFAULT_SIZE.0).any(|x| blank.get_pixel(x, y) != titled.get_pixel(x, y))
        });
        assert!(
            changed_rows
                .clone()
                .all(|y| y > DEFAULT_SIZE.1 / 8 && y < DEFAULT_SIZE.1 * 2 / 3)
        );
        assert!(changed_rows.clone().any(|y| y == band_middle));
        Ok(())
    }

    #[test]
    fn tiny_covers_are_refused() {
        let result = CoverDesign::new("Dune").size(10, 800).render();

        assert!(matches!(result, Err(FormatError::Image(_))));
    }

    #[test]
    fn themes_are_stable_per_title() {
        assert_eq!(Theme::for_title("Dune"), Theme::for_title("Dune"));
        let themes: std::collections::HashSet<Theme> = [
            "Dune",
            "Emma",
            "Ulysses",
            "Beloved",
            "Middlemarch",
            "Persuasion",
        ]
        .iter()
        .map(|title| Theme::for_title(title))
        .collect();
        assert!(themes.len() > 1, "titles spread across themes");
    }

    #[test]
    fn long_words_wrap_inside_the_word() {
        let lines = wrap("Supercalifragilisticexpialidocious", 40.0, 200.0);

        assert!(lines.len() > 1);
        assert!(lines.iter().all(|line| text_width(line, 40.0) <= 200.0));
        assert_eq!(lines.concat(), "Supercalifragilisticexpialidocious");
    }

    #[test]
    fn words_wrap_between_words() {
        let lines = wrap("The Left Hand of Darkness", 40.0, 250.0);

        assert!(lines.len() > 1);
        assert_eq!(lines.join(" "), "The Left Hand of Darkness");
    }

    #[test]
    fn overlong_text_ends_with_an_ellipsis() {
        let mut line = "A very long line of text indeed".to_owned();

        ellipsize(&mut line, 40.0, 150.0);

        assert!(line.ends_with(ELLIPSIS));
        assert!(text_width(&line, 40.0) <= 150.0);
    }

    #[test]
    fn the_largest_fitting_size_is_found() {
        let fits = |size: i64| size <= 30;

        assert_eq!(largest_fitting(10, 90, fits), 30);
        assert_eq!(
            largest_fitting(40, 90, fits),
            40,
            "the smallest size when none fits"
        );
    }

    #[test]
    fn series_numbers_drop_needless_decimals() {
        assert_eq!(series_number(2.0), "2");
        assert_eq!(series_number(1.5), "1.5");
        assert_eq!(series_number(0.25), "0.25");
    }
}
