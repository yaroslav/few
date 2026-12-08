//! Where a markdown file's headings start in its text: what its source view
//! moves through it by, heading to heading.

use std::borrow::Cow;

use few_doc::{Anchor, BlockId, Heading, HeadingAt};
use few_format::{EncodingSetting, PROBE_LEN, TextEncoding};
use few_stream::EncodedLines;
use pulldown_cmark::{Event, Parser, Tag, TagEnd};

use crate::emoji::emojified;
use crate::format::{MAX_MARKDOWN_BYTES, decoded};
use crate::front;
use crate::write::{capped, fits, options};

/// The most bytes of a heading's text its title keeps: more than a contents
/// shows.
const MOST_TITLE: usize = 1024;

/// The headings of markdown `text` (a file's bytes, as its source view shows
/// them), in order, the ATX and setext ones the preview shows, and those of
/// raw HTML starting a line (`<h1 align="center">`): each at the start of the
/// line it starts on (the source view's block there, named by its first
/// byte), with its level and its text as the preview shows it. Front matter
/// at the top is passed over, and a `#` line in code is no heading. Nothing
/// for a file few shows no preview of: one larger than
/// [`MAX_MARKDOWN_BYTES`], or one marked up too densely to read within a
/// preview's memory.
///
/// It reads all of `text`: ask once for a file's text. The text's encoding is
/// told from its first bytes, as its source view tells it unless named
/// ([`source_headings_in`]).
#[must_use]
pub fn source_headings(text: &[u8]) -> Vec<Heading> {
    let head = &text[..text.len().min(PROBE_LEN)];
    let encoding = TextEncoding::tell(
        EncodingSetting::Auto,
        head,
        head.len() == text.len(),
    );
    source_headings_in(text, encoding)
}

/// [`source_headings`] of `text` in `encoding`.
#[must_use]
pub fn source_headings_in(
    text: &[u8],
    encoding: TextEncoding,
) -> Vec<Heading> {
    if text.len() as u64 > MAX_MARKDOWN_BYTES {
        return Vec::new();
    }
    let markdown = decoded(text, encoding);
    if !fits(&markdown) {
        return Vec::new();
    }
    let body = front::find(&markdown).map_or(0, |found| found.body);
    // Read as the preview reads it: the nesting past the cap as text, its
    // lines the text's, one for one.
    let capped = match capped(&markdown[body..]) {
        Cow::Borrowed(_) => None,
        Cow::Owned(capped) => Some(format!("{}{capped}", &markdown[..body])),
    };
    let markdown = capped.map_or(markdown, Cow::Owned);
    let mut lines = LineStarts {
        decoded: markdown.as_bytes(),
        at: 0,
        bytes: text,
        ends: encoding.line_ends(),
        start: 0,
    };
    let mut headings = Vec::new();
    // The heading open: its level, its first byte in `markdown`, its title so
    // far and its text not yet read for emoji.
    let mut open: Option<(u8, usize, String, String)> = None;
    for (event, range) in
        Parser::new_ext(&markdown[body..], options()).into_offset_iter()
    {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                open = Some((
                    level as u8,
                    body + range.start,
                    String::new(),
                    String::new(),
                ));
            }
            Event::End(TagEnd::Heading(_)) => {
                let Some((level, start, mut title, pending)) = open.take()
                else {
                    continue;
                };
                title.push_str(&emojified(&pending));
                let title = collapsed(&title);
                if !title.is_empty() {
                    let block = BlockId(lines.line_start(start));
                    headings.push(Heading {
                        level,
                        at: HeadingAt::Text(Anchor::start(block)),
                        title,
                    });
                }
            }
            Event::Text(text) => {
                if let Some((.., pending)) = &mut open {
                    pending.push_str(&text);
                }
            }
            // Code and math as they are written, never emoji.
            Event::Code(text)
            | Event::InlineMath(text)
            | Event::DisplayMath(text) => {
                if let Some((.., title, pending)) = &mut open {
                    title.push_str(&emojified(&std::mem::take(pending)));
                    title.push_str(&text);
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some((.., pending)) = &mut open {
                    pending.push(' ');
                }
            }
            // A heading of raw HTML starting a line of an HTML block, as
            // READMEs open.
            Event::Html(html) if open.is_none() => {
                if let Some((level, title)) = raw_heading(&html) {
                    let block = BlockId(lines.line_start(body + range.start));
                    headings.push(Heading {
                        level,
                        at: HeadingAt::Text(Anchor::start(block)),
                        title,
                    });
                }
            }
            _ => {}
        }
    }
    headings
}

/// The heading a line of raw HTML starts with (`<h2
/// align="center">Name</h2>`): its level and its text, the tags in it left
/// out; none for any other line, or one saying nothing.
fn raw_heading(line: &str) -> Option<(u8, Box<str>)> {
    let line = line.trim_start_matches(' ');
    let bytes = line.as_bytes();
    let level = match bytes {
        [b'<', b'h' | b'H', digit @ b'1'..=b'6', after, ..]
            if after.is_ascii_whitespace()
                || matches!(after, b'>' | b'/') =>
        {
            digit - b'0'
        }
        _ => return None,
    };
    let inner = &line[line.find('>')? + 1..];
    let end = inner
        .to_ascii_lowercase()
        .find("</h")
        .unwrap_or(inner.len());
    let mut text = String::new();
    let mut in_tag = false;
    for c in inner[..end].chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => text.push(c),
            _ => {}
        }
    }
    let text = text
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
    let title = collapsed(&text);
    (!title.is_empty()).then_some((level, title))
}

/// `text` with its white space collapsed to one space and trimmed, as a page
/// shows it, its control characters left out, its first [`MOST_TITLE`] bytes
/// at most.
fn collapsed(text: &str) -> Box<str> {
    let mut out = String::new();
    for word in text.split_ascii_whitespace() {
        if out.len() >= MOST_TITLE {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.extend(word.chars().filter(|c| !c.is_control()));
    }
    let out = out.trim_end();
    out[..out.floor_char_boundary(MOST_TITLE)].into()
}

/// The first byte of the line holding a byte of the decoded text, in the
/// bytes it was decoded from (which hold the same line feeds), asked for
/// going forward.
struct LineStarts<'a> {
    decoded: &'a [u8],
    /// The decoded text is counted up to here.
    at: usize,
    bytes: &'a [u8],
    /// How the lines of `bytes` end: `None` for UTF-8.
    ends: Option<EncodedLines>,
    /// Where the line holding `at` starts in `bytes`.
    start: usize,
}

impl LineStarts<'_> {
    fn line_start(&mut self, byte: usize) -> u64 {
        if byte < self.at {
            // Never asked going back; counted again from the start should it
            // be.
            self.at = 0;
            self.start = 0;
        }
        let feeds =
            memchr::memchr_iter(b'\n', &self.decoded[self.at..byte]).count();
        self.at = byte;
        if feeds > 0 {
            let past = match self.ends {
                None => memchr::memchr_iter(b'\n', &self.bytes[self.start..])
                    .nth(feeds - 1)
                    .map(|i| i + 1),
                Some(ends) => (0..feeds).try_fold(0, |at, _| {
                    ends.first_end(&self.bytes[self.start + at..])
                        .map(|end| at + end)
                }),
            };
            self.start =
                past.map_or(self.bytes.len(), |end| self.start + end);
        }
        self.start as u64
    }
}
