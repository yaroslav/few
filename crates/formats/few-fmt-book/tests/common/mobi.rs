//! A writer of MOBI 6 books, for the shapes the tool that makes the fixtures
//! doesn't write: each kind of compression, windows-1252, each kind of
//! trailing entry, EXTH entries, encryption, pictures, a contents index; and
//! hostile shapes. Written from the format as the MobileRead wiki documents
//! it.

/// How a book's text records are packed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compression {
    None,
    PalmDoc,
    /// Huffman codes into a dictionary of phrases (HUFF and CDIC records).
    Huff,
}

/// What a book's text is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Cp1252,
}

/// The bytes of text a record holds.
pub const RECORD_SIZE: usize = 4096;

/// What says there is no such record.
const NULL: u32 = u32::MAX;

/// The MOBI header's length in a MOBI 6 book.
const MOBI_HEADER: usize = 232;

/// A MOBI 6 book to write: its markup, and how it is written.
#[derive(Clone, Debug)]
pub struct MobiBook {
    html: String,
    compression: Compression,
    encoding: Encoding,
    trailing: u16,
    exth: Vec<(u32, Vec<u8>)>,
    encryption: u16,
    pictures: Vec<Vec<u8>>,
    ncx: Vec<(u32, u8, String)>,
    backwards: bool,
    text_length: Option<u32>,
    past_the_end: bool,
    compression_code: Option<u16>,
    index_count: Option<u32>,
    record_size: usize,
    min_version: u32,
    dictionary: Option<Vec<Vec<u8>>>,
}

impl MobiBook {
    /// A book of `html` (its whole text, page breaks and all), uncompressed,
    /// in UTF-8, in records of 4,096 bytes, with no trailing entries,
    /// metadata, pictures or contents.
    pub fn new(html: &str) -> MobiBook {
        MobiBook {
            html: html.to_owned(),
            compression: Compression::None,
            encoding: Encoding::Utf8,
            trailing: 0,
            exth: Vec::new(),
            encryption: 0,
            pictures: Vec::new(),
            ncx: Vec::new(),
            backwards: false,
            text_length: None,
            past_the_end: false,
            compression_code: None,
            index_count: None,
            record_size: RECORD_SIZE,
            min_version: 6,
            dictionary: None,
        }
    }

    /// Text records of `size` bytes of text each.
    pub fn record_size(mut self, size: usize) -> MobiBook {
        self.record_size = size;
        self
    }

    /// The least version of the format a reader needs, as the header says:
    /// trailing entries count from 5 on.
    pub fn min_version(mut self, version: u32) -> MobiBook {
        self.min_version = version;
        self
    }

    /// `records` (a HUFF record and its CDIC records) in place of the
    /// dictionary the writer makes, whatever they hold; the text is still
    /// packed with the writer's own.
    pub fn dictionary(mut self, records: Vec<Vec<u8>>) -> MobiBook {
        self.dictionary = Some(records);
        self
    }

    pub fn compression(mut self, compression: Compression) -> MobiBook {
        self.compression = compression;
        self
    }

    pub fn encoding(mut self, encoding: Encoding) -> MobiBook {
        self.encoding = encoding;
        self
    }

    /// Trailing entries after each text record, as `flags` says: bit 0 the
    /// multibyte entry (the rest of a character the record cuts), bit 1 an
    /// entry of the kind indexes use.
    pub fn trailing(mut self, flags: u16) -> MobiBook {
        self.trailing = flags;
        self
    }

    /// An EXTH entry of type `kind` holding `bytes`.
    pub fn exth(mut self, kind: u32, bytes: &[u8]) -> MobiBook {
        self.exth.push((kind, bytes.to_vec()));
        self
    }

    pub fn encryption(mut self, encryption: u16) -> MobiBook {
        self.encryption = encryption;
        self
    }

    /// Picture records, the first of them picture 1 (`recindex="00001"`).
    pub fn pictures(mut self, pictures: Vec<Vec<u8>>) -> MobiBook {
        self.pictures = pictures;
        self
    }

    /// A contents index: each entry the byte of the text it leads to, its
    /// level (from 1) and its title.
    pub fn ncx(mut self, entries: &[(u32, u8, &str)]) -> MobiBook {
        self.ncx = (entries.iter())
            .map(|&(at, level, title)| (at, level, title.to_owned()))
            .collect();
        self
    }

    /// The second record's place written before the first's.
    pub fn offsets_backwards(mut self) -> MobiBook {
        self.backwards = true;
        self
    }

    /// The text's length the header says, whatever it is.
    pub fn text_length(mut self, length: u32) -> MobiBook {
        self.text_length = Some(length);
        self
    }

    /// More text records said than the database holds.
    pub fn records_past_the_end(mut self) -> MobiBook {
        self.past_the_end = true;
        self
    }

    /// The compression the header says, whatever it is.
    pub fn compression_code(mut self, code: u16) -> MobiBook {
        self.compression_code = Some(code);
        self
    }

    /// How many records of entries the contents index says it has, whatever
    /// it has.
    pub fn index_count(mut self, count: u32) -> MobiBook {
        self.index_count = Some(count);
        self
    }

    /// Its text in its encoding.
    pub fn text(&self) -> Vec<u8> {
        encoded(&self.html, self.encoding)
    }

    /// Where `needle` first is in its text, as a byte.
    pub fn position(&self, needle: &str) -> u32 {
        let needle = encoded(needle, self.encoding);
        let text = self.text();
        let at = (text.windows(needle.len()))
            .position(|w| w == needle)
            .expect("the needle is in the text");
        at as u32
    }

    /// The book written.
    pub fn bytes(&self) -> Vec<u8> {
        let text = self.text();
        let mut records: Vec<Vec<u8>> = vec![Vec::new()];
        let huff = (self.compression == Compression::Huff)
            .then(|| Huff::new(self.encoding));
        let chunks: Vec<&[u8]> = text.chunks(self.record_size).collect();
        for (i, chunk) in chunks.iter().enumerate() {
            let mut record = match (self.compression, &huff) {
                (Compression::None, _) => chunk.to_vec(),
                (Compression::PalmDoc, _) => palmdoc(chunk),
                (Compression::Huff, Some(huff)) => huff.packed(chunk),
                (Compression::Huff, None) => {
                    unreachable!("a dictionary for its codes")
                }
            };
            if self.trailing & 1 != 0 {
                // The rest of a character this record cuts: the bytes the
                // next one starts with.
                let next = chunks.get(i + 1).copied().unwrap_or_default();
                let rest = next
                    .iter()
                    .take(3)
                    .take_while(|&&b| b & 0xC0 == 0x80)
                    .count();
                record.extend_from_slice(&next[..rest]);
                record.push(rest as u8);
            }
            if self.trailing & 2 != 0 {
                // An entry of four bytes, its size last, read backwards.
                record.extend_from_slice(&[0xC1, 0x05, 0x10, 0x84]);
            }
            records.push(record);
        }
        let text_records = records.len() - 1;
        let huff_first = huff.as_ref().map(|huff| {
            let first = records.len();
            match &self.dictionary {
                Some(dictionary) => {
                    records.extend(dictionary.iter().cloned())
                }
                None => {
                    records.push(huff.table());
                    records.extend(huff.dictionaries());
                }
            }
            (first, records.len() - first)
        });
        let ncx = (!self.ncx.is_empty()).then(|| {
            let first = records.len();
            records.extend(self.index());
            first
        });
        let first_image = (!self.pictures.is_empty()).then(|| {
            let first = records.len();
            records.extend(self.pictures.iter().cloned());
            first
        });
        records[0] = self.record0(
            &text,
            text_records,
            huff_first,
            ncx,
            first_image,
            records.len(),
        );
        database(&records, self.backwards)
    }

    /// Record 0: the PalmDOC header, the MOBI header, the EXTH entries.
    fn record0(
        &self,
        text: &[u8],
        text_records: usize,
        huff: Option<(usize, usize)>,
        ncx: Option<usize>,
        first_image: Option<usize>,
        records: usize,
    ) -> Vec<u8> {
        let mut r = Vec::new();
        let compression =
            self.compression_code.unwrap_or(match self.compression {
                Compression::None => 1,
                Compression::PalmDoc => 2,
                Compression::Huff => 17480,
            });
        put16(&mut r, compression);
        put16(&mut r, 0);
        put32(&mut r, self.text_length.unwrap_or(text.len() as u32));
        let said = if self.past_the_end {
            records + 5
        } else {
            text_records
        };
        put16(&mut r, said as u16);
        put16(&mut r, self.record_size as u16);
        put16(&mut r, self.encryption);
        put16(&mut r, 0);
        // The MOBI header.
        r.extend_from_slice(b"MOBI");
        put32(&mut r, MOBI_HEADER as u32);
        put32(&mut r, 2);
        put32(
            &mut r,
            match self.encoding {
                Encoding::Utf8 => 65001,
                Encoding::Cp1252 => 1252,
            },
        );
        put32(&mut r, 0x1234_5678);
        put32(&mut r, 6);
        for _ in 0..10 {
            put32(&mut r, NULL);
        }
        put32(&mut r, text_records as u32 + 1);
        // The full name: none, as the title is in the EXTH entries.
        let name_at = 16 + MOBI_HEADER + self.exth_bytes().len();
        put32(&mut r, name_at as u32);
        put32(&mut r, 0);
        put32(&mut r, 9);
        put32(&mut r, 0);
        put32(&mut r, 0);
        put32(&mut r, self.min_version);
        put32(&mut r, first_image.map_or(NULL, |first| first as u32));
        let (huff_first, huff_count) = huff.unwrap_or((0, 0));
        put32(&mut r, huff_first as u32);
        put32(&mut r, huff_count as u32);
        put32(&mut r, 0);
        put32(&mut r, 0);
        put32(&mut r, if self.exth.is_empty() { 0 } else { 0x50 });
        r.extend_from_slice(&[0; 32]);
        put32(&mut r, NULL);
        // No DRM block.
        put32(&mut r, NULL);
        put32(&mut r, 0);
        put32(&mut r, 0);
        put32(&mut r, 0);
        r.extend_from_slice(&[0; 8]);
        put16(&mut r, 1);
        put16(&mut r, (records - 1) as u16);
        put32(&mut r, 1);
        put32(&mut r, NULL);
        put32(&mut r, 1);
        put32(&mut r, NULL);
        put32(&mut r, 1);
        r.extend_from_slice(&[0; 8]);
        put32(&mut r, NULL);
        put32(&mut r, 0);
        put32(&mut r, NULL);
        put32(&mut r, NULL);
        put32(&mut r, u32::from(self.trailing));
        put32(&mut r, ncx.map_or(NULL, |first| first as u32));
        assert_eq!(r.len(), 16 + MOBI_HEADER);
        r.extend_from_slice(&self.exth_bytes());
        r.extend_from_slice(&[0; 4]);
        r
    }

    /// The EXTH entries, padded to four bytes; nothing without any.
    fn exth_bytes(&self) -> Vec<u8> {
        if self.exth.is_empty() {
            return Vec::new();
        }
        let mut entries = Vec::new();
        for (kind, bytes) in &self.exth {
            put32(&mut entries, *kind);
            put32(&mut entries, 8 + bytes.len() as u32);
            entries.extend_from_slice(bytes);
        }
        let mut exth = b"EXTH".to_vec();
        put32(&mut exth, 12 + entries.len() as u32);
        put32(&mut exth, self.exth.len() as u32);
        exth.extend_from_slice(&entries);
        while !exth.len().is_multiple_of(4) {
            exth.push(0);
        }
        exth
    }

    /// The contents index: its header record (with its tags), its records of
    /// entries, one record of strings.
    fn index(&self) -> Vec<Vec<u8>> {
        // The strings: each title, its length before it.
        // In records of strings each under 64 KiB, a title named by its
        // record (in the high 16 bits) and its place in it.
        let mut strings: Vec<Vec<u8>> = vec![Vec::new()];
        let mut titles = Vec::new();
        for (_, _, title) in &self.ncx {
            let title = encoded(title, self.encoding);
            if strings.last().unwrap().len() + title.len() > 0xF000 {
                strings.push(Vec::new());
            }
            let record = strings.len() - 1;
            let last = strings.last_mut().unwrap();
            titles.push((record as u32) << 16 | last.len() as u32);
            last.extend_from_slice(&forward(title.len() as u32));
            last.extend_from_slice(&title);
        }
        // Tags: 1 its byte, 2 its length, 3 its title, 4 its depth; one
        // control byte.
        let tags = [
            [1, 1, 0x01, 0],
            [2, 1, 0x02, 0],
            [3, 1, 0x04, 0],
            [4, 1, 0x08, 0],
        ];
        let entries: Vec<Vec<u8>> =
            (self.ncx.iter().zip(&titles).enumerate())
                .map(|(n, ((at, level, _), title))| {
                    let values = [*at, 0, *title, u32::from(level - 1)];
                    entry(format!("{n:03}").as_bytes(), &[0x0F], &values)
                })
                .collect();
        let mut index = index_records(&tags, 1, &entries, &strings);
        if let Some(count) = self.index_count {
            put32_at(&mut index[0], 0x18, count);
        }
        index
    }
}

/// An index entry: its name, its control bytes, then `values`, each as an
/// index writes a number.
pub fn entry(name: &[u8], control: &[u8], values: &[u32]) -> Vec<u8> {
    let mut entry = vec![name.len() as u8];
    entry.extend_from_slice(name);
    entry.extend_from_slice(control);
    for &value in values {
        entry.extend_from_slice(&forward(value));
    }
    entry
}

/// An index of `entries` (each as [`entry`] writes one) through `tags` (each
/// its number, its values per group, its mask and 0; the end of the control
/// bytes added) and `control` bytes: its header record, then records of
/// entries as many as they fill (their places in the record each a 16-bit
/// number), then the records of `strings`.
pub fn index_records(
    tags: &[[u8; 4]],
    control: u32,
    entries: &[Vec<u8>],
    strings: &[Vec<u8>],
) -> Vec<Vec<u8>> {
    let mut tagx = b"TAGX".to_vec();
    put32(&mut tagx, 12 + 4 * (tags.len() as u32 + 1));
    put32(&mut tagx, control);
    for tag in tags {
        tagx.extend_from_slice(tag);
    }
    tagx.extend_from_slice(&[0, 0, 0, 1]);
    let mut data = Vec::new();
    let mut at = 0;
    while at < entries.len() || data.is_empty() {
        let mut bytes = Vec::new();
        let mut offsets = Vec::new();
        while at < entries.len()
            && 192 + bytes.len() + entries[at].len() < 0xF000
        {
            offsets.push((192 + bytes.len()) as u16);
            bytes.extend_from_slice(&entries[at]);
            at += 1;
        }
        data.push(index_record(&bytes, &offsets, offsets.len() as u32, &[]));
    }
    // The header: the tags, then (as writers keep it) one entry's name for
    // each record.
    let names: Vec<u8> = (0..data.len()).flat_map(|_| [1, b'0']).collect();
    let offsets: Vec<u16> = (0..data.len())
        .map(|n| (192 + tagx.len() + 2 * n) as u16)
        .collect();
    let mut header = index_record(&names, &offsets, data.len() as u32, &tagx);
    put32_at(&mut header, 36, entries.len() as u32);
    put32_at(&mut header, 52, strings.len() as u32);
    let mut records = vec![header];
    records.extend(data);
    records.extend(strings.iter().cloned());
    records
}

/// An index record: its header (`count` at 24), `tagx` after it, then
/// `entries` and their offsets.
fn index_record(
    entries: &[u8],
    offsets: &[u16],
    count: u32,
    tagx: &[u8],
) -> Vec<u8> {
    let mut r = b"INDX".to_vec();
    put32(&mut r, 192);
    r.resize(192, 0);
    r.extend_from_slice(tagx);
    r.extend_from_slice(entries);
    while !r.len().is_multiple_of(4) {
        r.push(0);
    }
    let idxt = r.len();
    r.extend_from_slice(b"IDXT");
    for &offset in offsets {
        put16(&mut r, offset);
    }
    while !r.len().is_multiple_of(4) {
        r.push(0);
    }
    put32_at(&mut r, 20, idxt as u32);
    put32_at(&mut r, 24, count);
    put32_at(&mut r, 28, 65001);
    r
}

/// Record 0 of a text stored as it is (`text_length` bytes in `text_records`
/// records of 4,096 bytes): the PalmDOC header, then a MOBI header 264 bytes
/// long of format `version` in UTF-8, with no index, picture or EXTH, and
/// `fields` (each a place in the record and its 32-bit value) written over
/// it.
pub fn record0(
    version: u32,
    text_length: usize,
    text_records: usize,
    fields: &[(usize, u32)],
) -> Vec<u8> {
    let mut r = Vec::new();
    put16(&mut r, 1);
    put16(&mut r, 0);
    put32(&mut r, text_length as u32);
    put16(&mut r, text_records as u16);
    put16(&mut r, RECORD_SIZE as u16);
    put32(&mut r, 0);
    r.extend_from_slice(b"MOBI");
    put32(&mut r, 264);
    put32(&mut r, 2);
    put32(&mut r, 65001);
    r.resize(16 + 264, 0);
    // Every record a field names: none.
    for at in (0x28..0x50).chain(0xC0..0xC4).chain(0xF4..0x108).step_by(4) {
        put32_at(&mut r, at, NULL);
    }
    put32_at(&mut r, 0x24, version);
    put32_at(&mut r, 0x68, version);
    put32_at(&mut r, 0x6C, NULL);
    put32_at(&mut r, 0xC4, 1);
    put32_at(&mut r, 0xF0, 0);
    for &(at, value) in fields {
        put32_at(&mut r, at, value);
    }
    r.extend_from_slice(&[0; 4]);
    r
}

/// A Palm database of `records`, typed `BOOKMOBI`.
pub fn database_of(records: &[Vec<u8>]) -> Vec<u8> {
    database(records, false)
}

/// A part of [`kf8_book`]: its skeleton, and the fragments it takes in, each
/// the byte of the part (as rebuilt so far) it goes at and its bytes.
pub type KfPart = (Vec<u8>, Vec<(u32, Vec<u8>)>);

/// A KF8 book alone in its file, stored as it is, of `parts`: each part its
/// skeleton and the fragments it takes in, each fragment the byte of the part
/// (as rebuilt so far) it goes at and its bytes. Its skeleton and fragment
/// indexes are written as kindling writes them; it has one flow, no contents
/// and no pictures.
pub fn kf8_book(parts: &[KfPart]) -> Vec<u8> {
    let mut text = Vec::new();
    let mut skeletons = Vec::new();
    let mut fragments = Vec::new();
    for (n, (skeleton, pieces)) in parts.iter().enumerate() {
        let start = text.len() as u32;
        text.extend_from_slice(skeleton);
        let values = [pieces.len() as u32, start, skeleton.len() as u32];
        let name = format!("SKEL{n:010}");
        skeletons.push(entry(name.as_bytes(), &[0x05], &values));
        for (insert, piece) in pieces {
            let name = (start + insert).to_string();
            fragments.push(entry(
                name.as_bytes(),
                &[0x01],
                &[0, piece.len() as u32],
            ));
            text.extend_from_slice(piece);
        }
    }
    kf8_of(&text, &skeletons, &fragments)
}

/// A KF8 book alone in its file of `text`, `skeletons` entries claiming all
/// of it each, with no fragments: one part of it claimed again and again, as
/// no tool writes one.
pub fn kf8_claimed(text: &[u8], skeletons: usize) -> Vec<u8> {
    let values = [0, 0, text.len() as u32];
    let entries: Vec<Vec<u8>> = (0..skeletons)
        .map(|n| entry(format!("SKEL{n:010}").as_bytes(), &[0x05], &values))
        .collect();
    kf8_of(text, &entries, &[])
}

/// A KF8 book alone in its file, stored as it is: `text`, then its skeleton
/// and fragment indexes of `skeletons` and `fragments` (each as [`entry`]
/// writes one).
fn kf8_of(
    text: &[u8],
    skeletons: &[Vec<u8>],
    fragments: &[Vec<u8>],
) -> Vec<u8> {
    let skeletons =
        index_records(&[[1, 1, 0x03, 0], [6, 2, 0x0C, 0]], 1, skeletons, &[]);
    let fragments = index_records(&[[6, 2, 0x01, 0]], 1, fragments, &[]);
    let chunks: Vec<Vec<u8>> =
        text.chunks(RECORD_SIZE).map(<[u8]>::to_vec).collect();
    let skeleton_at = 1 + chunks.len();
    let fragment_at = skeleton_at + skeletons.len();
    let fields = [(0xFC, skeleton_at as u32), (0xF8, fragment_at as u32)];
    let mut records = vec![record0(8, text.len(), chunks.len(), &fields)];
    records.extend(chunks);
    records.extend(skeletons);
    records.extend(fragments);
    database_of(&records)
}

/// A HUFF record whose codes are all eight bits long: code `b` names phrase
/// `255 − b`.
pub fn huff_of_bytes() -> Vec<u8> {
    let mut r = b"HUFF".to_vec();
    for field in [24, 24, 24 + 1024, 0, 0] {
        put32(&mut r, field);
    }
    for _ in 0..256 {
        put32(&mut r, (255 << 8) | 0x80 | 8);
    }
    r.resize(24 + 1024 + 256, 0);
    r
}

/// A CDIC record of `phrases` (each its bytes, and whether they are stored as
/// they are or packed), the dictionary said to hold `total`.
pub fn cdic(phrases: &[(Vec<u8>, bool)], total: u32) -> Vec<u8> {
    let bits = phrases.len().next_power_of_two().trailing_zeros();
    let mut r = b"CDIC".to_vec();
    put32(&mut r, 16);
    put32(&mut r, total);
    put32(&mut r, bits);
    let mut at = 2 * phrases.len();
    for (phrase, _) in phrases {
        put16(&mut r, at as u16);
        at += 2 + phrase.len();
    }
    for (phrase, literal) in phrases {
        let flag = if *literal { 0x8000 } else { 0 };
        put16(&mut r, flag | phrase.len() as u16);
        r.extend_from_slice(phrase);
    }
    r
}

/// A CDIC record of `1 << bits` phrases, the dictionary said to hold 2^20:
/// phrase 0 stored and empty, and every other one `packed`, its bytes stored
/// once and named by them all.
pub fn cdic_sharing(bits: u32, packed: &[u8]) -> Vec<u8> {
    let count = 1usize << bits;
    let mut r = b"CDIC".to_vec();
    put32(&mut r, 16);
    put32(&mut r, 1 << 20);
    put32(&mut r, bits);
    let table = 2 * count;
    put16(&mut r, table as u16);
    for _ in 1..count {
        put16(&mut r, (table + 2) as u16);
    }
    put16(&mut r, 0x8000);
    put16(&mut r, packed.len() as u16);
    r.extend_from_slice(packed);
    r
}

/// A Palm database of `records`, typed `BOOKMOBI`.
fn database(records: &[Vec<u8>], backwards: bool) -> Vec<u8> {
    let mut db = vec![0; 32];
    db[..4].copy_from_slice(b"book");
    put16(&mut db, 0);
    put16(&mut db, 0);
    for _ in 0..6 {
        put32(&mut db, 0);
    }
    db.extend_from_slice(b"BOOKMOBI");
    put32(&mut db, 2 * records.len() as u32 - 1);
    put32(&mut db, 0);
    put16(&mut db, records.len() as u16);
    let mut at = 78 + 8 * records.len() + 2;
    let mut starts = Vec::new();
    for record in records {
        starts.push(at as u32);
        at += record.len();
    }
    if backwards {
        starts.swap(1, 2);
    }
    for (i, start) in starts.iter().enumerate() {
        put32(&mut db, *start);
        put32(&mut db, 2 * i as u32);
    }
    db.extend_from_slice(&[0, 0]);
    for record in records {
        db.extend_from_slice(record);
    }
    db
}

/// How far back, and how many bytes, a PalmDOC copy may reach and take.
const PALMDOC_REACH: usize = 2047;
const PALMDOC_LONGEST: usize = 10;

/// How many earlier places with the same three bytes [`palmdoc`] tries for a
/// copy, nearest first: few, so packing stays quick.
const TRIED: usize = 16;

/// `text` packed with PalmDOC's LZ77, each of its four codes used: the
/// longest copy of 3 bytes or more found among the nearest earlier places
/// starting with the same three bytes (within a copy's reach), else a space
/// and a letter as one byte, else a byte that stands for itself, else a run
/// of up to 8 bytes as they are.
fn palmdoc(text: &[u8]) -> Vec<u8> {
    let plain = |b: u8| b == 0 || (0x09..0x80).contains(&b);
    let three = |at: usize| text.get(at..at + 3).map(|t| [t[0], t[1], t[2]]);
    // The last place each three bytes started, and for each place the one
    // before it.
    let mut last: std::collections::HashMap<[u8; 3], usize> =
        std::collections::HashMap::new();
    let mut before = vec![usize::MAX; text.len()];
    let mut seen = 0;
    let mut out = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        while seen < at {
            if let Some(key) = three(seen) {
                before[seen] = last.insert(key, seen).unwrap_or(usize::MAX);
            }
            seen += 1;
        }
        let mut longest: Option<(usize, usize)> = None;
        let mut place = three(at).and_then(|key| last.get(&key).copied());
        for _ in 0..TRIED {
            let Some(from) = place.filter(|&from| at - from <= PALMDOC_REACH)
            else {
                break;
            };
            let len = (0..PALMDOC_LONGEST.min(text.len() - at))
                .take_while(|&n| text[at + n] == text[from + n])
                .count();
            if longest.is_none_or(|(best, _)| len > best) {
                longest = Some((len, at - from));
            }
            place = Some(before[from]).filter(|&p| p != usize::MAX);
        }
        if let Some((len, back)) = longest.filter(|&(len, _)| len >= 3) {
            put16(&mut out, 0x8000 | (back as u16) << 3 | (len - 3) as u16);
            at += len;
        } else if text[at] == b' '
            && text.get(at + 1).is_some_and(|b| (0x40..0x80).contains(b))
        {
            out.push(text[at + 1] ^ 0x80);
            at += 2;
        } else if plain(text[at]) {
            out.push(text[at]);
            at += 1;
        } else {
            let run = text[at..]
                .iter()
                .take(8)
                .take_while(|&&b| !plain(b))
                .count();
            out.push(run as u8);
            out.extend_from_slice(&text[at..at + run]);
            at += run;
        }
    }
    out
}

/// `text` in `encoding`.
fn encoded(text: &str, encoding: Encoding) -> Vec<u8> {
    match encoding {
        Encoding::Utf8 => text.as_bytes().to_vec(),
        Encoding::Cp1252 => {
            let (bytes, _, unmappable) =
                encoding_rs::WINDOWS_1252.encode(text);
            assert!(!unmappable, "the text is all in windows-1252");
            bytes.into_owned()
        }
    }
}

/// `n` as an index writes it: seven bits a byte, most significant first, the
/// last byte's top bit set.
pub fn forward(n: u32) -> Vec<u8> {
    let mut groups = vec![(n & 0x7F) as u8 | 0x80];
    let mut n = n >> 7;
    while n > 0 {
        groups.push((n & 0x7F) as u8);
        n >>= 7;
    }
    groups.reverse();
    groups
}

fn put16(out: &mut Vec<u8>, n: u16) {
    out.extend_from_slice(&n.to_be_bytes());
}

fn put32(out: &mut Vec<u8>, n: u32) {
    out.extend_from_slice(&n.to_be_bytes());
}

fn put32_at(out: &mut [u8], at: usize, n: u32) {
    out[at..at + 4].copy_from_slice(&n.to_be_bytes());
}

/// A dictionary of phrases and their codes: every byte a phrase of itself, a
/// few longer phrases, and one phrase stored packed, which unpacks through
/// two others. Phrase `r` has code `247 − r`, eight bits long, for `r` up to
/// 247; past it code `4343 − r`, twelve bits long, after the eight-bit
/// prefixes `F8` to `FF`.
struct Huff {
    /// The longer phrases, each in the text's encoding, in their order after
    /// the bytes, the packed one last.
    longer: Vec<Vec<u8>>,
}

/// The phrase stored packed, and the two it unpacks through.
const PACKED: (&str, &str) = ("Harbour", " Lights");

impl Huff {
    fn new(encoding: Encoding) -> Huff {
        let mut longer: Vec<Vec<u8>> = [PACKED.0, PACKED.1, " the ", "café"]
            .iter()
            .map(|phrase| encoded(phrase, encoding))
            .collect();
        longer.push(encoded(&format!("{}{}", PACKED.0, PACKED.1), encoding));
        Huff { longer }
    }

    /// The code of phrase `r`: its bits and how many.
    fn code(r: usize) -> (u32, u32) {
        if r <= 247 {
            (247 - r as u32, 8)
        } else {
            (4343 - r as u32, 12)
        }
    }

    /// `chunk` as codes: the longest phrase at each place, else its byte.
    fn packed(&self, chunk: &[u8]) -> Vec<u8> {
        let mut bits = Bits::default();
        let mut at = 0;
        while at < chunk.len() {
            let longest = (self.longer.iter().enumerate())
                .filter(|(_, phrase)| chunk[at..].starts_with(phrase))
                .max_by_key(|(_, phrase)| phrase.len());
            match longest {
                Some((n, phrase)) => {
                    bits.push(Huff::code(256 + n));
                    at += phrase.len();
                }
                None => {
                    bits.push(Huff::code(usize::from(chunk[at])));
                    at += 1;
                }
            }
        }
        bits.bytes()
    }

    /// The HUFF record: the eight-bit table, then each length's few and
    /// greatest code.
    fn table(&self) -> Vec<u8> {
        let mut r = b"HUFF".to_vec();
        put32(&mut r, 24);
        put32(&mut r, 24);
        put32(&mut r, 24 + 1024);
        put32(&mut r, 0);
        put32(&mut r, 0);
        for b in 0..256u32 {
            let entry = if b <= 247 { (247 << 8) | 0x80 | 8 } else { 12 };
            put32(&mut r, entry);
        }
        for len in 1..=32 {
            let (least, most) =
                if len == 12 { (0xF80, 4343) } else { (0, 0) };
            put32(&mut r, least);
            put32(&mut r, most);
        }
        r
    }

    /// The CDIC records: 256 phrases each.
    fn dictionaries(&self) -> Vec<Vec<u8>> {
        let mut phrases: Vec<(Vec<u8>, bool)> =
            (0..=255u8).map(|b| (vec![b], true)).collect();
        let packed = self.longer.len() - 1;
        for (n, phrase) in self.longer.iter().enumerate() {
            if n == packed {
                let mut bits = Bits::default();
                bits.push(Huff::code(256));
                bits.push(Huff::code(257));
                phrases.push((bits.bytes(), false));
            } else {
                phrases.push((phrase.clone(), true));
            }
        }
        let total = phrases.len() as u32;
        (phrases.chunks(256))
            .map(|some| {
                let mut r = b"CDIC".to_vec();
                put32(&mut r, 16);
                put32(&mut r, total);
                put32(&mut r, 8);
                let mut bodies = Vec::new();
                let mut offsets = Vec::new();
                for (phrase, literal) in some {
                    offsets.push((2 * some.len() + bodies.len()) as u16);
                    let flag = if *literal { 0x8000 } else { 0 };
                    put16(&mut bodies, flag | phrase.len() as u16);
                    bodies.extend_from_slice(phrase);
                }
                for offset in offsets {
                    put16(&mut r, offset);
                }
                r.extend_from_slice(&bodies);
                r
            })
            .collect()
    }
}

/// Bits written most significant first.
#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    used: u32,
}

impl Bits {
    fn push(&mut self, (code, len): (u32, u32)) {
        for bit in (0..len).rev() {
            if self.used.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if code >> bit & 1 == 1 {
                let last = self.bytes.len() - 1;
                self.bytes[last] |= 0x80 >> (self.used % 8);
            }
            self.used += 1;
        }
    }

    /// The bits written, the last byte's rest zero.
    fn bytes(self) -> Vec<u8> {
        self.bytes
    }
}

/// A PNG of `width` by `height` pixels, each of `rgb`.
pub fn png(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
    use std::io::Write;
    let chunk = |out: &mut Vec<u8>, kind: &[u8], data: &[u8]| {
        put32(out, data.len() as u32);
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(data);
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        put32(out, crc.sum());
    };
    let mut header = Vec::new();
    put32(&mut header, width);
    put32(&mut header, height);
    header.extend_from_slice(&[8, 2, 0, 0, 0]);
    // Each row its filter (none), then its pixels.
    let row: Vec<u8> = std::iter::once(0)
        .chain(rgb.repeat(width as usize))
        .collect();
    let rows = row.repeat(height as usize);
    let mut packed = flate2::write::ZlibEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    );
    packed.write_all(&rows).unwrap();
    let data = packed.finish().unwrap();
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &header);
    chunk(&mut out, b"IDAT", &data);
    chunk(&mut out, b"IEND", &[]);
    out
}
