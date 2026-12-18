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

use loreforge_core::library::calibre::{
    AddOutcome, CalibreLibrary, DATABASE_FILE, Duplicates, OPF_FILE, OpenMode, SIDECAR_FILE,
};
use loreforge_core::library::ids::BookId;
use loreforge_core::library::import::NewBook;
use loreforge_core::library::model::{CategoryItem, CustomValue, Rating, UserCategory};
use loreforge_core::library::search::{Query, SearchContext, search};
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

    assert_check_library_clean(&root);

    // Calibre rebuilds the database from the backups alone; nothing may be lost on the way.
    run_calibredb(&root, &["restore_database", "--really-do-it"]);
    assert_eq!(
        calibre_listing(&root),
        books,
        "restored from LoreForge's backups"
    );
}

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn added_books_match_calibre_adds() {
    let _turn = calibre_turn();
    let folder = tempfile::tempdir().expect("temp dir");
    let source = folder.path().join("source.txt");
    std::fs::write(&source, "It was a dark and stormy night.").expect("write sample book");
    let by_calibre = folder.path().join("cal");
    let by_loreforge = folder.path().join("lf");
    let add_args = |path: &Path| {
        [
            "add".to_owned(),
            "--title".to_owned(),
            "Dune".to_owned(),
            "--authors".to_owned(),
            "Frank Herbert".to_owned(),
            path.to_str().expect("UTF-8 temp path").to_owned(),
        ]
    };
    let calibre_args = add_args(&source);
    run_calibredb(
        &by_calibre,
        &calibre_args.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    // An empty library made by Calibre, so the schema is Calibre's own.
    run_calibredb(&by_loreforge, &["list"]);

    let mut library = CalibreLibrary::open(&by_loreforge, OpenMode::ReadWrite)
        .expect("open library")
        .with_data_dir(folder.path().join("data"));
    let book = NewBook {
        title: "Dune".to_owned(),
        authors: vec!["Frank Herbert".to_owned()],
        files: vec![source.clone()],
    };
    let outcomes = library
        .add_books(&[book], Duplicates::Skip)
        .expect("add books");
    assert!(
        matches!(outcomes[..], [Ok(AddOutcome::Added(_))]),
        "{outcomes:?}"
    );
    drop(library);

    assert_eq!(stored_rows(&by_loreforge), stored_rows(&by_calibre));
    let book_folder = by_loreforge.join("Frank Herbert/Dune (1)");
    assert!(book_folder.join("Dune - Frank Herbert.txt").is_file());
    assert!(book_folder.join(OPF_FILE).is_file());
    // The same contents under another title: found by hash, which creates loreforge.db.
    let renamed = NewBook {
        title: "Another Title".to_owned(),
        authors: vec!["Someone Else".to_owned()],
        files: vec![source.clone()],
    };
    let data_folder = folder.path().join("data");
    let mut library = CalibreLibrary::open(&by_loreforge, OpenMode::ReadWrite)
        .expect("open library")
        .with_data_dir(&data_folder);
    let outcomes = library
        .add_books(&[renamed], Duplicates::Skip)
        .expect("add by hash");
    let sidecar = library
        .sidecar_path()
        .expect("library id")
        .expect("sidecar location");
    drop(library);
    assert!(
        matches!(outcomes[..], [Ok(AddOutcome::Duplicate { .. })]),
        "{outcomes:?}"
    );
    assert!(sidecar.starts_with(&data_folder) && sidecar.is_file());
    assert!(
        !by_loreforge.join(SIDECAR_FILE).exists(),
        "nothing extra in the library"
    );
    assert_check_library_clean(&by_loreforge);

    // Calibre agrees it is the same book: its own duplicate check refuses a second copy.
    let output = run_calibredb(
        &by_loreforge,
        &calibre_args.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    assert!(
        !output.contains("Added book ids"),
        "Calibre added a duplicate: {output}"
    );
}

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn custom_columns_round_trip_through_calibre() {
    let _turn = calibre_turn();
    let folder = calibre_library_with_one_book();
    let root = folder.path().join("lib");
    let columns: [&[&str]; 9] = [
        &["mytext", "My Text", "text"],
        &["mytags", "My Tags", "text", "--is-multiple"],
        &["mycomm", "My Comments", "comments"],
        &["myser", "My Series", "series"],
        &[
            "myenum",
            "My Enum",
            "enumeration",
            "--display",
            r#"{"enum_values": ["a", "b"]}"#,
        ],
        &["myint", "My Int", "int"],
        &["myfloat", "My Float", "float"],
        &["mybool", "My Bool", "bool"],
        &["mydate", "My Date", "datetime"],
    ];
    for column in columns {
        let mut args = vec!["add_custom_column"];
        args.extend_from_slice(column);
        run_calibredb(&root, &args);
    }
    let book = BookId::new(1);
    let values = [
        ("mytext", CustomValue::Text("Hello & \"x\"".to_owned())),
        (
            "mytags",
            CustomValue::Texts(vec!["red".to_owned(), "blue é".to_owned()]),
        ),
        ("mycomm", CustomValue::Text("<p>Hi</p>".to_owned())),
        (
            "myser",
            CustomValue::Series {
                name: "Saga".to_owned(),
                index: 2.5,
            },
        ),
        ("myenum", CustomValue::Text("b".to_owned())),
        ("myint", CustomValue::Int(42)),
        ("myfloat", CustomValue::Float(2.0)),
        ("mybool", CustomValue::Bool(true)),
        (
            "mydate",
            CustomValue::Date("2020-05-06T05:00:00Z".parse().expect("date")),
        ),
    ];

    let mut library = CalibreLibrary::open(&root, OpenMode::ReadWrite).expect("open library");
    for (label, value) in &values {
        library
            .set_custom(book, label, Some(value))
            .unwrap_or_else(|error| panic!("set #{label}: {error}"));
    }
    let custom = library.book(book).expect("load book").custom;
    drop(library);
    for (label, value) in &values {
        assert_eq!(custom.get(*label), Some(value), "#{label} reads back");
    }

    let fields = "*mytext,*mytags,*mycomm,*myser,*myenum,*myint,*myfloat,*mybool,*mydate";
    let list = || -> Value {
        let output = run_calibredb(&root, &["list", "--fields", fields, "--for-machine"]);
        serde_json::from_str(&output).expect("calibredb prints JSON")
    };
    let listed = list();
    let calibre_book = &listed[0];
    assert_eq!(calibre_book["*mytext"], "Hello & \"x\"");
    assert_eq!(
        calibre_book["*mytags"],
        serde_json::json!(["red", "blue é"])
    );
    assert_eq!(calibre_book["*mycomm"], "<p>Hi</p>");
    assert_eq!(
        calibre_book["*myser"], "Saga",
        "the index is checked after the restore"
    );
    assert_eq!(calibre_book["*myenum"], "b");
    assert_eq!(calibre_book["*myint"], 42);
    assert_eq!(calibre_book["*myfloat"], 2.0);
    assert_eq!(calibre_book["*mybool"], true);
    assert_eq!(calibre_book["*mydate"], "2020-05-06T05:00:00+00:00");
    assert_check_library_clean(&root);

    // Rebuilt from LoreForge's backup alone, the custom values must survive.
    run_calibredb(&root, &["restore_database", "--really-do-it"]);
    assert_eq!(list(), listed, "restored from LoreForge's backup");
    let restored = CalibreLibrary::open(&root, OpenMode::ReadOnly)
        .and_then(|library| library.book(book))
        .expect("read restored book");
    assert_eq!(
        restored.custom, custom,
        "every value, series index included"
    );
}

/// `calibredb add` options for the books the search comparison runs on.
const SEARCH_BOOKS: &[&[&str]] = &[
    &[
        "-t",
        "Dune",
        "-a",
        "Frank Herbert",
        "-T",
        "sf,classic",
        "-s",
        "Dune",
        "-S",
        "1",
        "-l",
        "eng",
        "-I",
        "isbn:9780441013593",
    ],
    &[
        "-t",
        "Dune Messiah",
        "-a",
        "Frank Herbert",
        "-T",
        "sf",
        "-s",
        "Dune",
        "-S",
        "2",
        "-l",
        "eng",
    ],
    &[
        "-t",
        "Émile",
        "-a",
        "Jean-Jacques Rousseau",
        "-T",
        "philosophy,Classic",
        "-l",
        "fra",
    ],
    &[
        "-t",
        "The Hobbit",
        "-a",
        "J. R. R. Tolkien",
        "-T",
        "fantasy,classic",
        "-l",
        "eng",
    ],
    &[
        "-t",
        "Good Omens",
        "-a",
        "Terry Pratchett & Neil Gaiman",
        "-T",
        "fantasy,humor",
    ],
    &["-t", "Untagged Thing", "-a", "Nobody"],
];

/// `calibredb` commands that give the search books ratings, dates and custom values.
const SEARCH_EDITS: &[&[&str]] = &[
    &[
        "set_metadata",
        "1",
        "-f",
        "rating:5",
        "-f",
        "publisher:Ace",
        "-f",
        "pubdate:1965-08-01",
        "-f",
        "comments:<p>Spice must flow</p>",
    ],
    &[
        "set_metadata",
        "2",
        "-f",
        "rating:3",
        "-f",
        "publisher:Ace",
        "-f",
        "pubdate:1969-01-01",
    ],
    &[
        "set_metadata",
        "4",
        "-f",
        "rating:4",
        "-f",
        "publisher:Allen & Unwin",
        "-f",
        "pubdate:1937-09-21",
    ],
    &["set_metadata", "5", "-f", "rating:1"],
    &["add_custom_column", "read", "Read", "bool"],
    &["add_custom_column", "pages", "Pages", "int"],
    &["add_custom_column", "shelf", "Shelf", "text"],
    &[
        "add_custom_column",
        "genre",
        "Genre",
        "text",
        "--is-multiple",
    ],
    &["set_custom", "read", "1", "true"],
    &["set_custom", "read", "2", "false"],
    &["set_custom", "pages", "1", "412"],
    &["set_custom", "genre", "1", "Space Opera,Desert"],
];

/// Queries whose results must match `calibredb search`.
const SEARCH_QUERIES: &[&str] = &[
    "dune",
    "emile",
    "émile",
    "title:=dune",
    "title:=emile",
    "title:~^d.*h$",
    "title:dune messiah",
    "tags:classic",
    "tags:=class",
    "tags:true",
    "tags:false",
    "tags:fantasy.",
    "not tags:sf",
    "sf or fantasy",
    "(sf or fantasy) and not classic",
    "rating:5",
    "rating:>3",
    "rating:<2",
    "rating:3",
    "rating:false",
    "series_index:1.0",
    "series_index:>1",
    "pubdate:1965",
    "pubdate:1965-08",
    "pubdate:>1960",
    "pubdate:<1940-01-01",
    "pubdate:false",
    "date:today",
    "date:<10daysago",
    "authors:\"=frank herbert\"",
    "authors:=frank herbert",
    "Pratchett",
    "\"good omens\"",
    "publisher:\"allen & unwin\"",
    "languages:french",
    "languages:=en",
    "languages:false",
    "eng",
    "fra",
    "identifiers:isbn:978",
    "identifiers:isbn",
    "isbn:978",
    "978",
    "spice",
    "formats:txt",
    "id:>4",
    "size:<1k",
    "cover:false",
    "#read:true",
    "#read:false",
    "#read:yes",
    "#read:no",
    "#pages:>400",
    "#pages:true",
    "#shelf:top",
    "#shelf:=top",
    "top",
    "#genre:=desert",
    "#genre:space",
    "nosuchfield:x",
];

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn search_results_match_calibre() {
    let _turn = calibre_turn();
    let folder = tempfile::tempdir().expect("temp dir");
    let root = build_search_library(folder.path());

    let library = CalibreLibrary::open(&root, OpenMode::ReadOnly).expect("open library");
    assert_same_results(&root, &library, SEARCH_QUERIES);
}

/// Queries using the saved searches, virtual library and user categories of
/// [`named_searches_and_categories_round_trip_through_calibre`].
const NAMED_QUERIES: &[&str] = &[
    "search:classics",
    "search:\"=Old Ones\"",
    "search:ärger",
    "vl:Space",
    "vl:Space and not search:\"old ones\"",
    "@Fav:xx",
    "@fav:anything",
    "@Fav:x",
    "@Fav:false",
    "@Fav.Sub:xx",
    "@Case:xx",
    "@Mixed:xx",
    "@Empty:false",
    "@Nope:false",
];

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn named_searches_and_categories_round_trip_through_calibre() {
    let _turn = calibre_turn();
    let folder = tempfile::tempdir().expect("temp dir");
    let root = build_search_library(folder.path());
    run_calibredb(
        &root,
        &["saved_searches", "add", "Classics", "tags:classic"],
    );
    run_calibredb(&root, &["saved_searches", "add", "Ärger", "dune"]);

    let mut library = CalibreLibrary::open(&root, OpenMode::ReadWrite)
        .expect("open library")
        .with_data_dir(folder.path().join("data"));
    let from_calibre = library.saved_searches().expect("read saved searches");
    library
        .set_saved_search("Old Ones", Some("pubdate:<1960"))
        .expect("save search");
    library
        .set_virtual_library("Space", Some("search:classics or #genre:space"))
        .expect("save virtual library");
    library
        .set_user_categories(&test_categories())
        .expect("save user categories");

    assert_eq!(from_calibre["Classics"], "tags:classic");
    assert_eq!(from_calibre["Ärger"], "dune");
    // Calibre prints Windows line endings on Windows.
    let listing = run_calibredb(&root, &["saved_searches", "list"]).replace("\r\n", "\n");
    assert!(
        listing.contains("Name: Old Ones\nSearch string: pubdate:<1960"),
        "{listing}"
    );
    assert_same_results(&root, &library, NAMED_QUERIES);

    // Back up every book with LoreForge, then with Calibre: the category entries must agree.
    for book in library.books().expect("load books") {
        let tags: Vec<&str> = book.tags.iter().map(String::as_str).collect();
        library.set_tags(book.id, &tags).expect("rewrite tags");
    }
    let ours = category_backups(&root);
    run_calibredb(&root, &["backup_metadata", "--all"]);
    assert_eq!(ours, category_backups(&root));
    assert_eq!(ours.len(), SEARCH_BOOKS.len());
}

/// User categories mixing every kind of item, including ones Calibre leaves out of backups.
fn test_categories() -> Vec<UserCategory> {
    let category = |name: &str, items: &[(&str, &str)]| UserCategory {
        name: name.to_owned(),
        items: items
            .iter()
            .map(|(value, field)| CategoryItem {
                value: (*value).to_owned(),
                field: (*field).to_owned(),
            })
            .collect(),
    };
    vec![
        category(
            "Fav",
            &[
                ("Frank Herbert", "authors"),
                ("fantasy", "tags"),
                ("Ghost", "tags"),
                ("Ace", "publisher"),
                ("Dune", "series"),
                ("Desert", "#genre"),
            ],
        ),
        category("Fav.Sub", &[("sf", "tags")]),
        category("Empty", &[]),
        category("Case", &[("FANTASY", "tags"), ("frank herbert", "authors")]),
        category(
            "Mixed",
            &[
                ("1", "rating"),
                ("French", "languages"),
                ("fra", "languages"),
                ("TXT", "formats"),
                ("isbn:9780441013593", "identifiers"),
            ],
        ),
    ]
}

/// The `calibre:user_categories` line of every book's backup, by book folder.
fn category_backups(library: &Path) -> Vec<(PathBuf, String)> {
    let mut found = Vec::new();
    for author in std::fs::read_dir(library).expect("list library") {
        let author = author.expect("library entry").path();
        if !author.is_dir() {
            continue;
        }
        for book in std::fs::read_dir(&author).expect("list author folder") {
            let book = book.expect("author entry").path();
            let Ok(backup) = std::fs::read_to_string(book.join(OPF_FILE)) else {
                continue;
            };
            let line = backup
                .lines()
                .find(|line| line.contains("calibre:user_categories"))
                .unwrap_or_default()
                .trim()
                .to_owned();
            found.push((book, line));
        }
    }
    found.sort();
    found
}

/// A library made by Calibre from [`SEARCH_BOOKS`] and [`SEARCH_EDITS`].
fn build_search_library(folder: &Path) -> PathBuf {
    let root = folder.join("lib");
    let source = folder.join("book.txt");
    std::fs::write(&source, "text").expect("write sample book");
    let source = source.to_str().expect("UTF-8 temp path");
    for book in SEARCH_BOOKS {
        let mut args = vec!["add", "--duplicates"];
        args.extend_from_slice(book);
        args.push(source);
        run_calibredb(&root, &args);
    }
    for edit in SEARCH_EDITS {
        run_calibredb(&root, edit);
    }
    run_calibredb(&root, &["set_custom", "shelf", "1", "Top Shelf"]);
    root
}

/// Assert that LoreForge and `calibredb search` find the same books for every query.
fn assert_same_results(root: &Path, library: &CalibreLibrary, queries: &[&str]) {
    let loaded = library.books().expect("load books");
    let definitions = library.search_definitions().expect("read definitions");
    let context = SearchContext::now();
    for query in queries {
        let parsed = Query::parse_with(query, &definitions)
            .unwrap_or_else(|error| panic!("{query}: {error}"));
        let ours: Vec<i64> = search(&loaded, &parsed, &context)
            .into_iter()
            .map(BookId::get)
            .collect();
        assert_eq!(ours, calibre_search(root, query), "{query}");
    }
}

/// The ids `calibredb search` returns for `query` (none when it finds nothing).
fn calibre_search(library: &Path, query: &str) -> Vec<i64> {
    let output = Command::new(calibredb())
        .args(["search", "--limit", "1000000", query, "--library-path"])
        .arg(library)
        .output()
        .expect("calibredb runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut ids: Vec<i64> = stdout
        .trim()
        .split(',')
        .filter_map(|id| id.trim().parse().ok())
        .collect();
    ids.sort_unstable();
    ids
}

/// The rows an add writes, minus values that differ on every run (times and uuids).
fn stored_rows(library: &Path) -> Vec<String> {
    let conn = rusqlite::Connection::open(library.join(DATABASE_FILE)).expect("open database");
    let queries = [
        "SELECT id, title, sort, pubdate, series_index, author_sort, path, has_cover FROM books",
        "SELECT id, name, sort, link FROM authors",
        "SELECT book, author FROM books_authors_link",
        "SELECT book, format, uncompressed_size, name FROM data",
        "SELECT book FROM metadata_dirtied",
        "SELECT COUNT(*) FROM books_languages_link",
        "SELECT COUNT(*) FROM identifiers",
        "SELECT COUNT(*) FROM comments",
    ];
    queries
        .iter()
        .flat_map(|sql| {
            let mut statement = conn.prepare(sql).expect("valid query");
            let columns = statement.column_count();
            statement
                .query_map([], |row| {
                    (0..columns)
                        .map(|column| {
                            row.get::<_, rusqlite::types::Value>(column)
                                .map(|value| format!("{value:?}"))
                        })
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .map(|values| format!("{sql}: {}", values.join(", ")))
                })
                .expect("query runs")
                .collect::<rusqlite::Result<Vec<_>>>()
                .expect("rows read")
        })
        .collect()
}

/// Fail if Calibre's `check_library` reports any problem.
fn assert_check_library_clean(library: &Path) {
    // Problems are printed one CSV line each; the only other output is a progress message.
    let report = run_calibredb(library, &["check_library", "--csv"]);
    let problems: Vec<&str> = report
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with("Vacuuming"))
        .collect();
    assert!(
        problems.is_empty(),
        "check_library found problems: {problems:?}"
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

/// Phase 1 exit check on a real library, which is copied first and never touched itself: open
/// it, read and search every book, then back every book up, and confirm that nothing else
/// changes, that every book reads as Calibre shows it and that the backups match Calibre's.
#[test]
#[ignore = "needs Calibre and a real library: set LOREFORGE_CALIBREDB and LOREFORGE_REAL_LIBRARY"]
fn real_library_round_trips_unchanged() {
    let _turn = calibre_turn();
    let source = std::env::var_os("LOREFORGE_REAL_LIBRARY")
        .map(PathBuf::from)
        .expect("LOREFORGE_REAL_LIBRARY names a Calibre library folder");
    let folder = tempfile::tempdir().expect("temp dir");
    let root = folder.path().join("lib");
    copy_tree(&source, &root);
    let before = file_hashes(&root);

    let library = CalibreLibrary::open(&root, OpenMode::ReadWrite)
        .expect("open library")
        .with_data_dir(folder.path().join("data"));
    let books = library.books().expect("load books");
    for book in &books {
        assert_eq!(&library.book(book.id).expect("load one book"), book);
    }
    let definitions = library.search_definitions().expect("read definitions");
    let context = SearchContext::now();
    for query in [
        "",
        "a",
        "tags:true",
        "rating:>2",
        "pubdate:>2000",
        "formats:epub",
    ] {
        let parsed = Query::parse_with(query, &definitions).expect("valid query");
        let _ = search(&books, &parsed, &context);
    }
    drop(library);
    assert_eq!(file_hashes(&root), before, "reading changed the library");

    let listing = calibre_listing(&root);
    let listing = listing.as_array().expect("listing array");
    assert_eq!(listing.len(), books.len());
    for (calibre_book, book) in listing.iter().zip(&books) {
        assert_eq!(&as_calibre_lists(book), calibre_book, "book {}", book.id);
    }

    // Calibre's own backups, then LoreForge's for every book, compared line by line.
    run_calibredb(&root, &["backup_metadata", "--all"]);
    let calibre_backups = backups(&root);
    let database = database_dump(&root);
    rusqlite::Connection::open(root.join(DATABASE_FILE))
        .and_then(|conn| {
            conn.execute(
                "INSERT INTO metadata_dirtied(book) SELECT id FROM books",
                [],
            )
        })
        .expect("mark every book");
    let mut library = CalibreLibrary::open(&root, OpenMode::ReadWrite)
        .expect("reopen library")
        .with_data_dir(folder.path().join("data"));
    let summary = library.backup_metadata().expect("back up every book");
    drop(library);

    assert_eq!((summary.written, summary.failed), (books.len(), 0));
    assert_eq!(backups(&root), calibre_backups);
    assert_eq!(
        database_dump(&root),
        database,
        "backups changed the database"
    );
    assert_check_library_clean(&root);
}

/// Copy a folder and everything in it.
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("create folder");
    for entry in std::fs::read_dir(from).expect("list folder") {
        let entry = entry.expect("folder entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("entry type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy file");
        }
    }
}

/// A content hash of every file below `folder`, by relative path.
fn file_hashes(folder: &Path) -> Vec<(PathBuf, blake3::Hash)> {
    let mut hashes = Vec::new();
    let mut pending = vec![folder.to_path_buf()];
    while let Some(current) = pending.pop() {
        for entry in std::fs::read_dir(&current).expect("list folder") {
            let path = entry.expect("folder entry").path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let relative = path
                    .strip_prefix(folder)
                    .expect("below folder")
                    .to_path_buf();
                hashes.push((relative, blake3::hash(&std::fs::read(&path).expect("read"))));
            }
        }
    }
    hashes.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    hashes
}

/// Every row of every table, as text, for comparing database contents rather than bytes.
fn database_dump(library: &Path) -> Vec<String> {
    let conn = rusqlite::Connection::open(library.join(DATABASE_FILE)).expect("open database");
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .and_then(|mut statement| {
            statement
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()
        })
        .expect("list tables");
    let mut rows = Vec::new();
    for table in tables {
        let mut statement = conn
            .prepare(&format!("SELECT * FROM \"{table}\""))
            .expect("valid query");
        let columns = statement.column_count();
        let mut table_rows: Vec<String> = statement
            .query_map([], |row| {
                (0..columns)
                    .map(|column| {
                        row.get::<_, rusqlite::types::Value>(column)
                            .map(|value| format!("{value:?}"))
                    })
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .map(|values| format!("{table}: {}", values.join(", ")))
            })
            .expect("query runs")
            .collect::<rusqlite::Result<_>>()
            .expect("rows read");
        table_rows.sort_unstable();
        rows.extend(table_rows);
    }
    rows
}

/// Every book's `metadata.opf` by book folder, without the line naming the program that wrote
/// it.
fn backups(library: &Path) -> Vec<(PathBuf, String)> {
    let mut found: Vec<(PathBuf, String)> = file_hashes(library)
        .into_iter()
        .filter(|(path, _)| path.file_name().is_some_and(|name| name == OPF_FILE))
        .map(|(path, _)| {
            let text = std::fs::read_to_string(library.join(&path)).expect("read backup");
            let text: Vec<&str> = text
                .lines()
                .filter(|line| !line.contains("opf:role=\"bkp\""))
                .collect();
            (path, text.join("\n"))
        })
        .collect();
    found.sort_unstable();
    found
}

/// A LoreForge book in the shape of a [`calibre_listing`] entry.
fn as_calibre_lists(book: &loreforge_core::library::model::Book) -> Value {
    let date = |time: Option<jiff::Timestamp>| {
        time.map_or_else(
            || "0101-01-01T00:00:00+00:00".to_owned(),
            |time| time.strftime("%Y-%m-%dT%H:%M:%S+00:00").to_string(),
        )
    };
    let mut entry = serde_json::json!({
        "id": book.id.get(),
        "title": book.title,
        "authors": book.authors.iter().map(|author| author.name.as_str()).collect::<Vec<_>>().join(" & "),
        "author_sort": book.author_sort,
        "tags": book.tags,
        "series_index": book.series.as_ref().map_or(1.0, |series| series.index),
        "languages": book.languages,
        "identifiers": book.identifiers,
        "pubdate": date(book.published),
        "uuid": book.uuid.map(|uuid| uuid.to_string()),
    });
    let fields = entry.as_object_mut().expect("object");
    if let Some(series) = &book.series {
        fields.insert("series".to_owned(), Value::from(series.name.as_str()));
    }
    if let Some(publisher) = &book.publisher {
        fields.insert("publisher".to_owned(), Value::from(publisher.as_str()));
    }
    if let Some(rating) = book.rating {
        fields.insert("rating".to_owned(), Value::from(rating.half_stars()));
    }
    if let Some(comments) = &book.comments {
        fields.insert("comments".to_owned(), Value::from(comments.as_str()));
    }
    entry
}
