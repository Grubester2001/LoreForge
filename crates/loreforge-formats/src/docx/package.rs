//! The parts of a DOCX package that hold metadata, found through its relationships the way
//! Calibre finds them.

use std::io::{Read, Seek};

use encoding_rs::UTF_8;
use zip::ZipArchive;
use zip::result::ZipError;

use crate::FormatError;
use crate::tree::parse_root;
use crate::xml::decode_xml;

/// The package relationships, which name the other parts.
pub(super) const RELATIONSHIPS: &str = "_rels/.rels";
/// The content types of the package's parts.
pub(super) const CONTENT_TYPES: &str = "[Content_Types].xml";
/// The styles part, which holds the default language. Calibre reads it from this fixed place.
pub(super) const STYLES: &str = "word/styles.xml";
/// Where new core properties go.
pub(super) const DEFAULT_CORE: &str = "docProps/core.xml";
/// Where new application properties go.
pub(super) const DEFAULT_APP: &str = "docProps/app.xml";

/// Relationship type of the core properties (the same in transitional and strict packages).
pub(super) const CORE_TYPE: &str =
    "http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties";
/// Relationship type of the main document in a strict package.
const STRICT_DOCUMENT_TYPE: &str =
    "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument";

/// The names that differ between transitional and strict packages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Flavor {
    /// Relationship type of the application properties.
    pub(super) app_type: &'static str,
    /// Namespace of the application properties.
    pub(super) app_namespace: &'static str,
    /// Namespace of `WordprocessingML`, which the styles part uses.
    pub(super) wordprocessing: &'static str,
}

/// Transitional (ECMA-376) names, which nearly every DOCX uses.
const TRANSITIONAL: Flavor = Flavor {
    app_type: "http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties",
    app_namespace: "http://schemas.openxmlformats.org/officeDocument/2006/extended-properties",
    wordprocessing: "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
};
/// Strict (ISO 29500) names.
const STRICT: Flavor = Flavor {
    app_type: "http://purl.oclc.org/ooxml/officeDocument/relationships/extended-properties",
    app_namespace: "http://purl.oclc.org/ooxml/officeDocument/extended-properties",
    wordprocessing: "http://purl.oclc.org/ooxml/wordprocessingml/main",
};

/// Where a package keeps its metadata.
#[derive(Debug)]
pub(super) struct Parts {
    /// The text of the package relationships.
    pub(super) relationships: String,
    /// The core properties part: the one the relationships name, else one called
    /// `docProps/core.xml` (any case). It may be missing from the archive.
    pub(super) core: Option<String>,
    /// The application properties part the relationships name, if any.
    pub(super) app: Option<String>,
    /// Transitional or strict names.
    pub(super) flavor: Flavor,
}

impl Parts {
    /// Find the metadata parts of `archive`.
    ///
    /// # Errors
    ///
    /// [`FormatError::Invalid`] without package relationships, [`FormatError::Xml`] if they are
    /// malformed, and [`FormatError::Zip`] if the archive cannot be read.
    pub(super) fn of<R: Read + Seek>(archive: &mut ZipArchive<R>) -> Result<Self, FormatError> {
        let relationships = part_text(archive, RELATIONSHIPS)?.ok_or(FormatError::Invalid {
            format: "DOCX",
            reason: "it has no package relationships (_rels/.rels)",
        })?;
        let root = parse_root(&relationships, "the DOCX package relationships")?;
        // As in Calibre, a later relationship of a type replaces an earlier one.
        let (mut core, mut transitional_app, mut strict_app, mut strict) =
            (None, None, None, false);
        for relationship in root.element.elements() {
            let (Some(kind), Some(target)) = (
                relationship.attribute("Type"),
                relationship.attribute("Target"),
            ) else {
                continue;
            };
            if relationship.local != "Relationship" {
                continue;
            }
            let target = target.trim_start_matches('/');
            match kind {
                CORE_TYPE => core = Some(target),
                STRICT_DOCUMENT_TYPE => strict = true,
                kind if kind == TRANSITIONAL.app_type => transitional_app = Some(target),
                kind if kind == STRICT.app_type => strict_app = Some(target),
                _ => {}
            }
        }
        let flavor = if strict { STRICT } else { TRANSITIONAL };
        let app = if strict { strict_app } else { transitional_app };
        let core = core.map(str::to_owned).or_else(|| {
            archive
                .file_names()
                .filter_map(Result::ok)
                .find(|name| name.eq_ignore_ascii_case(DEFAULT_CORE))
                .map(std::borrow::Cow::into_owned)
        });
        let app = app.map(str::to_owned);
        Ok(Self {
            relationships,
            core,
            app,
            flavor,
        })
    }
}

/// The text of the part `name`, or `None` if the archive has no such entry.
///
/// # Errors
///
/// [`FormatError::Zip`] or [`FormatError::Io`] if the entry cannot be read.
pub(super) fn part_text<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
) -> Result<Option<String>, FormatError> {
    let mut entry = match archive.by_name(name) {
        Ok(entry) => entry,
        Err(ZipError::FileNotFound) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    // `size()` only sizes the buffer, so a wrong value is harmless.
    let mut bytes = Vec::with_capacity(usize::try_from(entry.size()).unwrap_or(0));
    entry.read_to_end(&mut bytes)?;
    Ok(Some(decode_xml(&bytes, UTF_8).into_owned()))
}
