//! A book's text read unit by unit: a unit not read yet stands as a
//! placeholder until its text comes, the viewer is told once, and a search
//! goes from unit to unit keeping only the one it stops in.

use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Condvar, Mutex, PoisonError, mpsc};
use std::time::Duration;

use few_doc::book::{
    BookReader, RULE, ReadUnit, SAID, Unit, UnitReader, UnitText, Units,
    Weights, block_id, split,
};
use few_doc::{
    Anchor, Block, BlockId, Cancel, CaseMode, Direction, Document, Flow,
    Heading, LineNumber, Match, Progress, Query, StyledLine,
};

/// How long anything is waited for.
const WAIT: Duration = Duration::from_secs(10);

/// What each part says, a line each: the first is the book's front.
const PARTS: [&[&str]; 5] = [
    &["A Book of Five", "by Nobody"],
    &["the first part opens", "with a lantern"],
    &[
        "the middle part",
        "is four times",
        "as long as",
        "the first",
    ],
    &["held at the gate", "until let through"],
    &["the last part ends", "with an owl"],
];

/// A part's text as read.
#[derive(Default)]
struct Said {
    blocks: Vec<Arc<Block>>,
    failed: Option<String>,
    /// The bytes it says it holds.
    bytes: usize,
}

impl Said {
    fn of(lines: &[&str]) -> Said {
        let blocks = lines.iter().map(|text| {
            let mut line = StyledLine::default();
            line.push(text, Default::default());
            Arc::new(Block::Line(line))
        });
        Said {
            blocks: blocks.collect(),
            failed: None,
            bytes: 64,
        }
    }
}

impl ReadUnit for Said {
    fn failed_for(reason: &str) -> Said {
        Said {
            blocks: Vec::new(),
            failed: Some(reason.to_owned()),
            bytes: 64,
        }
    }

    fn failed(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    fn len(&self) -> usize {
        self.blocks.len()
    }

    fn block(&self, n: usize) -> Arc<Block> {
        Arc::clone(&self.blocks[n])
    }

    fn holds_text(&self, _: usize) -> bool {
        true
    }

    fn text(&self, n: usize) -> &str {
        self.blocks[n].as_line().map_or("", StyledLine::text)
    }

    fn has_text(&self) -> bool {
        !self.blocks.is_empty()
    }

    fn bytes(&self) -> usize {
        self.bytes
    }

    fn place_of(&self, n: usize, _: u32) -> f32 {
        n as f32 / self.blocks.len().max(1) as f32
    }

    fn text_at(&self, y: f32) -> Option<(usize, u32)> {
        let n = (y * self.blocks.len() as f32).ceil() as usize;
        (n < self.blocks.len()).then_some((n, 0))
    }
}

/// Opens once, to let part 3 be read.
#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    opened: Condvar,
}

impl Gate {
    fn open(&self) {
        *self.open.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.opened.notify_all();
    }

    fn pass(&self) {
        let open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        drop(self.opened.wait_while(open, |open| !*open));
    }
}

/// A book of five parts weighing 1, 1, 4, 1 and 3: the first, its front,
/// opens with no rule and has no number of its own. Four parts are kept at
/// most.
struct Shelf {
    layer: Units<Shelf>,
    weights: Weights,
    gate: Gate,
    /// Each part holds more than half of what may be kept.
    heavy: bool,
    /// How often each part was read.
    reads: Mutex<[u32; 5]>,
}

impl Shelf {
    fn new() -> Arc<Shelf> {
        Shelf::made(false)
    }

    /// The book whose parts each hold more than half of what may be kept, its
    /// gate open.
    fn heavy() -> Arc<Shelf> {
        let shelf = Shelf::made(true);
        shelf.gate.open();
        shelf
    }

    fn made(heavy: bool) -> Arc<Shelf> {
        Arc::new(Shelf {
            layer: Units::new(5),
            weights: Weights::Prefix(Box::new([0, 1, 2, 6, 7, 10])),
            gate: Gate::default(),
            heavy,
            reads: Mutex::default(),
        })
    }

    fn reads(&self, u: u32) -> u32 {
        self.reads.lock().unwrap_or_else(PoisonError::into_inner)[u as usize]
    }
}

impl UnitReader for Shelf {
    type Read = Said;
    const KEPT_UNITS: usize = 4;

    fn count(&self) -> u32 {
        5
    }

    fn layer(&self) -> &Units<Shelf> {
        &self.layer
    }

    fn reading_thread(&self) -> (&'static str, usize) {
        ("shelf-text", 1 << 20)
    }

    fn read_units(
        &self,
        next: &mut dyn FnMut() -> Option<u32>,
        came: &mut dyn FnMut(u32, Option<Said>),
        _: &dyn Fn() -> bool,
    ) {
        while let Some(u) = next() {
            if u == 3 {
                self.gate.pass();
            }
            self.reads.lock().unwrap_or_else(PoisonError::into_inner)
                [u as usize] += 1;
            let mut said = Said::of(PARTS[u as usize]);
            if self.heavy {
                said.bytes = Shelf::KEPT_BYTES / 2 + 1;
            }
            came(u, Some(said));
        }
    }
}

impl BookReader for Shelf {
    fn unit(&self) -> Unit {
        Unit::Part
    }

    fn rule(&self, u: u32) -> Option<String> {
        (u > 0).then(|| format!("── part {u} ──"))
    }

    fn numbered_from(&self) -> u32 {
        1
    }

    fn weights(&self) -> &Weights {
        &self.weights
    }

    fn len_bytes(&self) -> u64 {
        1_000
    }

    fn facts(&self) -> Vec<(&'static str, String)> {
        Vec::new()
    }

    fn title(&self) -> Option<String> {
        None
    }

    fn contents(&self) -> Option<Arc<[Heading]>> {
        None
    }
}

/// The text of each block of part `u` as `doc` shows it now, from its rule.
fn shown(doc: &UnitText<Shelf>, u: u32) -> Vec<String> {
    std::iter::successors(Some(block_id(u, RULE)), |&id| doc.next(id))
        .take_while(|&id| split(id).0 == u)
        .map(|id| {
            let block = doc.block(id);
            block
                .as_line()
                .map_or_else(String::new, |l| l.text().to_owned())
        })
        .collect()
}

/// Part `u`'s blocks, as [`Progress::Remade`] names them.
fn ids_of(u: u32) -> std::ops::Range<u64> {
    block_id(u, 0).0..block_id(u + 1, 0).0
}

#[test]
fn a_book_reads_its_units_lazily_and_tells_when_they_come() {
    let shelf = Shelf::new();
    let doc = UnitText::new(Arc::clone(&shelf));

    // The front has no rule and goes with the first part's line; the parts
    // are numbered from 1, at their rules.
    assert_eq!(doc.first(), Some(block_id(0, SAID)));
    assert_eq!(doc.line_holding(block_id(0, SAID)), LineNumber::Known(1));
    assert_eq!(doc.line_number(block_id(1, RULE)), LineNumber::Known(1));
    assert_eq!(doc.block_for_line(1), Some(block_id(1, RULE)));
    assert_eq!(doc.total_lines(), Some(4));
    // Shares go by weight: part 2 ends 6/10 of the way, and 0.65 lies in
    // part 3.
    let end_of_2 = doc.prev(block_id(3, RULE)).unwrap();
    assert_eq!(split(end_of_2).0, 2);
    assert_eq!(doc.fraction(end_of_2), 0.6);
    assert_eq!(doc.seek_fraction(0.65), Some(block_id(3, RULE)));

    let (tx, rx) = mpsc::channel();
    let worker = doc
        .start_background(Arc::new(move |progress| {
            let _ = tx.send(progress);
        }))
        .expect("a reader beside the viewer");
    assert_eq!(rx.recv_timeout(WAIT), Ok(Progress::Started));

    // Part 3, held at the gate: its rule, an empty line, the placeholder, and
    // the empty line over the next rule.
    let waiting = ["── part 3 ──", "", "…", ""];
    assert_eq!(shown(&doc, 3), waiting);
    shelf.gate.open();
    assert_eq!(
        rx.recv_timeout(WAIT),
        Ok(Progress::Remade { blocks: ids_of(3) })
    );
    // Until the viewer takes that in, it shows as it did.
    assert_eq!(shown(&doc, 3), waiting);
    doc.take_remade(ids_of(3));
    assert_eq!(
        shown(&doc, 3),
        [
            "── part 3 ──",
            "",
            "held at the gate",
            "until let through",
            ""
        ]
    );
    // Read, its five blocks share its tenth of the book evenly: 0.65 lies in
    // its third.
    assert_eq!(doc.seek_fraction(0.65), Some(block_id(3, SAID)));

    // Told once, and of nothing else.
    drop(worker);
    assert!(
        rx.try_iter()
            .all(|progress| !matches!(progress, Progress::Remade { .. }))
    );

    // Pushed out of what is kept, part 3 keeps its count of blocks: its rule
    // and two.
    for u in [0, 1, 2, 4] {
        shelf.layer().read(&shelf, u, true);
    }
    assert!(shelf.layer().cached(3).is_none());
    assert_eq!(shelf.layer().blocks(3), Some(3));

    // A search goes part by part, keeping only the part it stops in.
    let shelf = Shelf::new();
    shelf.gate.open();
    let doc = UnitText::new(Arc::clone(&shelf));
    let kept = || {
        (0..5)
            .filter(|&u| shelf.layer().cached(u).is_some())
            .collect::<Vec<u32>>()
    };
    let cancel = Cancel::new(Arc::new(AtomicU64::new(0)));
    let found = |pattern: &str, from: Anchor, dir: Direction| {
        let q = Query::new(pattern, CaseMode::Sensitive).unwrap();
        let mut hits = Vec::new();
        doc.search(&q, from, dir, &cancel, &mut |m| {
            hits.push(m);
            Flow::Stop
        });
        hits
    };
    let at = |block: BlockId, offset: u32, len: u32| Match {
        anchor: Anchor { block, offset },
        len,
    };
    let top = Anchor::start(doc.first().unwrap());
    assert_eq!(
        found("owl", top, Direction::Forward),
        [at(block_id(4, SAID + 1), 8, 3)]
    );
    assert_eq!(kept(), [4]);
    let end = Anchor {
        block: doc.last().unwrap(),
        offset: u32::MAX,
    };
    assert_eq!(
        found("lantern", end, Direction::Backward),
        [at(block_id(1, SAID + 1), 7, 7)]
    );
    assert_eq!(kept(), [1, 4]);

    // Two parts on screen that together hold more than may be kept stay, each
    // read once.
    let shelf = Shelf::heavy();
    let doc = UnitText::new(Arc::clone(&shelf));
    let (tx, rx) = mpsc::channel();
    let worker = doc
        .start_background(Arc::new(move |progress| {
            let _ = tx.send(progress);
        }))
        .expect("a reader beside the viewer");
    assert_eq!(rx.recv_timeout(WAIT), Ok(Progress::Started));
    let on_screen = || [shown(&doc, 1), shown(&doc, 2)];
    let read = [
        vec![
            "── part 1 ──",
            "",
            "the first part opens",
            "with a lantern",
            "",
        ],
        vec![
            "── part 2 ──",
            "",
            "the middle part",
            "is four times",
            "as long as",
            "the first",
            "",
        ],
    ];
    // Shown (the viewer saying so), and shown again as the viewer takes in
    // each that came (one read beside the other before it was shown comes
    // without a word), until both show.
    let book = doc.book().unwrap();
    while {
        book.showing(1..=2);
        on_screen() != read
    } {
        match rx.recv_timeout(WAIT) {
            Ok(Progress::Remade { blocks }) => doc.take_remade(blocks),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(on_screen(), read);
    drop(worker);
    assert_eq!(on_screen(), read);
    assert_eq!((shelf.reads(1), shelf.reads(2)), (1, 1));

    // Two more off screen, asked for again and again while those on screen
    // fill what may be kept (the viewer laying out what comes next): none is
    // read until they show, then each once.
    let shelf = Shelf::heavy();
    let doc = UnitText::new(Arc::clone(&shelf));
    let book = doc.book().unwrap();
    let (tx, rx) = mpsc::channel();
    let worker = doc
        .start_background(Arc::new(move |progress| {
            let _ = tx.send(progress);
        }))
        .expect("a reader beside the viewer");
    assert_eq!(rx.recv_timeout(WAIT), Ok(Progress::Started));
    let came = |n| {
        for _ in 0..n {
            match rx.recv_timeout(WAIT) {
                Ok(Progress::Remade { blocks }) => doc.take_remade(blocks),
                other => panic!("{other:?}"),
            }
        }
    };
    book.showing(1..=2);
    came(2);
    for _ in 0..3 {
        shown(&doc, 3);
        shown(&doc, 4);
    }
    // Nothing comes of them for a while.
    let quiet = rx.recv_timeout(Duration::from_millis(200));
    assert!(quiet.is_err(), "{quiet:?}");
    assert_eq!((shelf.reads(3), shelf.reads(4)), (0, 0));
    book.showing(3..=4);
    came(2);
    drop(worker);
    let reads: Vec<u32> = (1..5).map(|u| shelf.reads(u)).collect();
    assert_eq!(reads, [1, 1, 1, 1]);
}
