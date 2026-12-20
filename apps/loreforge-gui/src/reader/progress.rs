//! Reading progress: how far through the book the reader is, and keeping where they are, so the
//! book opens there next time and the library can show how much of it has been read.
//!
//! Where the reader is is saved once the view has stayed put for [`SAVE_DELAY`], so scrolling
//! does not write to the database at every step, and once more when the reader closes.

use std::time::{Duration, Instant};

use eframe::egui;
use loreforge_core::library::calibre::ReadingPosition;
use loreforge_core::library::ids::BookId;
use loreforge_formats::toc::Anchor;

use super::Reader;
use super::worker::{Reply, Request};

/// How long the view must stay put before where it is is saved.
const SAVE_DELAY: Duration = Duration::from_secs(1);
/// Longest the reader waits, as it closes, for the worker to say where it is.
const FINISH_WAIT: Duration = Duration::from_millis(500);

/// Why the worker was asked where a view is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Purpose {
    /// To make a bookmark there.
    Bookmark,
    /// To save it as where reading stopped, this far through the book.
    Progress(f32),
}

/// What the reader knows of its progress through the book.
#[derive(Debug, Default)]
pub(super) struct Progress {
    /// Where each section starts, as a share of the book: the sum of the weights of the
    /// sections before it, then the whole book's weight last.
    starts: Vec<u64>,
    /// The view (section, scroll offset) last saved or being saved.
    saved: Option<(usize, u32)>,
    /// The view shown, and since when, while it waits to be saved.
    settling: Option<((usize, u32), Instant)>,
    /// How far through the book the view last saved is.
    saved_fraction: Option<f32>,
}

impl Progress {
    /// Progress through a book whose sections weigh `weights` (see [`Reply::Opened`]).
    pub(super) fn new(weights: &[u64]) -> Self {
        let mut starts = Vec::with_capacity(weights.len() + 1);
        starts.push(0);
        let mut total: u64 = 0;
        for weight in weights {
            // A section of no size still counts a little, so every section moves the reader on.
            total = total.saturating_add((*weight).max(1));
            starts.push(total);
        }
        Self {
            starts,
            ..Self::default()
        }
    }

    /// How far through the book a view of `section` is, scrolled `scroll` device pixels down a
    /// section `height` pixels tall in a window `window_height` tall: from 0 at the start to 1
    /// at the end, measured at the window's top (and 1 once the last section's end is shown).
    fn fraction(
        &self,
        section: usize,
        scroll: u32,
        height: u32,
        window_height: u32,
    ) -> Option<f32> {
        let (&start, &end) = (self.starts.get(section)?, self.starts.get(section + 1)?);
        let total = *self.starts.last()?;
        let bottom = height.saturating_sub(window_height);
        if section + 2 == self.starts.len() && scroll >= bottom {
            return Some(1.0);
        }
        let within = f64::from(scroll) / f64::from(height.max(1));
        // Weights are byte counts, far below f64's exact range.
        #[expect(clippy::cast_precision_loss, reason = "see above")]
        let fraction = (start as f64 + (end - start) as f64 * within) / total.max(1) as f64;
        #[expect(clippy::cast_possible_truncation, reason = "a fraction from 0 to 1")]
        Some(fraction.clamp(0.0, 1.0) as f32)
    }
}

impl Reader {
    /// How far through the book the view shown is, from 0 to 1, once the book is open.
    pub(super) fn fraction_read(&self) -> Option<f32> {
        let shown = self.shown().filter(|shown| shown.section == self.section)?;
        self.progress.fraction(
            shown.section,
            shown.scroll,
            shown.height,
            shown.window.height,
        )
    }

    /// The view shown, as (section, scroll offset), when it is the section wanted.
    fn view_shown(&self) -> Option<(usize, u32)> {
        let shown = self.shown().filter(|shown| shown.section == self.section)?;
        Some((shown.section, shown.scroll))
    }

    /// Ask the worker where the view `(section, scroll)` is, for `purpose`.
    pub(super) fn locate(&mut self, purpose: Purpose, (section, scroll): (usize, u32)) {
        // As for views, a failed send means the worker is gone and nothing more happens.
        if self
            .requests
            .send(Request::Locate { section, scroll })
            .is_ok()
        {
            self.locating.push_back(purpose);
        }
    }

    /// Save where the reader is once the view has stayed put for [`SAVE_DELAY`], waking the
    /// window when the delay is up.
    pub(super) fn keep_progress(&mut self, ctx: &egui::Context) {
        if self.annotations.is_none() {
            return;
        }
        let (Some(here), Some(fraction)) = (self.view_shown(), self.fraction_read()) else {
            return;
        };
        if self.progress.saved == Some(here) {
            return;
        }
        match self.progress.settling {
            Some((view, since)) if view == here => {
                let waited = since.elapsed();
                if waited >= SAVE_DELAY {
                    self.progress.saved = Some(here);
                    self.progress.settling = None;
                    self.locate(Purpose::Progress(fraction), here);
                } else {
                    ctx.request_repaint_after(SAVE_DELAY.saturating_sub(waited));
                }
            }
            _ => {
                self.progress.settling = Some((here, Instant::now()));
                ctx.request_repaint_after(SAVE_DELAY);
            }
        }
    }

    /// Act on the worker saying where the oldest view asked about is: at `anchor` in
    /// `section`, by the text `excerpt`.
    pub(super) fn located(&mut self, section: usize, anchor: &Anchor, excerpt: &str) {
        match self.locating.pop_front() {
            Some(Purpose::Bookmark) => self.add_bookmark(section, anchor, excerpt),
            Some(Purpose::Progress(fraction)) => self.save_position(section, anchor, fraction),
            None => {}
        }
    }

    /// Save that reading stopped at `anchor` in `section`, `fraction` of the way through.
    pub(super) fn save_position(&mut self, section: usize, anchor: &Anchor, fraction: f32) {
        let position = ReadingPosition {
            section,
            anchor: anchor.encode(),
            progress: fraction,
        };
        if self
            .store(|annotations| annotations.save_reading_position(&position))
            .is_some()
        {
            self.progress.saved_fraction = Some(fraction);
        }
    }

    /// Save where the reader is, as it closes, waiting at most [`FINISH_WAIT`] for the worker.
    ///
    /// # Returns
    ///
    /// The book and how far through it reading got, if that was saved while the reader was
    /// open; `None` if nothing was saved (the book was not moved through, or there is nowhere
    /// to keep it).
    pub fn finish(&mut self) -> Option<(BookId, f32)> {
        let book = self.annotations.as_ref()?.book();
        if let (Some(here), Some(fraction)) = (self.view_shown(), self.fraction_read())
            && self.progress.saved != Some(here)
        {
            self.progress.saved = Some(here);
            self.locate(Purpose::Progress(fraction), here);
        }
        let deadline = Instant::now() + FINISH_WAIT;
        while self
            .locating
            .iter()
            .any(|purpose| matches!(purpose, Purpose::Progress(_)))
        {
            let left = deadline.saturating_duration_since(Instant::now());
            // Other replies (pictures, searches) are no longer wanted.
            match self.replies.recv_timeout(left) {
                Ok(Reply::Located {
                    section,
                    anchor,
                    excerpt,
                }) => self.located(section, &anchor, &excerpt),
                Ok(_) => {}
                Err(_) => break,
            }
        }
        Some((book, self.progress.saved_fraction?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_is_weighted_by_section_and_ends_at_one() {
        let progress = Progress::new(&[100, 300, 0]);

        assert_eq!(progress.fraction(0, 0, 1000, 500), Some(0.0));
        // Halfway down the second section: 100 + 150 of 401.
        let middle = progress.fraction(1, 500, 1000, 500).expect("a fraction");
        assert!((middle - 250.0 / 401.0).abs() < 1e-6, "{middle}");
        assert_eq!(
            progress.fraction(2, 0, 500, 500),
            Some(1.0),
            "the end is shown"
        );
        assert_eq!(progress.fraction(3, 0, 500, 500), None);
    }
}
