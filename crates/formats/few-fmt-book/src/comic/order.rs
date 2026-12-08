//! Which files of a comic's archive are its pages, and in what order: its
//! pictures by name, in the order readers show them.

use std::cmp::Ordering;

use super::archives::ArchivedFile;

/// The most pages a comic may have.
pub(crate) const MAX_PAGES: usize = 65_535;

/// The names of the pictures few reads, as files end (any case).
const PICTURES: &[&str] = &[
    "jpg", "jpeg", "jpe", "jfif", "png", "gif", "webp", "avif", "heic",
    "heif", "jxl", "jp2", "j2k", "bmp", "tif", "tiff", "tga", "qoi", "psd",
    "pcx", "svg",
];

/// Whether `name` (a path in an archive) is a file to pass over: anything in
/// a `__MACOSX` folder, and a file whose name starts with a dot (`.DS_Store`,
/// and the AppleDouble `._page.png` macOS adds beside a file, named like a
/// picture).
pub(crate) fn passed_over(name: &str) -> bool {
    let mut parts = name.split('/').filter(|part| !part.is_empty());
    let last = parts.next_back().unwrap_or_default();
    last.starts_with('.') || name.split('/').any(|part| part == "__MACOSX")
}

/// Whether `name` is a picture few reads, by its extension.
fn is_picture(name: &str) -> bool {
    let last = name.rsplit('/').next().unwrap_or_default();
    last.rsplit_once('.').is_some_and(|(_, ext)| {
        PICTURES.iter().any(|p| ext.eq_ignore_ascii_case(p))
    })
}

/// The files of `files` that are pages, in reading order: pictures by name,
/// nothing passed over; ordered by their whole path (folders included), case
/// folded, digit runs compared by value, ties by the path's bytes. `None`
/// past [`MAX_PAGES`].
pub(crate) fn pages_of(files: &[ArchivedFile]) -> Option<Vec<usize>> {
    let pages: Vec<usize> = (0..files.len())
        .filter(|&i| {
            is_picture(&files[i].name) && !passed_over(&files[i].name)
        })
        .collect();
    if pages.len() > MAX_PAGES {
        return None;
    }
    let mut keyed: Vec<(String, usize)> = pages
        .into_iter()
        .map(|i| (files[i].name.to_lowercase(), i))
        .collect();
    keyed.sort_by(|(a, i), (b, j)| {
        match alphanumeric_sort::compare_str(a, b) {
            Ordering::Equal => files[*i].name.cmp(&files[*j].name),
            unequal => unequal,
        }
    });
    Some(keyed.into_iter().map(|(_, i)| i).collect())
}
