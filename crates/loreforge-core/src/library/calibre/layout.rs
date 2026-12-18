//! Folder and file names inside a Calibre library.
//!
//! Calibre stores each book in `Author/Title (id)/` and names its files `Title - Author.ext`.
//! The names are made ASCII and safe on every operating system, and kept short so that full paths
//! stay within Windows limits. These rules were derived by adding books with awkward names
//! through `calibredb` and recording the folders it created (see the tests); no Calibre code was
//! used. Transliteration of some scripts can differ slightly (Calibre writes "Лев" as "Liev",
//! LoreForge as "Lev"); Calibre accepts any folder name, so this is cosmetic.

use crate::library::ids::BookId;

/// Overall length budget Calibre uses for each folder name.
const PATH_LIMIT: usize = 40;

/// Maximum length of the title part and of the author part of a file name.
const FILE_NAME_PART_LIMIT: usize = 31;

/// Used when a title or author is empty after cleaning.
const UNKNOWN: &str = "Unknown";

/// Characters that are invalid in file names on some system, plus `+`, which Calibre also avoids.
const FORBIDDEN_CHARS: [char; 10] = ['\\', '/', ':', '*', '?', '"', '<', '>', '|', '+'];

/// Device names that Windows refuses as folder names.
const WINDOWS_RESERVED_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// The folder of a book relative to the library root, e.g. `Frank Herbert/Dune (1)`.
///
/// Always uses `/`, as stored in the database, on every platform.
///
/// # Arguments
///
/// * `book_id` - The book's id, which ends the folder name so it is always unique.
/// * `title` - The book's title.
/// * `first_author` - The book's first author.
///
/// # Returns
///
/// The relative folder path.
///
/// # Examples
///
/// ```
/// use loreforge_core::library::calibre::layout::book_folder;
/// use loreforge_core::library::ids::BookId;
///
/// let folder = book_folder(BookId::new(1), "Dune", "Frank Herbert");
/// assert_eq!(folder, "Frank Herbert/Dune (1)");
/// ```
#[must_use]
pub fn book_folder(book_id: BookId, title: &str, first_author: &str) -> String {
    let id_suffix = format!(" ({book_id})");
    let limit = PATH_LIMIT - id_suffix.len() / 2 - 2;

    let author = sanitize_name(first_author);
    let author = truncate(&author, limit).trim_end_matches([' ', '.']);
    let author = if author.is_empty() { UNKNOWN } else { author };
    let reserved = WINDOWS_RESERVED_NAMES
        .iter()
        .any(|name| author.eq_ignore_ascii_case(name));

    let title = sanitize_name(title);
    let title = truncate(&title, limit).trim_end();
    let title = if title.is_empty() { UNKNOWN } else { title };

    let reserved_marker = if reserved { "w" } else { "" };
    format!("{author}{reserved_marker}/{title}{id_suffix}")
}

/// The name, without extension, of a book's files, e.g. `Dune - Frank Herbert`.
///
/// # Arguments
///
/// * `title` - The book's title.
/// * `first_author` - The book's first author.
///
/// # Returns
///
/// The file stem; the format's lower-case extension is appended for each file.
///
/// # Examples
///
/// ```
/// use loreforge_core::library::calibre::layout::file_stem;
///
/// assert_eq!(file_stem("Dune", "Frank Herbert"), "Dune - Frank Herbert");
/// ```
#[must_use]
pub fn file_stem(title: &str, first_author: &str) -> String {
    let title = sanitize_name(title);
    let author = sanitize_name(first_author);
    let title = truncate(&title, FILE_NAME_PART_LIMIT).trim_end();
    let author = truncate(&author, FILE_NAME_PART_LIMIT).trim_end();
    format!(
        "{} - {}",
        if title.is_empty() { UNKNOWN } else { title },
        if author.is_empty() { UNKNOWN } else { author }
    )
}

/// Make one name safe to use as a path component on every platform, as Calibre does.
///
/// 1. Transliterate to ASCII ("Über" becomes "Uber"); characters with no transliteration become
///    `_`.
/// 2. Replace forbidden and control characters with `_`, and any whitespace with a space; trim.
/// 3. In the part before the last `.` (a would-be extension), replace each `..` with `_`.
/// 4. Replace a trailing `.` or space, and a leading `.`, with `_`.
fn sanitize_name(name: &str) -> String {
    let mut ascii = String::with_capacity(name.len());
    for character in name.chars() {
        if character.is_whitespace() {
            ascii.push(' ');
        } else if FORBIDDEN_CHARS.contains(&character) || character.is_control() {
            ascii.push('_');
        } else if character.is_ascii() {
            ascii.push(character);
        } else {
            // Calibre's table only covers the Basic Multilingual Plane (up to U+FFFF).
            let transliterated = (u32::from(character) <= 0xFFFF)
                .then(|| deunicode::deunicode_char(character))
                .flatten()
                .filter(|text| !text.is_empty());
            for replacement in transliterated.unwrap_or("_").chars() {
                let safe = !FORBIDDEN_CHARS.contains(&replacement) && !replacement.is_control();
                ascii.push(if safe { replacement } else { '_' });
            }
        }
    }

    let trimmed = ascii.trim();
    let extension_start = trimmed
        .rfind('.')
        .filter(|&position| !trimmed[..position].bytes().all(|byte| byte == b'.'));
    let (stem, extension) = trimmed.split_at(extension_start.unwrap_or(trimmed.len()));
    let mut cleaned = stem.replace("..", "_");
    cleaned.push_str(extension);

    // Every character is ASCII now, so replacing single bytes keeps the string valid.
    if cleaned.ends_with(['.', ' ']) {
        cleaned.pop();
        cleaned.push('_');
    }
    if cleaned.starts_with('.') {
        cleaned.replace_range(..1, "_");
    }
    cleaned
}

/// The first `limit` bytes of an ASCII string.
fn truncate(text: &str, limit: usize) -> &str {
    text.get(..limit).unwrap_or(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Folder names Calibre 9.20 created for these titles and authors.
    #[test]
    fn folders_match_calibre() {
        let cases = [
            (1, "Dune", "Frank Herbert", "Frank Herbert/Dune (1)"),
            (
                1,
                "What? Why: A \"Story\" <Part 1> / 2 \\ 3 * end.",
                "Jane Doe",
                "Jane Doe/What_ Why_ A _Story_ _Part 1_ _ 2 _ (1)",
            ),
            (
                2,
                "\u{dc}ber caf\u{e9} na\u{ef}ve \u{f1} \u{df} \u{c6} \u{153}",
                "Jos\u{e9} Saramago",
                "Jose Saramago/Uber cafe naive n ss AE oe (2)",
            ),
            (
                3,
                "A Very Long Title That Goes On And On And On Beyond Any Reasonable Length",
                "Someone",
                "Someone/A Very Long Title That Goes On And O (3)",
            ),
            (
                3,
                "Short2",
                "Anne Marie Louise Henriette Charlotte Elisabeth",
                "Anne Marie Louise Henriette Charlott/Short2 (3)",
            ),
            (
                4,
                "Trailing dots...",
                "Smith, John",
                "Smith, John/Trailing dots__ (4)",
            ),
            (5, " Leading space", "", "Unknown/Leading space (5)"),
            (6, "CON", "AUX", "AUXw/CON (6)"),
            (8, ".hidden", "Dr. Who", "Dr. Who/_hidden (8)"),
            (
                7,
                "Ends with space ",
                "Trailing Dot.",
                "Trailing Dot_/Ends with space (7)",
            ),
            (
                6,
                "\u{65e5}\u{672c}\u{8a9e}\u{306e}\u{30bf}\u{30a4}\u{30c8}\u{30eb}",
                "\u{6751}\u{4e0a}\u{6625}\u{6a39}",
                "Cun Shang Chun Shu/Ri Ben Yu notaitoru (6)",
            ),
            (
                15,
                "\u{2018}quotes\u{2019} \u{201c}dq\u{201d} \u{2013} \u{2014}",
                "Ann",
                "Ann/'quotes' _dq_ - -- (15)",
            ),
            (16, "emoji \u{1f600} x", "Ann", "Ann/emoji _ x (16)"),
            (17, "a+b", "Ann", "Ann/a_b (17)"),
            (12, "pct%amp&semi;", "Ann", "Ann/pct%amp&semi; (12)"),
        ];
        for (id, title, author, expected) in cases {
            let folder = book_folder(BookId::new(id), title, author);
            assert_eq!(folder, expected, "{title:?} by {author:?}");
        }
    }

    /// Calibre shortens folder names as the id gets longer.
    #[test]
    fn folder_limit_shrinks_with_id_length() {
        let long = "T".repeat(50);
        for (id, expected_length) in [(19, 36), (99, 36), (999, 35), (9999, 35), (99999, 34)] {
            let folder = book_folder(BookId::new(id), &long, &long);
            let (author, title) = folder.split_once('/').expect("two parts");

            assert_eq!(author.len(), expected_length, "author part for id {id}");
            assert_eq!(
                title.len() - format!(" ({id})").len(),
                expected_length,
                "title part for id {id}"
            );
        }
    }

    /// Dot handling observed in Calibre 9.20.
    #[test]
    fn dots_match_calibre() {
        let cases = [
            ("a.", "a_"),
            ("a..", "a._"),
            ("a...", "a__"),
            ("a....", "a_._"),
            ("a.....", "a___"),
            ("a......", "a__._"),
            ("a.......", "a____"),
            (".a", "_a"),
            ("..a", "_a"),
            ("...a", "_.a"),
            ("....a", "__a"),
            ("a..b", "a..b"),
            ("a...b", "a_.b"),
            ("a....b", "a_..b"),
            ("a.b..c", "a.b..c"),
            ("a. .", "a. _"),
            ("a._", "a._"),
        ];
        for (name, expected) in cases {
            assert_eq!(sanitize_name(name), expected, "{name:?}");
        }
    }

    /// File names Calibre 9.20 created.
    #[test]
    fn file_stems_match_calibre() {
        let cases = [
            ("Dune", "Frank Herbert", "Dune - Frank Herbert"),
            (
                "What? Why: A \"Story\" <Part 1> / 2 \\ 3 * end.",
                "Jane Doe",
                "What_ Why_ A _Story_ _Part 1_ _ - Jane Doe",
            ),
            (
                "A Very Long Title That Goes On And On",
                "Someone",
                "A Very Long Title That Goes On - Someone",
            ),
            (
                "Short2",
                "Anne Marie Louise Henriette Charlotte Elisabeth",
                "Short2 - Anne Marie Louise Henriette Cha",
            ),
            (
                "Trailing dots...",
                "Smith, John",
                "Trailing dots__ - Smith, John",
            ),
            (
                "abcdefghij abcdefghij abcdefghij abcd",
                "Bo",
                "abcdefghij abcdefghij abcdefghi - Bo",
            ),
        ];
        for (title, author, expected) in cases {
            assert_eq!(
                file_stem(title, author),
                expected,
                "{title:?} by {author:?}"
            );
        }
    }
}
