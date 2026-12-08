//! A KF8 book laid out fixed (EXTH 122 `true`) whose every part is a page of
//! pictures: a comic, as an EPUB laid out so is one. Its pages are the
//! pictures its parts name, found as an EPUB's are (see [`pictures_on`]),
//! each with the size its page gives it, read from the book's picture
//! records; it pairs them by their shapes, as it says nothing of where its
//! pages sit, and reads right to left when its EXTH 527 says `rtl`.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use few_doc::book::UnitPlace;
use few_doc::{Heading, HeadingAt};
use few_fmt_html::parse_package;
use few_stream::HeldBytes;

use super::kf8::Kf8;
use super::markup::{Target, kindle_number};
use super::pdb::Pdb;
use super::{Listed, Meta};
use crate::comic::{
    ArchivedFile, ComicError, FixedBook, PictureArchive, Ready, Size,
};
use crate::epub::{MAX_UNITS, pictures_on};

/// The pictures a KF8 part's page names, by their numbers, each with the size
/// the page gives it.
pub(super) type Pictures = Vec<(u32, Option<Size>)>;

/// A comic's pictures as the book keeps them: each one's number and its
/// record's bytes.
pub(super) type PictureRecords = Vec<(u32, Range<usize>)>;

/// The pictures part `rebuilt`'s page names; none when it names none.
pub(super) fn pictures_of(rebuilt: &[u8]) -> Pictures {
    let tree = parse_package(rebuilt);
    pictures_on(&tree, |href| {
        kindle_number(href.as_bytes(), b"kindle:embed:")
    })
}

/// The comic a book laid out fixed makes of `pages` (each part's pictures, in
/// reading order), its pictures counted from record `first_image` of `pdb`:
/// its contents `listed` at each entry's part's first picture, what it says
/// of itself `meta`. `None` when a picture it names is not in the book, or
/// past [`MAX_UNITS`] pictures: it reads as text.
pub(super) fn book(
    pdb: &Pdb,
    first_image: u32,
    pages: &[Pictures],
    (kf8, listed): (&Kf8, &[Listed]),
    meta: &Meta,
    right_to_left: bool,
) -> Option<(FixedBook, PictureRecords)> {
    // Each picture once, as a file of the comic's, in the order the pages
    // name them.
    let mut files: PictureRecords = Vec::new();
    let mut file_of: HashMap<u32, usize> = HashMap::new();
    let (mut shown, mut sizes, mut firsts) =
        (Vec::new(), Vec::new(), Vec::new());
    for page in pages {
        firsts.push(shown.len() as u32);
        for &(number, size) in page {
            let file = match file_of.get(&number) {
                Some(&file) => file,
                None => {
                    let record =
                        first_image.checked_add(number.checked_sub(1)?)?;
                    files.push((number, pdb.range(record as usize)?));
                    file_of.insert(number, files.len() - 1);
                    files.len() - 1
                }
            };
            shown.push(file);
            sizes.push(size);
        }
        if shown.len() > MAX_UNITS {
            return None;
        }
    }
    let mut contents: Vec<Heading> = listed
        .iter()
        .filter_map(|entry| {
            let Target::Pos { fragment, offset } = entry.to else {
                return None;
            };
            let (part, _) = kf8.target(fragment, offset)?;
            Some(Heading {
                level: entry.level,
                at: HeadingAt::Unit(UnitPlace {
                    unit: *firsts.get(part as usize)?,
                    y: 0.0,
                }),
                title: entry.title.clone(),
            })
        })
        .collect();
    contents.sort_by_key(|heading| match heading.at {
        HeadingAt::Unit(place) => place.unit,
        HeadingAt::Text(_) => 0,
    });
    let book = FixedBook {
        pages: shown,
        sizes,
        pairs: None,
        right_to_left,
        format: "AZW3".to_owned(),
        title: meta.title.clone(),
        authors: meta.authors.clone(),
        language: meta.language.clone(),
        publisher: meta.publisher.clone(),
        series: None,
        contents: (!contents.is_empty()).then(|| Arc::from(contents)),
        in_place: false,
        len: 0,
        name: String::new(),
    };
    Some((book, files))
}

/// A MOBI's picture records, as a comic reads its pages: each record whole,
/// lent from the book's bytes.
pub(super) struct Records {
    held: Arc<HeldBytes>,
    ranges: Box<[Range<usize>]>,
    files: Box<[ArchivedFile]>,
}

impl Records {
    /// The records of `held` that `files` name (each picture's number and its
    /// record's bytes).
    pub(super) fn new(
        held: Arc<HeldBytes>,
        files: PictureRecords,
    ) -> Records {
        let listed = (files.iter())
            .map(|(number, range)| ArchivedFile {
                name: format!("embed/{number}").into(),
                size: range.len() as u64,
            })
            .collect();
        Records {
            held,
            ranges: files.into_iter().map(|(_, range)| range).collect(),
            files: listed,
        }
    }

    /// File `i`'s bytes, at most `n` of them.
    fn bytes(&self, i: usize, n: u64) -> Result<&[u8], ComicError> {
        let range = self.ranges.get(i).ok_or(ComicError::Damaged)?;
        let end = range
            .start
            .saturating_add(usize::try_from(n).unwrap_or(usize::MAX))
            .min(range.end);
        (self.held.bytes())
            .get(range.start..end)
            .ok_or(ComicError::Damaged)
    }
}

impl PictureArchive for Records {
    fn files(&self) -> &[ArchivedFile] {
        &self.files
    }

    fn head(&self, i: usize, n: u64) -> Result<Vec<u8>, ComicError> {
        self.bytes(i, n).map(<[u8]>::to_vec)
    }

    fn read(&self, i: usize, most: u64) -> Result<Arc<[u8]>, ComicError> {
        let size = self.files.get(i).ok_or(ComicError::Damaged)?.size;
        if size > most {
            return Err(ComicError::TooLarge);
        }
        self.bytes(i, size).map(Arc::from)
    }

    fn ready(&self, _: usize) -> Ready {
        Ready::Now
    }
}
