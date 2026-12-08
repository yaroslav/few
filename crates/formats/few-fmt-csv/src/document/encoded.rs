//! A table of text in another encoding than UTF-8: [`EncodedCsvDocument`],
//! [`CsvDocument`]'s twin. Records are found in the bytes as they are, by the
//! same walker (quotes, line ends and separators are the same bytes in
//! single-byte and multi-byte encodings); each record is decoded before its
//! cells are read, and so are the first rows before they are measured.
//! Everything else, the rows kept, the walk and the sheet, is
//! [`CsvDocument`]'s; text in UTF-8 never runs this code.

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use csvwalker::scan::records_start;
use csvwalker::{
    CsvWalker, Head, NameHint, RecordRange, Separator, SeparatorSetting,
    read_head, sniff,
};
use encoding_rs::Encoding;
use few_doc::table::{Sheet, TableColumns, TableRow, cell_matches};
use few_doc::{
    Anchor, Background, Block, BlockId, Cancel, Direction, Document, Flow,
    LineNumber, Match, Notify, Query, Refresh,
};
use few_fmt_text::decoded::{
    STAND_IN, decode_line, decode_part, display_part_places, display_places,
};
use few_fmt_text::{MARKER_STYLE, invalid_marker};
use few_format::{OpenError, TextEncoding};
use few_stream::{ByteStore, EncodedLines};
use ratatui_core::style::Style;

use super::{
    Cache, CsvDocument, Kept, Read, SHOWN, lock, read_into, undecided,
};
use crate::cells::{CellText, Cells, walk_cells, walk_fields};
use crate::format::CsvSettings;
use crate::looks::CsvLooks;
use crate::sheet::CsvSheet;
use crate::store::Store;
use crate::widths::first_columns;

/// A CSV or TSV file of text in another encoding than UTF-8 as a table:
/// [`CsvDocument`]'s records, rows and sheet, each record decoded before its
/// cells are read. A byte the encoding can't read shows as its marker
/// (`<98>`), as a byte that isn't UTF-8 does in a table of UTF-8.
pub struct EncodedCsvDocument {
    /// The records found, the rows kept, the walk and the sheet.
    table: CsvDocument,
    /// The encoding records are decoded from before their cells are read.
    decodes: &'static Encoding,
}

/// A record's bytes as read and as its cells are read, in buffers kept from
/// record to record.
#[derive(Default)]
struct Record {
    /// The bytes read.
    raw: Vec<u8>,
    /// The bytes decoded, a stand-in for each byte that is no character's.
    decoded: Vec<u8>,
    /// Those bytes, in order.
    bad: Vec<u8>,
}

/// The first rows of a file whose text is in `encoding`, as their cells are
/// read: decoded, a character the end of the bytes read splits left out
/// unless they end the file (`at_end`).
fn head_text(
    encoding: &'static Encoding,
    head: &[u8],
    at_end: bool,
) -> Vec<u8> {
    let (mut text, mut bad) = (Vec::new(), Vec::new());
    if at_end {
        decode_line(encoding, head, &mut text, &mut bad);
    } else {
        decode_part(encoding, head, &mut text, &mut bad);
    }
    text
}

/// Whether `separator` may be a byte of a character of text in `encoding`: in
/// a multi-byte encoding a byte at `0x40` or above can (`|` is the second
/// byte of Shift_JIS's `ポ`), and so can a digit (in gb18030's four-byte
/// characters); in ISO-2022-JP's two-byte mode every byte is printable ASCII,
/// so any separator but a tab can. Records split at such a byte would split
/// characters, so its text makes no table.
fn splits_characters(encoding: TextEncoding, separator: Separator) -> bool {
    let byte = separator.get();
    match encoding.line_ends() {
        Some(ends) if ends == EncodedLines::MULTI_BYTE => {
            byte >= 0x40 || byte.is_ascii_digit()
        }
        Some(ends) if ends == EncodedLines::ISO_2022_JP => byte != b'\t',
        _ => false,
    }
}

/// `cells`, told each [`STAND_IN`]'s real marker: the marker of the byte it
/// stands for, `bad` holding those bytes in order.
struct Patched<'a, C> {
    cells: &'a mut C,
    bad: &'a [u8],
    next: usize,
}

impl<C: Cells> Cells for Patched<'_, C> {
    fn piece(&mut self, bytes: &[u8], shown: &str, marker: bool) -> bool {
        if marker
            && bytes == [STAND_IN]
            && let Some(&byte) = self.bad.get(self.next)
        {
            self.next += 1;
            let shown = invalid_marker(byte);
            let shown =
                std::str::from_utf8(&shown).expect("markers are ASCII");
            return self.cells.piece(bytes, shown, marker);
        }
        self.cells.piece(bytes, shown, marker)
    }

    fn cell_end(&mut self) -> bool {
        self.cells.cell_end()
    }
}

/// Walks the cells of a decoded record ([`walk_cells`] over its decoded
/// bytes), each stand-in shown as the marker of the byte it stands for: what
/// a record of UTF-8 holding those bytes would show.
fn walk_decoded_cells(
    record: &Record,
    bom: usize,
    separator: Separator,
    cells: &mut impl Cells,
) {
    let mut patched = Patched {
        cells,
        bad: &record.bad,
        next: 0,
    };
    walk_cells(&record.decoded, bom, separator, &mut patched);
}

/// The row a decoded `record` makes in the table of `columns`, as
/// [`row_of`](crate::cells::row_of) makes one of a record of UTF-8.
fn row_of(
    record: &Record,
    bom: usize,
    separator: Separator,
    columns: &Arc<TableColumns>,
    looks: &CsvLooks,
) -> TableRow {
    struct Row<'a> {
        row: &'a mut TableRow,
        looks: &'a CsvLooks,
        /// The cell's text so far, while it shows no marker: it takes its
        /// look once it ends.
        cell: String,
        /// The cell has shown a marker: its text went in as it came.
        marked: bool,
    }
    impl Cells for Row<'_> {
        fn piece(&mut self, _: &[u8], shown: &str, marker: bool) -> bool {
            if !self.marked && !marker {
                self.cell.push_str(shown);
                return true;
            }
            if !self.marked {
                self.row.push(&self.cell, Style::new());
                self.marked = true;
            }
            self.row.push(
                shown,
                if marker { MARKER_STYLE } else { Style::new() },
            );
            true
        }
        fn cell_end(&mut self) -> bool {
            if !self.marked {
                let look = self.looks.of(&self.cell).unwrap_or_default();
                self.row.push(&self.cell, look);
            }
            self.cell.clear();
            self.marked = false;
            self.row.end_cell();
            true
        }
    }
    let mut row = TableRow::new(Arc::clone(columns));
    let mut cells = Row {
        row: &mut row,
        looks,
        cell: String::new(),
        marked: false,
    };
    walk_decoded_cells(record, bom, separator, &mut cells);
    row
}

/// Makes `cells`' text and ends the cells of the decoded `record`, as
/// [`CellText::take_in`] does for a record of UTF-8.
fn take_in(
    cells: &mut CellText,
    record: &Record,
    bom: usize,
    separator: Separator,
) {
    struct Text<'a> {
        text: &'a mut String,
        ends: &'a mut Vec<u32>,
    }
    impl Cells for Text<'_> {
        fn piece(&mut self, _: &[u8], shown: &str, _: bool) -> bool {
            self.text.push_str(shown);
            true
        }
        fn cell_end(&mut self) -> bool {
            self.ends.push(self.text.len() as u32);
            true
        }
    }
    cells.text.clear();
    cells.ends.clear();
    let mut text = Text {
        text: &mut cells.text,
        ends: &mut cells.ends,
    };
    walk_decoded_cells(record, bom, separator, &mut text);
}

impl EncodedCsvDocument {
    /// Opens `store`, text in `encoding` (not UTF-8: that is a
    /// [`CsvDocument`]), as a table, as [`CsvDocument::open`] opens one, its
    /// first rows decoded before they are sniffed and measured.
    ///
    /// # Errors
    ///
    /// [`OpenError::Io`] named `name` (the file's path, or what a stream is
    /// called) when the first rows can't be read; [`OpenError::NoFormat`] for
    /// text in UTF-16 (whose units hold separators' bytes), and for a
    /// separator a multi-byte encoding may hold inside a character.
    pub fn open(
        store: Arc<dyn ByteStore>,
        name: &Path,
        hint: NameHint,
        settings: CsvSettings,
        encoding: TextEncoding,
    ) -> Result<EncodedCsvDocument, OpenError> {
        if !encoding.reads_tables() {
            return Err(OpenError::NoFormat);
        }
        let decodes = encoding.encoding();
        let source = Store(Arc::clone(&store));
        let Head {
            bytes: head,
            at_end,
            ..
        } = read_head(&source).map_err(|source| OpenError::Io {
            path: name.to_owned(),
            source,
        })?;
        let head = head_text(decodes, &head, at_end);
        let sniffed =
            |hint| sniff(&head, hint, settings.separator, settings.header);
        let dialect = sniffed(hint)
            .or_else(|| sniffed(NameHint::Csv))
            .ok_or(OpenError::NoFormat)?;
        if splits_characters(encoding, dialect.separator) {
            return Err(OpenError::NoFormat);
        }
        let walker = Arc::new(CsvWalker::new(source, dialect.separator));
        let (widths, numeric) = first_columns(&head, &dialect, at_end);
        let columns = Arc::new(TableColumns::new(Vec::new(), numeric));
        columns.widen(&widths, 0);
        let error = Arc::new(Mutex::new(None));
        let len = store.len();
        let table = CsvDocument {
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
        };
        Ok(EncodedCsvDocument { table, decodes })
    }

    /// Reads into `record` the record starting at `id`, decoded: all of it
    /// with its line end, or the first [`SHOWN`] bytes of a longer one, a
    /// character they end inside left out.
    fn read_record(&self, id: u64, record: &mut Record) -> io::Result<Read> {
        let table = &self.table;
        let range = table.walker.range(id)?;
        let cut = range.content_end - range.start > SHOWN;
        let end = if cut { range.start + SHOWN } else { range.end };
        read_into(&*table.store, range.start..end, &mut record.raw)?;
        if cut {
            decode_part(
                self.decodes,
                &record.raw,
                &mut record.decoded,
                &mut record.bad,
            );
        } else {
            decode_line(
                self.decodes,
                &record.raw,
                &mut record.decoded,
                &mut record.bad,
            );
        }
        let bom = if id == 0 {
            records_start(&record.decoded)
        } else {
            0
        };
        Ok(Read { range, bom, cut })
    }

    /// Walks the record read into `record` (from `id`, as `read` says) and
    /// its cells' text together, as [`walk_fields`] does, places in the bytes
    /// as read through the decoder's.
    fn walk_record(
        &self,
        id: u64,
        record: &Record,
        read: &Read,
        each: &mut dyn FnMut(usize, usize) -> bool,
    ) {
        let separator = self.table.separator();
        let cells =
            |text: &[u8], each: &mut dyn FnMut(usize, usize) -> bool| {
                let bom = if id == 0 { records_start(text) } else { 0 };
                walk_fields(text, bom, separator, each);
            };
        // A record cut short shows its bytes as `read_record` decoded them: a
        // character the cut splits shows nothing.
        if read.cut {
            display_part_places(self.decodes, &record.raw, cells, each);
        } else {
            display_places(self.decodes, &record.raw, cells, each);
        }
    }

    /// Reads the table anew, as [`CsvDocument`] does, its first rows decoded.
    fn read_anew(&self) {
        self.decide_again();
        self.table.walker.reset();
        *lock(&self.table.cache) = Cache::new(self.table.walker.generation());
    }

    /// Reads the first rows again, decoded: the header (unless set) and the
    /// columns are decided again, the separator stays.
    fn decide_again(&self) {
        let table = &self.table;
        let Head {
            bytes: head,
            at_end,
            ..
        } = match read_head(table.walker.source()) {
            Ok(head) => head,
            Err(e) => return table.record(&e),
        };
        let head = head_text(self.decodes, &head, at_end);
        let separator = SeparatorSetting::Given(table.walker.separator());
        // Never `None`: a file read as `.csv` always is a table.
        let Some(dialect) =
            sniff(&head, NameHint::Csv, separator, table.header)
        else {
            return;
        };
        let (widths, numeric) = first_columns(&head, &dialect, at_end);
        table.sheet.columns().restart(widths, numeric);
        table.sheet.set_header(dialect.header);
        table
            .undecided
            .store(undecided(&head, &dialect), Ordering::Release);
    }

    /// Emits matches as [`CsvDocument`]'s search does, each record decoded.
    fn scan(
        &self,
        q: &Query,
        from: Anchor,
        until: Option<Anchor>,
        dir: Direction,
        cancel: &Cancel,
        on_hit: &mut dyn FnMut(Match) -> Flow,
    ) {
        let table = &self.table;
        let past = |id: BlockId| {
            until.is_some_and(|u| match dir {
                Direction::Forward => id > u.block,
                Direction::Backward => id < u.block,
            })
        };
        let mut bounded = |m: Match| {
            if until.is_none_or(|u| dir.within(m.anchor, u)) {
                on_hit(m)
            } else {
                Flow::Stop
            }
        };
        let (mut id, mut offset) = (from.block, Some(from.offset));
        if id.0 == 0 && table.has_header() {
            match (dir, table.first()) {
                (Direction::Forward, Some(first)) => {
                    (id, offset) = (first, None)
                }
                _ => return,
            }
        }
        let mut record = Record::default();
        let mut cells = CellText::default();
        let mut spans = Vec::new();
        loop {
            if cancel.is_cancelled() || past(id) {
                return;
            }
            let Some(read) = table.ok(self.read_record(id.0, &mut record))
            else {
                return;
            };
            take_in(&mut cells, &record, read.bom, table.separator());
            let flow = match dir {
                Direction::Forward => {
                    let from = offset.unwrap_or(0);
                    cell_matches(q, &cells.text, &cells.ends, |start, end| {
                        if start < from {
                            Flow::Continue
                        } else {
                            bounded(hit(id, start, end))
                        }
                    })
                }
                Direction::Backward => {
                    let limit = offset.unwrap_or(u32::MAX);
                    spans.clear();
                    cell_matches(
                        q,
                        &cells.text,
                        &cells.ends,
                        |start, end| {
                            if start >= limit {
                                return Flow::Stop;
                            }
                            spans.push((start, end));
                            Flow::Continue
                        },
                    );
                    spans
                        .iter()
                        .rev()
                        .map(|&(start, end)| bounded(hit(id, start, end)))
                        .find(|&flow| flow == Flow::Stop)
                        .unwrap_or(Flow::Continue)
                }
            };
            if flow == Flow::Stop {
                return;
            }
            offset = None;
            let step = match dir {
                Direction::Forward => table.next(id),
                Direction::Backward => table.prev(id),
            };
            let Some(next) = step else {
                return;
            };
            id = next;
        }
    }
}

fn hit(id: BlockId, start: u32, end: u32) -> Match {
    Match {
        anchor: Anchor {
            block: id,
            offset: start,
        },
        len: end - start,
    }
}

impl Document for EncodedCsvDocument {
    fn first(&self) -> Option<BlockId> {
        self.table.first()
    }

    fn last(&self) -> Option<BlockId> {
        self.table.last()
    }

    fn next(&self, id: BlockId) -> Option<BlockId> {
        self.table.next(id)
    }

    fn prev(&self, id: BlockId) -> Option<BlockId> {
        self.table.prev(id)
    }

    /// The row of the record starting at `id`, decoded, as [`CsvDocument`]
    /// makes one.
    fn block(&self, id: BlockId) -> Arc<Block> {
        let table = &self.table;
        if let Some(block) = lock(&table.cache).get(id.0) {
            return block;
        }
        // What the row is read under, taken before any byte is read: a
        // rewrite decides the header before it moves the generation on.
        let generation = table.walker.generation();
        let header = id.0 == 0 && table.has_header();
        let len = table.store.len();
        let mut record = Record::default();
        let read = match self.read_record(id.0, &mut record) {
            Ok(read) => read,
            Err(e) => return table.unreadable(&e),
        };
        // The row naming the columns is in no look of what its cells hold.
        let looks = if header {
            CsvLooks::default()
        } else {
            table.looks
        };
        let mut row = row_of(
            &record,
            read.bom,
            table.separator(),
            table.sheet.columns(),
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
        let range: RecordRange = read.range;
        table.keep(id.0, kept, range, generation, len);
        block
    }

    fn seek_fraction(&self, f: f64) -> Option<BlockId> {
        self.table.seek_fraction(f)
    }

    fn fraction(&self, id: BlockId) -> f64 {
        self.table.fraction(id)
    }

    fn line_number(&self, id: BlockId) -> LineNumber {
        self.table.line_number(id)
    }

    fn block_for_line(&self, line: u64) -> Option<BlockId> {
        self.table.block_for_line(line)
    }

    fn total_lines(&self) -> Option<u64> {
        self.table.total_lines()
    }

    fn len_bytes(&self) -> u64 {
        self.table.len_bytes()
    }

    fn is_complete(&self) -> bool {
        self.table.is_complete()
    }

    /// As [`CsvDocument`]'s, the first rows decoded when they decide the
    /// table again.
    fn refresh(&self) -> Refresh {
        let table = &self.table;
        let old_len = table.seen_len.load(Ordering::Acquire);
        let outcome = match table.store.refresh() {
            Ok(outcome) => outcome,
            Err(e) => {
                table.record(&e);
                return Refresh::Unchanged;
            }
        };
        let len = table.store.len();
        table.seen_len.store(len, Ordering::Release);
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
            Refresh::Grew if table.undecided.load(Ordering::Acquire) => {
                self.read_anew()
            }
            Refresh::Grew => lock(&table.cache).drop_reaching(old_len),
            Refresh::Shrank | Refresh::Rewritten => self.read_anew(),
        }
        outcome
    }

    fn take_error(&self) -> Option<String> {
        self.table.take_error()
    }

    fn block_holding(&self, id: BlockId) -> Option<BlockId> {
        self.table.block_holding(id)
    }

    /// Reads the record and walks its bytes and its decoded cells together. A
    /// read error is recorded.
    fn byte_at(&self, at: Anchor) -> Option<u64> {
        let id = at.block.0;
        if id >= self.table.store.len() {
            return None;
        }
        let mut record = Record::default();
        let read = self.table.ok(self.read_record(id, &mut record))?;
        let want = usize::try_from(at.offset).unwrap_or(usize::MAX);
        let mut reached = 0;
        self.walk_record(id, &record, &read, &mut |bytes, shown| {
            let within = shown <= want;
            if within {
                reached = bytes;
            }
            within
        });
        Some(id + reached as u64)
    }

    /// Reads the record holding `byte` (for the end itself, the last record)
    /// and walks its bytes and its decoded cells together. A read error is
    /// recorded.
    fn anchor_at(&self, byte: u64) -> Option<Anchor> {
        let table = &self.table;
        let len = table.store.len();
        if byte > len || len == 0 {
            return None;
        }
        let id = table.ok(table.walker.start_of(byte))?;
        let mut record = Record::default();
        let read = table.ok(self.read_record(id, &mut record))?;
        let want = byte - id;
        let mut offset = 0;
        self.walk_record(id, &record, &read, &mut |bytes, shown| {
            let within = bytes as u64 <= want;
            if within {
                offset = shown;
            }
            within
        });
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

    fn start_background(&self, notify: Notify) -> Option<Background> {
        self.table.start_background(notify)
    }

    fn sheet(&self) -> Option<Arc<dyn Sheet>> {
        self.table.sheet()
    }
}
