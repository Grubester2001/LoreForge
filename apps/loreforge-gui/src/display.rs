//! How book values read on screen, as Calibre writes them: dates, sizes, stars, series
//! positions, author lists and descriptions.

use jiff::Timestamp;
use jiff::tz::TimeZone;
use loreforge_core::library::listing::{Column, largest_file};
use loreforge_core::library::model::Book;

/// Bytes in one of the megabytes the size column shows (Calibre's MB are mebibytes).
const BYTES_PER_MEGABYTE: f64 = 1024.0 * 1024.0;
/// How Calibre writes the date a book was added.
pub const ADDED_FORMAT: &str = "%d %b %Y";
/// How Calibre writes a publication date.
pub const PUBLISHED_FORMAT: &str = "%b %Y";

/// The book's authors joined with " & ", as Calibre lists them.
pub fn authors(book: &Book) -> String {
    book.authors
        .iter()
        .map(|author| author.name.as_str())
        .collect::<Vec<_>>()
        .join(" & ")
}

/// What `book` shows in `column`.
pub fn cell_text(book: &Book, column: Column, time_zone: &TimeZone) -> String {
    match column {
        Column::Title => book.title.clone(),
        Column::Authors => authors(book),
        Column::Added => date(book.added, time_zone, ADDED_FORMAT),
        Column::Size => megabytes(largest_file(book)),
        Column::Rating => book
            .rating
            .map_or_else(String::new, |rating| stars(rating.half_stars())),
        Column::Tags => book.tags.join(", "),
        Column::Series => book.series.as_ref().map_or_else(String::new, |series| {
            format!("{} [{}]", series.name, series_index(series.index))
        }),
        Column::Publisher => book.publisher.clone().unwrap_or_default(),
        Column::Published => date(book.published, time_zone, PUBLISHED_FORMAT),
    }
}

/// `moment` as a calendar date in `time_zone`, written with the strftime `pattern`; empty if
/// there is none.
pub fn date(moment: Option<Timestamp>, time_zone: &TimeZone, pattern: &str) -> String {
    moment.map_or_else(String::new, |moment| {
        time_zone.to_datetime(moment).strftime(pattern).to_string()
    })
}

/// A size in bytes as megabytes with one decimal, as Calibre's size column shows it.
pub fn megabytes(bytes: u64) -> String {
    // `as f64` may round sizes beyond 2^53 bytes (8 PiB), far past any book.
    #[allow(clippy::cast_precision_loss)]
    let megabytes = bytes as f64 / BYTES_PER_MEGABYTE;
    format!("{megabytes:.1}")
}

/// A rating in half stars as a number of stars: "4" or "4.5".
pub fn stars(half_stars: u8) -> String {
    let whole = half_stars / 2;
    if half_stars.is_multiple_of(2) {
        whole.to_string()
    } else {
        format!("{whole}.5")
    }
}

/// A series position as Calibre writes it: whole numbers without a decimal point.
pub fn series_index(index: f64) -> String {
    if index.fract() == 0.0 {
        format!("{index:.0}")
    } else {
        index.to_string()
    }
}

/// A description stored as HTML, as plain text: tags removed, paragraphs and line breaks kept
/// as line breaks, and character references such as `&amp;` decoded.
pub fn comments_text(html: &str) -> String {
    let mut text = String::with_capacity(html.len());
    let mut rest = html;
    // Walk the text tag by tag, like a minimal tokenizer: copy what is between tags and turn
    // the block-level tags that end a line into a line break.
    while let Some(start) = rest.find('<') {
        text.push_str(&rest[..start]);
        let Some(length) = rest[start..].find('>') else {
            // An unclosed `<` is plain text.
            text.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let tag = &rest[start + 1..start + length];
        let name = tag
            .trim_start_matches('/')
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(
            name.as_str(),
            "br" | "p" | "div" | "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "tr"
        ) && !text.ends_with('\n')
            && !text.is_empty()
        {
            text.push('\n');
        }
        rest = &rest[start + length + 1..];
    }
    text.push_str(rest);
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    loreforge_formats::entities::replace_entities(&lines.join("\n\n")).into_owned()
}

#[cfg(test)]
mod tests {
    use loreforge_core::library::model::Rating;

    use super::*;
    use crate::library::tests::loaded_with;

    #[test]
    fn cells_read_like_calibre() {
        let (_folder, mut loaded) = loaded_with(&["Dune"]);
        let mut book = loaded.books.remove(0);
        book.rating = Rating::from_half_stars(9);
        book.tags = vec!["Fiction".to_owned(), "Classic".to_owned()];
        let zone = TimeZone::UTC;

        assert_eq!(cell_text(&book, Column::Authors, &zone), "Test Author");
        assert_eq!(cell_text(&book, Column::Rating, &zone), "4.5");
        assert_eq!(cell_text(&book, Column::Tags, &zone), "Fiction, Classic");
        assert_eq!(megabytes(3 * 1024 * 1024 / 2), "1.5");
        assert_eq!(stars(8), "4");
        assert_eq!(series_index(2.0), "2");
        assert_eq!(series_index(2.5), "2.5");
        let moment: Timestamp = "2024-03-05T12:00:00Z".parse().expect("valid time");
        assert_eq!(date(Some(moment), &zone, ADDED_FORMAT), "05 Mar 2024");
        assert_eq!(date(Some(moment), &zone, PUBLISHED_FORMAT), "Mar 2024");
        assert_eq!(date(None, &zone, PUBLISHED_FORMAT), "");
    }

    #[test]
    fn comments_read_as_paragraphs() {
        assert_eq!(
            comments_text("<div><p>Spice &amp; sand.</p><p>Arrakis<br/>Dune</p></div>"),
            "Spice & sand.\n\nArrakis\n\nDune"
        );
        assert_eq!(comments_text("plain 1 < 2"), "plain 1 < 2");
        assert_eq!(comments_text(""), "");
    }
}
