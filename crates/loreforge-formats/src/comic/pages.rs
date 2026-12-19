//! A comic opened for reading: its pictures in reading order, decoded one at a time.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use ::zip::ZipArchive;
use fast_image_resize::images::Image;
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::RgbImage;
use sevenz_rust2::{ArchiveReader, Password};

use super::cover::{is_page, page_order};
use super::{Archive, archive_kind};
use crate::FormatError;
use crate::archive::entry_bytes;
use crate::paged::{PagedBook, no_such_page, scaled_height};

/// A comic (CBZ, CBR or CB7) opened for reading.
#[derive(Debug)]
pub struct Comic {
    /// Where the pages come from.
    pages: Pages,
}

/// Where a comic's pages come from.
#[derive(Debug)]
enum Pages {
    /// A ZIP archive, read an entry at a time: the archive and its page names in reading order.
    Zip(ZipArchive<BufReader<File>>, Vec<String>),
    /// The pages of a RAR or 7-Zip archive, in reading order, as stored (still compressed as
    /// images). These archives are read front to back, often as one compressed stream, so
    /// reading a page in the middle means decompressing all before it; reading them all once is
    /// quicker, and takes about the archive's size in memory.
    Loaded(Vec<Vec<u8>>),
}

impl Comic {
    /// Open the comic at `path`, finding its pages: the images (PNG, JPEG, GIF, WebP, AVIF or
    /// JPEG XL, by extension) outside macOS resource folders, in natural name order (so `page2`
    /// comes before `page10`), as Calibre orders a comic's pages.
    ///
    /// # Errors
    ///
    /// [`FormatError::Io`] if the file cannot be read, [`FormatError::Invalid`] if it is not a
    /// readable archive, [`FormatError::Zip`] if a CBZ cannot be read, and
    /// [`FormatError::Archive`] if a CBR or CB7 cannot be read.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::path::Path;
    ///
    /// use loreforge_formats::comic::Comic;
    /// use loreforge_formats::paged::PagedBook;
    ///
    /// let mut comic = Comic::open(Path::new("issue.cbz"))?;
    /// let first = comic.draw_page(0, 800)?;
    /// println!("{} pages; the first is {} pixels tall", comic.page_count(), first.height());
    /// # Ok::<(), loreforge_formats::FormatError>(())
    /// ```
    pub fn open(path: &Path) -> Result<Self, FormatError> {
        let mut file = File::open(path)?;
        let pages = match archive_kind(&mut file)? {
            Archive::Zip => {
                file.seek(SeekFrom::Start(0))?;
                let archive = ZipArchive::new(BufReader::new(file))?;
                let mut names: Vec<String> = archive
                    .file_names()
                    // Names that are not valid text are skipped, as for the cover.
                    .filter_map(Result::ok)
                    .filter(|name| is_page(name))
                    .map(std::borrow::Cow::into_owned)
                    .collect();
                // A stable sort, so equal names keep the archive's order.
                names.sort_by(|left, right| page_order(left, right));
                Pages::Zip(archive, names)
            }
            // UnRAR opens the file itself, by name.
            Archive::Rar => Pages::Loaded(in_order(rar_pages(path)?)),
            Archive::SevenZip => {
                file.seek(SeekFrom::Start(0))?;
                Pages::Loaded(in_order(seven_zip_pages(BufReader::new(file))?))
            }
        };
        Ok(Self { pages })
    }

    /// The stored bytes of the page at `index`.
    fn page_bytes(&mut self, index: usize) -> Result<Vec<u8>, FormatError> {
        match &mut self.pages {
            Pages::Zip(archive, names) => {
                let name = names.get(index).ok_or(no_such_page("comic"))?;
                entry_bytes(archive, name)?.ok_or(no_such_page("comic"))
            }
            // `clone` copies the page; the stored copy stays for the next time it is shown.
            Pages::Loaded(pages) => pages.get(index).cloned().ok_or(no_such_page("comic")),
        }
    }
}

impl PagedBook for Comic {
    fn page_count(&self) -> usize {
        match &self.pages {
            Pages::Zip(_, names) => names.len(),
            Pages::Loaded(pages) => pages.len(),
        }
    }

    /// Decode the page's picture and scale it to `width` (smoothly, with a bilinear filter).
    ///
    /// # Errors
    ///
    /// [`FormatError::Invalid`] if there is no such page, [`FormatError::Image`] if the picture
    /// cannot be decoded, and the archive's errors if it cannot be read.
    fn draw_page(&mut self, index: usize, width: u32) -> Result<RgbImage, FormatError> {
        let bytes = self.page_bytes(index)?;
        let picture = image::load_from_memory(&bytes)
            .map_err(|error| FormatError::Image(error.to_string()))?
            .to_rgb8();
        let width = width.max(1);
        if picture.width() == width {
            return Ok(picture);
        }
        let height = scaled_height(
            width,
            f64::from(picture.width()),
            f64::from(picture.height()),
        );
        scale(picture, width, height)
    }
}

/// `picture` scaled to `width` by `height` pixels.
///
/// # Errors
///
/// [`FormatError::Image`] if the picture cannot be scaled (which would be a bug).
fn scale(picture: RgbImage, width: u32, height: u32) -> Result<RgbImage, FormatError> {
    let failed = |error: &dyn std::error::Error| FormatError::Image(error.to_string());
    let source = Image::from_vec_u8(
        picture.width(),
        picture.height(),
        picture.into_raw(),
        PixelType::U8x3,
    )
    .map_err(|error| failed(&error))?;
    let mut target = Image::new(width, height, PixelType::U8x3);
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear));
    Resizer::new()
        .resize(&source, &mut target, &options)
        .map_err(|error| failed(&error))?;
    RgbImage::from_raw(width, height, target.into_vec())
        .ok_or_else(|| FormatError::Image("the scaled page has the wrong size".to_owned()))
}

/// The data of `pages`, `(name, data)`, in reading order.
fn in_order(mut pages: Vec<(String, Vec<u8>)>) -> Vec<Vec<u8>> {
    pages.sort_by(|(left, _), (right, _)| page_order(left, right));
    pages.into_iter().map(|(_, data)| data).collect()
}

/// The pages of the CBR at `path`, `(name, data)`, in archive order.
fn rar_pages(path: &Path) -> Result<Vec<(String, Vec<u8>)>, FormatError> {
    let mut pages = Vec::new();
    let mut cursor = unrar_ng::Archive::new(path).open_for_processing()?;
    // Each step consumes the cursor and hands back the next one (see `cover::rar_cover`).
    while let Some(entry) = cursor.read_header()? {
        // `UnRAR` reports `\` between folders on Windows; Calibre's rules are written with `/`.
        let name = entry.entry().filename.to_string_lossy().replace('\\', "/");
        cursor = if entry.entry().is_file() && is_page(&name) {
            let (data, next) = entry.read()?;
            pages.push((name, data));
            next
        } else {
            entry.skip()?
        };
    }
    Ok(pages)
}

/// The pages of the CB7 in `source`, `(name, data)`, in archive order.
fn seven_zip_pages<R: Read + Seek>(source: R) -> Result<Vec<(String, Vec<u8>)>, FormatError> {
    let mut pages = Vec::new();
    let mut reader = ArchiveReader::new(source, Password::empty())?;
    // The archive is decompressed once, front to back, handing each entry to the closure.
    reader.for_each_entries(|entry, data| {
        if !entry.is_directory && is_page(&entry.name) {
            let mut bytes = Vec::with_capacity(usize::try_from(entry.size).unwrap_or(0));
            data.read_to_end(&mut bytes)?;
            pages.push((entry.name.clone(), bytes));
        }
        Ok(true)
    })?;
    Ok(pages)
}
