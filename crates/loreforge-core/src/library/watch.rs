//! Watching a folder for new books to add automatically, like Calibre's "Automatic adding".
//!
//! [`FolderWatcher`] reports book files that appear in a folder (not its subfolders) once they
//! have finished being written: a file counts as finished when its size and modification time
//! have not changed for a settling period. Files already in the folder when watching starts are
//! reported too. What to do with the files is up to the caller, typically
//! `CalibreLibrary::auto_add`.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use thiserror::Error;

use crate::library::import::is_book_file;

/// How long a file must stay unchanged before it is reported, unless told otherwise.
pub const DEFAULT_SETTLE: Duration = Duration::from_secs(2);

/// Why watching could not start.
#[derive(Debug, Error)]
pub enum WatchError {
    /// The operating system's change notifications could not be set up for the folder.
    #[error("cannot watch the folder")]
    Notify(#[from] notify::Error),
    /// The folder could not be listed.
    #[error("cannot list the folder")]
    Io(#[from] io::Error),
}

/// Watches one folder and reports finished book files in batches.
///
/// Watching stops when the value is dropped.
///
/// # Examples
///
/// ```no_run
/// use loreforge_core::library::watch::{DEFAULT_SETTLE, FolderWatcher};
///
/// let watcher = FolderWatcher::start("C:/Books/Inbox".as_ref(), DEFAULT_SETTLE)?;
/// // In a GUI, poll once per frame instead of blocking.
/// for batch in watcher.batches().try_iter() {
///     println!("ready to add: {batch:?}");
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct FolderWatcher {
    /// Kept alive while watching; dropping it ends the operating system's notifications.
    _watcher: RecommendedWatcher,
    batches: Receiver<Vec<PathBuf>>,
    /// Sends [`Message::Stop`] to the settling thread when dropped.
    stop: Sender<Message>,
    /// `Option` so `Drop` can take the handle out and join the thread.
    thread: Option<JoinHandle<()>>,
}

/// What the settling thread receives.
enum Message {
    /// A change notification for the folder.
    Change(notify::Result<notify::Event>),
    /// The watcher was dropped.
    Stop,
}

impl FolderWatcher {
    /// Start watching `folder`.
    ///
    /// # Arguments
    ///
    /// * `folder` - The folder to watch; its subfolders are ignored.
    /// * `settle` - How long a file must stay unchanged to count as finished, e.g.
    ///   [`DEFAULT_SETTLE`].
    ///
    /// # Errors
    ///
    /// Returns [`WatchError::Io`] if the folder cannot be listed and [`WatchError::Notify`] if
    /// change notifications cannot be set up (for example because the folder does not exist).
    pub fn start(folder: &Path, settle: Duration) -> Result<Self, WatchError> {
        let (messages, inbox) = mpsc::channel();
        let notifications = messages.clone();
        // `move` gives the closure its own copy of the sender; notify calls it from its thread.
        let mut watcher = notify::recommended_watcher(move |event| {
            // A send fails only once the settling thread has stopped, when nothing is listening.
            let _ = notifications.send(Message::Change(event));
        })?;
        watcher.watch(folder, RecursiveMode::NonRecursive)?;

        // Files present before watching started are treated as just changed.
        let mut settler = Settler::new(settle);
        let now = Instant::now();
        for entry in std::fs::read_dir(folder)? {
            let entry = entry?;
            if entry.file_type()?.is_file() {
                settler.note(entry.path(), now, stamp(&entry.path()));
            }
        }

        let (ready, batches) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("loreforge-watch".to_owned())
            .spawn(move || settle_loop(&inbox, &ready, settler))?;
        Ok(Self {
            _watcher: watcher,
            batches,
            stop: messages,
            thread: Some(thread),
        })
    }

    /// The batches of finished book files, oldest first. Each batch holds the files that
    /// settled at the same moment, so a book's formats copied together usually arrive together.
    #[must_use]
    pub const fn batches(&self) -> &Receiver<Vec<PathBuf>> {
        &self.batches
    }
}

impl Drop for FolderWatcher {
    fn drop(&mut self) {
        let _ = self.stop.send(Message::Stop);
        if let Some(thread) = self.thread.take() {
            // A panic in the thread has already been reported; there is nothing left to do.
            let _ = thread.join();
        }
    }
}

/// Feed change notifications into `settler` and send out settled book files until stopped.
fn settle_loop(inbox: &Receiver<Message>, ready: &Sender<Vec<PathBuf>>, mut settler: Settler) {
    loop {
        let message = match settler.next_due() {
            Some(due) => inbox.recv_timeout(due.saturating_duration_since(Instant::now())),
            None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match message {
            Ok(Message::Change(Ok(event))) => {
                if matches!(event.kind, EventKind::Create(_) | EventKind::Modify(_)) {
                    let now = Instant::now();
                    for path in event.paths {
                        let stamp = stamp(&path);
                        settler.note(path, now, stamp);
                    }
                }
            }
            Ok(Message::Change(Err(error))) => {
                tracing::warn!(%error, "folder watch notification failed");
            }
            Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {
                let batch: Vec<PathBuf> = settler
                    .settled(Instant::now(), stamp)
                    .into_iter()
                    .filter(|path| is_book_file(path))
                    .collect();
                if !batch.is_empty() && ready.send(batch).is_err() {
                    return;
                }
            }
        }
    }
}

/// A file's size and modification time; `None` if it is gone or is not a file.
type Stamp = Option<(u64, SystemTime)>;

/// The current [`Stamp`] of `path`.
fn stamp(path: &Path) -> Stamp {
    let metadata = std::fs::metadata(path)
        .ok()
        .filter(std::fs::Metadata::is_file)?;
    Some((metadata.len(), metadata.modified().ok()?))
}

/// Decides when changed files have finished being written. Kept free of threads and the real
/// clock so it can be tested directly.
#[derive(Debug)]
struct Settler {
    settle: Duration,
    /// Files waiting to settle: when they last changed and how they looked then.
    pending: HashMap<PathBuf, (Instant, Stamp)>,
}

impl Settler {
    fn new(settle: Duration) -> Self {
        Self {
            settle,
            pending: HashMap::new(),
        }
    }

    /// Record that `path` changed at `now`, looking like `stamp`.
    fn note(&mut self, path: PathBuf, now: Instant, stamp: Stamp) {
        self.pending.insert(path, (now, stamp));
    }

    /// When the next pending file is due for a check.
    fn next_due(&self) -> Option<Instant> {
        self.pending
            .values()
            .map(|(changed, _)| *changed + self.settle)
            .min()
    }

    /// The files that are due and still look as they did when last noted, in path order.
    /// Due files that changed unnoticed wait another settling period; vanished files are
    /// dropped.
    fn settled(&mut self, now: Instant, stamp_of: impl Fn(&Path) -> Stamp) -> Vec<PathBuf> {
        let mut settled = Vec::new();
        let settle = self.settle;
        self.pending.retain(|path, (changed, stamp)| {
            if now < *changed + settle {
                return true;
            }
            let current = stamp_of(path);
            if current.is_none() {
                return false;
            }
            if current == *stamp {
                settled.push(path.clone());
                return false;
            }
            *changed = now;
            *stamp = current;
            true
        });
        settled.sort();
        settled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SETTLE: Duration = Duration::from_secs(2);

    /// A stamp for a file of `size` bytes, modified `size` seconds after the epoch.
    fn look(size: u64) -> (u64, SystemTime) {
        (size, SystemTime::UNIX_EPOCH + Duration::from_secs(size))
    }

    #[test]
    fn file_settles_after_staying_unchanged() {
        let start = Instant::now();
        let mut settler = Settler::new(SETTLE);
        settler.note("in/a.epub".into(), start, Some(look(5)));

        let early = settler.settled(start + Duration::from_secs(1), |_| Some(look(5)));
        let due = settler.next_due();
        let late = settler.settled(start + SETTLE, |_| Some(look(5)));

        assert_eq!(early.len(), 0);
        assert_eq!(due, Some(start + SETTLE));
        assert_eq!(late, [PathBuf::from("in/a.epub")]);
        assert_eq!(settler.next_due(), None);
    }

    #[test]
    fn file_still_growing_waits_another_period() {
        let start = Instant::now();
        let mut settler = Settler::new(SETTLE);
        settler.note("in/a.epub".into(), start, Some(look(5)));

        // Grew from 5 to 9 bytes without a notification, then stayed at 9.
        let first = settler.settled(start + SETTLE, |_| Some(look(9)));
        let second = settler.settled(start + SETTLE * 2, |_| Some(look(9)));

        assert_eq!(first.len(), 0);
        assert_eq!(second.len(), 1);
    }

    #[test]
    fn new_change_restarts_the_wait_and_vanished_files_are_dropped() {
        let start = Instant::now();
        let mut settler = Settler::new(SETTLE);
        settler.note("in/a.epub".into(), start, Some(look(5)));
        settler.note("in/b.epub".into(), start, Some(look(5)));
        settler.note(
            "in/a.epub".into(),
            start + Duration::from_secs(1),
            Some(look(6)),
        );

        let settled = settler.settled(start + SETTLE, |path| {
            (path == Path::new("in/a.epub")).then(|| look(6))
        });

        assert_eq!(settled.len(), 0, "a changed recently, b vanished");
        assert_eq!(
            settler.next_due(),
            Some(start + Duration::from_secs(1) + SETTLE)
        );
    }

    #[test]
    fn watcher_reports_existing_and_new_book_files() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        std::fs::write(folder.path().join("Old - Writer.epub"), b"old")?;
        std::fs::write(folder.path().join("notes.tmp"), b"skip")?;
        let watcher = FolderWatcher::start(folder.path(), Duration::from_millis(200))?;

        let first = watcher.batches().recv_timeout(Duration::from_secs(10))?;
        std::fs::write(folder.path().join("New - Writer.pdf"), b"new")?;
        let second = watcher.batches().recv_timeout(Duration::from_secs(10))?;

        assert_eq!(first, [folder.path().join("Old - Writer.epub")]);
        assert_eq!(second, [folder.path().join("New - Writer.pdf")]);
        Ok(())
    }
}
