//! Terminal colour queries: the OSC 10/11 request and its replies.

/// Asks the terminal for its default foreground (OSC 10) and background
/// (OSC 11) colours. Replies arrive as [`crate::Reply::Osc`] with the value
/// to pass to [`parse_osc_color`].
pub const COLOR_QUERY: &[u8] = b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\";

/// The longest title written, in characters.
const TITLE_MAX_CHARS: usize = 128;

/// Appends the sequence that sets the terminal's title (OSC 2) to `title`.
/// Control characters (C0, DEL and C1, so nothing in a file name can end the
/// string early or start another sequence) are dropped and the rest is cut to
/// 128 characters.
pub fn title_sequence(title: &str, out: &mut Vec<u8>) {
    out.extend_from_slice(b"\x1b]2;");
    let mut buf = [0; 4];
    for c in title
        .chars()
        .filter(|c| !c.is_control())
        .take(TITLE_MAX_CHARS)
    {
        out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
    }
    out.extend_from_slice(b"\x1b\\");
}

/// Parses an OSC 10/11 colour reply: `rgb:R/G/B` with 1–4 hex digits per
/// channel (scaled to 8 bits), or `#RRGGBB`. Anything else is `None`.
#[must_use]
pub fn parse_osc_color(value: &str) -> Option<(u8, u8, u8)> {
    if let Some(hex) = value.strip_prefix('#') {
        if hex.len() != 6 {
            return None;
        }
        let ch = |i: usize| hex.get(i..i + 2).and_then(channel);
        return Some((ch(0)?, ch(2)?, ch(4)?));
    }
    let mut parts = value.strip_prefix("rgb:")?.split('/');
    let mut next = || parts.next().and_then(channel);
    let rgb = (next()?, next()?, next()?);
    parts.next().is_none().then_some(rgb)
}

/// One channel of 1–4 hex digits, scaled to 8 bits as X11 does.
fn channel(digits: &str) -> Option<u8> {
    if digits.is_empty()
        || digits.len() > 4
        || !digits.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    let v = u16::from_str_radix(digits, 16).ok()?;
    Some(match digits.len() {
        1 => v * 17,
        2 => v,
        3 => v >> 4,
        _ => v >> 8,
    } as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn title(t: &str) -> Vec<u8> {
        let mut o = Vec::new();
        title_sequence(t, &mut o);
        o
    }

    #[test]
    fn osc_colour_replies_table() {
        let accepted = [
            // One digit scales by 17; three drop the low nibble; channels may
            // differ in length, hex digits in either case.
            ("rgb:f/8/0", (255, 136, 0)),
            ("rgb:123/456/789", (0x12, 0x45, 0x78)),
            ("rgb:F/80/0000", (255, 128, 0)),
            ("#FF8000", (255, 128, 0)),
        ];
        for (reply, rgb) in accepted {
            assert_eq!(parse_osc_color(reply), Some(rgb), "{reply:?}");
        }
        for bad in [
            "rgb:ff/ff",
            "rgb:fffff/0/0",
            "rgb:+f/0/0",
            "#fff",
            // Non-ASCII inside a two-digit window of the hash form.
            "#ffé000",
        ] {
            assert_eq!(parse_osc_color(bad), None, "{bad:?}");
        }
    }

    proptest! {
        #[test]
        fn a_title_is_always_one_clean_osc_string(
            t in "\\PC{0,40}|[\\x00-\\x{ff}]{0,200}",
        ) {
            let o = title(&t);
            let s = std::str::from_utf8(&o).expect("valid UTF-8");
            let body = s
                .strip_prefix("\x1b]2;")
                .and_then(|s| s.strip_suffix("\x1b\\"));
            let body = body.expect("framed as OSC 2 ... ST");
            // Every control character (C0, DEL, C1) dropped, the rest kept up
            // to 128.
            let kept: String = t
                .chars()
                .filter(|&c| !matches!(c, '\0'..='\x1f' | '\x7f'..='\u{9f}'))
                .take(128)
                .collect();
            prop_assert_eq!(body, kept);
        }

    }
}
