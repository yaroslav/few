//! Compressed bytes unpacked as they are read: gzip, bzip2, xz, lzma, zstd
//! and lz4.
//!
//! - **Signatures.** [`Compression::sniff`] tells how bytes are compressed
//!   from the first of them, never from a name, so files and pipes alike;
//!   [`inner_name`] is the name a compressed file's bytes would have unpacked
//!   (`notes.md.gz` → `notes.md`), for telling what is inside.
//! - **Decoders.** An [`Unpacker`] reads the bytes inside a compressed source
//!   as it is read from, members and frames one after another; bytes after
//!   the last that start no other (zeros, trailing garbage) are passed over.
//!   [`Sniffing`] unpacks a stream whose first bytes say it is compressed and
//!   passes any other on unchanged. [`Unpacking`] is what either tells
//!   whoever shows the bytes: the compression found and the compressed bytes
//!   taken.
//! - **Why a stream stopped.** A decoder's error is worded for people: `the
//!   gzip data is cut short`, `the gzip data is damaged`, or `the zstd data
//!   needs too much memory` (a dictionary or window past the limits); the
//!   source's own errors pass through as they are, and a decoder's panic is
//!   caught and said as damage.
//!
//! It does no I/O of its own: it reads only the source it is given.
#![warn(missing_docs)]

mod decoders;
mod name;
mod signature;
mod sniffing;
mod unpacker;

pub use name::inner_name;
pub use signature::{Compression, MOST_SNIFFED, Sniff};
pub use sniffing::Sniffing;
pub use unpacker::{Unpacker, Unpacking};

// Both readers are read on a thread of their own (the spool's).
const _: () = {
    const fn sent<T: Send>() {}
    sent::<Unpacker<std::fs::File>>();
    sent::<Sniffing<std::fs::File>>();
};
