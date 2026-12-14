//! Links cost no allocation per frame: a frame's link targets go into its
//! reused table, each block's links into room the app keeps, and what is
//! known of each reference to a file stays known.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Arc;

use few::EditorLinks;
use few::app::{App, AppEvent, FileView};
use few_doc::Document;
use few_fmt_text::AnsiStyler;
use few_opts::Options;
use few_stream::{MemStore, StreamDocument};
use few_term::Frame;

struct CountingAlloc;

thread_local! {
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

fn count() {
    let _ = ALLOCATIONS.try_with(|n| n.set(n.get() + 1));
}

// SAFETY: forwards every call unchanged to the system allocator; the
// thread-local counter is const-initialized and never allocates.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(
        &self,
        ptr: *mut u8,
        layout: Layout,
        new_size: usize,
    ) -> *mut u8 {
        count();
        // SAFETY: same contract as the caller's.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

fn allocations() -> u64 {
    ALLOCATIONS.with(Cell::get)
}

const SIZE: (u16, u16) = (80, 24);

/// 200 lines of coloured output, each with an address, a word the program
/// linked and a reference to a file that was found (`linked`), or with
/// text as long that holds none of them.
fn app(linked: bool) -> App {
    let text: String = (0..200)
        .map(|n| {
            let address = format!("https://example.com/{n}");
            let reference = format!("src/{n}.rs:3");
            if linked {
                format!(
                    "\x1b[31m{n}\x1b[0m see {address} and \
                     \x1b]8;;https://a.example/{n}\x1b\\word\x1b]8;;\x1b\
                     \\ {reference}\n"
                )
            } else {
                let spelled = address.replace([':', '/', '.'], "X");
                let named = reference.replace(['/', '.'], "X");
                format!("\x1b[31m{n}\x1b[0m see {spelled} and word {named}\n")
            }
        })
        .collect();
    let store = Arc::new(MemStore::new(text.into_bytes()));
    let doc: Arc<dyn Document> =
        Arc::new(StreamDocument::new(store, AnsiStyler));
    let opts = Options {
        animation: false,
        ..Options::default()
    };
    let mut app =
        App::new(vec![FileView::new("out.txt".to_owned(), doc)], opts, SIZE);
    if linked {
        app.set_editor_links(EditorLinks::of("code", None));
    }
    // Every reference on the screen is found.
    app.compose(&mut Frame::new(SIZE.0, SIZE.1));
    for check in app.take_link_checks() {
        let found = Some(PathBuf::from("/w").join(&*check.text));
        let answer = AppEvent::LinkChecked {
            file: check.file,
            generation: check.generation,
            text: check.text,
            found,
        };
        app.handle(answer, &mut Vec::new());
    }
    app
}

/// Starts the next frame in `f` as the runtime does: blank, without links.
fn clear(f: &mut Frame) {
    f.buf.reset();
    f.links.clear();
}

/// What the fifth compose of `app` into one frame allocates, after four
/// that warm it up, and that frame.
fn fifth_compose(mut app: App) -> (u64, Frame) {
    let mut f = Frame::new(SIZE.0, SIZE.1);
    for _ in 0..4 {
        clear(&mut f);
        app.compose(&mut f);
    }
    clear(&mut f);
    let before = allocations();
    app.compose(&mut f);
    (allocations() - before, f)
}

/// The rows of `f` with a cell that leads somewhere.
fn linked_rows(f: &Frame) -> Vec<u16> {
    (0..f.height())
        .filter(|&y| (0..f.width()).any(|x| f.links.at(x, y).is_some()))
        .collect()
}

#[test]
fn links_cost_no_allocation_per_frame() {
    let (with_links, f) = fifth_compose(app(true));
    let (without, plain) = fifth_compose(app(false));
    // Every row of text holds links, a file's among them; the status line,
    // the keys line under it and the other text none.
    let text_rows = SIZE.1 - 2;
    assert_eq!(linked_rows(&f), (0..text_rows).collect::<Vec<_>>());
    for y in 0..text_rows {
        let to_file = (0..SIZE.0).any(|x| {
            f.links.at(x, y).is_some_and(|link| {
                link.uri.starts_with("vscode://file/w/src/")
                    && link.uri.ends_with(".rs:3")
            })
        });
        assert!(to_file, "row {y}");
    }
    assert_eq!(linked_rows(&plain), []);
    assert_eq!(with_links, without);
}
