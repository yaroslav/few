//! The directories (IFDs) of a TIFF structure, walked for the JPEG pictures
//! they point to, and for what tells a RAW file from a TIFF.
//!
//! Every number comes from the file, so each is checked. A directory, and
//! every byte a JPEG is said to take, must lie within the file. A directory
//! is read once however often it is pointed to, so a loop ends there. At
//! most [`MAX_DIRECTORIES`] are read, [`MAX_ENTRIES`] entries of each, and
//! none more than [`MAX_DEPTH`] steps below the first. Directories still to
//! read wait in a list: nothing here recurses. Of the tags that lead to
//! other directories only a directory's first of each is followed (TIFF
//! allows a tag once), so each directory read adds at most
//! [`MAX_SUB_DIRECTORIES`] and two more to the list.
//!
//! JPEGs are found where cameras put them: a directory's one strip of JPEG
//! data (CR2's full-size picture, DNG's previews), the Exif thumbnail's
//! two tags (NEF, ARW, PEF, SRW), Panasonic's own tag in an RW2's first
//! directory, and the preview in an Olympus maker's note.

use image::metadata::Orientation;

use super::{SMALL_OFFSET, Span, Within};

/// The most directories read in one file. Cameras write fewer than a
/// dozen.
const MAX_DIRECTORIES: usize = 64;

/// The most entries read of one directory; any after them are left alone.
const MAX_ENTRIES: u16 = 512;

/// How far below the first directory one is read: sub-directories,
/// the Exif directory, a maker's note and the settings in it.
const MAX_DEPTH: u8 = 4;

/// The most sub-directories followed from one directory, of those its
/// first SubIFDs entry names.
const MAX_SUB_DIRECTORIES: u32 = 16;

/// The most JPEGs kept to look at.
const MAX_JPEGS: usize = 32;

/// The most bytes of the maker's name read.
const MAX_MAKE: u32 = 64;

// TIFF and Exif tags.
const NEW_SUBFILE_TYPE: u16 = 0x00FE;
const COMPRESSION: u16 = 0x0103;
const PHOTOMETRIC: u16 = 0x0106;
const MAKE: u16 = 0x010F;
const STRIP_OFFSETS: u16 = 0x0111;
const ORIENTATION: u16 = 0x0112;
const SAMPLES_PER_PIXEL: u16 = 0x0115;
const STRIP_BYTE_COUNTS: u16 = 0x0117;
const SUB_IFDS: u16 = 0x014A;
const JPEG_START: u16 = 0x0201;
const JPEG_LENGTH: u16 = 0x0202;
/// TIFF/EP's colour filter array: its size, and its colours.
const CFA_REPEAT_PATTERN_DIM: u16 = 0x828D;
const CFA_PATTERN: u16 = 0x828E;
const EXIF_IFD: u16 = 0x8769;
const MAKER_NOTE: u16 = 0x927C;
const DNG_VERSION: u16 = 0xC612;
/// Panasonic's full-size JPEG.
const PANASONIC_JPEG: u16 = 0x002E;
/// Olympus's camera settings, in its maker's note, and the preview in them.
const OLYMPUS_SETTINGS: u16 = 0x2020;
const OLYMPUS_PREVIEW_VALID: u16 = 0x0100;
const OLYMPUS_PREVIEW_START: u16 = 0x0101;
const OLYMPUS_PREVIEW_LENGTH: u16 = 0x0102;

/// The compressions whose one strip is a whole JPEG: the old way and the
/// new.
const JPEG_COMPRESSIONS: [u32; 2] = [6, 7];

/// The photometric interpretations of a sensor's data: a colour filter
/// array (TIFF/EP and DNG), or DNG's linear raw data.
pub(super) const SENSOR_DATA: [u32; 2] = [32803, 34892];

/// The most compressions kept.
const MAX_COMPRESSIONS: usize = 16;

/// The bytes a value of each field type takes, by the type's code (0 is
/// none).
const TYPE_SIZES: [u64; 14] = [0, 1, 1, 2, 4, 8, 1, 1, 2, 4, 8, 4, 8, 4];
const ASCII: u16 = 2;
const SHORT: u16 = 3;
const LONG: u16 = 4;
const UNDEFINED: u16 = 7;
const IFD: u16 = 13;

/// How a TIFF structure writes its numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Order {
    Little,
    Big,
}

impl Order {
    fn u16(self, bytes: [u8; 2]) -> u16 {
        match self {
            Order::Little => u16::from_le_bytes(bytes),
            Order::Big => u16::from_be_bytes(bytes),
        }
    }

    fn u32(self, bytes: [u8; 4]) -> u32 {
        match self {
            Order::Little => u32::from_le_bytes(bytes),
            Order::Big => u32::from_be_bytes(bytes),
        }
    }
}

/// Whose TIFF structure it is, by its magic number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Flavour {
    /// TIFF's own, 42.
    Tiff,
    /// An RW2's.
    Panasonic,
    /// An ORF's, either of them.
    Olympus,
}

/// The byte order, the flavour and the first directory's offset of the
/// TIFF structure `head` starts with. The first directory can't be inside
/// the eight bytes of the header. Panasonic's and Olympus's magic numbers
/// are letters, so text can start like them: their first directory must
/// also come early, as theirs always does (at 8 or 24), at an offset text
/// can't spell.
pub(super) fn header(head: &[u8]) -> Option<(Order, Flavour, u32)> {
    let order = match head.get(..2)? {
        b"II" => Order::Little,
        b"MM" => Order::Big,
        _ => return None,
    };
    let magic = order.u16(head.get(2..4)?.try_into().ok()?);
    let flavour = match (order, magic) {
        (_, 42) => Flavour::Tiff,
        (Order::Little, 0x55) => Flavour::Panasonic,
        (_, 0x4F52) | (Order::Little, 0x5352) => Flavour::Olympus,
        _ => return None,
    };
    let first = order.u32(head.get(4..8)?.try_into().ok()?);
    let early = flavour == Flavour::Tiff || first < SMALL_OFFSET;
    (first >= 8 && early).then_some((order, flavour, first))
}

/// What the walk found.
#[derive(Default)]
pub(super) struct Survey {
    /// The first directory has DNG's version tag.
    pub(super) dng: bool,
    /// Some directory holds a sensor's data, by its photometric
    /// interpretation or its colour filter array's tags.
    pub(super) sensor_data: bool,
    /// The compressions the pictures are stored with, each once: a maker's
    /// own marks its sensor's data.
    pub(super) compressions: Vec<u32>,
    /// The camera's maker, as the first directory names it.
    pub(super) make: Vec<u8>,
    /// How the pictures are turned, as the first directory says: none when
    /// it says nothing, or nothing that means a way to turn.
    pub(super) orientation: Option<Orientation>,
    /// Where JPEGs may be, each within the file, each start once.
    pub(super) jpegs: Vec<Span>,
    /// What the first directory says of its own picture.
    pub(super) first_page: Page,
}

/// What a directory says of its picture, as far as telling a thumbnail
/// from a sensor's data goes.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Page {
    pub(super) photometric: Option<u32>,
    pub(super) samples_per_pixel: Option<u32>,
    /// A reduced picture (bit 0 of NewSubFileType): a thumbnail.
    pub(super) reduced: bool,
    pub(super) compression: Option<u32>,
    /// It has a colour filter array's tags.
    pub(super) cfa: bool,
}

/// Walks the TIFF structure whose first directory is at `first`.
pub(super) fn survey(
    within: &mut Within<'_>,
    order: Order,
    flavour: Flavour,
    first: u32,
) -> Survey {
    let mut walk = Walk {
        within,
        flavour,
        survey: Survey::default(),
        visited: Vec::new(),
        waiting: Vec::new(),
    };
    let frame = Frame { order, base: 0 };
    walk.wait_for(frame, first, Kind::First, 0);
    while let Some(dir) = walk.waiting.pop() {
        if walk.visited.contains(&dir.at) {
            continue;
        }
        if walk.visited.len() == MAX_DIRECTORIES {
            break;
        }
        walk.visited.push(dir.at);
        walk.read(&dir);
    }
    walk.survey
}

/// Where a directory's offsets count from (the file's start, or a maker's
/// note's), and its byte order.
#[derive(Clone, Copy)]
struct Frame {
    order: Order,
    base: u64,
}

/// What a directory is, which says which of its tags matter.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// The first directory: a picture, and what is said of the whole file.
    First,
    /// Another picture: the directories after the first, and the
    /// sub-directories.
    Picture,
    /// The Exif directory, for the maker's note.
    Exif,
    /// An Olympus maker's note, for the camera settings.
    Olympus,
    /// Olympus's camera settings, for the preview.
    OlympusSettings,
}

struct Directory {
    /// Where it is in the file.
    at: u64,
    frame: Frame,
    kind: Kind,
    depth: u8,
}

/// One directory entry.
struct Entry {
    tag: u16,
    kind: u16,
    count: u32,
    /// The value, or where it is when it takes more than four bytes.
    field: [u8; 4],
}

impl Entry {
    fn parse(bytes: &[u8; 12], order: Order) -> Entry {
        Entry {
            tag: order.u16([bytes[0], bytes[1]]),
            kind: order.u16([bytes[2], bytes[3]]),
            count: order.u32([bytes[4], bytes[5], bytes[6], bytes[7]]),
            field: [bytes[8], bytes[9], bytes[10], bytes[11]],
        }
    }

    /// How many bytes its value takes; none for a type TIFF doesn't have.
    fn size(&self) -> Option<u64> {
        let each =
            *TYPE_SIZES.get(usize::from(self.kind)).filter(|&&n| n > 0)?;
        Some(each * u64::from(self.count))
    }

    /// The one number it holds: a SHORT, a LONG or a directory's offset.
    fn number(&self, order: Order) -> Option<u32> {
        if self.count != 1 {
            return None;
        }
        match self.kind {
            SHORT => {
                Some(u32::from(order.u16([self.field[0], self.field[1]])))
            }
            LONG | IFD => Some(order.u32(self.field)),
            _ => None,
        }
    }

    /// Where its value is, when it is too large to be in the entry.
    fn offset(&self, order: Order) -> Option<u32> {
        (self.size()? > 4).then(|| order.u32(self.field))
    }
}

struct Walk<'w, 'f> {
    within: &'w mut Within<'f>,
    flavour: Flavour,
    survey: Survey,
    /// Where the directories read are.
    visited: Vec<u64>,
    /// Directories to read.
    waiting: Vec<Directory>,
}

impl Walk<'_, '_> {
    /// The directory at `offset` in `frame` to be read, unless the offset
    /// is 0 (none) or it is too deep.
    fn wait_for(&mut self, frame: Frame, offset: u32, kind: Kind, depth: u8) {
        if offset != 0 && depth <= MAX_DEPTH {
            self.waiting.push(Directory {
                at: frame.base + u64::from(offset),
                frame,
                kind,
                depth,
            });
        }
    }

    /// A JPEG may be the `len` bytes at `offset` in `frame`.
    fn jpeg(&mut self, frame: Frame, offset: u32, len: u32) {
        let start = frame.base + u64::from(offset);
        if self.survey.jpegs.len() < MAX_JPEGS
            && let Some(span) = self.within.preview(start, u64::from(len))
            && !self.survey.jpegs.iter().any(|s| s.start == start)
        {
            self.survey.jpegs.push(span);
        }
    }

    fn read(&mut self, dir: &Directory) {
        let order = dir.frame.order;
        let Some(count) =
            self.within.array::<2>(dir.at).map(|n| order.u16(n))
        else {
            return;
        };
        let mut entries = vec![0; usize::from(count.min(MAX_ENTRIES)) * 12];
        if self.within.read(dir.at + 2, &mut entries).is_none() {
            return;
        }
        let entries: Vec<Entry> = entries
            .as_chunks::<12>()
            .0
            .iter()
            .map(|e| Entry::parse(e, order))
            .collect();
        match dir.kind {
            Kind::First | Kind::Picture => self.picture(dir, &entries),
            Kind::Exif => self.exif(dir, &entries),
            Kind::Olympus => self.olympus(dir, &entries),
            Kind::OlympusSettings => self.olympus_settings(dir, &entries),
        }
        // Pictures come one after another; the others stand alone.
        if matches!(dir.kind, Kind::First | Kind::Picture) {
            let next = dir.at + 2 + u64::from(count) * 12;
            if let Some(next) = self.within.array::<4>(next) {
                self.wait_for(
                    dir.frame,
                    order.u32(next),
                    Kind::Picture,
                    dir.depth,
                );
            }
        }
    }

    fn picture(&mut self, dir: &Directory, entries: &[Entry]) {
        let order = dir.frame.order;
        let (mut compression, mut strip, mut strip_len) = (None, None, None);
        let (mut jpeg, mut jpeg_len) = (None, None);
        let (mut sub_ifds, mut exif) = (None, None);
        let mut page = Page::default();
        for e in entries {
            match e.tag {
                NEW_SUBFILE_TYPE => {
                    page.reduced = e.number(order).is_some_and(|t| t & 1 == 1)
                }
                COMPRESSION => compression = e.number(order),
                PHOTOMETRIC => page.photometric = e.number(order),
                SAMPLES_PER_PIXEL => page.samples_per_pixel = e.number(order),
                CFA_REPEAT_PATTERN_DIM | CFA_PATTERN => page.cfa = true,
                STRIP_OFFSETS => strip = e.number(order),
                STRIP_BYTE_COUNTS => strip_len = e.number(order),
                JPEG_START => jpeg = e.number(order),
                JPEG_LENGTH => jpeg_len = e.number(order),
                SUB_IFDS => _ = sub_ifds.get_or_insert(e),
                EXIF_IFD => _ = exif.get_or_insert(e),
                _ if dir.kind == Kind::First => {
                    self.about_the_file(dir.frame, e)
                }
                _ => {}
            }
        }
        if page.cfa
            || page.photometric.is_some_and(|p| SENSOR_DATA.contains(&p))
        {
            self.survey.sensor_data = true;
        }
        if dir.kind == Kind::First {
            page.compression = compression;
            self.survey.first_page = page;
        }
        if let Some(c) = compression
            && !self.survey.compressions.contains(&c)
            && self.survey.compressions.len() < MAX_COMPRESSIONS
        {
            self.survey.compressions.push(c);
        }
        if compression.is_some_and(|c| JPEG_COMPRESSIONS.contains(&c))
            && let (Some(at), Some(len)) = (strip, strip_len)
        {
            self.jpeg(dir.frame, at, len);
        }
        if let (Some(at), Some(len)) = (jpeg, jpeg_len) {
            self.jpeg(dir.frame, at, len);
        }
        if let Some(e) = sub_ifds {
            self.sub_directories(dir, e);
        }
        if let Some(at) = exif.and_then(|e| e.number(order)) {
            self.wait_for(dir.frame, at, Kind::Exif, dir.depth + 1);
        }
    }

    /// What the first directory says of the whole file.
    fn about_the_file(&mut self, frame: Frame, e: &Entry) {
        let order = frame.order;
        match e.tag {
            DNG_VERSION => self.survey.dng = true,
            ORIENTATION => {
                self.survey.orientation = e
                    .number(order)
                    .and_then(|n| u8::try_from(n).ok())
                    .and_then(Orientation::from_exif);
            }
            MAKE if e.kind == ASCII => self.survey.make = self.text(frame, e),
            PANASONIC_JPEG
                if self.flavour == Flavour::Panasonic
                    && e.kind == UNDEFINED =>
            {
                if let Some(at) = e.offset(order) {
                    self.jpeg(frame, at, e.count);
                }
            }
            _ => {}
        }
    }

    /// An ASCII value, up to [`MAX_MAKE`] bytes of it, without the zeros
    /// after it.
    fn text(&mut self, frame: Frame, e: &Entry) -> Vec<u8> {
        let len = e.count.min(MAX_MAKE) as usize;
        let mut text = match e.offset(frame.order) {
            None => e.field[..len.min(4)].to_vec(),
            Some(at) => {
                let mut text = vec![0; len];
                match self.within.read(frame.base + u64::from(at), &mut text)
                {
                    Some(()) => text,
                    None => Vec::new(),
                }
            }
        };
        while text.last() == Some(&0) {
            text.pop();
        }
        text
    }

    fn sub_directories(&mut self, dir: &Directory, e: &Entry) {
        let order = dir.frame.order;
        if !matches!(e.kind, LONG | IFD) {
            return;
        }
        let offsets = match (e.number(order), e.offset(order)) {
            (Some(one), _) => vec![one],
            (None, Some(at)) => {
                let mut list =
                    vec![0; e.count.min(MAX_SUB_DIRECTORIES) as usize * 4];
                if self
                    .within
                    .read(dir.frame.base + u64::from(at), &mut list)
                    .is_none()
                {
                    return;
                }
                list.as_chunks::<4>()
                    .0
                    .iter()
                    .map(|&n| order.u32(n))
                    .collect()
            }
            (None, None) => return,
        };
        for offset in offsets {
            self.wait_for(dir.frame, offset, Kind::Picture, dir.depth + 1);
        }
    }

    fn exif(&mut self, dir: &Directory, entries: &[Entry]) {
        let order = dir.frame.order;
        let note = entries.iter().find(|e| e.tag == MAKER_NOTE);
        if let Some(e) = note
            && let Some(at) = e.offset(order)
        {
            self.maker_note(dir, dir.frame.base + u64::from(at), e.count);
        }
    }

    /// The maker's note of `len` bytes at `at`, when it is one whose
    /// preview few finds: an Olympus or OM System camera's, whose offsets
    /// count from the note's start.
    fn maker_note(&mut self, dir: &Directory, at: u64, len: u32) {
        if !self.within.holds(at, u64::from(len)) {
            return;
        }
        let Some(head) = self.within.array::<16>(at) else {
            return;
        };
        let (order_at, first) = if head.starts_with(b"OLYMPUS\0") {
            (8, 12)
        } else if head.starts_with(b"OM SYSTEM\0") {
            (12, 16)
        } else {
            return;
        };
        let order = match &head[order_at..order_at + 2] {
            b"II" => Order::Little,
            b"MM" => Order::Big,
            _ => dir.frame.order,
        };
        let frame = Frame { order, base: at };
        self.wait_for(frame, first, Kind::Olympus, dir.depth + 1);
    }

    fn olympus(&mut self, dir: &Directory, entries: &[Entry]) {
        let order = dir.frame.order;
        let settings = entries.iter().find(|e| e.tag == OLYMPUS_SETTINGS);
        // A directory's offset, or a block of bytes that is one.
        if let Some(at) =
            settings.and_then(|e| e.number(order).or_else(|| e.offset(order)))
        {
            self.wait_for(
                dir.frame,
                at,
                Kind::OlympusSettings,
                dir.depth + 1,
            );
        }
    }

    fn olympus_settings(&mut self, dir: &Directory, entries: &[Entry]) {
        let order = dir.frame.order;
        let (mut valid, mut start, mut len) = (true, None, None);
        for e in entries {
            match e.tag {
                OLYMPUS_PREVIEW_VALID => valid = e.number(order) != Some(0),
                OLYMPUS_PREVIEW_START => start = e.number(order),
                OLYMPUS_PREVIEW_LENGTH => len = e.number(order),
                _ => {}
            }
        }
        if valid && let (Some(at), Some(len)) = (start, len) {
            self.jpeg(dir.frame, at, len);
        }
    }
}
