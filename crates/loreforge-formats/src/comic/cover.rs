//! A CBZ's cover: its first image in Calibre's natural name order.

use std::cmp::Ordering;
use std::io::{Read, Seek};

use ::zip::ZipArchive;

use crate::FormatError;
use crate::archive::entry_bytes;
use crate::cover::Cover;

/// File extensions Calibre takes as comic pages.
const PAGE_EXTENSIONS: [&str; 7] = ["png", "jpg", "jpeg", "gif", "webp", "avif", "jxl"];
/// ASCII punctuation and symbols in the order the Unicode collation algorithm sorts them; all
/// come before digits, and digits before letters.
const PUNCTUATION_ORDER: &str = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

/// The cover of the CBZ `archive`: the first entry, in Calibre's order, whose extension is an
/// image's and that is not macOS resource data.
pub(super) fn cover<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
) -> Result<Option<Cover>, FormatError> {
    let mut names: Vec<String> = archive
        .file_names()
        .filter_map(Result::ok)
        .map(std::borrow::Cow::into_owned)
        .filter(|name| is_page(name))
        .collect();
    // A stable sort keeps the archive's order for names that compare equal, as Python's does.
    names.sort_by(|left, right| page_order(left, right));
    let Some(first) = names.first() else {
        return Ok(None);
    };
    Ok(entry_bytes(archive, first)?.map(Cover::new))
}

/// Whether `name` is a page Calibre would take: an image extension, outside `__MACOSX/`.
fn is_page(name: &str) -> bool {
    let extension = name
        .rsplit_once('.')
        .map_or(name, |(_, extension)| extension);
    !name.is_empty()
        && !name.starts_with("__MACOSX/")
        && PAGE_EXTENSIONS.contains(&extension.to_lowercase().as_str())
}

/// Calibre's order of page names: by the part before the last dot, then by the extension, each
/// compared naturally (see [`natural_order`]). A name without a dot, or that is only an
/// extension (`.jpg`), counts as a stem without an extension.
fn page_order(left: &str, right: &str) -> Ordering {
    let split = |name: &str| -> (String, String) {
        match name.rsplit_once('.') {
            Some(("", extension)) if !extension.is_empty() => (extension.to_owned(), String::new()),
            Some((stem, extension)) => (stem.to_owned(), extension.to_owned()),
            None => (name.to_owned(), String::new()),
        }
    };
    let (left_stem, left_extension) = split(left);
    let (right_stem, right_extension) = split(right);
    natural_order(&left_stem, &right_stem)
        .then_with(|| natural_order(&left_extension, &right_extension))
}

/// A piece of a name for natural comparison.
#[derive(Debug, PartialEq, Eq)]
enum Piece<'a> {
    /// A run of ASCII digits, leading zeros removed.
    Number(&'a str),
    /// Any other character, lower case.
    Character(char),
}

/// Where a character sorts relative to others, approximating ICU's root collation at secondary
/// strength with numeric ordering, as Calibre's `numeric_sort_key` sorts: white space, then
/// punctuation and symbols in collation order, then numbers by value, then letters ignoring
/// case (other letters after the ASCII ones, by code point).
fn rank(piece: &Piece<'_>) -> (u8, u32) {
    match piece {
        Piece::Number(_) => (3, 0),
        Piece::Character(character) if character.is_whitespace() => (0, u32::from(*character)),
        Piece::Character(character) => match PUNCTUATION_ORDER.find(*character) {
            // The position is below the string's length (34), so it fits in `u32`.
            Some(position) => (1, u32::try_from(position).unwrap_or(u32::MAX)),
            None if character.is_alphanumeric() => (4, u32::from(*character)),
            None => (2, u32::from(*character)),
        },
    }
}

/// The pieces of `text`: digit runs and single lower-case characters.
fn pieces(text: &str) -> Vec<Piece<'_>> {
    let mut found = Vec::with_capacity(text.len());
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        if first.is_ascii_digit() {
            let end = rest
                .find(|character: char| !character.is_ascii_digit())
                .unwrap_or(rest.len());
            let digits = rest[..end].trim_start_matches('0');
            found.push(Piece::Number(digits));
            rest = &rest[end..];
        } else {
            // `to_lowercase` can give several characters (e.g. for 'İ'); the first decides.
            let lower = first.to_lowercase().next().unwrap_or(first);
            found.push(Piece::Character(lower));
            rest = &rest[first.len_utf8()..];
        }
    }
    found
}

/// Compare two names naturally: numbers by value (`page2` before `page10`), letters without
/// regard to case.
fn natural_order(left: &str, right: &str) -> Ordering {
    let (left, right) = (pieces(left), pieces(right));
    for (left, right) in left.iter().zip(&right) {
        let order = match (left, right) {
            // Equal-length digit strings compare like their values; shorter means smaller.
            (Piece::Number(left), Piece::Number(right)) => {
                left.len().cmp(&right.len()).then_with(|| left.cmp(right))
            }
            _ => rank(left).cmp(&rank(right)),
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    left.len().cmp(&right.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(names: &[&str]) -> Vec<String> {
        let mut names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
        names.sort_by(|left, right| page_order(left, right));
        names
    }

    #[test]
    fn pages_sort_naturally_without_regard_to_case() {
        assert_eq!(
            sorted(&["page10.jpg", "Page2.jpg", "page1.png", "page01.jpg"]),
            // Equal stems (`page1`, `page01`) fall back to the extension.
            ["page01.jpg", "page1.png", "Page2.jpg", "page10.jpg"]
        );
        assert_eq!(
            sorted(&["b.jpg", "a_1.jpg", "a 1.jpg", "a1.jpg"]),
            ["a 1.jpg", "a_1.jpg", "a1.jpg", "b.jpg"]
        );
        assert_eq!(
            sorted(&["x/2.jpg", "x/10.jpg", "x-1.jpg"]),
            ["x-1.jpg", "x/2.jpg", "x/10.jpg"]
        );
    }

    #[test]
    fn only_images_outside_macos_folders_are_pages() {
        assert!(is_page("001.JPG") && is_page("a/b.webp") && is_page("jpg"));
        assert!(!is_page("__MACOSX/._001.jpg") && !is_page("ComicInfo.xml") && !is_page("dir/"));
    }
}
