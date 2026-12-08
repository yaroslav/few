//! Highlighting line by line: the parser reads each line from the state the
//! lines before it left, and the syntax theme colours what it found.

use std::borrow::Cow;

use few_doc::{StyledLine, Styler};
use few_fmt_text::PlainStyler;
use ratatui_core::style::Style;
use syntect::highlighting::{
    self as hl, HighlightState, Highlighter, RangedHighlightIterator,
};
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};

use crate::{Language, SyntaxAssets, SyntaxTheme, style_of};

/// The longest line, in bytes, that is highlighted: it bounds what one line
/// can cost. For some syntaxes parsing a line takes time growing with the
/// square of its length (a YAML line of quoted JSON this long takes about a
/// tenth of a second; four times as long, about two seconds). Longer lines
/// (minified code, data on a single line) are plain text, and the state skips
/// them.
pub const MAX_HIGHLIGHT_LINE: usize = 4 * 1024;

/// Highlights a language in a syntax theme's colours, carrying what spans
/// lines (block comments, strings, embedded languages) from one line to the
/// next in a [`SyntaxState`].
///
/// The display text is always what [`PlainStyler`] shows. A line is
/// highlighted when that is the line itself: valid UTF-8 without control
/// characters other than tabs, and at most [`MAX_HIGHLIGHT_LINE`] bytes. A CR
/// at the end doesn't count; it shows after the highlighted text as plain
/// text shows it. Any other line is styled as plain text, and the state still
/// moves over it, unless it is longer than the limit.
pub struct SyntaxStyler {
    syntaxes: &'static SyntaxSet,
    syntax: &'static SyntaxReference,
    highlighter: Highlighter<'static>,
}

/// Where highlighting stands after some lines: the parser's open contexts and
/// the scopes and styles in effect.
#[derive(Clone, Debug)]
pub struct SyntaxState {
    parse: Parse,
    highlight: HighlightState,
}

/// The parser's state, which another thread may continue from.
#[derive(Clone, Debug)]
struct Parse(ParseState);

// SAFETY: audited against syntect 5.3.0, onig 6.5.3 and onig_sys 69.9.3, the
// versions Cargo.lock holds. Audit again on any upgrade of syntect, onig or
// onig_sys, including one `cargo update` makes on its own: the workspace pins
// syntect to `~5.3`, but nothing pins onig or onig_sys beyond the lock file.
//
// `ParseState` is not `Send` only because, with the Oniguruma engine, it
// keeps the capture groups of a match that a later pattern refers back to (a
// closing fence or a raw-string delimiter) as an `onig::Region`, whose
// position arrays and capture tree sit behind raw pointers. Checked:
// - All of the region's memory comes from `malloc`/`realloc` and goes back
//   with `free` (onig's `xmalloc`, `xrealloc`, `xfree`), which any thread may
//   call; the region owns it alone, and nothing else points into it.
// - The region functions (`onig_region_resize`, `_clear`, `_copy`, `_free`
//   and the capture-tree helpers they call) touch no globals and no
//   thread-locals.
// So moving the state to another thread, where it is used and freed, is as
// safe as moving a `Vec`. It is not `Sync`: a state is moved or cloned, never
// shared between threads.
unsafe impl Send for Parse {}

/// How a line is styled.
enum Line<'a> {
    /// Shown as it is, so highlighted; `cr` is a CR after `text`.
    Code { text: &'a str, cr: bool },
    /// Has something the plain styler marks: plain text, but the parser still
    /// reads it.
    Marked,
    /// Longer than [`MAX_HIGHLIGHT_LINE`]: plain text, and the state skips
    /// it.
    TooLong,
}

impl Line<'_> {
    fn of(line: &[u8]) -> Line<'_> {
        if line.len() > MAX_HIGHLIGHT_LINE {
            return Line::TooLong;
        }
        let (body, cr) = match line.strip_suffix(b"\r") {
            Some(body) => (body, true),
            None => (line, false),
        };
        match std::str::from_utf8(body) {
            // Control characters are C0 (but tab), DEL and C1: what the plain
            // styler marks.
            Ok(text)
                if text.chars().all(|c| c == '\t' || !c.is_control()) =>
            {
                Line::Code { text, cr }
            }
            _ => Line::Marked,
        }
    }
}

/// What the parser reads of a marked line: its text with invalid bytes
/// replaced, without a CR at the end.
fn readable(line: &[u8]) -> Cow<'_, str> {
    String::from_utf8_lossy(line.strip_suffix(b"\r").unwrap_or(line))
}

impl SyntaxStyler {
    /// A styler for `language`, which must be one of `assets`' languages, in
    /// `theme`'s colours.
    #[must_use]
    pub fn new(
        assets: &'static SyntaxAssets,
        language: Language<'static>,
        theme: SyntaxTheme<'static>,
    ) -> SyntaxStyler {
        // The parser finds a syntax's contexts by index into the set it came
        // from.
        debug_assert!(
            assets
                .syntaxes
                .syntaxes()
                .iter()
                .any(|syntax| std::ptr::eq(syntax, language.syntax())),
            "{language:?} is not one of these assets' languages"
        );
        SyntaxStyler {
            syntaxes: &assets.syntaxes,
            syntax: language.syntax(),
            highlighter: Highlighter::new(theme.theme()),
        }
    }

    /// Highlights `text`, a line's display text without its end, from `st`:
    /// hands each piece of `text`, in order and all of it, to `piece` in the
    /// terminal style its syntax-theme style gives ([`style_of`]), moves `st`
    /// past the line and returns true. A line it doesn't highlight hands
    /// nothing over and returns false: one longer than [`MAX_HIGHLIGHT_LINE`]
    /// (`st` skips it), or one the parser rejects (`st` starts over from the
    /// beginning of the language).
    ///
    /// It lets another styler highlight the text it makes of a line, such as
    /// a manual page's line without its overstrikes and escape sequences,
    /// within the bounds this one keeps.
    pub fn highlight(
        &self,
        text: &str,
        st: &mut SyntaxState,
        mut piece: impl FnMut(&str, Style),
    ) -> bool {
        text.len() <= MAX_HIGHLIGHT_LINE
            && self
                .parse(text, st, |text, style| piece(text, style_of(style)))
    }

    /// Parses `text`, a line without its end, from `st`, moves `st` past it
    /// and hands each piece of `text` to `piece` with its syntax-theme style.
    /// If the parser rejects the line, nothing is handed over, `st` starts
    /// over from the beginning of the language and the result is false.
    fn parse(
        &self,
        text: &str,
        st: &mut SyntaxState,
        mut piece: impl FnMut(&str, hl::Style),
    ) -> bool {
        // The syntaxes expect every line to end with its `\n`.
        let mut line = String::with_capacity(text.len() + 1);
        line.push_str(text);
        line.push('\n');
        let Ok(ops) = st.parse.0.parse_line(&line, self.syntaxes) else {
            *st = self.initial();
            return false;
        };
        let pieces = RangedHighlightIterator::new(
            &mut st.highlight,
            &ops,
            &line,
            &self.highlighter,
        );
        let mut end = 0;
        for (style, _, range) in pieces {
            let to = range.end.min(text.len());
            if range.start < to {
                piece(&text[range.start..to], style);
            }
            end = range.end;
        }
        // Defensive: the pieces stop early if applying the parser's scope
        // changes fails, which happens only when the parse and highlight
        // states disagree (a scope restored that was never cleared). No
        // bundled syntax is known to get there. The rest of the line then
        // keeps the syntax theme's default, so the display text stays whole.
        if end < text.len() {
            piece(&text[end..], self.highlighter.get_default());
        }
        true
    }
}

impl Styler for SyntaxStyler {
    type State = SyntaxState;

    /// A jump replays at most this much from the checkpoint before it, and so
    /// does the first step up from where it landed (in files up to 4 MiB;
    /// past that, thinning doubles it): on Markdown made of long paragraphs
    /// (the slowest common case, some 25 KB/s) that step takes up to about
    /// 130 ms, against 260 ms at 4 KiB. The stride costs no memory where it
    /// counts: past 4096 checkpoints every other one goes, so a 10 MB file
    /// keeps the same checkpoints at any stride up to 4 KiB, about 2.3 MB of
    /// Markdown states or 2.5 MB of Rust ones, and no file keeps more than
    /// 4096 (a state takes up to about 1.6 KB in Markdown, 2.6 KB in Rust).
    const CHECKPOINT_STRIDE: Option<u64> = Some(1024);

    fn initial(&self) -> SyntaxState {
        SyntaxState {
            parse: Parse(ParseState::new(self.syntax)),
            highlight: HighlightState::new(
                &self.highlighter,
                ScopeStack::new(),
            ),
        }
    }

    fn advance(&self, line: &[u8], st: &mut SyntaxState) {
        match Line::of(line) {
            Line::Code { text, .. } => {
                self.highlight(text, st, |_, _| {});
            }
            Line::Marked => {
                self.parse(&readable(line), st, |_, _| {});
            }
            Line::TooLong => {}
        }
    }

    fn style(&self, line: &[u8], st: &mut SyntaxState, out: &mut StyledLine) {
        match Line::of(line) {
            Line::Code { text, cr } => {
                if !self
                    .highlight(text, st, |text, style| out.push(text, style))
                {
                    PlainStyler.style(line, &mut (), out);
                } else if cr {
                    PlainStyler.style(b"\r", &mut (), out);
                }
            }
            Line::Marked => {
                PlainStyler.style(line, &mut (), out);
                self.parse(&readable(line), st, |_, _| {});
            }
            Line::TooLong => PlainStyler.style(line, &mut (), out),
        }
    }

    fn plain_text(&self, line: &[u8], out: &mut String) {
        PlainStyler.plain_text(line, out);
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, LazyLock};
    use std::thread;
    use std::time::Duration;

    use few_doc::{Document, Refresh};
    use few_stream::{ByteStore, MemStore, StreamDocument};
    use proptest::prelude::*;
    use ratatui_core::style::Color;
    use syntect::parsing::{SyntaxDefinition, SyntaxSetBuilder};

    use super::*;

    static ASSETS: LazyLock<SyntaxAssets> = LazyLock::new(SyntaxAssets::load);

    /// The `ansi` syntax theme's colours for comments and strings, keywords
    /// and numbers.
    const COMMENT: Option<Color> = Some(Color::Green);
    const STRING: Option<Color> = Some(Color::Green);
    const KEYWORD: Option<Color> = Some(Color::Magenta);
    const NUMBER: Option<Color> = Some(Color::Yellow);
    const DEFAULT: Option<Color> = Some(Color::Reset);

    fn styler(assets: &'static SyntaxAssets, language: &str) -> SyntaxStyler {
        let language = assets.language(language).unwrap();
        SyntaxStyler::new(
            assets,
            language,
            assets.syntax_theme("ansi").unwrap(),
        )
    }

    fn rust() -> SyntaxStyler {
        styler(&ASSETS, "Rust")
    }

    /// `lines` styled in order, each from the state the lines before it
    /// leave.
    fn style_all(styler: &SyntaxStyler, lines: &[&[u8]]) -> Vec<StyledLine> {
        let mut st = styler.initial();
        lines
            .iter()
            .map(|line| {
                let mut out = StyledLine::default();
                styler.style(line, &mut st, &mut out);
                out
            })
            .collect()
    }

    fn plain(line: &[u8]) -> StyledLine {
        let mut out = StyledLine::default();
        PlainStyler.style(line, &mut (), &mut out);
        out
    }

    /// The foreground where `token` first appears in `line`.
    fn fg(line: &StyledLine, token: &str) -> Option<Color> {
        let text = line.text();
        let at = text
            .find(token)
            .unwrap_or_else(|| panic!("no {token:?} in {text:?}"));
        line.style_at(at as u32).0.fg
    }

    #[test]
    fn markdown_fences_highlight_the_embedded_language_until_they_close() {
        let markdown = styler(&ASSETS, "Markdown");
        let lines = style_all(
            &markdown,
            &[
                b"# Notes",
                b"````rust",
                b"fn main() {} // three backticks don't close four:",
                b"```",
                b"fn still_rust() {}",
                b"````",
                b"fn now_text() {}",
            ],
        );
        assert_eq!(fg(&lines[2], "fn"), KEYWORD);
        assert_eq!(fg(&lines[2], "//"), COMMENT);
        assert_eq!(fg(&lines[4], "fn"), KEYWORD);
        assert_eq!(fg(&lines[6], "fn"), DEFAULT);
    }

    /// A Rust file with block comments, nested comments, raw strings and
    /// strings that run over several lines.
    const SAMPLE: &str = r####"/// Doc comment with `code` and a [link].
#[derive(Debug, Clone)]
pub struct Reader<'a, T: Read + ?Sized> {
    inner: &'a mut T, // the source
    /* a block comment
       /* nested */
       still inside */
    count: u64,
}

impl<'a, T: Read + ?Sized> Reader<'a, T> {
    pub fn text(&self) -> &'static str {
        r##"a raw string
with "quotes" and "# inside
"##
    }

    fn lines(&mut self) -> impl Iterator<Item = String> + '_ {
        let s = "a string \
                 continued";
        let c = b'\n';
        std::iter::from_fn(move || Some(format!("{s}{c}{}", 0x2A_u8)))
    }
}
"####;

    #[test]
    fn advance_equals_style_for_state() {
        let styler = rust();
        let source: Vec<&[u8]> = SAMPLE
            .lines()
            .cycle()
            .take(200)
            .map(str::as_bytes)
            .collect();
        let styled = style_all(&styler, &source);
        // Another thread advances over the file and hands back the state
        // before each line, as a background highlighter does.
        let states: Vec<SyntaxState> = thread::scope(|scope| {
            let walker = scope.spawn(|| {
                let mut st = styler.initial();
                let mut before = Vec::new();
                for line in &source {
                    before.push(st.clone());
                    styler.advance(line, &mut st);
                }
                before
            });
            walker.join().unwrap()
        });
        for (row, (line, mut st)) in source.iter().zip(states).enumerate() {
            let mut out = StyledLine::default();
            styler.style(line, &mut st, &mut out);
            assert_eq!(out, styled[row], "line {}", row + 1);
        }
    }

    /// `middle` styled after a line that opens a block comment, and the
    /// colours of `x` and `42` on the line after it, `x" 42`, which show the
    /// state `middle` left.
    fn between_comment_and_string(
        middle: &[u8],
    ) -> (StyledLine, (Option<Color>, Option<Color>)) {
        let lines = style_all(&rust(), &[b"/*", middle, b"x\" 42"]);
        let [_, middle, after] = <[StyledLine; 3]>::try_from(lines).unwrap();
        let seen = (fg(&after, "x"), fg(&after, "42"));
        (middle, seen)
    }

    /// `middle` ended with `*/ "`, closing the comment and opening a string:
    /// `x` is the end of the string and `42` a number after it.
    const ADVANCED: (Option<Color>, Option<Color>) = (STRING, NUMBER);
    /// The state skipped `middle`: both are still in the comment.
    const UNCHANGED: (Option<Color>, Option<Color>) = (COMMENT, COMMENT);

    #[test]
    fn long_lines_are_plain_and_keep_the_state() {
        let line =
            |len: usize| [vec![b'x'; len - 4], b"*/ \"".to_vec()].concat();
        // At the limit a line is highlighted (the comment goes on until its
        // `*/`).
        let (middle, after) =
            between_comment_and_string(&line(MAX_HIGHLIGHT_LINE));
        assert_eq!(fg(&middle, "xxx"), COMMENT);
        assert_eq!(after, ADVANCED);
        // Past it, even a minified file's single huge line is plain text that
        // the state skips.
        let long = line(MAX_HIGHLIGHT_LINE + 1);
        let (middle, after) = between_comment_and_string(&long);
        assert_eq!(middle, plain(&long));
        assert_eq!(after, UNCHANGED);
    }

    #[test]
    fn a_line_the_parser_rejects_is_plain_and_highlighting_starts_over() {
        // Inside a string, `@` asks for a syntax that doesn't exist.
        let yaml = r#"
name: Quoted
scope: source.quoted
contexts:
  main:
    - match: '"'
      push: string
  string:
    - meta_scope: string.quoted.double
    - match: '"'
      pop: true
    - match: '@'
      push: scope:source.missing
"#;
        let definition =
            SyntaxDefinition::load_from_str(yaml, true, None).unwrap();
        let mut builder = SyntaxSetBuilder::new();
        builder.add(definition);
        let assets =
            Box::leak(Box::new(SyntaxAssets::with_syntaxes(builder.build())));
        let quoted = styler(assets, "Quoted");
        let lines = style_all(&quoted, &[b"\"open @ here", b"\"x\" y"]);
        assert_eq!(lines[0], plain(b"\"open @ here"));
        // The next line starts from the beginning again: `"x"` is a whole
        // string.
        assert_eq!(fg(&lines[1], "x"), STRING);
        assert_eq!(fg(&lines[1], "y"), DEFAULT);
    }

    /// Bytes in memory, counting how many are read.
    struct Counted {
        bytes: MemStore,
        read: AtomicU64,
    }

    impl ByteStore for Counted {
        fn len(&self) -> u64 {
            self.bytes.len()
        }
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.bytes.read_at(offset, buf)?;
            self.read.fetch_add(n as u64, Ordering::SeqCst);
            Ok(n)
        }
        fn refresh(&self) -> io::Result<Refresh> {
            self.bytes.refresh()
        }
    }

    #[test]
    fn a_jump_into_a_highlighted_file_reads_a_few_kib() {
        // A quarter of a megabyte of Rust, its lines on both sides of every
        // multiple of 64 KiB.
        let source = SAMPLE.repeat(450);
        assert!(source.len() > 4 * 65536);
        let store = Arc::new(Counted {
            bytes: MemStore::new(source.into_bytes()),
            read: AtomicU64::new(0),
        });
        // A highlighter that keeps nothing: each jump styles its line from a
        // checkpoint.
        let doc = StreamDocument::new(store.clone(), rust())
            .with_highlighter_budget(0);
        let highlighter = doc.start_styling(Arc::new(|_| {})).unwrap();
        while !highlighter.is_finished() {
            thread::sleep(Duration::from_millis(1));
        }
        let ids: Vec<_> =
            std::iter::successors(doc.first(), |&id| doc.next(id)).collect();
        // Lines far enough apart that none was styled on the way to another.
        let mut most = 0;
        for &id in ids.iter().step_by(150) {
            store.read.store(0, Ordering::SeqCst);
            let _ = doc.block(id);
            most = most.max(store.read.load(Ordering::SeqCst));
        }
        // Finding and reading the line takes up to 4 KiB and the line;
        // replaying the lines between the checkpoint before it and it, up to
        // 1 KiB and a line more.
        assert!(most <= 6 * 1024, "{most} bytes read for one line");
    }

    /// Mostly a line of code fragments, which is highlighted; otherwise code
    /// mixed with any bytes and the bytes the plain styler shows as markers.
    /// Ends with a CR half the time.
    fn line() -> impl Strategy<Value = Vec<u8>> {
        let code = prop::sample::select(vec![
            "fn ", "let ", "x", "_1", "42", "0x1F", " ", "\t", "/*", "*/",
            "//", "\"", "r#\"", "\"#", "'", "{", "}", "(", ")", ";", "é",
            "日本", "\\", "#[", "]",
        ])
        .prop_map(|s| s.as_bytes().to_vec());
        let marked: Vec<&[u8]> = vec![
            b"\0",
            b"\r",
            b"\x1b",
            b"\x07",
            b"\x7f",
            "\u{85}".as_bytes(),
            b"\xff",
            b"\xe2\x82",
        ];
        let piece = prop_oneof![
            6 => code.clone(),
            1 => prop::sample::select(marked).prop_map(<[u8]>::to_vec),
            1 => any::<u8>().prop_map(|b| vec![b]),
        ];
        let pieces = prop_oneof![
            3 => prop::collection::vec(code, 0..80),
            1 => prop::collection::vec(piece, 0..80),
        ];
        (pieces, any::<bool>()).prop_map(|(pieces, cr)| {
            let mut line = pieces.concat();
            line.truncate(300);
            if cr {
                line.push(b'\r');
            }
            line
        })
    }

    proptest! {
        /// Search, layout and marks rely on the display text, so highlighting
        /// never changes it; a line with anything the plain styler marks
        /// (other than a CR at its end) is styled exactly as plain text.
        #[test]
        fn display_text_matches_the_plain_styler(
            lines in prop::collection::vec(line(), 1..8),
        ) {
            let styler = rust();
            let mut st = styler.initial();
            for line in &lines {
                let mut out = StyledLine::default();
                styler.style(line, &mut st, &mut out);
                let plain = plain(line);
                let mut text = String::new();
                styler.plain_text(line, &mut text);
                prop_assert_eq!(out.text(), plain.text());
                prop_assert_eq!(&text, plain.text());
                // So the bytes behind the text shown are found as plain
                // text's are.
                prop_assert_eq!(
                    few_doc::check_walk_display(&styler, line),
                    Ok(())
                );
                let body = line.strip_suffix(b"\r").unwrap_or(line);
                let mut shown = String::new();
                PlainStyler.plain_text(body, &mut shown);
                if shown.as_bytes() != body {
                    prop_assert_eq!(&out, &plain);
                }
            }
        }

    }

    #[test]
    fn a_line_with_control_bytes_falls_back_to_plain_but_advances() {
        // Whatever the plain styler shows as a marker: a control, invalid
        // UTF-8, a CR in the middle.
        let lines: [&[u8]; 2] = [b"\x1b[31m */ \"", b"a\rb */ \""];
        for line in lines {
            let (middle, after) = between_comment_and_string(line);
            assert_eq!(middle, plain(line), "{line:?}");
            assert_eq!(after, ADVANCED, "{line:?}");
        }
    }
}
