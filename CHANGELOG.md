# Changelog

All notable changes to LoreForge are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project uses
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Calibre library access in `loreforge-core`: open a library read-write or read-only (newer
  schemas fall back to read-only), load every book with its authors, tags, series, publisher,
  rating, languages, identifiers, description and files, and change every one of those standard
  fields (title, authors, tags, series and index, publisher, rating, languages, identifiers,
  description, publication date).
  Changes follow Calibre's conventions (journal mode untouched, `metadata_dirtied` and
  `last_modified` updated, commas in author names stored as `|`, values no book uses any more
  removed, a zero rating treated as unrated).
- Changing a book's title or first author renames its folder and files the way Calibre does
  (`Author/Title (id)/Title - Author.ext`, ASCII-only, length-limited, safe on Windows). If any
  step fails, completed renames are reversed and the database change is rolled back.
- Every change rewrites the book's `metadata.opf` backup in Calibre's own format, so Calibre's
  `restore_database` can rebuild the library from it (verified against Calibre 9.20).
  `CalibreLibrary::backup_metadata` catches up on books changed elsewhere. Backups include
  custom columns, so `restore_database` brings their values back too, and user categories
  (each with the items the book has, as Calibre writes them).
- `CalibreLibrary::book` loads a single book.
- Custom columns: `CalibreLibrary::custom_columns` lists them, every book carries its values in
  `Book::custom`, and `CalibreLibrary::set_custom` edits them, for every Calibre column type
  (text, lists of text or names, long text, series, choices, whole and decimal numbers, yes/no,
  dates, ratings; composite columns are read-only). Values are checked against the column type
  and an enumeration's choices.
- Add books with `CalibreLibrary::add_books`: files are copied in under Calibre's folder and
  file names, and each book's rows match what `calibredb add` writes (verified against Calibre
  9.20). Originals are never moved or changed, and a failed add leaves no trace.
  Duplicates are found by title and author (ignoring case, accents, punctuation, a leading
  article and author name order) and by identical file contents; they are skipped or added
  anyway, as asked.
- `import::scan_folder` finds books in a folder (optionally with subfolders), grouping files
  with the same name into one book with several formats; `import::guess_from_file_name` reads
  `Title - Author` file names like Calibre. Single-file audiobooks (M4B) are included.
- Calibre-compatible search in `library::search`: `Query::parse` reads Calibre's search
  language (words, `field:value`, `=exact`, `~regex`, `true`/`false`, `<`/`>` comparisons on
  ratings, numbers, sizes and dates such as `today`, `10daysago` or `2024-03`, quoting, `and`,
  `or`, `not` and parentheses) and `search` finds the matching books in parallel. Matching
  ignores case and accents like Calibre, covers every standard field and custom column, and
  returns the same books as `calibredb search` on the queries tested (verified against Calibre
  9.20). Searching 100,000 books takes about 1 to 4 ms.
- Saved searches, virtual libraries and user categories: `CalibreLibrary` reads and changes
  them (`saved_searches`, `set_saved_search`, `virtual_libraries`, `set_virtual_library`,
  `user_categories`, `set_user_categories`), stored exactly as Calibre stores them, and
  `Query::parse_with` with `CalibreLibrary::search_definitions` understands `search:name`,
  `vl:name` and `@category:value` with Calibre's rules (checked against `calibredb search`).
  Large user categories are matched with one set lookup per field, so a 1,000-author category
  searches 100,000 books in about 3.5 ms.
- Automatic adding from a watched folder: `watch::FolderWatcher` reports book files that
  appear in a folder (and those already there) once they have stopped changing, and
  `CalibreLibrary::auto_add` adds them, grouping a book's formats. Removing the originals
  afterwards, as Calibre does, is an option; skipped duplicates and failed files always stay.
  Uses the operating system's change notifications through the `notify` crate.
- `import::group_files` groups any list of files into books the way `scan_folder` does.
- LoreForge-only data lives in a separate `loreforge.db` in the per-user data folder
  (`%LOCALAPPDATA%\LoreForge` on Windows, `~/.local/share/LoreForge` on Linux), keyed by the
  library's id, so Calibre's Check Library never sees an unknown file. It starts with a cache of
  file hashes for duplicate detection.
- Calibre-compatible title and author sort keys, checked against Calibre 9.20's output.
- Typed ids (`BookId`, `AuthorId`, `SeriesId`) and the `Book` record.
- Opt-in round-trip tests against a real Calibre install (`LOREFORGE_CALIBREDB`), and benchmarks
  on a 100,000-book library (loading, duplicate checks, search).
- Phase 1 exit check (`LOREFORGE_REAL_LIBRARY`): on a copy of a real library, opening and
  reading leave every file byte-for-byte unchanged, every book reads as `calibredb list` shows
  it, LoreForge's backups match Calibre's line for line, nothing else in the database changes,
  and `check_library` stays clean.
- Cargo workspace with `loreforge-core` (library) and `loreforge-gui` (desktop app) crates,
  pinned toolchain, and shared lint settings.
- Desktop window with Dark (default), Light, Dark Blue and Gray themes, and Ctrl + scroll-wheel
  zoom.
- The desktop app opens a Calibre library, named on the command line (`loreforge <folder>`) or
  chosen with File > Open Library (the system's folder picker, through `rfd`). The library loads
  on a background thread while the window keeps drawing; the window then shows the library's
  name and book count (also in the status bar), or why it could not be opened.
- The desktop app lists the library's books in a table of Calibre's standard columns (title,
  authors, date added, size, rating, tags, series, publisher, published). Clicking a heading
  sorts by it (dates, sizes and ratings newest or largest first, then the other way on a second
  click; ties keep the previous order), a click selects a book, and the search field narrows the
  list with Calibre's search language as you type, explaining an invalid search. Only the rows
  on screen are laid out, so 100,000 books scroll as smoothly as ten; the status bar shows
  "M of N books" while a search hides some.
- A cover grid beside the table (switch with Table / Grid above the list): each listed book's
  cover with its title beneath, as many to a row as fit, sorted from a menu with a button that
  reverses the order. Covers are decoded into thumbnails on background threads, only for the
  rows on screen and at most 16 at a time, and at most 384 thumbnails are kept, the ones drawn
  longest ago dropped first; books without a cover show their title on a blank one.
- A tag browser beside the book list: authors, languages, series, formats, publishers, ratings,
  tags and identifier types, each with how many books have it, in Calibre's order and closed at
  first. A click on an entry searches for its books (e.g. `authors:"=Frank Herbert"`), a second
  click lists every book again. Open categories are drawn row by row, so a category of tens of
  thousands of authors scrolls smoothly. `loreforge_core::library::categories` counts them on
  every core (19 ms for 100,000 books, done while the library loads).
- A book details panel on the right for the selected book: its cover, title, authors, series,
  tags, rating, formats, publisher, dates, languages, identifiers and description (shown as
  plain text), with an "Edit metadata" button.
- A metadata editor for the selected book: title, authors (separated by `&`), tags, series and
  number, publisher, languages, identifiers (`type:value`), publication date (`YYYY-MM-DD`),
  rating and description. Only the fields changed are saved, together, and the list, tag
  browser and details show the new values at once; a value that cannot be read (a series
  number that is not a number, say) is explained and nothing is saved.
- Background jobs with a jobs panel (the "Jobs: N" button in the status bar): each job shows
  its progress, elapsed time and outcome, can be stopped between steps, and finished jobs can
  be cleared.
- File > Add Books adds books as a job: files differing only in extension make one book, their
  metadata is read on every core, and books already in the library are skipped. The job uses
  its own connection to the library, so the window stays responsive, and the new books appear
  in the list and tag browser when it finishes.
- Preferences are kept between runs in `preferences.json` in the per-user configuration folder
  (`%APPDATA%\LoreForge` on Windows, `~/.config/LoreForge` on Linux): the theme, zoom, table or
  grid view, and the library last open, which opens again at start unless another is named on
  the command line. A missing or damaged file falls back to the defaults.
- Keyboard shortcuts, after Calibre's where it has one: A adds books, E edits the selected
  book's metadata, Up and Down move the selection (scrolling it into view), Ctrl+F goes to the
  search field, Ctrl+O opens a library, Ctrl+G switches between table and grid, and Ctrl+J opens
  the jobs panel. Single-key shortcuts are ignored while typing in a text box; menus show the
  shortcuts beside their items.
- `egui_kittest` tests cover every view of the desktop app (shell, table, grid, tag browser,
  details, editor, jobs panel), including one that draws them all at once in each of the four
  themes with egui's screen-reader check on every frame.
- EPUB title-page covers: an EPUB with no cover picture gets its first page drawn as its cover,
  as Calibre draws it (an A4 window 1240 by 1752 pixels, saved as a JPEG at quality 90), by
  Blitz, a pure-Rust HTML and CSS engine. The page's stylesheets, images and fonts are read from
  the book; like the browser Calibre uses, the page is treated by its extension (XHTML, HTML, an
  SVG image, plain text, or a raster image, which Calibre draws as the empty image viewer).
  Checked against Calibre 9.20 with crafted pages (mean difference per colour channel at most
  1, the text being set in the computer's own fonts) and chapters of real books. Drawing a
  styled title page takes about 26 ms. The `render` feature of `loreforge-formats`, on by
  default, includes the engine (about 18 MB of the release binary); without it such books have
  no cover, as before.
- Search and highlights in PDFs: "Find in book" searches a PDF's text, and each match leads to
  its page, scrolled to its line; dragging over a PDF page's text chooses it to highlight, note
  or copy, as in an EPUB. Text is read from each page as it is drawn, invisible text included
  (the text layer of a scanned page), so pages without text (scans with no text layer, comics)
  simply have none. `PagedBook` gains `has_text`, `page_text` and `search`; `text::FixedText`
  holds a page's characters with their boxes, and finds, chooses and outlines them at any size
  the page is drawn. The search types (`SearchHit`, `Selection`, `TextRect`, `compare_places`)
  move to a new `text` module, still re-exported by `render`. A page's text takes about 1.5
  milliseconds to read, and a 488-page book is searched in about 0.15 seconds on every core.
- Reading aloud: "Read aloud" in the reader speaks an EPUB from the top of the page with the
  system's voice (Windows' speech synthesis, or Speech Dispatcher on Linux), a sentence at a
  time. The sentence being read is outlined and kept in view, and reading goes on into the next
  chapter; "Stop reading" stops it. `LaidOutPage::sentences` splits a page's text into
  `Sentence`s, each with the places where it starts and ends (at full stops, question and
  exclamation marks, ellipses, the ends of paragraphs and headings, and at a space in a very
  long run; hidden text is skipped), from a given place on: about 0.74 milliseconds for a
  300-paragraph chapter.
  Building on Linux now needs `libspeechd-dev` and `libclang-dev`.
- Font, margin and colour controls in the reader: "Appearance" sets an EPUB's typeface (the
  book's own, serif, sans-serif or monospace; code keeps its fixed-width face), line spacing,
  margins at the sides, and page colours (the book's own, Light, Sepia, Dark, Dark Blue or
  Gray), over the book's own styles. These and the text size are kept in the preferences, so
  every book opens the same way. `render::PageStyle` turns the choices into a stylesheet that
  outranks the book's; `LaidOutPage::new` and `epub::Book::lay_out` take one. Laying a
  300-paragraph chapter out in a style takes about 6.2 milliseconds, against 6.1 without.
  The `serde` feature of `loreforge-formats` lets the choices be saved.
- Reading progress: a book opens where reading last stopped, in the chapter and on the line it
  was at, and the reader's toolbar shows how far through the book it is (by each chapter's
  size, and 100% once the end is shown). Where the reader is is saved once the page has stayed
  put for a second and again as the reader closes, in `loreforge.db` with the bookmarks, and the
  library's details panel shows each book's progress ("43% read"). `Annotations` saves and
  reads the `ReadingPosition`, `CalibreLibrary::reading_progress` gives every book's progress
  at once, and `EpubBook::spine_sizes` gives each chapter's size.
- Highlights and notes in the reader: dragging over an EPUB's text chooses it (past the text's
  edge, up to the nearest line), and a popup below it highlights it in yellow, green, blue or
  pink, highlights it and opens a note on it, or copies it (Ctrl+C copies too; Escape lets go).
  Highlights are drawn over the page, and found again at any window or text size; clicking one
  opens its note. "Highlights" lists them in reading order with their notes; choosing one goes
  there, and each note and colour can be changed and each highlight removed. They are kept in
  `loreforge.db` with the bookmarks. `LaidOutPage::select` chooses the text between two points
  and `LaidOutPage::outline_range` outlines a saved range (a rectangle per line, through the
  engine's text layout); `render::compare_places` orders places; `Annotations` adds, lists,
  edits and removes `Highlight`s. A place on a picture within a line of text is now found too.
  Choosing a few lines of text in a 300-paragraph chapter takes about 28 microseconds and
  outlining a highlight about 8.
- Bookmarks in the reader: "Bookmarks" shows them beside the page (where "Contents" shows the
  table of contents), and "Add bookmark" saves one where the reader is, named after the first
  line of text there (or the chapter, or the page of a PDF or comic). Choosing one goes back to
  it; each can be renamed or removed. They are kept in LoreForge's own database (`loreforge.db`,
  not Calibre's), for each format of each book. An EPUB place is kept as the in-document part of
  an EPUB CFI (`/4/2/1:10`), so it is found again at any window or text size; a PDF or comic
  place as how far down its page it is. `CalibreLibrary::annotations` opens a book file's
  `Annotations`, which add, list, rename and remove bookmarks; `LaidOutPage::place_at` finds the
  place at the top of a view and `LaidOutPage::place_offset` where a place is shown, through the
  engine's map between the page's text and the text it lays out; `toc::Anchor::Text` holds a
  place, and `Anchor::encode` and `Anchor::decode` write anchors as text. Finding a place in a
  300-paragraph chapter takes about 22 microseconds, and finding it again about half a
  microsecond.
- Search in the reader: type in "Find in book" (Ctrl+F puts the cursor there) and press Enter
  or Find; the matches are listed beside the page, each with its context under the title of the
  part of the book it is in, and choosing one scrolls to it. Case is ignored, and white space
  matches any run of white space, across elements. `epub::Book::search` searches every page on
  all cores, parsing each but laying none out; `render::search_page` searches one page and
  `LaidOutPage::search_offset` finds the line a match is on. A whole real book is searched in 5
  to 22 ms. PDFs and comics cannot be searched yet. The reader's toolbar wraps onto a second row
  in a narrow window, and its keys do not turn pages while the search box has the cursor.
- Table of contents in the reader: "Contents" shows the book's contents beside the page,
  indented by level, with the entry for the section being read marked; choosing an entry goes
  there (to the anchor inside an EPUB chapter, or the height on a PDF page that the entry names).
  `epub::Book::table_of_contents` reads the EPUB 3 navigation document's `toc` list, falling back
  to the EPUB 2 NCX; `PagedBook::table_of_contents` gives a PDF's outline (its bookmarks),
  following `/Dest` arrays, `/GoTo` actions and named destinations (the catalog's `/Dests` or the
  `/Names` tree), and stopping if the outline's links loop. Entries leading outside the book are
  left out. Checked on real EPUBs and PDFs.
- The reader opens PDFs and comics (CBZ, CBR, CB7) too, a page at a time: each page is drawn
  to the window's width, scrolled down, and turned with Page Down and Page Up at either end, or
  Previous and Next page (or Left and Right). A book in several formats opens in the first of
  EPUB, PDF, CBZ, CBR and CB7. In `loreforge-formats`, the `paged::PagedBook` trait draws a
  book's fixed pages at a given width: `pdf::Document` draws PDF pages with `hayro` (the
  pure-Rust renderer that already drew PDF covers, so no C library and no licence change), and
  `comic::Comic` decodes comic pages in Calibre's natural name order and scales them with
  `fast_image_resize` on several threads. A 1000-pixel-wide page of a real PDF draws in 4 to
  14 ms; a scanned 1988 by 3056 comic page in about 18 ms (70 ms with the `image` crate's
  scaling).
- E-book reader (Phase 4 has started): "Read" in the book details panel, or `V` as in Calibre,
  opens the selected book's EPUB in a window of its own. Each chapter is laid out to fit the
  window by the same HTML and CSS engine that draws title pages, and scrolled through: scroll
  wheel, Page Down or Space and Page Up (turning to the next or previous chapter at either end),
  the arrow keys, Home and End, and Previous and Next chapter (or Left and Right). Text can be
  made larger or smaller. A worker thread lays out and draws the pages, so the window stays
  responsive; it shows the last picture shifted to where the reader has scrolled until the next
  one arrives. Books whose pages are protected by DRM say so instead of opening.
  In `loreforge-formats`, `render::LaidOutPage` lays out any book page in a window and draws any
  part of it, follows links to `#fragment`s, and relays out when the window changes, and
  `epub::Book` opens an EPUB's reading order and lays out its pages. `CalibreLibrary::file_path`
  gives the path of a book's file in a format. Laying out a 300-paragraph chapter takes about
  6.5 ms, relaying it out for a new window size 0.6 ms, and drawing a 1000 by 1400 view of it
  about 67 ms.
- `CalibreLibrary::edit_book` saves a `BookEdit` of any of a book's standard fields in one
  transaction, renaming its folder and rewriting its backup once.
- `loreforge_core::library::listing::Listing`: the sorted, filtered book list behind the table,
  holding positions rather than books and sorting on every core. With 100,000 books a sort takes
  1.2 to 2.9 ms and a search 0.5 ms.
- App icon embedded in the Windows executable along with version information, set as the
  window icon on every platform, and shipped with a Linux `.desktop` entry.
- Structured logging through `tracing`, configured by `LOREFORGE_LOG`, with automatic redaction
  of sensitive fields.
- Criterion benchmarks for the logging path.
- GitHub Actions CI: format, clippy, docs, and tests plus release builds on Windows x86-64,
  Linux x86-64 and Linux ARM64; benchmark baselines on `main`.
- Dual MIT / Apache-2.0 licensing, README and `.env.example`.
- New `loreforge-formats` crate for metadata embedded in book files. EPUB 2 and EPUB 3 are the
  first formats: `epub::read_metadata` reads title, title sort, authors, author sort, tags,
  series and index, publisher, publication date, languages, identifiers, description and rating
  the way Calibre's `ebook-meta` does (dates, author roles, subtitles, refinements, collections,
  ISBN checks; verified against Calibre 9.20 with 31 crafted packages and real EPUBs).
  `epub::write_metadata` replaces those fields in place and keeps everything else in the
  package and the archive unchanged; the file is replaced in one step, so a failed write leaves
  the original intact. `opf::read_metadata` and `opf::write_metadata` work on a package
  document directly.
- Criterion benchmarks for EPUB metadata: reading a package takes about 10 microseconds and
  rewriting the metadata of a 20 MB EPUB about 36 ms.
- PDF metadata: `pdf::read_metadata` reads the information dictionary and the XMP packet and
  combines them the way Calibre's `ebook-meta` does (which source wins by modification date,
  authors split on `&`, "and" and "with", keywords as tags, subject as the first tag, ISBN and
  DOI found in either source, Calibre's own series, rating and sort fields; verified against
  Calibre 9.20 with 22 crafted files and real PDFs). Files with cross-reference tables,
  cross-reference streams, object streams or damaged offsets (rebuilt by scanning) all work, as
  do files encrypted with an empty user password (RC4, AES-128 and AES-256).
  `pdf::write_metadata` appends an incremental update with a new information dictionary and XMP
  packet, so the original bytes and any signatures stay untouched; Calibre reads the result. A
  failed write truncates the file back to its original length.
- `ReadContext` (time zone and today's date for reading dates) now lives at the crate root as
  `loreforge_formats::ReadContext` and is shared by every format.
- `FormatError::Encrypted` for books whose encryption LoreForge cannot open.
- MOBI, AZW and AZW3 metadata: `mobi::read_metadata` reads the EXTH block the way Calibre's
  `ebook-meta` does (full title with HTML entities resolved, "Last, First" authors turned
  around with their author sort, publisher, description, ISBN, subjects, publication date,
  ASIN as the `mobi-asin` identifier, language from EXTH or the header's Windows language id;
  verified against Calibre 9.20 with 29 crafted files and MOBI, AZW3 and joint MOBI/KF8 books
  converted from real EPUBs). `mobi::write_metadata` rebuilds the header record with a new
  EXTH block and title and copies every other record unchanged; unrelated EXTH records (cover
  pointers, Kindle settings) are kept, and in joint files the KF8 header is updated too, which
  Calibre leaves stale. Books with DRM can be read but not changed. Reading takes about
  30 microseconds and rewriting a 20 MB book about 33 ms.
- Comic metadata: `comic::read_metadata` reads the ComicBookInfo document in the archive
  comment of CBZ (ZIP) and CBR (RAR 4 and RAR 5) files the way Calibre's `ebook-meta` does,
  down to which malformed values make Calibre ignore the whole document (verified against
  Calibre 9.20 with 32 crafted archives). `comic::write_metadata` replaces the document in a
  CBZ's comment in place, keeping other keys and non-author credits; only the end of the file
  changes, so a 20 MB archive is updated in about 9 ms. CBR files are read-only, and RAR
  comments that are compressed are reported as unsupported.
- FB2 metadata: `fb2::read_metadata` reads the description of FictionBook files, plain or
  zipped (`.fb2.zip`), the way Calibre's `ebook-meta` does, including its fallbacks to the
  source-title and document sections, its reading of sequence numbers and publication years,
  and its repair of descriptions written `xmlns=""` (verified against Calibre 9.20 with crafted
  documents, Windows-1251 and UTF-16 files, and FB2 files converted from real EPUBs). The text
  encoding comes from a byte-order mark or the XML declaration, else UTF-8 or Windows-1251.
  `fb2::write_metadata` replaces the managed fields inside the description, in schema order and
  with the document's indentation, and leaves everything else in it and the book body as they
  were; the file is saved as UTF-8. Only the start of a book is read to find its metadata, so
  reading a 20 MB book takes about 35 microseconds; rewriting it takes about 20 ms.
- DOCX metadata: `docx::read_metadata` reads a Word document's core and application
  properties the way Calibre's `ebook-meta` does: title, authors (with the author sort Calibre
  derives), tags from both subjects and keywords, the description as comments, languages with
  the document's default style language as fallback, and the company as publisher, finding the
  parts through the package relationships in transitional and strict packages (verified
  against Calibre 9.20 with crafted packages and DOCX files converted from real EPUBs).
  `docx::write_metadata` replaces those properties, keeps every other one, and creates missing
  property parts with their relationships and content types. Reading a 20 MB document takes
  about 75 microseconds and rewriting it about 30 ms.
- TXT and HTML metadata: `txt::read_metadata` reads the title and authors header Calibre
  recognises at the start of a plain text book (a title line, two blank lines and the
  authors), and `html::read_metadata` reads `<meta>` tags, `<title>` and Calibre's
  `<!-- TITLE="..." -->` comments with Calibre's precedence, series `[n]` suffixes, identifier
  schemes, and encoding detection (byte-order mark, XML, `<meta charset>` and `http-equiv`
  declarations, else UTF-8 or Windows-1252), tokenizing the page as a browser would so script
  text is not read as markup. Like Calibre, LoreForge writes no metadata into plain TXT and HTML
  files. Reading takes about 30 microseconds for TXT and 1 ms for HTML, whatever the book's
  size, as only the start is read.
- TXTZ and HTMLZ metadata: `extz::read_metadata` and `extz::write_metadata` read and rewrite the
  archive's OPF document, copying every other entry unchanged (verified against Calibre 9.20
  with crafted files and TXT, TXTZ, HTMLZ and HTML files converted from real EPUBs). Reading a
  20 MB archive takes about 45 microseconds and rewriting it about 40 ms.
- OPF documents in the legacy OPF 1 layout Calibre writes into TXTZ and HTMLZ archives (a root
  `<metadata>`, `<dc-metadata>`, capitalised names and unprefixed `role` and `scheme`) are read
  and written, matching Calibre's lenient reading of them.
- Cover extraction: `read_cover` in the `epub`, `mobi`, `comic`, `fb2`, `docx` and `extz`
  modules returns the cover image Calibre would pick, as a `cover::Cover` whose format is
  sniffed from its bytes (verified byte for byte against Calibre 9.20's `ebook-meta
  --get-cover` with crafted books and the formats converted from real EPUBs).
  - EPUB: the OPF cover (cover-image item, `cover` meta, or an image first in the spine, with
    Calibre's separate rules for EPUB 2 and EPUB 3 packages), else a first page that is just a
    picture (a JPEG, an SVG wrapping one image, or an HTML page with one image and no text). An
    encrypted cover gives none.
  - MOBI and AZW3: the image record named by the EXTH cover offset, re-encoded as a JPEG at most
    1650 x 2200 the way Calibre saves it (a JPEG that already fits is kept as it is).
  - FB2: the coverpage's binary, decoded as leniently as Calibre does.
  - DOCX: the first picture in the document shaped like a cover.
  - CBZ and CBR: the first page in Calibre's natural sort order, skipping `__MACOSX/`. CBR
    pages are decompressed with RARLAB's UnRAR library (through the `unrar-ng` crate), as
    Calibre does.
  - CB7: the first image in the archive's own order, as Calibre takes it (7-Zip archives
    compressed with LZMA, LZMA2, BZip2, Deflate or PPMd, decoded in pure Rust by
    `sevenz-rust2`).
  - TXTZ and HTMLZ: the image the archive's OPF names.
  - PDF: the first page drawn as Calibre draws it with Poppler's `pdftoppm` (the crop box within
    the media box, turned by the page's rotation, at 150 dots per inch, rounding up to whole
    pixels, on white, as a JPEG). Pages are drawn in pure Rust by `hayro`; the pictures have the
    same size as Calibre's and differ from them by 0.2 to 7 levels (of 255) on average, checked
    against crafted and real PDFs. Drawing the cover of a 20 MB PDF takes about 10 ms, most of
    it reading the file.
  Reading a cover from a 20 MB book takes about 0.4 ms for EPUB, 35 microseconds for MOBI,
  0.3 ms for CBZ, 9.5 ms for a stored CBR of 400 pages (UnRAR reads every header twice), 0.5 ms
  for CB7, 4 ms for DOCX and 50 ms for FB2 (the whole file is parsed). EPUB title pages that
  would need rendering are not supported yet.
- Cover generation: `cover::generate::CoverDesign` draws a cover (600 x 800 by default, as
  Calibre's) from a book's title, authors and series in one of four colour themes, picked from
  the title unless chosen. Each text is set as large as fits, wrapped between words, and cut
  short with an ellipsis only when it cannot fit; the typeface is Ubuntu Light (Latin, Greek and
  Cyrillic). Drawing a cover takes about 7.5 ms.
- `Cover::to_jpeg` converts a cover the way Calibre converts a new library cover (JPEGs kept as
  they are, other images saved as JPEG at quality 90 on white).
- Library covers: `CalibreLibrary::set_cover`, `remove_cover` and `cover_path` store, delete and
  locate a book's `cover.jpg`, keeping `has_cover`, `last_modified` and the `metadata.opf`
  backup in step (verified against Calibre 9.20's `calibredb set_metadata --field cover:`, and
  clean under `check_library`). `COVER_FILE` names the file, and `LibraryError::NotJpeg` refuses
  anything but a JPEG.
- Cover thumbnails: `thumbnail::ThumbnailCache` keeps one small JPEG per book, made on every
  processor core with rayon. Each thumbnail records the cover and size it was made from, so a
  changed cover or thumbnail size is remade without any index file, and `refresh` deletes the
  thumbnails of books that are gone. Making 64 thumbnails of 1200 x 1800 covers takes about
  90 ms; checking that 64 are current takes about 0.6 ms.
- Metadata download in the new `loreforge-sources` crate. `MetadataDownloader::identify` asks
  every source at once, gives the others 30 seconds after the first answer, ranks each source's
  matches and merges them the way Calibre does: by ISBN first, then by title and authors.
  Fields are combined with Calibre's rules (shortest title and publisher, longest author list
  and description, earliest date, all identifiers). Then come Calibre's last touches: title
  case for English titles and tags, author capitals, NFC text and at most 20 tags.
  `download_cover` takes the largest cover, preferring Google's.
  Sources implement the `MetadataSource` trait over an `HttpClient`, so they can be tested
  without the network. Built in:
  - `google::Google` follows Calibre's Google Books source. It matches every field Calibre's
    `fetch-ebook-metadata` returns, descriptions included, for ISBN, English and Russian
    title/author searches (checked live against Calibre 9.20).
  - `openlibrary::OpenLibrary` searches Open Library by ISBN or title and author, reads work
    descriptions, and downloads covers by ISBN or edition.
  - `text` reproduces Calibre's `titlecase`, author capitals and search words; checked against
    Calibre's own functions on 32 titles and 20 author lists.
  Identifying a book from 25 recorded matches across both sources takes about 0.75 ms.
- `loreforge-formats` now exposes the helpers the sources use: `dates::parse_date`,
  `values::language_code` and `check_isbn`, `entities::replace_entities` and the `tree` XML
  reader.
- File name patterns: `import::FileNamePattern` reads metadata from file names with a regular
  expression of named groups, as Calibre's "Read metadata from file name" pattern does:
  `title`, `author`, `series`, `series_index`, `isbn`, `publisher`, `published` and
  `comments`. Optionally, it swaps author names written surname first. Names the pattern does
  not match fall back to `Title - Author`, and dates without a time of day are read as
  Calibre's `parse_only_date` reads them. `NewBook` now carries the series, series number,
  publisher, publication date, ISBN and description, and `add_books` stores them. Checked
  against `calibredb add` with the same pattern.
- Bulk metadata editing: `CalibreLibrary::bulk_edit` applies a `BulkEdit` to many books in
  one transaction, as Calibre's "Edit metadata in bulk" dialog does. It can swap title and
  author, change title case (title case, capitalize, upper, lower, swap), and set authors,
  rating, publisher, publication date, description and languages. Series can be set or
  cleared, with automatic numbering after the highest number in the series or from a chosen
  start and step. Tags can be added or removed (ignoring case), or all removed. Books whose
  title or first author changes are renamed on disk; on any failure nothing changes and
  renamed folders move back. Checked against the same edits made through Calibre's own
  database calls, including the `metadata.opf` backups and a clean `check_library`.
  Tagging 1,000 books and untagging them again takes about 0.56 s, or 0.64 s including the
  time to finish writing their backups.
- Search and replace in bulk edits: `BulkEdit::search_replace` takes a `SearchReplace`, built
  with `SearchReplace::characters` or `SearchReplace::regex`, as in Calibre's "Search & replace"
  tab. It searches the title, title sort, authors, author sort, tags, series, publisher,
  description, languages, one identifier or all identifiers (values of tags, authors and
  languages one at a time), with or without matching case, replaces with Python's `\1` and
  `\g<name>` syntax, and can change the case of what it puts in. A regular expression search
  can write its result to another field (including one identifier or the rating), replacing it
  or added before or after it, split into values or kept whole. It runs after the edit's other
  changes, in the same transaction. Checked against the same searches run through Calibre's
  own bulk editor code. Searching 1,000 books (twice) takes about 0.56 s.
- Adding books reads each file's own metadata and cover, as Calibre does:
  `loreforge_formats::import::read_book` combines a book's file name with the metadata of each
  of its formats, in Calibre's order of format priority (an EPUB beats a PDF, which beats an
  HTML file), merging tags and identifiers, and keeps the largest cover. An OPF file beside the
  book that Calibre wrote stands for the whole book; one it did not write is ignored. `read_books`
  and `scan_folder` read many books in parallel (100 books in about 11 ms). Checked against
  Calibre's `metadata_from_formats` and against `calibredb add` on the same folders.
  `CalibreLibrary::add_books` now stores what was read: tags, languages, rating, identifiers,
  description, title and author sorts, and the cover.
- `import::group_paths` groups files into books by name, and `import::list_files` lists the
  files in a folder, so other crates can read books their own way.
- `tree::Element::attributes` lists an element's attributes.
- `loreforge_core::text` (author list splitting, Calibre's title case, capitalize, swap case)
  and `loreforge_core::dates` (Calibre's date reading), shared by every crate.
- `FormatError::Image` for images that cannot be decoded or re-encoded.
- `FormatError::Unsupported` for format features LoreForge cannot handle.
- `FormatError::Archive` for RAR and 7-Zip archives that cannot be read.
- Criterion benchmarks for PDF metadata: reading a 20 MB PDF with 2,000 pages takes about
  0.2 ms and writing an update about 30 ms (most of it flushing the file to disk).
- The conversion pipeline's intermediate form, `convert::Publication` (like Calibre's OEB
  book): every file of a book with its media type, the spine with non-linear pages marked, the
  table of contents, the guide, the cover, the metadata and the book's unique identifier.
  `epub::read_publication` reads an EPUB 2 or 3 into one, decompressing its files in parallel,
  restoring IDPF and Adobe obfuscated fonts and refusing books protected by DRM.
  `epub::write_publication` writes one as an EPUB 2 laid out as Calibre's EPUB output lays one
  out (uncompressed `mimetype` first, package and NCX at the root, every file at its path,
  pictures stored and text deflated, compressed in parallel). Calibre reads the same metadata
  from rebuilt real EPUBs as from the originals and converts both to the same text. Reading a
  20 MB EPUB takes about 7.5 ms and writing it about 2.7 ms.
- Plain text and Markdown books convert: `txt::read_publication` reads a TXT (or `.md`) book into
  a `Publication` as Calibre's TXT input does. Paragraphs are found the way the book marks them
  (blank lines, one per line, indents, or hand-wrapped lines with no marks, detected as Calibre
  detects them); Calibre's heuristic formatting turns chapter headings into headings that start
  a page and fill the table of contents, centres scene breaks, marks `*`, `_`, `/` and `~`
  italics and makes quotes, dashes and ellipses typographic; books with five or more Markdown
  marks (Calibre's test) are read as CommonMark. Calibre turns LoreForge's EPUB and its own into
  the same paragraphs for books in every style. A 20 MB book converts in about 94 ms, its
  paragraphs and pages made on every core.
- AZW3 books convert: `mobi::read_publication` reads a KF8 book (an AZW3, or the KF8 half of a
  joint MOBI/KF8 file) into a `Publication`. Its Palm DOC compressed text is decompressed on every
  core; pages are put together from the skeleton and fragment indexes, the table of contents
  keeps its nesting from the NCX index, and the guide, cover, pictures, fonts (obfuscation undone,
  then inflated), style sheets and SVG flows are kept. `kindle:pos`, `kindle:embed` and
  `kindle:flow` links become ordinary links, giving the element a link leads to an id where it
  has none, and KF8's `aid` attributes are dropped, all in one pass over each page. Books
  protected by DRM are refused. Calibre turns the EPUB LoreForge writes from each AZW3 and
  joint MOBI Calibre makes from real books into the same paragraphs as the Kindle book itself.
  A 20 MB AZW3 reads in about 24 ms. Damaged files give an error or a partial book, never a
  crash, a hang or an outsized allocation.
- Older MOBI books convert: `mobi::read_publication` also reads MOBI 6 books (those without a
  KF8 part). The text is split into pages at its page breaks (pages with nothing to show merge
  into the one before), `filepos` links and the guide's positions become links to `fileposN`
  ids (Calibre's names), `recindex` pictures become ordinary images, and the Mobipocket markup
  is made well-formed XHTML: unquoted attributes and unclosed paragraphs repaired, `mbp:` markup
  dropped, and `height`, `width`, `align` and `<font>` turned into styles as Calibre turns them.
  The table of contents comes from the NCX index, or from the contents page the guide names.
  HUFF/CDIC compressed text, which Amazon's own tools write, is now decompressed too, for KF8
  books as well, with the dictionary expanded once so every record decompresses on its own
  core. Calibre turns the EPUB LoreForge writes from each MOBI 6 book Calibre makes from real
  books into the same paragraphs as the MOBI book. A 20 MB MOBI 6 book with HUFF/CDIC text reads
  in about 30 ms; damaged files give an error or a partial book, never a crash or a hang.
- HTML books convert: `html::read_publication` reads an HTML document and the documents it
  links to, up to five levels deep, into a `Publication`, in the depth-first order Calibre
  gives them (a document one level further is kept, outside the spine). Pictures, style sheets,
  the files style sheets import or name with `url()`, and other linked files are gathered;
  files keep their folders relative to the one that holds them all, and a link spelled unlike
  its file (other letter case, say) is rewritten. Each document becomes well-formed XHTML with
  its title, style sheets, `<style>` blocks and body attributes kept, scripts dropped and
  `<a name>` anchors given ids, through the tag soup converter MOBI 6 reading now shares.
  Documents are read and converted on every core, and a page's links are looked up on every
  core too. Calibre turns the EPUB LoreForge writes from HTML Calibre makes of real books into
  the same paragraphs as the HTML. A 20 MB book of 200 linked chapters reads in about 34 ms.
  The table of contents is left to structure detection, which is still to come.

### Changed
- XML escaping finds the characters to escape with `memchr`, many bytes at a time, when the
  text has no control characters to drop, which makes every conversion's pages faster to
  write.

- PDF covers of pages more than 65,532 pixels long are shrunk to that length: the rasterizer
  panics when drawing at the edge of a 65,535-pixel picture.
- Rendered pages are rasterized on several threads (Vello's `multithreading` feature): a page of
  text draws about a third faster, and a title-page cover takes about 23 ms instead of 26 ms.
- Covers are saved as JPEG with the `jpeg-encoder` crate, which uses vector instructions where
  the processor has them: drawing a generated cover is about 40% faster and a PDF cover about
  15% faster.
- `import::scan_folder` and `import::group_files` take the `FileNamePattern` to read file
  names with; `import::guess_from_file_name` is replaced by `FileNamePattern::read`.
  `AutoAddOptions` holds the pattern too, so `CalibreLibrary::auto_add` takes the options by
  reference.
- `Book::identifiers` is an `IndexMap` in the library's order, so `metadata.opf` backups list
  identifiers in the order Calibre writes them; changing an identifier keeps its place.
- Languages given to `set_languages`, bulk edits and added books are read as Calibre reads
  them: two-letter codes and English names such as "German" become ISO 639-3 codes, and
  unknown languages are dropped. `language_code` moved from `loreforge_formats::values` to
  `loreforge_core::text` (it is still re-exported there).
- Giving a book a tag, series, publisher or author that differs from an existing one only in
  letter case renames it for every book, as Calibre does, and marks those books changed.
- `NewBook` holds every field a book file can give: title and author sorts, tags, languages,
  rating, identifiers (in place of `isbn`) and a JPEG cover. It derives `Default`, so a book can
  be built with `..NewBook::default()`.
- `loreforge_formats::dates` moved to `loreforge_core::dates`, and title case moved from
  `loreforge_sources::text` to `loreforge_core::text`.
- `metadata.opf` backups are written in the background, as Calibre writes them: a change
  returns once its backups are rendered (about 15 ms for 1,000 books, in one transaction and in
  parallel), and a background thread writes the files in parallel. A book stays marked as
  changed until its backup is on disk, and keeps the mark if it changed again meanwhile.
  `CalibreLibrary::flush_backups` waits for the writes; closing the library waits too, and
  renaming books waits first so no backup lands in a folder being moved.
- Bulk edits and backups load all the books they need in one query.

### Fixed

- EPUB 2 packages read an identifier written without a scheme as the book's ISBN when it is a
  valid one (with or without a `urn:isbn:` prefix), unless another identifier names its scheme
  as ISBN, as Calibre does.
- Scrolling through an EPUB chapter no longer smears the page: the renderer kept the drawing
  commands of every earlier view and painted the new one over them all. It is now reset before
  each view, which also makes drawing a view about 20 times faster.
- Searches for identifiers follow Calibre: a leading `=` or `~` tests the identifier's type
  (exactly or by regular expression; by substring without one) and the value has its own
  `=`, `~`, `true` or `false`, a substring by default. So `identifiers:"=isbn:"` finds every
  book with an ISBN and `identifiers:isb:` matches the isbn type, where both found nothing.
- Ratings are searched in whole stars as in Calibre, so `rating:4` also finds books rated four
  and a half, and `rating:>4` does not.
- Author sorts skip bracketed text (`[...]`, `{...}` and nested brackets as well as
  parentheses) and keep names with fewer than two words outside brackets as they are, as
  Calibre does.
- `&` in an author name is stored as `;`, as Calibre stores it, because `&` separates authors.
- A change of title that only changes letter case now updates the title sort. Calibre's
  trigger compares titles ignoring case, so LoreForge now sets the sort itself, as Calibre
  does.
- Authors read from file names are now also split on "and" and "with", as Calibre splits
  them.

- Writing OPF metadata into a package without a `unique-identifier` now replaces identifiers
  that have no `id`; they were kept as if they were the package's unique identifier.

- The Calibre comparison tests now tell a real English language from Calibre's placeholder by
  the summary `ebook-meta` prints, and accept file names with underscores as Calibre's stand-in
  title.
- Languages written as English names (`English`, `french`) are understood, as Calibre does.
- EPUB 3 authors now match Calibre: creators with the `aut` role win over creators with no role
  (roles compared without regard to case), editors count only when marked by a refinement,
  duplicate creators are listed once, and author names are split on "and" and "with" as well as
  `&`.

- Local dates and times used the UTC offset instead of the system time zone, because `jiff`
  was built without system time-zone support.

- Loading books reads from one database snapshot, so a write by Calibre in the middle of a load
  can no longer produce a half-updated book; this also makes loading one book about 7 times
  faster.
- The CI benchmark job no longer runs unit-test targets, which rejected criterion's
  `--save-baseline` option.
