//! What a DjVu says of itself: its title and author, from its metadata, found
//! and unpacked by few within a small bound (djvu-rs's own reading of a
//! metadata chunk holds some 75 times its size, whatever its size).

use std::path::Path;

use djvu_rs::ComponentDirectoryEntry;
use few_doc::book::titled;

use crate::open::{self, Beside};

/// The most bytes of metadata read, unpacked: a title and an author take a
/// few dozen.
const MAX_METADATA_BYTES: usize = 64 << 10;

/// The most bytes of a shared annotation's file read beside an index.
const MAX_ANNOTATION_FILE: u64 = 1 << 20;

/// What a DjVu says of itself.
#[derive(Clone, Debug, Default)]
pub(crate) struct Facts {
    pub(crate) title: Option<String>,
    pub(crate) author: Option<String>,
}

/// The facts of the DjVu in `bytes`, whose directory is `directory` and whose
/// files an index names are in `folder`. Its metadata comes from where
/// djvu-rs and DjVuLibre take it, in their order: a `METz` or `METa` chunk of
/// the outer form; else the shared annotation component's annotations (the
/// last such component in the directory); else, for a single page, its own
/// annotations. Past [`MAX_METADATA_BYTES`] unpacked, it says nothing.
pub(crate) fn read(
    bytes: &[u8],
    directory: &[ComponentDirectoryEntry],
    folder: Option<&Path>,
) -> Facts {
    let payload = paired(
        open::top_chunk(bytes, b"METz"),
        open::top_chunk(bytes, b"METa"),
    )
    .or_else(|| shared_annotations(bytes, directory, folder))
    .or_else(|| match open::outer(bytes) {
        Some((kind, body)) if &kind == b"DJVU" => paired(
            open::chunk_in(body, b"ANTz"),
            open::chunk_in(body, b"ANTa"),
        ),
        _ => None,
    });
    let Some(Some(payload)) = payload else {
        return Facts::default();
    };
    let read = few_doc::catch_panic(|| {
        djvu_rs::metadata::parse_metadata(&payload).ok()
    });
    let Ok(Some(meta)) = read else {
        return Facts::default();
    };
    let fact = |value: Option<String>| {
        let value = titled(&value?);
        (!value.is_empty()).then(|| value.into())
    };
    Facts {
        title: fact(meta.title),
        author: fact(meta.author),
    }
}

/// The payload of a pair of chunks, packed (`z`) and plain (`a`), as djvu-rs
/// takes it: the packed one when there is one, else the plain one. `None`
/// when neither says anything (an empty chunk says nothing); `Some(None)`
/// when the one there is past the bound, or won't unpack, so the metadata
/// says nothing.
fn paired(z: Option<&[u8]>, a: Option<&[u8]>) -> Option<Option<Vec<u8>>> {
    if let Some(z) = z {
        if z.is_empty() {
            return None;
        }
        return Some(open::unpacked_within(z, MAX_METADATA_BYTES));
    }
    let a = a.filter(|a| !a.is_empty())?;
    Some((a.len() <= MAX_METADATA_BYTES).then(|| a.to_vec()))
}

/// The annotations of the document's shared annotation component (the last
/// `A` in its directory): a form of the bundle, or a file beside an index.
fn shared_annotations(
    bytes: &[u8],
    directory: &[ComponentDirectoryEntry],
    folder: Option<&Path>,
) -> Option<Option<Vec<u8>>> {
    let shared = directory.iter().rposition(|entry| entry.kind == 'A')?;
    let annotations = |body: &[u8]| {
        paired(open::chunk_in(body, b"ANTz"), open::chunk_in(body, b"ANTa"))
    };
    // A bundle holds its components; an index names files beside it.
    if open::components(bytes, directory).next().is_some() {
        let (_, component) =
            open::components(bytes, directory).nth(shared)?;
        return annotations(component.get(4..)?);
    }
    let name = &directory[shared].id;
    match open::read_beside(folder?, name, MAX_ANNOTATION_FILE) {
        Beside::Read(file) => {
            let (_, body) = open::outer(&file)?;
            annotations(body)
        }
        Beside::TooLarge | Beside::Refused => None,
    }
}
