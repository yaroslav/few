//! A page's article alone: its main text as a reader view finds it, Mozilla
//! Readability's way (dom_smoothie), its navigation, sidebars, banners and
//! footers left out and its title above, lowered as any page is.

use std::path::Path;

use dom_smoothie::{Config, Readability};
use few_format::{OpenError, PROBE_LEN, Probe};

use crate::Charset;
use crate::decode::decode_pieces;
use crate::detect::Parser;
use crate::document::{HtmlDocument, MEMORY};
use crate::format::{HtmlFormat, HtmlSettings};

/// The largest page an article is looked for in: the finding parses the page
/// again into a DOM of its own and copies it for each of its attempts.
pub const MAX_ARTICLE_BYTES: u64 = 16 << 20;

/// The most elements a page an article is looked for in may have: the finding
/// holds about two kilobytes for each (its DOM, and the copies its attempts
/// make), so a gigabyte at most, however densely a page is marked up.
const MAX_ARTICLE_ELEMENTS: usize = 500_000;

/// Why a page gets no article view: too large.
const TOO_LARGE: &str = "too large for the article view";

/// Why a page gets no article view: the finding walks a page by recursion, in
/// time growing with how deep it nests, which a page nesting deeper than
/// few's own tree holds it would make far too much.
const TOO_DEEP: &str = "nested too deeply for the article view";

/// The article in page `bytes` read from `path`, as a document: `Ok(None)`
/// when the page doesn't read as an article (a reader view wouldn't offer
/// one), the article's links leading where they lead from the page.
///
/// # Errors
///
/// [`OpenError::TooLarge`] for a page over [`MAX_ARTICLE_BYTES`] or with more
/// elements than the finding may hold (`too large for the article view`), or
/// nesting deeper than [`MAX_DEPTH`](crate::MAX_DEPTH) (`nested too deeply
/// for the article view`); [`OpenError::Unreadable`] for one the finding
/// gives up on (`the file is damaged`).
pub fn article_of(
    bytes: &[u8],
    path: Option<&Path>,
    settings: &HtmlSettings,
) -> Result<Option<HtmlDocument>, OpenError> {
    if bytes.len() as u64 > MAX_ARTICLE_BYTES {
        return Err(OpenError::TooLarge(TOO_LARGE.to_owned()));
    }
    // XHTML, by its name or how it starts, means what XML means by it.
    let head = &bytes[..bytes.len().min(PROBE_LEN)];
    let xhtml = HtmlFormat::parser(&Probe { path, head }) == Parser::Xhtml;
    let found = few_doc::catch_panic(|| article_html(bytes, xhtml))
        .map_err(|_| OpenError::Unreadable("the file is damaged".to_owned()))?
        .map_err(|why| OpenError::TooLarge(why.to_owned()))?;
    // The article's markup is HTML whatever the page's name says.
    found
        .map(|page| {
            HtmlDocument::lower_as(
                page.as_bytes(),
                path,
                Parser::Html,
                settings,
                MEMORY,
            )
        })
        .transpose()
        .map_err(|_| OpenError::TooLarge(TOO_LARGE.to_owned()))
}

/// The article of page `bytes` as a page of its own, its title a heading over
/// its byline and its content; `None` when the page doesn't read as an
/// article; `Err` for one with too many elements to look for one in, or
/// nesting too deep, and why. An `xhtml` page is read as XML means it.
fn article_html(
    bytes: &[u8],
    xhtml: bool,
) -> Result<Option<String>, &'static str> {
    let (encoding, _) = Charset::find(bytes);
    let mut text = String::new();
    decode_pieces(bytes, encoding, |piece| text.push_str(piece));
    if xhtml {
        text = closed_as_html(&text);
    }
    // Planned before any of it is held: an element a start tag.
    let elements = memchr::memchr_iter(b'<', text.as_bytes())
        .filter(|&at| {
            text.as_bytes()
                .get(at + 1)
                .is_some_and(u8::is_ascii_alphabetic)
        })
        .count();
    if elements > MAX_ARTICLE_ELEMENTS {
        return Err(TOO_LARGE);
    }
    if nests_too_deep(&text) {
        return Err(TOO_DEEP);
    }
    let Ok(mut readability) =
        Readability::new(text, None, Some(Config::default()))
    else {
        return Ok(None);
    };
    // As a reader view decides to offer itself; asked first, as the finding
    // changes the page.
    if !readability.is_probably_readable() {
        return Ok(None);
    }
    let Ok(article) = readability.parse() else {
        return Ok(None);
    };
    if article.length == 0 {
        return Ok(None);
    }
    let title = escaped(article.title.trim());
    let mut head = String::new();
    if !title.is_empty() {
        head.push_str(&format!("<h1>{title}</h1>"));
    }
    // Who wrote it, under the title, as a reader view shows it.
    if let Some(byline) = article
        .byline
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty())
    {
        head.push_str(&format!("<p><em>{}</em></p>", escaped(byline)));
    }
    // All of it the main content, the title included: an `<article>` the
    // content keeps would otherwise be where it opens.
    Ok(Some(format!(
        "<!doctype html><html><head><meta \
         charset=\"utf-8\"><title>{title}</title></head>\
         <body><main>{head}{}</main></body></html>",
        &*article.content
    )))
}

/// Whether `text`, the page as the finding parses it (an XHTML page's
/// rewritten), nests as deep as few's own tree holds a page when HTML's
/// parser reads it, as the finding's does: deeper, few flattens what lies
/// past that, which the finding would walk all of.
fn nests_too_deep(text: &str) -> bool {
    let tree = crate::parse_html(text.as_bytes(), encoding_rs::UTF_8);
    let mut stack = vec![(tree.document(), 0u16)];
    while let Some((node, depth)) = stack.pop() {
        if depth >= crate::MAX_DEPTH {
            return true;
        }
        stack.extend(tree.children(node).map(|child| (child, depth + 1)));
    }
    false
}

/// The elements HTML never closes.
const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link",
    "meta", "source", "track", "wbr",
];

/// The elements HTML's parser reads as text up to their end tag, whatever
/// markup the text holds.
const RAW_TEXT: &[&str] = &["script", "style", "textarea", "title"];

/// XHTML `text` as HTML's parser must read it to mean what XML means: an
/// element closed in its own start tag (`<title/>`, `<script src="a.js"/>`)
/// given its end tag, as HTML's parser would otherwise take it to hold all
/// that follows, and a CDATA section's text as text. Comments, declarations,
/// end tags and the text of elements HTML reads as text (`script`, `style`)
/// stay as they are; one pass, in time linear in the text.
fn closed_as_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(lt) = rest.find('<') {
        out.push_str(&rest[..lt]);
        rest = &rest[lt..];
        // A CDATA section: its text, which HTML's parser would take for a
        // comment.
        if let Some(section) = rest.strip_prefix("<![CDATA[") {
            let (inside, after) =
                section.split_once("]]>").unwrap_or((section, ""));
            out.push_str(&escaped(inside));
            rest = after;
            continue;
        }
        let until = |pattern: &str, rest: &str| {
            rest.find(pattern)
                .map_or(rest.len(), |at| at + pattern.len())
        };
        let other = if rest.starts_with("<!--") {
            Some(until("-->", rest))
        } else if rest.starts_with("<!")
            || rest.starts_with("<?")
            || rest.starts_with("</")
        {
            Some(until(">", rest))
        } else {
            None
        };
        if let Some(end) = other {
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            continue;
        }
        let name_len = rest[1..]
            .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
            .unwrap_or(rest.len() - 1);
        let name = &rest[1..=name_len];
        let end = tag_end(rest.as_bytes(), 1 + name_len);
        let Some(end) = end.filter(|_| !name.is_empty()) else {
            out.push('<');
            rest = &rest[1..];
            continue;
        };
        let tag = &rest[..end];
        let void = VOID.iter().any(|v| v.eq_ignore_ascii_case(name));
        let start = tag.strip_suffix('/');
        match start {
            Some(start) if !void => {
                out.push_str(start);
                out.push_str("></");
                out.push_str(name);
                out.push('>');
            }
            _ => out.push_str(&rest[..=end]),
        }
        rest = &rest[end + 1..];
        // Text HTML's parser reads as text: as it is, up to its end tag.
        if start.is_none()
            && RAW_TEXT.iter().any(|r| r.eq_ignore_ascii_case(name))
        {
            let held = raw_text_len(rest, name);
            out.push_str(&rest[..held]);
            rest = &rest[held..];
        }
    }
    out.push_str(rest);
    out
}

/// Where the tag starting `text` ends: the first `>` from byte `from` on
/// outside a quoted value.
fn tag_end(text: &[u8], from: usize) -> Option<usize> {
    let mut quote = None;
    for (at, &b) in text.iter().enumerate().skip(from) {
        match (quote, b) {
            (Some(q), b) if b == q => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(b),
            (None, b'>') => return Some(at),
            (None, _) => {}
        }
    }
    None
}

/// How long the text an element called `name` holds at the start of `text`
/// is, when HTML's parser reads it as text: up to its end tag (`</NAME` in
/// any case, then white space, `/` or `>`), else all of it.
fn raw_text_len(text: &str, name: &str) -> usize {
    let bytes = text.as_bytes();
    let ends = memchr::memmem::find_iter(bytes, b"</").find(|&at| {
        let after = &bytes[at + 2..];
        after.len() >= name.len()
            && after[..name.len()].eq_ignore_ascii_case(name.as_bytes())
            && after.get(name.len()).is_none_or(|&b| {
                b.is_ascii_whitespace() || b == b'/' || b == b'>'
            })
    });
    ends.unwrap_or(bytes.len())
}

/// `text` safe as an element's text.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
    out
}
