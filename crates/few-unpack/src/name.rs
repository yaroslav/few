//! The name a compressed file's bytes would have unpacked.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// Suffixes that only say how a file is compressed: dropped.
const DROPPED: [&str; 9] = [
    "gz", "gzip", "bz2", "bz", "xz", "lzma", "zst", "zstd", "lz4",
];

/// Suffixes of a compressed tar archive: they become `.tar`.
const TARRED: [&str; 7] = ["tgz", "taz", "tbz", "tbz2", "tb2", "txz", "tzst"];

/// The name a compressed file's bytes would have uncompressed, for detection:
/// `notes.md.gz` → `notes.md`, `x.tgz` → `x.tar`, any case; a name without a
/// known suffix as it is.
#[must_use]
pub fn inner_name(path: &Path) -> PathBuf {
    let Some(suffix) = path.extension().and_then(OsStr::to_str) else {
        return path.to_path_buf();
    };
    let is = |list: &[&str]| {
        list.iter().any(|known| suffix.eq_ignore_ascii_case(known))
    };
    if is(&DROPPED) {
        path.with_extension("")
    } else if is(&TARRED) {
        path.with_extension("tar")
    } else {
        path.to_path_buf()
    }
}
