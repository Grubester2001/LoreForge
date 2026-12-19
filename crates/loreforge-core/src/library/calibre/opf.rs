//! Rendering the `metadata.opf` backup Calibre keeps in every book folder.
//!
//! The layout matches what Calibre 9.20 writes, element for element: OPF 2.0, four-space
//! indentation, Calibre's element order and escaping. Calibre's `restore_database` rebuilds a
//! library from these files, so they must carry every field the database holds.

use jiff::Timestamp;
use serde_json::{Map, Value};

use super::custom::{CustomColumn, user_metadata};
use super::pyjson;
use crate::library::model::{Book, CustomValue, UserCategory};

/// Program credited in the backup, the way Calibre credits itself.
const PRODUCER: &str = concat!(
    "LoreForge (",
    env!("CARGO_PKG_VERSION"),
    ") [",
    env!("CARGO_PKG_REPOSITORY"),
    "]"
);

/// How an unset publication date is written.
const UNDEFINED_DATE: &str = "0101-01-01T00:00:00+00:00";

/// Indentation of the elements inside `<metadata>`.
const INDENT: &str = "        ";

/// The links (URLs) attached to the values a book uses, per category.
///
/// Each entry is a category key as Calibre names it (`authors`, `publisher`, `series`, `tags`)
/// with `(value, link)` pairs in the book's order. Categories must be in that alphabetical key
/// order; empty categories are left out of the backup.
pub(super) type LinkMaps = Vec<(&'static str, Vec<(String, String)>)>;

/// Render the `metadata.opf` backup for `book`.
///
/// # Arguments
///
/// * `book` - The book, fully loaded.
/// * `links` - Links attached to its authors, publisher, series and tags (see [`LinkMaps`]).
/// * `columns` - The library's custom columns, ordered by label; every one is written, with
///   the book's value or none.
/// * `categories` - The library's user categories; each is written with the items this book
///   has.
///
/// # Returns
///
/// The complete XML document.
pub(super) fn render(
    book: &Book,
    links: &LinkMaps,
    columns: &[CustomColumn],
    categories: &[UserCategory],
) -> String {
    let mut opf = Opf::with_capacity(2048 + book.comments.as_ref().map_or(0, String::len));
    opf.out.push_str(concat!(
        "<?xml version='1.0' encoding='utf-8'?>\n",
        "<package xmlns=\"http://www.idpf.org/2007/opf\" unique-identifier=\"uuid_id\" ",
        "version=\"2.0\">\n",
        "    <metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\" ",
        "xmlns:opf=\"http://www.idpf.org/2007/opf\">\n",
    ));

    opf.element(
        "dc:identifier",
        &[("opf:scheme", "calibre"), ("id", "calibre_id")],
        &book.id.to_string(),
    );
    if let Some(uuid) = book.uuid {
        opf.element(
            "dc:identifier",
            &[("opf:scheme", "uuid"), ("id", "uuid_id")],
            &uuid.to_string(),
        );
    }
    opf.element("dc:title", &[], &book.title);
    for author in &book.authors {
        // Calibre writes the whole book's author sort on every creator, not each author's own.
        let attributes: &[(&str, &str)] = if book.author_sort.is_empty() {
            &[("opf:role", "aut")]
        } else {
            &[("opf:file-as", &book.author_sort), ("opf:role", "aut")]
        };
        opf.element("dc:creator", attributes, &author.name);
    }
    opf.element(
        "dc:contributor",
        &[("opf:file-as", "LoreForge"), ("opf:role", "bkp")],
        PRODUCER,
    );
    let published = book.published.map(opf_date);
    opf.element(
        "dc:date",
        &[],
        published.as_deref().unwrap_or(UNDEFINED_DATE),
    );
    if let Some(comments) = book.comments.as_deref().filter(|text| !text.is_empty()) {
        opf.element("dc:description", &[], comments);
    }
    if let Some(publisher) = &book.publisher {
        opf.element("dc:publisher", &[], publisher);
    }
    for (scheme, value) in &book.identifiers {
        let scheme = scheme.to_ascii_uppercase();
        opf.element("dc:identifier", &[("opf:scheme", &scheme)], value);
    }
    for language in &book.languages {
        opf.element("dc:language", &[], language);
    }
    for tag in &book.tags {
        opf.element("dc:subject", &[], tag);
    }

    if links.iter().any(|(_, entries)| !entries.is_empty()) {
        opf.meta("calibre:link_maps", &link_maps_json(links));
    }
    if let Some(series) = &book.series {
        opf.meta("calibre:series", &series.name);
        // Rust prints whole floats without ".0" (2.0 -> "2"), exactly as Calibre does.
        opf.meta("calibre:series_index", &series.index.to_string());
    }
    if let Some(rating) = book.rating {
        opf.meta("calibre:rating", &rating.half_stars().to_string());
    }
    if let Some(added) = book.added {
        opf.meta("calibre:timestamp", &opf_date(added));
    }
    opf.meta("calibre:title_sort", &book.title_sort);
    if !categories.is_empty() {
        opf.meta(
            "calibre:user_categories",
            &user_categories_json(book, categories),
        );
    }
    for (label, entry) in user_metadata(columns, &book.custom) {
        opf.meta(
            &format!("calibre:user_metadata:#{label}"),
            &pyjson::to_string(&entry),
        );
    }

    opf.out.push_str(concat!(
        "    </metadata>\n",
        "    <guide>\n",
        // Calibre lists the cover whether or not the book has one.
        "        <reference type=\"cover\" title=\"Cover\" href=\"cover.jpg\"/>\n",
        "    </guide>\n",
        "</package>\n",
    ));
    opf.out
}

/// A date as Calibre writes it in a backup: UTC, whole seconds (truncated), `+00:00` offset.
pub(super) fn opf_date(timestamp: Timestamp) -> String {
    timestamp.strftime("%Y-%m-%dT%H:%M:%S+00:00").to_string()
}

/// The document being built.
struct Opf {
    out: String,
}

impl Opf {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            out: String::with_capacity(capacity),
        }
    }

    /// Append `<tag attributes>text</tag>` on its own indented line.
    fn element(&mut self, tag: &str, attributes: &[(&str, &str)], text: &str) {
        self.out.push_str(INDENT);
        self.out.push('<');
        self.out.push_str(tag);
        for (name, value) in attributes {
            self.attribute(name, value);
        }
        self.out.push('>');
        push_escaped(&mut self.out, text, Context::Text);
        self.out.push_str("</");
        self.out.push_str(tag);
        self.out.push_str(">\n");
    }

    /// Append `<meta name="name" content="content"/>` on its own indented line.
    fn meta(&mut self, name: &str, content: &str) {
        self.out.push_str(INDENT);
        self.out.push_str("<meta");
        self.attribute("name", name);
        self.attribute("content", content);
        self.out.push_str("/>\n");
    }

    fn attribute(&mut self, name: &str, value: &str) {
        self.out.push(' ');
        self.out.push_str(name);
        self.out.push_str("=\"");
        push_escaped(&mut self.out, value, Context::Attribute);
        self.out.push('"');
    }
}

/// Where escaped text goes: attributes also need quotes and line breaks escaped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Context {
    Text,
    Attribute,
}

/// Append `text` escaped for XML, dropping characters XML cannot hold (most control characters).
fn push_escaped(out: &mut String, text: &str, context: Context) {
    let mut unwritten = 0;
    // `char_indices` yields byte offsets, so plain runs are copied as whole slices.
    for (offset, character) in text.char_indices() {
        let replacement = match (character, context) {
            ('&', _) => "&amp;",
            ('<', _) => "&lt;",
            ('>', _) => "&gt;",
            ('\r', _) => "&#13;",
            ('"', Context::Attribute) => "&quot;",
            ('\n', Context::Attribute) => "&#10;",
            ('\t', Context::Attribute) => "&#9;",
            ('\t' | '\n', Context::Text) => continue,
            (control, _) if control < ' ' || matches!(control, '\u{FFFE}' | '\u{FFFF}') => "",
            _ => continue,
        };
        out.push_str(&text[unwritten..offset]);
        out.push_str(replacement);
        unwritten = offset + character.len_utf8();
    }
    out.push_str(&text[unwritten..]);
}

/// The `calibre:user_categories` value: every category, each with the `[value, field]` items
/// this book has, in the category's order. Like Calibre, only author, tag, series, publisher,
/// language (by code) and custom text items are kept, compared case-sensitively.
fn user_categories_json(book: &Book, categories: &[UserCategory]) -> String {
    let categories: Map<String, Value> = categories
        .iter()
        .map(|category| {
            let items = category
                .items
                .iter()
                .filter(|item| book_has(book, &item.field, &item.value))
                .map(|item| {
                    Value::Array(vec![
                        Value::String(item.value.clone()),
                        Value::String(item.field.clone()),
                    ])
                })
                .collect();
            (category.name.clone(), Value::Array(items))
        })
        .collect();
    pyjson::to_string(&Value::Object(categories))
}

/// Whether `book` has exactly `value` in `field` (a Calibre field key such as `tags`).
fn book_has(book: &Book, field: &str, value: &str) -> bool {
    match field {
        "authors" => book.authors.iter().any(|author| author.name == value),
        "tags" => book.tags.iter().any(|tag| tag == value),
        "series" => book
            .series
            .as_ref()
            .is_some_and(|series| series.name == value),
        "publisher" => book.publisher.as_deref() == Some(value),
        "languages" => book.languages.iter().any(|code| code == value),
        _ => field
            .strip_prefix('#')
            .and_then(|label| book.custom.get(label))
            .is_some_and(|custom| match custom {
                CustomValue::Text(text) => text == value,
                CustomValue::Texts(texts) => texts.iter().any(|text| text == value),
                CustomValue::Series { name, .. } => name == value,
                CustomValue::Int(_)
                | CustomValue::Float(_)
                | CustomValue::Bool(_)
                | CustomValue::Date(_)
                | CustomValue::Rating(_) => false,
            }),
    }
}

/// The `calibre:link_maps` value: `{category: {value: link}}` as Python's `json.dumps` writes
/// it, with empty categories left out.
fn link_maps_json(links: &LinkMaps) -> String {
    let maps: Map<String, Value> = links
        .iter()
        .filter(|(_, entries)| !entries.is_empty())
        .map(|(category, entries)| {
            let entries: Map<String, Value> = entries
                .iter()
                .map(|(value, link)| (value.clone(), Value::String(link.clone())))
                .collect();
            ((*category).to_owned(), Value::Object(entries))
        })
        .collect();
    pyjson::to_string(&Value::Object(maps))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use indexmap::IndexMap;

    use super::*;
    use crate::library::ids::{AuthorId, BookId, SeriesId};
    use crate::library::model::{Author, Rating, SeriesEntry};

    fn author(id: i64, name: &str) -> Author {
        Author {
            id: AuthorId::new(id),
            name: name.to_owned(),
            sort: String::new(),
        }
    }

    fn time(text: &str) -> Timestamp {
        text.parse().expect("valid timestamp")
    }

    /// The fully tagged book from the Calibre probe.
    fn dune() -> Book {
        Book {
            id: BookId::new(1),
            uuid: Some(
                "31edfd0a-aa32-4459-93fb-a53ac0d7e869"
                    .parse()
                    .expect("uuid"),
            ),
            title: "Dune: Part, One".to_owned(),
            title_sort: "Dune: Part, One".to_owned(),
            authors: vec![author(1, "Frank Herbert"), author(2, "Brian Herbert")],
            author_sort: "Herbert, Frank & Herbert, Brian".to_owned(),
            series: Some(SeriesEntry {
                id: SeriesId::new(1),
                name: "Dune".to_owned(),
                index: 1.5,
            }),
            tags: vec!["sf".to_owned(), "classic".to_owned()],
            publisher: Some("Ace".to_owned()),
            rating: Rating::from_half_stars(10),
            languages: vec!["eng".to_owned(), "fra".to_owned()],
            identifiers: IndexMap::from([
                ("goodreads".to_owned(), "123".to_owned()),
                ("isbn".to_owned(), "9780441013593".to_owned()),
            ]),
            comments: Some("<p>Spice & <b>sand</b></p>".to_owned()),
            files: Vec::new(),
            path: "Frank Herbert/Dune_ Part, One (1)".to_owned(),
            has_cover: false,
            added: Some(time("2026-12-18 01:28:37.269079+00:00")),
            published: Some(time("1965-08-02 00:00:00+00:00")),
            last_modified: None,
            custom: BTreeMap::new(),
        }
    }

    /// The same book with only what `calibredb add --title Plain --authors Nobody` sets.
    fn plain() -> Book {
        Book {
            id: BookId::new(2),
            uuid: Some(
                "5b859e84-1913-4aaf-a17e-0ba3b41bef2b"
                    .parse()
                    .expect("uuid"),
            ),
            title: "Plain".to_owned(),
            title_sort: "Plain".to_owned(),
            authors: vec![author(3, "Nobody")],
            author_sort: "Nobody".to_owned(),
            series: None,
            tags: Vec::new(),
            publisher: None,
            rating: None,
            languages: Vec::new(),
            identifiers: IndexMap::new(),
            comments: None,
            files: Vec::new(),
            path: "Nobody/Plain (2)".to_owned(),
            has_cover: false,
            added: Some(time("2026-12-18 01:29:02.626660+00:00")),
            published: None,
            last_modified: None,
            custom: BTreeMap::new(),
        }
    }

    /// Calibre's output for the book, with its producer line swapped for LoreForge's.
    fn expected(calibre_output: &str) -> String {
        calibre_output.replace(
            "<dc:contributor opf:file-as=\"calibre\" opf:role=\"bkp\">calibre (9.20.0) \
             [https://calibre-ebook.com]</dc:contributor>",
            &format!(
                "<dc:contributor opf:file-as=\"LoreForge\" opf:role=\"bkp\">{PRODUCER}\
                 </dc:contributor>"
            ),
        )
    }

    #[test]
    fn full_book_matches_calibre() {
        // Written by Calibre 9.20 `backup_metadata` for the probe book.
        let calibre = r#"<?xml version='1.0' encoding='utf-8'?>
<package xmlns="http://www.idpf.org/2007/opf" unique-identifier="uuid_id" version="2.0">
    <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
        <dc:identifier opf:scheme="calibre" id="calibre_id">1</dc:identifier>
        <dc:identifier opf:scheme="uuid" id="uuid_id">31edfd0a-aa32-4459-93fb-a53ac0d7e869</dc:identifier>
        <dc:title>Dune: Part, One</dc:title>
        <dc:creator opf:file-as="Herbert, Frank &amp; Herbert, Brian" opf:role="aut">Frank Herbert</dc:creator>
        <dc:creator opf:file-as="Herbert, Frank &amp; Herbert, Brian" opf:role="aut">Brian Herbert</dc:creator>
        <dc:contributor opf:file-as="calibre" opf:role="bkp">calibre (9.20.0) [https://calibre-ebook.com]</dc:contributor>
        <dc:date>1965-08-02T00:00:00+00:00</dc:date>
        <dc:description>&lt;p&gt;Spice &amp; &lt;b&gt;sand&lt;/b&gt;&lt;/p&gt;</dc:description>
        <dc:publisher>Ace</dc:publisher>
        <dc:identifier opf:scheme="GOODREADS">123</dc:identifier>
        <dc:identifier opf:scheme="ISBN">9780441013593</dc:identifier>
        <dc:language>eng</dc:language>
        <dc:language>fra</dc:language>
        <dc:subject>sf</dc:subject>
        <dc:subject>classic</dc:subject>
        <meta name="calibre:series" content="Dune"/>
        <meta name="calibre:series_index" content="1.5"/>
        <meta name="calibre:rating" content="10"/>
        <meta name="calibre:timestamp" content="2026-12-18T01:28:37+00:00"/>
        <meta name="calibre:title_sort" content="Dune: Part, One"/>
    </metadata>
    <guide>
        <reference type="cover" title="Cover" href="cover.jpg"/>
    </guide>
</package>
"#;

        assert_eq!(
            render(&dune(), &LinkMaps::new(), &[], &[]),
            expected(calibre)
        );
    }

    #[test]
    fn bare_book_writes_placeholder_date_and_no_languages() {
        // Calibre also writes `<dc:language>` with its interface language when a book has none,
        // which would give the book a language on restore; LoreForge leaves it out.
        let calibre = r#"<?xml version='1.0' encoding='utf-8'?>
<package xmlns="http://www.idpf.org/2007/opf" unique-identifier="uuid_id" version="2.0">
    <metadata xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf">
        <dc:identifier opf:scheme="calibre" id="calibre_id">2</dc:identifier>
        <dc:identifier opf:scheme="uuid" id="uuid_id">5b859e84-1913-4aaf-a17e-0ba3b41bef2b</dc:identifier>
        <dc:title>Plain</dc:title>
        <dc:creator opf:file-as="Nobody" opf:role="aut">Nobody</dc:creator>
        <dc:contributor opf:file-as="calibre" opf:role="bkp">calibre (9.20.0) [https://calibre-ebook.com]</dc:contributor>
        <dc:date>0101-01-01T00:00:00+00:00</dc:date>
        <meta name="calibre:timestamp" content="2026-12-18T01:29:02+00:00"/>
        <meta name="calibre:title_sort" content="Plain"/>
    </metadata>
    <guide>
        <reference type="cover" title="Cover" href="cover.jpg"/>
    </guide>
</package>
"#;

        assert_eq!(
            render(&plain(), &LinkMaps::new(), &[], &[]),
            expected(calibre)
        );
    }

    #[test]
    fn whole_series_index_has_no_decimal() {
        let mut book = plain();
        book.series = Some(SeriesEntry {
            id: SeriesId::new(1),
            name: "Solo".to_owned(),
            index: 2.0,
        });

        let opf = render(&book, &LinkMaps::new(), &[], &[]);

        assert!(opf.contains(r#"<meta name="calibre:series_index" content="2"/>"#));
    }

    #[test]
    fn escaping_matches_calibre() {
        let mut book = plain();
        book.title = "Q \"x\" 'y' <z> é".to_owned();
        book.title_sort = book.title.clone();
        book.comments = Some("line\r\ntwo\u{1}x\ttab".to_owned());

        let opf = render(&book, &LinkMaps::new(), &[], &[]);

        assert!(opf.contains("<dc:title>Q \"x\" 'y' &lt;z&gt; é</dc:title>"));
        assert!(opf.contains(
            r#"<meta name="calibre:title_sort" content="Q &quot;x&quot; 'y' &lt;z&gt; é"/>"#
        ));
        assert!(opf.contains("<dc:description>line&#13;\ntwox\ttab</dc:description>"));
    }

    #[test]
    fn link_maps_match_calibre() {
        let links: LinkMaps = vec![
            (
                "authors",
                vec![("Frank Herbert".to_owned(), "https://a".to_owned())],
            ),
            ("publisher", vec![("Ace".to_owned(), "L-é".to_owned())]),
            ("series", Vec::new()),
            (
                "tags",
                vec![
                    ("sf".to_owned(), "x?a=1&b=\"2\"".to_owned()),
                    ("classic".to_owned(), "line\nbreak".to_owned()),
                ],
            ),
        ];

        let opf = render(&plain(), &links, &[], &[]);

        assert!(opf.contains(
            "<meta name=\"calibre:link_maps\" content=\"{&quot;authors&quot;: \
             {&quot;Frank Herbert&quot;: &quot;https://a&quot;}, &quot;publisher&quot;: \
             {&quot;Ace&quot;: &quot;L-é&quot;}, &quot;tags&quot;: {&quot;sf&quot;: \
             &quot;x?a=1&amp;b=\\&quot;2\\&quot;&quot;, &quot;classic&quot;: \
             &quot;line\\nbreak&quot;}}\"/>\n"
        ));
    }
}
