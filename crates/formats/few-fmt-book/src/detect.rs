//! Telling a book by its first bytes.

use crate::fb2::{is_fb2, is_zipped_fb2, may_be_an_fb2};
use crate::mobi::{is_mobi, may_be_mobi};

/// A zip entry's local header: its signature, and its size before its name.
const LOCAL: &[u8] = b"PK\x03\x04";
const LOCAL_LEN: usize = 30;

/// The name of an EPUB's first entry, and what that entry holds.
const MIMETYPE: &[u8] = b"mimetype";
const EPUB: &[u8] = b"application/epub+zip";

/// Whether `head`, a file's first bytes, starts an EPUB: a zip whose first
/// entry is `mimetype`, stored, holding `application/epub+zip`. The file's
/// name has no say.
#[must_use]
pub fn is_epub(head: &[u8]) -> bool {
    epub_start(head) == Some(true)
}

/// Whether `head`, a file's first bytes, starts a book few reads: an EPUB,
/// an FB2 (zipped or not) or a MOBI, whether few can open it or not. The
/// file's name has no say.
#[must_use]
pub fn is_book(head: &[u8]) -> bool {
    is_epub(head) || is_fb2(head) || is_zipped_fb2(head) || is_mobi(head)
}

/// Whether `head`, the first bytes of a stream still arriving, may turn out a
/// book: all of it is the start of an EPUB's first entry as far as it goes
/// (its local header, its name `mimetype`, then `application/epub+zip`), or
/// of an FB2 (its declaration, then its root `FictionBook`), or of a MOBI (a
/// database's name padded with NULs, then as much of `BOOKMOBI` at byte 60 as
/// it reaches), or it is one already.
#[must_use]
pub fn may_be_a_book(head: &[u8]) -> bool {
    !head.is_empty()
        && (epub_start(head) != Some(false)
            || may_be_an_fb2(head)
            || may_be_mobi(head))
}

/// Whether `head` starts an EPUB: `None` while it is too short to tell and
/// all of it is as an EPUB starts.
fn epub_start(head: &[u8]) -> Option<bool> {
    // The bytes of the local header an EPUB's first entry has, where they are
    // fixed: its signature, its method (stored), its name's length.
    let fixed = |at: usize, want: &[u8]| {
        let got = head.get(at..).unwrap_or_default();
        let len = got.len().min(want.len());
        got[..len] == want[..len]
    };
    if !fixed(0, LOCAL)
        || !fixed(8, &[0, 0])
        || !fixed(26, &[MIMETYPE.len() as u8, 0])
    {
        return Some(false);
    }
    if !fixed(LOCAL_LEN, MIMETYPE) {
        return Some(false);
    }
    let extra = head.get(28..LOCAL_LEN)?;
    let data = LOCAL_LEN
        + MIMETYPE.len()
        + usize::from(u16::from_le_bytes([extra[0], extra[1]]));
    if !fixed(data, EPUB) {
        return Some(false);
    }
    (head.len() >= data + EPUB.len()).then_some(true)
}
