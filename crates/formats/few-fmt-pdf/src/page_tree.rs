//! How many pages a PDF lists, counted before hayro builds its list of pages
//! (about 2.2 KB a page), so that a file listing more than few keeps is
//! refused before that memory is taken.
//!
//! The file's cross-reference sections (tables and streams, through `/Prev`
//! and `/XRefStm`), its object streams and its page tree are read as
//! hayro-syntax 0.8.0 reads them, as far as they are well formed: the tree
//! from the catalog's `/Pages`, a kid given by reference counted once however
//! often it is listed, a dictionary of type `/Pages` with kids a node, a
//! `/Pages` without kids nothing, any other dictionary a page. A file this
//! reading can't follow (one damaged, which hayro repairs) isn't counted
//! here, and hayro's own list is counted once it is made.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use hayro::hayro_syntax::object::dict::keys::{
    FIRST, INDEX, KIDS, PAGES, PREV, ROOT, SIZE, TYPE, W, XREF_STM,
};
use hayro::hayro_syntax::object::{
    Array, Dict, MaybeRef, Name, ObjRef, Object, ObjectIdentifier,
};
use hayro::hayro_syntax::reader::{Reader, ReaderExt};

use crate::plan::{STREAM_CAP, decoded_within};

/// The most cross-reference sections followed.
const MAX_SECTIONS: usize = 64;

/// The most cross-reference subsections read before the file counts as
/// damaged: a real file has a handful (one per incremental update), so many
/// more is a crafted xref, and a scan of one entry each would be work out of
/// proportion to the file.
const MAX_SUBSECTIONS: usize = 1 << 16;

/// The most cross-reference entries (object placements) read before the file
/// counts as damaged: far above any real document's object count, and a bound
/// on the work of reading the table so a crafted file can't make it cost more
/// than its size.
const MAX_ENTRIES: usize = 1 << 24;

/// The most references followed while walking the page tree before the count
/// is given up on (left to hayro): far above any real document's, a bound on
/// a crafted tree of many absent references.
const MAX_WALKED: usize = 1 << 22;

/// The most bytes of object streams held at once while the tree is read.
const PACKED_BYTES: usize = 256 << 20;

/// How deep dictionaries are written within one another in one object
/// (hayro-syntax reads no deeper).
const MAX_NESTING: usize = 64;

/// How many pages a PDF lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Listed {
    /// No more than the most asked.
    Within,
    /// More.
    Past,
    /// Its structure can't be followed this way.
    Unknown,
    /// Its cross-reference table has far more subsections or entries than a
    /// document has: a crafted file, refused.
    Damaged,
}

/// Whether the PDF in `bytes` lists more than `most` pages.
pub(crate) fn listed(bytes: &[u8], most: u32) -> Listed {
    let mut file = match File::of(bytes) {
        Ok(Some(file)) => file,
        Ok(None) => return Listed::Unknown,
        Err(TooBig) => return Listed::Damaged,
    };
    match file.count(u64::from(most)) {
        Some(count) if count > u64::from(most) => Listed::Past,
        Some(_) => Listed::Within,
        None => Listed::Unknown,
    }
}

/// A cross-reference table with more subsections or entries than few reads.
struct TooBig;

/// Where an object is.
#[derive(Clone, Copy)]
enum Place {
    /// At a byte of the file, after its number.
    At(usize),
    /// The `index`th object of the object stream `stream`.
    Packed { stream: u32, index: u32 },
    /// Nowhere: freed.
    Free,
}

/// The bytes an object is read from: the file's, or an object stream's
/// decoded.
enum Holder<'b> {
    File(&'b [u8]),
    Packed(Rc<Packed>),
}

impl Holder<'_> {
    fn bytes(&self) -> &[u8] {
        match self {
            Holder::File(bytes) => bytes,
            Holder::Packed(packed) => &packed.bytes,
        }
    }
}

/// An object found: what holds it, where, and whether its number comes first
/// there.
struct Found<'b> {
    holder: Holder<'b>,
    at: usize,
    numbered: bool,
}

impl Found<'_> {
    /// The object, read.
    fn object(&self) -> Option<Object<'_>> {
        let mut r = Reader::new(self.holder.bytes().get(self.at..)?);
        if self.numbered {
            r.read_without_context::<ObjectIdentifier>()?;
            r.skip_white_spaces_and_comments();
        }
        r.read_without_context::<Object<'_>>()
    }
}

/// An object stream, decoded: its bytes, where its first object starts, and
/// the number and offset of each object it holds, as its header lists them.
struct Packed {
    bytes: Vec<u8>,
    first: usize,
    objects: Vec<(u32, u32)>,
}

/// What still has to be looked into, by reference.
enum Pending {
    /// A node of the tree.
    Node(ObjRef),
    /// A node's kids, an object of their own.
    Kids(ObjRef),
}

/// What is read of the file to follow its page tree.
struct File<'b> {
    bytes: &'b [u8],
    /// Where each object is, by the newest section that lists it (read newest
    /// first, so an entry set is never overwritten by an older one). A lookup
    /// is then one hash probe, however many sections the file has.
    places: HashMap<u32, Place>,
    /// How many entries were read into `places`, against [`MAX_ENTRIES`].
    entries: usize,
    /// How many subsections were read, against [`MAX_SUBSECTIONS`].
    subsections: usize,
    root: ObjRef,
    /// Object streams decoded, by number.
    packed: HashMap<u32, Rc<Packed>>,
    packed_bytes: usize,
}

impl<'b> File<'b> {
    /// The cross-reference sections of the file in `bytes`, from its last
    /// `startxref`, and its catalog. `None` when the file can't be followed
    /// this way (hayro counts it); [`TooBig`] when its xref holds far more
    /// than a document's.
    fn of(bytes: &'b [u8]) -> Result<Option<File<'b>>, TooBig> {
        let tail = &bytes[bytes.len().saturating_sub(2048)..];
        let Some(at) = tail.windows(9).rposition(|w| w == b"startxref")
        else {
            return Ok(None);
        };
        let mut r = Reader::new(&tail[at + 9..]);
        r.skip_white_spaces_and_comments();
        let Some(start) = r.read_without_context::<usize>() else {
            return Ok(None);
        };
        let mut next = Some(start);
        let mut file = File {
            bytes,
            places: HashMap::new(),
            entries: 0,
            subsections: 0,
            root: ObjRef::new(0, 0),
            packed: HashMap::new(),
            packed_bytes: 0,
        };
        let mut root = None;
        let mut seen = HashSet::new();
        let mut sections = 0;
        while let Some(at) = next.take() {
            if sections >= MAX_SECTIONS || !seen.insert(at) {
                break;
            }
            sections += 1;
            let Some(trailer) = file.section_at(at)? else {
                return Ok(None);
            };
            root = root.or_else(|| trailer.get_ref(ROOT));
            if let Some(stream) = trailer.get::<usize>(XREF_STM)
                && seen.insert(stream)
            {
                sections += 1;
                if file.section_at(stream)?.is_none() {
                    return Ok(None);
                }
            }
            next = trailer.get::<usize>(PREV);
        }
        match root {
            Some(root) => {
                file.root = root;
                Ok(Some(file))
            }
            None => Ok(None),
        }
    }

    /// Reads the section at byte `at`, after those read before, into
    /// [`places`](File::places): its trailer. `None` when it can't be read.
    fn section_at(&mut self, at: usize) -> Result<Option<Dict<'b>>, TooBig> {
        let bytes = self.bytes;
        let Some(rest) = bytes.get(at..) else {
            return Ok(None);
        };
        let mut r = Reader::new(rest);
        if r.forward_tag(b"xref").is_some() {
            loop {
                r.skip_white_spaces_and_comments();
                if r.forward_tag(b"trailer").is_some() {
                    r.skip_white_spaces_and_comments();
                    return Ok(r.read_without_context::<Dict<'_>>());
                }
                let (Some(start), ()) =
                    (r.read_without_context::<u32>(), r.skip_white_spaces())
                else {
                    return Ok(None);
                };
                let Some(count) = r.read_without_context::<u32>() else {
                    return Ok(None);
                };
                r.skip_white_spaces();
                self.subsections += 1;
                if self.subsections > MAX_SUBSECTIONS {
                    return Err(TooBig);
                }
                let lines = at + r.offset();
                let Ok(count) = usize::try_from(count) else {
                    return Ok(None);
                };
                self.entries = self.entries.saturating_add(count);
                if self.entries > MAX_ENTRIES {
                    return Err(TooBig);
                }
                for k in 0..count {
                    let Some(place) = table_entry(bytes, lines, k) else {
                        continue;
                    };
                    let Some(number) = start.checked_add(k as u32) else {
                        break;
                    };
                    self.places.entry(number).or_insert(place);
                }
                let Some(()) =
                    count.checked_mul(20).and_then(|n| r.skip_bytes(n))
                else {
                    return Ok(None);
                };
            }
        }
        let Some(Object::Stream(stream)) = file_object(bytes, at) else {
            return Ok(None);
        };
        let dict = stream.dict().clone();
        let Some(entries) = decoded_within(&stream, STREAM_CAP) else {
            return Ok(None);
        };
        let Some(widths) = dict.get::<Array<'_>>(W) else {
            return Ok(None);
        };
        let widths: Vec<usize> = widths.iter::<usize>().collect();
        let Ok(widths): Result<[usize; 3], _> = widths.try_into() else {
            return Ok(None);
        };
        if widths.iter().any(|&w| w > 8) {
            return Ok(None);
        }
        let index: Vec<(u32, u32)> = match dict.get::<Array<'_>>(INDEX) {
            Some(index) => {
                let numbers: Vec<u32> = index.iter::<u32>().collect();
                numbers
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&[first, count]| (first, count))
                    .collect()
            }
            None => match dict.get::<u32>(SIZE) {
                Some(size) => vec![(0, size)],
                None => return Ok(None),
            },
        };
        let size: usize = widths.iter().sum();
        let mut k = 0usize;
        for (first, count) in index {
            for i in 0..count {
                self.entries += 1;
                if self.entries > MAX_ENTRIES {
                    return Err(TooBig);
                }
                let at = match k.checked_mul(size) {
                    Some(at) => at,
                    None => return Ok(None),
                };
                k += 1;
                let Some(place) = stream_entry(&entries, at, size, widths)
                else {
                    continue;
                };
                let Some(number) = first.checked_add(i) else {
                    continue;
                };
                self.places.entry(number).or_insert(place);
            }
        }
        Ok(Some(dict))
    }

    /// Where object `number` is, by the newest section that listed it.
    fn place(&self, number: u32) -> Option<Place> {
        self.places.get(&number).copied()
    }

    /// Where object `r` is to be read; `None` when it isn't anywhere.
    fn find(&mut self, r: ObjRef) -> Option<Found<'b>> {
        let number = u32::try_from(r.obj_number).ok()?;
        match self.place(number)? {
            Place::Free => None,
            Place::At(at) => Some(Found {
                holder: Holder::File(self.bytes),
                at,
                numbered: true,
            }),
            Place::Packed { stream, index } => {
                let packed = self.packed(stream)?;
                let &(listed, offset) =
                    packed.objects.get(usize::try_from(index).ok()?)?;
                if listed != number {
                    return None;
                }
                Some(Found {
                    holder: Holder::Packed(Rc::clone(&packed)),
                    at: packed
                        .first
                        .checked_add(usize::try_from(offset).ok()?)?,
                    numbered: false,
                })
            }
        }
    }

    /// The object stream `number`, decoded.
    fn packed(&mut self, number: u32) -> Option<Rc<Packed>> {
        if let Some(packed) = self.packed.get(&number) {
            return Some(Rc::clone(packed));
        }
        let Place::At(at) = self.place(number)? else {
            return None;
        };
        let Object::Stream(stream) = file_object(self.bytes, at)? else {
            return None;
        };
        let first = stream.dict().get::<usize>(FIRST)?;
        let bytes = decoded_within(&stream, STREAM_CAP)?;
        let mut header = Reader::new(bytes.get(..first)?);
        let mut objects = Vec::new();
        loop {
            header.skip_white_spaces_and_comments();
            if header.at_end() {
                break;
            }
            let number = header.read_without_context::<u32>()?;
            header.skip_white_spaces_and_comments();
            let offset = header.read_without_context::<u32>()?;
            objects.push((number, offset));
        }
        self.packed_bytes = self
            .packed_bytes
            .saturating_add(bytes.len() + objects.len() * 8);
        if self.packed_bytes > PACKED_BYTES {
            return None;
        }
        let packed = Rc::new(Packed {
            bytes,
            first,
            objects,
        });
        self.packed.insert(number, Rc::clone(&packed));
        Some(packed)
    }

    /// The pages the tree lists, counting no further than one past `most`;
    /// `None` when the tree can't be followed.
    fn count(&mut self, most: u64) -> Option<u64> {
        let catalog = self.find(self.root)?;
        let pages = match catalog.object()? {
            Object::Dict(catalog) => catalog.get_ref(PAGES)?,
            _ => return None,
        };
        let mut walk = Walk {
            visited: HashSet::from([pages]),
            pending: Vec::new(),
            count: 0,
            most,
        };
        // The root's kids, which it must have.
        let root = self.find(pages)?;
        let Some(Object::Dict(node)) = root.object() else {
            return None;
        };
        match node.get_raw::<Array<'_>>(KIDS)? {
            MaybeRef::NotRef(kids) => walk.kids(self, &kids, 0)?,
            MaybeRef::Ref(kids) => walk.pending.push(Pending::Kids(kids)),
        }
        while let Some(next) = walk.pending.pop() {
            if walk.count > most {
                break;
            }
            match next {
                Pending::Node(r) => {
                    let Some(found) = self.find(r) else {
                        continue;
                    };
                    if let Some(Object::Dict(node)) = found.object() {
                        match node.get_raw::<Array<'_>>(KIDS) {
                            Some(MaybeRef::NotRef(kids)) => {
                                walk.kids(self, &kids, 0)?
                            }
                            Some(MaybeRef::Ref(kids)) => {
                                walk.pending.push(Pending::Kids(kids))
                            }
                            None => {}
                        }
                    }
                }
                Pending::Kids(r) => {
                    let Some(found) = self.find(r) else {
                        continue;
                    };
                    if let Some(Object::Array(kids)) = found.object() {
                        walk.kids(self, &kids, 0)?;
                    }
                }
            }
        }
        Some(walk.count)
    }
}

/// A walk down a page tree, counting its pages.
struct Walk {
    /// The kids met by reference.
    visited: HashSet<ObjRef>,
    pending: Vec<Pending>,
    count: u64,
    most: u64,
}

impl Walk {
    /// Counts the pages among `kids`, `depth` deep in dictionaries written in
    /// place; the nodes given by reference are looked into later.
    fn kids(
        &mut self,
        file: &mut File<'_>,
        kids: &Array<'_>,
        depth: usize,
    ) -> Option<()> {
        if depth >= MAX_NESTING {
            return None;
        }
        for kid in kids.raw_iter() {
            if self.count > self.most {
                return Some(());
            }
            match kid {
                MaybeRef::Ref(r) => {
                    if !self.visited.insert(r) {
                        continue;
                    }
                    if self.visited.len() > MAX_WALKED {
                        // A crafted tree of more references than any
                        // document: give up, and let hayro count (its own
                        // list is capped after it is built).
                        return None;
                    }
                    let Some(found) = file.find(r) else {
                        continue;
                    };
                    let Some(Object::Dict(dict)) = found.object() else {
                        continue;
                    };
                    if is_node(&dict) {
                        if dict.get_raw::<Array<'_>>(KIDS).is_some() {
                            self.pending.push(Pending::Node(r));
                        }
                    } else {
                        self.count += 1;
                    }
                }
                MaybeRef::NotRef(Object::Dict(dict)) => {
                    if is_node(&dict) {
                        match dict.get_raw::<Array<'_>>(KIDS) {
                            Some(MaybeRef::NotRef(inner)) => {
                                self.kids(file, &inner, depth + 1)?
                            }
                            Some(MaybeRef::Ref(inner)) => {
                                self.pending.push(Pending::Kids(inner))
                            }
                            None => {}
                        }
                    } else {
                        self.count += 1;
                    }
                }
                MaybeRef::NotRef(_) => {}
            }
        }
        Some(())
    }
}

/// Whether `dict` is a node of the tree rather than a page: of type `/Pages`.
fn is_node(dict: &Dict<'_>) -> bool {
    dict.get::<Name<'_>>(TYPE).as_deref() == Some(PAGES)
}

/// A number written big-endian in `bytes`.
fn big_endian(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |n, &byte| n << 8 | u64::from(byte))
}

/// The place the `k`th 20-byte entry of a cross-reference table names, the
/// table's lines starting at byte `lines` of `bytes`; `None` when it can't be
/// read (skipped).
fn table_entry(bytes: &[u8], lines: usize, k: usize) -> Option<Place> {
    let at = lines.checked_add(k.checked_mul(20)?)?;
    let line = bytes.get(at..at.checked_add(18)?)?;
    let offset = std::str::from_utf8(&line[..10])
        .ok()?
        .parse::<usize>()
        .ok()?;
    match line[17] {
        b'n' => Some(Place::At(offset)),
        b'f' => Some(Place::Free),
        _ => None,
    }
}

/// The place a cross-reference stream's entry names: the `size`-byte entry at
/// byte `at` of `entries`, its three fields `widths` wide; `None` when it
/// can't be read (skipped).
fn stream_entry(
    entries: &[u8],
    at: usize,
    size: usize,
    widths: [usize; 3],
) -> Option<Place> {
    let entry = entries.get(at..at.checked_add(size)?)?;
    let (kind, rest) = entry.split_at(widths[0]);
    let (one, two) = rest.split_at(widths[1]);
    let kind = if widths[0] == 0 { 1 } else { big_endian(kind) };
    match kind {
        0 => Some(Place::Free),
        1 => Some(Place::At(usize::try_from(big_endian(one)).ok()?)),
        2 => Some(Place::Packed {
            stream: u32::try_from(big_endian(one)).ok()?,
            index: u32::try_from(big_endian(two)).ok()?,
        }),
        _ => None,
    }
}

/// The object numbered at byte `at` of the file's `bytes`.
fn file_object(bytes: &[u8], at: usize) -> Option<Object<'_>> {
    let mut r = Reader::new(bytes.get(at..)?);
    r.read_without_context::<ObjectIdentifier>()?;
    r.skip_white_spaces_and_comments();
    r.read_without_context::<Object<'_>>()
}
