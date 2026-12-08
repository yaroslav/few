//! Links found in a line's text: web addresses, `file:` URLs and references
//! to local files with the line and column after them.

use std::collections::HashSet;
use std::ops::Range;
use std::time::{Duration, Instant};

use few_doc::{FoundLink, FoundTarget, find_links};
use proptest::prelude::*;
use unicode_segmentation::UnicodeSegmentation;

/// What a link points at, named by pieces of the text.
#[derive(Clone, Copy, Debug)]
enum Want<'a> {
    /// An address as written.
    Web,
    /// A `www.` host without a scheme.
    Www,
    /// A `file:` URL: its host and its path as written.
    FileUrl(&'a str, &'a str),
    /// A file: its path as written, its line and its column.
    File(&'a str, Option<u64>, Option<u32>),
}

use Want::{File, FileUrl, Web, Www};

/// The bytes of the first `piece` in `text` at or after byte `from`.
fn range_of(text: &str, piece: &str, from: usize) -> Range<u32> {
    let start = from
        + text[from..]
            .find(piece)
            .unwrap_or_else(|| panic!("{piece:?} is not in {text:?}"));
    start as u32..(start + piece.len()) as u32
}

/// The link drawn over the first `piece` of `text`, pointing at `want`.
fn link(text: &str, piece: &str, want: Want) -> FoundLink {
    let at = range_of(text, piece, 0);
    let target = match want {
        Web => FoundTarget::Web { www: false },
        Www => FoundTarget::Web { www: true },
        FileUrl(host, path) => {
            // The host starts right after the scheme's `//`, even when empty.
            let start =
                at.start as usize + piece.find("//").expect("a file URL") + 2;
            let host = start as u32..(start + host.len()) as u32;
            let path = range_of(text, path, host.end as usize);
            FoundTarget::FileUrl { host, path }
        }
        File(path, line, column) => FoundTarget::File {
            path: range_of(text, path, at.start as usize),
            line,
            column,
        },
    };
    FoundLink { at, target }
}

/// Each text finds exactly its links. One buffer serves every text, so
/// links of an earlier text never stay behind.
fn assert_links(rows: &[(&str, &[(&str, Want)])]) {
    let mut out = Vec::new();
    for &(text, wants) in rows {
        let want: Vec<FoundLink> = wants
            .iter()
            .map(|&(piece, w)| link(text, piece, w))
            .collect();
        find_links(text, &mut out);
        assert_eq!(out, want, "{text:?}");
    }
}

/// A reference to the file `name`, drawn over the name alone.
fn named(name: &str) -> (&str, Want<'_>) {
    (name, File(name, None, None))
}

fn found(text: &str) -> Vec<FoundLink> {
    let mut out = Vec::new();
    find_links(text, &mut out);
    out
}

#[test]
fn web_addresses_are_found_whole_where_they_may_start_and_nothing_else() {
    assert_links(&[
        (
            "see https://example.com/a?b=1#c.",
            &[("https://example.com/a?b=1#c", Web)],
        ),
        (
            "(https://en.wikipedia.org/wiki/Rust_(programming_language))",
            &[(
                "https://en.wikipedia.org/wiki/Rust_(programming_language)",
                Web,
            )],
        ),
        ("<https://example.org/>,", &[("https://example.org/", Web)]),
        ("http://example.com/x!?", &[("http://example.com/x", Web)]),
        (
            "[docs](https://docs.rs/few)",
            &[("https://docs.rs/few", Web)],
        ),
        (
            "ftp://ftp.example.org/pub/",
            &[("ftp://ftp.example.org/pub/", Web)],
        ),
        ("HTTPS://EXAMPLE.COM", &[("HTTPS://EXAMPLE.COM", Web)]),
        (
            "mailto:someone@example.com.",
            &[("mailto:someone@example.com", Web)],
        ),
        ("www.example.com/path,", &[("www.example.com/path", Www)]),
        (
            "https://ru.wikipedia.org/wiki/Москва.",
            &[("https://ru.wikipedia.org/wiki/Москва", Web)],
        ),
        (
            "git+https://github.com/x/y.git",
            &[("https://github.com/x/y.git", Web)],
        ),
        (
            "https://example.com/a^[[31m",
            &[("https://example.com/a", Web)],
        ),
        (
            "file:///etc/hosts",
            &[("file:///etc/hosts", FileUrl("", "/etc/hosts"))],
        ),
        (
            "file://server/share/a.txt",
            &[(
                "file://server/share/a.txt",
                FileUrl("server", "/share/a.txt"),
            )],
        ),
        (
            "https://a.example/x https://b.example/y",
            &[("https://a.example/x", Web), ("https://b.example/y", Web)],
        ),
    ]);

    {
        assert_links(&[
            // Any character but a letter or digit may come before a scheme.
            ("_https://example.com", &[("https://example.com", Web)]),
            ("éhttps://example.com", &[]),
            // A host without a scheme starts after anything but a letter, a
            // digit or one of `. _ - @ /`, in any case.
            ("(www.example.com)", &[("www.example.com", Www)]),
            // After those it is no address, only a name.
            ("foo.www.example.com", &[named("foo.www.example.com")]),
            ("user@www.example.com", &[named("user@www.example.com")]),
            // A host needs a letter or digit after its dot; what follows can
            // still hold an address.
            ("www.-x", &[]),
            ("www.(https://example.com)", &[("https://example.com", Web)]),
        ]);
    }

    {
        assert_links(&[
            (
                "https://example.com/a.).",
                &[("https://example.com/a", Web)],
            ),
            ("[https://example.com/a]", &[("https://example.com/a", Web)]),
            (
                "https://example.com/[a]",
                &[("https://example.com/[a]", Web)],
            ),
        ]);
    }

    {
        assert_links(&[
            ("**https://example.com**", &[("https://example.com", Web)]),
            ("_https://example.com_", &[("https://example.com", Web)]),
            ("*https://x.example/*a*", &[("https://x.example/*a", Web)]),
            // An underscore or tilde ends an address unless one opened it.
            (
                "https://en.wikipedia.org/wiki/Foo_",
                &[("https://en.wikipedia.org/wiki/Foo_", Web)],
            ),
            (
                "~https://example.com/a_~",
                &[("https://example.com/a_", Web)],
            ),
        ]);
    }

    {
        assert_links(&[
            ("https://[::1]:8080/", &[("https://[::1]:8080/", Web)]),
            ("ftp://мир.example/", &[("ftp://мир.example/", Web)]),
            // What follows a refused address up to the next space is part of
            // it, never a file.
            ("https://%s/x see a.rs", &[named("a.rs")]),
        ]);
    }

    {
        // Escape, bell, CSI, delete, NUL, tab, a no-break space and an
        // ellipsis: none is ever part of an address handed to the terminal.
        for c in ['\u{1b}', '\u{9b}', '\u{0}', '\u{a0}', '…'] {
            let text = format!("https://example.com/a{c}b");
            assert_eq!(
                found(&text),
                vec![link(&text, "https://example.com/a", Web)],
                "{c:?}"
            );
        }
    }

    {
        for text in [
            "plain words",
            "3.14",
            "v1.2.3",
            "12:30:45",
            "192.168.0.1",
            "https://",
            "xhttps://example.com",
            "file://server",
            "https://).",
            "https://%s/x",
            "http://{host}/x",
            "mailto:@",
            "`https://${host}/api`",
            "https://-x.example",
            "http:///etc/passwd",
            "mailto:x@",
        ] {
            assert_eq!(found(text), vec![], "{text:?}");
        }
    }
}

#[test]
fn file_references_are_found_with_the_line_and_column_after_them() {
    assert_links(&[
        ("/usr/include/stdio.h", &[named("/usr/include/stdio.h")]),
        ("./run.sh", &[named("./run.sh")]),
        ("~/notes.txt", &[named("~/notes.txt")]),
        ("src/main.rs", &[named("src/main.rs")]),
        ("see README.md.", &[named("README.md")]),
        (
            "main.rs:42",
            &[("main.rs:42", File("main.rs", Some(42), None))],
        ),
        (
            "main.rs:42:7",
            &[("main.rs:42:7", File("main.rs", Some(42), Some(7)))],
        ),
        ("x.c:12: error", &[("x.c:12", File("x.c", Some(12), None))]),
        (".bashrc", &[named(".bashrc")]),
        ("and/or", &[named("and/or")]),
        ("заметки.txt", &[named("заметки.txt")]),
    ]);

    {
        assert_links(&[
            ("x.c", &[named("x.c")]),
            // An extension is 1 to 10 letters or digits, one of them an ASCII
            // letter.
            ("x.abcdefghij", &[named("x.abcdefghij")]),
            ("x.abcdefghijk", &[]),
            ("файл.тхт", &[]),
            // Every dot at the end is left out.
            ("see main.rs...", &[named("main.rs")]),
            // Slashes alone, or what follows a scheme's `//`, name no file.
            ("a / b", &[]),
            ("~/", &[]),
            ("// see the notes", &[]),
            // A name whose first part is three or more `w`s is a host, not a
            // file, unless a slash makes it a path.
            ("wwww.example.com", &[]),
            (
                "sites/www.example.com.conf",
                &[named("sites/www.example.com.conf")],
            ),
            ("old-www.tar.gz", &[named("old-www.tar.gz")]),
            ("ww.example.txt", &[named("ww.example.txt")]),
        ]);
    }

    {
        assert_links(&[
            // Right after `<`, a name starting with `/` closes a tag, and one
            // ending with it closes itself.
            ("</svg>", &[]),
            ("<br/>", &[]),
            ("</w:p></w:body>", &[]),
            // Whatever follows: a closing tag may go on with a namespace or a
            // space, or past the line's end.
            ("</tmp/x.log", &[]),
            // A tag's attributes still name files, and its addresses link.
            ("<img src=\"logo.png\"/>", &[named("logo.png")]),
            (
                "<a href=\"https://example.net/\">docs</a>",
                &[("https://example.net/", Web)],
            ),
            // A path in angle brackets, or one the shell reads from, is one.
            ("<src/main.rs>", &[named("src/main.rs")]),
            ("sort < /tmp/x.log", &[named("/tmp/x.log")]),
        ]);
    }

    {
        assert_links(&[
            (
                "a.rs:123456789",
                &[("a.rs:123456789", File("a.rs", Some(123_456_789), None))],
            ),
            ("a.rs:1234567890", &[("a.rs", File("a.rs", None, None))]),
            (
                "a.rs:42:1234567890",
                &[("a.rs:42", File("a.rs", Some(42), None))],
            ),
            (
                "a.rs:42:7:9",
                &[("a.rs:42:7", File("a.rs", Some(42), Some(7)))],
            ),
            // A line is a number of its own: letters after it make it none,
            // a sentence's full stop doesn't.
            ("a.rs:42abc", &[("a.rs", File("a.rs", None, None))]),
            (
                "see main.rs:42.",
                &[("main.rs:42", File("main.rs", Some(42), None))],
            ),
            // A name followed by `(` is a call, unless a line (and a column)
            // closes it before a colon, a space or the end.
            ("x.c()", &[]),
            ("x.c(12, 5)", &[]),
            ("x.c (12)", &[("x.c", File("x.c", None, None))]),
            ("sys.exit(1);", &[]),
            (
                "x.c(12): error",
                &[("x.c(12)", File("x.c", Some(12), None))],
            ),
            (
                "x.pas(12,5) Error: Identifier not found",
                &[("x.pas(12,5)", File("x.pas", Some(12), Some(5)))],
            ),
        ]);
    }

    {
        assert_links(&[
            (
                "  File \"x.py\", line 12, in main",
                &[("x.py", File("x.py", Some(12), None))],
            ),
            (
                "  File \"/srv/my app/x.py\", line 3",
                &[(
                    "/srv/my app/x.py",
                    File("/srv/my app/x.py", Some(3), None),
                )],
            ),
            (
                "    at main (/srv/app/x.js:12:5)",
                &[(
                    "/srv/app/x.js:12:5",
                    File("/srv/app/x.js", Some(12), Some(5)),
                )],
            ),
            (
                "\tat com.example.Foo.bar(Foo.java:42)",
                &[("Foo.java:42", File("Foo.java", Some(42), None))],
            ),
            (
                "\t/home/u/x.go:12 +0x1d",
                &[("/home/u/x.go:12", File("/home/u/x.go", Some(12), None))],
            ),
            (
                " --> src/main.rs:10:5",
                &[(
                    "src/main.rs:10:5",
                    File("src/main.rs", Some(10), Some(5)),
                )],
            ),
            ("x.c(12)", &[("x.c(12)", File("x.c", Some(12), None))]),
        ]);
    }

    {
        assert_links(&[
            // No name, a control character in it, or a line too long to be
            // one: what is left is read as any other text.
            ("  File \"\", line 3", &[]),
            (
                "  File \"a\tb.py\", line 3",
                &[("b.py", File("b.py", None, None))],
            ),
            (
                "  File \"x.py\", line 1234567890",
                &[("x.py", File("x.py", None, None))],
            ),
            // `File` must start a word.
            (
                "xFile \"x.py\", line 3",
                &[("x.py", File("x.py", None, None))],
            ),
            // An address inside is taken first.
            (
                "  File \"https://example.com/a.py\", line 3",
                &[("https://example.com/a.py", Web)],
            ),
        ]);
    }
}

#[test]
fn a_link_takes_whole_graphemes_or_is_dropped() {
    assert_links(&[
        (
            "https://hi.wikipedia.org/wiki/हिन्दी",
            &[("https://hi.wikipedia.org/wiki/हिन्दी", Web)],
        ),
        ("cafe\u{301}.txt", &[named("cafe\u{301}.txt")]),
        (
            "https://example.com/cafe\u{301}/menu",
            &[("https://example.com/cafe\u{301}/menu", Web)],
        ),
        // Nothing after a mark starts a name of its own.
        (
            "/srv/cafe\u{301}/notes.txt",
            &[named("/srv/cafe\u{301}/notes.txt")],
        ),
        // A mark in an extension makes it none.
        ("see a.rs\u{301} here", &[]),
    ]);
}

#[test]
fn at_most_256_links_none_longer_than_4_kib() {
    let file = |at: Range<u32>| FoundLink {
        target: FoundTarget::File {
            path: at.clone(),
            line: None,
            column: None,
        },
        at,
    };
    // The first 256 in the text, whatever their kind.
    let names = "a.rs ".repeat(300);
    let want: Vec<FoundLink> =
        (0..256u32).map(|n| file(5 * n..5 * n + 4)).collect();
    assert_eq!(found(&names), want);
    let mixed = "https://x.example/ a.rs ".repeat(200);
    let want: Vec<FoundLink> = (0..256u32)
        .map(|n| {
            let from = 24 * (n / 2);
            if n % 2 == 0 {
                FoundLink {
                    at: from..from + 18,
                    target: FoundTarget::Web { www: false },
                }
            } else {
                file(from + 19..from + 23)
            }
        })
        .collect();
    assert_eq!(found(&mixed), want);

    // 4096 bytes at most, a line after a name counted in.
    let address =
        |len: usize| format!("https://example.com/{}", "a".repeat(len - 20));
    let path = |len: usize| "a/".repeat(len / 2) + &"a".repeat(len % 2);
    let python =
        |len: usize| format!("File \"{}.py\", line 3", "a".repeat(len - 3));
    let with_line = |len: usize| format!("{}.rs:42", "a".repeat(len - 6));
    for (text, kept) in [
        (address(4096), Some(4096)),
        (address(4097), None),
        (path(4096), Some(4096)),
        (path(4097), None),
        (with_line(4096), Some(4096)),
        (with_line(4097), None),
    ] {
        let lengths: Vec<u32> =
            found(&text).iter().map(|l| l.at.end - l.at.start).collect();
        assert_eq!(lengths, Vec::from_iter(kept), "{} bytes", text.len());
    }
    for (len, kept) in [(4096, true), (4097, false)] {
        let text = python(len);
        let want = kept.then(|| FoundLink {
            at: 6..6 + len as u32,
            target: FoundTarget::File {
                path: 6..6 + len as u32,
                line: Some(3),
                column: None,
            },
        });
        assert_eq!(found(&text), Vec::from_iter(want), "a {len}-byte path");
    }
}

#[test]
fn hostile_megabyte_lines_are_scanned_in_linear_time() {
    const MIB: usize = 1 << 20;
    let mut out = Vec::new();
    let mut scan = |text: &str, shape: &str| {
        let started = Instant::now();
        find_links(text, &mut out);
        let took = started.elapsed();
        assert!(took < Duration::from_secs(5), "{shape:?} took {took:?}");
        out.clone()
    };
    // Names never kept, so the scan never stops at the most links a block
    // holds.
    for piece in [
        "a/",
        "a.",
        "http://",
        "www.",
        "(",
        "File \"",
        "x.c(",
        "a.r\u{301}:1 ",
        ":1",
    ] {
        let found = scan(&piece.repeat(MIB / piece.len()), piece);
        assert_eq!(found, vec![], "{piece:?}");
    }
    // An address whose end is a megabyte to trim.
    for tail in [")", "."] {
        let text = format!("https://x/{}", tail.repeat(MIB));
        let found = scan(&text, tail);
        assert_eq!(found, vec![link(&text, "https://x/", Web)], "{tail:?}");
    }
}

/// Pieces that make the scanner's every decision.
const PIECES: &[&str] = &[
    "https://",
    "www.",
    "a",
    "é",
    "\u{301}",
    "/",
    ".",
    ":",
    "12",
    "(",
    ")",
    "[",
    "]",
    " ",
    "\"",
    "File \"",
    "\", line ",
    "rs",
    "~/",
    "./",
    "界",
    ",",
    "?",
    "!",
    "'",
];

/// More schemes and address characters.
const ADDRESS_PIECES: &[&str] = &[
    "mailto:",
    "ftp://",
    "file://",
    "HTTP://",
    "x.example",
    "#",
    "=",
    "&",
    "%20",
    "@",
    "-",
    "_",
    "*",
    "~",
    "$",
    "%s",
    "\u{94d}",
];

/// Texts of up to 40 of `pieces`.
fn text_from(pieces: Vec<&'static str>) -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(pieces), 0..=40)
        .prop_map(|p| p.concat())
}

fn address_text() -> impl Strategy<Value = String> {
    text_from(PIECES.iter().chain(ADDRESS_PIECES).copied().collect())
}

proptest! {
    #[test]
    fn links_are_sorted_disjoint_and_on_grapheme_boundaries(
        text in text_from(PIECES.to_vec()),
    ) {
        let links = found(&text);
        let bounds: HashSet<usize> = text
            .grapheme_indices(true)
            .map(|(at, _)| at)
            .chain([text.len()])
            .collect();
        prop_assert!(links.len() <= 256);
        let mut free_from = 0;
        for link in &links {
            let (start, end) = (link.at.start, link.at.end);
            prop_assert!(free_from <= start && start < end, "{links:?}");
            prop_assert!(end as usize <= text.len());
            prop_assert!(
                bounds.contains(&(start as usize)),
                "{link:?} starts inside a grapheme"
            );
            prop_assert!(
                bounds.contains(&(end as usize)),
                "{link:?} ends inside a grapheme"
            );
            let inside = |r: &Range<u32>| {
                start <= r.start && r.start <= r.end && r.end <= end
            };
            match &link.target {
                FoundTarget::Web { .. } => {}
                FoundTarget::FileUrl { host, path } => {
                    prop_assert!(inside(host) && inside(path), "{link:?}");
                }
                FoundTarget::File { path, .. } => {
                    prop_assert!(inside(path), "{link:?}")
                }
            }
            free_from = end;
        }
    }

    #[test]
    fn tags_around_a_text_add_no_links_and_take_none_away(
        text in address_text(),
        before in prop_oneof![
            "</[a-z0-9._/-]{1,12}>",
            "<[a-z][a-z0-9-]{0,8}/>",
        ],
        after in prop_oneof![
            "</[a-z0-9._/-]{1,12}>",
            "<[a-z][a-z0-9-]{0,8}/>",
        ],
    ) {
        let shift = before.len() as u32;
        let moved = |r: &Range<u32>| r.start + shift..r.end + shift;
        let want: Vec<FoundLink> = found(&text)
            .into_iter()
            .map(|link| FoundLink {
                at: moved(&link.at),
                target: match link.target {
                    FoundTarget::Web { www } => FoundTarget::Web { www },
                    FoundTarget::FileUrl { host, path } => {
                        FoundTarget::FileUrl {
                            host: moved(&host),
                            path: moved(&path),
                        }
                    }
                    FoundTarget::File { path, line, column } => {
                        FoundTarget::File {
                            path: moved(&path),
                            line,
                            column,
                        }
                    }
                },
            })
            .collect();
        // A space after the text, as a compiler's `x.c(12)` needs one.
        prop_assert_eq!(found(&format!("{before}{text} {after}")), want);
    }

}
