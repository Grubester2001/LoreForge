//! Parsing PDF syntax from a window of the file's bytes.
//!
//! The parser works on a slice that may stop in the middle of an object; it then reports
//! [`ParseError::End`] so the caller can read a larger window and try again.

use super::object::{Dictionary, Object, ObjectId};

/// Why parsing stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ParseError {
    /// The window ended before the object did.
    End,
    /// The bytes are not valid PDF syntax.
    Malformed(&'static str),
}

/// Nesting limit for arrays and dictionaries, so a hostile file cannot exhaust the stack.
const MAX_DEPTH: usize = 64;

/// PDF white-space characters.
pub(crate) fn is_whitespace(byte: u8) -> bool {
    matches!(byte, b'\0' | b'\t' | b'\n' | b'\x0C' | b'\r' | b' ')
}

/// PDF delimiter characters.
pub(crate) fn is_delimiter(byte: u8) -> bool {
    matches!(
        byte,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

/// A character that belongs to a keyword, number or name.
fn is_regular(byte: u8) -> bool {
    !is_whitespace(byte) && !is_delimiter(byte)
}

/// A cursor over PDF bytes.
pub(crate) struct Lexer<'data> {
    data: &'data [u8],
    position: usize,
    /// Whether `data` is everything there is (a decoded stream), so its end ends a token.
    complete: bool,
}

/// An indirect object as found at a file offset.
#[derive(Debug)]
pub(crate) struct Indirect {
    /// The number and generation from the `N G obj` header.
    pub(crate) id: ObjectId,
    /// The object, or the stream's dictionary.
    pub(crate) object: Object,
    /// For a stream, where its data starts, relative to the start of the parsed window.
    pub(crate) stream_start: Option<usize>,
}

impl<'data> Lexer<'data> {
    /// A cursor at `position` in `data`, a window that may stop mid-object.
    pub(crate) fn new(data: &'data [u8], position: usize) -> Self {
        Self {
            data,
            position,
            complete: false,
        }
    }

    /// A cursor at `position` in `data`, which holds all the bytes there are.
    pub(crate) fn complete(data: &'data [u8], position: usize) -> Self {
        Self {
            data,
            position,
            complete: true,
        }
    }

    /// The current position in the window.
    pub(crate) fn position(&self) -> usize {
        self.position
    }

    /// The bytes from the cursor on.
    pub(crate) fn remaining(&self) -> &'data [u8] {
        &self.data[self.position.min(self.data.len())..]
    }

    /// Move the cursor forward by `count` bytes.
    pub(crate) fn advance(&mut self, count: usize) {
        self.position += count;
    }

    /// Skip white space and comments.
    pub(crate) fn skip_space(&mut self) {
        while let Some(&byte) = self.data.get(self.position) {
            if is_whitespace(byte) {
                self.position += 1;
            } else if byte == b'%' {
                while let Some(&byte) = self.data.get(self.position) {
                    if byte == b'\r' || byte == b'\n' {
                        break;
                    }
                    self.position += 1;
                }
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Result<u8, ParseError> {
        self.data.get(self.position).copied().ok_or(ParseError::End)
    }

    /// The next run of regular characters, e.g. a keyword or number. Errors at the end of the
    /// window, since the run might continue past it.
    pub(crate) fn token(&mut self) -> Result<&'data [u8], ParseError> {
        self.skip_space();
        let start = self.position;
        while self.peek().is_ok_and(is_regular) {
            self.position += 1;
        }
        if self.position == self.data.len() && !self.complete {
            return Err(ParseError::End);
        }
        Ok(&self.data[start..self.position])
    }

    /// Consume `keyword`, or fail without moving.
    pub(crate) fn expect(&mut self, keyword: &'static [u8]) -> Result<(), ParseError> {
        let start = self.position;
        if self.token()? == keyword {
            Ok(())
        } else {
            self.position = start;
            Err(ParseError::Malformed("unexpected keyword"))
        }
    }

    /// A non-negative whole number token.
    pub(crate) fn unsigned(&mut self) -> Result<u64, ParseError> {
        unsigned_value(self.token()?)
    }

    /// Parse one object.
    pub(crate) fn object(&mut self) -> Result<Object, ParseError> {
        self.object_at_depth(0)
    }

    fn object_at_depth(&mut self, depth: usize) -> Result<Object, ParseError> {
        if depth > MAX_DEPTH {
            return Err(ParseError::Malformed("objects nested too deeply"));
        }
        self.skip_space();
        match self.peek()? {
            b'/' => {
                self.position += 1;
                Ok(Object::Name(self.name()?))
            }
            b'(' => {
                self.position += 1;
                Ok(Object::String(self.literal_string()?))
            }
            b'<' if self.data.get(self.position + 1) == Some(&b'<') => {
                self.position += 2;
                Ok(Object::Dictionary(self.dictionary(depth)?))
            }
            b'<' => {
                self.position += 1;
                Ok(Object::String(self.hex_string()?))
            }
            b'[' => {
                self.position += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_space();
                    if self.peek()? == b']' {
                        self.position += 1;
                        return Ok(Object::Array(items));
                    }
                    items.push(self.object_at_depth(depth + 1)?);
                }
            }
            _ => self.keyword_or_number(),
        }
    }

    fn dictionary(&mut self, depth: usize) -> Result<Dictionary, ParseError> {
        let mut dictionary = Dictionary::default();
        loop {
            self.skip_space();
            match self.peek()? {
                b'>' => {
                    if self.data.get(self.position + 1) == Some(&b'>') {
                        self.position += 2;
                        return Ok(dictionary);
                    }
                    if self.position + 1 == self.data.len() {
                        return Err(ParseError::End);
                    }
                    return Err(ParseError::Malformed("stray '>' in dictionary"));
                }
                b'/' => {
                    self.position += 1;
                    let key = self.name()?;
                    let value = self.object_at_depth(depth + 1)?;
                    dictionary.push(key, value);
                }
                _ => return Err(ParseError::Malformed("dictionary key is not a name")),
            }
        }
    }

    /// A name after its slash.
    fn name(&mut self) -> Result<Vec<u8>, ParseError> {
        let mut name = Vec::new();
        loop {
            let byte = self.peek()?;
            if !is_regular(byte) {
                return Ok(name);
            }
            self.position += 1;
            if byte == b'#' {
                let high = self.data.get(self.position).copied().and_then(hex_value);
                let low = self
                    .data
                    .get(self.position + 1)
                    .copied()
                    .and_then(hex_value);
                if let (Some(high), Some(low)) = (high, low) {
                    name.push(high << 4 | low);
                    self.position += 2;
                    continue;
                }
            }
            name.push(byte);
        }
    }

    /// A literal string after its opening parenthesis.
    fn literal_string(&mut self) -> Result<Vec<u8>, ParseError> {
        let mut bytes = Vec::new();
        let mut open = 1;
        loop {
            let byte = self.peek()?;
            self.position += 1;
            match byte {
                b'(' => {
                    open += 1;
                    bytes.push(byte);
                }
                b')' => {
                    open -= 1;
                    if open == 0 {
                        return Ok(bytes);
                    }
                    bytes.push(byte);
                }
                b'\\' => self.escape(&mut bytes)?,
                // An unescaped end of line, whatever its form, is a line feed.
                b'\r' => {
                    if self.peek()? == b'\n' {
                        self.position += 1;
                    }
                    bytes.push(b'\n');
                }
                _ => bytes.push(byte),
            }
        }
    }

    /// The character after a backslash in a literal string.
    fn escape(&mut self, bytes: &mut Vec<u8>) -> Result<(), ParseError> {
        let byte = self.peek()?;
        self.position += 1;
        match byte {
            b'n' => bytes.push(b'\n'),
            b'r' => bytes.push(b'\r'),
            b't' => bytes.push(b'\t'),
            b'b' => bytes.push(0x08),
            b'f' => bytes.push(0x0C),
            b'0'..=b'7' => {
                let mut value = u32::from(byte - b'0');
                for _ in 0..2 {
                    match self.peek()? {
                        digit @ b'0'..=b'7' => {
                            value = value * 8 + u32::from(digit - b'0');
                            self.position += 1;
                        }
                        _ => break,
                    }
                }
                // Three octal digits can exceed a byte; the high bit is ignored.
                bytes.push(value.to_le_bytes()[0]);
            }
            // A backslash before an end of line joins the lines.
            b'\r' => {
                if self.peek()? == b'\n' {
                    self.position += 1;
                }
            }
            b'\n' => {}
            // `\(`, `\)`, `\\`, and any other character stands for itself.
            _ => bytes.push(byte),
        }
        Ok(())
    }

    /// A hexadecimal string after its `<`.
    fn hex_string(&mut self) -> Result<Vec<u8>, ParseError> {
        let mut bytes = Vec::new();
        let mut high: Option<u8> = None;
        loop {
            let byte = self.peek()?;
            self.position += 1;
            if byte == b'>' {
                if let Some(high) = high {
                    bytes.push(high << 4);
                }
                return Ok(bytes);
            }
            if is_whitespace(byte) {
                continue;
            }
            let value = hex_value(byte).ok_or(ParseError::Malformed("bad hexadecimal string"))?;
            match high.take() {
                Some(high) => bytes.push(high << 4 | value),
                None => high = Some(value),
            }
        }
    }

    /// `true`, `false`, `null`, a number, or a reference `N G R`.
    fn keyword_or_number(&mut self) -> Result<Object, ParseError> {
        let token = self.token()?;
        match token {
            b"true" => return Ok(Object::Boolean(true)),
            b"false" => return Ok(Object::Boolean(false)),
            b"null" => return Ok(Object::Null),
            _ => {}
        }
        let number = parse_number(token).ok_or(ParseError::Malformed("unknown keyword"))?;
        let Object::Integer(value) = number else {
            return Ok(number);
        };
        // A reference looks like two unsigned integers and `R`; anything else is the number.
        // Running out of window while looking means more bytes are needed to tell.
        let after_number = self.position;
        if let Ok(number) = u32::try_from(value) {
            match self.generation() {
                Ok(generation) => match self.token() {
                    Ok(b"R") => return Ok(Object::Reference(ObjectId { number, generation })),
                    Err(ParseError::End) => return Err(ParseError::End),
                    _ => {}
                },
                Err(ParseError::End) => return Err(ParseError::End),
                Err(ParseError::Malformed(_)) => {}
            }
        }
        self.position = after_number;
        Ok(Object::Integer(value))
    }

    /// The generation number of a possible reference.
    fn generation(&mut self) -> Result<u16, ParseError> {
        let token = self.token()?;
        if token.is_empty() || !token.iter().all(u8::is_ascii_digit) {
            return Err(ParseError::Malformed("not a generation"));
        }
        std::str::from_utf8(token)
            .ok()
            .and_then(|text| text.parse().ok())
            .ok_or(ParseError::Malformed("generation too large"))
    }

    /// An indirect object starting at the cursor: `N G obj <object> [stream] endobj`.
    pub(crate) fn indirect(&mut self) -> Result<Indirect, ParseError> {
        let number = u32::try_from(self.unsigned()?)
            .map_err(|_| ParseError::Malformed("object number too large"))?;
        let generation = u16::try_from(self.unsigned()?)
            .map_err(|_| ParseError::Malformed("generation too large"))?;
        self.expect(b"obj")?;
        let object = self.object()?;
        let mut stream_start = None;
        if matches!(object, Object::Dictionary(_)) && self.expect(b"stream").is_ok() {
            // The keyword is followed by CRLF or LF (a lone CR is tolerated).
            match self.peek()? {
                b'\r' => {
                    self.position += 1;
                    if self.data.get(self.position) == Some(&b'\n') {
                        self.position += 1;
                    }
                }
                b'\n' => self.position += 1,
                _ => {}
            }
            stream_start = Some(self.position);
        }
        Ok(Indirect {
            id: ObjectId { number, generation },
            object,
            stream_start,
        })
    }
}

/// The value of a token made only of ASCII digits.
pub(crate) fn unsigned_value(token: &[u8]) -> Result<u64, ParseError> {
    if token.is_empty() || !token.iter().all(u8::is_ascii_digit) {
        return Err(ParseError::Malformed("expected a number"));
    }
    // All ASCII digits, so the text is valid UTF-8; overflow is malformed.
    std::str::from_utf8(token)
        .ok()
        .and_then(|text| text.parse().ok())
        .ok_or(ParseError::Malformed("number too large"))
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// A number token: an integer, or a real such as `-.5` or `4.`.
fn parse_number(token: &[u8]) -> Option<Object> {
    let text = std::str::from_utf8(token).ok()?;
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if digits.is_empty()
        || !digits
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.')
    {
        return None;
    }
    if !digits.contains('.') {
        // An integer too large for i64 is kept as a real, as readers do.
        return Some(text.parse().map_or_else(
            |_| Object::Real(text.parse().unwrap_or(0.0)),
            Object::Integer,
        ));
    }
    if digits.matches('.').count() > 1 || digits == "." {
        return None;
    }
    // Rust's parser wants a digit before the point: `-.5` becomes `-0.5`.
    let normalized = text.replacen('.', "0.", usize::from(digits.starts_with('.')));
    normalized.parse().ok().map(Object::Real)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &[u8]) -> Result<Object, ParseError> {
        Lexer::new(text, 0).object()
    }

    fn name(text: &str) -> Object {
        Object::Name(text.as_bytes().to_vec())
    }

    #[test]
    fn scalars_parse() {
        assert_eq!(parse(b"true "), Ok(Object::Boolean(true)));
        assert_eq!(parse(b"null "), Ok(Object::Null));
        assert_eq!(parse(b"-42 "), Ok(Object::Integer(-42)));
        assert_eq!(parse(b"-.5 "), Ok(Object::Real(-0.5)));
        assert_eq!(parse(b"4. "), Ok(Object::Real(4.0)));
        assert_eq!(parse(b"/A#20B "), Ok(name("A B")));
        assert_eq!(
            parse(b"12 0 R "),
            Ok(Object::Reference(ObjectId {
                number: 12,
                generation: 0
            }))
        );
        assert_eq!(
            parse(b"1.2.3 "),
            Err(ParseError::Malformed("unknown keyword"))
        );
    }

    #[test]
    fn strings_resolve_escapes() {
        assert_eq!(
            parse(
                br"(a\(b\)c\\ \101\7 (nested) \
end)"
            ),
            Ok(Object::String(b"a(b)c\\ A\x07 (nested) end".to_vec()))
        );
        assert_eq!(parse(b"(a\r\nb)"), Ok(Object::String(b"a\nb".to_vec())));
        assert_eq!(
            parse(b"<48 65 6c6C 7>"),
            Ok(Object::String(b"Hell\x70".to_vec()))
        );
    }

    #[test]
    fn containers_parse_and_numbers_are_not_references() {
        let parsed = parse(b"<</K [1 2 3 0 R 4]/D<</X(y)>>>> ").expect("valid");
        let dictionary = parsed.as_dictionary().expect("dictionary");

        assert_eq!(
            dictionary.get(b"K"),
            Some(&Object::Array(vec![
                Object::Integer(1),
                Object::Integer(2),
                Object::Reference(ObjectId {
                    number: 3,
                    generation: 0
                }),
                Object::Integer(4),
            ]))
        );
        assert_eq!(
            dictionary
                .get(b"D")
                .and_then(Object::as_dictionary)
                .and_then(|inner| inner.get(b"X")),
            Some(&Object::String(b"y".to_vec()))
        );
    }

    #[test]
    fn cut_off_input_asks_for_more() {
        assert_eq!(parse(b"<</Title (Du"), Err(ParseError::End));
        assert_eq!(parse(b"[1 2"), Err(ParseError::End));
        assert_eq!(parse(b"<</A 1>"), Err(ParseError::End));
    }

    #[test]
    fn complete_data_ends_tokens_and_windows_ask_for_more() {
        assert_eq!(Lexer::complete(b"5", 0).object(), Ok(Object::Integer(5)));
        assert_eq!(Lexer::new(b"5", 0).object(), Err(ParseError::End));
        assert_eq!(Lexer::new(b"12 0", 0).object(), Err(ParseError::End));
        assert_eq!(
            Lexer::complete(b"12 0", 0).object(),
            Ok(Object::Integer(12))
        );
    }

    #[test]
    fn indirect_objects_find_their_stream() {
        let text = b"7 0 obj\n<</Length 3>>\nstream\r\nabc\nendstream\nendobj\n";
        let indirect = Lexer::new(text, 0).indirect().expect("valid");

        assert_eq!(
            indirect.id,
            ObjectId {
                number: 7,
                generation: 0
            }
        );
        assert_eq!(
            indirect.stream_start.map(|start| &text[start..start + 3]),
            Some(&b"abc"[..])
        );
    }

    #[test]
    fn deep_nesting_is_refused() {
        let deep = [b"[".repeat(100), b"]".repeat(100)].concat();

        assert_eq!(
            parse(&deep),
            Err(ParseError::Malformed("objects nested too deeply"))
        );
    }
}
