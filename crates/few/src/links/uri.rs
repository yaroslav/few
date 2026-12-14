//! `file:` URIs: the path few writes into the link of a local file, and
//! the path a `file:` URL in the text carries.

use std::borrow::Cow;
use std::fmt::Write as _;
use std::path::Path;

/// The path of `path` as a URI writes it: its bytes as they are when they
/// are ASCII letters, digits, `- . _ ~` or `/`, and as `%XX` otherwise
/// (on Windows `/C%3A/x`: the drive's colon is written `%3A`).
pub fn encoded_path(path: &Path) -> String {
    let path = path_bytes(path);
    let mut out = String::with_capacity(path.len());
    for &b in path.iter() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// The bytes of `path` as a URI's path holds them.
#[cfg(unix)]
fn path_bytes(path: &Path) -> Cow<'_, [u8]> {
    use std::os::unix::ffi::OsStrExt;
    Cow::Borrowed(path.as_os_str().as_bytes())
}

/// The bytes of `path` as a URI's path holds them: `/` between its parts,
/// and one before a drive (`/C:/x`), as `file:` URIs write Windows paths.
#[cfg(not(unix))]
fn path_bytes(path: &Path) -> Cow<'_, [u8]> {
    let text = path.to_string_lossy();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    let mut out = text.replace('\\', "/");
    if !out.starts_with('/') {
        out.insert(0, '/');
    }
    Cow::Owned(out.into_bytes())
}

/// `s` with each `%XX` (two hex digits, in either case) turned into its
/// byte; a `%` without two hex digits after it stays as it is. `None` when
/// the bytes are not UTF-8.
pub fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let byte = match bytes.get(i..i + 3) {
            Some(&[b'%', high, low]) => {
                hex(high).zip(hex(low)).map(|(h, l)| h << 4 | l)
            }
            _ => None,
        };
        match byte {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// The value of the hex digit `c`.
fn hex(c: u8) -> Option<u8> {
    char::from(c).to_digit(16).map(|d| d as u8)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use proptest::prelude::*;

    use super::*;

    #[cfg(unix)]
    proptest! {
        /// A path written for a URI holds only what a URI may hold as it
        /// is, and comes back whole when the URI's path is decoded.
        #[test]
        fn an_encoded_path_comes_back_when_decoded(
            path in "/[a-zA-Z0-9 %#?~ж./_-]{0,40}",
        ) {
            let written = encoded_path(Path::new(&path));
            prop_assert!(
                written
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric()
                        || b"-._~/%".contains(&b)),
                "{}",
                written
            );
            prop_assert_eq!(percent_decode(&written), Some(path));
        }
    }
}
