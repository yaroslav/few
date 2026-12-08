//! The syntax set and syntax themes, loaded once, and finding the language of
//! a file.

use std::ffi::OsStr;
use std::fmt;
use std::path::Path;
use std::sync::OnceLock;

use syntect::highlighting::Theme;
use syntect::parsing::{SyntaxReference, SyntaxSet};
use two_face::theme::LazyThemeSet;

/// The syntax that highlights nothing. Detection never picks it: plain text
/// is left to the plain text format.
const PLAIN_TEXT: &str = "Plain Text";

/// How many bytes of a file's first line detection reads. Shebangs and editor
/// modelines sit at its start, and a minified file's single huge line must
/// not run every first-line pattern over megabytes.
const FIRST_LINE_LIMIT: usize = 1024;

/// Every language and syntax theme few knows.
pub struct SyntaxAssets {
    pub(crate) syntaxes: SyntaxSet,
    themes: LazyThemeSet,
}

/// A language: a cheap handle to the syntax that highlights it.
#[derive(Clone, Copy)]
pub struct Language<'a> {
    syntax: &'a SyntaxReference,
}

/// A syntax theme: a cheap handle to the colours it gives each kind of token.
#[derive(Clone, Copy)]
pub struct SyntaxTheme<'a> {
    name: &'a str,
    theme: &'a Theme,
}

impl SyntaxAssets {
    /// Loads every syntax and syntax theme. Blocks for a few milliseconds.
    ///
    /// The syntaxes expect each line to end with its `\n`.
    #[must_use]
    pub fn load() -> SyntaxAssets {
        SyntaxAssets {
            syntaxes: two_face::syntax::extra_newlines(),
            themes: two_face::theme::extra().into(),
        }
    }

    /// The language of a file. `language`, when given, decides alone: a
    /// language name or file extension, ignoring case (`None` if nothing
    /// matches). Otherwise the file name, then its extension, then the first
    /// line of `head` (shebangs, `<?xml`, editor modelines) decide; plain
    /// text is never found.
    #[must_use]
    pub fn find(
        &self,
        path: Option<&Path>,
        head: &[u8],
        language: Option<&str>,
    ) -> Option<Language<'_>> {
        if let Some(name) = language {
            return self.language(name);
        }
        let syntax = path
            .and_then(|path| self.by_path(path))
            .or_else(|| self.by_first_line(head))?;
        Some(Language { syntax })
    }

    /// The language with this name, or else the one for files with this
    /// extension or file name (`rs`, `Makefile`); case is ignored.
    #[must_use]
    pub fn language(&self, name: &str) -> Option<Language<'_>> {
        let syntax = self
            .syntaxes
            .syntaxes()
            .iter()
            .find(|syntax| {
                is_language(syntax) && syntax.name.eq_ignore_ascii_case(name)
            })
            .or_else(|| self.syntaxes.find_syntax_by_extension(name))
            .filter(|syntax| syntax.name != PLAIN_TEXT)?;
        Some(Language { syntax })
    }

    /// The names of all languages, sorted ignoring case.
    pub fn languages(&self) -> impl Iterator<Item = &str> {
        let syntaxes = self.syntaxes.syntaxes().iter();
        sorted(
            syntaxes
                .filter(|syntax| is_language(syntax))
                .map(|syntax| syntax.name.as_str()),
        )
    }

    /// The syntax theme with this name, ignoring case. `"ansi"` always
    /// exists.
    #[must_use]
    pub fn syntax_theme(&self, name: &str) -> Option<SyntaxTheme<'_>> {
        let name = self
            .themes
            .theme_names()
            .find(|theme| theme.eq_ignore_ascii_case(name))?;
        let theme = self.themes.get(name)?;
        Some(SyntaxTheme { name, theme })
    }

    /// The names of all syntax themes, sorted ignoring case.
    pub fn syntax_themes(&self) -> impl Iterator<Item = &str> {
        sorted(self.themes.theme_names())
    }

    fn by_path(&self, path: &Path) -> Option<&SyntaxReference> {
        let by = |part: Option<&OsStr>| {
            self.syntaxes.find_syntax_by_extension(part?.to_str()?)
        };
        // Whole file names such as `Makefile` or `CMakeLists.txt` come before
        // extensions.
        let name = path.file_name().and_then(OsStr::to_str);
        let named = by(path.file_name())
            .filter(|syntax| name.is_some_and(|n| is_file_name(n, syntax)));
        named
            .or_else(|| by(path.extension()))
            .filter(|syntax| syntax.name != PLAIN_TEXT)
    }

    fn by_first_line(&self, head: &[u8]) -> Option<&SyntaxReference> {
        let head = &head[..head.len().min(FIRST_LINE_LIMIT)];
        let line = head.split(|&b| b == b'\n').next().unwrap_or(head);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        self.syntaxes
            .find_syntax_by_first_line(&String::from_utf8_lossy(line))
    }
}

#[cfg(test)]
impl SyntaxAssets {
    /// `syntaxes` with the bundled syntax themes.
    pub(crate) fn with_syntaxes(syntaxes: SyntaxSet) -> SyntaxAssets {
        SyntaxAssets {
            syntaxes,
            themes: two_face::theme::extra().into(),
        }
    }
}

/// Whether `syntax` is a language of its own. Hidden syntaxes are pieces
/// other syntaxes embed, and plain text is no language at all.
fn is_language(syntax: &SyntaxReference) -> bool {
    !syntax.hidden && syntax.name != PLAIN_TEXT
}

/// Whether `name`, which `syntax` lists, is a whole file name rather than an
/// extension. Both are listed alike, so this is a guess: a file called `c` or
/// `rs` is not C or Rust, but `Makefile`, `Dockerfile`, `Cargo.lock` and
/// `.bashrc` are.
fn is_file_name(name: &str, syntax: &SyntaxReference) -> bool {
    // Upper case marks a name (`Makefile`, `PKGBUILD`) unless it is short
    // (`C`, `F90`, `INI`). `makefile` and `crontab` are named after their
    // language. Accepted loss: other lowercase dotless names such as `hosts`
    // are not detected.
    name.contains(['.', '_', '-'])
        || (name.len() >= 5 && name.chars().any(char::is_uppercase))
        || (name.len() >= 3 && syntax.name.eq_ignore_ascii_case(name))
}

/// `names` sorted ignoring case; names that differ only in case are listed
/// once.
fn sorted<'a>(
    names: impl Iterator<Item = &'a str>,
) -> impl Iterator<Item = &'a str> {
    let mut names: Vec<&str> = names.collect();
    names.sort_by_cached_key(|name| (name.to_lowercase(), *name));
    names.dedup_by_key(|name| name.to_lowercase());
    names.into_iter()
}

impl<'a> Language<'a> {
    /// The language's name, as [`SyntaxAssets::languages`] lists it.
    #[must_use]
    pub fn name(&self) -> &'a str {
        &self.syntax.name
    }

    /// The syntax that highlights the language.
    #[must_use]
    pub fn syntax(&self) -> &'a SyntaxReference {
        self.syntax
    }
}

impl fmt::Debug for Language<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Language").field(&self.name()).finish()
    }
}

impl<'a> SyntaxTheme<'a> {
    /// The syntax theme's name, as [`SyntaxAssets::syntax_themes`] lists it.
    #[must_use]
    pub fn name(&self) -> &'a str {
        self.name
    }

    /// The colours and font styles the syntax theme gives each kind of token.
    #[must_use]
    pub fn theme(&self) -> &'a Theme {
        self.theme
    }
}

impl fmt::Debug for SyntaxTheme<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("SyntaxTheme").field(&self.name).finish()
    }
}

/// The assets the whole program shares, loaded by the first
/// `global().get_or_init(SyntaxAssets::load)`; `global().get()` tells whether
/// they are loaded.
pub fn global() -> &'static OnceLock<SyntaxAssets> {
    static ASSETS: OnceLock<SyntaxAssets> = OnceLock::new();
    &ASSETS
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use syntect::easy::HighlightLines;
    use syntect::parsing::Regex;
    use syntect::parsing::syntax_definition::Pattern;

    use super::*;

    static ASSETS: LazyLock<SyntaxAssets> = LazyLock::new(SyntaxAssets::load);

    fn found(
        path: Option<&str>,
        head: &[u8],
        language: Option<&str>,
    ) -> Option<&'static str> {
        ASSETS
            .find(path.map(Path::new), head, language)
            .map(|l| l.name())
    }

    #[test]
    fn detection_by_name_extension_and_first_line() {
        // (path, first bytes, forced language, the language found)
        #[rustfmt::skip]
        let cases = [
            (Some("main.rs"), "", None, Some("Rust")),
            (Some("Makefile"), "", None, Some("Makefile")),
            (Some("makefile"), "", None, Some("Makefile")),
            (Some(".bashrc"), "", None, Some("Bourne Again Shell (bash)")),
            (Some("PKGBUILD"), "", None, Some("Bourne Again Shell (bash)")),
            // Short upper-case names are extensions (`C` is C++, `F90`
            // Fortran), not file names.
            (Some("C"), "", None, None),
            // The whole file name is tried before the extension.
            (Some("CMakeLists.txt"), "", None, Some("CMake")),
            (Some("run"), "#!/usr/bin/env python3\nprint(1)\n", None,
                Some("Python")),
            (None, "<?xml version=\"1.0\"?>\n<a/>\n", None, Some("XML")),
            (None, "/* -*- Mode: C -*- */\n", None, Some("C")),
            // A byte order mark and a CRLF ending don't hide a shebang.
            (None, "\u{feff}#!/bin/bash\r\nls\r\n", None,
                Some("Bourne Again Shell (bash)")),
            (Some("notes.txt"), "", None, None),
            // A file named like an extension is not a file with that
            // extension.
            (Some("c"), "", None, None),
            // Plain text is no language, not even when asked for.
            (Some("x.rs"), "", Some("Plain Text"), None),
            // Plain text is never a detected language, so the first line
            // still counts.
            (Some("notes.txt"), "#!/usr/bin/env python3\n", None,
                Some("Python")),
            // The file name beats the first line.
            (Some("main.rs"), "#!/usr/bin/env python3\n", None, Some("Rust")),
            // A forced language matches a name or an extension, ignoring
            // case.
            (Some("x.txt"), "", Some("rust"), Some("Rust")),
            // An unknown forced language finds nothing rather than falling
            // back to detection.
            (Some("main.rs"), "", Some("nope"), None),
        ];
        for (path, head, language, expected) in cases {
            assert_eq!(
                found(path, head.as_bytes(), language),
                expected,
                "path {path:?}, head {head:?}, language {language:?}"
            );
        }
    }

    #[test]
    fn every_syntax_compiles() {
        let set = &ASSETS.syntaxes;
        let ansi = ASSETS.syntax_theme("ansi").unwrap();
        let mut failures = Vec::new();
        for syntax in set.syntaxes() {
            let mut lines = HighlightLines::new(syntax, ansi.theme());
            for line in
                ["x\n", "a = \"b\" # c // d /* e */ <f g='h'> 1.5 `i` -- j\n"]
            {
                if let Err(e) = lines.highlight_line(line, set) {
                    failures.push(format!("{}: {line:?}: {e}", syntax.name));
                }
            }
        }
        // Patterns compile lazily, the first time parsing reaches them; check
        // every one now, so a broken pattern can't fail in the middle of some
        // file.
        let definitions = set.clone().into_builder();
        for syntax in definitions.syntaxes() {
            let patterns = syntax
                .contexts
                .values()
                .flat_map(|context| &context.patterns)
                .filter_map(|pattern| match pattern {
                    // A pattern that refers back to an earlier match is
                    // completed while parsing.
                    Pattern::Match(m) if !m.has_captures => {
                        Some(m.regex.regex_str())
                    }
                    _ => None,
                });
            let first_line = syntax.first_line_match.as_deref();
            for regex in first_line.into_iter().chain(patterns) {
                if let Some(e) = Regex::try_compile(regex) {
                    failures.push(format!("{}: {regex:?}: {e}", syntax.name));
                }
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
    }

    #[test]
    fn languages_and_themes_are_listed_once_sorted_and_found_in_any_case() {
        let languages: Vec<&str> = ASSETS.languages().collect();
        let themes: Vec<&str> = ASSETS.syntax_themes().collect();
        assert!(
            languages.contains(&"Rust") && !languages.contains(&PLAIN_TEXT),
            "{languages:?}"
        );
        assert!(themes.contains(&"ansi"), "{themes:?}");
        for names in [&languages, &themes] {
            for pair in names.windows(2) {
                assert!(
                    pair[0].to_lowercase() < pair[1].to_lowercase(),
                    "{pair:?} out of order or repeated"
                );
            }
        }
        for &name in &languages {
            for spelling in [name.to_lowercase(), name.to_uppercase()] {
                let language =
                    ASSETS.language(&spelling).unwrap_or_else(|| {
                        panic!("{spelling:?} finds no language")
                    });
                assert_eq!(language.name(), name, "{spelling:?}");
                assert!(
                    !language.syntax().hidden,
                    "{name} is a helper syntax"
                );
            }
        }
        for &name in &themes {
            let theme =
                ASSETS.syntax_theme(&name.to_uppercase()).map(|t| t.name());
            assert_eq!(theme, Some(name));
        }
    }
}
