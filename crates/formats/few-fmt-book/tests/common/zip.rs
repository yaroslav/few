//! A small zip writer for tests: stored and deflated entries written as zip
//! tools write them, in the ZIP64 layout when asked, and ways to lie in the
//! headers.

use std::io::Write;

use flate2::Compression;
use flate2::Crc;
use flate2::write::DeflateEncoder;

/// An entry to write.
#[derive(Clone)]
pub struct Item {
    name: Vec<u8>,
    /// Its bytes as the file holds them: deflated, for a deflated entry.
    data: Vec<u8>,
    method: u16,
    flags: u16,
    crc: u32,
    /// The size its headers say it unpacks to.
    size: u64,
}

impl Item {
    /// `data` stored as it is under `name`.
    pub fn stored(name: &str, data: &[u8]) -> Item {
        Item {
            name: name.as_bytes().to_vec(),
            data: data.to_vec(),
            method: 0,
            flags: 0,
            crc: crc(data),
            size: data.len() as u64,
        }
    }

    /// `data` deflated under `name`.
    pub fn deflated(name: &str, data: &[u8]) -> Item {
        let mut packer =
            DeflateEncoder::new(Vec::new(), Compression::default());
        packer.write_all(data).unwrap();
        Item {
            method: 8,
            data: packer.finish().unwrap(),
            ..Item::stored(name, data)
        }
    }

    /// This entry under a name of any bytes.
    pub fn named(self, name: &[u8]) -> Item {
        Item {
            name: name.to_vec(),
            ..self
        }
    }

    /// This entry, its headers saying it unpacks to `size` bytes.
    pub fn claiming(self, size: u64) -> Item {
        Item { size, ..self }
    }

    /// This entry, its headers giving `crc` as its CRC-32.
    pub fn with_crc(self, crc: u32) -> Item {
        Item { crc, ..self }
    }

    /// This entry, its headers' flags `flags` (bit 0: encrypted).
    pub fn with_flags(self, flags: u16) -> Item {
        Item { flags, ..self }
    }

    /// This entry, its headers naming method `method`.
    pub fn with_method(self, method: u16) -> Item {
        Item { method, ..self }
    }
}

/// An archive to write.
#[derive(Clone, Default)]
pub struct Zip {
    items: Vec<Item>,
    /// More records of the central directory: a name, and the entry whose
    /// data it names.
    aliases: Vec<(String, usize)>,
    zip64: bool,
    /// The entries its end says it has, when it lies.
    claimed: Option<u64>,
    /// Where its ZIP64 locator says the ZIP64 end record is, when it lies.
    record_at: Option<u64>,
    /// How many bytes the last entry's compressed size claims past what it
    /// holds.
    past_the_end: Option<u64>,
    /// Whether its end's comment hides another end record.
    hidden_end: bool,
}

impl Zip {
    pub fn new() -> Zip {
        Zip::default()
    }

    /// With `item` after the entries before.
    pub fn with(mut self, item: Item) -> Zip {
        self.items.push(item);
        self
    }

    /// With a record of the central directory named `name` for the data of
    /// entry `of` (counted from 0): two names for one entry's bytes.
    pub fn alias(mut self, name: &str, of: usize) -> Zip {
        self.aliases.push((name.to_owned(), of));
        self
    }

    /// Written as ZIP64: every size and offset in a ZIP64 field, and a ZIP64
    /// end.
    pub fn zip64(self) -> Zip {
        Zip {
            zip64: true,
            ..self
        }
    }

    /// Its end saying it has `entries` entries (ZIP64's end when written as
    /// ZIP64).
    pub fn claiming_entries(self, entries: u64) -> Zip {
        Zip {
            claimed: Some(entries),
            ..self
        }
    }

    /// Its ZIP64 locator saying the ZIP64 end record is at byte `at`.
    pub fn record_at(self, at: u64) -> Zip {
        Zip {
            record_at: Some(at),
            ..self
        }
    }

    /// Its last entry's compressed size claiming `more` bytes than the entry
    /// holds.
    pub fn running_past_the_end(self, more: u64) -> Zip {
        Zip {
            past_the_end: Some(more),
            ..self
        }
    }

    /// Its end's comment holding another end record, naming the same
    /// directory with one entry fewer, and a byte after it, so that only the
    /// outer record's comment ends with the file.
    pub fn hiding_an_end(self) -> Zip {
        Zip {
            hidden_end: true,
            ..self
        }
    }

    /// The archive's bytes.
    pub fn build(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let mut offsets = Vec::new();
        let last = self.items.len().saturating_sub(1);
        let compressed = |n: usize, item: &Item| {
            let more = if n == last {
                self.past_the_end.unwrap_or(0)
            } else {
                0
            };
            item.data.len() as u64 + more
        };
        for (n, item) in self.items.iter().enumerate() {
            offsets.push(out.len() as u64);
            out.extend_from_slice(b"PK\x03\x04");
            put16(&mut out, if self.zip64 { 45 } else { 20 });
            put16(&mut out, item.flags);
            put16(&mut out, item.method);
            put16(&mut out, 0);
            put16(&mut out, 0x21);
            put32(&mut out, item.crc);
            let mut extra = Vec::new();
            if self.zip64 {
                put32(&mut out, u32::MAX);
                put32(&mut out, u32::MAX);
                put16(&mut extra, 1);
                put16(&mut extra, 16);
                put64(&mut extra, item.size);
                put64(&mut extra, compressed(n, item));
            } else {
                put32(&mut out, compressed(n, item) as u32);
                put32(&mut out, item.size as u32);
            }
            put16(&mut out, item.name.len() as u16);
            put16(&mut out, extra.len() as u16);
            out.extend_from_slice(&item.name);
            out.extend_from_slice(&extra);
            out.extend_from_slice(&item.data);
        }
        let start = out.len() as u64;
        let records = self
            .items
            .iter()
            .enumerate()
            .map(|(n, item)| (n, item.name.clone()));
        let aliases = self
            .aliases
            .iter()
            .map(|(name, of)| (*of, name.as_bytes().to_vec()));
        let mut count = 0u64;
        for (n, name) in records.chain(aliases) {
            let item = &self.items[n];
            count += 1;
            out.extend_from_slice(b"PK\x01\x02");
            put16(&mut out, if self.zip64 { 45 } else { 20 });
            put16(&mut out, if self.zip64 { 45 } else { 20 });
            put16(&mut out, item.flags);
            put16(&mut out, item.method);
            put16(&mut out, 0);
            put16(&mut out, 0x21);
            put32(&mut out, item.crc);
            let mut extra = Vec::new();
            if self.zip64 {
                put32(&mut out, u32::MAX);
                put32(&mut out, u32::MAX);
                put16(&mut extra, 1);
                put16(&mut extra, 24);
                put64(&mut extra, item.size);
                put64(&mut extra, compressed(n, item));
                put64(&mut extra, offsets[n]);
            } else {
                put32(&mut out, compressed(n, item) as u32);
                put32(&mut out, item.size as u32);
            }
            put16(&mut out, name.len() as u16);
            put16(&mut out, extra.len() as u16);
            put16(&mut out, 0);
            put16(&mut out, 0);
            put16(&mut out, 0);
            put32(&mut out, 0);
            put32(
                &mut out,
                if self.zip64 {
                    u32::MAX
                } else {
                    offsets[n] as u32
                },
            );
            out.extend_from_slice(&name);
            out.extend_from_slice(&extra);
        }
        let size = out.len() as u64 - start;
        let entries = self.claimed.unwrap_or(count);
        if self.zip64 {
            let record = out.len() as u64;
            out.extend_from_slice(b"PK\x06\x06");
            put64(&mut out, 44);
            put16(&mut out, 45);
            put16(&mut out, 45);
            put32(&mut out, 0);
            put32(&mut out, 0);
            put64(&mut out, entries);
            put64(&mut out, entries);
            put64(&mut out, size);
            put64(&mut out, start);
            out.extend_from_slice(b"PK\x06\x07");
            put32(&mut out, 0);
            put64(&mut out, self.record_at.unwrap_or(record));
            put32(&mut out, 1);
        }
        out.extend_from_slice(b"PK\x05\x06");
        put16(&mut out, 0);
        put16(&mut out, 0);
        let (entries, size, start) = if self.zip64 {
            (u16::MAX, u32::MAX, u32::MAX)
        } else {
            (entries as u16, size as u32, start as u32)
        };
        put16(&mut out, entries);
        put16(&mut out, entries);
        put32(&mut out, size);
        put32(&mut out, start);
        if self.hidden_end {
            put16(&mut out, 23);
            out.extend_from_slice(b"PK\x05\x06");
            put16(&mut out, 0);
            put16(&mut out, 0);
            put16(&mut out, entries - 1);
            put16(&mut out, entries - 1);
            put32(&mut out, size);
            put32(&mut out, start);
            put16(&mut out, 0);
            out.push(0);
        } else {
            put16(&mut out, 0);
        }
        out
    }
}

/// The CRC-32 of `data`.
pub fn crc(data: &[u8]) -> u32 {
    let mut crc = Crc::new();
    crc.update(data);
    crc.sum()
}

fn put16(out: &mut Vec<u8>, n: u16) {
    out.extend_from_slice(&n.to_le_bytes());
}

fn put32(out: &mut Vec<u8>, n: u32) {
    out.extend_from_slice(&n.to_le_bytes());
}

fn put64(out: &mut Vec<u8>, n: u64) {
    out.extend_from_slice(&n.to_le_bytes());
}
