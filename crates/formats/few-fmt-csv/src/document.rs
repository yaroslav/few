//! A CSV or TSV file as a table document: each record a row of cells, read
//! from the bytes on demand, so files of any size open at once.

use std::collections::BTreeSet;
use std::io;
use std::num::NonZeroUsize;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use few_doc::table::{Sheet, TableColumns, TableRow};
use few_doc::{
    Anchor, Background, Block, BlockId, Cancel, Direction, Document, Flow,
    LineNumber, Match, Notify, Progress, Query, Refresh,
};
use few_format::OpenError;
use few_stream::{ByteStore, io_reason};
use lru::LruCache;
use ratatui_core::style::{Modifier, Style};

use csvwalker::scan::records_start;
use csvwalker::shape::{FIRST_ROWS_BYTES, holds_data};
use csvwalker::{
    CsvWalker, Dialect, Head, HeaderSetting, NameHint, RecordRange,
    Separator, SeparatorSetting, read_head, sniff,
};

use crate::cells::{row_of, walk_fields};
use crate::format::CsvSettings;
use crate::looks::CsvLooks;
use crate::sheet::CsvSheet;
use crate::store::Store;
use crate::walking::start_walk;
use crate::widths::first_columns;

pub(crate) mod encoded;

/// Rows kept in memory, at most.
const BLOCK_CACHE: NonZeroUsize = NonZeroUsize::new(4096).unwrap();

/// The most bytes the rows kept may take from the heap, each row's buffers
/// counted as allocated ([`TableRow::heap_bytes`]): a row can hold a MiB of a
/// record and more (a marker shows a byte as up to 4 characters, and a buffer
/// grows past what it holds), so 4096 of them could take gigabytes. The rows
/// read longest ago go first; a row larger than this is kept nowhere.
const CACHE_BYTES: usize = 64 << 20;

/// The most of a record a row shows and a search looks through: its first
/// MiB. A record longer than that (a whole file's data in one cell) is one
/// row all the same, its last cell cut.
const SHOWN: u64 = 1 << 20;

/// A CSV or TSV file as a table: its records are the rows (blocks, each named
/// by its first byte), the first record set apart when it names the columns
/// ([`Sheet::header`]), and the columns shared by every row
/// ([`Document::sheet`]).
///
/// Records are found as a [`CsvWalker`] finds them: for sure where the walk
/// through the bytes ([`start_background`](Document::start_background)) has
/// been, by a guess beyond, and a row made from a guess says so
/// ([`TableRow::is_guess`]). Rows are kept in memory once read; the walk
/// drops the guesses it has passed before it says how far it got, so a viewer
/// redrawing on its report reads them again. Records are numbered as lines
/// are (the header has no number), once the walk has counted them. A row
/// shows at most the first MiB of its record.
///
/// The columns start as wide as the first rows' cells, and only a viewer
/// widens them, from the rows it draws: bytes added to the file keep them,
/// while a file written anew decides them and its header again from its first
/// rows.
pub struct CsvDocument {
    store: Arc<dyn ByteStore>,
    /// The records of the same store, shared with the sheet and the walk.
    walker: Arc<CsvWalker<Store>>,
    /// How the header is decided when the file is written anew.
    header: HeaderSetting,
    /// How the rows' cells look by what they hold.
    looks: CsvLooks,
    /// Shared with the walk, which drops the guesses it passes before it
    /// reports.
    cache: Arc<Mutex<Cache>>,
    sheet: Arc<CsvSheet>,
    /// The read error not said yet; shared with the sheet, which reads too.
    error: Arc<Mutex<Option<String>>>,
    /// The store's length as of opening or the last refresh; some stores tell
    /// a new length before they are refreshed.
    seen_len: AtomicU64,
    /// Whether the header and the columns were decided with no record of data
    /// to go by (an empty file, a header alone) from first rows short of
    /// their bytes: then bytes added decide them again.
    undecided: AtomicBool,
}

/// Rows read, by id, the most recently used kept, within [`BLOCK_CACHE`] rows
/// and [`CACHE_BYTES`].
struct Cache {
    rows: LruCache<u64, Kept>,
    /// The bytes the rows kept hold.
    held: usize,
    /// The rows kept that were made from a guess.
    guesses: BTreeSet<u64>,
    /// The walker's generation the rows were read under.
    generation: u64,
}

/// A row read, where its record ends, and the bytes it holds.
struct Kept {
    block: Arc<Block>,
    end: u64,
    bytes: usize,
}

impl Cache {
    fn new(generation: u64) -> Cache {
        Cache {
            rows: LruCache::new(BLOCK_CACHE),
            held: 0,
            guesses: BTreeSet::new(),
            generation,
        }
    }

    fn get(&mut self, id: u64) -> Option<Arc<Block>> {
        self.rows.get(&id).map(|kept| Arc::clone(&kept.block))
    }

    /// Keeps row `id`, then lets the rows read longest ago go until the rest
    /// fit the budget; a row larger than the budget alone is not kept.
    fn keep(&mut self, id: u64, kept: Kept, guessed: bool) {
        if kept.bytes > CACHE_BYTES {
            return;
        }
        self.held += kept.bytes;
        if let Some((old, gone)) = self.rows.push(id, kept) {
            self.forget(old, &gone);
        }
        if guessed {
            self.guesses.insert(id);
        }
        while self.held > CACHE_BYTES {
            let Some((old, gone)) = self.rows.pop_lru() else {
                break;
            };
            self.forget(old, &gone);
        }
    }

    /// Takes row `id`, no longer kept, out of the count.
    fn forget(&mut self, id: u64, gone: &Kept) {
        self.held -= gone.bytes;
        self.guesses.remove(&id);
    }

    /// Drops the rows made from a guess that start before `upto`.
    fn drop_guesses_below(&mut self, upto: u64) {
        let rest = self.guesses.split_off(&upto);
        for id in std::mem::replace(&mut self.guesses, rest) {
            if let Some(gone) = self.rows.pop(&id) {
                self.held -= gone.bytes;
            }
        }
    }

    /// Drops the rows whose records reach `end` or past it.
    fn drop_reaching(&mut self, end: u64) {
        let reaching: Vec<u64> = self
            .rows
            .iter()
            .filter(|(_, kept)| kept.end >= end)
            .map(|(&id, _)| id)
            .collect();
        for id in reaching {
            if let Some(gone) = self.rows.pop(&id) {
                self.forget(id, &gone);
            }
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A record read: where it lies, how many bytes of a byte-order mark it
/// starts with, and whether it was cut to the part a row shows.
pub(crate) struct Read {
    pub(crate) range: RecordRange,
    pub(crate) bom: usize,
    pub(crate) cut: bool,
}

/// Clears `out` and fills it with the bytes of `range` that `store` holds.
fn read_into(
    store: &dyn ByteStore,
    range: Range<u64>,
    out: &mut Vec<u8>,
) -> io::Result<()> {
    out.clear();
    let want = usize::try_from(range.end.saturating_sub(range.start))
        .map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "range too large")
        })?;
    out.resize(want, 0);
    let mut filled = 0;
    while filled < want {
        match store
            .read_at(range.start + filled as u64, &mut out[filled..])?
        {
            0 => break,
            n => filled += n,
        }
    }
    out.truncate(filled);
    Ok(())
}

/// Drops what there is of a character that `bytes`, cut short, end in the
/// middle of.
fn cut_at_a_character(bytes: &mut Vec<u8>) {
    let len = bytes.len();
    let Some(lead) = (len.saturating_sub(4)..len)
        .rev()
        .find(|&i| bytes[i] & 0xc0 != 0x80)
    else {
        return;
    };
    let needs = match bytes[lead] {
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => 1,
    };
    if lead + needs > len {
        bytes.truncate(lead);
    }
}

/// Whether the header and the columns decided from `head` should be decided
/// again as bytes are added: while the first rows are short of their bytes
/// and hold no record of data. Once their bytes are all there, more can't
/// change them, so what they decided stands.
fn undecided(head: &[u8], dialect: &Dialect) -> bool {
    head.len() < FIRST_ROWS_BYTES && !holds_data(head, *dialect)
}

impl CsvDocument {
    /// Opens `store` as a table. Its separator and header come from
    /// `settings`, or else from its name (`hint`) and its first rows
    /// ([`sniff`]); when neither makes it a table, it is read with commas, or
    /// semicolons where they split its first rows better, as a `.csv` file
    /// is. The first rows (the first 1,000 records, or those starting in the
    /// first MiB of what the store holds now) give the columns their widths,
    /// and number columns align right. The cells of the rows, the header's
    /// aside, look as `settings.looks` say.
    ///
    /// # Errors
    ///
    /// [`OpenError::Io`] named `name` (the file's path, or what a stream is
    /// called) when the first rows can't be read.
    pub fn open(
        store: Arc<dyn ByteStore>,
        name: &Path,
        hint: NameHint,
        settings: CsvSettings,
    ) -> Result<CsvDocument, OpenError> {
        let source = Store(Arc::clone(&store));
        let Head {
            bytes: head,
            at_end,
            ..
        } = read_head(&source).map_err(|source| OpenError::Io {
            path: name.to_owned(),
            source,
        })?;
        let sniffed =
            |hint| sniff(&head, hint, settings.separator, settings.header);
        let dialect = sniffed(hint)
            .or_else(|| sniffed(NameHint::Csv))
            .ok_or(OpenError::NoFormat)?;
        let walker = Arc::new(CsvWalker::new(source, dialect.separator));
        let (widths, numeric) = first_columns(&head, &dialect, at_end);
        let columns = Arc::new(TableColumns::new(Vec::new(), numeric));
        columns.widen(&widths, 0);
        let error = Arc::new(Mutex::new(None));
        let len = store.len();
        Ok(CsvDocument {
            sheet: Arc::new(CsvSheet::new(
                Arc::clone(&walker),
                columns,
                dialect.header,
                Arc::clone(&error),
            )),
            cache: Arc::new(Mutex::new(Cache::new(walker.generation()))),
            walker,
            store,
            header: settings.header,
            looks: settings.looks,
            error,
            seen_len: AtomicU64::new(len),
            undecided: AtomicBool::new(undecided(&head, &dialect)),
        })
    }

    /// Marks where records start every `bytes` bytes instead of every 64 KiB,
    /// so a test sees many strides in a small file. Call it before anything
    /// else.
    #[doc(hidden)]
    #[must_use]
    pub fn with_stride(self, bytes: u64) -> Self {
        self.walked_with(|walker| walker.with_stride(bytes))
    }

    /// Lets the walk report as often as [`CsvWalker::with_report_interval`]
    /// says, for tests that follow each report. Call it before anything else.
    #[doc(hidden)]
    #[must_use]
    pub fn with_report_interval(self, every: Duration) -> Self {
        self.walked_with(|walker| walker.with_report_interval(every))
    }

    /// This document with records found by a walker made anew, as the one it
    /// had but for what `change` changes; nothing read yet.
    fn walked_with(
        mut self,
        change: impl FnOnce(CsvWalker<Store>) -> CsvWalker<Store>,
    ) -> Self {
        let source = Store(Arc::clone(&self.store));
        let walker = CsvWalker::new(source, self.walker.separator())
            .with_stride(self.walker.stride())
            .with_report_interval(self.walker.report_interval());
        let walker = Arc::new(change(walker));
        self.sheet = Arc::new(CsvSheet::new(
            Arc::clone(&walker),
            Arc::clone(self.sheet.columns()),
            self.sheet.first_names_columns(),
            Arc::clone(&self.error),
        ));
        self.cache = Arc::new(Mutex::new(Cache::new(walker.generation())));
        self.walker = walker;
        self
    }

    fn record(&self, e: &io::Error) {
        *lock(&self.error) = Some(io_reason(e));
    }

    /// Unwraps an I/O result, recording the error and giving `None` on
    /// failure.
    pub(crate) fn ok<T>(&self, r: io::Result<T>) -> Option<T> {
        r.map_err(|e| self.record(&e)).ok()
    }

    pub(crate) fn has_header(&self) -> bool {
        self.sheet.has_header()
    }

    /// `id`, unless it is the header's, which is no row of the table.
    fn row_id(&self, id: u64) -> Option<BlockId> {
        (id != 0 || !self.has_header()).then_some(BlockId(id))
    }

    /// Clears `bytes` and reads into them the record starting at `id`: all of
    /// it with its line end, or the first [`SHOWN`] bytes of a longer one,
    /// cut where a character starts.
    pub(crate) fn read_record(
        &self,
        id: u64,
        bytes: &mut Vec<u8>,
    ) -> io::Result<Read> {
        let range = self.walker.range(id)?;
        let cut = range.content_end - range.start > SHOWN;
        let end = if cut { range.start + SHOWN } else { range.end };
        read_into(&*self.store, range.start..end, bytes)?;
        if cut {
            cut_at_a_character(bytes);
        }
        let bom = if id == 0 { records_start(bytes) } else { 0 };
        Ok(Read { range, bom, cut })
    }

    pub(crate) fn separator(&self) -> Separator {
        self.walker.separator()
    }

    /// Keeps `row`, read from `range` while the store was `len` long, under
    /// the walker's `generation`, unless what it was read from changed since:
    /// the walker was reset, the walk has passed a row made from a guess, or
    /// the store took in more bytes the record reached.
    fn keep(
        &self,
        id: u64,
        row: Kept,
        range: RecordRange,
        generation: u64,
        len: u64,
    ) {
        let mut cache = lock(&self.cache);
        if cache.generation != generation {
            return;
        }
        let walked_past = || {
            id < self.walker.walked_upto()
                || self
                    .walker
                    .walk_end()
                    .is_some_and(|e| e.len == self.store.len())
        };
        if range.guessed && walked_past() {
            return;
        }
        if range.end >= len && self.store.len() != len {
            return;
        }
        cache.keep(id, row, range.guessed);
    }

    /// The row shown for a record that can't be read, reversed; the error is
    /// recorded.
    fn unreadable(&self, e: &io::Error) -> Arc<Block> {
        self.record(e);
        let mut row = TableRow::new(Arc::clone(self.sheet.columns()));
        row.push(
            &format!("Can't read: {}", io_reason(e)),
            Style::new().add_modifier(Modifier::REVERSED),
        );
        row.end_cell();
        Arc::new(Block::TableRow(Box::new(row)))
    }

    /// Reads the table anew: its header and columns decided again, then
    /// nothing found or read before kept. The header is decided before the
    /// generation moves on: a row read under the new generation has the new
    /// header, and one read under the old is not kept once the cache is
    /// emptied.
    fn read_anew(&self) {
        self.decide_again();
        self.walker.reset();
        *lock(&self.cache) = Cache::new(self.walker.generation());
    }

    /// Reads the first rows again: the header (unless set) and the columns
    /// are decided again, the separator stays.
    fn decide_again(&self) {
        let Head {
            bytes: head,
            at_end,
            ..
        } = match read_head(self.walker.source()) {
            Ok(head) => head,
            Err(e) => return self.record(&e),
        };
        let separator = SeparatorSetting::Given(self.walker.separator());
        // Never `None`: a file read as `.csv` always is a table.
        let Some(dialect) =
            sniff(&head, NameHint::Csv, separator, self.header)
        else {
            return;
        };
        let (widths, numeric) = first_columns(&head, &dialect, at_end);
        self.sheet.columns().restart(widths, numeric);
        self.sheet.set_header(dialect.header);
        self.undecided
            .store(undecided(&head, &dialect), Ordering::Release);
    }
}

impl Document for CsvDocument {
    /// The first record, or the one after it when it is the header.
    fn first(&self) -> Option<BlockId> {
        if self.store.is_empty() {
            return None;
        }
        if self.has_header() {
            self.next(BlockId(0))
        } else {
            Some(BlockId(0))
        }
    }

    fn last(&self) -> Option<BlockId> {
        let last = self.ok(self.walker.last())??;
        self.row_id(last)
    }

    fn next(&self, id: BlockId) -> Option<BlockId> {
        self.ok(self.walker.next(id.0))?.map(BlockId)
    }

    /// The record before, unless that is the header.
    fn prev(&self, id: BlockId) -> Option<BlockId> {
        let prev = self.ok(self.walker.prev(id.0))??;
        self.row_id(prev)
    }

    /// The row of the record starting at `id`, the header's included. A
    /// record that can't be read shows why in a row of its own, kept nowhere.
    fn block(&self, id: BlockId) -> Arc<Block> {
        if let Some(block) = lock(&self.cache).get(id.0) {
            return block;
        }
        // What the row is read under, taken before any byte is read: a
        // rewrite decides the header before it moves the generation on.
        let generation = self.walker.generation();
        let header = id.0 == 0 && self.has_header();
        let len = self.store.len();
        let mut bytes = Vec::new();
        let read = match self.read_record(id.0, &mut bytes) {
            Ok(read) => read,
            Err(e) => return self.unreadable(&e),
        };
        // The row naming the columns is in no look of what its cells hold.
        let looks = if header {
            CsvLooks::default()
        } else {
            self.looks
        };
        let mut row = row_of(
            &bytes,
            read.bom,
            self.separator(),
            self.sheet.columns(),
            &looks,
        );
        row.set_header(header);
        row.set_cut(read.cut);
        row.set_guess(read.range.guessed);
        let held = row.heap_bytes() + size_of::<Block>();
        let block = Arc::new(Block::TableRow(Box::new(row)));
        let kept = Kept {
            block: Arc::clone(&block),
            end: read.range.end,
            bytes: held,
        };
        self.keep(id.0, kept, read.range, generation, len);
        block
    }

    fn seek_fraction(&self, f: f64) -> Option<BlockId> {
        let start = self.ok(self.walker.start_at_fraction(f))??;
        self.row_id(start).or_else(|| self.first())
    }

    fn fraction(&self, id: BlockId) -> f64 {
        let len = self.store.len();
        if len == 0 {
            return 1.0;
        }
        self.ok(self.walker.range(id.0))
            .map_or(0.0, |r| r.end as f64 / len as f64)
    }

    /// The records before it, the header left out, and one more: the first
    /// row is 1. The header has no number; a record where the walk hasn't
    /// been yet has none so far.
    fn line_number(&self, id: BlockId) -> LineNumber {
        let before = match self.ok(self.walker.number(id.0)) {
            Some(Some(before)) => before,
            _ => return LineNumber::Pending,
        };
        match (before + 1).checked_sub(u64::from(self.has_header())) {
            Some(0) | None => LineNumber::NotApplicable,
            Some(n) => LineNumber::Known(n),
        }
    }

    /// The row numbered `line`, once the walk has found it.
    fn block_for_line(&self, line: u64) -> Option<BlockId> {
        let n = line.checked_sub(1)? + u64::from(self.has_header());
        self.ok(self.walker.nth(n))?.map(BlockId)
    }

    /// The rows, once the walk has counted the records to the end of the
    /// bytes.
    fn total_lines(&self) -> Option<u64> {
        let ended = self
            .walker
            .walk_end()
            .filter(|e| e.len == self.store.len())?;
        Some(ended.records.saturating_sub(u64::from(self.has_header())))
    }

    fn len_bytes(&self) -> u64 {
        self.store.len()
    }

    fn is_complete(&self) -> bool {
        self.store.is_complete()
    }

    /// `Grew` whenever the store is longer than at this document's last
    /// refresh, unless the store says it was written anew. Bytes added keep
    /// everything read but the rows of records that reached the old end,
    /// which may go on: the walk goes on from where it got when it is started
    /// again, and the columns and the header stay. A file cut short or
    /// written anew is read anew: the walk starts over, no row is kept, and
    /// its first rows decide the header and the columns again, the separator
    /// staying. So is a file growing while its first rows have held no record
    /// of data yet and are short of their first MiB (an empty file followed,
    /// a header alone): the rows coming in decide its header and columns.
    /// Once the first MiB is there, what it decided stands, whatever it
    /// holds.
    fn refresh(&self) -> Refresh {
        let old_len = self.seen_len.load(Ordering::Acquire);
        let outcome = match self.store.refresh() {
            Ok(outcome) => outcome,
            Err(e) => {
                self.record(&e);
                return Refresh::Unchanged;
            }
        };
        let len = self.store.len();
        self.seen_len.store(len, Ordering::Release);
        // A refresh of the store made elsewhere may have taken the growth in
        // already.
        let outcome = if outcome == Refresh::Unchanged && len > old_len {
            Refresh::Grew
        } else {
            outcome
        };
        match outcome {
            Refresh::Unchanged => {}
            // Decided with no record of data to go by: little was found or
            // read.
            Refresh::Grew if self.undecided.load(Ordering::Acquire) => {
                self.read_anew()
            }
            Refresh::Grew => lock(&self.cache).drop_reaching(old_len),
            Refresh::Shrank | Refresh::Rewritten => self.read_anew(),
        }
        outcome
    }

    fn take_error(&self) -> Option<String> {
        lock(&self.error).take()
    }

    /// Block ids are first bytes of records: past the end of a file cut short
    /// there is none; inside a record, its start; inside the header, the
    /// first row. When the bytes can't be read, `id` is kept.
    fn block_holding(&self, id: BlockId) -> Option<BlockId> {
        if id.0 > 0 && id.0 >= self.store.len() {
            return None;
        }
        match self.ok(self.walker.start_of(id.0)) {
            Some(start) => self.row_id(start).or_else(|| self.first()),
            None => Some(id),
        }
    }

    /// Reads the record and walks its bytes and its cells together. A read
    /// error is recorded.
    fn byte_at(&self, at: Anchor) -> Option<u64> {
        let id = at.block.0;
        if id >= self.store.len() {
            return None;
        }
        let mut bytes = Vec::new();
        let read = self.ok(self.read_record(id, &mut bytes))?;
        let want = usize::try_from(at.offset).unwrap_or(usize::MAX);
        let mut reached = 0;
        walk_fields(
            &bytes,
            read.bom,
            self.separator(),
            &mut |bytes, shown| {
                let within = shown <= want;
                if within {
                    reached = bytes;
                }
                within
            },
        );
        Some(id + reached as u64)
    }

    /// Reads the record holding `byte` (for the end itself, the last record)
    /// and walks its bytes and its cells together. A byte of the header shows
    /// in the header's row. A read error is recorded.
    fn anchor_at(&self, byte: u64) -> Option<Anchor> {
        let len = self.store.len();
        if byte > len || len == 0 {
            return None;
        }
        let id = self.ok(self.walker.start_of(byte))?;
        let mut bytes = Vec::new();
        let read = self.ok(self.read_record(id, &mut bytes))?;
        let want = byte - id;
        let mut offset = 0;
        walk_fields(
            &bytes,
            read.bom,
            self.separator(),
            &mut |bytes, shown| {
                let within = bytes as u64 <= want;
                if within {
                    offset = shown;
                }
                within
            },
        );
        Some(Anchor {
            block: BlockId(id),
            offset: u32::try_from(offset).unwrap_or(u32::MAX),
        })
    }

    fn search(
        &self,
        q: &Query,
        from: Anchor,
        dir: Direction,
        cancel: &Cancel,
        on_hit: &mut dyn FnMut(Match) -> Flow,
    ) {
        self.scan(q, from, None, dir, cancel, on_hit);
    }

    /// Stops reading records at `until`.
    fn search_until(
        &self,
        q: &Query,
        from: Anchor,
        until: Anchor,
        dir: Direction,
        cancel: &Cancel,
        on_hit: &mut dyn FnMut(Match) -> Flow,
    ) {
        self.scan(q, from, Some(until), dir, cancel, on_hit);
    }

    /// Walks the records from where the last walk got ([`CsvWalker::walk`]:
    /// on a thread named `few-index` once more than 64 KiB is left, a
    /// failure said in the words a line count has), counting them and their
    /// lines; the rows made from a guess before where it got are dropped
    /// before each report. Call it again after [`refresh`](Document::refresh)
    /// reports a change; a walk under way when a refresh reads the table anew
    /// says nothing more.
    fn start_background(&self, notify: Notify) -> Option<Background> {
        let cache = Arc::clone(&self.cache);
        let told: Notify = Arc::new(move |progress| {
            if let Progress::Indexed { upto, .. } = progress {
                lock(&cache).drop_guesses_below(upto);
            }
            notify(progress);
        });
        start_walk(Arc::clone(&self.walker), told)
    }

    fn sheet(&self) -> Option<Arc<dyn Sheet>> {
        Some(Arc::clone(&self.sheet) as Arc<dyn Sheet>)
    }
}
