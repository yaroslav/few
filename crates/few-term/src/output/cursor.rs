//! Cursor motion chosen by byte cost.

use crate::seq::{csi_len, push_csi};

/// Appends the shortest sequence that moves the cursor from `from` to `to`
/// (`(x, y)`, 0-based), or nothing when it is already there. `from: None`
/// means the position is unknown.
///
/// Candidates: CUP `ESC[{y+1};{x+1}H` always; on the same row CUF `ESC[{n}C`
/// or CUB `ESC[{n}D`, and `\r` for column 0. Ties go to CUP.
pub fn move_to(from: Option<(u16, u16)>, to: (u16, u16), out: &mut Vec<u8>) {
    if from == Some(to) {
        return;
    }
    let (x, y) = (u32::from(to.0), u32::from(to.1));
    if let Some((fx, fy)) = from
        && fy == to.1
    {
        if x == 0 {
            out.push(b'\r');
            return;
        }
        let fx = u32::from(fx);
        let (n, final_byte) = if x > fx {
            (x - fx, b'C')
        } else {
            (fx - x, b'D')
        };
        if csi_len(&[n]) < csi_len(&[y + 1, x + 1]) {
            push_csi(out, [n], final_byte);
            return;
        }
    }
    push_csi(out, [y + 1, x + 1], b'H');
}
