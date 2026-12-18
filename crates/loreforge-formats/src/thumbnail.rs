//! A folder of small JPEG copies of book covers, for showing many books at once.
//!
//! Each book has one file, `<book id>.jpg`. The file starts with a JPEG comment naming the cover
//! it was made from (its size and modification time) and the thumbnail size, so checking whether
//! a thumbnail is current reads only its first bytes, and a changed cover or size is noticed
//! without any separate index. Thumbnails are written beside their final name and renamed into
//! place, so a reader never sees half a file.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use loreforge_core::library::ids::BookId;
use rayon::prelude::{IntoParallelRefIterator, ParallelIterator};

use crate::FormatError;
use crate::cover::{Resize, jpeg_within};

/// Extension of thumbnail files.
const EXTENSION: &str = "jpg";
/// Extension of a thumbnail being written.
const PARTIAL_EXTENSION: &str = "jpg.part";
/// The JPEG start-of-image marker.
const START_OF_IMAGE: [u8; 2] = [0xFF, 0xD8];
/// The JPEG comment marker.
const COMMENT: [u8; 2] = [0xFF, 0xFE];

/// A folder of cover thumbnails, each no larger than a fixed size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThumbnailCache {
    folder: PathBuf,
    bounds: (u32, u32),
}

/// What [`ThumbnailCache::refresh`] did.
#[derive(Debug, Default)]
pub struct Refresh {
    /// Thumbnails made or remade.
    pub created: usize,
    /// Thumbnails that were already current.
    pub kept: usize,
    /// Thumbnails deleted because their book was not listed.
    pub removed: usize,
    /// Books whose thumbnail could not be made, and why.
    pub failed: Vec<(BookId, FormatError)>,
}

/// What happened to one book's thumbnail.
enum Outcome {
    Created,
    Kept,
}

impl ThumbnailCache {
    /// Use `folder` (created if missing) for thumbnails at most `max_width` by `max_height`
    /// pixels. Thumbnails made at another size are remade when next asked for.
    ///
    /// # Arguments
    ///
    /// * `folder` - Where thumbnails are kept; one folder per library.
    /// * `max_width`, `max_height` - The largest thumbnail, in pixels; at least 1 each.
    ///
    /// # Errors
    ///
    /// [`FormatError::Io`] if the folder cannot be created.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use loreforge_core::library::ids::BookId;
    /// use loreforge_formats::thumbnail::ThumbnailCache;
    ///
    /// let cache = ThumbnailCache::open("thumbnails", 200, 300)?;
    /// let cover = "Calibre Library/Frank Herbert/Dune (1)/cover.jpg";
    /// let thumbnail = cache.thumbnail(BookId::new(1), cover.as_ref())?;
    /// println!("{}", thumbnail.display());
    /// # Ok::<(), loreforge_formats::FormatError>(())
    /// ```
    pub fn open(
        folder: impl Into<PathBuf>,
        max_width: u32,
        max_height: u32,
    ) -> Result<Self, FormatError> {
        let folder = folder.into();
        std::fs::create_dir_all(&folder)?;
        Ok(Self {
            folder,
            bounds: (max_width.max(1), max_height.max(1)),
        })
    }

    /// The thumbnail folder.
    #[must_use]
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// The path of `book`'s thumbnail of `cover`, made first if it is missing or out of date.
    ///
    /// # Arguments
    ///
    /// * `book` - The book the cover belongs to.
    /// * `cover` - The cover image file (any format the `image` crate decodes here).
    ///
    /// # Errors
    ///
    /// [`FormatError::Io`] if the cover cannot be read or the thumbnail written, and
    /// [`FormatError::Image`] if the cover cannot be decoded.
    pub fn thumbnail(&self, book: BookId, cover: &Path) -> Result<PathBuf, FormatError> {
        self.ensure(book, cover)?;
        Ok(self.path_of(book))
    }

    /// Bring the folder in line with `covers`, the full list of books with covers: make each
    /// missing or out-of-date thumbnail, in parallel across all processor cores, and delete the
    /// thumbnails of books not listed.
    ///
    /// A failure for one book is recorded in [`Refresh::failed`] and does not stop the others.
    ///
    /// # Arguments
    ///
    /// * `covers` - Every book that has a cover, with the path of its cover image.
    ///
    /// # Errors
    ///
    /// [`FormatError::Io`] if the folder cannot be listed.
    pub fn refresh(&self, covers: &[(BookId, PathBuf)]) -> Result<Refresh, FormatError> {
        // `par_iter` splits the list across rayon's thread pool, one worker per core.
        let outcomes: Vec<(BookId, Result<Outcome, FormatError>)> = covers
            .par_iter()
            .map(|(book, cover)| (*book, self.ensure(*book, cover)))
            .collect();
        let mut refresh = Refresh::default();
        for (book, outcome) in outcomes {
            match outcome {
                Ok(Outcome::Created) => refresh.created += 1,
                Ok(Outcome::Kept) => refresh.kept += 1,
                Err(error) => refresh.failed.push((book, error)),
            }
        }
        refresh.removed = self.prune(covers)?;
        Ok(refresh)
    }

    /// Make `book`'s thumbnail unless the one on disk already matches `cover`.
    fn ensure(&self, book: BookId, cover: &Path) -> Result<Outcome, FormatError> {
        let metadata = std::fs::metadata(cover)?;
        let modified_ns = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |since| since.as_nanos());
        let header = self.header(metadata.len(), modified_ns);
        let path = self.path_of(book);
        if starts_with(&path, &header)? {
            return Ok(Outcome::Kept);
        }
        let image = jpeg_within(std::fs::read(cover)?, self.bounds, Resize::Fast)?;
        let mut contents = Vec::with_capacity(header.len() + image.len());
        contents.extend_from_slice(&header);
        // `image` is a JPEG, so it starts with the start-of-image marker the header repeats.
        contents.extend_from_slice(image.get(START_OF_IMAGE.len()..).unwrap_or_default());
        let partial = path.with_extension(PARTIAL_EXTENSION);
        let written =
            std::fs::write(&partial, &contents).and_then(|()| std::fs::rename(&partial, &path));
        if written.is_err() {
            // Best effort: the write error matters more than a failed clean-up.
            let _ = std::fs::remove_file(&partial);
        }
        written?;
        Ok(Outcome::Created)
    }

    /// The first bytes of a current thumbnail: the start-of-image marker and a comment naming
    /// the cover's size and modification time and the thumbnail size.
    fn header(&self, cover_size: u64, modified_ns: u128) -> Vec<u8> {
        let (width, height) = self.bounds;
        let text =
            format!("LoreForge thumbnail {width}x{height} of {cover_size} bytes at {modified_ns}");
        // A comment segment's length counts its own two length bytes; the text is under 100 bytes.
        let length = u16::try_from(text.len() + 2).unwrap_or(u16::MAX);
        let mut header = Vec::with_capacity(START_OF_IMAGE.len() + COMMENT.len() + 2 + text.len());
        header.extend_from_slice(&START_OF_IMAGE);
        header.extend_from_slice(&COMMENT);
        header.extend_from_slice(&length.to_be_bytes());
        header.extend_from_slice(text.as_bytes());
        header
    }

    /// Where `book`'s thumbnail is kept.
    fn path_of(&self, book: BookId) -> PathBuf {
        self.folder.join(format!("{book}.{EXTENSION}"))
    }

    /// Delete thumbnails (and abandoned partial files) of books not in `covers`; return how many
    /// thumbnails went.
    fn prune(&self, covers: &[(BookId, PathBuf)]) -> Result<usize, FormatError> {
        let wanted: HashSet<i64> = covers.iter().map(|(book, _)| book.get()).collect();
        let mut removed = 0;
        for entry in std::fs::read_dir(&self.folder)? {
            let path = entry?.path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if name.ends_with(&format!(".{PARTIAL_EXTENSION}")) {
                // Left by a write that was interrupted.
                let _ = std::fs::remove_file(&path);
                continue;
            }
            let Some(id) = name
                .strip_suffix(&format!(".{EXTENSION}"))
                .and_then(|stem| stem.parse::<i64>().ok())
            else {
                continue;
            };
            if !wanted.contains(&id) {
                std::fs::remove_file(&path)?;
                removed += 1;
            }
        }
        Ok(removed)
    }
}

/// Whether the file at `path` starts with `expected`; a missing file does not.
fn starts_with(path: &Path, expected: &[u8]) -> Result<bool, FormatError> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let mut head = vec![0; expected.len()];
    match file.read_exact(&mut head) {
        Ok(()) => Ok(head == expected),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use image::{DynamicImage, GenericImageView, RgbImage, RgbaImage};

    use super::*;

    /// A `width` by `height` image file in `format`.
    fn image_file(width: u32, height: u32, format: image::ImageFormat) -> Vec<u8> {
        let image = if format == image::ImageFormat::Png {
            DynamicImage::ImageRgba8(RgbaImage::from_pixel(
                width,
                height,
                image::Rgba([10, 200, 30, 128]),
            ))
        } else {
            DynamicImage::ImageRgb8(RgbImage::from_fn(width, height, |x, y| {
                image::Rgb([x.to_le_bytes()[0], y.to_le_bytes()[0], 90])
            }))
        };
        let mut bytes = io::Cursor::new(Vec::new());
        image
            .write_to(&mut bytes, format)
            .expect("encode test image");
        bytes.into_inner()
    }

    fn setup() -> (tempfile::TempDir, ThumbnailCache) {
        let folder = tempfile::tempdir().expect("temp dir");
        let cache =
            ThumbnailCache::open(folder.path().join("thumbs"), 100, 150).expect("cache opens");
        (folder, cache)
    }

    fn dimensions(path: &Path) -> (u32, u32) {
        image::open(path).expect("thumbnail decodes").dimensions()
    }

    #[test]
    fn thumbnails_fit_the_bounds_and_keep_their_shape() -> Result<(), FormatError> {
        let (folder, cache) = setup();
        let cover = folder.path().join("cover.jpg");
        std::fs::write(&cover, image_file(600, 800, image::ImageFormat::Jpeg))?;

        let thumbnail = cache.thumbnail(BookId::new(7), &cover)?;

        assert_eq!(thumbnail, cache.folder().join("7.jpg"));
        assert_eq!(dimensions(&thumbnail), (100, 133));
        Ok(())
    }

    #[test]
    fn transparent_covers_become_jpegs() -> Result<(), FormatError> {
        let (folder, cache) = setup();
        let cover = folder.path().join("cover.png");
        std::fs::write(&cover, image_file(50, 50, image::ImageFormat::Png))?;

        let thumbnail = cache.thumbnail(BookId::new(1), &cover)?;

        let bytes = std::fs::read(&thumbnail)?;
        assert_eq!(
            crate::cover::ImageFormat::sniff(&bytes),
            Some(crate::cover::ImageFormat::Jpeg)
        );
        assert_eq!(
            dimensions(&thumbnail),
            (50, 50),
            "small covers are not enlarged"
        );
        Ok(())
    }

    #[test]
    fn current_thumbnails_are_kept_and_changed_covers_remade() -> Result<(), FormatError> {
        let (folder, cache) = setup();
        let cover = folder.path().join("cover.jpg");
        std::fs::write(&cover, image_file(600, 800, image::ImageFormat::Jpeg))?;
        let covers = [(BookId::new(1), cover.clone())];

        let first = cache.refresh(&covers)?;
        let second = cache.refresh(&covers)?;
        std::fs::write(&cover, image_file(800, 600, image::ImageFormat::Jpeg))?;
        File::options()
            .write(true)
            .open(&cover)?
            .set_modified(SystemTime::now() + Duration::from_secs(5))?;
        let third = cache.refresh(&covers)?;

        assert_eq!((first.created, first.kept), (1, 0));
        assert_eq!((second.created, second.kept), (0, 1));
        assert_eq!((third.created, third.kept), (1, 0));
        assert_eq!(dimensions(&cache.folder().join("1.jpg")), (100, 75));
        Ok(())
    }

    #[test]
    fn a_new_size_remakes_thumbnails() -> Result<(), FormatError> {
        let (folder, cache) = setup();
        let cover = folder.path().join("cover.jpg");
        std::fs::write(&cover, image_file(600, 800, image::ImageFormat::Jpeg))?;
        cache.thumbnail(BookId::new(1), &cover)?;

        let larger = ThumbnailCache::open(cache.folder(), 300, 400)?;
        let thumbnail = larger.thumbnail(BookId::new(1), &cover)?;

        assert_eq!(dimensions(&thumbnail), (300, 400));
        Ok(())
    }

    #[test]
    fn refresh_removes_unlisted_books_and_reports_failures() -> Result<(), FormatError> {
        let (folder, cache) = setup();
        let cover = folder.path().join("cover.jpg");
        std::fs::write(&cover, image_file(60, 80, image::ImageFormat::Jpeg))?;
        let broken = folder.path().join("broken.jpg");
        std::fs::write(&broken, b"not an image")?;
        cache.thumbnail(BookId::new(9), &cover)?;
        std::fs::write(cache.folder().join("3.jpg.part"), b"interrupted")?;
        std::fs::write(cache.folder().join("notes.txt"), b"not ours")?;

        let refresh = cache.refresh(&[
            (BookId::new(1), cover.clone()),
            (BookId::new(2), broken),
            (BookId::new(4), folder.path().join("missing.jpg")),
        ])?;

        assert_eq!((refresh.created, refresh.kept, refresh.removed), (1, 0, 1));
        let mut failed: Vec<i64> = refresh.failed.iter().map(|(book, _)| book.get()).collect();
        failed.sort_unstable();
        assert_eq!(failed, [2, 4]);
        let mut names: Vec<String> = std::fs::read_dir(cache.folder())?
            .map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()))
            .collect::<io::Result<_>>()?;
        names.sort_unstable();
        assert_eq!(names, ["1.jpg", "notes.txt"]);
        Ok(())
    }

    #[test]
    fn many_books_are_made_in_parallel() -> Result<(), FormatError> {
        let (folder, cache) = setup();
        let covers: Vec<(BookId, PathBuf)> = (0..16)
            .map(|id| {
                let cover = folder.path().join(format!("{id}.png"));
                std::fs::write(&cover, image_file(200, 300, image::ImageFormat::Png))?;
                Ok((BookId::new(id), cover))
            })
            .collect::<io::Result<_>>()?;

        let refresh = cache.refresh(&covers)?;

        assert_eq!(refresh.created, 16);
        assert!(refresh.failed.is_empty());
        Ok(())
    }
}
