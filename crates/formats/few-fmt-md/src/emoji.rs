//! Emoji shortcodes (`:tada:`) as GitHub reads them: `:`, one or more of `a–z
//! 0–9 _ + -`, `:`, a name GitHub knows; an unknown name is text, read on
//! from its second `:`.

use std::borrow::Cow;

/// `text` with its shortcodes as their emoji; `text` itself when it holds
/// none.
pub(crate) fn emojified(text: &str) -> Cow<'_, str> {
    let bytes = text.as_bytes();
    let mut out: Option<String> = None;
    // Copied to `out` up to here; looked at up to `from`.
    let mut copied = 0;
    let mut from = 0;
    while let Some(colon) =
        memchr::memchr(b':', &bytes[from..]).map(|i| from + i)
    {
        let name_end = colon
            + 1
            + bytes[colon + 1..]
                .iter()
                .take_while(|&&b| is_name(b))
                .count();
        if name_end == colon + 1 || bytes.get(name_end) != Some(&b':') {
            from = name_end.max(colon + 1);
            continue;
        }
        match gh_emoji::get(&text[colon + 1..name_end]) {
            Some(emoji) => {
                let out = out
                    .get_or_insert_with(|| String::with_capacity(text.len()));
                out.push_str(&text[copied..colon]);
                out.push_str(emoji);
                copied = name_end + 1;
                from = copied;
            }
            // Not a name: the text goes on from its second colon.
            None => from = name_end,
        }
    }
    match out {
        Some(mut out) => {
            out.push_str(&text[copied..]);
            Cow::Owned(out)
        }
        None => Cow::Borrowed(text),
    }
}

/// Whether `byte` may be in a shortcode's name.
fn is_name(byte: u8) -> bool {
    byte.is_ascii_lowercase()
        || byte.is_ascii_digit()
        || matches!(byte, b'_' | b'+' | b'-')
}
