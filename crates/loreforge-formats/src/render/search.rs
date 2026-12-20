//! Finding text in a book's pages.
//!
//! A page's text is that of its body's text nodes in document order, with runs of white space
//! (and the breaks between blocks) read as single spaces. Matching ignores case. The same text
//! serves both to list matches and, once a page is laid out, to find where one is shown, so the
//! two always agree.

use blitz_dom::{BaseDocument, NodeId};

/// Elements whose text is not shown in the page.
const HIDDEN: [&str; 5] = ["head", "script", "style", "template", "noscript"];
/// Elements that start a new line: a break between their text and their neighbours' reads as a
/// space, even with no white space between them in the file.
const BLOCKS: [&str; 22] = [
    "address",
    "article",
    "aside",
    "blockquote",
    "br",
    "dd",
    "div",
    "dt",
    "figcaption",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "li",
    "p",
    "pre",
    "section",
    "td",
    "tr",
];
/// Characters of context shown on each side of a match.
const CONTEXT: usize = 40;
/// Characters that end a sentence when white space or the end of the block follows them.
const SENTENCE_ENDS: [char; 5] = ['.', '!', '?', '\u{2026}', '\u{203c}'];
/// Characters that may follow a sentence's end and belong to it: closing quotes and brackets.
const CLOSERS: [char; 8] = [
    '"', '\'', ')', ']', '\u{201d}', '\u{2019}', '\u{bb}', '\u{300d}',
];
/// Most characters in a sentence; a longer run without an end is cut at a space.
const LONGEST_SENTENCE: usize = 500;

/// A match of a search in a book.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    /// The section (a page of the spine) it is in.
    pub section: usize,
    /// Which match in the section it is, counting from 0.
    pub occurrence: usize,
    /// The match with some text either side, `...` marking where the context was cut.
    pub snippet: String,
}

/// The text of a page, as searched.
pub(super) struct PageText {
    /// The text, white space collapsed.
    chars: Vec<char>,
    /// The same text with each character in lower case, for matching.
    folded: Vec<char>,
    /// Where each text node's characters start in `chars`, and the node.
    starts: Vec<(usize, NodeId)>,
    /// Where blocks start and end in `chars`, in order: a sentence never runs across one.
    breaks: Vec<usize>,
}

impl PageText {
    /// The text of `document`'s body.
    pub(super) fn of(document: &BaseDocument) -> Self {
        let mut text = Self {
            chars: Vec::new(),
            folded: Vec::new(),
            starts: Vec::new(),
            breaks: Vec::new(),
        };
        // Depth first, in document order: children are pushed in reverse so the first is taken
        // first. `None` marks the end of a block, where a break reads as a space.
        let mut stack = vec![Some(document.root_element().id)];
        while let Some(entry) = stack.pop() {
            let Some(id) = entry else {
                text.push_break();
                continue;
            };
            let Some(node) = document.get_node(id) else {
                continue;
            };
            if let Some(data) = node.text_data() {
                text.push_text(id, &data.content);
                continue;
            }
            let Some(element) = node.element_data() else {
                continue;
            };
            let name: &str = &element.name.local;
            if HIDDEN.contains(&name) {
                continue;
            }
            if BLOCKS.contains(&name) {
                text.push_break();
                stack.push(None);
            }
            stack.extend(node.children.iter().rev().map(|&child| Some(child)));
        }
        text
    }

    /// Add the text node `id`'s `content`, collapsing white space.
    fn push_text(&mut self, id: NodeId, content: &str) {
        let start = self.chars.len();
        for character in content.chars() {
            if character.is_whitespace() {
                self.push_space();
            } else {
                self.chars.push(character);
                self.folded.push(fold_char(character));
            }
        }
        if self.chars.len() > start {
            self.starts.push((start, id));
        }
    }

    /// Add a space, unless the text is empty or already ends with one.
    fn push_space(&mut self) {
        if self.chars.last().is_some_and(|&last| last != ' ') {
            self.chars.push(' ');
            self.folded.push(' ');
        }
    }

    /// Add a space where a block starts or ends, and note the break.
    fn push_break(&mut self) {
        self.push_space();
        if self.breaks.last() != Some(&self.chars.len()) {
            self.breaks.push(self.chars.len());
        }
    }

    /// The text's sentences, as ranges of `chars` with no space at either end, in order.
    ///
    /// A sentence ends at a full stop, question or exclamation mark or ellipsis followed by
    /// white space (closing quotes and brackets after it belong to it), at the end of a block
    /// (so a heading is a sentence of its own), or, past [`LONGEST_SENTENCE`] characters, at a
    /// space.
    pub(super) fn sentences(&self) -> Vec<std::ops::Range<usize>> {
        let mut sentences = Vec::new();
        let mut block_start = 0;
        for block_end in self.breaks.iter().copied().chain([self.chars.len()]) {
            self.split_block(block_start..block_end, &mut sentences);
            block_start = block_end;
        }
        sentences
    }

    /// Add the sentences of the characters `block`, which no block break divides, to
    /// `sentences`.
    fn split_block(
        &self,
        block: std::ops::Range<usize>,
        sentences: &mut Vec<std::ops::Range<usize>>,
    ) {
        let chars = &self.chars[..block.end];
        let mut start = block.start;
        let mut index = block.start;
        // `push` adds the sentence from `start` to `end`, trimmed, if it holds anything.
        let mut push = |from: usize, to: usize| {
            let from = (from..to).find(|&at| chars[at] != ' ').unwrap_or(to);
            let to = (from..to)
                .rev()
                .find(|&at| chars[at] != ' ')
                .map_or(from, |at| at + 1);
            if from < to {
                sentences.push(from..to);
            }
        };
        while index < chars.len() {
            if SENTENCE_ENDS.contains(&chars[index]) {
                let mut end = index + 1;
                while end < chars.len() && (CLOSERS.contains(&chars[end]) || chars[end] == '.') {
                    end += 1;
                }
                if end == chars.len() || chars[end] == ' ' {
                    push(start, end);
                    start = end;
                }
                index = end;
            } else {
                if chars[index] == ' ' && index - start >= LONGEST_SENTENCE {
                    push(start, index);
                    start = index;
                }
                index += 1;
            }
        }
        push(start, chars.len());
    }

    /// The characters from `range`, as a string.
    pub(super) fn text(&self, range: std::ops::Range<usize>) -> String {
        self.chars[range].iter().collect()
    }

    /// The text node holding the character just before `index` (which is not white space),
    /// and the byte offset just after that character in the node's text: where text ending at
    /// `index` ends.
    pub(super) fn point_after(
        &self,
        document: &BaseDocument,
        index: usize,
    ) -> Option<(NodeId, usize)> {
        let last = index.checked_sub(1)?;
        let (node, byte) = self.point_at(document, last)?;
        Some((node, byte + self.chars[last].len_utf8()))
    }

    /// Where each match of `query` (already folded, see [`fold`]) starts, in order, not
    /// overlapping.
    pub(super) fn matches(&self, query: &[char]) -> Vec<usize> {
        let mut found = Vec::new();
        if query.is_empty() {
            return found;
        }
        let mut index = 0;
        while index + query.len() <= self.folded.len() {
            if self.folded[index..index + query.len()] == *query {
                found.push(index);
                index += query.len();
            } else {
                index += 1;
            }
        }
        found
    }

    /// The text node holding the character at `index`, which is not white space, and the byte
    /// offset of that character in the node's text.
    pub(super) fn point_at(
        &self,
        document: &BaseDocument,
        index: usize,
    ) -> Option<(NodeId, usize)> {
        // The last node starting at or before `index`.
        let position = self.starts.partition_point(|&(start, _)| start <= index);
        let (start, node) = self.starts[position.checked_sub(1)?];
        // Collapsing only changes white space, so the character is the node's text's character
        // with as many other characters before it.
        let before = self.chars[start..index]
            .iter()
            .filter(|character| **character != ' ')
            .count();
        let content = &document.get_node(node)?.text_data()?.content;
        content
            .char_indices()
            .filter(|(_, character)| !character.is_whitespace())
            .nth(before)
            .map(|(byte, _)| (node, byte))
    }

    /// The match of `length` characters at `start`, with [`CONTEXT`] characters either side.
    fn snippet(&self, start: usize, length: usize) -> String {
        let from = start.saturating_sub(CONTEXT);
        let to = (start + length + CONTEXT).min(self.chars.len());
        let mut snippet = String::with_capacity(to - from + 6);
        if from > 0 {
            snippet.push_str("...");
        }
        snippet.extend(self.chars[from..to].iter());
        if to < self.chars.len() {
            snippet.push_str("...");
        }
        snippet.trim().to_owned()
    }

    /// The matches of `query` (already folded) in this text, as hits in `section`.
    pub(super) fn hits(&self, query: &[char], section: usize) -> Vec<SearchHit> {
        self.matches(query)
            .into_iter()
            .enumerate()
            .map(|(occurrence, start)| SearchHit {
                section,
                occurrence,
                snippet: self.snippet(start, query.len()),
            })
            .collect()
    }
}

/// `query` as matched: white space collapsed and trimmed, each character in lower case.
pub(super) fn fold(query: &str) -> Vec<char> {
    let mut folded: Vec<char> = Vec::with_capacity(query.len());
    for word in query.split_whitespace() {
        if !folded.is_empty() {
            folded.push(' ');
        }
        folded.extend(word.chars().map(fold_char));
    }
    folded
}

/// `character` in lower case, as one character (the first, for the few that lower to several,
/// so positions in the folded text match the original's).
fn fold_char(character: char) -> char {
    character.to_lowercase().next().unwrap_or(character)
}

#[cfg(test)]
mod tests {
    use blitz_dom::DocumentConfig;
    use blitz_html::HtmlDocument;

    use super::*;

    /// The text of the HTML `page`.
    fn text_of(page: &str) -> PageText {
        PageText::of(&HtmlDocument::from_html(page, DocumentConfig::default()).into_inner())
    }

    #[test]
    fn body_text_is_read_with_white_space_collapsed() {
        let text = text_of(
            "<html><head><title>Hidden</title><style>p{}</style></head><body>\
             <p>One\n   <i>two</i></p><p>Three</p><script>hidden()</script></body></html>",
        );

        assert_eq!(
            text.chars.iter().collect::<String>().trim(),
            "One two Three"
        );
    }

    #[test]
    fn matches_ignore_case_and_span_elements() {
        let text = text_of("<p>The <b>Spice</b> must flow. The spice!</p>");

        assert_eq!(text.matches(&fold("the SPICE")).len(), 2);
        assert_eq!(text.matches(&fold("  spice   must ")).len(), 1);
        assert_eq!(text.matches(&fold("")), Vec::<usize>::new());
        assert_eq!(text.matches(&fold("sand")), Vec::<usize>::new());
    }

    #[test]
    fn hits_carry_their_context() {
        let long = "word ".repeat(20);
        let text = text_of(&format!("<p>{long}needle {long}</p><p>needle</p>"));

        let hits = text.hits(&fold("Needle"), 3);

        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].section, 3);
        assert_eq!(hits[1].occurrence, 1);
        assert!(hits[0].snippet.starts_with("...") && hits[0].snippet.ends_with("..."));
        assert!(hits[0].snippet.contains("word needle word"));
        assert!(hits[1].snippet.starts_with("...") && hits[1].snippet.ends_with("needle"));
    }

    #[test]
    fn a_match_is_found_in_its_text_node() {
        let document = HtmlDocument::from_html(
            "<p>first</p><p>second <em>a \n  target</em></p>",
            DocumentConfig::default(),
        )
        .into_inner();
        let text = PageText::of(&document);

        let start = text.matches(&fold("target"))[0];
        let (node, offset) = text.point_at(&document, start).expect("a node");

        let content = document
            .get_node(node)
            .and_then(|node| node.text_data())
            .map(|data| data.content.as_str());
        // The collapsed white space before the match still counts in the node's own text.
        assert_eq!(content, Some("a \n  target"));
        assert_eq!(offset, 5);
        assert!(text.point_at(&document, 0).is_some());
    }
}
