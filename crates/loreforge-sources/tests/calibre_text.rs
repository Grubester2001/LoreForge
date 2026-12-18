//! The text rules of metadata download checked against Calibre's own functions, run through
//! `calibre-debug` (opt-in: set `LOREFORGE_CALIBREDB` to `calibredb`; `calibre-debug` is found
//! next to it):
//!
//! ```sh
//! LOREFORGE_CALIBREDB="C:/Program Files/Calibre2/calibredb.exe" \
//!     cargo test -p loreforge-sources --test calibre_text -- --ignored
//! ```

use std::path::PathBuf;
use std::process::Command;

use loreforge_core::text::titlecase;
use loreforge_sources::text::fix_authors;
use loreforge_sources::{author_tokens, cleanup_title, title_tokens};
use serde_json::{Value, json};

/// Titles exercising case, punctuation, brackets, numbers and other scripts.
const TITLES: &[&str] = &[
    "the lord of the rings",
    "The Lord: of the Rings (Paperback)",
    "A TALE OF TWO CITIES",
    "what is it good for?",
    "dune: a novel",
    "the iPhone guide to example.com",
    "state-of-the-art design",
    "d'artagnan returns",
    "REPORT ON THE U.S. ECONOMY",
    "101 the things",
    "an end; the beginning",
    "the cat in the hat",
    "Harry Potter and the Philosopher's Stone (Book 1)",
    "1,001 Arabian Nights",
    "Salem's Lot - A Novel",
    "\"Quoted\" Title [2nd Edition]",
    "Dune (40th Anniversary Edition)",
    "The Hobbit, or There and Back Again",
    "vs. the world",
    "mcdonald's empire",
    "o'neil's guide",
    "le petit prince",
    "ÉTUDES ÉLÉMENTAIRES",
    "война и мир",
    "a/b testing and/or more",
    "on the road",
    "Of Mice and Men",
    "it's a wonderful life",
    "the 7 habits of highly effective people",
    "C++ programming: the basics",
    "  spaced   out   title  ",
    "",
];

/// Author names exercising initials, particles, prefixes and "Last, First".
const AUTHORS: &[&str] = &[
    "frank herbert",
    "Herbert, Frank",
    "j.r.r. tolkien",
    "J. R. R. Tolkien",
    "ursula k. le guin",
    "ludwig van beethoven",
    "LUDWIG VON MISES",
    "ronald mcdonald",
    "angus mackenzie",
    "mary smith-jones",
    "flann o'brien",
    "Gabriel García Márquez",
    "антон чехов",
    "Unknown",
    "Le Corbusier",
    "Jean de La Fontaine",
    "el greco",
    "Alexandre Dumas (père)",
    "Sun Tzu",
    "A. A. Milne",
];

/// `calibre-debug`, found next to `calibredb`.
fn calibre_debug() -> PathBuf {
    let calibredb = PathBuf::from(
        std::env::var_os("LOREFORGE_CALIBREDB").expect("LOREFORGE_CALIBREDB points at calibredb"),
    );
    let mut tool = calibredb.with_file_name("calibre-debug");
    if let Some(extension) = calibredb.extension() {
        tool.set_extension(extension);
    }
    tool
}

/// What Calibre's functions give for every title and author, as JSON.
fn calibre_answers() -> Value {
    let folder = tempfile::tempdir().expect("temp dir");
    let input = folder.path().join("input.json");
    let output = folder.path().join("output.json");
    std::fs::write(
        &input,
        json!({"titles": TITLES, "authors": AUTHORS}).to_string(),
    )
    .expect("write input");
    let script = format!(
        r"
import json
from calibre.ebooks.metadata.sources.base import Source, cleanup_title, fixauthors, fixcase
from calibre.utils.titlecase import titlecase
source = Source(None)
data = json.load(open({input:?}, encoding='utf-8'))
out = {{
    'titlecase': [titlecase(t) for t in data['titles']],
    'fixcase': [fixcase(t) for t in data['titles']],
    'title_tokens': [list(source.get_title_tokens(t)) for t in data['titles']],
    'title_tokens_joined': [list(source.get_title_tokens(t, strip_joiners=False)) for t in data['titles']],
    'cleanup_title': [cleanup_title(t) for t in data['titles']],
    'author_tokens': [list(source.get_author_tokens([a])) for a in data['authors']],
    'fixauthors': [fixauthors([a]) for a in data['authors']],
}}
json.dump(out, open({output:?}, 'w', encoding='utf-8'))
",
        input = input.to_string_lossy(),
        output = output.to_string_lossy(),
    );
    let result = Command::new(calibre_debug())
        .arg("-c")
        .arg(script)
        .output()
        .expect("calibre-debug runs");
    assert!(
        result.status.success(),
        "calibre-debug failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&std::fs::read(&output).expect("output written")).expect("JSON")
}

/// Compare `ours` with Calibre's `answers[key]` for each input, noting differences.
fn compare(
    answers: &Value,
    key: &str,
    inputs: &[&str],
    ours: impl Fn(&str) -> Value,
    found: &mut Vec<String>,
) {
    for (input, expected) in inputs.iter().zip(answers[key].as_array().expect("list")) {
        let actual = ours(input);
        if &actual != expected {
            found.push(format!(
                "{key}({input:?}): LoreForge {actual}, Calibre {expected}"
            ));
        }
    }
}

#[test]
#[ignore = "needs Calibre: set LOREFORGE_CALIBREDB"]
fn text_rules_match_calibre() {
    let answers = calibre_answers();
    let mut found = Vec::new();

    compare(
        &answers,
        "titlecase",
        TITLES,
        |title| json!(titlecase(title)),
        &mut found,
    );
    compare(
        &answers,
        "fixcase",
        TITLES,
        |title| {
            json!(if title.is_empty() {
                String::new()
            } else {
                titlecase(title)
            })
        },
        &mut found,
    );
    compare(
        &answers,
        "title_tokens",
        TITLES,
        |title| json!(title_tokens(title, true)),
        &mut found,
    );
    compare(
        &answers,
        "title_tokens_joined",
        TITLES,
        |title| json!(title_tokens(title, false)),
        &mut found,
    );
    compare(
        &answers,
        "cleanup_title",
        TITLES,
        |title| json!(cleanup_title(title)),
        &mut found,
    );
    compare(
        &answers,
        "author_tokens",
        AUTHORS,
        |author| json!(author_tokens(&[author.to_owned()])),
        &mut found,
    );
    compare(
        &answers,
        "fixauthors",
        AUTHORS,
        |author| json!(fix_authors(&[author.to_owned()])),
        &mut found,
    );

    assert!(
        found.is_empty(),
        "{} differences:\n{}",
        found.len(),
        found.join("\n")
    );
}
