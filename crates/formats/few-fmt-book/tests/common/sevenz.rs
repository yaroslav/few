//! A small 7z writer for tests: files in blocks (one solid block, a block
//! each, or blocks of so many), stored by the copy method or packed by a
//! function the test gives, behind a plain header or one encoded (stored by
//! the copy method); and ways to lie in the headers.

use flate2::Crc;

/// The 7z format's property ids this writer uses.
const END: u8 = 0x00;
const HEADER: u8 = 0x01;
const MAIN_STREAMS: u8 = 0x04;
const FILES: u8 = 0x05;
const PACK_INFO: u8 = 0x06;
const UNPACK_INFO: u8 = 0x07;
const SUB_STREAMS: u8 = 0x08;
const SIZE: u8 = 0x09;
const CRC: u8 = 0x0A;
const FOLDER: u8 = 0x0B;
const UNPACK_SIZES: u8 = 0x0C;
const UNPACK_STREAMS: u8 = 0x0D;
const NAMES: u8 = 0x11;
const ENCODED_HEADER: u8 = 0x17;

/// The copy method's id.
pub const COPY: &[u8] = &[0x00];

/// How a block's bytes are packed: the method's id and properties, and what
/// packs them.
#[derive(Clone)]
struct Coding {
    id: Vec<u8>,
    props: Vec<u8>,
    pack: fn(&[u8]) -> Vec<u8>,
}

/// A 7z file to write.
#[derive(Clone)]
pub struct SevenZ {
    files: Vec<(String, Vec<u8>)>,
    /// How many files a block holds: all of them when none.
    per_block: Option<usize>,
    encoded: bool,
    coding: Coding,
    /// What the first block says it unpacks to, in place of its files' sizes
    /// added: its last file takes what the others leave.
    claimed: Option<u64>,
}

impl Default for SevenZ {
    fn default() -> SevenZ {
        SevenZ::new()
    }
}

impl SevenZ {
    /// No files, one solid block, a plain header, the copy method.
    pub fn new() -> SevenZ {
        SevenZ {
            files: Vec::new(),
            per_block: None,
            encoded: false,
            coding: Coding {
                id: COPY.to_vec(),
                props: Vec::new(),
                pack: <[u8]>::to_vec,
            },
            claimed: None,
        }
    }

    /// This archive with `bytes` stored under `name` after its files.
    pub fn with(mut self, name: &str, bytes: &[u8]) -> SevenZ {
        self.files.push((name.to_owned(), bytes.to_vec()));
        self
    }

    /// This archive with a block of its own for each file.
    pub fn block_a_file(self) -> SevenZ {
        self.blocks_of(1)
    }

    /// This archive with its files in solid blocks of `n` each (the last may
    /// hold fewer).
    pub fn blocks_of(self, n: usize) -> SevenZ {
        SevenZ {
            per_block: Some(n),
            ..self
        }
    }

    /// This archive with its header encoded (stored by the copy method).
    pub fn encoded(self) -> SevenZ {
        SevenZ {
            encoded: true,
            ..self
        }
    }

    /// This archive, its blocks naming method `id` with `props`, their bytes
    /// still stored as they are.
    pub fn coded(self, id: &[u8], props: &[u8]) -> SevenZ {
        self.packed(id, props, <[u8]>::to_vec)
    }

    /// This archive, its blocks packed by `pack` and naming method `id` with
    /// `props`.
    pub fn packed(
        self,
        id: &[u8],
        props: &[u8],
        pack: fn(&[u8]) -> Vec<u8>,
    ) -> SevenZ {
        SevenZ {
            coding: Coding {
                id: id.to_vec(),
                props: props.to_vec(),
                pack,
            },
            ..self
        }
    }

    /// This archive, its first block saying it unpacks to `size` bytes.
    pub fn claiming(self, size: u64) -> SevenZ {
        SevenZ {
            claimed: Some(size),
            ..self
        }
    }

    /// Its files, block by block.
    fn blocks(&self) -> Vec<&[(String, Vec<u8>)]> {
        let n = self.per_block.unwrap_or(self.files.len()).max(1);
        self.files.chunks(n).collect()
    }

    /// The archive's bytes.
    pub fn build(&self) -> Vec<u8> {
        let blocks = self.blocks();
        let packed: Vec<Vec<u8>> = blocks
            .iter()
            .map(|files| {
                let data: Vec<u8> =
                    files.iter().flat_map(|(_, b)| b.clone()).collect();
                (self.coding.pack)(&data)
            })
            .collect();
        let stored: Vec<u8> = packed.concat();
        let header = self.header(&blocks, &packed);
        if !self.encoded {
            return file(&[&stored], &header);
        }
        // The header stored after the files' bytes, described by an encoded
        // header.
        let copy = Folder {
            id: COPY.to_vec(),
            props: Vec::new(),
            unpacks: header.len() as u64,
            crc: Some(crc32(&header)),
        };
        let mut next = vec![ENCODED_HEADER];
        streams_of(
            &mut next,
            stored.len() as u64,
            &[header.len() as u64],
            &[copy],
        );
        next.push(END);
        file(&[&stored, &header], &next)
    }

    /// The plain header of these files in `blocks`, packed into `packed`.
    fn header(
        &self,
        blocks: &[&[(String, Vec<u8>)]],
        packed: &[Vec<u8>],
    ) -> Vec<u8> {
        let mut h = vec![HEADER, MAIN_STREAMS];
        let folders: Vec<Folder> = blocks
            .iter()
            .enumerate()
            .map(|(b, files)| {
                let size: u64 =
                    files.iter().map(|(_, f)| f.len() as u64).sum();
                let claimed = if b == 0 { self.claimed } else { None };
                Folder {
                    id: self.coding.id.clone(),
                    props: self.coding.props.clone(),
                    unpacks: claimed.unwrap_or(size),
                    // A block of one file keeps the file's CRC as its own.
                    crc: (files.len() == 1).then(|| crc32(&files[0].1)),
                }
            })
            .collect();
        let sizes: Vec<u64> = packed.iter().map(|p| p.len() as u64).collect();
        streams_of(&mut h, 0, &sizes, &folders);
        // The streams description ends after its substreams: how many files
        // each block holds, their sizes but the last's, and the CRCs the
        // blocks don't keep.
        h.pop();
        h.push(SUB_STREAMS);
        h.push(UNPACK_STREAMS);
        for files in blocks {
            number(&mut h, files.len() as u64);
        }
        if blocks.iter().any(|files| files.len() > 1) {
            h.push(SIZE);
            for files in blocks {
                for (_, bytes) in &files[..files.len() - 1] {
                    number(&mut h, bytes.len() as u64);
                }
            }
        }
        let unknown: Vec<u32> = blocks
            .iter()
            .filter(|files| files.len() > 1)
            .flat_map(|files| files.iter().map(|(_, bytes)| crc32(bytes)))
            .collect();
        if !unknown.is_empty() {
            h.push(CRC);
            h.push(1);
            for crc in unknown {
                h.extend(crc.to_le_bytes());
            }
        }
        h.push(END);
        h.push(END);
        h.push(FILES);
        number(&mut h, self.files.len() as u64);
        let mut names = vec![0];
        for (name, _) in &self.files {
            for unit in name.encode_utf16().chain([0]) {
                names.extend(unit.to_le_bytes());
            }
        }
        h.push(NAMES);
        number(&mut h, names.len() as u64);
        h.extend(names);
        h.push(END);
        h.push(END);
        h
    }
}

/// A folder of one coder: its method, properties, what it unpacks to, and its
/// CRC.
struct Folder {
    id: Vec<u8>,
    props: Vec<u8>,
    unpacks: u64,
    crc: Option<u32>,
}

/// A 7z file whose encoded header is `packed`, coded by `id` with `props`,
/// and says it unpacks to `claimed` bytes.
pub fn with_encoded_header(
    packed: &[u8],
    id: &[u8],
    props: &[u8],
    claimed: u64,
) -> Vec<u8> {
    let folder = Folder {
        id: id.to_vec(),
        props: props.to_vec(),
        unpacks: claimed,
        crc: None,
    };
    let mut next = vec![ENCODED_HEADER];
    streams_of(&mut next, 0, &[packed.len() as u64], &[folder]);
    next.push(END);
    file(&[packed], &next)
}

/// A 7z file of nothing but `header`, as its next header.
pub fn with_header(header: &[u8]) -> Vec<u8> {
    file(&[], header)
}

/// A header saying it lists `files` files, padded to as many bytes with a
/// property no reader knows (a 7z reader bounds what a header declares by its
/// length).
pub fn listing(files: u64) -> Vec<u8> {
    let mut h = vec![HEADER, FILES];
    number(&mut h, files);
    h.push(0x19);
    number(&mut h, files);
    h.resize(h.len() + files as usize, 0);
    h.push(END);
    h.push(END);
    h
}

/// `file`, a 7z file whose bytes were harmed, with the CRCs of its next
/// header and of its start header made right again where it still has them,
/// so the harm reaches what reads the headers.
pub fn with_crcs_made_right(mut file: Vec<u8>) -> Vec<u8> {
    let Some(start) = file.get(12..32) else {
        return file;
    };
    let at =
        u64::from_le_bytes(start[..8].try_into().unwrap()).saturating_add(32);
    let size = u64::from_le_bytes(start[8..16].try_into().unwrap());
    let end = at.saturating_add(size);
    if end <= file.len() as u64 {
        let crc = crc32(&file[at as usize..end as usize]);
        file[28..32].copy_from_slice(&crc.to_le_bytes());
    }
    let crc = crc32(&file[12..32]);
    file[8..12].copy_from_slice(&crc.to_le_bytes());
    file
}

/// A streams description (with its end): packed streams from `pack_pos`, of
/// `pack_sizes`; `folders`, each one coder.
fn streams_of(
    out: &mut Vec<u8>,
    pack_pos: u64,
    pack_sizes: &[u64],
    folders: &[Folder],
) {
    out.push(PACK_INFO);
    number(out, pack_pos);
    number(out, pack_sizes.len() as u64);
    out.push(SIZE);
    for size in pack_sizes {
        number(out, *size);
    }
    out.push(END);
    out.push(UNPACK_INFO);
    out.push(FOLDER);
    number(out, folders.len() as u64);
    out.push(0);
    for folder in folders {
        number(out, 1);
        let flags = folder.id.len() as u8
            | if folder.props.is_empty() { 0 } else { 0x20 };
        out.push(flags);
        out.extend(&folder.id);
        if !folder.props.is_empty() {
            number(out, folder.props.len() as u64);
            out.extend(&folder.props);
        }
    }
    out.push(UNPACK_SIZES);
    for folder in folders {
        number(out, folder.unpacks);
    }
    if folders.iter().any(|f| f.crc.is_some()) {
        out.push(CRC);
        if folders.iter().all(|f| f.crc.is_some()) {
            out.push(1);
        } else {
            out.push(0);
            let mut bits = vec![0u8; folders.len().div_ceil(8)];
            for (i, folder) in folders.iter().enumerate() {
                if folder.crc.is_some() {
                    bits[i / 8] |= 0x80 >> (i % 8);
                }
            }
            out.extend(bits);
        }
        for crc in folders.iter().filter_map(|f| f.crc) {
            out.extend(crc.to_le_bytes());
        }
    }
    out.push(END);
    out.push(END);
}

/// A 7z file: its start, `stored` one after another, then the next header
/// `next`.
fn file(stored: &[&[u8]], next: &[u8]) -> Vec<u8> {
    let stored_len: usize = stored.iter().map(|s| s.len()).sum();
    let mut start = Vec::new();
    start.extend((stored_len as u64).to_le_bytes());
    start.extend((next.len() as u64).to_le_bytes());
    start.extend(crc32(next).to_le_bytes());
    let mut out = b"7z\xBC\xAF\x27\x1C\x00\x04".to_vec();
    out.extend(crc32(&start).to_le_bytes());
    out.extend(start);
    for bytes in stored {
        out.extend_from_slice(bytes);
    }
    out.extend_from_slice(next);
    out
}

/// A 7z number: its first byte's leading ones say how many bytes follow,
/// little-endian, the first byte's other bits the highest.
fn number(out: &mut Vec<u8>, value: u64) {
    for extra in 0..8u32 {
        if value < 1 << (7 * (extra + 1)) {
            let high = (value >> (8 * extra)) as u8;
            let ones = !(0xFFu8 >> extra);
            out.push(ones | high);
            out.extend(&value.to_le_bytes()[..extra as usize]);
            return;
        }
    }
    out.push(0xFF);
    out.extend(value.to_le_bytes());
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = Crc::new();
    crc.update(bytes);
    crc.sum()
}
