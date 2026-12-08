//! A `StreamDocument` over a real file that changes.

use std::io::Write;
use std::sync::Arc;

use few_doc::{BlockId, Document, LineNumber, Refresh, StyledLine, Styler};
use few_stream::{FileStore, StreamDocument};
use ratatui_core::style::Style;

/// Shows each line's bytes as text, unstyled.
struct Plain;
impl Styler for Plain {
    type State = ();
    fn initial(&self) {}
    fn advance(&self, _: &[u8], _: &mut ()) {}
    fn style(&self, line: &[u8], _: &mut (), out: &mut StyledLine) {
        out.push(&String::from_utf8_lossy(line), Style::new());
    }
    fn plain_text(&self, line: &[u8], out: &mut String) {
        out.push_str(&String::from_utf8_lossy(line));
    }
}

fn text(d: &dyn Document, id: BlockId) -> String {
    d.block(id).as_line().unwrap().text().to_owned()
}

/// `PREFIX n` for each `n` in `lines`, one a line.
fn lines_of(prefix: &str, lines: std::ops::RangeInclusive<u32>) -> Vec<u8> {
    lines
        .flat_map(|n| format!("{prefix} {n}\n").into_bytes())
        .collect()
}

/// Counts the lines to the end, on a thread for a long text.
fn count_all(d: &dyn Document) {
    let counting = d.start_background(Arc::new(|_| {})).unwrap();
    while !counting.is_finished() {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

#[test]
fn a_file_grown_cut_short_or_written_anew_shows_fresh_text_and_lines() {
    // Past one cache block and one count checkpoint (64 KiB each).
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.txt");
    std::fs::write(&path, lines_of("old", 1..=10_000)).unwrap();
    let d =
        StreamDocument::new(Arc::new(FileStore::open(&path).unwrap()), Plain);
    count_all(&d);
    assert_eq!(d.total_lines(), Some(10_000));
    let first: Vec<BlockId> =
        std::iter::successors(d.first(), |&b| d.next(b))
            .take(50)
            .collect();
    for &b in &first {
        text(&d, b);
    }

    // Written again from the start, longer, before few looked again:
    // the lines start elsewhere now.
    std::fs::write(&path, lines_of("new line", 1..=20_000)).unwrap();
    assert_eq!(d.refresh(), Refresh::Rewritten);
    assert_eq!(d.total_lines(), None, "the old count is gone");
    let all: Vec<String> = std::iter::successors(d.first(), |&b| d.next(b))
        .map(|b| text(&d, b))
        .collect();
    let want: Vec<String> =
        (1..=20_000).map(|n| format!("new line {n}")).collect();
    assert_eq!(all, want, "no old text survives");
    count_all(&d);
    let line = d.block_for_line(12_345).unwrap();
    assert_eq!(text(&d, line), "new line 12345");
    assert_eq!(d.line_number(line), LineNumber::Known(12_345));

    // Growth of the new text is growth again, and a line it finishes reads
    // whole.
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    file.write_all(b"new line 20001\nunfinished").unwrap();
    assert_eq!(d.refresh(), Refresh::Grew);
    let last = d.last().unwrap();
    assert_eq!(text(&d, last), "unfinished");
    file.write_all(b" line\n").unwrap();
    assert_eq!(d.refresh(), Refresh::Grew);
    assert_eq!(text(&d, last), "unfinished line");

    // Cut short: no old text or line number survives.
    std::fs::write(&path, b"z\ny\n").unwrap();
    assert_eq!(d.refresh(), Refresh::Shrank);
    assert_eq!(text(&d, BlockId(0)), "z");
    assert_eq!(d.line_number(BlockId(2)), LineNumber::Pending);
    count_all(&d);
    assert_eq!(d.total_lines(), Some(2));
}
