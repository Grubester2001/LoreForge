//! Building MOBI and KF8 files for tests. Shared by the Calibre comparison tests, the conversion
//! tests, the benchmarks and the unit tests in `src/mobi`, which include this file with
//! `#[path]`.
// Test files are far below 4 GiB, so lengths and counts always fit the header fields they are
// cast to.
#![allow(clippy::cast_possible_truncation)]
// Each test binary that includes this file uses only some of its builders.
#![allow(dead_code)]

use std::fmt::Write as _;

/// What to put in a test MOBI file.
#[derive(Debug, Clone)]
pub struct MobiSpec {
    /// MOBI header code page: 65001 (UTF-8) or 1252.
    pub code_page: u32,
    /// MOBI header length.
    pub header_length: u32,
    /// The full title, as stored.
    pub title: Vec<u8>,
    /// The locale field.
    pub locale: u32,
    /// EXTH records, or `None` for no EXTH block.
    pub exth: Option<Vec<(u32, Vec<u8>)>>,
    /// Text records after record 0, each `text_size` bytes.
    pub text_records: usize,
    /// Size of each text record.
    pub text_size: usize,
    /// Whether to add a KF8 part (boundary record, KF8 header, one text record) and point to
    /// it from record 0 with EXTH record 121.
    pub kf8: bool,
    /// Image records after the text records; record 0 names the first.
    pub images: Vec<Vec<u8>>,
}

impl Default for MobiSpec {
    fn default() -> Self {
        Self {
            code_page: 65001,
            header_length: 0xe8,
            title: b"Test Book".to_vec(),
            locale: 9,
            exth: Some(Vec::new()),
            text_records: 1,
            text_size: 64,
            kf8: false,
            images: Vec::new(),
        }
    }
}

/// A MOBI header record: Palm DOC header, MOBI header, EXTH block and title.
fn header_record(spec: &MobiSpec, version: u32, exth: Option<&[(u32, Vec<u8>)]>) -> Vec<u8> {
    let header_length = spec.header_length as usize;
    let mut record = vec![0_u8; 16 + header_length];
    let put = |record: &mut Vec<u8>, offset: usize, value: u32| {
        record[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
    };
    // PalmDOC header: no compression, text length, record count, record size.
    record[0..2].copy_from_slice(&1_u16.to_be_bytes());
    put(&mut record, 4, (spec.text_records * spec.text_size) as u32);
    record[8..10].copy_from_slice(&(spec.text_records as u16).to_be_bytes());
    record[10..12].copy_from_slice(&4096_u16.to_be_bytes());
    record[16..20].copy_from_slice(b"MOBI");
    put(&mut record, 20, spec.header_length);
    put(&mut record, 24, 2);
    put(&mut record, 28, spec.code_page);
    put(&mut record, 32, 0x1234);
    put(&mut record, 36, version);
    put(&mut record, 0x5c, spec.locale);
    put(&mut record, 0x68, version);
    let first_image = if spec.images.is_empty() {
        u32::MAX
    } else {
        1 + spec.text_records as u32
    };
    put(&mut record, 0x6c, first_image);
    put(&mut record, 0x80, if exth.is_some() { 0x50 } else { 0x10 });
    if let Some(records) = exth {
        let body: Vec<u8> = records
            .iter()
            .flat_map(|(kind, content)| {
                let mut entry = kind.to_be_bytes().to_vec();
                entry.extend_from_slice(&((content.len() + 8) as u32).to_be_bytes());
                entry.extend_from_slice(content);
                entry
            })
            .collect();
        record.extend_from_slice(b"EXTH");
        record.extend_from_slice(&((body.len() + 12) as u32).to_be_bytes());
        record.extend_from_slice(&(records.len() as u32).to_be_bytes());
        record.extend_from_slice(&body);
        record.resize(record.len() + 4 - record.len() % 4, 0);
    }
    let title_offset = record.len() as u32;
    put(&mut record, 0x54, title_offset);
    put(&mut record, 0x58, spec.title.len() as u32);
    record.extend_from_slice(&spec.title);
    // Room after the title, which Calibre requires.
    record.extend_from_slice(&[0; 4]);
    record
}

/// A MOBI file as `spec` describes.
pub fn build_mobi(spec: &MobiSpec) -> Vec<u8> {
    let text = |number: usize| vec![b'a' + (number % 26) as u8; spec.text_size];
    let mut records = Vec::new();
    let mut exth = spec.exth.clone();
    let kf8_index = 1 + spec.text_records + spec.images.len() + 1;
    if spec.kf8 {
        exth.get_or_insert_with(Vec::new)
            .push((121, (kf8_index as u32).to_be_bytes().to_vec()));
    }
    records.push(header_record(spec, 6, exth.as_deref()));
    records.extend((0..spec.text_records).map(text));
    records.extend(spec.images.iter().cloned());
    if spec.kf8 {
        records.push(b"BOUNDARY".to_vec());
        records.push(header_record(spec, 8, spec.exth.as_deref()));
        records.push(text(0));
    }
    palm_database(&records)
}

/// A Palm database named `Test_Book` of type `BOOKMOBI` holding `records`.
fn palm_database(records: &[Vec<u8>]) -> Vec<u8> {
    let mut file = vec![0_u8; 78];
    let name = b"Test_Book";
    file[..name.len()].copy_from_slice(name);
    file[60..68].copy_from_slice(b"BOOKMOBI");
    file[76..78].copy_from_slice(&(records.len() as u16).to_be_bytes());
    let mut offset = 78 + 8 * records.len() + 2;
    for (index, record) in records.iter().enumerate() {
        file.extend_from_slice(&(offset as u32).to_be_bytes());
        file.extend_from_slice(&(2 * index as u32).to_be_bytes());
        offset += record.len();
    }
    file.extend_from_slice(&[0, 0]);
    for record in records {
        file.extend_from_slice(record);
    }
    file
}

/// An `INDX` header record with the tag definitions `tags` (tag, values per entry, mask,
/// end-of-control-byte flag) and `control_bytes`, followed by `data_records` data records and
/// `string_records` `CNCX` records.
pub fn index_header(
    tags: &[[u8; 4]],
    control_bytes: u32,
    data_records: u32,
    string_records: u32,
) -> Vec<u8> {
    let mut record = b"INDX".to_vec();
    record.resize(56, 0);
    record[4..8].copy_from_slice(&56_u32.to_be_bytes());
    record[24..28].copy_from_slice(&data_records.to_be_bytes());
    record[52..56].copy_from_slice(&string_records.to_be_bytes());
    record.extend_from_slice(b"TAGX");
    record.extend_from_slice(&((12 + 4 * tags.len()) as u32).to_be_bytes());
    record.extend_from_slice(&control_bytes.to_be_bytes());
    for tag in tags {
        record.extend_from_slice(tag);
    }
    record
}

/// An `INDX` data record holding `entries`, each written out in full (name length included).
/// The entries must fit in 64 KiB, as their offsets are 16-bit.
pub fn index_data<E: AsRef<[u8]>>(entries: &[E]) -> Vec<u8> {
    let mut record = b"INDX".to_vec();
    record.resize(28, 0);
    let mut offsets = Vec::with_capacity(entries.len());
    for entry in entries {
        offsets.push(record.len() as u16);
        record.extend_from_slice(entry.as_ref());
    }
    let table = record.len() as u32;
    record[20..24].copy_from_slice(&table.to_be_bytes());
    record[24..28].copy_from_slice(&(entries.len() as u32).to_be_bytes());
    record.extend_from_slice(b"IDXT");
    for offset in offsets {
        record.extend_from_slice(&offset.to_be_bytes());
    }
    record
}

/// `value` as an index's forward variable-width integer: 7 bits a byte, most significant
/// first, the last byte marked by its high bit.
fn forward_integer(value: u32) -> Vec<u8> {
    let mut bytes = vec![(value & 0x7F) as u8 | 0x80];
    let mut rest = value >> 7;
    while rest > 0 {
        bytes.insert(0, (rest & 0x7F) as u8);
        rest >>= 7;
    }
    bytes
}

/// An index entry named `name` with one control byte `control` and then `values`.
fn index_entry(name: &[u8], control: u8, values: &[u32]) -> Vec<u8> {
    let mut entry = vec![name.len() as u8];
    entry.extend_from_slice(name);
    entry.push(control);
    entry.extend(values.iter().flat_map(|&value| forward_integer(value)));
    entry
}

/// `value` in base 32 (`0`-`9`, `A`-`V`), `width` digits long, as `kindle:` links write it.
fn base32(value: usize, width: usize) -> String {
    const DIGITS: &[u8; 32] = b"0123456789ABCDEFGHIJKLMNOPQRSTUV";
    let mut digits = vec![b'0'; width];
    let mut rest = value;
    for digit in digits.iter_mut().rev() {
        *digit = DIGITS[rest % 32];
        rest /= 32;
    }
    String::from_utf8(digits).expect("base 32 digits are ASCII")
}

/// A chapter of a book [`build_kf8`] makes: its skeleton (with the place its fragment goes)
/// and its fragment, of `paragraphs` paragraphs linking to chapter `next`.
fn kf8_chapter(chapter: usize, paragraphs: usize, next: usize) -> (String, usize, String) {
    const PARAGRAPH: &str = "The keeper climbed the stairs at dusk and trimmed the wick, as \
        every keeper before him had done, while the sea beat on the rocks below and the gulls \
        settled on the gallery rail. ";
    let opening = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<html xmlns=\"http://www.w3.org/1999/\
         xhtml\"><head><title>Chapter {chapter}</title><link href=\"kindle:flow:0001?mime=\
         text/css\" rel=\"stylesheet\" type=\"text/css\"/></head><body aid=\"0\">"
    );
    let insert = opening.len();
    let skeleton = opening + "</body></html>";
    let mut fragment = format!("<div aid=\"1\"><h2>Chapter {chapter}</h2>");
    for _ in 0..paragraphs {
        fragment.push_str("<p>");
        fragment.push_str(PARAGRAPH);
        fragment.push_str("</p>");
    }
    fragment.push_str(
        "<p><img src=\"kindle:embed:0001?mime=image/jpeg\" alt=\"\"/> <a href=\"kindle:pos:fid:",
    );
    fragment.push_str(&base32(next, 4));
    fragment.push_str(":off:");
    fragment.push_str(&base32(0, 10));
    fragment.push_str("\">Next</a></p></div>");
    (skeleton, insert, fragment)
}

/// A KF8 book (AZW3) titled "Test Book" of `chapters` chapters, each a page of `paragraphs`
/// paragraphs that shows `image` (one JPEG) and links to the start of the next chapter, with a
/// style sheet, a table of contents and Palm DOC compressed text. The text is plain ASCII, which
/// Palm DOC stores as itself. At most about 2000 chapters, so each index fits one record.
pub fn build_kf8(chapters: usize, paragraphs: usize, image: Vec<u8>) -> Vec<u8> {
    let mut html = String::new();
    let mut skeletons = Vec::with_capacity(chapters);
    let mut fragments = Vec::with_capacity(chapters);
    let mut toc = Vec::with_capacity(chapters);
    let mut titles = Vec::new();
    for chapter in 0..chapters {
        let (skeleton, insert, fragment) =
            kf8_chapter(chapter, paragraphs, (chapter + 1) % chapters);
        let skeleton_start = html.len();
        let insert = skeleton_start + insert;
        let skeleton_length = skeleton.len();
        html.push_str(&skeleton);
        let fragment_length = fragment.len();
        html.push_str(&fragment);
        let skeleton_name = format!("SKEL{chapter:010}");
        skeletons.push(index_entry(
            skeleton_name.as_bytes(),
            0x03,
            &[1, skeleton_start as u32, skeleton_length as u32],
        ));
        fragments.push(index_entry(
            format!("{insert:010}").as_bytes(),
            0x01,
            &[chapter as u32, fragment_length as u32],
        ));
        let title = format!("Chapter {chapter}");
        let address = titles.len() as u32;
        titles.extend(forward_integer(title.len() as u32));
        titles.extend_from_slice(title.as_bytes());
        toc.push(index_entry(
            chapter.to_string().as_bytes(),
            0x03,
            &[address, chapter as u32, 0],
        ));
    }
    let css = "p { margin: 0; text-indent: 1.5em }";
    let text = [html.as_bytes(), css.as_bytes()].concat();
    let text_records: Vec<&[u8]> = text.chunks(4096).collect();

    // Records: header, text, the image, three indexes (header, data, and strings for the table
    // of contents), then the FDST record.
    let image_record = 1 + text_records.len();
    let skeleton_index = image_record + 1;
    let fragment_index = skeleton_index + 2;
    let ncx_index = fragment_index + 2;
    let fdst = ncx_index + 3;
    let spec = MobiSpec {
        header_length: 0x108,
        exth: Some(vec![(100, b"Ann Lee".to_vec())]),
        ..MobiSpec::default()
    };
    let mut header = header_record(&spec, 8, spec.exth.as_deref());
    let put = |record: &mut Vec<u8>, offset: usize, value: u32| {
        record[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
    };
    header[0..2].copy_from_slice(&2_u16.to_be_bytes());
    put(&mut header, 4, text.len() as u32);
    header[8..10].copy_from_slice(&(text_records.len() as u16).to_be_bytes());
    put(&mut header, 0x6c, image_record as u32);
    put(&mut header, 0xc0, fdst as u32);
    put(&mut header, 0xc4, 2);
    header[0xf2..0xf4].copy_from_slice(&0_u16.to_be_bytes());
    put(&mut header, 0xf4, ncx_index as u32);
    put(&mut header, 0xf8, fragment_index as u32);
    put(&mut header, 0xfc, skeleton_index as u32);
    put(&mut header, 0x104, u32::MAX);

    let mut fdst_record = b"FDST".to_vec();
    for value in [
        12,
        2,
        0,
        html.len() as u32,
        html.len() as u32,
        text.len() as u32,
    ] {
        fdst_record.extend_from_slice(&value.to_be_bytes());
    }
    let mut records = vec![header];
    records.extend(text_records.iter().map(|record| record.to_vec()));
    records.push(image);
    records.push(index_header(
        &[[1, 1, 1, 0], [6, 2, 2, 0], [0, 0, 0, 1]],
        1,
        1,
        0,
    ));
    records.push(index_data(&skeletons));
    records.push(index_header(&[[6, 2, 1, 0], [0, 0, 0, 1]], 1, 1, 0));
    records.push(index_data(&fragments));
    records.push(index_header(
        &[[3, 1, 1, 0], [6, 2, 2, 0], [0, 0, 0, 1]],
        1,
        1,
        1,
    ));
    records.push(index_data(&toc));
    records.push(titles);
    records.push(fdst_record);
    palm_database(&records)
}

/// The words of the test HUFF/CDIC dictionary, phrases 0 to 15: phrases 0, 1, 3 and 4 are
/// compressed (as single-byte codes), phrase 2 is compressed as phrases 0 and 1 (a nested
/// phrase), and the rest are literal. Phrases 16 to 270 are the single bytes 0 to 254.
const HUFF_WORDS: [&str; 16] = [
    "the ",
    "keeper",
    "the keeper",
    " of ",
    "light",
    "sea",
    "ship",
    "night",
    "storm",
    "rock",
    "gull",
    "wick",
    "stair",
    "dusk",
    "dawn",
    "wave",
];

/// The code for byte `byte` in the test dictionary: one byte, `254 - byte`.
fn huff_byte_code(byte: u8) -> u8 {
    assert!(byte < 255, "the test dictionary has no phrase for byte 255");
    254 - byte
}

/// The code for word `word` (0 to 15) in the test dictionary: two bytes, `0xFF00 + 15 - word`.
fn huff_word_code(word: usize) -> [u8; 2] {
    [0xFF, (15 - word) as u8]
}

/// The `HUFF` record and two `CDIC` records (256 phrases, then 15) of the test dictionary
/// [`HUFF_WORDS`] describes. A first byte below 0xFF is a whole 8-bit code naming phrase
/// `270 - byte`; 0xFF starts a 16-bit code `0xFF00 + j` naming phrase `15 - j`.
pub fn huff_cdic() -> Vec<Vec<u8>> {
    let mut huff = b"HUFF".to_vec();
    for value in [24_u32, 24, 24 + 1024, 0, 0] {
        huff.extend_from_slice(&value.to_be_bytes());
    }
    // By first byte: length 8, decided, the largest phrase number 270 as the largest code;
    // 0xFF only says "at least 8 bits".
    for byte in 0..=255_u32 {
        let value: u32 = if byte == 0xFF {
            8
        } else {
            8 | 0x80 | (270 << 8)
        };
        huff.extend_from_slice(&value.to_be_bytes());
    }
    // By length: no codes of 1 to 15 bits start with 0xFF (their smallest code is out of
    // reach), 16-bit codes run from 0xFF00 to 0xFF0F, and there are no longer codes.
    for length in 1..=32_u32 {
        let (smallest, largest): (u32, u32) = match length {
            16 => (0xFF00, 0xFF0F),
            _ if length < 16 => (1 << length, 0),
            _ => (u32::MAX, 0),
        };
        huff.extend_from_slice(&smallest.to_be_bytes());
        huff.extend_from_slice(&largest.to_be_bytes());
    }
    let mut phrases: Vec<(Vec<u8>, bool)> = HUFF_WORDS
        .iter()
        .enumerate()
        .map(|(number, word)| match number {
            0 | 1 | 3 | 4 => (word.bytes().map(huff_byte_code).collect(), false),
            2 => ([huff_word_code(0), huff_word_code(1)].concat(), false),
            _ => (word.as_bytes().to_vec(), true),
        })
        .collect();
    phrases.extend((0..=254_u8).map(|byte| (vec![byte], true)));
    let total = phrases.len() as u32;
    let mut records = vec![huff];
    for chunk in phrases.chunks(256) {
        let mut cdic = b"CDIC".to_vec();
        for value in [16, total, 8] {
            cdic.extend_from_slice(&value.to_be_bytes());
        }
        let mut data = Vec::new();
        let mut offsets = Vec::with_capacity(chunk.len());
        for (bytes, literal) in chunk {
            offsets.push((2 * chunk.len() + data.len()) as u16);
            let size = bytes.len() as u16 | if *literal { 0x8000 } else { 0 };
            data.extend_from_slice(&size.to_be_bytes());
            data.extend_from_slice(bytes);
        }
        cdic.extend(offsets.iter().flat_map(|offset| offset.to_be_bytes()));
        cdic.extend_from_slice(&data);
        records.push(cdic);
    }
    records
}

/// `text` compressed with the test dictionary [`huff_cdic`] makes: the longest word that matches
/// at each place, else the byte.
pub fn huff_compress(text: &[u8]) -> Vec<u8> {
    let mut data = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        let word = HUFF_WORDS
            .iter()
            .enumerate()
            .filter(|(_, word)| text[at..].starts_with(word.as_bytes()))
            .max_by_key(|(_, word)| word.len());
        if let Some((number, word)) = word {
            data.extend_from_slice(&huff_word_code(number));
            at += word.len();
        } else {
            data.push(huff_byte_code(text[at]));
            at += 1;
        }
    }
    data
}

/// A MOBI book without a KF8 part (MOBI 6) titled "Test Book" by Ann Lee, whose text is `html`
/// (in records of 4096 bytes, HUFF/CDIC compressed if `huff`, else stored) and whose image
/// records are `images`; EXTH 201 names the first image as the cover.
pub fn build_mobi6(html: &[u8], images: &[Vec<u8>], huff: bool) -> Vec<u8> {
    let chunks: Vec<&[u8]> = html.chunks(4096).collect();
    let spec = MobiSpec {
        exth: Some(vec![
            (100, b"Ann Lee".to_vec()),
            (201, 0_u32.to_be_bytes().to_vec()),
        ]),
        text_records: chunks.len(),
        images: images.to_vec(),
        ..MobiSpec::default()
    };
    let mut header = header_record(&spec, 6, spec.exth.as_deref());
    let put = |record: &mut Vec<u8>, offset: usize, value: u32| {
        record[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
    };
    put(&mut header, 4, html.len() as u32);
    put(&mut header, 0xf4, u32::MAX);
    let mut records = vec![header];
    if huff {
        records[0][0..2].copy_from_slice(&17480_u16.to_be_bytes());
        records.extend(chunks.iter().map(|chunk| huff_compress(chunk)));
        records.extend(images.iter().cloned());
        let dictionary = huff_cdic();
        let first = records.len() as u32;
        put(&mut records[0], 0x70, first);
        put(&mut records[0], 0x74, dictionary.len() as u32);
        records.extend(dictionary);
    } else {
        records.extend(chunks.iter().map(|chunk| chunk.to_vec()));
        records.extend(images.iter().cloned());
    }
    palm_database(&records)
}

/// The text of a MOBI 6 book of `chapters` chapters of `paragraphs` paragraphs, each on its own
/// page with a picture (resource record 1), the first linking to the last; then a contents page
/// the guide names, linking to each chapter. Paragraphs are left open, as Mobipocket's markup
/// allows, and the text is ASCII.
pub fn mobi6_html(chapters: usize, paragraphs: usize) -> String {
    const PARAGRAPH: &str = "<p height=\"1em\" width=\"1.5em\">the keeper of the light \
        climbed the stair at dusk and trimmed the wick, as the sea beat on the rock.";
    // Positions are written as ten digits, so filling them in keeps every offset.
    let mut html = String::from(
        "<html><head><guide><reference type=\"toc\" title=\"Contents\" \
         filepos=TTTTTTTTTT /></guide></head><body>",
    );
    let mut starts = Vec::with_capacity(chapters);
    for chapter in 0..chapters {
        starts.push(html.len());
        write!(html, "<h2>Chapter {chapter}</h2>").expect("writing to a String cannot fail");
        for _ in 0..paragraphs {
            html.push_str(PARAGRAPH);
        }
        if chapter == 0 {
            html.push_str("<p>See <a filepos=LLLLLLLLLL>the last</a>.");
        }
        html.push_str("<p><img recindex=\"00001\" align=\"middle\"><mbp:pagebreak/>");
    }
    let contents = html.len();
    html.push_str("<p align=center><b>Contents</b>");
    for (chapter, start) in starts.iter().enumerate() {
        write!(html, "<p><a filepos={start:010}>Chapter {chapter}</a>")
            .expect("writing to a String cannot fail");
    }
    html.push_str("</body></html>");
    let last = starts.last().copied().unwrap_or(0);
    html.replace("TTTTTTTTTT", &format!("{contents:010}"))
        .replace("LLLLLLLLLL", &format!("{last:010}"))
}
