//! Books: EPUB, FB2 and MOBI, read as the text of their parts, and comics,
//! read as their pages.
//!
//! - **Detection.** [`is_epub`] tells an EPUB by its first entry, `mimetype`
//!   holding `application/epub+zip`; [`is_book`] any book few reads;
//!   [`may_be_a_book`] tells whether a stream's first bytes may still turn
//!   out one.
//! - **The archive.** [`Archive`] reads a zip archive through the zip crate:
//!   the stored and deflated entries ([`Entry`]) of bytes held whole
//!   ([`Held`], a book's) or read in place from a store ([`InPlace`];
//!   [`ArchiveBytes`] says where they are), within few's bounds
//!   ([`MAX_ENTRIES`], [`MAX_DIRECTORY_BYTES`], [`MAX_NAME_BYTES`],
//!   [`MAX_RATIO`]), and refused with a reason ([`ZipError`]) past them.
//! - **EPUB.** [`EpubFile`] is a book read through few's book layer: its
//!   package (its metadata, its parts in reading order, its contents from its
//!   nav or NCX, its cover) read when it opens, each part ([`ChapterText`])
//!   lowered as a page is when it is first shown; [`BookError`] says why a
//!   book can't be read. A book laid out fixed whose every page is a picture
//!   (a comic, as converters and publishers make them) reads as its pictures
//!   instead, a [`ComicFile`] paired as its pages say they sit
//!   ([`EpubFile::open_book`] gives an [`EpubBook`] of either kind).
//!   [`EpubFormat`] opens one as an [`EpubDocument`], or a comic as a
//!   [`ComicDocument`].
//! - **FB2.** [`Fb2File`] is a FictionBook (told by [`is_fb2`], or in a zip
//!   by [`is_zipped_fb2`]) read through the same layer: its outline found at
//!   open by a scan of its bytes, each part ([`Fb2Part`]) built from its own
//!   elements when it is first shown, its pictures decoded then.
//!   [`Fb2Format`] opens one as an [`Fb2Document`].
//! - **MOBI.** [`MobiFile`] is a MOBI (MOBI 6, KF8 in an AZW3, or both in a
//!   `.mobi`; told by [`is_mobi`]) read through the same layer by few's own
//!   reader of its Palm database: its headers read at open, a locked book
//!   refused before any of its text is, its text read once to find its parts
//!   (PalmDOC, HUFF/CDIC or none, at most [`MAX_TEXT_BYTES`]), each part read
//!   again and lowered as an EPUB's chapter ([`ChapterText`]) when it is
//!   first shown, its pictures from the book's picture records.
//!   [`MobiFormat`] opens one as a [`MobiDocument`].
//! - **Comics.** [`ComicFile`] is a comic book or manga: a zip (CBZ), tar
//!   (CBT) or 7z (CB7) archive of pictures read in place, never held whole,
//!   its pages in the order readers show them, what its `ComicInfo.xml` says
//!   of itself and of its pages, and which way it reads; [`ComicError`] says
//!   why one can't be read (a RAR archive among the reasons). [`ComicFormat`]
//!   opens one as a [`ComicDocument`]: its pages paired into spreads as the
//!   book is printed, each drawn as one picture, paired anew as their sizes
//!   are told; a [`ComicBook`] of pages with no text.

#![warn(missing_docs)]

mod archive;
mod comic;
mod detect;
mod epub;
mod fb2;
mod format;
mod mobi;
mod shared;

pub use archive::bytes::ArchiveBytes;
pub use archive::{
    Archive, Entry, Held, InPlace, MAX_DIRECTORY_BYTES, MAX_ENTRIES,
    MAX_NAME_BYTES, MAX_RATIO, ZipError,
};
pub use comic::{
    ComicBook, ComicDocument, ComicError, ComicFile, ComicFormat,
};
pub use detect::{is_book, is_epub, may_be_a_book};
pub use epub::{
    BookError, ChapterText, EpubBook, EpubFile, MAX_CHAPTER_BYTES, MAX_UNITS,
};
pub use fb2::{
    Fb2Document, Fb2File, Fb2Format, Fb2Part, MAX_BINARY_BYTES, is_fb2,
    is_zipped_fb2,
};
pub use format::{EpubDocument, EpubFormat};
pub use mobi::{
    MAX_TEXT_BYTES, MobiBook, MobiDocument, MobiFile, MobiFormat, is_mobi,
};
