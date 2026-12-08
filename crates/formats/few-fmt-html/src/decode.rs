//! A page's bytes decoded as browsers decide, handed on in pieces so that no
//! decoded copy of the page is held.

use encoding_rs::{
    Encoding, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1252, X_USER_DEFINED,
};

/// The bytes decoded at a time.
const PIECE: usize = 1 << 20;

/// How far into a page its `<meta>` is looked for.
const PRESCAN: usize = 1024;

/// How a page's encoding was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    /// Its byte order mark.
    Bom,
    /// Its `<meta charset>`, or the `http-equiv` form.
    Meta,
    /// Its XML declaration's `encoding`.
    XmlDeclaration,
    /// Nothing says: all of its bytes read as UTF-8.
    Utf8,
    /// Nothing says, and its bytes are no UTF-8: windows-1252, as browsers
    /// fall back.
    Fallback,
}

/// Finding a page's encoding.
pub struct Charset;

impl Charset {
    /// The encoding a page's `bytes` are in, and how it was found, as a
    /// browser decides with nothing from the network: a byte order mark; else
    /// an XML declaration's `encoding`; else a `<meta charset>` (or its
    /// `http-equiv` form) in the first 1024 bytes, a UTF-16 label there
    /// meaning UTF-8 and `x-user-defined` windows-1252; else UTF-8 when every
    /// byte reads as UTF-8; else windows-1252.
    #[must_use]
    pub fn find(bytes: &[u8]) -> (&'static Encoding, Found) {
        if let Some((encoding, _)) = Encoding::for_bom(bytes) {
            return (encoding, Found::Bom);
        }
        let head = &bytes[..bytes.len().min(PRESCAN)];
        if let Some(encoding) = xml_declaration(head) {
            return (ascii_compatible(encoding), Found::XmlDeclaration);
        }
        if let Some(encoding) = prescan(head) {
            return (ascii_compatible(encoding), Found::Meta);
        }
        if Encoding::utf8_valid_up_to(bytes) == bytes.len() {
            (UTF_8, Found::Utf8)
        } else {
            (WINDOWS_1252, Found::Fallback)
        }
    }
}

/// A label found in the page's own ASCII bytes can't mean UTF-16; and
/// `x-user-defined` means windows-1252 to a page.
fn ascii_compatible(encoding: &'static Encoding) -> &'static Encoding {
    if encoding == UTF_16BE || encoding == UTF_16LE {
        UTF_8
    } else if encoding == X_USER_DEFINED {
        WINDOWS_1252
    } else {
        encoding
    }
}

/// Hands `bytes`, decoded from `encoding` (a byte order mark of it left out),
/// to `each` a piece at a time, every piece whole characters, through one
/// buffer reused.
pub(crate) fn decode_pieces(
    bytes: &[u8],
    encoding: &'static Encoding,
    mut each: impl FnMut(&str),
) {
    let mut decoder = encoding.new_decoder_with_bom_removal();
    let mut out = String::new();
    let mut chunks = bytes.chunks(PIECE).peekable();
    while let Some(chunk) = chunks.next() {
        let last = chunks.peek().is_none();
        out.clear();
        if let Some(most) = decoder.max_utf8_buffer_length(chunk.len()) {
            out.reserve(most);
        }
        // With room for the most it can make, it reads the whole chunk.
        let (_, read, _) = decoder.decode_to_string(chunk, &mut out, last);
        debug_assert_eq!(read, chunk.len());
        if !out.is_empty() {
            each(&out);
        }
    }
}

/// The encoding an XML declaration at the very start of `head` names.
fn xml_declaration(head: &[u8]) -> Option<&'static Encoding> {
    let rest = head.strip_prefix(b"<?xml")?;
    if !rest.first().is_some_and(u8::is_ascii_whitespace) {
        return None;
    }
    let end = rest.windows(2).position(|w| w == b"?>")?;
    let declaration = &rest[..end];
    let at = declaration
        .windows(b"encoding".len())
        .position(|w| w == b"encoding")?;
    let rest = trim(&declaration[at + b"encoding".len()..]);
    let rest = trim(rest.strip_prefix(b"=")?);
    let (&quote, value) = rest.split_first()?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let end = value.iter().position(|&b| b == quote)?;
    Encoding::for_label(&value[..end])
}

fn trim(bytes: &[u8]) -> &[u8] {
    let skip = bytes.iter().take_while(|b| is_space(**b)).count();
    &bytes[skip..]
}

/// HTML's white space between attributes.
fn is_space(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | b'\x0C' | b'\r' | b' ')
}

/// The HTML standard's prescan of `head` for a `<meta>` naming an encoding.
fn prescan(head: &[u8]) -> Option<&'static Encoding> {
    let mut at = 0;
    while at < head.len() {
        let rest = &head[at..];
        if rest.starts_with(b"<!--") {
            // `<!-->` closes at once, as `<!--->` does.
            let end = rest[2..].windows(3).position(|w| w == b"-->")?;
            at += 2 + end + 3;
        } else if rest.len() > 6
            && rest[..5].eq_ignore_ascii_case(b"<meta")
            && (is_space(rest[5]) || rest[5] == b'/')
        {
            at += 5;
            if let Some(encoding) = meta(head, &mut at) {
                return Some(encoding);
            }
        } else if rest.len() > 1
            && (rest[1].is_ascii_alphabetic()
                || rest[1] == b'/'
                    && rest.get(2).is_some_and(u8::is_ascii_alphabetic))
            && rest[0] == b'<'
        {
            // A tag: its name, then its attributes, all passed over.
            at += rest[1..]
                .iter()
                .position(|&b| is_space(b) || b == b'>')
                .map_or(rest.len(), |p| p + 1);
            while attribute(head, &mut at).is_some() {}
        } else if rest.starts_with(b"<!")
            || rest.starts_with(b"</")
            || rest.starts_with(b"<?")
        {
            at += rest
                .iter()
                .position(|&b| b == b'>')
                .map_or(rest.len(), |p| p + 1);
        } else {
            at += 1;
        }
    }
    None
}

/// A `<meta>` element's attributes, from `at` just past its name: the
/// encoding it names, if it names one as the standard counts it.
fn meta(head: &[u8], at: &mut usize) -> Option<&'static Encoding> {
    let mut seen: Vec<Vec<u8>> = Vec::new();
    let mut pragma = false;
    // Whether `http-equiv` must say `content-type` for the encoding to count.
    let mut need_pragma = None;
    let mut charset = None;
    while let Some((name, value)) = attribute(head, at) {
        if seen.contains(&name) {
            continue;
        }
        match name.as_slice() {
            b"http-equiv" if value == b"content-type" => pragma = true,
            b"content" if charset.is_none() => {
                if let Some(found) = charset_in_content(&value) {
                    charset = Encoding::for_label(found);
                    need_pragma = Some(true);
                }
            }
            b"charset" if charset.is_none() => {
                charset = Encoding::for_label(&value);
                need_pragma = Some(false);
            }
            _ => {}
        }
        seen.push(name);
    }
    match need_pragma {
        Some(true) if !pragma => None,
        Some(_) => charset,
        None => None,
    }
}

/// The standard's "get an attribute": the next attribute's name and value,
/// lowercased, from `at`, which it moves past them; `None` at the tag's end.
fn attribute(head: &[u8], at: &mut usize) -> Option<(Vec<u8>, Vec<u8>)> {
    let byte = |i: usize| head.get(i).copied();
    while byte(*at).is_some_and(|b| is_space(b) || b == b'/') {
        *at += 1;
    }
    if byte(*at)? == b'>' {
        return None;
    }
    let mut name = Vec::new();
    loop {
        let b = byte(*at)?;
        match b {
            b'=' if !name.is_empty() => {
                *at += 1;
                break;
            }
            _ if is_space(b) => {
                while byte(*at).is_some_and(is_space) {
                    *at += 1;
                }
                if byte(*at)? != b'=' {
                    return Some((name, Vec::new()));
                }
                *at += 1;
                break;
            }
            b'/' | b'>' => return Some((name, Vec::new())),
            _ => {
                name.push(b.to_ascii_lowercase());
                *at += 1;
            }
        }
    }
    while byte(*at).is_some_and(is_space) {
        *at += 1;
    }
    let mut value = Vec::new();
    match byte(*at)? {
        quote @ (b'"' | b'\'') => {
            *at += 1;
            loop {
                let b = byte(*at)?;
                *at += 1;
                if b == quote {
                    return Some((name, value));
                }
                value.push(b.to_ascii_lowercase());
            }
        }
        b'>' => Some((name, value)),
        _ => {
            while let Some(b) = byte(*at) {
                if is_space(b) || b == b'>' {
                    break;
                }
                value.push(b.to_ascii_lowercase());
                *at += 1;
            }
            Some((name, value))
        }
    }
}

/// The standard's "extract a character encoding from a meta element": the
/// label after `charset=` in a `content` value.
fn charset_in_content(content: &[u8]) -> Option<&[u8]> {
    let mut rest = content;
    loop {
        let at = rest.windows(7).position(|w| w == b"charset")?;
        rest = trim(&rest[at + 7..]);
        if let Some(after) = rest.strip_prefix(b"=") {
            rest = trim(after);
            break;
        }
    }
    match rest.first()? {
        &quote @ (b'"' | b'\'') => {
            let end = rest[1..].iter().position(|&b| b == quote)?;
            Some(&rest[1..1 + end])
        }
        _ => {
            let end = rest
                .iter()
                .position(|&b| is_space(b) || b == b';')
                .unwrap_or(rest.len());
            (end > 0).then_some(&rest[..end])
        }
    }
}
