//! Telling a MOBI by its first bytes: a Palm database typed `BOOK` by `MOBI`.

/// Where a Palm database says its type and its creator, and what a MOBI's
/// say.
const KIND: std::ops::Range<usize> = 60..68;
const BOOKMOBI: &[u8] = b"BOOKMOBI";

/// How long a Palm database's name may be: NUL-padded, it starts the file.
const NAME: usize = 32;

/// Whether `head`, a file's first bytes, starts a MOBI (MOBI 6, KF8, or
/// both): a Palm database whose type and creator, at byte 60, are `BOOKMOBI`.
/// The file's name has no say; a PalmDOC text (`TEXtREAd`) is no MOBI.
#[must_use]
pub fn is_mobi(head: &[u8]) -> bool {
    head.get(KIND) == Some(BOOKMOBI)
}

/// Whether `head`, the first bytes of a stream still arriving, may turn out a
/// MOBI: too short to tell, a NUL among its first 32 bytes (a database's name
/// is padded with them; text has none), and what it has of bytes 60 to 68 the
/// start of `BOOKMOBI`. One that is a MOBI already counts too.
pub(crate) fn may_be_mobi(head: &[u8]) -> bool {
    if is_mobi(head) {
        return true;
    }
    if head.len() >= KIND.end || !head[..head.len().min(NAME)].contains(&0) {
        return false;
    }
    let kind = head.get(KIND.start..).unwrap_or_default();
    BOOKMOBI.starts_with(kind)
}
