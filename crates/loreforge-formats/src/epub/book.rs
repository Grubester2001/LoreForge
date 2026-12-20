//! An EPUB opened for reading: its spine (the pages in reading order) and the pages laid out for
//! the screen.

use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::Path;

use rayon::prelude::*;
use zip::ZipArchive;

use super::cover::{OBFUSCATION_ALGORITHMS, encryption_entries};
use super::toc::{Link, nav_links, ncx_links};
use super::{entry_text, package_path};
use crate::FormatError;
use crate::archive::entry_bytes;
use crate::cover::opf::Lenient;
use crate::cover::{folder_of, resolve};
use crate::render::{LaidOutPage, PageStyle, SearchHit, Window, search_page};
use crate::toc::{Anchor, Location, TocEntry};
use crate::tree::{Element, parse_root};

/// An EPUB opened for reading.
///
/// The archive stays open, so pages and the pictures and stylesheets they use are read as they
/// are needed. It is generic over the reader (`R`) so tests can read a book from memory; books on
/// disk are `Book<BufReader<File>>`, made by [`Book::open`].
#[derive(Debug)]
pub struct Book<R> {
    /// The book's ZIP archive.
    archive: ZipArchive<R>,
    /// The archive names of the spine's pages, in reading order.
    spine: Vec<String>,
    /// The archive name of the EPUB 3 navigation document, if the package names one.
    nav: Option<String>,
    /// The archive name of the EPUB 2 NCX table of contents, if the package names one.
    ncx: Option<String>,
}

impl Book<BufReader<File>> {
    /// Open the EPUB at `path` for reading.
    ///
    /// # Errors
    ///
    /// [`FormatError::Io`] or [`FormatError::Zip`] if the file cannot be read as a ZIP archive,
    /// [`FormatError::Invalid`] if it lacks a container or package document or its spine is
    /// empty, [`FormatError::Xml`] if the package document is malformed, and
    /// [`FormatError::Encrypted`] if its pages are encrypted (DRM).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use loreforge_formats::epub::Book;
    /// use loreforge_formats::render::{PageStyle, Window};
    ///
    /// let mut book = Book::open("Dune.epub".as_ref())?;
    /// let window = Window { width: 800, height: 1000, scale: 1.25 };
    /// let mut first = book.lay_out(0, window, &PageStyle::default())?;
    /// let picture = first.draw(0);
    /// # Ok::<(), loreforge_formats::FormatError>(())
    /// ```
    pub fn open(path: &Path) -> Result<Self, FormatError> {
        Self::from_reader(BufReader::new(File::open(path)?))
    }
}

impl<R: Read + Seek> Book<R> {
    /// Open the EPUB read by `reader`.
    ///
    /// # Errors
    ///
    /// As [`Book::open`].
    pub fn from_reader(reader: R) -> Result<Self, FormatError> {
        let mut archive = ZipArchive::new(reader)?;
        let package_path = package_path(&mut archive)?;
        let package = entry_text(&mut archive, &package_path)?;
        let root = parse_root(&package, "the OPF package")?;
        let base = folder_of(&package_path);
        let package = Lenient::new(&root);
        let nav = package.nav_link().and_then(|link| resolve(base, link));
        let ncx = package.ncx_link().and_then(|link| resolve(base, link));
        let spine: Vec<String> = package
            .spine_links()
            .into_iter()
            .filter_map(|link| resolve(base, link))
            .collect();
        if spine.is_empty() {
            return Err(FormatError::Invalid {
                format: "EPUB",
                reason: "the spine lists no pages",
            });
        }
        let encrypted = encryption_entries(&mut archive)?;
        let is_protected = spine.iter().any(|page| {
            encrypted.iter().any(|(uri, algorithm)| {
                uri == page && !OBFUSCATION_ALGORITHMS.contains(&algorithm.as_str())
            })
        });
        if is_protected {
            return Err(FormatError::Encrypted {
                reason: "the book's pages are protected by DRM",
            });
        }
        Ok(Self {
            archive,
            spine,
            nav,
            ncx,
        })
    }

    /// The archive names of the book's pages, in reading order.
    #[must_use]
    pub fn spine(&self) -> &[String] {
        &self.spine
    }

    /// The size in bytes of each page of the spine, uncompressed, in reading order (0 for a
    /// page missing from the archive): a measure of how much of the book each page is.
    #[must_use]
    pub fn spine_sizes(&mut self) -> Vec<u64> {
        // Only each entry's header is read, not its contents.
        let archive = &mut self.archive;
        self.spine
            .iter()
            .map(|name| archive.by_name(name).map_or(0, |entry| entry.size()))
            .collect()
    }

    /// The position in the spine of the page named `name`, as a link inside the book names it
    /// (resolved to an archive name, without a `#fragment`).
    #[must_use]
    pub fn spine_index(&self, name: &str) -> Option<usize> {
        self.spine.iter().position(|page| page == name)
    }

    /// The book's table of contents: its EPUB 3 navigation document's `toc` list, else (if it
    /// has none, or the list is empty) its EPUB 2 NCX navigation map. Entries leading to pages
    /// outside the spine are left out; an unreadable table of contents reads as empty, so the
    /// book can still be read.
    pub fn table_of_contents(&mut self) -> Vec<TocEntry> {
        let mut links = read_links(&mut self.archive, self.nav.as_deref(), nav_links);
        if links.is_empty() {
            links = read_links(&mut self.archive, self.ncx.as_deref(), ncx_links);
        }
        links
            .into_iter()
            .filter_map(|link| {
                Some(TocEntry {
                    location: Location {
                        section: self.spine_index(&link.page)?,
                        anchor: link.fragment.map_or(Anchor::Top, Anchor::Fragment),
                    },
                    title: link.title,
                    depth: link.depth,
                })
            })
            .collect()
    }

    /// The matches of `query` in the book's pages, in reading order (see
    /// [`crate::render::search_page`] for how text is matched). Pages missing from the archive
    /// are skipped. The pages are read one after another, then searched on every core.
    ///
    /// # Errors
    ///
    /// [`FormatError::Zip`] or [`FormatError::Io`] if an entry cannot be read.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use loreforge_formats::epub::Book;
    ///
    /// let mut book = Book::open("Dune.epub".as_ref())?;
    /// for hit in book.search("spice")? {
    ///     println!("page {}: {}", hit.section + 1, hit.snippet);
    /// }
    /// # Ok::<(), loreforge_formats::FormatError>(())
    /// ```
    pub fn search(&mut self, query: &str) -> Result<Vec<SearchHit>, FormatError> {
        let mut pages = Vec::with_capacity(self.spine.len());
        for (section, name) in self.spine.iter().enumerate() {
            if let Some(page) = entry_bytes(&mut self.archive, name)? {
                pages.push((section, name.as_str(), page));
            }
        }
        // `par_iter` spreads the pages over rayon's threads; `collect` keeps their order.
        Ok(pages
            .par_iter()
            .flat_map_iter(|(section, name, page)| search_page(page, name, query, *section))
            .collect())
    }

    /// The page at `index` in the spine, laid out in `window` with the stylesheets, pictures and
    /// fonts it uses, and styled with `style` over them.
    ///
    /// # Errors
    ///
    /// [`FormatError::Invalid`] if `index` is past the end of the spine or the page is missing
    /// from the archive, [`FormatError::Zip`] or [`FormatError::Io`] if an entry cannot be read.
    pub fn lay_out(
        &mut self,
        index: usize,
        window: Window,
        style: &PageStyle,
    ) -> Result<LaidOutPage, FormatError> {
        let missing = FormatError::Invalid {
            format: "EPUB",
            reason: "a page in the spine is missing",
        };
        let name = self.spine.get(index).ok_or(FormatError::Invalid {
            format: "EPUB",
            reason: "there is no page at that position in the spine",
        })?;
        let page = entry_bytes(&mut self.archive, name)?.ok_or(missing)?;
        // Split borrows: the loader borrows the archive while `name` borrows the spine.
        let archive = &mut self.archive;
        LaidOutPage::new(&page, name, window, style, |entry| {
            entry_bytes(archive, entry)
        })
    }
}

/// The table of contents links in the archive entry at `path`, read by `parse`; none if there is
/// no such entry or it cannot be parsed.
fn read_links<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    path: Option<&str>,
    parse: fn(&Element, &str) -> Vec<Link>,
) -> Vec<Link> {
    let Some(path) = path else {
        return Vec::new();
    };
    entry_text(archive, path)
        .ok()
        .and_then(|text| parse_root(&text, "the table of contents").ok())
        .map_or_else(Vec::new, |root| parse(&root.element, path))
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write as _};

    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::*;

    const CONTAINER: &[u8] = br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#;

    /// An EPUB whose package has `manifest` items and `spine` references, with `entries`.
    fn book(manifest: &str, spine: &str, entries: &[(&str, &[u8])]) -> Vec<u8> {
        let package = format!(
            r#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0"><metadata/><manifest>{manifest}</manifest><spine>{spine}</spine></package>"#
        );
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let all = [
            ("META-INF/container.xml", CONTAINER),
            ("OEBPS/content.opf", package.as_bytes()),
        ];
        for (name, data) in all.iter().chain(entries) {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .expect("entry");
            writer.write_all(data).expect("entry data");
        }
        writer.finish().expect("finish").into_inner()
    }

    const MANIFEST: &str = r#"<item id="a" href="text/one.xhtml" media-type="application/xhtml+xml"/><item id="b" href="text/my%20two.xhtml" media-type="application/xhtml+xml"/><item id="s" href="style.css" media-type="text/css"/>"#;
    const PAGE: &[u8] = br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><link rel="stylesheet" href="../style.css"/></head><body><p>Text</p></body></html>"#;

    #[test]
    fn the_spine_lists_pages_in_reading_order() {
        let data = book(
            MANIFEST,
            r#"<itemref idref="b"/><itemref idref="missing"/><itemref idref="a"/>"#,
            &[
                ("OEBPS/text/one.xhtml", PAGE),
                ("OEBPS/text/my two.xhtml", PAGE),
            ],
        );
        let book = Book::from_reader(Cursor::new(data)).expect("a book");
        assert_eq!(
            book.spine(),
            ["OEBPS/text/my two.xhtml", "OEBPS/text/one.xhtml"]
        );
        assert_eq!(book.spine_index("OEBPS/text/one.xhtml"), Some(1));
        assert_eq!(book.spine_index("OEBPS/style.css"), None);
    }

    #[test]
    fn page_sizes_are_their_uncompressed_lengths() {
        let long = b"<html><body><p>Much more text than the other page</p></body></html>";
        let data = book(
            MANIFEST,
            r#"<itemref idref="a"/><itemref idref="b"/>"#,
            &[
                ("OEBPS/text/one.xhtml", PAGE),
                ("OEBPS/text/my two.xhtml", long),
            ],
        );
        let mut book = Book::from_reader(Cursor::new(data)).expect("a book");

        assert_eq!(book.spine_sizes(), [PAGE.len() as u64, long.len() as u64]);
    }

    #[test]
    fn pages_are_laid_out_with_the_books_stylesheets() {
        let style: &[u8] = b"body { margin: 0; background: #0000ff }";
        let data = book(
            MANIFEST,
            r#"<itemref idref="a"/>"#,
            &[("OEBPS/text/one.xhtml", PAGE), ("OEBPS/style.css", style)],
        );
        let mut book = Book::from_reader(Cursor::new(data)).expect("a book");
        let window = Window {
            width: 200,
            height: 100,
            scale: 1.0,
        };
        let mut page = book
            .lay_out(0, window, &PageStyle::default())
            .expect("laid out");
        assert_eq!(page.draw(0).get_pixel(100, 90).0, [0, 0, 255]);
        assert!(matches!(
            book.lay_out(1, window, &PageStyle::default()),
            Err(FormatError::Invalid { .. })
        ));
    }

    #[test]
    fn a_missing_page_is_an_error_not_a_blank() {
        let data = book(MANIFEST, r#"<itemref idref="a"/>"#, &[]);
        let mut book = Book::from_reader(Cursor::new(data)).expect("a book");
        let window = Window {
            width: 10,
            height: 10,
            scale: 1.0,
        };
        assert!(matches!(
            book.lay_out(0, window, &PageStyle::default()),
            Err(FormatError::Invalid { .. })
        ));
    }

    #[test]
    fn books_without_pages_or_with_drm_are_refused() {
        let empty = book(MANIFEST, "", &[]);
        assert!(matches!(
            Book::from_reader(Cursor::new(empty)),
            Err(FormatError::Invalid { .. })
        ));
        let listing = |algorithm: &str| {
            format!(
                r#"<encryption xmlns:enc="http://www.w3.org/2001/04/xmlenc#"><enc:EncryptedData><enc:EncryptionMethod Algorithm="{algorithm}"/><enc:CipherData><enc:CipherReference URI="OEBPS/text/one.xhtml"/></enc:CipherData></enc:EncryptedData></encryption>"#
            )
        };
        let drm = listing("http://www.w3.org/2001/04/xmlenc#aes128-cbc");
        let protected = book(
            MANIFEST,
            r#"<itemref idref="a"/>"#,
            &[
                ("OEBPS/text/one.xhtml", PAGE),
                ("META-INF/encryption.xml", drm.as_bytes()),
            ],
        );
        assert!(matches!(
            Book::from_reader(Cursor::new(protected)),
            Err(FormatError::Encrypted { .. })
        ));
        let fonts = listing("http://www.idpf.org/2008/embedding");
        let obfuscated = book(
            MANIFEST,
            r#"<itemref idref="a"/>"#,
            &[
                ("OEBPS/text/one.xhtml", PAGE),
                ("META-INF/encryption.xml", fonts.as_bytes()),
            ],
        );
        assert!(Book::from_reader(Cursor::new(obfuscated)).is_ok());
    }

    #[test]
    fn the_table_of_contents_prefers_the_navigation_document() {
        const NAV: &[u8] = br#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body><nav epub:type="toc"><ol><li><a href="text/one.xhtml">One</a><ol><li><a href="text/my%20two.xhtml#end">Two</a></li><li><a href="text/gone.xhtml">Gone</a></li></ol></li></ol></nav></body></html>"#;
        const NCX: &[u8] = br#"<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/"><navMap><navPoint><navLabel><text>From the NCX</text></navLabel><content src="text/one.xhtml"/></navPoint></navMap></ncx>"#;
        let manifest = format!(
            r#"{MANIFEST}<item id="nav" href="nav.xhtml" properties="nav" media-type="application/xhtml+xml"/><item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>"#
        );
        let spine = r#"<itemref idref="a"/><itemref idref="b"/>"#;
        let pages: [(&str, &[u8]); 2] = [
            ("OEBPS/text/one.xhtml", PAGE),
            ("OEBPS/text/my two.xhtml", PAGE),
        ];
        let with = |extra: &[(&'static str, &'static [u8])]| {
            let entries: Vec<(&str, &[u8])> = pages.iter().chain(extra).copied().collect();
            Book::from_reader(Cursor::new(book(&manifest, spine, &entries))).expect("a book")
        };

        let entries = with(&[("OEBPS/nav.xhtml", NAV), ("OEBPS/toc.ncx", NCX)]).table_of_contents();
        assert_eq!(
            entries,
            [
                TocEntry {
                    title: "One".to_owned(),
                    depth: 0,
                    location: Location {
                        section: 0,
                        anchor: Anchor::Top
                    },
                },
                TocEntry {
                    title: "Two".to_owned(),
                    depth: 1,
                    location: Location {
                        section: 1,
                        anchor: Anchor::Fragment("end".to_owned())
                    },
                },
            ],
            "the page missing from the spine is left out"
        );

        let entries = with(&[("OEBPS/toc.ncx", NCX)]).table_of_contents();
        assert_eq!(
            entries.len(),
            1,
            "without the navigation document, the NCX is read"
        );
        assert_eq!(entries[0].title, "From the NCX");

        assert_eq!(with(&[]).table_of_contents(), [], "neither can be read");
    }

    #[test]
    fn the_whole_book_is_searched_in_reading_order() {
        let second: &[u8] = b"<html xmlns=\"http://www.w3.org/1999/xhtml\"><body><p>More text, more TEXT</p></body></html>";
        let data = book(
            MANIFEST,
            r#"<itemref idref="b"/><itemref idref="a"/>"#,
            &[
                ("OEBPS/text/one.xhtml", PAGE),
                ("OEBPS/text/my two.xhtml", second),
            ],
        );
        let mut book = Book::from_reader(Cursor::new(data)).expect("a book");

        let hits = book.search("text").expect("searched");

        let found: Vec<(usize, usize)> = hits
            .iter()
            .map(|hit| (hit.section, hit.occurrence))
            .collect();
        assert_eq!(found, [(0, 0), (0, 1), (1, 0)]);
        assert_eq!(hits[2].snippet, "Text");
    }
}
