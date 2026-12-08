//! Front matter at the top of a markdown file: a framed table of its keys
//! across the top and their values under them, or its text in the code look
//! when it is no table.

mod common;

use std::time::Duration;

use common::{
    cpu_time, ids, looks, markdown, owned, rendered, rows, said, styles_of,
};

#[test]
fn front_matter_shows_as_a_framed_table() {
    let nbsp = "\u{a0}\u{a0}";
    let yaml = markdown(
        "---\n\
         title: Tea\n\
         tags:\n  - green\n  - black\n\
         author:\n  name: Ann\n  site: a.net\n\
         notes: |\n  Hot.\n  Cold.\n\
         deep:\n  one:\n    two: x\n\
         ---\n\
         \n\
         # Brewing\n",
    );
    assert_eq!(
        rows(&*yaml, 60),
        owned(&[
            "┌───────┬───────┬─────────────┬───────┬──────────┐",
            "│ title │ tags  │ author      │ notes │ deep     │",
            "╞═══════╪═══════╪═════════════╪═══════╪══════════╡",
            "│ Tea   │ green │ name: Ann   │ Hot.  │ one:     │",
            &format!(
                "│       │ black │ site: a.net │ Cold. │ {nbsp}two: x │"
            ),
            "└───────┴───────┴─────────────┴───────┴──────────┘",
            "",
            "# Brewing",
            "═════════",
        ])
    );
    let toml = markdown(
        "+++\n\
         title = \"Tea\"\n\
         date = 2024-01-02\n\
         [author]\n\
         name = \"Ann\"\n\
         [[cups]]\n\
         size = 2\n\
         [[cups]]\n\
         size = 3\n\
         +++\n\
         Brewed.\n",
    );
    assert_eq!(
        rows(&*toml, 60),
        owned(&[
            "┌───────┬────────────┬───────────┬───────────┐",
            "│ title │ date       │ author    │ cups      │",
            "╞═══════╪════════════╪═══════════╪═══════════╡",
            "│ Tea   │ 2024-01-02 │ name: Ann │ - size: 2 │",
            "│       │            │           │ - size: 3 │",
            "└───────┴────────────┴───────────┴───────────┘",
            "",
            "Brewed.",
        ])
    );
    for (doc, body) in [(&yaml, 17), (&toml, 11)] {
        let r = rendered(&**doc);
        assert_eq!(r.facts()[1], ("Title", "Tea".to_owned()));
        assert_eq!(doc.title().as_deref(), Some("Tea"));
        // Both rows of the table stand on the first key's line; the text
        // after it on its own.
        let lines: Vec<u64> = ids(&**doc)
            .into_iter()
            .filter(|&id| {
                matches!(doc.line_number(id), few_doc::LineNumber::Known(_))
            })
            .map(|id| r.source_line(id))
            .collect();
        assert_eq!(lines, [2, 2, body]);
    }
    // A first heading is no title.
    assert_eq!(markdown("# Brewing\n").title(), None);
    // Empty front matter, or YAML holding comments alone, shows nothing.
    for empty in [
        "---\n---\nBrewed.\n",
        "---\n# a draft\n---\nBrewed.\n",
        "+++\n+++\nBrewed.\n",
    ] {
        assert_eq!(
            rows(&*markdown(empty), 60),
            owned(&["Brewed."]),
            "{empty:?}"
        );
    }
}

#[test]
fn front_matter_that_is_no_table_shows_as_its_text() {
    let code = looks().code;
    let mut deep = String::from("---\nk:\n  ");
    deep.push_str(&"- ".repeat(100_000));
    deep.push_str("x\n---\n");
    let flow =
        format!("---\nk: {}{}\n---\n", "[".repeat(300), "]".repeat(300));
    // One key over a megabyte, in lines a page holds whole.
    let large = format!(
        "---\nk: |\n{}---\n",
        format!("  {}\n", "a".repeat(1000)).repeat(1049)
    );
    // A long scalar named again and again: its copies pass a megabyte.
    let aliased = format!(
        "---\nk: &a {}\nl: [{}]\n---\n",
        "x".repeat(300 << 10),
        ["*a"; 9990].join(", ")
    );
    let as_text: [(&str, &str); 6] = [
        ("broken YAML", "---\ntitle: [a\n---\nAfter.\n"),
        ("broken TOML", "+++\ntitle = \n+++\nAfter.\n"),
        ("a list", "---\n- a\n- b\n---\nAfter.\n"),
        ("nested past the parser's bound", &flow),
        ("over a megabyte", &large),
        ("aliases past a megabyte", &aliased),
    ];
    // Each within two seconds of work: the thread's CPU time, which a busy
    // machine doesn't stretch as it does the time on the clock.
    for (what, text) in as_text {
        let started = cpu_time();
        let doc = markdown(text);
        assert!(cpu_time() - started < Duration::from_secs(2), "{what}");
        let lines: Vec<&str> = text.lines().collect();
        let delimiters =
            lines.iter().skip(1).position(|l| *l == lines[0]).unwrap() + 2;
        // (a line longer than a block holds shows in pieces)
        let shown = said(&*doc).concat();
        assert!(shown.starts_with(&lines[..delimiters].concat()), "{what}");
        assert!(
            styles_of(&*doc, lines[0]).iter().all(|&s| s == code),
            "{what}"
        );
    }
    // Aliases show what their anchor names, never expanded: a scalar, else
    // `…`.
    let mut laughs = String::from("---\na: &a lol\n");
    let names: Vec<char> = ('a'..='l').collect();
    for pair in names.windows(2) {
        let item = format!("*{}", pair[0]);
        laughs.push_str(&format!(
            "{}: &{} [{}]\n",
            pair[1],
            pair[1],
            vec![item; 10].join(", ")
        ));
    }
    laughs.push_str("---\n");
    // (were they expanded, a hundred billion copies: never done in two
    // seconds of work)
    let started = cpu_time();
    let doc = markdown(&laughs);
    let took = cpu_time() - started;
    assert!(took < Duration::from_secs(2), "{took:?} of work");
    let mut values = vec!["lol".to_owned(), ["lol"; 10].join("\n")];
    values.extend((2..names.len()).map(|_| ["…"; 10].join("\n")));
    let keys: Vec<String> = names.iter().map(char::to_string).collect();
    assert_eq!(said(&*doc), [keys.join(" | "), values.join(" | ")]);
    // Nesting shows eight levels, then `…`.
    let doc = markdown(&deep);
    assert_eq!(said(&*doc), ["k", "- - - - - - - - …"]);
    // A `---` block further down is a rule and a heading, as GitHub shows it.
    assert_eq!(
        rows(&*markdown("Intro\n\n---\ntitle: x\n---\n"), 40),
        owned(&[
            "Intro",
            "",
            "────────────────────────────────────────",
            "",
            "## title: x",
            "───────────"
        ]),
    );
}
