//! The escape sequences the pager writes, and the encoder for CSI sequences
//! with numeric parameters.

/// Resets the graphic rendition: default colours, no modifiers.
pub const SGR_RESET: &[u8] = b"\x1b[0m";
/// Erases from the cursor to the end of its line, in the current background.
pub const ERASE_TO_EOL: &[u8] = b"\x1b[K";
/// Hides the cursor.
pub const HIDE_CURSOR: &[u8] = b"\x1b[?25l";
/// Shows the cursor.
pub const SHOW_CURSOR: &[u8] = b"\x1b[?25h";
/// Asks for the terminal's primary device attributes (DA1), answered with
/// [`Reply::DeviceAttributes`](crate::Reply::DeviceAttributes). Every
/// terminal answers it, and in order, so its answer also says that the
/// queries sent before it have been answered.
pub const DEVICE_ATTRIBUTES_QUERY: &[u8] = b"\x1b[c";
/// Asks for the terminal's name and version (XTVERSION), answered with
/// [`Reply::XtVersion`](crate::Reply::XtVersion), such as `kitty(0.35.2)`
/// or `ghostty 1.1.3`; terminals that don't know it say nothing.
pub const XTVERSION_QUERY: &[u8] = b"\x1b[>q";
/// Asks for the size of a cell in pixels, answered with
/// [`Reply::CellSize`](crate::Reply::CellSize).
pub const CELL_SIZE_QUERY: &[u8] = b"\x1b[16t";
/// Makes the whole screen the scroll region again (and homes the cursor).
pub(crate) const RESET_SCROLL_REGION: &[u8] = b"\x1b[r";

/// Appends `ESC [`, `params` in decimal separated by `;`, then `final_byte`.
// Generic, so it is instantiated in each caller anyway. An `#[inline]` hint
// grows the cursor motion until it no longer inlines into the per-glyph
// draw, which slows full redraws by about 2 %.
pub(crate) fn push_csi(
    out: &mut Vec<u8>,
    params: impl IntoIterator<Item = u32>,
    final_byte: u8,
) {
    out.extend_from_slice(b"\x1b[");
    let mut params = params.into_iter();
    if let Some(first) = params.next() {
        push_decimal(out, first);
        for p in params {
            out.push(b';');
            push_decimal(out, p);
        }
    }
    out.push(final_byte);
}

/// The number of bytes [`push_csi`] appends for `params`.
#[inline]
pub(crate) fn csi_len(params: &[u32]) -> usize {
    let digits: usize = params.iter().map(|&p| decimal_len(p)).sum();
    3 + digits + params.len().saturating_sub(1)
}

/// Appends `n` in decimal.
pub(crate) fn push_decimal(out: &mut Vec<u8>, mut n: u32) {
    let mut digits = [0u8; 10];
    let mut i = digits.len();
    loop {
        i -= 1;
        digits[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    out.extend_from_slice(&digits[i..]);
}

/// Number of decimal digits of `n`.
fn decimal_len(n: u32) -> usize {
    n.checked_ilog10().map_or(1, |d| d as usize + 1)
}
