//! A comic's cover, chosen as Calibre chooses it: for a CBZ or CBR, the first image in natural
//! name order; for a CB7, the first image in the archive.

use std::cmp::Ordering;
use std::io::{Read, Seek};
use std::path::Path;

use ::zip::ZipArchive;
use sevenz_rust2::{ArchiveReader, Password};

use crate::FormatError;
use crate::archive::entry_bytes;
use crate::cover::Cover;

/// File extensions Calibre takes as comic pages.
const PAGE_EXTENSIONS: [&str; 7] = ["png", "jpg", "jpeg", "gif", "webp", "avif", "jxl"];
/// ASCII punctuation and symbols in the order the Unicode collation algorithm sorts them; all
/// come before digits, and digits before letters.
const PUNCTUATION_ORDER: &str = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

/// The cover of the CBZ `archive`.
pub(super) fn zip_cover<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
) -> Result<Option<Cover>, FormatError> {
    let names: Vec<String> = archive
        .file_names()
        .filter_map(Result::ok)
        .map(std::borrow::Cow::into_owned)
        .collect();
    let Some(first) = first_page(names.iter().map(String::as_str)) else {
        return Ok(None);
    };
    Ok(entry_bytes(archive, names[first].as_str())?.map(Cover::new))
}

/// The cover of the CBR at `path`, decompressed with RARLAB's `UnRAR` library, as Calibre does.
pub(super) fn rar_cover(path: &Path) -> Result<Option<Cover>, FormatError> {
    // `UnRAR` reports `\` between folders on Windows; Calibre's rules are written with `/`.
    // Directories keep their place as `None`, so the chosen index is the entry's position.
    let names = unrar_ng::Archive::new(path)
        .open_for_listing()?
        .map(|header| {
            let header = header?;
            Ok(header
                .is_file()
                .then(|| header.filename.to_string_lossy().replace('\\', "/")))
        })
        .collect::<Result<Vec<Option<String>>, FormatError>>()?;
    let Some(first) = first_page(names.iter().map(|name| name.as_deref().unwrap_or(""))) else {
        return Ok(None);
    };
    // `UnRAR` reads an archive front to back: skip to the chosen entry, then decompress it.
    // (Each call consumes the cursor and returns the next one, a "typestate" API: the
    // compiler only allows `read` while the cursor stands before a file.)
    let mut cursor = unrar_ng::Archive::new(path).open_for_processing()?;
    for _ in 0..first {
        cursor = match cursor.read_header()? {
            Some(entry) => entry.skip()?,
            None => return Ok(None),
        };
    }
    let Some(entry) = cursor.read_header()? else {
        return Ok(None);
    };
    let (data, _) = entry.read()?;
    Ok(Some(Cover::new(data)))
}

/// The cover of the CB7 in `source`: its first entry, in archive order, with an image's
/// extension (unlike CBZ and CBR, Calibre neither sorts the names nor skips `__MACOSX/`).
pub(super) fn seven_zip_cover<R: Read + Seek>(source: R) -> Result<Option<Cover>, FormatError> {
    let mut reader = ArchiveReader::new(source, Password::empty())?;
    let Some(name) = reader
        .archive()
        .files
        .iter()
        .find(|entry| !entry.is_directory && has_page_extension(&entry.name))
        .map(|entry| entry.name.clone())
    else {
        return Ok(None);
    };
    let data = reader.read_file(&name)?;
    Ok((!data.is_empty()).then(|| Cover::new(data)))
}

/// The index in `names` of the first page in Calibre's order (see [`page_order`]), or `None`
/// if no name is a page (see [`is_page`]).
fn first_page<'a>(names: impl Iterator<Item = &'a str>) -> Option<usize> {
    // `min_by` returns the first of equal names, keeping the archive's order as Python's
    // stable sort does.
    names
        .enumerate()
        .filter(|&(_, name)| is_page(name))
        .min_by(|&(_, left), &(_, right)| page_order(left, right))
        .map(|(index, _)| index)
}

/// Whether `name` is a page Calibre would take from a CBZ or CBR: an image extension, outside
/// `__MACOSX/`.
pub(super) fn is_page(name: &str) -> bool {
    !name.is_empty() && !name.starts_with("__MACOSX/") && has_page_extension(name)
}

/// Whether `name` ends in one of [`PAGE_EXTENSIONS`], ignoring case; a name without a dot is
/// taken as all extension.
fn has_page_extension(name: &str) -> bool {
    let extension = name
        .rsplit_once('.')
        .map_or(name, |(_, extension)| extension);
    PAGE_EXTENSIONS
        .iter()
        .any(|page| page.eq_ignore_ascii_case(extension))
}

/// Calibre's order of page names: by the part before the last dot, then by the extension, each
/// compared naturally (see [`natural_order`]). A name without a dot, or that is only an
/// extension (`.jpg`), counts as a stem without an extension.
pub(super) fn page_order(left: &str, right: &str) -> Ordering {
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
