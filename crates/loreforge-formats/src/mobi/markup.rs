//! MOBI 6 markup made into well-formed XHTML.
//!
//! MOBI 6 text is the HTML of the Mobipocket era: attributes without quotes, paragraphs left
//! open, `<font>` and `<center>` elements, and spacing given as `height` and `width` attributes
//! of paragraphs. It is tokenized as a browser would and written back as XHTML: unknown and
//! `mbp:` markup dropped (its content kept), elements closed where HTML closes them
//! implicitly, and the old presentational markup turned into styles, as Calibre turns it:
//! `height` into a top margin, `width` into a first-line indent (a negative one also a left
//! margin, for a hanging indent), `align` into text alignment and `<font>` into a `<span>`.

use std::convert::Infallible;
use std::ops::Range;

use html5gum::emitters::callback::{CallbackEmitter, CallbackEvent};
use html5gum::{Span, Tokenizer};

use crate::xml::{push_attribute, push_text};

/// Elements with no content, written as `<name/>`; their end tags are ignored.
const VOID: &[&[u8]] = &[
    b"area", b"br", b"col", b"embed", b"hr", b"img", b"input", b"param", b"source", b"track",
    b"wbr",
];
/// Elements dropped with everything inside them.
const SKIPPED: &[&[u8]] = &[
    b"head",
    b"title",
    b"style",
    b"script",
    b"noscript",
    b"template",
];
/// Elements dropped, their content kept.
const UNWRAPPED: &[&[u8]] = &[
    b"html",
    b"body",
    b"meta",
    b"link",
    b"base",
    b"guide",
    b"reference",
];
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
    b"hr",
    b"li",
    b"menu",
    b"nav",
    b"ol",
    b"p",
    b"pre",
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

/// Append to `out` the body content, as XHTML, of the MOBI 6 markup `html`: one page of a book,
/// which may start or end in the middle of elements. Elements left open are closed at the end
/// and end tags of elements that are not open are dropped, so the result is always well-formed.
pub(super) fn push_body_xhtml(out: &mut String, html: &str) {
    let mut writer = Writer {
        out,
        open: Vec::new(),
        skipping: None,
        tag: Tag::default(),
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
}

/// The XHTML being written.
#[derive(Debug)]
struct Writer<'a> {
    /// Where it is written.
    out: &'a mut String,
    /// The elements open, by the names they were written with.
    open: Vec<&'static str>,
    /// The element whose content is being dropped, if any.
    skipping: Option<&'static [u8]>,
    /// The start tag being read.
    tag: Tag,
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
            CallbackEvent::String { value } if self.skipping.is_none() => {
                push_text(self.out, &String::from_utf8_lossy(value));
            }
            _ => {}
        }
    }

    /// Write the start tag `tag`.
    fn start(&mut self, tag: &Tag, self_closing: bool) {
        let name = tag.name.as_slice();
        if let Some(skipped) = self.skipping {
            // A body element ends the head, as in HTML.
            let ends_head =
                skipped == b"head" && !HEAD_CONTENT.contains(&name) && !name.contains(&b':');
            if !ends_head {
                return;
            }
            self.skipping = None;
        }
        if let Some(&skipped) = SKIPPED.iter().find(|&&skipped| skipped == name) {
            if !self_closing {
                self.skipping = Some(skipped);
            }
            return;
        }
        let Some(written) = written_name(name) else {
            return;
        };
        if CLOSES_PARAGRAPH.contains(&name) {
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
        self.push_attributes(tag);
        if VOID.contains(&name) {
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

    /// Write the end tag `name`, closing the elements opened inside it; dropped if no such
    /// element is open.
    fn end(&mut self, name: &[u8]) {
        if let Some(skipped) = self.skipping {
            if skipped == name {
                self.skipping = None;
            }
            return;
        }
        if let Some(written) = written_name(name) {
            self.close_up_to(written, &[]);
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

    /// Write the attributes of the start tag `tag` that XHTML keeps, and a `style` holding the
    /// presentational ones as CSS.
    fn push_attributes(&mut self, tag: &Tag) {
        let name = tag.name.as_slice();
        let mut style = match name {
            b"center" => "text-align: center".to_owned(),
            b"u" => "text-decoration: underline".to_owned(),
            b"s" | b"strike" => "text-decoration: line-through".to_owned(),
            _ => String::new(),
        };
        let sized = SIZED.contains(&name);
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
                        self.push_attribute(key, value);
                    }
                    continue;
                }
                (b"height", _) => length(value).map(|height| format!("margin-top: {height}")),
                (b"width", _) => length(value).map(|width| match width.strip_prefix('-') {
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
                _ => {
                    if is_kept_attribute(key) {
                        self.push_attribute(key, value);
                    }
                    continue;
                }
            };
            if let Some(css) = css {
                add_style(&mut style, &css);
            }
        }
        if !style.is_empty() {
            self.push_attribute(b"style", &style);
        }
    }

    /// Write the attribute `key="value"`.
    fn push_attribute(&mut self, key: &[u8], value: &str) {
        self.out.push(' ');
        // Kept keys are ASCII names.
        self.out.push_str(&String::from_utf8_lossy(key));
        self.out.push_str("=\"");
        push_attribute(self.out, value);
        self.out.push('"');
    }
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

/// The name a MOBI element is written with in XHTML, or `None` to drop its tags (keeping its
/// content): `mbp:` markup, wrappers a page provides itself, and names XML does not allow.
fn written_name(name: &[u8]) -> Option<&'static str> {
    match name {
        b"font" | b"u" | b"s" | b"strike" => Some("span"),
        b"center" => Some("div"),
        _ if UNWRAPPED.contains(&name) => None,
        _ => KNOWN.iter().copied().find(|known| known.as_bytes() == name),
    }
}

/// The HTML elements kept; others (`mbp:` markup and anything a browser would not know) are
/// dropped with their content kept. Listing them lets written names be `&'static str`.
const KNOWN: &[&str] = &[
    "a",
    "abbr",
    "acronym",
    "address",
    "area",
    "article",
    "aside",
    "b",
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
    "hr",
    "i",
    "img",
    "ins",
    "kbd",
    "li",
    "nav",
    "ol",
    "p",
    "pre",
    "q",
    "samp",
    "section",
    "small",
    "span",
    "strong",
    "sub",
    "sup",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "tt",
    "ul",
    "var",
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

    /// The body content of `html` as XHTML.
    fn body_xhtml(html: &str) -> String {
        let mut out = String::new();
        push_body_xhtml(&mut out, html);
        out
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
