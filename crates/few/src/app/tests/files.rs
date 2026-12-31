//! Pictures through files: the question whether the terminal reads a
//! picture from a file, asked with the first picture row, and what its
//! answer decides; pictures and pages sent through files, sent again, and
//! every file few wrote either handed to the terminal or deleted.

use std::collections::{BTreeSet, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicU32;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use few_graphics::Protocol;
use proptest::prelude::*;

use super::anim::fake_clock;
use super::images::{
    decode, graphics, kitty_app, picture, refusal, reply, says, shown_with,
    starts,
};
use super::pages::ids_drawn;
use super::*;
use crate::picture_files::{PictureFiles, Sending};
use crate::test_image::TestImage;

/// A directory of its own for a test, gone with it.
pub(super) struct Dir(pub(super) PathBuf);

impl Dir {
    pub(super) fn new() -> Dir {
        static MADE: AtomicU32 = AtomicU32::new(0);
        let n = MADE.fetch_add(1, SeqCst);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("few-files-{pid}-{n}"));
        fs::create_dir_all(&path).unwrap();
        Dir(path)
    }

    /// The paths of the files in it, sorted.
    pub(super) fn files(&self) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = match fs::read_dir(&self.0) {
            Ok(entries) => {
                entries.map(|entry| entry.unwrap().path()).collect()
            }
            Err(_) => Vec::new(),
        };
        paths.sort();
        paths
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Picture files in `dir`, as process 4242 writes them.
pub(super) fn files_in(dir: &Dir) -> PictureFiles {
    PictureFiles::in_dir(dir.0.clone(), 4242)
}

/// The path of file `n` that process 4242 writes in `dir`.
pub(super) fn named(dir: &Dir, n: u32) -> PathBuf {
    dir.0
        .join(format!("tty-graphics-protocol-few-4242-{n}.rgba"))
}

/// The terminal read the question's file and says so.
pub(super) fn file_ok() -> AppEvent {
    reply(Reply::KittyGraphics(b"i=30;OK".to_vec()))
}

/// A first frame asks the file question; the terminal reads the file and
/// deletes it, as kitty and Ghostty do, and says so.
pub(super) fn confirmed(a: &mut App, dir: &Dir) {
    frame(a);
    a.take_probe().expect("the file question");
    fs::remove_file(named(dir, 1)).unwrap();
    feed(a, [file_ok()]);
    assert_eq!(a.sending(), Some(Sending::Files));
}

// ---- pictures through files ----

/// Each kitty command in `bytes`: its keys and its payload.
fn commands(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut rest = bytes;
    while let Some(start) = rest.windows(3).position(|w| w == b"\x1b_G") {
        let body = &rest[start + 3..];
        let end = body.windows(2).position(|w| w == b"\x1b\\").unwrap();
        let command = &body[..end];
        let (keys, payload) = match command.iter().position(|&b| b == b';') {
            Some(at) => (&command[..at], command[at + 1..].to_vec()),
            None => (command, Vec::new()),
        };
        out.push((String::from_utf8(keys.to_vec()).unwrap(), payload));
        rest = &body[end + 2..];
    }
    out
}

/// The files `f`'s transmissions name (`t=t`), in order, each with the
/// keys of its command.
pub(super) fn files_sent(f: &Frame) -> Vec<(String, PathBuf)> {
    let mut sent = Vec::new();
    for g in &f.graphics {
        for (keys, payload) in commands(&g.bytes) {
            if keys.split(',').any(|k| k == "t=t") {
                let path =
                    String::from_utf8(STANDARD.decode(payload).unwrap())
                        .unwrap();
                sent.push((keys, PathBuf::from(path)));
            }
        }
    }
    sent
}

/// What the terminal does with `f`'s transmissions through files: reads
/// each file, which must be there, and deletes it. Their keys and their
/// bytes, in order.
pub(super) fn read_as_the_terminal(f: &Frame) -> Vec<(String, Vec<u8>)> {
    let read = |(keys, path): (String, PathBuf)| {
        let bytes = fs::read(&path)
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        fs::remove_file(&path).unwrap();
        (keys, bytes)
    };
    files_sent(f).into_iter().map(read).collect()
}

/// `doc.pdf` of `pages` at 40×24 in a kitty terminal with 10×20 px cells,
/// no scrollbar, whose pictures may go through files in `dir`.
fn pages_kitty(pages: &[Arc<TestImage>], dir: &Dir) -> App {
    let opts = Options {
        scrollbar: false,
        ..opts_for(Preset::Default)
    };
    let view = crate::test_image::pages_view("doc.pdf", pages);
    let mut a = shown_with(
        Some(Protocol::Kitty),
        App::new(vec![view], opts, (40, 24)),
    );
    a.set_picture_files(Some(files_in(dir)));
    fake_clock(&mut a);
    a
}

/// Draws frames, running what each asks for, until none asks; the
/// terminal reads what each sends.
fn drawn_and_read(a: &mut App) {
    loop {
        read_as_the_terminal(&frame(a));
        let Some(job) = a.take_decode() else {
            return;
        };
        feed(a, [job.run()]);
    }
}

#[test]
fn a_page_sent_again_is_written_again_from_its_drawing() {
    let dir = Dir::new();
    let pages: Vec<_> = (0..1).map(|_| TestImage::new((400, 100))).collect();
    let mut a = pages_kitty(&pages, &dir);
    confirmed(&mut a, &dir);
    drawn_and_read(&mut a);
    assert_eq!(pages[0].renders(), 1);
    a.take_image_cleanup(false);
    feed(&mut a, [AppEvent::Resumed]);
    let f = frame(&mut a);
    assert!(
        f.graphics.is_empty() && super::images::image_cells(&f).is_empty()
    );
    let job = a.take_decode().expect("the page is written again");
    feed(&mut a, [job.run()]);
    assert_eq!(pages[0].renders(), 1, "not drawn again");
    let f = frame(&mut a);
    let sent = read_as_the_terminal(&f);
    assert_eq!(sent.len(), 1);
    assert!(
        sent[0].0.starts_with("a=T,U=1,f=32,t=t,s=360,v=100,"),
        "{}",
        sent[0].0
    );
    assert!(dir.files().is_empty());
}

#[test]
fn every_page_the_terminal_answers_an_error_for_is_drawn_again_through_it() {
    let dir = Dir::new();
    let pages: Vec<_> = (0..3).map(|_| TestImage::new((400, 100))).collect();
    let mut a = pages_kitty(&pages, &dir);
    confirmed(&mut a, &dir);
    // Each page goes out through a file; the terminal reads none of them
    // and says so for each.
    let mut ids = Vec::new();
    loop {
        let f = frame(&mut a);
        for (keys, path) in files_sent(&f) {
            ids.extend(
                keys.split(',')
                    .find_map(|k| k.strip_prefix("i="))
                    .map(str::to_owned),
            );
            fs::remove_file(path).unwrap();
        }
        let Some(job) = a.take_decode() else {
            break;
        };
        feed(&mut a, [job.run()]);
    }
    assert_eq!(ids.len(), 3, "{ids:?}");
    for id in &ids {
        let error = format!("i={id};EBADF:not a picture");
        feed(&mut a, [reply(Reply::KittyGraphics(error.into_bytes()))]);
    }
    assert_eq!(a.sending(), Some(Sending::Direct));
    let renders = || pages.iter().map(|p| p.renders()).collect::<Vec<_>>();
    assert_eq!(renders(), [1, 1, 1]);
    // Every one of them is drawn again, through the terminal.
    let mut direct = 0;
    loop {
        let f = frame(&mut a);
        assert!(files_sent(&f).is_empty());
        direct += graphics(&f)
            .iter()
            .filter(|g| starts(g, "\x1b_Ga=T,"))
            .count();
        let Some(job) = a.take_decode() else {
            break;
        };
        feed(&mut a, [job.run()]);
    }
    assert_eq!(renders(), [2, 2, 2]);
    assert_eq!(direct, 3);
}

#[test]
fn a_refusal_of_a_picture_sent_directly_keeps_files_on() {
    let dir = Dir::new();
    let (image, view) = picture((100, 50));
    let mut a = kitty_app(vec![view], (80, 10));
    a.set_picture_files(Some(files_in(&dir)));
    fake_clock(&mut a);
    // The first frame asks whether the terminal reads pictures from files;
    // the picture drawn meanwhile goes through the terminal.
    frame(&mut a);
    a.take_probe().expect("the file question");
    decode(&mut a);
    let f = frame(&mut a);
    assert!(files_sent(&f).is_empty());
    assert!(graphics(&f).iter().any(|g| starts(g, "\x1b_Ga=T,")));
    let ids = ids_drawn(&f);
    assert_eq!(ids.len(), 1, "{ids:?}");
    let id = *ids.first().unwrap();
    // An error about an image nothing holds, before any went through a
    // file, says nothing about files.
    let unheld = refusal(id + 100, "ENOENT: no such image");
    feed(&mut a, [unheld.clone()]);
    assert_eq!(a.sending(), Some(Sending::Unknown));
    // It reads the question's file, then refuses the picture.
    fs::remove_file(named(&dir, 1)).unwrap();
    feed(&mut a, [file_ok()]);
    assert_eq!(a.sending(), Some(Sending::Files));
    feed(&mut a, [refusal(id, "ENOMEM: out of memory")]);
    let f = frame(&mut a);
    let why = "the terminal refused it (ENOMEM: out of memory)";
    assert!(says(&f, &format!("[image: pic.png — {why}]")));
    assert_eq!(a.sending(), Some(Sending::Files));
    assert!(a.take_decode().is_none(), "drawn again");
    assert_eq!(image.renders(), 1);
    assert!(dir.files().is_empty());
    // While pictures go through files, the same error is about a file the
    // terminal couldn't read: they go through the terminal from then on.
    feed(&mut a, [unheld]);
    assert_eq!(a.sending(), Some(Sending::Direct));
}

/// What happens to two pictures shown through files, one step at a time.
#[derive(Clone, Debug)]
enum Act {
    /// A key: a zoom, or another file.
    Key(&'static str),
    /// The shell had the terminal a while: what it held is deleted, and
    /// few takes it back.
    Resume,
    /// The oldest job on its way ends.
    Land,
    /// The oldest job on its way fails.
    Fail,
    /// The terminal reads the files it was sent so far.
    Read,
    /// The events so far are drawn: a frame, and the job it asks for
    /// taken.
    Draw,
}

fn act() -> impl Strategy<Value = Act> {
    prop_oneof![
        3 => prop::sample::select(vec!["+", "-", "0", ":n", ":p"])
            .prop_map(Act::Key),
        1 => Just(Act::Resume),
        4 => Just(Act::Land),
        1 => Just(Act::Fail),
        2 => Just(Act::Read),
        5 => Just(Act::Draw),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// Whatever is zoomed, left, taken back from the shell, drawn or
    /// failed, in whatever batches the frames come between, and whether
    /// the jobs on their way at the end run or not, after every frame the
    /// files in the directory are exactly those the frames sent that the
    /// terminal has not read yet: few deletes every other file it wrote,
    /// and never one it sent.
    #[test]
    fn no_file_few_wrote_is_left_unless_the_terminal_was_handed_it(
        acts in prop::collection::vec(act(), 1..60),
        run_at_the_end in any::<bool>(),
    ) {
        let dir = Dir::new();
        // One decoded whole and kept, sent again from its pixels; one drawn
        // each time, sent again from its drawing.
        let whole =
            TestImage::decoding((300, 200), few_doc::Decoding::Whole);
        let one = crate::test_image::image_view("one.png", whole);
        let (_, two) = picture((160, 90));
        let mut a = kitty_app(vec![one, two], (40, 10));
        a.set_picture_files(Some(files_in(&dir)));
        fake_clock(&mut a);
        confirmed(&mut a, &dir);
        let mut jobs: VecDeque<_> = a.take_decode().into_iter().collect();
        let mut unread = BTreeSet::new();
        for act in acts {
            match act {
                Act::Key(keys) => {
                    press(&mut a, keys);
                }
                Act::Resume => {
                    a.take_image_cleanup(false);
                    feed(&mut a, [AppEvent::Resumed]);
                }
                Act::Land => {
                    if let Some(job) = jobs.pop_front() {
                        feed(&mut a, [job.run()]);
                    }
                }
                Act::Fail => {
                    if let Some(job) = jobs.pop_front() {
                        feed(&mut a, [job.failed("it failed".to_owned())]);
                    }
                }
                Act::Read => {
                    for path in std::mem::take(&mut unread) {
                        fs::remove_file(path).unwrap();
                    }
                }
                Act::Draw => {
                    let f = frame(&mut a);
                    for (_, path) in files_sent(&f) {
                        prop_assert!(
                            path.exists(),
                            "sent before it was written"
                        );
                        prop_assert!(unread.insert(path), "sent twice");
                    }
                    jobs.extend(a.take_decode());
                    let held: BTreeSet<_> = dir.files().into_iter().collect();
                    prop_assert_eq!(&held, &unread);
                }
            }
        }
        a.take_image_cleanup(false);
        drop(a);
        for job in jobs {
            if run_at_the_end {
                drop(job.run());
            }
        }
        let held: BTreeSet<_> = dir.files().into_iter().collect();
        prop_assert_eq!(held, unread);
    }
}
