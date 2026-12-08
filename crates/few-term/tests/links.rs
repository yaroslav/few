//! Links in a frame: the table that names them, and the OSC 8 hyperlinks the
//! output stage and `Frame::write_ansi` write for them, replayed into a
//! terminal that keeps each cell's link.

use std::borrow::Cow;
use std::num::NonZeroU16;
use std::ops::Range;
use std::sync::Arc;

use few_term::{
    Frame, LINK_CLOSE, Layer, LinkRef, OutputStage, Picture, Shift, Slicer,
};
use proptest::prelude::*;
use ratatui_core::buffer::CellWidth;
use ratatui_core::layout::{Position, Rect};
use ratatui_core::style::{Color, Modifier, Style};

/// A cell's link as a terminal tells it: the `id=` parameter and the URI.
type Shown = Option<(String, String)>;

/// A terminal that keeps the hyperlink of every cell: vt100 draws the cells,
/// and a grid beside it takes the link open when each one is written.
struct LinkReplay {
    vt: vt100::Parser,
    /// Per row, per column.
    links: Vec<Vec<Shown>>,
    open: Shown,
    /// The scroll region's first and last rows.
    region: (u16, u16),
}

/// A side of a vt100 screen, which is never 0 cells long.
fn side(cells: u16) -> NonZeroU16 {
    NonZeroU16::new(cells).expect("a screen has rows and columns")
}

impl LinkReplay {
    fn new(rows: u16, cols: u16) -> Self {
        Self {
            vt: vt100::Parser::new(side(rows), side(cols), 0),
            links: vec![vec![None; usize::from(cols)]; usize::from(rows)],
            open: None,
            region: (0, rows - 1),
        }
    }

    fn size(&self) -> (u16, u16) {
        let (rows, cols) = self.vt.screen().size();
        (rows.get(), cols.get())
    }

    fn cursor(&self) -> (u16, u16) {
        self.vt.screen().cursor_position()
    }

    fn blank_row(&self) -> Vec<Shown> {
        vec![None; usize::from(self.size().1)]
    }

    /// Takes in `bytes`, whole escape sequences only: an OSC 8 opens or
    /// closes a link, every other sequence goes to vt100 whole, and text one
    /// character at a time.
    fn feed(&mut self, bytes: &[u8]) {
        let mut i = 0;
        while i < bytes.len() {
            i = match bytes[i] {
                0x1b => match bytes.get(i + 1) {
                    Some(b']') => self.osc(bytes, i),
                    Some(b'[') => self.csi(bytes, i),
                    _ => {
                        self.vt.process(&bytes[i..i + 2]);
                        i + 2
                    }
                },
                b'\n' => {
                    let before = self.cursor();
                    self.vt.process(b"\n");
                    assert_ne!(
                        self.cursor().0,
                        before.0,
                        "a newline scrolled the screen"
                    );
                    i + 1
                }
                b if b < 0x20 => {
                    self.vt.process(&[b]);
                    i + 1
                }
                _ => self.text(bytes, i),
            };
        }
    }

    /// The OSC sequence at `start`; returns where the next token starts.
    fn osc(&mut self, bytes: &[u8], start: usize) -> usize {
        let body = start + 2;
        let (end, next) = (body..bytes.len())
            .find_map(|j| match bytes[j] {
                0x07 => Some((j, j + 1)),
                0x1b if bytes.get(j + 1) == Some(&b'\\') => Some((j, j + 2)),
                _ => None,
            })
            .expect("an OSC sequence ends");
        match bytes[body..end].strip_prefix(b"8;") {
            Some(rest) => {
                let text =
                    std::str::from_utf8(rest).expect("an OSC 8 is text");
                let (params, uri) =
                    text.split_once(';').expect("OSC 8 parameters and URI");
                self.open = (!uri.is_empty()).then(|| {
                    let id = params
                        .split(':')
                        .find_map(|p| p.strip_prefix("id="))
                        .unwrap_or("");
                    (id.to_owned(), uri.to_owned())
                });
            }
            None => self.vt.process(&bytes[start..next]),
        }
        next
    }

    /// The CSI sequence at `start`; returns where the next token starts.
    /// Erasing, moving lines and setting the scroll region with a link open
    /// fail: terminals differ in what they then link.
    fn csi(&mut self, bytes: &[u8], start: usize) -> usize {
        let mut j = start + 2;
        while (0x20..=0x3f).contains(&bytes[j]) {
            j += 1;
        }
        if matches!(bytes[j], b'K' | b'X' | b'J' | b'M' | b'L' | b'r') {
            assert_eq!(
                self.open,
                None,
                "a link open at {}",
                show(&bytes[start..=j])
            );
        }
        let params = std::str::from_utf8(&bytes[start + 2..j]).unwrap();
        let numbers: Vec<u16> = params
            .split(';')
            .filter(|p| !p.is_empty() && !p.starts_with('?'))
            .map(|p| p.parse().unwrap())
            .collect();
        let count = numbers.first().copied().unwrap_or(1).max(1);
        let (row, col) = self.cursor();
        let (rows, cols) = self.size();
        let (y, x) = (usize::from(row), usize::from(col));
        self.vt.process(&bytes[start..=j]);
        match bytes[j] {
            b'K' => self.links[y][x.min(usize::from(cols))..].fill(None),
            b'X' => {
                let end = (x + usize::from(count)).min(usize::from(cols));
                self.links[y][x.min(end)..end].fill(None);
            }
            b'J' => {
                assert_eq!(numbers, [2], "only the whole screen is erased");
                self.links.iter_mut().for_each(|r| r.fill(None));
            }
            // As vt100 deletes and inserts lines.
            b'M' => {
                for _ in 0..count.min(rows - row) {
                    let blank = self.blank_row();
                    self.links.insert(usize::from(self.region.1) + 1, blank);
                    self.links.remove(y);
                }
            }
            b'L' => {
                for _ in 0..count {
                    self.links.remove(usize::from(self.region.1));
                    let blank = self.blank_row();
                    self.links.insert(y, blank);
                }
            }
            b'r' => {
                self.region = match numbers[..] {
                    [top, bottom] => (top - 1, bottom - 1),
                    _ => (0, rows - 1),
                }
            }
            b'S' | b'T' => panic!("the screen is scrolled"),
            _ => {}
        }
        j + 1
    }

    /// The character at `start`: the cells it takes get the open link.
    fn text(&mut self, bytes: &[u8], start: usize) -> usize {
        let len = match bytes[start] {
            b if b < 0x80 => 1,
            b if b >= 0xf0 => 4,
            b if b >= 0xe0 => 3,
            _ => 2,
        };
        let before = self.cursor();
        self.vt.process(&bytes[start..start + len]);
        let (row, col) = self.cursor();
        let from = if row == before.0 { before.1 } else { 0 };
        let cols = usize::from(self.size().1);
        let cells = usize::from(from).min(cols)..usize::from(col).min(cols);
        self.links[usize::from(row)][cells].fill(self.open.clone());
        start + len
    }

    fn link(&self, x: u16, y: u16) -> &Shown {
        &self.links[usize::from(y)][usize::from(x)]
    }
}

/// The link `f` gives cell `(x, y)`, as a terminal is told it.
fn wanted(f: &Frame, x: u16, y: u16) -> Shown {
    f.links
        .at(x, y)
        .map(|l| (format!("{:016x}", l.id), l.uri.to_owned()))
}

/// Asserts every cell of the replay carries the link `f` gives it, and no
/// link is left open.
fn assert_links(r: &LinkReplay, f: &Frame) {
    assert_links_but(r, f, &[]);
}

/// [`assert_links`], except for the cells in `owned`: a picture's.
fn assert_links_but(r: &LinkReplay, f: &Frame, owned: &[Rect]) {
    for y in 0..f.height() {
        for x in 0..f.width() {
            if !owned.iter().any(|o| o.contains(Position::new(x, y))) {
                assert_eq!(r.link(x, y), &wanted(f, x, y), "link at {x},{y}");
            }
        }
    }
    assert_eq!(r.open, None, "a link is left open");
}

/// Asserts vt100 shows the symbols, colours and underlines of `f`.
fn assert_cells(r: &LinkReplay, f: &Frame) {
    let screen = r.vt.screen();
    for y in 0..f.height() {
        let mut x = 0;
        while x < f.width() {
            let c = &f.buf[(x, y)];
            let width = c.symbol().cell_width();
            let (sym, width) = if width >= 1 && x + width <= f.width() {
                (c.symbol(), width)
            } else {
                (" ", 1)
            };
            let t = screen.cell(y, x).unwrap();
            let got = if t.contents().is_empty() {
                " "
            } else {
                t.contents()
            };
            assert_eq!(got, sym, "symbol at {x},{y}");
            let fg = match c.fg {
                Color::Indexed(i) => vt100::Color::Idx(i),
                _ => vt100::Color::Default,
            };
            assert_eq!(t.fgcolor(), fg, "fg at {x},{y}");
            assert_eq!(
                t.underline(),
                c.modifier.contains(Modifier::UNDERLINED),
                "underline at {x},{y}"
            );
            x += width;
        }
    }
}

/// Renders `f` into `st` and replays the bytes; returns them.
fn step(
    st: &mut OutputStage,
    r: &mut LinkReplay,
    f: &Frame,
    shift: Option<Shift>,
) -> Vec<u8> {
    let mut out = vec![];
    st.render(f, shift, &mut out);
    r.feed(&out);
    out
}

fn show(b: &[u8]) -> String {
    String::from_utf8_lossy(b).replace('\x1b', "␛")
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// `f` with `s` written at `(x, y)` in the default style and linked to
/// `link` over its columns.
fn linked(f: &mut Frame, x: u16, y: u16, s: &str, link: LinkRef) {
    f.buf.set_string(x, y, s, Style::default());
    for cx in x..x + s.cell_width() {
        f.links.put(cx, y, link);
    }
}

// Random linked frames.

const SYMBOLS: [&str; 4] = ["a", "b", " ", "界"];
const URIS: [&str; 3] = [
    "https://example.com/a",
    "https://example.org/b?q=1",
    "file://host/tmp/c",
];
const W: u16 = 20;
const H: u16 = 6;

const COLOURS: [Color; 3] =
    [Color::Reset, Color::Indexed(1), Color::Indexed(2)];

/// One grapheme of a row: its symbol, colour and whether it is underlined.
type Tok = (usize, usize, bool);
/// A blank with the default pen, which shows nothing.
const BLANK: Tok = (2, 0, false);
/// A run of graphemes and the link they share: a place and a URI.
type Run = (usize, Option<(u64, usize)>);

/// A row: its graphemes from column 0, and runs of them that share a link
/// (graphemes past the runs carry none).
#[derive(Clone, Debug)]
struct RowSpec {
    toks: Vec<Tok>,
    runs: Vec<Run>,
}

/// Rows of random graphemes, some ending in blanks that show nothing (linked
/// or not).
fn arb_row() -> impl Strategy<Value = RowSpec> {
    (
        proptest::collection::vec(
            (0..SYMBOLS.len(), 0..COLOURS.len(), any::<bool>()),
            0..=usize::from(W),
        ),
        0usize..8,
        proptest::collection::vec(
            (1usize..8, proptest::option::of((0u64..4, 0..URIS.len()))),
            0..6,
        ),
    )
        .prop_map(|(mut toks, blanks, runs)| {
            toks.extend(std::iter::repeat_n(BLANK, blanks));
            RowSpec { toks, runs }
        })
}

/// The frame of `rows`, each run's link added once.
fn build(rows: &[RowSpec]) -> Frame {
    let mut f = Frame::new(W, H);
    let mut refs: Vec<((u64, usize), LinkRef)> = vec![];
    for (y, row) in (0..).zip(rows) {
        let mut links = row
            .runs
            .iter()
            .flat_map(|&(len, link)| std::iter::repeat_n(link, len));
        let mut x = 0;
        for &(sym, fg, under) in &row.toks {
            if x >= W {
                break;
            }
            let symbol = SYMBOLS[sym];
            let mut style = Style::new().fg(COLOURS[fg]);
            if under {
                style = style.add_modifier(Modifier::UNDERLINED);
            }
            f.buf.set_string(x, y, symbol, style);
            let width = symbol.cell_width();
            if let Some(Some(key)) = links.next() {
                let link = match refs.iter().find(|(k, _)| *k == key) {
                    Some(&(_, link)) => link,
                    None => {
                        let link = f.links.add(key.0, &[URIS[key.1]]);
                        refs.push((key, link));
                        link
                    }
                };
                for cx in x..(x + width).min(W) {
                    f.links.put(cx, y, link);
                }
            }
            x += width;
        }
    }
    f
}

/// `rows` with rows `0..H - 1` moved by `by` (positive: up), the rows left
/// vacant taken from `fresh`.
fn scrolled(rows: &[RowSpec], fresh: &[RowSpec], by: i16) -> Vec<RowSpec> {
    let text = usize::from(H - 1);
    (0..usize::from(H))
        .map(|y| {
            let from = y as i64 + i64::from(by);
            if y < text && (0..text as i64).contains(&from) {
                rows[from as usize].clone()
            } else if y < text {
                fresh[y].clone()
            } else {
                rows[y].clone()
            }
        })
        .collect()
}

proptest! {
    /// Linked frames, each the previous one scrolled under a status row or
    /// a new one, drawn with a scroll hint, some after `invalidate`: the
    /// terminal shows every cell with the frame's link, and no link stays
    /// open between frames.
    #[test]
    fn linked_frames_replay_with_their_links(
        first in proptest::collection::vec(arb_row(), usize::from(H)),
        steps in proptest::collection::vec(
            (
                proptest::collection::vec(arb_row(), usize::from(H)),
                -5i16..6,
                any::<bool>(),
                proptest::bool::weighted(0.2),
            ),
            0..12,
        ),
    ) {
        let mut st = OutputStage::new();
        let mut r = LinkReplay::new(H, W);
        let mut rows = first;
        let f = build(&rows);
        step(&mut st, &mut r, &f, None);
        assert_cells(&r, &f);
        assert_links(&r, &f);
        for (fresh, by, anew, invalidate) in steps {
            if invalidate {
                st.invalidate();
            }
            rows = if anew { fresh } else { scrolled(&rows, &fresh, by) };
            let f = build(&rows);
            let shift = Shift { top: 0, bottom: H - 1, rows: by };
            step(&mut st, &mut r, &f, Some(shift));
            assert_cells(&r, &f);
            assert_links(&r, &f);
        }
    }

    /// Printed rows show each cell's link, and every row ends with no link
    /// open, so nothing printed after them is linked.
    #[test]
    fn printed_rows_replay_with_their_links(
        rows in proptest::collection::vec(arb_row(), usize::from(H)),
    ) {
        let f = build(&rows);
        let mut out = vec![];
        f.write_ansi(0..H, &mut out);
        let mut r = LinkReplay::new(H + 1, W);
        let mut start = 0;
        for y in 0..H {
            let end =
                start + find(&out[start..], b"\r\n").expect("a row ends") + 2;
            r.feed(&out[start..end]);
            prop_assert_eq!(&r.open, &None, "a link open after row {}", y);
            start = end;
        }
        for y in 0..H {
            // Trailing blanks that show nothing are not printed, linked or
            // not.
            let shows = |x: u16| {
                let cell = &f.buf[(x, y)];
                cell.symbol() != " "
                    || cell.modifier.contains(Modifier::UNDERLINED)
            };
            let printed = (0..W)
                .rev()
                .find(|&x| shows(x))
                .map_or(0, |x| x + f.buf[(x, y)].symbol().cell_width());
            for x in 0..W {
                let want = if x < printed { wanted(&f, x, y) } else { None };
                prop_assert_eq!(r.link(x, y), &want, "link at {},{}", x, y);
            }
        }
    }

    /// A link's id is the same for the same place and target, and another
    /// for another place or target; the target is the parts joined.
    #[test]
    fn ids_follow_place_and_target(
        added in proptest::collection::vec(
            (0u64..4, prop_oneof![
                Just(vec!["https://example.com/a"]),
                Just(vec!["https://example.com/", "a"]),
                Just(vec!["https://example.com/b"]),
                Just(vec!["https://example.com/a b"]),
                Just(vec!["https://example.com/a%20b"]),
                Just(vec!["file://host/x"]),
            ]),
            1..12,
        ),
    ) {
        let mut links = Frame::new(1, 1).links;
        let mut again = Frame::new(4, 4).links;
        let ids: Vec<(u64, String, u64)> = added
            .iter()
            .map(|(place, parts)| {
                let link = links.add(*place, parts);
                links.put(0, 0, link);
                let shown = links.at(0, 0).unwrap();
                // Another table gives the same id.
                let other = again.add(*place, parts);
                again.put(3, 3, other);
                prop_assert_eq!(again.at(3, 3).unwrap().id, shown.id);
                Ok((*place, shown.uri.to_owned(), shown.id.get()))
            })
            .collect::<Result<_, TestCaseError>>()?;
        for (place, uri, id) in &ids {
            for (other_place, other_uri, other_id) in &ids {
                prop_assert_eq!(
                    id == other_id,
                    place == other_place && uri == other_uri,
                    "{} {} and {} {}", place, uri, other_place, other_uri
                );
            }
        }
    }
}

#[test]
fn uris_never_carry_control_or_non_ascii_bytes() {
    let table: [(&[&str], Option<&str>); 4] = [
        (
            &["https://x/\u{1b}]8;;\u{7}é ok"],
            Some("https://x/%1B]8;;%07%C3%A9%20ok"),
        ),
        // Parts are joined; a percent sign stays as it is.
        (&["https://x/", "a b", "/%41"], Some("https://x/a%20b/%41")),
        // Everything from `!` to `~` stays; DEL, C1 and the rest do not.
        (&["!~\u{7f}\u{9c}\t"], Some("!~%7F%C2%9C%09")),
        // No target links nothing: an empty one would close a link.
        (&["", ""], None),
    ];
    for (parts, want) in table {
        let mut f = Frame::new(4, 1);
        let link = f.links.add(1, parts);
        linked(&mut f, 0, 0, "ab", link);
        assert_eq!(f.links.at(0, 0).map(|l| l.uri), want, "{parts:?}");
        assert_eq!(f.links.is_empty(), want.is_none(), "{parts:?}");
    }
    let mut f = Frame::new(40, 1);
    let link = f.links.add(1, &["https://x/\u{1b}]8;;\u{7}é ok\u{9c}"]);
    linked(&mut f, 0, 0, "the link", link);
    let mut out = vec![];
    OutputStage::new().render(&f, None, &mut out);
    // No BEL and no byte outside ASCII is written.
    assert!(out.iter().all(|&b| b != 0x07 && b < 0x80), "{}", show(&out));
    let mut r = LinkReplay::new(1, 40);
    r.feed(&out);
    assert_links(&r, &f);
}

/// A picture that shows `#` in every cell.
struct Hashes;

impl Slicer for Hashes {
    fn slice(&self, cols: Range<u16>, rows: Range<u32>) -> Cow<'_, [u8]> {
        let width = usize::from(cols.end - cols.start);
        let mut out = vec![];
        for row in rows.clone() {
            out.extend(std::iter::repeat_n(b'#', width));
            if row + 1 < rows.end {
                out.extend(format!("\x1b[1B\x1b[{width}D").bytes());
            }
        }
        Cow::Owned(out)
    }
}

#[test]
fn a_picture_keeps_its_cells_when_links_run_under_it() {
    let area = Rect::new(4, 0, 4, 2);
    let page = |uri: &str| {
        let mut f = Frame::new(12, 3);
        let link = f.links.add(1, &[uri]);
        linked(&mut f, 0, 0, "linked text", link);
        linked(&mut f, 2, 1, "more text", link);
        f.pictures.push(Picture {
            id: 9,
            area,
            first_row: 0,
            first_col: 0,
            parts: vec![area],
            layer: Layer::Cells,
            slicer: Arc::new(Hashes),
        });
        f
    };
    let pictured = |r: &LinkReplay| {
        for y in 0..2 {
            assert_eq!(r.vt.screen().contents_between(y, 4, y, 8), "####");
        }
    };
    let f = page("https://example.com/");
    let mut st = OutputStage::new();
    let mut r = LinkReplay::new(3, 12);
    let out = step(&mut st, &mut r, &f, None);
    pictured(&r);
    assert_links_but(&r, &f, &[area]);
    // No link is open while the picture's cells are erased and drawn.
    let erased =
        find(&out, b"\x1b[4X").expect("the picture's cells are erased");
    let last_osc8 = out[..erased]
        .windows(4)
        .rposition(|w| w == b"\x1b]8;")
        .unwrap();
    assert!(out[last_osc8..].starts_with(LINK_CLOSE), "{}", show(&out));
    assert!(step(&mut st, &mut r, &f, None).is_empty());
    // Another target under a picture already drawn: the text beside it
    // takes the new one, and nothing is written over the picture.
    let g = page("https://example.org/");
    step(&mut st, &mut r, &g, None);
    pictured(&r);
    assert_links_but(&r, &g, &[area]);
}

#[test]
fn a_frames_links_are_unlinked_cleared_and_compared_by_what_its_cells_hold() {
    let mut f = Frame::new(10, 4);
    let link = f.links.add(1, &["https://example.com/"]);
    for y in 0..4 {
        linked(&mut f, 0, y, "0123456789", link);
    }
    // Places outside the frame are ignored.
    f.links.put(10, 0, link);
    f.links.put(u16::MAX, u16::MAX, link);
    // An area reaching past the frame unlinks the part inside it; one right
    // of it, below it or of no size unlinks nothing.
    f.links.unlink(Rect::new(8, 2, 10, 10));
    for outside in [
        Rect::new(10, 0, 5, 4),
        Rect::new(0, 4, 10, 2),
        Rect::new(3, 1, 4, 0),
        Rect::new(u16::MAX, u16::MAX, 1, 1),
    ] {
        f.links.unlink(outside);
    }
    for y in 0..4 {
        for x in 0..10 {
            assert_eq!(
                f.links.at(x, y).is_some(),
                x < 8 || y < 2,
                "link at {x},{y}"
            );
        }
    }
    assert!(!f.links.is_empty());
    f.links.unlink(Rect::new(0, 0, 10, 4));
    assert!(f.links.is_empty());
    // A frame whose links were all taken away is drawn as text.
    let mut out = vec![];
    OutputStage::new().render(&f, None, &mut out);
    assert!(find(&out, b"\x1b]8;").is_none(), "{}", show(&out));

    f.links.add(2, &["https://example.com/first"]);
    let second = f.links.add(3, &["https://example.com/second"]);
    f.links.put(1, 1, second);
    f.links.clear();
    assert!(f.links.is_empty());
    // After a clear the table starts again: a reference from before it
    // names nothing unless it names a target added since.
    let again = f.links.add(4, &["https://example.com/again"]);
    f.links.put(2, 2, second);
    assert_eq!(f.links.at(2, 2), None);
    f.links.put(2, 2, again);
    assert_eq!(f.links.at(2, 2).unwrap().uri, "https://example.com/again");

    let page = |targets: [(u64, &str); 2], second_at: (u16, u16)| {
        let mut f = Frame::new(6, 2);
        let [first, second] =
            targets.map(|(place, uri)| f.links.add(place, &[uri]));
        f.links.put(0, 0, first);
        f.links.put(second_at.0, second_at.1, second);
        f
    };
    let (one, two) =
        ((1, "https://one.example/"), (2, "https://two.example/"));
    let base = page([one, two], (0, 1));
    // Neither the order targets were added in nor a target no cell holds
    // makes a difference.
    let mut reordered = Frame::new(6, 2);
    reordered.links.add(9, &["https://unused.example/"]);
    let second = reordered.links.add(two.0, &[two.1]);
    let first = reordered.links.add(one.0, &[one.1]);
    reordered.links.put(0, 1, second);
    reordered.links.put(0, 0, first);
    assert_eq!(base, reordered);
    // Another target, place or cell does.
    assert_ne!(base, page([one, (2, "https://other.example/")], (0, 1)));
    assert_ne!(base, page([one, (3, two.1)], (0, 1)));
    assert_ne!(base, page([one, two], (1, 1)));
    // A cleared table equals one that never held a link, of its size.
    let mut cleared = base.clone();
    cleared.links.clear();
    assert_eq!(cleared.links, Frame::new(6, 2).links);
}
