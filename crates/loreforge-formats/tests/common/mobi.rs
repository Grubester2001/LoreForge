//! Building small MOBI files for tests. Shared by the Calibre comparison tests and the unit
//! tests in `src/mobi`, which include this file with `#[path]`.
// Test files are tiny, so lengths and counts always fit the header fields they are cast to.
#![allow(clippy::cast_possible_truncation)]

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
    for record in &records {
        file.extend_from_slice(record);
    }
    file
}
