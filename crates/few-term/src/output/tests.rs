use super::*;
use crate::{Layer, Picture, Slicer};
use ratatui_core::style::{Color, Modifier, Style};
use std::sync::Arc;

const CLEAR: &[u8] = b"\x1b[r\x1b[0m\x1b[H\x1b[2J";

fn text(w: u16, h: u16, at: &[(u16, u16, &str)]) -> Frame {
    let mut f = Frame::new(w, h);
    for &(x, y, s) in at {
        f.buf.set_string(x, y, s, Style::default());
    }
    f
}

fn styled(f: &mut Frame, x: u16, y: u16, s: &str, style: Style) {
    f.buf.set_string(x, y, s, style);
}

/// `f` with `s` written at `(x, y)` in `style`.
fn with(mut f: Frame, x: u16, y: u16, s: &str, style: Style) -> Frame {
    styled(&mut f, x, y, s, style);
    f
}

fn bold() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}

/// Renders `f` and returns what is inside the synchronized update.
fn render(st: &mut OutputStage, f: &Frame) -> Vec<u8> {
    render_shifted(st, f, None)
}

fn render_shifted(
    st: &mut OutputStage,
    f: &Frame,
    shift: Option<Shift>,
) -> Vec<u8> {
    unsync(&render_raw(st, f, shift))
}

/// Everything `render` appends.
fn render_raw(
    st: &mut OutputStage,
    f: &Frame,
    shift: Option<Shift>,
) -> Vec<u8> {
    let mut out = vec![];
    st.render(f, shift, &mut out);
    out
}

/// The bytes between `SYNC_BEGIN` and `SYNC_END`; panics unless `out` is
/// empty or exactly one non-empty synchronized update.
fn unsync(out: &[u8]) -> Vec<u8> {
    if out.is_empty() {
        return vec![];
    }
    let inner = out
        .strip_prefix(SYNC_BEGIN)
        .and_then(|o| o.strip_suffix(SYNC_END))
        .unwrap_or_else(|| {
            panic!("not one synchronized update: {}", show(out))
        });
    assert!(!inner.is_empty(), "empty synchronized update");
    assert!(
        !contains(inner, SYNC_BEGIN) && !contains(inner, SYNC_END),
        "nested markers: {}",
        show(out)
    );
    inner.to_vec()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn shift(top: u16, bottom: u16, rows: i16) -> Option<Shift> {
    Some(Shift { top, bottom, rows })
}

/// What the stage writes to shift rows `top..bottom` by `rows`.
fn scroll(top: u16, bottom: u16, rows: i16) -> Vec<u8> {
    let line = if rows > 0 { 'M' } else { 'L' };
    format!(
        "\x1b[0m\x1b[{};{bottom}r\x1b[{};1H\x1b[{}{line}\x1b[r",
        top + 1,
        top + 1,
        rows.unsigned_abs()
    )
    .into_bytes()
}

/// A frame with `lines[y]` written at the start of row `y`.
fn lines(w: u16, h: u16, lines: &[&str]) -> Frame {
    let mut f = Frame::new(w, h);
    for (y, s) in lines.iter().enumerate() {
        f.buf.set_string(0, y as u16, s, Style::default());
    }
    f
}

/// The bytes the last of `frames` takes, each rendered in turn by one stage.
fn last_of(frames: &[Frame]) -> Vec<u8> {
    let mut st = OutputStage::new();
    let mut last = vec![];
    for f in frames {
        last = render(&mut st, f);
    }
    last
}

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

fn show(b: &[u8]) -> String {
    String::from_utf8_lossy(b).replace('\x1b', "␛")
}

macro_rules! assert_bytes {
    ($got:expr, $want:expr) => {{
        let (got, want): (&[u8], &[u8]) = (&$got, &$want);
        assert_eq!(show(got), show(want));
    }};
}

/// Asserts that rendering each row's frames in turn ends with that row's
/// bytes for the last frame.
fn assert_last_frames(table: Vec<(Vec<Frame>, Vec<u8>)>) {
    for (i, (frames, want)) in table.into_iter().enumerate() {
        assert_eq!(show(&last_of(&frames)), show(&want), "row {i}");
    }
}

#[test]
fn changed_cells_are_reached_with_the_cheapest_motion_and_sgr() {
    let hi = text(10, 1, &[(0, 0, "hi")]);
    let bold_h = with(hi.clone(), 0, 0, "h", bold());
    let bold_hi = with(bold_h.clone(), 1, 0, "i", bold());
    let colours = with(
        with(
            Frame::new(10, 1),
            0,
            0,
            "a",
            Style::new().fg(Color::Indexed(12)).bg(Color::Rgb(1, 2, 3)),
        ),
        1,
        0,
        "b",
        Style::new().fg(Color::Indexed(200)),
    );
    assert_last_frames(vec![
        // Another row: CUP.
        (
            vec![
                text(10, 2, &[(0, 0, "hi")]),
                text(10, 2, &[(0, 0, "hi"), (5, 1, "x")]),
            ],
            b"\x1b[2;6Hx".to_vec(),
        ),
        // Adjacent changes need one motion; a gap is skipped with CUF.
        (
            vec![
                text(10, 1, &[(0, 0, "hello")]),
                text(10, 1, &[(0, 0, "hEYlo")]),
            ],
            b"\x1b[4DEY".to_vec(),
        ),
        (
            vec![
                text(10, 1, &[(0, 0, "abcdef")]),
                text(10, 1, &[(0, 0, "XbcdeY")]),
            ],
            b"\rX\x1b[4CY".to_vec(),
        ),
        // A style change is one SGR, and the pen persists to the next frame.
        (vec![hi.clone(), bold_h.clone()], b"\r\x1b[1mh".to_vec()),
        (vec![hi.clone(), bold_h, bold_hi], b"i".to_vec()),
        // Back to plain text turns bold off.
        (
            vec![with(Frame::new(10, 1), 0, 0, "hi", bold())],
            cat(&[CLEAR, b"\x1b[1mhi"]),
        ),
        (
            vec![with(Frame::new(10, 1), 0, 0, "hi", bold()), hi],
            b"\r\x1b[22mhi".to_vec(),
        ),
        // Colours.
        (
            vec![colours],
            cat(&[CLEAR, b"\x1b[94;48;2;1;2;3ma\x1b[38;5;200;49mb"]),
        ),
    ]);

    let a = text(10, 2, &[(0, 0, "hi")]);
    let b = text(10, 2, &[(0, 0, "ho")]);
    let mut st = OutputStage::new();
    render(&mut st, &a);
    st.forget_cursor();
    // From right after "hi" a relative move back would do, but the cursor
    // was moved elsewhere: only an absolute move is safe. Nothing redraws.
    assert_bytes!(render(&mut st, &b), &b"\x1b[1;2Ho"[..]);
}

#[test]
fn blank_tails_are_erased_with_csi_k_only_when_cheaper() {
    let blank = |w| Frame::new(w, 1);
    let one = |w, at: &[(u16, u16, &str)]| text(w, 1, at);
    let ab_bold_cdef = with(one(10, &[(0, 0, "ab")]), 2, 0, "cdef", bold());
    let blue_last = with(blank(10), 9, 0, " ", Style::new().bg(Color::Blue));
    let table = vec![
        // A long default-blank tail is erased.
        (
            vec![
                one(20, &[(0, 0, "hello world")]),
                one(20, &[(0, 0, "hello")]),
            ],
            b"\x1b[5D\x1b[K".to_vec(),
        ),
        // The erase uses the default pen: modifiers and colours are reset.
        (
            vec![ab_bold_cdef, one(10, &[(0, 0, "ab")])],
            b"\x1b[4D\x1b[22m\x1b[K".to_vec(),
        ),
        // Up to three blanks are cheaper written, four are not.
        (
            vec![one(10, &[(0, 0, "abc")]), blank(10)],
            b"\r   ".to_vec(),
        ),
        (
            vec![one(10, &[(0, 0, "abcd")]), blank(10)],
            b"\r\x1b[K".to_vec(),
        ),
        // A styled blank ends the tail.
        (
            vec![one(10, &[(0, 0, "abcdefghij")]), blue_last],
            b"\x1b[1;1H         \x1b[44m ".to_vec(),
        ),
        // Only the blank tail is erased, also after a wide glyph.
        (
            vec![one(10, &[(0, 0, "a界xyzw")]), one(10, &[(0, 0, "a界")])],
            b"\x1b[4D\x1b[K".to_vec(),
        ),
    ];
    assert_last_frames(table);
}

#[test]
fn unprintable_symbols_are_written_as_blanks() {
    let red = |f: &mut Frame, x: u16, y: u16, s: &str| {
        f.buf[(x, y)].set_symbol(s).set_bg(Color::Red);
    };
    // ratatui never places a wide glyph in the last column...
    let placed = text(5, 1, &[(4, 0, "界")]);
    assert_eq!(*placed.buf.cell((4, 0)).unwrap(), Cell::default());
    // ...and one forced there shows as a blank.
    let mut forced = Frame::new(5, 2);
    red(&mut forced, 4, 0, "界");
    // Controls, empty and zero-width symbols too.
    let mut controls = Frame::new(7, 1);
    for (x, s) in (0..).zip(["\x1b", "\t", "\n", "\x7f", "\u{9b}", "a\x07"]) {
        red(&mut controls, x, 0, s);
    }
    let mut empty = Frame::new(4, 1);
    for (x, s) in (0..).zip(["", "\u{301}", "\u{200b}"]) {
        red(&mut empty, x, 0, s);
    }
    let mut empty_plain = Frame::new(4, 1);
    empty_plain.buf[(0, 0)].set_symbol("");
    empty_plain.buf[(1, 0)].set_symbol("\u{301}");
    assert_last_frames(vec![
        (vec![placed], CLEAR.to_vec()),
        (vec![forced], cat(&[CLEAR, b"\x1b[4C\x1b[41m "])),
        (vec![controls], cat(&[CLEAR, b"\x1b[41m      "])),
        (vec![empty], cat(&[CLEAR, b"\x1b[41m   "])),
        // Unstyled they are default blanks: nothing to draw.
        (vec![empty_plain], CLEAR.to_vec()),
    ]);
}

// Scroll shifts.

/// Rows `top..top + h` of a document whose line `n` reads `line{n}`.
fn view(w: u16, h: u16, top: u16) -> Frame {
    let mut f = Frame::new(w, h);
    for y in 0..h {
        f.buf
            .set_string(0, y, format!("line{}", top + y), Style::default());
    }
    f
}

/// The bytes that draw `line{first + y}` at the start of each row `y` in
/// `rows`, from an unknown cursor position or another row.
fn fresh_rows(first: u16, rows: std::ops::Range<u16>) -> Vec<u8> {
    rows.map(|y| format!("\x1b[{};1Hline{}", y + 1, first + y))
        .collect::<String>()
        .into_bytes()
}

// Glyphs whose width terminals may disagree on.

// Graphics.

/// `f` carrying `graphics`, each its place and bytes.
fn with_graphics(mut f: Frame, graphics: &[((u16, u16), &[u8])]) -> Frame {
    f.graphics = graphics
        .iter()
        .map(|&(at, bytes)| crate::Graphic {
            at,
            bytes: bytes.into(),
        })
        .collect();
    f
}

#[test]
fn graphics_go_before_the_cells() {
    // Each graphic follows an absolute move to its place; then the pen is
    // reset and the cursor forgotten, and the diff draws the cells.
    let hi = text(10, 3, &[(0, 0, "hi")]);
    let hi_x = with(hi.clone(), 5, 1, "x", bold());
    let two = &[((2, 1), &b"<one>"[..]), ((0, 0), &b"<two>"[..])];
    let mut st = OutputStage::new();
    render(&mut st, &hi);
    assert_bytes!(
        render_raw(&mut st, &with_graphics(hi_x.clone(), two), None),
        cat(&[
            SYNC_BEGIN,
            b"\x1b[2;3H<one>\x1b[1;1H<two>\x1b[0m",
            b"\x1b[2;6H\x1b[1mx",
            SYNC_END,
        ])
    );
    // They belong to the frame that carries them: the same cells again
    // write nothing.
    assert_bytes!(render_raw(&mut st, &hi_x, None), *b"");
    // Graphics are written even when no cell changed, and the cursor is
    // not trusted after them.
    let one = &[((0, 2), &b"<three>"[..])];
    assert_bytes!(
        render_raw(&mut st, &with_graphics(hi_x.clone(), one), None),
        cat(&[SYNC_BEGIN, b"\x1b[3;1H<three>\x1b[0m", SYNC_END])
    );
    assert_bytes!(
        render(&mut st, &with(hi_x.clone(), 6, 1, "y", bold())),
        *b"\x1b[2;7H\x1b[1my"
    );

    // A screen drawn from scratch is cleared first, a shifted one shifted
    // first: graphics land on the screen as it will be.
    assert_bytes!(
        render(&mut OutputStage::new(), &with_graphics(hi.clone(), one)),
        cat(&[CLEAR, b"\x1b[3;1H<three>\x1b[0m", b"\x1b[1;1Hhi"])
    );
    let mut st = OutputStage::new();
    render(&mut st, &view(10, 5, 0));
    assert_bytes!(
        render_shifted(
            &mut st,
            &with_graphics(view(10, 5, 1), one),
            shift(0, 5, 1)
        ),
        cat(&[
            &scroll(0, 5, 1),
            b"\x1b[3;1H<three>\x1b[0m",
            &fresh_rows(1, 4..5),
        ])
    );
}

// Pictures.

/// A slicer that writes what it is asked for, `<COLS;ROWS>`, and keeps
/// each request.
#[derive(Default)]
struct Recorder(std::sync::Mutex<Vec<(Range<u16>, Range<u32>)>>);

impl Slicer for Recorder {
    fn slice(
        &self,
        cols: Range<u16>,
        rows: Range<u32>,
    ) -> std::borrow::Cow<'_, [u8]> {
        let bytes = format!("<{cols:?};{rows:?}>").into_bytes();
        self.0.lock().unwrap().push((cols, rows));
        bytes.into()
    }
}

impl Recorder {
    /// The requests since the last call.
    fn asked(&self) -> Vec<(Range<u16>, Range<u32>)> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

/// `f` showing picture `id` over `area`, its row `first_row` at the top,
/// owning `parts` of it, drawn by `slicer`, kept in the cells.
fn picturing(
    f: Frame,
    place: (u64, Rect, u32),
    parts: &[Rect],
    slicer: &Arc<Recorder>,
) -> Frame {
    pictured(f, Layer::Cells, place, parts, slicer)
}

/// The same, a picture kept over the cells (sixel).
fn overlaid(
    f: Frame,
    place: (u64, Rect, u32),
    parts: &[Rect],
    slicer: &Arc<Recorder>,
) -> Frame {
    pictured(f, Layer::Overlay, place, parts, slicer)
}

fn pictured(
    mut f: Frame,
    layer: Layer,
    (id, area, first_row): (u64, Rect, u32),
    parts: &[Rect],
    slicer: &Arc<Recorder>,
) -> Frame {
    f.pictures.push(Picture {
        id,
        area,
        first_row,
        first_col: 0,
        parts: parts.to_vec(),
        layer,
        slicer: Arc::clone(slicer) as Arc<dyn Slicer>,
    });
    f
}

#[test]
fn a_picture_in_the_cells_is_drawn_after_them_over_the_cells_it_erases() {
    // Picture 1 over columns 5..8 of rows 0 and 1. Its cells are erased with
    // the default pen first (a terminal may keep a cell's text under a
    // picture, showing through where it is transparent), then it is drawn
    // from its top left corner.
    let slicer = Arc::new(Recorder::default());
    let place = (1, Rect::new(5, 0, 3, 2), 0);
    let all = [Rect::new(5, 0, 3, 2)];
    let mut st = OutputStage::new();
    render(
        &mut st,
        &lines(10, 3, &["0123456789", "abcdefghij", "status"]),
    );
    let under = lines(10, 3, &["01234   89", "abcde   ij", "status"]);
    assert_bytes!(
        render(&mut st, &picturing(under.clone(), place, &all, &slicer)),
        *b"\x1b[1;6H\x1b[3X\x1b[2;6H\x1b[3X\x1b[1;6H<0..3;0..2>"
    );
    assert_eq!(slicer.asked(), [(0..3, 0..2)]);
    // Its cells already show it: nothing is written, whatever the frame
    // holds there, and nothing is asked for.
    let marked = lines(10, 3, &["01234XYZ89", "abcde   ij", "status"]);
    assert!(
        render(&mut st, &picturing(marked.clone(), place, &all, &slicer))
            .is_empty()
    );
    assert!(slicer.asked().is_empty());
    // Given back, its cells show what the frame holds, blank or not.
    assert_bytes!(render(&mut st, &marked), *b"\x1b[1;6HXYZ\x1b[2;6H   ");
    assert!(render(&mut st, &marked).is_empty());

    // Its columns, from the one it is shown from, would pass the most a
    // picture can have: the slicer is asked up to there, nothing past it.
    let slicer = Arc::new(Recorder::default());
    let area = Rect::new(5, 0, 3, 2);
    let mut f = picturing(
        lines(10, 3, &["", "", "status"]),
        (1, area, 0),
        &[area],
        &slicer,
    );
    f.pictures[0].first_col = u16::MAX - 1;
    render(&mut OutputStage::new(), &f);
    assert_eq!(slicer.asked(), [(u16::MAX - 1..u16::MAX, 0..2)]);

    // Erasing would wipe the picture's cells.
    let slicer = Arc::new(Recorder::default());
    let place = (1, Rect::new(5, 0, 3, 2), 0);
    let all = [Rect::new(5, 0, 3, 2)];
    let mut st = OutputStage::new();
    let under = lines(14, 3, &["01234   89", "abcde   ijklmn", "status"]);
    render(&mut st, &picturing(under, place, &all, &slicer));
    let blanked = lines(14, 3, &["01234   89", "", "status"]);
    assert_bytes!(
        render(&mut st, &picturing(blanked, place, &all, &slicer)),
        *b"\x1b[2;1H     \x1b[3C\x1b[K"
    );

    // The terminal breaks a wide glyph a picture is drawn over half of: the
    // half left outside is drawn again, before the picture.
    let slicer = Arc::new(Recorder::default());
    let mut st = OutputStage::new();
    render(&mut st, &lines(10, 2, &["ab界"]));
    let area = Rect::new(3, 0, 2, 1);
    let f = picturing(lines(10, 2, &["ab"]), (1, area, 0), &[area], &slicer);
    assert_bytes!(render(&mut st, &f), *b"\x1b[2D \x1b[2X<0..2;0..1>");
    let mut st = OutputStage::new();
    render(&mut st, &lines(10, 2, &["ab界"]));
    let area = Rect::new(1, 0, 2, 1);
    let f = picturing(lines(10, 2, &["ab"]), (1, area, 0), &[area], &slicer);
    assert_bytes!(render(&mut st, &f), *b"\x1b[1D \x1b[3D\x1b[2X<0..2;0..1>");
}

// Pictures kept over the cells (sixel).

#[test]
fn overlay_parts_are_drawn_from_the_left_and_cells_given_back_written_out() {
    // Konsole takes away a picture to the right of where an erase on its
    // rows starts: the part right of a box is drawn after the part left of
    // it, whatever order the frame gives them in.
    let slicer = Arc::new(Recorder::default());
    let area = Rect::new(1, 0, 8, 2);
    let (left, right) = (Rect::new(1, 0, 2, 2), Rect::new(7, 0, 2, 2));
    let page = || lines(10, 3, &["", "", "status"]);
    let mut st = OutputStage::new();
    render(&mut st, &page());
    assert_bytes!(
        render(
            &mut st,
            &overlaid(page(), (1, area, 0), &[right, left], &slicer)
        ),
        cat(&[
            b"\x1b[1;2H\x1b[2X  \x1b[2;2H\x1b[2X  \x1b[1;2H<0..2;0..2>",
            b"\x1b[1;8H\x1b[2X  \x1b[2;8H\x1b[2X  \x1b[1;8H<6..8;0..2>",
        ])
    );

    // Its cells are erased, then written, never erased to the row's end
    // over them: some terminals keep such a picture under an erase.
    let slicer = Arc::new(Recorder::default());
    let area = Rect::new(5, 0, 3, 2);
    let mut st = OutputStage::new();
    let under =
        lines(16, 3, &["01234   89ABCDEF", "abcde   ijklmnop", "status"]);
    render(&mut st, &overlaid(under, (1, area, 0), &[area], &slicer));
    assert_bytes!(
        render(&mut st, &lines(16, 3, &["01234", "abcde", "status"])),
        *b"\x1b[1;6H\x1b[3X\x1b[2;6H\x1b[3X\x1b[1;6H   \x1b[K\x1b[2;6H   \
           \x1b[K"
    );
}
