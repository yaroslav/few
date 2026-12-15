//! Links in what few shows: those the input carried, the web addresses
//! found in its text and the references to files a worker found, resolved
//! block by block as the frame is drawn (references to files looked up as
//! they are drawn), and named for the terminal by where they are.

mod checks;
mod editor;
mod screen;
mod uri;

use std::ops::Range;
use std::path::{Path, PathBuf};

use few_doc::{BlockId, FoundLink, FoundTarget, LinkId, StyledLine};

use checks::names_this_machine;
pub use checks::{Checks, LinkCheck, RefStates, Room};
pub use editor::EditorLinks;
pub use screen::{LinkScratch, ScreenLinks};
pub use uri::{encoded_path, percent_decode};

/// The most references to files one file keeps what was found of; the
/// one met longest ago makes room for a new one.
pub const REF_CACHE: usize = 4096;

/// The most references one frame looks up: half of what a file keeps, so
/// what a frame meets never pushes out what it met itself. The references
/// past them in the frame are drawn as text.
pub const LOOKUPS_PER_FRAME: usize = REF_CACHE / 2;

/// The most references one frame queues to be looked for; the others wait
/// for a later frame.
pub const CHECKS_PER_FRAME: usize = 256;

/// The most checks waiting for their answers at once.
pub const CHECKS_IN_FLIGHT: usize = REF_CACHE / 2;

/// Where a reference to a file whose path is written `path` is looked for,
/// in order: an absolute path as it is; a `~/` path in the home folder
/// (nowhere without one); any other in the folder of the file read
/// (`base`), then in the working directory. A path on another machine is
/// looked for nowhere.
pub fn candidates(
    path: &str,
    base: Option<&Path>,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    if on_another_machine(path) {
        return Vec::new();
    }
    if Path::new(path).is_absolute() {
        return vec![PathBuf::from(path)];
    }
    if let Some(rest) = path.strip_prefix("~/") {
        return home.map(|home| home.join(rest)).into_iter().collect();
    }
    base.map(|base| base.join(path))
        .into_iter()
        .chain([PathBuf::from(path)])
        .collect()
}

/// Whether `path` starts with two slashes or backslashes: a path on
/// another machine on Windows, which looking at would reach that machine.
fn on_another_machine(path: &str) -> bool {
    path.as_bytes()
        .get(..2)
        .is_some_and(|lead| lead.iter().all(|b| matches!(b, b'/' | b'\\')))
}

/// A link drawn over bytes `at` of a line's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShownLink {
    /// The bytes of the text it is drawn over.
    pub at: Range<u32>,
    /// Where it leads.
    pub to: LinkTo,
}

/// Where a shown link leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkTo {
    /// The target the input gave the text (the line's link `id`).
    Input(LinkId),
    /// A web address, as written; `www`: a host without a scheme, reached
    /// at `http://` and the text.
    Web {
        /// Whether the address is a `www.` host without a scheme.
        www: bool,
    },
    /// A `file:` URL naming another machine, as written.
    RemoteFile,
    /// A reference to a local file: a path as written (with the line and
    /// column after it, drawn as part of the link), or a `file:` URL on
    /// this machine. A link only once a worker found the file, which is
    /// looked up when a glyph of it is drawn (see [`Checks`]).
    File {
        /// The bytes of the text the reference is known by: the path, or
        /// the whole URL.
        key: Range<u32>,
        /// The bytes of a `file:` URL's path, which is looked for
        /// decoded; `None` for a path as written.
        url_path: Option<Range<u32>>,
        /// The line a path as written names, which the editor's link
        /// opens; `None` for a `file:` URL or a path without one.
        line: Option<u64>,
        /// The column after that line, when written.
        column: Option<u32>,
    },
}

/// The links of `line`, whose text holds the links `found`, into `out`
/// (cleared first), sorted by where they start and disjoint; this machine
/// is named `host`.
///
/// The input's links are the runs of spans in one link that has a target.
/// A link found in the text that overlaps any of them is left out (and
/// never looked for): the input's target wins. A web address stays, as
/// does a `file:` URL naming another machine. A reference to a file, or a
/// `file:` URL on this machine, is a [`LinkTo::File`] to look up.
pub fn resolve(
    line: &StyledLine,
    found: &[FoundLink],
    host: Option<&str>,
    out: &mut Vec<ShownLink>,
) {
    out.clear();
    let has_target = |id| {
        line.link_target(id)
            .is_some_and(|target| !target.is_empty())
    };
    // A line without a first link has none.
    if line.link_target(LinkId(0)).is_some() {
        for span in line.spans() {
            let Some(id) = span.extras.link.filter(|&id| has_target(id))
            else {
                continue;
            };
            match out.last_mut() {
                Some(last)
                    if last.to == LinkTo::Input(id)
                        && last.at.end == span.range.start =>
                {
                    last.at.end = span.range.end;
                }
                _ => out.push(ShownLink {
                    at: span.range.clone(),
                    to: LinkTo::Input(id),
                }),
            }
        }
    }
    let input = out.len();
    // The first of the input's links that does not end before the link
    // found: both are in order.
    let mut next = 0;
    for link in found {
        while next < input && out[next].at.end <= link.at.start {
            next += 1;
        }
        if next < input && out[next].at.start < link.at.end {
            continue;
        }
        let to = match &link.target {
            FoundTarget::Web { www } => LinkTo::Web { www: *www },
            FoundTarget::FileUrl { host: named, .. }
                if !names_this_machine(text(line, named), host) =>
            {
                LinkTo::RemoteFile
            }
            FoundTarget::FileUrl { path, .. } => LinkTo::File {
                key: link.at.clone(),
                url_path: Some(path.clone()),
                line: None,
                column: None,
            },
            FoundTarget::File { path, line, column } => LinkTo::File {
                key: path.clone(),
                url_path: None,
                line: *line,
                column: *column,
            },
        };
        out.push(ShownLink {
            at: link.at.clone(),
            to,
        });
    }
    if input > 0 && out.len() > input {
        out.sort_unstable_by_key(|link| link.at.start);
    }
}

/// Bytes `at` of `line`'s text; nothing where they aren't whole characters
/// of it.
fn text<'a>(line: &'a StyledLine, at: &Range<u32>) -> &'a str {
    line.text()
        .get(at.start as usize..at.end as usize)
        .unwrap_or_default()
}

/// Where a link starts, as one number: file `file`, block `block`, byte
/// `start` of its text. The terminal's id for the link comes from it and
/// the target, so a link keeps one id on all its rows and in every frame,
/// and each place gives another.
pub fn place_of(file: usize, block: BlockId, start: u32) -> u64 {
    mix(mix(mix(file as u64) ^ block.0) ^ u64::from(start))
}

/// The SplitMix64 finalizer: a bijection that spreads every input bit over
/// the output.
fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

#[cfg(test)]
mod tests {

    use few_doc::find_links;
    use proptest::prelude::*;
    use ratatui_core::style::Style;

    use super::*;

    /// The text a found reference to a file is known by: its path as
    /// written, or a `file:` URL on this machine whole; `None` for a web
    /// address or a `file:` URL naming another machine.
    fn reference<'a>(
        line: &'a StyledLine,
        link: &FoundLink,
    ) -> Option<&'a str> {
        match &link.target {
            FoundTarget::File { path, .. } => Some(text(line, path)),
            FoundTarget::FileUrl { host, .. }
                if text(line, host).is_empty()
                    || text(line, host).eq_ignore_ascii_case("box") =>
            {
                Some(text(line, &link.at))
            }
            FoundTarget::FileUrl { .. } | FoundTarget::Web { .. } => None,
        }
    }

    /// A piece of a line: text, and the target of the input's link it is
    /// in, if any.
    fn pieces() -> impl Strategy<Value = Vec<(String, Option<String>)>> {
        let text = prop::sample::select(vec![
            "https://a.example/",
            "www.b.example",
            "file://other/x",
            "file:///etc/hosts",
            "file://BOX/etc/x",
            "mailto:c@example.com",
            "see ",
            " ",
            "and",
            "src/main.rs:3",
        ]);
        let target = prop::option::of(prop::sample::select(vec![
            "https://x/",
            "https://y/",
            "",
        ]));
        prop::collection::vec((text, target), 0..8).prop_map(|pieces| {
            pieces
                .into_iter()
                .map(|(text, target)| {
                    (text.to_owned(), target.map(str::to_owned))
                })
                .collect()
        })
    }

    proptest! {
        /// The links come sorted and disjoint; every byte the input linked
        /// to a target is in the input's link, and an address found in the
        /// text shows only where it touches none of the input's links. A
        /// reference to a file touching none of them is a link to look up,
        /// known by its path or its whole URL; text the input linked never
        /// is.
        #[test]
        fn the_inputs_links_win_and_the_links_come_in_order(
            pieces in pieces(),
        ) {
            let mut line = StyledLine::default();
            for (text, target) in &pieces {
                match target {
                    Some(target) => {
                        line.push_linked(text, Style::new(), target)
                    }
                    None => line.push(text, Style::new()),
                }
            }
            let mut found = Vec::new();
            find_links(line.text(), &mut found);
            let mut out = Vec::new();
            resolve(&line, &found, Some("box"), &mut out);

            for pair in out.windows(2) {
                prop_assert!(pair[0].at.end <= pair[1].at.start, "{:?}", out);
            }
            let input_link = |at: u32| {
                let (_, extras) = line.style_at(at);
                extras.link.filter(|&id| {
                    line.link_target(id).is_some_and(|t| !t.is_empty())
                })
            };
            for at in 0..line.text().len() as u32 {
                if let Some(id) = input_link(at) {
                    let shown = out.iter().find(|l| l.at.contains(&at));
                    prop_assert_eq!(
                        shown.map(|l| &l.to),
                        Some(&LinkTo::Input(id))
                    );
                }
            }
            let touches_input = |link: &FoundLink| {
                link.at.clone().any(|at| input_link(at).is_some())
            };
            for link in &found {
                let shown = out.iter().any(|l| {
                    l.at == link.at && !matches!(l.to, LinkTo::Input(_))
                });
                let web = matches!(link.target, FoundTarget::Web { .. });
                prop_assert!(
                    !(shown && touches_input(link)),
                    "{:?} in {:?}",
                    link,
                    line.text()
                );
                prop_assert!(
                    !web || touches_input(link) || shown,
                    "{:?} in {:?}",
                    link,
                    line.text()
                );
            }

            for link in found.iter().filter(|link| !touches_input(link)) {
                let key = out.iter().find_map(|l| match &l.to {
                    LinkTo::File { key, .. } if l.at == link.at => {
                        Some(text(&line, key))
                    }
                    _ => None,
                });
                prop_assert_eq!(
                    key,
                    reference(&line, link),
                    "{:?} in {:?}",
                    link,
                    line.text()
                );
            }
        }
    }
}
