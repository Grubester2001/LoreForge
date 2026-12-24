# LoreForge

LoreForge is a native e-book and audiobook library manager written in Rust, inspired by
[Calibre](https://calibre-ebook.com/). It aims to open existing Calibre libraries, and it treats
audiobooks as first-class books: same library, same metadata, same devices.

**Status:** Phase 1 (library core) in progress. `loreforge-core` can read Calibre libraries, edit
every standard metadata field and custom column (keeping book folders and `metadata.opf` backups in
step the way Calibre does, writing backups in the background), add books with duplicate detection,
and search with Calibre's search language, including saved searches, virtual libraries and user
categories, and add books dropped into a watched folder. Phase 2 (metadata) has started:
`loreforge-formats` reads and writes the metadata embedded in EPUB, PDF, MOBI, AZW3, CBZ, FB2, DOCX,
TXTZ and HTMLZ files, and reads CBR comics and the metadata Calibre finds in plain TXT and HTML
books. It also extracts the cover image of EPUB, MOBI, AZW3, CBZ, CBR, CB7, FB2, DOCX, TXTZ and
HTMLZ books, choosing the same picture Calibre does, draws the first page of PDFs as their cover
(and, like Calibre, the first page of EPUBs without a cover picture, with a built-in HTML and CSS
engine), draws covers for books without one, and keeps a folder of cover thumbnails, made in parallel.
`loreforge-sources` downloads metadata and covers from Google Books and Open Library, ranking and
merging the matches the way Calibre does. Books can be edited in bulk, and metadata can be read from
file names with Calibre-style patterns when books are added, together with the metadata and cover
inside each file. Bulk edits include Calibre's search and replace, with regular expressions. Phase 3
(desktop app) has started: the app opens a Calibre library in the background and lists its books
in a sortable, searchable table or a grid of covers, both smooth at 100,000 books, beside a tag
browser of its authors, series, tags and more; the selected book's details show alongside, and
its metadata can be edited. Books are added as background jobs listed in a jobs panel.
Preferences persist between runs, and the main actions have keyboard shortcuts. Phase 4 (e-book
viewer) has started: EPUBs, PDFs and comics open in a reader window, which lays out each EPUB
chapter with a built-in HTML and CSS engine and draws PDF and comic pages to the window's width. The roadmap and checklist live in the shared LoreForge Roadmap & Checklist document.

## Platforms

| Platform | Support |
| --- | --- |
| Windows x86-64 | Required, tested in CI |
| Linux x86-64 | Required, tested in CI |
| Linux ARM64 | Target, tested in CI |

## Building

Requires the Rust toolchain pinned in `rust-toolchain.toml` (installed automatically by `rustup`).

On Debian or Ubuntu, install the windowing, font and speech headers first (reading aloud uses
Speech Dispatcher, whose bindings are generated with libclang):

```sh
sudo apt-get install libxkbcommon-dev libwayland-dev libfontconfig1-dev libspeechd-dev libclang-dev
```

To hear books read aloud, the `speech-dispatcher` service must be installed too (most desktops
have it). On Windows the system's own voices are used.

Then:

```sh
cargo run -p loreforge-gui            # debug build of the desktop app
cargo run -p loreforge-gui -- "C:/Users/me/Calibre Library"  # ...opening a library
cargo build --release -p loreforge-gui # optimized binary: target/release/loreforge(.exe)
```

## Using the app

- **Themes:** View menu: Dark (default), Light, Dark Blue, Gray.
- **Zoom:** Ctrl + scroll wheel, or Ctrl +, Ctrl - and Ctrl 0 to reset.
- **Reading:** select a book with an EPUB, PDF, CBZ, CBR or CB7 and press `V` (or "Read" in the
  details panel). In the reader, scroll or use Page Down, Space and Page Up to move through the
  book, Left and Right for the previous and next chapter (or page), and Home and End for the
  start and end of a chapter. "Contents" shows the table of contents, "Bookmarks" the bookmarks
  ("Add bookmark" saves one where you are), "Highlights" the highlights and their notes, and
  "Find in book" (Ctrl+F) searches an EPUB or a PDF. Drag over an EPUB's or a PDF's text to
  highlight it, add a note or copy it. "Appearance" changes an EPUB's font, line spacing, margins and page colours
  (Sepia, Dark and more), kept for every book with the text size. "Read aloud" reads an EPUB
  with the system's voice from the top of the page, outlining each sentence as it is read. A book opens where you
  stopped reading, the toolbar shows how far through it
  you are, and the details panel shows that too. Bookmarks, highlights and reading progress are
  kept in LoreForge's own database, not in Calibre's.
- **Shortcuts:** `A` adds books, `E` edits the selected book, `V` reads it, Ctrl+F searches,
  Ctrl+G switches between the table and the cover grid, Ctrl+J shows the jobs panel and Ctrl+O
  opens a library.

## Configuration

Copy `.env.example` to `.env` to set local options. `.env` is gitignored and must never hold
committed secrets.

| Variable | Purpose | Default |
| --- | --- | --- |
| `LOREFORGE_LOG` | Log filter in `EnvFilter` syntax, e.g. `debug` or `loreforge_core=trace` | `info` |

Log fields whose names suggest secrets or personal data (password, token, email, ...) are written
as `[REDACTED]`.

## Development

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo bench --workspace
cargo doc --workspace --no-deps --open
```

Round-trip tests against a real Calibre installation are skipped by default. Among other things
they compare adding books by file name pattern with `calibredb add`, and bulk edits with the
same edits made through Calibre's own database calls, and search and replace with the same
searches run through the code of Calibre's bulk metadata editor (both run by `calibre-debug`,
found next to `calibredb`). To run them, point `LOREFORGE_CALIBREDB` at `calibredb`:

```sh
LOREFORGE_CALIBREDB="C:/Program Files/Calibre2/calibredb.exe" \
    cargo test -p loreforge-core --test calibre_roundtrip -- --ignored
```

Calibre allows only one of its programs to use a library at a time, so close Calibre first.

To also check a real library of your own, set `LOREFORGE_REAL_LIBRARY` to its folder. The test
works on a temporary copy and never changes the library itself. It confirms that opening and
reading change nothing, that every book reads as Calibre shows it, and that LoreForge's
`metadata.opf` backups match Calibre's:

```sh
LOREFORGE_CALIBREDB="C:/Program Files/Calibre2/calibredb.exe" \
LOREFORGE_REAL_LIBRARY="C:/Users/me/Calibre Library" \
    cargo test -p loreforge-core --test calibre_roundtrip -- --ignored real_library
```

The EPUB, PDF, MOBI, comic, FB2, DOCX, TXT and HTML metadata tests compare LoreForge with
Calibre's `ebook-meta`, found next to `calibredb`. Set `LOREFORGE_REAL_BOOKS` to a folder of your
own books to check every EPUB and PDF in it as well, and MOBI, AZW3, joint MOBI/KF8, FB2, DOCX,
TXT, TXTZ and HTMLZ files that Calibre's `ebook-convert` makes from each EPUB; the tests work on
temporary copies. The cover tests check that each format's cover matches the one `ebook-meta
--get-cover` saves (for PDFs and drawn EPUB pages, which another renderer draws, the same size
and nearly the same picture), and the import tests compare the metadata read for adding books with
Calibre's `metadata_from_formats` and `calibredb add`:

```sh
LOREFORGE_CALIBREDB="C:/Program Files/Calibre2/calibredb.exe" \
LOREFORGE_REAL_BOOKS="C:/Users/me/Books" \
    cargo test -p loreforge-formats --test calibre_epub --test calibre_pdf \
        --test calibre_mobi --test calibre_comic --test calibre_fb2 \
        --test calibre_docx --test calibre_txt_html --test calibre_covers \
        --test calibre_import -- --ignored --test-threads=1
```

The conversion tests read each of your EPUBs into LoreForge's intermediate form and write it
out again, then check that Calibre reads the same metadata from the rebuilt book as from the
original and that `ebook-convert` turns both into the same text. They also convert plain text
books in each paragraph style, and in Markdown, to EPUB with LoreForge and with Calibre, and
check that Calibre turns both EPUBs into the same paragraphs. Finally they have Calibre make an
AZW3, a joint MOBI/KF8 file, an old MOBI 6 file and HTML from each EPUB, convert those to EPUB
with LoreForge, and check that Calibre turns each EPUB into the same paragraphs as the book it
came from:

```sh
LOREFORGE_CALIBREDB="C:/Program Files/Calibre2/calibredb.exe" \
LOREFORGE_REAL_BOOKS="C:/Users/me/Books" \
    cargo test -p loreforge-formats --test calibre_conversion -- --ignored
```

The metadata download tests compare title case and search words with Calibre's own functions
(through `calibre-debug`, found next to `calibredb`), and compare what LoreForge downloads from
Google Books with what Calibre's `fetch-ebook-metadata` downloads for the same searches. The
last test and `live_sources` need the network:

```sh
LOREFORGE_CALIBREDB="C:/Program Files/Calibre2/calibredb.exe" \
    cargo test -p loreforge-sources --test calibre_text --test calibre_google \
        --test live_sources -- --ignored
```

### Layout

| Path | Contents |
| --- | --- |
| `crates/loreforge-core` | Shared library: Calibre library access, sort rules, logging |
| `crates/loreforge-formats` | Metadata embedded in book files (EPUB, PDF, MOBI/AZW3, CBZ/CBR/CB7, FB2, DOCX, TXT/TXTZ, HTML/HTMLZ), the reader's page layout, and the conversion pipeline (its intermediate form, EPUB output, and EPUB, TXT/Markdown, AZW3, MOBI and HTML input) |
| `crates/loreforge-sources` | Metadata and cover download (Google Books, Open Library) through pluggable sources |
| `apps/loreforge-gui` | Desktop app (`egui`/`eframe`), builds the `loreforge` executable |
| `assets/icons` | App icon: multi-size `.ico` (embedded in the Windows exe) and 256 px PNG |
| `assets/linux` | `.desktop` launcher entry for Linux packaging |

On Linux, install the launcher with the icon named `loreforge`, for example
`assets/icons/loreforge-256.png` to `~/.local/share/icons/hicolor/256x256/apps/loreforge.png`
and `assets/linux/loreforge.desktop` to `~/.local/share/applications/`.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
LoreForge by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.

The `render` feature of `loreforge-formats` (on by default) draws EPUB pages with Blitz and
Vello (MIT or Apache-2.0) and Servo's CSS crates (Stylo, `selectors`, `cssparser` and their
helpers), which are under the [Mozilla Public License 2.0](https://mozilla.org/MPL/2.0/); their
source is published on crates.io. Build with `--no-default-features` to leave them out.

Generated covers are set in Ubuntu Light, taken from the `epaint_default_fonts` crate and
licensed under the [Ubuntu Font Licence 1.0](https://ubuntu.com/legal/font-licence).

CBR comics are read with RARLAB's UnRAR library, built from source by the `unrar-ng` crate (as
Calibre also uses it). UnRAR is freeware under
[its own licence](https://www.rarlab.com/license.htm), which includes:

> UnRAR source code may be used in any software to handle RAR archives without limitations free
> of charge, but cannot be used to develop RAR (WinRAR) compatible archiver and to re-create RAR
> compression algorithm, which is proprietary. Distribution of modified UnRAR source code in
> separate form or as a part of other software is permitted, provided that full text of this
> paragraph, starting from "UnRAR source code" words, is included in license, or in
> documentation if license is not available, and in source code comments of resulting package.
