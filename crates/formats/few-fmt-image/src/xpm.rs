//! XPM files: a picture written as C source, or as plain lines (XPM2).
//!
//! The picture is a list of strings: the size, the colours (what each
//! character or few characters of a pixel stand for), then a string for each
//! row of pixels. Colours come as `#RGB` in 1 to 4 hex digits a channel, as
//! `None` (transparent) or as one of X11's colour names.

mod names;

use std::borrow::Cow;

use few_doc::ImageError;

use crate::bytes::Bytes;
use crate::raster::{
    Decoded, Header, RGBA_BYTES, cut_short, damaged, over_limits, read_text,
};
use crate::source::too_large;

/// The most characters a pixel may take.
const MAX_CHARS_PER_PIXEL: usize = 4;

/// The first string of the picture: its size and its colours.
struct Values {
    width: u32,
    height: u32,
    colours: usize,
    chars_per_pixel: usize,
}

impl Values {
    fn parse(line: &[u8]) -> Result<Values, ImageError> {
        let mut numbers = line
            .split(u8::is_ascii_whitespace)
            .filter(|w| !w.is_empty())
            .map(|w| std::str::from_utf8(w).ok()?.parse::<u32>().ok());
        let mut next = || numbers.next().flatten().ok_or_else(damaged);
        let values = Values {
            width: next()?,
            height: next()?,
            colours: next()? as usize,
            chars_per_pixel: next()? as usize,
        };
        if values.width == 0
            || values.height == 0
            || values.colours == 0
            || values.chars_per_pixel == 0
        {
            return Err(damaged());
        }
        Ok(values)
    }
}

/// The strings of the file, in order: the quoted strings of XPM 3 after the
/// opening brace (comments skipped, escapes undone), or the lines of XPM 2
/// after its first line.
struct Strings<'a> {
    text: &'a [u8],
    at: usize,
    lines: bool,
}

impl<'a> Strings<'a> {
    fn new(text: &'a [u8]) -> Result<Strings<'a>, ImageError> {
        let start = text.len() - text.trim_ascii_start().len();
        if text[start..].starts_with(b"! XPM2") {
            let after = text[start..]
                .iter()
                .position(|&b| b == b'\n')
                .map_or(text.len(), |n| start + n + 1);
            return Ok(Strings {
                text,
                at: after,
                lines: true,
            });
        }
        // The array opens at the first brace outside the comments.
        let mut at = start;
        loop {
            match text.get(at..).ok_or_else(damaged)? {
                [b'{', ..] => break,
                [b'/', b'*', rest @ ..] => {
                    let end = rest
                        .windows(2)
                        .position(|w| w == b"*/")
                        .ok_or_else(damaged)?;
                    at += 2 + end + 2;
                }
                [b'/', b'/', rest @ ..] => {
                    at += 2 + rest
                        .iter()
                        .position(|&b| b == b'\n')
                        .unwrap_or(rest.len());
                }
                [] => return Err(damaged()),
                _ => at += 1,
            }
        }
        Ok(Strings {
            text,
            at: at + 1,
            lines: false,
        })
    }

    fn next_line(&mut self) -> Option<Cow<'a, [u8]>> {
        while self.at < self.text.len() {
            let rest = &self.text[self.at..];
            let end =
                rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
            self.at += (end + 1).min(rest.len());
            let line =
                rest[..end].strip_suffix(b"\r").unwrap_or(&rest[..end]);
            if !line.is_empty() && line[0] != b'!' {
                return Some(Cow::Borrowed(line));
            }
        }
        None
    }

    fn next_quoted(&mut self) -> Option<Cow<'a, [u8]>> {
        let text = self.text;
        loop {
            match *text.get(self.at)? {
                b'"' => {
                    let start = self.at + 1;
                    let mut i = start;
                    let mut escaped = false;
                    loop {
                        match *text.get(i)? {
                            b'\\' => {
                                escaped = true;
                                i += 2;
                            }
                            b'"' => break,
                            _ => i += 1,
                        }
                    }
                    self.at = i + 1;
                    let raw = &text[start..i];
                    return Some(if escaped {
                        Cow::Owned(unescape(raw))
                    } else {
                        Cow::Borrowed(raw)
                    });
                }
                b'/' if text.get(self.at + 1) == Some(&b'*') => {
                    let body = &text[self.at + 2..];
                    let end = body.windows(2).position(|w| w == b"*/")?;
                    self.at += 2 + end + 2;
                }
                b'}' => return None,
                _ => self.at += 1,
            }
        }
    }
}

impl<'a> Iterator for Strings<'a> {
    type Item = Cow<'a, [u8]>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.lines {
            self.next_line()
        } else {
            self.next_quoted()
        }
    }
}

/// A C string's escapes undone: a backslash and the character after it make
/// that character, except for `\n`, `\t` and `\r`.
fn unescape(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut bytes = raw.iter();
    while let Some(&b) = bytes.next() {
        if b != b'\\' {
            out.push(b);
            continue;
        }
        match bytes.next() {
            Some(b'n') => out.push(b'\n'),
            Some(b't') => out.push(b'\t'),
            Some(b'r') => out.push(b'\r'),
            Some(&other) => out.push(other),
            None => {}
        }
    }
    out
}

/// The size from the start of the file.
pub(crate) fn header(head: &[u8]) -> Result<Header, ImageError> {
    let first = Strings::new(head)?.next().ok_or_else(damaged)?;
    let values = Values::parse(&first)?;
    Ok(Header {
        width: values.width,
        height: values.height,
        bytes_per_pixel: RGBA_BYTES,
    })
}

/// The colour a value stands for: `None` is clear.
fn colour(value: &str) -> Result<[u8; 4], ImageError> {
    let invalid = || ImageError(format!("{value:?} is not a colour"));
    if value.eq_ignore_ascii_case("none")
        || value.eq_ignore_ascii_case("background")
    {
        return Ok([0; 4]);
    }
    if let Some(hex) = value.strip_prefix('#') {
        let digits = hex.len() / 3;
        if hex.len() % 3 != 0 || !(1..=4).contains(&digits) || !hex.is_ascii()
        {
            return Err(invalid());
        }
        let mut rgb = [0, 0, 0, 255];
        for (c, part) in hex.as_bytes().chunks(digits).enumerate() {
            let v = u32::from_str_radix(
                std::str::from_utf8(part).map_err(|_| invalid())?,
                16,
            )
            .map_err(|_| invalid())?;
            // Each channel of 4, 8, 12 or 16 bits comes to 8: 4 bits repeat.
            rgb[c] = match digits {
                1 => v * 17,
                2 => v,
                3 => v >> 4,
                _ => v >> 8,
            } as u8;
        }
        return Ok(rgb);
    }
    let name = value.to_ascii_lowercase();
    names::NAMES
        .binary_search_by(|(known, _)| (*known).cmp(name.as_str()))
        .map(|at| {
            let [r, g, b] = names::NAMES[at].1;
            [r, g, b, 255]
        })
        .map_err(|_| {
            ImageError(format!("{value:?} is not a colour name few knows"))
        })
}

/// One colour line: the characters of the pixel, then pairs of a key (`c`
/// for colour, `g`, `g4`, `m` and `s` for the other kinds of display) and
/// its value, which may be several words. Colour is used when there is one,
/// else the others in that order.
fn colour_line(
    line: &[u8],
    chars: usize,
) -> Result<(u32, [u8; 4]), ImageError> {
    if line.len() <= chars {
        return Err(damaged());
    }
    let (key, rest) = line.split_at(chars);
    let key = key.iter().fold(0u32, |k, &b| k << 8 | u32::from(b));
    let mut values: [Option<String>; 5] = Default::default();
    let mut current = None;
    for word in rest
        .split(u8::is_ascii_whitespace)
        .filter(|w| !w.is_empty())
    {
        let slot = match word {
            b"c" => Some(0),
            b"g" => Some(1),
            b"g4" => Some(2),
            b"m" => Some(3),
            b"s" => Some(4),
            _ => None,
        };
        match (slot, current) {
            (Some(slot), _) => {
                current = Some(slot);
                values[slot] = Some(String::new());
            }
            (None, Some(slot)) => {
                if let Some(value) = values[slot].as_mut() {
                    value.push_str(&String::from_utf8_lossy(word));
                }
            }
            (None, None) => return Err(damaged()),
        }
    }
    let value = values.iter().flatten().next().ok_or_else(damaged)?;
    Ok((key, colour(value)?))
}

/// Reads the picture of the file in `bytes`.
pub(crate) fn decode(bytes: &Bytes) -> Result<Decoded, ImageError> {
    let text = read_text(bytes)?;
    let mut strings = Strings::new(&text)?;
    let values = Values::parse(&strings.next().ok_or_else(damaged)?)?;
    let (w, h, chars) = (
        values.width as usize,
        values.height as usize,
        values.chars_per_pixel,
    );
    if over_limits(values.width, values.height, RGBA_BYTES) {
        return Err(too_large());
    }
    if chars > MAX_CHARS_PER_PIXEL {
        return Err(ImageError(
            "XPM pictures with more than 4 characters a pixel can't be shown"
                .to_owned(),
        ));
    }
    // The pixels alone take this many bytes: refused from the file's size
    // before the picture is allocated.
    if (w as u64) * (h as u64) * (chars as u64) > text.len() as u64 {
        return Err(cut_short());
    }

    let mut table = Vec::new();
    for _ in 0..values.colours {
        let line = strings.next().ok_or_else(cut_short)?;
        table.push(colour_line(&line, chars)?);
    }
    // The first line of a key stands.
    table.sort_by_key(|&(key, _)| key);
    table.dedup_by_key(|&mut (key, _)| key);

    let mut pixels = Vec::with_capacity(w * h * 4);
    for _ in 0..h {
        let row = strings.next().ok_or_else(cut_short)?;
        let row = row.get(..w * chars).ok_or_else(damaged)?;
        for key in row.chunks_exact(chars) {
            let key = key.iter().fold(0u32, |k, &b| k << 8 | u32::from(b));
            let at = table
                .binary_search_by_key(&key, |&(key, _)| key)
                .map_err(|_| damaged())?;
            pixels.extend_from_slice(&table[at].1);
        }
    }
    Ok(Decoded {
        width: values.width,
        height: values.height,
        pixels,
    })
}
