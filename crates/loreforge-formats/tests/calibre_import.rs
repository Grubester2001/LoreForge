//! Compares reading books for adding with Calibre: the metadata Calibre's
//! `metadata_from_formats` gives for each book's files (run through `calibre-debug`), and what
//! `calibredb add` stores, against `loreforge_formats::import` and `add_books`.
//!
//! Ignored by default because it needs Calibre. Run with:
//!
//! ```sh
//! LOREFORGE_CALIBREDB="C:/Program Files/Calibre2/calibredb.exe" \
//!     cargo test -p loreforge-formats --test calibre_import -- --ignored
//! ```
//!
//! With `LOREFORGE_REAL_BOOKS` set, copies of the EPUBs in that folder are read as well.

mod common;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::{calibre_tool, files_below};
use loreforge_core::library::calibre::{AddOutcome, CalibreLibrary, Duplicates, OpenMode};
use loreforge_core::library::import::{FileNamePattern, NewBook, group_paths, list_files};
use loreforge_core::library::model::Rating;
use loreforge_formats::ReadContext;
use loreforge_formats::import::read_books;
use serde_json::{Value, json};

/// Calibre's side: for each group of files (one JSON list per line of the input file), the
/// metadata `metadata_from_formats` gives, and which file's cover won.
const CALIBRE_READS: &str = r"
import sys, json
from calibre.ebooks.metadata.meta import metadata_from_formats
from calibre.utils.date import as_utc, UNDEFINED_DATE
from calibre.utils.localization import canonicalize_lang
groups = json.load(open(sys.argv[-2], encoding='utf-8'))
out = []
for paths in groups:
    mi = metadata_from_formats(list(paths))
    cover = mi.cover_data[1] if mi.cover_data and mi.cover_data[1] else None
    date = None
    if mi.pubdate is not None and mi.pubdate.year > 101:
        date = as_utc(mi.pubdate).strftime('%Y-%m-%dT%H:%M:%SZ')
    out.append({
        # Calibre's database strips author names, as LoreForge's readers do.
        'title': mi.title, 'title_sort': mi.title_sort or None,
        'authors': [x.strip() for x in mi.authors],
        'author_sort': None if mi.author_sort in (None, '', 'Unknown') else mi.author_sort,
        'tags': list(mi.tags), 'series': mi.series or None,
        'series_index': mi.series_index if mi.series else None,
        'publisher': mi.publisher or None, 'published': date,
        'rating': int(mi.rating) if mi.rating else None,
        'languages': [canonicalize_lang(x) for x in mi.languages if canonicalize_lang(x)],
        'identifiers': mi.get_identifiers(), 'comments': mi.comments or None,
        'cover': cover is not None,
    })
json.dump(out, open(sys.argv[-1], 'w', encoding='utf-8'), ensure_ascii=False)
";

/// Run `ebook-convert` from `source` to `target` with extra options.
fn convert(source: &Path, target: &Path, options: &[&str]) {
    let output = Command::new(calibre_tool("ebook-convert"))
        .arg(source)
        .arg(target)
        .args(options)
        .output()
        .expect("ebook-convert runs");
    assert!(
        output.status.success(),
        "ebook-convert failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A plain PNG picture.
fn picture(width: u32, height: u32, shade: u8) -> Vec<u8> {
    let image = image::RgbImage::from_pixel(width, height, image::Rgb([shade, 90, 160]));
    let mut png = Vec::new();
    image::DynamicImage::ImageRgb8(image)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .expect("encode PNG");
    png
}

/// A ZIP archive of `entries`, stored.
fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, data) in entries {
        writer.start_file(*name, options).expect("start entry");
        writer.write_all(data).expect("write entry");
    }
    writer.finish().expect("finish archive").into_inner()
}

/// The folder for one test book below `inbox`, created.
fn book_folder(inbox: &Path, name: &str) -> PathBuf {
    let path = inbox.join(name);
    std::fs::create_dir_all(&path).expect("create book folder");
    path
}

/// Write three formats of one book, made from `text`, into `folder`.
fn write_many(folder: &Path, text: &Path, cover: &str) {
    // The EPUB's fields win, tags are combined.
    convert(
        text,
        &folder.join("Shared - Pat Person.epub"),
        &[
            "--title",
            "Shared Title",
            "--authors",
            "Ann Author & Bo Second",
            "--tags",
            "Xtag, Ytag",
            "--isbn",
            "9780441013593",
            "--series",
            "Saga",
            "--series-index",
            "3",
            "--rating",
            "4",
            "--title-sort",
            "Zzz Sort",
            "--author-sort",
            "Sorty, Ann",
            "--cover",
            cover,
            "--language",
            "deu",
            "--pubdate",
            "2001-05-01",
        ],
    );
    convert(
        text,
        &folder.join("Shared - Pat Person.pdf"),
        &[
            "--title",
            "Shared Title",
            "--authors",
            "Bob Writer",
            "--tags",
            "Ztag, xtag",
            "--publisher",
            "PdfPub",
            "--comments",
            "A description long enough to notice.",
        ],
    );
    convert(
        text,
        &folder.join("Shared - Pat Person.fb2"),
        &[
            "--title",
            "Fb Title",
            "--authors",
            "Fb Person",
            "--language",
            "fra",
        ],
    );
}

/// Write the books with an OPF file beside them below `inbox`, made from `text`.
fn write_opf_books(inbox: &Path, text: &Path) {
    // An EPUB with a sibling OPF file written by Calibre, which stands for the whole book.
    let sibling = book_folder(inbox, "sibling");
    convert(
        text,
        &sibling.join("Sib - Sib Author.epub"),
        &[
            "--title",
            "Epub Title",
            "--authors",
            "Sib Author",
            "--tags",
            "inside",
        ],
    );
    std::fs::write(
        sibling.join("Sib - Sib Author.opf"),
        "<?xml version=\"1.0\"?><package xmlns=\"http://www.idpf.org/2007/opf\" version=\"2.0\" \
         unique-identifier=\"u\"><metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\
         <dc:identifier id=\"u\">x</dc:identifier><dc:identifier opf:scheme=\"calibre\" \
         xmlns:opf=\"http://www.idpf.org/2007/opf\">7</dc:identifier>\
         <dc:title>Opf Title</dc:title><dc:subject>outside</dc:subject></metadata><manifest/>\
         <spine/><guide><reference type=\"cover\" href=\"sib.png\"/></guide></package>",
    )
    .expect("write OPF");
    std::fs::write(sibling.join("sib.png"), picture(120, 160, 90)).expect("write OPF cover");
    // An OPF file Calibre did not write is ignored.
    let other = book_folder(inbox, "other");
    std::fs::write(other.join("Plain - Ole Author.txt"), "Plain text.\n").expect("write text");
    std::fs::write(
        other.join("Plain - Ole Author.opf"),
        "<?xml version=\"1.0\"?><package xmlns=\"http://www.idpf.org/2007/opf\" version=\"2.0\" \
         unique-identifier=\"u\"><metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\
         <dc:identifier id=\"u\">x</dc:identifier><dc:title>Ignored</dc:title></metadata>\
         <manifest/><spine/></package>",
    )
    .expect("write OPF");
}

/// Write the test books below `inbox`, one folder per book.
fn write_books(inbox: &Path) {
    std::fs::create_dir_all(inbox).expect("create inbox");
    let text = inbox.join("body.txt");
    std::fs::write(&text, "Short body text.\n\nAnother paragraph.\n").expect("write text");
    let cover = inbox.join("cover.png");
    std::fs::write(&cover, picture(300, 400, 40)).expect("write cover");
    let cover = cover.to_str().expect("UTF-8 path");
    write_many(&book_folder(inbox, "many"), &text, cover);
    // A plain text book without a header takes its whole name as title.
    std::fs::write(
        book_folder(inbox, "plain").join("My_Story - Ann Writer.txt"),
        "Once upon a time.\n",
    )
    .expect("write text");
    // A plain text book with Calibre's header.
    std::fs::write(
        book_folder(inbox, "header").join("Header Book.txt"),
        "Real Title\n\n\nJane Roe, Joe Bloggs\n",
    )
    .expect("write text");
    // An FB2 book without a title.
    std::fs::write(
        book_folder(inbox, "fb2").join("Pat_Title - Pat Person.fb2"),
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><FictionBook \
         xmlns=\"http://www.gribuser.ru/xml/fictionbook/2.0\"><description><title-info>\
         </title-info></description><body><section><p>x</p></section></body></FictionBook>",
    )
    .expect("write FB2");
    // A Word document and a comic.
    convert(
        &text,
        &book_folder(inbox, "docx").join("Doc - Dee Author.docx"),
        &[
            "--title",
            "Word Book",
            "--authors",
            "Dee Author",
            "--tags",
            "office",
        ],
    );
    std::fs::write(
        book_folder(inbox, "comic").join("Comic 01 - Cee Artist.cbz"),
        zip(&[
            ("01.png", &picture(200, 300, 200)),
            ("02.png", &picture(200, 300, 10)),
        ]),
    )
    .expect("write comic");
    write_opf_books(inbox, &text);
    std::fs::remove_file(&text).expect("remove source text");
    std::fs::remove_file(inbox.join("cover.png")).expect("remove source cover");
    if let Some(real) = std::env::var_os("LOREFORGE_REAL_BOOKS") {
        for (number, book) in files_below(Path::new(&real), "epub").iter().enumerate() {
            let folder = book_folder(inbox, &format!("real{number}"));
            let name = book.file_name().expect("file name");
            std::fs::copy(book, folder.join(name)).expect("copy real book");
        }
    }
}

/// What Calibre's `metadata_from_formats` gives for each of `groups`.
fn calibre_reads(groups: &[Vec<PathBuf>], scratch: &Path) -> Vec<Value> {
    let script = scratch.join("reads.py");
    let input = scratch.join("groups.json");
    let output = scratch.join("reads.json");
    std::fs::write(&script, CALIBRE_READS).expect("write script");
    std::fs::write(&input, serde_json::to_string(groups).expect("JSON")).expect("write groups");
    let run = Command::new(calibre_tool("calibre-debug"))
        .arg(&script)
        .arg("--")
        .arg(&input)
        .arg(&output)
        .output()
        .expect("calibre-debug runs");
    assert!(
        run.status.success(),
        "calibre-debug failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let text = std::fs::read_to_string(&output).expect("Calibre wrote its reads");
    serde_json::from_str::<Vec<Value>>(&text).expect("valid JSON")
}

/// A book read by LoreForge in the shape of [`CALIBRE_READS`]'s output.
fn as_calibre_reads(book: &NewBook) -> Value {
    let authors = if book.authors.is_empty() {
        vec!["Unknown".to_owned()]
    } else {
        book.authors.clone()
    };
    json!({
        "title": book.title,
        "title_sort": book.title_sort,
        "authors": authors,
        "author_sort": book.author_sort,
        "tags": book.tags,
        "series": book.series,
        "series_index": book.series.as_ref().and(book.series_index),
        "publisher": book.publisher,
        "published": book.published.map(|date| date.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()),
        "rating": book.rating.map(Rating::half_stars),
        "languages": book.languages,
        "identifiers": book.identifiers,
        "comments": book.comments,
        "cover": book.cover.is_some(),
    })
}

/// The groups of book files below `inbox`.
fn groups(inbox: &Path) -> Vec<Vec<PathBuf>> {
    group_paths(list_files(inbox, true).expect("list inbox"))
}

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn books_read_for_adding_match_calibre() {
    let scratch = tempfile::tempdir().expect("temp dir");
    let inbox = scratch.path().join("in");
    write_books(&inbox);
    let groups = groups(&inbox);

    let calibre = calibre_reads(&groups, scratch.path());
    let ours = read_books(
        groups.clone(),
        &FileNamePattern::default(),
        &ReadContext::now(),
    );

    let mut differences = Vec::new();
    for ((files, calibre), ours) in groups.iter().zip(&calibre).zip(&ours) {
        let mut ours = as_calibre_reads(ours);
        // Calibre draws a PDF's first page as its cover; LoreForge does not yet.
        let has_pdf = files
            .iter()
            .any(|file| file.extension().is_some_and(|e| e == "pdf"));
        if has_pdf && ours["cover"] == false {
            ours["cover"] = calibre["cover"].clone();
        }
        for (field, value) in calibre.as_object().expect("object") {
            if ours[field] != *value {
                differences.push(format!(
                    "{:?} {field}: Calibre {value}, LoreForge {}",
                    files[0].file_name().unwrap_or_default(),
                    ours[field]
                ));
            }
        }
    }
    assert!(
        differences.is_empty(),
        "{} differences:\n{}",
        differences.len(),
        differences.join("\n")
    );
}

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn added_books_match_calibredb_add() {
    let scratch = tempfile::tempdir().expect("temp dir");
    let inbox = scratch.path().join("in");
    write_books(&inbox);
    // `calibredb add --one-book-per-directory` reads any OPF file in a book's folder as one of
    // its formats, unlike Calibre's other ways of adding; leave out the one it did not write.
    std::fs::remove_file(inbox.join("other").join("Plain - Ole Author.opf")).expect("remove OPF");
    let by_calibre = scratch.path().join("cal");
    let by_loreforge = scratch.path().join("lf");
    for library in [&by_calibre, &by_loreforge] {
        let output = Command::new(calibre_tool("calibredb"))
            .args(["list", "--library-path"])
            .arg(library)
            .output()
            .expect("calibredb runs");
        assert!(output.status.success(), "calibredb list failed");
    }
    // One book per folder, as LoreForge groups files with the same name.
    let output = Command::new(calibre_tool("calibredb"))
        .args([
            "add",
            "--one-book-per-directory",
            "--recurse",
            "--library-path",
        ])
        .arg(&by_calibre)
        .arg(&inbox)
        .output()
        .expect("calibredb runs");
    assert!(
        output.status.success(),
        "calibredb add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let books = read_books(
        groups(&inbox),
        &FileNamePattern::default(),
        &ReadContext::now(),
    );
    let mut library = CalibreLibrary::open(&by_loreforge, OpenMode::ReadWrite).expect("open");
    let outcomes = library
        .add_books(&books, Duplicates::Add)
        .expect("add books");
    assert!(
        outcomes
            .iter()
            .all(|outcome| matches!(outcome, Ok(AddOutcome::Added(_))))
    );
    drop(library);

    let summaries = |root: &Path| -> Vec<String> {
        let library = CalibreLibrary::open(root, OpenMode::ReadOnly).expect("open library");
        let mut lines: Vec<String> = library
            .books()
            .expect("load books")
            .into_iter()
            .map(|book| {
                let has_pdf = book.files.iter().any(|file| file.format == "PDF");
                let mut tags = book.tags.clone();
                tags.sort_unstable();
                format!(
                    "{} | {} | {:?} | {} | {tags:?} | {:?} | {:?} | {:?} | {:?} | {:?} | {:?} | {:?} \
                     | cover {} | {}",
                    book.title,
                    book.title_sort,
                    book.authors.iter().map(|author| &author.name).collect::<Vec<_>>(),
                    book.author_sort,
                    book.series.map(|series| (series.name, series.index)),
                    book.publisher,
                    book.rating,
                    book.languages,
                    book.published.map(|date| date.to_string()),
                    book.identifiers,
                    book.comments,
                    // Calibre draws PDF covers, which LoreForge does not yet.
                    book.has_cover || has_pdf,
                    book.path,
                )
            })
            .collect();
        lines.sort_unstable();
        lines
    };
    assert_eq!(summaries(&by_loreforge), summaries(&by_calibre));
}
