//! Where a page's links lead: a web address as written, a file relative to
//! the page as a `file://` link (its fragment kept), the page's own `#id` as
//! the page's own file with the fragment. The terminal's output
//! percent-encodes what a link may not hold.

use std::path::Path;

/// What a page's relative links are joined to.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Base {
    /// A folder on this machine, as a `file://` URL ending in `/`.
    Folder(String),
    /// A web address (`<base href="https://…">`): up to its last `/`, and its
    /// origin.
    Web { folder: String, origin: String },
    /// Nowhere: relative links lead nowhere.
    Nowhere,
}

/// Turns a page's `href`s into link targets.
#[derive(Clone, Debug)]
pub(crate) struct Links {
    /// The page's own file as a `file://` URL, for `#id` links.
    page: Option<String>,
    base: Base,
    /// A book's chapter: only the web's and mail's addresses lead anywhere.
    book: bool,
}

impl Links {
    /// Links of a page read from `page` (absolute), relative ones joined to
    /// `folder` (absolute).
    pub(crate) fn new(page: Option<&Path>, folder: Option<&Path>) -> Links {
        Links {
            page: page.map(file_url),
            base: folder.map_or(Base::Nowhere, |folder| {
                Base::Folder(folder_url(folder))
            }),
            book: false,
        }
    }

    /// Links of a book's chapter: the web's and mail's addresses (`http`,
    /// `https`, `ftp`, `mailto`) lead where they say; a link into the book
    /// (relative, `#id`) and a file's lead nowhere, nothing in a book being
    /// followed, and `<base href>` is passed over.
    pub(crate) fn in_a_book() -> Links {
        Links {
            page: None,
            base: Base::Nowhere,
            book: true,
        }
    }

    /// Takes the page's `<base href>`: relative links are joined to it from
    /// now on (a web address, or a folder relative to the one they were
    /// joined to). A book's chapter passes it over.
    pub(crate) fn set_base(&mut self, href: &str) {
        let href = href.trim();
        if href.is_empty() || self.book {
            return;
        }
        if let Some((origin, _)) = web_origin(href) {
            let folder = match href.rfind('/') {
                Some(at) if at + 1 > origin.len() => href[..=at].to_owned(),
                _ => format!("{origin}/"),
            };
            self.base = Base::Web {
                folder,
                origin: origin.to_owned(),
            };
        } else if !has_scheme(href)
            && let Some(joined) = self.join(href)
        {
            let folder = match joined.rfind('/') {
                Some(at) => joined[..=at].to_owned(),
                None => joined,
            };
            self.base = if folder.starts_with("file://") {
                Base::Folder(folder)
            } else {
                Base::Nowhere
            };
        }
    }

    /// Where `href` leads, or `None` when it leads nowhere few can hand on:
    /// only the web's, a file's and mail's addresses (`http`, `https`, `ftp`,
    /// `file`, `mailto`) go to the terminal, never a script or another
    /// program's scheme (in a book's chapter not a file's either); a page
    /// with no file for a fragment, nothing.
    pub(crate) fn target(&self, href: &str) -> Option<String> {
        let href = href.trim_matches(|c: char| c.is_ascii_whitespace());
        if href.is_empty() {
            return None;
        }
        if href.starts_with('#') {
            return self.page.as_ref().map(|page| format!("{page}{href}"));
        }
        if has_scheme(href) {
            let scheme = &href[..href.find(':').unwrap_or(0)];
            let handed_on = ["http", "https", "ftp", "file", "mailto"]
                .iter()
                .filter(|&&s| !(self.book && s == "file"))
                .any(|s| scheme.eq_ignore_ascii_case(s));
            return handed_on.then(|| href.to_owned());
        }
        self.join(href)
    }

    /// `href`, a relative reference, joined to the base.
    fn join(&self, href: &str) -> Option<String> {
        match &self.base {
            Base::Nowhere => None,
            Base::Web { folder, origin } => {
                Some(if let Some(rest) = href.strip_prefix("//") {
                    let scheme = &origin[..origin.find(':').unwrap_or(0)];
                    format!("{scheme}://{rest}")
                } else if href.starts_with('/') {
                    format!("{origin}{href}")
                } else {
                    format!("{folder}{href}")
                })
            }
            Base::Folder(folder) => {
                Some(if let Some(rest) = href.strip_prefix("//") {
                    format!("file://{rest}")
                } else if href.starts_with('/') {
                    format!("file://{href}")
                } else {
                    format!("{folder}{href}")
                })
            }
        }
    }
}

/// Whether `href` starts with a scheme (`https:`, `mailto:`): a letter, then
/// letters, digits, `+`, `-` or `.`, then `:`.
pub(crate) fn has_scheme(href: &str) -> bool {
    let Some(colon) = href.find(':') else {
        return false;
    };
    let scheme = &href[..colon];
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')
        })
        // A Windows drive (`C:\…`) is no scheme.
        && scheme.len() > 1
}

/// A web address's origin (`https://example.com`) and the rest, for `http`
/// and `https`.
fn web_origin(href: &str) -> Option<(&str, &str)> {
    let lower = href.get(..8).unwrap_or(href).to_ascii_lowercase();
    let after = if lower.starts_with("https://") {
        8
    } else if lower.starts_with("http://") {
        7
    } else {
        return None;
    };
    let end = href[after..]
        .find(['/', '?', '#'])
        .map_or(href.len(), |n| after + n);
    Some((&href[..end], &href[end..]))
}

/// `path` (absolute) as a `file://` URL: what a URL can't hold as it is (`%`,
/// `#`, `?`) percent-encoded, the rest left for the terminal's output to
/// encode.
pub(crate) fn file_url(path: &Path) -> String {
    let text = path.to_string_lossy();
    let mut url = String::from("file://");
    if cfg!(windows) {
        url.push('/');
    }
    for c in text.chars() {
        match c {
            '%' => url.push_str("%25"),
            '#' => url.push_str("%23"),
            '?' => url.push_str("%3F"),
            '\\' if cfg!(windows) => url.push('/'),
            c => url.push(c),
        }
    }
    url
}

/// Folder `path` (absolute) as a `file://` URL ending in `/`.
fn folder_url(path: &Path) -> String {
    let mut url = file_url(path);
    if !url.ends_with('/') {
        url.push('/');
    }
    url
}
