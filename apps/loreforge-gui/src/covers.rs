//! Cover thumbnails for the cover grid, decoded on background threads and kept as textures.
//!
//! Only covers on screen are asked for, and at most [`MAX_IN_FLIGHT`] are decoded at a time, so
//! scrolling quickly past thousands of books does not queue thousands of decodes: a cover
//! still on screen when a decode finishes is simply asked for again on the next frame. At most
//! [`MAX_TEXTURES`] thumbnails are kept; beyond that, those drawn longest ago are dropped.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use loreforge_core::library::ids::BookId;

/// The largest thumbnail, in pixels: covers are scaled to fit, keeping their shape.
pub const THUMBNAIL_SIZE: [u32; 2] = [160, 240];
/// Most covers decoded at once.
pub const MAX_IN_FLIGHT: usize = 16;
/// Most thumbnails kept (about 150 KB each at full size).
pub const MAX_TEXTURES: usize = 384;

/// What is known about one book's cover.
pub enum Cover {
    /// Being decoded.
    Loading,
    /// Decoded and ready to draw.
    Ready(TextureHandle),
    /// The book has no cover, or it could not be read.
    Missing,
}

// Written by hand because `TextureHandle` does not implement `Debug`; a texture is shown by
// its id.
impl std::fmt::Debug for Cover {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Loading => formatter.write_str("Loading"),
            Self::Ready(texture) => formatter.debug_tuple("Ready").field(&texture.id()).finish(),
            Self::Missing => formatter.write_str("Missing"),
        }
    }
}

/// One cached cover and the frame it was last drawn in.
#[derive(Debug)]
struct Entry {
    cover: Cover,
    last_used: u64,
}

/// A decoded thumbnail, or `None` if the cover could not be read.
type Decoded = (BookId, Option<ColorImage>);

/// Cover thumbnails of one library, by book.
#[derive(Debug)]
pub struct CoverCache {
    entries: HashMap<BookId, Entry>,
    /// Entries holding a texture.
    ready: usize,
    /// Covers being decoded.
    in_flight: usize,
    /// Counts frames, to tell which covers were drawn recently.
    frame: u64,
    /// Handed to each decode, which sends its result back through it.
    sender: Sender<Decoded>,
    /// Where finished decodes arrive.
    receiver: Receiver<Decoded>,
}

impl Default for CoverCache {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            entries: HashMap::new(),
            ready: 0,
            in_flight: 0,
            frame: 0,
            sender,
            receiver,
        }
    }
}

impl CoverCache {
    /// Start a frame: turn finished decodes into textures and drop the thumbnails drawn
    /// longest ago if there are too many. Call once per frame before [`CoverCache::cover`].
    ///
    /// # Arguments
    ///
    /// * `ctx` - The window's egui context, which owns the textures.
    pub fn begin_frame(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        // `try_iter` takes whatever has arrived without waiting, like `queue.get_nowait()` in a
        // loop until `queue.Empty`.
        for (book, image) in self.receiver.try_iter() {
            self.in_flight -= 1;
            let cover = image.map_or(Cover::Missing, |image| {
                Cover::Ready(ctx.load_texture(
                    format!("cover-{}", book.get()),
                    image,
                    TextureOptions::LINEAR,
                ))
            });
            self.ready += usize::from(matches!(cover, Cover::Ready(_)));
            // The entry replaced is the cover's `Loading` one.
            self.entries.insert(
                book,
                Entry {
                    cover,
                    last_used: self.frame,
                },
            );
        }
        self.evict();
    }

    /// `book`'s cover as far as it is known, asking for it to be decoded if it has not been.
    ///
    /// # Arguments
    ///
    /// * `book` - The book drawn.
    /// * `path` - Gives where its cover is stored, or `None` if it has none; called only when
    ///   the cover is not cached yet.
    /// * `ctx` - The window's egui context, redrawn when the decode finishes.
    ///
    /// # Returns
    ///
    /// The cover's state, or `None` if it is not being decoded yet because too many others
    /// are; ask again next frame.
    pub fn cover(
        &mut self,
        book: BookId,
        path: impl FnOnce() -> Option<PathBuf>,
        ctx: &egui::Context,
    ) -> Option<&Cover> {
        let frame = self.frame;
        if !self.entries.contains_key(&book) {
            let cover = match path() {
                None => Cover::Missing,
                Some(_) if self.in_flight >= MAX_IN_FLIGHT => return None,
                Some(path) => {
                    self.decode(book, path, ctx);
                    Cover::Loading
                }
            };
            self.entries.insert(
                book,
                Entry {
                    cover,
                    last_used: frame,
                },
            );
        }
        // The entry exists now; `map` notes the use and hands back the cover.
        self.entries.get_mut(&book).map(|entry| {
            entry.last_used = frame;
            &entry.cover
        })
    }

    /// Decode `path` into a thumbnail on the thread pool.
    fn decode(&mut self, book: BookId, path: PathBuf, ctx: &egui::Context) {
        self.in_flight += 1;
        let sender = self.sender.clone();
        let ctx = ctx.clone();
        rayon::spawn(move || {
            let image = thumbnail(&path)
                .inspect_err(|error| {
                    tracing::warn!(path = %path.display(), %error, "cover could not be read");
                })
                .ok();
            // The cache is gone if the library was closed meanwhile; nothing then waits.
            if sender.send((book, image)).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    /// Drop the ready thumbnails drawn longest ago while there are more than [`MAX_TEXTURES`].
    /// Those drawn this frame always stay.
    fn evict(&mut self) {
        let excess = self.ready.saturating_sub(MAX_TEXTURES);
        if excess == 0 {
            return;
        }
        let mut stale: Vec<(u64, BookId)> = self
            .entries
            .iter()
            .filter(|(_, entry)| {
                matches!(entry.cover, Cover::Ready(_)) && entry.last_used < self.frame
            })
            .map(|(&book, entry)| (entry.last_used, book))
            .collect();
        let excess = excess.min(stale.len());
        if excess == 0 {
            return;
        }
        // Partition so the `excess` oldest come first, without sorting the rest.
        stale.select_nth_unstable(excess - 1);
        for (_, book) in &stale[..excess] {
            // Dropping the last handle frees the texture.
            self.entries.remove(book);
        }
        self.ready -= excess;
    }

    /// Whether `book`'s thumbnail is ready to draw.
    #[cfg(test)]
    pub fn is_ready(&self, book: BookId) -> bool {
        self.entries
            .get(&book)
            .is_some_and(|entry| matches!(entry.cover, Cover::Ready(_)))
    }
}

/// Read the image at `path` and scale it to fit [`THUMBNAIL_SIZE`].
fn thumbnail(path: &Path) -> image::ImageResult<ColorImage> {
    let [width, height] = THUMBNAIL_SIZE;
    let image = image::ImageReader::open(path)?
        .with_guessed_format()?
        .decode()?
        .thumbnail(width, height)
        .into_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    Ok(ColorImage::from_rgba_unmultiplied(size, image.as_raw()))
}

#[cfg(test)]
pub mod tests {
    use std::time::{Duration, Instant};

    use image::{ImageFormat, Rgb, RgbImage};

    use super::*;

    /// A `width` x `height` JPEG of one colour.
    pub fn jpeg(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        RgbImage::from_pixel(width, height, Rgb([200, 40, 40]))
            .write_to(&mut bytes, ImageFormat::Jpeg)
            .expect("encode a JPEG");
        bytes.into_inner()
    }

    /// Ask for `book`'s cover until it is no longer loading, for at most ten seconds.
    fn wait_for<'cache>(
        cache: &'cache mut CoverCache,
        book: BookId,
        path: Option<PathBuf>,
        ctx: &egui::Context,
    ) -> &'cache Cover {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            cache.begin_frame(ctx);
            let done = !matches!(
                cache.cover(book, || path.clone(), ctx),
                Some(Cover::Loading)
            );
            if done || Instant::now() > deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        cache.cover(book, || path, ctx).expect("asked for already")
    }

    #[test]
    fn a_cover_is_scaled_to_fit_the_thumbnail() {
        let folder = tempfile::tempdir().expect("temp dir");
        let path = folder.path().join("cover.jpg");
        std::fs::write(&path, jpeg(600, 900)).expect("write cover");
        let ctx = egui::Context::default();
        let mut cache = CoverCache::default();

        let cover = wait_for(&mut cache, BookId::new(1), Some(path), &ctx);

        let Cover::Ready(texture) = cover else {
            panic!("expected a texture, got {cover:?}");
        };
        assert_eq!(texture.resolution(), [160, 240]);
    }

    #[test]
    fn a_book_without_a_cover_or_with_a_broken_one_is_missing() {
        let folder = tempfile::tempdir().expect("temp dir");
        let broken = folder.path().join("cover.jpg");
        std::fs::write(&broken, b"not an image").expect("write cover");
        let ctx = egui::Context::default();
        let mut cache = CoverCache::default();

        assert!(matches!(
            cache.cover(BookId::new(1), || None, &ctx),
            Some(Cover::Missing)
        ));
        assert!(matches!(
            wait_for(&mut cache, BookId::new(2), Some(broken), &ctx),
            Cover::Missing
        ));
        assert_eq!(cache.in_flight, 0);
    }

    #[test]
    fn only_a_few_covers_are_decoded_at_once() {
        let ctx = egui::Context::default();
        let mut cache = CoverCache::default();
        cache.begin_frame(&ctx);

        let asked = (1..=40)
            .filter(|&id| {
                let path = PathBuf::from(format!("missing-{id}.jpg"));
                cache.cover(BookId::new(id), || Some(path), &ctx).is_some()
            })
            .count();

        assert_eq!(asked, MAX_IN_FLIGHT);
        assert_eq!(cache.in_flight, MAX_IN_FLIGHT);
    }

    #[test]
    fn the_covers_drawn_longest_ago_are_dropped_first() {
        let ctx = egui::Context::default();
        let mut cache = CoverCache::default();
        let blank = ColorImage::filled([1, 1], egui::Color32::WHITE);
        let total = MAX_TEXTURES + 10;
        for (frame, id) in (1..=total).enumerate() {
            let texture = ctx.load_texture("test", blank.clone(), TextureOptions::LINEAR);
            let book = BookId::new(i64::try_from(id).expect("small"));
            cache.entries.insert(
                book,
                Entry {
                    cover: Cover::Ready(texture),
                    last_used: frame as u64,
                },
            );
        }
        cache.ready = total;
        cache.frame = total as u64;

        cache.evict();

        assert_eq!(cache.ready, MAX_TEXTURES);
        assert_eq!(cache.entries.len(), MAX_TEXTURES);
        assert!(
            !cache.entries.contains_key(&BookId::new(1)),
            "oldest dropped"
        );
        assert!(cache.entries.contains_key(&BookId::new(11)));
        let newest = BookId::new(i64::try_from(total).expect("small"));
        assert!(cache.entries.contains_key(&newest));
    }
}
