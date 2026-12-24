//! Turning the paragraphs of a plain text book, or its Markdown, into blocks of XHTML.
//!
//! Heuristic formatting follows what Calibre's TXT input does by default: chapter headings
//! become headings that start a new page, scene breaks are centred, `*`, `_`, `/` and `~` around
//! words mark italics, and quotes, dashes and ellipses are made typographic.

use std::borrow::Cow;
use std::sync::LazyLock;

use pulldown_cmark::{CowStr, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use rayon::prelude::*;
use regex::Regex;

use crate::xml::push_text;

/// How many Markdown marks (headings, links, images) make Calibre read a book as Markdown.
const MARKDOWN_MARKS: usize = 5;
/// The longest paragraph read as a chapter heading, in characters.
const LONGEST_HEADING: usize = 80;

/// The marks of Markdown Calibre counts: `#` headings, underlined headings, links and images,
/// reference links and their definitions.
static MARKDOWN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?m)^#{1,6}[^#\n]",
        r"|^[^\n]*\S[^\n]*\n(?:=+|-+)[ \t]*$",
        r"|!?\[[^\]\n]*\]\([^)\n]*\)",
        r"|\[[^\]\n]+\]\[[^\]\n]*\]",
        r"|^ {0,3}\[[^\]\n]+\]:[ \t]*\S",
    ))
    .expect("valid regular expression")
});

/// The start of a chapter heading, as Calibre's default chapter pattern finds it.
static CHAPTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:(?:chapter|book|section|part)\s+\S|(?:prolog|prologue|epilogue)(?:\s|$))")
        .expect("valid regular expression")
});

/// The marks of italics, in the order of [`ITALICS`].
const ITALIC_MARKS: [u8; 4] = *b"*_/~";

/// Italics: a word or words between a pair of `*`, `_`, `/` or `~` (escaped text), each pair
/// kept apart from letters on the outside. One pattern per mark, since the pairs must match.
static ITALICS: LazyLock<[Regex; 4]> = LazyLock::new(|| {
    [r"\*", "_", "/", "~"].map(|mark| {
        Regex::new(&format!(
            r"(^|[^\w{mark}])(?:{mark})([^\s{mark}](?:[^{mark}\n]*?[^\s{mark}])?)(?:{mark})($|[^\w{mark}])"
        ))
        .expect("valid regular expression")
    })
});

/// A block of a book's XHTML body, with the table of contents entry it starts, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Block {
    /// The block's XHTML.
    pub(super) html: String,
    /// The heading it is, if it belongs in the table of contents.
    pub(super) heading: Option<Heading>,
}

/// A heading for the table of contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Heading {
    /// Its text.
    pub(super) title: String,
    /// Its `id`.
    pub(super) id: String,
    /// Its depth in the table of contents: 0 for the top level.
    pub(super) depth: usize,
}

/// Whether `text` has enough Markdown marks for Calibre to read it as Markdown.
pub(super) fn looks_like_markdown(text: &str) -> bool {
    MARKDOWN.find_iter(text).take(MARKDOWN_MARKS).count() == MARKDOWN_MARKS
}

/// The blocks of `paragraphs`, with heuristic formatting if `heuristic`, else as plain text.
pub(super) fn paragraph_blocks(paragraphs: &[String], heuristic: bool) -> Vec<Block> {
    // Paragraphs are formatted on every core (`par_iter`); chapter headings are numbered after,
    // in order, since their ids count them.
    let mut blocks: Vec<Block> = paragraphs
        .par_iter()
        .map(|paragraph| paragraph_block(paragraph, heuristic))
        .collect();
    for (number, block) in blocks
        .iter_mut()
        .filter_map(|block| {
            block
                .heading
                .as_mut()
                .map(|heading| (heading, &mut block.html))
        })
        .enumerate()
    {
        let (heading, html) = block;
        heading.id = format!("chapter{}", number + 1);
        html.push_str("<h2 id=\"");
        html.push_str(&heading.id);
        html.push_str("\">");
        push_text(html, &heading.title);
        html.push_str("</h2>");
    }
    blocks
}

/// The block of `paragraph`, with heuristic formatting if `heuristic`. A chapter heading comes
/// back with its heading filled in but its id and XHTML left empty, for
/// [`paragraph_blocks`] to number.
fn paragraph_block(paragraph: &str, heuristic: bool) -> Block {
    if heuristic && paragraph.chars().count() <= LONGEST_HEADING && CHAPTER.is_match(paragraph) {
        return Block {
            html: String::new(),
            heading: Some(Heading {
                title: paragraph.to_owned(),
                id: String::new(),
                depth: 0,
            }),
        };
    }
    let mut html = String::with_capacity(paragraph.len() + 16);
    if heuristic && is_scene_break(paragraph) {
        html.push_str("<p style=\"text-align: center\">");
        push_text(&mut html, paragraph);
    } else if heuristic {
        html.push_str("<p>");
        let mut escaped = String::with_capacity(paragraph.len() + 8);
        push_text(&mut escaped, &smarten(paragraph));
        html.push_str(&italicize(&escaped));
    } else {
        html.push_str("<p>");
        push_text(&mut html, paragraph);
    }
    html.push_str("</p>");
    Block {
        html,
        heading: None,
    }
}

/// Whether `paragraph` is a scene break: three or more marks such as `*`, `-` or `#` and
/// nothing else but spaces.
fn is_scene_break(paragraph: &str) -> bool {
    let mut marks = 0;
    for character in paragraph.chars() {
        match character {
            '*' | '-' | '_' | '~' | '=' | '#' | '+' | '.' | '\u{b7}' | '\u{2022}' => marks += 1,
            ' ' | '\t' => {}
            _ => return false,
        }
    }
    marks >= 3
}

/// `text` with typographic punctuation: curly quotes and apostrophes, `--` as an em dash and
/// `...` as an ellipsis. Text with none of those comes back borrowed, without a copy.
fn smarten(text: &str) -> Cow<'_, str> {
    if !text.contains(['"', '\'']) && !text.contains("--") && !text.contains("...") {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    let mut previous: Option<char> = None;
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        // A quote opens after a space, an opening bracket, a dash or at the start.
        let opens = previous.is_none_or(|before| {
            before.is_whitespace() || matches!(before, '(' | '[' | '{' | '\u{2014}' | '\u{201c}')
        });
        let written = match character {
            '"' if opens => '\u{201c}',
            '"' => '\u{201d}',
            '\'' if opens && characters.peek().is_some_and(|next| next.is_alphabetic()) => {
                '\u{2018}'
            }
            '\'' => '\u{2019}',
            '-' if characters.peek() == Some(&'-') => {
                // Any run of two or more hyphens is one dash.
                while characters.peek() == Some(&'-') {
                    characters.next();
                }
                '\u{2014}'
            }
            '.' if characters.peek() == Some(&'.') => {
                let mut rest = characters.clone();
                rest.next();
                if rest.peek() == Some(&'.') {
                    characters.next();
                    characters.next();
                    '\u{2026}'
                } else {
                    '.'
                }
            }
            other => other,
        };
        out.push(written);
        previous = Some(written);
    }
    Cow::Owned(out)
}

/// The escaped text `escaped` with its italic marks turned into `<i>` elements.
fn italicize(escaped: &str) -> String {
    let mut text = escaped.to_owned();
    for (mark, pattern) in ITALIC_MARKS.iter().zip(ITALICS.iter()) {
        // A pair needs the mark twice; counting it is much cheaper than the pattern.
        if text.bytes().filter(|byte| byte == mark).nth(1).is_some() && pattern.is_match(&text) {
            text = pattern.replace_all(&text, "$1<i>$2</i>$3").into_owned();
        }
    }
    text
}

/// The blocks of the Markdown `text`: one per top-level element, `#` and `##` headings
/// in the table of contents (given an `id` if they have none). HTML written in the Markdown is
/// kept as text, so every block is well-formed XHTML.
pub(super) fn markdown_blocks(text: &str) -> Vec<Block> {
    let parser = Parser::new_ext(text, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH);
    let mut blocks = Vec::new();
    let mut events: Vec<Event<'_>> = Vec::new();
    let mut depth = 0_usize;
    let mut heading: Option<Heading> = None;
    let mut in_heading = false;
    let mut headings = 0;
    for event in parser {
        let event = match event {
            Event::Html(html) | Event::InlineHtml(html) => Event::Text(html),
            Event::Start(Tag::HtmlBlock) => Event::Start(Tag::Paragraph),
            Event::End(TagEnd::HtmlBlock) => Event::End(TagEnd::Paragraph),
            Event::Start(Tag::Heading {
                level,
                id,
                classes,
                attrs,
            }) if depth == 0 && matches!(level, HeadingLevel::H1 | HeadingLevel::H2) => {
                headings += 1;
                let id = id.unwrap_or_else(|| CowStr::from(format!("heading{headings}")));
                heading = Some(Heading {
                    title: String::new(),
                    id: id.to_string(),
                    depth: usize::from(level == HeadingLevel::H2),
                });
                in_heading = true;
                Event::Start(Tag::Heading {
                    level,
                    id: Some(id),
                    classes,
                    attrs,
                })
            }
            other => other,
        };
        match &event {
            Event::Start(_) => depth += 1,
            Event::End(end) => {
                depth = depth.saturating_sub(1);
                if matches!(end, TagEnd::Heading(_)) {
                    in_heading = false;
                }
            }
            Event::Text(text) | Event::Code(text) if in_heading => {
                if let Some(heading) = heading.as_mut() {
                    heading.title.push_str(text);
                }
            }
            _ => {}
        }
        events.push(event);
        if depth == 0 {
            let mut html = String::new();
            // `drain(..)` hands the collected events over and leaves the vector empty for the
            // next block, keeping its memory.
            pulldown_cmark::html::push_html(&mut html, events.drain(..));
            blocks.push(Block {
                html,
                heading: heading.take(),
            });
        }
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn html_of(paragraphs: &[&str], heuristic: bool) -> Vec<String> {
        let paragraphs: Vec<String> = paragraphs.iter().map(|&text| text.to_owned()).collect();
        paragraph_blocks(&paragraphs, heuristic)
            .into_iter()
            .map(|block| block.html)
            .collect()
    }

    #[test]
    fn markdown_needs_five_marks_as_calibre_counts_them() {
        let headings = "# One\n\ntext\n\n# Two\n\n## Three\n\n";
        assert!(!looks_like_markdown(headings));
        assert!(looks_like_markdown(&format!(
            "{headings}See [a](x) and ![b](y.png).\n"
        )));
        assert!(looks_like_markdown(
            "A\n===\n\nB\n---\n\n[r][1] [s][1]\n\n[1]: http://x\n"
        ));
        // Emphasis and code are not counted.
        assert!(!looks_like_markdown("**a** **b** **c** `d` `e` *f* *g*\n"));
    }

    #[test]
    fn heuristic_paragraphs_get_headings_scene_breaks_italics_and_punctuation() {
        let html = html_of(
            &[
                "Chapter 1",
                "It was a *dark* night, _stormy_ too -- \"wasn't it?\" he said...",
                "* * *",
                "Part III: The End",
                "Prologue",
                "Prologues are not headings when they run on.",
                "a < b & c",
            ],
            true,
        );

        assert_eq!(
            html,
            [
                "<h2 id=\"chapter1\">Chapter 1</h2>",
                "<p>It was a <i>dark</i> night, <i>stormy</i> too \u{2014} \u{201c}wasn\u{2019}t \
                 it?\u{201d} he said\u{2026}</p>",
                "<p style=\"text-align: center\">* * *</p>",
                "<h2 id=\"chapter2\">Part III: The End</h2>",
                "<h2 id=\"chapter3\">Prologue</h2>",
                "<p>Prologues are not headings when they run on.</p>",
                "<p>a &lt; b &amp; c</p>",
            ]
        );
    }

    #[test]
    fn plain_paragraphs_are_only_escaped() {
        assert_eq!(
            html_of(&["Chapter 1", "*a* -- \"b\"", "***"], false),
            ["<p>Chapter 1</p>", "<p>*a* -- \"b\"</p>", "<p>***</p>"]
        );
    }

    #[test]
    fn italics_need_marks_on_both_sides_of_words() {
        assert_eq!(italicize("a *b c* d"), "a <i>b c</i> d");
        assert_eq!(italicize("2*3*4"), "2*3*4");
        assert_eq!(italicize("snake_case_name"), "snake_case_name");
        assert_eq!(italicize("see http://x.org/a/b"), "see http://x.org/a/b");
        assert_eq!(italicize("* not *"), "* not *");
    }

    #[test]
    fn markdown_becomes_one_block_per_element_with_headings_for_the_toc() {
        let blocks = markdown_blocks(
            "# Title\n\nSome *text* and <b>raw</b>.\n\n## Part {#p1}\n\n<div>\nblock\n</div>\n\n### Deep\n",
        );

        let html: Vec<&str> = blocks.iter().map(|block| block.html.trim_end()).collect();
        assert_eq!(
            html,
            [
                "<h1 id=\"heading1\">Title</h1>",
                "<p>Some <em>text</em> and &lt;b&gt;raw&lt;/b&gt;.</p>",
                "<h2 id=\"heading2\">Part {#p1}</h2>",
                "<p>&lt;div&gt;\nblock\n&lt;/div&gt;\n</p>",
                "<h3>Deep</h3>",
            ]
        );
        let headings: Vec<(&str, usize)> = blocks
            .iter()
            .filter_map(|block| block.heading.as_ref())
            .map(|heading| (heading.title.as_str(), heading.depth))
            .collect();
        assert_eq!(headings, [("Title", 0), ("Part {#p1}", 1)]);
    }
}
