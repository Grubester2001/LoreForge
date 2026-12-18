//! Opening a PDF file: its cross-reference sections, looking up objects, and reading streams.
//!
//! Only the bytes that are needed are read, so opening a large book to read its metadata touches
//! a few kilobytes. Files whose cross-reference data is damaged are indexed by scanning for
//! `N G obj` headers instead, as PDF readers do.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use memchr::memmem;

use super::crypt::{Crypt, CryptError};
use super::filters;
use super::object::{Dictionary, Object, ObjectId};
use super::parse::{Indirect, Lexer, ParseError, is_delimiter, is_whitespace, unsigned_value};
use crate::FormatError;

/// How far references are followed before giving up, so a reference loop cannot hang.
const MAX_REFERENCE_DEPTH: usize = 32;

/// Bytes read for an object before trying again with a larger window.
const FIRST_WINDOW: usize = 4096;

/// Chunk size for scanning the whole file.
const SCAN_CHUNK: usize = 1 << 20;

/// Where an object lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Entry {
    /// Deleted or never used.
    Free,
    /// At a byte offset in the file.
    Offset {
        /// Offset of the `N G obj` header.
        offset: u64,
    },
    /// The `index`-th object of object stream `stream`.
    Compressed {
        /// Number of the object stream.
        stream: u32,
        /// Position within the stream.
        index: usize,
    },
}

/// One cross-reference section and its trailer.
struct Section {
    entries: Vec<(u32, Entry)>,
    trailer: Dictionary,
    is_stream: bool,
}

/// A stream's dictionary and decoded data.
pub(crate) struct Stream {
    /// The stream dictionary.
    pub(crate) dictionary: Dictionary,
    /// The data, decrypted and decoded.
    pub(crate) data: Vec<u8>,
}

/// An open PDF file.
pub(crate) struct PdfFile {
    file: File,
    length: u64,
    entries: HashMap<u32, Entry>,
    trailer: Dictionary,
    startxref: Option<u64>,
    xref_stream: bool,
    crypt: Option<Crypt>,
    encrypt_id: Option<ObjectId>,
    object_streams: HashMap<u32, Vec<(u32, Object)>>,
    scanned: Option<HashMap<u32, u64>>,
}

fn invalid(reason: &'static str) -> FormatError {
    FormatError::Invalid {
        format: "PDF",
        reason,
    }
}

impl PdfFile {
    /// Open the PDF at `path` and index its objects.
    ///
    /// # Errors
    ///
    /// [`FormatError::Io`] if the file cannot be read, [`FormatError::Invalid`] if it is not a
    /// PDF, and [`FormatError::Encrypted`] if it needs a password or uses an unsupported
    /// security handler.
    pub(crate) fn open(path: &Path) -> Result<Self, FormatError> {
        let file = File::open(path)?;
        let length = file.metadata()?.len();
        let mut pdf = Self {
            file,
            length,
            entries: HashMap::new(),
            trailer: Dictionary::default(),
            startxref: None,
            xref_stream: false,
            crypt: None,
            encrypt_id: None,
            object_streams: HashMap::new(),
            scanned: None,
        };
        let head = pdf.read_window(0, 1024)?;
        if !head.windows(5).any(|window| window == b"%PDF-") {
            return Err(invalid("no %PDF header"));
        }
        let loaded = pdf.load_cross_references();
        if loaded.is_err() || pdf.trailer.get(b"Root").is_none() {
            pdf.rebuild()?;
        }
        pdf.open_crypt()?;
        Ok(pdf)
    }

    /// The newest trailer, with `/Root`, `/Info`, `/Encrypt` and `/ID` filled in from older
    /// ones when the newest lacks them.
    pub(crate) fn trailer(&self) -> &Dictionary {
        &self.trailer
    }

    /// The offset of the newest cross-reference section, if the file has a valid one.
    pub(crate) fn startxref(&self) -> Option<u64> {
        self.startxref
    }

    /// Whether the newest cross-reference section is a stream (PDF 1.5 and later).
    pub(crate) fn uses_xref_stream(&self) -> bool {
        self.xref_stream
    }

    /// The file's size in bytes.
    pub(crate) fn length(&self) -> u64 {
        self.length
    }

    /// Every object's location, by number.
    pub(crate) fn entries(&self) -> Vec<(u32, Entry)> {
        let mut entries: Vec<(u32, Entry)> = self.entries.iter().map(|(&n, &e)| (n, e)).collect();
        entries.sort_unstable_by_key(|&(number, _)| number);
        entries
    }

    /// The security handler of an encrypted file.
    pub(crate) fn crypt(&self) -> Option<&Crypt> {
        self.crypt.as_ref()
    }

    /// One more than the highest object number in use: the first free number for new objects.
    pub(crate) fn next_object_number(&self) -> u32 {
        let from_trailer = self
            .trailer
            .integer(b"Size")
            .and_then(|size| u32::try_from(size).ok())
            .unwrap_or(1);
        let from_entries = self.entries.keys().max().map_or(1, |highest| highest + 1);
        from_trailer.max(from_entries).max(1)
    }

    /// The object `id`, or [`Object::Null`] if it does not exist (as PDF prescribes).
    ///
    /// # Errors
    ///
    /// [`FormatError::Io`] or [`FormatError::Invalid`] if the object cannot be read.
    pub(crate) fn get(&mut self, id: ObjectId) -> Result<Object, FormatError> {
        match self.entries.get(&id.number).copied() {
            Some(Entry::Offset { offset }) => {
                let raw = self.indirect_at(id.number, offset)?;
                Ok(self.decrypt_strings(raw.id, raw.object))
            }
            Some(Entry::Compressed { stream, index }) => self.compressed(stream, index, id.number),
            Some(Entry::Free) | None => Ok(Object::Null),
        }
    }

    /// `object` itself, or what it refers to (following chains of references).
    ///
    /// # Errors
    ///
    /// As [`Self::get`], or [`FormatError::Invalid`] for a reference loop.
    pub(crate) fn resolve(&mut self, object: &Object) -> Result<Object, FormatError> {
        let mut current = object.clone();
        for _ in 0..MAX_REFERENCE_DEPTH {
            match current {
                Object::Reference(id) => current = self.get(id)?,
                other => return Ok(other),
            }
        }
        Err(invalid("reference loop"))
    }

    /// The dictionary `object` is or refers to, if any.
    ///
    /// # Errors
    ///
    /// As [`Self::resolve`].
    pub(crate) fn dictionary(
        &mut self,
        object: &Object,
    ) -> Result<Option<Dictionary>, FormatError> {
        Ok(match self.resolve(object)? {
            Object::Dictionary(dictionary) => Some(dictionary),
            _ => None,
        })
    }

    /// Stream `id`, decrypted and decoded.
    ///
    /// # Errors
    ///
    /// [`FormatError::Invalid`] if `id` is not a stream or its filters cannot be decoded.
    pub(crate) fn stream(&mut self, id: ObjectId) -> Result<Stream, FormatError> {
        let Some(Entry::Offset { offset }) = self.entries.get(&id.number).copied() else {
            return Err(invalid("stream is not stored directly in the file"));
        };
        let raw = self.indirect_at(id.number, offset)?;
        let (Object::Dictionary(dictionary), Some(start)) = (raw.object, raw.stream_start) else {
            return Err(invalid("object is not a stream"));
        };
        let start = offset + start as u64;
        let data = self.stream_data(&dictionary, start)?;
        let data = match &self.crypt {
            Some(crypt)
                if !dictionary.has_name(b"Type", b"XRef")
                    && (crypt.encrypts_metadata()
                        || !dictionary.has_name(b"Type", b"Metadata")) =>
            {
                crypt.decrypt_stream(raw.id, &data)
            }
            _ => data,
        };
        let data = filters::decode(&dictionary, data).map_err(|_| invalid("undecodable stream"))?;
        Ok(Stream { dictionary, data })
    }

    /// Read up to `size` bytes at `offset` (fewer at the end of the file).
    fn read_window(&mut self, offset: u64, size: usize) -> Result<Vec<u8>, FormatError> {
        let available = self.length.saturating_sub(offset);
        let size = size.min(usize::try_from(available).unwrap_or(usize::MAX));
        let mut buffer = vec![0; size];
        self.file.seek(SeekFrom::Start(offset))?;
        self.file.read_exact(&mut buffer)?;
        Ok(buffer)
    }

    /// Parse something at `offset`, reading a larger window each time the parser runs out.
    /// The closure gets the window and whether it reaches the end of the file.
    fn parse_at<T>(
        &mut self,
        offset: u64,
        mut parse: impl FnMut(&[u8], bool) -> Result<T, ParseError>,
    ) -> Result<T, FormatError> {
        let mut size = FIRST_WINDOW;
        loop {
            let window = self.read_window(offset, size)?;
            let at_end = offset + window.len() as u64 >= self.length;
            match parse(&window, at_end) {
                Ok(value) => return Ok(value),
                Err(ParseError::End) if !at_end => size = size.saturating_mul(4),
                Err(ParseError::End) => return Err(invalid("unexpected end of file")),
                Err(ParseError::Malformed(reason)) => return Err(invalid(reason)),
            }
        }
    }

    /// The indirect object numbered `number`, read at `offset`, or found by scanning the file
    /// when the offset does not hold it.
    fn indirect_at(&mut self, number: u32, offset: u64) -> Result<Indirect, FormatError> {
        let parsed = self.parse_at(offset, |window, at_end| lexer(window, 0, at_end).indirect());
        if let Ok(indirect) = parsed
            && indirect.id.number == number
        {
            return Ok(indirect);
        }
        let scanned = self.scan()?.get(&number).copied();
        match scanned {
            Some(found) if found != offset => {
                let indirect =
                    self.parse_at(found, |window, at_end| lexer(window, 0, at_end).indirect())?;
                // Later reads of this object go straight to where it really is.
                self.entries.insert(number, Entry::Offset { offset: found });
                Ok(indirect)
            }
            _ => Err(invalid("object not found at its offset")),
        }
    }

    /// The raw bytes of a stream whose data starts at `start`: `/Length` bytes when they end
    /// at `endstream`, else everything up to the next `endstream`.
    fn stream_data(&mut self, dictionary: &Dictionary, start: u64) -> Result<Vec<u8>, FormatError> {
        let length = match dictionary.get(b"Length") {
            Some(Object::Reference(id)) => self.get(*id)?.as_integer(),
            Some(object) => object.as_integer(),
            None => None,
        }
        .and_then(|length| u64::try_from(length).ok());
        if let Some(length) = length.filter(|length| start + length <= self.length) {
            let after = self.read_window(start + length, 64)?;
            let mut check = Lexer::complete(&after, 0);
            if check.token() == Ok(b"endstream") {
                let size = usize::try_from(length).map_err(|_| invalid("stream too large"))?;
                return self.read_window(start, size);
            }
        }
        let end = self
            .find_forward(start, b"endstream")?
            .ok_or(invalid("stream without endstream"))?;
        let mut data = self.read_window(start, usize::try_from(end - start).unwrap_or(0))?;
        // The end-of-line marker before `endstream` is not part of the data.
        if data.ends_with(b"\r\n") {
            data.truncate(data.len() - 2);
        } else if data.ends_with(b"\n") || data.ends_with(b"\r") {
            data.pop();
        }
        Ok(data)
    }

    /// The offset of the first `needle` at or after `from`.
    fn find_forward(&mut self, from: u64, needle: &[u8]) -> Result<Option<u64>, FormatError> {
        let mut offset = from;
        while offset < self.length {
            let chunk = self.read_window(offset, SCAN_CHUNK)?;
            if let Some(found) = memmem::find(&chunk, needle) {
                return Ok(Some(offset + found as u64));
            }
            if offset + chunk.len() as u64 >= self.length {
                break;
            }
            // Overlap the chunks so a needle across the boundary is still found.
            offset += (chunk.len() - needle.len() + 1) as u64;
        }
        Ok(None)
    }

    /// Object number `number`, the `index`-th object of object stream `stream`.
    fn compressed(
        &mut self,
        stream: u32,
        index: usize,
        number: u32,
    ) -> Result<Object, FormatError> {
        if !self.object_streams.contains_key(&stream) {
            let objects = self.load_object_stream(stream)?;
            self.object_streams.insert(stream, objects);
        }
        let objects = &self.object_streams[&stream];
        // Trust the index when it agrees; otherwise look the number up.
        let found = objects
            .get(index)
            .filter(|(found, _)| *found == number)
            .or_else(|| objects.iter().find(|(found, _)| *found == number));
        Ok(found.map_or(Object::Null, |(_, object)| object.clone()))
    }

    /// Every object in object stream `stream`, with its number.
    fn load_object_stream(&mut self, stream: u32) -> Result<Vec<(u32, Object)>, FormatError> {
        let Stream { dictionary, data } = self.stream(ObjectId {
            number: stream,
            generation: 0,
        })?;
        let count = dictionary
            .integer(b"N")
            .and_then(|count| usize::try_from(count).ok())
            .ok_or(invalid("object stream without /N"))?;
        let first = dictionary
            .integer(b"First")
            .and_then(|first| usize::try_from(first).ok())
            .ok_or(invalid("object stream without /First"))?;
        let mut header = Lexer::complete(&data, 0);
        let mut objects = Vec::with_capacity(count.min(data.len()));
        for _ in 0..count {
            let (Ok(number), Ok(offset)) = (header.unsigned(), header.unsigned()) else {
                break;
            };
            let (Ok(number), Ok(offset)) = (u32::try_from(number), usize::try_from(offset)) else {
                break;
            };
            let object = Lexer::complete(&data, first.saturating_add(offset))
                .object()
                .unwrap_or(Object::Null);
            objects.push((number, object));
        }
        Ok(objects)
    }

    /// Replace every string in `object` (of object `id`) by its decrypted bytes.
    fn decrypt_strings(&self, id: ObjectId, object: Object) -> Object {
        match &self.crypt {
            Some(crypt) if Some(id) != self.encrypt_id => decrypt_all(crypt, id, object),
            _ => object,
        }
    }

    /// Read every cross-reference section, newest first, following `/Prev`.
    fn load_cross_references(&mut self) -> Result<(), FormatError> {
        let start = self.find_startxref()?;
        self.startxref = Some(start);
        let mut next = Some(start);
        let mut seen = HashSet::new();
        let mut newest = true;
        while let Some(offset) = next {
            if offset >= self.length || !seen.insert(offset) {
                break;
            }
            let section = self.section(offset)?;
            if newest {
                self.xref_stream = section.is_stream;
                self.trailer = section.trailer.clone();
                newest = false;
            } else {
                for key in [&b"Root"[..], b"Info", b"Encrypt", b"ID"] {
                    if self.trailer.get(key).is_none()
                        && let Some(value) = section.trailer.get(key)
                    {
                        self.trailer.set(key, value.clone());
                    }
                }
            }
            for (number, entry) in section.entries {
                // Newer sections come first, so an entry already present wins.
                self.entries.entry(number).or_insert(entry);
            }
            next = section
                .trailer
                .integer(b"Prev")
                .and_then(|prev| u64::try_from(prev).ok());
        }
        Ok(())
    }

    /// The offset after the last `startxref` keyword.
    fn find_startxref(&mut self) -> Result<u64, FormatError> {
        for tail_size in [2048_u64, 65536] {
            let tail_size = tail_size.min(self.length);
            let tail = self.read_window(
                self.length - tail_size,
                usize::try_from(tail_size).unwrap_or(0),
            )?;
            if let Some(position) = memmem::rfind(&tail, b"startxref") {
                return Lexer::complete(&tail, position + b"startxref".len())
                    .unsigned()
                    .map_err(|_| invalid("bad startxref"));
            }
        }
        Err(invalid("no startxref"))
    }

    /// The cross-reference section at `offset`: a table, or a stream.
    fn section(&mut self, offset: u64) -> Result<Section, FormatError> {
        let is_table = self.parse_at(offset, |window, at_end| {
            let mut lexer = lexer(window, 0, at_end);
            lexer.skip_space();
            Ok(window[lexer.position()..].starts_with(b"xref"))
        })?;
        if !is_table {
            return self.stream_section(offset);
        }
        let (mut entries, trailer) = self.parse_at(offset, table)?;
        // A hybrid file lists its compressed objects in a stream named by `/XRefStm`; they take
        // the place of the table's free placeholders.
        if let Some(stream_offset) = trailer
            .integer(b"XRefStm")
            .and_then(|offset| u64::try_from(offset).ok())
            && let Ok(hybrid) = self.stream_section(stream_offset)
        {
            let listed: HashMap<u32, Entry> = entries.iter().copied().collect();
            let missing = hybrid
                .entries
                .into_iter()
                .filter(|(number, _)| matches!(listed.get(number), None | Some(Entry::Free)));
            // Pushed first, so they win over the table's free entries when merged.
            entries = missing.chain(entries).collect();
        }
        Ok(Section {
            entries,
            trailer,
            is_stream: false,
        })
    }

    /// A cross-reference stream at `offset`.
    fn stream_section(&mut self, offset: u64) -> Result<Section, FormatError> {
        let raw = self.parse_at(offset, |window, at_end| lexer(window, 0, at_end).indirect())?;
        let (Object::Dictionary(dictionary), Some(start)) = (raw.object, raw.stream_start) else {
            return Err(invalid("cross-reference offset holds no stream"));
        };
        if !dictionary.has_name(b"Type", b"XRef") {
            return Err(invalid("cross-reference offset holds another stream"));
        }
        let data = self.stream_data(&dictionary, offset + start as u64)?;
        let data = filters::decode(&dictionary, data)
            .map_err(|_| invalid("undecodable cross-reference stream"))?;
        let entries = xref_stream_entries(&dictionary, &data)?;
        let mut trailer = dictionary;
        for key in [
            &b"Length"[..],
            b"Filter",
            b"DecodeParms",
            b"W",
            b"Index",
            b"Type",
        ] {
            trailer.remove(key);
        }
        Ok(Section {
            entries,
            trailer,
            is_stream: true,
        })
    }

    /// Where every object starts, by scanning the file for `N G obj` (the last one wins, as
    /// later definitions are newer revisions).
    fn scan(&mut self) -> Result<&HashMap<u32, u64>, FormatError> {
        if self.scanned.is_none() {
            let mut found = HashMap::new();
            let mut offset = 0;
            while offset < self.length {
                let chunk = self.read_window(offset, SCAN_CHUNK)?;
                for (number, at) in object_headers(&chunk) {
                    found.insert(number, offset + at as u64);
                }
                if offset + chunk.len() as u64 >= self.length {
                    break;
                }
                // Overlap so a header across the boundary is seen whole in the next chunk.
                offset += (chunk.len() - 64) as u64;
            }
            self.scanned = Some(found);
        }
        Ok(self.scanned.get_or_insert_with(HashMap::new))
    }

    /// Index a file whose cross-reference data is unusable: every object found by scanning,
    /// plus the contents of object streams, and the last trailer (or cross-reference stream
    /// dictionary, or a catalog) as the trailer.
    fn rebuild(&mut self) -> Result<(), FormatError> {
        self.startxref = None;
        self.xref_stream = false;
        self.object_streams.clear();
        let objects: Vec<(u32, u64)> = self.scan()?.iter().map(|(&n, &o)| (n, o)).collect();
        self.entries = objects
            .iter()
            .map(|&(number, offset)| (number, Entry::Offset { offset }))
            .collect();
        let mut trailer = self.last_trailer()?;
        let mut by_offset = objects;
        by_offset.sort_unstable_by_key(|&(_, offset)| offset);
        for &(number, offset) in &by_offset {
            let Ok(raw) =
                self.parse_at(offset, |window, at_end| lexer(window, 0, at_end).indirect())
            else {
                continue;
            };
            let Object::Dictionary(dictionary) = raw.object else {
                continue;
            };
            if dictionary.has_name(b"Type", b"XRef") && trailer.get(b"Root").is_none() {
                trailer = dictionary.clone();
            }
            if dictionary.has_name(b"Type", b"Catalog") && trailer.get(b"Root").is_none() {
                trailer.set(b"Root", Object::Reference(raw.id));
            }
            if dictionary.has_name(b"Type", b"ObjStm")
                && let Ok(members) = self.load_object_stream(number)
            {
                for (index, (member, _)) in members.iter().enumerate() {
                    self.entries.entry(*member).or_insert(Entry::Compressed {
                        stream: number,
                        index,
                    });
                }
                self.object_streams.insert(number, members);
            }
        }
        if trailer.get(b"Root").is_none() {
            return Err(invalid("no document catalog"));
        }
        self.trailer = trailer;
        Ok(())
    }

    /// The dictionary after the last `trailer` keyword in the file that names a `/Root`.
    fn last_trailer(&mut self) -> Result<Dictionary, FormatError> {
        let mut offset = 0;
        let mut found = Dictionary::default();
        while let Some(at) = self.find_forward(offset, b"trailer")? {
            let parsed = self.parse_at(at + 7, |window, at_end| lexer(window, 0, at_end).object());
            if let Ok(Object::Dictionary(dictionary)) = parsed
                && dictionary.get(b"Root").is_some()
            {
                found = dictionary;
            }
            offset = at + 7;
        }
        Ok(found)
    }

    /// Set up decryption from the trailer's `/Encrypt`.
    fn open_crypt(&mut self) -> Result<(), FormatError> {
        let Some(encrypt) = self.trailer.get(b"Encrypt").cloned() else {
            return Ok(());
        };
        self.encrypt_id = encrypt.as_reference();
        let dictionary = self
            .dictionary(&encrypt)?
            .ok_or(invalid("/Encrypt is not a dictionary"))?;
        let first_id = self
            .trailer
            .get(b"ID")
            .and_then(Object::as_array)
            .and_then(|ids| ids.first())
            .and_then(Object::as_string)
            .unwrap_or_default()
            .to_vec();
        let crypt = Crypt::open(&dictionary, &first_id).map_err(|error| match error {
            CryptError::Password => FormatError::Encrypted {
                reason: "it needs a password to open",
            },
            CryptError::Unsupported(reason) => FormatError::Encrypted { reason },
        })?;
        self.crypt = Some(crypt);
        Ok(())
    }
}

/// A lexer over `window`, which holds the rest of the file when `at_end`.
fn lexer(window: &[u8], position: usize, at_end: bool) -> Lexer<'_> {
    if at_end {
        Lexer::complete(window, position)
    } else {
        Lexer::new(window, position)
    }
}

/// Decrypt every string inside `object`.
fn decrypt_all(crypt: &Crypt, id: ObjectId, object: Object) -> Object {
    match object {
        Object::String(bytes) => Object::String(crypt.decrypt_string(id, &bytes)),
        Object::Array(items) => Object::Array(
            items
                .into_iter()
                .map(|item| decrypt_all(crypt, id, item))
                .collect(),
        ),
        Object::Dictionary(dictionary) => {
            let mut decrypted = Dictionary::default();
            for (key, value) in dictionary.iter() {
                decrypted.push(key.to_vec(), decrypt_all(crypt, id, value.clone()));
            }
            Object::Dictionary(decrypted)
        }
        other => other,
    }
}

/// A classic cross-reference table and its trailer dictionary.
fn table(window: &[u8], at_end: bool) -> Result<(Vec<(u32, Entry)>, Dictionary), ParseError> {
    let mut lexer = lexer(window, 0, at_end);
    lexer.expect(b"xref")?;
    let mut entries = Vec::new();
    let mut first_subsection = true;
    loop {
        let token = lexer.token()?;
        if token == b"trailer" {
            let Object::Dictionary(trailer) = lexer.object()? else {
                return Err(ParseError::Malformed("trailer is not a dictionary"));
            };
            return Ok((entries, trailer));
        }
        let first = u32::try_from(unsigned_value(token)?)
            .map_err(|_| ParseError::Malformed("object number too large"))?;
        let count = lexer.unsigned()?;
        let mut rows = Vec::with_capacity(usize::try_from(count).unwrap_or(0).min(1 << 20));
        for _ in 0..count {
            lexer.skip_space();
            if let Some(row) = fixed_row(lexer.remaining()) {
                rows.push(row);
                lexer.advance(18);
                continue;
            }
            let offset = lexer.unsigned()?;
            let generation = lexer.unsigned()?;
            let kind = lexer.token()?;
            rows.push((offset, generation, kind == b"n"));
        }
        // A common writer bug numbers the first subsection from 1 although its first row is
        // the free head of the list (object 0).
        let shift = u32::from(
            first_subsection
                && first == 1
                && rows.first().is_some_and(|row| *row == (0, 65535, false)),
        );
        first_subsection = false;
        for (position, (offset, _, in_use)) in rows.into_iter().enumerate() {
            let number = first - shift + u32::try_from(position).unwrap_or(u32::MAX);
            let entry = if in_use && offset > 0 {
                Entry::Offset { offset }
            } else {
                Entry::Free
            };
            entries.push((number, entry));
        }
    }
}

/// A table row in its standard 20-byte form, `oooooooooo ggggg n\r\n`: offset, generation and
/// whether the object is in use. `None` for anything else, which is then read token by token.
fn fixed_row(bytes: &[u8]) -> Option<(u64, u64, bool)> {
    let row = bytes.get(..20)?;
    let digits = |field: &[u8]| {
        field.iter().try_fold(0_u64, |value, &byte| {
            byte.is_ascii_digit()
                .then(|| value * 10 + u64::from(byte - b'0'))
        })
    };
    let in_use = match row[17] {
        b'n' => true,
        b'f' => false,
        _ => return None,
    };
    let well_formed = row[10] == b' '
        && row[16] == b' '
        && row[18..]
            .iter()
            .all(|&byte| matches!(byte, b' ' | b'\r' | b'\n'));
    if !well_formed {
        return None;
    }
    Some((digits(&row[..10])?, digits(&row[11..16])?, in_use))
}

/// The entries of a cross-reference stream (`/W` field widths, `/Index` ranges).
fn xref_stream_entries(
    dictionary: &Dictionary,
    data: &[u8],
) -> Result<Vec<(u32, Entry)>, FormatError> {
    let widths: Vec<usize> = dictionary
        .get(b"W")
        .and_then(Object::as_array)
        .ok_or(invalid("cross-reference stream without /W"))?
        .iter()
        .map(|width| {
            width
                .as_integer()
                .and_then(|width| usize::try_from(width).ok())
                .unwrap_or(0)
        })
        .collect();
    let [type_width, second_width, third_width] = widths[..] else {
        return Err(invalid("cross-reference stream /W needs three widths"));
    };
    let row = type_width + second_width + third_width;
    if row == 0
        || [type_width, second_width, third_width]
            .iter()
            .any(|&width| width > 8)
    {
        return Err(invalid("bad cross-reference stream widths"));
    }
    let ranges: Vec<(u32, usize)> = match dictionary.get(b"Index").and_then(Object::as_array) {
        Some(index) => index
            .as_chunks::<2>()
            .0
            .iter()
            .filter_map(|pair| {
                Some((
                    u32::try_from(pair[0].as_integer()?).ok()?,
                    usize::try_from(pair[1].as_integer()?).ok()?,
                ))
            })
            .collect(),
        None => vec![(
            0,
            dictionary
                .integer(b"Size")
                .and_then(|size| usize::try_from(size).ok())
                .unwrap_or(0),
        )],
    };
    let field = |bytes: &[u8]| {
        bytes
            .iter()
            .fold(0_u64, |value, &byte| value << 8 | u64::from(byte))
    };
    let mut rows = data.chunks_exact(row);
    let mut entries = Vec::new();
    for (first, count) in ranges {
        for position in 0..count {
            let Some(bytes) = rows.next() else {
                return Ok(entries);
            };
            let (kind, rest) = bytes.split_at(type_width);
            let (second, third) = rest.split_at(second_width);
            // A zero-width type field means every entry is type 1.
            let kind = if type_width == 0 { 1 } else { field(kind) };
            let (second, third) = (field(second), field(third));
            // Type 0 is free; unknown types are to be read as references to the null object.
            let entry = match kind {
                1 => Entry::Offset { offset: second },
                2 => Entry::Compressed {
                    stream: u32::try_from(second)
                        .map_err(|_| invalid("bad object stream number"))?,
                    index: usize::try_from(third).unwrap_or(usize::MAX),
                },
                _ => Entry::Free,
            };
            let number = first.saturating_add(u32::try_from(position).unwrap_or(u32::MAX));
            entries.push((number, entry));
        }
    }
    Ok(entries)
}

/// `N G obj` headers in `chunk`: each object number with the offset of its first digit.
fn object_headers(chunk: &[u8]) -> Vec<(u32, usize)> {
    let mut found = Vec::new();
    for at in memmem::find_iter(chunk, b"obj") {
        // `obj` must stand alone: not `endobj`, not the start of `objstm` or similar.
        if chunk
            .get(at + 3)
            .is_some_and(|&byte| byte.is_ascii_alphanumeric())
        {
            continue;
        }
        let Some(start) = header_start(chunk, at) else {
            continue;
        };
        let mut lexer = Lexer::complete(&chunk[..at], start);
        if let Ok(number) = lexer.unsigned()
            && let Ok(number) = u32::try_from(number)
        {
            found.push((number, start));
        }
    }
    found
}

/// Where the `N G` before an `obj` keyword at `at` starts, if it is there.
fn header_start(chunk: &[u8], at: usize) -> Option<usize> {
    let mut position = at;
    let mut skip = |predicate: fn(u8) -> bool, required: bool| -> Option<()> {
        let end = position;
        while position > 0 && predicate(chunk[position - 1]) {
            position -= 1;
        }
        (!required || position < end).then_some(())
    };
    skip(is_whitespace, true)?;
    skip(|byte| byte.is_ascii_digit(), true)?;
    skip(is_whitespace, true)?;
    skip(|byte| byte.is_ascii_digit(), true)?;
    // The number must not continue another token, e.g. a name or keyword before it.
    if position > 0 && !is_whitespace(chunk[position - 1]) && !is_delimiter(chunk[position - 1]) {
        return None;
    }
    Some(position)
}
