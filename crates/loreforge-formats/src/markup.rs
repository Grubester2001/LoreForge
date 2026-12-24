//! HTML made into well-formed XHTML, for the documents of a book in conversion.
//!
//! Books in HTML (and the HTML inside MOBI files) are often tag soup: attributes without quotes,
//! paragraphs left open, `<font>` and `<center>` elements. A document is tokenized as a browser
//! would and written back as XHTML: unknown markup (MOBI's `mbp:` tags, say) dropped with its
//! content kept, scripts dropped, elements closed where HTML closes them implicitly, `<a name>`
//! anchors given ids, and the old presentational markup turned into styles, as Calibre turns it:
//! `align` into alignment and `<font>`, `<center>`, `<u>` and `<s>` into styled elements. MOBI
//! markup also gives spacing as `height` and `width` attributes, which become a top margin and
//! a first-line indent (a negative one also a left margin, for a hanging indent).
//!
//! The head's title, style sheet links and `<style>` blocks are kept apart from the body, so a
//! page can be written with them, and the links the document makes are listed, so the files
//! it uses can be found.

use std::convert::Infallible;
use std::ops::Range;
use std::sync::LazyLock;

use html5gum::emitters::callback::{CallbackEmitter, CallbackEvent};
use html5gum::{Span, Tokenizer};
use regex::Regex;

use crate::xml::{push_attribute, push_text};

/// Elements with no content, written as `<name/>`; their end tags are ignored. Sorted, as are
/// the other lists searched for every tag.
const VOID: &[&[u8]] = &[
    b"area", b"br", b"col", b"embed", b"hr", b"img", b"input", b"param", b"source", b"track",
    b"wbr",
];
/// Elements dropped with everything inside them.
const SKIPPED: &[&[u8]] = &[b"script", b"noscript", b"template", b"svg", b"math"];
/// Elements that belong in the head; any other element ends a head left open.
const HEAD_CONTENT: &[&[u8]] = &[
    b"title",
    b"style",
    b"script",
    b"noscript",
    b"template",
    b"meta",
    b"link",
    b"base",
    b"guide",
    b"reference",
];
/// Elements whose start closes an open paragraph, as in HTML.
const CLOSES_PARAGRAPH: &[&[u8]] = &[
    b"address",
    b"article",
    b"aside",
    b"blockquote",
    b"center",
    b"dd",
    b"details",
    b"div",
    b"dl",
    b"dt",
    b"fieldset",
    b"figure",
    b"footer",
    b"form",
    b"h1",
    b"h2",
    b"h3",
    b"h4",
    b"h5",
    b"h6",
    b"header",
    b"hgroup",
    b"hr",
    b"li",
    b"main",
    b"menu",
    b"nav",
    b"ol",
    b"p",
    b"pre",
    b"section",
    b"summary",
    b"table",
    b"ul",
];
/// Headings: one closes another left open.
const HEADINGS: &[&[u8]] = &[b"h1", b"h2", b"h3", b"h4", b"h5", b"h6"];
/// Elements whose `width` and `height` are their size, not spacing.
const SIZED: &[&[u8]] = &[b"img", b"table", b"td", b"th", b"col", b"colgroup"];
/// The CSS font sizes of `<font size="1">` to `<font size="7">`.
const FONT_SIZES: &[&str] = &[
    "xx-small", "x-small", "small", "medium", "large", "x-large", "xx-large",
];
/// The units a MOBI length may give.
const UNITS: &[&str] = &["em", "ex", "pt", "px", "pc", "in", "cm", "mm", "%"];

/// A file a style sheet names: `url(...)`, quoted or not, or `@import "..."`.
static CSS_REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)url\(\s*(?:"([^"]*)"|'([^']*)'|([^)\s"']*))\s*\)|@import\s+(?:"([^"]*)"|'([^']*)')"#,
    )
    .expect("valid regular expression")
});

/// Add to `references` the files the style sheet text `css` names, as written.
pub(crate) fn css_references(css: &str, references: &mut Vec<String>) {
    references.extend(CSS_REFERENCE.captures_iter(css).filter_map(|captures| {
        let found = (1..=5)
            .find_map(|group| captures.get(group))?
            .as_str()
            .trim();
        (!found.is_empty()).then(|| found.to_owned())
    }));
}

/// The markup a document is written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dialect {
    /// HTML as browsers read it.
    Html,
    /// The HTML of MOBI 6 books, where `height` and `width` give a paragraph's spacing.
    Mobi,
}

/// What converting a document found besides its body.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Converted {
    /// The text of its first `<title>`, white space collapsed.
    pub(crate) title: Option<String>,
    /// Its style sheet links and `<style>` blocks, as XHTML, for the page's head.
    pub(crate) head: String,
    /// The attributes of its `<body>`, as XHTML (` class="x"`), for the page's body.
    pub(crate) body_attributes: String,
    /// The links it makes (`<a href>`, `<img src>`, style sheet links, and the files its
    /// `<style>` blocks and `style` attributes name), as written, in order; listed for
    /// [`Dialect::Html`] only.
    pub(crate) references: Vec<String>,
}

/// Append to `body` the body content, as XHTML, of the document `html` written in `dialect`,
/// and return its head and the links it makes. `html` may be one page of a longer text,
/// starting or ending in the middle of elements: elements left open are closed at the end and
/// end tags of elements that are not open are dropped, so the body is always well-formed.
pub(crate) fn convert(body: &mut String, html: &str, dialect: Dialect) -> Converted {
    let mut writer = Writer {
        out: body,
        dialect,
        open: Vec::new(),
        skipping: None,
        in_head: false,
        capture: None,
        seen_body: false,
        tag: Tag::default(),
        converted: Converted::default(),
    };
    // html5gum hands each piece of markup to this closure as it reads it, borrowed from its own
    // buffers, so no piece is copied into a token of its own; returning `None` yields nothing.
    let mut emitter = CallbackEmitter::new(|event: CallbackEvent<'_>, _: Span<()>| {
        writer.event(&event);
        None::<Infallible>
    });
    // Script, style and title content is read as text, as a browser reads it.
    emitter.naively_switch_states(true);
    // Reading to the end runs the closure on every piece; the iterator itself yields nothing.
    for _ in Tokenizer::new_with_emitter(html, emitter) {}
    while let Some(name) = writer.open.pop() {
        writer.close(name);
    }
    if let Some(title) = writer.converted.title.as_mut() {
        *title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    writer.converted
}

/// Text being gathered rather than written to the body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Capture {
    /// The `<title>`.
    Title,
    /// A `<style>` block, written to the head.
    Style,
}

/// The start tag being read: its name and attributes, kept in buffers reused for every tag.
#[derive(Debug, Default)]
struct Tag {
    /// Its name.
    name: Vec<u8>,
    /// The names and values of its attributes, one after another.
    bytes: Vec<u8>,
    /// Where each attribute's name and value are in `bytes`; a repeated name is left out, as
    /// in HTML the first wins.
    attributes: Vec<(Range<usize>, Range<usize>)>,
    /// Whether the attribute being read repeats an earlier one.
    repeated: bool,
}

impl Tag {
    /// The attributes, as name and value.
    fn attributes(&self) -> impl Iterator<Item = (&[u8], &[u8])> {
        self.attributes
            .iter()
            .map(|(name, value)| (&self.bytes[name.clone()], &self.bytes[value.clone()]))
    }

    /// The value of the attribute `name`, trimmed, if the tag has it.
    fn attribute(&self, name: &[u8]) -> Option<String> {
        self.attributes()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| String::from_utf8_lossy(value).trim().to_owned())
    }
}

/// The XHTML being written.
#[derive(Debug)]
struct Writer<'a> {
    /// Where the body is written.
    out: &'a mut String,
    /// The markup being read.
    dialect: Dialect,
    /// The elements open, by the names they were written with.
    open: Vec<&'static str>,
    /// The element whose content is being dropped, if any.
    skipping: Option<&'static [u8]>,
    /// Whether the head is being read.
    in_head: bool,
    /// Where text is gathered instead of the body, if anywhere.
    capture: Option<Capture>,
    /// Whether the `<body>` tag has been read.
    seen_body: bool,
    /// The start tag being read.
    tag: Tag,
    /// What has been found besides the body.
    converted: Converted,
}

impl Writer<'_> {
    /// Take in one piece of markup.
    fn event(&mut self, event: &CallbackEvent<'_>) {
        // The event's fields are borrowed slices and flags, which `*event` copies out.
        match *event {
            CallbackEvent::OpenStartTag { name } => {
                let tag = &mut self.tag;
                tag.name.clear();
                tag.name.extend_from_slice(name);
                tag.bytes.clear();
                tag.attributes.clear();
            }
            CallbackEvent::AttributeName { name } => {
                let tag = &mut self.tag;
                let repeated = tag.attributes().any(|(seen, _)| seen == name);
                tag.repeated = repeated;
                if !tag.repeated {
                    let start = tag.bytes.len();
                    tag.bytes.extend_from_slice(name);
                    let end = tag.bytes.len();
                    // The value is empty unless one follows.
                    tag.attributes.push((start..end, end..end));
                }
            }
            CallbackEvent::AttributeValue { value } => {
                let tag = &mut self.tag;
                if !tag.repeated
                    && let Some((_, range)) = tag.attributes.last_mut()
                {
                    let start = tag.bytes.len();
                    tag.bytes.extend_from_slice(value);
                    *range = start..tag.bytes.len();
                }
            }
            CallbackEvent::CloseStartTag { self_closing } => {
                // Taken out while it is written, so the writer can be changed meanwhile; its
                // buffers are put back for the next tag.
                let tag = std::mem::take(&mut self.tag);
                self.start(&tag, self_closing);
                self.tag = tag;
            }
            CallbackEvent::EndTag { name } => self.end(name),
            CallbackEvent::String { value } => self.text(value),
            _ => {}
        }
    }

    /// Take in text.
    fn text(&mut self, value: &[u8]) {
        if self.skipping.is_some() {
            return;
        }
        let text = String::from_utf8_lossy(value);
        match self.capture {
            Some(Capture::Title) => self
                .converted
                .title
                .get_or_insert_with(String::new)
                .push_str(&text),
            Some(Capture::Style) => {
                push_text(&mut self.converted.head, &text);
                if self.dialect == Dialect::Html {
                    css_references(&text, &mut self.converted.references);
                }
            }
            None if !self.in_head => push_text(self.out, &text),
            None => {}
        }
    }

    /// Take in the start tag `tag`.
    fn start(&mut self, tag: &Tag, self_closing: bool) {
        let name = tag.name.as_slice();
        if self.skipping.is_some() || self.capture.is_some() {
            return;
        }
        if self.in_head && !HEAD_CONTENT.contains(&name) && !name.contains(&b':') {
            // A body element ends the head, as in HTML.
            self.in_head = false;
        }
        match name {
            b"head" => self.in_head = !self_closing,
            b"body" => {
                self.in_head = false;
                if !self.seen_body {
                    self.seen_body = true;
                    push_attributes(&mut self.converted.body_attributes, tag, self.dialect);
                }
            }
            b"title" if !self_closing => {
                // Only the first title counts; later ones are dropped.
                if self.converted.title.is_none() {
                    self.capture = Some(Capture::Title);
                } else {
                    self.skipping = Some(b"title");
                }
            }
            b"style" if !self_closing => {
                self.converted.head.push_str("<style type=\"text/css\">");
                self.capture = Some(Capture::Style);
            }
            b"link" => self.link(tag),
            _ if SKIPPED.contains(&name) => {
                if !self_closing {
                    self.skipping = SKIPPED.iter().copied().find(|&skipped| skipped == name);
                }
            }
            _ if self.in_head => {}
            _ => self.element(tag, self_closing),
        }
    }

    /// Take in a `<link>`: a style sheet goes in the head.
    fn link(&mut self, tag: &Tag) {
        let stylesheet = tag.attribute(b"rel").is_some_and(|rel| {
            rel.split_ascii_whitespace()
                .any(|kind| kind.eq_ignore_ascii_case("stylesheet"))
        });
        let Some(href) = tag
            .attribute(b"href")
            .filter(|href| stylesheet && !href.is_empty())
        else {
            return;
        };
        let head = &mut self.converted.head;
        head.push_str("<link rel=\"stylesheet\" type=\"text/css\" href=\"");
        push_attribute(head, &href);
        head.push_str("\"/>");
        if self.dialect == Dialect::Html {
            self.converted.references.push(href);
        }
    }

    /// Write the start tag of the body element `tag`.
    fn element(&mut self, tag: &Tag, self_closing: bool) {
        let name = tag.name.as_slice();
        let Some(written) = written_name(name) else {
            return;
        };
        if self.dialect == Dialect::Html {
            let link = match name {
                b"a" | b"area" => tag.attribute(b"href"),
                b"img" => tag.attribute(b"src"),
                _ => None,
            };
            self.converted
                .references
                .extend(link.filter(|link| !link.is_empty()));
            if let Some(style) = tag.attribute(b"style") {
                css_references(&style, &mut self.converted.references);
            }
        }
        if listed(CLOSES_PARAGRAPH, name) {
            self.close_up_to("p", &[]);
        }
        match written {
            "li" => self.close_up_to("li", &["ul", "ol"]),
            "dt" | "dd" => {
                self.close_up_to("dt", &["dl"]);
                self.close_up_to("dd", &["dl"]);
            }
            "a" => self.close_up_to("a", &[]),
            // A heading left open is closed by the next.
            _ if HEADINGS.contains(&written.as_bytes())
                && self
                    .open
                    .last()
                    .is_some_and(|open| HEADINGS.contains(&open.as_bytes())) =>
            {
                let heading = self.open.pop().unwrap_or_default();
                self.close(heading);
            }
            _ => {}
        }
        self.out.push('<');
        self.out.push_str(written);
        push_attributes(self.out, tag, self.dialect);
        if listed(VOID, name) {
            self.out.push_str("/>");
        } else if self_closing {
            self.out.push_str("></");
            self.out.push_str(written);
            self.out.push('>');
        } else {
            self.out.push('>');
            self.open.push(written);
        }
    }

    /// Take in the end tag `name`, closing the elements opened inside it; dropped if no such
    /// element is open.
    fn end(&mut self, name: &[u8]) {
        if let Some(skipped) = self.skipping {
            if skipped == name {
                self.skipping = None;
            }
            return;
        }
        match (self.capture, name) {
            (Some(Capture::Title), b"title") => self.capture = None,
            (Some(Capture::Style), b"style") => {
                self.converted.head.push_str("</style>");
                self.capture = None;
            }
            (Some(_), _) => {}
            (None, b"head") => self.in_head = false,
            (None, _) => {
                if let Some(written) = written_name(name) {
                    self.close_up_to(written, &[]);
                }
            }
        }
    }

    /// Close the innermost open `name` and the elements inside it, unless one of `boundaries`
    /// is open inside it (or it is not open at all).
    fn close_up_to(&mut self, name: &str, boundaries: &[&str]) {
        let Some(at) = self.open.iter().rposition(|&open| open == name) else {
            return;
        };
        if self.open[at + 1..]
            .iter()
            .any(|open| boundaries.contains(open))
        {
            return;
        }
        while self.open.len() > at {
            let closed = self.open.pop().unwrap_or_default();
            self.close(closed);
        }
    }

    /// Write the end tag of `name`.
    fn close(&mut self, name: &str) {
        self.out.push_str("</");
        self.out.push_str(name);
        self.out.push('>');
    }
}

/// Whether `name` is in the sorted list `list`; every tag is looked up, so this searches in a
/// few comparisons rather than walking the list.
fn listed(list: &[&[u8]], name: &[u8]) -> bool {
    list.binary_search(&name).is_ok()
}

/// Append to `out` the attributes of the start tag `tag` that XHTML keeps, and a `style`
/// holding the presentational ones as CSS.
fn push_attributes(out: &mut String, tag: &Tag, dialect: Dialect) {
    let name = tag.name.as_slice();
    let mut style = match name {
        b"center" => "text-align: center".to_owned(),
        b"u" => "text-decoration: underline".to_owned(),
        b"s" | b"strike" => "text-decoration: line-through".to_owned(),
        _ => String::new(),
    };
    let sized = SIZED.contains(&name);
    let spacing = dialect == Dialect::Mobi && !sized;
    for (key, value) in tag.attributes() {
        let value = String::from_utf8_lossy(value);
        let value = value.trim();
        let css = match (key, name) {
            (b"style", _) => {
                add_style(&mut style, value.trim_end_matches(';'));
                continue;
            }
            (b"align", b"img") => keyword(value, &["top", "middle", "bottom", "baseline"])
                .map(|align| format!("vertical-align: {align}")),
            (b"align", _) => keyword(value, &["left", "right", "center", "justify"])
                .map(|align| format!("text-align: {align}")),
            (b"height" | b"width", _) if sized => {
                if value
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || byte == b'%')
                {
                    push_named(out, key, value);
                }
                continue;
            }
            (b"height", _) if spacing => {
                length(value).map(|height| format!("margin-top: {height}"))
            }
            (b"width", _) if spacing => length(value).map(|width| match width.strip_prefix('-') {
                Some(margin) => format!("text-indent: {width}; margin-left: {margin}"),
                None => format!("text-indent: {width}"),
            }),
            (b"size", b"font") => font_size(value).map(|size| format!("font-size: {size}")),
            (b"color", b"font") => value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'#')
                .then(|| format!("color: {value}")),
            (b"face", b"font") => {
                let family: String = value
                    .chars()
                    .filter(|character| !matches!(character, '"' | ';' | '\\'))
                    .collect();
                (!family.is_empty()).then(|| format!("font-family: \"{family}\""))
            }
            // XHTML has no `name` on links: an anchor's name becomes its id.
            (b"name", b"a") => {
                if tag.attribute(b"id").is_none() && !value.is_empty() {
                    push_named(out, b"id", value);
                }
                continue;
            }
            _ => {
                if is_kept_attribute(key) {
                    push_named(out, key, value);
                }
                continue;
            }
        };
        if let Some(css) = css {
            add_style(&mut style, &css);
        }
    }
    if !style.is_empty() {
        push_named(out, b"style", &style);
    }
}

/// Append to `out` the attribute `key="value"`.
fn push_named(out: &mut String, key: &[u8], value: &str) {
    out.push(' ');
    // Kept keys are ASCII names.
    out.push_str(&String::from_utf8_lossy(key));
    out.push_str("=\"");
    push_attribute(out, value);
    out.push('"');
}

/// Add the declarations `css` to `style`.
fn add_style(style: &mut String, css: &str) {
    if css.is_empty() {
        return;
    }
    if !style.is_empty() {
        style.push_str("; ");
    }
    style.push_str(css);
}

/// The name an element is written with in XHTML, or `None` to drop its tags (keeping its
/// content): MOBI's `mbp:` markup, form controls, media, and names XML does not allow.
fn written_name(name: &[u8]) -> Option<&'static str> {
    match name {
        b"font" | b"u" | b"s" | b"strike" => Some("span"),
        b"center" => Some("div"),
        // `binary_search_by` finds the name in the sorted list in a few comparisons.
        _ => KNOWN
            .binary_search_by(|known| known.as_bytes().cmp(name))
            .ok()
            .map(|at| KNOWN[at]),
    }
}

/// The HTML elements kept, sorted; others are dropped with their content kept. Listing them
/// lets written names be `&'static str`.
const KNOWN: &[&str] = &[
    "a",
    "abbr",
    "acronym",
    "address",
    "area",
    "article",
    "aside",
    "b",
    "bdi",
    "bdo",
    "big",
    "blockquote",
    "br",
    "caption",
    "cite",
    "code",
    "col",
    "colgroup",
    "dd",
    "del",
    "details",
    "dfn",
    "div",
    "dl",
    "dt",
    "em",
    "figcaption",
    "figure",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "i",
    "img",
    "ins",
    "kbd",
    "li",
    "main",
    "map",
    "mark",
    "nav",
    "ol",
    "p",
    "pre",
    "q",
    "rp",
    "rt",
    "ruby",
    "samp",
    "section",
    "small",
    "span",
    "strong",
    "sub",
    "summary",
    "sup",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "time",
    "tr",
    "tt",
    "ul",
    "var",
    "wbr",
];

/// Whether an attribute is written as it is: a plain name that XHTML could hold, not one of
/// MOBI's own (`filepos`, `recindex` and the like, which reading has already replaced).
fn is_kept_attribute(key: &[u8]) -> bool {
    let plain = key.first().is_some_and(u8::is_ascii_alphabetic)
        && key
            .iter()
            .all(|&byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    plain
        && !matches!(
            key,
            b"filepos" | b"recindex" | b"hirecindex" | b"lorecindex" | b"mediarecindex" | b"xmlns"
        )
}

/// `value` in lower case if it is one of `allowed`.
fn keyword(value: &str, allowed: &[&str]) -> Option<String> {
    let value = value.to_ascii_lowercase();
    allowed.contains(&value.as_str()).then_some(value)
}

/// `value` as a CSS length: a number and one of [`UNITS`], or a bare number taken as pixels.
fn length(value: &str) -> Option<String> {
    let number_end = value
        .char_indices()
        .find(|&(at, character)| {
            !(character.is_ascii_digit() || character == '.' || (at == 0 && character == '-'))
        })
        .map_or(value.len(), |(at, _)| at);
    let (number, unit) = value.split_at(number_end);
    if number.trim_start_matches('-').is_empty() || number.parse::<f64>().is_err() {
        return None;
    }
    let unit = unit.trim().to_ascii_lowercase();
    if unit.is_empty() {
        Some(format!("{number}px"))
    } else {
        UNITS
            .contains(&unit.as_str())
            .then(|| format!("{number}{unit}"))
    }
}

/// The CSS font size of `<font size="...">`: 1 to 7, or a step up or down (`+1`, `-2`).
fn font_size(value: &str) -> Option<&'static str> {
    if let Some(step) = value.strip_prefix('+') {
        return step
            .parse::<u8>()
            .ok()
            .filter(|&step| step > 0)
            .map(|_| "larger");
    }
    if let Some(step) = value.strip_prefix('-') {
        return step
            .parse::<u8>()
            .ok()
            .filter(|&step| step > 0)
            .map(|_| "smaller");
    }
    let size: usize = value.parse().ok()?;
    FONT_SIZES.get(size.checked_sub(1)?).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The body content of the MOBI markup `html` as XHTML.
    fn body_xhtml(html: &str) -> String {
        let mut out = String::new();
        convert(&mut out, html, Dialect::Mobi);
        out
    }

    #[test]
    fn html_documents_keep_their_head_body_attributes_and_links() {
        let html = concat!(
            "<!DOCTYPE html><html><head><meta charset=utf-8><title> The \n Keeper </title>",
            "<link rel=\"Stylesheet alternate\" href=\"css/a.css\"><link rel=icon href=i.png>",
            "<style>p > b { color: red }</style><script>var x = 1 < 2;</script></head>",
            "<body class=main><p width=\"50%\" style='background: url(\"bg.png\")'>See ",
            "<a href=\"ch2.html#x\">two</a>",
            "<a name=here>here</a><img src=\"img/a.png\"><svg><text>no</text></svg></body></html>"
        );
        let mut body = String::new();

        let converted = convert(&mut body, html, Dialect::Html);

        assert_eq!(
            body,
            concat!(
                r#"<p width="50%" style="background: url(&quot;bg.png&quot;)">See "#,
                r#"<a href="ch2.html#x">two</a><a id="here">here</a>"#,
                r#"<img src="img/a.png"/></p>"#
            )
        );
        assert_eq!(converted.title.as_deref(), Some("The Keeper"));
        assert_eq!(
            converted.head,
            concat!(
                r#"<link rel="stylesheet" type="text/css" href="css/a.css"/>"#,
                r#"<style type="text/css">p &gt; b { color: red }</style>"#
            )
        );
        assert_eq!(converted.body_attributes, r#" class="main""#);
        assert_eq!(
            converted.references,
            ["css/a.css", "bg.png", "ch2.html#x", "img/a.png"]
        );
    }

    #[test]
    fn style_sheets_name_files_with_url_and_import() {
        let mut references = Vec::new();

        css_references(
            r#"@import "more.css"; @import 'x.css'; a { b: URL( ../i.png ) url('f.woff') url("") }"#,
            &mut references,
        );

        assert_eq!(references, ["more.css", "x.css", "../i.png", "f.woff"]);
    }

    #[test]
    fn a_body_without_a_head_or_body_tag_is_read_whole() {
        let mut body = String::new();

        let converted = convert(&mut body, "<title>T</title><p>Text", Dialect::Html);

        assert_eq!(
            (body.as_str(), converted.title.as_deref()),
            ("<p>Text</p>", Some("T"))
        );
    }

    #[test]
    fn mobi_markup_becomes_styled_xhtml() {
        let html = concat!(
            r#"<html><head><title>T</title><guide><reference type="toc" filepos=12/></guide>"#,
            r#"</head><body><p height="1em" width="-14pt" align=CENTER><font size="7" "#,
            r##"color="#333366"><b>Title</b></font><mbp:pagebreak/><center>Mid</center>"##,
            r#"<img src="a.jpg" align="baseline" width="64" height="64"></img><br>"#
        );

        assert_eq!(
            body_xhtml(html),
            concat!(
                r#"<p style="margin-top: 1em; text-indent: -14pt; margin-left: 14pt; "#,
                r##"text-align: center"><span style="font-size: xx-large; color: #333366">"##,
                r#"<b>Title</b></span></p><div style="text-align: center">Mid</div><img "#,
                r#"src="a.jpg" width="64" height="64" style="vertical-align: baseline"/><br/>"#
            )
        );
    }

    #[test]
    fn open_elements_are_closed_where_html_closes_them() {
        let html = "</div><p>One<p>Two<ul><li>A<li>B</ul><a href=x>1<a href=y>2</a></b><h2>H<h3>I";

        assert_eq!(
            body_xhtml(html),
            concat!(
                "<p>One</p><p>Two</p><ul><li>A</li><li>B</li></ul><a href=\"x\">1</a>",
                "<a href=\"y\">2</a><h2>H</h2><h3>I</h3>"
            )
        );
    }

    #[test]
    fn text_and_attributes_are_escaped_and_unknown_markup_dropped() {
        let html = r#"<p title='a "q" &amp; b' data-x=1 o:p=2>1 &lt; 2 &amp; <o:p>x</o:p><blink>y</blink></p><script>a<b</script>"#;

        assert_eq!(
            body_xhtml(html),
            r#"<p title="a &quot;q&quot; &amp; b" data-x="1">1 &lt; 2 &amp; xy</p>"#
        );
    }

    #[test]
    fn the_first_of_repeated_attributes_wins_and_empty_ones_stay() {
        assert_eq!(
            body_xhtml(r#"<a href="one" HREF='two' hidden id=x>link</a>"#),
            r#"<a href="one" hidden="" id="x">link</a>"#
        );
    }

    #[test]
    fn a_head_left_open_ends_at_the_first_body_element() {
        assert_eq!(body_xhtml("<head><title>T</title><p>Text"), "<p>Text</p>");
    }

    #[test]
    fn element_lists_are_sorted_for_searching() {
        assert!(VOID.is_sorted());
        assert!(CLOSES_PARAGRAPH.is_sorted());
        assert!(KNOWN.is_sorted());
    }

    #[test]
    fn lengths_and_font_sizes_follow_css() {
        assert_eq!(length("12").as_deref(), Some("12px"));
        assert_eq!(length("-1.5em").as_deref(), Some("-1.5em"));
        assert_eq!(length("3 PT").as_deref(), Some("3pt"));
        assert_eq!(length("1furlong"), None);
        assert_eq!(length("-"), None);
        assert_eq!(font_size("+1"), Some("larger"));
        assert_eq!(font_size("-2"), Some("smaller"));
        assert_eq!(font_size("3"), Some("small"));
        assert_eq!(font_size("0"), None);
        assert_eq!(font_size("8"), None);
    }
}
