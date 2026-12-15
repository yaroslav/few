//! The links of editors that open a file at a line: each editor's own
//! form of a link to a file, a line and a column.

/// How a link to a file in an editor is written.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Form {
    /// `SCHEME://file{path}:{line}[:{column}]`.
    File,
    /// `SCHEME://vscode-remote/ssh-remote+{host}{path}:{line}[:{column}]`.
    Remote(String),
    /// `SCHEME://open?url=file://{path}&line={line}[&column={column}]`.
    Query,
}

/// The link form of an editor: what a link to a file at a line is
/// written as so that a click opens the editor there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorLinks {
    scheme: &'static str,
    form: Form,
}

impl EditorLinks {
    /// The links of the editor program called `name` (the last component
    /// of its path), or `None` for one few knows no link form of.
    /// `remote` is this machine's name when few runs over SSH: the
    /// editors on the local machine that can open a file here do so
    /// through their remote forms, and the others have no link.
    pub fn of(name: &str, remote: Option<&str>) -> Option<Self> {
        let (scheme, query) = match name {
            "code" => ("vscode", false),
            "code-insiders" => ("vscode-insiders", false),
            "codium" | "vscodium" => ("vscodium", false),
            "cursor" => ("cursor", false),
            "zed" | "zeditor" => ("zed", false),
            "mate" => ("txmt", true),
            "mvim" => ("mvim", true),
            _ => return None,
        };
        let form = match remote {
            None if query => Form::Query,
            None => Form::File,
            Some(_) if query || scheme == "zed" => return None,
            Some(host) => Form::Remote(host.to_owned()),
        };
        Some(Self { scheme, form })
    }

    /// Appends to `out` the link to the file at `path`, an
    /// [`encoded_path`](super::encoded_path), at `line` and, when known,
    /// `column`.
    pub(crate) fn write(
        &self,
        out: &mut String,
        path: &str,
        line: u64,
        column: Option<u32>,
    ) {
        out.push_str(self.scheme);
        match &self.form {
            Form::File => {
                out.push_str("://file");
                out.push_str(path);
                push_position(out, line, column);
            }
            Form::Remote(host) => {
                out.push_str("://vscode-remote/ssh-remote+");
                out.push_str(host);
                out.push_str(path);
                push_position(out, line, column);
            }
            Form::Query => {
                out.push_str("://open?url=file://");
                for c in path.chars() {
                    if c == '%' {
                        out.push_str("%25");
                    } else {
                        out.push(c);
                    }
                }
                out.push_str("&line=");
                push_number(out, line);
                if let Some(column) = column {
                    out.push_str("&column=");
                    push_number(out, u64::from(column));
                }
            }
        }
    }
}

/// Appends `:{line}` and, when known, `:{column}`.
fn push_position(out: &mut String, line: u64, column: Option<u32>) {
    out.push(':');
    push_number(out, line);
    if let Some(column) = column {
        out.push(':');
        push_number(out, u64::from(column));
    }
}

/// Appends the decimal digits of `n`, with no formatting machinery.
fn push_number(out: &mut String, mut n: u64) {
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    for &d in &digits[at..] {
        out.push(char::from(d));
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::super::{encoded_path, percent_decode};
    use super::*;

    fn link(
        name: &str,
        remote: Option<&str>,
        path: &str,
        column: Option<u32>,
    ) -> Option<String> {
        let links = EditorLinks::of(name, remote)?;
        let mut out = String::new();
        links.write(&mut out, path, 12, column);
        Some(out)
    }

    /// An editor, its remote, the column and the link wanted.
    type Row = (
        &'static str,
        Option<&'static str>,
        Option<u32>,
        Option<&'static str>,
    );

    #[test]
    fn each_editor_writes_its_own_link() {
        let p = "/w/src/main.rs";
        let rows: &[Row] = &[
            (
                "code",
                None,
                Some(5),
                Some("vscode://file/w/src/main.rs:12:5"),
            ),
            ("code", None, None, Some("vscode://file/w/src/main.rs:12")),
            (
                "code-insiders",
                None,
                Some(5),
                Some("vscode-insiders://file/w/src/main.rs:12:5"),
            ),
            (
                "codium",
                None,
                Some(5),
                Some("vscodium://file/w/src/main.rs:12:5"),
            ),
            (
                "vscodium",
                None,
                Some(5),
                Some("vscodium://file/w/src/main.rs:12:5"),
            ),
            (
                "cursor",
                None,
                Some(5),
                Some("cursor://file/w/src/main.rs:12:5"),
            ),
            ("zed", None, Some(5), Some("zed://file/w/src/main.rs:12:5")),
            (
                "zeditor",
                None,
                Some(5),
                Some("zed://file/w/src/main.rs:12:5"),
            ),
            (
                "mate",
                None,
                Some(5),
                Some(
                    "txmt://open?url=file:///w/src/main.rs&line=12&column=5",
                ),
            ),
            (
                "mate",
                None,
                None,
                Some("txmt://open?url=file:///w/src/main.rs&line=12"),
            ),
            (
                "mvim",
                None,
                Some(5),
                Some(
                    "mvim://open?url=file:///w/src/main.rs&line=12&column=5",
                ),
            ),
            (
                "code",
                Some("box"),
                Some(5),
                Some(concat!(
                    "vscode://vscode-remote/ssh-remote+box",
                    "/w/src/main.rs:12:5"
                )),
            ),
            (
                "cursor",
                Some("box"),
                Some(5),
                Some(concat!(
                    "cursor://vscode-remote/ssh-remote+box",
                    "/w/src/main.rs:12:5"
                )),
            ),
            ("zed", Some("box"), Some(5), None),
            ("mate", Some("box"), Some(5), None),
            ("mvim", Some("box"), Some(5), None),
            ("vim", None, Some(5), None),
            ("nvim", None, Some(5), None),
            ("hx", None, Some(5), None),
            ("subl", None, Some(5), None),
            ("nano", None, Some(5), None),
            ("emacs", None, Some(5), None),
            ("Code", None, Some(5), None),
            ("", None, Some(5), None),
        ];
        for &(name, remote, column, want) in rows {
            assert_eq!(
                link(name, remote, p, column).as_deref(),
                want,
                "{name} {remote:?} {column:?}"
            );
        }
    }

    #[test]
    fn the_largest_numbers_are_written_whole() {
        let links = EditorLinks::of("code", None).unwrap();
        let mut out = String::new();
        links.write(&mut out, "/a", 999_999_999, Some(u32::MAX));
        assert_eq!(out, "vscode://file/a:999999999:4294967295");
        let links = EditorLinks::of("mate", None).unwrap();
        let mut out = String::new();
        links.write(&mut out, "/a", 1, Some(u32::MAX));
        assert_eq!(out, "txmt://open?url=file:///a&line=1&column=4294967295");
    }

    #[test]
    fn a_space_in_a_path_is_encoded_once_or_twice_by_the_form() {
        let path = encoded_path(std::path::Path::new("/w/my notes.txt"));
        assert_eq!(
            link("mate", None, &path, None).as_deref(),
            Some("txmt://open?url=file:///w/my%2520notes.txt&line=12")
        );
        assert_eq!(
            link("code", None, &path, None).as_deref(),
            Some("vscode://file/w/my%20notes.txt:12")
        );
    }

    #[test]
    fn writing_appends_to_what_is_there() {
        let links = EditorLinks::of("code", None).unwrap();
        let mut out = String::from("x");
        links.write(&mut out, "/a", 3, None);
        assert_eq!(out, "xvscode://file/a:3");
    }

    const NAMES: [&str; 8] = [
        "code",
        "code-insiders",
        "codium",
        "vscodium",
        "cursor",
        "zed",
        "mate",
        "mvim",
    ];

    /// The value of `key` in a query's `&`-separated pairs.
    fn param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
        query
            .split('&')
            .find_map(|pair| pair.strip_prefix(key)?.strip_prefix('='))
    }

    #[cfg(unix)]
    proptest! {
        #[test]
        fn the_editor_gets_the_path_line_and_column_back(
            path in "/[a-zA-Z0-9 %#?&~ж./_-]{1,40}",
            line in 1..1_000_000_000u64,
            column in prop::option::of(1..1_000_000_000u32),
        ) {
            let encoded = encoded_path(std::path::Path::new(&path));
            for name in NAMES {
                for remote in [None, Some("box")] {
                    let Some(links) = EditorLinks::of(name, remote) else {
                        continue;
                    };
                    let mut text = String::new();
                    links.write(&mut text, &encoded, line, column);
                    prop_assert!(
                        text.bytes().all(|b| (0x20..0x7F).contains(&b)
                            && b != b' '),
                        "{}",
                        text
                    );
                    let rest = text.split_once("://").unwrap().1;
                    let (got_path, got_line, got_column) =
                        if let Some(query) = rest.strip_prefix("open?") {
                            let url = param(query, "url").unwrap();
                            let url = percent_decode(url).unwrap();
                            let got = url.strip_prefix("file://").unwrap();
                            (
                                percent_decode(got).unwrap(),
                                param(query, "line")
                                    .unwrap()
                                    .parse::<u64>()
                                    .unwrap(),
                                param(query, "column")
                                    .map(|c| c.parse::<u32>().unwrap()),
                            )
                        } else {
                            let rest = match remote {
                                None => rest.strip_prefix("file").unwrap(),
                                Some(host) => rest
                                    .strip_prefix("vscode-remote/ssh-remote+")
                                    .unwrap()
                                    .strip_prefix(host)
                                    .unwrap(),
                            };
                            let mut parts = rest.rsplitn(3, ':');
                            let last = parts.next().unwrap();
                            let before = parts.next().unwrap();
                            match parts.next() {
                                Some(path) => (
                                    percent_decode(path).unwrap(),
                                    before.parse().unwrap(),
                                    Some(last.parse().unwrap()),
                                ),
                                None => (
                                    percent_decode(before).unwrap(),
                                    last.parse().unwrap(),
                                    None,
                                ),
                            }
                        };
                    prop_assert_eq!(got_path, path.clone());
                    prop_assert_eq!(got_line, line);
                    prop_assert_eq!(got_column, column);
                }
            }
        }
    }
}
