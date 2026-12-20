//! Reading a book aloud: the sentences from where the reader is are spoken one at a time with
//! the system's voice, the one being spoken is outlined on the page and kept in view, and
//! reading carries on into the next chapter.

use std::collections::VecDeque;
use std::time::Duration;

use eframe::egui;
use loreforge_formats::render::Sentence;

use super::worker::{Outline, Range, Request, Scroll};
use super::{Layout, Reader};

/// How often the window checks whether the voice has finished a sentence.
const POLL: Duration = Duration::from_millis(100);

/// Something that speaks text: the system's voice, or a stand-in in tests. (`Debug` is a
/// "supertrait": every voice must also be printable, so the reader holding one is too.)
pub(super) trait Voice: std::fmt::Debug {
    /// Start speaking `text`, cutting off anything still being spoken.
    ///
    /// # Errors
    ///
    /// Why the voice could not speak, in words.
    fn speak(&mut self, text: &str) -> Result<(), String>;

    /// Whether the voice is still speaking.
    fn is_speaking(&self) -> bool;

    /// Stop speaking.
    fn stop(&mut self);
}

/// The system's voice: Windows' speech synthesis, or Speech Dispatcher on Linux.
pub(super) struct SystemVoice(tts::Tts);

// Written by hand, as the voice's connection does not describe itself.
impl std::fmt::Debug for SystemVoice {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SystemVoice")
            .finish_non_exhaustive()
    }
}

impl SystemVoice {
    /// Connect to the system's voice.
    ///
    /// # Errors
    ///
    /// Why there is no voice, in words: on Linux, usually that Speech Dispatcher is not
    /// installed or not running.
    pub(super) fn new() -> Result<Self, String> {
        tts::Tts::default()
            .map(Self)
            .map_err(|error| format!("No voice is available: {error}"))
    }
}

impl Voice for SystemVoice {
    fn speak(&mut self, text: &str) -> Result<(), String> {
        self.0
            .speak(text, true)
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    fn is_speaking(&self) -> bool {
        // A voice that cannot say whether it is speaking is taken to have finished.
        self.0.is_speaking().unwrap_or(false)
    }

    fn stop(&mut self) {
        // Stopping a voice that has already stopped, or cannot be stopped, changes nothing.
        let _ = self.0.stop();
    }
}

/// A book being read aloud.
#[derive(Debug)]
pub(super) struct Speech {
    /// The section being read.
    section: usize,
    /// Where in it reading starts, in device pixels from its top.
    from: u32,
    /// Its sentences still to be spoken, once the worker has sent them.
    sentences: Option<VecDeque<Sentence>>,
    /// Whether the sentences have been asked for and not yet sent.
    asked: bool,
    /// The sentence being spoken.
    spoken: Option<Sentence>,
    /// Whether the view should move to the sentence being spoken, once it is outlined.
    follow: bool,
}

/// What to do next while reading aloud.
enum Step {
    /// Wait: the voice is speaking, or the sentences have not arrived.
    Wait,
    /// Ask the worker for the section's sentences.
    Ask { section: usize, scroll: u32 },
    /// Speak this sentence.
    Speak(Sentence),
    /// The section is read: go on to the next.
    NextSection,
}

impl Reader {
    /// Whether the book is being read aloud.
    pub(super) fn reading_aloud(&self) -> bool {
        self.speech.is_some()
    }

    /// Start reading aloud from the top of the view, or stop if reading already.
    pub(super) fn toggle_reading_aloud(&mut self) {
        if self.speech.is_some() {
            self.stop_reading_aloud();
            return;
        }
        if self.voice.is_none() {
            match SystemVoice::new() {
                Ok(voice) => self.voice = Some(Box::new(voice)),
                Err(error) => {
                    self.speech_error = Some(error);
                    return;
                }
            }
        }
        self.speech_error = None;
        let from = self
            .shown()
            .filter(|shown| shown.section == self.section)
            .map_or(0, |shown| shown.scroll);
        self.speech = Some(Speech {
            section: self.section,
            from,
            sentences: None,
            asked: false,
            spoken: None,
            follow: false,
        });
    }

    /// Stop reading aloud, and take the outline off the sentence that was being read.
    pub(super) fn stop_reading_aloud(&mut self) {
        if let Some(voice) = &mut self.voice {
            voice.stop();
        }
        if self
            .speech
            .take()
            .is_some_and(|speech| speech.spoken.is_some())
        {
            self.send_highlights();
        }
    }

    /// The sentence being spoken, as a range for the worker to outline.
    pub(super) fn spoken_range(&self) -> Option<Range> {
        let speech = self.speech.as_ref()?;
        let sentence = speech.spoken.as_ref()?;
        Some(Range {
            id: Outline::Spoken,
            section: speech.section,
            start: sentence.start.clone(),
            end: sentence.end.clone(),
        })
    }

    /// Keep reading aloud: once the voice has finished a sentence, speak the next, asking the
    /// worker for a section's sentences once it is drawn, and turning to the next section at
    /// the end of one. The window is woken every [`POLL`] while reading.
    pub(super) fn keep_reading_aloud(&mut self, ctx: &egui::Context) {
        let step = self.next_step();
        if self.speech.is_some() {
            ctx.request_repaint_after(POLL);
        }
        match step {
            Step::Wait => {}
            Step::Ask { section, scroll } => {
                // As for views, a failed send means the worker is gone and nothing more happens.
                if self
                    .requests
                    .send(Request::Sentences { section, scroll })
                    .is_ok()
                    && let Some(speech) = &mut self.speech
                {
                    speech.asked = true;
                }
            }
            Step::Speak(sentence) => {
                let spoken = self
                    .voice
                    .as_mut()
                    .map_or(Ok(()), |voice| voice.speak(&sentence.text));
                if let Err(error) = spoken {
                    self.speech_error = Some(error);
                    self.stop_reading_aloud();
                    return;
                }
                if let Some(speech) = &mut self.speech {
                    speech.spoken = Some(sentence);
                    speech.follow = true;
                }
                self.send_highlights();
            }
            Step::NextSection => {
                let next = self.speech.as_ref().map_or(0, |speech| speech.section + 1);
                if next >= self.sections.map_or(0, |(sections, _)| sections) {
                    self.stop_reading_aloud();
                    return;
                }
                self.speech = Some(Speech {
                    section: next,
                    from: 0,
                    sentences: None,
                    asked: false,
                    spoken: None,
                    follow: false,
                });
                self.go_to_section(next, Scroll::Offset(0));
                self.send_highlights();
            }
        }
    }

    /// What reading aloud does next.
    fn next_step(&mut self) -> Step {
        let shown = self.shown().map(|shown| shown.section);
        let speaking = self.voice.as_ref().is_some_and(|voice| voice.is_speaking());
        let Some(speech) = &mut self.speech else {
            return Step::Wait;
        };
        if speaking {
            return Step::Wait;
        }
        match &mut speech.sentences {
            // A section's sentences come from its laid-out page, so they are asked for once it
            // is drawn.
            None if !speech.asked && shown == Some(speech.section) => Step::Ask {
                section: speech.section,
                scroll: speech.from,
            },
            None => Step::Wait,
            Some(sentences) => sentences.pop_front().map_or(Step::NextSection, Step::Speak),
        }
    }

    /// Take the sentences of `section` the worker sent; `None` means it was no longer the
    /// section drawn last, so they are asked for again.
    pub(super) fn take_sentences(&mut self, section: usize, sentences: Option<Vec<Sentence>>) {
        let Some(speech) = self
            .speech
            .as_mut()
            .filter(|speech| speech.section == section)
        else {
            return;
        };
        speech.asked = false;
        speech.sentences = sentences.map(VecDeque::from);
    }

    /// Once the sentence being spoken is outlined on the page, bring it into view if it is not.
    pub(super) fn follow_spoken(&mut self) {
        let (Some(speech), Some(page)) = (&mut self.speech, &self.page) else {
            return;
        };
        if !speech.follow || page.shown.section != speech.section {
            return;
        }
        let mut rects = page
            .marks
            .iter()
            .filter(|(id, _)| *id == Outline::Spoken)
            .map(|(_, rect)| rect);
        let Some(first) = rects.next() else {
            return;
        };
        speech.follow = false;
        let last = rects.next_back().unwrap_or(first);
        let height = page.shown.window.height;
        let top = page.shown.scroll;
        // Device pixel positions are small and non-negative.
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "see above"
        )]
        let (start, end) = (
            first.top.max(0.0) as u32,
            (last.top + last.height).max(0.0) as u32,
        );
        if start < top || end > top + height {
            // The sentence goes a quarter of the way down the window.
            self.scroll = Scroll::Offset(start.saturating_sub(height / 4));
        }
    }

    /// Whether the book can be read aloud: its text flows (fixed pages are pictures).
    pub(super) fn can_read_aloud(&self) -> bool {
        self.layout() == Some(Layout::Flowing)
    }
}
