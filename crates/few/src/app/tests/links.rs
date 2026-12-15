//! Web addresses, the links other programs put in their output and
//! references to files found by a worker: drawn as links and put in the
//! frame's links, which the terminal opens on its own click.

use std::collections::HashSet;
use std::num::NonZeroU64;
use std::path::PathBuf;

use super::stdin::plain_opts;
use super::*;
use crate::links::{CHECKS_PER_FRAME, EditorLinks, LinkCheck, REF_CACHE};

/// The link of cell `(x, y)`: its id and where it leads.
pub(super) fn link_at(
    f: &Frame,
    x: u16,
    y: u16,
) -> Option<(NonZeroU64, String)> {
    f.links.at(x, y).map(|link| (link.id, link.uri.to_owned()))
}

/// Where cell `(x, y)` leads, if anywhere.
pub(super) fn uri_at(f: &Frame, x: u16, y: u16) -> Option<String> {
    link_at(f, x, y).map(|(_, uri)| uri)
}

// ---- references to files ----

/// `a` on the machine `box`, whose home is `/h`.
pub(super) fn on_box(mut a: App) -> App {
    a.set_hostname(Some("box".to_owned()));
    a.set_home(Some(PathBuf::from("/h")));
    a
}

/// The answer to `check`: the file found, if any.
fn answering(check: &LinkCheck, found: Option<&str>) -> AppEvent {
    AppEvent::LinkChecked {
        file: check.file,
        generation: check.generation,
        text: check.text.clone(),
        found: found.map(PathBuf::from),
    }
}

#[test]
fn more_references_on_screen_than_the_cache_holds_settle() {
    // 120 rows of 50 references showing (12 columns each), 6000 in all,
    // more than a file keeps what it found of. Lines run on past the
    // window's edge, and below it: nothing there is looked for.
    let name = |row: usize, n: usize| format!("d/f{:05}.rs", row * 60 + n);
    let lines: Vec<String> = (0..130)
        .map(|row| {
            (0..60).map(|n| name(row, n)).collect::<Vec<_>>().join(" ")
        })
        .collect();
    let shown: HashSet<String> = (0..120)
        .flat_map(|row| (0..50).map(move |n| name(row, n)))
        .collect();
    assert!(shown.len() > REF_CACHE);
    let opts = Options {
        chop: true,
        ..plain_opts()
    };
    let view = file_over("log.txt", mem(&refs(&lines)), true);
    let mut a = on_box(App::new(vec![view], opts, (600, 121)));

    // Each frame queues its share; every check is answered: found.
    let mut queued: HashSet<Box<str>> = HashSet::new();
    for _ in 0..20 {
        frame(&mut a);
        let checks = a.take_link_checks();
        assert!(checks.len() <= CHECKS_PER_FRAME, "{}", checks.len());
        for check in &checks {
            assert!(
                shown.contains(&*check.text),
                "not shown: {}",
                check.text
            );
            assert!(
                queued.insert(check.text.clone()),
                "again: {}",
                check.text
            );
        }
        let answers: Vec<AppEvent> = checks
            .iter()
            .map(|c| answering(c, Some(&format!("/w/{}", c.text))))
            .collect();
        feed(&mut a, answers);
    }
    // Settled: nothing is looked for, and nothing draws again by itself.
    assert!(!a.dirty());
    let f = frame(&mut a);
    assert!(a.take_link_checks().is_empty());
    assert!(!a.dirty());
    // Every reference whose file was found is a link; the others wait,
    // as text.
    let mut linked = 0;
    for row in 0..120 {
        for n in 0..50 {
            let text = name(row, n);
            let uri = uri_at(&f, n as u16 * 12, row as u16);
            if queued.contains(text.as_str()) {
                assert_eq!(
                    uri,
                    Some(format!("file://box/w/{text}")),
                    "{text}"
                );
                linked += 1;
            } else {
                assert_eq!(uri, None, "{text}");
            }
        }
    }
    assert!(linked > CHECKS_PER_FRAME, "{linked} linked");
}

#[test]
fn a_reference_with_a_line_opens_the_editor_there() {
    let lines = [
        "error at src/main.rs:12:5",
        "see src/main.rs:30",
        "logo src/logo.png",
        "file:///w/notes.txt",
    ];
    let found = |text: &str| match text {
        "src/main.rs" => Some("/w/src/main.rs"),
        "src/logo.png" => Some("/w/src/logo.png"),
        "file:///w/notes.txt" => Some("/w/notes.txt"),
        _ => None,
    };
    let shown = |editor: Option<EditorLinks>| {
        let view = file_over("log.txt", mem(&lines), true);
        let mut a = on_box(App::new(vec![view], plain_opts(), (40, 6)));
        a.set_editor_links(editor);
        frame(&mut a);
        let answers: Vec<AppEvent> = a
            .take_link_checks()
            .iter()
            .map(|c| answering(c, found(&c.text)))
            .collect();
        feed(&mut a, answers);
        let f = frame(&mut a);
        [(9, 0), (4, 1), (5, 2), (0, 3)].map(|(x, y)| link_at(&f, x, y))
    };
    let with = shown(EditorLinks::of("code", None));
    let uris: Vec<Option<&str>> = with
        .iter()
        .map(|l| l.as_ref().map(|(_, uri)| uri.as_str()))
        .collect();
    assert_eq!(
        uris,
        [
            Some("vscode://file/w/src/main.rs:12:5"),
            Some("vscode://file/w/src/main.rs:30"),
            Some("file://box/w/src/logo.png"),
            Some("file://box/w/notes.txt"),
        ]
    );
    assert_ne!(with[0].as_ref().unwrap().0, with[1].as_ref().unwrap().0);

    let without = shown(None);
    let uris: Vec<Option<&str>> = without
        .iter()
        .map(|l| l.as_ref().map(|(_, uri)| uri.as_str()))
        .collect();
    assert_eq!(
        uris,
        [
            Some("file://box/w/src/main.rs"),
            Some("file://box/w/src/main.rs"),
            Some("file://box/w/src/logo.png"),
            Some("file://box/w/notes.txt"),
        ]
    );
}
