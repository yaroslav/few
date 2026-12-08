//! few's DjVu pages and words against DjVuLibre's: each page drawn by few
//! at its own size against `ddjvu`'s drawing of it, and each word few reads
//! from the hidden text against `djvused`'s reading of the zones. DjVuLibre
//! runs as programs only; where it can't be started the comparison is
//! skipped.
//!
//! Besides `alice.djvu` and `made.djvu` (see `djvu.rs`), `huck.djvu` is page
//! 39 of the Internet Archive's adventuresofhuck00twai.djvu (Adventures of
//! Huckleberry Finn, 1891, New York Public Library, not in copyright): a scan
//! whose mask djvu-rs draws a few per cent too wide at any size but the
//! page's own. Cut with DjVuLibre 3.5.30:
//!
//! ```sh
//! base=https://archive.org/download/adventuresofhuck00twai
//! curl -LO "$base/adventuresofhuck00twai.djvu"
//! mkdir pages && djvmcvt -i adventuresofhuck00twai.djvu pages index.djvu
//! djvm -c huck.djvu pages/adventuresofhuck00twai_0039.djvu
//! ```

mod common;

use std::path::Path;
use std::process::Command;

use few_doc::{ImageSource, PageRect};
use few_fmt_djvu::DjvuPageImage;

use common::{fixture, opened};

/// The most a channel may differ for a pixel to count as the same, and how
/// many may differ and by how much on average: djvu-rs's own bounds against
/// DjVuLibre.
const TOLERANCE: u8 = 4;
const MOST_DIFFERING: f64 = 0.008;
const MOST_MEAN: f64 = 0.2;

/// How far a page drawn at a third of its size or so may stray from
/// DjVuLibre's drawing of it, on average over every channel of every pixel:
/// the two shrink the page each its own way, so they differ by a few levels
/// along every edge (1.2 to 2.2 on alice's and huck's pages, as few draws a
/// mask whole and brings it down), while djvu-rs's own drawing of a mask at
/// that size, its letters run into blots or put a few per cent off, differs
/// by tens (23 on huck's page).
const MOST_MEAN_SMALL: f64 = 6.0;

/// The share of a page's size few is asked to draw it at when it fits a
/// scanned page to a column of text: a page of 2,098 pixels across, scanned
/// at 500 dpi, fitted to a column of 760 pixels.
const SMALL: f64 = 0.36;

/// The mean difference over every channel of `ours` (RGBA) and `theirs`
/// (RGB), and the share of pixels with a channel more than [`TOLERANCE`]
/// apart.
fn compared(ours: &[u8], theirs: &[u8]) -> (f64, f64) {
    let mut differing = 0usize;
    let mut total = 0u64;
    let pixels = theirs.len() / 3;
    for (ours, theirs) in ours.chunks(4).zip(theirs.chunks(3)) {
        let diffs = (0..3).map(|c| ours[c].abs_diff(theirs[c]));
        if diffs.clone().any(|d| d > TOLERANCE) {
            differing += 1;
        }
        total += diffs.map(u64::from).sum::<u64>();
    }
    (
        differing as f64 / pixels as f64,
        total as f64 / (pixels as f64 * 3.0),
    )
}

/// Whether DjVuLibre's programs can be started here.
fn djvulibre() -> bool {
    ["ddjvu", "djvused"]
        .iter()
        .all(|program| Command::new(program).arg("--help").output().is_ok())
}

/// What `djvused` says to `script` about `file`.
fn djvused(file: &Path, script: &str) -> String {
    let out = Command::new("djvused")
        .arg(file)
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(out.status.success(), "djvused {script}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// Page `page` (from 1) of `file` drawn by `ddjvu`, exactly `size` large: its
/// RGB pixels.
fn ddjvu(file: &Path, page: u32, (width, height): (u32, u32)) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("page.ppm");
    let ran = Command::new("ddjvu")
        .arg("-format=ppm")
        .arg(format!("-page={page}"))
        .arg(format!("-size={width}x{height}"))
        .arg("-aspect=no")
        .arg(file)
        .arg(&out)
        .status()
        .unwrap();
    assert!(ran.success());
    let ppm = std::fs::read(out).unwrap();
    // P6, its width, height and largest value, one white space, then the
    // pixels.
    let mut fields = 0;
    let mut at = 0;
    while fields < 4 {
        while ppm[at].is_ascii_whitespace() {
            at += 1;
        }
        let start = at;
        while !ppm[at].is_ascii_whitespace() {
            at += 1;
        }
        let field = std::str::from_utf8(&ppm[start..at]).unwrap();
        match fields {
            0 => assert_eq!(field, "P6"),
            1 => assert_eq!(field.parse::<u32>().unwrap(), width),
            2 => assert_eq!(field.parse::<u32>().unwrap(), height),
            _ => assert_eq!(field, "255"),
        }
        fields += 1;
    }
    ppm[at + 1..].to_vec()
}

/// An S-expression as `djvused` prints a zone: a list, or a word or string.
#[derive(Debug)]
enum Sexp {
    List(Vec<Sexp>),
    Atom(String),
    Text(String),
}

/// The S-expressions of `text`, as `djvused` prints them (strings with C
/// escapes).
fn sexps(text: &str) -> Vec<Sexp> {
    let bytes = text.as_bytes();
    let mut stack: Vec<Vec<Sexp>> = vec![Vec::new()];
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'(' => {
                stack.push(Vec::new());
                at += 1;
            }
            b')' => {
                let list = stack.pop().unwrap();
                stack.last_mut().unwrap().push(Sexp::List(list));
                at += 1;
            }
            b'"' => {
                let mut out = Vec::new();
                at += 1;
                while bytes[at] != b'"' {
                    if bytes[at] == b'\\' {
                        at += 1;
                        if bytes[at].is_ascii_digit() {
                            let digits = &text[at..at + 3];
                            out.push(u8::from_str_radix(digits, 8).unwrap());
                            at += 3;
                            continue;
                        }
                        out.push(match bytes[at] {
                            b'n' => b'\n',
                            b't' => b'\t',
                            b'r' => b'\r',
                            b'v' => 0x0B,
                            b'f' => 0x0C,
                            b'b' => 0x08,
                            b'a' => 0x07,
                            other => other,
                        });
                    } else {
                        out.push(bytes[at]);
                    }
                    at += 1;
                }
                at += 1;
                let text = String::from_utf8(out).unwrap();
                stack.last_mut().unwrap().push(Sexp::Text(text));
            }
            byte if byte.is_ascii_whitespace() => at += 1,
            _ => {
                let start = at;
                while at < bytes.len() && !b"()\" \n\t".contains(&bytes[at]) {
                    at += 1;
                }
                stack
                    .last_mut()
                    .unwrap()
                    .push(Sexp::Atom(text[start..at].to_owned()));
            }
        }
    }
    stack.pop().unwrap()
}

/// The leaves of a zone tree, in order: each one's text (trimmed) and box
/// (its left, bottom, right and top, from the page's bottom left corner).
fn leaves(sexp: &Sexp, out: &mut Vec<(String, [f32; 4])>) {
    let Sexp::List(items) = sexp else { return };
    if let Some(Sexp::Text(text)) = items.last() {
        let number = |n: usize| match &items[n] {
            Sexp::Atom(atom) => atom.parse::<f32>().unwrap(),
            other => panic!("{other:?} is no number"),
        };
        let text = text.trim();
        if !text.is_empty() {
            out.push((
                text.to_owned(),
                [number(1), number(2), number(3), number(4)],
            ));
        }
        return;
    }
    for item in items {
        leaves(item, out);
    }
}

/// `rect`, a box on a page as shown that is `width` by `height` pixels as
/// stored and turned `rotation` quarters counter-clockwise, as the zones give
/// it: its left, bottom, right and top in pixels from the stored page's
/// bottom left corner.
fn stored(
    rect: PageRect,
    (width, height): (f32, f32),
    rotation: u32,
) -> [f32; 4] {
    let PageRect { x0, y0, x1, y1 } = rect;
    // Fractions of the page as stored, from its top left corner.
    let (sx0, sy0, sx1, sy1) = match rotation {
        0 => (x0, y0, x1, y1),
        // A quarter counter-clockwise: the stored page's top runs down the
        // shown page's left edge, its left edge along the shown page's foot.
        1 => (1.0 - y1, x0, 1.0 - y0, x1),
        2 => (1.0 - x1, 1.0 - y1, 1.0 - x0, 1.0 - y0),
        3 => (y0, 1.0 - x1, y1, 1.0 - x0),
        _ => panic!("rotation {rotation}"),
    };
    [
        sx0 * width,
        height - sy1 * height,
        sx1 * width,
        height - sy0 * height,
    ]
}

#[test]
fn pages_and_words_are_as_djvulibre_draws_and_reads_them() {
    if !djvulibre() {
        eprintln!(
            "skipped: the comparison with DjVuLibre (ddjvu can't be started)"
        );
        return;
    }
    for name in ["alice.djvu", "made.djvu", "huck.djvu"] {
        let path = fixture(name);
        let file = opened(&path);
        for u in 0..file.count() {
            let page = u + 1;
            // The page drawn at its own size, as stored and turned.
            let size = file.pixels(u);
            let shown =
                DjvuPageImage::new(std::sync::Arc::clone(&file), u).unwrap();
            let ours = shown.render(size).unwrap();
            let (share, mean) =
                compared(&ours.pixels, &ddjvu(&path, page, size));
            eprintln!(
                "{name} page {page}: {share:.5} of pixels differ, \
                 by {mean:.4} on average"
            );
            assert!(
                share <= MOST_DIFFERING && mean <= MOST_MEAN,
                "{name} page {page}: {share} differ, {mean} on average"
            );

            // At about a third of its size, as few fits a scan to a column
            // of text.
            let scaled = |side: u32| (f64::from(side) * SMALL).round() as u32;
            let small = (scaled(size.0), scaled(size.1));
            let ours = shown.render(small).unwrap();
            let (_, mean) =
                compared(&ours.pixels, &ddjvu(&path, page, small));
            eprintln!(
                "{name} page {page} at {small:?}: by {mean:.4} on average"
            );
            assert!(
                mean <= MOST_MEAN_SMALL,
                "{name} page {page} at {small:?}: {mean} on average"
            );

            // Each word where the zones put it.
            let said = djvused(&path, &format!("select {page}; size"));
            let field = |key: &str| {
                said.split_whitespace()
                    .find_map(|pair| pair.strip_prefix(key))
                    .map_or(0, |value| value.parse::<u32>().unwrap())
            };
            let own = (field("width=") as f32, field("height=") as f32);
            let rotation = field("rotation=");
            let mut expected = Vec::new();
            for sexp in
                sexps(&djvused(&path, &format!("select {page}; print-txt")))
            {
                leaves(&sexp, &mut expected);
            }
            let words = file.words(u).unwrap();
            assert_eq!(
                words.len(),
                expected.len(),
                "{name} page {page}: {} words, {} in DjVuLibre's reading",
                words.len(),
                expected.len()
            );
            for ((text, rect), (their_text, their_box)) in
                words.iter().zip(&expected)
            {
                assert_eq!(text, their_text, "{name} page {page}");
                let ours = stored(*rect, own, rotation);
                let near = ours
                    .iter()
                    .zip(their_box)
                    .all(|(a, b)| (a - b).abs() < 0.5);
                assert!(
                    near,
                    "{name} page {page} {text}: {ours:?}, not {their_box:?}"
                );
            }
            eprintln!(
                "{name} page {page}: {} words as DjVuLibre reads them",
                words.len()
            );
        }
    }
}
