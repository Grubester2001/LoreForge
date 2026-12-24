//! The intermediate form a book takes on its way from one format to another, like Calibre's
//! OEB book: every file the book is made of (its manifest), the order its pages are read in
//! (its spine), its table of contents, its guide and its metadata.
//!
//! An input format fills a [`Publication`] (for example [`crate::epub::read_publication`]) and
//! an output format writes one (for example [`crate::epub::write_publication`]); changes made on
//! the way, such as cleaning up stylesheets, work on the publication and so serve every pair of
//! formats.
//!
//! Every resource is named by its path inside the book: `/`-separated, relative to the book's
//! root, without percent-encoding (`OEBPS/Text/chapter 1.xhtml`). Links between the book's own
//! documents stay as their documents write them, so keeping each resource at its path keeps
//! them working.

use std::borrow::Cow;

use crate::BookMetadata;

/// A book in conversion: its files, reading order, navigation and metadata.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Publication {
    /// The book's metadata.
    pub metadata: BookMetadata,
    /// The book's own identifier (an EPUB package's `unique-identifier`, often a UUID), which
    /// readers use to tell books apart; kept so a converted book stays the same book.
    pub unique_identifier: Option<String>,
    /// Every file of the book, in manifest order, each path once.
    pub resources: Vec<Resource>,
    /// The documents read in order, by path.
    pub spine: Vec<SpineItem>,
    /// The table of contents, in reading order.
    pub toc: Vec<TocLink>,
    /// References to the book's landmarks (cover, title page, start of the text).
    pub guide: Vec<GuideReference>,
    /// The path of the cover image, if the book has one.
    pub cover: Option<String>,
}

impl Publication {
    /// The resource at `path`, if the book has one.
    ///
    /// This looks through the resources in order, so it suits occasional lookups; code that
    /// looks up many paths builds a map once.
    #[must_use]
    pub fn resource(&self, path: &str) -> Option<&Resource> {
        self.resources.iter().find(|resource| resource.path == path)
    }
}

/// One file of a book: a page, stylesheet, picture, font or anything else it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resource {
    /// Its path inside the book.
    pub path: String,
    /// Its media type in lower case, such as `application/xhtml+xml` or `image/jpeg`.
    pub media_type: String,
    /// Its contents.
    pub data: Vec<u8>,
}

impl Resource {
    /// Whether the resource is an HTML page (a content document).
    #[must_use]
    pub fn is_document(&self) -> bool {
        matches!(
            self.media_type.as_str(),
            "application/xhtml+xml" | "text/html"
        )
    }
}

/// A document in the reading order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpineItem {
    /// The document's path.
    pub path: String,
    /// Whether it is part of the main reading order; `false` for supplements such as pop-up
    /// notes, which readers show only when linked to.
    pub linear: bool,
}

/// A table of contents entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TocLink {
    /// The entry's title, white space collapsed.
    pub title: String,
    /// How deeply it is nested: 0 for the top level.
    pub depth: usize,
    /// The path of the document it leads to.
    pub path: String,
    /// The `id` of the place in the document it leads to, if not its start.
    pub fragment: Option<String>,
}

/// A guide reference: a landmark of the book, such as its cover or the start of its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuideReference {
    /// The kind of landmark, as EPUB 2 guides name them (`cover`, `title-page`, `text`).
    pub kind: String,
    /// The landmark's title.
    pub title: String,
    /// The path of the document it leads to.
    pub path: String,
    /// The `id` of the place in the document it leads to, if not its start.
    pub fragment: Option<String>,
}

/// What ends an XHTML page that [`push_xhtml_start`] started.
pub(crate) const XHTML_END: &str = "</body>\n</html>\n";

/// Start an XHTML page titled `title` in `out`: everything up to and including `<body>`.
pub(crate) fn push_xhtml_start(out: &mut String, title: &str) {
    push_xhtml_head(out, title);
    out.push_str("</head>\n<body>\n");
}

/// Start an XHTML page titled `title` in `out`, up to and including its `<title>`; the rest of
/// the head follows.
pub(crate) fn push_xhtml_head(out: &mut String, title: &str) {
    out.push_str(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<html \
         xmlns=\"http://www.w3.org/1999/xhtml\">\n<head>\n<title>",
    );
    crate::xml::push_text(out, title);
    out.push_str("</title>\n");
}

/// The media type of a file named `path`, guessed from its extension, for manifest items that
/// do not give one; `application/octet-stream` when the extension is unknown.
pub(crate) fn guess_media_type(path: &str) -> &'static str {
    let extension = path
        .rsplit_once('.')
        .map_or("", |(_, extension)| extension)
        .to_ascii_lowercase();
    match extension.as_str() {
        "xhtml" | "xht" | "html" | "htm" => "application/xhtml+xml",
        "css" => "text/css",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ncx" => "application/x-dtbncx+xml",
        "xpgt" => "application/adobe-page-template+xml",
        _ => "application/octet-stream",
    }
}

/// `path` percent-encoded for use as a link (a URL path), leaving `/` and the characters URLs
/// allow as they are.
pub(crate) fn quote(path: &str) -> Cow<'_, str> {
    /// The hexadecimal digits of percent-encoding.
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    /// Whether a byte may appear in a link as it is.
    const fn is_safe(byte: u8) -> bool {
        byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'.'
                    | b'_'
                    | b'~'
                    | b'/'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
                    | b':'
                    | b'@'
            )
    }
    if path.bytes().all(is_safe) {
        return Cow::Borrowed(path);
    }
    let mut quoted = String::with_capacity(path.len() + 8);
    for byte in path.bytes() {
        if is_safe(byte) {
            quoted.push(char::from(byte));
        } else {
            // `>> 4` and `& 0xF` split the byte into its two hexadecimal digits.
            quoted.push('%');
            quoted.push(char::from(HEX[usize::from(byte >> 4)]));
            quoted.push(char::from(HEX[usize::from(byte & 0xF)]));
        }
    }
    Cow::Owned(quoted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_percent_encoded_except_for_safe_characters() {
        assert_eq!(quote("Text/ch1.xhtml"), "Text/ch1.xhtml");
        assert_eq!(
            quote("Text/chapter 1#?.xhtml"),
            "Text/chapter%201%23%3F.xhtml"
        );
        // Each UTF-8 byte of a character is encoded.
        assert_eq!(quote("é.css"), "%C3%A9.css");
    }

    #[test]
    fn media_types_are_guessed_from_extensions() {
        assert_eq!(guess_media_type("a/B.XHTML"), "application/xhtml+xml");
        assert_eq!(guess_media_type("fonts/x.otf"), "font/otf");
        assert_eq!(guess_media_type("README"), "application/octet-stream");
    }

    #[test]
    fn resources_are_found_by_path_and_documents_by_media_type() {
        let page = Resource {
            path: "a.xhtml".to_owned(),
            media_type: "application/xhtml+xml".to_owned(),
            data: Vec::new(),
        };
        let publication = Publication {
            resources: vec![page.clone()],
            ..Publication::default()
        };

        assert_eq!(publication.resource("a.xhtml"), Some(&page));
        assert_eq!(publication.resource("b.xhtml"), None);
        assert!(page.is_document());
    }
}
