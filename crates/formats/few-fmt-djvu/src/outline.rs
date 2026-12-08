//! A DjVu's outline as its contents, read by few within bounds of its own:
//! the bookmarks that lead to its pages, each at its page's top.
//!
//! The outline (`NAVM`, packed) holds how many bookmarks it has in 16 bits,
//! then each bookmark in turn: how many it holds (8 bits), its title and its
//! address (each a 24-bit length, then its bytes); a bookmark's own bookmarks
//! follow it. DjVuLibre reads exactly as many bookmarks as the outline says,
//! nested by those counts; so does few.

use std::collections::HashMap;
use std::sync::Arc;

use djvu_rs::ComponentDirectoryEntry;
use few_doc::book::titled;
use few_doc::{Heading, HeadingAt, UnitPlace};

use crate::open;

/// The most bytes of an outline read, unpacked: some 65,000 bookmarks of
/// short titles. One larger shows no contents.
const MAX_OUTLINE_BYTES: usize = 2 << 20;

/// The deepest a bookmark is kept: one deeper is read past.
const MAX_OUTLINE_DEPTH: usize = 32;

/// The deepest a heading is.
const DEEPEST: u8 = 6;

/// The outline of the DjVu in `bytes`, whose directory is `directory` and
/// which has `count` pages, as headings in its order: each bookmark leading
/// to a page, a level a step deeper in the outline (6 the deepest). A
/// bookmark leading anywhere else (a web address, a page the file hasn't) is
/// left out, its own bookmarks kept. `None` when none leads to a page, or
/// when the outline is past [`MAX_OUTLINE_BYTES`] unpacked, or can't be read.
pub(crate) fn contents(
    bytes: &[u8],
    directory: &[ComponentDirectoryEntry],
    count: u32,
) -> Option<Arc<[Heading]>> {
    let packed = open::top_chunk(bytes, b"NAVM")?;
    let outline = open::unpacked_within(packed, MAX_OUTLINE_BYTES)?;
    // A page's id is its file's name in the document's directory.
    let ids: HashMap<&str, u32> = directory
        .iter()
        .filter(|entry| entry.kind == 'P')
        .zip(0..)
        .map(|(entry, page)| (entry.id.as_str(), page))
        .collect();
    let mut at = 2;
    let total = u16::from_be_bytes([*outline.first()?, *outline.get(1)?]);
    let mut headings = Vec::new();
    // How many bookmarks each bookmark still open holds, outermost first.
    let mut open_holds: Vec<u8> = Vec::new();
    for _ in 0..total {
        while open_holds.last() == Some(&0) {
            open_holds.pop();
        }
        let depth = open_holds.len();
        if let Some(left) = open_holds.last_mut() {
            *left -= 1;
        }
        let holds = *outline.get(at)?;
        at += 1;
        let title = string(&outline, &mut at)?;
        let url = string(&outline, &mut at)?;
        if holds > 0 {
            open_holds.push(holds);
        }
        if depth >= MAX_OUTLINE_DEPTH {
            continue;
        }
        let Some(page) = std::str::from_utf8(url)
            .ok()
            .and_then(|url| page_of(url, &ids, count))
        else {
            continue;
        };
        headings.push(Heading {
            level: u8::try_from(depth + 1).unwrap_or(DEEPEST).min(DEEPEST),
            at: HeadingAt::Unit(UnitPlace { unit: page, y: 0.0 }),
            title: titled(&decoded(title)),
        });
    }
    (!headings.is_empty()).then(|| headings.into())
}

/// The string at `at` in `outline` (a 24-bit length, then its bytes), `at`
/// moved past it; `None` when the outline ends first.
fn string<'a>(outline: &'a [u8], at: &mut usize) -> Option<&'a [u8]> {
    let len = outline.get(*at..*at + 3)?;
    let len = u32::from_be_bytes([0, len[0], len[1], len[2]]) as usize;
    let bytes = outline.get(*at + 3..(*at + 3).checked_add(len)?)?;
    *at += 3 + len;
    Some(bytes)
}

/// A title's bytes as text: UTF-8, else windows-1252 (as old files write
/// them).
fn decoded(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.into(),
        Err(_) => {
            encoding_rs::WINDOWS_1252
                .decode_without_bom_handling(bytes)
                .0
        }
    }
}

/// The page (from 0) a bookmark's `url` leads to: `#ID` with a page's id,
/// else `#N`, `#page=N` or `#page_N` with its number from 1. `None` for any
/// other.
fn page_of(url: &str, ids: &HashMap<&str, u32>, count: u32) -> Option<u32> {
    let target = url.strip_prefix('#')?;
    if let Some(&page) = ids.get(target) {
        return Some(page);
    }
    let number = target
        .strip_prefix("page=")
        .or_else(|| target.strip_prefix("page_"))
        .unwrap_or(target);
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u32 = number.parse().ok()?;
    (1..=count).contains(&n).then(|| n - 1)
}
