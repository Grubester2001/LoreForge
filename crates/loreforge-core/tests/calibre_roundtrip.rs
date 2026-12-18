//! Round trips through a real Calibre installation.
//!
//! Ignored by default because they need Calibre. Run with:
//!
//! ```sh
//! LOREFORGE_CALIBREDB="C:/Program Files/Calibre2/calibredb.exe" \
//!     cargo test -p loreforge-core --test calibre_roundtrip -- --ignored
//! ```

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard, PoisonError};

use loreforge_core::library::calibre::{CalibreLibrary, DATABASE_FILE, OPF_FILE, OpenMode};
use loreforge_core::library::ids::BookId;
use loreforge_core::library::model::Rating;
use serde_json::Value;

/// Calibre refuses to run two `calibredb` processes at once, so these tests take turns.
static CALIBRE_TURN: Mutex<()> = Mutex::new(());

/// Wait for exclusive use of Calibre for the rest of the test.
fn calibre_turn() -> MutexGuard<'static, ()> {
    CALIBRE_TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Path to `calibredb`, from the `LOREFORGE_CALIBREDB` environment variable.
fn calibredb() -> PathBuf {
    std::env::var_os("LOREFORGE_CALIBREDB")
        .map(PathBuf::from)
        .expect("set LOREFORGE_CALIBREDB to the calibredb executable")
}

/// Run calibredb against `library` and return its standard output.
fn run_calibredb(library: &Path, args: &[&str]) -> String {
    let output = Command::new(calibredb())
        .args(args)
        .arg("--library-path")
        .arg(library)
        .output()
        .expect("calibredb runs");
    assert!(
        output.status.success(),
        "calibredb {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("calibredb prints UTF-8")
}

/// A new Calibre library holding one book added by Calibre itself.
fn calibre_library_with_one_book() -> tempfile::TempDir {
    let folder = tempfile::tempdir().expect("temp dir");
    let book = folder.path().join("dune.txt");
    std::fs::write(&book, "It was a dark and stormy night.").expect("write sample book");
    let library = folder.path().join("lib");
    run_calibredb(
        &library,
        &[
            "add",
            "--title",
            "Dune",
            "--authors",
            "Frank Herbert",
            "--tags",
            "scifi",
            book.to_str().expect("UTF-8 temp path"),
        ],
    );
    folder
}

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn opening_and_reading_leaves_the_database_unchanged() {
    let _turn = calibre_turn();
    let folder = calibre_library_with_one_book();
    let root = folder.path().join("lib");
    let before = std::fs::read(root.join(DATABASE_FILE)).expect("read database");

    let library = CalibreLibrary::open(&root, OpenMode::ReadWrite).expect("open library");
    let books = library.books().expect("load books");
    drop(library);

    assert_eq!(books.len(), 1);
    assert_eq!(books[0].title, "Dune");
    assert_eq!(
        std::fs::read(root.join(DATABASE_FILE)).expect("reread"),
        before
    );
}

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn calibre_reads_loreforge_changes() {
    let _turn = calibre_turn();
    let folder = calibre_library_with_one_book();
    let root = folder.path().join("lib");
    let book = BookId::new(1);

    let mut library = CalibreLibrary::open(&root, OpenMode::ReadWrite).expect("open library");
    library
        .set_title(book, "The Dune Chronicles")
        .expect("set title");
    library
        .set_authors(book, &["Frank Herbert", "Smith, John"])
        .expect("set authors");
    library
        .set_tags(book, &["desert", "classic"])
        .expect("set tags");
    library
        .set_series(book, Some("Dune Saga"))
        .expect("set series");
    library.set_series_index(book, 1.5).expect("set index");
    library
        .set_publisher(book, Some("Ace"))
        .expect("set publisher");
    library
        .set_rating(book, Rating::from_half_stars(8))
        .expect("set rating");
    library
        .set_languages(book, &["eng", "fra"])
        .expect("set languages");
    library
        .set_identifiers(book, &[("ISBN", "9780441013593")])
        .expect("set identifiers");
    library
        .set_comments(book, Some("<p>Spice</p>"))
        .expect("set comments");
    library
        .set_published(book, Some("1965-08-01T00:00:00Z".parse().expect("date")))
        .expect("set published");
    drop(library);

    let books = calibre_listing(&root);
    let calibre_book = &books[0];
    assert_eq!(calibre_book["title"], "The Dune Chronicles");
    assert_eq!(calibre_book["authors"], "Frank Herbert & Smith, John");
    assert_eq!(calibre_book["author_sort"], "Herbert, Frank & Smith, John");
    let mut tags: Vec<&str> = calibre_book["tags"]
        .as_array()
        .expect("tags array")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    tags.sort_unstable();
    assert_eq!(tags, ["classic", "desert"]);
    assert_eq!(calibre_book["series"], "Dune Saga");
    assert_eq!(calibre_book["series_index"], 1.5);
    assert_eq!(calibre_book["publisher"], "Ace");
    assert_eq!(calibre_book["rating"], 8);
    assert_eq!(calibre_book["languages"], serde_json::json!(["eng", "fra"]));
    assert_eq!(calibre_book["identifiers"]["isbn"], "9780441013593");
    assert_eq!(calibre_book["comments"], "<p>Spice</p>");
    assert_eq!(calibre_book["pubdate"], "1965-08-01T00:00:00+00:00");

    let folder = root.join("Frank Herbert/The Dune Chronicles (1)");
    assert!(
        folder
            .join("The Dune Chronicles - Frank Herbert.txt")
            .is_file(),
        "book file moved to Calibre's naming"
    );
    let backup = std::fs::read_to_string(folder.join(OPF_FILE)).expect("backup in book folder");
    assert!(backup.contains("<dc:title>The Dune Chronicles</dc:title>"));
    assert!(
        backup.contains("opf:file-as=\"LoreForge\""),
        "written by LoreForge"
    );
    let marked: i64 = rusqlite::Connection::open(root.join(DATABASE_FILE))
        .and_then(|conn| {
            conn.query_row("SELECT COUNT(*) FROM metadata_dirtied", [], |row| {
                row.get(0)
            })
        })
        .expect("count marked books");
    assert_eq!(marked, 0, "every change backed up");
    assert!(
        !root.join("Frank Herbert/Dune (1)").exists(),
        "old folder gone"
    );

    // Problems are printed one CSV line each; the only other output is a progress message.
    let report = run_calibredb(&root, &["check_library", "--csv"]);
    let problems: Vec<&str> = report
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with("Vacuuming"))
        .collect();
    assert!(
        problems.is_empty(),
        "check_library found problems: {problems:?}"
    );

    // Calibre rebuilds the database from the backups alone; nothing may be lost on the way.
    run_calibredb(&root, &["restore_database", "--really-do-it"]);
    assert_eq!(
        calibre_listing(&root),
        books,
        "restored from LoreForge's backups"
    );
}

/// Every standard field of every book, as `calibredb list` reports it.
fn calibre_listing(library: &Path) -> Value {
    let listing = run_calibredb(
        library,
        &[
            "list",
            "--fields",
            "title,authors,author_sort,tags,series,series_index,publisher,rating,languages,\
             identifiers,comments,pubdate,uuid",
            "--for-machine",
        ],
    );
    serde_json::from_str(&listing).expect("calibredb prints JSON")
}
