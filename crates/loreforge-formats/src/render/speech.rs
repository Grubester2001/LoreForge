//! A page's text as sentences to read aloud, each with the places in the text where it starts
//! and ends, so the reader can outline the sentence being read and keep it in view.

use std::cmp::Ordering;

use super::LaidOutPage;
use super::marks::compare_places;
use super::position::path_of;
use super::search::PageText;

/// A sentence of a page's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sentence {
    /// The sentence, white space collapsed.
    pub text: String,
    /// Where it starts, as a place in the text (see [`super::Place`]).
    pub start: String,
    /// Where it ends: the place just after its last character.
    pub end: String,
}

impl LaidOutPage {
    /// The page's sentences, in reading order, from the one holding the place `from` (a path,
    /// as [`super::Place::path`]) on, or from the page's start.
    ///
    /// Only text that is shown is read: a hidden element's text is skipped. A sentence ends at
    /// a full stop, question or exclamation mark or ellipsis followed by
    /// white space, at the end of a block such as a paragraph or heading, or, after a long run
    /// without one, at a space.
    ///
    /// # Examples
    ///
    /// ```
    /// use loreforge_formats::render::{LaidOutPage, PageStyle, Window};
    ///
    /// let window = Window { width: 400, height: 300, scale: 1.0 };
    /// let page = b"<h1>One</h1><p>The spice must flow. \"Must it?\" he asked.</p>";
    /// let laid_out = LaidOutPage::new(page, "p.html", window, &PageStyle::default(), |_| Ok(None))?;
    /// let sentences: Vec<String> =
    ///     laid_out.sentences(None).into_iter().map(|sentence| sentence.text).collect();
    /// assert_eq!(sentences, ["One", "The spice must flow.", "\"Must it?\"", "he asked."]);
    /// # Ok::<(), loreforge_formats::FormatError>(())
    /// ```
    #[must_use]
    pub fn sentences(&self, from: Option<&str>) -> Vec<Sentence> {
        let document = &self.document;
        let text = PageText::of(document);
        text.sentences()
            .into_iter()
            .filter_map(|range| {
                let (start_node, start_byte) = text.point_at(document, range.start)?;
                // Text that is not shown (such as a hidden navigation list) is not read.
                self.inline_root_of(start_node)?;
                let (end_node, end_byte) = text.point_after(document, range.end)?;
                Some(Sentence {
                    start: path_of(document, start_node, start_byte)?,
                    end: path_of(document, end_node, end_byte)?,
                    text: text.text(range),
                })
            })
            // The sentence holding `from` is the first to end after it.
            .skip_while(|sentence| {
                from.is_some_and(|from| compare_places(&sentence.end, from) != Ordering::Greater)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::render::{PageStyle, Window};

    use super::*;

    /// The page `body` laid out in a small window.
    fn page(body: &str) -> LaidOutPage {
        let window = Window {
            width: 400,
            height: 300,
            scale: 1.0,
        };
        LaidOutPage::new(
            body.as_bytes(),
            "page.html",
            window,
            &PageStyle::default(),
            |_| Ok(None),
        )
        .expect("lay out")
    }

    /// The texts of `sentences`.
    fn texts(sentences: &[Sentence]) -> Vec<&str> {
        sentences
            .iter()
            .map(|sentence| sentence.text.as_str())
            .collect()
    }

    #[test]
    fn sentences_end_at_stops_and_blocks_and_keep_their_closing_quotes() {
        let laid_out = page(
            "<h2>Chapter One</h2><p>It was <em>late</em>. Was it? \u{201c}Yes!\u{201d} \
             Wait\u{2026} then 3.5 miles... on</p><p>Last line</p>",
        );

        let sentences = laid_out.sentences(None);

        assert_eq!(
            texts(&sentences),
            [
                "Chapter One",
                "It was late.",
                "Was it?",
                "\u{201c}Yes!\u{201d}",
                "Wait\u{2026}",
                "then 3.5 miles...",
                "on",
                "Last line"
            ]
        );
    }

    #[test]
    fn a_sentences_places_lead_back_to_its_text() {
        let mut laid_out = page("<p>First one. Second <b>bold</b> one.</p>");

        let sentences = laid_out.sentences(None);

        let second = sentences[1].clone();
        let outlined = laid_out.outline_range(&second.start, &second.end);
        assert!(!outlined.is_empty(), "the sentence is outlined");
        assert_eq!(second.start, "/4/2/1:11");
        assert_eq!(second.end, "/4/2/3:5");
    }

    #[test]
    fn reading_starts_at_the_sentence_holding_a_place() {
        let laid_out = page("<p>First one. Second one. Third one.</p>");

        // A place inside "Second one."
        let from = laid_out.sentences(Some("/4/2/1:14"));

        assert_eq!(texts(&from), ["Second one.", "Third one."]);
        assert_eq!(
            texts(&laid_out.sentences(Some("/4/2/1:23"))),
            ["Third one."],
            "the place just after a sentence is in the next"
        );
    }

    #[test]
    fn hidden_text_is_not_read() {
        let laid_out = page(
            "<nav hidden><p>Contents.</p></nav><p style=\"display: none\">Secret.</p>\
             <p>Shown.</p>",
        );

        assert_eq!(texts(&laid_out.sentences(None)), ["Shown."]);
    }

    #[test]
    fn a_long_run_without_a_stop_is_cut_at_a_space() {
        let words = "word ".repeat(300);
        let laid_out = page(&format!("<p>{words}</p>"));

        let sentences = laid_out.sentences(None);

        assert!(sentences.len() >= 3, "{}", sentences.len());
        assert!(sentences.iter().all(|sentence| sentence.text.len() <= 505));
        let rejoined: Vec<&str> = texts(&sentences);
        assert_eq!(rejoined.join(" "), words.trim_end());
    }
}
