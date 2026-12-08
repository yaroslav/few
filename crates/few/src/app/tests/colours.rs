//! Colours other programs made, and man pages: shown in their looks, as
//! codes with `-r`, named in the info box, and found in standard input by a
//! second look when its first bytes were plain.

use std::path::PathBuf;

use super::stdin::{Piped, info, plain_opts, rows, run};
use super::*;

/// A temporary directory, removed on drop.
pub(super) struct Dir(PathBuf);

impl Dir {
    pub(super) fn new(tag: &str) -> Dir {
        let path = std::env::temp_dir()
            .join(format!("few-colours-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Dir(path)
    }

    pub(super) fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Options from `args`, unanimated, without a scrollbar, with one bottom row
/// unless `args` say `--keys-line` (`--no-keys-line` first: the text heights
/// here were written for one bottom row).
pub(super) fn options(args: &[&str]) -> Options {
    let args: Vec<_> = (["--no-keys-line"].iter().chain(args))
        .map(std::ffi::OsString::from)
        .collect();
    Options {
        animation: false,
        scrollbar: false,
        ..Options::parse(None, None, &args).unwrap()
    }
}

/// `n` plain lines from `from` on, `line N` each.
fn plain_lines(from: usize, n: usize) -> Vec<u8> {
    (from..from + n)
        .flat_map(|i| format!("line {i}\n").into_bytes())
        .collect()
}

#[test]
fn n_after_the_second_look_goes_on_from_the_match_where_it_shows_now() {
    let mut p = red_foo_after_a_plain_line();
    press(&mut p.app, "/foo");
    let asked = feed(&mut p.app, [enter()]);
    run(&mut p.app, asked);
    p.end(None);
    assert_eq!(info(&mut p.app, "Format").as_deref(), Some("ANSI colours"));
    // The second `foo` on the line, not one past the end of its line.
    press_and_run(&mut p, "n");
    assert_eq!(p.app.message(), None);
}

#[test]
fn a_start_search_waiting_at_the_second_look_lands_in_the_new_text() {
    let mut p =
        super::stdin::started_with(StartCmd::Search("foo".to_owned()));
    p.write(&plain_lines(1, 20));
    // The search over what came next is still running when the stream ends.
    let _running = p.write_unrun(b"\x1b[31mfoo\x1b[0m\n");
    p.end(None);
    // The text ended: the match lands as a file's start search does, on the
    // last page.
    assert_eq!(top_line(&p.app), 13);
    assert_eq!(rows(&mut p.app)[8], "foo");
    // Nothing waits any more: Ctrl+C quits at once.
    assert!(quits(&feed(&mut p.app, [ctrl('c')])));
}

/// A stream whose first read is a plain line and whose second has `foo`
/// twice, the first in red: as codes, the first `foo` starts at 6, the
/// second at 15; in colour at 0 and 4.
fn red_foo_after_a_plain_line() -> Piped {
    let mut p = Piped::new(plain_opts(), 40, 10);
    p.write(b"plain\n");
    p.write(b"\x1b[31mfoo\x1b[0m foo\n");
    p
}

/// Presses `keys` and does what they ask for, searches included.
fn press_and_run(p: &mut Piped, keys: &str) {
    let asked = press(&mut p.app, keys);
    run(&mut p.app, asked);
}
