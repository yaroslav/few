//! Front matter: a block of YAML between `---` lines, or of TOML between
//! `+++` lines, at the very top of a markdown file, found by few itself (a
//! `---` block lower down is a rule and a heading, as GitHub shows it), and
//! shown as GitHub draws it: a table of its keys across the top, each value
//! in the cell under its key.
//!
//! A value shows as lines: a scalar as written (a block scalar's lines kept),
//! a list one item a line, a mapping its `key: value` lines; what a list or
//! mapping holds deeper goes two no-break spaces further in a level, a list
//! item that is itself a list or mapping starting with `- `, and past
//! [`MAX_LEVELS`] levels only `…` shows. YAML is read through its event
//! parser alone, so an alias shows the scalar its anchor names (a
//! collection's as `…`), never expanded; TOML's keys come back in the order
//! they are written. Front matter that holds nothing (no keys, or YAML
//! comments alone) shows nothing.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;

use toml::Spanned;
use toml::de::{DeTable, DeValue};
use yaml_rust2::parser::{Event, Parser};
use yaml_rust2::scanner::TScalarStyle;

/// The most front matter shown as a table, and the most its cells hold (keys
/// and lines, what aliases name included); larger shows as its text.
const MAX_FRONT_MATTER_BYTES: usize = 1 << 20;

/// The most keys, at every level, front matter shown as a table holds.
const MAX_KEYS: usize = 1000;

/// The most lines its cells hold together.
const MAX_LINES: usize = 10_000;

/// The levels a value shows; deeper is `…`.
const MAX_LEVELS: usize = 8;

/// Two no-break spaces: a level deeper in a cell (ordinary spaces would
/// collapse).
const INDENT: &str = "\u{a0}\u{a0}";

/// What front matter is written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Yaml,
    Toml,
}

/// Front matter found at the top of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Found {
    pub kind: Kind,
    /// The block, its delimiter lines included, the last one's line end left
    /// out.
    pub block: Range<usize>,
    /// What the delimiter lines hold.
    pub inner: Range<usize>,
    /// Where the markdown after it starts.
    pub body: usize,
}

/// The front matter `text` starts with: a line `---` (YAML) or `+++` (TOML),
/// spaces and tabs after it allowed, closed by a later line `---` or `...`
/// (YAML) or `+++` (TOML). No closing line, no front matter.
pub(crate) fn find(text: &str) -> Option<Found> {
    let mut lines = lines(text);
    let (_, first, inner_start) = lines.next()?;
    let kind = match delimiter(&text[..first]) {
        "---" => Kind::Yaml,
        "+++" => Kind::Toml,
        _ => return None,
    };
    for (start, end, next) in lines {
        let closes = matches!(
            (kind, delimiter(&text[start..end])),
            (Kind::Yaml, "---" | "...") | (Kind::Toml, "+++")
        );
        if closes {
            return Some(Found {
                kind,
                block: 0..end,
                inner: inner_start..start,
                body: next,
            });
        }
    }
    None
}

/// A line as a delimiter: its spaces and tabs at the end left out.
fn delimiter(line: &str) -> &str {
    line.trim_end_matches([' ', '\t'])
}

/// Each line of `text`: where it starts, where its text ends, and where the
/// next starts, lines ending at `\n`, `\r\n` or a lone `\r` as markdown's do.
fn lines(text: &str) -> impl Iterator<Item = (usize, usize, usize)> + '_ {
    let bytes = text.as_bytes();
    let mut at = 0;
    std::iter::from_fn(move || {
        if at >= bytes.len() {
            return None;
        }
        let start = at;
        let end = memchr::memchr2(b'\n', b'\r', &bytes[start..])
            .map_or(bytes.len(), |i| start + i);
        let next = match bytes.get(end) {
            Some(b'\r') if bytes.get(end + 1) == Some(&b'\n') => end + 2,
            Some(_) => end + 1,
            None => end,
        };
        at = next;
        Some((start, end, next))
    })
}

/// Front matter as a table: one column a top-level key, in the order written.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Table {
    pub columns: Vec<Column>,
    /// Its `title`, when that is text.
    pub title: Option<String>,
}

/// A top-level key and the lines its value shows as.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Column {
    pub key: String,
    /// Where the key stands in the markdown.
    pub at: usize,
    pub lines: Vec<String>,
}

/// Front matter `found` in `text` as a table (of no columns when it holds
/// nothing): `None` when it doesn't parse, isn't a mapping, or is larger than
/// a table shows (it then shows as its text).
pub(crate) fn table(text: &str, found: &Found) -> Option<Table> {
    let inner = &text[found.inner.clone()];
    if inner.len() > MAX_FRONT_MATTER_BYTES {
        return None;
    }
    let mut cells = Cells::default();
    match found.kind {
        Kind::Yaml => yaml(inner, found.inner.start, &mut cells)?,
        Kind::Toml => toml(inner, found.inner.start, &mut cells)?,
    }
    Some(cells.table)
}

/// The table being made, and what bounds it.
#[derive(Default)]
struct Cells {
    table: Table,
    keys: usize,
    lines: usize,
    /// The bytes its keys and lines hold.
    bytes: usize,
    /// What starts the next line in place of its indent: the dashes of the
    /// list items whose first line it is.
    pending: Option<String>,
}

/// Past a bound: the front matter shows as its text.
struct Over;

impl Cells {
    /// A top-level key standing at byte `at`.
    fn column(&mut self, key: String, at: usize) -> Result<(), Over> {
        self.count_key()?;
        self.count_bytes(key.len())?;
        self.pending = None;
        self.table.columns.push(Column {
            key,
            at,
            lines: Vec::new(),
        });
        Ok(())
    }

    fn count_key(&mut self) -> Result<(), Over> {
        self.keys += 1;
        if self.keys > MAX_KEYS {
            Err(Over)
        } else {
            Ok(())
        }
    }

    /// `bytes` more held in the cells.
    fn count_bytes(&mut self, bytes: usize) -> Result<(), Over> {
        self.bytes += bytes;
        if self.bytes > MAX_FRONT_MATTER_BYTES {
            Err(Over)
        } else {
            Ok(())
        }
    }

    /// A line of the cell, `depth` levels in.
    fn line(&mut self, depth: usize, text: &str) -> Result<(), Over> {
        self.lines += 1;
        if self.lines > MAX_LINES {
            return Err(Over);
        }
        let indent = self
            .pending
            .as_ref()
            .map_or(INDENT.len() * depth, String::len);
        self.count_bytes(indent + text.len())?;
        let mut line =
            self.pending.take().unwrap_or_else(|| INDENT.repeat(depth));
        line.push_str(text);
        if let Some(column) = self.table.columns.last_mut() {
            column.lines.push(line);
        }
        Ok(())
    }

    /// A scalar, `depth` levels in: each of its lines.
    fn scalar(&mut self, depth: usize, text: &str) -> Result<(), Over> {
        for line in text.split('\n') {
            self.line(depth, line)?;
        }
        Ok(())
    }

    /// `key` and its scalar value, `depth` levels in: `key: value`, or `key:`
    /// and the lines of a value of several a level deeper.
    fn entry(
        &mut self,
        depth: usize,
        key: &str,
        value: &str,
    ) -> Result<(), Over> {
        if value.is_empty() {
            self.line(depth, &format!("{key}:"))
        } else if value.contains('\n') {
            self.line(depth, &format!("{key}:"))?;
            self.scalar(depth + 1, value)
        } else {
            self.line(depth, &format!("{key}: {value}"))
        }
    }

    /// A list item that is itself a list or mapping, in a list `depth` levels
    /// in: its first line starts with a dash.
    fn item(&mut self, depth: usize) {
        let mut dashes =
            self.pending.take().unwrap_or_else(|| INDENT.repeat(depth));
        dashes.push_str("- ");
        self.pending = Some(dashes);
    }

    /// Opens a mapping (`map`) or a list `depth` levels into its cell: shown,
    /// or past the levels shown, `…`.
    fn open(
        &mut self,
        stack: &mut Vec<Frame>,
        depth: usize,
        map: bool,
    ) -> Result<(), Over> {
        if depth >= MAX_LEVELS {
            stack.push(Frame::Hidden { open: 1 });
            return self.line(depth, "…");
        }
        stack.push(if map {
            Frame::Map { depth, key: None }
        } else {
            Frame::Seq { depth }
        });
        Ok(())
    }
}

/// A YAML collection being read.
enum Frame {
    /// A mapping `depth` levels into its cell, and the key read whose value
    /// comes next.
    Map {
        depth: usize,
        key: Option<String>,
    },
    Seq {
        depth: usize,
    },
    /// Past the levels shown: how many collections are open in it.
    Hidden {
        open: usize,
    },
}

/// A YAML event as the table reads it.
enum Read {
    Scalar(String),
    Map,
    Seq,
    End,
}

/// YAML front matter `inner`, starting at byte `start` of the markdown, into
/// `cells`: `None` when it doesn't parse, its document is no mapping, or it
/// passes a bound.
fn yaml(inner: &str, start: usize, cells: &mut Cells) -> Option<()> {
    let mut parser = Parser::new_from_str(inner);
    // Scalars named by an anchor; a collection's alias shows as `…`.
    let mut anchors: HashMap<usize, String> = HashMap::new();
    let mut stack: Vec<Frame> = Vec::new();
    // The top-level key whose value comes next, and where it stands (a char
    // index).
    let mut top: Option<(String, usize)> = None;
    let mut chars = CharToByte::new(inner);
    let mut root = false;
    loop {
        let (event, mark) = parser.next_token().ok()?;
        let read = match event {
            Event::StreamStart | Event::DocumentStart | Event::Nothing => {
                continue;
            }
            Event::DocumentEnd | Event::StreamEnd => break,
            Event::Scalar(value, style, anchor, _) => {
                // A null (`~`, or nothing written) is an empty cell.
                let value = if style == TScalarStyle::Plain && value == "~" {
                    String::new()
                } else {
                    value
                };
                if anchor > 0 {
                    anchors.insert(anchor, value.clone());
                }
                Read::Scalar(value)
            }
            Event::Alias(id) => Read::Scalar(
                anchors.get(&id).cloned().unwrap_or_else(|| "…".to_owned()),
            ),
            Event::MappingStart(..) => Read::Map,
            Event::SequenceStart(..) => Read::Seq,
            Event::MappingEnd | Event::SequenceEnd => Read::End,
        };
        if !root {
            // The document is a mapping, or no table.
            if !matches!(read, Read::Map) {
                return None;
            }
            root = true;
            continue;
        }
        let done = match stack.last_mut() {
            None => match (top.take(), read) {
                (None, Read::Scalar(key)) => {
                    top = Some((key, mark.index()));
                    Ok(())
                }
                (None, Read::End) => break,
                (None, Read::Map | Read::Seq) | (Some(_), Read::End) => {
                    return None;
                }
                (Some((key, at)), value) => {
                    let title = key == "title";
                    cells.column(key, start + chars.byte(at)).ok()?;
                    match value {
                        Read::Scalar(text) => {
                            if title && !text.is_empty() {
                                cells.table.title = Some(text.clone());
                            }
                            cells.scalar(0, &text)
                        }
                        Read::Map => cells.open(&mut stack, 0, true),
                        Read::Seq => cells.open(&mut stack, 0, false),
                        Read::End => return None,
                    }
                }
            },
            Some(Frame::Hidden { open }) => {
                match read {
                    Read::Map | Read::Seq => *open += 1,
                    Read::End => {
                        *open -= 1;
                        if *open == 0 {
                            stack.pop();
                        }
                    }
                    Read::Scalar(_) => {}
                }
                Ok(())
            }
            Some(Frame::Map { depth, key }) => {
                let depth = *depth;
                match (key.take(), read) {
                    (None, Read::Scalar(text)) => {
                        *key = Some(text);
                        cells.count_key()
                    }
                    (None, Read::End) => {
                        stack.pop();
                        Ok(())
                    }
                    // A key that is a list or a mapping.
                    (None, _) | (Some(_), Read::End) => return None,
                    (Some(key), Read::Scalar(text)) => {
                        cells.entry(depth, &key, &text)
                    }
                    (Some(key), collection) => {
                        let map = matches!(collection, Read::Map);
                        cells.line(depth, &format!("{key}:")).and_then(|()| {
                            cells.open(&mut stack, depth + 1, map)
                        })
                    }
                }
            }
            Some(Frame::Seq { depth }) => {
                let depth = *depth;
                match read {
                    Read::Scalar(text) => cells.scalar(depth, &text),
                    Read::Map | Read::Seq => {
                        cells.item(depth);
                        cells.open(
                            &mut stack,
                            depth + 1,
                            matches!(read, Read::Map),
                        )
                    }
                    Read::End => {
                        stack.pop();
                        Ok(())
                    }
                }
            }
        };
        done.ok()?;
    }
    Some(())
}

/// Char indices into a text as byte offsets, asked for in order.
struct CharToByte<'a> {
    text: &'a str,
    chars: usize,
    byte: usize,
}

impl<'a> CharToByte<'a> {
    fn new(text: &'a str) -> CharToByte<'a> {
        CharToByte {
            text,
            chars: 0,
            byte: 0,
        }
    }

    /// The byte where char `chars` starts.
    fn byte(&mut self, chars: usize) -> usize {
        if chars < self.chars {
            self.chars = 0;
            self.byte = 0;
        }
        let rest = &self.text[self.byte..];
        let ahead = rest
            .char_indices()
            .nth(chars - self.chars)
            .map_or(rest.len(), |(i, _)| i);
        self.byte += ahead;
        self.chars = chars;
        self.byte
    }
}

/// A TOML table's entries in the order they are written.
type Entries<'t, 'i> =
    Vec<(&'t Spanned<Cow<'i, str>>, &'t Spanned<DeValue<'i>>)>;

fn in_order<'t, 'i>(table: &'t DeTable<'i>) -> Entries<'t, 'i> {
    let mut entries: Entries<'t, 'i> = table.iter().collect();
    entries.sort_by_key(|(key, _)| key.span().start);
    entries
}

/// TOML front matter `inner`, starting at byte `start` of the markdown, into
/// `cells`, its keys in the order written: `None` when it doesn't parse or
/// passes a bound.
fn toml(inner: &str, start: usize, cells: &mut Cells) -> Option<()> {
    let table = DeTable::parse(inner).ok()?;
    for (key, value) in in_order(table.get_ref()) {
        cells
            .column(key.get_ref().to_string(), start + key.span().start)
            .ok()?;
        if key.get_ref() == "title"
            && let DeValue::String(title) = value.get_ref()
        {
            cells.table.title = Some(title.to_string());
        }
        toml_value(inner, value, 0, cells).ok()?;
    }
    Some(())
}

/// A TOML scalar as written (a string as it reads); `None` for an array or a
/// table.
fn toml_scalar(inner: &str, value: &Spanned<DeValue<'_>>) -> Option<String> {
    match value.get_ref() {
        DeValue::String(text) => Some(text.to_string()),
        DeValue::Array(_) | DeValue::Table(_) => None,
        _ => inner.get(value.span()).map(str::to_owned),
    }
}

/// TOML `value`, `depth` levels into its cell, as lines.
fn toml_value(
    inner: &str,
    value: &Spanned<DeValue<'_>>,
    depth: usize,
    cells: &mut Cells,
) -> Result<(), Over> {
    if let Some(text) = toml_scalar(inner, value) {
        return cells.scalar(depth, &text);
    }
    if depth >= MAX_LEVELS {
        return cells.line(depth, "…");
    }
    match value.get_ref() {
        DeValue::Array(items) => {
            for item in items.iter() {
                if toml_scalar(inner, item).is_some() {
                    toml_value(inner, item, depth, cells)?;
                } else {
                    cells.item(depth);
                    toml_value(inner, item, depth + 1, cells)?;
                }
            }
        }
        DeValue::Table(table) => {
            for (key, value) in in_order(table) {
                cells.count_key()?;
                match toml_scalar(inner, value) {
                    Some(text) => cells.entry(depth, key.get_ref(), &text)?,
                    None => {
                        cells.line(depth, &format!("{}:", key.get_ref()))?;
                        toml_value(inner, value, depth + 1, cells)?;
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}
