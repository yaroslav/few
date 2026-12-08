//! Telling a DjVu file by its first bytes.

/// What every DjVu file starts with: IFF's own magic, then its outer form.
const MAGIC: &[u8; 8] = b"AT&TFORM";

/// The forms a DjVu document is, after the form's length: one page, many
/// pages (bundled, or an index of pages kept in files beside it), and the two
/// old kinds of one picture.
const DOCUMENTS: [&[u8; 4]; 4] = [b"DJVU", b"DJVM", b"BM44", b"PM44"];

/// Where the form's kind is.
const KIND_AT: usize = 12;

/// Whether `head`, a file's first bytes, starts a DjVu document: `AT&TFORM`,
/// a length, then one of the kinds a document is. A shared dictionary
/// (`DJVI`) or a file of thumbnails (`THUM`) is no document; the file's name
/// has no say.
#[must_use]
pub fn is_djvu(head: &[u8]) -> bool {
    head.starts_with(MAGIC)
        && head.get(KIND_AT..KIND_AT + 4).is_some_and(|kind| {
            DOCUMENTS.iter().any(|document| kind == *document)
        })
}

/// Whether `head`, the first bytes of a stream still arriving, may turn out a
/// DjVu document: all of it the start of one (the magic, any length, the
/// start of a kind).
#[must_use]
pub fn may_be_a_djvu(head: &[u8]) -> bool {
    if head.is_empty()
        || !MAGIC.starts_with(&head[..head.len().min(MAGIC.len())])
    {
        return false;
    }
    let kind = head.get(KIND_AT..).unwrap_or_default();
    let kind = &kind[..kind.len().min(4)];
    DOCUMENTS.iter().any(|document| document.starts_with(kind))
}
