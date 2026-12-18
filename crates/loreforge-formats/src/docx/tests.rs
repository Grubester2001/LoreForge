//! Tests of DOCX reading and writing. The expected values are what Calibre's `ebook-meta`
//! reads from the same packages.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use super::*;

// The DOCX builder shared with the Calibre comparison tests.
#[path = "../../tests/common/docx.rs"]
pub(super) mod docx_builder;

use docx_builder::{DocxSpec, build_docx};

/// Every property Calibre reads, some of them several times.
pub(super) const FULL_CORE: &str = "<dc:title>  Dune   Messiah </dc:title><dc:subject>sub, one</dc:subject><dc:subject> two </dc:subject><cp:keywords>k1; k2\u{ff0c}k3 , ,k4</cp:keywords><cp:keywords>k5</cp:keywords><dc:creator>Frank Herbert &amp; Brian Herbert</dc:creator><dc:creator>Tom and Jerry</dc:creator><dc:description>Line one_x000d_\nLine <b>two</b> tail</dc:description><dc:language>fr-FR</dc:language><dc:language>xx</dc:language><dc:language>de</dc:language><dcterms:created xsi:type=\"dcterms:W3CDTF\">2001-02-03T04:05:06Z</dcterms:created><cp:category>cat</cp:category>";

/// Write the DOCX `spec` describes to `name` in `folder`.
fn write_docx(folder: &Path, name: &str, spec: &DocxSpec) -> Result<PathBuf, FormatError> {
    let path = folder.join(name);
    std::fs::write(&path, build_docx(spec))?;
    Ok(path)
}

fn full_spec() -> DocxSpec {
    DocxSpec {
        core: Some(FULL_CORE.to_owned()),
        app: Some("<Company> Ace  Books </Company>".to_owned()),
        style_language: Some("es-ES".to_owned()),
        ..DocxSpec::default()
    }
}

fn full_expected() -> BookMetadata {
    let strings = |values: &[&str]| values.iter().map(|&value| value.to_owned()).collect();
    BookMetadata {
        title: Some("Dune Messiah".to_owned()),
        authors: strings(&["Frank Herbert", "Brian Herbert", "Tom", "Jerry"]),
        author_sort: Some("Herbert, Frank & Herbert, Brian & Tom & Jerry".to_owned()),
        tags: strings(&["sub_ one", "two", "k1", "k2", "k3", "k4", "k5"]),
        comments: Some("Line one\nLine two tail".to_owned()),
        languages: strings(&["fra", "deu"]),
        publisher: Some("Ace Books".to_owned()),
        ..BookMetadata::default()
    }
}

#[test]
fn every_field_reads_like_calibre() -> Result<(), FormatError> {
    let folder = tempfile::tempdir()?;
    let path = write_docx(folder.path(), "full.docx", &full_spec())?;

    assert_eq!(read_metadata(&path)?, full_expected());
    Ok(())
}

#[test]
fn parts_are_found_like_calibre() -> Result<(), FormatError> {
    let folder = tempfile::tempdir()?;
    let cases = [
        (
            "style.docx",
            DocxSpec {
                core: Some("<dc:title>S</dc:title>".to_owned()),
                style_language: Some("de-DE".to_owned()),
                ..DocxSpec::default()
            },
            Some("S"),
            vec!["deu"],
        ),
        (
            "bad_style.docx",
            DocxSpec {
                core: Some("<dc:title>S2</dc:title><dc:language>  </dc:language>".to_owned()),
                style_language: Some("zz-ZZ".to_owned()),
                ..DocxSpec::default()
            },
            Some("S2"),
            vec![],
        ),
        (
            "custom_path.docx",
            DocxSpec {
                core: Some("<dc:title>Custom</dc:title>".to_owned()),
                core_path: "meta/props.xml".to_owned(),
                ..DocxSpec::default()
            },
            Some("Custom"),
            vec![],
        ),
        (
            "no_relationship.docx",
            DocxSpec {
                core: Some("<dc:title>NoRel</dc:title>".to_owned()),
                core_relationship: false,
                ..DocxSpec::default()
            },
            Some("NoRel"),
            vec![],
        ),
        (
            "strict.docx",
            DocxSpec {
                core: Some("<dc:title>Strict</dc:title>".to_owned()),
                strict: true,
                style_language: Some("pt-BR".to_owned()),
                ..DocxSpec::default()
            },
            Some("Strict"),
            vec!["por"],
        ),
        (
            "nested_title.docx",
            DocxSpec {
                core: Some("<dc:title><x>inner</x>tail</dc:title>".to_owned()),
                ..DocxSpec::default()
            },
            None,
            vec![],
        ),
        (
            "no_core.docx",
            DocxSpec {
                core: None,
                ..DocxSpec::default()
            },
            None,
            vec![],
        ),
    ];
    for (name, spec, title, languages) in cases {
        let path = write_docx(folder.path(), name, &spec)?;

        let metadata = read_metadata(&path)?;

        assert_eq!(metadata.title.as_deref(), title, "{name}");
        assert_eq!(metadata.languages, languages, "{name}");
    }
    Ok(())
}

#[test]
fn empty_values_are_ignored() -> Result<(), FormatError> {
    let folder = tempfile::tempdir()?;
    let spec = DocxSpec {
        core: Some(
            "<dc:title>   </dc:title><dc:creator> </dc:creator><dc:description>  </dc:description>"
                .to_owned(),
        ),
        app: Some("<Company/>".to_owned()),
        ..DocxSpec::default()
    };
    let path = write_docx(folder.path(), "empty.docx", &spec)?;

    assert_eq!(read_metadata(&path)?, BookMetadata::default());
    Ok(())
}

#[test]
fn packages_without_relationships_are_invalid() -> Result<(), FormatError> {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("bare.docx");
    let mut writer = zip::ZipWriter::new(std::fs::File::create(&path)?);
    writer.start_file(
        "word/document.xml",
        zip::write::SimpleFileOptions::default(),
    )?;
    writer.finish()?;

    assert!(matches!(
        read_metadata(&path),
        Err(FormatError::Invalid { .. })
    ));
    Ok(())
}

/// Metadata with every field DOCX keeps, and some it does not.
fn written() -> BookMetadata {
    BookMetadata {
        title: Some("Children of Dune <2>".to_owned()),
        title_sort: Some("Children".to_owned()),
        authors: vec!["Frank Herbert".to_owned(), "Plato".to_owned()],
        author_sort: Some("Herbert, Frank & Plato".to_owned()),
        tags: vec!["sf".to_owned(), "a, b; c".to_owned()],
        comments: Some("<p>Spice &amp; sand</p>".to_owned()),
        languages: vec!["deu".to_owned(), "eng".to_owned()],
        publisher: Some("Ace & Co".to_owned()),
        ..BookMetadata::default()
    }
}

/// What a DOCX keeps of [`written`].
fn kept() -> BookMetadata {
    BookMetadata {
        title_sort: None,
        tags: vec!["sf".to_owned(), "a_ b_ c".to_owned()],
        languages: vec!["deu".to_owned()],
        ..written()
    }
}

/// The text of the entry `name` of the archive at `path`.
fn entry(path: &Path, name: &str) -> Result<String, FormatError> {
    let mut archive = ZipArchive::new(std::fs::File::open(path)?)?;
    let mut text = String::new();
    archive.by_name(name)?.read_to_string(&mut text)?;
    Ok(text)
}

#[test]
fn written_metadata_reads_back_and_other_properties_stay() -> Result<(), FormatError> {
    let folder = tempfile::tempdir()?;
    let path = write_docx(folder.path(), "full.docx", &full_spec())?;

    write_metadata(&path, &written())?;

    assert_eq!(read_metadata(&path)?, kept());
    let core = entry(&path, "docProps/core.xml")?;
    assert!(core.starts_with(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n<cp:coreProperties"
    ));
    assert!(core.contains("<cp:category>cat</cp:category>"));
    assert!(core.contains("<dc:language>de</dc:language>"));
    assert!(!core.contains("dc:subject"));
    assert!(core.contains("<dc:creator>Frank Herbert &amp; Plato</dc:creator>"));
    assert!(entry(&path, "word/document.xml")?.contains("Hello"));
    Ok(())
}

#[test]
fn clearing_fields_removes_them() -> Result<(), FormatError> {
    let folder = tempfile::tempdir()?;
    let spec = DocxSpec {
        style_language: None,
        ..full_spec()
    };
    let path = write_docx(folder.path(), "full.docx", &spec)?;

    write_metadata(&path, &BookMetadata::default())?;

    assert_eq!(read_metadata(&path)?, BookMetadata::default());
    assert!(entry(&path, "docProps/core.xml")?.contains("<cp:category>cat</cp:category>"));
    Ok(())
}

#[test]
fn missing_parts_are_created_with_relationships_and_content_types() -> Result<(), FormatError> {
    let folder = tempfile::tempdir()?;
    for strict in [false, true] {
        let spec = DocxSpec {
            core: None,
            strict,
            ..DocxSpec::default()
        };
        let path = write_docx(folder.path(), "bare.docx", &spec)?;

        write_metadata(&path, &written())?;

        assert_eq!(read_metadata(&path)?, kept(), "strict: {strict}");
        let relationships = entry(&path, "_rels/.rels")?;
        assert!(relationships.contains("Id=\"rId2\""));
        assert!(relationships.contains("Target=\"docProps/app.xml\""));
        let content_types = entry(&path, "[Content_Types].xml")?;
        assert!(content_types.contains(
            "<Override PartName=\"/docProps/core.xml\" \
             ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/>"
        ));
    }
    Ok(())
}

#[test]
fn indentation_and_prefixes_are_kept() -> Result<(), FormatError> {
    let text = "<?xml version=\"1.0\"?>\n<p:coreProperties xmlns:p=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\">\n  <p:revision>3</p:revision>\n</p:coreProperties>\n";
    let metadata = BookMetadata {
        title: Some("T".to_owned()),
        tags: vec!["x".to_owned()],
        ..BookMetadata::default()
    };

    let written = write::edit_part(text, "core", |root| write::write_core(root, &metadata))?;

    assert_eq!(
        String::from_utf8(written).expect("UTF-8"),
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:coreProperties xmlns:p=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n  <dc:title>T</dc:title>\n  <p:keywords>x</p:keywords>\n  <p:revision>3</p:revision>\n</p:coreProperties>\n"
    );
    Ok(())
}
