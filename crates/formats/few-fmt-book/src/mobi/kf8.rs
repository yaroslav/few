//! A KF8 text's parts: its flows (FDST: flow 0 the pages, the others
//! stylesheets and SVG pictures), its skeletons (one for each part, the
//! page's frame) and its fragments (the pieces each skeleton takes in, in
//! order). A part is rebuilt from its bytes of flow 0, its skeleton's and
//! then its fragments', by inserting each fragment where the fragment table
//! says.

use std::ops::Range;

use super::header::Kf8Fields;
use super::index::{Index, MAX_ENTRIES, Past};
use super::pdb::{Pdb, be32};
use crate::epub::{BookError, MAX_UNITS};

/// The most flows a text may have.
const MAX_FLOWS: usize = 4096;

/// How many pieces the rebuilding of a part may pass, for each of its
/// fragments, to reach where the fragments go.
const STEPS_PER_FRAGMENT: usize = 64;

/// A part of a KF8 text: its skeleton's place in flow 0, and its fragments.
#[derive(Clone, Debug)]
struct Skeleton {
    /// Its skeleton's first byte in flow 0, and its length.
    start: u32,
    length: u32,
    /// Its fragments, among the text's.
    fragments: Range<usize>,
    /// Where its bytes of flow 0 end: past its skeleton's and its fragments'.
    end: u64,
}

/// A fragment: where it goes (a byte of its part, counted as flow 0 counts
/// from the part's start), and how long it is.
#[derive(Clone, Copy, Debug)]
struct Fragment {
    insert: u32,
    length: u32,
}

/// A KF8 text's tables: its flows, its parts and their fragments.
#[derive(Debug)]
pub(crate) struct Kf8 {
    /// Each flow's bytes of the text; none when the text is one flow.
    flows: Vec<Range<u32>>,
    skeletons: Vec<Skeleton>,
    fragments: Vec<Fragment>,
    /// The part each fragment is of (`u32::MAX`: none).
    owners: Vec<u32>,
}

impl Kf8 {
    /// The tables of the KF8 text whose record 0 is record `base` of `pdb`
    /// (the file `held`), where its header's `fields` place them.
    ///
    /// # Errors
    /// [`BookError::Damaged`] for tables that can't be read: no skeleton or
    /// fragment index, an FDST that isn't one, an index past its bounds, more
    /// skeletons than [`MAX_UNITS`] less the front, a skeleton naming
    /// fragments that aren't there, or a fragment whose place isn't a number.
    pub(crate) fn read(
        held: &[u8],
        pdb: &Pdb,
        base: usize,
        fields: &Kf8Fields,
    ) -> Result<Kf8, BookError> {
        let damaged = || BookError::Damaged;
        let at = |field: Option<u32>| -> Result<usize, BookError> {
            let field = field.ok_or_else(damaged)? as usize;
            base.checked_add(field).ok_or_else(damaged)
        };
        let mut flows = Vec::new();
        if fields.fdst.is_some() {
            let fdst =
                pdb.record(held, at(fields.fdst)?).ok_or_else(damaged)?;
            let count = be32(fdst, 8).ok_or_else(damaged)? as usize;
            if fdst.get(..4) != Some(b"FDST") || count > MAX_FLOWS {
                return Err(damaged());
            }
            for i in 0..count {
                let start = be32(fdst, 12 + 8 * i).ok_or_else(damaged)?;
                let end = be32(fdst, 16 + 8 * i).ok_or_else(damaged)?;
                if end < start {
                    return Err(damaged());
                }
                flows.push(start..end);
            }
        }
        let skeletons = Index::read(
            held,
            pdb,
            at(fields.skeleton)?,
            MAX_UNITS - 1,
            Past::Damaged,
        )?;
        let pieces = Index::read(
            held,
            pdb,
            at(fields.fragment)?,
            MAX_ENTRIES,
            Past::Damaged,
        )?;
        let mut fragments = Vec::with_capacity(pieces.len());
        for n in 0..pieces.len() {
            let insert = std::str::from_utf8(pieces.name(n))
                .ok()
                .and_then(|name| name.parse::<u32>().ok())
                .ok_or_else(damaged)?;
            let length = pieces.tag(n, 6).and_then(|v| v.get(1).copied());
            fragments.push(Fragment {
                insert,
                length: length.ok_or_else(damaged)?,
            });
        }
        let mut parts = Vec::with_capacity(skeletons.len());
        let mut owners = vec![u32::MAX; fragments.len()];
        let mut next = 0usize;
        for u in 0..skeletons.len() {
            let count = (skeletons.tag(u, 1))
                .and_then(|v| v.first().copied())
                .unwrap_or(0) as usize;
            let place = skeletons.tag(u, 6).ok_or_else(damaged)?;
            let (Some(&start), Some(&length)) = (place.first(), place.get(1))
            else {
                return Err(damaged());
            };
            let last = (next.checked_add(count))
                .filter(|&last| last <= fragments.len())
                .ok_or_else(damaged)?;
            let mut end = u64::from(start) + u64::from(length);
            for f in next..last {
                end += u64::from(fragments[f].length);
                owners[f] = u as u32;
            }
            parts.push(Skeleton {
                start,
                length,
                fragments: next..last,
                end,
            });
            next = last;
        }
        Ok(Kf8 {
            flows,
            skeletons: parts,
            fragments,
            owners,
        })
    }

    /// How many parts it has.
    pub(crate) fn len(&self) -> usize {
        self.skeletons.len()
    }

    /// Where flow 0 ends in a text of `text` bytes: the text's end when it is
    /// one flow.
    pub(crate) fn flow0_end(&self, text: u32) -> u32 {
        self.flows.first().map_or(text, |flow| flow.end.min(text))
    }

    /// Flow `n`'s bytes of the text, when it has one.
    pub(crate) fn flow(&self, n: usize) -> Option<Range<u32>> {
        self.flows.get(n).cloned()
    }

    /// Part `u`'s bytes of flow 0 (its skeleton's and its fragments').
    pub(crate) fn range(&self, u: usize) -> Option<Range<u64>> {
        let part = self.skeletons.get(u)?;
        Some(u64::from(part.start)..part.end)
    }

    /// Part `u` rebuilt from `bytes`, its bytes of flow 0: its skeleton, each
    /// of its fragments inserted where it goes (one inserted where another
    /// went before goes before it), in time linear in the part.
    ///
    /// The part is kept as pieces of `bytes` cut at a cursor, and each
    /// fragment goes in at the cursor, moved there a piece at a time.
    /// Fragments go in one after another or at one place, so it moves a step
    /// or two for each; a table that moves it more than
    /// [`STEPS_PER_FRAGMENT`] times for each is damaged. The bytes are copied
    /// once, at the end.
    ///
    /// # Errors
    /// [`BookError::Damaged`] for bytes too short for its tables, a fragment
    /// going outside its part as rebuilt so far, or one so far from the one
    /// before as is said above.
    pub(crate) fn part(
        &self,
        u: usize,
        bytes: &[u8],
    ) -> Result<Vec<u8>, BookError> {
        let damaged = || BookError::Damaged;
        let part = self.skeletons.get(u).ok_or_else(damaged)?;
        let length = part.length as usize;
        if bytes.len() < length {
            return Err(damaged());
        }
        let fragments = &self.fragments[part.fragments.clone()];
        let most_steps = STEPS_PER_FRAGMENT * (fragments.len() + 1);
        // The pieces before the cursor in order, and those after it last
        // first.
        let mut before: Vec<Range<usize>> =
            Vec::with_capacity(2 * fragments.len() + 1);
        before.push(0..length);
        let mut after: Vec<Range<usize>> = Vec::new();
        let (mut cursor, mut steps, mut at) = (length, 0, length);
        for fragment in fragments {
            let len = fragment.length as usize;
            let end = at.checked_add(len).filter(|&end| end <= bytes.len());
            let piece = at..end.ok_or_else(damaged)?;
            let insert = fragment
                .insert
                .checked_sub(part.start)
                .ok_or_else(damaged)? as usize;
            while cursor > insert {
                let last = before.pop().ok_or_else(damaged)?;
                let from = cursor - last.len();
                if from >= insert {
                    after.push(last);
                    cursor = from;
                } else {
                    let cut = last.start + (insert - from);
                    before.push(last.start..cut);
                    after.push(cut..last.end);
                    cursor = insert;
                }
                steps += 1;
            }
            while cursor < insert {
                // Past the part as rebuilt so far, there are no pieces left
                // to pass.
                let next = after.pop().ok_or_else(damaged)?;
                if cursor + next.len() <= insert {
                    cursor += next.len();
                    before.push(next);
                } else {
                    let cut = next.start + (insert - cursor);
                    before.push(next.start..cut);
                    after.push(cut..next.end);
                    cursor = insert;
                }
                steps += 1;
            }
            if steps > most_steps {
                return Err(damaged());
            }
            before.push(piece);
            cursor += len;
            at += len;
        }
        let mut rebuilt = Vec::with_capacity(at);
        for piece in before.iter().chain(after.iter().rev()) {
            rebuilt.extend_from_slice(&bytes[piece.clone()]);
        }
        Ok(rebuilt)
    }

    /// Where a link or a contents entry leading to byte `offset` of fragment
    /// `fragment` goes: its part, and the byte of the part as rebuilt.
    pub(crate) fn target(
        &self,
        fragment: u32,
        offset: u32,
    ) -> Option<(u32, u32)> {
        let piece = self.fragments.get(fragment as usize)?;
        let u = *self.owners.get(fragment as usize)?;
        let part = self.skeletons.get(u as usize)?;
        let at = u64::from(piece.insert) + u64::from(offset);
        let byte = at.checked_sub(u64::from(part.start))?;
        Some((u, u32::try_from(byte).ok()?))
    }
}
