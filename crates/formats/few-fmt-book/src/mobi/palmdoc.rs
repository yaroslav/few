//! PalmDOC's LZ77, the packing most MOBI text records have: each byte read is
//! a byte of text (0, and 9 to 127), a count of bytes to copy as they are (1
//! to 8), a space and a letter (192 to 255: the letter with its top bit set),
//! or the first of two holding a distance back in the record's text (11 bits)
//! and a length (3 to 10) to copy from there.

/// `data`, a text record packed with PalmDOC's LZ77, unpacked onto `out`,
/// `most` bytes of text at most: `None` for a record that is damaged (cut
/// short, a copy reaching back past the record's start, or more text than
/// `most`), what it unpacked so far left on `out`.
pub(crate) fn unpack(
    data: &[u8],
    out: &mut Vec<u8>,
    most: usize,
) -> Option<()> {
    let start = out.len();
    let mut at = 0;
    while let Some(&byte) = data.get(at) {
        at += 1;
        match byte {
            1..=8 => {
                let run = data.get(at..at + usize::from(byte))?;
                (out.len() - start + run.len() <= most).then_some(())?;
                out.extend_from_slice(run);
                at += run.len();
            }
            0 | 9..=0x7F => {
                (out.len() - start < most).then_some(())?;
                out.push(byte);
            }
            0xC0..=0xFF => {
                (out.len() - start + 2 <= most).then_some(())?;
                out.extend_from_slice(&[b' ', byte ^ 0x80]);
            }
            0x80..=0xBF => {
                let pair = u16::from_be_bytes([byte, *data.get(at)?]);
                at += 1;
                let distance = usize::from(pair >> 3 & 0x7FF);
                let length = usize::from(pair & 7) + 3;
                let text = out.len() - start;
                (distance > 0 && distance <= text && text + length <= most)
                    .then_some(())?;
                // A copy may run into the bytes it makes: one at a time.
                for _ in 0..length {
                    out.push(out[out.len() - distance]);
                }
            }
        }
    }
    Some(())
}
