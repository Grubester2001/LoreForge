//! Reading an EPUB into a [`Publication`] for conversion, as Calibre's EPUB input does: every
//! manifest item with its contents, the spine, the table of contents, the guide, the cover and
//! the metadata.

use std::collections::HashSet;
use std::io::Cursor;
use std::path::Path;

use rayon::prelude::*;
use sha1::{Digest, Sha1};
use zip::ZipArchive;

use super::cover::{OBFUSCATION_ALGORITHMS, encryption_entries};
use super::toc::links;
use super::{entry_text, package_path, uuid_bytes};
use crate::archive::entry_bytes;
use crate::convert::{GuideReference, Publication, Resource, SpineItem, TocLink, guess_media_type};
use crate::cover::opf::{Lenient, major_version};
use crate::cover::{folder_of, resolve, unquote};
use crate::tree::{Element, parse_root};
use crate::{FormatError, ReadContext, opf};

/// The IDPF font obfuscation algorithm: the first 1040 bytes are combined (by exclusive or)
/// with the SHA-1 of the package's unique identifier.
const IDPF_OBFUSCATION: &str = "http://www.idpf.org/2008/embedding";
/// How many leading bytes of a font the IDPF algorithm obfuscates.
const IDPF_LENGTH: usize = 1040;
/// How many leading bytes of a font Adobe's algorithm obfuscates, combined (by exclusive or)
/// with the 16 bytes of the book's UUID.
const ADOBE_LENGTH: usize = 1024;

/// Read the EPUB at `path` into a [`Publication`], reading dates in the system time zone.
///
/// # Errors
///
/// [`FormatError::Io`] or [`FormatError::Zip`] if the file cannot be read as a ZIP archive,
/// [`FormatError::Invalid`] if it lacks a container or package document,
/// [`FormatError::Xml`] if the package document is malformed, and [`FormatError::Encrypted`]
/// if any of its files is protected by DRM.
///
/// # Examples
///
/// ```no_run
/// use loreforge_formats::epub::{read_publication, write_publication};
///
/// let book = read_publication("Dune.epub".as_ref())?;
/// println!("{} files, {} pages", book.resources.len(), book.spine.len());
/// write_publication(&book, "Dune (rebuilt).epub".as_ref())?;
/// # Ok::<(), loreforge_formats::FormatError>(())
/// ```
pub fn read_publication(path: &Path) -> Result<Publication, FormatError> {
    read_publication_from(&std::fs::read(path)?, &ReadContext::now())
}

/// Read the EPUB whose bytes are `bytes` into a [`Publication`], reading dates with `context`.
///
/// The files are decompressed on every core.
///
/// # Errors
///
/// As [`read_publication`].
pub fn read_publication_from(
    bytes: &[u8],
    context: &ReadContext,
) -> Result<Publication, FormatError> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))?;
    let package_path = package_path(&mut archive)?;
    let package_text = entry_text(&mut archive, &package_path)?;
    let root = parse_root(&package_text, "the OPF package")?;
    let metadata = opf::read_metadata(&package_text, context)?;
    let base = folder_of(&package_path);
    let package = Lenient::new(&root);
    // The NCX is left out: an output writes its own table of contents from `toc`.
    let ncx = package.ncx_link().and_then(|link| resolve(base, link));
    let nav = package.nav_link().and_then(|link| resolve(base, link));

    let mut seen = HashSet::new();
    let items: Vec<(String, String)> = package
        .manifest()
        .filter_map(|(href, media_type)| {
            let path = resolve(base, href)?;
            let media_type = media_type
                .map(|kind| kind.trim().to_ascii_lowercase())
                .filter(|kind| !kind.is_empty())
                .unwrap_or_else(|| guess_media_type(&path).to_owned());
            (ncx.as_ref() != Some(&path) && seen.insert(path.clone())).then_some((path, media_type))
        })
        .collect();

    let (resources, unique_identifier) = read_resources(&mut archive, &root.element, items)?;

    let present: HashSet<&str> = resources
        .iter()
        .map(|resource| resource.path.as_str())
        .collect();
    let spine = package
        .spine_entries()
        .into_iter()
        .filter_map(|(href, linear)| {
            let path = resolve(base, href)?;
            present
                .contains(path.as_str())
                .then_some(SpineItem { path, linear })
        })
        .collect();
    let toc = links(&mut archive, nav.as_deref(), ncx.as_deref())
        .into_iter()
        .filter(|link| present.contains(link.page.as_str()))
        .map(|link| TocLink {
            title: link.title,
            depth: link.depth,
            path: link.page,
            fragment: link.fragment,
        })
        .collect();
    let guide = package
        .guide()
        .into_iter()
        .filter_map(|(kind, title, href)| {
            let (href, fragment) = split_fragment(&href);
            let path = resolve(base, href)?;
            present.contains(path.as_str()).then(|| GuideReference {
                kind: kind.to_owned(),
                title: title.to_owned(),
                path,
                fragment: fragment.map(str::to_owned),
            })
        })
        .collect();
    let cover = package
        .raster_cover(major_version(&root))
        .or_else(|| package.guide_raster_cover())
        .and_then(|link| resolve(base, link))
        .filter(|path| present.contains(path.as_str()));

    Ok(Publication {
        metadata,
        unique_identifier,
        resources,
        spine,
        toc,
        guide,
        cover,
    })
}

/// The contents of the manifest `items` (each a path and media type) of the EPUB `archive`,
/// whose package document is `root`, obfuscated fonts restored; and the package's unique
/// identifier.
///
/// Each rayon thread reads from its own clone of the archive (`map_init`); clones share the
/// parsed central directory, so cloning is cheap. Missing files are left out, as Calibre drops
/// manifest items it cannot find.
///
/// # Errors
///
/// [`FormatError::Encrypted`] if any item is protected by DRM, [`FormatError::Zip`] or
/// [`FormatError::Io`] if an entry cannot be read.
fn read_resources(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    root: &Element,
    items: Vec<(String, String)>,
) -> Result<(Vec<Resource>, Option<String>), FormatError> {
    let encrypted = encryption_entries(archive)?;
    let algorithm_of = |path: &str| {
        encrypted
            .iter()
            .find(|(uri, _)| unquote(uri) == path)
            .map(|(_, algorithm)| algorithm.as_str())
    };
    let is_protected = items.iter().any(|(path, _)| {
        algorithm_of(path).is_some_and(|algorithm| !OBFUSCATION_ALGORITHMS.contains(&algorithm))
    });
    if is_protected {
        return Err(FormatError::Encrypted {
            reason: "the book's files are protected by DRM",
        });
    }

    let identifiers = identifiers(root);
    let unique_identifier = root
        .attribute("unique-identifier")
        .and_then(|wanted| identifiers.iter().find(|(id, _)| *id == Some(wanted)))
        .map(|(_, value)| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    let keys = Keys::new(unique_identifier.as_deref(), &identifiers);

    let resources = items
        .into_par_iter()
        .map_init(
            || archive.clone(),
            |archive, (path, media_type)| -> Result<Option<Resource>, FormatError> {
                let Some(mut data) = entry_bytes(archive, &path)? else {
                    tracing::warn!(path, "manifest item missing from the EPUB; left out");
                    return Ok(None);
                };
                if let Some(algorithm) = algorithm_of(&path) {
                    keys.deobfuscate(algorithm, &mut data);
                }
                Ok(Some(Resource {
                    path,
                    media_type,
                    data,
                }))
            },
        )
        // `collect` into a `Result` stops at the first error; `flatten` drops the `None`s.
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    Ok((resources, unique_identifier))
}

/// `href` split into its path and its `#fragment` (without the `#`), if it has a non-empty one.
fn split_fragment(href: &str) -> (&str, Option<&str>) {
    href.split_once('#')
        .map_or((href, None), |(path, fragment)| {
            (path, Some(fragment).filter(|fragment| !fragment.is_empty()))
        })
}

/// Every `identifier` element of the package `root`, in order: its `id`, if any, and its text.
fn identifiers(root: &Element) -> Vec<(Option<&str>, String)> {
    let mut found = Vec::new();
    root.visit_descendants(&mut |element, _| {
        if element.local_name() == "identifier" {
            let mut text = String::new();
            element.text_content(&mut text);
            found.push((element.attribute("id"), text));
        }
    });
    found
}

/// The keys of the two font obfuscation algorithms, for a book's identifiers.
#[derive(Debug)]
struct Keys {
    /// The SHA-1 of the unique identifier with its white space removed (IDPF).
    idpf: Option<[u8; 20]>,
    /// The bytes of the book's UUID: the unique identifier's if it is one, else the first
    /// identifier that is (Adobe).
    adobe: Option<[u8; 16]>,
}

impl Keys {
    /// The keys for a book whose unique identifier is `unique` and whose identifiers are
    /// `identifiers`.
    fn new(unique: Option<&str>, identifiers: &[(Option<&str>, String)]) -> Self {
        let idpf = unique.map(|unique| {
            let compact: String = unique
                .chars()
                .filter(|character| !matches!(character, ' ' | '\t' | '\r' | '\n'))
                .collect();
            Sha1::digest(compact.as_bytes()).into()
        });
        let adobe = unique
            .into_iter()
            .chain(identifiers.iter().map(|(_, value)| value.as_str()))
            .find_map(uuid_bytes);
        Self { idpf, adobe }
    }

    /// Undo the obfuscation `algorithm` on the font `data`; anything else (or a missing key)
    /// leaves it as it is.
    fn deobfuscate(&self, algorithm: &str, data: &mut [u8]) {
        let (key, length): (&[u8], usize) = match algorithm {
            IDPF_OBFUSCATION => match &self.idpf {
                Some(key) => (key, IDPF_LENGTH),
                None => return,
            },
            _ => match &self.adobe {
                Some(key) if OBFUSCATION_ALGORITHMS.contains(&algorithm) => (key, ADOBE_LENGTH),
                _ => return,
            },
        };
        // XOR is its own inverse, so applying the key again restores the font.
        for (byte, key_byte) in data.iter_mut().take(length).zip(key.iter().cycle()) {
            *byte ^= key_byte;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuids_are_read_with_or_without_prefix_and_dashes() {
        let expected = [
            0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0, 0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc,
            0xde, 0xf0,
        ];
        assert_eq!(
            uuid_bytes("urn:uuid:12345678-9abc-def0-1234-56789ABCDEF0"),
            Some(expected)
        );
        assert_eq!(
            uuid_bytes("123456789abcdef0123456789abcdef0"),
            Some(expected)
        );
        assert_eq!(uuid_bytes("isbn:9780441013593"), None);
        assert_eq!(uuid_bytes("123456789abcdef0123456789abcdefg"), None);
    }

    #[test]
    fn fragments_are_split_from_links() {
        assert_eq!(split_fragment("a.xhtml#n1"), ("a.xhtml", Some("n1")));
        assert_eq!(split_fragment("a.xhtml#"), ("a.xhtml", None));
        assert_eq!(split_fragment("a.xhtml"), ("a.xhtml", None));
    }

    #[test]
    fn idpf_obfuscation_is_undone_with_the_unique_identifier() {
        let keys = Keys::new(Some(" urn:uuid:x \n"), &[]);
        let key: [u8; 20] = Sha1::digest(b"urn:uuid:x").into();
        let font: Vec<u8> = (0..2000_u32).map(|n| (n % 251) as u8).collect();
        let mut obfuscated = font.clone();
        for (byte, key_byte) in obfuscated.iter_mut().take(1040).zip(key.iter().cycle()) {
            *byte ^= key_byte;
        }

        keys.deobfuscate(IDPF_OBFUSCATION, &mut obfuscated);

        assert_eq!(obfuscated, font);
    }

    #[test]
    fn adobe_obfuscation_is_undone_with_the_first_uuid() {
        let identifiers = [
            (None, "isbn:1".to_owned()),
            (
                None,
                "urn:uuid:00112233-4455-6677-8899-aabbccddeeff".to_owned(),
            ),
        ];
        let keys = Keys::new(Some("isbn:1"), &identifiers);
        let mut font = vec![0_u8; 1100];

        keys.deobfuscate("http://ns.adobe.com/pdf/enc#RC", &mut font);

        assert_eq!(&font[..3], &[0x00, 0x11, 0x22]);
        assert_eq!(font[16], 0x00);
        assert_eq!(font[1023], 0xff);
        // Only the first 1024 bytes were obfuscated.
        assert_eq!(font[1024], 0);
    }
}
