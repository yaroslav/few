//! How bytes are compressed, told by the first of them.

/// How a file's bytes are compressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Compression {
    /// gzip (`.gz`): deflate members one after another.
    Gzip,
    /// bzip2 (`.bz2`).
    Bzip2,
    /// xz (`.xz`): LZMA2 in xz streams.
    Xz,
    /// lzma (`.lzma`): one LZMA stream behind a 13-byte header.
    Lzma,
    /// zstd (`.zst`): frames, skippable frames among them.
    Zstd,
    /// lz4 (`.lz4`): frames, legacy and skippable frames among them.
    Lz4,
}

/// What the first bytes say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sniff {
    /// They start bytes compressed so.
    Is(Compression),
    /// They start nothing compressed that few reads.
    Not,
    /// They may yet start something compressed: more bytes tell.
    NeedMore,
}

/// The most bytes a sniff looks at: skippable frames before a zstd or lz4
/// frame are followed only within them.
pub const MOST_SNIFFED: usize = 64 * 1024;

/// Skippable frames followed before the frame they lead to, at most.
const MOST_SKIPPED: usize = 4;

/// One byte of a signature.
#[derive(Clone, Copy)]
enum Byte {
    /// This value.
    Is(u8),
    /// A value in this range.
    In(u8, u8),
}

use Byte::{In, Is};

const GZIP: [Byte; 3] = [Is(0x1F), Is(0x8B), Is(0x08)];
/// `BZh`, the block size, then the first block's magic.
const BZIP2: [Byte; 10] = [
    Is(b'B'),
    Is(b'Z'),
    Is(b'h'),
    In(b'1', b'9'),
    Is(0x31),
    Is(0x41),
    Is(0x59),
    Is(0x26),
    Is(0x53),
    Is(0x59),
];
/// `BZh`, the block size, then the end of a stream without blocks.
const BZIP2_EMPTY: [Byte; 10] = [
    Is(b'B'),
    Is(b'Z'),
    Is(b'h'),
    In(b'1', b'9'),
    Is(0x17),
    Is(0x72),
    Is(0x45),
    Is(0x38),
    Is(0x50),
    Is(0x90),
];
const XZ: [Byte; 6] =
    [Is(0xFD), Is(0x37), Is(0x7A), Is(0x58), Is(0x5A), Is(0x00)];
const ZSTD: [Byte; 4] = [Is(0x28), Is(0xB5), Is(0x2F), Is(0xFD)];
const LZ4: [Byte; 4] = [Is(0x04), Is(0x22), Is(0x4D), Is(0x18)];
const LZ4_LEGACY: [Byte; 4] = [Is(0x02), Is(0x21), Is(0x4C), Is(0x18)];
/// A skippable frame's magic, shared by zstd and lz4; its length follows.
const SKIPPABLE: [Byte; 4] = [In(0x50, 0x5F), Is(0x2A), Is(0x4D), Is(0x18)];

/// The bytes of an lzma header: the properties every encoder writes by
/// default (lc 3, lp 0, pb 2), a dictionary size, then the size unpacked.
const LZMA_HEADER: usize = 13;
const LZMA_PROPERTIES: u8 = 0x5D;

/// How far bytes go along a signature.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fit {
    /// All of it.
    Whole,
    /// They end on the way.
    Part,
    /// They leave it.
    No,
}

impl Fit {
    /// The better of two.
    fn or(self, other: Fit) -> Fit {
        match (self, other) {
            (Fit::Whole, _) | (_, Fit::Whole) => Fit::Whole,
            (Fit::Part, _) | (_, Fit::Part) => Fit::Part,
            (Fit::No, Fit::No) => Fit::No,
        }
    }

    /// `Part` only while the bytes still needed end within the sniffed bytes.
    fn within(self, needed_up_to: usize) -> Fit {
        if self == Fit::Part && needed_up_to > MOST_SNIFFED {
            Fit::No
        } else {
            self
        }
    }
}

fn fits(head: &[u8], signature: &[Byte]) -> Fit {
    let along = head.iter().zip(signature).all(|(&byte, sign)| match *sign {
        Is(value) => byte == value,
        In(low, high) => (low..=high).contains(&byte),
    });
    if !along {
        Fit::No
    } else if head.len() >= signature.len() {
        Fit::Whole
    } else {
        Fit::Part
    }
}

/// Skippable frames, at most four, then one of `signatures`, all within the
/// sniffed bytes.
fn framed(head: &[u8], signatures: &[&[Byte]]) -> Fit {
    let mut at = 0;
    for skipped in 0..=MOST_SKIPPED {
        let rest = &head[at..];
        let fit = signatures
            .iter()
            .fold(Fit::No, |fit, signature| fit.or(fits(rest, signature)));
        if fit != Fit::No {
            return fit.within(at + 4);
        }
        if skipped == MOST_SKIPPED {
            break;
        }
        match fits(rest, &SKIPPABLE) {
            Fit::No => return Fit::No,
            Fit::Part => return Fit::Part.within(at + 8),
            Fit::Whole => {
                let Some(length) = rest.get(4..8) else {
                    return Fit::Part.within(at + 8);
                };
                let length = u32::from_le_bytes([
                    length[0], length[1], length[2], length[3],
                ]);
                at = match usize::try_from(length)
                    .ok()
                    .and_then(|n| (at + 8).checked_add(n))
                {
                    Some(end) if end <= MOST_SNIFFED => end,
                    _ => return Fit::No,
                };
                if head.len() < at {
                    return Fit::Part.within(at + 4);
                }
            }
        }
    }
    Fit::No
}

/// Dictionary sizes an lzma header may give: 2^n or 2^n + 2^(n−1), from 4 KiB
/// to 1.5 GiB.
fn dictionaries() -> impl Iterator<Item = u32> {
    (12..=30).flat_map(|n: u32| [1 << n, (1 << n) + (1 << (n - 1))])
}

/// An lzma header: it has no magic, so its fields are checked as far as they
/// go.
fn lzma(head: &[u8]) -> Fit {
    let Some(&properties) = head.first() else {
        return Fit::Part;
    };
    if properties != LZMA_PROPERTIES {
        return Fit::No;
    }
    let dictionary = &head[1..head.len().min(5)];
    if !dictionaries().any(|size| size.to_le_bytes().starts_with(dictionary))
    {
        return Fit::No;
    }
    // The size unpacked: unknown (all FF, as `xz --format=lzma` writes it),
    // or one below 2^48, whose two highest bytes are zero.
    let size = head.get(5..head.len().min(LZMA_HEADER)).unwrap_or_default();
    let unknown = size.iter().all(|&byte| byte == 0xFF);
    let below = size.iter().skip(6).all(|&byte| byte == 0);
    if !unknown && !below {
        Fit::No
    } else if head.len() >= LZMA_HEADER {
        Fit::Whole
    } else {
        Fit::Part
    }
}

/// The most bytes [`starts_another`] looks at.
pub(crate) const NEXT_LOOKED_AT: usize = XZ.len();

/// Whether `next`, the bytes after a member or frame of `kind` (as many as
/// there are, up to [`NEXT_LOOKED_AT`]), start another one: its magic, whole
/// (or a skippable frame's). lzma has one stream only.
pub(crate) fn starts_another(kind: Compression, next: &[u8]) -> bool {
    let whole = |signature: &[Byte]| fits(next, signature) == Fit::Whole;
    match kind {
        Compression::Gzip => whole(&GZIP),
        // `BZh` and the block size.
        Compression::Bzip2 => whole(&BZIP2[..4]),
        Compression::Xz => whole(&XZ),
        Compression::Lzma => false,
        Compression::Zstd => whole(&ZSTD) || whole(&SKIPPABLE),
        Compression::Lz4 => {
            whole(&LZ4) || whole(&LZ4_LEGACY) || whole(&SKIPPABLE)
        }
    }
}

impl Compression {
    /// What the first bytes say: `head` is the start of the bytes; `whole`:
    /// no more bytes follow it (a file's head read in full, or a stream that
    /// ended), so [`Sniff::NeedMore`] can't be the answer.
    #[must_use]
    pub fn sniff(head: &[u8], whole: bool) -> Sniff {
        let fits = [
            (Compression::Gzip, fits(head, &GZIP)),
            (
                Compression::Bzip2,
                fits(head, &BZIP2).or(fits(head, &BZIP2_EMPTY)),
            ),
            (Compression::Xz, fits(head, &XZ)),
            (Compression::Lzma, lzma(head)),
            (Compression::Zstd, framed(head, &[&ZSTD])),
            (Compression::Lz4, framed(head, &[&LZ4, &LZ4_LEGACY])),
        ];
        if let Some(&(kind, _)) =
            fits.iter().find(|(_, fit)| *fit == Fit::Whole)
        {
            Sniff::Is(kind)
        } else if !whole && fits.iter().any(|(_, fit)| *fit == Fit::Part) {
            Sniff::NeedMore
        } else {
            Sniff::Not
        }
    }

    /// How `head`, all of the bytes, is compressed: [`Compression::sniff`]
    /// with `whole`, as an `Option`.
    #[must_use]
    pub fn of(head: &[u8]) -> Option<Compression> {
        match Compression::sniff(head, true) {
            Sniff::Is(kind) => Some(kind),
            Sniff::Not | Sniff::NeedMore => None,
        }
    }

    /// Its name, as few says it: "gzip", "bzip2", "xz", "lzma", "zstd" or
    /// "lz4".
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Compression::Gzip => "gzip",
            Compression::Bzip2 => "bzip2",
            Compression::Xz => "xz",
            Compression::Lzma => "lzma",
            Compression::Zstd => "zstd",
            Compression::Lz4 => "lz4",
        }
    }
}
