//! Reading an HTML book into a [`Publication`] for conversion, as Calibre's HTML input does:
//! the document given and the documents it links to, the pictures, style sheets and other files
//! they use, and the files those style sheets name.
//!
//! Links are followed up to five levels deep (Calibre's default): the documents found make the
//! spine, in the order a depth-first walk of their links meets them, as Calibre orders them; a
//! document one level further is kept (so links to it work) but is not part of the spine, and
//! its links are not followed. Each document is made well-formed XHTML with its title, style
//! sheets and `<style>` blocks kept, and the files keep the folders they are in, relative to the
//! folder that holds them all, so links between them work as written. A link whose spelling
//! differs from the file it reaches (`../text/a.html` within `text`, or other letter case on a
//! file system that ignores case) is rewritten to the file's own path.
//!
//! The table of contents is left empty; structure detection finds chapters for every format.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use rayon::prelude::*;

use super::decode;
use crate::convert::{
    Publication, Resource, SpineItem, XHTML_END, guess_media_type, push_xhtml_head, quote,
};
use crate::cover::unquote;
use crate::markup::{Converted, Dialect, convert, css_references};
use crate::xml::push_attribute;
use crate::{FormatError, ReadContext};

/// How many levels of links are followed from the first document, as in Calibre.
const MAX_LEVELS: usize = 5;
/// The extensions of the HTML documents links are followed to.
const HTML_EXTENSIONS: &[&str] = &["html", "htm", "xhtml", "xht", "shtml"];

/// Read the HTML book whose first document is `path` into a [`Publication`].
///
/// The book's metadata is read from the first document as [`super::read_metadata`] reads it; a
/// book without a title takes the file's name, as in Calibre.
///
/// # Errors
///
/// [`FormatError::Io`] if the first document cannot be read. A linked file that cannot be read
/// is left out.
///
/// # Examples
///
/// ```no_run
/// use loreforge_formats::epub::write_publication;
/// use loreforge_formats::html::read_publication;
///
/// let book = read_publication("site/index.html".as_ref())?;
/// write_publication(&book, "site.epub".as_ref())?;
/// # Ok::<(), loreforge_formats::FormatError>(())
/// ```
pub fn read_publication(path: &Path) -> Result<Publication, FormatError> {
    read_publication_with(path, &ReadContext::now())
}

/// [`read_publication`] with an explicit [`ReadContext`] for dates.
///
/// # Errors
///
/// As [`read_publication`].
pub fn read_publication_with(
    path: &Path,
    context: &ReadContext,
) -> Result<Publication, FormatError> {
    // `canonicalize` gives the file's full path with links resolved, so each file is found once
    // however it is linked to.
    let start = std::fs::canonicalize(path)?;
    let first = Document::load(start)?;
    let mut metadata = super::read_metadata_with(path, context)?;
    if metadata.title.is_none() {
        metadata.title = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned());
    }
    let found = discover(first);
    let files = gather(found.files);
    let all_paths: Vec<&Path> = found
        .documents
        .iter()
        .flatten()
        .map(|document| document.path.as_path())
        .chain(files.iter().map(|(path, _)| path.as_path()))
        .collect();
    let root = common_folder(all_paths.iter().copied());
    let book_paths: HashMap<&Path, Vec<String>> = all_paths
        .iter()
        .map(|&path| (path, book_path(path, &root)))
        .collect();

    let title = metadata.title.as_deref().unwrap_or("Unknown");
    let order: Vec<usize> = spine_order(&found.graph, &found.depths)
        .into_iter()
        .filter(|&number| found.documents[number].is_some())
        .collect();
    let in_spine: HashSet<usize> = order.iter().copied().collect();
    // The spine's documents in order, then the documents past the last level.
    let documents: Vec<&Document> = order
        .iter()
        .copied()
        .chain((0..found.documents.len()).filter(|number| !in_spine.contains(number)))
        .filter_map(|number| found.documents[number].as_ref())
        .collect();
    let mut resources: Vec<Resource> = documents
        .par_iter()
        .map(|document| document.page(title, &book_paths))
        .collect();
    let spine = resources
        .iter()
        .take(order.len())
        .map(|page| SpineItem {
            path: page.path.clone(),
            linear: true,
        })
        .collect();
    let file_paths: Vec<String> = files
        .iter()
        .map(|(path, _)| book_paths[path.as_path()].join("/"))
        .collect();
    resources.extend(
        file_paths
            .into_iter()
            .zip(files)
            .map(|(path, (_, data))| Resource {
                media_type: guess_media_type(&path).to_owned(),
                path,
                data,
            }),
    );
    Ok(Publication {
        metadata,
        resources,
        spine,
        ..Publication::default()
    })
}

/// A document of the book, converted.
#[derive(Debug)]
struct Document {
    /// Its full path.
    path: PathBuf,
    /// Its head, and what it links to.
    converted: Converted,
    /// Its body, as XHTML.
    body: String,
    /// The files its links lead to that exist: each link as written, and the file's full path.
    links: Vec<(String, PathBuf)>,
}

impl Document {
    /// Read and convert the document at the full path `path`.
    ///
    /// # Errors
    ///
    /// [`FormatError::Io`] if it cannot be read.
    fn load(path: PathBuf) -> Result<Self, FormatError> {
        let bytes = std::fs::read(&path)?;
        let text = decode(&bytes);
        let mut body = String::with_capacity(text.len() + text.len() / 8);
        let converted = convert(&mut body, &text, Dialect::Html);
        let folder = path.parent().unwrap_or(&path);
        // Finding a file asks the file system, which is slow (on Windows above all), so a page
        // with many links (a table of contents) finds them on every core.
        let links = converted
            .references
            .par_iter()
            .filter_map(|link| Some((link.clone(), resolve(folder, link)?)))
            .collect();
        Ok(Self {
            path,
            converted,
            body,
            links,
        })
    }

    /// The document as a page of the book titled `title`, its links that do not spell the
    /// path of the file they reach rewritten; `book_paths` are every file's path in the book.
    fn page(&self, title: &str, book_paths: &HashMap<&Path, Vec<String>>) -> Resource {
        let own = &book_paths[self.path.as_path()];
        let folder = &own[..own.len() - 1];
        // Borrowed as they are, and copied only if a link must be rewritten.
        let mut head = Cow::Borrowed(self.converted.head.as_str());
        let mut body = Cow::Borrowed(self.body.as_str());
        for (written, target) in &self.links {
            let Some(target) = book_paths.get(target.as_path()) else {
                continue;
            };
            let (file, rest) = written
                .find(['#', '?'])
                .map_or((written.as_str(), ""), |at| written.split_at(at));
            if lexical_path(folder, &unquote(file)).as_ref() == Some(target) {
                continue;
            }
            let fixed = format!("{}{rest}", quote(&relative(folder, target)));
            for text in [&mut head, &mut body] {
                relink(text.to_mut(), written, &fixed);
            }
        }
        let mut page = String::with_capacity(body.len() + head.len() + 256);
        push_xhtml_head(&mut page, self.converted.title.as_deref().unwrap_or(title));
        page.push_str(&head);
        page.push_str("\n</head>\n<body");
        page.push_str(&self.converted.body_attributes);
        page.push_str(">\n");
        page.push_str(&body);
        page.push('\n');
        page.push_str(XHTML_END);
        Resource {
            path: own.join("/"),
            media_type: "application/xhtml+xml".to_owned(),
            data: page.into_bytes(),
        }
    }
}

/// What following the links from the first document found.
#[derive(Debug)]
struct Found {
    /// The documents, in the order they were found; `None` for one that could not be read.
    documents: Vec<Option<Document>>,
    /// How many links each document is from the first.
    depths: Vec<usize>,
    /// The documents each document links to, by number, in the order of its links.
    graph: Vec<Vec<usize>>,
    /// The other files the documents link to, in the order they were found.
    files: Vec<PathBuf>,
}

/// Follow the links from `first`, a level at a time, each level's documents read on every core.
fn discover(first: Document) -> Found {
    let mut numbers = HashMap::from([(first.path.clone(), 0)]);
    let mut found = Found {
        documents: vec![Some(first)],
        depths: vec![0],
        graph: vec![Vec::new()],
        files: Vec::new(),
    };
    let mut other_files = HashSet::new();
    let mut level = vec![0];
    while !level.is_empty() {
        let mut next: Vec<(usize, PathBuf)> = Vec::new();
        for &number in &level {
            let Some(document) = &found.documents[number] else {
                continue;
            };
            // Documents past the last level are kept, but their links are not followed.
            let follow = found.depths[number] <= MAX_LEVELS;
            let depth = found.depths[number] + 1;
            for (_, target) in &document.links {
                if !is_html(target) {
                    if other_files.insert(target.clone()) {
                        found.files.push(target.clone());
                    }
                } else if follow {
                    // A document seen for the first time takes the next number.
                    let linked = *numbers.entry(target.clone()).or_insert_with(|| {
                        let new = found.depths.len();
                        found.depths.push(depth);
                        found.graph.push(Vec::new());
                        next.push((new, target.clone()));
                        new
                    });
                    found.graph[number].push(linked);
                }
            }
        }
        let loaded: Vec<Option<Document>> = next
            .par_iter()
            .map(|(_, path)| Document::load(path.clone()).ok())
            .collect();
        found.documents.extend(loaded);
        level = next.into_iter().map(|(number, _)| number).collect();
    }
    found
}

/// The documents of the spine, by number: those up to the last level, in the order a
/// depth-first walk of `graph` from the first meets them.
fn spine_order(graph: &[Vec<usize>], depths: &[usize]) -> Vec<usize> {
    let mut order = Vec::with_capacity(graph.len());
    let mut visited = vec![false; graph.len()];
    let mut pending = vec![0];
    while let Some(number) = pending.pop() {
        if std::mem::replace(&mut visited[number], true) || depths[number] > MAX_LEVELS {
            continue;
        }
        order.push(number);
        // Pushed last first, so the first link is walked first.
        pending.extend(
            graph[number]
                .iter()
                .rev()
                .filter(|&&linked| !visited[linked]),
        );
    }
    order
}

/// Read `paths` and the files the style sheets among them name, each round of files on every
/// core; a file that cannot be read is left out.
fn gather(paths: Vec<PathBuf>) -> Vec<(PathBuf, Vec<u8>)> {
    let mut seen: HashSet<PathBuf> = paths.iter().cloned().collect();
    let mut files = Vec::with_capacity(paths.len());
    let mut round = paths;
    while !round.is_empty() {
        let read: Vec<(PathBuf, Option<Vec<u8>>)> = round
            .into_par_iter()
            .map(|path| {
                let data = std::fs::read(&path).ok();
                (path, data)
            })
            .collect();
        round = Vec::new();
        for (path, data) in read {
            let Some(data) = data else {
                continue;
            };
            if has_extension(&path, &["css"]) {
                let mut references = Vec::new();
                css_references(&String::from_utf8_lossy(&data), &mut references);
                let folder = path.parent().unwrap_or(&path);
                for reference in references {
                    if let Some(target) = resolve(folder, &reference)
                        && seen.insert(target.clone())
                    {
                        round.push(target);
                    }
                }
            }
            files.push((path, data));
        }
    }
    files
}

/// The full path of the existing file the link `link` in a document in `folder` leads to;
/// `None` for links within the document, to the web or other schemes, to absolute paths, or to
/// files that do not exist.
fn resolve(folder: &Path, link: &str) -> Option<PathBuf> {
    let file = link.split(['#', '?']).next().unwrap_or_default();
    if file.is_empty() || file.starts_with(['/', '\\']) || has_scheme(file) {
        return None;
    }
    let path = std::fs::canonicalize(folder.join(unquote(file).as_ref())).ok()?;
    path.is_file().then_some(path)
}

/// Whether `link` starts with a URL scheme (`http:`, `mailto:`, `data:`).
fn has_scheme(link: &str) -> bool {
    link.find(':').is_some_and(|colon| {
        let scheme = &link[..colon];
        scheme.starts_with(|first: char| first.is_ascii_alphabetic())
            && scheme
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
    })
}

/// Whether `path` is an HTML document.
fn is_html(path: &Path) -> bool {
    has_extension(path, HTML_EXTENSIONS)
}

/// Whether `path`'s extension is one of `extensions` (in lower case), in any case.
fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension().is_some_and(|extension| {
        let extension = extension.to_string_lossy();
        extensions
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    })
}

/// The deepest folder that holds every file of `paths`.
fn common_folder<'a>(paths: impl Iterator<Item = &'a Path>) -> PathBuf {
    let mut root: Option<PathBuf> = None;
    for path in paths {
        let folder = path.parent().unwrap_or(path);
        root = Some(match root {
            None => folder.to_path_buf(),
            Some(root) => root
                .components()
                .zip(folder.components())
                .take_while(|(ours, theirs)| ours == theirs)
                .map(|(ours, _)| ours)
                .collect(),
        });
    }
    root.unwrap_or_default()
}

/// The path of the file `path` within the book whose files are all in `root`, as its parts.
fn book_path(path: &Path, root: &Path) -> Vec<String> {
    // A file outside `root` cannot happen, as `root` holds every file; its name is the fallback.
    let inside = path
        .strip_prefix(root)
        .unwrap_or_else(|_| path.file_name().map_or(path, Path::new));
    inside
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect()
}

/// The book path that the link path `link` (decoded) from the folder `folder` names, with `.`
/// and `..` resolved; `None` if it climbs out of the book.
fn lexical_path(folder: &[String], link: &str) -> Option<Vec<String>> {
    let mut parts = folder.to_vec();
    for part in link.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part.to_owned()),
        }
    }
    Some(parts)
}

/// The link from the folder `folder` to the file `target`, both book paths.
fn relative(folder: &[String], target: &[String]) -> String {
    let shared = folder
        .iter()
        .zip(target)
        .take_while(|(ours, theirs)| ours == theirs)
        .count();
    let mut parts: Vec<&str> = vec![".."; folder.len() - shared];
    parts.extend(target[shared..].iter().map(String::as_str));
    parts.join("/")
}

/// Rewrite the `href` and `src` attributes of `xhtml` that are `written` to `fixed`.
fn relink(xhtml: &mut String, written: &str, fixed: &str) {
    for attribute in ["href", "src"] {
        let mut old = format!("{attribute}=\"");
        push_attribute(&mut old, written);
        old.push('"');
        if xhtml.contains(&old) {
            let mut new = format!("{attribute}=\"");
            push_attribute(&mut new, fixed);
            new.push('"');
            *xhtml = xhtml.replace(&old, &new);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_name_files_relative_to_their_folder() {
        let folder = ["text".to_owned()];
        let target = ["text".to_owned(), "a.html".to_owned()];

        assert_eq!(
            lexical_path(&folder, "../text/./a.html").as_deref(),
            Some(&target[..])
        );
        assert_eq!(lexical_path(&folder, "../../x"), None);
        assert_eq!(relative(&folder, &target), "a.html");
        assert_eq!(
            relative(&folder, &["img".to_owned(), "p.png".to_owned()]),
            "../img/p.png"
        );
    }

    #[test]
    fn schemes_are_told_from_paths() {
        assert!(has_scheme("http://example.com/"));
        assert!(has_scheme("mailto:a@b"));
        assert!(!has_scheme("chapter1.html"));
        assert!(!has_scheme("1x:y"));
        assert!(!has_scheme("text/a.html"));
    }

    #[test]
    fn spines_follow_links_depth_first_up_to_the_last_level() {
        // 0 links to 1 and 2; 1 links to 3; 3 is past the last level in this graph's depths.
        let graph = vec![vec![1, 2], vec![3, 0], vec![1], vec![]];
        let depths = [0, 1, 1, MAX_LEVELS + 1];

        assert_eq!(spine_order(&graph, &depths), [0, 1, 2]);
    }

    #[test]
    fn rewritten_links_change_only_attributes() {
        let mut xhtml = r#"<a href="A.html#x">A.html#x</a><img src="A.html#x"/>"#.to_owned();

        relink(&mut xhtml, "A.html#x", "a.html#x");

        assert_eq!(
            xhtml,
            r#"<a href="a.html#x">A.html#x</a><img src="a.html#x"/>"#
        );
    }
}
