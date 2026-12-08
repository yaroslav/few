//! Reloading: a file that changed on disk is taken in before the next key,
//! `r` / `R` reload on demand, and every reload checks the marks, the
//! previous position and the reading position against the new text.

use std::sync::atomic::{AtomicBool, AtomicU64};
use std::time::UNIX_EPOCH;

use proptest::prelude::*;

use super::*;

/// A file on a pretend disk: written in place, replaced by a new file under
/// its name (an editor's save), or removed, between two keys.
pub(super) struct Disk {
    state: Mutex<DiskState>,
    /// Written over the file right after the next opening (a save still
    /// in progress).
    busy: Mutex<Option<Vec<u8>>>,
    /// Written over the file right after it is next looked at.
    after_look: Mutex<Option<Vec<u8>>>,
    /// Openings fail although the file can be looked at.
    locked: AtomicBool,
}

struct DiskState {
    /// The file the name leads to; `None` once removed.
    file: Option<Arc<DiskFile>>,
    /// Changes when another file takes the name.
    inode: u64,
}

/// One file's bytes on the disk.
struct DiskFile {
    bytes: MemStore,
    /// Counts the writes: the modification time.
    writes: AtomicU64,
    /// Written over the file right after it is next refreshed.
    after_refresh: Mutex<Option<Vec<u8>>>,
}

impl DiskFile {
    fn new(bytes: Vec<u8>, writes: u64) -> Arc<DiskFile> {
        Arc::new(DiskFile {
            bytes: MemStore::new(bytes),
            writes: AtomicU64::new(writes),
            after_refresh: Mutex::new(None),
        })
    }

    fn write(&self, bytes: Vec<u8>) {
        self.writes.fetch_add(1, SeqCst);
        self.bytes.set(bytes);
    }
}

impl ByteStore for DiskFile {
    fn len(&self) -> u64 {
        self.bytes.len()
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.bytes.read_at(offset, buf)
    }
    fn refresh(&self) -> io::Result<Refresh> {
        let outcome = self.bytes.refresh();
        if let Some(more) = self.after_refresh.lock().unwrap().take() {
            self.write(more);
        }
        outcome
    }
}

impl Disk {
    pub(super) fn new(bytes: Vec<u8>) -> Arc<Disk> {
        Arc::new(Disk {
            state: Mutex::new(DiskState {
                file: Some(DiskFile::new(bytes, 0)),
                inode: 1,
            }),
            busy: Mutex::new(None),
            after_look: Mutex::new(None),
            locked: AtomicBool::new(false),
        })
    }

    /// Writes `bytes` over the file: an open copy sees them at once.
    pub(super) fn write(&self, bytes: Vec<u8>) {
        let mut s = self.state.lock().unwrap();
        match &s.file {
            Some(file) => file.write(bytes),
            None => s.file = Some(DiskFile::new(bytes, 1)),
        }
    }

    /// Puts a new file with `bytes` under the name, with the old one's
    /// modification time: an open copy keeps the old bytes.
    pub(super) fn replace(&self, bytes: Vec<u8>) {
        let mut s = self.state.lock().unwrap();
        let writes = s.file.as_ref().map_or(0, |f| f.writes.load(SeqCst));
        s.inode += 1;
        s.file = Some(DiskFile::new(bytes, writes));
    }

    pub(super) fn remove(&self) {
        self.state.lock().unwrap().file = None;
    }

    /// The next opening finds the file still being written: `more` lands
    /// right after it.
    pub(super) fn busy(&self, more: Vec<u8>) {
        *self.busy.lock().unwrap() = Some(more);
    }

    /// Whether the file can be opened (it can always be looked at).
    pub(super) fn lock(&self, locked: bool) {
        self.locked.store(locked, SeqCst);
    }

    /// `more` is written over the file right after it is next refreshed.
    pub(super) fn after_refresh(&self, more: Vec<u8>) {
        let s = self.state.lock().unwrap();
        *s.file.as_ref().unwrap().after_refresh.lock().unwrap() = Some(more);
    }

    /// The file as few opens it, its lines counted.
    pub(super) fn view(self: &Arc<Disk>, name: &str) -> FileView {
        let doc = self.open().unwrap();
        let mut fv = FileView::new(name.to_owned(), doc.clone())
            .with_origin(self.clone(), self.stamp());
        fv.counter = doc.start_background(Arc::new(|_| {}));
        fv
    }
}

const MISSING: &str = "No such file or directory";

impl Origin for Disk {
    fn stamp(&self) -> Result<Stamp, LookError> {
        let s = self.state.lock().unwrap();
        let file = s
            .file
            .as_ref()
            .ok_or_else(|| LookError::Missing(MISSING.to_owned()))?;
        let stamp = Stamp {
            len: file.len(),
            modified: Some(
                UNIX_EPOCH + Duration::from_secs(file.writes.load(SeqCst)),
            ),
            identity: Some((1, s.inode)),
        };
        if let Some(more) = self.after_look.lock().unwrap().take() {
            file.write(more);
        }
        Ok(stamp)
    }

    fn open(&self) -> Result<Arc<dyn Document>, String> {
        if self.locked.load(SeqCst) {
            return Err("Permission denied".to_owned());
        }
        let file = self.state.lock().unwrap().file.clone().ok_or(MISSING)?;
        let doc = Arc::new(StreamDocument::new(file.clone(), PlainStyler));
        if let Some(more) = self.busy.lock().unwrap().take() {
            file.write(more);
        }
        Ok(doc)
    }
}

/// `n` numbered lines on the disk, shown at 40×10.
fn on_disk(n: usize, preset: Preset) -> (App, Arc<Disk>) {
    let disk = Disk::new(lines_text(&refs(&numbered(n))));
    (showing(&disk, preset), disk)
}

/// The app showing `disk`'s file at 40×10.
fn showing(disk: &Arc<Disk>, preset: Preset) -> App {
    App::new(vec![disk.view("t.txt")], opts_for(preset), (40, 10))
}

/// Presses `keys` one by one, counting lines again wherever the app asks,
/// as the runtime does.
fn type_keys(a: &mut App, keys: &str) -> Vec<Command> {
    let mut all = Vec::new();
    for c in keys.chars() {
        let out = feed(a, [key(c)]);
        for file in restarts(&out) {
            let doc = a.files[file].doc.clone();
            a.files[file].counter = doc.start_background(Arc::new(|_| {}));
        }
        all.extend(out);
    }
    all
}

/// [`numbered`] lines with the break after every odd line turned into a
/// space: the same bytes at the same places, but each line now holds two.
fn joined_in_pairs(n: usize) -> Vec<u8> {
    let mut bytes = lines_text(&refs(&numbered(n)));
    let mut odd = true;
    for b in bytes.iter_mut().filter(|b| **b == b'\n') {
        if odd {
            *b = b' ';
        }
        odd = !odd;
    }
    bytes
}

/// [`numbered`] lines with the first one written `Line 1`: the same lines
/// at the same places, but not the bytes they were.
pub(super) fn rewritten(n: usize) -> Vec<u8> {
    let mut bytes = lines_text(&refs(&numbered(n)));
    bytes[0] = b'L';
    bytes
}

/// Row `y` without trailing blanks.
fn row(f: &Frame, y: u16) -> String {
    row_text(f, y).trim_end().to_owned()
}

/// No row of `f` shows a read error in place of text.
fn no_read_errors(f: &Frame) -> bool {
    (0..f.height()).all(|y| !row_text(f, y).contains("Can't read"))
}

const CHANGED: &str = "The file changed on disk, reloaded";

// ---- noticed on the next key ----

#[test]
fn a_file_changed_on_disk_is_taken_in_before_the_next_key() {
    // (what happened, the new bytes, the top row once `j` is handled)
    let mut longer = joined_in_pairs(100);
    longer.extend(lines_text(&["line 101", "line 102"]));
    let cases = [
        // The view was past the new end: it shows the end.
        ("cut short", lines_text(&refs(&numbered(30))), "line 22"),
        // The top line now starts half way into a line: the view starts
        // with that line.
        (
            "rewritten at the same size",
            joined_in_pairs(100),
            "line 51 line 52",
        ),
        // Longer, but not by lines added at the end.
        ("rewritten and longer", longer, "line 51 line 52"),
    ];
    for (what, bytes, top) in cases {
        let (mut a, disk) = on_disk(100, Preset::Default);
        type_keys(&mut a, "50g");
        let mut f = Frame::new(40, 10);
        a.compose(&mut f);
        disk.write(bytes);
        let out = type_keys(&mut a, "j");
        assert_eq!(restarts(&out), [0], "{what}: counted again");
        assert_eq!(a.message(), Some(CHANGED), "{what}");
        assert_eq!(
            a.compose(&mut f),
            None,
            "{what}: drawn anew, not shifted"
        );
        assert!(row(&f, 0).starts_with(top), "{what}: {:?}", row(&f, 0));
        assert!(no_read_errors(&f), "{what}");
    }
}

// ---- a file still being written to ----

const GONE: &str = "Can't reload t.txt: No such file or directory";

#[test]
fn a_name_missing_for_a_moment_is_an_editor_saving_not_an_error() {
    let (mut a, disk) = on_disk(100, Preset::Default);
    disk.remove();
    let out = type_keys(&mut a, "j");
    assert_eq!(a.message(), None);
    assert!(restarts(&out).is_empty());
    assert!(row(&frame(&mut a), 0).starts_with("line 2"), "the old view");
    // The new file arrives under the name: taken in on the next key.
    disk.write(lines_text(&["saved"]));
    type_keys(&mut a, "j");
    assert_eq!(a.message(), Some(CHANGED));
    assert!(row(&frame(&mut a), 0).starts_with("saved"));
    // Asked for, a missing file is an error at once.
    disk.remove();
    type_keys(&mut a, "r");
    assert_eq!(a.message(), Some(GONE));
    assert_eq!(status_style(&mut a, "Can't reload"), (Color::Red, false));
}

#[test]
fn a_name_still_missing_at_the_next_key_is_said_once() {
    let (mut a, disk) = on_disk(100, Preset::Default);
    disk.remove();
    type_keys(&mut a, "j");
    assert_eq!(a.message(), None);
    type_keys(&mut a, "j");
    assert_eq!(a.message(), Some(GONE));
    type_keys(&mut a, "j");
    assert_eq!(a.message(), None, "said once");
    assert_eq!(top_line(&a), 4, "the old view goes on working");
}

#[test]
fn a_file_still_being_written_is_taken_in_on_the_next_key() {
    let (mut a, disk) = on_disk(100, Preset::Default);
    let saved: Vec<String> = (1..=100).map(|i| format!("LINE {i}")).collect();
    disk.replace(lines_text(&refs(&saved[..50])));
    disk.busy(lines_text(&refs(&saved)));
    let out = type_keys(&mut a, "j");
    assert_eq!(a.message(), None, "not half a file");
    assert!(restarts(&out).is_empty());
    assert!(row(&frame(&mut a), 0).starts_with("line 2"), "the old view");
    type_keys(&mut a, "j");
    assert_eq!(a.message(), Some(CHANGED));
    assert_eq!(a.files[0].doc.len_bytes(), disk.stamp().unwrap().len);
}

// ---- on demand ----

// ---- marks and the previous position ----

#[test]
fn a_file_that_can_be_seen_but_not_opened_is_taken_in_once_it_can() {
    // Another file under the name: it has to be opened.
    let (mut a, disk) = on_disk(100, Preset::Default);
    disk.replace(lines_text(&["new"]));
    disk.lock(true);
    type_keys(&mut a, "j");
    assert_eq!(a.message(), Some("Can't reload t.txt: Permission denied"));
    type_keys(&mut a, "j");
    assert_eq!(a.message(), None, "said once");
    // Readable again, though its size and time stayed the same.
    disk.lock(false);
    type_keys(&mut a, "j");
    assert_eq!(a.message(), Some(CHANGED));
    assert!(row(&frame(&mut a), 0).starts_with("new"));
}

#[test]
fn text_that_did_not_come_from_a_file_cannot_be_reloaded() {
    let mut a = app_lines(20, Preset::Default);
    let out = press(&mut a, "r");
    assert_eq!(a.message(), Some("Can't reload test.txt"));
    assert!(restarts(&out).is_empty());
}

#[test]
fn a_write_right_after_follow_mode_read_the_file_is_taken_in_by_the_next_key()
{
    let (mut a, disk) = on_disk(50, Preset::Default);
    type_keys(&mut a, "F");
    disk.write(lines_text(&refs(&numbered(60))));
    disk.after_refresh(lines_text(&refs(&numbered(70))));
    feed(&mut a, [AppEvent::Tick(Instant::now())]);
    // `k` stops following; `j` looks at the file: lines added, taken in
    // quietly.
    let out = type_keys(&mut a, "kj");
    assert_eq!(restarts(&out), [0]);
    assert_eq!(a.message(), None);
    type_keys(&mut a, "G");
    assert!(row(&frame(&mut a), 8).starts_with("line 70"));
}

#[test]
fn a_running_search_goes_on_in_the_reloaded_text_and_ctrl_c_still_stops_it() {
    let (mut a, disk) = on_disk(100, Preset::Default);
    press(&mut a, "/line 9");
    feed(&mut a, [enter()]);
    disk.write(rewritten(120));
    let out = feed(&mut a, [ctrl('c')]);
    assert!(!quits(&out), "Ctrl+C stops the search");
    let again = starts(&out);
    assert_eq!(again.len(), 1, "started again in the new text");
    assert_eq!(again[0].4, "line 9");
    assert!(generation(&a) > again[0].0, "and stopped");
    assert!(quits(&feed(&mut a, [ctrl('c')])));
}

#[test]
fn a_running_search_still_lands_on_its_match_after_the_file_grew() {
    // Lines added: the search goes on in the same text.
    let (mut a, disk) = on_disk(100, Preset::Default);
    press(&mut a, "/line 110");
    feed(&mut a, [enter()]);
    let running = generation(&a);
    disk.write(lines_text(&refs(&numbered(120))));
    let out = type_keys(&mut a, "j");
    assert_eq!(starts(&out), [], "not started again");
    assert_eq!(generation(&a), running);
    let evs = [hit(&a, 110, 0, 8), done(&a, 1, None)];
    feed(&mut a, evs);
    assert_eq!(top_line(&a), 110);
    assert_eq!(a.message(), None);

    // Written anew: it starts again where it started, the top line still
    // there.
    let (mut a, disk) = on_disk(100, Preset::Default);
    press(&mut a, "/line 110");
    feed(&mut a, [enter()]);
    disk.write(rewritten(120));
    let out = type_keys(&mut a, "j");
    let again = starts(&out);
    assert_eq!(again.len(), 1);
    // From where it started: the top line, still there.
    assert_eq!(again[0].1, Anchor::start(BlockId(0)));
    assert_eq!(again[0].2, Direction::Forward);
    let evs = [hit(&a, 110, 0, 8), done(&a, 1, None)];
    feed(&mut a, evs);
    assert_eq!(top_line(&a), 110);
    assert_eq!(a.message(), Some(CHANGED), "found: no other message");
}

#[test]
fn a_reload_clears_the_highlight_of_a_finished_search() {
    let disk = Disk::new(lines_text(&["x foo y"; 50]));
    let mut a = showing(&disk, Preset::Default);
    press(&mut a, "/foo");
    feed(&mut a, [enter()]);
    let evs = [hit(&a, 1, 2, 3), done(&a, 50, None)];
    feed(&mut a, evs);
    assert!(reversed(&frame(&mut a), 2, 0));
    type_keys(&mut a, "r");
    let f = frame(&mut a);
    assert!((0..40).all(|x| !reversed(&f, x, 0)));
}

#[test]
fn a_reload_snaps_the_marks_inside_and_drops_those_past_the_end() {
    let (mut a, disk) = on_disk(100, Preset::Default);
    // `a` and `b` end up half way into joined lines, `c` and `d` past the
    // end of the 70 lines left.
    type_keys(&mut a, "10gma50gmb80gmc90gmdg");
    disk.write(joined_in_pairs(70));
    type_keys(&mut a, "j");
    assert_eq!(
        a.message(),
        Some(
            "The file changed on disk, reloaded; marks c, d were past the end"
        )
    );
    for (mark, line) in [('a', "line 9 line 10"), ('b', "line 49 line 50")] {
        type_keys(&mut a, &format!("'{mark}"));
        let f = frame(&mut a);
        assert_eq!(a.files[0].viewport.top().offset, 0, "{mark}");
        assert!(
            row(&f, 0).starts_with(&format!("⚑{mark} {line}")),
            "{mark}: {:?}",
            row(&f, 0)
        );
    }
    type_keys(&mut a, "'c");
    assert_eq!(a.message(), Some("No mark 'c'"));
}

// ---- files the LESSOPEN preprocessor runs for ----

/// The view of what the preprocessor made of `disk`'s file, `orig.bin`:
/// `n` lines `PREFIX N`, made when the file was as it is now.
fn made_of(
    disk: &Arc<Disk>,
    prefix: &str,
    n: usize,
    counted: bool,
) -> FileView {
    let made: Vec<String> =
        (1..=n).map(|i| format!("{prefix} {i}")).collect();
    file_over("orig.bin", mem(&refs(&made)), counted)
        .through_lessopen(Original::File("orig.bin".into()))
        .given_to(disk.clone(), disk.stamp(), true, GivenTo::Lessopen)
}

/// The view of `disk`'s file shown as it is, the preprocessor having given
/// it back unchanged.
fn as_it_is(disk: &Arc<Disk>) -> FileView {
    let stamp = disk.stamp();
    disk.view("orig.bin").given_to(
        disk.clone(),
        stamp,
        true,
        GivenTo::Lessopen,
    )
}

/// Run `run`'s answer for file `file`, given the file as `disk` has it
/// now: `shown`, and `failure`.
fn answer_for(
    file: usize,
    disk: &Disk,
    run: u64,
    shown: Result<FileView, String>,
    failure: Option<&str>,
) -> AppEvent {
    let remake = Remake {
        stamp: Some(disk.stamp()),
        shown,
        failure: failure.map(str::to_owned),
        by: None,
    };
    AppEvent::Preprocessed {
        file,
        run,
        outcome: Remade::new(remake),
    }
}

/// Run `run`'s answer for file 0 (see [`answer_for`]).
fn answer(
    disk: &Disk,
    run: u64,
    shown: Result<FileView, String>,
    failure: Option<&str>,
) -> AppEvent {
    answer_for(0, disk, run, shown, failure)
}

/// The runs of the preprocessor `out` asks for, by their numbers.
fn runs_asked(out: &[Command]) -> Vec<u64> {
    out.iter()
        .filter_map(|c| match c {
            Command::Preprocess { run, .. } => Some(*run),
            _ => None,
        })
        .collect()
}

/// The one run `keys` ask for.
fn asks_one(a: &mut App, keys: &str) -> u64 {
    match runs_asked(&type_keys(a, keys))[..] {
        [run] => run,
        ref runs => panic!("{keys}: asked for {runs:?}"),
    }
}

/// The app showing `views` at 40×10, with no scrollbar.
fn paging(views: Vec<FileView>) -> App {
    let opts = Options {
        scrollbar: false,
        ..opts_for(Preset::Default)
    };
    App::new(views, opts, (40, 10))
}

#[test]
fn a_search_reading_on_starts_again_from_where_it_was_asked_in_the_new_text()
{
    use super::stdin::Arriving;
    use few_stream::Spool;
    let disk = Disk::new(b"original\n".to_vec());
    let (old, old_pipe) = Arriving::view("orig.bin", Spool::new());
    let given = old
        .through_lessopen(Original::File("orig.bin".into()))
        .given_to(disk.clone(), disk.stamp(), true, GivenTo::Lessopen);
    let mut a = paging(vec![given]);
    old_pipe.send(&lines_text(&refs(&numbered(30))));
    old_pipe.tell(&mut a, 0);
    // No match in what came: it reads on, waiting.
    press(&mut a, "/needle");
    let search = feed(&mut a, [enter()]);
    super::stdin::run(&mut a, search);
    assert_eq!(top_line(&a), 1);
    // The new text has its match before where the old one's search got to.
    let run = asks_one(&mut a, "r");
    let (new, new_pipe) = Arriving::view("orig.bin", Spool::new());
    let new = new.through_lessopen(Original::File("orig.bin".into()));
    let out = feed(&mut a, [answer(&disk, run, Ok(new), None)]);
    super::stdin::run(&mut a, out);
    let mut lines = numbered(30);
    lines[4] = "the needle".to_owned();
    new_pipe.send(&lines_text(&refs(&lines)));
    new_pipe.tell(&mut a, 0);
    assert_eq!(top_line(&a), 5);
}

#[test]
fn marks_a_read_dropped_before_the_file_was_left_are_not_named_later() {
    let disk = Disk::new(lines_text(&refs(&numbered(100))));
    let views = vec![
        as_it_is(&disk),
        file_over("other.txt", mem(&["other"]), true),
    ];
    let mut a = paging(views);
    type_keys(&mut a, "80gma");
    // Cut short: read anew at once, the mark past its end dropped, and the
    // preprocessor asked; the file is left before it answers.
    disk.write(lines_text(&refs(&numbered(30))));
    asks_one(&mut a, "j");
    type_keys(&mut a, ":n");
    type_keys(&mut a, ":p");
    let run = asks_one(&mut a, "r");
    let made = Ok(made_of(&disk, "made", 30, true));
    feed(&mut a, [answer(&disk, run, made, None)]);
    assert_eq!(a.message(), Some("Reloaded"));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn whatever_the_file_does_between_keys_nothing_breaks(
        steps in proptest::collection::vec(
            (0usize..4, 0usize..60, "[jkfbgGmab'r ]{1,4}"),
            1..12,
        ),
    ) {
        let (mut a, disk) = on_disk(40, Preset::Default);
        // What the shown text is: the bytes last put on the disk (a
        // removed file leaves the old view).
        let mut text = lines_text(&refs(&numbered(40)));
        for (change, n, keys) in steps {
            match change {
                0 => {
                    text = lines_text(&refs(&numbered(n)));
                    disk.write(text.clone());
                }
                1 => {
                    text = joined_in_pairs(n);
                    disk.replace(text.clone());
                }
                2 => disk.remove(),
                _ => {}
            }
            type_keys(&mut a, &keys);
            let f = frame(&mut a);
            prop_assert!(no_read_errors(&f));
            // Every mark left is where a line of that text starts (block
            // ids are byte offsets; these lines are never cut into blocks).
            for &(name, spot) in a.files[0].marks.as_slice() {
                let crate::app::marks::Spot::Text(at) = spot else {
                    return Err(TestCaseError::fail(format!(
                        "mark {name} is not in the text"
                    )));
                };
                let off = at.block.0 as usize;
                let starts_a_line =
                    off == 0 || (off < text.len() && text[off - 1] == b'\n');
                prop_assert!(
                    starts_a_line,
                    "mark {} at {} of {}",
                    name,
                    off,
                    text.len()
                );
            }
        }
    }
}
