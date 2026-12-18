//! The image of a title page that is nothing but a picture, as Calibre pulls it out before it
//! would render the page: an SVG holding a single `<image>`, or an HTML page whose only content
//! is one `<img>`.

use html5gum::{DefaultEmitter, Token, Tokenizer};

use crate::tree::{Element, Node, parse_root};

/// The SVG namespace.
const SVG_NS: &str = "http://www.w3.org/2000/svg";
/// The `XLink` namespace, which holds an SVG image's link.
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";
/// Elements whose presence means a page has text of its own.
const TEXT_ELEMENTS: [&[u8]; 10] = [
    b"h1", b"h2", b"h3", b"h4", b"h5", b"h6", b"p", b"span", b"font", b"br",
];
/// Elements an HTML parser keeps in the head.
const HEAD_ELEMENTS: [&[u8]; 13] = [
    b"html",
    b"head",
    b"base",
    b"basefont",
    b"bgsound",
    b"link",
    b"meta",
    b"title",
    b"style",
    b"script",
    b"noscript",
    b"template",
    b"noframes",
];

/// The links of the images that may stand for the page `text`, in the order Calibre tries
/// them: the image of a lone SVG `<image>`, then the only `<img>` of a page without text. Each
/// link is relative to the page's folder; the caller checks that it names a raster image.
pub(crate) fn image_links(text: &str) -> Vec<String> {
    let mut links = Vec::with_capacity(2);
    if text.contains(SVG_NS)
        && let Some(link) = svg_image(text)
    {
        links.push(link);
    }
    links.extend(lone_img(text));
    links
}

/// The `xlink:href` of the single `<image>` of the single `<svg>` in the XML document `text`
/// (its `<title>` and `<desc>` aside).
fn svg_image(text: &str) -> Option<String> {
    let root = parse_root(text, "a title page").ok()?;
    let mut found = Vec::new();
    collect_svgs(&root.element, &mut Vec::new(), &mut found);
    let [(svg, scope)] = found.as_slice() else {
        return None;
    };
    // Comments and processing instructions count as children, as lxml lists them.
    let mut children = svg.children.iter().filter(|node| match node {
        Node::Element(child) => !child.is(SVG_NS, "title") && !child.is(SVG_NS, "desc"),
        Node::Other(_) => true,
        Node::Text(_) => false,
    });
    let (Some(Node::Element(image)), None) = (children.next(), children.next()) else {
        return None;
    };
    if !image.is(SVG_NS, "image") {
        return None;
    }
    let mut scope = scope.clone();
    declare(image, &mut scope);
    image.attributes.iter().find_map(|(name, value)| {
        let (prefix, local) = name.split_once(':')?;
        let bound = scope
            .iter()
            .rev()
            .find(|(declared, _)| declared == prefix)?;
        (local == "href" && bound.1 == XLINK_NS && !value.is_empty()).then(|| value.clone())
    })
}

/// Record the prefixes `element` declares on `scope` (prefix and namespace pairs).
fn declare(element: &Element, scope: &mut Vec<(String, String)>) {
    for (name, value) in &element.attributes {
        if let Some(prefix) = name.strip_prefix("xmlns:") {
            scope.push((prefix.to_owned(), value.clone()));
        }
    }
}

/// Every `<svg>` element at or below `element`, with the prefixes in scope at it (its own
/// declarations included).
fn collect_svgs<'doc>(
    element: &'doc Element,
    scope: &mut Vec<(String, String)>,
    found: &mut Vec<(&'doc Element, Vec<(String, String)>)>,
) {
    let depth = scope.len();
    declare(element, scope);
    if element.is(SVG_NS, "svg") {
        found.push((element, scope.clone()));
    }
    for child in element.elements() {
        collect_svgs(child, scope, found);
    }
    scope.truncate(depth);
}

/// Where the HTML tree builder would put content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// The head, or before the body.
    BeforeBody,
    /// The body.
    Body,
    /// After `</body>`: comments go outside the body, anything else back into it.
    AfterBody,
}

/// The `src` of the only `<img>` of an HTML page that has no headings, paragraphs, spans,
/// fonts or line breaks, when that image's `alt` is "cover" (any case) or the body has no other
/// text, as Calibre's `extract_calibre_cover` finds it.
fn lone_img(text: &str) -> Option<String> {
    let mut emitter = DefaultEmitter::default();
    emitter.naively_switch_states(true);
    let mut place = Place::BeforeBody;
    // Whether a raw text element of the head (`<title>`, `<script>`, ...) is open.
    let mut in_head_element = false;
    let mut images: Vec<(String, String)> = Vec::new();
    let mut body_text = String::new();
    for Ok(token) in Tokenizer::new_with_emitter(text, emitter) {
        match token {
            Token::StartTag(tag) => {
                let name = tag.name.as_slice();
                if TEXT_ELEMENTS.contains(&name) {
                    return None;
                }
                let head_element = HEAD_ELEMENTS.contains(&name);
                match place {
                    Place::BeforeBody if name == b"body" => place = Place::Body,
                    Place::BeforeBody if head_element => {
                        in_head_element = !tag.self_closing
                            && matches!(name, b"title" | b"style" | b"script" | b"noscript");
                    }
                    Place::BeforeBody | Place::AfterBody => place = Place::Body,
                    Place::Body => {}
                }
                // An HTML parser reads `<image>` as `<img>`.
                if matches!(name, b"img" | b"image")
                    && let Some(src) = tag.attributes.get(b"src".as_slice())
                {
                    let attribute = |key: &[u8]| {
                        tag.attributes
                            .get(key)
                            .map(|value| String::from_utf8_lossy(&value.value).into_owned())
                    };
                    images.push((
                        String::from_utf8_lossy(&src.value).into_owned(),
                        attribute(b"alt").unwrap_or_default(),
                    ));
                }
            }
            Token::EndTag(tag) => {
                let name = tag.name.as_slice();
                // A stray `</p>` or `</br>` still makes an element.
                if matches!(name, b"p" | b"br") {
                    return None;
                }
                if place == Place::Body && matches!(name, b"body" | b"html") {
                    place = Place::AfterBody;
                }
                in_head_element = false;
            }
            Token::String(string) => {
                let string = String::from_utf8_lossy(&string.value);
                match place {
                    Place::BeforeBody if in_head_element || string.trim().is_empty() => {}
                    Place::BeforeBody | Place::AfterBody => {
                        place = Place::Body;
                        body_text.push_str(&string);
                    }
                    Place::Body => body_text.push_str(&string),
                }
            }
            Token::Comment(comment) => {
                if place == Place::Body {
                    body_text.push_str(&String::from_utf8_lossy(&comment.value));
                }
            }
            Token::Doctype(_) | Token::ProcessingInstruction(_) | Token::Error(_) => {}
        }
    }
    let [(src, alt)] = images.as_slice() else {
        return None;
    };
    (alt.to_lowercase() == "cover" || body_text.trim().is_empty()).then(|| src.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lone_svg_images_are_found() {
        let page = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>
<svg xmlns="http://www.w3.org/2000/svg" xmlns:xl="http://www.w3.org/1999/xlink" viewBox="0 0 1 1">
<title>The Book</title><image width="1" height="1" xl:href="../images/cover.jpg"/></svg>
</body></html>"#;
        assert_eq!(image_links(page), ["../images/cover.jpg"]);
        // A comment beside the image, or a second element, spoils it.
        let busy = page.replace("<title>", "<!-- x --><title>");
        assert_eq!(svg_image(&busy), None);
        let plain_href = page.replace("xl:href", "href");
        assert_eq!(svg_image(&plain_href), None);
    }

    #[test]
    fn pages_with_one_image_and_no_text_are_found() {
        let simple = r#"<html><head><title>Cover</title><style>p{}</style></head>
<body><div><img src="cover.png" alt=""/></div><!----></body></html>"#;
        assert_eq!(lone_img(simple).as_deref(), Some("cover.png"));
        let captioned = r#"<body><img src="c.png" alt="Cover"/> Some caption</body>"#;
        assert_eq!(lone_img(captioned).as_deref(), Some("c.png"));
        let with_text = r#"<body><img src="c.png"/> Some caption</body>"#;
        assert_eq!(lone_img(with_text), None);
        let with_paragraph = r#"<body><img src="c.png" alt="cover"/><p></p></body>"#;
        assert_eq!(lone_img(with_paragraph), None);
        let two = r#"<body><img src="a.png"/><img src="b.png"/></body>"#;
        assert_eq!(lone_img(two), None);
        let commented = r#"<body><img src="a.png"/><!-- note --></body>"#;
        assert_eq!(lone_img(commented), None);
        let after_body = r#"<body><img src="a.png"/></body><!-- note -->"#;
        assert_eq!(lone_img(after_body).as_deref(), Some("a.png"));
    }
}
