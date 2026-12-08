//! Documents read straight from bytes, so files of any size open at once.
//!
//! - **Stores.** A [`ByteStore`] is random-access bytes: a [`FileStore`]
//!   reads a file with positional reads through a small block cache and never
//!   maps it; a [`MemStore`] holds bytes in memory; a [`SpoolStore`] keeps
//!   standard input as it arrives, filled by a thread a [`Spool`] starts (the
//!   first bytes in memory, the rest in a temporary file).
//! - **Held bytes.** [`HeldBytes`] holds a document's bytes as one slice for
//!   readers that want the whole file at hand (a PDF's parser): a
//!   copy-on-write snapshot of the file where the filesystem makes one, else
//!   the file read into memory, or mapped ([`MappedFile`]) when it is too
//!   large; a stream's bytes in memory or in a file of few's own. A
//!   [`FileStamp`] tells when the file such bytes were read from changed.
//! - **Segmentation.** A [`Segmenter`] cuts a store into blocks without an
//!   index: lines, with very long lines cut into bounded segments
//!   ([`BlockRange`] is one block's extent).
//! - **Text in other encodings.** [`EncodedStreamDocument`], with its
//!   [`EncodedSegmenter`] and [`EncodedLineIndex`], is the same for text in
//!   another encoding than UTF-8, whose lines end as its [`EncodedLines`] say
//!   (LF bytes, or UTF-16's LF unit) and are cut where no character is split.
//!   UTF-8 never runs their code.
//! - **Line index.** A [`LineIndex`] keeps newline counts at fixed
//!   checkpoints, counted in parallel in the background; it backs line
//!   numbers, going to a line, and the total line count.
//! - **Document.** A [`StreamDocument`] is a [`few_doc::Document`] over a
//!   store: it styles blocks on demand and caches them, and searches each
//!   block's display text, cancellably and optionally up to a bound.
//! - **Styler state.** For a styler that carries state from line to line, a
//!   background highlighter keeps checkpoints of the state through the
//!   document, so a block is styled with the state of everything before it;
//!   a block it has not reached yet is styled from a guess, and again once it
//!   has.
#![warn(missing_docs)]

mod document;
mod held;
mod index;
mod lines;
mod mapped;
mod search;
mod segment;
mod snapshot;
mod spool;
mod states;
mod store;
mod sync;

pub use document::encoded::EncodedStreamDocument;
pub use document::{
    HIGHLIGHT_CAP, HIGHLIGHTER_BUDGET, StreamDocument, io_reason,
    panic_message,
};
pub use held::{FileStamp, HeldBytes, Snapshots};
pub use index::LineIndex;
pub use index::encoded::EncodedLineIndex;
pub use lines::EncodedLines;
pub use mapped::{MappedFile, PrivateCopy};
pub use segment::encoded::EncodedSegmenter;
pub use segment::{BlockRange, Segmenter};
pub use spool::{Spool, SpoolId, SpoolStore, Spooled, enlarge_pipe};
pub use store::{ByteStore, FileStore, MemStore};
