//! Builds small DOCX packages for tests: a main document, and optionally core properties,
//! application properties and styles, in transitional or strict form.

use std::fmt::Write as _;
use std::io::{Cursor, Write as _};

use zip::ZipWriter;
use zip::write::SimpleFileOptions;

/// Prefix of the transitional Office Open XML names.
const OPENXML: &str = "http://schemas.openxmlformats.org/";

/// What goes into a test DOCX.
#[derive(Debug, Clone)]
pub struct DocxSpec {
    /// The children of `<cp:coreProperties>`, or `None` for no core properties part.
    pub core: Option<String>,
    /// Where the core properties part is stored.
    pub core_path: String,
    /// Whether the package relationships point at the core properties part.
    pub core_relationship: bool,
    /// The children of `<Properties>` in the application properties part, if there is one.
    pub app: Option<String>,
    /// The default language in `word/styles.xml`, if there is a styles part.
    pub style_language: Option<String>,
    /// Whether the package uses the strict (ISO 29500) names.
    pub strict: bool,
}

impl Default for DocxSpec {
    fn default() -> Self {
        Self {
            core: Some(String::new()),
            core_path: "docProps/core.xml".to_owned(),
            core_relationship: true,
            app: None,
            style_language: None,
            strict: false,
        }
    }
}

/// A core properties part with `children`.
pub fn core_part(children: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n<cp:coreProperties \
         xmlns:cp=\"{OPENXML}package/2006/metadata/core-properties\" \
         xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:dcterms=\"http://purl.org/dc/terms/\" \
         xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">{children}</cp:coreProperties>"
    )
}

/// The DOCX `spec` describes, as bytes.
pub fn build_docx(spec: &DocxSpec) -> Vec<u8> {
    let (relationships, wordprocessing, extended) = if spec.strict {
        (
            "http://purl.oclc.org/ooxml/officeDocument/relationships/",
            "http://purl.oclc.org/ooxml/wordprocessingml/main".to_owned(),
            "http://purl.oclc.org/ooxml/officeDocument/extended-properties".to_owned(),
        )
    } else {
        (
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/",
            format!("{OPENXML}wordprocessingml/2006/main"),
            format!("{OPENXML}officeDocument/2006/extended-properties"),
        )
    };
    let mut package_relationships = format!(
        "<Relationship Id=\"rId1\" Type=\"{relationships}officeDocument\" \
         Target=\"word/document.xml\"/>"
    );
    if spec.core.is_some() && spec.core_relationship {
        write!(
            package_relationships,
            "<Relationship Id=\"rId2\" \
             Type=\"{OPENXML}package/2006/relationships/metadata/core-properties\" Target=\"/{}\"/>",
            spec.core_path
        ).expect("write to string");
    }
    if spec.app.is_some() {
        write!(
            package_relationships,
            "<Relationship Id=\"rId3\" Type=\"{relationships}extended-properties\" \
             Target=\"docProps/app.xml\"/>"
        )
        .expect("write to string");
    }

    let mut entries: Vec<(String, String)> = vec![
        (
            "[Content_Types].xml".to_owned(),
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Types \
                 xmlns=\"{OPENXML}package/2006/content-types\"><Default Extension=\"rels\" \
                 ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
                 <Default Extension=\"xml\" ContentType=\"application/xml\"/></Types>"
            ),
        ),
        (
            "_rels/.rels".to_owned(),
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Relationships \
                 xmlns=\"{OPENXML}package/2006/relationships\">{package_relationships}\
                 </Relationships>"
            ),
        ),
        (
            "word/document.xml".to_owned(),
            format!(
                "<?xml version=\"1.0\"?><w:document xmlns:w=\"{wordprocessing}\"><w:body><w:p>\
                 <w:r><w:t>Hello</w:t></w:r></w:p></w:body></w:document>"
            ),
        ),
    ];
    if let Some(children) = &spec.core {
        entries.push((spec.core_path.clone(), core_part(children)));
    }
    if let Some(children) = &spec.app {
        entries.push((
            "docProps/app.xml".to_owned(),
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Properties \
                 xmlns=\"{extended}\"><Application>Word</Application>{children}</Properties>"
            ),
        ));
    }
    if let Some(language) = &spec.style_language {
        entries.push((
            "word/styles.xml".to_owned(),
            format!(
                "<?xml version=\"1.0\"?><w:styles xmlns:w=\"{wordprocessing}\"><w:docDefaults>\
                 <w:rPrDefault><w:rPr><w:lang w:val=\"{language}\"/></w:rPr></w:rPrDefault>\
                 </w:docDefaults></w:styles>"
            ),
        ));
    }

    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, content) in entries {
        writer
            .start_file(name, SimpleFileOptions::default())
            .expect("entry");
        writer.write_all(content.as_bytes()).expect("entry data");
    }
    writer.finish().expect("archive").into_inner()
}
