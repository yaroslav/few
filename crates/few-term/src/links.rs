//! Links in a frame: which cells lead where. The output stage writes them
//! as OSC 8 hyperlinks, so the terminal opens them on its own click.

use std::num::{NonZeroU32, NonZeroU64};

use ratatui_core::layout::Rect;

use crate::frame::move_rows;

/// Ends the open hyperlink: OSC 8 with no target.
pub const LINK_CLOSE: &[u8] = b"\x1b]8;;\x1b\\";

/// A link added to a frame's [`Links`], to [`put`](Links::put) on its
/// cells. It names the link in that table only, until the table is
/// cleared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkRef(NonZeroU32);

/// What a linked cell tells the terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link<'a> {
    /// The terminal's name for the link: cells with the same id and URI
    /// are one link to it, however far apart they are.
    pub id: NonZeroU64,
    /// Where the link leads, bytes 0x21–0x7E only.
    pub uri: &'a str,
}

/// The links of a frame's cells: a table of targets, and per cell the one
/// it links to, if any.
///
/// [`Frame::new`](crate::Frame::new) makes it the frame's size. The cell
/// grid is allocated at the first [`put`](Self::put) and kept, so a table
/// that is [`clear`](Self::clear)ed and filled again allocates nothing once
/// it has grown.
///
/// Two tables are equal when they are the same size and each cell holds
/// the same link (id and URI) in both, whatever order the links were added
/// in and whatever targets no cell holds.
#[derive(Clone, Debug, Default)]
pub struct Links {
    width: u16,
    height: u16,
    /// Per cell, row after row: 0 for none, else 1 + the index of its
    /// target. Empty until the first link is put.
    cells: Vec<u32>,
    /// How many cells hold a link.
    linked: usize,
    targets: Vec<Target>,
    /// The targets' URIs, one after another.
    uris: String,
}

/// A link's id and where its URI lies in [`Links::uris`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Target {
    id: NonZeroU64,
    start: usize,
    end: usize,
}

impl Links {
    /// No links, over `width` × `height` cells.
    pub(crate) fn new(width: u16, height: u16) -> Self {
        Self {
            width,
            height,
            ..Self::default()
        }
    }

    /// Adds a link to the URI made of `uri`'s parts joined, each byte
    /// outside 0x21–0x7E written `%XX` (uppercase hex), so no URI can break
    /// the terminal's reading of the sequence that carries it. A `%` stays
    /// as it is.
    ///
    /// Its id comes from `place` (where the caller found the link) and the
    /// URI: the same pair always gives the same id, another place or URI
    /// another one. A link with no URI links nothing.
    ///
    /// # Panics
    ///
    /// When the table already holds `u32::MAX` links.
    pub fn add(&mut self, place: u64, uri: &[&str]) -> LinkRef {
        let start = self.uris.len();
        for part in uri {
            self.uris.extend(uri_bytes(part.as_bytes()).map(char::from));
        }
        let end = self.uris.len();
        let id = link_id(place, &self.uris.as_bytes()[start..end]);
        self.targets.push(Target { id, start, end });
        let index = u32::try_from(self.targets.len())
            .expect("fewer than 2^32 links in a frame");
        LinkRef(
            NonZeroU32::new(index)
                .expect("a table holding a link is not empty"),
        )
    }

    /// Links cell `(x, y)` to `link`. A cell outside the frame, or a link
    /// this table does not hold or that has no URI, is ignored.
    ///
    /// The cell a wide glyph covers shows the link of the glyph's own cell,
    /// as it shows its glyph: whatever link is put there is not drawn.
    pub fn put(&mut self, x: u16, y: u16, link: LinkRef) {
        if x >= self.width || y >= self.height {
            return;
        }
        let r = link.0.get();
        match self.targets.get(r as usize - 1) {
            Some(t) if t.start < t.end => {}
            _ => return,
        }
        if self.cells.is_empty() {
            self.cells.resize(
                usize::from(self.width) * usize::from(self.height),
                0,
            );
        }
        let i = self.index(x, y);
        let cell = &mut self.cells[i];
        if *cell == 0 {
            self.linked += 1;
        }
        *cell = r;
    }

    /// Takes the links off the cells of `area` (the part of it inside the
    /// frame), as when something is drawn over them.
    pub fn unlink(&mut self, area: Rect) {
        if self.linked == 0 {
            return;
        }
        let area =
            area.intersection(Rect::new(0, 0, self.width, self.height));
        // An area outside the frame keeps its place, past the cells.
        if area.is_empty() {
            return;
        }
        for y in area.top()..area.bottom() {
            let (from, to) =
                (self.index(area.left(), y), self.index(area.right(), y));
            for cell in &mut self.cells[from..to] {
                if *cell != 0 {
                    *cell = 0;
                    self.linked -= 1;
                }
            }
        }
    }

    /// The link of cell `(x, y)`; `None` when it has none or is outside
    /// the frame.
    #[must_use]
    pub fn at(&self, x: u16, y: u16) -> Option<Link<'_>> {
        if x >= self.width || y >= self.height {
            return None;
        }
        self.link(*self.cells.get(self.index(x, y))?)
    }

    /// Whether no cell holds a link.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.linked == 0
    }

    /// How many links were added since the table was last cleared, whether
    /// any cell holds them or not.
    #[must_use]
    pub fn added(&self) -> usize {
        self.targets.len()
    }

    /// Forgets every link, keeping the memory for the next ones.
    pub fn clear(&mut self) {
        if self.linked > 0 {
            self.cells.fill(0);
            self.linked = 0;
        }
        self.targets.clear();
        self.uris.clear();
    }

    /// Whether the cells are `area`'s, a frame's at the origin.
    pub(crate) fn fits(&self, area: Rect) -> bool {
        (self.width, self.height) == (area.width, area.height)
    }

    /// Row `y`'s cells: 0 for none, else the link [`id`](Self::id) and
    /// [`link`](Self::link) take. Empty while no link was ever put.
    pub(crate) fn row(&self, y: u16) -> &[u32] {
        let w = usize::from(self.width);
        let start = usize::from(y) * w;
        self.cells.get(start..start + w).unwrap_or(&[])
    }

    /// The id of the link a cell of [`row`](Self::row) holds; 0 for none.
    pub(crate) fn id(&self, cell: u32) -> u64 {
        (cell as usize)
            .checked_sub(1)
            .and_then(|i| self.targets.get(i))
            .map_or(0, |t| t.id.get())
    }

    /// The link a cell of [`row`](Self::row) holds.
    pub(crate) fn link(&self, cell: u32) -> Option<Link<'_>> {
        let t = self.targets.get((cell as usize).checked_sub(1)?)?;
        Some(Link {
            id: t.id,
            uri: &self.uris[t.start..t.end],
        })
    }

    /// The id of cell `(x, y)`'s link; 0 for none.
    pub(crate) fn id_at(&self, x: u16, y: u16) -> u64 {
        self.at(x, y).map_or(0, |link| link.id.get())
    }

    /// Makes the link open on the terminal (`open`, by id, 0 for none) the
    /// one a cell of [`row`](Self::row) holds: writes the OSC 8 that opens
    /// it, or `LINK_CLOSE` for none, unless it is open already.
    pub(crate) fn switch_to(
        &self,
        cell: u32,
        open: &mut u64,
        out: &mut Vec<u8>,
    ) {
        let link = self.link(cell);
        let id = link.map_or(0, |link| link.id.get());
        if id == *open {
            return;
        }
        match link {
            Some(link) => write_open(link, out),
            None => out.extend_from_slice(LINK_CLOSE),
        }
        *open = id;
    }

    /// Moves rows `top..bottom` by `rows` as
    /// [`Frame::shift_rows`](crate::Frame::shift_rows) moves its cells; the
    /// rows left vacant hold no links.
    pub(crate) fn shift_rows(&mut self, top: u16, bottom: u16, rows: i16) {
        let bottom = bottom.min(self.height);
        if self.linked == 0 || top >= bottom || rows == 0 {
            return;
        }
        let (from, to) = (self.index(0, top), self.index(0, bottom));
        let vacated = move_rows(
            &mut self.cells[from..to],
            usize::from(self.width),
            rows,
        );
        for cell in vacated {
            if *cell != 0 {
                *cell = 0;
                self.linked -= 1;
            }
        }
    }

    fn index(&self, x: u16, y: u16) -> usize {
        usize::from(y) * usize::from(self.width) + usize::from(x)
    }
}

impl PartialEq for Links {
    fn eq(&self, other: &Self) -> bool {
        if (self.width, self.height, self.linked)
            != (other.width, other.height, other.linked)
        {
            return false;
        }
        // Tables holding a link have their whole grid.
        self.linked == 0
            || self
                .cells
                .iter()
                .zip(&other.cells)
                .all(|(&a, &b)| self.link(a) == other.link(b))
    }
}

impl Eq for Links {}

/// Ends the open link, if any (`open`: its id, 0 for none).
pub(crate) fn close_link(open: &mut u64, out: &mut Vec<u8>) {
    if *open != 0 {
        out.extend_from_slice(LINK_CLOSE);
        *open = 0;
    }
}

/// Starts every OSC 8 sequence.
const OSC_8: &[u8] = b"\x1b]8;";
/// Ends every OSC 8 sequence (ST).
const ST: &[u8] = b"\x1b\\";

/// Appends `ESC ] 8 ; ; <URI> ESC \`, which opens a link to `target` with
/// no id: `target` written as [`Links::add`] writes a URI, each byte
/// outside 0x21–0x7E as `%XX`, so no target can break the terminal's
/// reading of the sequence. [`LINK_CLOSE`] ends it.
pub fn link_open(target: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(OSC_8);
    out.push(b';');
    out.extend(uri_bytes(target));
    out.extend_from_slice(ST);
}

/// `bytes` as a URI carries them: each byte in 0x21–0x7E as itself, any
/// other as `%XX` (uppercase hex); a `%` stays as it is.
fn uri_bytes(bytes: &[u8]) -> impl Iterator<Item = u8> + '_ {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    bytes.iter().flat_map(|&b| {
        let (len, written) = if (0x21..=0x7e).contains(&b) {
            (1, [b, 0, 0])
        } else {
            (
                3,
                [b'%', HEX[usize::from(b >> 4)], HEX[usize::from(b & 0xf)]],
            )
        };
        written.into_iter().take(len)
    })
}

/// Appends `ESC ] 8 ; id=<16 lowercase hex digits> ; <URI> ESC \`.
fn write_open(link: Link<'_>, out: &mut Vec<u8>) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.extend_from_slice(OSC_8);
    out.extend_from_slice(b"id=");
    let id = link.id.get();
    out.extend(
        (0..16)
            .rev()
            .map(|digit| HEX[(id >> (digit * 4)) as usize & 0xf]),
    );
    out.push(b';');
    out.extend_from_slice(link.uri.as_bytes());
    out.extend_from_slice(ST);
}

/// A 64-bit mix of `place` and a hash of `uri`. For one URI, each place
/// gives its own value, as does each URI hash for one place; the one pair
/// that would mix to 0 takes 1.
fn link_id(place: u64, uri: &[u8]) -> NonZeroU64 {
    // FNV-1a over the URI.
    let hash = uri.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    let mixed =
        finalize(place.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ finalize(hash));
    NonZeroU64::new(mixed).unwrap_or(NonZeroU64::MIN)
}

/// The SplitMix64 finalizer: a bijection that spreads every input bit over
/// the output.
fn finalize(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}
