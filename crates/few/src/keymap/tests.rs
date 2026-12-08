use super::*;
use few_opts::Preset;
use few_term::KeyEvent;

/// What `keys` resolve to, in a picture or in text.
fn act(km: &Keymap, keys: &[KeyEvent], picture: bool) -> Resolved {
    let mut r = Resolver::default();
    let mut last = Resolved::Unbound;
    for k in keys {
        last = r.feed(km, *k, picture);
    }
    last
}

fn c(ch: char) -> KeyEvent {
    KeyEvent::char(ch)
}
fn plain_action(action: Action) -> Resolved {
    Resolved::Action {
        action,
        count: None,
        arg: None,
    }
}

// ---- the bindings, as the key tables give them ----

// ---- counts and sequences ----

#[test]
fn every_key_on_the_keys_line_does_what_it_says_where_it_shows() {
    // What each item says, and the action that does it.
    let said = |what: &str| match what {
        "find" => Action::Find,
        "edit" => Action::Edit,
        "wrap" | "wrap cells" | "widest" => Action::ToggleWrap,
        "preview" | "source" | "text" | "pages" => Action::SwitchView,
        "article" | "full page" => Action::ArticleView,
        "zoom in" => Action::ZoomIn,
        "zoom out" => Action::ZoomOut,
        "direction" => Action::FlipReading,
        "help" => Action::Help,
        "quit" => Action::Quit,
        other => panic!("{other:?} names no action"),
    };
    for preset in [Preset::Default, Preset::Less] {
        let km = Keymap::for_preset(preset, false);
        let help = if preset == Preset::Less { "h" } else { "?" };
        for (shows, headings) in KeysFor::ALL
            .into_iter()
            .flat_map(|s| [(s, false), (s, true)])
        {
            let line = km.keys_line(shows, headings);
            let ctx =
                format!("{preset:?}, {shows:?}, headings {headings}: {line}");
            // Each item's keys, then what they do.
            let items: Vec<(&str, &str)> = (line.split(" · "))
                .map(|item| item.split_once(KEYS_END).expect(&ctx))
                .collect();
            assert!(
                items.ends_with(&[(help, "help"), ("q", "quit")]),
                "{ctx}"
            );
            let picture = matches!(
                shows,
                KeysFor::Picture { .. }
                    | KeysFor::Pages { .. }
                    | KeysFor::BookText { cover: true, .. }
            );
            let one = |key: &str| {
                let mut chars = key.chars();
                let (Some(ch), None) = (chars.next(), chars.next()) else {
                    panic!("{key:?} is not one key");
                };
                c(ch)
            };
            // With headings, one item names their keys: back, on, and the
            // list of them.
            let moves = items.iter().filter(|(_, what)| *what == "headings");
            assert_eq!(moves.count(), usize::from(headings), "{ctx}");
            for (keys, what) in items {
                let wanted = match what {
                    "headings" => vec![
                        Action::PreviousHeading,
                        Action::NextHeading,
                        Action::Contents,
                    ],
                    what => vec![said(what)],
                };
                let keys: Vec<&str> = keys.split(' ').collect();
                assert_eq!(keys.len(), wanted.len(), "{ctx}: {keys:?}");
                for (key, action) in keys.into_iter().zip(wanted) {
                    let resolved = act(&km, &[one(key)], picture);
                    assert_eq!(
                        resolved,
                        plain_action(action),
                        "{ctx}: {key} {what}"
                    );
                }
            }
        }
    }
    // Every view with headings shows all of its line at 80 columns, the last
    // left blank: a web page and its article, a markdown file's preview and
    // source, a PDF's pages and its text.
    let km = Keymap::for_preset(Preset::Default, false);
    let with_headings = [
        KeysFor::Page {
            source: true,
            article: true,
        },
        KeysFor::Article { source: true },
        KeysFor::Page {
            source: true,
            article: false,
        },
        KeysFor::Text {
            edit: true,
            preview: true,
        },
        KeysFor::Pages {
            text: true,
            find: true,
            reading: false,
        },
        KeysFor::Pages {
            text: false,
            find: false,
            reading: true,
        },
        KeysFor::BookText {
            pages: true,
            cover: false,
        },
        KeysFor::BookText {
            pages: false,
            cover: true,
        },
    ];
    for shows in with_headings {
        let line = km.keys_line(shows, true);
        assert!(few_doc::cell_width(line) <= 78, "{shows:?}: {line}");
    }
    // A book's text: its cover zoomed where one shows, nothing to edit or
    // show beside it.
    let book = |cover| {
        let line = km.keys_line(
            KeysFor::BookText {
                pages: false,
                cover,
            },
            true,
        );
        line.replace(KEYS_END, " ")
    };
    assert_eq!(
        book(true),
        "/ find · + zoom in · [ ] c headings · - zoom out · ? help · q quit"
    );
    assert_eq!(book(false), "/ find · [ ] c headings · ? help · q quit");
}

// ---- properties ----
