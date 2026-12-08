//! Two views of one file: an SVG's preview, its picture, and its source,
//! highlighted as XML. `v` (`s` in the less preset) flips between them; each
//! keeps its own place and marks, a search looks through the one shown, only
//! the one shown is highlighted, and a file with one view says so. A picture
//! written anew as a table (or the other way) has the other view of what it
//! is now.

use std::path::Path;

use few_graphics::Protocol;

use super::colours::{Dir, options};
use super::images::{decode, graphics, placeholder, shown_with};
use super::stdin::{info, rows, run};
use super::*;
use crate::origin::{FileOrigin, Highlighting};

/// An SVG `width`×`height` px whose source takes twenty short lines: its
/// opening tag on two, a square on each of the next seventeen, its closing
/// tag.
pub(super) fn svg(width: u32, height: u32) -> String {
    let mut source = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\"\n     width=\"{width}\" \
         height=\"{height}\">\n"
    );
    for x in 0..17 {
        source += &format!("<rect x=\"{x}\" width=\"1\" height=\"1\"/>\n");
    }
    source + "</svg>\n"
}

/// The first line of [`svg`]'s source.
const FIRST_LINE: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\"";

/// The file at `path` as few opens it with `opts`, called `pic.svg`.
pub(super) fn svg_view(path: &Path, opts: &Options) -> FileView {
    let origin = FileOrigin::new(path.to_owned())
        .with_highlighting(Highlighting::of(opts));
    FileView::open("pic.svg".to_owned(), Arc::new(origin)).unwrap()
}

/// `files` with `opts`, at `size`, in a kitty terminal with 10×20 px cells.
fn kitty(files: Vec<FileView>, opts: Options, size: (u16, u16)) -> App {
    shown_with(Some(Protocol::Kitty), App::new(files, opts, size))
}

/// The file at `path` as `args` say (unanimated, without a scrollbar), at
/// `size`, in a kitty terminal, its picture drawn.
fn showing(path: &Path, args: &[&str], size: (u16, u16)) -> App {
    let opts = options(args);
    let mut a = kitty(vec![svg_view(path, &opts)], opts, size);
    frame(&mut a);
    decode(&mut a);
    a
}

/// Presses `keys` and does what the runtime would of what they ask for
/// (line counts, searches).
fn press_run(a: &mut App, keys: &str) -> Vec<Command> {
    let out = press(a, keys);
    run(a, out)
}

#[test]
fn a_picture_drawn_for_the_file_as_it_was_never_shows_for_what_replaced_it() {
    let png = include_bytes!(
        "../../../../formats/few-fmt-image/tests/fixtures/quadrants.png"
    );
    let dir = Dir::new("views-old-render");
    let path = dir.file("pic.svg", svg(100, 50).as_bytes());
    let opts = options(&[]);
    let mut a = kitty(vec![svg_view(&path, &opts)], opts, (40, 10));
    frame(&mut a);
    let job = a.take_decode().expect("the SVG is drawn");
    let drawn = job.run();
    // Before the drawing is told: the source shows, and the file becomes
    // a PNG.
    press_run(&mut a, "v");
    std::fs::write(&path, png).unwrap();
    press_run(&mut a, "j");
    assert_eq!(info(&mut a, "Image").as_deref(), Some("PNG, 64×32 px"));
    frame(&mut a);
    feed(&mut a, [drawn]);
    let f = frame(&mut a);
    assert!(f.graphics.is_empty(), "nothing of the SVG is sent");
    let own = a.take_decode().expect("the PNG is drawn");
    assert_eq!(own.fit.px, (64, 32));
    feed(&mut a, [own.run()]);
    let sent = graphics(&frame(&mut a)).concat();
    let sent = String::from_utf8_lossy(&sent);
    assert!(sent.contains(",c=7,r=2,"), "the PNG's own: {sent:?}");
}

#[test]
fn the_source_of_an_svg_gone_from_disk_says_why_it_cant_be_shown() {
    let dir = Dir::new("views-gone");
    let path = dir.file("pic.svg", svg(100, 50).as_bytes());
    let mut a = showing(&path, &[], (40, 10));
    std::fs::remove_file(&path).unwrap();
    press_run(&mut a, "v");
    assert_eq!(
        a.message(),
        Some("Can't show the source of pic.svg: No such file or directory")
    );
    assert_eq!(symbol(&frame(&mut a), 15, 0), placeholder(0, 0));
    // Back on disk, it shows.
    std::fs::write(&path, svg(100, 50)).unwrap();
    press_run(&mut a, "v");
    assert_eq!(rows(&mut a)[0], FIRST_LINE);
}

#[test]
fn a_followed_source_whose_name_is_gone_shows_what_its_open_file_holds() {
    use std::io::{Seek, Write};
    let short = "<svg>\n<!-- cut -->\n</svg>\n".to_owned();
    // Longer than the source, every byte of it written anew.
    let long = svg(100, 50).replace('<', "[") + "<!-- more -->\n";
    // (the file's new text, the notice)
    for (text, notice) in [
        (short, "The file got shorter, reloaded"),
        (long, "The file changed on disk, reloaded"),
    ] {
        let dir = Dir::new("views-followed-gone");
        let path = dir.file("pic.svg", svg(100, 50).as_bytes());
        let mut a = showing(&path, &[], (40, 10));
        press_run(&mut a, "vF");
        frame(&mut a);
        // The name goes; the file stays open, and is written anew.
        let mut file =
            std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        file.set_len(0).unwrap();
        file.rewind().unwrap();
        file.write_all(text.as_bytes()).unwrap();
        let poll = AppEvent::Tick(Instant::now() + Duration::from_secs(60));
        let out = feed(&mut a, [poll]);
        run(&mut a, out);
        let lines: Vec<&str> = text.lines().collect();
        let end = &lines[lines.len().saturating_sub(9)..];
        let shown = rows(&mut a);
        assert_eq!(shown[..end.len()], *end, "{shown:?}");
        assert!(
            shown[end.len()..9].iter().all(String::is_empty),
            "{shown:?}"
        );
        assert_eq!(a.message(), Some(notice));
    }
}
