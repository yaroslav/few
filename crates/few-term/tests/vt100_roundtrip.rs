//! Differential tests: replay the output stage's bytes into an in-memory
//! terminal (`vt100`) and check the screen equals the frame we meant to draw.

use std::borrow::Cow;
use std::num::NonZeroU16;
use std::ops::Range;
use std::sync::{Arc, Mutex};

use few_term::{
    Frame, Layer, OutputStage, Picture, SYNC_BEGIN, SYNC_END, Shift, Slicer,
};
use proptest::prelude::*;
use ratatui_core::buffer::CellWidth;
use ratatui_core::layout::{Position, Rect};
use ratatui_core::style::{Color, Modifier, Style};

const SYMBOLS: [&str; 4] = ["a", "b", " ", "界"];
/// Non-ASCII glyphs: East-Asian-ambiguous ones (trusted to take one column),
/// graphemes of several code points (after which the cursor is forgotten)
/// and image placeholders (trusted to take one column).
const EXOTIC: [&str; 7] = [
    "a",
    " ",
    "界",
    "─",
    "e\u{301}",
    "a\u{200d}",
    "\u{10EEEE}\u{0305}\u{030D}",
];
const COLOURS: [Color; 4] = [
    Color::Reset,
    Color::Indexed(1),
    Color::Indexed(12),
    Color::Rgb(1, 2, 3),
];
const MODIFIERS: [Modifier; 4] = [
    Modifier::BOLD,
    Modifier::ITALIC,
    Modifier::UNDERLINED,
    Modifier::REVERSED,
];

/// A colour of [`COLOURS`] as vt100 tells it.
fn to_vt(c: Color) -> vt100::Color {
    match c {
        Color::Indexed(i) => vt100::Color::Idx(i),
        Color::Rgb(r, g, b) => vt100::Color::Rgb(r, g, b),
        _ => vt100::Color::Default,
    }
}

/// A side of a vt100 screen, which is never 0 cells long.
fn side(cells: u16) -> NonZeroU16 {
    NonZeroU16::new(cells).expect("a screen has rows and columns")
}

/// Asserts the emulator shows `f`.
///
/// ratatui 0.1.2 resets the cell covered by a wide grapheme to an ordinary
/// blank (`symbol()` is `" "`, never `""`), so coverage is derived from the
/// previous glyph's width, as the output stage does. A symbol that is a
/// control, has no width, or is wide but starts in the last column shows as
/// one blank column. vt100 reports a never-written or erased cell as `""` and
/// a written space as `" "`; both are a blank.
fn assert_screen_eq(p: &vt100::Parser, f: &Frame) {
    let screen = p.screen();
    let (rows, cols) = screen.size();
    assert_eq!(
        (rows.get(), cols.get()),
        (f.height(), f.width()),
        "emulator size"
    );
    for y in 0..f.height() {
        assert_row_eq_but(screen, y, f, y, &[]);
    }
}

/// Asserts emulator row `sy` shows row `y` of `f` (see `assert_screen_eq`),
/// except for the cells in `owned`: a picture's, for the caller to check.
fn assert_row_eq_but(
    screen: &vt100::Screen,
    sy: u16,
    f: &Frame,
    y: u16,
    owned: &[Rect],
) {
    let mut covered_until = 0;
    for x in 0..f.width() {
        let t = screen.cell(sy, x).unwrap();
        if owned.iter().any(|r| r.contains(Position::new(x, y))) {
            continue;
        }
        if x < covered_until {
            assert!(
                t.is_wide_continuation(),
                "at {x},{y}: expected wide continuation"
            );
            continue;
        }
        let c = f.buf.cell((x, y)).unwrap();
        let sym = c.symbol();
        let width = if sym.chars().any(char::is_control) {
            0
        } else {
            sym.cell_width()
        };
        let fits = width >= 1 && x + width <= f.width();
        let want = if fits { sym } else { " " };
        if fits {
            covered_until = x + width;
        }
        let got = if t.contents().is_empty() {
            " "
        } else {
            t.contents()
        };
        assert_eq!(got, want, "symbol at {x},{y}");
        assert_eq!(t.is_wide(), fits && width == 2, "wide at {x},{y}");
        assert_eq!(t.fgcolor(), to_vt(c.fg), "fg at {x},{y}");
        assert_eq!(t.bgcolor(), to_vt(c.bg), "bg at {x},{y}");
        let looks = [t.bold(), t.italic(), t.underline(), t.inverse()];
        assert_eq!(
            looks,
            MODIFIERS.map(|m| c.modifier.contains(m)),
            "at {x},{y}"
        );
    }
}

/// One random cell: indices into the symbol and colour tables plus a
/// modifier bit set.
#[derive(Clone, Copy, Debug)]
struct Tok {
    sym: usize,
    fg: usize,
    bg: usize,
    mods: u8,
}

impl Tok {
    fn style(self) -> Style {
        let modifier = MODIFIERS
            .iter()
            .enumerate()
            .filter(|(i, _)| self.mods & (1 << i) != 0)
            .fold(Modifier::empty(), |m, (_, b)| m | *b);
        Style::new()
            .fg(COLOURS[self.fg])
            .bg(COLOURS[self.bg])
            .add_modifier(modifier)
    }
}

fn arb_tok() -> impl Strategy<Value = Tok> {
    arb_tok_from(&SYMBOLS)
}

/// A token whose symbol indexes `symbols`.
fn arb_tok_from(
    symbols: &'static [&'static str],
) -> impl Strategy<Value = Tok> {
    (
        0..symbols.len(),
        0..COLOURS.len(),
        0..COLOURS.len(),
        0u8..16,
    )
        .prop_map(|(sym, fg, bg, mods)| Tok { sym, fg, bg, mods })
}

/// Fills row `y` from column 0 with `toks`, each indexing `symbols`, one
/// grapheme per token, through `Buffer::set_string` (so ratatui marks the
/// cells wide graphemes cover); the rest of the row stays default.
fn fill_row_from(f: &mut Frame, y: u16, toks: &[Tok], symbols: &[&str]) {
    let mut x = 0;
    for t in toks {
        if x >= f.width() {
            break;
        }
        let sym = symbols[t.sym];
        f.buf.set_string(x, y, sym, t.style());
        x += sym.cell_width();
    }
}

fn arb_frame(w: u16, h: u16) -> impl Strategy<Value = Frame> {
    arb_frame_from(w, h, &SYMBOLS)
}

/// `arb_frame` drawing from `symbols`.
fn arb_frame_from(
    w: u16,
    h: u16,
    symbols: &'static [&'static str],
) -> impl Strategy<Value = Frame> {
    proptest::collection::vec(
        arb_tok_from(symbols),
        usize::from(w) * usize::from(h),
    )
    .prop_map(move |toks| {
        let mut f = Frame::new(w, h);
        for y in 0..h {
            let row = usize::from(y) * usize::from(w);
            fill_row_from(
                &mut f,
                y,
                &toks[row..row + usize::from(w)],
                symbols,
            );
        }
        f
    })
}

/// Frames whose rows are a random-length prefix of random cells followed by
/// default blanks, as text usually is (exercises `CSI K`).
fn arb_sparse_frame(w: u16, h: u16) -> impl Strategy<Value = Frame> {
    proptest::collection::vec(
        proptest::collection::vec(arb_tok(), 0..=usize::from(w)),
        usize::from(h),
    )
    .prop_map(move |rows| {
        let mut f = Frame::new(w, h);
        for (y, toks) in rows.iter().enumerate() {
            fill_row_from(&mut f, y as u16, toks, &SYMBOLS);
        }
        f
    })
}

#[derive(Clone, Debug)]
enum Edit {
    Put(u16, u16, Tok),
    ClearToEnd(u16, u16),
    Restyle(u16, u16, Tok),
}

fn arb_edit(w: u16, h: u16) -> impl Strategy<Value = Edit> {
    prop_oneof![
        3 => (0..w, 0..h, arb_tok()).prop_map(|(x, y, t)| Edit::Put(x, y, t)),
        1 => (0..w, 0..h).prop_map(|(x, y)| Edit::ClearToEnd(x, y)),
        1 => (0..w, 0..h, arb_tok())
            .prop_map(|(x, y, t)| Edit::Restyle(x, y, t)),
    ]
}

fn apply(f: &mut Frame, e: &Edit) {
    match *e {
        Edit::Put(x, y, t) => {
            f.buf.set_string(x, y, SYMBOLS[t.sym], t.style())
        }
        Edit::ClearToEnd(x, y) => {
            for cx in x..f.width() {
                f.buf[(cx, y)].reset();
            }
        }
        Edit::Restyle(x, y, t) => {
            f.buf[(x, y)].set_style(t.style());
        }
    }
}

/// Renders `f` and replays the bytes into `p`.
fn step(st: &mut OutputStage, p: &mut vt100::Parser, f: &Frame) {
    step_shifted(st, p, f, None);
}

/// Renders `f` with a shift hint, checks the bytes are nothing or one
/// synchronized update and replays them into `p`.
fn step_shifted(
    st: &mut OutputStage,
    p: &mut vt100::Parser,
    f: &Frame,
    shift: Option<Shift>,
) {
    let mut out = vec![];
    st.render(f, shift, &mut out);
    assert_synchronized(&out);
    p.process(&out);
}

/// Asserts `out` is empty or one non-empty synchronized update, and never
/// uses scroll up/down (`CSI S`/`CSI T`).
fn assert_synchronized(out: &[u8]) {
    if out.is_empty() {
        return;
    }
    assert!(
        !csi_finals(out).iter().any(|f| matches!(f, b'S' | b'T')),
        "scroll up/down used: {out:?}"
    );
    let inner = out
        .strip_prefix(SYNC_BEGIN)
        .and_then(|o| o.strip_suffix(SYNC_END))
        .unwrap_or_else(|| panic!("not one synchronized update: {out:?}"));
    assert!(!inner.is_empty(), "empty synchronized update");
    assert!(!contains(inner, SYNC_BEGIN) && !contains(inner, SYNC_END));
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// What happens between two frames.
#[derive(Clone, Debug)]
enum Turn {
    /// A new frame, of any size, drawn with a shift hint over any region the
    /// content needn't follow (empty, inverted, single-row and out-of-frame
    /// regions, any count).
    Draw(Frame, Shift),
    /// The frame shifted as the hint says, then edited.
    Scroll(Shift, Vec<Edit>),
    /// Cells edited in place.
    Edit(Vec<Edit>),
    /// Another program wrote to the terminal, and the stage was told to draw
    /// anew.
    Foreign(Vec<&'static str>),
}

/// Whether `e` falls inside `f`.
fn within(f: &Frame, e: &Edit) -> bool {
    let (Edit::Put(x, y, _)
    | Edit::ClearToEnd(x, y)
    | Edit::Restyle(x, y, _)) = *e;
    x < f.width() && y < f.height()
}

fn arb_turn() -> impl Strategy<Value = Turn> {
    let frame = prop_oneof![
        3 => arb_frame(16, 6),
        2 => arb_sparse_frame(16, 6),
        2 => arb_frame_from(16, 6, &EXOTIC),
        1 => arb_frame(7, 3),
        1 => arb_sparse_frame(25, 8),
        1 => arb_frame(1, 1),
        1 => arb_frame(2, 1),
    ];
    let shift = (0u16..9, 0u16..9, -8i16..9)
        .prop_map(|(top, bottom, rows)| Shift { top, bottom, rows });
    let foreign = prop_oneof![
        Just("x"),
        Just("界"),
        Just("\x1b[31m"),
        Just("\x1b[44;1m"),
        Just("\x1b[2;7H"),
        Just("\x1b[K"),
        Just("\r\n"),
    ];
    let edits = |n| proptest::collection::vec(arb_edit(25, 8), n);
    prop_oneof![
        3 => (frame, shift.clone()).prop_map(|(f, s)| Turn::Draw(f, s)),
        3 => (shift, edits(0..4)).prop_map(|(s, e)| Turn::Scroll(s, e)),
        3 => edits(1..6).prop_map(Turn::Edit),
        1 => proptest::collection::vec(foreign, 0..12)
            .prop_map(Turn::Foreign),
    ]
}

proptest! {
    /// Whatever comes between frames (frames of any size and glyphs, edits,
    /// shifts of any region with or without the content following, another
    /// program's output and a fresh start), every frame is nothing or one
    /// synchronized update of the size counted, and the terminal shows
    /// exactly the frame.
    #[test]
    fn the_terminal_shows_every_frame_whatever_comes_between(
        first in prop_oneof![arb_frame(16, 6), arb_sparse_frame(16, 6)],
        turns in proptest::collection::vec(arb_turn(), 1..14),
    ) {
        let mut p = vt100::Parser::new(side(6), side(16), 0);
        let mut st = OutputStage::new();
        let mut f = first;
        step(&mut st, &mut p, &f);
        assert_screen_eq(&p, &f);
        for turn in turns {
            let (mut hint, mut anew) = (None, false);
            let edit = |f: &mut Frame, edits: &[Edit]| {
                for e in edits {
                    if within(f, e) {
                        apply(f, e);
                    }
                }
            };
            match turn {
                Turn::Draw(next, shift) => (f, hint) = (next, Some(shift)),
                Turn::Scroll(shift, edits) => {
                    f.shift_rows(shift.top, shift.bottom, shift.rows);
                    edit(&mut f, &edits);
                    hint = Some(shift);
                }
                Turn::Edit(edits) => edit(&mut f, &edits),
                Turn::Foreign(output) => {
                    // (vt100 panics wrapping a line on a screen one row high
                    // or a wide glyph on one a column wide.)
                    if f.width() > 1 && f.height() > 1 {
                        p.process(output.concat().as_bytes());
                    }
                    st.invalidate();
                    anew = true;
                }
            }
            p.screen_mut().set_size(side(f.height()), side(f.width()));
            let mut out = vec![];
            st.render(&f, hint, &mut out);
            assert_synchronized(&out);
            prop_assert!(!anew || out.starts_with(SYNC_BEGIN), "drawn anew");
            prop_assert_eq!(st.stats().bytes_last_frame, out.len());
            p.process(&out);
            assert_screen_eq(&p, &f);
        }
    }
}

#[test]
fn styled_wide_chars_replaced_by_narrow_ones_leave_no_stale_style() {
    let mut a = Frame::new(6, 1);
    a.buf.set_string(
        0,
        0,
        "界界",
        Style::new()
            .bg(Color::Indexed(1))
            .add_modifier(Modifier::REVERSED),
    );
    let mut b = Frame::new(6, 1);
    b.buf.set_string(
        1,
        0,
        "x",
        Style::new().add_modifier(Modifier::UNDERLINED),
    );
    let mut p = vt100::Parser::new(side(1), side(6), 0);
    let mut st = OutputStage::new();
    for f in [&a, &b, &a] {
        step(&mut st, &mut p, f);
        assert_screen_eq(&p, f);
    }
}

#[test]
fn the_last_column_never_wraps_or_scrolls_the_screen() {
    // The bottom-right cell, written and rewritten along with cells before
    // it: the top row never scrolls away.
    let mut p = vt100::Parser::new(side(3), side(5), 0);
    let mut st = OutputStage::new();
    let mut f = Frame::new(5, 3);
    f.buf.set_string(0, 0, "top", Style::default());
    f.buf
        .set_string(4, 2, "Z", Style::new().bg(Color::Indexed(12)));
    step(&mut st, &mut p, &f);
    assert_screen_eq(&p, &f);
    f.buf.set_string(4, 2, "Y", Style::default());
    f.buf.set_string(0, 2, "q", Style::default());
    step(&mut st, &mut p, &f);
    assert_screen_eq(&p, &f);
    f.buf.set_string(3, 2, "界", Style::default());
    step(&mut st, &mut p, &f);
    assert_screen_eq(&p, &f);
    assert_eq!(p.screen().contents_between(0, 0, 0, 5), "top");
    // A full screen of text, wide glyphs in the last columns included.
    let mut f = Frame::new(4, 3);
    for (y, s) in ["abcd", "ef界", "界界"].into_iter().enumerate() {
        f.buf.set_string(0, y as u16, s, Style::default());
    }
    let mut p = vt100::Parser::new(side(3), side(4), 0);
    let mut st = OutputStage::new();
    step(&mut st, &mut p, &f);
    assert_screen_eq(&p, &f);
}

// Glyphs whose width terminals may disagree on.

/// Renders `text` into a fresh one-row screen and returns the bytes.
fn render_row(text: &str, w: u16) -> String {
    let mut st = OutputStage::new();
    let mut f = Frame::new(w, 1);
    f.buf.set_string(0, 0, text, Style::default());
    let mut out = vec![];
    st.render(&f, None, &mut out);
    String::from_utf8(out).unwrap()
}

/// Symbols of emulator row 0 from column `x`.
fn symbols_from(p: &vt100::Parser, x: u16, n: u16) -> Vec<String> {
    (x..x + n)
        .map(|x| p.screen().cell(0, x).unwrap().contents().to_string())
        .collect()
}

#[test]
fn text_after_a_grapheme_a_terminal_draws_apart_lands_in_place() {
    // The stage forgets the cursor after a grapheme of several code points,
    // so the text after it is placed absolutely: it lands in place even on
    // a terminal that draws the grapheme wider than unicode-width says.
    // A terminal without ZWJ support draws 👩‍💻 as two emoji, four columns
    // (simulated with two wide glyphs): "abc" still lands in columns 2..5.
    let zwj = "\u{1f469}\u{200d}\u{1f4bb}";
    let out = render_row(&format!("{zwj}abc"), 8).replace(zwj, "界界");
    let mut p = vt100::Parser::new(side(1), side(8), 0);
    p.process(out.as_bytes());
    assert_eq!(symbols_from(&p, 2, 3), ["a", "b", "c"]);
    // One without combining support draws the accent in a column of its own
    // (simulated with a spacing accent): "xyz" still lands in columns 1..4.
    let out = render_row("e\u{301}xyz", 8).replace("e\u{301}", "e\u{b4}");
    let mut p = vt100::Parser::new(side(1), side(8), 0);
    p.process(out.as_bytes());
    assert_eq!(symbols_from(&p, 1, 3), ["x", "y", "z"]);
}

/// The final bytes of the CSI sequences in `out`; panics on any other
/// escape sequence.
fn csi_finals(out: &[u8]) -> Vec<u8> {
    let mut finals = vec![];
    let mut i = 0;
    while i < out.len() {
        if out[i] != 0x1b {
            i += 1;
            continue;
        }
        assert_eq!(out.get(i + 1), Some(&b'['), "non-CSI escape at {i}");
        let mut j = i + 2;
        while j < out.len() && (0x20..=0x3f).contains(&out[j]) {
            j += 1;
        }
        let last = *out.get(j).expect("unterminated CSI");
        assert!((0x40..=0x7e).contains(&last), "bad CSI final {last}");
        finals.push(last);
        i = j + 1;
    }
    finals
}

// Pictures.

/// The letter row `row` of a picture shows in every cell.
fn letter(row: u32) -> char {
    char::from(b'a' + (row % 26) as u8)
}

/// A slicer whose picture shows its row's letter in every cell, and which
/// keeps each request: the rows asked for.
#[derive(Default)]
struct Letters(Mutex<Vec<Range<u32>>>);

impl Slicer for Letters {
    fn slice(&self, cols: Range<u16>, rows: Range<u32>) -> Cow<'_, [u8]> {
        self.0.lock().unwrap().push(rows.clone());
        // From the corner, the row's letter across the box, then back to
        // its left edge a row down (the box never reaches the last column).
        let mut out = Vec::new();
        for (i, row) in rows.enumerate() {
            if i > 0 {
                out.extend_from_slice(
                    format!("\x1b[{}D\x1b[1B", cols.len()).as_bytes(),
                );
            }
            let line: String =
                std::iter::repeat_n(letter(row), cols.len()).collect();
            out.extend_from_slice(line.as_bytes());
        }
        Cow::Owned(out)
    }
}

impl Letters {
    /// The rows asked for since the last call.
    fn asked(&self) -> Vec<u32> {
        let asked = std::mem::take(&mut *self.0.lock().unwrap());
        asked.into_iter().flatten().collect()
    }
}

/// What happens to the screen between two frames.
#[derive(Clone, Debug)]
enum Step {
    /// The picture's rows move by this many, the text beside them too.
    Scroll(i16),
    /// A box is drawn over these cells.
    Cover(Rect),
    /// The box goes.
    Uncover,
    /// Another program wrote to the terminal.
    Clear,
    /// Another picture in the same place.
    Another,
    /// The text beside the picture changes.
    Retext,
}

fn arb_step() -> impl Strategy<Value = Step> {
    prop_oneof![
        4 => (-7i16..8).prop_map(Step::Scroll),
        2 => arb_rect(W, H - 1).prop_map(Step::Cover),
        2 => Just(Step::Uncover),
        1 => Just(Step::Clear),
        1 => Just(Step::Another),
        1 => Just(Step::Retext),
    ]
}

/// Takes `s` in: the picture's id, first row, the text beside it and the box
/// over it change as it says. Returns the shift hint and whether the screen
/// was cleared.
fn take(
    s: &Step,
    st: &mut OutputStage,
    (id, first_row, text, cover): (
        &mut u64,
        &mut u32,
        &mut u32,
        &mut Option<Rect>,
    ),
) -> (Option<Shift>, bool) {
    match *s {
        Step::Scroll(by) => {
            let next = (i64::from(*first_row) + i64::from(by)).max(0) as u32;
            let rows = (i64::from(next) - i64::from(*first_row)) as i16;
            *first_row = next;
            return (
                (rows != 0).then_some(Shift {
                    top: 0,
                    bottom: H - 1,
                    rows,
                }),
                false,
            );
        }
        Step::Cover(r) => *cover = Some(r),
        Step::Uncover => *cover = None,
        Step::Clear => {
            st.invalidate();
            return (None, true);
        }
        Step::Another => *id += 1,
        Step::Retext => *text += 1,
    }
    (None, false)
}

/// The screen: a picture over columns 4..12 of the rows above the status
/// row, text beside it.
const W: u16 = 16;
const H: u16 = 7;
const AREA: Rect = Rect::new(4, 0, 8, H - 1);

/// A rectangle of at least one cell inside a `w`×`h` screen.
fn arb_rect(w: u16, h: u16) -> impl Strategy<Value = Rect> {
    (0..w, 0..h)
        .prop_flat_map(move |(x, y)| (Just(x), Just(y), 1..=w - x, 1..=h - y))
        .prop_map(|(x, y, width, height)| Rect::new(x, y, width, height))
}

/// The parts of `area` around `cover`.
fn around(area: Rect, cover: Option<Rect>) -> Vec<Rect> {
    let Some(c) = cover
        .map(|c| c.intersection(area))
        .filter(|c| !c.is_empty())
    else {
        return vec![area];
    };
    [
        Rect::new(area.x, area.y, area.width, c.y - area.y),
        Rect::new(area.x, c.bottom(), area.width, area.bottom() - c.bottom()),
        Rect::new(area.x, c.y, c.x - area.x, c.height),
        Rect::new(c.right(), c.y, area.right() - c.right(), c.height),
    ]
    .into_iter()
    .filter(|r| !r.is_empty())
    .collect()
}

/// The frame: digits beside the picture that move with its rows, the box
/// over everything, the status row; the picture kept as `layer` says over
/// `area`.
fn framed(
    id: u64,
    first_row: u32,
    text: u32,
    cover: Option<Rect>,
    slicer: &Arc<Letters>,
    (layer, area): (Layer, Rect),
) -> Frame {
    let mut f = Frame::new(W, H);
    for y in 0..H - 1 {
        let digit =
            char::from(b'0' + ((text + first_row + u32::from(y)) % 10) as u8);
        let side: String = std::iter::repeat_n(digit, 4).collect();
        f.buf.set_string(0, y, &side, Style::default());
        f.buf.set_string(12, y, &side, Style::default());
    }
    f.buf.set_string(0, H - 1, "status", Style::default());
    if let Some(c) = cover {
        for y in c.top()..c.bottom() {
            let line: String =
                std::iter::repeat_n('+', usize::from(c.width)).collect();
            f.buf.set_string(
                c.x,
                y,
                &line,
                Style::new().add_modifier(Modifier::BOLD),
            );
        }
    }
    f.pictures.push(Picture {
        id,
        area,
        first_row,
        first_col: 0,
        parts: around(area, cover),
        layer,
        slicer: Arc::clone(slicer) as Arc<dyn Slicer>,
    });
    f
}

proptest! {
    /// A picture scrolls, is covered and uncovered by a box, is replaced,
    /// and the screen is cleared under it: every cell of it shows its row,
    /// every other cell the frame. Rows a shift carries are never drawn
    /// again, a box opening draws nothing, and a box closing draws only
    /// the rows it was on.
    #[test]
    fn pictures_show_their_rows_and_only_new_rows_are_drawn(
        steps in proptest::collection::vec(arb_step(), 1..14),
    ) {
        let slicer = Arc::new(Letters::default());
        let mut p = vt100::Parser::new(side(H), side(W), 0);
        let mut st = OutputStage::new();
        let look = (Layer::Cells, AREA);
        let (mut id, mut first_row, mut text, mut cover) =
            (1u64, 10u32, 0u32, None);
        step(
            &mut st,
            &mut p,
            &framed(id, first_row, text, cover, &slicer, look),
        );
        prop_assert_eq!(slicer.asked(), (10..16).collect::<Vec<_>>());
        for s in steps {
            let was_covered: Option<Rect> = cover;
            let (hint, cleared) = take(
                &s,
                &mut st,
                (&mut id, &mut first_row, &mut text, &mut cover),
            );
            let f = framed(id, first_row, text, cover, &slicer, look);
            step_shifted(&mut st, &mut p, &f, hint);
            let pic = &f.pictures[0];
            let parts = &pic.parts;
            assert_letters_in(&p, &f, pic, parts);
            let asked = slicer.asked();
            let owned_rows = |rows: &dyn Fn(u16) -> bool| -> Vec<u32> {
                let mut v: Vec<u32> = (AREA.top()..AREA.bottom())
                    .filter(|&y| {
                        rows(y)
                            && parts
                                .iter()
                                .any(|r| (r.top()..r.bottom()).contains(&y))
                    })
                    .map(|y| first_row + u32::from(y))
                    .collect();
                v.dedup();
                v
            };
            let mut asked_rows = asked.clone();
            asked_rows.sort_unstable();
            asked_rows.dedup();
            if cleared || matches!(s, Step::Another) {
                prop_assert_eq!(asked_rows, owned_rows(&|_| true));
            } else if let Step::Scroll(_) = s {
                if let (Some(h), None, None) = (hint, was_covered, cover) {
                    // Only the rows the shift brought in.
                    let n = h.rows.unsigned_abs();
                    let new = |y: u16| {
                        if h.rows > 0 {
                            y >= AREA.bottom().saturating_sub(n)
                        } else {
                            y < n
                        }
                    };
                    prop_assert_eq!(asked_rows, owned_rows(&new));
                } else if hint.is_none() {
                    prop_assert!(asked.is_empty());
                }
            } else if matches!(s, Step::Cover(_)) && was_covered.is_none() {
                prop_assert!(
                    asked.is_empty(),
                    "a box opening draws nothing: {:?}",
                    asked
                );
            } else if let (Step::Uncover, Some(c)) = (&s, was_covered) {
                let under = |y: u16| (c.top()..c.bottom()).contains(&y);
                prop_assert!(
                    asked_rows.iter().all(|r| owned_rows(&under).contains(r)),
                    "{:?}",
                    asked_rows
                );
            } else if matches!(s, Step::Retext) {
                prop_assert!(asked.is_empty());
            }
        }
    }
}

/// The whole screen: a picture kept over the cells may reach its last row.
const FULL: Rect = Rect::new(4, 0, 8, H);

proptest! {
    /// A picture kept over the cells (sixel) scrolls, is covered and
    /// uncovered by a box, is replaced, and the screen is cleared under it:
    /// the screen never shifts while any of it shows (the terminal would
    /// leave it behind), the screen's last row is never the picture's, every
    /// cell it owns shows its row and every other cell the frame, and it is
    /// drawn whole, every part, whenever what it owns changed, else not at
    /// all.
    #[test]
    fn overlay_pictures_never_shift_and_are_drawn_whole(
        steps in proptest::collection::vec(arb_step(), 1..14),
    ) {
        let slicer = Arc::new(Letters::default());
        let look = (Layer::Overlay, FULL);
        let mut p = vt100::Parser::new(side(H), side(W), 0);
        let mut st = OutputStage::new();
        let (mut id, mut first_row, mut text, mut cover) =
            (1u64, 10u32, 0u32, None);
        // The cells it owns: its parts, but never the last row.
        let owned = |f: &Frame| -> Vec<Rect> {
            f.pictures[0]
                .parts
                .iter()
                .map(|r| r.intersection(Rect::new(0, 0, W, H - 1)))
                .filter(|r| !r.is_empty())
                .collect()
        };
        let cells = |rects: &[Rect]| -> Vec<(u16, u16)> {
            let mut v: Vec<(u16, u16)> = rects
                .iter()
                .flat_map(|r| r.positions().map(|p| (p.x, p.y)))
                .collect();
            v.sort_unstable();
            v
        };
        let f = framed(id, first_row, text, cover, &slicer, look);
        step(&mut st, &mut p, &f);
        prop_assert_eq!(slicer.asked(), (10..16).collect::<Vec<_>>());
        let mut before = (id, first_row, cells(&owned(&f)));
        for s in steps {
            let (hint, cleared) = take(
                &s,
                &mut st,
                (&mut id, &mut first_row, &mut text, &mut cover),
            );
            let f = framed(id, first_row, text, cover, &slicer, look);
            let mut out = vec![];
            st.render(&f, hint, &mut out);
            assert_synchronized(&out);
            // While any of it is on screen.
            prop_assert!(
                before.2.is_empty()
                    || !csi_finals(&out)
                        .iter()
                        .any(|c| matches!(c, b'M' | b'L')),
                "shifted: {:?}",
                String::from_utf8_lossy(&out)
            );
            p.process(&out);
            let owned = owned(&f);
            assert_letters_in(&p, &f, &f.pictures[0], &owned);
            let mut asked = slicer.asked();
            asked.sort_unstable();
            asked.dedup();
            let now = (id, first_row, cells(&owned));
            if !cleared && now == before {
                prop_assert!(
                    asked.is_empty(),
                    "drawn again for nothing: {:?}",
                    asked
                );
            } else {
                let mut all: Vec<u32> = owned
                    .iter()
                    .flat_map(|r| r.top()..r.bottom())
                    .map(|y| first_row + u32::from(y))
                    .collect();
                all.sort_unstable();
                all.dedup();
                prop_assert_eq!(asked, all);
            }
            before = now;
        }
    }
}

/// Asserts every cell of `owned` shows `pic`'s row's letter, and every
/// other cell the frame.
fn assert_letters_in(
    p: &vt100::Parser,
    f: &Frame,
    pic: &Picture,
    owned: &[Rect],
) {
    let screen = p.screen();
    for y in 0..f.height() {
        assert_row_eq_but(screen, y, f, y, owned);
        for part in
            owned.iter().filter(|r| (r.top()..r.bottom()).contains(&y))
        {
            for x in part.left()..part.right() {
                let row = pic.first_row + u32::from(y - pic.area.y);
                assert_eq!(
                    screen.cell(y, x).unwrap().contents(),
                    letter(row).to_string(),
                    "picture at {x},{y}"
                );
            }
        }
    }
}
