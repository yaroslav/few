/// Wraps sequences so tmux passes them through to the outer terminal: each
/// escape string (up to and including its `ESC \`) is enclosed on its own
/// in a `tmux;` device control string, every ESC inside doubled, so none
/// grows past what tmux holds of one sequence; what follows the last string
/// is wrapped as one. Nothing comes of nothing.
pub fn tmux_wrap(seqs: &[u8]) -> Vec<u8> {
    let pieces = seqs.windows(2).filter(|w| w == b"\x1b\\").count() + 1;
    let mut out = Vec::with_capacity(seqs.len() + pieces * 16);
    let mut rest = seqs;
    while !rest.is_empty() {
        let end = rest
            .windows(2)
            .position(|w| w == b"\x1b\\")
            .map_or(rest.len(), |at| at + 2);
        let (piece, tail) = rest.split_at(end);
        out.extend_from_slice(b"\x1bPtmux;");
        for &b in piece {
            out.push(b);
            if b == 0x1b {
                out.push(b);
            }
        }
        out.extend_from_slice(b"\x1b\\");
        rest = tail;
    }
    out
}
